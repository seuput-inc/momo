//! Family 1, sessions: listing, opening, stopping, reading and waiting for sessions.
//!
//! Owns these TypeScript methods (service.ts): `#list`, `#listStored`, `#storedStep`, `#paceOf`, `#currentRow`,
//! `#sessionSummary`, `#result`, `#resultUntil`, `#read` and `#readStored` here; `#openCommands`, `#resolveModel`,
//! `#openMany`, `#openOne`, `#openText`, `#ensureStarted` in `open`; `#stop`,
//! `#stopStored`, `#personTurn`, `#abort`, `#within`, `#deleteWhenIdle`, `#journalClose`, `#dropWorktree`,
//! `#whenGone`, `#closeTab`, `#rememberClosed` and `#fated` in `stop`. `#cost`, `#split`, `#tabRow`,
//! `#transcript` and `#deleteThrowaway` are the work family's.
//!
//! Already shared (not ported again): `find`, `open`, `join`, `when_ready`, `reach`, `reach_tab`, `session_state`,
//! `state_line`, `with_pickup`, `opened_by`, `open_elsewhere`, `devices_line`, `refuse_in_use`, `folder_gone`.

mod follow;
mod open;
pub mod queue;
mod stop;
#[cfg(test)]
mod tests;
pub mod worktrees;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

pub use open::OpenResult;
pub use stop::answer_close;
pub(super) use stop::{CloseHow, TabClose};

use super::AgentControl;
use super::fail::{R, fail};
use super::host::Deadline;
use super::js::{cut, number, one_line};
use super::pace::{Pace, pace_short};
use super::ptc::{self, OpStatus};
use super::resolve::{DeviceScope, LinkRead, VisibilityFailure};
use super::text::{
    LIST_DEFAULT_ROWS, SUMMARY_CHARS, current_step, label, open_elsewhere_text, open_in_text,
    render_page, response_data, saved_id_of_path, stale_cursor_note, stored_title, todo_progress,
    transcript_ending, transcript_page, waits,
};
use super::types::{
    ControlTab, DeviceState, ListArgs, ReadArgs, ResultArgs, StoredSession, StoredWork, TabStatus,
    Target, running_agent_count,
};
use super::util::join;
use crate::agent::ResumeHandle;
use crate::control::SessionState;

/// The pool and closed tabs keep the provider id. Only its own handle can name
/// the corresponding catalog entry, even when another backend has the same id.
pub(super) fn native_history_ref(path: &str, handle: Option<&ResumeHandle>) -> Option<String> {
    // A provider id resolved through the catalog already names the journal.
    // Those rows have no resume handle and still need the owner's agent list.
    if path.starts_with("momo-journal:") {
        return Some(path.to_owned());
    }
    let handle = handle.filter(|h| h.native_id == path)?;
    Some(crate::sessions::journal_ref(
        handle.backend,
        &handle.journal_id()?,
    ))
}

/// `RESULT_WAIT_DEFAULT_SECONDS`, `RESULT_MAX_CHARS`, `RESULT_TABLE_ANSWER_CHARS`, `READ_DEFAULT_MESSAGES`
/// (`tools.ts`).
const RESULT_WAIT_DEFAULT_SECONDS: u64 = 600;
const RESULT_MAX_CHARS: usize = 20_000;
const RESULT_TABLE_ANSWER_CHARS: usize = 1_500;
const READ_DEFAULT_MESSAGES: usize = 12;
/// How long a list waits for the scan of what the sessions' processes listen on; past it the rows go without ports.
const PORTS_TIMEOUT_MS: u64 = 5_000;

/// One session's lines in a result: whether it is settled, and what it says.
#[derive(Clone, Debug)]
pub struct Summary {
    pub settled: bool,
    pub text: String,
}

/// One row of a list: how it is sorted by `status`, and its text.
struct Row {
    // A hidden tab has a placeholder line but supplies no address to a later operation.
    id: Option<String>,
    kind: &'static str,
    line: ListLine,
}

#[derive(Default)]
struct ListLine {
    head: String,
    details: Vec<Detail>,
    answer: String,
}

#[derive(PartialEq)]
enum Detail {
    Shared(String),
    Session(String),
}
use Detail::{Session, Shared};

/// Lift only designated metadata from the visible rows on this page. Never
/// parse rendered titles, answers or state lines for strings that look like fields.
fn list_text<'a>(lines: impl Iterator<Item = &'a ListLine> + Clone) -> (String, String) {
    let visible = lines.clone().filter(|line| !line.details.is_empty());
    let mut common = Vec::new();
    if let Some(first) = visible.clone().next() {
        for detail in &first.details {
            if let Shared(text) = detail
                && !text.contains(['\n', '\r'])
                && visible.clone().all(|line| line.details.contains(detail))
            {
                common.push(text.as_str());
            }
        }
    }
    let mut heading = String::new();
    if !common.is_empty() {
        let fields = common.join("; ");
        let note = format!(" (visible rows: {fields})");
        if note.len() < (fields.len() + 2) * visible.count() {
            heading = note;
        } else {
            common.clear();
        }
    }
    let mut text = String::new();
    for line in lines {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line.head);
        let mut sep = "\n  ";
        for detail in &line.details {
            match detail {
                Shared(value) if common.contains(&value.as_str()) => continue,
                Shared(value) | Session(value) => {
                    text.push_str(sep);
                    text.push_str(value);
                    sep = "; ";
                }
            }
        }
        text.push_str(&line.answer);
    }
    (heading, text)
}

/// A listing and a comparison expose the same address list. Charge each projection
/// as it is built, before accumulating another row or copying a session id.
pub(super) fn emit_session_rows(rows: impl Iterator<Item = Value>, mut data: Value) -> R<()> {
    let mut sessions = Vec::new();
    let mut ids = Vec::new();
    for row in rows {
        ptc::bounded(&row)?;
        ptc::bounded(&row["id"])?;
        ids.push(row["id"].clone());
        sessions.push(row);
    }
    data["count"] = Value::from(sessions.len());
    data["sessions"] = Value::Array(sessions);
    data["ids"] = Value::Array(ids);
    ptc::emit(data, OpStatus::Succeeded);
    Ok(())
}

