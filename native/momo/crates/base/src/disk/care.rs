//! Disk care for a shell-owned core. Use the same clock and measured state as a hosted
//! launch. Timers and the page join one run, even when the initiating caller disappears.
use super::run_state::RunState;
use super::{CARE, Care, Pressure, cache_policy, rules, run_state, sizes, temp_sweep, tree, usage};
use crate::clock::now_ms;
use crate::git::read::blocking;
use crate::relock::Relock;
use crate::server::{Fault, Scope};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;
use tokio::sync::watch;

const USAGE_TTL_MS: u64 = 5 * 60_000;
pub const PRESSURE_IDLE_MS: u64 = 30 * 60_000;
pub(super) const DATA_VOLUME: &str = "/System/Volumes/Data";
pub(super) const TARGET_THRESHOLD: u64 = 15 << 30;
const TARGET_IDLE_MS: u64 = 24 * 3_600_000;

pub(super) fn under_pressure(free: u64, total: u64) -> bool {
    const GIB: u64 = 1 << 30;
    free < (total / 10).clamp(24 * GIB, 64 * GIB)
}

pub(super) fn pressure_folders(profile: &Path, checks: bool) -> Vec<PathBuf> {
    let home = crate::paths::momo_home();
    let mut folders = vec![
        // Keep the trusted mount point as the baseline for this device even
        // when a profile folder on it disappears during the sweep.
        #[cfg(target_os = "macos")]
        DATA_VOLUME.into(),
        home.clone(),
        profile.to_owned(),
        std::env::temp_dir(),
    ];
    // A detached or redirected root must not turn into a reading of the
    // underlying filesystem. Each volume can return between ticks.
    folders.extend(crate::paths::checked_workspaces_root(&home));
    if checks {
        folders.extend(momo_checks::check::checked_checks_dir());
    }
    folders
}

/// A Mac can boot from an external disk. Require the system's internal flag
/// for the actual Data mount before authorizing a wider search for targets.
#[cfg(target_os = "macos")]
async fn internal_data(scope: &Scope) -> Option<()> {
    use crate::run::{Exec, Opts, Runner};
    let tool = |bin: &str| {
        Exec::new(
            Runner {
                bin: bin.into(),
                timeout_ms: 5_000,
                max_bytes: 128 * 1024,
                ..Default::default()
            },
            scope.clone(),
            "disk-care",
        )
    };
    let info = tool("/usr/sbin/diskutil")
        .run("/", &["info", "-plist", DATA_VOLUME], Opts::default())
        .await
        .ok()?;
    if info.code != 0 || info.truncated {
        return None;
    }
    let json = tool("/usr/bin/plutil")
        .run(
            "/",
            &["-convert", "json", "-o", "-", "-"],
            Opts {
                input: Some(&info.stdout),
                ..Default::default()
            },
        )
        .await
        .ok()?;
    if json.code != 0 || json.truncated {
        return None;
    }
    let volume: Value = serde_json::from_slice(&json.stdout).ok()?;
    is_internal_data(&volume).then_some(())
}

#[cfg(target_os = "macos")]
fn is_internal_data(volume: &Value) -> bool {
    volume["Internal"] == true && volume["MountPoint"] == DATA_VOLUME
}

/// The bot integration checkout can be on another mount. Only query its
/// volume, without walking the checkout or following bot links.
#[cfg(unix)]
fn integration_folders(home: &Path) -> Vec<PathBuf> {
    let root = crate::paths::bots_root(home);
    if crate::paths::real_bots_root(&root).is_err() {
        return Vec::new();
    }
    let Ok(bots) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    bots.flatten()
        .filter(|bot| bot.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|bot| bot.path().join("integration"))
        .filter(|path| sizes::lstat(path).is_some_and(|entry| entry.dir))
        .collect()
}

/// APFS clones and snapshots can keep blocks allocated after an unlink.
/// Measure the change seen by this user once per filesystem, even if the
/// workspace, profile and temporary folder all share it.
#[derive(Clone, Default)]
pub(super) struct FreeSpace {
    volumes: BTreeMap<u64, (PathBuf, u64, u64)>,
}

impl FreeSpace {
    #[cfg(target_os = "macos")]
    fn low_data_device(&self) -> Option<u64> {
        self.volumes.iter().find_map(|(&device, (path, free, _))| {
            (device != 0 && path == Path::new(DATA_VOLUME) && *free < TARGET_THRESHOLD)
                .then_some(device)
        })
    }

    fn read(path: &Path, root: sizes::Entry) -> Option<(u64, u64, u64)> {
        if !root.dir {
            return None;
        }
        let (free, total) = super::volume_space(path)?;
        let still = sizes::lstat(path)?;
        (still.dir && root.dev == still.dev && root.ino == still.ino && total > 0 && free <= total)
            .then_some((root.dev, free, total))
    }

    fn add(&mut self, path: PathBuf, (device, free, total): (u64, u64, u64)) {
        self.volumes.entry(device).or_insert((path, free, total));
    }

    /// Tool cache locations become known later. Preserve the original
    /// baseline for any volume already sampled before the first removal.
    pub(super) async fn include(&mut self, paths: impl FnOnce() -> Vec<PathBuf> + Send + 'static) {
        let mut next = self.clone();
        if let Ok(samples) = blocking(move || {
            for path in paths() {
                if let Some(root) = sizes::lstat(&path)
                    && !next.volumes.contains_key(&root.dev)
                    && let Some(sample) = Self::read(&path, root)
                {
                    next.add(path, sample);
                }
            }
            next
        })
        .await
        {
            *self = samples;
        }
    }

