//! A known host's link, kept up (was `RemoteClient`'s reconnect loop in `src/main/remote/client.ts`): rounds of the
//! host's addresses with a 1 s → 30 s backoff between them, a host that refuses every dial (its app restarting) tried
//! every second for a minute, `wake` (check a live link, retry a dead one now) and the `peer` wake that ends a dial
//! stuck on a restarting host. The transitions it logs go to main as `remote.client.log`.
//!
//! **Requests are the core's** (docs/rust-node-removal.md "Design: the remote link moves into the core", R-D): the
//! client numbers every request on its link (`request`), keeps each deadline on the core's clock, matches each `res`
//! on the link's own task ([`Client::route`]) and rejects what is pending `remote_offline` the moment the link ends.
//! Main's callers send by `remote.client.send` and hear `remote.client.answer` on the writer the link's events take:
//! a reply's answer is told in the drain, before the frames behind it (as main's `#onMessage` resolved it within one
//! chunk, `formal/session-listing` A1/F7), and a link's end after its `offline`. Each `tab.event` goes to the
//! device's tab in the core (`tabs.rs`), the host's names (`host.name`, `device.rename`) to the devices instance
//! (`naming.rs`), the tabs its sessions opened on paired devices and its Mobile web address to the client's own view
//! of it (`host_view.rs`, read again as the link comes up and told with its state), the host's notices (model waits,
//! session links, models, projects, deleted sessions, bots, item-feed changes, item checks, room
//! posts, session-list changes, omp updater state, schedules) and its session
//! summaries are checked here and told as `remote.client.notice` (`notices.rs`; the summaries read whole as the link
//! comes up and after a missed change); other host events end here.
//! Preview relay and port tunnel frames stop here as well (`preview.rs`). Only frames other than `res` and `evt` go to main as `remote.message`.

use momo_base::relock::Relock;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use futures_util::{
    FutureExt,
    future::{BoxFuture, WeakShared},
};

use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use super::super::codec::MAX_FRAME_BYTES;
use super::super::dial;
use super::super::handshake::{self, Expected, Failure};
use super::super::identity::Identity;
use super::super::link::{self as wire, Command, Conn, LinkOptions, Liveness, Reason};
use super::super::store::Store;
use super::Devices;
use super::home_binding::{self, Exchange};
use super::host_view::{HostView, Part};
use super::naming::{DEVICE_RENAME_EVENT, HOST_NAME_EVENT};
use super::notices::{
    self, Change, SESSIONS_DELETED_MAX_PATHS, SESSIONS_DELETED_METHOD, SUMMARIES_EVENT,
    SUMMARIES_METHOD, Summaries,
};
use super::schedules::Method as ScheduleMethod;
use super::section_order::CHANGED as ORDER_CHANGED;
use super::tab::LinkError;
use crate::clock;
use crate::server::{Events, Scope};

pub const RECONNECT_MIN_MS: u64 = 1_000;
pub const RECONNECT_MAX_MS: u64 = 30_000;
/// A refused dial (nothing listens: the host's app is restarting) is retried every `RECONNECT_MIN_MS` this long after
/// the link was lost, then backs off like any other failure.
pub const REFUSED_RETRY_WINDOW_MS: u64 = 60_000;
/// An address step older than this when the host's computer connects here is stuck, not slow.
const STALE_STEP_MS: u64 = 1_000;
/// How long a wake's check waits for any frame before the link is dropped (`WAKE_CHECK_MS`, wire.ts).
pub const WAKE_CHECK_MS: u64 = 3_000;
const LOGGED_BACKOFF_ATTEMPTS: u32 = 6;
/// After the host's gate refused this device (`not_allowed`, `blocked`), it is asked again by a probe this long
/// after, doubling to [`GATE_PROBE_MAX_MS`]: a host that keeps refusing costs one probe per 15 min.
pub const GATE_PROBE_MIN_MS: u64 = 60_000;
pub const GATE_PROBE_MAX_MS: u64 = 15 * 60_000;
/// A request's own deadline when its caller names none (`DEFAULT_REQUEST_TIMEOUT_MS`, client.ts).
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Connecting,
    Online,
    Offline,
}

impl LinkState {
    fn as_str(self) -> &'static str {
        match self {
            LinkState::Connecting => "connecting",
            LinkState::Online => "online",
            LinkState::Offline => "offline",
        }
    }
}

