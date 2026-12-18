//! The hub: one thread that runs the subsystems whose rules main calls synchronously and that call one another in the
//! same tick, as they did in main's one JavaScript thread (the sidecar pool and turn resume, batch H2:
//! `docs/rust-remaining-units.md` §2.4, 9d–9f).
//!
//! **Main waits for every call.** Main's code reads the pool in the same tick it changed it (179 call sites, event
//! listeners that change and read), so main's thread blocks on each call (`Atomics.wait`, `src/main/core/hub.ts`)
//! while a worker thread of main holds the connection. A call is a job that runs to its end here and answers with
//! every item it made before its answer; the core never waits on main inside one (it could not answer: main waits),
//! so a question to main (`Out::ask`) is asked only from an async continuation, which runs after the call answered.
//!
//! **JavaScript's order.** A job (a call, or a wake of a timer or of an answer from elsewhere) is a macrotask: it runs
//! to its end, then every task it made ready runs until none is (the microtasks), then what they told main goes out,
//! and only then does the next job start. Tasks are this thread's own (`spawn`), polled by `drain`; a tokio timer or
//! channel they await wakes them from any thread.
//!
//! **What goes to main.** One ordered list per connection: items an instance pushes (`hub.out {to, items}`, consecutive
//! items of one instance in one frame) and answers (`{id, ok, result|error}`), in the order they were made, and after
//! each job with its microtasks a `{"tick": true}`. Main handles what came before its call's answer inside the call,
//! and what came after it, up to the tick, in a microtask after the call returned: the order JavaScript gave a method's
//! own code and the promise continuations it woke.
//!
//! **Busy.** While one job has held the hub thread for a beat (250 ms) or more, every connection's writer sends
//! `{"busy": {ms, request}}` each beat, outside that ordered list (`busy_line`): main keeps waiting on a core that
//! says so, up to its limit, and names the job (its request, or 0: the core's own) when it gives up. Such a job is
//! written down once it ended (`hub.slow {kind, method, ms, jobMs, request}`, a structured stderr line the shell logs as
//! `core.hub.slow`, `stderr_event.rs`): main's request by its instance's kind and method, the core's own as `core`
//! (`job`, or `tasks` for woken tasks alone). At most `SLOW_LINES` a minute; the rest are counted into the next line's
//! `suppressed`.
//!
//! **Connection.** Main names a private socket (Unix) or pipe (Windows) and a token in the core's environment
//! (`MOMO_HUB`, `MOMO_HUB_TOKEN`); the core listens there from its start (`listen_from_env`). The first line of a
//! connection is `{"token": …}`; a connection without the token is closed. An instance belongs to the connection that
//! opened it and closes with it.
//!
//! Requests (one JSON object per line): `hub.open {id, kind, opts}`, `hub.call {to, method, params}`,
//! `hub.close {id}`, `hub.answer {ask, value?, error?}`, `hub.sync {}` (a barrier).
//!
//! This is the hub's frame: its thread, its connections and `Kind`. The kinds it runs are `momo-core`'s (`set_kinds`),
//! which also keeps the hub's own probe and desktop slot and its listener.

use crate::relock::Relock;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::task::{Context, Wake, Waker};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::server::Fault;

/// A future that lives on the hub thread.
pub type LocalFuture<T> = Pin<Box<dyn Future<Output = T>>>;

/// What a method answers: at once, or once its `async` rule is done.
pub enum Outcome {
    Now(Result<Value, Fault>),
    Later(LocalFuture<Result<Value, Fault>>),
}

impl Outcome {
    pub fn ok<T: Serialize>(value: &T) -> Outcome {
        Outcome::Now(to_value(value))
    }

    pub fn done() -> Outcome {
        Outcome::Now(Ok(Value::Null))
    }

    pub fn fault(code: &'static str, message: impl Into<String>) -> Outcome {
        Outcome::Now(Err(Fault::new(code, message)))
    }
}

pub fn to_value<T: Serialize>(value: &T) -> Result<Value, Fault> {
    serde_json::to_value(value).map_err(Fault::internal)
}

/// The params of a method as `T`; a mismatch is `invalid_params`.
pub fn params<T: serde::de::DeserializeOwned>(params: &RawValue) -> Result<T, Fault> {
    serde_json::from_str(params.get()).map_err(Fault::invalid_params)
}

/// One kind of instance: how it is opened, how its methods run and how it ends.
pub struct Kind {
    pub name: &'static str,
    /// Makes the instance `id` from main's `opts`; it keeps `out` to tell main things.
    pub open: fn(id: u64, opts: &RawValue, out: Out) -> Result<(), Fault>,
    /// Runs `method` of instance `id`.
    pub call: fn(id: u64, method: &str, params: &RawValue) -> Outcome,
    /// Forgets instance `id` (its tasks see it gone and end).
    pub close: fn(id: u64),
}

