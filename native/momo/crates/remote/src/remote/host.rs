//! The host's listener (was `RemoteHost.#listenOn`, `#closeServers`, `#accept` in `src/main/remote/host-server.ts`):
//! the first free candidate port on the address devices dial (its IPv4 tailnet address), then the same port on its
//! other addresses where they take it. Closing the listeners never waits for the links accepted on them, which stay
//! open. Each accepted socket runs the host's handshake; who may connect and the device record are the devices
//! instance's (`devices/gate.rs`, the host's number is its instance's), the hello's answer is main's (`open`).

#[path = "host_hello.rs"]
mod host_hello;

use momo_base::relock::Relock;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::address;
use super::handshake::{self, Bound, GatePass, HostEnd, HostSide, Opened};
use super::identity::Identity;
use super::link::{Command, LinkOptions, Liveness, Reason, TrafficOptions};
use crate::server::{Events, Fault};

const TRAFFIC_LOG: Duration = Duration::from_secs(60);

/// One host (main's `RemoteHost`, by its number).
#[derive(Default)]
pub struct Host {
    listeners: Vec<JoinHandle<()>>,
    /// The links its handshakes became, and the handshakes running.
    links: HashSet<u64>,
    handshakes: HashMap<u64, JoinHandle<()>>,
    logged_port: Option<u32>,
}

impl Host {
    /// A link of this host ended.
    pub fn forget(&mut self, link: u64) {
        self.links.remove(&link);
    }
}

