//! Notebook kernels (unit 5, F03; Orca's `src/main/notebook/notebook-kernel.ts` and
//! `resources/notebook/kernel-bridge.py`, MIT): the core runs one Jupyter kernel per open notebook through `bridge.py`
//! in the notebook's Python, and the Files panel's notebook view runs its cells there. `notebook:request` comes from the
//! calling page with a workspace resolved in the pool. Every kernel belongs to the page and tab that started it
//! (`owner`), and only that owner reaches it.
//!
//! The bridge speaks JSON lines: `{"op":"execute","run":n,"code":…}` and `{"op":"interrupt"}` in, `{"type":…}`
//! frames out. The frames wait here until the view's next `notebook.poll` acknowledges them (a long poll, as the
//! terminal's), bounded in bytes, so a cell that prints without end costs at most that; one poll answers at most
//! `POLL_MAX_BYTES` of them. A stop closes the bridge's stdin, which shuts the kernel down, and kills the bridge if it
//! is still there after `STOP_GRACE`. The kernel (ipykernel, started by jupyter_client in a session of its own) polls
//! its parent and leaves when the bridge is gone (`JPY_PARENT_PID`). The core's own end closes the bridge's stdin as
//! a stop does, and its owner ends what is left of its process group (POSIX) or job (Windows), the bridge with it.
//! Nothing of a kernel survives the app: a restart starts a new one on the next run; outputs already shown are in the
//! notebook's text and saved with it.

mod page;
pub use page::PageRequest;

use crate::handle;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Notify, mpsc};

use crate::server::{Fault, Registry, Reply};

/// The bridge, run with `python -u -c`: nothing to unpack or keep on disk.
const BRIDGE: &str = include_str!("bridge.py");
/// Kernels at once on this computer: each is a Python process with the notebook's data in memory.
const MAX_KERNELS: usize = 8;
/// One frame (a line): a large image output fits; a line past it is dropped and said so.
const MAX_FRAME_BYTES: usize = 64 << 20;
/// Frames waiting for the view: past this the oldest go and the next poll says some were lost.
const MAX_BUFFERED_BYTES: usize = 128 << 20;
/// The longest a poll waits for a frame.
const POLL_MAX_WAIT_MS: u64 = 1000;
/// Frames one poll answers with at most (always at least one): the rest wait for the next.
const POLL_MAX_BYTES: usize = 16 << 20;
/// A cell's code at most.
const MAX_CODE_BYTES: usize = 4 << 20;
const STOP_GRACE: Duration = Duration::from_secs(5);
const STDERR_TAIL: usize = 4000;
const OUTPUT_TYPES: [&str; 7] = [
    "stream",
    "display_data",
    "execute_result",
    "update_display_data",
    "clear_output",
    "error",
    "done",
];

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Starting,
    Ready,
    /// The Python has no ipykernel (or jupyter_client).
    Missing,
    /// The bridge ended before its kernel was ready.
    Failed,
    /// The kernel ended after it was ready.
    Exited,
}

struct Inner {
    state: State,
    python: String,
    detail: Option<String>,
    /// Each frame with its sequence number and its line's size.
    frames: VecDeque<(u64, usize, Value)>,
    next: u64,
    bytes: usize,
    lost: bool,
    stderr: String,
}

struct Shared {
    inner: Mutex<Inner>,
    changed: Notify,
    stop: Notify,
}

impl Shared {
    fn update(&self, change: impl FnOnce(&mut Inner)) {
        if let Ok(mut inner) = self.inner.lock() {
            change(&mut inner);
        }
        self.changed.notify_waiters();
    }
}

// The editor sends one cell at a time. Leave room for interrupts even if Python stops reading.
const INPUT_CAPACITY: usize = 4;

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Input {
    Execute { run: u64, code: String },
    Interrupt,
}

