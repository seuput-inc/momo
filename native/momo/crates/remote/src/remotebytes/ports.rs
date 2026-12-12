//! A paired host tab's dev server in this computer's Preview (Orca H105: paired server forwards). The tab's omp, and
//! the server its commands started, run on the host, so the server listens on the HOST's loopback. Both ends of the
//! byte tunnel are here. The device stands in on the same port if free (so absolute localhost URLs and HMR
//! work), or on an ephemeral port. Each browser connection crosses the authenticated host link directly.
//! Only a port the hosted tab's processes listen on is dialled on the host.
//!
//! Guards on the device: loopback only, and a connection whose first request does not name this loopback port as its
//! Host (DNS rebinding: a web page in the person's browser naming its own domain) is answered 421 and never crosses.

use momo_base::relock::Relock;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};

use crate::remote::devices::preview::Target;

use super::signin::host_name;
use crate::remote::devices::notices::PORT_TUNNEL_EVENT;
use crate::server::{Answer, Call, Fault, PushCall, Reply, Scope, at_once};

/// One read's bytes at most; the link carries each as one event.
const CHUNK: usize = 64 * 1024;
/// A first request head longer than this is no browser's.
const MAX_HEAD: usize = 16 * 1024;
/// Connection numbers for the device’s browser sockets on the paired link.
static NEXT_ACCEPTED: AtomicU64 = AtomicU64::new(1 << 40);

fn unreachable_port() -> Fault {
    Fault::new(
        "port_unavailable",
        "Nothing of this tab listens on that port",
    )
}

struct StandIn {
    target: Target,
    requested: u16,
    port: u16,
    task: AbortHandle,
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Browser {
    target: Target,
    writer: mpsc::UnboundedSender<Vec<u8>>,
}

#[derive(Default)]
struct Device {
    listeners: Vec<StandIn>,
    browsers: HashMap<u64, Browser>,
}

static DEVICE: LazyLock<Mutex<Device>> = LazyLock::new(Mutex::default);

/// Serialize the lookup and nonblocking loopback bind, including with a tab or link ending.
pub(crate) fn stand_in(target: Target, requested: u16) -> Result<String, Fault> {
    let mut device = DEVICE.relock();
    if !target.live() {
        return Err(Fault::new("remote_offline", "The device is offline"));
    }
    let url = |port| format!("http://localhost:{port}/");
    if let Some(held) = device.listeners.iter().find(|held| {
        held.target.link == target.link
            && held.target.tab == target.tab
            && held.requested == requested
    }) {
        return Ok(url(held.port));
    }
    let bind = |port| std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port));
    let failed = |error: std::io::Error| Fault::new("port_unavailable", error.to_string());
    let listener = bind(requested).or_else(|_| bind(0)).map_err(failed)?;
    listener.set_nonblocking(true).map_err(failed)?;
    let port = listener.local_addr().map_err(failed)?.port();
    let listener = TcpListener::from_std(listener).map_err(failed)?;
    let task = tokio::spawn(accept(listener, port, target.clone(), requested)).abort_handle();
    device.listeners.push(StandIn {
        target,
        requested,
        port,
        task,
    });
    Ok(url(port))
}

pub(crate) fn tunnelled_loopback(url: &str) -> bool {
    let Ok(url) = url::Url::parse(url) else {
        return false;
    };
    url.scheme() == "http"
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
        && DEVICE
            .relock()
            .listeners
            .iter()
            .any(|held| Some(held.port) == url.port_or_known_default())
}

pub(crate) fn end(matches: impl Fn(&Target) -> bool) {
    let mut device = DEVICE.relock();
    device.listeners.retain(|held| !matches(&held.target));
    device
        .browsers
        .retain(|_, browser| !matches(&browser.target));
}

async fn accept(listener: TcpListener, port: u16, target: Target, requested: u16) {
    // Dropping this set also ends browsers still waiting for the first HTTP header.
    let mut browsers = JoinSet::new();
    loop {
        tokio::select! {
            Some(_) = browsers.join_next(), if !browsers.is_empty() => {}
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                };
                let target = target.clone();
                browsers.spawn(async move {
                    let _ = stream.set_nodelay(true);
                    if let Some((stream, head)) = guarded(stream, port).await {
                        browse(target, requested, port, stream, head).await;
                    }
                });
            }
        }
    }
}

