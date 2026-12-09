//! The login shell's environment for programs the shell starts (main's `src/main/shell-env.ts`).
//!
//! A Finder-launched app inherits launchd's bare environment (`PATH=/usr/bin:/bin:/usr/sbin:/sbin`, none of the rc
//! files' exports): `$VISUAL`/`$EDITOR` and the person's tool folders are missing. `$SHELL -ilc` dumps the login shell's
//! environment once between markers (rc files may print anything), the answer is kept for the process, and any failure
//! (no shell, a non-zero exit, 4 s without an answer, no markers) reads as an empty probe: resolution never blocks a
//! spawn. Windows has no probe: the inherited environment is complete there.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::Duration;

const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const BEGIN: &str = "__OMP_ENV_BEGIN__";
const END: &str = "__OMP_ENV_END__";

/// launchd's default PATH (`_PATH_STDPATH`): the system's fallbacks, never a choice the person exported, so they never
/// sit ahead of the login shell's entries (#189).
const SYSTEM_DEFAULT_DIRS: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

/// Homebrew's bin folders (Apple Silicon, Intel).
const BREW_BIN_DIRS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

/// What the login shell exported; every field empty when the probe failed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LoginShellEnv {
    /// The whole parsed environment.
    pub env: BTreeMap<String, String>,
    /// `PATH` exactly as the login shell computes it.
    pub path: Option<String>,
    /// `$VISUAL || $EDITOR`, trimmed.
    pub editor: Option<String>,
}

/// The login shell's environment, probed on first use and kept for the process (empty on Windows).
pub fn login_shell_env() -> &'static LoginShellEnv {
    static CACHED: OnceLock<LoginShellEnv> = OnceLock::new();
    CACHED.get_or_init(|| {
        if cfg!(windows) {
            return LoginShellEnv::default();
        }
        let shell = std::env::var_os("SHELL")
            .filter(|shell| !shell.is_empty())
            .map_or_else(|| PathBuf::from("/bin/zsh"), PathBuf::from);
        probe(&shell, PROBE_TIMEOUT)
    })
}

/// `shell -ilc` printing its environment between the markers; empty on any failure. `command` bypasses rc aliases.
pub fn probe(shell: &Path, timeout: Duration) -> LoginShellEnv {
    let script =
        format!("command printf '%s\\n' '{BEGIN}'; command env; command printf '%s\\n' '{END}'");
    let Ok(mut child) = Command::new(shell)
        .args(["-ilc", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return LoginShellEnv::default();
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return LoginShellEnv::default();
    };
    let (done, read) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = done.send(stdout.read_to_end(&mut out).map(|_| out));
    });
    let Ok(Ok(out)) = read.recv_timeout(timeout) else {
        let _ = child.kill();
        let _ = child.wait();
        return LoginShellEnv::default();
    };
    if !child.wait().is_ok_and(|status| status.success()) {
        return LoginShellEnv::default();
    }
    parse_dump(&String::from_utf8_lossy(&out)).unwrap_or_default()
}

