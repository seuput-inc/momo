//! A bot's folder moves with its name (`agentctl/service/work/bot_move.rs`). That side renames the folder and keeps the
//! registry. Stop idle chat backends first (including their native checkpoints), move the
//! journals, then start tabs only once the new registry and launch settings are ready.
use super::{Ctx, R, pool, stored};
use crate::agentctl::bot_folder;
use crate::server::Fault;
use crate::sessions::ipc;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

fn invalid(field: &str) -> Fault {
    Fault::invalid_params(format!("Expected {field}"))
}

pub(super) async fn dispatch(ctx: &Ctx, method: &str, args: &Value) -> R<Value> {
    let text = |name: &str| {
        args[name]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| invalid(name))
    };
    match method {
        "bots.release" => release(ctx, text("folder")?).await?,
        "bots.relocate" => return relocate(ctx, text("from")?, text("to")?, args).await,
        "bots.restoreSession" => {
            let session = text("session")?;
            let cwd = text("cwd")?;
            if crate::schedules::rules::native_session_id(session) {
                move_native(ctx, session, text("from")?, cwd, false).await?;
                return Ok(json!(session));
            }
            return Ok(json!(move_file(ctx, session, cwd).await?));
        }
        "bots.restartTabs" => {
            let folder = text("folder")?;
            let snapshot = rows(ctx);
            let mut seen = HashSet::new();
            let mut failure = None;
            for root in [text("from")?, text("to")?] {
                let query = json!({"folder":root,"rows":snapshot,"paths":args["paths"]});
                let tabs = bot_folder::plan("restart", query)?;
                for tab in tabs.as_array().into_iter().flatten() {
                    let id = tab["tabId"].as_str().unwrap_or_default();
                    if seen.insert(id.to_owned())
                        && let Err(error) =
                            restart_in(ctx, id, folder, tab["sessionPath"].as_str()).await
                    {
                        failure.get_or_insert(error);
                    }
                }
            }
            crate::hub::desktop::sessions_changed();
            // Other workspaces can use a host server with an explicit working
            // directory inside this bot. Reload those definitions after commit.
            if args["refreshUserMcp"] == true
                && let Err(error) = ctx.mcp_changed(&json!({"all":true})).await
            {
                eprintln!("[bots] MCP refresh failed: {}", error.code);
            }
            if let Some(error) = failure {
                return Err(error);
            }
        }
        _ => return Err(super::unsupported(method)),
    }
    Ok(Value::Null)
}

/// This computer's tabs as the planner reads them.
fn rows(ctx: &Ctx) -> Vec<Value> {
    ctx.with(|pool| {
        pool.entries
            .iter()
            .filter(|e| !e.hosted_view)
            .map(|e| {
                json!({"tabId":e.tab_id,"cwd":e.cwd.as_deref().unwrap_or_default(),"device":e.device,
                    "sessionPath":e.session_file,"facts":{"busy":e.busy() || e.preparing || e.switching_backend},
                    "compacting":e.tracking.run.compacting,"resuming":e.resuming,"status":e.status})
            })
            .collect()
    })
}

fn native_lane(ctx: &Ctx, tab: &str) -> bool {
    ctx.with(|pool| {
        pool.entry(tab).is_some_and(|entry| {
            entry
                .backend
                .is_some_and(|backend| backend != crate::agent::BackendId::Omp)
                && entry.local_lane.is_some()
        })
    })
}

fn running(ctx: &Ctx, tab: &str) -> bool {
    if native_lane(ctx, tab) {
        return true;
    }
    ctx.with(|pool| {
        pool.entry(tab)
            .and_then(|entry| entry.page.lane.as_deref())
            .is_some_and(|lane| pool::page::stock_process(lane).is_some())
    })
}

/// The place of the next numbered command of `tab`'s lane, and the lane it goes to.
fn reserve(ctx: &Ctx, tab: &str) -> Option<(String, crate::sidecar::LocalLane, u64)> {
    ctx.with(|pool| {
        let entry = pool.entry(tab)?;
        let (id, lane) = entry.page.lane.clone().zip(entry.local_lane.clone())?;
        let next = pool.desktop.as_mut()?.next.get_mut(tab)?;
        let seq = *next;
        *next += 1;
        Some((id, lane, seq))
    })
}

