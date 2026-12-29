//! Computer sharing's devices (native-rust ledger R5; was `src/main/remote/devices.ts`' `RemoteDevices` with the
//! decisions of `host-server.ts` and `client.ts`): one instance per main (`remote.devices.open`; a test runs two
//! computers' mains in one process). It keeps the device records (`remote-peers.json`) and the host records
//! (`remote-hosts.json`), reads Tailscale (the 15 s poll, the 5 s scan while a view shows the tailnet's computers,
//! the probes), listens as a host on this computer's tailnet addresses and rebinds when they change, decides who may
//! connect (`gate`) and which device a node holds (`bind`), keeps each known host's link up (`client.rs`), matches
//! code-paired hosts to nodes once, forgets code-paired devices after the grace period and holds the host's
//! keep-awake policy. The gate reads Mobile web's policy and opens desktop approvals directly. Main still supplies
//! each device link's hello (`remote.ask` `open`) and the requests and
//! events a link does not handle itself (see `routes`). Main mirrors the records from `remote.devices.state` for its synchronous readers; a device's
//! limits and counts are the quota's (`remote/quota.rs`), written through the same store.

pub mod client;
pub mod commands;
pub mod gate;
pub mod home_binding;
pub mod host_call;
pub mod host_machine;
pub mod host_view;
pub mod machine;
pub mod naming;
pub mod notices;
mod order;
pub mod preview;
pub mod routes;
mod schedules;
pub mod section_order;
mod settings_state;
mod shape;
pub mod tab;
pub mod tabs;

pub use gate::HomeRepoGrant;

use momo_base::relock::Relock;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio::task::AbortHandle;

use super::address;
use super::dial;
use super::handshake::{Failure, Probe};
use super::host::{self, ListenParams};
use super::identity::Identity;
use super::link::Liveness;
use super::store::{self, Kind, Store};
use super::tailnet;
use crate::clock;
use crate::server::{Call, Events, Fault, PushCall, Registry, Reply};
use client::{Addresses, Client, ClientOptions, Stored};
use naming::HOST_ENABLED_KEY;

/// Tailscale's side is read this often.
pub const TAILNET_POLL_MS: u64 = 15_000;
/// The poll takes the CLI's last `status --json` run when it is younger than this: with Mobile web on, its own 15 s
/// tick has always just run it, so the two loops cost one run (`tailnet::phase_within`, #757). Shorter than the poll
/// period, so a poll never takes the run of the poll before it.
const POLL_REUSE_MS: u64 = TAILNET_POLL_MS - 1_000;
/// The tailnet's computers are probed this often while a view shows them.
pub const TAILNET_SCAN_MS: u64 = 5_000;
const PROBE_CONCURRENCY: usize = 8;
/// A device paired by code that never connected again is forgotten this long after the switch to Tailscale.
pub const LEGACY_PEER_GRACE_MS: u64 = 30 * 24 * 60 * 60_000;
/// A rebind still running this long is logged once (`rebind-slow`).
const REBIND_SLOW_MS: u64 = 2_000;

/// Where an instance reads Tailscale: its own cached reads (`tailnet.rs`), or main's answers (devices.test's rig).
#[derive(Clone, Copy)]
enum Source {
    Core(u64),
    Main,
}

#[derive(Default)]
struct HostRole {
    /// Started (sharing on) and not stopped.
    running: bool,
    /// The tailnet addresses it was asked to listen on.
    bound: Vec<String>,
    /// Those it listens on now.
    listening: Vec<String>,
    port: Option<u32>,
    listen_error: Option<Value>,
    /// What the last `listening`/`not-listening` line said.
    logged: Option<String>,
    /// Authenticated links in hello order, so the newest live connection supplies its version.
    links: Vec<PeerLink>,
    /// Connections in their handshake: link → when taken in, and the device record bound.
    arriving: HashMap<u64, (u64, Option<Map<String, Value>>)>,
}

struct PeerLink {
    id: u64,
    item_pin: Option<gate::ItemPin>,
    device: String,
    version: String,
    session_lists: bool,
}

impl HostRole {
    fn peer(&self, link: u64) -> Option<String> {
        self.links
            .iter()
            .find(|peer| peer.id == link)
            .map(|peer| peer.device.clone())
    }
    /// The `host:port` addresses it listens on now.
    fn addresses(&self) -> Vec<String> {
        match self.port {
            Some(port) => self
                .listening
                .iter()
                .map(|host| address::format(host, port))
                .collect(),
            None => Vec::new(),
        }
    }
}

struct Inner {
    /// This computer's one device name (`naming`): the stored one, else its tailnet name, else its host name.
    name: String,
    /// Pref `remote.deviceName`, as stored.
    stored_name: Option<String>,
    /// Pref `remote.forgottenHosts`: the code-paired hosts the migration did not find, until the person read it.
    forgotten: Vec<String>,
    loopback: bool,
    keep_awake_enabled: bool,
    running_peers: HashSet<String>,
    /// Pref `remote.hostEnabled`: the host starts from it at launch and after a core exit.
    host_enabled: bool,
    migrated_at: Option<f64>,
    disposed: bool,
    phase: &'static str,
    tailnet_name: Option<String>,
    host: HostRole,
    clients: HashMap<String, Arc<Client>>,
    /// Where each node's host answered last (`ip:port`).
    found: HashMap<String, String>,
    /// Whether each known host's node was online in the last poll.
    node_online: HashMap<String, bool>,
    computers: Vec<Map<String, Value>>,
    /// The tailnet's computers as last pushed (`push_computers`).
    computers_told: Option<Vec<Map<String, Value>>>,
    /// The state as last pushed (`tell`), and the peers' quota ledgers and day the poll last pushed with
    /// (`tell_changed`).
    told: Option<Value>,
    told_usage: Option<super::quota::UsageStamp>,
    watchers: HashSet<i64>,
    poll_timer: Option<AbortHandle>,
    scan_timer: Option<AbortHandle>,
}

pub struct Devices {
    desktop: std::sync::OnceLock<routes::Desktop>,
    home_binding: home_binding::State,
    roles: home_binding::State,
    owner_nodes: Mutex<HashMap<String, String>>,
    pub id: u64,
    events: Events,
    identity: Arc<Identity>,
    app_version: String,
    port: Option<u32>,
    port_setting: Option<String>,
    refuse: HashMap<String, String>,
    liveness: Option<Liveness>,
    traffic: bool,
    traffic_ms: Option<u64>,
    /// Main's `prefs.json`, where this computer's name and the forgotten hosts are kept (`naming`).
    prefs_file: Option<String>,
    /// The computer's host name without `.local`: its name while it has neither a stored nor a tailnet one.
    host_name: String,
    /// Serialize first-contact commits, launching pinned clients and draining a removed host's feed.
    paired_hosts_change: tokio::sync::Mutex<()>,
    source: Source,
    native_access: bool,
    #[cfg(any(test, feature = "test-support"))]
    item_policy: Mutex<Option<(Vec<String>, bool)>>,
    keep_awake: Option<u64>,
    peers: Arc<Mutex<Store>>,
    hosts: Arc<Mutex<Store>>,
    /// Main's `userData`: where Mobile web's blocks are kept too (`commands::block`).
    user_data: PathBuf,
    /// `<userData>/sidebar-device-order.json`, where the order's ranks are kept (`section_order`).
    order_file: String,
    order: Mutex<order::Order>,
    order_write: tokio::sync::Mutex<()>,
    /// The codes `isIpcErrorCode` knows (`IPC_ERROR_CODES`, ipc-error-codes.ts), handed in by main: a host's failure
    /// with one of them reaches a window with its code (`host_call`).
    known_codes: Arc<HashSet<String>>,
    inner: Mutex<Inner>,
    /// One rebind, migration and scan pass at a time; a call during one waits for it (false: none running).
    binding: Pass,
    /// Serialize the switch, its restoration and disposal so that an earlier stop cannot close a later listener.
    host_change: tokio::sync::Mutex<()>,
    migrating: Pass,
    scanning: Pass,
    me: Weak<Devices>,
}

/// One pass at a time: a caller that finds one running waits for it instead of starting another.
#[derive(Default)]
struct Pass(Mutex<Option<watch::Receiver<bool>>>);

impl Pass {
    /// Runs `pass` unless one is running, which is waited for instead.
    async fn run<F: Future<Output = ()>>(&self, pass: impl FnOnce() -> F) {
        let waiting = {
            let mut running = self.0.relock();
            if let Some(receiver) = running.as_ref() {
                Err(receiver.clone())
            } else {
                let (sender, receiver) = watch::channel(false);
                *running = Some(receiver);
                Ok(sender)
            }
        };
        match waiting {
            Ok(sender) => {
                // However the pass ends (done, or dropped: a watch that stopped aborts its timer mid-scan, a request
                // is cancelled), the next caller runs a new one and whoever waited on this one goes on.
                let _ended = Ended { pass: self, sender };
                pass().await;
            }
            Err(mut receiver) => {
                let _ = receiver.wait_for(|done| *done).await;
            }
        }
    }

