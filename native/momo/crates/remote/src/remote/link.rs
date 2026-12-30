//! One framed connection (was `Link` in `src/main/remote/wire.ts`). A `Conn` is a socket in its handshake: plain
//! messages pulled one at a time, encryption switched on with `secure`. `Conn::into_link` hands it to a task that
//! answers pings, drops a peer silent for `dead_ms`, and gives main every other message once main listens. Payloads
//! stay raw until delivered, so frames that arrived with the last plain message are opened under the keys installed
//! after it.
//!
//! Main holds a link by its number: `remote.send` (the message's JSON as the push's bytes), `remote.deflate`,
//! `remote.listen`, `remote.check`, `remote.close`, `remote.destroy` (pushes, in the order main sent them). The link
//! tells main `remote.message` (the JSON as the event's bytes), `remote.checked` and `remote.closed`.

use momo_base::relock::Relock;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio::time::{Instant, MissedTickBehavior, sleep_until};

use super::codec::{self, FrameDecoder, Incoming, Opener, Outgoing, Sealer};
use super::host_tabs::{self, HostTabs, TabCommand};
use super::traffic::{Direction, LinkTraffic};
use crate::server::Events;

/// How long a graceful close waits for the peer before destroying the socket.
const CLOSE_GRACE: Duration = Duration::from_secs(1);
const PING: &[u8] = br#"{"t":"ping"}"#;
const PONG: &[u8] = br#"{"t":"pong"}"#;

/// A link's beats: a ping every `ping_ms` once it listens, dead after `dead_ms` without a frame. Tests shorten them.
#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Liveness {
    pub ping_ms: u64,
    pub dead_ms: u64,
}

impl Default for Liveness {
    fn default() -> Liveness {
        Liveness {
            ping_ms: 10_000,
            dead_ms: 30_000,
        }
    }
}

/// Why a link ended: the peer or the network closed it, silence, a bad frame, or this side ended it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Closed,
    Dead,
    Protocol,
    Local,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Closed => "closed",
            Reason::Dead => "dead",
            Reason::Protocol => "protocol",
            Reason::Local => "local",
        }
    }

    pub fn parse(text: &str) -> Reason {
        match text {
            "closed" => Reason::Closed,
            "dead" => Reason::Dead,
            "protocol" => Reason::Protocol,
            _ => Reason::Local,
        }
    }
}

/// Why a handshake read failed: the words `Link.receive` rejected with.
#[derive(Debug, PartialEq, Eq)]
pub enum ReceiveError {
    TimedOut,
    Closed,
}

impl ReceiveError {
    pub fn message(&self) -> &'static str {
        match self {
            ReceiveError::TimedOut => "handshake timed out",
            ReceiveError::Closed => "connection closed",
        }
    }
}

/// A socket in its handshake.
pub struct Conn {
    pub(super) attachment_manifest: bool,
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    decoder: FrameDecoder,
    pending: VecDeque<Vec<u8>>,
    /// The socket ended or a frame was bad: nothing more is read, and what is pending is all there is.
    ended: bool,
    sealer: Option<Sealer>,
    opener: Option<Opener>,
    outgoing: Outgoing,
    incoming: Incoming,
}

impl Conn {
    pub fn new(stream: TcpStream) -> Conn {
        let _ = stream.set_nodelay(true);
        let (reader, writer) = stream.into_split();
        Conn {
            attachment_manifest: false,
            reader,
            writer,
            decoder: FrameDecoder::new(),
            pending: VecDeque::new(),
            ended: false,
            sealer: None,
            opener: None,
            outgoing: Outgoing::new(),
            incoming: Incoming::new(),
        }
    }

    /// The peer's address, `::ffff:` dropped as the host's gate reads it.
    pub fn peer_ip(&self) -> String {
        let ip = self
            .reader
            .peer_addr()
            .map(|address| address.ip().to_string())
            .unwrap_or_default();
        match ip.get(..7) {
            Some(prefix) if prefix.eq_ignore_ascii_case("::ffff:") => ip[7..].to_owned(),
            _ => ip,
        }
    }

    /// Sends one message, sealed once `secure` ran. A message past the frame cap is not sent.
    pub async fn send<T: Serialize>(&mut self, message: &T) -> std::io::Result<()> {
        let json = serde_json::to_vec(message).map_err(std::io::Error::other)?;
        self.send_json(&json).await
    }

    pub async fn send_json(&mut self, json: &[u8]) -> std::io::Result<()> {
        let payload = match &mut self.sealer {
            Some(sealer) => sealer.seal(json),
            None => json.to_vec(),
        };
        let frame = codec::encode_frame(&payload)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        self.writer.write_all(&frame).await
    }

    /// Encrypt everything sent and require everything received to open from now on.
    pub fn secure(&mut self, send: &[u8; 32], receive: &[u8; 32]) {
        self.sealer = Some(Sealer::new(send));
        self.opener = Some(Opener::new(receive));
    }

