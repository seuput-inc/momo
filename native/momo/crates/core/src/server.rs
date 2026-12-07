//! Methods and dispatch. A handler is an async function from a request's params (and its `bin` tail) to a result or
//! a coded error. Requests run concurrently and are answered in completion order; when input ends the server cancels
//! the ones in flight and waits for them. A `{"cancel": id}` frame stops the request `id` where its handler looks
//! (every git it runs, `Scope`), and a request answers only once every process it started has ended. What a request
//! leaves running on purpose (a watch) reports through `Events` and ends with the process.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinSet;

use crate::wire::{self, Frame, Incoming};

/// The wire's version, announced in `ready`.
pub const PROTOCOL: u32 = 1;

/// A failure a request answers with: a stable code and a message.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub code: Cow<'static, str>,
    pub message: String,
}

impl Fault {
    pub fn new(code: impl Into<Cow<'static, str>>, message: impl Into<String>) -> Fault {
        Fault {
            code: code.into(),
            message: message.into(),
        }
    }

    /// What a request stopped by its `cancel` frame answers.
    pub fn cancelled() -> Fault {
        Fault::new("cancelled", "The request was cancelled")
    }
}

/// A request's hold on what it started. `cancel` is set by the request's `{"cancel": id}` frame; the request is
/// answered only once every clone of its scope is gone, so a task that keeps one (a git being ended after its timeout
/// or its cancel) holds the answer until its process exited.
#[derive(Clone)]
pub struct Scope {
    cancel: Arc<watch::Sender<bool>>,
    _alive: mpsc::Sender<()>,
}

impl Scope {
    /// Whether the request was cancelled.
    pub fn cancelled(&self) -> bool {
        *self.cancel.borrow()
    }

    /// Resolves once the request is cancelled (at once when it already was).
    pub async fn on_cancel(&self) {
        let mut cancelled = self.cancel.subscribe();
        // The sender lives in this scope, so the wait ends only by the flag.
        let _ = cancelled.wait_for(|cancelled| *cancelled).await;
    }

    /// A scope no frame cancels and nothing waits on, for code run outside a request (a lane's own work, a reconnect
    /// attempt, tests).
    pub fn detached() -> Scope {
        Scope {
            cancel: Arc::new(watch::channel(false).0),
            _alive: mpsc::channel(1).0,
        }
    }

    /// A detached scope with the means to wait for the work it was handed to end: `Gone` resolves once every clone of the
    /// scope is dropped, which a process being ended after its cancel holds off until it exited.
    pub fn watched() -> (Scope, Gone) {
        let (alive, gone) = mpsc::channel(1);
        (
            Scope {
                cancel: Arc::new(watch::channel(false).0),
                _alive: alive,
            },
            Gone(gone),
        )
    }

    /// Cancels the scope as a `cancel` frame cancels its request (tests, and work that ends what it ran).
    pub fn cancel(&self) {
        self.cancel.send_replace(true);
    }
}

/// The end of a `Scope::watched` scope's last clone.
pub struct Gone(mpsc::Receiver<()>);

impl Gone {
    pub async fn wait(mut self) {
        // Nothing is ever sent: `recv` answers `None` once the last sender (a clone of the scope) is gone.
        while self.0.recv().await.is_some() {}
    }
}

/// Sends events to main. It outlives the request that was given it (a watch one request starts reports until another
/// stops it), and holds the output only weakly: once the input ended and the requests in flight answered, nothing
/// left running keeps the connection open, and an event sent after that is dropped.
#[derive(Clone)]
pub struct Events {
    frames: mpsc::WeakUnboundedSender<Frame>,
}

impl Events {
    pub fn send<T: Serialize>(&self, event: &str, data: &T) {
        if let Some(frames) = self.frames.upgrade() {
            let _ = frames.send(Frame::event(event, data));
        }
    }

    /// An event whose `bin` tail is raw bytes after its line (a frame omp wrote, passed on unread).
    pub fn send_bin<T: Serialize>(&self, event: &str, data: &T, bin: Vec<u8>) {
        if let Some(frames) = self.frames.upgrade() {
            let _ = frames.send(Frame::event_bin(event, data, bin));
        }
    }

