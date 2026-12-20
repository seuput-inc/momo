//! A device's tabs whose omp runs on a paired host, in the core (docs/rust-node-removal.md "Design: the remote link
//! moves into the core", step R-D; was main's `RemoteSidecar` per tab and `RemoteDevices`' relay of each `tab.event`).
//!
//! Each tab is a [`RemoteTab`] over its host's [`Client`]: the client numbers the tab's `tab.*` requests and matches
//! their answers on the link's own task, rejects what is pending `remote_offline` when the link ends, and hands each
//! `tab.event` here (`link_event`) in the order it came. Its link's transitions reach the tabs in the order the client
//! made them (`client_state`); a close the link could not carry waits per client ([`PendingTabCloses`]) and goes out
//! when the link is back.
//!
//! **The pool is fed here.** What a tab tells ([`Out`]) goes to the hub thread, one tab's in order, and the pool's
//! rules read it there (`pool::feed_remote`: status with its turn, the host's run, the asks a re-attach re-sends with
//! their kinds, `shownElsewhere`, `viewEnded`, `sessionDeleted`, the stream and its page sends, and every other event
//! main's pool once fed from `RemoteSidecar`). Only then is main told (`remote.tab.out`), so main's own readers of a
//! tab (`ipc.ts`, the summaries, the host-tool executor) hear it after the pool did, as a lane's: main's
//! copy of the stream is what main reads of a lane's ([`crate::remote::events::slim::main_copy`]). Main keeps a thin client per tab
//! (`src/main/remote/core-remote-tab.ts`) that mirrors the tab's state from those messages and sends its calls here.
//!
//! Calls: `remote.tab.open` → `{tab}`; `remote.tab.start`, `remote.tab.restart`, `remote.tab.adoptCwd`,
//! `remote.tab.side`, `remote.tab.cancelWait`, `remote.tab.continueCut`, `remote.tab.dismissCut`,
//! `remote.tab.command`; pushes `remote.tab.shown`,
//! `remote.tab.syncImageGeneration`, `remote.tab.inject`, `remote.tab.dispose`, `remote.tab.listed`. A failure is
//! answered as `{error: {code, message, holder?}}`, never a fault, so main rebuilds the error the tab threw. And
//! Push `remote.client.send {client, call, method, params, timeoutMs}`: a request of main's own over the client's
//! link, answered by the event `remote.client.answer {client, call, answer: {result} | {error}}`.

use momo_base::relock::Relock;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::client::{Client, LinkState, answer_json};
use super::tab::{
    LinkError, Out, PendingTabCloses, RemoteTab, SideChannel, SignInStandIn, Sink, TabBytes,
    TabLink, TabOptions, Turn,
};
use crate::remote::events::slim::Slimmer;
use crate::server::{Call, Events, Fault, PushCall, Registry, Reply};

/// The names a host may send a tab (`TAB_EVENT_NAMES`, app-protocol.ts): an older device drops the rest.
const TAB_EVENT_NAMES: [&str; 30] = [
    "workerReport",
    "status",
    "events",
    "extensionUi",
    "hostToolCall",
    "hostUriRequest",
    "subagentFrame",
    "liveFrame",
    "btwFrame",
    "modelCatalogUpdate",
    "commandsUpdate",
    "configUpdate",
    "promptResult",
    "sessionSettled",
    "commandOutput",
    "sessionInfoUpdate",
    "worktreeWait",
    "extensionError",
    "session",
    "bridge",
    "awaitingConnection",
    "openAsks",
    "signIn",
    "viewEnded",
    "sessionDeleted",
    "run",
    "agentReview",
    "scheduledRetry",
    "cutOff",
    "resumeHandle",
];

/// The extension-UI methods that block the host's omp until answered (`BLOCKING_UI_METHODS`, rpc-types.ts).
const BLOCKING_UI_METHODS: [&str; 7] = [
    "select", "confirm", "ask", "form", "input", "editor", "open_url",
];

/// The words a tab shows that main's language picks; told again at each start.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Words {
    offline: String,
    unanswered: String,
    sign_in_failure: Option<Value>,
}

struct Entry {
    tab: Arc<RemoteTab>,
    client: Arc<Client>,
    book: Option<u64>,
    rtab: String,
    keep_on_host: Arc<AtomicBool>,
    words: Arc<Mutex<Words>>,
}

#[derive(Default)]
struct Tabs {
    next: u64,
    entries: HashMap<u64, Entry>,
    /// Closes the link could not carry, by client.
    closes: HashMap<u64, Arc<PendingTabCloses>>,
    /// The sessions each host's list names (`HostSessionList.listsRef`), by host device: main tells it as the list
    /// changes.
    listed: HashMap<String, HashSet<String>>,
}

static TABS: LazyLock<Mutex<Tabs>> = LazyLock::new(Mutex::default);

/// Never held while a tab runs: a tab's sink takes it.
fn tabs() -> MutexGuard<'static, Tabs> {
    TABS.relock()
}

fn closes_of(client: u64) -> Arc<PendingTabCloses> {
    tabs().closes.entry(client).or_default().clone()
}

/// A client's link, as a tab sees it.
struct ClientLink(Arc<Client>);