    /// The next message (its JSON), within `timeout`. A frame that does not decode ends the read as the link's
    /// destroy did (`connection closed`).
    pub async fn receive(&mut self, timeout: Duration) -> Result<(Value, Vec<u8>), ReceiveError> {
        let deadline = Instant::now() + timeout;
        // An inline buffer makes every caller reserve another 16 KiB per await in debug builds.
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            if let Some(payload) = self.pending.pop_front() {
                let secure = self.opener.is_some();
                let decoded = match &mut self.opener {
                    Some(opener) => opener.open(&payload).ok(),
                    None => Some(payload),
                }
                .and_then(|body| {
                    self.incoming
                        .json(&body, secure)
                        .ok()
                        .map(|json| json.into_owned())
                });
                let parsed = decoded.and_then(|json| {
                    codec::message_type(&json).ok()?;
                    serde_json::from_slice::<Value>(&json)
                        .ok()
                        .map(|value| (value, json))
                });
                return match parsed {
                    Some(message) => Ok(message),
                    None => {
                        self.pending.clear();
                        self.ended = true;
                        Err(ReceiveError::Closed)
                    }
                };
            }
            if self.ended {
                return Err(ReceiveError::Closed);
            }
            let read = tokio::select! {
                read = self.reader.read(&mut chunk) => read,
                () = sleep_until(deadline) => return Err(ReceiveError::TimedOut),
            };
            match read {
                Ok(0) | Err(_) => self.ended = true,
                Ok(n) => match self.decoder.push(&chunk[..n]) {
                    Ok(frames) => self.pending.extend(frames),
                    Err(_) => {
                        self.pending.clear();
                        self.ended = true;
                    }
                },
            }
        }
    }

    /// Flushes what was sent and ends the socket, waiting up to a second for the peer.
    pub async fn close(mut self) {
        let _ = self.writer.shutdown().await;
        let mut sink = [0u8; 4096];
        let _ = tokio::time::timeout(CLOSE_GRACE, async {
            while matches!(self.reader.read(&mut sink).await, Ok(n) if n > 0) {}
        })
        .await;
    }

    /// Runs the link from here on. Nothing is delivered before main's `remote.listen` (or `listen` here).
    pub fn into_link(
        self,
        id: u64,
        events: Events,
        liveness: Liveness,
        options: LinkOptions,
    ) -> Link {
        let (link, start) = self.prepare_link(events, liveness, options);
        start(id);
        link
    }

    /// Let the client publish its handle before starting I/O. Keep the handle's
    /// signals even if a check or shutdown arrives before the task runs.
    pub(super) fn prepare_link(
        self,
        events: Events,
        liveness: Liveness,
        options: LinkOptions,
    ) -> (Link, impl FnOnce(u64)) {
        let (mut link, receiver) = channel();
        link.attachment_manifest = self.attachment_manifest;
        let signals = link.signals.clone();
        (link, move |id| {
            let (task, writer) = self.task(id, events, liveness, options);
            task.start(writer, receiver, Some(signals));
        })
    }

    /// Runs the link on commands queued before it ran (a host's link main took before its hello went out).
    pub fn run(
        self,
        id: u64,
        events: Events,
        liveness: Liveness,
        options: LinkOptions,
        receiver: mpsc::UnboundedReceiver<Command>,
    ) {
        let (task, writer) = self.task(id, events, liveness, options);
        task.start(writer, receiver, None);
    }

    fn task(
        self,
        id: u64,
        events: Events,
        liveness: Liveness,
        options: LinkOptions,
    ) -> (Task, OwnedWriteHalf) {
        let Conn {
            attachment_manifest: _,
            reader,
            writer,
            decoder,
            pending,
            ended,
            sealer,
            opener,
            outgoing,
            incoming,
        } = self;
        let task = Task {
            id,
            events,
            liveness,
            reader: Reader {
                reader,
                decoder,
                pending,
                ended,
                opener,
                incoming,
            },
            sender: Sender { sealer, outgoing },
            listening: options.listen,
            router: options.router,
            traffic: options.traffic,
            tap: false,
            closing: None,
            check: None,
            check_replies: Vec::new(),
            last_received: Instant::now(),
            host_tabs: HostTabs::default(),
        };
        (task, writer)
    }

    /// Turns deflating on before the link runs (the host, after its hello).
    pub fn deflate_sent(&mut self, context: bool) {
        self.outgoing.deflate(context);
    }

    /// Sends long base64 as its bytes before the link runs: the peer said it reads them (`RAW_BASE64`).
    pub fn raw_sent(&mut self) {
        self.outgoing.raw();
    }
}

#[derive(Default)]
pub struct LinkOptions {
    /// Deliver and ping from the start (the host, whose main already holds the connection).
    pub listen: bool,
    /// Count what crosses for the traffic line (the host's device links), flushed every `every`.
    pub traffic: Option<TrafficOptions>,
    /// Frames the core reads itself from the first one on (a host link: a device's order exchange), as `Route`.
    pub router: Option<Router>,
}

