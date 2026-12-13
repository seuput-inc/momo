//! Closing what an opener started once its work landed: `autoClose`, `#autoDone` (and fallback
//! wakeup for turns ended without `momo_report`), `#autoCloseFacts`, `#autoCloseTab`, with
//! `#tabRow`, `#transcript` and `#deleteThrowaway`.

use serde_json::json;
use sha2::{Digest, Sha256};

use super::super::AgentControl;
use super::super::fail::R;
use super::super::host::Deadline;
use super::super::js::{cut, trim};
use super::super::pace::pace_line;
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
use crate::agentctl::rules::custody::custody_of;
use crate::agentctl::rules::mail::{Mail, MailKind, delivery_for, mail_details, mail_text};
use crate::agentctl::rules::pickup::{WorkerResult, parse_worker_result};
use crate::agentctl::rules::tab_close::{TabCloseFacts, TabCloseStep, tab_close_step};

/// How many ids of a closed child's tab its record keeps (`MAX_CLOSED_TAB_IDS`).
const MAX_CLOSED_TAB_IDS: usize = 9;

/// The reason a child's turn that never replied to the message it was handed reports (#185).
const UNREPLIED: &str =
    "its turn ended without replying to the last message; send the message again";

fn close_facts(tab: &ControlTab) -> TabCloseFacts {
    TabCloseFacts {
        web_edits: tab.web_edits.map(|edits| edits.to_rules()),
        looked: tab.looked,
        user_touched: tab.user_touched,
    }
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

/// Resolves the verified native resume handle for `tab` and `path`, falling back to synthesizing one
/// from `tab.backend` when `tab` belongs to a Provider CLI or Direct API backend whose `native_handle`
/// was not echoed on the tab snapshot yet.
pub(in crate::agentctl::service) fn effective_native_handle(
    tab: &ControlTab,
    path: &str,
) -> Option<crate::agent::types::ResumeHandle> {
    if let Some(handle) = tab.native_handle.as_ref()
        && handle.backend != crate::agent::BackendId::Omp
        && handle.native_id == path
    {
        return Some(handle.clone());
    }
    let backend = tab
        .backend
        .filter(|backend| *backend != crate::agent::BackendId::Omp)?;
    if path.is_empty()
        || path.ends_with(".jsonl")
        || path.starts_with("momo-journal:")
        || path.starts_with("momo-live:")
    {
        return None;
    }
    let mut handle = crate::agent::types::ResumeHandle::new(backend, path.to_owned());
    if !tab.cwd.is_empty() {
        handle.cwd = Some(std::path::PathBuf::from(&tab.cwd));
    }
    Some(handle)
}

/// Converts a tab's `path` to the stored reference accepted by `stored_messages` and catalog deletion:
/// `momo-journal:<backend>:<journal_id>` for native-journal sessions, else `path` as given.
pub(in crate::agentctl::service) fn stored_session_ref(
    tab: &ControlTab,
    path: &str,
) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    if path.starts_with("momo-journal:") {
        return Some(path.to_owned());
    }
    if let Some(handle) = effective_native_handle(tab, path)
        && let Some(id) = handle.journal_id()
    {
        return Some(crate::sessions::journal_ref(handle.backend, &id));
    }
    Some(path.to_owned())
}