impl TabLink for ClientLink {
    fn device(&self) -> String {
        self.0.device_id.clone()
    }

    fn state(&self) -> LinkState {
        self.0.state()
    }

    fn request(
        &self,
        method: &str,
        params: Value,
        timeout_ms: Option<u64>,
    ) -> BoxFuture<'static, Result<Value, LinkError>> {
        self.0
            .request(method, announce_host_tools(method, params), timeout_ms)
    }
}

// Announce support on every attachment. The event name alone is not a
// capability: older clients recognized hostToolCall but never answered it.
fn announce_host_tools(method: &str, mut params: Value) -> Value {
    if method == "tab.open" {
        params["hostToolCalls"] = Value::Bool(true);
    }
    params
}

// ---- the link's side -----------------------------------------------------------------------------------------------

/// A tab can outlive removal and a fresh pairing. Rebind it before dialing,
/// and never attach a tab from another profile that knows the same host.
pub(super) fn relink(book: u64, client: &Arc<Client>) {
    let waiting: Vec<_> = tabs()
        .entries
        .values_mut()
        .filter(|e| {
            e.book == Some(book)
                && e.client.device_id == client.device_id
                && e.client.id != client.id
        })
        .map(|entry| {
            entry.client = client.clone();
            entry.tab.clone()
        })
        .collect();
    for tab in waiting {
        tab.relink(Arc::new(ClientLink(client.clone())));
    }
}

/// A `tab.event` frame's data from client `client`'s link (`TabEventMessage`), on the link's task.
pub fn link_event(client: u64, data: &Value) {
    let Some(rtab) = data
        .get("rtab")
        .and_then(Value::as_str)
        .filter(|r| !r.is_empty())
    else {
        return;
    };
    let Some(name) = data.get("name").and_then(Value::as_str) else {
        return;
    };
    let arg = data.get("arg");
    if !TAB_EVENT_NAMES.contains(&name) || (name != "viewEnded" && arg.is_none()) {
        return;
    }
    let tab = tabs()
        .entries
        .values()
        .find(|entry| entry.client.id == client && entry.rtab == rtab)
        .map(|entry| entry.tab.clone());
    if let Some(tab) = tab {
        tab.handle_event(name, arg);
    }
}

/// Client `client`'s link changed state (in the order the client made them): its tabs follow, and once it is back
/// the closes it could not carry go out.
pub fn client_state(client: u64, state: LinkState) {
    let (tabs_of, link) = {
        let tabs = tabs();
        let held: Vec<(Arc<RemoteTab>, Arc<Client>)> = tabs
            .entries
            .values()
            .filter(|entry| entry.client.id == client)
            .map(|entry| (entry.tab.clone(), entry.client.clone()))
            .collect();
        let link = held.first().map(|(_, client)| client.clone());
        (held, link)
    };
    for (tab, _) in &tabs_of {
        tab.link_state_changed(state);
    }
    if state != LinkState::Online {
        return;
    }
    let link = link.or_else(|| super::client_of(client));
    if let Some(link) = link {
        closes_of(client).flush(move |rtab| link.request("tab.close", json!({"rtab": rtab}), None));
    }
}

// ---- what a tab tells ----------------------------------------------------------------------------------------------