pub struct TrafficOptions {
    pub every: Duration,
}

pub enum Command {
    Send(Vec<u8>),
    /// Tell main each frame's wire bytes from now on (`remote.wire`, and `bytes` on each message): the harnesses.
    Tap,
    Deflate {
        context: bool,
    },
    Listen,
    /// Frames the core reads itself go to `router` first (a device's link: the core's request map and its tabs'
    /// `tab.event`); what it declines goes to main. Delivers from now on, as `Listen` does.
    Route(Router),
    Check {
        window: Duration,
        /// Told whether a frame came in time (core-side callers: a reconnecting client's wake); a link that ends first
        /// drops it, which reads as not alive.
        reply: Option<oneshot::Sender<bool>>,
    },
    Close,
    Destroy(Reason),
    /// A host link's tab events (`host_tabs.rs`), encoded and sent here in order with `Send`.
    HostTab(TabCommand),
}

/// Reads a delivered frame (its `t`, its JSON) before main; true when the core took it. A host router may project the params of a request it forwards.
pub type Router = std::sync::Arc<dyn Fn(&str, &mut Vec<u8>) -> bool + Send + Sync>;

/// A link's handle and the queue its task will read.
pub fn channel() -> (Link, mpsc::UnboundedReceiver<Command>) {
    let (commands, receiver) = mpsc::unbounded_channel();
    (
        Link {
            attachment_manifest: false,
            commands,
            stream: Default::default(),
            signals: Default::default(),
        },
        receiver,
    )
}

/// These deadlines and destruction must reach the link even while the
/// ordered command queue is paused behind a full socket writer.
#[derive(Default)]
struct Signals {
    changed: Notify,
    pending: Mutex<PendingSignals>,
}

#[derive(Default)]
struct PendingSignals {
    destroy: Option<Reason>,
    close: Option<Instant>,
    check: Option<Instant>,
    replies: Vec<oneshot::Sender<bool>>,
}

/// A running link's handle.
#[derive(Clone)]
pub struct Link {
    pub(super) attachment_manifest: bool,
    commands: mpsc::UnboundedSender<Command>,
    stream: Arc<Mutex<host_tabs::StreamQueue>>,
    signals: Arc<Signals>,
}

impl Link {
    pub fn command(&self, command: Command) {
        if self.commands.is_closed() {
            return;
        }
        match command {
            Command::Destroy(reason) => {
                self.signals.pending.relock().destroy.get_or_insert(reason);
                self.signals.changed.notify_one();
                return;
            }
            Command::Check { window, reply } => {
                let mut pending = self.signals.pending.relock();
                pending.check.get_or_insert(Instant::now() + window);
                pending.replies.extend(reply);
                self.signals.changed.notify_one();
                return;
            }
            Command::Close => {
                // Arm the grace deadline immediately. The FIFO marker still
                // flushes all earlier commands before shutting down the writer.
                self.signals
                    .pending
                    .relock()
                    .close
                    .get_or_insert(Instant::now() + CLOSE_GRACE);
                self.signals.changed.notify_one();
            }
            _ => {}
        }
        let mut stream = self.stream.relock();
        if let Some(command) = stream.enqueue(command, &self.stream) {
            let _ = self.commands.send(command);
        }
    }

    /// Resolves once the link's task is gone: its end told (`link_ended`, and what that wrote) and its commands
    /// receiver dropped with it. A link that never ran resolves when whoever held its receiver drops it.
    pub async fn ended(&self) {
        self.commands.closed().await;
    }

    /// A link whose commands the test reads instead of a socket.
    #[cfg(test)]
    pub fn detached() -> (Link, mpsc::UnboundedReceiver<Command>) {
        channel()
    }
}

#[derive(Serialize)]
struct LinkRef {
    link: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<usize>,
}

#[derive(Serialize)]
struct Wire {
    link: u64,
    tx: bool,
    bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    t: Option<&'static str>,
}

#[derive(Serialize)]
struct Closed {
    link: u64,
    reason: &'static str,
}

#[derive(Serialize)]
struct Checked {
    link: u64,
    alive: bool,
}

#[derive(Serialize)]
struct TrafficLine {
    link: u64,
    details: serde_json::Map<String, Value>,
}

/// The receiving half of a running link.
struct Reader {
    reader: OwnedReadHalf,
    decoder: FrameDecoder,
    pending: VecDeque<Vec<u8>>,
    ended: bool,
    opener: Option<Opener>,
    incoming: Incoming,
}

/// The sending half: what seals and deflates; the socket's writer is its own task.
struct Sender {
    sealer: Option<Sealer>,
    outgoing: Outgoing,
}

