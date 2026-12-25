//! The methods that were `async` in the TypeScript. Each runs its synchronous part inside the call (so what the caller
//! reads the moment it returns is there, as before), then settles main's promise by its `token` with a `settle` item:
//! at once, or when what it waited for is done (a sidecar's answer, an omp's exit, a run's end).

use serde_json::{Map, Value, json};

use super::routes::{ESCALATED_PREFIX, stop_settled};
use super::state::{Ctx, Entry, R, owner_key};
use crate::server::Fault;

/// The choice kept in answer logs, with the same field precedence as the page response. `label` is the question's: a
/// form's fields are named, except where they or the label name a secret.
fn describe_answer(frame: &Value, label: &str) -> String {
    if frame["cancelled"] == true {
        return "dismissed".into();
    }
    if let Some(value) = frame["value"].as_str() {
        return value.into();
    }
    if let Some(confirmed) = frame["confirmed"].as_bool() {
        return if confirmed { "yes" } else { "no" }.into();
    }
    if frame["data"].is_object() {
        let said = super::question_log::form_choice(&frame["data"], label);
        return said.unwrap_or_else(|| "submitted".into());
    }
    let mut choices = Vec::new();
    for answer in frame["answers"].as_array().into_iter().flatten() {
        if let Some(picked) = answer["selectedOptions"].as_array() {
            choices.extend(picked.iter().map(momo_base::control::js::string_of_value));
        }
        if let Some(custom) = answer["customInput"].as_str() {
            choices.push(custom.to_owned());
        }
    }
    choices.join(", ")
}

/// An attached peer tab owns its in-memory title. Only a sleeping or absent
/// owner permits a stored rename. Recheck the owner after the host answers.
pub(crate) async fn rename_peer(path: String, device: String, name: String) -> R<()> {
    super::on_pool(None, move |ctx| {
        Box::pin(async move {
            let ctx =
                ctx.ok_or_else(|| Fault::new("no_instance", "The desktop pool is not open"))?;
            if ctx.session_owner_is_live(&path, Some(&device)).await? {
                let starting = || Fault::new("session_starting", "Session is still starting");
                let tab = ctx.ready_owner(&path, Some(&device)).ok_or_else(starting)?;
                let remote = ctx
                    .with(|pool| pool.entry(&tab).and_then(Entry::remote_tab))
                    .ok_or_else(starting)?;
                let reply = remote
                    .command(
                        json!({"type":"set_session_name","name":name,"sessionPath":path}),
                        None,
                    )
                    .await
                    .map_err(|error| Fault::new(error.code, error.message))?;
                if reply.is_null() {
                    return Err(starting());
                }
                if reply["success"] != true {
                    return Err(Fault::new(
                        "port_error",
                        reply["error"].as_str().unwrap_or_default().to_owned(),
                    ));
                }
            } else {
                crate::remote::devices::host_call::request(
                    &device,
                    "sessions.rename",
                    json!({"sessionPath":path,"name":name}),
                    None,
                )
                .await?;
                let owner = ctx.session_owner(&path, Some(&device));
                if let Some(tab) = owner["tabId"].as_str() {
                    ctx.note_session_name(tab, &name).await?;
                }
            }
            Ok(())
        })
    })
    .await?
}

