//! One nonrecursive directory watch per Logs feed. Its worker owns the file cursors, ring and batch sequence. And the
//! core's writer of `gui-runtime.jsonl` lines (`logs.runtime`, `runtime.rs`).
//!
//! The watch only notes which logs changed (`Noted`: each name once, however many events named it, and at most one
//! wake queued for the worker), and the worker reads each noted log once per `BATCH`, so a log written line by line
//! costs one open per batch, not one per event. The live lines go only to the windows whose Logs panel follows them
//! (`log:snapshot` with `{follow}`, `followers`). While none does, the worker reads nothing: a snapshot catches up on
//! what was noted meanwhile before it answers.

mod checkpoint;
pub mod runtime;
mod tail;
mod turn_stop;
pub use turn_stop::StopLog;

use momo_base::relock::Relock;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::ipc::{Caller, Handled, IpcContext};
use crate::server::{Answer, Call, Events, Fault, Registry, Reply};
use checkpoint::{Changes, Checkpoint};
use tail::{Batch, Tail};

const POLL: Duration = Duration::from_secs(15);
/// How long the changes of a burst gather before each noted log is read once and its lines go out as one batch.
const BATCH: Duration = Duration::from_millis(100);

type Respond = oneshot::Sender<Result<Reply, Fault>>;
type RespondValue = oneshot::Sender<Result<Value, Fault>>;

enum Input {
    /// The watch noted something (`Noted`); never more than one is queued.
    Changed,
    Ready(Respond),
    Snapshot(Respond),
    SnapshotValue(RespondValue),
    Close(Option<Respond>),
}

/// What the watch saw since the worker last took it. Its size is bounded by the folder's logs, not by the events.
#[derive(Default)]
struct Noted {
    names: HashSet<String>,
    /// The backend dropped events: list the folder again.
    rescan: bool,
    /// The backend failed: watch again.
    failed: bool,
    /// A `Changed` is queued or was not taken yet: the next note wakes nobody.
    queued: bool,
}

impl Noted {
    /// Notes `event`; true when the worker must be woken for it.
    fn note(&mut self, event: &notify::Result<Event>) -> bool {
        let changed = match event {
            // Linux also names reads. Reading a log must not wake its own tail.
            Ok(event) if matches!(event.kind, EventKind::Access(_)) && !event.need_rescan() => {
                false
            }
            Ok(event) if !event.need_rescan() && !event.paths.is_empty() => {
                let mut added = false;
                for path in &event.paths {
                    // The name only: the worker reads it in the watched directory, never at a backend's path.
                    if tail::log_name(path)
                        && let Some(name) = path.file_name().and_then(|name| name.to_str())
                    {
                        added |= self.names.insert(name.to_owned());
                    }
                }
                added
            }
            Ok(_) => {
                self.rescan = true;
                true
            }
            Err(_) => {
                self.rescan = true;
                self.failed = true;
                true
            }
        };
        changed && !std::mem::replace(&mut self.queued, true)
    }
}

type Shared = Arc<Mutex<Noted>>;

/// The windows whose Logs panel follows the live lines: this computer's by webContents id, a paired device's by its
/// window id (below zero), which outlives the page's connection.
fn following() -> MutexGuard<'static, HashSet<i64>> {
    static FOLLOWING: LazyLock<Mutex<HashSet<i64>>> = LazyLock::new(Default::default);
    FOLLOWING.relock()
}

/// The window a caller's live lines go to: a paired page's device window, or this computer's own window. A delegated
/// caller (`momo_app`) has none.
fn follower_of(caller: &Caller) -> Option<i64> {
    if caller.conn_id.as_ref().is_some_and(|id| !id.is_empty()) {
        return caller.window.filter(|win| *win < 0);
    }
    caller.desktop_window()
}

/// The windows the live lines go to, after forgetting each that `gone` says is no longer there. Empty: nobody shows
/// them, and nothing is sent.
pub fn followers(gone: impl Fn(i64) -> bool) -> Vec<i64> {
    let mut following = following();
    following.retain(|win| !gone(*win));
    let mut windows: Vec<i64> = following.iter().copied().collect();
    windows.sort_unstable();
    windows
}

