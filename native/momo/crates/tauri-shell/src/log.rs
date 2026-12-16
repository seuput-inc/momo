//! The shell's log: one JSON object per line on stderr (the e2e harness and a developer read it there) and in
//! `<userData>/tauri-shell.jsonl` once that folder is known. `{"t": <ms since start>, "event": …, …}`.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

static START: OnceLock<Instant> = OnceLock::new();
static LOGGER: OnceLock<Logger> = OnceLock::new();

enum Record {
    Open(PathBuf),
    Line {
        t: u64,
        event: String,
        fields: Value,
    },
    Flush(mpsc::Sender<()>),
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
}

impl Logger {
    fn channel(capacity: usize) -> (Self, mpsc::Receiver<Record>) {
        let (tx, rx) = mpsc::sync_channel(capacity);
        (
            Self {
                tx,
                dropped: Arc::default(),
            },
            rx,
        )
    }

    fn start() -> Self {
        let (logger, rx) = Self::channel(1024);
        let dropped = logger.dropped.clone();
        // If thread creation fails the disconnected queue still never blocks its callers.
        let _ = std::thread::Builder::new()
            .name("shell-log".into())
            .spawn(move || write_records(rx, &dropped));
        logger
    }

    fn enqueue(&self, record: Record) {
        if self.tx.try_send(record).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn flush(&self) -> bool {
        let (tx, rx) = mpsc::channel();
        self.tx.try_send(Record::Flush(tx)).is_ok()
            && rx.recv_timeout(Duration::from_secs(1)).is_ok()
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

/// The log file is cut back to nothing at the start of a launch once it passes this size.
const MAX_BYTES: u64 = 4 << 20;

/// Opens the log file for appending; the lines logged so far are not repeated there. Appending, not truncating: a second
/// launch of the same profile (it hands its arguments to the first and exits) must not wipe the running shell's log.
pub fn open_file(path: &Path) {
    LOGGER
        .get_or_init(Logger::start)
        .enqueue(Record::Open(path.to_owned()));
}

pub fn log(event: &str, fields: Value) {
    LOGGER
        .get_or_init(Logger::start)
        .enqueue(Record::line(event, fields));
}

/// Only on process exit, after the event loop has returned. A stalled sink must not hold the process open.
pub fn flush_on_exit() {
    if let Some(logger) = LOGGER.get() {
        let _ = logger.flush();
    }
}

fn append_file(path: &Path) -> Option<BufWriter<File>> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::remove_file(path);
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
        .map(BufWriter::new)
}

fn write_records(rx: mpsc::Receiver<Record>, dropped: &AtomicU64) {
    let mut file: Option<BufWriter<File>> = None;
    while let Ok(first) = rx.recv() {
        // Flush at the end of each burst so a quiet shell's diagnostic log is current.
        for record in std::iter::once(first).chain(rx.try_iter().take(63)) {
            let lost = dropped.swap(0, Ordering::Relaxed);
            if lost != 0 {
                write_line(
                    &mut file,
                    now_ms(),
                    "log.dropped".into(),
                    json!({"count":lost}),
                );
            }
            match record {
                Record::Open(path) => file = append_file(&path),
                Record::Line { t, event, fields } => write_line(&mut file, t, event, fields),
                Record::Flush(tx) => {
                    let flushed = file.as_mut().is_none_or(|f| f.flush().is_ok());
                    if flushed {
                        let _ = tx.send(());
                    }
                }
            }
        }
        if let Some(file) = &mut file {
            let _ = file.flush();
        }
    }
}

fn write_line(file: &mut Option<BufWriter<File>>, t: u64, event: String, fields: Value) {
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
    if let Some(file) = file {
        let _ = writeln!(file, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(logger.flush());
        let lines: Vec<Value> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], json!({}));
        assert!(lines[1]["t"].is_u64());
        assert_eq!(lines[1]["event"], "first");
        assert_eq!(lines[1]["n"], 1);
        assert_eq!(lines[2]["event"], "second");
        assert_eq!(lines[2]["value"], 2);
    }
}
