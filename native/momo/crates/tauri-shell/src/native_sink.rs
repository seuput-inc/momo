//! Dispatch shell events and requests to native services.
use crate::log;
use crate::wire::WireError;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

pub(crate) fn emit(name: &str, data: Value) {
    if let Some(handler) = ROUTES.event(name) {
        handler(data);
    }
}

/// A request's answer handler: runs once with the answer (or `gone`). Answers to the shell's requests are JSON only.
pub(crate) type Answer = Box<dyn FnOnce(Result<Value, WireError>) + Send>;

#[cfg(test)]
struct EventSink {
    event: fn(&str, Value),
}
struct RequestSink {
    request: fn(&str, Value, Option<&[u8]>, Answer) -> u64,
    request_blocking: fn(&str, Value, Duration) -> Result<Value, WireError>,
    #[cfg(test)]
    cancel_request: fn(u64),
}
const UNSUPPORTED: RequestSink = RequestSink {
    request: |method, _, _, answer| {
        answer(Err(crate::unsupported(method)));
        0
    },
    request_blocking: |method, _, _| Err(crate::unsupported(method)),
    #[cfg(test)]
    cancel_request: |_| {},
};
pub(crate) fn request(
    method: &str,
    params: Value,
    bin: Option<&[u8]>,
    callback: impl FnOnce(Result<Value, WireError>) + Send + 'static,
) -> u64 {
    route_request_in(
        &ROUTES,
        &UNSUPPORTED,
        method,
        params,
        bin,
        Box::new(callback),
    )
}

/// A request answered on this thread within `timeout`, else `Err(timeout)` and cancelled. Never from the host reader
/// thread.
pub(crate) fn request_blocking(
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, WireError> {
    route_request_blocking_in(&ROUTES, &UNSUPPORTED, method, params, timeout)
}

/// What a native request handler decides for a call.
pub(crate) enum RequestRoute {
    /// Answered (or taken over) in Rust; the router hands back a `NATIVE_ID` id.
    Handled,
    /// Not owned natively for this payload; the router forwards `(params, answer)`, with the `bin` it kept, to the
    /// fallback sink unchanged.
    Fallback(Value, Answer),
}

/// What a native event handler decides for an event.
pub(crate) enum EventRoute {
    /// Consumed in Rust; never reaches the fallback sink.
    Handled,
    /// Not owned natively for this event; the router forwards `data` to the fallback sink unchanged.
    Fallback(Value),
}

/// A native method: either answers `answer` exactly once and returns `Handled`, or hands `(params, answer)` back in
/// `Fallback` so the router passes the call on to the host unchanged. It never sees the request's binary body: no
/// native handler reads one, so the router keeps `bin` itself and hands it to the fallback sink with the call
/// (H final's twenty-sixth unit).
pub(crate) type NativeRequest = fn(Value, Answer) -> RequestRoute;
/// A native event handler: consumes the event in place of Node (`Handled`) or hands `data` back in `Fallback` so the
/// router forwards the event to the host unchanged.
pub(crate) type NativeEvent = fn(Value) -> EventRoute;

/// The methods and events the shell handles itself, by name.
pub(crate) struct Routes {
    pub(crate) requests: &'static [(&'static str, NativeRequest)],
    pub(crate) events: &'static [(&'static str, NativeEvent)],
}

impl Routes {
    fn request(&self, method: &str) -> Option<NativeRequest> {
        self.requests
            .iter()
            .find(|(name, _)| *name == method)
            .map(|(_, f)| *f)
    }

    fn event(&self, name: &str) -> Option<NativeEvent> {
        self.events
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, f)| *f)
    }
}

/// The profile's `gui-runtime.jsonl` path (`feedback_profile/logs/gui-runtime.jsonl`), matching Node's
/// `runtimeLogPath()` (`src/main/runtime-log.ts`). Set by `install()`, before the router takes its first request.
static RUNTIME_LOG_PATH: OnceLock<String> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static TEST_RUNTIME_LOG_PATH: std::cell::RefCell<Option<Option<String>>> =
        const { std::cell::RefCell::new(None) };
}

fn runtime_log_path() -> Option<String> {
    #[cfg(test)]
    if let Some(overridden) = TEST_RUNTIME_LOG_PATH.with(|cell| cell.borrow().clone()) {
        return overridden;
    }
    RUNTIME_LOG_PATH.get().cloned()
}

/// Native `window.notice` handler (was `src/main/window.ts` `#notice`), in the shell's UI language (`tray::language()`,
/// the language Node publishes) from `native_labels.json`:
/// - `{kind: "hang"}` shows the stuck-page notification and answers `null`.
/// - `{kind: "crash", reason?}` answers the repeated-crash dialog's text: `crash.title`, `crash.bodyMemory` for
///   `"oom"` else `crash.body` with `{logPath}`, buttons `[restart.now, crash.close]`.
/// - `{kind: "resources"}` answers the resource-change restart dialog's text: `restart.title`, `restart.body` with
///   `{working, total}` (main's `quitRisk()`: the core pool's `pool.quitRisk`, read off the caller's thread), buttons
///   `[restart.now, restart.later]`. Without an answer from the core no tab can be running (they all live in it), so
///   the counts are 0 of 0, as main's were before its pool existed.
fn native_window_notice(params: Value, answer: Answer) -> RequestRoute {
    let lang = crate::tray::language();
    match params["kind"].as_str() {
        Some("hang") => {
            let title = crate::labels::text(lang, "rendererHang.title").to_owned();
            let body = crate::labels::text(lang, "rendererHang.body").to_owned();
            crate::notification_popup::window::show_native(native_id(), title, body);
            answer(Ok(Value::Null));
        }
        Some("resources") => {
            let risk = call_core("pool.quitRisk", json!({}));
            std::thread::spawn(move || {
                let risk = wait_core("pool.quitRisk", risk).unwrap_or_default();
                let count = |key: &str| risk[key].as_u64().unwrap_or(0).to_string();
                answer(Ok(restart_dialog(
                    lang,
                    &count("workingTabs"),
                    &count("totalTabs"),
                )));
            });
        }
        _ => {
            let Some(log_path) = runtime_log_path() else {
                answer(Err(WireError::new(
                    "unavailable",
                    "the runtime log path is not set",
                )));
                return RequestRoute::Handled;
            };
            let body_key = if params["reason"].as_str() == Some("oom") {
                "crash.bodyMemory"
            } else {
                "crash.body"
            };
            let response = json!({
                "message": crate::labels::text(lang, "crash.title"),
                "detail": crate::labels::fill(lang, body_key, &[("logPath", &log_path)]),
                "buttons": [
                    crate::labels::text(lang, "restart.now"),
                    crate::labels::text(lang, "crash.close"),
                ],
            });
            answer(Ok(response));
        }
    }
    RequestRoute::Handled
}

/// The resource-change restart dialog's text (`window.ts`'s `resources` notice).
fn restart_dialog(lang: crate::labels::Lang, working: &str, total: &str) -> Value {
    json!({
        "message": crate::labels::text(lang, "restart.title"),
        "detail": crate::labels::fill(lang, "restart.body", &[("working", working), ("total", total)]),
        "buttons": [
            crate::labels::text(lang, "restart.now"),
            crate::labels::text(lang, "restart.later"),
        ],
    })
}

/// `closeToTrayNoticeShown` (`src/shared/desktop-prefs.ts` `CLOSE_TO_TRAY_NOTICE_PREF`).
pub(crate) const CLOSE_TO_TRAY_NOTICE_PREF: &str = "closeToTrayNoticeShown";

/// Native `app.closeToTrayNoticeShown` handler (was main's `prefs.set(CLOSE_TO_TRAY_NOTICE_PREF, true)`,
/// `serveCloseToTray`): the core stores it (`prefs.update` on `<userData>/prefs.json`) and tells main's open prefs
/// copies `changed`, so main's next read sees it. `last_close.rs` already holds it as shown. The write's answer is
/// waited for off the caller's (UI) thread and only logged.
fn native_close_to_tray_notice_shown(_data: Value) -> EventRoute {
    set_pref_true(CLOSE_TO_TRAY_NOTICE_PREF);
    EventRoute::Handled
}

/// Stores `true` at `key` of `<userData>/prefs.json` through the core's `prefs.update` (main's open prefs copies hear
/// `changed`). Sent on the caller's thread; the answer is waited for off it and only logged.
fn set_pref_true(key: &str) {
    let started = match prefs_file() {
        Some(file) => call_core(
            "prefs.update",
            json!({"file": file, "key": key, "value": true}),
        ),
        None => Err(json!({"code": "core_exited", "message": "momo-core has not started"})),
    };
    std::thread::spawn(move || {
        let _ = wait_core("prefs.update", started);
    });
}

