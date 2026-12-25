//! What the shell decides before any window exists, as pure functions: the user-data folder, the single-instance name, where
//! the app pages are, which of the shell's own arguments are Chromium switches, and how it was started.

use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

/// Test seam: a dry run keeps a relaunched app off the person's real profile with this.
pub const USER_DATA_ENV: &str = "MOMO_TEST_USER_DATA_DIR";

/// The profile folder for a launch that cannot pass `--user-data-dir`.
pub const DATA_DIR_ENV: &str = "MOMO_DATA_DIR";

/// The profile folder the environment names: the test seam's, else `MOMO_DATA_DIR`'s. `get` reads one variable.
pub fn user_data_env(
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<std::ffi::OsString> {
    [USER_DATA_ENV, DATA_DIR_ENV]
        .into_iter()
        .find_map(|name| get(name).filter(|dir| !dir.is_empty()))
}

/// The running instance checks directories in its own cwd. Keep the spelling:
/// main refuses relative paths rather than opening them against either launch's cwd.
/// A launch with `--updated` is the Windows setup's start of the app after an update while the app it started first
/// (and waited for, `resources/installer.nsh`) already runs: it asks for nothing (`none`), so an update's relaunch that
/// came back hidden, minimized or behind stays so, as the user's rule wants.
pub fn second_instance(argv: &[String]) -> serde_json::Value {
    let args = argv.get(1..).unwrap_or_default();
    if args.iter().any(|arg| arg == "--updated") {
        return serde_json::json!({ "kind": "none", "reason": "updated" });
    }
    if let Some(url) = args.iter().find(|arg| arg.starts_with("momo://")) {
        return serde_json::json!({ "kind": "url", "url": url });
    }
    if let Some(path) = args
        .iter()
        .find(|arg| !arg.starts_with('-') && Path::new(arg).is_dir())
    {
        return serde_json::json!({ "kind": "path", "path": path });
    }
    serde_json::json!({ "kind": "focus" })
}

/// `--user-data-dir=<dir>` or `--user-data-dir <dir>` among `args` (the shell's argv after the exe); the last one wins,
/// as Chromium's own switch parsing does.
pub fn user_data_switch(args: &[String]) -> Option<String> {
    let mut found = None;
    let mut i = 0;
    while i < args.len() {
        if let Some(value) = args[i].strip_prefix("--user-data-dir=") {
            found = Some(value.to_string());
        } else if args[i] == "--user-data-dir" && i + 1 < args.len() {
            found = Some(args[i + 1].clone());
            i += 1;
        }
        i += 1;
    }
    found.filter(|v| !v.is_empty())
}

pub fn user_data_override(args: &[String], env_value: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    user_data_switch(args)
        .map(PathBuf::from)
        .or_else(|| env_value.filter(|dir| !dir.is_empty()).map(PathBuf::from))
}

/// The switch, else the test seam's env value, else `default` (Electron's own rule for `app.getPath("userData")`).
pub fn resolve_user_data(args: &[String], env_value: Option<&str>, default: PathBuf) -> PathBuf {
    user_data_override(args, env_value.map(std::ffi::OsStr::new)).unwrap_or(default)
}

/// The folder Electron used for `userData` without a switch: `<roaming app data>\momo` (Windows), `~/Library/Application Support/momo` (macOS).
pub fn default_user_data(roaming_app_data: &Path) -> PathBuf {
    roaming_app_data.join("momo")
}

/// Windows: `\\.\pipe\momo-shell-<first 16 hex digits of SHA-256(lower-cased user-data path)>`. The path is the
/// string as given, lower-cased, so two spellings of one folder differing only in case name one instance.
pub fn pipe_name(user_data: &Path) -> String {
    format!("\\\\.\\pipe\\momo-shell-{}", instance_hash(user_data))
}

/// The first 16 hex digits of SHA-256 over the lower-cased user-data path.
pub fn instance_hash(user_data: &Path) -> String {
    let digest = Sha256::digest(user_data.to_string_lossy().to_lowercase().as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The longest unix socket path used (`sun_path` is 104 bytes on macOS, 108 on Linux, with the terminating NUL).
const SOCKET_PATH_MAX: usize = 100;

/// A unix socket named `momo-<instance hash>-shell.sock` in `tmp` (the per-user temp folder), `/tmp` when that
/// would pass `sun_path`'s limit. Never under the profile, whose path can be long (the e2e profiles are); the hash is of the
/// user-data path, so a second launch of the same profile computes the same name, and two profiles never share one.
fn unix_socket_path(user_data: &Path, tmp: &Path) -> PathBuf {
    let file = format!("momo-{}-shell.sock", instance_hash(user_data));
    let beside = tmp.join(&file);
    if beside.as_os_str().len() <= SOCKET_PATH_MAX {
        return beside;
    }
    Path::new("/tmp").join(file)
}

/// macOS: the unix socket a second launch hands its arguments to.
pub fn socket_path(user_data: &Path) -> PathBuf {
    unix_socket_path(user_data, &std::env::temp_dir())
}

/// macOS: the app bundle of the executable `exe` inside it (`<bundle>/Contents/MacOS/<name>`). None for an
/// executable that is not inside a bundle (an unpackaged build).
pub fn mac_bundle_path(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    if macos.file_name()? != "MacOS" || contents.file_name()? != "Contents" {
        return None;
    }
    Some(contents.parent()?.to_path_buf())
}

/// The preload script identifies a build and is injected into every app page.
pub fn preload_script(build: &Path) -> PathBuf {
    build.join("preload").join("tauri.js")
}

/// The folder holding `out/preload/tauri.js`, found by walking up from `start`.
pub fn find_app_dir(start: &Path, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        if exists(&preload_script(&d.join("out"))) {
            return Some(d.to_path_buf());
        }
        dir = d.parent();
    }
    None
}

/// The launch's environment seams that move the app (`MOMO_APP_DIR`, `MOMO_APP_ENTRY`); empty values count as unset.
#[derive(Default)]
pub struct LayoutEnv {
    pub app_dir: Option<PathBuf>,
    /// A pinned E2E snapshot uses its own renderer/index.html and preload.
    pub app_entry: Option<PathBuf>,
}

impl LayoutEnv {
    pub fn from_env() -> Self {
        let read = |name: &str| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        Self {
            app_dir: read("MOMO_APP_DIR"),
            app_entry: read("MOMO_APP_ENTRY"),
        }
    }
}

/// Where the app the shell hosts lives.
#[derive(Debug, PartialEq, Eq)]
pub struct Layout {
    /// A packaged app: `<resources>/app/out/preload/tauri.js` exists beside the executable.
    pub packaged: bool,
    /// The folder holding `package.json` and `out/` (`app.getAppPath()`).
    pub app_dir: PathBuf,
    /// `process.resourcesPath`: the package's resources, a checkout's `resources/`.
    pub resources: PathBuf,
    /// The built pages: `renderer/` (served as `app://momo/`) and `preload/tauri.js`.
    pub build: PathBuf,
}

/// The app's layout from the executable's folder, decided by the shell's own page assets only.
pub fn layout(
    exe_dir: &Path,
    packaged_resources: &Path,
    env: LayoutEnv,
    exists: impl Fn(&Path) -> bool,
) -> Result<Layout, String> {
    let packaged_app = packaged_resources.join("app");
    let packaged = exists(&preload_script(&packaged_app.join("out")));
    let app_dir = if packaged {
        packaged_app
    } else {
        env.app_dir
            .or_else(|| find_app_dir(exe_dir, &exists))
            .ok_or(
                "set MOMO_APP_DIR to the app directory (the folder holding out/preload/tauri.js)",
            )?
    };
    let resources = if packaged {
        packaged_resources.to_path_buf()
    } else {
        app_dir.join("resources")
    };
    let build = match env.app_entry {
        Some(entry) => entry
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .ok_or("MOMO_APP_ENTRY has no build folder (<build>/renderer/index.html)")?,
        None => app_dir.join("out"),
    };
    Ok(Layout {
        packaged,
        app_dir,
        resources,
        build,
    })
}

/// A Chromium switch among the shell's arguments: its name without the dashes (`remote-debugging-port`), and its value.
pub fn switch_of(arg: &str) -> Option<(&str, Option<&str>)> {
    let body = arg.strip_prefix("--")?;
    if body.is_empty() || body.starts_with(['-', '=']) {
        return None;
    }
    Some(match body.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (body, None),
    })
}

/// `--remote-debugging-port=<n>` among `args`; `Some(0)` asks Chromium for a free port.
pub fn remote_debugging_port(args: &[String]) -> Option<u16> {
    args.iter().rev().find_map(|arg| match switch_of(arg) {
        Some(("remote-debugging-port", Some(value))) => value.parse().ok(),
        _ => None,
    })
}

/// True when `rel` stays inside its root: only plain names, no `..`, no drive, no root.
pub fn is_plain_relative(rel: &str) -> bool {
    // A drive (`C:`) or a backslash is no plain name on any platform, whatever this one's path rules say.
    !rel.contains([':', '\\'])
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// Set by a shell on the shell it spawns for a relaunch, to its own pid; the new shell reads and removes it.
pub const RELAUNCHED_BY_ENV: &str = "MOMO_RELAUNCHED_BY";

/// Who started this shell, for the first line of its log.
pub struct Started<'a> {
    pub pid: u32,
    pub parent_pid: Option<u32>,
    /// The parent's executable (a path on macOS, a file name on Windows), while it still runs.
    pub parent: Option<&'a str>,
    /// `RELAUNCHED_BY_ENV` as this process found it.
    pub relaunched_by: Option<&'a str>,
    /// macOS `XPC_SERVICE_NAME`: `application.<bundle id>.…` when LaunchServices opened the app.
    pub xpc_service: Option<&'a str>,
    pub argv: &'a [String],
    /// Wall-clock milliseconds since the Unix epoch (the log's `t` counts from this start only).
    pub at_ms: u64,
}

/// The `shell.started` fields. `via`: `relaunch` (a previous shell started it for a relaunch),
/// `launchservices` (macOS opened the app: Finder, the Dock, `open`, a login item) or `process` (another program ran
/// the executable; `parent` names it: Explorer, a terminal, an installer).
pub fn started_line(started: &Started) -> serde_json::Value {
    let relaunched_by = started.relaunched_by.filter(|s| !s.is_empty());
    let via = if relaunched_by.is_some() {
        "relaunch"
    } else if started
        .xpc_service
        .is_some_and(|s| s.starts_with("application."))
    {
        "launchservices"
    } else {
        "process"
    };
    serde_json::json!({
        "via": via,
        "pid": started.pid,
        "parentPid": started.parent_pid,
        "parent": started.parent,
        "relaunchedBy": relaunched_by,
        "xpcService": started.xpc_service,
        "argv": started.argv,
        "at": started.at_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn second_instance_prefers_the_first_link_over_real_directories() {
        assert_eq!(
            second_instance(&args(&["exe", ".", "momo://new", "momo://session/abc"])),
            serde_json::json!({ "kind": "url", "url": "momo://new" }),
        );
    }

    #[test]
    fn the_setup_s_second_start_after_an_update_asks_for_nothing() {
        for argv in [
            args(&["Momo.exe", "--updated"]),
            args(&["Momo.exe", "--updated", "momo://new", "."]),
        ] {
            assert_eq!(
                second_instance(&argv),
                serde_json::json!({ "kind": "none", "reason": "updated" }),
            );
        }
        // Only that switch: another that starts the same way is an ordinary launch.
        assert_eq!(
            second_instance(&args(&["Momo.exe", "--updated-notes"])),
            serde_json::json!({ "kind": "focus" }),
        );
    }

    #[test]
    fn second_instance_checks_directories_and_preserves_the_first_spelling() {
        let dir = std::env::current_dir().unwrap();
        let dir = dir.to_str().unwrap();
        let file = std::env::current_exe().unwrap();
        let file = file.to_str().unwrap();
        for (first, second) in [(".", dir), (dir, ".")] {
            assert_eq!(
                second_instance(&args(&["exe", "--no-sandbox", file, first, second])),
                serde_json::json!({ "kind": "path", "path": first }),
            );
        }
        for argv in [
            vec![],
            args(&[dir, "-flag", file, "not-a-directory/absent"]),
        ] {
            assert_eq!(
                second_instance(&argv),
                serde_json::json!({ "kind": "focus" })
            );
        }
    }

    fn started<'a>(
        relaunched_by: Option<&'a str>,
        xpc: Option<&'a str>,
        argv: &'a [String],
    ) -> Started<'a> {
        Started {
            pid: 20,
            parent_pid: Some(10),
            parent: Some("/Applications/Momo.app/Contents/MacOS/Momo"),
            relaunched_by,
            xpc_service: xpc,
            argv,
            at_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn the_start_line_says_whether_a_relaunch_launchservices_or_a_program_started_the_shell() {
        let argv = args(&["Momo", "--lang=ko"]);
        let relaunch = started_line(&started(
            Some("4242"),
            Some("application.com.seuput.momo.1.2"),
            &argv,
        ));
        assert_eq!(relaunch["via"], "relaunch");
        assert_eq!(relaunch["relaunchedBy"], "4242");
        let opened = started_line(&started(
            None,
            Some("application.com.seuput.momo.1.2"),
            &argv,
        ));
        assert_eq!(opened["via"], "launchservices");
        assert_eq!(opened["parentPid"], 10);
        assert_eq!(opened["argv"], serde_json::json!(["Momo", "--lang=ko"]));
        let ran = started_line(&started(Some(""), Some("0"), &argv));
        assert_eq!(ran["via"], "process");
        assert_eq!(ran["parent"], "/Applications/Momo.app/Contents/MacOS/Momo");
        assert_eq!(ran["relaunchedBy"], serde_json::Value::Null);
        assert_eq!(ran["at"], 1_700_000_000_000u64);
    }

    #[test]
    fn user_data_comes_from_the_switch_then_the_seam_then_the_default() {
        let default = PathBuf::from("C:/Users/x/AppData/Roaming/momo");
        assert_eq!(
            resolve_user_data(
                &args(&["--user-data-dir=D:/t"]),
                Some("E:/seam"),
                default.clone()
            ),
            PathBuf::from("D:/t")
        );
        assert_eq!(
            resolve_user_data(&args(&["--user-data-dir", "D:/t2"]), None, default.clone()),
            PathBuf::from("D:/t2")
        );
        assert_eq!(
            resolve_user_data(&args(&[]), Some("E:/seam"), default.clone()),
            PathBuf::from("E:/seam")
        );
        assert_eq!(
            resolve_user_data(&args(&["--foo"]), Some(""), default.clone()),
            default
        );
        assert_eq!(
            resolve_user_data(&args(&["--user-data-dir="]), None, default.clone()),
            default
        );
    }

    #[test]
    fn momo_data_dir_names_the_profile_unless_a_test_does() {
        let named = |test: &str, data: &str| {
            user_data_env(|name| {
                Some(match name {
                    USER_DATA_ENV => test.into(),
                    DATA_DIR_ENV => data.into(),
                    _ => return None,
                })
            })
        };
        assert_eq!(named("", "/tmp/p"), Some("/tmp/p".into()));
        assert_eq!(named("/seam", "/tmp/p"), Some("/seam".into()));
        assert_eq!(named("", ""), None);
        assert_eq!(user_data_env(|_| None), None);
    }

    #[test]
    fn the_last_user_data_switch_wins_and_a_trailing_bare_one_is_ignored() {
        assert_eq!(
            user_data_switch(&args(&["--user-data-dir=a", "--user-data-dir", "b"])).as_deref(),
            Some("b")
        );
        assert_eq!(user_data_switch(&args(&["--user-data-dir"])), None);
    }

    #[test]
    fn the_pipe_is_named_by_sha256_of_the_lower_cased_path() {
        // sha256("c:\users\x\appdata\roaming\momo"), first 8 bytes.
        let name = pipe_name(Path::new("C:\\Users\\X\\AppData\\Roaming\\momo"));
        assert_eq!(
            name,
            pipe_name(Path::new("c:\\users\\x\\appdata\\roaming\\MOMO"))
        );
        assert!(name.starts_with("\\\\.\\pipe\\momo-shell-"));
        assert_eq!(name.len(), "\\\\.\\pipe\\momo-shell-".len() + 16);
        assert!(
            name.rsplit('-')
                .next()
                .unwrap()
                .chars()
                .all(|c| c.is_ascii_hexdigit())
        );
        assert_ne!(name, pipe_name(Path::new("C:\\Users\\X\\other")));
    }

    #[test]
    fn the_instance_hash_is_a_known_sha256_prefix() {
        // printf 'abc' | sha256sum = ba7816bf8f01cfea…
        assert_eq!(instance_hash(Path::new("ABC")), "ba7816bf8f01cfea");
    }

    #[test]
    fn the_app_dir_is_the_nearest_folder_above_holding_the_preload_script() {
        let exists = |p: &Path| p == Path::new("/repo/out/preload/tauri.js");
        assert_eq!(
            find_app_dir(Path::new("/repo/resources/momo-shell/win32-x64"), exists),
            Some(PathBuf::from("/repo"))
        );
        assert_eq!(find_app_dir(Path::new("/elsewhere/bin"), exists), None);
        // Node's main bundle alone is no app folder.
        let main_only = |p: &Path| p == Path::new("/repo/out/main/index.js");
        assert_eq!(find_app_dir(Path::new("/repo/bin"), main_only), None);
    }

    #[test]
    fn a_package_is_recognised_by_its_pages_without_the_node_main_bundle() {
        let exists = |p: &Path| p == Path::new("/App/Resources/app/out/preload/tauri.js");
        let layout = layout(
            Path::new("/App/MacOS"),
            Path::new("/App/Resources"),
            LayoutEnv {
                app_dir: Some(PathBuf::from("/ignored")),
                app_entry: None,
            },
            exists,
        )
        .unwrap();
        assert_eq!(
            layout,
            Layout {
                packaged: true,
                app_dir: PathBuf::from("/App/Resources/app"),
                resources: PathBuf::from("/App/Resources"),
                build: PathBuf::from("/App/Resources/app/out"),
            }
        );
        // A package holding only the main bundle is not recognised as one.
        let main_only = |p: &Path| p == Path::new("/App/Resources/app/out/main/index.js");
        assert!(
            layout_of_checkout(main_only).is_err(),
            "a main bundle alone neither packages nor locates the app"
        );
    }

    fn layout_of_checkout(exists: impl Fn(&Path) -> bool) -> Result<Layout, String> {
        layout(
            Path::new("/App/MacOS"),
            Path::new("/App/Resources"),
            LayoutEnv::default(),
            exists,
        )
    }

    #[test]
    fn a_checkout_is_found_from_the_env_or_by_walking_up() {
        let walked = layout(
            Path::new("/repo/native/momo/target/debug"),
            Path::new("/repo/native/momo/target/debug/resources"),
            LayoutEnv::default(),
            |p: &Path| p == Path::new("/repo/out/preload/tauri.js"),
        )
        .unwrap();
        assert_eq!(
            walked,
            Layout {
                packaged: false,
                app_dir: PathBuf::from("/repo"),
                resources: PathBuf::from("/repo/resources"),
                build: PathBuf::from("/repo/out"),
            }
        );
        let named = layout(
            Path::new("/bin"),
            Path::new("/bin/resources"),
            LayoutEnv {
                app_dir: Some(PathBuf::from("/checkout")),
                app_entry: None,
            },
            |_: &Path| false,
        )
        .unwrap();
        assert_eq!(named.app_dir, PathBuf::from("/checkout"));
        assert_eq!(named.build, PathBuf::from("/checkout/out"));
        assert!(layout_of_checkout(|_: &Path| false).is_err());
    }

    #[test]
    fn a_pinned_entry_serves_its_own_snapshot_pages() {
        let pinned = layout(
            Path::new("/bin"),
            Path::new("/bin/resources"),
            LayoutEnv {
                app_dir: Some(PathBuf::from("/repo")),
                app_entry: Some(PathBuf::from(
                    "/repo/.cache/out-snapshots/abc/renderer/index.html",
                )),
            },
            |_: &Path| false,
        )
        .unwrap();
        assert_eq!(pinned.app_dir, PathBuf::from("/repo"));
        assert_eq!(
            pinned.build,
            PathBuf::from("/repo/.cache/out-snapshots/abc")
        );
    }

    #[test]
    fn switches_are_read_with_and_without_values() {
        assert_eq!(switch_of("--lang=ko"), Some(("lang", Some("ko"))));
        assert_eq!(
            switch_of("--ignore-certificate-errors"),
            Some(("ignore-certificate-errors", None))
        );
        assert_eq!(switch_of("momo://open"), None);
        assert_eq!(switch_of("--"), None);
        assert_eq!(switch_of("--=x"), None);
        assert_eq!(
            remote_debugging_port(&args(&["--remote-debugging-port=0", "--x"])),
            Some(0)
        );
        assert_eq!(
            remote_debugging_port(&args(&[
                "--remote-debugging-port=9222",
                "--remote-debugging-port=9333"
            ])),
            Some(9333)
        );
        assert_eq!(
            remote_debugging_port(&args(&["--remote-debugging-port=nope"])),
            None
        );
    }

    #[test]
    fn a_socket_path_is_short_and_one_per_user_data_folder() {
        let tmp = Path::new("/var/folders/xx/yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy/T");
        let long = Path::new(
            "/var/folders/xx/yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy/T/momo-run-1234-abcdef/momo-smoke-abcdef/desktop",
        );
        let path = unix_socket_path(long, tmp);
        assert!(path.starts_with(tmp));
        assert!(path.as_os_str().len() <= SOCKET_PATH_MAX);
        assert_eq!(path, unix_socket_path(long, tmp));
        assert_ne!(path, unix_socket_path(Path::new("/other"), tmp));
        // A temp folder that is itself long falls back to /tmp.
        let long_tmp = Path::new(
            "/var/folders/xx/yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy/T/with/a/very/long/path/of/its/own/that/is/too/much",
        );
        let fallback = unix_socket_path(long, long_tmp);
        assert!(fallback.starts_with("/tmp"));
        assert!(fallback.as_os_str().len() <= SOCKET_PATH_MAX);
    }

    #[test]
    fn the_mac_bundle_is_the_folder_above_contents() {
        assert_eq!(
            mac_bundle_path(Path::new(
                "/Applications/Momo.app/Contents/MacOS/momo-shell"
            )),
            Some(PathBuf::from("/Applications/Momo.app"))
        );
        assert_eq!(
            mac_bundle_path(Path::new("/work/target/release/momo-shell")),
            None
        );
        assert_eq!(mac_bundle_path(Path::new("momo-shell")), None);
    }

    #[test]
    fn relative_paths_must_stay_inside() {
        assert!(is_plain_relative("assets/a.js"));
        assert!(!is_plain_relative("../a"));
        assert!(!is_plain_relative("/a"));
        assert!(!is_plain_relative("C:/a"));
    }
}