/// What a tab's pool entry and main hear of one [`Out`], in that order.
struct Delivery {
    pool: u64,
    tab: String,
    feeds: Vec<(&'static str, Value, bool)>,
    /// What main hears: the name and argument; `events` are copied as main reads a lane's.
    name: &'static str,
    arg: Value,
    events: Option<Vec<Value>>,
    out: Option<Events>,
    handle: u64,
    me: Weak<RemoteTab>,
}

struct TabSink {
    handle: u64,
    pool: u64,
    tab: String,
    log: Events,
    out: Option<Events>,
    /// Event name → the `IPC_EVENTS` key a shown tab forwards it on (`FORWARDED_TAB_EVENTS`).
    forward: HashMap<String, String>,
    me: Mutex<Weak<RemoteTab>>,
}

impl Sink for TabSink {
    fn emit(&self, out: Out) {
        match out {
            Out::Log { step, details } => {
                self.log.send(
                    "remote.tab.log",
                    &json!({"tab": self.handle, "step": step, "details": details}),
                );
            }
            Out::DeferClose(rtab) => {
                let client = tabs()
                    .entries
                    .get(&self.handle)
                    .map(|entry| entry.client.id);
                if let Some(client) = client {
                    closes_of(client).defer(&rtab);
                }
            }
            Out::Disposed => {
                let entry = tabs().entries.remove(&self.handle);
                if let Some(entry) = entry {
                    super::preview::close_tab(entry.client.id, &entry.rtab);
                }
                hub_forget(self.handle);
            }
            other => {
                let me = self.me.relock().clone();
                let (feeds, name, arg, events) = feeds_of(other, &self.forward);
                deliver(Delivery {
                    pool: self.pool,
                    tab: self.tab.clone(),
                    feeds,
                    name,
                    arg,
                    events,
                    out: self.out.clone(),
                    handle: self.handle,
                    me,
                });
            }
        }
    }
}

type Feeds = Vec<(&'static str, Value, bool)>;

/// What the pool reads of one [`Out`] (as main's pool listener fed a `RemoteSidecar`'s events) and what main hears.
fn feeds_of(
    out: Out,
    forward: &HashMap<String, String>,
) -> (Feeds, &'static str, Value, Option<Vec<Value>>) {
    match out {
        Out::Status {
            payload,
            turn,
            from_link,
        } => {
            let mut status = Map::new();
            status.insert("status".into(), payload["status"].clone());
            let turn_value = match &turn {
                Turn::Absent => None,
                Turn::Null => Some(Value::Null),
                Turn::Some(turn) => Some(turn.clone()),
            };
            if let Some(turn) = &turn_value {
                status.insert("hostTurn".into(), turn.clone());
            }
            for key in ["sessionHeld", "slow", "queued", "message", "sessionEnded"] {
                if let Some(value) = payload.get(key) {
                    status.insert(key.into(), value.clone());
                }
            }
            status.insert("failure".into(), failure_of(&payload));
            let mut arg = json!({"payload": payload});
            if let Some(turn) = turn_value {
                arg["turn"] = turn;
            }
            (
                vec![
                    ("status", Value::Object(status), from_link),
                    ("pageStatus", payload, from_link),
                ],
                "status",
                arg,
                None,
            )
        }
        Out::Events { public, host } => {
            let mut page = json!({"events": public});
            if host != public {
                page["host"] = Value::Array(host);
            }
            (
                vec![("pageEvents", page, false)],
                "events",
                Value::Null,
                Some(public),
            )
        }
        Out::Event { name, arg } => {
            let mut feeds: Feeds = Vec::new();
            let mut add = |event: &'static str, payload: Value| feeds.push((event, payload, false));
            match name.as_str() {
                "workerReport" => add("workerReport", arg.clone()),
                "hostToolCall" => add("hostToolCall", arg.clone()),
                "hostReplyDelivered" => add("hostReplyDelivered", arg.clone()),
                "hostRun" => add("hostRun", arg.clone()),
                "worktreeWait" => add("worktreeWait", arg.clone()),
                "sessionDeleted" => add("sessionDeleted", arg.clone()),
                "shownElsewhere" => add("shownElsewhere", arg.clone()),
                "resumeHandle" => add("resumeHandle", arg.clone()),
                "backendResolved" => add("backendResolved", arg.clone()),
                "signIn" => add("signIn", arg.clone()),
                "signInRelay" => add("signInRelay", arg.clone()),
                "awaitingConnection" => add("awaitingConnection", arg.clone()),
                "scheduledRetry" => add("scheduledRetry", arg.clone()),
                "cutOff" => add("cutOff", arg.clone()),
                "folderGone" => add("folderGone", Value::Null),
                "shared" => add("shared", Value::Null),
                "viewEnded" => add("viewEnded", Value::Null),
                "session" => add(
                    "session",
                    json!({
                        "sessionId": arg.get("sessionId").cloned().unwrap_or(Value::Null),
                        "sessionFile": arg.get("sessionFile").cloned().unwrap_or(Value::Null),
                        "sessionName": arg.get("sessionName").cloned().unwrap_or(Value::Null),
                    }),
                ),
                "sessionInfoUpdate" => {
                    let mut info = Map::new();
                    for key in ["title", "sessionId", "autoTitle", "titleSource"] {
                        if let Some(value) = arg.get(key) {
                            info.insert(key.into(), value.clone());
                        }
                    }
                    add("sessionInfoUpdate", Value::Object(info));
                }
                "extensionUi" => add(
                    "extensionUi",
                    json!({"request": arg, "kinds": kinds_of(&arg)}),
                ),
                "openAsks" => {
                    let kinds: Vec<Value> = arg
                        .as_array()
                        .map(|asks| asks.iter().map(kinds_of).collect())
                        .unwrap_or_default();
                    add("openAsks", json!({"requests": arg, "kinds": kinds}));
                }
                "promptResult" => {
                    if arg.get("agentInvoked") == Some(&Value::Bool(false))
                        && arg
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| !id.is_empty())
                    {
                        add("promptNoAgent", json!({"id": arg["id"]}));
                    }
                    if let Some(settled) = arg.get("sessionSettled").filter(|s| s.is_boolean()) {
                        add(
                            "settle",
                            json!({"settled": settled, "frame": "prompt_result"}),
                        );
                    }
                }
                "sessionSettled" => add(
                    "settle",
                    json!({"settled": true, "frame": "session_settled"}),
                ),
                "subagentFrame" => add("pageSubagent", arg.clone()),
                "beforeResponse" => add("pageFlush", Value::Null),
                _ => {}
            }
            if let Some(key) = forward.get(&name) {
                add("pageForward", json!({"key": key, "payload": arg}));
            }
            let name: &'static str = main_name(&name);
            (feeds, name, arg, None)
        }
        Out::Log { .. } | Out::DeferClose(_) | Out::Disposed => {
            (Vec::new(), "none", Value::Null, None)
        }
    }
}

/// The names main hears, as static strings (an unknown one goes as `event`, which main ignores).
fn main_name(name: &str) -> &'static str {
    const NAMES: [&str; 24] = [
        "hostRun",
        "sessionDeleted",
        "shownElsewhere",
        "resumeHandle",
        "backendResolved",
        "signIn",
        "signInRelay",
        "awaitingConnection",
        "scheduledRetry",
        "cutOff",
        "folderGone",
        "shared",
        "viewEnded",
        "session",
        "sessionInfoUpdate",
        "extensionUi",
        "openAsks",
        "promptResult",
        "sessionSettled",
        "subagentFrame",
        "hostReplyDelivered",
        "bridge",
        "worktreeWait",
        "agentReview",
    ];
    if let Some(known) = NAMES.iter().find(|known| **known == name) {
        return known;
    }
    if let Some(known) = TAB_EVENT_NAMES.iter().find(|known| **known == name) {
        return known;
    }
    "event"
}

