//! The module-level functions of `service.ts` and `branches.ts` (`mergeProblem`, `boundDiff`): every text an agent
//! reads, the ids and names a session is told by, and the rules over transcripts. Pure; each is replayed against
//! tables captured from the TypeScript (`captured.json`, `tests.rs`). Cuts count UTF-16 units as JavaScript did (`js`).

use std::{borrow::Cow, collections::HashSet};

use serde_json::Value;

use super::fail::{Fail, R, fail};
use super::js::{cut, len16, number, one_line, tail16, trim, trim_end};
use super::types::{
    AgentMessage, Block, CommandDetails, Content, ControlAsk, ControlTab, MergePrediction,
    MessagesPage, OpenElsewhere, ScheduleRow, ScheduleRun, StoredSession, StoredWork, TabStatus,
    Tool, UiRequest, WorktreeSetupReport,
};
use super::wrap::{
    AGENT_CARD_PREFIX, AGENT_SCHEDULE_PREFIX, agent_task_title, dispatch_mark, parse_agent_message,
    request_mark, wrap_agent_message,
};
use crate::agentctl::journal::call_journal::{CallIntent, ScheduleIntent};
use crate::agentctl::journal::pending_cleanups::{CleanupAction, PendingCleanup};
use crate::agentctl::rules::mail::MailKind;

pub const SUMMARY_CHARS: usize = 200;
pub const SESSION_PREFIX_MIN: usize = 4;
pub const TITLE_PREFIX_MIN: usize = 3;
pub const TOOL_RESULT_CHARS: usize = 300;
pub const MESSAGE_CHARS: usize = 1_500;
pub const LIST_DEFAULT_ROWS: usize = 30;
/// `READ_MAX_CHARS` of `tools.ts`: a read returns at most this many characters per page.
pub const READ_MAX_CHARS: usize = 16_000;
const CHECK_TAIL_CHARS: usize = 1_200;
/// Stock's label for the custom-answer row of a choice card.
pub const OTHER_OPTION: &str = "Other (type your own)";

pub const HISTORY_ONLY: &str =
    "This session is read-only. Use momo_session_read to read its history.";

/// The owner labels native Homes with home_chat_title. Only a marked Home gets
/// a bot address. A matching title on an ordinary journal conveys no authority.
pub fn stored_action(
    row: &StoredSession,
    tab: Option<&str>,
    caller: &str,
    own_closed: bool,
) -> String {
    if tab == Some(caller) {
        return "this session".into();
    }
    if row.native_home() {
        let name = row
            .title
            .strip_suffix(&super::work::home_chat_title(""))
            .filter(|name| !name.is_empty())
            .unwrap_or("<name>");
        let device = row.device.as_deref().map_or_else(String::new, |id| {
            format!("@{}", row.device_name.as_deref().unwrap_or(id))
        });
        return format!("momo_session_send to bot:{name}{device}");
    }
    if tab.is_some() || row.elsewhere.is_some() {
        return "momo_session_read or momo_session_send by saved id".into();
    }
    if row.history_only {
        return "read-only history via momo_session_read".into();
    }
    if own_closed {
        return "momo_session_read or continue with momo_session_send by saved id".into();
    }
    r#"momo_session_read or momo_session_open {"reopen":"<saved id>"} without item"#.into()
}

/// Where a session open in no tab of this app is open: on `computer`, in a tab it runs for `holder` or its own.
pub fn open_in_text(computer: &str, holder: Option<&str>) -> String {
    match holder.filter(|holder| !holder.is_empty()) {
        Some(holder) => format!("open in a tab {computer} runs for {holder}"),
        None => format!("open in a tab on {computer}"),
    }
}

/// Where a saved session no tab of this app holds is open and what it does there; "" when nowhere. `step` is its
/// running tool call.
pub fn open_elsewhere_text(row: &StoredSession, step: Option<&str>) -> String {
    let Some(open) = &row.elsewhere else {
        return String::new();
    };
    let computer = match &row.device {
        Some(device) => row.device_name.as_deref().unwrap_or(device),
        None => "this computer",
    };
    let where_ = open_in_text(computer, open.holder.as_deref());
    let Some(work) = open.work else {
        return where_;
    };
    let work = match work {
        StoredWork::Turn => match step.filter(|step| !step.is_empty()) {
            Some(step) => format!("running, {step}"),
            None => "running".to_owned(),
        },
        StoredWork::Background => "running (background work still going)".to_owned(),
        StoredWork::Waiting => "waiting for the user's answer there".to_owned(),
        StoredWork::Idle => "idle".to_owned(),
    };
    format!("{where_}: {work}")
}

/// The task text with the dispatch id its report names (a report for an older dispatch is ignored).
pub fn with_dispatch(message: &str, dispatch: Option<&str>, request_id: Option<&str>) -> String {
    let mut marks = Vec::new();
    if let Some(dispatch) = dispatch.filter(|dispatch| !dispatch.is_empty()) {
        marks.push(format!(
            "{} report with momo_report, dispatch \"{dispatch}\"]",
            dispatch_mark(dispatch)
        ));
    }
    if let Some(id) = request_id.filter(|id| !id.is_empty()) {
        marks.push(request_mark(id));
    }
    if marks.is_empty() {
        message.to_owned()
    } else {
        format!("{message}\n\n{}", marks.join("\n"))
    }
}

/// The dispatch number and request ids a session's journal holds (the markers its opener's messages carried).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct JournalMarks {
    pub dispatch: u64,
    pub requests: HashSet<String>,
}

/// `journalMarks`: `/\[momo dispatch d(\d+):/g` and `/\[momo request ([^\]]+)\]/g` over the user messages.
pub fn journal_marks(messages: &[AgentMessage]) -> JournalMarks {
    const DISPATCH: &str = "[momo dispatch d";
    const REQUEST: &str = "[momo request ";
    let mut marks = JournalMarks::default();
    for message in messages {
        if message.role != "user" {
            continue;
        }
        let text = content_text(message.content.as_ref());
        let mut from = 0;
        while let Some(at) = text[from..].find(DISPATCH) {
            let start = from + at + DISPATCH.len();
            let digits = text[start..].bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 && text[start + digits..].starts_with(':') {
                let number = text[start..start + digits].parse().unwrap_or(u64::MAX);
                marks.dispatch = marks.dispatch.max(number);
                from = start + digits + 1;
            } else {
                from += at + 1;
            }
        }
        let mut from = 0;
        while let Some(at) = text[from..].find(REQUEST) {
            let start = from + at + REQUEST.len();
            match text[start..].find(']') {
                Some(end) if end > 0 => {
                    marks.requests.insert(text[start..start + end].to_owned());
                    from = start + end + 1;
                }
                _ => from += at + 1,
            }
        }
    }
    marks
}

pub(crate) const NEEDS_ACCOUNT: &str =
    "[needs_account] Connect an account for this model in Settings.";
pub(super) const SIGN_IN: &str = "[needs_auth] Sign in to this account again in Settings.";

/// Older peers can return an adapter error with the private owner instead of a code.
pub(super) fn account_error(text: &str) -> bool {
    text.contains("[needs_account]")
        || text.contains("[needs_auth]")
        || text.contains("account `")
            && (text.contains("verification failed")
                || text.contains("is not registered")
                || text.contains("is disabled"))
}

/// Preserve the diagnostic a person can act on without quoting private account or launcher names.
pub fn start_failure(tab: &ControlTab) -> String {
    let what = if tab.status == TabStatus::Exited {
        "The session ended before it was ready"
    } else {
        "The session could not start"
    };
    let Some(reason) = tab
        .failure
        .as_deref()
        .map(trim)
        .filter(|reason| !reason.is_empty())
    else {
        return format!("{what}. Open the conversation on its computer to check its status.");
    };
    if reason.contains("[needs_auth]") {
        return SIGN_IN.into();
    }
    if account_error(reason) || reason.contains("acc_") {
        return NEEDS_ACCOUNT.into();
    }
    let reason = crate::agent::service::redact_secrets(reason);
    let mut message = String::new();
    for part in reason.split_inclusive(|c: char| !c.is_ascii_alphanumeric()) {
        let word = part.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
        if word.eq_ignore_ascii_case("omp") {
            message.push_str("agent");
            message.push_str(&part[word.len()..]);
        } else {
            message.push_str(part);
        }
    }
    format!("{what} ({}).", one_line(&message, 600))
}

/// `<script> failed (exit 3)` or `<script> failed (timed out after 120s)`, for a hook's failure text.
pub fn hook_failure(hook: &WorktreeSetupReport) -> String {
    let how = if hook.timed_out {
        format!(
            "timed out after {}s",
            number((hook.duration_ms / 1000.0).round())
        )
    } else {
        format!(
            "exit {}",
            hook.exit_code.map_or_else(|| "null".to_owned(), number)
        )
    };
    format!("{} failed ({how})", hook.script)
}

/// How long a turn has run, for a session's state line (`running, <step>, for 12 min`).
pub fn elapsed_text(ms: f64) -> String {
    let x = ms / 1000.0;
    let floor = x.floor();
    let rounded = if x - floor >= 0.5 { floor + 1.0 } else { floor };
    let seconds = rounded.max(0.0) as u64;
    if seconds < 60 {
        return format!("{seconds} s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes} min");
    }
    let rest = minutes % 60;
    if rest == 0 {
        format!("{} h", minutes / 60)
    } else {
        format!("{} h {rest} min", minutes / 60)
    }
}