/// Project only verified addresses and states. Never let titles or answers become tool arguments.
fn emit_sessions<'a>(rows: impl Iterator<Item = (&'a str, &'a str)>) -> R<()> {
    if !ptc::active() {
        return Ok(());
    }
    let rows = rows
        .filter(|(id, _)| !id.is_empty())
        .map(|(id, status)| json!({"id":id, "status":status}));
    emit_session_rows(rows, json!({}))
}

impl AgentControl {
    /// `#paceOf`: a session's pace, or None: a pace never blocks or fails the caller.
    pub(in crate::agentctl::service) async fn pace_of(
        &self,
        path: &str,
        device: Option<&str>,
    ) -> Option<Pace> {
        self.host
            .session_pace(path, device.filter(|device| !device.is_empty()))
            .await
            .ok()
            .flatten()
            .and_then(Pace::from_value)
    }

    /// `momo_sessions` (`#list`).
    pub(in crate::agentctl::service) async fn list(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        args: ListArgs,
    ) -> R<String> {
        // Never waits for a device's link: an away device is a notice in the answer, not a failure.
        if args.scope.as_deref() == Some("worktrees") {
            return self.list_worktrees(tabs, &args).await;
        }
        let mut device: DeviceScope = args
            .device
            .as_deref()
            .map(|name| self.device(name))
            .transpose()?;
        if args.since.is_some() || args.select.is_some() {
            return fail("since and select go with scope worktrees.");
        }
        let limit = args.limit.unwrap_or(LIST_DEFAULT_ROWS);
        if args.scope.as_deref() == Some("stored") {
            // Only an explicit saved-session lookup waits for the named device.
            // Its open tabs may have reattached while the link was down.
            let mut refreshed = None;
            if let Some(Some(host)) = &mut device
                && host.state != DeviceState::Online
            {
                *host = self.reach(host.clone()).await?;
                refreshed = self.host.state().tabs(&caller.tab_id);
            }
            return self
                .list_stored(
                    caller,
                    refreshed.as_deref().unwrap_or(tabs),
                    &args,
                    device.as_ref(),
                    limit,
                )
                .await;
        }
        let opened: HashSet<String> = self
            .opened_by(&self.host.state(), &caller.tab_id, tabs)
            .into_iter()
            .collect();
        let query = args
            .query
            .as_deref()
            .filter(|query| !query.is_empty())
            .map(str::to_lowercase);
        let folder = args.folder.as_deref().filter(|folder| !folder.is_empty());
        let app = args.scope.as_deref() == Some("app") || device.is_some();
        let mine = args.mine == Some(true);
        let candidates: Vec<&ControlTab> = tabs
            .iter()
            .filter(|tab| {
                // Mine is every session the caller opened, in whichever window it went to.
                (app || mine || tab.here)
                    && match &device {
                        None => true,
                        Some(None) => tab.device.as_deref().is_none_or(str::is_empty),
                        Some(Some(device)) => tab.device.as_deref() == Some(device.id.as_str()),
                    }
                    && folder.is_none_or(|folder| worktrees::folder_matches(&tab.cwd, folder))
                    && (!mine || opened.contains(&tab.tab_id))
                    && query.as_ref().is_none_or(|query| {
                        !tab.hidden && tab.title.to_lowercase().contains(query.as_str())
                    })
            })
            .collect();
        let ports = session_ports(&candidates).await;
        let mut rows: Vec<Row> = join::all(
            candidates
                .iter()
                .map(|tab| {
                    join::boxed(self.list_row(caller, tab, &opened, &ports, folder.is_some()))
                })
                .collect(),
        )
        .await;
        // An unconfirmed tab must not confirm a guess about its title or folder.
        if query.is_some() || folder.is_some() {
            rows.retain(|row| row.id.is_some());
        }
        // Sessions open in a tab no window of this app holds: one this computer runs for a paired device, and a
        // paired host's open in its own window or in another device's tab there. Their rows show them from the same
        // summaries; a saved id reaches each through a view of the tab that holds it (`join`).
        if app && !mine {
            let state = self.host.state();
            for (summary, computer) in self.visible_elsewhere(&state, tabs, device.as_ref()).await {
                if folder.is_some_and(|folder| !worktrees::folder_matches(&summary.cwd, folder)) {
                    continue;
                }
                let title = summary
                    .title
                    .as_deref()
                    .filter(|title| !title.is_empty())
                    .or(summary.auto_title.as_deref());
                if let Some(query) = &query
                    && !title.unwrap_or("").to_lowercase().contains(query.as_str())
                {
                    continue;
                }
                let waiting = summary.ask.is_some();
                let running =
                    !waiting && matches!(summary.status, TabStatus::Running | TabStatus::Starting);
                let state_text = if waiting {
                    "waiting for the user's answer there".to_owned()
                } else if summary.status == TabStatus::Running {
                    if summary.settling {
                        "running (background work still going)".to_owned()
                    } else {
                        "running".to_owned()
                    }
                } else if summary.status == TabStatus::Ready {
                    "idle".to_owned()
                } else if let Some(message) = summary
                    .failure
                    .as_ref()
                    .and_then(|failure| failure.message.as_deref())
                    .filter(|message| !message.is_empty())
                {
                    format!(
                        "{}: {}",
                        summary.status.as_str(),
                        one_line(message, SUMMARY_CHARS)
                    )
                } else {
                    summary.status.as_str().to_owned()
                };
                let agents = running_agent_count(Some(&summary));
                let mut parts = vec![
                    Session(state_text),
                    Shared(format!("folder {}", summary.cwd)),
                ];
                if agents > 0 {
                    parts.push(Session(format!("{agents} subagent(s) running")));
                }
                let id = summary
                    .session_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .map_or_else(String::new, |id| format!(" (saved id {id})"));
                rows.push(Row {
                    id: summary.session_id,
                    kind: if waiting {
                        "waiting"
                    } else if running {
                        "running"
                    } else {
                        "idle"
                    },
                    line: ListLine {
                        head: format!(
                            "- {}{id} [{}]",
                            match title {
                                Some(title) if !title.is_empty() =>
                                    format!("\"{}\"", one_line(title, 80)),
                                _ => "(untitled)".to_owned(),
                            },
                            open_in_text(&computer, summary.open_for.as_deref()),
                        ),
                        details: parts,
                        ..Default::default()
                    },
                });
            }
        }
        let status = args.status.as_deref().filter(|status| !status.is_empty());
        let kept: Vec<&Row> = rows
            .iter()
            .filter(|row| status.is_none_or(|status| row.kind == status))
            .collect();
        let where_ = match &device {
            Some(Some(device)) => format!("on {}", device.name),
            Some(None) => "on this computer".to_owned(),
            None if app => "in this app (every window)".to_owned(),
            // Mine spans the windows: a worker opened from here can have gone to another one.
            None if mine => "you opened, in every window".to_owned(),
            None => "in this window".to_owned(),
        };
        let more = if kept.len() > limit {
            format!(
                "\n… {} more; narrow with folder, status, query or limit.",
                kept.len() - limit
            )
        } else {
            String::new()
        };
        let state = self.host.state();
        let elsewhere = tabs
            .iter()
            .filter(|tab| !tab.here && !(mine && opened.contains(&tab.tab_id)))
            .count();
        let away = if app {
            0
        } else {
            self.visible_elsewhere(&state, tabs, device.as_ref())
                .await
                .len()
        };
        let others = if app {
            String::new()
        } else {
            format!(
                "\n{}{}Saved sessions, closed ones too: scope stored.",
                if elsewhere > 0 {
                    format!("{elsewhere} more open in other windows (scope app). ")
                } else {
                    String::new()
                },
                if away > 0 {
                    format!(
                        "{away} more open in tabs this app does not hold, on this computer for a paired device or on a paired device (scope app). "
                    )
                } else {
                    String::new()
                }
            )
        };
        emit_sessions(
            kept.iter()
                .take(limit)
                .filter_map(|row| Some((row.id.as_deref()?, row.kind))),
        )?;
        let (common, shown) = list_text(kept.iter().take(limit).map(|row| &row.line));
        Ok(format!(
            "{} session{} {where_}{common}:\n{shown}{more}{others}\n{}",
            kept.len(),
            if kept.len() == 1 { "" } else { "s" },
            self.devices_line(&state)
        ))
    }