/// `failureOf` of a status payload, with a held tab's `needs_account` (the pool's listener).
fn failure_of(payload: &Value) -> Value {
    if payload.get("needsAccount") == Some(&Value::Bool(true)) {
        return json!({"code": "needs_account"});
    }
    let status = payload["status"].as_str().unwrap_or_default();
    if !matches!(status, "error" | "exited" | "restarting") {
        return Value::Null;
    }
    let mut failure = Map::new();
    for key in ["message", "restart"] {
        if let Some(value) = payload.get(key) {
            failure.insert(key.into(), value.clone());
        }
    }
    Value::Object(failure)
}

/// What the pool reads of an ask (`kindsOf`, sidecar-pool.ts): whether it blocks the omp, a sign-in's own request,
/// a stock tool approval, and its headline.
pub fn kinds_of(request: &Value) -> Value {
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let sign_in = match method {
        "notify" => request
            .get("notifyType")
            .and_then(Value::as_str)
            .is_none_or(|kind| kind == "info"),
        "open_url" | "input" => true,
        _ => false,
    };
    json!({
        "blocking": BLOCKING_UI_METHODS.contains(&method),
        "signIn": sign_in,
        "approval": is_approval_select(request),
        "label": headline(request),
    })
}

/// `requestHeadline` (session-summary.ts): the ask's first question or the title, its first line, trimmed, 240 units.
fn headline(request: &Value) -> String {
    let text = match request.get("method").and_then(Value::as_str) {
        Some("ask") => {
            let first = request.get("questions").and_then(|q| q.get(0));
            let question = first.and_then(|q| q.get("question"));
            match question {
                Some(Value::String(q)) if !q.is_empty() => Some(Value::String(q.clone())),
                _ => first.and_then(|q| q.get("header")).cloned(),
            }
        }
        Some("select" | "confirm" | "input" | "editor") => request.get("title").cloned(),
        _ => None,
    };
    let Some(Value::String(text)) = text else {
        return String::new();
    };
    let line = text.split('\n').next().unwrap_or_default();
    let trimmed = line.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let units: Vec<u16> = trimmed.encode_utf16().take(240).collect();
    String::from_utf16_lossy(&units)
}

/// `isApprovalSelect` (tool-approval.ts): a stock tool approval's select, by its title and options in stock's order.
fn is_approval_select(request: &Value) -> bool {
    const ONCE: &str = "Approve";
    const ONCE_BESIDE_GRANTS: &str = "Approve Once";
    const SESSION_HEAD: &str = "Approve ";
    const SESSION_TAIL: &str = " for this session";
    const FOLDER_HEAD: &str = "Approve Directory: ";
    const ALWAYS: &str = "Always ";
    if request.get("method").and_then(Value::as_str) != Some("select") {
        return false;
    }
    let Some(title) = request.get("title").and_then(Value::as_str) else {
        return false;
    };
    if !title.starts_with("Allow tool: ") {
        return false;
    }
    let Some(options) = request.get("options").and_then(Value::as_array) else {
        return false;
    };
    if options.last().and_then(Value::as_str) != Some("Deny") {
        return false;
    }
    let mut rest: Vec<&Value> = options[..options.len() - 1].iter().collect();
    let session = rest
        .last()
        .and_then(|last| last.as_str())
        .is_some_and(|last| {
            last.encode_utf16().count() > SESSION_HEAD.len() + SESSION_TAIL.len()
                && last.starts_with(SESSION_HEAD)
                && last.ends_with(SESSION_TAIL)
        });
    if session {
        rest.pop();
    }
    let once = rest.pop();
    let once_label = if rest.is_empty() {
        ONCE
    } else {
        ONCE_BESIDE_GRANTS
    };
    if !rest.len().is_multiple_of(2) || once.and_then(Value::as_str) != Some(once_label) {
        return false;
    }
    let count = rest.len() / 2;
    let grant = |label: &str| {
        label == "Approve File"
            || label == ONCE
            || (label.starts_with(FOLDER_HEAD) && label.len() > FOLDER_HEAD.len())
    };
    (0..count).all(|index| {
        let Some(label) = rest[index].as_str() else {
            return false;
        };
        grant(label) && rest[index + count].as_str() == Some(&format!("{ALWAYS}{label}"))
    })
}

// ---- the hub's side: each tab's deliveries in order ----------------------------------------------------------------

#[derive(Default)]
struct Queue {
    items: VecDeque<Delivery>,
    running: bool,
    /// Main's copy of the tab's stream.
    main: Slimmer,
}

