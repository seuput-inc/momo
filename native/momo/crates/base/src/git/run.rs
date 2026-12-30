//! Running one git: the shared runner (`crate::run`) with git's own failure, `GitCommandError`'s message. Every git
//! here also keeps from waiting on a person (an ssh git gets `BatchMode=yes` unless the person's own ssh command says
//! otherwise) and steps over another git that holds a lock for a moment (a lock retried for the steps that can run
//! twice, a fetch's remote-ref race retried twice).
//!
//! The gits of the whole process share one [`Traffic`]. Each runs in the lane of its kind (reads, changes, the network)
//! and each lane bounds how many run at once, so a burst of reads never starts a git per call and never holds a commit,
//! a checkout or a fetch behind it. On Windows every git's two pipes are read on tokio's blocking pool: v0.18.13 ran 57
//! to 184 gits at once over 70 worktrees and 20 tabs, filled the pool's 512 threads, held 6.6 to 8.7 cores in the kernel
//! and stalled the core's main thread 9.2 s. A read that only reads ([`shared`]) joins the same read whose git has
//! not started yet, so a caller's answer always comes from a git that started after it asked. And `rev-parse` asked only
//! where the repository is ([`asks_where`]) is answered from what an earlier one said for a few seconds, while the
//! folders that answer depends on stay as they were ([`Layout`]) and no git here changed a repository's layout.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, watch};

use super::read::{self, Changes};
use crate::fs::order::js_trim;
use crate::run::{Exec, Opts, Output, Runner, Slots};
use crate::server::{Events, Fault, Scope};

/// The gits of one request: main's runner, held to the request's scope, in the process's [`Traffic`].
pub struct Git {
    exec: Exec,
    traffic: &'static Traffic,
    /// The runner's digest ([`Key`]), made at its first git that may be shared.
    runner_digest: OnceLock<String>,
    /// The shared diff listing whose first command must close it to later requests.
    listing: Option<Arc<Gate<DiffKey, Changes>>>,
}

/// `GitCommandError`: git's stderr, else `git <command> exited with code <n>`. Its code is no app code: main's
/// callers read the message, a mutation reports it as `git_failed`.
pub fn failure(args: &[&str], output: &Output) -> Fault {
    let stderr = js_trim(&output.stderr);
    let message = if stderr.is_empty() {
        format!(
            "git {} exited with code {}",
            args.first().unwrap_or(&""),
            output.code
        )
    } else {
        stderr.to_owned()
    };
    Fault::new("git_exit", message)
}

impl Git {
    pub fn new(runner: Runner, scope: Scope) -> Git {
        Git::in_traffic(runner, scope, &TRAFFIC)
    }

    fn in_traffic(runner: Runner, scope: Scope, traffic: &'static Traffic) -> Git {
        Git {
            exec: Exec::new(runner, scope, "git"),
            traffic,
            runner_digest: OnceLock::new(),
            listing: None,
        }
    }

    /// The same runner in the same traffic, held to another scope (a read several requests share).
    fn rescoped(&self, scope: Scope) -> Git {
        Git {
            exec: self.exec.rescoped(scope),
            traffic: self.traffic,
            runner_digest: self.runner_digest.clone(),
            listing: None,
        }
    }

    /// Only for the first, unshared command on a fresh Git (local config).
    pub fn first_timeout(&self) -> Option<crate::run::TimeoutTimes> {
        self.exec.first_timeout.get().copied()
    }

    pub(crate) fn scope(&self) -> &Scope {
        self.exec.scope()
    }

    /// A variable of the environment (a `spawnEnv` runner's spawn environment once its first git read it).
    pub fn env(&self, name: &str) -> Option<&str> {
        self.exec.env(name)
    }

    /// `gitRaw`: answers whatever git's exit code; fails only when git could not run, ran past its timeout or the
    /// request was cancelled.
    pub async fn raw(&self, cwd: &str, args: &[&str]) -> Result<Output, Fault> {
        self.go(cwd, args, Opts::default()).await
    }

    /// `gitRaw` with its own output cap.
    pub async fn capped(
        &self,
        cwd: &str,
        args: &[&str],
        max_bytes: usize,
    ) -> Result<Output, Fault> {
        let opts = Opts {
            max_bytes: Some(max_bytes),
            ..Opts::default()
        };
        self.go(cwd, args, opts).await
    }

    /// `git`: stdout as text; git's own failure is a fault with its stderr (`GitCommandError`'s message).
    pub async fn text(&self, cwd: &str, args: &[&str]) -> Result<String, Fault> {
        self.text_with(cwd, args, Opts::default()).await
    }

    /// `git` with its own settings.
    pub async fn text_with(
        &self,
        cwd: &str,
        args: &[&str],
        opts: Opts<'_>,
    ) -> Result<String, Fault> {
        let output = self.go(cwd, args, opts).await?;
        if output.code != 0 {
            return Err(failure(args, &output));
        }
        Ok(output.text())
    }

    pub async fn run(&self, cwd: &str, args: &[&str], opts: Opts<'_>) -> Result<Output, Fault> {
        self.go(cwd, args, opts).await
    }

    /// One git as its caller asked: a change in its lane, the path answers kept from before it no longer given
    /// ([`Moved`]); a read that only reads shared with the same read not started yet ([`Git::joined`]); a path answer
    /// kept a moment ([`Git::located`]).
    async fn go(&self, cwd: &str, args: &[&str], opts: Opts<'_>) -> Result<Output, Fault> {
        let at = command_at(args);
        let (command, rest) = at.map_or(("", &[][..]), |at| (args[at], &args[at + 1..]));
        let kind = kind(command, rest);
        let taken = || {
            if let Some(listing) = &self.listing {
                listing.taken(self.exec.scope());
            }
        };
        if kind != Kind::Read && !KEEPS_LAYOUT.contains(&command) {
            let _moved = Moved::now(self.traffic);
            return self.attempts(cwd, args, opts, kind, &taken).await;
        }
        if opts.input.is_some() || !shared(command, rest) {
            return self.attempts(cwd, args, opts, kind, &taken).await;
        }
        let key = self.key(cwd, args, opts).await;
        if at == Some(0) && asks_where(command, rest) {
            return self.located(cwd, key, kind).await;
        }
        self.joined(cwd, key, kind).await
    }

    /// One git as its caller asked, in `kind`'s lane, with the ssh policy of a git that may connect and the retries of
    /// a failure that another git caused; the answer is the last attempt's. `taken` runs as each of its gits takes its
    /// slot, right before it starts.
    async fn attempts(
        &self,
        cwd: &str,
        args: &[&str],
        opts: Opts<'_>,
        kind: Kind,
        taken: &(dyn Fn() + Sync),
    ) -> Result<Output, Fault> {
        let command = subcommand(args);
        let lane = self.traffic.lane(kind);
        let ssh = if OVER_NETWORK.contains(&command)
            && !opts.env.iter().any(|(name, _)| *name == "GIT_SSH_COMMAND")
        {
            self.ssh_command(cwd, lane, taken).await?
        } else {
            None
        };
        let mut env = opts.env.to_vec();
        if let Some(ssh) = &ssh {
            env.push(("GIT_SSH_COMMAND", ssh.as_str()));
        }
        let opts = Opts {
            timeout_ms: opts.timeout_ms,
            max_bytes: opts.max_bytes,
            env: &env,
            input: opts.input,
        };
        let lock_retries: &[u64] = if RETRIED_ON_LOCK.contains(&command) {
            &LOCK_RETRY_MS
        } else {
            &[]
        };
        let (mut locked, mut raced) = (0, 0);
        loop {
            let output = self.exec.run_in(lane, taken, cwd, args, opts).await?;
            if output.code == 0 {
                return Ok(output);
            }
            let wait = match lock_retries.get(locked) {
                Some(&ms) if is_lock_contention(&output.stderr) => {
                    locked += 1;
                    ms
                }
                _ if command == "fetch" && raced < 2 && is_remote_ref_race(&output.stderr) => {
                    raced += 1;
                    // Orca's 50-100 ms, then 150-200 ms: two fetches that raced should not race again in step.
                    let jitter = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |now| u64::from(now.subsec_nanos() % 50));
                    50 + (raced - 1) * 100 + jitter
                }
                _ => return Ok(output),
            };
            // No slot is held while it waits: the next attempt queues again.
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
    }

    /// The `GIT_SSH_COMMAND` that makes an ssh git fail instead of asking for a passphrase, a password or a new host
    /// key with nobody to answer (Orca `shared/git/commands/git-ssh-policy-env.ts:131-162`). The person's own ssh
    /// stays theirs: an exported `GIT_SSH` or a non-OpenSSH variant is left alone, and an exported `GIT_SSH_COMMAND`
    /// or `core.sshCommand` that is a plain `ssh` gets the option after its program word, a wrapper or anything a
    /// shell would expand is left as it is. None: run git as it is. The config it reads runs in the connecting git's
    /// own lane, so a burst of reads never holds a fetch or a push behind it.
    async fn ssh_command(
        &self,
        cwd: &str,
        lane: &Slots,
        taken: &(dyn Fn() + Sync),
    ) -> Result<Option<String>, Fault> {
        // The person's exports may be the login shell's (a `spawnEnv` runner's): read the whole environment first.
        self.exec.resolve().await;
        if self.env("GIT_SSH").is_some_and(|value| !value.is_empty()) {
            return Ok(None);
        }
        let (configured, variant) = match self
            .env("GIT_SSH_COMMAND")
            .filter(|value| !value.is_empty())
        {
            Some(own) => (own.to_owned(), None),
            None => {
                let output = self
                    .exec
                    .run_in(lane, taken, cwd, &SSH_CONFIG_READ, Opts::default())
                    .await?;
                // 1: neither is set; anything else but 0 is a config git could not read, so nothing is assumed.
                match output.code {
                    0 => ssh_config(&output.text()),
                    1 => (String::new(), None),
                    _ => return Ok(None),
                }
            }
        };
        let variant = self.env("GIT_SSH_VARIANT").map(str::to_owned).or(variant);
        if variant
            .is_some_and(|variant| !matches!(variant.to_ascii_lowercase().as_str(), "ssh" | "auto"))
        {
            return Ok(None);
        }
        if configured.is_empty() {
            return Ok(Some("ssh -o BatchMode=yes".to_owned()));
        }
        Ok(batch_mode(&configured))
    }

