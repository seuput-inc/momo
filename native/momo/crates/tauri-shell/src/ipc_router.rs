//! Who serves each page channel of `omp_ipc` (docs/rust-node-removal.md §2, §4), keyed by direction and channel.
//!
//! `ipc_router.json` names the channels the shell serves itself; `crates/core/src/ipc/channels.json` names the
//! channels `momo-core` serves over the shell's direct `client: "shell"` connection (`core_ipc.rs`), and their
//! directions are the policy the shell hands each core in `ipc.start` (`route_core`, at launch: no Node involved);
//! main hands over the channels it still serves (`ipc.routes`, once, right after `hello` and before it opens a
//! window). A page's call goes to exactly one owner: a shell-native channel runs here and never reaches main, even
//! when its handler fails; a core-owned channel goes directly `tauri-shell -> momo-core` (`core_ipc.rs`) and never
//! reaches main (a mutation is never tried a second time on main); a channel main listed goes to main as before;
//! anything else (unknown, the other direction, a call before the handover) is refused. Main's own callers of a
//! shell-routed channel (a paired page's connection, an agent's `momo_app`) reach the same handler through
//! `ipc.call`, after main's permission checks.
//!
//! Moving a channel to the shell: add its handler to `handler`, its name to `ipc_router.json` and delete main's
//! handler in the same change. Moving a channel to the core: add it to `crates/core/src/ipc/mod.rs` and
//! `channels.json` and delete main's handler in the same change. A `send` channel moves only with its ordering against
//! main's sends settled: the page's sends reach main in order, and a native or core one overtakes them.

use crate::core_ipc;
use crate::log::log;
use crate::native_services::diagnostic_logs::FeedbackRead;
use crate::native_services::power;
use crate::registry::Identity;
use crate::{page_dialogs, tray};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{LazyLock, Mutex, OnceLock, PoisonError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Dir {
    Invoke,
    Send,
}

impl Dir {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Invoke => "invoke",
            Self::Send => "send",
        }
    }
}

/// Channels by direction, as `ipc_router.json`, `channels.json` and `ipc.routes` write them (`ipc.routes`: main's).
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Channels {
    invoke: BTreeSet<String>,
    send: BTreeSet<String>,
}

impl Channels {
    fn has(&self, dir: Dir, channel: &str) -> bool {
        match dir {
            Dir::Invoke => self.invoke.contains(channel),
            Dir::Send => self.send.contains(channel),
        }
    }

    fn entries(&self) -> impl Iterator<Item = (Dir, &str)> {
        let invoke = self.invoke.iter().map(|c| (Dir::Invoke, c.as_str()));
        invoke.chain(self.send.iter().map(|c| (Dir::Send, c.as_str())))
    }
}

static NATIVE: LazyLock<Channels> = LazyLock::new(|| {
    serde_json::from_str(include_str!("ipc_router.json"))
        .expect("ipc_router.json is the native channel table")
});
static CORE: LazyLock<Channels> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../core/src/ipc/channels.json"))
        .expect("core/src/ipc/channels.json is the core channel table")
});
static MAIN: OnceLock<Channels> = OnceLock::new();
/// Latest validated list of file basenames waiting for disk space (the core's `disk/full.rs`, passed on by main as
/// `diskFull.state`), with the id of the one notice that says so while it is not empty.
static DISK_FULL: LazyLock<Mutex<DiskFull>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct DiskFull {
    files: Vec<String>,
    notice: Option<u64>,
}

/// What a native handler reads of the running shell.
pub(crate) struct Context<'a> {
    pub(crate) feedback_profile: &'a Path,
    /// `<appPath>/package.json`, which main's `app.getVersion()` read.
    pub(crate) app_package: &'a Path,
    /// What `system:info` read at launch (system_info.rs).
    pub(crate) system_info: &'a crate::system_info::Fixed,
}

/// Who made a call, as the handler sees it. `Page`: the shell's own app page, after the URL, registry and
/// document-generation checks (its window, webContents and document generation). `Main`: a caller main admitted after
/// its own checks (a paired page's grant and quota, an agent's `momo_app` risk): its lane key (`w<wcId>`,
/// `c<connId>`), its window (negative for a paired device's), a paired page's connection and its paired device id.
pub(crate) enum Caller {
    Page(Identity),
    Main {
        key: String,
        window: Option<i64>,
        conn_id: Option<String>,
        device_id: Option<String>,
        schedule_reservation_id: Option<String>,
        native_window: Option<bool>,
    },
}

