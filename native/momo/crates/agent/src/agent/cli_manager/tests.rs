//! The CLI manager against a fake vendor (no network): every release document is served by [`FakeIo`] from the
//! versions a test sets, downloads write a stand-in executable whose `--version` is its content, and a temp folder is
//! the data folder and the person's PATH.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, mpsc};

use super::io::{CliIo, ProgressFn};
use super::recipes::{self, Digest, Platform};
use super::*;
use crate::agent::adapter::BoxFuture;
use crate::agent::types::DiscoverySource;

const HEX64: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn hex128() -> String {
    "b".repeat(128)
}

fn exe_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_owned()
    }
}

fn write_exe(path: &Path, version: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("version:{version}")).unwrap();
    layout::make_executable(path).unwrap();
}

#[derive(Default)]
struct FakeIo {
    latest: Mutex<HashMap<&'static str, String>>,
    fetches: AtomicUsize,
    downloads: AtomicUsize,
    self_updates: AtomicUsize,
    on_probe: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    offline: Mutex<bool>,
    /// When set, a download waits here (concurrent callers pile up on the install).
    gate: Mutex<Option<Arc<Notify>>>,
    /// When set, the archive's executable is a link to a file outside the package.
    link_exe: Mutex<Option<PathBuf>>,
}

impl FakeIo {
    fn set_latest(&self, bin: &'static str, version: &str) {
        self.latest.lock().unwrap().insert(bin, version.to_owned());
    }
    fn latest(&self, bin: &str) -> String {
        self.latest
            .lock()
            .unwrap()
            .get(bin)
            .cloned()
            .unwrap_or_else(|| "1.0.0".into())
    }
}

fn version_in(url: &str) -> String {
    url.split('/')
        .find(|part| recipes::is_plain_version(part))
        .unwrap_or("0.0.0")
        .to_owned()
}

impl CliIo for FakeIo {
    fn fetch_text<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            if *self.offline.lock().unwrap() {
                return Err(format!("{url}: could not connect"));
            }
            let platform = Platform::host().unwrap();
            if url == format!("{}/latest", recipes::CLAUDE_BASE) {
                return Ok(format!("{}\n", self.latest("claude")));
            }
            if url.starts_with(recipes::CLAUDE_BASE) && url.ends_with("/manifest.json") {
                let key = recipes::claude_platform(platform).unwrap();
                return Ok(serde_json::json!({
                    "platforms": {key: {"binary": exe_name("claude"), "checksum": HEX64, "size": 12}}
                })
                .to_string());
            }
            if url == format!("{}/channels/latest", recipes::CODEX_BASE) {
                let target = recipes::codex_target(platform).unwrap();
                return Ok(serde_json::json!({
                    "tag_name": format!("rust-v{}", self.latest("codex")),
                    "assets": [{"name": format!("codex-package-{target}.tar.gz"), "digest": format!("sha256:{HEX64}")}]
                })
                .to_string());
            }
            if url.starts_with(recipes::AGY_BASE) {
                let v = self.latest("agy");
                let file = if platform.is_windows() {
                    "cli.exe"
                } else {
                    "cli.tar.gz"
                };
                return Ok(serde_json::json!({
                    "version": v, "url": format!("https://example.invalid/agy/{v}/{file}"), "sha512": hex128()
                })
                .to_string());
            }
            Err(format!("unexpected {url}"))
        })
    }

    fn download<'a>(
        &'a self,
        url: &'a str,
        dest: &'a Path,
        _digest: &'a Digest,
        _max_bytes: u64,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.downloads.fetch_add(1, Ordering::SeqCst);
            let gate = self.gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                gate.notified().await;
            }
            if *self.offline.lock().unwrap() {
                return Err(format!("{url}: could not connect"));
            }
            progress(0, Some(12));
            std::fs::write(dest, format!("version:{}", version_in(url)))
                .map_err(|e| e.to_string())?;
            progress(12, Some(12));
            Ok(())
        })
    }

    fn extract_tar_gz<'a>(
        &'a self,
        archive: &'a Path,
        dest: &'a Path,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let content = std::fs::read_to_string(archive).map_err(|e| e.to_string())?;
            let version = content.trim_start_matches("version:");
            let exe = if dest.ends_with("pkg") {
                dest.join("bin").join(exe_name("codex"))
            } else {
                dest.join("antigravity")
            };
            let link = self.link_exe.lock().unwrap().clone();
            match link {
                #[cfg(unix)]
                Some(outside) => {
                    write_exe(&outside, version);
                    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
                    std::os::unix::fs::symlink(&outside, &exe).unwrap();
                }
                _ => write_exe(&exe, version),
            }
            Ok(())
        })
    }

    fn probe_version<'a>(&'a self, exe: &'a Path) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let on_probe = self.on_probe.lock().unwrap().take();
            if let Some(on_probe) = on_probe {
                on_probe();
            }
            std::fs::read_to_string(exe)
                .ok()?
                .strip_prefix("version:")
                .map(str::to_owned)
        })
    }

    fn run_self_update<'a>(
        &'a self,
        exe: &'a Path,
        _args: &'a [&'static str],
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.self_updates.fetch_add(1, Ordering::SeqCst);
            let bin = exe.file_stem().unwrap().to_string_lossy().into_owned();
            write_exe(exe, &self.latest(&bin));
            Ok(())
        })
    }
}

struct Harness {
    _temp: tempfile::TempDir,
    root: PathBuf,
    sysbin: PathBuf,
    prefs: PathBuf,
    io: Arc<FakeIo>,
    clock: Arc<AtomicU64>,
}

impl Harness {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("cli-tools");
        let sysbin = temp.path().join("sysbin");
        std::fs::create_dir_all(&sysbin).unwrap();
        Self {
            root,
            sysbin,
            prefs: temp.path().join("prefs.json"),
            _temp: temp,
            io: Arc::new(FakeIo::default()),
            clock: Arc::new(AtomicU64::new(1_000_000)),
        }
    }

    fn system_env(&self) -> DiscoveryEnv {
        DiscoveryEnv {
            path_dirs: vec![self.sysbin.clone()],
            extra_dirs: Vec::new(),
            managed_dirs: Vec::new(),
            managed_first: Vec::new(),
            pathext: if cfg!(windows) {
                vec![".exe".into(), ".cmd".into()]
            } else {
                Vec::new()
            },
            is_windows: cfg!(windows),
        }
    }

    fn manager(&self) -> Arc<CliManager> {
        let env = self.system_env();
        let clock = Arc::clone(&self.clock);
        CliManager::new(Options {
            root: self.root.clone(),
            prefs_file: Some(self.prefs.clone()),
            platform: Platform::host(),
            io: self.io.clone(),
            system_env: Some(env),
            now_ms: Arc::new(move || clock.load(Ordering::SeqCst)),
            network: true,
        })
    }

    fn system_exe(&self, stem: &str, version: &str) -> PathBuf {
        let path = self.sysbin.join(exe_name(stem));
        write_exe(&path, version);
        path
    }

    fn versions(&self, bin: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.root.join(bin).join("versions"))
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn leftovers(&self, bin: &str) -> Vec<String> {
        std::fs::read_dir(self.root.join(bin))
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with(".staging-"))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// States as they are emitted, for waiting on one.
fn listen(manager: &CliManager) -> mpsc::UnboundedReceiver<CliToolsState> {
    let (tx, rx) = mpsc::unbounded_channel();
    manager.set_sink(Some(Arc::new(move |state: &CliToolsState| {
        let _ = tx.send(state.clone());
    })));
    rx
}

async fn wait_for(
    rx: &mut mpsc::UnboundedReceiver<CliToolsState>,
    what: impl Fn(&CliToolsState) -> bool,
) -> CliToolsState {
    loop {
        let state = rx.recv().await.expect("the manager stopped emitting");
        if what(&state) {
            return state;
        }
    }
}

