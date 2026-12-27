//! Sessions the user deleted, a tombstone per session file (was `src/main/deleted-sessions.ts`). A deleted session is
//! gone for good: every path that could bring it back as a tab or a row asks here first: a saved layout
//! (`pool::layout`), a turn-resume marker (`resume`), a reopen or a paired device's `tab.open` (`pool`'s `blocked`),
//! the session index and a paired device's question (main, through the hub kind `deleted`).
//!
//! Distinct from a session that was never written: a new session's first turn cut off before stock wrote its file has
//! no file either, but it was never deleted, so its marker still continues it. Only a file someone deleted lands here.
//!
//! Kept in `<userData>/deleted-sessions.json` (0600, a JSON array of `{path, device?, at}`, oldest first); session paths
//! are never reused (each holds its own id), so a tombstone can never hide a different session. Bounded by count; the
//! oldest go first. A tombstone of this computer names its file as node's `path.resolve` spells it, and a question is
//! read the same way; a paired device's path is compared as it came. Saved through `write_kept`: on a full disk the
//! tombstone stays in memory and is saved when there is room.
//!
//! A Provider CLI / Direct API session is named by its native id, which two backends may share on one computer (a Claude
//! Code and a Codex session can carry the same id): its tombstone carries the `backend` that owned it and blocks only
//! that backend's session. A tombstone with no `backend` (every stock `.jsonl` one, and a paired device's notice that
//! names none) blocks the path whatever asks; a question that names no backend is blocked by any tombstone of the path.
//!
//! A session handed to a paired computer (`remote::handoff` on the receiving side) is a tombstone here too, carrying
//! the transfer: pending from before the first byte crosses until the other computer confirms it took the session
//! (the tombstone then names its path there) or durably refused it (the entry goes). Pending blocks every revival
//! like any tombstone, so this computer never runs a writer on a session the other one may own.

use crate::relock::Relock;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::agent::registry::AdapterRegistry;
use crate::agent::{BackendId, DirectApiProvider, ProviderCliKind};
use crate::agentctl::service::host::{canonical_local_path_key, node_resolve};
use crate::disk::saves::{waiting_content, write_kept};
use crate::hub::{Kind, Out, Outcome, params};
use crate::server::Fault;

pub const MAX_TOMBSTONES: usize = 2000;

#[derive(Clone, Debug, PartialEq)]
struct Tombstone {
    path: String,
    /// The paired host the session lived on; `None`: this computer.
    device: Option<String>,
    /// When it was deleted, epoch milliseconds.
    at: f64,
    /// The session was handed to a paired computer (`ipc::lifecycle` `hand_off`), not deleted.
    handoff: Option<Handoff>,
    /// The Provider CLI / Direct API backend whose native session this was; `None`: any (a stock `.jsonl` file).
    backend: Option<BackendId>,
}

/// A hand-over of this computer's session to the paired computer `device`, under the transfer `id`. While `to` is
/// `None` the transfer is pending: who owns the session is not known yet, so it blocks every revival as a tombstone
/// does (the file stays here) until that computer confirms it took it (`to`, its path there) or durably refused it
/// (the entry goes and the session is this computer's again).
#[derive(Clone, Debug, PartialEq)]
struct Handoff {
    id: String,
    device: String,
    to: Option<String>,
}

/// A commit acknowledges the destination path. An abort additionally says who kept the session.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum HandoffRequest {
    Commit,
    Abort,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(super) enum Settlement {
    Moved {
        #[serde(rename = "sessionPath")]
        path: String,
    },
    Aborted,
    Pending,
}

impl Tombstone {
    fn json(&self) -> Value {
        // An integral time is written as an integer, as `JSON.stringify` wrote `Date.now()`.
        let at = if self.at.fract() == 0.0 && self.at.abs() < 9e15 {
            json!(self.at as i64)
        } else {
            json!(self.at)
        };
        let mut value = match &self.device {
            Some(device) => json!({ "path": self.path, "device": device, "at": at }),
            None => json!({ "path": self.path, "at": at }),
        };
        if let Some(handoff) = &self.handoff {
            let mut moved = json!({ "id": handoff.id, "device": handoff.device });
            if let Some(to) = &handoff.to {
                moved["to"] = json!(to);
            }
            value["handoff"] = moved;
        }
        if let Some(backend) = self.backend {
            value["backend"] = json!(backend);
        }
        value
    }
}