/// Where a client finds its host's addresses on each attempt.
pub trait Addresses: Send + Sync {
    fn resolve(
        &self,
        host: Map<String, Value>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Vec<String>> + Send>>;
}

/// The record's stored addresses (a client outside a devices instance: the transport tests).
pub struct Stored;

impl Addresses for Stored {
    fn resolve(
        &self,
        host: Map<String, Value>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Vec<String>> + Send>> {
        let addresses = strings(host.get("addresses"));
        Box::pin(async move { addresses })
    }
}

pub fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn text(record: &Map<String, Value>, key: &str) -> String {
    record
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// One stretch without a link: from the drop (or the first attempt of a launch) until it is online again.
struct Outage {
    since: u64,
    attempts: u32,
    down_logged: bool,
    /// Whether the last failed attempt of this stretch was refused on every address; None before one failed.
    refused: Option<bool>,
}

struct Inner {
    host: Map<String, Value>,
    name: String,
    state: LinkState,
    hello: Option<Value>,
    error: Option<String>,
    link: Option<u64>,
    running: bool,
    attempting: bool,
    cancel: Option<Scope>,
    rerun: Option<String>,
    step: u64,
    step_at: u64,
    stale: Option<clock::Timer>,
    retry: Option<clock::Timer>,
    backoff: u64,
    /// The next gate probe's wait after a refusal by the host's gate.
    gate_probe: u64,
    online_at: Option<u64>,
    outage: Option<Outage>,
    /// What the host told of itself on the link that is up (`host_view.rs`); emptied as it goes down.
    view: HostView,
    /// The version of the host's summaries main holds (`notices.rs`); emptied as the link goes down.
    summaries: Summaries,
}

type Answer = Result<Value, LinkError>;
type SharedFeed = (u64, WeakShared<BoxFuture<'static, Answer>>);

/// A validated item invalidation, before either the mirror or any window is woken.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FeedNotice {
    pub client: u64,
    pub link: u64,
    pub generation: u64,
}

impl FeedNotice {
    pub fn token(self) -> String {
        format!("{}.{}.{}", self.client, self.link, self.generation)
    }
}

/// The router authorizes a paired page independently, and filters that page's reply.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum FeedAccess {
    Owner,
    Web(String),
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct FeedKey {
    profile: PathBuf,
    access: FeedAccess,
    notice: FeedNotice,
    since: String,
    timeout: u64,
}

/// Sending is eager. The returned future owns cleanup even if dropped before its first poll.
/// For a shared feed only the last caller's cancellation stops the wire read.
struct PendingRequest {
    client: Arc<Client>,
    feed: Option<FeedKey>,
    id: u64,
    link_id: u64,
    link: wire::Link,
}

impl PendingRequest {
    async fn wait(
        self,
        answered: oneshot::Receiver<Answer>,
        method: String,
        timeout: u64,
    ) -> Answer {
        tokio::select! {
            answer = answered => answer.unwrap_or_else(|_| Err(LinkError::new("remote_offline", "The link closed"))),
            () = clock::sleep(Duration::from_millis(timeout)) => {
                Err(LinkError::new("timeout", &format!("{method} timed out after {timeout} ms")))
            }
        }
    }
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        let mut requests = self.client.requests();
        if let Some(key) = &self.feed
            && requests
                .feeds
                .get(key)
                .is_some_and(|(id, _)| *id == self.id)
        {
            requests.feeds.remove(key);
        }
        requests.expire(self.id, self.link_id, &self.link);
    }
}

/// Who waits for a request's answer: a caller in the core, or main's call `call` (`remote.client.send`), told by a
/// `remote.client.answer` event; `done` ends its deadline.
enum Waiter {
    Core(oneshot::Sender<Answer>),
    Main {
        call: u64,
        done: oneshot::Sender<()>,
    },
}

/// The requests under way on the client's link (was `RemoteClient`'s `#pending`).
#[derive(Default)]
struct Requests {
    /// The link they ride: its number and handle.
    link: Option<(u64, wire::Link)>,
    next: u64,
    pending: HashMap<u64, (Option<ScheduleMethod>, Waiter)>,
    item_generation: u64,
    feeds: HashMap<FeedKey, SharedFeed>,
    /// Only this link rejected the lightweight worker meter.
    home_only: Option<u64>,
}

impl Requests {
    fn expire(&mut self, id: u64, link_id: u64, link: &wire::Link) -> Option<Waiter> {
        let (_, waiter) = self.pending.remove(&id)?;
        if self
            .link
            .as_ref()
            .is_some_and(|(current, _)| *current == link_id)
        {
            link.command(Command::Send(
                format!("{{\"t\":\"cancel\",\"id\":{id}}}").into_bytes(),
            ));
        }
        Some(waiter)
    }
}

pub struct Client {
    pub id: u64,
    pub device_id: String,
    /// Each request's `epoch`: the host tells this client's requests from an earlier run's.
    epoch: String,
    requests: Mutex<Requests>,
    /// The link's transitions for this client's tabs, in the order they were made (`tabs::client_state`).
    states: Mutex<Option<tokio::sync::mpsc::UnboundedSender<LinkState>>>,
    events: Events,
    identity: Arc<Identity>,
    app_version: String,
    capabilities: Map<String, Value>,
    liveness: Liveness,
    /// The pinned record's file (`remote-hosts.json`): read on every attempt, told the working address and name.
    store: Option<Arc<Mutex<Store>>>,
    addresses: Box<dyn Addresses>,
    /// The devices instance that holds this client: the sidebar order is exchanged with the host as the link comes up
    /// and when the host says it changed (`section_order.rs`), and the host's names on the link are its (`naming.rs`).
    devices: Option<Weak<Devices>>,
    inner: Mutex<Inner>,
    me: Weak<Client>,
}

pub struct ClientOptions {
    pub events: Events,
    pub identity: Arc<Identity>,
    pub host: Map<String, Value>,
    pub name: String,
    pub app_version: String,
    pub capabilities: Map<String, Value>,
    pub liveness: Liveness,
    pub store: Option<Arc<Mutex<Store>>>,
    pub addresses: Box<dyn Addresses>,
    pub devices: Option<Weak<Devices>>,
}

/// The host's last accepted summary on its current connection. Never wait
/// for the network while painting the live session list.
pub fn session_summaries(device: &str) -> Value {
    let Ok((client, _)) = super::host_call::paired(device) else {
        return Value::Null;
    };
    let inner = client.inner();
    if inner.state == LinkState::Online {
        inner.summaries.snapshot()
    } else {
        Value::Null
    }
}

impl Client {
    pub fn new(options: ClientOptions) -> Arc<Client> {
        let id = super::super::next_id();
        let device_id = text(&options.host, "deviceId");
        Arc::new_cyclic(|me| Client {
            id,
            device_id,
            epoch: epoch(),
            requests: Mutex::new(Requests::default()),
            states: Mutex::new(None),
            events: options.events,
            identity: options.identity,
            app_version: options.app_version,
            capabilities: options.capabilities,
            liveness: options.liveness,
            store: options.store,
            addresses: options.addresses,
            devices: options.devices,
            inner: Mutex::new(Inner {
                host: options.host,
                name: options.name,
                state: LinkState::Offline,
                hello: None,
                error: None,
                link: None,
                running: false,
                attempting: false,
                cancel: None,
                rerun: None,
                step: 0,
                step_at: 0,
                stale: None,
                retry: None,
                backoff: RECONNECT_MIN_MS,
                gate_probe: GATE_PROBE_MIN_MS,
                online_at: None,
                outage: None,
                view: HostView::default(),
                summaries: Summaries::default(),
            }),
            me: me.clone(),
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.relock()
    }

    fn this(&self) -> Arc<Client> {
        self.me.upgrade().expect("a client is held while it runs")
    }

    fn devices(&self) -> Option<Arc<Devices>> {
        self.devices.as_ref().and_then(Weak::upgrade)
    }

    /// The sidebar order is exchanged with the host (a devices instance's client).
    fn exchange_order(&self) {
        if let Some(devices) = self.devices() {
            tokio::spawn(devices.exchange_order(self.device_id.clone()));
        }
    }

    fn log(&self, event: &str, details: Value) {
        self.events.send(
            "remote.client.log",
            &json!({"client": self.id, "event": event, "details": details}),
        );
    }

    /// The host's public Settings row. The last hello still supplies platform and home offline.
    fn host_view(&self, inner: &Inner) -> Value {
        let mut view = json!({
            "deviceId": self.device_id, "name": text(&inner.host, "name"), "state": inner.state.as_str(),
        });
        if let Some(hello) = &inner.hello {
            for field in ["platform", "home"] {
                if let Some(value) = hello.get(field) {
                    view[field] = value.clone();
                }
            }
        }
        if inner.state == LinkState::Online {
            if let Some(version) = inner
                .hello
                .as_ref()
                .and_then(|hello| hello.get("appVersion"))
            {
                view["appVersion"] = version.clone();
            }
            if let Some(url) = &inner.view.web_url {
                view["webUrl"] = Value::from(url.as_str());
            }
            if let Some(tabs) = &inner.view.remote_opened {
                view["remoteOpened"] = json!(tabs);
            }
        }
        view
    }

    pub(super) fn settings_view(&self) -> Value {
        self.host_view(&self.inner())
    }

    /// What main mirrors: the state, why the last attempt failed, the last hello, the record, the link it holds, and
    /// its public Settings view (including what the currently connected host told about itself).
    fn tell(&self, inner: &Inner) {
        let online = inner.state == LinkState::Online;
        self.events.send(
            "remote.client.state",
            &json!({
                "client": self.id,
                "state": inner.state.as_str(),
                "error": inner.error,
                "hello": inner.hello,
                "host": inner.host,
                "link": if online { inner.link.map(Value::from) } else { None },
                "view": self.host_view(inner),
            }),
        );
    }

    fn set_state(&self, inner: &mut Inner, state: LinkState) {
        if inner.state == state {
            return;
        }
        inner.state = state;
        if state != LinkState::Online {
            inner.view = HostView::default();
            inner.summaries = Summaries::default();
        }
        self.tell(inner);
        self.tell_tabs(state);
    }

    /// The client's tabs hear each transition after this one's lock is let go, in the order they were made.
    fn tell_tabs(&self, state: LinkState) {
        let mut states = self.states.relock();
        if states
            .as_ref()
            .is_none_or(tokio::sync::mpsc::UnboundedSender::is_closed)
        {
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                return;
            };
            let (sender, mut told) = tokio::sync::mpsc::unbounded_channel();
            let id = self.id;
            runtime.spawn(async move {
                while let Some(state) = told.recv().await {
                    super::tabs::client_state(id, state);
                }
            });
            *states = Some(sender);
        }
        if let Some(states) = states.as_ref() {
            let _ = states.send(state);
        }
    }

    pub fn state(&self) -> LinkState {
        self.inner().state
    }

    /// The host's name as its record says.
    pub fn host_name(&self) -> String {
        text(&self.inner().host, "name")
    }

    /// The device name the next hello carries.
    pub fn set_name(&self, name: &str) {
        self.inner().name = name.to_owned();
    }

    /// The host announced a new name (`host.name`): show and remember it.
    pub fn host_renamed(&self, name: &str) {
        let mut inner = self.inner();
        inner.host.insert("name".into(), name.into());
        if let Some(Value::Object(hello)) = inner.hello.as_mut() {
            hello.insert("name".into(), name.into());
        }
        self.remember(None, Some(name));
        self.tell(&inner);
    }

    /// Writes the working address (first) and the host's name into its record, as the store's own rules say.
    fn remember(&self, address: Option<&str>, name: Option<&str>) {
        let Some(store) = &self.store else {
            return;
        };
        let mut store = store.relock();
        if let Some(address) = address {
            let _ = store.remember_address(&self.device_id, address);
        }
        if let Some(name) = name
            && store
                .get(&self.device_id)
                .is_some_and(|record| record.get("name").and_then(Value::as_str) != Some(name))
        {
            let _ = store.update(
                &self.device_id,
                vec![("name".into(), Some(Value::from(name)))],
            );
        }
    }

    /// First contact just confirmed the host's key and address. Keep this client and its
    /// tabs, but replace its transport so the host serves their requests on the latest connection.
    pub(super) fn paired(&self, host: Map<String, Value>) {
        let mut inner = self.inner();
        inner.host = host;
        if let Some(cancel) = inner.cancel.clone() {
            inner.rerun = Some("connect".into());
            cancel.cancel();
            return;
        }
        let link = inner.link;
        drop(inner);
        if let Some(id) = link {
            if let Some(link) = super::super::state().links.get(&id) {
                link.command(Command::Close);
            }
            self.dropped(id, Reason::Local);
        }
        self.connect();
    }

    /// Start (or keep) the link; while waiting out a backoff, retry now.
    pub fn connect(&self) {
        let mut inner = self.inner();
        inner.running = true;
        if inner.link.is_some() || inner.attempting {
            return;
        }
        let trigger = if inner.retry.is_some() {
            "connect"
        } else {
            "start"
        };
        clear(&mut inner.retry);
        self.spawn_attempt(&mut inner, trigger, 0);
    }

    /// The network or the computer may have changed under the link: check a live one, retry a dead one now.
    pub fn wake(&self, trigger: &str) {
        let mut inner = self.inner();
        if !inner.running {
            return;
        }
        if inner.attempting {
            if trigger == "peer" {
                let step = inner.step;
                self.cancel_stale(&mut inner, step);
            }
            return;
        }
        let Some(link) = inner.link else {
            self.retry_now(&mut inner, trigger);
            return;
        };
        drop(inner);
        let (reply, alive) = oneshot::channel();
        let Some(handle) = super::super::state().links.get(&link).cloned() else {
            return;
        };
        handle.command(Command::Check {
            window: Duration::from_millis(WAKE_CHECK_MS),
            reply: Some(reply),
        });
        let client = self.this();
        let trigger = trigger.to_owned();
        tokio::spawn(async move {
            // The link's end (told to `dropped` first) drops the reply: not alive.
            if !alive.await.unwrap_or(false) {
                let mut inner = client.inner();
                client.retry_now(&mut inner, &trigger);
            }
        });
    }

    /// Stop reconnecting and drop the link once what main already sent has gone out: the quit's `tab.close` is
    /// queued a moment before this, and a destroyed link would drop it with the host's tab still running.
    pub fn close(&self) {
        let mut inner = self.inner();
        clear(&mut inner.stale);
        inner.running = false;
        clear(&mut inner.retry);
        if let Some(link) = inner.link
            && let Some(handle) = super::super::state().links.get(&link)
        {
            handle.command(Command::Close);
        }
        let name = text(&inner.host, "name");
        let offline = LinkError::new("remote_offline", &format!("{name} went offline"));
        let main = self.drop_requests(None, &offline);
        self.set_state(&mut inner, LinkState::Offline);
        drop(inner);
        self.answer_main(main, &offline);
    }

    /// Begins an attempt now (counted, logged, `connecting` told) and runs its dials in a task.
    fn spawn_attempt(&self, inner: &mut Inner, trigger: &str, delay: u64) {
        inner.attempting = true;
        let outage = inner.outage.get_or_insert(Outage {
            since: clock::now_ms(),
            attempts: 0,
            down_logged: false,
            refused: None,
        });
        outage.attempts += 1;
        if trigger != "backoff" || outage.attempts <= LOGGED_BACKOFF_ATTEMPTS {
            let mut details = json!({
                "deviceId": self.device_id,
                "n": outage.attempts,
                "delayMs": delay,
                "trigger": trigger,
            });
            if let Some(refused) = outage.refused {
                details["refused"] = refused.into();
            }
            self.log("attempt", details);
        }
        // The address lookup is a step of its own: a `peer` wake while it runs measures against it, never against
        // the last dial of an earlier attempt, whose age would end this attempt before it dialed (run 43496522688).
        inner.step += 1;
        inner.step_at = clock::now_ms();
        self.set_state(inner, LinkState::Connecting);
        let cancel = Scope::detached();
        inner.cancel = Some(cancel.clone());
        let host = self.pinned(inner);
        let client = self.this();
        tokio::spawn(async move { client.attempt(cancel, host).await });
    }

    async fn attempt(self: Arc<Client>, cancel: Scope, host: Map<String, Value>) {
        let addresses = self.addresses.resolve(host).await;
        let mut failure = Failure::unreachable("no address to dial");
        // Every address refused: the computer is there and the app is not (a timeout anywhere says otherwise).
        let mut refused = !addresses.is_empty();
        let mut remaining = addresses;
        while !remaining.is_empty() {
            let (expected, name) = {
                let mut inner = self.inner();
                if !inner.running || cancel.cancelled() {
                    break;
                }
                inner.step += 1;
                inner.step_at = clock::now_ms();
                (
                    Expected {
                        device_id: self.device_id.clone(),
                        static_pub: text(&inner.host, "staticPub"),
                    },
                    inner.name.clone(),
                )
            };
            let (address, stream) = match dial::first_to_connect(
                &remaining,
                dial::CONNECT_TIMEOUT,
                Some(&cancel),
            )
            .await
            {
                Ok(connected) => connected,
                Err(dial) => {
                    refused &= dial.refused;
                    failure = dial.failure;
                    break;
                }
            };
            remaining.retain(|other| *other != address);
            // Something listens there: the attempt was not refused everywhere.
            refused = false;
            let mut conn = Conn::new(stream);
            let answer = tokio::select! {
                answer = handshake::client(
                    &mut conn,
                    &self.identity,
                    &address,
                    Some(&expected),
                    &name,
                    &self.app_version,
                    &self.capabilities,
                ) => answer,
                () = cancel.on_cancel() => Err(Failure::unreachable("connection closed")),
            };
            match answer {
                Ok(host) => {
                    if !self.inner().running {
                        break;
                    }
                    self.online(conn, host.hello, &address);
                    return;
                }
                Err(answer) => {
                    // The host itself answered: other addresses reach the same verdict.
                    let unreachable = answer.code == "unreachable";
                    failure = answer;
                    if !unreachable {
                        break;
                    }
                }
            }
        }
        let mut inner = self.inner();
        inner.attempting = false;
        inner.cancel = None;
        if !inner.running {
            return;
        }
        if let Some(rerun) = inner.rerun.take() {
            self.retry_now(&mut inner, &rerun);
            return;
        }
        inner.error = Some(failure.code.clone());
        let name = text(&inner.host, "name");
        let (since, log_down) = {
            let outage = inner.outage.as_mut().expect("an attempt runs in an outage");
            outage.refused = Some(refused);
            let log_down = !outage.down_logged;
            outage.down_logged = true;
            (outage.since, log_down)
        };
        if log_down {
            self.log(
                "down",
                json!({"deviceId": self.device_id, "name": name, "reason": failure.code, "wasOnlineMs": 0}),
            );
        }
        // The host's gate refused this device by a person's choice (Orca P100): no timer of link attempts, which would
        // only be refused again. A probe on a slow backoff asks the gate instead, and the person's change there (B
        // allows A) connects once a probe is let in; `connect` and the wake signals still try at once. A fix of
        // dea3edb5f, which waited for a wake alone, so allowing A on B never reached A (remote-devices.e2e.ts:303).
        if matches!(failure.code.as_str(), "not_allowed" | "blocked") {
            self.schedule_gate_probe(&mut inner);
            self.set_state(&mut inner, LinkState::Offline);
            return;
        }
        let within = clock::now_ms().saturating_sub(since) < REFUSED_RETRY_WINDOW_MS;
        // Armed before `offline` is told: main may advance the test clock the moment it hears it.
        self.schedule_retry(&mut inner, refused && within);
        self.set_state(&mut inner, LinkState::Offline);
    }

    /// The pinned record as the file says it now (the stored one when the file has none).
    fn pinned(&self, inner: &Inner) -> Map<String, Value> {
        self.store
            .as_ref()
            .and_then(|store| store.relock().get(&self.device_id))
            .unwrap_or_else(|| inner.host.clone())
    }

    fn online(&self, conn: Conn, hello: Value, address: &str) {
        let id = self.attach(conn, hello, address);
        self.exchange_order();
        self.read_view(id);
        self.read_summaries(id);
        self.read_deleted(id);
    }

    /// An authenticated socket, including the initial native home binding exchange.
    pub(super) fn attach(&self, conn: Conn, hello: Value, address: &str) -> u64 {
        let (link, start) =
            conn.prepare_link(self.events.clone(), self.liveness, LinkOptions::default());
        self.attach_with(hello, address, link, start)
    }

    fn attach_with(
        &self,
        hello: Value,
        address: &str,
        link: wire::Link,
        start: impl FnOnce(u64),
    ) -> u64 {
        let id = super::super::next_id();
        let weak = self.me.clone();
        // Registered before the link runs, so even an at-once end reaches `dropped`.
        super::super::on_link_end(id, move |reason| {
            if let Some(client) = weak.upgrade() {
                client.dropped(id, reason);
            }
        });
        super::super::state().links.insert(id, link.clone());
        let now = clock::now_ms();
        let mut inner = self.inner();
        inner.attempting = false;
        inner.cancel = None;
        inner.rerun = None;
        if let Some(outage) = inner.outage.take() {
            // The host's build beside it: a link that misbehaves after one side updated is read from either log.
            self.log(
                "up",
                json!({
                    "deviceId": self.device_id,
                    "outageMs": now.saturating_sub(outage.since),
                    "attempts": outage.attempts,
                    "appVersion": hello.get("appVersion").cloned().unwrap_or(Value::Null),
                }),
            );
        }
        inner.online_at = Some(now);
        inner.link = Some(id);
        inner.error = None;
        inner.backoff = RECONNECT_MIN_MS;
        inner.gate_probe = GATE_PROBE_MIN_MS;
        let mut addresses = strings(inner.host.get("addresses"));
        addresses.retain(|other| other != address);
        addresses.insert(0, address.to_owned());
        inner.host.insert("addresses".into(), json!(addresses));
        let name = hello.get("name").and_then(Value::as_str).map(str::to_owned);
        if let Some(name) = &name {
            inner.host.insert("name".into(), name.clone().into());
        }
        inner.hello = Some(hello);
        self.remember(Some(address), name.as_deref());
        {
            let mut requests = self.requests();
            requests.link = Some((id, link.clone()));
        }
        self.set_state(&mut inner, LinkState::Online);
        drop(inner);
        // After main heard `online` with this link (the events keep their order), so main holds it before it hears a
        // frame of it.
        let weak = self.me.clone();
        link.command(Command::Route(Arc::new(move |kind, json| {
            weak.upgrade()
                .is_some_and(|client| client.route(id, kind, json))
        })));
        // EOF can run dropped immediately. Publish the link and its online state first
        // so the callback recognizes this generation and arms its retry.
        start(id);
        if let Some(devices) = self.devices() {
            devices.exchange(Exchange::Home, &self.device_id, id);
            devices.exchange(Exchange::Roles, &self.device_id, id);
        }
        id
    }

    /// The sessions the host deleted while this computer was off the link (was `deletedOnHost` and its caller in
    /// index.ts): as link `link` comes up the desktop pool names the paths its tabs on the host hold,
    /// the host answers which of them it deleted (`sessions.deleted`, `SESSIONS_DELETED_MAX_PATHS` a read) and main is
    /// told them as a `host.sessionsDeleted` push. An older host does not know the method; an answer that does not read
    /// tells nothing; a link that dropped meanwhile is asked again by the next one.
    fn read_deleted(&self, link: u64) {
        let Some(devices) = self.devices() else {
            return;
        };
        let native = devices.native_access;
        let client = self.this();
        tokio::spawn(async move {
            let held = if native {
                crate::hooks::device_session_files(client.device_id.clone()).await
            } else {
                // The injected devices rig has a different pool for each computer in the same core.
                super::super::ask(&client.events, "held", json!({"client": client.id})).await
            };
            let paths: Vec<&str> = held
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|path| !path.is_empty())
                .collect();
            let mut deleted = Vec::new();
            for part in paths.chunks(SESSIONS_DELETED_MAX_PATHS) {
                let read = client.request_on(
                    Some(link),
                    SESSIONS_DELETED_METHOD,
                    json!({"paths": part}),
                    None,
                );
                match read.await {
                    Ok(answer) => match notices::deleted_answer(&answer) {
                        Some(paths) => deleted.extend(paths),
                        None => return,
                    },
                    Err(error) => {
                        if !matches!(error.code.as_str(), "unsupported" | "remote_offline") {
                            client.log(
                                "deleted-read-failed",
                                json!({"deviceId": client.device_id, "code": error.code}),
                            );
                        }
                        return;
                    }
                }
            }
            let inner = client.inner();
            if !deleted.is_empty() && inner.link == Some(link) && inner.state == LinkState::Online {
                client.tell_notice("sessionsDeleted", json!({"paths": deleted}));
            }
        });
    }

