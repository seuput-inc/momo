//! Direct `tauri-shell -> momo-core` IPC client (H(c), docs/rust-node-removal.md §4).
//!
//! Each `momo-core` generation started by main exposes its client listener (`MOMO_CLIENTS` /
//! `MOMO_CLIENTS_TOKEN`). Once `core.start` reports the core is ready and the shell has set its own policy for the
//! core's channels (`ipc_router::route_core`, at launch, from `channels.json`), the shell opens one `client: "main"` connection to that core, sends `ipc.start {policy, userData}`,
//! and routes every core-owned page call (`Route::Core`) directly through that single writer stream: desktop calls from
//! `omp_ipc` (`w<wcId>`) and main-delegated calls from `ipc.call` (`c<connId>` / `w<id>`).
//!
//! Calls arriving while a generation is starting wait until `ipc.start` answers, then dispatch in FIFO order. A call
//! that finds no running core, or whose core ends before answering, fails `core_exited` and is never retried on Node
//! or on the next core.

use crate::relock::Relock;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use crate::wire::AfterPush;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::sync::{mpsc as async_mpsc, oneshot};

use crate::ipc_router::{Caller, Dir};
use crate::log::log;

/// How long to retry connecting to a newly-bound `MOMO_CLIENTS` pipe on Windows when main connects beside us.
const CONNECT_RETRY_LIMIT: Duration = Duration::from_secs(2);
const CONNECT_RETRY_PAUSE: Duration = Duration::from_millis(5);

// Match momo-base's wire::decode_line across the separate shell workspace.
const LARGE_JSON: usize = 256 * 1024;

/// The stamp comes from the connection that answered, including a refusal. Locally failed/queued calls have none.
type Completion = (Option<AfterPush>, Result<Option<Value>, Value>);
type Reply = oneshot::Sender<Completion>;

/// What a call sends: a page channel through `ipc.call`, or one of the core's own methods the shell asks itself
/// (`call_method`: `prefs.update`, `prefs.watch`, `pool.quitRisk`, `disk.writeKept`, `appUpdate.tray`, `appUpdate.run`).
enum Outbound {
    Ipc {
        caller: Value,
        dir: Dir,
        channel: String,
        args: Value,
    },
    Method {
        method: &'static str,
        params: Value,
        tail: Option<Tail>,
    },
}

/// Where a `call_method_bin` answer's raw `bin` tail lands (the core's `Reply::with_bin`), set before its reply is sent.
pub(crate) type Tail = Arc<Mutex<Option<Vec<u8>>>>;

struct Held {
    out: Outbound,
    reply: Reply,
}

// ipc.start uses 1. Reserve each subsequent id before promotion so a cancelled
// receiver can remove its slot regardless of which side of promotion wins.
const FIRST_CALL: u64 = 2;

fn hold(held: &mut Vec<Held>, pending: &Waiting, item: Held) -> Registration {
    let id = FIRST_CALL + held.len() as u64;
    held.push(item);
    (Arc::downgrade(pending), id)
}

/// How a waiting id's answer reads: an `ipc.call`'s `result.value` (absent: `undefined`), or a core method's whole
/// `result` (its raw `bin` tail into the `Tail` when the caller asked for one).
enum Answered {
    Ipc,
    Method(Option<Tail>),
}

/// The ids sent on the ready connection whose answer is still to come.
type Slots = Mutex<HashMap<u64, (Reply, Answered)>>;
type Waiting = Arc<Slots>;
// A waiter must never keep the map that owns its own sender alive.
type Registration = (Weak<Slots>, u64);

#[derive(Clone)]
struct PolicyConfig {
    policy: Value,
    user_data: PathBuf,
}

#[derive(Clone)]
struct Endpoint {
    address: String,
    token: String,
}

struct WireFrame {
    line: String,
    bin: Option<Vec<u8>>,
}

enum Phase {
    /// No running core generation.
    Idle,
    /// `core.start` arrived for `generation`; holding calls until `ipc.start` finishes on the shell connection.
    Starting {
        generation: u64,
        endpoint: Option<Endpoint>,
        shutdown: Option<oneshot::Sender<()>>,
        held: Vec<Held>,
        pending: Waiting,
    },
    /// Shell connection established and `ipc.start` succeeded for `generation`.
    Ready {
        generation: u64,
        writer: async_mpsc::UnboundedSender<WireFrame>,
        pending: Waiting,
        next_id: u64,
        _shutdown: oneshot::Sender<()>,
    },
}

struct Inner {
    policy: Option<PolicyConfig>,
    phase: Phase,
}

/// Enqueued in arrival order. Dropping the receiver withdraws interest in the answer
/// without cancelling the effect (some method calls intentionally discard their receipt).
pub(crate) struct PendingCall {
    removal: bool,
    wait: oneshot::Receiver<Completion>,
    registration: Option<Registration>,
    desktop: bool,
}

impl Drop for PendingCall {
    fn drop(&mut self) {
        if let Some((pending, id)) = self.registration.take() {
            self.wait.close();
            if let Some(pending) = pending.upgrade() {
                pending.relock().remove(&id);
            }
        }
    }
}

impl PendingCall {
    /// A call already answered with `outcome` (a test's scripted core).
    #[cfg(test)]
    pub(crate) fn answered(outcome: Result<Option<Value>, Value>) -> Self {
        let (reply, wait) = oneshot::channel();
        let _ = reply.send((None, outcome));
        Self {
            wait,
            registration: None,
            desktop: false,
            removal: false,
        }
    }

    pub(crate) async fn wait(mut self) -> Result<Option<Value>, Value> {
        let (after, outcome) = (&mut self.wait)
            .await
            .map_err(|_| core_exited("momo-core ended"))?;
        self.registration = None; // deliver_reply already removed it

        if self.desktop
            && let Some(after) = after
        {
            crate::core_pages::wait(after).await;
        }
        // Do not begin teardown while the core is still producing the removal
        // receipt. A declined removal answers null, a failed one returns an error.
        if self.removal && matches!(&outcome, Ok(Some(result)) if result["removed"].is_array()) {
            crate::ui::post(|| {
                crate::quit_chain::asked(
                    "command",
                    &json!({"detail":"remove from this computer"}),
                    crate::quit_chain::Admission::Approved,
                )
            });
        }
        outcome
    }

    /// Bound both the reply and any push preceding it.
    pub(crate) async fn wait_for(self, timeout: Duration) -> Result<Option<Value>, Value> {
        tokio::time::timeout(timeout, self.wait()).await.map_err(
            |_| json!({"code": "timeout", "message": "momo-core did not answer in time"}),
        )?
    }

    /// Synchronous adapters for the dedicated startup, save and shutdown threads only.
    pub(crate) fn blocking_wait(self) -> Result<Option<Value>, Value> {
        tauri::async_runtime::block_on(self.wait())
    }

    pub(crate) fn blocking_wait_for(self, timeout: Duration) -> Result<Option<Value>, Value> {
        tauri::async_runtime::block_on(self.wait_for(timeout))
    }
}

struct OrderTail {
    seq: u64,
    ready: oneshot::Receiver<()>,
}

struct DispatchOrder {
    state: Mutex<(u64, HashMap<String, OrderTail>)>,
}

impl DispatchOrder {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((0, HashMap::new())),
        })
    }

    fn reserve(self: &Arc<Self>, key: &str) -> OrderTicket {
        let (done, ready) = oneshot::channel();
        let mut guard = self.state.relock();
        guard.0 += 1;
        let seq = guard.0;
        let prev = guard
            .1
            .insert(key.to_owned(), OrderTail { seq, ready })
            .map(|tail| tail.ready);
        drop(guard);
        OrderTicket {
            order: Arc::clone(self),
            key: key.to_owned(),
            seq,
            prev,
            done: Some(done),
        }
    }

    fn release(&self, key: &str, seq: u64, done: Option<oneshot::Sender<()>>) {
        let mut guard = self.state.relock();
        if guard.1.get(key).is_some_and(|tail| tail.seq == seq) {
            guard.1.remove(key);
        }
        drop(guard);
        if let Some(tx) = done {
            let _ = tx.send(());
        }
    }
}

/// Ticket reserved synchronously on the IPC receive thread so consecutive calls from the same
/// webview enqueue onto `CoreIpc` strictly in arrival order even across Tokio task and
/// `spawn_blocking` scheduling jitter.
pub(crate) struct OrderTicket {
    order: Arc<DispatchOrder>,
    key: String,
    seq: u64,
    prev: Option<oneshot::Receiver<()>>,
    done: Option<oneshot::Sender<()>>,
}

impl OrderTicket {
    pub(crate) async fn wait_turn(mut self) -> OrderGuard {
        if let Some(prev) = self.prev.as_mut() {
            let _ = prev.await;
        }
        OrderGuard {
            order: Arc::clone(&self.order),
            key: std::mem::take(&mut self.key),
            seq: self.seq,
            done: self.done.take(),
        }
    }
}

impl Drop for OrderTicket {
    fn drop(&mut self) {
        let Some(done) = self.done.take() else {
            return;
        };
        let order = Arc::clone(&self.order);
        let key = std::mem::take(&mut self.key);
        let seq = self.seq;
        if let Some(prev) = self.prev.take() {
            // Cancellation before or during `wait_turn`: wait for `prev` before releasing `done` so a
            // call queued behind us cannot leapfrog one queued ahead of us.
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = prev.await;
                    order.release(&key, seq, Some(done));
                });
                return;
            }
        }
        order.release(&key, seq, Some(done));
    }
}

/// Held only across `start_call`, then dropped before waiting for core's reply so independent
/// calls still complete concurrently while enqueue order stays strictly FIFO.
pub(crate) struct OrderGuard {
    order: Arc<DispatchOrder>,
    key: String,
    seq: u64,
    done: Option<oneshot::Sender<()>>,
}

impl Drop for OrderGuard {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            self.order.release(&self.key, self.seq, Some(done));
        }
    }
}

pub(crate) struct CoreIpc {
    inner: Mutex<Inner>,
}