fn handoff_of(item: &Value) -> Option<Handoff> {
    let handoff = item.get("handoff")?;
    let text = |name: &str| {
        handoff
            .get(name)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    Some(Handoff {
        id: text("id")?,
        device: text("device")?,
        to: text("to"),
    })
}

/// A backend that scopes a tombstone: never stock omp, whose sessions are files named by their own path.
fn scoped(backend: Option<BackendId>) -> Option<BackendId> {
    backend.filter(|backend| *backend != BackendId::Omp)
}

/// Logical journal references (`momo-journal:<backend>:<id>`) are not filesystem paths and must never
/// be resolved against the process working directory.
fn is_logical_ref(path: &str) -> bool {
    path.starts_with("momo-journal:")
}

fn key(path: &str, device: Option<&str>) -> String {
    match device {
        Some(device) => format!("{device}\0{path}"),
        None if is_logical_ref(path) => format!("\0{path}"),
        None => format!("\0{}", node_resolve(path)),
    }
}

/// A backend's native session id is no path: it is kept as it came, under the backend that owned it.
fn backend_key(path: &str, device: Option<&str>, backend: BackendId) -> String {
    format!(
        "{}\u{1}{}\0{path}",
        backend.canonical_name(),
        device.unwrap_or("")
    )
}

fn key_of(path: &str, device: Option<&str>, backend: Option<BackendId>) -> String {
    match scoped(backend) {
        Some(backend) => backend_key(path, device, backend),
        None => key(path, device),
    }
}

/// Derived `momo-journal:<backend>:<journal_id>` ref for a local backend-scoped native tombstone, if computable.
fn derived_journal_ref(
    path: &str,
    device: Option<&str>,
    backend: Option<BackendId>,
) -> Option<String> {
    if device.is_some() || is_logical_ref(path) {
        return None;
    }
    let backend = scoped(backend)?;
    let id = AdapterRegistry::journal_id(backend, path)?;
    Some(crate::sessions::journal_ref(backend, &id))
}

/// One file's tombstones, oldest first.
#[derive(Default)]
struct Store {
    file: Option<PathBuf>,
    order: Vec<String>,
    entries: HashMap<String, Tombstone>,
    /// Derived `momo-journal:<backend>:<journal_id>` -> tombstone key in `entries` for local native tombstones.
    journal_refs: HashMap<String, String>,
    /// The last save failed: the disk holds an older list than this one.
    unsaved: std::cell::Cell<bool>,
}

impl Store {
    fn load(file: Option<PathBuf>) -> Store {
        let mut store = Store {
            file,
            ..Store::default()
        };
        let Some(file) = &store.file else {
            return store;
        };
        // No record yet, or a damaged one: nothing was deleted as far as this core knows.
        // What waits for room on a full disk is newer than the file.
        let waiting = waiting_content(file);
        store.unsaved.set(waiting.is_some());
        let Some(items) = waiting
            .or_else(|| std::fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| value.as_array().cloned())
        else {
            return store;
        };
        for item in items {
            let Some(path) = item
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
            else {
                continue;
            };
            let device = item
                .get("device")
                .and_then(Value::as_str)
                .filter(|device| !device.is_empty());
            let at = item.get("at").and_then(Value::as_f64).unwrap_or(0.0);
            let backend = scoped(
                item.get("backend")
                    .and_then(|backend| serde_json::from_value::<BackendId>(backend.clone()).ok()),
            );
            let key = key_of(path, device, backend);
            if !store.entries.contains_key(&key) {
                store.order.push(key.clone());
            }
            if let Some(jref) = derived_journal_ref(path, device, backend) {
                store.journal_refs.insert(jref, key.clone());
            }
            store.entries.insert(
                key,
                Tombstone {
                    path: path.to_owned(),
                    device: device.map(str::to_owned),
                    at,
                    handoff: handoff_of(&item),
                    backend,
                },
            );
        }
        store
    }

    fn get(&self, path: &str, device: Option<&str>) -> Option<&Tombstone> {
        self.get_of(path, device, None)
    }

    /// The tombstone that blocks `path` (on `device`) for `backend`: its own backend's, or one that names none. A
    /// question naming no backend is blocked by any backend's tombstone of the path.
    fn get_of(
        &self,
        path: &str,
        device: Option<&str>,
        backend: Option<BackendId>,
    ) -> Option<&Tombstone> {
        if let Some(found) = self.entries.get(&key(path, device)) {
            return Some(found);
        }
        if device.is_none()
            && is_logical_ref(path)
            && let Some(entry_key) = self.journal_refs.get(path)
            && let Some(found) = self.entries.get(entry_key)
        {
            return Some(found);
        }
        match scoped(backend) {
            Some(backend) => self.entries.get(&backend_key(path, device, backend)),
            // Stock files are never a backend's: no scan for them.
            None if path.ends_with(".jsonl") => None,
            None => self.entries.values().find(|entry| {
                entry.backend.is_some() && entry.path == path && entry.device.as_deref() == device
            }),
        }
    }

    fn add(&mut self, path: &str, device: Option<&str>, at: f64, backend: Option<BackendId>) {
        self.insert(path, device, at, None, backend);
        self.save();
    }

    fn insert(
        &mut self,
        path: &str,
        device: Option<&str>,
        at: f64,
        handoff: Option<Handoff>,
        backend: Option<BackendId>,
    ) {
        let backend = scoped(backend);
        let key = key_of(path, device, backend);
        self.order.retain(|known| *known != key);
        self.order.push(key.clone());
        let path = match (device, backend) {
            (None, None) if !is_logical_ref(path) => node_resolve(path),
            _ => path.to_owned(),
        };
        if let Some(jref) = derived_journal_ref(&path, device, backend) {
            self.journal_refs.insert(jref, key.clone());
        }
        self.entries.insert(
            key,
            Tombstone {
                path,
                device: device.map(str::to_owned),
                at,
                handoff,
                backend,
            },
        );
        // A pending hand-over never ages out: forgetting it would let the session run here while the other computer
        // may own it.
        while self.order.len() > MAX_TOMBSTONES {
            let Some(at) = self.order.iter().position(|key| {
                !self
                    .entries
                    .get(key)
                    .is_some_and(|entry| entry.handoff.as_ref().is_some_and(|h| h.to.is_none()))
            }) else {
                break;
            };
            let oldest = self.order.remove(at);
            if let Some(removed) = self.entries.remove(&oldest)
                && let Some(jref) =
                    derived_journal_ref(&removed.path, removed.device.as_deref(), removed.backend)
                && self.journal_refs.get(&jref).map(String::as_str) == Some(oldest.as_str())
            {
                self.journal_refs.remove(&jref);
            }
        }
    }

    /// Records that this computer's session at `path` is being handed to `device` under the transfer `id`, saved
    /// before anything crosses: an error leaves no record, and the hand-over must not start.
    fn begin_handoff(&mut self, path: &str, id: &str, device: &str, at: f64) -> Result<(), Fault> {
        if self.get(path, None).is_some() {
            return Err(Fault::new(
                "session_deleted",
                "The session was deleted or handed to another computer",
            ));
        }
        let handoff = Handoff {
            id: id.to_owned(),
            device: device.to_owned(),
            to: None,
        };
        self.insert(path, None, at, Some(handoff), None);
        if let Err(fault) = self.save_checked() {
            self.remove(path, None);
            return Err(fault);
        }
        Ok(())
    }

    /// Ends the pending transfer `id` of `path`: `to` (the other computer's path) when it took the session, which then
    /// stays a tombstone here; `None` when it durably refused it, which gives the session back. False when `path`
    /// has no pending transfer `id`.
    fn settle_handoff(&mut self, path: &str, id: &str, to: Option<&str>) -> bool {
        let Some(entry) = self.entries.get_mut(&key(path, None)) else {
            return false;
        };
        let Some(handoff) = entry
            .handoff
            .as_mut()
            .filter(|h| h.id == id && h.to.is_none())
        else {
            return false;
        };
        match to {
            Some(to) => {
                handoff.to = Some(to.to_owned());
                // A session handed back to a path that computer once told this one it deleted: its tab opens again.
                let returned = key(to, Some(&handoff.device));
                if self.entries.remove(&returned).is_some() {
                    self.order.retain(|known| *known != returned);
                }
                self.save();
            }
            None => self.remove(path, None),
        }
        true
    }

    /// Only the reply for the current pending record may authorize cleanup of the local copy.
    fn settle_reply(
        &mut self,
        path: &str,
        id: &str,
        request: HandoffRequest,
        reply: &Value,
    ) -> Settlement {
        let to = match (request, reply["state"].as_str()) {
            (HandoffRequest::Commit, _) | (HandoffRequest::Abort, Some("moved")) => {
                let Some(to) = reply["sessionPath"].as_str().filter(|to| !to.is_empty()) else {
                    return Settlement::Pending;
                };
                Some(to)
            }
            (HandoffRequest::Abort, Some("aborted")) => None,
            _ => return Settlement::Pending,
        };
        if !self.settle_handoff(path, id, to) {
            return Settlement::Pending;
        }
        match to {
            Some(to) => Settlement::Moved {
                path: to.to_owned(),
            },
            None => Settlement::Aborted,
        }
    }

    /// The transfers still pending, oldest first.
    fn transfers(&self) -> impl Iterator<Item = (&str, &Handoff)> {
        self.order
            .iter()
            .filter_map(|key| self.entries.get(key))
            .filter_map(|entry| {
                let handoff = entry.handoff.as_ref().filter(|h| h.to.is_none())?;
                Some((entry.path.as_str(), handoff))
            })
    }

    fn pending_handoffs(&self) -> Vec<Value> {
        self.transfers()
            .map(|(path, handoff)| json!({ "path": path, "id": handoff.id, "device": handoff.device }))
            .collect()
    }

    fn pending_for(&self, host: &str) -> Vec<(String, String)> {
        self.transfers()
            .filter(|(_, h)| h.device == host)
            .map(|(path, h)| (path.to_owned(), h.id.clone()))
            .collect()
    }

    fn remove(&mut self, path: &str, device: Option<&str>) {
        if let Err(fault) = self.forget(path, device) {
            eprintln!("[deleted-sessions] not saved: {}", fault.message);
        }
    }

    /// Forgets the tombstone of `path`: a session handed to this computer back at a path it once left from. Fails
    /// while the disk may still hold it, also when an earlier save that forgot it is the one that failed.
    fn forget(&mut self, path: &str, device: Option<&str>) -> Result<(), Fault> {
        let key = key(path, device);
        let known = self.entries.remove(&key).is_some();
        if known {
            self.order.retain(|known| *known != key);
        }
        if known || self.unsaved.get() {
            self.save_checked()?;
        }
        Ok(())
    }

    fn list(&self) -> Vec<Value> {
        self.order
            .iter()
            .filter_map(|key| self.entries.get(key))
            .map(Tombstone::json)
            .collect()
    }

    fn save(&self) {
        if let Err(fault) = self.save_checked() {
            eprintln!("[deleted-sessions] not saved: {}", fault.message);
        }
    }

    fn save_checked(&self) -> Result<(), Fault> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let bytes = Value::Array(self.list()).to_string();
        let saved = write_kept(file, bytes.as_bytes(), Some(0o600), 0o700).map(|_| ());
        self.unsaved.set(saved.is_err());
        saved
    }
}

