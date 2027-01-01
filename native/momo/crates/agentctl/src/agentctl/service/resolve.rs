//! How a name finds a session, and how a call reaches a paired computer (`service.ts`: `#find`, `#fateOf`,
//! `#storedSession`, `#liveTab`, `#resolveAny`, `#open`, `#joinStored`, `#join`, `#whenReady`, `#callerOf`,
//! `#device`, `#reach`, `#reachTab`, `#overLink`, `#sendTarget`, `#refuseHidden`, `#openedBy`, `#folderGone`,
//! `#refuseInUse`, `#openElsewhere`, `#devicesLine`). Shared by every family.
//!
//! A block that read the host's synchronous state in one go reads ONE `HostState` (`let state = self.host.state()`).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::json;
use tokio::time::Instant;

use super::AgentControl;
use super::fail::{Fail, R, SavedFolder, fail, session_deleted};
use super::host::HostState;
use super::js::{len16, one_line, trim};
use super::text::{
    SESSION_PREFIX_MIN, StopFlags, TITLE_PREFIX_MIN, cleanup_of, in_use_refusal, label, named,
    open_in_text, saved_id_of_path, start_failure, stored_title, unquoted, unreached_text,
};
use super::types::{
    ControlDevice, ControlTab, DeviceState, SessionSummary, SpawnRequest, StoredSession, TabStatus,
    Target, hosted_summaries,
};
use crate::agent::{AdapterRegistry, registry::DEFAULT_PREFERENCE_ORDER};
use crate::agentctl::journal::send_outbox::receiver_key;
use crate::agentctl::journal::session_fates::{FateState, FatedSession, SessionFate, fate_by};

const HIDDEN_SESSION: &str = "The user hid this session from other agents. Ask them to show it or to tell you what they need from it.";

/// A listing samples the current link. A read or wait can resume after a blip.
#[derive(Clone, Copy)]
pub(super) enum LinkRead {
    Once,
    Retry,
}

/// Only an explicit denial ends a paired result wait immediately. A missing
/// first-turn file or an unavailable owner cannot authorize any content.
pub(super) enum VisibilityFailure {
    Hidden,
    Unconfirmed(Fail),
}

impl From<VisibilityFailure> for Fail {
    fn from(failure: VisibilityFailure) -> Self {
        match failure {
            VisibilityFailure::Hidden => Self::Tool(HIDDEN_SESSION.into()),
            VisibilityFailure::Unconfirmed(error) => error,
        }
    }
}

/// Which computer a lookup is about: `None` any, `Some(None)` this one (`null`), `Some(Some(device))` that host.
pub type DeviceScope = Option<Option<ControlDevice>>;

/// A native agent can name its thread while the host lists only its journal.
pub(super) fn journal_refs(session: &str) -> Vec<String> {
    DEFAULT_PREFERENCE_ORDER
        .iter()
        .filter_map(|&backend| {
            AdapterRegistry::journal_id(backend, session)
                .map(|id| crate::sessions::journal_ref(backend, &id))
        })
        .collect()
}

/// How a text names the computer a paired tab runs on.
fn label_of_device(tab: &ControlTab) -> String {
    match tab.device_name.as_deref().filter(|name| !name.is_empty()) {
        Some(name) => name.to_owned(),
        None => "The paired computer".to_owned(),
    }
}

/// What `find` came to: the session, or that it was deleted, and the devices whose saved lists could not be read.
#[derive(Debug, Default)]
pub struct Found {
    pub target: Option<Target>,
    pub gone: Option<SessionFate>,
    pub gaps: LookupGaps,
}

#[derive(Debug, Default)]
pub struct LookupGaps {
    offline: Vec<String>,
    incomplete: Vec<String>,
}

impl LookupGaps {
    pub fn describe(&self) -> String {
        let mut note = unreached_text(&self.offline);
        if !self.incomplete.is_empty() {
            note.push_str(&format!(
                ". The saved session list is incomplete on {}. Refresh the list before retrying",
                self.incomplete.join(", ")
            ));
        }
        note
    }
}

/// What `rejoin` came to: the tab of this app that holds a saved session since it was named (`Held`), a tab opened on
/// the tab that holds it elsewhere (`Joined`: a view, or this computer's own tab on a paired host taken over again),
/// or the row as its computer lists it while no tab anywhere holds it.
#[derive(Debug)]
pub enum Rejoined {
    Held(ControlTab),
    Joined(ControlTab),
    Nowhere(StoredSession),
}

/// `open`'s options: `allow_self` is TypeScript's `self: false` (the caller itself may be the target), `reach: false`
/// does not wait for a paired device's tab to come back.
#[derive(Clone, Copy, Debug)]
pub struct OpenOptions {
    pub allow_self: bool,
    pub reach: bool,
}

impl Default for OpenOptions {
    fn default() -> Self {
        OpenOptions {
            allow_self: false,
            reach: true,
        }
    }
}

/// What a reopen or a send wanted when its saved session's folder is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wanted {
    Reopen,
    Send,
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

pub(super) fn local_device(name: &str) -> bool {
    name.eq_ignore_ascii_case("local") || name.eq_ignore_ascii_case("this computer")
}

impl AgentControl {
    /// `#device`: `"local"` is this computer (None); a paired host by id or name, else a readable failure.
    pub fn device(&self, wanted: &str) -> R<Option<ControlDevice>> {
        if local_device(wanted) {
            return Ok(None);
        }
        let lowered = wanted.to_lowercase();
        let state = self.host.state();
        let devices = &state.devices;
        let partial: Vec<&ControlDevice> = devices
            .iter()
            .filter(|device| device.name.to_lowercase().contains(&lowered))
            .collect();
        let found = devices
            .iter()
            .find(|device| device.id == wanted)
            .or_else(|| {
                devices
                    .iter()
                    .find(|device| device.name.to_lowercase() == lowered)
            })
            .or_else(|| {
                if partial.len() == 1 {
                    Some(partial[0])
                } else {
                    None
                }
            });
        match found {
            Some(device) => Ok(Some(device.clone())),
            None => fail(if devices.is_empty() {
                format!(
                    "No paired device \"{wanted}\": this computer has none (Settings › Devices pairs one)."
                )
            } else {
                format!(
                    "No paired device \"{wanted}\". Paired: {}; \"local\" is this computer.",
                    devices
                        .iter()
                        .map(|device| format!("{} ({})", device.name, device.id))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }),
        }
    }

    /// `--on` lookups report an offline host immediately.
    pub(super) fn online_device(&self, wanted: &str) -> R<Option<ControlDevice>> {
        match self.device(wanted)? {
            Some(host) if host.state != DeviceState::Online => {
                fail(format!("{} is offline.", host.name))
            }
            device => Ok(device),
        }
    }

    /// `#reach`: a paired device once its link is up: waited for `link_wait_ms` while it connects or reconnects, so a
    /// blip never fails a call. A device that stays away fails with what to do.
    pub async fn reach(&self, device: ControlDevice) -> R<ControlDevice> {
        let deadline = Instant::now() + ms(self.tuning.link_wait_ms);
        let mut current = device.clone();
        while current.state != DeviceState::Online {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return fail(format!(
                    "{} is {} (waited {} s for its link). It has to be on, awake and on the tailnet (Settings › Devices); call again once momo_sessions lists it online, or tell the user.",
                    current.name,
                    current.state.as_str(),
                    super::js::number(self.tuning.link_wait_ms as f64 / 1000.0)
                ));
            }
            let wait = left.as_millis().min(u128::from(self.tuning.link_poll_ms)) as u64;
            let id = device.id.clone();
            // A snapshot where it is online is seen even when it held only between two of main's pushes.
            let seen = self
                .host
                .wait_for(Some(wait), |state| {
                    state
                        .device(&id)
                        .filter(|d| d.state == DeviceState::Online)
                        .cloned()
                })
                .await;
            current = match seen {
                Some(online) => online,
                None => match self.host.state().device(&device.id) {
                    Some(now) => now.clone(),
                    None => {
                        return fail(format!(
                            "{} is no longer paired with this computer (Settings › Devices).",
                            device.name
                        ));
                    }
                },
            };
        }
        Ok(current)
    }

