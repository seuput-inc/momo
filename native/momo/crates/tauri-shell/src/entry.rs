//! The app's entry points (docs/rust-node-removal.md, W2): a second launch, macOS `open-url`/`open-file` and the Dock's
//! `activate`, the window shortcut, and the `momo://` links they carry; and the windows the app menu and the tray act on
//! (W3). The shell resolves a folder and matches its live windows against the core pool's current cwds. Initial and subsequent windows use the same
//! desktop owner and the same quit gate.

use crate::{log, native_sink, page_push, registry::Identity, runtime};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::Duration;

/// The app's custom URL scheme (`momo://`).
const LINK_SCHEME: &str = "momo";
/// `IPC_EVENTS.DEEP_LINK` (src/shared/ipc-types.ts).
const DEEP_LINK: &str = "deep-link";
/// `IPC_EVENTS.MENU_ACTION` (src/shared/ipc-types.ts).
const MENU_ACTION: &str = "menu:action";
/// How long an open waits for a window before the next open goes on.
const DESKTOP_WAIT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq)]
pub enum Open {
    Link(String),
    /// A folder to show: the window already on it, else a new one there ([`resolve_absolute`], [`window_projects`]).
    Path(String),
    /// A second launch with nothing to open: the target window comes forward.
    Show,
    /// A Dock click or the shortcut with no window left.
    Spawn,
    /// New Window: a window in this window's project (its cwd in the pool, else none).
    Window(u64),
    /// A menu item for a page with no window left: a new window's page gets `{action}` once it is up.
    Menu(Value),
}

impl Open {
    /// Only opens a window: dropped before `session.ready`, as the startup is opening its windows anyway.
    fn spawns(&self) -> bool {
        matches!(self, Open::Spawn | Open::Window(_) | Open::Menu(_))
    }
}

/// What `momo://` asks of the page.
#[derive(Debug, PartialEq)]
pub enum Link {
    /// A URL that asks nothing: the window still comes forward.
    Show,
    NewSession,
    Session(String),
}

/// A URL as `new URL()` reads it; None when it is not one or its scheme is not [`LINK_SCHEME`]. The first segment of
/// `scheme://` is the host, compared in any case; `momo://session/<id>` takes the path without its outer slashes.
pub fn parse(url: &str) -> Option<Link> {
    let parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() != LINK_SCHEME {
        return None;
    }
    Some(
        match parsed
            .host_str()
            .unwrap_or_default()
            .to_lowercase()
            .as_str()
        {
            "new" => Link::NewSession,
            "session" => match parsed.path().trim_matches('/') {
                "" => Link::Show,
                id => Link::Session(id.to_owned()),
            },
            _ => Link::Show,
        },
    )
}

impl Link {
    fn payload(&self) -> Option<Value> {
        match self {
            Link::Show => None,
            Link::NewSession => Some(json!({"action":"new-session"})),
            Link::Session(id) => Some(json!({"action":"switch-session","sessionId":id})),
        }
    }
}

/// `startup::second_instance`'s request.
pub fn launched(request: &Value) -> Option<Open> {
    let text = |key: &str| request[key].as_str().map(str::to_owned);
    match request["kind"].as_str()? {
        "url" => text("url").map(Open::Link),
        "path" => text("path").map(Open::Path),
        "focus" => Some(Open::Show),
        _ => None,
    }
}

/// A macOS open: a file URL is a folder or file to open, anything else a link.
#[cfg(any(target_os = "macos", test))]
fn opened(url: &tauri::Url) -> Open {
    match url.to_file_path() {
        Ok(path) if url.scheme() == "file" => Open::Path(path.to_string_lossy().into_owned()),
        _ => Open::Link(url.to_string()),
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, PartialEq)]
enum Activate {
    Spawn,
    Show,
    Ignore,
}

/// A Dock click opens a window when none is left and brings a hidden one back. Once a quit is approved it does neither:
/// the services are torn down (or going down), and a window restored on them cannot open a paired host's tab, which then
/// leaves the saved layout (21 Oct 2026: an update restart's first quit stalled and the Dock click rebuilt the session
/// on a disposed `RemoteDevices`).
#[cfg(any(target_os = "macos", test))]
fn activate_action(quit_approved: bool, windows: usize, any_visible: bool) -> Activate {
    if quit_approved || (windows > 0 && any_visible) {
        Activate::Ignore
    } else if windows == 0 {
        Activate::Spawn
    } else {
        Activate::Show
    }
}