pub struct ListenParams {
    pub host: u64,
    pub addresses: Vec<String>,
    pub port: Option<u32>,
    /// Main's `MOMO_REMOTE_PORT`, read when `port` is absent.
    pub port_setting: Option<String>,
    pub app_version: String,
    pub liveness: Option<Liveness>,
    /// Count each device link's traffic for the runtime log (main has a link log).
    pub traffic: bool,
    pub traffic_ms: Option<u64>,
    /// Tests: ports the system refuses, with the code (`EACCES`), as Windows' excluded ranges do.
    pub refuse: HashMap<String, String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listening {
    pub port: Option<u32>,
    pub listening: Vec<String>,
    pub listen_error: Option<Value>,
}

/// node's code for a failed listen (`EADDRINUSE`, `EACCES`, ...).
fn listen_code(error: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match error.kind() {
        AddrInUse => "EADDRINUSE".into(),
        PermissionDenied => "EACCES".into(),
        AddrNotAvailable => "EADDRNOTAVAIL".into(),
        _ => match error.raw_os_error() {
            Some(code) => format!("E{code}"),
            None => error.to_string(),
        },
    }
}

/// The port cannot be had on this computer, so the next one is tried.
fn port_unavailable(code: &str) -> bool {
    code == "EADDRINUSE" || code == "EACCES"
}

fn log(events: &Events, host: u64, event: &str, details: Value) {
    events.send(
        "remote.log",
        &json!({"host": host, "event": event, "details": details}),
    );
}

async fn bind(params: &ListenParams, port: u32, host: &str) -> Result<TcpListener, String> {
    if let Some(code) = params.refuse.get(&port.to_string()) {
        return Err(code.clone());
    }
    let Ok(port) = u16::try_from(port) else {
        return Err("ERR_SOCKET_BAD_PORT".into());
    };
    TcpListener::bind((host, port))
        .await
        .map_err(|error| listen_code(&error))
}

/// Closes the host's listeners and listens on `addresses` (none: nowhere).
pub async fn listen(
    params: ListenParams,
    events: Events,
    identity: Arc<Identity>,
) -> Result<Listening, Fault> {
    let id = params.host;
    close_listeners(id).await;
    let mut out = Listening {
        port: None,
        listening: Vec::new(),
        listen_error: None,
    };
    let Some(dialed) = params
        .addresses
        .iter()
        .find(|host| address::is_ipv4(host))
        .or(params.addresses.first())
        .cloned()
    else {
        return Ok(out);
    };
    let candidates = address::candidates(
        params
            .port
            .unwrap_or_else(|| address::remote_port(params.port_setting.as_deref())),
    );
    let mut skipped = Vec::new();
    for candidate in &candidates {
        let first = match bind(&params, *candidate, &dialed).await {
            Ok(listener) => listener,
            Err(code) if port_unavailable(&code) => {
                skipped.push(format!("{candidate} {code}"));
                continue;
            }
            Err(code) => {
                // Not a port of its own (the address left this computer meanwhile): the next rebind tries again.
                log(&events, id, "listen-failed", json!({"code": code}));
                return Ok(out);
            }
        };
        let port = first
            .local_addr()
            .map(|a| u32::from(a.port()))
            .unwrap_or(*candidate);
        let mut listeners = vec![first];
        let mut listening = vec![dialed.clone()];
        for host in &params.addresses {
            if *host == dialed {
                continue;
            }
            match bind(&params, port, host).await {
                Ok(listener) => {
                    listeners.push(listener);
                    listening.push(host.clone());
                }
                Err(code) => log(
                    &events,
                    id,
                    "listen-skipped",
                    json!({"port": port, "family": if address::is_ipv4(host) { 4 } else { 6 }, "code": code}),
                ),
            }
        }
        let config = Arc::new(Config {
            host: id,
            app_version: params.app_version.clone(),
            liveness: params.liveness.unwrap_or_default(),
            traffic: params.traffic.then(|| {
                Duration::from_millis(params.traffic_ms.unwrap_or(TRAFFIC_LOG.as_millis() as u64))
            }),
            identity: Arc::clone(&identity),
        });
        let mut state = super::state();
        let entry = state.hosts.entry(id).or_default();
        for listener in listeners {
            let task = tokio::spawn(accept(listener, Arc::clone(&config), events.clone()));
            entry.listeners.push(task);
        }
        let log_port = *candidate != candidates[0] && entry.logged_port != Some(port);
        if log_port {
            entry.logged_port = Some(port);
        }
        drop(state);
        if log_port {
            log(
                &events,
                id,
                "port",
                json!({"port": port, "wanted": candidates[0], "skipped": skipped.join(", ")}),
            );
        }
        out.port = Some(port);
        out.listening = listening;
        return Ok(out);
    }
    log(
        &events,
        id,
        "port-unavailable",
        json!({"skipped": skipped.join(", ")}),
    );
    out.listen_error = Some(json!({"code": "port_in_use", "ports": candidates}));
    Ok(out)
}

/// Stops listening and returns once the sockets are closed (the next listen takes the same port); links accepted on
/// these listeners stay open.
pub async fn close_listeners(host: u64) {
    let listeners: Vec<JoinHandle<()>> = match super::state().hosts.get_mut(&host) {
        Some(entry) => std::mem::take(&mut entry.listeners),
        None => Vec::new(),
    };
    for listener in listeners {
        listener.abort();
        // An aborted task's future, and the listener it owns, are dropped before its handle resolves.
        let _ = listener.await;
    }
}

/// How long [`stop`] waits for the links it ended to finish; a destroyed link ends at its next turn.
const STOP_WAIT: Duration = Duration::from_secs(2);

/// Stops listening and ends every connection of the host, in its handshake or linked, and returns once the links have
/// ended: what a link's end writes (the device's `lastSeenAt`, `devices::link_closed`) is on disk by then, so whoever
/// stopped the host can remove its userData without a write landing in it.
pub async fn stop(host: u64, events: &Events) {
    close_listeners(host).await;
    let (handshakes, ending) = {
        let mut state = super::state();
        let Some(entry) = state.hosts.remove(&host) else {
            return;
        };
        let ending: Vec<_> = entry
            .links
            .into_iter()
            .filter_map(|link| state.links.get(&link).cloned())
            .collect();
        (entry.handshakes, ending)
    };
    for handshake in handshakes.values() {
        handshake.abort();
    }
    for link in &ending {
        link.command(Command::Destroy(Reason::Local));
    }
    for (link, handshake) in handshakes {
        let _ = handshake.await;
        // The open ask installs a link before it waits for main. A handshake aborted there (or while sending
        // the hello) never runs a link task to clear that entry, notify its adapter or release its keep-awake.
        if super::link_runs(link) {
            end_unstarted_link(events, link, Reason::Local);
        }
    }
    let ended = futures_util::future::join_all(ending.iter().map(super::link::Link::ended));
    let _ = tokio::time::timeout(STOP_WAIT, ended).await;
}

/// What every connection of one listening pass shares.
struct Config {
    host: u64,
    app_version: String,
    liveness: Liveness,
    traffic: Option<Duration>,
    identity: Arc<Identity>,
}

async fn accept(listener: TcpListener, config: Arc<Config>, events: Events) {
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            // Out of descriptors and the like: try again shortly rather than spin.
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let link = super::next_id();
        super::devices::accepted(config.host, link);
        // Registered before the task can run, so a stop always finds it. A handshake outlives the listener that
        // accepted it (a rebind never ends a device's connection).
        let mut state = super::state();
        let task = tokio::spawn(connection(
            stream,
            link,
            Arc::clone(&config),
            events.clone(),
        ));
        state
            .hosts
            .entry(config.host)
            .or_default()
            .handshakes
            .insert(link, task);
    }
}