    fn increase(
        self,
        removed: bool,
        pressure: bool,
        read: impl Fn(&Path) -> Option<(u64, u64, u64)>,
    ) -> Option<u64> {
        if !removed {
            return Some(0);
        }
        self.volumes
            .into_iter()
            .filter_map(|(device, (path, before, total))| {
                // Growth on a healthy volume must not defer the next low-space check.
                if pressure && !under_pressure(before, total) {
                    return None;
                }
                let (current, after, _) = read(&path)?;
                (current == device).then(|| i128::from(after) - i128::from(before))
            })
            // A concurrent build can consume more than was recovered on a
            // different volume. Clamp only the net change across the pass.
            .reduce(i128::saturating_add)
            .map(|net| net.clamp(0, i128::from(u64::MAX)) as u64)
    }

    pub(super) async fn finish(self, service: &Desktop, removed: bool, pressure: bool) -> u64 {
        if !removed {
            return 0;
        }
        blocking(move || {
            self.increase(removed, pressure, |path| {
                Self::read(path, sizes::lstat(path)?)
            })
        })
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| {
            service.report(
                "skipped",
                json!({
                    "step":"available-space", "reason":"no_matching_volume"
                }),
            );
            0
        })
    }
}

/// Even a finished item may need another incremental build right away.
pub const MIN_ARTIFACT_IDLE_MS: u64 = 2 * 3_600_000;
// Keep the count exact even when many checkouts fail for the same reason.
const MAX_FAILURES: usize = 8;
const CHANNEL: &str = "disk-care:state";

pub(super) fn diagnostic(message: &str) -> String {
    crate::redact::secret_like(message.lines().next().unwrap_or_default())
        .chars()
        .take(512)
        .collect()
}

/// Report an incomplete auxiliary ledger separately from per-checkout
/// holds. Failure to read it does not authorize a cleanup or a command.
pub fn report_degraded(step: &str, reason: &str) {
    if let Ok(Care::Desktop(service)) = super::current() {
        service.report("degraded", json!({"step":step,"reason":reason}));
    } else {
        eprintln!("[disk-care] {step}: {reason}");
    }
}

/// A worker sweep runs outside the hourly tally. Keep the checkout name
/// and the first specific hold even when the output never moves.
pub fn report_build_hold(checkout: &Path, reason: &str) {
    let worker = checkout.file_name().and_then(|n| n.to_str());
    let reason = diagnostic(reason);
    if let Ok(Care::Desktop(service)) = super::current() {
        service.report(
            "kept",
            json!({"step":"worker-builds", "worker":worker, "reason":reason}),
        );
    } else {
        eprintln!("[disk-care] kept {worker:?}: {reason}");
    }
}

/// One line for each build folder deleted, by its place in the checkout.
pub(super) fn report_build_removed(checkout: &Path, entry: &str, bytes: u64) {
    if let Ok(Care::Desktop(service)) = super::current() {
        let worker = checkout.file_name().and_then(|n| n.to_str());
        service.report(
            "removed",
            json!({"step":"worker-builds", "worker":worker, "folder":entry, "sizeBytes":bytes}),
        );
    }
}

/// An item left in place for a known reason is different from an inspection
/// or removal failure. Keep the counts even if nothing could be removed.
#[derive(Debug, Default)]
pub struct Sweep {
    pub bytes: u64,
    pub count: usize,
    pub kept: BTreeMap<String, usize>,
    pub failed: usize,
    failure_details: Vec<Value>,
}

impl Sweep {
    pub fn keep(&mut self, reason: &str) {
        *self.kept.entry(reason.to_owned()).or_default() += 1;
    }

    pub fn totals(&self) -> (u64, usize) {
        (self.bytes, self.count)
    }

    pub fn add(&mut self, bytes: u64, count: usize) {
        self.bytes = self.bytes.saturating_add(bytes);
        self.count += count;
    }

    pub fn fail(&mut self, step: &str, error: &Fault) {
        self.record_failure(step, None, None, error);
    }

    pub fn fail_at(
        &mut self,
        step: &str,
        path: impl AsRef<Path>,
        branch: Option<&str>,
        error: &Fault,
    ) {
        self.record_failure(step, Some(path.as_ref()), branch, error);
    }

    fn record_failure(
        &mut self,
        step: &str,
        path: Option<&Path>,
        branch: Option<&str>,
        error: &Fault,
    ) {
        self.failed += 1;
        if self.failure_details.len() >= MAX_FAILURES {
            return;
        }
        // Use the same redacted scalar fields for runtime logs and the saved run.
        let mut details = json!({"step":step, "code":diagnostic(&error.code), "error":diagnostic(&error.message)});
        if let Some(path) = path {
            details["path"] = diagnostic(&path.to_string_lossy()).into();
        }
        if let Some(branch) = branch {
            details["branch"] = diagnostic(branch).into();
        }
        self.failure_details.push(details.clone());
        if let Ok(Care::Desktop(service)) = super::current() {
            // A pass can merge hundreds of individual candidate sweeps. Limit
            // their immediate log entries together, even before the merge.
            {
                let mut state = service.state.relock();
                if state.running.is_some() {
                    if state.failure_logs >= MAX_FAILURES {
                        return;
                    }
                    state.failure_logs += 1;
                }
            }
            service.report("failed", details);
        } else {
            eprintln!("[disk-care] failed {details}");
        }
    }

    pub fn merge(&mut self, other: Self) {
        self.add(other.bytes, other.count);
        self.failed += other.failed;
        let room = MAX_FAILURES - self.failure_details.len();
        self.failure_details
            .extend(other.failure_details.into_iter().take(room));
        for (reason, count) in other.kept {
            *self.kept.entry(reason).or_default() += count;
        }
    }
}

