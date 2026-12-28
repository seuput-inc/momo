//! What each spawn of a tab opens, and the crash-restart ladder (was `sessionOpen` of `src/main/omp-launch.ts` and
//! the ladder of `src/main/restart-policy.ts`; `formal/tab-session` covers both). The lane assembles argv from its own
//! session and model snapshot and the machine's inputs for this spawn.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::server::Fault;

use super::process::Start;
use crate::fs::path::host_join;

/// Restarts in a row before a crash cycle gives up.
pub const MAX_RESTART_ATTEMPTS: u32 = 3;
const RESTART_DELAYS_MS: [u64; 3] = [1000, 2000, 4000];

/// The wait before restart `attempt` (1-based, up to `MAX_RESTART_ATTEMPTS`) of a crash cycle.
pub fn restart_delay(attempt: u32) -> Duration {
    let at = usize::try_from(attempt).ok().and_then(|n| n.checked_sub(1));
    Duration::from_millis(
        at.and_then(|at| RESTART_DELAYS_MS.get(at))
            .copied()
            .unwrap_or(4000),
    )
}

/// Windows ends every process of a logoff or shutdown with DBG_TERMINATE_PROCESS (0x40010004) while main
/// itself lives a few seconds longer. That is the session ending, not a crash: a respawn then dies with
/// STATUS_DLL_INIT_FAILED (0xC0000142) or hangs in startup until the machine is gone. `taskkill /f`, which
/// `terminate` uses, ends a process with exit code 1, and a POSIX exit code never exceeds 255.
pub const WINDOWS_SESSION_END_EXIT_CODE: i64 = 0x4001_0004;

/// `{ session }`: `--session <file>`; `new`: a new session in the folder (`autoResume` pinned off); `default`: omp's own.
#[derive(Clone, Debug, PartialEq)]
pub enum Open {
    Session(String),
    New,
    Default,
}

#[derive(Serialize)]
#[serde(untagged)]
enum OpenWire<'a> {
    Session { session: &'a str },
    Word(&'static str),
}

impl Serialize for Open {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Open::Session(session) => OpenWire::Session { session }.serialize(serializer),
            Open::New => OpenWire::Word("new").serialize(serializer),
            Open::Default => OpenWire::Word("default").serialize(serializer),
        }
    }
}

/// A native pool opens its lanes with a launch owner. The host only supplies machine facts:
/// the lane still owns its argv, account check, restart clock and authority to spawn.
pub trait DesktopHost: Send + Sync {
    fn resolve(&self, session: Option<String>) -> BoxFuture<'_, Result<bool, Fault>>;
    fn free(&self, session: String) -> BoxFuture<'_, bool>;
    fn launch(
        &self,
        cwd: String,
        address: Option<String>,
        account: Option<String>,
        shell_no_title: Option<String>,
    ) -> BoxFuture<'_, Result<(LaunchInputs, Value), Fault>>;
    fn exit_plan(&self, stderr: String, fallback: bool, boot: bool) -> BoxFuture<'_, super::Plan>;
    fn log(&self, pid: u32, spawned: u64) -> BoxFuture<'_, Vec<String>>;
}

/// Machine-specific inputs read by main in response to this generation's launch ask. The environment is the lane's to
/// lay out ([`tab_env`]): main names only its own variables and the session's.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchInputs {
    pub bin: String,
    pub cwd: String,
    /// Main's own variables over the spawn environment: what main set since the core started (`envSinceStart`).
    #[serde(default)]
    pub own: BTreeMap<String, String>,
    /// Momo's proxy policy (the GUI proxy pref, else the system's) over the login shell's proxy exports.
    #[serde(default)]
    pub proxy: BTreeMap<String, String>,
    /// The variables the tab's omp gets from Momo (`sessionEnv`; each in [`SESSION_OWNED_ENV`]).
    #[serde(default)]
    pub session: BTreeMap<String, String>,
    /// The control socket's variables for this Momo (`controlEnv`).
    #[serde(default)]
    pub control: BTreeMap<String, String>,
    /// Folders the session's PATH gets after omp's and Bun's (ego-browser's).
    #[serde(default)]
    pub path_extra: Vec<String>,
    pub bridge_dir: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Built-in extension arguments followed by the user's flags, filtered with the renderer's shared denylist.
    pub flags: Vec<String>,
    /// The lane fixture starts a libtest function in place of stock omp.
    #[cfg(test)]
    pub fixture_args: Option<Vec<String>>,
}

