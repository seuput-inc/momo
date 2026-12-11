//! Remote devices (native-rust ledger R1-R3 and R5; was `src/main/remote/{crypto,identity,address,wire,client,
//! host-server,link-traffic,devices}.ts`' transport and decisions): the identity's keys, the candidate ports, the
//! dial, both handshakes, the sealed and deflated frames, ping and dead, the host's traffic line, and the devices
//! instance (`devices/`: records, Tailscale's side, the host's listener and gate, each known host's reconnecting
//! client). Main keeps what only it can say (Mobile web's lists and blocks, the person's approval, the hello's
//! answer) and every request and event on a link, which it holds by the link's number.
//!
//! Settings commands run on the devices instance. Its renderer view is projected here. The two remaining
//! main-port asks wait for the previous writes to a host's bot mirror and Mobile web's Tailscale step.
//!
//! Methods: `remote.identity`, `remote.connect` and `remote.handshake` (one handshake, cancellable: the
//! cross-implementation tests'), `remote.probe`, `remote.probeHost`, `remote.answer` (main's answer to an ask),
//! `remote.testLink` (a link to an address under keys the test chose, no handshake), and `devices/`' `remote.devices.*`,
//! `remote.client.*`, `remote.connectFirst`. Pushes on a link: `remote.send`, `remote.deflate`, `remote.listen`,
//! `remote.tap`, `remote.check`, `remote.close`, `remote.destroy`. Events: `remote.message`, `remote.checked`,
//! `remote.closed`, `remote.traffic`, `remote.ask` (`policy`, `admit`, `open`, `tailnet`, `locate`), `remote.log`. The event
//! encoding's methods are `events`'; a host link's tab events and read answers are `host_tabs`'.

pub mod address;
pub mod codec;
pub mod crypto;
pub mod devices;
mod dial;
pub mod events;
mod handoff;
mod handshake;
mod host;
pub mod host_runs;
mod host_tabs;
pub mod identity;
mod kept_calls;
mod link;
pub mod quota;
pub mod store;
pub mod tailnet;
pub mod traffic;
mod upload_parts;

use momo_base::handle;
use momo_base::relock::Relock;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use crate::ipc::{Handled, IpcContext};
use crate::ports::Port;
use crate::server::{Call, Events, Fault, PushCall, Registry, Reply};
use handshake::{Expected, Failure, Probe};
use identity::Identity;
use link::{Command, Conn, Liveness, Reason};

/// How long a connected socket waits for its handshake request before it is dropped.
const UNCLAIMED: Duration = Duration::from_secs(10);

#[derive(Default)]
struct State {
    next: u64,
    /// Each identity loaded, by device id (a test runs two computers' mains in one process).
    identities: HashMap<String, Arc<Identity>>,
    links: HashMap<u64, link::Link>,
    /// Sockets a client connected, waiting for their handshake.
    conns: HashMap<u64, Conn>,
    hosts: HashMap<u64, host::Host>,
    asks: HashMap<u64, oneshot::Sender<Value>>,
    /// Core-side code told when a link ends (a reconnecting client), registered before the link runs.
    enders: HashMap<u64, Box<dyn FnOnce(Reason) + Send>>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state() -> MutexGuard<'static, State> {
    STATE.relock()
}

pub fn next_id() -> u64 {
    let mut state = state();
    state.next += 1;
    state.next
}

/// A link ended: it is nobody's any more.
fn forget_link(id: u64) {
    {
        let mut state = state();
        state.links.remove(&id);
        for host in state.hosts.values_mut() {
            host.forget(id);
        }
    }
    // After the link left the table, so a tunnel that opens meanwhile finds it gone (`remotebytes/relay.rs`).
    crate::remotebytes::link_ended(id);
}

/// Sends one frame on link `id`, in order with what main sends there (`remote.send`); false when no such link runs.
pub(crate) fn send_on_link(id: u64, json: Vec<u8>) -> bool {
    match state().links.get(&id) {
        Some(link) => {
            link.command(Command::Send(json));
            true
        }
        None => false,
    }
}

/// Whether link `id` runs.
pub(crate) fn link_runs(id: u64) -> bool {
    state().links.contains_key(&id)
}

/// Tests: registers link `id` whose sent frames come out of the receiver, as a running link's would go on the wire.
#[cfg(test)]
pub(crate) fn test_link_frames(id: u64) -> tokio::sync::mpsc::UnboundedReceiver<Vec<u8>> {
    let (handle, mut commands) = link::channel();
    let (frames, received) = tokio::sync::mpsc::unbounded_channel();
    state().links.insert(id, handle);
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            if let Command::Send(json) = command
                && frames.send(json).is_err()
            {
                break;
            }
        }
    });
    received
}