/// `folderAccessNoticeShown` (main's `prefsStore()` key; main starts the watch only while it is not `true`).
const FOLDER_ACCESS_NOTICE_PREF: &str = "folderAccessNoticeShown";

/// System Settings › Privacy & Security › Full Disk Access.
const FULL_DISK_ACCESS_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

/// Whether this run showed the Full Disk Access notice.
static FOLDER_NOTICE_SHOWN: AtomicBool = AtomicBool::new(false);

/// Native `system.folderPrompt {service, responsible}` handler (was main's `watchFolderPrompts` listener in
/// `src/main/index.ts`): the first folder dialog macOS shows on Momo's account stops the watch
/// (`folder_prompts::stop`), stores `folderAccessNoticeShown: true` through the core's `prefs.update` and shows the
/// one notice (`folderAccess.title`/`.body`, in the shell's UI language) whose click opens Full Disk Access. A dialog
/// the stopping watch still read changes nothing. The line main wrote to `gui-runtime.jsonl` (`background-task`,
/// `mac-folder-prompt`) is the shell log's `folder_prompts.notice` now.
fn native_folder_prompt(data: Value) -> EventRoute {
    folder_prompt_once(&FOLDER_NOTICE_SHOWN, &data);
    EventRoute::Handled
}

fn folder_prompt_once(shown: &AtomicBool, data: &Value) {
    if shown.swap(true, Ordering::SeqCst) {
        return;
    }
    crate::folder_prompts::stop();
    log::log(
        "folder_prompts.notice",
        json!({"service": data["service"], "responsible": data["responsible"]}),
    );
    set_pref_true(FOLDER_ACCESS_NOTICE_PREF);
    let lang = crate::tray::language();
    crate::notification_popup::window::show_native_opening(
        native_id(),
        crate::labels::text(lang, "folderAccess.title").to_owned(),
        crate::labels::text(lang, "folderAccess.body").to_owned(),
        FULL_DISK_ACCESS_PANE,
    );
}

/// Native `tray.update` (was main's `serveTray` `update`: `{status: updateStatus(), notAvailableAt}`): the core's
/// updater owner answers (`appUpdate.tray`, idle while main has not opened it), off the caller's thread. A core that
/// cannot answer fails the request as an unanswered Node did, so the tray logs it and offers a check.
fn native_tray_update(_params: Value, answer: Answer) -> RequestRoute {
    let started = call_core("appUpdate.tray", json!({}));
    std::thread::spawn(move || {
        let outcome = started.and_then(crate::core_ipc::PendingCall::wait);
        answer(match outcome {
            Ok(value) => Ok(value.unwrap_or(Value::Null)),
            Err(error) => Err(WireError::new(
                error["code"].as_str().unwrap_or("failed"),
                error["message"]
                    .as_str()
                    .unwrap_or("momo-core did not answer"),
            )),
        });
    });
    RequestRoute::Handled
}

/// Native `tray.runUpdate {action}` (was main's `serveTray` `runUpdate`: `checkForUpdate()`, `downloadUpdate()` or
/// `applyUpdate()`): the core's updater owner runs it (`appUpdate.run`); another action is ignored, as main ignored it.
/// Its answer is waited for off the caller's (UI) thread and only logged.
fn native_tray_run_update(data: Value) -> EventRoute {
    if let Some(action @ ("check" | "download" | "install")) = data["action"].as_str() {
        let started = call_core("appUpdate.run", json!({"action": action}));
        std::thread::spawn(move || {
            let _ = wait_core("appUpdate.run", started);
        });
    }
    EventRoute::Handled
}

/// How long a GPU fallback's relaunch waits for its log lines before it ends the app anyway.
const RELAUNCH_LOG_WAIT: Duration = Duration::from_secs(5);

/// Native `app.childProcessGone {type, reason, exitCode, serviceName?, name?, launchDecision?}` (was main's
/// `child-process-gone` listener in `src/main/index.ts` and `applyLaunchDecision`, `src/main/gpu-fallback.ts`): the
/// core writes main's `child-process` line to `gui-runtime.jsonl` (`logs.runtime`), then the launch guard's line
/// (`launchDecision.log`, the marker and history already written by `launch_protection`); a decision to relaunch
/// writes the run's end line (`app-quit`, `Exiting with code 0`, which main's `app.exit(0)` wrote through its `quit`
/// listener) and relaunches the shell as main's `app.relaunch(); app.exit(0)` did (`crate::relaunch_now`), once the
/// lines are written (at most `RELAUNCH_LOG_WAIT`). The lines are sent on the caller's thread, in that order, and
/// waited for off it.
fn native_child_process_gone(data: Value) -> EventRoute {
    let decision = &data["launchDecision"];
    let relaunch = decision["relaunch"] == true;
    let mut reports = vec![child_process_report(&data)];
    if decision["log"].is_object() {
        reports.push(decision["log"].clone());
    }
    if relaunch {
        reports.push(json!({
            "source": "app-quit",
            "message": "Exiting with code 0",
            "details": {"end": true, "code": 0},
        }));
    }
    let written: Vec<_> = reports
        .into_iter()
        .map(|report| write_runtime_log(runtime_log_context(), report))
        .collect();
    let relaunch = relaunch.then(relauncher);
    std::thread::spawn(move || {
        for started in written {
            if let Err(error) = started.and_then(|call| call.wait_for(RELAUNCH_LOG_WAIT)) {
                log::log(
                    "native_sink.core_failed",
                    json!({"method": "logs.runtime", "error": error}),
                );
            }
        }
        if let Some(relaunch) = relaunch {
            relaunch();
        }
    });
    EventRoute::Handled
}

/// Main's `child-process` line for an `app.childProcessGone`'s details.
fn child_process_report(details: &Value) -> Value {
    let text = |key: &str| match &details[key] {
        Value::String(text) => text.clone(),
        Value::Null => "undefined".to_owned(),
        other => other.to_string(),
    };
    let mut fields = serde_json::Map::new();
    fields.insert("type".into(), details["type"].clone());
    fields.insert("reason".into(), details["reason"].clone());
    if let Some(code) = details.get("exitCode") {
        fields.insert("exitCode".into(), code.clone());
    }
    fields.insert("serviceName".into(), details["serviceName"].clone());
    fields.insert("name".into(), details["name"].clone());
    json!({
        "source": "child-process",
        "message": format!("{} process exited: {}", text("type"), text("reason")),
        "details": fields,
    })
}

/// Native `window.log {wcId, entry}` (was `serveWindows`' listener and `WindowManager`'s writer, `src/main/window.ts`):
/// the line about an app window's page (`app_window.rs`), written by the core (`logs.runtime`) with the context main
/// gave it and the window's id. The core looks up the folder of that page in its pool when it receives the line.
/// Sent on the caller's thread; its answer is waited for off it and only logged.
fn native_window_log(data: Value) -> EventRoute {
    let Some(wc) = data["wcId"].as_u64() else {
        log::log("native_sink.window_log_invalid", json!({"data": data}));
        return EventRoute::Handled;
    };
    let mut context = runtime_log_context();
    context["windowId"] = json!(wc);
    let written = write_runtime_log(context, data["entry"].clone());
    std::thread::spawn(move || {
        let _ = wait_core("logs.runtime", written);
    });
    EventRoute::Handled
}

/// A `gui-runtime.jsonl` line of the shell's own (`quit_chain`'s asker), with main's context: sent on the caller's
/// thread, so it is written before anything the caller sends Node after it; its answer is waited for off it and only
/// logged.
pub(crate) fn write_runtime_line(report: Value) {
    let written = write_runtime_log(runtime_log_context(), report);
    std::thread::spawn(move || {
        let _ = wait_core("logs.runtime", written);
    });
}

/// The last quit report must reach the writer before the core's stdin closes.
pub(crate) fn write_runtime_line_blocking(report: Value, timeout: Duration) {
    if let Err(error) =
        write_runtime_log(runtime_log_context(), report).and_then(|c| c.wait_for(timeout))
    {
        log::log("quit.log_failed", json!({"error":error}));
    }
}

