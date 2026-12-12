//! The shell owns the cores and their stdio, page pushes and private clients endpoints.
//! Hosted launches ask for a core through `handle`. A native launch uses `start_own`
//! and binds the desktop services itself, once per generation. The two launches keep
//! separate generation ranges. See docs/rust-node-removal.md B3-67.

use crate::{core_ipc, core_pages, log, wire::WireError};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

// The owner of the momo-core processes (the same file `momo-core --own` runs; its stdio server is that binary's only).
#[allow(dead_code)]
#[path = "../../core/src/owner.rs"]
pub(crate) mod owner;

/// Where the cores' `core.ended` (and other non-start) events go after the shell has seen them: the asker's
/// connection. Set once, before the first core can start.
static FORWARD: OnceLock<fn(&str, Value)> = OnceLock::new();

/// Sends the cores' events, after the shell's own handling, to `forward` (the asker of the cores). The first call wins.
pub(crate) fn forward_events(forward: fn(&str, Value)) {
    let _ = FORWARD.set(forward);
}

/// Spawns the cores asked for, holds their stdio and reports their end (`core.*` events). Each core's page pushes go
/// into the windows' outboxes (`core_pages`), in its stdout's order.
pub(crate) fn owner() -> &'static Arc<owner::Owner> {
    static OWNER: LazyLock<Arc<owner::Owner>> = LazyLock::new(|| {
        owner::Owner::with_pages(
            Arc::new(|event: &str, data: Value| {
                if matches!(event, "core.started" | "core.startFailed" | "core.ended") {
                    log::log(event, data.clone());
                }
                if matches!(event, "core.started" | "core.startFailed") {
                    return;
                }
                if event == "core.ended"
                    && let Some(generation) = data["generation"].as_u64()
                {
                    core_ipc::ended(generation);
                    forget_place(generation);
                    own_ended(generation);
                }
                if let Some(forward) = FORWARD.get() {
                    forward(event, data);
                }
            }),
            Some(Arc::new(|page: owner::PageEvent| match page {
                owner::PageEvent::Push(push) => {
                    core_pages::push(push.generation, push.win, &push.ch, push.pushed, &push.data)
                }
                owner::PageEvent::Ended { generation } => {
                    core_ipc::ended(generation);
                    core_pages::ended(generation);
                }
            })),
        )
    });
    &OWNER
}

/// Runs one owner request (`core.*`, PROTOCOL.md › 12a); `reply` gets its answer. `core.start` goes through `start`.
/// False when the owner does not know `method` (`reply` is then dropped unanswered).
pub(crate) fn handle(method: &str, params: &Value, reply: owner::Reply) -> bool {
    if method == "core.start" {
        return start(params, reply);
    }
    owner().handle(method, params, reply)
}

/// Starts a core (`core.start`'s `params`: its `generation`, program, args and `env`) from Rust, with or without Node.
/// `core_ipc` hears the generation as starting before the owner spawns it; once `reply` has the owner's answer, a
/// started core with a `MOMO_CLIENTS` endpoint and `MOMO_CLIENTS_TOKEN` is `core_ipc::started`, anything else
/// `core_ipc::ended`. False when the owner does not take `core.start` (`reply` is then dropped unanswered).
pub(crate) fn start(params: &Value, reply: owner::Reply) -> bool {
    let generation = params["generation"].as_u64();
    let address = params["env"]["MOMO_CLIENTS"].as_str().map(str::to_owned);
    let token = params["env"]["MOMO_CLIENTS_TOKEN"]
        .as_str()
        .map(str::to_owned);
    if let Some(generation) = generation {
        core_ipc::starting(generation);
    }
    let reply: owner::Reply = Box::new(move |result| {
        let ok = result.is_ok();
        reply(result);
        if let Some(generation) = generation {
            match (ok, address, token) {
                (true, Some(address), Some(token)) => core_ipc::started(generation, address, token),
                _ => core_ipc::ended(generation),
            }
        }
    });
    owner().handle("core.start", params, reply)
}

/// Ends every core and waits until they and what they run are gone (the quit's last step, or a forced end).
pub(crate) fn end_all() {
    STOPPING.store(true, Ordering::Release);
    owner().end_all();
    if native()
        && crate::RUNTIME
            .get()
            .is_some_and(|r| r.quit.lock().expect("quit").approved())
    {
        crate::core_shell::install_on_quit();
    }
}