impl LaunchInputs {
    /// The spawn of this generation, its environment laid out over `base` ([`tab_env`]).
    pub(super) fn start(
        self,
        open: &Open,
        model: Option<String>,
        base: &BTreeMap<String, String>,
    ) -> Start {
        let env = tab_env(
            base,
            &TabEnv {
                bin: &self.bin,
                own: &self.own,
                proxy: &self.proxy,
                session: &self.session,
                control: &self.control,
                path_extra: &self.path_extra,
            },
            cfg!(windows),
        );
        let mut args = vec!["--mode".into(), "rpc-ui".into()];
        match (open, &self.bridge_dir) {
            (Open::Session(path), _) => args.extend(["--session".into(), path.clone()]),
            (Open::New, Some(dir)) => {
                args.extend(["--config".into(), host_join(&[dir, "fresh-launch.yml"])])
            }
            _ => {}
        }
        if let Some(model) = model.or(self.model).filter(|model| !model.is_empty()) {
            args.extend(["--model".into(), model]);
        }
        if let Some(dir) = self.bridge_dir {
            args.extend(["-e".into(), host_join(&[&dir, "index.ts"])]);
        }
        args.extend(self.flags);
        if *open == Open::New
            && let Some(effort) = self.effort.filter(|effort| !effort.is_empty())
        {
            args.extend(["--thinking".into(), effort]);
        }
        #[cfg(test)]
        let args = self.fixture_args.unwrap_or(args);
        let platform = if cfg!(windows) { "win32" } else { "posix" };
        let launch = momo_base::launch::launch(&self.bin, &args, platform);
        Start {
            bin: launch.file,
            args: launch.args,
            shell: launch.shell,
            env,
            cwd: self.cwd,
        }
    }
}

/// The variables a session owns (`SESSION_OWNED_ENV` of `src/main/omp-launch.ts`): one another Momo session left in the
/// environment is never this tab's.
pub const SESSION_OWNED_ENV: &[&str] = &[
    "MOMO_CHECK_BLOCKING",
    "MOMO_BRIDGE",
    "MOMO_REPLY_LANGUAGE",
    "MOMO_BROWSER",
    "MOMO_COMPUTER_USE",
    "MOMO_AGENT_DESKTOP",
    "MOMO_USER_PROFILE",
    "MOMO_APPROVAL_MODE",
    "MOMO_NEXT_PROMPT",
    "MOMO_AUTO_TITLE",
    "MOMO_BOT_TITLE_HOME",
    "MOMO_BOT_HOST_MCP",
    "MOMO_JUDGE_ASSIST",
    "MOMO_PROMPT_ORIGIN",
    "MOMO_DELEGATION",
    "MOMO_ACCOUNT_ROTATION",
    "MOMO_ACCOUNT_ROTATION_STATE",
    "MOMO_ACCOUNT_ID",
    "MOMO_CREDIT_SPEND",
    "MOMO_MOMO_ROLES",
    "MOMO_MCP_HUB",
    "MOMO_MCP_AUTH",
    "MOMO_PSTACK",
    "MOMO_ECC",
    "MOMO_PONYTAIL_DIR",
    "PONYTAIL_DEFAULT_MODE",
    "MOMO_MEMORY",
    crate::procs::SESSION_TAG_ENV,
    "MOMO_SCRATCH",
    crate::agent::worker_scratch::ENV,
    "MOMO_KEEP_CLI",
    GH_GUARD_ENV,
];

