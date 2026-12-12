//! Running one child process: a git (`git`) or a gh (`gh`). Main decides how every one runs (`gitRunner` and
//! `ghRunner` in `src/main/local/git/exec.ts`): the binary, the arguments before the command's own, the whole
//! environment (the ambient repository selectors already dropped, `PATH` the login shell's, `GIT_OPTIONAL_LOCKS=0`), the
//! timeout and the output cap. A `spawnEnv` runner (git, gh, glab, a schedule's precheck shell) hands over only its own
//! variables: the core lays them over its spawn environment ([`set_spawn_env`], the `tools` hub's: managed tools, the
//! login shell's exports and PATH) once per request, as main's `runnerEnv` did, with the tool's defaults
//! (`envDefaults`) and dropped variables (`envUnset`). A command names only what `execBin`'s callers named: a longer timeout, another cap,
//! variables over the environment, bytes on stdin (`Opts`). This side spawns and supervises as `execBin` did: no shell,
//! stdin closed unless the command gives input (`patch-id`), stdout kept up to the cap (the process is then asked to
//! end), stderr up to 64 KiB, and a process past its timeout asked to end and killed 2 s later. A cancelled request
//! (`Scope`) starts no process, and the one it runs is ended the same way. Either way `run` returns once the process
//! exited, so what the request made for it (a body file, a scratch object store) outlives it; the request's answer
//! waited for that already.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Notify, OnceCell};

use crate::fs::error::uv_code;
use crate::server::{Fault, Scope};

/// How long a process asked to end may ignore it before it is killed outright.
pub const KILL_GRACE: Duration = Duration::from_secs(2);
/// stderr kept for messages.
const STDERR_KEPT: usize = 64 * 1024;

/// How a process runs, as main hands it over with every request.
#[derive(Clone, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Runner {
    pub bin: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub timeout_ms: u64,
    pub max_bytes: usize,
    /// `env` is the runner's own variables only: the process runs over the core's spawn environment
    /// ([`over_spawn_env`]), so main never asks for it per call (`gitRunner`, `ghRunner`, `glabRunner`, `shellRunner`).
    #[serde(default)]
    pub spawn_env: bool,
    /// A `spawnEnv` runner's variables the spawn environment keeps when it has them (gh's `GH_TELEMETRY`).
    #[serde(default)]
    pub env_defaults: BTreeMap<String, String>,
    /// Variables a `spawnEnv` runner's process never gets (glab's `LC_ALL`).
    #[serde(default)]
    pub env_unset: Vec<String>,
}

/// Where a `spawnEnv` runner's environment comes from: `momo-core` installs its `tools` hub's spawn environment at
/// start (`server::registry`). Unset, this process's own variables.
pub type SpawnEnv = fn() -> Pin<Box<dyn Future<Output = BTreeMap<String, String>> + Send>>;

static SPAWN_ENV: OnceLock<SpawnEnv> = OnceLock::new();

/// Installs the spawn environment's source (once; a later call keeps the first).
pub fn set_spawn_env(source: SpawnEnv) {
    let _ = SPAWN_ENV.set(source);
}

static SHELL_SPAWN_ENV: OnceLock<SpawnEnv> = OnceLock::new();

/// Installs the source of the spawn environment with the login shell's proxy variables (once; a later call keeps the
/// first): `momo-core` installs `tools.spawnEnvOver {includeProxy}`'s base (`server::registry`).
pub fn set_shell_spawn_env(source: SpawnEnv) {
    let _ = SHELL_SPAWN_ENV.set(source);
}

/// How a tool is found along a PATH: `momo-core` installs its `tools` hub's lookup at start (`server::registry`,
/// `tools::spawn::find_on_path`), which resolves a relative entry against main's working directory as main's
/// `findOnPath` did. Unset, [`crate::launch::find_on_path`] against this process's own.
pub type FindOnPath = fn(&[String], &str, &str, &[String]) -> Option<String>;

static FIND_ON_PATH: OnceLock<FindOnPath> = OnceLock::new();

/// Installs the PATH lookup (once; a later call keeps the first).
pub fn set_find_on_path(lookup: FindOnPath) {
    let _ = FIND_ON_PATH.set(lookup);
}

/// The first of `names` along `path_env` (each directory tries every name in order), then the first `extra` that
/// exists, by the installed lookup ([`set_find_on_path`]).
pub fn find_on_path(
    names: &[String],
    path_env: &str,
    platform: &str,
    extra: &[String],
) -> Option<String> {
    match FIND_ON_PATH.get() {
        Some(lookup) => lookup(names, path_env, platform, extra),
        None => crate::launch::find_on_path(
            names,
            path_env,
            platform,
            extra,
            &[],
            &crate::launch::Base {
                cwd: std::env::current_dir()
                    .map(|dir| dir.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                drives: BTreeMap::new(),
            },
        ),
    }
}

/// This host's platform as node names it (`process.platform`) for the lookups that take one.
pub fn host_platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

/// Git's variables that point a git at a repository other than the one its working folder is in
/// (`src/shared/git-env.ts`): an ambient one (a hook's, `git bisect run`'s) never reaches a spawn.
pub const GIT_SELECTOR_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_SUPER_PREFIX",
];