    /// `#reachTab`: a paired device's tab, once it can answer: while the device's link is down the tab reads
    /// `starting` (reconnecting) and refuses every command (`remote_offline`); back online it re-attaches. A local
    /// tab, and one whose device is online and settled, is returned as it is.
    pub async fn reach_tab(&self, tab: &ControlTab, caller_tab_id: &str) -> R<ControlTab> {
        let Some(device_id) = tab.device.as_deref() else {
            return Ok(tab.clone());
        };
        let Some(device) = self.host.state().device(device_id).cloned() else {
            return Ok(tab.clone());
        };
        let away = device.state != DeviceState::Online;
        if away {
            self.reach(device.clone()).await?;
        } else if tab.status != TabStatus::Error {
            return Ok(tab.clone());
        }
        // An `error` right after the link came back is the link's; one that stays is the host's own.
        let deadline = Instant::now() + ms(self.tuning.reattach_wait_ms);
        loop {
            let state = self.host.state();
            let now = state
                .tabs(caller_tab_id)
                .and_then(|tabs| tabs.into_iter().find(|entry| entry.tab_id == tab.tab_id));
            let Some(now) = now else {
                return fail(format!(
                    "{} was closed while {} reconnected.",
                    label(tab),
                    device.name
                ));
            };
            let settling = now.status == TabStatus::Error
                || (away
                    && matches!(
                        now.status,
                        TabStatus::Starting | TabStatus::Restarting | TabStatus::Waiting
                    ));
            let left = deadline.saturating_duration_since(Instant::now());
            if !settling || left.is_zero() {
                return Ok(now);
            }
            self.host
                .next_change(left.as_millis().min(u128::from(self.tuning.link_poll_ms)) as u64)
                .await;
        }
    }

    /// `#overLink`: a read from a paired device that a link drop cut short is made once more when the link is back
    /// (reads only: a prompt or an answer may have arrived before the drop, so those are never repeated).
    pub(super) async fn over_link<T, F, Fut>(
        &self,
        mode: LinkRead,
        device_id: Option<&str>,
        mut read: F,
    ) -> R<T>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = R<T>>,
    {
        match read().await {
            Ok(value) => Ok(value),
            Err(error) if matches!(mode, LinkRead::Once) => Err(error),
            Err(error) => {
                let device = device_id.and_then(|id| self.host.state().device(id).cloned());
                let Some(device) = device.filter(|_| error.has_code("remote_offline")) else {
                    return Err(error);
                };
                // The link's state turns a moment after the request failed.
                self.host.next_change(self.tuning.link_poll_ms).await;
                let now = self
                    .host
                    .state()
                    .device(&device.id)
                    .cloned()
                    .unwrap_or(device);
                self.reach(now).await?;
                read().await
            }
        }
    }

    /// `#devicesLine`.
    pub fn devices_line(&self, state: &HostState) -> String {
        if state.devices.is_empty() {
            return "No paired devices.".to_owned();
        }
        format!(
            "Paired devices: {}. \"local\" is this computer. Message, answer or show an open worker listed by scope app using its saved id. Joining keeps the original tab and owner. For a paired bot's Home use bot:<name>@<device>.",
            state
                .devices
                .iter()
                .map(|device| format!(
                    "{} (id {}, {})",
                    device.name,
                    device.id,
                    device.state.as_str()
                ))
                .collect::<Vec<_>>()
                .join("; ")
        )
    }

    /// `#openedBy`: tabs `caller_tab_id` opened: those this launch saw it open, and those whose opener main kept
    /// across a relaunch (`parentOf`), so ownership survives one. In the order they were first seen. Then a bot's
    /// workers whose saved opener no tab holds any more and whose bot's records place it here (`workers_placed_with`),
    /// not remembered: the runtime binds them back, and a later opener of theirs wins.
    pub fn opened_by(
        &self,
        state: &HostState,
        caller_tab_id: &str,
        tabs: &[ControlTab],
    ) -> Vec<String> {
        let live: HashSet<&str> = tabs.iter().map(|tab| tab.tab_id.as_str()).collect();
        // Before the memory's lock: this one takes the bots' and the items'.
        let placed = self.workers_placed_with(state, caller_tab_id);
        let mut opened = self.remembered_opened(state, caller_tab_id, tabs, &live);
        for tab in placed {
            if live.contains(tab.as_str()) && !opened.contains(&tab) {
                opened.push(tab);
            }
        }
        opened
    }

    fn remembered_opened(
        &self,
        state: &HostState,
        caller_tab_id: &str,
        tabs: &[ControlTab],
        live: &HashSet<&str>,
    ) -> Vec<String> {
        let mut mem = self.mem();
        let set = mem.opened.entry(caller_tab_id.to_owned()).or_default();
        set.retain(|id| id.starts_with("pending:") || live.contains(id.as_str()));
        for tab in tabs {
            if tab.tab_id != caller_tab_id
                && state.parent_of(&tab.tab_id) == Some(caller_tab_id)
                && !set.contains(&tab.tab_id)
            {
                set.push(tab.tab_id.clone());
            }
        }
        set.clone()
    }

    /// `#refuseHidden`.
    pub fn refuse_hidden(&self, target: &ControlTab, caller: &ControlTab) -> R<()> {
        if target.hidden && target.tab_id != caller.tab_id {
            return fail(HIDDEN_SESSION);
        }
        Ok(())
    }

    /// A paired host's tab is never marked hidden here: only its host knows what its user hid from agents. Before
    /// anything of it is read, the host's agents' listing must list its session as one agents may see. A host that
    /// cannot say so now (offline, its index not read yet, an older host, a session it does not list) fails closed.
    pub async fn host_shows(&self, tab: &ControlTab) -> R<()> {
        self.check_owner(tab, LinkRead::Retry)
            .await
            .map_err(Into::into)
    }

