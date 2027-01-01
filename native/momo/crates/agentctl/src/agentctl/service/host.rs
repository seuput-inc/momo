//! The seam to main: `AgentControlHost` (`service.ts`) over one `Port<HostState>` (`crate::ports`).
//!
//! - Every **synchronous read** of the TypeScript host is a lookup in `HostState`, main's snapshot (3a's pattern):
//!   main pushes it when it observes a change and every answer carries it. A step that read several of them in one
//!   synchronous block reads ONE `Arc<HostState>` (`Host::state()`) for the whole block.
//! - The desktop services in `host_services` run in process. Remaining methods over main are asks, and synchronous effects
//!   (`start`, `setTask`, `view`, `reviewChanged`, `recordClosed`) are tells.
//! - `observe` is `Port::changes()`: a waiter sees every snapshot main pushed, in order (`Host::wait_for`), not only
//!   the latest, so a state that held between two of main's steps is still seen.

use crate::relock::RelockRw;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use super::fail::{Fail, R, SavedFolder};
use super::types::{
    AgentMessage, BranchEvidence, BranchFacts, ClosedChild, ControlDevice, ControlTab,
    LandingFacts, MergeOutcome, OpenElsewhere, RpcCommand, RpcResponse, SafeRemoval,
    ScheduleCreated, ScheduleDraft, SchedulesState, SessionSummary, SpawnRequest, Spawned,
    StoredSession, StoredWork, TabStatus, Tool, WorktreeRef, WorktreeRemoval,
};
use crate::agentctl::app::AppState;
use crate::agentctl::journal::Clock;
use crate::agentctl::journal::attachments::{AttachedSet, AttachmentStore, LandedCache};
use crate::agentctl::journal::mail_outbox::{MailAnswer, MailOutbox, OutboxMail, Registration};
use crate::agentctl::rules::mail::{DeliveryFailure, MailDelivery, REPORT_CONFLICT};
use crate::close_turn::AutoCloseTurn;
use crate::ports::Port;

#[path = "host_prefs.rs"]
mod host_prefs;
#[path = "host_services.rs"]
mod host_services;
pub use host_services::Services;
#[path = "host_tabs.rs"]
mod host_tabs;

/// The code of a spawn main refused because the worker would start on another backend than the one checked for it.
pub const BACKEND_CHANGED: &str = "backend_changed";

tokio::task_local! {
    /// The session the running operation is for (`for_session`).
    static SESSION: SessionPin;
}

/// The session an operation chose: a tab, and the conversation it held then. A tab can go on in another conversation
/// at any await, so main compares this in the same step in which it acts on the tab.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPin {
    #[serde(skip)]
    tab_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<u64>,
}

impl ControlTab {
    pub fn pin(&self) -> SessionPin {
        SessionPin {
            tab_id: self.tab_id.clone(),
            session_path: self.session_path.clone().filter(|path| !path.is_empty()),
            device: self.device.clone().filter(|device| !device.is_empty()),
            generation: self.session_generation,
        }
    }
}

impl SessionPin {
    /// Whether `tab`, as main lists it now, still holds the session. An account switch or a CLI naming its new
    /// conversation changes the path and keeps the generation; only a host that sends none is judged by the path.
    pub fn held_by(&self, tab: &ControlTab) -> bool {
        let now = tab.pin();
        now.tab_id == self.tab_id
            && now.device == self.device
            && match (self.generation, now.generation) {
                (Some(then), Some(now)) => then == now,
                _ => {
                    self.session_path
                        .as_deref()
                        .is_none_or(crate::agent::journal::is_pending_native_id)
                        || now.session_path == self.session_path
                }
            }
    }
}

/// Runs `job` for the one session `pin` names: every command, mail, marker read, close and delete it sends to that
/// tab says so (`expected`), and main refuses it (`moved`) once the tab went on in another session. A spawned task
/// is outside it.
///
/// The job is boxed: the callers' futures are large already, and one held inside another costs that much stack again.
pub fn for_session<T>(pin: SessionPin, job: impl Future<Output = T>) -> impl Future<Output = T> {
    SESSION.scope(pin, Box::pin(job))
}

/// Main refused a step because its tab went on in another session: it did nothing.
pub fn moved(error: &Fail) -> bool {
    error.has_code("target_changed") || error.has_code("session_changed")
}

fn pin_of(tab_id: &str) -> Option<SessionPin> {
    SESSION
        .try_with(Clone::clone)
        .ok()
        .filter(|pin| pin.tab_id == tab_id)
}

/// `args` of an ask about `tab_id`, with the session it is for.
pub(super) fn expecting(tab_id: &str, mut args: Value) -> Value {
    if let Some(pin) = pin_of(tab_id) {
        args["expected"] = json!(pin);
    }
    args
}

/// The tab that opened this session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Parent {
    pub caller_tab_id: String,
}

/// One tombstone of a deleted session (`deletedSessions().at`), by its file and computer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeletedPath {
    pub path: String,
    #[serde(default)]
    pub device: Option<String>,
    pub at: f64,
}

/// Wire representation of [`Tombstones`], converted into [`Tombstones`] so local canonical path
/// keys are precomputed once on insert/deserialization for O(1) lookups.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawTombstones {
    by_path: Vec<DeletedPath>,
    by_id: HashMap<String, f64>,
    local_by_id: Option<HashMap<String, f64>>,
}

/// The tombstones (`deleted-sessions.ts`): by file and computer, by saved id across all devices,
/// and by saved id strictly on this computer (`local_by_id`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawTombstones", rename_all = "camelCase")]
pub struct Tombstones {
    pub by_path: Vec<DeletedPath>,
    pub by_id: HashMap<String, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_by_id: Option<HashMap<String, f64>>,
    #[serde(skip)]
    local_canonical_by_path: HashMap<String, f64>,
    /// A legacy snapshot may omit local ids. Some(at) is the first local deletion,
    /// None an id only a peer deleted. Complete snapshots need no fallback entries.
    #[serde(skip)]
    local_id_fallback: HashMap<String, Option<f64>>,
}

impl Tombstones {
    pub fn new(
        by_path: Vec<DeletedPath>,
        by_id: HashMap<String, f64>,
        local_by_id: Option<HashMap<String, f64>>,
    ) -> Self {
        let mut local_canonical_by_path = HashMap::new();
        let mut local_id_fallback = HashMap::new();
        for entry in &by_path {
            if let Some(id) = saved_session_id(&entry.path)
                && local_by_id
                    .as_ref()
                    .is_none_or(|local| entry.device.is_none() && !local.contains_key(id))
            {
                let at = local_id_fallback.entry(id.to_owned()).or_insert(None);
                if entry.device.is_none() {
                    at.get_or_insert(entry.at);
                }
            }
            if entry.device.is_none() {
                let key = canonical_local_path_key(&entry.path);
                local_canonical_by_path
                    .entry(key)
                    .and_modify(|at| {
                        if entry.at > *at {
                            *at = entry.at;
                        }
                    })
                    .or_insert(entry.at);
            }
        }
        Self {
            by_path,
            by_id,
            local_by_id,
            local_canonical_by_path,
            local_id_fallback,
        }
    }
}

impl From<RawTombstones> for Tombstones {
    fn from(raw: RawTombstones) -> Self {
        Self::new(raw.by_path, raw.by_id, raw.local_by_id)
    }
}

impl Tombstones {
    /// The profile's record as the core keeps it (`sessions::deleted`), read as main's snapshot arrives: the core owns
    /// the tombstones, so main no longer copies them into every snapshot.
    pub fn of_record() -> Self {
        let entries = crate::sessions::deleted::list()
            .into_iter()
            .filter_map(|entry| serde_json::from_value(entry).ok())
            .collect();
        Self::of_entries(entries)
    }

    /// Every tombstone by file and computer, and by saved id (stock names a session file `<time>_<session id>.jsonl`):
    /// across computers, and of this one alone. The oldest tombstone of an id names it.
    pub fn of_entries(by_path: Vec<DeletedPath>) -> Self {
        let mut by_id = HashMap::new();
        let mut local_by_id = HashMap::new();
        for entry in &by_path {
            let Some(id) = saved_session_id(&entry.path) else {
                continue;
            };
            by_id.entry(id.to_owned()).or_insert(entry.at);
            if entry.device.as_deref().is_none_or(str::is_empty) {
                local_by_id.entry(id.to_owned()).or_insert(entry.at);
            }
        }
        Self::new(by_path, by_id, Some(local_by_id))
    }
}

/// `summaryWork`: what a session does now, by its summary (the one rows read); None before its omp is up.
pub fn summary_work(summary: &SessionSummary) -> Option<StoredWork> {
    if summary.ask.is_some() {
        return Some(StoredWork::Waiting);
    }
    match summary.status {
        TabStatus::Running if summary.settling => Some(StoredWork::Background),
        TabStatus::Running => Some(StoredWork::Turn),
        TabStatus::Ready => Some(StoredWork::Idle),
        _ => None,
    }
}