/// The spawn environment ([`set_spawn_env`]) without the ambient repository selectors.
pub async fn spawn_env_base() -> BTreeMap<String, String> {
    let env = match SPAWN_ENV.get() {
        Some(source) => source().await,
        None => std::env::vars().collect(),
    };
    without_selectors(env)
}

/// The spawn environment with the login shell's proxy variables ([`set_shell_spawn_env`]), without the ambient
/// repository selectors: what an omp tab starts over, applying Momo's proxy policy itself. Unset, [`spawn_env_base`].
pub async fn shell_spawn_env_base() -> BTreeMap<String, String> {
    match SHELL_SPAWN_ENV.get() {
        Some(source) => without_selectors(source().await),
        None => spawn_env_base().await,
    }
}

/// `env` without the ambient repository selectors ([`GIT_SELECTOR_VARS`], any case).
pub fn without_selectors(env: BTreeMap<String, String>) -> BTreeMap<String, String> {
    env.into_iter()
        .filter(|(key, _)| {
            !GIT_SELECTOR_VARS
                .iter()
                .any(|selector| key.eq_ignore_ascii_case(selector))
        })
        .collect()
}

/// `own` over [`spawn_env_base`], a host's test switches (`MOMO_TEST_*`) dropped (`withoutTestEnv`).
pub async fn over_spawn_env(own: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    over_env(spawn_env_base().await, own)
}

/// `own` over `base` (a spawn environment), the ambient repository selectors of `base` and a host's test switches
/// (`MOMO_TEST_*`) dropped: [`over_spawn_env`] over a base the caller computed (the core's with the login shell's
/// proxy variables, for an omp tab that applies Momo's proxy policy itself).
pub fn over_env(
    base: BTreeMap<String, String>,
    own: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut env = without_selectors(base);
    env.extend(own.iter().map(|(key, value)| (key.clone(), value.clone())));
    env.retain(|key, _| !is_test_switch(key));
    env
}

/// `basePath` plus the omp folder and Bun's bin folder (`ompPathEnv`).
pub fn omp_path_env(bin: &str, base: &str, bun_install: &str) -> String {
    omp_path_env_with(bin, base, bun_install, &[])
}

/// [`omp_path_env`] with `extra` folders after Bun's, each once: a folder a session's tools need that the login shell's
/// PATH may lack (ego-browser's).
pub fn omp_path_env_with(bin: &str, base: &str, bun_install: &str, extra: &[String]) -> String {
    use crate::fs::path::{DELIMITER, dirname, host_join};
    let mut entries: Vec<String> = base
        .split(DELIMITER)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect();
    for dir in [
        dirname(cfg!(windows), bin),
        host_join(&[bun_install, "bin"]),
    ]
    .into_iter()
    .chain(extra.iter().cloned())
    {
        if !entries.contains(&dir) {
            entries.push(dir);
        }
    }
    entries.join(&DELIMITER.to_string())
}

/// Bun's root in `env` (`bunInstallDir`): `BUN_INSTALL`, else `.bun` in the home folder.
pub fn bun_install_dir(env: &BTreeMap<String, String>) -> String {
    let named = |key: &str| env.get(key).filter(|value| !value.is_empty()).cloned();
    named("BUN_INSTALL").unwrap_or_else(|| {
        let home = named(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .or_else(|| std::env::home_dir().map(|dir| dir.to_string_lossy().into_owned()))
            .unwrap_or_default();
        crate::fs::path::host_join(&[&home, ".bun"])
    })
}

/// The environment an omp the core starts runs with (main's `ompRunEnv`, which read main's spawn PATH for it): `own`
/// (what main set since the core started, the call's own variables) over the spawn environment ([`spawn_env_base`]),
/// omp's folder and Bun's bin folder after that PATH, and OTLP telemetry off. Main never asks for the PATH first.
pub async fn omp_run_env(bin: &str, own: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = spawn_env_base().await;
    env.extend(own.iter().map(|(key, value)| (key.clone(), value.clone())));
    let path = omp_path_env(
        bin,
        env.get("PATH").map_or("", String::as_str),
        &bun_install_dir(&env),
    );
    env.insert("PATH".to_owned(), path);
    env.insert("OTEL_SDK_DISABLED".to_owned(), "true".to_owned());
    env
}

fn is_test_switch(key: &str) -> bool {
    key.as_bytes()
        .get(..10)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"MOMO_TEST_"))
}

/// What one process did: `code` 1 when a signal ended it, as node reports `null`.
pub struct Output {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
    /// stdout passed the cap and the process was asked to end.
    pub truncated: bool,
}

