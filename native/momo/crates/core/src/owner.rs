//! The owner of `momo-core` processes (docs/rust-node-removal.md, "the shell owns the core", revision for (b)). It
//! is the mechanism only: main decides when a core starts, mints its generation and endpoints, and sends the
//! environment it runs with; the owner spawns it, holds its stdio, and reports when it ended and when its process group
//! is gone. Linked into the Tauri shell (`#[path]`), which serves main on a connection of its own (`serve_lines`), and
//! run as `momo-core --own` (`serve_stdio`) where no shell exists (vitest), so both run this one file. Main speaks
//! to it from a worker thread: a thread blocked in a hub wait can send one pipe write on Windows, not the abandon and
//! the next start a lost hub call needs.
//!
//! Requests: `core.start {generation, binary, cwd, env}` (answers `{pid}` once spawned), `core.abandon {generation}`
//! (kills its tree at once), `core.stop {generation}` (closes its stdin; killed 5 s later if it still runs). Events:
//! `core.stderr {generation, line}`, `core.ended {generation, code, signal}` when the process exited, then
//! `core.gone {generation, empty}` once what is left of its process group is killed and gone (`empty`), or 3 s passed.
//! Windows has no group to wait on: the core's own kill-on-close job ended its children (`sys.rs`).
//!
//! Main speaks to a core over its own connection (`clients.rs`); the core is told (`MOMO_STDIO_OWNER`) that its
//! stdio is the owner's, not main's. On its stdout the core writes only its page pushes (`pages.rs`): an owner made
//! `with_pages` hands them on in order (`--own` as `core.page {generation, win, ch, pushed, data}` events), any other
//! drains them unread.

use momo_base::relock::Relock;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long a stopped core may take to end before it is killed with what it started.
const STOP_KILL: Duration = Duration::from_secs(5);
/// The longest the owner waits, after a core ended, for its process group to be gone.
#[cfg(unix)]
const GROUP_GONE: Duration = Duration::from_secs(3);

/// Where events go: the shell's host connection, or `--own`'s stdout.
pub type Sink = Arc<dyn Fn(&str, Value) + Send + Sync>;
/// A request's answer: its result, or a `(code, message)` refusal.
pub type Reply = Box<dyn FnOnce(Result<Value, (String, String)>) + Send>;

struct Core {
    pid: u32,
    child: Mutex<Child>,
    stdin: Mutex<Option<ChildStdin>>,
    exited: Mutex<bool>,
    done: Condvar,
}

/// A push a core made to a desktop window (`pages.rs`): `data` is its JSON as the core wrote it.
pub struct PagePush {
    pub generation: u64,
    pub win: i64,
    pub ch: String,
    pub pushed: u64,
    pub data: Vec<u8>,
}

/// What an owner made `with_pages` hears of a core's stdout, in order: each push, then once that stdout ended.
pub enum PageEvent {
    Push(PagePush),
    Ended { generation: u64 },
}

/// Where a core's page pushes go: the shell's window outboxes, or `--own`'s stdout.
pub type Pages = Arc<dyn Fn(PageEvent) + Send + Sync>;

#[derive(Default)]
struct State {
    cores: HashMap<u64, Arc<Core>>,
    /// Generations still awaiting a start reply, with a cancel flag while spawning.
    starting: HashMap<u64, Arc<AtomicBool>>,
}

pub struct Owner {
    sink: Sink,
    pages: Option<Pages>,
    state: Mutex<State>,
    drained: Condvar,
}

impl Owner {
    /// An owner that drains its cores' stdout unread.
    pub fn new(sink: Sink) -> Arc<Owner> {
        Owner::with_pages(sink, None)
    }

    /// An owner that hands each core's page pushes to `pages`.
    pub fn with_pages(sink: Sink, pages: Option<Pages>) -> Arc<Owner> {
        Arc::new(Owner {
            sink,
            pages,
            state: Mutex::default(),
            drained: Condvar::new(),
        })
    }

