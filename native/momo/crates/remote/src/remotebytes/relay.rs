//! The one socket to stock's browser relay (`browser_relay_start`, on this computer's loopback), for every Preview
//! page an agent drives: a tab on this computer (was the WebSocket of `src/main/preview/relay-socket.ts`) and a paired
//! device's page whose tab runs here (native-rust ledger R-H, fourth unit; was `src/main/remote/preview-relay-tunnels.ts`).
//! The page's debugger stays with the machine showing it.
//!
//! A tab on this computer: main's `CoreRelaySocket` dials only what it vetted (`relayExtensionUrl`:
//! `ws://127.0.0.1:<port>/ext?token=…`, from the tab's own bridge); this holds the socket, hands main each frame the
//! relay sends (`remotebytes.relay`), and ends the socket when main says or the relay does.
//!
//! A device's page (a tunnel): the table of which hosted tab's relay is where, and which device link an open socket's
//! frames go to, is here. Main tells what the tab's bridge answered (`tunnelRemember`, its own vetted endpoint, never
//! an address a device names) and forwards the device's `host.previewRelay.*` requests by the tab's key; the relay's
//! frames go from this socket's task straight onto the device's link as `host.previewRelay` events, in order with
//! what main sends there. A frame past the link's cap would never cross it (the agent would wait for its answer), so
//! it ends the tunnel and tells the device. When a link ends, the tunnels it carried close here and main hears
//! `remotebytes.tunnelDropped` {scope, key} for each, before the link's `remote.closed`, so it stops that tab's relay.
//! `scope` is one host's number in main (a test runs several), `key` its tab's.

use momo_base::relock::Relock;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use yawc::{Frame, OpCode, Options, WebSocket};

use crate::remote::codec::MAX_FRAME_BYTES;
use crate::remote::devices::notices::PREVIEW_RELAY_EVENT;
use crate::server::{Answer, Call, Events, Fault, PushCall, Reply, Scope, at_once};

enum Command {
    Send(String),
    Close,
}

static SOCKETS: LazyLock<Mutex<HashMap<u64, mpsc::UnboundedSender<Command>>>> =
    LazyLock::new(Mutex::default);

fn sockets() -> MutexGuard<'static, HashMap<u64, mpsc::UnboundedSender<Command>>> {
    SOCKETS.relock()
}

/// A hosted tab's tunnel: its host's number in main and the tab's key there.
type TunnelKey = (u64, String);

/// The open socket of a tunnel and the device link its frames go to.
struct Bound {
    serial: u64,
    link: u64,
    /// Main's, for `remotebytes.tunnelDropped`.
    events: Events,
    commands: mpsc::UnboundedSender<Command>,
}

impl Bound {
    /// Ends the socket; nobody hears of it.
    fn release(self) {
        let _ = self.commands.send(Command::Close);
    }
}

struct Tunnel {
    /// The relay's extension endpoint, as the tab's own bridge answered it.
    target: String,
    bound: Option<Bound>,
    /// The open under way: a close, a new endpoint or a later open makes it fail.
    opening: u64,
}

static TUNNELS: LazyLock<Mutex<HashMap<TunnelKey, Tunnel>>> = LazyLock::new(Mutex::default);

fn tunnels() -> MutexGuard<'static, HashMap<TunnelKey, Tunnel>> {
    TUNNELS.relock()
}

static SERIAL: AtomicU64 = AtomicU64::new(1);

fn unavailable() -> Fault {
    Fault::new("relay_unavailable", "The browser relay did not answer")
}

/// Where a socket's frames go.
enum Sink {
    /// Main, by the number it gave the socket.
    Main { id: u64, events: Events },
    /// A device's link, as `host.previewRelay` events of `rtab`.
    Link {
        tunnel: TunnelKey,
        serial: u64,
        link: u64,
        rtab: String,
    },
}

#[derive(Deserialize)]
struct OpenParams {
    socket: u64,
    target: String,
}

