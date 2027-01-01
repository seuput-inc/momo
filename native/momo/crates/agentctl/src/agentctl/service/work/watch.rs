//! What an opener hears of the sessions it opened besides their own reports (`rules::child_watch`): run by the
//! auto-close pass for each child, by a child's card closing (`child_ask_closed`) and by a child's tab closing
//! (`tell_closed`, from `released`).

use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::host::{Deadline, SessionPin, for_session};
use super::super::js::{cut, one_line};
use super::super::messages::utc_minutes;
use super::super::text::{is_agent_card, label, saved_id_of_path};
use super::super::types::{CloseOpener, ControlTab, ReleasedSession, SessionStateInfo, TabStatus};
use crate::agentctl::rules::child_watch::{Armed, Phase, Tell, WatchFacts, build_or_test};
use crate::agentctl::rules::mail::{Mail, MailKind, delivery_for, mail_details, mail_text};

/// The longest error or answer a note quotes.
const QUOTE_CHARS: usize = 600;

/// A quiet note's details (`id` makes a repeat a no-op), from `from` titled `from_title`.
fn note(id: &str, from: &str, from_title: &str, text: &str) -> Value {
    json!({
        "id": id,
        "from": from,
        "fromTitle": from_title,
        "kind": "note",
        "label": "note",
        "text": text,
    })
}

impl AgentControl {
    /// One pass's look at a child `caller` opened: tells the opener (and, for an unanswered question, the child)
    /// what `ChildWatch::step` says is new. Never a session the person typed into or one hidden from agents.
    pub(super) async fn watch_child(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        opener_idle: bool,
    ) {
        if !tab.auto_closable || tab.hidden || tab.user_touched {
            return;
        }
        let dispatch = self.mailbox.current(&tab.tab_id).unwrap_or_default();
        let aborted = tab
            .last_run
            .as_ref()
            .is_some_and(|run| run.stop_reason == "aborted");
        let failed = tab
            .last_run
            .as_ref()
            .filter(|run| {
                run.stop_reason == "error"
                    || (aborted
                        && !tab.recovering()
                        && !tab.busy
                        && !matches!(tab.status, TabStatus::Error | TabStatus::Exited))
            })
            .map(|run| {
                [
                    run.error_message.as_deref(),
                    tab.retry_saga
                        .as_ref()
                        .map(|saga| saga.error_message.as_str()),
                    tab.failure.as_deref(),
                ]
                .into_iter()
                .flatten()
                .find(|reason| !reason.trim().is_empty())
                .unwrap_or(if aborted {
                    "the turn was aborted"
                } else {
                    "the provider gave no reason"
                })
                .to_owned()
            });
        let down = match tab.status {
            TabStatus::Exited => Some(()),
            TabStatus::Error if !tab.session_held => Some(()),
            _ => None,
        }
        // A worker can briefly lose the old lane while the new account starts.
        // A failed replacement is reported as soon as its preparation token drops.
        .filter(|()| !(tab.resuming && failed.is_some()))
        .map(|()| {
            tab.failure
                .clone()
                .unwrap_or_else(|| "no reason given".to_owned())
        });
        let question = {
            let mem = self.mem();
            let told = mem.cards_told.get(&tab.tab_id);
            tab.asks
                .iter()
                .filter(|ask| !is_agent_card(ask))
                .find(|ask| told.is_some_and(|told| told.contains(&ask.id)))
                .map(|ask| format!("card:{}", ask.id))
        }
        .or_else(|| {
            self.mailbox
                .state(&tab.tab_id, &caller.tab_id)
                .filter(|state| state.waiting)
                .map(|state| {
                    format!(
                        "mail:{}:{}:{}",
                        state.last.dispatch.as_deref().unwrap_or(""),
                        state.last.kind.as_str(),
                        state.last.at
                    )
                })
        });
        let now = self.now();
        // Its last sign of life: the last step the pool told, else (a relaunch, a missed start) its turn's start.
        let quiet_ms = tab.busy.then(|| {
            let stepped = self.mem().stepped_at.get(&tab.tab_id).copied();
            let since = tab.busy_since.filter(|since| *since > 0.0);
            stepped
                .into_iter()
                .chain(since)
                .reduce(f64::max)
                .map(|last| now - last)
        });
        let mut facts = WatchFacts {
            phase: match (tab.busy, tab.settling) {
                (true, true) => Phase::Settling,
                (true, false) => Phase::Running,
                (false, _) => Phase::Idle,
            },
            dispatch: dispatch.clone(),
            down,
            failed,
            turn: tab.last_run.as_ref().and_then(|run| run.id),
            retrying: tab
                .retry_saga
                .as_ref()
                .filter(|_| tab.busy)
                .map(|saga| (saga.attempt, saga.max_attempts, saga.error_message.clone())),
            armed: tab.scheduled_retry.as_ref().map(|retry| Armed {
                at: retry.at,
                attempt: retry.attempt,
                limit: retry.limit,
            }),
            continues: tab.resuming || tab.awaiting_connection,
            question: question.clone(),
            opener_busy: caller.busy,
            opener_idle,
            quiet_ms: quiet_ms.flatten(),
            now,
            failure_settle_ms: self.tuning.failure_settle_ms as f64,
            background_note_ms: self.tuning.background_note_ms as f64,
            stall_note_ms: self.tuning.stall_note_ms as f64,
            working: None,
        };
        // A silence long enough to tell: first see whether it still works (#167).
        let due = self
            .mem()
            .watched
            .get(&tab.tab_id)
            .is_none_or(|watch| watch.stall_due(&facts));
        if due {
            facts.working = self.ongoing_work(tab).await;
        }
        let tells = self
            .mem()
            .watched
            .entry(tab.tab_id.clone())
            .or_default()
            .step(&facts);
        for tell in tells {
            self.tell(caller, tab, &dispatch, question.as_deref(), tell)
                .await;
        }
    }