    /// The host's summaries, whole (was `#readSummaries`): as link `link` comes up and after a change made on a version
    /// main does not hold. An older host does not know the method, and its section shows no live state.
    fn read_summaries(&self, link: u64) {
        let client = self.this();
        let read = client.request(SUMMARIES_METHOD, json!({}), None);
        tokio::spawn(async move {
            if let Ok(data) = read.await {
                client.summarized(link, &data, false);
            }
        });
    }

    /// The host told link `link` its summaries (a push, or a whole read's answer): main hears what applies on its copy.
    fn summarized(&self, link: u64, data: &Value, push: bool) {
        let mut inner = self.inner();
        if inner.link != Some(link) || inner.state != LinkState::Online {
            return;
        }
        let change = if push {
            inner.summaries.delta(data)
        } else {
            inner.summaries.whole(data)
        };
        match change {
            Change::Tell(change) => self.tell_notice("summaries", change),
            Change::ReadWhole => {
                drop(inner);
                self.read_summaries(link);
            }
            Change::Nothing => {}
        }
    }

    /// One of the host's notices as main passes it on (`notices.rs`), on the writer the link's events take.
    fn tell_notice(&self, kind: &str, data: Value) {
        self.events.send(
            "remote.client.notice",
            &json!({"client": self.id, "kind": kind, "data": data}),
        );
    }

    /// The host's view of itself as link `link` comes up (was `#readRemoteOpened`, `#readWebLink`); an older host does
    /// not know the methods, and a link that dropped meanwhile is told again by the next one.
    fn read_view(&self, link: u64) {
        let client = self.this();
        for part in [Part::RemoteOpened, Part::WebLink] {
            let read = client.request(part.method(), json!({}), None);
            let client = client.clone();
            tokio::spawn(async move {
                if let Ok(data) = read.await {
                    client.viewed(link, part, &data);
                }
            });
        }
    }

    /// The host told link `link` of itself (an event, or a read's answer): kept and told while that link is up.
    fn viewed(&self, link: u64, part: Part, data: &Value) {
        let mut inner = self.inner();
        if inner.link != Some(link) || inner.state != LinkState::Online {
            return;
        }
        if inner.view.take(part, data, &self.identity.device_id) {
            self.tell(&inner);
        }
    }

    fn dropped(&self, link: u64, reason: Reason) {
        let mut inner = self.inner();
        if inner.link != Some(link) {
            return;
        }
        inner.link = None;
        let name = text(&inner.host, "name");
        let offline = LinkError::new("remote_offline", &format!("{name} went offline"));
        let main = self.drop_requests(Some(link), &offline);
        let now = clock::now_ms();
        self.log(
            "down",
            json!({
                "deviceId": self.device_id,
                "name": text(&inner.host, "name"),
                "reason": reason.as_str(),
                "wasOnlineMs": now.saturating_sub(inner.online_at.unwrap_or(now)),
            }),
        );
        inner.outage = Some(Outage {
            since: now,
            attempts: 0,
            down_logged: true,
            refused: None,
        });
        self.schedule_retry(&mut inner, false);
        self.set_state(&mut inner, LinkState::Offline);
        drop(inner);
        // After `offline`, as main's `#dropLink` rejected them once it heard the state.
        self.answer_main(main, &offline);
    }

    /// `refused`: the host's computer answered with a refusal, so the backoff stays at its first step.
    /// Before `offline` is told, so whoever hears it finds the retry armed.
    fn schedule_retry(&self, inner: &mut Inner, refused: bool) {
        if !inner.running {
            return;
        }
        if refused {
            inner.backoff = RECONNECT_MIN_MS;
        }
        let delay = inner.backoff;
        inner.backoff = if refused {
            RECONNECT_MIN_MS
        } else {
            (inner.backoff * 2).min(RECONNECT_MAX_MS)
        };
        clear(&mut inner.retry);
        let client = self.this();
        inner.retry = Some(clock::after(Duration::from_millis(delay), move || {
            let mut inner = client.inner();
            inner.retry = None;
            client.spawn_attempt(&mut inner, "backoff", delay);
        }));
    }

    /// After a refusal by the host's gate: a probe (not a link attempt) on [`GATE_PROBE_MIN_MS`] doubling to
    /// [`GATE_PROBE_MAX_MS`]. The probe answers the gate's verdict; once it lets this device in, a link attempt runs.
    fn schedule_gate_probe(&self, inner: &mut Inner) {
        clear(&mut inner.retry);
        if !inner.running {
            return;
        }
        let delay = inner.gate_probe;
        inner.gate_probe = (delay * 2).min(GATE_PROBE_MAX_MS);
        let client = self.this();
        inner.retry = Some(clock::after(Duration::from_millis(delay), move || {
            client.inner().retry = None;
            tokio::spawn(client.probe_gate());
        }));
    }

    async fn probe_gate(self: Arc<Client>) {
        let host = {
            let inner = self.inner();
            if !inner.running || inner.link.is_some() || inner.attempting {
                return;
            }
            self.pinned(&inner)
        };
        let addresses = self.addresses.resolve(host).await;
        let (_, probe) = dial::probe_any(&addresses, Some(&self.identity.device_id)).await;
        let mut inner = self.inner();
        // A wake or `connect` that came meanwhile runs (or armed) its own attempt.
        if !inner.running || inner.link.is_some() || inner.attempting || inner.retry.is_some() {
            return;
        }
        match probe {
            handshake::Probe::Ok { device_id, .. } if device_id == self.device_id => {
                self.retry_now(&mut inner, "gate");
            }
            other => {
                let answer = match other {
                    handshake::Probe::Refused(code) => code,
                    handshake::Probe::Ok { .. } => "another_device".to_owned(),
                };
                let next = inner.gate_probe;
                self.schedule_gate_probe(&mut inner);
                // One line per probe the gate still refuses: at most one each 15 min once the backoff is full.
                self.log(
                    "gate-probe",
                    json!({"deviceId": self.device_id, "answer": answer, "nextMs": next}),
                );
            }
        }
    }

    /// The host's gate refused this device's last attempt and no attempt runs: a tailnet scan whose probe the gate
    /// now lets in wakes it at once (`Devices::scan_once`), sooner than the next gate probe.
    pub fn gate_refused(&self) -> bool {
        let inner = self.inner();
        inner.running
            && inner.link.is_none()
            && !inner.attempting
            && matches!(inner.error.as_deref(), Some("not_allowed" | "blocked"))
    }

    /// End address step `step` once it has run `STALE_STEP_MS`, unless it ended first.
    fn cancel_stale(&self, inner: &mut Inner, step: u64) {
        clear(&mut inner.stale);
        if !inner.attempting || inner.step != step {
            return;
        }
        let Some(cancel) = inner.cancel.clone() else {
            return;
        };
        let left = (inner.step_at + STALE_STEP_MS).saturating_sub(clock::now_ms());
        if left > 0 {
            let client = self.this();
            inner.stale = Some(clock::after(Duration::from_millis(left), move || {
                let mut inner = client.inner();
                client.cancel_stale(&mut inner, step);
            }));
            return;
        }
        inner.rerun = Some("peer".into());
        cancel.cancel();
    }

    fn retry_now(&self, inner: &mut Inner, trigger: &str) {
        if !inner.running || inner.link.is_some() || inner.attempting {
            return;
        }
        clear(&mut inner.retry);
        inner.backoff = RECONNECT_MIN_MS;
        self.spawn_attempt(inner, trigger, 0);
    }
}

impl Client {
    fn requests(&self) -> MutexGuard<'_, Requests> {
        self.requests.relock()
    }

    /// The link `link` ended (None: whichever it is): every request on it fails `remote_offline`, the core's now and
    /// main's calls when the caller tells them ([`Client::answer_main`], after the state).
    fn drop_requests(&self, link: Option<u64>, offline: &LinkError) -> Vec<u64> {
        let (ended, pending) = {
            let mut requests = self.requests();
            if link.is_some_and(|link| requests.link.as_ref().map(|(id, _)| *id) != Some(link)) {
                return Vec::new();
            }
            requests.feeds.clear();
            requests.home_only = None;
            (requests.link.take(), std::mem::take(&mut requests.pending))
        };
        // Close before a failed send can report a lost link as an ordinary relay close.
        if let Some((link, _)) = ended {
            super::preview::link_lost(link);
        }
        let mut ids: Vec<u64> = pending.keys().copied().collect();
        ids.sort_unstable();
        let mut pending = pending;
        let mut main = Vec::new();
        for id in ids {
            match pending.remove(&id).map(|(_, waiter)| waiter) {
                Some(Waiter::Core(waiting)) => {
                    let _ = waiting.send(Err(offline.clone()));
                }
                Some(Waiter::Main { call, .. }) => main.push(call),
                None => {}
            }
        }
        main
    }