async fn browse(target: Target, requested: u16, port: u16, stream: TcpStream, head: Vec<u8>) {
    let conn = NEXT_ACCEPTED.fetch_add(1, Ordering::Relaxed);
    let (writer, commands) = mpsc::unbounded_channel();
    {
        let mut device = DEVICE.relock();
        if !device.listeners.iter().any(|held| {
            held.port == port && held.target.link == target.link && held.target.tab == target.tab
        }) {
            return;
        }
        let answer = target.request(
            "host.portTunnel.connect",
            json!({"rtab": target.tab, "port": requested, "conn":conn}),
        );
        device.browsers.insert(conn, Browser { target, writer });
        tokio::spawn(async move {
            if answer.await.is_err() {
                DEVICE.relock().browsers.remove(&conn);
            }
        });
    }
    // The host queues data behind its check. Keep the first read ahead of all later bytes.
    forward(conn, &head);
    if pump(stream, commands, |bytes| forward(conn, bytes)).await {
        browser_closed(conn);
    }
}

fn forward(conn: u64, bytes: &[u8]) {
    let device = DEVICE.relock();
    let Some(browser) = device.browsers.get(&conn) else {
        return;
    };
    let answer = browser.target.request(
        "host.portTunnel.send",
        json!({
            "rtab": browser.target.tab, "conn": conn, "data": STANDARD.encode(bytes)
        }),
    );
    tokio::spawn(async move {
        if answer.await.is_err() {
            browser_closed(conn);
        }
    });
}

fn browser_closed(conn: u64) {
    if let Some(browser) = DEVICE.relock().browsers.remove(&conn) {
        tokio::spawn(browser.target.request(
            "host.portTunnel.close",
            json!({"rtab":browser.target.tab,"conn":conn}),
        ));
    }
}

/// Only the host on this exact link can write to or close a browser socket.
pub(crate) fn receive(link: u64, event: &Value) {
    let Some(conn) = event["conn"].as_f64().map(|c| c as u64) else {
        return;
    };
    let mut device = DEVICE.relock();
    let Some(browser) = device.browsers.get(&conn).filter(|b| b.target.link == link) else {
        return;
    };
    if event["kind"] == "close" {
        device.browsers.remove(&conn);
    } else if let Some(bytes) = event["data"]
        .as_str()
        .and_then(|data| STANDARD.decode(data).ok())
    {
        let _ = browser.writer.send(bytes);
    }
}

/// Reads the connection's first request head and lets it through only when its Host is this loopback port; the bytes
/// read go first through the tunnel.
async fn guarded(mut stream: TcpStream, port: u16) -> Option<(TcpStream, Vec<u8>)> {
    let mut head = Vec::new();
    let mut buffer = [0u8; 4096];
    let end = loop {
        if let Some(end) = head.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
        if head.len() > MAX_HEAD {
            return None;
        }
        let read = stream.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        head.extend_from_slice(&buffer[..read]);
    };
    if loopback_host(&head[..end], port) {
        return Some((stream, head));
    }
    let _ = stream
        .write_all(
            b"HTTP/1.1 421 Misdirected Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
    None
}

/// Whether a request head's Host header names this computer's loopback on `port`.
fn loopback_host(head: &[u8], port: u16) -> bool {
    let text = String::from_utf8_lossy(head);
    let Some(host) = text.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("host")
            .then(|| value.trim().to_owned())
    }) else {
        return false;
    };
    let named = url::Url::parse(&format!("http://{host}"))
        .ok()
        .and_then(|url| url.port_or_known_default());
    matches!(host_name(&host).as_str(), "127.0.0.1" | "localhost") && named == Some(port)
}

/// Host side. The link authenticates the peer and the hosted tab number never gets reused.
/// Register the queue before main asks that tab's RPC client for its own listening ports.
#[derive(Clone, Copy, Deserialize, Hash, Eq, PartialEq)]
struct Key {
    link: u64,
    tab: u64,
    conn: u64,
}