/// Tests: link `id` ends as a running link's task ends.
#[cfg(test)]
pub(crate) fn test_link_end(id: u64) {
    forget_link(id);
}

/// Calls `ended` when link `id` ends, before its `remote.closed` reaches main. Register before the link runs.
pub fn on_link_end(id: u64, ended: impl FnOnce(Reason) + Send + 'static) {
    state().enders.insert(id, Box::new(ended));
}

/// A link's task ended with `reason`.
pub fn link_ended(id: u64, reason: Reason) {
    let ender = state().enders.remove(&id);
    if let Some(ender) = ender {
        ender(reason);
    }
}

/// Asks main (`remote.ask`) and waits for its `remote.answer`; None when main never answers (its core went).
pub async fn ask(events: &Events, kind: &str, data: Value) -> Option<Value> {
    let (answer, answered) = oneshot::channel();
    let call = {
        let mut state = state();
        state.next += 1;
        let call = state.next;
        state.asks.insert(call, answer);
        call
    };
    let mut message = Map::new();
    message.insert("call".into(), call.into());
    message.insert("kind".into(), kind.into());
    if let Value::Object(fields) = data {
        message.extend(fields);
    }
    events.send("remote.ask", &message);
    answered.await.ok()
}

pub fn identity(device_id: &str) -> Result<Arc<Identity>, Fault> {
    state()
        .identities
        .get(device_id)
        .cloned()
        .ok_or_else(|| Fault::new("no_identity", "The remote identity is not loaded"))
}

pub fn register(registry: &mut Registry) {
    devices::register(registry);
    kept_calls::register(registry);
    registry.add("remote.uploadPart", upload_parts::receive);
    handoff::register(registry);
    store::register(registry);
    tailnet::register(registry);
    registry.add("remote.identity", |call| Box::pin(load_identity(call)));
    registry.add("remote.connect", |call| Box::pin(connect(call)));
    registry.add("remote.handshake", |call| Box::pin(handshake_call(call)));
    registry.add("remote.probe", |call| Box::pin(probe(call)));
    registry.add("remote.probeHost", |call| Box::pin(probe_host(call)));
    registry.add("remote.answer", |call| Box::pin(answer(call)));
    registry.add("remote.testLink", |call| Box::pin(test_link(call)));
    events::register(registry);
    registry.add_push("remote.send", |mut push| {
        if let Some(bin) = push.bin.take() {
            on_link(&push, Command::Send(bin));
        }
    });
    registry.add_push("remote.deflate", |push| {
        let context = params::<Map<String, Value>>(&push)
            .and_then(|p| p.get("context").and_then(Value::as_bool))
            .unwrap_or(false);
        on_link(&push, Command::Deflate { context });
    });
    registry.add_push("remote.listen", |push| on_link(&push, Command::Listen));
    registry.add_push("remote.tap", |push| on_link(&push, Command::Tap));
    registry.add_push("remote.check", |push| {
        let window = params::<Map<String, Value>>(&push)
            .and_then(|p| p.get("windowMs").and_then(Value::as_u64))
            .unwrap_or(3_000);
        on_link(
            &push,
            Command::Check {
                window: Duration::from_millis(window),
                reply: None,
            },
        );
    });
    registry.add_push("remote.close", |push| on_link(&push, Command::Close));
    host_tabs::register(registry);
    registry.add_push("remote.host.tabEvent", |mut push| {
        let Some(TabEventParams { tab, rtab, name }) = params(&push) else {
            return;
        };
        let arg = push.bin.take();
        on_link(
            &push,
            Command::HostTab(host_tabs::TabCommand::Event {
                tab,
                rtab,
                name,
                arg,
            }),
        );
    });
    registry.add_push("remote.host.tabFlush", |push| {
        if let Some(TabParams { tab }) = params(&push) {
            on_link(
                &push,
                Command::HostTab(host_tabs::TabCommand::Flush { tab }),
            );
        }
    });
    registry.add_push("remote.host.dropTab", |push| {
        if let Some(TabParams { tab }) = params(&push) {
            on_link(&push, Command::HostTab(host_tabs::TabCommand::Drop { tab }));
        }
    });
    registry.add_push("remote.host.forgetTab", |push| {
        if let Some(TabParams { tab }) = params(&push) {
            host_tabs::forget_reads(tab);
        }
    });
    registry.add_push("remote.destroy", |push| {
        let reason = params::<Map<String, Value>>(&push)
            .and_then(|p| p.get("reason").and_then(Value::as_str).map(Reason::parse))
            .unwrap_or(Reason::Local);
        on_link(&push, Command::Destroy(reason));
    });
    handle!(registry, "remote.ipcPort", |call| async move {
        let IpcPortParams { port } = call.params()?;
        bind_ipc_port(&call.events, port)?;
        Reply::json(&Value::Null)
    });
}