/// The control socket's variables a login shell or a parent Momo passed on (`CONTROL_ENV` of
/// `src/main/control-socket/env.ts`), any case: a dev run started from a Momo terminal would otherwise hand its sessions
/// the parent's socket.
const CONTROL_ENV: &[&str] = &[
    "MOMO_SOCKET",
    "MOMO_CONTROL_DIR",
    "MOMO_CONTROL_OFF",
    "MOMO_CLI_COMMAND",
    "MOMO_SESSION_LEASE",
    "MOMO_BOT_RESTART",
    "MOMO_HUB_TOKEN",
    "MOMO_CLIENTS_TOKEN",
    "MOMO_SHELL_TOKEN",
];

/// The gh guard's launcher folder (`sessionEnv`), first on the session's PATH.
const GH_GUARD_ENV: &str = "MOMO_GH_GUARD";

/// Added last to every tab's omp, whatever the environment says: no tool call id of a session Momo was started in
/// (the gh guard would read the person's `!` commands as an agent's), titles over RPC, no PTY, no OS notifications,
/// OTLP telemetry export off (`OMP_TELEMETRY_OFF`: stock's `initTelemetryExport` returns at once on exactly `true`).
const FIXED_ENV: &[(&str, &str)] = &[
    ("PI_TOOL_CALL_ID", ""),
    ("PI_RPC_EMIT_TITLE", "1"),
    ("PI_NO_PTY", "1"),
    ("PI_NOTIFICATIONS", "off"),
    ("OTEL_SDK_DISABLED", "true"),
];

/// What main hands for one tab's spawn environment ([`tab_env`]).
pub struct TabEnv<'a> {
    pub bin: &'a str,
    pub own: &'a BTreeMap<String, String>,
    pub proxy: &'a BTreeMap<String, String>,
    pub session: &'a BTreeMap<String, String>,
    pub control: &'a BTreeMap<String, String>,
    pub path_extra: &'a [String],
}