/// The kinds `momo-core` runs (its `hub::kinds`): the hub's own and those of the subsystems above this crate.
static KINDS: OnceLock<fn() -> &'static [Kind]> = OnceLock::new();

/// Installs the kinds the hub opens (once; a later call keeps the first). Unset, the hub opens none.
pub fn set_kinds(kinds: fn() -> &'static [Kind]) {
    let _ = KINDS.set(kinds);
}

fn kinds() -> &'static [Kind] {
    KINDS.get().map_or(&[], |kinds| kinds())
}

/// The number of the last desktop push this process made, 0 before the first (`pages::send` makes them): an answer
/// says which pushes were made before it.
static PUSHED: AtomicU64 = AtomicU64::new(0);

/// The number of the last desktop push this process made, 0 before the first.
pub fn pushed() -> u64 {
    PUSHED.load(Ordering::SeqCst)
}

/// Numbers the next desktop push.
pub fn next_push() -> u64 {
    PUSHED.fetch_add(1, Ordering::SeqCst) + 1
}

// ---- the executor -------------------------------------------------------------------------------------------------

type Job = Box<dyn FnOnce() + Send>;

/// Woken tasks, by id: a waker may run on any thread.
struct Ready {
    ids: Mutex<VecDeque<u64>>,
    notify: Notify,
}

static READY: LazyLock<Arc<Ready>> = LazyLock::new(|| {
    Arc::new(Ready {
        ids: Mutex::default(),
        notify: Notify::new(),
    })
});

struct TaskWaker {
    id: u64,
}

impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let ready = &*READY;
        ready.ids.relock().push_back(self.id);
        ready.notify.notify_one();
    }
}

#[derive(Default)]
struct Tasks {
    next: u64,
    /// A task's future; `None` while it is being polled.
    live: HashMap<u64, Option<LocalFuture<()>>>,
}

thread_local! {
    static TASKS: RefCell<Tasks> = RefCell::default();
}

/// How often a connection tells main that the hub thread is still in one job, and how long a job runs before it does
/// (`busy_line`): main waits past its silence deadline for a core that says so, up to its own limit
/// (`src/main/core/hub.ts` `HUB_WAIT_LIMIT_MS`), so a job held by a blocking write or a slow page-in costs a wait,
/// not the core; a hub thread held past that limit is still a lost core.
const BEAT: Duration = Duration::from_millis(250);

static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
/// When the hub thread's current job began, in ms since `EPOCH` plus one (0: it runs none).
static BUSY_SINCE: AtomicU64 = AtomicU64::new(0);
/// Main's request the current job runs (0: a job of the core's own: a timer, a task, a connection's bookkeeping).
static BUSY_REQUEST: AtomicU64 = AtomicU64::new(0);