    /// One row of `momo_sessions`. `facts`: with those of its work (`work_facts`), when the caller asks of a folder.
    async fn list_row(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        opened: &HashSet<String>,
        ports: &HashMap<String, Vec<u16>>,
        facts: bool,
    ) -> Row {
        let mut marks: Vec<&str> = Vec::new();
        if tab.tab_id == caller.tab_id {
            marks.push("this session");
        }
        if opened.contains(&tab.tab_id) {
            marks.push("opened by you");
        }
        if !tab.here {
            marks.push("another window");
        }
        let marked = if marks.is_empty() {
            String::new()
        } else {
            format!(" [{}]", marks.join(", "))
        };
        if tab.hidden && tab.tab_id != caller.tab_id {
            return Row {
                id: None,
                kind: "idle",
                line: ListLine {
                    head: format!("- {} (hidden from agents by the user){marked}", tab.tab_id),
                    ..Default::default()
                },
            };
        }
        let Some(session) = self.session_snapshot(tab).await else {
            if let Some(link) = self.host.state().down_link(tab) {
                return Row {
                    id: None,
                    kind: "running",
                    line: ListLine {
                        head: format!("- {}{marked}\n  {}", tab.tab_id, link.down_line()),
                        ..Default::default()
                    },
                };
            }
            return Row {
                id: None,
                kind: "idle",
                line: ListLine {
                    head: format!("- {} (visibility not confirmed){marked}", tab.tab_id),
                    ..Default::default()
                },
            };
        };
        let pace = match tab.session_path.as_deref().filter(|path| !path.is_empty()) {
            Some(path) => self.pace_of(path, tab.device.as_deref()).await,
            None => None,
        };
        let state = self.host.state();
        let line = self.state_line(&state, tab, &session);
        let mut parts = vec![
            Session(self.with_pickup(&state, caller, tab, &session, &line)),
            Shared(format!("folder {}", tab.cwd)),
        ];
        if let Some(worktree) = &tab.worktree {
            parts.push(Session(format!("worktree {}", worktree.branch)));
        }
        if let Some(ports) = tab.process_tag.as_ref().and_then(|tag| ports.get(tag)) {
            let listed: Vec<String> = ports.iter().map(|port| format!(":{port}")).collect();
            parts.push(Session(format!("listening on {}", listed.join(", "))));
        }
        if let Some(name) = tab.device_name.as_deref().filter(|name| !name.is_empty()) {
            parts.push(Shared(format!("on {name}")));
        }
        if let Some(model) = session
            .state
            .as_ref()
            .and_then(|state| state.model.as_ref())
        {
            parts.push(Shared(format!("model {}/{}", model.provider, model.id)));
        }
        if session.subagents > 0 {
            parts.push(Session(format!(
                "{} subagent(s) running",
                session.subagents
            )));
        }
        if let Some(todos) = session
            .state
            .as_ref()
            .and_then(|state| todo_progress(&state.todo_phases))
        {
            parts.push(Session(todos));
        }
        if let Some(pace) = &pace {
            parts.push(Session(pace_short(pace)));
        }
        if facts
            && tab.device.is_none()
            && let Some(path) = tab.session_path.as_deref()
        {
            let messages = self.transcript(tab, true);
            parts.extend(
                self.work_facts(path, tab.user_touched, messages)
                    .await
                    .map(Session),
            );
        }
        // The saved id is the session's on every computer and across relaunches; the tab id is this app's, this launch.
        let saved = saved_id_of_path(tab.session_path.as_deref());
        let head = format!(
            "- {} {}{}{marked}",
            tab.tab_id,
            label(tab),
            saved.map_or_else(String::new, |saved| format!(" (saved id {saved})"))
        );
        let answer = session
            .last
            .as_deref()
            .filter(|last| !last.is_empty())
            .map_or_else(String::new, |last| {
                format!("\n  last answer: {}", one_line(last, SUMMARY_CHARS))
            });
        let working = tab.setup_pending
            || tab.resuming
            || match tab.status {
                TabStatus::Asleep => matches!(
                    tab.host_work(),
                    Some(StoredWork::Turn | StoredWork::Background)
                ),
                _ => {
                    tab.busy
                        || session.state.as_ref().is_some_and(|state| {
                            state.is_streaming || state.is_settled == Some(false)
                        })
                }
            };
        let kind = match SessionState::of(
            tab.status,
            working,
            waits(tab) || tab.host_work() == Some(StoredWork::Waiting),
        ) {
            SessionState::Blocked => "waiting",
            SessionState::Starting | SessionState::Working => "running",
            SessionState::Stopped if tab.resuming => "running",
            SessionState::Stopped | SessionState::Idle => "idle",
        };
        Row {
            id: Some(tab.tab_id.clone()),
            kind,
            line: ListLine {
                head,
                details: parts,
                answer,
            },
        }
    }

