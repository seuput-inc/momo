//! `logs.runtime {file, context, report}`: one line of a profile's `gui-runtime.jsonl`, written as main's
//! `appendRuntimeLogAtPath` (`src/main/runtime-log-core.ts`) writes it, for a client with no Node of its own (the
//! shell's `app.childProcessGone`, `tauri-shell/src/native_sink.rs`). The same line: `{timestamp, ...context,
//! source, message, stack?, componentStack?, url?, line?, column?, details?}` with the report bounded as main bounds
//! it (a source outside main's list is `unknown`, flat details, `bridge-health`'s one list), the same 4 MB rotation to
//! `.1`, and the same folding of a repeated line into `repeated N times in T ms`, written when the copies stop, before
//! the next new line, every minute while they go on and when a connection of the core ends.
//!
//! Main's process and the core each fold their own lines; both append whole lines (`O_APPEND`), so neither cuts the
//! other's. A string is cut at the same UTF-16 length as main's `slice`, never inside a character.

use momo_base::relock::Relock;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use momo_base::clock::{iso, wall_ms};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::server::{Call, Fault, Registry, Reply};

const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MESSAGE_LENGTH: usize = 8_192;
const MAX_STACK_LENGTH: usize = 32_768;
const MAX_URL_LENGTH: usize = 4_096;
const MAX_DETAIL_KEYS: usize = 24;
const MAX_DETAIL_VALUE_LENGTH: usize = 4_096;
/// A line repeated within this long of its last copy is counted, not written again.
const REPEAT_WINDOW_MS: u64 = 10_000;
/// A repeat that never pauses still has its count written this often.
const REPEAT_REPORT_MS: u64 = 60_000;
/// Distinct recent lines followed per file; past it the oldest has its count written and is forgotten.
const MAX_FOLDS: usize = 64;
/// The file name the method writes; any other path is refused.
const FILE_NAME: &str = "gui-runtime.jsonl";

/// `RuntimeErrorSource` (`src/shared/ipc-types.ts`, main's `RUNTIME_ERROR_SOURCE_TABLE`); a test keeps them equal.
const SOURCES: &[&str] = &[
    "react-render",
    "react-uncaught",
    "react-recoverable",
    "window-error",
    "unhandled-rejection",
    "renderer-console",
    "renderer-load",
    "preload",
    "renderer-process",
    "renderer-unresponsive",
    "application-resources",
    "child-process",
    "main-uncaught",
    "main-unhandled-rejection",
    "error-toast",
    "background-task",
    "core-shutdown",
    "startup-timing",
    "turn-resume",
    "hub",
    "core-loss",
    "tab-layout",
    "autopilot",
    "app-update",
    "omp-update",
    "ai-memory",
    "disk-care",
    "main-thread-hang",
    "web-reload",
    "remote-tab",
    "session-delete",
    "session-handoff",
    "turn-stop",
    "credit-spend",
    "remote-link",
    "gpu-fallback",
    "launch-guard",
    "app-quit",
    "user-data-migration",
    "setup",
    "keep-awake",
    "remote",
    "memory-sync",
    "settle-watch",
    "sidecar-restart",
    "omp-slow-start",
    "omp-start-input",
    "process-priority",
    "omp-reap",
    "session-processes",
    "session-owner",
    "bridge-health",
    "goal-time-limit",
    "turn-stages",
    "chain-stall",
    "console-window",
    "slow-step",
    "turn-wait",
    "machine-state",
    "routines",
    "memory",
    "sidebar",
    "notify",
    "transcript-seed",
    "unknown",
];

/// The writer's facts main puts first on every line (`RuntimeLogContext`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub app_version: String,
    pub platform: String,
    pub pid: u64,
    /// A window's webContents id; a paired page's is negative (`ipc_router.rs`'s `Caller::Main`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Deserialize)]
struct Params {
    file: PathBuf,
    context: Context,
    report: Value,
}

pub fn register(registry: &mut Registry) {
    registry.add("logs.runtime", |call| {
        let written = write(&call);
        Box::pin(async move {
            written?;
            Reply::json(&())
        })
    });
}

fn write(call: &Call) -> Result<(), Fault> {
    let Params {
        file,
        context,
        report,
    } = call.params()?;
    checked(&file)?;
    append(&file, &report, &context);
    Ok(())
}

/// Refuses any path but an absolute one to `gui-runtime.jsonl`.
pub(super) fn checked(file: &Path) -> Result<(), Fault> {
    if !file.is_absolute() || file.file_name().is_none_or(|name| name != FILE_NAME) {
        return Err(Fault::new(
            "invalid_params",
            format!("The runtime log must be an absolute path to {FILE_NAME}"),
        ));
    }
    Ok(())
}

