//! Closing what an opener started once its work landed: `autoClose`, `#autoDone`, `#nudgeSilent`,
//! `#autoCloseFacts`, `#autoCloseTab`, with `#tabRow`, `#transcript` and `#deleteThrowaway`.

use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::Nudge;
use super::super::fail::R;
use super::super::host::Deadline;
use super::super::js::{cut, trim};
use super::super::sessions::{CloseHow, TabClose};
use super::super::text::{TranscriptEnding, label, transcript_ending, transcript_page, waits};
use super::super::types::{
    AgentMessage, ClosedChild, ControlTab, ReportArgs, SessionStateInfo, StoredSession, TabStatus,
};
use super::{EVIDENCE_MESSAGES, MESSAGE_MAX_CHARS};
use crate::agentctl::journal::session_fates::fate_by;
use crate::agentctl::rules::auto_close::{
    AutoCloseDecision, AutoCloseFacts, BranchLanding, Ended, Verdict, auto_close_decision,
};
use crate::agentctl::rules::mail::{MailDelivery, MailKind, delivery_for};
use crate::agentctl::rules::pickup::{WorkerResult, parse_worker_result};
use crate::agentctl::rules::tab_close::{TabCloseFacts, TabCloseStep, tab_close_step};

/// How many ids of a closed child's tab its record keeps (`MAX_CLOSED_TAB_IDS`).
const MAX_CLOSED_TAB_IDS: usize = 9;

fn close_facts(tab: &ControlTab) -> TabCloseFacts {
    TabCloseFacts {
        web_edits: tab.web_edits.map(|edits| edits.to_rules()),
        looked: tab.looked,
        user_touched: tab.user_touched,
    }
}

/// A quiet one-line note from `from` to a session (`id` makes a repeat a no-op): what `autoClose` leaves behind.
fn note_details(id: &str, from: &ControlTab, from_title: &str, text: &str) -> Value {
    json!({
        "id": id,
        "from": from.tab_id,
        "fromTitle": from_title,
        "kind": "note",
        "label": "note",
        "text": text,
    })
}

#[derive(Clone, Copy)]
enum Cleanup {
    Throwaway,
    Merged,
    ItemClosed,
    /// Its branch landed and its clean worktree went with the tab: the saved session would only name a folder that
    /// is gone (the sidebar's `📁 폴더 없음` row), so it goes too.
    Landed,
}

impl Cleanup {
    fn reason(self) -> &'static str {
        match self {
            Self::Throwaway => fate_by::THROWAWAY,
            Self::Merged => "Momo (its opener merged the worker’s branch)",
            Self::ItemClosed => "Momo (the bot closed its worker’s item)",
            Self::Landed => "Momo (the worker’s branch landed and its worktree was removed)",
        }
    }
}

impl AgentControl {
    /// `#tabRow`: a tab's saved session as a stored row, read on the computer the tab runs on.
    pub(crate) fn tab_row(&self, tab: &ControlTab, path: &str) -> StoredSession {
        StoredSession {
            native_handle: tab.native_handle.clone(),
            id: tab.tab_id.clone(),
            path: path.to_owned(),
            title: tab.title.clone(),
            cwd: tab.cwd.clone(),
            hidden: tab.hidden,
            tab_id: Some(tab.tab_id.clone()),
            device: tab.device.clone(),
            device_name: tab.device_name.clone(),
            ..StoredSession::default()
        }
    }

    /// `#transcript`: a child's newest messages: the saved file of one not started (on the computer it runs on),
    /// else its live omp.
    pub(crate) async fn transcript(&self, tab: &ControlTab, asleep: bool) -> Vec<AgentMessage> {
        if asleep {
            let Some(path) = tab.session_path.as_deref().filter(|path| !path.is_empty()) else {
                return Vec::new();
            };
            return self
                .host
                .stored_messages(&self.tab_row(tab, path))
                .await
                .unwrap_or_default();
        }
        self.host
            .command(
                &tab.tab_id,
                &json!({ "type": "get_transcript_page", "fromEnd": true, "limit": EVIDENCE_MESSAGES }),
                Deadline::Ms(self.tuning.state_timeout_ms),
            )
            .await
            .ok()
            .filter(|response| response.success)
            .and_then(|response| response.data)
            .and_then(|data| transcript_page(&data))
            .map(|page| page.messages)
            .unwrap_or_default()
    }

