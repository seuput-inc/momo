//! The provider CLIs' lifecycle (owner's requirement #147, 3 Dec 2026: "CLI 없으면 알아서 설치 및 자동 업데이트까지"):
//! find, install when missing, check and update the CLIs Momo's CLI adapters run (`claude`, `codex`, `agy`; the
//! names and version flags are [`cli_descriptor`]'s, the one table every adapter resolves through).
//!
//! - **Install when missing.** [`ensure_cli_available`] is awaited where a missing CLI would otherwise fail: a CLI
//!   account's sign-in (Settings › Accounts, first run, and a paired device's sign-in, which runs on the host), a
//!   session's start or resume (chats, bots, workers), the account's live model catalog, and the explicit Install
//!   action. It installs the vendor's official standalone build ([`recipes`]) into `<userData>/cli-tools`
//!   ([`layout`]), checks it runs, and answers its path; discovery ([`DiscoveryEnv::from_host`]) finds it at once, so
//!   the caller carries on without a restart. Callers for the same CLI wait on one install (a per-CLI lock, then a
//!   second look).
//! - **Updates.** "Keep tools up to date" (`toolsAutoUpdate`, on unless stored `false`; the one switch the
//!   minimal-settings rule allows for every tool update) lets a timer check every CLI that is installed: a first pass
//!   a little after launch, then every [`CHECK_INTERVAL`], each CLI at most once per interval across restarts
//!   (`lastCheckedAt` in `state.json`). "Check for updates" and "Update now" work either way.
//! - **Running sessions are never broken.** Every CLI child is counted while it runs ([`track_process`], held by the
//!   process tree of `spawn_managed_child`). A managed update installs a new version folder beside the running one
//!   and switches `current` atomically: the running process finishes on its files, the next spawn takes the new one.
//!   Only a CLI's own updater on a person's copy replaces files in place; it waits while a session of that CLI runs
//!   (`deferred_in_use`) and starts by itself when the last one ends. Superseded managed versions are removed once
//!   unused.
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

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, RwLock, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use self::io::{CliIo, SystemIo};
use self::layout::{Layout, StagingGuard, dir_writable, make_executable};
use self::recipes::{Payload, Platform, Release};
use crate::agent::backends::detect::{DiscoveryEnv, cli_descriptor, detect_cli_in};
use crate::agent::types::{BackendId, ProviderCliKind};

/// The provider CLIs Momo installs and updates: every [`ProviderCliKind`] with an executable ([`cli_descriptor`]).
pub const MANAGED: [ProviderCliKind; 3] = [
    ProviderCliKind::ClaudeCode,
    ProviderCliKind::Codex,
    ProviderCliKind::Antigravity,
];

/// How often an installed CLI is checked for a newer version.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// The first background pass waits this long after launch, so startup stays quick.
pub const STARTUP_DELAY: Duration = Duration::from_secs(90);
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
}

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
    /// The host's environment without the managed overlay.
    pub system_env: Arc<dyn Fn() -> DiscoveryEnv + Send + Sync>,
    pub now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// Automatic installs and checks may reach the network (off in test launches unless they opt in).
    pub network: bool,
}

pub struct CliManager {
    layout: Option<Layout>,
    prefs_file: Option<PathBuf>,
    io: Arc<dyn CliIo>,
    system_env: Arc<dyn Fn() -> DiscoveryEnv + Send + Sync>,
    now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    network: bool,
    inner: Mutex<Inner>,
    overlay: RwLock<Overlay>,
    flights: Mutex<BTreeMap<ProviderCliKind, Arc<tokio::sync::Mutex<()>>>>,
    sink: Mutex<Option<Sink>>,
    runtime: Mutex<Option<tokio::runtime::Handle>>,
    scheduler: Mutex<bool>,
    me: Weak<CliManager>,
}

fn binary_of(kind: ProviderCliKind) -> &'static str {
    cli_descriptor(BackendId::ProviderCli(kind)).map_or("", |d| d.binary_name)
}