/// Appends `report` to `file` now (main's `appendRuntimeLogAtPath`). A failed write is lost, never an error.
pub fn append(file: &Path, report: &Value, context: &Context) {
    append_at(&mut state(), file, report, context, wall_ms());
    WAKE.notify_one();
}

/// Writes the counts not written yet of every file's folds (main's `flushAllFolds`, at a connection's end).
pub fn flush_all() {
    let mut state = state();
    for (file, folds) in state.iter_mut() {
        for fold in folds.iter_mut() {
            let last = fold.last;
            write_count(file, fold, last);
        }
    }
}

/// One line written lately and the identical copies that came after it.
struct Fold {
    /// The whole line but its timestamp: what a copy must equal.
    key: String,
    context: Context,
    source: String,
    message: String,
    /// When the line, or its last count line, was written.
    since: u64,
    /// When the latest copy came.
    last: u64,
    /// Copies since `since` that were not written.
    count: u64,
}

/// Each file's folds, in the order their lines were written.
type State = Vec<(PathBuf, Vec<Fold>)>;

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    std::thread::Builder::new()
        .name("runtime log folds".into())
        .spawn(settle_loop)
        .ok();
    Mutex::default()
});
/// Rings the settling thread after a write armed a new end.
static WAKE: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.relock()
}

