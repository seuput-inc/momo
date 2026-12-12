//! Cache locations, bounds, tool lifetimes and the fixed commands disk care may run. With `spawnEnv` (main's
//! `systemCacheTools`) the core reads Bun's folders from its own spawn environment ([`crate::run::spawn_env_base`])
//! and finds bun and npm along that PATH ([`crate::run::find_on_path`]); main reads no PATH for disk care. A test
//! still names its stand-in tools and environment.
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use super::{cache, tree};
use crate::fs::order::{is_js_space, js_trim};
use crate::git::read::{blocking, resolve};
use crate::run::Runner;
use crate::server::{Call, Fault, Reply, Scope};

#[derive(Serialize, Deserialize, Clone, Copy)]
pub(super) enum Part {
    #[serde(rename = "bunCache")]
    Install,
    #[serde(rename = "bunTranspilerCache")]
    Transpiler,
    #[serde(rename = "npmCache")]
    Npm,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Cache {
    pub part: Part,
    pub action: &'static str,
    pub max_bytes: u64,
    pub check_processes: bool,
}

const GB: u64 = 1024 * 1024 * 1024;
const CACHES: [Cache; 3] = [
    Cache {
        part: Part::Install,
        action: "bun-cache",
        max_bytes: 2 * GB,
        check_processes: true,
    },
    Cache {
        part: Part::Transpiler,
        action: "bun-transpiler-cache",
        max_bytes: GB,
        check_processes: false,
    },
    Cache {
        part: Part::Npm,
        action: "npm-cache",
        max_bytes: 2 * GB,
        check_processes: true,
    },
];

#[derive(Deserialize, Debug, PartialEq)]
struct Tool {
    bin: String,
    cwd: String,
    env: BTreeMap<String, String>,
}

impl Tool {
    /// Like execFile, fail on either stream over 16 MiB. Never put tool output in a fault or log.
    async fn run(&self, args: &[&str], scope: &Scope) -> Result<Option<Vec<u8>>, Fault> {
        tree::live(scope)?;
        let mut command = Command::new(&self.bin);
        command
            .args(args)
            .current_dir(&self.cwd)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        Runner::apply_environment(&self.env, &mut command);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let Ok(mut child) = command.spawn() else {
            return Ok(None);
        };
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(Fault::new(
                "internal",
                "The cache tool's pipes were not open",
            ));
        };
        const CAP: u64 = 16 * 1024 * 1024;
        let capped = |size: u64| {
            if size > CAP {
                Err(io::Error::other("cache tool output exceeded its limit"))
            } else {
                Ok(())
            }
        };
        let mut output = Vec::new();
        let read = async {
            tokio::try_join!(
                async { capped(stdout.take(CAP + 1).read_to_end(&mut output).await? as u64) },
                async {
                    capped(
                        tokio::io::copy(&mut stderr.take(CAP + 1), &mut tokio::io::sink()).await?,
                    )
                },
                child.wait(),
            )
        };
        let exit = tokio::select! {
            _ = scope.on_cancel() => None,
            result = tokio::time::timeout(Duration::from_secs(120), read) => result.ok().and_then(Result::ok),
        };
        match exit {
            Some(((), (), status)) => Ok(status.success().then_some(output)),
            None => {
                let _ = child.kill().await;
                tree::live(scope)?;
                Ok(None)
            }
        }
    }
}

#[derive(Deserialize, Debug, PartialEq)]
struct BunPaths {
    install: PathBuf,
    cache: Option<String>,
    transpiler: Option<String>,
    xdg: Option<PathBuf>,
    home: PathBuf,
    mac: bool,
}

fn join(base: &Path, suffix: &str) -> String {
    let mut path = if base == Path::new(".") {
        PathBuf::new()
    } else {
        base.to_owned()
    };
    path.extend(suffix.split('/'));
    path.to_string_lossy().into_owned()
}

