//! Apply a bot's pending model inside the turn reservation. This closes the gap between
//! a busy Home becoming idle and the next pass over open bot chats.
use super::state::Ctx;
use crate::agentctl::service::{self, AgentControl};
use crate::server::Fault;

impl Ctx {
    /// Only the local picker and its authenticated peer equivalent go through set_selection_in.
    /// Rotation, group picks and recovery use apply_selection directly.
    pub(super) async fn select_from_picker(
        &self,
        win: i64,
        request: &crate::accounts::SetTabSelectionRequest,
    ) -> Result<(), Fault> {
        let done = self.manual_home_pick(&request.tab_id).await?;
        super::selection::apply_selection(self, win, request, None).await?;
        if let Some(done) = done {
            done();
        }
        Ok(())
    }

    /// Serialize a direct model or effort pick with an idle Home switch. Only
    /// the caller's successful receipt can retire the previous group choice.
    pub(super) async fn manual_home_pick(
        &self,
        tab: &str,
    ) -> Result<Option<impl FnOnce() + use<>>, Fault> {
        if self.out.id() != super::DESKTOP {
            return Ok(None);
        }
        let Ok(control) = service::instance(super::desktop_control::PORT) else {
            return Ok(None);
        };
        let Some((cwd, chat, session)) = self.with(|pool| {
            let e = pool
                .entry(tab)
                .filter(|e| e.device.is_none() && !e.hosted_view)?;
            Some((
                e.cwd.clone()?,
                e.session_file.clone()?,
                e.session_generation,
            ))
        }) else {
            return Ok(None);
        };
        let done = control.manual_home_pick(&cwd, &chat).await;
        if done.is_some()
            && !self.with(|p| {
                p.entry(tab).is_some_and(|e| {
                    e.session_generation == session && e.session_file.as_deref() == Some(&chat)
                })
            })
        {
            return Err(super::routes::session_changed());
        }
        Ok(done)
    }

    pub(super) async fn apply_bot_model(
        &self,
        win: i64,
        tab: &str,
        session: u64,
        token: u64,
    ) -> Result<(), Fault> {
        if self.out.id() != super::DESKTOP {
            return Ok(());
        }
        let Ok(control) = service::instance(super::desktop_control::PORT) else {
            return Ok(());
        };
        self.apply_bot_pick(&control, win, tab, session, token)
            .await
    }

