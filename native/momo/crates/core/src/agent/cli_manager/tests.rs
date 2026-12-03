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
    offline: Mutex<bool>,
    /// When set, a download waits here (concurrent callers pile up on the install).
    gate: Mutex<Option<Arc<Notify>>>,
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
            write_exe(&exe, version);
            Ok(())
        })
    }

    fn probe_version<'a>(&'a self, exe: &'a Path) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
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
            system_env: Arc::new(move || env.clone()),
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
        detect_cli_in(backend, &m.discovery_env())
            .binary_path
            .is_none()
    );

    let path = m.ensure_cli_available(kind).await.unwrap();
    assert!(path.starts_with(h.root.join("claude").join("versions").join("2.1.335")));
    // The caller's next lookup (a sign-in, a session) finds it through ordinary discovery.
    let found = detect_cli_in(backend, &m.discovery_env());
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
    // Once the interval has passed, it checks again.
    h.clock
        .fetch_add(CHECK_INTERVAL.as_millis() as u64, Ordering::SeqCst);
    m.check(ProviderCliKind::Codex, false, true).await.unwrap();
    assert_eq!(h.io.fetches.load(Ordering::SeqCst), after_first + 1);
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
        &m.discovery_env(),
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
async fn an_outdated_copy_without_its_own_updater_gets_a_preferred_managed_copy() {
    let h = Harness::new();
    let system = h.system_exe("codex", "0.160.0");
    h.io.set_latest("codex", "0.173.0");
    let m = h.manager();
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    assert_eq!(
        detect_cli_in(backend, &m.discovery_env()).binary_path,
        Some(system.clone())
    );
    m.update_now(ProviderCliKind::Codex).await.unwrap();
    let found = detect_cli_in(backend, &m.discovery_env());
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
        detect_cli_in(backend, &m.discovery_env()).source,
        Some(DiscoverySource::ManagedCopy)
    );
    write_exe(&system, "0.173.0");
    m.check(ProviderCliKind::Codex, true, true).await.unwrap();
    assert_eq!(
        detect_cli_in(backend, &m.discovery_env()).binary_path,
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
        system_env: Arc::new(move || env.clone()),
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

#[test]
fn a_page_names_only_a_managed_cli() {
    let args = |v: serde_json::Value| vec![v];
    assert_eq!(
        ipc::cli_arg(&args(serde_json::json!("codex")), 0, "t").unwrap(),
        ProviderCliKind::Codex
    );
    assert!(ipc::cli_arg(&args(serde_json::json!("generic_pty")), 0, "t").is_err());
    assert!(ipc::cli_arg(&args(serde_json::json!("rm -rf /")), 0, "t").is_err());
    assert!(ipc::cli_arg(&[], 0, "t").is_err());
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
        system_env: Arc::new(move || env.clone()),
        now_ms: Arc::new(now_ms_system),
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