async fn dial(target: &str) -> Option<WebSocket<TcpStream>> {
    let url = url::Url::parse(target).ok()?;
    let stream = TcpStream::connect((url.host_str()?, url.port()?))
        .await
        .ok()?;
    let _ = stream.set_nodelay(true);
    let options = Options::default().with_limits(MAX_FRAME_BYTES, 2 * MAX_FRAME_BYTES);
    WebSocket::handshake(url, stream, options).await.ok()
}

/// Dials `target` unless the call is cancelled first.
async fn dial_unless_cancelled(target: &str, scope: &Scope) -> Result<WebSocket<TcpStream>, Fault> {
    let dialed = tokio::select! {
        biased;
        () = scope.on_cancel() => None,
        socket = dial(target) => socket,
    };
    dialed.ok_or_else(unavailable)
}

/// `remotebytes.relayOpen {socket, target}`: dials the relay; answers once its socket is open, `relay_unavailable`
/// when it did not answer or the call was cancelled first (main closed the socket while it opened, or gave up
/// waiting). Main hears of the socket only after this answers, so nothing else can name it before.
pub async fn open(call: Call) -> Result<Reply, Fault> {
    let params: OpenParams = call.params()?;
    open_socket(
        params.socket,
        &params.target,
        &call.scope,
        call.events.clone(),
    )
    .await?;
    Reply::json(&serde_json::Value::Null)
}

async fn open_socket(id: u64, target: &str, scope: &Scope, events: Events) -> Result<(), Fault> {
    let socket = dial_unless_cancelled(target, scope).await?;
    let (commands, received) = mpsc::unbounded_channel();
    sockets().insert(id, commands);
    tokio::spawn(pump(socket, received, Sink::Main { id, events }));
    Ok(())
}

/// Frames both ways until main closes the socket (nobody hears more) or the relay ends it (its sink hears `close`).
async fn pump(
    mut socket: WebSocket<TcpStream>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    sink: Sink,
) {
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Send(text)) => {
                    if socket.send(Frame::text(text)).await.is_err() {
                        break;
                    }
                }
                Some(Command::Close) | None => {
                    let _ = socket.send(Frame::close(yawc::close::CloseCode::Normal, b"")).await;
                    return;
                }
            },
            frame = socket.next() => match frame {
                Some(frame) if matches!(frame.opcode(), OpCode::Text | OpCode::Binary) => {
                    let data = String::from_utf8_lossy(frame.payload()).into_owned();
                    if !deliver(&sink, &data) {
                        let _ = socket.send(Frame::close(yawc::close::CloseCode::Normal, b"")).await;
                        return;
                    }
                }
                Some(frame) if frame.opcode() != OpCode::Close => {}
                _ => break,
            },
        }
    }
    ended(&sink);
}

