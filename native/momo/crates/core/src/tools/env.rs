//! The environment the tools' installs, checks and detection run with, computed in the core (was main's `env`
//! answer: `process.env` with `shellSpawnEnv`'s overlay, or for detection with `spawnPath`).
//!
//! The core was started with main's `process.env` (`core/process.ts` `coreEnvironment`), so its own variables are
//! main's, minus the addresses and tokens of the core's own listeners. Over them: the managed tools' bin folders that
//! exist (`managedToolEnv`, appended as main appended them to its own PATH; Git for Windows' `GIT_INSTALL_ROOT`), on
//! Windows the registry's PATH once an install changed it, then the login shell's variables and the merged spawn PATH
//! (`momo_shellenv`, #189's order). [`refresh`] after an install drops the kept shell probe (POSIX) or reads the
//! registry's PATH again (Windows).
//!
//! Main's own spawns (the stock helper, the tabs' omp, git and gh, the benchmark) read the same environment:
//! `tools.spawnEnv {includeProxy?}` answers what it adds to or changes in the core's variables, `PATH` always
//! (`src/main/spawn-env.ts` drops what main's `process.env` defines but `PATH`, as `shellSpawnEnv` did).
//! `tools.spawnEnvOver {env}` answers the whole environment with `env` over it (`run::over_spawn_env`: selectors and
//! test switches dropped), for a process main hands to another to start (the GitHub sign-in's terminal, was main's
//! `runnerEnv`). `tools.findBin {names, brew?}` finds a tool on the spawn PATH, then in Homebrew's bin dirs (was main's
//! `resolveBin` over `spawnPath`); main keeps a hit, never a miss.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use momo_shellenv::LoginShellEnv;
use serde::Deserialize;

use super::setup::paths::{managed_bin_dirs, managed_git_root};
use super::spawn::off_hub;
use crate::server::{Call, Fault, Registry, Reply};

/// The core's own launch variables, which main's environment never held.
const CORE_ONLY: [&str; 6] = [
    "MOMO_HUB",
    "MOMO_HUB_TOKEN",
    "MOMO_CLIENTS",
    "MOMO_CLIENTS_TOKEN",
    "MOMO_SHELL_TOKEN",
    "MOMO_LEFT_BEHIND",
];

/// `scripts/setup-install-check.ts --hide-system-git` (Windows CI): the runner's real Program Files folders (a JSON
/// object by variable name) while the check's own point at an empty folder, so detection finds no Git for Windows. The
/// registry's PATH loses those folders' `Git` entries (main's `refreshPath` answer dropped them before), and installs
/// and spawns get the real folders back (an installer's PowerShell finds its modules there).
const HIDE_SYSTEM_GIT: &str = "MOMO_TEST_HIDE_SYSTEM_GIT";

/// Windows: a PATH another installer put in the registry is read again at most this often (main read it when a window
/// gained focus, at most once a minute); an install of setup's reads it at once.
const REGISTRY_EVERY: Duration = Duration::from_secs(60);

/// Windows: when the registry's PATH was last read (the core's first ask counts as a read: its inherited PATH is fresh)
/// and what it held.
static REGISTRY: Mutex<(Option<Instant>, Option<String>)> = Mutex::new((None, None));

pub fn register(registry: &mut Registry) {
    registry.add("tools.spawnEnv", |call| Box::pin(spawn_env_method(call)));
    registry.add("tools.spawnEnvOver", |call| {
        Box::pin(spawn_env_over_method(call))
    });
    registry.add("tools.findBin", |call| Box::pin(find_bin_method(call)));
    registry.add("tools.ompCandidates", |call| {
        Box::pin(omp_candidates_method(call))
    });
    registry.add("tools.ompRunEnv", |call| Box::pin(omp_run_env_method(call)));
}