/// The id a session path carries: stock names a session file `<time>_<session id>.jsonl`.
pub fn saved_id_of_path(path: Option<&str>) -> Option<String> {
    saved_id(path?).map(str::to_owned)
}

pub(super) fn saved_id(path: &str) -> Option<&str> {
    let stem = path.strip_suffix(".jsonl")?;
    let at = stem.rfind(['_', '/', '\\'])?;
    (stem.as_bytes()[at] == b'_' && at + 1 < stem.len()).then(|| &stem[at + 1..])
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’')
}

/// A name as an agent typed it, without the quotes it may have wrapped around the id.
pub fn unquoted(session: &str) -> String {
    trim(
        session
            .trim_start_matches(is_quote)
            .trim_end_matches(is_quote),
    )
    .to_owned()
}

/// Every id that names an open session: its tab id, the ids it had before relaunches and its saved id.
pub fn ids_of(tab: &ControlTab) -> Vec<String> {
    let mut ids = vec![tab.tab_id.clone()];
    ids.extend(tab.former_ids.iter().cloned());
    ids.extend(saved_id_of_path(tab.session_path.as_deref()));
    ids
}

/// `todos 2/5 done (now: ...)`, or None when the session has no todos.
pub fn todo_progress(phases: &[super::types::TodoPhase]) -> Option<String> {
    let tasks: Vec<_> = phases.iter().flat_map(|phase| &phase.tasks).collect();
    if tasks.is_empty() {
        return None;
    }
    let done = tasks
        .iter()
        .filter(|task| task.status == "completed" || task.status == "abandoned")
        .count();
    let current = tasks.iter().find(|task| task.status == "in_progress");
    Some(format!(
        "todos {done}/{} done{}",
        tasks.len(),
        current.map_or_else(String::new, |task| format!(
            " (now: {})",
            one_line(&task.content, 80)
        ))
    ))
}

/// The session waits on someone: an open ask or approval.
pub fn waits(tab: &ControlTab) -> bool {
    !tab.asks.is_empty()
}

/// A saved session's name: its title, else the task an agent opened it for, else its first message.
pub fn stored_title(row: &StoredSession) -> String {
    if !row.title.is_empty() {
        return row.title.clone();
    }
    if let Some(task) = agent_task_title(&row.first_message).filter(|task| !task.is_empty()) {
        return task;
    }
    if !row.first_message.is_empty() {
        return row.first_message.clone();
    }
    "(untitled)".to_owned()
}

/// A calendar date as UTC midnight. Round-trip to reject normalized dates like February 31.
pub(super) fn utc_date(value: &str) -> Option<f64> {
    if value.len() != 10 {
        return None;
    }
    let ms = crate::clock::parse_iso(value)?;
    crate::clock::iso(ms as u64)
        .starts_with(value)
        .then_some(ms)
}

/// Calls whose effect a second run would repeat: recorded. Reads are not.
pub fn mutates(tool: Tool, args: &Value) -> bool {
    let action = args.get("action").and_then(Value::as_str);
    match tool {
        Tool::Open
        | Tool::Send
        | Tool::Answer
        | Tool::Stop
        | Tool::Merge
        | Tool::App
        | Tool::HomePropose
        | Tool::GenerateImage
        | Tool::GenerateSound => true,
        Tool::Schedule => action != Some("list"),
        Tool::Bot => !matches!(
            action,
            Some("list" | "offer" | "connectors" | "offer_connector")
        ),
        Tool::Ptc => super::ptc::validate::writes(args),
        Tool::Item => !matches!(action, Some("list" | "show" | "claim")),
        Tool::Memory => action != Some("read"),
        Tool::Skill => !matches!(action, Some("list" | "view" | "match" | "catalog" | "scan")),
        Tool::Room => matches!(action, Some("post" | "create" | "invite" | "apply")),
        _ => false,
    }
}

/// What a recorded call sets out to do, so its effect can be found after a relaunch.
pub fn call_intent(tool: Tool, args: &Value, caller: &ControlTab) -> Option<CallIntent> {
    let fields = args.as_object()?;
    if tool == Tool::Open {
        let items: Vec<&Value> = match fields.get("sessions") {
            Some(Value::Array(sessions)) => sessions.iter().collect(),
            _ => vec![args],
        };
        let open = items
            .into_iter()
            .filter_map(|item| {
                let item = item.as_object()?;
                let message = item
                    .get("message")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty())?;
                // `!reopen`: a reopen is no new session.
                let reopen = item.get("reopen");
                let reopens = match reopen {
                    None | Some(Value::Null) | Some(Value::Bool(false)) => false,
                    Some(Value::String(text)) => !text.is_empty(),
                    Some(Value::Number(number)) => number.as_f64() != Some(0.0),
                    Some(_) => true,
                };
                (!reopens).then(|| {
                    // One entry per new session; "" when the brief names no task.
                    agent_task_title(&wrap_agent_message(message, &caller.title, None))
                        .unwrap_or_default()
                })
            })
            .collect();
        return Some(CallIntent {
            open: Some(open),
            ..CallIntent::default()
        });
    }
    if tool == Tool::Schedule && fields.get("action").and_then(Value::as_str) == Some("create") {
        let name = fields.get("name").and_then(Value::as_str).unwrap_or("");
        return Some(CallIntent {
            schedule: Some(ScheduleIntent {
                name: format!("{AGENT_SCHEDULE_PREFIX}{name}"),
                device: fields
                    .get("device")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }),
            ..CallIntent::default()
        });
    }
    None
}

/// The last path segment of a folder (`cwd.split(/[\\/]/).filter(Boolean).pop() ?? cwd`).
fn folder_name(cwd: &str) -> &str {
    cwd.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(cwd)
}

/// How a line names a session: its title, or `(untitled, in <folder>)`.
pub fn label(tab: &ControlTab) -> String {
    if tab.hidden {
        return format!("{} (hidden from agents)", tab.tab_id);
    }
    if tab.title.is_empty() {
        format!("(untitled, in {})", folder_name(&tab.cwd))
    } else {
        format!("\"{}\"", one_line(&tab.title, 80))
    }
}

/// A session as a line names the one it is: its title, then its saved id and the computer it runs on.
pub fn named(tab: &ControlTab) -> String {
    let saved = if tab.hidden {
        None
    } else {
        saved_id_of_path(tab.session_path.as_deref())
    };
    let mut facts = Vec::new();
    if let Some(saved) = saved {
        facts.push(format!("saved id {saved}"));
    }
    if let Some(name) = tab.device_name.as_deref().filter(|name| !name.is_empty()) {
        facts.push(format!("on {name}"));
    }
    if facts.is_empty() {
        label(tab)
    } else {
        format!("{} ({})", label(tab), facts.join(", "))
    }
}

/// How a fate names a close or delete the caller made with `momo_session_stop`.
pub fn by_caller(caller: &ControlTab) -> String {
    let who = if caller.title.is_empty() {
        "an agent's session".to_owned()
    } else {
        format!("the session \"{}\"", one_line(&caller.title, 60))
    };
    format!("{who} (momo_session_stop)")
}

/// Who a refused cleanup is kept for: the caller's session file and computer, else its tab id.
pub fn cleanup_caller(caller: &ControlTab) -> String {
    match &caller.session_path {
        Some(path) => format!("{}\n{path}", caller.device.as_deref().unwrap_or("")),
        None => caller.tab_id.clone(),
    }
}

/// What `close` and `delete` ask of a stop.
#[derive(Clone, Copy, Debug, Default)]
pub struct StopFlags {
    pub close: bool,
    pub delete: bool,
}

/// A stop, close or delete of `target` as `caller` asked for it, at `at` (epoch ms).
pub fn cleanup_of(
    caller: &ControlTab,
    target: &ControlTab,
    flags: StopFlags,
    at: f64,
) -> PendingCleanup {
    PendingCleanup {
        caller: cleanup_caller(caller),
        path: target.session_path.clone(),
        device: target.device.clone(),
        tab_id: target.tab_id.clone(),
        title: if target.hidden {
            String::new()
        } else if !target.title.is_empty() {
            target.title.clone()
        } else {
            target.task.clone().unwrap_or_default()
        },
        action: if flags.delete {
            CleanupAction::Delete
        } else if flags.close {
            CleanupAction::Close
        } else {
            CleanupAction::Stop
        },
        at,
    }
}

/// Why a session is not stopped, closed or deleted in this turn (`needsPersonTurn`).
pub fn in_use_refusal(tab: &ControlTab, flags: StopFlags) -> String {
    let outcome = if flags.delete {
        "it was not deleted"
    } else if flags.close {
        "it stays open"
    } else {
        "it keeps running"
    };
    let why = if tab.user_touched {
        "the user typed into it"
    } else {
        "it is in the user's view and you did not open it"
    };
    format!(
        "{}: {why}, and your current turn was not started by the user's own message (another agent's message, a report or a schedule started it): {outcome}. Only a turn the user's own message starts may stop, close or delete it; ask the user.",
        label(tab)
    )
}

/// A folder as two spellings of it compare: either slash, no trailing one, and a Windows drive path in any case.
pub fn folder_key(folder: &str) -> String {
    let plain = trim(folder).replace('\\', "/");
    let plain = plain.trim_end_matches('/');
    let bytes = plain.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/' {
        plain.to_lowercase()
    } else {
        plain.to_owned()
    }
}