    /// Tells main its calls failed with `failure`.
    fn answer_main(&self, calls: Vec<u64>, failure: &LinkError) {
        for call in calls {
            self.tell_answer(call, Err(failure.clone()));
        }
    }

    /// Main's call `call` is answered (`remote.client.answer`), on the writer the link's events take.
    fn tell_answer(&self, call: u64, answer: Answer) {
        self.events.send(
            "remote.client.answer",
            &json!({"client": self.id, "call": call, "answer": answer_json(&answer)}),
        );
    }

    /// Sends one request, its answer going to `waiter`: its id, link and handle, or why it never left (the waiter
    /// dropped).
    fn send(
        &self,
        method: &str,
        params: Value,
        waiter: Waiter,
        expected: Option<u64>,
    ) -> Result<(u64, u64, wire::Link), LinkError> {
        // The binding exchange originates only on a pinned native link.
        // Neither main's generic request nor a page's host call may start it.
        if matches!(
            method,
            home_binding::HOME_BINDING_EXCHANGE | home_binding::ROLE_EXCHANGE
        ) && expected.is_none()
        {
            return Err(LinkError::new("forbidden", "forbidden"));
        }
        // A tunnel is pinned to a specific link. It holds the tunnel table here and must not
        // take inner (drop_requests clears that table while holding inner).
        let (online, name) = if expected.is_some() {
            (true, "The device".to_owned())
        } else {
            let inner = self.inner();
            (inner.state == LinkState::Online, text(&inner.host, "name"))
        };
        let mut requests = self.requests();
        let Some((link_id, link)) = requests
            .link
            .clone()
            .filter(|(id, _)| online && expected.is_none_or(|want| want == *id))
        else {
            return Err(LinkError::new(
                "remote_offline",
                &format!("{name} is offline"),
            ));
        };
        let id = self.send_locked(&mut requests, &link, method, params, waiter)?;
        Ok((id, link_id, link))
    }

    fn send_locked(
        &self,
        requests: &mut Requests,
        link: &wire::Link,
        method: &str,
        params: Value,
        waiter: Waiter,
    ) -> Result<u64, LinkError> {
        requests.next += 1;
        let id = requests.next;
        let frame =
            json!({"t": "req", "id": id, "epoch": self.epoch, "method": method, "params": params});
        let bytes = serde_json::to_vec(&frame).unwrap_or_default();
        if bytes.len() > MAX_FRAME_BYTES {
            return Err(LinkError::new(
                "too_large",
                &format!("frame of {} bytes exceeds the 16 MiB cap", bytes.len()),
            ));
        }
        requests
            .pending
            .insert(id, (ScheduleMethod::of(method), waiter));
        link.command(Command::Send(bytes));
        Ok(id)
    }

    /// Request `id` is past its deadline: the host is told to stop a read it can still stop (a write it started runs
    /// on). The waiter, if it still waits.
    fn expire(&self, id: u64, link_id: u64, link: &wire::Link) -> Option<Waiter> {
        self.requests().expire(id, link_id, link)
    }

    /// Main's request (`remote.client.send`), answered by a `remote.client.answer` event: from the link's drain in
    /// order with the frames around the host's reply, after `offline` for a link that ended, or at its deadline.
    pub fn request_for_main(
        self: &Arc<Self>,
        call: u64,
        method: &str,
        params: Value,
        timeout_ms: Option<u64>,
    ) {
        let (done, ended) = oneshot::channel();
        match self.send(method, params, Waiter::Main { call, done }, None) {
            Err(failure) => self.tell_answer(call, Err(failure)),
            Ok((id, link_id, link)) => {
                let client = self.clone();
                let method = method.to_owned();
                let timeout = timeout_ms.unwrap_or(DEFAULT_REQUEST_TIMEOUT_MS);
                tokio::spawn(async move {
                    tokio::select! {
                        _ = ended => {}
                        () = clock::sleep(Duration::from_millis(timeout)) => {
                            if client.expire(id, link_id, &link).is_some() {
                                client.tell_answer(call, Err(LinkError::new(
                                    "timeout",
                                    &format!("{method} timed out after {timeout} ms"),
                                )));
                            }
                        }
                    }
                });
            }
        }
    }

    /// One request on the link: rejects `remote_offline` unless online, `timeout` after `timeout_ms` (then the host is
    /// told to stop a read it can still stop), `too_large` for a frame past the cap. None: the default deadline.
    pub fn request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
        timeout_ms: Option<u64>,
    ) -> BoxFuture<'static, Answer> {
        self.request_on(None, method, params, timeout_ms)
    }

    /// Only join an outstanding delta from this very notification. The peer request contains no
    /// admission or sharing metadata. The ordinary request path still handles seeds and manual reads.
    pub(super) fn refresh_items(
        self: &Arc<Self>,
        profile: &Path,
        notice: FeedNotice,
        access: FeedAccess,
        since: &str,
        timeout_ms: Option<u64>,
    ) -> BoxFuture<'static, Answer> {
        let timeout = timeout_ms.unwrap_or(DEFAULT_REQUEST_TIMEOUT_MS);
        let method = super::host_call::ITEMS_QUERY;
        let params = json!({"protocol":2,"action":"itemsFeed","since":since});
        let mut requests = self.requests();
        let Some((_, link)) = requests
            .link
            .clone()
            .filter(|(id, _)| self.id == notice.client && *id == notice.link)
        else {
            return Box::pin(async { Err(LinkError::new("remote_offline", "The link closed")) });
        };
        if notice.generation != requests.item_generation
            || since.is_empty()
            || since.starts_with("v1:")
        {
            drop(requests);
            return self.request_on(Some(notice.link), method, params, timeout_ms);
        }
        let key = FeedKey {
            profile: profile.to_owned(),
            notice,
            access,
            since: since.to_owned(),
            timeout,
        };
        if let Some((id, read)) = requests.feeds.get(&key)
            && requests.pending.contains_key(id)
            && let Some(read) = read.upgrade()
        {
            return Box::pin(read);
        }
        let (answer, answered) = oneshot::channel();
        let id = match self.send_locked(&mut requests, &link, method, params, Waiter::Core(answer))
        {
            Ok(id) => id,
            Err(error) => return Box::pin(async move { Err(error) }),
        };
        let pending = PendingRequest {
            client: self.clone(),
            id,
            link_id: notice.link,
            link,
            feed: Some(key.clone()),
        };
        let read = pending
            .wait(answered, method.to_owned(), timeout)
            .boxed()
            .shared();
        requests
            .feeds
            .insert(key, (id, read.downgrade().expect("new feed read")));
        Box::pin(read)
    }

    /// Older peers know botHome on this same channel. A real read error never probes Home,
    /// and a replacement link gets its own capability probe.
    pub(super) async fn bot_rates(self: &Arc<Self>, link: u64, mut params: Value) -> Answer {
        let method = super::host_call::ITEMS_QUERY;
        if self.requests().home_only != Some(link) {
            match self
                .request_on(Some(link), method, params.clone(), None)
                .await
            {
                Err(error)
                    if matches!(error.code.as_str(), "tool_error" | "invalid_params")
                        && error.message == "Invalid protocol 2 item query." =>
                {
                    let mut requests = self.requests();
                    if requests.link.as_ref().is_some_and(|(id, _)| *id == link) {
                        requests.home_only = Some(link);
                    }
                }
                other => return other,
            }
        }
        params["action"] = json!("botHome");
        self.request_on(Some(link), method, params, None).await
    }

    /// The challenge came from this exact connection. Never retry a
    /// verdict on a newly paired host or a replacement connection.
    pub fn item_owner_on(&self, devices: &Devices, link: u64) -> bool {
        if !devices
            .inner()
            .clients
            .get(&self.device_id)
            .is_some_and(|c| c.id == self.id)
        {
            return false;
        }
        let Some(record) = devices.hosts.relock().get(&self.device_id) else {
            return false;
        };
        let key = text(&record, "staticPub");
        let inner = self.inner();
        inner.state == LinkState::Online
            && inner.link == Some(link)
            && !key.is_empty()
            && text(&inner.host, "staticPub") == key
    }

    pub async fn item_verdict(self: &Arc<Self>, devices: &Devices, link: u64, verdict: Value) {
        if self.item_owner_on(devices, link) {
            let _ = self
                .request_on(Some(link), "host.item.verdict", verdict, Some(1250))
                .await;
        }
    }

    pub(super) fn current_link(&self) -> Option<u64> {
        self.requests().link.as_ref().map(|(id, _)| *id)
    }

    pub(super) fn request_on(
        self: &Arc<Self>,
        link: Option<u64>,
        method: &str,
        params: Value,
        timeout_ms: Option<u64>,
    ) -> BoxFuture<'static, Answer> {
        let (answer, answered) = oneshot::channel();
        let (id, link_id, link) = match self.send(method, params, Waiter::Core(answer), link) {
            Ok(sent) => sent,
            Err(error) => return Box::pin(async move { Err(error) }),
        };
        let pending = PendingRequest {
            client: self.clone(),
            id,
            link_id,
            link,
            feed: None,
        };
        let timeout = timeout_ms.unwrap_or(DEFAULT_REQUEST_TIMEOUT_MS);
        pending.wait(answered, method.to_owned(), timeout).boxed()
    }

    /// A frame of link `link` before main: a `res` answers its request, a `tab.event` goes to its tab, the host's names
    /// and order changes to the devices instance, its opened tabs and web address to the client's view, its notices and
    /// summaries to main checked (`notices.rs`); any other event ends here. False: main's.
    fn route(&self, link: u64, kind: &str, json: &[u8]) -> bool {
        match kind {
            "res" => {
                let Ok(frame) = serde_json::from_slice::<Value>(json) else {
                    return true;
                };
                let Some(id) = frame.get("id").and_then(Value::as_u64) else {
                    return true;
                };
                let waiting = {
                    let mut requests = self.requests();
                    if requests.link.as_ref().map(|(current, _)| *current) != Some(link) {
                        return true;
                    }
                    requests.pending.remove(&id)
                };
                let Some((schedule, waiter)) = waiting else {
                    return true;
                };
                let answer = answer_of(&frame, schedule, json);
                match waiter {
                    Waiter::Core(waiting) => {
                        let _ = waiting.send(answer);
                    }
                    // Told now, in the drain: main hears it before the frames behind it on the link.
                    Waiter::Main { call, done } => {
                        let _ = done.send(());
                        self.tell_answer(call, answer);
                    }
                }
                true
            }
            "evt" => {
                // Most events are a tab's: read the name before the whole frame.
                #[derive(serde::Deserialize)]
                struct Head<'a> {
                    #[serde(borrow)]
                    event: std::borrow::Cow<'a, str>,
                }
                let Ok(head) = serde_json::from_slice::<Head>(json) else {
                    return true;
                };
                if head.event == ORDER_CHANGED && self.devices.is_some() {
                    self.exchange_order();
                    return true;
                }
                if head.event == HOST_NAME_EVENT || head.event == DEVICE_RENAME_EVENT {
                    if let Some(devices) = self.devices()
                        && let Ok(frame) = serde_json::from_slice::<Value>(json)
                    {
                        devices.host_named(self, &head.event, &frame["data"]);
                    }
                    return true;
                }
                if let Some(part) = Part::of_event(&head.event) {
                    if let Ok(frame) = serde_json::from_slice::<Value>(json) {
                        self.viewed(link, part, &frame["data"]);
                    }
                    return true;
                }
                if head.event == SUMMARIES_EVENT {
                    if let Ok(frame) = serde_json::from_slice::<Value>(json) {
                        self.summarized(link, &frame["data"], true);
                    }
                    return true;
                }
                if head.event == notices::SCHEDULES_EVENT {
                    if let Some(data) = notices::schedules(json) {
                        self.tell_notice("schedules", data);
                    }
                    return true;
                }
                if notices::NOTICES.contains(&&*head.event) {
                    if let Ok(frame) = serde_json::from_slice::<Value>(json)
                        && let Some((kind, data)) = notices::notice(&head.event, &frame["data"])
                    {
                        match kind {
                            "homeBinding" | "roles" => {
                                if let Some(devices) = self.devices() {
                                    devices.exchange(
                                        if kind == "roles" {
                                            Exchange::Roles
                                        } else {
                                            Exchange::Home
                                        },
                                        &self.device_id,
                                        link,
                                    );
                                }
                            }
                            "itemsV2" => {
                                // Fence old reads before the event can wake the mirror or any viewer.
                                let generation = {
                                    let mut requests = self.requests();
                                    if requests.link.as_ref().map(|(id, _)| *id) != Some(link) {
                                        return true;
                                    }
                                    requests.item_generation += 1;
                                    requests.item_generation
                                };
                                self.events.send(
                                    "remote.client.notice",
                                    &json!({"client":self.id,"link":link,"generation":generation,"kind":kind,"data":data}),
                                );
                            }
                            "homeRepo" if self.current_link() != Some(link) => return true,
                            "itemCheck" | "homeRepo" => self.events.send(
                                "remote.client.notice",
                                &json!({"client":self.id,"link":link,"kind":kind,"data":data}),
                            ),
                            "previewRelay" => super::preview::relay_event(link, &data),
                            "portTunnel" => super::preview::port_event(link, &data),
                            _ => self.tell_notice(kind, data),
                        }
                    }
                    return true;
                }
                if head.event == TAB_EVENT
                    && let Ok(frame) = serde_json::from_slice::<Value>(json)
                {
                    super::tabs::link_event(self.id, &frame["data"]);
                }
                true
            }
            _ => false,
        }
    }
}

