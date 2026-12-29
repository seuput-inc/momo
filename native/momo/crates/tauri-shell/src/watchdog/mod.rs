//! Observe the Tauri UI thread from an independent thread.
mod engine;
mod marker;
mod sample;
pub(crate) mod startup;

use crate::lifecycle::EXITING;
use crate::log::epoch_ms;
use engine::Engine;

use serde_json::Value;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(1);
const MARKER: &str = "main-thread-hang.json";

enum Signal {
    Heartbeat,
    Dispatch(Instant),
    Step { phase: String, step: String },
    Suspend,
    Resume,
    Shutdown,
}
static SENDER: OnceLock<Sender<Signal>> = OnceLock::new();

fn marker_path(profile: &Path) -> PathBuf {
    profile.join("logs").join(MARKER)
}

pub(crate) fn consume_reports(profile: &Path) -> Value {
    marker::consume_reports(&marker_path(profile))
}

pub(crate) fn start(profile: &Path) -> io::Result<()> {
    let (tx, rx) = mpsc::channel();
    let marker = marker_path(profile);
    std::thread::Builder::new()
        .name("desktop-watchdog".into())
        .spawn(move || watch(std::process::id(), &marker, rx))?;
    SENDER
        .set(tx)
        .map_err(|_| io::Error::other("watchdog already started"))?;
    heartbeat();
    Ok(())
}

fn signal(message: Signal) {
    if let Some(tx) = SENDER.get() {
        let _ = tx.send(message);
    }
}

fn heartbeat() {
    if !EXITING.load(Ordering::Acquire) {
        signal(Signal::Heartbeat);
        tauri::async_runtime::spawn(async {
            tokio::time::sleep(INTERVAL).await;
            signal(Signal::Dispatch(Instant::now()));
            crate::ui::run(heartbeat);
        });
    }
}

pub(crate) fn power(name: &str) {
    match name {
        "suspend" => signal(Signal::Suspend),
        "resume" => signal(Signal::Resume),
        "shutdown" => signal(Signal::Shutdown),
        _ => {}
    }
}

pub(crate) fn mark(phase: &str, step: &str) {
    if let Some(tx) = SENDER.get() {
        let _ = tx.send(Signal::Step {
            phase: phase.into(),
            step: step.into(),
        });
    }
}

fn record(engine: &Engine, path: &Path) -> io::Result<()> {
    let logs = path.parent().expect("watchdog marker parent");
    std::fs::create_dir_all(logs)?;
    let mut temp = tempfile::NamedTempFile::new_in(logs)?;
    serde_json::to_writer(temp.as_file_mut(), &engine.marker(epoch_ms()))?;
    // Unlike tempfile's MoveFileExW, std::fs::rename can replace a marker open for reading.
    let temp = temp.into_temp_path().keep()?;
    std::fs::rename(&temp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

// A missed beat can also mean that the executor never posted the UI callback.
fn heartbeat_wait(dispatched: Option<Instant>, now: Instant) -> Value {
    serde_json::json!({
        "waitingFor": if dispatched.is_some() { "ui" } else { "timer" },
        "uiWaitMs": dispatched.map(|at| now.saturating_duration_since(at).as_millis())
    })
}

fn watch(pid: u32, path: &Path, rx: Receiver<Signal>) {
    let mut engine = Engine::new(epoch_ms(), pid);
    let mut dispatched = None;
    let mut tick = Instant::now() + INTERVAL;
    let mut before: Option<(Instant, sample::Sample)> = None;
    loop {
        let deadline = before
            .as_ref()
            .map_or(tick, |(start, _)| tick.min(*start + INTERVAL));
        let signal = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        if EXITING.load(Ordering::Acquire) {
            return;
        }
        let now = epoch_ms();
        match signal {
            Ok(Signal::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(Signal::Step { phase, step }) => engine.step(&phase, &step),
            Ok(Signal::Dispatch(at)) => dispatched = Some(at),
            Ok(Signal::Heartbeat) => {
                if engine.heartbeat(now) {
                    crate::log::log(
                        "watchdog.recovered",
                        heartbeat_wait(dispatched, Instant::now()),
                    );
                    let _ = record(&engine, path);
                }
                dispatched = None;
            }
            Ok(Signal::Suspend) => engine.suspend(),
            Ok(Signal::Resume) => engine.resume(now),
            Err(RecvTimeoutError::Timeout) => {}
        }
        let instant = Instant::now();
        if instant >= tick {
            tick = instant + INTERVAL;
            if engine.tick(now) {
                crate::log::log("watchdog.stalled", heartbeat_wait(dispatched, instant));
                let _ = record(&engine, path);
                before = sample::read(pid).map(|s| (Instant::now(), s));
            }
        }
        if before
            .as_ref()
            .is_some_and(|(start, _)| start.elapsed() >= INTERVAL)
            && let Some((start, first)) = before.take()
            && let Some(last) = sample::read(pid)
        {
            engine.machine(sample::facts(&first, &last, start.elapsed()));
            let _ = record(&engine, path);
        }
    }
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests;