    async fn tell(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        dispatch: &str,
        question: Option<&str>,
        tell: Tell,
    ) {
        let child = tab.name().to_owned();
        let key = format!(
            "{}:{dispatch}:{}:{}",
            tab.session_path.as_deref().unwrap_or(&tab.tab_id),
            tab.last_run
                .as_ref()
                .and_then(|run| run.id)
                .unwrap_or_default(),
            self.now() as i64
        );
        let terminal = matches!(tell, Tell::Failed(_) | Tell::Down(_));
        let mut instruction = None;
        let (kind, text) = match tell {
            Tell::Stalled { minutes } => {
                let running = tab
                    .busy_since
                    .filter(|since| *since > 0.0)
                    .map(|since| {
                        format!(
                            ", in a turn running {} min",
                            ((self.now() - since) / 60_000.0).floor() as i64
                        )
                    })
                    .unwrap_or_default();
                instruction = Some(format!(
                    "Check it now, before the user asks: read it with momo_session_read {{\"session\":\"{id}\"}}. If a tool still runs (a long build or test), leave it. If it is stuck or its work is already done or committed, stop that turn with momo_session_stop {{\"session\":\"{id}\"}} and resume it with momo_session_send, or collect its result and close it (momo_session_stop with close). Tell the user only what you could not settle.",
                    id = tab.tab_id
                ));
                (
                    MailKind::Blocked,
                    format!(
                        "Momo: session {} has shown no activity for {minutes} min (no tool call started or ended, no reply){running}.",
                        tab.tab_id
                    ),
                )
            }
            Tell::Failed(_) if tab.last_run.as_ref().is_some_and(|run| run.stop_reason == "aborted") => (
                MailKind::Blocked,
                "Momo: the worker's turn was aborted. Check the unfinished work with momo_session_read and respect any stop request before continuing.".to_owned(),
            ),
            Tell::Failed(error) => {
                let answer = tab
                    .last_run
                    .as_ref()
                    .and_then(|run| run.reply.as_deref())
                    .map(str::trim)
                    .filter(|reply| !reply.is_empty())
                    .map(|reply| format!(" Its last answer: {}", cut(reply, QUOTE_CHARS)))
                    .unwrap_or_default();
                (
                    MailKind::Blocked,
                    format!(
                        "Momo: its turn ended with an error, and nothing retries it: {}.{answer} Decide what it does next: send it the work again or a corrected instruction (momo_session_send), or stop it.",
                        cut(&error, QUOTE_CHARS)
                    ),
                )
            }
            Tell::Down(why) => (
                MailKind::Blocked,
                format!(
                    "Momo: its omp stopped and did not come back ({}). Nothing runs there now: close it (momo_session_stop with close) and give the work to a new session, or tell the user.",
                    cut(&why, QUOTE_CHARS)
                ),
            ),
            Tell::Retrying { attempt, of, error } => (
                MailKind::Note,
                format!(
                    "Momo: its model request failed ({}), and omp retries it by itself (attempt {attempt} of {of}). Nothing to do unless it ends failed.",
                    cut(&error, QUOTE_CHARS)
                ),
            ),
            Tell::Limit { at, error } => (
                MailKind::Note,
                format!(
                    "Momo: its turn stopped at a provider's usage limit ({}). It goes on by itself at {} UTC, or sooner once the limit lifts. Wait for it, or stop it and give the work to a session on another model (momo_session_open with model).",
                    cut(&error, QUOTE_CHARS),
                    utc_minutes(at)
                ),
            ),
            Tell::Backoff { at, attempt, error } => (
                MailKind::Note,
                format!(
                    "Momo: its turn failed ({}), and Momo tries it again by itself at {} UTC (attempt {attempt}).",
                    cut(&error, QUOTE_CHARS),
                    utc_minutes(at)
                ),
            ),
            Tell::Background { minutes } => {
                let jobs = self.running_jobs(tab).await;
                (
                    MailKind::Note,
                    format!(
                        "Momo: its turn ended {minutes} min ago, but its own background work still runs{}. It goes on once that ends; look with momo_session_result if it should have finished by now.",
                        if jobs.is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", jobs.join("; "))
                        }
                    ),
                )
            }
            Tell::Unanswered => {
                self.tell_unanswered(caller, tab, question.unwrap_or(""))
                    .await;
                return;
            }
        };
        if terminal
            && tab.device.is_none()
            && let Some(session) = tab.session_path.as_deref()
        {
            match self.record_worker_failure(session, self.now(), &text, Some(tab)) {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => {
                    self.mem().watched.remove(&tab.tab_id);
                    eprintln!("[items] terminal worker failure not saved: {error}");
                    return;
                }
            }
        }
        let mut mail = Mail::new(
            &format!("watch-{key}-{}", kind.as_str()),
            &tab.tab_id,
            &child,
            &caller.tab_id,
            kind,
            &text,
            self.now(),
        );
        if !dispatch.is_empty() {
            mail.dispatch = Some(dispatch.to_owned());
        }
        mail.instruction = instruction;
        // Kept by the mail outbox: an opener whose omp cannot take it now gets it on the next pass.
        let _ = self
            .host
            .mail(
                &caller.tab_id,
                &mail_text(&mail),
                &mail_details(&mail),
                delivery_for(kind),
            )
            .await;
        if kind == MailKind::Blocked {
            self.host.review_changed(&caller.tab_id);
            self.arrive(&caller.tab_id);
        }
    }

    /// What a silent child still works on, if anything (#167): a tool call that runs or a compaction (`get_state`, or
    /// the lane's live phase), a background job (`get_jobs`), a build or test process of its session, or a heavy slot
    /// it holds or waits for. Cheapest first; the process and slot looks only for a tab of this computer.
    async fn ongoing_work(&self, tab: &ControlTab) -> Option<String> {
        if !tab.status.is_up() {
            return None;
        }
        if let Some(tool) = self.running_tool(tab).await {
            return Some(tool);
        }
        if let Some(job) = self.running_jobs(tab).await.into_iter().next() {
            return Some(format!("background job {job}"));
        }
        if tab.device.is_some() {
            return None;
        }
        let tag = tab.process_tag.clone()?;
        let processes = crate::procs::tagged_processes(&tag).await;
        if let Some(program) = processes
            .iter()
            .find_map(|process| build_or_test(&process.name, &process.args))
        {
            return Some(format!("{program} running"));
        }
        let pids: std::collections::HashSet<u32> =
            processes.iter().map(|process| process.pid).collect();
        tokio::task::spawn_blocking(move || heavy_slot_of(&tag, &pids))
            .await
            .ok()
            .flatten()
    }

    /// The tool call or compaction its turn runs now: the lane's live phase for a lane of this computer, else
    /// `get_state`'s `activeTool` and `turnState.phase`.
    async fn running_tool(&self, tab: &ControlTab) -> Option<String> {
        if tab.device.is_none()
            && let Some(lane_tab) = tab.lane_tab.as_deref()
            && let Some(snap) = crate::sidecar::lane_live_snapshot(lane_tab).await
        {
            match snap.phase.as_deref() {
                Some("tool_running") => {
                    let name = snap
                        .tool
                        .as_ref()
                        .map_or("a tool", |(name, _)| name.as_str());
                    return Some(format!("tool {name} running"));
                }
                Some("compacting") => return Some("compacting".to_owned()),
                _ if snap.complete => return None,
                _ => {}
            }
        }
        let state: SessionStateInfo = serde_json::from_value(
            self.state_data(tab, json!({ "type": "get_state", "brief": true }))
                .await?,
        )
        .ok()?;
        if let Some(tool) = state.active_tool.filter(|tool| !tool.name.is_empty()) {
            return Some(format!("tool {} running", tool.name));
        }
        match state.turn_state.and_then(|turn| turn.phase).as_deref() {
            Some("tool_running") => Some("a tool running".to_owned()),
            Some("compacting") => Some("compacting".to_owned()),
            _ => state.is_compacting.then(|| "compacting".to_owned()),
        }
    }

    /// The labels of a child's background jobs still running (`get_jobs`), at most three.
    async fn running_jobs(&self, tab: &ControlTab) -> Vec<String> {
        let Ok(response) = self
            .host
            .command(
                &tab.tab_id,
                &json!({ "type": "get_jobs" }),
                Deadline::Ms(self.tuning.state_timeout_ms),
            )
            .await
        else {
            return Vec::new();
        };
        let rows = response
            .data
            .filter(|_| response.success)
            .and_then(|data| data.get("rows").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        rows.iter()
            .filter_map(|row| row.get("job"))
            .filter(|job| job.get("status").and_then(Value::as_str) == Some("running"))
            .filter_map(|job| job.get("label").and_then(Value::as_str))
            .take(3)
            .map(|label| one_line(label, 80))
            .collect()
    }

    /// If the opener ends its turn without answering, a child that reported the question
    /// hears that it can end its own turn and wait for a message. A card already holds the question.
    async fn tell_unanswered(&self, caller: &ControlTab, tab: &ControlTab, question: &str) {
        if question.starts_with("card:") {
            return;
        }
        let Some(state) = self.mailbox.state(&tab.tab_id, &caller.tab_id) else {
            return;
        };
        let asked = one_line(&state.last.text, 160);
        let text = format!(
            "Momo: {} ended its turn without answering your {} ({asked}). Wait for the answer as a message; do not guess it, and end your turn if there is nothing else to do.",
            label(caller),
            state.last.kind.as_str()
        );
        let id = format!(
            "unanswered:{}:{question}",
            tab.session_path.as_deref().unwrap_or(&tab.tab_id)
        );
        let _ = self
            .host
            .mail(
                &tab.tab_id,
                &text,
                &note(&id, &caller.tab_id, caller.name(), &text),
                delivery_for(MailKind::Note),
            )
            .await;
    }

    /// `childAskClosed`: a child's card its opener was told of closed. Answered by the opener itself (its
    /// `momo_session_answer` dropped it from `cards_told`): nothing. Answered by the person or another session: the
    /// opener hears with what, once, so it does not answer a card that is gone. Withdrawn while the child's omp is up
    /// (its turn ended or was stopped): the opener hears that. Closed because its omp went away (restarting, its tab
    /// closing): nothing, since a restart raises the card again and a close tells the opener itself.
    pub async fn child_ask_closed(
        &self,
        opener_tab_id: &str,
        child_tab_id: &str,
        request_id: &str,
        choice: Option<&str>,
    ) {
        if !self
            .mem()
            .cards_told
            .get_mut(child_tab_id)
            .is_some_and(|told| told.remove(request_id))
        {
            return;
        }
        let state = self.host.state();
        let Some(child) = state
            .tabs
            .iter()
            .find(|tab| tab.tab_id == child_tab_id)
            .cloned()
        else {
            return;
        };
        let text = match choice {
            Some(choice) => format!(
                "Momo: the question it asked you was answered in its session (by the user or another session): \"{}\". Do not answer it again.",
                one_line(choice, 200)
            ),
            None if child.status.is_up() => {
                "Momo: the question it asked you was withdrawn (its turn ended or was stopped before an answer). Do not answer it; see where it stands with momo_session_result.".to_owned()
            }
            None => return,
        };
        let id = format!("ask-closed-{child_tab_id}-{request_id}");
        let _ = self
            .host
            .mail(
                opener_tab_id,
                &text,
                &note(&id, child_tab_id, child.name(), &text),
                delivery_for(MailKind::Note),
            )
            .await;
    }

    fn close_recipient(&self, opener: &CloseOpener) -> Option<SessionPin> {
        let state = self.host.state();
        let mut matches = state.tabs.iter().filter(|t| {
            t.device == opener.device && t.session_path.as_deref() == Some(&opener.path)
        });
        let tab = matches.next()?;
        if !state.enabled
            || matches.next().is_some()
            || tab.tab_id != opener.tab
            || tab.session_generation != Some(opener.generation)
            || !tab.status.is_up()
            || tab.viewing
            || tab.session_moved
            || tab.hidden
            || self.stopping(&tab.tab_id)
            || self.refuse_paused(tab).is_err()
            || state
                .deleted_at_path(&opener.path, opener.device.as_deref())
                .is_some()
            || opener.device.as_deref().is_some_and(|id| {
                state
                    .device(id)
                    .is_none_or(|d| d.state.as_str() != "online")
            })
        {
            return None;
        }
        Some(tab.pin())
    }

    /// The person or its window closed a child an agent opened: one quiet note to its opener, when the opener's tab is
    /// open (`released`).
    pub(in crate::agentctl::service) fn tell_closed(
        &self,
        tab_id: &str,
        session: &ReleasedSession,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let opener = session.close_opener.clone()?;
        if opener.tab == tab_id
            || opener.path.is_empty()
            || self.mailbox.dispatch_finished(tab_id, &opener.tab)
            || self
                .items()
                .worker_session_finished(session.device.as_deref(), &session.path)
            || self
                .host
                .state()
                .deleted_at_path(&session.path, session.device.as_deref())
                .is_some()
        {
            return None;
        }
        let pin = self.close_recipient(&opener)?;
        let saved = saved_id_of_path(Some(&session.path))
            .map(|id| format!(" (saved id {id})"))
            .unwrap_or_default();
        let title = if session.title.is_empty() {
            "A session you opened".to_owned()
        } else {
            format!("\"{}\"", one_line(&session.title, 80))
        };
        let text = format!(
            "Momo: {title} was closed by the user or its window, not by you or Momo. Its session is saved{saved}: momo_session_read reads it, and a message to it (momo_session_send) opens it again."
        );
        // Preserve local receipts. A separate prefix and a length keep peer identities unambiguous.
        let id = match session.device.as_deref().filter(|id| !id.is_empty()) {
            Some(device) => format!("closed-peer:{}:{device}:{}", device.len(), session.path),
            None => format!("closed:{}", session.path),
        };
        let details = note(&id, tab_id, &session.title, &text);
        let control = self.clone();
        Some(tokio::spawn(async move {
            // A quiet close is only for this live holder. Do not enqueue it for a later reopen.
            if control.close_recipient(&opener).as_ref() == Some(&pin) {
                let _ = for_session(
                    pin,
                    control.host.send_mail(
                        &opener.tab,
                        &text,
                        &details,
                        delivery_for(MailKind::Note),
                    ),
                )
                .await;
            }
        }))
    }
}

/// A heavy slot the session tagged `tag` (whose processes are `pids`) holds or waits for, from this computer's pool.
fn heavy_slot_of(tag: &str, pids: &std::collections::HashSet<u32>) -> Option<String> {
    let status = momo_checks::heavy::Pool::machine(&|key| std::env::var(key).ok())
        .ok()?
        .status();
    if let Some(owner) = status
        .slots
        .iter()
        .filter_map(|slot| slot.owner.as_ref())
        .find(|owner| owner.session.as_deref() == Some(tag) || pids.contains(&owner.pid))
    {
        return Some(format!(
            "heavy slot held ({})",
            one_line(&owner.command, 80)
        ));
    }
    status
        .queue
        .iter()
        .any(|pid| pids.contains(pid))
        .then(|| "waiting for a heavy slot".to_owned())
}