struct Task {
    id: u64,
    events: Events,
    liveness: Liveness,
    reader: Reader,
    sender: Sender,
    listening: bool,
    router: Option<Router>,
    traffic: Option<TrafficOptions>,
    tap: bool,
    /// When a graceful close gives up on the peer.
    closing: Option<Instant>,
    /// When a liveness check drops the link.
    check: Option<Instant>,
    /// Who waits on the check under way, beside main's `remote.checked`.
    check_replies: Vec<oneshot::Sender<bool>>,
    last_received: Instant,
    /// What a host sends its device's tabs: their encoders, senders and batch timers.
    host_tabs: HostTabs,
}

impl Task {
    fn start(
        self,
        writer: OwnedWriteHalf,
        commands: mpsc::UnboundedReceiver<Command>,
        signals: Option<Arc<Signals>>,
    ) {
        tokio::spawn(async move {
            // The host publishes the link before hello and starts us under
            // the registry lock. Read that handle only on the spawned task.
            let signals = signals
                .or_else(|| {
                    super::state()
                        .links
                        .get(&self.id)
                        .map(|link| link.signals.clone())
                })
                .unwrap_or_default();
            let (frames, writer) =
                spawn_writer(writer, Duration::from_millis(self.liveness.dead_ms));
            self.run(frames, writer, commands, signals).await;
        });
    }

