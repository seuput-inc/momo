//! The provider CLIs' lifecycle (owner's requirement #147, 3 Dec 2026: "CLI 없으면 알아서 설치 및 자동 업데이트까지"):
//! find, install when missing, check and update the CLIs Momo's CLI adapters run (`claude`, `codex`, `agy`; the
//! names and version flags are [`cli_descriptor`]'s, the one table every adapter resolves through).
//!
//! - **Install when missing.** [`ensure_cli_available`] is awaited where a missing CLI would otherwise fail: a CLI
//!   account's sign-in (Settings › Accounts, first run, and a paired device's sign-in, which runs on the host), a
//!   session's start or resume (chats, bots, workers), the account's live model catalog, and the explicit Install
//!   action. It installs the vendor's official standalone build ([`recipes`]) into `<userData>/cli-tools`
//!   ([`layout`]), checks it runs, and answers its path; discovery ([`DiscoveryEnv::from_host`]) finds it at once, so
//!   the caller carries on without a restart. Callers for the same CLI share one install, which runs as the
//!   manager's own task: a caller that stops waiting (a timed-out model refresh) neither cancels it nor leaves the
//!   CLI shown as installing, and every caller gets its outcome.
//! - **Updates.** "Keep tools up to date" (`toolsAutoUpdate`, on unless stored `false`; the one switch the
//!   minimal-settings rule allows for every tool update) lets a timer check every CLI that is installed: a first pass
//!   at launch, then every [`CHECK_INTERVAL`], each CLI at most once per interval across restarts
//!   (`lastCheckedAt` in `state.json`). "Check for updates" and "Update now" work either way.
//! - **Running sessions are never broken.** Every CLI child is counted while it runs ([`track_cli`], held by the
//!   process tree of `spawn_cli_child`), and every open session holds the managed version its runtime keeps the
//!   path of ([`resolve_or_install`] answers the hold; dropped with the session). A managed update installs a new
//!   version folder beside the running one and switches `current` atomically; a superseded version is removed only
//!   once no process runs it and no open session holds it, so the next turn of an open chat still finds its
//!   executable. Promoting a version and every removal run under the same per-CLI lock, which re-reads `current`
//!   and the uses inside it. Only a CLI's own updater on a person's copy replaces files in place; it waits while a
//!   process of that CLI runs (`deferred_in_use`) and starts by itself when the last one ends — an automatic one
//!   only while "Keep tools up to date" is still on. It never runs beside the tool-CLI updater's run on the same
//!   tool ([`system_update_lock`]).
//! - **The person's copy first.** A healthy, current copy on PATH is used as it is. An outdated one is updated by its
//!   own updater when it has one and its folder is the person's; otherwise (read-only, Homebrew's, npm's, or the
//!   updater failed) Momo installs its managed copy and prefers it while it is newer (`source: managed`).
//! - **Credentials stay.** Nothing here sets `HOME`/`USERPROFILE` or touches a CLI's config folder: installing or
//!   updating never signs an account out, and Claude Code keeps reading its macOS Keychain item.

pub mod io;
pub mod ipc;
pub mod layout;
pub mod recipes;
#[cfg(test)]
mod tests;
pub mod versions;

use crate::relock::{Relock, RelockRw};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, RwLock, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use self::io::{CliIo, SystemIo};
use self::layout::{Layout, dir_writable, make_executable};
use self::recipes::{Payload, Platform, Release};
use self::versions::is_newer;
use crate::agent::backends::detect::{DiscoveryEnv, cli_descriptor, detect_cli_in};
use crate::agent::types::{BackendId, ProviderCliKind};

/// The provider CLIs Momo installs and updates: every [`ProviderCliKind`] with an executable ([`cli_descriptor`]).
pub const MANAGED: [ProviderCliKind; 3] = [
    ProviderCliKind::ClaudeCode,
    ProviderCliKind::Codex,
    ProviderCliKind::Antigravity,
];

/// How often an installed CLI is checked for a newer version.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Tokio's timer can pause during system sleep. Recheck elapsed wall time locally, so a long sleep
/// costs at most five seconds on wake. Only the existing scheduler issues checks, once per deadline.
pub async fn wait_for_check(ms: u64, now_ms: impl Fn() -> u64) {
    let started = tokio::time::Instant::now();
    let wall_start = now_ms();
    loop {
        let elapsed = now_ms()
            .saturating_sub(wall_start)
            .max(started.elapsed().as_millis() as u64);
        if elapsed >= ms {
            return;
        }
        tokio::time::sleep(Duration::from_millis((ms - elapsed).min(5_000))).await;
    }
}

/// Progress events while bytes arrive, at most this often.
const PROGRESS_EVERY_MS: u64 = 250;

/// What a CLI is doing now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Not looked at yet in this launch.
    Idle,
    /// Not installed.
    Missing,
    Checking,
    Installing,
    Updating,
    UpToDate,
    /// A newer version exists and nothing updates it on its own (the switch is off, or it was only checked).
    UpdateAvailable,
    /// A newer version waits until no session of this CLI runs.
    DeferredInUse,
    Error,
}

impl Phase {
    pub fn busy(self) -> bool {
        matches!(self, Self::Checking | Self::Installing | Self::Updating)
    }
}

/// Whose copy runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Momo's copy in `<userData>/cli-tools`.
    Managed,
    /// The person's own (PATH, `~/.local/bin`, Homebrew, npm…).
    System,
}

/// One CLI's state (`CliToolStatus` of `src/shared/cli-tools.ts`). No path crosses: the page needs none.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliStatus {
    pub cli: ProviderCliKind,
    pub binary: &'static str,
    pub phase: Phase,
    pub installed: bool,
    pub version: Option<String>,
    pub latest: Option<String>,
    pub source: Option<Source>,
    /// The step under way, in plain words.
    pub message: Option<String>,
    pub error: Option<String>,
    pub received: Option<u64>,
    pub total: Option<u64>,
    pub active_sessions: usize,
    pub checked_at: Option<u64>,
    /// An official unattended build exists for this computer.
    pub installable: bool,
    /// The vendor's page, for a computer with no unattended build.
    pub download_page: &'static str,
}