thread_local! {
    static QUEUES: RefCell<HashMap<u64, Queue>> = RefCell::default();
}

fn deliver(delivery: Delivery) {
    crate::hub::post(move || {
        let handle = delivery.handle;
        let start = QUEUES.with(|queues| {
            let mut queues = queues.borrow_mut();
            let queue = queues.entry(handle).or_default();
            queue.items.push_back(delivery);
            !std::mem::replace(&mut queue.running, true)
        });
        if start {
            crate::hub::spawn(drain(handle));
        }
    });
}

/// A disposed tab's queue goes once what it held was delivered.
fn hub_forget(handle: u64) {
    crate::hub::post(move || {
        QUEUES.with(|queues| {
            let mut queues = queues.borrow_mut();
            if queues
                .get(&handle)
                .is_some_and(|queue| !queue.running && queue.items.is_empty())
            {
                queues.remove(&handle);
            }
        });
    });
}

async fn drain(handle: u64) {
    loop {
        let next = QUEUES.with(|queues| {
            let mut queues = queues.borrow_mut();
            let queue = queues.get_mut(&handle)?;
            let next = queue.items.pop_front();
            if next.is_none() {
                queue.running = false;
                if !tabs().entries.contains_key(&handle) {
                    queues.remove(&handle);
                }
            }
            next
        });
        let Some(delivery) = next else {
            return;
        };
        for (event, payload, from_link) in &delivery.feeds {
            if delivery.out.is_none() && !tabs().entries.contains_key(&handle) {
                // The tab id may already name a replacement in the desktop.
                break;
            }
            crate::hooks::feed_remote(delivery.pool, &delivery.tab, event, payload, *from_link)
                .await;
        }
        tell_main(delivery);
    }
}

/// Main hears what the pool read, with the tab's state after it.
fn tell_main(delivery: Delivery) {
    let Some(out) = delivery.out else { return };
    if delivery.name == "none" {
        return;
    }
    let arg = match delivery.events {
        Some(events) => {
            let full = crate::hooks::main_reads_whole(delivery.pool, &delivery.tab);
            let copy = QUEUES.with(|queues| {
                let mut queues = queues.borrow_mut();
                let queue = queues.entry(delivery.handle).or_default();
                crate::remote::events::slim::main_copy(full, &mut queue.main, &events)
            });
            if copy.is_empty() {
                return;
            }
            Value::Array(copy)
        }
        None => delivery.arg,
    };
    let state = delivery.me.upgrade().map(|tab| snapshot(&tab));
    out.send(
        "remote.tab.out",
        &json!({"tab": delivery.handle, "name": delivery.name, "arg": arg, "state": state}),
    );
}

/// What main's client reads of a tab between messages.
fn snapshot(tab: &RemoteTab) -> Value {
    json!({
        "status": tab.status(),
        "payload": tab.status_payload(),
        "cwd": tab.cwd(),
        "processAlive": tab.process_alive(),
        "offline": tab.offline(),
        "shared": tab.shared(),
        "fromLink": tab.status_from_link(),
        "backend": tab.backend(),
        "resume": tab.resume_path(),
        "takesCommands": tab.takes_commands(),
    })
}

// ---- main's calls --------------------------------------------------------------------------------------------------

fn answered(result: Result<Value, LinkError>) -> Result<Reply, Fault> {
    Reply::json(&answer_json(&result))
}

pub fn entry_tab(handle: u64) -> Result<Arc<RemoteTab>, Fault> {
    tabs()
        .entries
        .get(&handle)
        .map(|entry| entry.tab.clone())
        .ok_or_else(|| Fault::new("no_tab", format!("No remote tab {handle}")))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BytesParams {
    transcripts: PathBuf,
    transcripts_limit: u64,
    blobs: PathBuf,
    blobs_limit: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SignInParams {
    #[serde(default)]
    port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenParams {
    client: u64,
    rtab: String,
    cwd: String,
    kind: String,
    fresh: bool,
    #[serde(default)]
    agent_opened: bool,
    #[serde(default)]
    backend: Option<Value>,
    #[serde(default)]
    resume_handle: Option<Value>,
    #[serde(default)]
    session_title: Option<Value>,
    #[serde(default)]
    worker_route: Option<Value>,
    /// The pool instance and its tab id this tab feeds.
    pool: u64,
    tab: String,
    #[serde(default)]
    forward: HashMap<String, String>,
    #[serde(default)]
    known_codes: Vec<String>,
    max_command_timeout_ms: u64,
    #[serde(default)]
    words: Words,
    #[serde(default)]
    bytes: Option<BytesParams>,
    #[serde(default)]
    sign_in: Option<SignInParams>,
}

async fn open(call: Call) -> Result<Reply, Fault> {
    let params: OpenParams = call.params()?;
    let client = super::client_of(params.client)
        .ok_or_else(|| Fault::new("remote_unknown_device", "The device is not paired"))?;
    let known = Arc::new(params.known_codes.iter().cloned().collect());
    let handle = attach(params, client, known, Owner::Mirror(call.events));
    Reply::json(&json!({"tab":handle}))
}

/// A paired host may return an error code this version cannot interpret. Read the
/// page's own allow-list, including only literal entries of IPC_ERROR_CODES.
pub fn known_codes() -> Vec<&'static str> {
    include_str!("../../../../../../../src/shared/ipc-error-codes.ts")
        .split_once("export const IPC_ERROR_CODES = [")
        .and_then(|(_, body)| body.split_once("] as const;"))
        .expect("IPC_ERROR_CODES array")
        .0
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix('"')?
                .split_once('"')
                .map(|(code, _)| code)
        })
        .collect()
}