/// The generations the shell mints itself (`start_own`) count from here: main's count from 1, one per start, so while
/// `node_host` still exists the two never name the same core.
const OWN_GENERATIONS: u64 = 1 << 32;
// Above main's (counted in u32 in any real run), and exact as a JavaScript number, which main and the page read.
const _: () = assert!(OWN_GENERATIONS > u32::MAX as u64 && OWN_GENERATIONS < 1 << 53);
static NEXT_OWN: AtomicU64 = AtomicU64::new(OWN_GENERATIONS);

/// What no core inherits from the shell's environment: a Momo session's control endpoints the app may have been launched
/// from (`withoutControlEnv`, `src/main/control-socket/env.ts`) and the endpoints and profile each start names afresh.
/// The comparison ignores case, as Windows' variables do.
const NOT_INHERITED: [&str; 11] = [
    "MOMO_SOCKET",
    "MOMO_CONTROL_DIR",
    "MOMO_CONTROL_OFF",
    "MOMO_CLI_COMMAND",
    "MOMO_SESSION_LEASE",
    "MOMO_HUB",
    "MOMO_HUB_TOKEN",
    "MOMO_CLIENTS",
    "MOMO_CLIENTS_TOKEN",
    "MOMO_SHELL_TOKEN",
    "MOMO_LEFT_BEHIND",
];

/// A new private place for a core's clients listener, as main's `place("clients")`: on POSIX a socket `s` in a folder
/// only this user may open (0700), on Windows a pipe whose name nobody can guess; the token proves a connection either way.
struct Place {
    address: String,
    token: String,
    folder: Option<PathBuf>,
}

fn random_hex(bytes: usize) -> io::Result<String> {
    let mut random = vec![0u8; bytes];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn place(name: &str, tmp: &Path) -> io::Result<Place> {
    let token = random_hex(24)?;
    if cfg!(windows) {
        let _ = tmp;
        return Ok(Place {
            address: format!(r"\\.\pipe\momo-{name}-{}", random_hex(16)?),
            token,
            folder: None,
        });
    }
    let folder = tmp.join(format!("momo-{name}-{}", random_hex(6)?));
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&folder)?;
    Ok(Place {
        address: folder.join("s").to_string_lossy().into_owned(),
        token,
        folder: Some(folder),
    })
}

/// Socket folders of the shell's own cores, removed when their core ends.
static OWN_PLACES: Mutex<Option<HashMap<u64, PathBuf>>> = Mutex::new(None);

fn forget_place(generation: u64) {
    let folder = OWN_PLACES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        .and_then(|places| places.remove(&generation));
    if let Some(folder) = folder {
        let _ = std::fs::remove_dir_all(folder);
    }
}

/// `core.start`'s params for a core the shell starts: the shell's own environment less `NOT_INHERITED`, then the
/// clients endpoint (`core_ipc` connects there once the core is ready), `MOMO_LEFT_BEHIND` and `MOMO_USER_DATA` under
/// `user_data`, as main names them. No hub: its only client is main, and the core listens there only when named.
fn own_start_params(
    generation: u64,
    binary: &Path,
    cwd: &Path,
    user_data: &Path,
    inherited: impl IntoIterator<Item = (String, String)>,
    clients: &Place,
) -> Value {
    let mut env: Map<String, Value> = inherited
        .into_iter()
        .filter(|(key, _)| {
            !NOT_INHERITED
                .iter()
                .any(|name| name.eq_ignore_ascii_case(key))
                && !key.eq_ignore_ascii_case("MOMO_USER_DATA")
        })
        .map(|(key, value)| (key, Value::String(value)))
        .collect();
    let path = |path: &Path| Value::String(path.to_string_lossy().into_owned());
    env.insert("MOMO_CLIENTS".into(), clients.address.clone().into());
    env.insert("MOMO_CLIENTS_TOKEN".into(), clients.token.clone().into());
    env.insert(
        "MOMO_LEFT_BEHIND".into(),
        path(&user_data.join("left-behind-worktrees.json")),
    );
    env.insert("MOMO_USER_DATA".into(), path(user_data));
    json!({
        "generation": generation,
        "binary": path(binary),
        "cwd": path(cwd),
        "env": env,
    })
}