/// Everything the page shows (`CliToolsState`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliToolsState {
    pub auto_update: bool,
    pub tools: Vec<CliStatus>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SavedTool {
    last_checked_at: Option<u64>,
    latest: Option<String>,
    /// The person's copy was outdated and could not be updated: the managed copy runs while it is newer.
    prefer_managed: bool,
    /// An in-place update of the person's copy waits for its sessions to end.
    pending_update: bool,
    /// That update was the person's ("Update now"); otherwise it was the timer's and runs only while "Keep tools up
    /// to date" is still on.
    pending_manual: bool,
}

/// Who asked for an update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// "Update now".
    Manual,
    /// The background pass under "Keep tools up to date".
    Auto,
}

/// What a use of a CLI's executable is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    /// A running process.
    Process,
    /// An open session whose runtime keeps the path for its next turns.
    Session,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    tools: BTreeMap<ProviderCliKind, SavedTool>,
}

struct Entry {
    status: CliStatus,
    /// Executables of this CLI's running processes, one per process.
    active: Vec<PathBuf>,
    /// Executables open sessions keep for their next turns, one per session.
    held: Vec<PathBuf>,
}

type InstallResult = Result<PathBuf, String>;

struct Inner {
    tools: BTreeMap<ProviderCliKind, Entry>,
    saved: Saved,
}

/// The managed folders and preferences discovery adds to the host's (`DiscoveryEnv::from_host`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overlay {
    pub managed_dirs: Vec<PathBuf>,
    pub managed_first: Vec<String>,
}

type Sink = Arc<dyn Fn(&CliToolsState) + Send + Sync>;

/// Construction inputs; tests give their own I/O, clock and host environment.
pub struct Options {
    pub root: PathBuf,
    pub prefs_file: Option<PathBuf>,
    pub platform: Option<Platform>,
    pub io: Arc<dyn CliIo>,
    /// A fixed discovery environment in tests. Production reads the current host PATH.
    pub system_env: Option<DiscoveryEnv>,
    pub now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// Automatic installs and checks may reach the network (off in test launches unless they opt in).
    pub network: bool,
}

pub struct CliManager {
    layout: Option<Layout>,
    prefs_file: Option<PathBuf>,
    io: Arc<dyn CliIo>,
    system_env: Option<DiscoveryEnv>,
    now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    network: bool,
    inner: Mutex<Inner>,
    overlay: RwLock<Overlay>,
    flights: Mutex<BTreeMap<ProviderCliKind, Arc<tokio::sync::Mutex<()>>>>,
    /// Installs under way, which every caller of [`Self::ensure_cli_available`] joins.
    installs: Mutex<BTreeMap<ProviderCliKind, tokio::sync::watch::Receiver<Option<InstallResult>>>>,
    /// Per CLI: held while a version is promoted (moved into `versions/`, named in `current`) and while versions are
    /// removed, so a removal never sees a promotion half done.
    layout_locks: Mutex<BTreeMap<ProviderCliKind, Arc<Mutex<()>>>>,
    sink: Mutex<Option<Sink>>,
    runtime: Mutex<Option<tokio::runtime::Handle>>,
    scheduler: Mutex<Option<tokio::task::AbortHandle>>,
    me: Weak<CliManager>,
}

fn binary_of(kind: ProviderCliKind) -> &'static str {
    cli_descriptor(BackendId::ProviderCli(kind)).map_or("", |d| d.binary_name)
}

