//! Closing what an opener started once its work landed: `autoClose`, `#autoDone` (and fallback
//! wakeup for turns ended without `momo_report`), `#autoCloseFacts`, `#autoCloseTab`, with
//! `#tabRow`, `#transcript` and `#deleteThrowaway`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use serde_json::json;
use sha2::{Digest, Sha256};

use super::super::fail::{Fail, R};
use super::super::host::Deadline;
use super::super::js::{cut, trim};
use super::super::pace::pace_line;
use super::super::sessions::{CloseHow, TabClose, native_history_ref};
use super::super::text::{TranscriptEnding, label, transcript_ending, transcript_page, waits};
use super::super::types::{
    AgentMessage, ClosedChild, ControlTab, ReportArgs, SessionStateInfo, StoredSession, TabStatus,
};
use super::super::{AgentControl, RestoredReport};
use super::retire::{Receipts, WorkerLink};
use super::review::{Children, Stamp};
use super::{EVIDENCE_MESSAGES, MESSAGE_MAX_CHARS};
use crate::agentctl::journal::session_fates::fate_by;
use crate::agentctl::rules::auto_close::{
    AutoCloseDecision, AutoCloseFacts, BranchLanding, Ended, Verdict, auto_close_decision,
};
use crate::agentctl::rules::custody::custody_of;
use crate::agentctl::rules::mail::{Mail, MailKind, delivery_for, mail_details, mail_text};
use crate::agentctl::rules::pickup::{WorkerResult, parse_worker_result};
use crate::agentctl::rules::tab_close::{TabCloseFacts, TabCloseStep, tab_close_step};
use crate::relock::Relock;

#[path = "finish_check.rs"]
mod finish_check;
pub(in crate::agentctl::service) use finish_check::{Closing, ClosingMark};

/// Compare, automatic reports and finish reminders all judge the same assignment.
pub(super) fn assignment_messages(messages: &[AgentMessage]) -> &[AgentMessage] {
    let start = messages
        .iter()
        .rposition(|m| {
            m.role == "user" && m.synthetic != Some(true) && !finish_check::is_continuation(m)
        })
        .map_or(0, |i| i + 1);
    &messages[start..]
}

fn turn_checks(messages: &[AgentMessage]) -> Option<Vec<super::super::types::ReportCheck>> {
    let checks = super::super::text::checks_run(assignment_messages(messages));
    (!checks.is_empty()).then(|| {
        checks
            .into_iter()
            .map(|c| super::super::types::ReportCheck {
                command: c.command,
                passed: c.passed,
            })
            .collect()
    })
}

#[test]
fn automatic_checks_only_include_the_last_assignment() {
    let messages = serde_json::from_value::<Vec<AgentMessage>>(json!([
        {"role":"bashExecution","command":"cargo test old","exitCode":0},
        {"role":"user","content":"next"},
        {"role":"bashExecution","command":"cat app.test.tsx","exitCode":0},
        {"role":"assistant","content":[{"type":"toolCall","name":"bash","id":"search","arguments":{"command":"rg 'test' src"}}]},
        {"role":"toolResult","toolCallId":"search","isError":true},
        {"role":"bashExecution","command":"cargo test","exitCode":0},
        {"role":"bashExecution","command":"cargo clippy","exitCode":1}
    ]))
    .unwrap();
    assert!(turn_checks(&messages[..5]).is_none());
    let checks = turn_checks(&messages).unwrap();
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0].command, "cargo test");
    assert!(checks[0].passed);
    assert!(!checks[1].passed);
    assert!(turn_checks(&[]).is_none());
}

#[test]
fn automatic_reports_include_native_backend_checks() {
    for (name, args) in [
        ("Bash", json!({"command":"cargo test"})),
        ("shell", json!({"command":"cargo test"})),
        (
            "run_command",
            json!({"CommandLine":"cargo test","WaitMsBeforeAsync":1000}),
        ),
        ("run_command", json!({"command":"cargo test"})),
        ("exec_command", json!({"cmd":"cargo test"})),
        ("bash", json!({"command":"cargo test"})),
    ] {
        let messages = serde_json::from_value::<Vec<AgentMessage>>(json!([
            {"role":"user","content":"verify the fix"},
            {"role":"assistant","content":[{"type":"toolCall","name":name,"id":"run","arguments":args}]},
            {"role":"toolResult","toolCallId":"run","toolName":name,"isError":false,
             "content":[{"type":"text","text":"test result: ok. 1 passed; 0 failed"}]}
        ])).unwrap();
        let checks = turn_checks(&messages).unwrap_or_else(|| panic!("missing {name} check"));
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].command, "cargo test");
        assert!(checks[0].passed);
    }
}

/// How many ids of a closed child's tab its record keeps (`MAX_CLOSED_TAB_IDS`).
const MAX_CLOSED_TAB_IDS: usize = 9;

/// The reason a child's turn that never replied to the message it was handed reports (#185).
const UNREPLIED: &str =
    "its turn ended without replying to the last message; send the message again";

/// What the passes read of a saved transcript: whether it holds any message, whether an assistant spoke in it, and
/// how it ends.
#[derive(Clone, Debug)]
pub(super) struct SavedEnding {
    pub empty: bool,
    pub assistant: bool,
    pub assigned_first: bool,
    pub error_message: Option<String>,
    pub dispatch: u64,
    pub ending: TranscriptEnding,
}

/// A missing transcript cannot clear a worker, even when the tab has no live typing mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerInput {
    Protected,
    Unknown,
    Automated,
}

impl WorkerInput {
    pub fn protected(self) -> bool {
        self != Self::Automated
    }
}

impl SavedEnding {
    pub(super) fn input(&self) -> WorkerInput {
        if self.empty {
            WorkerInput::Unknown
        } else if self.ending.person_prompted {
            WorkerInput::Protected
        } else {
            WorkerInput::Automated
        }
    }