/// Window `win` closed: its lines stop.
pub fn window_closed(win: i64) {
    following().remove(&win);
}

struct Feed {
    owner: Events,
    input: mpsc::Sender<Input>,
}

fn feeds() -> MutexGuard<'static, HashMap<u64, Feed>> {
    static FEEDS: LazyLock<Mutex<HashMap<u64, Feed>>> = LazyLock::new(Default::default);
    FEEDS.relock()
}

fn active_watcher() -> MutexGuard<'static, Option<u64>> {
    static ACTIVE: LazyLock<Mutex<Option<u64>>> = LazyLock::new(Default::default);
    ACTIVE.relock()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Open {
    watcher: u64,
    root: PathBuf,
    next_sequence: u64,
    checkpoint: Option<Checkpoint>,
}

#[derive(Deserialize)]
struct Id {
    watcher: u64,
}

#[derive(Serialize)]
struct Lines<'a> {
    watcher: u64,
    batch: Batch<'a>,
    changes: &'a Changes,
    retained: usize,
}

// Enqueue before the next request is read. The worker answers after the initial listing, snapshot or final flush.
fn ask(send: impl FnOnce(Respond) -> Result<(), Fault>) -> Answer {
    let (tx, rx) = oneshot::channel();
    let sent = send(tx);
    Box::pin(async move {
        sent?;
        rx.await.map_err(|_| closed())?
    })
}

fn closed() -> Fault {
    Fault::new("logs_closed", "The log watcher is closed")
}

pub fn register(registry: &mut Registry) {
    turn_stop::register(registry);
    registry.add("logs.start", |call| ask(|reply| start(call, reply)));
    registry.add("logs.snapshot", |call| {
        ask(|reply| {
            let id: Id = call.params()?;
            feeds()
                .get(&id.watcher)
                .filter(|feed| !feed.owner.reaches_another(&call.events))
                .ok_or_else(closed)?
                .input
                .send(Input::Snapshot(reply))
                .map_err(|_| closed())
        })
    });
    registry.add("logs.close", |call| {
        ask(|reply| {
            let id: Id = call.params()?;
            let mut feeds = feeds();
            if feeds
                .get(&id.watcher)
                .is_some_and(|feed| !feed.owner.reaches_another(&call.events))
                && let Some(feed) = feeds.remove(&id.watcher)
            {
                let mut active = active_watcher();
                if *active == Some(id.watcher) {
                    *active = feeds.keys().max().copied();
                }
                feed.input
                    .send(Input::Close(Some(reply)))
                    .map_err(|_| closed())?;
            } else {
                let _ = reply.send(Reply::json(&()));
            }
            Ok(())
        })
    });
}

pub fn close_all(events: &Events) {
    // The counts of the runtime log's folded lines are not lost when the connection that wrote them ends.
    runtime::flush_all();
    let mut feeds = feeds();
    feeds.retain(|_, feed| {
        if feed.owner.reaches_another(events) {
            return true;
        }
        let _ = feed.input.send(Input::Close(None));
        false
    });
    let mut active = active_watcher();
    if active.is_some_and(|id| !feeds.contains_key(&id)) {
        *active = feeds.keys().max().copied();
    }
}