impl CliManager {
    pub fn new(opts: Options) -> Arc<Self> {
        let layout = opts
            .platform
            .map(|platform| Layout::new(opts.root.clone(), platform));
        let saved: Saved = layout
            .as_ref()
            .filter(|l| l.check_dirs(&l.root).is_ok())
            .and_then(|l| std::fs::read_to_string(l.state_file()).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let tools = MANAGED
            .iter()
            .map(|&kind| {
                let checked_at = saved.tools.get(&kind).and_then(|t| t.last_checked_at);
                let latest = saved.tools.get(&kind).and_then(|t| t.latest.clone());
                let installable = opts
                    .platform
                    .is_some_and(|p| recipes::latest_url(kind, p).is_some());
                (
                    kind,
                    Entry {
                        status: CliStatus {
                            cli: kind,
                            binary: binary_of(kind),
                            phase: Phase::Idle,
                            installed: false,
                            version: None,
                            latest,
                            source: None,
                            message: None,
                            error: None,
                            received: None,
                            total: None,
                            active_sessions: 0,
                            checked_at,
                            installable,
                            download_page: recipes::download_page(kind),
                        },
                        active: Vec::new(),
                        held: Vec::new(),
                    },
                )
            })
            .collect();
        let manager = Arc::new_cyclic(|me| Self {
            layout,
            prefs_file: opts.prefs_file,
            io: opts.io,
            system_env: opts.system_env,
            now_ms: opts.now_ms,
            network: opts.network,
            inner: Mutex::new(Inner { tools, saved }),
            overlay: RwLock::new(Overlay::default()),
            flights: Mutex::new(BTreeMap::new()),
            installs: Mutex::new(BTreeMap::new()),
            layout_locks: Mutex::new(BTreeMap::new()),
            sink: Mutex::new(None),
            runtime: Mutex::new(tokio::runtime::Handle::try_current().ok()),
            scheduler: Mutex::new(None),
            me: me.clone(),
        });
        // Nothing runs or installs yet: an earlier launch's leftovers (a crash's staging, an unused version) go. A
        // `current` that cannot be read now (a Windows lock, a torn write) removes no version: it may name any.
        if let Some(layout) = &manager.layout {
            for kind in MANAGED {
                let bin = binary_of(kind);
                layout.sweep_staging(bin);
                if let Ok(current) = layout.read_current(bin) {
                    layout.prune(bin, current.as_deref(), &[]);
                }
            }
        }
        manager.publish_overlay();
        manager
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.relock()
    }

    fn arc(&self) -> Option<Arc<Self>> {
        self.me.upgrade()
    }

    // ----- state, events, persistence -----

    /// "Keep tools up to date": only a stored `false` turns it off.
    pub fn auto_update(&self) -> bool {
        self.prefs_file
            .as_ref()
            .and_then(|file| crate::prefs::get(&file.to_string_lossy(), "toolsAutoUpdate").ok())
            .flatten()
            != Some(serde_json::Value::Bool(false))
    }

    pub fn state(&self) -> CliToolsState {
        let inner = self.inner();
        CliToolsState {
            auto_update: self.auto_update(),
            tools: inner
                .tools
                .values()
                .map(|entry| {
                    let mut status = entry.status.clone();
                    status.active_sessions = entry.active.len();
                    status
                })
                .collect(),
        }
    }

    pub fn status(&self, kind: ProviderCliKind) -> Option<CliStatus> {
        self.state().tools.into_iter().find(|s| s.cli == kind)
    }

    /// Who hears every state change (`cliTools.state` to main).
    pub fn set_sink(&self, sink: Option<Sink>) {
        *self.sink.relock() = sink;
    }

    fn emit(&self) {
        let sink = self.sink.relock().clone();
        if let Some(sink) = sink {
            sink(&self.state());
        }
    }

    fn update_status(&self, kind: ProviderCliKind, change: impl FnOnce(&mut CliStatus)) {
        {
            let mut inner = self.inner();
            if let Some(entry) = inner.tools.get_mut(&kind) {
                change(&mut entry.status);
            }
        }
        self.emit();
    }

    fn set_phase(&self, kind: ProviderCliKind, phase: Phase, message: Option<&str>) {
        self.update_status(kind, |s| {
            s.phase = phase;
            s.message = message.map(str::to_owned);
            if phase != Phase::Error {
                s.error = None;
            }
            if !matches!(phase, Phase::Installing | Phase::Updating) {
                s.received = None;
                s.total = None;
            }
        });
    }

    fn saved(&self, kind: ProviderCliKind) -> SavedTool {
        self.inner()
            .saved
            .tools
            .get(&kind)
            .cloned()
            .unwrap_or_default()
    }

    fn save(&self, kind: ProviderCliKind, change: impl FnOnce(&mut SavedTool)) {
        self.save_locked(self.inner(), kind, change);
    }

    fn save_locked(
        &self,
        mut inner: std::sync::MutexGuard<'_, Inner>,
        kind: ProviderCliKind,
        change: impl FnOnce(&mut SavedTool),
    ) {
        change(inner.saved.tools.entry(kind).or_default());
        let bytes = serde_json::to_vec_pretty(&inner.saved).ok();
        drop(inner);
        // Never through a linked data folder: the state stays in memory instead.
        if let (Some(layout), Some(bytes)) = (&self.layout, bytes)
            && layout.ensure_dir(&layout.root).is_ok()
        {
            let _ = crate::disk::tree::write_atomic_if(
                &layout.state_file(),
                &bytes,
                None,
                0o755,
                &|| true,
            );
        }
    }

    // ----- discovery -----

    /// The overlay discovery adds (managed folders; CLIs whose managed copy outranks the person's).
    pub fn overlay(&self) -> Overlay {
        self.overlay.reread().clone()
    }

    fn publish_overlay(&self) {
        let Some(layout) = &self.layout else {
            return;
        };
        let mut next = Overlay::default();
        for kind in MANAGED {
            let bin = binary_of(kind);
            if let Some((_, exe)) = layout.active(kind, bin)
                && let Some(dir) = exe.parent()
            {
                next.managed_dirs.push(dir.to_path_buf());
                if self.saved(kind).prefer_managed {
                    next.managed_first.push(bin.to_owned());
                }
            }
        }
        *self.overlay.rewrite() = next;
    }

    async fn system_env(&self) -> DiscoveryEnv {
        if let Some(env) = &self.system_env {
            return env.clone();
        }
        let mut env = DiscoveryEnv::from_host_system();
        // Account discovery uses the spawn PATH, including registry entries installed since launch.
        // A stale process PATH alone can miss the CLI entirely or update a different copy.
        if env.is_windows
            && std::env::var_os("MOMO_TEST_CLI_DIRS").is_none()
            && let Ok(host) =
                tokio::time::timeout(Duration::from_secs(6), crate::hooks::spawn_env_map(false))
                    .await
        {
            env.use_spawn_path(&host);
        }
        env
    }

    /// Discovery as every caller sees it: the host's environment plus the overlay.
    pub async fn discovery_env(&self) -> DiscoveryEnv {
        let mut env = self.system_env().await;
        let overlay = self.overlay();
        env.managed_dirs.extend(overlay.managed_dirs);
        env.managed_first.extend(overlay.managed_first);
        env
    }

    async fn system_copy(&self, kind: ProviderCliKind) -> Option<PathBuf> {
        detect_cli_in(BackendId::ProviderCli(kind), &self.system_env().await).binary_path
    }

    fn managed_copy(&self, kind: ProviderCliKind) -> Option<(String, PathBuf)> {
        self.layout.as_ref()?.active(kind, binary_of(kind))
    }

    /// Read managed and npm versions directly. Probe other system executables.
    pub async fn refresh(&self, kind: ProviderCliKind) {
        let chosen = detect_cli_in(BackendId::ProviderCli(kind), &self.discovery_env().await);
        let managed = self.managed_copy(kind);
        let (installed, version, source) = match chosen.binary_path {
            Some(path) => {
                let source = match &managed {
                    Some((_, exe)) if *exe == path => Source::Managed,
                    _ => Source::System,
                };
                let version = match (&managed, source) {
                    (Some((v, _)), Source::Managed) => Some(v.clone()),
                    _ => match super::backends::detect::npm_cli_version(&path).await {
                        Some(version) => Some(version),
                        None => self.io.probe_version(&path).await,
                    },
                };
                (true, version, Some(source))
            }
            None => (false, None, None),
        };
        self.update_status(kind, |s| {
            s.installed = installed;
            s.version = version;
            s.source = source;
            if !s.phase.busy() && !matches!(s.phase, Phase::Error | Phase::DeferredInUse) {
                s.phase = if !installed {
                    Phase::Missing
                } else if s
                    .latest
                    .as_deref()
                    .is_some_and(|l| is_newer(l, s.version.as_deref()))
                {
                    Phase::UpdateAvailable
                } else if s.latest.is_some() {
                    Phase::UpToDate
                } else {
                    Phase::Idle
                };
            }
        });
    }

    pub async fn refresh_all(&self) {
        for kind in MANAGED {
            self.refresh(kind).await;
        }
    }

    fn flight(&self, kind: ProviderCliKind) -> Arc<tokio::sync::Mutex<()>> {
        self.flights.relock().entry(kind).or_default().clone()
    }

    fn layout_lock(&self, kind: ProviderCliKind) -> Arc<Mutex<()>> {
        self.layout_locks.relock().entry(kind).or_default().clone()
    }

    // ----- install -----

    /// The CLI's executable, installing the managed copy first when none is found. Concurrent callers share one
    /// install. The answer is usable at once (discovery already finds it).
    pub async fn ensure_cli_available(&self, kind: ProviderCliKind) -> Result<PathBuf, String> {
        self.ensure_cli_available_in(kind, None).await
    }

    /// [`Self::ensure_cli_available`], looking first in `env` (a caller's prepared discovery, such as the login
    /// shell's `PATH`) with Momo's managed folders added, so a CLI the person has is used before anything downloads.
    pub async fn ensure_cli_available_in(
        &self,
        kind: ProviderCliKind,
        env: Option<DiscoveryEnv>,
    ) -> Result<PathBuf, String> {
        let backend = BackendId::ProviderCli(kind);
        if let Some(mut env) = env {
            let overlay = self.overlay();
            env.managed_dirs.extend(overlay.managed_dirs);
            env.managed_first.extend(overlay.managed_first);
            if let Some(path) = detect_cli_in(backend, &env).binary_path {
                return Ok(path);
            }
        }
        if let Some(path) = detect_cli_in(backend, &self.discovery_env().await).binary_path {
            return Ok(path);
        }
        let Some(mut outcome) = self.join_install(kind) else {
            // No runtime to own the install (never in the app): it runs in this caller.
            return self.install_job(kind).await;
        };
        loop {
            if let Some(result) = outcome.borrow_and_update().clone() {
                return result;
            }
            if outcome.changed().await.is_err() {
                return outcome
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| Err("the install ended without an answer".into()));
            }
        }
    }

