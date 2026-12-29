//! The page sockets' router (native-rust ledger 8c; was `src/main/web/ws-router.ts`'s `WsRouter` and
//! `WsConnection`): one connection per open page socket, up to four a device, each with its rate limit, its
//! numbered and batched pushes, its presence and its heartbeat, and the page's calls checked against `IPC_POLICY`, the
//! web-only channels and the device's grants before main runs them.
//!
//! Main hands the router what its windows push to a device (`web.deliver {host, device, ch}` with the data's JSON as
//! `bin`; `missed` when main wrote no data: a stream to a device with no page, or data it could not write). With
//! `connId`, only that live page can receive the push. The router decides what a device may be pushed (`IPC_POLICY`'s
//! push channels but the page's own and the desktop's, workspace state only with the `workspace` grant), counts what a
//! device without a page missed, and releases pictures of tabs a device-wide `TAB_LIST_CHANGED` no longer lists. The
//! core's own pushes to a device's window (`pages.rs`) take the same rules: main names each window's device
//! (`web.window {win, host, device}`, `{win}` once it is gone).
//! `web.diskFullState {host, files}` sends the aggregate file names to all pages of that host. Main answers a page's call
//! (`web.reply {host, call, ok, e}` with the value's JSON as `bin`), says a resync was prepared (`web.resynced {host,
//! conn, generation}`) and closes a device's sockets (`web.closeDevice`). The router tells main which connections a device has and
//! which of them show their page (`web.conns`), asks it to prepare a page's resync (`web.resync`) and hands it each call
//! it let through (`web.call`, the arguments' JSON as `bin`). All of them are handled in the order they come, so a
//! call's answer leaves after every push main made before it, and a page's frames reach main in the order the page
//! sent them, before the event that says its connection ended.
//!
//! A host's router lives from its first `web.start` to the core's end: a page coming back after Mobile web was
//! turned off and on again can still resume.

use momo_base::relock::Relock;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use super::blobs::BlobStore;
use super::deps::{BoxFuture, Connection, Outbox, Outgoing, Router};
use super::devices::{Blocks, Device};
use super::file_edits::{self, FileEditReports, FileEdits};
use super::now_ms;
use crate::remote::devices::HomeRepoGrant;
use crate::remotebytes::js::is_string;
use crate::server::{Call, Events, Fault, PushCall, Registry, Reply};

pub const EVENT_BATCH_MS: u64 = 75;
pub const MAX_CONNECTIONS_PER_DEVICE: usize = 4;
/// Sustained and burst messages a second per socket.
const MESSAGE_RATE: f64 = 200.0;
const MESSAGE_BURST: f64 = 400.0;
/// Heavy calls (a search, a big read, a directory listing) one device may have running at once.
const HEAVY_CALLS_PER_DEVICE: usize = 4;
const HEARTBEAT_MS: i64 = 20_000;
const HEARTBEAT_MAX_MISSES: u32 = 3;
/// The most a page may send in one frame.
const MAX_FRAME_BYTES: usize = 1024 * 1024;
/// How long an ended connection can be resumed by the page that held it (`resume.<connId>`).
const RESUME_WINDOW_MS: i64 = 10 * 60_000;
const RESUME_ENTRIES_MAX: usize = 64;
/// Joined data texts kept per first push: connections whose batch windows close apart join pushes differently.
const DATA_TEXTS_KEPT: usize = 4;

const CLOSE_GOING_AWAY: u16 = 1001;
const CLOSE_POLICY: u16 = 1008;
const CLOSE_TOO_BIG: u16 = 1009;
const CLOSE_REVOKED: u16 = 4401;
const CLOSE_RATE_LIMITED: u16 = 4429;

const DELTA_TYPES: &[&str] = &["text_delta", "thinking_delta", "toolcall_delta"];

// ---------------------------------------------------------------------------------------------------------------
// An object's members as written, for splicing JSON without reading its values.

/// An object's members in order, each value as written. A key written twice keeps its first place and its last
/// value, as `JSON.parse` keeps it.
struct Members {
    /// In the order the keys first appeared, as `JSON.parse` keeps them.
    members: Vec<(String, Box<RawValue>)>,
    /// Each key's place in `members`, so a frame of many keys is read in linear time.
    places: HashMap<String, usize>,
}

impl Members {
    fn get(&self, key: &str) -> Option<&RawValue> {
        self.places.get(key).map(|&place| &*self.members[place].1)
    }

    fn parse(raw: &RawValue) -> Option<Members> {
        serde_json::from_str(raw.get()).ok()
    }
}

impl<'de> Deserialize<'de> for Members {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Of;
        impl<'de> Visitor<'de> for Of {
            type Value = Members;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Members, A::Error> {
                let mut members: Vec<(String, Box<RawValue>)> = Vec::new();
                let mut places: HashMap<String, usize> = HashMap::new();
                while let Some((key, value)) = map.next_entry::<String, Box<RawValue>>()? {
                    // A repeated key keeps its first place and takes the last value, as `JSON.parse` does.
                    match places.get(&key) {
                        Some(&place) => members[place].1 = value,
                        None => {
                            places.insert(key.clone(), members.len());
                            members.push((key, value));
                        }
                    }
                }
                Ok(Members { members, places })
            }
        }
        deserializer.deserialize_map(Of)
    }
}

fn key_text(key: &str) -> String {
    serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_owned())
}

fn string_of(raw: &RawValue) -> Option<String> {
    serde_json::from_str(raw.get()).ok()
}

/// `a === b` over two members that may be absent: absent equals absent, an object or array equals nothing.
fn same(a: Option<&RawValue>, b: Option<&RawValue>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            let (Ok(a), Ok(b)) = (
                serde_json::from_str::<Value>(a.get()),
                serde_json::from_str::<Value>(b.get()),
            ) else {
                return a.get() == b.get();
            };
            match (&a, &b) {
                (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
                (Value::Object(_) | Value::Array(_), _)
                | (_, Value::Object(_) | Value::Array(_)) => false,
                _ => a == b,
            }
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Batching: neighbouring batches of a tab joined, their streaming deltas merged (`coalesceEvents`).

/// A push as main handed it: its channel and its data's JSON (none for `undefined`).
pub struct Pushed {
    ch: String,
    data: Option<Box<RawValue>>,
    batch: OnceLock<Option<TabBatch>>,
    /// Joined texts made of this push first, by the pushes they were made of.
    texts: Mutex<Vec<(Vec<usize>, Arc<str>)>>,
}

impl Pushed {
    pub fn new(ch: String, data: Option<Box<RawValue>>) -> Arc<Pushed> {
        Arc::new(Pushed {
            ch,
            data,
            batch: OnceLock::new(),
            texts: Mutex::new(Vec::new()),
        })
    }

    /// An `EVENTS_BATCH` push's data when it is a tab's batch (`isTabBatch`).
    fn batch(&self, channel: &str) -> Option<&TabBatch> {
        self.batch
            .get_or_init(|| {
                if self.ch != channel {
                    return None;
                }
                let members = Members::parse(self.data.as_deref()?)?;
                let tab = members.get("tabId").filter(|raw| is_string(raw))?;
                let payload = members.get("payload")?;
                let events: Vec<Box<RawValue>> = serde_json::from_str(payload.get()).ok()?;
                Some(TabBatch {
                    tab: tab.to_owned(),
                    tab_id: string_of(tab),
                    members,
                    events,
                })
            })
            .as_ref()
    }

    fn id(self: &Arc<Self>) -> usize {
        Arc::as_ptr(self) as usize
    }
}

struct TabBatch {
    tab: Box<RawValue>,
    tab_id: Option<String>,
    members: Members,
    events: Vec<Box<RawValue>>,
}

impl TabBatch {
    fn same_tab(&self, other: &TabBatch) -> bool {
        match (&self.tab_id, &other.tab_id) {
            (Some(a), Some(b)) => a == b,
            _ => self.tab.get() == other.tab.get(),
        }
    }
}

/// A streamed update with no snapshot: its delta can be joined with its neighbour's.
struct Update {
    /// The event's members as the latest update joined into it has them.
    members: Members,
    /// Its `assistantMessageEvent`'s members (the latest's), and the joined delta's escaped text.
    increment: Members,
    delta: String,
}

enum Event<'a> {
    Raw(&'a RawValue),
    Update(Update, &'a RawValue, bool),
}

impl Update {
    /// `mergeableUpdate`: a `message_update` of a delta kind whose message carries no snapshot (`content`).
    fn of(raw: &RawValue) -> Option<Update> {
        let members = Members::parse(raw)?;
        if string_of(members.get("type")?).as_deref() != Some("message_update") {
            return None;
        }
        let increment = Members::parse(members.get("assistantMessageEvent")?)?;
        let kind = string_of(increment.get("type")?)?;
        if !DELTA_TYPES.contains(&kind.as_str()) {
            return None;
        }
        let message = Members::parse(members.get("message")?)?;
        if message.get("content").is_some() {
            return None;
        }
        let delta = match increment.get("delta") {
            Some(raw) if is_string(raw) => raw.get()[1..raw.get().len() - 1].to_owned(),
            _ => String::new(),
        };
        Some(Update {
            members,
            increment,
            delta,
        })
    }

    fn message_member(&self, key: &str) -> Option<Box<RawValue>> {
        Members::parse(self.members.get("message")?)?
            .get(key)
            .map(ToOwned::to_owned)
    }

    /// `joinUpdates`' test: one block of one message, both deltas strings.
    fn joins(&self, later: &Update) -> bool {
        let (a, b) = (&self.increment, &later.increment);
        same(a.get("type"), b.get("type"))
            && same(a.get("contentIndex"), b.get("contentIndex"))
            && a.get("delta").is_some_and(is_string)
            && b.get("delta").is_some_and(is_string)
            && same(
                self.members.get("messageId"),
                later.members.get("messageId"),
            )
            && same(
                self.message_member("timestamp").as_deref(),
                later.message_member("timestamp").as_deref(),
            )
    }

    fn write(&self, out: &mut String) {
        out.push('{');
        for (index, (key, value)) in self.members.members.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(&key_text(key));
            out.push(':');
            if key == "assistantMessageEvent" {
                out.push('{');
                for (index, (key, value)) in self.increment.members.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&key_text(key));
                    out.push(':');
                    if key == "delta" {
                        let _ = write!(out, "\"{}\"", self.delta);
                    } else {
                        out.push_str(value.get());
                    }
                }
                out.push('}');
            } else {
                out.push_str(value.get());
            }
        }
        out.push('}');
    }
}