    async fn run(
        mut self,
        frames: Frames,
        mut writer: tokio::task::JoinHandle<()>,
        mut commands: mpsc::UnboundedReceiver<Command>,
        signals: Arc<Signals>,
    ) {
        let mut traffic = self.traffic.as_ref().map(|_| LinkTraffic::new());
        let mut traffic_since = crate::clock::now_ms();
        let every = self.traffic.as_ref().map(|options| options.every);
        let mut traffic_sleep = every.map(traffic_sleep_for);
        let ping_every = Duration::from_millis(self.liveness.ping_ms.max(1));
        let mut ping = tokio::time::interval_at(Instant::now() + ping_every, ping_every);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut frames = Some(frames);
        let mut pending = VecDeque::new();
        let mut heartbeats = Heartbeats::default();
        let mut chunk = vec![0u8; 64 * 1024];
        let reason = 'link: loop {
            if self.listening
                && let Some(reason) = self.drain(&mut heartbeats, traffic.as_mut())
            {
                break 'link reason;
            }
            let far = Instant::now() + Duration::from_secs(86_400);
            // Seal at most one command or batch flush ahead. While awaiting
            // space, only inbound traffic and control work can advance.
            if pending.is_empty()
                && self.closing.is_none()
                && let Some((json, kind)) = heartbeats.next()
            {
                let bytes = send(&mut self.sender, &mut pending, traffic.as_mut(), json);
                self.wire(true, bytes, Some(kind));
            }
            let blocked = !pending.is_empty();
            let batch = self.host_tabs.deadline();
            tokio::select! {
                _ = signals.changed.notified() => {
                    let signal = std::mem::take(&mut *signals.pending.relock());
                    if let Some(reason) = signal.destroy {
                        break 'link reason;
                    }
                    if let Some(deadline) = signal.close {
                        self.closing.get_or_insert(deadline);
                    }
                    if let Some(deadline) = signal.check {
                        self.check_replies.extend(signal.replies);
                        if self.check.is_none() {
                            self.check = Some(deadline);
                            heartbeats.ping = true;
                        }
                    }
                }
                _ = &mut writer, if frames.is_some() => break 'link Reason::Closed,
                queued = async { frames.as_ref().unwrap().enqueue(&mut pending).await }, if blocked => {
                    if !queued {
                        break 'link Reason::Closed;
                    }
                }
                read = self.reader.reader.read(&mut chunk), if !self.reader.ended => match read {
                    Ok(0) | Err(_) => {
                        self.reader.ended = true;
                        break 'link if self.closing.is_some() { Reason::Local } else { Reason::Closed };
                    }
                    Ok(n) => match self.reader.decoder.push(&chunk[..n]) {
                        Ok(more) => self.reader.pending.extend(more),
                        Err(_) => break 'link Reason::Protocol,
                    },
                },
                command = commands.recv(), if !blocked => match command {
                    None => break 'link Reason::Local,
                    Some(Command::Send(json)) => {
                        if frames.is_some() {
                            let bytes = send(&mut self.sender, &mut pending, traffic.as_mut(), &json);
                            self.wire(true, bytes, None);
                        }
                    }
                    Some(Command::Tap) => self.tap = true,
                    Some(Command::Deflate { context }) => self.sender.outgoing.deflate(context),
                    Some(Command::Route(router)) => {
                        self.router = Some(router);
                        if !self.listening {
                            self.listening = true;
                            self.last_received = Instant::now();
                            ping.reset();
                        }
                    }
                    Some(Command::Listen) => {
                        if !self.listening {
                            self.listening = true;
                            self.last_received = Instant::now();
                            ping.reset();
                        }
                    }
                    Some(Command::Check { .. } | Command::Destroy(_)) => unreachable!("sent via signals"),
                    Some(Command::Close) => {
                        self.closing.get_or_insert(Instant::now() + CLOSE_GRACE);
                        frames = None;
                    }
                    Some(Command::HostTab(command)) => {
                        let mut out = Vec::new();
                        self.host_tabs.command(command, Instant::now(), &mut |json| out.push(json));
                        if frames.is_some() {
                            self.send_host(&mut pending, traffic.as_mut(), out);
                        }
                    }
                },
                () = sleep_until(batch.unwrap_or(far)), if !blocked && batch.is_some() => {
                    let mut out = Vec::new();
                    self.host_tabs.due(Instant::now(), &mut |json| out.push(json));
                    if frames.is_some() {
                        self.send_host(&mut pending, traffic.as_mut(), out);
                    }
                },
                _ = ping.tick(), if self.listening => {
                    if self.last_received.elapsed() >= Duration::from_millis(self.liveness.dead_ms) {
                        break 'link Reason::Dead;
                    }
                    heartbeats.ping = true;
                },
                () = sleep_until(self.check.unwrap_or(far)), if self.check.is_some() => break 'link Reason::Dead,
                () = sleep_until(self.closing.unwrap_or(far)), if self.closing.is_some() => break 'link Reason::Local,
                () = maybe_sleep(&mut traffic_sleep), if traffic_sleep.is_some() => {
                    if let Some(traffic) = traffic.as_mut() {
                        self.flush_traffic(traffic, &mut traffic_since);
                    }
                    traffic_sleep = every.map(traffic_sleep_for);
                },
            }
        };
        writer.abort();
        super::forget_link(self.id);
        super::link_ended(self.id, reason);
        if let Some(traffic) = traffic.as_mut() {
            self.flush_traffic(traffic, &mut traffic_since);
        }
        self.events.send(
            "remote.closed",
            &Closed {
                link: self.id,
                reason: reason.as_str(),
            },
        );
    }

    /// Delivers what is pending; `Some` when a frame was bad (the link ends `protocol`).
    fn drain(
        &mut self,
        heartbeats: &mut Heartbeats,
        mut traffic: Option<&mut LinkTraffic>,
    ) -> Option<Reason> {
        while let Some(payload) = self.reader.pending.pop_front() {
            let wire_bytes = payload.len() + 4;
            let secure = self.reader.opener.is_some();
            let body = match &mut self.reader.opener {
                Some(opener) => match opener.open(&payload) {
                    Ok(body) => body,
                    Err(_) => return Some(Reason::Protocol),
                },
                None => payload,
            };
            let mut json = match self.reader.incoming.json(&body, secure) {
                Ok(json) => json.into_owned(),
                Err(_) => return Some(Reason::Protocol),
            };
            let Ok(kind) = codec::message_type(&json) else {
                return Some(Reason::Protocol);
            };
            self.last_received = Instant::now();
            if let Some(traffic) = traffic.as_deref_mut() {
                traffic.record(Direction::Rx, &json, wire_bytes);
            }
            if self.check.take().is_some() {
                for reply in self.check_replies.drain(..) {
                    let _ = reply.send(true);
                }
                self.events.send(
                    "remote.checked",
                    &Checked {
                        link: self.id,
                        alive: true,
                    },
                );
            }
            match kind.as_str() {
                "ping" => {
                    self.wire(false, wire_bytes, Some("ping"));
                    heartbeats.pongs = heartbeats.pongs.saturating_add(1);
                }
                "pong" => self.wire(false, wire_bytes, Some("pong")),
                kind if self
                    .router
                    .as_ref()
                    .is_some_and(|router| router(kind, &mut json)) => {}
                _ => self.events.send_bin(
                    "remote.message",
                    &LinkRef {
                        link: self.id,
                        bytes: self.tap.then_some(wire_bytes),
                    },
                    json,
                ),
            }
        }
        None
    }

    /// A frame's wire bytes for main's count, while tapped (`bytes` 0: nothing was sent).
    /// Frames `host_tabs` made, sent as main's are; a tap (and the harnesses' echo) hears each with its JSON, since
    /// main never had it.
    fn send_host(
        &mut self,
        pending: &mut VecDeque<Vec<u8>>,
        mut traffic: Option<&mut LinkTraffic>,
        out: Vec<Vec<u8>>,
    ) {
        for json in out {
            let bytes = send(&mut self.sender, pending, traffic.as_deref_mut(), &json);
            if host_tabs::echoes() {
                self.events.send_bin(
                    "remote.hostSent",
                    &LinkRef {
                        link: self.id,
                        bytes: Some(bytes),
                    },
                    json.clone(),
                );
            }
            if self.tap && bytes > 0 {
                let wire = Wire {
                    link: self.id,
                    tx: true,
                    bytes,
                    t: None,
                };
                self.events.send_bin("remote.wire", &wire, json);
            }
        }
    }

    fn wire(&self, tx: bool, bytes: usize, t: Option<&'static str>) {
        if self.tap && (bytes > 0 || !tx) {
            self.events.send(
                "remote.wire",
                &Wire {
                    link: self.id,
                    tx,
                    bytes,
                    t,
                },
            );
        }
    }

    fn flush_traffic(&self, traffic: &mut LinkTraffic, since: &mut u64) {
        let window = traffic.take();
        let now = crate::clock::now_ms();
        let ms = now.saturating_sub(*since);
        *since = now;
        if let Some(details) = super::traffic::details(&window, ms) {
            self.events.send(
                "remote.traffic",
                &TrafficLine {
                    link: self.id,
                    details,
                },
            );
        }
    }
}

