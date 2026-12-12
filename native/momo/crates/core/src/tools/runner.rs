//! The installer runner: one supervised command at a time (`momo-core
//! --supervise`, `supervise.rs`, as `schedules/launch.rs` starts it), its output passed on as it comes and its last
//! [`OUTPUT_TAIL`] kept. Stopping it closes the supervisor's stdin; the supervisor ends the command's whole tree and
//! exits 130, and the run is `cancelled`.
//!
//! The stop is registered with the step that runs it ([`Ctx::on_stop`]), so whoever stops that step (its bound, the
//! person's Cancel, the quit) stops the installer. The supervisor is owned by a task of its own until it exited, and
//! the next run waits for that: an installer a dropped step left behind is ended and gone before the next starts.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{Semaphore, mpsc, oneshot};

use super::queue::Ctx;
use super::spawn::off_hub;
use crate::aimemory::service::{native, text::last_line};

/// `SETUP_OUTPUT_TAIL`: the output kept, in UTF-16 units as JavaScript counts a string.
pub const OUTPUT_TAIL: usize = 64 * 1024;
/// The variable the supervisor reads its command from (`SPEC_ENV` in `supervise.rs`).
const SPEC_ENV: &str = "MOMO_SETUP_SPEC";
/// The supervisor's exit status when it could not start the command, as a shell's.
const NOT_STARTED: i32 = 127;
/// How long output may still arrive after the supervisor exited (a descendant may hold the pipes open).
const DRAIN: Duration = Duration::from_millis(500);

/// `SpawnSpec` of `src/main/setup/plans.ts` (an installer is never `isolated`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnSpec {
    pub file: String,
    pub args: Vec<String>,
    /// Only for a Windows `.cmd` shim; the args are then already quoted for cmd.exe.
    #[serde(default)]
    pub shell: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_file: Option<String>,
}

/// How one installer run ended.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RunOutcome {
    Succeeded,
    Cancelled,
    #[serde(rename_all = "camelCase")]
    Failed {
        reason: FailedBy,
        exit_code: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FailedBy {
    Exit,
    Spawn,
}

#[derive(Debug)]
pub struct Ran {
    pub outcome: RunOutcome,
    /// The output's last [`OUTPUT_TAIL`] UTF-16 units, colors kept.
    #[cfg(test)]
    pub output: String,
}

/// How the supervisor starts: this binary with `--supervise`, or a test's stand-in.
pub struct Supervisor {
    pub file: PathBuf,
    pub args: Vec<String>,
}

impl Supervisor {
    pub fn this_binary() -> Supervisor {
        Supervisor {
            file: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("momo-core")),
            args: vec!["--supervise".to_owned()],
        }
    }
}

pub struct Runner {
    supervisor: Supervisor,
    /// One installer at a time: held by the task that owns the supervisor until it exited.
    slot: Arc<Semaphore>,
}

/// Appends `chunk` to `tail` and keeps its last `OUTPUT_TAIL` UTF-16 units (`(tail + chunk).slice(-N)`).
pub fn push_tail(tail: &mut String, chunk: &str) {
    append(tail, chunk, OUTPUT_TAIL);
}

fn append(tail: &mut String, chunk: &str, limit: usize) {
    tail.push_str(chunk);
    let mut units: usize = tail.chars().map(char::len_utf16).sum();
    let mut cut = 0;
    for c in tail.chars() {
        if units <= limit {
            break;
        }
        units -= c.len_utf16();
        cut += c.len_utf8();
    }
    tail.drain(..cut);
}

impl Runner {
    pub fn new(supervisor: Supervisor) -> Runner {
        Runner {
            supervisor,
            slot: Arc::new(Semaphore::new(1)),
        }
    }