    /// The install of `kind` under way, or a new one started as the manager's own task: dropping a caller never
    /// cancels it, and every caller gets its outcome, failure included.
    fn join_install(
        &self,
        kind: ProviderCliKind,
    ) -> Option<tokio::sync::watch::Receiver<Option<InstallResult>>> {
        let mut installs = self.installs.relock();
        if let Some(outcome) = installs.get(&kind) {
            return Some(outcome.clone());
        }
        let (me, runtime) = (self.arc()?, self.runtime_handle()?);
        let (tx, rx) = tokio::sync::watch::channel(None);
        installs.insert(kind, rx.clone());
        runtime.spawn(async move {
            let result = me.install_job(kind).await;
            me.installs.relock().remove(&kind);
            tx.send_replace(Some(result));
        });
        Some(rx)
    }

    async fn install_job(&self, kind: ProviderCliKind) -> InstallResult {
        let flight = self.flight(kind);
        let _held = flight.lock().await;
        // An update or install that just finished put it in place.
        if let Some(path) =
            detect_cli_in(BackendId::ProviderCli(kind), &self.discovery_env().await).binary_path
        {
            return Ok(path);
        }
        self.install_locked(kind, Phase::Installing).await
    }

    /// The explicit Install action: the same as [`Self::ensure_cli_available`], refused while installs are off.
    pub async fn install(&self, kind: ProviderCliKind) -> Result<PathBuf, String> {
        let path = self.ensure_cli_available(kind).await?;
        self.refresh(kind).await;
        Ok(path)
    }

    async fn install_locked(&self, kind: ProviderCliKind, phase: Phase) -> Result<PathBuf, String> {
        let name = binary_of(kind);
        if !self.network {
            let error = format!("`{name}` is not installed");
            self.update_status(kind, |s| {
                s.phase = Phase::Missing;
                s.installed = false;
            });
            return Err(error);
        }
        let Some(layout) = self.layout.clone() else {
            return Err(self.fail(kind, format!(
                "`{name}` has no official unattended build for this computer; install it from {}",
                recipes::download_page(kind)
            )));
        };
        match self.install_release(kind, &layout, phase).await {
            Ok((version, exe)) => {
                self.publish_overlay();
                self.update_status(kind, |s| {
                    s.phase = Phase::UpToDate;
                    s.installed = true;
                    s.version = Some(version.clone());
                    s.latest = Some(version);
                    s.source = Some(Source::Managed);
                    s.message = None;
                    s.error = None;
                    s.received = None;
                    s.total = None;
                });
                Ok(exe)
            }
            Err(error) => Err(self.fail(kind, error)),
        }
    }

    fn fail(&self, kind: ProviderCliKind, error: String) -> String {
        self.update_status(kind, |s| {
            s.phase = Phase::Error;
            s.error = Some(error.clone());
            s.message = None;
            s.received = None;
            s.total = None;
        });
        error
    }

    /// The newest official release for this computer.
    pub async fn latest_release(&self, kind: ProviderCliKind) -> Result<Release, String> {
        let platform = self
            .layout
            .as_ref()
            .map(|l| l.platform)
            .ok_or("no official build for this computer")?;
        let url = recipes::latest_url(kind, platform).ok_or_else(|| {
            format!(
                "`{}` has no official unattended build for this computer",
                binary_of(kind)
            )
        })?;
        let first = self.io.fetch_text(&url).await?;
        match kind {
            ProviderCliKind::ClaudeCode => {
                let version = recipes::claude_version(&first)?;
                let manifest = self
                    .io
                    .fetch_text(&format!("{}/{version}/manifest.json", recipes::CLAUDE_BASE))
                    .await?;
                recipes::claude_release(&version, &manifest, platform)
            }
            ProviderCliKind::Codex => recipes::codex_release(&first, platform),
            ProviderCliKind::Antigravity => recipes::agy_release(&first, platform),
            ProviderCliKind::GenericPty => Err("no CLI".into()),
        }
    }