type Receipt = watch::Receiver<Option<Result<Value, Fault>>>;
type SessionFiles = fn(PathBuf) -> crate::server::Closing<'static, Option<Vec<String>>>;
type Pass = crate::server::Closing<'static, Result<Sweep, Fault>>;
struct DesktopHooks {
    artifacts: fn(Scope, u64, Option<u64>) -> Pass,
    worktrees: fn(Scope, u64, u64, &'static str) -> Pass,
    temps: fn(Scope, bool) -> Pass,
    watch_merged: fn(Scope),
    sessions: SessionFiles,
    paired: fn(&str, &Value),
}
static HOOKS: OnceLock<DesktopHooks> = OnceLock::new();

/// Install the higher layer's live index projection. A missing or unavailable
/// index keeps every terminal's history.
pub fn bind_desktop(
    sessions: SessionFiles,
    artifacts: fn(Scope, u64, Option<u64>) -> Pass,
    worktrees: fn(Scope, u64, u64, &'static str) -> Pass,
    temps: fn(Scope, bool) -> Pass,
    watch_merged: fn(Scope),
    paired: fn(&str, &Value),
) {
    let _ = HOOKS.set(DesktopHooks {
        sessions,
        artifacts,
        worktrees,
        temps,
        watch_merged,
        paired,
    });
}

fn broadcast(view: Value) {
    if let Some(hooks) = HOOKS.get() {
        (hooks.paired)(CHANNEL, &view);
    }
    crate::ipc::pages::broadcast(CHANNEL, view);
}

pub(super) fn prune_inputs(scope: &Scope) -> Result<u64, Fault> {
    tree::live(scope)?;
    let dir = momo_checks::check::checked_checks_dir().map_err(Fault::io)?;
    let bytes = momo_checks::check::prune_idle_inputs(&dir, now_ms(), || scope.cancelled());
    tree::live(scope)?;
    Ok(bytes)
}

pub(super) struct Desktop {
    pub(super) profile: PathBuf,
    automatic: bool,
    pub(super) isolated: bool,
    refresh: tokio::sync::Mutex<()>,
    pub(super) retry: watch::Sender<Option<u64>>,
    pub(super) scope: Scope,
    pub(super) cleanup: rules::DesktopCleanup,
    state: Mutex<State>,
    log: Box<dyn Fn(Value) + Send + Sync>,
}

struct State {
    saved: RunState,
    running: Option<Receipt>,
    failures: u32,
    failure_logs: usize,
    generation: u64,
    invalid: bool,
}

impl State {
    fn view(&self, automatic: bool) -> Value {
        json!({
            "automatic":automatic, "running":self.running.is_some(),
            "usage":self.saved.usage, "lastRun":self.saved.last_run
        })
    }
}

/// One owner per desktop generation. A replacement process reads the last completed
/// run again, then schedules its own launch sweep.
pub fn open_desktop(
    profile: &Path,
    automatic: bool,
    isolated: bool,
    log: impl Fn(Value) + Send + Sync + 'static,
) -> Result<(), Fault> {
    let saved = run_state::read(profile);
    let mut slot = CARE.relock();
    if let Some(owner) = slot.as_ref() {
        match owner {
            Care::Desktop(service) if service.profile == profile => return Ok(()),
            Care::Hosted(port) if port.is_closed() => {}
            _ => return Err(Fault::new("instance_open", "Disk care is already running")),
        }
    }
    let service = Arc::new(Desktop {
        profile: profile.to_owned(),
        automatic,
        isolated,
        scope: Scope::detached(),
        cleanup: rules::DesktopCleanup::new(automatic && !isolated),
        state: Mutex::new(State {
            saved,
            running: None,
            failures: 0,
            failure_logs: 0,
            generation: 0,
            invalid: false,
        }),
        refresh: Default::default(),
        retry: watch::channel(None).0,
        log: Box::new(log),
    });
    let owner = Care::Desktop(service.clone());
    *slot = Some(owner.clone());
    if automatic {
        if !isolated {
            rules::start_desktop(&service);
            if let Some(hooks) = HOOKS.get() {
                (hooks.watch_merged)(service.scope.clone());
            }
        }
        let pressure = (!isolated).then(|| Pressure {
            folders: Vec::new(), // Desktop volumes are resolved at each reading.
            below_bytes: None,
            samples: Default::default(),
        });
        owner.schedule(pressure);
    }
    Ok(())
}

/// An independent rules pass changed what the last measurement described.
pub fn invalidate_usage() {
    if let Ok(Care::Desktop(service)) = super::current() {
        let mut state = service.state.relock();
        state.generation = state.generation.wrapping_add(1);
        state.invalid = true;
    }
}

pub async fn close_desktop() {
    let (service, receipt) = {
        let mut slot = CARE.relock();
        let Some(Care::Desktop(service)) = slot.as_ref() else {
            return;
        };
        let state = service.state.relock();
        service.scope.cancel();
        let receipt = state.running.clone();
        drop(state);
        let service = service.clone();
        slot.take();
        (service, receipt)
    };
    service.cleanup.drain().await;
    if let Some(mut done) = receipt {
        let _ = done.wait_for(Option::is_some).await;
    }
}

#[derive(Default)]
struct Tally {
    actions: Vec<Value>,
    totals: Sweep,
    freed: u64,
}

impl Tally {
    fn summary(self, trigger: &str, started: u64) -> Value {
        json!({
            "trigger":trigger, "startedAt":started, "endedAt":now_ms(),
            "actions":self.actions, "freedBytes":self.freed,
            "kept":self.totals.kept.values().sum::<usize>(), "keptReasons":self.totals.kept,
            "failed":self.totals.failed, "failureDetails":self.totals.failure_details
        })
    }

    fn record(&mut self, kind: &str, sweep: Sweep) -> Value {
        let details = json!({
            "kind":kind, "bytes":sweep.bytes, "count":sweep.count,
            "kept":sweep.kept.values().sum::<usize>(), "keptReasons":sweep.kept, "failed":sweep.failed
        });
        self.totals.merge(sweep);
        self.actions.push(details.clone());
        details
    }

    fn add(&mut self, kind: &str, bytes: u64, count: usize) {
        self.totals.add(bytes, count);
        self.actions
            .push(json!({"kind":kind, "bytes":bytes, "count":count}));
    }
}

impl Desktop {
    pub(super) fn state(&self) -> Value {
        self.state.relock().view(self.automatic)
    }

    /// A read never starts a cleanup. Collapse simultaneous status requests and
    /// discard a measurement if a cleanup started while its walk was running.
    pub(super) async fn snapshot(&self) -> Result<Value, Fault> {
        let _refresh = self.refresh.lock().await;
        tree::live(&self.scope)?;
        let roots = if self.isolated {
            Vec::new()
        } else {
            let checks = self.automatic;
            blocking(move || usage::current_roots(checks)).await??
        };
        let generation = {
            let state = self.state.relock();
            let current = roots.iter().all(|(id, path)| {
                state.saved.usage["parts"].as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .any(|row| row["id"] == *id && row["path"].as_str() == Some(path.as_str()))
                })
            });
            let fresh = state.saved.usage["measuredAt"]
                .as_u64()
                .and_then(|at| now_ms().checked_sub(at))
                .is_some_and(|age| age < USAGE_TTL_MS);
            if state.running.is_some() || (fresh && !state.invalid && current) {
                return Ok(state.view(self.automatic));
            }
            state.generation
        };
        let cwd = std::env::current_dir()
            .map_err(Fault::io)?
            .to_string_lossy()
            .into_owned();
        let caches = if self.isolated {
            Vec::new()
        } else {
            cache_policy::system_caches(cwd.clone(), &self.scope)
                .await
                .unwrap_or_else(|error| {
                    self.report(
                        "failed",
                        json!({"step":"status-caches","error":diagnostic(&error.message)}),
                    );
                    Vec::new()
                })
        };
        let usage = usage::desktop(
            &self.profile,
            None,
            cwd,
            &caches,
            self.isolated,
            self.automatic && !self.isolated,
            &self.scope,
        )
        .await?;
        tree::live(&self.scope)?;
        let mut state = self.state.relock();
        if generation == state.generation {
            state.saved.usage = usage;
            state.invalid = false;
        }
        Ok(state.view(self.automatic))
    }