fn now_ms_system() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn newer(latest: &str, installed: Option<&str>) -> bool {
    crate::tools::spawn::is_newer(latest, installed)
}

impl CliManager {
    pub fn new(opts: Options) -> Arc<Self> {
        let layout = opts.platform.map(|platform| Layout {
            root: opts.root.clone(),
            platform,
        });
        let saved: Saved = layout
            .as_ref()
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
            sink: Mutex::new(None),
            runtime: Mutex::new(tokio::runtime::Handle::try_current().ok()),
            scheduler: Mutex::new(false),
            me: me.clone(),
        });
        manager.publish_overlay();
        manager
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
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
        *self.sink.lock().unwrap_or_else(|e| e.into_inner()) = sink;
    }

    fn emit(&self) {
        let sink = self.sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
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
        let bytes = {
            let mut inner = self.inner();
            change(inner.saved.tools.entry(kind).or_default());
            serde_json::to_vec_pretty(&inner.saved).ok()
        };
        if let (Some(layout), Some(bytes)) = (&self.layout, bytes) {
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
        self.overlay
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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
        *self.overlay.write().unwrap_or_else(|e| e.into_inner()) = next;
    }

    /// Discovery as every caller sees it: the host's environment plus the overlay.
    pub fn discovery_env(&self) -> DiscoveryEnv {
        let mut env = (self.system_env)();
        let overlay = self.overlay();
        env.managed_dirs.extend(overlay.managed_dirs);
        env.managed_first.extend(overlay.managed_first);
        env
    }

    fn system_copy(&self, kind: ProviderCliKind) -> Option<PathBuf> {
        detect_cli_in(BackendId::ProviderCli(kind), &(self.system_env)()).binary_path
    }

    fn managed_copy(&self, kind: ProviderCliKind) -> Option<(String, PathBuf)> {
        self.layout.as_ref()?.active(kind, binary_of(kind))
    }

    /// Looks at what is installed (running `--version` of the copy in use) and records it.
    pub async fn refresh(&self, kind: ProviderCliKind) {
        let chosen = detect_cli_in(BackendId::ProviderCli(kind), &self.discovery_env());
        let managed = self.managed_copy(kind);
        let (installed, version, source) = match chosen.binary_path {
            Some(path) => {
                let source = match &managed {
                    Some((_, exe)) if *exe == path => Source::Managed,
                    _ => Source::System,
                };
                let version = match (&managed, source) {
                    (Some((v, _)), Source::Managed) => Some(v.clone()),
                    _ => self.io.probe_version(&path).await,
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
                    .is_some_and(|l| newer(l, s.version.as_deref()))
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
        self.flights
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(kind)
            .or_default()
            .clone()
    }

    // ----- install -----

    /// The CLI's executable, installing the managed copy first when none is found. Concurrent callers share one
    /// install. The answer is usable at once (discovery already finds it).
    pub async fn ensure_cli_available(&self, kind: ProviderCliKind) -> Result<PathBuf, String> {
        let backend = BackendId::ProviderCli(kind);
        if let Some(path) = detect_cli_in(backend, &self.discovery_env()).binary_path {
            return Ok(path);
        }
        let flight = self.flight(kind);
        let _held = flight.lock().await;
        // A caller that waited on another's install finds it now.
        if let Some(path) = detect_cli_in(backend, &self.discovery_env()).binary_path {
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
        let final_dir = layout.version_dir(bin, &release.version);
        let final_exe = final_dir.join(&exe_rel);
        // An earlier complete install of this version is used as it is.
        if final_exe.is_file() && self.io.probe_version(&final_exe).await.is_some() {
            layout.set_active(bin, &release.version)?;
            self.after_switch(kind, layout, &release.version);
            return Ok((release.version, final_exe));
        }
        let staging = layout.staging_dir(bin);
        std::fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
        let _cleanup = StagingGuard(staging.clone());
        let pkg = staging.join("pkg");
        std::fs::create_dir_all(&pkg).map_err(|e| e.to_string())?;
        let payload = staging.join("download");

        self.set_phase(kind, phase, Some("Downloading"));
        let last = Mutex::new(0_u64);
        let progress = |received: u64, total: Option<u64>| {
            let now = (self.now_ms)();
            let mut at = last.lock().unwrap_or_else(|e| e.into_inner());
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
            .download(&release.url, &payload, &release.digest, &progress)
            .await?;

        self.set_phase(kind, phase, Some("Verifying"));
        let exe = pkg.join(&exe_rel);
        match &release.payload {
            Payload::Binary => {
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
                std::fs::create_dir_all(&unpacked).map_err(|e| e.to_string())?;
                self.io.extract_tar_gz(&payload, &unpacked).await?;
                let member = unpacked.join(entry);
                if !member.is_file() {
                    return Err(format!("the {bin} archive holds no `{entry}`"));
                }
                std::fs::rename(&member, &exe).map_err(|e| e.to_string())?;
            }
        }
        if !exe.is_file() {
            return Err(format!("the {bin} package holds no `{exe_rel}`"));
        }
        make_executable(&exe)?;
        let ran = self.io.probe_version(&exe).await;
        if ran.is_none() {
            return Err(format!(
                "the downloaded `{bin}` does not run on this computer"
            ));
        }
        // Into place: a half-written folder of this version (a crash) goes first; a complete one in use stays.
        if final_dir.exists() {
            std::fs::remove_dir_all(&final_dir)
                .map_err(|e| format!("{}: {e}", final_dir.display()))?;
        }
        if let Some(parent) = final_dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&pkg, &final_dir).map_err(|e| format!("{}: {e}", final_dir.display()))?;
        layout.set_active(bin, &release.version)?;
        self.after_switch(kind, layout, &release.version);
        Ok((release.version, final_exe))
    }

    /// A new version is active: superseded ones nothing runs go.
    fn after_switch(&self, kind: ProviderCliKind, layout: &Layout, version: &str) {
        let in_use = self.in_use(kind);
        layout.prune(binary_of(kind), Some(version), &in_use, false);
        self.publish_overlay();
    }

    fn in_use(&self, kind: ProviderCliKind) -> Vec<PathBuf> {
        self.inner()
            .tools
            .get(&kind)
            .map(|e| e.active.clone())
            .unwrap_or_default()
    }

    // ----- checks and updates -----

    /// Looks for a newer version and, when `apply`, brings the CLI to it. `force` skips the per-interval throttle.
    /// A CLI that is not installed is only reported: installing is for a caller that needs it.
    pub async fn check(
        &self,
        kind: ProviderCliKind,
        force: bool,
        apply: bool,
    ) -> Result<(), String> {
        let now = (self.now_ms)();
        let saved = self.saved(kind);
        if !force
            && saved
                .last_checked_at
                .is_some_and(|at| now.saturating_sub(at) < CHECK_INTERVAL.as_millis() as u64)
        {
            return Ok(());
        }
        if !self.network {
            return Ok(());
        }
        let flight = self.flight(kind);
        let _held = flight.lock().await;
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
        if !newer(&latest, status.version.as_deref()) {
            // The person's copy caught up with (or passed) Momo's: theirs runs again.
            if status.source == Some(Source::Managed)
                && let Some(system) = self.system_copy(kind)
                && let Some(version) = self.io.probe_version(&system).await
                && !newer(&latest, Some(&version))
            {
                self.save(kind, |t| t.prefer_managed = false);
                self.publish_overlay();
                self.refresh(kind).await;
            }
            self.set_phase(kind, Phase::UpToDate, None);
            return Ok(());
        }
        if !apply {
            self.set_phase(kind, Phase::UpdateAvailable, None);
            return Ok(());
        }
        self.update_locked(kind, status.source).await
    }

    /// "Update now": check (unthrottled) and apply.
    pub async fn update_now(&self, kind: ProviderCliKind) -> Result<(), String> {
        self.check(kind, true, true).await
    }

    async fn update_locked(
        &self,
        kind: ProviderCliKind,
        source: Option<Source>,
    ) -> Result<(), String> {
        if source == Some(Source::System)
            && let Some(system) = self.system_copy(kind)
            && let Some(args) = recipes::self_update_args(kind)
            && dir_writable(&system)
        {
            if !self.in_use(kind).is_empty() {
                self.save(kind, |t| t.pending_update = true);
                self.set_phase(
                    kind,
                    Phase::DeferredInUse,
                    Some("In use; updates when its sessions end"),
                );
                return Ok(());
            }
            self.set_phase(kind, Phase::Updating, Some("Running the CLI's own updater"));
            let ran = self.io.run_self_update(&system, args).await;
            self.save(kind, |t| t.pending_update = false);
            let version = self.io.probe_version(&system).await;
            let latest = self.status(kind).and_then(|s| s.latest);
            if ran.is_ok()
                && latest
                    .as_deref()
                    .is_some_and(|l| !newer(l, version.as_deref()))
            {
                self.refresh(kind).await;
                self.set_phase(kind, Phase::UpToDate, None);
                return Ok(());
            }
        }
        // A copy Momo may not or cannot update: the managed copy is installed (beside any running one) and preferred.
        self.save(kind, |t| {
            t.prefer_managed = true;
            t.pending_update = false;
        });
        self.install_locked(kind, Phase::Updating)
            .await
            .map(|_| ())?;
        self.refresh(kind).await;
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
        {
            let mut inner = self.inner();
            if let Some(entry) = inner.tools.get_mut(&kind) {
                entry.active.push(exe.clone());
            }
        }
        self.emit();
        ActiveUse {
            manager: self.me.clone(),
            kind,
            exe,
        }
    }

    fn release(&self, kind: ProviderCliKind, exe: &Path) {
        let idle = {
            let mut inner = self.inner();
            let Some(entry) = inner.tools.get_mut(&kind) else {
                return;
            };
            if let Some(at) = entry.active.iter().position(|p| p == exe) {
                entry.active.remove(at);
            }
            entry.active.is_empty()
        };
        self.emit();
        if !idle {
            return;
        }
        if let (Some(layout), Some((version, _))) = (&self.layout, self.managed_copy(kind)) {
            layout.prune(binary_of(kind), Some(&version), &[], false);
        }
        if self.saved(kind).pending_update
            && let Some(me) = self.arc()
            && let Some(runtime) = self.runtime_handle()
        {
            runtime.spawn(async move {
                let _ = me.run_deferred(kind).await;
            });
        }
    }

    /// The update that waited for the last session to end.
    pub async fn run_deferred(&self, kind: ProviderCliKind) -> Result<(), String> {
        if !self.saved(kind).pending_update || !self.in_use(kind).is_empty() {
            return Ok(());
        }
        let flight = self.flight(kind);
        let _held = flight.lock().await;
        self.refresh(kind).await;
        let source = self.status(kind).and_then(|s| s.source);
        self.update_locked(kind, source).await
    }

    fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        self.runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .or_else(|| tokio::runtime::Handle::try_current().ok())
    }

    /// The background timer: a first pass after [`STARTUP_DELAY`], then every [`CHECK_INTERVAL`]. Started once.
    pub fn start_scheduler(&self) {
        {
            let mut started = self.scheduler.lock().unwrap_or_else(|e| e.into_inner());
            if *started {
                return;
            }
            *started = true;
        }
        let (Some(me), Some(runtime)) = (self.arc(), self.runtime_handle()) else {
            return;
        };
        let weak = Arc::downgrade(&me);
        drop(me);
        runtime.spawn(async move {
            tokio::time::sleep(STARTUP_DELAY).await;
            loop {
                let Some(me) = weak.upgrade() else { return };
                me.refresh_all().await;
                let apply = me.auto_update();
                me.check_all(false, apply).await;
                for kind in MANAGED {
                    if me.saved(kind).pending_update && me.in_use(kind).is_empty() {
                        let _ = me.run_deferred(kind).await;
                    }
                }
                drop(me);
                tokio::time::sleep(CHECK_INTERVAL).await;
            }
        });
    }
}

/// One running CLI process, counted until dropped.
pub struct ActiveUse {
    manager: Weak<CliManager>,
    kind: ProviderCliKind,
    exe: PathBuf,
}

impl Drop for ActiveUse {
    fn drop(&mut self) {
        if let Some(manager) = self.manager.upgrade() {
            manager.release(self.kind, &self.exe);
        }
    }
}

impl std::fmt::Debug for ActiveUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveUse")
            .field("kind", &self.kind)
            .finish()
    }
}

// ----- the process's manager -----

static SHARED: LazyLock<RwLock<Option<Arc<CliManager>>>> = LazyLock::new(|| RwLock::new(None));

/// Whether this launch may install and check on its own: not a unit test, and in a test launch of the app
/// (`OMP_GUI_TEST_INSTALLER`, `OMP_GUI_HEADLESS`) only when it opts in with `OMP_GUI_TEST_CLI_TOOLS=1`.
fn network_allowed() -> bool {
    if cfg!(test) {
        return false;
    }
    let test_launch = std::env::var_os("OMP_GUI_TEST_INSTALLER").is_some()
        || std::env::var_os("OMP_GUI_HEADLESS").is_some();
    !test_launch || std::env::var("OMP_GUI_TEST_CLI_TOOLS").as_deref() == Ok("1")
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
        system_env: Arc::new(DiscoveryEnv::from_host_system),
        now_ms: Arc::new(now_ms_system),
        network: network_allowed(),
    });
    *SHARED.write().unwrap_or_else(|e| e.into_inner()) = Some(manager);
}

