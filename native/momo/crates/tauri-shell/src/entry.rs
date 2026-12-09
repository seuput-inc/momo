//! The app's entry points (docs/rust-node-removal.md, W2): a second launch, macOS `open-url`/`open-file` and the Dock's
//! `activate`, the window shortcut, and the `momo://` links they carry; and the windows the app menu and the tray act on
//! (W3). The shell decides which window shows, a folder's included: it resolves the path and finds the window on it from
//! the cwds Node tells it (`window.cwd`, `app_window::cwd`). A window it does not have it asks Node for
//! (`session.spawnWindow`), which owns the windows' tabs.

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
/// How long an open waits for Node's window before the next open goes on.
const NODE_WAIT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq)]
pub enum Open {
    Link(String),
    /// A folder to show: the window already on it, else a new one there ([`resolve_absolute`], [`window_on`]).
    Path(String),
    /// A second launch with nothing to open: the target window comes forward.
    Show,
    /// A Dock click or the shortcut with no window left.
    Spawn,
    /// New Window: a window in this window's project (its cwd as Node told it, else none).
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
/// before Node serves its two commands (`session.ready`) wait and run after, in order; a spawn then is dropped, as the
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

/// Node's `session.ready`: its startup windows exist and it answers `session.*`.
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
    let approved = runtime().quit.lock().expect("quit chain").approved();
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

/// Runs `f` on the UI thread and waits for it; None once the event loop is gone.
fn on_ui<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (send, receive) = mpsc::channel();
    runtime()
        .app
        .run_on_main_thread(move || {
            let _ = send.send(f());
        })
        .ok()?;
    receive.recv().ok()
}

fn ask_node(method: &str, params: Value) -> Value {
    native_sink::request_blocking(method, params, NODE_WAIT).unwrap_or_else(|error| {
        log::log(
            "entry.node_failed",
            json!({"method":method,"code":error.code,"error":error.message}),
        );
        Value::Null
    })
}

/// A new window from Node: at `cwd`, else with none (the saved layout, or the app's workspace).
fn spawn_window(cwd: Option<String>) -> Option<u64> {
    let params = cwd.map_or_else(|| json!({}), |cwd| json!({"cwd":cwd}));
    ask_node("session.spawnWindow", params)["win"].as_u64()
}

/// The cwd Node last told for window `win` (`window.cwd`): New Window opens beside it in that project.
fn window_cwd(
    pages: &[(u64, u64)],
    win: u64,
    cwd_of: impl Fn(u64) -> Option<String>,
) -> Option<String> {
    let (_, wc) = pages.iter().find(|(w, _)| *w == win)?;
    cwd_of(*wc)
}

/// The first window (in the order they were made) whose cwd is `cwd`, as main's `openPath` found it among
/// `getAllWindows()` by `recordFor(win).cwd === target`.
fn window_on(
    pages: &[(u64, u64)],
    cwd: &str,
    cwd_of: impl Fn(u64) -> Option<String>,
) -> Option<u64> {
    pages
        .iter()
        .find(|(_, wc)| cwd_of(*wc).as_deref() == Some(cwd))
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
            match window_on(&app_pages(), &target, crate::app_window::cwd) {
                Some(win) => {
                    on_ui(move || reveal(win));
                }
                None => {
                    spawn_window(Some(target));
                }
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
            spawn_window(window_cwd(&app_pages(), from, crate::app_window::cwd));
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
    fn a_folder_finds_the_first_window_on_it_and_new_window_its_project() {
        let cwds: HashMap<u64, String> = [
            (11, "/work".to_owned()),
            (12, "/other".to_owned()),
            (13, "/work".to_owned()),
        ]
        .into();
        let cwd_of = |wc: u64| cwds.get(&wc).cloned();
        // (win, wc) by window id, as `app_pages` lists them; wc 14 has not been told its cwd yet.
        let pages = [(1, 11), (2, 12), (3, 13), (4, 14)];
        assert_eq!(window_on(&pages, "/work", cwd_of), Some(1));
        assert_eq!(window_on(&pages, "/other", cwd_of), Some(2));
        assert_eq!(window_on(&pages[2..], "/work", cwd_of), Some(3));
        assert_eq!(window_on(&pages, "/work/", cwd_of), None);
        assert_eq!(window_on(&pages, "/elsewhere", cwd_of), None);
        assert_eq!(window_on(&[], "/work", cwd_of), None);
        assert_eq!(window_cwd(&pages, 2, cwd_of).as_deref(), Some("/other"));
        // A window with no cwd told, or one gone: New Window opens as with no window chosen.
        assert_eq!(window_cwd(&pages, 4, cwd_of), None);
        assert_eq!(window_cwd(&pages, 9, cwd_of), None);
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