    /// Downloads, verifies and activates the newest release; answers its version and executable.
    async fn install_release(
        &self,
        kind: ProviderCliKind,
        layout: &Layout,
        phase: Phase,
    ) -> Result<(String, PathBuf), String> {
        let bin = binary_of(kind);
        self.set_phase(kind, phase, Some("Finding the newest version"));
        let release = self.latest_release(kind).await?;
        self.save(kind, |t| t.latest = Some(release.version.clone()));
        self.update_status(kind, |s| s.latest = Some(release.version.clone()));
        let exe_rel = recipes::exe_rel_path(kind, layout.platform).ok_or("no CLI")?;
        // An earlier complete install of this version (Momo's mark, a regular executable inside it) is used as it is.
        if let Some(exe) = layout.installed_exe(kind, bin, &release.version)
            && self.io.probe_version(&exe).await.is_some()
        {
            let exe = self.promote(kind, layout, &release.version, None)?;
            return Ok((release.version, exe));
        }
        let cleanup = layout.create_staging(bin)?;
        let staging = cleanup.path().to_path_buf();
        let pkg = staging.join("pkg");
        std::fs::create_dir(&pkg).map_err(|e| e.to_string())?;
        let payload = staging.join("download");

        self.set_phase(kind, phase, Some("Downloading"));
        let last = Mutex::new(0_u64);
        let progress = |received: u64, total: Option<u64>| {
            let now = (self.now_ms)();
            let mut at = last.relock();
            if received != 0
                && total != Some(received)
                && now.saturating_sub(*at) < PROGRESS_EVERY_MS
            {
                return;
            }
            *at = now;
            drop(at);
            self.update_status(kind, |s| {
                s.received = Some(received);
                s.total = total.or(release.size);
            });
        };
        self.io
            .download(
                &release.url,
                &payload,
                &release.digest,
                download_max(release.size),
                &progress,
            )
            .await?;

        self.set_phase(kind, phase, Some("Verifying"));
        match &release.payload {
            Payload::Binary => {
                let exe = pkg.join(&exe_rel);
                if let Some(dir) = exe.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                }
                std::fs::rename(&payload, &exe).map_err(|e| e.to_string())?;
            }
            Payload::TarGz { entry: None } => {
                self.io.extract_tar_gz(&payload, &pkg).await?;
            }
            Payload::TarGz { entry: Some(entry) } => {
                let unpacked = staging.join("unpacked");
                std::fs::create_dir(&unpacked).map_err(|e| e.to_string())?;
                self.io.extract_tar_gz(&payload, &unpacked).await?;
                let member = layout
                    .verified_file(&unpacked, entry)
                    .map_err(|e| format!("the {bin} archive holds no usable `{entry}`: {e}"))?;
                std::fs::rename(&member, pkg.join(&exe_rel)).map_err(|e| e.to_string())?;
            }
        }
        // What runs must be a regular file reached through real folders inside the package: a link the archive
        // carried (or one pointing outside) is never made executable or run.
        let exe = layout
            .verified_file(&pkg, &exe_rel)
            .map_err(|e| format!("the {bin} package holds no usable `{exe_rel}`: {e}"))?;
        make_executable(&exe)?;
        if self.io.probe_version(&exe).await.is_none() {
            return Err(format!(
                "the downloaded `{bin}` does not run on this computer"
            ));
        }
        layout.mark(&pkg, kind, &release.version)?;
        let exe = self.promote(kind, layout, &release.version, Some(&pkg))?;
        Ok((release.version, exe))
    }

    /// Under the CLI's layout lock: moves the marked package `pkg` (when given) into `versions/<version>`, names it
    /// in `current`, removes the versions nothing uses any more, and answers the verified executable. A removal from
    /// a process or session that ends meanwhile waits for this, then reads the new `current`.
    fn promote(
        &self,
        kind: ProviderCliKind,
        layout: &Layout,
        version: &str,
        pkg: Option<&Path>,
    ) -> Result<PathBuf, String> {
        let bin = binary_of(kind);
        let exe_rel = recipes::exe_rel_path(kind, layout.platform).ok_or("no CLI")?;
        let lock = self.layout_lock(kind);
        let promoting = lock.relock();
        let final_dir = layout.version_dir(bin, version);
        if let Some(pkg) = pkg {
            let versions = layout.versions_dir(bin);
            layout.ensure_dir(&versions)?;
            if std::fs::symlink_metadata(&final_dir).is_ok() {
                // Only a folder Momo made, which nothing uses, is replaced (a copy that did not run).
                if !Layout::is_marked(&final_dir)
                    || self.in_use(kind).iter().any(|p| p.starts_with(&final_dir))
                {
                    return Err(format!(
                        "{} is in the way and is not Momo's to replace",
                        final_dir.display()
                    ));
                }
                std::fs::remove_dir_all(&final_dir)
                    .map_err(|e| format!("{}: {e}", final_dir.display()))?;
            }
            std::fs::rename(pkg, &final_dir)
                .map_err(|e| format!("{}: {e}", final_dir.display()))?;
        }
        let exe = layout.verified_file(&final_dir, &exe_rel)?;
        layout.set_active(bin, version)?;
        layout.prune(bin, Some(version), &self.in_use(kind));
        drop(promoting);
        self.publish_overlay();
        Ok(exe)
    }

    /// Every executable of `kind` in use: running processes and open sessions (what a removal keeps).
    fn in_use(&self, kind: ProviderCliKind) -> Vec<PathBuf> {
        self.inner()
            .tools
            .get(&kind)
            .map(|e| e.active.iter().chain(&e.held).cloned().collect())
            .unwrap_or_default()
    }

    /// Running processes of `kind` (what an in-place update waits for).
    fn processes(&self, kind: ProviderCliKind) -> Vec<PathBuf> {
        self.inner()
            .tools
            .get(&kind)
            .map(|e| e.active.clone())
            .unwrap_or_default()
    }

    // ----- checks and updates -----

    /// Looks for a newer version and, when `apply`, brings the CLI to it as the background pass would
    /// ([`Origin::Auto`]). `force` skips the per-interval throttle. A CLI that is not installed is only reported:
    /// installing is for a caller that needs it.
    pub async fn check(
        &self,
        kind: ProviderCliKind,
        force: bool,
        apply: bool,
    ) -> Result<(), String> {
        self.check_with(kind, force, apply.then_some(Origin::Auto))
            .await
    }

    async fn check_with(
        &self,
        kind: ProviderCliKind,
        force: bool,
        apply: Option<Origin>,
    ) -> Result<(), String> {
        if !self.network {
            return Ok(());
        }
        let flight = self.flight(kind);
        let held = flight.lock().await;
        // Another check may have finished while we waited.
        let now = (self.now_ms)();
        if !force && self.next_check_at(kind, now).is_some() {
            return Ok(());
        }
        self.refresh(kind).await;
        let Some(status) = self.status(kind) else {
            return Ok(());
        };
        if !status.installed {
            return Ok(());
        }
        self.set_phase(kind, Phase::Checking, Some("Checking for updates"));
        let release = match self.latest_release(kind).await {
            Ok(release) => release,
            Err(error) => return Err(self.fail(kind, error)),
        };
        let latest = release.version.clone();
        self.save(kind, |t| {
            t.last_checked_at = Some(now);
            t.latest = Some(latest.clone());
        });
        self.update_status(kind, |s| {
            s.latest = Some(latest.clone());
            s.checked_at = Some(now);
        });
        if !is_newer(&latest, status.version.as_deref()) {
            // The person's copy caught up with (or passed) Momo's: theirs runs again.
            if status.source == Some(Source::Managed)
                && let Some(system) = self.system_copy(kind).await
                && let Some(version) = self.io.probe_version(&system).await
                && !is_newer(&latest, Some(&version))
            {
                self.save(kind, |t| t.prefer_managed = false);
                self.publish_overlay();
                self.refresh(kind).await;
            }
            self.set_phase(kind, Phase::UpToDate, None);
            return Ok(());
        }
        let Some(origin) = apply else {
            self.set_phase(kind, Phase::UpdateAvailable, None);
            return Ok(());
        };
        self.apply_update(kind, status, origin, held).await
    }

    /// "Update now": check (unthrottled) and apply, as the person's own request.
    pub async fn update_now(&self, kind: ProviderCliKind) -> Result<(), String> {
        self.check_with(kind, true, Some(Origin::Manual)).await
    }

    /// The in-place update waits for the running processes. An earlier "Update now" stays the person's own request
    /// when an automatic check defers again.
    fn defer_if_running(&self, kind: ProviderCliKind, origin: Origin) -> bool {
        // The last process can exit during a check. It must either see pending_update in release()
        // or already be gone when we decide to defer, so the update never waits for another exit.
        let inner = self.inner();
        if inner
            .tools
            .get(&kind)
            .is_none_or(|entry| entry.active.is_empty())
        {
            return false;
        }
        self.save_locked(inner, kind, |t| {
            t.pending_manual = (t.pending_update && t.pending_manual) || origin == Origin::Manual;
            t.pending_update = true;
        });
        self.set_phase(
            kind,
            Phase::DeferredInUse,
            Some("In use; updates when its sessions end"),
        );
        true
    }

    async fn apply_update(
        &self,
        kind: ProviderCliKind,
        before: CliStatus,
        origin: Origin,
        flight: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<(), String> {
        // Only our successful installs count. A deferral, or another updater
        // winning the system lock, must not issue a second discovery request.
        let updated = || {
            let version = self.status(kind).and_then(|status| status.version);
            drop(flight);
            if let Some(version) = version
                && is_newer(&version, before.version.as_deref())
                && let Some(profile) = self.layout.as_ref().and_then(|layout| layout.root.parent())
            {
                crate::accounts::cli_updated(profile, BackendId::ProviderCli(kind));
            }
        };
        if before.source == Some(Source::System)
            && let Some(system) = self.system_copy(kind).await
            && let Some(args) = recipes::self_update_args(kind)
            && dir_writable(&system)
        {
            if self.defer_if_running(kind, origin) {
                return Ok(());
            }
            self.set_phase(kind, Phase::Updating, Some("Running the CLI's own updater"));
            // Never beside the tool-CLI updater's run on the same tool (`tools/cli`).
            let lock = system_update_lock(binary_of(kind));
            let one = lock.lock().await;
            // What may have changed while it waited: a session started, the other updater brought the copy up to
            // date, "Keep tools up to date" was turned off.
            if self.defer_if_running(kind, origin) {
                return Ok(());
            }
            let latest = self.status(kind).and_then(|s| s.latest);
            let now = self.io.probe_version(&system).await;
            let caught_up = latest
                .as_deref()
                .is_some_and(|l| !is_newer(l, now.as_deref()));
            let turned_off = origin == Origin::Auto && !self.auto_update();
            let ran = if caught_up || turned_off {
                None
            } else if self.defer_if_running(kind, origin) {
                // A catalog probe or a session started during the version probe above.
                return Ok(());
            } else {
                Some(self.io.run_self_update(&system, args).await)
            };
            drop(one);
            self.save(kind, |t| {
                t.pending_update = false;
                t.pending_manual = false;
            });
            let Some(ran) = ran else {
                if caught_up {
                    self.refresh(kind).await;
                    self.set_phase(kind, Phase::UpToDate, None);
                } else {
                    self.set_phase(kind, Phase::UpdateAvailable, None);
                }
                return Ok(());
            };
            let version = self.io.probe_version(&system).await;
            let latest = self.status(kind).and_then(|s| s.latest);
            if ran.is_ok()
                && latest
                    .as_deref()
                    .is_some_and(|l| !is_newer(l, version.as_deref()))
            {
                self.refresh(kind).await;
                self.set_phase(kind, Phase::UpToDate, None);
                updated();
                return Ok(());
            }
        }
        // A copy Momo may not or cannot update: the managed copy is installed (beside any running one) and preferred.
        self.save(kind, |t| {
            t.prefer_managed = true;
            t.pending_update = false;
            t.pending_manual = false;
        });
        self.install_locked(kind, Phase::Updating)
            .await
            .map(|_| ())?;
        self.refresh(kind).await;
        updated();
        Ok(())
    }

    /// Checks every installed CLI (the background pass applies only under "Keep tools up to date").
    pub async fn check_all(&self, force: bool, apply: bool) {
        for kind in MANAGED {
            let _ = self.check(kind, force, apply).await;
        }
    }

    // ----- running sessions -----

    /// Counts one running process of `kind` started from `exe` until the answer is dropped.
    pub fn acquire(&self, kind: ProviderCliKind, exe: PathBuf) -> ActiveUse {
        self.acquire_as(kind, exe, Use::Process)
    }

    fn acquire_as(&self, kind: ProviderCliKind, exe: PathBuf, used: Use) -> ActiveUse {
        {
            let mut inner = self.inner();
            if let Some(entry) = inner.tools.get_mut(&kind) {
                match used {
                    Use::Process => entry.active.push(exe.clone()),
                    Use::Session => entry.held.push(exe.clone()),
                }
            }
        }
        self.emit();
        ActiveUse {
            manager: self.me.clone(),
            kind,
            exe,
            used,
        }
    }

    /// An open session keeps `path` (its CLI's executable) for its next turns: a managed version folder stays until
    /// the answer is dropped. When `path` was removed between its lookup and now, the current managed copy is held
    /// and answered instead. A path outside Momo's folder needs no hold.
    pub fn hold_session(
        &self,
        kind: ProviderCliKind,
        path: PathBuf,
    ) -> (PathBuf, Option<ActiveUse>) {
        let Some(layout) = &self.layout else {
            return (path, None);
        };
        if !path.starts_with(&layout.root) {
            return (path, None);
        }
        let lock = self.layout_lock(kind);
        let held = lock.relock();
        let path = if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            path
        } else {
            match self.managed_copy(kind) {
                Some((_, exe)) => exe,
                None => return (path, None),
            }
        };
        let lease = self.acquire_as(kind, path.clone(), Use::Session);
        drop(held);
        (path, Some(lease))
    }

    fn release(&self, kind: ProviderCliKind, exe: &Path, used: Use) {
        let idle = {
            let mut inner = self.inner();
            let Some(entry) = inner.tools.get_mut(&kind) else {
                return;
            };
            let list = match used {
                Use::Process => &mut entry.active,
                Use::Session => &mut entry.held,
            };
            if let Some(at) = list.iter().position(|p| p == exe) {
                list.remove(at);
            }
            entry.active.is_empty()
        };
        self.emit();
        if let Some(layout) = &self.layout {
            // Under the layout lock: a promotion is either done (its `current` read here) or not begun.
            let lock = self.layout_lock(kind);
            let removing = lock.relock();
            let bin = binary_of(kind);
            if let Some(current) = layout.current(bin) {
                layout.prune(bin, Some(&current), &self.in_use(kind));
            }
            drop(removing);
        }
        if idle
            && self.saved(kind).pending_update
            && let Some(me) = self.arc()
            && let Some(runtime) = self.runtime_handle()
        {
            runtime.spawn(async move {
                let _ = me.run_deferred(kind).await;
            });
        }
    }

    /// The update that waited for the last process to end. An automatic one runs only while "Keep tools up to date"
    /// is still on; turned off meanwhile, it is dropped and the CLI shows the update as available.
    pub async fn run_deferred(&self, kind: ProviderCliKind) -> Result<(), String> {
        if !self.saved(kind).pending_update || !self.processes(kind).is_empty() {
            return Ok(());
        }
        let flight = self.flight(kind);
        let held = flight.lock().await;
        let saved = self.saved(kind);
        if !saved.pending_update || !self.processes(kind).is_empty() {
            return Ok(());
        }
        let origin = if saved.pending_manual {
            Origin::Manual
        } else {
            Origin::Auto
        };
        if origin == Origin::Auto && !self.auto_update() {
            self.save(kind, |t| {
                t.pending_update = false;
                t.pending_manual = false;
            });
            self.update_status(kind, |s| {
                if s.phase == Phase::DeferredInUse {
                    s.phase = Phase::UpdateAvailable;
                    s.message = None;
                }
            });
            return Ok(());
        }
        self.refresh(kind).await;
        let Some(status) = self.status(kind) else {
            return Ok(());
        };
        self.apply_update(kind, status, origin, held).await
    }

    fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        self.runtime
            .relock()
            .clone()
            .or_else(|| tokio::runtime::Handle::try_current().ok())
    }

    fn next_check_at(&self, kind: ProviderCliKind, now: u64) -> Option<u64> {
        let last = self.saved(kind).last_checked_at?;
        let due = last.saturating_add(CHECK_INTERVAL.as_millis() as u64);
        (last <= now && now < due).then_some(due)
    }

    /// Check overdue CLIs on launch. Keep each recent check's deadline across a quick restart.
    pub fn start_scheduler(&self) {
        let mut scheduled = self.scheduler.relock();
        if scheduled.is_some() {
            return;
        }
        let (Some(me), Some(runtime)) = (self.arc(), self.runtime_handle()) else {
            return;
        };
        let weak = Arc::downgrade(&me);
        let now_ms = Arc::clone(&me.now_ms);
        drop(me);
        let task = runtime.spawn(async move {
            let mut deadlines = MANAGED.map(|kind| (kind, 0));
            if let Some(me) = weak.upgrade() {
                me.refresh_all().await;
            }
            loop {
                let Some(me) = weak.upgrade() else { return };
                let mut earliest = u64::MAX;
                for (kind, due) in &mut deadlines {
                    let kind = *kind;
                    if *due <= now_ms() {
                        let _ = me.check(kind, false, me.auto_update()).await;
                        let now = now_ms();
                        // A missing CLI or a failed lookup has no new saved check time.
                        *due = me.next_check_at(kind, now).unwrap_or_else(|| {
                            now.saturating_add(CHECK_INTERVAL.as_millis() as u64)
                        });
                    }
                    earliest = earliest.min(*due);
                    if me.saved(kind).pending_update && me.processes(kind).is_empty() {
                        let _ = me.run_deferred(kind).await;
                    }
                }
                drop(me);
                wait_for_check(earliest.saturating_sub(now_ms()), &*now_ms).await;
            }
        });
        *scheduled = Some(task.abort_handle());
    }

    pub fn stop_scheduler(&self) {
        if let Some(timer) = self.scheduler.relock().take() {
            timer.abort();
        }
        self.set_sink(None);
    }
}