    /// Both installers and memory own the stdin they receive from this launch. Dropping
    /// either future, even before it receives stdin, closes the supervisor's stop pipe.
    async fn start(
        &self,
        spec_json: String,
        env: &BTreeMap<String, String>,
        cwd: Option<&str>,
    ) -> Result<Running, String> {
        let Ok(slot) = Arc::clone(&self.slot).acquire_owned().await else {
            return Err("the runner closed".to_owned());
        };
        let mut env = env.clone();
        env.insert(SPEC_ENV.to_owned(), spec_json);
        let mut command = Command::new(&self.supervisor.file);
        command
            .args(&self.supervisor.args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::run::Runner::apply_environment(&env, &mut command);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        #[cfg(unix)]
        crate::sys::own_group(command.as_std_mut());
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let (chunks, read) = mpsc::unbounded_channel::<String>();
        let (started, start) = oneshot::channel();
        let (exit, exited) = oneshot::channel();
        let outside = crate::tools::spawn::Outside::enter();
        // Owns the supervisor and the slot until it exited, also when the step that started it is dropped: a step
        // dropped while the supervisor starts drops the stdin it is handed, which ends the supervisor.
        tokio::spawn(async move {
            let _outside = outside;
            let mut child = match off_hub(move || command.spawn()).await {
                Ok(child) => child,
                Err(error) => {
                    let _ = started.send(Err(error.to_string()));
                    return;
                }
            };
            let pipes = [
                child
                    .stdout
                    .take()
                    .map(|pipe| forward(pipe, chunks.clone())),
                child
                    .stderr
                    .take()
                    .map(|pipe| forward(pipe, chunks.clone())),
            ];
            drop(chunks);
            let _ = started.send(Ok(child.stdin.take()));
            let status = child.wait().await;
            let drained = tokio::time::Instant::now() + DRAIN;
            for mut pipe in pipes.into_iter().flatten() {
                if tokio::time::timeout_at(drained, &mut pipe).await.is_err() {
                    pipe.abort();
                }
            }
            drop(slot);
            let _ = exit.send(status.ok().and_then(|status| status.code()));
        });
        Ok(Running {
            start,
            read,
            exited,
        })
    }

    /// Runs `spec` with exactly `env` (in `cwd`) under the supervisor, once no other installer runs. `output` hears
    /// each chunk as it comes.
    pub async fn run(
        &self,
        ctx: &Ctx,
        spec: &SpawnSpec,
        env: &BTreeMap<String, String>,
        cwd: Option<&str>,
        output: &mut dyn FnMut(&str),
    ) -> Ran {
        let failed = |detail: String| Ran {
            outcome: RunOutcome::Failed {
                reason: FailedBy::Spawn,
                exit_code: None,
                detail: Some(detail),
            },
            #[cfg(test)]
            output: String::new(),
        };
        let spec = match serde_json::to_string(spec) {
            Ok(json) => json,
            Err(error) => return failed(error.to_string()),
        };
        let Running {
            start,
            mut read,
            exited,
        } = match self.start(spec, env, cwd).await {
            Ok(running) => running,
            Err(detail) => return failed(detail),
        };
        // Stopping closes the supervisor's stdin; once the run ended there is nothing left to close. A stop while the
        // supervisor starts leaves the stdin it is handed unkept, which closes it.
        let stdin = Rc::new(RefCell::new(None));
        let starting = Rc::new(std::cell::Cell::new(true));
        let stopped = Rc::new(std::cell::Cell::new(false));
        ctx.on_stop({
            let (stdin, starting, stopped) =
                (Rc::clone(&stdin), Rc::clone(&starting), Rc::clone(&stopped));
            move || {
                let live = starting.get() || stdin.borrow_mut().take().is_some();
                stopped.set(stopped.get() || live);
                live
            }
        });
        let handed = start.await;
        starting.set(false);
        match handed {
            Ok(Ok(pipe)) if !stopped.get() => *stdin.borrow_mut() = pipe,
            Ok(Ok(_)) => {}
            Ok(Err(detail)) => return failed(detail),
            Err(_) => return failed("the supervisor did not start".to_owned()),
        }
        let mut tail = String::new();
        while let Some(chunk) = read.recv().await {
            push_tail(&mut tail, &chunk);
            output(&chunk);
        }
        let code = exited.await.ok().flatten();
        stdin.borrow_mut().take();
        let outcome = if stopped.get() {
            RunOutcome::Cancelled
        } else {
            match code {
                Some(0) => RunOutcome::Succeeded,
                Some(NOT_STARTED) => RunOutcome::Failed {
                    reason: FailedBy::Spawn,
                    exit_code: code,
                    detail: Some(last_line(&tail).unwrap_or_default()),
                },
                _ => RunOutcome::Failed {
                    reason: FailedBy::Exit,
                    exit_code: code,
                    detail: last_line(&tail),
                },
            }
        };
        Ran {
            outcome,
            #[cfg(test)]
            output: tail,
        }
    }
}

struct Running {
    start: oneshot::Receiver<Result<Option<tokio::process::ChildStdin>, String>>,
    read: mpsc::UnboundedReceiver<String>,
    exited: oneshot::Receiver<Option<i32>>,
}

/// The Bun launcher calls CreateProcessW directly. Its argument list is read by
/// the C runtime, including doubled backslashes before a quote or a closing quote.
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains(char::is_whitespace) && !arg.contains('"') {
        return arg.to_owned();
    }
    let mut quoted = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '"' {
            quoted.extend(std::iter::repeat_n('\\', slashes + 1));
        }
        quoted.push(c);
        slashes = if c == '\\' { slashes + 1 } else { 0 };
    }
    quoted.extend(std::iter::repeat_n('\\', slashes));
    quoted.push('"');
    quoted
}