/// One open at a time, in arrival order: the next must see the window the one before it asked Node for. Opens that come
/// before Node serves the spawn command (`session.ready`) wait and run after, in order; a spawn then is dropped, as the
/// startup is opening its windows anyway.
struct Queue {
    send: mpsc::Sender<Open>,
    ready: AtomicBool,
    go: Mutex<Option<mpsc::Sender<()>>>,
}

impl Queue {
    fn start(run: impl Fn(Open) + Send + 'static) -> Self {
        let (send, opens) = mpsc::channel();
        let (go, ready) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("entry".into())
            .spawn(move || {
                if ready.recv().is_ok() {
                    opens.into_iter().for_each(run);
                }
            })
            .expect("entry thread");
        Self {
            send,
            ready: AtomicBool::new(false),
            go: Mutex::new(Some(go)),
        }
    }

    fn push(&self, open: Open) {
        if open.spawns() && !self.ready.load(Ordering::SeqCst) {
            return;
        }
        let _ = self.send.send(open);
    }

    fn ready(&self) {
        self.ready.store(true, Ordering::SeqCst);
        if let Some(go) = self.go.lock().expect("entry queue").take() {
            let _ = go.send(());
        }
    }
}

static QUEUE: LazyLock<Queue> = LazyLock::new(|| Queue::start(run));

pub fn push(open: Open) {
    QUEUE.push(open);
}

/// The startup windows are attached. The entry thread may now serve queued opens.
pub fn ready() {
    QUEUE.ready();
}

#[cfg(target_os = "macos")]
pub fn opened_url(url: &tauri::Url) {
    push(opened(url));
}

/// The Dock was clicked (`applicationShouldHandleReopen`). UI thread.
#[cfg(target_os = "macos")]
pub fn activate() {
    let windows = app_windows();
    let any_visible = windows
        .iter()
        .any(|(_, window)| window.is_visible().unwrap_or(false));
    let approved = quit_approved();
    match activate_action(approved, windows.len(), any_visible) {
        Activate::Spawn => push(Open::Spawn),
        Activate::Show => {
            if let Some(win) = target(&windows) {
                reveal(win);
            }
        }
        Activate::Ignore => {}
    }
}

/// The window shortcut: the focused app window hides, or shows when hidden; else the first window comes forward; else
/// one opens. UI thread.
fn toggle() {
    let windows = app_windows();
    if let Some((win, window)) = windows
        .iter()
        .find(|(_, window)| crate::window_focused(window).unwrap_or(false))
    {
        if window.is_visible().unwrap_or(false) {
            op(*win, "hide");
        } else {
            op(*win, "show");
            op(*win, "focus");
        }
    } else if let Some((win, _)) = windows.first() {
        op(*win, "show");
        op(*win, "focus");
    } else {
        push(Open::Spawn);
    }
}

/// The live app windows, oldest first (Node's `getAllWindows`; the first is its `getMainWindow`).
pub fn app_windows() -> Vec<(u64, tauri::WebviewWindow)> {
    app_pages()
        .into_iter()
        .filter_map(|(win, wc)| Some((win, crate::window_for_wc(wc).ok()?)))
        .collect()
}

/// Each app window and its page's webContents id, by window id: the order the windows were made in.
fn app_pages() -> Vec<(u64, u64)> {
    let mut pages: Vec<(u64, u64)> = runtime()
        .registry
        .lock()
        .expect("registry")
        .app_documents()
        .filter_map(|id| Some((id.win?, id.wc)))
        .collect();
    pages.sort_unstable();
    pages
}

/// What a menu or a launch acts on (Node's `getTargetWindow`): the focused app window, else the first.
pub fn target(windows: &[(u64, tauri::WebviewWindow)]) -> Option<u64> {
    windows
        .iter()
        .find(|(_, window)| crate::window_focused(window).unwrap_or(false))
        .or(windows.first())
        .map(|(win, _)| *win)
}

/// Through `win.op`, so Node's mirror of the window hears it as it heard its own calls.
pub fn op(win: u64, name: &str) {
    if let Err(error) = crate::win_op(&json!({"winId":win,"op":name,"args":{}})) {
        log::log(
            "entry.window_failed",
            json!({"winId":win,"op":name,"error":error.message}),
        );
    }
}