    /// Events a test reads as frames (the channel's receiver), as the output's writer would get them.
    #[cfg(test)]
    pub fn capture() -> (
        Events,
        mpsc::UnboundedSender<Frame>,
        mpsc::UnboundedReceiver<Frame>,
    ) {
        let (frames, receiver) = mpsc::unbounded_channel();
        (
            Events {
                frames: frames.downgrade(),
            },
            frames,
            receiver,
        )
    }

    /// Whether this sends to a live output that is not `other`'s: what one `serve` left running is none of another's.
    pub fn reaches_another(&self, other: &Events) -> bool {
        match (self.frames.upgrade(), other.frames.upgrade()) {
            (Some(mine), Some(theirs)) => !mine.same_channel(&theirs),
            (Some(_), None) => true,
            (None, _) => false,
        }
    }
}

/// Events into `frames`, for a test that reads what a subsystem sends.
#[cfg(test)]
pub(crate) fn test_events(frames: &mpsc::UnboundedSender<Frame>) -> Events {
    Events {
        frames: frames.downgrade(),
    }
}

/// What a handler is given.
pub struct Call {
    pub params: Box<RawValue>,
    pub bin: Option<Vec<u8>>,
    pub scope: Scope,
    pub events: Events,
}

impl Call {
    /// The params as `T`; a mismatch is `invalid_params`.
    pub fn params<T: DeserializeOwned>(&self) -> Result<T, Fault> {
        serde_json::from_str(self.params.get())
            .map_err(|error| Fault::new("invalid_params", error.to_string()))
    }
}

/// A handler's answer: its JSON result and an optional `bin` tail.
pub struct Reply {
    pub result: Box<RawValue>,
    pub bin: Option<Vec<u8>>,
}

impl Reply {
    pub fn json<T: Serialize>(value: &T) -> Result<Reply, Fault> {
        let result = serde_json::value::to_raw_value(value)
            .map_err(|error| Fault::new("internal", error.to_string()))?;
        Ok(Reply { result, bin: None })
    }

    pub fn with_bin(mut self, bin: Vec<u8>) -> Reply {
        self.bin = Some(bin);
        self
    }
}

pub type Answer = Pin<Box<dyn Future<Output = Result<Reply, Fault>> + Send>>;
pub type Handler = fn(Call) -> Answer;

/// The answer of a handler whose work was done in the handler's own call, which the read loop makes as the line is
/// read. A handler written as `Box::pin(async move { … })` starts only when its task is first polled, and two such
/// tasks start in either order: a call whose effect a later call of the same caller reads (a tab's busy edge, then
/// the stop that asks whether the turn had started) must do it before it returns this.
pub fn at_once(done: Result<Reply, Fault>) -> Answer {
    Box::pin(async move { done })
}

/// What a push handler is given: it runs on the read loop, so it must only hand the work on (a channel's send).
pub struct PushCall {
    pub params: Box<RawValue>,
    pub bin: Option<Vec<u8>>,
    pub events: Events,
}

pub type PushHandler = fn(PushCall);

/// Method name → handler.
#[derive(Default)]
pub struct Registry {
    methods: HashMap<&'static str, Handler>,
    pushes: HashMap<&'static str, PushHandler>,
}

impl Registry {
    pub fn add(&mut self, name: &'static str, handler: Handler) {
        let previous = self.methods.insert(name, handler);
        assert!(previous.is_none(), "method {name} registered twice");
    }

    pub fn add_push(&mut self, name: &'static str, handler: PushHandler) {
        let previous = self.pushes.insert(name, handler);
        assert!(previous.is_none(), "push {name} registered twice");
    }

    fn get(&self, name: &str) -> Option<Handler> {
        self.methods.get(name).copied()
    }
}

