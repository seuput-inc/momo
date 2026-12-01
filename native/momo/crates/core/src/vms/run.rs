//! One recipe command: argv only (never a shell), started as the leader of its own process tree (the supervisor's
//! `spawn_held`, isolated: a VM the command leaves running is the owned resource, not a stray child), with a deadline
//! and a cancel. A cancel or a deadline ends the whole tree before the outcome is reported, so a cleanup that follows
//! never runs beside a create that is still provisioning. Output is kept bounded: only its tail is read for the
//! `momo-vm-*:` lines and an error's last words.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// The most output kept per stream: its tail.
const OUTPUT_KEEP: usize = 16 * 1024;
const POLL: Duration = Duration::from_millis(20);
/// How long output still being written by a descendant that outlived the command (a VM it left running holds the
/// pipe) is waited for once the command exited.
const OUTPUT_GRACE: Duration = Duration::from_millis(1500);
/// POSIX: how long a stopped tree has between SIGTERM and SIGKILL.
#[cfg(unix)]
const KILL_AFTER: Duration = Duration::from_secs(2);
/// Windows: how long a stop waits for the ended job to be empty.
#[cfg(windows)]
const EMPTY_WITHIN: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Exited {
        code: Option<i32>,
        stdout: String,
        stderr: String,
    },
    TimedOut,
    Cancelled,
    NotStarted(String),
}

impl Outcome {
    /// Whether the command ran and exited 0.
    pub(crate) fn succeeded(&self) -> bool {
        matches!(self, Outcome::Exited { code: Some(0), .. })
    }

    /// The last `<prefix> value` line of stdout, trimmed.
    pub(crate) fn reported(&self, prefix: &str) -> Option<String> {
        let Outcome::Exited { stdout, .. } = self else {
            return None;
        };
        stdout.lines().rev().find_map(|line| {
            line.trim()
                .strip_prefix(prefix)
                .map(|rest| rest.trim().to_owned())
        })
    }

    /// One line for the ledger's `error`.
    pub(crate) fn describe(&self, timeout: Duration) -> String {
        match self {
            Outcome::Exited { code, stderr, .. } => {
                let code = code.map_or_else(|| "a signal".to_owned(), |code| code.to_string());
                let last = stderr
                    .lines()
                    .rev()
                    .map(str::trim)
                    .find(|line| !line.is_empty());
                match last {
                    Some(line) => format!("exited with {code}: {}", clip(line, 300)),
                    None => format!("exited with {code}"),
                }
            }
            Outcome::TimedOut => format!("timed out after {} s", timeout.as_secs()),
            Outcome::Cancelled => "cancelled".to_owned(),
            Outcome::NotStarted(message) => format!("could not start: {}", clip(message, 300)),
        }
    }
}

fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

pub(crate) struct Invocation<'a> {
    pub argv: &'a [String],
    pub env: &'a [(String, String)],
    pub cwd: &'a Path,
    pub timeout: Duration,
    /// Told the command's pid once it runs.
    pub on_start: &'a dyn Fn(u32),
}

/// Runs the command to its end, its deadline or `cancel`, whichever comes first.
pub(crate) fn run(call: &Invocation<'_>, cancel: &AtomicBool) -> Outcome {
    let Some((program, args)) = call.argv.split_first() else {
        return Outcome::NotStarted("empty command".to_owned());
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(call.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A recipe never inherits a session's or the supervisor's plumbing.
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if text.starts_with("OMP_GUI_") || text == "MOMO_SETUP_SPEC" {
            command.env_remove(&name);
        }
    }
    for (name, value) in call.env {
        command.env(name, value);
    }
    let held = match crate::supervise::spawn_held(
        command,
        program,
        #[cfg(windows)]
        true,
    ) {
        Ok(held) => held,
        Err(message) => return Outcome::NotStarted(message),
    };
    let crate::supervise::Held {
        mut child,
        #[cfg(windows)]
        tree,
    } = held;
    (call.on_start)(child.id());
    let stdout = Tail::read(child.stdout.take());
    let stderr = Tail::read(child.stderr.take());
    let deadline = Instant::now() + call.timeout;
    let stopped = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return Outcome::Exited {
                    code: status.code(),
                    stdout: stdout.text(),
                    stderr: stderr.text(),
                };
            }
            Ok(None) => {}
            Err(error) => break Outcome::NotStarted(format!("lost the command: {error}")),
        }
        if cancel.load(Ordering::SeqCst) {
            break Outcome::Cancelled;
        }
        if Instant::now() >= deadline {
            break Outcome::TimedOut;
        }
        thread::sleep(POLL);
    };
    // The whole tree ends before the outcome is told, so whatever follows (a cleanup) runs alone.
    #[cfg(windows)]
    {
        tree.end();
        let _ = child.wait();
        let since = Instant::now();
        while tree.alive() && since.elapsed() < EMPTY_WITHIN {
            tree.end();
            thread::sleep(POLL);
        }
    }
    #[cfg(unix)]
    {
        let pid = child.id();
        crate::sys::signal_group(pid, false);
        let since = Instant::now();
        while since.elapsed() < KILL_AFTER {
            if matches!(child.try_wait(), Ok(Some(_))) && !crate::sys::group_alive(pid) {
                break;
            }
            thread::sleep(POLL);
        }
        crate::sys::signal_group(pid, true);
        let _ = child.wait();
    }
    stopped
}

/// The bounded tail of one output stream, read on a thread of its own.
struct Tail {
    kept: Arc<Mutex<Vec<u8>>>,
    done: Arc<AtomicBool>,
}

impl Tail {
    fn read(stream: Option<impl Read + Send + 'static>) -> Tail {
        let tail = Tail {
            kept: Arc::new(Mutex::new(Vec::new())),
            done: Arc::new(AtomicBool::new(stream.is_none())),
        };
        if let Some(mut stream) = stream {
            let kept = Arc::clone(&tail.kept);
            let done = Arc::clone(&tail.done);
            thread::spawn(move || {
                let mut buffer = [0u8; 4096];
                while let Ok(read) = stream.read(&mut buffer) {
                    if read == 0 {
                        break;
                    }
                    let mut kept = kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    kept.extend_from_slice(&buffer[..read]);
                    if kept.len() > OUTPUT_KEEP {
                        let cut = kept.len() - OUTPUT_KEEP;
                        kept.drain(..cut);
                    }
                }
                done.store(true, Ordering::SeqCst);
            });
        }
        tail
    }

    /// What was read, once the stream ended or after a short grace (a descendant may hold it open).
    fn text(&self) -> String {
        let since = Instant::now();
        while !self.done.load(Ordering::SeqCst) && since.elapsed() < OUTPUT_GRACE {
            thread::sleep(POLL);
        }
        let kept = self
            .kept
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        String::from_utf8_lossy(&kept).into_owned()
    }
}