    pub(super) fn report(&self, message: &str, mut details: Value) {
        // The runtime logger accepts scalar fields only. Preserve structured
        // counts in state.json and serialize just the log copy.
        if details["keptReasons"].is_object() {
            details["keptReasons"] = Value::String(details["keptReasons"].to_string());
        }
        (self.log)(json!({"source":"disk-care", "message":message, "details":details}));
    }

    pub(super) fn pressure(self: &Arc<Self>) {
        if !self.scope.cancelled() {
            self.start("pressure");
        }
    }

    fn start(self: &Arc<Self>, trigger: &'static str) -> Receipt {
        let mut state = self.state.relock();
        if self.scope.cancelled() {
            return watch::channel(Some(Err(Fault::cancelled()))).1;
        }
        if let Some(receipt) = &state.running {
            self.report("joined", json!({"trigger":trigger}));
            return receipt.clone();
        }
        let (send, receipt) = watch::channel(None);
        state.generation = state.generation.wrapping_add(1);
        state.failure_logs = 0;
        state.running = Some(receipt.clone());
        broadcast(state.view(self.automatic));
        let service = self.clone();
        tokio::spawn(async move {
            // Release the receipt even if a task fails so later runs never
            // join a sweep that can no longer send its answer.
            let runner = service.clone();
            let result = tokio::spawn(async move { runner.perform(trigger).await })
                .await
                .map_err(Fault::io)
                .and_then(|result| result);
            if let Err(error) = &result
                && !service.scope.cancelled()
            {
                service.report(
                    "failed",
                    json!({"step":"run","trigger":trigger,"error":diagnostic(&error.message)}),
                );
            }
            let mut state = service.state.relock();
            state.running.take();
            if service.scope.cancelled() {
                send.send_replace(Some(Err(Fault::cancelled())));
                return;
            }
            let view = state.view(service.automatic);
            broadcast(view.clone());
            let result = result.map(|()| view);
            if service.automatic {
                // Charge the shared run once, including manual and pressure
                // requests outside the timer. A success cancels any retry.
                let delay = super::next_delay(&result, &mut state.failures);
                service.retry.send_replace(
                    (delay < super::HOURLY_MS).then(|| now_ms().saturating_add(delay)),
                );
            }
            send.send_replace(Some(result));
        });
        receipt
    }

    pub(super) async fn run(self: &Arc<Self>, trigger: &'static str) -> Result<Value, Fault> {
        tree::live(&self.scope)?;
        let mut receipt = self.start(trigger);
        tokio::select! {
            biased;
            _ = self.scope.on_cancel() => Err(Fault::cancelled()),
            result = receipt.wait_for(Option::is_some) => {
                result.map_err(Fault::internal)?.clone().ok_or_else(Fault::cancelled)?
            }
        }
    }

    async fn workspace_steps(
        &self,
        hooks: &DesktopHooks,
        started: u64,
        trigger: &'static str,
        target_device: Option<u64>,
        tally: &mut Tally,
    ) -> Result<(), Fault> {
        let pressure = trigger == "pressure";
        let cutoff = started.saturating_sub(MIN_ARTIFACT_IDLE_MS);
        let artifacts = if pressure {
            started.saturating_sub(PRESSURE_IDLE_MS)
        } else {
            cutoff
        };
        // Reclaim long-idle Cargo targets first. Keep one artifacts row in
        // the saved summary even if the ordinary sweep fails later.
        let mut early = None;
        if let Some(device) = target_device {
            tree::live(&self.scope)?;
            let idle = started.saturating_sub(TARGET_IDLE_MS);
            let sweep = (hooks.artifacts)(self.scope.clone(), idle, Some(device)).await;
            tree::live(&self.scope)?;
            match sweep {
                Ok(result) => early = Some(result),
                Err(error) => tally.totals.fail("idle-targets", &error),
            }
        }
        for (kind, run) in [
            ("temp-folders", (hooks.temps)(self.scope.clone(), pressure)),
            (
                "worktree-landed",
                (hooks.worktrees)(self.scope.clone(), cutoff, artifacts, trigger),
            ),
            (
                "artifacts",
                (hooks.artifacts)(self.scope.clone(), artifacts, None),
            ),
        ] {
            if kind == "artifacts" && cfg!(windows) {
                continue;
            }
            tree::live(&self.scope)?;
            // The pool owns the claim until the action has actually stopped.
            // Cancellation reaches the hook through its scope. Drain its
            // answer before releasing the desktop generation.
            let mut sweep = run.await;
            tree::live(&self.scope)?;
            if kind == "artifacts"
                && let Some(mut targets) = early.take()
            {
                match sweep {
                    Ok(result) => targets.merge(result),
                    Err(error) => targets.fail(kind, &error),
                }
                sweep = Ok(targets);
            }
            match sweep {
                Ok(result) => self.report(kind, tally.record(kind, result)),
                Err(error) => {
                    tally.totals.fail(kind, &error);
                }
            }
        }
        Ok(())
    }