    /// Runs `method` if it is the owner's and answers through `reply`; false (and `reply` dropped) when it is not.
    pub fn handle(self: &Arc<Self>, method: &str, params: &Value, reply: Reply) -> bool {
        let generation = params["generation"].as_u64();
        let invalid = |message: &str| Err(("invalid".to_owned(), message.to_owned()));
        match method {
            "core.start" => {
                let (Some(generation), Some(binary)) = (generation, params["binary"].as_str())
                else {
                    reply(invalid("core.start needs a generation and a binary"));
                    return true;
                };
                let env: Vec<(String, String)> = params["env"]
                    .as_object()
                    .map(|env| {
                        env.iter()
                            .filter_map(|(key, value)| {
                                Some((key.clone(), value.as_str()?.to_owned()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.start(generation, binary, params["cwd"].as_str(), &env, reply);
            }
            "core.abandon" | "core.stop" => {
                let Some(generation) = generation else {
                    reply(invalid("needs a generation"));
                    return true;
                };
                let target = {
                    let state = self.state.relock();
                    if let Some(core) = state.cores.get(&generation).cloned() {
                        Some(core)
                    } else {
                        if let Some(flag) = state.starting.get(&generation) {
                            flag.store(true, Ordering::SeqCst);
                        }
                        None
                    }
                };
                if let Some(core) = target {
                    if method == "core.abandon" {
                        kill_tree(&core);
                    } else {
                        stop(core);
                    }
                }
                reply(Ok(json!({})));
            }
            _ => return false,
        }
        true
    }

    /// The owner's own end: closes every core's stdin and returns once each is gone (killed with its tree when it
    /// still ran 5 s later, so a core that stopped answering cannot outlive its owner with what it runs).
    pub fn end_all(&self) {
        let running: Vec<Arc<Core>> = {
            let state = self.state.relock();
            for flag in state.starting.values() {
                flag.store(true, Ordering::SeqCst);
            }
            state.cores.values().cloned().collect()
        };
        for core in running {
            stop(core);
        }
        let _idle = self
            .drained
            .wait_while(self.state.relock(), |state| {
                !state.cores.is_empty() || !state.starting.is_empty()
            })
            .unwrap_or_else(PoisonError::into_inner);
    }

    fn start_ended(&self, generation: u64) {
        self.state.relock().starting.remove(&generation);
        self.drained.notify_all();
    }

    /// Spawns the core off the reader thread and answers `{pid, spawnMs, readyMs, ready}` once it said `ready` (its
    /// listeners are bound by then) or ended before; a core that could not run is answered with why. Running `spawn` on
    /// the start thread keeps `serve_lines` responsive to `core.stop`/`core.abandon` even if Windows Defender holds
    /// `CreateProcessW` for seconds on a freshly updated binary.
    fn start(
        self: &Arc<Self>,
        generation: u64,
        binary: &str,
        cwd: Option<&str>,
        env: &[(String, String)],
        reply: Reply,
    ) {
        {
            let mut state = self.state.relock();
            if state.cores.contains_key(&generation) || state.starting.contains_key(&generation) {
                drop(state);
                reply(Err((
                    "failed".into(),
                    format!("generation {generation} already runs"),
                )));
                return;
            }
            state
                .starting
                .insert(generation, Arc::new(AtomicBool::new(false)));
        }
        let mut command = Command::new(binary);
        command
            .env_clear()
            .envs(env.iter().map(|(key, value)| (key, value)))
            .env("MOMO_STDIO_OWNER", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Main's working folder, as a core main spawned had it.
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        // POSIX: the core leads a process group of its own, which every git it starts joins. Windows: a console of its
        // own with no window (`CREATE_NO_WINDOW`: a console its children share, none the person sees, and none the
        // owner's Ctrl+C reaches) in a process group of its own (`CREATE_NEW_PROCESS_GROUP`).
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(
            &mut command,
            0x0800_0000 | 0x0000_0200,
        );
        let owner = Arc::clone(self);
        let pages = self.pages.clone();
        thread::spawn(move || {
            // Keep the start counted until its reply is queued. A short-lived core
            // may even have reported gone before this thread finishes reading ready.
            let reply = |result| {
                reply(result);
                owner.start_ended(generation);
            };
            let started = Instant::now();
            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(error) => {
                    let elapsed_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    (owner.sink)(
                        "core.startFailed",
                        json!({"generation": generation, "error": error.to_string(), "elapsedMs": elapsed_ms}),
                    );
                    reply(Err((
                        "failed".into(),
                        format!("momo-core could not run: {error}"),
                    )));
                    return;
                }
            };
            let spawn_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let pid = child.id();
            let (Some(stdin), Some(stdout), Some(stderr)) =
                (child.stdin.take(), child.stdout.take(), child.stderr.take())
            else {
                let _ = child.kill();
                let _ = child.wait();
                reply(Err(("failed".into(), "momo-core has no stdio".into())));
                return;
            };
            let core = Arc::new(Core {
                pid,
                child: Mutex::new(child),
                stdin: Mutex::new(Some(stdin)),
                exited: Mutex::new(false),
                done: Condvar::new(),
            });
            let cancelled = {
                let mut state = owner.state.relock();
                let cancelled = state
                    .starting
                    .get(&generation)
                    .is_none_or(|flag| flag.load(Ordering::SeqCst));
                if !cancelled {
                    state.cores.insert(generation, Arc::clone(&core));
                }
                cancelled
            };
            if cancelled {
                kill_tree(&core);
                let _ = core.child.relock().wait();
                let _ = group_gone(core.pid);
                reply(Err((
                    "cancelled".into(),
                    format!("generation {generation} was stopped before it started"),
                )));
                return;
            }
            let sink = Arc::clone(&owner.sink);
            thread::spawn(move || {
                read_stderr(stderr, |line| {
                    sink(
                        "core.stderr",
                        json!({"generation": generation, "line": line}),
                    );
                });
            });
            let watcher = Arc::clone(&owner);
            thread::spawn(move || watcher.watch(generation, core));
            // Its first line is `ready`, written after its listeners are bound: main connects on this answer.
            let mut stdout = BufReader::new(stdout);
            let mut ready = String::new();
            let ready_ok = matches!(stdout.read_line(&mut ready), Ok(n) if n > 0);
            let ready_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            (owner.sink)(
                "core.started",
                json!({
                    "generation": generation,
                    "pid": pid,
                    "spawnMs": spawn_ms,
                    "readyMs": ready_ms,
                    "ready": ready_ok,
                }),
            );
            reply(Ok(json!({
                "pid": pid,
                "spawnMs": spawn_ms,
                "readyMs": ready_ms,
                "ready": ready_ok,
            })));
            match pages {
                Some(pages) => read_pages(&mut stdout, generation, &pages),
                None => {
                    let _ = std::io::copy(&mut stdout, &mut std::io::sink());
                }
            }
        });
    }

    /// Waits for the core's exit, reports it, then settles its process group and reports that.
    fn watch(&self, generation: u64, core: Arc<Core>) {
        let status = core.wait_for_exit().ok();
        *core.exited.relock() = true;
        core.done.notify_all();
        let code = status.and_then(|status| status.code());
        #[cfg(unix)]
        let signal =
            status.and_then(|status| std::os::unix::process::ExitStatusExt::signal(&status));
        #[cfg(not(unix))]
        let signal: Option<i32> = None;
        (self.sink)(
            "core.ended",
            json!({"generation": generation, "code": code, "signal": signal.map(signal_name)}),
        );
        let empty = group_gone(core.pid);
        (self.sink)(
            "core.gone",
            json!({"generation": generation, "empty": empty}),
        );
        // end_all may already be inspecting the predicate before any notification.
        self.state.relock().cores.remove(&generation);
        self.drained.notify_all();
    }
}

impl Core {
    /// This thread is the sole reaper. Until it waits the pid cannot be recycled.
    fn wait_for_exit(&self) -> std::io::Result<std::process::ExitStatus> {
        #[cfg(target_os = "macos")]
        if let Ok(Some(watch)) = ExitWatch::register(self.pid) {
            // Registration can race a very short-lived child. Check once *after* arming, so
            // even a zombie that never produces a new edge is reaped immediately.
            if let Some(status) = self.child.relock().try_wait()? {
                return Ok(status);
            }
            let _ = watch.wait();
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            #[allow(unsafe_code)]
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn WaitForSingleObject(handle: *mut std::ffi::c_void, milliseconds: u32) -> u32;
            }
            let handle = self.child.relock().as_raw_handle();
            // SAFETY: this Core owns the child throughout. Leave its mutex free for Child::kill.
            #[allow(unsafe_code)]
            unsafe {
                WaitForSingleObject(handle, u32::MAX);
            }
        }
        // Blocking waitpid is also the fallback on Unix if the kernel cannot allocate a
        // filter. Unix kill_tree signals the group without locking the child.
        self.child.relock().wait()
    }
}

#[cfg(target_os = "macos")]
struct ExitWatch(std::os::fd::OwnedFd);

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
impl ExitWatch {
    fn register(pid: u32) -> std::io::Result<Option<Self>> {
        use std::os::fd::{AsRawFd, FromRawFd};
        // SAFETY: kqueue returns a fresh descriptor or -1.
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: this is the only owner of the new descriptor.
        let queue = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
        let change = libc::kevent {
            ident: pid as usize,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: one live input record, no output. Register once, never retry by pid.
        if unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                &change,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        } < 0
        {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(None);
            }
            return Err(error);
        }
        Ok(Some(Self(queue)))
    }

    fn wait(self) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        let mut event = std::mem::MaybeUninit::uninit();
        loop {
            // SAFETY: one writable event, no changes, no timeout. Only NOTE_EXIT is armed.
            if unsafe {
                libc::kevent(
                    self.0.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    event.as_mut_ptr(),
                    1,
                    std::ptr::null(),
                )
            } > 0
            {
                return Ok(());
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

/// Closes stdin once. Exit releases the timer immediately, even on a normal stop.
fn stop(core: Arc<Core>) {
    if core.stdin.relock().take().is_none() {
        return;
    }
    thread::spawn(move || {
        let (exited, _) = core
            .done
            .wait_timeout_while(core.exited.relock(), STOP_KILL, |done| !*done)
            .unwrap_or_else(PoisonError::into_inner);
        if !*exited {
            terminate(&core);
        }
    });
}

fn kill_tree(core: &Core) {
    let exited = core.exited.relock();
    if !*exited {
        terminate(core);
    }
}

/// The longest stderr line handed on, in bytes; the rest of a longer one is dropped up to its line break.
const MAX_STDERR_LINE: usize = 64 * 1024;

/// A core's stderr, one line at a time (its line break, and a `\r` before it, taken off), until it ends. A line that is
/// not UTF-8 is read lossily: stopping there, as `lines()` did, left every later line unread and the pipe undrained, so
/// the core blocked on its next diagnostic once the pipe was full. One past `MAX_STDERR_LINE` bytes is cut there.
fn read_stderr(stderr: impl std::io::Read, mut line: impl FnMut(String)) {
    use std::io::Read as _;
    let mut reader = BufReader::new(stderr);
    let mut bytes = Vec::new();
    let mut skipping = false;
    loop {
        bytes.clear();
        let limit = MAX_STDERR_LINE as u64 + 1;
        match (&mut reader).take(limit).read_until(b'\n', &mut bytes) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let ended = bytes.last() == Some(&b'\n');
        if skipping {
            skipping = !ended;
            continue;
        }
        if ended {
            bytes.pop();
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        } else if bytes.len() > MAX_STDERR_LINE {
            skipping = true;
            bytes.truncate(MAX_STDERR_LINE);
        }
        line(String::from_utf8_lossy(&bytes).into_owned());
    }
}

/// Kills the group on POSIX and the core (its job) on Windows. Caller holds exited.
fn terminate(core: &Core) {
    #[cfg(unix)]
    {
        // SAFETY: signals a process group this owner made; ESRCH (nothing left) is fine.
        #[allow(unsafe_code)]
        unsafe {
            libc::kill(-(core.pid as i32), libc::SIGKILL)
        };
    }
    #[cfg(not(unix))]
    {
        let _ = core.child.relock().kill();
    }
}

/// After the core exited: kills what is left of its group and waits until none of it exists (true), or false after
/// `GROUP_GONE`. Windows: true at once.
fn group_gone(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let pgid = -(pid as i32);
        // SAFETY: signals a process group this owner made.
        #[allow(unsafe_code)]
        let alive = || unsafe {
            libc::kill(pgid, 0) == 0
                || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
        };
        // SAFETY: as above.
        #[allow(unsafe_code)]
        unsafe {
            libc::kill(pgid, libc::SIGKILL)
        };
        let started = Instant::now();
        let mut pause = Duration::from_millis(5);
        while alive() {
            if started.elapsed() >= GROUP_GONE {
                return false;
            }
            thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(200));
        }
        true
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

/// Node's name for a signal, as `ChildProcess`' `close` gave it.
fn signal_name(signal: i32) -> String {
    #[cfg(unix)]
    {
        match signal {
            libc::SIGHUP => "SIGHUP",
            libc::SIGINT => "SIGINT",
            libc::SIGQUIT => "SIGQUIT",
            libc::SIGILL => "SIGILL",
            libc::SIGABRT => "SIGABRT",
            libc::SIGBUS => "SIGBUS",
            libc::SIGFPE => "SIGFPE",
            libc::SIGKILL => "SIGKILL",
            libc::SIGSEGV => "SIGSEGV",
            libc::SIGPIPE => "SIGPIPE",
            libc::SIGTERM => "SIGTERM",
            _ => return format!("SIG{signal}"),
        }
        .to_owned()
    }
    #[cfg(not(unix))]
    {
        format!("SIG{signal}")
    }
}

/// Where a connection's frames go: one writer thread over `out` with an unbounded queue, so a reader that stops reading
/// (main blocked in a hub wait) never stalls the threads that drain a core's stderr, or the core blocks on its next
/// diagnostic line. `None` ends the writer.
pub type Frames = std::sync::mpsc::Sender<Option<Value>>;

pub fn writer(mut out: impl Write + Send + 'static) -> (Frames, thread::JoinHandle<()>) {
    let (frames, queue) = std::sync::mpsc::channel::<Option<Value>>();
    let writer = thread::spawn(move || {
        while let Ok(Some(frame)) = queue.recv() {
            if writeln!(out, "{frame}").and_then(|()| out.flush()).is_err() {
                break;
            }
        }
    });
    (frames, writer)
}

/// A core's stdout after `ready`: its frames (a JSON line, then `bin` raw bytes when it says so), of which the page
/// pushes (`page.push {win, ch, pushed}`, the data as `bin`) go to `pages`, in the order the core wrote them, then
/// `Ended` once the stdout ended (the core exited): no push of that core comes after it.
fn read_pages(stdout: &mut impl BufRead, generation: u64, pages: &Pages) {
    let mut line = Vec::new();
    loop {
        line.clear();
        match stdout.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let head: Value = serde_json::from_slice(&line).unwrap_or(Value::Null);
        let mut bin = vec![
            0;
            head["bin"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(0)
        ];
        if stdout.read_exact(&mut bin).is_err() {
            break;
        }
        if head["event"] != "page.push" {
            continue;
        }
        let data = &head["data"];
        let (Some(win), Some(ch), Some(pushed)) = (
            data["win"].as_i64(),
            data["ch"].as_str(),
            data["pushed"].as_u64(),
        ) else {
            continue;
        };
        pages(PageEvent::Push(PagePush {
            generation,
            win,
            ch: ch.to_owned(),
            pushed,
            data: bin,
        }));
    }
    pages(PageEvent::Ended { generation });
}

/// An event as a frame.
pub fn event(event: &str, data: Value) -> Value {
    json!({"event": event, "data": data})
}

/// Main's requests over one connection, one JSON object per line both ways, until `input` ends.
pub fn serve_lines(owner: &Arc<Owner>, input: impl BufRead, frames: &Frames) {
    for line in input.lines() {
        let Ok(line) = line else { break };
        let Ok(request) = serde_json::from_str::<Value>(line.trim_end()) else {
            eprintln!("momo core owner: skipped a line that is not a request");
            continue;
        };
        let id = request["id"].clone();
        let answer = frames.clone();
        let reply: Reply = Box::new(move |result| {
            let _ = answer.send(Some(match result {
                Ok(value) => json!({"id": id, "ok": true, "result": value}),
                Err((code, message)) => {
                    json!({"id": id, "ok": false, "error": {"code": code, "message": message}})
                }
            }));
        });
        let method = request["method"].as_str().unwrap_or_default();
        if !owner.handle(method, &request["params"], reply) {
            let _ = frames.send(Some(json!({
                "id": request["id"],
                "ok": false,
                "error": {"code": "unsupported", "message": format!("unknown method {method}")},
            })));
        }
    }
}

/// `momo-core --own`: the owner over this process's stdio. Its stdin's end stops every core and returns once all
/// are gone.
pub fn serve_stdio() -> i32 {
    let (frames, writer) = writer(std::io::stdout());
    let events = frames.clone();
    let pushes = frames.clone();
    // Where no shell is, main hears a core's page pushes as `core.page` events (data parsed back).
    let pages: Pages = Arc::new(move |page: PageEvent| {
        let PageEvent::Push(push) = page else {
            return;
        };
        let data: Value = serde_json::from_slice(&push.data).unwrap_or(Value::Null);
        let _ = pushes.send(Some(event(
            "core.page",
            json!({
                "generation": push.generation, "win": push.win, "ch": push.ch, "pushed": push.pushed, "data": data,
            }),
        )));
    });
    let owner = Owner::with_pages(
        Arc::new(move |name: &str, data: Value| {
            if matches!(name, "core.started" | "core.startFailed") {
                return;
            }
            let _ = events.send(Some(event(name, data)));
        }),
        Some(pages),
    );
    serve_lines(&owner, BufReader::new(std::io::stdin()), &frames);
    owner.end_all();
    let _ = frames.send(None);
    let _ = writer.join();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn waiting_core() -> (tempfile::TempDir, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("core");
        std::fs::write(&script, "#!/bin/sh\necho ready\nread line\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        (temp, script)
    }

    #[cfg(unix)]
    #[test]
    fn end_all_waits_for_the_last_gone_frame() {
        let (_temp, script) = waiting_core();
        let (enter, entered) = std::sync::mpsc::channel();
        let (release, gate) = std::sync::mpsc::channel();
        let gate = Mutex::new(gate);
        let (send, events) = std::sync::mpsc::channel();
        let frames = send.clone();
        let owner = Owner::new(Arc::new(move |name, _| {
            if name == "core.gone" {
                enter.send(()).unwrap();
                if gate.relock().recv_timeout(STOP_KILL).is_ok() {
                    frames.send("gone").unwrap();
                }
            }
        }));
        let (ready, started) = std::sync::mpsc::channel();
        owner.start(
            1,
            script.to_str().unwrap(),
            None,
            &[],
            Box::new(move |reply| ready.send(reply).unwrap()),
        );
        assert_eq!(
            started.recv_timeout(STOP_KILL).unwrap().unwrap()["ready"],
            true
        );
        let ending = owner.clone();
        let join = thread::spawn(move || {
            ending.end_all(); // closes stdin, allowing the child to exit
            send.send("end").unwrap();
        });
        entered.recv_timeout(STOP_KILL).unwrap();
        let held = owner.state.relock().cores.contains_key(&1);
        release.send(()).unwrap();
        join.join().unwrap();
        assert!(held, "drained before core.gone was queued");
        assert_eq!(events.try_iter().collect::<Vec<_>>(), ["gone", "end"]);
    }

    #[test]
    fn end_all_tracks_a_failed_start_through_its_reply() {
        let owner = Owner::new(Arc::new(|_, _| {}));
        let (send, result) = std::sync::mpsc::channel();
        let replying = owner.clone();
        owner.start(
            1,
            "/nonexistent/momo-core-missing-test",
            None,
            &[],
            Box::new(move |reply| {
                send.send((
                    reply.is_err(),
                    replying.state.relock().starting.contains_key(&1),
                ))
                .unwrap();
            }),
        );
        owner.end_all();
        assert_eq!(result.recv_timeout(STOP_KILL).unwrap(), (true, true));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn exit_filter_observes_a_child_and_does_not_attach_to_a_gone_pid() {
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let watch = ExitWatch::register(child.id()).unwrap().unwrap();
        drop(child.stdin.take());
        watch.wait().unwrap();
        assert!(child.wait().unwrap().success());
        // A non-existent pid must return immediately, never enter an empty kevent wait.
        assert!(ExitWatch::register(i32::MAX as u32).unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn exit_before_watch_and_abandon_while_waiting_both_report_ended_then_gone() {
        let (_temp, script) = waiting_core();
        for (generation, binary) in [(1, "/usr/bin/true"), (2, script.to_str().unwrap())] {
            let (events, seen) = std::sync::mpsc::channel();
            let owner = Owner::new(Arc::new(move |name, data| {
                if matches!(name, "core.ended" | "core.gone") {
                    let _ = events.send((name.to_owned(), data));
                }
            }));
            let (ready, started) = std::sync::mpsc::channel();
            owner.start(
                generation,
                binary,
                None,
                &[],
                Box::new(move |result| {
                    let _ = ready.send(result);
                }),
            );
            let reply = started.recv_timeout(STOP_KILL).unwrap().unwrap();
            assert_eq!(reply["ready"], generation == 2);
            if generation == 2 {
                owner.handle(
                    "core.abandon",
                    &json!({"generation":generation}),
                    Box::new(|_| {}),
                );
            }
            let (name, status) = seen.recv_timeout(STOP_KILL).unwrap();
            assert_eq!(name, "core.ended");
            if generation == 1 {
                assert_eq!(status["code"], 0);
            } else {
                assert_eq!(status["signal"], "SIGKILL");
            }
            let (name, group) = seen.recv_timeout(STOP_KILL).unwrap();
            assert_eq!(name, "core.gone");
            assert_eq!(group["empty"], true);
            owner.end_all();
        }
    }

    #[test]
    fn hands_on_page_pushes_in_order_and_skips_other_frames_with_their_bytes() {
        let data = br#"{"tabId":"t","note":"a\nb"}"#;
        let mut out = Vec::new();
        out.extend_from_slice(b"{\"event\":\"other\",\"data\":{},\"bin\":3}\n\n{}");
        for (win, pushed) in [(4, 1), (9, 2)] {
            let head = json!({"event": "page.push", "data": {"win": win, "ch": "rpc:tab-status", "pushed": pushed}, "bin": data.len()});
            out.extend_from_slice(format!("{head}\n").as_bytes());
            out.extend_from_slice(data);
        }
        let got = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&got);
        let pages: Pages = Arc::new(move |page: PageEvent| {
            seen.relock().push(match page {
                PageEvent::Push(p) => (p.generation, p.win, p.ch, p.pushed, p.data),
                PageEvent::Ended { generation } => (generation, 0, "ended".into(), 0, Vec::new()),
            });
        });
        read_pages(&mut std::io::Cursor::new(out), 7, &pages);
        let pushed = |win, pushed| (7, win, "rpc:tab-status".to_owned(), pushed, data.to_vec());
        assert_eq!(
            *got.relock(),
            [
                pushed(4, 1),
                pushed(9, 2),
                (7, 0, "ended".to_owned(), 0, Vec::new())
            ]
        );
    }

    #[test]
    fn stderr_is_read_to_its_end_through_bytes_that_are_not_utf8_and_overlong_lines() {
        let mut input = b"first\r\nnot \xff utf-8\n".to_vec();
        input.extend(std::iter::repeat_n(b'x', MAX_STDERR_LINE + 10));
        input.extend(b"\nlast without a break");
        let mut lines = Vec::new();
        read_stderr(std::io::Cursor::new(input), |line| lines.push(line));
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], "first");
        assert_eq!(lines[1], "not \u{fffd} utf-8");
        assert_eq!(lines[2], "x".repeat(MAX_STDERR_LINE));
        assert_eq!(lines[3], "last without a break");
    }

    #[test]
    fn start_reports_missing_binary_off_thread_and_cleans_up_starting_state() {
        let events = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
        let seen = Arc::clone(&events);
        let owner = Owner::new(Arc::new(move |name, data| {
            seen.relock().push((name.to_owned(), data));
        }));
        let (tx, rx) = std::sync::mpsc::channel();
        let handled = owner.handle(
            "core.start",
            &json!({ "generation": 1, "binary": "/nonexistent/momo-core-missing-test" }),
            Box::new(move |result| {
                let _ = tx.send(result);
            }),
        );
        assert!(handled);
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("core.start reply");
        assert!(matches!(result, Err((ref code, _)) if code == "failed"));
        owner.end_all();
        assert!(
            events
                .relock()
                .iter()
                .any(|(name, data)| name == "core.startFailed" && data["generation"] == 1)
        );
    }
}