/// Where the app's `momo-core` is (`nativeBinPath("momo-core")`, `src/main/native-bin.ts`): a packaged app's
/// `<resources>/momo-bin/`, a checkout's `.cache/momo-bin/<platform>-<arch>/` beside its `resources` (where
/// `bun run build:native` stages it), with Node's platform and arch names.
pub(crate) fn core_binary(resources: &Path, packaged: bool) -> PathBuf {
    core_binary_for(resources, packaged, node_platform(), node_arch())
}

fn core_binary_for(resources: &Path, packaged: bool, platform: &str, arch: &str) -> PathBuf {
    let file = if platform == "win32" {
        "momo-core.exe"
    } else {
        "momo-core"
    };
    if packaged {
        return resources.join("momo-bin").join(file);
    }
    resources
        .join("..")
        .join(".cache")
        .join("momo-bin")
        .join(format!("{platform}-{arch}"))
        .join(file)
}

/// `process.platform` of this build.
fn node_platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

/// `process.arch` of this build.
fn node_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    }
}

/// Starts in a row that end before the core answered anything, after which no core starts for `REST`.
const MAX_FAILED_STARTS: u32 = 3;
const REST: Duration = Duration::from_secs(30);

/// When a core may start again (`CoreProcess`: `MAX_FAILED_STARTS`, `FAILED_START_REST_MS`): a start is refused while
/// resting; a core that answers resets the count; one that ends (or never ran) without answering counts one, and the
/// third in a row rests the starts for 30 s, so a broken binary is never spawned per request. Only the latest start
/// counts: an older generation's end or answer changes nothing.
#[derive(Debug, Default)]
pub(crate) struct Restarts {
    failed: u32,
    rest_until: Option<Instant>,
    current: Option<(u64, bool)>,
}

impl Restarts {
    /// Whether a core may start at `now`; the refusal's text is main's.
    fn may_start(&self, now: Instant) -> Result<(), String> {
        match self.rest_until {
            Some(until) if now < until => Err(format!(
                "momo-core ended {MAX_FAILED_STARTS} times in a row before answering; it is not started again for {} s",
                REST.as_secs()
            )),
            _ => Ok(()),
        }
    }

    fn starting(&mut self, generation: u64) {
        self.current = Some((generation, false));
    }

    fn answered(&mut self, generation: u64) {
        if let Some((current, answered)) = &mut self.current
            && *current == generation
        {
            *answered = true;
            self.failed = 0;
        }
    }

    /// `generation` ended at `now`: true when this end starts a rest.
    fn ended(&mut self, generation: u64, now: Instant) -> bool {
        let Some((current, answered)) = self.current else {
            return false;
        };
        if current != generation {
            return false;
        }
        self.current = None;
        if answered {
            return false;
        }
        self.failed += 1;
        if self.failed < MAX_FAILED_STARTS {
            return false;
        }
        self.failed = 0;
        self.rest_until = Some(now + REST);
        true
    }
}

/// The restart rule of the cores the shell starts itself (`start_own`).
static OWN_RESTARTS: Mutex<Restarts> = Mutex::new(Restarts {
    failed: 0,
    rest_until: None,
    current: None,
});

fn own_restarts() -> std::sync::MutexGuard<'static, Restarts> {
    OWN_RESTARTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `core_ipc` reached `generation` (its `ipc.start` answered): the core answered.
pub(crate) fn answered(generation: u64) {
    own_restarts().answered(generation);
}

fn own_ended(generation: u64) {
    if own_restarts().ended(generation, Instant::now()) {
        log::log(
            "core.rest",
            json!({ "failedStarts": MAX_FAILED_STARTS, "restMs": REST.as_millis() as u64 }),
        );
    }
    if BOUND
        .compare_exchange(generation, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
        && !stopping()
    {
        // The owner is reporting an end. Never wait on its thread for the next start.
        std::thread::spawn(|| {
            if let Err(err) = ensure_desktop() {
                log::log("desktop.reconnect_failed", json!({"error":err.message}));
            }
        });
    }
}

/// Starts a core without Node: `binary` (the app's `momo-bin/momo-core`, `core_binary`) in `cwd`, for the profile at
/// `user_data`, with the shell's environment. `core_ipc` connects once the owner answers; `reply` gets the owner's
/// answer. The generation it started, or why no start was asked: resting after failed starts (`Restarts`), or no
/// private place for the endpoint.
pub(crate) fn start_own(
    binary: &Path,
    cwd: &Path,
    user_data: &Path,
    reply: owner::Reply,
) -> io::Result<u64> {
    own_restarts()
        .may_start(Instant::now())
        .map_err(io::Error::other)?;
    let clients = place("clients", &std::env::temp_dir())?;
    let generation = NEXT_OWN.fetch_add(1, Ordering::Relaxed);
    own_restarts().starting(generation);
    let params = own_start_params(
        generation,
        binary,
        cwd,
        user_data,
        std::env::vars_os()
            .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?))),
        &clients,
    );
    if let Some(folder) = clients.folder {
        OWN_PLACES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .insert(generation, folder);
    }
    // A start that never ran is an end without an answer, as main's `#start` counts it.
    let reply: owner::Reply = Box::new(move |result| {
        if result.is_err() {
            forget_place(generation);
            own_ended(generation);
        }
        reply(result);
    });
    if !start(&params, reply) {
        forget_place(generation);
        own_ended(generation);
    }
    Ok(generation)
}