    /// `autoClose`: close the sessions `caller_tab_id` opened whose work has landed and that nobody is using
    /// (`auto_close_decision`): the tab closes the way the person's close does (the window refuses it for a tab in
    /// use), the session file stays (a throwaway, merged or item-closed child's is deleted, and so is one whose
    /// landed worktree went with it) and the opener's family keeps a row for it; the worktree goes only when its
    /// branch is merged and it is clean. Called on tab activity and on a timer by
    /// `AgentControlRuntime`; one pass per caller at a time.
    pub async fn auto_close(&self, caller_tab_id: &str) -> R<()> {
        let (tabs, caller) = {
            let state = self.host.state();
            if !state.enabled || self.mem().sweeping.contains(caller_tab_id) {
                return Ok(());
            }
            let tabs = state.tabs(caller_tab_id);
            let caller = tabs
                .as_ref()
                .and_then(|tabs| tabs.iter().find(|tab| tab.tab_id == caller_tab_id).cloned());
            (tabs, caller)
        };
        let (Some(tabs), Some(caller)) = (tabs, caller) else {
            return Ok(());
        };
        if caller.session_path.as_deref().is_none_or(str::is_empty) {
            return Ok(());
        }
        self.mem().sweeping.insert(caller_tab_id.to_owned());
        let swept = self.auto_close_pass(&caller, &tabs).await;
        self.mem().sweeping.remove(caller_tab_id);
        swept
    }

