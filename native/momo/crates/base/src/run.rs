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
//! waited for that already. A process in a lane (`run_in`, the git lanes of `git::run`) first waits for one of its
//! lane's [`Slots`], within its timeout and only while its request stands, and holds it until it exited.
//!
//! Nothing here holds a runtime worker or waits without a bound on what the process left behind: the process starts
//! on the blocking pool (a `CreateProcess` a virus scan holds takes seconds) and its timeout counts from before that
//! (one whose budget went before it could start starts none); its pipes are read at most [`DRAIN_GRACE`] past its
//! exit, since a grandchild that inherited them (a hook's background job, a remote or credential helper) may keep them
//! open for good, and what was not read then marks the output as not whole (`truncated`); on Windows the read or write
//! tokio still has in flight there on the blocking pool is cancelled, so neither its thread nor the pipe stays held.
//! On Windows the process starts suspended and runs once it is in a job of its own, so its whole tree ends with it
//! (else a bounded `taskkill /T` that never blocks a worker).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, OnceCell, Semaphore, watch};
use tokio::time::Instant;

use crate::fs::error::uv_code;
use crate::server::{Fault, Scope};

/// How long a process asked to end may ignore it before it is killed outright.
pub const KILL_GRACE: Duration = Duration::from_secs(2);
/// How long a process's pipes are still read once it exited: what it wrote before is in them already, and a process it
/// left behind holding them (a hook's background job) never holds the answer past this.
pub const DRAIN_GRACE: Duration = Duration::from_secs(2);
/// How long `taskkill /T` may take to end a Windows tree whose job could not be made before the process itself is
/// killed: a hung `taskkill` never stops the kill.
#[cfg(windows)]
const TASKKILL_BOUND: Duration = Duration::from_secs(5);
/// How often a pipe's read or write that is still in flight once its drain ended is cancelled again
/// ([`pipe_released`]): a cancel that comes before the blocking thread made its call finds nothing to cancel.
#[cfg(windows)]
const CANCEL_AGAIN: Duration = Duration::from_millis(20);
/// How long a pipe's call in flight is cancelled before it is left to itself.
#[cfg(windows)]
const CANCEL_BOUND: Duration = Duration::from_secs(1);
/// libuv's `windowsHide` with no inherited stdio: no console window for a console program.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The process's first thread waits until it is resumed: it joins its job before it runs.
#[cfg(any(windows, test))]
const CREATE_SUSPENDED: u32 = 0x0000_0004;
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
    /// The processes run below normal priority (Windows' `BELOW_NORMAL_PRIORITY_CLASS`, nice 10 on POSIX): reads a
    /// page polls in the background, which never compete with a build or the person's own work.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub below_normal: bool,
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
pub use momo_checks::GIT_SELECTOR_VARS;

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
#[derive(Clone)]
pub struct Output {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
    /// stdout is not all the process wrote: it passed the cap (and the process was asked to end), or something it left
    /// behind still held it [`DRAIN_GRACE`] after it exited, and the rest was never read.
    pub truncated: bool,
}

impl Output {
    /// stdout as node's `toString("utf8")` reads it.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// One timed-out attempt. Pipe reads overlap execution, so only the tail after
/// reaping the process counts towards drain_ms.
#[derive(Clone, Copy, Debug, Default)]
pub struct TimeoutTimes {
    pub queue_ms: u64,
    pub start_ms: u64,
    pub run_ms: u64,
    pub stop_ms: u64,
    pub drain_ms: u64,
}

/// What `Exec::run_kept` answers: the output, and whether the process ran past its timeout and was ended.
pub struct Ended {
    pub output: Output,
    pub timed_out: bool,
    times: TimeoutTimes,
}

impl Ended {
    /// A process whose timeout passed before it could start: it never ran.
    fn late(times: TimeoutTimes) -> Ended {
        Ended {
            output: Output {
                code: 1,
                stdout: Vec::new(),
                stderr: String::new(),
                truncated: false,
            },
            timed_out: true,
            times,
        }
    }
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

/// A bound on how many processes run at once (the git lanes of `git::run`). A process holds one slot from before it
/// starts until it exited and its pipes were read, also once its caller's future was dropped; on Windows each of those
/// pipes is read on the blocking pool, so the bound on processes bounds the threads they hold too. Waiters are served in
/// the order they came, so none waits behind later ones for good.
#[derive(Clone)]
pub struct Slots(Arc<Semaphore>);

impl Slots {
    pub fn new(count: usize) -> Slots {
        Slots(Arc::new(Semaphore::new(count)))
    }