#[derive(Deserialize)]
struct DialParams {
    #[serde(flatten)]
    key: Key,
    ticket: u64,
    port: Option<u16>,
}

struct Dial {
    ticket: u64,
    writer: mpsc::UnboundedSender<Vec<u8>>,
    waiting: Option<mpsc::UnboundedReceiver<Vec<u8>>>,
}

static DIALS: LazyLock<Mutex<HashMap<Key, Dial>>> = LazyLock::new(Mutex::default);

pub fn begin(push: PushCall) {
    let Ok(params) = serde_json::from_str::<DialParams>(push.params.get()) else {
        return;
    };
    let mut dials = DIALS.relock();
    if crate::remote::link_runs(params.key.link) {
        let (writer, waiting) = mpsc::unbounded_channel();
        dials.insert(
            params.key,
            Dial {
                ticket: params.ticket,
                writer,
                waiting: Some(waiting),
            },
        );
    }
}

pub fn forget_tab(tab: u64) {
    DIALS.relock().retain(|key, _| key.tab != tab);
}

pub fn link_ended(link: u64) {
    DIALS.relock().retain(|key, _| key.link != link);
}

/// A late permission check, dial, or EOF cannot touch a replacement socket.
fn current(params: &DialParams, action: impl FnOnce(&mut Dial)) -> bool {
    let mut dials = DIALS.relock();
    let Some(dial) = dials
        .get_mut(&params.key)
        .filter(|d| d.ticket == params.ticket)
    else {
        return false;
    };
    action(dial);
    true
}

fn finish(params: &DialParams, notify: bool) {
    let mut dials = DIALS.relock();
    if dials
        .get(&params.key)
        .is_some_and(|dial| dial.ticket == params.ticket)
    {
        dials.remove(&params.key);
        if notify {
            push_event(params.key, json!({"conn":params.key.conn,"kind":"close"}));
        }
    }
}

fn push_event(key: Key, data: Value) {
    let frame = json!({"t":"evt","event":PORT_TUNNEL_EVENT,"data":data});
    crate::remote::send_on_link(key.link, frame.to_string().into_bytes());
}

/// Main supplies a port only after get_session_ports found it on the tab. None rejects the queued connection.
pub async fn dial(call: Call) -> Result<Reply, Fault> {
    let params: DialParams = call.params()?;
    let mut queued = None;
    current(&params, |dial| queued = dial.waiting.take());
    let commands = queued.ok_or_else(unreachable_port)?;
    let stream = match params.port {
        Some(port) if port != 0 => connect(port, &call.scope).await,
        _ => None,
    };
    let Some(stream) = stream else {
        finish(&params, false);
        return Err(unreachable_port());
    };
    if !current(&params, |_| {}) {
        return Err(unreachable_port());
    }
    tokio::spawn(async move {
        let ended = pump(stream, commands, |bytes| {
            current(&params, |_| {
                push_event(
                    params.key,
                    json!({
                        "conn":params.key.conn,"kind":"data","data":STANDARD.encode(bytes)
                    }),
                )
            });
        })
        .await;
        finish(&params, ended);
    });
    Reply::json(&Value::Null)
}

#[derive(Deserialize)]
struct SendParams {
    #[serde(flatten)]
    key: Key,
    data: String,
}

/// Dispatch on the read loop, including while the port check is pending.
pub fn send(call: Call) -> Answer {
    at_once(call.params::<SendParams>().and_then(|params| {
        let dials = DIALS.relock();
        let dial = dials.get(&params.key).ok_or_else(unreachable_port)?;
        if let Ok(bytes) = STANDARD.decode(params.data) {
            dial.writer.send(bytes).map_err(|_| unreachable_port())?;
        }
        Reply::json(&Value::Null)
    }))
}

pub fn close(push: PushCall) {
    if let Ok(key) = serde_json::from_str::<Key>(push.params.get()) {
        DIALS.relock().remove(&key);
    }
}