struct Stores {
    /// Each file a caller named, read once.
    files: HashMap<Option<PathBuf>, Store>,
    /// The profile's file (`initDeletedSessions`): the one the pool, the layout restore and the resume consult.
    current: Option<PathBuf>,
}

static STORES: LazyLock<Mutex<Stores>> = LazyLock::new(|| {
    Mutex::new(Stores {
        files: HashMap::new(),
        current: None,
    })
});

fn stores() -> MutexGuard<'static, Stores> {
    STORES.relock()
}

fn with<T>(file: Option<&Path>, work: impl FnOnce(&mut Store) -> T) -> T {
    let mut stores = stores();
    let file = file.map(Path::to_path_buf);
    let store = stores
        .files
        .entry(file.clone())
        .or_insert_with(|| Store::load(file));
    work(store)
}

fn now_ms() -> f64 {
    crate::clock::wall_ms() as f64
}

/// Keep an open (including one arriving over the paired link) out of the gap between
/// checking the holder and committing its tombstone. Never persist a refused delete.
static MUTATIONS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

/// Told each time a claim ends, for `Mutation::wait`.
static RELEASED: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn mutation_key(path: &str, device: Option<&str>) -> String {
    match device {
        Some(device) => key(path, Some(device)),
        None if path.ends_with(".jsonl") => format!("\0{}", canonical_local_path_key(path)),
        None => format!("\0{path}"),
    }
}

/// Every name of the session at `path` a claim covers. A paired computer resolves the names of its own sessions.
fn mutation_keys(path: &str, device: Option<&str>) -> HashSet<String> {
    match device {
        Some(_) => HashSet::from([mutation_key(path, device)]),
        None => asked_keys(path),
    }
}