struct Kernel {
    owner: String,
    input: mpsc::Sender<Input>,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Kernels {
    live: HashMap<String, Kernel>,
    /// Kernel id to owner while a page is still resolving the workspace or the spawn PATH.
    starting: HashMap<String, String>,
}

static KERNELS: LazyLock<Mutex<Kernels>> = LazyLock::new(Mutex::default);

fn kernels() -> Result<std::sync::MutexGuard<'static, Kernels>, Fault> {
    KERNELS
        .lock()
        .map_err(|_| Fault::new("internal", "The notebook kernels' table is unavailable"))
}

fn not_found() -> Fault {
    Fault::new("notebook_not_found", "That notebook kernel is not running")
}

/// The interpreter a notebook runs in: a virtual environment (`.venv`, `venv`) in its folder or one above it inside
/// `root`, else the first Python on `path_env`. A Windows Store alias (`WindowsApps`) only opens the Store.
pub fn find_python(notebook: &Path, root: &Path, path_env: &str) -> Option<PathBuf> {
    let windows = cfg!(windows);
    let relative: &[&str] = if windows {
        &[".venv/Scripts/python.exe", "venv/Scripts/python.exe"]
    } else {
        &[".venv/bin/python", "venv/bin/python"]
    };
    let mut dir = notebook.parent();
    while let Some(folder) = dir {
        if !folder.starts_with(root) {
            break;
        }
        for name in relative {
            let candidate = folder.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        dir = folder.parent();
    }
    let names: &[&str] = if windows {
        &["python.exe", "python3.exe"]
    } else {
        &["python3", "python"]
    };
    std::env::split_paths(path_env)
        .filter(|dir| !dir.as_os_str().is_empty())
        .filter(|dir| !dir.to_string_lossy().contains("WindowsApps"))
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|file| file.is_file())
}

/// Reads one line into `line`, at most `cap` bytes of it: `Some(true)` for a whole line, `Some(false)` for one that was
/// longer (the rest skipped to its end), `None` at the end of the stream.
async fn read_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<Option<bool>> {
    line.clear();
    let mut fits = true;
    loop {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            return Ok(if line.is_empty() && fits {
                None
            } else {
                Some(fits)
            });
        }
        let (taken, end) = match buffer.iter().position(|byte| *byte == b'\n') {
            Some(at) => (at + 1, true),
            None => (buffer.len(), false),
        };
        if fits && line.len() + taken <= cap {
            line.extend_from_slice(&buffer[..taken]);
        } else {
            fits = false;
            line.clear();
        }
        reader.consume(taken);
        if end {
            return Ok(Some(fits));
        }
    }
}