    async fn perform(&self, trigger: &'static str) -> Result<(), Fault> {
        tree::live(&self.scope)?;
        let started = now_ms();
        let generation = self.state.relock().generation;
        let mut tally = Tally::default();
        let checks = self.automatic && !self.isolated;
        let mut baseline = FreeSpace::default();
        if !self.isolated {
            let profile = self.profile.clone();
            baseline
                .include(move || {
                    let home = crate::paths::momo_home();
                    let mut paths = pressure_folders(&profile, checks);
                    paths.push(crate::paths::legacy_worktrees_root(&home));
                    #[cfg(unix)]
                    paths.extend(integration_folders(&home));
                    paths
                })
                .await;
        }
        if !self.isolated
            && (self.automatic || trigger == "user")
            && let Some(hooks) = HOOKS.get()
        {
            #[cfg(target_os = "macos")]
            let target_device = if let Some(device) = baseline.low_data_device() {
                internal_data(&self.scope).await.map(|()| device)
            } else {
                None
            };
            #[cfg(not(target_os = "macos"))]
            let target_device = None;
            self.workspace_steps(hooks, started, trigger, target_device, &mut tally)
                .await?;
        }
        if checks {
            let scope = self.scope.clone();
            let (inputs, runs, sweep) = blocking(move || {
                tree::live(&scope)?;
                let temp = temp_sweep::sweep_report(&std::env::temp_dir(), SystemTime::now());
                let inputs = prune_inputs(&scope);
                #[cfg(target_os = "macos")]
                let runs = momo_checks::check::checked_checks_dir().map_or((0, 0), |dir| {
                    momo_checks::check::prune_idle_runs(&dir, now_ms(), || scope.cancelled())
                });
                #[cfg(not(target_os = "macos"))]
                let runs = (0_u64, 0_usize);
                tree::live(&scope)?;
                Ok::<_, Fault>((inputs, runs, temp))
            })
            .await??;
            if let Err(error) = self.terminal_history(&mut tally).await {
                tree::live(&self.scope)?;
                tally.totals.fail("terminal-history", &error);
            }
            if sweep.count > 0 || sweep.failed > 0 {
                self.report(
                    "app-temp",
                    json!({"removed":sweep.count,"bytes":sweep.bytes,"failed":sweep.failed}),
                );
                tally.record("app-temp", sweep);
            }
            match inputs {
                Ok(bytes) if bytes > 0 => {
                    self.report("check-inputs", json!({"bytes":bytes}));
                    tally.add("check-inputs", bytes, 1);
                }
                Err(error) => tally.totals.fail("check-inputs", &error),
                _ => {}
            }
            if runs.1 > 0 {
                self.report("check-runs", json!({"removed":runs.1,"bytes":runs.0}));
                tally.add("check-runs", runs.0, runs.1);
            }
        }

        tree::live(&self.scope)?;
        let cwd = std::env::current_dir()
            .map_err(Fault::io)?
            .to_string_lossy()
            .into_owned();
        let file = self.profile.join("disk-care/sizes.json");
        let (reading, reused) = blocking(move || sizes::open(&file, now_ms() as f64)).await?;
        let caches = if self.isolated {
            Vec::new()
        } else {
            match cache_policy::system_caches(cwd.clone(), &self.scope).await {
                Ok(caches) => caches,
                Err(error) => {
                    tally.totals.fail("caches", &error);
                    Vec::new()
                }
            }
        };
        if !caches.is_empty() {
            let paths = caches.iter().map(|item| PathBuf::from(&item.dir)).collect();
            baseline.include(move || paths).await;
        }
        let mut holds = None;
        for item in &caches {
            tree::live(&self.scope)?;
            if let Err(error) = self.cache(item, reading, &mut holds, &mut tally).await {
                tally
                    .totals
                    .fail_at(item.cache.action, &item.dir, None, &error);
            }
        }

        tree::live(&self.scope)?;
        tally.freed = baseline
            .finish(self, tally.totals.count > 0, trigger == "pressure")
            .await;
        let usage = usage::desktop(
            &self.profile,
            Some(reading),
            cwd,
            &caches,
            self.isolated,
            checks,
            &self.scope,
        )
        .await;
        let scope = self.scope.clone();
        let measured = match usage {
            Ok(usage) => {
                self.report("usage", json!({"reused":reused}));
                if let Err(error) =
                    blocking(move || sizes::save(reading, now_ms() as f64, &scope)).await?
                {
                    tally.totals.fail("usage", &error);
                }
                usage
            }
            Err(error) => {
                tally.totals.fail("usage", &error);
                self.state.relock().saved.usage.clone()
            }
        };
        tree::live(&self.scope)?;
        let saved = RunState {
            usage: measured,
            last_run: tally.summary(trigger, started),
        };
        self.report("run", saved.last_run.clone());
        {
            let mut state = self.state.relock();
            state.saved = saved.clone();
            if state.generation == generation {
                state.invalid = false;
            }
        }
        let profile = self.profile.clone();
        let scope = self.scope.clone();
        blocking(move || {
            tree::live(&scope)?;
            run_state::save(&profile, &saved)
        })
        .await?
    }