/// "next 2026-…" ("next —" while every schedule is paused), "off", "done" (a once that ran), "waits for its event".
pub fn schedule_state(row: &ScheduleRow) -> String {
    use super::types::ScheduleFrequency as Frequency;
    if !row.enabled {
        let once_ran = matches!(row.frequency, Frequency::Once { .. })
            && row
                .last_status
                .as_deref()
                .is_some_and(|status| !status.is_empty());
        return if once_ran { "done" } else { "off" }.to_owned();
    }
    if matches!(row.frequency, Frequency::Event { .. }) {
        return "waits for its event".to_owned();
    }
    format!("next {}", row.next_run.as_deref().unwrap_or("—"))
}

/// How to call a webhook trigger: the path and the key it answers to.
pub fn webhook_line(row: &ScheduleRow) -> String {
    use super::types::{ScheduleEvent, ScheduleFrequency as Frequency};
    let Frequency::Event { event, .. } = &row.frequency else {
        return String::new();
    };
    let ScheduleEvent::Webhook { key, signed_by, .. } = &**event else {
        return String::new();
    };
    // A signed hook takes its sender's signature only: the key alone starts nothing.
    let credential = match signed_by {
        Some(sender) => {
            format!("calls signed with its {sender} secret (set in Settings › Schedules)")
        }
        None => format!("the header \"Authorization: Bearer {key}\""),
    };
    format!(
        " Webhook: POST /hooks/{} on that computer's Momo web server (on while Mobile web is on: http://127.0.0.1:<its port> there, or its Mobile web link from the tailnet) with {credential}; the request body is passed to the run.",
        row.id
    )
}

/// `momo_schedule {"action":"runs"}`: the kept runs, newest first, with what fired them and why one failed.
pub fn schedule_runs_text(row: &ScheduleRow, runs: &[ScheduleRun]) -> String {
    if runs.is_empty() {
        return format!("“{}” has not run yet; {}.", row.name, schedule_state(row));
    }
    let mut lines = vec![format!(
        "Runs of “{}” ({}, newest first; {}):",
        row.name,
        runs.len(),
        schedule_state(row)
    )];
    for run in runs {
        let trigger = match run.trigger.as_str() {
            "manual" => "test",
            "event" => "event",
            _ => "timer",
        };
        let detail = run
            .detail
            .as_deref()
            .filter(|detail| !detail.is_empty())
            .map_or_else(String::new, |detail| {
                format!(" — fired by: {}", one_line(detail, 300))
            });
        let error = run
            .error
            .as_deref()
            .filter(|error| !error.is_empty())
            .map_or_else(String::new, |error| {
                format!(
                    " — {}: {}",
                    if run.status == "skipped" {
                        "why"
                    } else {
                        "reason"
                    },
                    one_line(error, 300)
                )
            });
        let ended = run
            .ended_at
            .as_deref()
            .filter(|ended| !ended.is_empty())
            .map_or_else(String::new, |ended| format!(" ended {ended}"));
        lines.push(format!(
            "- {} {} ({trigger}){ended}{error}{detail}",
            run.started_at, run.status
        ));
    }
    lines.join("\n")
}