async fn connection(stream: tokio::net::TcpStream, link: u64, config: Arc<Config>, events: Events) {
    let side = Asks {
        host: config.host,
        link,
        events: events.clone(),
        opened: AtomicBool::new(false),
        queue: std::sync::Mutex::new(None),
    };
    let end = handshake::host(
        super::link::Conn::new(stream),
        Arc::clone(&config.identity),
        &config.app_version,
        &side,
    )
    .await;
    let opened = side.opened.load(Ordering::SeqCst);
    if !opened {
        super::devices::dropped(config.host, link);
    }
    let to_close = {
        let mut state = super::state();
        if let Some(entry) = state.hosts.get_mut(&config.host) {
            entry.handshakes.remove(&link);
        }
        match end {
            HostEnd::Linked { mut conn, opened } => {
                let queued = side.queue.relock().take();
                match (state.hosts.get_mut(&config.host), queued) {
                    (Some(entry), Some(queued)) => {
                        entry.links.insert(link);
                        if opened.deflate {
                            conn.deflate_sent(opened.context);
                        }
                        conn.run(
                            link,
                            events.clone(),
                            config.liveness,
                            LinkOptions {
                                listen: true,
                                traffic: config.traffic.map(|every| TrafficOptions { every }),
                                router: Some(super::devices::routes::host_router(
                                    config.host,
                                    link,
                                )),
                            },
                            queued,
                        );
                        Ok(None)
                    }
                    // Stopped while the hello went out.
                    _ => Err(()),
                }
            }
            HostEnd::Closed(conn) => Ok(Some(conn)),
            HostEnd::Dropped => Ok(None),
        }
    };
    let ran = matches!(to_close, Ok(None)) && side.queue.relock().is_none() && opened;
    if opened && !ran {
        end_unstarted_link(&events, link, Reason::Closed);
    }
    if let Ok(Some(conn)) = to_close {
        conn.close().await;
    }
}

/// The host attached a request adapter but no link task will run its teardown.
fn end_unstarted_link(events: &Events, link: u64, reason: Reason) {
    super::forget_link(link);
    super::link_ended(link, reason);
    events.send(
        "remote.closed",
        &json!({"link": link, "reason": reason.as_str()}),
    );
}

/// The host's decisions, asked of main.
struct Asks {
    host: u64,
    link: u64,
    events: Events,
    opened: AtomicBool,
    /// What main sends on the link from its `open` answer on, queued until the link runs.
    queue: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Command>>>,
}

impl HostSide for Asks {
    async fn gate(&self, ip: &str) -> Result<GatePass, String> {
        match super::devices::gate::gate(self.host, ip).await {
            Ok((visitor, name)) => Ok(GatePass { visitor, name }),
            Err(code) => {
                super::devices::gate::refused_at_gate(self.host, self.link, &code, ip);
                Err(code)
            }
        }
    }

    async fn bind(&self, _ip: &str, init: &Value, visitor: &Value) -> Result<Bound, String> {
        let (static_pub, name) =
            super::devices::gate::bind(self.host, self.link, init, visitor).await?;
        Ok(Bound { static_pub, name })
    }

    async fn open(&self, device_id: &str, hello: &Value) -> Option<Opened> {
        let (peer, waited) = super::devices::arriving(self.host, self.link)?;
        let attachment_manifest = super::attachments::advertised(hello);
        let hello = host_hello::parse(hello)?;
        // Registered before main hears of the link, so what it sends as it takes the connection waits for the link.
        let (mut handle, queue) = super::link::channel();
        handle.attachment_manifest = attachment_manifest;
        // What the device reads, before any tab event main sends it.
        if let Ok(slim) = serde_json::to_value(&hello.slim) {
            handle.command(Command::HostTab(super::host_tabs::TabCommand::Slim(slim)));
        }
        super::state().links.insert(self.link, handle);
        *self.queue.relock() = Some(queue);
        let answer = super::ask(
            &self.events,
            "open",
            json!({
                "host": self.host,
                "link": self.link,
                "deviceId": device_id,
                "hello": hello,
                "peer": peer,
                "waitedMs": waited,
            }),
        )
        .await;
        let Some(Value::Object(fields)) =
            answer.and_then(|mut value| value.as_object_mut()?.remove("hello"))
        else {
            super::forget_link(self.link);
            *self.queue.relock() = None;
            return None;
        };
        self.opened.store(true, Ordering::SeqCst);
        Some(Opened {
            name: super::devices::opened(
                self.host,
                self.link,
                hello.name,
                hello.app_version,
                hello.slim.session_lists,
            )?,
            hello: fields,
            deflate: hello.slim.deflate,
            context: hello.slim.deflate_context,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote;

    #[tokio::test]
    async fn stopping_during_the_host_hello_releases_the_queued_link() {
        let host = remote::next_id();
        let link = remote::next_id();
        let (events, _keep, mut frames) = Events::capture();
        let (handle, _queue) = remote::link::channel();
        let handshake = tokio::spawn(std::future::pending::<()>());
        {
            let mut state = remote::state();
            state.links.insert(link, handle);
            state
                .hosts
                .entry(host)
                .or_default()
                .handshakes
                .insert(link, handshake);
        }
        let (ended, mut reason) = tokio::sync::oneshot::channel();
        remote::on_link_end(link, move |why| {
            let _ = ended.send(why);
        });
        stop(host, &events).await;
        assert!(!remote::link_runs(link));
        assert!(matches!(reason.try_recv().unwrap(), Reason::Local));
        let head: Value = serde_json::from_slice(frames.try_recv().unwrap().parts().0).unwrap();
        assert_eq!(head["event"], "remote.closed");
        assert_eq!(head["data"], json!({"link": link, "reason": "local"}));
    }
}