/// `mergeMessageUpdates`: neighbouring slim updates of one block joined; anything else keeps its place and count.
/// Whether anything was joined, and the events.
fn merge<'a>(events: impl Iterator<Item = &'a RawValue>) -> (bool, Vec<Event<'a>>) {
    let mut merged: Vec<Event<'a>> = Vec::new();
    let mut joined = false;
    for raw in events {
        let Some(update) = Update::of(raw) else {
            merged.push(Event::Raw(raw));
            continue;
        };
        if let Some(Event::Update(previous, _, was_joined)) = merged.last_mut()
            && previous.joins(&update)
        {
            // The later update's members, its delta appended to the earlier one's.
            let delta = std::mem::take(&mut previous.delta) + &update.delta;
            *previous = Update { delta, ..update };
            *was_joined = true;
            joined = true;
            continue;
        }
        merged.push(Event::Update(update, raw, false));
    }
    (joined, merged)
}

fn write_events(out: &mut String, events: &[Event<'_>]) {
    out.push('[');
    for (index, event) in events.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        match event {
            Event::Raw(raw) | Event::Update(_, raw, false) => out.push_str(raw.get()),
            Event::Update(update, _, true) => update.write(out),
        }
    }
    out.push(']');
}

/// One frame's worth: one push, or a tab's neighbouring batches joined.
pub struct Coalesced {
    pub from: Vec<Arc<Pushed>>,
}

/// `coalesceEvents`: neighbouring `EVENTS_BATCH` (`batch`) pushes of one tab become one.
pub fn coalesce(queue: &[Arc<Pushed>], batch: &str) -> Vec<Coalesced> {
    let channel = batch;
    let mut out: Vec<Coalesced> = Vec::new();
    for item in queue {
        if let (Some(previous), Some(batch)) = (out.last_mut(), item.batch(channel)) {
            let last = previous.from.last().and_then(|last| last.batch(channel));
            if last.is_some_and(|last| last.same_tab(batch)) {
                previous.from.push(Arc::clone(item));
                continue;
            }
        }
        out.push(Coalesced {
            from: vec![Arc::clone(item)],
        });
    }
    out
}

impl Coalesced {
    pub fn ch(&self) -> &str {
        &self.from[0].ch
    }

    /// The data's JSON as `JSON.stringify(item.d)` wrote it, made once for every connection that sends the same pushes
    /// joined the same way (`dataText`).
    pub fn data_text(&self, channel: &str) -> Option<Arc<str>> {
        let first = &self.from[0];
        let Some(batch) = first.batch(channel) else {
            return first.data.as_deref().map(|raw| Arc::from(raw.get()));
        };
        let ids: Vec<usize> = self.from.iter().map(Pushed::id).collect();
        let mut texts = first.texts.relock();
        if let Some((_, text)) = texts.iter().find(|(from, _)| *from == ids) {
            return Some(Arc::clone(text));
        }
        let text: Arc<str> = if self.from.len() == 1 {
            let (joined, events) = merge(batch.events.iter().map(|raw| &**raw));
            if !joined {
                return first.data.as_deref().map(|raw| Arc::from(raw.get()));
            }
            let mut out = String::from("{");
            for (index, (key, value)) in batch.members.members.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&key_text(key));
                out.push(':');
                if key == "payload" {
                    write_events(&mut out, &events);
                } else {
                    out.push_str(value.get());
                }
            }
            out.push('}');
            Arc::from(out)
        } else {
            let all = self
                .from
                .iter()
                .filter_map(|item| item.batch(channel))
                .flat_map(|batch| batch.events.iter().map(|raw| &**raw));
            let (_, events) = merge(all);
            let tab = self
                .from
                .last()
                .and_then(|item| item.batch(channel))
                .map_or("null", |batch| batch.tab.get());
            let mut out = format!("{{\"tabId\":{tab},\"payload\":");
            write_events(&mut out, &events);
            out.push('}');
            Arc::from(out)
        };
        if texts.len() < DATA_TEXTS_KEPT {
            texts.push((ids, Arc::clone(&text)));
        }
        Some(text)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The router.

/// What the router needs of the device list: a paired device's grants, none once it is revoked.
pub trait Grants: Send + Sync {
    fn grants(&self, device_id: &str) -> Option<Vec<String>>;
}

impl Grants for super::store::FileDevices {
    fn grants(&self, device_id: &str) -> Option<Vec<String>> {
        self.grants(device_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Dir {
    Invoke,
    Send,
    Push,
}

impl Dir {
    fn name(self) -> &'static str {
        match self {
            Dir::Invoke => "invoke",
            Dir::Send => "send",
            Dir::Push => "push",
        }
    }
}

#[derive(Deserialize)]
struct PolicyEntry {
    dir: Dir,
    #[serde(default)]
    permission: Option<String>,
    #[serde(default)]
    mode: Option<String>,
}

#[derive(Deserialize)]
struct WebChannel {
    dir: Dir,
    permission: String,
    #[serde(default)]
    heavy: bool,
}

/// The channels the router treats apart, by main's names (`ipc-types.ts`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Channels {
    /// `EVENTS_BATCH`: a tab's events, joined with its neighbours.
    batch: String,
    /// The pushes that carry a running reply or a log: dropped while the page is hidden (it reloads state on return).
    streams: Vec<String>,
    /// Calls that read or scan a lot: a device runs a few at once.
    heavy: Vec<String>,
    /// `PREFS_SET`, which may not write `mobileWeb.*`.
    prefs_set: String,
    spawn_tab: String,
    sidebar_command: String,
    section_order: String,
    remote_accounts: String,
    rpc: Vec<String>,
    disk_full: String,
    /// `FILE_EDIT_REPORT`, which the router answers itself (`file_edits.rs`).
    file_edit_report: String,
    /// Pushes for the desktop's own windows: a device never gets them.
    desktop_only: Vec<String>,
    /// Pushes of the computer's workspace (its sidebar, its paired computers): only to a device with `workspace`.
    workspace_only: Vec<String>,
    /// `TAB_LIST_CHANGED`: a device-wide one releases the pictures of tabs it no longer lists.
    tab_list: String,
    /// `EVENTS_BATCH` and `SUBAGENT_FRAMES`: a large picture in one goes behind a `/blob` URL while the device looks.
    #[serde(default)]
    pictures: Vec<String>,
}

/// What main hands the router at the start: the page protocol it speaks, the host's features,
/// `IPC_POLICY`, the web-only channels and the channels it treats apart.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    channels: Channels,
    rpc_permissions: HashMap<String, String>,
    host_only: Vec<String>,
    protocol: u32,
    features: Box<RawValue>,
    /// The edge reads this from the same web.html it serves.
    #[serde(skip)]
    pub(super) build: Option<String>,
    policy: HashMap<String, PolicyEntry>,
    #[serde(default)]
    web_channels: HashMap<String, WebChannel>,
}

type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

struct Ended {
    conn_id: String,
    generation: u64,
    device: String,
    pushes: u64,
    clean: bool,
    at: i64,
}

/// A socket's message rate: refills `MESSAGE_RATE` tokens a second up to `MESSAGE_BURST`.
struct Bucket {
    tokens: f64,
    at: i64,
}

impl Bucket {
    fn new(now: i64) -> Bucket {
        Bucket {
            tokens: MESSAGE_BURST,
            at: now,
        }
    }