fn status_of(state: &CliToolsState, kind: ProviderCliKind) -> &CliStatus {
    state.tools.iter().find(|s| s.cli == kind).unwrap()
}

#[tokio::test]
async fn a_missing_cli_is_installed_verified_and_found_without_a_restart() {
    let h = Harness::new();
    let m = h.manager();
    let mut rx = listen(&m);
    h.io.set_latest("claude", "2.1.335");
    let kind = ProviderCliKind::ClaudeCode;
    let backend = BackendId::ProviderCli(kind);
    assert!(
        detect_cli_in(backend, &m.discovery_env().await)
            .binary_path
            .is_none()
    );

    let path = m.ensure_cli_available(kind).await.unwrap();
    assert!(path.starts_with(h.root.join("claude").join("versions").join("2.1.335")));
    // The caller's next lookup (a sign-in, a session) finds it through ordinary discovery.
    let found = detect_cli_in(backend, &m.discovery_env().await);
    assert_eq!(found.binary_path.as_deref(), Some(path.as_path()));
    assert_eq!(found.source, Some(DiscoverySource::ManagedCopy));
    let status = m.status(kind).unwrap();
    assert_eq!(status.phase, Phase::UpToDate);
    assert_eq!(status.version.as_deref(), Some("2.1.335"));
    assert_eq!(status.source, Some(Source::Managed));
    assert!(
        h.leftovers("claude").is_empty(),
        "staging is removed after success"
    );
    // Progress went out while it installed.
    let mut saw_installing = false;
    while let Ok(state) = rx.try_recv() {
        saw_installing |= status_of(&state, kind).phase == Phase::Installing;
    }
    assert!(saw_installing);
}

#[tokio::test]
async fn concurrent_callers_wait_on_one_install() {
    let h = Harness::new();
    let m = h.manager();
    h.io.set_latest("codex", "0.173.0");
    let gate = Arc::new(Notify::new());
    *h.io.gate.lock().unwrap() = Some(Arc::clone(&gate));
    let mut callers = Vec::new();
    for _ in 0..5 {
        let m = Arc::clone(&m);
        callers.push(tokio::spawn(async move {
            m.ensure_cli_available(ProviderCliKind::Codex).await
        }));
    }
    // Let every caller reach the lock, then let the one download finish.
    while h.io.downloads.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    gate.notify_waiters();
    gate.notify_one();
    let mut paths = Vec::new();
    for caller in callers {
        paths.push(caller.await.unwrap().unwrap());
    }
    assert_eq!(
        h.io.downloads.load(Ordering::SeqCst),
        1,
        "one installer for every caller"
    );
    assert!(paths.windows(2).all(|p| p[0] == p[1]));
    assert!(paths[0].ends_with(Path::new("bin").join(exe_name("codex"))));
}

#[tokio::test]
async fn a_newer_version_updates_the_managed_copy_and_prunes_the_old_one() {
    let h = Harness::new();
    let m = h.manager();
    h.io.set_latest("agy", "1.5.22");
    m.ensure_cli_available(ProviderCliKind::Antigravity)
        .await
        .unwrap();
    h.io.set_latest("agy", "1.6.0");
    h.clock
        .fetch_add(CHECK_INTERVAL.as_millis() as u64 + 1, Ordering::SeqCst);
    m.check(ProviderCliKind::Antigravity, false, true)
        .await
        .unwrap();
    let status = m.status(ProviderCliKind::Antigravity).unwrap();
    assert_eq!(status.version.as_deref(), Some("1.6.0"));
    assert_eq!(status.phase, Phase::UpToDate);
    assert_eq!(
        h.versions("agy"),
        vec!["1.6.0".to_owned()],
        "no superseded copy is kept"
    );
}

#[tokio::test]
async fn only_checking_reports_an_update_without_applying_it() {
    let h = Harness::new();
    let m = h.manager();
    h.io.set_latest("claude", "2.1.0");
    m.ensure_cli_available(ProviderCliKind::ClaudeCode)
        .await
        .unwrap();
    h.io.set_latest("claude", "2.1.1");
    m.check(ProviderCliKind::ClaudeCode, true, false)
        .await
        .unwrap();
    let status = m.status(ProviderCliKind::ClaudeCode).unwrap();
    assert_eq!(status.phase, Phase::UpdateAvailable);
    assert_eq!(status.latest.as_deref(), Some("2.1.1"));
    assert_eq!(status.version.as_deref(), Some("2.1.0"));
}

#[tokio::test]
async fn checks_are_throttled_across_restarts() {
    let h = Harness::new();
    h.system_exe("codex", "0.170.0");
    h.io.set_latest("codex", "0.170.0");
    let m = h.manager();
    m.check(ProviderCliKind::Codex, false, true).await.unwrap();
    let after_first = h.io.fetches.load(Ordering::SeqCst);
    assert_eq!(after_first, 1);
    // A quick restart: a new manager reads the saved `lastCheckedAt` and asks nobody.
    drop(m);
    let m = h.manager();
    h.clock.fetch_add(60_000, Ordering::SeqCst);
    m.check(ProviderCliKind::Codex, false, true).await.unwrap();
    assert_eq!(h.io.fetches.load(Ordering::SeqCst), after_first);
    assert!(
        m.status(ProviderCliKind::Codex)
            .unwrap()
            .checked_at
            .is_some()
    );
    // A restart does not reset the deadline. Simultaneous automatic requests at the boundary share one fetch.
    h.clock.fetch_add(59 * 60_000 - 1, Ordering::SeqCst);
    m.check(ProviderCliKind::Codex, false, true).await.unwrap();
    assert_eq!(h.io.fetches.load(Ordering::SeqCst), after_first);
    h.clock.fetch_add(1, Ordering::SeqCst);
    let check = || m.check(ProviderCliKind::Codex, false, true);
    tokio::try_join!(check(), check()).unwrap();
    assert_eq!(h.io.fetches.load(Ordering::SeqCst), after_first + 1);
}

#[tokio::test(start_paused = true)]
async fn scheduler_checks_at_launch_and_once_after_missing_several_hours_asleep() {
    let h = Harness::new();
    let m = h.manager();
    let kind = ProviderCliKind::Codex;
    h.io.set_latest("codex", "0.170.0");
    m.ensure_cli_available(kind).await.unwrap();
    let before = h.io.fetches.load(Ordering::SeqCst);
    let mut rx = listen(&m);
    m.start_scheduler();
    m.start_scheduler();
    let checked = |at| {
        move |s: &CliToolsState| {
            let status = status_of(s, kind);
            status.checked_at == Some(at) && status.phase == Phase::UpToDate
        }
    };
    tokio::time::timeout(
        Duration::from_secs(1),
        wait_for(&mut rx, checked(h.clock.load(Ordering::SeqCst))),
    )
    .await
    .expect("no startup delay");
    assert_eq!(h.io.fetches.load(Ordering::SeqCst), before + 1);
    let wake = h.clock.fetch_add(6 * 3_600_000, Ordering::SeqCst) + 6 * 3_600_000;
    tokio::time::timeout(Duration::from_secs(6), wait_for(&mut rx, checked(wake)))
        .await
        .expect("the next local clock check sees the wall time jump");
    tokio::time::advance(Duration::from_secs(60)).await;
    assert_eq!(h.io.fetches.load(Ordering::SeqCst), before + 2);
    m.stop_scheduler();
}