fn since_epoch_ms() -> u64 {
    u64::try_from(EPOCH.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The heartbeat a connection's writer sends while the hub thread has been in one job for a beat or more; read off
/// the hub thread, so a job that blocks it is told while it blocks.
fn busy_line() -> Option<String> {
    let since = BUSY_SINCE.load(Ordering::Relaxed).checked_sub(1)?;
    let ms = since_epoch_ms().saturating_sub(since);
    let request = BUSY_REQUEST.load(Ordering::Relaxed);
    (Duration::from_millis(ms) >= BEAT)
        .then(|| format!(r#"{{"busy":{{"ms":{ms},"request":{request}}}}}"#))
}

static JOBS: LazyLock<mpsc::UnboundedSender<Job>> = LazyLock::new(|| {
    let (jobs, queue) = mpsc::unbounded_channel::<Job>();
    let started = std::thread::Builder::new()
        .name("momo-hub".into())
        .spawn(move || run(queue));
    if let Err(error) = started {
        eprintln!("momo-core: the hub thread did not start: {error}");
    }
    jobs
});

fn run(mut queue: mpsc::UnboundedReceiver<Job>) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("momo-core: the hub cannot start its runtime: {error}");
            return;
        }
    };
    runtime.block_on(async move {
        let ready = Arc::clone(&READY);
        loop {
            let job = tokio::select! {
                biased;
                job = queue.recv() => match job {
                    Some(job) => Some(job),
                    None => break,
                },
                () = ready.notify.notified() => None,
            };
            let began = Instant::now();
            BUSY_SINCE.store(since_epoch_ms() + 1, Ordering::Relaxed);
            let posted = job.is_some();
            if let Some(job) = job {
                job();
            }
            let job_ms = millis(began.elapsed());
            drain();
            flush();
            let ms = millis(began.elapsed());
            let request = BUSY_REQUEST.load(Ordering::Relaxed);
            if let Some(fields) = slow_line(posted, ms, job_ms, since_epoch_ms(), request) {
                crate::stderr_event::write("hub.slow", fields);
            }
            BUSY_REQUEST.store(0, Ordering::Relaxed);
            BUSY_SINCE.store(0, Ordering::Relaxed);
        }
    });
}

fn millis(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

/// The slow-job line of the job that just ended (`ms` with its microtasks and what went out, `job_ms` its own part,
/// main's `request` or 0), or None for a job under a beat or past this window's lines. Takes the job's label, so the
/// next job starts without one.
fn slow_line(posted: bool, ms: u64, job_ms: u64, now_ms: u64, request: u64) -> Option<Value> {
    let label = LABEL
        .with(RefCell::take)
        .unwrap_or_else(|| Label::own(posted));
    if ms < millis(BEAT) {
        return None;
    }
    SLOW.with(|slow| slow.borrow_mut().note(now_ms, &label, ms, job_ms, request))
}

/// What the hub thread's current job runs, for its slow-job line: main's request by its instance's kind and method, or
/// the core's own (`core`).
#[derive(Clone, Debug, PartialEq)]
struct Label {
    kind: &'static str,
    method: String,
}

impl Label {
    fn new(kind: &'static str, method: impl Into<String>) -> Label {
        Label {
            kind,
            method: method.into(),
        }
    }

    /// A job of the core's own: one posted to the hub (a connection's bookkeeping, a rule's), or a wake of its tasks.
    fn own(posted: bool) -> Label {
        Label::new("core", if posted { "job" } else { "tasks" })
    }
}

thread_local! {
    /// The current job's label, set by `handle`; none for a job of the core's own.
    static LABEL: RefCell<Option<Label>> = const { RefCell::new(None) };
    static SLOW: RefCell<SlowLog> = const {
        RefCell::new(SlowLog {
            window: None,
            written: 0,
            suppressed: 0,
        })
    };
}

/// How many slow-job lines a window may write; past it they are counted into the next line's `suppressed`.
const SLOW_LINES: u32 = 20;
const SLOW_WINDOW_MS: u64 = 60_000;

/// The slow-job lines' limit: `SLOW_LINES` per `SLOW_WINDOW_MS`, so a hub that stalls on every job cannot flood the log.
#[derive(Debug, Default)]
struct SlowLog {
    window: Option<u64>,
    written: u32,
    suppressed: u64,
}

impl SlowLog {
    /// The fields of the line for a job `label` that held the hub thread `ms` (its own part `job_ms`) and ended at
    /// `now_ms`, or None while this window's lines are spent.
    fn note(
        &mut self,
        now_ms: u64,
        label: &Label,
        ms: u64,
        job_ms: u64,
        request: u64,
    ) -> Option<Value> {
        if self
            .window
            .is_none_or(|start| now_ms.saturating_sub(start) >= SLOW_WINDOW_MS)
        {
            self.window = Some(now_ms);
            self.written = 0;
        }
        if self.written >= SLOW_LINES {
            self.suppressed += 1;
            return None;
        }
        self.written += 1;
        let mut fields = serde_json::json!({
            "kind": label.kind,
            "method": label.method,
            "ms": ms,
            "jobMs": job_ms,
            "request": request,
        });
        let suppressed = std::mem::take(&mut self.suppressed);
        if suppressed > 0 {
            fields["suppressed"] = suppressed.into();
        }
        Some(fields)
    }
}

/// Polls every ready task until none is: the microtasks of the job that just ran.
fn drain() {
    loop {
        let next = READY.ids.relock().pop_front();
        let Some(id) = next else { return };
        // Taken out while it is polled: polling may spawn or wake other tasks.
        let future =
            TASKS.with(|tasks| tasks.borrow_mut().live.get_mut(&id).and_then(Option::take));
        let Some(mut future) = future else { continue };
        let waker = Waker::from(Arc::new(TaskWaker { id }));
        let mut context = Context::from_waker(&waker);
        let done = future.as_mut().poll(&mut context).is_ready();
        TASKS.with(|tasks| {
            let mut tasks = tasks.borrow_mut();
            if done {
                tasks.live.remove(&id);
            } else if let Some(slot) = tasks.live.get_mut(&id) {
                *slot = Some(future);
            }
        });
    }
}

/// Runs `job` on the hub thread after every job posted before it.
pub fn post(job: impl FnOnce() + Send + 'static) {
    let _ = JOBS.send(Box::new(job));
}

/// Starts the hub executor thread before the core announces `ready`, so the first `hub.open` never waits on lazy init.
pub fn warm() {
    let _ = LazyLock::force(&JOBS);
}

/// Starts a task on the hub thread (call only from it); it first runs in this job's microtasks.
pub fn spawn(task: impl Future<Output = ()> + 'static) {
    let id = TASKS.with(|tasks| {
        let mut tasks = tasks.borrow_mut();
        tasks.next += 1;
        let id = tasks.next;
        tasks.live.insert(id, Some(Box::pin(task)));
        id
    });
    Arc::new(TaskWaker { id }).wake();
}

/// Runs the tasks this thread spawned until none moves: a test that is its own hub thread (its instances' tasks live
/// in its thread's set, which the hub thread's executor never sees) drives what its calls woke. Every task is polled,
/// woken or not, as a future may be; a pass that finished, spawned or woke one runs another.
#[cfg(any(test, feature = "test-support"))]
pub fn run_here() {
    struct Moved(std::sync::atomic::AtomicBool);
    impl Wake for Moved {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let moved = Arc::new(Moved(std::sync::atomic::AtomicBool::new(true)));
    let waker = Waker::from(Arc::clone(&moved));
    while moved.0.swap(false, Ordering::SeqCst) {
        let (ids, spawned) = TASKS.with(|tasks| {
            let tasks = tasks.borrow();
            (tasks.live.keys().copied().collect::<Vec<_>>(), tasks.next)
        });
        for id in ids {
            let future =
                TASKS.with(|tasks| tasks.borrow_mut().live.get_mut(&id).and_then(Option::take));
            let Some(mut future) = future else { continue };
            let done = future
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_ready();
            TASKS.with(|tasks| {
                let mut tasks = tasks.borrow_mut();
                if done {
                    tasks.live.remove(&id);
                    moved.0.store(true, Ordering::SeqCst);
                } else if let Some(slot) = tasks.live.get_mut(&id) {
                    *slot = Some(future);
                }
            });
        }
        if TASKS.with(|tasks| tasks.borrow().next) != spawned {
            moved.0.store(true, Ordering::SeqCst);
        }
    }
}

// ---- connections, instances and what goes to main -----------------------------------------------------------------

type ConnId = u64;

enum Line {
    Items {
        to: u64,
        items: Vec<Value>,
    },
    Answer {
        id: u64,
        result: Result<Value, Fault>,
    },
}

struct Conn {
    lines: mpsc::UnboundedSender<String>,
    /// What this connection is owed, in the order it was made.
    pending: Vec<Line>,
}

/// Callbacks of an in-process owner. Invoked on the hub thread after releasing the hub borrow,
/// so answering can consult the same instance without making a round trip through a socket.
#[derive(Clone, Copy)]
pub struct Local {
    pub ask: fn(u64, &str, Value) -> LocalFuture<Result<Value, Fault>>,
    pub push: fn(u64, Value),
}

struct Instance {
    local: Option<Local>,
    kind: &'static Kind,
    conn: ConnId,
}

#[derive(Default)]
struct Hub {
    conns: HashMap<ConnId, Conn>,
    next_conn: ConnId,
    instances: HashMap<u64, Instance>,
    /// Asks waiting for main, with the instance that asked: its close fails them.
    asks: HashMap<u64, (u64, oneshot::Sender<Result<Value, Fault>>)>,
    next_ask: u64,
}

thread_local! {
    static HUB: RefCell<Hub> = RefCell::default();
}

fn with_hub<T>(work: impl FnOnce(&mut Hub) -> T) -> T {
    HUB.with(|hub| work(&mut hub.borrow_mut()))
}

#[derive(Serialize)]
struct ItemsFrame<'a> {
    event: &'static str,
    data: ItemsData<'a>,
}

#[derive(Serialize)]
struct ItemsData<'a> {
    to: u64,
    items: &'a [Value],
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    code: &'a str,
    message: &'a str,
}

/// Writes what every connection is owed.
fn flush() {
    with_hub(|hub| {
        for conn in hub.conns.values_mut() {
            let wrote = !conn.pending.is_empty();
            for line in conn.pending.drain(..) {
                let text = match line {
                    Line::Items { to, items } => serde_json::to_string(&ItemsFrame {
                        event: "hub.out",
                        data: ItemsData { to, items: &items },
                    }),
                    Line::Answer {
                        id,
                        result: Ok(value),
                    } => serde_json::to_string(
                        &serde_json::json!({"id": id, "ok": true, "result": value, "pushed": pushed()}),
                    ),
                    Line::Answer {
                        id,
                        result: Err(fault),
                    } => serde_json::to_string(&serde_json::json!({
                        "id": id,
                        "ok": false,
                        "pushed": pushed(),
                        "error": ErrorBody { code: &fault.code, message: &fault.message },
                    })),
                };
                match text {
                    Ok(text) => {
                        let _ = conn.lines.send(text);
                    }
                    Err(error) => eprintln!("momo-core: a hub line did not serialize: {error}"),
                }
            }
            // The end of a job and its microtasks: what main's caller reads after its answer up to here ran in
            // microtasks of the call, and main hands it over as such.
            if wrote {
                let _ = conn.lines.send(r#"{"tick":true}"#.to_owned());
            }
        }
    });
}

fn answer(conn: ConnId, id: u64, result: Result<Value, Fault>) {
    with_hub(|hub| {
        if let Some(conn) = hub.conns.get_mut(&conn) {
            conn.pending.push(Line::Answer { id, result });
        }
    });
}

/// An instance's way to tell main things. Cheap to copy; items of an instance that closed are dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Out {
    id: u64,
}

impl Out {
    /// The way to tell main things of instance `id`, as `hub.open` makes it (`momo-core`'s kinds' tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn of(id: u64) -> Out {
        Out { id }
    }

    pub fn id(self) -> u64 {
        self.id
    }

    /// Whether the instance is still open.
    pub fn open(self) -> bool {
        with_hub(|hub| hub.instances.contains_key(&self.id))
    }

    fn local(self) -> Option<Local> {
        with_hub(|hub| {
            hub.instances
                .get(&self.id)
                .and_then(|instance| instance.local)
        })
    }

    /// Queues `item` (an object with a `k`) after everything this connection is owed so far.
    pub fn push<T: Serialize>(self, item: &T) {
        let value = match serde_json::to_value(item) {
            Ok(value) => value,
            Err(error) => {
                eprintln!("momo-core: a hub item did not serialize: {error}");
                return;
            }
        };
        if let Some(owner) = self.local() {
            return (owner.push)(self.id, value);
        }
        with_hub(|hub| {
            let Some(conn) = hub.instances.get(&self.id).map(|instance| instance.conn) else {
                return;
            };
            let Some(conn) = hub.conns.get_mut(&conn) else {
                return;
            };
            match conn.pending.last_mut() {
                Some(Line::Items { to, items }) if *to == self.id => items.push(value),
                _ => conn.pending.push(Line::Items {
                    to: self.id,
                    items: vec![value],
                }),
            }
        });
    }

    /// Asks main `q` and waits for what main's handler returns at once (an item `{k: "ask", ask, q, sync: true,
    /// …payload}`): main answers it before it does anything else, also while it waits for the call this is part of.
    /// A method that awaits this suspends there, and what main does meanwhile (a sidecar that emits as it is started,
    /// a hook) reaches the hub as nested calls, as a listener ran inside the TypeScript method. Resolves with main's
    /// answer, or fails `closed` once the instance closes first.
    pub fn ask<T: Serialize>(self, q: &str, payload: &T) -> LocalFuture<Result<Value, Fault>> {
        self.ask_with(q, payload, true)
    }

    /// Asks main `q` for something it answers later (a promise of main's: an RPC command, a probe). Never awaited
    /// inside a synchronous call: main cannot answer while it waits for that call.
    pub fn ask_later<T: Serialize>(
        self,
        q: &str,
        payload: &T,
    ) -> LocalFuture<Result<Value, Fault>> {
        self.ask_with(q, payload, false)
    }

    fn ask_with<T: Serialize>(
        self,
        q: &str,
        payload: &T,
        sync: bool,
    ) -> LocalFuture<Result<Value, Fault>> {
        let (answer, answered) = oneshot::channel();
        let mut item = match serde_json::to_value(payload) {
            Ok(Value::Object(map)) => map,
            Ok(Value::Null) => serde_json::Map::new(),
            Ok(_) | Err(_) => {
                return Box::pin(async {
                    Err(Fault::new("internal", "an ask's payload is no object"))
                });
            }
        };
        if let Some(owner) = self.local() {
            return (owner.ask)(self.id, q, Value::Object(item));
        }
        let ask = with_hub(|hub| {
            hub.next_ask += 1;
            hub.asks.insert(hub.next_ask, (self.id, answer));
            hub.next_ask
        });
        item.insert("k".into(), Value::from("ask"));
        item.insert("ask".into(), Value::from(ask));
        item.insert("q".into(), Value::from(q));
        item.insert("sync".into(), Value::from(sync));
        self.push(&Value::Object(item));
        Box::pin(async move {
            answered.await.unwrap_or_else(|_| {
                Err(Fault::new(
                    "closed",
                    "The instance closed before main answered",
                ))
            })
        })
    }
}