/// The paired device a summarized session's tab runs for (`openFor`); None for that computer's own window.
fn holder_of(summary: &SessionSummary) -> Option<String> {
    summary.open_for.clone().filter(|holder| !holder.is_empty())
}

/// One saved session as main's index (or a paired host's) lists it (`stored`), before the core decides what a search
/// keeps and where a row no tab here holds is open. `hidden` (hidden from agents there, or by this computer's sidebar),
/// `tabId` (the tab here holding it) and `snippet` (the search's excerpt) are main's reads of the same moment.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ListedSession {
    pub id: String,
    pub path: String,
    pub title: Option<String>,
    pub first_message: String,
    pub cwd: String,
    pub bot_chat_id: Option<String>,
    pub history_only: bool,
    /// A paired host's name as main names it on its tabs; absent: the snapshot's device list names it.
    pub device_name: Option<String>,
    pub modified: String,
    pub message_count: usize,
    pub status: String,
    pub hidden: bool,
    pub held_on_host: bool,
    pub tab_id: Option<String>,
    pub snippet: Option<String>,
}

/// One standing-in tab of a process calling over the control socket (`outsideCaller`): main names only its title and
/// folder; it is always ready, idle and asks nothing.
#[derive(Deserialize)]
struct OutsideCallerWire {
    #[serde(default)]
    title: String,
    #[serde(default)]
    cwd: String,
}

fn outside_callers<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<String, ControlTab>, D::Error> {
    let wire = HashMap::<String, OutsideCallerWire>::deserialize(deserializer)?;
    wire.into_iter()
        .map(|(id, caller)| {
            let tab = json!({
                "tabId": id, "title": caller.title, "cwd": caller.cwd, "status": "ready", "busy": false,
                "asks": [], "hidden": false,
            });
            serde_json::from_value(tab)
                .map(|tab| (id, tab))
                .map_err(serde::de::Error::custom)
        })
        .collect()
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Hosted {
    tab: ControlTab,
    window: String,
    opener: Option<String>,
    #[serde(default)]
    peers: Vec<String>,
}

/// What main's synchronous reads came to at the moment it pushed (`AgentControlHost`'s sync methods), completed by
/// the core with what it owns or derives (`Deserialize` below): the tombstones, and where an asleep tab's session runs
/// on its paired host.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", default)]
pub struct HostState {
    pub(crate) hosted: Option<Vec<Hosted>>,
    #[serde(deserialize_with = "host_tabs::observed")]
    pub(crate) observed: Option<Vec<Hosted>>,
    pub(crate) prefs_file: Option<String>,
    /// `enabled()`: Settings › Tools & extensions switch.
    pub enabled: bool,
    /// `fullEnabled()`.
    pub full_enabled: bool,
    /// `approveEnabled()`.
    pub approve_enabled: bool,
    /// `manageEnabled()`.
    pub manage_enabled: bool,
    /// `devices()`: the paired hosts.
    pub devices: Vec<ControlDevice>,
    /// `closedChildren()`, newest last.
    pub closed_children: Vec<ClosedChild>,
    /// `tabs(caller)`: every open tab of this app once, in the pool's order, without `here`.
    pub tabs: Vec<ControlTab>,
    /// Each open tab's window (any stable key): `here` and the caller's-window-first order come from the caller's.
    pub window_of: HashMap<String, String>,
    /// `outsideCaller(id)`: the stand-in tab of each process calling over the control socket, never listed in `tabs`.
    #[serde(deserialize_with = "outside_callers")]
    pub outside_callers: HashMap<String, ControlTab>,
    /// The window an outside caller acts through (`outsideWindow`); None: none open, its calls are refused.
    pub outside_window: Option<String>,
    /// `parentOf(tabId)`.
    pub parents: HashMap<String, Parent>,
    /// `checkoutPeers(tabId)`.
    pub checkout_peers: HashMap<String, Vec<String>>,
    /// `summaries(device)`: this computer's under `""`, each paired host's under its id; absent for a host offline or
    /// too old to send them.
    pub summaries: HashMap<String, Vec<SessionSummary>>,
    /// `deletedAt(...)`: the core's own record (`Tombstones::of_record`) unless the snapshot names them.
    #[serde(default = "Tombstones::of_record")]
    pub deleted: Tombstones,
    /// `schedules(device)` is not null: the computers that have a Schedules service (`""` = this one).
    pub schedule_devices: HashSet<String>,
    /// `text(key, params)`: the templates of the current language by the key `host.text` takes (`stopTitle`, ...).
    pub texts: HashMap<String, String>,
    /// What `appPorts` reads synchronously: `manage` is the raw `agentControlManage` preference (not merged with full
    /// control, as `manageEnabled()` is), `full` the raw `agentControlFull`, `korean` the app's language, `sidebar`.
    /// `device(caller)` and `callerTitle(caller)` are lookups in `tabs` and `outside_callers`.
    pub app: AppState,
}

/// Collect the per-tab facts once when a snapshot arrives. Every reader of this revision gets the
/// same window, opener and peer indexes. Older snapshots already carry those indexes.
impl<'de> Deserialize<'de> for HostState {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut state = Self::deserialize(deserializer)?;
        if let Some(rows) = state.observed.take().or_else(|| state.hosted.take()) {
            state.tabs.clear();
            state.parents.clear();
            state.window_of.clear();
            state.checkout_peers.clear();
            for row in rows {
                let id = &row.tab.tab_id;
                state.window_of.insert(id.clone(), row.window);
                if let Some(caller_tab_id) = row.opener {
                    state.parents.insert(id.clone(), Parent { caller_tab_id });
                }
                if !row.peers.is_empty() {
                    state.checkout_peers.insert(id.clone(), row.peers);
                }
                state.tabs.push(row.tab);
            }
        }
        if let Some(file) = state.prefs_file.take() {
            host_prefs::apply(&mut state, &file)
                .map_err(|err| serde::de::Error::custom(err.message))?;
            state.prefs_file = Some(file);
        }
        // Where an asleep tab's session runs on its paired host, from that host's summaries in the same snapshot.
        let opens: Vec<Option<OpenElsewhere>> = state
            .tabs
            .iter()
            .map(|tab| state.host_open_of(tab))
            .collect();
        for (tab, open) in state.tabs.iter_mut().zip(opens) {
            tab.host_open = open;
        }
        Ok(state)
    }
}