/// Every method the core serves.
pub fn registry() -> Registry {
    let mut registry = Registry::default();
    registry.add("core.echo", |call| Box::pin(echo(call)));
    crate::accounts::register(&mut registry);
    crate::agent::ipc::register(&mut registry);
    crate::agent::cli_manager::ipc::register(&mut registry);
    crate::aimemory::register(&mut registry);
    crate::archive::register(&mut registry);
    crate::browsers::register(&mut registry);
    crate::clock::register(&mut registry);
    crate::diagnostic_bundle::register(&mut registry);
    crate::disk::register(&mut registry);
    crate::draft_pictures::register(&mut registry);
    crate::ext::register(&mut registry);
    crate::fs::register(&mut registry);
    crate::git::register(&mut registry);
    crate::gh::register(&mut registry);
    crate::glab::register(&mut registry);
    crate::keepawake::register(&mut registry);
    crate::notebook::register(&mut registry);
    crate::notify_focus::register(&mut registry);
    crate::logs::register(&mut registry);
    crate::mcp_hub::register(&mut registry);
    crate::memory::register(&mut registry);
    crate::memsync::register(&mut registry);
    crate::models::register(&mut registry);
    crate::omp::register(&mut registry);
    crate::prefs::register(&mut registry);
    crate::profiles::ipc::register(&mut registry);
    crate::procs::register(&mut registry);
    crate::vms::ipc::register(&mut registry);
    crate::proxy::register(&mut registry);
    crate::remote::register(&mut registry);
    crate::remotebytes::register(&mut registry);
    crate::repo_images::register(&mut registry);
    crate::resume::register(&mut registry);
    crate::routines::register(&mut registry);
    crate::schedules::register(&mut registry);
    crate::sessions::register(&mut registry);
    crate::setup::register(&mut registry);
    crate::control::register(&mut registry);
    crate::tailscale::register(&mut registry);
    crate::termhistory::register(&mut registry);
    crate::trackers::register(&mut registry);
    crate::transcription::register(&mut registry);
    crate::ssh::register(&mut registry);
    crate::stats::register(&mut registry);
    crate::stock::register(&mut registry);
    crate::update_feed::register(&mut registry);
    crate::upkeep::register(&mut registry);
    crate::usage::register(&mut registry);
    crate::care::register(&mut registry);
    crate::sidecar::register(&mut registry);
    crate::ipc::register(&mut registry);
    crate::visuals::register(&mut registry);
    crate::browsing::register(&mut registry);
    crate::web_peek::register(&mut registry);
    crate::web::bytes::register(&mut registry);
    crate::web::host::register(&mut registry);
    crate::web::ipc::register(&mut registry);
    crate::web::push::register(&mut registry);
    crate::web::router::register(&mut registry);
    crate::web::store::register(&mut registry);
    crate::agentctl::register(&mut registry);
    crate::autopilot::register(&mut registry);
    crate::ports::register(&mut registry);
    registry
}

#[derive(Serialize)]
struct Ready {
    version: &'static str,
    protocol: u32,
}

/// The cancel flag of each request in flight, by id.
type InFlight = Arc<Mutex<HashMap<u64, Arc<watch::Sender<bool>>>>>;

fn in_flight(
    requests: &InFlight,
) -> std::sync::MutexGuard<'_, HashMap<u64, Arc<watch::Sender<bool>>>> {
    requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Serves requests from `input`, answering on `output`, until `input` ends. Announces `ready` first. Main's connection
/// (stdio today) is where `store.saveFailed` and `store.saved` go.
pub async fn serve<R, W>(input: R, output: W, registry: Registry) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_as(input, output, registry, Peer::Main).await
}

/// Who is on the other end of a connection: main's (where the process-wide sinks, `disk::saves`, report: the latest
/// connection of main's, never another client's), the core's owner (its stdio when main speaks elsewhere: the page
/// pushes go there, `pages.rs`), or another client.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    Main,
    Owner,
    Other,
}