fn kind_of(name: &str) -> Option<&'static Kind> {
    kinds().iter().find(|kind| kind.name == name)
}

/// Closes instance `id`: its asks fail, its kind forgets it.
fn close_instance(id: u64) {
    let instance = with_hub(|hub| {
        // Dropping an ask's sender fails it: nobody will answer for an instance that is gone.
        hub.asks.retain(|_, (asker, _)| *asker != id);
        hub.instances.remove(&id)
    });
    if let Some(instance) = instance {
        (instance.kind.close)(id);
    }
}

// ---- requests -----------------------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct Request<'a> {
    id: u64,
    method: String,
    #[serde(borrow)]
    params: &'a RawValue,
}

#[derive(Deserialize)]
struct OpenParams {
    id: u64,
    kind: String,
    opts: Box<RawValue>,
}

#[derive(Deserialize)]
struct CallParams {
    to: u64,
    method: String,
    params: Box<RawValue>,
}

#[derive(Deserialize)]
struct CloseParams {
    id: u64,
}

#[derive(Deserialize)]
struct AnswerParams {
    ask: u64,
    #[serde(default)]
    value: Value,
    #[serde(default)]
    error: Option<AnswerError>,
}

#[derive(Deserialize)]
struct AnswerError {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: String,
}

enum Command {
    Open(OpenParams),
    Call(CallParams),
    Close(CloseParams),
    Answer(AnswerParams),
    Sync,
}