/// Reuse setup/supervisor.ts's explicit handle list launcher. The service host
/// must inherit only NUL and the log, including when a .cmd shim runs setup.
fn isolated_windows(
    spec: &SpawnSpec,
    env: &mut BTreeMap<String, String>,
    bun: &str,
    launcher: &str,
    log: &std::path::Path,
) -> Value {
    let argv = std::iter::once(&spec.file).chain(&spec.args);
    let (application, line) = if spec.shell {
        let root = ["SystemRoot", "SYSTEMROOT", "windir"]
            .iter()
            .find_map(|key| env.get(*key).filter(|s| !s.is_empty()))
            .map_or(r"C:\Windows", String::as_str);
        let application = format!(r"{}\System32\cmd.exe", root.trim_end_matches(['\\', '/']));
        let command = argv.map(String::as_str).collect::<Vec<_>>().join(" ");
        (application, format!("cmd.exe /d /s /c \"{command}\""))
    } else {
        (
            spec.file.clone(),
            argv.map(|arg| quote_arg(arg)).collect::<Vec<_>>().join(" "),
        )
    };
    env.insert(
        "MOMO_ISOLATED".to_owned(),
        json!({"application":application,"commandLine":line,"log":log}).to_string(),
    );
    json!({"file":bun,"args":["-e",launcher],"shell":false,"isolated":true,"log":{"path":log,"redirect":false}})
}

/// Separate slot from the installers. Cancellation closes stdin and lets the
/// supervisor end the tree before the next memory command acquires the slot.
async fn memory_command(mut command: native::Command) -> Result<Value, String> {
    static RUNNER: std::sync::LazyLock<Runner> =
        std::sync::LazyLock::new(|| Runner::new(Supervisor::this_binary()));
    let spawn = super::spawn::spawn_spec(&command.bin, &command.args, crate::run::host_platform());
    let mut spec = json!(spawn);
    if command.isolated {
        let mut nonce = [0; 16];
        crate::sys::random(&mut nonce).map_err(|error| error.to_string())?;
        // Keep the UUID v4 filename disk care recognises after a crash.
        nonce[6] = (nonce[6] & 0x0f) | 0x40;
        nonce[8] = (nonce[8] & 0x3f) | 0x80;
        let id = momo_base::hex(&nonce);
        let log = std::env::temp_dir().join(format!(
            "momo-isolated-{}-{}-{}-{}-{}.log",
            &id[..8],
            &id[8..12],
            &id[12..16],
            &id[16..20],
            &id[20..],
        ));
        if cfg!(windows) {
            let launcher = command
                .isolated_launcher
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or("Memory setup requires the isolated launcher on Windows")?;
            let bun = memory_bun().await.ok_or("Bun was not found: on Windows Momo starts this command through it (setup installs Bun)")?;
            spec = isolated_windows(&spawn, &mut command.env, &bun, launcher, &log);
        } else {
            spec["log"] = json!({"path": log, "redirect": true});
        }
    }
    let Running {
        start,
        mut read,
        exited,
    } = RUNNER
        .start(spec.to_string(), &command.env, Some(&command.home))
        .await?;
    let _stdin = start
        .await
        .map_err(|_| "the supervisor did not start".to_owned())??;
    let mut output = String::new();
    while let Some(chunk) = read.recv().await {
        append(&mut output, &chunk, 16 * 1024);
    }
    let code = exited.await.ok().flatten();
    Ok(json!({"code": code, "output": output}))
}