/// `remote.ipcPort {port}`: main binds again on every `ready` of the core, so the port it already holds here stays
/// (and so do its asks); another id, or the same id after main lost track of it, takes the slot.
fn bind_ipc_port(events: &Events, port: u64) -> Result<(), Fault> {
    if IPC_PORT
        .relock()
        .as_ref()
        .is_some_and(|open| open.id() == port && open.serves(events))
    {
        return Ok(());
    }
    let opened = Port::open(events, port, Value::Null)?;
    let prev = IPC_PORT.relock().replace(opened);
    if let Some(prev) = prev {
        prev.close();
    }
    Ok(())
}

#[derive(Deserialize)]
struct TabEventParams {
    tab: u64,
    rtab: String,
    name: String,
}

#[derive(Deserialize)]
struct TabParams {
    tab: u64,
}

#[derive(Deserialize)]
struct IpcPortParams {
    port: u64,
}

static IPC_PORT: LazyLock<Mutex<Option<Arc<Port<Value>>>>> = LazyLock::new(Default::default);

async fn ask_ipc(method: &'static str, arg: &str) -> Result<Value, Fault> {
    let port = IPC_PORT.relock().clone().ok_or_else(|| {
        Fault::new(
            "remote_unavailable",
            "Remote devices service is not connected",
        )
    })?;
    Ok(port.ask(method, &json!({ "arg": arg })).await?)
}

/// An account or orchestration channel on the paired computer `device` (its id), as the Settings device strip sends it
/// (`remote:accounts` → `host.accounts`): `momo_app`'s `orchestration.*` actions with `device`.
pub async fn paired_accounts(device: &str, channel: &str, args: &[Value]) -> Result<Value, Fault> {
    devices::host_call::accounts(&json!({ "device": device, "channel": channel, "args": args }))
        .await
}

/// The devices instance projects its public Settings state directly.
pub fn ipc_get_state(_ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async { Ok(Some(devices::naming::sole()?.settings_state().await?)) })
}

/// The desktop controlling the paired computer is the only permitted origin.
pub fn ipc_accounts(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if ctx.caller.window.is_none()
        || ctx.caller.conn_id.is_some()
        || ctx.caller.device_id.is_some()
        || ctx.caller.native_window == Some(false)
    {
        return Box::pin(async { Err(Fault::new("forbidden", "Desktop window required")) });
    }
    Box::pin(async move { Ok(Some(devices::host_call::accounts(&first_arg(args)).await?)) })
}

fn ipc_naming(op: devices::naming::Op, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let devices = devices::naming::sole()?;
        devices::naming::run(&devices, op, &first_arg(args)).await?;
        Ok(Some(devices.settings_state().await?))
    })
}

/// A channel's one argument (`undefined` when it sent none).
fn first_arg(args: Vec<Value>) -> Value {
    args.into_iter().next().unwrap_or(Value::Null)
}

/// `devices::section_order` stores the window's order on this core's instance and spreads it.
pub fn ipc_set_device_section_order(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let devices = devices::naming::sole()?;
        devices.set_section_order(&first_arg(args)).await?;
        Ok(None)
    })
}

pub fn ipc_set_host_enabled(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let devices = devices::naming::sole()?;
        devices
            .set_host_enabled(first_arg(args) == Value::Bool(true))
            .await?;
        Ok(Some(devices.settings_state().await?))
    })
}

pub fn ipc_set_device_name(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    ipc_naming(devices::naming::Op::SetName, args)
}

fn peer_id(args: Vec<Value>) -> Result<String, Fault> {
    match first_arg(args) {
        Value::String(device) => Ok(device),
        _ => Err(Fault::new("remote_unknown_device", "Unknown device")),
    }
}

pub fn ipc_revoke_peer(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let device = peer_id(args)?;
        let devices = devices::naming::sole()?;
        devices.revoke(&device)?;
        Ok(Some(devices.settings_state().await?))
    })
}