/// The event a host sends a device's tab (`TAB_EVENT`, app-protocol.ts).
pub const TAB_EVENT: &str = "tab.event";

/// A `res` frame as its caller reads it (`WireResponse`): the result, or the host's coded refusal with its holder.
fn answer_of(frame: &Value, schedule: Option<ScheduleMethod>, bytes: &[u8]) -> Answer {
    if frame.get("ok") == Some(&Value::Bool(true)) {
        let raw = &frame["result"];
        return match schedule {
            Some(method) => method
                .wire_reply(bytes, "result")
                .ok_or_else(|| LinkError::new("protocol", "Invalid schedule reply from host")),
            None => Ok(raw.clone()),
        };
    }
    let error = frame.get("error").cloned().unwrap_or(Value::Null);
    let code = error
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("protocol");
    let message = error.get("message").and_then(Value::as_str).unwrap_or(code);
    let mut failure = LinkError::new(code, message);
    failure.holder = super::tab::holder_of(&error);
    Err(failure)
}

/// An answer as main reads it: `{result}`, or `{error: {code, message, holder?}}`.
pub fn answer_json(answer: &Answer) -> Value {
    match answer {
        Ok(result) => json!({"result": result}),
        Err(failure) => {
            let mut error = json!({"code": failure.code, "message": failure.message});
            if let Some(holder) = &failure.holder {
                error["holder"] = holder.clone();
            }
            json!({"error": error})
        }
    }
}

/// A request's `epoch`: a random UUID v4, as `randomUUID` made it.
fn epoch() -> String {
    let mut bytes = [0u8; 16];
    if crate::sys::random(&mut bytes).is_err() {
        let now = clock::now_ms().to_le_bytes();
        bytes[..8].copy_from_slice(&now);
    }
    crate::uuid_v4(bytes)
}

fn clear(timer: &mut Option<clock::Timer>) {
    if let Some(timer) = timer.take() {
        timer.cancel();
    }
}