fn next_of(ctx: &Ctx, tab: &str) -> Option<u64> {
    ctx.with(|pool| pool.desktop.as_ref()?.next.get(tab).copied())
}

/// Stop each idle backend. Any intervening lane command invalidates the release.
async fn release(ctx: &Ctx, folder: &str) -> R<()> {
    let ids: Vec<String> = serde_json::from_value(bot_folder::plan(
        "release",
        json!({"folder":folder,"rows":rows(ctx)}),
    )?)
    .map_err(Fault::internal)?;
    let tags: HashSet<String> = ctx.with(|pool| {
        ids.iter()
            .filter_map(|tab| pool.entry(tab)?.process_tag.clone())
            .collect()
    });
    // The place each stopped lane is at. A chat that started again meanwhile took a later one.
    let mut stopped: HashMap<String, (String, u64)> = HashMap::new();
    for tab in ids.into_iter().filter(|tab| running(ctx, tab)) {
        if native_lane(ctx, &tab) {
            if let Some((id, lane, seq)) = reserve(ctx, &tab)
                && lane.sleep_native(&id, seq).await
            {
                stopped.insert(tab, (id, seq + 1));
            }
            continue;
        }
        let spawn = ctx.with(|pool| {
            let lane = pool.entry(&tab)?.page.lane.clone()?;
            Some(pool::page::stock_process(&lane)?.1)
        });
        let Some((id, lane, seq)) = reserve(ctx, &tab) else {
            continue;
        };
        if !lane.sleep_stock(&id, seq, spawn).await {
            continue;
        }
        let Some((id, lane, seq)) = reserve(ctx, &tab) else {
            continue;
        };
        if lane.when_exited(&id, seq).await {
            stopped.insert(tab, (id, seq + 1));
        }
    }
    // Sleeping an open chat must not kill its detached jobs. Defer the move
    // unless the same read-only census used for workers confirms the tag is free.
    let mut children = Ok(());
    for tag in tags {
        if !crate::procs::item_worker_gone(&tag).await {
            children = Err(Fault::new(
                bot_folder::PROCESS_HELD,
                "A process still uses the bot folder.",
            ));
            break;
        }
    }
    let unchanged = |tab: &str, lane: &str, next: u64| {
        next_of(ctx, tab) == Some(next)
            && ctx.with(|pool| {
                pool.entry(tab).is_some_and(|entry| {
                    entry.page.lane.as_deref() == Some(lane)
                        && !entry.busy()
                        && !entry.resuming
                        && !entry.switching_backend
                        && !entry.preparing
                        && entry.tracking.run.compacting != Some(true)
                })
            })
    };
    let mut rows = rows(ctx);
    for row in &mut rows {
        let tab = row["tabId"].as_str().unwrap_or_default();
        let alive = match stopped.get(tab) {
            Some((lane, next)) => !unchanged(tab, lane, *next),
            None => running(ctx, tab),
        };
        row["alive"] = json!(alive);
    }
    if let Err(error) = bot_folder::plan("released", json!({"folder":folder,"rows":rows}))
        .and(children)
        .and_then(|_| super::bot_delete::no_pending_exit(ctx, folder))
    {
        // Only resume the very lanes we put to sleep. A replacement tab or an
        // intervening command is now owned by the user who opened or woke it.
        for (tab, (lane, next)) in stopped {
            if unchanged(&tab, &lane, next) {
                let file = ctx.with(|pool| pool.entry(&tab)?.session_file.clone());
                if let Err(resume) = restart_in(ctx, &tab, folder, file.as_deref()).await {
                    eprintln!(
                        "[bots] could not resume {tab} after a cancelled move: {}",
                        resume.message
                    );
                }
            }
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
tokio::task_local! {
    /// Stock's move, in place of a session storage: a file and its new folder, answered with its path there.
    static MOVE: fn(&str, &str) -> R<String>;
}

async fn move_file(ctx: &Ctx, session: &str, cwd: &str) -> R<String> {
    #[cfg(test)]
    if let Ok(moved) = MOVE.try_with(|each| each(session, cwd)) {
        return moved;
    }
    ipc::move_bot_session(&stored::profile(ctx)?, session, cwd).await
}

async fn planned(session: &str, cwd: &str) -> R<String> {
    #[cfg(test)]
    if let Ok(moved) = MOVE.try_with(|each| each(session, cwd)) {
        return moved;
    }
    ipc::plan_bot_session_move(session, cwd).await
}

async fn move_native(ctx: &Ctx, session: &str, from: &str, to: &str, preflight: bool) -> R<()> {
    let profile = stored::profile(ctx)?.user_data.ok_or_else(super::gone)?;
    let (session, from, to) = (session.to_owned(), from.to_owned(), to.to_owned());
    crate::server::on_pool(
        move || crate::sessions::move_bot_journal(&profile, &session, &from, &to, preflight),
        "Bot chat journal move panicked",
    )
    .await?
}

/// Moves each chat's file to the folder's new place. A preflight only answers where
/// each file would go. Runs again safely: a file an earlier pass already moved is found by its name and id.
async fn relocate(ctx: &Ctx, from: &str, to: &str, args: &Value) -> R<Value> {
    let preflight = args["preflight"] == true;
    let plan = bot_folder::plan(
        "relocate",
        json!({"folder":from,"rows":rows(ctx),"sessions":args["sessions"],"preflight":preflight}),
    )?;
    let texts = |key: &str| -> Vec<String> {
        plan[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect()
    };
    let mut moved = Map::new();
    let mut listed: Option<Value> = None;
    for session in texts("sessions") {
        let file = if crate::schedules::rules::native_session_id(&session) {
            move_native(ctx, &session, from, to, preflight).await?;
            session.clone()
        } else if preflight {
            planned(&session, to).await?
        } else {
            let mut lookup = json!({"sessionPath":session,"cwd":to});
            if bot_folder::relocated(lookup.clone()).await?["exists"] == true {
                move_file(ctx, &session, to).await?
            } else {
                if listed.is_none() {
                    listed = Some(identities(&stored::list(ctx, &Value::Null).await?));
                }
                lookup["stored"] = json!(listed);
                bot_folder::relocated(lookup).await?["path"]
                    .as_str()
                    .ok_or_else(|| invalid("the moved session"))?
                    .to_owned()
            }
        };
        moved.insert(session, json!(file));
    }
    if preflight {
        let targets: std::collections::HashSet<_> =
            moved.values().filter_map(Value::as_str).collect();
        if targets.len() != moved.len() {
            return Err(Fault::new(
                "bot_folder",
                "Two sessions share a destination.",
            ));
        }
    }
    Ok(Value::Object(moved))
}

/// The catalog's rows with a file of their own: a native session has neither the path nor the folder looked for.
fn identities(rows: &Value) -> Value {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter(|row| ["path", "id", "cwd"].iter().all(|key| row[key].is_string()))
        .map(|row| json!({"path":row["path"],"id":row["id"],"cwd":row["cwd"]}))
        .collect()
}

/// The tab names its new folder and file before its omp is up, so a message to the moved chat finds this tab.
async fn restart_in(ctx: &Ctx, tab: &str, cwd: &str, file: Option<&str>) -> R<()> {
    let Some(windows) = ctx.with(|pool| {
        let entry = pool.entry_mut(tab)?;
        entry.cwd = Some(cwd.to_owned());
        if let Some(handle) = &mut entry.resume_handle {
            handle.cwd = Some(cwd.into());
        }
        if let Some(status) = entry.local_status.as_mut().filter(|s| s.is_object()) {
            status["cwd"] = json!(cwd);
        }
        let mut windows = entry.viewers.clone();
        windows.push(entry.win_id);
        Some(windows)
    }) else {
        return Ok(());
    };
    if let Some(file) = file {
        // The children are rebound before their viewer notifications. A closed
        // viewer cannot prevent the parent from acquiring its committed path.
        if let Some(previous) = ctx.with(|pool| pool.entry(tab)?.session_file.clone())
            && let Err(error) = pool::selection::move_children(ctx, tab, &previous, file).await
        {
            eprintln!(
                "[bots] could not refresh a child of {tab}: {}",
                error.message
            );
        }
        ctx.register_session_file(tab, file).await?;
    }
    let bound = ctx.with(|pool| {
        let entry = pool.entry(tab)?;
        entry.page.lane.clone().zip(entry.local_lane.clone())
    });
    if let Some((id, lane)) = bound {
        let seq = ctx.with(|pool| pool::reserve_start(pool, tab))?;
        lane.restart_in(&id, seq, Some(cwd.to_owned()), file.map(str::to_owned));
    }
    ctx.forward_status(tab).await?;
    for win in windows {
        ctx.notify_window_tabs_changed(win).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::dispatch as callback;
    use super::*;
    use crate::pool::desktop_resume::test_desktop;

    const FROM: &str = "/bots/ada";
    const TO: &str = "/bots/grace";

    fn stock(session: &str, cwd: &str) -> R<String> {
        let name = std::path::Path::new(session).file_name().unwrap();
        Ok(format!("{cwd}/{}", name.to_str().unwrap()))
    }

    /// `held` is the bot's open chat on `file`, over a lane that records its lifecycle.
    async fn chat(
        ctx: &Ctx,
        lane: &str,
        file: Option<&str>,
    ) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
        let seen = crate::sidecar::register_test_command_lane_with_state(
            lane,
            Some(json!({"lifecycle":true})),
        );
        ctx.name_lane("held", Some(lane.into()));
        ctx.with(|p| {
            p.desktop.as_mut().unwrap().next.insert("held".into(), 1);
            let entry = p.entry_mut("held").unwrap();
            entry.cwd = Some(FROM.into());
            entry.local_lane = crate::sidecar::local_lane(lane);
        });
        if let Some(file) = file {
            ctx.register_session_file("held", file).await.unwrap();
        }
        seen
    }

    fn end(ctx: &Ctx, lane: &str) {
        ctx.name_lane("held", None);
        crate::sidecar::unregister_test_lane(lane);
    }

    #[tokio::test]
    async fn a_renamed_bots_open_chat_moves_with_its_folder_and_starts_again_there() {
        let (dir, ctx) = test_desktop();
        let file = dir.path().join("time_id.jsonl");
        std::fs::write(&file, "").unwrap();
        let file = file.to_str().unwrap();
        let lane = "bot-move-chat";
        let mut seen = chat(&ctx, lane, Some(file)).await;
        let args = |preflight| json!({"from":FROM,"to":TO,"sessions":[file],"preflight":preflight});
        let target = format!("{TO}/time_id.jsonl");

        let planned = MOVE
            .scope(stock, callback(&ctx, "bots.relocate", &args(true)))
            .await
            .unwrap();
        assert_eq!(planned, json!({file:target}));
        assert!(seen.try_recv().is_err());
        assert_eq!(
            ctx.with(|p| p.entry("held").unwrap().cwd.clone())
                .as_deref(),
            Some(FROM)
        );

        let moved = MOVE
            .scope(stock, callback(&ctx, "bots.relocate", &args(false)))
            .await
            .unwrap();
        assert_eq!(moved, planned);
        assert!(
            seen.try_recv().is_err(),
            "wait for the durable registry and overlay"
        );
        callback(
            &ctx,
            "bots.restartTabs",
            &json!({"from":FROM,"to":TO,"folder":TO,"paths":moved}),
        )
        .await
        .unwrap();
        assert_eq!(
            seen.recv().await.unwrap(),
            json!({"lifecycle":"restart","cwd":TO,"session":target})
        );
        assert!(seen.try_recv().is_err(), "one restart per moved tab");
        ctx.with(|p| {
            let entry = p.owner_entry(None, &target).unwrap();
            assert_eq!(
                (entry.tab_id.as_str(), entry.cwd.as_deref()),
                ("held", Some(TO))
            );
            assert_eq!(entry.status, "starting");
            assert!(p.owner_entry(None, file).is_none());
        });
        end(&ctx, lane);
    }

    #[tokio::test]
    async fn an_idle_native_home_checkpoints_once_and_reopens_with_its_original_account_and_id() {
        use crate::agent::journal::{JournalHeader, JournalStore};
        use crate::agent::types::{BackendId, ProviderCliKind, ResumeHandle};

        let (dir, ctx) = test_desktop();
        let lane = "bot-move-native";
        let id = "my-conversation";
        let mut seen = chat(&ctx, lane, Some(id)).await;
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let mut handle = ResumeHandle::new(backend, id);
        handle.set_account_id("owner-account");
        handle.cwd = Some(FROM.into());
        let journal = handle.journal_id().unwrap();
        let store = JournalStore::new(dir.path().join("agent-journals"));
        let mut header = JournalHeader::new(&journal, backend);
        header.cwd = handle.cwd.clone();
        header.metadata.clone_from(&handle.metadata);
        header.metadata.insert("catalogNativeId".into(), id.into());
        store.create_new(&header).unwrap();
        ctx.with(|pool| {
            let tab = pool.entry_mut("held").unwrap();
            tab.backend = Some(backend);
            tab.resume_handle = Some(handle.clone());
        });
        let request =
            |preflight| json!({"from":FROM,"to":TO,"sessions":[id],"preflight":preflight});
        let paths = callback(&ctx, "bots.relocate", &request(true))
            .await
            .unwrap();
        assert_eq!(paths, json!({id:id}));
        assert_eq!(store.header(&journal).unwrap().unwrap().cwd, handle.cwd);
        callback(&ctx, "bots.release", &json!({"folder":FROM}))
            .await
            .unwrap();
        assert_eq!(seen.try_recv().unwrap(), json!({"lifecycle":"checkpoint"}));
        for _ in 0..2 {
            assert_eq!(
                callback(&ctx, "bots.relocate", &request(false))
                    .await
                    .unwrap(),
                paths
            );
        }
        assert_eq!(
            store.header(&journal).unwrap().unwrap().cwd,
            Some(TO.into())
        );
        assert!(seen.try_recv().is_err());
        callback(
            &ctx,
            "bots.restartTabs",
            &json!({"from":FROM,"to":TO,"folder":TO,"paths":paths}),
        )
        .await
        .unwrap();
        assert_eq!(
            seen.recv().await.unwrap(),
            json!({"lifecycle":"restart","cwd":TO,"session":id})
        );
        assert!(seen.try_recv().is_err());
        handle.cwd = Some(TO.into());
        assert_eq!(
            ctx.with(|pool| pool.entry("held").unwrap().resume_handle.clone()),
            Some(handle)
        );
        callback(
            &ctx,
            "bots.restoreSession",
            &json!({"from":TO,"cwd":FROM,"session":id}),
        )
        .await
        .unwrap();
        assert_eq!(
            store.header(&journal).unwrap().unwrap().cwd,
            Some(FROM.into())
        );
        end(&ctx, lane);
    }

    #[tokio::test]
    async fn a_folder_is_released_only_once_its_chats_have_stopped() {
        let (_dir, ctx) = test_desktop();
        let lane = "bot-move-release";
        let mut seen = chat(&ctx, lane, Some("/s/time_id.jsonl")).await;
        let args = json!({"folder":FROM});
        // Nothing runs: there is nothing to stop.
        callback(&ctx, "bots.release", &args).await.unwrap();
        assert!(seen.try_recv().is_err());

        pool::page::test_stock_process(lane, 41, 7);
        callback(&ctx, "bots.release", &args).await.unwrap();
        assert_eq!(
            seen.try_recv().unwrap(),
            json!({"lifecycle":"sleep","spawn":7})
        );
        assert_eq!(seen.try_recv().unwrap(), json!({"lifecycle":"exited"}));

        ctx.with(|p| p.entry_mut("held").unwrap().tracking.run.running = true);
        let busy = callback(&ctx, "bots.release", &args).await.unwrap_err();
        assert!(busy.message.contains("still uses"), "{}", busy.message);
        assert!(seen.try_recv().is_err());
        end(&ctx, lane);
    }

    #[tokio::test]
    async fn an_unverified_process_group_keeps_its_cwd_and_resumes_the_sleeping_chat() {
        let (_dir, ctx) = test_desktop();
        let lane = "bot-unconfirmed-child";
        let mut seen = chat(&ctx, lane, None).await;
        pool::page::test_stock_process(lane, 43, 8);
        // An invalid tag fails the census before touching the host's process table.
        ctx.with(|p| p.entry_mut("held").unwrap().process_tag = Some("unverified".into()));
        let failure = callback(&ctx, "bots.release", &json!({"folder":FROM}))
            .await
            .unwrap_err();
        assert_eq!(failure.code, bot_folder::PROCESS_HELD);
        assert_eq!(seen.recv().await.unwrap()["lifecycle"], "sleep");
        assert_eq!(seen.recv().await.unwrap()["lifecycle"], "exited");
        let restart = seen.recv().await.unwrap();
        assert_eq!(restart["lifecycle"], "restart");
        assert_eq!(restart["cwd"], FROM);
        end(&ctx, lane);
    }

    #[tokio::test]
    async fn an_unavailable_second_lane_resumes_only_the_chat_already_stopped() {
        let (_dir, ctx) = test_desktop();
        let lane = "bot-partial-release";
        let file = "/s/first.jsonl";
        let mut seen = chat(&ctx, lane, Some(file)).await;
        pool::page::test_stock_process(lane, 43, 8);
        ctx.with(|pool| {
            // A native chat whose lane is in the middle of being attached. Its
            // command sequence cannot yet be reserved to checkpoint it.
            let mut second = crate::pool::state::Entry::new(
                2,
                "second".into(),
                6,
                "agent".into(),
                "ready".into(),
            );
            second.cwd = Some(FROM.into());
            second.backend = Some(crate::agent::BackendId::ProviderCli(
                crate::agent::types::ProviderCliKind::Codex,
            ));
            second.local_lane = crate::sidecar::local_lane(lane);
            pool.entries.push(second);
        });
        let args = json!({"folder":FROM});
        assert!(callback(&ctx, "bots.folderIdle", &args).await.is_err());
        assert!(callback(&ctx, "bots.release", &args).await.is_err());
        assert_eq!(
            seen.try_recv().unwrap(),
            json!({"lifecycle":"sleep","spawn":8})
        );
        assert_eq!(seen.try_recv().unwrap(), json!({"lifecycle":"exited"}));
        assert_eq!(
            seen.recv().await.unwrap(),
            json!({"lifecycle":"restart","cwd":FROM,"session":file})
        );
        assert!(seen.try_recv().is_err());
        end(&ctx, lane);
    }

    #[tokio::test]
    async fn a_cancelled_move_puts_the_chats_back_in_the_kept_folder() {
        let (_dir, ctx) = test_desktop();
        let lane = "bot-move-back";
        let mut seen = chat(&ctx, lane, Some("/s/new.jsonl")).await;
        ctx.with(|p| p.entry_mut("held").unwrap().cwd = Some(TO.into()));
        let restored = MOVE
            .scope(
                stock,
                callback(
                    &ctx,
                    "bots.restoreSession",
                    &json!({"session":"/s/new.jsonl","cwd":FROM}),
                ),
            )
            .await
            .unwrap();
        assert_eq!(restored, format!("{FROM}/new.jsonl"));
        let args = json!({"from":FROM,"to":TO,"folder":FROM,"paths":{"/s/new.jsonl":restored}});
        callback(&ctx, "bots.restartTabs", &args).await.unwrap();
        assert_eq!(
            seen.recv().await.unwrap(),
            json!({"lifecycle":"restart","cwd":FROM,"session":restored})
        );
        end(&ctx, lane);
    }
}
