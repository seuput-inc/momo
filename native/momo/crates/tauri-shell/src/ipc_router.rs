//! Who serves each page channel of `omp_ipc` (docs/rust-node-removal.md §2, §4), keyed by direction and channel.
//!
//! `ipc_router.json` names the channels the shell serves itself; `crates/core/src/ipc/channels.json` names the
//! channels `momo-core` serves over the shell's direct `client: "shell"` connection (`core_ipc.rs`), and their
//! directions are the policy the shell hands each core in `ipc.start`. A page call has exactly one
//! owner. Unknown channels and calls in the wrong direction are refused. The web router checks
//! the device grants before the core requests a shell handler through `ipc.paired`.
//!
//! Moving a channel to the shell: add its handler to `handler`, its name to `ipc_router.json` and delete main's
//! handler in the same change. Moving a channel to the core: add it to `crates/core/src/ipc/mod.rs` and
//! `channels.json` and delete main's handler in the same change. A `send` channel moves only with its ordering against
//! other sends settled.

use crate::core_ipc;
use crate::log::log;
use crate::native_services::diagnostic_logs::FeedbackRead;
use crate::registry::Identity;
use crate::relock::Relock;
use crate::{page_dialogs, tray};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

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

/// Validated file basenames waiting for disk space, from the core's diskFull.state.
static DISK_FULL: Mutex<Vec<String>> = Mutex::new(Vec::new());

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
    pub(crate) fn page(&self) -> Option<&Identity> {
        match self {
            Self::Page(identity) => Some(identity),
            Self::Main { .. } => None,
        }
    }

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
    Refused(Value),
}

/// The owner of `channel` called in `dir`.
pub(crate) fn route(dir: Dir, channel: &str) -> Route {
    route_in(&NATIVE, &CORE, dir, channel)
}

fn route_in(native: &Channels, core: &Channels, dir: Dir, channel: &str) -> Route {
    if native.has(dir, channel)
        && let Some(handler) = handler(channel)
    {
        return Route::Native(handler);
    }
    if core.has(dir, channel) {
        return Route::Core;
    }
    Route::Refused(
        json!({"code":"invalid","message":format!("No handler registered for '{channel}' ({})", dir.name())}),
    )
}

/// A paired browser can reach only this explicit subset of native handlers.
/// In particular it cannot obtain a desktop identity, dialogs or tray access.
static PAIRED: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../core/src/ipc/paired-shell.json"))
        .expect("paired shell channels")
});

pub(crate) fn paired(_: &str, request: &Value) -> Result<Value, crate::wire::WireError> {
    paired_in(&crate::ipc_context(), request)
}

fn paired_in(ctx: &Context, request: &Value) -> Result<Value, crate::wire::WireError> {
    use crate::wire::WireError;
    let invalid = || WireError::invalid("Invalid paired shell request");
    let channel = request["channel"].as_str().ok_or_else(invalid)?;
    let dir: Dir = serde_json::from_value(request["dir"].clone()).map_err(|_| invalid())?;
    if PAIRED[channel] != dir.name() {
        return Err(invalid());
    }
    let Route::Native(handler) = route(dir, channel) else {
        return Err(invalid());
    };
    let source = &request["caller"];
    let window = source["window"]
        .as_i64()
        .filter(|id| *id < 0)
        .ok_or_else(invalid)?;
    let id = |key: &str| {
        source[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(invalid)
    };
    let conn = id("connId")?;
    let caller = Caller::Main {
        key: format!("c{conn}"),
        window: Some(window),
        conn_id: Some(conn),
        device_id: Some(id("deviceId")?),
        schedule_reservation_id: None,
        native_window: Some(false),
    };
    if !request["args"].is_array() {
        return Err(invalid());
    }
    run(handler, ctx, &caller, channel, &request["args"]).map_err(|e| {
        WireError::new(
            e["code"].as_str().unwrap_or("failed"),
            e["message"].as_str().unwrap_or("Shell request failed"),
        )
    })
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
        // The composer's "Edit on computer": $VISUAL/$EDITOR on a draft file, run outside the core's process group.
        "editor:open-external" => |_, _, args| Ok(crate::external_editor::open(args)),
        "preview:vault" => |_, caller, args| crate::preview::vault::manage(caller, args),
        _ => return None,
    })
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