impl Output {
    /// stdout as node's `toString("utf8")` reads it.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// What `Exec::run_kept` answers: the output, and whether the process ran past its timeout and was ended.
pub struct Ended {
    pub output: Output,
    pub timed_out: bool,
}

/// What one process sets past the runner's own: its timeout, its output cap, variables over the environment, and the
/// bytes it reads on stdin (none: stdin is closed).
#[derive(Default, Clone, Copy)]
pub struct Opts<'a> {
    pub timeout_ms: Option<u64>,
    pub max_bytes: Option<usize>,
    pub env: &'a [(&'a str, &'a str)],
    pub input: Option<&'a [u8]>,
}

/// The processes of one request: main's runner, held to the request's scope. `tool` names the timeout's fault code
/// (`git_timeout`, `gh_timeout`).
pub struct Exec {
    runner: Runner,
    scope: Scope,
    tool: &'static str,
    /// A `spawnEnv` runner's whole environment, read at its first process ([`Exec::resolve`]).
    resolved: OnceCell<BTreeMap<String, String>>,
}

impl Exec {
    pub fn new(runner: Runner, scope: Scope, tool: &'static str) -> Exec {
        Exec {
            runner,
            scope,
            tool,
            resolved: OnceCell::new(),
        }
    }

    /// The environment the processes run with: a `spawnEnv` runner's laid over the spawn environment, read once.
    pub async fn resolve(&self) -> &BTreeMap<String, String> {
        if !self.runner.spawn_env {
            return &self.runner.env;
        }
        self.resolved
            .get_or_init(|| self.runner.spawn_environment())
            .await
    }

    /// The environment as far as it is known: a `spawnEnv` runner's own variables until [`Exec::resolve`] read the rest.
    fn known_env(&self) -> &BTreeMap<String, String> {
        self.resolved.get().unwrap_or(&self.runner.env)
    }

    /// A variable of the environment (the ambient repository selectors already dropped); a `spawnEnv` runner's
    /// spawn environment counts once [`Exec::resolve`] read it.
    pub fn env(&self, name: &str) -> Option<&str> {
        self.known_env().get(name).map(String::as_str)
    }

    /// `env` by a name in any case, as the program reads it on Windows ([`env_any_case`]).
    pub fn env_any_case(&self, name: &str) -> Option<&str> {
        env_any_case(self.known_env(), name)
    }

    /// Answers whatever the exit code; fails only when the process could not run, ran past its timeout or the request
    /// was cancelled.
    pub async fn run(&self, cwd: &str, args: &[&str], opts: Opts<'_>) -> Result<Output, Fault> {
        let ended = self.run_kept(cwd, args, opts).await?;
        if !ended.timed_out {
            return Ok(ended.output);
        }
        let runner = &self.runner;
        let timeout_ms = opts.timeout_ms.unwrap_or(runner.timeout_ms);
        // `execBin` names the process's first argument (`-c` for every git).
        let first = runner.args.first().map_or_else(
            || args.first().copied().unwrap_or(&runner.bin),
            String::as_str,
        );
        Err(Fault::new(
            Cow::Owned(format!("{}_timeout", self.tool)),
            format!("{first} timed out after {timeout_ms}ms"),
        ))
    }