/// A tab's whole spawn environment (was main's `SidecarManager.#onLaunch` `childEnv`), in order, a later layer winning:
/// Bun's defaults for omp (`ompBunDefaults`: Windows turns bun's transpiler cache off), so the person's environment still
/// wins; `own` over `base` (the spawn environment with the login shell's exports, PATH and proxy variables), ambient
/// repository selectors, test switches, session-owned and control variables dropped; Momo's proxy policy; the PATH (that
/// PATH, omp's folder, Bun's bin folder and `path_extra` after it, the gh guard's folder first); the session's
/// variables; the control socket's; [`FIXED_ENV`]. On Windows, where names are case-insensitive, the first of a name's
/// spellings in sorted order is the only one, as node's `spawn` hands it on.
pub fn tab_env(
    base: &BTreeMap<String, String>,
    tab: &TabEnv<'_>,
    windows: bool,
) -> BTreeMap<String, String> {
    let mut inherited = momo_base::run::over_env(base.clone(), tab.own);
    inherited.retain(|key, _| {
        !SESSION_OWNED_ENV
            .iter()
            .any(|name| key == *name || (windows && key.eq_ignore_ascii_case(name)))
            && !CONTROL_ENV
                .iter()
                .any(|name| key.eq_ignore_ascii_case(name))
    });
    let mut env = BTreeMap::new();
    if windows {
        env.insert(
            "BUN_RUNTIME_TRANSPILER_CACHE_PATH".to_owned(),
            "0".to_owned(),
        );
    }
    let path = inherited
        .get("PATH")
        .or_else(|| {
            windows
                .then(|| {
                    inherited
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
                })
                .flatten()
                .map(|(_, value)| value)
        })
        .cloned()
        .unwrap_or_default();
    let bun_install = momo_base::run::bun_install_dir(&inherited);
    env.extend(inherited);
    env.extend(
        tab.proxy
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    env.insert(
        "PATH".to_owned(),
        session_path(
            &momo_base::run::omp_path_env_with(tab.bin, &path, &bun_install, tab.path_extra),
            tab.session,
        ),
    );
    env.extend(
        tab.session
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    env.extend(
        tab.control
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    env.extend(
        FIXED_ENV
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
    );
    if windows {
        let mut seen = std::collections::BTreeSet::new();
        env.retain(|key, _| seen.insert(key.to_uppercase()));
    }
    env
}

/// The session's PATH: `path` with the gh guard's folder (`MOMO_GH_GUARD` of the session's variables) first, so every
/// `gh` the session's commands and scripts start reaches the guard before the real gh (`sessionPath`).
pub fn session_path(path: &str, session: &BTreeMap<String, String>) -> String {
    use momo_base::fs::path::DELIMITER;
    let Some(guard) = session.get(GH_GUARD_ENV).filter(|guard| !guard.is_empty()) else {
        return path.to_owned();
    };
    std::iter::once(guard.as_str())
        .chain(
            path.split(DELIMITER)
                .filter(|entry| !entry.is_empty() && entry != guard),
        )
        .collect::<Vec<_>>()
        .join(&DELIMITER.to_string())
}

/// The value of `PI_NO_TITLE` a tab's omp would read from `base`, its own variables aside: main reads whether the
/// person's environment turned stock's automatic titles off (`titleSuppressedByEnv`) with its own over it.
pub fn shell_no_title(base: &BTreeMap<String, String>) -> Option<&str> {
    base.get("PI_NO_TITLE").map(String::as_str)
}

/// A written session is reopened. A session stock never wrote (it writes a new session's file at the first answer:
/// a tab restored or restarted before its first turn ended) opens nothing, and `--session` on it only fails ("Session
/// not found"), so the tab starts a new session in its folder, as a new tab does. Only a tab with no session at all (it
/// moved to another folder) leaves the choice to omp.
// formal/tab-session `OpenOf`: the one rule.
pub fn session_open(path: Option<&str>, is_new: bool, written: impl Fn(&str) -> bool) -> Open {
    if let Some(path) = path
        && written(path)
    {
        return Open::Session(path.to_owned());
    }
    if is_new || path.is_some() {
        Open::New
    } else {
        Open::Default
    }
}

/// Whether a session file exists (`existsSync`).
pub fn file_exists(path: &str) -> bool {
    std::fs::metadata(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assembles_the_spawn_in_order_with_role_effort_only_for_a_new_session() {
        let start = |open: Open, bridge: Option<&str>, model: Option<&str>| {
            let inputs: LaunchInputs = serde_json::from_value(serde_json::json!({
                "bin":"omp", "cwd":"work", "env":{}, "flags":["-e", "builtin", "--tools", "read"],
                "bridgeDir":bridge, "model":"configured", "effort":"low"
            }))
            .unwrap();
            inputs
                .start(&open, model.map(str::to_owned), &BTreeMap::new())
                .args
        };
        let dir = std::path::Path::new("bridge");
        let config = dir.join("fresh-launch.yml");
        let entry = dir.join("index.ts");
        assert_eq!(
            start(Open::New, Some("old/../bridge"), Some("fallback")),
            [
                "--mode",
                "rpc-ui",
                "--config",
                config.to_str().unwrap(),
                "--model",
                "fallback",
                "-e",
                entry.to_str().unwrap(),
                "-e",
                "builtin",
                "--tools",
                "read",
                "--thinking",
                "low"
            ]
        );
        assert_eq!(
            start(Open::Session("existing".into()), None, None),
            [
                "--mode",
                "rpc-ui",
                "--session",
                "existing",
                "--model",
                "configured",
                "-e",
                "builtin",
                "--tools",
                "read"
            ]
        );
        let bare: LaunchInputs =
            serde_json::from_value(serde_json::json!({"bin":"omp","cwd":".","env":{},"flags":[]}))
                .unwrap();
        assert_eq!(
            bare.start(&Open::Default, None, &BTreeMap::new()).args,
            ["--mode", "rpc-ui"]
        );
    }

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    /// Main's `SidecarManager` launch environment (`spawn-env.test.ts`'s cases), now the lane's: the login shell's
    /// variables and PATH, main's later variables over them, Momo's proxy over the shell's, the session's own variables
    /// over any another session left, telemetry off whatever the person set, and Bun's defaults under theirs.
    #[test]
    fn a_tab_s_environment_is_laid_out_over_the_spawn_environment_in_main_s_order() {
        use momo_base::fs::path::DELIMITER;
        let d = DELIMITER.to_string();
        let base = map(&[
            ("PATH", &["/shell/bin", "/usr/bin"].join(&d)),
            ("HOME", "/home/me"),
            // Bun's home on Windows (`bun_install_dir` reads it there, not HOME).
            ("USERPROFILE", "/home/me"),
            ("SHELL_KEY", "present"),
            ("HTTPS_PROXY", "http://rc.invalid:8000"),
            ("NO_PROXY", ".internal.invalid"),
            ("GIT_DIR", "/elsewhere/.git"),
            ("MOMO_BRIDGE", "another-session"),
            ("MOMO_BOT_HOST_MCP", "null"),
            ("MOMO_SOCKET", "/parent/socket"),
            ("momo_cli_command", "parent-momo"),
            ("OTEL_SDK_DISABLED", "false"),
            ("PI_TOOL_CALL_ID", "call-1"),
        ]);
        let own = map(&[
            ("SHELL_KEY", "set-in-main-later"),
            ("MOMO_TEST_SWITCH", "1"),
            ("BUN_RUNTIME_TRANSPILER_CACHE_PATH", "/own/cache"),
        ]);
        let proxy = map(&[("HTTPS_PROXY", "http://managed.invalid:9000")]);
        let guard = ["/bridge", "bin", "gh"].join("/");
        let session = map(&[("MOMO_BRIDGE", "this-tab"), (GH_GUARD_ENV, &guard)]);
        let control = map(&[("MOMO_CLI_COMMAND", "/app/momo")]);
        let extra = vec!["/ego/bin".to_owned()];
        let tab = TabEnv {
            bin: &["/opt", "omp", "omp"].join("/"),
            own: &own,
            proxy: &proxy,
            session: &session,
            control: &control,
            path_extra: &extra,
        };
        let env = tab_env(&base, &tab, false);
        assert_eq!(env["SHELL_KEY"], "set-in-main-later");
        assert_eq!(env["HTTPS_PROXY"], "http://managed.invalid:9000");
        assert_eq!(env["NO_PROXY"], ".internal.invalid");
        assert_eq!(env["MOMO_BRIDGE"], "this-tab");
        assert_eq!(env["MOMO_CLI_COMMAND"], "/app/momo");
        assert_eq!(env["OTEL_SDK_DISABLED"], "true");
        assert_eq!(env["PI_TOOL_CALL_ID"], "");
        assert_eq!(env["PI_NO_PTY"], "1");
        assert_eq!(env["BUN_RUNTIME_TRANSPILER_CACHE_PATH"], "/own/cache");
        for gone in [
            "GIT_DIR",
            "MOMO_BOT_HOST_MCP",
            "MOMO_SOCKET",
            "momo_cli_command",
            "MOMO_TEST_SWITCH",
        ] {
            assert!(!env.contains_key(gone), "{gone}");
        }
        let path: Vec<&str> = env["PATH"].split(DELIMITER).collect();
        assert_eq!(path[0], guard);
        assert_eq!(&path[1..3], ["/shell/bin", "/usr/bin"]);
        assert!(path.contains(&"/ego/bin"));
        assert!(path.contains(&momo_base::fs::path::dirname(cfg!(windows), tab.bin).as_str()));
        assert!(
            path.contains(&momo_base::fs::path::host_join(&["/home/me", ".bun", "bin"]).as_str())
        );
        // Bun's defaults only on Windows, under the person's own; one spelling of a name there.
        assert!(
            !tab_env(
                &base,
                &TabEnv {
                    own: &BTreeMap::new(),
                    ..tab
                },
                false
            )
            .contains_key("BUN_RUNTIME_TRANSPILER_CACHE_PATH")
        );
        let windows = tab_env(
            &map(&[
                ("Path", "/win/bin"),
                ("HOME", "/home/me"),
                ("momo_bot_host_mcp", "null"),
            ]),
            &TabEnv {
                own: &BTreeMap::new(),
                ..tab
            },
            true,
        );
        assert_eq!(windows["BUN_RUNTIME_TRANSPILER_CACHE_PATH"], "0");
        assert!(!windows.contains_key("Path"));
        assert!(!windows.contains_key("momo_bot_host_mcp"));
        assert!(windows["PATH"].contains("/win/bin"));
    }

    #[test]
    fn the_session_path_puts_the_gh_guard_first_once() {
        let d = momo_base::fs::path::DELIMITER.to_string();
        let path = ["/a", "/guard", "", "/b"].join(&d);
        assert_eq!(session_path(&path, &BTreeMap::new()), path);
        assert_eq!(
            session_path(&path, &map(&[(GH_GUARD_ENV, "/guard")])),
            ["/guard", "/a", "/b"].join(&d)
        );
    }

    /// `restartDelay`'s test.
    #[test]
    fn waits_1_s_2_s_then_4_s_across_one_crash_cycle_of_three_restarts() {
        assert_eq!(MAX_RESTART_ATTEMPTS, 3);
        let delays: Vec<u128> = (1..=3).map(|n| restart_delay(n).as_millis()).collect();
        assert_eq!(delays, [1000, 2000, 4000]);
        // Past the ladder, and before it, the last rung.
        assert_eq!(restart_delay(4).as_millis(), 4000);
        assert_eq!(restart_delay(0).as_millis(), 4000);
    }

    #[test]
    fn a_windows_session_end_is_the_code_stock_exits_with() {
        assert_eq!(WINDOWS_SESSION_END_EXIT_CODE, 1_073_807_364);
    }

    /// `omp-launch.test.ts`: "opens a tab's session by the one rule, for every combination of what the tab knows".
    #[test]
    fn opens_a_tab_s_session_by_the_one_rule_for_every_combination_of_what_the_tab_knows() {
        let written = |file: &str| file == "/s/written.jsonl";
        for path in [None, Some("/s/written.jsonl"), Some("/s/unwritten.jsonl")] {
            for is_new in [false, true] {
                let open = session_open(path, is_new, written);
                match path {
                    // A written session is always reopened.
                    Some(path) if written(path) => assert_eq!(open, Open::Session(path.to_owned())),
                    // `--session` never names a file stock never wrote ("Session not found").
                    _ => assert!(!matches!(open, Open::Session(_)), "{path:?} {is_new}"),
                }
                // A new tab, or one whose session stock has not written yet, never lets autoResume pick another.
                if is_new || path.is_some() {
                    assert_ne!(open, Open::Default, "{path:?} {is_new}");
                }
            }
        }
        // The two rows of the model's `OpenOf`.
        assert_eq!(session_open(None, false, written), Open::Default);
        assert_eq!(session_open(None, true, written), Open::New);
        assert_eq!(
            session_open(Some("/s/unwritten.jsonl"), false, written),
            Open::New
        );
    }

    #[test]
    fn writes_the_open_as_main_reads_it() {
        assert_eq!(
            serde_json::to_string(&Open::Session("/s/a.jsonl".into())).unwrap(),
            "{\"session\":\"/s/a.jsonl\"}"
        );
        assert_eq!(serde_json::to_string(&Open::New).unwrap(), "\"new\"");
        assert_eq!(
            serde_json::to_string(&Open::Default).unwrap(),
            "\"default\""
        );
    }

    #[test]
    fn a_file_exists_as_exists_sync_says() {
        assert!(file_exists(
            &std::env::current_exe().unwrap().to_string_lossy()
        ));
        assert!(!file_exists("/no/such/session.jsonl"));
    }
}
