//! What each sidecar event does to its tab (the pool's `#wireLight` listeners). Main registers the listeners on the
//! sidecar, in the order the TypeScript did, and feeds each event here at the moment the sidecar emits it; the work
//! that needed a window, a hook, an observer or the sidecar itself comes back as items and asks, in order.

use crate::agent::journal::usable_session_title;
use serde_json::{Map, Value, json};

use super::routes::note_run_message;
use super::run::RunState;
use super::state::{
    Ctx, Kinds, LevelKey, Opening, Pool, R, Routed, StartWait, fault, highest_subagent_level,
};

impl Ctx {
    pub(super) async fn feed(
        &self,
        tab: &str,
        event: &str,
        payload: &Value,
        from_link: bool,
    ) -> R<()> {
        if !self.with(|pool| pool.has(tab)) {
            return Ok(());
        }
        match event {
            "cwd" => {
                self.with(|pool| {
                    if let Some(entry) = pool.entry_mut(tab)
                        && entry.device.is_none()
                        && !entry.hosted_view
                        && let Some(cwd) = payload.as_str()
                    {
                        entry.cwd = Some(cwd.to_owned());
                    }
                });
                Ok(())
            }
            "status" => self.feed_status(tab, payload, from_link).await,
            "hostRun" => self.feed_host_run(tab, payload).await,
            "worktreeWait" => {
                self.worktree_wait(tab, payload.clone());
                Ok(())
            }
            "sessionDeleted" => self.feed_session_deleted(tab, payload).await,
            "folderGone" => self.close_finished(&[tab.to_string()]).await,
            "shownElsewhere" => self.shown_elsewhere(tab, payload).await,
            "shared" => self.send_tab_lists(tab).await,
            "viewEnded" => self.feed_view_ended(tab).await,
            "sessionInfoUpdate" => self.feed_session_info(tab, payload).await,
            "session" => self.feed_session(tab, payload).await,
            "extensionUi" => self.feed_extension_ui(tab, payload).await,
            "openAsks" => self.feed_open_asks(tab, payload).await,
            "signIn" => self.feed_sign_in(tab, payload),
            "signInRelay" => self.feed_sign_in_relay(tab, payload),
            "promptNoAgent" => {
                let request_id = payload["id"].as_str();
                let idle = self.with(|pool| {
                    let Some(entry) = pool.entry_mut(tab) else {
                        return false;
                    };
                    entry.tracking.run.clear_prompt_no_agent(request_id)
                        && entry.quota_retry.as_ref().is_some_and(|retry| {
                            !entry.tracking.run.pending_starts.contains_key(&retry.token)
                        })
                        && entry.cancel_quota_retry()
                        && !entry.busy()
                });
                if idle {
                    self.quota_idle(tab).await?;
                }
                Ok(())
            }
            "settle" => {
                let settled = payload["settled"].as_bool().unwrap_or(true);
                let frame = payload["frame"]
                    .as_str()
                    .unwrap_or("session_settled")
                    .to_string();
                self.settle(tab, settled, &frame).await
            }
            "awaitingConnection" => {
                self.set_awaiting_connection(tab, payload.as_bool().unwrap_or(false))
                    .await
            }
            "scheduledRetry" => {
                let retry = (!payload.is_null()).then(|| payload.clone());
                self.set_scheduled_retry(tab, retry).await
            }
            "cutOff" => {
                self.set_cut_off(tab, payload.as_str().map(str::to_owned))
                    .await
            }
            "events" => self.feed_events(tab, payload).await,
            // C5 (`page.rs`): what a tab without a lane pushes, and the tab's lane.
            "lane" => {
                self.name_lane(tab, payload.as_str().map(str::to_owned));
                Ok(())
            }
            "pageEvents" => {
                let list = |value: &Value| value.as_array().cloned();
                let Some(events) = list(&payload["events"]) else {
                    return Ok(());
                };
                // Main fed the batch: the rules read it in the same call, as `feed("events")` did.
                let projected = self.page_batch(tab, events, list(&payload["host"]));
                if projected.is_empty() {
                    return Ok(());
                }
                Box::pin(self.feed(tab, "events", &Value::Array(projected), false)).await
            }
            "pageSubagent" => {
                self.page_subagent(tab, payload.clone());
                Ok(())
            }
            "pageForward" => {
                if let Some(key) = payload["key"].as_str() {
                    self.page_forward(tab, key, payload["payload"].clone());
                }
                Ok(())
            }
            "pageStatus" => {
                self.page_status(tab, payload);
                Ok(())
            }
            "pageFlush" => {
                self.page_flush(tab);
                Ok(())
            }
            "mainStream" => {
                let full = payload.as_bool() == Some(true);
                self.with(|pool| {
                    if let Some(entry) = pool.entry_mut(tab) {
                        entry.page.main_full = full;
                    }
                });
                Ok(())
            }
            "resumeHandle" => self.feed_resume_handle(tab, payload).await,
            "backendResolved" => self.feed_backend_resolved(tab, payload).await,
            other => Err(fault("no_event", format!("The pool hears no `{other}`"))),
        }
    }

    pub(super) fn worktree_wait(&self, tab: &str, payload: Value) {
        if let Some(wins) = self.with(|pool| pool.entry(tab).map(Pool::windows_of)) {
            self.send(wins, "WORKTREE_WAIT", payload);
        }
    }