    pub(super) async fn check_owner(
        &self,
        tab: &ControlTab,
        mode: LinkRead,
    ) -> Result<(), VisibilityFailure> {
        let Some(device) = tab.device.as_deref() else {
            return Ok(());
        };
        let where_ = label_of_device(tab);
        let unknown = |message| VisibilityFailure::Unconfirmed(Fail::Tool(message));
        let Some(path) = tab.session_path.as_deref().filter(|path| !path.is_empty()) else {
            return Err(unknown(format!(
                "{where_} has not said which saved session this tab holds, so whether its user lets agents see it is not known; nothing was read."
            )));
        };
        let handle = super::work::effective_native_handle(tab, path);
        let journal = super::sessions::native_history_ref(path, handle.as_ref());
        let path = journal.as_deref().unwrap_or(path);
        let rows = self.over_link(mode, Some(device), || self.host.stored_rows(Some(device), None, true))
            .await.map_err(|error| unknown(format!(
                "{where_} could not say whether its user lets agents see this session ({}); nothing was read. Try again in a moment.",
                error.message()
            )))?;
        match rows.iter().find(|row| row.path == path) {
            Some(row) if !row.hidden => Ok(()),
            Some(_) => Err(VisibilityFailure::Hidden),
            None => Err(unknown(format!(
                "{where_} does not list this session among those agents may see; nothing was read."
            ))),
        }
    }

    /// A saved session no tab holds, as its computer's index says now: what a name found may be a closed tab's
    /// remembered row, whose `hidden` was true only when it closed. It must be listed now and not hidden from agents;
    /// an index that cannot say (not read yet, offline, an older host) fails closed.
    pub async fn stored_shows(&self, row: &StoredSession) -> R<()> {
        let device = row.device.as_deref();
        let rows = self
            .over_link(LinkRead::Retry, device, || {
                self.host.stored_rows(device, None, true)
            })
            .await
            .map_err(|error| {
                Fail::Tool(format!(
                    "Whether the user lets agents see this session could not be read now ({}).",
                    error.message()
                ))
            })?;
        let journal = super::sessions::native_history_ref(&row.path, row.native_handle.as_ref());
        let path = journal.as_deref().unwrap_or(&row.path);
        match rows.iter().find(|entry| entry.path == path) {
            Some(entry) if !entry.hidden => Ok(()),
            Some(_) => fail(HIDDEN_SESSION),
            None => fail("This session is not among those agents may see now."),
        }
    }

    /// `#liveTab`: the tab that has a saved session open now. A listed row's `tabId` is only what was true when it was
    /// listed; only the tab holding the row's file is it.
    pub fn live_tab(&self, tabs: &[ControlTab], row: &StoredSession) -> Option<ControlTab> {
        tabs.iter()
            .find(|tab| {
                tab.device == row.device
                    && (row.native_handle.is_none() || tab.native_handle == row.native_handle)
                    && (tab.session_path.as_deref() == Some(row.path.as_str())
                        || tab.native_handle.as_ref().is_some_and(|handle| {
                            handle.journal_id().is_some_and(|id| {
                                crate::sessions::journal_ref(handle.backend, &id) == row.path
                            })
                        }))
            })
            .cloned()
    }

    /// `#fateOf`: what became of the session `id` named, with what only other records know: a tombstone turns a closed
    /// session into a deleted one, and a close recorded before the fates existed is read from the closed-children list.
    pub fn fate_of(&self, state: &HostState, id: &str) -> Option<SessionFate> {
        let known = self.fates().find(id);
        let fate = known.or_else(|| {
            state
                .closed_children
                .iter()
                .rev()
                .find(|child| {
                    child
                        .tab_ids
                        .as_ref()
                        .is_some_and(|ids| ids.iter().any(|held| held == id))
                })
                .map(|legacy| SessionFate {
                    session: FatedSession {
                        native_handle: None,
                        ids: legacy
                            .tab_ids
                            .clone()
                            .unwrap_or_else(|| vec![id.to_owned()]),
                        path: Some(legacy.path.clone()),
                        device: legacy.device.clone().filter(|device| !device.is_empty()),
                        title: legacy.title.clone(),
                        hidden: false,
                        cwd: legacy.cwd.clone(),
                        opened_by_session: Some(legacy.opened_by_session.clone())
                            .filter(|opened| !opened.is_empty()),
                        opened_by_device: legacy.opened_by_device.clone(),
                    },
                    throwaway: false,
                    state: FateState::Closed,
                    at: legacy.closed_at,
                    by: fate_by::AUTO_CLOSE.to_owned(),
                })
        })?;
        let Some(path) = fate.session.path.as_deref() else {
            return Some(fate);
        };
        if fate.state == FateState::Deleted {
            return Some(fate);
        }
        match state.deleted_at_path(path, fate.session.device.as_deref()) {
            None => Some(fate),
            Some(at) => Some(SessionFate {
                state: FateState::Deleted,
                at,
                by: fate_by::APP.to_owned(),
                ..fate
            }),
        }
    }

    /// `#openElsewhere`: the sessions open in a tab no window of this app holds, on `device` (every computer when
    /// None, this one when `Some(None)`), with the computer's name as the lines say it. Read from the summaries every
    /// row reads; the tabs of this app are left out.
    pub fn open_elsewhere(
        &self,
        state: &HostState,
        tabs: &[ControlTab],
        device: Option<&Option<ControlDevice>>,
    ) -> Vec<(SessionSummary, String)> {
        let held: HashSet<String> = tabs
            .iter()
            .map(|tab| {
                format!(
                    "{}\n{}",
                    tab.device.as_deref().unwrap_or(""),
                    tab.session_path.as_deref().unwrap_or("")
                )
            })
            .collect();
        let computers: Vec<Option<ControlDevice>> = match device {
            None => std::iter::once(None)
                .chain(state.devices.iter().cloned().map(Some))
                .collect(),
            Some(None) => vec![None],
            Some(Some(device)) => vec![Some(device.clone())],
        };
        let mut rows = Vec::new();
        for computer in computers {
            let sessions: Vec<SessionSummary> = match &computer {
                Some(computer) => state
                    .summaries(Some(&computer.id))
                    .iter()
                    .filter(|summary| !summary.is_unsaved())
                    .cloned()
                    .collect(),
                None => hosted_summaries(state.summaries(None)),
            };
            let id = computer
                .as_ref()
                .map_or("", |computer| computer.id.as_str());
            let name = computer
                .as_ref()
                .map_or("this computer", |computer| computer.name.as_str());
            for summary in sessions {
                if !held.contains(&format!("{id}\n{}", summary.session_path)) {
                    rows.push((summary, name.to_owned()));
                }
            }
        }
        rows
    }