    /// What makes two gits the same: the runner, the folder, the arguments, the variables over the environment (as the
    /// spawn sets them: a later one wins), the timeout and the cap.
    async fn key(&self, cwd: &str, args: &[&str], opts: Opts<'_>) -> Key {
        let runner = self.exec.runner();
        let digest = self.runner_key().await;
        let env: BTreeMap<&str, &str> = opts.env.iter().copied().collect();
        Key {
            runner: digest.to_owned(),
            cwd: folder_key(cwd).to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            env: env
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect(),
            timeout_ms: opts.timeout_ms.unwrap_or(runner.timeout_ms),
            max_bytes: opts.max_bytes.unwrap_or(runner.max_bytes),
        }
    }

    /// Resolve a spawnEnv snapshot before comparing runners. The digest includes the binary, prefix, limits
    /// and the sorted environment the rescoped child actually inherits.
    async fn runner_key(&self) -> &str {
        let runner = self.exec.runner();
        let resolved = self.exec.resolve().await;
        self.runner_digest.get_or_init(|| {
            let snapshot = runner.spawn_env.then_some(resolved);
            let bytes = serde_json::to_vec(&(runner, snapshot)).expect("serializable git runner");
            crate::sha256_hex(&bytes)
        })
    }

    /// A read shared with every request that asks the same before its git starts ([`Flight`]).
    async fn joined(&self, cwd: &str, key: Key, kind: Kind) -> Result<Output, Fault> {
        self.join(&self.traffic.flights, key, None, |landing| {
            tokio::spawn(fly(
                self.rescoped(Scope::detached()),
                cwd.to_owned(),
                landing,
                kind,
            ));
        })
        .await
        .map(Arc::unwrap_or_clone)
    }

    /// Only an admitted `git.diff` call can share the listing. Each call still checks its own path and reads its
    /// own file. Bind the commands to the validated physical folder in case a link moves while waiting.
    pub(super) async fn diff_changes(
        &self,
        cwd: &str,
        against: Option<&str>,
        caller: &Events,
    ) -> Result<Arc<Changes>, Fault> {
        if self.exec.scope().cancelled() {
            return Err(Fault::cancelled());
        }
        let real = tokio::fs::canonicalize(cwd).await.ok();
        let Some(real) = real.filter(|path| path.to_str().is_some()) else {
            // Preserve the original Git fault if this caller's working directory cannot be resolved.
            return read::changes_for_diff(self, cwd, against)
                .await
                .map(Arc::new);
        };
        let key = DiffKey {
            runner: self.runner_key().await.to_owned(),
            cwd: crate::fs::disk::spelled(&real),
            against: against.map(str::to_owned),
        };
        self.join(&self.traffic.lists, key, Some(caller), |landing| {
            let (scope, gone) = Scope::watched();
            let mut git = self.rescoped(scope);
            git.listing = Some(Arc::clone(&landing.gate));
            tokio::spawn(async move {
                let gate = &landing.gate;
                let run = read::changes_for_diff(&git, &gate.key.cwd, gate.key.against.as_deref());
                let answer = gate.supervise(git.exec.scope(), run).await;
                // A failed sibling of a try_join! may have dropped a running command's future.
                drop(git);
                gone.wait().await;
                landing.finish(answer);
            });
        })
        .await
    }

    /// A queued command and a queued listing use the same cancellation and admission boundary.
    async fn join<K: Clone + Eq + Hash + 'static, T: 'static>(
        &self,
        flights: &'static Flights<K, T>,
        key: K,
        caller: Option<&Events>,
        launch: impl FnOnce(Landing<K, T>),
    ) -> Result<Arc<T>, Fault> {
        let scope = self.exec.scope();
        if scope.cancelled() {
            return Err(Fault::cancelled());
        }
        let (mut answer, _waiter) = {
            let mut queue = lock(flights);
            if let Some(caller) = caller
                && let Some(queued) = queue.get(&key)
                && !queued
                    .caller
                    .as_ref()
                    .is_some_and(|owner| owner.same_output(caller))
            {
                // A different connection runs privately. Its supervisor still owns its previous waiters.
                queue.remove(&key);
            }
            let flight = queue.entry(key.clone()).or_insert_with(|| {
                let flight = Arc::new(Flight {
                    caller: caller.cloned(),
                    holders: Mutex::new(Vec::new()),
                    departed: Notify::new(),
                    answer: watch::channel(None).0,
                });
                launch(Landing {
                    gate: Arc::new(Gate {
                        flights,
                        key,
                        flight: Arc::clone(&flight),
                        running: OnceLock::new(),
                    }),
                    answer: None,
                });
                flight
            });
            let waiter = Waiter {
                flight: Arc::clone(flight),
                holder: Arc::new(Holder {
                    scope: scope.clone(),
                    listing: self.listing.clone(),
                }),
            };
            lock(&flight.holders).push(Arc::clone(&waiter.holder));
            (flight.answer.subscribe(), waiter)
        };
        let shared = answer
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|answer| answer.clone());
        if scope.cancelled() {
            return Err(Fault::cancelled());
        }
        shared.unwrap_or_else(|| Err(Fault::new("internal", "the shared git's supervisor failed")))
    }

    /// `rev-parse` asked only where the repository is: the answer an earlier one gave while it is young, no git here
    /// moved a repository since ([`Moved`]) and the folders it depends on are as they were ([`Layout`]); else the shared
    /// read, kept when git answered and those folders did not change while it ran. A failure is never kept.
    async fn located(&self, cwd: &str, key: Key, kind: Kind) -> Result<Output, Fault> {
        if self.exec.scope().cancelled() {
            return Err(Fault::cancelled());
        }
        let folder = PathBuf::from(cwd);
        let before = if folder.is_absolute() {
            layout_of(folder.clone()).await
        } else {
            None
        };
        let Some(before) = before else {
            return self.joined(cwd, key, kind).await;
        };
        if let Some(output) = self.traffic.kept(&key, &before) {
            return Ok(output);
        }
        let generation = self.traffic.generation();
        let output = self.joined(cwd, key.clone(), kind).await?;
        if output.code == 0
            && !output.truncated
            && layout_of(folder).await.as_ref() == Some(&before)
        {
            self.traffic.keep(key, &output, before, generation);
        }
        Ok(output)
    }
}

/// A git's lane ([`Traffic`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A local git that only reads ([`reads_only`]).
    Read,
    /// Any other local git: a change, or a command not known to only read.
    Change,
    /// A git that may connect ([`OVER_NETWORK`]): its own lane, so a slow remote never holds a local git.
    Network,
}

/// The lane of a git.
fn kind(command: &str, rest: &[&str]) -> Kind {
    if OVER_NETWORK.contains(&command) {
        Kind::Network
    } else if reads_only(command, rest) {
        Kind::Read
    } else {
        Kind::Change
    }
}

/// Whether a local git only reads: a command that never writes, or one in a form that does not (a `branch --list`, not
/// a `branch -D`; a `diff`, not a `diff --output=<file>`). What is not known to only read counts as a change.
fn reads_only(command: &str, rest: &[&str]) -> bool {
    let has = |flags: &[&str]| rest.iter().any(|arg| flags.contains(arg));
    let writes_a_file = rest
        .iter()
        .any(|arg| *arg == "--output" || arg.starts_with("--output="));
    match command {
        // `git --version` and the like.
        "" | "status" | "rev-parse" | "rev-list" | "merge-base" | "for-each-ref" | "show-ref"
        | "cat-file" | "ls-files" | "ls-tree" | "blame" | "describe" | "name-rev"
        | "count-objects" | "check-ignore" | "check-attr" | "check-ref-format" | "var"
        | "version" | "grep" | "cherry" | "patch-id" | "verify-commit" | "verify-tag" => true,
        "diff" | "diff-tree" | "diff-index" | "diff-files" | "log" | "show" | "shortlog"
        | "range-diff" => !writes_a_file,
        "branch" => has(&["--list", "-l", "--show-current"]) && !has(&BRANCH_WRITES),
        "tag" => (rest.is_empty() || has(&["--list", "-l"])) && !has(&["-d", "--delete"]),
        "symbolic-ref" => {
            !has(&["-d", "--delete", "-m"])
                && rest.iter().filter(|arg| !arg.starts_with('-')).count() == 1
        }
        "reflog" => {
            !writes_a_file && matches!(rest.first(), None | Some(&("show" | "list" | "exists")))
        }
        "worktree" => rest.first() == Some(&"list"),
        "stash" => matches!(rest.first(), Some(&("list" | "show"))),
        "config" => {
            matches!(rest.first(), Some(&("get" | "list")))
                || has(&[
                    "--get",
                    "--get-all",
                    "--get-regexp",
                    "--get-urlmatch",
                    "--get-color",
                    "--get-colorbool",
                    "-l",
                    "--list",
                ])
        }
        "remote" => {
            rest.is_empty() || matches!(rest.first(), Some(&("-v" | "--verbose" | "get-url")))
        }
        _ => false,
    }
}

/// What makes a `branch` a change.
const BRANCH_WRITES: [&str; 18] = [
    "-d",
    "-D",
    "--delete",
    "-m",
    "-M",
    "--move",
    "-c",
    "-C",
    "--copy",
    "-f",
    "--force",
    "-u",
    "--set-upstream-to",
    "--unset-upstream",
    "--edit-description",
    "-t",
    "--track",
    "--no-track",
];

/// The gits that are not reads but never change which folder is a repository: they leave the kept path answers be.
const KEEPS_LAYOUT: [&str; 3] = ["fetch", "push", "ls-remote"];

/// Whether a read is shared with the same read ([`Flight`]): one that only reads, whose answer depends only on the
/// repository (or the remote) as its git finds it. Never one with input on stdin (`Git::go`).
fn shared(command: &str, rest: &[&str]) -> bool {
    match command {
        "ls-remote" => true,
        "rev-parse" | "symbolic-ref" | "status" | "diff" | "reflog" | "rev-list" | "merge-base"
        | "branch" | "for-each-ref" | "show-ref" | "log" => reads_only(command, rest),
        _ => false,
    }
}