pub fn ipc_block_peer(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let device = peer_id(args)?;
        let devices = devices::naming::sole()?;
        devices.block(&device)?;
        Ok(Some(devices.settings_state().await?))
    })
}

pub fn ipc_set_peer_limits(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let devices = devices::naming::sole()?;
        devices.set_peer_limits(&first_arg(args))?;
        Ok(Some(devices.settings_state().await?))
    })
}

pub fn ipc_rename_host(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    ipc_naming(devices::naming::Op::RenameHost, args)
}

pub fn ipc_rename_peer(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    ipc_naming(devices::naming::Op::RenamePeer, args)
}

/// `remote:watch-tailnet`: the window (its routing id, 0 without one) shows or stops showing the tailnet's computers
/// (`Devices::watch`), answered with what is known now. Main is told so it stops the watch as the window closes and
/// restores live watches after a core restart (the instance publishes `remote.devices.watchChanged`).
pub fn ipc_watch_tailnet(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let on = first_arg(args) == Value::Bool(true);
        let watcher = ctx.caller.window.unwrap_or(0);
        let computers = devices::naming::sole()?.watch(watcher, on).await;
        Ok(Some(Value::from(
            computers.into_iter().map(Value::Object).collect::<Vec<_>>(),
        )))
    })
}

pub fn ipc_connect(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let node = match first_arg(args) {
            Value::String(node) => node,
            _ => return Err(Fault::new("remote_unreachable", "Missing computer")),
        };
        let devices = devices::naming::sole()?;
        let host = devices.connect_host(&node).await?;
        Ok(Some(devices.settings_host(&host)))
    })
}

/// `remote:tailscale-action`: main runs Mobile web's step (`tailscaleStep`: install or open Tailscale), the core reads
/// Tailscale again at once and answers the state.
pub fn ipc_tailscale_action(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let action = devices::commands::tailscale_action(&first_arg(args))?;
        let devices = devices::naming::sole()?;
        ask_ipc("tailscaleStep", action).await?;
        devices.poll_now().await;
        Ok(Some(devices.settings_state().await?))
    })
}

pub fn ipc_dismiss_forgotten(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    ipc_naming(devices::naming::Op::DismissForgotten, args)
}

pub fn ipc_remove_host(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let device = peer_id(args)?;
        let devices = devices::naming::sole()?;
        devices.remove_host(&device).await?;
        Ok(Some(devices.settings_state().await?))
    })
}

pub fn ipc_list_dirs(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move { Ok(Some(devices::host_call::list_dirs(&first_arg(args)).await?)) })
}

fn params<T: serde::de::DeserializeOwned>(push: &PushCall) -> Option<T> {
    serde_json::from_str(push.params.get()).ok()
}