/// `tools.ompCandidates {}`: every omp the spawn environment holds, in main's lookup order (was `ompCandidates` and
/// the spawn PATH of `src/main/omp-runtime.ts`): each PATH folder with omp's launcher names, then the well-known
/// install places, only the files this platform can start. Main reads no PATH to resolve omp.
async fn omp_candidates_method(_call: Call) -> Result<Reply, Fault> {
    let env = crate::run::spawn_env_base().await;
    let base = super::spawn::base();
    let found = off_hub(move || {
        let platform = this_platform();
        let windows = platform == "win32";
        let path = crate::run::env_any_case(&env, "PATH").unwrap_or("");
        let home = std::env::home_dir()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default();
        let profile = env
            .get("USERPROFILE")
            .filter(|profile| !profile.is_empty())
            .map_or(home.as_str(), String::as_str);
        omp_candidates(path, &home, profile, platform)
            .into_iter()
            .filter(|file| {
                let at = momo_base::launch::resolve_against(file, &base, windows);
                momo_base::launch::is_executable_file(Path::new(&at), windows)
            })
            .collect::<Vec<_>>()
    })
    .await;
    Reply::json(&found)
}

/// Every place omp may be installed at, in lookup order (`ompCandidates`): along `path_env`, then Bun's global bin
/// (the profile folder's on Windows) and Homebrew's prefixes.
fn omp_candidates(path_env: &str, home: &str, profile: &str, platform: &str) -> Vec<String> {
    let windows = platform == "win32";
    let names = momo_base::launch::launcher_names("omp", platform);
    let delimiter = if windows { ';' } else { ':' };
    let mut candidates: Vec<String> = path_env
        .split(delimiter)
        .filter(|dir| !dir.is_empty())
        .flat_map(|dir| {
            names
                .iter()
                .map(move |name| crate::fs::path::join(windows, &[dir, name]))
        })
        .collect();
    if windows {
        candidates.push(crate::fs::path::join(
            true,
            &[profile, ".bun", "bin", "omp.exe"],
        ));
    } else {
        candidates.push(crate::fs::path::join(false, &[home, ".bun", "bin", "omp"]));
        candidates.extend(["/opt/homebrew/bin/omp", "/usr/local/bin/omp"].map(str::to_owned));
    }
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|file| seen.insert(file.clone()));
    candidates
}