/// `rev-parse` asked only where the repository is: its answer changes only with the folders' layout ([`Layout`]).
fn asks_where(command: &str, rest: &[&str]) -> bool {
    command == "rev-parse" && !rest.is_empty() && rest.iter().all(|arg| WHERE.contains(arg))
}

/// What `rev-parse` is asked where the repository is.
const WHERE: [&str; 8] = [
    "--show-toplevel",
    "--git-dir",
    "--absolute-git-dir",
    "--git-common-dir",
    "--path-format=absolute",
    "--path-format=relative",
    "--show-cdup",
    "--show-prefix",
];

/// How many gits of each kind run at once in the process, and how long a path answer is kept.
#[derive(Clone, Copy)]
struct Limits {
    reads: usize,
    changes: usize,
    network: usize,
    kept_for: Duration,
}

/// Windows starts a process slowly and reads its pipes on the blocking pool: six reads and two changes at once (eight
/// local gits, sixteen pipe threads), and four that wait on a remote.
#[cfg(windows)]
const LIMITS: Limits = Limits {
    reads: 6,
    changes: 2,
    network: 4,
    kept_for: PATH_KEPT_FOR,
};
/// macOS and Linux read pipes without a thread of their own; a git's start and its work still cost a core each.
#[cfg(not(windows))]
const LIMITS: Limits = Limits {
    reads: 8,
    changes: 4,
    network: 6,
    kept_for: PATH_KEPT_FOR,
};

/// How long a path answer is given again ([`Git::located`]): a poll's round over every worktree of every tab, not a
/// layout someone else changed through a folder this side never reads (`core.worktree` set by another process).
const PATH_KEPT_FOR: Duration = Duration::from_secs(10);
/// How many path answers are kept: past it the stale ones go, then the oldest.
const PATHS_KEPT: usize = 512;

/// Every git of this process: the lanes that bound how many run at once, the shared reads others may still join, and
/// the path answers kept a moment.
struct Traffic {
    lanes: [Slots; 3],
    flights: Flights<Key, Output>,
    lists: Flights<DiffKey, Changes>,
    paths: Mutex<HashMap<Key, Kept>>,
    /// Counts the gits that may have changed which folder is a repository ([`Moved`]): a path answer from before the
    /// last one is not given again.
    generation: AtomicU64,
    kept_for: Duration,
}

static TRAFFIC: LazyLock<Traffic> = LazyLock::new(|| Traffic::new(LIMITS));

impl Traffic {
    fn new(limits: Limits) -> Traffic {
        Traffic {
            lanes: [
                Slots::new(limits.reads),
                Slots::new(limits.changes),
                Slots::new(limits.network),
            ],
            flights: Mutex::new(HashMap::new()),
            lists: Mutex::new(HashMap::new()),
            paths: Mutex::new(HashMap::new()),
            generation: AtomicU64::new(0),
            kept_for: limits.kept_for,
        }
    }

    fn lane(&self, kind: Kind) -> &Slots {
        &self.lanes[kind as usize]
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn moved(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// The path answer kept for `key`, while it is young, no git moved a repository since and its folders are `layout`.
    fn kept(&self, key: &Key, layout: &Layout) -> Option<Output> {
        let mut paths = lock(&self.paths);
        let kept = paths.get(key)?;
        if self.fresh(kept) && kept.layout == *layout {
            return Some(kept.output.clone());
        }
        paths.remove(key);
        None
    }

    /// Keeps a path answer whose git started at `generation`, unless a git moved a repository since.
    fn keep(&self, key: Key, output: &Output, layout: Layout, generation: u64) {
        let mut paths = lock(&self.paths);
        if generation != self.generation() {
            return;
        }
        if paths.len() >= PATHS_KEPT {
            paths.retain(|_, kept| self.fresh(kept));
        }
        if paths.len() >= PATHS_KEPT
            && let Some(oldest) = paths
                .iter()
                .min_by_key(|(_, kept)| kept.at)
                .map(|(key, _)| key.clone())
        {
            paths.remove(&oldest);
        }
        paths.insert(
            key,
            Kept {
                output: output.clone(),
                layout,
                generation,
                at: Instant::now(),
            },
        );
    }

    fn fresh(&self, kept: &Kept) -> bool {
        kept.generation == self.generation() && kept.at.elapsed() < self.kept_for
    }
}

/// What makes two gits the same ([`Git::key`]).
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    /// The SHA-256 of the runner: its binary, arguments, environment and limits.
    runner: String,
    cwd: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    timeout_ms: u64,
    max_bytes: usize,
}

/// A folder as a key: without the separators it may end with (`/repo/` is `/repo`), a root as it is.
fn folder_key(cwd: &str) -> &str {
    let trimmed = cwd.trim_end_matches(std::path::is_separator);
    if trimmed.is_empty() || trimmed.ends_with(':') {
        cwd
    } else {
        trimmed
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct DiffKey {
    runner: String,
    cwd: String,
    against: Option<String>,
}

type Flights<K, T> = Mutex<HashMap<K, Arc<Flight<T>>>>;

/// One queued read. Its answer belongs only to those who asked before its first git took a slot.
struct Flight<T> {
    caller: Option<Events>,
    holders: Mutex<Vec<Arc<Holder>>>,
    departed: Notify,
    answer: watch::Sender<Option<Result<Arc<T>, Fault>>>,
}

/// A command that contributes to a listing closes that listing's gate when it takes its slot, even when
/// the command itself was queued by another read.
struct Holder {
    scope: Scope,
    listing: Option<Arc<Gate<DiffKey, Changes>>>,
}

/// One call, even when several calls share the same request scope. Dropping a future does
/// not cancel its request, so wake the supervisor even if no cancel frame ever comes.
struct Waiter<T> {
    flight: Arc<Flight<T>>,
    holder: Arc<Holder>,
}

impl<T> Drop for Waiter<T> {
    fn drop(&mut self) {
        lock(&self.flight.holders).retain(|holder| !Arc::ptr_eq(holder, &self.holder));
        self.flight.departed.notify_one();
    }
}

struct Gate<K: 'static, T: 'static> {
    flights: &'static Flights<K, T>,
    key: K,
    flight: Arc<Flight<T>>,
    running: OnceLock<Vec<Arc<Holder>>>,
}

impl<K: Eq + Hash, T> Gate<K, T> {
    fn unlist(&self, flights: &mut HashMap<K, Arc<Flight<T>>>) {
        if flights
            .get(&self.key)
            .is_some_and(|listed| Arc::ptr_eq(listed, &self.flight))
        {
            flights.remove(&self.key);
        }
    }

    /// Recheck at the slot boundary in case the slot and the last cancellation became ready in the
    /// same poll. Retain every caller's scope until the command exits, even if its future is dropped.
    fn taken(&self, scope: &Scope) {
        if self.running.get().is_none() {
            self.unlist(&mut lock(self.flights));
        }
        let holders = lock(&self.flight.holders);
        for holder in holders.iter() {
            if let Some(listing) = &holder.listing {
                listing.taken(&holder.scope);
            }
        }
        if holders.iter().all(|holder| holder.scope.cancelled()) {
            scope.cancel();
        }
        self.running.get_or_init(|| holders.clone());
    }

    async fn supervise(
        &self,
        scope: &Scope,
        run: impl Future<Output = Result<T, Fault>>,
    ) -> Result<T, Fault> {
        tokio::pin!(run);
        tokio::select! {
            answer = &mut run => answer,
            () = self.everyone_left() => {
                scope.cancel();
                run.await
            }
        }
    }

    /// Wait for a live caller to leave, then check again under the same lock used to join.
    async fn everyone_left(&self) {
        loop {
            let holder = {
                let mut flights = lock(self.flights);
                let holders = lock(&self.flight.holders);
                let Some(holder) = holders.iter().find(|holder| !holder.scope.cancelled()) else {
                    self.unlist(&mut flights);
                    return;
                };
                Arc::clone(holder)
            };
            tokio::select! {
                () = holder.scope.on_cancel() => {}
                () = self.flight.departed.notified() => {}
            }
        }
    }
}

/// A shared read's end: leave the queue, answer every waiter and let go of their scopes.
struct Landing<K: Eq + Hash + 'static, T: 'static> {
    gate: Arc<Gate<K, T>>,
    answer: Option<Result<T, Fault>>,
}

impl<K: Eq + Hash, T> Landing<K, T> {
    fn finish(mut self, answer: Result<T, Fault>) {
        self.answer = Some(answer);
    }
}

impl<K: Eq + Hash, T> Drop for Landing<K, T> {
    fn drop(&mut self) {
        self.gate.unlist(&mut lock(self.gate.flights));
        let answer = self
            .answer
            .take()
            .unwrap_or_else(|| Err(Fault::new("internal", "the shared git's supervisor failed")));
        self.gate
            .flight
            .answer
            .send_replace(Some(answer.map(Arc::new)));
        lock(&self.gate.flight.holders).clear();
    }
}

/// Runs a shared read's git as its key says (the first caller's folder, arguments, variables, timeout and cap), held
/// to a scope of its own that is cancelled once every request that waits on it was.
async fn fly(git: Git, cwd: String, landing: Landing<Key, Output>, kind: Kind) {
    let gate = &landing.gate;
    let key = &gate.key;
    let args: Vec<&str> = key.args.iter().map(String::as_str).collect();
    let env: Vec<(&str, &str)> = key
        .env
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let opts = Opts {
        timeout_ms: Some(key.timeout_ms),
        max_bytes: Some(key.max_bytes),
        env: &env,
        input: None,
    };
    let scope = git.exec.scope();
    let taken = || gate.taken(scope);
    let run = git.attempts(&cwd, &args, opts, kind, &taken);
    let answer = gate.supervise(scope, run).await;
    landing.finish(answer);
}

/// A git that may change which folder is a repository (a `worktree add`, an `init`, a `submodule update`): a path
/// answer kept from before it, or from a read that ran beside it, is not given again. Counted as it starts and as its
/// call ends.
struct Moved(&'static Traffic);

impl Moved {
    fn now(traffic: &'static Traffic) -> Moved {
        traffic.moved();
        Moved(traffic)
    }
}

impl Drop for Moved {
    fn drop(&mut self) {
        self.0.moved();
    }
}

/// A path answer kept ([`Traffic::keep`]).
struct Kept {
    output: Output,
    layout: Layout,
    generation: u64,
    at: Instant,
}

/// What a path answer of a folder depends on: the nearest folder at or above it that holds a `.git` (resolved, so a
/// link pointed elsewhere counts as a change), and that `.git`: a folder, or a linked worktree's file and what it says
/// (its admin folder still there).
#[derive(Clone, PartialEq, Eq, Debug)]
struct Layout {
    folder: PathBuf,
    root: PathBuf,
    pointer: Option<Vec<u8>>,
}

/// A `.git` file longer than this is no worktree's pointer.
const POINTER_MAX: u64 = 4096;

/// The layout of `folder`; none when it is gone, when no folder above it holds a `.git` (outside a repository, a bare
/// one) or when what is there cannot be read: nothing is kept then.
fn layout(folder: &Path) -> Option<Layout> {
    // Git walks physical ancestors. A link can bypass a nearer repository, or
    // move within one repository and change --show-prefix and --show-cdup.
    let folder = std::fs::canonicalize(folder).ok()?;
    if !folder.is_dir() {
        return None;
    }
    let mut dir = folder.as_path();
    loop {
        let dotgit = dir.join(".git");
        match std::fs::metadata(&dotgit) {
            Ok(meta) if meta.is_dir() => {
                return Some(Layout {
                    root: dir.to_owned(),
                    folder,
                    pointer: None,
                });
            }
            Ok(meta) if meta.is_file() && meta.len() <= POINTER_MAX => {
                let pointer = std::fs::read(&dotgit).ok()?;
                let admin = std::str::from_utf8(&pointer)
                    .ok()?
                    .lines()
                    .find_map(|line| line.strip_prefix("gitdir:"))?
                    .trim();
                if !dir.join(admin).is_dir() {
                    return None;
                }
                return Some(Layout {
                    root: dir.to_owned(),
                    folder,
                    pointer: Some(pointer),
                });
            }
            Ok(_) => return None,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => dir = dir.parent()?,
            Err(_) => return None,
        }
    }
}

/// [`layout`] on the blocking pool: a folder on a stalled disk never holds a runtime worker.
async fn layout_of(folder: PathBuf) -> Option<Layout> {
    crate::server::on_pool(
        move || layout(&folder),
        "the git folder's layout read panicked",
    )
    .await
    .ok()
    .flatten()
}

/// A lock whose holder panicked still holds what it held: every change under these locks is one step.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The subcommands that may open an ssh connection.
const OVER_NETWORK: [&str; 6] = ["fetch", "pull", "push", "ls-remote", "clone", "submodule"];

/// `core.sshCommand` and `ssh.variant` as git resolves them in a folder (Orca `GIT_SSH_CONFIG_ARGS`).
const SSH_CONFIG_READ: [&str; 4] = [
    "config",
    "--null",
    "--get-regexp",
    "^(core\\.sshcommand|ssh\\.variant)$",
];

/// The command and the variant of `git config --null --get-regexp` (`key\nvalue\0` entries).
fn ssh_config(stdout: &str) -> (String, Option<String>) {
    let (mut command, mut variant) = (String::new(), None);
    for entry in stdout.split('\0') {
        let Some((key, value)) = entry.split_once('\n') else {
            continue;
        };
        match key {
            "core.sshcommand" => value.clone_into(&mut command),
            "ssh.variant" => variant = Some(value.to_owned()),
            _ => {}
        }
    }
    (command, variant)
}

/// A plain OpenSSH command with `-o BatchMode=yes` after its program word (OpenSSH keeps an option's first value, so
/// it wins over a later one); None for a wrapper, a command that sets BatchMode itself, or one with quoting or shell
/// syntax that rewriting could change.
fn batch_mode(command: &str) -> Option<String> {
    if command.to_ascii_lowercase().contains("batchmode")
        || command
            .chars()
            .any(|ch| "$#*?[]{}\r\n;&|<>()`'\"\\~".contains(ch))
    {
        return None;
    }
    let start = command.len() - command.trim_start_matches([' ', '\t']).len();
    let end = command[start..]
        .find([' ', '\t'])
        .map_or(command.len(), |at| start + at);
    let program = command[start..end].rsplit('/').next().unwrap_or("");
    if !matches!(program.to_ascii_lowercase().as_str(), "ssh" | "ssh.exe") {
        return None;
    }
    Some(format!(
        "{} -o BatchMode=yes{}",
        &command[..end],
        &command[end..]
    ))
}

/// The subcommand of a git's own arguments: the first word past the options, `-c <name=value>` and `-C <dir>`.
fn subcommand<'a>(args: &[&'a str]) -> &'a str {
    command_at(args).map_or("", |at| args[at])
}

/// Where [`subcommand`] is in a git's own arguments.
fn command_at(args: &[&str]) -> Option<usize> {
    let mut at = 0;
    while let Some(&word) = args.get(at) {
        match word {
            "-c" | "-C" => at += 2,
            _ if word.starts_with('-') => at += 1,
            _ => return Some(at),
        }
    }
    None
}

/// Steps a second run cannot change for the worse: reads, staging, the index and config writes, a fetch. Another git
/// that holds `index.lock` or a ref lock makes them fail before they change anything.
const RETRIED_ON_LOCK: [&str; 8] = [
    "status",
    "diff",
    "add",
    "restore",
    "rm",
    "update-index",
    "config",
    "fetch",
];
/// Orca `GIT_LOCK_CONTENTION_RETRY_DELAYS_MS` (`shared/git/commands/git-lock-contention.ts:9`).
const LOCK_RETRY_MS: [u64; 3] = [50, 150, 400];

/// Another git holds a lock (Orca `git-lock-contention.ts:4-7`); a ref's compare-and-swap mismatch is not one.
fn is_lock_contention(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        (line.contains("Unable to create '") && line.contains(".lock': File exists"))
            || (line.contains("could not lock config file ") && line.contains(": File exists"))
    })
}