/// The same event names are used in both directions of a native desktop link.
const FORWARDED: [(&str, &str); 9] = [
    ("liveFrame", "LIVE_FRAME"),
    ("btwFrame", "BTW_FRAME"),
    ("modelCatalogUpdate", "MODEL_CATALOG_UPDATE"),
    ("commandsUpdate", "COMMANDS_UPDATE"),
    ("configUpdate", "CONFIG_UPDATE"),
    ("promptResult", "PROMPT_RESULT"),
    ("commandOutput", "COMMAND_OUTPUT"),
    ("sessionInfoUpdate", "SESSION_INFO_UPDATE"),
    ("extensionError", "EXTENSION_ERROR"),
];

pub fn forwarded_event(key: &str) -> Option<&'static str> {
    FORWARDED
        .into_iter()
        .find_map(|(name, channel)| (channel == key).then_some(name))
}

impl super::Devices {
    pub fn local_device_id(&self) -> &str {
        &self.identity.device_id
    }

    /// The desktop has no mirror to open the tab. Resolve the pinned client in
    /// this profile, never another device book or a client named by the page.
    pub fn open_paired_tab(
        &self,
        pool: u64,
        spawn: &Value,
        labels: &Value,
        lang: &str,
    ) -> Result<u64, Fault> {
        let field = |name: &str| {
            spawn[name]
                .as_str()
                .ok_or_else(|| Fault::invalid_params(format!("Missing {name}")))
        };
        let device = field("device")?;
        let (client, known) = super::host_call::paired_in(self, device)?;
        let tab = field("tab")?.to_owned();
        let host = client.host_name();
        let label = |key: &str| {
            labels[key][lang]
                .as_str()
                .unwrap_or_default()
                .replace("{device}", &host)
        };
        let backend = spawn.get("backend").filter(|v| !v.is_null()).cloned();
        let resume_handle = spawn
            .get("resumeHandle")
            .filter(|v| !v.is_null() && backend.as_ref().is_some_and(|b| b["kind"] != "omp"))
            .cloned();
        let saved = &spawn["restoredAccount"];
        let params = OpenParams {
            client: client.id,
            rtab: tab.clone(),
            cwd: field("cwd")?.to_owned(),
            kind: field("kind")?.to_owned(),
            fresh: spawn["fresh"] == true,
            agent_opened: spawn["agentOpened"] == true && spawn["restorePending"] != true,
            backend,
            resume_handle,
            session_title: saved.get("sessionTitle").cloned(),
            worker_route: saved.get("workerRoute").cloned(),
            pool,
            tab,
            forward: FORWARDED
                .into_iter()
                .map(|(event, key)| (event.into(), key.into()))
                .collect(),
            known_codes: Vec::new(),
            // MAX_RPC_COMMAND_TIMEOUT_MS from src/shared/rpc-client.ts.
            max_command_timeout_ms: 21 * 60_000,
            words: Words {
                offline: label("remote.offline"),
                unanswered: label("remote.tabUnanswered"),
                sign_in_failure: Some(
                    json!({"title":label("remote.signInRelay.title"),"message":label("remote.signInRelay.failed")}),
                ),
            },
            bytes: Some(BytesParams {
                transcripts: self.user_data.join("remote-transcripts"),
                transcripts_limit: 128 * 1024 * 1024,
                blobs: self.user_data.join("remote-image-blobs"),
                blobs_limit: 256 * 1024 * 1024,
            }),
            sign_in: Some(SignInParams {
                port: std::env::var("MOMO_TEST_SIGN_IN_RELAY_PORT")
                    .ok()
                    .and_then(|s| s.parse().ok()),
            }),
        };
        Ok(attach(
            params,
            client,
            known,
            Owner::Desktop(self.id, self.events.clone()),
        ))
    }
}

enum Owner {
    Desktop(u64, Events),
    Mirror(Events),
}

