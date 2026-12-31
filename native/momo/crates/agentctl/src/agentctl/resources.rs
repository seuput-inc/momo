use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use momo_checks::heavy::{BudgetSnapshot, MemoryPressure};

const NUMERIC_BUILD_LIMITS: [&str; 7] = [
    "CARGO_BUILD_JOBS",
    "CMAKE_BUILD_PARALLEL_LEVEL",
    "RUST_TEST_THREADS",
    "CARGO_PROFILE_DEV_CODEGEN_UNITS",
    "CARGO_PROFILE_TEST_CODEGEN_UNITS",
    "RAYON_NUM_THREADS",
    "NEXTEST_TEST_THREADS",
];

pub const NO_CARGO_GATE_ENV: &str = "MOMO_NO_CARGO_GATE";
const CARGO_SHIM_ACTIVE_ENV: &str = "MOMO_CARGO_SHIM_ACTIVE";
const RUSTC_WRAPPER_ENV: &str = "RUSTC_WRAPPER";
const MOMO_CLI_ENV: &str = "MOMO_CLI_COMMAND";

const POSIX_CARGO_SHIM: &str = r#"#!/bin/sh
# momo-cargo-gate-shim v1
SHIM_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" 2>/dev/null && pwd -P)

find_real_cargo() {
  old_ifs=$IFS
  IFS=:
  for dir in $PATH; do
    [ -n "$dir" ] || continue
    cand_dir=$(CDPATH= cd -- "$dir" 2>/dev/null && pwd -P) || continue
    [ "$cand_dir" = "$SHIM_DIR" ] && continue
    for bin in cargo cargo.exe; do
      if [ -x "$dir/$bin" ] && [ ! -d "$dir/$bin" ]; then
        IFS=$old_ifs
        printf '%s\n' "$dir/$bin"
        return 0
      fi
    done
  done
  IFS=$old_ifs
  for fallback in "$HOME/.cargo/bin/cargo" "$HOME/.cargo/bin/cargo.exe" "/opt/homebrew/bin/cargo" "/usr/local/bin/cargo" "/usr/bin/cargo"; do
    if [ -x "$fallback" ] && [ ! -d "$fallback" ]; then
      cand_dir=$(CDPATH= cd -- "$(dirname -- "$fallback")" 2>/dev/null && pwd -P) || continue
      [ "$cand_dir" = "$SHIM_DIR" ] && continue
      printf '%s\n' "$fallback"
      return 0
    fi
  done
  return 1
}

REAL_CARGO=$(find_real_cargo)
if [ -z "$REAL_CARGO" ]; then
  printf '%s\n' "cargo: command not found" >&2
  exit 127
fi

if [ "${MOMO_NO_CARGO_GATE:-}" = "1" ] || [ "${MOMO_CARGO_SHIM_ACTIVE:-}" = "1" ]; then
  exec "$REAL_CARGO" "$@"
fi

MOMO_BIN=""
if [ -n "${MOMO_CLI_COMMAND:-}" ] && [ -x "$MOMO_CLI_COMMAND" ] && [ ! -d "$MOMO_CLI_COMMAND" ]; then
  MOMO_BIN="$MOMO_CLI_COMMAND"
else
  MOMO_BIN=$(command -v momo 2>/dev/null || command -v momo.exe 2>/dev/null || true)
  if [ -n "$MOMO_BIN" ] && { [ ! -x "$MOMO_BIN" ] || [ -d "$MOMO_BIN" ]; }; then
    MOMO_BIN=""
  fi
fi

if [ -z "$MOMO_BIN" ]; then
  exec "$REAL_CARGO" "$@"
fi

SUBCMD=""
SKIP_NEXT=0
for arg in "$@"; do
  if [ "$SKIP_NEXT" = "1" ]; then
    SKIP_NEXT=0
    continue
  fi
  case "$arg" in
    --)
      break
      ;;
    --help|-h|--version|-V)
      exec "$REAL_CARGO" "$@"
      ;;
    -Z|--config|-C|--color|--manifest-path)
      SKIP_NEXT=1
      ;;
    +*|-*)
      ;;
    *)
      if [ -z "$SUBCMD" ]; then
        SUBCMD="$arg"
      fi
      ;;
  esac
done