impl Caller {
    fn describe(&self) -> Value {
        match self {
            Self::Page(Identity {
                win,
                wc,
                generation,
            }) => {
                json!({"window":win,"wcId":wc,"generation":generation})
            }
            Self::Main {
                key,
                window,
                conn_id,
                device_id,
                ..
            } => json!({"key":key,"window":window,"connId":conn_id,"deviceId":device_id}),
        }
    }
}

/// A native handler: its caller and arguments in, its value or a `{code, message}` refusal out. Runs on the blocking
/// pool.
pub(crate) type Handler = fn(&Context, &Caller, &Value) -> Result<Value, Value>;

pub(crate) enum Route {
    Native(Handler),
    Core,
    Main,
    Refused(Value),
}

/// The owner of `channel` called in `dir`.
pub(crate) fn route(dir: Dir, channel: &str) -> Route {
    route_in(&NATIVE, &CORE, MAIN.get(), dir, channel)
}

fn route_in(
    native: &Channels,
    core: &Channels,
    main: Option<&Channels>,
    dir: Dir,
    channel: &str,
) -> Route {
    if native.has(dir, channel)
        && let Some(handler) = handler(channel)
    {
        return Route::Native(handler);
    }
    if core.has(dir, channel) {
        return Route::Core;
    }
    match main {
        Some(main) if main.has(dir, channel) => Route::Main,
        // Electron's own words for a channel nobody handles, which the page saw before.
        Some(_) => Route::Refused(
            json!({"code":"invalid","message":format!("No handler registered for '{channel}' ({})", dir.name())}),
        ),
        None => Route::Refused(
            json!({"code":"denied","message":"main has not handed over its IPC channels"}),
        ),
    }
}

fn handler(channel: &str) -> Option<Handler> {
    Some(match channel {
        "disk-full:get" => |_, _, _| Ok(disk_full_snapshot()),
        "runtime:log-path" => |ctx, _, _| Ok(FeedbackRead::Path.read(ctx.feedback_profile)),
        "runtime:log-tail" => {
            |ctx, _, args| Ok(FeedbackRead::tail(args).read(ctx.feedback_profile))
        }
        "system:info" => {
            |ctx, _, _| Ok(crate::system_info::answer(ctx.app_package, ctx.system_info))
        }
        "updater:version" => |ctx, _, _| Ok(Value::String(app_version(ctx.app_package))),
        // A desktop window starts its tab on its session, so nothing is pending; a paired page reads its own link.
        "session:consume-pending" => |_, _, _| Ok(Value::Null),
        "system:desktop-away" => |_, _, _| Ok(desktop_away()),
        "system:notify-settings" => |_, _, _| open_notify_settings(),
        "system:notify-test" => {
            |_, _, _| Ok(crate::notification_popup::window::notify_test().into())
        }
        // A link on a page, in the default browser (external_open.rs).
        "system:open-external" => |_, _, args| crate::external_open::page_link(args),
        "system:save-dialog" => |_, caller, args| page_dialogs::save_dialog(caller, args),
        "system:open-dialog" => |_, caller, args| page_dialogs::open_dialog(caller, args),
        "system:save-image" => |_, caller, args| page_dialogs::save_image(caller, args),
        // The tray's hover text and the app icon's progress gather every window's pushes (tray.rs).
        "tray:state-push" => |_, caller, args| Ok(tray::state_push(caller, &args[0])),
        "progress:set" => |_, caller, args| Ok(tray::progress_push(caller, &args[0])),
        // A page's error report, written to `gui-runtime.jsonl` through the core (native_sink.rs).
        "runtime:error-report" => {
            |_, caller, args| Ok(crate::native_sink::page_error_report(caller, &args[0]))
        }
        // Settings › Models' "Edit config": the core's models file in the system editor (native_sink.rs).
        "models:config-open" => |_, _, args| crate::native_sink::models_config_open(args),
        // The composer's "Edit on computer": $VISUAL/$EDITOR on a draft file, run outside the core's process group.
        "editor:open-external" => |_, _, args| Ok(crate::external_editor::open(args)),
        _ => return None,
    })
}