    fn take(&mut self, now: i64) -> bool {
        self.tokens =
            MESSAGE_BURST.min(self.tokens + ((now - self.at) as f64 / 1000.0) * MESSAGE_RATE);
        self.at = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

struct Conn {
    device: String,
    conn_id: String,
    /// A second hello on this socket replaces the page's resume cursor, never its internal routing id.
    generation: u64,
    outbox: Outbox,
    bucket: Bucket,
    queue: Vec<Arc<Pushed>>,
    /// The batch window open, by its number (a late timer of an earlier window does nothing).
    flush: Option<u64>,
    seq: u64,
    acked: u64,
    missed: bool,
    visible: bool,
    closed: bool,
    /// The hello goes out once main prepared the page's resync (`web.resynced`); pushes before it are dropped.
    awaiting_hello: bool,
    misses: u32,
    last_activity: i64,
    last_tick: i64,
}

impl Conn {
    fn is_visible(&self) -> bool {
        self.visible && !self.closed
    }

    /// The page had every event this connection was sent: none queued, none dropped, all acknowledged.
    fn clean(&self) -> bool {
        !self.awaiting_hello && !self.missed && self.queue.is_empty() && self.acked >= self.seq
    }

    fn write(&self, text: String) {
        if !self.closed {
            self.outbox.send(Outgoing::Text(text));
        }
    }
}

/// A call let through to main and not yet answered: whose, and whether it holds one of the device's heavy slots.
struct Pending {
    conn: u64,
    /// An invoke's id; a send has no answer to give.
    id: Option<u64>,
    heavy: Option<String>,
}

#[derive(Default)]
struct BatchTimers {
    next: u64,
    /// Manual timers (a test's): the batch windows open, by connection.
    due: Vec<(u64, u64)>,
}

#[derive(Default)]
struct State {
    next_conn: u64,
    next_call: u64,
    batches: BatchTimers,
    conns: HashMap<u64, Conn>,
    /// Each device's connections in the order they came.
    devices: HashMap<String, Vec<u64>>,
    ended: VecDeque<Ended>,
    pushes: HashMap<String, u64>,
    heavy: HashMap<String, usize>,
    /// Tab -> last web device that reserved a model command on that tab.
    drivers: HashMap<String, (String, std::path::PathBuf)>,
    calls: HashMap<u64, Pending>,
    /// Each live connection's latest Files-edit report (C2): under the lock that ends connections.
    file_edits: FileEditReports,
}

impl State {
    fn connection(&self, device: &str, conn_id: &str) -> Option<u64> {
        self.devices
            .get(device)?
            .iter()
            .copied()
            .find(|conn| self.conns.get(conn).is_some_and(|c| c.conn_id == conn_id))
    }
}

/// One host's router.
pub struct Host {
    host: u64,
    events: Mutex<Events>,
    config: Config,
    grants: Arc<dyn Grants>,
    blobs: Arc<BlobStore>,
    /// The first successful listen with a renderer starts one archive copy for this host.
    pub(super) archive_copy: OnceLock<tokio::sync::watch::Receiver<()>>,
    clock: Clock,
    /// A test drives the batch and heartbeat timers (`web.router.test.*`).
    manual: bool,
    state: Mutex<State>,
    me: Weak<Host>,
}

static HOSTS: LazyLock<Mutex<HashMap<u64, Arc<Host>>>> = LazyLock::new(Mutex::default);

fn hosts() -> MutexGuard<'static, HashMap<u64, Arc<Host>>> {
    HOSTS.relock()
}

pub(super) fn host_of(host: u64) -> Option<Arc<Host>> {
    hosts().get(&host).cloned()
}

/// What `device`'s live connections on router `host` report of `tab`; `unreported` while that router is not open.
pub fn file_edits(host: u64, device: &str, tab: &str) -> FileEdits {
    host_of(host).map_or(FileEdits::Unreported, |host| {
        host.state().file_edits.edits(device, tab)
    })
}

/// Runs `release` unless a live connection of `device` names `tab` dirty, holding the router's lock throughout, so
/// no report lands between the check and what `release` does (`NoLateDirtyRelease`). `None` when it was dirty.
/// Lock order: called from the pool on the hub thread; the router's threads never reach the pool.
pub fn unless_dirty<T>(
    host: u64,
    device: &str,
    tab: &str,
    release: impl FnOnce() -> Option<T>,
) -> Option<T> {
    let Some(host) = host_of(host) else {
        return release();
    };
    let state = host.state();
    if state.file_edits.edits(device, tab) == FileEdits::Dirty {
        return None;
    }
    let released = release();
    drop(state);
    released
}

/// Each paired device's window by its id (below zero, main's `WebWindows`): the host's router and the device.
static WINDOWS: LazyLock<Mutex<HashMap<i64, (u64, String)>>> = LazyLock::new(Mutex::default);

/// Live paired page ids for C4 pushes addressed to every updater view.
pub fn paired_windows() -> Vec<i64> {
    WINDOWS.relock().keys().copied().collect()
}

/// The router and the device of a paired device's window: whose page's Files edits an agent's close must not lose.
pub fn window_of(win: i64) -> Option<(u64, String)> {
    WINDOWS.relock().get(&win).cloned()
}

fn home_repo_permitted(grants: &[String], channel: &str, op: Option<&str>) -> bool {
    let has = |name: &str| grants.iter().any(|grant| grant == name);
    if !has("workspace") {
        return false;
    }
    match (channel, op) {
        ("home-repo:changed", None) => true,
        ("home-repo:read", Some("repositories")) => has("accounts-admin"),
        _ => HomeRepoGrant {
            read: true,
            save: has("host-admin"),
            manage: has("host-admin") && has("accounts-admin"),
        }
        .permits(channel, op),
    }
}

/// Re-serialize the checked fields so duplicate JSON members cannot carry
/// an earlier, unfiltered value to the page.
fn home_repo_change(event: &RawValue) -> Option<Box<RawValue>> {
    let data: Value = serde_json::from_str(event.get()).ok()?;
    crate::remote::devices::notices::home_repo_change(&data).then(|| raw(&data))
}

fn home_repo_user(record: &Device, users: &[String], blocks: &dyn Blocks, now: i64) -> bool {
    let login = record.tailscale_login.as_deref();
    let node = record.node_id.as_deref().filter(|s| !s.is_empty());
    node.is_some()
        && !record.expired(now)
        && super::auth::allowed_login(users, login)
        && blocks.check(node, login).is_none()
}

/// A paired window can have several pages. Only the live page which made
/// this request owns its response and the resulting subscription.
fn home_repo_page(caller: &crate::ipc::Caller) -> Option<(Arc<Host>, String)> {
    let win = caller.window.filter(|win| *win < 0)?;
    let conn = caller.conn_id.as_deref().filter(|s| !s.is_empty())?;
    let (host, device) = window_of(win)?;
    if caller.native_window != Some(false)
        || caller.key != format!("c{conn}")
        || caller.device_id.as_deref() != Some(device.as_str())
    {
        return None;
    }
    let router = host_of(host)?;
    {
        let state = router.state();
        let page = state.conns.get(&state.connection(&device, conn)?)?;
        if page.closed || page.awaiting_hello {
            return None;
        }
    }
    Some((router, device))
}

/// Re-read the owner, account policy, block book and grants at the point
/// where core uses a paired request or sends a change to its subscriber.
pub fn allows_home_repo(ctx: &crate::ipc::IpcContext, channel: &str, op: Option<&str>) -> bool {
    let (Some(profile), Some((router, device))) =
        (ctx.user_data.as_deref(), home_repo_page(&ctx.caller))
    else {
        return false;
    };
    home_repo_grants(&router, &device, profile)
        .is_some_and(|grants| home_repo_permitted(&grants, channel, op))
}

/// A tool has a verified tab window, but no page IPC context. Bind the
/// result to the same live web connection and policy as a page read. A
/// reconnect invalidates prepared data and references from the old turn.
pub fn home_repo_window(profile: &std::path::Path, win: i64, write: bool) -> Option<String> {
    let (host, device) = window_of(win)?;
    let router = host_of(host)?;
    let grants = home_repo_grants(&router, &device, profile)?;
    if !home_repo_permitted(&grants, "home-repo:read", Some("search"))
        || write
            && (!home_repo_permitted(&grants, "home-repo:save", None)
                || !home_repo_permitted(&grants, "home-repo:manage", Some("runCurator")))
    {
        return None;
    }
    let connection = {
        let state = router.state();
        state.devices.get(&device)?.iter().find_map(|id| {
            let page = state.conns.get(id)?;
            (!page.closed && !page.awaiting_hello && page.device == device).then_some(*id)
        })?
    };
    (window_of(win).as_ref() == Some(&(host, device.clone())))
        .then(|| format!("{host}/{connection}/{device}"))
}

fn home_repo_grants(router: &Host, device: &str, profile: &std::path::Path) -> Option<Vec<String>> {
    let events = router.events.relock().clone();
    if super::owner_host(profile, &events) != Some(router.host) {
        return None;
    }
    let (users, _) = crate::tailscale::mobile_policy(profile, &events)?;
    let stores = super::store::stores(profile);
    let record = stores.devices.get(device)?;
    home_repo_user(&record, &users, stores.blocks.as_ref(), router.now()).then_some(record.grants)
}

/// A push the core made to a paired device's window (`pages.rs`), under the rules of main's (`deliver_push`). A
/// window main has not named, or whose router is gone, has no recipient.
/// Whether a paired device's window id names a device of a live router (its pushes reach the device).
pub fn names(win: i64) -> bool {
    WINDOWS
        .relock()
        .get(&win)
        .is_some_and(|(host, _)| host_of(*host).is_some())
}

/// Native calls own their token accounting too. Hosted pages have no entry
/// here and their quota remains driven by the hosted event observer.
pub fn note_driver(host: u64, device: &str, tab: String, profile: &std::path::Path) {
    if let Some(router) = host_of(host) {
        router
            .state()
            .drivers
            .insert(tab, (device.to_owned(), profile.to_owned()));
    }
}

use crate::remote::quota::reply_tokens;

pub fn deliver_window(win: i64, ch: &str, text: Vec<u8>) {
    let named = WINDOWS.relock().get(&win).cloned();
    let Some((host, device)) = named else {
        return;
    };
    let Some(router) = host_of(host) else {
        return;
    };
    let driven = ch == router.config.channels.batch && !router.state().drivers.is_empty();
    if driven
        && std::str::from_utf8(&text).is_ok_and(|s| s.contains("totalTokens"))
        && let Ok(batch) = serde_json::from_slice::<Value>(&text)
        && let Some(tab) = batch["tabId"].as_str()
        && let Some((driver, profile)) = router.state().drivers.get(tab).cloned()
        && driver == device
    {
        let tokens = reply_tokens(&batch["payload"]);
        if tokens > 0
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn_blocking(move || {
                let _ = crate::remote::quota::record_tokens(
                    &profile,
                    crate::remote::quota::Which::Web,
                    &driver,
                    tokens,
                );
            });
        }
    }
    let text = router.lift_pictures(&device, ch, text);
    let params = DeliverParams {
        host,
        device,
        conn_id: None,
        ch: ch.to_owned(),
        missed: false,
    };
    router.deliver_push(params, Some(text));
    router.drain_test();
}

/// The live connection `conn_id` names, on whichever host's router holds it, and its device.
fn connection_of(conn_id: &str) -> Option<(Arc<Host>, String)> {
    let routers: Vec<Arc<Host>> = hosts().values().cloned().collect();
    routers.into_iter().find_map(|router| {
        let device = router
            .state()
            .conns
            .values()
            .find(|conn| conn.conn_id == conn_id && !conn.closed)
            .map(|conn| conn.device.clone());
        device.map(|device| (router, device))
    })
}

/// Whether a paired page with this connection id is connected.
pub fn connected(conn_id: &str) -> bool {
    connection_of(conn_id).is_some()
}

/// A push the core made to one paired page (`connId`), under the rules of main's (`deliver_push`). False: no live
/// page has that id.
pub fn deliver_connection(conn_id: &str, ch: &str, text: Vec<u8>) -> bool {
    let Some((router, device)) = connection_of(conn_id) else {
        return false;
    };
    let params = DeliverParams {
        host: router.host,
        device,
        conn_id: Some(conn_id.to_owned()),
        ch: ch.to_owned(),
        missed: false,
    };
    router.deliver_push(params, Some(text));
    router.drain_test();
    true
}