    pub(super) fn closed_by(&self, otherwise: &'static str) -> &'static str {
        if self.ending.stop_reason.as_deref() == Some("stop")
            && !matches!(
                parse_worker_result(self.ending.last.as_deref()),
                Some(WorkerResult::Problem { .. })
            )
        {
            fate_by::WORKER_DONE
        } else {
            otherwise
        }
    }

    pub(super) fn of(messages: &[AgentMessage]) -> SavedEnding {
        SavedEnding {
            empty: messages.is_empty(),
            error_message: messages
                .iter()
                .rev()
                .find(|m| m.role == "assistant")
                .and_then(|m| m.error_message.clone()),
            assigned_first: messages
                .iter()
                .find(|m| {
                    matches!(m.role.as_str(), "user" | "assistant") && m.synthetic != Some(true)
                })
                .is_some_and(|m| {
                    m.role == "user"
                        && m.attribution.as_deref() == Some("agent")
                        && super::super::text::journal_marks(std::slice::from_ref(m)).dispatch == 1
                }),
            dispatch: super::super::text::journal_marks(messages).dispatch,
            assistant: messages.iter().any(|message| message.role == "assistant"),
            ending: super::super::text::saved_transcript_ending(messages),
        }
    }
}

/// A saved session file's size and modification time: omp appends each entry, and a rewrite moves the time.
pub(super) type FileStamp = (u64, SystemTime);

/// Per cache. Evict the oldest file first.
const SAVED_FILES_MAX: usize = 256;

/// Reuse worker endings and opener receipts across sweeps until the local file changes (#786, #943).
pub(super) struct SavedFiles<T> {
    known: HashMap<String, (FileStamp, T)>,
    order: VecDeque<String>,
}

static KEPT: LazyLock<Mutex<Children<BranchLanding>>> =
    LazyLock::new(|| Mutex::new(Children::new()));

static SAVED_ENDINGS: LazyLock<Mutex<SavedFiles<SavedEnding>>> = LazyLock::new(Mutex::default);

impl<T> Default for SavedFiles<T> {
    fn default() -> Self {
        Self {
            known: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

impl<T: Clone> SavedFiles<T> {
    pub(super) fn get(&self, file: &str, stamp: FileStamp) -> Option<T> {
        self.known
            .get(file)
            .filter(|(seen, _)| *seen == stamp)
            .map(|(_, ending)| ending.clone())
    }

    pub(super) fn keep(&mut self, file: String, stamp: FileStamp, ending: T) {
        if self.known.insert(file.clone(), (stamp, ending)).is_none() {
            self.order.push_back(file);
        }
        while self.order.len() > SAVED_FILES_MAX {
            if let Some(oldest) = self.order.pop_front() {
                self.known.remove(&oldest);
            }
        }
    }
}

/// The stamp of a saved session file this computer holds; none for a session on another computer, a journal ref or a
/// file that is gone.
pub(super) async fn saved_stamp(device: Option<&str>, file: &str) -> Option<FileStamp> {
    if device.is_some() || !std::path::Path::new(file).is_absolute() {
        return None;
    }
    let meta = tokio::fs::metadata(file).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((meta.len(), meta.modified().ok()?))
}

pub(super) fn failed_answer(last: Option<&str>, reason: &str) -> String {
    format!("{}\nResult: problem — {reason}", last.unwrap_or(""))
        .trim()
        .to_owned()
}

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
    Reported,
    WorkingItem { throwaway: bool },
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
    native_history_ref(path, effective_native_handle(tab, path).as_ref())
        .or_else(|| Some(path.to_owned()))
}

// The pool uses the backend conversation id while the catalog uses a journal ref.
// Compare either spelling using the backend of the live tab, never a title or folder.
pub(super) fn same_worker_session(tab: &ControlTab, saved: &str) -> bool {
    let Some(path) = tab.session_path.as_deref().filter(|path| !path.is_empty()) else {
        return false;
    };
    path == saved
        || (tab.device.is_none() && crate::agentctl::journal::items::same_local_worker(path, saved))
        || ((path.starts_with("momo-journal:") || saved.starts_with("momo-journal:"))
            && stored_session_ref(tab, path) == stored_session_ref(tab, saved))
}

// The opening sentence identifies the notice in outbox entries from older
// versions too. Never copy the previous board snapshot from the suffix.
const SILENT: (&str, &str) = (
    "This child session ended its turn without calling momo_report.",
    "If already collected or deleted, use this report and skip session lookup. Otherwise inspect its work with momo_session_read or send follow-up instructions with momo_session_send.",
);
const SETTLED: (&str, &str) = (
    "It was still working when it reported, so a momo_merge or collect then was early.",
    "If already collected or deleted, use the earlier report and skip session lookup. Otherwise confirm it is still idle before you merge (momo_merge), or judge it (momo_compare, momo_session_read) and reply.",
);

const SETTLED_BODY: &str = " finished its turn and is idle now. Its earlier report on this dispatch stands; nothing new was reported.";

/// Only Momo's settlement notice describes the worker's state in the body.
/// A report quoting the same words, including a silent worker's answer, is verbatim.
pub(super) fn delayed_settlement(previous: &str, body: &str) -> Option<String> {
    if !previous.trim_start().starts_with(SETTLED.0) {
        return None;
    }
    let label = body.strip_suffix(SETTLED_BODY)?;
    Some(format!(
        "{label} finished the turn covered by the earlier report. Nothing new was reported."
    ))
}

impl AgentControl {
    fn auto_guidance(&self, worker: &ControlTab, (notice, action): (&str, &str)) -> String {
        let mut guidance = format!("{notice} {action}");
        if let Some(reminder) = self.working_item_done_reminder(worker) {
            guidance.push(' ');
            guidance.push_str(&reminder);
        }
        guidance
    }

    pub(super) fn refreshed_done_guidance(
        &self,
        worker: &ControlTab,
        opener: Option<&ControlTab>,
        dispatch: Option<&str>,
        previous: &str,
    ) -> String {
        let notice = [SILENT, SETTLED]
            .into_iter()
            .find(|(notice, _)| previous.trim_start().starts_with(notice));
        // A replacement dispatch can already be complete or still queued, with
        // the worker looking idle in both cases. Do not act on its old report.
        if self.mailbox.current(&worker.tab_id).as_deref() != dispatch
            || self.mailbox.awaiting_receipt(&worker.tab_id)
            || (notice.is_some()
                && (worker.status != TabStatus::Ready
                    || worker.busy
                    || worker.setup_pending
                    || worker.recovering()
                    || waits(worker)))
        {
            return "This report concerns an earlier turn. Check the current assignment and status before acting.".into();
        }
        match notice {
            Some(kind) => self.auto_guidance(worker, kind),
            None => self.done_guidance(worker, opener),
        }
    }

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

    /// The saved messages of `tab`'s session `path`, read on the computer it runs on, and whether its saved file
    /// answered (a worker's isolated session found beside the catalog is not the file's answer).
    async fn saved_messages(&self, tab: &ControlTab, path: &str) -> (Vec<AgentMessage>, bool) {
        match self.host.stored_messages(&self.tab_row(tab, path)).await {
            Ok(messages) => (messages, true),
            Err(_) if tab.device.is_none() && tab.agent_worker => {
                let messages = crate::sessions::ipc::isolated_worker(path)
                    .await
                    .map(|(_, messages)| messages)
                    .unwrap_or_default();
                (messages, false)
            }
            Err(_) => (Vec::new(), false),
        }
    }

    /// Stock and mid-turn steers can be ordinary user rows even when the
    /// outbox confirmed delivery. Each receipt covers at most one row.
    /// Repeating a dispatch by hand must still protect the conversation.
    pub(super) fn worker_ending(
        &self,
        local: Option<&str>,
        mut messages: Vec<AgentMessage>,
    ) -> SavedEnding {
        use super::super::types::{Block, Content};

        if let (Some(session), Some(outbox)) = (local, &self.send_outbox) {
            let mut receipts = outbox.delivered_inputs(session);
            // Native checkpoints already account for their rows, including
            // a private batch of several asides. Never spend any of those
            // receipts on a separate, identical paste, in either order.
            for row in messages
                .iter()
                .filter(|m| m.role == "user" && m.attribution.as_deref() == Some("agent"))
            {
                if receipts.is_empty() {
                    break;
                }
                let text = super::super::text::content_text(row.content.as_ref());
                let body = crate::sidecar::routed_assignment(&text).unwrap_or(&text);
                receipts.remove(&crate::sha256_hex(body.as_bytes()));
                for part in body.split_inclusive("</momo-agent-message>") {
                    receipts.remove(&crate::sha256_hex(part.trim_start().as_bytes()));
                }
            }
            for row in &mut messages {
                if receipts.is_empty() {
                    break;
                }
                if row.role != "user"
                    || row.synthetic == Some(true)
                    || !matches!(row.attribution.as_deref(), None | Some("user"))
                {
                    continue;
                }
                let text = match row.content.as_ref() {
                    Some(Content::Text(text)) => text,
                    Some(Content::Blocks(blocks)) => {
                        let [Block::Text(text)] = blocks.as_slice() else {
                            continue;
                        };
                        text
                    }
                    None => continue,
                };
                let body = crate::sidecar::routed_assignment(text).unwrap_or(text);
                if receipts.remove(&crate::sha256_hex(body.as_bytes())) {
                    row.attribution = Some("agent".to_owned());
                }
            }
        }
        SavedEnding::of(&messages)
    }

    /// How `tab`'s saved transcript ends, as `transcript(tab, true)` reads it. A file of this computer whose size and
    /// modification time did not move since its last read is not read again.
    pub(super) async fn saved_ending(&self, tab: &ControlTab) -> SavedEnding {
        let Some(path) = tab
            .session_path
            .as_deref()
            .and_then(|path| stored_session_ref(tab, path))
        else {
            return SavedEnding::of(&[]);
        };
        let stamp = saved_stamp(tab.device.as_deref(), &path).await;
        if let Some(stamp) = stamp
            && let Some(known) = SAVED_ENDINGS.relock().get(&path, stamp)
        {
            return known;
        }
        let (messages, answered) = self.saved_messages(tab, &path).await;
        let ending = self.worker_ending(
            tab.session_path.as_deref().filter(|_| tab.device.is_none()),
            messages,
        );
        if answered
            && !self.owed(tab)
            && let Some(stamp) = stamp
        {
            SAVED_ENDINGS.relock().keep(path, stamp, ending.clone());
        }
        ending
    }

    /// Distinguish an empty journal from a failed read when numbering a send
    /// before the worker starts.
    pub(in crate::agentctl::service) async fn saved_transcript(
        &self,
        tab: &ControlTab,
    ) -> Option<Vec<AgentMessage>> {
        let path = stored_session_ref(tab, tab.session_path.as_deref()?)?;
        let (messages, answered) = self.saved_messages(tab, &path).await;
        (answered || !messages.is_empty()).then_some(messages)
    }

    /// `#transcript`: a child's newest messages: the saved file of one not started (on the computer it runs on),
    /// else its live omp.
    pub async fn transcript(&self, tab: &ControlTab, asleep: bool) -> Vec<AgentMessage> {
        if asleep {
            return self.saved_transcript(tab).await.unwrap_or_default();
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
    /// use). The opener keeps a closed-child record. Only a clean worktree whose
    /// branch is merged may be removed. Called on tab activity and on a timer by
    /// `AgentControlRuntime`; one pass per caller at a time.
    pub async fn auto_close(&self, caller_tab_id: &str) -> R<()> {
        self.sweep_children(caller_tab_id, None).await
    }

    /// Run the usual retirement checks immediately for this worker. A close failure
    /// must never turn a committed merge or item update into a failed operation.
    /// The session that opened the worker judges it, whichever chat or caller merged it or closed its item; a gone
    /// opener leaves it to `retire_orphaned` (#602).
    pub(super) async fn retire_worker(&self, caller: &ControlTab, child: &str) {
        let opener = self
            .host
            .state()
            .parent_of(child)
            .map_or_else(|| caller.tab_id.clone(), str::to_owned);
        if let Err(error) = self.sweep_children(&opener, Some(child)).await {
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
            // Its opener's tab is gone (closed, or not back since a relaunch): a worker it left whose item is over
            // has nobody else to retire it (#602).
            self.retire_orphaned(caller_tab_id, only).await;
            return Ok(());
        };
        if caller.session_path.as_deref().is_none_or(str::is_empty) {
            return Ok(());
        }
        {
            let mut mem = self.mem();
            if !mem.sweeping.insert(caller_tab_id.to_owned()) {
                return Ok(());
            }
            if only.is_none() {
                mem.finish_resweep.remove(caller_tab_id);
            }
        }
        let swept = self.auto_close_pass(&caller, &tabs, only).await;
        let again = {
            let mut mem = self.mem();
            mem.sweeping.remove(caller_tab_id);
            mem.finish_resweep.remove(caller_tab_id)
        };
        if again {
            self.resume_finish_reports(caller_tab_id.to_owned());
        }
        swept
    }

    // A quick negative answer can arrive before its original pass releases
    // sweeping. Coalesce those wakeups, then read fresh facts for every child.
    fn resume_finish_reports(&self, caller: String) {
        let ctl = self.clone();
        {
            let mut mem = ctl.mem();
            if !mem.finish_resweep.insert(caller.clone()) || mem.sweeping.contains(&caller) {
                return;
            }
        }
        tokio::spawn(async move {
            if let Err(e) = ctl.auto_close(&caller).await {
                eprintln!("[auto-close] finish report: {}", e.message());
            }
        });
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
        // A closed bot chat can return. Leave its workers to the sweep,
        // which verifies their saved reports before reclaiming anything.
        if opener.as_ref().is_some_and(|(path, device)| {
            device.is_empty() && self.bots().of_session(path).is_some()
        }) {
            return;
        }
        self.close_retired(
            children
                .into_iter()
                .map(|id| (id, fate_by::ORPHAN))
                .collect(),
            opener,
        )
        .await;
    }

    pub(super) async fn close_retired(
        &self,
        children: Vec<(String, &'static str)>,
        opener: Option<(String, String)>,
    ) {
        for (child, by) in children {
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
                || !(tab.auto_closable || tab.agent_worker)
            {
                continue;
            }
            let Some(mark) = self.mark_closing(&child) else {
                continue;
            };
            // The opener is gone: the child names its own window.
            let throwaway = self.mem().throwaway.contains(&child);
            let closed = self.close_resting_child(&child, &tab).await;
            drop(mark);
            if matches!(closed, Ok(TabClose::Closed)) {
                let fated =
                    self.fated(&tab, opener.as_ref().map(|(p, d)| (p.as_str(), d.as_str())));
                self.fates().closed_worker(fated, by, throwaway);
                // Closing the opener bypasses the ordinary retirement pass. Keep
                // its orphan's saved session, but reclaim a finished checkout.
                // A worker no opener names (a relaunch's) leaves its folder to the stored pass, which knows
                // whether Momo made it.
                let item_open = self.worker_item_finished(&tab) == Some(false);
                if !item_open
                    && tab.auto_closable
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
        let bot = caller.bot_chat_id.is_some()
            || (caller.device.is_none()
                && caller
                    .session_path
                    .as_deref()
                    .is_some_and(|path| self.bots().of_session(path).is_some()));
        let mut receipts = Receipts::new();
        let opener_idle = !caller.busy && !caller.resuming && !waits(caller);
        // opened_by reconciles the whole pool, including bot records for restored workers.
        // Do it once per pass, not once per tab on the desktop hub.
        let owned: HashSet<_> = self
            .opened_by(&self.host.state(), &caller.tab_id, tabs)
            .into_iter()
            .collect();
        for tab in tabs {
            if only.is_some_and(|id| id != tab.tab_id)
                || !owned.contains(&tab.tab_id)
                || self.mem().closing.contains(&tab.tab_id)
                || !self.still_opened_by(caller, tab)
            {
                continue;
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
            if !tab.auto_closable || tab.hidden || tab.viewing || tab.session_moved {
                continue;
            }
            let item_finished = self.worker_item_finished(tab);
            // A known parent can leave restored=false on a sleeping, turn-zero worker.
            // A shared checkout has no worktree. Require a binding or a fresh bot spawn.
            let link = if bot {
                self.worker_link(tab)
            } else {
                WorkerLink::Unknown
            };
            let spawned = tab.agent_worker && link.candidate();
            let before_first_turn = !tab.restored && tab.last_run.is_none();
            let receipt_only = before_first_turn && tab.recovered_live_worker();
            let sleeping = before_first_turn
                && (item_finished == Some(true) || spawned)
                && tab.agent_worker
                && tab.status == TabStatus::Asleep
                && tab.close_turn.as_ref().is_some_and(|turn| turn.turn == 0);
            let recovered;
            let tab = if (receipt_only || sleeping) && !self.mailbox.knows(&tab.tab_id) {
                recovered = ControlTab {
                    restored: true,
                    ..tab.clone()
                };
                &recovered
            } else {
                tab
            };
            let throwaway = self.mem().throwaway.contains(&tab.tab_id);
            let working_check = bot
                && item_finished == Some(false)
                && self.worker_item_released(tab, |work| throwaway || work.review) == Some(true);
            let mut cleanup = {
                let mem = self.mem();
                if working_check {
                    Some(Cleanup::WorkingItem { throwaway })
                } else if item_finished == Some(false) {
                    None
                } else if throwaway {
                    Some(Cleanup::Throwaway)
                } else if item_finished == Some(true) {
                    Some(Cleanup::ItemClosed)
                } else if tab.close_turn.is_some()
                    && mem.reviewed.get(&tab.tab_id) == Some(&tab.close_turn)
                {
                    Some(Cleanup::Merged)
                } else if spawned {
                    // Use the regular done mailbox even for a plain answer or terminal failure.
                    Some(Cleanup::Reported)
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
            if cleanup.is_some() {
                if tab.recovering() || tab.looked || !self.children_of(&tab.tab_id).is_empty() {
                    continue;
                }
                if tab.user_touched {
                    // This tab and checkout belong to the person. Only their idle build output can go.
                    self.reclaim_finished(tab);
                    continue;
                }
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
            if self.owed(tab) {
                self.mem().restored_reports.remove(&tab.tab_id);
                continue;
            }
            let (mut facts, answer, saved_done, receipt) = self
                .auto_close_facts(
                    Some(caller),
                    tab,
                    opener_idle,
                    cleanup.is_some(),
                    down,
                    &mut receipts,
                )
                .await;
            // An observation cannot authorize deletion, and automatic reporting
            // must not manufacture a receipt for a pre-origin hand or reopen.
            if item_finished.is_none()
                && (link == WorkerLink::Observed || (link == WorkerLink::Legacy && !saved_done))
            {
                continue;
            }
            // Closing the item is the opener's collection. A worker still running at `momo_item done` lost its
            // `collected` mark on that pass, and its idle edge then waited for a busy bot to rest (#602).
            if item_finished == Some(true) {
                facts.collected = true;
            }
            if (bot || matches!(cleanup, Some(Cleanup::Throwaway)))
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
            if tab.restored {
                let mut mem = self.mem();
                if let Some(receipt) = receipt.filter(|_| {
                    facts.idle && facts.settled && (saved_done || (!bot && item_finished.is_none()))
                }) {
                    if mem
                        .restored_reports
                        .insert(tab.tab_id.clone(), receipt)
                        .is_none()
                    {
                        super::super::sessions::queue::kick();
                    }
                } else {
                    mem.restored_reports.remove(&tab.tab_id);
                }
            }
            // A recovered live id is evidence for accounting only. Do not
            // re-report, collect or retire it on the strength of that id.
            if receipt_only {
                continue;
            }
            // A bot may close an item or merge while its worker is still
            // running. Neither operation is a delivery receipt for that turn.
            let restoring = tab.restored && tab.last_run.is_none();
            let collected = matches!(cleanup, Some(Cleanup::Merged | Cleanup::ItemClosed));
            let review =
                bot && facts.answered && super::super::messages::review_decision(&answer).is_some();
            if bot
                && (collected || restoring)
                && !spawned
                && !working_check
                && facts.ended != Ended::Failed
                && !saved_done
                && !self.mailbox.dispatch_finished(&tab.tab_id, &caller.tab_id)
                && !(facts.answered
                    && facts.ended == Ended::Ok
                    && (review || parse_worker_result(Some(&answer)).is_some()))
            {
                continue;
            }
            if (bot || !(collected || restoring)) && !saved_done {
                let reported = match self
                    .auto_done(
                        Some(caller),
                        tabs,
                        tab,
                        &facts,
                        &answer,
                        item_finished == Some(false) || review,
                    )
                    .await
                {
                    Ok(reported) => reported,
                    Err(error) => {
                        eprintln!(
                            "[auto-close] could not report {}: {}",
                            tab.tab_id,
                            error.message()
                        );
                        continue;
                    }
                };
                if reported && !collected && !restoring {
                    continue;
                }
            }
            let mail = self.mailbox.state(&tab.tab_id, &caller.tab_id);
            if mail.as_ref().is_some_and(|s| s.waiting) {
                continue;
            }
            let delivered = mail.as_ref().is_some_and(|s| {
                s.last.kind == MailKind::Done || (bot && s.last.kind == MailKind::Review)
            }) && self.mailbox.dispatch_finished(&tab.tab_id, &caller.tab_id);
            let finished = saved_done || delivered;
            if bot && !finished {
                continue;
            }
            // A delivered result counts as collection. An ordinary holder still
            // needs to accept follow-ups until its item closes, even after a merge.
            if cleanup.is_none()
                && facts.result == Verdict::Ok
                && facts.ended == Ended::Ok
                && facts.stored
                && finished
            {
                cleanup = Some(Cleanup::Reported);
                facts.throwaway = true;
            }
            if item_finished == Some(false) && !working_check {
                continue;
            }
            if finished && cleanup.is_some() {
                facts.collected = true;
            }
            // Without a branch the same rules decide every prerequisite for closing. An open
            // item, an uncollected answer or a person's tab needs no git on any sweep.
            if tab.worktree.is_some() {
                if matches!(auto_close_decision(&facts), AutoCloseDecision::Keep(_)) {
                    continue;
                }
                let stamp = Stamp::read(tab).await;
                if let Some(known) = stamp.as_ref().and_then(|stamp| KEPT.relock().get(stamp)) {
                    facts.branch = Some(known);
                    if matches!(auto_close_decision(&facts), AutoCloseDecision::Keep(_)) {
                        self.reclaim_finished(tab);
                        continue;
                    }
                }
                facts.branch = self.branch_landing(tab).await;
                if let Some(branch) = facts.branch
                    && branch.clean
                    && (!branch.landed || !branch.has_work)
                    && let Some(stamp) = stamp
                {
                    KEPT.relock().keep(stamp, branch);
                }
                if self.moved(tab) {
                    continue;
                }
            }
            match auto_close_decision(&facts) {
                AutoCloseDecision::Close {
                    remove_worktree, ..
                } => {
                    if self.still_opened_by(caller, tab) {
                        let by = if bot
                            && facts.ended == Ended::Ok
                            && facts.result != Verdict::Problem
                            && facts.answered
                            && (tab.worktree.is_none() || remove_worktree)
                        {
                            fate_by::WORKER_DONE
                        } else {
                            fate_by::AUTO_CLOSE
                        };
                        self.auto_close_tab(caller, tab, remove_worktree, cleanup, by)
                            .await?;
                    }
                }
                AutoCloseDecision::Keep(_) => self.reclaim_finished(tab),
            }
        }
        Ok(())
    }

    // The pass may have awaited another child while this one was reassigned.
    // Check just this binding, including the fallback for a bot restored before its opener.
    fn still_opened_by(&self, caller: &ControlTab, tab: &ControlTab) -> bool {
        let state = self.host.state();
        if state.parent_of(&tab.tab_id) == Some(caller.tab_id.as_str()) {
            return true;
        }
        if super::worker_opener::has_live_opener(&state, &tab.tab_id) {
            return false;
        }
        if self
            .mem()
            .opened
            .get(&caller.tab_id)
            .is_some_and(|ids| ids.contains(&tab.tab_id))
        {
            return true;
        }
        state
            .tabs
            .iter()
            .find(|now| now.tab_id == tab.tab_id && !now.session_moved)
            .and_then(|now| self.worker_opener(&state, now))
            .is_some_and(|owner| owner.tab.as_ref() == Some(&caller.tab_id))
    }

    /// Whether `tab`'s run is no longer the one main's state shows now: a turn started or ended, it woke or closed.
    fn moved(&self, tab: &ControlTab) -> bool {
        self.moved_from(tab, |now| now.auto_closable)
    }

    /// `moved` for a tab whose standing as a worker `standing` reads (an opener's child, or one no opener names).
    pub(super) fn moved_from(
        &self,
        tab: &ControlTab,
        standing: impl Fn(&ControlTab) -> bool,
    ) -> bool {
        self.turn_changed(tab, |now| !now.user_touched && standing(now))
    }

    /// The common turn check. Retirement always requires untouched tabs. A cache pass can start after past input.
    pub(super) fn turn_changed(
        &self,
        tab: &ControlTab,
        standing: impl Fn(&ControlTab) -> bool,
    ) -> bool {
        let state = self.host.state();
        !state.tabs.iter().any(|now| {
            now.tab_id == tab.tab_id
                // A CLI may have promoted its pending journal during the state probe.
                // Re-evaluate the new identity before closing and deleting anything.
                && now.session_path == tab.session_path
                && now.backend == tab.backend
                && now.device == tab.device
                && now.worktree == tab.worktree
                && standing(now)
                && !now.session_moved
                && !now.viewing
                && now.status == tab.status
                && now.busy == tab.busy
                && !now.setup_pending
                && now.cut_off.is_none()
                && !now.hidden
                && !now.recovering()
                && now.close_turn == tab.close_turn
                && now.last_run == tab.last_run
                && !waits(now)
        })
    }

    /// A restored worker can finish before any tab holds its room. Apply the same transcript,
    /// dispatch and turn checks as the normal sweep, without authorizing retirement or opening Home.
    pub(super) async fn report_group_orphans(&self) {
        let state = self.host.state();
        if !state.enabled {
            return;
        }
        let mut receipts = Receipts::new();
        for tab in &state.tabs {
            if !tab.agent_worker
                || tab.busy
                || tab.user_touched
                || tab.hidden
                || tab.session_moved
                || tab.viewing
                || tab.setup_pending
                || tab.cut_off.is_some()
                || tab.recovering()
                || waits(tab)
                || super::worker_opener::has_live_opener(&state, &tab.tab_id)
                || !matches!(tab.status, TabStatus::Ready | TabStatus::Asleep)
                || self.worker_group(tab).is_none()
                || self.owed(tab)
            {
                continue;
            }
            // A lost opener also clears the pool's restored bit. Without a current outcome,
            // only the saved ending can prove that a worker turn went unanswered.
            let mut worker = tab.clone();
            worker.restored = true;
            let (facts, answer, delivered, _) = self
                .auto_close_facts(None, &worker, false, false, false, &mut receipts)
                .await;
            if !delivered
                && let Err(error) = self
                    .auto_done(None, &state.tabs, &worker, &facts, &answer, true)
                    .await
            {
                eprintln!(
                    "[groups] could not report {}: {}",
                    tab.tab_id,
                    error.message()
                );
            }
        }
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
        caller: Option<&ControlTab>,
        tabs: &[ControlTab],
        tab: &ControlTab,
        facts: &AutoCloseFacts,
        answer: &str,
        report_answer: bool,
    ) -> R<bool> {
        if !facts.opened_by_agent
            || !facts.idle
            || !facts.settled
            || match caller {
                Some(parent) => {
                    self.host.state().parent_of(&tab.tab_id) != Some(parent.tab_id.as_str())
                }
                None => super::worker_opener::has_live_opener(&self.host.state(), &tab.tab_id),
            }
        {
            return Ok(false);
        }
        if let Some(caller) = caller
            && self.settle_wake(caller, tab).await?
        {
            return Ok(true);
        }
        // A restored worker can finish a live turn without an attribution
        // receipt. Only the wake may use the live transcript in that case.
        // Keep the stricter facts for retirement and always honor direct input.
        let live_turn = tab.restored && tab.last_run.is_some() && tab.status == TabStatus::Ready;
        if (!facts.throwaway && facts.ended != Ended::Ok)
            || tab.user_touched
            || (facts.user_touched && !live_turn)
        {
            return Ok(false);
        }
        if tab.restored && tab.last_run.is_none() && !self.mailbox.knows(&tab.tab_id) {
            let saved = self.saved_ending(tab).await;
            if saved.input().protected() || saved.ending.waiting || !saved.ending.replied {
                return Ok(false);
            }
            self.mailbox.seed(&tab.tab_id, saved.dispatch);
        }
        if tab.restored && tab.last_run.is_some() {
            let live = self.transcript(tab, false).await;
            let ending = transcript_ending(&live);
            if facts.user_touched && (live.is_empty() || ending.person_prompted) {
                return Ok(false);
            }
            if !self.mailbox.knows(&tab.tab_id) {
                let marks = self.journal_marks(tab, &live).await;
                self.mailbox.seed(&tab.tab_id, marks.dispatch);
            }
            if ending.delivered {
                return Ok(false);
            }
        }
        let dispatch = self.mailbox.current(&tab.tab_id);
        let orphan = caller.is_none().then(|| self.worker_group(tab)).flatten();
        let receiver = match (caller, &orphan) {
            (Some(parent), _) => parent.tab_id.clone(),
            (None, Some(group)) => group.report_receiver(),
            (None, None) => return Ok(false),
        };
        let moved = || {
            if caller.is_some() {
                self.moved(tab)
            } else {
                self.moved_from(tab, |now| {
                    now.agent_worker && now.auto_closable == tab.auto_closable
                }) || self.worker_group(tab) != orphan
            }
        };
        let state = self.mailbox.state(&tab.tab_id, &receiver);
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
            // The outbox accepted the report. Retry a failed delivery with its original id, kind and
            // attachments: an item's worker too, whose report stood unseen, its opener never woken and its worker slot
            // held for good (#626).
            if !self.mailbox.dispatch_finished(&tab.tab_id, &receiver) {
                self.mailbox
                    .post_during(state.last.clone(), state.busy_since)
                    .await
                    .map_err(Fail::other)?;
                if caller.is_some() {
                    self.arrive(&receiver);
                }
                return Ok(true);
            }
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
        if moved() {
            return Ok(false);
        }
        if self.continuations().pending(&tab.tab_id) {
            return Ok(true);
        }
        if let Some(caller) = caller
            && let Some(id) = dispatch.as_deref()
            && finish_check::ambiguous(tab, facts, answer)
            && self.start_finish(caller, tab, id, &dispatch_key, answer)
        {
            return Ok(true);
        }
        // An item needs the same dispatch receipt and worker event even without a Result line.
        // The bot still owns review and closure. This only records the end of the worker turn.
        let halted = self
            .continuations()
            .plans
            .get(&tab.tab_id)
            .and_then(|plans| plans.get(dispatch.as_deref()?))
            .and_then(|plan| plan.halted(turn));
        if facts.throwaway
            || verdict
            || report_answer
            || halted.is_some()
            || self.worker_group(tab).is_some()
        {
            let messages = self.transcript(tab, tab.status == TabStatus::Asleep).await;
            if moved() {
                return Ok(false);
            }
            let checks = turn_checks(&messages);
            let (kind, text) = if let Some(reason) = halted {
                ("blocked", format!("{reason}\n{answer}"))
            } else {
                ("done", answer.to_owned())
            };
            self.report(
                tab,
                tabs,
                ReportArgs {
                    kind: kind.to_owned(),
                    text: cut(&text, MESSAGE_MAX_CHARS),
                    checks,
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
        let Some(caller) = caller else {
            return Ok(false);
        };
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
        mail.finished = crate::agentctl::rules::pickup::says_finished(answer);
        mail.instruction = Some(self.auto_guidance(tab, SILENT));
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
        let text = format!("{}{SETTLED_BODY}", label(tab));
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
        // Momo's own word that the worker rests: it asks nothing, unless a merge was refused.
        mail.finished = !owed.refused;
        mail.instruction = Some(self.auto_guidance(tab, SETTLED));
        // Nothing is left to do for a closed item: its opener reads this with its next turn.
        let kind = if !owed.refused && self.work_closed(tab) {
            MailKind::Note
        } else {
            MailKind::Done
        };
        // Taken before the send: a second pass while it is on its way finds nothing owed.
        self.mem().settle_owed.remove(&tab.tab_id);
        self.host
            .mail(
                &caller.tab_id,
                &mail_text(&mail),
                &mail_details(&mail),
                delivery_for(kind),
            )
            .await?;
        self.host.review_changed(&caller.tab_id);
        self.arrive(&caller.tab_id);
        Ok(true)
    }

    pub(super) async fn branch_landing(&self, tab: &ControlTab) -> Option<BranchLanding> {
        let worktree = tab.worktree.as_ref()?;
        let Ok(landing) = self
            .host
            .landing(&worktree.reference(), tab.device.as_deref())
            .await
        else {
            return Some(BranchLanding {
                has_work: false,
                landed: false,
                clean: false,
            });
        };
        Some(BranchLanding {
            has_work: landing.has_work,
            landed: landing.landed,
            clean: landing.clean,
        })
    }

    // Retirement may find a receipt addressed to a previous opener. For the
    // worker budget, require delivery of this assignment to this exact chat.
    fn restored_delivery(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        saved: &SavedEnding,
        answer: &str,
        saved_done: bool,
        receipts: &Receipts,
    ) -> bool {
        use crate::agentctl::journal::items::worker_session_key;

        let (Some(worker), Some(opener)) =
            (tab.session_path.as_deref(), caller.session_path.as_deref())
        else {
            return false;
        };
        if saved.dispatch == 0
            || tab.device.is_some()
            || caller.device.is_some()
            || !tab.report_opener(caller)
            || self.host.state().parent_of(&tab.tab_id) != Some(caller.tab_id.as_str())
            || self.owed(tab)
        {
            return false;
        }
        let original = tab.opened_by_session.as_deref().unwrap_or(opener);
        if saved.ending.delivered {
            // A tool result alone does not identify the recipient after a handoff.
            if !saved_done {
                return false;
            }
            return self.bots().all().iter().any(|bot| {
                bot.workers.iter().any(|w| {
                    w.device.is_none()
                        && self.worker_opened_by_bot(bot, w)
                        && same_worker_session(tab, &w.session)
                        && w.opened_by_session.as_deref() == Some(original)
                })
            }) || self
                .send_outbox
                .as_ref()
                .is_some_and(|outbox| outbox.opened_worker(original, None, worker));
        }
        let dispatch = format!("d{}", saved.dispatch);
        let text = cut(answer, MESSAGE_MAX_CHARS);
        let report = |sender: &str, receiver: &str| {
            super::super::messages::report_id(&[sender, receiver, "done", &dispatch, &text])
        };
        // Regular chats have no bot or board record for retirement_delivery.
        // Their automatic done receipt still identifies the exact dispatch.
        let id = report(worker, original);
        let delivered = self.host.outbox().is_some_and(|outbox| {
            outbox.delivered_done_id(&id)
                || (original != opener && outbox.delivered_done_id(&report(worker, opener)))
        });
        if !saved_done {
            return delivered
                && saved.ending.last.as_deref() == Some(answer)
                && saved.ending.replied
                && !saved.ending.waiting
                && !saved.input().protected()
                && saved.ending.stop_reason.as_deref() == Some("stop");
        }
        delivered
            || receipts
                .get(&worker_session_key(None, opener))
                .is_some_and(|ids| ids.contains(&id))
            || self
                .items()
                .worker_reported(worker, |sender, receiver, id| {
                    same_worker_session(caller, receiver) && report(sender, receiver) == id
                })
    }

    /// `#autoCloseFacts`.
    async fn auto_close_facts(
        &self,
        caller: Option<&ControlTab>,
        tab: &ControlTab,
        opener_idle: bool,
        disposable: bool,
        down: bool,
        receipts: &mut Receipts,
    ) -> (AutoCloseFacts, String, bool, Option<RestoredReport>) {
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
            Some(if asleep || (tab.restored && tab.last_run.is_none()) {
                self.saved_ending(tab).await
            } else {
                self.worker_ending(
                    tab.session_path.as_deref().filter(|_| tab.device.is_none()),
                    self.transcript(tab, false).await,
                )
            })
        } else {
            None
        };
        // get_last_assistant_text skips empty and tool-only replies and can return a
        // previous turn's verdict. Prefer the ending of this turn when we can see it.
        let saw_assistant = transcript.as_ref().is_some_and(|read| read.assistant);
        let ending: Option<TranscriptEnding> = transcript.as_ref().map(|read| read.ending.clone());
        // Asleep tabs already supplied their entire history. A failed read is
        // not evidence that nobody typed into a restored session.
        let restored_touched = tab.restored
            && transcript.as_ref().is_none_or(|read| {
                read.input().protected() && (!read.empty || asleep || tab.last_run.is_none())
            });
        let saved_done = tab.restored
            && !self.mailbox.knows(&tab.tab_id)
            && match (
                tab.device.as_ref(),
                tab.session_path.as_deref(),
                transcript.as_ref(),
            ) {
                (None, Some(path), Some(saved)) => {
                    self.retirement_delivery(path, saved, receipts).await
                }
                (_, _, Some(saved)) => saved.ending.delivered,
                _ => false,
            };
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
                .or_else(|| {
                    transcript
                        .as_ref()
                        .and_then(|saved| saved.error_message.as_deref())
                })
                .or(stop_reason)
                .unwrap_or("worker exited");
            failed_answer(last, reason)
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
        let mailbox_done = caller
            .and_then(|caller| self.mailbox.state(&tab.tab_id, &caller.tab_id))
            .is_some_and(|s| {
                s.last.dispatch == dispatch
                    && matches!(s.last.kind, MailKind::Done | MailKind::Review)
            });
        let receipt = caller.and_then(|caller| {
            (tab.restored
                && !self.mailbox.knows(&tab.tab_id)
                && tab.last_run.is_none()
                && transcript.as_ref().is_some_and(|saved| {
                    self.restored_delivery(caller, tab, saved, &answer, saved_done, receipts)
                }))
            .then(|| RestoredReport {
                worker: tab.pin(),
                opener: caller.pin(),
                turn: tab.close_turn.clone(),
            })
        });
        let collected = opener_idle || self.mem().collected.contains(&tab.tab_id);
        (
            AutoCloseFacts {
                opened_by_agent: tab.auto_closable || (caller.is_none() && tab.agent_worker),
                stored: tab.session_path.is_some(),
                // A lane that took the messages its opener sent during the turn that ended starts its next turn with
                // them; between the two the pool shows the tab idle on the ended turn. That ending is no answer to them
                // (#626): judged then, it was told as the latest dispatch's (a "never replied" problem), and the real
                // answer of the turn that followed was never told.
                idle: !(tab.restored && ending.as_ref().is_some_and(|e| e.waiting))
                    && (asleep
                        || down
                        || state.is_some_and(|s| {
                            !s.is_streaming
                                && !s.is_compacting
                                && s.queued_message_count.unwrap_or_default() == 0.0
                                && s.agent_messages_pending != Some(true)
                        })),
                settled: asleep || state.and_then(|state| state.is_settled) != Some(false),
                answered: !trim(last.unwrap_or("")).is_empty(),
                ended: if failed { Ended::Failed } else { Ended::Ok },
                result: match parse_worker_result(last) {
                    _ if unreplied && !failed => Verdict::Problem,
                    Some(WorkerResult::Ok) => Verdict::Ok,
                    Some(WorkerResult::Problem { .. }) => Verdict::Problem,
                    None if mailbox_done
                        || saved_done
                        || ending.as_ref().is_some_and(|e| e.reported_done) =>
                    {
                        Verdict::Ok
                    }
                    None => Verdict::Missing,
                },
                branch: None,
                looked: tab.looked,
                user_touched: tab.user_touched || restored_touched,
                collected,
                throwaway: disposable,
            },
            answer,
            saved_done,
            receipt,
        )
    }

    pub(super) async fn close_resting_child(
        &self,
        caller_tab_id: &str,
        tab: &ControlTab,
    ) -> R<TabClose> {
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

    /// An unlinked review has no item to bring it to the stored pass.
    /// Use the tab's own checkout binding, never its borrowed working folder.
    pub(super) async fn retire_unlinked_orphan(&self, tab: &ControlTab, by: &str) {
        let still_orphan = || {
            self.unlinked_bot_worker(tab)
                && !self.owed(tab)
                && self.children_of(&tab.tab_id).is_empty()
        };
        if self
            .branch_landing(tab)
            .await
            .is_some_and(|branch| !branch.landed || !branch.clean)
            || !still_orphan()
            || self.moved_from(tab, |now| {
                !now.looked && now.agent_worker && now.auto_closable == tab.auto_closable
            })
        {
            return;
        }
        let Some(_mark) = self.mark_closing(&tab.tab_id) else {
            return;
        };
        if matches!(
            self.close_resting_child(&tab.tab_id, tab).await,
            Ok(TabClose::Closed)
        ) {
            self.fates().closed(self.fated(tab, None), by);
            if still_orphan() && tab.worktree.is_some() {
                self.remove_retired_worktree(tab).await;
            }
        }
    }

    /// `#autoCloseTab`.
    async fn auto_close_tab(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        remove_worktree: bool,
        cleanup: Option<Cleanup>,
        by: &str,
    ) -> R<()> {
        // A tab the close would keep (its paired page's unsaved Files edits): not worth reading the child.
        if matches!(
            tab_close_step(&close_facts(tab), false),
            TabCloseStep::Keep(_)
        ) {
            return Ok(());
        }
        let Some(_mark) = self.mark_closing(&tab.tab_id) else {
            return Ok(());
        };
        self.auto_close_tab_closing(caller, tab, remove_worktree, cleanup, by)
            .await
    }

    async fn remove_retired_worktree(&self, tab: &ControlTab) -> bool {
        let Some(tree) = &tab.worktree else {
            return false;
        };
        // A working item's throwaway/review close cannot release its paired receipt.
        let finished_item = if tab.device.is_some() && self.worker_item_finished(tab) == Some(true)
        {
            std::iter::once(&tab.tab_id)
                .chain(&tab.former_ids)
                .find(|id| crate::remote::devices::tab::is_item_tab(id))
                .map(String::as_str)
        } else {
            None
        };
        let trigger = self.removal_trigger(tab.session_path.as_deref());
        match self
            .host
            .remove_safe_worktree(
                &tree.reference(),
                tab.device.as_deref(),
                tab.session_path.as_deref(),
                finished_item,
                trigger,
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

    // Item state can change while reading costs, waiting for the window, or removing the checkout.
    fn can_retire(&self, tab: &ControlTab, cleanup: Option<Cleanup>) -> bool {
        match self.worker_item_released(tab, |work| {
            matches!(cleanup, Some(Cleanup::WorkingItem { throwaway }) if throwaway || work.review)
        }) {
            Some(false) => false,
            Some(true) => true,
            None => !matches!(cleanup, Some(Cleanup::ItemClosed | Cleanup::WorkingItem { .. })),
        }
    }

    async fn auto_close_tab_closing(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        remove_worktree: bool,
        cleanup: Option<Cleanup>,
        by: &str,
    ) -> R<()> {
        // A live page can miss a prompt typed before relaunch. Verify the full
        // history before closing, without blocking delivery of a live turn's
        // report on a catalog read. Asleep tabs supplied it in auto_close_facts.
        if tab.restored && tab.status != TabStatus::Asleep {
            let saved = self.saved_ending(tab).await;
            if saved.input().protected() || saved.ending.waiting {
                return Ok(());
            }
        }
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
        if self.moved(tab)
            || self
                .host
                .state()
                .tabs
                .iter()
                .any(|now| now.tab_id == tab.tab_id && now.looked)
            || !self.children_of(&tab.tab_id).is_empty()
        {
            return Ok(());
        }
        // Not closed (the window kept it, the person came to it meanwhile, or its paired page holds unsaved Files
        // edits in it): nothing else changes, and a later pass tries again.
        if !self.can_retire(tab, cleanup)
            || !self.still_opened_by(caller, tab)
            || self
                .mailbox
                .state(&tab.tab_id, &caller.tab_id)
                .is_some_and(|mail| {
                    mail.waiting || mail.last.dispatch != self.mailbox.current(&tab.tab_id)
                })
            || self.owed(tab)
        {
            return Ok(());
        }
        // Release discards the in-memory flag before returning.
        let throwaway = self.mem().throwaway.contains(&tab.tab_id);
        let outcome = self.close_resting_child(&caller.tab_id, tab).await?;
        if outcome != TabClose::Closed {
            return Ok(());
        }
        self.mem().throwaway.remove(&tab.tab_id);
        let removed = remove_worktree
            && self.can_retire(tab, cleanup)
            && self.remove_retired_worktree(tab).await;
        let path = tab.session_path.clone().unwrap_or_default();
        if path.is_empty() {
            return Ok(());
        }
        self.remember_worker_closed(tab, Some(caller), by, throwaway);
        if throwaway && tab.device.is_none() {
            self.archive_throwaways(Some(&path)).await;
        }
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

#[cfg(test)]
pub(super) mod tests {
    //! A saved transcript the passes read (an asleep child's, a restored one's, a resting worker's) is read from its
    //! file again only once the file changed (#786: every 10 s sweep read and parsed each one whole).

    use std::path::{Path, PathBuf};

    use serde_json::{Map, Value, json};

    use super::super::super::host::Caps;
    use super::super::super::tests::{Asked, play_main, port_for};
    use super::super::super::tuning::Tuning;
    use super::super::super::{AgentControl, Files};
    use crate::agentctl::journal::system_clock;

    #[tokio::test]
    async fn paired_checkout_release_requires_the_owners_finished_item() {
        use super::super::super::host::Services;
        use crate::agentctl::journal::items::ItemRecord;
        let profile = tempfile::tempdir().unwrap();
        let (port, lines) = port_for(json!({"enabled":true,"tabs":[]}));
        let asked = play_main(port.clone(), lines, |_, _| Ok(Value::Null));
        let control = AgentControl::new(
            port,
            Caps {
                services: Services::Desktop,
                ..Default::default()
            },
            &Files {
                items: Some(profile.path().join("items.json")),
                ..Default::default()
            },
            Tuning::default(),
            system_clock(),
        )
        .unwrap();
        let key = "a".repeat(32);
        let accepted = format!("item-{key}");
        let worker = serde_json::from_value(json!({
            "tabId":"restored", "formerIds":[accepted], "device":"host", "sessionPath":"worker",
            "status":"ready", "worktree":{"path":"/worker","branch":"momo/agent/work","baseCwd":"/repo"}
        })).unwrap();
        control
            .items()
            .add(ItemRecord {
                id: "job".into(),
                bot: "bot".into(),
                status: "working".into(),
                work: Some(
                    serde_json::from_value(json!({
                        "generation":1,"requestedBy":"home","device":"host","acceptedTab":accepted,
                        "session":"worker","effectKey":key
                    }))
                    .unwrap(),
                ),
                ..Default::default()
            })
            .unwrap();
        for status in ["working", "waiting", "needs_you", "canceled", "done"] {
            control
                .items()
                .change("job", |row| row.status = status.into())
                .unwrap();
            control.remove_retired_worktree(&worker).await;
            let log = asked.lock().unwrap();
            let (_, args) = log
                .iter()
                .rev()
                .find(|(op, _)| op == "removeSafeWorktree")
                .unwrap();
            assert_eq!(
                args["finishedItemTab"],
                json!((status == "done").then_some(&accepted)),
                "{status}"
            );
        }
        control.host.port().close();
    }

    /// A saved session file under a fresh folder of its own.
    pub(in crate::agentctl::service::work) fn saved_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("momo-saved-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("kid.jsonl");
        std::fs::write(&file, "{\"type\":\"session\"}\n").unwrap();
        file
    }

    /// An entry appended, as omp writes one.
    pub(in crate::agentctl::service::work) fn append(file: &Path) {
        use std::io::Write;
        let mut journal = std::fs::OpenOptions::new().append(true).open(file).unwrap();
        journal.write_all(b"{\"type\":\"message\"}\n").unwrap();
    }

    /// A control over a fake main that answers `storedMessages` with `messages`; with every ask it got.
    pub(in crate::agentctl::service::work) fn saved_rig(
        tabs: Vec<Value>,
        messages: Value,
    ) -> (AgentControl, Asked) {
        let windows: Map<String, Value> = tabs
            .iter()
            .map(|tab| (tab["tabId"].as_str().unwrap().to_owned(), json!("w")))
            .collect();
        let state = json!({ "enabled": true, "tabs": tabs, "windowOf": windows,
                            "parents": { "kid": { "callerTabId": "boss" } } });
        let (port, lines) = port_for(state);
        let asked = play_main(port.clone(), lines, move |method, _| match method {
            "storedMessages" => Ok(messages.clone()),
            "command" => Ok(json!({ "type": "response", "success": true, "data": {} })),
            other => Err(format!("no {other}")),
        });
        let control = AgentControl::new(
            port,
            Caps::default(),
            &Files::default(),
            Tuning::default(),
            system_clock(),
        )
        .unwrap();
        (control, asked)
    }

    pub(in crate::agentctl::service::work) fn saved_reads(asked: &Asked) -> usize {
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, _)| method == "storedMessages")
            .count()
    }

    pub(in crate::agentctl::service::work) fn boss() -> Value {
        json!({ "tabId": "boss", "title": "boss", "cwd": "/w", "status": "ready", "busy": false, "asks": [],
                "hidden": false, "sessionPath": "/s/boss.jsonl" })
    }

    #[tokio::test]
    async fn an_asleep_child_s_saved_file_is_read_again_only_once_it_changed() {
        let file = saved_file("asleep");
        let kid = json!({ "tabId": "kid", "title": "kid", "cwd": "/w", "status": "asleep", "busy": false,
                          "asks": [], "hidden": false, "sessionPath": file.to_string_lossy(),
                          "autoClosable": true, "restored": true,
                          "worktree": {"path":"/w","name":"test","branch":"test","baseCwd":"/base"} });
        // The person typed into it: it stays open, pass after pass.
        let typed = json!([
            { "role": "user", "content": "look at the logs" },
            { "role": "assistant", "content": "Looked.", "stopReason": "stop" }
        ]);
        let (control, asked) = saved_rig(vec![boss(), kid], typed);
        control.auto_close("boss").await.unwrap();
        assert_eq!(saved_reads(&asked), 1);
        control.auto_close("boss").await.unwrap();
        control.auto_close("boss").await.unwrap();
        assert_eq!(saved_reads(&asked), 1, "the same file is not read again");

        assert!(
            !asked
                .lock()
                .unwrap()
                .iter()
                .any(|(method, _)| method == "landing"),
            "a person’s prompt already rules out retirement"
        );
        append(&file);
        control.auto_close("boss").await.unwrap();
        assert_eq!(saved_reads(&asked), 2, "a written file is read again");
        control.auto_close("boss").await.unwrap();
        assert_eq!(saved_reads(&asked), 2);
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }
}