case "$SUBCMD" in
  build|b|test|t|clippy|check|c|bench|doc|run|r|nextest|install|rustc)
    MOMO_CARGO_SHIM_ACTIVE=1 exec "$MOMO_BIN" run --heavy -- "$REAL_CARGO" "$@"
    ;;
  *)
    exec "$REAL_CARGO" "$@"
    ;;
esac
"#;

#[cfg(any(windows, test))]
const WINDOWS_CARGO_SHIM: &str = "@echo off\r\n\
setlocal EnableExtensions\r\n\
set \"REAL_CARGO=\"\r\n\
for /f \"delims=\" %%I in ('where cargo.exe 2^>nul') do (\r\n\
  if not defined REAL_CARGO (\r\n\
    if /i not \"%%~dpI\"==\"%~dp0\" set \"REAL_CARGO=%%I\"\r\n\
  )\r\n\
)\r\n\
if not defined REAL_CARGO (\r\n\
  if exist \"%USERPROFILE%\\.cargo\\bin\\cargo.exe\" set \"REAL_CARGO=%USERPROFILE%\\.cargo\\bin\\cargo.exe\"\r\n\
)\r\n\
if not defined REAL_CARGO (\r\n\
  >&2 echo cargo: command not found\r\n\
  exit /b 127\r\n\
)\r\n\
if \"%MOMO_NO_CARGO_GATE%\"==\"1\" goto :passthrough\r\n\
if \"%MOMO_CARGO_SHIM_ACTIVE%\"==\"1\" goto :passthrough\r\n\
set \"MOMO_BIN=\"\r\n\
if defined MOMO_CLI_COMMAND (\r\n\
  if exist \"%MOMO_CLI_COMMAND%\" set \"MOMO_BIN=%MOMO_CLI_COMMAND%\"\r\n\
)\r\n\
if not defined MOMO_BIN (\r\n\
  for /f \"delims=\" %%M in ('where momo.exe 2^>nul') do (\r\n\
    if not defined MOMO_BIN set \"MOMO_BIN=%%M\"\r\n\
  )\r\n\
)\r\n\
if not defined MOMO_BIN goto :passthrough\r\n\
set \"SUBCMD=\"\r\n\
set \"SKIP_NEXT=0\"\r\n\
set \"STOP_SCAN=0\"\r\n\
for %%A in (%*) do call :scan_arg \"%%~A\"\r\n\
if \"%STOP_SCAN%\"==\"2\" goto :passthrough\r\n\
for %%H in (build b test t clippy check c bench doc run r nextest install rustc) do (\r\n\
  if /i \"%SUBCMD%\"==\"%%H\" goto :gated\r\n\
)\r\n\
:passthrough\r\n\
\"%REAL_CARGO%\" %*\r\n\
exit /b %ERRORLEVEL%\r\n\
:gated\r\n\
set \"MOMO_CARGO_SHIM_ACTIVE=1\"\r\n\
\"%MOMO_BIN%\" run --heavy -- \"%REAL_CARGO%\" %*\r\n\
exit /b %ERRORLEVEL%\r\n\
:scan_arg\r\n\
if \"%STOP_SCAN%\"==\"1\" exit /b 0\r\n\
if \"%STOP_SCAN%\"==\"2\" exit /b 0\r\n\
set \"TOK=%~1\"\r\n\
if \"%SKIP_NEXT%\"==\"1\" (\r\n\
  set \"SKIP_NEXT=0\"\r\n\
  exit /b 0\r\n\
)\r\n\
if \"%TOK%\"==\"--\" (set \"STOP_SCAN=1\" & exit /b 0)\r\n\
if \"%TOK%\"==\"--help\" (set \"STOP_SCAN=2\" & exit /b 0)\r\n\
if \"%TOK%\"==\"-h\" (set \"STOP_SCAN=2\" & exit /b 0)\r\n\
if \"%TOK%\"==\"--version\" (set \"STOP_SCAN=2\" & exit /b 0)\r\n\
if \"%TOK%\"==\"-V\" (set \"STOP_SCAN=2\" & exit /b 0)\r\n\
if \"%TOK%\"==\"-Z\" (set \"SKIP_NEXT=1\" & exit /b 0)\r\n\
if \"%TOK%\"==\"--config\" (set \"SKIP_NEXT=1\" & exit /b 0)\r\n\
if \"%TOK%\"==\"-C\" (set \"SKIP_NEXT=1\" & exit /b 0)\r\n\
if \"%TOK%\"==\"--color\" (set \"SKIP_NEXT=1\" & exit /b 0)\r\n\
if \"%TOK%\"==\"--manifest-path\" (set \"SKIP_NEXT=1\" & exit /b 0)\r\n\
if defined SUBCMD exit /b 0\r\n\
if \"%TOK:~0,1%\"==\"-\" exit /b 0\r\n\
if \"%TOK:~0,1%\"==\"+\" exit /b 0\r\n\
set \"SUBCMD=%TOK%\"\r\n\
exit /b 0\r\n";