/// Told each connection id that ends, under the router's lock: it must not push to a page.
static CONNECTION_ENDED: OnceLock<fn(&str)> = OnceLock::new();

/// What hears each ended connection (the core's item feeds, which forget the page).
pub fn on_connection_end(hook: fn(&str)) {
    let _ = CONNECTION_ENDED.set(hook);
}

/// Base64 characters of a picture from which it goes behind a blob (about 190 KB of image; `page-images.ts`).
const PAGE_IMAGE_MIN_CHARS: usize = 256 * 1024;

/// What takes a picture record and its base64 data and answers its stand-in (none: the record stays).
type PictureSwap<'a> = dyn FnMut(&Map<String, Value>, &str) -> Option<Value> + 'a;

/// `mapImagePayloads` (`stock-helper/image-payloads.ts`) over a push's data: `swap` gets each picture record in a
/// journal position, and what it answers replaces it. A queue's pictures stay: the composer takes them back.
fn lift_images(value: &mut Value, key: Option<&str>, swap: &mut PictureSwap<'_>) {
    match value {
        Value::Array(items) => {
            for item in items {
                lift_images(item, key, swap);
            }
        }
        Value::Object(record) => {
            if record.get("type").and_then(Value::as_str) == Some("queue_update") {
                return;
            }
            if let Some(data) = record.get("data").and_then(Value::as_str)
                && image_position(record, key)
            {
                if let Some(swapped) = swap(record, data) {
                    *value = swapped;
                }
                return;
            }
            for (child, item) in record.iter_mut() {
                lift_images(item, Some(child.as_str()), swap);
            }
        }
        _ => {}
    }
}

/// The same device and tab ownership for a transcript reply and its live pushes.
pub fn lift_reply(
    blobs: &super::blobs::BlobStore,
    device: &str,
    tab: Option<&str>,
    value: &mut Value,
    now: i64,
) -> bool {
    let mut lifted = false;
    lift_images(value, None, &mut |record, data| {
        if data.len() < PAGE_IMAGE_MIN_CHARS {
            return None;
        }
        let mime = record
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or("image/png");
        if !image_mime(mime) {
            return None;
        }
        let bytes = base64_bytes(data)?;
        let token = super::blobs::mint();
        blobs.add(
            now,
            &token,
            super::blobs::NewBlob {
                device,
                picture_tab: tab.map(Box::from),
                source: super::blobs::Source::Bytes(bytes.into()),
                mime,
                name: "picture",
                download: false,
            },
        );
        let mut swapped = record.clone();
        swapped.insert("data".into(), json!(""));
        swapped.insert(
            "blobUrl".into(),
            json!(format!("{}{token}", super::blobs::URL_PREFIX)),
        );
        lifted = true;
        Some(Value::Object(swapped))
    });
    lifted
}

/// `isImagePosition`: only these journal positions carry pictures on the links.
fn image_position(record: &Map<String, Value>, key: Option<&str>) -> bool {
    let image = record.get("type").and_then(Value::as_str) == Some("image");
    match key {
        Some("content") => image,
        Some("images") => {
            image
                || record
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .is_some_and(|mime| mime.starts_with("image/"))
        }
        _ => false,
    }
}

/// `/^image\/[\w.+-]+$/i`.
fn image_mime(mime: &str) -> bool {
    let lower = mime.to_ascii_lowercase();
    lower.strip_prefix("image/").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
    })
}

/// `Buffer.from(data, "base64")`: padding optional, whitespace and stray bits forgiven.
fn base64_bytes(data: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
    let engine = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let clean: String = data
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    engine.decode(clean.trim_end_matches('=')).ok()
}

/// The router of `host`, made at its first start; a later start keeps it (resume entries outlive a stop) and takes
/// the newer events and configuration's build.
pub fn open(
    host: u64,
    events: Events,
    config: Config,
    grants: Arc<dyn Grants>,
    blobs: Arc<BlobStore>,
) -> Arc<Host> {
    let mut all = hosts();
    if let Some(existing) = all.get(&host) {
        *existing.events.relock() = events;
        return Arc::clone(existing);
    }
    let made = Host::new(host, events, config, grants, blobs, Arc::new(now_ms), false);
    all.insert(host, Arc::clone(&made));
    made
}

/// What main's reply carries.
enum Answer {
    Value(Option<Vec<u8>>),
    Error(Box<RawValue>),
}

impl Host {
    fn new(
        host: u64,
        events: Events,
        config: Config,
        grants: Arc<dyn Grants>,
        blobs: Arc<BlobStore>,
        clock: Clock,
        manual: bool,
    ) -> Arc<Host> {
        Arc::new_cyclic(|me| Host {
            host,
            events: Mutex::new(events),
            config,
            grants,
            blobs,
            archive_copy: OnceLock::new(),
            clock,
            manual,
            state: Mutex::new(State::default()),
            me: me.clone(),
        })
    }