    /// `#listStored`.
    async fn list_stored(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        args: &ListArgs,
        device: Option<&Option<super::types::ControlDevice>>,
        limit: usize,
    ) -> R<String> {
        if args
            .status
            .as_deref()
            .is_some_and(|status| !status.is_empty())
        {
            return fail("status filters open sessions; leave it out with scope stored.");
        }
        let state = self.host.state();
        let opened: HashSet<String> = self
            .opened_by(&state, &caller.tab_id, tabs)
            .into_iter()
            .collect();
        let held: HashSet<&str> = tabs
            .iter()
            .filter(|tab| opened.contains(&tab.tab_id))
            .filter_map(|tab| tab.session_path.as_deref())
            .collect();
        let device_id = device
            .and_then(|device| device.as_ref())
            .map(|device| device.id.as_str());
        let query = args.query.as_deref();
        let folder = args.folder.as_deref().filter(|folder| !folder.is_empty());
        let mut rows: Vec<StoredSession> = self
            .over_link(LinkRead::Retry, device_id, || {
                self.host.stored_rows(device_id, query, true)
            })
            .await?
            .into_iter()
            .filter(|row| {
                folder.is_none_or(|folder| worktrees::folder_matches(&row.cwd, folder))
                    // Mine: open in a tab the caller opened, or a child of its whose tab closed (the same rule as a
                    // delete of its own needing no card).
                    && (args.mine != Some(true)
                        || held.contains(row.path.as_str())
                        || self.own_closed(&state, caller, row))
            })
            .collect();
        // Newest first; the sort is stable, as `Array.prototype.sort` is.
        rows.sort_by(|a, b| b.modified.cmp(&a.modified));
        {
            let mut mem = self.mem();
            for row in &rows {
                // A native Home is addressable through bot:<name> only. Do not
                // let its listing become an alternate send/reopen/delete path.
                if row.native_home() {
                    if mem
                        .stored
                        .get(&row.id)
                        .is_some_and(|old| old.device == row.device)
                    {
                        mem.stored.delete(&row.id);
                    }
                    continue;
                }
                mem.stored.set(&row.id, row.clone());
            }
        }
        let shown = &rows[..rows.len().min(limit)];
        let paces: Vec<Option<Pace>> = join::all(
            shown
                .iter()
                .map(|row| {
                    join::boxed(async move {
                        if row.hidden {
                            None
                        } else {
                            self.pace_of(&row.path, row.device.as_deref()).await
                        }
                    })
                })
                .collect(),
        )
        .await;
        let lines: Vec<ListLine> = join::all(
            shown
                .iter()
                .zip(&paces)
                .map(|(row, pace)| {
                    let own_closed = !row.hidden && self.own_closed(&state, caller, row);
                    join::boxed(async move {
                        if row.hidden {
                            return ListLine {
                                head: format!("- {} (hidden from agents by the user)", row.id),
                                ..Default::default()
                            };
                        }
                        let title = stored_title(row);
                        let live = self.live_tab(tabs, row);
                        let tab = live
                            .as_ref()
                            .map(|t| t.tab_id.as_str())
                            .or(row.tab_id.as_deref());
                        let action =
                            super::text::stored_action(row, tab, &caller.tab_id, own_closed);
                        let elsewhere =
                            open_elsewhere_text(row, self.stored_step(row).await.as_deref());
                        let open = match (tab, elsewhere.is_empty()) {
                            (_, false) => format!("; {elsewhere}"),
                            (Some(tab_id), true) => format!("; open in tab {tab_id}"),
                            (None, true) => String::new(),
                        };
                        let hit = row
                            .snippet
                            .as_deref()
                            .filter(|snippet| !snippet.is_empty())
                            .map_or_else(String::new, |snippet| {
                                format!("\n  match: {}", one_line(snippet, SUMMARY_CHARS))
                            });
                        // Before `changed`: the row ends with when it changed and where it is open, as every reader of it
                        // expects.
                        let pace = pace
                            .as_ref()
                            .map_or_else(String::new, |pace| format!("; {}", pace_short(pace)));
                        let facts = if folder.is_some() && row.device.is_none() {
                            let messages =
                                async { self.host.stored_messages(row).await.unwrap_or_default() };
                            self.work_facts(&row.path, false, messages).await
                        } else {
                            None
                        };
                        let facts = facts.map_or_else(String::new, |facts| format!("; {facts}"));
                        ListLine {
                            head: format!("- {} \"{}\"", row.id, one_line(&title, 80)),
                            details: vec![
                                Shared(format!("folder {}", row.cwd)),
                                Shared(action),
                                Session(format!(
                                    "{} message(s); {}{facts}{pace}; changed {}{open}{hit}",
                                    row.messages, row.status, row.modified,
                                )),
                            ],
                            ..Default::default()
                        }
                    })
                })
                .collect(),
        )
        .await;
        emit_sessions(
            shown
                .iter()
                .filter(|row| !row.hidden)
                .map(|row| (row.id.as_str(), row.status.as_str())),
        )?;
        let where_ = match device {
            Some(Some(device)) => format!("saved on {}", device.name),
            _ => "saved on this computer".to_owned(),
        };
        let more = if rows.len() > limit {
            format!(
                "\n… {} more; narrow with folder, query or limit.",
                rows.len() - limit
            )
        } else {
            String::new()
        };
        let (common, shown) = list_text(lines.iter());
        Ok(format!(
            "{} session{} {where_}{}{common}:\n{shown}{more}\n{}",
            rows.len(),
            if rows.len() == 1 { "" } else { "s" },
            args.query
                .as_deref()
                .filter(|query| !query.is_empty())
                .map_or_else(String::new, |query| format!(" matching \"{query}\"")),
            self.devices_line(&self.host.state())
        ))
    }

    /// `#storedStep`: the tool call a saved session runs in a tab elsewhere (its turn's `current_step`, from the saved
    /// transcript).
    async fn stored_step(&self, row: &StoredSession) -> Option<String> {
        if row.elsewhere.as_ref().and_then(|open| open.work) != Some(super::types::StoredWork::Turn)
        {
            return None;
        }
        let messages = self.host.stored_messages(row).await.unwrap_or_default();
        current_step(&messages)
    }