impl CoreIpc {
    fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                policy: None,
                phase: Phase::Idle,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.relock()
    }

    /// Sets the core channels' policy and `<userData>` (`ipc_router::route_core`). If a core generation already reported its
    /// `MOMO_CLIENTS` endpoint, opens the shell connection right away.
    pub(crate) fn set_policy(self: &Arc<Self>, policy: Value, user_data: &Path) {
        let start = {
            let mut inner = self.lock();
            let config = PolicyConfig {
                policy,
                user_data: user_data.to_path_buf(),
            };
            inner.policy = Some(config.clone());
            match &mut inner.phase {
                Phase::Starting {
                    generation,
                    endpoint: Some(endpoint),
                    shutdown,
                    ..
                } if shutdown.is_none() => {
                    let (stop_tx, stop_rx) = oneshot::channel();
                    *shutdown = Some(stop_tx);
                    Some((*generation, endpoint.clone(), config, stop_rx))
                }
                _ => None,
            }
        };
        if let Some((generation, endpoint, config, stop_rx)) = start {
            self.spawn_connect(generation, endpoint, config, stop_rx);
        }
    }

    /// `core.start` arrived for `generation`: fail any superseded generation and begin holding core calls.
    pub(crate) fn starting(&self, generation: u64) {
        let mut inner = self.lock();
        let previous = std::mem::replace(
            &mut inner.phase,
            Phase::Starting {
                generation,
                endpoint: None,
                shutdown: None,
                held: Vec::new(),
                pending: Waiting::default(),
            },
        );
        drop(inner);
        release_core_blockers();
        fail_phase(previous, core_exited("momo-core restarted"));
    }

    /// `core.start` replied `Ok` for `generation`: the core has bound `MOMO_CLIENTS`.
    pub(crate) fn started(self: &Arc<Self>, generation: u64, address: String, token: String) {
        let start = {
            let mut inner = self.lock();
            let policy = inner.policy.clone();
            match &mut inner.phase {
                Phase::Starting {
                    generation: current,
                    endpoint,
                    shutdown,
                    ..
                } if *current == generation => {
                    let ep = Endpoint { address, token };
                    *endpoint = Some(ep.clone());
                    if let Some(config) = policy
                        && shutdown.is_none()
                    {
                        let (stop_tx, stop_rx) = oneshot::channel();
                        *shutdown = Some(stop_tx);
                        Some((ep, config, stop_rx))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some((endpoint, config, stop_rx)) = start {
            self.spawn_connect(generation, endpoint, config, stop_rx);
        }
    }

    /// `generation` ended (or its `core.start` failed): close its connection and fail all its calls without retry.
    pub(crate) fn ended(&self, generation: u64) {
        let mut inner = self.lock();
        let matches = match &inner.phase {
            Phase::Idle => false,
            Phase::Starting {
                generation: current,
                ..
            }
            | Phase::Ready {
                generation: current,
                ..
            } => *current == generation,
        };
        if !matches {
            return;
        }
        let previous = std::mem::replace(&mut inner.phase, Phase::Idle);
        drop(inner);
        release_core_blockers();
        fail_phase(previous, core_exited("momo-core ended"));
    }

    /// Enqueues `channel` onto the running `momo-core` synchronously (preserving exact arrival order)
    /// without blocking for the reply. Await `PendingCall::wait` for the answer.
    pub(crate) fn start_call(
        &self,
        caller: &Caller,
        dir: Dir,
        channel: &str,
        args: &Value,
    ) -> Result<PendingCall, Value> {
        let desktop = matches!(caller, Caller::Page(_));
        let caller = caller_json(caller);
        let (reply, wait) = oneshot::channel();
        let registration = {
            let mut inner = self.lock();
            match &mut inner.phase {
                Phase::Idle => return Err(core_exited("momo-core is not running")),
                Phase::Starting { held, pending, .. } => hold(
                    held,
                    pending,
                    Held {
                        out: Outbound::Ipc {
                            caller,
                            dir,
                            channel: channel.to_owned(),
                            args: args.clone(),
                        },
                        reply,
                    },
                ),
                Phase::Ready {
                    writer,
                    pending,
                    next_id,
                    ..
                } => {
                    let id = *next_id;
                    *next_id += 1;
                    dispatch_to_ready(writer, pending, id, caller, dir, channel, args, reply);
                    (Arc::downgrade(pending), id)
                }
            }
        };
        Ok(PendingCall {
            wait,
            registration: (dir == Dir::Invoke).then_some(registration),
            desktop,
            removal: desktop && channel == "app:remove-from-computer",
        })
    }

    /// Sends one of the core's own methods (`prefs.update`, `pool.quitRisk`) on the shell connection, in order with the
    /// page calls: held while a generation starts, `core_exited` with no running core. Not a page call, so its answer
    /// never waits for the pushes it stamps. Its `Ok` is the method's whole `result`.
    pub(crate) fn call_method(
        &self,
        method: &'static str,
        params: Value,
    ) -> Result<PendingCall, Value> {
        self.method_call(method, params, None)
    }

    /// One of the core's pushes (`remotebytes.relaySend`): no id and no answer, in order with this connection's calls.
    /// The core names it by `push` (`base/src/wire.rs`): a `method` without an id is a frame it skips. Only the
    /// running generation hears it; what it names ended with an earlier one.
    fn push_method(&self, method: &'static str, params: Value) {
        if let Phase::Ready { writer, .. } = &self.lock().phase {
            let _ = writer.send(WireFrame {
                line: json!({"push": method, "params": params}).to_string(),
                bin: None,
            });
        }
    }

    fn method_call(
        &self,
        method: &'static str,
        params: Value,
        tail: Option<Tail>,
    ) -> Result<PendingCall, Value> {
        let (reply, wait) = oneshot::channel();
        let mut inner = self.lock();
        let registration = match &mut inner.phase {
            Phase::Idle => return Err(core_exited("momo-core is not running")),
            Phase::Starting { held, pending, .. } => hold(
                held,
                pending,
                Held {
                    out: Outbound::Method {
                        method,
                        params,
                        tail,
                    },
                    reply,
                },
            ),
            Phase::Ready {
                writer,
                pending,
                next_id,
                ..
            } => {
                let id = *next_id;
                *next_id += 1;
                dispatch_method(writer, pending, id, method, &params, reply, tail);
                (Arc::downgrade(pending), id)
            }
        };
        Ok(PendingCall {
            wait,
            registration: Some(registration),
            desktop: false,
            removal: false,
        })
    }

    /// `<userData>` as `route_core` set it, once it has.
    fn user_data(&self) -> Option<PathBuf> {
        self.lock()
            .policy
            .as_ref()
            .map(|config| config.user_data.clone())
    }

    /// Calls `channel` directly on the running `momo-core`. Blocks off the UI thread until answered (for `invoke`)
    /// or queued on the core's writer stream (for `send`).
    #[cfg(test)]
    pub(crate) fn call(
        &self,
        caller: &Caller,
        dir: Dir,
        channel: &str,
        args: &Value,
    ) -> Result<Option<Value>, Value> {
        self.start_call(caller, dir, channel, args)?.blocking_wait()
    }

    fn spawn_connect(
        self: &Arc<Self>,
        generation: u64,
        endpoint: Endpoint,
        config: PolicyConfig,
        stop: oneshot::Receiver<()>,
    ) {
        let this = Arc::clone(self);
        thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                this.ended(generation);
                return;
            };
            runtime.block_on(this.connect_and_serve(generation, endpoint, config, stop));
            crate::cores::disconnected(generation);
        });
    }

    async fn connect_and_serve(
        self: Arc<Self>,
        generation: u64,
        endpoint: Endpoint,
        config: PolicyConfig,
        mut stop: oneshot::Receiver<()>,
    ) {
        let stream = match connect_with_retry(&endpoint.address, &mut stop).await {
            Ok(Some(stream)) => stream,
            Ok(None) => return,
            Err(error) => {
                log(
                    "core.ipc.connect_failed",
                    json!({"generation":generation,"error":error.to_string()}),
                );
                self.ended(generation);
                return;
            }
        };
        let (read_half, mut write_half) = tokio::io::split(stream);
        let mut reader = BufReader::new(read_half);

        // Without a separate main connection this stream also owns disk-full events and service cleanup.
        let client = "main";
        let hello = json!({"token": endpoint.token, "client": client}).to_string();
        if write_line(&mut write_half, &hello, &mut stop).await != Step::Continue {
            self.ended(generation);
            return;
        }
        // First line from `clients.rs` / `server::serve_as` is `{"event":"ready",...}`.
        loop {
            match read_frame_or_stop(&mut reader, &mut stop).await {
                FrameStep::Frame(frame) if frame["event"] == "ready" => break,
                FrameStep::Frame(_) => continue,
                FrameStep::Stopped => return,
                FrameStep::Ended => {
                    self.ended(generation);
                    return;
                }
            }
        }
        let start = json!({
            "id": 1,
            "method": "ipc.start",
            "params": {
                "policy": config.policy,
                "windowCreates": true,
                "userData": config.user_data.to_string_lossy(),
            }
        })
        .to_string();
        if write_line(&mut write_half, &start, &mut stop).await != Step::Continue {
            self.ended(generation);
            return;
        }
        let mut early_events = Vec::new();
        let started = loop {
            match read_frame_or_stop(&mut reader, &mut stop).await {
                FrameStep::Frame(frame) if frame["id"] == 1 => break frame,
                FrameStep::Frame(frame) if frame.get("event").is_some() => early_events.push(frame),
                FrameStep::Frame(_) => continue,
                FrameStep::Stopped => return,
                FrameStep::Ended => {
                    self.ended(generation);
                    return;
                }
            }
        };
        if started["ok"] != true {
            log(
                "core.ipc.start_refused",
                json!({"generation":generation,"error":started["error"]}),
            );
            self.ended(generation);
            return;
        }

        let (writer, mut write_rx) = async_mpsc::unbounded_channel::<WireFrame>();
        let pending = {
            let mut inner = self.lock();
            match &mut inner.phase {
                Phase::Starting {
                    generation: current,
                    shutdown,
                    held,
                    pending,
                    ..
                } if *current == generation => {
                    let Some(stop_tx) = shutdown.take() else {
                        return;
                    };
                    let queued = std::mem::take(held);
                    let pending = Arc::clone(pending);
                    let mut next_id = FIRST_CALL;
                    for item in queued {
                        let id = next_id;
                        next_id += 1;
                        match item.out {
                            Outbound::Ipc {
                                caller,
                                dir,
                                channel,
                                args,
                            } => dispatch_to_ready(
                                &writer, &pending, id, caller, dir, &channel, &args, item.reply,
                            ),
                            Outbound::Method {
                                method,
                                params,
                                tail,
                            } => {
                                dispatch_method(
                                    &writer, &pending, id, method, &params, item.reply, tail,
                                );
                            }
                        }
                    }
                    inner.phase = Phase::Ready {
                        generation,
                        writer: writer.clone(),
                        pending: Arc::clone(&pending),
                        next_id,
                        _shutdown: stop_tx,
                    };
                    pending
                }
                _ => return,
            }
        };
        // The core answered: its start counts as a good one (`cores::answered`, the restart rule's reset).
        crate::cores::answered(generation);

        // Another connection can ask for a window as soon as ipc.start binds the shell port,
        // even before this connection reads its start acknowledgment.
        for event in early_events {
            self.deliver_event(generation, &event);
        }
        tokio::select! {
            biased;
            _ = &mut stop => return,
            _ = pump_frames(&mut reader, &mut write_half, &mut write_rx, |frame, bin| {
                if frame.get("event").is_some() {
                    self.deliver_event(generation, &frame);
                } else {
                    deliver_reply(&pending, generation, frame, bin);
                }
            }) => {}
        }
        self.ended(generation);
    }
}