/// `fillText` (`src/shared/fill-text.ts`): `{name}` replaced by its parameter; a count-like parameter also fills
/// `{<name>Plural}` (`{plural}` for `count`) with "" for 1 and "s" otherwise, unless the caller gave that slot.
pub fn fill_text(template: &str, params: &HashMap<String, String>) -> String {
    let mut filled: HashMap<String, String> = params.clone();
    for (name, value) in params {
        let slot = if name == "count" {
            "plural".to_owned()
        } else {
            format!("{name}Plural")
        };
        if params.contains_key(&slot) {
            continue;
        }
        let text = super::js::trim(value);
        if !text.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let stripped: String = text
            .chars()
            .filter(|c| !(*c == ',' || super::js::is_space(*c) || *c == '\''))
            .collect();
        let one = stripped.parse::<f64>().is_ok_and(|n| n == 1.0);
        filled.insert(slot, if one { "" } else { "s" }.to_owned());
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let name_len = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        if name_len > 0 && after[name_len..].starts_with('}') {
            match filled.get(&after[..name_len]) {
                Some(value) => out.push_str(value),
                None => out.push_str(&rest[open..open + name_len + 2]),
            }
            rest = &after[name_len + 1..];
        } else {
            out.push('{');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

impl HostState {
    /// `tabs(callerTabId)`: every open tab, the caller's window first (`here`), None when the calling tab is gone.
    /// An outside caller has no tab: it acts through `outside_window`, and none open refuses it.
    pub fn tabs(&self, caller: &str) -> Option<Vec<ControlTab>> {
        let window = if self.tabs.iter().any(|tab| tab.tab_id == caller) {
            self.window_of.get(caller)
        } else if self.outside_callers.contains_key(caller) {
            Some(self.outside_window.as_ref()?)
        } else {
            return None;
        };
        let mut first = Vec::new();
        let mut rest = Vec::new();
        for tab in &self.tabs {
            let mut tab = tab.clone();
            tab.here = window.is_some() && self.window_of.get(&tab.tab_id) == window;
            if tab.here {
                first.push(tab);
            } else {
                rest.push(tab);
            }
        }
        first.append(&mut rest);
        Some(first)
    }

    /// `outsideCaller(id)`.
    pub fn outside_caller(&self, id: &str) -> Option<ControlTab> {
        self.outside_callers.get(id).cloned()
    }

    /// `parentOf(tabId)`.
    pub fn parent_of(&self, tab_id: &str) -> Option<&str> {
        self.parents
            .get(tab_id)
            .map(|parent| parent.caller_tab_id.as_str())
    }

    /// `checkoutPeers(tabId)`.
    pub fn checkout_peers(&self, tab_id: &str) -> &[String] {
        self.checkout_peers.get(tab_id).map_or(&[], Vec::as_slice)
    }

    /// `summaries(device)`: this computer's when `device` is None.
    pub fn summaries(&self, device: Option<&str>) -> &[SessionSummary] {
        self.summaries
            .get(device.unwrap_or(""))
            .map_or(&[], Vec::as_slice)
    }

    /// `summaryOf(tab)`: the row of the tab's session on the computer that runs it.
    pub fn summary_of(&self, tab: &ControlTab) -> Option<&SessionSummary> {
        let key = tab
            .session_path
            .clone()
            .unwrap_or_else(|| format!("tab:{}", tab.tab_id));
        self.summaries(tab.device.as_deref())
            .iter()
            .find(|summary| summary.session_path == key)
    }

    /// Whether main holds `device`'s summaries at all: none for a paired host offline or too old to send them.
    pub fn summaries_known(&self, device: Option<&str>) -> bool {
        self.summaries.contains_key(device.unwrap_or(""))
    }

    /// A tab here a relaunch restored and nobody showed since (`asleep`) runs no omp, yet its paired host may run the
    /// session in a tab of its own: who holds it there and what that tab does, from the host's summary every row reads.
    fn host_open_of(&self, tab: &ControlTab) -> Option<OpenElsewhere> {
        if tab.status != TabStatus::Asleep {
            return None;
        }
        let device = tab.device.as_deref().filter(|device| !device.is_empty())?;
        let path = tab
            .session_path
            .as_deref()
            .filter(|path| !path.is_empty())?;
        let summary = self
            .summaries(Some(device))
            .iter()
            .find(|summary| summary.session_path == path)?;
        let work = summary_work(summary)?;
        Some(OpenElsewhere {
            holder: holder_of(summary),
            work: Some(work),
        })
    }

    /// `stored(device, query)`'s rows as the tools read them: a search (`query`) keeps the rows whose content matched
    /// (`snippet`) or whose title or first message names it, never one hidden from agents (a hit would tell what it
    /// holds); a row no tab here holds says where it is open, from the summaries of the computer it runs on: on a
    /// paired host its own list (`heldOnHost`) and its summaries, here a tab this computer runs for a paired device.
    pub fn stored_rows(
        &self,
        device: Option<&str>,
        query: Option<&str>,
        rows: Vec<ListedSession>,
    ) -> Vec<StoredSession> {
        let device = device.filter(|device| !device.is_empty());
        let needle = query.map(str::to_lowercase);
        let searched = query.is_some_and(|query| !query.is_empty());
        let summaries = self.summaries(device);
        let known = self.summaries_known(device);
        let device_name = device.map(|id| {
            self.device(id)
                .map_or_else(|| id.to_owned(), |link| link.name.clone())
        });
        let elsewhere = |row: &ListedSession, tab: Option<&str>| -> Option<OpenElsewhere> {
            // A local view of a paired session is already identified by its tab here.
            if device.is_some() && tab.is_some() {
                return None;
            }
            let summary = summaries.iter().find(|summary| {
                summary.session_path == row.path
                    && tab.is_none_or(|id| summary.tab_id == id && summary.is_hosted())
            });
            if device.is_some() {
                if !row.held_on_host && summary.is_none() {
                    return None;
                }
                let work = match summary {
                    Some(summary) => summary_work(summary),
                    None => known.then_some(StoredWork::Idle),
                };
                return Some(OpenElsewhere {
                    holder: summary.and_then(holder_of),
                    work,
                });
            }
            let summary = summary?;
            Some(OpenElsewhere {
                holder: Some(holder_of(summary)?),
                work: summary_work(summary),
            })
        };
        rows.into_iter()
            .filter_map(|row| {
                if searched {
                    let named = needle.as_deref().is_some_and(|needle| {
                        format!(
                            "{} {}",
                            row.title.as_deref().unwrap_or(""),
                            row.first_message
                        )
                        .to_lowercase()
                        .contains(needle)
                    });
                    if row.hidden || (row.snippet.is_none() && !named) {
                        return None;
                    }
                }
                let tab_id = row.tab_id.clone().filter(|tab| !tab.is_empty());
                // Keep the internal owner id for routing. A device's hosted tab
                // is presented by its current holder, never by a synthetic tab id.
                let open = elsewhere(&row, tab_id.as_deref());
                // Local desktop control can read a WSL copy but cannot launch its host.
                let history_only =
                    row.history_only || (device.is_none() && row.path.starts_with("momo-wsl:"));
                Some(StoredSession {
                    native_handle: None,
                    id: row.id,
                    path: row.path,
                    title: row.title.unwrap_or_default(),
                    first_message: row.first_message,
                    cwd: row.cwd,
                    bot_chat_id: row.bot_chat_id.filter(|id| !id.is_empty()),
                    history_only,
                    modified: row.modified,
                    messages: row.message_count,
                    status: row.status,
                    hidden: row.hidden,
                    device: device.map(str::to_owned),
                    device_name: device
                        .and(row.device_name.filter(|name| !name.is_empty()))
                        .or_else(|| device_name.clone()),
                    tab_id,
                    elsewhere: open,
                    snippet: row.snippet.filter(|snippet| !snippet.is_empty()),
                })
            })
            .collect()
    }

    /// `deletedAt({path, device})`.
    /// A tombstone of this computer names its file as node's `path.resolve` spelled it (`deleted-sessions.ts`
    /// `keyOf`), and local comparisons normalize symlink aliases (e.g. macOS `/var` vs `/private/var`),
    /// dot-segments, and Windows drive/path case via the precomputed canonical key map (O(1) lookup);
    /// a paired device's path is compared as it came.
    pub fn deleted_at_path(&self, path: &str, device: Option<&str>) -> Option<f64> {
        match device {
            Some(_) => self
                .deleted
                .by_path
                .iter()
                .find(|entry| entry.device.as_deref() == device && entry.path == path)
                .map(|entry| entry.at),
            // Resolving an alias may stat several ancestors for each missing file. There
            // can be no local match in a fresh profile or one with only peer deletions.
            None if self.deleted.local_canonical_by_path.is_empty() => None,
            None => self
                .deleted
                .local_canonical_by_path
                .get(&canonical_local_path_key(path))
                .copied(),
        }
    }

    /// `deletedAt({id})`.
    pub fn deleted_at_id(&self, id: &str) -> Option<f64> {
        self.deleted.by_id.get(id).copied()
    }

    /// `deletedAt({id})` scoped strictly to THIS computer (never matching a remote/paired host's deletion).
    pub fn deleted_local_id(&self, id: &str) -> Option<f64> {
        if let Some(at) = self.deleted.local_id_fallback.get(id) {
            return *at;
        }
        self.deleted
            .local_by_id
            .as_ref()
            .unwrap_or(&self.deleted.by_id)
            .get(id)
            .copied()
    }

    /// `schedules(device)` is not null.
    pub fn has_schedules(&self, device: Option<&str>) -> bool {
        self.schedule_devices.contains(device.unwrap_or(""))
    }

    /// `host.text(key, params)`: the template of `key` in the person's language, filled as `fillText` does.
    pub fn text(&self, key: &str, params: &[(&str, &str)]) -> String {
        let template = self.texts.get(key).map_or(key, String::as_str);
        let params: HashMap<String, String> = params
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        fill_text(template, &params)
    }

    /// `devices().find(device => device.id === id)`.
    pub fn device(&self, id: &str) -> Option<&ControlDevice> {
        self.devices.iter().find(|device| device.id == id)
    }
}

/// Which optional methods of the TypeScript host exist (fixed when the service is opened).
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Caps {
    pub services: Services,
    pub review_changed: bool,
    pub session_pace: bool,
    pub sent_marks: bool,
    pub app_ports: bool,
}

/// How long a command is waited for (`command`'s `timeoutMs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deadline {
    /// The RPC client's own default.
    Default,
    Ms(u64),
    /// No time limit (`NO_DEADLINE`).
    None,
}

#[derive(Serialize)]
struct ParseArgs<'a> {
    tool: &'static str,
    args: &'a Value,
    loose: bool,
}

#[derive(Deserialize)]
struct PartialSchedule {
    action: String,
    fields: HashMap<String, bool>,
}

#[derive(Deserialize)]
struct ParsedArgs {
    ok: bool,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    error: String,
    schedule: Option<PartialSchedule>,
}

/// The desktop holds tab admission on its own thread. Dropping the sender also
/// releases the claim on cancellation, without leaving a token in a registry.
pub type BotFolderClaim = tokio::sync::watch::Sender<()>;
pub type ClaimResponse =
    std::pin::Pin<Box<dyn Future<Output = Result<BotFolderClaim, crate::server::Fault>> + Send>>;
type ClaimBotFolders = fn(String, Option<String>) -> ClaimResponse;

/// A typed wrapper over the port: main's snapshot, its asks and its tells.
#[derive(Clone)]
pub struct Host {
    port: super::desktop::HostPort,
    claim_folders: Arc<std::sync::OnceLock<ClaimBotFolders>>,
    caps: Caps,
    /// Accepted reports wait here until the receiver's journal holds them (`mail-outbox`); None keeps none.
    outbox: Option<(Arc<MailOutbox>, Clock)>,
    /// The bytes of what the outboxes' messages carry, by content (`journal/attachments.rs`).
    pub(super) attachments: Arc<AttachmentStore>,
    /// The paths files landed at on each computer today, so the same bytes are put there once.
    pub(super) landed: Arc<LandedCache>,
    /// What each sender was told about a delivery that cannot go (once each).
    pub(super) troubled: Arc<std::sync::Mutex<HashSet<String>>>,
    /// `Date.now()`.
    pub(super) clock: Clock,
    /// Session files of paused bots' chats on this computer: a report to one is kept, never handed over, until the bot
    /// is resumed (`journal/bots.rs`; the service keeps this in step with the registry).
    pub held: Arc<std::sync::RwLock<HashSet<String>>>,
}

impl Host {
    pub fn new(port: Arc<Port<HostState>>, caps: Caps) -> Host {
        Host {
            port: super::desktop::HostPort::new(port),
            claim_folders: Arc::default(),
            caps,
            outbox: None,
            attachments: Arc::new(AttachmentStore::new(None)),
            landed: Arc::new(LandedCache::default()),
            troubled: Arc::default(),
            clock: crate::agentctl::journal::system_clock(),
            held: Arc::default(),
        }
    }

    /// `Date.now()` for what the host stamps (a test fixes it).
    pub fn with_clock(mut self, clock: Clock) -> Host {
        self.clock = clock;
        self
    }

    /// The attachments the outboxes still owe are kept in `store`.
    pub fn with_attachments(mut self, store: Arc<AttachmentStore>) -> Host {
        self.attachments = store;
        self
    }

    /// This host keeps every report it hands to a tab until the receiver's journal holds it.
    pub fn with_outbox(mut self, outbox: Arc<MailOutbox>, clock: Clock) -> Host {
        self.outbox = Some((outbox, clock));
        self
    }

    pub fn outbox(&self) -> Option<&Arc<MailOutbox>> {
        self.outbox.as_ref().map(|(outbox, _)| outbox)
    }

    /// Whether a report to `session_path` (on `device`) is held: a paused bot's chat on this computer.
    pub fn holds(&self, session_path: &str, device: Option<&str>) -> bool {
        device.is_none() && self.held.reread().contains(session_path)
    }

    pub fn set_bot_folder_claim(&self, claim: ClaimBotFolders) {
        self.claim_folders.set(claim).expect("one desktop pool");
    }

    pub(super) async fn claim_bot_folders(
        &self,
        from: &str,
        to: Option<&str>,
    ) -> R<Option<BotFolderClaim>> {
        if let Some(claim) = self.claim_folders.get() {
            return claim(from.to_owned(), to.map(str::to_owned))
                .await
                .map(Some)
                .map_err(|error| Fail::Tool(error.message));
        }
        if self.port.id() == super::desktop::PORT {
            return Err(Fail::Tool("This computer's tabs are still opening.".into()));
        }
        // An isolated agent-control service has no local desktop pool.
        Ok(None)
    }

    pub fn port(&self) -> &super::desktop::HostPort {
        &self.port
    }

    pub fn caps(&self) -> Caps {
        self.caps
    }

    /// Main's state as main last said it: take it once for a block that read several things synchronously.
    pub fn state(&self) -> Arc<HostState> {
        self.port.state()
    }

    /// Main's state now (one ask): what a step reads after a wait on the core's own clock.
    pub async fn fresh(&self) -> R<Arc<HostState>> {
        Ok(self.port.fresh().await?)
    }

    /// `#nextChange(ms)`: resolves on the next snapshot main pushes, or after `ms` (then with a fresh read).
    pub async fn next_change(&self, ms: u64) {
        let mut changes = self.port.changes();
        tokio::select! {
            _ = changes.recv() => {}
            () = tokio::time::sleep(Duration::from_millis(ms)) => {
                let _ = self.port.fresh().await;
            }
        }
    }

    /// Looks at main's state now and at every snapshot main pushes after it, in order, until `look` finds something
    /// or `ms` pass (None: no limit; then main's fresh state is read once more). A state that held only between two
    /// pushes is seen.
    pub async fn wait_for<T>(
        &self,
        ms: Option<u64>,
        mut look: impl FnMut(&HostState) -> Option<T>,
    ) -> Option<T> {
        let mut changes = self.port.changes();
        if let Some(found) = look(&self.port.state()) {
            return Some(found);
        }
        let deadline = ms.map(|ms| tokio::time::Instant::now() + Duration::from_millis(ms));
        loop {
            let next = match deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, changes.recv()).await.ok(),
                None => Some(changes.recv().await),
            };
            match next {
                Some(Some(state)) => {
                    if let Some(found) = look(&state) {
                        return Some(found);
                    }
                }
                // The port closed.
                Some(None) => return None,
                None => {
                    let fresh = self.port.fresh().await.ok()?;
                    return look(&fresh);
                }
            }
        }
    }

    // ---- asks ---------------------------------------------------------------------------------------------------

    pub(super) async fn ask<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        args: Value,
    ) -> R<T> {
        Ok(self.port.ask(method, &args).await?)
    }

    /// Zod and JavaScript's string coercions run in main. Schedule action checks follow every
    /// continuable field error, before the caller is resolved or a schedule is touched.
    pub async fn parse_args(&self, tool: Tool, args: &Value, loose: bool) -> R<Value> {
        let request = ParseArgs {
            tool: tool.name(),
            args,
            loose,
        };
        let answer: ParsedArgs = self.port.ask("args.parse", &request).await?;
        let mut issues = answer.error;
        if tool == Tool::Schedule {
            let issue = |message: &str| {
                if !issues.is_empty() {
                    issues.push_str("; ");
                }
                issues.push_str(message);
            };
            if answer.ok {
                let action = answer.args["action"].as_str().unwrap_or("");
                super::schedules::action_issues(
                    action,
                    |key| answer.args.get(key).map(|value| value.as_str() != Some("")),
                    issue,
                );
            } else if let Some(partial) = answer.schedule {
                super::schedules::action_issues(
                    &partial.action,
                    |key| partial.fields.get(key).copied(),
                    issue,
                );
            }
        }
        if answer.ok && issues.is_empty() {
            Ok(answer.args)
        } else if matches!(
            tool,
            Tool::HomeSearch | Tool::HomeRead | Tool::HomeLinks | Tool::HomePropose
        ) || tool == Tool::Recall && args.get("include_home").is_some()
        {
            Err(Fail::Tool(super::home_repo::failure(
                momo_services::home_repo::AgentDenial::Arguments.into(),
            )))
        } else if issues.is_empty() {
            Err(Fail::Tool("invalid arguments".to_owned()))
        } else if loose {
            Err(Fail::Tool(format!(
                "Invalid arguments for {}: {issues}",
                tool.name()
            )))
        } else {
            Err(Fail::Tool(format!("Invalid arguments: {issues}")))
        }
    }

    /// `mail(tabId, content, details, delivery)`: one report into a session. A queued aside is journaled at the
    /// receiver's next step boundary (or when a quit disposes it); a killed omp loses it, and one restarting cannot
    /// take it at all. So it is kept before it is sent, until the receiver's journal holds it, and sent again to
    /// whatever omp holds the receiver's session next. A caller outside Momo has no session: its report goes to
    /// its event stream, and nothing is kept.
    pub async fn mail(
        &self,
        tab_id: &str,
        content: &str,
        details: &Value,
        delivery: MailDelivery,
    ) -> R<()> {
        self.mail_attached(tab_id, content, details, delivery, None)
            .await
    }

    /// `mail` with what the report carries: its pictures go inline (read from the attachment store), its files are
    /// named in the text. The entry kept names them, so a redelivery brings them again.
    pub async fn mail_attached(
        &self,
        tab_id: &str,
        content: &str,
        details: &Value,
        delivery: MailDelivery,
        attached: Option<&AttachedSet>,
    ) -> R<()> {
        self.mail_held(tab_id, content, details, delivery, attached, None)
            .await
            .map(|_| ())
            .map_err(|failure| failure.error)
    }

    /// `mail_attached`, answering whether the receiver's bridge already held that id (`{duplicate}`): a report its
    /// sender re-ran after a relaunch, which this launch's mailbox has never seen, is then no second delivery.
    pub async fn mail_held(
        &self,
        tab_id: &str,
        content: &str,
        details: &Value,
        delivery: MailDelivery,
        attached: Option<&AttachedSet>,
        report_key: Option<&str>,
    ) -> Result<bool, DeliveryFailure<Fail>> {
        let images = self.stored_images(attached).await?;
        // Kept and sent for one session: the one the caller chose, else the one the tab holds now.
        let now = self
            .state()
            .tabs
            .iter()
            .find(|t| t.tab_id == tab_id)
            .cloned();
        let pin = match (pin_of(tab_id), now) {
            (Some(pin), Some(tab)) if !pin.held_by(&tab) => {
                return Err(Fail::Other {
                    message: "The receiver went on in another session.".to_owned(),
                    code: Some("target_changed".to_owned()),
                }
                .into());
            }
            (Some(pin), _) => Some(pin),
            (None, tab) => tab.as_ref().map(ControlTab::pin),
        };
        let mut registration = Registration::New;
        let kept = self.outbox.as_ref().and_then(|(outbox, clock)| {
            let id = details.get("id")?.as_str()?;
            let state = self.state();
            let tab = state.tabs.iter().find(|tab| tab.tab_id == tab_id)?;
            // The reporting session, told when this cannot be delivered with its attachments.
            let from = details.get("from").and_then(Value::as_str);
            let worker = from.and_then(|from| state.tabs.iter().find(|tab| tab.tab_id == from));
            let sender = from.map(|from| match worker {
                Some(tab) => (
                    tab.session_path
                        .clone()
                        .filter(|p| !p.is_empty())
                        .unwrap_or_else(|| from.to_owned()),
                    tab.device.clone().filter(|d| !d.is_empty()),
                ),
                None => (from.to_owned(), None),
            });
            registration = outbox.register_report(
                OutboxMail {
                    id: id.to_owned(),
                    session_path: tab.session_path.clone().filter(|path| !path.is_empty())?,
                    device: tab.device.clone().filter(|device| !device.is_empty()),
                    from: sender.as_ref().map(|(path, _)| path.clone()),
                    from_device: sender.as_ref().and_then(|(_, device)| device.clone()),
                    content: content.to_owned(),
                    details: details.clone(),
                    delivery,
                    attachments: attached.cloned(),
                    attachments_corrupt: false,
                    at: clock(),
                },
                report_key,
                worker.map_or(&[][..], |tab| tab.former_ids.as_slice()),
            );
            Some((
                outbox,
                id.to_owned(),
                tab.session_path.clone(),
                tab.device.clone(),
            ))
        });
        match registration {
            Registration::Conflict => {
                return Err(Fail::other(REPORT_CONFLICT).into());
            }
            Registration::Settled => return Ok(true),
            _ => {}
        }
        // Paused chats wait for resume. A sleeping receiver has no lane until it
        // starts again. In both cases the outbox hands over the same id later.
        if let Some((_, _, Some(path), device)) = &kept
            && (self.holds(path, device.as_deref()) || self.start_for_mail(tab_id, delivery))
        {
            return Ok(false);
        }
        let send = Box::pin(async {
            if let Registration::Retry(mail) = &registration {
                self.send_done_versions(tab_id, mail, &images, None).await
            } else {
                self.send_mail_with(tab_id, content, details, delivery, &images)
                    .await
            }
        });
        let answer = match pin {
            Some(pin) => for_session(pin, send).await,
            None => send.await,
        }
        .map_err(|error| DeliveryFailure {
            kept: kept.is_some() && !error.message().ends_with(REPORT_CONFLICT),
            error,
        })?;
        let held = answer.as_ref().is_some_and(|answer| answer.duplicate);
        if let (Some((outbox, id, _, _)), Some(answer)) = (kept, answer) {
            if answer.duplicate && answer.journaled {
                outbox.settle(&id);
            } else if details["kind"] == "done" && matches!(registration, Registration::New) {
                outbox.confirm_done(&id, (content, details), (content, details));
            }
        }
        Ok(held)
    }

    /// Start an asleep receiver only for a queued message that calls for a turn.
    pub(super) fn start_for_mail(&self, tab_id: &str, delivery: MailDelivery) -> bool {
        if delivery.trigger_turn
            && self
                .state()
                .tabs
                .iter()
                .any(|tab| tab.tab_id == tab_id && tab.status == TabStatus::Asleep)
        {
            self.start(tab_id);
            return true;
        }
        false
    }

    /// The session `session_path` in the tab `tab_id` that was found holding it. A holder main has not listed yet is
    /// named by the path alone.
    pub fn pin_at(&self, tab_id: &str, session_path: &str, device: Option<&str>) -> SessionPin {
        let device = device.filter(|device| !device.is_empty());
        self.state()
            .tabs
            .iter()
            .find(|tab| tab.tab_id == tab_id)
            .map(ControlTab::pin)
            .filter(|pin| {
                pin.session_path.as_deref() == Some(session_path) && pin.device.as_deref() == device
            })
            .unwrap_or_else(|| SessionPin {
                tab_id: tab_id.to_owned(),
                session_path: Some(session_path.to_owned()),
                device: device.map(str::to_owned),
                generation: None,
            })
    }

    /// One report to a tab's omp; the bridge's answer (`{duplicate, journaled}` for an id it already holds or queued).
    pub async fn send_mail(
        &self,
        tab_id: &str,
        content: &str,
        details: &Value,
        delivery: MailDelivery,
    ) -> R<Option<MailAnswer>> {
        self.send_mail_with(tab_id, content, details, delivery, &[])
            .await
    }

    /// `send_mail` with pictures: stock's custom message content is then the text and its image blocks.
    pub async fn send_mail_with(
        &self,
        tab_id: &str,
        content: &str,
        details: &Value,
        delivery: MailDelivery,
        images: &[Value],
    ) -> R<Option<MailAnswer>> {
        let content = if images.is_empty() {
            json!(content)
        } else {
            let mut blocks = vec![json!({ "type": "text", "text": content })];
            blocks.extend(images.iter().cloned());
            Value::Array(blocks)
        };
        let args = json!({ "tabId": tab_id, "content": content, "details": details, "delivery": delivery.to_json() });
        let answer: Value = self.ask("mail", expecting(tab_id, args)).await?;
        Ok(answer.is_object().then(|| MailAnswer {
            duplicate: answer.get("duplicate").and_then(Value::as_bool) == Some(true),
            journaled: answer.get("journaled").and_then(Value::as_bool) == Some(true)
                && answer.get("itemSession") == details.get("itemSession"),
        }))
    }

    /// The paired host checks reach and returns its Home, including the native resume handle
    /// when available. Only the requested computer can own the returned session.
    pub async fn bot_home(&self, device: &str, name: &str, from_bot: bool) -> R<StoredSession> {
        let mut params = json!({ "name": name });
        if from_bot {
            params["fromBot"] = Value::Bool(true);
        }
        let answer: Value = if self.native_services() {
            self.peer(device, "host.bots.home", params, None).await?
        } else {
            params["device"] = device.into();
            self.ask("botHome", params).await?
        };
        let invalid = || Fail::other("The paired computer did not name the bot's home chat.");
        let path = answer["path"]
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or_else(invalid)?;
        let native_handle: Option<crate::agent::ResumeHandle> =
            serde_json::from_value(answer["resumeHandle"].clone()).map_err(|_| invalid())?;
        if native_handle
            .as_ref()
            .is_some_and(|h| h.native_id != path || h.is_worker())
        {
            return Err(invalid());
        }
        Ok(StoredSession {
            path: path.to_owned(),
            title: answer["name"].as_str().unwrap_or(name).to_owned(),
            device: Some(device.to_owned()),
            native_handle,
            ..StoredSession::default()
        })
    }

    /// `botsCommand {device, request}`: the owner's change to a bot or item of paired host `device`, which that host
    /// makes (`host.bots.command`); it answers its copy after it (`{version, state, refused?}`), or the file asked for.
    pub async fn bots_on(&self, device: &str, request: &Value) -> R<Value> {
        if self.native_services() {
            // An item answer reaches its bot's chat on the host before the host replies.
            return self
                .peer(
                    device,
                    "host.bots.command",
                    json!({"request":request}),
                    Some(60_000),
                )
                .await;
        }
        self.ask(
            "botsCommand",
            json!({ "device": device, "request": request }),
        )
        .await
    }

    /// What one reply through a bot's connector posts with, for that post only, never kept or told: `slack` (the
    /// app's bot token) and `linear` (the tracker account with its header) from the core's vault; `github` (main's gh
    /// runner and home) as `connectorCredential {service, account}` of main.
    pub async fn connector_credential(&self, service: &str, account: &str) -> R<Value> {
        // A Slack app's token and a Linear account are the core's own (`routines::accounts`, #408).
        if let Some(credential) = crate::routines::accounts::connector_credential(service, account)
        {
            return credential.map_err(|fault| Fail::other(fault.message));
        }
        self.ask(
            "connectorCredential",
            json!({ "service": service, "account": account }),
        )
        .await
    }

    /// `botsRoomPostTo {device, post}`: one of this computer's bots posted in a group of paired device `device`, which
    /// main hands to that device's connection (`host.bots.roomPost`). False: the device is not connected.
    pub async fn room_post_to(&self, device: &str, post: &Value) -> R<bool> {
        let answer: Value = self
            .ask("botsRoomPostTo", json!({ "device": device, "post": post }))
            .await?;
        Ok(answer.get("sent").and_then(Value::as_bool) == Some(true))
    }

    /// `botsReviewCharge {device, room, item, question}`: a bot here is asked in the group `room` for paired device
    /// `device`'s bot, one request of that device's for today: about its question `question` on `item`, or about its post
    /// (`asked_admitted`). The same one is charged once. The answer is why it may not, when that device has none left.
    pub async fn review_charge(
        &self,
        device: &str,
        room: &str,
        item: &str,
        question: u64,
    ) -> R<Option<String>> {
        let asked = json!({
            "device": device, "room": room, "item": item, "question": question,
        });
        let answer: Value = self.ask("botsReviewCharge", asked).await?;
        Ok(answer["refused"].as_str().map(str::to_owned))
    }

    /// `setOpener {tabId, openerTabId}`: `openerTabId` becomes `tabId`'s opener, as a session it opened would have it
    /// (the pool's `setTabOpener`, kept across a relaunch): a session handed to a bot, or one whose lost opener the call
    /// journal names (`Runtime::recover_openers`).
    pub async fn set_opener(&self, tab_id: &str, opener_tab_id: &str) -> R<()> {
        self.ask(
            "setOpener",
            json!({ "tabId": tab_id, "openerTabId": opener_tab_id }),
        )
        .await
    }

    /// `rebindOpener {tabId, openerTabId}`: `tabId`'s saved opener, which no tab holds any more, becomes the session
    /// `openerTabId` holds (the pool's `rebind_tab_opener`, kept across a relaunch). Unlike `setOpener` it leaves the
    /// tab one a relaunch restored: a bot's worker its own records place (`Runtime::recover_openers`).
    pub async fn rebind_opener(&self, tab_id: &str, opener_tab_id: &str) -> R<()> {
        self.ask(
            "rebindOpener",
            json!({ "tabId": tab_id, "openerTabId": opener_tab_id }),
        )
        .await
    }

    /// `reach {sessionPath}`: the tab holding a session this computer runs, started when it is asleep; with none, the
    /// session is opened in a background tab of the front window. The tab that held it before (None: it is opening).
    pub async fn reach(&self, session_path: &str) -> R<Option<String>> {
        self.reach_with(session_path, None).await
    }

    /// `reach` with the resume handle of a chat made just now: no journal names its provisional id before its first turn.
    pub async fn reach_with(
        &self,
        session_path: &str,
        handle: Option<&Value>,
    ) -> R<Option<String>> {
        let mut args = json!({ "sessionPath": session_path });
        if let Some(handle) = handle {
            args["resumeHandle"] = handle.clone();
        }
        self.ask("reach", args).await
    }

    /// `command(tabId, command, timeoutMs)`: a command through the GUI's RPC dispatcher.
    pub async fn command(
        &self,
        tab_id: &str,
        command: &RpcCommand,
        deadline: Deadline,
    ) -> R<RpcResponse> {
        // Both a worker's bare model id and a bot's model picker pass here. Without
        // a roles bridge, use the account catalog and never send a role lookup.
        if command["type"] == "get_model_roles"
            && self
                .state()
                .tabs
                .iter()
                .find(|tab| tab.tab_id == tab_id)
                .and_then(|tab| {
                    tab.backend
                        .or_else(|| tab.native_handle.as_ref().map(|h| h.backend))
                })
                .is_some_and(|backend| backend != crate::agent::BackendId::Omp)
        {
            return Ok(RpcResponse {
                success: true,
                data: Some(json!({"roles":[]})),
                ..Default::default()
            });
        }
        let mut args = expecting(tab_id, json!({ "tabId": tab_id, "command": command }));
        // Stamp only native dispatches sent through agent control. A pasted
        // envelope in a page prompt never passes through this sender.
        if command["type"] == "prompt"
            && command.get("turnId").is_none()
            && let Some(prompt) = command["message"].as_str()
            && let Some(wrapped) = super::wrap::parse_agent_message(prompt)
            && super::wrap::message_request(&wrapped.body).is_some()
            && self.state().tabs.iter().any(|tab| {
                tab.tab_id == tab_id
                    && tab.device.is_none()
                    && tab
                        .backend
                        .is_some_and(|b| b != crate::agent::BackendId::Omp)
            })
        {
            args["command"]["turnId"] = crate::agent::journal::dispatch_turn_id(prompt).into();
        }
        match deadline {
            Deadline::Default => {}
            Deadline::Ms(ms) => args["timeoutMs"] = json!(ms),
            Deadline::None => args["noDeadline"] = json!(true),
        }
        self.ask("command", args).await
    }

    /// The backend a fresh child of `caller_tab_id` would run on (main's worker selection, as its tab spawn resolves
    /// it), asked before anything is made for the child: on this computer (`device` None) or on that paired host
    /// (`host.item.backend` on desktop, `itemHostBackend` on the standalone port). An empty selection is distinct
    /// from a failed query, including an older host that does not support the request.
    pub async fn spawn_backend(
        &self,
        caller_tab_id: &str,
        device: Option<&str>,
        worker_route: Option<&super::types::WorkerRoute>,
        requested_model: Option<&str>,
    ) -> R<Option<crate::agent::BackendId>> {
        match device {
            None => {
                let mut args = json!({ "callerTabId": caller_tab_id, "workerRoute": worker_route });
                if let Some(model) = requested_model {
                    args["requestedModel"] = model.into();
                }
                self.ask::<Option<crate::agent::BackendId>>(
                    "spawnBackend",
                    args,
                )
                .await
            }
            Some(device) if self.native_services() => {
                self.peer(
                    device,
                    "host.item.backend",
                    json!({"workerRoute":worker_route}),
                    None,
                )
                .await
            }
            Some(device) => {
                self.ask::<Option<crate::agent::BackendId>>(
                    "itemHostBackend",
                    json!({ "device": device, "callerTabId": caller_tab_id, "workerRoute": worker_route }),
                )
                .await
            }
        }
    }

    /// `spawn(callerTabId, request)`. A stored session whose folder is gone fails with `Fail::FolderMissing`; a
    /// worker whose pinned backend is no longer the one it would start on fails with code [`BACKEND_CHANGED`], main
    /// having made nothing for it.
    pub async fn spawn(&self, caller_tab_id: &str, request: &SpawnRequest) -> R<Spawned> {
        self.spawn_with_slot(caller_tab_id, None, request).await
    }

    pub(super) async fn spawn_with_slot(
        &self,
        caller_tab_id: &str,
        slot: Option<&super::sessions::queue::Slot>,
        request: &SpawnRequest,
    ) -> R<Spawned> {
        let mut args = json!({ "callerTabId": caller_tab_id, "request": request });
        if let Some(slot) = slot
            && self.caps().services == Services::Desktop
        {
            args["request"]["workerSlot"] = json!(slot.0);
        }
        let answer: Value = self.ask("spawn", args).await?;
        if let Some(slot) = slot
            && let Some(tab) = answer["tabId"].as_str()
        {
            super::sessions::queue::bind_slot(slot.0, tab);
        }
        if let Some(missing) = answer.get("folderMissing") {
            return Err(Fail::FolderMissing {
                folder: missing
                    .get("folder")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                saved: missing
                    .get("saved")
                    .and_then(|saved| serde_json::from_value::<SavedFolder>(saved.clone()).ok()),
            });
        }
        if let Some(changed) = answer.get("backendChanged") {
            return Err(Fail::Other {
                message: changed.as_str().unwrap_or_default().to_owned(),
                code: Some(BACKEND_CHANGED.to_owned()),
            });
        }
        serde_json::from_value(answer)
            .map_err(|error| Fail::other(format!("spawn: main answered {error}")))
    }

    /// Release a tab a paired web page owns in main.
    pub async fn release(
        &self,
        caller_tab_id: &str,
        tab_id: &str,
        expected_turn: Option<&AutoCloseTurn>,
    ) -> R<bool> {
        let mut args = expecting(
            tab_id,
            json!({ "callerTabId": caller_tab_id, "tabId": tab_id }),
        );
        if let Some(turn) = expected_turn {
            args["expectedTurn"] = json!(turn);
        }
        self.ask("release", args).await
    }

    /// `exited(tabId)`: resolves once the omp of a tab the window closed has exited.
    pub async fn exited(&self, tab_id: &str) -> R<()> {
        self.ask("exited", json!({ "tabId": tab_id })).await
    }

    /// `confirm(callerTabId, title, message)`: a confirmation card; false on refusal, dismissal or failure.
    pub async fn confirm(&self, caller_tab_id: &str, title: &str, message: &str) -> R<bool> {
        self.ask(
            "confirm",
            json!({ "callerTabId": caller_tab_id, "title": title, "message": message }),
        )
        .await
    }

    /// `answer(tabId, requestId, response)`.
    pub async fn answer(
        &self,
        tab_id: &str,
        request_id: &str,
        response: &Value,
        bot_id: Option<&str>,
    ) -> R<()> {
        self.ask(
            "answer",
            json!({ "tabId": tab_id, "requestId": request_id, "response": response, "answerBot": bot_id }),
        )
        .await
    }

    /// `escalateAsk(tabId, requestId, chatTabId)`: the card a bot holds shows in the windows of its chat `chatTabId`,
    /// where the owner answers it for the tab that asked (`route.rs`). False when the card is not open any more.
    pub async fn escalate_ask(
        &self,
        tab_id: &str,
        request_id: &str,
        chat_tab_id: Option<&str>,
    ) -> R<bool> {
        self.ask(
            "escalateAsk",
            json!({ "tabId": tab_id, "requestId": request_id, "chatTabId": chat_tab_id }),
        )
        .await
    }

    /// `markAnswered(tabId, byTitle)`.
    pub async fn mark_answered(&self, tab_id: &str, by_title: &str) -> R<()> {
        self.ask(
            "markAnswered",
            json!({ "tabId": tab_id, "byTitle": by_title }),
        )
        .await
    }

    /// `deleteSession(callerTabId, tabId)`.
    pub async fn delete_session(&self, caller_tab_id: &str, tab_id: &str) -> R<()> {
        self.ask(
            "deleteSession",
            expecting(
                tab_id,
                json!({ "callerTabId": caller_tab_id, "tabId": tab_id }),
            ),
        )
        .await
    }

    pub async fn cleanup_bot_session(
        &self,
        session: &str,
        device: Option<&str>,
        release: bool,
    ) -> R<()> {
        self.ask(
            "bots.cleanupSession",
            json!({ "session": session, "device": device, "release": release }),
        )
        .await
    }

    /// `deleteStored(session)`.
    pub async fn delete_stored(&self, session: &StoredSession, only_if_closed: bool) -> R<()> {
        self.ask(
            "deleteStored",
            json!({ "session": session, "onlyIfClosed": only_if_closed }),
        )
        .await
    }

    /// Stop a folder's backends and await their exit. The host restarts them only after commit.
    pub async fn release_folder(&self, folder: &str) -> R<()> {
        self.ask("bots.release", json!({ "folder": folder })).await
    }

    /// Move stock sessions and native journal headers, returning the committed path for each chat.
    pub async fn relocate_bot(
        &self,
        from: &str,
        to: &str,
        sessions: &[String],
        preflight: bool,
    ) -> R<std::collections::HashMap<String, String>> {
        self.ask(
            "bots.relocate",
            json!({ "from": from, "to": to, "sessions": sessions, "preflight": preflight }),
        )
        .await
    }

    pub async fn restore_bot_session(&self, session: &str, from: &str, cwd: &str) -> R<String> {
        self.ask(
            "bots.restoreSession",
            json!({ "session": session, "from":from, "cwd": cwd }),
        )
        .await
    }

    pub async fn restart_folder_tabs(
        &self,
        from: &str,
        to: &str,
        folder: &str,
        actual: &std::collections::HashMap<String, String>,
        reverse: &std::collections::HashMap<String, String>,
        user_mcp_changed: bool,
    ) -> R<()> {
        let mut args = json!({ "from": from, "to": to, "folder": folder,
            "paths": actual.iter().chain(reverse).collect::<std::collections::HashMap<_,_>>() });
        if user_mcp_changed {
            args["refreshUserMcp"] = Value::Bool(true);
        }
        self.ask("bots.restartTabs", args).await
    }

    /// `stored(device, query)`: saved sessions on this computer or a paired host.
    pub async fn stored(&self, device: Option<&str>, query: Option<&str>) -> R<Vec<StoredSession>> {
        self.stored_rows(device, query, false).await
    }

    /// A miss in a partial publication does not establish that a session is absent.
    pub(super) async fn stored_lookup(
        &self,
        device: Option<&str>,
    ) -> R<(Vec<StoredSession>, bool)> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Answer {
            Rows(Vec<ListedSession>),
            Catalog {
                sessions: Vec<ListedSession>,
                sources: HashMap<String, bool>,
            },
        }
        let answer = self
            .ask(
                "stored",
                json!({
                    "device":device,"forAgents":false,"includeSources":true
                }),
            )
            .await?;
        let (rows, incomplete) = match answer {
            Answer::Rows(rows) => (rows, false),
            Answer::Catalog { sessions, sources } => {
                (sessions, sources.values().any(|ready| !ready))
            }
        };
        Ok((self.state().stored_rows(device, None, rows), incomplete))
    }

    /// The public list can identify a bot's Home. It is not a generic
    /// reopen or deletion target, which must resolve through the bot registry.
    pub(super) async fn stored_rows(
        &self,
        device: Option<&str>,
        query: Option<&str>,
        for_agents: bool,
    ) -> R<Vec<StoredSession>> {
        let rows = self.listed_rows(device, query, for_agents).await?;
        // The answer carries main's snapshot of the same moment: the summaries the rows are read against.
        Ok(self.state().stored_rows(device, query, rows))
    }

    pub(super) async fn listed_rows(
        &self,
        device: Option<&str>,
        query: Option<&str>,
        for_agents: bool,
    ) -> R<Vec<ListedSession>> {
        self.ask(
            "stored",
            json!({ "device": device, "query": query, "forAgents": for_agents }),
        )
        .await
    }

    /// `sessionPace(session)`: how a session spent its time (`sessions/pace.rs`); None when unreadable. Always None
    /// where the host has no pace (`caps.sessionPace` false) or a paired computer's app is too old to answer.
    pub async fn session_pace(&self, path: &str, device: Option<&str>) -> R<Option<Value>> {
        if !self.caps.session_pace {
            return Ok(None);
        }
        if self.native_services()
            && let Some(device) = device
        {
            return Ok(self
                .peer(device, "sessions.pace", json!({"sessionPath":path}), None)
                .await
                .unwrap_or(None));
        }
        self.ask("sessionPace", json!({ "path": path, "device": device }))
            .await
    }

    /// `mergeBranch(worktree, label, device)`.
    pub async fn merge_branch(
        &self,
        worktree: &WorktreeRef,
        label: &str,
        device: Option<&str>,
    ) -> R<MergeOutcome> {
        self.ask(
            "mergeBranch",
            json!({ "worktree": worktree, "label": label, "device": device }),
        )
        .await
    }

    /// `removeSafeWorktree(worktree, device)`.
    pub async fn remove_safe_worktree(
        &self,
        worktree: &WorktreeRef,
        device: Option<&str>,
        session: Option<&str>,
        finished_item_tab: Option<&str>,
        trigger: &str,
    ) -> R<Option<SafeRemoval>> {
        let mut args = json!({ "worktree": worktree, "device": device });
        // The exit receipt of the computer it ran on is keyed by saved session, not by the now absent tab.
        if self.native_services() {
            args["session"] = json!(session);
            args["trigger"] = json!(trigger);
            if let Some(tab) = finished_item_tab {
                args["finishedItemTab"] = json!(tab);
            }
        }
        self.ask("removeSafeWorktree", args).await
    }

    /// `reclaimWorktree(worktree, tab, closeTurn, ask)`: a finished worker's checkout on this computer gives back what
    /// its project makes again; `tab` is the worker's own, with the turn it had ended. `ask` is asked again until
    /// nothing can come between (`crate::reclaim`). False: kept whole for now.
    pub async fn reclaim_worktree(
        &self,
        worktree: &WorktreeRef,
        tab: Option<&ControlTab>,
        ask: &crate::reclaim::Ask,
    ) -> R<bool> {
        if !self.native_services() {
            return Ok(false);
        }
        let freed: Option<Value> = self
            .ask(
                "reclaimWorktree",
                json!({
                    "worktree": worktree,
                    "tab": tab.map(|tab| &tab.tab_id),
                    "closeTurn": tab.and_then(|tab| tab.close_turn.as_ref()),
                    "ask": ask.id(),
                }),
            )
            .await?;
        Ok(freed
            .as_ref()
            .and_then(|row| row["count"].as_u64())
            .is_some_and(|count| count > 0))
    }

    /// `discardWorktree(worktree, device)`.
    pub async fn discard_worktree(
        &self,
        worktree: &WorktreeRef,
        device: Option<&str>,
    ) -> R<Option<WorktreeRemoval>> {
        self.ask(
            "discardWorktree",
            json!({ "worktree": worktree, "device": device }),
        )
        .await
    }

    /// `sentMarks(tabId, marks)`: the receiver's bridge about message markers; None when it cannot be asked.
    pub async fn sent_marks(&self, tab_id: &str, marks: &[String]) -> R<Option<Value>> {
        if !self.caps.sent_marks {
            return Ok(None);
        }
        self.ask(
            "sentMarks",
            expecting(tab_id, json!({ "tabId": tab_id, "marks": marks })),
        )
        .await
    }

    /// `appPorts.setPref(tabId, key, value)`: through `PREFS_SET` in the caller's window.
    pub async fn app_set_pref(&self, tab_id: &str, key: &str, value: &Value) -> R<()> {
        self.ask(
            "appPorts.setPref",
            json!({ "tabId": tab_id, "key": key, "value": value }),
        )
        .await
    }

    /// `appPorts.rpc(tabId, command)`: a command through the caller's omp (a refusal is an answer, not a failure).
    pub async fn app_rpc(&self, tab_id: &str, command: &RpcCommand) -> R<RpcResponse> {
        self.ask(
            "appPorts.rpc",
            json!({ "tabId": tab_id, "command": command }),
        )
        .await
    }

    /// `appPorts.invoke(tabId, channel, args)`: an IPC handler of the caller's window.
    pub async fn app_invoke(&self, tab_id: &str, channel: &str, args: &[Value]) -> R<Value> {
        self.ask(
            "appPorts.invoke",
            json!({ "tabId": tab_id, "channel": channel, "args": args }),
        )
        .await
    }

    /// `appPorts.note(tabId, text)`: journals a line in the caller's session.
    pub async fn app_note(&self, tab_id: &str, text: &str) -> R<()> {
        self.ask("appPorts.note", json!({ "tabId": tab_id, "text": text }))
            .await
    }

    /// `appPorts.openPrivacyPane(pane)`.
    pub async fn app_open_privacy_pane(&self, pane: &str) -> R<()> {
        self.ask("appPorts.openPrivacyPane", json!({ "pane": pane }))
            .await
    }

    /// `appPorts.fire(tabId, channel, args)`: an IPC channel with no answer.
    pub fn app_fire(&self, tab_id: &str, channel: &str, args: &[Value]) {
        self.port.tell(
            "appPorts.fire",
            &json!({ "tabId": tab_id, "channel": channel, "args": args }),
        );
    }

    /// `appPorts.send(tabId, event)`: an event for the caller's window (`AgentAppEvent`).
    pub fn app_send(&self, tab_id: &str, event: &Value) {
        self.port
            .tell("appPorts.send", &json!({ "tabId": tab_id, "event": event }));
    }

    // ---- tells --------------------------------------------------------------------------------------------------

    /// `start(tabId)`: start a tab that has no process yet.
    pub fn start(&self, tab_id: &str) {
        self.port.tell("start", &json!({ "tabId": tab_id }));
    }

    /// `setTask(tabId, task)`.
    pub fn set_task(&self, tab_id: &str, task: &str) {
        self.port
            .tell("setTask", &json!({ "tabId": tab_id, "task": task }));
    }

    /// `view(callerTabId, event)`: show a tab in the caller's window (`AgentControlViewEvent`).
    pub fn view(&self, caller_tab_id: &str, tab_id: &str, how: &str) {
        self.tell_view(caller_tab_id, json!({ "tabId": tab_id, "how": how }));
    }

    /// `view(callerTabId, event)` with `how: "close"`: the window holding the tab closes it as the person's close
    /// would and answers `close_id` through the pool's owner check and agent control's pending close.
    /// `auto`: a close the app decided on itself, which the window refuses for a tab the person is at.
    pub fn close_view(
        &self,
        caller_tab_id: &str,
        tab_id: &str,
        auto: bool,
        close_id: u64,
        expected_turn: Option<&AutoCloseTurn>,
    ) {
        let mut event = json!({ "tabId": tab_id, "how": "close", "closeId": close_id });
        if auto {
            event["auto"] = json!(true);
        }
        if let Some(turn) = expected_turn {
            event["expectedTurn"] = json!(turn);
        }
        self.tell_view(caller_tab_id, event);
    }

    fn tell_view(&self, caller_tab_id: &str, event: Value) {
        let mut args = json!({ "callerTabId": caller_tab_id });
        if event["how"] == "close" {
            args = expecting(event["tabId"].as_str().unwrap_or_default(), args);
        }
        args["event"] = event;
        self.port.tell("view", &args);
    }

    /// `reviewChanged(parentTabId)`: a child's report changed what its opener's work board shows.
    pub fn review_changed(&self, parent_tab_id: &str) {
        if self.caps.review_changed {
            self.port
                .tell("reviewChanged", &json!({ "parentTabId": parent_tab_id }));
        }
    }

    /// `recordClosed(child)`: remember a session closed after its work landed.
    pub fn record_closed(&self, child: &ClosedChild) {
        self.port.tell("recordClosed", &json!({ "child": child }));
    }
}