    /// `#currentRow`: `row` as its computer lists it now (kept for the next lookup); the row itself when that list
    /// cannot be read.
    pub(in crate::agentctl::service) async fn current_row(
        &self,
        row: &StoredSession,
    ) -> StoredSession {
        let rows = self
            .host
            .stored(row.device.as_deref(), None)
            .await
            .unwrap_or_default();
        let Some(now) = rows.into_iter().find(|entry| entry.path == row.path) else {
            return row.clone();
        };
        self.mem().stored.set(&now.id, now.clone());
        now
    }

    pub(super) fn needs_confirmation(tab: &ControlTab) -> bool {
        tab.device.is_some()
            || tab.native_handle.is_some()
            || tab
                .backend
                .is_some_and(|backend| backend != crate::agent::BackendId::Omp)
            || tab
                .session_path
                .as_deref()
                .is_some_and(|path| path.starts_with("momo-journal:"))
    }

    /// `#sessionSummary`.
    async fn session_summary(
        &self,
        caller: &ControlTab,
        tab: &ControlTab,
        per_answer: usize,
        waiting: bool,
    ) -> R<Summary> {
        self.refuse_hidden(tab, caller)?;
        let mode = if waiting {
            LinkRead::Retry
        } else {
            LinkRead::Once
        };
        let mut session = match self.checked_session_state(tab, mode).await {
            Ok(session) => session,
            Err(VisibilityFailure::Unconfirmed(_)) if waiting && tab.device.is_some() => {
                return Ok(Summary {
                    settled: false,
                    text: format!(
                        "[{}]: waiting for the host to confirm visibility.",
                        tab.tab_id
                    ),
                });
            }
            Err(error) => return Err(error.into()),
        };
        let state = self.host.state();
        let line = self.state_line(&state, tab, &session);
        // An asleep tab here on a session its paired host runs: settled as that host's tab is.
        let host_work = tab.host_work();
        let settled = match host_work {
            Some(work) => matches!(work, StoredWork::Idle | StoredWork::Waiting),
            None => {
                line == "idle" || line.starts_with("stopped") || line.starts_with("not started")
            }
        };
        let todos = session
            .state
            .as_ref()
            .and_then(|state| todo_progress(&state.todo_phases));
        let hint = if waits(tab) {
            " It needs an answer: momo_session_answer, or tell the user."
        } else {
            ""
        };
        let mut last = session.last.clone().filter(|last| !last.is_empty());
        let path = tab.session_path.as_deref().filter(|path| !path.is_empty());
        if !tab.status.is_up()
            && settled
            && last.is_none()
            && (path.is_some() || Self::needs_confirmation(tab))
        {
            let Some(path) = path else {
                return fail("The owner could not confirm visibility without a saved session.");
            };
            let (messages, _, _) = self.stored_read(mode, &self.tab_row(tab, path)).await?;
            last = transcript_ending(&messages)
                .last
                .filter(|last| !last.is_empty());
            session.last.clone_from(&last);
        }
        let body = match last.as_deref() {
            Some(last) => cut(last, per_answer),
            None => "(no answer yet)".to_owned(),
        };
        let pace = match tab.session_path.as_deref().filter(|path| !path.is_empty()) {
            Some(path) => self.pace_of(path, tab.device.as_deref()).await,
            None => None,
        };
        let state = self.host.state();
        Ok(Summary {
            settled: settled || waits(tab),
            text: format!(
                "{} [{}]: {}.{}{hint}\n{}Last answer:\n{body}",
                label(tab),
                tab.tab_id,
                self.with_pickup(&state, caller, tab, &session, &line),
                todos.map_or_else(String::new, |todos| format!(" {todos}.")),
                pace.map_or_else(String::new, |pace| format!("{}\n", pace_short(&pace)))
            ),
        })
    }

    /// `momo_session_result` (`#result`). `several`: `sessions` was given.
    pub(in crate::agentctl::service) async fn result(
        &self,
        caller: &ControlTab,
        targets: Vec<Target>,
        args: ResultArgs,
        several: bool,
    ) -> R<String> {
        let seconds = args.timeout_seconds.unwrap_or(RESULT_WAIT_DEFAULT_SECONDS);
        let deadline = Instant::now() + Duration::from_secs(seconds);
        let per_answer = if several {
            RESULT_TABLE_ANSWER_CHARS
        } else {
            RESULT_MAX_CHARS
        };
        // A saved session no tab holds is finished as its file says; it is read once.
        let mut reads = Vec::new();
        for target in &targets {
            let Target::Stored(row) = target else {
                continue;
            };
            if row.hidden {
                return fail("The user hid a session you asked about from other agents.");
            }
            reads.push(join::boxed(async move {
                let source = self.native_history_row(LinkRead::Retry, row).await?;
                let history = source.as_ref().unwrap_or(row);
                let (messages, pace) = tokio::join!(
                    self.over_link(LinkRead::Retry, row.device.as_deref(), || self
                        .host
                        .stored_messages(history)),
                    self.pace_of(&row.path, row.device.as_deref())
                );
                let messages = messages?;
                let last = transcript_ending(&messages).last;
                let where_ = format!(
                    "saved{}, not open in any tab",
                    row.device_name
                        .as_deref()
                        .filter(|name| !name.is_empty())
                        .map_or_else(String::new, |name| format!(" on {name}"))
                );
                Ok::<_, super::fail::Fail>((
                    row.id.clone(),
                    Summary {
                        settled: true,
                        text: format!(
                            "\"{}\" [{}]: {where_}.\n{}Last answer:\n{}",
                            one_line(&stored_title(row), 80),
                            row.id,
                            pace.map_or_else(String::new, |pace| format!(
                                "{}\n",
                                pace_short(&pace)
                            )),
                            match last.as_deref().filter(|last| !last.is_empty()) {
                                Some(last) => cut(last, per_answer),
                                None => "(no answer)".to_owned(),
                            }
                        ),
                    },
                ))
            }));
        }
        let saved: HashMap<String, Summary> = join::all(reads)
            .await
            .into_iter()
            .collect::<R<Vec<_>>>()?
            .into_iter()
            .collect();
        let ids: Vec<String> = targets
            .iter()
            .map(|target| match target {
                Target::Tab(tab) => tab.tab_id.clone(),
                Target::Stored(row) => row.id.clone(),
            })
            .collect();
        // Inside a blocking wait main owns, the caller cannot read a steer until the call returns: it says so to a
        // sender (`block`), and the wait ends when a message reaches the caller (`arrivals`).
        let _blocked = (args.wait == Some(true)).then(|| self.block(&caller.tab_id));
        self.result_until(
            caller, &targets, &ids, &saved, &args, seconds, deadline, per_answer,
        )
        .await
    }