/// A fetch that failed only because another git moved a remote-tracking ref under it (Orca
/// `shared/git/fetch/git-fetch-ref-race.ts:12-46`): every error line is that race, no other error or rejected ref.
fn is_remote_ref_race(stderr: &str) -> bool {
    let mut raced = false;
    for line in stderr.lines().map(str::trim) {
        let message = line
            .strip_prefix("error: ")
            .or_else(|| line.strip_prefix("fatal: "));
        if message.is_some_and(is_ref_race_message) {
            raced = true;
        } else if line.contains("error:")
            || line.contains("fatal:")
            || line.starts_with("Errors during submodule fetch:")
            || (line.starts_with("remote:") && (line.contains("error") || line.contains("fatal")))
            || (line.starts_with('!') && line.contains('[') && line.contains("rejected"))
            || line.contains("[forced update failed]")
        {
            return false;
        }
    }
    raced
}

/// `fetching ref refs/remotes/… failed: incorrect old value provided`, or `cannot lock ref 'refs/remotes/…': is at
/// <oid> but expected <oid>`.
fn is_ref_race_message(message: &str) -> bool {
    if let Some(rest) = message.strip_prefix("fetching ref refs/remotes/") {
        return rest.ends_with(" failed: incorrect old value provided")
            && !rest.split(' ').next().unwrap_or("").is_empty();
    }
    let Some(rest) = message.strip_prefix("cannot lock ref 'refs/remotes/") else {
        return false;
    };
    let Some((name, rest)) = rest.split_once("': is at ") else {
        return false;
    };
    let Some((at, expected)) = rest.split_once(" but expected ") else {
        return false;
    };
    let oid = |text: &str| {
        matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    !name.is_empty() && !name.contains(char::is_whitespace) && oid(at) && oid(expected)
}

/// What other groups' tests use from this module's tests: built in every test shard (`build.rs`), unlike `tests`.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use std::collections::BTreeMap;

    use super::*;

    /// The runner main hands over, for a git on this machine's PATH.
    pub fn runner() -> Runner {
        let mut env: BTreeMap<String, String> = std::env::vars()
            .filter(|(name, _)| !name.starts_with("GIT_"))
            .collect();
        env.insert("GIT_OPTIONAL_LOCKS".into(), "0".into());
        env.insert("LC_ALL".into(), "C".into());
        Runner {
            bin: "git".into(),
            args: ["-c", "core.quotepath=false", "-c", "color.ui=false"]
                .map(String::from)
                .to_vec(),
            env,
            timeout_ms: 60_000,
            max_bytes: 8 * 1024 * 1024,
            ..Default::default()
        }
    }

    /// That runner outside any request.
    pub fn git() -> Git {
        Git::new(runner(), Scope::detached())
    }
}

#[cfg(test)]
pub mod tests {
    use super::test_support::{git, runner};

    use super::*;

    #[tokio::test]
    async fn fails_with_git_s_own_words() {
        let dir = std::env::temp_dir();
        let fault = git()
            .text(dir.to_str().unwrap(), &["--momo-invalid-option"])
            .await
            .err()
            .unwrap();
        assert!(fault.message.contains("unknown option:"));
        assert_eq!(fault.code, "git_exit");
        let empty = Output {
            code: 3,
            stdout: Vec::new(),
            stderr: " \n".into(),
            truncated: false,
        };
        assert_eq!(
            failure(&["push", "x"], &empty).message,
            "git push exited with code 3"
        );
    }

    #[tokio::test]
    async fn starts_no_git_once_its_request_was_cancelled() {
        let scope = Scope::detached();
        scope.cancel();
        let fault = Git::new(runner(), scope)
            .raw("/no/such/folder/here", &["status"])
            .await
            .err()
            .unwrap();
        assert_eq!(fault, Fault::cancelled());
    }

    /// A git that may connect over ssh fails instead of asking; the person's own ssh command still runs, with the
    /// option only where it is a plain `ssh`, and an exported `GIT_SSH_COMMAND` still wins over `core.sshCommand`.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_ssh_git_never_waits_on_a_person_and_keeps_the_person_s_own_ssh() {
        use std::os::unix::fs::PermissionsExt;