/// Decode both envelopes before posting a job. In particular an answer can contain
/// a complete image. Invalid params still answer the request with its id.
fn prepare(bytes: &[u8]) -> serde_json::Result<(u64, Result<Command, Fault>)> {
    let request: Request = serde_json::from_slice(bytes)?;
    let command = match request.method.as_str() {
        "hub.open" => params(request.params).map(Command::Open),
        "hub.call" => params(request.params).map(Command::Call),
        "hub.close" => params(request.params).map(Command::Close),
        "hub.answer" => params(request.params).map(Command::Answer),
        "hub.sync" => Ok(Command::Sync),
        other => Err(Fault::new(
            "no_method",
            format!("The hub has no method {other}"),
        )),
    };
    Ok((request.id, command))
}

/// Runs one request on the hub thread. Its answer is queued now (`Now`) or by its continuation (`Later`).
fn handle(conn: ConnId, id: u64, command: Result<Command, Fault>) {
    BUSY_REQUEST.store(id, Ordering::Relaxed);
    let label = |kind: &'static str, method: String| {
        LABEL.with(|slot| *slot.borrow_mut() = Some(Label::new(kind, method)));
    };
    let kind_of_instance =
        |id: u64| with_hub(|hub| hub.instances.get(&id).map(|instance| instance.kind));
    let outcome = match command {
        Err(fault) => {
            label("hub", "invalid".into());
            Outcome::Now(Err(fault))
        }
        Ok(Command::Open(params)) => {
            label(
                kind_of(&params.kind).map_or("hub", |kind| kind.name),
                "open".into(),
            );
            Outcome::Now(open(conn, params))
        }
        Ok(Command::Call(call)) => {
            let kind = kind_of_instance(call.to);
            let outcome = match kind {
                Some(kind) => (kind.call)(call.to, &call.method, &call.params),
                None => Outcome::fault("no_instance", format!("No instance {}", call.to)),
            };
            label(kind.map_or("hub", |kind| kind.name), call.method);
            outcome
        }
        Ok(Command::Close(close)) => {
            label(
                kind_of_instance(close.id).map_or("hub", |kind| kind.name),
                "close".into(),
            );
            close_instance(close.id);
            Outcome::done()
        }
        Ok(Command::Answer(params)) => {
            label("hub", "answer".into());
            let waiting = with_hub(|hub| hub.asks.remove(&params.ask));
            // An answer to an ask nobody waits for any more (its instance closed) is dropped.
            if let Some((_, waiting)) = waiting {
                let result = match params.error {
                    Some(error) => Err(Fault::new(
                        error.code.unwrap_or_else(|| "main_error".into()),
                        error.message,
                    )),
                    None => Ok(params.value),
                };
                let _ = waiting.send(result);
            }
            Outcome::done()
        }
        // A barrier: answered once every job before it ran, so main has handled all they told it when it returns.
        Ok(Command::Sync) => {
            label("hub", "sync".into());
            Outcome::done()
        }
    };
    match outcome {
        Outcome::Now(result) => answer(conn, id, result),
        Outcome::Later(future) => spawn(async move {
            let result = future.await;
            answer(conn, id, result);
        }),
    }
}