/// `system:notify-settings`: opens the OS notification settings pane on the UI thread, trying
/// macOS's newer pane before the legacy one and ignoring errors as main's handler did.
fn open_notify_settings() -> Result<Value, Value> {
    let panes = notify_settings_panes();
    if panes.is_empty() {
        return Ok(Value::Null);
    }
    let (done, waited) = std::sync::mpsc::channel();
    crate::ui::run(move || {
        open_first_external(panes);
        let _ = done.send(());
    });
    let _ = waited.recv();
    Ok(Value::Null)
}

fn notify_settings_panes() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &[
            "x-apple.systempreferences:com.apple.Notifications-Settings.extension",
            // macOS 12 and older name the pane this way.
            "x-apple.systempreferences:com.apple.preference.notifications",
        ]
    }
    #[cfg(windows)]
    {
        &["ms-settings:notifications"]
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        &[]
    }
}

fn open_first_external(panes: &[&str]) {
    let _ = panes
        .iter()
        .find(|pane| crate::external_open::open(pane).is_ok());
}

fn parse_disk_full_files(data: &Value) -> Option<Vec<String>> {
    fn file_name(value: &Value) -> Option<String> {
        let name = value.as_str()?;
        let ok = !name.contains(['/', '\\'])
            && !matches!(name.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':', ..]);
        ok.then(|| name.to_owned())
    }
    if data.as_object()?.len() != 1 {
        return None;
    }
    data["files"]
        .as_array()?
        .iter()
        .map(file_name)
        .collect::<Option<Vec<_>>>()
}

/// Records the validated file basenames from `diskFull.state` so `disk-full:get` answers directly from the shell, and
/// keeps the person's one notice ("Momo couldn't save <what>; it will retry", in the shell's UI language): shown when
/// the first file waits, never again while any still waits, and closed when the last one is on disk. The writers try
/// again by themselves; this only tells.
pub(crate) fn set_disk_full(data: &Value) {
    let Some(files) = parse_disk_full_files(data) else {
        return;
    };
    let mut state = DISK_FULL.lock().unwrap_or_else(PoisonError::into_inner);
    match notice_step(state.notice, &files) {
        NoticeStep::Show => {
            let id = crate::native_sink::native_id();
            state.notice = Some(id);
            let lang = tray::language();
            crate::notification_popup::window::show_native(
                id,
                crate::labels::text(lang, "diskFull.title").to_owned(),
                crate::labels::fill(lang, "diskFull.body", &[("what", &describe_files(&files))]),
            );
        }
        NoticeStep::Close(id) => {
            state.notice = None;
            close_notice(id);
        }
        NoticeStep::Keep => {}
    }
    state.files = files;
}

#[cfg(not(test))]
fn close_notice(id: u64) {
    crate::ui::run(move || crate::native_chrome::notification::close_any(id));
}