pub fn mutating(path: &str, device: Option<&str>) -> bool {
    if MUTATIONS.relock().is_empty() {
        return false;
    }
    let keys = mutation_keys(path, device);
    !MUTATIONS.relock().is_disjoint(&keys)
}

/// The one change of a session under way: a deletion, a rename, a move, a hand-over or a landing. An open of the
/// session is refused meanwhile, whichever of its names it uses.
pub(super) struct Mutation(HashSet<String>);

impl Mutation {
    pub(super) fn begin(path: &str, device: Option<&str>) -> Result<Self, Fault> {
        let mut claim = Self(HashSet::new());
        claim.extend(path, device)?;
        Ok(claim)
    }

    /// Claims `path` too, another name of the same session or the other end of a move. Refused as a whole when anyone
    /// else holds it; what this claim already holds stays.
    pub(super) fn extend(&mut self, path: &str, device: Option<&str>) -> Result<(), Fault> {
        let mut keys = mutation_keys(path, device);
        keys.retain(|key| !self.0.contains(key));
        let mut held = MUTATIONS.relock();
        if !held.is_disjoint(&keys) {
            return Err(Fault::new(
                "session_running",
                "Session is currently being changed",
            ));
        }
        held.extend(keys.iter().cloned());
        self.0.extend(keys);
        Ok(())
    }

    /// Claims this computer's session `path` once whoever holds it is done.
    pub(super) async fn wait(path: &str) -> Self {
        loop {
            let mut released = std::pin::pin!(RELEASED.notified());
            released.as_mut().enable();
            if let Ok(claim) = Self::begin(path, None) {
                return claim;
            }
            released.await;
        }
    }
}

impl Drop for Mutation {
    fn drop(&mut self) {
        // A claim that was refused holds nothing. Telling of it would wake `wait`, which made it, for ever.
        if self.0.is_empty() {
            return;
        }
        MUTATIONS.relock().retain(|key| !self.0.contains(key));
        RELEASED.notify_waiters();
    }
}

/// Every backend whose conversations the catalog lists under a `momo-journal:` ref.
pub(crate) const JOURNAL_BACKENDS: [BackendId; 9] = [
    BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
    BackendId::ProviderCli(ProviderCliKind::Codex),
    BackendId::ProviderCli(ProviderCliKind::Antigravity),
    BackendId::ProviderCli(ProviderCliKind::GenericPty),
    BackendId::DirectApi(DirectApiProvider::Anthropic),
    BackendId::DirectApi(DirectApiProvider::OpenAi),
    BackendId::DirectApi(DirectApiProvider::Google),
    BackendId::DirectApi(DirectApiProvider::OpenRouter),
    BackendId::DirectApi(DirectApiProvider::OpenAiCompatible),
];

#[derive(Default)]
struct Asked {
    /// Opens under way. Each takes only its own away.
    opening: usize,
    /// One was refused, or failed, and no tab held the session since.
    refused: bool,
}

/// This computer's sessions someone is opening, or was refused, since this core started. A refused open leaves no tab
/// behind, so nothing else tells an automatic retirement that the session it is about to delete is wanted. Only a
/// deletion nobody asked for (`onlyIfClosed`) reads it. Never persisted: after a relaunch the usual checks decide.
/// Model: `formal/worker-reopen`.
static ASKED: LazyLock<Mutex<HashMap<String, Asked>>> = LazyLock::new(Default::default);

/// A native conversation is opened by its id and listed, and deleted, by its journal ref. Not every caller knows its
/// backend, so the id stands for every ref it can have.
fn asked_keys(path: &str) -> HashSet<String> {
    let backends: &[BackendId] = if crate::schedules::rules::native_session_id(path) {
        &JOURNAL_BACKENDS
    } else {
        &[]
    };
    backends
        .iter()
        .filter_map(|backend| derived_journal_ref(path, None, Some(*backend)))
        .chain([path.to_owned()])
        .map(|path| mutation_key(&path, None))
        .collect()
}

fn note(path: &str, mut change: impl FnMut(&mut Asked)) {
    let keys = asked_keys(path);
    let mut asked = ASKED.relock();
    for key in keys {
        change(asked.entry(key).or_default());
    }
    asked.retain(|_, asked| asked.refused || asked.opening > 0);
}

/// Someone opens this computer's session `path`. Dropped without an `opened`, the open was refused, failed or was cut
/// off, and the session stays asked for.
pub struct Opening {
    path: String,
    backend: Option<BackendId>,
    wanted: bool,
}

impl Opening {
    pub fn begin(path: &str, backend: Option<BackendId>) -> Self {
        note(path, |asked| asked.opening += 1);
        Self {
            path: path.to_owned(),
            backend,
            wanted: true,
        }
    }

    /// A tab holds the session now: it speaks for itself from here.
    pub fn opened(mut self) {
        self.wanted = false;
        opened(&self.path);
    }

    /// Nobody asked for this one after all.
    pub fn unasked(mut self) {
        self.wanted = false;
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        let refused = self.wanted && !has_of(&self.path, None, self.backend);
        note(&self.path, |asked| {
            asked.opening = asked.opening.saturating_sub(1);
            asked.refused |= refused;
        });
    }
}

/// Someone wants this computer's session `path`, though nothing opens it yet, or any more. Holds until `opened`.
pub fn ask(path: &str, backend: Option<BackendId>) {
    if !has_of(path, None, backend) {
        note(path, |asked| asked.refused = true);
    }
}

/// A tab holds the session: whoever was refused can have it. Opens still under way keep theirs.
pub fn opened(path: &str) {
    note(path, |asked| asked.refused = false);
}

/// Whether an automatic retirement must leave this computer's session `path` and its worktree alone.
pub fn asked(path: &str) -> bool {
    let keys = asked_keys(path);
    let asked = ASKED.relock();
    keys.iter().any(|key| asked.contains_key(key))
}