/// `serve` for `peer`.
pub async fn serve_as<R, W>(input: R, output: W, registry: Registry, peer: Peer) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let registry = Arc::new(registry);
    let (frames, writer) = wire::spawn_writer(output);
    let ready = Ready {
        version: env!("CARGO_PKG_VERSION"),
        protocol: PROTOCOL,
    };
    let _ = frames.send(Frame::event("ready", &ready));
    let events = Events {
        frames: frames.downgrade(),
    };
    match peer {
        Peer::Main => crate::disk::saves::attach(events),
        Peer::Owner => crate::pages::attach(events),
        Peer::Other => {}
    }
    let mut reader = BufReader::new(input);
    let mut line = Vec::new();
    let mut tasks = JoinSet::new();
    let requests: InFlight = Arc::default();
    let read_result = loop {
        match wire::read_request(&mut reader, &mut line).await {
            Ok(None) => break Ok(()),
            Err(error) => break Err(error),
            Ok(Some(Incoming::Skipped(reason))) => {
                eprintln!("momo-core: skipped a frame: {reason}")
            }
            // A request that already answered (or never came) has nothing to stop.
            Ok(Some(Incoming::Cancel(id))) => {
                if let Some(cancel) = in_flight(&requests).get(&id) {
                    cancel.send_replace(true);
                }
            }
            Ok(Some(Incoming::Push(push))) => match registry.pushes.get(push.method.as_str()) {
                Some(handler) => handler(PushCall {
                    params: push.params,
                    bin: push.bin,
                    events: Events {
                        frames: frames.downgrade(),
                    },
                }),
                None => eprintln!("momo-core: skipped an unknown push {:?}", push.method),
            },
            Ok(Some(Incoming::Request(request))) => {
                let frames = frames.clone();
                let requests = Arc::clone(&requests);
                // Registered before the next frame is read, so a cancel that follows always finds it.
                let cancel = Arc::new(watch::channel(false).0);
                in_flight(&requests).insert(request.id, Arc::clone(&cancel));
                let events = Events {
                    frames: frames.downgrade(),
                };
                let id = request.id;
                // The handler is called here, before the next line is read: what it does before its first await
                // (an `ipc.call` taking its place in its caller's lane) happens in the order the lines came.
                let page_call = request.method == "ipc.call";
                let started = begin(&registry, request, cancel, events);
                tasks.spawn(async move {
                    let outcome = finish(started).await;
                    let pushed = page_call.then(crate::pages::pushed);
                    let frame = match outcome {
                        Ok(reply) => Frame::result(id, &reply.result, reply.bin, pushed),
                        Err(fault) => Frame::error(id, &fault.code, &fault.message, pushed),
                    };
                    in_flight(&requests).remove(&id);
                    let _ = frames.send(frame);
                });
            }
        }
        while tasks.try_join_next().is_some() {}
    };
    for cancel in in_flight(&requests).values() {
        cancel.send_replace(true);
    }
    // Listeners outlive their starting request, but not the input. Check again as each in-flight request ends,
    // including one that was still binding a listener when EOF arrived.
    let ending = Events {
        frames: frames.downgrade(),
    };
    crate::git::admission::close_all(&ending);
    crate::logs::close_all(&ending);
    let mcp_hub_closed = crate::mcp_hub::close_all(&ending);
    crate::control::close_all(&ending).await;
    crate::ssh::close_all(&ending);
    crate::schedules::close_all(&ending).await;
    crate::aimemory::service::close_all(&ending);
    crate::stats::close_all(&ending).await;
    crate::stock::close_all(&ending).await;
    crate::sidecar::close_all(&ending).await;
    crate::ports::close_all(&ending);
    while tasks.join_next().await.is_some() {
        crate::control::close_all(&ending).await;
        crate::ssh::close_all(&ending);
        crate::schedules::close_all(&ending).await;
        crate::aimemory::service::close_all(&ending);
        crate::stock::close_all(&ending).await;
        crate::sidecar::close_all(&ending).await;
        crate::ports::close_all(&ending);
    }
    mcp_hub_closed.await;
    crate::web::store::flush_all().await;
    drop(frames);
    let written = writer.await.map_err(io::Error::other)?;
    read_result.and(written)
}

/// A request whose handler was called: its answer to come, and the receiver that ends once its last scope is gone.
struct Started {
    answer: Result<Answer, Fault>,
    ended: mpsc::Receiver<()>,
}

fn begin(
    registry: &Registry,
    request: wire::Request,
    cancel: Arc<watch::Sender<bool>>,
    events: Events,
) -> Started {
    let (alive, ended) = mpsc::channel(1);
    let Some(handler) = registry.get(&request.method) else {
        return Started {
            answer: Err(Fault::new(
                "unknown_method",
                format!("Unknown method \"{}\"", request.method),
            )),
            ended,
        };
    };
    let call = Call {
        params: request.params,
        bin: request.bin,
        scope: Scope {
            cancel,
            _alive: alive,
        },
        events,
    };
    // A panic in the handler's synchronous part fails this request, as one in its future does, not the connection.
    let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(call)))
        .map_err(|_| Fault::new("internal", "The request's handler panicked"));
    Started { answer, ended }
}