    pub(super) fn count(&self, device_id: &str) -> usize {
        self.state().devices.get(device_id).map_or(0, Vec::len)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.relock()
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    fn tell(&self, event: &str, data: Value) {
        let events = self.events.relock().clone();
        events.send(event, &data);
    }

    fn conns_of(state: &State, device: &str) -> Vec<Value> {
        state
            .devices
            .get(device)
            .into_iter()
            .flatten()
            .filter_map(|conn| state.conns.get(conn))
            .map(|conn| json!({ "connId": conn.conn_id, "visible": conn.visible }))
            .collect()
    }

    /// Main's copy of a device's connections (`web.conns`): after a connection came or went, or a page's presence.
    fn tell_conns(&self, state: &State, device: &str, change: &str, conn_id: &str) {
        if change != "presence" {
            super::settings::connections_changed(self.host);
        }
        self.tell(
            "web.conns",
            json!({
                "host": self.host,
                "device": device,
                "conns": Self::conns_of(state, device),
                "change": change,
                "connId": conn_id,
            }),
        );
    }

    fn attach_conn(&self, device: &str, outbox: Outbox, resume_from: Option<&str>) -> Option<u64> {
        let now = self.now();
        let mut state = self.state();
        if self.grants.grants(device).is_none()
            || state.devices.get(device).map_or(0, Vec::len) >= MAX_CONNECTIONS_PER_DEVICE
        {
            return None;
        }
        let conn_id = super::uuid()?;
        state.next_conn += 1;
        let conn = state.next_conn;
        state.conns.insert(
            conn,
            Conn {
                device: device.to_owned(),
                conn_id: conn_id.clone(),
                generation: 0,
                outbox,
                bucket: Bucket::new(now),
                queue: Vec::new(),
                flush: None,
                seq: 0,
                acked: 0,
                missed: false,
                visible: true,
                closed: false,
                awaiting_hello: false,
                misses: 0,
                last_activity: now,
                last_tick: now,
            },
        );
        state
            .devices
            .entry(device.to_owned())
            .or_default()
            .push(conn);
        self.tell_conns(&state, device, "attach", &conn_id);
        let resumed =
            resume_from.is_some_and(|from| Self::resumable(&mut state, device, from, now));
        self.send_hello(&mut state, conn, resumed);
        drop(state);
        self.start_heartbeat(conn);
        Some(conn)
    }

    // Pages echo the last hello's opaque connId. A socket UUID alone names its first hello.
    fn resume_cursor(cursor: &str) -> Option<(&str, u64)> {
        match cursor.split_once('.') {
            Some((id, generation)) => Some((id, generation.parse().ok()?)),
            None => Some((cursor, 0)),
        }
    }

    fn resumable(state: &mut State, device: &str, cursor: &str, now: i64) -> bool {
        let Some((conn_id, generation)) = Self::resume_cursor(cursor) else {
            return false;
        };
        let Some(index) = state.ended.iter().position(|e| e.conn_id == conn_id) else {
            return false;
        };
        let Some(ended) = state.ended.remove(index) else {
            return false;
        };
        ended.device == device
            && ended.generation == generation
            && ended.clean
            && ended.pushes == state.pushes.get(device).copied().unwrap_or(0)
            && now - ended.at <= RESUME_WINDOW_MS
    }

    /// A resumed hello goes at once; any other first has main prepare the page's resync (whole stream snapshots).
    fn send_hello(&self, state: &mut State, conn: u64, resumed: bool) {
        let Some(c) = state.conns.get_mut(&conn) else {
            return;
        };
        if resumed {
            let hello = self.hello(&c.device, &c.conn_id, true);
            c.write(hello);
            return;
        }
        c.awaiting_hello = true;
        let device = c.device.clone();
        self.tell(
            "web.resync",
            json!({ "host": self.host, "conn": conn, "device": device, "generation": c.generation }),
        );
    }

    fn hello(&self, device: &str, conn_id: &str, resumed: bool) -> String {
        let grants = self.grants.grants(device).unwrap_or_default();
        let mut text = format!(
            "{{\"t\":\"hello\",\"protocol\":{0},\"minClient\":{0},\"connId\":{1},\"resumed\":{2},\"features\":{3},\"grants\":{4}",
            self.config.protocol,
            key_text(conn_id),
            resumed,
            self.config.features.get(),
            serde_json::to_string(&grants).unwrap_or_else(|_| "[]".to_owned()),
        );
        if let Some(build) = self.config.build.as_deref().filter(|b| !b.is_empty()) {
            let _ = write!(text, ",\"build\":{}", key_text(build));
        }
        text.push('}');
        text
    }

    fn resynced(&self, conn: u64, generation: u64) {
        let mut state = self.state();
        let Some(c) = state.conns.get_mut(&conn) else {
            return;
        };
        if c.closed || !c.awaiting_hello || c.generation != generation {
            return;
        }
        c.awaiting_hello = false;
        // Writing the hello does not mean it reached the page before a disconnect. Only a page
        // that saw this generation can resume without reading the missed state again.
        let cursor = if generation == 0 {
            c.conn_id.clone()
        } else {
            format!("{}.{generation}", c.conn_id)
        };
        let hello = self.hello(&c.device, &cursor, false);
        c.write(hello);
    }

    /// The connection ended: judged (`clean`) with its queue still there, then forgotten; main hears it.
    fn finish(&self, state: &mut State, conn: u64) -> bool {
        let now = self.now();
        let Some(c) = state.conns.get_mut(&conn) else {
            return false;
        };
        if c.closed {
            return false;
        }
        c.closed = true;
        c.flush = None;
        let (device, conn_id, clean) = (c.device.clone(), c.conn_id.clone(), c.clean());
        let generation = c.generation;
        c.queue.clear();
        state.conns.remove(&conn);
        if let Some(list) = state.devices.get_mut(&device) {
            list.retain(|other| *other != conn);
            if list.is_empty() {
                state.devices.remove(&device);
            }
        }
        while state
            .ended
            .front()
            .is_some_and(|e| now - e.at > RESUME_WINDOW_MS)
            || state.ended.len() >= RESUME_ENTRIES_MAX
        {
            state.ended.pop_front();
        }
        let pushes = state.pushes.get(&device).copied().unwrap_or(0);
        state.ended.push_back(Ended {
            conn_id: conn_id.clone(),
            generation,
            device: device.clone(),
            pushes,
            clean,
            at: now,
        });
        // Under the same lock as `receive`: a report read before this end lands before it, none after.
        state.file_edits.forget(&conn_id);
        self.tell_conns(state, &device, "end", &conn_id);
        if let Some(ended) = CONNECTION_ENDED.get() {
            ended(&conn_id);
        }
        true
    }

    fn close_conn(&self, state: &mut State, conn: u64, code: u16, reason: &str) {
        let outbox = state.conns.get(&conn).map(|c| c.outbox.clone());
        if self.finish(state, conn)
            && let Some(outbox) = outbox
        {
            outbox.send(Outgoing::Close(code, reason.to_owned()));
        }
    }

    fn dispose(&self, conn: u64) {
        let mut state = self.state();
        self.finish(&mut state, conn);
    }

    fn close(&self, conn: u64, code: u16, reason: &str) {
        let mut state = self.state();
        self.close_conn(&mut state, conn, code, reason);
    }

    pub(super) fn revoke(&self, device: &str) {
        self.close_device(device, CLOSE_REVOKED, "revoked");
    }

    fn close_device(&self, device: &str, code: u16, reason: &str) {
        let mut state = self.state();
        for conn in state.devices.get(device).cloned().unwrap_or_default() {
            self.close_conn(&mut state, conn, code, reason);
        }
    }

    fn retire(&self, device: &str, cursor: &str) {
        let Some((conn_id, _)) = Self::resume_cursor(cursor) else {
            return;
        };
        let mut state = self.state();
        if let Some(conn) = state.connection(device, conn_id) {
            self.close_conn(&mut state, conn, CLOSE_GOING_AWAY, "resumed");
        }
    }

    fn close_all(&self, code: u16, reason: &str) {
        let mut state = self.state();
        let conns: Vec<u64> = state.conns.keys().copied().collect();
        for conn in conns {
            self.close_conn(&mut state, conn, code, reason);
        }
    }

    // --- pushes -------------------------------------------------------------------------------------------------

    /// A push already admitted and shaped for this page; `None` when it missed it (main sent no data), so the page
    /// loads its state again. A page that ended before it came missed it too: it never resumes (`resumable`), as a
    /// device-wide push since its end keeps it from resuming (`pushes`).
    fn deliver_connection(&self, device: &str, conn_id: &str, pushed: Option<&Arc<Pushed>>) {
        let mut state = self.state();
        let Some(conn) = state.connection(device, conn_id) else {
            for ended in &mut state.ended {
                if ended.conn_id == conn_id && ended.device == device {
                    ended.clean = false;
                }
            }
            return;
        };
        let Some(pushed) = pushed else {
            self.resync_missed(&mut state, conn);
            return;
        };
        let State { conns, batches, .. } = &mut *state;
        if let Some(c) = conns.get_mut(&conn) {
            self.push(conn, c, batches, pushed);
        }
    }

    fn disk_full(&self, params: &DiskFullParams) {
        let channel = &self.config.channels.disk_full;
        if !self.config.policy.get(channel).is_some_and(|policy| {
            policy.dir == Dir::Push
                && policy.mode.as_deref() == Some("pass")
                && policy.permission.is_none()
        }) {
            return;
        }
        let mut state = self.state();
        for ended in &mut state.ended {
            ended.clean = false;
        }
        if state.conns.is_empty() {
            return;
        }
        let Ok(data) = serde_json::value::to_raw_value(params) else {
            return;
        };
        let pushed = Pushed::new(channel.clone(), Some(data));
        let State { conns, batches, .. } = &mut *state;
        for (&conn, c) in conns {
            self.push(conn, c, batches, &pushed);
        }
    }

    /// The core's push to the device's window with each large picture behind a `/blob` URL of the device, the tab's
    /// (`page-images.ts` while main made these pushes): only while a page of the device looks, since a hidden page
    /// reloads its state on return.
    fn lift_pictures(&self, device: &str, ch: &str, text: Vec<u8>) -> Vec<u8> {
        if text.len() < PAGE_IMAGE_MIN_CHARS
            || !self.config.channels.pictures.iter().any(|p| p == ch)
        {
            return text;
        }
        let visible = self
            .state()
            .conns
            .values()
            .any(|conn| conn.device == device && conn.is_visible());
        if !visible {
            return text;
        }
        let Ok(mut value) = serde_json::from_slice::<Value>(&text) else {
            return text;
        };
        let tab = (value["payload"].is_array())
            .then(|| value["tabId"].as_str().map(str::to_owned))
            .flatten();
        let lifted = lift_reply(&self.blobs, device, tab.as_deref(), &mut value, self.now());
        if !lifted {
            return text;
        }
        serde_json::to_vec(&value).unwrap_or(text)
    }

    /// A push main made to the device's window (`ws-router.ts` `#deliver`'s rules until 25 Nov 2026): a push channel
    /// that is neither the page's own (`client`) nor the desktop's, workspace state only with the `workspace` grant,
    /// and a push whose policy names a permission (a webhook's key in `SCHEDULES_STATE`) only with that grant.
    fn deliver_push(&self, params: DeliverParams, bin: Option<Vec<u8>>) {
        let DeliverParams {
            device,
            conn_id,
            ch,
            missed,
            ..
        } = params;
        let channels = &self.config.channels;
        let Some(policy) = self
            .config
            .policy
            .get(&ch)
            .filter(|p| p.dir == Dir::Push && p.mode.as_deref() != Some("client"))
        else {
            return;
        };
        if channels.desktop_only.contains(&ch) {
            return;
        }
        let Some(grants) = self.grants.grants(&device) else {
            return;
        };
        let granted = |grant: &str| grants.iter().any(|held| held == grant);
        if channels.workspace_only.contains(&ch) && !granted("workspace") {
            return;
        }
        if policy
            .permission
            .as_deref()
            .is_some_and(|grant| !granted(grant))
        {
            return;
        }
        let mut data = bin
            .and_then(|bin| String::from_utf8(bin).ok())
            .and_then(|text| RawValue::from_string(text).ok());
        if ch == "home-repo:changed" {
            if conn_id.is_none() || missed {
                return;
            }
            data = data.as_deref().and_then(home_repo_change);
            if data.is_none() {
                return;
            }
        }
        if conn_id.is_none()
            && ch == channels.tab_list
            && let Some(tabs) = data.as_deref().and_then(listed_tabs)
        {
            self.state()
                .drivers
                .retain(|tab, (owner, _)| *owner != device || tabs.contains(tab));
            self.blobs.tabs_changed(&device, &tabs);
        }
        let pushed = (!missed).then(|| Pushed::new(ch, data));
        match conn_id {
            Some(conn_id) => self.deliver_connection(&device, &conn_id, pushed.as_ref()),
            None => self.deliver(&device, pushed),
        }
    }

    /// A push to the device's pages; `None` when it missed it (main sent no data).
    fn deliver(&self, device: &str, pushed: Option<Arc<Pushed>>) {
        let mut state = self.state();
        *state.pushes.entry(device.to_owned()).or_insert(0) += 1;
        let State {
            devices,
            conns,
            batches,
            ..
        } = &mut *state;
        let Some(list) = devices.get(device) else {
            return;
        };
        if let Some(pushed) = pushed {
            for conn in list {
                if let Some(c) = conns.get_mut(conn) {
                    self.push(*conn, c, batches, &pushed);
                }
            }
        } else {
            // Main thought the page gone; one that came meanwhile missed this push and loads its state again.
            for conn in list.clone() {
                self.resync_missed(&mut state, conn);
            }
        }
    }

    fn push(&self, conn: u64, c: &mut Conn, batches: &mut BatchTimers, pushed: &Arc<Pushed>) {
        if c.closed || c.awaiting_hello {
            return;
        }
        if !c.visible && self.config.channels.streams.contains(&pushed.ch) {
            c.missed = true;
            return;
        }
        c.queue.push(Arc::clone(pushed));
        if c.flush.is_some() {
            return;
        }
        batches.next += 1;
        let window = batches.next;
        c.flush = Some(window);
        if self.manual {
            batches.due.push((conn, window));
            return;
        }
        let me = self.me.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(EVENT_BATCH_MS)).await;
            if let Some(host) = me.upgrade() {
                let mut state = host.state();
                if state.conns.get(&conn).and_then(|c| c.flush) == Some(window) {
                    host.flush(&mut state, conn);
                }
                drop(state);
                host.drain_test();
            }
        });
    }

    fn resync_missed(&self, state: &mut State, conn: u64) {
        let Some(c) = state.conns.get_mut(&conn) else {
            return;
        };
        if c.closed || c.awaiting_hello {
            return;
        }
        c.missed = true;
        if c.visible {
            c.missed = false;
            c.generation += 1;
            c.queue.clear();
            c.flush = None;
            self.send_hello(state, conn, false);
        }
    }

    /// Send what is queued now.
    fn flush(&self, state: &mut State, conn: u64) {
        let Some(c) = state.conns.get_mut(&conn) else {
            return;
        };
        c.flush = None;
        if c.closed || c.queue.is_empty() {
            return;
        }
        let queue = std::mem::take(&mut c.queue);
        let batch = &self.config.channels.batch;
        for item in coalesce(&queue, batch) {
            // The grant can be withdrawn during a batch window.
            if item.ch() == "home-repo:changed"
                && !self
                    .grants
                    .grants(&c.device)
                    .is_some_and(|grants| home_repo_permitted(&grants, item.ch(), None))
            {
                continue;
            }
            c.seq += 1;
            let mut frame = format!(
                "{{\"t\":\"evt\",\"seq\":{},\"ch\":{}",
                c.seq,
                key_text(item.ch())
            );
            if let Some(data) = item.data_text(batch) {
                frame.push_str(",\"d\":");
                frame.push_str(&data);
            }
            frame.push('}');
            c.write(frame);
        }
    }

    // --- frames from the page -----------------------------------------------------------------------------------

    fn receive(&self, conn: u64, text: &str) {
        let now = self.now();
        let mut state = self.state();
        let refusal = {
            let Some(c) = state.conns.get_mut(&conn) else {
                return;
            };
            if c.closed {
                return;
            }
            c.last_activity = now;
            if text.len() > MAX_FRAME_BYTES {
                Some((CLOSE_TOO_BIG, "frame too large"))
            } else if !c.bucket.take(now) {
                Some((CLOSE_RATE_LIMITED, "too many messages"))
            } else {
                None
            }
        };
        if let Some((code, reason)) = refusal {
            return self.close_conn(&mut state, conn, code, reason);
        }
        let Some(frame) = Frame::parse(text) else {
            return self.close_conn(&mut state, conn, CLOSE_POLICY, "malformed frame");
        };
        match frame {
            Frame::Call {
                id,
                request_id,
                ch,
                args,
            } => self.dispatch(&mut state, conn, id, request_id.as_deref(), &ch, args),
            Frame::Ping => {
                if let Some(c) = state.conns.get(&conn) {
                    c.write("{\"t\":\"pong\"}".to_owned());
                }
            }
            Frame::Presence(visible) => self.set_visible(&mut state, conn, visible),
            Frame::Ack(seq) => {
                if let Some(c) = state.conns.get_mut(&conn)
                    && seq <= c.seq
                {
                    c.acked = c.acked.max(seq);
                }
            }
            Frame::Pong => {}
        }
    }

    fn set_visible(&self, state: &mut State, conn: u64, visible: bool) {
        let Some(c) = state.conns.get_mut(&conn) else {
            return;
        };
        if visible == c.visible {
            return;
        }
        c.visible = visible;
        let (device, conn_id) = (c.device.clone(), c.conn_id.clone());
        if !visible {
            let before = c.queue.len();
            let streams = &self.config.channels.streams;
            c.queue.retain(|item| !streams.contains(&item.ch));
            if c.queue.len() < before {
                c.missed = true;
            }
        } else if c.missed {
            // Whatever streamed while hidden was dropped: the page reloads its state, as after a reconnect.
            self.resync_missed(state, conn);
        }
        self.tell_conns(state, &device, "presence", &conn_id);
    }

    /// Every 20 s: a socket that said nothing for three ticks in a row is gone; a tick that ran late counts for
    /// nothing. False once the connection is gone.
    fn tick(&self, conn: u64) -> bool {
        let now = self.now();
        let mut state = self.state();
        let Some(c) = state.conns.get_mut(&conn) else {
            return false;
        };
        if c.closed {
            return false;
        }
        let late = now - c.last_tick > HEARTBEAT_MS * 3 / 2;
        let quiet = now - c.last_activity >= HEARTBEAT_MS;
        c.last_tick = now;
        if late || !quiet {
            c.misses = 0;
        } else {
            c.misses += 1;
            if c.misses >= HEARTBEAT_MAX_MISSES {
                let outbox = c.outbox.clone();
                self.finish(&mut state, conn);
                outbox.send(Outgoing::Terminate);
                return false;
            }
        }
        c.outbox.send(Outgoing::Ping);
        c.write("{\"t\":\"ping\"}".to_owned());
        true
    }

    fn start_heartbeat(&self, conn: u64) {
        if self.manual {
            return;
        }
        let me = self.me.clone();
        tokio::spawn(async move {
            let period = Duration::from_millis(HEARTBEAT_MS as u64);
            let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticks.tick().await;
                let Some(host) = me.upgrade() else { return };
                let alive = host.tick(conn);
                host.drain_test();
                if !alive {
                    return;
                }
            }
        });
    }

    // --- calls --------------------------------------------------------------------------------------------------

    /// A refusal the page reads as `web_forbidden`; an invoke is answered after what was pushed before it.
    fn refuse(&self, state: &mut State, conn: u64, id: Option<u64>, message: &str) {
        if let Some(id) = id {
            let e = json!({ "message": message, "code": "web_forbidden" });
            self.reply(state, conn, id, Answer::Error(raw(&e)));
        }
    }

    fn dispatch(
        &self,
        state: &mut State,
        conn: u64,
        id: Option<u64>,
        request_id: Option<&str>,
        ch: &str,
        args: Box<RawValue>,
    ) {
        let Some(c) = state.conns.get(&conn) else {
            return;
        };
        let device = c.device.clone();
        let conn_id = c.conn_id.clone();
        let asked = if id.is_some() { Dir::Invoke } else { Dir::Send };
        let Some(grants) = self.grants.grants(&device) else {
            // Revoked while connected: the socket closes, and the refused call has nobody to tell.
            self.close_conn(state, conn, CLOSE_REVOKED, "revoked");
            return;
        };
        let heavy = if let Some(own) = self.config.web_channels.get(ch) {
            if let Err(message) = authorize(&grants, asked, own.dir, &own.permission, ch) {
                return self.refuse(state, conn, id, &message);
            }
            own.heavy
        } else {
            let policy = self.config.policy.get(ch).filter(|p| p.dir != Dir::Push);
            let Some(policy) = policy else {
                return self.refuse(state, conn, id, &format!("Unknown channel {ch}"));
            };
            if policy.mode.as_deref() == Some("boundary") {
                let message = format!("{ch} is not available to a paired web device");
                return self.refuse(state, conn, id, &message);
            }
            let permission = policy.permission.as_deref().unwrap_or("pairing-admin");
            if let Err(message) = authorize(&grants, asked, policy.dir, permission, ch) {
                return self.refuse(state, conn, id, &message);
            }
            if let Err(message) = self.config.check_request(ch, &args, &grants) {
                return self.refuse(state, conn, id, &message);
            }
            if ch == self.config.channels.file_edit_report {
                return self.file_edit_report(state, conn, id, &device, &conn_id, &args);
            }
            self.config.channels.heavy.iter().any(|heavy| heavy == ch)
        };
        if heavy {
            let held = state.heavy.entry(device.clone()).or_insert(0);
            if *held >= HEAVY_CALLS_PER_DEVICE {
                return self.refuse(state, conn, id, "Too many heavy requests at once");
            }
            *held += 1;
        }
        let answered = id.is_some() || heavy;
        state.next_call += 1;
        let call = state.next_call;
        if answered {
            state.calls.insert(
                call,
                Pending {
                    conn,
                    id,
                    heavy: heavy.then(|| device.clone()),
                },
            );
        }
        let events = self.events.relock().clone();
        events.send_bin(
            "web.call",
            &json!({
                "host": self.host,
                "call": call,
                "requestId": request_id,
                "answer": answered,
                "device": device,
                "connId": conn_id,
                "dir": asked.name(),
                "ch": ch,
            }),
            args.get().as_bytes().to_vec(),
        );
    }

    /// `FILE_EDIT_REPORT`, answered here: recorded in the frame's own run under the state lock, so it never lands
    /// after its connection's `finish` (a picture-carrying shape is not a report: `parse_report` takes only
    /// `{dirtyTabId}`). Main hears `web.fileEdits` to sweep the openers a page held back. An invoke's answer leaves
    /// after what was pushed before it.
    fn file_edit_report(
        &self,
        state: &mut State,
        conn: u64,
        id: Option<u64>,
        device: &str,
        conn_id: &str,
        args: &RawValue,
    ) {
        if let Some(dirty) = file_edits::parse_report(args) {
            state.file_edits.report(device, conn_id, dirty);
            self.tell(
                "web.fileEdits",
                json!({ "host": self.host, "device": device }),
            );
        }
        if let Some(id) = id {
            self.reply(state, conn, id, Answer::Value(None));
        }
    }

    /// Main ran a call: its heavy slot is free, and an invoke's answer leaves after everything pushed before it.
    fn answered(&self, call: u64, answer: Answer) {
        let mut state = self.state();
        let Some(pending) = state.calls.remove(&call) else {
            return;
        };
        if let Some(device) = &pending.heavy {
            let left = state
                .heavy
                .get(device)
                .copied()
                .unwrap_or(1)
                .saturating_sub(1);
            if left == 0 {
                state.heavy.remove(device);
            } else {
                state.heavy.insert(device.clone(), left);
            }
        }
        if let Some(id) = pending.id {
            self.reply(&mut state, pending.conn, id, answer);
        }
    }

    fn reply(&self, state: &mut State, conn: u64, id: u64, answer: Answer) {
        self.flush(state, conn);
        let Some(c) = state.conns.get(&conn) else {
            return;
        };
        let text = match answer {
            Answer::Value(Some(value)) => format!(
                "{{\"t\":\"res\",\"id\":{id},\"ok\":true,\"v\":{}}}",
                String::from_utf8_lossy(&value)
            ),
            Answer::Value(None) => format!("{{\"t\":\"res\",\"id\":{id},\"ok\":true}}"),
            Answer::Error(e) => format!(
                "{{\"t\":\"res\",\"id\":{id},\"ok\":false,\"e\":{}}}",
                e.get()
            ),
        };
        c.write(text);
    }
}