/// `contentText`: a message's text blocks, one per line.
pub fn content_text(content: Option<&Content>) -> String {
    match content {
        None => String::new(),
        Some(Content::Text(text)) => text.clone(),
        Some(Content::Blocks(blocks)) => blocks
            .iter()
            .filter_map(|block| match block {
                Block::Text(text) if !text.is_empty() => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// One transcript message as a line for another agent; None for the rows an agent has no use for.
pub fn render_message(message: &AgentMessage) -> Option<String> {
    match message.role.as_str() {
        "user" => {
            let text = content_text(message.content.as_ref());
            let text = trim(&text);
            if text.is_empty() {
                return None;
            }
            let wrapped = parse_agent_message(text);
            // The saved id names the sender for an answer; titles repeat, and a message before it carried none.
            let head = if let Some(wrapped) = &wrapped {
                let mut parts = Vec::new();
                if !wrapped.from.is_empty() {
                    parts.push(one_line(&wrapped.from, 60));
                }
                if let Some(session) = &wrapped.session {
                    parts.push(format!("saved id {session}"));
                }
                let source = if let Some(route) = &wrapped.route {
                    parts.push(format!("bot id {}", route.bot));
                    if let Some(dispatch) = &route.dispatch {
                        parts.push(format!("dispatch {dispatch}"));
                    }
                    "host-routed bot message"
                } else {
                    "sent by an agent"
                };
                if parts.is_empty() {
                    format!("[user, {source}]")
                } else {
                    format!("[user, {source} ({})]", parts.join(", "))
                }
            } else {
                match message.attribution.as_deref() {
                    Some("continuation") => "[user, Momo continuation]",
                    Some("agent") => "[user, sent by an agent]",
                    _ => "[user]",
                }
                .to_owned()
            };
            let body = wrapped
                .as_ref()
                .map_or(text, |wrapped| wrapped.body.as_str());
            Some(format!("{head} {}", cut(body, MESSAGE_CHARS)))
        }
        "assistant" => {
            let mut parts = Vec::new();
            let text = content_text(message.content.as_ref());
            let text = trim(&text);
            if !text.is_empty() {
                parts.push(format!("[assistant] {}", cut(text, MESSAGE_CHARS)));
            }
            if let Some(Content::Blocks(blocks)) = &message.content {
                for block in blocks {
                    if let Block::ToolCall { name, intent, .. } = block {
                        let intent = intent
                            .as_deref()
                            .filter(|intent| !intent.is_empty())
                            .map_or_else(String::new, |intent| {
                                format!(": {}", one_line(intent, 120))
                            });
                        parts.push(format!("[tool call] {name}{intent}"));
                    }
                }
            }
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        "toolResult" => {
            let text = one_line(&content_text(message.content.as_ref()), TOOL_RESULT_CHARS);
            let line = format!(
                "[tool result{}] {} {text}",
                if message.is_error { " (error)" } else { "" },
                message.tool_name.as_deref().unwrap_or("")
            );
            Some(trim_end(&line).to_owned())
        }
        "bashExecution" => Some(format!(
            "[bash] {} → exit {}",
            one_line(message.command.as_deref().unwrap_or(""), 160),
            message
                .exit_code
                .as_ref()
                .map_or_else(|| "?".to_owned(), ToString::to_string)
        )),
        _ => None,
    }
}

/// A check a session ran: the command, whether it passed, and the end of its output.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct CheckRun {
    pub command: String,
    pub passed: bool,
    /// The last `CHECK_TAIL_CHARS` of its output (where runners print their summary and first failures).
    pub tail: String,
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The only non-check step allowed before a suite is entry into one
/// literal, workspace-relative directory. Preserve it in the citation.
pub(super) fn check_directory(command: &str) -> Option<(&str, &str)> {
    if command.contains(['\n', '\r']) {
        return None;
    }
    let (step, suite) = command.split_once("&&")?;
    let dir = step.trim().strip_prefix("cd ")?.trim();
    (!dir.is_empty()
        && !dir.starts_with(['-', '/'])
        && dir
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"./_-".contains(&b))
        && !dir.split('/').any(|part| part == ".."))
    .then_some((dir, suite.trim()))
}

pub(super) fn plain_check_step(step: &str) -> bool {
    step.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" ./_:-=@".contains(&b))
}

/// Match only the documented spellings of the CLI. Do not expand variables
/// or allow a chain to turn a wrapped check into an ordinary shell receipt.
pub(super) fn check_alias(command: &str) -> Option<(&'static str, &str)> {
    let suite = check_directory(command).map_or(command, |(_, suite)| suite);
    [
        r#""$MOMO_CLI_COMMAND" check "#,
        r#""${MOMO_CLI_COMMAND:-momo}" check "#,
        r#""%MOMO_CLI_COMMAND%" check "#,
        "& $env:MOMO_CLI_COMMAND check ",
    ]
    .into_iter()
    .find_map(|prefix| {
        let args = suite.strip_prefix(prefix)?;
        plain_check_step(args).then_some((prefix, args))
    })
}

/// A successful process that only describes or enumerates a check cannot
/// verify a change, even when invoked through the native check runner.
pub(super) fn verifies_work(command: &str) -> bool {
    let command = powershell_body(command.trim()).unwrap_or(command);
    let command = check_directory(command).map_or(command, |(_, suite)| suite);
    let args = check_alias(command).map_or(command, |(_, args)| args);
    !args.contains([';', '&', '|', '\n', '\r'])
        && is_check_command(command)
        && !args.split_whitespace().any(|w| {
            let option = w.split('=').next().unwrap_or(w);
            matches!(
                option.to_ascii_lowercase().as_str(),
                "-h" | "/?"
                    | "/help"
                    | "--help"
                    | "--version"
                    | "--no-run"
                    | "--no-test"
                    | "--dry-run"
                    | "--dryrun"
                    | "-whatif"
                    | "list"
                    | "--list"
                    | "-list"
                    | "--list-only"
                    | "--list-report"
                    | "--describe"
                    | "--explain"
                    | "--show-only"
                    | "--ui"
                    | "--interactive"
                    | "--debug"
                    | "--setup-plan"
                    | "--setup-only"
                    | "--fixtures"
                    | "--fixtures-per-test"
                    | "--markers"
                    | "--trace-config"
                    | "--if-present"
                    | "--ignore-scripts"
                    | "--collect-only"
                    | "--collectonly"
                    | "-collectonly"
                    | "--listtests"
                    | "--list-tests"
                    | "--showconfig"
                    | "--passwithnotests"
                    | "--watch"
                    | "--watchall"
            ) || option == "-V"
        })
}

/// `CHECK_COMMAND`: a command line that checks the work (tests, types, lint, build), as a compare reports it.
pub fn is_check_command(command: &str) -> bool {
    // The call operator in the PowerShell prefix is not a separator.
    if check_alias(command).is_some() {
        return check_segment(command);
    }
    // A lookup can share a line with a real check. Separators in a quoted
    // search pattern are data, even if the pattern itself names a command.
    let mut quote = None;
    let mut escaped = false;
    command
        .split(|c| {
            if escaped {
                escaped = false;
            } else if c == '\\' && quote != Some('\'') {
                escaped = true;
            } else if quote == Some(c) {
                quote = None;
            } else if quote.is_none() {
                if matches!(c, '\'' | '"') {
                    quote = Some(c);
                } else {
                    return matches!(c, ';' | '&' | '|' | '\n');
                }
            }
            false
        })
        .any(check_segment)
}

/// The CLI owns its wrapper syntax. Only its command form runs a check.
/// In particular `momo check status` and `momo check attach` are lookups.
pub(super) fn check_invocation(command: &str) -> Option<Cow<'_, str>> {
    let command = powershell_body(command).unwrap_or(command).trim();
    let mut words = command.split_whitespace();
    if let Some((_, args)) = check_alias(command) {
        words = args.split_whitespace();
    } else if !matches!(words.next(), Some("momo" | "momo.exe")) || words.next() != Some("check") {
        return Some(Cow::Borrowed(command));
    }
    let args = words.map(str::to_owned).collect::<Vec<_>>();
    let parsed = momo_checks::cli::parse_local("check", &args)?.ok()?;
    parsed
        .form
        .command_tail
        .then(|| Cow::Owned(parsed.positionals.join(" ")))
}

fn check_segment(command: &str) -> bool {
    let Some(command) = check_invocation(command) else {
        return false;
    };
    let mut words = command
        .trim_start_matches([' ', '\t', '(', '{'])
        .split_whitespace();
    let Some(program) =
        words.find(|w| !w.contains('=') && !matches!(*w, "env" | "time" | "command"))
    else {
        return false;
    };
    let name = program
        .trim_matches(['\'', '"'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match name.strip_suffix(".exe").unwrap_or(&name) {
        "git" => return words.take_while(|w| *w != "--").any(|w| w == "--check"),
        "momo" if words.next() == Some("check") => return false,
        "cat" | "bat" | "head" | "tail" | "less" | "more" | "nl" | "wc" | "ls" | "dir" | "rg"
        | "grep" | "egrep" | "fgrep" | "find" | "fd" | "sed" | "awk" | "stat" | "echo"
        | "printf" | "cd" | "get-content" | "select-string" | "true" | "false" => return false,
        _ => {}
    }
    const WORDS: [&str; 26] = [
        "test",
        "tests",
        "vitest",
        "jest",
        "pytest",
        "mocha",
        "playwright",
        "tsc",
        "typecheck",
        "check",
        "lint",
        "biome",
        "eslint",
        "ruff",
        "mypy",
        "clippy",
        "build",
        "cargo test",
        "cargo check",
        "cargo build",
        "go test",
        "go vet",
        "go build",
        "gradle",
        "mvn",
        "make",
    ];
    let mut previous: Option<char> = None;
    for (at, c) in command.char_indices() {
        let boundary = previous.is_none_or(|before| !is_word(before)) && is_word(c);
        previous = Some(c);
        if !boundary {
            continue;
        }
        let rest = &command.as_bytes()[at..];
        for word in WORDS {
            if rest.len() >= word.len()
                && rest[..word.len()].eq_ignore_ascii_case(word.as_bytes())
                && command[at + word.len()..]
                    .chars()
                    .next()
                    .is_none_or(|next| !is_word(next))
            {
                return true;
            }
        }
    }
    false
}

/// The transcript and activity rows also list generic shell tools. A live
/// lane trusts only names whose adapter distinguishes them from MCP calls.
pub(super) fn shell_tool(backend: Option<crate::agent::BackendId>, name: &str) -> bool {
    use crate::agent::{BackendId::*, ProviderCliKind as Cli};
    match name {
        "Bash" => matches!(backend, None | Some(ProviderCli(Cli::ClaudeCode))),
        "shell" | "exec_command" => matches!(backend, None | Some(ProviderCli(Cli::Codex))),
        "run_command" => matches!(
            backend,
            None | Some(DirectApi(_) | ProviderCli(Cli::Antigravity))
        ),
        "bash" | "bashExecution" => matches!(backend, None | Some(Omp)),
        "execute_command" => backend.is_none(),
        _ => false,
    }
}

pub(super) fn external_tool(args: &Value) -> bool {
    ["server", "ServerName", "serverName", "ToolName"]
        .iter()
        .any(|key| args.get(key).is_some())
}

fn shell_wrapper(program: &str, flag: &str) -> bool {
    matches!(
        program,
        "sh" | "/bin/sh" | "bash" | "/bin/bash" | "zsh" | "/bin/zsh"
    ) && matches!(flag, "-c" | "-lc")
}

fn powershell(program: &str) -> bool {
    matches!(
        program.to_ascii_lowercase().as_str(),
        "pwsh"
            | "pwsh.exe"
            | "powershell"
            | "powershell.exe"
            | r"c:\windows\system32\windowspowershell\v1.0\powershell.exe"
            | r"c:\program files\powershell\7\pwsh.exe"
    )
}

/// Accept only a foreground literal -Command invocation. The caller still
/// validates every step of its payload as a native check.
fn powershell_body(command: &str) -> Option<&str> {
    let (program, mut body) = match command.chars().next()? {
        quote @ ('\'' | '"') => {
            let (program, rest) = command[1..].split_once(quote)?;
            if !rest.starts_with(char::is_whitespace) {
                return None;
            }
            (program, rest)
        }
        _ => command.split_once(char::is_whitespace)?,
    };
    if !powershell(program) {
        return None;
    }
    loop {
        let (flag, rest) = body.trim_start().split_once(char::is_whitespace)?;
        body = rest.trim();
        match flag.to_ascii_lowercase().as_str() {
            "-noprofile" | "-nologo" | "-noninteractive" => continue,
            "-command" | "-c" => break,
            _ => return None,
        }
    }
    if let Some(quote @ ('\'' | '"')) = body.chars().next() {
        body = body.strip_prefix(quote)?.strip_suffix(quote)?.trim();
    }
    if check_alias(body).is_some() {
        return Some(body);
    }
    Some(body.strip_prefix("& ").unwrap_or(body).trim())
}

/// Preserve the complete command. In particular, quoted text after a
/// shell wrapper is one program and must not hide a later failing step.
pub(super) fn shell_command(args: &Value) -> Option<Cow<'_, str>> {
    if external_tool(args)
        || [
            "run_in_background",
            "background",
            "async",
            "IsDaemon",
            "isBackground",
        ]
        .iter()
        .any(|key| !args[key].is_null() && args[key] != false)
    {
        return None;
    }
    let mut fields = ["command", "CommandLine", "cmd"]
        .into_iter()
        .filter_map(|key| args.get(key));
    let raw = fields.next()?;
    if fields.next().is_some() {
        return None;
    }
    if let Some(parts) = raw.as_array() {
        if parts
            .first()
            .and_then(Value::as_str)
            .is_some_and(powershell)
        {
            let [_, flags @ .., script] = parts.as_slice() else {
                return None;
            };
            let script = script.as_str()?;
            let flags = flags
                .iter()
                .map(|s| s.as_str().filter(|s| !s.contains(char::is_whitespace)))
                .collect::<Option<Vec<_>>>()?;
            let command = format!("pwsh {} {script}", flags.join(" "));
            // All arguments after -Command must be one script.
            if !matches!(
                flags.last()?.to_ascii_lowercase().as_str(),
                "-command" | "-c"
            ) {
                return None;
            }
            return Some(Cow::Owned(powershell_body(&command)?.to_owned()));
        }
        if let [shell, flag, script] = parts.as_slice()
            && shell_wrapper(shell.as_str()?, flag.as_str()?)
        {
            return Some(Cow::Borrowed(script.as_str()?.trim()));
        }
        let words = parts
            .iter()
            .map(|word| {
                word.as_str()
                    .filter(|s| !s.is_empty() && !s.contains(char::is_whitespace))
            })
            .collect::<Option<Vec<_>>>()?;
        return Some(Cow::Owned(words.join(" ")));
    }
    let command = raw.as_str()?.trim();
    if let Some(body) = powershell_body(command) {
        return Some(Cow::Borrowed(body));
    }
    if let Some((shell, rest)) = command.split_once(' ')
        && let Some((flag, body)) = rest.split_once(' ')
        && shell_wrapper(shell, flag)
        && let Some(quote @ ('\'' | '"')) = body.chars().next()
        && let Some(inner) = body.strip_prefix(quote)?.strip_suffix(quote)
    {
        return Some(Cow::Borrowed(inner.trim()));
    }
    Some(Cow::Borrowed(command))
}

/// An async acknowledgement may contain partial passing output. It says
/// nothing about the eventual result and must not mask a real receipt.
pub(super) fn shell_result(details: &CommandDetails, lower: &str) -> Option<bool> {
    if details.pending
        || [
            "command is still running",
            "backgrounded as ",
            "in the background",
            "running in background",
            "running asynchronously",
            "process running with session id",
            "command id:",
            "command id is",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return None;
    }
    let failed_exit = lower.match_indices("exit").any(|(at, _)| {
        let tail = &lower[at + 4..];
        [
            "ed with code ",
            "ed with ",
            " code:",
            " code ",
            "code:",
            "_code:",
            " ",
        ]
        .iter()
        .any(|prefix| {
            let Some(code) = tail.strip_prefix(prefix).map(str::trim_start) else {
                return false;
            };
            let size = code
                .bytes()
                .take_while(|c| c.is_ascii_digit() || *c == b'-')
                .count();
            size > 0 && &code[..size] != "0"
        })
    });
    Some(
        !details.failed
            && !failed_exit
            && !lower.contains("command aborted")
            && !lower.contains("command cancelled")
            && !lower.contains("missing exit status"),
    )
}

/// The end of a check's output, where runners print their summary and the failures.
pub fn output_tail(text: &str) -> String {
    let trimmed = trim_end(text);
    if len16(trimmed) > CHECK_TAIL_CHARS {
        format!("…{}", tail16(trimmed, CHECK_TAIL_CHARS))
    } else {
        trimmed.to_owned()
    }
}

/// The checks a transcript ran, newest last: the command, whether it passed (exit 0 / no error), its output's end.
pub fn checks_run(messages: &[AgentMessage]) -> Vec<CheckRun> {
    let mut calls = std::collections::HashMap::new();
    let mut checks = Vec::new();
    for message in messages {
        if message.role == "assistant" && matches!(message.content, Some(Content::Blocks(_))) {
            let Some(Content::Blocks(blocks)) = &message.content else {
                continue;
            };
            for block in blocks {
                if let Block::ToolCall {
                    id,
                    name,
                    arguments,
                    ..
                } = block
                    && !id.is_empty()
                    && shell_tool(None, name)
                    && let Some(command) = shell_command(arguments)
                    && is_check_command(&command)
                {
                    calls.insert(id.as_str(), (name.as_str(), command));
                }
            }
        } else if message.role == "toolResult" {
            let Some((name, command)) = message
                .tool_call_id
                .as_deref()
                .and_then(|id| calls.remove(id))
            else {
                continue;
            };
            if message
                .tool_name
                .as_deref()
                .is_some_and(|actual| actual != name)
            {
                continue;
            }
            let text = content_text(message.content.as_ref());
            let lower = momo_base::vt::strip_vt_control_characters(&text).to_ascii_lowercase();
            let Some(completed) = shell_result(&message.command_details, &lower) else {
                continue;
            };
            checks.push(CheckRun {
                command: command.into_owned(),
                passed: completed
                    && !message.is_error
                    && message
                        .exit_code
                        .as_ref()
                        .is_none_or(|n| n.as_f64() == Some(0.0)),
                tail: output_tail(&text),
            });
        } else if message.role == "bashExecution"
            && is_check_command(message.command.as_deref().unwrap_or(""))
        {
            checks.push(CheckRun {
                command: message.command.clone().unwrap_or_default(),
                passed: message
                    .exit_code
                    .as_ref()
                    .and_then(serde_json::Number::as_f64)
                    == Some(0.0),
                tail: output_tail(message.output.as_deref().unwrap_or("")),
            });
        }
    }
    checks
}

/// How a child's transcript ends: what `autoClose` reads where this launch saw nothing of its turns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptEnding {
    /// The final answer: the text of the last assistant message; None when that message has none.
    pub last: Option<String>,
    /// How the last assistant message ended (stock's `stopReason`).
    pub stop_reason: Option<String>,
    /// An `momo_report` of kind `done` to its opener since the last prompt it was given, not refused.
    pub reported_done: bool,
    /// Successful terminal tool result for the most recent assignment.
    pub delivered: bool,
    /// No later assignment has answered the worker's request.
    pub waiting: bool,
    /// A prompt the person typed (neither an agent's wrapped message nor stock's synthetic one).
    pub person_prompted: bool,
    /// Whether an assistant message (a word or a call) came after the last message it was handed, an agent's included.
    /// A turn that ended without one never took that message: `last` is an earlier message's answer.
    pub replied: bool,
}

/// `momo_report {kind: "done"}` to the opener: as the tool itself (including MCP-prefixed names used by
/// non-OMP backends such as `mcp__momo__momo_report`, `mcp_momo_momo_report`, `momo/momo_report`), or written to
/// its device.
#[cfg(test)]
pub fn is_done_report(name: &str, args: &Value) -> bool {
    opener_report(name, args) == Some(MailKind::Done)
}

fn opener_report(name: &str, args: &Value) -> Option<MailKind> {
    let report = Tool::Report.name();
    if name == report
        || name.ends_with(&format!("_{report}"))
        || name.ends_with(&format!("/{report}"))
        || name.ends_with(&format!(":{report}"))
    {
        return report_kind(args);
    }
    if name == "write" && args["path"] == "xd://momo_report" {
        return report_kind(&serde_json::from_str(args["content"].as_str()?).ok()?);
    }
    None
}

fn report_kind(args: &Value) -> Option<MailKind> {
    if args.get("to").is_some() {
        return None;
    }
    MailKind::parse(args["kind"].as_str()?)
}

pub(super) fn done_to_opener(args: &Value) -> bool {
    // A report to a sibling (`to`) is a note, not the end of the work it was given.
    report_kind(args) == Some(MailKind::Done)
}

pub fn transcript_ending(messages: &[AgentMessage]) -> TranscriptEnding {
    read_ending(messages, false)
}

/// A saved worker has no live sender. Only the input's recorded attribution
/// can distinguish a dispatch from a person pasting the very same envelope.
pub(crate) fn saved_transcript_ending(messages: &[AgentMessage]) -> TranscriptEnding {
    read_ending(messages, true)
}

fn read_ending(messages: &[AgentMessage], saved: bool) -> TranscriptEnding {
    let mut last = None;
    let mut stop_reason = None;
    let mut person_prompted = false;
    let mut reports: Vec<&str> = Vec::new();
    let mut turn_start = 0;
    let mut command_done = false;
    let mut terminal = None;
    let mut delivered = false;
    let mut waiting = false;
    let mut refused: HashSet<&str> = HashSet::new();
    let mut replied = true;
    for (index, message) in messages.iter().enumerate() {
        match message.role.as_str() {
            "user" => {
                if message.synthetic == Some(true) {
                    continue;
                }
                let text = content_text(message.content.as_ref());
                let text = trim(&text);
                // A file-only prompt can project to an empty string when
                // the transcript doesn't render that kind of attachment.
                if !saved && text.is_empty() {
                    continue;
                }
                replied = false;
                terminal = None;
                delivered = false;
                waiting = false;
                // New work: a done report before it no longer speaks for what the session does now.
                reports.clear();
                command_done = false;
                turn_start = index + 1;
                if !matches!(
                    message.attribution.as_deref(),
                    Some("agent" | "continuation")
                ) && (saved || parse_agent_message(text).is_none())
                {
                    person_prompted = true;
                }
            }
            "assistant" => {
                replied = true;
                let text = content_text(message.content.as_ref());
                let text = trim(&text);
                last = (!text.is_empty()).then(|| text.to_owned());
                stop_reason = message.stop_reason.clone();
                if let Some(Content::Blocks(blocks)) = &message.content {
                    for block in blocks {
                        if let Block::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        } = block
                            && let Some(kind) = opener_report(name, arguments)
                        {
                            if kind == MailKind::Done {
                                reports.push(id);
                            }
                            if matches!(kind, MailKind::Question | MailKind::Blocked) {
                                waiting = true;
                                delivered = false;
                                terminal = None;
                            } else if matches!(kind, MailKind::Done | MailKind::Review) {
                                terminal = Some(id.as_str());
                                delivered = false;
                            }
                        }
                    }
                }
            }
            // A shell may fail after a successful report (or succeed after a failed one).
            // Only accept stock's execution record for an actual Bash call of this turn.
            "toolResult"
                if message.command_details.reported_done
                    && message.tool_name.as_deref() == Some("bash") =>
            {
                if let Some(id) = message.tool_call_id.as_deref().filter(|id| !id.is_empty()) {
                    command_done |= messages[turn_start..index].iter().rev().any(|prior| {
                        prior.role == "assistant" && matches!(&prior.content, Some(Content::Blocks(parts))
                            if parts.iter().any(|part| matches!(part, Block::ToolCall { id: call_id, name, .. }
                                if call_id == id && name == "bash")))
                    });
                }
            }
            "toolResult"
                if !message.is_error
                    && terminal.is_some_and(|id| {
                        !id.is_empty() && message.tool_call_id.as_deref() == Some(id)
                    }) =>
            {
                let result = content_text(message.content.as_ref());
                delivered = result.starts_with("Delivered.")
                    || result.contains("was already delivered; nothing sent again.");
            }
            "toolResult" if message.is_error => {
                if let Some(id) = message.tool_call_id.as_deref().filter(|id| !id.is_empty()) {
                    refused.insert(id);
                }
            }
            _ => {}
        }
    }
    TranscriptEnding {
        last,
        stop_reason: stop_reason.filter(|reason| !reason.is_empty()),
        reported_done: command_done || reports.iter().any(|id| !refused.contains(*id)),
        delivered: (delivered || command_done) && !waiting && replied,
        waiting,
        person_prompted,
        replied,
    }
}

/// What `git merge-tree` predicts merging a child's branch into the parent's HEAD would do.
pub fn prediction_line(prediction: &MergePrediction, base: Option<&str>) -> String {
    match prediction {
        MergePrediction::Clean => format!(
            "merge: no conflict with {}",
            base.unwrap_or("the parent's HEAD")
        ),
        MergePrediction::Conflict { files } => format!(
            "merge: would conflict in {} (predicted by git merge-tree; nothing was touched)",
            files.join(", ")
        ),
        MergePrediction::Unknown { reason } => {
            format!("merge: not predicted ({})", one_line(reason, 200))
        }
    }
}

/// What the bridge's `agent_control.judge` answers; an older bridge sends only text, model, usd.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JudgeReply {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// The role whose chain served it (`advisor`, else `slow`).
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub family: Option<String>,
    #[serde(default)]
    pub main_family: Option<String>,
    /// Whether the judge's family differs from the caller's model; None when either is unknown.
    #[serde(default)]
    pub cross_family: Option<bool>,
    #[serde(default)]
    pub usd: Option<f64>,
}