impl AgentControl {
    /// `#tabRow`: a tab's saved session as a stored row, read on the computer the tab runs on.
    pub fn tab_row(&self, tab: &ControlTab, path: &str) -> StoredSession {
        StoredSession {
            native_handle: effective_native_handle(tab, path),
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
    pub async fn transcript(&self, tab: &ControlTab, asleep: bool) -> Vec<AgentMessage> {
        if asleep {
            let Some(path) = tab
                .session_path
                .as_deref()
                .and_then(|path| stored_session_ref(tab, path))
            else {
                return Vec::new();
            };
            return self
                .host
                .stored_messages(&self.tab_row(tab, &path))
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
        self.sweep_children(caller_tab_id, None).await
    }

    /// Run the usual retirement checks immediately for this worker. A close failure
    /// must never turn a committed merge or item update into a failed operation.
    pub(super) async fn retire_worker(&self, caller: &ControlTab, child: &str) {
        if let Err(error) = self.sweep_children(&caller.tab_id, Some(child)).await {
            eprintln!("[auto-close] could not retire {child}: {}", error.message());
        }
    }

    async fn sweep_children(&self, caller_tab_id: &str, only: Option<&str>) -> R<()> {
        let (tabs, caller) = {
            let state = self.host.state();
            if !state.enabled {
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
        if !self.mem().sweeping.insert(caller_tab_id.to_owned()) {
            return Ok(());
        }
        let swept = self.auto_close_pass(&caller, &tabs, only).await;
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
                || tab.setup_pending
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
                // Closing the opener bypasses the ordinary retirement pass. Keep
                // its orphan's saved session, but reclaim a finished checkout.
                let item_open = self.items().worker_item_finished(
                    tab.device.as_deref(),
                    &tab.tab_id,
                    &tab.former_ids,
                    tab.session_path.as_deref(),
                ) == Some(false);
                if !item_open
                    && !tab.restored
                    && !tab.recovering()
                    && tab.cut_off.is_none()
                    && self.children_of(&tab.tab_id).is_empty()
                    && self
                        .branch_landing(&tab)
                        .await
                        .is_some_and(|b| b.has_work && b.landed && b.clean)
                {
                    self.remove_retired_worktree(&tab).await;
                }
            }
        }
    }

    async fn auto_close_pass(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        only: Option<&str>,
    ) -> R<()> {
        let opener_idle = !caller.busy && !caller.resuming && !waits(caller);
        for tab in tabs {
            if only.is_some_and(|id| id != tab.tab_id || tab.worktree.is_none()) {
                continue;
            }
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
            if tab.cut_off.is_some() || tab.setup_pending {
                continue;
            }
            if tab.busy || waits(tab) {
                self.mem().collected.remove(&tab.tab_id);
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
            let (facts, answer, restored_landed_clean) = self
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
                self.auto_done(
                    caller,
                    tabs,
                    tab,
                    &facts,
                    &answer,
                    item_finished == Some(false),
                )
                .await?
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
                    // session holds the only trace of the failure. Restored worktree tabs delete their saved session
                    // only when their full saved history was verified untouched (`restored_landed_clean`).
                    let cleanup = cleanup.filter(|_| delete_session).or_else(|| {
                        (remove_worktree
                            && facts.result == Verdict::Ok
                            && (!tab.restored || restored_landed_clean))
                            .then_some(Cleanup::Landed)
                    });
                    self.auto_close_tab(caller, tab, remove_worktree, cleanup)
                        .await?;
                }
                AutoCloseDecision::Keep(_) => {}
            }
        }
        Ok(())
    }

    /// Whether `tab`'s run is no longer the one main's state shows now: a turn started or ended, it woke or closed.
    fn moved(&self, tab: &ControlTab) -> bool {
        let state = self.host.state();
        !state.tabs.iter().any(|now| {
            now.tab_id == tab.tab_id
                // A CLI may have promoted its pending journal during the state probe.
                // Re-evaluate the new identity before closing and deleting anything.
                && now.session_path == tab.session_path
                && now.backend == tab.backend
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

    /// `#autoDone`: a child whose turn ended well and sent its opener no finishing/decision report on
    /// the current dispatch wakes its opener once:
    /// - When it ended with a verdict line (`Result: ok` / `Result: problem — <reason>`) or is
    ///   disposable (`throwaway`), or belongs to an open item, main sends its `done` report through `report` (custody line,
    ///   outbox, dedupe id, delivery).
    /// - When it ended without a verdict line and without calling `momo_report` (`done`, `review`,
    ///   `blocked`, `question`), main sends a fallback `momo-mail` wakeup to the opener with the last
    ///   assistant response, git custody summary, and guidance to inspect with `momo_session_read` or
    ///   re-instruct with `momo_session_send` (without recording a child-sent `done` in the mailbox).
    ///
    /// A turn the person typed into, a failed/stopped turn, a child waiting on its own sub-sessions,
    /// or a dispatch already reported is left alone. Resolves true when it sent the wakeup mail.
    async fn auto_done(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        tab: &ControlTab,
        facts: &AutoCloseFacts,
        answer: &str,
        open_item: bool,
    ) -> R<bool> {
        if !facts.opened_by_agent
            || !facts.idle
            || !facts.settled
            || (tab.restored && tab.last_run.is_none())
            || self.host.state().parent_of(&tab.tab_id) != Some(caller.tab_id.as_str())
        {
            return Ok(false);
        }
        if self.settle_wake(caller, tab).await? {
            return Ok(true);
        }
        if (!facts.throwaway && facts.ended != Ended::Ok) || facts.user_touched {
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
        // An ordinary idle edge leaves a question open. A final worker verdict is itself
        // the done report, even when the worker raised a blocker earlier in the turn.
        let verdict = parse_worker_result(Some(answer)).is_some();
        if (!verdict || !facts.answered) && state.as_ref().is_some_and(|state| state.waiting) {
            return Ok(false);
        }
        // Only a finishing or decision report of this dispatch stands for the turn: a milestone's
        // progress or a note still leaves the finish to tell.
        if let Some(state) = &state
            && state.last.dispatch == dispatch
            && matches!(state.last.kind, MailKind::Done | MailKind::Review)
        {
            return Ok(false);
        }
        // Told once per ended turn, not once per dispatch (#168): a dispatch whose turn ended silently, was told, and
        // ran again (an aside, a woken retry) ends silently again and is told again. A turn that ended before the
        // opener handed this dispatch is an earlier dispatch's ending: its new turn has not shown yet.
        let turn = tab.last_run.as_ref().and_then(|run| run.id);
        if turn.is_some() && self.mem().dispatch_turn.get(&tab.tab_id).copied() == turn {
            return Ok(false);
        }
        let dispatch_key = format!(
            "{}#{}",
            dispatch.as_deref().unwrap_or_default(),
            turn.map(|turn| turn.to_string()).unwrap_or_default()
        );
        if self.mem().auto_done_for.get(&tab.tab_id) == Some(&dispatch_key) {
            return Ok(false);
        }
        // A worker can rest while waiting for its own children, including on a managed item.
        if !facts.throwaway && !verdict {
            let state = self.host.state();
            let children = self.children_of(&tab.tab_id);
            if state
                .tabs
                .iter()
                .any(|open| children.contains(&open.tab_id) && (open.busy || waits(open)))
            {
                return Ok(false);
            }
        }
        if self.moved(tab) {
            return Ok(false);
        }
        // An item needs the same dispatch receipt and worker event even without a Result line.
        // The bot still owns review and closure. This only records the end of the worker turn.
        if facts.throwaway || verdict || open_item {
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
            return Ok(true);
        }
        let custody_future = async {
            match &tab.worktree {
                Some(worktree) => self
                    .host
                    .branch_facts(&worktree.reference(), tab.device.as_deref())
                    .await
                    .ok()
                    .map(|facts| custody_of(&facts, &[])),
                None => None,
            }
        };
        let pace_future = async {
            match &tab.session_path {
                Some(path) => self.pace_of(path, tab.device.as_deref()).await,
                None => None,
            }
        };
        let (custody, pace) = tokio::join!(custody_future, pace_future);
        if self.moved(tab) {
            return Ok(false);
        }
        let text = [
            Some(cut(answer, MESSAGE_MAX_CHARS)),
            custody.as_ref().map(|c| c.line.clone()),
            pace.as_ref().map(pace_line),
        ]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
        let id = {
            let sender_id = tab.session_path.as_deref().unwrap_or(&tab.tab_id);
            let receiver_id = caller.session_path.as_deref().unwrap_or(&caller.tab_id);
            let joined =
                [sender_id, receiver_id, "idle_without_report", &dispatch_key].join("\u{0}");
            let digest = Sha256::digest(joined.as_bytes());
            digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()[..24]
                .to_owned()
        };
        let mut mail = {
            let bots = self.bots();
            let (title, bot) = super::super::messages::sender(&bots, tab);
            let mut mail = Mail::new(
                &id,
                &tab.tab_id,
                title,
                &caller.tab_id,
                MailKind::Done,
                &text,
                self.now(),
            );
            mail.from_bot = bot.map(str::to_owned);
            mail
        };
        mail.dispatch = dispatch;
        let base_instruction = "This child session ended its turn without calling momo_report. Inspect its work with momo_session_read or send follow-up instructions with momo_session_send.";
        mail.instruction = Some(match self.working_item_done_reminder(tab) {
            Some(reminder) => format!("{base_instruction} {reminder}"),
            None => base_instruction.to_owned(),
        });
        self.host
            .mail(
                &caller.tab_id,
                &mail_text(&mail),
                &mail_details(&mail),
                delivery_for(MailKind::Done),
            )
            .await?;
        self.host.review_changed(&caller.tab_id);
        self.arrive(&caller.tab_id);
        self.mem()
            .auto_done_for
            .insert(tab.tab_id.clone(), dispatch_key);
        Ok(true)
    }

    /// #447: a child that sent its opener a `done`/`review` report and then went on working (builds, e2e checks)
    /// ends its turn later. An opener that ended its turn to wait for it in between (it rested, or its `momo_merge`
    /// was refused as "still working") hears nothing else: the report it has is this dispatch's, so no other wakeup
    /// comes. The turn's real end wakes it once, saying the child is idle now and can be merged or collected.
    /// Resolves true when it sent the wakeup mail.
    async fn settle_wake(&self, caller: &ControlTab, tab: &ControlTab) -> R<bool> {
        let Some(owed) = self.mem().settle_owed.get(&tab.tab_id).cloned() else {
            return Ok(false);
        };
        // Another opener's, or a dispatch the opener has since replaced: that word no longer waits.
        if owed.opener != caller.tab_id || owed.dispatch != self.mailbox.current(&tab.tab_id) {
            self.mem().settle_owed.remove(&tab.tab_id);
            return Ok(false);
        }
        // Unless its merge was refused, the opener waits on this child only if it ran a turn since the report and rests
        // now. One still in its turn (or not yet woken by the report) finds the child idle when it acts: the word is
        // spent.
        let opener_run = caller.last_run.as_ref().and_then(|run| run.id);
        let rested = !caller.busy
            && !caller.resuming
            && !waits(caller)
            && opener_run.is_some()
            && opener_run != owed.opener_run;
        if !owed.refused && !rested {
            self.mem().settle_owed.remove(&tab.tab_id);
            return Ok(false);
        }
        if self.moved(tab) {
            return Ok(false);
        }
        let id = {
            let sender_id = tab.session_path.as_deref().unwrap_or(&tab.tab_id);
            let receiver_id = caller.session_path.as_deref().unwrap_or(&caller.tab_id);
            let turn = tab
                .last_run
                .as_ref()
                .and_then(|run| run.id)
                .map(|turn| turn.to_string())
                .unwrap_or_default();
            let joined = [
                sender_id,
                receiver_id,
                "settled_after_report",
                owed.dispatch.as_deref().unwrap_or(""),
                turn.as_str(),
            ]
            .join("\u{0}");
            let digest = Sha256::digest(joined.as_bytes());
            digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()[..24]
                .to_owned()
        };
        let text = format!(
            "{} finished its turn and is idle now. Its earlier report on this dispatch stands; nothing new was reported.",
            label(tab)
        );
        let mut mail = {
            let bots = self.bots();
            let (title, bot) = super::super::messages::sender(&bots, tab);
            let mut mail = Mail::new(
                &id,
                &tab.tab_id,
                title,
                &caller.tab_id,
                MailKind::Done,
                &text,
                self.now(),
            );
            mail.from_bot = bot.map(str::to_owned);
            mail
        };
        mail.dispatch = owed.dispatch.clone();
        let base_instruction = "It was still working when it reported, so a momo_merge or collect then was early. Merge it now (momo_merge), or judge it (momo_compare, momo_session_read) and reply.";
        mail.instruction = Some(match self.working_item_done_reminder(tab) {
            Some(reminder) => format!("{base_instruction} {reminder}"),
            None => base_instruction.to_owned(),
        });
        // Taken before the send: a second pass while it is on its way finds nothing owed.
        self.mem().settle_owed.remove(&tab.tab_id);
        self.host
            .mail(
                &caller.tab_id,
                &mail_text(&mail),
                &mail_details(&mail),
                delivery_for(MailKind::Done),
            )
            .await?;
        self.host.review_changed(&caller.tab_id);
        self.arrive(&caller.tab_id);
        Ok(true)
    }

    async fn branch_landing(&self, tab: &ControlTab) -> Option<BranchLanding> {
        match &tab.worktree {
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
        }
    }

    /// `#autoCloseFacts`.
    async fn auto_close_facts(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        opener_idle: bool,
        disposable: bool,
        down: bool,
    ) -> (AutoCloseFacts, String, bool) {
        let asleep = tab.status == TabStatus::Asleep;
        let session = if asleep || down {
            None
        } else {
            Some(self.session_state(tab).await)
        };
        let session_last = session.as_ref().and_then(|session| session.last.as_deref());
        // The transcript speaks where this launch saw nothing (restored, asleep) and for an answer without a
        // verdict line, whose final `done` report may stand for it.
        let run_reply = tab
            .last_run
            .as_ref()
            .and_then(|run| run.reply.as_deref())
            .filter(|s| !s.trim().is_empty());
        let transcript = if !down
            && (asleep
                || tab.restored
                || run_reply.is_none()
                || parse_worker_result(session_last).is_none())
        {
            Some(self.transcript(tab, asleep).await)
        } else {
            None
        };
        // get_last_assistant_text skips empty and tool-only replies and can return a
        // previous turn's verdict. Prefer the ending of this turn when we can see it.
        let saw_assistant = transcript
            .as_ref()
            .is_some_and(|rows| rows.iter().any(|row| row.role == "assistant"));
        let ending: Option<TranscriptEnding> = transcript.as_deref().map(transcript_ending);
        // The live transcript page only covers the most recent messages. Before disposing of
        // a restored session (or deleting the saved session of a restored worktree worker whose
        // landed worktree will be removed), read the saved history for a prompt the person typed
        // before relaunch. An asleep tab's transcript above already is that saved history (an
        // unreadable one comes back empty): it is read once, not twice.
        let saved_history = transcript.filter(|_| asleep);
        let restored_history_touched = if tab.restored && (disposable || tab.worktree.is_some()) {
            if let Some(messages) = saved_history {
                messages.is_empty() || transcript_ending(&messages).person_prompted
            } else {
                let path = tab
                    .session_path
                    .as_deref()
                    .and_then(|path| stored_session_ref(tab, path));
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
            }
        } else {
            false
        };
        let restored_touched = disposable && restored_history_touched;
        let restored_landed_clean =
            tab.restored && tab.worktree.is_some() && !restored_history_touched;
        // A turn that ended with no word or call after the message it was handed never took it (its backend ended the
        // turn before the reply, #185): the last answer is an earlier message's, never told as this one's.
        let unreplied = ending.as_ref().is_some_and(|e| !e.replied);
        let last = match run_reply {
            // The pool caps its preview, so use the full reply if it matches.
            Some(reply) => Some(
                session_last
                    .filter(|text| text.starts_with(reply))
                    .unwrap_or(reply),
            ),
            None if saw_assistant => ending.as_ref().and_then(|e| e.last.as_deref()),
            None => session_last,
        }
        .filter(|_| !unreplied);
        let branch = self.branch_landing(tab).await;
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
        } else if unreplied {
            format!(
                "The worker's turn ended without replying to the last message it was sent; its last answer belongs to an earlier message.\nResult: problem — {UNREPLIED}"
            )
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
                    _ if unreplied && !failed => Verdict::Problem,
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
            restored_landed_clean,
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
        let primary = self.tab_row(tab, path);
        if let Err(err) = self.host.delete_stored(&primary, true).await {
            if err.has_code("session_open_in_tab") || err.has_code("session_running") {
                return false;
            }
            let Some(journal_ref) = stored_session_ref(tab, path)
                .filter(|r| r.starts_with("momo-journal:") && r != path)
            else {
                eprintln!(
                    "[auto-close] could not delete retired session {path}: {}",
                    err.message()
                );
                return false;
            };
            let fallback_row = StoredSession {
                native_handle: None,
                ..self.tab_row(tab, &journal_ref)
            };
            if let Err(fallback_err) = self.host.delete_stored(&fallback_row, true).await {
                eprintln!(
                    "[auto-close] could not delete retired session {path} ({journal_ref}): {}",
                    fallback_err.message()
                );
                return false;
            }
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
        if !self.mem().closing.insert(tab.tab_id.clone()) {
            return Ok(());
        }
        let done = self
            .auto_close_tab_closing(caller, tab, remove_worktree, cleanup)
            .await;
        self.mem().closing.remove(&tab.tab_id);
        done
    }

    async fn remove_retired_worktree(&self, tab: &ControlTab) -> bool {
        let Some(tree) = &tab.worktree else {
            return false;
        };
        match self
            .host
            .remove_safe_worktree(
                &tree.reference(),
                tab.device.as_deref(),
                tab.session_path.as_deref(),
            )
            .await
        {
            Ok(removed) => removed.is_some(),
            Err(error) => {
                eprintln!("[auto-close] kept {}: {}", tree.path, error.message());
                false
            }
        }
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
        let removed = remove_worktree && self.remove_retired_worktree(tab).await;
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