fn raw(value: &Value) -> Box<RawValue> {
    serde_json::value::to_raw_value(value)
        .unwrap_or_else(|_| serde_json::value::to_raw_value(&Value::Null).expect("null is JSON"))
}

fn authorize(
    grants: &[String],
    asked: Dir,
    declared: Dir,
    permission: &str,
    ch: &str,
) -> Result<(), String> {
    if asked != declared {
        return Err(format!("{ch} is not a {} channel", asked.name()));
    }
    if !grants.iter().any(|g| g == permission) {
        return Err(format!("This device may not use {ch} ({permission})"));
    }
    Ok(())
}

/// Read just the objects that carry policy fields. A prompt's nested content stays raw.
fn object(raw: Option<&RawValue>) -> Result<Option<Members>, String> {
    let Some(raw) = raw.filter(|value| value.get().starts_with('{')) else {
        return Ok(None);
    };
    Members::parse(raw)
        .map(Some)
        .ok_or_else(|| "Invalid request object".to_owned())
}

fn writes_mobile_web(request: &Members) -> bool {
    request
        .get("key")
        .and_then(string_of)
        .is_some_and(|key| key.to_lowercase().starts_with("mobileweb"))
}

impl Config {
    /// Extra grants depend on the operation inside these channels. Decide using the same device
    /// record as the channel check, before forwarding anything to main.
    fn check_request(&self, ch: &str, args: &RawValue, grants: &[String]) -> Result<(), String> {
        let has = |grant: &str| grants.iter().any(|held| held == grant);
        let channels = &self.channels;
        if ch.starts_with("home-repo:") {
            let invalid = "Invalid home repository request";
            let [request]: [&RawValue; 1] =
                serde_json::from_str(args.get()).map_err(|_| invalid)?;
            let request = object(Some(request))?.ok_or(invalid)?;
            let op = request
                .get("op")
                .map(|s| string_of(s).ok_or(invalid))
                .transpose()?;
            if !home_repo_permitted(grants, ch, op.as_deref()) {
                return Err("This device may not use that home repository operation".into());
            }
            return Ok(());
        }
        if ch == channels.section_order && !has("workspace") {
            return Err("Moving device sections requires workspace access".into());
        }
        if ch == channels.remote_accounts {
            // A phone reaches a second computer through the desktop's account relay.
            // Admit only the picker and role operations, with the same grant as on this computer.
            let args: Vec<Value> =
                serde_json::from_str(args.get()).map_err(|_| "Invalid paired account request")?;
            let inner = crate::remote::devices::host_call::web_account_channel(&args)
                .ok_or("Invalid paired account operation")?;
            let policy = self
                .policy
                .get(inner)
                .filter(|policy| policy.mode.as_deref() == Some("pass"))
                .ok_or("Unavailable paired account operation")?;
            return authorize(
                grants,
                Dir::Invoke,
                policy.dir,
                policy
                    .permission
                    .as_deref()
                    .ok_or("Missing account permission")?,
                inner,
            );
        }
        let rpc = channels.rpc.iter().any(|channel| channel == ch);
        if !(rpc
            || ch == channels.spawn_tab
            || ch == channels.sidebar_command
            || ch == channels.prefs_set)
        {
            return Ok(());
        }
        let args: Vec<&RawValue> =
            serde_json::from_str(args.get()).map_err(|_| "Invalid request arguments")?;
        let Some(request) = object(args.first().copied())? else {
            return Ok(());
        };
        if rpc {
            let Some(command) = object(request.get("command"))? else {
                return Ok(());
            };
            let Some(kind) = command.get("type").and_then(string_of) else {
                return Ok(());
            };
            if let Some(needed) = self.rpc_permissions.get(&kind)
                && !has(needed)
                && !(kind == "marketplace_action"
                    && command.get("action").and_then(string_of).as_deref()
                        == Some("list_available"))
            {
                return Err(format!("{kind} requires {needed}"));
            }
            if self.host_only.contains(&kind) {
                return Err(format!("{kind} is set by this computer only"));
            }
        } else if ch == channels.spawn_tab && !has("extensions-admin") {
            if let Some(home) = object(request.get("botHome"))?
                && let Some(rotate) = home.get("rotate")
                && serde_json::from_str(rotate.get())
                    .as_ref()
                    .map_or(true, momo_base::json::truthy)
            {
                return Err("Starting a new bot chat requires bot management access.".into());
            }
        } else if ch == channels.sidebar_command
            && !has("settings-write")
            && request.get("action").and_then(string_of).as_deref() == Some("layout")
        {
            return Err("Changing sidebar preferences requires settings-write".into());
        } else if ch == channels.prefs_set && !has("pairing-admin") && writes_mobile_web(&request) {
            return Err("This device may not change Mobile web settings (pairing-admin)".into());
        }
        Ok(())
    }
}