#[cfg(windows)]
type CoreStream = tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(unix)]
type CoreStream = tokio::net::UnixStream;

async fn connect_with_retry(
    address: &str,
    stop: &mut oneshot::Receiver<()>,
) -> io::Result<Option<CoreStream>> {
    let deadline = Instant::now() + CONNECT_RETRY_LIMIT;
    loop {
        #[cfg(windows)]
        let attempt = tokio::net::windows::named_pipe::ClientOptions::new().open(address);
        #[cfg(unix)]
        let attempt = tokio::net::UnixStream::connect(address).await;
        match attempt {
            Ok(stream) => return Ok(Some(stream)),
            Err(error) => {
                if Instant::now() >= deadline {
                    return Err(error);
                }
                let transient =
                    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(231); // Windows ERROR_PIPE_BUSY
                if !transient {
                    return Err(error);
                }
                tokio::select! {
                    biased;
                    _ = &mut *stop => return Ok(None),
                    () = tokio::time::sleep(CONNECT_RETRY_PAUSE) => {}
                }
            }
        }
    }
}

#[derive(PartialEq, Eq)]
enum Step {
    Continue,
    Stopped,
}

enum FrameStep {
    Frame(Value),
    Stopped,
    Ended,
}

async fn write_all_line<W: AsyncWrite + Unpin>(out: &mut W, line: &str) -> io::Result<()> {
    out.write_all(line.as_bytes()).await?;
    out.write_all(b"\n").await?;
    out.flush().await
}

async fn write_all_frame<W: AsyncWrite + Unpin>(out: &mut W, frame: &WireFrame) -> io::Result<()> {
    out.write_all(frame.line.as_bytes()).await?;
    out.write_all(b"\n").await?;
    if let Some(bin) = &frame.bin
        && !bin.is_empty()
    {
        out.write_all(bin).await?;
    }
    out.flush().await
}

async fn write_line<W: AsyncWrite + Unpin>(
    out: &mut W,
    line: &str,
    stop: &mut oneshot::Receiver<()>,
) -> Step {
    tokio::select! {
        biased;
        _ = &mut *stop => Step::Stopped,
        res = write_all_line(out, line) => if res.is_ok() { Step::Continue } else { Step::Stopped },
    }
}

/// A write (including an answer to a shell ask) must leave the reader in the middle of its
/// current header or binary tail. Only the end of the connection cancels a partial read.
async fn pump_frames(
    reader: &mut (impl AsyncBufRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
    out: &mut async_mpsc::UnboundedReceiver<WireFrame>,
    mut handle: impl FnMut(Value, Option<Vec<u8>>),
) {
    tokio::select! {
        () = async {
            let mut line = Vec::new();
            while let Ok(Some((frame, bin))) = read_frame(reader, &mut line).await {
                handle(frame, bin);
            }
        } => {},
        () = async {
            while let Some(frame) = out.recv().await {
                if write_all_frame(writer, &frame).await.is_err() {
                    break;
                }
            }
        } => {},
    }
}

async fn read_frame<R: AsyncBufRead + AsyncRead + Unpin>(
    reader: &mut R,
    line: &mut Vec<u8>,
) -> io::Result<Option<(Value, Option<Vec<u8>>)>> {
    line.clear();
    let n = reader.read_until(b'\n', line).await?;
    if n == 0 {
        return Ok(None);
    }
    // Await the decode in wire order, but let a large frame take its buffer
    // off the runtime thread and free it before we read the binary tail.
    let head: Value = if n < LARGE_JSON {
        serde_json::from_slice(line)
    } else {
        let bytes = std::mem::take(line);
        tokio::task::spawn_blocking(move || serde_json::from_slice(&bytes))
            .await
            .map_err(io::Error::other)?
    }
    .unwrap_or(Value::Null);
    let bin = match head["bin"].as_u64().and_then(|n| usize::try_from(n).ok()) {
        Some(len) => {
            let mut bytes = vec![0u8; len];
            if len > 0 {
                reader.read_exact(&mut bytes).await?;
            }
            Some(bytes)
        }
        None => None,
    };
    Ok(Some((head, bin)))
}

async fn read_frame_or_stop<R: AsyncBufRead + AsyncRead + Unpin>(
    reader: &mut R,
    stop: &mut oneshot::Receiver<()>,
) -> FrameStep {
    let mut line = Vec::new();
    tokio::select! {
        biased;
        _ = &mut *stop => FrameStep::Stopped,
        res = read_frame(reader, &mut line) => match res {
            Ok(Some((frame, _))) => FrameStep::Frame(frame),
            Ok(None) | Err(_) => FrameStep::Ended,
        },
    }
}

fn is_bin_marker(map: &serde_json::Map<String, Value>) -> Option<&str> {
    if map.len() == 1 {
        map.get("$bin").and_then(Value::as_str)
    } else {
        None
    }
}

fn has_bin(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(has_bin),
        Value::Object(map) => is_bin_marker(map).is_some() || map.values().any(has_bin),
        _ => false,
    }
}

