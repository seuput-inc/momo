//! The shell's log: one JSON object per line on stderr (the e2e harness and a developer read it there) and in
//! `<userData>/tauri-shell.jsonl` once that folder is known. `{"t": <ms since start>, "event": …, …}`.
//!
//! The file moves to `tauri-shell.jsonl.1` (replacing an older one) once it passes `MAX_BYTES`, when a launch opens it
//! and while it runs (a core's stderr is logged here too, `core_stderr.rs`), so it never grows without bound and the
//! previous run's last lines stay readable after a large one. Every end of the process writes `shell.ended {code}` last
//! and waits for what is queued to reach the disk (`ended`).

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

static START: OnceLock<Instant> = OnceLock::new();
static LOGGER: OnceLock<Logger> = OnceLock::new();
/// A log file was named (`open_file`): this process is a launch of the app, not a command-line helper run.
static OPENED: AtomicBool = AtomicBool::new(false);

enum Record {
    Open(PathBuf),
    Line {
        t: u64,
        event: String,
        fields: Value,
    },
    Flush {
        end_code: Option<i32>,
        reply: mpsc::Sender<()>,
    },
}

impl Record {
    fn line(event: &str, fields: Value) -> Self {
        Self::Line {
            t: now_ms(),
            event: event.to_owned(),
            fields,
        }
    }
}

struct Logger {
    tx: mpsc::SyncSender<Record>,
    dropped: Arc<AtomicU64>,
    closing: AtomicBool,
    ended: OnceLock<bool>,
}

impl Logger {
    fn channel(capacity: usize) -> (Self, mpsc::Receiver<Record>) {
        let (tx, rx) = mpsc::sync_channel(capacity);
        (
            Self {
                tx,
                dropped: Arc::default(),
                closing: AtomicBool::new(false),
                ended: OnceLock::new(),
            },
            rx,
        )
    }

    fn start() -> Self {
        Self::start_with(MAX_BYTES)
    }

    fn start_with(max_bytes: u64) -> Self {
        let (logger, rx) = Self::channel(1024);
        let dropped = logger.dropped.clone();
        // If thread creation fails the disconnected queue still never blocks its callers.
        let _ = std::thread::Builder::new()
            .name("shell-log".into())
            .spawn(move || write_records(rx, &dropped, Sink::new(max_bytes)));
        logger
    }