/// Brings a window forward the way a launch from the Start menu or the Dock expects: a window hidden to the tray comes
/// back, a minimized one is restored.
fn reveal(win: u64) {
    let minimized = crate::window_for_win(win)
        .and_then(|window| window.is_minimized().map_err(crate::failed))
        .unwrap_or(false);
    if minimized {
        op(win, "restore");
    }
    op(win, "show");
    op(win, "focus");
}

/// A menu item for the page: the target window's page gets `{action}`; with no window left, one opens and its page gets
/// it once it is up (Node's `sendMenuAction`). UI thread.
pub fn menu_action(action: &str) {
    let payload = json!({"action":action});
    match target(&app_windows()) {
        Some(win) => deliver(win, MENU_ACTION, payload),
        None => push(Open::Menu(payload)),
    }
}

/// New Window: in the target window's project, else as a Dock click opens one. UI thread.
pub fn new_window() {
    push(target(&app_windows()).map_or(Open::Spawn, Open::Window));
}

/// Close Window: the target window closes as its own close button closes it, so the last one may hide to the tray
/// (last_close.rs). UI thread.
pub fn close_target() {
    let Some(win) = target(&app_windows()) else {
        return;
    };
    if let Err(error) = crate::window_for_win(win).and_then(|w| w.close().map_err(crate::failed)) {
        log::log(
            "entry.window_failed",
            json!({"winId":win,"op":"close","error":error.message}),
        );
    }
}

/// Do not block setup: the core asks the UI thread to create each reserved WebView.
pub(crate) fn start_desktop() -> std::io::Result<()> {
    crate::native_services::watchdog::startup::desktop_started();
    let args: Vec<_> = std::env::args_os().collect();
    let (launch, state) = crate::launch_protection::LaunchProtection::start(
        &runtime().user_data,
        crate::wall_clock_ms(),
        (runtime().packaged && std::env::var("MOMO_HEADLESS").as_deref() != Ok("1"))
            || std::env::var("MOMO_LAUNCH_GUARD").as_deref() == Ok("1"),
        args.iter().any(|s| s == "--enable-gpu"),
        args.iter().any(|s| s == "--disable-gpu"),
    );
    let _ = crate::LAUNCH.set(Mutex::new(launch));
    // The WebView configuration takes an immutable copy before the first page.
    // Declare both schemes here, then enable media only on the app partition.
    crate::init_app(&json!({
        "disableHardwareAcceleration":state["software"],
        "switches":args.iter().filter_map(|arg|arg.to_str()?.strip_prefix("--").map(|name|[name])).collect::<Vec<_>>(),
        "schemes":[{"scheme":"momo-media"},{"scheme":"omp-visual"}],
    }))
    .map_err(std::io::Error::other)?;
    std::thread::Builder::new()
        .name("desktop-start".into())
        .spawn(move || {
            if let Err(error) = open_initial_windows() {
                log::log(
                    "desktop.start_failed",
                    json!({"code":error.code,"error":error.message}),
                );
                if !quit_approved() && !crate::lifecycle::EXITING.swap(true, Ordering::SeqCst) {
                    crate::exit_after_preview(1, None);
                }
                return;
            }
            if state["guard"] == true {
                std::thread::sleep(Duration::from_millis(
                    state["stableAfterMs"].as_u64().unwrap_or(20_000),
                ));
                if let Some(launch) = crate::LAUNCH.get() {
                    launch
                        .lock()
                        .expect("launch protection")
                        .apply("stable", &Value::Null);
                }
            }
        })?;
    Ok(())
}