#[derive(Deserialize)]
struct OmpRunEnvAsk {
    bin: String,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

/// `tools.ompRunEnv {bin, env?}`: the whole environment an omp main still starts runs with (`runOmp`):
/// `env` (main's since the core started, the call's own) laid out as every omp the core starts gets it
/// (`momo_base::run::omp_run_env`).
async fn omp_run_env_method(call: Call) -> Result<Reply, Fault> {
    let ask: OmpRunEnvAsk = call.params()?;
    Reply::json(&crate::run::omp_run_env(&ask.bin, &ask.env).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpawnEnvOverAsk {
    env: BTreeMap<String, String>,
    /// The login shell's proxy variables too.
    #[serde(default)]
    include_proxy: bool,
    /// An omp's binary: its folder and Bun's bin folder go after the PATH (`omp_path_env`; the stock helper's workers,
    /// which keep the person's telemetry setting, so not `tools.ompRunEnv`).
    #[serde(default)]
    omp_bin: Option<String>,
}

/// `tools.spawnEnvOver {env, includeProxy?, ompBin?}`: the whole spawn environment with `env` (a process's own
/// variables) over it, ambient repository selectors and test switches dropped, with `ompBin` omp's and Bun's folders
/// after its PATH. Main's own spawns (the stock helper's workers and sign-in terminal, the land check's shell, memory's
/// commands) read it whole: main computes no spawn environment. An omp tab's lane lays its own out
/// ([`shell_spawn_env`]).
async fn spawn_env_over_method(call: Call) -> Result<Reply, Fault> {
    let ask: SpawnEnvOverAsk = call.params()?;
    let mut env = spawn_env_over(&ask.env, ask.include_proxy).await;
    if let Some(bin) = &ask.omp_bin {
        add_omp_path(&mut env, bin);
    }
    Reply::json(&env)
}

fn add_omp_path(env: &mut BTreeMap<String, String>, bin: &str) {
    let path = crate::run::omp_path_env(
        bin,
        env.get("PATH").map_or("", String::as_str),
        &crate::run::bun_install_dir(env),
    );
    env.insert("PATH".to_owned(), path);
}

/// Prepare the stock worker on the same spawn environment main's tools use. This runs on the blocking pool.
pub(crate) fn stock_package(bin: &str, env: &mut BTreeMap<String, String>) -> Option<String> {
    keep_hidden(env, &process_env());
    add_omp_path(env, bin);
    super::setup::paths::omp_package_root(bin)
}

pub(crate) async fn spawn_env_over(
    own: &BTreeMap<String, String>,
    include_proxy: bool,
) -> BTreeMap<String, String> {
    let mut env = if include_proxy {
        crate::run::over_env(super::ipc::base_env_map(true).await, own)
    } else {
        crate::run::over_spawn_env(own).await
    };
    keep_hidden(&mut env, &process_env());
    env
}

/// The base `tools.spawnEnvOver {includeProxy}` lays a process's own variables over: the spawn environment with the
/// login shell's proxy variables, [`HIDE_SYSTEM_GIT`]'s folders kept hidden. An omp tab's lane starts over it
/// (`momo_base::run::shell_spawn_env_base`, installed by `server::registry`).
pub(crate) async fn shell_spawn_env() -> BTreeMap<String, String> {
    let mut env = super::ipc::base_env_map(true).await;
    keep_hidden(&mut env, &process_env());
    env
}

/// [`HIDE_SYSTEM_GIT`]'s folders as `process` (main's environment) has them, hidden: the install check's omp must find
/// only the managed Git (`scripts/setup-install-check.ts`), as main's own spawns did when they kept main's variables
/// over the core's (the core's installs get the real folders back).
fn keep_hidden(env: &mut BTreeMap<String, String>, process: &BTreeMap<String, String>) {
    for name in hidden_program_files(process).into_keys() {
        match process.get(&name) {
            Some(value) => env.insert(name, value.clone()),
            None => env.remove(&name),
        };
    }
}

#[derive(Deserialize)]
struct FindBinAsk {
    /// File names tried in each PATH directory in order (`gh.exe`, then `gh`, on Windows).
    names: Vec<String>,
    /// Homebrew's bin dirs too, after the PATH (macOS; `MOMO_TEST_BREW_DIRS` replaces them).
    #[serde(default)]
    brew: bool,
    /// Bun's own bin folder too, after the PATH (`BUN_INSTALL`'s, else `.bun` in the home folder: where setup
    /// installs Bun; was main's `findBun`).
    #[serde(default)]
    bun: bool,
}

/// `tools.findBin {names, brew?, bun?}`: the first of `names` along the spawn PATH, then in Homebrew's bin dirs and
/// Bun's; null when none is there.
async fn find_bin_method(call: Call) -> Result<Reply, Fault> {
    let ask: FindBinAsk = call.params()?;
    Reply::json(&find_tool(ask.names, ask.brew, ask.bun).await)
}

/// `tools.findBin` in the core: the first of `names` along the spawn PATH, then (`brew`, macOS) in Homebrew's bin dirs
/// and (`bun`) in Bun's.
pub(crate) async fn find_tool(names: Vec<String>, brew: bool, bun: bool) -> Option<String> {
    let path = super::ipc::spawn_path().await;
    let mut dirs = if brew && cfg!(target_os = "macos") {
        super::spawn::brew_bin_dirs()
    } else {
        Vec::new()
    };
    if bun {
        let env = crate::run::spawn_env_base().await;
        dirs.push(crate::fs::path::host_join(&[
            &crate::run::bun_install_dir(&env),
            "bin",
        ]));
    }
    off_hub(move || find_bin(&names, &path, &dirs)).await
}

/// `resolveBin(name)`: `<name>.exe`, then the bare name, on Windows; Homebrew's dirs after the PATH.
pub(crate) async fn resolve_bin(name: &str) -> Option<String> {
    let names = if cfg!(windows) {
        vec![format!("{name}.exe"), name.to_owned()]
    } else {
        vec![name.to_owned()]
    };
    find_tool(names, true, false).await
}

/// git, unless it is macOS's `/usr/bin/git` stub without the Command Line Tools: running that opens Apple's install
/// dialog (`usableGit`, the check setup's git detection makes).
pub(crate) async fn usable_git() -> Option<String> {
    let git = resolve_bin("git").await?;
    if !cfg!(target_os = "macos") || git != "/usr/bin/git" {
        return Some(git);
    }
    let cwd = std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    let env = std::env::vars().collect();
    match crate::setup::developer_dir(&cwd, env, 5_000, crate::server::Scope::detached()).await {
        Ok(Some(_)) => Some(git),
        _ => None,
    }
}

/// The first of `names` along `path`, then in the `extra` dirs.
fn find_bin(names: &[String], path: &str, extra: &[String]) -> Option<String> {
    let extra: Vec<String> = extra
        .iter()
        .flat_map(|dir| {
            names
                .iter()
                .map(move |name| super::spawn::joined(dir, name))
        })
        .collect();
    super::spawn::find_on_path(names, path, this_platform(), &extra)
}

/// This computer's platform as node names it.
fn this_platform() -> &'static str {
    crate::run::host_platform()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpawnEnvAsk {
    /// The login shell's proxy variables come too (a spawn applying Momo's proxy policy).
    #[serde(default)]
    include_proxy: bool,
}

/// `tools.spawnEnv {includeProxy?}`: the spawn environment ([`super::ipc::base_env_map`]) as what it adds to or changes
/// in the core's own variables, `PATH` always.
async fn spawn_env_method(call: Call) -> Result<Reply, Fault> {
    let ask: SpawnEnvAsk = call.params()?;
    let env = super::ipc::base_env_map(ask.include_proxy).await;
    Reply::json(&changed(&process_env(), env))
}

/// The entries of `env` that `process` lacks or holds otherwise, and `PATH`.
fn changed(
    process: &BTreeMap<String, String>,
    env: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    env.into_iter()
        .filter(|(key, value)| key == "PATH" || process.get(key) != Some(value))
        .collect()
}

/// Where the tools live and how this computer names its platform (`Opts`).
#[derive(Clone)]
pub struct Place {
    /// The managed tools dir; none when no tools instance is open.
    pub tools_dir: Option<String>,
    pub platform: String,
    /// Main's working directory (reg.exe runs there, as main ran it).
    pub cwd: Option<String>,
}

/// The spawn environment. `detect`: setup's detection reads the process's own variables with the spawn PATH only;
/// otherwise the login shell's variables come too, its proxy variables only with `include_proxy`.
pub async fn spawn_env(
    place: Place,
    detect: bool,
    include_proxy: bool,
) -> BTreeMap<String, String> {
    let registry = if cfg!(windows) {
        registry_path(&place, false).await
    } else {
        None
    };
    off_hub(move || compute(&place, registry.as_deref(), detect, include_proxy)).await
}

/// After an install: the login shell is probed again at the next spawn (POSIX), the registry's PATH read now (Windows).
pub async fn refresh(place: &Place) {
    if cfg!(windows) {
        registry_path(place, true).await;
    } else {
        off_hub(momo_shellenv::reset_login_shell_env).await;
    }
}

/// The registry's PATH as last read, read again when `now` or when the last read is older than [`REGISTRY_EVERY`].
async fn registry_path(place: &Place, now: bool) -> Option<String> {
    let (due, kept) = {
        let mut registry = REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
        let read = *registry.0.get_or_insert_with(Instant::now);
        (now || read.elapsed() >= REGISTRY_EVERY, registry.1.clone())
    };
    if !due {
        return kept;
    }
    let base = process_env();
    let cwd = place.cwd.clone().unwrap_or_else(|| {
        std::env::current_dir()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let read = crate::setup::registry_path::resolved(&cwd, &base).await;
    let read = (!read.is_empty()).then_some(read).or(kept);
    *REGISTRY.lock().unwrap_or_else(PoisonError::into_inner) = (Some(Instant::now()), read.clone());
    read
}

/// The core's variables without its own listeners', PATH under one name on Windows.
fn process_env() -> BTreeMap<String, String> {
    let windows = cfg!(windows);
    let mut path = None;
    let mut env = BTreeMap::new();
    for (key, value) in std::env::vars_os() {
        let (Ok(key), Ok(value)) = (key.into_string(), value.into_string()) else {
            continue;
        };
        if CORE_ONLY.contains(&key.as_str()) {
            continue;
        }
        if windows && key.eq_ignore_ascii_case("PATH") {
            // Node keeps the first in sorted order (`PATH`) when both spellings are set.
            if path.is_none() || key == "PATH" {
                path = Some(value);
            }
            continue;
        }
        env.insert(key, value);
    }
    if let Some(path) = path {
        env.insert("PATH".to_owned(), path);
    }
    env
}

/// [`spawn_env`] over the process's variables and the kept probe (blocking: the probe runs on first use).
fn compute(
    place: &Place,
    registry: Option<&str>,
    detect: bool,
    include_proxy: bool,
) -> BTreeMap<String, String> {
    let windows = cfg!(windows);
    let process = process_env();
    let hidden = hidden_program_files(&process);
    let registry = registry.map(|path| without_hidden_git(path, &hidden));
    let mut env = with_managed_tools(process, place, registry.as_deref(), windows, |dir| {
        Path::new(dir).exists()
    });
    let probed = profile_probe(
        momo_shellenv::login_shell_env(),
        momo_base::private_profile::home().is_some(),
    );
    if detect {
        let path = env.get("PATH").map_or("", String::as_str);
        let path = momo_shellenv::spawn_path_with(path, &probed, windows);
        env.insert("PATH".to_owned(), path);
    } else {
        let overlay = momo_shellenv::spawn_env_overlay(&env, &probed, include_proxy, windows);
        env.extend(overlay);
        env.extend(hidden);
    }
    env
}

/// What the login shell exports, without the person's sign-ins in a private profile: the spawn overlay fills in every
/// variable the core lacks, so it would bring back what the shell left out.
fn profile_probe(probed: Arc<LoginShellEnv>, private: bool) -> Arc<LoginShellEnv> {
    if !private {
        return probed;
    }
    let mut kept = LoginShellEnv::clone(&probed);
    kept.env
        .retain(|key, _| !momo_base::ambient_auth::is_ambient_auth_env_key(key));
    Arc::new(kept)
}

/// The real Program Files folders [`HIDE_SYSTEM_GIT`] names, the empty ones left out.
fn hidden_program_files(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    env.get(HIDE_SYSTEM_GIT)
        .and_then(|json| serde_json::from_str::<BTreeMap<String, Option<String>>>(json).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(name, dir)| Some((name, dir.filter(|dir| !dir.is_empty())?)))
        .collect()
}

/// `path` (`;`-separated) without the entries inside a hidden folder's `Git`, compared as Windows does.
fn without_hidden_git(path: &str, hidden: &BTreeMap<String, String>) -> String {
    let roots: Vec<String> = hidden
        .values()
        .map(|dir| format!("{}\\git", dir.trim_end_matches(['\\', '/'])).to_lowercase())
        .collect();
    if roots.is_empty() {
        return path.to_owned();
    }
    path.split(';')
        .filter(|entry| {
            let entry = entry.replace('/', "\\").to_lowercase();
            !roots.iter().any(|root| {
                entry
                    .strip_prefix(root.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
            })
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// `env` with the registry's PATH and the managed tools' existing bin folders appended to its PATH (`refreshPath`,
/// then `managedToolEnv`), and on Windows `GIT_INSTALL_ROOT` at the managed Git when none is set and it is installed.
fn with_managed_tools(
    mut env: BTreeMap<String, String>,
    place: &Place,
    registry: Option<&str>,
    windows: bool,
    exists: impl Fn(&str) -> bool,
) -> BTreeMap<String, String> {
    let managed = place.tools_dir.as_deref().map_or_else(Vec::new, |dir| {
        managed_bin_dirs(dir, &place.platform)
            .into_iter()
            .filter(|dir| exists(dir))
            .collect()
    });
    let mut additions: Vec<&str> = registry.into_iter().collect();
    additions.extend(managed.iter().map(String::as_str));
    let path = env.get("PATH").map_or("", String::as_str);
    let path = momo_shellenv::merge_path_lists(path, &additions, windows);
    env.insert("PATH".to_owned(), path);
    if place.platform == "win32"
        && !env.contains_key("GIT_INSTALL_ROOT")
        && let Some(dir) = &place.tools_dir
    {
        let root = managed_git_root(true, dir);
        if exists(&format!("{root}\\bin\\bash.exe")) {
            env.insert("GIT_INSTALL_ROOT".to_owned(), root);
        }
    }
    env
}

#[cfg(test)]
mod tests {
    #[test]
    fn omp_is_looked_for_along_the_path_then_where_bun_and_homebrew_install_it() {
        assert_eq!(
            super::omp_candidates("/a::/b:/a", "/h", "/h", "darwin"),
            [
                "/a/omp",
                "/b/omp",
                "/h/.bun/bin/omp",
                "/opt/homebrew/bin/omp",
                "/usr/local/bin/omp",
            ]
        );
        assert_eq!(
            super::omp_candidates(r"C:\bin", r"C:\h", r"D:\p", "win32"),
            [
                r"C:\bin\omp.exe",
                r"C:\bin\omp.cmd",
                r"D:\p\.bun\bin\omp.exe",
            ]
        );
    }

    use super::*;

    fn place(platform: &str, tools_dir: Option<&str>) -> Place {
        Place {
            tools_dir: tools_dir.map(str::to_owned),
            platform: platform.to_owned(),
            cwd: None,
        }
    }

    #[test]
    fn managed_tools_append_what_exists_after_the_registry() {
        let env: BTreeMap<String, String> =
            [("PATH".to_owned(), "/usr/bin:/t/gh/bin".to_owned())].into();
        let got = with_managed_tools(env, &place("darwin", Some("/t")), None, false, |dir| {
            dir != "/t/agent-desktop"
        });
        assert_eq!(got["PATH"], "/usr/bin:/t/gh/bin:/t/node/bin");
        let env: BTreeMap<String, String> = [("PATH".to_owned(), "C:\\Windows".to_owned())].into();
        let got = with_managed_tools(
            env,
            &place("win32", Some("C:\\t")),
            Some("C:\\Windows\\;D:\\new"),
            true,
            |_| true,
        );
        assert_eq!(
            got["PATH"],
            "C:\\Windows;D:\\new;C:\\t\\git\\cmd;C:\\t\\agent-desktop"
        );
        assert_eq!(got["GIT_INSTALL_ROOT"], "C:\\t\\git");
        // An inherited GIT_INSTALL_ROOT stays; no tools dir adds nothing.
        let env: BTreeMap<String, String> = [
            ("PATH".to_owned(), "C:\\a".to_owned()),
            ("GIT_INSTALL_ROOT".to_owned(), "C:\\Git".to_owned()),
        ]
        .into();
        let got = with_managed_tools(env, &place("win32", None), None, true, |_| true);
        assert_eq!(got["PATH"], "C:\\a");
        assert_eq!(got["GIT_INSTALL_ROOT"], "C:\\Git");
    }

    #[test]
    fn main_gets_what_the_spawn_environment_adds_or_changes_and_the_path() {
        let pairs = |list: &[(&str, &str)]| -> BTreeMap<String, String> {
            list.iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        };
        let process = pairs(&[("PATH", "/usr/bin"), ("LANG", "en"), ("HOME", "/h")]);
        let env = pairs(&[
            ("PATH", "/usr/bin"),
            ("LANG", "en"),
            ("HOME", "/h"),
            ("API_KEY", "k"),
            ("GIT_INSTALL_ROOT", "C:\\t\\git"),
        ]);
        assert_eq!(
            changed(&process, env),
            pairs(&[
                ("API_KEY", "k"),
                ("GIT_INSTALL_ROOT", "C:\\t\\git"),
                ("PATH", "/usr/bin")
            ])
        );
    }

    #[test]
    fn a_private_profile_spawns_without_the_login_shells_sign_ins() {
        let pairs = |list: &[(&str, &str)]| -> BTreeMap<String, String> {
            list.iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        };
        let probed = Arc::new(LoginShellEnv {
            env: pairs(&[
                ("ANTHROPIC_API_KEY", "key"),
                ("CODEX_HOME", "/Users/a/.codex-work"),
                ("CLAUDE_CONFIG_DIR", "/Users/a/.claude-work"),
                ("GOPATH", "/Users/a/go"),
            ]),
            path: Some("/usr/bin".to_owned()),
            editor: None,
        });
        let process = pairs(&[("PATH", "/usr/bin")]);
        let spawned = |private| {
            momo_shellenv::spawn_env_overlay(
                &process,
                &profile_probe(Arc::clone(&probed), private),
                false,
                false,
            )
            .into_keys()
            .collect::<Vec<_>>()
        };
        assert_eq!(spawned(true), ["GOPATH", "PATH"]);
        assert_eq!(
            spawned(false),
            [
                "ANTHROPIC_API_KEY",
                "CLAUDE_CONFIG_DIR",
                "CODEX_HOME",
                "GOPATH",
                "PATH"
            ]
        );
    }

    #[test]
    fn a_hidden_system_git_leaves_the_registry_path() {
        let process: BTreeMap<String, String> = [(
            HIDE_SYSTEM_GIT.to_owned(),
            r#"{"ProgramFiles":"C:\\Program Files\\","ProgramFiles(x86)":null}"#.to_owned(),
        )]
        .into();
        let hidden = hidden_program_files(&process);
        assert_eq!(
            hidden,
            [("ProgramFiles".to_owned(), "C:\\Program Files\\".to_owned())].into()
        );
        assert_eq!(
            without_hidden_git(
                "C:\\Windows;c:/program files/git/cmd;C:\\Program Files\\Git;C:\\Program Files\\GitHub CLI;D:\\bun",
                &hidden
            ),
            "C:\\Windows;C:\\Program Files\\GitHub CLI;D:\\bun"
        );
        assert_eq!(without_hidden_git("A;B", &BTreeMap::new()), "A;B");
        assert!(hidden_program_files(&BTreeMap::new()).is_empty());
    }

    #[test]
    fn main_s_spawns_keep_the_hidden_program_files_main_has() {
        let process: BTreeMap<String, String> = [
            (
                HIDE_SYSTEM_GIT.to_owned(),
                r#"{"ProgramFiles":"C:\\Program Files","ProgramW6432":"C:\\Program Files"}"#
                    .to_owned(),
            ),
            ("ProgramFiles".to_owned(), "C:\\empty".to_owned()),
        ]
        .into();
        let mut env: BTreeMap<String, String> = [
            ("ProgramFiles".to_owned(), "C:\\Program Files".to_owned()),
            ("ProgramW6432".to_owned(), "C:\\Program Files".to_owned()),
            ("PATH".to_owned(), "C:\\bun".to_owned()),
        ]
        .into();
        keep_hidden(&mut env, &process);
        assert_eq!(
            env,
            [
                ("ProgramFiles".to_owned(), "C:\\empty".to_owned()),
                ("PATH".to_owned(), "C:\\bun".to_owned()),
            ]
            .into()
        );
        let mut untouched = env.clone();
        keep_hidden(&mut untouched, &BTreeMap::new());
        assert_eq!(untouched, env);
    }

    #[cfg(unix)]
    #[test]
    fn find_bin_looks_along_the_path_then_in_the_brew_dirs() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = |name: &str| {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            dir.to_string_lossy().into_owned()
        };
        let (first, second, brew) = (dir("first"), dir("second"), dir("brew"));
        let tool = |dir: &str| {
            let file = Path::new(dir).join("gh");
            std::fs::write(&file, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            file.to_string_lossy().into_owned()
        };
        let names = ["gh".to_owned()];
        let path = format!("{first}:{second}");
        let brew_dirs = [brew.clone()];
        // A miss is a miss: nothing on the PATH, nothing in the brew dir.
        assert_eq!(find_bin(&names, &path, &brew_dirs), None);
        let in_brew = tool(&brew);
        assert_eq!(find_bin(&names, &path, &brew_dirs), Some(in_brew));
        assert_eq!(find_bin(&names, &path, &[]), None);
        // The PATH answers before Homebrew, in its order.
        let on_path = tool(&second);
        assert_eq!(find_bin(&names, &path, &brew_dirs), Some(on_path));
        let earlier = tool(&first);
        assert_eq!(find_bin(&names, &path, &brew_dirs), Some(earlier));
    }

    #[test]
    fn the_cores_own_listeners_never_reach_a_spawn() {
        let env = process_env();
        for key in CORE_ONLY {
            assert!(!env.contains_key(key));
        }
        assert!(env.contains_key("PATH") || std::env::var_os("PATH").is_none());
    }
}