/// Direct core IPC `log:snapshot`: reads the active `LogWatcher` feed's snapshot, or an empty batch before start.
/// `{follow: true}` also sends the caller's window the live lines from now on (`log:line`), `{follow: false}` stops
/// them and reads nothing. Either takes effect when the call is made, in its lane's order, not when its answer runs:
/// a panel closed and opened again must not end up stopped because the two answers ran the other way round.
pub fn ipc_snapshot(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let follow = args.first().and_then(|options| options["follow"].as_bool());
    match (follow, follower_of(&ctx.caller)) {
        (Some(true), Some(win)) => {
            following().insert(win);
        }
        (Some(false), win) => {
            if let Some(win) = win {
                following().remove(&win);
            }
            return Box::pin(async { Ok(Some(json!({ "lines": [], "nextSequence": 0 }))) });
        }
        _ => {}
    }
    Box::pin(async move {
        let input = {
            let feeds = feeds();
            let active = *active_watcher();
            active
                .and_then(|id| feeds.get(&id))
                .or_else(|| feeds.iter().max_by_key(|(id, _)| *id).map(|(_, feed)| feed))
                .map(|feed| feed.input.clone())
        };
        let Some(input) = input else {
            return Ok(Some(json!({ "lines": [], "nextSequence": 0 })));
        };
        let (tx, rx) = oneshot::channel();
        if input.send(Input::SnapshotValue(tx)).is_err() {
            return Ok(Some(json!({ "lines": [], "nextSequence": 0 })));
        }
        match rx.await {
            Ok(Ok(batch)) => Ok(Some(batch)),
            Ok(Err(fault)) => Err(fault),
            Err(_) => Ok(Some(json!({ "lines": [], "nextSequence": 0 }))),
        }
    })
}

fn start(call: Call, reply: Respond) -> Result<(), Fault> {
    let mut open: Open = call.params()?;
    if !open.root.is_absolute() {
        return Err(Fault::new(
            "invalid_params",
            "The log directory must be absolute",
        ));
    }
    let mut feeds = feeds();
    let id = open.watcher;
    if let Some(feed) = feeds.get(&id) {
        if feed.owner.reaches_another(&call.events) {
            return Err(Fault::new(
                "invalid_params",
                "Log watcher id already in use",
            ));
        }
        return feed.input.send(Input::Ready(reply)).map_err(|_| closed());
    }
    let initial = open.checkpoint.is_none();
    let mut tail = Tail::new(open.next_sequence);
    if let Some(saved) = open.checkpoint.take() {
        tail.restore(&open.root, saved)?;
    }
    let (input, rx) = mpsc::channel();
    let feed = Feed {
        owner: call.events.clone(),
        input: input.clone(),
    };
    std::thread::Builder::new()
        .name("momo-log-tail".into())
        .spawn(move || run(open, tail, initial, call.events, input, rx, reply))
        .map_err(|error| Fault::new("logs_start", error.to_string()))?;
    feeds.insert(id, feed);
    *active_watcher() = Some(id);
    Ok(())
}

fn watch(
    root: &Path,
    input: &mpsc::Sender<Input>,
    noted: &Shared,
) -> Option<(tail::Identity, RecommendedWatcher)> {
    let (_, id) = tail::stat(root, true).ok()?;
    let input = input.clone();
    let noted = Arc::clone(noted);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        let wake = noted.relock().note(&event);
        if wake {
            let _ = input.send(Input::Changed);
        }
    })
    .ok()?;
    watcher.watch(root, RecursiveMode::NonRecursive).ok()?;
    Some((id, watcher))
}

/// One feed's worker: its directory, watch, cursors and where its batches go.
struct Worker {
    root: PathBuf,
    watcher: u64,
    events: Events,
    tail: Tail,
    noted: Shared,
    source: Option<(tail::Identity, RecommendedWatcher)>,
    input: mpsc::Sender<Input>,
}

impl Worker {
    /// What is pending goes out while someone follows; otherwise it stays for the snapshot only.
    fn deliver(&mut self) {
        if !self.tail.live {
            self.tail.settle();
            return;
        }
        if self.tail.has_pending() {
            let (events, watcher) = (&self.events, self.watcher);
            self.tail.flush(|batch, changes, retained| {
                events.send(
                    "logs.lines",
                    &Lines {
                        watcher,
                        batch,
                        changes,
                        retained,
                    },
                );
            });
        }
    }