fn find_key<'a>(env: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    env.keys()
        .find(|k| k.as_str() == name || (cfg!(windows) && k.eq_ignore_ascii_case(name)))
        .map(String::as_str)
}

fn get_env<'a>(env: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    find_key(env, name).and_then(|k| env.get(k).map(String::as_str))
}

/// Computes a conservative per-worker Node.js V8 heap cap in MB from available host RAM and active workers.
fn node_heap_mb(snap: BudgetSnapshot, active_workers: usize) -> u64 {
    if snap.critical {
        return 1024;
    }
    let avail_mb = snap.available_bytes / (1024 * 1024);
    let share = (avail_mb / 2) / (active_workers.max(1) as u64);
    let cap = if snap.warning { 1536 } else { 4096 };
    share.clamp(1024, cap)
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

fn find_sccache_in_paths(path_env: Option<&str>, fallback_dirs: &[PathBuf]) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["sccache.exe", "sccache.cmd", "sccache"]
    } else {
        &["sccache"]
    };
    let mut dirs: Vec<PathBuf> = path_env
        .map(|p| {
            std::env::split_paths(p)
                .filter(|d| !d.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default();
    for dir in fallback_dirs {
        if !dirs.iter().any(|existing| existing == dir) {
            dirs.push(dir.clone());
        }
    }
    for dir in dirs {
        for name in names {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn default_sccache_fallbacks(env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let home = get_env(env, "HOME")
        .or_else(|| get_env(env, "USERPROFILE"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from));
    if let Some(home) = home {
        dirs.push(home.join(".cargo").join("bin"));
    }
    #[cfg(unix)]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
    }
    dirs
}

fn default_shim_dir(env: &BTreeMap<String, String>) -> PathBuf {
    if cfg!(windows) {
        if let Some(local) = get_env(env, "LOCALAPPDATA")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("LOCALAPPDATA")
                    .filter(|d| !d.is_empty())
                    .map(PathBuf::from)
            })
        {
            return local.join("momo").join("shims");
        }
        if let Some(profile) = get_env(env, "USERPROFILE")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .filter(|d| !d.is_empty())
                    .map(PathBuf::from)
            })
        {
            return profile
                .join("AppData")
                .join("Local")
                .join("momo")
                .join("shims");
        }
        return std::env::temp_dir().join("momo-shims");
    }
    if let Some(xdg) = get_env(env, "XDG_CACHE_HOME")
        .filter(|d| d.starts_with('/'))
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("XDG_CACHE_HOME")
                .filter(|d| Path::new(d).is_absolute())
                .map(PathBuf::from)
        })
    {
        return xdg.join("momo").join("shims");
    }
    if let Some(home) = get_env(env, "HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|d| !d.is_empty())
                .map(PathBuf::from)
        })
    {
        return home.join(".cache").join("momo").join("shims");
    }
    std::env::temp_dir().join("momo-shims")
}

fn write_shim_file(path: &Path, content: &str, executable: bool) -> std::io::Result<()> {
    if fs::read_to_string(path).ok().as_deref() == Some(content) {
        #[cfg(unix)]
        if executable {
            use std::os::unix::fs::PermissionsExt;
            let is_exec = fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false);
            if is_exec {
                return Ok(());
            }
        }
        #[cfg(not(unix))]
        {
            let _ = executable;
            return Ok(());
        }
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp, content)?;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        // Another concurrent worker may have placed the identical shim first.
        if fs::read_to_string(path).ok().as_deref() == Some(content) {
            return Ok(());
        }
        return Err(err);
    }
    Ok(())
}

/// Ensures the lightweight `cargo` heavy-gate shim script(s) exist in `dir`.
pub fn ensure_cargo_shim(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    write_shim_file(&dir.join("cargo"), POSIX_CARGO_SHIM, true)?;
    #[cfg(windows)]
    write_shim_file(&dir.join("cargo.cmd"), WINDOWS_CARGO_SHIM, false)?;
    Ok(())
}