#[cfg(test)]
thread_local! {
    static CLOSED_NOTICES: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn close_notice(id: u64) {
    CLOSED_NOTICES.with_borrow_mut(|closed| closed.push(id));
}

#[derive(Debug, PartialEq, Eq)]
enum NoticeStep {
    Show,
    Close(u64),
    Keep,
}

fn notice_step(shown: Option<u64>, files: &[String]) -> NoticeStep {
    match (shown, files.is_empty()) {
        (None, false) => NoticeStep::Show,
        (Some(id), true) => NoticeStep::Close(id),
        _ => NoticeStep::Keep,
    }
}

const NAMES_SHOWN: usize = 3;

/// The files that wait as one phrase: the first few by name, then how many more.
fn describe_files(files: &[String]) -> String {
    let first = files
        .iter()
        .take(NAMES_SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    match files.len().checked_sub(NAMES_SHOWN) {
        Some(more) if more > 0 => format!("{first} +{more}"),
        _ => first,
    }
}

fn disk_full_snapshot() -> Value {
    let files = DISK_FULL
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .files
        .clone();
    json!({ "files": files })
}

fn desktop_away_from(forced: Option<&str>, native: Option<bool>) -> Value {
    match forced {
        Some("0") => Value::Bool(false),
        Some("1") => Value::Bool(true),
        _ => native.map_or(Value::Null, Value::Bool),
    }
}

fn desktop_away() -> Value {
    let forced = std::env::var("MOMO_TEST_DESKTOP_AWAY").ok();
    desktop_away_from(forced.as_deref(), power::desktop_away())
}

/// Main's `appVersion()`: `package.json`'s `version` when it is a string, else `0.0.0` (its `readPackage`).
pub(crate) fn app_version(package: &Path) -> String {
    std::fs::read(package)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value.get("version")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| "0.0.0".into())
}

/// Runs a native handler for `caller`; a refusal is logged with the caller, since no page console shows it.
pub(crate) fn run(
    handler: Handler,
    ctx: &Context,
    caller: &Caller,
    channel: &str,
    args: &Value,
) -> Result<Value, Value> {
    let result = handler(ctx, caller, args);
    if let Err(error) = &result {
        let caller = caller.describe();
        log(
            "ipc.native.failed",
            json!({"channel":channel,"caller":caller,"error":error}),
        );
    }
    result
}

/// A core-owned IPC call already enqueued onto `core_ipc` in arrival order.
pub(crate) struct PendingCoreCall {
    caller: Value,
    channel: String,
    pending: Result<core_ipc::PendingCall, Value>,
}

impl PendingCoreCall {
    pub(crate) fn wait(self) -> Result<Option<Value>, Value> {
        let result = match self.pending {
            Ok(pending) => pending.wait(),
            Err(error) => Err(error),
        };
        if let Err(error) = &result {
            log(
                "ipc.core.failed",
                json!({"channel":self.channel,"caller":self.caller,"error":error}),
            );
        }
        result
    }
}

/// Enqueues a core-owned channel call synchronously onto `core_ipc` so arrival order is preserved
/// before any blocking wait is handed off to a worker thread.
pub(crate) fn start_core_call(
    caller: &Caller,
    dir: Dir,
    channel: &str,
    args: &Value,
) -> PendingCoreCall {
    start_core_call_with(caller, dir, channel, args, core_ipc::start_call)
}

fn start_core_call_with(
    caller: &Caller,
    dir: Dir,
    channel: &str,
    args: &Value,
    enqueue: impl FnOnce(&Caller, Dir, &str, &Value) -> Result<core_ipc::PendingCall, Value>,
) -> PendingCoreCall {
    PendingCoreCall {
        caller: caller.describe(),
        channel: channel.to_owned(),
        pending: enqueue(caller, dir, channel, args),
    }
}

/// Shapes an invoke answer for `omp_ipc` / `ipc.call`: `Some(v)` carries `{"value": v}`, `None` omits `"value"` so JS
/// receives `undefined`.
pub(crate) fn wrap_answer(value: Option<Value>) -> Value {
    match value {
        Some(value) => Value::from_iter([("value", value)]),
        None => json!({}),
    }
}

/// `ipc.routes {invoke, send}`: the channels main serves, handed over once. Refused when main names a native or core
/// channel (two owners) or hands over a second time.
pub(crate) fn hand_over(params: &Value) -> Result<(), String> {
    hand_over_to(&MAIN, &NATIVE, &CORE, params)
}

/// The policy `momo-core`'s `ipc.start` checks its served channels against (`IPC_POLICY`'s `dir` for each of them,
/// `crates/core/src/ipc/mod.rs` `table_of`): `channels.json`'s directions. `ipc-policy.test.ts` holds `channels.json`
/// to `IPC_POLICY`, so the shell needs nothing of main's to start a core's routes.
fn core_policy(core: &Channels) -> Value {
    core.entries()
        .map(|(dir, channel)| (channel.to_owned(), json!({ "dir": dir.name() })))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Sets `core_ipc`'s policy (the core channels' directions) and `<userData>` for every core this run starts. Once, at
/// launch, before any `core.start`.
pub(crate) fn route_core(user_data: &Path) {
    core_ipc::set_policy(core_policy(&CORE), user_data);
}

fn hand_over_to(
    slot: &OnceLock<Channels>,
    native: &Channels,
    core: &Channels,
    params: &Value,
) -> Result<(), String> {
    let main = Channels::deserialize(params).map_err(|error| error.to_string())?;
    let both: Vec<&str> = main
        .entries()
        .filter(|(_, channel)| {
            native.has(Dir::Invoke, channel)
                || native.has(Dir::Send, channel)
                || core.has(Dir::Invoke, channel)
                || core.has(Dir::Send, channel)
        })
        .map(|(_, channel)| channel)
        .collect();
    if !both.is_empty() {
        return Err(format!("main and the shell both serve {}", both.join(", ")));
    }
    slot.set(main)
        .map_err(|_| "main already handed over its IPC channels".to_owned())
}

/// A main-delegated `ipc.call` validated and, for `Route::Core`, already enqueued synchronously on
/// the host receive thread in arrival order so only response waiting runs on `spawn_blocking`.
pub(crate) enum StartedMainCall {
    Native {
        handler: Handler,
        caller: Caller,
        channel: String,
    },
    Core(PendingCoreCall),
}

/// `ipc.call {channel, dir, args, caller: {key, window, connId, deviceId?}}` from main: validates
/// synchronously on the host receive thread and, for core-owned channels, enqueues onto `core_ipc`
/// in arrival order before offloading response waiting to `spawn_blocking`.
pub(crate) fn start_from_main(params: &Value) -> Result<StartedMainCall, Value> {
    start_from_main_with(params, core_ipc::start_call)
}

pub(crate) fn start_from_main_with(
    params: &Value,
    enqueue_core: impl FnOnce(&Caller, Dir, &str, &Value) -> Result<core_ipc::PendingCall, Value>,
) -> Result<StartedMainCall, Value> {
    let invalid = |message: &str| json!({"code":"invalid","message":message});
    let channel = params["channel"]
        .as_str()
        .ok_or_else(|| invalid("missing channel"))?;
    let dir =
        Dir::deserialize(&params["dir"]).map_err(|_| invalid("dir must be invoke or send"))?;
    let caller = &params["caller"];
    let key = caller["key"]
        .as_str()
        .ok_or_else(|| invalid("missing caller key"))?;
    let caller = Caller::Main {
        key: key.to_owned(),
        window: caller["window"].as_i64(),
        conn_id: caller["connId"].as_str().map(str::to_owned),
        device_id: caller["deviceId"].as_str().map(str::to_owned),
        schedule_reservation_id: caller["scheduleReservationId"].as_str().map(str::to_owned),
        native_window: caller["nativeWindow"].as_bool(),
    };
    match route(dir, channel) {
        Route::Native(handler) => Ok(StartedMainCall::Native {
            handler,
            caller,
            channel: channel.to_owned(),
        }),
        Route::Core => Ok(StartedMainCall::Core(start_core_call_with(
            &caller,
            dir,
            channel,
            &params["args"],
            enqueue_core,
        ))),
        Route::Main | Route::Refused(_) => Err(invalid(&format!(
            "'{channel}' ({}) is not the shell's",
            dir.name()
        ))),
    }
}

/// The shell-routed channels (shell-native + core-owned) for `hello`'s facts (`nativeIpc`), so main registers them for
/// its own callers and nowhere else.
pub(crate) fn native_facts() -> Value {
    NATIVE
        .entries()
        .chain(CORE.entries())
        .map(|(dir, channel)| json!({"channel":channel,"dir":dir.name()}))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn channels(invoke: &[&str], send: &[&str]) -> Channels {
        Channels {
            invoke: invoke.iter().map(|c| (*c).to_owned()).collect(),
            send: send.iter().map(|c| (*c).to_owned()).collect(),
        }
    }

    #[test]
    fn every_native_channel_has_its_handler_and_is_disjoint_from_core() {
        for (_, channel) in NATIVE.entries() {
            assert!(
                handler(channel).is_some(),
                "{channel} is listed but has no handler"
            );
            assert!(
                !CORE.has(Dir::Invoke, channel) && !CORE.has(Dir::Send, channel),
                "{channel} is listed in both ipc_router.json and core/src/ipc/channels.json"
            );
        }
    }

    #[test]
    fn one_owner_per_direction_and_channel() {
        let native = channels(&["runtime:log-path"], &[]);
        let core = channels(&["draft-pictures:read"], &["core:ping"]);
        let main = channels(&["prefs:get"], &["app:quit"]);
        let owner = |main: Option<&Channels>, dir, channel| match route_in(
            &native, &core, main, dir, channel,
        ) {
            Route::Native(_) => "native".to_owned(),
            Route::Core => "core".to_owned(),
            Route::Main => "main".to_owned(),
            Route::Refused(error) => error["message"].as_str().unwrap().to_owned(),
        };
        assert_eq!(
            owner(Some(&main), Dir::Invoke, "runtime:log-path"),
            "native"
        );
        // Native and core channels route before main handed over: neither goes through main.
        assert_eq!(owner(None, Dir::Invoke, "runtime:log-path"), "native");
        assert_eq!(owner(None, Dir::Invoke, "draft-pictures:read"), "core");
        assert_eq!(
            owner(Some(&main), Dir::Invoke, "draft-pictures:read"),
            "core"
        );
        assert_eq!(owner(Some(&main), Dir::Send, "core:ping"), "core");
        assert_eq!(
            owner(Some(&main), Dir::Send, "draft-pictures:read"),
            "No handler registered for 'draft-pictures:read' (send)"
        );
        assert_eq!(owner(Some(&main), Dir::Invoke, "prefs:get"), "main");
        assert_eq!(owner(Some(&main), Dir::Send, "app:quit"), "main");
        assert_eq!(
            owner(Some(&main), Dir::Send, "runtime:log-path"),
            "No handler registered for 'runtime:log-path' (send)"
        );
        assert_eq!(
            owner(Some(&main), Dir::Invoke, "app:quit"),
            "No handler registered for 'app:quit' (invoke)"
        );
        assert_eq!(
            owner(Some(&main), Dir::Invoke, "nobody:serves"),
            "No handler registered for 'nobody:serves' (invoke)"
        );
        assert_eq!(
            owner(None, Dir::Invoke, "prefs:get"),
            "main has not handed over its IPC channels"
        );
    }

    #[test]
    fn a_listed_channel_without_handler_is_refused_not_sent_to_main() {
        let native = channels(&["no:handler"], &[]);
        let core = channels(&[], &[]);
        let main = channels(&["no:handler"], &[]);
        assert!(matches!(
            route_in(&native, &core, Some(&main), Dir::Invoke, "no:handler"),
            Route::Main
        ));
        assert!(matches!(
            route_in(
                &native,
                &core,
                Some(&channels(&[], &[])),
                Dir::Invoke,
                "no:handler"
            ),
            Route::Refused(_)
        ));
    }

    #[test]
    fn hand_over_refuses_two_owners_and_a_second_hand_over() {
        let native = channels(&["runtime:log-path"], &[]);
        let core = channels(&["draft-pictures:read"], &[]);
        let slot = OnceLock::new();
        let clash = json!({"invoke": [], "send": ["runtime:log-path"]});
        assert_eq!(
            hand_over_to(&slot, &native, &core, &clash),
            Err("main and the shell both serve runtime:log-path".into())
        );
        let core_clash = json!({"invoke": ["draft-pictures:read"], "send": []});
        assert_eq!(
            hand_over_to(&slot, &native, &core, &core_clash),
            Err("main and the shell both serve draft-pictures:read".into())
        );
        assert!(hand_over_to(&slot, &native, &core, &json!({"invoke": ["prefs:get"]})).is_err());
        assert!(slot.get().is_none());
        // Main hands over channels only: the core's policy is the shell's own (`route_core`).
        assert!(
            hand_over_to(
                &slot,
                &native,
                &core,
                &json!({"invoke": ["prefs:get"], "send": [], "policy": {}}),
            )
            .is_err()
        );
        hand_over_to(
            &slot,
            &native,
            &core,
            &json!({"invoke": ["prefs:get"], "send": []}),
        )
        .unwrap();
        assert_eq!(
            hand_over_to(&slot, &native, &core, &json!({"invoke": [], "send": []})),
            Err("main already handed over its IPC channels".into())
        );
        assert!(slot.get().unwrap().has(Dir::Invoke, "prefs:get"));
    }

    #[test]
    fn the_core_policy_is_channels_json_by_direction() {
        let core = channels(&["draft-pictures:read"], &["app:quit"]);
        assert_eq!(
            core_policy(&core),
            json!({"draft-pictures:read": {"dir": "invoke"}, "app:quit": {"dir": "send"}})
        );
        // The real table: every channel the core serves, each with its one direction.
        let policy = core_policy(&CORE);
        let policy = policy.as_object().unwrap();
        assert_eq!(policy.len(), CORE.invoke.len() + CORE.send.len());
        for (dir, channel) in CORE.entries() {
            assert_eq!(policy[channel]["dir"], dir.name(), "{channel}");
        }
    }

    #[test]
    fn wrap_answer_preserves_undefined_vs_null() {
        assert_eq!(wrap_answer(None), json!({}));
        assert_eq!(wrap_answer(Some(Value::Null)), json!({"value": null}));
        assert_eq!(wrap_answer(Some(json!(42))), json!({"value": 42}));
    }

    #[test]
    fn disk_full_snapshot_validates_basenames_and_updates_snapshot() {
        assert_eq!(
            parse_disk_full_files(&json!({"files": ["prefs.json", "journal.json"]})),
            Some(vec!["prefs.json".into(), "journal.json".into()])
        );
        assert_eq!(
            parse_disk_full_files(&json!({"files": []})),
            Some(Vec::new())
        );
        for bad in [
            json!({"files": ["a/b"]}),
            json!({"files": ["a\\b"]}),
            json!({"files": ["C:x"]}),
            json!({"files": ["ok"], "extra": 1}),
            json!({"files": [123]}),
        ] {
            assert_eq!(parse_disk_full_files(&bad), None, "{bad}");
        }
        let ((), shown) = crate::notification_popup::window::with_test_capture(None, || {
            set_disk_full(&json!({"files": ["prefs.json"]}));
            assert_eq!(disk_full_snapshot(), json!({"files": ["prefs.json"]}));
            // Invalid payload leaves the last valid snapshot untouched.
            set_disk_full(&json!({"files": ["../escape"]}));
            assert_eq!(disk_full_snapshot(), json!({"files": ["prefs.json"]}));
            set_disk_full(&json!({"files": ["prefs.json", "journal.json"]}));
            set_disk_full(&json!({"files": []}));
            assert_eq!(disk_full_snapshot(), json!({"files": []}));
        });
        // One notice for the whole stretch, naming the files that waited first, closed once they are all saved.
        assert_eq!(shown.len(), 1);
        assert!(shown[0].body.contains("prefs.json"), "{}", shown[0].body);
        assert_eq!(CLOSED_NOTICES.take(), [shown[0].id]);
    }

    #[test]
    fn the_disk_full_notice_shows_on_the_first_file_and_closes_on_the_last() {
        let names = |n: usize| (0..n).map(|i| format!("f{i}")).collect::<Vec<_>>();
        assert_eq!(notice_step(None, &names(1)), NoticeStep::Show);
        assert_eq!(notice_step(Some(7), &names(2)), NoticeStep::Keep);
        assert_eq!(notice_step(Some(7), &[]), NoticeStep::Close(7));
        assert_eq!(notice_step(None, &[]), NoticeStep::Keep);
        assert_eq!(describe_files(&names(1)), "f0");
        assert_eq!(describe_files(&names(3)), "f0, f1, f2");
        assert_eq!(describe_files(&names(5)), "f0, f1, f2 +2");
    }

    #[test]
    fn desktop_away_respects_test_override_and_falls_back_to_native() {
        assert_eq!(desktop_away_from(Some("0"), Some(true)), json!(false));
        assert_eq!(desktop_away_from(Some("1"), Some(false)), json!(true));
        assert_eq!(desktop_away_from(Some("other"), Some(true)), json!(true));
        assert_eq!(desktop_away_from(None, Some(false)), json!(false));
        assert_eq!(desktop_away_from(None, None), Value::Null);
    }

    #[test]
    fn app_version_reads_package_json_as_main_did() {
        let dir = tempdir().unwrap();
        let package = dir.path().join("package.json");
        assert_eq!(app_version(&package), "0.0.0");
        for (text, version) in [
            (r#"{"name":"momo","version":"0.141.2"}"#, "0.141.2"),
            (r#"{"version":141}"#, "0.0.0"),
            ("null", "0.0.0"),
            ("{", "0.0.0"),
            ("\u{feff}{\"version\":\"1.0.0\"}", "0.0.0"),
        ] {
            std::fs::write(&package, text).unwrap();
            assert_eq!(app_version(&package), version, "{text}");
        }
    }

    #[test]
    fn notify_settings_panes_are_valid_external_urls() {
        for pane in notify_settings_panes() {
            assert_eq!(crate::shell_args::validate_external_url(pane), Ok(*pane));
        }
    }
}