#[tokio::test]
async fn a_running_session_keeps_its_version_while_new_spawns_get_the_update() {
    let h = Harness::new();
    let m = h.manager();
    h.io.set_latest("claude", "2.1.0");
    let old = m
        .ensure_cli_available(ProviderCliKind::ClaudeCode)
        .await
        .unwrap();
    let running = m.acquire(ProviderCliKind::ClaudeCode, old.clone());
    assert_eq!(
        m.status(ProviderCliKind::ClaudeCode)
            .unwrap()
            .active_sessions,
        1
    );

    h.io.set_latest("claude", "2.2.0");
    m.update_now(ProviderCliKind::ClaudeCode).await.unwrap();
    let next = detect_cli_in(
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        &m.discovery_env().await,
    )
    .binary_path
    .unwrap();
    assert!(next.starts_with(h.root.join("claude").join("versions").join("2.2.0")));
    assert!(old.is_file(), "the running session's files are untouched");
    assert_eq!(
        h.versions("claude"),
        vec!["2.1.0".to_owned(), "2.2.0".to_owned()]
    );

    drop(running);
    assert_eq!(
        h.versions("claude"),
        vec!["2.2.0".to_owned()],
        "pruned once unused"
    );
    assert_eq!(
        m.status(ProviderCliKind::ClaudeCode)
            .unwrap()
            .active_sessions,
        0
    );
}

#[tokio::test]
async fn an_in_place_update_waits_for_sessions_and_runs_when_they_end() {
    let h = Harness::new();
    let system = h.system_exe("agy", "1.5.0");
    h.io.set_latest("agy", "1.6.0");
    let m = h.manager();
    let mut rx = listen(&m);
    let session = m.acquire(ProviderCliKind::Antigravity, system.clone());
    m.update_now(ProviderCliKind::Antigravity).await.unwrap();
    let status = m.status(ProviderCliKind::Antigravity).unwrap();
    assert_eq!(status.phase, Phase::DeferredInUse);
    assert_eq!(
        h.io.self_updates.load(Ordering::SeqCst),
        0,
        "never replaced under a running session"
    );
    assert_eq!(h.io.downloads.load(Ordering::SeqCst), 0);

    drop(session);
    let state = wait_for(&mut rx, |s| {
        let s = status_of(s, ProviderCliKind::Antigravity);
        s.phase == Phase::UpToDate && s.version.as_deref() == Some("1.6.0")
    })
    .await;
    assert_eq!(
        status_of(&state, ProviderCliKind::Antigravity).source,
        Some(Source::System)
    );
    assert_eq!(h.io.self_updates.load(Ordering::SeqCst), 1);
    assert!(
        h.versions("agy").is_empty(),
        "the person's own copy was updated in place, nothing managed"
    );
}

#[tokio::test]
async fn a_catalog_process_started_during_agys_version_probe_defers_then_releases_the_update() {
    let h = Harness::new();
    let kind = ProviderCliKind::Antigravity;
    let system = h.system_exe("agy", "1.6.1");
    h.io.set_latest("agy", "1.6.2");
    let m = h.manager();
    m.check(kind, true, false).await.unwrap();
    let before = m.status(kind).unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let manager = m.clone();
    *h.io.on_probe.lock().unwrap() = Some(Box::new(move || {
        tx.send(manager.acquire(kind, system)).unwrap();
    }));
    let flight = m.flight(kind);
    m.apply_update(kind, before, Origin::Auto, flight.lock().await)
        .await
        .unwrap();
    let process = rx.await.unwrap();
    assert_eq!(m.status(kind).unwrap().phase, Phase::DeferredInUse);
    assert!(m.saved(kind).pending_update);
    assert_eq!(h.io.self_updates.load(Ordering::SeqCst), 0);

    let mut states = listen(&m);
    drop(process);
    wait_for(&mut states, |state| {
        let row = status_of(state, kind);
        row.phase == Phase::UpToDate && row.version.as_deref() == Some("1.6.2")
    })
    .await;
    assert_eq!(h.io.self_updates.load(Ordering::SeqCst), 1);
    assert!(!m.saved(kind).pending_update);
}

#[tokio::test]
async fn an_outdated_copy_without_its_own_updater_gets_a_preferred_managed_copy() {
    let h = Harness::new();
    let system = h.system_exe("codex", "0.160.0");
    h.io.set_latest("codex", "0.173.0");
    let m = h.manager();
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    assert_eq!(
        detect_cli_in(backend, &m.discovery_env().await).binary_path,
        Some(system.clone())
    );
    m.update_now(ProviderCliKind::Codex).await.unwrap();
    let found = detect_cli_in(backend, &m.discovery_env().await);
    assert_eq!(found.source, Some(DiscoverySource::ManagedCopy));
    assert!(found.binary_path.unwrap().starts_with(h.root.join("codex")));
    let status = m.status(ProviderCliKind::Codex).unwrap();
    assert_eq!(
        (status.source, status.version.as_deref()),
        (Some(Source::Managed), Some("0.173.0"))
    );
    assert!(system.is_file(), "the person's copy is left alone");

    // The preference survives a restart, and the person's copy wins again once it catches up.
    drop(m);
    let m = h.manager();
    assert_eq!(
        detect_cli_in(backend, &m.discovery_env().await).source,
        Some(DiscoverySource::ManagedCopy)
    );
    write_exe(&system, "0.173.0");
    m.check(ProviderCliKind::Codex, true, true).await.unwrap();
    assert_eq!(
        detect_cli_in(backend, &m.discovery_env().await).binary_path,
        Some(system)
    );
}

#[tokio::test]
async fn a_current_system_copy_is_respected() {
    let h = Harness::new();
    let system = h.system_exe("claude", "2.1.335");
    h.io.set_latest("claude", "2.1.335");
    let m = h.manager();
    m.check(ProviderCliKind::ClaudeCode, true, true)
        .await
        .unwrap();
    let status = m.status(ProviderCliKind::ClaudeCode).unwrap();
    assert_eq!(status.phase, Phase::UpToDate);
    assert_eq!(status.source, Some(Source::System));
    assert_eq!(h.io.downloads.load(Ordering::SeqCst), 0);
    assert_eq!(
        m.ensure_cli_available(ProviderCliKind::ClaudeCode)
            .await
            .unwrap(),
        system
    );
}