fn open(conn: ConnId, params: OpenParams) -> Result<Value, Fault> {
    let kind = kind_of(&params.kind)
        .ok_or_else(|| Fault::new("unknown_kind", format!("The hub runs no {}", params.kind)))?;
    open_instance(kind, params.id, &params.opts, conn, None)?;
    Ok(Value::Null)
}

/// A process-lifetime instance for a core that owns its desktop services. Socket ids start at 1.
pub fn open_local(kind: &'static Kind, id: u64, opts: &Value, owner: Local) -> Result<(), Fault> {
    let raw = serde_json::value::to_raw_value(opts).map_err(Fault::internal)?;
    open_instance(kind, id, &raw, 0, Some(owner))
}

fn open_instance(
    kind: &'static Kind,
    id: u64,
    opts: &RawValue,
    conn: ConnId,
    local: Option<Local>,
) -> Result<(), Fault> {
    if with_hub(|hub| hub.instances.contains_key(&id)) {
        return Err(Fault::new(
            "instance_open",
            format!("Instance {id} is already open"),
        ));
    }
    with_hub(|hub| hub.instances.insert(id, Instance { kind, conn, local }));
    if let Err(fault) = (kind.open)(id, opts, Out { id }) {
        with_hub(|hub| hub.instances.remove(&id));
        return Err(fault);
    }
    Ok(())
}