fn open_initial_windows() -> Result<(), crate::wire::WireError> {
    let (send, receive) = mpsc::channel();
    let _ = crate::sessions::dispatch(crate::host::Call::local(
        "session.op",
        json!({"partition":"app","op":"handleScheme","args":{"scheme":"momo-media"}}),
        move |answer| {
            let _ = send.send(answer);
        },
    ));
    receive
        .recv_timeout(DESKTOP_WAIT)
        .map_err(crate::failed)??;
    let profile = &runtime().user_data;
    let previous =
        crate::native_services::diagnostic_logs::previous_run_end(profile, std::process::id());
    let reports = crate::native_services::watchdog::consume_reports(profile);
    crate::native_services::watchdog::start(profile).map_err(crate::failed)?;
    let launch = crate::cores::ensure_desktop()?;
    if previous.is_object() {
        crate::native_sink::write_runtime_line(previous);
    }
    let safe = crate::LAUNCH
        .get()
        .is_some_and(|l| l.lock().expect("launch protection").safe());
    // In prefs before the first window, which offers it once.
    if let Some(incident) =
        crate::launch_protection::incident(&reports, safe, crate::wall_clock_ms())
        && let Some(file) = crate::core_ipc::prefs_file()
        && let Err(error) = crate::cores::call(
            "prefs.update",
            json!({"file":file,"key":"launchIncident","value":incident}),
        )
    {
        log::log("launch.incident_failed", json!({"error":error.message}));
    }
    if let Value::Array(reports) = reports {
        for report in reports {
            crate::native_sink::write_runtime_line(report);
        }
    }
    let lang = launch["language"]
        .as_str()
        .and_then(crate::labels::Lang::parse)
        .unwrap_or_default();
    crate::tray::set_language(lang);
    crate::ui::menu(move || crate::app_menu::install(lang));
    let presence = if launch["explicit"] == true {
        Value::Null
    } else {
        crate::update_receipt::relaunch_presence(&runtime().user_data, crate::wall_clock_ms())
    };
    for request in launch["windows"].as_array().into_iter().flatten() {
        let mut request = request.clone();
        request["presence"] = presence.clone();
        crate::window_create::spawn(request)?;
    }
    if crate::window_create::snapshots().is_empty() && !quit_approved() {
        crate::window_create::spawn(json!({"skipLayout":true,"presence":presence}))?;
    }
    crate::cores::call("desktop.window", json!({"action":"ready"}))?;
    #[cfg(target_os = "macos")]
    if presence == "hidden" {
        crate::ui::run(|| {
            let _ = runtime().app.hide();
        });
    }
    crate::tray::create();
    ready();
    log::log(
        "desktop.ready",
        json!({"pid":launch["pid"],"generation":launch["generation"],
        "windows":crate::window_create::snapshots().len()}),
    );
    Ok(())
}

/// Runs `f` on the UI thread and waits for it; None once the event loop is gone.
pub(crate) fn on_ui<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (send, receive) = mpsc::channel();
    runtime()
        .app
        .run_on_main_thread(move || {
            let _ = send.send(f());
        })
        .ok()?;
    receive.recv().ok()
}

fn ask_desktop(method: &str, params: Value) -> Value {
    native_sink::request_blocking(method, params, DESKTOP_WAIT).unwrap_or_else(|error| {
        log::log(
            "entry.request_failed",
            json!({"method":method,"code":error.code,"error":error.message}),
        );
        Value::Null
    })
}

pub(crate) fn quit_approved() -> bool {
    runtime().quit.lock().expect("quit chain").approved()
}

/// A new window: at `cwd`, else with none (the saved layout, or the app's workspace).
fn spawn_window(cwd: Option<String>) -> Option<u64> {
    if quit_approved() {
        return None;
    }
    let params = cwd.map_or_else(|| json!({}), |cwd| json!({"cwd":cwd}));
    ask_desktop("session.spawnWindow", params)["win"].as_u64()
}

/// Reads the projects of the supplied live windows in one hub turn, on the entry queue's thread. A failed read
/// must not turn an open of an existing project into a duplicate window.
fn window_projects(pages: &[(u64, u64)]) -> Option<Vec<(u64, String)>> {
    if pages.is_empty() {
        return Some(Vec::new());
    }
    // A new core can answer a read part-way through restoring the windows. Do not
    // mistake an unregistered cwd for a different project and open a duplicate.
    if let Err(error) = crate::cores::ensure_desktop() {
        log::log(
            "entry.reconnect_failed",
            json!({"code":error.code,"error":error.message}),
        );
        return None;
    }
    let windows: Vec<u64> = pages.iter().map(|(_, wc)| *wc).collect();
    let params = json!({ "windows": windows });
    let read = crate::core_ipc::call_method("pool.windowCwds", params.clone())
        .and_then(|call| call.blocking_wait_for(DESKTOP_WAIT))
        .map(|result| result.unwrap_or(Value::Null));
    let read = projects_after_core_loss(read, quit_approved, || {
        ask_desktop("session.restoreWindowCwds", params)
    })
    .and_then(|result| {
        serde_json::from_value(result).map_err(|error| json!({"message": error.to_string()}))
    })
    .and_then(|cwds| match_projects(pages, cwds));
    read.map_err(|error| log::log("entry.projects_failed", json!({"error":error})))
        .ok()
}