/// A native launch has exactly one desktop owner. Hosted launches do not set it.
pub(crate) struct Desktop {
    pub binary: PathBuf,
    pub cwd: PathBuf,
    pub user_data: PathBuf,
    pub bridge: PathBuf,
    pub argv: Vec<String>,
    pub locale: String,
}

static DESKTOP: OnceLock<Desktop> = OnceLock::new();
static STOPPING: AtomicBool = AtomicBool::new(false);
static BOUND: AtomicU64 = AtomicU64::new(0);
// Only entry workers take this lock. The owner, UI and socket reader must remain free to answer.
static BOOT: Mutex<Option<Value>> = Mutex::new(None);

pub(crate) fn configure(desktop: Desktop) -> io::Result<()> {
    DESKTOP
        .set(desktop)
        .map_err(|_| io::Error::other("desktop already configured"))
}

pub(crate) fn native() -> bool {
    DESKTOP.get().is_some()
}

fn stopping() -> bool {
    STOPPING.load(Ordering::Acquire)
        || crate::RUNTIME
            .get()
            .is_some_and(|r| r.quit.lock().expect("quit").approved())
}

pub(crate) fn call(method: &'static str, params: Value) -> Result<Value, WireError> {
    core_ipc::call_method(method, params)
        .and_then(|pending| pending.wait_for(Duration::from_secs(60)))
        .map(Option::unwrap_or_default)
        .map_err(|e| {
            WireError::new(
                e["code"].as_str().unwrap_or("core_exited"),
                e["message"].as_str().unwrap_or("The core did not answer"),
            )
        })
}

/// A broken clients connection must release its pool before the successor starts.
/// The owner ignores a stop for an already ended generation.
pub(crate) fn disconnected(generation: u64) {
    if native() && generation >= OWN_GENERATIONS && !stopping() {
        owner().handle(
            "core.stop",
            &json!({"generation":generation}),
            Box::new(|_| {}),
        );
    }
}