    async fn terminal_history(&self, tally: &mut Tally) -> Result<(), Fault> {
        let Some(hooks) = HOOKS.get() else {
            return Ok(());
        };
        let sessions = tokio::select! {
            biased;
            _ = self.scope.on_cancel() => return Err(Fault::cancelled()),
            files = tokio::time::timeout(std::time::Duration::from_secs(60), (hooks.sessions)(self.profile.clone())) => files.ok().flatten(),
        };
        let Some(sessions) = sessions else {
            self.report(
                "skipped",
                json!({"step":"terminal-history","reason":"session_index_unavailable"}),
            );
            return Ok(());
        };
        let folder = self.profile.join(crate::termhistory::FOLDER);
        let scope = self.scope.clone();
        let swept = blocking(move || {
            tree::live(&scope)?;
            Ok::<_, Fault>(crate::termhistory::sweep(
                &folder,
                Some(&sessions),
                SystemTime::now(),
            ))
        })
        .await??;
        if swept.removed > 0 {
            tally.add("terminal-history", swept.bytes, swept.removed);
            self.report("terminal-history", json!(swept));
        }
        Ok(())
    }

    async fn cache(
        &self,
        item: &cache_policy::Located,
        reading: u64,
        holds: &mut Option<cache_policy::Holds>,
        tally: &mut Tally,
    ) -> Result<(), Fault> {
        let bytes = |reading| {
            let scope = self.scope.clone();
            let dir = item.dir.clone();
            blocking(move || sizes::bytes(reading, &dir, true, &scope).map(|s| s.bytes))
        };
        let before = bytes(Some(reading)).await??;
        if before <= item.cache.max_bytes {
            return Ok(());
        }
        if item.cache.check_processes && holds.is_none() {
            *holds = Some(cache_policy::system_holds(&self.scope).await?);
        }
        let reason = match holds.as_ref().and_then(|h| h.reason(item.cache.part)) {
            Some(reason) => Some(reason),
            None => cache_policy::clear_system(item, self.scope.clone()).await?,
        };
        if let Some(reason) = reason {
            tally.totals.keep(reason);
            self.report("kept", json!({"path":item.dir,"reason":reason}));
        } else {
            let removed = before.saturating_sub(bytes(None).await??);
            tally.add(item.cache.action, removed, usize::from(removed > 0));
            self.report(item.cache.action, json!({"path":item.dir,"bytes":removed}));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn external_development_roots_drive_pressure_usage_and_cleanup() {
        // Isolate the process-wide settings from other desktop and Git fixtures.
        const FIXTURE: &str = "MOMO_TEST_DISK_EXTERNAL_ROOTS";
        let Some(root) = std::env::var_os(FIXTURE).map(PathBuf::from) else {
            let dir = tempfile::tempdir().unwrap();
            let root = PathBuf::from(crate::fs::disk::spelled(
                &dir.path().canonicalize().unwrap(),
            ));
            for path in [
                root.join("external").join("momo").join("workspaces"),
                root.join("cache").join("checks"),
                root.join("profile"),
            ] {
                std::fs::create_dir_all(&path).unwrap();
                std::fs::write(path.join("fixture"), [42; 8192]).unwrap();
            }
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "disk::care::tests::external_development_roots_drive_pressure_usage_and_cleanup",
                ])
                .env(FIXTURE, &root)
                .env_remove("MOMO_TEST_MOMO_HOME")
                .env_remove("MOMO_PRIVATE_HOME")
                .env("HOME", root.join("home"))
                .env("USERPROFILE", root.join("home"))
                .env("PI_CODING_AGENT_DIR", root.join("agent"))
                .env("MOMO_WORKSPACES_HOME", root.join("external"))
                .env("MOMO_CHECKS_DIR", root.join("cache").join("checks"))
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}{stderr}"
            );
            return;
        };
        let worktrees = root.join("external").join("momo").join("workspaces");
        let checks = root.join("cache").join("checks");
        let profile = root.join("profile");
        let pressure = Pressure {
            folders: pressure_folders(&profile, true),
            below_bytes: None,
            samples: Default::default(),
        };
        assert!(pressure.folders.contains(&worktrees));
        assert!(pressure.folders.contains(&checks));
        let read = |folder: &Path| {
            if folder == worktrees {
                Some((100, 1000))
            } else {
                (folder == checks).then_some((1, 1000))
            }
        };
        assert_eq!(
            pressure.sample(&pressure.folders, read),
            Some((1, 1000, false))
        );
        // Losing the workspace volume cannot look like the cache lost 99 bytes.
        let mut remaining = pressure.folders.clone();
        remaining.retain(|folder| *folder != worktrees);
        assert_eq!(pressure.sample(&remaining, read), Some((1, 1000, false)));
        let scope = Scope::detached();
        let usage = usage::desktop(&profile, None, String::new(), &[], false, true, &scope)
            .await
            .unwrap();
        for path in [&worktrees, &checks] {
            assert!(
                usage["parts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|part| part["path"] == json!(path) && part["bytes"].as_u64().unwrap() > 0)
            );
        }
        assert_eq!(prune_inputs(&scope).unwrap(), 0);
        assert_eq!(std::fs::read(checks.join("fixture")).unwrap(), [42; 8192]);
        let isolated = usage::desktop(&profile, None, String::new(), &[], true, false, &scope)
            .await
            .unwrap();
        assert_eq!(
            isolated["parts"][0]["path"],
            json!(profile.join("momo").join("workspaces"))
        );
        assert!(
            isolated["parts"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["id"] != "checks")
        );
    }

    #[tokio::test]
    async fn cleanup_failure_survives_the_temp_scan_and_run_summary() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let profile = tempfile::tempdir().unwrap();
        let missing = profile.path().join("absent");
        let (_, scan) = super::super::temp_cleanup::scan_in(
            profile.path(),
            &missing,
            SystemTime::now(),
            false,
            #[cfg(target_os = "macos")]
            |_| Ok(()),
            #[cfg(target_os = "macos")]
            |_| false,
        );
        let mut sweep = Sweep::default();
        sweep.merge(scan);
        let mut tally = Tally::default();
        tally.record("temp-folders", sweep);
        let run = tally.summary("startup", 1);
        assert_eq!(run["failed"], 1);
        assert_eq!(run["failureDetails"][0]["path"], json!(missing));
        assert_eq!(run["failureDetails"][0]["code"], "unreadable");
    }

    #[tokio::test]
    async fn cleanup_failure_limits_apply_across_candidates_before_and_after_merge() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let profile = tempfile::tempdir().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let recorded = log.clone();
        open_desktop(profile.path(), false, true, move |row| {
            recorded.relock().push(row)
        })
        .unwrap();
        let Care::Desktop(service) = super::super::current().unwrap() else {
            unreachable!()
        };
        service.state.relock().running = Some(watch::channel(None).1);
        let mut tally = Tally::default();
        for _ in 0..2 {
            let mut workers = Sweep::default();
            for _ in 0..MAX_FAILURES + 1 {
                let mut worker = Sweep::default();
                worker.fail_at(
                    "worker-branch",
                    "/repo/token=hidden",
                    Some("momo/agent/password=hidden"),
                    &Fault::new("git", "cannot lock ref token=hidden\nprivate next line"),
                );
                workers.merge(worker);
            }
            tally.record("worktree-landed", workers);
        }
        service.state.relock().running.take();
        let saved = RunState {
            usage: Value::Null,
            last_run: tally.summary("startup", 0),
        };
        run_state::save(profile.path(), &saved).unwrap();
        let run = run_state::read(profile.path()).last_run;
        assert_eq!(run["failed"], 2 * (MAX_FAILURES + 1));
        let failures = run["failureDetails"].as_array().unwrap();
        assert_eq!(failures.len(), MAX_FAILURES);
        assert_eq!(log.relock().len(), MAX_FAILURES);
        for (row, failure) in log.relock().iter().zip(failures) {
            assert_eq!(row["message"], "failed");
            assert_eq!(&row["details"], failure);
            assert_eq!(failure["code"], "git");
            for field in ["path", "branch", "error"] {
                assert!(failure[field].as_str().unwrap().contains("[redacted]"));
            }
            assert!(!row.to_string().contains("hidden"));
            assert!(!row.to_string().contains("private next line"));
        }
        close_desktop().await;
    }

    #[test]
    fn unmeasured_removals_do_not_start_the_pressure_cooldown() {
        let mut tally = Tally::default();
        tally.add("artifacts", 16 << 30, 1);
        let run = tally.summary("pressure", 1);
        assert_eq!(run["actions"][0]["bytes"], 16_u64 << 30);
        assert_eq!(run["freedBytes"], 0);
        let now = run["endedAt"].as_u64().unwrap();
        assert!(super::super::can_check_pressure(
            &json!({"lastRun":run}),
            now
        ));
    }

    #[test]
    fn only_same_volume_gains_count_once_and_pressure_uses_the_low_volumes() {
        const GIB: u64 = 1 << 30;
        let before = || {
            let mut meter = FreeSpace::default();
            meter.add("workspace".into(), (1, 14 * GIB, 926 * GIB));
            meter.add("temp".into(), (1, 15 * GIB, 926 * GIB));
            meter.add("profile".into(), (2, 90 * GIB, 400 * GIB));
            meter.add("inputs".into(), (3, 9 * GIB, 200 * GIB));
            meter.add("tools".into(), (4, 8 * GIB, 200 * GIB));
            meter.add("unreadable".into(), (5, 4 * GIB, 200 * GIB));
            meter
        };
        let after = |path: &Path| match path.to_str().unwrap() {
            "workspace" => Some((1, 16 * GIB, 926 * GIB)),
            "profile" => Some((2, 96 * GIB, 400 * GIB)),
            "inputs" => Some((3, 7 * GIB, 200 * GIB)),
            // A different volume appeared at the same path.
            "tools" => Some((6, 100 * GIB, 200 * GIB)),
            "unreadable" => None,
            _ => panic!("duplicate volume"),
        };
        assert_eq!(before().increase(true, false, after), Some(6 * GIB));
        assert_eq!(before().increase(true, true, after), Some(0));
        assert_eq!(
            before().increase(true, true, |path| {
                if path == Path::new("inputs") {
                    Some((3, 8 * GIB, 200 * GIB))
                } else {
                    after(path)
                }
            }),
            Some(GIB)
        );
        assert_eq!(before().increase(false, true, after), Some(0));
        assert_eq!(before().increase(true, true, |_| None), None);
    }

    #[cfg(unix)]
    #[test]
    fn bot_integration_volumes_are_included_without_following_links() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let root = crate::paths::bots_root(home.path());
        let checkout = root.join("first/integration");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::create_dir_all(root.join("second/other")).unwrap();
        symlink(root.join("first"), root.join("alias")).unwrap();
        symlink(&checkout, root.join("second/integration")).unwrap();
        assert_eq!(integration_folders(home.path()), vec![checkout]);
    }

    #[test]
    fn shared_blocks_and_concurrent_builds_can_leave_no_net_gain() {
        let mut tally = Tally::default();
        let mut builds = Sweep::default();
        builds.add(100_000, 2);
        tally.record("artifacts", builds);
        let mut baseline = FreeSpace::default();
        baseline.add("workspace".into(), (42, 500, 1_000));
        tally.freed = baseline
            .increase(tally.totals.count > 0, true, |_| Some((42, 400, 1_000)))
            .unwrap();
        let run = tally.summary("pressure", 1);
        assert_eq!(run["actions"][0]["bytes"], 100_000);
        assert_eq!(run["actions"][0]["count"], 2);
        assert_eq!(run["freedBytes"], 0);
        let now = run["endedAt"].as_u64().unwrap();
        assert!(super::super::can_check_pressure(
            &json!({"lastRun":run}),
            now
        ));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn pressure_samples_the_data_volume_even_when_all_momo_paths_are_external() {
        let paths = pressure_folders(Path::new("/Volumes/External/profile"), true);
        assert!(paths.contains(&PathBuf::from("/System/Volumes/Data")));
        let sample = |free| {
            let mut baseline = FreeSpace::default();
            baseline.add("/Volumes/External".into(), (1, 1, 240 << 30));
            assert_eq!(baseline.low_data_device(), None);
            baseline.add(DATA_VOLUME.into(), (2, free, 240 << 30));
            baseline.low_data_device()
        };
        assert_eq!(sample(15 << 30), None);
        assert_eq!(sample((15 << 30) - 1), Some(2));
        assert!(is_internal_data(
            &json!({"MountPoint":DATA_VOLUME, "Internal":true})
        ));
        assert!(!is_internal_data(
            &json!({"MountPoint":DATA_VOLUME, "Internal":false})
        ));
        assert!(!is_internal_data(&json!({"MountPoint":DATA_VOLUME})));
        assert!(!is_internal_data(
            &json!({"MountPoint":"/", "Internal":true})
        ));
    }

    #[test]
    fn a_926_gib_volume_with_14_gib_free_is_under_pressure() {
        let gib = 1 << 30;
        assert!(under_pressure(14 * gib, 926 * gib));
        assert!(!under_pressure(64 * gib, 926 * gib));
        assert!(under_pressure(23 * gib, 228 * gib));
        assert!(!under_pressure(24 * gib, 228 * gib));
        assert!(under_pressure(39 * gib, 400 * gib));
        assert!(!under_pressure(40 * gib, 400 * gib));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn independent_steps_save_holds_failures_and_actual_grace_periods() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let profile = tempfile::tempdir().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let recorded = log.clone();
        open_desktop(profile.path(), false, true, move |row| {
            recorded.relock().push(row)
        })
        .unwrap();
        let Care::Desktop(service) = super::super::current().unwrap() else {
            unreachable!()
        };
        let mut failed = Sweep::default();
        super::super::temp_cleanup::removal_failed(
            &mut failed,
            "worker-scratch",
            Path::new("/tmp/slot"),
            std::io::Error::other("read only"),
        );
        assert_eq!(failed.failed, 1);
        assert!(
            log.relock()
                .iter()
                .any(|row| row["details"]["code"] == "remove_failed"
                    && row["details"]["path"] == "/tmp/slot"
                    && row["details"]["error"] == "worker-scratch: read only")
        );
        report_build_hold(Path::new("repo/worker"), "open_file");
        assert!(
            log.relock()
                .iter()
                .any(|row| row["details"]["worker"] == "worker"
                    && row["details"]["reason"] == "open_file")
        );
        report_build_removed(Path::new("repo/worker"), "native/target", 7);
        assert!(log.relock().iter().any(|row| row["message"] == "removed"
            && row["details"]
                == json!({"step":"worker-builds","worker":"worker","folder":"native/target","sizeBytes":7})));
        const START: u64 = 48 * 3_600_000;
        let hooks = DesktopHooks {
            sessions: |_| Box::pin(async { None }),
            paired: |_, _| {},
            watch_merged: |_| {},
            temps: |_, _| Box::pin(async { Err(Fault::internal("one unreadable folder")) }),
            worktrees: |_, cutoff, _, _| {
                Box::pin(async move {
                    assert_eq!(START - cutoff, 7_200_000);
                    let mut landed = Sweep::default();
                    landed.keep("unmerged");
                    landed.keep("unmerged");
                    landed.keep("session_or_item");
                    Ok(landed)
                })
            },
            artifacts: |_, cutoff, device| {
                Box::pin(async move {
                    let mut outputs = Sweep::default();
                    if let Some(device) = device {
                        assert_eq!(device, 7);
                        assert_eq!(START - cutoff, 24 * 3_600_000);
                        outputs.add(123, 1);
                        return Ok(outputs);
                    }
                    outputs.keep("recent_activity");
                    outputs.add(START - cutoff, 1);
                    Ok(outputs)
                })
            },
        };
        for (trigger, grace) in [
            ("user", 7_200_000),
            ("hourly", 7_200_000),
            ("pressure", 1_800_000),
        ] {
            let mut tally = Tally::default();
            service
                .workspace_steps(&hooks, START, trigger, None, &mut tally)
                .await
                .unwrap();
            let mut baseline = FreeSpace::default();
            baseline.add("workspace".into(), (1, 100, 100_000_000));
            tally.freed = baseline
                .increase(tally.totals.count > 0, trigger == "pressure", |_| {
                    Some((1, 100 + grace, 100_000_000))
                })
                .unwrap();
            let state = RunState {
                usage: Value::Null,
                last_run: tally.summary(trigger, START),
            };
            run_state::save(profile.path(), &state).unwrap();
            let run = run_state::read(profile.path()).last_run;
            assert_eq!(run["freedBytes"], grace);
            assert_eq!(run["actions"][1]["bytes"], grace);
            assert_eq!(run["failed"], 1);
            assert_eq!(run["kept"], 4);
            assert_eq!(
                run["keptReasons"],
                json!({"unmerged":2,"session_or_item":1,"recent_activity":1})
            );
        }
        let mut low = Tally::default();
        service
            .workspace_steps(&hooks, START, "pressure", Some(7), &mut low)
            .await
            .unwrap();
        assert_eq!(low.actions.len(), 2);
        assert_eq!(low.actions[1]["kind"], "artifacts");
        assert_eq!(low.actions[1]["bytes"], 1_800_123);
        assert_eq!(low.actions[1]["count"], 2);
        assert!(
            log.relock()
                .iter()
                .any(
                    |row| row["details"]["keptReasons"].as_str().is_some_and(|text| {
                        serde_json::from_str::<Value>(text).unwrap()["unmerged"] == 2
                    })
                )
        );
        close_desktop().await;
    }
}