    /// Reads each log the watch noted once; true when the folder must be listed again (the backend dropped events or
    /// failed).
    fn read_noted(&mut self) -> bool {
        let noted = std::mem::take(&mut *self.noted.relock());
        if noted.failed {
            self.source = None;
        }
        for name in noted.names {
            self.tail.read(self.root.join(name));
        }
        noted.rescan || noted.failed
    }

    /// Before a snapshot, and whenever whether anyone follows changed: reads what was noted and, coming out of a
    /// quiet stretch, lists the folder (logs it did not read meanwhile may have grown). A follower is sent what that
    /// read before the snapshot answers, so a snapshot holds no line a follower has not been sent.
    fn catch_up(&mut self) {
        let follow = !following().is_empty();
        let rescan = self.read_noted();
        if (!self.tail.live || rescan) && self.tail.list(&self.root, false).is_err() {
            self.source = None;
        }
        if !follow {
            self.tail.live = false;
        }
        self.deliver();
        self.tail.live = follow;
    }

    /// Whether someone follows: catching up when someone started to, dropping what is pending when the last one left
    /// (what was noted stays for the next snapshot).
    fn follow(&mut self) -> bool {
        let follow = !following().is_empty();
        if follow && !self.tail.live {
            self.catch_up();
        } else if !follow && self.tail.live {
            self.tail.live = false;
            self.tail.settle();
        }
        self.tail.live
    }

    /// Every `POLL`: some backends silently detach when a watched directory is replaced. While someone follows, a
    /// change the watch missed is read too; while nobody does, the next snapshot lists the folder anyway.
    fn poll(&mut self) {
        let failed = std::mem::take(&mut self.noted.relock().failed);
        let current = tail::stat(&self.root, true).ok().map(|(_, id)| id);
        if failed
            || self
                .source
                .as_ref()
                .is_none_or(|(id, _)| Some(*id) != current)
        {
            self.source = watch(&self.root, &self.input, &self.noted);
        }
        if self.follow() {
            if self.tail.list(&self.root, false).is_err() {
                self.source = None;
            }
            self.deliver();
        }
    }

    /// The end of a `BATCH`: each noted log read once, its lines out as one batch. While nobody follows the notes stay
    /// for the next snapshot, and the watch wakes nobody until it is taken. True: list the folder now.
    fn batch(&mut self) -> bool {
        if !self.follow() {
            return false;
        }
        let rescan = self.read_noted();
        self.deliver();
        rescan
    }
}