/// Serves one connection of main's: its requests run on the hub thread in the order their lines came, its answers
/// and items go out in the order they were made. Returns when the connection ends; its instances close then.
/// With `token`, the first line must be `{"token": token}`, or the connection is closed unserved.
pub async fn serve_conn<R, W>(reader: R, mut writer: W, token: Option<String>)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let mut reader = BufReader::new(reader);
    if let Some(token) = token {
        let mut line = String::new();
        #[derive(Deserialize)]
        struct Hello {
            token: String,
        }
        let read = reader.read_line(&mut line).await;
        let hello = serde_json::from_str::<Hello>(line.trim_end());
        let proved = matches!(read, Ok(n) if n > 0)
            && hello.is_ok_and(|hello| crate::control::token_matches(Some(hello.token), &token));
        if !proved {
            eprintln!("momo-core: the hub closed a connection without its token");
            return;
        }
    }
    let (lines, mut outgoing) = mpsc::unbounded_channel::<String>();
    let (registered, conn) = oneshot::channel();
    post(move || {
        let conn = with_hub(|hub| {
            hub.next_conn += 1;
            let conn = hub.next_conn;
            hub.conns.insert(
                conn,
                Conn {
                    lines,
                    pending: Vec::new(),
                },
            );
            conn
        });
        let _ = registered.send(conn);
    });
    let Ok(conn) = conn.await else { return };
    let writing = tokio::spawn(async move {
        let mut beat = tokio::time::interval(BEAT);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let mut line = tokio::select! {
                line = outgoing.recv() => match line {
                    Some(line) => line,
                    None => break,
                },
                _ = beat.tick() => match busy_line() {
                    Some(line) => line,
                    None => continue,
                },
            };
            line.push('\n');
            if writer.write_all(line.as_bytes()).await.is_err() {
                return;
            }
        }
        let _ = writer.flush().await;
    });
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        match crate::wire::decode_line(&mut line, prepare).await {
            Ok(Ok((id, command))) => post(move || handle(conn, id, command)),
            Ok(Err(error)) => eprintln!("momo-core: the hub skipped a line: {error}"),
            Err(error) => {
                eprintln!("momo-core: hub decode task failed, closing connection {conn}: {error}");
                break;
            }
        }
    }
    post(move || {
        let ids: Vec<u64> = with_hub(|hub| {
            hub.instances
                .iter()
                .filter(|(_, instance)| instance.conn == conn)
                .map(|(id, _)| *id)
                .collect()
        });
        for id in ids {
            close_instance(id);
        }
        // Dropping the sender ends the writer once it wrote what was owed.
        with_hub(|hub| hub.conns.remove(&conn));
    });
    let _ = writing.await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn probe_open(_: u64, _: &RawValue, _: Out) -> Result<(), Fault> {
        Ok(())
    }

    fn probe_call(_: u64, _: &str, _: &RawValue) -> Outcome {
        Outcome::done()
    }

    fn probe_close(_: u64) {}

    static PROBE: Kind = Kind {
        name: "probe-kind",
        open: probe_open,
        call: probe_call,
        close: probe_close,
    };

    fn taken_label() -> Option<Label> {
        LABEL.with(RefCell::take)
    }

    #[test]
    fn each_request_names_its_job_by_its_instance_s_kind_and_method() {
        // The test thread is its own hub thread: its instances and labels are its own.
        let opts = serde_json::value::to_raw_value(&Value::Null).unwrap();
        open_instance(&PROBE, 900_001, &opts, 0, None).unwrap();
        let call = |to: u64, method: &str| {
            let raw =
                serde_json::value::to_raw_value(&json!({"to": to, "method": method, "params": {}}))
                    .unwrap();
            params::<CallParams>(&raw).map(Command::Call)
        };
        handle(0, 5, call(900_001, "acquire"));
        assert_eq!(taken_label(), Some(Label::new("probe-kind", "acquire")));
        handle(0, 6, call(900_002, "acquire"));
        assert_eq!(taken_label(), Some(Label::new("hub", "acquire")));
        handle(0, 7, Ok(Command::Sync));
        assert_eq!(taken_label(), Some(Label::new("hub", "sync")));
        handle(0, 8, Err(Fault::new("no_method", "x")));
        assert_eq!(taken_label(), Some(Label::new("hub", "invalid")));
        handle(0, 9, Ok(Command::Close(CloseParams { id: 900_001 })));
        assert_eq!(taken_label(), Some(Label::new("probe-kind", "close")));
        assert!(with_hub(|hub| !hub.instances.contains_key(&900_001)));
    }

    #[test]
    fn a_job_past_a_beat_is_written_with_its_label_and_a_quick_one_is_not() {
        LABEL.with(|label| *label.borrow_mut() = Some(Label::new("pool", "acquire")));
        assert_eq!(slow_line(true, 249, 249, 1_000, 4), None);
        // The quick job's label went with it: the next is the core's own.
        assert_eq!(
            slow_line(false, 900, 0, 1_000, 0),
            Some(json!({"kind": "core", "method": "tasks", "ms": 900, "jobMs": 0, "request": 0}))
        );
        assert_eq!(slow_line(true, 300, 10, 1_000, 0).unwrap()["method"], "job");
        LABEL.with(|label| *label.borrow_mut() = Some(Label::new("pool", "acquire")));
        assert_eq!(
            slow_line(true, 250, 240, 1_000, 12),
            Some(
                json!({"kind": "pool", "method": "acquire", "ms": 250, "jobMs": 240, "request": 12})
            )
        );
    }

    #[test]
    fn slow_job_lines_are_limited_per_window_and_count_what_they_skip() {
        let mut slow = SlowLog::default();
        let label = Label::new("pool", "acquire");
        for at in 0..u64::from(SLOW_LINES) {
            let line = slow.note(1_000 + at, &label, 300, 280, 9).unwrap();
            assert_eq!(
                (line["ms"].clone(), line.get("suppressed")),
                (json!(300), None)
            );
        }
        assert_eq!(slow.note(2_000, &label, 400, 1, 9), None);
        assert_eq!(
            slow.note(1_000 + SLOW_WINDOW_MS - 1, &label, 400, 1, 9),
            None
        );
        assert_eq!(
            slow.note(1_000 + SLOW_WINDOW_MS, &label, 500, 2, 10),
            Some(
                json!({"kind": "pool", "method": "acquire", "ms": 500, "jobMs": 2, "request": 10, "suppressed": 2})
            )
        );
        assert_eq!(
            slow.note(1_001 + SLOW_WINDOW_MS, &label, 260, 2, 11)
                .unwrap()
                .get("suppressed"),
            None
        );
    }

    #[tokio::test]
    async fn preparing_oversized_answers_keeps_the_request_id_and_parameter_errors() {
        let image = "x".repeat(crate::wire::LARGE_JSON);
        for ask in ["7", "null"] {
            let mut frame = format!(
                r#"{{"params":{{"ask":{ask},"value":"{image}"}},"id":3,"method":"hub.answer"}}"#,
            )
            .into_bytes();
            let (id, command) = crate::wire::decode_line(&mut frame, prepare)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(id, 3);
            match command {
                Ok(Command::Answer(answer)) if ask == "7" => {
                    assert_eq!(answer.ask, 7);
                    assert_eq!(answer.value, image);
                }
                Err(fault) if ask == "null" => assert_eq!(fault.code, "invalid_params"),
                _ => panic!("unexpected answer for {ask}"),
            }
        }
    }
}