fn prepend_path(env: &mut BTreeMap<String, String>, dir: &Path) {
    let key = find_key(env, "PATH")
        .map(str::to_owned)
        .unwrap_or_else(|| "PATH".to_owned());
    let base: OsString = match env.get(&key).filter(|v| !v.is_empty()) {
        Some(existing) => OsString::from(existing),
        None => match std::env::var_os("PATH").filter(|v| !v.is_empty()) {
            Some(inherited) => inherited,
            None => return,
        },
    };
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&base)
        .filter(|entry| !entry.as_os_str().is_empty())
        .collect();
    if dirs.iter().any(|entry| entry == dir) {
        return;
    }
    dirs.insert(0, dir.to_path_buf());
    if let Ok(joined) = std::env::join_paths(dirs)
        && let Ok(text) = joined.into_string()
    {
        env.insert(key, text);
    }
}

/// The account and login shell have already supplied their environment. Only fill missing limits,
/// dynamically distribute host build/RAM budgets across active workers, enable `sccache` when
/// available, and prepend the `cargo` heavy-gate shim to `PATH` unless opted out.
pub fn limit_build_jobs(env: &mut BTreeMap<String, String>) {
    limit_build_jobs_with_cli(env, None);
}

/// Variant for launch sites that hold `MOMO_CLI_COMMAND` in a separate control-env table.
pub fn limit_build_jobs_with_cli(env: &mut BTreeMap<String, String>, control_cli: Option<&str>) {
    let snap = momo_checks::heavy::budget_snapshot();
    let active_workers = crate::agentctl::service::active_host_workers();
    if get_env(env, crate::procs::SESSION_TAG_ENV)
        .is_some_and(crate::agentctl::service::blocking_checks)
    {
        env.insert(momo_checks::heavy::BLOCKING_ENV.into(), "1".into());
    } else {
        env.remove(momo_checks::heavy::BLOCKING_ENV);
    }
    let fallbacks = default_sccache_fallbacks(env);
    let has_cli = get_env(env, MOMO_CLI_ENV).is_some_and(|v| !v.trim().is_empty())
        || control_cli.is_some_and(|v| !v.trim().is_empty());
    let shim_dir = has_cli.then(|| default_shim_dir(env));
    limit_build_jobs_inner(env, snap, active_workers, &fallbacks, shim_dir.as_deref());
}

fn limit_build_jobs_inner(
    env: &mut BTreeMap<String, String>,
    snap: BudgetSnapshot,
    active_workers: usize,
    sccache_fallbacks: &[PathBuf],
    shim_dir: Option<&Path>,
) {
    let jobs = snap.worker_jobs(active_workers).to_string();
    for key in NUMERIC_BUILD_LIMITS {
        let existing = find_key(env, key).map(str::to_owned);
        match existing {
            Some(k) if env.get(&k).is_some_and(|v| !v.trim().is_empty()) => {}
            Some(k) => {
                env.insert(k, jobs.clone());
            }
            None => {
                env.insert(key.into(), jobs.clone());
            }
        }
    }

    // This is a share for ordinary tools at worker launch. A build that later holds
    // its own heavy slot can re-budget only the default we supplied.
    let key = find_key(env, "NODE_OPTIONS")
        .unwrap_or("NODE_OPTIONS")
        .to_owned();
    let current = env.get(&key).map_or("", String::as_str);
    if !current.replace('_', "-").contains("--max-old-space-size") {
        let mb = node_heap_mb(snap, active_workers);
        let space = if current.is_empty() { "" } else { " " };
        env.insert(key, format!("{current}{space}--max-old-space-size={mb}"));
        env.insert("MOMO_NODE_HEAP_MB".into(), mb.to_string());
    }

    // Auto-enable sccache when installed and RUSTC_WRAPPER is absent or empty.
    let wrapper_key = find_key(env, RUSTC_WRAPPER_ENV).map(str::to_owned);
    let wrapper_empty = wrapper_key
        .as_deref()
        .and_then(|k| env.get(k))
        .is_none_or(|v| v.trim().is_empty());
    if wrapper_empty
        && let Some(sccache) = find_sccache_in_paths(get_env(env, "PATH"), sccache_fallbacks)
        && let Some(path_str) = sccache.to_str()
    {
        env.insert(
            wrapper_key.unwrap_or_else(|| RUSTC_WRAPPER_ENV.into()),
            path_str.to_owned(),
        );
    }

    // Prepend lightweight cargo heavy-gate shim unless opted out or re-entering.
    let opt_out = get_env(env, NO_CARGO_GATE_ENV) == Some("1")
        || get_env(env, CARGO_SHIM_ACTIVE_ENV) == Some("1");
    if !opt_out
        && let Some(dir) = shim_dir
        && ensure_cargo_shim(dir).is_ok()
    {
        prepend_path(env, dir);
    }
}