    async fn apply_bot_pick(
        &self,
        control: &AgentControl,
        win: i64,
        tab: &str,
        session: u64,
        token: u64,
    ) -> Result<(), Fault> {
        let Some((cwd, chat, handle, model, version)) = self.with(|pool| {
            let e = pool.entry(tab)?;
            if e.device.is_some()
                || e.hosted_view
                || !e.shown_in(win)
                || e.busy()
                || e.session_generation != session
                || e.status != "ready"
            {
                return None;
            }
            Some((
                e.cwd.clone()?,
                e.session_file.clone()?,
                e.resume_handle.clone(),
                e.model_id.clone(),
                e.switch_gen,
            ))
        }) else {
            return Ok(());
        };
        let Some(change) = control
            .bot_model_for_turn(&cwd, &chat, tab, handle.as_ref(), model.as_deref())
            .map_err(|message| Fault::new("needs_account", message))?
        else {
            return Ok(());
        };
        // The account switch can rename this conversation. A different conversation, generation
        // or a concurrent selection cannot inherit its pick.
        if !self.with(|pool| {
            pool.entry(tab).is_some_and(|e| {
                e.session_generation == session
                    && e.session_file.as_deref() == Some(&chat)
                    && e.switch_gen == version
                    && !pool.selection_busy_except(e, Some(token))
            })
        }) {
            return Err(super::routes::session_changed());
        }
        super::selection::apply_selection(self, win, &change.selection, Some(token)).await?;
        // Even a level timeout precedes delivery. Refuse this start so the input is safe to retry.
        if control.bot_model_applied(change).await.is_none() {
            return Err(Fault::new(
                "thinking_level_failed",
                "The selected thinking level could not be confirmed. Your message was not sent.",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::Entry;
    use crate::agentctl::service;
    use crate::pool::{self, desktop_control::PORT};
    use crate::sidecar;
    use serde_json::{Value, json};

    #[tokio::test]
    async fn only_a_successful_home_pick_overrides_the_group_and_mail_waits_for_the_next_pick() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_str().unwrap();
        let home = "saved-home";
        let (events, _tx, _rx) = crate::server::Events::capture();
        let control = pool::selection::tests::bot_control(&events, 98_247, dir.path(), home);
        service::test_register(PORT, control.clone());
        let registry = crate::accounts::registry_for_dir(dir.path());
        let accounts = pool::turn::quota_accounts(&registry);
        let backend = accounts[0].backend;
        let picked = &accounts[0].cached_models[0].id;
        let manual = &String::from("manual-model");
        let group = |model: &str| {
            control
                .bots()
                .pick_group_model("ada", backend, Some(model.into()), Default::default())
                .unwrap();
        };
        let pending = || control.bots().find("ada").unwrap().owes_model(home);
        group(picked);
        let change = control
            .bot_model_for_turn(folder, home, "held", None, None)
            .unwrap()
            .unwrap();
        let [group_account, other] = if change.selection.account_id == accounts[0].id {
            [&accounts[0], &accounts[1]]
        } else {
            [&accounts[1], &accounts[0]]
        };
        let owner = crate::hub::Local {
            ask: |id, method, item| {
                let answer = if method == "switchBackend" {
                    let lane = item["accountId"].as_str().unwrap();
                    pool::ctx_of(id)
                        .unwrap()
                        .name_lane("held", Some(lane.into()));
                    json!({"switched":true,"lane":lane})
                } else {
                    Value::Null
                };
                Box::pin(async move { Ok(answer) })
            },
            push: |_, _| {},
        };
        crate::hub::open_local(&pool::KIND, pool::DESKTOP, &json!({}), owner).unwrap();
        let ctx = pool::ctx_of(pool::DESKTOP).unwrap();
        let state = Some(json!({"backend":backend,"messages":[]}));
        let mut before = sidecar::register_test_command_lane_with_state(&other.id, state.clone());
        let mut after = sidecar::register_test_command_lane_with_state(&group_account.id, state);
        let mut entry = Entry::new(1, "held".into(), 6, "agent".into(), "ready".into());
        entry.cwd = Some(folder.into());
        entry.session_file = Some(home.into());
        entry.backend = Some(backend);
        entry.account_id = Some(other.id.clone());
        entry.model_id = Some(manual.clone());
        ctx.with(|p| {
            p.accounts_override = Some(registry);
            p.entries.push(entry)
        });
        ctx.name_lane("held", Some(other.id.clone()));
        let confirm = || ctx.with(|p| p.entries[0].session_file = Some(home.into()));
        // Automatic rotation uses apply_selection even when the chosen model happens to match.
        pool::selection::apply_selection(&ctx, 6, &change.selection, None)
            .await
            .unwrap();
        confirm();
        assert!(pending());
        let mut request = change.selection;
        request.model_id = manual.clone();
        request.account_id = "missing".into();
        assert!(ctx.select_from_picker(6, &request).await.is_err());
        assert!(pending());
        request.account_id = other.id.clone();
        ctx.select_from_picker(6, &request).await.unwrap();
        confirm();
        assert!(!pending());
        assert_eq!(
            ctx.with(|p| p.entries[0].model_id.clone()).as_ref(),
            Some(manual)
        );

        // A new group choice, even of the same model as the first, wins on the next report.
        let mail = json!({"type":"agent_control_mail","content":"report","triggerTurn":true,
            "details":{"id":"report-1","from":"worker","kind":"done"}});
        group("unavailable");
        assert_eq!(ctx.mail_turn_start("held", &mail).await, Some(Value::Null));
        assert!(pending());
        ctx.with(|p| {
            let entry = &p.entries[0];
            assert!(entry.tracking.run.pending_starts.is_empty());
            assert!(!entry.mail.was_delivered("report-1"));
            assert_eq!(entry.model_id.as_ref(), Some(manual));
        });
        assert!(before.try_recv().is_err() && after.try_recv().is_err());
        group(picked);
        assert_eq!(ctx.mail_turn_start("held", &mail).await, None);
        assert!(!pending());
        let lane = ctx.with(|p| {
            let entry = &p.entries[0];
            assert_eq!(entry.model_id.as_ref(), Some(picked));
            assert_eq!(entry.account_id.as_ref(), Some(&group_account.id));
            entry.local_lane.clone().unwrap()
        });
        lane.command(
            sidecar::LocalCommand::internal(mail),
            sidecar::COMMAND_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(after.try_recv().unwrap()["details"]["id"], "report-1");
        assert!(before.try_recv().is_err() && after.try_recv().is_err());
        sidecar::unregister_test_lane(&group_account.id);
        sidecar::unregister_test_lane(&other.id);
        service::test_unregister(PORT);
    }

    #[tokio::test]
    async fn home_retries_the_same_input_once_after_a_refused_group_level() {
        home_turn(false).await;
    }

    #[tokio::test]
    async fn paired_home_effort_alone_supersedes_a_pending_group_pick_on_success() {
        home_turn(true).await;
    }

    async fn home_turn(manual: bool) {
        use crate::agentctl::journal::bots::GroupModel;
        use std::sync::atomic::{AtomicUsize, Ordering};

        // The desktop hub owns instance zero for the process lifetime.
        let dir = tempfile::tempdir().unwrap();
        const CHILD: &str = "MOMO_TEST_HOME_EFFORT";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env(CHILD, "1")
                .env("MOMO_TEST_MOMO_HOME", dir.path())
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&result.stdout);
            assert!(
                result.status.success() && out.contains("1 passed"),
                "{out}\n{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        crate::server::registry();
        const TAB: &str = "paired-holder";
        let home = "/test/held.jsonl";
        let (events, _tx, _rx) = crate::server::Events::capture();
        let mut seen = sidecar::register_test_command_lane_with_state(
            TAB,
            Some(json!({"backend":{"kind":"direct_api","provider":"google"}})),
        );
        let control = pool::selection::tests::bot_control(&events, PORT, dir.path(), home);
        static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
        control.host.port().test_attach(|method, args| {
            assert_eq!(method, "command");
            assert_eq!(
                args["command"],
                json!({"type":"set_thinking_level","level":"auto"})
            );
            Box::pin(async {
                match ATTEMPTS.fetch_add(1, Ordering::Relaxed) {
                    0 => Ok(json!({"success":false,"error":"level refused"})),
                    1 => Err(crate::server::Fault::new("timeout", "level timed out")),
                    _ => Ok(json!({"success":true})),
                }
            })
        });
        service::test_register(PORT, control.clone());
        let registry = crate::accounts::registry_for_dir(dir.path());
        let [account, _] = pool::turn::quota_accounts(&registry);
        control
            .bots()
            .pick_group_model(
                "ada",
                account.backend,
                Some(account.cached_models[0].id.clone()),
                GroupModel {
                    effort: Some("auto".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let selection = control
            .bot_model_for_turn(dir.path().to_str().unwrap(), home, TAB, None, None)
            .unwrap()
            .unwrap()
            .selection;
        let folder = dir.path().display().to_string();
        pool::on_pool(Some(pool::DESKTOP), move |_| {
            Box::pin(async move {
                let owner = crate::hub::Local {
                    ask: |id, method, item| {
                        if method == "pageGui" {
                            return pool::desktop_ask(id, method, item);
                        }
                        let switched = method == "switchBackend";
                        Box::pin(async move { Ok(json!({"switched":switched})) })
                    },
                    push: |_, _| {},
                };
                crate::hub::open_local(&pool::KIND, pool::DESKTOP, &json!({}), owner).unwrap();
                pool::ctx_of(pool::DESKTOP).unwrap().with(|p| {
                    p.accounts_override = Some(registry);
                    let mut entry = Entry::new(1, TAB.into(), 7, "agent".into(), "ready".into());
                    entry.cwd = Some(folder);
                    entry.session_file = Some(home.into());
                    if !manual {
                        entry.local_lane = sidecar::local_lane(TAB);
                    }
                    entry.backend = Some(account.backend);
                    entry.account_id = Some(selection.account_id);
                    entry.model_id = Some(selection.model_id);
                    p.windows.entry(7).or_default();
                    p.entries.push(entry);
                });
            })
        })
        .await
        .unwrap();
        let prompt = json!({"type":"prompt","message":"keep this input"});
        let attempts = if manual {
            // The prior group pick is due, but the paired owner adjusts only Home's effort.
            let host = crate::ipc::IpcContext {
                caller: serde_json::from_value(json!({"key":"peer","deviceId":"paired"})).unwrap(),
                user_data: Some(dir.path().to_owned()),
            };
            let command = json!({"type":"set_thinking_level","level":"high"});
            let pick = |id: &str| {
                crate::ipc::rpc::from_peer(
                    host.clone(),
                    7,
                    json!({"tabId":TAB,"command":command}),
                    id.to_owned(),
                )
            };
            // The unavailable lane cannot confirm the change. The group is still due.
            assert_eq!(pick("unavailable").await.unwrap()["success"], false);
            assert!(control.bots().find("ada").unwrap().owes_model(home));
            pool::on_pool(Some(pool::DESKTOP), move |ctx| {
                Box::pin(async move {
                    ctx.unwrap().with(|p| {
                        p.entry_mut(TAB).unwrap().local_lane = sidecar::local_lane(TAB);
                    });
                })
            })
            .await
            .unwrap();
            let answer = pick("home-effort").await.unwrap();
            assert_eq!(answer["success"], true, "{answer}");
            let delivered = seen.try_recv().unwrap();
            assert_eq!(delivered["type"], command["type"]);
            assert_eq!(delivered["level"], command["level"]);
            &[false][..]
        } else {
            &[true, true, false][..]
        };
        for &refused in attempts {
            let ticket = pool::turn::reserve_turn(Some(pool::DESKTOP), 7, Some(TAB.into()))
                .await
                .unwrap()
                .unwrap()
                .with_page_input();
            let answer = ticket
                .send(prompt.clone(), sidecar::COMMAND_TIMEOUT, None, None)
                .await;
            ticket.finish(answer.is_err()).await.unwrap();
            if refused {
                assert_eq!(answer.unwrap_err().code, "thinking_level_failed");
                assert!(seen.try_recv().is_err());
            } else {
                assert_eq!(answer.unwrap()["success"], true);
                assert_eq!(seen.try_recv().unwrap()["message"], prompt["message"]);
                assert!(seen.try_recv().is_err());
            }
            assert_eq!(
                control.bots().find("ada").unwrap().owes_model(home),
                refused
            );
        }
        assert_eq!(ATTEMPTS.load(Ordering::Relaxed), if manual { 0 } else { 3 });

        service::test_unregister(PORT);
        control.host.port().close();
        pool::peer::test_close().await;
    }

    #[test]
    fn a_saved_sessions_first_account_error_reaches_the_picker_until_it_starts() {
        let mut tab = Entry::new(1, "home".into(), 1, "agent".into(), "error".into());
        let payload = json!({"status":"error","statusPayload":{"status":"error","failure":{"code":"needs_account"}}});
        tab.sync_local_status(&payload);
        assert!(tab.needs_account());
        let detail = json!({"code":"needs_account","message":"Sign in again."});
        tab.failure = Some(detail.clone());
        tab.sync_local_status(&payload);
        assert_eq!(tab.failure, Some(detail));
        tab.status = "ready".into();
        tab.sync_local_status(&json!({"status":"ready","statusPayload":{"status":"ready","failure":{"code":"needs_account"}}}));
        assert!(tab.failure.is_none() && !tab.needs_account());
        tab.status = "error".into();
        tab.sync_local_status(&json!({"status":"error","statusPayload":{"status":"error","failure":{"message":"a stale detail"}}}));
        assert!(tab.failure.is_none());
    }
}