    /// `run` for a process whose output counts although it ran past its timeout (`tailscale up --json` prints the
    /// sign-in link and then waits to be cut short): the timeout is an answer (`timed_out`) with the output kept up
    /// to then, given once the process was ended and exited, as `run`'s fault is. A cancelled request starts
    /// nothing and fails as in `run`.
    pub async fn run_kept(&self, cwd: &str, args: &[&str], opts: Opts<'_>) -> Result<Ended, Fault> {
        if self.scope.cancelled() {
            return Err(Fault::cancelled());
        }
        let runner = &self.runner;
        let timeout_ms = opts.timeout_ms.unwrap_or(runner.timeout_ms);
        let max_bytes = opts.max_bytes.unwrap_or(runner.max_bytes);
        let mut command = Command::new(&runner.bin);
        command
            .args(&runner.args)
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .stdin(if opts.input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        environment_over(self.resolve().await, opts.env, &mut command);
        #[cfg(windows)]
        {
            // libuv's `windowsHide` with no inherited stdio: no console window for a console program.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        // A gh may be a shim chain (a version manager's script that starts the real gh): it leads a process group of
        // its own, so the end of its timeout or of its request reaches every process of the chain (Orca
        // `gh-exec-file.ts:193-210`). It leaves the core's group, which the owner kills when the core dies: a gh outlives a
        // crashed core only until its own request ends. git stays in the core's group (a clone can run for minutes).
        // A repository's formatter (`fs.formatRun`) is often such a chain too (`npx prettier`, a `.cmd` shim): on
        // Windows its tree is ended with `taskkill /T`.
        #[cfg(unix)]
        let group = matches!(self.tool, "gh" | "format");
        #[cfg(unix)]
        if group {
            command.process_group(0);
        }
        #[cfg(windows)]
        let group = self.tool == "format";
        let mut child = command
            .spawn()
            .map_err(|error| spawn_fault(&runner.bin, cwd, &error))?;
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(Fault::new("internal", "the process's pipes were not open"));
        };
        let stdin = child.stdin.take();
        let input = opts.input.map(<[u8]>::to_vec);
        let end = Arc::new(Notify::new());
        let ending = Arc::clone(&end);
        // Its own task, holding the request's scope until the process is reaped: the request answers only once it
        // exited, also when the future of this call is dropped (a sibling of a `try_join!` failed).
        let scope = self.scope.clone();
        let mut work = tokio::spawn(async move {
            // stderr past its cap is dropped; nothing waits on this, so it never ends the process.
            let ignored = Notify::new();
            let ((stdout, truncated), (stderr, _), code, ()) = tokio::join!(
                read_capped(stdout, max_bytes, &ending),
                read_capped(stderr, STDERR_KEPT, &ignored),
                supervise(child, &ending, &scope, group),
                feed(stdin, input),
            );
            Output {
                code,
                stdout,
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
                truncated,
            }
        });
        // A process past its timeout is asked to end and waited for, here as for a request that fails on it.
        let (reaped, timed_out) =
            match tokio::time::timeout(Duration::from_millis(timeout_ms), &mut work).await {
                Ok(reaped) => (reaped, false),
                Err(_) => {
                    end.notify_one();
                    (work.await, true)
                }
            };
        match reaped {
            Ok(output) if timed_out => Ok(Ended { output, timed_out }),
            Ok(_) if self.scope.cancelled() => Err(Fault::cancelled()),
            Ok(output) => Ok(Ended { output, timed_out }),
            // The timeout counts whatever became of the supervisor.
            Err(_) if timed_out => Ok(Ended {
                output: Output {
                    code: 1,
                    stdout: Vec::new(),
                    stderr: String::new(),
                    truncated: false,
                },
                timed_out,
            }),
            Err(_) => Err(Fault::new("internal", "the process's supervisor failed")),
        }
    }
}

/// Host-only QA switches must not reach an agent or an interactive shell, including explicit overrides.
pub fn strip_test_env(cmd: &mut std::process::Command) {
    let keys: Vec<_> = std::env::vars_os()
        .map(|(key, _)| key)
        .chain(cmd.get_envs().map(|(key, _)| key.to_owned()))
        .filter(|key| {
            key.as_encoded_bytes()
                .get(..10)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"MOMO_TEST_"))
        })
        .collect();
    for key in keys {
        cmd.env_remove(key);
    }
}

/// A variable by a name in any case: Windows names are case-insensitive, and a spawn keeps the first spelling in
/// sorted order ([`Runner::apply_environment`]), which is the upper-case one when it is there.
pub fn env_any_case<'a>(env: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    env.get(name)
        .or_else(|| {
            env.iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
        })
        .map(String::as_str)
}

/// `env` with `extra` over it, set as node's spawn sets it.
fn environment_over(env: &BTreeMap<String, String>, extra: &[(&str, &str)], command: &mut Command) {
    let merged;
    let env = if extra.is_empty() {
        env
    } else {
        let mut env = env.clone();
        for (name, value) in extra {
            env.insert((*name).to_owned(), (*value).to_owned());
        }
        merged = env;
        &merged
    };
    Runner::apply_environment(env, command);
}

impl Runner {
    /// The environment main built with the command's own variables over it, set as node's spawn sets it.
    pub fn environment(&self, command: &mut Command, extra: &[(&str, &str)]) {
        environment_over(&self.env, extra, command);
    }

    /// The runner with its whole environment: a `spawnEnv` runner's own variables over the spawn environment.
    pub async fn resolved(mut self) -> Runner {
        if self.spawn_env {
            self.env = self.spawn_environment().await;
            self.spawn_env = false;
        }
        self
    }

    /// `env` over the spawn environment ([`over_spawn_env`]), then `envDefaults` where it has none and `envUnset`
    /// dropped.
    async fn spawn_environment(&self) -> BTreeMap<String, String> {
        let mut env = over_spawn_env(&self.env).await;
        for (key, value) in &self.env_defaults {
            env.entry(key.clone()).or_insert_with(|| value.clone());
        }
        env.retain(|key, _| !self.env_unset.contains(key));
        env
    }

    pub fn apply_environment(env: &BTreeMap<String, String>, command: &mut Command) {
        #[cfg(windows)]
        {
            // Windows names are case-insensitive and the main side's object can hold `Path` and `PATH`: node keeps
            // the first in sorted order (`PATH`), where a later `env` call would replace it.
            let mut seen = std::collections::HashSet::new();
            for (name, value) in env {
                if seen.insert(name.to_uppercase()) {
                    command.env(name, value);
                }
            }
        }
        #[cfg(not(windows))]
        command.envs(env);
    }
}

