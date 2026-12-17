//! Methods and dispatch (the table of methods is `momo-core`'s `server::registry`). A handler is an async function from a request's params (and its `bin` tail) to a result or
//! a coded error. Requests run concurrently and are answered in completion order; when input ends the server cancels
//! the ones in flight and waits for them. A `{"cancel": id}` frame stops the request `id` where its handler looks
//! (every git it runs, `Scope`), and a request answers only once every process it started has ended. What a request
//! leaves running on purpose (a watch) reports through `Events` and ends with the process.

use crate::relock::Relock;
use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::{mpsc, watch};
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

    /// Preserve the IPC error code for pages that receive only the exception's message.
    pub fn marked(mut self) -> Self {
        let prefix = format!("[{}] ", self.code);
        if !self.message.starts_with(&prefix) {
            self.message.insert_str(0, &prefix);
        }
        self
    }

    /// What a request stopped by its `cancel` frame answers.
    pub fn cancelled() -> Fault {
        Fault::new("cancelled", "The request was cancelled")
    }

    /// `internal` with `error`'s words (as `.map_err(Fault::internal)`).
    pub fn internal(error: impl ToString) -> Fault {
        Fault::new("internal", error.to_string())
    }

    /// `invalid_params` with `error`'s words.
    pub fn invalid_params(error: impl ToString) -> Fault {
        Fault::new("invalid_params", error.to_string())
    }

    /// `io` with `error`'s words.
    pub fn io(error: impl ToString) -> Fault {
        Fault::new("io", error.to_string())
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
    /// The scope of a request the server reads: `cancel` is its cancel flag, `alive` what its answer waits on.
    pub fn new(cancel: Arc<watch::Sender<bool>>, alive: mpsc::Sender<()>) -> Scope {
        Scope {
            cancel,
            _alive: alive,
        }
    }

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

    /// Events into the output's channel (the server's read loop makes one per request).
    pub fn new(frames: &mpsc::UnboundedSender<Frame>) -> Events {
        Events {
            frames: frames.downgrade(),
        }
    }

    /// Events a test reads as frames (the channel's receiver), as the output's writer would get them.
    #[cfg(any(test, feature = "test-support"))]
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

    /// Whether this and `other` send to the same live output (one connection).
    pub fn same_output(&self, other: &Events) -> bool {
        match (self.frames.upgrade(), other.frames.upgrade()) {
            (Some(mine), Some(theirs)) => mine.same_channel(&theirs),
            _ => false,
        }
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
#[cfg(any(test, feature = "test-support"))]
pub fn test_events(frames: &mpsc::UnboundedSender<Frame>) -> Events {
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
        serde_json::from_str(self.params.get()).map_err(Fault::invalid_params)
    }
}

/// A handler's answer: its JSON result and an optional `bin` tail.
pub struct Reply {
    pub result: Box<RawValue>,
    pub bin: Option<Vec<u8>>,
}

impl Reply {
    pub fn json<T: Serialize>(value: &T) -> Result<Reply, Fault> {
        let result = serde_json::value::to_raw_value(value).map_err(Fault::internal)?;
        Ok(Reply { result, bin: None })
    }

    pub fn with_bin(mut self, bin: Vec<u8>) -> Reply {
        self.bin = Some(bin);
        self
    }
}

pub type Answer = Pin<Box<dyn Future<Output = Result<Reply, Fault>> + Send>>;
pub type Handler = fn(Call) -> Answer;

/// Adds a method whose handler is an async block over its call: `handle!(registry, "x.y", |call| async move { … })`.
#[macro_export]
macro_rules! handle {
    ($registry:expr, $name:expr, |$call:pat_param| $body:expr $(,)?) => {
        $registry.add($name, |$call| ::std::boxed::Box::pin($body))
    };
}

/// Adds a method whose params name the git to run (`$git`, made the request's `Git`) and whose answer is `$answer`:
/// `with_git!(registry, "x.y", Params { git, cwd } => read(&git, &cwd))`.
#[macro_export]
macro_rules! with_git {
    ($registry:expr, $name:literal, $params:ident { $git:ident $(, $field:ident)* } => $answer:expr) => {
        $crate::handle!($registry, $name, |call| async move {
            let $params { $git $(, $field)* } = call.params()?;
            let $git = $crate::git::run::Git::new($git, call.scope);
            $crate::server::Reply::json(&$answer.await?)
        })
    };
}

/// `work` on tokio's blocking pool; a panic there is the fault `internal` with `panicked` as its message.
pub async fn on_pool<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    panicked: &'static str,
) -> Result<T, Fault> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| Fault::new("internal", panicked))
}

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