/// " by <model> (<role> role, <family> family; …)": which model judged and whether it is another family than the caller's.
pub fn judge_label(reply: Option<&JudgeReply>) -> String {
    let Some(reply) = reply else {
        return String::new();
    };
    let Some(model) = reply.model.as_deref().filter(|model| !model.is_empty()) else {
        return String::new();
    };
    let Some(role) = reply.role.as_deref().filter(|role| !role.is_empty()) else {
        return format!(" by {model}");
    };
    let family = reply
        .family
        .as_deref()
        .filter(|family| !family.is_empty())
        .map_or_else(String::new, |family| format!(", {family} family"));
    let relation = match reply.cross_family {
        Some(true) => format!(
            "; your model is {}",
            reply.main_family.as_deref().unwrap_or("undefined")
        ),
        Some(false) => {
            "; same family as your model: no model of another family had credentials".to_owned()
        }
        None => String::new(),
    };
    format!(" by {model} ({role} role{family}{relation})")
}

/// What a session is doing right now, from the tail of its transcript: a tool call without a result yet.
pub fn current_step(messages: &[AgentMessage]) -> Option<String> {
    let answered: HashSet<&str> = messages
        .iter()
        .filter(|message| message.role == "toolResult")
        .filter_map(|message| message.tool_call_id.as_deref())
        .collect();
    for message in messages.iter().rev() {
        let (true, Some(Content::Blocks(blocks))) = (message.role == "assistant", &message.content)
        else {
            continue;
        };
        let pending = blocks.iter().rev().find(
            |block| matches!(block, Block::ToolCall { id, .. } if !answered.contains(id.as_str())),
        );
        return match pending {
            Some(Block::ToolCall { name, intent, .. }) => Some(format!(
                "running {name}{}",
                intent
                    .as_deref()
                    .filter(|intent| !intent.is_empty())
                    .map_or_else(String::new, |intent| format!(" ({})", one_line(intent, 80)))
            )),
            _ => None,
        };
    }
    None
}