/// A loss between the readiness check and the read uses the desktop owner's recovery
/// route. Both paths return positional cwd values for the same page ids.
fn projects_after_core_loss(
    read: Result<Value, Value>,
    quitting: impl Fn() -> bool,
    restore: impl FnOnce() -> Value,
) -> Result<Value, Value> {
    match read {
        Err(error)
            if matches!(error["code"].as_str(), Some("core_exited" | "no_instance"))
                && !quitting() =>
        {
            let folders = restore();
            if folders.is_null() || quitting() {
                Err(error)
            } else {
                Ok(folders)
            }
        }
        result => result,
    }
}

fn match_projects(
    pages: &[(u64, u64)],
    cwds: Vec<Option<String>>,
) -> Result<Vec<(u64, String)>, Value> {
    if cwds.len() != pages.len() {
        return Err(json!({"message": "Missing window folder results"}));
    }
    Ok(pages
        .iter()
        .zip(cwds)
        .filter_map(|((win, _), cwd)| Some((*win, cwd?)))
        .collect())
}

/// The first live window with exactly the normalized target folder, in creation order.
fn window_on(projects: &[(u64, String)], target: &str) -> Option<u64> {
    projects
        .iter()
        .find(|(_, cwd)| cwd == target)
        .map(|(win, _)| *win)
}

/// Node's `isAbsolute(path) ? resolve(path) : null` for the platform (`path.win32` when `windows`): the segments
/// normalized lexically (`.` dropped, `..` up to the root, repeated and trailing separators gone), never touching the
/// disk. A relative path resolves against the launcher's cwd, which is never the workspace the person pointed at, so it
/// is refused. On Windows a rooted path without a drive (`\work`) takes `current_drive`, as Node took the process's;
/// a UNC root missing its share (`\\server`), which Node read as a rooted `\server`, is refused.
fn resolve_absolute(path: &str, windows: bool, current_drive: Option<&str>) -> Option<String> {
    fn segments<'a>(rest: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
        let mut kept = Vec::new();
        for segment in rest {
            match segment {
                "" | "." => {}
                ".." => {
                    kept.pop();
                }
                name => kept.push(name),
            }
        }
        kept
    }
    if !windows {
        return path
            .starts_with('/')
            .then(|| format!("/{}", segments(path.split('/')).join("/")));
    }
    let separator = |c: char| c == '/' || c == '\\';
    let mut chars = path.chars();
    let (root, rest) = match (chars.next(), chars.next(), chars.next()) {
        (Some(a), Some(b), _) if separator(a) && separator(b) => {
            // UNC: `\\server\share` is the root and must name both.
            let mut parts = path[2..].split(separator);
            let (server, share) = (parts.next()?, parts.next()?);
            if server.is_empty() || share.is_empty() {
                return None;
            }
            (format!("\\\\{server}\\{share}"), parts.collect::<Vec<_>>())
        }
        (Some(drive), Some(':'), Some(sep)) if drive.is_ascii_alphabetic() && separator(sep) => {
            (path[..2].to_owned(), path[3..].split(separator).collect())
        }
        (Some(sep), _, _) if separator(sep) => (
            current_drive?.to_owned(),
            path[1..].split(separator).collect(),
        ),
        _ => return None,
    };
    Some(format!("{root}\\{}", segments(rest.into_iter()).join("\\")))
}