/// Connect once to a host this device never connected to, pin its key and node, and record it (was `connectFirst`).
/// A host already pinned to that node must answer with the same id and key (`key_mismatch` otherwise).
pub async fn connect_first(
    store: &Arc<Mutex<Store>>,
    identity: &Arc<Identity>,
    address: &str,
    name: &str,
    app_version: &str,
    node_id: &str,
    capabilities: &Map<String, Value>,
) -> Result<Map<String, Value>, Failure> {
    let pinned = store.relock().by_node(node_id);
    let (address, stream) =
        dial::first_to_connect(&[address.to_owned()], dial::CONNECT_TIMEOUT, None)
            .await
            .map_err(|dial| dial.failure)?;
    let expected = pinned.as_ref().map(|pinned| Expected {
        device_id: text(pinned, "deviceId"),
        static_pub: text(pinned, "staticPub"),
    });
    let mut conn = Conn::new(stream);
    let host = handshake::client(
        &mut conn,
        identity,
        &address,
        expected.as_ref(),
        name,
        app_version,
        capabilities,
    )
    .await?;
    conn.close().await;
    let mut store = store.relock();
    let previous = store.get(&host.device_id);
    if previous
        .as_ref()
        .is_some_and(|previous| text(previous, "staticPub") != host.static_pub)
    {
        return Err(Failure::new(
            "key_mismatch",
            format!("{} answers with another key than the one pinned", host.name),
        ));
    }
    let mut addresses = vec![address.clone()];
    if let Some(previous) = &previous {
        addresses.extend(
            strings(previous.get("addresses"))
                .into_iter()
                .filter(|other| *other != address),
        );
    }
    let paired_at = previous
        .as_ref()
        .and_then(|previous| previous.get("pairedAt").cloned())
        .unwrap_or_else(|| Value::from(clock::now_ms()));
    let mut record = Map::new();
    record.insert("deviceId".into(), host.device_id.clone().into());
    record.insert("name".into(), host.name.into());
    record.insert("staticPub".into(), host.static_pub.into());
    record.insert("nodeId".into(), node_id.into());
    record.insert("addresses".into(), json!(addresses));
    record.insert("pairedAt".into(), paired_at);
    store
        .put(record.clone())
        .map_err(|error| Failure::new("protocol", error.to_string()))?;
    Ok(store.get(&host.device_id).unwrap_or(record))
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;

    use tokio::sync::{Notify, mpsc};

    use super::*;

    /// Addresses that answer once the test lets them: the attempt stays in its lookup meanwhile.
    struct Held(Arc<Notify>);

    impl Addresses for Held {
        fn resolve(
            &self,
            _host: Map<String, Value>,
        ) -> Pin<Box<dyn Future<Output = Vec<String>> + Send>> {
            let release = Arc::clone(&self.0);
            Box::pin(async move {
                release.notified().await;
                Vec::new()
            })
        }
    }

    #[tokio::test]
    async fn a_peer_link_only_ends_a_host_lookup_after_the_stale_step() {
        let _serial = clock::TEST_CLOCK.lock().await;
        clock::set_real();
        let dir = std::env::temp_dir().join(format!("momo-client-peer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (frames, _read) = mpsc::unbounded_channel();
        let release = Arc::new(Notify::new());
        let mut host = Map::new();
        host.insert("deviceId".into(), "studio".into());
        let client = Client::new(ClientOptions {
            events: crate::server::test_events(&frames),
            identity: Arc::new(crate::remote::identity::load_or_create(&dir).unwrap()),
            host,
            name: "laptop".into(),
            app_version: "0.0.0".into(),
            capabilities: Map::new(),
            liveness: Liveness::default(),
            store: None,
            addresses: Box::new(Held(Arc::clone(&release))),
            devices: None,
        });
        clock::set_manual(10_000);
        client.connect();
        let original = client.inner().cancel.clone();
        client.wake("peer");
        clock::advance(STALE_STEP_MS - 1).await;
        let before_deadline = original.as_ref().is_some_and(|cancel| !cancel.cancelled())
            && client.inner().rerun.is_none();
        clock::advance(1).await;
        let at_deadline = original.as_ref().is_some_and(Scope::cancelled)
            && client.inner().rerun.as_deref() == Some("peer");
        client.close();
        release.notify_one();
        clock::set_real();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            before_deadline,
            "a peer ended the original lookup before its stale deadline"
        );
        assert!(
            at_deadline,
            "a stale original lookup was not cancelled for its peer retry"
        );
    }

    /// A client online on a link whose commands the test reads (link 1), named `studio`.
    fn online_client(
        tag: &str,
    ) -> (
        Arc<Client>,
        mpsc::UnboundedReceiver<Command>,
        std::path::PathBuf,
    ) {
        let (client, commands, dir, _told) = online_client_told(tag);
        (client, commands, dir)
    }

    /// [`online_client`] with what the client tells main.
    fn online_client_told(
        tag: &str,
    ) -> (
        Arc<Client>,
        mpsc::UnboundedReceiver<Command>,
        std::path::PathBuf,
        Told,
    ) {
        let (client, dir, told) = idle_client(tag);
        let (link, commands) = wire::Link::detached();
        client.inner().state = LinkState::Online;
        client.inner().link = Some(1);
        client.requests().link = Some((1, link));
        (client, commands, dir, told)
    }

    fn idle_client(tag: &str) -> (Arc<Client>, PathBuf, Told) {
        let dir = std::env::temp_dir().join(format!("momo-client-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (frames, told) = mpsc::unbounded_channel();
        let mut host = Map::new();
        host.insert("deviceId".into(), "studio".into());
        host.insert("name".into(), "studio".into());
        let client = Client::new(ClientOptions {
            events: crate::server::test_events(&frames),
            identity: Arc::new(crate::remote::identity::load_or_create(&dir).unwrap()),
            host,
            name: "laptop".into(),
            app_version: "0.0.0".into(),
            capabilities: Map::new(),
            liveness: Liveness::default(),
            store: None,
            addresses: Box::new(Held(Arc::new(Notify::new()))),
            devices: None,
        });
        (
            client,
            dir,
            Told {
                _keep: frames,
                read: told,
            },
        )
    }

    /// What the client tells main, and the sender that keeps that output alive.
    struct Told {
        _keep: mpsc::UnboundedSender<crate::wire::Frame>,
        read: mpsc::UnboundedReceiver<crate::wire::Frame>,
    }

    /// Every event the client told main so far.
    fn told_now(told: &mut Told) -> Vec<(String, Value)> {
        let mut all = Vec::new();
        while let Ok(frame) = told.read.try_recv() {
            let value: Value = serde_json::from_slice(frame.parts().0).unwrap();
            all.push((
                value["event"].as_str().unwrap().to_owned(),
                value["data"].clone(),
            ));
        }
        all
    }

    async fn devices_with(client: &Arc<Client>, dir: &Path) -> Arc<Devices> {
        use crate::remote::devices;
        use crate::server::Call;

        let events = &client.events;
        let call = |params: Value| Call {
            params: serde_json::value::to_raw_value(&params).unwrap(),
            bin: None,
            scope: Scope::detached(),
            events: events.clone(),
        };
        crate::remote::load_identity(call(json!({"userData": dir})))
            .await
            .unwrap();
        let local = &client.identity.device_id;
        let opened = devices::open(call(json!({
            "userData": dir, "identity": local, "appVersion": "1.0.0",
            "nativeAccess": true, "tailnet": 1,
        })))
        .await
        .unwrap();
        let answer: Value = serde_json::from_str(opened.result.get()).unwrap();
        let device = devices::instance(answer["devices"].as_u64().unwrap()).unwrap();
        device
            .inner()
            .clients
            .insert(client.device_id.clone(), client.clone());
        device
    }

    #[tokio::test]
    async fn memory_sync_sees_only_live_links_of_its_profile_and_connection() {
        use crate::remote::devices;
        let (client, _commands, dir, _told) = online_client_told("sync-hosts");
        let events = &client.events;
        let local = &client.identity.device_id;
        let device = devices_with(&client, &dir).await;
        let (other, _keep, _frames) = Events::capture();
        assert!(devices::online_hosts(&other, &dir).is_none());
        assert!(devices::online_hosts(events, &dir.join("other")).is_none());
        assert_eq!(
            devices::online_hosts(events, &dir),
            Some((local.clone(), vec![client.device_id.clone()]))
        );
        client.close();
        assert_eq!(
            devices::online_hosts(events, &dir),
            Some((local.clone(), vec![]))
        );
        device.dispose().await;
        assert!(devices::online_hosts(events, &dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn items_notice(client: &Client, told: &mut Told, link: u64) -> FeedNotice {
        let event = json!({"event":notices::ITEMS_V2_CHANGED, "data":{"protocol":2}});
        assert!(client.route(link, "evt", event.to_string().as_bytes()));
        let (_, data) = told_now(told)
            .into_iter()
            .find(|(_, v)| v["kind"] == "itemsV2")
            .unwrap();
        assert_eq!(data["client"], client.id);
        assert_eq!(data["link"], link);
        let generation = data["generation"].as_u64().unwrap();
        assert_eq!(client.requests().item_generation, generation);
        FeedNotice {
            client: client.id,
            link,
            generation,
        }
    }

    fn answer_request(client: &Client, request: &Value, result: &Value) {
        let reply = json!({"t":"res", "id":request["id"], "ok":true, "result":result});
        assert!(client.route(
            client.current_link().unwrap(),
            "res",
            reply.to_string().as_bytes()
        ));
    }

    fn pin_host(client: &Client, devices: &Devices) {
        let host = &client.device_id;
        let pin = json!("A".repeat(43));
        client.inner().host.insert("staticPub".into(), pin.clone());
        devices
            .hosts
            .relock()
            .put(
                json!({
                    "deviceId":host, "name":"studio", "addresses":[], "staticPub":pin
                })
                .as_object()
                .unwrap()
                .clone(),
            )
            .unwrap();
    }

    #[tokio::test]
    async fn home_repo_notices_and_replies_are_fenced_by_the_connection_and_pin() {
        use crate::remote::devices::host_call::request_in;
        let _serial = clock::TEST_CLOCK.lock().await;
        let (client, mut commands, dir, mut told) = online_client_told("home-repo");
        let devices = devices_with(&client, &dir).await;
        let host = &client.device_id;
        assert_eq!(devices.home_repo_link(host), None);
        pin_host(&client, &devices);
        assert_eq!(devices.home_repo_link(host), Some(1));
        let snapshot = json!({
            "binding":"a".repeat(64),"generation":1,"head":null,"sync":"clean",
            "pendingProposals":0,"indexReady":true
        });
        let notice = json!({"event":notices::HOME_REPO_EVENT, "data":snapshot});
        let mut forged = notice.clone();
        forged["data"]["ownerDevice"] = json!("another");
        assert!(client.route(1, "evt", forged.to_string().as_bytes()));
        assert!(client.route(2, "evt", notice.to_string().as_bytes()));
        assert!(client.route(1, "evt", notice.to_string().as_bytes()));
        let received: Vec<_> = told_now(&mut told)
            .into_iter()
            .filter(|(name, _)| name == "remote.client.notice")
            .map(|(_, v)| v)
            .collect();
        assert_eq!(
            received,
            vec![json!({"client":client.id,"link":1,"kind":"homeRepo","data":snapshot})]
        );

        let params =
            json!({"ownerDevice":host,"binding":snapshot["binding"],"request":{"op":"status"}});
        let mut read = Box::pin(request_in(
            &devices,
            host,
            "host.homeRepo.read",
            params.clone(),
            None,
        ));
        assert!(futures_util::poll!(read.as_mut()).is_pending());
        let request = sent(&mut commands);
        assert_eq!(request["params"], params);
        answer_request(&client, &request, &snapshot);
        assert_eq!(read.await.unwrap(), snapshot);
        for (code, expected) in [
            ("revision_conflict", "revision_conflict"),
            ("unknown", "remote_rejected"),
        ] {
            let mut failed = Box::pin(request_in(
                &devices,
                host,
                "host.homeRepo.read",
                params.clone(),
                None,
            ));
            assert!(futures_util::poll!(failed.as_mut()).is_pending());
            let id = sent(&mut commands)["id"].clone();
            let reply = json!({"id":id,"ok":false,"error":{"code":code,"message":format!("[{code}] private detail")}});
            assert!(client.route(1, "res", reply.to_string().as_bytes()));
            let fault = failed.await.unwrap_err();
            assert_eq!(fault.code, expected);
            assert_eq!(fault.message, expected);
        }
        let mut late = Box::pin(request_in(
            &devices,
            host,
            "host.homeRepo.read",
            params,
            None,
        ));
        assert!(futures_util::poll!(late.as_mut()).is_pending());
        let request = sent(&mut commands);
        client
            .inner()
            .host
            .insert("staticPub".into(), json!("B".repeat(43)));
        assert_eq!(devices.home_repo_link(host), None);
        answer_request(&client, &request, &snapshot);
        assert_eq!(late.await.unwrap_err().code, "remote_offline");
        devices.dispose().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn items_feed_one_host_notice_joins_a_mirror_and_three_windows_only_while_pending() {
        use crate::remote::devices::host_call::{ITEMS_QUERY, items_in, page_items};
        let _serial = clock::TEST_CLOCK.lock().await;
        let (client, mut commands, dir, mut told) = online_client_told("items-feed");
        let devices = devices_with(&client, &dir).await;
        let host = &client.device_id;
        pin_host(&client, &devices);
        let query = json!({"protocol":2, "action":"itemsFeed", "since":"e.1"});
        let delta = json!({"protocol":2,"kind":"delta","base":"e.1","version":"e.2"});
        let notice = items_notice(&client, &mut told, 1);
        let owner = || Some((notice, FeedAccess::Owner));
        // The previous path: even identical queries without an automatic notice are four reads.
        let mut manual: Vec<_> = (0..4)
            .map(|_| Box::pin(page_items(&dir, host, query.clone(), None)))
            .collect();
        for read in &mut manual {
            assert!(futures_util::poll!(read).is_pending());
        }
        assert_eq!(client.requests().pending.len(), 4);
        for _ in 0..4 {
            let frame = sent(&mut commands);
            assert_eq!(frame["method"], ITEMS_QUERY);
            answer_request(&client, &frame, &delta);
        }
        for read in manual {
            assert_eq!(read.await.unwrap(), delta);
        }
        let mut mirror = Box::pin(items_in(&devices, host, query.clone(), Some(1), owner()));
        assert!(futures_util::poll!(&mut mirror).is_pending());
        let mut pages: Vec<_> = (0..3)
            .map(|_| Box::pin(page_items(&dir, host, query.clone(), owner())))
            .collect();
        for read in &mut pages {
            assert!(futures_util::poll!(read).is_pending());
        }
        let frame = sent(&mut commands);
        assert_eq!(frame["params"], query);
        assert_eq!(client.requests().pending.len(), 1);
        assert!(commands.try_recv().is_err());
        // Even while that exact delta is in flight, manual reads and recovery seeds go out alone.
        let seed = json!({"protocol":2, "action":"itemsFeed"});
        for (request, trigger) in [(&query, None), (&seed, owner()), (&seed, owner())] {
            let mut read = Box::pin(page_items(&dir, host, request.clone(), trigger));
            assert!(futures_util::poll!(&mut read).is_pending());
            let separate = sent(&mut commands);
            assert_eq!(&separate["params"], request);
            assert_ne!(separate["id"], frame["id"]);
            answer_request(&client, &separate, &json!("separate"));
            assert_eq!(read.await.unwrap(), "separate");
        }
        // Cancelling the first caller leaves the other three in charge of the request.
        drop(mirror);
        assert!(commands.try_recv().is_err());
        answer_request(&client, &frame, &delta);
        // End of wire read, even before the first three callers have polled their replies.
        let mut later = Box::pin(page_items(&dir, host, query.clone(), owner()));
        assert!(futures_util::poll!(&mut later).is_pending());
        let newer = sent(&mut commands);
        assert_ne!(frame["id"], newer["id"]);
        for read in pages {
            assert_eq!(read.await.unwrap(), delta);
        }
        assert_eq!(client.requests().feeds.len(), 1);
        // The host was replaced after the wire answer but before this caller ran.
        answer_request(&client, &newer, &delta);
        devices.hosts.relock().remove(host).unwrap();
        assert_eq!(later.await.unwrap_err().code, "remote_offline");
        assert!(client.requests().feeds.is_empty());
        assert!(
            page_items(&dir.join("other"), host, query, owner())
                .await
                .is_err()
        );
        assert!(commands.try_recv().is_err());
        devices.dispose().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn items_feed_fences_each_notice_profile_authority_cursor_deadline_and_link() {
        let _serial = clock::TEST_CLOCK.lock().await;
        let (client, mut commands, dir, mut told) = online_client_told("items-fences");
        let first = items_notice(&client, &mut told, 1);
        let read = |notice, access, since: &str, timeout| {
            client.refresh_items(&dir, notice, access, since, timeout)
        };
        let owner = |notice| read(notice, FeedAccess::Owner, "e.1", None);
        let first_read = owner(first);
        let first_frame = sent(&mut commands);
        let next = items_notice(&client, &mut told, 1);
        assert_ne!(next, first);
        let shared = owner(next);
        let also = owner(next);
        let frame = sent(&mut commands);
        assert!(commands.try_recv().is_err());
        let wrong = FeedNotice {
            client: client.id + 1,
            ..next
        };
        assert_eq!(owner(wrong).await.unwrap_err().code, "remote_offline");
        assert!(commands.try_recv().is_err());
        let other = [
            owner(first), // late IPC for the older push cannot join either generation
            read(next, FeedAccess::Owner, "e.2", None),
            read(next, FeedAccess::Owner, "e.1", Some(100)),
            read(next, FeedAccess::Web("phone".into()), "e.1", None),
            read(next, FeedAccess::Web("tablet".into()), "e.1", None),
            client.refresh_items(&dir.join("other"), next, FeedAccess::Owner, "e.1", None),
            read(next, FeedAccess::Owner, "v1:e.1", None),
            read(next, FeedAccess::Owner, "v1:e.1", None),
        ];
        for (index, future) in other.into_iter().enumerate() {
            let separate = sent(&mut commands);
            assert_ne!(separate["id"], first_frame["id"]);
            assert_ne!(separate["id"], frame["id"]);
            answer_request(&client, &separate, &json!(index));
            assert_eq!(future.await.unwrap(), index);
        }
        assert!(commands.try_recv().is_err());
        // Only the last drop cancels, exactly once, on the original link.
        drop(shared);
        assert!(commands.try_recv().is_err());
        drop(also);
        assert_eq!(sent(&mut commands), json!({"t":"cancel","id":frame["id"]}));
        assert!(commands.try_recv().is_err());
        client.drop_requests(Some(1), &LinkError::new("remote_offline", "lost"));
        assert_eq!(first_read.await.unwrap_err().code, "remote_offline");
        let (link, mut replacement) = wire::Link::detached();
        client.requests().link = Some((2, link));
        assert_eq!(owner(next).await.unwrap_err().code, "remote_offline");
        let fresh = items_notice(&client, &mut told, 2);
        let a = owner(fresh);
        let b = owner(fresh);
        let latest = sent(&mut replacement);
        assert!(replacement.try_recv().is_err());
        let failure =
            json!({"id":latest["id"],"ok":false,"error":{"code":"denied","message":"no"}});
        assert!(client.route(2, "res", failure.to_string().as_bytes()));
        for result in [a.await, b.await] {
            assert_eq!(result.unwrap_err().code, "denied");
        }
        assert!(client.requests().pending.is_empty());
        assert!(client.requests().feeds.is_empty());
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn items_feed_late_join_keeps_the_wire_deadline_and_expires_once() {
        let _serial = clock::TEST_CLOCK.lock().await;
        let (client, mut commands, dir, mut told) = online_client_told("items-deadline");
        let notice = items_notice(&client, &mut told, 1);
        let ask = || client.refresh_items(&dir, notice, FeedAccess::Owner, "e.1", Some(500));
        clock::set_manual(10_000);
        let mut early = ask();
        let frame = sent(&mut commands);
        assert!(futures_util::poll!(&mut early).is_pending());
        clock::advance(499).await;
        let mut late = ask();
        assert!(futures_util::poll!(&mut late).is_pending());
        assert!(commands.try_recv().is_err());
        clock::advance(1).await;
        let results = [
            futures_util::poll!(&mut late),
            futures_util::poll!(&mut early),
        ];
        clock::set_real();
        for result in results {
            assert!(
                matches!(result, std::task::Poll::Ready(Err(error)) if error.code == "timeout")
            );
        }
        assert_eq!(sent(&mut commands), json!({"t":"cancel","id":frame["id"]}));
        assert!(commands.try_recv().is_err());
        assert!(client.requests().pending.is_empty());
        assert!(client.requests().feeds.is_empty());
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bot_rates_probe_is_per_link_and_only_unknown_queries_fall_back_to_home() {
        let _serial = clock::TEST_CLOCK.lock().await;
        let (client, mut commands, dir) = online_client("bot-rates");
        let query = json!({"protocol":2,"action":"botRates","bot":"b"});
        let mut denied = Box::pin(client.bot_rates(1, query.clone()));
        assert!(futures_util::poll!(&mut denied).is_pending());
        let frame = sent(&mut commands);
        assert_eq!(frame["params"], query);
        let error = |id: &Value, code: &str, message: &str| {
            let reply = json!({"id":id,"ok":false,"error":{"code":code,"message":message}});
            assert!(client.route(1, "res", reply.to_string().as_bytes()));
        };
        error(&frame["id"], "tool_error", "No such bot on this computer.");
        assert_eq!(denied.await.unwrap_err().code, "tool_error");
        assert!(commands.try_recv().is_err());
        for index in 0..2 {
            let mut old = Box::pin(client.bot_rates(1, query.clone()));
            assert!(futures_util::poll!(&mut old).is_pending());
            if index == 0 {
                let probe = sent(&mut commands);
                assert_eq!(probe["params"], query);
                error(&probe["id"], "tool_error", "Invalid protocol 2 item query.");
                assert!(futures_util::poll!(&mut old).is_pending());
            }
            let home = sent(&mut commands);
            assert_eq!(
                home["params"],
                json!({"protocol":2,"action":"botHome","bot":"b"})
            );
            answer_request(&client, &home, &json!({"workers":[]}));
            assert_eq!(old.await.unwrap()["workers"], json!([]));
        }
        client.requests().link.as_mut().unwrap().0 = 2;
        let mut new = Box::pin(client.bot_rates(2, query.clone()));
        assert!(futures_util::poll!(&mut new).is_pending());
        let current = sent(&mut commands);
        assert_eq!(current["params"], query);
        answer_request(&client, &current, &json!({"workers":[{"session":"s"}]}));
        assert_eq!(new.await.unwrap()["workers"][0]["session"], "s");
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn tells_main_its_answer_in_the_drain_and_a_dropped_links_after_offline() {
        let (client, mut commands, dir, mut heard) = online_client_told("main");
        client.request_for_main(7, "sessions.list", json!({}), None);
        client.request_for_main(8, "host.read", json!({}), None);
        let (list, _read) = (sent(&mut commands), sent(&mut commands));
        let _ = told_now(&mut heard);
        // Answered within the route call itself: before the link task hands main the frames behind the reply.
        assert!(
            client.route(
                1,
                "res",
                json!({"t": "res", "id": list["id"], "ok": true, "result": {"rows": []}})
                    .to_string()
                    .as_bytes()
            )
        );
        assert_eq!(
            told_now(&mut heard),
            vec![(
                "remote.client.answer".to_string(),
                json!({"client": client.id, "call": 7, "answer": {"result": {"rows": []}}})
            )]
        );
        client.dropped(1, Reason::Closed);
        let after: Vec<(String, Value)> = told_now(&mut heard)
            .into_iter()
            .filter(|(event, _)| event != "remote.client.log")
            .collect();
        assert_eq!(after.len(), 2, "{after:?}");
        assert!(told(&after[0], "offline"), "{after:?}");
        assert_eq!(
            after[1],
            (
                "remote.client.answer".to_string(),
                json!({"client": client.id, "call": 8,
                "answer": {"error": {"code": "remote_offline", "message": "studio went offline"}}})
            )
        );
        // Offline: refused at once.
        client.request_for_main(9, "host.read", json!({}), None);
        assert_eq!(
            told_now(&mut heard)[0].1["answer"]["error"]["message"],
            "studio is offline"
        );
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn times_out_mains_request_and_tells_the_host_to_stop_it() {
        let _serial = clock::TEST_CLOCK.lock().await;
        clock::set_manual(10_000);
        let (client, mut commands, dir, mut heard) = online_client_told("main-timeout");
        client.request_for_main(3, "host.read", json!({}), Some(1_000));
        let request = sent(&mut commands);
        tokio::task::yield_now().await;
        clock::advance(1_000).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        clock::set_real();
        let answers: Vec<Value> = told_now(&mut heard)
            .into_iter()
            .filter(|(event, _)| event == "remote.client.answer")
            .map(|(_, data)| data)
            .collect();
        assert_eq!(
            answers,
            vec![
                json!({"client": client.id, "call": 3, "answer": {"error": {"code": "timeout", "message": "host.read timed out after 1000 ms"}}})
            ]
        );
        assert_eq!(
            sent(&mut commands),
            json!({"t": "cancel", "id": request["id"]})
        );
        // A late reply answers nothing.
        assert!(
            client.route(
                1,
                "res",
                json!({"t": "res", "id": request["id"], "ok": true})
                    .to_string()
                    .as_bytes()
            )
        );
        assert!(
            told_now(&mut heard)
                .iter()
                .all(|(event, _)| event != "remote.client.answer")
        );
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The next frame the client sent on its link.
    fn sent(commands: &mut mpsc::UnboundedReceiver<Command>) -> Value {
        match commands.try_recv() {
            Ok(Command::Send(bytes)) => serde_json::from_slice(&bytes).unwrap(),
            Ok(_) => panic!("a command other than a send"),
            Err(_) => panic!("nothing sent"),
        }
    }

    #[tokio::test]
    async fn preview_sockets_follow_only_the_link_that_opened_them() {
        use super::super::preview::{self, Target};
        use crate::remotebytes::ports;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        // Relay requests stay pending across the loopback I/O. Another test resetting the
        // manual clock would expire them and queue a cancel ahead of the port dial.
        let _serial = clock::TEST_CLOCK.lock().await;
        let (client, mut commands, dir, mut heard) = online_client_told("preview");
        // A test client normally uses link 1. Give this one its own id even during parallel link tests.
        let link = 91_457;
        client.inner().link = Some(link);
        client.requests().link.as_mut().unwrap().0 = link;
        let socket = 1_u64 << 42;
        let scope = Scope::detached();
        let known = Default::default();
        // Take over while the host is still opening. A second close is inert, and a late
        // answer cannot bring the cancelled socket back.
        let cancelled = preview::reserve(socket + 1, client.events.clone()).unwrap();
        let mut pending = Box::pin(cancelled.open_on(client.clone(), "t".into(), &scope, &known));
        assert!(futures_util::poll!(&mut pending).is_pending());
        let old = sent(&mut commands);
        preview::close(socket + 1);
        preview::close(socket + 1);
        assert_eq!(sent(&mut commands)["method"], "host.previewRelay.close");
        assert!(matches!(
            futures_util::poll!(&mut pending),
            std::task::Poll::Ready(Err(_))
        ));
        assert_eq!(told_now(&mut heard).len(), 1);
        let late = json!({"t":"res","id":old["id"],"ok":true});
        assert!(client.route(link, "res", late.to_string().as_bytes()));
        preview::send(socket + 1, "late".into());
        let open = preview::reserve(socket, client.events.clone()).unwrap();
        let mut opening = Box::pin(open.open_on(client.clone(), "t".into(), &scope, &known));
        assert!(futures_util::poll!(&mut opening).is_pending());
        let request = sent(&mut commands);
        assert_eq!(request["method"], "host.previewRelay.open");
        assert_eq!(request["params"], json!({"rtab":"t"}));
        let frame = |link, event, data| {
            let bytes = serde_json::to_vec(&json!({"t":"evt","event":event,"data":data})).unwrap();
            assert!(client.route(link, "evt", &bytes));
        };
        let message = json!({"rtab":"t","kind":"message","data":"early"});
        frame(link + 1, "host.previewRelay", message.clone());
        frame(link, "host.previewRelay", message);
        assert_eq!(
            told_now(&mut heard),
            vec![(
                "remotebytes.relay".into(),
                json!({"socket":socket,"kind":"message","data":"early"})
            )]
        );
        let answer = json!({"t":"res","id":request["id"],"ok":true});
        assert!(client.route(link, "res", answer.to_string().as_bytes()));
        opening.await.unwrap();
        preview::send(socket, "hello".into());
        assert_eq!(
            sent(&mut commands)["params"],
            json!({"rtab":"t","data":"hello"})
        );

        let target = Target::new(client.clone(), "t".into()).unwrap();
        let url = ports::stand_in(target.clone(), 0).unwrap();
        assert_eq!(ports::stand_in(target, 0).unwrap(), url);
        let port = url::Url::parse(&url).unwrap().port().unwrap();
        assert!(preview::tunnelled_loopback(&url));
        assert!(preview::tunnelled_loopback(&format!(
            "http://127.0.0.1:{port}/app"
        )));
        assert!(!preview::tunnelled_loopback(&format!(
            "https://localhost:{port}/"
        )));
        assert!(!preview::tunnelled_loopback(&format!(
            "http://other.localhost:{port}/"
        )));
        let mut browser = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        browser
            .write_all(format!("GET / HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let Some(Command::Send(bytes)) = commands.recv().await else {
            panic!("no port dial")
        };
        let dial: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(dial["t"], "req", "{dial}");
        assert_eq!(dial["method"], "host.portTunnel.connect");
        assert_eq!(sent(&mut commands)["method"], "host.portTunnel.send");
        let data = json!({"conn":dial["params"]["conn"],"kind":"data","data":"T0s="});
        frame(
            link + 1,
            "host.portTunnel",
            json!({"conn":data["conn"],"kind":"close"}),
        );
        frame(link, "host.portTunnel", data);
        let mut bytes = [0; 2];
        browser.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"OK");
        client.dropped(link, Reason::Closed);
        assert!(!preview::tunnelled_loopback(&url));
        assert_eq!(browser.read(&mut bytes).await.unwrap(), 0);
        assert_eq!(
            told_now(&mut heard)
                .into_iter()
                .filter(|(kind, _)| kind == "remotebytes.relay")
                .collect::<Vec<_>>(),
            vec![(
                "remotebytes.relay".into(),
                json!({"socket":socket,"kind":"close","lost":true})
            )]
        );
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn numbers_its_requests_and_answers_each_from_its_own_links_reply() {
        let (client, mut commands, dir) = online_client("answers");
        let first = client.request("tab.open", json!({"rtab": "r1"}), None);
        let second = client.request("tab.read", json!({}), None);
        let (one, two) = (sent(&mut commands), sent(&mut commands));
        assert_eq!(
            (
                one["t"].as_str(),
                one["method"].as_str(),
                one["params"]["rtab"].as_str()
            ),
            (Some("req"), Some("tab.open"), Some("r1"))
        );
        assert_eq!(
            one["epoch"], two["epoch"],
            "one epoch for the client's life"
        );
        assert_eq!(one["epoch"].as_str().map(str::len), Some(36));
        assert_ne!(one["id"], two["id"]);
        // Another link's reply with the same id answers nothing, and main never reads it.
        assert!(
            client.route(
                2,
                "res",
                json!({"t": "res", "id": one["id"], "ok": true, "result": 9})
                    .to_string()
                    .as_bytes()
            )
        );
        assert!(client.route(1, "res", json!({"t": "res", "id": two["id"], "ok": false,
            "error": {"code": "busy", "message": "held", "holder": {"device": "d", "rtab": "r9", "name": "Desk"}}}).to_string().as_bytes()));
        assert!(
            client.route(
                1,
                "res",
                json!({"t": "res", "id": one["id"], "ok": true, "result": {"cwd": "/a"}})
                    .to_string()
                    .as_bytes()
            )
        );
        assert_eq!(first.await.unwrap(), json!({"cwd": "/a"}));
        let refused = second.await.unwrap_err();
        assert_eq!(
            (refused.code.as_str(), refused.message.as_str()),
            ("busy", "held")
        );
        assert!(
            refused.holder.is_some(),
            "the holder travels with the refusal"
        );
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn schedule_changes_precede_the_next_reply_and_each_id_checks_its_own_shape() {
        let (client, mut commands, dir, mut heard) = online_client_told("schedule-order");
        client.request_for_main(11, "host.schedules.create", json!({}), None);
        client.request_for_main(12, "host.schedules.command", json!({}), None);
        let log = client.request("host.schedules.log", json!({}), None);
        let (create, command, read) = (
            sent(&mut commands),
            sent(&mut commands),
            sent(&mut commands),
        );
        let _ = told_now(&mut heard);
        let state = json!({"paused":false,"schedules":[],"runs":[],"nextRuns":{}});
        let change =
            |data: Value| json!({"event":notices::SCHEDULES_EVENT,"data":data}).to_string();
        let reply = |request: &Value, result: &Value| {
            json!({"id":request["id"],"ok":true,"result":result}).to_string()
        };
        assert!(client.route(1, "evt", change(json!({"paused":"bad"})).as_bytes()));
        assert!(client.route(1, "evt", change(state.clone()).as_bytes()));
        assert!(client.route(2, "res", reply(&command, &Value::Null).as_bytes()));
        assert!(client.route(1, "res", reply(&command, &state).as_bytes()));
        assert!(client.route(1, "res", reply(&create, &state).as_bytes()));
        assert!(client.route(1, "res", reply(&read, &state).as_bytes()));
        let messages = told_now(&mut heard);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].0, "remote.client.notice");
        assert_eq!(messages[0].1["data"], state);
        assert_eq!(messages[1].1["call"], 12);
        assert_eq!(messages[1].1["answer"]["result"], state);
        assert_eq!(messages[2].1["call"], 11);
        assert_eq!(messages[2].1["answer"]["error"]["code"], "protocol");
        assert_eq!(log.await.unwrap_err().code, "protocol");
        client.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn keeps_every_event_from_main_and_hands_it_other_frames() {
        let (client, _commands, dir) = online_client("route");
        let event = |name: &str| json!({"t": "evt", "event": name, "data": {}}).to_string();
        assert!(client.route(1, "evt", event("host.sessions").as_bytes()));
        assert!(client.route(1, "evt", b"{"));
        assert!(client.route(1, "evt", event(TAB_EVENT).as_bytes()));
        // The host's names are the core's even outside a devices instance, where nothing takes them.
        assert!(client.route(1, "evt", event(HOST_NAME_EVENT).as_bytes()));
        assert!(client.route(1, "evt", event(DEVICE_RENAME_EVENT).as_bytes()));
        assert!(!client.route(1, "req", b"{}"));
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn tells_main_the_hosts_notices_checked_and_a_summary_change_only_on_the_version_it_holds()
     {
        use super::super::notices::{MODEL_WAIT_EVENT, SESSION_LINKS_EVENT};
        let (client, mut commands, dir, mut heard) = online_client_told("notices");
        let event =
            |name: &str, data: Value| json!({"t": "evt", "event": name, "data": data}).to_string();
        let notices = |heard: &mut Told| -> Vec<Value> {
            told_now(heard)
                .into_iter()
                .filter(|(name, _)| name == "remote.client.notice")
                .map(|(_, data)| data)
                .collect()
        };
        let counts = event(MODEL_WAIT_EVENT, json!({"counts": {"anthropic": 2}}));
        assert!(client.route(1, "evt", counts.as_bytes()));
        let bad = event(MODEL_WAIT_EVENT, json!({"counts": {"anthropic": -2}}));
        assert!(
            client.route(1, "evt", bad.as_bytes()),
            "taken off the link, told nothing"
        );
        assert!(client.route(1, "evt", event(SESSION_LINKS_EVENT, json!({})).as_bytes()));
        let told = notices(&mut heard);
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!(told[0]["kind"], json!("modelWait"));
        assert_eq!(told[0]["data"]["counts"]["anthropic"], json!(2));
        assert_eq!(told[0]["client"], json!(client.id));
        assert_eq!(told[1]["kind"], json!("sessionLinks"));

        // A push before any set is held is read whole, and only the whole set is told.
        let push = event(
            SUMMARIES_EVENT,
            json!({"base": "e.1", "version": "e.2", "set": [], "remove": []}),
        );
        assert!(client.route(1, "evt", push.as_bytes()));
        let read = sent(&mut commands);
        assert_eq!(read["method"], json!(SUMMARIES_METHOD));
        assert!(notices(&mut heard).is_empty());
        let whole = json!({"version": "e.2", "sessions": []});
        let answer = json!({"t": "res", "id": read["id"], "ok": true, "result": whole});
        assert!(client.route(1, "res", answer.to_string().as_bytes()));
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        let told = notices(&mut heard);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["data"], whole);
        let next = event(
            SUMMARIES_EVENT,
            json!({"base": "e.2", "version": "e.3", "set": [], "remove": ["/a"]}),
        );
        assert!(client.route(1, "evt", next.as_bytes()));
        assert_eq!(notices(&mut heard)[0]["data"]["version"], json!("e.3"));
        // Another link's push changes nothing, and the version held goes with the link.
        assert!(client.route(2, "evt", next.as_bytes()));
        assert!(notices(&mut heard).is_empty());
        client.close();
        assert!(client.inner().summaries == Summaries::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn keeps_what_the_host_tells_of_itself_while_its_link_is_up() {
        use super::super::host_view::{MOBILE_WEB_LINK_EVENT, REMOTE_OPENED_EVENT};
        let (client, _commands, dir, mut heard) = online_client_told("view");
        let me = client.identity.device_id.clone();
        let event =
            |name: &str, data: Value| json!({"t": "evt", "event": name, "data": data}).to_string();
        let tab = json!({
            "tabId": "t1", "device": me, "sessionPath": "/s.jsonl", "cwd": "/w", "kind": "agent",
            "openedBySession": "/o.jsonl", "status": "idle",
        });
        let opened = event(REMOTE_OPENED_EVENT, json!({"tabs": [tab]}));
        assert!(client.route(1, "evt", opened.as_bytes()));
        let url = "https://studio.tail1234.ts.net:8443";
        let web = event(MOBILE_WEB_LINK_EVENT, json!({"url": url}));
        assert!(client.route(1, "evt", web.as_bytes()));
        // Another link's word, and the same address again, tell nothing.
        let stale = event(MOBILE_WEB_LINK_EVENT, json!({"url": null}));
        assert!(client.route(2, "evt", stale.as_bytes()));
        assert!(client.route(1, "evt", web.as_bytes()));
        let states = told_now(&mut heard);
        assert_eq!(states.len(), 2, "{states:?}");
        let last = &states[1].1;
        assert_eq!(last["view"]["remoteOpened"][0]["here"], json!(true));
        assert_eq!(last["view"]["webUrl"], json!(url));
        client.close();
        let offline = told_now(&mut heard);
        assert!(told(&offline[0], "offline"), "{offline:?}");
        assert_eq!(offline[0].1["view"]["remoteOpened"], Value::Null);
        assert_eq!(offline[0].1["view"]["webUrl"], Value::Null);
        assert!(
            client.inner().view.web_url.is_none(),
            "emptied with the link"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rejects_its_requests_offline_when_the_link_ends_and_refuses_new_ones() {
        let (client, mut commands, dir) = online_client("offline");
        let waiting = client.request("tab.read", json!({}), None);
        let _ = sent(&mut commands);
        // A stale link's end leaves the current link's requests waiting.
        client.drop_requests(
            Some(2),
            &LinkError::new("remote_offline", "studio went offline"),
        );
        assert!(client.requests().pending.len() == 1);
        client.drop_requests(
            Some(1),
            &LinkError::new("remote_offline", "studio went offline"),
        );
        let dropped = waiting.await.unwrap_err();
        assert_eq!(
            (dropped.code.as_str(), dropped.message.as_str()),
            ("remote_offline", "studio went offline")
        );
        client.inner().state = LinkState::Offline;
        let refused = client
            .request("tab.read", json!({}), None)
            .await
            .unwrap_err();
        assert_eq!(
            (refused.code.as_str(), refused.message.as_str()),
            ("remote_offline", "studio is offline")
        );
        assert!(
            commands.try_recv().is_err(),
            "nothing goes out on a link that is down"
        );
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn refuses_an_oversized_request_before_it_leaves() {
        let (client, mut commands, dir) = online_client("large");
        let huge = "x".repeat(MAX_FRAME_BYTES);
        let refused = client
            .request("tab.prompt", json!({"text": huge}), None)
            .await
            .unwrap_err();
        assert_eq!(refused.code, "too_large");
        assert!(commands.try_recv().is_err());
        assert!(client.requests().pending.is_empty());
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dropping_a_request_cancels_only_its_unanswered_read_even_before_first_poll() {
        let (client, mut commands, dir) = online_client("cancel-read");
        let kept = client.request("sessions.list", json!({}), None);
        let list = sent(&mut commands);
        for polled in [false, true] {
            let mut read = client.request("sessions.search", json!({}), None);
            let search = sent(&mut commands);
            if polled {
                assert!(futures_util::poll!(&mut read).is_pending());
            }
            drop(read);
            assert_eq!(client.requests().pending.len(), 1);
            assert_eq!(sent(&mut commands), json!({"t":"cancel","id":search["id"]}));
            answer_request(&client, &search, &json!([]));
        }
        answer_request(&client, &list, &json!(["kept"]));
        assert_eq!(kept.await.unwrap(), json!(["kept"]));
        assert!(client.requests().pending.is_empty());
        assert!(commands.try_recv().is_err());
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn times_a_request_out_and_tells_the_host_to_stop_it() {
        let _serial = clock::TEST_CLOCK.lock().await;
        clock::set_manual(10_000);
        let (client, mut commands, dir) = online_client("timeout");
        let waiting = tokio::spawn(client.request("tab.read", json!({}), Some(5_000)));
        let request = sent(&mut commands);
        tokio::task::yield_now().await;
        clock::advance(4_999).await;
        assert!(!waiting.is_finished());
        clock::advance(1).await;
        let failed = waiting.await.unwrap().unwrap_err();
        clock::set_real();
        assert_eq!(
            (failed.code.as_str(), failed.message.as_str()),
            ("timeout", "tab.read timed out after 5000 ms")
        );
        assert_eq!(
            sent(&mut commands),
            json!({"t": "cancel", "id": request["id"]})
        );
        assert!(client.requests().pending.is_empty());
        client.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The event and data of each frame the client sends, in order.
    async fn next(read: &mut mpsc::UnboundedReceiver<crate::wire::Frame>) -> (String, Value) {
        let frame = read.recv().await.expect("the client is alive");
        let value: Value = serde_json::from_slice(frame.parts().0).unwrap();
        (
            value["event"].as_str().unwrap().to_owned(),
            value["data"].clone(),
        )
    }

    fn told(frame: &(String, Value), state: &str) -> bool {
        frame.0 == "remote.client.state" && frame.1["state"] == state
    }

    #[tokio::test]
    async fn a_link_closed_immediately_after_hello_goes_offline_and_reconnects() {
        use crate::remote::{link_ended, link_runs, test_link_end};

        let _serial = clock::TEST_CLOCK.lock().await;
        let (client, dir, mut events) = idle_client("early-close");
        clock::set_manual(10_000);
        client.inner().running = true;
        let end = |id| {
            test_link_end(id);
            link_ended(id, Reason::Closed);
        };
        // The socket task can read EOF on another thread before its caller resumes.
        let (link, _first_queue) = wire::channel();
        let first = client.attach_with(json!({}), "loopback", link, end);
        let offline = client.settings_view()["state"] == "offline"
            && client.current_link().is_none()
            && !link_runs(first);
        clock::advance(RECONNECT_MIN_MS).await;
        let retrying = client.settings_view()["state"] == "connecting";
        let (link, _second_queue) = wire::channel();
        let second = client.attach_with(json!({}), "loopback", link, |_| {});
        client.dropped(first, Reason::Closed);
        let recovered = client.current_link() == Some(second) && link_runs(second);
        let states: Vec<_> = told_now(&mut events)
            .into_iter()
            .filter(|(event, _)| event == "remote.client.state")
            .map(|(_, data)| data["view"]["state"].clone())
            .collect();
        client.close();
        end(second);
        clock::set_real();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(offline, "a link that ended during attach stayed online");
        assert!(retrying && recovered);
        assert_eq!(states, ["online", "offline", "connecting", "online"]);
    }

    /// Main hears `offline` and moves the test clock by the backoff at once (`transport.test.ts`): the retry must
    /// already be armed then, or the advance passes it and that attempt never runs (release run 45631785852).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_attempt_arms_its_retry_before_it_tells_offline() {
        let _serial = clock::TEST_CLOCK.lock().await;
        clock::set_real();
        let dir = std::env::temp_dir().join(format!("momo-client-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (frames, mut read) = mpsc::unbounded_channel();
        let release = Arc::new(Notify::new());
        let mut host = Map::new();
        host.insert("deviceId".into(), "studio".into());
        let client = Client::new(ClientOptions {
            events: crate::server::test_events(&frames),
            identity: Arc::new(crate::remote::identity::load_or_create(&dir).unwrap()),
            host,
            name: "laptop".into(),
            app_version: "0.0.0".into(),
            capabilities: Map::new(),
            liveness: Liveness::default(),
            store: None,
            addresses: Box::new(Held(Arc::clone(&release))),
            devices: None,
        });
        clock::set_manual(10_000);
        client.connect();
        // Arming a retry takes the clock: held, an attempt that tells `offline` only after arming tells nothing yet.
        let held = clock::hold();
        release.notify_one();
        let early = tokio::time::timeout(Duration::from_millis(500), async {
            loop {
                if told(&next(&mut read).await, "offline") {
                    return;
                }
            }
        })
        .await
        .is_ok();
        drop(held);
        if !early {
            while !told(&next(&mut read).await, "offline") {}
        }
        clock::advance(RECONNECT_MIN_MS).await;
        let retried = client.inner().outage.as_ref().map(|outage| outage.attempts);
        client.close();
        release.notify_one();
        clock::set_real();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!early, "offline was told before its retry was armed");
        assert_eq!(
            retried,
            Some(2),
            "the backoff advance after offline ran no attempt"
        );
    }
}