/// Argument keys that say what a call works on, in the order a row prefers them: an explicit summary, a shell call's
/// command, a file tool's file, a search's pattern or query, a fetch's address (covers OMP, Claude Code, Codex,
/// Antigravity and MCP tools).
const CALL_SUBJECT_KEYS: [&str; 18] = [
    "toolSummary",
    "command",
    "CommandLine",
    "cmd",
    "file_path",
    "Path",
    "TargetFile",
    "AbsolutePath",
    "path",
    "DirectoryPath",
    "SearchPath",
    "pattern",
    "Pattern",
    "query",
    "Query",
    "url",
    "Url",
    "description",
];

fn is_path_subject_key(key: &str) -> bool {
    matches!(
        key,
        "file_path"
            | "Path"
            | "TargetFile"
            | "AbsolutePath"
            | "path"
            | "DirectoryPath"
            | "SearchPath"
    )
}

fn subject_from_command_array(items: &[Value]) -> Option<String> {
    let parts: Vec<&str> = items
        .iter()
        .filter_map(Value::as_str)
        .map(trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    // Codex shell calls often wrap commands as `["bash", "-lc", "<script>"]` or `["/bin/zsh", "-lc", "<script>"]`.
    let raw = if parts.len() >= 3
        && matches!(
            parts[0].rsplit(['/', '\\']).next(),
            Some("sh" | "bash" | "zsh" | "cmd" | "cmd.exe" | "powershell" | "pwsh")
        )
        && matches!(parts[1], "-c" | "-lc" | "/c" | "/C" | "-Command")
    {
        parts[2..].join(" ")
    } else {
        parts.join(" ")
    };
    raw.lines()
        .map(trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

fn subject_from_changes(value: &Value) -> Option<String> {
    let path = match value {
        Value::Array(items) => items.iter().find_map(|item| {
            item.get("path")
                .or_else(|| item.get("file_path"))
                .and_then(Value::as_str)
                .or_else(|| item.as_str())
        }),
        Value::Object(map) => map.keys().next().map(String::as_str),
        _ => None,
    }?;
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .map(str::to_owned)
}

fn is_generic_path_root(segment: &str) -> bool {
    matches!(
        segment.to_ascii_lowercase().as_str(),
        "users" | "home" | "tmp" | "var" | "private" | "opt" | "etc"
    )
}

fn is_windows_drive(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn shorten_path_token(token: &str) -> Option<String> {
    if token.contains("://") {
        return None;
    }
    let lead_len = token
        .bytes()
        .take_while(|b| matches!(b, b'(' | b'"' | b'\'' | b'[' | b'`' | b'<'))
        .count();
    let tail_slice = &token[lead_len..];
    let trail_len = tail_slice
        .bytes()
        .rev()
        .take_while(|b| matches!(b, b')' | b'"' | b'\'' | b']' | b'`' | b'>' | b',' | b';'))
        .count();
    let core_end = tail_slice.len().saturating_sub(trail_len);
    let lead = &token[..lead_len];
    let core = &tail_slice[..core_end];
    let trail = &tail_slice[core_end..];

    let has_traversal = core.starts_with("../") || core.starts_with("..\\");
    let has_home = core.starts_with("~/") || core.starts_with("~\\");
    let has_drive = core.len() >= 3
        && core.as_bytes()[0].is_ascii_alphabetic()
        && core.as_bytes()[1] == b':'
        && matches!(core.as_bytes()[2], b'/' | b'\\');
    let has_abs = core.starts_with('/') && core[1..].contains('/');
    let raw_parts: Vec<&str> = core
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    if !has_traversal && !has_home && !has_drive && !has_abs && raw_parts.len() < 4 {
        return None;
    }

    let mut parts: Vec<&str> = raw_parts
        .into_iter()
        .filter(|part| *part != "." && *part != "..")
        .collect();
    if parts.is_empty() {
        return None;
    }
    if parts.first().is_some_and(|part| is_windows_drive(part)) {
        parts.remove(0);
    }
    if parts.len() > 2
        && parts.first().is_some_and(|part| {
            part.eq_ignore_ascii_case("users") || part.eq_ignore_ascii_case("home")
        })
    {
        parts.drain(0..2);
    }
    let leaf = *parts.last()?;
    let short = if parts.len() >= 2 {
        let parent = parts[parts.len() - 2];
        if is_generic_path_root(parent) {
            leaf.to_owned()
        } else {
            format!("{parent}/{leaf}")
        }
    } else {
        leaf.to_owned()
    };
    Some(format!("{lead}{short}{trail}"))
}

fn shorten_paths_in_text(text: &str) -> String {
    let mut changed = false;
    let out: Vec<String> = text
        .split_whitespace()
        .map(|token| match shorten_path_token(token) {
            Some(short) => {
                changed = true;
                short
            }
            None => token.to_owned(),
        })
        .collect();
    if changed {
        out.join(" ")
    } else {
        text.to_owned()
    }
}

fn split_tool_name_path(name: &str) -> (String, Option<String>) {
    let trimmed = trim(name);
    if let Some(space_at) = trimmed.find(char::is_whitespace) {
        let head = &trimmed[..space_at];
        let tail = trim(&trimmed[space_at..]);
        if !tail.is_empty()
            && !tail.contains(char::is_whitespace)
            && let Some(short) = shorten_path_token(tail)
        {
            return (head.to_owned(), Some(short));
        }
        return (shorten_paths_in_text(trimmed), None);
    }
    if let Some(short) = shorten_path_token(trimmed) {
        return (short, None);
    }
    (trimmed.to_owned(), None)
}

/// Formats one tool call as `(tool_name, short_subject)` for `botHome` / `itemsLive` rows (#109, #140, #158).
pub fn tool_activity_label(
    name: &str,
    arguments: &Value,
    intent: Option<&str>,
) -> (String, Option<String>) {
    let (clean_name, name_detail) = split_tool_name_path(name);
    let subject = intent
        .map(trim)
        .filter(|intent| !intent.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            CALL_SUBJECT_KEYS.iter().find_map(|key| {
                let raw = arguments.get(*key)?;
                if let Some(text) = raw.as_str() {
                    let value = trim(text);
                    let value = if is_path_subject_key(key) {
                        value
                            .rsplit(['/', '\\'])
                            .find(|part| !part.is_empty() && *part != "." && *part != "..")?
                    } else {
                        value.lines().map(trim).find(|line| !line.is_empty())?
                    };
                    return Some(value.to_owned());
                }
                if matches!(*key, "command" | "CommandLine" | "cmd")
                    && let Some(array) = raw.as_array()
                {
                    return subject_from_command_array(array);
                }
                None
            })
        })
        .or_else(|| arguments.get("changes").and_then(subject_from_changes))
        .or(name_detail)
        .map(|subject| one_line(&shorten_paths_in_text(&subject), 80));
    (clean_name, subject)
}

/// What a running worker does now, for its item's row on the bot Home (#109): the newest tool call of its running turn
/// (the one running, else the last it ran) as the tool's name and the few words saying what on: the call's intent,
/// else its command's first line, its file's name, its pattern, query or address. None before its turn calls a tool
/// (the row keeps its word then). The same for every backend: stock omp and the non-OMP lanes both page their running
/// turn's ended steps (`get_transcript_page`).
pub fn live_activity(messages: &[AgentMessage]) -> Option<(String, Option<String>)> {
    let mut answered = HashSet::new();
    let mut latest = None;
    for message in messages.iter().rev().take_while(|m| m.role != "user") {
        if message.role == "toolResult" {
            if let Some(id) = &message.tool_call_id {
                answered.insert(id);
            }
            continue;
        }
        let (true, Some(Content::Blocks(blocks))) = (message.role == "assistant", &message.content)
        else {
            continue;
        };
        for block in blocks.iter().rev() {
            let Block::ToolCall {
                id,
                name,
                arguments,
                intent,
            } = block
            else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let call = (name, arguments, intent);
            if !answered.contains(id) {
                return Some(tool_activity_label(name, arguments, intent.as_deref()));
            }
            latest.get_or_insert(call);
        }
    }
    latest.map(|(name, arguments, intent)| tool_activity_label(name, arguments, intent.as_deref()))
}

/// What a page opens with when its `before` cursor named no page of the session as it is now, and the newest came instead.
pub fn stale_cursor_note(cursor: Option<&str>) -> String {
    format!(
        "The cursor \"{}\" names no page of this session as it is now (it wrote more since that page, or the cursor came from its saved copy or its open tab): this is its newest page instead; page back from the cursor below.",
        cursor.unwrap_or("undefined")
    )
}

/// One transcript page for the agent: the newest messages that fit `READ_MAX_CHARS`, and the cursor to page back.
pub fn render_page(
    title: &str,
    session: &str,
    messages: &[AgentMessage],
    total_messages: usize,
    prev_cursor: Option<&str>,
    note: Option<&str>,
) -> String {
    let lines: Vec<String> = messages.iter().filter_map(render_message).collect();
    let mut total = 0;
    let mut kept: Vec<&String> = Vec::new();
    for line in lines.iter().rev() {
        let size = len16(line);
        if total + size > READ_MAX_CHARS && !kept.is_empty() {
            break;
        }
        total += size;
        kept.push(line);
    }
    kept.reverse();
    let omitted = lines.len() - kept.len();
    let head = format!(
        "{title}: {} message(s) of {total_messages}{}.",
        messages.len(),
        if omitted > 0 {
            format!(" ({omitted} older ones of this page left out; use a smaller limit)")
        } else {
            String::new()
        }
    );
    let more = match prev_cursor.filter(|cursor| !cursor.is_empty()) {
        Some(cursor) => format!(
            "\nEarlier messages: momo_session_read {{\"session\":\"{session}\",\"before\":\"{cursor}\"}}."
        ),
        None => String::new(),
    };
    let body = if kept.is_empty() {
        "(nothing to show)".to_owned()
    } else {
        kept.iter()
            .map(|line| line.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "{}{head}\n{body}{more}",
        note.filter(|note| !note.is_empty())
            .map_or_else(String::new, |note| format!("{note}\n"))
    )
}

/// A `get_transcript_page` payload with its messages, or None for anything else.
pub fn transcript_page(data: &Value) -> Option<MessagesPage> {
    data.get("messages")?.as_array()?;
    serde_json::from_value(data.clone()).ok()
}

/// The title of a stock request as its card shows it.
pub fn ask_title(request: &UiRequest) -> String {
    if request.method == "ask" {
        return request
            .questions
            .first()
            .map(|question| question.question.clone())
            .unwrap_or_default();
    }
    request.title.clone().unwrap_or_default()
}

/// What a question card asks and which `momo_session_answer` field answers it, for its opener's mail.
pub fn card_text(request: &UiRequest) -> String {
    let title = request.title.as_deref().unwrap_or("undefined");
    match request.method.as_str() {
        "select" => format!(
            "{title}\noptions: {}\nanswer with: choice (one option exactly as written)",
            request
                .options
                .iter()
                .map(|option| format!("\"{option}\""))
                .collect::<Vec<_>>()
                .join(" | ")
        ),
        "confirm" => format!(
            "{title}{}\nanswer with: approve (true or false)",
            request
                .message
                .as_deref()
                .filter(|message| !message.is_empty())
                .map_or_else(String::new, |message| format!("\n{message}"))
        ),
        "input" | "editor" => format!("{title}\nanswer with: text"),
        "ask" => {
            let mut lines: Vec<String> = request
                .questions
                .iter()
                .map(|question| {
                    format!(
                        "[{}] {}\noptions: {}{}",
                        question.id,
                        question.question,
                        question
                            .options
                            .iter()
                            .map(|option| format!("\"{}\"", option.label))
                            .collect::<Vec<_>>()
                            .join(" | "),
                        if question.multi {
                            " (several allowed)"
                        } else {
                            ""
                        }
                    )
                })
                .collect();
            lines.push("answer with: answers ([{\"id\": <question id>, \"selected\": [<option>]}], or \"text\" for an answer of your own)".to_owned());
            lines.join("\n")
        }
        _ => ask_title(request),
    }
}

/// The option named `wanted` (case-insensitive, or a unique prefix), or a readable failure listing the options.
pub fn pick_option(options: &[String], wanted: &str) -> R<String> {
    let lowered = trim(wanted).to_lowercase();
    if let Some(exact) = options
        .iter()
        .find(|option| option.to_lowercase() == lowered)
    {
        return Ok(exact.clone());
    }
    let near: Vec<&String> = options
        .iter()
        .filter(|option| option.to_lowercase().starts_with(&lowered))
        .collect();
    if near.len() == 1 {
        return Ok(near[0].clone());
    }
    fail(format!(
        "\"{wanted}\" is not one of: {}.",
        options.join(" | ")
    ))
}

/// The tail of a "no such session" failure naming the devices whose saved sessions could not be searched.
pub fn unreached_text(devices: &[String]) -> String {
    if devices.is_empty() {
        String::new()
    } else {
        format!(
            " ({} could not be searched: not online; call again once it is, or name the device)",
            devices.join(", ")
        )
    }
}

/// `ControlAsk` of a card Momo raised itself: never answerable by an agent.
pub fn is_agent_card(ask: &ControlAsk) -> bool {
    ask_title(&ask.request).starts_with(AGENT_CARD_PREFIX)
}

// ---- the judge's verdict ------------------------------------------------------------------------------------------

/// One criterion of a ranked session.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Criterion {
    pub criterion: String,
    /// `yes`, `partly`, `no` or `unknown`.
    pub met: String,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Ranked {
    pub session: String,
    pub score: f64,
    pub criteria: Vec<Criterion>,
    pub reasons: String,
}

/// The judge's verdict (`Verdict`).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Verdict {
    pub ranking: Vec<Ranked>,
    pub winner: Option<String>,
    pub why: String,
}

fn string_or(value: Option<&Value>, default: &str) -> Option<String> {
    match value {
        None => Some(default.to_owned()),
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => None,
    }
}

fn verdict_of(value: &Value) -> Option<Verdict> {
    let top = value.as_object()?;
    let mut ranking = Vec::new();
    for item in top.get("ranking")?.as_array()? {
        let item = item.as_object()?;
        let score = item.get("score")?.as_f64()?;
        if !(0.0..=100.0).contains(&score) {
            return None;
        }
        let mut criteria = Vec::new();
        match item.get("criteria") {
            None => {}
            Some(Value::Array(rows)) => {
                for row in rows {
                    let row = row.as_object()?;
                    let met = row.get("met")?.as_str()?;
                    if !["yes", "partly", "no", "unknown"].contains(&met) {
                        return None;
                    }
                    criteria.push(Criterion {
                        criterion: row.get("criterion")?.as_str()?.to_owned(),
                        met: met.to_owned(),
                        why: string_or(row.get("why"), "")?,
                    });
                }
            }
            Some(_) => return None,
        }
        ranking.push(Ranked {
            session: item.get("session")?.as_str()?.to_owned(),
            score,
            criteria,
            reasons: string_or(item.get("reasons"), "")?,
        });
    }
    let winner = match top.get("winner") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return None,
    };
    Some(Verdict {
        ranking,
        winner,
        why: string_or(top.get("why"), "")?,
    })
}

/// The judge's JSON, also when a model wraps it in a fence or a sentence; None when there is none.
pub fn parse_verdict(text: &str) -> Option<Verdict> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    verdict_of(&serde_json::from_str(&text[start..=end]).ok()?)
}

/// `response.data` of a successful command, else the refusal as the agent reads it (`responseData`).
pub fn response_data(response: &super::types::RpcResponse, what: &str) -> R<Value> {
    if !response.success {
        return fail(format!(
            "{what} failed: {}",
            response.error.as_deref().unwrap_or("unknown error")
        ));
    }
    Ok(response.data.clone().unwrap_or(Value::Null))
}

/// `error instanceof Error ? error.message : String(error)`.
pub fn error_text(error: &Fail) -> String {
    error.message()
}

/// The `OpenElsewhere` of a summary's holder is built by the list; kept here so every reader names it one way.
pub fn elsewhere(holder: Option<String>, work: Option<StoredWork>) -> OpenElsewhere {
    OpenElsewhere { holder, work }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn official_cli_wrappers_match_the_inner_check_receipt_only() {
        for prefix in [
            r#""$MOMO_CLI_COMMAND""#,
            r#""${MOMO_CLI_COMMAND:-momo}""#,
            r#""%MOMO_CLI_COMMAND%""#,
            "& $env:MOMO_CLI_COMMAND",
        ] {
            let command = format!("{prefix} check --full -- cargo test --locked");
            assert_eq!(
                check_invocation(&command).as_deref(),
                Some("cargo test --locked"),
                "{command}"
            );
            assert_eq!(
                check_invocation(&format!("cd app && {command}")).as_deref(),
                Some("cargo test --locked")
            );
            assert!(verifies_work(&command), "{command}");
            for args in [
                "status",
                "attach test",
                "-- echo cargo test",
                "-- cargo test --no-run",
            ] {
                let command = format!("{prefix} check {args}");
                assert!(!verifies_work(&command), "{command}");
            }
        }
        for command in [
            r#""$OTHER" check -- cargo test"#,
            r#""${MOMO_CLI_COMMAND:-other}" check -- cargo test"#,
            "& $env:OTHER check -- cargo test",
            r#""%OTHER%" check -- cargo test"#,
        ] {
            assert_ne!(check_invocation(command).as_deref(), Some("cargo test"));
        }
    }

    #[test]
    fn a_check_wrapper_must_run_a_real_check() {
        for command in [
            "momo check status",
            "momo check attach test",
            "momo check affected",
            "momo check -- echo cargo test",
            "momo check -- true test",
            "momo check --full -- cargo test --no-run",
            "momo check -- momo check status",
        ] {
            assert!(!verifies_work(command), "{command}");
        }
        assert!(verifies_work("momo check --full -- cargo test"));
    }

    #[test]
    fn checks_run_matches_native_shell_calls_to_their_completed_results() {
        let messages: Vec<AgentMessage> = serde_json::from_value(json!([
            {"role":"assistant","content":[
                {"type":"toolCall","name":"Bash","id":"claude","arguments":{"command":"cargo test"}},
                {"type":"toolCall","name":"shell","id":"codex","arguments":{"command":"/bin/zsh -lc 'momo check -- cargo test'"}},
                {"type":"toolCall","name":"shell","id":"argv","arguments":{"command":["/bin/bash","-lc","bun run check"]}},
                {"type":"toolCall","name":"exec_command","id":"exec","arguments":{"cmd":"go test ./..."}},
                {"type":"toolCall","name":"run_command","id":"agy","arguments":{"CommandLine":"cargo clippy","WaitMsBeforeAsync":500}},
                {"type":"toolCall","name":"run_command","id":"direct","arguments":{"command":"bun test"}},
                {"type":"toolCall","name":"bash","id":"omp","arguments":{"command":"cargo build"}}
            ]},
            {"role":"toolResult","toolName":"shell","toolCallId":"codex","content":"1 passed"},
            {"role":"toolResult","toolName":"Bash","toolCallId":"claude","content":"test result: FAILED","isError":true},
            {"role":"toolResult","toolName":"run_command","toolCallId":"agy","content":"Exit code: 1"},
            {"role":"toolResult","toolName":"shell","toolCallId":"argv","content":"Finished"},
            {"role":"toolResult","toolName":"exec_command","toolCallId":"exec","content":"Process exited with code 0"},
            {"role":"toolResult","toolName":"run_command","toolCallId":"direct","content":"exit_code: 2\nstdout:\n1 passed"},
            {"role":"toolResult","toolName":"bash","toolCallId":"omp","content":"Finished","details":{"exitCode":1}},
            {"role":"bashExecution","command":"pytest","exitCode":0}
        ])).unwrap();
        let checks = checks_run(&messages);
        assert_eq!(
            checks
                .iter()
                .map(|c| (c.command.as_str(), c.passed))
                .collect::<Vec<_>>(),
            [
                ("momo check -- cargo test", true),
                ("cargo test", false),
                ("cargo clippy", false),
                ("bun run check", true),
                ("go test ./...", true),
                ("bun test", false),
                ("cargo build", false),
                ("pytest", true),
            ]
        );
        assert_eq!(checks[1].tail, "test result: FAILED");
    }

    #[test]
    fn checks_run_ignores_unfinished_and_mismatched_shell_results() {
        let messages: Vec<AgentMessage> = serde_json::from_value(json!([
            {"role":"assistant","content":[
                {"type":"toolCall","name":"bash","id":"bg","arguments":{"command":"cargo test"}},
                {"type":"toolCall","name":"bash","id":"job","arguments":{"command":"cargo test"}},
                {"type":"toolCall","name":"run_command","id":"pending","arguments":{"CommandLine":"bun test","WaitMsBeforeAsync":100}},
                {"type":"toolCall","name":"run_command","id":"daemon","arguments":{"CommandLine":"bun test","IsDaemon":true}},
                {"type":"toolCall","name":"Bash","id":"async","arguments":{"command":"pytest","run_in_background":true}},
                {"type":"toolCall","name":"bash","id":"wrong","arguments":{"command":"cargo test"}},
                {"type":"toolCall","name":"run_command","id":"remote","arguments":{"ServerName":"external","CommandLine":"cargo test"}},
                {"type":"toolCall","name":"mcp__external__Bash","id":"other","arguments":{"command":"cargo test"}},
                {"type":"toolCall","name":"shell","id":"read","arguments":{"command":"/bin/zsh -lc 'cat foo.test.rs'"}}
            ]},
            {"role":"toolResult","toolCallId":"bg","details":{"async":{"jobId":"a"}},"content":"1 passed"},
            {"role":"toolResult","toolCallId":"job","content":"1 passed\n[backgrounded as job-12]"},
            {"role":"toolResult","toolCallId":"pending","content":"1 passed\nCommand is still running in the background. Command ID: xyz"},
            {"role":"toolResult","toolCallId":"daemon","content":"1 passed"},
            {"role":"toolResult","toolCallId":"async","content":"started"},
            {"role":"toolResult","toolCallId":"wrong","toolName":"read","content":"1 passed"},
            {"role":"toolResult","toolCallId":"remote","content":"1 passed"},
            {"role":"toolResult","toolCallId":"other","content":"1 passed"},
            {"role":"toolResult","toolCallId":"read","content":"1 passed"}
        ])).unwrap();
        assert!(checks_run(&messages).is_empty());
    }

    #[test]
    fn tool_activity_label_shortens_traversal_and_home_paths() {
        assert_eq!(
            tool_activity_label(
                "File ../../../../../../Users/devuser/momo/workspaces/momo/agent-7bd3cf64/src/renderer/components/bots/BotInspectorHome.tsx",
                &json!({}),
                None,
            ),
            ("File".into(), Some("bots/BotInspectorHome.tsx".into()))
        );
        assert_eq!(
            tool_activity_label(
                "File ../../../../../../Users/devuser/momo/workspaces/momo/agent-7bd3cf64/src/renderer/components/bots/BotInspectorHome.tsx",
                &json!({"Path": "/Users/devuser/momo/workspaces/momo/agent-7bd3cf64/src/renderer/components/bots/BotInspectorHome.tsx"}),
                None,
            ),
            ("File".into(), Some("BotInspectorHome.tsx".into()))
        );
        assert_eq!(
            tool_activity_label(
                "Bash",
                &json!({"command": "cat /Users/devuser/momo/workspaces/momo/README.md"}),
                None,
            ),
            ("Bash".into(), Some("cat momo/README.md".into()))
        );
        assert_eq!(
            tool_activity_label(
                "read_file",
                &json!({}),
                Some("Reading ../../../../../../Users/alice/notes.md"),
            ),
            ("read_file".into(), Some("Reading notes.md".into()))
        );
        // Short relative paths and URLs stay untouched.
        assert_eq!(
            tool_activity_label("Bash", &json!({"command": "bun test src/renderer"}), None),
            ("Bash".into(), Some("bun test src/renderer".into()))
        );
        assert_eq!(
            tool_activity_label(
                "web_fetch",
                &json!({"url": "https://github.com/seuput-inc/momo/issues/158"}),
                None,
            ),
            (
                "web_fetch".into(),
                Some("https://github.com/seuput-inc/momo/issues/158".into())
            )
        );
    }
}