    /// How many are free now.
    pub fn free(&self) -> usize {
        self.0.available_permits()
    }
}

/// The slots a process waits for ([`Exec::run_in`]), and what runs once it holds one, right before it starts.
#[derive(Clone, Copy)]
struct Lane<'a> {
    slots: &'a Slots,
    taken: &'a (dyn Fn() + Sync),
}

/// The processes of one request: main's runner, held to the request's scope. `tool` names the timeout's fault code
/// (`git_timeout`, `gh_timeout`).
pub struct Exec {
    runner: Runner,
    scope: Scope,
    tool: &'static str,
    /// A `spawnEnv` runner's whole environment, read at its first process ([`Exec::resolve`]).
    resolved: OnceCell<BTreeMap<String, String>>,
    pub(crate) first_timeout: OnceLock<TimeoutTimes>,
}

impl Exec {
    pub fn new(runner: Runner, scope: Scope, tool: &'static str) -> Exec {
        Exec {
            runner,
            scope,
            tool,
            first_timeout: OnceLock::new(),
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

    /// The same runner, with the environment it read already, held to another scope (a run several requests share).
    pub fn rescoped(&self, scope: Scope) -> Exec {
        Exec {
            runner: self.runner.clone(),
            scope,
            tool: self.tool,
            first_timeout: OnceLock::new(),
            resolved: OnceCell::new_with(self.resolved.get().cloned()),
        }
    }

    /// The runner main handed over.
    pub fn runner(&self) -> &Runner {
        &self.runner
    }

    /// The request the processes are held to.
    pub fn scope(&self) -> &Scope {
        &self.scope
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
        let ended = self.kept(cwd, args, opts, None).await?;
        self.answer(ended, args, opts)
    }

    /// `run` once one of `slots` is free: the process holds it from before it starts until it exited and its pipes were
    /// read, also once this call's future was dropped. The wait counts in the timeout (one whose budget went while it
    /// waited starts nothing and times out), a request cancelled while it waits starts nothing, and `taken` runs once
    /// the slot is held, right before the process starts.
    pub async fn run_in(
        &self,
        slots: &Slots,
        taken: &(dyn Fn() + Sync),
        cwd: &str,
        args: &[&str],
        opts: Opts<'_>,
    ) -> Result<Output, Fault> {
        let ended = self
            .kept(cwd, args, opts, Some(Lane { slots, taken }))
            .await?;
        self.answer(ended, args, opts)
    }

    /// `run`'s answer: the output, or the timeout's fault.
    fn answer(&self, ended: Ended, args: &[&str], opts: Opts<'_>) -> Result<Output, Fault> {
        if !ended.timed_out {
            return Ok(ended.output);
        }
        let _ = self.first_timeout.set(ended.times);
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
        self.kept(cwd, args, opts, None).await
    }

    /// `run_kept`, in a lane when it is given one ([`Exec::run_in`]).
    async fn kept(
        &self,
        cwd: &str,
        args: &[&str],
        opts: Opts<'_>,
        lane: Option<Lane<'_>>,
    ) -> Result<Ended, Fault> {
        if self.scope.cancelled() {
            return Err(Fault::cancelled());
        }
        let runner = &self.runner;
        let timeout_ms = opts.timeout_ms.unwrap_or(runner.timeout_ms);
        let max_bytes = opts.max_bytes.unwrap_or(runner.max_bytes);
        // The whole budget: reading the environment, waiting for its lane's slot and starting the process count in it.
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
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
        // Its lane's slot, waited for within its budget and given up with its request; held by the task below.
        let queued = Instant::now();
        let slot = match lane {
            None => None,
            Some(lane) => {
                let slot = tokio::select! {
                    biased;
                    () = self.scope.on_cancel() => return Err(Fault::cancelled()),
                    () = tokio::time::sleep_until(deadline) => return Ok(Ended::late(TimeoutTimes { queue_ms: queued.elapsed().as_millis() as u64, ..Default::default() })),
                    slot = Arc::clone(&lane.slots.0).acquire_owned() => slot
                        .map_err(|_| Fault::new("internal", "the process's lane was closed"))?,
                };
                (lane.taken)();
                Some(slot)
            }
        };
        let mut times = TimeoutTimes {
            queue_ms: queued.elapsed().as_millis() as u64,
            ..Default::default()
        };
        let launching = Instant::now();
        // A gh may be a shim chain (a version manager's script that starts the real gh): it leads a process group of
        // its own, so the end of its timeout or of its request reaches every process of the chain (Orca
        // `gh-exec-file.ts:193-210`). It leaves the core's group, which the owner kills when the core dies: a gh outlives a
        // crashed core only until its own request ends. git stays in the core's group (a clone can run for minutes).
        // A repository's formatter (`fs.formatRun`) is often such a chain too (`npx prettier`, a `.cmd` shim). On
        // Windows every process's tree ends with it (`Started::tree`): a git's remote helper or ssh too.
        #[cfg(unix)]
        let group = matches!(self.tool, "gh" | "format");
        #[cfg(unix)]
        if group {
            command.process_group(0);
        }
        let below_normal = runner.below_normal;
        let (bin, folder) = (runner.bin.clone(), cwd.to_owned());
        let input = opts.input.map(<[u8]>::to_vec);
        // Its own task, holding the request's scope until the process is reaped: the request answers only once it
        // exited, also when the future of this call is dropped (a sibling of a `try_join!` failed), and the timeout
        // ends the process then too.
        let scope = self.scope.clone();
        let work = tokio::spawn(async move {
            // The lane's slot goes with the process: once it exited and its pipes were read, or once nothing started.
            let _slot = slot;
            // `CreateProcess` (`fork`/`posix_spawn`) blocks, for seconds while a virus scan holds it: never on a
            // runtime worker. The cancel and the deadline are read again right before it, with no `await` between: a
            // request cancelled, or whose budget went on its environment or on waiting for the blocking pool, starts
            // nothing. The process it starts is supervised whatever became of the request meanwhile.
            let asked = scope.clone();
            let started = tokio::task::spawn_blocking(move || {
                start(command, below_normal, &asked, deadline)
                    .map_err(|error| spawn_fault(&bin, &folder, &error))
            })
            .await
            .map_err(|_| Fault::new("internal", "the process's start failed"))??;
            times.start_ms = launching.elapsed().as_millis() as u64;
            let started = match started {
                Start::Ran(started) => started,
                Start::Skipped if scope.cancelled() => return Err(Fault::cancelled()),
                Start::Skipped => return Ok(Ended::late(times)),
                #[cfg(windows)]
                Start::Stuck(mut child, fault) => {
                    // Killed before it ever ran; the request answers once it is gone.
                    let _ = child.wait().await;
                    return Err(fault);
                }
            };
            #[cfg(unix)]
            let started = Started { group, ..started };
            Ok::<_, Fault>(supervised(started, deadline, max_bytes, input, &scope, times).await)
        });
        match work.await {
            Ok(Ok(ended)) if ended.timed_out => Ok(ended),
            Ok(Ok(_)) if self.scope.cancelled() => Err(Fault::cancelled()),
            Ok(outcome) => outcome,
            Err(_) => Err(Fault::new("internal", "the process's supervisor failed")),
        }
    }
}

/// A process just started, with what ending it reaches besides itself.
struct Started {
    child: Child,
    /// POSIX: it leads a process group of its own, and every process of the group is ended with it.
    #[cfg(unix)]
    group: bool,
    /// Windows: the job it and everything it starts run in (none when the system refused one: `taskkill /T` then).
    #[cfg(windows)]
    tree: Option<crate::sys::ProcessTree>,
}

/// What starting a process came to.
enum Start {
    /// It runs.
    Ran(Started),
    /// Cancelled or out of time before a spawn attempt. No process started.
    Skipped,
    /// Windows: it was made but could not be let run (its thread was not resumed). It was killed before it ran a single
    /// instruction and is reaped before its request answers.
    #[cfg(windows)]
    Stuck(Child, Fault),
}

/// A denied Windows priority class can take the rest of the request's budget.
/// Check before each CreateProcess, including the retry at normal priority.
fn spawn_if_live<T>(
    scope: &Scope,
    deadline: Instant,
    spawn: impl FnOnce() -> std::io::Result<T>,
) -> std::io::Result<Option<T>> {
    if scope.cancelled() || Instant::now() >= deadline {
        return Ok(None);
    }
    spawn().map(Some)
}

#[cfg(any(windows, test))]
fn spawn_suspended<T>(
    scope: &Scope,
    deadline: Instant,
    below_normal: bool,
    mut spawn: impl FnMut(u32) -> std::io::Result<T>,
) -> std::io::Result<Option<T>> {
    crate::sys::spawn_windows(CREATE_SUSPENDED, below_normal, |flags| {
        spawn_if_live(scope, deadline, || spawn(flags))
    })
    .map(|(child, _)| child)
}

/// Starts `command` (on the blocking pool: the call blocks), below normal priority when asked. On Windows it starts
/// suspended and runs only once it is in a job of its own (as agentctl's sidecar `process.rs` starts an omp), so
/// nothing it starts, not even a shim's first helper, escapes the tree its end ends.
fn start(
    mut command: Command,
    below_normal: bool,
    scope: &Scope,
    deadline: Instant,
) -> std::io::Result<Start> {
    #[cfg(windows)]
    let child = spawn_suspended(scope, deadline, below_normal, |flags| {
        command.creation_flags(flags).spawn()
    })?;
    #[cfg(unix)]
    let child = spawn_if_live(scope, deadline, || {
        if below_normal {
            crate::sys::spawn_low_priority(&mut command, 0).map(|(child, _)| child)
        } else {
            command.spawn()
        }
    })?;
    let Some(child) = child else {
        return Ok(Start::Skipped);
    };
    #[cfg(windows)]
    {
        let mut child = child;
        // A job never kills on its own (`outliving`): what a git leaves running on purpose (its fsmonitor daemon)
        // stays once it exited; only an end (its timeout, its cancel, its cap) ends the tree. A job the system refuses
        // leaves the tree to `taskkill /T`.
        let tree = child
            .raw_handle()
            .and_then(|process| crate::sys::ProcessTree::outliving(process).ok());
        let resumed = child
            .id()
            .ok_or_else(|| std::io::Error::other("the process has no id"))
            .and_then(crate::sys::resume_process);
        if let Err(error) = resumed {
            if let Some(tree) = &tree {
                tree.end();
            }
            let _ = child.start_kill();
            let program = command
                .as_std()
                .get_program()
                .to_string_lossy()
                .into_owned();
            let fault = Fault::new(
                "spawn_failed",
                format!("spawn {program}: it could not be let run: {error}"),
            );
            return Ok(Start::Stuck(child, fault));
        }
        Ok(Start::Ran(Started { child, tree }))
    }
    #[cfg(unix)]
    Ok(Start::Ran(Started {
        child,
        group: false,
    }))
}

/// Runs a started process to its end: reads its output (stdout up to `max_bytes`, which asks it to end), feeds it
/// `input`, and ends it at `deadline` or once its request is cancelled. Answers once it exited and its pipes closed, or
/// [`DRAIN_GRACE`] after it exited, whichever comes first.
async fn supervised(
    mut started: Started,
    deadline: Instant,
    max_bytes: usize,
    input: Option<Vec<u8>>,
    scope: &Scope,
    mut times: TimeoutTimes,
) -> Ended {
    let running = Instant::now();
    let child = &mut started.child;
    let (stdout, stderr, stdin) = (child.stdout.take(), child.stderr.take(), child.stdin.take());
    let end = Notify::new();
    // stderr past its cap is dropped; nothing waits on this, so it never ends the process.
    let ignored = Notify::new();
    let (exited, drain) = watch::channel(false);
    let reaped = async {
        let reaped = supervise(&mut started, &end, scope, deadline).await;
        exited.send_replace(true);
        (reaped, Instant::now())
    };
    let ((stdout, truncated), (stderr, _), ((code, timed_out, stopping), reaped_at), ()) = tokio::join!(
        read_capped(stdout, max_bytes, &end, drain.clone()),
        read_capped(stderr, STDERR_KEPT, &ignored, drain.clone()),
        reaped,
        feed(stdin, input, drain.clone()),
    );
    if timed_out {
        times.run_ms = stopping.duration_since(running).as_millis() as u64;
        times.stop_ms = reaped_at.duration_since(stopping).as_millis() as u64;
        times.drain_ms = reaped_at.elapsed().as_millis() as u64;
    }
    Ended {
        times,
        output: Output {
            code,
            stdout,
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
            truncated,
        },
        timed_out,
    }
}

/// Resolves [`DRAIN_GRACE`] after the process exited (`exited` turned true, or its supervisor is gone).
async fn drained(mut exited: watch::Receiver<bool>) {
    let _ = exited.wait_for(|exited| *exited).await;
    tokio::time::sleep(DRAIN_GRACE).await;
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

/// A child's pipe. On Windows tokio reads and writes one with a synchronous `ReadFile`/`WriteFile` on the blocking
/// pool, which dropping the future never stops, so what is in flight past the drain is cancelled by its handle
/// ([`pipe_released`]).
#[cfg(windows)]
trait Pipe: std::os::windows::io::AsRawHandle {}
#[cfg(windows)]
impl<T: std::os::windows::io::AsRawHandle> Pipe for T {}
#[cfg(not(windows))]
trait Pipe {}
#[cfg(not(windows))]
impl<T> Pipe for T {}

/// Reads `pipe` to its end, or until [`DRAIN_GRACE`] after the process exited (`exited`), keeping its first `max`
/// bytes; past them it asks the process to end (`end`) and drains. The bool says whether bytes were dropped or never
/// read: past the cap, or past the drain's bound with the pipe still open.
async fn read_capped(
    pipe: Option<impl AsyncRead + Pipe + Unpin + Send>,
    max: usize,
    end: &Notify,
    exited: watch::Receiver<bool>,
) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut truncated = false;
    let Some(mut pipe) = pipe else {
        return (kept, truncated);
    };
    let reading = async {
        let mut chunk = vec![0; 64 * 1024];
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
    };
    // A read is cancel safe: what was read before the bound is kept.
    let ended = tokio::select! {
        () = reading => true,
        () = drained(exited) => false,
    };
    if !ended {
        // Something the process left behind holds the pipe: what it writes from now on is never read.
        truncated = true;
        #[cfg(windows)]
        pipe_released(&mut pipe, |pipe| {
            Box::pin(async move { pipe.read(&mut [0; 1024]).await.map(|_| ()) })
        })
        .await;
    }
    (kept, truncated)
}

/// Writes `input` to the process's stdin, then closes it. A process that exits before reading all of it closes the
/// pipe: its exit code says so, not this write (`execBin` ignored the pipe's error too). A process it left behind that
/// holds the pipe and never reads stops the write [`DRAIN_GRACE`] after it exited. The flush waits for the last write
/// (on Windows tokio hands it to the blocking pool and answers at once), so none is left in flight once this returns.
async fn feed(
    stdin: Option<impl AsyncWrite + Pipe + Unpin + Send>,
    input: Option<Vec<u8>>,
    exited: watch::Receiver<bool>,
) {
    if let (Some(mut stdin), Some(input)) = (stdin, input) {
        let writing = async {
            let _ = stdin.write_all(&input).await;
            let _ = stdin.flush().await;
        };
        let ended = tokio::select! {
            () = writing => true,
            () = drained(exited) => false,
        };
        #[cfg(windows)]
        if !ended {
            pipe_released(&mut stdin, |stdin| Box::pin(stdin.flush())).await;
        }
        #[cfg(not(windows))]
        let _ = ended;
    }
}

/// Windows: cancels the read or write still in flight on `pipe` (`CancelIoEx` on its handle) until `settled`, which
/// waits for that call, saw it return; again every [`CANCEL_AGAIN`], since a cancel that comes before the blocking
/// thread made its call finds nothing, at most [`CANCEL_BOUND`]. A call left waiting on a pipe a process left behind
/// (a hook's background job) would otherwise hold its blocking thread and the pipe's handle for good. Answers whether
/// the call returned.
#[cfg(windows)]
async fn pipe_released<P: Pipe + Send>(
    pipe: &mut P,
    mut settled: impl for<'a> FnMut(
        &'a mut P,
    )
        -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>>,
) -> bool {
    let until = Instant::now() + CANCEL_BOUND;
    loop {
        crate::sys::cancel_io(pipe.as_raw_handle());
        if tokio::time::timeout(CANCEL_AGAIN, settled(pipe))
            .await
            .is_ok()
        {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
    }
}

/// Waits for the process; once asked to end (`end`), past `deadline` or once its request is cancelled, sends it SIGTERM
/// and kills it after `KILL_GRACE`, with what it reaches (`Started`). Answers its exit code and whether the deadline
/// ended it.
async fn supervise(
    started: &mut Started,
    end: &Notify,
    scope: &Scope,
    deadline: Instant,
) -> (i32, bool, Instant) {
    let mut timed_out = false;
    let exited = tokio::select! {
        status = started.child.wait() => Some(status),
        () = end.notified() => None,
        () = scope.on_cancel() => None,
        () = tokio::time::sleep_until(deadline) => {
            timed_out = true;
            None
        }
    };
    let stopping = Instant::now();
    let status = match exited {
        Some(status) => status,
        None => {
            end_process(started, false).await;
            match tokio::time::timeout(KILL_GRACE, started.child.wait()).await {
                Ok(status) => status,
                Err(_) => {
                    end_process(started, true).await;
                    started.child.wait().await
                }
            }
        }
    };
    (
        status.ok().and_then(|status| status.code()).unwrap_or(1),
        timed_out,
        stopping,
    )
}

/// Asks the process to end (SIGTERM), or with `force` kills it; on POSIX with its group, every process of the group
/// too. On Windows (where both are `TerminateProcess`) its whole tree ends first: its job, else `taskkill /T` while the
/// process still names the tree's root, bounded by [`TASKKILL_BOUND`].
async fn end_process(started: &mut Started, force: bool) {
    let child = &mut started.child;
    #[cfg(unix)]
    if started.group
        && let Some(pid) = child.id()
    {
        crate::sys::signal_group(pid, force);
    }
    #[cfg(windows)]
    match &started.tree {
        Some(tree) => tree.end(),
        None => {
            if let Some(pid) = child.id() {
                end_tree(pid).await;
            }
        }
    }
    if force {
        let _ = child.start_kill();
    } else {
        terminate(child);
    }
}

/// `taskkill /pid <pid> /T /F`, started on the blocking pool and waited for at most [`TASKKILL_BOUND`]: one that hangs
/// is killed (`kill_on_drop`) and the caller goes on to kill the process itself.
#[cfg(windows)]
async fn end_tree(pid: u32) {
    let mut command = Command::new("taskkill");
    command
        .args(["/pid", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true);
    let ended = async {
        let mut taskkill = tokio::task::spawn_blocking(move || command.spawn())
            .await
            .ok()?
            .ok()?;
        taskkill.wait().await.ok()
    };
    let _ = tokio::time::timeout(TASKKILL_BOUND, ended).await;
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

    /// Hold a lane full until the test releases the permit.
    #[cfg(all(test, unix))]
    pub(crate) fn hold_slot(slots: &Slots) -> tokio::sync::OwnedSemaphorePermit {
        Arc::clone(&slots.0).try_acquire_owned().unwrap()
    }

    /// Give one request its own snapshot without replacing the process-wide spawn environment.
    #[cfg(all(test, unix))]
    pub(crate) fn resolve_with(exec: &Exec, env: BTreeMap<String, String>) {
        exec.resolved.set(env).unwrap();
    }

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
        assert!(ended.times.run_ms > 0);
        assert!(ended.times.stop_ms > 0);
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

    /// Whether `pid` (as a file of the test wrote it) still names a process.
    #[cfg(unix)]
    fn running(pid: &str) -> bool {
        std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    /// Ends what a test left running in the background.
    #[cfg(unix)]
    fn end(pid: &str) {
        let _ = std::process::Command::new("kill")
            .args(["-9", pid.trim()])
            .stderr(Stdio::null())
            .status();
    }

    /// A process that exits while a job it started in the background still holds its pipes (a hook's, a helper git
    /// left behind): the answer comes [`DRAIN_GRACE`] after it exited, with what it wrote, not when the job lets go.
    #[cfg(unix)]
    #[tokio::test]
    async fn answers_once_the_process_exited_although_its_background_job_holds_its_pipes() {
        let pid_file =
            std::env::temp_dir().join(format!("momo-core-held-pipes-{}", std::process::id()));
        let script = format!("sleep 300 & echo $! > '{}'; echo done", pid_file.display());
        let started = std::time::Instant::now();
        let (exec, args) = (
            exec(shell(60_000, 1024), Scope::detached()),
            [script.as_str()],
        );
        let run = exec.run("/", &args, Opts::default());
        let answer = tokio::time::timeout(Duration::from_secs(30), run).await;
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        end(&pid);
        let _ = std::fs::remove_file(&pid_file);
        let output = answer
            .expect("the answer waited for the background job")
            .unwrap();
        assert_eq!((output.code, output.text().as_str()), (0, "done\n"));
        assert!(
            output.truncated,
            "what the job may still write was never read, yet the output reads as whole"
        );
        assert!(
            started.elapsed() >= DRAIN_GRACE,
            "the pipes were not drained"
        );
    }

    /// Past its timeout, a process whose background job holds its pipes is ended, and the answer comes once it exited
    /// and the drain's bound passed.
    #[cfg(unix)]
    #[tokio::test]
    async fn ends_a_process_past_its_timeout_although_its_background_job_holds_its_pipes() {
        let pid_file =
            std::env::temp_dir().join(format!("momo-core-held-timeout-{}", std::process::id()));
        let script = format!(
            "sleep 300 & echo $! > '{}'; echo $$ >> '{}'; exec sleep 30",
            pid_file.display(),
            pid_file.display()
        );
        let (exec, args) = (
            exec(shell(1_000, 1024), Scope::detached()),
            [script.as_str()],
        );
        let run = exec.run("/", &args, Opts::default());
        let answer = tokio::time::timeout(Duration::from_secs(30), run).await;
        let pids = std::fs::read_to_string(&pid_file).unwrap();
        let (job, process) = pids.trim().split_once('\n').unwrap();
        end(job);
        let _ = std::fs::remove_file(&pid_file);
        let fault = answer
            .expect("the answer waited for the background job")
            .err()
            .unwrap();
        assert_eq!(fault.code, "git_timeout");
        assert!(
            !running(process),
            "the process outlived its timeout's fault"
        );
    }

    /// The timeout holds after the caller's future was dropped (a sibling of a `try_join!` failed): the process ends at
    /// its deadline, and the request's scope is let go once it exited.
    #[cfg(unix)]
    #[tokio::test]
    async fn ends_a_process_at_its_timeout_after_its_caller_went() {
        let pid_file =
            std::env::temp_dir().join(format!("momo-core-caller-went-{}", std::process::id()));
        let _ = std::fs::remove_file(&pid_file);
        let script = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
        let (scope, gone) = Scope::watched();
        let exec = exec(shell(1_000, 1024), scope);
        let args = [script.as_str()];
        let pid = {
            let run = exec.run("/", &args, Opts::default());
            tokio::pin!(run);
            loop {
                tokio::select! {
                    _ = &mut run => panic!("answered before the test dropped it"),
                    () = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
                if let Ok(text) = std::fs::read_to_string(&pid_file)
                    && !text.trim().is_empty()
                {
                    break text;
                }
            }
        };
        drop(exec);
        let ended = tokio::time::timeout(Duration::from_secs(20), gone.wait()).await;
        let alive = running(&pid);
        end(&pid);
        let _ = std::fs::remove_file(&pid_file);
        assert!(
            ended.is_ok(),
            "the request's scope was held past the timeout"
        );
        assert!(
            !alive,
            "the process outlived its timeout once its caller went"
        );
    }

    /// A below-normal runner's process runs at nice 10 (the class on Windows), never above this process's own.
    #[cfg(unix)]
    #[tokio::test]
    async fn runs_a_below_normal_runner_s_process_at_lower_priority() {
        let nice = async |below_normal: bool| {
            let mut runner = shell(10_000, 1024);
            runner.below_normal = below_normal;
            let output = exec(runner, Scope::detached())
                .run("/", &["ps -o nice= -p $$"], Opts::default())
                .await
                .unwrap();
            output.text().trim().parse::<i32>().unwrap()
        };
        let normal = nice(false).await;
        assert!(nice(true).await >= normal.max(10));
    }

    #[test]
    fn a_denied_priority_retries_only_while_the_request_is_live() {
        use std::io::ErrorKind::PermissionDenied;
        let scope = Scope::detached();
        let later = Instant::now() + Duration::from_secs(30);
        let mut attempts = Vec::new();
        let started = spawn_suspended(&scope, later, true, |flags| {
            attempts.push(flags);
            if attempts.len() == 1 {
                Err(PermissionDenied.into())
            } else {
                Ok(())
            }
        });
        assert_eq!(started.unwrap(), Some(()));
        // Both attempts stay suspended and hidden. Only the priority class changes.
        assert_eq!(attempts, [0x0800_4004, 0x0800_0004]);

        for cancel in [true, false] {
            let scope = Scope::detached();
            let deadline = if cancel {
                later
            } else {
                Instant::now() + Duration::from_millis(50)
            };
            let mut attempts = Vec::new();
            let started = spawn_suspended(&scope, deadline, true, |flags| {
                attempts.push(flags);
                if cancel {
                    scope.cancel();
                } else {
                    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                }
                Err::<(), _>(PermissionDenied.into())
            });
            assert_eq!(started.unwrap(), None);
            assert_eq!(attempts, [0x0800_4004]);
        }
    }

    /// A request whose budget went before its process could start (on its environment, on waiting for the blocking
    /// pool) starts none: it answers its timeout without trying.
    #[tokio::test]
    async fn starts_no_process_once_its_timeout_passed_before_it_could_start() {
        let runner = Runner {
            bin: "momo-no-such-program".into(),
            timeout_ms: 0,
            max_bytes: 1024,
            ..Default::default()
        };
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let late = exec(runner, Scope::detached());
        let ended = late
            .run_kept(&cwd, &["status"], Opts::default())
            .await
            .unwrap_or_else(|fault| panic!("it tried to start the process: {}", fault.message));
        assert!(ended.timed_out);
        assert!(ended.output.stdout.is_empty());
        let fault = late
            .run(&cwd, &["status"], Opts::default())
            .await
            .err()
            .unwrap();
        assert_eq!(fault.code, "git_timeout");
        #[cfg(unix)]
        {
            let marker =
                std::env::temp_dir().join(format!("momo-core-late-{}", std::process::id()));
            let script = format!("touch '{}'", marker.display());
            let ended = exec(shell(0, 1024), Scope::detached())
                .run_kept("/", &[script.as_str()], Opts::default())
                .await
                .unwrap();
            assert!(ended.timed_out);
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(
                !marker.exists(),
                "a request past its timeout started a process"
            );
        }
    }

    /// Windows: a process starts suspended and runs once it is in its job, below normal or not; what it starts runs in
    /// that job too.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_windows_process_runs_once_it_is_in_its_job() {
        for below_normal in [false, true] {
            let mut command = Command::new("cmd");
            command
                .args(["/d", "/c", "exit 7"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let started = tokio::task::spawn_blocking(move || {
                start(
                    command,
                    below_normal,
                    &Scope::detached(),
                    Instant::now() + Duration::from_secs(30),
                )
            })
            .await
            .unwrap()
            .unwrap();
            let Start::Ran(mut started) = started else {
                panic!("the process was not let run");
            };
            assert!(started.tree.is_some(), "the process is in no job");
            let status = tokio::time::timeout(Duration::from_secs(30), started.child.wait())
                .await
                .expect("the process never ran: still suspended")
                .unwrap();
            assert_eq!(status.code(), Some(7));
        }
    }

    /// Windows: a read left in flight on a pipe a process left behind holds (its blocking thread waits in `ReadFile`)
    /// is cancelled, so the thread and the pipe's handle are let go.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_read_in_flight_on_a_pipe_a_process_left_behind_holds_is_cancelled() {
        let mut child = Command::new("cmd")
            .args(["/d", "/c", "start /b ping -n 20 127.0.0.1 >nul"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        child.wait().await.unwrap();
        let mut chunk = [0; 1024];
        let waited =
            tokio::time::timeout(Duration::from_millis(300), stdout.read(&mut chunk)).await;
        assert!(waited.is_err(), "the pipe was not held");
        let released = pipe_released(&mut stdout, |pipe| {
            Box::pin(async move { pipe.read(&mut [0; 1024]).await.map(|_| ()) })
        })
        .await;
        assert!(released, "the read in flight was never cancelled");
    }

    /// Windows: a process that exits while what it started holds its stdout answers at the drain's bound with what it
    /// wrote, marked as not whole.
    #[cfg(windows)]
    #[tokio::test]
    async fn answers_once_a_windows_process_exited_although_what_it_started_holds_its_pipes() {
        let runner = Runner {
            bin: "cmd".into(),
            args: vec!["/d".into(), "/c".into()],
            env: std::env::vars().collect(),
            timeout_ms: 60_000,
            max_bytes: 1024,
            ..Default::default()
        };
        let run = exec(runner, Scope::detached());
        let args = ["start /b ping -n 20 127.0.0.1 >nul & echo done"];
        let answer = tokio::time::timeout(
            Duration::from_secs(15),
            run.run(
                &std::env::temp_dir().to_string_lossy(),
                &args,
                Opts::default(),
            ),
        )
        .await
        .expect("the answer waited for what the process started")
        .unwrap();
        assert_eq!(answer.text().trim(), "done");
        assert!(answer.truncated);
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

    /// A process waiting for its lane's slot starts nothing when its request is cancelled, and times out when its
    /// budget goes while it waits: the wait counts in the timeout. Neither takes the slot.
    #[tokio::test]
    async fn a_process_waiting_for_its_slot_starts_nothing_once_cancelled_or_out_of_time() {
        let runner = Runner {
            bin: "/no/such/program/here".into(),
            timeout_ms: 60_000,
            max_bytes: 1024,
            ..Default::default()
        };
        let full = Slots::new(0);
        let scope = Scope::detached();
        let taken = std::sync::atomic::AtomicBool::new(false);
        let mark = || taken.store(true, std::sync::atomic::Ordering::SeqCst);
        let waiter = exec(runner.clone(), scope.clone());
        let waiting = waiter.run_in(&full, &mark, "/", &["status"], Opts::default());
        let cancel = async {
            tokio::task::yield_now().await;
            scope.cancel();
        };
        let (answer, ()) = tokio::join!(waiting, cancel);
        assert_eq!(answer.err(), Some(Fault::cancelled()));

        let waiting = exec(runner, Scope::detached());
        let fault = waiting
            .run_in(
                &full,
                &mark,
                "/",
                &["status"],
                Opts {
                    timeout_ms: Some(20),
                    ..Opts::default()
                },
            )
            .await
            .err()
            .unwrap();
        assert_eq!(fault.code, "git_timeout");
        let times = waiting.first_timeout.get().unwrap();
        assert!(times.queue_ms > 0);
        assert_eq!((times.start_ms, times.run_ms, times.drain_ms), (0, 0, 0));
        assert!(!taken.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(full.free(), 0);
    }

    /// A process holds its slot until it exited, also once its caller's future was dropped; the next one waits for it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_process_holds_its_slot_until_it_exited_although_its_caller_went() {
        let dir = tempfile::tempdir().unwrap();
        let (started, release) = (dir.path().join("started"), dir.path().join("release"));
        let script = format!(
            "touch '{}'; while [ ! -e '{}' ]; do sleep 0.01; done",
            started.display(),
            release.display()
        );
        let slots = Slots::new(1);
        let runs = exec(shell(60_000, 1024), Scope::detached());
        {
            let args = [script.as_str()];
            let call = runs.run_in(&slots, &|| {}, "/", &args, Opts::default());
            tokio::pin!(call);
            let bound = std::time::Instant::now() + Duration::from_secs(30);
            while !started.exists() {
                assert!(
                    std::time::Instant::now() < bound,
                    "the process never started"
                );
                tokio::select! {
                    _ = &mut call => panic!("the process answered before it was released"),
                    () = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
        }
        // Its caller went: the process still runs and holds the slot.
        assert_eq!(slots.free(), 0);
        std::fs::write(&release, "").unwrap();
        let next = runs
            .run_in(&slots, &|| {}, "/", &["true"], Opts::default())
            .await
            .unwrap();
        assert_eq!(next.code, 0);
        assert_eq!(slots.free(), 1);
    }
}