/// Main's fold timer: writes the count of every line whose copies stopped, when they stop.
fn settle_loop() {
    let mut state = state();
    loop {
        let now = wall_ms();
        let next = settle_every(&mut state, now);
        let wait = next.map_or(Duration::from_secs(3_600), |at| {
            Duration::from_millis(at.saturating_sub(now))
        });
        state = WAKE
            .wait_timeout(state, wait)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

fn settle_every(state: &mut State, now: u64) -> Option<u64> {
    let mut next: Option<u64> = None;
    for (file, folds) in state.iter_mut() {
        if let Some(at) = settle(file, folds, now) {
            next = Some(next.map_or(at, |next| next.min(at)));
        }
    }
    state.retain(|(_, folds)| !folds.is_empty());
    next
}

/// Writes the count of every fold whose copies stopped and forgets it; returns when the next one may stop.
fn settle(file: &Path, folds: &mut Vec<Fold>, now: u64) -> Option<u64> {
    let mut next: Option<u64> = None;
    folds.retain_mut(|fold| {
        let ends = fold.last + REPEAT_WINDOW_MS;
        if ends <= now {
            write_count(file, fold, now);
            false
        } else {
            next = Some(next.map_or(ends, |next| next.min(ends)));
            true
        }
    });
    next
}

fn append_at(state: &mut State, file: &Path, report: &Value, context: &Context, now: u64) {
    let (line, source, message) = line(report, context);
    let Ok(key) = serde_json::to_string(&line) else {
        return;
    };
    let at = match state.iter().position(|(path, _)| path == file) {
        Some(at) => at,
        None => {
            state.push((file.to_owned(), Vec::new()));
            state.len() - 1
        }
    };
    let folds = &mut state[at].1;
    settle(file, folds, now);
    if let Some(fold) = folds.iter_mut().find(|fold| fold.key == key) {
        fold.count += 1;
        fold.last = now;
        if now - fold.since >= REPEAT_REPORT_MS {
            write_count(file, fold, now);
        }
        return;
    }
    // What repeated before this line is told before it.
    for earlier in folds.iter_mut() {
        write_count(file, earlier, now);
    }
    let mut entry = Map::new();
    entry.insert("timestamp".into(), json!(iso(now)));
    entry.extend(line);
    let written = file
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| append_line(file, &Value::Object(entry)));
    if written.is_err() {
        return;
    }
    folds.push(Fold {
        key,
        context: context.clone(),
        source,
        message,
        since: now,
        last: now,
        count: 0,
    });
    if folds.len() > MAX_FOLDS {
        let mut oldest = folds.remove(0);
        write_count(file, &mut oldest, now);
    }
}

/// The line but its timestamp (`{...context, ...normalized, details: mainDetails(…)}`), with its source and message.
fn line(report: &Value, context: &Context) -> (Map<String, Value>, String, String) {
    let mut line = match serde_json::to_value(context) {
        Ok(Value::Object(context)) => context,
        _ => Map::new(),
    };
    let normal = normalize(report);
    let source = normal["source"].as_str().unwrap_or_default().to_owned();
    let message = normal["message"].as_str().unwrap_or_default().to_owned();
    if let Value::Object(normal) = normal {
        for (key, value) in normal {
            if key != "details" {
                line.insert(key, value);
            } else if let Some(details) = main_details(&source, &report["details"]) {
                line.insert(key, details);
            }
        }
    }
    (line, source, message)
}

/// `normalizeRuntimeErrorReport`: the report's fields bounded, a missing message `Unknown runtime error`. Keys main
/// leaves `undefined` are absent; `details` is always there to keep its place (removed by `line` when empty).
fn normalize(input: &Value) -> Value {
    let mut out = Map::new();
    let source = input["source"]
        .as_str()
        .filter(|source| SOURCES.contains(source))
        .unwrap_or("unknown");
    out.insert("source".into(), json!(source));
    out.insert(
        "message".into(),
        json!(
            bounded(&input["message"], MAX_MESSAGE_LENGTH)
                .unwrap_or("Unknown runtime error".into())
        ),
    );
    for (key, max) in [
        ("stack", MAX_STACK_LENGTH),
        ("componentStack", MAX_STACK_LENGTH),
        ("url", MAX_URL_LENGTH),
    ] {
        if let Some(text) = bounded(&input[key], max) {
            out.insert(key.into(), json!(text));
        }
    }
    for key in ["line", "column"] {
        if input[key].as_f64().is_some_and(f64::is_finite) {
            out.insert(key.into(), input[key].clone());
        }
    }
    out.insert("details".into(), Value::Null);
    Value::Object(out)
}

/// `boundedString`: a string at most `max` UTF-16 units long, `…` after a cut one.
fn bounded(value: &Value, max: usize) -> Option<String> {
    let text = value.as_str()?;
    let mut units = 0;
    for (at, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max {
            return Some(format!("{}…", &text[..at]));
        }
    }
    Some(text.to_owned())
}

/// `details`: flat (a string, number, boolean or null per key, the first 24 keys); anything nested is dropped.
fn flat(value: &Value) -> Option<Map<String, Value>> {
    let input = value.as_object()?;
    let mut out = Map::new();
    for (key, detail) in input.iter().take(MAX_DETAIL_KEYS) {
        match detail {
            Value::Null | Value::Bool(_) | Value::Number(_) => {
                out.insert(key.clone(), detail.clone());
            }
            Value::String(_) => {
                if let Some(text) = bounded(detail, MAX_DETAIL_VALUE_LENGTH) {
                    out.insert(key.clone(), json!(text));
                }
            }
            _ => {}
        }
    }
    (!out.is_empty()).then_some(out)
}

/// `mainDetails`: the flat details, plus `bridge-health`'s `unavailable` list kept whole when it is short enough.
fn main_details(source: &str, value: &Value) -> Option<Value> {
    let flat = flat(value);
    let list = (source == "bridge-health")
        .then(|| value.get("unavailable"))
        .flatten()
        .filter(|list| list.is_array());
    let Some(list) = list else {
        return flat.map(Value::Object);
    };
    let units = serde_json::to_string(list)
        .map(|text| text.encode_utf16().count())
        .unwrap_or(usize::MAX);
    if units > MAX_DETAIL_VALUE_LENGTH {
        return flat.map(Value::Object);
    }
    let mut details = flat.unwrap_or_default();
    details.insert("unavailable".into(), list.clone());
    Some(Value::Object(details))
}

/// Rotates a full log and appends one line; the caller made the folder.
fn append_line(file: &Path, entry: &Value) -> io::Result<()> {
    match fs::metadata(file) {
        Ok(meta) if meta.len() >= MAX_LOG_BYTES => {
            let mut archive = file.as_os_str().to_owned();
            archive.push(".1");
            match fs::remove_file(&archive) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            fs::rename(file, &archive)?;
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut text = serde_json::to_string(entry).map_err(io::Error::other)?;
    text.push('\n');
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?
        .write_all(text.as_bytes())
}

/// The line that stands for the copies of `fold` not written since `since`; none when there are none.
fn write_count(file: &Path, fold: &mut Fold, now: u64) {
    let (count, since, last) = (fold.count, fold.since, fold.last);
    fold.count = 0;
    fold.since = now;
    if count == 0 {
        return;
    }
    let mut entry = Map::new();
    entry.insert("timestamp".into(), json!(iso(last)));
    if let Ok(Value::Object(context)) = serde_json::to_value(&fold.context) {
        entry.extend(context);
    }
    let repeat_of: String = {
        let units: Vec<u16> = fold.message.encode_utf16().take(200).collect();
        String::from_utf16_lossy(&units)
    };
    entry.insert("source".into(), json!(fold.source));
    entry.insert(
        "message".into(),
        json!(format!("repeated {count} times in {} ms", last - since)),
    );
    entry.insert(
        "details".into(),
        json!({"repeatOf": repeat_of, "count": count, "spanMs": last - since, "first": iso(since)}),
    );
    // As every other line here: a failed write is lost, never a second failure.
    let _ = append_line(file, &Value::Object(entry));
}

#[cfg(test)]
mod tests;