async fn connect(port: u16, scope: &Scope) -> Option<TcpStream> {
    let attempt = async {
        match TcpStream::connect(("127.0.0.1", port)).await {
            Ok(stream) => Some(stream),
            Err(_) => TcpStream::connect(("::1", port)).await.ok(),
        }
    };
    let stream = tokio::select! {
        biased;
        () = scope.on_cancel() => None,
        stream = attempt => stream,
    }?;
    let _ = stream.set_nodelay(true);
    Some(stream)
}

/// True when the socket ended first and the other side should hear about it.
async fn pump(
    stream: TcpStream,
    mut commands: mpsc::UnboundedReceiver<Vec<u8>>,
    mut send: impl FnMut(&[u8]),
) -> bool {
    let (mut reader, mut writer) = stream.into_split();
    let mut buffer = vec![0u8; CHUNK];
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(bytes) => {
                    if writer.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                None => {
                    let _ = writer.shutdown().await;
                    return false;
                }
            },
            read = reader.read(&mut buffer) => match read {
                Ok(read) if read > 0 => send(&buffer[..read]),
                _ => break,
            },
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Events;
    use serde_json::value::to_raw_value;

    #[tokio::test]
    async fn a_dial_queues_bytes_during_the_port_check_and_replies_on_its_link() {
        let server = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = server.local_addr().unwrap().port();
        let (events, _keep, _frames) = Events::capture();
        let link = 91_458;
        let mut frames = crate::remote::test_link_frames(link);
        let params = json!({"tab": 8, "link":link, "ticket":11, "conn":7});
        let call = |data: Value| Call {
            params: to_raw_value(&data).unwrap(),
            bin: None,
            events: events.clone(),
            scope: Scope::detached(),
        };
        begin(PushCall {
            params: to_raw_value(&params).unwrap(),
            bin: None,
            events: events.clone(),
        });
        let mut first = params.clone();
        first["data"] = json!(STANDARD.encode(b"GET /"));
        send(call(first)).await.unwrap();
        let mut checked = params.clone();
        checked["port"] = json!(port);
        dial(call(checked)).await.unwrap();
        let (mut served, _) = server.accept().await.unwrap();
        let mut got = [0u8; 5];
        served.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"GET /");
        served.write_all(b"ok").await.unwrap();
        let answer: Value = serde_json::from_slice(&frames.recv().await.unwrap()).unwrap();
        assert_eq!(
            answer,
            json!({"t":"evt","event":"host.portTunnel","data":{"kind":"data","conn":7,"data":STANDARD.encode(b"ok")}})
        );
        drop(served);
        let end: Value = serde_json::from_slice(&frames.recv().await.unwrap()).unwrap();
        assert_eq!(end["data"], json!({"kind":"close","conn":7}));
        crate::remote::test_link_end(link);
    }

    /// A page of another site that rebinds its name to this loopback never reaches the host's server.
    #[tokio::test]
    async fn a_request_for_another_host_name_is_refused_421_and_never_crosses() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut browser = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let request = format!("GET / HTTP/1.1\r\nHost: evil.example:{port}\r\n\r\n");
        browser.write_all(request.as_bytes()).await.unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        assert!(guarded(stream, port).await.is_none());
        let mut reply = Vec::new();
        browser.read_to_end(&mut reply).await.unwrap();
        assert!(String::from_utf8_lossy(&reply).starts_with("HTTP/1.1 421"));
    }

    #[test]
    fn only_this_loopback_port_is_a_host_that_passes() {
        let head = |host: &str| format!("GET / HTTP/1.1\r\nHost: {host}\r\nAccept: */*");
        assert!(loopback_host(head("127.0.0.1:3000").as_bytes(), 3000));
        assert!(loopback_host(head("LOCALHOST:3000").as_bytes(), 3000));
        assert!(!loopback_host(head("localhost:3001").as_bytes(), 3000));
        assert!(!loopback_host(head("app.localhost:3000").as_bytes(), 3000));
        assert!(!loopback_host(head("evil.example:3000").as_bytes(), 3000));
        assert!(!loopback_host(b"GET / HTTP/1.1\r\nAccept: */*", 3000));
    }
}