/// The most a release's download may be: the size its vendor published (Claude Code's manifest), else
/// [`DOWNLOAD_DEFAULT_MAX`]; never past [`DOWNLOAD_HARD_MAX`].
pub fn download_max(published: Option<u64>) -> u64 {
    published.map_or(DOWNLOAD_DEFAULT_MAX, |size| size.min(DOWNLOAD_HARD_MAX))
}

/// A release without a published size (Codex's package, Antigravity's build) is at most this large.
pub const DOWNLOAD_DEFAULT_MAX: u64 = 768 << 20;
/// No release is larger than this, whatever its vendor publishes.
pub const DOWNLOAD_HARD_MAX: u64 = 1 << 30;

/// One use of a CLI's executable (a running process or an open session), counted until dropped.
pub struct ActiveUse {
    manager: Weak<CliManager>,
    kind: ProviderCliKind,
    exe: PathBuf,
    used: Use,
}

impl Drop for ActiveUse {
    fn drop(&mut self) {
        if let Some(manager) = self.manager.upgrade() {
            manager.release(self.kind, &self.exe, self.used);
        }
    }
}

impl std::fmt::Debug for ActiveUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveUse")
            .field("kind", &self.kind)
            .field("used", &self.used)
            .finish()
    }
}

/// Whether the process's manager counts a running process of the CLI named `tool` (`claude`, `codex`, `agy`): the
/// tool-CLI updater (`tools/cli`) waits rather than replace it under a session.
pub fn cli_running(tool: &str) -> bool {
    let Some(manager) = shared() else {
        return false;
    };
    kind_for_tool(tool).is_some_and(|kind| !manager.processes(kind).is_empty())
}