/// A page's frame (`FrameSchema`): a call (`inv` with its id, `snd` without), an acknowledgement, its presence, a
/// ping or a pong. Anything else, or a frame missing what its kind needs, is malformed.
enum Frame {
    Call {
        id: Option<u64>,
        request_id: Option<String>,
        ch: String,
        args: Box<RawValue>,
    },
    Ack(u64),
    Presence(bool),
    Ping,
    Pong,
}

/// `z.number().int().nonnegative()` for what fits a u64.
fn whole(raw: &RawValue) -> Option<u64> {
    let Value::Number(number) = serde_json::from_str::<Value>(raw.get()).ok()? else {
        return None;
    };
    if let Some(n) = number.as_u64() {
        return Some(n);
    }
    let n = number.as_f64()?;
    (n >= 0.0 && n.fract() == 0.0 && n < u64::MAX as f64).then_some(n as u64)
}

impl Frame {
    fn parse(text: &str) -> Option<Frame> {
        let members: Members = serde_json::from_str(text).ok()?;
        let kind = string_of(members.get("t")?)?;
        match kind.as_str() {
            "inv" | "snd" => {
                let id = if kind == "inv" {
                    Some(whole(members.get("id")?)?)
                } else {
                    None
                };
                let request_id = match members.get("requestId") {
                    Some(raw) => {
                        let key = string_of(raw)?;
                        if key.is_empty() || key.len() > 128 || !key.is_ascii() {
                            return None;
                        }
                        Some(key)
                    }
                    None => None,
                };
                let ch = string_of(members.get("ch")?)?;
                let units = ch.encode_utf16().count();
                if !(1..=128).contains(&units) {
                    return None;
                }
                let args = members.get("a")?;
                let items: Vec<&RawValue> = serde_json::from_str(args.get()).ok()?;
                if items.len() > 16 {
                    return None;
                }
                Some(Frame::Call {
                    id,
                    request_id,
                    ch,
                    args: args.to_owned(),
                })
            }
            "ack" => Some(Frame::Ack(whole(members.get("seq")?)?)),
            "presence" => match members.get("visible")?.get() {
                "true" => Some(Frame::Presence(true)),
                "false" => Some(Frame::Presence(false)),
                _ => None,
            },
            "ping" => Some(Frame::Ping),
            "pong" => Some(Frame::Pong),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The edge's side.

/// One page connection, as the edge holds it.
struct PageConnection {
    host: Arc<Host>,
    conn: u64,
}

impl Connection for PageConnection {
    fn receive(&self, text: String) {
        self.host.receive(self.conn, &text);
        self.host.drain_test();
    }

    fn close(&self, code: u16, reason: &str) {
        self.host.close(self.conn, code, reason);
        self.host.drain_test();
    }

    fn dispose(&self) {
        self.host.dispose(self.conn);
        self.host.drain_test();
    }
}

impl Router for Host {
    fn connection_count<'a>(&'a self, device_id: &'a str) -> BoxFuture<'a, usize> {
        let count = self.count(device_id);
        Box::pin(async move { count })
    }

    fn retire<'a>(&'a self, device_id: &'a str, connection_id: &'a str) -> BoxFuture<'a, ()> {
        Host::retire(self, device_id, connection_id);
        Box::pin(async {})
    }

    fn attach<'a>(
        &'a self,
        device_id: &'a str,
        outbox: Outbox,
        resume_from: Option<&'a str>,
    ) -> BoxFuture<'a, Option<Box<dyn Connection>>> {
        let attached = self
            .attach_conn(device_id, outbox, resume_from)
            .and_then(|conn| {
                let host = self.me.upgrade()?;
                let connection: Box<dyn Connection> = Box::new(PageConnection { host, conn });
                Some(connection)
            });
        Box::pin(async move { attached })
    }

    fn close_all(&self, code: u16, reason: &str) {
        Host::close_all(self, code, reason);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// What main sends.

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeliverParams {
    host: u64,
    device: String,
    #[serde(default, deserialize_with = "connection_target")]
    conn_id: Option<String>,
    ch: String,
    /// Main sent no data: a stream to a device it holds no page of, or data it could not write.
    #[serde(default)]
    missed: bool,
}

// Only an absent connId means fanout. A present null or non-string must not widen the target.
fn connection_target<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

/// The tab ids a `TAB_LIST_CHANGED` payload names (`{tabs: [{tabId}]}`), none when it is not a list.
fn listed_tabs(data: &RawValue) -> Option<std::collections::HashSet<String>> {
    #[derive(Deserialize)]
    struct Listed {
        tabs: Vec<Value>,
    }
    let listed: Listed = serde_json::from_str(data.get()).ok()?;
    Some(
        listed
            .tabs
            .iter()
            .filter_map(|tab| tab.get("tabId")?.as_str().map(str::to_owned))
            .collect(),
    )
}

#[derive(Deserialize, serde::Serialize)]
struct DiskFullParams {
    #[serde(skip_serializing)]
    host: u64,
    files: Vec<String>,
}

#[derive(Deserialize)]
struct ReplyParams {
    host: u64,
    call: u64,
    ok: bool,
    #[serde(default)]
    e: Option<Box<RawValue>>,
}

#[derive(Deserialize)]
struct ConnParams {
    host: u64,
    conn: u64,
    generation: u64,
}

#[derive(Deserialize)]
struct CloseDeviceParams {
    host: u64,
    device: String,
    code: u16,
    reason: String,
}

fn deliver(push: PushCall) {
    let Ok(params) = serde_json::from_str::<DeliverParams>(push.params.get()) else {
        return;
    };
    let Some(host) = host_of(params.host) else {
        return;
    };
    host.deliver_push(params, push.bin);
    host.drain_test();
}

fn disk_full(push: PushCall) {
    let Ok(params) = serde_json::from_str::<DiskFullParams>(push.params.get()) else {
        return;
    };
    if params.files.iter().any(|name| {
        name.contains(['/', '\\'])
            || matches!(name.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
    }) {
        return;
    }
    if let Some(host) = host_of(params.host) {
        host.disk_full(&params);
        host.drain_test();
    }
}

fn reply(push: PushCall) {
    let Ok(params) = serde_json::from_str::<ReplyParams>(push.params.get()) else {
        return;
    };
    let Some(host) = host_of(params.host) else {
        return;
    };
    let answer = if params.ok {
        Answer::Value(push.bin)
    } else {
        Answer::Error(
            params
                .e
                .unwrap_or_else(|| raw(&json!({ "message": "failed" }))),
        )
    };
    host.answered(params.call, answer);
    host.drain_test();
}

fn resynced(push: PushCall) {
    let Ok(params) = serde_json::from_str::<ConnParams>(push.params.get()) else {
        return;
    };
    if let Some(host) = host_of(params.host) {
        host.resynced(params.conn, params.generation);
        host.drain_test();
    }
}

fn close_device(push: PushCall) {
    let Ok(params) = serde_json::from_str::<CloseDeviceParams>(push.params.get()) else {
        return;
    };
    if let Some(host) = host_of(params.host) {
        host.close_device(&params.device, params.code, &params.reason);
        host.drain_test();
    }
}

#[derive(Deserialize)]
struct WindowParams {
    win: i64,
    /// The host's router and the device; absent once main destroyed the window (the device was revoked).
    host: Option<u64>,
    device: Option<String>,
}

/// `web.window {win, host, device}`: main made a device's window; `{win}` alone: it is gone.
fn window(push: PushCall) {
    let Ok(params) = serde_json::from_str::<WindowParams>(push.params.get()) else {
        return;
    };
    let mut windows = WINDOWS.relock();
    match (params.host, params.device) {
        (Some(host), Some(device)) if params.win < 0 => {
            windows.insert(params.win, (host, device));
        }
        _ => {
            windows.remove(&params.win);
        }
    }
}

pub fn register(registry: &mut Registry) {
    registry.add_push("web.deliver", deliver);
    registry.add_push("web.diskFullState", disk_full);
    registry.add_push("web.reply", reply);
    registry.add_push("web.resynced", resynced);
    registry.add_push("web.closeDevice", close_device);
    registry.add_push("web.window", window);
    test_hooks::register(registry);
}

// ---------------------------------------------------------------------------------------------------------------
// Main's parity suite (`ws-router.test.ts`): a router with no edge, its timers and clock driven by the test, its
// sockets read back as events. Served only on a host a test opened.

mod test_hooks {
    use super::*;
    use tokio::sync::mpsc;

    struct TestDevices(Mutex<HashMap<String, Vec<String>>>);

    impl Grants for TestDevices {
        fn grants(&self, device_id: &str) -> Option<Vec<String>> {
            self.0.relock().get(device_id).cloned()
        }
    }

    pub(super) struct Rig {
        now: Mutex<i64>,
        devices: Arc<TestDevices>,
        /// Each socket's queue and the outbox counting it: a text the test is handed has left the queue, as a text the
        /// edge starts writing has (`server.rs` calls `Outbox::taken`), so the slow-consumer budget counts the backlog,
        /// not every byte the connection ever sent.
        sockets: Mutex<Vec<(u64, mpsc::UnboundedReceiver<Outgoing>, Outbox)>>,
    }

    static RIGS: LazyLock<Mutex<HashMap<u64, Arc<Rig>>>> = LazyLock::new(Mutex::default);

    fn rig(host: u64) -> Option<Arc<Rig>> {
        RIGS.relock().get(&host).cloned()
    }

    impl Host {
        /// What the test's sockets were sent, as `web.router.test.sent` events, before the call or push answers.
        pub(super) fn drain_test(&self) {
            let Some(rig) = rig(self.host) else { return };
            let mut sockets = rig.sockets.relock();
            for (socket, inbox, outbox) in sockets.iter_mut() {
                while let Ok(outgoing) = inbox.try_recv() {
                    let sent = match outgoing {
                        Outgoing::Text(text) => {
                            outbox.taken(text.len());
                            json!({ "kind": "text", "text": text })
                        }
                        Outgoing::Ping => json!({ "kind": "ping" }),
                        Outgoing::Close(code, reason) => {
                            json!({ "kind": "close", "code": code, "reason": reason })
                        }
                        Outgoing::Terminate => json!({ "kind": "terminate" }),
                    };
                    let mut sent = sent;
                    sent["host"] = self.host.into();
                    sent["socket"] = (*socket).into();
                    self.tell("web.router.test.sent", sent);
                }
            }
        }
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OpenParams {
        host: u64,
        now: i64,
        manual_timers: bool,
        blob_user_data: Option<std::path::PathBuf>,
        config: Config,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Params {
        host: u64,
        #[serde(default)]
        socket: u64,
        #[serde(default)]
        device: String,
        #[serde(default)]
        grants: Option<Vec<String>>,
        #[serde(default)]
        resume_from: Option<String>,
        #[serde(default)]
        text: String,
        #[serde(default)]
        code: u16,
        #[serde(default)]
        now: Option<i64>,
        op: String,
    }

    async fn open(call: Call) -> Result<Reply, Fault> {
        let params: OpenParams = call.params()?;
        let devices = Arc::new(TestDevices(Mutex::default()));
        let rig = Arc::new(Rig {
            now: Mutex::new(params.now),
            devices: Arc::clone(&devices),
            sockets: Mutex::default(),
        });
        let clock_rig = Arc::clone(&rig);
        let clock: Clock = Arc::new(move || *clock_rig.now.relock());
        let host = Host::new(
            params.host,
            call.events.clone(),
            params.config,
            devices,
            match params.blob_user_data {
                Some(path) => super::super::blobs::open(&path),
                None => Arc::new(BlobStore::new(
                    String::new(),
                    super::super::blobs::IDLE_TTL_MS,
                )),
            },
            clock,
            params.manual_timers,
        );
        RIGS.relock().insert(params.host, rig);
        hosts().insert(params.host, host);
        Reply::json(&Value::Null)
    }

    async fn op(call: Call) -> Result<Reply, Fault> {
        let params: Params = call.params()?;
        let (Some(host), Some(rig)) = (host_of(params.host), rig(params.host)) else {
            return Err(Fault::new("invalid_params", "no router test host"));
        };
        if let Some(now) = params.now {
            *rig.now.relock() = now;
        }
        let result = match params.op.as_str() {
            "device" => {
                let mut table = rig.devices.0.relock();
                match params.grants {
                    Some(grants) => table.insert(params.device.clone(), grants),
                    None => table.remove(&params.device),
                };
                Value::Null
            }
            "attach" => {
                let (sender, inbox) = mpsc::unbounded_channel();
                let outbox = Outbox::new(sender);
                match host.attach_conn(
                    &params.device,
                    outbox.clone(),
                    params.resume_from.as_deref(),
                ) {
                    Some(conn) => {
                        rig.sockets.relock().push((conn, inbox, outbox));
                        json!({ "socket": conn })
                    }
                    None => Value::Null,
                }
            }
            "receive" => {
                host.receive(params.socket, &params.text);
                Value::Null
            }
            "dispose" => {
                host.dispose(params.socket);
                Value::Null
            }
            "close" => {
                host.close(params.socket, params.code, &params.text);
                Value::Null
            }
            "sync" => Value::Null,
            "retire" => {
                Host::retire(&host, &params.device, &params.text);
                Value::Null
            }
            "timers" => {
                let state = host.state();
                let due: Vec<u64> = state
                    .batches
                    .due
                    .iter()
                    .filter(|(conn, window)| {
                        state.conns.get(conn).and_then(|c| c.flush) == Some(*window)
                    })
                    .map(|_| EVENT_BATCH_MS)
                    .collect();
                json!(due)
            }
            "flush" => {
                let mut state = host.state();
                let due = std::mem::take(&mut state.batches.due);
                for (conn, window) in due {
                    if state.conns.get(&conn).and_then(|c| c.flush) == Some(window) {
                        host.flush(&mut state, conn);
                    }
                }
                Value::Null
            }
            "tick" => {
                let conns: Vec<u64> = {
                    let state = host.state();
                    let mut conns: Vec<u64> = state.conns.keys().copied().collect();
                    conns.sort_unstable();
                    conns
                };
                for conn in conns {
                    host.tick(conn);
                }
                Value::Null
            }
            "count" => json!(host.state().devices.get(&params.device).map_or(0, Vec::len)),
            "edits" => json!(
                host.state()
                    .file_edits
                    .edits(&params.device, &params.text)
                    .as_str()
            ),
            _ => return Err(Fault::new("invalid_params", "unknown router test op")),
        };
        host.drain_test();
        Reply::json(&result)
    }

    /// `web.router.test.pageSend {wins, ch, data}`: a push the core makes itself (`pages.rs`), as the pool will.
    async fn page_send(call: Call) -> Result<Reply, Fault> {
        #[derive(Deserialize)]
        struct PageSend {
            wins: Vec<i64>,
            ch: String,
            data: Value,
        }
        let params: PageSend = call.params()?;
        crate::pages::send(&params.wins, &params.ch, &params.data);
        Reply::json(&Value::Null)
    }

    pub(super) fn register(registry: &mut Registry) {
        registry.add("web.router.test.open", |call| Box::pin(open(call)));
        registry.add("web.router.test", |call| Box::pin(op(call)));
        registry.add("web.router.test.pageSend", |call| Box::pin(page_send(call)));
    }
}

#[test]
fn only_completed_assistant_messages_add_to_the_web_devices_total() {
    let events = json!([
        {"type":"message_update","message":{"role":"assistant","usage":{"totalTokens":80}}},
        {"type":"message_end","message":{"role":"user","usage":{"totalTokens":30}}},
        {"type":"message_end","message":{"role":"assistant","usage":{"totalTokens":10}}},
        {"type":"message_end","message":{"role":"assistant","usage":{"totalTokens":8}}},
    ]);
    assert_eq!(reply_tokens(&events), 18);
}

#[cfg(test)]
#[path = "router_tests.rs"]
mod tests;