/// The environment printed between the markers, `None` without them.
pub fn parse_dump(stdout: &str) -> Option<LoginShellEnv> {
    let begin = stdout.find(BEGIN)?;
    let end = stdout.rfind(END).filter(|&end| end >= begin)?;
    let env: BTreeMap<String, String> = stdout[begin + BEGIN.len()..end]
        .split('\n')
        .filter_map(|line| {
            let eq = line.find('=').filter(|&eq| eq > 0)?;
            Some((line[..eq].to_owned(), line[eq + 1..].to_owned()))
        })
        .collect();
    let trimmed = |key: &str| {
        env.get(key)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let path = trimmed("PATH");
    let editor = trimmed("VISUAL").or_else(|| trimmed("EDITOR"));
    Some(LoginShellEnv { env, path, editor })
}

/// The spawn PATH from the inherited entries and the login shell's (or the fallback's), the first entry winning on a
/// duplicate. POSIX: the inherited entries the app or its launcher put there (Momo's own folders, the managed tools, a
/// terminal launch's exports) first in their order, then the shell's in its order, then the inherited system defaults
/// the shell lacks. Windows keeps the inherited PATH first: it is complete there.
pub fn merge_spawn_path<'a>(
    inherited: &[&'a str],
    shell: &[&'a str],
    windows: bool,
) -> Vec<&'a str> {
    let system_default = |entry: &str| {
        let trimmed = entry.trim_end_matches('/');
        let trimmed = if trimmed.is_empty() && !entry.is_empty() {
            "/"
        } else {
            trimmed
        };
        SYSTEM_DEFAULT_DIRS.contains(&trimmed)
    };
    let front = inherited
        .iter()
        .filter(|entry| windows || !system_default(entry));
    let mut merged: Vec<&str> = Vec::new();
    for &entry in front.chain(shell).chain(inherited) {
        if !entry.is_empty() && !merged.contains(&entry) {
            merged.push(entry);
        }
    }
    merged
}

/// The spawn PATH: `inherited` merged with the probed login shell's PATH, or with the well-known user tool folders that
/// exist when the probe failed (Windows always).
pub fn spawn_path(inherited: &str) -> String {
    let windows = cfg!(windows);
    let separator = if windows { ';' } else { ':' };
    let inherited: Vec<&str> = inherited.split(separator).collect();
    let fallback;
    let shell: Vec<&str> = match &login_shell_env().path {
        Some(path) => path.split(separator).collect(),
        None => {
            fallback =
                fallback_bin_dirs(windows, &std::env::home_dir().unwrap_or_default(), |key| {
                    std::env::var_os(key)
                        .filter(|value| !value.is_empty())
                        .map(PathBuf::from)
                });
            fallback.iter().filter_map(|dir| dir.to_str()).collect()
        }
    };
    merge_spawn_path(&inherited, &shell, windows).join(&separator.to_string())
}

/// The well-known user bin folders that exist, used when the shell probe failed.
pub fn fallback_bin_dirs(
    windows: bool,
    home: &Path,
    env: impl Fn(&str) -> Option<PathBuf>,
) -> Vec<PathBuf> {
    let candidates = if windows {
        let local = env("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
        let roaming = env("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
        vec![
            home.join(".bun").join("bin"),
            home.join(".cargo").join("bin"),
            home.join(".local").join("bin"),
            local.join("Programs").join("bun"),
            roaming.join("npm"),
            local.join("Microsoft").join("WindowsApps"),
        ]
    } else {
        let mut candidates = vec![
            home.join(".local").join("bin"),
            home.join(".bun").join("bin"),
            home.join("bin"),
            home.join(".cargo").join("bin"),
            home.join(".volta").join("bin"),
        ];
        candidates.extend(BREW_BIN_DIRS.iter().map(PathBuf::from));
        // nvm keeps no stable "current" link: the newest installed node.
        let nvm = home.join(".nvm").join("versions").join("node");
        if let Some(newest) = newest_node(&nvm) {
            candidates.push(nvm.join(newest).join("bin"));
        }
        candidates
    };
    candidates.into_iter().filter(|dir| dir.exists()).collect()
}

/// The highest `v<major>.<minor>.<patch>` folder name in `dir`.
fn newest_node(dir: &Path) -> Option<String> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter_map(|name| {
            let version: Vec<u64> = name
                .strip_prefix('v')?
                .split('.')
                .map(|part| part.parse().ok())
                .collect::<Option<_>>()?;
            Some((version, name))
        })
        .max()
        .map(|(_, name)| name)
}

/// The editor command: the process's `$VISUAL`/`$EDITOR`, then `notepad` on Windows, then the login shell's.
pub fn editor_command() -> Option<String> {
    resolve_editor(
        |key| std::env::var(key).ok(),
        cfg!(windows),
        || login_shell_env().editor.clone(),
    )
}

/// `editor_command` over a given environment and probe (the probe only asked when the environment names none).
pub fn resolve_editor(
    env: impl Fn(&str) -> Option<String>,
    windows: bool,
    probed: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let configured = |key: &str| {
        env(key)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    if let Some(editor) = configured("VISUAL").or_else(|| configured("EDITOR")) {
        return Some(editor);
    }
    if windows {
        return Some("notepad".to_owned());
    }
    probed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_dump_between_the_markers_and_ignores_rc_chatter() {
        let dump = format!(
            "motd=noise\n{BEGIN}\nPATH=/opt/homebrew/bin:/usr/bin\nVISUAL= \nEDITOR= nvim -f \nEQ=a=b\n=skipped\nnoequals\n{END}\nbye\n"
        );
        let env = parse_dump(&dump).unwrap();
        assert_eq!(env.path.as_deref(), Some("/opt/homebrew/bin:/usr/bin"));
        // A blank $VISUAL falls through to $EDITOR, trimmed.
        assert_eq!(env.editor.as_deref(), Some("nvim -f"));
        assert_eq!(env.env.get("EQ").map(String::as_str), Some("a=b"));
        assert!(!env.env.contains_key("motd"));
        assert_eq!(env.env.len(), 4);
        assert_eq!(parse_dump("no markers"), None);
        assert_eq!(parse_dump(&format!("{END}\n{BEGIN}")), None);
        let empty = parse_dump(&format!("{BEGIN}\nPATH=  \n{END}")).unwrap();
        assert_eq!((empty.path, empty.editor), (None, None));
    }

    #[test]
    fn merge_keeps_momo_first_then_the_shell_then_launchd_defaults() {
        // #189: launchd's defaults never shadow the login shell's Homebrew python.
        let inherited = [
            "/app/shim",
            "/usr/bin",
            "/bin/",
            "/usr/sbin",
            "/sbin",
            "/tools/node/bin",
        ];
        let shell = ["/opt/homebrew/bin", "/usr/bin", "/app/shim", "/bin"];
        assert_eq!(
            merge_spawn_path(&inherited, &shell, false),
            vec![
                "/app/shim",
                "/tools/node/bin",
                "/opt/homebrew/bin",
                "/usr/bin",
                "/bin",
                "/bin/",
                "/usr/sbin",
                "/sbin"
            ]
        );
        // Windows keeps the inherited order first; empty entries never count.
        assert_eq!(
            merge_spawn_path(&["C:\\Windows", "", "C:\\x"], &["C:\\bun", "C:\\x"], true),
            vec!["C:\\Windows", "C:\\x", "C:\\bun"]
        );
        // "/" alone is not a system default and never collapses to nothing.
        assert_eq!(
            merge_spawn_path(&["/", "//"], &["/a"], false),
            vec!["/", "//", "/a"]
        );
    }

    #[test]
    fn editor_resolution_order() {
        let none = |_: &str| None;
        let asked = std::cell::Cell::new(false);
        let probe = || {
            asked.set(true);
            Some("code --wait".to_owned())
        };
        let env = |key: &str| (key == "EDITOR").then(|| " vim ".to_owned());
        assert_eq!(resolve_editor(env, false, probe).as_deref(), Some("vim"));
        assert!(!asked.get());
        let visual = |key: &str| Some(if key == "VISUAL" { "  " } else { "nano" }.to_owned());
        assert_eq!(
            resolve_editor(visual, false, || None).as_deref(),
            Some("nano")
        );
        assert_eq!(
            resolve_editor(none, true, || None).as_deref(),
            Some("notepad")
        );
        assert_eq!(
            resolve_editor(none, false, || Some("code --wait".to_owned())).as_deref(),
            Some("code --wait")
        );
        assert_eq!(resolve_editor(none, false, || None), None);
    }

    #[test]
    fn fallback_lists_existing_user_folders_and_the_newest_nvm_node() {
        let home = std::env::temp_dir().join(format!("shell-env-fallback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for dir in [
            ".local/bin",
            ".cargo/bin",
            ".nvm/versions/node/v9.1.0/bin",
            ".nvm/versions/node/v18.2.0/bin",
            ".nvm/versions/node/vx/bin",
        ] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        let dirs = fallback_bin_dirs(false, &home, |_| None);
        let mine: Vec<_> = dirs.iter().filter(|dir| dir.starts_with(&home)).collect();
        assert_eq!(
            mine,
            vec![
                &home.join(".local/bin"),
                &home.join(".cargo/bin"),
                &home.join(".nvm/versions/node/v18.2.0/bin")
            ]
        );
        let local = home.join("Local");
        std::fs::create_dir_all(local.join("Programs").join("bun")).unwrap();
        let windows = fallback_bin_dirs(true, &home, |key| {
            (key == "LOCALAPPDATA").then(|| local.clone())
        });
        assert_eq!(
            windows,
            vec![
                home.join(".cargo").join("bin"),
                home.join(".local").join("bin"),
                local.join("Programs").join("bun")
            ]
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn probe_runs_the_shell_once_and_fails_empty() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("shell-env-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = |name: &str, body: &str| {
            let file = dir.join(name);
            std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            file
        };
        // A fake login shell: rc chatter, then whatever `-ilc` asks, with the rc file's exports.
        let good = script(
            "good",
            "[ \"$1\" = -ilc ] || exit 9\necho 'welcome'\nexport VISUAL='code --wait' PATH=/opt/homebrew/bin:/usr/bin\neval \"$2\"",
        );
        let env = probe(&good, Duration::from_secs(10));
        assert_eq!(env.editor.as_deref(), Some("code --wait"));
        assert_eq!(env.path.as_deref(), Some("/opt/homebrew/bin:/usr/bin"));
        let failing = script("failing", "eval \"$2\"\nexit 3");
        assert_eq!(
            probe(&failing, Duration::from_secs(10)),
            LoginShellEnv::default()
        );
        let slow = script("slow", "exec sleep 30");
        let started = std::time::Instant::now();
        assert_eq!(
            probe(&slow, Duration::from_millis(200)),
            LoginShellEnv::default()
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            probe(&dir.join("missing"), PROBE_TIMEOUT),
            LoginShellEnv::default()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