/// node's `path.resolve(path)` in this process: absolute against its working folder (on Windows a rooted path takes
/// the working folder's drive), separators the platform's, `.` and `..` taken lexically.
pub fn node_resolve(path: &str) -> String {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| std::path::PathBuf::from(path));
    let mut resolved = std::path::PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other),
        }
    }
    resolved.to_string_lossy().into_owned()
}

fn saved_session_id(path: &str) -> Option<&str> {
    let name = path.rsplit(['/', '\\']).next()?;
    let stem = name.strip_suffix(".jsonl")?;
    let (_, id) = stem.rsplit_once('_')?;
    (!id.is_empty()).then_some(id)
}

fn is_windows_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn strip_windows_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path.to_owned()
    }
}

/// Lexical Windows session paths can cross a link to macOS. Check components
/// before normalization, which would otherwise erase traversal. Only disk
/// and UNC paths have a portable spelling (never a device namespace or ADS).
pub fn windows_session_path(path: &str) -> Option<String> {
    let path = path.replace('/', "\\");
    let plain = strip_windows_verbatim_prefix(&path);
    let tail = if is_windows_drive_path(&plain) {
        &plain[3..]
    } else {
        let unc = plain.strip_prefix(r"\\")?;
        let mut parts = unc.split('\\');
        if !(0..2).all(|_| parts.next().is_some_and(|part| !part.is_empty())) {
            return None;
        }
        unc
    };
    if tail.contains(['\0', ':', '?', '*', '"', '<', '>', '|'])
        || tail.split('\\').any(|part| part.ends_with(['.', ' ']))
    {
        return None;
    }
    Some(normalize_windows_path(&plain))
}