    fn enqueue(&self, record: Record) {
        if !self.closing.load(Ordering::Acquire) && self.tx.try_send(record).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Queues `record`, waiting for room until `deadline`: only for the process's end, never on a running path.
    fn send_by(&self, mut record: Record, deadline: Instant) -> bool {
        loop {
            match self.tx.try_send(record) {
                Ok(()) => return true,
                Err(mpsc::TrySendError::Full(back)) if Instant::now() < deadline => {
                    record = back;
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => return false,
            }
        }
    }

    /// Waits until `deadline` for every line queued before to reach the file. A full queue is waited out within the
    /// same bound (it gave up at once before, so the last lines of an exit after a burst were lost with the process).
    fn flush_by(&self, deadline: Instant, end_code: Option<i32>) -> bool {
        let (reply, rx) = mpsc::channel();
        self.send_by(Record::Flush { end_code, reply }, deadline)
            && rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .is_ok()
    }

    #[cfg(test)]
    fn flush(&self, wait: Duration) -> bool {
        self.flush_by(Instant::now() + wait, None)
    }

    /// The process's last line and its flush (`ended`), both within `wait`.
    fn end(&self, opened: bool, code: i32, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        if !opened {
            return self.flush_by(deadline, None);
        }
        // Refuse new producers while the last record waits for room. A producer
        // already past this check cannot write after the writer's terminal flush.
        self.closing.store(true, Ordering::Release);
        *self
            .ended
            .get_or_init(|| self.flush_by(deadline, Some(code)))
    }
}

pub fn start_clock() {
    let _ = START.set(Instant::now());
}

/// Milliseconds since the Unix epoch (0 on a clock before it).
pub fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn now_ms() -> u64 {
    START
        .get()
        .map(|s| s.elapsed().as_millis() as u64)
        .unwrap_or(0)
}

/// Past this size the log file moves to `<name>.1`: at a launch's open, and before appending the next line.
const MAX_BYTES: u64 = 4 << 20;
/// The longest the process's end waits for its log to reach the disk: a stalled sink must not hold the process open.
const EXIT_FLUSH: Duration = Duration::from_secs(2);

/// Opens the log file for appending; the lines logged so far are not repeated there. Appending, not truncating: a second
/// launch of the same profile (it hands its arguments to the first and exits) must not wipe the running shell's log.
pub fn open_file(path: &Path) {
    OPENED.store(true, Ordering::Release);
    LOGGER
        .get_or_init(Logger::start)
        .enqueue(Record::Open(path.to_owned()));
}

pub fn log(event: &str, fields: Value) {
    LOGGER
        .get_or_init(Logger::start)
        .enqueue(Record::line(event, fields));
}

/// The end of the process, whichever way it ends (a run that returned or failed, a launch that handed its arguments to
/// the running shell, a forced end): `shell.ended {code}` as its last line once a log file was opened (a command-line
/// helper run writes none), then up to `EXIT_FLUSH` for the queue to reach the disk. Only once the event loop has
/// returned, or instead of it.
pub fn ended(code: i32) {
    if let Some(logger) = LOGGER.get() {
        logger.end(OPENED.load(Ordering::Acquire), code, EXIT_FLUSH);
    }
}

/// `<path>.1`.
fn rotated(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// Where lines go: the file named last, with what it held when opened plus what was written since.
struct Sink {
    max_bytes: u64,
    path: Option<PathBuf>,
    file: Option<BufWriter<File>>,
    written: u64,
}

impl Sink {
    fn new(max_bytes: u64) -> Self {
        Self {
            max_bytes,
            path: None,
            file: None,
            written: 0,
        }
    }

    fn open(&mut self, path: PathBuf) {
        self.file = None;
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        self.written = std::fs::metadata(&path).map_or(0, |m| m.len());
        self.reopen(&path);
        self.path = Some(path);
    }

    fn reopen(&mut self, path: &Path) {
        // Keep the original when Windows has a reader holding the archive.
        // Retry only after another half-budget of output rather than on every line.
        if self.written > self.max_bytes {
            self.written = if std::fs::rename(path, rotated(path)).is_ok() {
                0
            } else {
                self.max_bytes / 2
            };
        }
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        self.file = options
            .create(true)
            .append(true)
            .open(path)
            .ok()
            .map(BufWriter::new);
    }

    fn write(&mut self, line: &str) {
        // Rotate only when another line follows. In particular, a last
        // shell.ended crossing the limit must stay in the active file.
        if self.written > self.max_bytes
            && let Some(path) = self.path.clone()
        {
            if !self.flush() {
                return;
            }
            self.file = None;
            self.reopen(&path);
        }
        if let Some(file) = &mut self.file
            && writeln!(file, "{line}").is_ok()
        {
            self.written += line.len() as u64 + 1;
        }
    }

    fn flush(&mut self) -> bool {
        self.file.as_mut().is_none_or(|f| f.flush().is_ok())
    }
}

fn write_records(rx: mpsc::Receiver<Record>, dropped: &AtomicU64, mut sink: Sink) {
    while let Ok(first) = rx.recv() {
        // Flush at the end of each burst so a quiet shell's diagnostic log is current.
        for record in std::iter::once(first).chain(rx.try_iter().take(63)) {
            let lost = dropped.swap(0, Ordering::Relaxed);
            if lost != 0 {
                write_line(
                    &mut sink,
                    now_ms(),
                    "log.dropped".into(),
                    json!({"count":lost}),
                );
            }
            match record {
                Record::Open(path) => sink.open(path),
                Record::Line { t, event, fields } => write_line(&mut sink, t, event, fields),
                Record::Flush { end_code, reply } => {
                    if let Some(code) = end_code {
                        write_line(
                            &mut sink,
                            now_ms(),
                            "shell.ended".into(),
                            json!({"code":code}),
                        );
                    }
                    if sink.flush() {
                        let _ = reply.send(());
                    }
                    if end_code.is_some() {
                        return;
                    }
                }
            }
        }
        sink.flush();
    }
}

fn write_line(sink: &mut Sink, t: u64, event: String, fields: Value) {
    let mut object = Map::new();
    object.insert("t".into(), json!(t));
    object.insert("event".into(), Value::String(event));
    match fields {
        Value::Object(map) => object.extend(map),
        Value::Null => {}
        other => {
            object.insert("value".into(), other);
        }
    }
    let line = Value::Object(object).to_string();
    // A GUI-subsystem process started without a console has no valid stderr: a failed write is nothing to report.
    let _ = writeln!(std::io::stderr(), "[shell] {line}");
    sink.write(&line);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bound for what a test waits on, never reached: each wait ends as soon as the writer did its part.
    const WAIT: Duration = Duration::from_secs(60);

    fn read_lines(path: &Path) -> Vec<Value> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn full_log_queue_never_waits_for_disk_and_counts_lost_lines() {
        // No consumer at all until the producer has returned.
        let (logger, rx) = Logger::channel(1);
        logger.enqueue(Record::line("kept", Value::Null));
        logger.enqueue(Record::line("overflow", Value::Null));
        assert_eq!(logger.dropped.load(Ordering::Relaxed), 1);
        assert!(matches!(rx.try_recv(), Ok(Record::Line { event, .. }) if event == "kept"));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn flush_preserves_append_order_and_the_jsonl_envelope() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("tauri-shell.jsonl");
        std::fs::write(&path, "{}\n").unwrap();
        let logger = Logger::start();
        logger.enqueue(Record::Open(path.clone()));
        logger.enqueue(Record::line("first", json!({"n":1})));
        logger.enqueue(Record::line("second", json!(2)));
        assert!(logger.flush(WAIT));
        let lines = read_lines(&path);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], json!({}));
        assert!(lines[1]["t"].is_u64());
        assert_eq!(lines[1]["event"], "first");
        assert_eq!(lines[1]["n"], 1);
        assert_eq!(lines[2]["event"], "second");
        assert_eq!(lines[2]["value"], 2);
    }

    #[test]
    fn an_exit_behind_a_full_queue_still_writes_its_last_line() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("tauri-shell.jsonl");
        let (logger, rx) = Logger::channel(2);
        logger.enqueue(Record::Open(path.clone()));
        logger.enqueue(Record::line("busy", Value::Null));
        // The queue is full and nothing reads it yet: the end waits for room instead of giving up.
        let dropped = logger.dropped.clone();
        let ending = std::thread::spawn(move || logger.end(true, 0, WAIT));
        let writer = std::thread::spawn(move || write_records(rx, &dropped, Sink::new(MAX_BYTES)));
        assert!(ending.join().unwrap());
        // The logger went with its thread: the writer ends once it wrote what was queued.
        writer.join().unwrap();
        let events: Vec<_> = read_lines(&path)
            .into_iter()
            .map(|line| line["event"].clone())
            .collect();
        assert_eq!(events, [json!("busy"), json!("shell.ended")]);
    }