impl Ctx {
    /// `stopSession`: the person's Stop of the turn the tab holding `path` runs, in any window. Settles once that
    /// tab's run has ended, never on a timer; at once when nothing runs there. Fails `session_running` if the run has
    /// not ended after `STOP_SESSION_WAIT_MS` (`stop_timeout`).
    pub(super) async fn stop_session(
        &self,
        token: u64,
        path: Option<&str>,
        device: Option<&str>,
        tab: Option<&str>,
    ) -> R<()> {
        let found = self.with(|pool| {
            tab.and_then(|id| pool.entry(id))
                .or_else(|| path.and_then(|path| pool.owner_entry(device, path)))
                .filter(|entry| entry.busy())
                .map(|entry| (entry.tab_id.clone(), entry.seq))
        });
        let Some((tab, seq)) = found else {
            self.settle_ok(token, Value::Null);
            return Ok(());
        };
        self.with(|pool| Ctx::add_stop_wait(pool, token, &tab, seq));
        // The core's clock: the wait ends `STOP_SESSION_WAIT_MS` (main's one definition, in `opts`) from now, whatever
        // main's thread is doing; a wait the run's end settled first makes `stop_timeout` a no-op.
        let wait = self.with(|pool| pool.stop_wait_ms);
        let ctx = self.clone();
        super::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            ctx.stop_timeout(token);
        });
        self.signal_stop(&tab, None).await?;
        let done = self.with(|pool| {
            let settled = stop_settled(pool, &tab, seq);
            if settled {
                pool.stop_waits.retain(|wait| wait.token != token);
            }
            settled
        });
        if done {
            self.settle_ok(token, Value::Null);
        }
        Ok(())
    }

    pub(super) async fn signal_stop(
        &self,
        tab: &str,
        lane: Option<crate::sidecar::LocalLane>,
    ) -> R<()> {
        self.note_stopped(tab).await?;
        self.push(&json!({"k": "turnStop", "tab": tab, "command": "abort_and_restore_queue", "by": "session-delete"}));
        // Its queued messages go too: they would start the next turn on a session about to be deleted.
        if let Some(lane) = lane {
            super::spawn(async move {
                let _ = lane.stop_session().await;
            });
        } else {
            self.push(
                &json!({"k": "command", "tab": tab, "command": {"type": "abort_and_restore_queue"}}),
            );
        }
        Ok(())
    }

    /// The wait `stop_session` armed ended before the run did.
    fn stop_timeout(&self, token: u64) {
        let waiting = self.with(|pool| {
            let before = pool.stop_waits.len();
            pool.stop_waits.retain(|wait| wait.token != token);
            before != pool.stop_waits.len()
        });
        if waiting {
            self.settle_err(
                token,
                Some("session_running"),
                "The session's turn did not end after Stop",
            );
        }
    }

    /// `closeSessionTab`: the session is being deleted: close the tab holding it, as a closed tab goes, and settle once
    /// no omp of this computer has the file open. False, with nothing closed, while the owner's run or compaction is
    /// in flight.
    pub(super) async fn close_session_tab(
        &self,
        token: u64,
        path: &str,
        device: Option<&str>,
    ) -> R<()> {
        let Some(key) = self.close_owner(path, device).await? else {
            self.settle_ok(token, Value::from(false));
            return Ok(());
        };
        let ctx = self.clone();
        super::spawn(async move {
            let waited = ctx.out.ask_later("exiting", &json!({"key": key})).await;
            match waited {
                Ok(_) => ctx.settle_ok(token, Value::from(true)),
                Err(error) => ctx.settle_err(token, Some(&error.code), &error.message),
            }
        });
        Ok(())
    }

    /// Close the session's tab in whichever window owns it. Both the mirror and a
    /// direct IPC request must wait for the returned key's process before deleting.
    pub(super) async fn close_owner(&self, path: &str, device: Option<&str>) -> R<Option<String>> {
        let fallback_key = owner_key(device, path);
        let found = self.with(|pool| {
            pool.find_owner(device, path)
                .and_then(|(matched_key, owner)| {
                    pool.entry(&owner.tab_id).map(|entry| {
                        (
                            matched_key,
                            entry.tab_id.clone(),
                            entry.win_id,
                            entry.reject_close_busy(),
                        )
                    })
                })
        });
        let key = if let Some((matched_key, tab, win, busy)) = found {
            if busy {
                return Ok(None);
            }
            if self
                .release_entry(&tab, None, None, true, false, None)
                .await?
                .is_none()
            {
                if self.with(|pool| pool.entry(&tab).is_some_and(Entry::reject_close_busy)) {
                    return Ok(None);
                }
            } else {
                self.notify_window_tabs_changed(win).await?;
                self.send_tab_list(win, Some(std::slice::from_ref(&tab)), None)
                    .await?;
            }
            matched_key
        } else {
            fallback_key
        };
        Ok(Some(key))
    }

    /// `routeSideChannel`: route a renderer side-channel response to the sidecar that raised the request (F-UI-ORIGIN),
    /// tracked by request id at forward time, not the window's active tab. The response consumes the route once the
    /// sidecar took it. False when the id is unknown. A shared tab's ask takes the first answer: `responder`'s closes
    /// the other windows' cards, and an answer from another window after it is refused (`already_answered`), even
    /// while the first is still on its way. `agent` is the agent that answers in a person's place (`agent_actor`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn route_side_channel(
        &self,
        finish: impl FnOnce(&Ctx, R<bool>) + 'static,
        id: &str,
        frame: &Value,
        tab: Option<&str>,
        responder: Option<i64>,
        claim: Option<u64>,
        agent: Option<String>,
        submitted: bool,
    ) {
        // A paired computer forwards the displayed id unchanged; only its host resolves the proxy.
        let proxy = id.strip_prefix(ESCALATED_PREFIX).filter(|_| {
            !self.with(|pool| {
                tab.and_then(|tab| pool.entry(tab))
                    .is_some_and(|entry| entry.device.is_some())
            })
        });
        let shown_id = id;
        let id = proxy.unwrap_or(id);
        // An agent's answer holds this question while its attachments go in: only the holder's answer passes.
        if let Err(held) = self.guard_ask(id, claim) {
            finish(self, Err(held));
            return;
        }
        enum Begin {
            Unknown,
            Refused,
            Go { seq: u64, tab: String, shared: bool },
        }
        let begin = self.with(|pool| {
            let routed = pool.routed.get(id);
            if proxy.is_some() {
                let Some(super::state::Routed::Escalated(chat)) = routed else {
                    return Begin::Unknown;
                };
                if tab != Some(chat.as_str())
                    || !responder.is_some_and(|win| {
                        pool.entry(chat).is_some_and(|entry| entry.shown_in(win))
                    })
                    || !pool.request_owners.contains(&id.to_string())
                {
                    return Begin::Unknown;
                }
            } else if routed.is_some()
                && (responder.is_some()
                    || matches!(routed, Some(super::state::Routed::Escalated(_))))
            {
                return Begin::Unknown;
            }
            if routed.is_some()
                && proxy.is_none()
                && !tab.and_then(|tab| pool.entry(tab)).is_some_and(|entry| {
                    pool.request_owners.get(&id.to_owned()) == Some(&entry.seq)
                })
            {
                return Begin::Unknown;
            }
            if routed.is_some() && pool.answering.contains(id) {
                return Begin::Refused;
            }
            let entry = match tab {
                Some(tab) if !tab.is_empty() && proxy.is_none() => pool.entry(tab),
                _ => pool
                    .request_owners
                    .get(&id.to_string())
                    .and_then(|seq| pool.by_seq(*seq).filter(|entry| pool.live(entry.seq)))
                    .or_else(|| {
                        pool.answered.get(&id.to_string()).and_then(|answered| {
                            pool.by_seq(answered.seq)
                                .filter(|entry| pool.live(entry.seq))
                        })
                    }),
            };
            let Some(entry) = entry else {
                return Begin::Unknown;
            };
            let (seq, tab_id) = (entry.seq, entry.tab_id.clone());
            let desktop = self.out.id() == super::DESKTOP;
            if desktop && proxy.is_none() && responder.is_some_and(|win| !entry.shown_in(win)) {
                return Begin::Unknown;
            }
            // Delivery removes the owner. A late viewer still gets the result
            // for this same tab generation, without granting a second delivery.
            if let Some(answered) = pool.answered.get(&id.to_string())
                && answered.seq == seq
                // A device's answer has no window (JavaScript's NaN): nobody's later answer is the same one.
                && (answered.win_id.is_none() || answered.win_id != responder)
            {
                return Begin::Refused;
            }
            if desktop {
                if pool.request_owners.get(&id.to_owned()) != Some(&seq) {
                    return Begin::Unknown;
                }
                if pool.answering.contains(id) {
                    return Begin::Refused;
                }
            }
            if submitted {
                let key = id.to_owned();
                let valid = responder.is_some()
                    && frame["id"] == shown_id
                    && pool.request_owners.get(&key) == Some(&seq)
                    && !pool.sign_in_requests.contains(&key)
                    && pool
                        .request_bodies
                        .get(&key)
                        .is_some_and(|held| held.is_work_answer(frame));
                if !valid {
                    return Begin::Unknown;
                }
            }
            let viewed = !entry.viewers.is_empty() || !entry.device_views.is_empty();
            let shared = responder.is_some()
                && viewed
                && pool.request_owners.get(&id.to_string()) == Some(&seq);
            if shared {
                pool.remember_answered(id, seq, responder);
            }
            pool.answering.insert(id.to_string());
            Begin::Go {
                seq,
                tab: tab_id,
                shared,
            }
        });
        let (seq, tab, shared) = match begin {
            Begin::Unknown => {
                finish(self, Ok(false));
                return;
            }
            Begin::Refused => {
                finish(
                    self,
                    Err(super::state::fault(
                        "already_answered",
                        "Another window already answered this request",
                    )),
                );
                return;
            }
            Begin::Go { seq, tab, shared } => (seq, tab, shared),
        };
        let ctx = self.clone();
        let mut frame = frame.clone();
        if proxy.is_some() {
            frame["id"] = json!(id);
        }
        let id = id.to_string();
        let label = ctx.with(|p| p.request_bodies.get(&id).map(|held| held.label.clone()));
        let choice = describe_answer(&frame, label.as_deref().unwrap_or_default());
        // Capture the sender before yielding. A replacement can reuse the same tab and request id.
        let native = ctx.out.id() == super::DESKTOP;
        let peer = native
            .then(|| ctx.with(|p| p.by_seq(seq)?.remote_tab()))
            .flatten();
        let local = (native && peer.is_none())
            .then(|| super::desktop_events::answer_target(&ctx, &tab, &frame));
        super::spawn(async move {
            // The holder's answer ends its claim whether or not it was delivered (the question reopens to anyone).
            struct EndClaim(Ctx, String, Option<u64>);
            impl Drop for EndClaim {
                fn drop(&mut self) {
                    if let Some(claim) = self.2 {
                        self.0.release_request(&self.1, claim);
                    }
                }
            }
            let _ends = EndClaim(ctx.clone(), id.clone(), claim);
            let actor = match agent {
                Some(agent) => agent,
                None if submitted => "person".to_owned(),
                None => "unknown".to_owned(),
            };
            let delivered = match (peer, local) {
                (Some(peer), _) => {
                    let frame = super::question_log::for_host(frame.clone(), &actor);
                    super::desktop_paired::answer(peer, frame).await
                }
                (_, Some(Ok((lane, spawn)))) => lane.side_channel(frame.clone(), spawn).await,
                (_, Some(Err(error))) => Err(error),
                (_, None) => ctx
                    .out
                    .ask_later(
                        "sideChannelLater",
                        &json!({"tab": tab, "frame": frame, "actor": actor}),
                    )
                    .await
                    .map(|_| ()),
            };
            ctx.with(|pool| {
                if delivered.is_err() && shared {
                    // Not delivered: the card stays open everywhere and any window may answer again.
                    pool.answered.remove(&id);
                }
                pool.answering.remove(&id);
            });
            if let Err(error) = delivered {
                // A page that joined or reloaded during delivery did not see this question.
                ctx.replay_failed_question(seq, &id);
                finish(&ctx, Err(error));
                return;
            }
            let result = ctx
                .route_answered(seq, &id, &frame, responder, shared, &choice, &actor)
                .await;
            finish(&ctx, result.map(|()| true));
        });
    }

    /// Close this exact open request once. The receipt describes a host submission, not an ACK from stock.
    pub(super) fn take_answer(&self, seq: u64, id: &str, frame: &Value, actor: &str) -> bool {
        let (open, record) = self.with(|pool| {
            let key = id.to_owned();
            if pool.request_owners.get(&key) != Some(&seq) {
                return (false, None);
            }
            self.log_question(pool, id, Some(frame), actor);
            // The receipt's reader knows a person, a bot or neither.
            let actor = if actor == super::question_log::AGENT { "unknown" } else { actor };
            pool.request_owners.remove(&key);
            let record = pool.by_seq(seq).filter(|entry| entry.device.is_none() && !entry.hosted_view)
                .filter(|_| frame["id"] == id && !pool.sign_in_requests.contains(&key)
                    && pool.request_bodies.get(&key).is_some_and(|held| held.is_work_answer(frame)))
                .map(|entry| json!({"k": "workAnswer", "tab": entry.tab_id, "requestId": id, "actor": actor}));
            (true, record)
        });
        if let Some(record) = record {
            self.push(&record);
        }
        open
    }

    /// What follows a delivered answer: the request closes, observers hear it, the other windows' cards close.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn route_answered(
        &self,
        seq: u64,
        id: &str,
        frame: &Value,
        responder: Option<i64>,
        shared: bool,
        choice: &str,
        actor: &str,
    ) -> R<()> {
        let open = self.take_answer(seq, id, frame, actor);
        if open {
            let (tab, title) = self.with(|pool| {
                let title = pool
                    .request_bodies
                    .get(&id.to_string())
                    .and_then(|held| held.request.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                (
                    pool.by_seq(seq)
                        .map(|entry| entry.tab_id.clone())
                        .unwrap_or_default(),
                    title,
                )
            });
            self.drop_routed(id, responder);
            self.announce(json!({
                "type": "askClosed", "tabId": tab, "requestId": id,
                "answered": {"title": title, "choice": choice},
            }))
            .await?;
            self.on_running_change().await?;
        }
        // No window answered (an agent's `momo_session_answer`): every window still shows the card, and the tab's
        // sidebar row its waiting mark, until told; stock omp sends nothing when an ask is answered.
        if shared || (open && responder.is_none()) {
            self.send_answered_elsewhere(seq, id, responder, None);
        }
        Ok(())
    }

    pub(super) fn ready_owner(&self, path: &str, device: Option<&str>) -> Option<String> {
        self.with(|pool| {
            pool.owner_entry(device, path)
                .filter(|entry| entry.status == "ready")
                .map(|entry| entry.tab_id.clone())
        })
    }

    async fn owner_command(&self, tab: &str, command: &Value) -> R<Value> {
        self.out
            .ask_later("rpc", &json!({"tab":tab,"command":command}))
            .await
    }

    /// `commandForSession`: send a command to the ready tab attached to `path`, mid-run or not. Null until the owner's
    /// process is ready.
    pub(super) async fn command_for_session(
        &self,
        token: u64,
        path: &str,
        command: &Value,
        device: Option<&str>,
    ) -> R<()> {
        let tab = self.ready_owner(path, device);
        let Some(tab) = tab else {
            self.settle_ok(token, Value::Null);
            return Ok(());
        };
        let ctx = self.clone();
        let command = command.clone();
        super::spawn(async move {
            match ctx.owner_command(&tab, &command).await {
                Ok(response) => ctx.settle_ok(token, response),
                Err(error) => ctx.settle_err(token, Some(&error.code), &error.message),
            }
        });
        Ok(())
    }

    /// `releaseIdle`: give a quiet tab's omp back while memory is short (`try_sleep`). Settles whether it went asleep.
    pub(super) async fn release_idle(&self, token: u64, tab: &str) -> R<()> {
        let ctx = self.clone();
        let tab = tab.to_string();
        super::spawn(async move {
            match ctx.try_sleep(&tab).await {
                Ok(outcome) => ctx.settle_ok(token, Value::from(outcome.is_ok())),
                Err(error) => ctx.settle_err(token, Some(&error.code), &error.message),
            }
        });
        Ok(())
    }

    /// `sleepWorkspace`: the person's Sleep workspace (after Orca's workspace sleep,
    /// `runtime/workspaces/sleep/*` at d75eb51c, MIT): every tab of this computer whose folder is `path` or inside it
    /// goes asleep by the same checks as an idle release (`try_sleep`), each keeping its session and waking on it when
    /// shown or messaged. A tab that is shown, working, asked something, holds a draft, or whose backend cannot sleep
    /// stays, and the answer says why. Settles `{slept: [{tabId, label}], kept: [{tabId, label, reason}]}`.
    pub(super) async fn sleep_workspace(&self, token: u64, path: &str) -> R<()> {
        let inside = self.workspace_tabs(path).await?;
        let ctx = self.clone();
        super::spawn(async move {
            ctx.settle_ok(token, ctx.sleep_tabs(inside).await);
        });
        Ok(())
    }

    pub(super) async fn workspace_tabs(&self, path: &str) -> R<Vec<String>> {
        let tabs: Vec<String> = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| !entry.hosted_view && entry.device.is_none())
                .map(|entry| entry.tab_id.clone())
                .collect()
        });
        let facts = self.location_facts(&tabs).await?;
        let inside: Vec<String> = tabs
            .into_iter()
            .filter(|tab| {
                facts[tab.as_str()]["cwd"]
                    .as_str()
                    .is_some_and(|cwd| crate::disk::cleanup_holds(path, cwd))
            })
            .collect();
        Ok(inside)
    }

    pub(super) async fn sleep_tabs(&self, inside: Vec<String>) -> Value {
        let mut slept = Vec::new();
        let mut kept = Vec::new();
        for tab in inside {
            let label = self.with(|pool| {
                pool.entry(&tab).map(|entry| {
                    entry
                        .title
                        .clone()
                        .flatten()
                        .filter(|title| !title.is_empty())
                        .or_else(|| entry.auto_title.clone().flatten().filter(|t| !t.is_empty()))
                        .unwrap_or_else(|| entry.tab_id.clone())
                })
            });
            match self.try_sleep(&tab).await {
                Ok(Ok(())) => slept.push(json!({"tabId": tab, "label": label})),
                Ok(Err(reason)) => {
                    kept.push(json!({"tabId": tab, "label": label, "reason": reason}));
                }
                Err(error) => kept.push(json!({
                    "tabId": tab, "label": label, "reason": "failed", "error": error.message
                })),
            }
        }
        json!({"slept": slept, "kept": kept})
    }

    /// One tab put to sleep if it may go: checked, then (omp) stock's own settle predicate (`isSettled`), then checked
    /// once more right before the sleep. Another backend's tab (a provider CLI or a Direct API, `sidecar/agent_lane.rs`)
    /// hibernates through `AgentAdapter::hibernate` and keeps its resume handle; only a backend that can hibernate goes,
    /// and omp's settle predicate is omp's alone. `Err(reason)` names why it stayed.
    pub(super) async fn try_sleep(&self, tab: &str) -> R<Result<(), &'static str>> {
        let Some((seq, backend, bound)) = self.with(|pool| {
            let entry = pool.entry(tab)?;
            let bound = entry.page.lane.clone().zip(entry.local_lane.clone());
            Some((entry.seq, entry.backend, bound))
        }) else {
            return Ok(Err("gone"));
        };
        let omp = backend.is_none_or(|backend| backend.kind() == crate::agent::BackendKind::Omp);
        let facts = self.facts(&[tab.to_string()]).await?;
        if !self.with(|pool| pool.live(seq)) {
            return Ok(Err("gone"));
        }
        if backend.is_some_and(|backend| !backend.capabilities().idle_hibernation) {
            return Ok(Err("cannot-sleep"));
        }
        let ready = if omp {
            facts[tab]["rpc"].as_bool() == Some(true)
        } else {
            facts[tab]["sleep"].as_bool() == Some(true)
        };
        if !ready {
            return Ok(Err("not-running"));
        }
        if !self.with(|pool| pool.is_quiet(tab, &facts[tab])) {
            return Ok(Err("in-use"));
        }
        if omp {
            let response = self.stock_state(tab).await;
            let settled = response
                .ok()
                .filter(|response| response["success"].as_bool() == Some(true))
                .is_some_and(|response| {
                    let data = &response["data"];
                    data.is_object()
                        && data["isSettled"].as_bool() == Some(true)
                        && data["isStreaming"].as_bool() != Some(true)
                });
            if !settled {
                return Ok(Err("unsettled"));
            }
        }
        let final_facts = self.facts(&[tab.to_string()]).await?;
        let quiet = || {
            self.with(|pool| {
                pool.live(seq)
                    && pool.is_quiet(tab, &final_facts[tab])
                    && facts[tab]["laneTab"] == final_facts[tab]["laneTab"]
                    && facts[tab]["stockSpawn"] == final_facts[tab]["stockSpawn"]
            })
        };
        if !quiet() {
            return Ok(Err("in-use"));
        }
        let slept =
            if let (Some((id, lane)), Some(spawn)) = (bound, facts[tab]["stockSpawn"].as_u64()) {
                if self.out.id() == super::DESKTOP {
                    if !quiet() {
                        return Ok(Err("in-use"));
                    }
                    let Some(order) = self.with(|pool| {
                        let next = pool.desktop.as_mut()?.next.get_mut(tab)?;
                        let order = *next;
                        *next += 1;
                        Some(order)
                    }) else {
                        return Ok(Err("gone"));
                    };
                    return Ok(if lane.sleep_stock(&id, order, Some(spawn)).await {
                        Ok(())
                    } else {
                        Err("in-use")
                    });
                }
                let mut ticket = json!({"tab": tab, "lane": id, "spawn": spawn});
                let reservation = self.ask("reserveStockSleep", ticket.clone()).await?;
                let Some(order) = reservation["seq"].as_u64() else {
                    return Ok(Err("in-use"));
                };
                if !lane.sleep_stock(&id, order, quiet().then_some(spawn)).await {
                    return Ok(Err("in-use"));
                }
                ticket["seq"] = json!(order);
                ticket["generation"] = reservation["generation"].clone();
                self.ask("confirmStockSleep", ticket).await?
            } else {
                self.out.ask_later("sleep", &json!({"tab": tab})).await?
            };
        Ok(if slept == true { Ok(()) } else { Err("gone") })
    }

    /// `settleFacts`: what the settle diagnostic and the turn-wait line log ([`Ctx::settle_facts_of`]).
    pub(super) async fn settle_facts(&self, token: u64, tab: &str) -> R<()> {
        let ctx = self.clone();
        let tab = tab.to_string();
        super::spawn(async move {
            match ctx.settle_facts_of(&tab).await {
                Ok(facts) => ctx.settle_ok(token, facts),
                Err(error) => ctx.settle_err(token, Some(&error.code), &error.message),
            }
        });
        Ok(())
    }

    /// The settle checks read only stock fields. The page's get_state also needs composer and bridge state.
    async fn stock_state(&self, tab: &str) -> R<Value> {
        let local = self.with(|pool| pool.entry(tab).and_then(|entry| entry.local_lane.clone()));
        if let Some(lane) = local
            && let Some(state) = lane
                .command(
                    crate::sidecar::LocalCommand::stock_state(),
                    crate::sidecar::COMMAND_TIMEOUT,
                )
                .await?
        {
            return Ok(state);
        }
        self.out
            .ask_later("rpc", &json!({"tab": tab, "command": {"type":"get_state"}}))
            .await
    }

    /// Stock's own settle predicate inputs (`get_state`) and the pool's run flags for the tab; `{gone: true}` for a tab
    /// the pool no longer holds. A failed `get_state` is the error.
    pub(super) async fn settle_facts_of(&self, tab: &str) -> R<Value> {
        if !self.with(|pool| pool.has(tab)) {
            return Ok(json!({"gone": true}));
        }
        let response = self.stock_state(tab).await?;
        let data = response.get("data").cloned().unwrap_or(Value::Null);
        let count = |key: &str| data["queuedMessages"][key].as_array().map_or(0, Vec::len);
        let mut stock = Map::new();
        for key in [
            "isSettled",
            "isStreaming",
            "isCompacting",
            "queuedMessageCount",
            "hasPendingAsyncWork",
        ] {
            if let Some(value) = data.get(key) {
                stock.insert(key.into(), value.clone());
            }
        }
        stock.insert(
            "queued".into(),
            json!({"steering": count("steering"), "followUp": count("followUp")}),
        );
        if let Some(value) = data.get("messageCount") {
            stock.insert("messageCount".into(), value.clone());
        }
        let facts = self.with(|pool| {
            let entry = pool.entry(tab)?;
            let mut facts = Map::new();
            facts.insert("stock".into(), Value::Object(stock));
            facts.insert("run".into(), entry.tracking.run.to_value());
            facts.insert("status".into(), Value::from(entry.status.clone()));
            if let Some(reason) = entry
                .tracking
                .last_outcome()
                .and_then(|last| last.get("stopReason"))
            {
                facts.insert("lastRun".into(), reason.clone());
            }
            Some(Value::Object(facts))
        });
        Ok(facts.unwrap_or_else(|| json!({"gone": true})))
    }
}