/// A future a connection's end awaits.
pub type Closing<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What the subsystems close when a connection's input ends (`serve_as`), given the connection's events: `first` once,
/// as the requests in flight are cancelled, answering what to await after they all ended; `again` as each of them
/// ends (one may have bound a listener as the input ended).
#[derive(Clone, Copy)]
pub struct Ending {
    pub first: for<'a> fn(&'a Events) -> Closing<'a, Closing<'a, ()>>,
    pub again: for<'a> fn(&'a Events) -> Closing<'a, ()>,
}

/// Method name → handler.
#[derive(Default, Clone)]
pub struct Registry {
    methods: HashMap<&'static str, Handler>,
    pushes: HashMap<&'static str, PushHandler>,
    ending: Option<Ending>,
    owner: Option<fn(Events)>,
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

    pub fn get(&self, name: &str) -> Option<Handler> {
        self.methods.get(name).copied()
    }

    pub fn push(&self, name: &str) -> Option<PushHandler> {
        self.pushes.get(name).copied()
    }

    /// What a connection's end closes (`momo-core`'s `server::registry` names every subsystem's, in its order).
    pub fn set_ending(&mut self, ending: Ending) {
        self.ending = Some(ending);
    }

    /// Where the core's owner's connection goes (`Peer::Owner`: the page pushes, `pages::attach`).
    pub fn set_owner(&mut self, attach: fn(Events)) {
        self.owner = Some(attach);
    }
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
    requests.relock()
}

/// Serves requests from `input`, answering on `output`, until `input` ends. Announces `ready` first. Main's connection
/// (stdio today) is where `diskFull.state` goes (`disk/full.rs`). What the subsystems close when the input ends is the
/// registry's (`Registry::set_ending`).
pub async fn serve<R, W>(input: R, output: W, registry: Registry) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_as(input, output, registry, Peer::Main).await
}

/// Who is on the other end of a connection: main's (where the process-wide sinks, `disk::saves`, report: the latest
/// connection of main's, never another client's), the core's owner (its stdio when main speaks elsewhere: the page
/// pushes go there, `Registry::set_owner`), or another client.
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
    let events = Events::new(&frames);
    match peer {
        Peer::Main => crate::disk::full::attach(events),
        Peer::Owner => {
            if let Some(attach) = registry.owner {
                attach(events);
            }
        }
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
            Ok(Some(Incoming::Push(push))) => {
                if let Some(handler) = registry.push(push.method.as_str()) {
                    let events = Events::new(&frames);
                    let size = push.params.get().len();
                    if let Err(error) = admit(size, move || {
                        handler(PushCall {
                            params: push.params,
                            bin: push.bin,
                            events,
                        })
                    })
                    .await
                    {
                        break Err(error);
                    }
                } else {
                    eprintln!("momo-core: skipped an unknown push {:?}", push.method);
                }
            }
            Ok(Some(Incoming::Request(request))) => {
                let frames = frames.clone();
                let requests = Arc::clone(&requests);
                // Registered before the next frame is read, so a cancel that follows always finds it.
                let cancel = Arc::new(watch::channel(false).0);
                in_flight(&requests).insert(request.id, Arc::clone(&cancel));
                let events = Events::new(&frames);
                let id = request.id;
                // The handler is called here, before the next line is read: what it does before its first await
                // (an `ipc.call` taking its place in its caller's lane) happens in the order the lines came.
                let page_call = request.method == "ipc.call";
                let methods = Arc::clone(&registry);
                let started = match admit(request.params.get().len(), move || {
                    begin(&methods, request, cancel, events)
                })
                .await
                {
                    Ok(started) => started,
                    Err(error) => break Err(error),
                };
                tasks.spawn(async move {
                    let outcome = finish(started).await;
                    let pushed = page_call.then(crate::hub::pushed);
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
    let ending = Events::new(&frames);
    let close = registry.ending;
    let last = match close {
        Some(close) => Some((close.first)(&ending).await),
        None => None,
    };
    while tasks.join_next().await.is_some() {
        if let Some(close) = close {
            (close.again)(&ending).await;
        }
    }
    if let Some(last) = last {
        last.await;
    }
    drop(frames);
    let written = writer.await.map_err(io::Error::other)?;
    read_result.and(written)
}

/// A handler's synchronous prefix can still decode all of a raw frame (ipc.call args,
/// Preview relay events). Await admission only, never the handler's answer or socket I/O.
async fn admit<T: Send + 'static>(
    size: usize,
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    if size < wire::LARGE_JSON {
        return Ok(work());
    }
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)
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
        scope: Scope::new(cancel, alive),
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