/// One `host.previewRelay` event of `rtab`, as the device reads it.
fn link_event(rtab: &str, kind: &str, data: Option<&str>) -> Vec<u8> {
    let string = |text: &str| serde_json::Value::String(text.into()).to_string();
    let mut frame = format!(
        r#"{{"t":"evt","event":{},"data":{{"kind":{},"rtab":{}"#,
        string(PREVIEW_RELAY_EVENT),
        string(kind),
        string(rtab),
    );
    if let Some(data) = data {
        frame.push_str(r#","data":"#);
        frame.push_str(&string(data));
    }
    frame.push_str("}}");
    frame.into_bytes()
}

/// Takes the tunnel's socket when it is still the one `serial` opened.
fn unbind(tunnel: &TunnelKey, serial: u64) -> Option<Bound> {
    let mut tunnels = tunnels();
    let entry = tunnels.get_mut(tunnel)?;
    if entry.bound.as_ref().map(|bound| bound.serial) != Some(serial) {
        return None;
    }
    entry.bound.take()
}

/// One frame from the relay to the sink; false when the socket must end (the frame cannot cross the link).
fn deliver(sink: &Sink, data: &str) -> bool {
    match sink {
        Sink::Main { id, events } => {
            events.send(
                "remotebytes.relay",
                &json!({"socket": id, "kind": "message", "data": data}),
            );
            true
        }
        Sink::Link {
            tunnel,
            serial,
            link,
            rtab,
        } => {
            let frame = link_event(rtab, "message", Some(data));
            if frame.len() > MAX_FRAME_BYTES {
                eprintln!(
                    "momo-core: [remote-host] dropped {PREVIEW_RELAY_EVENT}: frame of {} bytes exceeds the 16 MiB cap",
                    frame.len()
                );
                // The agent would wait for an answer that never comes: the tunnel ends and the device hears it.
                if unbind(tunnel, *serial).is_some() {
                    crate::remote::send_on_link(*link, link_event(rtab, "close", None));
                }
                return false;
            }
            // Closed meanwhile: the device closed it, or its link went.
            let current = tunnels()
                .get(tunnel)
                .and_then(|entry| entry.bound.as_ref())
                .is_some_and(|bound| bound.serial == *serial);
            if current {
                crate::remote::send_on_link(*link, frame);
            }
            true
        }
    }
}

/// The relay ended the socket.
fn ended(sink: &Sink) {
    match sink {
        Sink::Main { id, events } => {
            sockets().remove(id);
            events.send("remotebytes.relay", &json!({"socket": id, "kind": "close"}));
        }
        Sink::Link {
            tunnel,
            serial,
            link,
            rtab,
        } => {
            if unbind(tunnel, *serial).is_some() {
                crate::remote::send_on_link(*link, link_event(rtab, "close", None));
            }
        }
    }
}

#[derive(Deserialize)]
struct SendParams {
    socket: u64,
    data: String,
}

/// `remotebytes.relaySend {socket, data}`: one text frame from the page's extension to the relay.
pub fn send(push: PushCall) {
    let Ok(params) = serde_json::from_str::<SendParams>(push.params.get()) else {
        return;
    };
    send_frame(params.socket, params.data);
}

/// Queues a local Preview relay frame on its open socket, in the same FIFO as main's replies.
pub fn send_frame(id: u64, data: String) {
    if let Some(socket) = sockets().get(&id) {
        let _ = socket.send(Command::Send(data));
    }
}

#[derive(Deserialize)]
struct CloseParams {
    socket: u64,
}

/// `remotebytes.relayClose {socket}`: main closed the socket; nothing more is sent about it.
pub fn close(push: PushCall) {
    let Ok(params) = serde_json::from_str::<CloseParams>(push.params.get()) else {
        return;
    };
    if let Some(socket) = sockets().remove(&params.socket) {
        let _ = socket.send(Command::Close);
    }
}

#[derive(Deserialize)]
struct TunnelParams {
    scope: u64,
    key: String,
}

impl TunnelParams {
    fn key(self) -> TunnelKey {
        (self.scope, self.key)
    }
}

#[derive(Deserialize)]
struct RememberParams {
    scope: u64,
    key: String,
    target: Option<String>,
}

/// `remotebytes.tunnelRemember {scope, key, target}`: the tab's `browser_relay_start` answered; `target` is what a
/// later open dials (`null`: the answer named none, so nothing can be opened). An open socket of the tab ends.
pub fn tunnel_remember(push: PushCall) {
    let Ok(params) = serde_json::from_str::<RememberParams>(push.params.get()) else {
        return;
    };
    remember((params.scope, params.key), params.target);
}

fn remember(key: TunnelKey, target: Option<String>) {
    let mut tunnels = tunnels();
    let old = match target {
        Some(target) => tunnels.insert(
            key,
            Tunnel {
                target,
                bound: None,
                opening: 0,
            },
        ),
        None => tunnels.remove(&key),
    };
    drop(tunnels);
    if let Some(bound) = old.and_then(|old| old.bound) {
        bound.release();
    }
}

/// `remotebytes.tunnelForget {scope, key}` → `{had}`: the tab's relay stopped or the tab went; its socket ends and
/// its endpoint is forgotten. `had`: an endpoint was remembered (main then asks the tab's omp to stop its relay).
fn tunnel_forget(call: Call) -> Answer {
    at_once(call.params::<TunnelParams>().and_then(|params| {
        let had = forget(&params.key());
        Reply::json(&json!({"had": had}))
    }))
}

fn forget(key: &TunnelKey) -> bool {
    let removed = tunnels().remove(key);
    let had = removed.is_some();
    if let Some(bound) = removed.and_then(|tunnel| tunnel.bound) {
        bound.release();
    }
    had
}

#[derive(Deserialize)]
struct TunnelOpenParams {
    scope: u64,
    key: String,
    /// The device's link (main's `Link.id`) the relay's frames go to.
    link: u64,
    rtab: String,
}

/// `remotebytes.tunnelOpen {scope, key, link, rtab}`: dials the tab's remembered relay; answers once its socket is
/// open, `relay_unavailable` when the tab has no relay, the relay did not answer, or a close, a new endpoint, a later
/// open, the link's end or the call's cancel came first.
async fn tunnel_open(call: Call) -> Result<Reply, Fault> {
    let params: TunnelOpenParams = call.params()?;
    let key = (params.scope, params.key);
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let (target, old) = {
        let mut tunnels = tunnels();
        let Some(tunnel) = tunnels.get_mut(&key) else {
            return Err(Fault::new(
                "relay_unavailable",
                "This tab has no browser relay running",
            ));
        };
        tunnel.opening = serial;
        (tunnel.target.clone(), tunnel.bound.take())
    };
    if let Some(old) = old {
        old.release();
    }
    let socket = dial_unless_cancelled(&target, &call.scope).await?;
    let (commands, received) = mpsc::unbounded_channel();
    {
        let mut tunnels = tunnels();
        let Some(tunnel) = tunnels.get_mut(&key) else {
            return Err(unavailable());
        };
        // Checked under the table's lock: a link that ends after this finds the socket bound (`link_ended`).
        if tunnel.opening != serial
            || tunnel.target != target
            || !crate::remote::link_runs(params.link)
        {
            return Err(unavailable());
        }
        tunnel.bound = Some(Bound {
            serial,
            link: params.link,
            events: call.events.clone(),
            commands,
        });
    }
    tokio::spawn(pump(
        socket,
        received,
        Sink::Link {
            tunnel: key,
            serial,
            link: params.link,
            rtab: params.rtab,
        },
    ));
    Reply::json(&serde_json::Value::Null)
}

#[derive(Deserialize)]
struct TunnelSendParams {
    scope: u64,
    key: String,
    data: String,
}

/// `remotebytes.tunnelSend {scope, key, data}`: one text frame from the device's extension to the relay, in the
/// order main forwards them; `relay_unavailable` when no socket is open.
fn tunnel_send(call: Call) -> Answer {
    at_once(call.params::<TunnelSendParams>().and_then(|params| {
        let tunnels = tunnels();
        let bound = tunnels
            .get(&(params.scope, params.key))
            .and_then(|tunnel| tunnel.bound.as_ref())
            .ok_or_else(|| Fault::new("relay_unavailable", "The browser relay is not open"))?;
        let _ = bound.commands.send(Command::Send(params.data));
        Reply::json(&serde_json::Value::Null)
    }))
}

/// `remotebytes.tunnelClose {scope, key}`: the device closed its end (an open under way fails); the endpoint stays
/// remembered while the tab's relay runs, and the device hears nothing more.
pub fn tunnel_close(push: PushCall) {
    let Ok(params) = serde_json::from_str::<TunnelParams>(push.params.get()) else {
        return;
    };
    let bound = {
        let mut tunnels = tunnels();
        tunnels.get_mut(&params.key()).and_then(|tunnel| {
            tunnel.opening = 0;
            tunnel.bound.take()
        })
    };
    if let Some(bound) = bound {
        bound.release();
    }
}

#[derive(Deserialize)]
struct DisposeParams {
    scope: u64,
}

/// `remotebytes.tunnelDispose {scope}`: main's host went; every tunnel of it ends and is forgotten.
pub fn tunnel_dispose(push: PushCall) {
    let Ok(params) = serde_json::from_str::<DisposeParams>(push.params.get()) else {
        return;
    };
    let mut gone = Vec::new();
    tunnels().retain(|(scope, _), tunnel| {
        if *scope != params.scope {
            return true;
        }
        gone.extend(tunnel.bound.take());
        false
    });
    for bound in gone {
        bound.release();
    }
}

/// Device link `link` ended: the tunnels it carried close, and main hears each (`remotebytes.tunnelDropped`) to stop
/// that tab's relay, as the device's own Take over would. Called before the link's `remote.closed` is sent.
pub fn link_ended(link: u64) {
    let mut dropped = Vec::new();
    for ((scope, key), tunnel) in tunnels().iter_mut() {
        if tunnel
            .bound
            .as_ref()
            .is_some_and(|bound| bound.link == link)
        {
            dropped.extend(
                tunnel
                    .bound
                    .take()
                    .map(|bound| (*scope, key.clone(), bound)),
            );
        }
    }
    for (scope, key, bound) in dropped {
        bound.events.send(
            "remotebytes.tunnelDropped",
            &json!({"scope": scope, "key": key}),
        );
        bound.release();
    }
}

pub fn register(registry: &mut crate::server::Registry) {
    registry.add("remotebytes.relayOpen", |call| Box::pin(open(call)));
    registry.add_push("remotebytes.relaySend", send);
    registry.add_push("remotebytes.relayClose", close);
    registry.add_push("remotebytes.tunnelRemember", tunnel_remember);
    registry.add("remotebytes.tunnelForget", tunnel_forget);
    registry.add("remotebytes.tunnelOpen", |call| Box::pin(tunnel_open(call)));
    registry.add("remotebytes.tunnelSend", tunnel_send);
    registry.add_push("remotebytes.tunnelClose", tunnel_close);
    registry.add_push("remotebytes.tunnelDispose", tunnel_dispose);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A relay that takes the connection and never answers the upgrade: a cancelled open ends at once and leaves
    /// no socket behind.
    #[tokio::test]
    async fn a_cancelled_open_ends_a_stalled_handshake_and_keeps_nothing() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let held = tokio::spawn(async move { listener.accept().await.map(|(stream, _)| stream) });
        let scope = Scope::detached();
        let (events, _frames, _received) = Events::capture();
        let target = format!("ws://127.0.0.1:{port}/ext?token=abcdefghijklmnop");
        let opening = {
            let scope = scope.clone();
            tokio::spawn(async move { open_socket(901, &target, &scope, events).await })
        };
        let _stream = held.await.unwrap().unwrap();
        scope.cancel();
        let opened = tokio::time::timeout(Duration::from_secs(5), opening)
            .await
            .expect("the open ends once cancelled")
            .unwrap();
        assert_eq!(opened.unwrap_err().code, "relay_unavailable");
        assert!(!sockets().contains_key(&901));
    }

    /// Closed before it started dialing: no socket is made.
    #[tokio::test]
    async fn an_open_cancelled_before_it_dials_makes_no_socket() {
        let scope = Scope::detached();
        scope.cancel();
        let (events, _frames, _received) = Events::capture();
        let opened = open_socket(
            902,
            "ws://127.0.0.1:9/ext?token=abcdefghijklmnop",
            &scope,
            events,
        )
        .await;
        assert_eq!(opened.unwrap_err().code, "relay_unavailable");
        assert!(!sockets().contains_key(&902));
    }

    /// Stock's relay stand-in: takes one connection and answers its upgrade.
    async fn relay_server() -> (u16, tokio::task::JoinHandle<WebSocket<TcpStream>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).await.unwrap();
                head.push(byte[0]);
            }
            let head = String::from_utf8(head).unwrap();
            let key = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("sec-websocket-key")
                        .then(|| value.trim().to_owned())
                })
                .unwrap();
            use base64::Engine as _;
            use sha1::Digest as _;
            let mut sha = sha1::Sha1::new();
            sha.update(key.as_bytes());
            sha.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
            let digest = base64::engine::general_purpose::STANDARD.encode(sha.finalize());
            let answer = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {digest}\r\n\r\n"
            );
            stream.write_all(answer.as_bytes()).await.unwrap();
            WebSocket::from_stream(stream, yawc::Role::Server, Options::default()).unwrap()
        });
        (port, accepted)
    }

    fn call(params: serde_json::Value, events: &Events) -> Call {
        Call {
            params: serde_json::value::RawValue::from_string(params.to_string()).unwrap(),
            bin: None,
            scope: Scope::detached(),
            events: events.clone(),
        }
    }

    async fn next_frame(frames: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> serde_json::Value {
        let frame = tokio::time::timeout(Duration::from_secs(5), frames.recv())
            .await
            .expect("a frame on the link")
            .unwrap();
        serde_json::from_slice(&frame).unwrap()
    }

    async fn next_text(socket: &mut WebSocket<TcpStream>) -> Option<String> {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
                .await
                .expect("the relay hears something")?;
            match frame.opcode() {
                OpCode::Text => return Some(String::from_utf8_lossy(frame.payload()).into_owned()),
                OpCode::Close => return None,
                _ => {}
            }
        }
    }

    fn sending(scope: u64, data: &str) -> Result<Reply, Fault> {
        let (events, _frames, _received) = Events::capture();
        futures_util::FutureExt::now_or_never(tunnel_send(call(
            json!({"scope": scope, "key": "k", "data": data}),
            &events,
        )))
        .unwrap()
    }

    /// The fault of a send with no open socket.
    fn send_refused(scope: u64) -> Fault {
        match sending(scope, "x") {
            Ok(_) => panic!("a send with no open socket went"),
            Err(fault) => fault,
        }
    }

    /// No endpoint remembered (nothing started, or the bridge named none): nothing is dialed.
    #[tokio::test]
    async fn a_tunnel_without_a_remembered_relay_is_refused() {
        let (events, _frames, _received) = Events::capture();
        let refused = tunnel_open(call(
            json!({"scope": 910, "key": "k", "link": 1, "rtab": "t1"}),
            &events,
        ))
        .await;
        let fault = refused.err().unwrap();
        assert_eq!(fault.code, "relay_unavailable");
        assert_eq!(fault.message, "This tab has no browser relay running");
        remember((910, "k".into()), None);
        assert!(
            tunnel_open(call(
                json!({"scope": 910, "key": "k", "link": 1, "rtab": "t1"}),
                &events
            ))
            .await
            .is_err()
        );
        assert_eq!(send_refused(910).message, "The browser relay is not open");
    }

    /// The relay's frames go onto the device's link as `host.previewRelay` events; the device's go to the relay; the
    /// relay's end reaches the device and the socket is gone.
    #[tokio::test]
    async fn a_tunnel_carries_frames_between_the_relay_and_the_link() {
        let (port, accepted) = relay_server().await;
        let link = 9_100_001;
        let mut frames = crate::remote::test_link_frames(link);
        let (events, _keep, _received) = Events::capture();
        remember(
            (911, "k".into()),
            Some(format!("ws://127.0.0.1:{port}/ext?token=abcdefghijklmnop")),
        );
        tunnel_open(call(
            json!({"scope": 911, "key": "k", "link": link, "rtab": "t1"}),
            &events,
        ))
        .await
        .unwrap();
        let mut relay = accepted.await.unwrap();

        sending(911, r#"{"t":"hello"}"#).unwrap();
        assert_eq!(
            next_text(&mut relay).await.as_deref(),
            Some(r#"{"t":"hello"}"#)
        );

        relay
            .send(Frame::text(r#"{"t":"rpc","id":1}"#))
            .await
            .unwrap();
        assert_eq!(
            next_frame(&mut frames).await,
            json!({"t": "evt", "event": "host.previewRelay", "data": {"kind": "message", "rtab": "t1", "data": r#"{"t":"rpc","id":1}"#}})
        );

        relay
            .send(Frame::close(yawc::close::CloseCode::Normal, b""))
            .await
            .unwrap();
        assert_eq!(
            next_frame(&mut frames).await,
            json!({"t": "evt", "event": "host.previewRelay", "data": {"kind": "close", "rtab": "t1"}})
        );
        assert_eq!(send_refused(911).code, "relay_unavailable");
        // The endpoint stays while the tab's relay runs; forgetting it says it was there.
        assert!(forget(&(911, "k".into())));
        assert!(!forget(&(911, "k".into())));
        crate::remote::test_link_end(link);
    }

    /// The link that carried the tunnel ends: the socket closes and main hears which tab's relay to stop.
    #[tokio::test]
    async fn a_link_that_ends_drops_its_tunnels_and_tells_main() {
        let (port, accepted) = relay_server().await;
        let link = 9_100_002;
        let _frames = crate::remote::test_link_frames(link);
        let (events, _keep, mut received) = Events::capture();
        remember(
            (912, "k".into()),
            Some(format!("ws://127.0.0.1:{port}/ext?token=abcdefghijklmnop")),
        );
        tunnel_open(call(
            json!({"scope": 912, "key": "k", "link": link, "rtab": "t1"}),
            &events,
        ))
        .await
        .unwrap();
        let mut relay = accepted.await.unwrap();

        crate::remote::test_link_end(link);
        assert_eq!(next_text(&mut relay).await, None);
        let told = received.recv().await.unwrap();
        let told: serde_json::Value = serde_json::from_slice(told.parts().0).unwrap();
        assert_eq!(told["event"], "remotebytes.tunnelDropped");
        assert_eq!(told["data"], json!({"scope": 912, "key": "k"}));
        assert_eq!(send_refused(912).code, "relay_unavailable");
        // A link that is gone takes no new tunnel.
        let (port, _accepted) = relay_server().await;
        remember(
            (912, "k".into()),
            Some(format!("ws://127.0.0.1:{port}/ext?token=abcdefghijklmnop")),
        );
        let refused = tunnel_open(call(
            json!({"scope": 912, "key": "k", "link": link, "rtab": "t1"}),
            &events,
        ))
        .await;
        assert_eq!(refused.err().unwrap().code, "relay_unavailable");
        tunnel_dispose_scope(912);
    }

    /// A frame the link cannot carry ends the tunnel: the device hears `close`, the relay's socket ends.
    #[tokio::test]
    async fn a_frame_past_the_link_cap_ends_the_tunnel() {
        let link = 9_100_003;
        let mut frames = crate::remote::test_link_frames(link);
        let (events, _keep, _received) = Events::capture();
        let (commands, mut closed) = mpsc::unbounded_channel();
        let key: TunnelKey = (913, "k".into());
        tunnels().insert(
            key.clone(),
            Tunnel {
                target: "ws://127.0.0.1:9/ext".into(),
                bound: Some(Bound {
                    serial: 77,
                    link,
                    events,
                    commands,
                }),
                opening: 77,
            },
        );
        let sink = Sink::Link {
            tunnel: key.clone(),
            serial: 77,
            link,
            rtab: "t1".into(),
        };
        assert!(deliver(&sink, "small"));
        assert_eq!(next_frame(&mut frames).await["data"]["data"], "small");
        assert!(!deliver(&sink, &"x".repeat(MAX_FRAME_BYTES)));
        assert_eq!(
            next_frame(&mut frames).await,
            json!({"t": "evt", "event": "host.previewRelay", "data": {"kind": "close", "rtab": "t1"}})
        );
        assert!(tunnels().get(&key).unwrap().bound.is_none());
        // The socket's own task sends the relay its close; nothing else was asked of it.
        assert!(closed.try_recv().is_err());
        crate::remote::test_link_end(link);
        tunnel_dispose_scope(913);
    }

    fn tunnel_dispose_scope(scope: u64) {
        let (events, _frames, _received) = Events::capture();
        tunnel_dispose(PushCall {
            params: serde_json::value::RawValue::from_string(json!({"scope": scope}).to_string())
                .unwrap(),
            bin: None,
            events,
        });
    }
}