/// One open, on the queue's thread.
fn run(open: Open) {
    match open {
        Open::Link(url) => {
            let Some(link) = parse(&url) else {
                return;
            };
            let main = on_ui(|| app_windows().first().map(|(win, _)| *win)).flatten();
            let Some(win) = main.or_else(|| spawn_window(None)) else {
                return;
            };
            on_ui(move || {
                op(win, "show");
                op(win, "focus");
                if let Some(payload) = link.payload() {
                    deliver(win, DEEP_LINK, payload);
                }
            });
        }
        Open::Path(path) => {
            let drive = cfg!(windows)
                .then(|| std::env::current_dir().ok())
                .flatten()
                .and_then(|dir| dir.to_str().and_then(|d| d.get(..2)).map(str::to_owned));
            let Some(target) = resolve_absolute(&path, cfg!(windows), drive.as_deref()) else {
                log::log("entry.path_refused", json!({"path":path}));
                return;
            };
            let Some(projects) = window_projects(&app_pages()) else {
                return;
            };
            if let Some(win) = window_on(&projects, &target) {
                on_ui(move || reveal(win));
            } else {
                spawn_window(Some(target));
            }
        }
        Open::Show => {
            on_ui(|| {
                if let Some(win) = target(&app_windows()) {
                    reveal(win);
                }
            });
        }
        Open::Spawn => {
            spawn_window(None);
        }
        Open::Window(from) => {
            let pages = app_pages();
            let source = pages.into_iter().find(|(win, _)| *win == from);
            let Some(projects) = window_projects(source.as_slice()) else {
                return;
            };
            spawn_window(projects.into_iter().next().map(|(_, cwd)| cwd));
        }
        Open::Menu(payload) => {
            if let Some(win) = spawn_window(None) {
                on_ui(move || deliver(win, MENU_ACTION, payload));
            }
        }
    }
}