fn on_link(push: &PushCall, command: Command) {
    let Some(id) =
        params::<Map<String, Value>>(push).and_then(|p| p.get("link").and_then(Value::as_u64))
    else {
        return;
    };
    if let Some(link) = state().links.get(&id) {
        link.command(command);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentityParams {
    user_data: PathBuf,
}

async fn load_identity(call: Call) -> Result<Reply, Fault> {
    let params: IdentityParams = call.params()?;
    let loaded = tokio::task::spawn_blocking(move || identity::load_or_create(&params.user_data))
        .await
        .map_err(Fault::internal)?
        .map_err(Fault::io)?;
    let reply = json!({"deviceId": loaded.device_id, "publicKey": loaded.keys.public});
    state()
        .identities
        .insert(loaded.device_id.clone(), Arc::new(loaded));
    Reply::json(&reply)
}

/// A computer's candidate addresses on its tailnet IP (`port_setting`: main's `MOMO_REMOTE_PORT`), the one it last
/// answered on first.
pub fn candidate_addresses(
    ip: &str,
    first: Option<&str>,
    port_setting: Option<&str>,
) -> Vec<String> {
    let mut list: Vec<String> = address::candidates(address::remote_port(port_setting))
        .into_iter()
        .map(|port| address::format(ip, port))
        .collect();
    if let Some(first) = first
        && let Some(at) = list.iter().position(|address| address == first)
    {
        let first = list.remove(at);
        list.insert(0, first);
    }
    list
}

fn failed(failure: &Failure, refused: bool) -> Value {
    json!({"failed": {"code": failure.code, "message": failure.message, "refused": refused}})
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectParams {
    addresses: Vec<String>,
    timeout_ms: Option<u64>,
}

/// The first of the addresses that connects (staggered), held for its handshake.
async fn connect(call: Call) -> Result<Reply, Fault> {
    let params: ConnectParams = call.params()?;
    let timeout = params
        .timeout_ms
        .map_or(dial::CONNECT_TIMEOUT, Duration::from_millis);
    match dial::first_to_connect(&params.addresses, timeout, Some(&call.scope)).await {
        Err(failure) => Reply::json(&failed(&failure.failure, failure.refused)),
        Ok((address, stream)) => {
            let id = next_id();
            state().conns.insert(id, Conn::new(stream));
            tokio::spawn(async move {
                tokio::time::sleep(UNCLAIMED).await;
                state().conns.remove(&id);
            });
            Reply::json(&json!({"conn": id, "address": address}))
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandshakeParams {
    /// This computer's device id (`remote.identity`).
    identity: String,
    conn: u64,
    address: String,
    expected: Option<ExpectedParams>,
    name: String,
    app_version: String,
    #[serde(default)]
    capabilities: Map<String, Value>,
    liveness: Option<Liveness>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExpectedParams {
    device_id: String,
    static_pub: String,
}

/// Auth on a connected socket; on success the link runs, delivering nothing until main's `remote.listen`.
async fn handshake_call(call: Call) -> Result<Reply, Fault> {
    let params: HandshakeParams = call.params()?;
    let identity = identity(&params.identity)?;
    let Some(mut conn) = state().conns.remove(&params.conn) else {
        return Reply::json(&failed(&Failure::unreachable("connection closed"), false));
    };
    let expected = params.expected.map(|expected| Expected {
        device_id: expected.device_id,
        static_pub: expected.static_pub,
    });
    let attempt = handshake::client(
        &mut conn,
        &identity,
        &params.address,
        expected.as_ref(),
        &params.name,
        &params.app_version,
        &params.capabilities,
    );
    let answer = tokio::select! {
        answer = attempt => answer,
        () = call.scope.on_cancel() => Err(Failure::unreachable("connection closed")),
    };
    match answer {
        Err(failure) => Reply::json(&failed(&failure, false)),
        Ok(host) => {
            let id = next_id();
            let link = conn.into_link(
                id,
                call.events.clone(),
                params.liveness.unwrap_or_default(),
                link::LinkOptions::default(),
            );
            state().links.insert(id, link);
            Reply::json(&json!({
                "link": id,
                "hello": host.hello,
                "host": {"deviceId": host.device_id, "name": host.name, "staticPub": host.static_pub},
            }))
        }
    }
}

fn probe_json(probe: &Probe) -> Value {
    match probe {
        Probe::Ok {
            device_id,
            name,
            app_version,
        } => json!({"ok": true, "deviceId": device_id, "name": name, "appVersion": app_version}),
        Probe::Refused(code) => json!({"ok": false, "code": code}),
    }
}

#[derive(Deserialize)]
struct ProbeParams {
    addresses: Vec<String>,
    skip: Option<String>,
}

async fn probe(call: Call) -> Result<Reply, Fault> {
    let params: ProbeParams = call.params()?;
    let (address, found) = dial::probe_any(&params.addresses, params.skip.as_deref()).await;
    Reply::json(&json!({"address": address, "probe": probe_json(&found)}))
}

#[derive(Deserialize)]
struct ProbeHostParams {
    address: String,
}

async fn probe_host(call: Call) -> Result<Reply, Fault> {
    let params: ProbeHostParams = call.params()?;
    match dial::probe_host(&params.address).await {
        Ok(found) => Reply::json(&json!({"probe": probe_json(&found)})),
        Err(failure) => Reply::json(&failed(&failure, false)),
    }
}

#[derive(Deserialize)]
struct AnswerParams {
    call: u64,
    result: Box<RawValue>,
}

async fn answer(call: Call) -> Result<Reply, Fault> {
    let params: AnswerParams = call.params()?;
    let waiting = state().asks.remove(&params.call);
    if let Some(waiting) = waiting {
        let value = serde_json::from_str(params.result.get()).unwrap_or(Value::Null);
        let _ = waiting.send(value);
    }
    Reply::json(&Value::Null)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TestLinkParams {
    address: String,
    /// Hex keys; none: the link stays plain.
    send_key: Option<String>,
    receive_key: Option<String>,
    liveness: Option<Liveness>,
}

fn key(hex: &str) -> Result<[u8; 32], Fault> {
    let bad = || Fault::new("invalid_params", "a key is 64 hex digits");
    if hex.len() != 64 {
        return Err(bad());
    }
    let mut key = [0u8; 32];
    for (at, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[at * 2..at * 2 + 2], 16).map_err(|_| bad())?;
    }
    Ok(key)
}

/// The tests' link: a socket to `address`, sealed under the keys given, run as a handshake leaves a link (nothing
/// delivered before `remote.listen`). What a released TypeScript peer sends must reach it unchanged, and the other
/// way round, with no handshake in between to blame.
async fn test_link(call: Call) -> Result<Reply, Fault> {
    let params: TestLinkParams = call.params()?;
    let stream = dial::dial(&params.address, dial::CONNECT_TIMEOUT)
        .await
        .map_err(|failure| Fault::new(failure.failure.code, failure.failure.message))?;
    let mut conn = Conn::new(stream);
    if let (Some(send), Some(receive)) = (&params.send_key, &params.receive_key) {
        conn.secure(&key(send)?, &key(receive)?);
    }
    let id = next_id();
    let link = conn.into_link(
        id,
        call.events.clone(),
        params.liveness.unwrap_or_default(),
        link::LinkOptions::default(),
    );
    state().links.insert(id, link);
    Reply::json(&json!({"link": id}))
}

#[cfg(test)]
mod ipc_tests {
    use super::*;
    use crate::ipc::Caller;
    use crate::ports::apply_answer;

    fn ctx(window: Option<i64>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: format!("w{}", window.unwrap_or(0)),
                window,
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn main_only_steps_use_the_port_and_settings_commands_validate_their_own_input() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        if let Some(prev) = IPC_PORT.relock().take() {
            prev.close();
        }
        assert_eq!(
            ask_ipc("tailscaleStep", "install").await.unwrap_err().code,
            "remote_unavailable"
        );
        let (events, _tx, mut frames) = Events::capture();
        bind_ipc_port(&events, 91_002).unwrap();
        let port = IPC_PORT.relock().clone().unwrap();
        let step = tokio::spawn(ask_ipc("tailscaleStep", "install"));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "tailscaleStep");
        assert_eq!(parsed["data"]["args"], json!({"arg":"install"}));
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(step.await.unwrap().unwrap(), Value::Null);

        // The commands the core decides refuse a malformed argument before they reach its instance or main.
        let refused = |result: Result<Option<Value>, Fault>| result.err().unwrap().code;
        assert_eq!(
            refused(ipc_connect(ctx(Some(1)), vec![json!(1)]).await),
            "remote_unreachable"
        );
        assert_eq!(
            refused(ipc_block_peer(ctx(Some(1)), vec![]).await),
            "remote_unknown_device"
        );
        assert_eq!(
            refused(ipc_tailscale_action(ctx(Some(1)), vec![json!("login")]).await),
            "invalid_params"
        );
        assert!(frames.try_recv().is_err());

        if let Some(prev) = IPC_PORT.lock().unwrap().take() {
            prev.close();
        }
    }

    /// #254: main binds `remote.ipcPort` again with the same id (every `ready`, or after it lost track of the first
    /// bind): that never fails with "port N is already open", keeps the live port and its asks, and a stale port of the
    /// id (its connection gone) gives way.
    #[tokio::test]
    async fn binding_the_same_port_again_never_fails_and_keeps_what_waits() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        if let Some(prev) = IPC_PORT.lock().unwrap().take() {
            prev.close();
        }
        let (events, _tx, mut frames) = Events::capture();
        bind_ipc_port(&events, 91_254).unwrap();
        let first = IPC_PORT.lock().unwrap().clone().unwrap();
        let step = tokio::spawn(ask_ipc("tailscaleStep", "install"));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();

        bind_ipc_port(&events, 91_254).unwrap();
        let kept = IPC_PORT.lock().unwrap().clone().unwrap();
        assert!(Arc::ptr_eq(&first, &kept));
        assert!(!first.is_closed());
        apply_answer(
            &first,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"ok":1}"#),
        );
        assert_eq!(step.await.unwrap().unwrap(), json!({"ok": 1}));

        // The old connection ended without closing it: the next main's bind of the same number takes its place.
        drop(_tx);
        let (next, _next_tx, _next_frames) = Events::capture();
        bind_ipc_port(&next, 91_254).unwrap();
        let replaced = IPC_PORT.lock().unwrap().clone().unwrap();
        assert!(!Arc::ptr_eq(&first, &replaced));
        assert!(first.is_closed());
        assert!(!replaced.is_closed());

        if let Some(prev) = IPC_PORT.lock().unwrap().take() {
            prev.close();
        }
    }
}