/// Normalize a Windows drive or UNC path lexically: strips `\\?\`, normalizes `/` to `\`, collapses
/// `.` and `..` dot-segments (without popping past the drive or share root), and normalizes ONLY the
/// Windows drive letter to ASCII uppercase (matching `GetFinalPathNameByHandleW` / `session-path.ts`)
/// without case-folding directory or file names so case-sensitive NTFS directories never collide.
fn normalize_windows_path(path: &str) -> String {
    let stripped = strip_windows_verbatim_prefix(path).replace('/', "\\");
    let (prefix, rest) = if let Some(unc) = stripped.strip_prefix(r"\\") {
        let mut parts = unc.split('\\').filter(|part| !part.is_empty());
        match (parts.next(), parts.next()) {
            (Some(server), Some(share)) => {
                let tail: Vec<&str> = parts.collect();
                (format!(r"\\{server}\{share}"), tail)
            }
            _ => (r"\\".to_owned(), Vec::new()),
        }
    } else if is_windows_drive_path(&stripped) {
        let drive = stripped[..2].to_ascii_uppercase();
        let tail: Vec<&str> = stripped[2..]
            .split('\\')
            .filter(|part| !part.is_empty())
            .collect();
        (drive, tail)
    } else {
        let tail: Vec<&str> = stripped
            .split('\\')
            .filter(|part| !part.is_empty())
            .collect();
        (String::new(), tail)
    };
    let mut stack: Vec<&str> = Vec::with_capacity(rest.len());
    for seg in rest {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    if prefix.is_empty() {
        stack.join(r"\")
    } else if stack.is_empty() {
        format!(r"{prefix}\")
    } else {
        format!(r"{prefix}\{}", stack.join(r"\"))
    }
}

fn canonicalize_existing_ancestor(resolved: &str) -> String {
    let mut cur = std::path::PathBuf::from(resolved);
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(&cur) {
            Ok(mut real) => {
                for seg in tail.into_iter().rev() {
                    real.push(seg);
                }
                return real.to_string_lossy().into_owned();
            }
            Err(_) => {
                let Some(name) = cur.file_name().map(std::ffi::OsStr::to_os_string) else {
                    return resolved.to_owned();
                };
                let Some(parent) = cur.parent() else {
                    return resolved.to_owned();
                };
                if parent == cur {
                    return resolved.to_owned();
                }
                tail.push(name);
                cur = parent.to_path_buf();
            }
        }
    }
}

/// Canonical comparison key for a local path: resolves existing ancestor symlinks/junctions
/// (e.g. macOS `/var` -> `/private/var`, Windows junctions/symlinks), collapses `.`/`..` dot-segments,
/// strips Windows `\\?\` prefixes, and case-folds Windows paths (drive-letter case and separators).
pub fn canonical_local_path_key(path: &str) -> String {
    if path.starts_with("momo-journal:") {
        return path.to_owned();
    }
    let stripped_input = strip_windows_verbatim_prefix(path);
    if !cfg!(windows)
        && (is_windows_drive_path(&stripped_input) || stripped_input.starts_with(r"\\"))
    {
        return normalize_windows_path(&stripped_input);
    }
    let resolved = node_resolve(&stripped_input);
    let canonical = canonicalize_existing_ancestor(&resolved);
    let stripped = strip_windows_verbatim_prefix(&canonical);
    if cfg!(windows) || is_windows_drive_path(&stripped) || stripped.starts_with(r"\\") {
        normalize_windows_path(&stripped)
    } else {
        stripped
    }
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;