fn attach(
    params: OpenParams,
    client: Arc<Client>,
    known_codes: Arc<HashSet<String>>,
    owner: Owner,
) -> u64 {
    // Both owners consume diagnostics. Only a mirror needs a copy of the tab stream.
    let (book, out, log) = match owner {
        Owner::Desktop(book, log) => (Some(book), None, log),
        Owner::Mirror(out) => (None, Some(out.clone()), out),
    };
    // Opened again under an id the host was still to be told to close: that tab is live.
    closes_of(client.id).cancel(&params.rtab);
    let handle = {
        let mut tabs = tabs();
        tabs.next += 1;
        tabs.next
    };
    let words = Arc::new(Mutex::new(params.words));
    let keep_on_host = Arc::new(AtomicBool::new(false));
    let device = client.device_id.clone();
    let session_title = params.session_title.as_ref().and_then(|title| {
        Some((
            title.get("text")?.as_str()?.to_owned(),
            title.get("source")?.as_str()?.to_owned(),
        ))
    });
    let offline = words.clone();
    let unanswered = words.clone();
    let failure = words.clone();
    let keep = keep_on_host.clone();
    let options = TabOptions {
        rtab: params.rtab.clone(),
        cwd: params.cwd,
        kind: params.kind,
        fresh: params.fresh,
        agent_opened: params.agent_opened,
        worker_route: params.worker_route,
        backend: params.backend,
        resume_handle: params.resume_handle,
        session_title,
        lists_ref: Some(Arc::new(move |reference: &str| {
            tabs()
                .listed
                .get(&device)
                .is_some_and(|listed| listed.contains(reference))
        })),
        offline_message: Arc::new(move || offline.relock().offline.clone()),
        unanswered_message: Arc::new(move || unanswered.relock().unanswered.clone()),
        keep_on_host: Arc::new(move || keep.load(Ordering::SeqCst)),
        max_command_timeout_ms: params.max_command_timeout_ms,
        known_codes,
        bytes: params.bytes.map(|bytes| TabBytes {
            transcripts: bytes.transcripts,
            transcripts_limit: bytes.transcripts_limit,
            blobs: bytes.blobs,
            blobs_limit: bytes.blobs_limit,
        }),
        sign_in: params.sign_in.map(|sign_in| SignInStandIn {
            port: sign_in.port,
            failure: Arc::new(move || {
                failure
                    .relock()
                    .sign_in_failure
                    .clone()
                    .unwrap_or_else(|| json!({"title": "", "message": ""}))
            }),
        }),
    };
    let sink = Arc::new(TabSink {
        handle,
        pool: params.pool,
        tab: params.tab,
        log,
        out,
        forward: params.forward,
        me: Mutex::new(Weak::new()),
    });
    let tab = RemoteTab::new(options, Arc::new(ClientLink(client.clone())), sink.clone());
    *sink.me.relock() = Arc::downgrade(&tab);
    tabs().entries.insert(
        handle,
        Entry {
            tab,
            client,
            book,
            rtab: params.rtab,
            keep_on_host,
            words,
        },
    );
    handle
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TabParams {
    tab: u64,
    #[serde(default)]
    words: Option<Words>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    session_path: Option<String>,
    #[serde(default)]
    shown: Option<bool>,
    #[serde(default)]
    frame: Option<Value>,
    #[serde(default)]
    command: Option<Value>,
    #[serde(default)]
    timeout_ms: Option<f64>,
    /// `Infinity` crosses as this: the caller's "no deadline".
    #[serde(default)]
    no_deadline: bool,
    #[serde(default)]
    keep_on_host: bool,
}

fn tab_params(call: &Call) -> Result<(TabParams, Arc<RemoteTab>), Fault> {
    let params: TabParams = call.params()?;
    let tab = entry_tab(params.tab)?;
    if let Some(words) = &params.words
        && let Some(entry) = tabs().entries.get(&params.tab)
    {
        *entry.words.relock() = words.clone();
    }
    Ok((params, tab))
}

async fn start(call: Call) -> Result<Reply, Fault> {
    let (_, tab) = tab_params(&call)?;
    tab.start();
    Reply::json(&Value::Null)
}

async fn restart(call: Call) -> Result<Reply, Fault> {
    let (params, tab) = tab_params(&call)?;
    tab.restart(params.cwd, params.session_path);
    Reply::json(&Value::Null)
}

async fn adopt_cwd(call: Call) -> Result<Reply, Fault> {
    let (params, tab) = tab_params(&call)?;
    let cwd = params
        .cwd
        .ok_or_else(|| Fault::new("invalid_params", "cwd"))?;
    Reply::json(&tab.adopt_cwd(&cwd))
}

async fn side(call: Call) -> Result<Reply, Fault> {
    let (params, tab) = tab_params(&call)?;
    let frame = params.frame.unwrap_or(Value::Null);
    match tab.send_side_channel(frame) {
        Ok(SideChannel::Dropped) => Reply::json(&json!({"result": "dropped"})),
        Ok(SideChannel::Queued) => Reply::json(&json!({"result": "queued"})),
        Ok(SideChannel::Sending(sending)) => answered(sending.await.map(|()| json!("sent"))),
        Err(error) => answered(Err(error)),
    }
}

async fn host_step(call: Call, step: &str) -> Result<Reply, Fault> {
    let (_, tab) = tab_params(&call)?;
    let done = match step {
        "cancelWait" => tab.cancel_host_wait().await,
        "continueCut" => tab.continue_host_cut().await,
        _ => tab.dismiss_host_cut().await,
    };
    answered(done.map(|()| Value::Null))
}

async fn command(call: Call) -> Result<Reply, Fault> {
    let (params, tab) = tab_params(&call)?;
    let command = params
        .command
        .ok_or_else(|| Fault::new("invalid_params", "command"))?;
    let wanted = if params.no_deadline {
        Some(f64::INFINITY)
    } else {
        params.timeout_ms
    };
    answered(tab.command(command, wanted).await)
}

fn on_tab(push: &PushCall, act: impl FnOnce(TabParams, Arc<RemoteTab>)) {
    let Ok(params) = serde_json::from_str::<TabParams>(push.params.get()) else {
        return;
    };
    if let Ok(tab) = entry_tab(params.tab) {
        act(params, tab);
    }
}

fn dispose(push: PushCall) {
    if let Ok(params) = serde_json::from_str::<TabParams>(push.params.get()) {
        dispose_handle(params.tab, params.keep_on_host);
    }
}

/// A desktop shutting down relinquishes its view and keeps work on the host.
pub fn dispose_handle(handle: u64, keep_on_host: bool) {
    let tab = {
        let tabs = tabs();
        let Some(entry) = tabs.entries.get(&handle) else {
            return;
        };
        entry.keep_on_host.store(keep_on_host, Ordering::SeqCst);
        entry.tab.clone()
    };
    tab.dispose();
}

#[derive(Deserialize)]
struct ListedParams {
    device: String,
    refs: Vec<String>,
}

fn listed(push: PushCall) {
    let Ok(params) = serde_json::from_str::<ListedParams>(push.params.get()) else {
        return;
    };
    set_listed(&params.device, params.refs);
}

/// Only files the host listed may be sent back as a catalog sessionRef.
pub fn set_listed(device: &str, refs: impl IntoIterator<Item = String>) {
    tabs()
        .listed
        .insert(device.to_owned(), refs.into_iter().collect());
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendParams {
    client: u64,
    call: u64,
    method: String,
    #[serde(default)]
    params: Value,
    /// Milliseconds, as main counts them (a fraction rounds up); none: the default deadline.
    #[serde(default)]
    timeout_ms: Option<f64>,
}

/// A request of main's own over a client's link (`remote.client.send`): the core numbers it with the tabs' requests
/// and tells the answer as `remote.client.answer {client, call, answer}`.
fn client_send(push: PushCall) {
    let Ok(params) = serde_json::from_str::<SendParams>(push.params.get()) else {
        return;
    };
    let timeout = params
        .timeout_ms
        .filter(|ms| ms.is_finite())
        .map(|ms| ms.max(0.0).ceil() as u64);
    match super::client_of(params.client) {
        Some(client) => client.request_for_main(params.call, &params.method, params.params, timeout),
        None => push.events.send(
            "remote.client.answer",
            &json!({"client": params.client, "call": params.call, "answer": answer_json(&Err(LinkError::new(
                "remote_offline",
                "The device is offline",
            )))}),
        ),
    }
}

pub fn register(registry: &mut Registry) {
    registry.add("remote.tab.open", |call| Box::pin(open(call)));
    registry.add("remote.tab.start", |call| Box::pin(start(call)));
    registry.add("remote.tab.restart", |call| Box::pin(restart(call)));
    registry.add("remote.tab.adoptCwd", |call| Box::pin(adopt_cwd(call)));
    registry.add("remote.tab.side", |call| Box::pin(side(call)));
    registry.add("remote.tab.cancelWait", |call| {
        Box::pin(host_step(call, "cancelWait"))
    });
    registry.add("remote.tab.continueCut", |call| {
        Box::pin(host_step(call, "continueCut"))
    });
    registry.add("remote.tab.dismissCut", |call| {
        Box::pin(host_step(call, "dismissCut"))
    });
    registry.add("remote.tab.command", |call| Box::pin(command(call)));
    registry.add_push("remote.client.send", client_send);
    registry.add_push("remote.tab.shown", |push| {
        on_tab(&push, |params, tab| {
            tab.set_shown(params.shown == Some(true));
        });
    });
    registry.add_push("remote.tab.syncImageGeneration", |push| {
        on_tab(&push, |_, tab| tab.sync_image_generation());
    });
    // Main decided the host's session of the tab is gone (a bot row its owner removed): as the host's own delete.
    registry.add_push("remote.tab.inject", |push| {
        #[derive(Deserialize)]
        struct Inject {
            tab: u64,
            name: String,
            #[serde(default)]
            arg: Value,
        }
        let Ok(params) = serde_json::from_str::<Inject>(push.params.get()) else {
            return;
        };
        if params.name != "sessionDeleted" {
            return;
        }
        if let Ok(tab) = entry_tab(params.tab) {
            tab.handle_event(&params.name, Some(&params.arg));
        }
    });
    registry.add_push("remote.tab.dispose", dispose);
    registry.add_push("remote.tab.listed", listed);
}

#[test]
fn hosted_control_calls_reach_the_owning_pool() {
    let open = json!({"rtab":"r2"});
    assert_eq!(
        announce_host_tools("tab.open", open.clone()),
        json!({"rtab":"r2","hostToolCalls":true})
    );
    assert_eq!(announce_host_tools("host.item.open", open.clone()), open);
    let arg = json!({"id":"call","toolName":"momo_sessions","arguments":{}});
    let (feeds, ..) = feeds_of(
        Out::Event {
            name: "hostToolCall".into(),
            arg: arg.clone(),
        },
        &HashMap::new(),
    );
    assert_eq!(feeds, vec![("hostToolCall", arg, false)]);
}

#[cfg(test)]
#[path = "tabs_tests.rs"]
mod tests;