    /// Summaries are for the person's sidebar. Only display or resolve their
    /// titles against the owner's current agent list, keyed by host and path.
    pub(super) async fn visible_elsewhere(
        &self,
        state: &HostState,
        tabs: &[ControlTab],
        device: Option<&Option<ControlDevice>>,
    ) -> Vec<(SessionSummary, String)> {
        let computers: Vec<_> = match device {
            Some(one) => vec![one.clone()],
            None => std::iter::once(None)
                .chain(state.devices.iter().cloned().map(Some))
                .collect(),
        };
        let mut shown = Vec::new();
        for computer in computers {
            if computer
                .as_ref()
                .is_some_and(|c| c.state != DeviceState::Online)
            {
                continue;
            }
            let rows = self.open_elsewhere(state, tabs, Some(&computer));
            if rows.is_empty() {
                continue;
            }
            let id = computer.as_ref().map(|c| c.id.as_str());
            if let Ok(list) = self.host.stored_rows(id, None, true).await {
                let visible: HashMap<_, _> = list
                    .into_iter()
                    .filter(|row| !row.hidden)
                    .map(|row| (row.path.clone(), row))
                    .collect();
                let mut mem = self.mem();
                for (summary, computer) in rows {
                    let Some(row) = visible.get(&summary.session_path) else {
                        continue;
                    };
                    // The owner answers this read itself, while `stored_session` reads this app's copy of its list,
                    // which hears of a new session a moment later: the id printed from here must resolve meanwhile.
                    // A bot's chat resolves through the bot registry only (`stored_rows`).
                    if row.bot_chat_id.is_none() && row.path.ends_with(".jsonl") {
                        mem.stored.set(&row.id, row.clone());
                    }
                    shown.push((summary, computer));
                }
            }
        }
        shown
    }

    /// `#find`: every way an agent names a session, the first match wins: a tab id; an id the tab had before a
    /// relaunch; the saved (stock) id or the exact session reference listed by a bot; a unique prefix of a tab id or of that saved id;
    /// the id of a tab that closed, in any launch (`fate_of`); the title, exactly or by a unique prefix in any case
    /// (a hidden session's title is private and never matched); then a saved session no tab holds (`stored_session`).
    /// An ambiguous name fails, naming the candidates.
    pub async fn find(
        &self,
        tabs: &[ControlTab],
        session: &str,
        device: Option<&Option<ControlDevice>>,
    ) -> R<Found> {
        let name = unquoted(session);
        let state = self.host.state();
        let only = |matches: Vec<&ControlTab>| -> R<Option<ControlTab>> {
            if matches.len() > 1 {
                return fail(format!(
                    "\"{name}\" matches several sessions: {}. Use the saved id of the one you mean.",
                    matches
                        .iter()
                        .take(6)
                        .map(|tab| format!("{} {}", tab.tab_id, named(tab)))
                        .collect::<Vec<_>>()
                        .join("; ")
                ));
            }
            Ok(matches.first().map(|tab| (*tab).clone()))
        };
        let listed = self.mem().stored.get(&name).cloned();
        let mut tab = tabs
            .iter()
            .find(|entry| entry.tab_id == name)
            .or_else(|| tabs.iter().find(|entry| entry.former_ids.contains(&name)))
            .or_else(|| {
                tabs.iter().find(|entry| {
                    saved_id_of_path(entry.session_path.as_deref()).as_deref()
                        == Some(name.as_str())
                })
            })
            .cloned();
        // Bot workers publish the session path, which can be a native thread id rather than a stock
        // file. Resolve only references the host knows, without treating arbitrary input as a path.
        if tab.is_none() && !name.is_empty() {
            tab = only(
                tabs.iter()
                    .filter(|entry| {
                        device.is_none_or(|wanted| {
                            entry.device.as_deref() == wanted.as_ref().map(|d| d.id.as_str())
                        }) && (entry.session_path.as_deref() == Some(name.as_str())
                            || entry
                                .native_handle
                                .as_ref()
                                .is_some_and(|h| h.native_id == name))
                    })
                    .collect(),
            )?;
        }
        if tab.is_none() {
            tab = listed.as_ref().and_then(|row| self.live_tab(tabs, row));
        }
        if tab.is_none() && len16(&name) >= SESSION_PREFIX_MIN {
            tab = match only(
                tabs.iter()
                    .filter(|entry| entry.tab_id.starts_with(&name))
                    .collect(),
            )? {
                Some(tab) => Some(tab),
                None => only(
                    tabs.iter()
                        .filter(|entry| {
                            saved_id_of_path(entry.session_path.as_deref())
                                .is_some_and(|id| id.starts_with(&name))
                        })
                        .collect(),
                )?,
            };
        }
        if let Some(tab) = tab {
            return Ok(Found {
                target: Some(Target::Tab(Box::new(tab))),
                ..Found::default()
            });
        }
        // A tab that closed, whoever closed it and in whichever launch: its id still names the saved session it held
        // (or the tab that has it open again). A deleted session's id names what became of it.
        let fate = self.fate_of(&state, &name);
        if let Some(fate) = &fate
            && fate.state == FateState::Deleted
        {
            return Ok(Found {
                gone: Some(fate.clone()),
                ..Found::default()
            });
        }
        if let Some(fate) = &fate
            && let Some(path) = fate.session.path.as_deref()
            && saved_id_of_path(Some(path)).as_deref() != Some(name.as_str())
        {
            let held = self
                .mem()
                .stored
                .values()
                .find(|row| row.path == path && row.device == fate.session.device)
                .cloned();
            let mut closed = held
                .filter(|_| fate.session.native_handle.is_none())
                .unwrap_or_else(|| StoredSession {
                    id: name.clone(),
                    path: path.to_owned(),
                    title: fate.session.title.clone(),
                    first_message: String::new(),
                    cwd: fate.session.cwd.clone(),
                    modified: String::new(),
                    messages: 0,
                    status: String::new(),
                    hidden: fate.session.hidden,
                    device: fate.session.device.clone(),
                    device_name: fate
                        .session
                        .device
                        .as_ref()
                        .and_then(|id| state.device(id).map(|device| device.name.clone())),
                    ..StoredSession::default()
                });
            closed.native_handle.clone_from(&fate.session.native_handle);
            let target = match self.live_tab(tabs, &closed) {
                Some(tab) => Target::Tab(Box::new(tab)),
                None => Target::Stored(Box::new(closed)),
            };
            return Ok(Found {
                target: Some(target),
                ..Found::default()
            });
        }
        let wanted = name.to_lowercase();
        let titled: Vec<&ControlTab> = tabs.iter().filter(|entry| !entry.hidden).collect();
        let title_of = |entry: &ControlTab| -> String {
            let title = if entry.title.is_empty() {
                entry.task.as_deref().unwrap_or("")
            } else {
                entry.title.as_str()
            };
            trim(title).to_lowercase()
        };
        // A session open in a tab no window of this app holds owns its title as much as a tab here does: a title both
        // hold is ambiguous, and a tab whose title only starts with a name that session holds whole is not the one meant.
        let away: Vec<(String, String)> = self
            .visible_elsewhere(&state, tabs, None)
            .await
            .into_iter()
            .map(|(summary, computer)| {
                let title = summary
                    .title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .or(summary.auto_title.clone())
                    .unwrap_or_default();
                let id = summary
                    .session_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .map_or_else(String::new, |id| format!("saved id {id}, "));
                (
                    trim(&title).to_lowercase(),
                    format!(
                        "\"{}\" ({id}{})",
                        one_line(&title, 80),
                        open_in_text(&computer, summary.open_for.as_deref())
                    ),
                )
            })
            .collect();
        let holders = |matches: &dyn Fn(&str) -> bool| -> R<(Option<ControlTab>, bool)> {
            let here: Vec<&&ControlTab> = titled
                .iter()
                .filter(|entry| matches(&title_of(entry)))
                .collect();
            let there: Vec<&(String, String)> = away
                .iter()
                .filter(|entry| !entry.0.is_empty() && matches(&entry.0))
                .collect();
            if here.len() + there.len() > 1 {
                return fail(format!(
                    "\"{name}\" matches several sessions: {}. Use the saved id of the one you mean.",
                    here.iter()
                        .map(|entry| format!("{} {}", entry.tab_id, named(entry)))
                        .chain(there.iter().map(|entry| entry.1.clone()))
                        .take(6)
                        .collect::<Vec<_>>()
                        .join("; ")
                ));
            }
            Ok((
                here.first().map(|entry| (***entry).clone()),
                !there.is_empty(),
            ))
        };
        let exact = holders(&|title| title == wanted)?;
        let by_title = match exact.0 {
            Some(tab) => Some(tab),
            None if !exact.1 && len16(&wanted) >= TITLE_PREFIX_MIN => {
                holders(&|title| title.starts_with(&wanted))?.0
            }
            None => None,
        };
        if let Some(tab) = by_title {
            return Ok(Found {
                target: Some(Target::Tab(Box::new(tab))),
                ..Found::default()
            });
        }
        // A saved id a tombstone names is listed by no index any more (and a row an earlier list printed is stale).
        if let Some(at) = state.deleted_at_id(&name) {
            return Ok(Found {
                gone: Some(SessionFate {
                    session: FatedSession {
                        ids: vec![name.clone()],
                        ..FatedSession::default()
                    },
                    throwaway: false,
                    state: FateState::Deleted,
                    at,
                    by: fate_by::APP.to_owned(),
                }),
                ..Found::default()
            });
        }
        let (row, gaps) = self.stored_session(&name, device).await?;
        let target = row.map(|row| match self.live_tab(tabs, &row) {
            Some(tab) => Target::Tab(Box::new(tab)),
            None => Target::Stored(Box::new(row)),
        });
        Ok(Found {
            target,
            gone: None,
            gaps,
        })
    }