    /// The tabs `opener_tab_id` opened, read as its tab goes (`released`), before that forgets them.
    pub fn opened_of(&self, opener_tab_id: &str) -> Vec<String> {
        self.mem()
            .opened
            .get(opener_tab_id)
            .map(|ids| {
                ids.iter()
                    .filter(|id| !id.starts_with("pending:"))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// An opener's tab closed: each child it opened that rests (no turn, nothing waiting, not the person's, not in
    /// view) closes too, its session saved. Nobody is left to read it, and a test tab would otherwise stay open for
    /// good (no answer, no verdict line). A child still working is left to finish.
    pub async fn close_orphans(&self, children: Vec<String>, opener: Option<(String, String)>) {
        for child in children {
            let Some(tab) = self
                .host
                .state()
                .tabs
                .iter()
                .find(|tab| tab.tab_id == child)
                .cloned()
            else {
                continue;
            };
            if tab.busy
                || tab.resuming
                || waits(&tab)
                || tab.looked
                || tab.user_touched
                || tab.hidden
                || !tab.auto_closable
                || !self.mem().closing.insert(child.clone())
            {
                continue;
            }
            // The opener is gone: the child names its own window.
            let closed = self.close_resting_child(&child, &tab).await;
            self.mem().closing.remove(&child);
            if matches!(closed, Ok(TabClose::Closed)) {
                let fated =
                    self.fated(&tab, opener.as_ref().map(|(p, d)| (p.as_str(), d.as_str())));
                self.fates().closed(fated, fate_by::ORPHAN);
            }
        }
    }

    async fn auto_close_pass(&self, caller: &ControlTab, tabs: &[ControlTab]) -> R<()> {
        let opener_idle = !caller.busy && !caller.resuming && !waits(caller);
        for tab in tabs {
            {
                let state = self.host.state();
                if !self
                    .opened_by(&state, &caller.tab_id, tabs)
                    .contains(&tab.tab_id)
                    || self.mem().closing.contains(&tab.tab_id)
                {
                    continue;
                }
            }
            self.watch_child(caller, tab, opener_idle).await;
            // Its cut-off turn waits for the person's Continue (TurnResume's cut-off row): the work is not over, and
            // its opener heard of the cut by a report of the tab's own.
            if tab.cut_off.is_some() {
                continue;
            }
            if tab.busy || waits(tab) {
                let mut mem = self.mem();
                mem.collected.remove(&tab.tab_id);
                if tab.busy
                    && let Some(asked) = mem.nudged.get_mut(&tab.tab_id)
                {
                    asked.ran = true;
                }
                continue;
            }
            if !tab.auto_closable || tab.hidden {
                continue;
            }
            let item_finished = self.items().worker_item_finished(
                tab.device.as_deref(),
                &tab.tab_id,
                &tab.former_ids,
                tab.session_path.as_deref(),
            );
            let cleanup = {
                let mem = self.mem();
                if mem.throwaway.contains(&tab.tab_id) {
                    Some(Cleanup::Throwaway)
                } else if item_finished == Some(true) {
                    Some(Cleanup::ItemClosed)
                } else if tab.close_turn.is_some()
                    && mem.reviewed.get(&tab.tab_id) == Some(&tab.close_turn)
                {
                    Some(Cleanup::Merged)
                } else {
                    None
                }
            };
            // A restored worker whose process is gone cannot prove from its transcript that the
            // person did not take it over in a previous launch.
            let down = cleanup.is_some()
                && !tab.restored
                && !tab.session_held
                && !tab.reconnecting
                && matches!(tab.status, TabStatus::Error | TabStatus::Exited);
            if cleanup.is_some()
                && (tab.recovering()
                    || tab.looked
                    || tab.user_touched
                    || !self.children_of(&tab.tab_id).is_empty())
            {
                continue;
            }
            // A child restored after a relaunch is judged by its transcript: not started (asleep), or started and
            // not run yet this launch (no lastRun). One this launch opened waits for its first turn to end; an idle
            // worker (including non-OMP backends) that slept via idle-stop after finishing a turn can still retire.
            if !down && tab.status != TabStatus::Ready && tab.status != TabStatus::Asleep {
                continue;
            }
            if tab.last_run.is_none() && !tab.restored && !down {
                continue;
            }
            // A message still owed to it (sent, not yet in its journal: a relaunch ended the omp that held it unread)
            // is work it has not done; the redelivery starts its next turn.
            if let (Some(outbox), Some(path)) = (&self.send_outbox, &tab.session_path)
                && !outbox.owed_to(path, tab.device.as_deref()).is_empty()
            {
                continue;
            }
            let (facts, answer) = self
                .auto_close_facts(caller, tab, opener_idle, cleanup.is_some(), down)
                .await;
            if matches!(cleanup, Some(Cleanup::Throwaway))
                && self
                    .mailbox
                    .state(&tab.tab_id, &caller.tab_id)
                    .is_some_and(|s| s.waiting)
            {
                continue;
            }
            // A failed turn can still acquire a scheduled retry just after it ends.
            if cleanup.is_some()
                && !down
                && tab
                    .last_run
                    .as_ref()
                    .is_some_and(|r| r.stop_reason == "error")
                && self
                    .mem()
                    .watched
                    .get(&tab.tab_id)
                    .and_then(|w| w.failed_since)
                    .is_none_or(|at| self.now() - at < self.tuning.failure_settle_ms as f64)
            {
                continue;
            }
            // The facts come from its omp just now, the tab from main's state as the pass began. A turn that ran in
            // between (a message handed to a child a relaunch restored runs at once) leaves facts of a run the tab
            // does not show yet: judged together, a restored child that owes its opener this turn's report reads as
            // not run this launch and closes with the report unsent. Main's state as of those reads tells whether
            // the run moved; a tab that moved is judged by a later pass.
            if self.moved(tab) {
                continue;
            }
            // An opener that already merged the branch or closed the item needs no late synthetic done report.
            let reported = if matches!(cleanup, Some(Cleanup::Merged | Cleanup::ItemClosed)) {
                false
            } else {
                self.auto_done(caller, tabs, tab, &facts, &answer).await?
            };
            // A problem child's tab holds the only live trace of its failure, and a throwaway child's session goes
            // with its tab: the report just sent is read in the opener's next turn, so the tab closes in a later
            // pass (the opener idle again, or a read of it).
            if reported && (facts.result == Verdict::Problem || facts.throwaway) {
                continue;
            }
            // A question or blocker the opener has not answered is the child waiting: it stays open for the answer.
            if facts.result == Verdict::Problem
                && self
                    .mailbox
                    .state(&tab.tab_id, &caller.tab_id)
                    .is_some_and(|state| state.waiting)
            {
                continue;
            }
            // The bot gets the result immediately. Its bound worker stays reachable for follow-up
            // until the item closes, unless the opener explicitly requested disposal or merged it.
            if item_finished == Some(false) && cleanup.is_none() {
                continue;
            }
            match auto_close_decision(&facts) {
                AutoCloseDecision::Close {
                    remove_worktree,
                    delete_session,
                } => {
                    // A worker whose landed, clean worktree goes with its tab retires whole: its saved session
                    // goes too once git removed the worktree (`auto_close_tab_closing`). Not a problem verdict: that
                    // session holds the only trace of the failure. Not a tab a relaunch restored either: only a
                    // disposable one has its whole saved history read for the person's typing before the relaunch.
                    let cleanup = cleanup.filter(|_| delete_session).or_else(|| {
                        (remove_worktree && facts.result == Verdict::Ok && !tab.restored)
                            .then_some(Cleanup::Landed)
                    });
                    self.auto_close_tab(caller, tab, remove_worktree, cleanup)
                        .await?;
                }
                AutoCloseDecision::Keep(_) => self.nudge_silent(caller, tab, &facts).await?,
            }
        }
        Ok(())
    }

    /// Whether `tab`'s run is no longer the one main's state shows now: a turn started or ended, it woke or closed.
    fn moved(&self, tab: &ControlTab) -> bool {
        let state = self.host.state();
        !state.tabs.iter().any(|now| {
            now.tab_id == tab.tab_id
                && now.status == tab.status
                && now.busy == tab.busy
                && !now.user_touched
                && !now.hidden
                && !now.recovering()
                && now.close_turn == tab.close_turn
                && now.last_run == tab.last_run
                && !waits(now)
        })
    }

    /// `#autoDone`: a child whose turn ended well with a verdict line (`Result: ok` / `Result: problem — <reason>`)
    /// and sent its opener nothing on the current dispatch gets its `done` report sent for it: the final answer,
    /// through `report` (custody line, outbox, dedupe id, delivery). Measured: the child's own `momo_report` done
    /// cost every worker dispatch two extra model requests. A disposable worker reports its terminal outcome
    /// even without a verdict. A turn the person typed into, or a dispatch already reported, is left alone. A child a relaunch restored counts once a turn of this launch
    /// ended (it went on with its cut-off work, or took a message after the relaunch): its journal says whether it
    /// reported that work itself, and a report main sent before the relaunch has the same id, which the opener's
    /// journal drops. Resolves true when it sent the report.
    async fn auto_done(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        tab: &ControlTab,
        facts: &AutoCloseFacts,
        answer: &str,
    ) -> R<bool> {
        if !facts.opened_by_agent
            || !facts.idle
            || !facts.settled
            || (!facts.throwaway
                && (!facts.answered
                    || facts.ended != Ended::Ok
                    || facts.result == Verdict::Missing))
            || facts.user_touched
            || (tab.restored && tab.last_run.is_none())
            || self.host.state().parent_of(&tab.tab_id) != Some(caller.tab_id.as_str())
        {
            return Ok(false);
        }
        if tab.restored {
            if !self.mailbox.knows(&tab.tab_id) {
                let marks = self.journal_marks(&tab.tab_id).await;
                self.mailbox.seed(&tab.tab_id, marks.dispatch);
            }
            if transcript_ending(&self.transcript(tab, false).await).reported_done {
                return Ok(false);
            }
        }
        let dispatch = self.mailbox.current(&tab.tab_id);
        let state = self.mailbox.state(&tab.tab_id, &caller.tab_id);
        // A question or blocker the opener has not answered stays the child's standing word: a done would read as
        // settled.
        if state.as_ref().is_some_and(|state| state.waiting) {
            return Ok(false);
        }
        // Only a finishing report of this dispatch stands for the answer: a milestone's progress or a note leaves
        // the finish to tell.
        if let Some(state) = &state
            && state.last.dispatch == dispatch
            && matches!(state.last.kind, MailKind::Done | MailKind::Review)
        {
            return Ok(false);
        }
        let dispatch_key = dispatch.clone().unwrap_or_default();
        if self.mem().auto_done_for.get(&tab.tab_id) == Some(&dispatch_key) {
            return Ok(false);
        }
        if (!facts.throwaway && parse_worker_result(Some(answer)).is_none()) || self.moved(tab) {
            return Ok(false);
        }
        self.report(
            tab,
            tabs,
            ReportArgs {
                kind: "done".to_owned(),
                text: cut(answer, MESSAGE_MAX_CHARS),
                dispatch,
                ..ReportArgs::default()
            },
        )
        .await?;
        self.mem()
            .auto_done_for
            .insert(tab.tab_id.clone(), dispatch_key);
        Ok(true)
    }

    /// `#nudgeSilent`: a child whose turn ended well but said nothing about its work (no verdict line, no report on
    /// its current dispatch) is asked once to report; if its next turn still says nothing, its opener is told once.
    /// Never a child the person typed into, one restored by a relaunch, a failed or stopped turn, or one still
    /// working. Idea after OpenRig's stuck sweep and its custody rule that a closed item names how it ended
    /// (mvschwarz/openrig, docs/as-built/architecture/coordination-primitive.md, Apache-2.0).
    async fn nudge_silent(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        facts: &AutoCloseFacts,
    ) -> R<()> {
        if !facts.opened_by_agent
            || !facts.idle
            || !facts.settled
            || !facts.answered
            || facts.ended != Ended::Ok
            || facts.result != Verdict::Missing
            || facts.user_touched
            || tab.restored
        {
            return Ok(());
        }
        let dispatch = self.mailbox.current(&tab.tab_id);
        if let Some(report) = self.mailbox.state(&tab.tab_id, &caller.tab_id)
            && report.last.dispatch == dispatch
        {
            return Ok(());
        }
        // It ended its turn to wait for sessions it opened itself: that rest is deliberate, and their reports wake it.
        let own_at_work = {
            let state = self.host.state();
            let children = self.children_of(&tab.tab_id);
            state
                .tabs
                .iter()
                .any(|open| children.contains(&open.tab_id) && (open.busy || waits(open)))
        };
        if own_at_work {
            return Ok(());
        }
        let answer = self.session_state(tab).await.last.unwrap_or_default();
        let asked = self.mem().nudged.get(&tab.tab_id).cloned();
        let quiet = |text: &str| {
            note_details(
                &format!(
                    "nudge:{}:{}:{}",
                    tab.session_path.as_deref().unwrap_or(&tab.tab_id),
                    dispatch.as_deref().unwrap_or(""),
                    super::super::js::len16(text)
                ),
                caller,
                &caller.title,
                text,
            )
        };
        match asked {
            Some(asked) if asked.dispatch == dispatch => {
                // Still nothing after the turn it was asked in (seen running since, or a new answer is in): its
                // opener hears of it, once.
                if asked.told_opener || (!asked.ran && answer == asked.answer) {
                    return Ok(());
                }
                if let Some(nudge) = self.mem().nudged.get_mut(&tab.tab_id) {
                    nudge.told_opener = true;
                }
                let text = format!(
                    "{} ended its turn again without a verdict line or a report, after Momo asked it to report. Read its answer (momo_session_result) or ask it where the work stands.",
                    label(tab)
                );
                let _ = self
                    .host
                    .mail(
                        &caller.tab_id,
                        &text,
                        &quiet(&text),
                        delivery_for(MailKind::Note),
                    )
                    .await;
            }
            _ => {
                self.mem().nudged.insert(
                    tab.tab_id.clone(),
                    Nudge {
                        dispatch: dispatch.clone(),
                        answer,
                        ran: false,
                        told_opener: false,
                    },
                );
                let text = format!(
                    "Momo: your turn ended with no `Result: ok` / `Result: problem — <reason>` line and no momo_report about this work. Report where it stands now with momo_report (kind done, blocked or question{}), and end your final answer with the Result line.",
                    match &dispatch {
                        Some(dispatch) if !dispatch.is_empty() =>
                            format!(", dispatch \"{dispatch}\""),
                        _ => String::new(),
                    }
                );
                let _ = self
                    .host
                    .mail(
                        &tab.tab_id,
                        &text,
                        &quiet(&text),
                        MailDelivery {
                            trigger_turn: true,
                            aside: true,
                        },
                    )
                    .await;
            }
        }
        Ok(())
    }

    /// `#autoCloseFacts`.
    async fn auto_close_facts(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        opener_idle: bool,
        disposable: bool,
        down: bool,
    ) -> (AutoCloseFacts, String) {
        let asleep = tab.status == TabStatus::Asleep;
        let session = if asleep || down {
            None
        } else {
            Some(self.session_state(tab).await)
        };
        let session_last = session.as_ref().and_then(|session| session.last.as_deref());
        // The transcript speaks where this launch saw nothing (restored, asleep) and for an answer without a
        // verdict line, whose final `done` report may stand for it.
        let ending: Option<TranscriptEnding> =
            if !down && (asleep || tab.restored || parse_worker_result(session_last).is_none()) {
                Some(transcript_ending(&self.transcript(tab, asleep).await))
            } else {
                None
            };
        // The live transcript page only covers the most recent messages. Before disposing of
        // a restored session, read the saved history for a prompt the person typed before relaunch.
        let restored_touched = if disposable && tab.restored {
            let path = tab
                .native_handle
                .as_ref()
                .and_then(|handle| {
                    handle
                        .journal_id()
                        .map(|id| crate::sessions::journal_ref(handle.backend, &id))
                })
                .or_else(|| tab.session_path.clone());
            match path {
                Some(path) => self
                    .host
                    .stored_messages(&self.tab_row(tab, &path))
                    .await
                    .map_or(true, |messages| {
                        messages.is_empty() || transcript_ending(&messages).person_prompted
                    }),
                None => true,
            }
        } else {
            false
        };
        let last = session_last
            .or_else(|| tab.last_run.as_ref().and_then(|run| run.reply.as_deref()))
            .or_else(|| ending.as_ref().and_then(|e| e.last.as_deref()));
        let branch = match &tab.worktree {
            Some(worktree) => Some(
                match self
                    .host
                    .landing(&worktree.reference(), tab.device.as_deref())
                    .await
                {
                    Ok(landing) => BranchLanding {
                        has_work: landing.has_work,
                        landed: landing.landed,
                        clean: landing.clean,
                    },
                    Err(_) => BranchLanding {
                        has_work: false,
                        landed: false,
                        clean: false,
                    },
                },
            ),
            None => None,
        };
        let stop_reason = tab
            .last_run
            .as_ref()
            .map(|run| run.stop_reason.as_str())
            .or(ending.as_ref().and_then(|e| e.stop_reason.as_deref()));
        let state: Option<&SessionStateInfo> = session.as_ref().and_then(|s| s.state.as_ref());
        let failed = down || matches!(stop_reason, Some("error" | "aborted"));
        let answer = if failed {
            let reason = tab
                .failure
                .as_deref()
                .or_else(|| {
                    tab.last_run
                        .as_ref()
                        .and_then(|r| r.error_message.as_deref())
                })
                .or(stop_reason)
                .unwrap_or("worker exited");
            format!("{}\nResult: problem — {reason}", last.unwrap_or(""))
                .trim()
                .to_owned()
        } else {
            last.filter(|s| !s.trim().is_empty())
                .unwrap_or("The worker ended its turn without an answer.")
                .to_owned()
        };
        let dispatch = self.mailbox.current(&tab.tab_id);
        let mailbox_done = self
            .mailbox
            .state(&tab.tab_id, &caller.tab_id)
            .is_some_and(|s| {
                s.last.dispatch == dispatch
                    && matches!(s.last.kind, MailKind::Done | MailKind::Review)
            });
        let collected = opener_idle || self.mem().collected.contains(&tab.tab_id);
        (
            AutoCloseFacts {
                opened_by_agent: tab.auto_closable,
                stored: tab.session_path.is_some(),
                idle: asleep
                    || down
                    || state.is_some_and(|s| {
                        !s.is_streaming
                            && !s.is_compacting
                            && s.queued_message_count.unwrap_or_default() == 0.0
                    }),
                settled: asleep || state.and_then(|state| state.is_settled) != Some(false),
                answered: !trim(last.unwrap_or("")).is_empty(),
                ended: if failed { Ended::Failed } else { Ended::Ok },
                result: match parse_worker_result(last) {
                    Some(WorkerResult::Ok) => Verdict::Ok,
                    Some(WorkerResult::Problem { .. }) => Verdict::Problem,
                    None if mailbox_done || ending.as_ref().is_some_and(|e| e.reported_done) => {
                        Verdict::Ok
                    }
                    None => Verdict::Missing,
                },
                branch,
                looked: tab.looked,
                user_touched: tab.user_touched
                    || restored_touched
                    || (tab.restored && ending.as_ref().is_some_and(|e| e.person_prompted)),
                collected,
                throwaway: disposable,
            },
            answer,
        )
    }

    async fn close_resting_child(&self, caller_tab_id: &str, tab: &ControlTab) -> R<TabClose> {
        let Some(turn) = tab.close_turn.as_ref() else {
            return Ok(TabClose::Kept);
        };
        let numbered = match &tab.last_run {
            Some(run) => run.id == Some(turn.turn) && turn.turn != 0,
            None => turn.turn == 0,
        };
        // A confirmed exit has a separate pool fence even when the process died before agent_end.
        if !numbered && !matches!(tab.status, TabStatus::Error | TabStatus::Exited) {
            return Ok(TabClose::Kept);
        }
        self.close_tab(
            caller_tab_id,
            &tab.tab_id,
            CloseHow {
                auto: true,
                expected_turn: Some(turn),
                wait_ms: self.tuning.auto_close_wait_ms,
                cleared: false,
            },
        )
        .await
    }

    /// `#deleteThrowaway`: a throwaway child's saved session goes with its tab, on the computer it is saved on (the
    /// sidebar's delete), and its opener gets one quiet line saying so. Not when a tab holds the session again (the
    /// person reopened it meanwhile) or the delete failed: then it stays like any closed child. Resolves true when
    /// it was deleted.
    async fn delete_throwaway(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        path: &str,
        cleanup: Cleanup,
    ) -> bool {
        let held =
            self.host.state().tabs.iter().any(|open| {
                open.session_path.as_deref() == Some(path) && open.device == tab.device
            });
        if held {
            return false;
        }
        if self
            .host
            .delete_stored(&self.tab_row(tab, path), true)
            .await
            .is_err()
        {
            return false;
        }
        self.fates().deleted(
            self.fated(tab, caller.saved_identity()),
            cleanup.reason(),
            None,
        );
        let text = format!("Deleted {} after its work ended.", label(tab));
        let id = format!("throwaway:{}:{path}", tab.device.as_deref().unwrap_or(""));
        let _ = self
            .host
            .mail(
                &caller.tab_id,
                &text,
                &json!({
                    "id": id,
                    "from": tab.tab_id,
                    "fromTitle": tab.name(),
                    "kind": "note",
                    "label": "note",
                    "text": text,
                    "silent": true,
                }),
                delivery_for(MailKind::Note),
            )
            .await;
        true
    }

    /// `#autoCloseTab`.
    async fn auto_close_tab(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        remove_worktree: bool,
        cleanup: Option<Cleanup>,
    ) -> R<()> {
        // A tab the close would keep (its paired page's unsaved Files edits): not worth reading the child.
        if matches!(
            tab_close_step(&close_facts(tab), false),
            TabCloseStep::Keep(_)
        ) {
            return Ok(());
        }
        self.mem().closing.insert(tab.tab_id.clone());
        let done = self
            .auto_close_tab_closing(caller, tab, remove_worktree, cleanup)
            .await;
        self.mem().closing.remove(&tab.tab_id);
        done
    }

    async fn auto_close_tab_closing(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        remove_worktree: bool,
        cleanup: Option<Cleanup>,
    ) -> R<()> {
        // Read before the close: the closed record keeps them for the opener's family cost.
        // Never probe an asleep or exited tab (probing an asleep tab could wake it and abort the close).
        let (model, cost, split) = if tab.status.is_up() {
            tokio::join!(
                async {
                    let response = self
                        .host
                        .command(
                            &tab.tab_id,
                            &json!({ "type": "get_state", "brief": true }),
                            Deadline::Ms(self.tuning.state_timeout_ms),
                        )
                        .await
                        .ok()
                        .filter(|response| response.success)?;
                    let info: SessionStateInfo = serde_json::from_value(response.data?).ok()?;
                    info.model
                },
                self.cost(tab),
                self.split(tab),
            )
        } else {
            (None, 0.0, None)
        };
        if self.moved(tab) {
            return Ok(());
        }
        // Not closed (the window kept it, the person came to it meanwhile, or its paired page holds unsaved Files
        // edits in it): nothing else changes, and a later pass tries again.
        if let Some(Cleanup::ItemClosed) = cleanup
            && self.items().worker_item_finished(
                tab.device.as_deref(),
                &tab.tab_id,
                &tab.former_ids,
                tab.session_path.as_deref(),
            ) != Some(true)
        {
            return Ok(());
        }
        let outcome = self.close_resting_child(&caller.tab_id, tab).await?;
        if outcome != TabClose::Closed {
            return Ok(());
        }
        self.mem().throwaway.remove(&tab.tab_id);
        let removed = match (&tab.worktree, remove_worktree) {
            (Some(worktree), true) => matches!(
                self.host
                    .remove_safe_worktree(&worktree.reference(), tab.device.as_deref())
                    .await,
                Ok(Some(_))
            ),
            _ => false,
        };
        let path = tab.session_path.clone().unwrap_or_default();
        if path.is_empty() {
            return Ok(());
        }
        // A worktree git kept would lose the session that names it: then the session stays too.
        if let Some(cleanup) = cleanup
            && (tab.worktree.is_none() || removed)
            && self.delete_throwaway(caller, tab, &path, cleanup).await
        {
            return Ok(());
        }
        self.remember_closed(tab, Some(caller), fate_by::AUTO_CLOSE);
        let mut tab_ids = vec![tab.tab_id.clone()];
        tab_ids.extend(tab.former_ids.iter().cloned());
        tab_ids.truncate(MAX_CLOSED_TAB_IDS);
        self.host.record_closed(&ClosedChild {
            path,
            opened_by_session: caller.session_path.clone().unwrap_or_default(),
            opened_by_device: Some(caller.device.clone().unwrap_or_default()),
            title: tab.name().to_owned(),
            cwd: match (&tab.worktree, removed) {
                (Some(worktree), true) => worktree.base_cwd.clone(),
                _ => tab.cwd.clone(),
            },
            device: tab.device.clone(),
            // The ids its opener was given keep naming the session after a relaunch (`find`).
            tab_ids: Some(tab_ids),
            closed_at: self.now(),
            model: model.map(|model| format!("{}/{}", model.provider, model.id)),
            cost: (cost > 0.0).then_some(cost),
            split,
        });
        Ok(())
    }
}