/// Memory one coding worker holds besides the builds the heavy slots gate: its agent CLI or omp, language servers and
/// the node tooling it starts. Not a per-device number: the budget divides the computer's own RAM by it.
const WORKER_MEM: u64 = 2 * 1024 * 1024 * 1024;

/// How hard the host's memory is pressed, as the resource guard reads it.
pub fn pressure_level(snap: BudgetSnapshot) -> MemoryPressure {
    if snap.critical {
        MemoryPressure::Critical
    } else if snap.warning {
        MemoryPressure::Warn
    } else {
        MemoryPressure::Normal
    }
}

/// The host-wide budget of concurrent workers (every bot and chat on this computer together), computed from the
/// computer's physical and available RAM, its memory pressure and the workers already running; never a fixed number.
/// `code` bounds coding workers; light ones (`throwaway` questions that edit nothing) get `light` above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostWorkerBudget {
    pub active: usize,
    pub code: usize,
    pub light: usize,
    pub pressure: MemoryPressure,
    pub available_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkerKind {
    Code,
    Light,
    Maintenance,
}

impl HostWorkerBudget {
    /// A quarter of RAM stays the system's and the apps'; each worker takes `WORKER_MEM` of the rest, at most one per
    /// core. What is free now caps growth (an eighth of RAM kept free), a pressure warning holds the count where it is
    /// and critical pressure starts nothing. One worker may always start on an idle host short of critical pressure.
    pub fn compute(snap: BudgetSnapshot, cores: usize, active: usize) -> Self {
        let pressure = pressure_level(snap);
        let total = snap.total_bytes;
        let capacity = (((total - total / 4) / WORKER_MEM) as usize)
            .min(cores.max(1))
            .max(1);
        let headroom =
            (snap.available_bytes.min(total).saturating_sub(total / 8) / WORKER_MEM) as usize;
        let (code, light_extra) = match pressure {
            MemoryPressure::Normal => (
                capacity.min(active + headroom).max(1),
                (capacity / 2).max(1),
            ),
            MemoryPressure::Warn => (capacity.min(active).max(1), 1),
            MemoryPressure::Critical => (capacity.min(active), 0),
        };
        Self {
            active,
            code,
            light: code + light_extra,
            pressure,
            available_bytes: snap.available_bytes,
            total_bytes: total,
        }
    }

    /// Whether one more worker (`light` or coding) may start now.
    pub fn admits(&self, light: bool) -> bool {
        self.active < if light { self.light } else { self.code }
    }

    /// A fresh system task may pass the one occupied slot only if one full worker
    /// still fits above the same reserve as normal growth. The absolute load check
    /// matters because pressure budgets are recomputed from active on every poll.
    pub(crate) fn admits_worker(&self, kind: WorkerKind) -> bool {
        self.admits(kind == WorkerKind::Light)
            || (kind == WorkerKind::Maintenance
                && self.pressure != MemoryPressure::Normal
                && self.active == 1
                && self.code == 1
                && self.available_bytes <= self.total_bytes
                && self.available_bytes.saturating_sub(self.total_bytes / 8) >= WORKER_MEM)
    }