    /// `#resultUntil`.
    #[allow(clippy::too_many_arguments)]
    async fn result_until(
        &self,
        caller: &ControlTab,
        targets: &[Target],
        ids: &[String],
        saved: &HashMap<String, Summary>,
        args: &ResultArgs,
        seconds: u64,
        deadline: Instant,
        per_answer: usize,
    ) -> R<String> {
        let waiting = args.wait == Some(true);
        let arrived_before = self.arrivals(&caller.tab_id);
        loop {
            // Created before the state is read: an arrival from here on wakes the pause below.
            let arrived = self.arrived.notified();
            let tabs = self.host.state().tabs(&caller.tab_id);
            let current: Vec<Option<Target>> = targets
                .iter()
                .map(|target| match target {
                    Target::Tab(tab) => tabs
                        .as_ref()
                        .and_then(|tabs| tabs.iter().find(|entry| entry.tab_id == tab.tab_id))
                        .map(|tab| Target::Tab(Box::new(tab.clone()))),
                    Target::Stored(_) => Some(target.clone()),
                })
                .collect();
            if let Some(gone) = current.iter().position(Option::is_none)
                && let Target::Tab(tab) = &targets[gone]
            {
                return fail(format!("{} was closed while you waited.", label(tab)));
            }
            let summaries: Vec<Summary> = join::all(
                current
                    .iter()
                    .zip(ids)
                    .map(|(target, id)| {
                        join::boxed(async move {
                            match target {
                                Some(Target::Tab(tab)) => {
                                    self.session_summary(caller, tab, per_answer, waiting).await
                                }
                                _ => Ok(saved.get(id).cloned().unwrap_or(Summary {
                                    settled: true,
                                    text: String::new(),
                                })),
                            }
                        })
                    })
                    .collect(),
            )
            .await
            .into_iter()
            .collect::<R<Vec<_>>>()?;
            let done = summaries.iter().filter(|summary| summary.settled).count();
            let ready = if args.until.as_deref() == Some("any") {
                done > 0
            } else {
                done == summaries.len()
            };
            let timed_out = Instant::now() >= deadline;
            // A steer or report reached the waiting session: the call ends so it is read at its next step.
            let woken =
                waiting && !ready && !timed_out && self.arrivals(&caller.tab_id) > arrived_before;
            if !waiting || ready || timed_out || woken {
                // A saved answer can have waited behind another tab. Its original
                // visibility is not permission to release it or mark its siblings collected.
                for target in targets {
                    if let Target::Stored(row) = target {
                        self.stored_shows(row).await?;
                    }
                }
                // The opener has the answer now: the session may close once its work landed.
                {
                    let mut mem = self.mem();
                    for (summary, target) in summaries.iter().zip(&current) {
                        if let (true, Some(Target::Tab(tab))) = (summary.settled, target) {
                            mem.collected.insert(tab.tab_id.clone());
                        }
                    }
                }
                let note = if woken {
                    format!(
                        "Returned early: a message reached you while you waited (a steer or a report), so you read it at your next step. {done}/{} finished so far; call momo_session_result again to keep waiting.\n",
                        summaries.len()
                    )
                } else if waiting && timed_out && !ready {
                    format!(
                        "Still running after waiting {seconds} s ({done}/{} finished).\n",
                        summaries.len()
                    )
                } else {
                    String::new()
                };
                return Ok(format!(
                    "{note}{}",
                    summaries
                        .iter()
                        .map(|summary| summary.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n\n")
                ));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            tokio::select! {
                () = self.host.next_change(
                    left.as_millis().min(u128::from(self.tuning.poll_ms)) as u64
                ) => {}
                () = arrived => {}
            }
        }
    }

    /// A forward read of a paired tab whose computer is offline or connecting, or whose link reconnects: the
    /// `disconnected` page at once (the cursor back as given, nothing read), never a wait for the link to come back
    /// nor a failed read. None: the read goes the usual way (any refusal included).
    pub(in crate::agentctl::service) async fn away_page(
        &self,
        tabs: &[ControlTab],
        args: &ReadArgs,
        caller: &ControlTab,
    ) -> R<Option<String>> {
        let Some(after) = args.after.as_deref() else {
            return Ok(None);
        };
        after_of(args)?;
        let Ok(found) = self.find(tabs, &args.session, None).await else {
            return Ok(None);
        };
        let Some(super::types::Target::Tab(tab)) = found.target else {
            return Ok(None);
        };
        let Some(device) = tab.device.as_deref() else {
            return Ok(None);
        };
        let away = self
            .host
            .state()
            .device(device)
            .is_some_and(|device| device.state != super::types::DeviceState::Online);
        if tab.tab_id == caller.tab_id || !(away || follow::link_down(&tab)) {
            return Ok(None);
        }
        // Nobody calls: a hidden session is hidden from every caller, offline or not.
        let nobody = ControlTab {
            tab_id: String::new(),
            ..(*tab).clone()
        };
        self.refuse_hidden(&tab, &nobody)?;
        Ok(Some(follow::disconnected(&tab, after)))
    }

    /// `momo_session_read` of an open session (`#read`).
    pub(in crate::agentctl::service) async fn read(
        &self,
        target: &ControlTab,
        args: &ReadArgs,
    ) -> R<String> {
        // Nobody calls: a hidden session is hidden from every caller.
        let nobody = ControlTab {
            tab_id: String::new(),
            ..target.clone()
        };
        self.refuse_hidden(target, &nobody)?;
        let after = after_of(args)?;
        if after.is_some() {
            // The link to a paired tab's computer is down: nothing can be read or vouched for now, and that is no exit.
            if follow::link_down(target) {
                return Ok(follow::disconnected(
                    target,
                    args.after.as_deref().unwrap_or("end"),
                ));
            }
            // A sleeping native tab is checked against its host's agent list in
            // native_history_row, using the journal reference the host lists.
            let saved_native = !target.status.is_up()
                && target.session_path.as_deref().is_some_and(|path| {
                    native_history_ref(
                        path,
                        super::work::effective_native_handle(target, path).as_ref(),
                    )
                    .is_some()
                });
            if !saved_native {
                self.host_shows(target).await?;
            }
        }
        if !target.status.is_up() {
            // A tab with no omp (deferred after a relaunch, asleep): its saved file on the computer it runs on
            // answers, and nothing starts it.
            if let Some(path) = target
                .session_path
                .as_deref()
                .filter(|path| !path.is_empty())
            {
                let row = self.tab_row(target, path);
                return match &after {
                    Some(cursor) => self.follow_stored(&row, args, cursor, Some(target)).await,
                    None => self.read_stored(&row, args).await,
                };
            }
            return fail(format!(
                "{} has not started; there is no transcript to read yet.",
                label(target)
            ));
        }
        if let Some(cursor) = &after {
            return self.follow_live(target, args, cursor).await;
        }
        let limit = args.limit.unwrap_or(READ_DEFAULT_MESSAGES);
        let ask = |cursor: Option<&str>| {
            let command = match cursor {
                Some(cursor) if !cursor.is_empty() => {
                    json!({ "type": "get_transcript_page", "cursor": cursor, "limit": limit })
                }
                _ => json!({ "type": "get_transcript_page", "fromEnd": true, "limit": limit }),
            };
            self.transcript_command(LinkRead::Retry, target, command)
        };
        let mut response = ask(args.before.as_deref()).await?;
        // A cursor names a page of the transcript as it was: one more message since makes it stale
        // (`stale_cursor`), and the index a saved read returned is none of a live tab's. The newest page answers
        // instead of a failure.
        let restarted = !response.success && args.before.is_some();
        if restarted {
            response = ask(None).await?;
        }
        let data = response_data(&response, "Reading the transcript")?;
        let Some(page) = transcript_page(&data) else {
            return fail("The transcript page came back empty.");
        };
        self.mem().collected.insert(target.tab_id.clone());
        Ok(render_page(
            &label(target),
            &target.tab_id,
            &page.messages,
            page.total_messages,
            page.prev_cursor.as_deref(),
            restarted
                .then(|| stale_cursor_note(args.before.as_deref()))
                .as_deref(),
        ))
    }

    /// `momo_session_read` of a saved session (`#readStored`): paged from its end; the cursor is the index of the
    /// page's first message. The header says where it is open as the stored list does, read again now: a listed row
    /// says only what was true then. A cursor that is no index of this transcript (past its end, or the cursor a read
    /// of its open tab returned) restarts from the newest page.
    pub(in crate::agentctl::service) async fn read_stored(
        &self,
        row: &StoredSession,
        args: &ReadArgs,
    ) -> R<String> {
        if let Some(cursor) = after_of(args)? {
            return self.follow_stored(row, args, &cursor, None).await;
        }
        let (messages, _, open) = self.stored_read(LinkRead::Retry, row).await?;
        let limit = args.limit.unwrap_or(READ_DEFAULT_MESSAGES);
        let asked: Option<f64> = args
            .before
            .as_deref()
            .filter(|before| !before.is_empty() && before.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|before| before.parse().ok());
        let restarted = args.before.is_some()
            && match asked {
                None => true,
                Some(asked) => asked > messages.len() as f64,
            };
        let end = match asked {
            Some(asked) if !restarted => asked as usize,
            _ => messages.len(),
        };
        let start = end.saturating_sub(limit);
        let title = format!(
            "\"{}\" (saved{}, {open})",
            one_line(&stored_title(row), 80),
            row.device_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .map_or_else(String::new, |name| format!(" on {name}"))
        );
        let prev = (start > 0).then(|| number(start as f64));
        Ok(render_page(
            &title,
            &row.id,
            &messages[start..end],
            messages.len(),
            prev.as_deref(),
            restarted
                .then(|| stale_cursor_note(args.before.as_deref()))
                .as_deref(),
        ))
    }

    /// One `get_transcript_page` of an open tab, over the link when a paired device runs it.
    pub(in crate::agentctl::service) async fn transcript_command(
        &self,
        mode: LinkRead,
        target: &ControlTab,
        command: serde_json::Value,
    ) -> R<super::types::RpcResponse> {
        // A paired tab's page is read only while its host still says the tab holds the session the agent was let see
        // and that its user has not hidden it since (`forAgentsSession`, checked by the host as it reads). The host
        // says it checked (`forAgentsVerified`); an older host that ignores the field says nothing, and its page is
        // never handed on (fail closed).
        let mut command = command;
        let mut expected = None;
        if target.device.is_some() && command["type"] == "get_transcript_page" {
            let Some(path) = target.session_path.as_deref().filter(|p| !p.is_empty()) else {
                return fail("The owner could not confirm visibility without a saved session.");
            };
            command["forAgentsSession"] = serde_json::Value::String(path.to_owned());
            expected = Some(path.to_owned());
        }
        let command = &command;
        let response = self
            .over_link(mode, target.device.as_deref(), move || {
                let command = command.clone();
                async move {
                    let response = self
                        .host
                        .command(&target.tab_id, &command, Deadline::Ms(30_000))
                        .await?;
                    if !response.success && response.code.as_deref() == Some("remote_offline") {
                        return Err(super::fail::Fail::other(format!(
                            "[remote_offline] {}",
                            response.error.as_deref().unwrap_or("undefined")
                        )));
                    }
                    Ok(response)
                }
            })
            .await?;
        if let Some(path) = &expected
            && response.success
            && response.for_agents_verified.as_deref() != Some(path.as_str())
        {
            return fail(
                "The computer this tab runs on did not confirm that agents may still read this session (it may run an older momo); nothing was read. Update momo there and read again.",
            );
        }
        Ok(response)
    }

    /// Resolve a retained native id for reading only. Ask the owner for the
    /// agent list so a hidden provider id also hides its journal alias.
    async fn native_history_row(
        &self,
        mode: LinkRead,
        row: &StoredSession,
    ) -> R<Option<StoredSession>> {
        let Some(path) = native_history_ref(&row.path, row.native_handle.as_ref()) else {
            return Ok(None);
        };
        let device = row.device.as_deref();
        let rows = self
            .over_link(mode, device, || self.host.stored_rows(device, None, true))
            .await?;
        let Some(mut current) = rows
            .into_iter()
            .find(|r| r.path == path && r.bot_chat_id.is_none())
        else {
            return fail("This session is not among those agents may see now.");
        };
        if current.hidden {
            return fail("The user hid this session from other agents.");
        }
        if row.tab_id.is_some() {
            current.tab_id.clone_from(&row.tab_id);
        }
        Ok(Some(current))
    }

    /// A saved session's messages, the row as the list says it is now, and where it is open. Refuses a hidden one.
    pub(in crate::agentctl::service) async fn stored_read(
        &self,
        mode: LinkRead,
        row: &StoredSession,
    ) -> R<(Vec<super::types::AgentMessage>, StoredSession, String)> {
        if row.hidden {
            return fail("The user hid this session from other agents.");
        }
        let source = self.native_history_row(mode, row).await?;
        let row = source.as_ref().unwrap_or(row);
        let (messages, now) = tokio::join!(
            self.over_link(mode, row.device.as_deref(), || self
                .host
                .stored_messages(row)),
            async {
                if source.is_some() || row.tab_id.is_some() {
                    row.clone()
                } else {
                    self.current_row(row).await
                }
            }
        );
        let messages = messages?;
        // The row a closed tab's id resolved to says what was true when it closed; the list says what is true now.
        if now.hidden {
            return fail("The user hid this session from other agents.");
        }
        let open = match &now.tab_id {
            Some(tab_id) => format!("open in tab {tab_id}"),
            None => {
                let step = if now.elsewhere.as_ref().and_then(|open| open.work)
                    == Some(super::types::StoredWork::Turn)
                {
                    current_step(&messages)
                } else {
                    None
                };
                let text = open_elsewhere_text(&now, step.as_deref());
                if text.is_empty() {
                    "not open".to_owned()
                } else {
                    text
                }
            }
        };
        Ok((messages, now, open))
    }
}

/// The forward cursor a read asks for; `before` and `after` page in opposite directions and never go together.
fn after_of(args: &ReadArgs) -> R<Option<follow::Cursor>> {
    let Some(after) = args.after.as_deref() else {
        return Ok(None);
    };
    if args.before.is_some() {
        return fail(
            "Pass before or after, not both: before pages back from a cursor, after reads forward from one.",
        );
    }
    follow::parse_cursor(after).map(Some)
}

/// The TCP ports each of `tabs`' processes on this computer listen on, by process tag, ascending. A scan that fails
/// or takes longer than `PORTS_TIMEOUT_MS` leaves every row without ports: they never hold the list back.
async fn session_ports(tabs: &[&ControlTab]) -> HashMap<String, Vec<u16>> {
    let tags: Vec<String> = tabs
        .iter()
        .filter_map(|tab| tab.process_tag.clone())
        .collect();
    if tags.is_empty() {
        return HashMap::new();
    }
    let omps: Vec<u32> = tabs.iter().filter_map(|tab| tab.omp_pid).collect();
    let scanned = crate::procs::listeners(
        crate::procs::SESSION_TAG_ENV,
        &tags,
        Some(crate::procs::STOCK_WORKER_ARG),
        &omps,
        PORTS_TIMEOUT_MS,
        crate::server::Scope::detached(),
    );
    let Ok(Ok(listeners)) =
        tokio::time::timeout(Duration::from_millis(PORTS_TIMEOUT_MS), scanned).await
    else {
        return HashMap::new();
    };
    let mut ports: HashMap<String, Vec<u16>> = HashMap::new();
    for listener in listeners {
        ports
            .entry(listener.tag)
            .or_default()
            .extend(listener.ports);
    }
    for found in ports.values_mut() {
        found.sort_unstable();
        found.dedup();
    }
    ports
}

#[cfg(test)]
#[tokio::test]
async fn common_list_fields_come_only_from_the_visible_page() {
    use super::tests::{message_state, port_for, rig_with_port, session_tab};

    let folder = "/work/mobile/demo";
    let mut tabs = Vec::new();
    let mut stored = Vec::new();
    for (id, cwd) in [
        ("a", folder),
        ("b", folder),
        ("h", "/private"),
        ("c", folder),
        ("d", "/elsewhere"),
    ] {
        let mut tab = session_tab(id, &format!("/s/test_{id}.jsonl"));
        tab["cwd"] = json!(cwd);
        tab["hidden"] = json!(id == "h");
        tabs.push(tab);
        stored.push(json!({"id":id,"path":format!("/s/test_{id}.jsonl"),"cwd":cwd,"title":id,"hidden":id=="h","status":"complete"}));
    }
    let (control, _) = rig_with_port(
        port_for(message_state(tabs)),
        Default::default(),
        &Default::default(),
        Default::default(),
        move |method, args| {
            Ok(match method {
                "args.parse" => json!({"ok":true,"args":args["args"]}),
                "command" if args["command"]["type"] == "get_state" => {
                    json!({"success":true,"data":{"model":{"provider":"example","id":"model"}}})
                }
                "command" => {
                    json!({"success":true,"data":{"text":"Never remove folder /work/mobile/demo from this answer."}})
                }
                "stored" => json!(stored),
                _ => Value::Null,
            })
        },
    );
    for scope in ["app", "stored"] {
        let list = |limit| {
            control.run(
                "a",
                "momo_sessions",
                json!({"scope":scope,"limit":limit}),
                None,
            )
        };
        let page = list(4).await;
        let (heading, body) = page.text.split_once('\n').unwrap();
        assert!(
            heading.contains("visible rows: folder /work/mobile/demo"),
            "{}",
            page.text
        );
        assert!(body.contains("- h (hidden from agents by the user)"));
        assert!(!body.contains("/private") && !body.contains("/elsewhere"));
        if scope == "app" {
            assert!(heading.contains("model example/model"));
            assert_eq!(
                body.matches("Never remove folder /work/mobile/demo from this answer.")
                    .count(),
                3
            );
            assert!(
                body.contains("(saved id a) [this session]") && body.contains("[opened by you]")
            );
            assert!(!body.contains("model example/model"));
        } else {
            assert!(!body.contains(folder));
        }
        let all = list(5).await;
        assert!(!all.text.lines().next().unwrap().contains("folder "));
        assert!(all.text.contains("folder /elsewhere"));
        assert!(!all.text.contains("/private"));
    }
    control.host.port().close();
}