fn within(cwd: &str, install: &str, transpiler: &str) -> bool {
    let root = resolve(cwd, install);
    let child = resolve(cwd, transpiler);
    #[cfg(windows)]
    let (root, child) = (root.to_lowercase(), child.to_lowercase());
    Path::new(&child)
        .strip_prefix(root)
        .is_ok_and(|rest| !rest.as_os_str().to_string_lossy().starts_with(".."))
}

impl BunPaths {
    fn dirs(self, cwd: &str) -> (String, Option<String>) {
        let install = self
            .cache
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| join(&self.install, "install/cache"));
        // RuntimeTranspilerCache.zig: BUN_INSTALL does not move the default transpiler cache.
        let transpiler = match self.transpiler {
            Some(s) if s.is_empty() || s == "0" => None,
            Some(s) => Some(s),
            None => Some(match self.xdg.filter(|s| !s.as_os_str().is_empty()) {
                Some(xdg) => join(&xdg, "bun/@t@"),
                None if self.mac => join(&self.home, "Library/Caches/bun/@t@"),
                None => join(&self.home, ".bun/install/cache/@t@"),
            }),
        };
        let separate = transpiler.filter(|path| !within(cwd, &install, path));
        (install, separate)
    }
}

fn npm_dir(output: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(output);
    let root = js_trim(js_trim(&text).rsplit('\n').next()?);
    // Node considers a rooted Windows path absolute even without a drive letter.
    Path::new(root)
        .has_root()
        .then(|| resolve(root, "_cacache"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Locate {
    cwd: String,
    bun: Option<BunPaths>,
    npm: Option<Tool>,
    /// Bun's folders and npm from the core's spawn environment, not from `bun` and `npm`.
    #[serde(default)]
    spawn_env: bool,
}

/// The home folder `env` names (`HOME`, `USERPROFILE` on Windows), else this process's.
fn home_in(env: &BTreeMap<String, String>, windows: bool) -> String {
    env.get(if windows { "USERPROFILE" } else { "HOME" })
        .filter(|home| !home.is_empty())
        .cloned()
        .or_else(|| std::env::home_dir().map(|dir| dir.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

/// Bun's folders as `env` places them (main's `locateCaches`): a named transpiler cache against main's `cwd`.
fn bun_paths(env: &BTreeMap<String, String>, cwd: &str, platform: &str) -> BunPaths {
    let named = env.get("BUN_RUNTIME_TRANSPILER_CACHE_PATH");
    BunPaths {
        install: PathBuf::from(crate::run::bun_install_dir(env)),
        cache: env.get("BUN_INSTALL_CACHE_DIR").cloned(),
        transpiler: named.map(|named| {
            if named.is_empty() || named == "0" {
                named.clone()
            } else {
                resolve(cwd, named)
            }
        }),
        xdg: env.get("XDG_CACHE_HOME").map(PathBuf::from),
        home: PathBuf::from(home_in(env, platform == "win32")),
        mac: platform == "darwin",
    }
}

/// `name` along the spawn environment's PATH (Bun also in its own bin folder), run from the home folder with it.
fn spawn_tool(name: &str, env: &BTreeMap<String, String>, platform: &str) -> Option<Tool> {
    use crate::launch::{executable_name, launcher_names};
    let extra = if name == "bun" {
        vec![crate::fs::path::host_join(&[
            &crate::run::bun_install_dir(env),
            "bin",
            &executable_name("bun", platform),
        ])]
    } else {
        Vec::new()
    };
    let path = crate::run::env_any_case(env, "PATH").unwrap_or("");
    let bin = crate::run::find_on_path(&launcher_names(name, platform), path, platform, &extra)?;
    Some(Tool {
        bin,
        cwd: home_in(env, platform == "win32"),
        env: env.clone(),
    })
}

#[derive(Serialize)]
pub(super) struct Located {
    pub cache: &'static Cache,
    pub dir: String,
}

pub async fn locate(call: Call) -> Result<Reply, Fault> {
    Reply::json(&locations(call.params()?, &call.scope).await?)
}

pub(super) async fn system_caches(cwd: String, scope: &Scope) -> Result<Vec<Located>, Fault> {
    locations(
        Locate {
            cwd,
            bun: None,
            npm: None,
            spawn_env: true,
        },
        scope,
    )
    .await
}

async fn locations(params: Locate, scope: &Scope) -> Result<Vec<Located>, Fault> {
    let Locate {
        cwd,
        mut bun,
        mut npm,
        spawn_env,
    } = params;
    if spawn_env {
        let env = crate::run::spawn_env_base().await;
        let platform = crate::run::host_platform();
        bun = Some(bun_paths(&env, &cwd, platform));
        npm = spawn_tool("npm", &env, platform);
    }
    let bun = bun.map(|bun| bun.dirs(&cwd));
    let npm = match npm {
        Some(npm) => npm
            .run(&["config", "get", "cache"], scope)
            .await?
            .and_then(|out| npm_dir(&out)),
        None => None,
    };
    Ok(CACHES
        .iter()
        .filter_map(|cache| {
            let dir = match cache.part {
                Part::Install => &bun.as_ref()?.0,
                Part::Transpiler => bun.as_ref()?.1.as_ref()?,
                Part::Npm => npm.as_ref()?,
            };
            Some(Located {
                cache,
                dir: dir.to_owned(),
            })
        })
        .collect())
}

fn line_start(prefix: &str) -> bool {
    prefix.is_empty() || prefix.ends_with(['\n', '\r', '\u{2028}', '\u{2029}'])
}

fn word_end(rest: &str) -> bool {
    rest.as_bytes()
        .first()
        .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_')
}

fn space_or_end(rest: &str) -> bool {
    rest.chars().next().is_none_or(is_js_space)
}

fn bun_running(text: &str) -> bool {
    text.match_indices("bun").any(|(at, _)| {
        let prefix = &text[..at];
        if !line_start(prefix) && !prefix.ends_with('/') {
            return false;
        }
        let rest = &text[at + 3..];
        if rest.strip_prefix('x').is_some_and(word_end) {
            return true;
        }
        let rest = rest.strip_prefix(".exe").unwrap_or(rest);
        let args = rest.trim_start_matches(is_js_space);
        args.len() != rest.len()
            && [
                "install", "i", "add", "update", "remove", "rm", "pm", "x", "create", "link",
            ]
            .into_iter()
            .any(|word| args.strip_prefix(word).is_some_and(word_end))
    })
}

fn npm_running(text: &str) -> bool {
    text.match_indices("np").any(|(at, _)| {
        let prefix = &text[..at];
        let tail = &text[at + 2..];
        if line_start(prefix) && tail.strip_prefix(['m', 'x']).is_some_and(space_or_end) {
            return true;
        }
        let cli = || {
            tail.strip_prefix('m')?
                .strip_prefix(['/', '\\'])?
                .strip_prefix("bin")?
                .strip_prefix(['/', '\\'])?
                .strip_prefix("np")?
                .strip_prefix(['m', 'x'])?
                .strip_prefix("-cli.js")
        };
        prefix.ends_with(['/', '\\']) && cli().is_some_and(space_or_end)
    })
}

#[derive(Deserialize)]
struct Processes {
    ps: Option<Tool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Holds {
    #[serde(skip_serializing_if = "Option::is_none")]
    bun_cache: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    npm_cache: Option<&'static str>,
}

pub async fn holds(call: Call) -> Result<Reply, Fault> {
    let Processes { ps } = call.params()?;
    Reply::json(&process_holds(ps, &call.scope).await?)
}

impl Holds {
    pub(super) fn reason(&self, part: Part) -> Option<&'static str> {
        match part {
            Part::Install => self.bun_cache,
            Part::Transpiler => None,
            Part::Npm => self.npm_cache,
        }
    }
}

pub(super) async fn system_holds(scope: &Scope) -> Result<Holds, Fault> {
    let ps = (!cfg!(windows)).then(|| Tool {
        bin: "ps".into(),
        cwd: std::env::home_dir()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        env: std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect(),
    });
    process_holds(ps, scope).await
}

async fn process_holds(ps: Option<Tool>, scope: &Scope) -> Result<Holds, Fault> {
    let output = match ps {
        Some(ps) => ps.run(&["-axo", "command="], scope).await?,
        None => None,
    };
    let holds = match output {
        Some(output) => {
            let text = String::from_utf8_lossy(&output);
            Holds {
                bun_cache: bun_running(&text).then_some("an install runs"),
                npm_cache: npm_running(&text).then_some("npm runs"),
            }
        }
        None => Holds {
            bun_cache: Some("process check unavailable"),
            npm_cache: Some("process check unavailable"),
        },
    };
    Ok(holds)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Clear {
    part: Part,
    dir: String,
    bun: Option<Tool>,
    /// bun found along the core's spawn PATH, not `bun`.
    #[serde(default)]
    spawn_env: bool,
}

pub async fn clear(call: Call) -> Result<Reply, Fault> {
    Reply::json(&clear_cache(call.params()?, call.scope).await?)
}

pub(super) async fn clear_system(
    located: &Located,
    scope: Scope,
) -> Result<Option<&'static str>, Fault> {
    clear_cache(
        Clear {
            part: located.cache.part,
            dir: located.dir.clone(),
            bun: None,
            spawn_env: true,
        },
        scope,
    )
    .await
}

async fn clear_cache(params: Clear, scope: Scope) -> Result<Option<&'static str>, Fault> {
    let Clear {
        part,
        dir,
        mut bun,
        spawn_env,
    } = params;
    if spawn_env && matches!(part, Part::Install) {
        let env = crate::run::spawn_env_base().await;
        bun = spawn_tool("bun", &env, crate::run::host_platform());
    }
    let kind = match part {
        Part::Install => {
            let Some(bun) = bun else {
                return Ok(Some("bun was not found"));
            };
            // Bun has no age option, and removes its temporary bunx trees as well as the install cache.
            if bun.run(&["pm", "cache", "rm"], &scope).await?.is_none() {
                return Err(Fault::new("cache_failed", "bun pm cache rm failed"));
            }
            return Ok(None);
        }
        Part::Npm => cache::Kind::Npm,
        Part::Transpiler => cache::Kind::BunTranspiler,
    };
    let cleared = blocking(move || cache::clear(kind, &dir, &scope)).await??;
    Ok((cleared.removed == 0 && cleared.left > 0).then_some("its files are held open"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_captured_from_the_typescript_process_table() {
        for (line, bun, npm) in [
            ("", false, false),
            ("bun install", true, false),
            ("/bin/bun.exe pm cache rm", true, false),
            ("bun run dev", false, false),
            ("bun input", false, false),
            ("bun i-more", true, false),
            ("bun add-on", true, false),
            ("bunx", true, false),
            ("/bin/bunx.exe hi", true, false),
            ("/bin/bunxyz", false, false),
            ("/bin/bun create", true, false),
            (" npm install", false, false),
            ("npx", false, true),
            ("node /lib/npm/bin/npm-cli.js i", false, true),
            (r"node C:\app\npm\bin\npx-cli.js", false, true),
            ("node /srv/npm-mirror/server.js", false, false),
            ("bun\nadd", true, false),
            ("sh\n/bin/bunx\nnpm", true, true),
            ("bun removeFOO", false, false),
            ("bunx_some", false, false),
            ("npx\u{feff}pkg", false, true),
            ("bun rmé", true, false),
        ] {
            assert_eq!(
                (bun_running(line), npm_running(line)),
                (bun, npm),
                "{line:?}"
            );
        }
    }

    #[test]
    fn npm_uses_only_an_absolute_path_on_the_last_nonblank_line() {
        let root = std::env::temp_dir().join("npm fixture");
        let path = root.display();
        let expected = root.join("_cacache");
        for text in [format!("warn\r\n {path} \r\n\n"), format!("{path}/x/../")] {
            assert_eq!(npm_dir(text.as_bytes()).as_deref(), expected.to_str());
        }
        for text in ["", "relative", &format!("{path}\nwarn")] {
            assert_eq!(npm_dir(text.as_bytes()), None);
        }
    }

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn bun_s_folders_come_from_the_spawn_environment_as_main_read_them() {
        let root = std::env::temp_dir().join("momo-cache-env");
        let home = root.join("home").to_string_lossy().into_owned();
        let cwd = root.join("cwd").to_string_lossy().into_owned();
        let paths = bun_paths(
            &env(&[
                ("HOME", &home),
                ("USERPROFILE", &home),
                ("BUN_RUNTIME_TRANSPILER_CACHE_PATH", "piles"),
            ]),
            &cwd,
            "darwin",
        );
        assert_eq!(
            paths.install,
            PathBuf::from(crate::fs::path::host_join(&[&home, ".bun"]))
        );
        assert_eq!(paths.home, PathBuf::from(&home));
        assert!(paths.mac);
        // A named transpiler cache is main's working folder's; "0" and "" stay as they are (turned off).
        assert_eq!(paths.transpiler, Some(resolve(&cwd, "piles")));
        for off in ["0", ""] {
            let paths = bun_paths(
                &env(&[("BUN_RUNTIME_TRANSPILER_CACHE_PATH", off)]),
                &cwd,
                "linux",
            );
            assert_eq!(paths.dirs(&cwd).1, None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn bun_and_npm_are_found_on_the_spawn_path_and_bun_in_its_own_folder() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("momo-cache-tools-{}", std::process::id()));
        let tools = root.join("tools");
        let bun_install = root.join("bun");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::create_dir_all(bun_install.join("bin")).unwrap();
        for file in [tools.join("npm"), bun_install.join("bin").join("bun")] {
            std::fs::write(&file, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let tools_dir = tools.to_string_lossy().into_owned();
        let install = bun_install.to_string_lossy().into_owned();
        let spawn = env(&[
            ("PATH", &tools_dir),
            ("BUN_INSTALL", &install),
            ("HOME", "/h"),
        ]);
        let npm = spawn_tool("npm", &spawn, "linux").unwrap();
        assert_eq!(npm.bin, tools.join("npm").to_string_lossy());
        assert_eq!((npm.cwd.as_str(), &npm.env), ("/h", &spawn));
        let bun = spawn_tool("bun", &spawn, "linux").unwrap();
        assert_eq!(
            bun.bin,
            bun_install.join("bin").join("bun").to_string_lossy()
        );
        assert_eq!(
            spawn_tool(
                "bun",
                &env(&[("PATH", ""), ("BUN_INSTALL", &tools_dir)]),
                "linux"
            ),
            None
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_transpiler_cache_inside_the_install_cache_has_no_separate_row() {
        let home = std::env::temp_dir().join("fixture-home");
        let home = home.to_str().unwrap();
        let base = Path::new(home);
        let install = join(base, "alt");
        for (relative, separate) in [
            ("alt", false),
            ("alt/piles", false),
            ("alt-neighbor", true),
            ("alt/..not-parent", true),
        ] {
            let named = join(base, relative);
            let (dir, transpiler) = BunPaths {
                install: base.join(".bun"),
                cache: Some(install.clone()),
                transpiler: Some(named.clone()),
                xdg: None,
                home: base.to_owned(),
                mac: true,
            }
            .dirs(home);
            assert_eq!(dir, install);
            assert_eq!(transpiler, separate.then_some(named));
        }
    }
}