async fn memory_bun() -> Option<String> {
    super::env::find_tool(vec!["bun.exe".into()], false, true).await
}

pub(crate) fn install_memory() {
    native::install(native::Natives {
        pref: crate::prefs::get,
        system_omp: || Box::pin(async { super::ipc::system_omp().await.map(|omp| omp.bin) }),
        set_pref: |file, key, value| crate::prefs::update(file, key, |_| Some(value)).map(drop),
        find_bun: || Box::pin(async { memory_bun().await.is_some() }),
        spawn_env: || {
            Box::pin(async {
                super::env::spawn_env_over(&crate::stock::desktop_env(), false).await
            })
        },
        run: |command| Box::pin(memory_command(command)),
    });
}

/// Passes a pipe's text on in chunks until it closes.
fn forward(
    mut pipe: impl AsyncRead + Unpin + Send + 'static,
    chunks: mpsc::UnboundedSender<String>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut buffer = vec![0; 8192];
        let mut pending = Vec::new();
        while let Ok(read) = pipe.read(&mut buffer).await {
            if read == 0 {
                break;
            }
            pending.extend_from_slice(&buffer[..read]);
            // A character split across reads waits for its rest, as node's `setEncoding("utf8")` decoder does.
            let whole = match std::str::from_utf8(&pending) {
                Ok(_) => pending.len(),
                Err(error) if error.error_len().is_none() => error.valid_up_to(),
                Err(_) => pending.len(),
            };
            let text = String::from_utf8_lossy(&pending[..whole]).into_owned();
            pending.drain(..whole);
            if !text.is_empty() && chunks.send(text).is_err() {
                break;
            }
        }
        if !pending.is_empty() {
            let _ = chunks.send(String::from_utf8_lossy(&pending).into_owned());
        }
    })
}

#[cfg(test)]
mod memory_tests {
    use super::*;

    #[test]
    fn isolated_windows_setup_runs_only_through_the_handle_list_launcher() {
        let mut env = BTreeMap::new();
        let spec = super::super::spawn::spawn_spec(
            r"C:\memory app\ai-memory.exe",
            &[
                "setup".into(),
                "a\"b".into(),
                "ends in \\".into(),
                String::new(),
            ],
            "win32",
        );
        let log = std::path::Path::new("isolated.log");
        let installed = isolated_windows(&spec, &mut env, "bun.exe", "launcher", log);
        assert_eq!(installed["file"], "bun.exe");
        assert_eq!(installed["args"], json!(["-e", "launcher"]));
        assert_eq!(installed["isolated"], true);
        assert_eq!(
            installed["log"],
            json!({"path":"isolated.log","redirect":false})
        );
        let detail: Value = serde_json::from_str(&env["MOMO_ISOLATED"]).unwrap();
        assert_eq!(detail["application"], spec.file);
        assert_eq!(detail["log"], "isolated.log");
        assert_eq!(
            detail["commandLine"],
            r#""C:\memory app\ai-memory.exe" setup "a\"b" "ends in \\" """#
        );

        let shim =
            super::super::spawn::spawn_spec(r"C:\a b\memory.cmd", &["setup".into()], "win32");
        assert!(shim.shell);
        isolated_windows(&shim, &mut env, "bun.exe", "launcher", log);
        let detail: Value = serde_json::from_str(&env["MOMO_ISOLATED"]).unwrap();
        assert_eq!(detail["application"], r"C:\Windows\System32\cmd.exe");
        assert_eq!(
            detail["commandLine"],
            format!("cmd.exe /d /s /c \"{} {}\"", shim.file, shim.args[0])
        );
    }
}
