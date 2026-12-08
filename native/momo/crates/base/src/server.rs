//! The types of methods and dispatch (the dispatch itself, `serve`, and the table of methods are `momo-core`'s
//! `server`). A handler is an async function from a request's params (and its `bin` tail) to a result or
//! a coded error. Requests run concurrently and are answered in completion order; when input ends the server cancels
//! the ones in flight and waits for them. A `{"cancel": id}` frame stops the request `id` where its handler looks
//! (every git it runs, `Scope`), and a request answers only once every process it started has ended. What a request
//! leaves running on purpose (a watch) reports through `Events` and ends with the process.

use std::borrow::Cow;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use tokio::sync::{mpsc, watch};

use crate::wire::Frame;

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

    pub fn get(&self, name: &str) -> Option<Handler> {
        self.methods.get(name).copied()
    }

    pub fn push(&self, name: &str) -> Option<PushHandler> {
        self.pushes.get(name).copied()
    }
}