    async fn feed_backend_resolved(&self, tab: &str, payload: &Value) -> R<()> {
        let Ok(backend) = serde_json::from_value::<crate::agent::BackendId>(payload.clone()) else {
            return Ok(());
        };
        let owner_win = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            entry.backend = Some(backend);
            Some(entry.win_id)
        });
        if let Some(win) = owner_win {
            self.forward_status(tab).await?;
            self.notify_window_tabs_changed(win).await?;
        }
        Ok(())
    }

    async fn feed_resume_handle(&self, tab: &str, payload: &Value) -> R<()> {
        // A new conversation (⌘N on another backend): the old handle and its journal go, so neither the saved layout
        // nor Reopen Closed Tab brings the old conversation back before the new one has a handle of its own.
        if payload.is_null() {
            let owner_win = self.with(|pool| {
                let entry = pool.entry_mut(tab)?;
                entry.resume_handle = None;
                entry.continued_from = None;
                Some(entry.win_id)
            });
            let Some(win) = owner_win else {
                return Ok(());
            };
            self.unregister_session_file(tab).await?;
            return self.notify_window_tabs_changed(win).await;
        }
        let Ok(handle) = serde_json::from_value::<crate::agent::ResumeHandle>(payload.clone())
        else {
            return Ok(());
        };
        let owner = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            // A background worker can retire before the next get_state. Its handle
            // already names the journal, including promotion from a pending id.
            let file = (Some(handle.backend) == entry.backend
                && handle.backend != crate::agent::BackendId::Omp
                && crate::schedules::rules::native_session_id(&handle.native_id)
                && entry.session_file.as_ref() != Some(&handle.native_id))
            .then(|| handle.native_id.clone());
            // A later update of the same handle (e.g. a title) keeps the transition
            // for viewers catching up from the tab list. Another file supersedes it.
            if let Some(next) = &file {
                entry.continued_from = payload["continuedFromId"]
                    .as_str()
                    .filter(|&old| {
                        !entry.moving_runtime()
                            && entry.session_change.is_none()
                            && entry.session_file.as_deref() == Some(old)
                            && !crate::agent::journal::is_pending_native_id(old)
                            && entry.resume_handle.as_ref().is_some_and(|prior| {
                                prior.native_id == old
                                    && prior.backend == handle.backend
                                    && prior.account_id() == handle.account_id()
                            })
                    })
                    .map(|old| (old.to_owned(), next.clone()));
            }
            entry.resume_handle = Some(handle);
            Some((entry.win_id, file))
        });
        if let Some((win, file)) = owner {
            if let Some(file) = file {
                return self
                    .feed_session(tab, &json!({"sessionId":file,"sessionFile":file}))
                    .await;
            }
            self.notify_window_tabs_changed(win).await?;
            // The windows hold the handle too (Reopen Closed Tab hands it back): a handle that changed (its title
            // renamed, a speed) reaches them at once, not with the next status.
            self.forward_status(tab).await?;
        }
        Ok(())
    }

    async fn feed_status(&self, tab: &str, payload: &Value, from_link: bool) -> R<()> {
        let status = payload["status"].as_str().unwrap_or("").to_string();
        let session_ended = payload["sessionEnded"].as_bool() == Some(true);
        let (seq, owned_requests, host_sign_in) = self.with(|pool| {
            let terminal = matches!(status.as_str(), "error" | "exited")
                && !from_link
                && !session_ended
                && payload["sessionHeld"] != true
                && payload["reconnecting"] != true;
            let next = pool.retry_serial + 1;
            let Some(entry) = pool.entry_mut(tab) else {
                return (0, Vec::new(), None);
            };
            let host = super::HostCloseTurn::from_payload(payload);
            // Only the host can attest a paired process exit. An older host without a stamp keeps the tab.
            if terminal && (entry.device.is_none() || host.is_some()) {
                if entry
                    .terminal_close
                    .as_ref()
                    .is_none_or(|(_, previous)| previous != &host)
                {
                    entry.terminal_close = Some((next, host));
                }
            } else {
                entry.terminal_close = None;
            }
            let used_next = entry
                .terminal_close
                .as_ref()
                .is_some_and(|(turn, _)| *turn == next);
            entry.status = status.clone();
            entry.sync_local_status(payload);
            entry.session_held =
                status == "error" && payload["sessionHeld"].as_bool() == Some(true);
            // The desktop lane reports stderr and restart details directly on the
            // status. Older mirrors wrap the same fields in failure.
            entry.failure = payload.get("failure").filter(|v| v.is_object()).cloned();
            if matches!(status.as_str(), "error" | "restarting" | "exited") {
                for key in ["message", "code", "restart"] {
                    if let Some(value) = payload.get(key).filter(|v| !v.is_null()) {
                        let failure = entry.failure.get_or_insert_with(|| json!({}));
                        if failure[key].is_null() {
                            failure[key] = value.clone();
                        }
                    }
                }
            }
            entry.start_wait = if status != "starting" {
                None
            } else if payload["slow"].as_bool() == Some(true) {
                Some(StartWait::Slow(
                    payload["message"].as_str().map(str::to_string),
                ))
            } else if payload["queued"].as_bool() == Some(true) {
                Some(StartWait::Queued)
            } else {
                None
            };
            // A synthetic reattach start can invalidate the prior omp's turn without withdrawing its replayed asks.
            let replaced = payload.get("hostTurn").is_some_and(Value::is_null);
            if entry.device.is_some() && (!from_link || replaced) && !session_ended {
                let new_omp = replaced
                    || status == "restarting"
                    || (status == "starting" && entry.start_wait.is_none());
                entry.tracking.host_status(payload, new_omp);
            }
            let seq = entry.seq;
            let mut host_sign_in = None;
            // A restart/exit kills any in-flight run along with the process, and the asks and approvals it had
            // open: the next process never heard of them. A paired host's link blip is no such exit, and Windows
            // ending the session is neither: the next launch continues it from the marker these facts write.
            let mut owned = Vec::new();
            if status != "ready" && !session_ended {
                if !from_link && status == "starting" {
                    entry.ui_state = None;
                }
                if from_link {
                    if entry.busy() {
                        entry.run_across_link = true;
                    }
                } else {
                    // The omp died under the tab and comes back by itself: the resume rules continue what it was doing.
                    if status == "restarting" {
                        entry.exits += 1;
                    }
                    entry.cancel_quota_retry();
                    entry.tracking.run.reset_preserving_preparing();
                    entry.run_across_link = false;
                }
                if !from_link {
                    host_sign_in = Some(
                        entry
                            .host_sign_ins
                            .take()
                            .and_then(|ids| ids.last().cloned()),
                    );
                    owned = pool
                        .request_owners
                        .iter()
                        .filter(|(_, owner)| **owner == seq)
                        .map(|(id, _)| id.clone())
                        .collect();
                }
            } else if entry.run_across_link && !from_link {
                // An older host re-sends no run state: its turn may have ended unseen, so it reads as over.
                entry.run_across_link = false;
                entry.tracking.run.reset_preserving_preparing();
            }
            if used_next {
                pool.retry_serial = next;
            }
            (seq, owned, host_sign_in)
        });
        if seq == 0 {
            return Ok(());
        }
        for id in owned_requests {
            let removed = self.with(|pool| {
                self.log_question(pool, &id, None, "");
                pool.request_owners.remove(&id).is_some()
            });
            if removed {
                self.announce_ask_closed(tab, &id).await?;
            }
        }
        // The host's `login`s ran on that omp and died with it; their outcome went unseen.
        if let Some(Some(provider)) = host_sign_in {
            self.sign_in_ended(tab, Some(provider), None);
        }
        self.forward_status(tab).await?;
        // Every new omp starts with its subagent stream off: ask as it becomes ready, before anything can spawn a
        // subagent, whether a window shows the tab or not.
        if status == "ready" {
            let level = self.with(|pool| {
                let entry = pool.entry(tab);
                highest_subagent_level(
                    entry
                        .and_then(|entry| entry.subagent_levels.as_ref())
                        .into_iter()
                        .flatten()
                        .map(|(_, level)| level.as_str()),
                )
            });
            self.push(&json!({"k": "command", "tab": tab, "command": {"type": "set_subagent_subscription", "level": level}}));
        }
        self.on_running_change().await
    }

    /// The host's reading of the turn on a re-attach (sent before its status): what the lost link hid of its start or end.
    async fn feed_host_run(&self, tab: &str, reading: &Value) -> R<()> {
        let changed = self.with(|pool| {
            let now = pool.clock();
            let mut serial = pool.retry_serial;
            let entry = pool.entry_mut(tab)?;
            let was_busy = entry.busy();
            entry.run_across_link = false;
            entry.tracking.run = RunState::from_reading(reading, Some(&entry.tracking.run), now);
            let outcome_changed =
                entry.device.is_some() && entry.tracking.read_host_outcome(reading, &mut serial);
            let busy_changed = entry.busy() != was_busy;
            pool.retry_serial = serial;
            Some((busy_changed, outcome_changed))
        });
        let Some((busy_changed, outcome_changed)) = changed else {
            return Ok(());
        };
        if !busy_changed && !outcome_changed {
            return Ok(());
        }
        self.forward_status(tab).await?;
        self.on_running_change().await?;
        if busy_changed {
            self.announce_run(tab).await?;
        }
        Ok(())
    }

    /// A paired host deleted this session while the tab was away: it closes here as a delete from this device would,
    /// and stays deleted for every later restore.
    async fn feed_session_deleted(&self, tab: &str, payload: &Value) -> R<()> {
        let (device, win, backend) = self.with(|pool| {
            let entry = pool.entry(tab);
            (
                entry.and_then(|entry| entry.device.clone()),
                entry.map_or(0, |entry| entry.win_id),
                entry.and_then(|entry| entry.backend),
            )
        });
        if let (Some(path), Some(device)) =
            (payload.as_str().filter(|path| !path.is_empty()), &device)
            && !device.is_empty()
        {
            // A native session's tombstone blocks only its backend's session of that id.
            crate::sessions::deleted::add_of(path, Some(device), backend);
        }
        if !self.with(|pool| pool.has(tab)) {
            return Ok(());
        }
        self.release(tab).await?;
        self.notify_window_tabs_changed(win).await?;
        self.send_tab_list(win, Some(&[tab.to_string()]), None)
            .await
    }

    async fn feed_view_ended(&self, tab: &str) -> R<()> {
        let Some(win) = self.with(|pool| pool.entry(tab).map(|entry| entry.win_id)) else {
            return Ok(());
        };
        self.release(tab).await?;
        self.notify_window_tabs_changed(win).await?;
        self.send_tab_list(win, None, None).await
    }

    async fn feed_session_info(&self, tab: &str, frame: &Value) -> R<()> {
        let unregister = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            if let Some(title) = frame
                .get("title")
                .filter(|v| v.as_str().is_none_or(usable_session_title))
            {
                entry.title = Some(title.as_str().map(str::to_string));
                entry.title_source = frame
                    .get("titleSource")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            let mut changed = false;
            if let Some(id) = frame.get("sessionId").and_then(Value::as_str) {
                let previous = entry.session_id.replace(id.to_string());
                // Another session's automatic title is not this one's.
                if previous.as_deref().is_some_and(|previous| previous != id) {
                    entry.auto_title = None;
                    changed = true;
                }
            }
            Some(changed)
        });
        let Some(unregister) = unregister else {
            return Ok(());
        };
        // F-OWN: the session under this tab changed (switch / new session / crash-restart): the cached file→owner
        // mapping is stale. The first attach keeps the acquire-time registration.
        if unregister {
            self.unregister_session_file(tab).await?;
        }
        self.with(|pool| {
            if let Some(entry) = pool.entry_mut(tab)
                && let Some(auto) = frame
                    .get("autoTitle")
                    .filter(|v| v.as_str().is_none_or(usable_session_title))
            {
                entry.auto_title = Some(auto.as_str().map(str::to_string));
            }
        });
        // Session meta changes ride the light channel too, so a background tab's title/id updates without waiting
        // for a status flip.
        self.forward_status(tab).await
    }

    /// Every get_state the sidecar answers (hydrate, health check, heartbeat) reports the live session: one push, so
    /// the renderer sees one session change, not an id change followed by a path change.
    async fn feed_session(&self, tab: &str, identity: &Value) -> R<()> {
        let before = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            let previous_id = entry.session_id.clone();
            let previous_file = entry.session_file.clone();
            let previous_title = entry.title.clone();
            let promoted = previous_file
                .as_deref()
                .is_some_and(crate::agent::journal::is_pending_native_id)
                && identity["sessionFile"].as_str().is_some_and(|file| {
                    !crate::agent::journal::is_pending_native_id(file)
                        && entry
                            .resume_handle
                            .as_ref()
                            .is_some_and(|h| h.native_id == file)
                });
            if let Some(id) = identity["sessionId"].as_str().filter(|id| !id.is_empty()) {
                entry.session_id = Some(id.to_string());
            }
            let switched = !promoted && previous_id.is_some() && entry.session_id != previous_id;
            // The live omp's name is the session's name. Another session now under this tab without a name drops the
            // old one's; the same session reported without one keeps it.
            if let Some(name) = identity["sessionName"]
                .as_str()
                .filter(|name| usable_session_title(name))
            {
                entry.title = Some(Some(name.to_string()));
            } else if switched {
                entry.title = None;
            }
            if switched {
                entry.auto_title = None;
            }
            Some((previous_id, previous_file, previous_title, entry.win_id))
        });
        let Some((previous_id, previous_file, previous_title, win)) = before else {
            return Ok(());
        };
        match identity["sessionFile"]
            .as_str()
            .filter(|file| !file.is_empty())
        {
            Some(file) => self.register_session_file(tab, file).await?,
            None => self.unregister_session_file(tab).await?,
        }
        let (unchanged, file_changed) = self.with(|pool| {
            let entry = pool.entry(tab);
            (
                entry.is_some_and(|entry| {
                    entry.session_id == previous_id
                        && entry.session_file == previous_file
                        && entry.title == previous_title
                }),
                entry.is_some_and(|entry| entry.session_file != previous_file),
            )
        });
        if unchanged {
            return Ok(());
        }
        self.forward_status(tab).await?;
        if file_changed {
            self.notify_window_tabs_changed(win).await?;
        }
        Ok(())
    }

    /// Extension UI rides the light channel: a background agent's ask/confirm blocks until answered, so it must reach
    /// that tab's runtime, and widgets/status/notify set while hidden must be current when the tab comes back.
    async fn feed_extension_ui(&self, tab: &str, payload: &Value) -> R<()> {
        let request = &payload["request"];
        let kinds = Kinds::of(&payload["kinds"]);
        let seq = self.with(|pool| pool.entry(tab).map(|entry| entry.seq));
        let Some(seq) = seq else {
            return Ok(());
        };
        let mut held_for_routing = false;
        if kinds.blocking {
            // A question of a run another session started waits off the owner's windows while agentctl decides whose
            // it is (`route_ask`): the bot that asked for the work, or the owner.
            let origin = self.with(|pool| {
                Ctx::hold_request(
                    pool,
                    seq,
                    request,
                    kinds,
                    &payload["kinds"]["label"],
                    payload["laneSpawn"].as_u64(),
                );
                let origin = Ctx::routable_origin(pool, seq, request, kinds);
                if let (Some(_), Some(id)) = (&origin, request["id"].as_str()) {
                    pool.routed.insert(id.to_string(), Routed::Deciding);
                }
                origin
            });
            held_for_routing = origin.is_some();
            self.on_running_change().await?;
            self.announce_ask(tab, request, kinds, origin.as_ref())
                .await?;
        } else if request["method"] == "cancel" {
            // omp withdrew the request (timeout, abort): no response will follow.
            let target = request["targetId"].as_str().unwrap_or("").to_string();
            let owned = self.with(|pool| pool.request_owners.get(&target) == Some(&seq));
            if owned {
                self.with(|pool| {
                    self.log_question(pool, &target, None, "");
                    pool.request_owners.remove(&target)
                });
                self.announce_ask_closed(tab, &target).await?;
                self.on_running_change().await?;
            }
        }
        let (frame, wins) = self.with(|pool| {
            if let Some(entry) = pool.by_seq_mut(seq) {
                Ctx::keep_ui_state(entry, request);
                // Record the callback only on the original stock event. A UI
                // resnapshot may rebuild a sign-in link but cannot rearm it.
                if entry.sign_ins > 0
                    && entry.device.is_none()
                    && request["method"] == "open_url"
                    && request["launchUrl"].is_string()
                {
                    entry.sign_in_callback = request["url"]
                        .as_str()
                        .and_then(crate::remotebytes::signin::loopback_callback);
                }
            }
            let held = held_for_routing;
            let frame = Ctx::ui_frame(pool, seq, request, kinds);
            let wins = if held {
                Vec::new()
            } else {
                pool.by_seq(seq).map(Pool::windows_of).unwrap_or_default()
            };
            (frame, wins)
        });
        if !held_for_routing && matches!(request["method"].as_str(), Some("ask" | "form")) {
            self.send_view_question(tab, request);
        }
        self.send(wins, "EXTENSION_UI", Value::Object(frame));
        Ok(())
    }

    /// A paired host re-attached the tab: the asks its omp holds now are the tab's whole open set.
    async fn feed_open_asks(&self, tab: &str, payload: &Value) -> R<()> {
        let requests: Vec<Value> = payload["requests"].as_array().cloned().unwrap_or_default();
        let kinds: Vec<Kinds> = payload["kinds"]
            .as_array()
            .map(|list| list.iter().map(Kinds::of).collect())
            .unwrap_or_default();
        let Some(seq) = self.with(|pool| pool.entry(tab).map(|entry| entry.seq)) else {
            return Ok(());
        };
        let open: Vec<String> = requests
            .iter()
            .filter_map(|request| request["id"].as_str().map(str::to_string))
            .collect();
        let stale: Vec<String> = self.with(|pool| {
            pool.request_owners
                .iter()
                .filter(|(id, owner)| **owner == seq && !open.contains(id))
                .map(|(id, _)| id.clone())
                .collect()
        });
        for id in stale {
            let removed = self.with(|pool| pool.request_owners.remove(&id).is_some());
            if !removed {
                continue;
            }
            self.announce_ask_closed(tab, &id).await?;
            let cancel = json!({"type": "extension_ui_request", "id": format!("withdrawn:{id}"), "method": "cancel", "targetId": id});
            let wins = self.with(|pool| pool.by_seq(seq).map(Pool::windows_of).unwrap_or_default());
            self.send(
                wins,
                "EXTENSION_UI",
                json!({"tabId": tab, "request": cancel}),
            );
        }
        for (index, request) in requests.iter().enumerate() {
            let kind = kinds.get(index).copied().unwrap_or_default();
            let id = request["id"].as_str().unwrap_or("").to_string();
            // Answered meanwhile: the list was taken before the answer reached the host.
            if self.with(|pool| pool.answering.contains(&id)) {
                continue;
            }
            // Already this tab's before the link dropped: the window notified for it then.
            let resent = self.with(|pool| pool.request_owners.get(&id) == Some(&seq));
            self.with(|pool| {
                Ctx::hold_request(
                    pool,
                    seq,
                    request,
                    kind,
                    &payload["kinds"][index]["label"],
                    None,
                )
            });
            if !resent {
                self.announce_ask(tab, request, kind, None).await?;
            }
            let (mut frame, wins) = self.with(|pool| {
                let frame = Ctx::ui_frame(pool, seq, request, kind);
                (
                    frame,
                    pool.by_seq(seq).map(Pool::windows_of).unwrap_or_default(),
                )
            });
            if resent {
                frame.insert("resent".into(), Value::from(true));
            }
            self.send(wins, "EXTENSION_UI", Value::Object(frame));
        }
        self.on_running_change().await
    }

    /// A paired host's tab runs `login` whether or not this window kept the link.
    fn feed_sign_in(&self, tab: &str, arg: &Value) -> R<()> {
        let active: Vec<String> = arg["active"]
            .as_array()
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| id.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let before = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            let before = entry.host_sign_ins.clone().unwrap_or_default();
            entry.host_sign_ins = Some(active.clone());
            Some(before)
        });
        let Some(before) = before else {
            return Ok(());
        };
        if let Some(ended) = arg.get("ended").filter(|ended| ended.is_object()) {
            let provider = ended["providerId"].as_str().map(str::to_string);
            let error = ended
                .get("error")
                .map(|error| error.as_str().map(str::to_string));
            self.sign_in_ended(tab, provider, error);
        } else if !before.is_empty() && active.is_empty() {
            self.sign_in_ended(tab, before.last().cloned(), None);
        }
        Ok(())
    }

    /// This computer stands in for the host's sign-in callback: the login panel says how the browser comes back.
    fn feed_sign_in_relay(&self, tab: &str, relay: &Value) -> R<()> {
        let wins = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            entry.sign_in_relay = (!relay.is_null()).then(|| relay.clone());
            Some(Pool::windows_of(entry))
        });
        if let Some(wins) = wins {
            self.send(wins, "SIGN_IN_RELAY", json!({"tabId": tab, "relay": relay}));
        }
        Ok(())
    }

    /// `prompt_result.sessionSettled` / `session_settled`.
    async fn settle(&self, tab: &str, settled: bool, frame: &str) -> R<()> {
        let changed = self.with(|pool| {
            let now = pool.clock();
            let entry = pool.entry_mut(tab)?;
            let was_busy = entry.busy();
            let was_settling = entry.tracking.run.settling();
            entry.tracking.run.settle(settled, now);
            Some((
                was_busy,
                was_settling,
                entry.busy(),
                entry.tracking.run.settling(),
            ))
        });
        let Some((was_busy, was_settling, busy, settling)) = changed else {
            return Ok(());
        };
        self.settle_watch_frame(tab, frame, settled);
        self.settle_watch_track(tab, settling);
        if busy == was_busy {
            // Still busy, but the turn's end now reads as background work (or the other way round).
            if settling != was_settling {
                self.forward_status(tab).await?;
            }
            return Ok(());
        }
        self.forward_status(tab).await?;
        self.on_running_change().await?;
        self.announce_run(tab).await?;
        self.schedule_omp_restart(tab);
        self.schedule_extension_apply(tab);
        Ok(())
    }

    /// Agent-end means one run yielded; upstream prompt/session-settled frames keep background async work
    /// represented as running until it is quiet. `events` holds only the events the rules read (`message_update`
    /// and the rest never cross: the page's forwarder has them).
    pub(super) async fn feed_events(&self, tab: &str, events: &Value) -> R<()> {
        struct Seen {
            was_busy: bool,
            was_settling: bool,
            was_placeholder: bool,
            was_since: Option<i64>,
            was_saga: Option<super::run::Saga>,
            unsaved_before: Option<String>,
            goal_before: bool,
        }
        let list = events.as_array().map(Vec::as_slice).unwrap_or_default();
        let mut rejection = None;
        let (seen, run_ended, retry_changed, stepped, win) = self.with(|pool| {
            let now = pool.clock();
            let mut serial = pool.retry_serial;
            let Some(entry) = pool.entry_mut(tab) else {
                return (None, false, false, false, 0);
            };
            let seen = Seen {
                was_busy: entry.busy(),
                was_settling: entry.tracking.run.settling(),
                was_placeholder: entry.placeholder,
                was_since: entry.tracking.run.since,
                was_saga: entry.tracking.run.saga.clone(),
                unsaved_before: entry.unsaved_prompt.clone(),
                goal_before: entry.tracking.goal_active,
            };
            let mut run_ended = false;
            let mut retry_changed = false;
            let mut stepped = false;
            let remote = entry.device.is_some();
            let was_blocked = entry.tracking.retry_blocked;
            for event in list {
                let ended = entry.tracking.track(event, now, &mut serial, remote);
                run_ended |= ended;
                if let Some(request) = entry.terminal_rejection(event, ended) {
                    rejection = Some(request);
                }
                match event["type"].as_str() {
                    Some("agent_start") => {
                        entry.placeholder = false;
                        entry.unstarted = false;
                        rejection = None;
                        // agent_start clears dispatched tokens. If the continuation
                        // was still preparing, another run got there first.
                        if std::mem::take(&mut entry.stopped_continuation) {
                            entry.tracking.stopped = true;
                        }
                        if let Some(retry) = entry.quota_retry.take()
                            && !entry.tracking.run.cancel_pending_start(retry.token)
                        {
                            // A continuation belongs to the same delegated request.
                            entry.opening = Opening::Closed;
                        } else {
                            entry.clear_quota_history();
                            entry.opening = Opening::First;
                        }
                    }
                    Some("tool_execution_start" | "tool_execution_end") => stepped = true,
                    Some("auto_retry_start") => retry_changed = true,
                    Some("message_end") => {
                        note_run_message(entry, &event["message"]);
                        // Stock writes a new session's file with its first assistant message: until then the prompt
                        // lives nowhere else, and a relaunch sends it again.
                        match event["message"]["role"].as_str() {
                            Some("assistant") => {
                                entry.unsaved_prompt = None;
                                stepped = true;
                            }
                            Some("user") if entry.unsaved_prompt.is_none() => {
                                if let Some(text) =
                                    event["message"]["text"].as_str().filter(|t| !t.is_empty())
                                {
                                    entry.unsaved_prompt = Some(text.to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            retry_changed |= was_blocked != entry.tracking.retry_blocked;
            let win = entry.win_id;
            pool.retry_serial = serial;
            (Some(seen), run_ended, retry_changed, stepped, win)
        });
        let Some(seen) = seen else {
            return Ok(());
        };
        if let Some(request) = rejection
            && Box::pin(self.retry_quota(tab, request)).await
        {
            return Ok(());
        }
        let Some((busy, settling, placeholder, since, saga, unsaved, goal)) = self.with(|pool| {
            let entry = pool.entry(tab)?;
            Some((
                entry.busy(),
                entry.tracking.run.settling(),
                entry.placeholder,
                entry.tracking.run.since,
                entry.tracking.run.saga.clone(),
                entry.unsaved_prompt.clone(),
                entry.tracking.goal_active,
            ))
        }) else {
            return Ok(());
        };
        let busy_changed = busy != seen.was_busy;
        // The resume rules first: a failure they turn into a connection wait reaches the window already waiting, so
        // it never shows (or notifies) as a failure first. A goal turning active or not changes the tab's marker.
        if busy_changed
            || run_ended
            || retry_changed
            || unsaved != seen.unsaved_before
            || goal != seen.goal_before
        {
            self.on_running_change().await?;
        }
        if busy_changed || (run_ended && !busy) {
            self.announce_run(tab).await?;
        } else if stepped && busy {
            self.announce(json!({"type": "step", "tabId": tab})).await?;
        }
        if settling != seen.was_settling {
            self.settle_watch_track(tab, settling);
        }
        if busy_changed
            || settling != seen.was_settling
            || placeholder != seen.was_placeholder
            || since != seen.was_since
            || saga != seen.was_saga
        {
            self.forward_status(tab).await?;
        }
        if busy_changed {
            self.schedule_omp_restart(tab);
            self.schedule_extension_apply(tab);
        }
        if placeholder != seen.was_placeholder {
            self.notify_window_tabs_changed(win).await?;
        }
        Ok(())
    }

    /// A turn ended on a tab that waits for the new omp: the restart runs in the job that sent the turn's last batch
    /// (C5). Main's listeners still see the turn's last events before the omp's exit: both reach main on the lane's
    /// stream, in order.
    pub(super) fn schedule_omp_restart(&self, tab: &str) {
        let pending = self.with(|pool| {
            pool.entry(tab)
                .is_some_and(|entry| entry.omp_restart_pending && !entry.busy())
        });
        if pending {
            self.run_immediate(tab, "omp");
        }
    }

    pub(super) fn schedule_extension_apply(&self, tab: &str) {
        let pending = self.with(|pool| {
            pool.entry(tab)
                .is_some_and(|entry| entry.extension_pending.is_some() && !entry.busy())
        });
        if pending {
            self.run_immediate(tab, "ext");
        }
    }

    fn run_immediate(&self, tab: &str, kind: &'static str) {
        self.page_flush(tab);
        let ctx = self.clone();
        let tab = tab.to_owned();
        super::spawn(async move {
            if let Err(error) = ctx.immediate(&tab, kind).await {
                eprintln!("momo-core: the pool's {kind} step of {tab} failed: {error:?}");
            }
        });
    }

    /// The tick came: the restart or the extension apply the turn's end asked for runs if it still applies.
    pub(super) async fn immediate(&self, tab: &str, kind: &str) -> R<()> {
        let Some(seq) = self.with(|pool| pool.entry(tab).map(|entry| entry.seq)) else {
            return Ok(());
        };
        match kind {
            "omp" => {
                let go = self.with(|pool| {
                    let entry = pool.entry_mut(tab)?;
                    if !entry.omp_restart_pending || entry.busy() || entry.status != "ready" {
                        return None;
                    }
                    entry.omp_restart_pending = false;
                    Some(entry.session_file.clone())
                });
                if let Some(file) = go {
                    self.start_or_restart(tab, "restart", file).await?;
                }
            }
            _ => {
                let plan = self.with(|pool| {
                    let entry = pool.entry_mut(tab)?;
                    let plan = entry.extension_pending.clone()?;
                    if entry.busy() || entry.status != "ready" {
                        return None;
                    }
                    entry.extension_pending = None;
                    // A pending omp restart already carries the new files.
                    (!entry.omp_restart_pending).then_some(plan)
                });
                if let Some(plan) = plan {
                    self.apply_extension_plan(tab, seq, &plan).await?;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn apply_extension_plan(&self, tab: &str, seq: u64, plan: &Value) -> R<()> {
        if plan["restart"].as_bool() == Some(true) {
            let file = self.with(|pool| {
                pool.entry_mut(tab).and_then(|entry| {
                    entry.extension_pending = None;
                    entry.session_file.clone()
                })
            });
            self.start_or_restart(tab, "restart", file).await?;
        } else {
            // What the running omp picks up without a restart: plugin state first, then the MCP servers whose package
            // changed, then the MCP configuration. Over the captured lane, after the pool's own busy-turn fence.
            let mut calls = Vec::new();
            if plan["reload"] == true {
                calls.push(("extension_update.reload", json!({})));
            }
            if plan["reconnect"]
                .as_array()
                .is_some_and(|names| !names.is_empty())
            {
                calls.push((
                    "extension_update.reconnect",
                    json!({"names": plan["reconnect"]}),
                ));
            }
            if plan["mcp"].is_object() {
                calls.push((
                    "mcp_sync",
                    if plan["mcp"]["all"] == true {
                        json!({})
                    } else {
                        json!({"names": plan["mcp"]["names"]})
                    },
                ));
            }
            let lane = self.with(|pool| {
                pool.desktop.as_ref()?;
                let entry = pool.entry(tab)?;
                (entry.seq == seq
                    && entry.backend.unwrap_or(crate::agent::BackendId::Omp)
                        == crate::agent::BackendId::Omp)
                    .then(|| entry.local_lane.clone())
                    .flatten()
            });
            if let Some(lane) = lane {
                tokio::spawn(async move {
                    for (method, params) in calls {
                        if let Err(error) = lane
                            .bridge(method, &params, std::time::Duration::from_secs(120))
                            .await
                        {
                            eprintln!("momo-core: {method} failed: {}", error.code);
                        }
                    }
                });
            }
        }
        Ok(())
    }

    /// A viewer left: the level it asked for no longer counts, and the omp drops to what the rest need.
    pub(super) async fn forget_subagent_level(&self, tab: &str, viewer: LevelKey) -> R<()> {
        let level = self.with(|pool| {
            let entry = pool.entry_any_mut(tab)?;
            let levels = entry.subagent_levels.as_mut()?;
            let at = levels.iter().position(|(key, _)| *key == viewer)?;
            levels.remove(at);
            Some(highest_subagent_level(
                levels.iter().map(|(_, level)| level.as_str()),
            ))
        });
        if let Some(level) = level {
            self.push(&json!({"k": "command", "tab": tab, "command": {"type": "set_subagent_subscription", "level": level}}));
        }
        Ok(())
    }

    /// A viewer left: its draft no longer holds the tab's timers back, so an all-empty tab says so now.
    pub(super) async fn forget_drafts(&self, tab: &str, win: i64) -> R<()> {
        let empty = self.with(|pool| {
            let entry = pool.entry_any_mut(tab)?;
            let mut said = Vec::new();
            let commands: Vec<String> = entry.drafts.keys().cloned().collect();
            for command in commands {
                let Some(reports) = entry.drafts.get_mut(&command) else {
                    continue;
                };
                if reports.get(&win) != Some(&false) {
                    reports.remove(&win);
                    continue;
                }
                reports.remove(&win);
                if reports.values().all(|empty| *empty) {
                    said.push(command);
                }
            }
            Some(said)
        });
        for command in empty.unwrap_or_default() {
            self.push(
                &json!({"k": "command", "tab": tab, "command": {"type": command, "empty": true}}),
            );
        }
        Ok(())
    }

    /// Tabs of a finished session leave their windows as a deleted session's do: released, the strip told they closed.
    pub(super) async fn close_finished(&self, tabs: &[String]) -> R<()> {
        let mut closed: Vec<(i64, Vec<String>)> = Vec::new();
        for tab in tabs {
            let Some(win) = self.with(|pool| pool.entry(tab).map(|entry| entry.win_id)) else {
                continue;
            };
            self.release(tab).await?;
            match closed.iter_mut().find(|(candidate, _)| *candidate == win) {
                Some((_, list)) => list.push(tab.clone()),
                None => closed.push((win, vec![tab.clone()])),
            }
        }
        for (win, list) in closed {
            self.notify_window_tabs_changed(win).await?;
            self.send_tab_list(win, Some(&list), None).await?;
        }
        Ok(())
    }

    /// One tab per session on a paired host: the host refused the tab because a tab there holds its session
    /// (`holder`, null from a host that names none).
    async fn shown_elsewhere(&self, tab: &str, holder: &Value) -> R<()> {
        let Some((seq, device, win, file, kind)) = self.with(|pool| {
            let entry = pool.entry(tab)?;
            Some((
                entry.seq,
                entry.device.clone()?,
                entry.win_id,
                entry.session_file.clone(),
                entry.kind.clone(),
            ))
        }) else {
            return Ok(());
        };
        let holder = holder.as_object();
        let self_device = self.ask("selfDevice", json!({})).await?;
        let ours = holder.is_none()
            || holder.is_some_and(|holder| {
                holder.get("device").and_then(Value::as_str) == self_device.as_str()
            });
        let holder_tab = holder
            .and_then(|holder| holder.get("rtab"))
            .and_then(Value::as_str);
        let Some(background) = self.with(|pool| {
            let entry = pool.entry(tab).filter(|entry| entry.seq == seq)?;
            let shown = pool
                .visible_by_window
                .get(&win)
                .is_some_and(|ids| ids.contains(&entry.tab_id));
            Some(entry.opens_off_strip() && !shown)
        }) else {
            return Ok(());
        };
        self.release(tab).await?;
        self.notify_window_tabs_changed(win).await?;
        // The requesting window or the original holder may have closed during disposal.
        if !self.with(|pool| pool.windows.contains_key(&win)) {
            return Ok(());
        }
        // A refused automatic join must never request focus, even in the holder's other window.
        let closed = [tab.to_string()];
        if background {
            return self.send_tab_list(win, Some(&closed), None).await;
        }
        let mut owner = if ours {
            self.with(|pool| {
                let mut others = pool
                    .entries
                    .iter()
                    .filter(|other| other.tab_id != tab && other.device.as_ref() == Some(&device));
                let by_holder = holder_tab.and_then(|rtab| {
                    others.clone().find(|other| {
                        other.tab_id == rtab
                            || other
                                .former
                                .as_ref()
                                .is_some_and(|(_, ids)| ids.iter().any(|id| id == rtab))
                    })
                });
                by_holder
                    .or_else(|| {
                        file.as_ref().and_then(|file| {
                            others.find(|other| other.session_file.as_ref() == Some(file))
                        })
                    })
                    .map(|owner| (owner.tab_id.clone(), owner.win_id))
            })
        } else {
            None
        };
        // The view this made comes to the window in a plain list first: only `joined` still tells it from one it had.
        let mut joined = false;
        if let Some((owner_tab, owner_win)) = &owner
            && *owner_win != win
        {
            // A paired page must join the existing tab here. Focusing the
            // owner's other window would leave the phone on its old session.
            if super::windows::shares_window_tab(win, *owner_win, false) {
                match self.join_tab(win, owner_tab).await? {
                    Some(view) => joined = view["joined"] == true,
                    None => owner = None,
                }
            } else {
                self.send_tab_list(win, Some(&closed), None).await?;
                self.send_tab_list(*owner_win, None, Some(json!({"tabId": owner_tab})))
                    .await?;
                return Ok(());
            }
        }
        let shown = match &owner {
            Some((owner_tab, _)) if joined => json!({"tabId": owner_tab, "joined": true}),
            Some((owner_tab, _)) => json!({"tabId": owner_tab}),
            None => {
                let mut shown = Map::new();
                shown.insert("host".into(), Value::from(device.clone()));
                if let Some(path) = file {
                    shown.insert("sessionPath".into(), Value::from(path));
                    shown.insert("kind".into(), Value::from(kind));
                }
                if let Some(name) = holder
                    .filter(|_| !ours)
                    .and_then(|holder| holder.get("name"))
                {
                    shown.insert("holder".into(), name.clone());
                }
                Value::Object(shown)
            }
        };
        self.send_tab_list(win, Some(&closed), Some(shown)).await
    }
}