/// Replaces every `{"$bin": "<base64>"}` leaf with `{"$binRef": [offset, len]}` and packs the raw bytes into a
/// contiguous tail for the `momo-core` wire. Returns `Ok(None)` without cloning when no binary marker is present.
fn pack_bin_value(value: &Value) -> Result<Option<(Value, Vec<u8>)>, Value> {
    if !has_bin(value) {
        return Ok(None);
    }
    fn walk(value: &mut Value, bin: &mut Vec<u8>) -> Result<(), Value> {
        match value {
            Value::Array(items) => {
                for item in items {
                    walk(item, bin)?;
                }
            }
            Value::Object(map) => {
                if let Some(encoded) = is_bin_marker(map) {
                    let decoded = BASE64.decode(encoded).map_err(
                        |_| json!({"code": "invalid", "message": "invalid base64 in $bin"}),
                    )?;
                    let offset = bin.len();
                    let len = decoded.len();
                    bin.extend_from_slice(&decoded);
                    *value = json!({"$binRef": [offset, len]});
                } else {
                    for inner in map.values_mut() {
                        walk(inner, bin)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut cloned = value.clone();
    let mut bin = Vec::new();
    walk(&mut cloned, &mut bin)?;
    Ok(Some((cloned, bin)))
}

/// Expands every `{"$binRef": [offset, len]}` leaf against `bin` back into `{"$bin": "<base64>"}` for the webview /
/// `shellIpc` JSON envelope. Only called when the wire frame carried a `bin` tail.
fn unpack_bin_refs(value: &mut Value, bin: &[u8]) -> Result<(), Value> {
    match value {
        Value::Array(items) => {
            for item in items {
                unpack_bin_refs(item, bin)?;
            }
        }
        Value::Object(map) => {
            if map.len() == 1
                && let Some(Value::Array(pair)) = map.get("$binRef")
                && pair.len() == 2
                && let (Some(offset), Some(len)) = (
                    pair[0].as_u64().and_then(|n| usize::try_from(n).ok()),
                    pair[1].as_u64().and_then(|n| usize::try_from(n).ok()),
                )
            {
                let end = offset
                    .checked_add(len)
                    .filter(|&end| end <= bin.len())
                    .ok_or_else(
                        || json!({"code": "protocol", "message": "invalid $binRef bounds"}),
                    )?;
                let encoded = BASE64.encode(&bin[offset..end]);
                *value = json!({"$bin": encoded});
                return Ok(());
            }
            for inner in map.values_mut() {
                unpack_bin_refs(inner, bin)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// OS shell verbs need the shell's STA on Windows or the UI thread on macOS.
#[derive(Debug, PartialEq, Clone, Copy)]
enum AskThread {
    Ui,
    Shell,
    #[cfg(windows)]
    Clipboard,
    Blocking,
}

type PortAsk = fn(&str, &Value) -> Result<Value, crate::wire::WireError>;

/// The asks the core may send on the shell's port (PROTOCOL.md › "core → shell port"); `None` answers
/// `unknown_method`.
fn port_ask(method: &str) -> Option<(AskThread, PortAsk)> {
    Some(match method {
        "ipc.paired" => (AskThread::Blocking, crate::ipc_router::paired),
        "net.online" => (AskThread::Blocking, |_, _| {
            Ok(json!(crate::native_services::system::online()))
        }),
        "win.focus" => (AskThread::Ui, |_, params| {
            let Ok(window) = crate::window_for_wc(crate::number(params, "win")?) else {
                return Ok(json!(false));
            };
            let _ = window.unminimize();
            let _ = window.show();
            crate::page_watch::visibility_changed(&window);
            Ok(json!(window.set_focus().is_ok()))
        }),
        "win.open" => (AskThread::Blocking, |_, params| {
            let result = crate::native_sink::request_blocking(
                "session.spawnWindow",
                params.clone(),
                std::time::Duration::from_secs(90),
            )?;
            Ok(json!(result["win"].is_number()))
        }),
        "win.facts" => (AskThread::Ui, |_, params| {
            let wc = crate::number(params, "win")?;
            let Ok(window) = crate::window_for_wc(wc) else {
                return Ok(json!({"destroyed":true}));
            };
            Ok(
                json!({"destroyed":false,"web":false,"visible":window.is_visible().unwrap_or(false),
                "focused":crate::window_focused(&window).unwrap_or(false),
                "minimized":window.is_minimized().unwrap_or(true),"now":crate::wall_clock_ms()}),
            )
        }),
        "desktop.confirmRemoval" => (AskThread::Blocking, |_, _| {
            crate::quit_chain::confirm_removal()
        }),
        "desktop.remove" => (AskThread::Blocking, |_, params| {
            crate::quit_chain::remove(params)
        }),
        "desktop.quit" => (AskThread::Ui, |_, params| {
            let admission = crate::quit_chain::Admission::Ask;
            crate::quit_chain::asked("command", params, admission);
            Ok(Value::Null)
        }),
        "win.create" => (AskThread::Ui, |_, params| {
            crate::window_create::create(params).map(Value::Bool)
        }),
        method if crate::core_shell::update_asks(method) => {
            (AskThread::Blocking, crate::core_shell::update)
        }
        method if crate::core_shell::asks(method) => {
            let thread = match method {
                _ if !cfg!(windows) => AskThread::Ui,
                #[cfg(windows)]
                "clipboard.writePassword" => AskThread::Clipboard,
                _ => AskThread::Shell,
            };
            (thread, crate::core_shell::run)
        }
        // Waits on the Preview queue (and a folder dialog for `pickExtension`): never the UI thread.
        method if crate::preview::profiles::core_asks(method) => {
            (AskThread::Blocking, crate::preview::profiles::core_ask)
        }
        // The logical tab table's answers wait on its actor and on pages (`preview/tabs`): never the UI thread.
        method if crate::preview::tabs::core_asks(method) => {
            (AskThread::Blocking, crate::preview::tabs::core_ask)
        }
        // A viewer's poll may wait up to 20 s for its next frame (`preview/stream.rs`): never the UI thread.
        method if crate::preview::stream::core_asks(method) => {
            (AskThread::Blocking, crate::preview::stream::core_ask)
        }
        // A page's launch timing mark: main's clock, its hang watchdog and its log line (`watchdog/startup.rs`).
        method if crate::native_services::watchdog::startup::asks(method) => (
            AskThread::Blocking,
            crate::native_services::watchdog::startup::run,
        ),
        // Keep-awake's blockers: `SetThreadExecutionState` holds only on the thread that set it.
        method if crate::native_services::power::core_asks(method) => {
            (AskThread::Ui, crate::native_services::power::core_ask)
        }
        // A large move, a save sheet and a permission prompt can each wait on the OS.
        "shell.trashItem" => (AskThread::Blocking, |_, params| {
            crate::native_services::shellops::trash(params)
        }),
        "fs.saveDestination" => (AskThread::Blocking, |_, params| {
            crate::page_dialogs::copy_destination(params)
        }),
        // Waits on the system's thumbnailer (at most 2.5 s) and on a turn (`os_thumbnail.rs`).
        "fs.osThumbnail" => (AskThread::Blocking, |_, params| {
            crate::os_thumbnail::ask(params)
        }),
        // Decodes a video for at most 10 s, one at a time.
        "fs.videoFrames" => (AskThread::Blocking, |_, params| {
            crate::os_thumbnail::frames(params)
        }),
        "macPermissions.status" | "macPermissions.request" | "macPermissions.openPane" => {
            (AskThread::Blocking, crate::mac_permissions::core_ask)
        }
        "diagnostics.facts" => (AskThread::Blocking, |_, _| {
            // The standalone core boot test has no Tauri display or runtime log.
            #[cfg(test)]
            if crate::RUNTIME.get().is_none() {
                return Ok(json!({
                    "system":{"appVersion":"1","packaged":false,"electron":"shell","chrome":"?","platform":"test",
                        "arch":"test","osRelease":"test","osVersion":"test","language":"en"},
                    "display":{"rendering":"hardware","reducedMotion":false},
                    "logLines":["token=private-marker"],"probeLines":[]
                }));
            }
            Ok(crate::native_services::diagnostic_logs::facts())
        }),
        "sidecar.pickFolder" => (AskThread::Blocking, |_, params| {
            crate::page_dialogs::project_folder(params).map(|path| json!(path))
        }),
        "botConnectors.pickFile" => (AskThread::Blocking, |_, params| {
            crate::page_dialogs::connector_file(params).map(|path| json!(path))
        }),
        "diagnosticBundle.destination" => (AskThread::Blocking, |_, params| {
            crate::page_dialogs::bundle_destination(params)
        }),
        _ => return None,
    })
}

impl CoreIpc {
    fn deliver_event(self: &Arc<Self>, generation: u64, frame: &Value) {
        let data = &frame["data"];
        match frame["event"].as_str() {
            Some("desktop.snapshot" | "desktop.cwd") if crate::RUNTIME.get().is_some() => {
                if matches!(self.lock().phase, Phase::Ready {generation: active,..} if active==generation)
                {
                    crate::window_create::update(data);
                }
            }
            Some("diskFull.state") => {
                if crate::ipc_router::set_disk_full(data) && crate::RUNTIME.get().is_some() {
                    crate::page_push::disk_full_state(data);
                }
            }
            Some("prefs.changed") => crate::last_close::prefs_changed(data),
            // Service state can arrive before any document exists, including a UI-free launch.
            Some("pages.broadcast") if crate::RUNTIME.get().is_some() => {
                crate::page_push::core_broadcast(data)
            }
            // The relay socket the shell's agent opened (`remotebytes.relayOpen`): a frame or its end.
            Some("remotebytes.relay") => crate::preview::tabs::relay_event(data),
            Some("port") if data["port"] == 0 => {
                let Some(ask) = data["ask"].as_u64() else {
                    return;
                };
                let method = data["method"].as_str().unwrap_or("");
                let Some((thread, run)) = port_ask(method) else {
                    self.port_answer(
                        generation,
                        ask,
                        Err(crate::wire::WireError::new("unknown_method", method)),
                    );
                    return;
                };
                let method = method.to_owned();
                let params = data["args"].clone();
                let target = Arc::clone(self);
                let work = move |ready: Result<(), String>| {
                    if matches!(target.lock().phase, Phase::Ready { generation: active, .. } if active == generation)
                    {
                        let answer = match ready {
                            Ok(()) => run(&method, &params),
                            Err(error) if method == "shell.openPath" => {
                                Ok(crate::native_services::shellops::open_answer(Err(error)))
                            }
                            Err(error) => Err(crate::failed(error)),
                        };
                        target.port_answer(generation, ask, answer);
                    }
                };
                match thread {
                    #[cfg(windows)]
                    AskThread::Clipboard => {
                        crate::native_services::clipboard::on_worker(move || work(Ok(())))
                    }
                    AskThread::Shell => crate::native_services::shellops::dispatch(work),
                    AskThread::Ui => {
                        if let Err(error) = crate::runtime()
                            .app
                            .run_on_main_thread(move || work(Ok(())))
                        {
                            self.port_answer(generation, ask, Err(crate::failed(error)));
                        }
                    }
                    AskThread::Blocking => {
                        tokio::task::spawn_blocking(move || work(Ok(())));
                    }
                }
            }
            _ => {}
        }
    }

    // A create may settle after the core that asked ended. Only that connection may receive the
    // answer: its successor numbers its asks from one again.
    fn port_answer(
        &self,
        generation: u64,
        ask: u64,
        result: Result<Value, crate::wire::WireError>,
    ) {
        let mut inner = self.lock();
        let Phase::Ready {
            generation: current,
            writer,
            next_id,
            ..
        } = &mut inner.phase
        else {
            return;
        };
        if *current != generation {
            return;
        }
        let params = match result {
            Ok(value) => json!({"port": 0, "ask": ask, "ok": true, "value": value}),
            Err(error) => {
                json!({"port": 0, "ask": ask, "ok": false, "code": error.code, "message": error.message})
            }
        };
        let id = *next_id;
        *next_id += 1;
        let _ = writer.send(WireFrame {
            line: json!({"id": id, "method": "ports.answer", "params": params}).to_string(),
            bin: None,
        });
    }
}

fn deliver_reply(pending: &Waiting, generation: u64, mut frame: Value, mut bin: Option<Vec<u8>>) {
    let Some(id) = frame["id"].as_u64() else {
        return;
    };
    let reply = pending.relock().remove(&id);
    let Some((reply, answered)) = reply else {
        return;
    };
    let after = frame["pushed"]
        .as_u64()
        .filter(|&n| n > 0)
        .map(|pushed| AfterPush { generation, pushed });
    let outcome = if frame["ok"] == true {
        let result = frame.get_mut("result");
        let mut value = match answered {
            Answered::Ipc => result.and_then(|result| result.get_mut("value")),
            Answered::Method(tail) => {
                if let Some(tail) = tail {
                    *tail.relock() = bin.take();
                }
                result
            }
        }
        .map(Value::take);
        if let (Some(v), Some(bytes)) = (&mut value, bin.as_deref())
            && let Err(err) = unpack_bin_refs(v, bytes)
        {
            let _ = reply.send((after, Err(err)));
            return;
        }
        Ok(value)
    } else {
        let code = frame["error"]["code"].as_str().unwrap_or("failed");
        let message = frame["error"]["message"]
            .as_str()
            .unwrap_or("momo-core refused IPC call");
        Err(json!({"code": code, "message": message}))
    };
    let _ = reply.send((after, outcome));
}

#[allow(clippy::too_many_arguments)]
fn dispatch_to_ready(
    writer: &async_mpsc::UnboundedSender<WireFrame>,
    pending: &Waiting,
    id: u64,
    caller: Value,
    dir: Dir,
    channel: &str,
    args: &Value,
    reply: Reply,
) {
    let frame = match pack_bin_value(args) {
        Ok(None) => WireFrame {
            line: json!({
                "id": id,
                "method": "ipc.call",
                "params": {
                    "caller": caller,
                    "channel": channel,
                    "dir": dir.name(),
                    "args": args,
                }
            })
            .to_string(),
            bin: None,
        },
        Ok(Some((packed_args, bin))) => WireFrame {
            line: json!({
                "id": id,
                "method": "ipc.call",
                "params": {
                    "caller": caller,
                    "channel": channel,
                    "dir": dir.name(),
                    "args": packed_args,
                },
                "bin": bin.len(),
            })
            .to_string(),
            bin: Some(bin),
        },
        Err(err) => {
            let _ = reply.send((None, Err(err)));
            return;
        }
    };
    match dir {
        Dir::Invoke => send_waiting(writer, pending, id, frame, reply, Answered::Ipc),
        Dir::Send => {
            // A send acknowledges once queued for the core's writer stream (docs/rust-node-removal.md §4).
            if writer.send(frame).is_ok() {
                let _ = reply.send((None, Ok(None)));
            } else {
                let _ = reply.send((None, Err(core_exited("momo-core ended"))));
            }
        }
    }
}

/// Sends `frame` and waits for `id`'s answer; a connection already gone fails it at once.
fn send_waiting(
    writer: &async_mpsc::UnboundedSender<WireFrame>,
    pending: &Waiting,
    id: u64,
    frame: WireFrame,
    reply: Reply,
    answered: Answered,
) {
    {
        let mut waiting = pending.relock();
        // Dropped while startup held the call. Serialize with PendingCall::drop so a
        // concurrent cancellation cannot leave a sender in the map after the drain.
        if !reply.is_closed() {
            waiting.insert(id, (reply, answered));
        }
    }
    if writer.send(frame).is_err()
        && let Some((reply, _)) = pending.relock().remove(&id)
    {
        let _ = reply.send((None, Err(core_exited("momo-core ended"))));
    }
}

/// One of the core's own methods (`{id, method, params}`), answered with its whole `result`.
fn dispatch_method(
    writer: &async_mpsc::UnboundedSender<WireFrame>,
    pending: &Waiting,
    id: u64,
    method: &str,
    params: &Value,
    reply: Reply,
    tail: Option<Tail>,
) {
    let frame = WireFrame {
        line: json!({"id": id, "method": method, "params": params}).to_string(),
        bin: None,
    };
    send_waiting(writer, pending, id, frame, reply, Answered::Method(tail));
}

/// The blockers a core asked for go with it (`power::core_gone`), on the UI thread their execution state belongs to.
/// Its asks run there too, behind the generation check, so none of them lands after this.
fn release_core_blockers() {
    if crate::RUNTIME.get().is_some() {
        crate::ui::run(crate::native_services::power::core_gone);
    }
}

fn fail_phase(phase: Phase, error: Value) {
    match phase {
        Phase::Idle => {}
        Phase::Starting { held, shutdown, .. } => {
            drop(shutdown);
            for item in held {
                let _ = item.reply.send((None, Err(error.clone())));
            }
        }
        Phase::Ready {
            pending, _shutdown, ..
        } => {
            drop(_shutdown);
            let waiting = std::mem::take(&mut *pending.relock());
            for (_, (reply, _)) in waiting {
                let _ = reply.send((None, Err(error.clone())));
            }
        }
    }
}

fn caller_json(caller: &Caller) -> Value {
    match caller {
        Caller::Page(identity) => json!({
            "key": format!("w{}", identity.wc),
            "window": identity.wc as i64,
            "connId": Value::Null,
            "deviceId": Value::Null,
        }),
        Caller::Main {
            key,
            window,
            conn_id,
            device_id,
            schedule_reservation_id,
            native_window,
        } => {
            let mut map = serde_json::Map::new();
            map.insert("key".into(), json!(key));
            map.insert("window".into(), json!(window));
            map.insert("connId".into(), json!(conn_id));
            map.insert("deviceId".into(), json!(device_id));
            if let Some(id) = schedule_reservation_id {
                map.insert("scheduleReservationId".into(), json!(id));
            }
            if let Some(native) = native_window {
                map.insert("nativeWindow".into(), json!(native));
            }
            Value::Object(map)
        }
    }
}

fn core_exited(message: &str) -> Value {
    json!({"code": "core_exited", "message": message})
}

static GLOBAL: LazyLock<Arc<CoreIpc>> = LazyLock::new(|| Arc::new(CoreIpc::new()));
static GLOBAL_ORDER: LazyLock<Arc<DispatchOrder>> = LazyLock::new(DispatchOrder::new);

pub(crate) fn set_policy(policy: Value, user_data: &Path) {
    GLOBAL.set_policy(policy, user_data);
}

pub(crate) fn starting(generation: u64) {
    GLOBAL.starting(generation);
}

pub(crate) fn started(generation: u64, address: String, token: String) {
    GLOBAL.started(generation, address, token);
}

pub(crate) fn ended(generation: u64) {
    GLOBAL.ended(generation);
}

/// `CoreIpc::call_method` on the running core.
pub(crate) fn call_method(method: &'static str, params: Value) -> Result<PendingCall, Value> {
    GLOBAL.call_method(method, params)
}

/// `CoreIpc::push_method` on the running core.
pub(crate) fn push_method(method: &'static str, params: Value) {
    GLOBAL.push_method(method, params);
}

/// `call_method` for a method that answers its body as a raw `bin` tail (`visual.file`): the tail is in the `Tail` once
/// the call's `wait` returns `Ok`.
pub(crate) fn call_method_bin(
    method: &'static str,
    params: Value,
) -> Result<(PendingCall, Tail), Value> {
    let tail = Tail::default();
    let pending = GLOBAL.method_call(method, params, Some(Arc::clone(&tail)))?;
    Ok((pending, tail))
}

/// `<userData>/prefs.json`, which the core's `prefs.update` writes, once `route_core` named `<userData>`.
pub(crate) fn prefs_file() -> Option<PathBuf> {
    GLOBAL.user_data().map(|dir| dir.join("prefs.json"))
}

/// `<userData>` once `route_core` named it.
pub(crate) fn user_data() -> Option<PathBuf> {
    GLOBAL.user_data()
}

pub(crate) fn reserve_order(key: &str) -> OrderTicket {
    GLOBAL_ORDER.reserve(key)
}

pub(crate) fn start_call(
    caller: &Caller,
    dir: Dir,
    channel: &str,
    args: &Value,
) -> Result<PendingCall, Value> {
    GLOBAL.start_call(caller, dir, channel, args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conn;
    use crate::registry::Identity;
    use std::io::{BufRead as _, BufReader as StdBufReader, Read as _, Write as _};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;

    #[tokio::test(start_paused = true)]
    async fn unanswered_calls_yield_and_settle_on_timeout_or_generation_loss() {
        let ipc = CoreIpc::new();
        ipc.starting(1);
        let pending = ipc.call_method("pool.quitRisk", json!({})).unwrap();
        let expired = ipc.call_method("pool.quitRisk", json!({})).unwrap();
        let waiting = tokio::spawn(pending.wait());
        let error = expired.wait_for(Duration::from_secs(1)).await.unwrap_err();
        assert_eq!(error["code"], "timeout");
        assert!(!waiting.is_finished());
        ipc.ended(1);
        assert_eq!(waiting.await.unwrap().unwrap_err()["code"], "core_exited");
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_and_expired_receivers_release_their_slots_even_without_a_reply() {
        let ipc = CoreIpc::new();
        let (writer, _rx) = async_mpsc::unbounded_channel();
        let pending = Waiting::default();
        let (shutdown, _stopped) = oneshot::channel();
        ipc.lock().phase = Phase::Ready {
            generation: 71,
            writer,
            pending: pending.clone(),
            next_id: 2,
            _shutdown: shutdown,
        };
        let first = ipc.call_method("pool.quitRisk", json!({})).unwrap();
        let second = ipc.call_method("pool.quitRisk", json!({})).unwrap();
        let third = ipc.call_method("pool.quitRisk", json!({})).unwrap();
        let cancelled = tokio::spawn(first.wait());
        cancelled.abort();
        assert!(cancelled.await.unwrap_err().is_cancelled());
        assert_eq!(
            second.wait_for(Duration::from_secs(1)).await.unwrap_err()["code"],
            "timeout"
        );
        assert_eq!(pending.relock().len(), 1);
        deliver_reply(&pending, 71, json!({"id":4, "ok":true,"result":7}), None);
        assert_eq!(third.wait().await, Ok(Some(json!(7))));
        assert!(pending.relock().is_empty());
    }

    #[tokio::test]
    async fn cancelling_a_ticket_mid_wait_keeps_its_successor_behind_the_first_call() {
        let order = DispatchOrder::new();
        let first = order.reserve("page").wait_turn().await;
        let middle = order.reserve("page");
        let last = order.reserve("page");
        let middle = tokio::spawn(middle.wait_turn());
        tokio::task::yield_now().await;
        middle.abort();
        assert!(matches!(middle.await, Err(error) if error.is_cancelled()));
        let mut waiting = std::pin::pin!(last.wait_turn());
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("cancelled ticket released its successor too soon"),
            _ = tokio::task::yield_now() => {}
        }
        drop(first);
        drop(waiting.await);
        assert!(order.state.relock().1.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn pending_receivers_do_not_keep_the_last_senders_alive() {
        let ipc = CoreIpc::new();
        let (writer, _rx) = async_mpsc::unbounded_channel();
        let (shutdown, _stopped) = oneshot::channel();
        ipc.lock().phase = Phase::Ready {
            generation: 73,
            writer,
            pending: Waiting::default(),
            next_id: FIRST_CALL,
            _shutdown: shutdown,
        };
        let call = ipc.call_method("pool.quitRisk", json!({})).unwrap();
        drop(ipc);
        let error = call.wait_for(Duration::from_secs(1)).await.unwrap_err();
        assert_eq!(error["code"], "core_exited");
    }

    /// The core reads `push`, and skips a `method` without an id (`Head` of `base/src/wire.rs`): the agent's hello
    /// and every relay frame after it, and `desktop.power`, were lost to the wrong key.
    #[test]
    fn a_push_names_its_method_the_way_the_core_reads_one() {
        let ipc = CoreIpc::new();
        let (writer, mut sent) = async_mpsc::unbounded_channel();
        let (shutdown, _stopped) = oneshot::channel();
        ipc.lock().phase = Phase::Ready {
            generation: 74,
            writer,
            pending: Waiting::default(),
            next_id: FIRST_CALL,
            _shutdown: shutdown,
        };
        ipc.push_method("remotebytes.relaySend", json!({"socket":7,"data":"{}"}));
        let line: Value = serde_json::from_str(&sent.try_recv().unwrap().line).unwrap();
        assert_eq!(
            line,
            json!({"push":"remotebytes.relaySend","params":{"socket":7,"data":"{}"}})
        );
    }

    fn test_addr(tag: &str) -> String {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        #[cfg(windows)]
        return format!(
            "\\\\.\\pipe\\momo-core-ipc-test-{}-{tag}-{n}",
            std::process::id()
        );
        #[cfg(not(windows))]
        return std::env::temp_dir()
            .join(format!("core-ipc-{}-{tag}-{n}.sock", std::process::id()))
            .to_string_lossy()
            .into_owned();
    }

    fn page_caller(wc: u64) -> Caller {
        Caller::Page(Identity {
            win: Some(1),
            wc,
            generation: 1,
        })
    }

    fn read_std_frame(reader: &mut impl std::io::BufRead) -> io::Result<Option<Value>> {
        let mut line = Vec::new();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
        let head: Value = serde_json::from_slice(&line).unwrap_or(Value::Null);
        if let Some(bin) = head["bin"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0)
        {
            let mut skip = vec![0u8; bin];
            reader.read_exact(&mut skip)?;
        }
        Ok(Some(head))
    }

    fn is_starting(ipc: &CoreIpc, generation: u64) -> bool {
        matches!(
            ipc.lock().phase,
            Phase::Starting {
                generation: current,
                ..
            } if current == generation
        )
    }

    #[tokio::test]
    async fn only_large_frames_release_the_line_and_keep_the_next_frame_aligned() {
        for size in [LARGE_JSON - 1, LARGE_JSON] {
            let mut input = br#"{"event":"update","data":""#.to_vec();
            let end = b"\",\"bin\":3}\r\n";
            input.resize(size - end.len(), b'a');
            input.extend_from_slice(end);
            input.extend_from_slice(b"x\ny{\"id\":2}\n");
            let mut reader = input.as_slice();
            let mut line = Vec::new();
            let (event, tail) = read_frame(&mut reader, &mut line).await.unwrap().unwrap();
            assert_eq!(event["event"], "update");
            assert_eq!(tail.as_deref(), Some(b"x\ny".as_slice()));
            assert_eq!(line.capacity() == 0, size >= LARGE_JSON);
            assert_eq!(
                read_frame(&mut reader, &mut line).await.unwrap(),
                Some((json!({"id": 2}), None))
            );
        }
    }

    #[tokio::test]
    async fn outgoing_asks_leave_a_partially_received_reply_intact() {
        // The eight-byte pipe makes write_all of each longer fragment wait for the pump to read
        // part of it before the outgoing frame is sent. Neither a header nor a binary read restarts.
        let (shell, core) = tokio::io::duplex(8);
        let (shell_r, mut shell_w) = tokio::io::split(shell);
        let (core_r, mut core_w) = tokio::io::split(core);
        let (tx, mut out) = async_mpsc::unbounded_channel();
        let pump = tokio::spawn(async move {
            let mut frames = Vec::new();
            pump_frames(
                &mut BufReader::new(shell_r),
                &mut shell_w,
                &mut out,
                |frame, bin| frames.push((frame, bin)),
            )
            .await;
            frames
        });
        let mut replies = BufReader::new(core_r).lines();
        for fragment in [&br#"{"id":1234"#[..], &b",\"bin\":12}\n0123456789"[..]] {
            core_w.write_all(fragment).await.unwrap();
            tx.send(WireFrame {
                line: "ask".into(),
                bin: None,
            })
            .unwrap();
            assert_eq!(replies.next_line().await.unwrap().as_deref(), Some("ask"));
        }
        core_w.write_all(b"ab").await.unwrap();
        core_w.shutdown().await.unwrap();
        assert_eq!(
            pump.await.unwrap(),
            [(json!({"id":1234,"bin":12}), Some(b"0123456789ab".to_vec()))]
        );
    }

    #[test]
    fn port_asks_run_on_the_thread_their_work_needs() {
        let thread = |method| port_ask(method).map(|(thread, _)| thread);
        for method in [
            "shell.openPath",
            "shell.revealPath",
            "shell.openExternal",
            "shell.openPageExternal",
        ] {
            let expected = if cfg!(windows) {
                AskThread::Shell
            } else {
                AskThread::Ui
            };
            assert_eq!(thread(method), Some(expected), "{method}");
        }
        for method in [
            "win.create",
            #[cfg(not(windows))]
            "clipboard.writePassword",
            "power.blockerStart",
            "power.blockerStop",
        ] {
            assert_eq!(thread(method), Some(AskThread::Ui), "{method}");
        }
        #[cfg(windows)]
        assert_eq!(
            thread("clipboard.writePassword"),
            Some(AskThread::Clipboard)
        );
        for method in [
            "shell.trashItem",
            "fs.saveDestination",
            "fs.osThumbnail",
            "fs.videoFrames",
            "ipc.paired",
            "net.online",
            "macPermissions.status",
            "macPermissions.request",
            "macPermissions.openPane",
            "diagnostics.facts",
            "diagnosticBundle.destination",
            "sidecar.pickFolder",
            "botConnectors.pickFile",
            "previewProfile.create",
            "previewProfile.delete",
            "previewProfile.pickExtension",
            "previewProfile.commitExtension",
            "previewProfile.discardExtension",
            "previewProfile.revokeExtension",
            "runtime.startupMark",
            "runtime.startupStep",
        ] {
            assert_eq!(thread(method), Some(AskThread::Blocking), "{method}");
        }
        assert_eq!(thread(""), None);
    }

    #[test]
    fn malformed_file_and_permission_asks_do_not_touch_the_os() {
        for method in [
            "shell.trashItem",
            "fs.saveDestination",
            "fs.osThumbnail",
            "fs.videoFrames",
            "macPermissions.request",
            "macPermissions.openPane",
        ] {
            let (_, run) = port_ask(method).unwrap();
            assert_eq!(run(method, &json!({})).unwrap_err().code, "invalid");
        }
        let (.., save) = port_ask("fs.saveDestination").unwrap();
        assert_eq!(
            save(
                "fs.saveDestination",
                &json!({"wc":-4, "defaultPath":"file"})
            ),
            Ok(Value::Null)
        );
    }

    #[test]
    fn idle_core_fails_with_core_exited() {
        let ipc = Arc::new(CoreIpc::new());
        let err = ipc
            .call(
                &page_caller(7),
                Dir::Invoke,
                "draft-pictures:read",
                &json!([]),
            )
            .unwrap_err();
        assert_eq!(err["code"], "core_exited");
    }

    #[test]
    fn direct_desktop_answers_wait_off_the_reader_and_paired_answers_can_pass_them() {
        let pending: Waiting = Arc::default();
        let generation = 711;
        let (done, finished) = mpsc::channel();
        for (id, desktop, ok) in [(1, true, true), (2, true, false), (3, false, true)] {
            let (reply, wait) = oneshot::channel();
            let call = PendingCall {
                wait,
                registration: None,
                desktop,
                removal: false,
            };
            let done = done.clone();
            thread::spawn(move || done.send((id, call.blocking_wait())).unwrap());
            let frame = json!({"id":id, "ok":ok, "result":{"value":id}, "error":{"code":"gone","message":"gone"}, "pushed":4});
            pending.lock().unwrap().insert(id, (reply, Answered::Ipc));
            deliver_reply(&pending, generation, frame, None);
        }
        assert_eq!(
            finished.recv_timeout(Duration::from_secs(5)).unwrap(),
            (3, Ok(Some(json!(3))))
        );
        assert!(finished.recv_timeout(Duration::from_millis(50)).is_err());
        crate::core_pages::ended(generation);
        let mut rest = (0..2)
            .map(|_| finished.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect::<Vec<_>>();
        rest.sort_by_key(|(id, _)| *id);
        assert_eq!(
            rest,
            [
                (1, Ok(Some(json!(1)))),
                (2, Err(json!({"code":"gone", "message":"gone"})))
            ]
        );
    }

    #[test]
    fn successful_answers_move_the_value_and_preserve_missing_and_null() {
        let answer = |kind, result: Option<Value>| {
            let pending = Waiting::default();
            let (reply, mut wait) = oneshot::channel();
            pending.relock().insert(5, (reply, kind));
            let mut frame = json!({"id": 5, "ok": true, "pushed": 8});
            if let Some(result) = result {
                frame["result"] = result;
            }
            deliver_reply(&pending, 19, frame, None);
            let (after, result) = wait.try_recv().unwrap();
            assert_eq!(
                after,
                Some(AfterPush {
                    generation: 19,
                    pushed: 8
                })
            );
            result.unwrap()
        };
        for kind in [
            Answered::Ipc,
            Answered::Method(None),
            Answered::Method(Some(Tail::default())),
        ] {
            let text = "a".repeat(LARGE_JSON);
            let original = text.as_ptr();
            let mut result = Value::Null;
            match kind {
                Answered::Ipc => result["value"] = Value::String(text),
                Answered::Method(_) => result = Value::String(text),
            }
            let received = answer(kind, Some(result)).unwrap();
            assert_eq!(received.as_str().unwrap().as_ptr(), original);
        }
        assert_eq!(answer(Answered::Ipc, None), None);
        assert_eq!(answer(Answered::Ipc, Some(json!({}))), None);
        assert_eq!(
            answer(Answered::Ipc, Some(json!({"value": null}))),
            Some(Value::Null)
        );
        assert_eq!(answer(Answered::Method(None), None), None);
        assert_eq!(
            answer(Answered::Method(None), Some(Value::Null)),
            Some(Value::Null)
        );
    }

    #[test]
    fn a_method_asking_for_its_tail_gets_the_raw_bin_and_its_whole_result() {
        let pending: Waiting = Arc::default();
        let (reply, wait) = oneshot::channel();
        let tail = Tail::default();
        pending
            .lock()
            .unwrap()
            .insert(5, (reply, Answered::Method(Some(Arc::clone(&tail)))));
        let frame =
            json!({"id": 5, "ok": true, "result": {"status": 200, "headers": {}}, "bin": 3});
        deliver_reply(&pending, 1, frame, Some(vec![0, 255, 7]));
        let call = PendingCall {
            wait,
            registration: None,
            desktop: false,
            removal: false,
        };
        assert_eq!(
            call.blocking_wait(),
            Ok(Some(json!({"status": 200, "headers": {}})))
        );
        assert_eq!(tail.lock().unwrap().as_deref(), Some(&[0, 255, 7][..]));
    }

    #[test]
    fn core_methods_go_in_order_with_page_calls_and_answer_their_whole_result() {
        let ipc = Arc::new(CoreIpc::new());
        assert_eq!(
            ipc.call_method("pool.quitRisk", json!({}))
                .err()
                .map(|err| err["code"].clone()),
            Some(json!("core_exited"))
        );
        assert_eq!(ipc.user_data(), None);

        let addr = test_addr("method");
        let mut listener = conn::Listener::bind(&addr).unwrap();
        ipc.starting(1);
        ipc.started(1, addr.clone(), "tok-m".into());
        // Held while the generation starts, in the order they were made.
        let page = ipc
            .start_call(
                &page_caller(3),
                Dir::Invoke,
                "draft-pictures:read",
                &json!([]),
            )
            .unwrap();
        let method = ipc
            .call_method(
                "prefs.update",
                json!({"file": "/p/prefs.json", "key": "k", "value": true}),
            )
            .unwrap();

        let server = thread::spawn(move || {
            let conn = listener.accept().unwrap();
            let mut out = conn.try_clone().unwrap();
            let mut reader = StdBufReader::new(conn);
            let _hello = read_std_frame(&mut reader).unwrap().unwrap();
            writeln!(out, "{}", json!({"event": "ready", "data": {}})).unwrap();
            let start = read_std_frame(&mut reader).unwrap().unwrap();
            writeln!(
                out,
                "{}",
                json!({"id": start["id"], "ok": true, "result": {}})
            )
            .unwrap();
            out.flush().unwrap();
            let mut seen = Vec::new();
            for _ in 0..3 {
                let req = read_std_frame(&mut reader).unwrap().unwrap();
                let reply = if req["method"] == "ipc.call" {
                    json!({"id": req["id"], "ok": true, "result": {"value": "page"}})
                } else if req["method"] == "pool.quitRisk" {
                    json!({"id": req["id"], "ok": false, "error": {"code": "internal", "message": "no hub"}})
                } else {
                    json!({"id": req["id"], "ok": true, "result": {"value": true}})
                };
                seen.push((req["method"].clone(), req["params"].clone()));
                writeln!(out, "{reply}").unwrap();
                out.flush().unwrap();
            }
            seen
        });
        ipc.set_policy(json!({}), Path::new("/p"));
        assert_eq!(page.blocking_wait(), Ok(Some(json!("page"))));
        assert_eq!(method.blocking_wait(), Ok(Some(json!({"value": true}))));
        assert_eq!(ipc.user_data(), Some(PathBuf::from("/p")));
        // Sent at once on the ready connection; a refusal is the core's error.
        let refused = ipc
            .call_method("pool.quitRisk", json!({}))
            .unwrap()
            .blocking_wait();
        assert_eq!(
            refused,
            Err(json!({"code": "internal", "message": "no hub"}))
        );
        let seen = server.join().unwrap();
        assert_eq!(seen[0].0, "ipc.call");
        assert_eq!(
            seen[1],
            (
                json!("prefs.update"),
                json!({"file": "/p/prefs.json", "key": "k", "value": true})
            )
        );
        assert_eq!(seen[2], (json!("pool.quitRisk"), json!({})));
        ipc.ended(1);
        #[cfg(not(windows))]
        let _ = std::fs::remove_file(&addr);
    }

    #[test]
    fn holds_calls_until_policy_and_ipc_start_and_preserves_undefined_vs_null() {
        let addr = test_addr("hold");
        let mut listener = conn::Listener::bind(&addr).unwrap();
        let ipc = Arc::new(CoreIpc::new());
        ipc.starting(1);
        ipc.started(1, addr.clone(), "tok-1".into());

        // Start two calls while policy has not arrived yet: both hold until ipc.start completes.
        let c1 = Arc::clone(&ipc);
        let t1 = thread::spawn(move || {
            c1.call(
                &page_caller(5),
                Dir::Invoke,
                "draft-pictures:put",
                &json!(["id-1"]),
            )
        });
        let c2 = Arc::clone(&ipc);
        let t2 = thread::spawn(move || {
            c2.call(
                &Caller::Main {
                    key: "c9".into(),
                    window: Some(-1),
                    conn_id: Some("9".into()),
                    device_id: Some("phone-a".into()),
                    schedule_reservation_id: None,
                    native_window: None,
                },
                Dir::Invoke,
                "draft-pictures:read",
                &json!(["id-1"]),
            )
        });

        // Stand-in core server verifies hello, ipc.start, and both ipc.call requests.
        let server = thread::spawn(move || {
            let conn = listener.accept().unwrap();
            let mut out = conn.try_clone().unwrap();
            let mut reader = StdBufReader::new(conn);
            let hello = read_std_frame(&mut reader).unwrap().unwrap();
            assert_eq!(hello, json!({"token": "tok-1", "client": "main"}));
            writeln!(
                out,
                "{}",
                json!({"event": "ready", "data": {"protocol": 1}})
            )
            .unwrap();
            out.flush().unwrap();

            let start = read_std_frame(&mut reader).unwrap().unwrap();
            assert_eq!(start["method"], "ipc.start");
            assert_eq!(start["params"]["userData"], "/tmp/profile");
            writeln!(
                out,
                "{}",
                json!({"id": start["id"], "ok": true, "result": {"channels": []}})
            )
            .unwrap();
            out.flush().unwrap();

            let mut seen = Vec::new();
            for _ in 0..2 {
                let req = read_std_frame(&mut reader).unwrap().unwrap();
                assert_eq!(req["method"], "ipc.call");
                let ch = req["params"]["channel"].as_str().unwrap().to_owned();
                seen.push((ch.clone(), req["params"]["caller"].clone()));
                let reply = if ch == "draft-pictures:put" {
                    // Omitted `value` => JS `undefined`.
                    json!({"id": req["id"], "ok": true, "result": {}})
                } else {
                    // Explicit `null` => JS `null`.
                    json!({"id": req["id"], "ok": true, "result": {"value": null}})
                };
                writeln!(out, "{reply}").unwrap();
                out.flush().unwrap();
            }
            seen
        });

        // Handing over policy triggers the connection and releases held calls.
        ipc.set_policy(
            json!({"draft-pictures:put": {"dir": "invoke"}}),
            Path::new("/tmp/profile"),
        );

        assert_eq!(t1.join().unwrap(), Ok(None));
        assert_eq!(t2.join().unwrap(), Ok(Some(Value::Null)));
        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen.iter().any(|(ch, caller)| {
            ch == "draft-pictures:put" && caller["key"] == "w5" && caller["deviceId"].is_null()
        }));
        assert!(seen.iter().any(|(ch, caller)| {
            ch == "draft-pictures:read" && caller["key"] == "c9" && caller["deviceId"] == "phone-a"
        }));
        ipc.ended(1);
        #[cfg(not(windows))]
        let _ = std::fs::remove_file(&addr);
    }

    #[test]
    fn ending_generation_fails_in_flight_calls_and_ignores_stale_ended() {
        let addr = test_addr("end");
        let mut listener = conn::Listener::bind(&addr).unwrap();
        let ipc = Arc::new(CoreIpc::new());
        ipc.set_policy(json!({}), Path::new("/tmp/p"));
        ipc.starting(1);
        ipc.started(1, addr.clone(), "tok-2".into());

        let (got_call, wait_call) = mpsc::channel();
        let server = thread::spawn(move || {
            let conn = listener.accept().unwrap();
            let mut out = conn.try_clone().unwrap();
            let mut reader = StdBufReader::new(conn);
            let _hello = read_std_frame(&mut reader).unwrap().unwrap();
            writeln!(
                out,
                "{}",
                json!({"event": "ready", "data": {"protocol": 1}})
            )
            .unwrap();
            out.flush().unwrap();
            let start = read_std_frame(&mut reader).unwrap().unwrap();
            writeln!(
                out,
                "{}",
                json!({"id": start["id"], "ok": true, "result": {"channels": []}})
            )
            .unwrap();
            out.flush().unwrap();
            let req = read_std_frame(&mut reader).unwrap().unwrap();
            let _ = got_call.send(req["params"]["channel"].as_str().unwrap().to_owned());
            // Never answer; wait for the shell to close its end on supersede.
            let _ = read_std_frame(&mut reader);
        });

        let c = Arc::clone(&ipc);
        let inflight = thread::spawn(move || {
            c.call(
                &page_caller(2),
                Dir::Invoke,
                "draft-pictures:read",
                &json!([]),
            )
        });
        assert_eq!(
            wait_call.recv_timeout(Duration::from_secs(5)).unwrap(),
            "draft-pictures:read"
        );

        // Superseding with generation 2 closes generation 1's stream and fails its in-flight call immediately.
        ipc.starting(2);
        let err = inflight.join().unwrap().unwrap_err();
        assert_eq!(err["code"], "core_exited");
        // Late `ended(1)` must NOT cancel generation 2.
        ipc.ended(1);
        assert!(is_starting(&ipc, 2));
        ipc.ended(2);
        assert!(!is_starting(&ipc, 2));
        // The server observes EOF as soon as generation 1's stream drops.
        server.join().unwrap();
        #[cfg(not(windows))]
        let _ = std::fs::remove_file(&addr);
    }

    #[test]
    fn round_trips_binary_bin_tail_in_request_and_reply_and_keeps_json_bin_free() {
        let addr = test_addr("bin");
        let mut listener = conn::Listener::bind(&addr).unwrap();
        let ipc = Arc::new(CoreIpc::new());
        ipc.set_policy(json!({}), Path::new("/tmp/p"));
        ipc.starting(1);
        ipc.started(1, addr.clone(), "tok-bin".into());

        let server = thread::spawn(move || {
            let conn = listener.accept().unwrap();
            let mut out = conn.try_clone().unwrap();
            let mut reader = StdBufReader::new(conn);
            let _hello = read_std_frame(&mut reader).unwrap().unwrap();
            writeln!(
                out,
                "{}",
                json!({"event": "ready", "data": {"protocol": 1}})
            )
            .unwrap();
            out.flush().unwrap();
            let start = read_std_frame(&mut reader).unwrap().unwrap();
            writeln!(
                out,
                "{}",
                json!({"id": start["id"], "ok": true, "result": {"channels": []}})
            )
            .unwrap();
            out.flush().unwrap();

            // 1. Plain JSON call: no `bin` key on the wire.
            let mut line = Vec::new();
            reader.read_until(b'\n', &mut line).unwrap();
            let req1: Value = serde_json::from_slice(&line).unwrap();
            assert!(req1.get("bin").is_none());
            writeln!(
                out,
                "{}",
                json!({"id": req1["id"], "ok": true, "result": {"value": {"ok": true}}})
            )
            .unwrap();
            out.flush().unwrap();

            // 2. Upload request with two binary fields (non-empty + empty) -> receives raw bin tail and answers with binary tail.
            line.clear();
            reader.read_until(b'\n', &mut line).unwrap();
            let req2: Value = serde_json::from_slice(&line).unwrap();
            assert_eq!(req2["bin"], 4);
            let mut req2_bin = vec![0u8; 4];
            reader.read_exact(&mut req2_bin).unwrap();
            assert_eq!(req2_bin, vec![0x00, 0x7f, 0x80, 0xff]);
            assert_eq!(
                req2["params"]["args"],
                json!([{"data": {"$binRef": [0, 4]}, "empty": {"$binRef": [4, 0]}}])
            );
            let reply_bytes = [0x89u8, 0x50, 0x4e, 0x47, 0x0d];
            writeln!(
                out,
                "{}",
                json!({
                    "id": req2["id"],
                    "ok": true,
                    "result": {"value": {"ok": true, "data": {"$binRef": [0, 5]}, "empty": {"$binRef": [5, 0]}}},
                    "bin": reply_bytes.len(),
                })
            )
            .unwrap();
            out.write_all(&reply_bytes).unwrap();
            out.flush().unwrap();

            // 3. Empty `bin: 0` reply (e.g. failed fs:read-binary returning Uint8Array(0)).
            line.clear();
            reader.read_until(b'\n', &mut line).unwrap();
            let req3: Value = serde_json::from_slice(&line).unwrap();
            writeln!(
                out,
                "{}",
                json!({
                    "id": req3["id"],
                    "ok": true,
                    "result": {"value": {"ok": false, "data": {"$binRef": [0, 0]}}},
                    "bin": 0,
                })
            )
            .unwrap();
            out.flush().unwrap();

            // 4. Out-of-bounds `$binRef` in reply fails cleanly with `protocol`.
            line.clear();
            reader.read_until(b'\n', &mut line).unwrap();
            let req4: Value = serde_json::from_slice(&line).unwrap();
            writeln!(
                out,
                "{}",
                json!({
                    "id": req4["id"],
                    "ok": true,
                    "result": {"value": {"data": {"$binRef": [0, 10]}}},
                    "bin": 2,
                })
            )
            .unwrap();
            out.write_all(&[1, 2]).unwrap();
            out.flush().unwrap();
            // Keep connection alive while the client exercises invalid-base64 rejection before `ipc.ended(1)`.
            let _ = read_std_frame(&mut reader);
        });

        let plain = ipc
            .call(
                &page_caller(1),
                Dir::Invoke,
                "fs:stat",
                &json!([{"path": "a"}]),
            )
            .unwrap();
        assert_eq!(plain, Some(json!({"ok": true})));

        let upload = ipc
            .call(
                &page_caller(1),
                Dir::Invoke,
                "fs:upload-to-host",
                &json!([{"data": {"$bin": BASE64.encode([0x00u8, 0x7f, 0x80, 0xff])}, "empty": {"$bin": ""}}]),
            )
            .unwrap();
        assert_eq!(
            upload,
            Some(json!({
                "ok": true,
                "data": {"$bin": BASE64.encode([0x89u8, 0x50, 0x4e, 0x47, 0x0d])},
                "empty": {"$bin": ""},
            }))
        );

        let empty_reply = ipc
            .call(
                &page_caller(1),
                Dir::Invoke,
                "fs:read-binary",
                &json!([{"path": "missing"}]),
            )
            .unwrap();
        assert_eq!(
            empty_reply,
            Some(json!({"ok": false, "data": {"$bin": ""}}))
        );

        let bad_bounds = ipc
            .call(
                &page_caller(1),
                Dir::Invoke,
                "fs:read-binary",
                &json!([{"path": "bad"}]),
            )
            .unwrap_err();
        assert_eq!(bad_bounds["code"], "protocol");

        let bad_b64 = ipc
            .call(
                &page_caller(1),
                Dir::Invoke,
                "fs:upload-to-host",
                &json!([{"data": {"$bin": "!!!not-base64!!!"}}]),
            )
            .unwrap_err();
        assert_eq!(bad_b64["code"], "invalid");

        ipc.ended(1);
        server.join().unwrap();
        #[cfg(not(windows))]
        let _ = std::fs::remove_file(&addr);
    }

    #[test]
    fn dispatch_order_preserves_arrival_order_across_out_of_order_tasks_and_early_drops() {
        let addr = test_addr("order");
        let mut listener = conn::Listener::bind(&addr).unwrap();
        let ipc = Arc::new(CoreIpc::new());
        ipc.set_policy(json!({}), Path::new("/tmp/order"));
        ipc.starting(1);
        ipc.started(1, addr.clone(), "tok-order".into());

        let server = thread::spawn(move || {
            let stream = listener.accept().unwrap();
            let mut reader = StdBufReader::new(stream.try_clone().unwrap());
            let mut out = stream;
            let _hello = read_std_frame(&mut reader).unwrap().unwrap();
            writeln!(out, "{}", json!({"event": "ready", "version": 1})).unwrap();
            out.flush().unwrap();
            let start = read_std_frame(&mut reader).unwrap().unwrap();
            writeln!(
                out,
                "{}",
                json!({"id": start["id"], "ok": true, "result": {}})
            )
            .unwrap();
            out.flush().unwrap();

            // Expect all 3 `prefs:set` calls strictly in arrival order ("first", "second", "third")
            // even though their async tasks execute in reverse order and a dropped middle ticket sits between them.
            let mut seen = Vec::new();
            let mut ids = Vec::new();
            for _ in 0..3 {
                let req = read_std_frame(&mut reader).unwrap().unwrap();
                seen.push(
                    req["params"]["args"][0]["value"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                );
                ids.push(req["id"].clone());
            }
            assert_eq!(seen, vec!["first", "second", "third"]);
            // Reply out of order (third, second, first) to prove waiting for replies stays concurrent.
            for id in ids.into_iter().rev() {
                writeln!(out, "{}", json!({"id": id, "ok": true, "result": {}})).unwrap();
            }
            out.flush().unwrap();
            let _ = read_std_frame(&mut reader);
        });

        let order = DispatchOrder::new();
        // Reserve 4 tickets synchronously on the receive thread: 1st, early-dropped 2nd, 3rd, 4th.
        let t1 = order.reserve("w1");
        let t_drop = order.reserve("w1");
        let t2 = order.reserve("w1");
        let t3 = order.reserve("w1");

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let ipc3 = Arc::clone(&ipc);
            let h3 = tokio::spawn(async move {
                let turn = t3.wait_turn().await;
                let pending = ipc3
                    .start_call(
                        &page_caller(1),
                        Dir::Invoke,
                        "prefs:set",
                        &json!([{"key": "theme", "value": "third"}]),
                    )
                    .unwrap();
                drop(turn);
                pending.wait().await.unwrap()
            });

            let ipc2 = Arc::clone(&ipc);
            let h2 = tokio::spawn(async move {
                let turn = t2.wait_turn().await;
                let pending = ipc2
                    .start_call(
                        &page_caller(1),
                        Dir::Invoke,
                        "prefs:set",
                        &json!([{"key": "theme", "value": "second"}]),
                    )
                    .unwrap();
                drop(turn);
                pending.wait().await.unwrap()
            });

            // Drop the middle ticket early (simulating a validation error or non-Core route) before t1 finishes.
            let h_drop = tokio::spawn(async move {
                drop(t_drop);
            });

            let ipc1 = Arc::clone(&ipc);
            let h1 = tokio::spawn(async move {
                // Delay t1 deliberately so t3, t2, and t_drop all start ahead of it.
                tokio::time::sleep(Duration::from_millis(30)).await;
                let turn = t1.wait_turn().await;
                let pending = ipc1
                    .start_call(
                        &page_caller(1),
                        Dir::Invoke,
                        "prefs:set",
                        &json!([{"key": "theme", "value": "first"}]),
                    )
                    .unwrap();
                drop(turn);
                pending.wait().await.unwrap()
            });

            h_drop.await.unwrap();
            assert_eq!(h1.await.unwrap(), None);
            assert_eq!(h2.await.unwrap(), None);
            assert_eq!(h3.await.unwrap(), None);
        });

        // After every ticket completes, the tail map entry is cleaned up (no leak per window).
        assert!(order.state.lock().unwrap().1.is_empty());

        ipc.ended(1);
        server.join().unwrap();
        #[cfg(not(windows))]
        let _ = std::fs::remove_file(&addr);
    }

    #[test]
    fn paired_page_ipc_call_preserves_48_call_conn_id_fifo_order() {
        const COUNT: usize = 48;
        let addr = test_addr("paired-order");
        let mut listener = conn::Listener::bind(&addr).unwrap();
        let ipc = Arc::new(CoreIpc::new());
        ipc.set_policy(json!({}), Path::new("/tmp/paired-order"));
        ipc.starting(1);
        ipc.started(1, addr.clone(), "tok-paired".into());

        let server = thread::spawn(move || {
            let stream = listener.accept().unwrap();
            let mut reader = StdBufReader::new(stream.try_clone().unwrap());
            let mut out = stream;
            let _hello = read_std_frame(&mut reader).unwrap().unwrap();
            writeln!(out, "{}", json!({"event": "ready", "version": 1})).unwrap();
            out.flush().unwrap();
            let start = read_std_frame(&mut reader).unwrap().unwrap();
            writeln!(
                out,
                "{}",
                json!({"id": start["id"], "ok": true, "result": {}})
            )
            .unwrap();
            out.flush().unwrap();

            // Expect all 48 sequential paired-page `prefs:set` calls on `connId = "7"` strictly
            // in arrival order `0..48` even though response waiters run concurrently.
            let mut seen = Vec::with_capacity(COUNT);
            let mut ids = Vec::with_capacity(COUNT);
            for _ in 0..COUNT {
                let req = read_std_frame(&mut reader).unwrap().unwrap();
                assert_eq!(req["params"]["channel"], "prefs:set");
                assert_eq!(req["params"]["caller"]["key"], "c7");
                assert_eq!(req["params"]["caller"]["connId"], "7");
                seen.push(req["params"]["args"][0]["value"].as_u64().unwrap() as usize);
                ids.push(req["id"].clone());
            }
            assert_eq!(seen, (0..COUNT).collect::<Vec<_>>());
            // Reply in reverse order to prove response waiting stays concurrent without reordering dispatch.
            for id in ids.into_iter().rev() {
                writeln!(out, "{}", json!({"id": id, "ok": true, "result": {}})).unwrap();
            }
            out.flush().unwrap();
            let _ = read_std_frame(&mut reader);
        });

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            // Mirror `main.rs` `dispatch`: synchronously register each `ipc.call` on the receive
            // loop in arrival order, awaiting the answers concurrently.
            let mut waiters = Vec::with_capacity(COUNT);
            for seq in 0..COUNT {
                let pending = ipc
                    .start_call(
                        &Caller::Main {
                            key: "c7".into(),
                            window: None,
                            conn_id: Some("7".into()),
                            device_id: Some("phone-1".into()),
                            schedule_reservation_id: None,
                            native_window: None,
                        },
                        Dir::Invoke,
                        "prefs:set",
                        &json!([{"key":"theme","value":seq}]),
                    )
                    .unwrap();
                waiters.push(tokio::spawn(pending.wait()));
            }
            for waiter in waiters.into_iter().rev() {
                assert_eq!(waiter.await.unwrap().unwrap(), None);
            }
        });

        ipc.ended(1);
        server.join().unwrap();
        #[cfg(not(windows))]
        let _ = std::fs::remove_file(&addr);
    }
}