/// Reads `pipe` to its end, keeping its first `max` bytes; past them it asks the process to end (`end`) and drains.
/// The bool says whether bytes were dropped.
async fn read_capped(
    mut pipe: impl AsyncRead + Unpin,
    max: usize,
    end: &Notify,
) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    let mut truncated = false;
    loop {
        let read = match pipe.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        if truncated {
            continue;
        }
        let room = max - kept.len();
        if read > room {
            kept.extend_from_slice(&chunk[..room]);
            truncated = true;
            end.notify_one();
        } else {
            kept.extend_from_slice(&chunk[..read]);
        }
    }
    (kept, truncated)
}

/// Writes `input` to the process's stdin, then closes it. A process that exits before reading all of it closes the
/// pipe: its exit code says so, not this write (`execBin` ignored the pipe's error too).
async fn feed(stdin: Option<ChildStdin>, input: Option<Vec<u8>>) {
    if let (Some(mut stdin), Some(input)) = (stdin, input) {
        let _ = stdin.write_all(&input).await;
    }
}

/// Waits for the process; once asked to end (`end`, or its request cancelled), sends it SIGTERM and kills it after
/// `KILL_GRACE`; with `group`, every process of the group it leads.
async fn supervise(mut child: Child, end: &Notify, scope: &Scope, group: bool) -> i32 {
    let exited = tokio::select! {
        status = child.wait() => Some(status),
        () = end.notified() => None,
        () = scope.on_cancel() => None,
    };
    let status = match exited {
        Some(status) => status,
        None => {
            end_process(&mut child, group, false);
            match tokio::time::timeout(KILL_GRACE, child.wait()).await {
                Ok(status) => status,
                Err(_) => {
                    end_process(&mut child, group, true);
                    child.wait().await
                }
            }
        }
    };
    status.ok().and_then(|status| status.code()).unwrap_or(1)
}

/// Asks the process to end (SIGTERM), or with `force` kills it; with `group`, every process of its group too.
fn end_process(child: &mut Child, group: bool, force: bool) {
    #[cfg(unix)]
    if group && let Some(pid) = child.id() {
        crate::sys::signal_group(pid, force);
    }
    #[cfg(windows)]
    if group && let Some(pid) = child.id() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/pid", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    if force {
        let _ = child.start_kill();
    } else {
        terminate(child);
    }
}

/// A spawn that failed because its working folder is gone says so: the OS reports a missing `cwd` as the program's
/// own ENOENT (`spawn /…/git ENOENT`), which reads as a missing git.
fn spawn_fault(bin: &str, cwd: &str, error: &std::io::Error) -> Fault {
    let missing = match std::fs::metadata(cwd) {
        Ok(meta) => !meta.is_dir(),
        Err(e) => matches!(uv_code(&e), "ENOENT" | "ENOTDIR"),
    };
    if missing {
        return Fault::new(
            "spawn_failed",
            format!("working folder {cwd} does not exist"),
        );
    }
    Fault::new("spawn_failed", format!("spawn {bin} {}", uv_code(error)))
}

#[cfg(unix)]
pub fn terminate(child: &mut Child) {
    if let Some(pid) = child.id() {
        crate::sys::terminate(pid);
    }
}

/// node's `kill()` on Windows is TerminateProcess.
#[cfg(windows)]
pub fn terminate(child: &mut Child) {
    let _ = child.start_kill();
}

/// What other groups' tests use from this module's tests: built in every test shard (`build.rs`), unlike `tests`.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    #[cfg(unix)]
    use super::*;

    /// A runner of `/bin/sh -c`, so a test's script is the process.
    #[cfg(unix)]
    pub fn shell(timeout_ms: u64, max_bytes: usize) -> Runner {
        Runner {
            bin: "/bin/sh".into(),
            args: vec!["-c".into()],
            env: BTreeMap::new(),
            timeout_ms,
            max_bytes,
            ..Default::default()
        }
    }
}