/// Keep a snapshot for windows that mount after the last disk-full change.
pub(crate) fn set_disk_full(data: &Value) -> bool {
    let Some(files) = parse_disk_full_files(data) else {
        log("diskFull.invalid", json!({}));
        return false;
    };
    *DISK_FULL.relock() = files;
    true
}

fn disk_full_snapshot() -> Value {
    let files = DISK_FULL.relock().clone();
    json!({ "files": files })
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
    /// The core's answer, as it came: a refusal is logged (`failure_line`), never changed.
    pub(crate) async fn wait(self) -> Result<Option<Value>, Value> {
        let result = match self.pending {
            Ok(pending) => pending.wait().await,
            Err(error) => Err(error),
        };
        if let Err(error) = &result {
            let line = failure_line(
                &self.channel,
                &self.caller,
                error,
                &mut OFFLINE.relock(),
                Instant::now(),
            );
            if let Some((event, fields)) = line {
                log(event, fields);
            }
        }
        result
    }
}

/// The code a paired computer that is not connected answers with. A port that carried the refusal (`port_error`)
/// keeps it at the start of the message, `[remote_offline] Studio is offline`.
const OFFLINE_CODE: &str = "remote_offline";

/// A refusal because a paired computer is offline: the page already shows it so, and it reconnects by itself.
fn expected_offline(error: &Value) -> bool {
    error["code"] == OFFLINE_CODE
        || error["message"]
            .as_str()
            .and_then(|message| message.strip_prefix('['))
            .and_then(|message| message.strip_prefix(OFFLINE_CODE))
            .is_some_and(|rest| rest.starts_with("] "))
}

/// How often expected offline refusals are written down.
const OFFLINE_REPORT: Duration = Duration::from_secs(60);

/// Offline refusals since the last `ipc.core.offline` line, by channel.
#[derive(Debug, Default)]
struct OfflineTally {
    since: Option<Instant>,
    counts: BTreeMap<String, u64>,
}

impl OfflineTally {
    /// Counts one on `channel`; the line to write when a minute passed since the last (the first is written at once):
    /// `{count, channels: {channel: count}, sinceMs}` with what came since, `sinceMs` null for the first.
    fn note(&mut self, channel: &str, now: Instant) -> Option<Value> {
        *self.counts.entry(channel.to_owned()).or_default() += 1;
        if self
            .since
            .is_some_and(|since| now.saturating_duration_since(since) < OFFLINE_REPORT)
        {
            return None;
        }
        let since_ms = self.since.map(|since| {
            u64::try_from(now.saturating_duration_since(since).as_millis()).unwrap_or(u64::MAX)
        });
        self.since = Some(now);
        let channels = std::mem::take(&mut self.counts);
        let count: u64 = channels.values().sum();
        Some(json!({"count": count, "channels": channels, "sinceMs": since_ms}))
    }
}

static OFFLINE: Mutex<OfflineTally> = Mutex::new(OfflineTally {
    since: None,
    counts: BTreeMap::new(),
});

/// What a core call's refusal writes in the log: `ipc.core.failed {channel, caller, error}`, or for a paired computer
/// that is offline (`expected_offline`, three quarters of those lines on a Windows PC over 18 days, which buried the
/// real failures) a count in `ipc.core.offline` (`OfflineTally`), mostly nothing.
fn failure_line(
    channel: &str,
    caller: &Value,
    error: &Value,
    offline: &mut OfflineTally,
    now: Instant,
) -> Option<(&'static str, Value)> {
    if expected_offline(error) {
        return offline
            .note(channel, now)
            .map(|fields| ("ipc.core.offline", fields));
    }
    Some((
        "ipc.core.failed",
        json!({"channel":channel,"caller":caller,"error":error}),
    ))
}

/// Enqueues a core-owned channel call synchronously onto `core_ipc` so arrival order is preserved
/// before the reply is awaited.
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

