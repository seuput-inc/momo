//! The terminal history writer (`<userData>/terminal-history/`, `crate::termhistory`). The terminals worker's stdout
//! reader (`scrollback.rs`) hands it the checkpoints and removals a frame carries and goes on reading, so a write (up
//! to 256 K units of scrollback per terminal, a folder read per record, a rename that may retry for seconds on
//! Windows) never holds the worker's next frame, a viewer's page among them.
//!
//! One thread, `terminal-history`, writes one terminal's work at a time, through `termhistory`'s own save and removal
//! (`write_kept`, so a full disk keeps the content and writes it later). Per terminal only the newest work waits: a
//! checkpoint replaces one not written yet, and a removal replaces the terminal's unwritten checkpoint and goes
//! ahead of every other terminal's work (scrollback can hold secrets); a checkpoint being written when the removal
//! comes is written first, so the removal always lands after it. The quit waits for the writer ([`flush`], from
//! `Terminals::save_for_quit`).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use momo_base::relock::Relock;

use crate::server::Fault;
use crate::termhistory::{self, Record};

/// One terminal's work.
pub(crate) enum Job {
    /// Its newest checkpoint, scrollback tail included.
    Save(Record),
    /// Its files go (the terminal was closed or disposed).
    Drop(String),
}

impl Job {
    fn id(&self) -> &str {
        match self {
            Job::Save(record) => &record.id,
            Job::Drop(id) => id,
        }
    }
}

/// What writes one job; the production one is [`write`].
pub(crate) type Store = Box<dyn Fn(&Path, &Job) -> Result<(), Fault> + Send + Sync>;

/// A terminal's work is keyed by its folder and id: its files are `<folder>/<session key>-<id>.json`.
type Key = (PathBuf, String);

#[derive(Default)]
struct Queue {
    /// The terminals with work to write, in the order it is written.
    order: VecDeque<Key>,
    /// Each one's newest work.
    pending: HashMap<Key, Job>,
    /// A job is being written now.
    writing: bool,
    /// The writer's handle went: the thread ends once the queue is empty.
    closed: bool,
}

struct Inner {
    queue: Mutex<Queue>,
    work: Condvar,
    settled: Condvar,
    store: Store,
}

pub(crate) struct HistoryWriter {
    inner: Arc<Inner>,
    /// No thread could be started: each job is written on the caller, as the reader once did.
    inline: bool,
}

impl HistoryWriter {
    pub(crate) fn new(store: Store) -> Self {
        let inner = Arc::new(Inner {
            queue: Mutex::default(),
            work: Condvar::new(),
            settled: Condvar::new(),
            store,
        });
        let serving = Arc::clone(&inner);
        let inline = std::thread::Builder::new()
            .name("terminal-history".into())
            .spawn(move || serving.serve())
            .inspect_err(|error| {
                eprintln!("momo-core: couldn't start the terminal history writer: {error}");
            })
            .is_err();
        Self { inner, inline }
    }

    /// Hands `job` over for the terminal under `dir`.
    pub(crate) fn submit(&self, dir: &Path, job: Job) {
        if self.inline {
            self.inner.run(dir, &job);
            return;
        }
        let key = (dir.to_owned(), job.id().to_owned());
        let removal = matches!(job, Job::Drop(_));
        let mut queue = self.inner.queue.relock();
        let queued = queue.pending.insert(key.clone(), job).is_some();
        if removal {
            if queued {
                queue.order.retain(|other| *other != key);
            }
            queue.order.push_front(key);
        } else if !queued {
            queue.order.push_back(key);
        }
        drop(queue);
        self.inner.work.notify_one();
    }

    /// Waits, at most `limit`, until every job handed over so far is written; whether all are.
    pub(crate) fn flush(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        let mut queue = self.inner.queue.relock();
        while queue.writing || !queue.order.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            queue = self
                .inner
                .settled
                .wait_timeout(queue, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

impl Drop for HistoryWriter {
    fn drop(&mut self) {
        self.inner.queue.relock().closed = true;
        self.inner.work.notify_all();
    }
}

impl Inner {
    /// The writer's thread: each terminal's work in queue order, until the handle goes and nothing is left.
    fn serve(&self) {
        let mut queue = self.queue.relock();
        loop {
            if let Some(key) = queue.order.pop_front() {
                let Some(job) = queue.pending.remove(&key) else {
                    continue;
                };
                queue.writing = true;
                drop(queue);
                self.run(&key.0, &job);
                queue = self.queue.relock();
                queue.writing = false;
                if queue.order.is_empty() {
                    self.settled.notify_all();
                }
            } else if queue.closed {
                return;
            } else {
                queue = self
                    .work
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
    }

    /// Best effort: a failure is logged, and the terminal's output still reached its viewers.
    fn run(&self, dir: &Path, job: &Job) {
        if let Err(fault) = (self.store)(dir, job) {
            eprintln!(
                "momo-core: couldn't keep terminal history in {}: {}",
                dir.display(),
                fault.message
            );
        }
    }
}

/// The production store: `momo_base::termhistory`'s own save and removal (`write_kept`, `remove_kept`).
pub(crate) fn write(dir: &Path, job: &Job) -> Result<(), Fault> {
    match job {
        Job::Save(record) => termhistory::save(dir, std::slice::from_ref(record)),
        Job::Drop(id) => termhistory::drop_ids(dir, std::slice::from_ref(id)),
    }
}

static SHARED: OnceLock<Arc<HistoryWriter>> = OnceLock::new();

/// The core's one writer, started by the first frame that carries history.
pub(crate) fn shared() -> Arc<HistoryWriter> {
    SHARED
        .get_or_init(|| Arc::new(HistoryWriter::new(Box::new(write))))
        .clone()
}

/// Waits, at most `limit`, until every checkpoint and removal handed over so far is on disk (or kept for a full
/// disk); whether all are. Nothing was ever handed over: true at once.
pub(crate) fn flush(limit: Duration) -> bool {
    SHARED.get().is_none_or(|writer| writer.flush(limit))
}