        let repo = crate::git::scm::test_support::repo("ssh-policy");
        let bin = repo.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let config = repo.join("empty-gitconfig");
        std::fs::write(&config, "").unwrap();
        for name in ["ssh", "my-ssh-wrapper"] {
            let fake = bin.join(name);
            std::fs::write(
                &fake,
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.args\"\nexit 1\n",
            )
            .unwrap();
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let bin_text = bin.to_str().unwrap().to_owned();
        let ssh = format!("{bin_text}/ssh");
        let wrapper = format!("{bin_text}/my-ssh-wrapper");
        // Which fake ran, and with what: the args file of the one that ran.
        let connect = async |exported: Option<&str>, configured: Option<&str>| {
            let cwd = repo.to_str().unwrap();
            match configured {
                Some(command) => crate::git::scm::test_support::sh(
                    &repo,
                    &["config", "core.sshCommand", command],
                ),
                None => {
                    let _ = std::process::Command::new("git")
                        .args(["config", "--unset", "core.sshCommand"])
                        .current_dir(&repo)
                        .output();
                    String::new()
                }
            };
            for name in ["ssh", "my-ssh-wrapper"] {
                let _ = std::fs::remove_file(bin.join(format!("{name}.args")));
            }
            let mut runner = runner();
            let path = format!(
                "{bin_text}:{}",
                runner.env.get("PATH").cloned().unwrap_or_default()
            );
            runner.env.insert("PATH".into(), path);
            runner
                .env
                .insert("GIT_CONFIG_GLOBAL".into(), config.to_str().unwrap().into());
            runner.env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
            if let Some(command) = exported {
                runner.env.insert("GIT_SSH_COMMAND".into(), command.into());
            }
            let output = Git::new(runner, Scope::detached())
                .raw(cwd, &["ls-remote", "ssh://example.invalid/repo.git"])
                .await
                .unwrap();
            assert_ne!(output.code, 0);
            ["ssh", "my-ssh-wrapper"]
                .into_iter()
                .find_map(|name| {
                    let args = std::fs::read_to_string(bin.join(format!("{name}.args"))).ok()?;
                    Some((name, args.lines().map(str::to_owned).collect::<Vec<_>>()))
                })
                .expect("no ssh ran")
        };
        let batch = |args: &[String]| {
            args.windows(2)
                .any(|pair| pair[0] == "-o" && pair[1] == "BatchMode=yes")
        };

        let (ran, args) = connect(None, None).await;
        assert_eq!(ran, "ssh");
        assert!(batch(&args), "{args:?}");

        let (ran, args) = connect(None, Some(&format!("{ssh} -i id_work"))).await;
        assert_eq!(ran, "ssh");
        assert!(
            batch(&args) && args.contains(&"id_work".to_owned()),
            "{args:?}"
        );

        let (ran, args) = connect(None, Some(&wrapper)).await;
        assert_eq!(ran, "my-ssh-wrapper");
        assert!(!batch(&args), "{args:?}");

        let (ran, args) = connect(Some(&format!("{wrapper} --vault")), Some(&ssh)).await;
        assert_eq!(ran, "my-ssh-wrapper");
        assert!(
            !batch(&args) && args.contains(&"--vault".to_owned()),
            "{args:?}"
        );

        let (ran, args) = connect(Some(&ssh), None).await;
        assert_eq!(ran, "ssh");
        assert!(batch(&args), "{args:?}");

        let _ = std::fs::remove_dir_all(&repo);
    }

    /// Staging tries again past an `index.lock` another git holds: all three waits (50 + 150 + 400 ms, which cannot end
    /// early) pass before it gives up, and it stages once the lock is gone. A commit, which a second run could change,
    /// fails on the lock as before.
    #[tokio::test]
    async fn a_lock_another_git_holds_is_tried_again_by_a_step_that_can_run_twice() {
        let repo = crate::git::scm::test_support::repo("lock-retry");
        let cwd = repo.to_str().unwrap().to_owned();
        let lock = repo.join(".git").join("index.lock");
        std::fs::write(repo.join("new.txt"), "new\n").unwrap();
        std::fs::write(&lock, "").unwrap();
        let started = std::time::Instant::now();
        let add = git().raw(&cwd, &["add", "-A"]).await.unwrap();
        assert_ne!(add.code, 0);
        assert!(is_lock_contention(&add.stderr), "{}", add.stderr);
        assert!(started.elapsed() >= Duration::from_millis(LOCK_RETRY_MS.iter().sum()));

        let commit = git().raw(&cwd, &["commit", "-qm", "x"]).await.unwrap();
        assert_ne!(commit.code, 0);
        assert!(is_lock_contention(&commit.stderr), "{}", commit.stderr);

        std::fs::remove_file(&lock).unwrap();
        git().text(&cwd, &["add", "-A"]).await.unwrap();
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn tells_a_held_lock_and_a_remote_ref_race_from_any_other_failure() {
        assert!(is_lock_contention(
            "fatal: Unable to create '/r/.git/index.lock': File exists.\n\nAnother git process seems to be running"
        ));
        assert!(is_lock_contention(
            "error: could not lock config file .git/config: File exists"
        ));
        let oid = "a".repeat(40);
        let other = "b".repeat(40);
        let race = format!(
            "error: cannot lock ref 'refs/remotes/origin/main': is at {oid} but expected {other}"
        );
        assert!(!is_lock_contention(&race));
        assert!(is_remote_ref_race(&format!(
            "{race}\n ! {oid}..{other}  main -> origin/main  (unable to update local ref)"
        )));
        assert!(is_remote_ref_race(
            "error: fetching ref refs/remotes/origin/main failed: incorrect old value provided"
        ));
        assert!(!is_remote_ref_race(&format!(
            "{race}\nfatal: the remote end hung up unexpectedly"
        )));
        assert!(!is_remote_ref_race(&format!(
            "{race}\n ! [rejected]  main -> origin/main  (would clobber)"
        )));
        assert!(!is_remote_ref_race(&format!(
            "error: cannot lock ref 'refs/heads/main': is at {oid} but expected {other}"
        )));
        assert!(!is_remote_ref_race(
            "fatal: could not read from remote repository"
        ));

        assert_eq!(batch_mode("ssh"), Some("ssh -o BatchMode=yes".into()));
        assert_eq!(
            batch_mode("/usr/bin/ssh -i ~/.ssh/id"),
            None,
            "a shell expands the tilde"
        );
        assert_eq!(
            batch_mode("C:/Windows/System32/OpenSSH/ssh.exe -p 22"),
            Some("C:/Windows/System32/OpenSSH/ssh.exe -o BatchMode=yes -p 22".into())
        );
        assert_eq!(batch_mode("ssh -o BatchMode=no"), None);
        assert_eq!(batch_mode("op-ssh-sign"), None);
        assert_eq!(batch_mode("ssh -J jump\"host\""), None);
        assert_eq!(
            subcommand(&["-c", "a=b", "-C", "dir", "--no-pager", "fetch", "--prune"]),
            "fetch"
        );
    }

    /// A traffic of its own, so a test's gits neither wait on other tests' nor hold theirs.
    #[cfg(unix)]
    fn traffic(reads: usize, changes: usize, kept_for: Duration) -> &'static Traffic {
        Box::leak(Box::new(Traffic::new(Limits {
            reads,
            changes,
            network: 1,
            kept_for,
        })))
    }

    /// A runner of `/bin/sh -c <script> git <args…>`: `script` stands for every git, the command's own arguments are
    /// its `$1`….
    #[cfg(unix)]
    fn scripted(script: &str) -> Runner {
        Runner {
            bin: "/bin/sh".into(),
            args: vec!["-c".into(), script.into(), "git".into()],
            env: [("PATH".to_owned(), "/usr/bin:/bin".to_owned())].into(),
            timeout_ms: 60_000,
            max_bytes: 1024 * 1024,
            ..Default::default()
        }
    }