/// The shell-routed channels (shell-native + core-owned) for `hello`'s facts (`nativeIpc`), so main registers them for
/// its own callers and nowhere else.
pub(crate) fn native_facts() -> Value {
    NATIVE
        .entries()
        // No main, core, agent or web route for desktop password entry.
        .filter(|(_, channel)| *channel != "preview:vault")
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
    fn vault_is_a_desktop_document_invoke_only() {
        let channel = "preview:vault";
        assert!(matches!(route(Dir::Invoke, channel), Route::Native(_)));
        assert!(matches!(route(Dir::Send, channel), Route::Refused(_)));
        assert!(PAIRED.get(channel).is_none());
        assert!(!native_facts().to_string().contains(channel));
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
    fn paired_shell_accepts_only_native_routes_and_never_a_desktop_window() {
        let dir = tempdir().unwrap();
        let package = dir.path().join("package.json");
        std::fs::write(&package, r#"{"version":"1.2.3"}"#).unwrap();
        let ctx = Context {
            feedback_profile: dir.path(),
            app_package: &package,
            system_info: &crate::system_info::Fixed::from_facts(&Value::Null),
        };
        for (channel, direction) in PAIRED.as_object().unwrap() {
            let dir: Dir = serde_json::from_value(direction.clone()).unwrap();
            assert!(matches!(route(dir, channel), Route::Native(_)));
        }
        let mut frame = json!({"channel":"system:open-dialog","dir":"invoke","args":[],
            "caller":{"window":-1,"connId":"conn","deviceId":"phone"}});
        assert!(paired_in(&ctx, &frame).is_err());
        frame["channel"] = json!("runtime:error-report");
        assert!(paired_in(&ctx, &frame).is_err());
        frame["channel"] = json!("system:info");
        assert_eq!(paired_in(&ctx, &frame).unwrap()["appVersion"], "1.2.3");
        frame["caller"]["window"] = json!(1);
        assert!(paired_in(&ctx, &frame).is_err());
    }

    #[test]
    fn only_native_or_core_can_serve_pages() {
        let native = channels(&["runtime:log-path", "no:handler"], &[]);
        let core = channels(&["draft-pictures:read"], &["core:ping"]);
        let owner = |dir, channel| route_in(&native, &core, dir, channel);
        assert!(matches!(
            owner(Dir::Invoke, "runtime:log-path"),
            Route::Native(_)
        ));
        assert!(matches!(
            owner(Dir::Invoke, "draft-pictures:read"),
            Route::Core
        ));
        assert!(matches!(owner(Dir::Send, "core:ping"), Route::Core));
        for (dir, channel) in [
            (Dir::Invoke, "no:handler"),
            (Dir::Send, "draft-pictures:read"),
            (Dir::Invoke, "unknown"),
            (Dir::Invoke, "core:ping"),
        ] {
            assert!(matches!(owner(dir, channel), Route::Refused(_)));
        }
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
    fn home_repo_requests_are_core_invokes_and_changes_are_push_only() {
        let policy = core_policy(&CORE);
        for channel in ["home-repo:read", "home-repo:manage", "home-repo:save"] {
            assert_eq!(policy[channel]["dir"], "invoke");
            assert!(matches!(route(Dir::Invoke, channel), Route::Core));
            assert!(matches!(route(Dir::Send, channel), Route::Refused(_)));
        }
        assert!(policy.get("home-repo:changed").is_none());
        for dir in [Dir::Invoke, Dir::Send] {
            assert!(matches!(route(dir, "home-repo:changed"), Route::Refused(_)));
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
            json!(null),
            json!({}),
            json!({"files":"a"}),
            json!({"files": ["a/b"]}),
            json!({"files": ["a\\b"]}),
            json!({"files": ["C:x"]}),
            json!({"files": ["ok"], "extra": 1}),
            json!({"files": [123]}),
        ] {
            assert_eq!(parse_disk_full_files(&bad), None, "{bad}");
        }
        set_disk_full(&json!({"files": ["prefs.json"]}));
        assert_eq!(disk_full_snapshot(), json!({"files": ["prefs.json"]}));
        // Invalid payload leaves the last valid snapshot untouched.
        assert!(!set_disk_full(&json!({"files": ["../escape"]})));
        assert_eq!(disk_full_snapshot(), json!({"files": ["prefs.json"]}));
        let next = json!({"files": ["z.json", "a.json", "z.json"]});
        assert!(set_disk_full(&next));
        assert_eq!(disk_full_snapshot(), next);
        set_disk_full(&json!({"files": []}));
        assert_eq!(disk_full_snapshot(), json!({"files": []}));
    }

    #[test]
    fn an_offline_paired_computer_s_refusals_are_counted_not_logged_as_failures() {
        // The shapes a Windows PC logged as `ipc.core.failed`, three quarters of them.
        let offline = [
            json!({"code": "remote_offline", "message": "Desktop is offline"}),
            json!({"code": "port_error", "message": "[remote_offline] Laptop is offline"}),
            json!({"code": "remote_offline", "message": "Studio went offline"}),
        ];
        for error in &offline {
            assert!(expected_offline(error), "{error}");
        }
        for error in [
            json!({"code": "remote_timeout", "message": "[remote_timeout] host.bots.itemsV2 timed out after 30000 ms"}),
            json!({"code": "core_exited", "message": "momo-core ended"}),
            json!({"code": "port_error", "message": "Item feed read was superseded"}),
            json!({"code": "port_error", "message": "[remote_offline_x] y"}),
            json!({"code": "port_error", "message": "remote_offline] y"}),
            json!("remote_offline"),
        ] {
            assert!(!expected_offline(&error), "{error}");
        }
        let mut tally = OfflineTally::default();
        let t0 = Instant::now();
        let caller = json!({"window": 1});
        let line = |channel: &str, error: &Value, tally: &mut OfflineTally, at: Duration| {
            failure_line(channel, &caller, error, tally, t0 + at)
        };
        // The first is written at once; the rest of that minute is only counted.
        assert_eq!(
            line("sessions:targets", &offline[1], &mut tally, Duration::ZERO),
            Some((
                "ipc.core.offline",
                json!({"count": 1, "channels": {"sessions:targets": 1}, "sinceMs": null})
            ))
        );
        for (channel, error) in [
            ("remote:accounts", &offline[0]),
            ("sessions:targets", &offline[1]),
            ("sessions:list", &offline[2]),
        ] {
            assert_eq!(
                line(channel, error, &mut tally, Duration::from_secs(30)),
                None
            );
        }
        // A real failure meanwhile is still a line of its own.
        let failed = json!({"code": "core_exited", "message": "momo-core ended"});
        assert_eq!(
            line(
                "sessions:list",
                &failed,
                &mut tally,
                Duration::from_secs(31)
            ),
            Some((
                "ipc.core.failed",
                json!({"channel": "sessions:list", "caller": caller, "error": failed})
            ))
        );
        assert_eq!(
            line("sessions:list", &offline[0], &mut tally, OFFLINE_REPORT),
            Some((
                "ipc.core.offline",
                json!({
                    "count": 4,
                    "channels": {"remote:accounts": 1, "sessions:list": 2, "sessions:targets": 1},
                    "sinceMs": 60_000,
                })
            ))
        );
        assert_eq!(
            line(
                "sessions:list",
                &offline[0],
                &mut tally,
                OFFLINE_REPORT + Duration::from_secs(1)
            ),
            None
        );
    }

    #[tokio::test]
    async fn a_refusal_reaches_the_caller_unchanged_whether_logged_or_counted() {
        let caller = Caller::Main {
            key: "c1".into(),
            window: Some(-1),
            conn_id: Some("1".into()),
            device_id: Some("phone".into()),
            schedule_reservation_id: None,
            native_window: Some(false),
        };
        for error in [
            json!({"code": "port_error", "message": "[remote_offline] Laptop is offline"}),
            json!({"code": "core_exited", "message": "momo-core ended"}),
        ] {
            let refused = error.clone();
            let pending = start_core_call_with(
                &caller,
                Dir::Invoke,
                "sessions:targets",
                &json!([]),
                move |_, _, _, _| Err(refused),
            );
            assert_eq!(pending.wait().await, Err(error));
        }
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
}