pub(super) fn begin_handoff(path: &str, id: &str, device: &str) -> Result<(), Fault> {
    let current = stores().current.clone();
    with(current.as_deref(), |store| {
        store.begin_handoff(path, id, device, now_ms())
    })
}

pub(super) fn pending_for(host: &str) -> Vec<(String, String)> {
    let current = stores().current.clone();
    with(current.as_deref(), |store| store.pending_for(host))
}

pub(super) fn pending(path: &str, id: Option<&str>) -> bool {
    let current = stores().current.clone();
    with(current.as_deref(), |store| {
        store
            .get(path, None)
            .and_then(|item| item.handoff.as_ref())
            .is_some_and(|h| id.is_none_or(|id| h.id == id) && h.to.is_none())
    })
}

/// Whether another computer took this computer's session at `path`: a file still there is a copy its hand-over could
/// not remove.
pub(super) fn handed_away(path: &str) -> bool {
    let current = stores().current.clone();
    with(current.as_deref(), |store| {
        store
            .get(path, None)
            .and_then(|item| item.handoff.as_ref())
            .is_some_and(|handoff| handoff.to.is_some())
    })
}

pub(super) fn settle_reply(
    path: &str,
    id: &str,
    request: HandoffRequest,
    reply: &Value,
) -> Settlement {
    let current = stores().current.clone();
    with(current.as_deref(), |store| {
        store.settle_reply(path, id, request, reply)
    })
}

/// Whether the profile's record names the session at `path` (on `device`, or this computer).
pub fn has(path: &str, device: Option<&str>) -> bool {
    has_of(path, device, None)
}

/// Filter a local publication against one snapshot of the profile's tombstones.
/// Do not reopen the store or reacquire its lock for every row in a long history.
pub(super) fn retain_visible<T>(rows: &mut Vec<T>, path: impl Fn(&T) -> Option<&str>) {
    let current = stores().current.clone();
    with(current.as_deref(), |store| {
        rows.retain(|row| path(row).is_some_and(|path| store.get(path, None).is_none()));
    });
}

/// Whether the profile's record blocks `backend`'s session at `path` (on `device`, or this computer): another
/// backend's tombstone of the same native id does not.
pub fn has_of(path: &str, device: Option<&str>, backend: Option<BackendId>) -> bool {
    let current = stores().current.clone();
    with(current.as_deref(), |store| {
        store.get_of(path, device, backend).is_some()
    })
}

/// Only a deletion of this local session releases a paired worker's checkout.
/// A handoff fences local opens too, while the session may still need its files.
pub(crate) fn deleted_locally(path: &str, backend: Option<BackendId>) -> bool {
    let current = stores().current.clone();
    with(current.as_deref(), |store| {
        store.get_of(path, None, backend).is_some_and(|entry| {
            entry.handoff.is_none() && (entry.backend.is_none() || entry.backend == backend)
        })
    })
}

/// Every tombstone of the profile's record, oldest first (the agent-control service's `Tombstones::of_record`).
pub fn list() -> Vec<Value> {
    let current = stores().current.clone();
    with(current.as_deref(), |store| store.list())
}

/// Records a deletion in the profile's record; with `backend`, it blocks only that backend's session at `path`.
pub fn add_of(path: &str, device: Option<&str>, backend: Option<BackendId>) {
    let current = stores().current.clone();
    add_at(current.as_deref(), path, device, now_ms(), backend);
}

fn add_at(
    file: Option<&Path>,
    path: &str,
    device: Option<&str>,
    at: f64,
    backend: Option<BackendId>,
) {
    with(file, |store| store.add(path, device, at, backend));
    // This computer's session takes its links along. A paired host's file keeps them there.
    if let (Some(file), None) = (file, device) {
        crate::prefs::session_links::drop_session(
            &crate::prefs::session_links::file_beside(file),
            path,
        );
    }
}

/// Forgets this computer's tombstone of `path` in the profile's record: a session handed here
/// (`remote::handoff`) lands at a path this computer may once have handed away or deleted, and its index must list it.
pub fn clear(path: &str) {
    let current = stores().current.clone();
    with(current.as_deref(), |store| store.remove(path, None));
}

/// Makes `file` the profile's record for a test; the one before comes back.
#[cfg(test)]
pub(super) fn use_file(file: Option<PathBuf>) -> Option<PathBuf> {
    std::mem::replace(&mut stores().current, file)
}

/// `clear` that says whether the disk forgot the tombstone too (`Store::forget`).
pub fn forget(path: &str) -> Result<(), Fault> {
    let current = stores().current.clone();
    with(current.as_deref(), |store| store.forget(path, None))
}

// ---- the hub kind -------------------------------------------------------------------------------------------------

pub const KIND: Kind = Kind {
    name: "deleted",
    open,
    call,
    close: |_| {},
};

#[derive(Deserialize)]
struct Opened {
    /// The profile's file; `null`: memory only.
    current: Option<PathBuf>,
}

/// Main opens the kind naming the profile's record (`initDeletedSessions`), so a core that started again knows it before
/// anything asks. The record is read again (a memory-only one starts empty), as a new `DeletedSessions` read it.
fn open(_: u64, opts: &RawValue, _: Out) -> Result<(), Fault> {
    let opened: Opened = params(opts)?;
    let mut stores = stores();
    stores.files.remove(&opened.current);
    stores.current = opened.current;
    Ok(())
}

#[derive(Deserialize)]
struct Of {
    file: Option<PathBuf>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    device: Option<String>,
    #[serde(default)]
    id: String,
    #[serde(default)]
    at: Option<f64>,
    /// A hand-over's paired computer (`handoffBegin`).
    #[serde(default)]
    host: String,
    /// The Provider CLI / Direct API backend a native session id belongs to (`has`, `which`, `at`, `add`).
    #[serde(default)]
    backend: Option<BackendId>,
}