type TrafficSleep = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

fn traffic_sleep_for(every: Duration) -> TrafficSleep {
    Box::pin(crate::clock::sleep(every))
}

async fn maybe_sleep(sleep: &mut Option<TrafficSleep>) {
    match sleep {
        Some(sleep) => sleep.as_mut().await,
        None => std::future::pending().await,
    }
}

/// Seals, frames and queues one message; a message in the context joins it once queued. Answers the frame's wire
/// bytes, 0 when nothing was sent.
fn send(
    conn: &mut Sender,
    pending: &mut VecDeque<Vec<u8>>,
    traffic: Option<&mut LinkTraffic>,
    json: &[u8],
) -> usize {
    let body = match conn.outgoing.body(json) {
        Ok(body) => body,
        Err(error) => {
            eprintln!("momo-core: remote link dropped a message: {error}");
            return 0;
        }
    };
    let in_context = body.in_context;
    let payload = match &mut conn.sealer {
        Some(sealer) => sealer.seal(&body.bytes),
        None => body.bytes.into_owned(),
    };
    let frame = match codec::encode_frame(&payload) {
        Ok(frame) => frame,
        Err(error) => {
            eprintln!("momo-core: remote link dropped a message: {error}");
            return 0;
        }
    };
    let bytes = frame.len();
    pending.push_back(frame);
    if let Some(traffic) = traffic {
        traffic.record(Direction::Tx, json, bytes);
    }
    if in_context {
        conn.outgoing.commit(json);
    }
    bytes
}

// While the socket stalls, retain heartbeat work as counters, never a
// growing list of encrypted frames. Each incoming ping still earns a pong.
#[derive(Default)]
struct Heartbeats {
    ping: bool,
    pongs: usize,
}

impl Heartbeats {
    fn next(&mut self) -> Option<(&'static [u8], &'static str)> {
        if self.pongs > 0 {
            self.pongs -= 1;
            Some((PONG, "pong"))
        } else if std::mem::take(&mut self.ping) {
            Some((PING, "ping"))
        } else {
            None
        }
    }
}

// A sealed frame can never be discarded: the next one may already rely on
// its deflate dictionary. Wait here, so a slow socket puts pressure on the
// unencoded events. A single legal frame larger than the budget goes alone.
const WRITE_BYTES: usize = 4 * 1024 * 1024;
struct Frames {
    bytes: Arc<Semaphore>,
    queue: mpsc::Sender<(Vec<u8>, OwnedSemaphorePermit)>,
}

impl Frames {
    fn new() -> (Self, mpsc::Receiver<(Vec<u8>, OwnedSemaphorePermit)>) {
        let (queue, read) = mpsc::channel(128);
        (
            Self {
                bytes: Arc::new(Semaphore::new(WRITE_BYTES)),
                queue,
            },
            read,
        )
    }

    // Cancellation safe: the frame remains at the front until both
    // reservations are held. The link may select a read or a timer instead.
    async fn enqueue(&self, pending: &mut VecDeque<Vec<u8>>) -> bool {
        let charge = pending[0].len().min(WRITE_BYTES) as u32;
        let Ok(permit) = self.bytes.clone().acquire_many_owned(charge).await else {
            return false;
        };
        let Ok(slot) = self.queue.reserve().await else {
            return false;
        };
        slot.send((pending.pop_front().unwrap(), permit));
        true
    }

    #[cfg(test)]
    async fn fill(&self, frame: Vec<u8>) -> bool {
        self.enqueue(&mut VecDeque::from([frame])).await
    }
}