    #[test]
    fn the_end_line_crossing_the_size_limit_stays_in_the_active_log() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("tauri-shell.jsonl");
        let prior = format!(
            "{}\n",
            json!({"padding": "x".repeat(MAX_BYTES as usize - 32)})
        );
        assert!((prior.len() as u64) < MAX_BYTES);
        std::fs::write(&path, prior).unwrap();
        let logger = Logger::start();
        logger.enqueue(Record::Open(path.clone()));
        assert!(logger.end(true, 7, WAIT));
        let lines = read_lines(&path);
        assert_eq!(lines.last().unwrap()["event"], "shell.ended");
        assert_eq!(lines.last().unwrap()["code"], 7);
    }

    #[test]
    fn failed_rotation_keeps_the_original_and_appends_the_exit() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("tauri-shell.jsonl");
        std::fs::write(&path, "{\"event\":\"before\"}\n").unwrap();
        // A directory at .1 makes the real rename fail on both platforms.
        std::fs::create_dir(rotated(&path)).unwrap();
        let logger = Logger::start_with(8);
        logger.enqueue(Record::Open(path.clone()));
        assert!(logger.end(true, 0, WAIT));
        let lines = read_lines(&path);
        assert_eq!(lines[0]["event"], "before");
        assert_eq!(lines[1]["event"], "shell.ended");
    }

    #[test]
    fn concurrent_producers_and_exits_can_never_follow_the_last_line() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("tauri-shell.jsonl");
        let logger = Logger::start();
        logger.enqueue(Record::Open(path.clone()));
        assert!(logger.flush(WAIT));
        let start = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            for code in [1, 2] {
                let (start, logger) = (&start, &logger);
                scope.spawn(move || {
                    start.wait();
                    assert!(logger.end(true, code, WAIT));
                });
            }
            start.wait();
            for _ in 0..2048 {
                logger.enqueue(Record::line("busy", Value::Null));
            }
        });
        let lines = read_lines(&path);
        assert_eq!(
            lines.iter().filter(|l| l["event"] == "shell.ended").count(),
            1
        );
        assert_eq!(lines.last().unwrap()["event"], "shell.ended");
    }

    #[test]
    fn a_helper_run_without_a_log_file_writes_no_end_line() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("tauri-shell.jsonl");
        let logger = Logger::start();
        logger.enqueue(Record::Open(path.clone()));
        assert!(logger.end(false, 1, WAIT));
        assert!(read_lines(&path).is_empty());
        assert!(logger.end(true, 1, WAIT));
        assert_eq!(read_lines(&path)[0]["event"], "shell.ended");
        assert_eq!(read_lines(&path)[0]["code"], 1);
    }

    #[test]
    fn a_large_log_moves_to_dot_1_at_open_and_while_it_is_written() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("tauri-shell.jsonl");
        let previous = format!(
            "{}\n",
            json!({"event": "shell.started", "pad": "x".repeat(300)})
        );
        std::fs::write(&path, &previous).unwrap();
        let logger = Logger::start_with(256);
        logger.enqueue(Record::Open(path.clone()));
        assert!(logger.flush(WAIT));
        // The previous run's lines are kept beside the new file, not removed.
        assert_eq!(std::fs::read_to_string(rotated(&path)).unwrap(), previous);
        // About 58 bytes a line: the fifth passes 256 bytes and moves the file, the last two start the next one.
        for n in 0..7 {
            logger.enqueue(Record::line("line", json!({"n": n, "pad": "y".repeat(20)})));
        }
        assert!(logger.flush(WAIT));
        let numbers = |path: &Path| -> Vec<Value> {
            read_lines(path)
                .into_iter()
                .map(|line| line["n"].clone())
                .collect()
        };
        assert_eq!(numbers(&rotated(&path)), [0, 1, 2, 3, 4].map(|n| json!(n)));
        assert_eq!(numbers(&path), [json!(5), json!(6)]);
    }
}