/// Use the same launch gates on a reconnect. A checkout never installs or schedules
/// updates unless it has an explicit test installer, and safe mode keeps Retry available.
fn service_options(
    d: &Desktop,
    packaged: bool,
    safe: bool,
    version: &str,
    get: impl Fn(&str) -> Option<String>,
) -> Value {
    let env = |key: &str| get(key).filter(|s| !s.is_empty());
    let enabled = |key: &str| env(key).as_deref() == Some("1");
    let installer = env("MOMO_TEST_INSTALLER");
    let unattended = packaged && !enabled("MOMO_HEADLESS");
    let scheduled = |flag: &str| {
        if installer.is_some() {
            enabled(flag)
        } else {
            unattended
        }
    };
    let bundle = |name: &str| {
        let root = d.bridge.with_file_name(name);
        if packaged {
            root
        } else {
            root.join(format!("{}-{}", node_platform(), node_arch()))
        }
    };
    let binary = env("MOMO_AI_MEMORY_BIN");
    let download = installer
        .as_ref()
        .and_then(|_| env("MOMO_TEST_DOWNLOAD"))
        .map(
            |url| json!({"url":url,"sha256":env("MOMO_TEST_DOWNLOAD_SHA256").unwrap_or_default()}),
        );
    let tested: Value =
        serde_json::from_str(include_str!("../../../../../src/shared/omp-tested.json"))
            .expect("tested omp");
    let mut opts = json!({
        "platform":node_platform(),"arch":node_arch(),"appVersion":version,"testedOmp":tested["version"],
        "toolsDir":d.user_data.join("tools"),"userData":d.user_data,"cwd":d.cwd,"locale":d.locale,
        "builtinDir":d.bridge.with_file_name("momo-builtin"),"bridgeDir":d.bridge,
        "packaged":packaged,"automatic":!safe && (unattended || installer.is_some()),
        "scheduled":{"omp":scheduled("MOMO_TEST_OMP_UPDATES"),"cli":scheduled("MOMO_TEST_CLI_UPDATES"),
        "ext":scheduled("MOMO_TEST_EXT_UPDATES"),"cliTools":scheduled("MOMO_TEST_CLI_TOOLS")},
        "testInstaller":installer,"testDownload":download,
        "testOmpCompat":if packaged {None} else {env("MOMO_TEST_OMP_COMPAT")},
        "agentDesktopBundle":if packaged {None} else {env("MOMO_TEST_AGENT_DESKTOP_BUNDLE").map(PathBuf::from)}.unwrap_or_else(||bundle("agent-desktop-bin")),
        "bunInstall":env("BUN_INSTALL").map(PathBuf::from).unwrap_or_else(||std::env::home_dir().unwrap_or_default().join(".bun")),
        "agentDir":crate::node_path::omp_agent_dir(),"memoryBundle":bundle("ai-memory-bin"),"memoryAutomatic":!safe && (unattended || binary.is_some()),
        "memoryBinary":binary,"diskAutomatic":unattended,
        "isolated":d.argv.iter().any(|arg|arg=="--user-data-dir" || arg.starts_with("--user-data-dir=")),
        "staticRoot":crate::RUNTIME.get().map(|r|&r.renderer),
    });
    if cfg!(windows) {
        opts["systemRoot"] = json!(env("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()));
        opts["driveCwds"] = Value::Object(
            std::env::vars_os()
                .filter_map(|(k, v)| {
                    let k = k.into_string().ok()?;
                    (k.len() == 3 && k.starts_with('=') && k.ends_with(':') && !v.is_empty())
                        .then(|| (k, json!(v.to_string_lossy())))
                })
                .collect(),
        );
    }
    opts
}

fn bind(d: &Desktop, recovering: bool) -> Result<Value, WireError> {
    use crate::labels::{Lang, text};
    call(
        "prefs.bind",
        json!({"prefsFile":d.user_data.join("prefs.json"),"locale":d.locale}),
    )?;
    call("stock.bind", json!({"bridgeDir":d.bridge}))?;
    call(
        "fs.configure",
        json!({"listLocale":d.locale,"formatEnv":{}}),
    )?;
    let fallback = if d.locale.starts_with("ko") {
        "ko"
    } else {
        "en"
    };
    call(
        "terminal.history",
        json!({"userData":d.user_data,"language":fallback,
        "notices":{"en":text(Lang::En,"terminal.restored"),"ko":text(Lang::Ko,"terminal.restored")}}),
    )?;
    call(
        "gh.authBind",
        json!({"repo":"seuput-inc/momo","install":true}),
    )?;
    let windows = crate::window_create::snapshots();
    let version = crate::RUNTIME
        .get()
        .map(|r| crate::ipc_router::app_version(&r.app_package))
        .unwrap_or_default();
    let safe = crate::LAUNCH
        .get()
        .is_some_and(|l| l.lock().expect("launch protection").safe());
    let mut tools = service_options(
        d,
        crate::RUNTIME.get().is_some_and(|r| r.packaged),
        safe,
        &version,
        |key| std::env::var(key).ok(),
    );
    tools["appUpdate"] = crate::core_shell::update_options();
    let mut result = call(
        "desktop.start",
        json!({"argv":d.argv,"windows":windows,"recovering":recovering,"tools":tools}),
    )?;
    if result["language"].as_str().and_then(Lang::parse).is_none() {
        result["language"] = json!(fallback);
    }
    if recovering {
        // A close during attachment may have reached the new connection before its pool existed.
        for window in windows {
            if !crate::window_create::published(window["win"].as_u64().unwrap_or_default()) {
                call(
                    "desktop.window",
                    json!({"action":"close","win":window["win"]}),
                )?;
            }
        }
        call("desktop.window", json!({"action":"ready"}))?;
        let restored = crate::window_create::snapshots();
        let ids: Vec<_> = restored.iter().map(|w| &w["win"]).collect();
        let cwds = call("pool.windowCwds", json!({"windows":ids}))?;
        for (i, win) in restored.iter().enumerate() {
            if cwds[i] != win["cwd"]
                && crate::window_create::published(ids[i].as_u64().unwrap_or_default())
            {
                return Err(WireError::new(
                    "restore_failed",
                    "The pool lost a desktop project",
                ));
            }
        }
    }
    Ok(result)
}

/// Startup and entry after a loss share a single bind. Only a completely attached
/// generation may trigger automatic recovery. Failed binds never form a restart loop.
pub(crate) fn ensure_desktop() -> Result<Value, WireError> {
    let d = DESKTOP
        .get()
        .ok_or_else(|| WireError::invalid("No native desktop"))?;
    let mut boot = BOOT.lock().expect("desktop boot");
    if stopping() {
        return Err(WireError::new("quitting", "The desktop is quitting"));
    }
    if let Some(value) = boot.as_ref()
        && BOUND.load(Ordering::Acquire) != 0
    {
        return Ok(value.clone());
    }
    let recovering = boot.is_some();
    let (tx, rx) = std::sync::mpsc::channel();
    let generation = start_own(
        &d.binary,
        &d.cwd,
        &d.user_data,
        Box::new(move |answer| {
            let _ = tx.send(answer);
        }),
    )
    .map_err(crate::failed)?;
    let result = (|| {
        let started = rx
            .recv_timeout(Duration::from_secs(60))
            .map_err(crate::failed)?
            .map_err(|(code, message)| WireError::new(&code, message))?;
        let mut value = bind(d, recovering)?;
        value["generation"] = json!(generation);
        value["pid"] = started["pid"].clone();
        {
            let restarts = own_restarts();
            if restarts.current != Some((generation, true)) || stopping() {
                return Err(WireError::new(
                    "core_exited",
                    "The desktop ended during startup",
                ));
            }
            BOUND.store(generation, Ordering::Release);
            *boot = Some(value.clone());
        }
        if recovering {
            log::log(
                "desktop.reconnected",
                json!({"generation":generation,"pid":started["pid"],"windows":crate::window_create::snapshots().len()}),
            );
        }
        Ok(value)
    })();
    if result.is_err() {
        owner().handle(
            "core.abandon",
            &json!({"generation":generation}),
            Box::new(|_| {}),
        );
    }
    result
}

/// The real `momo-core` started without Node (`start_own`) and ended (`end_all`).
#[cfg(test)]
#[path = "cores_native_boot.rs"]
mod native_core_boot;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_services_observe_packaging_safe_mode_and_explicit_test_timers() {
        let inputs = Desktop {
            binary: "momo-core".into(),
            cwd: "project".into(),
            user_data: "profile".into(),
            bridge: "resources/gui-bridge".into(),
            argv: vec![],
            locale: "en".into(),
        };
        let opts = |packaged, safe, flags: &[&str]| {
            service_options(&inputs, packaged, safe, "1.2.3", |name| {
                flags.contains(&name).then(|| "1".into())
            })
        };
        for (packaged, safe, flags, automatic, timers) in [
            (false, false, &[][..], false, false),
            (true, false, &[], true, true),
            (true, true, &[], false, true),
            (true, false, &["MOMO_HEADLESS"], false, false),
        ] {
            let o = opts(packaged, safe, flags);
            assert_eq!(o["automatic"], automatic);
            assert_eq!(o["memoryAutomatic"], automatic);
            assert!(
                o["scheduled"]
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|v| v == timers)
            );
        }
        let test = opts(
            false,
            false,
            &["MOMO_TEST_INSTALLER", "MOMO_TEST_CLI_TOOLS"],
        );
        assert_eq!(test["automatic"], true);
        assert_eq!(
            test["scheduled"],
            json!({"omp":false,"cli":false,"cliTools":true,"ext":false})
        );
    }

    fn clients() -> Place {
        Place {
            address: "/tmp/momo-clients-x/s".into(),
            token: "t0k".into(),
            folder: None,
        }
    }

    #[test]
    fn a_core_the_shell_starts_gets_main_s_environment_without_node() {
        let inherited = [
            ("PATH", "/usr/bin"),
            ("HOME", "/Users/a"),
            ("momo_socket", "/tmp/session.sock"),
            ("MOMO_SESSION_LEASE", "lease"),
            ("MOMO_HUB", "/tmp/old-hub"),
            ("MOMO_HUB_TOKEN", "old"),
            ("MOMO_CLIENTS", "/tmp/old-clients"),
            ("MOMO_USER_DATA", "/elsewhere"),
            ("MOMO_SHELL_TOKEN", "shell"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned()));
        let params = own_start_params(
            OWN_GENERATIONS,
            Path::new("/app/momo-bin/momo-core"),
            Path::new("/"),
            Path::new("/profile"),
            inherited,
            &clients(),
        );
        assert_eq!(
            params,
            json!({
                "generation": OWN_GENERATIONS,
                "binary": "/app/momo-bin/momo-core",
                "cwd": "/",
                "env": {
                    "PATH": "/usr/bin",
                    "HOME": "/Users/a",
                    "MOMO_CLIENTS": "/tmp/momo-clients-x/s",
                    "MOMO_CLIENTS_TOKEN": "t0k",
                    "MOMO_LEFT_BEHIND": Path::new("/profile").join("left-behind-worktrees.json").to_string_lossy(),
                    "MOMO_USER_DATA": "/profile",
                },
            })
        );
        // The same fields `start` reads to hand the endpoint to core_ipc and the owner reads to spawn.
        assert_eq!(params["env"]["MOMO_CLIENTS"], "/tmp/momo-clients-x/s");
        assert_eq!(params["env"]["MOMO_CLIENTS_TOKEN"], "t0k");
    }

    #[test]
    fn the_core_binary_is_where_main_looks_for_it() {
        let resources = Path::new("/app/Contents/Resources");
        assert_eq!(
            core_binary_for(resources, true, "darwin", "arm64"),
            resources.join("momo-bin").join("momo-core")
        );
        assert_eq!(
            core_binary_for(resources, true, "win32", "x64"),
            resources.join("momo-bin").join("momo-core.exe")
        );
        let checkout = Path::new("/src/momo/resources");
        assert_eq!(
            core_binary_for(checkout, false, "darwin", "x64"),
            checkout.join("../.cache/momo-bin/darwin-x64/momo-core")
        );
        assert_eq!(
            core_binary_for(checkout, false, "win32", "arm64"),
            checkout
                .join("..")
                .join(".cache")
                .join("momo-bin")
                .join("win32-arm64")
                .join("momo-core.exe")
        );
        assert_eq!(
            core_binary(checkout, false),
            core_binary_for(checkout, false, node_platform(), node_arch())
        );
    }

    #[test]
    fn three_starts_that_never_answer_rest_the_next_for_30_s() {
        let t0 = Instant::now();
        let mut restarts = Restarts::default();
        assert!(restarts.may_start(t0).is_ok());
        // Two failed starts, then one that answers: the count starts over.
        for generation in [1, 2] {
            restarts.starting(generation);
            assert!(!restarts.ended(generation, t0));
        }
        restarts.starting(3);
        restarts.answered(3);
        assert!(!restarts.ended(3, t0));
        for generation in [4, 5] {
            restarts.starting(generation);
            assert!(!restarts.ended(generation, t0));
        }
        // An older generation's answer or second end changes nothing.
        restarts.answered(4);
        assert!(!restarts.ended(5, t0));
        restarts.starting(6);
        assert!(restarts.ended(6, t0));
        assert_eq!(
            restarts.may_start(t0 + Duration::from_secs(29)),
            Err(
                "momo-core ended 3 times in a row before answering; it is not started again for 30 s"
                    .into()
            )
        );
        assert!(restarts.may_start(t0 + REST).is_ok());
        // The rest reset the count: the next failure is the first of three again.
        restarts.starting(7);
        assert!(!restarts.ended(7, t0 + REST));
        assert!(restarts.may_start(t0 + REST).is_ok());
    }

    #[test]
    fn a_clients_place_is_private_and_new_each_time() {
        let tmp = tempfile::tempdir().unwrap();
        let a = place("clients", tmp.path()).unwrap();
        let b = place("clients", tmp.path()).unwrap();
        assert_ne!(a.address, b.address);
        assert_ne!(a.token, b.token);
        assert_eq!(a.token.len(), 48);
        if cfg!(windows) {
            assert!(a.address.starts_with(r"\\.\pipe\momo-clients-"));
            assert!(a.folder.is_none());
        } else {
            let folder = a.folder.unwrap();
            assert_eq!(Path::new(&a.address), folder.join("s"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o700);
            }
            OWN_PLACES
                .lock()
                .unwrap()
                .get_or_insert_with(HashMap::new)
                .insert(u64::MAX, folder.clone());
            forget_place(u64::MAX);
            assert!(!folder.exists());
        }
    }
}