pub fn kind_for_tool(tool: &str) -> Option<ProviderCliKind> {
    MANAGED.into_iter().find(|&kind| binary_of(kind) == tool)
}

/// One lock per tool for updating the person's own copy in place, shared with the tool-CLI updater (`tools/cli`):
/// its Homebrew, npm or `claude update` run and this manager's self-update never run on the same tool at once.
pub fn system_update_lock(tool: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: LazyLock<Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(|| Mutex::new(BTreeMap::new()));
    LOCKS.relock().entry(tool.to_owned()).or_default().clone()
}

// ----- the process's manager -----

static SHARED: LazyLock<RwLock<Option<Arc<CliManager>>>> = LazyLock::new(|| RwLock::new(None));

/// Whether this launch may install and check on its own: not a unit test, and in a test launch of the app
/// (`MOMO_TEST_INSTALLER`, `MOMO_HEADLESS`) only when it opts in with `MOMO_TEST_CLI_TOOLS=1`.
fn network_allowed() -> bool {
    if cfg!(any(test, feature = "test-support")) {
        return false;
    }
    let test_launch = std::env::var_os("MOMO_TEST_INSTALLER").is_some()
        || std::env::var_os("MOMO_HEADLESS").is_some();
    !test_launch || std::env::var("MOMO_TEST_CLI_TOOLS").as_deref() == Ok("1")
}