#[tokio::test]
async fn an_offline_install_fails_cleanly_and_leaves_nothing_behind() {
    let h = Harness::new();
    let m = h.manager();
    h.io.set_latest("claude", "2.1.0");
    // The version lookup answers, the download does not.
    let gate = Arc::new(Notify::new());
    *h.io.gate.lock().unwrap() = Some(Arc::clone(&gate));
    let install = tokio::spawn({
        let m = Arc::clone(&m);
        async move { m.ensure_cli_available(ProviderCliKind::ClaudeCode).await }
    });
    while h.io.downloads.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    *h.io.offline.lock().unwrap() = true;
    gate.notify_one();
    let error = install.await.unwrap().unwrap_err();
    assert!(error.contains("could not connect"), "{error}");
    let status = m.status(ProviderCliKind::ClaudeCode).unwrap();
    assert_eq!(status.phase, Phase::Error);
    assert!(status.error.is_some());
    assert!(!status.installed);
    assert!(
        h.leftovers("claude").is_empty(),
        "staging removed on failure"
    );
    assert!(h.versions("claude").is_empty());
    assert!(!h.root.join("claude").join("current").exists());
    // Retrying once the network is back succeeds.
    *h.io.gate.lock().unwrap() = None;
    *h.io.offline.lock().unwrap() = false;
    assert!(
        m.ensure_cli_available(ProviderCliKind::ClaudeCode)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn installs_stay_off_where_the_network_is_not_allowed() {
    let h = Harness::new();
    let env = h.system_env();
    let m = CliManager::new(Options {
        root: h.root.clone(),
        prefs_file: None,
        platform: Platform::host(),
        io: h.io.clone(),
        system_env: Some(env),
        now_ms: Arc::new(|| 0),
        network: false,
    });
    assert!(
        m.ensure_cli_available(ProviderCliKind::Codex)
            .await
            .is_err()
    );
    assert_eq!(
        m.status(ProviderCliKind::Codex).unwrap().phase,
        Phase::Missing
    );
    assert_eq!(h.io.fetches.load(Ordering::SeqCst), 0);
}

#[test]
fn keep_tools_up_to_date_is_on_unless_turned_off() {
    let h = Harness::new();
    let m = h.manager();
    assert!(m.auto_update(), "on by default");
    assert!(m.state().auto_update);
    let file = h.prefs.to_string_lossy().into_owned();
    crate::prefs::set(&file, "toolsAutoUpdate", serde_json::json!(false)).unwrap();
    assert!(!m.auto_update());
    crate::prefs::set(&file, "toolsAutoUpdate", serde_json::json!(true)).unwrap();
    assert!(m.auto_update());
}

#[test]
fn the_state_crosses_the_wire_in_camel_case_with_cli_ids_and_no_paths() {
    let h = Harness::new();
    let m = h.manager();
    let wire = serde_json::to_value(m.state()).unwrap();
    assert_eq!(wire["autoUpdate"], true);
    let ids: Vec<&str> = wire["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["cli"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["claude_code", "codex", "antigravity"]);
    let first = &wire["tools"][0];
    for key in [
        "binary",
        "phase",
        "installed",
        "activeSessions",
        "installable",
        "downloadPage",
    ] {
        assert!(first.get(key).is_some(), "{key}");
    }
    assert!(!wire.to_string().contains(&*h.root.to_string_lossy()));
}

#[tokio::test]
async fn a_page_names_only_a_managed_cli() {
    assert_eq!(
        ipc::managed_cli(&serde_json::json!("codex")),
        Some(ProviderCliKind::Codex)
    );
    for invalid in [
        serde_json::json!("generic_pty"),
        serde_json::json!("rm -rf /"),
        serde_json::Value::Null,
    ] {
        assert_eq!(ipc::managed_cli(&invalid), None);
    }
    for (action, handler) in [
        ("install", ipc::ipc_install as fn(_, _) -> _),
        ("update", ipc::ipc_update),
    ] {
        let err = handler(crate::test_ipc_context(Some(1), None), vec![])
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_params");
        assert_eq!(err.message, format!("cli-tools:{action}: unknown CLI"));
    }
}

#[test]
fn every_cli_an_adapter_runs_is_managed() {
    for kind in MANAGED {
        assert!(cli_descriptor(BackendId::ProviderCli(kind)).is_some());
        assert!(recipes::exe_rel_path(kind, Platform::host().unwrap()).is_some());
    }
    assert!(cli_descriptor(BackendId::ProviderCli(ProviderCliKind::GenericPty)).is_none());
}

#[test]
fn running_processes_are_counted_by_their_executable_name() {
    let stem = |p: &str| {
        Path::new(p)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_owned)
    };
    // `track_process` matches `claude`, `codex.exe`, `agy` case-insensitively; a `cmd.exe` running a shim is not one.
    for (program, expected) in [
        ("/x/claude", Some(ProviderCliKind::ClaudeCode)),
        ("C:\\x\\bin\\Codex.exe", Some(ProviderCliKind::Codex)),
        ("/x/agy", Some(ProviderCliKind::Antigravity)),
        ("C:\\Windows\\System32\\cmd.exe", None),
        ("/x/omp", None),
    ] {
        let program = program.replace('\\', std::path::MAIN_SEPARATOR_STR);
        let name = stem(&program).unwrap();
        let found = MANAGED
            .into_iter()
            .find(|&kind| binary_of(kind).eq_ignore_ascii_case(&name));
        assert_eq!(found, expected, "{program}");
    }
}

#[test]
fn a_spawned_cli_never_gets_a_home_of_ours() {
    let command = io::quiet_for_test(Path::new("/bin/echo"));
    let names: Vec<String> = command
        .as_std()
        .get_envs()
        .map(|(k, _)| k.to_string_lossy().to_uppercase())
        .collect();
    assert!(
        !names.iter().any(|k| k == "HOME" || k == "USERPROFILE"),
        "{names:?}"
    );
    assert!(names.contains(&"DISABLE_AUTOUPDATER".to_owned()));
}

#[cfg(windows)]
#[test]
fn a_cmd_shim_runs_through_cmd_exe_without_a_window() {
    let command = io::probe_command_for_test(Path::new("C:\\Program Files\\nodejs\\codex.cmd"));
    let program = command
        .as_std()
        .get_program()
        .to_string_lossy()
        .to_lowercase();
    assert!(program.ends_with("cmd.exe"), "{program}");
}

#[test]
fn official_release_documents_are_read_as_the_vendors_installers_read_them() {
    let mac = Platform {
        os: recipes::Os::Mac,
        arch: recipes::Arch::Arm64,
    };
    let win = Platform {
        os: recipes::Os::Windows,
        arch: recipes::Arch::X64,
    };
    // Claude Code (`downloads.claude.ai`, 2.1.335 as published on 3 Dec 2026, trimmed).
    let manifest = r#"{"version":"2.1.335","platforms":{
        "darwin-arm64":{"binary":"claude","checksum":"b76fab0438c7eecafb5461d11bec1fa038268f393795bed932f3b124bb12d27c","size":404288672},
        "win32-x64":{"binary":"claude.exe","checksum":"4aae08c238a535bc3671ef0d0745a18dafe5f237c008b33bbb48b7b27bfecd49","size":422021280}}}"#;
    assert_eq!(recipes::claude_version("2.1.335\n").unwrap(), "2.1.335");
    assert!(recipes::claude_version("<html>blocked</html>").is_err());
    let r = recipes::claude_release("2.1.335", manifest, mac).unwrap();
    assert_eq!(
        r.url,
        "https://downloads.claude.ai/claude-code-releases/2.1.335/darwin-arm64/claude"
    );
    assert_eq!(r.size, Some(404288672));
    let r = recipes::claude_release("2.1.335", manifest, win).unwrap();
    assert!(r.url.ends_with("/win32-x64/claude.exe"));
    assert!(matches!(r.digest, Digest::Sha256(ref d) if d.starts_with("4aae08")));
    // Codex (`releases.openai.com/codex/channels/latest`).
    let channel = format!(
        r#"{{"tag_name":"rust-v0.173.0","assets":[
        {{"name":"codex-package-aarch64-apple-darwin.tar.gz","digest":"sha256:{HEX64}"}},
        {{"name":"codex-package-x86_64-pc-windows-msvc.tar.gz","digest":"sha256:{HEX64}"}}]}}"#
    );
    let r = recipes::codex_release(&channel, mac).unwrap();
    assert_eq!(r.version, "0.173.0");
    assert_eq!(
        r.url,
        "https://releases.openai.com/codex/releases/0.173.0/codex-package-aarch64-apple-darwin.tar.gz"
    );
    assert!(recipes::codex_release(&channel, win).is_ok());
    assert!(recipes::codex_release(r#"{"tag_name":"rust-v0.1.0","assets":[]}"#, mac).is_err());
    // Antigravity (its updater's platform manifest).
    let agy_mac = format!(
        r#"{{"version":"1.5.22","url":"https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.22-1/darwin-arm/cli_mac_arm64.tar.gz","sha512":"{}"}}"#,
        hex128()
    );
    let r = recipes::agy_release(&agy_mac, mac).unwrap();
    assert_eq!(
        r.payload,
        recipes::Payload::TarGz {
            entry: Some("antigravity".into())
        }
    );
    let agy_win = agy_mac.replace(
        "darwin-arm/cli_mac_arm64.tar.gz",
        "windows-x64/cli_windows_x64.exe",
    );
    assert_eq!(
        recipes::agy_release(&agy_win, win).unwrap().payload,
        recipes::Payload::Binary
    );
    assert!(recipes::agy_release(&agy_mac.replace("https://", "http://"), mac).is_err());
    // Every URL is the vendor's HTTPS endpoint.
    for kind in MANAGED {
        assert!(
            recipes::latest_url(kind, mac)
                .unwrap()
                .starts_with("https://")
        );
        assert!(
            recipes::latest_url(kind, win)
                .unwrap()
                .starts_with("https://")
        );
    }
}

/// The real vendors, end to end on this computer (by hand, never in CI: it downloads each CLI, Claude Code ~200 MB):
/// `cargo test -p momo-core cli_manager::tests::installs_each_cli_from_its_vendor -- --ignored --nocapture`.
/// Each release document is read, the build is downloaded and verified against the vendor's digest, unpacked into a
/// version folder behind the pointer, found by discovery and runs `--version`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads every CLI from its vendor"]
async fn installs_each_cli_from_its_vendor() {
    let h = Harness::new();
    let env = h.system_env();
    let m = CliManager::new(Options {
        root: h.root.clone(),
        prefs_file: None,
        platform: Platform::host(),
        io: Arc::new(io::SystemIo { prefs_file: None }),
        system_env: Some(env),
        now_ms: Arc::new(crate::clock::wall_ms),
        network: true,
    });
    for kind in MANAGED {
        let exe = m
            .ensure_cli_available(kind)
            .await
            .unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert!(exe.starts_with(&h.root), "{kind:?} ran {}", exe.display());
        let status = m.status(kind).unwrap();
        println!(
            "{kind:?}: {} {:?} from {:?}",
            exe.display(),
            status.version,
            status.source
        );
        assert_eq!(status.source, Some(Source::Managed));
        assert!(status.version.is_some(), "{kind:?} has no version");
        let versions = std::fs::read_dir(h.root.join(binary_of(kind)).join("versions"))
            .unwrap()
            .count();
        assert_eq!(versions, 1);
        let leftovers: Vec<_> = std::fs::read_dir(h.root.join(binary_of(kind)))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".staging"))
            .collect();
        assert!(leftovers.is_empty(), "{kind:?} left {leftovers:?}");
    }
}