/// A page's `runtime:error-report` send (`ipc_router.rs`; was main's `runtime.ipcPort.errorReport`, `src/main/ipc.ts`):
/// the report written by the core (`logs.runtime`) with main's context and the caller's window id. For a desktop
/// page the core adds its current project from the pool. The core bounds the report as main's
/// `normalizeRuntimeErrorReport` did; its details are made flat here first (`flat_details`), as main wrote a page's
/// report (no `bridge-health` list from a page). Sent on the caller's thread; its answer is waited for off it and only
/// logged.
pub(crate) fn page_error_report(caller: &crate::ipc_router::Caller, report: &Value) -> Value {
    use crate::ipc_router::Caller;
    let window = match caller {
        Caller::Page(identity) => i64::try_from(identity.wc).ok(),
        #[cfg(test)]
        Caller::Main { window, .. } => *window,
    };
    let mut context = runtime_log_context();
    if let Some(window) = window {
        context["windowId"] = json!(window);
    }
    let mut report = report.clone();
    if let Some(fields) = report.as_object_mut() {
        match flat_details(fields.get("details")) {
            Some(details) => fields.insert("details".into(), Value::Object(details)),
            None => fields.remove("details"),
        };
    }
    let written = write_runtime_log(context, report);
    std::thread::spawn(move || {
        let _ = wait_core("logs.runtime", written);
    });
    Value::Null
}

/// Main's `details` of a page's report: the first 24 keys, a string, number, boolean or null each; anything nested is
/// dropped (the core bounds the strings).
fn flat_details(details: Option<&Value>) -> Option<serde_json::Map<String, Value>> {
    let flat: serde_json::Map<String, Value> = details?
        .as_object()?
        .iter()
        .take(24)
        .filter(|(_, detail)| !detail.is_array() && !detail.is_object())
        .map(|(key, detail)| (key.clone(), detail.clone()))
        .collect();
    (!flat.is_empty()).then_some(flat)
}

/// `models:config-open` (Settings › Models' "Edit config"; was main's `models.ipcPort.openConfig`, `src/main/ipc.ts`):
/// the agent's models file in the system editor, created by the core with its skeleton when missing (`models.path`
/// `{create: true}`), revealed in the file manager when no editor association opens it. A paired host's file is out of
/// this editor's reach (its providers are edited in-app): a device argument is refused as main refused it.
pub(crate) fn models_config_open(args: &Value) -> Result<Value, Value> {
    open_models_config(args, &crate::node_path::omp_agent_dir(), open_or_reveal)
}

fn open_models_config(
    args: &Value,
    agent_dir: &std::path::Path,
    open: impl FnOnce(String) -> bool,
) -> Result<Value, Value> {
    if args[0].as_str().is_some_and(|device| !device.is_empty()) {
        return Err(
            json!({"code": "remote_path_native", "message": "The models file is on another device"}),
        );
    }
    let answer = call_core("models.path", json!({"dir": agent_dir, "create": true}))
        .and_then(crate::core_ipc::PendingCall::wait)?;
    let Some(file) = answer
        .as_ref()
        .and_then(|answer| answer["path"].as_str())
        .map(str::to_owned)
    else {
        return Err(json!({"code": "internal", "message": "models.path answered no path"}));
    };
    let opened = open(file.clone());
    Ok(json!({"path": file, "opened": opened}))
}

/// `file` in the system's editor on the UI thread (the shell's `shell.openPath`); the file manager shows it instead when
/// that fails (`shell.showItemInFolder`). True when the editor took it.
fn open_or_reveal(file: String) -> bool {
    let (done, opened) = mpsc::channel();
    crate::ui::run(move || {
        #[cfg(windows)]
        use crate::sys::shellops as native;
        #[cfg(target_os = "macos")]
        use crate::sys_mac::shellops as native;
        #[cfg(any(target_os = "macos", windows))]
        let ok = native::open_path(&file)
            .inspect_err(|_| {
                let _ = native::show_item_in_folder(&file);
            })
            .is_ok();
        #[cfg(not(any(target_os = "macos", windows)))]
        let ok = {
            let _ = file;
            false
        };
        let _ = done.send(ok);
    });
    opened.recv().unwrap_or(false)
}

/// One `gui-runtime.jsonl` line through the core's `logs.runtime`, sent on the caller's thread, with `context` (main's
/// `RuntimeLogContext`: [`runtime_log_context`], with a window's id for a line about its page).
fn write_runtime_log(context: Value, report: Value) -> Result<crate::core_ipc::PendingCall, Value> {
    let Some(file) = runtime_log_path() else {
        return Err(json!({"code": "unavailable", "message": "the runtime log path is not set"}));
    };
    call_core(
        "logs.runtime",
        json!({"file": file, "context": context, "report": report}),
    )
}

/// main's `RuntimeLogContext` for the shell: the app's version, Node's name of the platform and the shell's pid.
fn runtime_log_context() -> Value {
    #[cfg(test)]
    let version = "0.0.0-test".to_owned();
    #[cfg(not(test))]
    let version = crate::ipc_router::app_version(&crate::runtime().app_package);
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    json!({"appVersion": version, "platform": platform, "pid": std::process::id()})
}

/// What relaunches the app: `crate::relaunch_now`, or in a test the caller thread's `TEST_RELAUNCH`.
fn relauncher() -> Box<dyn FnOnce() + Send> {
    #[cfg(test)]
    if let Some(seen) = TEST_RELAUNCH.with(|cell| cell.borrow().clone()) {
        return Box::new(move || {
            let _ = seen.send(());
        });
    }
    Box::new(crate::relaunch_now)
}

#[cfg(test)]
thread_local! {
    static TEST_RELAUNCH: std::cell::RefCell<Option<mpsc::Sender<()>>> =
        const { std::cell::RefCell::new(None) };
}

/// One of the core's own methods on the shell's core connection (`core_ipc::call_method`), sent on the caller's
/// thread so it keeps its place among the shell's core calls.
fn call_core(method: &'static str, params: Value) -> Result<crate::core_ipc::PendingCall, Value> {
    #[cfg(test)]
    if let Some(outcome) = TEST_CORE.with(|cell| {
        cell.borrow_mut()
            .as_mut()
            .map(|core| (core.answer)(method, &params))
    }) {
        return outcome.map(|value| crate::core_ipc::PendingCall::answered(Ok(Some(value))));
    }
    crate::core_ipc::call_method(method, params)
}

/// `call_core`'s answer (blocks: never on the UI thread); a failure is logged and `None`.
fn wait_core(method: &str, started: Result<crate::core_ipc::PendingCall, Value>) -> Option<Value> {
    match started.and_then(crate::core_ipc::PendingCall::wait) {
        Ok(value) => value,
        Err(error) => {
            log::log(
                "native_sink.core_failed",
                json!({"method": method, "error": error}),
            );
            None
        }
    }
}

/// `<userData>/prefs.json`, main's `prefsFile("prefs")`.
fn prefs_file() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(file) =
        TEST_CORE.with(|cell| cell.borrow().as_ref().map(|core| core.prefs_file.clone()))
    {
        return file;
    }
    crate::core_ipc::prefs_file()
}

/// A scripted core for this thread's tests: `call_core` answers through it instead of the core connection.
#[cfg(test)]
struct TestCore {
    prefs_file: Option<PathBuf>,
    answer: TestAnswer,
}

/// A scripted core method's answer: its `result`, or the refusal `call_core` hands back.
#[cfg(test)]
type TestAnswer = Box<dyn FnMut(&str, &Value) -> Result<Value, Value>>;

#[cfg(test)]
thread_local! {
    static TEST_CORE: std::cell::RefCell<Option<TestCore>> = const { std::cell::RefCell::new(None) };
}