fn call(_: u64, method: &str, raw: &RawValue) -> Outcome {
    if method == "handoffSettle" {
        #[derive(Deserialize)]
        struct Answer {
            file: Option<PathBuf>,
            path: String,
            id: String,
            request: HandoffRequest,
            #[serde(default)]
            reply: Value,
        }
        let answer: Answer = match params(raw) {
            Ok(answer) => answer,
            Err(fault) => return Outcome::Now(Err(fault)),
        };
        return Outcome::ok(&with(answer.file.as_deref(), |store| {
            store.settle_reply(&answer.path, &answer.id, answer.request, &answer.reply)
        }));
    }
    let of: Of = match params(raw) {
        Ok(of) => of,
        Err(fault) => return Outcome::Now(Err(fault)),
    };
    let device = of.device.as_deref();
    let backend = of.backend;
    let file = of.file.as_deref();
    let value = match method {
        "mutating" => json!(mutating(&of.path, device)),
        "has" => json!(with(file, |store| store
            .get_of(&of.path, device, backend)
            .is_some())),
        // Which of `paths` are deleted: one answer per path, in order (a session list's filter in one call).
        "which" => json!(with(file, |store| of
            .paths
            .iter()
            .map(|path| store.get_of(path, device, backend).is_some())
            .collect::<Vec<_>>())),
        "at" => with(file, |store| {
            store
                .get_of(&of.path, device, backend)
                .map_or(Value::Null, |entry| Tombstone::json(entry)["at"].clone())
        }),
        // When the saved session `id` was deleted, on any device (stock names a session file `<time>_<id>.jsonl`).
        "atOfId" => {
            if of.id.is_empty() || of.id.contains(['/', '\\']) {
                Value::Null
            } else {
                let tail = format!("_{}.jsonl", of.id);
                with(file, |store| {
                    store
                        .order
                        .iter()
                        .filter_map(|key| store.entries.get(key))
                        .find(|entry| entry.path.ends_with(&tail))
                        .map_or(Value::Null, |entry| entry.json()["at"].clone())
                })
            }
        }
        "list" => Value::Array(with(file, |store| store.list())),
        "add" => {
            add_at(
                file,
                &of.path,
                device,
                of.at.unwrap_or_else(now_ms),
                backend,
            );
            Value::Null
        }
        "handoffBegin" => {
            if of.id.is_empty() || of.host.is_empty() || of.path.is_empty() {
                return Outcome::fault(
                    "invalid_params",
                    "A hand-over needs a path, an id and a computer",
                );
            }
            let at = of.at.unwrap_or_else(now_ms);
            if let Err(fault) = with(file, |store| {
                store.begin_handoff(&of.path, &of.id, &of.host, at)
            }) {
                return Outcome::Now(Err(fault));
            }
            Value::Null
        }
        "handoffsPending" => {
            // A link coming back while the native sender is still uploading must not abort its transfer.
            let mut rows = with(file, |store| store.pending_handoffs());
            rows.retain(|row| {
                row["path"]
                    .as_str()
                    .is_none_or(|path| !mutating(path, None))
            });
            Value::Array(rows)
        }
        _ => return Outcome::fault("no_method", format!("deleted has no {method}")),
    };
    Outcome::Now(Ok(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("momo-deleted-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_conversation_opened_by_its_id_is_asked_for_by_its_journal_ref_too() {
        let codex = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let native = "asked-for-thread";
        let journal = derived_journal_ref(native, None, Some(codex)).unwrap();
        ask(native, Some(codex));
        assert!(asked(native) && asked(&journal));
        opened(native);
        assert!(!asked(native) && !asked(&journal));
    }

    #[test]
    fn a_store_read_from_a_waiting_save_still_owes_it_to_the_disk() {
        let file = folder("waiting").join("deleted-sessions.json");
        // The disk still holds the tombstone; the save that forgot it found no room.
        std::fs::write(&file, r#"[{"path":"/sessions/back.jsonl","at":1}]"#).unwrap();
        let full = crate::disk::saves::write_kept_with(&file, b"[]", |_, _| {
            Err(Fault::new("io", "ENOSPC: no space left on device"))
        });
        assert!(full.is_err());

        let mut store = Store::load(Some(file.clone()));
        assert!(store.get("/sessions/back.jsonl", None).is_none());
        store.forget("/sessions/back.jsonl", None).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[]");
        assert!(waiting_content(&file).is_none());
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn an_open_takes_only_its_own_mark_away() {
        let path = "/sessions/asked-for-by-many.jsonl";
        let refused = Opening::begin(path, None);
        let slow = Opening::begin(path, None);
        drop(refused);
        // A paired view that came back by itself, of a tab closed here.
        Opening::begin(path, None).unasked();
        assert!(asked(path));
        // One got its tab, which may close again while the slow one still reads.
        Opening::begin(path, None).opened();
        assert!(asked(path));
        slow.opened();
        assert!(!asked(path));
        Opening::begin(path, None).unasked();
        assert!(!asked(path));
    }

    #[test]
    fn an_open_that_does_not_know_its_backend_is_asked_for_by_every_journal_ref() {
        let id = "0198a1b2-4444-7000-8000-00000000f2c2";
        let opening = Opening::begin(id, None);
        for backend in JOURNAL_BACKENDS {
            let journal = derived_journal_ref(id, None, Some(backend)).unwrap();
            assert!(asked(&journal), "{journal}");
        }
        opening.opened();
        assert!(ASKED.relock().keys().all(|key| !key.contains(id)));
    }

    #[test]
    fn a_tombstone_is_kept_per_computer_and_read_back_by_a_new_store() {
        let file = folder("kept").join("deleted-sessions.json");
        let mut store = Store::load(Some(file.clone()));
        store.add("/work/./a.jsonl", None, 1.0, None);
        store.add("/remote/b.jsonl", Some("dev1"), 2.0, None);
        assert!(store.get("/work/a.jsonl", None).is_some());
        assert!(store.get("/remote/b.jsonl", None).is_none());
        assert!(store.get("/remote/b.jsonl", Some("dev1")).is_some());
        // A paired device's path is compared as it came, never resolved.
        assert!(store.get("/remote/./b.jsonl", Some("dev1")).is_none());
        let again = Store::load(Some(file.clone()));
        assert_eq!(again.list(), store.list());
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("\"at\":1,") || text.contains("\"at\":1}"),
            "{text}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn the_oldest_go_first_and_a_second_delete_is_the_newest() {
        let mut store = Store::load(None);
        for index in 0..MAX_TOMBSTONES {
            store.add(&format!("/s/{index}.jsonl"), Some("d"), index as f64, None);
        }
        store.add("/s/0.jsonl", Some("d"), 9e9, None);
        store.add("/s/new.jsonl", Some("d"), 9e9, None);
        assert_eq!(store.order.len(), MAX_TOMBSTONES);
        assert!(store.get("/s/0.jsonl", Some("d")).is_some());
        assert!(store.get("/s/1.jsonl", Some("d")).is_none());
        assert!(store.get("/s/2.jsonl", Some("d")).is_some());
    }

    #[test]
    fn a_damaged_record_is_an_empty_one_and_bad_entries_are_skipped() {
        let dir = folder("damaged");
        let file = dir.join("deleted-sessions.json");
        std::fs::write(&file, "{not json").unwrap();
        assert!(Store::load(Some(file.clone())).list().is_empty());
        std::fs::write(&file, r#"[{"path":""},{"at":3},7,{"path":"/x/a.jsonl","device":"","at":"late"},{"path":"/x/b.jsonl","device":"d","at":5}]"#).unwrap();
        let store = Store::load(Some(file));
        assert_eq!(
            store.list(),
            [
                json!({ "path": "/x/a.jsonl", "at": 0 }),
                json!({ "path": "/x/b.jsonl", "device": "d", "at": 5 })
            ]
        );
    }

    #[test]
    fn a_pending_hand_over_blocks_revival_from_disk_until_it_settles() {
        let file = folder("handoff").join("deleted-sessions.json");
        let mut store = Store::load(Some(file.clone()));
        store
            .begin_handoff("/work/a.jsonl", "t1", "mini", 7.0)
            .unwrap();
        // A restart reads the pending transfer back: the session is still blocked here, its file kept.
        let again = Store::load(Some(file.clone()));
        assert!(again.get("/work/a.jsonl", None).is_some());
        let path = node_resolve("/work/a.jsonl");
        assert!(again.pending_for("other").is_empty());
        assert_eq!(again.pending_for("mini"), [(path.clone(), "t1".into())]);
        assert_eq!(
            again.pending_handoffs(),
            [json!({ "path": path, "id": "t1", "device": "mini" })]
        );
        // A second hand-over or a stale id changes nothing.
        assert!(
            store
                .begin_handoff("/work/a.jsonl", "t2", "mini", 8.0)
                .is_err()
        );
        assert!(!store.settle_handoff("/work/a.jsonl", "t2", None));
        // Refused by the other computer: the session is this computer's again.
        assert!(store.settle_handoff("/work/a.jsonl", "t1", None));
        assert!(store.get("/work/a.jsonl", None).is_none());
        assert!(Store::load(Some(file.clone())).list().is_empty());
        // Taken: a tombstone that names where it went, no longer pending, settled once.
        store
            .begin_handoff("/work/a.jsonl", "t3", "mini", 9.0)
            .unwrap();
        assert!(store.settle_handoff("/work/a.jsonl", "t3", Some("/m/a.jsonl")));
        assert!(!store.settle_handoff("/work/a.jsonl", "t3", None));
        let moved = Store::load(Some(file));
        assert!(moved.get("/work/a.jsonl", None).is_some());
        assert!(moved.pending_handoffs().is_empty());
        assert!(moved.pending_for("mini").is_empty());
        assert_eq!(
            moved.list(),
            [
                json!({ "path": path, "at": 9, "handoff": { "id": "t3", "device": "mini", "to": "/m/a.jsonl" } })
            ]
        );
    }

    /// The first save that forgets the tombstone fails. Asked again, this list no longer has it, but the disk does.
    #[test]
    fn a_tombstone_counts_as_forgotten_once_the_disk_forgot_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("deleted.json");
        let mut store = Store::load(Some(file.clone()));
        store.add("/s/a.jsonl", None, 1.0, None);
        let old = std::fs::read(&file).unwrap();
        // A folder in the file's place refuses the save, as a full disk would.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(store.forget("/s/a.jsonl", None).is_err());
        assert!(store.get("/s/a.jsonl", None).is_none());
        assert!(store.forget("/s/a.jsonl", None).is_err());
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, old).unwrap();
        store.forget("/s/a.jsonl", None).unwrap();
        assert!(Store::load(Some(file)).get("/s/a.jsonl", None).is_none());
    }

    /// The computer that took the session told this one that its earlier copy was deleted there. That notice's
    /// tombstone would keep the tab of the session it holds again from opening here.
    #[test]
    fn a_session_handed_back_to_a_host_opens_there_again() {
        let mut store = Store::load(None);
        store.add("/m/a.jsonl", Some("mini"), 1.0, None);
        store.add("/m/a.jsonl", Some("studio"), 1.0, None);
        store.begin_handoff("/s/a.jsonl", "t", "mini", 2.0).unwrap();
        assert!(store.get("/m/a.jsonl", Some("mini")).is_some());
        assert!(store.settle_handoff("/s/a.jsonl", "t", Some("/m/a.jsonl")));
        assert!(store.get("/m/a.jsonl", Some("mini")).is_none());
        assert!(store.get("/m/a.jsonl", Some("studio")).is_some());
        assert!(store.get("/s/a.jsonl", None).is_some());
    }

    #[test]
    fn only_a_confirmed_reply_for_the_current_handoff_allows_cleanup() {
        let mut store = Store::load(None);
        let path = "/s/local.jsonl";
        store.begin_handoff(path, "current", "mini", 0.0).unwrap();
        for reply in [
            Value::Null,
            json!({"state": "moved"}),
            json!({"state": "moved", "sessionPath": ""}),
            json!({"sessionPath": "/taken"}),
        ] {
            assert_eq!(
                store.settle_reply(path, "current", HandoffRequest::Abort, &reply),
                Settlement::Pending
            );
        }
        let moved = json!({"state": "moved", "sessionPath": "/taken"});
        assert_eq!(
            store.settle_reply(path, "stale", HandoffRequest::Commit, &moved),
            Settlement::Pending
        );
        assert_eq!(store.pending_handoffs().len(), 1);
        assert_eq!(
            store.settle_reply(path, "current", HandoffRequest::Abort, &moved),
            Settlement::Moved {
                path: "/taken".into()
            }
        );
        assert_eq!(
            store.settle_reply(
                path,
                "current",
                HandoffRequest::Abort,
                &json!({"state": "aborted"})
            ),
            Settlement::Pending
        );
        assert!(store.get(path, None).is_some());
    }

    #[test]
    fn a_pending_hand_over_never_ages_out() {
        let mut store = Store::load(None);
        store
            .begin_handoff("/s/pending.jsonl", "t", "mini", 0.0)
            .unwrap();
        for index in 0..MAX_TOMBSTONES + 5 {
            store.add(&format!("/s/{index}.jsonl"), None, index as f64, None);
        }
        assert_eq!(store.order.len(), MAX_TOMBSTONES);
        assert!(store.get("/s/pending.jsonl", None).is_some());
        assert!(store.get("/s/0.jsonl", None).is_none());
    }

    #[test]
    fn a_native_tombstone_blocks_only_its_own_backend() {
        use crate::agent::{DirectApiProvider, ProviderCliKind};
        let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
        let direct = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let file = folder("backend").join("deleted-sessions.json");
        let mut store = Store::load(Some(file.clone()));
        store.add("id1", None, 1.0, Some(claude));
        assert!(store.get_of("id1", None, Some(claude)).is_some());
        assert!(store.get_of("id1", None, Some(codex)).is_none());
        assert!(store.get_of("id1", None, Some(direct)).is_none());
        // A question that names no backend is blocked by any backend's tombstone of the id.
        assert!(store.get_of("id1", None, None).is_some());
        // Kept with its backend and read back the same.
        let again = Store::load(Some(file.clone()));
        assert!(again.get_of("id1", None, Some(claude)).is_some());
        assert!(again.get_of("id1", None, Some(codex)).is_none());
        assert_eq!(
            again.list(),
            [
                json!({ "path": "id1", "at": 1, "backend": { "kind": "provider_cli", "provider": "claude_code" } })
            ]
        );
        // A paired device's native tombstone is scoped the same way.
        store.add("id2", Some("mini"), 2.0, Some(codex));
        assert!(store.get_of("id2", Some("mini"), Some(codex)).is_some());
        assert!(store.get_of("id2", Some("mini"), Some(claude)).is_none());
        assert!(store.get_of("id2", None, Some(codex)).is_none());
        // Stock omp is no scope: its tombstones block the file whatever asks, as before.
        store.add("/work/s.jsonl", None, 3.0, Some(BackendId::Omp));
        assert!(store.get_of("/work/s.jsonl", None, Some(codex)).is_some());
        assert!(store.get_of("/work/s.jsonl", None, None).is_some());
        // An unscoped tombstone (an older record) still blocks every backend.
        store.add("id3", None, 4.0, None);
        assert!(store.get_of("id3", None, Some(codex)).is_some());
    }

    #[test]
    fn a_session_handed_back_clears_its_old_tombstone() {
        let mut store = Store::load(None);
        store.add("/work/a.jsonl", None, 1.0, None);
        store.remove("/work/./a.jsonl", None);
        assert!(store.get("/work/a.jsonl", None).is_none());
    }

    #[test]
    fn logical_journal_ref_tombstones_stay_unmangled_and_native_tombstones_block_their_journal_ref()
    {
        use crate::agent::ProviderCliKind;
        use crate::agent::journal::cli_journal_id;
        let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
        let file = folder("journal-ref").join("deleted-sessions.json");
        let mut store = Store::load(Some(file.clone()));

        let direct_ref = crate::sessions::journal_ref(claude, &cli_journal_id(claude, "sess-1"));
        store.add(&direct_ref, None, 10.0, None);
        assert!(store.get(&direct_ref, None).is_some());
        let saved = Store::load(Some(file.clone()));
        assert!(saved.get(&direct_ref, None).is_some());
        assert_eq!(saved.list()[0]["path"], json!(direct_ref));

        let pending_id = "momo-pending-deadbeef";
        let claude_pending_ref =
            crate::sessions::journal_ref(claude, &cli_journal_id(claude, pending_id));
        let codex_pending_ref =
            crate::sessions::journal_ref(codex, &cli_journal_id(codex, pending_id));
        store.add(pending_id, None, 20.0, Some(claude));
        assert!(store.get(&claude_pending_ref, None).is_some());
        assert!(store.get(&codex_pending_ref, None).is_none());
        let reloaded = Store::load(Some(file));
        assert!(reloaded.get(&claude_pending_ref, None).is_some());
        assert!(reloaded.get(&codex_pending_ref, None).is_none());
    }
}