/// The process's manager, once a profile is configured.
pub fn shared() -> Option<Arc<CliManager>> {
    SHARED.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The overlay [`DiscoveryEnv::from_host`] adds.
pub fn host_overlay() -> Overlay {
    shared().map(|m| m.overlay()).unwrap_or_default()
}

/// [`CliManager::ensure_cli_available`] on the process's manager; without one the CLI is just looked for.
pub async fn ensure_cli_available(kind: ProviderCliKind) -> Result<PathBuf, String> {
    match shared() {
        Some(manager) => manager.ensure_cli_available(kind).await,
        None => detect_cli_in(BackendId::ProviderCli(kind), &DiscoveryEnv::from_host())
            .binary_path
            .ok_or_else(|| format!("`{}` is not installed", binary_of(kind))),
    }
}

/// An adapter's binary lookup, installing the CLI when it is missing. `injected`: the adapter was given its binary or
/// discovery environment (a test, a probe), which is used as it is.
pub async fn resolve_or_install(
    backend: BackendId,
    resolved: Result<(PathBuf, bool), crate::agent::types::AgentError>,
    injected: bool,
) -> Result<(PathBuf, bool), crate::agent::types::AgentError> {
    let (
        Err(crate::agent::types::AgentError::NotInstalled { .. }),
        false,
        BackendId::ProviderCli(kind),
    ) = (&resolved, injected, backend)
    else {
        return resolved;
    };
    match ensure_cli_available(kind).await {
        Ok(path) => Ok((path, cfg!(windows))),
        Err(detail) => Err(crate::agent::types::AgentError::NotInstalled { backend, detail }),
    }
}

/// Counts a CLI child started from `program` while the answer lives (`spawn_managed_child`): a `claude`, `codex` or
/// `agy` executable (a Windows `.exe`) is one of the managed CLIs; anything else is not counted.
pub fn track_process(program: &Path) -> Option<ActiveUse> {
    let stem = program.file_stem()?.to_str()?;
    let kind = MANAGED
        .into_iter()
        .find(|&kind| binary_of(kind).eq_ignore_ascii_case(stem))?;
    Some(shared()?.acquire(kind, program.to_path_buf()))
}