fn run(
    open: Open,
    tail: Tail,
    initial: bool,
    events: Events,
    input: mpsc::Sender<Input>,
    rx: mpsc::Receiver<Input>,
    ready: Respond,
) {
    let noted = Shared::default();
    let mut worker = Worker {
        source: watch(&open.root, &input, &noted),
        root: open.root,
        watcher: open.watcher,
        events,
        tail,
        noted,
        input,
    };
    worker.tail.live = !following().is_empty();
    let _ = worker.tail.list(&worker.root, initial);
    worker.deliver();
    let _ = ready.send(Reply::json(&()));
    let mut poll = Instant::now() + POLL;
    let mut batch = None;
    loop {
        let now = Instant::now();
        if now >= poll {
            worker.poll();
            poll = Instant::now() + POLL;
        }
        if batch.is_some_and(|at| now >= at) {
            batch = None;
            if worker.batch() {
                poll = now;
            }
        }
        let until = batch.map_or(poll, |at: Instant| at.min(poll));
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Input::Changed) => {
                batch.get_or_insert_with(|| Instant::now() + BATCH);
            }
            Ok(Input::Ready(reply)) => {
                let _ = reply.send(Reply::json(&()));
            }
            Ok(Input::Snapshot(reply)) => {
                worker.catch_up();
                let _ = reply.send(Reply::json(&worker.tail.snapshot()));
            }
            Ok(Input::SnapshotValue(reply)) => {
                worker.catch_up();
                let _ = reply
                    .send(serde_json::to_value(worker.tail.snapshot()).map_err(Fault::internal));
            }
            Ok(Input::Close(reply)) => {
                worker.source = None;
                worker.deliver();
                if let Some(reply) = reply {
                    let _ = reply.send(Reply::json(&()));
                }
                return;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Scope;
    use momo_base::wire::Frame;
    use notify::event::{AccessKind, Flag, ModifyKind};
    use std::fs::OpenOptions;
    use std::io::Write;
    use tokio::sync::mpsc::UnboundedReceiver;

    /// The followers and the active feed are the process's: one test at a time touches them.
    static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn desktop(window: i64) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: format!("w{window}"),
                window: Some(window),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    fn paired(window: i64, conn: &str) -> IpcContext {
        let mut ctx = desktop(window);
        ctx.caller.key = format!("c{conn}");
        ctx.caller.conn_id = Some(conn.into());
        ctx.caller.device_id = Some("phone".into());
        ctx.caller.native_window = Some(false);
        ctx
    }

    async fn snapshot(ctx: IpcContext, follow: Option<bool>) -> Value {
        let args = follow
            .map(|follow| json!({ "follow": follow }))
            .into_iter()
            .collect();
        ipc_snapshot(ctx, args).await.unwrap().unwrap()
    }

    async fn open_feed(watcher: u64, root: &Path, events: &Events) {
        let (tx, rx) = oneshot::channel();
        let params = json!({ "watcher": watcher, "root": root, "nextSequence": 0 });
        start(
            Call {
                params: serde_json::value::to_raw_value(&params).unwrap(),
                scope: Scope::detached(),
                bin: None,
                events: events.clone(),
            },
            tx,
        )
        .unwrap();
        rx.await.unwrap().unwrap();
    }

    /// The batches `logs.lines` sent so far.
    fn sent(frames: &mut UnboundedReceiver<Frame>) -> Vec<Value> {
        let mut batches = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let mut line: Value = serde_json::from_slice(frame.parts().0).unwrap();
            if line["event"] == "logs.lines" {
                batches.push(line["data"].take());
            }
        }
        batches
    }

    fn modified(path: &Path) -> notify::Result<Event> {
        Ok(Event::new(EventKind::Modify(ModifyKind::Any)).add_path(path.to_path_buf()))
    }

    /// A worker without a thread or a watch: the tests note what a watch would and step it by hand.
    fn worker(root: &Path, events: Events) -> Worker {
        Worker {
            root: root.to_path_buf(),
            watcher: 7,
            events,
            tail: Tail::new(0),
            noted: Shared::default(),
            source: None,
            input: mpsc::channel().0,
        }
    }

    fn append(path: &Path, lines: std::ops::Range<usize>, noted: &Shared) -> usize {
        let mut wakes = 0;
        for n in lines {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .unwrap();
            writeln!(file, "line {n}").unwrap();
            // A backend names a log once per write, often twice.
            for _ in 0..2 {
                wakes += usize::from(noted.relock().note(&modified(path)));
            }
        }
        wakes
    }

    /// A hundred events for one log wake the worker once and note it once; a read, a file that is no log and a second
    /// log add no wake while one is queued. A dropped or failed watch is noted too, and once the worker took the notes
    /// the next change wakes it again.
    #[test]
    fn a_burst_of_events_wakes_the_worker_once_and_notes_each_log_once() {
        let mut noted = Noted::default();
        let log = Path::new("/logs/omp.a.log");
        let wakes = (0..100).filter(|_| noted.note(&modified(log))).count();
        assert_eq!(wakes, 1);
        assert!(!noted.note(&modified(Path::new("/logs/omp.b.log"))));
        assert!(!noted.note(&modified(Path::new("/logs/other.log"))));
        let read =
            Event::new(EventKind::Access(AccessKind::Any)).add_path("/logs/omp.c.log".into());
        assert!(!noted.note(&Ok(read)));
        let mut names: Vec<_> = noted.names.iter().cloned().collect();
        names.sort();
        assert_eq!(names, ["omp.a.log", "omp.b.log"]);
        assert!(!noted.rescan && !noted.failed);

        let taken = std::mem::take(&mut noted);
        assert_eq!(taken.names.len(), 2);
        assert!(noted.note(&modified(log)));

        let mut noted = Noted::default();
        assert!(!noted.note(&modified(Path::new("/logs/other.log"))));
        let rescan = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert!(noted.note(&Ok(rescan)));
        assert!(noted.rescan && !noted.failed);
        assert!(!noted.note(&Err(notify::Error::generic("gone"))));
        assert!(noted.failed);
    }

    /// Nobody follows: a burst is neither read nor sent, and its notes stay (queued, so the watch wakes nobody). A
    /// snapshot then reads the log once and holds every line; still nothing is sent. Once a window follows, a burst of
    /// a hundred writes is one read and one batch with every line in order; after it leaves, nothing is read again.
    #[tokio::test]
    async fn a_follower_gets_a_burst_as_one_batch_and_nobody_following_reads_nothing() {
        let _serial = SERIAL.lock().await;
        following().clear();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("omp.burst.log");
        let (events, _keep, mut frames) = Events::capture();
        let mut worker = worker(root.path(), events);
        worker.tail.live = false;

        assert_eq!(append(&path, 0..50, &worker.noted), 1);
        assert!(!worker.batch());
        assert_eq!(worker.tail.opened, 0);
        assert!(worker.noted.relock().queued);
        assert_eq!(worker.noted.relock().names.len(), 1);
        worker.catch_up();
        let quiet = serde_json::to_value(worker.tail.snapshot()).unwrap();
        let expected = |range: std::ops::Range<usize>| -> Vec<String> {
            range.map(|n| format!("line {n}")).collect()
        };
        assert_eq!(quiet["lines"], json!(expected(0..50)));
        assert_eq!(quiet["nextSequence"], 50);
        assert!(sent(&mut frames).is_empty());
        assert!(!worker.noted.relock().queued);

        // A window follows: its snapshot catches up first.
        following().insert(3);
        worker.catch_up();
        assert!(worker.tail.live);
        let opened = worker.tail.opened;
        assert_eq!(append(&path, 50..150, &worker.noted), 1);
        assert!(!worker.batch());
        assert_eq!(
            worker.tail.opened,
            opened + 1,
            "one read for the whole burst"
        );
        let batches = sent(&mut frames);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0]["watcher"], 7);
        assert_eq!(batches[0]["batch"]["lines"], json!(expected(50..150)));
        assert_eq!(batches[0]["batch"]["nextSequence"], 150);

        following().remove(&3);
        let opened = worker.tail.opened;
        append(&path, 150..160, &worker.noted);
        assert!(!worker.batch());
        assert_eq!(worker.tail.opened, opened);
        assert!(sent(&mut frames).is_empty());
        assert!(!worker.tail.live);
    }

    /// `{follow: true}` adds the caller's window (a paired page's device window, never a delegated caller's),
    /// `{follow: false}` removes it and reads nothing; a window that closed or a device whose window is gone is
    /// forgotten.
    #[tokio::test]
    async fn the_followers_are_the_windows_that_asked_until_they_stop_or_go() {
        let _serial = SERIAL.lock().await;
        following().clear();
        let none = |_| false;
        snapshot(desktop(5), Some(true)).await;
        snapshot(paired(-9, "conn-1"), Some(true)).await;
        let mut delegated = desktop(6);
        delegated.caller.native_window = Some(false);
        snapshot(delegated, Some(true)).await;
        snapshot(desktop(8), None).await;
        assert_eq!(followers(none), [-9, 5]);

        assert_eq!(
            snapshot(desktop(5), Some(false)).await,
            json!({ "lines": [], "nextSequence": 0 })
        );
        assert_eq!(followers(none), [-9]);
        assert_eq!(followers(|win| win == -9), Vec::<i64>::new());

        snapshot(desktop(4), Some(true)).await;
        window_closed(4);
        assert!(followers(none).is_empty());
    }

    /// A panel closed and opened again sends `{follow: false}` then `{follow: true}` on the window's lane. The core may
    /// run their futures in either order; the follow takes effect in the order they were called, so the window still
    /// follows.
    #[tokio::test]
    async fn follow_takes_effect_in_call_order_whatever_order_the_answers_run_in() {
        let _serial = SERIAL.lock().await;
        following().clear();
        snapshot(desktop(21), Some(true)).await;
        let stop = ipc_snapshot(desktop(21), vec![json!({ "follow": false })]);
        let again = ipc_snapshot(desktop(21), vec![json!({ "follow": true })]);
        again.await.unwrap();
        stop.await.unwrap();
        assert_eq!(followers(|_| false), [21]);

        let open = ipc_snapshot(desktop(21), vec![json!({ "follow": true })]);
        let close = ipc_snapshot(desktop(21), vec![json!({ "follow": false })]);
        close.await.unwrap();
        open.await.unwrap();
        assert!(followers(|_| false).is_empty());
    }

    /// Through the real watch: every line of a burst reaches the follower, in order and in fewer batches than writes.
    #[tokio::test]
    async fn every_line_of_a_burst_reaches_a_follower_through_the_watch() {
        let _serial = SERIAL.lock().await;
        following().clear();
        let root = tempfile::tempdir().unwrap();
        let (events, _keep, mut frames) = Events::capture();
        snapshot(desktop(11), Some(true)).await;
        open_feed(99_101, root.path(), &events).await;
        let path = root.path().join("omp.watched.log");
        for n in 0..100 {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .unwrap();
            writeln!(file, "line {n}").unwrap();
        }
        let mut lines = Vec::new();
        let mut batches = 0;
        while lines.len() < 100 {
            let frame = tokio::time::timeout(Duration::from_secs(60), frames.recv())
                .await
                .expect("the lines never came")
                .unwrap();
            let line: Value = serde_json::from_slice(frame.parts().0).unwrap();
            if line["event"] == "logs.lines" && line["data"]["watcher"] == 99_101 {
                let batch = line["data"]["batch"]["lines"].as_array().unwrap();
                batches += usize::from(!batch.is_empty());
                lines.extend(batch.iter().map(|line| line.as_str().unwrap().to_owned()));
            }
        }
        let expected: Vec<String> = (0..100).map(|n| format!("line {n}")).collect();
        assert_eq!(lines, expected);
        assert!(batches < 100, "{batches} batches for 100 writes");
        snapshot(desktop(11), Some(false)).await;
        close_all(&events);
    }

    #[tokio::test]
    async fn ipc_snapshot_returns_empty_before_start_and_live_batch_when_running() {
        let _serial = SERIAL.lock().await;
        let ctx = || IpcContext {
            caller: Caller {
                key: "w1".into(),
                window: Some(1),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        };

        let empty = ipc_snapshot(ctx(), vec![]).await.unwrap().unwrap();
        assert_eq!(empty, json!({ "lines": [], "nextSequence": 0 }));

        let dir = tempfile::tempdir().unwrap();
        let (events, _sender, _frames) = Events::capture();
        let (tx, rx) = oneshot::channel();
        let params = json!({
            "watcher": 99_001,
            "root": dir.path(),
            "nextSequence": 1,
            "checkpoint": { "files": {}, "lines": ["hello log"] }
        });
        start(
            Call {
                params: serde_json::value::to_raw_value(&params).unwrap(),
                scope: Scope::detached(),
                bin: None,
                events: events.clone(),
            },
            tx,
        )
        .unwrap();
        rx.await.unwrap().unwrap();

        let snap = ipc_snapshot(ctx(), vec![]).await.unwrap().unwrap();
        assert_eq!(snap["lines"], json!(["hello log"]));
        assert_eq!(snap["nextSequence"], 1);

        close_all(&events);
        // After closing the active watcher, snapshot falls back to empty again.
        let after = ipc_snapshot(ctx(), vec![]).await.unwrap().unwrap();
        assert_eq!(after, json!({ "lines": [], "nextSequence": 0 }));
    }
}