/// Runs every future at once and answers their outputs in order (`Promise.all` of futures that never fail).
pub async fn join_all<F: std::future::Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut futures: Vec<std::pin::Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(|context| {
        let mut pending = false;
        for (future, output) in futures.iter_mut().zip(outputs.iter_mut()) {
            if output.is_none() {
                match future.as_mut().poll(context) {
                    std::task::Poll::Ready(value) => *output = Some(value),
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    outputs.into_iter().flatten().collect()
}

#[cfg(test)]
pub mod tests {
    #[cfg(unix)]
    use super::test_support::shell;
    use super::*;

    fn exec(runner: Runner, scope: Scope) -> Exec {
        Exec::new(runner, scope, "git")
    }

    #[test]
    fn own_variables_go_over_a_base_without_its_selectors_and_without_test_switches() {
        let pairs = |list: &[(&str, &str)]| -> BTreeMap<String, String> {
            list.iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        };
        let base = pairs(&[
            ("PATH", "/login/bin"),
            ("git_dir", "/elsewhere/.git"),
            ("HTTPS_PROXY", "http://shell:1"),
            ("MOMO_TEST_SWITCH", "1"),
            ("LANG", "C"),
        ]);
        let own = pairs(&[("LANG", "ko_KR.UTF-8"), ("Momo_Test_Own", "1")]);
        assert_eq!(
            over_env(base, &own),
            pairs(&[
                ("HTTPS_PROXY", "http://shell:1"),
                ("LANG", "ko_KR.UTF-8"),
                ("PATH", "/login/bin"),
            ])
        );
    }

    #[tokio::test]
    async fn an_omp_runs_over_the_spawn_environment_with_its_folders_last_on_path_and_telemetry_off()
     {
        use crate::fs::path::{DELIMITER, host_join};
        let root = std::env::temp_dir().join("momo-omp-run-env");
        let bin = root.join("bin").join("omp").to_string_lossy().into_owned();
        let bun = root.join("bun").to_string_lossy().into_owned();
        let own: BTreeMap<String, String> = [
            ("PATH", "/usr/bin"),
            ("BUN_INSTALL", bun.as_str()),
            ("OTEL_SDK_DISABLED", "false"),
            ("MOMO_OWN", "1"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
        let env = omp_run_env(&bin, &own).await;
        let path: Vec<&str> = env["PATH"].split(DELIMITER).collect();
        let omp_dir = root.join("bin").to_string_lossy().into_owned();
        assert_eq!(
            path,
            [
                "/usr/bin",
                omp_dir.as_str(),
                host_join(&[&bun, "bin"]).as_str()
            ]
        );
        assert_eq!(env["OTEL_SDK_DISABLED"], "true");
        assert_eq!(env["MOMO_OWN"], "1");
        // Nothing of its own: the spawn environment's PATH, omp's folder after it once.
        let env = omp_run_env(&bin, &BTreeMap::new()).await;
        let entries: Vec<&str> = env["PATH"].split(DELIMITER).collect();
        assert_eq!(entries.iter().filter(|entry| **entry == omp_dir).count(), 1);
    }

    #[tokio::test]
    async fn a_missing_working_folder_is_named_not_blamed_on_the_program() {
        let gone = std::env::temp_dir().join(format!("momo-core-gone-{}", std::process::id()));
        let cwd = gone.to_string_lossy().into_owned();
        let runner = Runner {
            bin: std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            timeout_ms: 1_000,
            max_bytes: 1024,
            ..Default::default()
        };
        let fault = exec(runner, Scope::detached())
            .run(&cwd, &["--version"], Opts::default())
            .await
            .err()
            .unwrap();
        assert_eq!(fault.code, "spawn_failed");
        assert_eq!(
            fault.message,
            format!("working folder {cwd} does not exist")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ends_a_process_past_its_timeout_names_its_first_argument_and_returns_once_it_exited() {
        let pid_file =
            std::env::temp_dir().join(format!("momo-core-timeout-{}", std::process::id()));
        let script = format!(
            "trap '' TERM; echo $$ > '{}'; exec sleep 30",
            pid_file.display()
        );
        let started = std::time::Instant::now();
        let fault = exec(shell(300, 1024), Scope::detached())
            .run("/", &[script.as_str()], Opts::default())
            .await
            .err()
            .unwrap();
        assert_eq!(fault.message, "-c timed out after 300ms");
        assert_eq!(fault.code, "git_timeout");
        assert!(started.elapsed() >= KILL_GRACE, "returned before the kill");
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let alive = std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "the process outlived its timeout's fault");
        let _ = std::fs::remove_file(pid_file);
    }

    /// A gh past its timeout takes what it started with it: a shim's real gh is in the shim's process group.
    #[cfg(unix)]
    #[tokio::test]
    async fn ends_a_gh_s_whole_chain_past_its_timeout() {
        let pid_file =
            std::env::temp_dir().join(format!("momo-core-gh-chain-{}", std::process::id()));
        let _ = std::fs::remove_file(&pid_file);
        let script = format!("sleep 30 & echo $! > '{}'; wait", pid_file.display());
        let fault = Exec::new(shell(300, 1024), Scope::detached(), "gh")
            .run("/", &[script.as_str()], Opts::default())
            .await
            .err()
            .unwrap();
        assert_eq!(fault.code, "gh_timeout");
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let mut alive = true;
        for _ in 0..50 {
            alive = std::process::Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success();
            if !alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!alive, "the shim's child outlived the gh's timeout");
        let _ = std::fs::remove_file(pid_file);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn names_the_command_s_first_argument_when_the_runner_has_none() {
        let runner = Runner {
            bin: "/bin/sleep".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            timeout_ms: 100,
            max_bytes: 1024,
            ..Default::default()
        };
        let fault = Exec::new(runner, Scope::detached(), "gh")
            .run("/", &["30"], Opts::default())
            .await
            .err()
            .unwrap();
        assert_eq!(fault.message, "30 timed out after 100ms");
        assert_eq!(fault.code, "gh_timeout");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn keeps_stdout_to_its_cap_and_ends_the_process() {
        let output = exec(shell(10_000, 5), Scope::detached())
            .run("/", &["printf 0123456789; exec sleep 30"], Opts::default())
            .await
            .unwrap();
        assert_eq!(output.stdout, b"01234");
        assert!(output.truncated);
        assert_eq!(output.code, 1);
    }

    /// More input than a pipe holds, read while the output is read (`patch-id`), and input a process never reads.
    #[cfg(unix)]
    #[tokio::test]
    async fn feeds_its_input_on_stdin_and_survives_a_process_that_reads_none() {
        let input = vec![b'x'; 1024 * 1024];
        let opts = Opts {
            input: Some(&input),
            ..Opts::default()
        };
        let exec = exec(shell(10_000, 2 * 1024 * 1024), Scope::detached());
        let output = exec.run("/", &["cat"], opts).await.unwrap();
        assert_eq!(output.stdout, input);
        let output = exec.run("/", &["exit 4"], opts).await.unwrap();
        assert_eq!(output.code, 4);
        let output = exec.run("/", &["wc -c"], Opts::default()).await.unwrap();
        assert_eq!(output.text().trim(), "0");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sets_only_the_environment_it_was_given_and_the_command_s_own_over_it() {
        let mut runner = shell(10_000, 1024);
        runner.env.insert("ONLY".into(), "this".into());
        runner.env.insert("MINE".into(), "runner".into());
        let exec = exec(runner, Scope::detached());
        let output = exec
            .run(
                "/",
                &["echo \"$ONLY-${CARGO_PKG_NAME:-none}-$MINE\""],
                Opts::default(),
            )
            .await
            .unwrap();
        assert_eq!(output.text(), "this-none-runner\n");
        let opts = Opts {
            timeout_ms: Some(5_000),
            env: &[("MINE", "command")],
            ..Opts::default()
        };
        let output = exec.run("/", &["echo \"$MINE\""], opts).await.unwrap();
        assert_eq!(output.text(), "command\n");
        assert!(!output.truncated);
    }

    /// A `spawnEnv` runner hands over only its own variables: the process runs over the spawn environment (here, with
    /// no source installed, this process's own: `HOME`), its own over it, test switches dropped. Not cargo's
    /// `CARGO_PKG_NAME`: a sharded CI run starts the test binary itself, without cargo's variables.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_spawn_env_runner_runs_over_the_spawn_environment() {
        let mut runner = shell(10_000, 1024);
        runner.spawn_env = true;
        runner.env.insert("MINE".into(), "runner".into());
        runner.env.insert("HOME".into(), "own".into());
        runner.env.insert("MOMO_TEST_SWITCH".into(), "on".into());
        let exec = exec(runner.clone(), Scope::detached());
        assert_eq!(exec.env("PATH"), None);
        let output = exec
            .run(
                "/",
                &["echo \"$MINE-$HOME-${MOMO_TEST_SWITCH:-none}-${PATH:+path}\""],
                Opts::default(),
            )
            .await
            .unwrap();
        assert_eq!(output.text(), "runner-own-none-path\n");
        assert!(exec.env("PATH").is_some());
        runner.env.remove("HOME");
        let resolved = runner.resolved().await;
        assert!(!resolved.spawn_env);
        assert_eq!(
            resolved.env.get("HOME"),
            Some(&std::env::var("HOME").expect("a Unix test process has HOME"))
        );
        assert!(!resolved.env.contains_key("MOMO_TEST_SWITCH"));
    }

    /// gh's and glab's rules over the spawn environment: a default only where no source set the variable (gh's
    /// `GH_TELEMETRY ??= "false"`), an unset variable gone whichever source set it (glab's `LC_ALL`).
    #[tokio::test]
    async fn a_spawn_env_runner_s_defaults_and_unset_variables_apply_over_every_source() {
        // Variables this process has on every OS (as it spells them: `Path` on Windows), not cargo's `CARGO_PKG_*`:
        // a sharded CI run starts the test binary itself, without cargo's variables.
        let process_var = |name: &str| {
            std::env::vars()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .unwrap_or_else(|| panic!("the test process has {name}"))
        };
        let (ambient, ambient_value) = process_var("PATH");
        let (gone, _) = process_var(if cfg!(windows) { "SystemRoot" } else { "HOME" });
        let mut runner = Runner {
            spawn_env: true,
            ..Runner::default()
        };
        runner.env.insert("LC_ALL".into(), "C".into());
        runner.env.insert("OWN".into(), "runner".into());
        runner.env_defaults.insert("OWN".into(), "default".into());
        runner
            .env_defaults
            .insert(ambient.clone(), "default".into());
        runner
            .env_defaults
            .insert("UNSET_ELSEWHERE".into(), "false".into());
        runner.env_unset.push("LC_ALL".into());
        runner.env_unset.push(gone.clone());
        let resolved = runner.resolved().await;
        let get = |name: &str| resolved.env.get(name).map(String::as_str);
        assert_eq!(get("OWN"), Some("runner"));
        assert_eq!(get(&ambient), Some(ambient_value.as_str()));
        assert_eq!(get("UNSET_ELSEWHERE"), Some("false"));
        assert_eq!(get("LC_ALL"), None);
        assert_eq!(get(&gone), None);
    }

    // Unix only: Rust's own program lookup on Windows refuses a missing program with no OS code (`UNKNOWN`).
    #[cfg(unix)]
    #[tokio::test]
    async fn reports_a_missing_program_as_node_does() {
        let runner = Runner {
            bin: "momo-no-such-program".into(),
            args: Vec::new(),
            env: std::env::vars().collect(),
            timeout_ms: 60_000,
            max_bytes: 1024,
            ..Default::default()
        };
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let fault = exec(runner, Scope::detached())
            .run(&cwd, &["status"], Opts::default())
            .await
            .err()
            .unwrap();
        assert_eq!(fault.message, "spawn momo-no-such-program ENOENT");
        assert_eq!(fault.code, "spawn_failed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn starts_no_process_once_its_request_was_cancelled() {
        let scope = Scope::detached();
        scope.cancel();
        let marker = std::env::temp_dir().join(format!("momo-core-started-{}", std::process::id()));
        let script = format!("touch '{}'", marker.display());
        let fault = exec(shell(10_000, 1024), scope)
            .run("/", &[script.as_str()], Opts::default())
            .await
            .err()
            .unwrap();
        assert_eq!(fault, Fault::cancelled());
        assert!(!marker.exists(), "a cancelled request started a process");
    }

    /// A process that ignores SIGTERM: a cancel sends it, the kill 2 s later ends it, and only then the caller hears.
    #[cfg(unix)]
    #[tokio::test]
    async fn ends_the_running_process_of_a_cancelled_request_and_answers_once_it_exited() {
        let pid_file =
            std::env::temp_dir().join(format!("momo-core-cancel-{}", std::process::id()));
        let script = format!(
            "trap '' TERM; echo $$ > '{}'; exec sleep 30",
            pid_file.display()
        );
        let scope = Scope::detached();
        let exec = exec(shell(60_000, 1024), scope.clone());
        let started = std::time::Instant::now();
        let args = [script.as_str()];
        let (outcome, pid) = tokio::join!(exec.run("/", &args, Opts::default()), async {
            loop {
                if let Ok(text) = std::fs::read_to_string(&pid_file)
                    && let Ok(pid) = text.trim().parse::<u32>()
                {
                    scope.cancel();
                    return pid;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        assert_eq!(outcome.err().unwrap(), Fault::cancelled());
        assert!(started.elapsed() >= KILL_GRACE, "answered before the kill");
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "the process outlived its answer");
        let _ = std::fs::remove_file(pid_file);
    }

    /// `tailscale up --json`: a process that prints and then waits is ended at its timeout, its output kept, and it
    /// is gone when the answer comes.
    #[cfg(unix)]
    #[tokio::test]
    async fn keeps_the_output_of_a_process_past_its_timeout_and_answers_once_it_exited() {
        let pid_file = std::env::temp_dir().join(format!("momo-core-kept-{}", std::process::id()));
        let script = format!(
            "trap '' TERM; echo $$ > '{}'; echo printed; exec sleep 30",
            pid_file.display()
        );
        let started = std::time::Instant::now();
        let ended = exec(shell(300, 1024), Scope::detached())
            .run_kept("/", &[script.as_str()], Opts::default())
            .await
            .unwrap_or_else(|fault| panic!("{}", fault.message));
        assert!(ended.timed_out);
        assert_eq!(ended.output.text(), "printed\n");
        assert!(started.elapsed() >= KILL_GRACE, "returned before the kill");
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let alive = std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "the process outlived its answer");
        let _ = std::fs::remove_file(pid_file);
        let quick = exec(shell(10_000, 1024), Scope::detached())
            .run_kept("/", &["echo done; exit 3"], Opts::default())
            .await
            .unwrap_or_else(|fault| panic!("{}", fault.message));
        assert!(!quick.timed_out);
        assert_eq!(
            (quick.output.code, quick.output.text()),
            (3, "done\n".into())
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_kept_starts_no_process_once_its_request_was_cancelled() {
        let scope = Scope::detached();
        scope.cancel();
        let marker =
            std::env::temp_dir().join(format!("momo-core-kept-started-{}", std::process::id()));
        let script = format!("touch '{}'", marker.display());
        let fault = exec(shell(10_000, 1024), scope)
            .run_kept("/", &[script.as_str()], Opts::default())
            .await
            .err()
            .unwrap();
        assert_eq!(fault, Fault::cancelled());
        assert!(!marker.exists(), "a cancelled request started a process");
    }
}