async fn finish(started: Started) -> Result<Reply, Fault> {
    let Started { answer, mut ended } = started;
    let outcome = match answer {
        // Its own task, so a panic fails this request instead of the connection.
        Ok(future) => match tokio::spawn(future).await {
            Ok(outcome) => outcome,
            Err(error) if error.is_panic() => {
                Err(Fault::new("internal", "The request's handler panicked"))
            }
            Err(_) => Err(Fault::new(
                "internal",
                "The request's handler was cancelled",
            )),
        },
        Err(fault) => Err(fault),
    };
    // Nothing is ever sent: `recv` ends once the last scope (a process's supervisor) is gone.
    let _ = ended.recv().await;
    outcome
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct EchoParams {
    #[serde(default)]
    value: serde_json::Value,
    wait_for: Option<String>,
    release: Option<String>,
}

#[derive(Serialize)]
struct EchoResult {
    value: serde_json::Value,
}

/// Named gates for `core.echo`: a `release` opens one for exactly one `waitFor`, in either order.
fn gate(name: &str) -> Arc<Semaphore> {
    static GATES: LazyLock<Mutex<HashMap<String, Arc<Semaphore>>>> =
        LazyLock::new(Default::default);
    let mut gates = GATES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Arc::clone(
        gates
            .entry(name.to_owned())
            .or_insert_with(|| Arc::new(Semaphore::new(0))),
    )
}

/// The wire's own check: answers `value` and the `bin` tail it was given. `waitFor` holds the answer until another
/// request `release`s that name, or until the request is cancelled, which is how the plumbing tests get answers out
/// of order and cancellations without timing.
async fn echo(call: Call) -> Result<Reply, Fault> {
    let params: EchoParams = call.params()?;
    if let Some(name) = &params.release {
        gate(name).add_permits(1);
    }
    if let Some(name) = &params.wait_for {
        let gate = gate(name);
        tokio::select! {
            permit = gate.acquire() => permit
                .map_err(|error| Fault::new("internal", error.to_string()))?
                .forget(),
            () = call.scope.on_cancel() => return Err(Fault::cancelled()),
        }
    }
    let reply = Reply::json(&EchoResult {
        value: params.value,
    })?;
    Ok(match call.bin {
        Some(bin) => reply.with_bin(bin),
        None => reply,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{
        AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf,
    };

    type Lines = tokio::io::BufReader<ReadHalf<DuplexStream>>;

    async fn start(
        registry: Registry,
    ) -> (
        Lines,
        WriteHalf<DuplexStream>,
        tokio::task::JoinHandle<io::Result<()>>,
    ) {
        let (client, server_io) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server_io);
        let server = tokio::spawn(serve(server_read, server_write, registry));
        let (client_read, client_write) = tokio::io::split(client);
        let mut lines = tokio::io::BufReader::new(client_read);
        let mut line = String::new();
        lines.read_line(&mut line).await.unwrap();
        assert!(
            line.starts_with("{\"event\":\"ready\",\"data\":{\"version\":"),
            "{line}"
        );
        (lines, client_write, server)
    }

    async fn next(lines: &mut Lines) -> serde_json::Value {
        let mut line = String::new();
        lines.read_line(&mut line).await.unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[tokio::test]
    async fn answers_in_completion_order_and_ends_with_its_input() {
        let (mut lines, mut client_write, server) = start(registry()).await;
        client_write
            .write_all(b"{\"id\":1,\"method\":\"core.echo\",\"params\":{\"value\":1,\"waitFor\":\"unit\"}}\n")
            .await
            .unwrap();
        client_write
            .write_all(b"{\"id\":2,\"method\":\"core.echo\",\"params\":{\"value\":2,\"release\":\"unit\"},\"bin\":3}\nxyz")
            .await
            .unwrap();
        client_write
            .write_all(b"garbage\n{\"id\":3,\"method\":\"nope\"}\n")
            .await
            .unwrap();
        let mut answers = Vec::new();
        for _ in 0..3 {
            let head = next(&mut lines).await;
            if head["bin"] == 3 {
                let mut bin = [0; 3];
                lines.read_exact(&mut bin).await.unwrap();
                assert_eq!(&bin, b"xyz");
            }
            answers.push(head);
        }
        let position = |id: u64| answers.iter().position(|a| a["id"] == id).unwrap();
        assert!(position(2) < position(1), "{answers:?}");
        assert_eq!(answers[position(1)]["result"]["value"], 1);
        assert_eq!(answers[position(3)]["error"]["code"], "unknown_method");
        client_write.shutdown().await.unwrap();
        drop(client_write);
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn direct_page_answers_carry_the_push_sequence_on_success_and_refusal() {
        let mut methods = Registry::default();
        methods.add("ipc.call", |call| {
            Box::pin(async move {
                if call.params::<bool>()? {
                    Reply::json(&42)
                } else {
                    Err(Fault::new("refused", "refused"))
                }
            })
        });
        let (mut lines, mut client, server) = start(methods).await;
        for ok in [true, false] {
            let request = format!("{{\"id\":1,\"method\":\"ipc.call\",\"params\":{ok}}}\n");
            client.write_all(request.as_bytes()).await.unwrap();
            let answer = next(&mut lines).await;
            assert_eq!(answer["ok"], ok);
            assert!(answer["pushed"].is_u64());
        }
        client.shutdown().await.unwrap();
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_cancel_frame_stops_its_request_and_no_other() {
        let (mut lines, mut client_write, server) = start(registry()).await;
        client_write
            .write_all(b"{\"id\":1,\"method\":\"core.echo\",\"params\":{\"waitFor\":\"cancel-unit\"}}\n{\"id\":2,\"method\":\"core.echo\",\"params\":{\"value\":2,\"waitFor\":\"cancel-other\"}}\n{\"cancel\":9}\n{\"cancel\":1}\n")
            .await
            .unwrap();
        let first = next(&mut lines).await;
        assert_eq!(first["id"], 1);
        assert_eq!(first["error"]["code"], "cancelled");
        client_write
            .write_all(b"{\"cancel\":1}\n{\"id\":3,\"method\":\"core.echo\",\"params\":{\"release\":\"cancel-other\"}}\n")
            .await
            .unwrap();
        let mut ids = [next(&mut lines).await, next(&mut lines).await];
        ids.sort_by_key(|answer| answer["id"].as_u64());
        assert_eq!(ids[0]["result"]["value"], 2);
        assert_eq!(ids[1]["id"], 3);
        client_write.shutdown().await.unwrap();
        drop(client_write);
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn input_eof_cancels_every_outstanding_request() {
        use std::time::Duration;

        let (mut lines, mut client_write, server) = start(registry()).await;
        client_write
            .write_all(b"{\"id\":1,\"method\":\"core.echo\",\"params\":{\"waitFor\":\"eof-held\"}}\n{\"id\":2,\"method\":\"core.echo\",\"params\":{\"value\":\"ready\"}}\n")
            .await
            .unwrap();
        assert_eq!(next(&mut lines).await["id"], 2);
        client_write.shutdown().await.unwrap();
        drop(client_write);
        let answer = tokio::time::timeout(Duration::from_secs(5), next(&mut lines)).await;
        if answer.is_err() {
            server.abort();
        } else {
            server.await.unwrap().unwrap();
        }
        let answer = answer.expect("EOF did not cancel the outstanding request");
        assert_eq!(answer["id"], 1);
        assert_eq!(answer["error"]["code"], "cancelled");
    }

    #[test]
    fn eof_child_process() {
        use std::io::{Read, Write};

        let Ok(address) = std::env::var("MOMO_TEST_EOF_CHILD") else {
            return;
        };
        let mut socket = std::net::TcpStream::connect(address).unwrap();
        socket.write_all(b"r").unwrap();
        let _ = socket.read(&mut [0]);
    }

    #[tokio::test]
    async fn input_eof_cancels_a_running_child_and_waits_for_its_exit() {
        use std::collections::BTreeMap;
        use std::time::Duration;

        use crate::run::{Exec, Opts, Runner};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        env.insert(
            "MOMO_TEST_EOF_CHILD".into(),
            listener.local_addr().unwrap().to_string(),
        );
        let mut registry = Registry::default();
        registry.add("test.run", |call| {
            Box::pin(async move {
                let runner: Runner = call.params()?;
                Exec::new(runner, call.scope, "git")
                    .run(".", &[], Opts::default())
                    .await?;
                Reply::json(&())
            })
        });
        let (mut lines, mut client_write, server) = start(registry).await;
        let request = serde_json::json!({
            "id": 1,
            "method": "test.run",
            "params": {
                "bin": std::env::current_exe().unwrap(),
                "args": ["--exact", "server::tests::eof_child_process", "--nocapture"],
                "env": env,
                "timeoutMs": 600_000,
                "maxBytes": 1024
            }
        });
        client_write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let (mut child, _) = tokio::time::timeout(Duration::from_secs(15), listener.accept())
            .await
            .expect("child did not connect")
            .unwrap();
        let mut byte = [0];
        child.read_exact(&mut byte).await.unwrap();
        assert_eq!(byte, *b"r");
        client_write.shutdown().await.unwrap();
        drop(client_write);

        let answer = tokio::time::timeout(Duration::from_secs(10), next(&mut lines)).await;
        if answer.is_err() {
            drop(child);
            server.await.unwrap().unwrap();
            panic!("EOF did not cancel the running child");
        }
        let answer = answer.unwrap();
        assert_eq!(answer["id"], 1);
        assert_eq!(answer["error"]["code"], "cancelled");
        let ended = child.read(&mut byte).await;
        assert!(
            matches!(&ended, Ok(0))
                || matches!(&ended, Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset),
            "child still holds its socket: {ended:?}"
        );
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn answers_only_once_what_the_request_left_running_has_ended() {
        static LEFT: LazyLock<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> =
            LazyLock::new(Default::default);
        let mut registry = Registry::default();
        registry.add("test.leave", |call| {
            Box::pin(async move {
                let (finish, finished) = tokio::sync::oneshot::channel::<()>();
                *LEFT.lock().unwrap() = Some(finish);
                let scope = call.scope;
                tokio::spawn(async move {
                    let _ = finished.await;
                    drop(scope);
                });
                Reply::json(&"left")
            })
        });
        let (mut lines, mut client_write, server) = start(registry).await;
        client_write
            .write_all(b"{\"id\":1,\"method\":\"test.leave\"}\n")
            .await
            .unwrap();
        let answered =
            tokio::time::timeout(std::time::Duration::from_millis(200), next(&mut lines)).await;
        assert!(answered.is_err(), "answered while its task still ran");
        let finish = LEFT.lock().unwrap().take().unwrap();
        finish.send(()).unwrap();
        assert_eq!(next(&mut lines).await["result"], "left");
        client_write.shutdown().await.unwrap();
        drop(client_write);
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn unrelated_client_eof_does_not_reap_active_cli_process_groups() {
        use crate::agent::backends::detect::{
            is_active_pgid_registered, register_active_pgid, unregister_active_pgid,
        };

        let sentinel_pgid: u32 = 999_888_777;
        register_active_pgid(sentinel_pgid);
        assert!(is_active_pgid_registered(sentinel_pgid));

        // Connect an unrelated client (`Peer::Other`), complete one ping, and hit EOF.
        let mut registry = Registry::default();
        registry.add("test.ping", |_call| {
            Box::pin(async { Reply::json(&"pong") })
        });
        let (server_read, mut client_write) = tokio::io::duplex(4096);
        let (client_read, server_write) = tokio::io::duplex(4096);
        let (client_read, _) = tokio::io::split(client_read);
        let server = tokio::spawn(serve_as(server_read, server_write, registry, Peer::Other));
        let mut lines = BufReader::new(client_read);
        let _ready = next(&mut lines).await;
        client_write
            .write_all(b"{\"id\":1,\"method\":\"test.ping\"}\n")
            .await
            .unwrap();
        assert_eq!(next(&mut lines).await["result"], "pong");
        client_write.shutdown().await.unwrap();
        drop(client_write);
        server.await.unwrap().unwrap();

        let still_registered = is_active_pgid_registered(sentinel_pgid);
        unregister_active_pgid(sentinel_pgid);
        assert!(
            still_registered,
            "unrelated client EOF must NOT terminate or clear active CLI process groups"
        );
    }
}