/// A push for a page: its channel and payload.
type Push = (&'static str, Value);

/// Pushes for a window whose page has not started its app document yet (a window just spawned), by webContents id.
static AWAITING: LazyLock<Mutex<HashMap<u64, Vec<Push>>>> = LazyLock::new(Mutex::default);

/// Sends the push to the window's app document through its outbox, which holds it until the page is ready; a window
/// still before its first app document gets it on that document.
fn deliver(win: u64, channel: &'static str, payload: Value) {
    let page = {
        let registry = runtime().registry.lock().expect("registry");
        registry.by_window(win).and_then(|page| {
            let loaded = crate::trusted_url(&page.url) && !crate::profile_bootstrap(&page.url);
            Some((registry.app_document(page.identity.wc)?, loaded))
        })
    };
    match page {
        Some((id, true)) => send(id, channel, payload),
        Some((id, false)) => AWAITING
            .lock()
            .expect("awaiting pushes")
            .entry(id.wc)
            .or_default()
            .push((channel, payload)),
        None => {}
    }
}

/// An app document started in a window: the pushes that waited for it.
pub fn document_started(id: Identity) {
    let pushes = AWAITING.lock().expect("awaiting pushes").remove(&id.wc);
    for (channel, payload) in pushes.into_iter().flatten() {
        send(id, channel, payload);
    }
}

/// The window closed before its page started.
pub fn forget(wc: u64) {
    AWAITING.lock().expect("awaiting pushes").remove(&wc);
}

fn send(id: Identity, channel: &'static str, payload: Value) {
    if let Err(error) = page_push::enqueue(id, channel, &[payload], None) {
        log::log(
            "entry.push_failed",
            json!({"wcId":id.wc,"channel":channel,"error":error.message}),
        );
    }
}

/// `window.toggle` (src/shared/hotkeys.ts): the one system-wide shortcut, which the shell owns.
pub mod shortcut {
    use crate::{log, system};
    use serde_json::json;

    /// `nativeAccelerator("window.toggle")`; it cannot be rebound.
    const WINDOW_TOGGLE: &str = "CommandOrControl+Shift+O";
    const ID: i32 = 1;

    /// After `system::init`, on the UI thread. Another app holding the keys is logged, as Node logged it.
    pub fn register() {
        let registered = shell_core::hotkey::parse(WINDOW_TOGGLE, cfg!(target_os = "macos"))
            .is_some_and(|parsed| system::register_hotkey(ID, &parsed));
        if !registered {
            log::log("shortcut.taken", json!({"accelerator":WINDOW_TOGGLE}));
        }
    }

    /// A hotkey fired (`system.rs`'s message window). UI thread.
    pub fn fired(id: i32) {
        if id == ID {
            super::toggle();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn omp_links_read_as_main_read_them() {
        let link = |id: &str| Some(Link::Session(id.into()));
        for (url, expected) in [
            ("momo://new", Some(Link::NewSession)),
            ("momo://NEW", Some(Link::NewSession)),
            ("momo://new?from=mail", Some(Link::NewSession)),
            ("momo://session/abc-1/", link("abc-1")),
            ("momo://session//abc//", link("abc")),
            ("momo://Session/abc?x=1#y", link("abc")),
            ("momo://session/a%20b", link("a%20b")),
            ("momo://session", Some(Link::Show)),
            ("momo://session/", Some(Link::Show)),
            ("momo://elsewhere/abc", Some(Link::Show)),
            ("https://x.test", None),
            ("nope", None),
            ("", None),
        ] {
            assert_eq!(parse(url), expected, "{url}");
        }
        assert_eq!(parse(&format!("{LINK_SCHEME}:new")), Some(Link::Show));
        assert_eq!(
            Link::Session("abc".into()).payload(),
            Some(json!({"action":"switch-session","sessionId":"abc"}))
        );
        assert_eq!(
            Link::NewSession.payload(),
            Some(json!({"action":"new-session"}))
        );
        assert_eq!(Link::Show.payload(), None);
    }

    #[test]
    fn a_folder_resolves_as_node_path_resolve_did() {
        // `path.posix.resolve` / `path.win32.resolve` of an absolute path; a relative one is refused (main's `openPath`).
        for (path, expected) in [
            ("/work", Some("/work")),
            ("/work/", Some("/work")),
            ("//work//a/./b/../c/", Some("/work/a/c")),
            ("/../..", Some("/")),
            ("/", Some("/")),
            ("/a b/c", Some("/a b/c")),
            ("work", None),
            ("./work", None),
            ("", None),
            ("C:\\work", None),
        ] {
            assert_eq!(
                resolve_absolute(path, false, None).as_deref(),
                expected,
                "{path}"
            );
        }
        for (path, expected) in [
            ("C:/work", Some(r"C:\work")),
            ("c:\\work\\", Some(r"c:\work")),
            ("C:\\work\\.\\a\\..\\b//c", Some(r"C:\work\b\c")),
            ("C:\\", Some(r"C:\")),
            ("C:\\..\\..", Some(r"C:\")),
            ("\\\\server\\share\\a\\..\\b", Some(r"\\server\share\b")),
            ("//server/share", Some(r"\\server\share\")),
            ("\\\\server\\share\\..", Some(r"\\server\share\")),
            ("\\work\\a", Some(r"D:\work\a")),
            ("\\\\server", None),
            ("\\\\\\share", None),
            ("C:work", None),
            ("C:", None),
            ("work", None),
            ("", None),
        ] {
            assert_eq!(
                resolve_absolute(path, true, Some("D:")).as_deref(),
                expected,
                "{path}"
            );
        }
        // Rooted without a drive and no drive known: refused rather than guessed.
        assert_eq!(resolve_absolute("\\work", true, None), None);
    }

    #[test]
    fn the_first_entry_after_core_loss_reads_the_folders_from_the_reopened_pool() {
        let folders = json!(["/work", null]);
        for code in ["core_exited", "no_instance"] {
            let result =
                projects_after_core_loss(Err(json!({"code": code})), || false, || folders.clone());
            assert_eq!(result, Ok(folders.clone()));
        }
        assert_eq!(
            projects_after_core_loss(Ok(folders.clone()), || unreachable!(), || unreachable!()),
            Ok(folders)
        );
        let other = json!({"code": "timeout"});
        assert_eq!(
            projects_after_core_loss(Err(other.clone()), || unreachable!(), || unreachable!()),
            Err(other)
        );
    }

    #[test]
    fn an_approved_quit_or_failed_recovery_never_opens_another_project() {
        use std::cell::Cell;
        let error = json!({"code":"no_instance"});
        assert_eq!(
            projects_after_core_loss(Err(error.clone()), || true, || unreachable!()),
            Err(error.clone())
        );
        assert_eq!(
            projects_after_core_loss(Err(error.clone()), || false, || Value::Null),
            Err(error.clone())
        );
        let quitting = Cell::new(false);
        assert_eq!(
            projects_after_core_loss(
                Err(error.clone()),
                || quitting.get(),
                || {
                    quitting.set(true);
                    json!(["/work"])
                }
            ),
            Err(error)
        );
    }

    #[test]
    fn pool_folders_match_the_requested_pages_in_creation_order() {
        let pages = [(1, 14), (2, 11), (3, 12), (4, 15)];
        let cwds = vec![
            Some("/work".into()),
            None,
            Some("/work".into()),
            Some("/other".into()),
        ];
        let projects = match_projects(&pages, cwds).unwrap();
        assert_eq!(
            projects,
            [
                (1, "/work".into()),
                (3, "/work".into()),
                (4, "/other".into())
            ]
        );
        assert_eq!(window_on(&projects, "/work"), Some(1));
        assert_eq!(window_on(&projects[1..], "/work"), Some(3));
        assert_eq!(window_on(&projects, "/other"), Some(4));
        assert_eq!(window_on(&projects, "/work/"), None);
        assert_eq!(window_on(&projects, "/elsewhere"), None);
        assert_eq!(window_on(&[], "/work"), None);
        assert!(match_projects(&pages, vec![]).is_err());
        assert!(match_projects(&pages[..1], vec![None]).unwrap().is_empty());
    }

    #[test]
    fn rejects_foreign_url_schemes() {
        assert_eq!(
            parse(&format!("{LINK_SCHEME}://new")),
            Some(Link::NewSession)
        );
        assert_eq!(
            parse(&format!(
                "{}://session/abc-42",
                LINK_SCHEME.to_ascii_uppercase()
            )),
            Some(Link::Session("abc-42".into()))
        );
        for foreign in [
            "javascript:alert(1)",
            "http://new",
            "https://session/abc",
            "file:///etc/passwd",
            "other://new",
            "other://session/abc",
        ] {
            assert_eq!(parse(foreign), None, "{foreign}");
        }
    }

    #[test]
    fn a_dock_click_spawns_shows_or_ignores() {
        assert_eq!(activate_action(false, 0, false), Activate::Spawn);
        assert_eq!(activate_action(false, 2, false), Activate::Show);
        assert_eq!(activate_action(false, 2, true), Activate::Ignore);
        // An approved quit never rebuilds a window: a restore on torn-down services drops tabs from the saved layout.
        assert_eq!(activate_action(true, 0, false), Activate::Ignore);
        assert_eq!(activate_action(true, 2, false), Activate::Ignore);
    }

    #[test]
    fn a_second_launch_opens_its_link_its_folder_or_the_window() {
        assert_eq!(
            launched(&json!({"kind":"url","url":"momo://new"})),
            Some(Open::Link("momo://new".into()))
        );
        assert_eq!(
            launched(&json!({"kind":"path","path":"C:/work"})),
            Some(Open::Path("C:/work".into()))
        );
        assert_eq!(launched(&json!({"kind":"focus"})), Some(Open::Show));
        assert_eq!(launched(&json!({"kind":"url"})), None);
        assert_eq!(launched(&json!({"kind":"other"})), None);
        // The setup's second start after an update shows nothing: the relaunch keeps how the app sat.
        assert_eq!(
            launched(&shell_core::startup::second_instance(&[
                "Momo.exe".into(),
                "--updated".into()
            ])),
            None
        );
    }

    #[test]
    fn a_macos_open_of_a_file_url_is_a_path() {
        let folder = std::env::temp_dir();
        let url = tauri::Url::from_directory_path(&folder).unwrap();
        assert_eq!(
            opened(&url),
            Open::Path(url.to_file_path().unwrap().to_string_lossy().into_owned())
        );
        let link = tauri::Url::parse("momo://session/abc").unwrap();
        assert_eq!(opened(&link), Open::Link("momo://session/abc".into()));
    }

    #[test]
    fn opens_run_one_at_a_time_and_those_before_ready_replay_in_order() {
        let (seen, runs) = mpsc::channel();
        let queue = Queue::start(move |open| {
            seen.send(("start", open.clone())).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            seen.send(("end", open)).unwrap();
        });
        queue.push(Open::Link("momo://new".into()));
        queue.push(Open::Spawn);
        queue.push(Open::Window(1));
        queue.push(Open::Menu(json!({"action":"open-settings"})));
        queue.push(Open::Path("/work".into()));
        queue.push(Open::Show);
        assert!(
            runs.recv_timeout(Duration::from_millis(100)).is_err(),
            "nothing runs before ready"
        );
        queue.ready();
        queue.push(Open::Window(1));
        queue.push(Open::Menu(json!({"action":"open-settings"})));
        queue.ready();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut order = Vec::new();
        while order.len() < 10 {
            order.push(
                runs.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap(),
            );
        }
        let expected = [
            Open::Link("momo://new".into()),
            Open::Path("/work".into()),
            Open::Show,
            Open::Window(1),
            Open::Menu(json!({"action":"open-settings"})),
        ];
        let paired: Vec<_> = expected
            .iter()
            .flat_map(|open| [("start", open.clone()), ("end", open.clone())])
            .collect();
        assert_eq!(order, paired);
    }
}