    async fn wait(&self) {
        let waiting = self.0.relock().clone();
        if let Some(mut receiver) = waiting {
            let _ = receiver.wait_for(|done| *done).await;
        }
    }
}

/// Ends a running pass when dropped: its slot is free again and its waiters are told.
struct Ended<'a> {
    pass: &'a Pass,
    sender: watch::Sender<bool>,
}

impl Drop for Ended<'_> {
    fn drop(&mut self) {
        *self.pass.0.relock() = None;
        let _ = self.sender.send(true);
    }
}

static INSTANCES: LazyLock<Mutex<HashMap<u64, Arc<Devices>>>> = LazyLock::new(Mutex::default);
static CLIENTS: LazyLock<Mutex<HashMap<u64, Arc<Client>>>> = LazyLock::new(Mutex::default);
/// Listens run one at a time in the order asked, as node's binds did (a test's two computers start together).
static LISTENS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Client `id` (`remote.client.open`'s number), while it is open.
pub fn client_of(id: u64) -> Option<Arc<Client>> {
    CLIENTS.relock().get(&id).cloned()
}

pub fn instance(id: u64) -> Option<Arc<Devices>> {
    INSTANCES.relock().get(&id).cloned()
}

/// Tells the paired device on `link` one notice, whichever instance its link is; false when it is gone.
pub fn announce_link(link: u64, event: &str, data: &serde_json::Value) -> bool {
    let instances: Vec<_> = INSTANCES.relock().values().cloned().collect();
    let to = |_: &str, id: u64| id == link;
    instances
        .iter()
        .any(|devices| devices.announce_links(to, event, data.clone()) > 0)
}

/// Memory sync needs the local identity and live links of its own profile and connection.
/// Take a snapshot before locking clients, in the order the links were added to the desktop.
pub fn online_hosts(events: &Events, user_data: &std::path::Path) -> Option<(String, Vec<String>)> {
    let devices = INSTANCES
        .relock()
        .values()
        .filter(|d| d.user_data == user_data && d.events.same_output(events))
        .max_by_key(|d| d.id)
        .cloned()?;
    let mut clients: Vec<_> = {
        let inner = devices.inner();
        if inner.disposed {
            return None;
        }
        inner.clients.values().cloned().collect()
    };
    clients.sort_unstable_by_key(|client| client.id);
    let online = clients
        .into_iter()
        .filter(|client| client.state() == client::LinkState::Online)
        .map(|client| client.device_id.clone())
        .collect();
    Some((devices.identity.device_id.clone(), online))
}

/// Host turns include the disconnected peer's grace period. While an enabled host is being restored,
/// its first configure push has not necessarily replayed the running peers yet.
pub fn host_restart_busy() -> Option<bool> {
    let devices = INSTANCES.relock();
    let mut ready = !devices.is_empty();
    for device in devices.values() {
        let state = device.inner();
        if !state.running_peers.is_empty() {
            return Some(true);
        }
        ready &= !state.host_enabled || state.host.running;
    }
    ready.then_some(false)
}

fn instance_or_fault(id: u64) -> Result<Arc<Devices>, Fault> {
    instance(id).ok_or_else(|| Fault::new("no_devices", "No such devices instance"))
}

fn text(record: &Map<String, Value>, key: &str) -> Option<String> {
    record.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn is_ip(text: &str) -> bool {
    text.parse::<std::net::IpAddr>().is_ok()
}

impl Devices {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.relock()
    }

    fn this(&self) -> Arc<Devices> {
        self.me
            .upgrade()
            .expect("an instance is held while it runs")
    }

    pub fn name(&self) -> String {
        self.inner().name.clone()
    }

    fn log(&self, event: &str, details: Value) {
        self.events.send(
            "remote.log",
            &json!({"host": self.id, "event": event, "details": details}),
        );
    }

    async fn status(&self) -> Option<Value> {
        match self.source {
            Source::Core(tailnet) => tailnet::status(tailnet, None).await,
            Source::Main => super::ask(
                &self.events,
                "tailnet",
                json!({"devices": self.id, "op": "status"}),
            )
            .await
            .filter(Value::is_object),
        }
    }

    /// Tailscale's phase, from a `status --json` run of the CLI up to `reuse_ms` old (the poll's, `POLL_REUSE_MS`).
    async fn phase(&self, reuse_ms: u64) -> String {
        match self.source {
            Source::Core(tailnet) => {
                tailnet::phase_within(tailnet, None, reuse_ms.max(tailnet::STATUS_CACHE_MS))
                    .await
                    .to_owned()
            }
            Source::Main => super::ask(
                &self.events,
                "tailnet",
                json!({"devices": self.id, "op": "phase"}),
            )
            .await
            .and_then(|phase| phase.as_str().map(str::to_owned))
            .unwrap_or_else(|| "not-running".into()),
        }
    }

    async fn whois(&self, ip: &str) -> Option<Value> {
        match self.source {
            Source::Core(tailnet) => tailnet::whois(tailnet, ip, None).await,
            Source::Main => super::ask(
                &self.events,
                "tailnet",
                json!({"devices": self.id, "op": "whois", "ip": ip}),
            )
            .await
            .filter(Value::is_object),
        }
    }

    /// What main mirrors, after every change.
    fn tell(&self) {
        let snapshot = self.snapshot();
        self.events.send("remote.devices.state", &snapshot);
        self.inner().told = Some(snapshot);
    }

    /// The poll's push: only when the state, a peer's quota ledger or the day it counts changed since the last push.
    /// Each push has every window re-read the peers' ledgers (`remote:state`), which a quiet tailnet had done every
    /// 15 s (#757). A ledger is rewritten by every reservation, refund and recorded reply, so its usage still shows
    /// by the next poll.
    fn tell_changed(&self) -> bool {
        let snapshot = self.snapshot();
        let peers = self.peers.relock().list();
        let usage = super::quota::peer_usage_stamp(&self.user_data, &peers);
        {
            let mut inner = self.inner();
            if inner.told.as_ref() == Some(&snapshot) && inner.told_usage.as_ref() == Some(&usage) {
                return false;
            }
            inner.told_usage = Some(usage);
        }
        self.events.send("remote.devices.state", &snapshot);
        self.inner().told = Some(snapshot);
        true
    }

    fn snapshot(&self) -> Value {
        let peers = self.peers.relock().list();
        let hosts = self.hosts.relock().list();
        let order = self.order.relock().view(&host_ids(&hosts));
        let inner = self.inner();
        let host_state = settings_state::host_state(&inner, &peers, self.keep_awake);
        json!({
                "devices": self.id,
                "phase": inner.phase,
                "tailnetName": inner.tailnet_name,
                "host": host_state,
                "peers": peers,
                "hosts": hosts,
                "deviceSectionOrder": order,
                "name": inner.name,
                "forgotten": inner.forgotten,
                "hostEnabled": inner.host_enabled,
        })
    }

    /// The host's keep-awake follows sharing, General's switch, its device links and its devices' running turns.
    fn keep_awake(&self) {
        let Some(policy) = self.keep_awake else {
            return;
        };
        let input = {
            let inner = self.inner();
            crate::keepawake::Input {
                enabled: !inner.disposed && inner.host.running && inner.keep_awake_enabled,
                connected: !inner.host.links.is_empty(),
                running: !inner.running_peers.is_empty(),
            }
        };
        crate::keepawake::update(policy, input);
    }

    // ---- the poll -------------------------------------------------------------------------------------------

    /// Read Tailscale's side: phase, this computer's login, the host's addresses, the code-paired hosts.
    async fn poll(&self) {
        if self.inner().disposed {
            return;
        }
        let phase = self.phase(POLL_REUSE_MS).await;
        let status = if phase == "ready" {
            self.status().await
        } else {
            None
        };
        self.update_owner_nodes(status.as_ref());
        if let Some(status) = &status {
            if let Some(login) = status.get("login").and_then(Value::as_str) {
                self.events.send(
                    "remote.devices.adoptLogin",
                    &json!({"devices": self.id, "login": login}),
                );
            }
            if let Some(name) = status.get("selfName").and_then(Value::as_str) {
                self.inner().tailnet_name = Some(name.to_owned());
                self.renamed();
            }
            let this = self.this();
            let status = status.clone();
            self.migrating
                .run(|| async move { this.migrate(&status).await })
                .await;
        }
        if let Some(status) = &status {
            self.wake_returned_hosts(status);
        }
        self.rebind().await;
        let phase = phase_name(&phase);
        let changed = {
            let mut inner = self.inner();
            let changed = inner.phase != phase;
            inner.phase = phase;
            changed
        };
        // Back on the tailnet: known hosts are reachable at their nodes again.
        if changed && phase == "ready" {
            self.wake("tailnet");
        }
        self.tell_changed();
    }

    /// A host whose node was offline in the last poll and is online now: its link checks or retries at once.
    fn wake_returned_hosts(&self, status: &Value) {
        let peers = status.get("peers").and_then(Value::as_array);
        let hosts = self.hosts.relock().list();
        for host in hosts {
            let (Some(device), Some(node)) = (text(&host, "deviceId"), text(&host, "nodeId"))
            else {
                continue;
            };
            let online = peers.is_some_and(|peers| {
                peers.iter().any(|peer| {
                    peer.get("nodeId").and_then(Value::as_str) == Some(&node)
                        && peer.get("online") == Some(&Value::Bool(true))
                })
            });
            let client = {
                let mut inner = self.inner();
                let was = inner.node_online.insert(node, online);
                (online && was == Some(false))
                    .then(|| inner.clients.get(&device).cloned())
                    .flatten()
            };
            if let Some(client) = client {
                client.wake("tailnet");
            }
        }
    }

    /// Hosts an older release paired by code have no node: each is matched to a node once (stored address among the
    /// node's tailnet addresses, then among its endpoints, then its announced name), the rest forgotten.
    async fn migrate(&self, status: &Value) {
        if self.inner().migrated_at.is_some() {
            return;
        }
        let candidates: Vec<&Value> = status
            .get("peers")
            .and_then(Value::as_array)
            .map(|peers| {
                peers
                    .iter()
                    .filter(|peer| peer.get("login").is_some_and(|login| !login.is_null()))
                    .collect()
            })
            .unwrap_or_default();
        let has = |peer: &Value, key: &str, stored: &HashSet<String>| {
            client::strings(peer.get(key))
                .iter()
                .any(|item| stored.contains(item))
        };
        let lower = |text: &str| crate::fs::order::js_trim(text).to_lowercase();
        let mut forgotten = Vec::new();
        let mut removed = Vec::new();
        let hosts = self.hosts.relock().list();
        for host in hosts {
            if host.get("nodeId").is_some_and(|node| !node.is_null()) {
                continue;
            }
            let Some(device) = text(&host, "deviceId") else {
                continue;
            };
            let stored: HashSet<String> = client::strings(host.get("addresses"))
                .iter()
                .filter_map(|text| {
                    address::parse(text, address::DEFAULT_REMOTE_PORT).map(|target| target.host)
                })
                .collect();
            let name = lower(&text(&host, "name").unwrap_or_default());
            let node = candidates
                .iter()
                .find(|peer| has(peer, "ips", &stored))
                .or_else(|| {
                    candidates
                        .iter()
                        .find(|peer| has(peer, "endpoints", &stored))
                })
                .or_else(|| {
                    candidates.iter().find(|peer| {
                        lower(peer.get("name").and_then(Value::as_str).unwrap_or_default()) == name
                    })
                });
            if let Some(node) = node {
                // Its stored addresses (LAN, old ports) are of no use any more: the node's tailnet address is.
                let _ = self.hosts.relock().update(
                    &device,
                    vec![
                        (
                            "nodeId".into(),
                            Some(node.get("nodeId").cloned().unwrap_or(Value::Null)),
                        ),
                        ("addresses".into(), Some(json!([]))),
                    ],
                );
                let client = self.inner().clients.get(&device).cloned();
                if let Some(client) = client {
                    client.connect();
                }
                continue;
            }
            self.unlink(&device);
            let _ = self.hosts.relock().remove(&device);
            forgotten.push(text(&host, "name").unwrap_or_default());
            removed.push(device);
        }
        let at = clock::now_ms();
        self.migrated(at, forgotten.clone());
        self.events.send(
            "remote.devices.migrated",
            &json!({"devices": self.id, "at": at, "forgotten": forgotten, "removed": removed}),
        );
    }

    /// A device an older release paired by code that never connected over Tailscale goes after the grace period.
    fn forget_stale_legacy_peers(&self) {
        let Some(migrated_at) = self.inner().migrated_at else {
            return;
        };
        if (clock::now_ms() as f64) - migrated_at < LEGACY_PEER_GRACE_MS as f64 {
            return;
        }
        let mut peers = self.peers.relock();
        for peer in peers.list() {
            if peer.get("nodeId").is_none_or(Value::is_null)
                && let Some(device) = text(&peer, "deviceId")
            {
                let _ = peers.remove(&device);
            }
        }
    }

    fn wake(&self, trigger: &str) {
        let clients: Vec<Arc<Client>> = self.inner().clients.values().cloned().collect();
        for client in clients {
            client.wake(trigger);
        }
    }

    fn unlink(&self, device: &str) {
        let client = self.inner().clients.remove(device);
        if let Some(client) = client {
            CLIENTS.relock().remove(&client.id);
            client.close();
        }
    }

    // ---- the host role --------------------------------------------------------------------------------------

    /// This computer's tailnet addresses: the only ones the host listens on.
    async fn bind_hosts(&self) -> Vec<String> {
        let Some(status) = self.status().await else {
            return Vec::new();
        };
        if status.get("backend").and_then(Value::as_str) != Some("running") {
            return Vec::new();
        }
        let loopback = self.inner().loopback;
        client::strings(status.get("selfIps"))
            .into_iter()
            .filter(|ip| {
                tailnet::is_tailnet_address(ip) || (loopback && (ip == "127.0.0.1" || ip == "::1"))
            })
            .collect()
    }

    /// Apply the person's switch. A failed preference write leaves the listener and its tabs alone.
    pub(super) async fn set_host_enabled(&self, enabled: bool) -> Result<(), Fault> {
        let _change = self.host_change.lock().await;
        if self.inner().disposed {
            return Err(Fault::new("no_devices", "No such devices instance"));
        }
        self.set_pref(HOST_ENABLED_KEY, Value::Bool(enabled))?;
        if enabled {
            self.inner().host_enabled = true;
            // Install main's request adapter before a new listener can give it a device's hello.
            self.tell();
            self.start_host().await;
        } else {
            self.stop_host().await;
            // Main drops its hosted tabs on this transition, after the last connection ended.
            self.inner().host_enabled = false;
            self.tell();
        }
        Ok(())
    }

    /// Restore the saved switch without writing it. A concurrent change owns the same lock.
    async fn restore_host(&self) {
        let _change = self.host_change.lock().await;
        if self.inner().host_enabled {
            self.start_host().await;
        }
    }

    async fn start_host(&self) {
        {
            let mut inner = self.inner();
            if inner.disposed {
                return;
            }
            inner.host.running = true;
        }
        self.rebind().await;
        self.keep_awake();
        self.tell();
    }

    async fn stop_host(&self) {
        {
            let mut inner = self.inner();
            inner.host.running = false;
            inner.running_peers.clear();
        }
        self.binding.wait().await;
        host::stop(self.id, &self.events).await;
        {
            let mut inner = self.inner();
            let role = &mut inner.host;
            role.arriving.clear();
            role.bound.clear();
            role.listening.clear();
            role.port = None;
            role.listen_error = None;
            role.logged = None;
        }
        self.keep_awake();
        self.tell();
    }

    /// Listen on exactly the current tailnet addresses, or try the ports again; concurrent calls share one pass.
    async fn rebind(&self) {
        let this = self.this();
        self.binding
            .run(|| async move { this.rebind_pass().await })
            .await;
    }

    async fn rebind_pass(&self) {
        if !self.inner().host.running {
            return;
        }
        let began = clock::now_ms();
        let this = self.this();
        let slow = clock::after(Duration::from_millis(REBIND_SLOW_MS), move || {
            let links = this.inner().host.links.len();
            this.log("rebind-slow", json!({"links": links}));
        });
        let mut wanted = self.bind_hosts().await;
        wanted.sort();
        wanted.dedup();
        let proceed = {
            let inner = self.inner();
            let role = &inner.host;
            role.running && !(wanted == role.bound && (role.port.is_some() || wanted.is_empty()))
        };
        if proceed {
            self.listen_on(&wanted).await;
            self.log_listen(wanted.len(), clock::now_ms().saturating_sub(began));
            self.tell();
        }
        slow.cancel();
    }

    async fn listen_on(&self, hosts: &[String]) {
        {
            let mut inner = self.inner();
            let role = &mut inner.host;
            role.bound.clear();
            role.listening.clear();
            role.port = None;
            role.listen_error = None;
        }
        let params = ListenParams {
            host: self.id,
            addresses: hosts.to_vec(),
            port: self.port,
            port_setting: self.port_setting.clone(),
            app_version: self.app_version.clone(),
            liveness: self.liveness,
            traffic: self.traffic,
            traffic_ms: self.traffic_ms,
            refuse: self.refuse.clone(),
        };
        let listened = {
            let _turn = LISTENS.lock().await;
            host::listen(params, self.events.clone(), Arc::clone(&self.identity)).await
        };
        let Ok(listened) = listened else {
            return;
        };
        let mut inner = self.inner();
        let role = &mut inner.host;
        role.port = listened.port;
        role.listening = listened.listening;
        role.listen_error = listened.listen_error;
        if role.port.is_some() {
            role.bound = hosts.to_vec();
        }
    }

    /// Where it listens after a rebind that changed it: ports and counts, never an address; once per change.
    fn log_listen(&self, wanted: usize, ms: u64) {
        let (event, details, links) = {
            let mut inner = self.inner();
            let links = inner.host.links.len();
            let (event, details) = match inner.host.port {
                None => ("not-listening", json!({"wanted": wanted})),
                Some(port) => (
                    "listening",
                    json!({"port": port, "addresses": inner.host.listening.len()}),
                ),
            };
            let said = format!("{event} {details}");
            if inner.host.logged.as_deref() == Some(said.as_str()) {
                return;
            }
            inner.host.logged = Some(said);
            (event, details, links)
        };
        let mut details = details;
        details["links"] = links.into();
        details["ms"] = ms.into();
        self.log(event, details);
    }

    // ---- the tailnet's computers ----------------------------------------------------------------------------

    /// Where a node's host answers: the first candidate port that answers a probe, on the node's address.
    async fn probe_node(&self, node: &Value) -> (Option<String>, Probe) {
        let ips = client::strings(node.get("ips"));
        let Some(ip) = ips
            .iter()
            .find(|ip| address::is_ipv4(ip))
            .or_else(|| ips.iter().find(|ip| is_ip(ip)))
        else {
            return (None, Probe::Refused("unreachable".into()));
        };
        let node_id = node
            .get("nodeId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let last = self.inner().found.get(&node_id).cloned();
        let addresses = self.candidates(ip, last.as_deref());
        // This computer itself (a test's two apps on one address) is passed over.
        let (address, probe) = dial::probe_any(&addresses, Some(&self.identity.device_id)).await;
        let mut inner = self.inner();
        match &address {
            Some(found) => {
                inner.found.insert(node_id, found.clone());
            }
            None => {
                inner.found.remove(&node_id);
            }
        }
        (address, probe)
    }

    fn candidates(&self, ip: &str, first: Option<&str>) -> Vec<String> {
        super::candidate_addresses(ip, first, self.port_setting.as_deref())
    }

    async fn scan(&self) -> Vec<Map<String, Value>> {
        let this = self.this();
        self.scanning
            .run(|| async move { this.scan_once().await })
            .await;
        self.inner().computers.clone()
    }

    async fn scan_once(&self) {
        let status = self.status().await;
        let nodes: Vec<Value> = match &status {
            Some(status) if status.get("backend").and_then(Value::as_str) == Some("running") => {
                status
                    .get("peers")
                    .and_then(Value::as_array)
                    .map(|peers| {
                        peers
                            .iter()
                            .filter(|peer| {
                                peer.get("online") == Some(&Value::Bool(true))
                                    && !peer
                                        .get("os")
                                        .and_then(Value::as_str)
                                        .is_some_and(is_mobile_os)
                            })
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        };
        let next = Arc::new(Mutex::new(0usize));
        let nodes = Arc::new(nodes);
        let results: Arc<Mutex<Found>> = Arc::new(Mutex::new(vec![None; nodes.len()]));
        let mut workers = tokio::task::JoinSet::new();
        for _ in 0..PROBE_CONCURRENCY.min(nodes.len()) {
            let (this, next, nodes, results) = (
                self.this(),
                Arc::clone(&next),
                Arc::clone(&nodes),
                Arc::clone(&results),
            );
            workers.spawn(async move {
                loop {
                    let index = {
                        let mut next = next.relock();
                        let index = *next;
                        *next += 1;
                        index
                    };
                    let Some(node) = nodes.get(index) else {
                        break;
                    };
                    let (address, probe) = this.probe_node(node).await;
                    results.relock()[index] = Some(computer(node, address.as_deref(), &probe));
                }
            });
        }
        while workers.join_next().await.is_some() {}
        let computers: Vec<Map<String, Value>> = results.relock().drain(..).flatten().collect();
        // A host whose gate refused this device and whose probe now lets it in (its person allowed or unblocked it):
        // its link attempts at once, the fast path while a view watches the tailnet (the client's own gate probe is
        // the slow one). The probe answers the refusal for as long as the gate refuses, so this wakes once.
        let admitted: Vec<Arc<Client>> = {
            let inner = self.inner();
            computers
                .iter()
                .filter(|row| row.get("state").and_then(Value::as_str) == Some("available"))
                .filter_map(|row| row.get("deviceId").and_then(Value::as_str))
                .filter_map(|device| inner.clients.get(device).cloned())
                .collect()
        };
        for client in admitted {
            if client.gate_refused() {
                client.wake("tailnet");
            }
        }
        self.inner().computers = computers;
        self.push_computers(true);
    }

    /// Mark the computers this device already uses, and push the list.
    fn mark_computers(&self) {
        self.push_computers(false);
    }

    /// `mark_computers`; `quiet` (a scan's) pushes only a list that changed: a view that starts watching has the list
    /// from its own call, and every 5 s scan had broadcast the same list to every window (#757).
    fn push_computers(&self, quiet: bool) {
        let nodes: HashSet<String> = self
            .hosts
            .relock()
            .list()
            .iter()
            .filter_map(|host| text(host, "nodeId"))
            .collect();
        let computers = {
            let mut inner = self.inner();
            for computer in &mut inner.computers {
                let connected = computer
                    .get("nodeId")
                    .and_then(Value::as_str)
                    .is_some_and(|node| nodes.contains(node));
                computer.insert("connected".into(), connected.into());
            }
            if quiet && inner.computers_told.as_ref() == Some(&inner.computers) {
                return;
            }
            inner.computers_told = Some(inner.computers.clone());
            inner.computers.clone()
        };
        self.events.send(
            "remote.devices.computers",
            &json!({"devices": self.id, "computers": computers}),
        );
    }

    /// A known host's addresses now: its node's current tailnet address on the port it answered on in this run, then
    /// on every candidate port. Stored addresses are never dialed; a host with no node has nothing to dial.
    async fn host_addresses(&self, host: Map<String, Value>) -> Vec<String> {
        let Some(node_id) = text(&host, "nodeId") else {
            return Vec::new();
        };
        let Some(status) = self.status().await else {
            return Vec::new();
        };
        let node = status
            .get("peers")
            .and_then(Value::as_array)
            .and_then(|peers| {
                peers
                    .iter()
                    .find(|peer| peer.get("nodeId").and_then(Value::as_str) == Some(&node_id))
            });
        let ips = client::strings(node.and_then(|node| node.get("ips")));
        let Some(ip) = ips.iter().find(|ip| address::is_ipv4(ip)).or(ips.first()) else {
            return Vec::new();
        };
        let (found, own) = {
            let inner = self.inner();
            (inner.found.get(&node_id).cloned(), inner.host.addresses())
        };
        // This computer's own host is never the one dialed, as the probe passes it over: two apps on one address (the
        // rig's loopback, the e2e harness) that restarted in the other order hold each other's former ports, and the
        // first dial would reach its own host, whose refusal is not the host's answer and ends the attempt.
        let mut addresses = self.candidates(ip, found.as_deref());
        addresses.retain(|address| !own.contains(address));
        addresses
    }

    /// Starts a pinned host's reconnecting client. On a second Connect the same client (including
    /// its tabs and deferred closes) takes the fresh record. Its number is published before its first event.
    fn link_host(&self, host: Map<String, Value>, capabilities: &Map<String, Value>, paired: bool) {
        let Some(device) = text(&host, "deviceId") else {
            return;
        };
        let mut inner = self.inner();
        if inner.disposed {
            return;
        }
        if let Some(client) = inner.clients.get(&device).cloned() {
            drop(inner);
            if paired {
                client.paired(host);
            }
            return;
        }
        let client = Client::new(ClientOptions {
            events: self.events.clone(),
            identity: Arc::clone(&self.identity),
            host: host.clone(),
            name: inner.name.clone(),
            app_version: self.app_version.clone(),
            capabilities: capabilities.clone(),
            liveness: self.liveness.unwrap_or_default(),
            store: Some(Arc::clone(&self.hosts)),
            addresses: Box::new(AtNode(self.me.clone())),
            devices: Some(self.me.clone()),
        });
        inner.clients.insert(device, Arc::clone(&client));
        drop(inner);
        CLIENTS.relock().insert(client.id, Arc::clone(&client));
        tabs::relink(self.id, &client);
        self.events.send(
            "remote.devices.hostClient",
            &json!({"devices": self.id, "client":client.id, "host":host}),
        );
        client.connect();
    }

    async fn start_links(&self) {
        let _changes = self.paired_hosts_change.lock().await;
        let hosts = self.hosts.relock().list();
        let capabilities = commands::hello_capabilities();
        for host in hosts {
            self.link_host(host, &capabilities, false);
        }
    }

    /// Connect to a computer of the tailnet by its node; pins its key (`key_mismatch` for another one).
    async fn connect(
        &self,
        node_id: &str,
        capabilities: &Map<String, Value>,
    ) -> Result<Map<String, Value>, Failure> {
        let status = self.status().await;
        if status
            .as_ref()
            .and_then(|status| status.get("backend"))
            .and_then(Value::as_str)
            != Some("running")
        {
            return Err(Failure::new("tailscale_off", "Tailscale is not running"));
        }
        let node = status
            .as_ref()
            .and_then(|status| status.get("peers"))
            .and_then(Value::as_array)
            .and_then(|peers| {
                peers
                    .iter()
                    .find(|peer| peer.get("nodeId").and_then(Value::as_str) == Some(node_id))
            })
            .cloned()
            .ok_or_else(|| Failure::new("unreachable", "That computer is not on the tailnet"))?;
        let (address, probe) = self.probe_node(&node).await;
        let Some(address) = address else {
            return Err(Failure::new(
                "unreachable",
                "Momo does not answer on that computer",
            ));
        };
        if let Probe::Refused(code) = probe {
            return Err(Failure::new(&code, code.clone()));
        }
        let _changes = self.paired_hosts_change.lock().await;
        if self.inner().disposed {
            return Err(Failure::unreachable("Device sharing was closed"));
        }
        let name = self.name();
        let record = client::connect_first(
            &self.hosts,
            &self.identity,
            &address,
            &name,
            &self.app_version,
            node_id,
            capabilities,
        )
        .await?;
        self.inner().found.insert(node_id.to_owned(), address);
        self.link_host(record.clone(), capabilities, true);
        self.mark_computers();
        self.tell();
        Ok(record)
    }

    async fn dispose(&self) {
        let _changes = self.paired_hosts_change.lock().await;
        let clients: Vec<Arc<Client>> = {
            let mut inner = self.inner();
            inner.disposed = true;
            for timer in [inner.poll_timer.take(), inner.scan_timer.take()]
                .into_iter()
                .flatten()
            {
                timer.abort();
            }
            inner.clients.drain().map(|(_, client)| client).collect()
        };
        for client in clients {
            CLIENTS.relock().remove(&client.id);
            client.close();
        }
        let _change = self.host_change.lock().await;
        self.stop_host().await;
        INSTANCES.relock().remove(&self.id);
        // Stopping here is the app quitting or updating, not the user turning sharing off: `remote.hostEnabled` is
        // left as it is (only `setHost` stores it). The preferences it did change go to disk on the core's writer
        // thread: answered once they are there, nothing of this instance lands in its userData afterwards.
        crate::hooks::flush_prefs().await;
    }
}

fn phase_name(phase: &str) -> &'static str {
    match phase {
        "ready" => "ready",
        "needs-login" => "needs-login",
        "not-installed" => "not-installed",
        _ => "not-running",
    }
}

/// Each probed node's computer, in the tailnet's order.
type Found = Vec<Option<Map<String, Value>>>;

/// Phones and tablets run no Momo: never probed.
fn is_mobile_os(os: &str) -> bool {
    ["ios", "ipados", "android"]
        .iter()
        .any(|mobile| os.eq_ignore_ascii_case(mobile))
}

fn computer(node: &Value, address: Option<&str>, probe: &Probe) -> Map<String, Value> {
    let field = |key: &str| node.get(key).cloned().unwrap_or(Value::Null);
    let (name, state, refusal, device) = match (address, probe) {
        (
            Some(_),
            Probe::Ok {
                device_id, name, ..
            },
        ) => (
            Value::from(name.clone()),
            "available",
            Value::Null,
            Value::from(device_id.clone()),
        ),
        (Some(_), Probe::Refused(code)) => (
            field("name"),
            "refused",
            Value::from(code.clone()),
            Value::Null,
        ),
        (
            None,
            Probe::Ok {
                device_id, name, ..
            },
        ) => (
            Value::from(name.clone()),
            "absent",
            Value::Null,
            Value::from(device_id.clone()),
        ),
        (None, Probe::Refused(_)) => (field("name"), "absent", Value::Null, Value::Null),
    };
    let mut computer = Map::new();
    computer.insert("nodeId".into(), field("nodeId"));
    computer.insert("name".into(), name);
    computer.insert("login".into(), field("login"));
    computer.insert("state".into(), state.into());
    computer.insert("refusal".into(), refusal);
    computer.insert("deviceId".into(), device);
    computer.insert("connected".into(), false.into());
    computer
}

/// A devices instance's clients find their host at its node's tailnet address.
struct AtNode(Weak<Devices>);

impl Addresses for AtNode {
    fn resolve(
        &self,
        host: Map<String, Value>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Vec<String>> + Send>> {
        let devices = self.0.upgrade();
        Box::pin(async move {
            match devices {
                Some(devices) => devices.host_addresses(host).await,
                None => Vec::new(),
            }
        })
    }
}

// ---- the host's handshake decisions, called by `host.rs` -----------------------------------------------------

/// A connection to this instance's host was taken in: its handshake starts (the `open` line's `ms` counts from here).
pub fn accepted(devices: u64, link: u64) {
    if let Some(devices) = instance(devices) {
        devices
            .inner()
            .host
            .arriving
            .insert(link, (clock::now_ms(), None));
    }
}

/// What main is told with a device's hello: its record, and how long the handshake took. None drops the connection
/// (a device removed while its handshake ran).
pub fn arriving(devices: u64, link: u64) -> Option<(Map<String, Value>, u64)> {
    let devices = instance(devices)?;
    let (at, peer) = devices.inner().host.arriving.get(&link).cloned()?;
    let device = text(peer.as_ref()?, "deviceId")?;
    let current = devices.peers.relock().get(&device)?;
    Some((current, clock::now_ms().saturating_sub(at)))
}

/// Main attached its request adapter. Publish the authenticated link only if its pairing still exists.
pub fn opened(
    devices: u64,
    link: u64,
    name: &str,
    app_version: &str,
    session_lists: bool,
) -> Option<String> {
    let devices = instance(devices)?;
    let mut peers = devices.peers.relock();
    let (device, host_name) = {
        let mut inner = devices.inner();
        let (_, peer) = inner.host.arriving.remove(&link)?;
        let peer = peer?;
        let device = text(&peer, "deviceId")?;
        let current = peers.get(&device)?;
        if ["staticPub", "nodeId", "pairedAt"]
            .iter()
            .any(|key| current.get(*key) != peer.get(*key))
        {
            return None;
        }
        // Revoking the device takes the same lock: the link is either still arriving or already in its live set.
        inner.host.links.push(PeerLink {
            id: link,
            item_pin: gate::ItemPin::read(&peer),
            device: device.clone(),
            version: app_version.into(),
            session_lists,
        });
        (device, inner.name.clone())
    };
    let patch = vec![
        ("name".into(), Some(Value::from(name))),
        ("lastSeenAt".into(), Some(Value::from(clock::now_ms()))),
    ];
    let _ = peers.update(&device, patch);
    drop(peers);
    let weak = Arc::downgrade(&devices);
    super::on_link_end(link, move |_| {
        if let Some(devices) = weak.upgrade() {
            devices.link_closed(link);
        }
    });
    devices.keep_awake();
    devices.tell();
    // The computer that just connected may be one this device uses as a host: it is up, so dial it now.
    let client = devices.inner().clients.get(&device).cloned();
    if let Some(client) = client {
        client.wake("peer");
    }
    Some(host_name)
}

/// A connection ended before main took it.
pub fn dropped(devices: u64, link: u64) {
    if let Some(devices) = instance(devices) {
        devices.inner().host.arriving.remove(&link);
    }
}

impl Devices {
    fn link_closed(&self, link: u64) {
        let device = {
            let mut inner = self.inner();
            let links = &mut inner.host.links;
            let Some(at) = links.iter().position(|peer| peer.id == link) else {
                return;
            };
            links.remove(at).device
        };
        if self.desktop.get().is_some() {
            let revoked = self.peers.relock().get(&device).is_none() || !self.inner().host_enabled;
            self.events.send(
                "remote.peer.closed",
                &json!({"link":link,"revoked":revoked}),
            );
        }
        let _ = self.peers.relock().update(
            &device,
            vec![("lastSeenAt".into(), Some(Value::from(clock::now_ms())))],
        );
        self.keep_awake();
        self.tell();
    }
}

// ---- methods ---------------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenParams {
    identity: String,
    user_data: PathBuf,
    app_version: String,
    prefs_file: Option<String>,
    #[serde(default)]
    host_name: String,
    #[serde(default)]
    loopback: bool,
    port: Option<u32>,
    port_setting: Option<String>,
    #[serde(default)]
    refuse: HashMap<String, String>,
    liveness: Option<Liveness>,
    #[serde(default)]
    traffic: bool,
    traffic_ms: Option<u64>,
    /// The core's tailnet instance (`remote.tailnet.open`); absent: main answers (`tailnet` asks).
    tailnet: Option<u64>,
    #[serde(default)]
    native_access: bool,
    /// The host's keep-awake policy (`keepAwake.open`), driven from here.
    keep_awake: Option<u64>,
    #[serde(default)]
    keep_awake_enabled: bool,
    #[serde(default)]
    known_codes: Vec<String>,
}

async fn open(call: Call) -> Result<Reply, Fault> {
    let params: OpenParams = call.params()?;
    if params.native_access && params.tailnet.is_none() {
        return Err(Fault::new(
            "no_tailnet",
            "Computer sharing requires a native tailnet",
        ));
    }
    let identity = super::identity(&params.identity)?;
    let id = super::next_id();
    let order_file = params
        .user_data
        .join(section_order::ORDER_FILE)
        .to_string_lossy()
        .into_owned();
    let (order, legacy_order) = section_order::stored(
        &identity.device_id,
        &order_file,
        params.prefs_file.as_deref(),
    )?;
    let devices = Arc::new_cyclic(|me| Devices {
        desktop: Default::default(),
        home_binding: Default::default(),
        roles: Default::default(),
        owner_nodes: Default::default(),
        id,
        events: call.events.clone(),
        identity,
        app_version: params.app_version,
        port: params.port,
        port_setting: params.port_setting,
        refuse: params.refuse,
        liveness: params.liveness,
        traffic: params.traffic,
        traffic_ms: params.traffic_ms,
        prefs_file: params.prefs_file,
        host_name: params.host_name,
        paired_hosts_change: tokio::sync::Mutex::const_new(()),
        source: params.tailnet.map_or(Source::Main, Source::Core),
        native_access: params.native_access,
        #[cfg(any(test, feature = "test-support"))]
        item_policy: Mutex::default(),
        keep_awake: params.keep_awake,
        peers: store::open(&params.user_data, Kind::Peers),
        hosts: store::open(&params.user_data, Kind::Hosts),
        user_data: params.user_data.clone(),
        order_file,
        order: Mutex::new(order),
        order_write: tokio::sync::Mutex::const_new(()),
        known_codes: Arc::new(params.known_codes.into_iter().collect()),
        inner: Mutex::new(Inner {
            name: String::new(),
            stored_name: None,
            forgotten: Vec::new(),
            loopback: params.loopback,
            keep_awake_enabled: params.keep_awake_enabled,
            running_peers: HashSet::new(),
            host_enabled: false,
            migrated_at: None,
            disposed: false,
            phase: "not-running",
            tailnet_name: None,
            host: HostRole::default(),
            clients: HashMap::new(),
            found: HashMap::new(),
            node_online: HashMap::new(),
            computers: Vec::new(),
            computers_told: None,
            told: None,
            told_usage: None,
            watchers: HashSet::new(),
            poll_timer: None,
            scan_timer: None,
        }),
        binding: Pass::default(),
        host_change: tokio::sync::Mutex::const_new(()),
        migrating: Pass::default(),
        scanning: Pass::default(),
        me: me.clone(),
    });
    devices.read_prefs();
    if let Some(legacy) = legacy_order {
        devices.import_order(&legacy).await;
    }
    INSTANCES.relock().insert(id, Arc::clone(&devices));
    Reply::json(&json!({"devices": id, "state": devices.snapshot()}))
}

fn host_ids(hosts: &[Map<String, Value>]) -> Vec<String> {
    hosts
        .iter()
        .filter_map(|host| text(host, "deviceId"))
        .collect()
}

#[derive(Deserialize)]
struct DevicesParams {
    devices: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartParams {
    devices: u64,
    /// An instance opened again before main started its Tailscale poll. Restore the roles without starting the poll.
    #[serde(default)]
    restore_only: bool,
}

/// Launch: restore sharing, forget stale code-paired devices, read Tailscale now and every `TAILNET_POLL_MS`.
async fn start(call: Call) -> Result<Reply, Fault> {
    let params: StartParams = call.params()?;
    let devices = instance_or_fault(params.devices)?;
    devices.start_links().await;
    if params.restore_only {
        devices.restore_host().await;
        return Reply::json(&Value::Null);
    }
    devices.forget_stale_legacy_peers();
    let weak = Arc::downgrade(&devices);
    let timer = tokio::spawn(async move {
        loop {
            clock::sleep(Duration::from_millis(TAILNET_POLL_MS)).await;
            let Some(devices) = weak.upgrade() else {
                return;
            };
            devices.poll().await;
        }
    });
    if let Some(old) = devices.inner().poll_timer.replace(timer.abort_handle()) {
        old.abort();
    }
    let polling = Arc::clone(&devices);
    tokio::spawn(async move { polling.poll().await });
    devices.restore_host().await;
    devices.tell();
    Reply::json(&Value::Null)
}

/// One poll now (a Tailscale action finished); answered once it ran.
async fn poll(call: Call) -> Result<Reply, Fault> {
    let params: DevicesParams = call.params()?;
    instance_or_fault(params.devices)?.poll().await;
    Reply::json(&Value::Null)
}

#[derive(Deserialize)]
struct SetHostParams {
    devices: u64,
    enabled: bool,
}

/// Instance-addressed form of `remote:set-host-enabled`.
async fn set_host(call: Call) -> Result<Reply, Fault> {
    let params: SetHostParams = call.params()?;
    instance_or_fault(params.devices)?
        .set_host_enabled(params.enabled)
        .await?;
    Reply::json(&Value::Null)
}

async fn rebind(call: Call) -> Result<Reply, Fault> {
    let params: DevicesParams = call.params()?;
    instance_or_fault(params.devices)?.rebind().await;
    Reply::json(&Value::Null)
}

#[derive(Deserialize)]
struct WatchParams {
    devices: u64,
    watcher: i64,
    on: bool,
}

/// A view shows (`on`) or stops showing the tailnet's computers; answers what is known now.
async fn watch_tailnet(call: Call) -> Result<Reply, Fault> {
    let params: WatchParams = call.params()?;
    let devices = instance_or_fault(params.devices)?;
    Reply::json(&devices.watch(params.watcher, params.on).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectParams {
    devices: u64,
    node_id: String,
    /// Absent: this build's own (`commands::HELLO_CAPABILITIES`).
    capabilities: Option<Map<String, Value>>,
}

/// `{host}`, or `{failed: {code, message}}` with the code main maps to `remote_<code>`.
async fn connect(call: Call) -> Result<Reply, Fault> {
    let params: ConnectParams = call.params()?;
    let devices = instance_or_fault(params.devices)?;
    let capabilities = params
        .capabilities
        .unwrap_or_else(commands::hello_capabilities);
    match devices.connect(&params.node_id, &capabilities).await {
        Ok(host) => Reply::json(&json!({"host": devices.settings_host(&host)})),
        Err(failure) => {
            let fault = commands::connect_fault(failure);
            Reply::json(&json!({"failed": {"code": fault.code, "message": fault.message}}))
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceParams {
    devices: u64,
    device_id: String,
}

impl Devices {
    /// Forget a device and drop its connections; it may come back while its login is allowed. True when it was known.
    pub fn revoke(&self, device: &str) -> Result<bool, Fault> {
        let removed = self.peers.relock().remove(device).map_err(Fault::io)?;
        let links: Vec<u64> = {
            let mut inner = self.inner();
            let host = &mut inner.host;
            host.arriving.retain(|_, (_, peer)| {
                peer.as_ref()
                    .and_then(|record| record.get("deviceId"))
                    .and_then(Value::as_str)
                    != Some(device)
            });
            host.links
                .iter()
                .filter(|peer| peer.device == device)
                .map(|peer| peer.id)
                .collect()
        };
        for link in links {
            if let Some(handle) = super::state().links.get(&link) {
                handle.command(super::link::Command::Destroy(super::link::Reason::Local));
            }
        }
        self.events.send(
            "remote.devices.peerRevoked",
            &json!({"devices": self.id, "device": device}),
        );
        self.tell();
        Ok(removed)
    }

    /// Commit the limits and ask the hosted sessions to recheck their bot homes.
    pub fn set_peer_limits(&self, payload: &Value) -> Result<(), Fault> {
        let device = super::quota::set_peer_limits(&self.peers, payload)?;
        self.events.send(
            "remote.devices.peerLimitsSet",
            &json!({"devices": self.id, "device": device}),
        );
        self.tell();
        Ok(())
    }
}

/// Forget a device on the specific instance (also used by the loopback transport fixture).
async fn revoke(call: Call) -> Result<Reply, Fault> {
    let params: DeviceParams = call.params()?;
    Reply::json(&instance_or_fault(params.devices)?.revoke(&params.device_id)?)
}

/// `remote.devices.block`: [`Devices::block`] (main's `blockPeer` in a test rig; a window's `remote:block-peer` runs it
/// on the sole instance, `remote/mod.rs`).
async fn block(call: Call) -> Result<Reply, Fault> {
    let params: DeviceParams = call.params()?;
    instance_or_fault(params.devices)?.block(&params.device_id)?;
    Reply::json(&Value::Null)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigureParams {
    devices: u64,
    loopback: Option<bool>,
    keep_awake_enabled: Option<bool>,
    running_peers: Option<HashSet<String>>,
}

fn configure(push: PushCall) {
    let Ok(params) = serde_json::from_str::<ConfigureParams>(push.params.get()) else {
        return;
    };
    let Some(devices) = instance(params.devices) else {
        return;
    };
    {
        let mut inner = devices.inner();
        if let Some(loopback) = params.loopback {
            inner.loopback = loopback;
        }
        if let Some(enabled) = params.keep_awake_enabled {
            inner.keep_awake_enabled = enabled;
        }
        if let Some(peers) = params.running_peers {
            inner.running_peers = peers;
        }
    }
    devices.keep_awake();
    devices.tell();
}

fn wake_push(push: PushCall) {
    #[derive(Deserialize)]
    struct WakeParams {
        devices: u64,
        trigger: String,
    }
    if let Ok(params) = serde_json::from_str::<WakeParams>(push.params.get())
        && let Some(devices) = instance(params.devices)
    {
        devices.wake(&params.trigger);
    }
}

async fn dispose(call: Call) -> Result<Reply, Fault> {
    let params: DevicesParams = call.params()?;
    if let Some(devices) = instance(params.devices) {
        devices.dispose().await;
    }
    Reply::json(&Value::Null)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientOpenParams {
    /// A devices instance's client finds its host on the tailnet and is woken with it; without, it dials the
    /// record's stored addresses (the transport tests).
    identity: String,
    /// Where `remote-hosts.json` is (a devices instance's own when absent).
    user_data: Option<PathBuf>,
    host: Map<String, Value>,
    app_version: String,
    name: String,
    #[serde(default)]
    capabilities: Map<String, Value>,
    liveness: Option<Liveness>,
}

async fn client_open(call: Call) -> Result<Reply, Fault> {
    let params: ClientOpenParams = call.params()?;
    let identity = super::identity(&params.identity)?;
    let store = params
        .user_data
        .as_ref()
        .map(|dir| store::open(dir, Kind::Hosts));
    let client = Client::new(ClientOptions {
        events: call.events.clone(),
        identity,
        host: params.host,
        name: params.name,
        app_version: params.app_version,
        capabilities: params.capabilities,
        liveness: params.liveness.unwrap_or_default(),
        store,
        addresses: Box::new(Stored),
        devices: None,
    });
    CLIENTS.relock().insert(client.id, Arc::clone(&client));
    Reply::json(&json!({"client": client.id}))
}

#[derive(Deserialize)]
struct ClientPush {
    client: u64,
    trigger: Option<String>,
}

fn on_client(push: &PushCall, act: impl FnOnce(&Arc<Client>, &ClientPush)) {
    let Ok(params) = serde_json::from_str::<ClientPush>(push.params.get()) else {
        return;
    };
    let client = CLIENTS.relock().get(&params.client).cloned();
    if let Some(client) = client {
        act(&client, &params);
    }
}

fn client_close(push: PushCall) {
    on_client(&push, |client, _| {
        CLIENTS.relock().remove(&client.id);
        client.close();
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectFirstParams {
    identity: String,
    user_data: PathBuf,
    address: String,
    name: String,
    app_version: String,
    node_id: String,
    #[serde(default)]
    capabilities: Map<String, Value>,
}

/// First contact outside a devices instance (the transport tests' `connectFirst`).
async fn connect_first(call: Call) -> Result<Reply, Fault> {
    let params: ConnectFirstParams = call.params()?;
    let identity = super::identity(&params.identity)?;
    let store = store::open(&params.user_data, Kind::Hosts);
    match client::connect_first(
        &store,
        &identity,
        &params.address,
        &params.name,
        &params.app_version,
        &params.node_id,
        &params.capabilities,
    )
    .await
    {
        Ok(host) => Reply::json(&json!({"host": host})),
        Err(failure) => Reply::json(
            &json!({"failed": {"code": failure.code, "message": failure.message, "refused": false}}),
        ),
    }
}

pub fn register(registry: &mut Registry) {
    tabs::register(registry);
    registry.add("remote.devices.open", |call| Box::pin(open(call)));
    registry.add("remote.devices.start", |call| Box::pin(start(call)));
    registry.add("remote.devices.poll", |call| Box::pin(poll(call)));
    registry.add("remote.devices.setHost", |call| Box::pin(set_host(call)));
    registry.add("remote.devices.rebind", |call| Box::pin(rebind(call)));
    registry.add("remote.devices.watch", |call| Box::pin(watch_tailnet(call)));
    registry.add("remote.devices.connect", |call| Box::pin(connect(call)));
    registry.add("remote.devices.revoke", |call| Box::pin(revoke(call)));
    registry.add("remote.devices.block", |call| Box::pin(block(call)));

    naming::register(registry);
    section_order::register(registry);
    registry.add("remote.devices.dispose", |call| Box::pin(dispose(call)));
    registry.add_push("remote.devices.configure", configure);
    registry.add_push("remote.devices.wake", wake_push);
    registry.add("remote.client.open", |call| Box::pin(client_open(call)));
    registry.add("remote.connectFirst", |call| Box::pin(connect_first(call)));
    registry.add_push("remote.client.connect", |push| {
        on_client(&push, |client, _| client.connect());
    });
    registry.add_push("remote.client.wake", |push| {
        on_client(&push, |client, params| {
            client.wake(params.trigger.as_deref().unwrap_or("focus"));
        });
    });
    registry.add_push("remote.client.close", client_close);
    host_call::register(registry);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(params: Value, events: &Events) -> Call {
        Call {
            params: serde_json::value::to_raw_value(&params).unwrap(),
            bin: None,
            scope: crate::server::Scope::detached(),
            events: events.clone(),
        }
    }

    fn result(reply: Result<Reply, Fault>) -> Value {
        serde_json::from_str(
            reply
                .unwrap_or_else(|fault| panic!("{fault:?}"))
                .result
                .get(),
        )
        .unwrap()
    }

    /// `remote.devices.open` on `user_data` with `prefs`, as main's launch opens it: its id and `hostEnabled`.
    async fn launch(user_data: &std::path::Path, prefs: &str, events: &Events) -> (u64, bool) {
        let identity =
            result(super::super::load_identity(call(json!({"userData": user_data}), events)).await);
        let opened = result(
            open(call(
                json!({
                    "identity": identity["deviceId"],
                    "userData": user_data,
                    "appVersion": "1.0.0",
                    "prefsFile": prefs,
                }),
                events,
            ))
            .await,
        );
        (
            opened["devices"].as_u64().unwrap(),
            opened["state"]["hostEnabled"] == json!(true),
        )
    }

    /// The app quits or updates with sharing on: its instance is disposed (the host stops), and the next launch still
    /// reads `remote.hostEnabled` on; only `setHost` off (the user's switch) stores it off.
    #[tokio::test]
    async fn sharing_stays_on_across_a_dispose_and_only_set_host_turns_it_off() {
        let dir = tempfile::tempdir().unwrap();
        let prefs = dir.path().join("prefs.json").to_string_lossy().into_owned();
        let (events, _keep, _frames) = Events::capture();
        crate::hooks::prefs::set(&prefs, HOST_ENABLED_KEY, json!(true));

        let (first, enabled) = launch(dir.path(), &prefs, &events).await;
        assert!(enabled, "read on at launch");
        result(dispose(call(json!({"devices": first}), &events)).await);
        assert_eq!(
            crate::hooks::pref(&prefs, HOST_ENABLED_KEY),
            Some(json!(true)),
            "a dispose never stores sharing off"
        );

        let (second, enabled) = launch(dir.path(), &prefs, &events).await;
        assert!(enabled, "still on after the relaunch");
        result(set_host(call(json!({"devices": second, "enabled": false}), &events)).await);
        assert_eq!(
            crate::hooks::pref(&prefs, HOST_ENABLED_KEY),
            Some(json!(false))
        );
        result(dispose(call(json!({"devices": second}), &events)).await);

        let (third, enabled) = launch(dir.path(), &prefs, &events).await;
        assert!(!enabled, "turned off by the user stays off");
        result(dispose(call(json!({"devices": third}), &events)).await);
    }

    /// How many `event` frames were pushed since the last read.
    fn pushed(
        frames: &mut tokio::sync::mpsc::UnboundedReceiver<crate::wire::Frame>,
        event: &str,
    ) -> usize {
        let mut count = 0;
        while let Ok(frame) = frames.try_recv() {
            let head: Value = serde_json::from_slice(frame.parts().0).unwrap();
            count += usize::from(head["event"] == event);
        }
        count
    }

    /// The poll pushes the state only when it, a peer's quota ledger or the day changed, and a scan pushes only a
    /// computers list that changed: a quiet tailnet had every window re-read the peers' ledgers every 15 s and get
    /// the same list every 5 s (#757). A call's own push still goes out each time.
    #[tokio::test]
    async fn the_poll_and_the_scan_push_only_what_changed() {
        // The usage stamp includes the day on the process-wide clock.
        let _serial = clock::TEST_CLOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let prefs = dir.path().join("prefs.json").to_string_lossy().into_owned();
        let (events, _keep, mut frames) = Events::capture();
        let (id, _) = launch(dir.path(), &prefs, &events).await;
        let devices = instance(id).unwrap();
        pushed(&mut frames, "");
        const STATE: &str = "remote.devices.state";

        assert!(devices.tell_changed(), "the first poll pushes");
        assert!(!devices.tell_changed(), "nothing changed");
        devices.inner().phase = "ready";
        assert!(devices.tell_changed(), "the phase changed");
        let peer = json!({"deviceId": "laptop", "name": "Laptop", "staticPub": "key", "nodeId": "node", "pairedAt": 1});
        devices
            .peers
            .relock()
            .put(peer.as_object().unwrap().clone())
            .unwrap();
        assert!(devices.tell_changed(), "a computer paired");
        assert!(!devices.tell_changed());
        assert_eq!(pushed(&mut frames, STATE), 3);

        super::super::quota::reserve(
            dir.path(),
            super::super::quota::Which::Peers,
            "laptop",
            "r1",
            1,
        )
        .unwrap();
        assert!(devices.tell_changed(), "its ledger was written");
        assert!(!devices.tell_changed());
        devices.tell();
        assert!(!devices.tell_changed(), "a call's push counts as told");
        assert_eq!(pushed(&mut frames, STATE), 2);

        const COMPUTERS: &str = "remote.devices.computers";
        let mut computer = Map::new();
        computer.insert("nodeId".into(), json!("n1"));
        devices.inner().computers = vec![computer];
        devices.push_computers(true);
        devices.push_computers(true);
        assert_eq!(
            pushed(&mut frames, COMPUTERS),
            1,
            "a scan of the same list stays quiet"
        );
        devices.mark_computers();
        assert_eq!(
            pushed(&mut frames, COMPUTERS),
            1,
            "a change of what this computer uses pushes"
        );
        devices.inner().computers.clear();
        devices.push_computers(true);
        assert_eq!(
            pushed(&mut frames, COMPUTERS),
            1,
            "a scan that lost a computer pushes"
        );

        result(dispose(call(json!({"devices": id}), &events)).await);
    }

    #[tokio::test]
    async fn session_list_changes_send_deltas_only_on_negotiated_links() {
        use crate::remote::{self, link};
        let dir = tempfile::tempdir().unwrap();
        let prefs = dir.path().join("prefs.json").to_string_lossy().into_owned();
        let (events, _keep, _frames) = Events::capture();
        let (id, _) = launch(dir.path(), &prefs, &events).await;
        let devices = instance(id).unwrap();
        let mut receivers = vec![];
        for slim in [false, true] {
            let id = remote::next_id();
            let (socket, rx) = link::channel();
            remote::state().links.insert(id, socket);
            devices.inner().host.links.push(PeerLink {
                id,
                item_pin: None,
                device: "same-device".into(),
                version: String::new(),
                session_lists: slim,
            });
            receivers.push((id, rx, slim));
        }
        let change = json!({"base":"a.1","version":"a.2","set":[],"remove":["old"]});
        assert_eq!(
            devices.announce(|_| true, notices::SESSIONS_CHANGED_EVENT, change.clone()),
            2
        );
        for (id, mut rx, slim) in receivers {
            let link::Command::Send(bytes) = rx.try_recv().unwrap() else {
                panic!("expected session push")
            };
            let frame: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(frame["event"], notices::SESSIONS_CHANGED_EVENT);
            assert_eq!(&frame["data"], if slim { &change } else { &Value::Null });
            remote::forget_link(id);
        }
        devices.inner().host.links.clear();
        result(dispose(call(json!({"devices":id}), &events)).await);
    }

    #[tokio::test]
    async fn a_revoked_pending_link_cannot_attach_to_a_later_pairing() {
        let dir = tempfile::tempdir().unwrap();
        let prefs = dir.path().join("prefs.json").to_string_lossy().into_owned();
        let (events, _keep, _frames) = Events::capture();
        let (id, _) = launch(dir.path(), &prefs, &events).await;
        let devices = instance(id).unwrap();
        let peer = json!({"deviceId": "laptop", "name": "Laptop", "staticPub": "key", "nodeId": "node", "pairedAt": 1});
        let peer = peer.as_object().unwrap().clone();
        devices.peers.relock().put(peer.clone()).unwrap();
        let link = super::super::next_id();
        devices
            .inner()
            .host
            .arriving
            .insert(link, (0, Some(peer.clone())));
        assert!(arriving(id, link).is_some());
        assert!(devices.revoke("laptop").unwrap());
        devices.peers.relock().put(peer).unwrap();
        assert!(opened(id, link, "Old link", "1.0", false).is_none());
        assert!(devices.inner().host.links.is_empty());
        assert_eq!(
            devices.peers.relock().get("laptop").unwrap()["name"],
            "Laptop"
        );
        devices.dispose().await;
    }

    #[tokio::test]
    async fn a_pass_dropped_midway_lets_the_next_one_run() {
        let pass = Arc::new(Pass::default());
        let (started, began) = tokio::sync::oneshot::channel::<()>();
        let running = Arc::clone(&pass);
        let aborted = tokio::spawn(async move {
            running
                .run(|| async move {
                    let _ = started.send(());
                    std::future::pending::<()>().await;
                })
                .await;
        });
        began.await.unwrap();
        let waiter = {
            let pass = Arc::clone(&pass);
            tokio::spawn(async move { pass.wait().await })
        };
        aborted.abort();
        let _ = aborted.await;
        tokio::time::timeout(Duration::from_secs(5), waiter)
            .await
            .expect("a waiter on the dropped pass goes on")
            .unwrap();
        let mut ran = false;
        let flag = &mut ran;
        tokio::time::timeout(
            Duration::from_secs(5),
            pass.run(move || async move { *flag = true }),
        )
        .await
        .expect("the next pass runs");
        assert!(
            ran,
            "the next pass ran its own work, not the dropped one's wait"
        );
    }

    #[test]
    fn phones_and_tablets_are_never_probed() {
        for os in ["iOS", "ipados", "ANDROID"] {
            assert!(is_mobile_os(os), "{os}");
        }
        for os in ["macOS", "windows", "linux", "iOSX", ""] {
            assert!(!is_mobile_os(os), "{os}");
        }
    }

    /// The rows `#scanOnce` built: a probe's name and device only when it let this device in, a refusal only from
    /// an address that answered.
    #[test]
    fn a_computer_row_says_what_its_probe_found() {
        let node = json!({"nodeId": "nPC", "name": "office", "login": "me@x"});
        let ok = Probe::Ok {
            device_id: "dev".into(),
            name: "Office PC".into(),
            app_version: "1.0.0".into(),
        };
        let row =
            |address: Option<&str>, probe: &Probe| Value::Object(computer(&node, address, probe));
        assert_eq!(
            row(Some("100.64.0.2:47821"), &ok),
            json!({"nodeId": "nPC", "name": "Office PC", "login": "me@x", "state": "available", "refusal": null, "deviceId": "dev", "connected": false})
        );
        assert_eq!(
            row(
                Some("100.64.0.2:47821"),
                &Probe::Refused("not_allowed".into())
            ),
            json!({"nodeId": "nPC", "name": "office", "login": "me@x", "state": "refused", "refusal": "not_allowed", "deviceId": null, "connected": false})
        );
        assert_eq!(
            row(None, &Probe::Refused("unreachable".into())),
            json!({"nodeId": "nPC", "name": "office", "login": "me@x", "state": "absent", "refusal": null, "deviceId": null, "connected": false})
        );
    }

    #[test]
    fn an_unknown_phase_reads_as_not_running() {
        for phase in ["ready", "needs-login", "not-installed", "not-running"] {
            assert_eq!(phase_name(phase), phase);
        }
        assert_eq!(phase_name("starting"), "not-running");
    }

    #[tokio::test]
    async fn a_pass_running_is_shared_by_a_second_caller() {
        let pass = Arc::new(Pass::default());
        let runs = Arc::new(Mutex::new(0));
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let first = {
            let (pass, runs) = (Arc::clone(&pass), Arc::clone(&runs));
            tokio::spawn(async move {
                pass.run(|| async move {
                    *runs.relock() += 1;
                    let _ = released.await;
                })
                .await;
            })
        };
        while runs.relock().eq(&0) {
            tokio::task::yield_now().await;
        }
        let second = {
            let (pass, runs) = (Arc::clone(&pass), Arc::clone(&runs));
            tokio::spawn(async move {
                pass.run(|| async move {
                    *runs.relock() += 1;
                })
                .await;
            })
        };
        tokio::task::yield_now().await;
        let _ = release.send(());
        first.await.expect("first");
        second.await.expect("second");
        assert_eq!(*runs.relock(), 1);
        pass.run(|| async { *runs.relock() += 1 }).await;
        assert_eq!(*runs.relock(), 2);
    }
}