/// Roots the process's manager at `<userData>/cli-tools` (`ipc.start`, `MOMO_USER_DATA`). Same folder: kept.
pub fn configure_profile_dir(user_data: &Path) {
    let root = user_data.join("cli-tools");
    if shared().is_some_and(|m| m.layout.as_ref().is_some_and(|l| l.root == root)) {
        return;
    }
    let prefs_file = user_data.join("prefs.json");
    let manager = CliManager::new(Options {
        root,
        prefs_file: Some(prefs_file.clone()),
        platform: Platform::host(),
        io: Arc::new(SystemIo {
            prefs_file: Some(prefs_file),
        }),
        system_env: None,
        now_ms: Arc::new(crate::clock::wall_ms),
        network: network_allowed(),
    });
    *SHARED.rewrite() = Some(manager);
}

/// The process's manager, once a profile is configured.
pub fn shared() -> Option<Arc<CliManager>> {
    SHARED.reread().clone()
}

/// The overlay [`DiscoveryEnv::from_host`] adds.
pub fn host_overlay() -> Overlay {
    shared().map(|m| m.overlay()).unwrap_or_default()
}

/// [`CliManager::ensure_cli_available`] on the process's manager; without one the CLI is just looked for.
pub async fn ensure_cli_available(kind: ProviderCliKind) -> Result<PathBuf, String> {
    ensure_cli_available_in(kind, None).await
}

/// [`CliManager::ensure_cli_available_in`] on the process's manager: `env` (a caller's prepared discovery) is looked
/// at first.
pub async fn ensure_cli_available_in(
    kind: ProviderCliKind,
    env: Option<DiscoveryEnv>,
) -> Result<PathBuf, String> {
    match shared() {
        Some(manager) => manager.ensure_cli_available_in(kind, env).await,
        None => detect_cli_in(
            BackendId::ProviderCli(kind),
            &env.unwrap_or_else(DiscoveryEnv::from_host),
        )
        .binary_path
        .ok_or_else(|| format!("`{}` is not installed", binary_of(kind))),
    }
}

/// An adapter's binary for a new or resumed session, installing the CLI when it is missing, with the hold that
/// keeps a managed executable in place while the session keeps its path ([`CliManager::hold_session`]; the session
/// drops it when it ends). `injected`: the adapter was given its binary or discovery environment (a test, a probe),
/// which is used as it is.
pub async fn resolve_or_install(
    backend: BackendId,
    resolved: Result<(PathBuf, bool), crate::agent::types::AgentError>,
    injected: bool,
) -> Result<(PathBuf, bool, Option<ActiveUse>), crate::agent::types::AgentError> {
    let (path, is_windows) = match (resolved, injected, backend) {
        (
            Err(crate::agent::types::AgentError::NotInstalled { .. }),
            false,
            BackendId::ProviderCli(kind),
        ) => match ensure_cli_available(kind).await {
            Ok(path) => (path, cfg!(windows)),
            Err(detail) => {
                return Err(crate::agent::types::AgentError::NotInstalled { backend, detail });
            }
        },
        (resolved, ..) => resolved?,
    };
    match (backend, injected, shared()) {
        (BackendId::ProviderCli(kind), false, Some(manager)) => {
            let (path, hold) = manager.hold_session(kind, path);
            Ok((path, is_windows, hold))
        }
        _ => Ok((path, is_windows, None)),
    }
}

/// Counts a CLI child started from `program` while the answer lives (`spawn_managed_child`): a `claude`, `codex` or
/// `agy` executable (a Windows `.exe`) is one of the managed CLIs; anything else is not counted. A spawn that knows
/// its CLI (`spawn_cli_child`, also a Windows `.cmd` shim run through `cmd.exe`) uses [`track_cli`].
pub fn track_process(program: &Path) -> Option<ActiveUse> {
    let stem = program.file_stem()?.to_str()?;
    let kind = MANAGED
        .into_iter()
        .find(|&kind| binary_of(kind).eq_ignore_ascii_case(stem))?;
    track_cli(kind, program)
}

/// Counts one running process of `kind` whose CLI is `binary` (the real executable or shim, not `cmd.exe`).
pub fn track_cli(kind: ProviderCliKind, binary: &Path) -> Option<ActiveUse> {
    MANAGED
        .contains(&kind)
        .then(|| shared().map(|m| m.acquire(kind, binary.to_path_buf())))
        .flatten()
}