    /// `#storedSession`: a saved session by stock id, unique id prefix or exact title: the rows the last stored
    /// lists printed first, then a fresh read of the index of `device` (this computer when `Some(None)`). With
    /// `device` None, a name not saved here is looked up on every paired device too. Keep partial
    /// publications distinct from devices that did not answer.
    pub async fn stored_session(
        &self,
        session: &str,
        device: Option<&Option<ControlDevice>>,
    ) -> R<(Option<StoredSession>, LookupGaps)> {
        let where_: Option<Option<String>> =
            device.map(|device| device.as_ref().map(|device| device.id.clone()));
        let find = || -> R<Option<StoredSession>> {
            let rows: Vec<StoredSession> = self
                .mem()
                .stored
                .values()
                .filter(|row| where_.as_ref().is_none_or(|wanted| row.device == *wanted))
                .cloned()
                .collect();
            if let Some(exact) = rows.iter().find(|row| row.id == session) {
                return Ok(Some(exact.clone()));
            }
            let several = |matches: Vec<&StoredSession>| -> R<Option<StoredSession>> {
                if matches.len() > 1 {
                    return fail(format!(
                        "\"{session}\" matches several saved sessions: {}. Use the full id.",
                        matches
                            .iter()
                            .take(6)
                            .map(|row| if row.hidden {
                                "(hidden from agents)".to_owned()
                            } else {
                                format!("{} \"{}\"", row.id, one_line(&stored_title(row), 60))
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    ));
                }
                Ok(matches.first().map(|row| (*row).clone()))
            };
            // A closed CLI worker is listed by its backend-specific journal ref. Compare
            // candidate refs only against rows in this caller's device-scoped catalog.
            if !session.is_empty() {
                let journals = journal_refs(session);
                if let Some(row) = several(
                    rows.iter()
                        .filter(|row| {
                            row.path == session
                                || journals.contains(&row.path)
                                || row
                                    .native_handle
                                    .as_ref()
                                    .is_some_and(|h| h.native_id == session)
                        })
                        .collect(),
                )? {
                    return Ok(Some(row));
                }
            }
            let wanted = session.to_lowercase();
            let by_prefix = if len16(session) >= SESSION_PREFIX_MIN {
                several(
                    rows.iter()
                        .filter(|row| row.id.starts_with(session))
                        .collect(),
                )?
            } else {
                None
            };
            if by_prefix.is_some() {
                return Ok(by_prefix);
            }
            several(
                rows.iter()
                    .filter(|row| !row.hidden && trim(&stored_title(row)).to_lowercase() == wanted)
                    .collect(),
            )
        };
        let mut gaps = LookupGaps::default();
        if let Some(known) = find()? {
            return Ok((Some(known), gaps));
        }
        let load = |device_id: Option<String>| async move {
            let rows = self
                .over_link(LinkRead::Retry, device_id.as_deref(), || {
                    self.host.stored_lookup(device_id.as_deref())
                })
                .await;
            let (rows, incomplete) = match rows {
                Ok(rows) => rows,
                // This computer's index is read through omp's own session code (the stock helper): its error alone said
                // nothing of what the call did or that it can pass later.
                Err(error) => {
                    if device_id.is_some() || error.is_tool() {
                        return Err(error);
                    }
                    return fail(format!(
                        "This computer's list of saved sessions could not be read ({}), so \"{session}\" was not looked up and nothing was done. Try again in a moment.",
                        error.message()
                    ));
                }
            };
            let mut mem = self.mem();
            for row in rows {
                mem.stored.set(&row.id.clone(), row);
            }
            Ok(incomplete)
        };
        if let Some(device) = device {
            if let Some(device) = device {
                self.reach(device.clone()).await?;
            }
            if load(device.as_ref().map(|device| device.id.clone())).await? {
                gaps.incomplete.push(
                    device
                        .as_ref()
                        .map_or_else(|| "this computer".into(), |d| d.name.clone()),
                );
            }
            return Ok((find()?, gaps));
        }
        if load(None).await? {
            gaps.incomplete.push("this computer".into());
        }
        if let Some(local) = find()? {
            return Ok((Some(local), gaps));
        }
        let paired = self.host.state().devices.clone();
        let lookups = paired.iter().map(|device| {
            let load = &load;
            super::util::join::boxed(async move {
                let reached = self.reach(device.clone()).await?;
                load(Some(reached.id)).await
            })
        });
        let results = super::util::join::all(lookups.collect()).await;
        for (device, result) in paired.iter().zip(results) {
            match result {
                Err(_) => gaps.offline.push(device.name.clone()),
                Ok(true) => gaps.incomplete.push(device.name.clone()),
                Ok(false) => {}
            }
        }
        Ok((find()?, gaps))
    }

    /// A tab id can look like a saved id. Diagnose it only after the saved lookup
    /// missed, and only from an actual current or former tab on the requested host.
    pub(super) fn missing_reopen(
        &self,
        caller: &ControlTab,
        id: &str,
        target: &DeviceScope,
        gaps: LookupGaps,
    ) -> Fail {
        let state = self.host.state();
        let on_target = |device: Option<&str>| {
            target
                .as_ref()
                .is_none_or(|d| device == d.as_ref().map(|d| d.id.as_str()))
        };
        if let Some(tab) = state
            .tabs(&caller.tab_id)
            .unwrap_or_default()
            .iter()
            .find(|tab| {
                on_target(tab.device.as_deref())
                    && (tab.tab_id == id || tab.former_ids.iter().any(|old| old == id))
            })
        {
            if tab.hidden {
                return Fail::Tool(HIDDEN_SESSION.into());
            }
            let action = if tab.tab_id == caller.tab_id {
                "This is your current tab.".to_owned()
            } else {
                format!(
                    "Use open tab {} directly with momo_session_read or momo_session_send.",
                    tab.tab_id
                )
            };
            return Fail::Tool(format!(
                "\"{id}\" is a tab id. {action} Reopen takes a saved id from momo_sessions with scope stored{}.",
                gaps.describe()
            ));
        }
        if let Some(fate) = self.fate_of(&state, id)
            && on_target(fate.session.device.as_deref())
        {
            if fate.state == FateState::Deleted {
                return session_deleted(id, fate);
            }
            if fate.session.hidden {
                return Fail::Tool(HIDDEN_SESSION.into());
            }
            if fate.session.path.as_deref() != Some(id)
                && saved_id_of_path(fate.session.path.as_deref()).as_deref() != Some(id)
                && fate
                    .session
                    .native_handle
                    .as_ref()
                    .is_none_or(|handle| handle.native_id != id)
            {
                return Fail::Tool(format!(
                    "\"{id}\" was a tab id for a closed session. For reopen use its saved id from momo_sessions with scope stored{}.",
                    gaps.describe()
                ));
            }
        }
        let place = match target {
            Some(Some(target)) => format!("on {}", target.name),
            Some(None) => "on this computer".to_owned(),
            None => "on this computer or a paired device".to_owned(),
        };
        Fail::Tool(format!(
            "Could not find saved session \"{id}\" {place}{}. Check momo_sessions with scope stored and the owning device. Use the saved id from a row marked for reopen.",
            gaps.describe()
        ))
    }

    /// `#resolveAny`: an open session, or a saved one (open in a tab: that tab). `device`: where a saved id is looked up.
    pub async fn resolve_any(
        &self,
        tabs: &[ControlTab],
        session: &str,
        caller: &ControlTab,
        verb: &str,
        device: DeviceScope,
    ) -> R<Target> {
        let found = self.find(tabs, session, device.as_ref()).await?;
        if let Some(gone) = found.gone {
            return Err(session_deleted(&unquoted(session), gone));
        }
        let Some(target) = found.target else {
            let where_ = match &device {
                Some(Some(device)) => format!("on {}", device.name),
                Some(None) => "on this computer".to_owned(),
                None => "on this computer or a paired device".to_owned(),
            };
            return fail(format!(
                "No session \"{session}\" open in this app or saved {where_}{}. Call momo_sessions (scope app for open ones, scope stored for saved ones, with device for a paired device's) and use an id it lists.",
                found.gaps.describe()
            ));
        };
        let Target::Tab(tab) = target else {
            return Ok(target);
        };
        if tab.tab_id == caller.tab_id {
            return fail(format!(
                "You cannot {verb} your own session with this tool."
            ));
        }
        Ok(Target::Tab(Box::new(
            self.reach_tab(&tab, &caller.tab_id).await?,
        )))
    }

    /// `#open`: a session that has to be open in a tab, named any way `find` reads (never the caller itself unless
    /// `allow_self`). One saved and open in a tab elsewhere is joined through a view of that tab (`join`); one open
    /// nowhere fails with the call that opens it. `reach`: a paired device's tab is waited for while its link comes
    /// back.
    pub async fn open(
        &self,
        tabs: &[ControlTab],
        session: &str,
        caller: &ControlTab,
        verb: &str,
        options: OpenOptions,
    ) -> R<ControlTab> {
        let found = self.find(tabs, session, None).await?;
        if let Some(gone) = found.gone {
            return Err(session_deleted(&unquoted(session), gone));
        }
        let Some(target) = found.target else {
            return fail(format!(
                "No session \"{session}\" open in this app or saved{}. Check momo_sessions (scope app or stored) and follow the row's instructions.{}",
                found.gaps.describe(),
                if verb == "send to" {
                    " For a bot's Home use bot:<name> here or bot:<name>@<device> on a paired device."
                } else {
                    ""
                }
            ));
        };
        let tab = match target {
            Target::Tab(tab) => *tab,
            Target::Stored(row) => self.join_stored(caller, &row, verb).await?,
        };
        if !options.allow_self && tab.tab_id == caller.tab_id {
            return fail(format!(
                "You cannot {verb} your own session with this tool."
            ));
        }
        if options.reach {
            self.reach_tab(&tab, &caller.tab_id).await
        } else {
            Ok(tab)
        }
    }

    /// `#joinStored`: a saved session no tab of this app held when it was named, as its computer lists it now: the
    /// tab of this app that holds it since, else a view of the tab that holds it elsewhere (`join`). One open nowhere
    /// this app can see fails with the call that opens it, and one whose computer's list cannot be read now fails
    /// saying so.
    pub async fn join_stored(
        &self,
        caller: &ControlTab,
        row: &StoredSession,
        verb: &str,
    ) -> R<ControlTab> {
        let now = match self.rejoin(caller, row).await? {
            Rejoined::Held(tab) => return Ok(tab),
            Rejoined::Joined(joined) => {
                // A view made only to reach the session for this call closes when the call ends (`let_go_joined`);
                // one made to show it stays, as does one a caller outside Momo waits on.
                if matches!(verb, "send to" | "answer" | "report to" | "merge") {
                    self.remember_joined(caller, &joined);
                }
                return Ok(joined);
            }
            Rejoined::Nowhere(now) => now,
        };
        if now.history_only {
            return fail(super::text::HISTORY_ONLY);
        }
        if now.native_handle.is_some() {
            // This is still the closed tab's record. The owner did not list
            // its journal and the old tab id cannot serve as a saved id.
            return fail(
                "The owning computer did not list a saved id for this tab. Check momo_sessions with scope stored on that computer.",
            );
        }
        // What a computer lists as held is its windows' tabs and the tabs it runs for devices that are attached. A
        // paired device's tab restored by a relaunch and not shown since runs no omp and tells no computer.
        fail(format!(
            "\"{}\" ({}) is saved{} and not open in any tab Momo can see: no tab of this app, and none {} lists. A paired computer may still show it in a tab that has not started since a relaunch (it starts when the person shows it there), which no other computer sees. To {verb} it now, open it with momo_session_open {{\"reopen\":\"{}\"}} and {verb} it by the id that returns: a tab elsewhere that shows it then views that tab's omp, never a second omp (momo_session_read reads it without opening).",
            one_line(&stored_title(&now), 80),
            now.id,
            now.device_name
                .as_deref()
                .map_or_else(String::new, |name| format!(" on {name}")),
            self.where_of(row),
            now.id
        ))
    }

    pub(super) fn remember_joined(&self, caller: &ControlTab, joined: &ControlTab) {
        if super::ptc::remember_joined(&joined.tab_id) {
            return;
        }
        self.mem()
            .joined
            .entry(caller.tab_id.clone())
            .or_default()
            .push(joined.tab_id.clone());
    }

    /// The computer a saved row is on, as the lines name it.
    fn where_of(&self, row: &StoredSession) -> String {
        row.device_name
            .clone()
            .or_else(|| {
                row.device
                    .as_deref()
                    .and_then(|id| self.host.state().device(id).map(|home| home.name.clone()))
            })
            .unwrap_or_else(|| "this computer".to_owned())
    }

    /// `join_stored` without its refusal: the row as its computer lists it now when no tab anywhere holds it.
    pub async fn rejoin(&self, caller: &ControlTab, row: &StoredSession) -> R<Rejoined> {
        let home = row
            .device
            .as_deref()
            .and_then(|id| self.host.state().device(id).cloned());
        let where_ = self.where_of(row);
        let now = async {
            if let Some(home) = &home {
                self.reach(home.clone()).await?;
            }
            let rows = self
                .over_link(LinkRead::Retry, row.device.as_deref(), || {
                    self.host.stored(row.device.as_deref(), None)
                })
                .await?;
            // A remembered tab carries a provider id, while the owner's saved
            // list carries its journal. Cache only an id the list actually returned.
            let journal =
                super::sessions::native_history_ref(&row.path, row.native_handle.as_ref());
            let path = journal.as_deref().unwrap_or(&row.path);
            if let Some(current) = rows.into_iter().find(|entry| entry.path == path) {
                self.mem().stored.set(&current.id, current.clone());
                return Ok::<_, Fail>(current);
            }
            Ok(row.clone())
        }
        .await;
        let now = match now {
            Ok(now) => now,
            Err(error) if error.is_tool() => return Err(error),
            Err(error) => {
                return fail(format!(
                    "What {where_} holds could not be read now ({}), so whether a tab there has \"{}\" ({}) open is not known: nothing was sent. Try again in a moment.",
                    error.message(),
                    one_line(&stored_title(row), 80),
                    row.id
                ));
            }
        };
        let state = self.host.state();
        if let Some(live) = self.live_tab(&state.tabs(&caller.tab_id).unwrap_or_default(), &now) {
            return Ok(Rejoined::Held(live));
        }
        if now.hidden {
            return fail("The user hid that session from other agents.");
        }
        if now.elsewhere.is_none() {
            return Ok(Rejoined::Nowhere(now));
        }
        let (tab, kept) = self.join(caller, &now, None).await?;
        Ok(if kept {
            Rejoined::Held(tab)
        } else {
            Rejoined::Joined(tab)
        })
    }

    pub(super) async fn join_resolved(
        &self,
        caller: &ControlTab,
        row: &StoredSession,
        resume_handle: Option<crate::agent::ResumeHandle>,
    ) -> R<ControlTab> {
        self.join(caller, row, resume_handle)
            .await
            .map(|(tab, _)| tab)
    }

    /// `#join`: use a saved session's existing holder or make a mirror. Only
    /// the new mirror may be released after a send, answer or report.
    async fn join(
        &self,
        caller: &ControlTab,
        row: &StoredSession,
        resume_handle: Option<crate::agent::ResumeHandle>,
    ) -> R<(ControlTab, bool)> {
        let home = row
            .device
            .as_deref()
            .and_then(|id| self.host.state().device(id).cloned());
        if let Some(home) = home {
            self.reach(home).await?;
        }
        let spawned = self
            .host
            .spawn(
                &caller.tab_id,
                &SpawnRequest {
                    session_path: Some(row.path.clone()),
                    device: Some(row.device.clone()),
                    join: true,
                    resume_handle,
                    ..SpawnRequest::default()
                },
            )
            .await?;
        self.when_ready(&spawned.tab_id, &caller.tab_id, None)
            .await?;
        let joined = self.host.state().tabs(&caller.tab_id).and_then(|tabs| {
            tabs.into_iter()
                .find(|entry| entry.tab_id == spawned.tab_id)
        });
        let Some(mut joined) = joined else {
            return fail(format!(
                "\"{}\" was joined as {}, and that tab closed again.",
                one_line(&stored_title(row), 80),
                spawned.tab_id
            ));
        };
        // A view just attached names nothing until its omp says: it is the saved session it joined.
        if joined.title.is_empty() && joined.task.as_deref().is_none_or(str::is_empty) {
            joined.title = stored_title(row);
        }
        let kept = spawned.kept_holder(Some(&joined));
        Ok((joined, kept))
    }

    /// `#whenReady`: waits for a started tab to be ready, however long its start takes (queued, an omp slow to
    /// answer, a paired host's link down): a live start is never a failed one. Only a tab that closed, exited or
    /// reads `error` fails it, with the reason its omp gave (`start_failure`). `recover_until` is for a tab that was
    /// ready and then refused a command: an `error` it reads may still turn ready, so it is waited out until then.
    /// Every snapshot main pushes is looked at, so a ready that held between two pushes counts.
    pub async fn when_ready(
        &self,
        tab_id: &str,
        caller_tab_id: &str,
        recover_until: Option<Instant>,
    ) -> R<()> {
        enum Seen {
            Ready,
            Failed(String),
        }
        loop {
            let seen = self
                .host
                .wait_for(Some(self.tuning.ready_poll_ms), |state| {
                    let tab = state
                        .tabs(caller_tab_id)
                        .and_then(|tabs| tabs.into_iter().find(|entry| entry.tab_id == tab_id));
                    let Some(tab) = tab else {
                        return Some(Seen::Failed(
                            "The new session's tab closed before it was ready.".to_owned(),
                        ));
                    };
                    match tab.status {
                        TabStatus::Ready | TabStatus::Running => Some(Seen::Ready),
                        TabStatus::Exited => Some(Seen::Failed(start_failure(&tab))),
                        // Another omp still holds the session: the tab opens it by itself once that omp lets go.
                        TabStatus::Error if !tab.session_held => match recover_until {
                            Some(until) if Instant::now() < until => None,
                            _ => Some(Seen::Failed(start_failure(&tab))),
                        },
                        _ => None,
                    }
                })
                .await;
            match seen {
                Some(Seen::Ready) => return Ok(()),
                Some(Seen::Failed(message)) => return fail(message),
                None => {}
            }
        }
    }

    /// `#ownClosed`: a saved session the caller opened whose tab was closed: this launch, or recorded under the
    /// caller's session.
    pub fn own_closed(&self, state: &HostState, caller: &ControlTab, row: &StoredSession) -> bool {
        let path = row.path.as_str();
        let device = row.device.as_deref();
        if let Some(handle) = &row.native_handle {
            // Two providers can use the same raw id. Only the exact closed tab's
            // journal entry proves who opened this native worker.
            return self.fates().find(&row.id).is_some_and(|fate| {
                let child = &fate.session;
                child.native_handle.as_ref() == Some(handle)
                    && child.path.as_deref() == Some(path)
                    && child.device.as_deref() == device
                    && caller.saved_identity().is_some_and(|(opener, home)| {
                        child.opened_by_session.as_deref() == Some(opener)
                            && child.opened_by_device.as_deref() == Some(home)
                    })
            });
        }
        if self
            .mem()
            .closed_openers
            .get(&receiver_key(path, device))
            .is_some_and(|opener| opener == &caller.tab_id)
        {
            return true;
        }
        let Some((session_path, opener_device)) = caller.saved_identity() else {
            return false;
        };
        if let Some(fate) = self.fates().of(path, device)
            && fate.session.opened_by_session.is_some()
        {
            return fate.session.opened_by_session.as_deref() == Some(session_path)
                && fate.session.opened_by_device.as_deref() == Some(opener_device);
        }
        state
            .closed_children
            .iter()
            .rev()
            .find(|child| child.path == path && child.device.as_deref() == device)
            .is_some_and(|child| {
                child.opened_by_session == session_path
                    && child.opened_by_device.as_deref() == Some(opener_device)
            })
    }

    /// `#sendTarget`: where a message goes: an open session (`open`), or a child the caller opened whose tab was
    /// closed once its work was done, opened again in the background, since the message is more work for it.
    pub async fn send_target(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        session: &str,
    ) -> R<ControlTab> {
        let found = self.find(tabs, session, None).await?.target;
        let row = match found {
            Some(Target::Stored(row))
                if !row.hidden
                    && !row.history_only
                    && self.own_closed(&self.host.state(), caller, &row) =>
            {
                row
            }
            _ => {
                return self
                    .open(tabs, session, caller, "send to", OpenOptions::default())
                    .await;
            }
        };
        let home = row
            .device
            .as_deref()
            .and_then(|id| self.host.state().device(id).cloned());
        if let Some(home) = home {
            self.reach(home).await?;
        }
        let spawned = self
            .host
            .spawn(
                &caller.tab_id,
                &SpawnRequest {
                    session_path: Some(
                        super::sessions::native_history_ref(&row.path, row.native_handle.as_ref())
                            .unwrap_or_else(|| row.path.clone()),
                    ),
                    device: Some(row.device.clone()),
                    ..SpawnRequest::default()
                },
            )
            .await;
        let spawned = match spawned {
            Ok(spawned) => spawned,
            Err(Fail::FolderMissing { folder, saved }) => {
                return fail(self.folder_gone(
                    &folder,
                    saved.as_ref(),
                    &unquoted(session),
                    &row.path,
                    row.device.as_deref(),
                    Wanted::Send,
                ));
            }
            Err(error) => return Err(error),
        };
        self.when_ready(&spawned.tab_id, &caller.tab_id, None)
            .await?;
        match self.host.state().tabs(&caller.tab_id).and_then(|tabs| {
            tabs.into_iter()
                .find(|entry| entry.tab_id == spawned.tab_id)
        }) {
            Some(tab) => Ok(tab),
            None => fail(format!(
                "\"{}\" was opened again as {}, and its tab closed before the message.",
                one_line(&stored_title(&row), 80),
                spawned.tab_id
            )),
        }
    }

    /// `#folderGone`: what a caller is told when a saved session cannot open because the folder it worked in is gone
    /// (a session never opens in another folder): what removed the folder, whether anything was lost, and the call
    /// that goes on from here. One text for a reopen and for a message to a closed child.
    pub fn folder_gone(
        &self,
        folder: &str,
        saved: Option<&SavedFolder>,
        session: &str,
        path: &str,
        device: Option<&str>,
        wanted: Wanted,
    ) -> String {
        let read = format!("momo_session_read {{\"session\":\"{session}\"}}");
        if let Some(saved) = saved {
            let reopen = serde_json::to_string(&json!({ "reopen": session, "restore": true }))
                .unwrap_or_default();
            return format!(
                "The folder this saved session worked in ({folder}) was removed by Momo's disk care, which saved it first (saved worktree {}{}, removed {}). Put it back and open the session there with momo_session_open {reopen}{}; the person can also restore it from Work tree › Saved worktrees on the computer that holds it.",
                saved.id,
                saved
                    .branch
                    .as_deref()
                    .filter(|branch| !branch.is_empty())
                    .map_or_else(String::new, |branch| format!(", branch {branch}")),
                crate::aimemory::value::iso(saved.removed_at.max(0.0) as u64),
                if wanted == Wanted::Send {
                    ", then send your message to the id that returns"
                } else {
                    ""
                }
            );
        }
        // The control tools remove a finished child's worktree themselves once its work landed: then nothing was lost.
        let state = self.host.state();
        let landed = state.closed_children.iter().rev().find(|child| {
            child.path == path && child.device.as_deref() == device && child.cwd != folder
        });
        let why = match landed {
            Some(landed) => format!(
                ": Momo removed that worktree when it closed the session on {}, because its work had landed (clean tree, its branch in {}), so nothing was lost",
                &crate::aimemory::value::iso(landed.closed_at.max(0.0) as u64)[..10],
                landed.cwd
            ),
            None => " and nothing of it was saved".to_owned(),
        };
        let mut next = serde_json::Map::new();
        next.insert("message".into(), json!("…"));
        if let Some(landed) = landed {
            next.insert("folder".into(), json!(landed.cwd));
        }
        next.insert("worktree".into(), json!(true));
        let next = serde_json::to_string(&next).unwrap_or_default();
        format!(
            "The folder this saved session worked in no longer exists ({folder}){why}. A session opens only in the folder it worked in, so this one takes no more work{}. Give the follow-up to a new session (momo_session_open {next}) and name this one in its brief: its transcript stays readable with {read}.",
            if wanted == Wanted::Send {
                " and your message was not delivered"
            } else {
                ""
            }
        )
    }

    /// `#refuseInUse`: refuses a stop, close or delete `needsPersonTurn` holds back, asked in a turn the person's own
    /// message did not start (that rule stands), and keeps it as a pending cleanup: its caller is told the list
    /// once, at the start of its next turn the person starts (`personTyped`), when the same call works. A caller
    /// that is no tab (a process outside Momo) has no such turn, so nothing is kept for it.
    pub fn refuse_in_use<T>(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        target: &ControlTab,
        flags: StopFlags,
    ) -> R<T> {
        let kept = tabs.iter().any(|tab| tab.tab_id == caller.tab_id);
        if kept {
            let at = self.now();
            self.cleanups().add(cleanup_of(caller, target, flags, at));
        }
        fail(format!(
            "{}{}",
            in_use_refusal(target, flags),
            if kept {
                " Momo kept this as a pending cleanup: it lists it to you at the start of your next turn the user's own message starts, and the same call works then."
            } else {
                ""
            }
        ))
    }
}