fn spawn_writer(
    mut writer: OwnedWriteHalf,
    timeout: Duration,
) -> (Frames, tokio::task::JoinHandle<()>) {
    let (frames, mut queue) = Frames::new();
    let task = tokio::spawn(async move {
        while let Some((frame, _permit)) = queue.recv().await {
            // Enqueue can be waiting for this write's permit. Bound a
            // stalled socket, allowing a large frame to keep making progress.
            let mut rest = frame.as_slice();
            while !rest.is_empty() {
                match tokio::time::timeout(timeout, writer.write(rest)).await {
                    Ok(Ok(n)) if n > 0 => rest = &rest[n..],
                    _ => return,
                }
            }
        }
        let _ = writer.shutdown().await;
    });
    (frames, task)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Frame;
    use tokio::net::TcpListener;

    const KEY_AB: [u8; 32] = [7; 32];
    const KEY_BA: [u8; 32] = [9; 32];

    async fn sockets() -> (Conn, Conn) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (dialed, accepted) = tokio::join!(TcpStream::connect(address), listener.accept());
        let mut a = Conn::new(dialed.unwrap());
        let mut b = Conn::new(accepted.unwrap().0);
        a.secure(&KEY_AB, &KEY_BA);
        b.secure(&KEY_BA, &KEY_AB);
        (a, b)
    }

    /// A link (`a`, run as main holds it) and the raw other end (`b`), sealed both ways.
    async fn pair(
        liveness: Liveness,
    ) -> (
        Link,
        Conn,
        mpsc::UnboundedReceiver<Frame>,
        mpsc::UnboundedSender<Frame>,
    ) {
        let (a, b) = sockets().await;
        let (events, keep, frames) = Events::capture();
        let link = a.into_link(1, events, liveness, LinkOptions::default());
        (link, b, frames, keep)
    }

    fn event(frame: &Frame) -> (Value, Option<Vec<u8>>) {
        let (head, bin) = frame.parts();
        (
            serde_json::from_slice(head).unwrap(),
            bin.map(<[u8]>::to_vec),
        )
    }

    async fn closed(frames: &mut mpsc::UnboundedReceiver<Frame>) -> String {
        loop {
            let (head, _) = event(&frames.recv().await.unwrap());
            if head["event"] == "remote.closed" {
                return head["data"]["reason"].as_str().unwrap().to_owned();
            }
        }
    }

    // Hold the writer's receiver instead of guessing the OS socket buffer
    // size or how long it will take to fill. The read side is real TCP.
    async fn stalled_writer(fill_bytes: bool) {
        let (conn, mut peer) = sockets().await;
        let (events, _keep, mut received) = Events::capture();
        let (task, _socket) = conn.task(
            super::super::next_id(),
            events,
            Liveness::default(),
            LinkOptions {
                listen: true,
                ..Default::default()
            },
        );
        let (frames, _stalled) = Frames::new();
        if fill_bytes {
            assert!(frames.fill(vec![0; WRITE_BYTES]).await);
        } else {
            for _ in 0..frames.queue.max_capacity() {
                assert!(frames.fill(vec![0]).await);
            }
        }
        let (link, commands) = channel();
        let stop = tokio::spawn(std::future::pending());
        let run = task.run(frames, stop, commands, link.signals.clone());
        tokio::pin!(run);
        link.command(Command::Send(br#"{"t":"queued"}"#.to_vec()));
        assert!(futures_util::poll!(&mut run).is_pending());
        let (reply, alive) = oneshot::channel();
        link.command(Command::Check {
            window: Duration::from_secs(5),
            reply: Some(reply),
        });
        assert!(futures_util::poll!(&mut run).is_pending());
        let control = async {
            peer.send_json(PING).await.unwrap();
            peer.send_json(br#"{"t":"res","id":7}"#).await.unwrap();
            assert!(alive.await.unwrap());
            assert_eq!(
                event(&received.recv().await.unwrap()).0["event"],
                "remote.checked"
            );
            let (header, body) = event(&received.recv().await.unwrap());
            assert_eq!(header["event"], "remote.message");
            assert_eq!(body.unwrap(), br#"{"t":"res","id":7}"#);
            link.command(Command::Destroy(Reason::Local));
            assert_eq!(closed(&mut received).await, "local");
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(run, control);
        })
        .await
        .expect("input and destroy must not wait for the socket writer");
    }

    #[tokio::test]
    async fn stalled_writer_at_byte_limit_allows_inbound_response_and_destroy() {
        stalled_writer(true).await;
    }

    #[tokio::test]
    async fn stalled_writer_at_frame_limit_allows_inbound_response_and_destroy() {
        stalled_writer(false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_writer_does_not_hold_up_check_or_close_deadlines() {
        for (command, deadline, reason) in [
            (
                Command::Check {
                    window: Duration::from_secs(3),
                    reply: None,
                },
                Duration::from_secs(3),
                "dead",
            ),
            (Command::Close, CLOSE_GRACE, "local"),
        ] {
            let (conn, _peer) = sockets().await;
            let (events, _keep, mut received) = Events::capture();
            let (task, _socket) = conn.task(
                super::super::next_id(),
                events,
                Liveness::default(),
                LinkOptions::default(),
            );
            let (frames, _stalled) = Frames::new();
            assert!(frames.fill(vec![0; WRITE_BYTES]).await);
            let (link, commands) = channel();
            let writer = tokio::spawn(std::future::pending());
            let run = task.run(frames, writer, commands, link.signals.clone());
            tokio::pin!(run);
            link.command(Command::Send(PING.to_vec()));
            assert!(futures_util::poll!(&mut run).is_pending());
            let start = Instant::now();
            link.command(command);
            tokio::time::timeout(deadline + Duration::from_millis(100), run)
                .await
                .unwrap();
            assert!(start.elapsed() >= deadline);
            assert_eq!(closed(&mut received).await, reason);
        }
    }

    #[tokio::test]
    async fn writer_keeps_its_byte_charge_through_the_write_and_admits_a_large_frame_alone() {
        let (frames, mut queue) = Frames::new();
        assert!(frames.fill(vec![1; WRITE_BYTES - 3]).await);
        let writing = queue.recv().await.unwrap();
        assert_eq!(frames.bytes.available_permits(), 3);
        let next = frames.fill(vec![2; 4]);
        tokio::pin!(next);
        assert!(futures_util::poll!(&mut next).is_pending());
        assert!(queue.try_recv().is_err());
        drop(writing);
        assert!(next.await);
        let large = frames.fill(vec![3; WRITE_BYTES + 1]);
        tokio::pin!(large);
        assert!(futures_util::poll!(&mut large).is_pending());
        assert_eq!(queue.recv().await.unwrap().0, [2; 4]);
        assert!(large.await);
        assert_eq!(frames.bytes.available_permits(), 0);
        assert_eq!(queue.recv().await.unwrap().0.len(), WRITE_BYTES + 1);
        assert_eq!(frames.bytes.available_permits(), WRITE_BYTES);
    }

    #[tokio::test(start_paused = true)]
    async fn a_prepared_link_keeps_checks_and_destroy_before_start_without_a_registry_entry() {
        for destroy in [false, true] {
            let (conn, _silent) = sockets().await;
            let (events, _keep, mut frames) = Events::capture();
            let (link, start) =
                conn.prepare_link(events, Liveness::default(), LinkOptions::default());
            link.command(Command::Listen);
            link.command(Command::Check {
                reply: None,
                window: Duration::from_secs(3),
            });
            if destroy {
                link.command(Command::Destroy(Reason::Local));
            }
            let before = Instant::now();
            start(crate::remote::next_id());
            assert_eq!(
                closed(&mut frames).await,
                if destroy { "local" } else { "dead" }
            );
            assert!(before.elapsed() < Duration::from_secs(4));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_drops_a_silent_peer_when_its_window_passes_not_before() {
        let (link, _silent, mut frames, _keep) = pair(Liveness::default()).await;
        link.command(Command::Listen);
        let started = Instant::now();
        link.command(Command::Check {
            reply: None,
            window: Duration::from_millis(3_000),
        });
        assert_eq!(closed(&mut frames).await, "dead");
        let took = started.elapsed();
        assert!(
            took >= Duration::from_millis(3_000) && took < Duration::from_millis(3_100),
            "{took:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn drops_a_peer_silent_past_the_dead_timer() {
        let (link, _silent, mut frames, _keep) = pair(Liveness {
            ping_ms: 10_000,
            dead_ms: 30_000,
        })
        .await;
        let started = Instant::now();
        link.command(Command::Listen);
        assert_eq!(closed(&mut frames).await, "dead");
        // The dead check runs on the ping beat: the first beat at or past 30 s of silence.
        assert_eq!(started.elapsed().as_secs(), 30);
    }

    #[tokio::test]
    async fn answers_a_ping_and_delivers_the_rest_in_order_only_once_main_listens() {
        let (link, mut peer, mut frames, _keep) = pair(Liveness::default()).await;
        peer.send(&serde_json::json!({"t": "one"})).await.unwrap();
        peer.send(&serde_json::json!({"t": "ping"})).await.unwrap();
        peer.send(&serde_json::json!({"t": "two", "n": 2}))
            .await
            .unwrap();
        assert!(frames.try_recv().is_err(), "nothing before listen");
        link.command(Command::Listen);
        let mut got = Vec::new();
        while got.len() < 2 {
            let (head, bin) = event(&frames.recv().await.unwrap());
            assert_eq!(head["event"], "remote.message");
            got.push(String::from_utf8(bin.unwrap()).unwrap());
        }
        assert_eq!(got, [r#"{"t":"one"}"#, r#"{"t":"two","n":2}"#]);
        let (pong, _) = peer.receive(Duration::from_secs(5)).await.unwrap();
        assert_eq!(pong, serde_json::json!({"t": "pong"}));
    }

    #[tokio::test]
    async fn a_graceful_close_sends_what_was_queued_then_ends_local() {
        let (link, mut peer, mut frames, _keep) = pair(Liveness::default()).await;
        link.command(Command::Listen);
        link.command(Command::Send(br#"{"t":"last"}"#.to_vec()));
        link.command(Command::Close);
        let (last, _) = peer.receive(Duration::from_secs(5)).await.unwrap();
        assert_eq!(last, serde_json::json!({"t": "last"}));
        drop(peer);
        assert_eq!(closed(&mut frames).await, "local");
    }
}