    /// Waits until `ready` (a file a script wrote, a count reached); a test that never gets there fails after 30 s.
    #[cfg(unix)]
    async fn until(mut ready: impl FnMut() -> bool) {
        let bound = std::time::Instant::now() + Duration::from_secs(30);
        while !ready() {
            assert!(std::time::Instant::now() < bound, "never ready");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The lines of a file a script appends to (none while it is not there).
    #[cfg(unix)]
    fn lines(path: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// How many requests wait on the shared read `key` that has not started yet.
    #[cfg(unix)]
    fn holders(traffic: &Traffic, key: &Key) -> usize {
        lock(&traffic.flights)
            .get(key)
            .map_or(0, |flight| lock(&flight.holders).len())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_poll_outside_a_repository_runs_one_git_and_sees_a_new_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().to_str().unwrap();
        let log = temp.path().join("polls");
        let runner = scripted(&format!(
            "echo \"$1\" >> '{}'; exec git \"$@\"",
            log.display()
        ));
        let traffic = traffic(1, 1, PATH_KEPT_FOR);
        let git = Git::in_traffic(runner, Scope::detached(), traffic);
        let poll = || crate::git::fingerprints::read(&git, cwd, cwd, None, false);
        let outside = poll().await.unwrap();
        // A first poll on macOS also tries to locate the folders to watch.
        let start = lines(&log).len();
        assert_eq!(poll().await.unwrap().result.get(), outside.result.get());
        assert_eq!(&lines(&log)[start..], ["status"]);
        crate::git::sh(temp.path(), &["init", "-q", "-b", "main"]);
        let inside = poll().await.unwrap();
        assert_ne!(inside.result.get(), outside.result.get());
        assert_eq!(&lines(&log)[start..], ["status", "status", "rev-parse"]);

        // An unreadable .git pointer or an ownership refusal cannot establish absence.
        let unknown = scripted(
            "echo \"$1\" >> unknown; echo 'fatal: detected dubious ownership' >&2; exit 128",
        );
        let git = Git::in_traffic(unknown, Scope::detached(), traffic);
        read::fingerprint(&git, cwd, None).await.unwrap();
        assert_eq!(lines(&temp.path().join("unknown")), ["status", "rev-parse"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_diffs_share_the_change_list_until_its_first_git_takes_a_slot() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("project");
        let log = temp.path().join("calls");
        let runner = scripted(&format!(
            "echo \"$*\" >> '{}'; exec git \"$@\"",
            log.display()
        ));
        let traffic = traffic(1, 1, PATH_KEPT_FOR);
        crate::git::repo_at(&repo);
        let paths = ["a.txt", "b.txt", "c.txt", "d.txt"];
        for path in paths {
            std::fs::write(repo.join(path), path).unwrap();
        }
        let cwd = repo.to_str().unwrap();
        let slot = crate::run::test_support::hold_slot(traffic.lane(Kind::Read));
        let (events, _sender, _receiver) = Events::capture();
        let calls = paths.map(|path| {
            let git = Git::in_traffic(runner.clone(), Scope::detached(), traffic);
            let cwd = cwd.to_owned();
            let events = events.clone();
            tokio::spawn(async move {
                let changes = git.diff_changes(&cwd, None, &events).await.unwrap();
                let diff = read::diff_from(&git, path, &changes).await.unwrap();
                let diff = serde_json::to_value(diff).unwrap();
                assert_eq!(diff["path"], path);
                assert!(diff["diff"].as_str().unwrap().contains(path));
                changes
            })
        });
        until(|| {
            lock(&traffic.lists)
                .values()
                .any(|flight| lock(&flight.holders).len() == paths.len())
        })
        .await;
        drop(slot);
        let mut calls = calls.into_iter();
        let first = calls.next().unwrap().await.unwrap();
        for call in calls {
            assert!(Arc::ptr_eq(&first, &call.await.unwrap()));
        }
        let log = lines(&log);
        assert_eq!(
            log.iter().filter(|line| *line == "remote").count(),
            1,
            "{log:?}"
        );
        assert_eq!(log.len(), 9, "{log:?}");
        assert!(lock(&traffic.lists).is_empty());
        // Even with the same list, a path that became a symlink or binary is checked again.
        let git = Git::in_traffic(runner, Scope::detached(), traffic);
        std::fs::write(repo.join("a.txt"), [0, 1]).unwrap();
        std::fs::remove_file(repo.join("b.txt")).unwrap();
        std::os::unix::fs::symlink(temp.path().join("calls"), repo.join("b.txt")).unwrap();
        for (path, kind) in [("a.txt", "binary"), ("b.txt", "symlink")] {
            let diff = read::diff_from(&git, path, &first).await.unwrap();
            assert_eq!(serde_json::to_value(diff).unwrap()["kind"], kind);
        }
        let err = read::diff_from(&git, "README.md", &first)
            .await
            .err()
            .unwrap();
        assert_eq!(err.code, "not_changed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_diff_listing_belongs_to_one_runner_folder_connection_and_base() {
        let temp = tempfile::tempdir().unwrap();
        let one = temp.path().join("one");
        let two = temp.path().join("two");
        let link = temp.path().join("current");
        crate::git::repo_at(&one);
        crate::git::repo_at(&two);
        std::os::unix::fs::symlink(&one, &link).unwrap();
        let traffic = traffic(1, 1, PATH_KEPT_FOR);
        let slot = crate::run::test_support::hold_slot(traffic.lane(Kind::Read));
        let (a, _sender_a, _receiver_a) = Events::capture();
        let (b, _sender_b, _receiver_b) = Events::capture();
        let ask = |dir: &Path, events: &Events, base: Option<&'static str>, version: &str| {
            let events = events.clone();
            let cwd = dir.to_str().unwrap().to_owned();
            let mut runner = runner();
            let mut snapshot = std::mem::take(&mut runner.env);
            snapshot.insert("VERSION".to_owned(), version.to_owned());
            runner.spawn_env = true;
            let git = Git::in_traffic(runner, Scope::detached(), traffic);
            crate::run::test_support::resolve_with(&git.exec, snapshot);
            tokio::spawn(async move { git.diff_changes(&cwd, base, &events).await.unwrap() })
        };
        let first = ask(&link, &a, None, "1");
        let same = ask(&one, &a, None, "1");
        let range = ask(&one, &a, Some("HEAD"), "1");
        let env = ask(&one, &a, None, "2");
        until(|| {
            lock(&traffic.lists)
                .values()
                .map(|list| lock(&list.holders).len())
                .sum::<usize>()
                == 4
        })
        .await;
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&two, &link).unwrap();
        let moved = ask(&link, &a, None, "1");
        let connection = ask(&one, &b, None, "1");
        until(|| {
            let lists = lock(&traffic.lists);
            lists.keys().any(|key| Path::new(&key.cwd).ends_with("two"))
                && lists.values().any(|list| {
                    list.caller
                        .as_ref()
                        .is_some_and(|caller| caller.same_output(&b))
                })
        })
        .await;
        drop(slot);
        let first = first.await.unwrap();
        assert!(Arc::ptr_eq(&first, &same.await.unwrap()));
        for other in [range, env, connection] {
            assert!(!Arc::ptr_eq(&first, &other.await.unwrap()));
        }
        let moved = moved.await.unwrap();
        assert!(Path::new(first.root.as_deref().unwrap()).ends_with("one"));
        assert!(Path::new(moved.root.as_deref().unwrap()).ends_with("two"));
        assert!(lock(&traffic.lists).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_diff_asked_after_the_first_git_started_reads_a_fresh_list() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().to_str().unwrap();
        let log = temp.path().join("started");
        let script = format!(
            "if [ \"$2\" = --verify ]; then echo run >> started; {}; fi; exit 1",
            until_released(cwd)
        );
        let traffic = traffic(2, 1, PATH_KEPT_FOR);
        let (events, _sender, _receiver) = Events::capture();
        let ask = || {
            let git = Git::in_traffic(scripted(&script), Scope::detached(), traffic);
            let events = events.clone();
            let cwd = cwd.to_owned();
            tokio::spawn(async move { git.diff_changes(&cwd, None, &events).await.unwrap() })
        };
        let first = ask();
        until(|| lines(&log).len() == 1).await;
        assert!(lock(&traffic.lists).is_empty());
        let second = ask();
        until(|| lines(&log).len() == 2).await;
        std::fs::write(temp.path().join("release"), "").unwrap();
        assert!(!Arc::ptr_eq(&first.await.unwrap(), &second.await.unwrap()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_abandoned_diff_list_starts_no_git_when_its_slot_opens() {
        let temp = tempfile::tempdir().unwrap();
        let traffic = traffic(1, 1, PATH_KEPT_FOR);
        let slot = crate::run::test_support::hold_slot(traffic.lane(Kind::Read));
        let (events, _sender, _receiver) = Events::capture();
        let ask = |scope| {
            let git = Git::in_traffic(scripted("touch ran"), scope, traffic);
            let cwd = temp.path().to_str().unwrap().to_owned();
            let events = events.clone();
            tokio::spawn(async move { git.diff_changes(&cwd, None, &events).await })
        };
        let scope = Scope::detached();
        let first = ask(Scope::detached());
        let second = ask(scope.clone());
        until(|| {
            lock(&traffic.lists)
                .values()
                .any(|list| lock(&list.holders).len() == 2)
                && lock(&traffic.flights).len() == 2
        })
        .await;
        first.abort();
        assert!(first.await.err().unwrap().is_cancelled());
        scope.cancel();
        drop(slot);
        assert_eq!(second.await.unwrap().err(), Some(Fault::cancelled()));
        assert!(!temp.path().join("ran").exists());
        assert!(lock(&traffic.lists).is_empty());
        assert!(lock(&traffic.flights).is_empty());
        assert_eq!(traffic.lane(Kind::Read).free(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_diff_listing_releases_its_scope_even_without_a_slot_or_after_a_spawn_failure() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().canonicalize().unwrap();
        let cwd = real.to_str().unwrap();
        crate::git::repo_at(temp.path());
        let traffic = traffic(1, 1, PATH_KEPT_FOR);
        let (events, _sender, _receiver) = Events::capture();
        let bound = Duration::from_secs(30);
        let (scope, gone) = Scope::watched();
        let git = Git::in_traffic(runner(), scope, traffic);
        // A cached root and a refused base need no process to unlist the read.
        assert!(read::repo_root(&git, cwd).await.unwrap().is_some());
        let slot = crate::run::test_support::hold_slot(traffic.lane(Kind::Read));
        let error = tokio::time::timeout(bound, git.diff_changes(cwd, Some("--invalid"), &events))
            .await
            .unwrap()
            .err()
            .unwrap();
        assert_eq!(error.code, "not_changed");
        drop(git);
        tokio::time::timeout(bound, gone.wait()).await.unwrap();
        assert!(lock(&traffic.lists).is_empty());
        drop(slot);

        let (scope, gone) = Scope::watched();
        let mut missing = runner();
        missing.bin = temp.path().join("missing").to_string_lossy().into_owned();
        let git = Git::in_traffic(missing, scope, traffic);
        let result = tokio::time::timeout(bound, git.diff_changes(cwd, None, &events))
            .await
            .unwrap();
        assert!(result.is_err());
        drop(git);
        tokio::time::timeout(bound, gone.wait()).await.unwrap();
        assert!(lock(&traffic.lists).is_empty());
        assert!(lock(&traffic.flights).is_empty());
        assert_eq!(traffic.lane(Kind::Read).free(), 1);
    }

    /// A script's wait for the test to write `release` in `at`. A test that failed before its release leaves no script
    /// looping for good: the wait also ends once `at` is gone (removed as the test unwound), and after twelve thousand
    /// looks (two minutes at the least, past every bound of these tests) whatever its folder became.
    #[cfg(unix)]
    fn until_released(at: &str) -> String {
        format!(
            "n=0; while [ ! -e '{at}/release' ] && [ -d '{at}' ] && [ $n -lt 12000 ]; do sleep 0.01; n=$((n+1)); done"
        )
    }

    /// The most `start` lines of `log` open (no `end` yet) at once: how many scripts ran at the same time.
    #[cfg(unix)]
    fn most_at_once(log: &[String]) -> usize {
        let (mut running, mut most) = (0usize, 0);
        for line in log {
            match line.as_str() {
                "start" => running += 1,
                "end" => running = running.checked_sub(1).expect("an end before its start"),
                other => panic!("{other:?} in {log:?}"),
            }
            most = most.max(running);
        }
        most
    }

    /// Reads past their lane's bound wait for a slot instead of each starting a git, shared or not; a change runs in a
    /// lane of its own meanwhile, so a burst of reads never holds a commit behind it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_burst_of_reads_runs_within_its_lane_and_never_holds_a_change_behind_it() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().to_str().unwrap().to_owned();
        let log = dir.path().join("log");
        let wait = until_released(&at);
        // Each read appends `start` as it runs and `end` before it exits, both while it holds its slot (from before its
        // git starts until it exited), so the most `start`s open at once is the most gits that ran at once. Slot folders
        // taken with `mkdir` were no lock on Ubuntu 26.04, whose `mkdir` (uutils coreutils 0.10) takes a folder another
        // script made meanwhile for its own: two reads shared a slot, and the second `rmdir` exited 1.
        let script = format!(
            "[ \"$1\" = commit ] && exit 0\n\
             echo start >> '{at}/log'\n\
             {wait}\n\
             echo end >> '{at}/log'"
        );
        let traffic = traffic(3, 1, PATH_KEPT_FOR);
        let reads: Vec<_> = (0..12)
            .map(|n| {
                let git = Git::in_traffic(scripted(&script), Scope::detached(), traffic);
                let cwd = at.clone();
                // Shared reads (each its own) and reads nobody shares alike.
                let command = if n % 2 == 0 { "rev-list" } else { "ls-files" };
                tokio::spawn(
                    async move { git.raw(&cwd, &[command, &format!("--max-count={n}")]).await },
                )
            })
            .collect();
        until(|| lines(&log).len() >= 3).await;
        assert_eq!(traffic.lane(Kind::Read).free(), 0);

        let change = Git::in_traffic(scripted(&script), Scope::detached(), traffic);
        let committed = tokio::time::timeout(
            Duration::from_secs(30),
            change.raw(&at, &["commit", "-qm", "x"]),
        )
        .await
        .expect("the change waited behind the reads")
        .unwrap();
        assert_eq!(committed.code, 0);
        assert_eq!(lines(&log), ["start"; 3]);

        std::fs::write(dir.path().join("release"), "").unwrap();
        for read in reads {
            let output = read.await.unwrap().unwrap();
            assert_eq!(output.code, 0, "{}", output.stderr);
        }
        let log = lines(&log);
        assert_eq!(log.len(), 24, "{log:?}");
        assert_eq!(most_at_once(&log), 3, "{log:?}");
        assert_eq!(traffic.lane(Kind::Read).free(), 3);
        assert_eq!(traffic.lane(Kind::Change).free(), 1);
    }

    /// The same read asked by many requests while its git waits for a slot starts one git, and every request gets
    /// that git's answer; a request cancelled meanwhile gets its cancel, and one whose call was dropped takes nothing
    /// from the others.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_same_read_asked_before_its_git_starts_runs_one_git_for_every_request() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().to_str().unwrap().to_owned();
        let wait = until_released(&at);
        let script = format!(
            "if [ \"$1\" = rev-list ]; then\n\
               touch '{at}/blocking'; {wait}; exit 0\n\
             fi\n\
             echo run >> '{at}/runs'\n\
             echo \"status of $$\""
        );
        let traffic = traffic(1, 1, PATH_KEPT_FOR);
        let blocker = {
            let git = Git::in_traffic(scripted(&script), Scope::detached(), traffic);
            let cwd = at.clone();
            tokio::spawn(async move { git.raw(&cwd, &["rev-list", "HEAD"]).await })
        };
        until(|| dir.path().join("blocking").exists()).await;

        let args = ["status", "--porcelain"];
        let key = Git::in_traffic(scripted(&script), Scope::detached(), traffic)
            .key(&at, &args, Opts::default())
            .await;
        let scopes: Vec<Scope> = (0..8).map(|_| Scope::detached()).collect();
        let calls: Vec<_> = scopes
            .iter()
            .enumerate()
            .map(|(n, scope)| {
                let git = Git::in_traffic(scripted(&script), scope.clone(), traffic);
                // The same folder, spelled with its separator or without.
                let cwd = if n % 2 == 0 {
                    at.clone()
                } else {
                    format!("{at}/")
                };
                tokio::spawn(async move { git.raw(&cwd, &args).await })
            })
            .collect();
        until(|| holders(traffic, &key) == 8).await;
        scopes[0].cancel();
        calls[1].abort();
        std::fs::write(dir.path().join("release"), "").unwrap();
        assert_eq!(blocker.await.unwrap().unwrap().code, 0);

        let mut calls = calls.into_iter();
        assert_eq!(
            calls.next().unwrap().await.unwrap().err(),
            Some(Fault::cancelled())
        );
        assert!(calls.next().unwrap().await.err().unwrap().is_cancelled());
        let mut answers = Vec::new();
        for call in calls {
            let output = call.await.unwrap().unwrap();
            assert_eq!(output.code, 0);
            answers.push(output.text());
        }
        assert_eq!(answers.len(), 6);
        assert!(answers[0].starts_with("status of "), "{answers:?}");
        assert!(
            answers.iter().all(|answer| *answer == answers[0]),
            "{answers:?}"
        );
        assert_eq!(lines(&dir.path().join("runs")).len(), 1);
        assert!(lock(&traffic.flights).is_empty());
        assert_eq!(traffic.lane(Kind::Read).free(), 1);
    }

    /// A shared read whose every request was cancelled while it waited for a slot never starts its git, and each
    /// request gets its cancel.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_shared_read_every_request_left_starts_no_git() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().to_str().unwrap().to_owned();
        let wait = until_released(&at);
        let script = format!(
            "if [ \"$1\" = rev-list ]; then\n\
               touch '{at}/blocking'; {wait}; exit 0\n\
             fi\n\
             echo run >> '{at}/runs'"
        );
        let traffic = traffic(1, 1, PATH_KEPT_FOR);
        let blocker = {
            let git = Git::in_traffic(scripted(&script), Scope::detached(), traffic);
            let cwd = at.clone();
            tokio::spawn(async move { git.raw(&cwd, &["rev-list", "HEAD"]).await })
        };
        until(|| dir.path().join("blocking").exists()).await;
        let key = Git::in_traffic(scripted(&script), Scope::detached(), traffic)
            .key(&at, &["status"], Opts::default())
            .await;
        let scopes: Vec<Scope> = (0..3).map(|_| Scope::detached()).collect();
        let calls: Vec<_> = scopes
            .iter()
            .map(|scope| {
                let git = Git::in_traffic(scripted(&script), scope.clone(), traffic);
                let cwd = at.clone();
                tokio::spawn(async move { git.raw(&cwd, &["status"]).await })
            })
            .collect();
        until(|| holders(traffic, &key) == 3).await;
        for scope in &scopes {
            scope.cancel();
        }
        until(|| !lock(&traffic.flights).contains_key(&key)).await;
        std::fs::write(dir.path().join("release"), "").unwrap();
        assert_eq!(blocker.await.unwrap().unwrap().code, 0);
        for call in calls {
            assert_eq!(call.await.unwrap().err(), Some(Fault::cancelled()));
        }
        assert!(lines(&dir.path().join("runs")).is_empty());
        assert_eq!(traffic.lane(Kind::Read).free(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_dropped_waiter_and_a_cancelled_waiter_leave_no_git_to_start() {
        let dir = tempfile::tempdir().unwrap();
        let traffic = traffic(1, 1, PATH_KEPT_FOR);
        let slot = crate::run::test_support::hold_slot(traffic.lane(Kind::Read));
        let git = |scope| Git::in_traffic(scripted("touch ran"), scope, traffic);
        let at = dir.path().to_str().unwrap();
        let key = git(Scope::detached())
            .key(at, &["status"], Opts::default())
            .await;
        let call = |scope| {
            let git = git(scope);
            let cwd = at.to_owned();
            tokio::spawn(async move { git.raw(&cwd, &["status"]).await })
        };
        let first = call(Scope::detached());
        until(|| holders(traffic, &key) == 1).await;
        let scope = Scope::detached();
        let second = call(scope.clone());
        until(|| holders(traffic, &key) == 2).await;
        first.abort();
        assert!(first.await.err().unwrap().is_cancelled());
        let remaining = holders(traffic, &key);
        scope.cancel();
        drop(slot);
        assert_eq!(second.await.unwrap().err(), Some(Fault::cancelled()));
        assert_eq!((remaining, dir.path().join("ran").exists()), (1, false));
        assert!(lock(&traffic.flights).is_empty());
        assert_eq!(traffic.lane(Kind::Read).free(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_the_last_waiter_releases_its_scope_while_the_lane_is_full() {
        let traffic = traffic(1, 1, PATH_KEPT_FOR);
        let _slot = crate::run::test_support::hold_slot(traffic.lane(Kind::Read));
        let (scope, gone) = Scope::watched();
        let git = Git::in_traffic(scripted("exit 1"), scope, traffic);
        let key = git.key("/", &["status"], Opts::default()).await;
        let call = tokio::spawn(async move { git.raw("/", &["status"]).await });
        until(|| holders(traffic, &key) == 1).await;
        call.abort();
        assert!(call.await.err().unwrap().is_cancelled());
        assert_eq!(holders(traffic, &key), 0);
        tokio::time::timeout(Duration::from_secs(30), gone.wait())
            .await
            .expect("the shared read kept its last caller's scope");
        assert!(lock(&traffic.flights).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_shared_read_uses_its_own_resolved_spawn_environment() {
        let traffic = traffic(1, 1, PATH_KEPT_FOR);
        let git = |version: &str| {
            let mut runner = scripted("printf '%s' \"$VERSION\"");
            runner.spawn_env = true;
            let git = Git::in_traffic(runner, Scope::detached(), traffic);
            crate::run::test_support::resolve_with(
                &git.exec,
                [("VERSION".into(), version.into())].into(),
            );
            git
        };
        let (one, two) = (git("1"), git("2"));
        let (first, second) = tokio::join!(one.text("/", &["status"]), two.text("/", &["status"]));
        assert_eq!(first.unwrap(), "1");
        assert_eq!(second.unwrap(), "2");
    }

    /// A read asked once the same read's git started gets a git of its own: an answer never comes from a git that
    /// started before its caller asked (a file the caller changed just before would be missing from it).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_read_asked_after_the_same_read_s_git_started_runs_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().to_str().unwrap().to_owned();
        let wait = until_released(&at);
        let script = format!(
            "echo run >> '{at}/runs'\n\
             {wait}\n\
             echo $$"
        );
        let traffic = traffic(2, 1, PATH_KEPT_FOR);
        let call = || {
            let git = Git::in_traffic(scripted(&script), Scope::detached(), traffic);
            let cwd = at.clone();
            tokio::spawn(async move { git.text(&cwd, &["status", "--porcelain"]).await })
        };
        let first = call();
        until(|| lines(&dir.path().join("runs")).len() == 1).await;
        let second = call();
        until(|| lines(&dir.path().join("runs")).len() == 2).await;
        std::fs::write(dir.path().join("release"), "").unwrap();
        let (first, second) = (
            first.await.unwrap().unwrap(),
            second.await.unwrap().unwrap(),
        );
        assert_ne!(first, second);
    }

    /// `rev-parse` asked where the repository is answers from what it said a moment ago, with no git, and asks git
    /// again once the folders it depends on changed (a repository made inside, the folder or the worktree removed), once
    /// a git here may have moved a repository (a `worktree add`), or once the answer grew old. A failure is never kept.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_path_answer_is_kept_while_its_folders_stay_as_they_were() {
        use crate::git::scm::test_support::{repo, sh};

        let repo = repo("paths-kept");
        let root = repo.to_str().unwrap().to_owned();
        let log = format!("{root}.gits");
        let worktree = format!("{root}-wt");
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_dir_all(&worktree);
        let mut counting = runner();
        counting.args = vec![
            "-c".into(),
            format!("echo x >> '{log}'; exec git \"$@\""),
            "git".into(),
        ];
        counting.bin = "/bin/sh".into();
        let gits = || lines(std::path::Path::new(&log)).len();
        let git = Git::in_traffic(
            counting.clone(),
            Scope::detached(),
            traffic(4, 2, PATH_KEPT_FOR),
        );
        let top = ["rev-parse", "--show-toplevel"];
        let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];

        let first = git.text(&root, &top).await.unwrap();
        assert_eq!(gits(), 1);
        assert_eq!(git.text(&root, &top).await.unwrap(), first);
        assert_eq!(git.text(&format!("{root}/"), &top).await.unwrap(), first);
        assert_eq!(gits(), 1);
        let shared = git.text(&root, &common).await.unwrap();
        assert_eq!(git.text(&root, &common).await.unwrap(), shared);
        assert_eq!(gits(), 2);

        // A repository made inside a folder: that folder's answer is asked again.
        let sub = repo.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let sub_text = sub.to_str().unwrap();
        assert_eq!(git.text(sub_text, &top).await.unwrap(), first);
        assert_eq!(gits(), 3);
        sh(&sub, &["init", "-q"]);
        let inner = git.text(sub_text, &top).await.unwrap();
        assert_eq!(gits(), 4);
        assert!(js_trim(&inner).ends_with("/sub"), "{inner}");
        // The folder removed: git is asked (and cannot run there), never the kept answer.
        std::fs::remove_dir_all(&sub).unwrap();
        assert_eq!(
            git.text(sub_text, &top).await.err().unwrap().code,
            "spawn_failed"
        );

        // A git here that may move a repository: every path answer is asked again.
        git.text(&root, &["worktree", "add", "-q", "-b", "kept", &worktree])
            .await
            .unwrap();
        let before = gits();
        assert_eq!(git.text(&root, &top).await.unwrap(), first);
        assert_eq!(gits(), before + 1);
        // A linked worktree's answer is kept too, and goes with its worktree.
        let linked = git.text(&worktree, &top).await.unwrap();
        assert_eq!(git.text(&worktree, &top).await.unwrap(), linked);
        assert_eq!(gits(), before + 2);
        sh(&repo, &["worktree", "remove", "--force", &worktree]);
        assert!(git.text(&worktree, &top).await.is_err());

        // Outside any repository: git fails, and is asked every time.
        let outside = tempfile::tempdir().unwrap();
        let outside = outside.path().to_str().unwrap();
        let before = gits();
        assert!(git.text(outside, &top).await.is_err());
        assert!(git.text(outside, &top).await.is_err());
        assert_eq!(gits(), before + 2);

        // An answer past its time is asked again.
        let brief = Git::in_traffic(counting, Scope::detached(), traffic(4, 2, Duration::ZERO));
        let before = gits();
        brief.text(&root, &top).await.unwrap();
        brief.text(&root, &top).await.unwrap();
        assert_eq!(gits(), before + 2);

        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_trailing_backslash_names_a_different_repository() {
        use crate::git::scm::test_support::sh;

        let dir = tempfile::tempdir().unwrap();
        let git = Git::in_traffic(runner(), Scope::detached(), traffic(1, 1, PATH_KEPT_FOR));
        let top = ["rev-parse", "--show-toplevel"];
        for name in ["repo", "repo\\"] {
            let folder = dir.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            sh(&folder, &["init", "-q"]);
            let answer = git.text(folder.to_str().unwrap(), &top).await.unwrap();
            assert_eq!(answer.trim(), sh(&folder, &top));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_path_answer_follows_the_physical_ancestors_of_a_symlink() {
        use crate::git::scm::test_support::sh;

        let outer = tempfile::tempdir().unwrap();
        let path = outer.path().join("path");
        let child = path.join("child");
        let link = outer.path().join("link");
        std::fs::create_dir_all(&child).unwrap();
        std::os::unix::fs::symlink(&child, &link).unwrap();
        sh(outer.path(), &["init", "-q"]);
        let git = Git::in_traffic(runner(), Scope::detached(), traffic(1, 1, PATH_KEPT_FOR));
        let at = link.to_str().unwrap();
        let top = ["rev-parse", "--show-toplevel"];
        assert_eq!(git.text(at, &top).await.unwrap().trim(), sh(&link, &top));
        sh(&path, &["init", "-q"]);
        assert_eq!(git.text(at, &top).await.unwrap().trim(), sh(&link, &top));

        // A different target under the same root also changes relative answers.
        let prefix = ["rev-parse", "--show-prefix"];
        assert_eq!(git.text(at, &prefix).await.unwrap().trim(), "child/");
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(git.text(at, &prefix).await.unwrap().trim(), "");
    }

    #[test]
    fn a_git_s_lane_and_whether_it_is_shared_follow_what_it_does() {
        let of = |args: &[&str]| {
            let at = command_at(args);
            let (command, rest) = at.map_or(("", &[][..]), |at| (args[at], &args[at + 1..]));
            (kind(command, rest), shared(command, rest))
        };
        assert_eq!(of(&["status", "--porcelain"]), (Kind::Read, true));
        assert_eq!(of(&["-c", "x=y", "diff", "--stat"]), (Kind::Read, true));
        assert_eq!(of(&["diff", "--output=/tmp/x"]), (Kind::Change, false));
        assert_eq!(of(&["log", "--output", "/tmp/x"]), (Kind::Change, false));
        assert_eq!(of(&["branch", "--list", "x"]), (Kind::Read, true));
        assert_eq!(of(&["branch", "-D", "x"]), (Kind::Change, false));
        assert_eq!(of(&["branch", "--list", "-d", "x"]), (Kind::Change, false));
        assert_eq!(
            of(&["symbolic-ref", "--short", "-q", "HEAD"]),
            (Kind::Read, true)
        );
        assert_eq!(
            of(&["symbolic-ref", "HEAD", "refs/heads/x"]),
            (Kind::Change, false)
        );
        assert_eq!(of(&["reflog", "show", "HEAD"]), (Kind::Read, true));
        assert_eq!(
            of(&["reflog", "show", "--format=%H", "HEAD"]),
            (Kind::Read, true)
        );
        for args in [
            &["reflog", "show", "--output", "file"][..],
            &["reflog", "show", "--output=file", "HEAD"],
            &["reflog", "--output=file"],
            &["reflog", "expire", "--all"],
            &["reflog", "delete", "HEAD@{0}"],
            &["reflog", "drop", "--all"],
            &["reflog", "write", "HEAD"],
            &["reflog", "unknown"],
        ] {
            assert_eq!(of(args), (Kind::Change, false), "{args:?}");
        }
        assert_eq!(of(&["ls-remote", "origin"]), (Kind::Network, true));
        assert_eq!(of(&["fetch", "origin"]), (Kind::Network, false));
        assert_eq!(of(&["commit", "-m", "x"]), (Kind::Change, false));
        assert_eq!(of(&["merge", "x"]), (Kind::Change, false));
        assert_eq!(of(&["worktree", "list"]), (Kind::Read, false));
        assert_eq!(of(&["worktree", "add", "x"]), (Kind::Change, false));
        assert_eq!(of(&["config", "--get", "x"]), (Kind::Read, false));
        assert_eq!(of(&["config", "x", "y"]), (Kind::Change, false));
        assert_eq!(of(&["cat-file", "--batch"]), (Kind::Read, false));
        assert_eq!(of(&["--version"]), (Kind::Read, false));

        assert!(asks_where(
            "rev-parse",
            &["--path-format=absolute", "--git-common-dir"]
        ));
        assert!(asks_where("rev-parse", &["--git-common-dir", "--git-dir"]));
        assert!(!asks_where("rev-parse", &["--verify", "HEAD"]));
        assert!(!asks_where("rev-parse", &[]));
        assert_eq!(folder_key("/repo/"), "/repo");
        assert_eq!(folder_key("/"), "/");
        assert_eq!(folder_key("C:\\"), "C:\\");
        assert_eq!(command_at(&["-C", "dir", "--no-pager", "status"]), Some(3));
        assert_eq!(command_at(&["--version"]), None);
    }

    #[tokio::test]
    async fn a_read_key_uses_the_last_value_of_each_variable_and_the_output_cap() {
        let git = git();
        let key = async |env: &[(&str, &str)]| {
            git.key(
                "/r",
                &["status"],
                Opts {
                    env,
                    ..Opts::default()
                },
            )
            .await
        };
        assert!(key(&[("A", "1"), ("A", "2")]).await == key(&[("A", "2")]).await);
        assert!(key(&[("A", "2"), ("A", "1")]).await != key(&[("A", "2")]).await);
        assert!(
            git.key("/r", &["status"], Opts::default()).await
                != git
                    .key(
                        "/r",
                        &["status"],
                        Opts {
                            max_bytes: Some(1),
                            ..Opts::default()
                        }
                    )
                    .await
        );
    }
}