/// Desktop links always open outside the privileged app page. Never pass a custom scheme to the OS.
fn web_link(url: &str) -> bool {
    (url.get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        || url
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://")))
        && tauri::Url::parse(url).is_ok_and(|parsed| parsed.has_host())
}

pub(crate) fn desktop_link(url: &str) {
    if web_link(url)
        && let Err(error) = crate::external_open::open(url)
    {
        log::log("shell.open_external_failed", json!({"error":error}));
    }
}

fn quit_hook(params: Value, answer: Answer) -> RequestRoute {
    crate::quit_chain::native_hook(params, answer)
}

fn spawn_window(params: Value, answer: Answer) -> RequestRoute {
    // This blocking call runs on the serial entry thread. UI work goes back to the event loop.
    answer(crate::window_create::spawn(params));
    RequestRoute::Handled
}

fn restore_cwds(params: Value, answer: Answer) -> RequestRoute {
    answer(
        crate::cores::ensure_desktop().and_then(|_| crate::cores::call("pool.windowCwds", params)),
    );
    RequestRoute::Handled
}

fn navigate(params: Value, answer: Answer) -> RequestRoute {
    match crate::preview::tabs::navigate(params, answer) {
        RequestRoute::Fallback(_, reply) => {
            reply(Ok(json!({"prevent":true})));
            RequestRoute::Handled
        }
        route => route,
    }
}

fn window_open(params: Value, answer: Answer) -> RequestRoute {
    match crate::preview::tabs::window_open(params, answer) {
        RequestRoute::Fallback(params, reply) => {
            reply(Ok(json!({"action":"deny"})));
            // Only an app window can open an external link. A late Preview event has no owner.
            if let (Some(wc), Some(url)) = (params["wcId"].as_u64(), params["url"].as_str())
                && crate::runtime()
                    .registry
                    .lock()
                    .expect("registry")
                    .app_document(wc)
                    .is_some()
            {
                let url = url.to_owned();
                crate::ui::run(move || desktop_link(&url));
            }
            RequestRoute::Handled
        }
        route => route,
    }
}

fn login(params: Value, answer: Answer) -> RequestRoute {
    match crate::preview::tabs::login(params, answer) {
        RequestRoute::Fallback(_, reply) => {
            reply(Ok(Value::Null));
            RequestRoute::Handled
        }
        route => route,
    }
}

/// Outbound methods and events handled (fully or partially) in Rust.
const ROUTES: Routes = Routes {
    requests: &[
        ("app.quitHook", quit_hook),
        ("session.spawnWindow", spawn_window),
        ("session.restoreWindowCwds", restore_cwds),
        ("wc.navigate", navigate),
        ("wc.windowOpen", window_open),
        ("wc.login", login),
        ("window.notice", native_window_notice),
        ("tray.update", native_tray_update),
    ],
    events: &[
        ("app.childProcessGone", native_child_process_gone),
        (
            "app.closeToTrayNoticeShown",
            native_close_to_tray_notice_shown,
        ),
        ("system.folderPrompt", native_folder_prompt),
        ("tray.runUpdate", native_tray_run_update),
        ("wc.cdp.message", crate::preview::tabs::cdp_message),
        ("wc.cdp.detached", crate::preview::tabs::cdp_detached),
        ("wc.event", crate::preview::tabs::page_event),
        ("wc.state", crate::preview::tabs::page_state),
        ("win.state", crate::preview::tabs::window_state),
        ("win.event", crate::preview::tabs::window_event),
        ("session.download", crate::preview::tabs::download),
        ("window.log", native_window_log),
    ],
};

/// The bit every natively answered request's id carries; Node's host ids never reach it.
const NATIVE_ID: u64 = 1 << 63;
static NEXT_NATIVE_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn native_id() -> u64 {
    NATIVE_ID | NEXT_NATIVE_ID.fetch_add(1, Ordering::Relaxed)
}

fn route_request_in(
    routes: &Routes,
    fallback: &RequestSink,
    method: &str,
    params: Value,
    bin: Option<&[u8]>,
    answer: Answer,
) -> u64 {
    let Some(handler) = routes.request(method) else {
        return (fallback.request)(method, params, bin, answer);
    };
    match handler(params, answer) {
        RequestRoute::Handled => native_id(),
        RequestRoute::Fallback(params, answer) => (fallback.request)(method, params, bin, answer),
    }
}

fn route_request_blocking_in(
    routes: &Routes,
    fallback: &RequestSink,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, WireError> {
    let Some(handler) = routes.request(method) else {
        return (fallback.request_blocking)(method, params, timeout);
    };
    let (tx, rx) = mpsc::channel();
    let answer: Answer = Box::new(move |result| {
        let _ = tx.send(result);
    });
    match handler(params, answer) {
        RequestRoute::Handled => rx.recv_timeout(timeout).unwrap_or_else(|_| {
            Err(WireError::new(
                "timeout",
                format!("{method} was not answered"),
            ))
        }),
        RequestRoute::Fallback(params, _answer) => {
            (fallback.request_blocking)(method, params, timeout)
        }
    }
}

#[cfg(test)]
fn route_cancel_in(fallback: &RequestSink, id: u64) {
    if id & NATIVE_ID == 0 {
        (fallback.cancel_request)(id);
    }
}

#[cfg(test)]
fn route_event_in(routes: &Routes, fallback: &EventSink, name: &str, data: Value) {
    let data = match routes.event(name) {
        Some(handler) => match handler(data) {
            EventRoute::Handled => return,
            EventRoute::Fallback(data) => data,
        },
        None => data,
    };
    (fallback.event)(name, data);
}

pub(crate) fn install(runtime_log: PathBuf) {
    let _ = RUNTIME_LOG_PATH.set(runtime_log.to_string_lossy().into_owned());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relock::Relock;
    use std::cell::RefCell;

    /// What reached the fallback (`HOST` stand-in) or a native handler, in order.
    #[derive(Debug, PartialEq)]
    enum Seen {
        HostRequest(String, Value, Option<Vec<u8>>),
        HostBlocking(String, Value),
        HostCancel(u64),
        HostEvent(String, Value),
        NativeRequest(Value),
        NativeEvent(Value),
    }

    thread_local! {
        static SEEN: RefCell<Vec<Seen>> = const { RefCell::new(Vec::new()) };
    }

    fn see(seen: Seen) {
        SEEN.with(|s| s.borrow_mut().push(seen));
    }

    fn host_request(method: &str, params: Value, bin: Option<&[u8]>, answer: Answer) -> u64 {
        see(Seen::HostRequest(
            method.into(),
            params,
            bin.map(<[u8]>::to_vec),
        ));
        answer(Ok(json!({"from": "host"})));
        5
    }

    fn host_blocking(method: &str, params: Value, _: Duration) -> Result<Value, WireError> {
        see(Seen::HostBlocking(method.into(), params));
        Ok(json!({"from": "host"}))
    }

    fn host_event(name: &str, data: Value) {
        see(Seen::HostEvent(name.into(), data));
    }

    const HOST_REQUESTS: RequestSink = RequestSink {
        request: host_request,
        request_blocking: host_blocking,
        cancel_request: |id| see(Seen::HostCancel(id)),
    };

    const HOST_EVENTS: EventSink = EventSink { event: host_event };

    fn native_ping(params: Value, answer: Answer) -> RequestRoute {
        see(Seen::NativeRequest(params.clone()));
        answer(Ok(json!({"pong": params})));
        RequestRoute::Handled
    }

    fn native_partial_ping(params: Value, answer: Answer) -> RequestRoute {
        if params["native"] == true {
            native_ping(params, answer)
        } else {
            RequestRoute::Fallback(params, answer)
        }
    }

    fn native_never_answers(_: Value, answer: Answer) -> RequestRoute {
        drop(answer);
        RequestRoute::Handled
    }

    fn native_tick(data: Value) -> EventRoute {
        see(Seen::NativeEvent(data));
        EventRoute::Handled
    }

    fn native_partial_tick(data: Value) -> EventRoute {
        if data["native"] == true {
            see(Seen::NativeEvent(data));
            EventRoute::Handled
        } else {
            EventRoute::Fallback(data)
        }
    }

    const TEST_ROUTES: Routes = Routes {
        requests: &[
            ("native.ping", native_ping),
            ("native.partialPing", native_partial_ping),
            ("native.silent", native_never_answers),
        ],
        events: &[
            ("native.tick", native_tick),
            ("native.partial", native_partial_tick),
        ],
    };

    fn with_test_runtime_log_path<R>(path: Option<&str>, f: impl FnOnce() -> R) -> R {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                TEST_RUNTIME_LOG_PATH.with(|cell| *cell.borrow_mut() = None);
            }
        }
        TEST_RUNTIME_LOG_PATH.with(|cell| *cell.borrow_mut() = Some(path.map(str::to_owned)));
        let _reset = Reset;
        f()
    }

    fn take() -> Vec<Seen> {
        SEEN.with(|s| s.take())
    }

    #[test]
    fn a_native_method_is_answered_in_rust_and_never_reaches_the_host() {
        let (tx, rx) = mpsc::channel();
        let id = route_request_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "native.ping",
            json!(1),
            Some(&[2]),
            Box::new(move |result| {
                let _ = tx.send(result.map_err(|e| e.code));
            }),
        );
        assert_ne!(id & NATIVE_ID, 0);
        assert_eq!(rx.try_recv().unwrap(), Ok(json!({"pong": 1})));
        // Its cancel stays native too: the host never sees an id it did not hand out.
        route_cancel_in(&HOST_REQUESTS, id);
        let blocking = route_request_blocking_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "native.ping",
            json!(2),
            Duration::from_secs(1),
        );
        assert_eq!(blocking.unwrap(), json!({"pong": 2}));
        assert_eq!(
            take(),
            vec![Seen::NativeRequest(json!(1)), Seen::NativeRequest(json!(2)),]
        );
    }

    #[test]
    fn an_unanswered_native_blocking_request_times_out() {
        let result = route_request_blocking_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "native.silent",
            json!({}),
            Duration::from_millis(10),
        );
        assert_eq!(result.unwrap_err().code, "timeout");
        assert!(take().is_empty());
    }

    #[test]
    fn an_unrouted_method_falls_through_to_the_host_unchanged() {
        let (tx, rx) = mpsc::channel();
        let id = route_request_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "app.quitHook",
            json!({"phase": "before"}),
            Some(&[1, 2]),
            Box::new(move |result| {
                let _ = tx.send(result.map_err(|e| e.code));
            }),
        );
        assert_eq!(id, 5);
        assert_eq!(rx.try_recv().unwrap(), Ok(json!({"from": "host"})));
        let blocking = route_request_blocking_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "tray.update",
            json!({"n": 1}),
            Duration::from_secs(1),
        );
        assert_eq!(blocking.unwrap(), json!({"from": "host"}));
        route_cancel_in(&HOST_REQUESTS, id);
        // The host's `gone` id 0 still reaches it, as the direct call did.
        route_cancel_in(&HOST_REQUESTS, 0);
        assert_eq!(
            take(),
            vec![
                Seen::HostRequest(
                    "app.quitHook".into(),
                    json!({"phase": "before"}),
                    Some(vec![1, 2])
                ),
                Seen::HostBlocking("tray.update".into(), json!({"n": 1})),
                Seen::HostCancel(5),
                Seen::HostCancel(0),
            ]
        );
    }

    #[test]
    fn native_events_stay_in_rust_and_the_rest_reach_the_host_in_order() {
        route_event_in(&TEST_ROUTES, &HOST_EVENTS, "wc.event", json!({"wcId": 3}));
        route_event_in(&TEST_ROUTES, &HOST_EVENTS, "native.tick", json!(1));
        route_event_in(&TEST_ROUTES, &HOST_EVENTS, "native.tick", json!(2));
        route_event_in(&TEST_ROUTES, &HOST_EVENTS, "win.state", json!({"winId": 1}));
        assert_eq!(
            take(),
            vec![
                Seen::HostEvent("wc.event".into(), json!({"wcId": 3})),
                Seen::NativeEvent(json!(1)),
                Seen::NativeEvent(json!(2)),
                Seen::HostEvent("win.state".into(), json!({"winId": 1})),
            ]
        );
    }

    #[test]
    fn only_web_popups_reach_the_system_browser() {
        for url in ["HTTP://example.org", "https://example.org/a?b#c"] {
            assert!(web_link(url));
        }
        for url in [
            "javascript:alert(1)",
            "file:///tmp/app",
            "mailto:user",
            "https:",
            "http://",
            "momo://new",
        ] {
            assert!(!web_link(url));
        }
    }

    #[test]
    fn the_installed_router_routes_the_notices_natively() {
        assert!(ROUTES.request("window.notice").is_some());
        assert!(ROUTES.request("tray.update").is_some());
        assert!(ROUTES.event("app.childProcessGone").is_some());
        assert!(ROUTES.event("window.log").is_some());
        assert!(ROUTES.event("app.closeToTrayNoticeShown").is_some());
        assert!(ROUTES.event("system.folderPrompt").is_some());
        assert!(ROUTES.event("tray.runUpdate").is_some());
    }

    static LANG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn window_notice_hang_is_handled_natively_in_english_and_korean() {
        use crate::labels::Lang;
        use crate::notification_popup::window::{NotifyIconPolicy, with_test_capture};

        let _lang_guard = LANG_TEST_LOCK.relock();
        let _ = take();
        for (lang, expected_title, expected_body) in [
            (
                Lang::En,
                "Momo's window stopped responding again",
                "Its page was started again by itself, with its tabs and sessions. Nothing was lost.",
            ),
            (
                Lang::Ko,
                "Momo 창이 또 멈췄어요",
                "창의 화면을 자동으로 다시 띄웠어요. 탭과 세션은 그대로예요.",
            ),
        ] {
            crate::tray::set_language(lang);
            let ((async_id, async_answer, blocking), shown) =
                with_test_capture(Some(NotifyIconPolicy::SystemIcon), || {
                    let (tx, rx) = mpsc::channel();
                    let id = route_request_in(
                        &ROUTES,
                        &HOST_REQUESTS,
                        "window.notice",
                        json!({"kind": "hang"}),
                        None,
                        Box::new(move |result| {
                            let _ = tx.send(result.map_err(|e| e.code));
                        }),
                    );
                    let blocking = route_request_blocking_in(
                        &ROUTES,
                        &HOST_REQUESTS,
                        "window.notice",
                        json!({"kind": "hang"}),
                        Duration::from_secs(1),
                    );
                    (id, rx.try_recv().unwrap(), blocking)
                });
            assert_ne!(async_id & NATIVE_ID, 0);
            assert_eq!(async_answer, Ok(Value::Null));
            assert_eq!(blocking.unwrap(), Value::Null);
            // Never reached HOST.
            assert!(take().is_empty());
            assert_eq!(shown.len(), 2);
            for spec in shown {
                assert_ne!(spec.id & NATIVE_ID, 0);
                assert_eq!(spec.title, expected_title);
                assert_eq!(spec.body, expected_body);
                assert_eq!(spec.icon, None);
                assert!(!spec.silent);
            }
        }
        crate::tray::set_language(Lang::En);
    }

    #[test]
    fn window_notice_hang_respects_app_icon_notification_policy() {
        use crate::notification_popup::window::{NotifyIconPolicy, with_test_capture};

        let _ = take();
        assert_eq!(
            NotifyIconPolicy::from_fact(&json!({"notifications": "off", "path": "/a.png"})),
            NotifyIconPolicy::Off
        );
        assert_eq!(
            NotifyIconPolicy::from_fact(&json!({"notifications": "appIcon", "path": "/a.png"})),
            NotifyIconPolicy::AppIcon("/a.png".to_owned())
        );
        assert_eq!(
            NotifyIconPolicy::from_fact(&json!({"notifications": "systemIcon", "path": "/a.png"})),
            NotifyIconPolicy::SystemIcon
        );

        let (result, shown_off) = with_test_capture(Some(NotifyIconPolicy::Off), || {
            route_request_blocking_in(
                &ROUTES,
                &HOST_REQUESTS,
                "window.notice",
                json!({"kind": "hang"}),
                Duration::from_secs(1),
            )
        });
        assert_eq!(result.unwrap(), Value::Null);
        assert!(shown_off.is_empty());

        let (result, shown_icon) = with_test_capture(
            Some(NotifyIconPolicy::AppIcon("/app-icon.png".into())),
            || {
                route_request_blocking_in(
                    &ROUTES,
                    &HOST_REQUESTS,
                    "window.notice",
                    json!({"kind": "hang"}),
                    Duration::from_secs(1),
                )
            },
        );
        assert_eq!(result.unwrap(), Value::Null);
        assert_eq!(shown_icon.len(), 1);
        assert_eq!(shown_icon[0].icon.as_deref(), Some("/app-icon.png"));
        assert!(take().is_empty());
    }

    #[test]
    fn a_partial_native_method_falls_back_to_the_host_for_the_payloads_it_leaves() {
        let _ = take();
        let (tx, rx) = mpsc::channel();
        let native = route_request_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "native.partialPing",
            json!({"native": true}),
            None,
            Box::new(move |result| {
                let _ = tx.send(result.map_err(|e| e.code));
            }),
        );
        assert_ne!(native & NATIVE_ID, 0);
        assert_eq!(
            rx.try_recv().unwrap(),
            Ok(json!({"pong": {"native": true}}))
        );
        let (tx, rx) = mpsc::channel();
        let host = route_request_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "native.partialPing",
            json!({"native": false}),
            Some(&[7]),
            Box::new(move |result| {
                let _ = tx.send(result.map_err(|e| e.code));
            }),
        );
        assert_eq!(host, 5);
        assert_eq!(rx.try_recv().unwrap(), Ok(json!({"from": "host"})));
        let blocking = route_request_blocking_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "native.partialPing",
            json!({"native": false}),
            Duration::from_secs(1),
        );
        assert_eq!(blocking.unwrap(), json!({"from": "host"}));
        assert_eq!(
            take(),
            vec![
                Seen::NativeRequest(json!({"native": true})),
                Seen::HostRequest(
                    "native.partialPing".into(),
                    json!({"native": false}),
                    Some(vec![7])
                ),
                Seen::HostBlocking("native.partialPing".into(), json!({"native": false})),
            ]
        );
    }

    #[test]
    fn partial_native_event_can_fall_back_to_host_unchanged() {
        let _ = take();
        route_event_in(
            &TEST_ROUTES,
            &HOST_EVENTS,
            "native.partial",
            json!({"native": true}),
        );
        route_event_in(
            &TEST_ROUTES,
            &HOST_EVENTS,
            "native.partial",
            json!({"native": false}),
        );
        assert_eq!(
            take(),
            vec![
                Seen::NativeEvent(json!({"native": true})),
                Seen::HostEvent("native.partial".into(), json!({"native": false})),
            ]
        );
    }

    #[test]
    fn window_notice_crash_is_handled_natively_for_ordinary_and_oom_in_english_and_korean() {
        use crate::labels::Lang;

        let _lang_guard = LANG_TEST_LOCK.relock();
        let _ = take();
        let log_path = "/Users/test/Library/Application Support/momo/logs/gui-runtime.jsonl";
        with_test_runtime_log_path(Some(log_path), || {
            for (lang, reason, expected_title, expected_detail, expected_buttons) in [
                (
                    Lang::En,
                    json!("crashed"),
                    "Momo window crashed",
                    format!(
                        "This window crashed repeatedly and can't recover on its own. The failure is in the runtime log ({log_path}). Restarting may help; send the log via Help → Send Feedback so we can fix it."
                    ),
                    json!(["Restart now", "Close"]),
                ),
                (
                    Lang::En,
                    json!("oom"),
                    "Momo window crashed",
                    format!(
                        "This window ran out of memory and keeps failing. Close other apps or sessions to free memory, then restart Momo. Details are in the runtime log ({log_path})."
                    ),
                    json!(["Restart now", "Close"]),
                ),
                (
                    Lang::Ko,
                    Value::Null,
                    "Momo 창이 충돌했어요",
                    format!(
                        "이 창이 반복해서 충돌해 스스로 복구할 수 없어요. 실패 내용은 런타임 로그({log_path})에 있어요. 재시작하면 해결될 수 있어요. 도움말 → 피드백 보내기로 로그를 보내 주시면 수정에 도움이 돼요."
                    ),
                    json!(["지금 재시작", "닫기"]),
                ),
                (
                    Lang::Ko,
                    json!("oom"),
                    "Momo 창이 충돌했어요",
                    format!(
                        "이 창이 메모리가 부족해 계속 실패하고 있어요. 다른 앱이나 세션을 닫아 메모리를 확보한 뒤 Momo를 다시 시작하세요. 자세한 내용은 런타임 로그({log_path})에 있어요."
                    ),
                    json!(["지금 재시작", "닫기"]),
                ),
            ] {
                crate::tray::set_language(lang);
                let expected = json!({
                    "message": expected_title,
                    "detail": expected_detail,
                    "buttons": expected_buttons,
                });
                let (tx, rx) = mpsc::channel();
                let id = route_request_in(
                    &ROUTES,
                    &HOST_REQUESTS,
                    "window.notice",
                    json!({"kind": "crash", "reason": reason}),
                    None,
                    Box::new(move |result| {
                        let _ = tx.send(result.map_err(|e| e.code));
                    }),
                );
                let blocking = route_request_blocking_in(
                    &ROUTES,
                    &HOST_REQUESTS,
                    "window.notice",
                    json!({"kind": "crash", "reason": reason}),
                    Duration::from_secs(1),
                );
                assert_ne!(id & NATIVE_ID, 0);
                assert_eq!(rx.try_recv().unwrap(), Ok(expected.clone()));
                assert_eq!(blocking.unwrap(), expected);
                // Never reached HOST.
                assert!(take().is_empty());
            }
            crate::tray::set_language(Lang::En);
        });
    }

    #[test]
    fn window_notice_crash_without_a_runtime_log_path_is_refused_not_sent_to_node() {
        let _ = take();
        with_test_runtime_log_path(None, || {
            let crash = route_request_blocking_in(
                &ROUTES,
                &HOST_REQUESTS,
                "window.notice",
                json!({"kind": "crash", "reason": "oom"}),
                Duration::from_secs(1),
            );
            assert_eq!(crash.unwrap_err().code, "unavailable");
            assert!(take().is_empty());
        });
    }

    /// Runs `f` with this thread's core scripted: `prefs_file` as `<userData>/prefs.json`, `answer` per core method.
    /// Returns what `f` returned and the calls the core got, in order.
    fn with_test_core<R>(
        prefs_file: Option<&str>,
        answer: impl FnMut(&str, &Value) -> Result<Value, Value> + 'static,
        f: impl FnOnce() -> R,
    ) -> (R, Vec<(String, Value)>) {
        let calls = std::rc::Rc::new(RefCell::new(Vec::new()));
        let seen = std::rc::Rc::clone(&calls);
        let mut answer = answer;
        TEST_CORE.with(|cell| {
            *cell.borrow_mut() = Some(TestCore {
                prefs_file: prefs_file.map(PathBuf::from),
                answer: Box::new(move |method, params| {
                    seen.borrow_mut().push((method.to_owned(), params.clone()));
                    answer(method, params)
                }),
            });
        });
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                TEST_CORE.with(|cell| *cell.borrow_mut() = None);
            }
        }
        let reset = Reset;
        let out = f();
        drop(reset);
        let calls = calls.borrow().clone();
        (out, calls)
    }

    #[test]
    fn window_notice_resources_reads_the_cores_pool_and_never_reaches_node() {
        use crate::labels::Lang;

        let _lang_guard = LANG_TEST_LOCK.relock();
        let _ = take();
        for (lang, risk, detail, buttons) in [
            (
                Lang::En,
                json!({"workingTabs": 1, "totalTabs": 1, "workingWindows": 1}),
                "Momo's installed files were replaced while it was running, so this window can no longer load them reliably. Still working: 1 of 1 session.",
                json!(["Restart now", "Later"]),
            ),
            (
                Lang::En,
                json!({"workingTabs": 2, "totalTabs": 5, "workingWindows": 1}),
                "Momo's installed files were replaced while it was running, so this window can no longer load them reliably. Still working: 2 of 5 sessions.",
                json!(["Restart now", "Later"]),
            ),
            (
                Lang::Ko,
                json!({"workingTabs": 0, "totalTabs": 3, "workingWindows": 0}),
                "Momo 실행 중에 설치 파일이 교체되어 이 창에서 더 이상 안정적으로 불러올 수 없어요. 세션 3개 중 0개가 아직 실행 중이에요.",
                json!(["지금 재시작", "나중에"]),
            ),
        ] {
            crate::tray::set_language(lang);
            let title = if lang == Lang::En {
                "Restart to finish updating"
            } else {
                "업데이트를 마치려면 재시작하세요"
            };
            let expected = json!({"message": title, "detail": detail, "buttons": buttons});
            let answered = risk.clone();
            let ((id, answer, blocking), calls) = with_test_core(
                None,
                move |_, _| Ok(answered.clone()),
                || {
                    let (tx, rx) = mpsc::channel();
                    let id = route_request_in(
                        &ROUTES,
                        &HOST_REQUESTS,
                        "window.notice",
                        json!({"kind": "resources", "reason": null}),
                        None,
                        Box::new(move |result| {
                            let _ = tx.send(result.map_err(|e| e.code));
                        }),
                    );
                    let blocking = route_request_blocking_in(
                        &ROUTES,
                        &HOST_REQUESTS,
                        "window.notice",
                        json!({"kind": "resources", "reason": null}),
                        Duration::from_secs(5),
                    );
                    (
                        id,
                        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                        blocking,
                    )
                },
            );
            assert_ne!(id & NATIVE_ID, 0);
            assert_eq!(answer, Ok(expected.clone()));
            assert_eq!(blocking.unwrap(), expected);
            assert_eq!(
                calls,
                vec![
                    ("pool.quitRisk".to_owned(), json!({})),
                    ("pool.quitRisk".to_owned(), json!({})),
                ]
            );
            assert!(take().is_empty());
        }
        crate::tray::set_language(Lang::En);
    }

    #[test]
    fn window_notice_resources_without_the_core_counts_no_tabs() {
        let _lang_guard = LANG_TEST_LOCK.relock();
        crate::tray::set_language(crate::labels::Lang::En);
        let _ = take();
        let (blocking, calls) = with_test_core(
            None,
            |_, _| Err(json!({"code": "core_exited", "message": "momo-core is not running"})),
            || {
                route_request_blocking_in(
                    &ROUTES,
                    &HOST_REQUESTS,
                    "window.notice",
                    json!({"kind": "resources"}),
                    Duration::from_secs(5),
                )
            },
        );
        assert!(
            blocking.unwrap()["detail"]
                .as_str()
                .unwrap()
                .ends_with("Still working: 0 of 0 sessions.")
        );
        assert_eq!(calls.len(), 1);
        assert!(take().is_empty());
    }

    #[test]
    fn tray_update_is_answered_by_the_cores_updater_not_node() {
        let _ = take();
        let status = json!({"status": {"state": "not-available", "version": "1.0.0"}, "notAvailableAt": 1_000});
        let answered = status.clone();
        let ((id, answer, blocking), calls) = with_test_core(
            None,
            move |_, _| Ok(answered.clone()),
            || {
                let (tx, rx) = mpsc::channel();
                let id = route_request_in(
                    &ROUTES,
                    &HOST_REQUESTS,
                    "tray.update",
                    json!({}),
                    None,
                    Box::new(move |result| {
                        let _ = tx.send(result.map_err(|e| e.code));
                    }),
                );
                let blocking = route_request_blocking_in(
                    &ROUTES,
                    &HOST_REQUESTS,
                    "tray.update",
                    json!({}),
                    Duration::from_secs(5),
                );
                (
                    id,
                    rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                    blocking,
                )
            },
        );
        assert_ne!(id & NATIVE_ID, 0);
        // The answer `tray.rs` `update_of` reads, as main's `serveTray` gave it.
        assert_eq!(answer, Ok(status.clone()));
        assert_eq!(blocking.unwrap(), status);
        assert_eq!(
            calls,
            vec![
                ("appUpdate.tray".to_owned(), json!({})),
                ("appUpdate.tray".to_owned(), json!({})),
            ]
        );
        assert!(take().is_empty());
        // No core: the request fails, as an unanswered Node's did (the tray logs it and offers a check).
        let (blocking, _) = with_test_core(
            None,
            |_, _| Err(json!({"code": "core_exited", "message": "momo-core is not running"})),
            || {
                route_request_blocking_in(
                    &ROUTES,
                    &HOST_REQUESTS,
                    "tray.update",
                    json!({}),
                    Duration::from_secs(5),
                )
            },
        );
        assert_eq!(blocking.unwrap_err().code, "core_exited");
        assert!(take().is_empty());
    }

    /// Runs `f` with this thread's relaunches counted on the returned receiver (disconnected once every relaunch the
    /// handlers took has run or was dropped).
    fn with_test_relaunch<R>(f: impl FnOnce() -> R) -> (R, mpsc::Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        TEST_RELAUNCH.with(|cell| *cell.borrow_mut() = Some(tx));
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                TEST_RELAUNCH.with(|cell| *cell.borrow_mut() = None);
            }
        }
        let reset = Reset;
        let out = f();
        drop(reset);
        (out, rx)
    }

    #[test]
    fn child_process_gone_is_logged_by_the_core_and_relaunches_without_node() {
        let _ = take();
        let log = "/profile/logs/gui-runtime.jsonl";
        let guard = |message: &str| json!({"source": "gpu-fallback", "message": message, "details": {"reason": "crashed"}});
        let (((), calls), relaunched) = with_test_relaunch(|| {
            with_test_runtime_log_path(Some(log), || {
                with_test_core(
                    None,
                    |_, _| Ok(Value::Null),
                    || {
                        // A crash the guard settles: its line, no relaunch.
                        route_event_in(
                            &ROUTES,
                            &HOST_EVENTS,
                            "app.childProcessGone",
                            json!({"reason": "crashed", "exitCode": -1, "type": "GPU", "launchDecision": {"log": guard("settled")}}),
                        );
                        // The guard relaunches: its line, the run's end line, then the relaunch.
                        route_event_in(
                            &ROUTES,
                            &HOST_EVENTS,
                            "app.childProcessGone",
                            json!({"reason": "oom", "exitCode": null, "type": "GPU", "launchDecision": {"relaunch": true, "log": guard("relaunching")}}),
                        );
                        // No guard (`launchDecision` null) and a helper with a name: main's line alone.
                        route_event_in(
                            &ROUTES,
                            &HOST_EVENTS,
                            "app.childProcessGone",
                            json!({"type": "Utility", "reason": "clean-exit", "name": "Audio", "launchDecision": null}),
                        );
                    },
                )
            })
        });
        let write = |report: Value| {
            (
                "logs.runtime".to_owned(),
                json!({"file": log, "context": runtime_log_context(), "report": report}),
            )
        };
        // main's `child-process-gone` listener's line, then `applyLaunchDecision`'s, then `app.exit(0)`'s end line.
        assert_eq!(
            calls,
            vec![
                write(json!({
                    "source": "child-process",
                    "message": "GPU process exited: crashed",
                    "details": {"type": "GPU", "reason": "crashed", "exitCode": -1, "serviceName": null, "name": null},
                })),
                write(guard("settled")),
                write(json!({
                    "source": "child-process",
                    "message": "GPU process exited: oom",
                    "details": {"type": "GPU", "reason": "oom", "exitCode": null, "serviceName": null, "name": null},
                })),
                write(guard("relaunching")),
                write(
                    json!({"source": "app-quit", "message": "Exiting with code 0", "details": {"end": true, "code": 0}})
                ),
                write(json!({
                    "source": "child-process",
                    "message": "Utility process exited: clean-exit",
                    "details": {"type": "Utility", "reason": "clean-exit", "serviceName": null, "name": "Audio"},
                })),
            ]
        );
        // One relaunch, after its lines were written.
        assert_eq!(relaunched.recv(), Ok(()));
        assert!(relaunched.recv().is_err());
        assert!(take().is_empty());
        assert_eq!(runtime_log_context()["pid"], json!(std::process::id()));
    }

    #[test]
    fn window_log_addresses_the_pool_by_the_pages_id() {
        let _ = take();
        let log = "/profile/logs/gui-runtime.jsonl";
        let entry = json!({"source": "renderer-unresponsive", "message": "Renderer stopped responding", "url": "app://momo/index.html?slot=1"});
        let ((), calls) = with_test_runtime_log_path(Some(log), || {
            with_test_core(
                None,
                |_, _| Ok(Value::Null),
                || {
                    for wc in [90_001, 90_002] {
                        route_event_in(
                            &ROUTES,
                            &HOST_EVENTS,
                            "window.log",
                            json!({"wcId": wc, "entry": entry}),
                        );
                    }
                    // Not a window's line: nothing is written.
                    route_event_in(&ROUTES, &HOST_EVENTS, "window.log", json!({"entry": entry}));
                },
            )
        });
        let context = |wc: u64| {
            let mut context = runtime_log_context();
            context["windowId"] = json!(wc);
            context
        };
        assert_eq!(
            calls,
            vec![
                (
                    "logs.runtime".to_owned(),
                    json!({"file": log, "context": context(90_001), "report": entry}),
                ),
                (
                    "logs.runtime".to_owned(),
                    json!({"file": log, "context": context(90_002), "report": entry}),
                ),
            ]
        );
        assert!(take().is_empty());
    }

    #[test]
    fn models_config_open_opens_the_cores_file_and_refuses_another_devices() {
        let dir = std::path::Path::new("/agent");
        const FILE: &str = "/agent/models.yml";
        for editor in [true, false] {
            let (answer, calls) = with_test_core(
                None,
                |_, _| Ok(json!({"path": FILE})),
                || {
                    open_models_config(&json!([]), dir, |opened| {
                        assert_eq!(opened, FILE);
                        editor
                    })
                },
            );
            // main's `{path, opened}`: the core created the file (`create`) in the agent folder main named.
            assert_eq!(answer, Ok(json!({"path": FILE, "opened": editor})));
            assert_eq!(
                calls,
                vec![(
                    "models.path".to_owned(),
                    json!({"dir": "/agent", "create": true})
                )]
            );
        }
        let (refused, calls) = with_test_core(
            None,
            |_, _| Ok(json!({"path": FILE})),
            || open_models_config(&json!(["peer"]), dir, |_| unreachable!()),
        );
        assert_eq!(
            refused,
            Err(
                json!({"code": "remote_path_native", "message": "The models file is on another device"})
            )
        );
        assert!(calls.is_empty());
        // The core's refusal reaches the page as it is, and nothing opens.
        let (failed, _) = with_test_core(
            None,
            |_, _| Err(json!({"code": "models_failed", "message": "denied"})),
            || open_models_config(&json!([null]), dir, |_| unreachable!()),
        );
        assert_eq!(
            failed,
            Err(json!({"code": "models_failed", "message": "denied"}))
        );
    }

    #[test]
    fn a_pages_error_report_is_written_by_the_core_with_its_window_and_flat_details() {
        use crate::ipc_router::Caller;
        use crate::registry::Identity;
        let _ = take();
        let log = "/profile/logs/gui-runtime.jsonl";
        let report = json!({
            "source": "bridge-health",
            "message": "boom",
            "stack": "at x",
            "details": {"tab": "t1", "count": 2, "nested": {"a": 1}, "unavailable": ["omp"], "ok": null},
        });
        let page = Caller::Page(Identity {
            win: Some(7),
            wc: 90_011,
            generation: 1,
        });
        let paired = Caller::Main {
            key: "cconn".into(),
            window: Some(-3),
            conn_id: Some("conn".into()),
            device_id: Some("dev".into()),
            schedule_reservation_id: None,
            native_window: None,
        };
        let ((), calls) = with_test_runtime_log_path(Some(log), || {
            with_test_core(
                None,
                |_, _| Ok(Value::Null),
                || {
                    assert_eq!(page_error_report(&page, &report), Value::Null);
                    assert_eq!(
                        page_error_report(&paired, &json!("not a report")),
                        Value::Null
                    );
                    assert_eq!(
                        page_error_report(&paired, &json!({"message": "m", "details": {"x": [1]}})),
                        Value::Null
                    );
                },
            )
        });
        let mut page_context = runtime_log_context();
        page_context["windowId"] = json!(90_011);
        let mut paired_context = runtime_log_context();
        paired_context["windowId"] = json!(-3);
        // main's `writeRuntimeLog(normalizeRuntimeErrorReport(report), {windowId, cwd})`: nested details (a page's
        // `bridge-health` list too) dropped before the core bounds the rest.
        assert_eq!(
            calls,
            vec![
                (
                    "logs.runtime".to_owned(),
                    json!({"file": log, "context": page_context, "report": {
                        "source": "bridge-health",
                        "message": "boom",
                        "stack": "at x",
                        "details": {"tab": "t1", "count": 2, "ok": null},
                    }}),
                ),
                (
                    "logs.runtime".to_owned(),
                    json!({"file": log, "context": paired_context, "report": "not a report"}),
                ),
                (
                    "logs.runtime".to_owned(),
                    json!({"file": log, "context": paired_context, "report": {"message": "m"}}),
                ),
            ]
        );
        assert!(take().is_empty());
    }

    #[test]
    fn a_relaunch_the_core_cannot_log_still_happens() {
        let _ = take();
        let ((), relaunched) = with_test_relaunch(|| {
            with_test_runtime_log_path(None, || {
                route_event_in(
                    &ROUTES,
                    &HOST_EVENTS,
                    "app.childProcessGone",
                    json!({"type": "GPU", "reason": "crashed", "launchDecision": {"relaunch": true, "log": {"source": "gpu-fallback", "message": "m"}}}),
                );
            });
            with_test_runtime_log_path(Some("/p/logs/gui-runtime.jsonl"), || {
                with_test_core(
                    None,
                    |_, _| {
                        Err(json!({"code": "core_exited", "message": "momo-core is not running"}))
                    },
                    || {
                        route_event_in(
                            &ROUTES,
                            &HOST_EVENTS,
                            "app.childProcessGone",
                            json!({"type": "GPU", "reason": "crashed", "launchDecision": {"relaunch": true, "log": {"source": "gpu-fallback", "message": "m"}}}),
                        );
                    },
                )
            });
        });
        assert_eq!(relaunched.recv(), Ok(()));
        assert_eq!(relaunched.recv(), Ok(()));
        assert!(relaunched.recv().is_err());
        assert!(take().is_empty());
    }

    #[test]
    fn tray_run_update_is_run_by_the_cores_updater_not_node() {
        let _ = take();
        let ((), calls) = with_test_core(
            None,
            |_, _| Ok(Value::Null),
            || {
                for action in ["check", "download", "install", "apply", "nonsense"] {
                    route_event_in(
                        &ROUTES,
                        &HOST_EVENTS,
                        "tray.runUpdate",
                        json!({"action": action}),
                    );
                }
                route_event_in(&ROUTES, &HOST_EVENTS, "tray.runUpdate", json!({}));
            },
        );
        // serveTray's `runUpdate` ran only these three; the core maps each to main's call (app_update `tray_run`).
        assert_eq!(
            calls,
            vec![
                ("appUpdate.run".to_owned(), json!({"action": "check"})),
                ("appUpdate.run".to_owned(), json!({"action": "download"})),
                ("appUpdate.run".to_owned(), json!({"action": "install"})),
            ]
        );
        assert!(take().is_empty());
    }

    #[test]
    fn close_to_tray_notice_shown_is_stored_by_the_core_not_node() {
        let _ = take();
        let ((), calls) = with_test_core(
            Some("/profile/prefs.json"),
            |_, _| Ok(json!({"value": true})),
            || {
                route_event_in(
                    &ROUTES,
                    &HOST_EVENTS,
                    "app.closeToTrayNoticeShown",
                    json!({}),
                );
            },
        );
        assert_eq!(
            calls,
            vec![(
                "prefs.update".to_owned(),
                json!({"file": "/profile/prefs.json", "key": "closeToTrayNoticeShown", "value": true}),
            )]
        );
        assert!(take().is_empty());
        // Before `route_core` named `<userData>` there is nothing to write to: the core is not asked, Node neither.
        let ((), calls) = with_test_core(
            None,
            |_, _| Ok(Value::Null),
            || {
                route_event_in(
                    &ROUTES,
                    &HOST_EVENTS,
                    "app.closeToTrayNoticeShown",
                    json!({}),
                );
            },
        );
        assert!(calls.is_empty());
        assert!(take().is_empty());
    }

    #[test]
    fn folder_prompt_shows_one_notice_opening_full_disk_access_and_stores_the_pref() {
        use crate::labels::Lang;
        use crate::notification_popup::window::{NotifyIconPolicy, test_click, with_test_capture};

        let _lang_guard = LANG_TEST_LOCK.relock();
        let _ = take();
        let prompt = json!({"service": "kTCCServiceSystemPolicyDocumentsFolder", "responsible": "com.seuput.momo"});
        for (lang, title, body_start) in [
            (
                Lang::En,
                "macOS keeps asking about folders",
                "Sessions read your Documents",
            ),
            (
                Lang::Ko,
                "macOS가 폴더 접근을 계속 물어봐요",
                "세션이 문서·데스크탑·다운로드",
            ),
        ] {
            crate::tray::set_language(lang);
            let shown_once = AtomicBool::new(false);
            let (((), calls), shown) =
                with_test_capture(Some(NotifyIconPolicy::SystemIcon), || {
                    with_test_core(
                        Some("/profile/prefs.json"),
                        |_, _| Ok(json!({"value": true})),
                        || {
                            folder_prompt_once(&shown_once, &prompt);
                            // The watch may still read a dialog or two before it stops: no second notice, no write.
                            folder_prompt_once(&shown_once, &prompt);
                        },
                    )
                });
            assert_eq!(
                calls,
                vec![(
                    "prefs.update".to_owned(),
                    json!({"file": "/profile/prefs.json", "key": "folderAccessNoticeShown", "value": true}),
                )]
            );
            assert_eq!(shown.len(), 1);
            assert_eq!(shown[0].title, title);
            assert!(shown[0].body.starts_with(body_start), "{}", shown[0].body);
            assert_ne!(shown[0].id & NATIVE_ID, 0);
            // Its click opens Full Disk Access, once; a click of an id it never showed opens nothing.
            assert_eq!(test_click(shown[0].id), vec![FULL_DISK_ACCESS_PANE]);
            assert!(test_click(shown[0].id).is_empty());
            assert!(take().is_empty());
        }
        crate::tray::set_language(Lang::En);
    }

    #[test]
    fn folder_prompt_never_reaches_node() {
        use crate::notification_popup::window::{NotifyIconPolicy, with_test_capture};

        let _ = take();
        let (((), _calls), _shown) = with_test_capture(Some(NotifyIconPolicy::Off), || {
            with_test_core(
                Some("/profile/prefs.json"),
                |_, _| Ok(json!({"value": true})),
                || {
                    for _ in 0..2 {
                        route_event_in(
                            &ROUTES,
                            &HOST_EVENTS,
                            "system.folderPrompt",
                            json!({"service": "kTCCServiceSystemPolicyDesktopFolder", "responsible": "com.seuput.momo"}),
                        );
                    }
                },
            )
        });
        assert!(take().is_empty());
        assert!(FOLDER_NOTICE_SHOWN.load(Ordering::SeqCst));
    }

    #[test]
    fn native_ids_never_collide_with_the_hosts() {
        let a = native_id();
        let b = native_id();
        assert_ne!(a, b);
        assert_ne!(a & NATIVE_ID, 0);
        assert_ne!(b & NATIVE_ID, 0);
    }
}