/// One bridge line into the kernel's state: `ready` and `missing` set it, an output or a run's end waits for the view.
fn take_frame(shared: &Shared, line: &[u8], fits: bool) {
    if !fits {
        shared.update(|inner| inner.lost = true);
        return;
    }
    let Ok(frame) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    let kind = frame
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    match kind.as_str() {
        "ready" => shared.update(|inner| inner.state = State::Ready),
        "missing" => shared.update(|inner| inner.state = State::Missing),
        other if OUTPUT_TYPES.contains(&other) => shared.update(|inner| {
            let size = line.len();
            let seq = inner.next;
            inner.frames.push_back((seq, size, frame));
            inner.next += 1;
            inner.bytes += size;
            while inner.bytes > MAX_BUFFERED_BYTES {
                let Some((_, dropped, _)) = inner.frames.pop_front() else {
                    break;
                };
                inner.bytes = inner.bytes.saturating_sub(dropped);
                inner.lost = true;
            }
        }),
        _ => {}
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartParams {
    owner: String,
    /// The tab's folder; a virtual environment is looked for no higher.
    root: String,
    /// The notebook, inside `root`.
    path: String,
    /// Only a trusted kernel test can supply a PATH. Pages always get the core's spawn PATH.
    #[serde(default)]
    path_env: String,
    #[serde(skip)]
    pending: Option<page::Pending>,
}

/// Retries a spawn briefly while the OS reports `ExecutableFileBusy` (`ETXTBSY`): on Linux, an
/// executable briefly held open for writing by another process (for example a freshly created
/// virtualenv or a concurrent fork inheriting a writable descriptor until `exec`) can fail once
/// and succeed moments later.
fn retry_busy<T>(mut spawn: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    const ATTEMPTS: u32 = 5;
    let mut delay = Duration::from_millis(10);
    for attempt in 1..=ATTEMPTS {
        match spawn() {
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < ATTEMPTS =>
            {
                std::thread::sleep(delay);
                delay *= 2;
            }
            result => return result,
        }
    }
    unreachable!()
}

fn spawn_retrying_busy(command: &mut Command) -> std::io::Result<tokio::process::Child> {
    retry_busy(|| command.spawn())
}

async fn start_on_path(mut params: StartParams) -> Result<Value, Fault> {
    if params.path_env.is_empty() {
        params.path_env = crate::run::spawn_env_base()
            .await
            .remove("PATH")
            .unwrap_or_default();
    }
    start(params)
}

fn start(params: StartParams) -> Result<Value, Fault> {
    let notebook = PathBuf::from(&params.path);
    let root = PathBuf::from(&params.root);
    let Some(python) = find_python(&notebook, &root, &params.path_env) else {
        return Err(Fault::new(
            "notebook_no_python",
            "No Python was found for this notebook",
        ));
    };
    let cwd = notebook.parent().unwrap_or(&root).to_path_buf();
    let mut kernels = kernels()?;
    // A release during lookup wins. From this check through insertion a release sees the live kernel.
    let id = match &params.pending {
        Some(ticket) if kernels.starting.remove(&ticket.0).as_ref() == Some(&params.owner) => {
            ticket.0.clone()
        }
        Some(_) => return Err(not_found()),
        None => format!("nb-{}", uuid_like()),
    };
    let table = &mut kernels.live;
    // Kernels that ended stay listed for their last poll only while there is room.
    if table.len() >= MAX_KERNELS {
        table.retain(|_, kernel| {
            kernel
                .shared
                .inner
                .lock()
                .is_ok_and(|inner| matches!(inner.state, State::Starting | State::Ready))
        });
    }
    if table.len() >= MAX_KERNELS {
        return Err(Fault::new(
            "notebook_limit",
            "Too many notebook kernels are running",
        ));
    }
    let mut command = Command::new(&python);
    command
        .arg("-u")
        .arg("-c")
        .arg(BRIDGE)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if !params.path_env.is_empty() {
        command.env("PATH", params.path_env.as_str());
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = spawn_retrying_busy(&mut command)
        .map_err(|error| Fault::new("notebook_spawn", format!("{}: {error}", python.display())))?;
    let (Some(mut stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(Fault::new("internal", "The kernel's pipes were not open"));
    };
    let shared = Arc::new(Shared {
        inner: Mutex::new(Inner {
            state: State::Starting,
            python: python.to_string_lossy().into_owned(),
            detail: None,
            frames: VecDeque::new(),
            next: 0,
            bytes: 0,
            lost: false,
            stderr: String::new(),
        }),
        changed: Notify::new(),
        stop: Notify::new(),
    });
    let (input, mut inputs) = mpsc::channel::<Input>(INPUT_CAPACITY);

    // The waiter owns this future. A stop drops the pipe and queued cells even mid-write.
    let write_commands = async move {
        while let Some(command) = inputs.recv().await {
            let Ok(mut line) = serde_json::to_vec(&command) else {
                break;
            };
            line.push(b'\n');
            if stdin.write_all(&line).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
    };

    let reader = shared.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout);
        let mut line = Vec::new();
        while let Ok(Some(fits)) = read_line(&mut lines, &mut line, MAX_FRAME_BYTES).await {
            take_frame(&reader, &line, fits);
        }
    });

    let errors = shared.clone();
    tokio::spawn(async move {
        let mut chunk = [0u8; 4096];
        while let Ok(read) = stderr.read(&mut chunk).await {
            if read == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&chunk[..read]).into_owned();
            if let Ok(mut inner) = errors.inner.lock() {
                inner.stderr.push_str(&text);
                if inner.stderr.len() > STDERR_TAIL * 2 {
                    let cut = inner.stderr.len() - STDERR_TAIL;
                    let at = (cut..inner.stderr.len())
                        .find(|at| inner.stderr.is_char_boundary(*at))
                        .unwrap_or(inner.stderr.len());
                    inner.stderr.drain(..at);
                }
            }
        }
    });

    let waiter = shared.clone();
    tokio::spawn(async move {
        let exited = tokio::select! {
            status = child.wait() => Some(status),
            () = waiter.stop.notified() => None,
            () = write_commands => None,
        };
        let status = match exited {
            Some(status) => status,
            None => match tokio::time::timeout(STOP_GRACE, child.wait()).await {
                Ok(status) => status,
                Err(_) => {
                    let _ = child.start_kill();
                    child.wait().await
                }
            },
        };
        waiter.update(|inner| {
            let detail = inner.stderr.trim().to_owned();
            inner.detail = Some(if detail.is_empty() {
                match status {
                    Ok(status) => format!("Python exited ({status})"),
                    Err(error) => error.to_string(),
                }
            } else {
                detail
            });
            inner.state = match inner.state {
                State::Starting => State::Failed,
                State::Ready => State::Exited,
                other => other,
            };
        });
    });

    table.insert(
        id.clone(),
        Kernel {
            owner: params.owner,
            input,
            shared,
        },
    );
    Ok(json!({ "id": id, "python": python.to_string_lossy() }))
}

/// A kernel id no one guesses: the core hands it only to the owner that started it.
fn uuid_like() -> String {
    let mut bytes = [0u8; 12];
    if crate::sys::random(&mut bytes).is_err() {
        // No OS randomness: the time still keeps two kernels apart; the owner check still guards each.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        bytes.copy_from_slice(&nanos.to_le_bytes()[..12]);
    }
    crate::hex(&bytes)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KernelParams {
    owner: String,
    id: String,
    #[serde(default)]
    run: Option<u64>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    after: Option<u64>,
    #[serde(default)]
    wait_ms: Option<u64>,
}

fn with_kernel<T>(
    params: &KernelParams,
    act: impl FnOnce(&Kernel) -> Result<T, Fault>,
) -> Result<T, Fault> {
    let table = &kernels()?.live;
    match table.get(&params.id) {
        Some(kernel) if kernel.owner == params.owner => act(kernel),
        _ => Err(not_found()),
    }
}

fn send(kernel: &Kernel, command: Input) -> Result<(), Fault> {
    let ready = kernel
        .shared
        .inner
        .lock()
        .is_ok_and(|inner| inner.state == State::Ready);
    if !ready {
        return Err(Fault::new("notebook_not_ready", "The kernel is not ready"));
    }
    kernel.input.try_send(command).map_err(|error| match error {
        mpsc::error::TrySendError::Closed(_) => not_found(),
        mpsc::error::TrySendError::Full(_) => {
            Fault::new("notebook_not_ready", "The kernel is not reading commands")
        }
    })
}

fn execute(params: &KernelParams) -> Result<Value, Fault> {
    let code = params.code.as_deref().unwrap_or_default();
    if code.len() > MAX_CODE_BYTES {
        return Err(Fault::new(
            "notebook_code_too_large",
            "The cell is too large to run",
        ));
    }
    let run = params
        .run
        .ok_or_else(|| Fault::new("invalid_params", "run is required"))?;
    with_kernel(params, |kernel| {
        send(
            kernel,
            Input::Execute {
                run,
                code: code.to_owned(),
            },
        )
    })?;
    Ok(json!({}))
}

fn interrupt(params: &KernelParams) -> Result<Value, Fault> {
    with_kernel(params, |kernel| send(kernel, Input::Interrupt))?;
    Ok(json!({}))
}

fn stop_kernel(kernel: Kernel) {
    kernel.shared.stop.notify_one();
}

fn stop(params: &KernelParams) -> Result<Value, Fault> {
    let table = &mut kernels()?.live;
    match table.get(&params.id) {
        Some(kernel) if kernel.owner == params.owner => {}
        _ => return Err(not_found()),
    }
    if let Some(kernel) = table.remove(&params.id) {
        stop_kernel(kernel);
    }
    Ok(json!({}))
}

/// Every kernel of `owner` (a tab released, a page gone): how many were stopped.
pub fn stop_owner(owner: &str) -> usize {
    release(|candidate| candidate == owner)
}

/// Close pending starts and live kernels together, even if a tab has several viewers.
pub fn release(matches: impl Fn(&str) -> bool) -> usize {
    let Ok(mut kernels) = KERNELS.lock() else {
        return 0;
    };
    kernels.starting.retain(|_, owner| !matches(owner));
    let table = &mut kernels.live;
    let ids: Vec<String> = table
        .iter()
        .filter(|(_, kernel)| matches(&kernel.owner))
        .map(|(id, _)| id.clone())
        .collect();
    for id in &ids {
        if let Some(kernel) = table.remove(id) {
            stop_kernel(kernel);
        }
    }
    ids.len()
}

/// The frames waiting, oldest first, while they fit in `cap` bytes (the first always), and the `after` that
/// acknowledges exactly them.
fn answer_frames(inner: &Inner, cap: usize) -> (Vec<Value>, u64) {
    let mut frames = Vec::new();
    let mut bytes = 0usize;
    for (seq, size, frame) in &inner.frames {
        if !frames.is_empty() && bytes + size > cap {
            return (frames, *seq);
        }
        bytes += size;
        frames.push(frame.clone());
    }
    (frames, inner.next)
}

/// The frames from `after` on, waiting up to `waitMs` for one; frames before `after` were seen and go.
async fn poll(params: KernelParams) -> Result<Value, Fault> {
    let shared = with_kernel(&params, |kernel| Ok(kernel.shared.clone()))?;
    let after = params.after.unwrap_or(0);
    let wait = Duration::from_millis(params.wait_ms.unwrap_or(0).min(POLL_MAX_WAIT_MS));
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let notified = shared.changed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        {
            let mut inner = shared
                .inner
                .lock()
                .map_err(|_| Fault::new("internal", "The kernel's state is unavailable"))?;
            while inner.frames.front().is_some_and(|(seq, _, _)| *seq < after) {
                if let Some((_, size, _)) = inner.frames.pop_front() {
                    inner.bytes = inner.bytes.saturating_sub(size);
                }
            }
            let live = matches!(inner.state, State::Starting | State::Ready);
            let now = tokio::time::Instant::now();
            if !inner.frames.is_empty() || !live || now >= deadline || inner.lost {
                let lost = std::mem::take(&mut inner.lost);
                let (frames, next) = answer_frames(&inner, POLL_MAX_BYTES);
                let mut answer = json!({
                    "state": inner.state,
                    "python": inner.python,
                    "detail": if live { None } else { inner.detail.clone() },
                    "next": next,
                    "lost": lost,
                });
                answer["frames"] = Value::Array(frames);
                return Ok(answer);
            }
        }
        let _ = tokio::time::timeout_at(deadline, notified).await;
    }
}

#[derive(Deserialize)]
struct OwnerParams {
    owner: String,
}

pub fn register(registry: &mut Registry) {
    registry.add("notebook.start", |call| {
        Box::pin(async move { Reply::json(&start_on_path(call.params()?).await?) })
    });
    registry.add("notebook.execute", |call| {
        Box::pin(async move { Reply::json(&execute(&call.params()?)?) })
    });
    registry.add("notebook.interrupt", |call| {
        Box::pin(async move { Reply::json(&interrupt(&call.params()?)?) })
    });
    registry.add("notebook.stop", |call| {
        Box::pin(async move { Reply::json(&stop(&call.params()?)?) })
    });
    handle!(registry, "notebook.stopOwner", |call| async move {
        let params: OwnerParams = call.params()?;
        Reply::json(&json!({ "stopped": stop_owner(&params.owner) }))
    });
    registry.add("notebook.poll", |call| {
        Box::pin(async move { Reply::json(&poll(call.params()?).await?) })
    });
}

#[cfg(test)]
mod tests;