#[tokio::test]
async fn late_desktop_answer_requires_the_same_live_tab_and_a_viewer() {
    let (_dir, ctx) = super::desktop_resume::test_desktop();
    ctx.with(|pool| pool.remember_answered("q", 1, Some(7)));
    for (win, tab, refused) in [
        (8, Some("held"), false),
        (6, Some("other"), false),
        (6, Some("held"), true),
        (6, None, true),
    ] {
        let (tx, rx) = tokio::sync::oneshot::channel();
        ctx.route_side_channel(
            move |_, result| tx.send(result).unwrap(),
            "q",
            &json!({"id":"q"}),
            tab,
            Some(win),
            None,
            None,
            false,
        );
        let answer = rx.await.unwrap();
        if refused {
            assert_eq!(answer.unwrap_err().code, "already_answered");
        } else {
            assert!(!answer.unwrap());
        }
    }
}

/// #1040: a bot that passed a form on was told "The owner answered …: ." with nothing after the colon.
#[test]
fn a_forms_answer_says_what_was_chosen_and_never_a_secret() {
    let said = |data: Value, label: &str| describe_answer(&json!({"data":data}), label);
    assert_eq!(said(json!({"color":"blue"}), "Pick"), "color: blue");
    assert_eq!(
        said(json!({"name":"Sam","password":"hunter2"}), "Sign in"),
        "name: Sam"
    );
    assert_eq!(said(json!({"password":"hunter2"}), "Sign in"), "submitted");
    assert_eq!(
        said(json!({"value":"hunter2"}), "Your password"),
        "submitted"
    );
    assert_eq!(said(json!({}), "Pick"), "submitted");
    assert_eq!(
        describe_answer(&json!({"cancelled":true,"data":{"color":"blue"}}), "Pick"),
        "dismissed"
    );
}