// ----- containment, unpacking, caps, leases and locks -----

/// A marked version folder of `bin` under `versions` holding a stand-in executable at `rel`.
fn marked_version(versions: &Path, kind: ProviderCliKind, rel: &str, version: &str) -> PathBuf {
    let dir = versions.join(version);
    write_exe(&dir.join(rel), version);
    std::fs::write(
        dir.join(layout::MARKER),
        serde_json::json!({ "cli": kind, "version": version }).to_string(),
    )
    .unwrap();
    dir
}

/// Every file below `dir`, relative, sorted: what a test expects to survive untouched.
#[cfg(unix)]
fn tree(dir: &Path) -> Vec<String> {
    fn walk(at: &Path, base: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(at).unwrap().flatten() {
            let path = entry.path();
            out.push(
                path.strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            );
            if entry.file_type().unwrap().is_dir() {
                walk(&path, base, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[cfg(unix)]
#[tokio::test]
async fn a_linked_data_folder_is_never_written_run_or_pruned() {
    let h = Harness::new();
    let elsewhere = h.root.parent().unwrap().join("elsewhere");
    let versions = elsewhere.join("claude").join("versions");
    let kind = ProviderCliKind::ClaudeCode;
    let rel = exe_name("claude");
    marked_version(&versions, kind, &rel, "1.0.0");
    marked_version(&versions, kind, &rel, "0.9.0");
    std::fs::write(elsewhere.join("claude").join("current"), "1.0.0\n").unwrap();
    std::fs::create_dir_all(elsewhere.join("claude").join(".staging-1-1").join("pkg")).unwrap();
    std::fs::write(elsewhere.join("state.json"), "{}").unwrap();
    let before = tree(&elsewhere);
    std::os::unix::fs::symlink(&elsewhere, &h.root).unwrap();

    // The launch's sweep, an install and a released process all go through the link: none touches it.
    let m = h.manager();
    h.io.set_latest("claude", "2.1.0");
    assert!(
        detect_cli_in(BackendId::ProviderCli(kind), &m.discovery_env().await)
            .binary_path
            .is_none(),
        "nothing behind the link is run"
    );
    let error = m.ensure_cli_available(kind).await.unwrap_err();
    assert!(error.contains("link"), "{error}");
    drop(m.acquire(kind, versions.join("0.9.0").join(&rel)));
    assert_eq!(tree(&elsewhere), before);
    assert_eq!(
        std::fs::read_to_string(elsewhere.join("state.json")).unwrap(),
        "{}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_linked_versions_folder_and_an_unmarked_version_are_never_removed() {
    let h = Harness::new();
    let kind = ProviderCliKind::ClaudeCode;
    let rel = exe_name("claude");
    // `versions/` itself a link to a folder of marked versions.
    let elsewhere = h.root.parent().unwrap().join("elsewhere-versions");
    marked_version(&elsewhere, kind, &rel, "1.0.0");
    let before = tree(&elsewhere);
    std::fs::create_dir_all(h.root.join("claude")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, h.root.join("claude").join("versions")).unwrap();
    std::fs::write(h.root.join("claude").join("current"), "9.9.9\n").unwrap();
    let m = h.manager();
    h.io.set_latest("claude", "2.1.0");
    assert!(m.ensure_cli_available(kind).await.is_err());
    drop(m);
    assert_eq!(tree(&elsewhere), before, "nothing removed through the link");

    // A real `versions/` holding a folder Momo did not make: updates and releases prune around it.
    let h = Harness::new();
    let stray = h.root.join("claude").join("versions").join("0.1.0");
    write_exe(&stray.join(&rel), "0.1.0");
    let m = h.manager();
    h.io.set_latest("claude", "2.1.0");
    let old = m.ensure_cli_available(kind).await.unwrap();
    drop(m.acquire(kind, old));
    h.io.set_latest("claude", "2.2.0");
    m.update_now(kind).await.unwrap();
    drop(m);
    let _m = h.manager();
    assert_eq!(
        h.versions("claude"),
        vec!["0.1.0".to_owned(), "2.2.0".to_owned()]
    );
    assert!(stray.join(&rel).is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn a_package_whose_executable_is_a_link_is_refused() {
    let h = Harness::new();
    let outside = h.root.parent().unwrap().join("outside").join("codex");
    *h.io.link_exe.lock().unwrap() = Some(outside.clone());
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    let m = h.manager();
    h.io.set_latest("codex", "0.173.0");
    let error = m
        .ensure_cli_available(ProviderCliKind::Codex)
        .await
        .unwrap_err();
    assert!(error.contains("no usable"), "{error}");
    assert!(h.versions("codex").is_empty());
    assert!(h.leftovers("codex").is_empty());

    // The layout's own check: a linked executable, or a linked folder on the way, is not one to run.
    let layout = m.layout.as_ref().unwrap();
    let pkg = h.root.join("codex").join("probe");
    std::fs::create_dir_all(pkg.join("bin")).unwrap();
    std::os::unix::fs::symlink(&outside, pkg.join("bin").join("codex")).unwrap();
    assert!(layout.verified_file(&pkg, "bin/codex").is_err());
    let linked = h.root.join("codex").join("probe2");
    std::fs::create_dir_all(&linked).unwrap();
    std::os::unix::fs::symlink(outside.parent().unwrap(), linked.join("bin")).unwrap();
    assert!(layout.verified_file(&linked, "bin/codex").is_err());
    write_exe(&pkg.join("bin").join("real"), "1");
    assert!(layout.verified_file(&pkg, "bin/real").is_ok());
}

/// A gzip tar of `(name, type, link name, data)` written as they are (no checks of the `tar` crate's own).
fn tar_gz(path: &Path, entries: &[(&str, tar::EntryType, &str, &[u8])]) {
    let file = std::fs::File::create(path).unwrap();
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        file,
        flate2::Compression::fast(),
    ));
    for (name, kind, link, data) in entries {
        let mut header = tar::Header::new_gnu();
        let old = header.as_old_mut();
        old.name[..name.len()].copy_from_slice(name.as_bytes());
        old.linkname[..link.len()].copy_from_slice(link.as_bytes());
        header.set_entry_type(*kind);
        header.set_mode(0o755);
        header.set_size(data.len() as u64);
        header.set_cksum();
        builder.append(&header, *data).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap();
}

#[test]
fn an_archive_unpacks_only_plain_files_and_folders_inside_its_folder() {
    use tar::EntryType::{Directory, Link, Regular, Symlink};
    let temp = tempfile::tempdir().unwrap();
    let unpack = |name: &str, entries: &[(&str, tar::EntryType, &str, &[u8])], max: u64| {
        let archive = temp.path().join(format!("{name}.tar.gz"));
        tar_gz(&archive, entries);
        let dest = temp.path().join(name).join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        (io::unpack_tar_gz(&archive, &dest, max), dest)
    };

    let (ok, dest) = unpack(
        "good",
        &[
            ("./bin/", Directory, "", b""),
            ("./bin/codex", Regular, "", b"version:1"),
        ],
        1 << 20,
    );
    ok.unwrap();
    assert_eq!(
        std::fs::read_to_string(dest.join("bin").join("codex")).unwrap(),
        "version:1"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dest.join("bin").join("codex"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    for (name, entries) in [
        ("parent", vec![("../evil", Regular, "", &b"x"[..])]),
        ("nested", vec![("bin/../../evil", Regular, "", &b"x"[..])]),
        ("absolute", vec![("/tmp/momo-evil", Regular, "", &b"x"[..])]),
        ("drive", vec![("C:/evil", Regular, "", &b"x"[..])]),
        ("symlink", vec![("evil", Symlink, "/etc/passwd", &b""[..])]),
        ("hardlink", vec![("evil", Link, "/etc/passwd", &b""[..])]),
        (
            "link-then-file",
            vec![
                ("bin", Symlink, "..", &b""[..]),
                ("bin/evil", Regular, "", &b"x"[..]),
            ],
        ),
    ] {
        let (result, dest) = unpack(name, &entries, 1 << 20);
        assert!(result.is_err(), "{name} was unpacked");
        let around = dest.parent().unwrap();
        assert!(!around.join("evil").exists(), "{name} escaped");
        assert!(!Path::new("/tmp/momo-evil").exists());
        assert!(!dest.join("evil").exists(), "{name} left a link");
    }

    let (result, dest) = unpack(
        "big",
        &[
            ("a", Regular, "", &[0_u8; 40][..]),
            ("b", Regular, "", &[0_u8; 40][..]),
        ],
        64,
    );
    let error = result.unwrap_err();
    assert!(error.contains("more than 64 bytes"), "{error}");
    assert!(!dest.join("b").exists(), "nothing past the cap is written");
}

fn body_of(
    chunks: Vec<&'static [u8]>,
) -> impl hyper::body::Body<Data = hyper::body::Bytes, Error = std::convert::Infallible> + Unpin {
    http_body_util::StreamBody::new(futures_util::stream::iter(chunks.into_iter().map(|c| {
        Ok::<_, std::convert::Infallible>(hyper::body::Frame::data(
            hyper::body::Bytes::from_static(c),
        ))
    })))
}

#[tokio::test]
async fn a_download_past_its_cap_is_aborted() {
    let temp = tempfile::tempdir().unwrap();
    let digest = Digest::Sha256(HEX64.into());
    let progress = |_: u64, _: Option<u64>| {};

    // An announced length past the cap: refused before a file is made.
    let dest = temp.path().join("announced");
    let error = io::write_body(
        body_of(vec![b"x"]),
        Some(1 << 30),
        &dest,
        &digest,
        1024,
        &progress,
    )
    .await
    .unwrap_err();
    assert!(error.contains("larger than expected"), "{error}");
    assert!(!dest.exists());

    // No length, a stream that keeps going: stopped at the cap, the bytes on disk never past it.
    let dest = temp.path().join("streamed");
    let chunk: &'static [u8] = &[7_u8; 400];
    let error = io::write_body(
        body_of(vec![chunk; 10]),
        None,
        &dest,
        &digest,
        1024,
        &progress,
    )
    .await
    .unwrap_err();
    assert!(error.contains("larger than expected"), "{error}");
    assert!(std::fs::metadata(&dest).unwrap().len() <= 1024);

    // Published sizes set the cap, never past the hard ceiling.
    assert_eq!(download_max(None), DOWNLOAD_DEFAULT_MAX);
    assert_eq!(download_max(Some(420 << 20)), 420 << 20);
    assert_eq!(download_max(Some(u64::MAX)), DOWNLOAD_HARD_MAX);
}

#[tokio::test]
async fn an_open_session_runs_its_next_turn_after_the_cli_updates() {
    let h = Harness::new();
    let m = h.manager();
    let kind = ProviderCliKind::ClaudeCode;
    h.io.set_latest("claude", "2.1.0");
    let found = m.ensure_cli_available(kind).await.unwrap();
    // The session opens and holds its executable; turn 1 runs and ends.
    let (binary, hold) = m.hold_session(kind, found);
    assert!(hold.is_some());
    drop(m.acquire(kind, binary.clone()));
    assert!(h.io.probe_version(&binary).await.is_some());

    // Between turns, Momo's copy updates to 2.2.0 (nothing runs, so it goes ahead at once).
    h.io.set_latest("claude", "2.2.0");
    m.update_now(kind).await.unwrap();
    assert_eq!(m.status(kind).unwrap().version.as_deref(), Some("2.2.0"));

    // Turn 2 starts the same path: still there.
    let turn = m.acquire(kind, binary.clone());
    assert_eq!(
        h.io.probe_version(&binary).await.as_deref(),
        Some("2.1.0"),
        "turn 2 finds its executable"
    );
    drop(turn);
    assert!(binary.is_file(), "kept while the session is open");
    assert_eq!(
        h.versions("claude"),
        vec!["2.1.0".to_owned(), "2.2.0".to_owned()]
    );

    // The session ends: its version goes.
    drop(hold);
    assert_eq!(h.versions("claude"), vec!["2.2.0".to_owned()]);
    // A session that resolved a path removed meanwhile holds the current copy instead.
    let (replaced, hold) = m.hold_session(kind, binary.clone());
    assert!(replaced.starts_with(h.root.join("claude").join("versions").join("2.2.0")));
    assert!(hold.is_some());
    // A path outside Momo's folder needs no hold.
    assert!(
        m.hold_session(kind, h.system_exe("claude", "1.0.0"))
            .1
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_waits_for_a_promotion_and_never_removes_the_new_version() {
    let h = Harness::new();
    let m = h.manager();
    let kind = ProviderCliKind::ClaudeCode;
    let rel = exe_name("claude");
    h.io.set_latest("claude", "2.1.0");
    let old = m.ensure_cli_available(kind).await.unwrap();
    let running = m.acquire(kind, old);

    // A promotion of 2.2.0 under the layout lock, caught between its move into `versions/` and the new `current`.
    let lock = m.layout_lock(kind);
    let promoting = lock.lock().unwrap();
    let layout = m.layout.as_ref().unwrap();
    marked_version(&layout.versions_dir("claude"), kind, &rel, "2.2.0");
    assert_eq!(layout.current("claude").as_deref(), Some("2.1.0"));
    // The process ends meanwhile: its release (and the prune it runs) waits for the promotion.
    let releasing = std::thread::spawn(move || drop(running));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(
        !releasing.is_finished(),
        "the release waits for the layout lock"
    );
    layout.set_active("claude", "2.2.0").unwrap();
    drop(promoting);
    releasing.join().unwrap();
    assert_eq!(h.versions("claude"), vec!["2.2.0".to_owned()]);
    assert!(layout.installed_exe(kind, "claude", "2.2.0").is_some());
}

#[tokio::test]
async fn a_dropped_caller_leaves_the_install_to_finish_for_everyone() {
    let h = Harness::new();
    let m = h.manager();
    let mut rx = listen(&m);
    let kind = ProviderCliKind::Codex;
    h.io.set_latest("codex", "0.173.0");
    let gate = Arc::new(Notify::new());
    *h.io.gate.lock().unwrap() = Some(Arc::clone(&gate));
    // The caller gives up (its request timed out, its window closed) mid-download.
    let gave_up = tokio::time::timeout(
        std::time::Duration::from_millis(50),
        m.ensure_cli_available(kind),
    )
    .await;
    assert!(gave_up.is_err());
    assert_eq!(h.io.downloads.load(Ordering::SeqCst), 1);
    assert_eq!(m.status(kind).unwrap().phase, Phase::Installing);
    // A second caller joins the same install, which finishes once the bytes arrive.
    let joined = tokio::spawn({
        let m = Arc::clone(&m);
        async move { m.ensure_cli_available(kind).await }
    });
    gate.notify_one();
    let path = joined.await.unwrap().unwrap();
    wait_for(&mut rx, |s| status_of(s, kind).phase == Phase::UpToDate).await;
    assert_eq!(
        h.io.downloads.load(Ordering::SeqCst),
        1,
        "one download for both"
    );
    assert!(path.starts_with(h.root.join("codex").join("versions").join("0.173.0")));
}

#[tokio::test]
async fn an_in_place_update_waits_for_the_tool_updater_on_the_same_cli() {
    let h = Harness::new();
    h.system_exe("claude", "2.1.0");
    h.io.set_latest("claude", "2.2.0");
    let m = h.manager();
    let mut rx = listen(&m);
    let kind = ProviderCliKind::ClaudeCode;
    // `tools/cli` is running its own `claude update`.
    let lock = system_update_lock("claude");
    let other = lock.lock().await;
    let update = tokio::spawn({
        let m = Arc::clone(&m);
        async move { m.update_now(kind).await }
    });
    wait_for(&mut rx, |s| status_of(s, kind).phase == Phase::Updating).await;
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        h.io.self_updates.load(Ordering::SeqCst),
        0,
        "not beside the other run"
    );
    drop(other);
    update.await.unwrap().unwrap();
    assert_eq!(h.io.self_updates.load(Ordering::SeqCst), 1);
    assert_eq!(m.status(kind).unwrap().version.as_deref(), Some("2.2.0"));
}

#[tokio::test]
async fn a_deferred_automatic_update_is_dropped_once_auto_update_is_turned_off() {
    let h = Harness::new();
    let system = h.system_exe("agy", "1.5.0");
    h.io.set_latest("agy", "1.6.0");
    let m = h.manager();
    let mut rx = listen(&m);
    let kind = ProviderCliKind::Antigravity;

    // The background pass finds 1.6.0 while a session runs: deferred.
    let session = m.acquire(kind, system.clone());
    m.check(kind, true, true).await.unwrap();
    assert_eq!(m.status(kind).unwrap().phase, Phase::DeferredInUse);
    // The person turns "Keep tools up to date" off; then the last session ends.
    crate::prefs::set(
        &h.prefs.to_string_lossy(),
        "toolsAutoUpdate",
        serde_json::json!(false),
    )
    .unwrap();
    drop(session);
    wait_for(&mut rx, |s| {
        status_of(s, kind).phase == Phase::UpdateAvailable
    })
    .await;
    m.run_deferred(kind).await.unwrap();
    assert_eq!(
        h.io.self_updates.load(Ordering::SeqCst),
        0,
        "the automatic update never runs"
    );
    assert_eq!(h.io.downloads.load(Ordering::SeqCst), 0);
    assert!(!m.saved(kind).pending_update);

    // "Update now" is the person's own request: deferred the same way, it still runs when the session ends.
    let session = m.acquire(kind, system.clone());
    m.update_now(kind).await.unwrap();
    assert_eq!(m.status(kind).unwrap().phase, Phase::DeferredInUse);
    drop(session);
    wait_for(&mut rx, |s| {
        let s = status_of(s, kind);
        s.phase == Phase::UpToDate && s.version.as_deref() == Some("1.6.0")
    })
    .await;
    assert_eq!(h.io.self_updates.load(Ordering::SeqCst), 1);
}

#[test]
fn a_relative_executable_path_is_plain_names_split_on_either_slash() {
    assert_eq!(
        layout::plain_parts("bin/codex").unwrap(),
        vec!["bin", "codex"]
    );
    assert_eq!(
        layout::plain_parts("bin\\codex.exe").unwrap(),
        vec!["bin", "codex.exe"]
    );
    assert_eq!(layout::plain_parts("a/b\\c").unwrap(), vec!["a", "b", "c"]);
    for bad in [
        "",
        "/bin/codex",
        "\\bin\\codex",
        "C:\\codex.exe",
        "C:codex",
        "bin/../codex",
        "bin\\..\\codex",
        "./codex",
        "bin//codex",
        "bin\\",
    ] {
        assert!(layout::plain_parts(bad).is_err(), "{bad}");
    }
}

#[cfg(unix)]
#[test]
fn every_folder_on_the_way_to_an_executable_is_checked_whichever_slash_names_it() {
    let temp = tempfile::tempdir().unwrap();
    let layout = layout::Layout::new(temp.path().join("cli-tools"), Platform::host().unwrap());
    let outside = temp.path().join("outside");
    write_exe(&outside.join("codex.exe"), "1");
    let pkg = temp.path().join("cli-tools").join("codex").join("pkg");
    std::fs::create_dir_all(&pkg).unwrap();
    // `bin` is a link to a folder elsewhere holding a regular file: refused for either spelling.
    std::os::unix::fs::symlink(&outside, pkg.join("bin")).unwrap();
    for rel in ["bin/codex.exe", "bin\\codex.exe"] {
        let error = layout.verified_file(&pkg, rel).unwrap_err();
        assert!(error.contains("bin"), "{rel}: {error}");
    }
    // Real folders all the way: found for either spelling.
    let real = temp.path().join("cli-tools").join("codex").join("real");
    write_exe(&real.join("bin").join("codex.exe"), "1");
    for rel in ["bin/codex.exe", "bin\\codex.exe"] {
        assert_eq!(
            layout.verified_file(&real, rel).unwrap(),
            real.join("bin").join("codex.exe")
        );
    }
}

#[cfg(unix)]
#[test]
fn a_staging_folder_is_removed_only_through_real_folders_and_with_its_mark() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("cli-tools");
    let layout = layout::Layout::new(root.clone(), Platform::host().unwrap());
    let guard = layout.create_staging("codex").unwrap();
    let staging = guard.path().to_path_buf();
    std::fs::write(staging.join("download"), "x").unwrap();
    // The tool folder is moved away and a link to it takes its place before the guard drops.
    let moved = temp.path().join("moved");
    std::fs::rename(root.join("codex"), &moved).unwrap();
    std::os::unix::fs::symlink(&moved, root.join("codex")).unwrap();
    drop(guard);
    let name = staging.file_name().unwrap();
    assert!(
        moved.join(name).join("download").is_file(),
        "nothing removed through the link"
    );

    // The launch's sweep: a marked staging folder goes, an unmarked folder of the same name stays.
    std::fs::remove_file(root.join("codex")).unwrap();
    let guard = layout.create_staging("agy").unwrap();
    let marked = guard.path().to_path_buf();
    std::mem::forget(guard);
    let unmarked = root.join("agy").join(".staging-someone-else");
    std::fs::create_dir_all(&unmarked).unwrap();
    layout.sweep_staging("agy");
    assert!(!marked.exists());
    assert!(unmarked.is_dir());
}

#[tokio::test]
async fn an_unreadable_current_pointer_keeps_every_version() {
    for pointer in [Some("not a version\n"), None] {
        let h = Harness::new();
        let kind = ProviderCliKind::ClaudeCode;
        let rel = exe_name("claude");
        let versions = h.root.join("claude").join("versions");
        marked_version(&versions, kind, &rel, "2.1.0");
        marked_version(&versions, kind, &rel, "2.2.0");
        let current = h.root.join("claude").join("current");
        match pointer {
            // A torn or garbled write.
            Some(text) => std::fs::write(&current, text).unwrap(),
            // Not a file Momo can read (as a Windows lock or a permission error is).
            None => std::fs::create_dir_all(&current).unwrap(),
        }
        let layout = layout::Layout::new(h.root.clone(), Platform::host().unwrap());
        assert!(layout.read_current("claude").is_err());
        let staging = layout.create_staging("claude").unwrap();
        let leftover = staging.path().to_path_buf();
        std::mem::forget(staging);

        let _m = h.manager();
        assert_eq!(
            h.versions("claude"),
            vec!["2.1.0".to_owned(), "2.2.0".to_owned()],
            "{pointer:?}"
        );
        assert!(!leftover.exists(), "staging is still swept");
    }

    // No pointer at all: an unused marked version is an earlier launch's leftover.
    let h = Harness::new();
    let kind = ProviderCliKind::ClaudeCode;
    marked_version(
        &h.root.join("claude").join("versions"),
        kind,
        &exe_name("claude"),
        "2.1.0",
    );
    let layout = layout::Layout::new(h.root.clone(), Platform::host().unwrap());
    assert_eq!(layout.read_current("claude"), Ok(None));
    let _m = h.manager();
    assert!(h.versions("claude").is_empty());
}

#[tokio::test]
async fn an_in_place_update_looks_again_once_the_other_updater_is_done() {
    let kind = ProviderCliKind::Antigravity;
    let held = |m: &Arc<CliManager>, auto: bool| {
        let m = Arc::clone(m);
        tokio::spawn(async move {
            if auto {
                m.check(kind, true, true).await
            } else {
                m.update_now(kind).await
            }
        })
    };
    let lock = system_update_lock("agy");

    // (a) A session started while it waited: deferred, nothing replaced under it.
    let h = Harness::new();
    let system = h.system_exe("agy", "1.5.0");
    h.io.set_latest("agy", "1.6.0");
    let m = h.manager();
    let mut rx = listen(&m);
    let other = lock.lock().await;
    let update = held(&m, false);
    wait_for(&mut rx, |s| status_of(s, kind).phase == Phase::Updating).await;
    let session = m.acquire(kind, system.clone());
    drop(other);
    update.await.unwrap().unwrap();
    assert_eq!(m.status(kind).unwrap().phase, Phase::DeferredInUse);
    assert_eq!(h.io.self_updates.load(Ordering::SeqCst), 0);
    assert!(m.saved(kind).pending_manual);
    drop(session);

    // (b) The other updater brought it up to date meanwhile: nothing runs.
    let h = Harness::new();
    let system = h.system_exe("agy", "1.5.0");
    h.io.set_latest("agy", "1.6.0");
    let m = h.manager();
    let mut rx = listen(&m);
    let other = lock.lock().await;
    let update = held(&m, false);
    wait_for(&mut rx, |s| status_of(s, kind).phase == Phase::Updating).await;
    write_exe(&system, "1.6.0");
    drop(other);
    update.await.unwrap().unwrap();
    let status = m.status(kind).unwrap();
    assert_eq!(
        (status.phase, status.version.as_deref()),
        (Phase::UpToDate, Some("1.6.0"))
    );
    assert_eq!(h.io.self_updates.load(Ordering::SeqCst), 0);

    // (c) An automatic update while "Keep tools up to date" was turned off meanwhile: not run.
    let h = Harness::new();
    h.system_exe("agy", "1.5.0");
    h.io.set_latest("agy", "1.6.0");
    let m = h.manager();
    let mut rx = listen(&m);
    let other = lock.lock().await;
    let update = held(&m, true);
    wait_for(&mut rx, |s| status_of(s, kind).phase == Phase::Updating).await;
    crate::prefs::set(
        &h.prefs.to_string_lossy(),
        "toolsAutoUpdate",
        serde_json::json!(false),
    )
    .unwrap();
    drop(other);
    update.await.unwrap().unwrap();
    assert_eq!(m.status(kind).unwrap().phase, Phase::UpdateAvailable);
    assert_eq!(h.io.self_updates.load(Ordering::SeqCst), 0);
    assert!(!m.saved(kind).pending_update);
}

#[tokio::test]
async fn an_automatic_check_keeps_an_earlier_update_now_the_persons_request() {
    let h = Harness::new();
    let system = h.system_exe("agy", "1.5.0");
    h.io.set_latest("agy", "1.6.0");
    let m = h.manager();
    let mut rx = listen(&m);
    let kind = ProviderCliKind::Antigravity;
    let session = m.acquire(kind, system.clone());
    m.update_now(kind).await.unwrap();
    assert!(m.saved(kind).pending_manual);
    // The background pass defers again, then "Keep tools up to date" is turned off.
    m.check(kind, true, true).await.unwrap();
    assert!(m.saved(kind).pending_update && m.saved(kind).pending_manual);
    crate::prefs::set(
        &h.prefs.to_string_lossy(),
        "toolsAutoUpdate",
        serde_json::json!(false),
    )
    .unwrap();
    drop(session);
    wait_for(&mut rx, |s| {
        let s = status_of(s, kind);
        s.phase == Phase::UpToDate && s.version.as_deref() == Some("1.6.0")
    })
    .await;
    assert_eq!(h.io.self_updates.load(Ordering::SeqCst), 1);
}

#[test]
fn a_huge_tar_record_stops_at_the_stream_cap_and_a_root_entry_is_skipped() {
    use std::io::Read as _;
    // The reader itself: past the limit, an error; up to it, the bytes.
    let mut under = io::Bounded::new(&[1_u8; 100][..], 100);
    let mut all = Vec::new();
    under.read_to_end(&mut all).unwrap();
    assert_eq!(all.len(), 100);
    let mut over = io::Bounded::new(&[1_u8; 101][..], 100);
    let error = over.read_to_end(&mut Vec::new()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(
        error
            .to_string()
            .contains("archive exceeds max unpacked size")
    );

    let temp = tempfile::tempdir().unwrap();
    // A PAX record of 1 MiB (which the `tar` crate would hold in memory whole) in a stream capped at 64 KiB.
    let archive = temp.path().join("pax.tar.gz");
    let pax = vec![b'a'; 1 << 20];
    tar_gz(
        &archive,
        &[
            ("pax", tar::EntryType::XHeader, "", &pax[..]),
            ("codex", tar::EntryType::Regular, "", b"x"),
        ],
    );
    let dest = temp.path().join("pax");
    std::fs::create_dir(&dest).unwrap();
    let file = std::fs::File::open(&archive).unwrap();
    let stream = io::Bounded::new(flate2::read::GzDecoder::new(file), 64 << 10);
    let error = io::unpack_tar(stream, &dest, 1 << 30).unwrap_err();
    assert!(error.contains("exceeds max unpacked size"), "{error}");
    assert!(!dest.join("codex").exists());

    // The archive's own `./` root, as many tarballs list first, is not an empty path.
    let archive = temp.path().join("root.tar.gz");
    tar_gz(
        &archive,
        &[
            ("./", tar::EntryType::Directory, "", b""),
            (".", tar::EntryType::Directory, "", b""),
            ("./bin/codex", tar::EntryType::Regular, "", b"version:1"),
        ],
    );
    let dest = temp.path().join("root");
    std::fs::create_dir(&dest).unwrap();
    io::unpack_tar_gz(&archive, &dest, 1 << 20).unwrap();
    assert!(dest.join("bin").join("codex").is_file());
}