    /// Coding worker slots still free.
    pub fn free(&self) -> usize {
        self.code.saturating_sub(self.active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn explicit_build_limits_win_and_missing_ones_share_the_host_budget() {
        let mut env = BTreeMap::new();
        limit_build_jobs(&mut env);
        for key in NUMERIC_BUILD_LIMITS {
            assert_eq!(env[key], env[NUMERIC_BUILD_LIMITS[0]], "{key}");
        }
        assert!((1..=4).contains(&env[NUMERIC_BUILD_LIMITS[0]].parse::<usize>().unwrap()));
        assert!(env["NODE_OPTIONS"].starts_with("--max-old-space-size="));

        env.insert(NUMERIC_BUILD_LIMITS[0].into(), "9".into());
        env.insert("NODE_OPTIONS".into(), "--max-old-space-size=8192".into());
        limit_build_jobs(&mut env);
        assert_eq!(env[NUMERIC_BUILD_LIMITS[0]], "9");
        assert_eq!(env["NODE_OPTIONS"], "--max-old-space-size=8192");
    }

    #[test]
    fn dynamic_budget_scales_with_active_workers_and_pressure() {
        let snap = BudgetSnapshot {
            jobs: 16,
            available_bytes: 16 * GIB,
            total_bytes: 32 * GIB,
            warning: false,
            critical: false,
        };
        let mut single = BTreeMap::new();
        limit_build_jobs_inner(&mut single, snap, 1, &[], None);
        assert_eq!(single["CARGO_BUILD_JOBS"], "4");
        assert_eq!(single["CARGO_PROFILE_DEV_CODEGEN_UNITS"], "4");
        assert_eq!(single["CARGO_PROFILE_TEST_CODEGEN_UNITS"], "4");
        assert_eq!(single["RAYON_NUM_THREADS"], "4");
        assert_eq!(single["NEXTEST_TEST_THREADS"], "4");
        assert_eq!(single["NODE_OPTIONS"], "--max-old-space-size=4096");

        let mut four = BTreeMap::new();
        limit_build_jobs_inner(&mut four, snap, 4, &[], None);
        assert_eq!(four["CARGO_BUILD_JOBS"], "2");
        assert_eq!(four["RAYON_NUM_THREADS"], "2");
        assert_eq!(four["NODE_OPTIONS"], "--max-old-space-size=2048");

        let mut eight = BTreeMap::new();
        limit_build_jobs_inner(&mut eight, snap, 8, &[], None);
        assert_eq!(eight["CARGO_BUILD_JOBS"], "1");
        assert_eq!(eight["NODE_OPTIONS"], "--max-old-space-size=1024");
        assert_eq!(eight["MOMO_NODE_HEAP_MB"], "1024");

        let mut warn = BTreeMap::new();
        limit_build_jobs_inner(
            &mut warn,
            BudgetSnapshot {
                warning: true,
                ..snap
            },
            1,
            &[],
            None,
        );
        assert_eq!(warn["CARGO_BUILD_JOBS"], "1");
        assert_eq!(warn["NODE_OPTIONS"], "--max-old-space-size=1536");

        let mut crit = BTreeMap::new();
        limit_build_jobs_inner(
            &mut crit,
            BudgetSnapshot {
                warning: true,
                critical: true,
                ..snap
            },
            1,
            &[],
            None,
        );
        assert_eq!(crit["CARGO_BUILD_JOBS"], "1");
        assert_eq!(crit["NODE_OPTIONS"], "--max-old-space-size=1024");
    }

    #[test]
    fn explicit_heap_limits_are_never_marked_as_worker_defaults() {
        for options in [
            "--max-old-space-size=1024",
            "--max_old_space_size=1024 --use-system-ca",
            "--max-old-space-size-percentage=25",
        ] {
            let mut env = BTreeMap::from([("NODE_OPTIONS".into(), options.to_owned())]);
            limit_build_jobs_inner(
                &mut env,
                momo_checks::heavy::budget_snapshot(),
                1,
                &[],
                None,
            );
            assert_eq!(env["NODE_OPTIONS"], options);
            assert!(!env.contains_key("MOMO_NODE_HEAP_MB"));
        }
    }

    #[test]
    fn node_options_appends_heap_cap_to_non_heap_flags() {
        let snap = BudgetSnapshot {
            jobs: 4,
            available_bytes: 8 * GIB,
            total_bytes: 16 * GIB,
            warning: false,
            critical: false,
        };
        let mut env = BTreeMap::from([("NODE_OPTIONS".into(), "--use-system-ca".into())]);
        limit_build_jobs_inner(&mut env, snap, 2, &[], None);
        assert_eq!(
            env["NODE_OPTIONS"],
            "--use-system-ca --max-old-space-size=2048"
        );
    }

    #[test]
    fn sccache_auto_fills_empty_rustc_wrapper_and_preserves_explicit_one() {
        let dir = tempfile::tempdir().unwrap();
        let bin_name = if cfg!(windows) {
            "sccache.exe"
        } else {
            "sccache"
        };
        let bin = dir.path().join(bin_name);
        fs::write(&bin, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let snap = BudgetSnapshot {
            jobs: 2,
            available_bytes: 8 * GIB,
            total_bytes: 16 * GIB,
            warning: false,
            critical: false,
        };
        let path_str = dir.path().to_string_lossy().into_owned();

        let mut absent = BTreeMap::from([("PATH".into(), path_str.clone())]);
        limit_build_jobs_inner(&mut absent, snap, 1, &[], None);
        assert_eq!(PathBuf::from(&absent[RUSTC_WRAPPER_ENV]), bin);

        let mut empty = BTreeMap::from([
            ("PATH".into(), path_str.clone()),
            (RUSTC_WRAPPER_ENV.into(), String::new()),
        ]);
        limit_build_jobs_inner(&mut empty, snap, 1, &[], None);
        assert_eq!(PathBuf::from(&empty[RUSTC_WRAPPER_ENV]), bin);

        let mut explicit = BTreeMap::from([
            ("PATH".into(), path_str),
            (RUSTC_WRAPPER_ENV.into(), "/custom/wrapper".into()),
        ]);
        limit_build_jobs_inner(&mut explicit, snap, 1, &[], None);
        assert_eq!(explicit[RUSTC_WRAPPER_ENV], "/custom/wrapper");
    }

    #[test]
    fn cargo_shim_prepends_path_once_and_honors_opt_out() {
        let dir = tempfile::tempdir().unwrap();
        let shim_dir = dir.path().join("shims");
        let snap = BudgetSnapshot {
            jobs: 2,
            available_bytes: 8 * GIB,
            total_bytes: 16 * GIB,
            warning: false,
            critical: false,
        };

        let mut env = BTreeMap::from([
            ("PATH".into(), "/usr/bin".into()),
            (MOMO_CLI_ENV.into(), "/app/momo".into()),
        ]);
        limit_build_jobs_inner(&mut env, snap, 1, &[], Some(&shim_dir));
        let entries: Vec<PathBuf> = std::env::split_paths(&env["PATH"]).collect();
        assert_eq!(entries[0], shim_dir);
        assert!(shim_dir.join("cargo").is_file());
        #[cfg(windows)]
        assert!(shim_dir.join("cargo.cmd").is_file());

        // Calling again does not duplicate the shim entry.
        limit_build_jobs_inner(&mut env, snap, 1, &[], Some(&shim_dir));
        let entries2: Vec<PathBuf> = std::env::split_paths(&env["PATH"]).collect();
        assert_eq!(entries2.iter().filter(|p| **p == shim_dir).count(), 1);

        // Opt-out leaves PATH untouched.
        let mut opted_out = BTreeMap::from([
            ("PATH".into(), "/usr/bin".into()),
            (MOMO_CLI_ENV.into(), "/app/momo".into()),
            (NO_CARGO_GATE_ENV.into(), "1".into()),
        ]);
        limit_build_jobs_inner(&mut opted_out, snap, 1, &[], Some(&shim_dir));
        assert_eq!(opted_out["PATH"], "/usr/bin");

        // Keep Windows shim template referenced in non-Windows builds so clippy sees it used.
        assert!(WINDOWS_CARGO_SHIM.contains("MOMO_NO_CARGO_GATE"));
        assert!(WINDOWS_CARGO_SHIM.contains("MOMO_CARGO_SHIM_ACTIVE"));
    }

    #[cfg(unix)]
    #[test]
    fn cargo_shim_gates_heavy_commands_bypasses_light_and_avoids_reentrancy() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let dir = tempfile::tempdir().unwrap();
        let shim_dir = dir.path().join("shims");
        let real_dir = dir.path().join("real");
        let momo_dir = dir.path().join("momo-bin");
        fs::create_dir_all(&real_dir).unwrap();
        fs::create_dir_all(&momo_dir).unwrap();
        ensure_cargo_shim(&shim_dir).unwrap();

        let fake_cargo = real_dir.join("cargo");
        fs::write(
            &fake_cargo,
            "#!/bin/sh\nprintf 'CARGO:%s|ACTIVE=%s\\n' \"$*\" \"${MOMO_CARGO_SHIM_ACTIVE:-0}\"\n",
        )
        .unwrap();
        fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();

        let fake_momo = momo_dir.join("momo");
        fs::write(
            &fake_momo,
            "#!/bin/sh\nprintf 'MOMO:%s|ACTIVE=%s\\n' \"$*\" \"${MOMO_CARGO_SHIM_ACTIVE:-0}\"\n",
        )
        .unwrap();
        fs::set_permissions(&fake_momo, fs::Permissions::from_mode(0o755)).unwrap();

        let path = std::env::join_paths([
            shim_dir.as_path(),
            real_dir.as_path(),
            Path::new("/usr/bin"),
            Path::new("/bin"),
        ])
        .unwrap();
        let run = |args: &[&str], extra: &[(&str, &str)]| -> String {
            let mut cmd = Command::new(shim_dir.join("cargo"));
            cmd.args(args)
                .env_clear()
                .env("PATH", &path)
                .env("HOME", dir.path())
                .env(MOMO_CLI_ENV, &fake_momo);
            for (k, v) in extra {
                cmd.env(k, v);
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "stderr: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };

        // Heavy subcommands route through `momo run --heavy -- <real_cargo> ...`.
        let build = run(&["build", "--release"], &[]);
        assert_eq!(
            build,
            format!(
                "MOMO:run --heavy -- {} build --release|ACTIVE=1",
                fake_cargo.display()
            )
        );
        let clippy = run(
            &["+1.100.0", "clippy", "--tests", "--", "-D", "warnings"],
            &[],
        );
        assert_eq!(
            clippy,
            format!(
                "MOMO:run --heavy -- {} +1.100.0 clippy --tests -- -D warnings|ACTIVE=1",
                fake_cargo.display()
            )
        );

        // Light / metadata / help / version commands pass straight through to real cargo.
        assert_eq!(run(&["--version"], &[]), "CARGO:--version|ACTIVE=0");
        assert_eq!(run(&["fmt", "--check"], &[]), "CARGO:fmt --check|ACTIVE=0");
        assert_eq!(
            run(&["build", "--help"], &[]),
            "CARGO:build --help|ACTIVE=0"
        );

        // Opt-out and re-entrancy guards bypass momo transparently.
        assert_eq!(
            run(&["test"], &[(NO_CARGO_GATE_ENV, "1")]),
            "CARGO:test|ACTIVE=0"
        );
        assert_eq!(
            run(&["check"], &[(CARGO_SHIM_ACTIVE_ENV, "1")]),
            "CARGO:check|ACTIVE=1"
        );

        // Missing momo binary transparently falls back to real cargo.
        assert_eq!(
            run(&["build"], &[(MOMO_CLI_ENV, "/nonexistent/momo")]),
            "CARGO:build|ACTIVE=0"
        );
    }

    #[test]
    fn the_host_worker_budget_follows_ram_and_pressure_not_a_fixed_number() {
        let snap = |total_gb: u64, free_gb: u64, warning: bool, critical: bool| BudgetSnapshot {
            jobs: 8,
            available_bytes: free_gb * GIB,
            total_bytes: total_gb * GIB,
            warning,
            critical,
        };
        // 16 GB with 10 GB free: capacity 6 (12 GB / 2), headroom 4 → an idle host starts 4, light ones 3 more.
        let idle = HostWorkerBudget::compute(snap(16, 10, false, false), 10, 0);
        assert_eq!((idle.code, idle.light), (4, 7));
        assert!(idle.admits(false));
        // Running workers count against what is free: 4 running with 2 GB left free keeps the cap where they are.
        let busy = HostWorkerBudget::compute(snap(16, 2, false, false), 10, 4);
        assert_eq!(busy.code, 4);
        assert!(!busy.admits(false) && busy.admits(true));
        // A bigger computer gets more, bounded by its cores.
        let big = HostWorkerBudget::compute(snap(64, 50, false, false), 12, 0);
        assert_eq!(big.code, 12);
        // A warning holds the count; one may still start on an idle host. Critical starts nothing.
        let warn = HostWorkerBudget::compute(snap(16, 1, true, false), 10, 3);
        assert_eq!((warn.code, warn.free()), (3, 0));
        assert_eq!(
            HostWorkerBudget::compute(snap(16, 1, true, false), 10, 0).code,
            1
        );
        let critical = HostWorkerBudget::compute(snap(16, 0, false, true), 10, 2);
        assert!(!critical.admits(false) && !critical.admits(true));
        assert_eq!(critical.pressure, MemoryPressure::Critical);
        // An unreadable host (no total) still lets one worker run.
        let unknown = HostWorkerBudget::compute(snap(0, 0, true, false), 4, 0);
        assert_eq!(unknown.code, 1);
    }
}
