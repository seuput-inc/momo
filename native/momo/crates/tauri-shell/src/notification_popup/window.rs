//! The popup's window and page (docs/design/custom-notifications.md). Everything here runs on the UI thread.
//!
//! The window is made at the first popup and kept. It shares the app's webview environment (the same data folder and,
//! on Windows, the same browser arguments as an app window), so it starts a renderer, not a cold browser. A card that
//! arrives before its page is ready waits up to `READY_MS`, then goes to the OS banner. The page has no app preload and
//! no IPC: the shell draws through `eval(render(…))`, and the page asks by navigating to `momo-popup:`, which the
//! shell cancels. On macOS the webview's view moves into a non-activating panel (`popup_panel.rs`), and the Tauri
//! window that made it is never shown.

use crate::relock::Relock;
use std::cell::RefCell;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use crate::notify_spec::ToastSpec;
use base64::Engine;
use serde_json::{Value, json};
use tauri::webview::NewWindowResponse;
use tauri::{WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use super::{Action, CARD_HEIGHT, Card, Host, Landing, Pointer, READY_MS, Route, Stack, WIDTH};
use crate::labels::{Lang, fill, text};
use crate::log::log;
use crate::native_chrome::notification;
use crate::{entry, system, theme, tray, ui};

pub const LABEL: &str = "notification-popup";
const TICK_MS: i64 = 500;
const WRITE_RETRY_MS: u64 = 250;
const ICON: &str = include_str!("../../../../../../resources/brand/mark-tile-small.svg");

#[derive(Default)]
struct State {
    window: Option<WebviewWindow>,
    /// The macOS panel holding the page.
    #[cfg(target_os = "macos")]
    panel: isize,
    /// The page said it is up (`momo-popup:ready`).
    ready: bool,
    /// Times `write_page` sent the page.
    writes: u32,
    /// A test run's popup: never on screen, no sound, no countdown.
    hidden: bool,
    stack: Stack,
    /// Whether the pointer holds the countdown.
    pointer: Pointer,
    /// Cards that arrived before the page was ready, with when.
    early: Vec<(ToastSpec, Instant)>,
    ticking: bool,
    last_tick: Option<Instant>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// When the gear's mute ends (ms since the epoch), 0 for none.
static MUTE_UNTIL: AtomicI64 = AtomicI64::new(0);

/// How `facts["appIcon"]` shapes a shell-originated notification (`desktop.ts` `Notification.show` parity).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NotifyIconPolicy {
    /// Quiet/headless mode (`notifications == "off"`): suppress notifications completely.
    Off,
    /// Windows (`notifications == "appIcon"`): attach `appIcon.path` as the toast icon.
    AppIcon(String),
    /// macOS (`notifications == "systemIcon"`): rely on the bundle's own icon (`icon: None`).
    SystemIcon,
}

impl NotifyIconPolicy {
    pub(crate) fn from_fact(app_icon: &Value) -> Self {
        match app_icon["notifications"].as_str() {
            Some("off") => Self::Off,
            Some("appIcon") => app_icon["path"]
                .as_str()
                .map(|path| Self::AppIcon(path.to_owned()))
                .unwrap_or(Self::SystemIcon),
            _ => Self::SystemIcon,
        }
    }
}

static APP_ICON_POLICY: OnceLock<NotifyIconPolicy> = OnceLock::new();

/// Records `facts["appIcon"]` once at startup so native notifications match Node's `Notification` shim.
pub(crate) fn set_app_icon(app_icon: &Value) {
    let _ = APP_ICON_POLICY.set(NotifyIconPolicy::from_fact(app_icon));
}

#[cfg(test)]
thread_local! {
    static TEST_POLICY: RefCell<Option<NotifyIconPolicy>> = const { RefCell::new(None) };
    static TEST_SHOWN: RefCell<Option<Vec<ToastSpec>>> = const { RefCell::new(None) };
}

/// Captures `show_native` calls on the current thread during a test, optionally overriding `NotifyIconPolicy`.
#[cfg(test)]
pub(crate) fn with_test_capture<R>(
    policy: Option<NotifyIconPolicy>,
    work: impl FnOnce() -> R,
) -> (R, Vec<ToastSpec>) {
    let prev_policy = TEST_POLICY.with(|cell| cell.replace(policy));
    let prev_shown = TEST_SHOWN.with(|cell| cell.replace(Some(Vec::new())));
    let result = work();
    let shown = TEST_SHOWN
        .with(|cell| cell.replace(prev_shown))
        .unwrap_or_default();
    TEST_POLICY.with(|cell| cell.replace(prev_policy));
    (result, shown)
}

fn current_policy() -> NotifyIconPolicy {
    #[cfg(test)]
    if let Some(policy) = TEST_POLICY.with(|cell| cell.borrow().clone()) {
        return policy;
    }
    APP_ICON_POLICY
        .get()
        .cloned()
        .unwrap_or(NotifyIconPolicy::SystemIcon)
}

/// The admission service sees only the digest and timing. Sample the preceding
/// banner's result before handing off this one, including for a declined repeat.
pub(crate) fn admit_notification(params: &Value) -> Result<Value, crate::wire::WireError> {
    if current_policy() == NotifyIconPolicy::Off {
        return Ok(json!({"supported":false}));
    }
    let plan = crate::runtime()
        .notify_triage
        .lock()
        .expect("notification triage")
        .admit(params, muted())
        .ok_or_else(|| crate::wire::WireError::invalid("invalid notification admission"))?;
    Ok(
        json!({"plan":plan,"failing":super::banners_failing(),"needsInput":text(tray::language(),"notify.needsInput")}),
    )
}

struct TabBanner {
    id: u64,
    window: i64,
    tab: String,
    summary: bool,
    first: bool,
}

static TAB_BANNERS: Mutex<Vec<TabBanner>> = Mutex::new(Vec::new());

fn forget_banners(remove: impl Fn(&TabBanner) -> bool) {
    let mut close = Vec::new();
    TAB_BANNERS.relock().retain(|banner| {
        if !remove(banner) {
            return true;
        }
        close.push(banner.id);
        false
    });
    for id in close {
        notification::close_any(id);
    }
}

fn summary_text(summary: &Value, lang: Lang) -> (String, String) {
    let mut parts = Vec::new();
    for (count, key) in [
        ("finished", "batch.finished"),
        ("failed", "batch.failed"),
        ("asks", "batch.needsYou"),
    ] {
        let n = summary["counts"][count].as_u64().unwrap_or_default();
        if n == 0 {
            continue;
        }
        let key = match (count, n) {
            ("failed", _) => key.to_owned(),
            (_, 1) => format!("{key}.one"),
            _ => format!("{key}.other"),
        };
        parts.push(fill(lang, &key, &[("count", &n.to_string())]));
    }
    let titles: Vec<_> = summary["titles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let list = titles
        .iter()
        .copied()
        .take(3)
        .collect::<Vec<_>>()
        .join(", ");
    let body = if titles.len() > 3 {
        fill(
            lang,
            "batch.more",
            &[("list", &list), ("count", &(titles.len() - 3).to_string())],
        )
    } else {
        list
    };
    (parts.join(" · "), body)
}

/// A summary replaces this window's first banner. A seen tab closes only its own
/// individual banners. Do not keep click targets after a window is gone.
pub(crate) fn desktop_banner(data: &Value) {
    let window = data["windowId"].as_i64().unwrap_or_default();
    if let Some(tab) = data["seen"].as_str() {
        forget_banners(|b| !b.summary && b.tab == tab);
        return;
    }
    if data["closed"] == true {
        forget_banners(|b| b.window == window);
        return;
    }
    let summary = data["summary"].is_object();
    let (title, body) = if summary {
        forget_banners(|b| b.window == window && b.first);
        summary_text(&data["summary"], tray::language())
    } else {
        (
            data["title"].as_str().unwrap_or_default().to_owned(),
            data["body"].as_str().unwrap_or_default().to_owned(),
        )
    };
    if current_policy() == NotifyIconPolicy::Off {
        return;
    }
    let id = crate::native_sink::native_id();
    let notice = if summary { &data["summary"] } else { data };
    if let Some(tab) = notice["tabId"].as_str().filter(|t| !t.is_empty()) {
        let mut banners = TAB_BANNERS.relock();
        if data["first"] == true {
            for banner in banners.iter_mut().filter(|b| b.window == window) {
                banner.first = false;
            }
        }
        banners.push(TabBanner {
            id,
            window,
            tab: tab.into(),
            summary,
            first: data["first"] == true,
        });
    }
    show_native(id, title, body);
}

fn tab_event(id: u64, name: &str) {
    let target = {
        let mut banners = TAB_BANNERS.relock();
        let Some(pos) = banners.iter().position(|b| b.id == id) else {
            return;
        };
        banners.swap_remove(pos)
    };
    if name == "click" && target.window > 0 {
        ui::run(move || {
            let wc = target.window as u64;
            if let Ok(win) = crate::window_for_wc(wc) {
                if win.is_minimized().unwrap_or(false) {
                    let _ = win.unminimize();
                }
                let _ = win.show();
                let _ = win.set_focus();
                crate::page_push::wc_send(
                    &json!({"wcId":wc,"channel":"notification:click","args":[{"tabId":target.tab}]}),
                );
            }
        });
    }
}

/// Shows a shell-originated notification through the same popup/banner path as `notification.show`, respecting
/// `facts["appIcon"].notifications` (`"off"` is a no-op, `"appIcon"` attaches the app icon path).
pub(crate) fn show_native(id: u64, title: String, body: String) {
    let icon = match current_policy() {
        NotifyIconPolicy::Off => return,
        NotifyIconPolicy::AppIcon(path) => Some(path),
        NotifyIconPolicy::SystemIcon => None,
    };
    let spec = ToastSpec {
        id,
        title,
        body,
        icon,
        silent: false,
    };
    #[cfg(test)]
    if TEST_SHOWN.with(|cell| {
        if let Some(list) = cell.borrow_mut().as_mut() {
            list.push(spec.clone());
            true
        } else {
            false
        }
    }) {
        return;
    }
    ui::run(move || {
        show(&spec);
    });
}

/// `system:notify-test`: Settings › General's test banner, in the shell's UI language, through the route every
/// notification takes. Blocks its thread up to `TEST_WAIT_MS`.
pub(crate) fn notify_test() -> &'static str {
    let lang = tray::language();
    let id = crate::native_sink::native_id();
    super::notify_test(id, || {
        show_native(
            id,
            text(lang, "push.test.title").to_owned(),
            text(lang, "push.test.body").to_owned(),
        );
    })
}

/// What a shell-originated notification opens when clicked (`show_native_opening`), by id: dropped at its click, close
/// or failure.
static OPENS: Mutex<Vec<(u64, &'static str)>> = Mutex::new(Vec::new());

fn opens() -> MutexGuard<'static, Vec<(u64, &'static str)>> {
    OPENS.relock()
}

/// `show_native` whose click opens `url` in the system (a System Settings pane, …), as Node's `notice.on("click",
/// () => shell.openExternal(url))` did. Node still hears the notification's events, of an id it never made.
pub(crate) fn show_native_opening(id: u64, title: String, body: String, url: &'static str) {
    if current_policy() == NotifyIconPolicy::Off {
        return;
    }
    opens().push((id, url));
    show_native(id, title, body);
}

/// Notification `id`'s event for Node, after what the shell does itself: a click opens what it was shown to open, and
/// a show or failure decides `banners_failing`.
fn emit(id: u64, name: &'static str, reason: Option<String>) {
    super::heard(id, name);
    if matches!(name, "click" | "close" | "failed") {
        tab_event(id, name);
        let opened = {
            let mut opens = opens();
            let at = opens.iter().position(|(shown, _)| *shown == id);
            at.map(|at| opens.remove(at).1)
        };
        if let Some(url) = opened.filter(|_| name == "click") {
            open(url);
        }
    }
    notification::emit(id, name, reason);
}

#[cfg(test)]
thread_local! {
    static TEST_OPENED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

/// Clicks notification `id` as the popup or the banner does; answers what the click opened.
#[cfg(test)]
pub(crate) fn test_click(id: u64) -> Vec<&'static str> {
    emit(id, "click", None);
    TEST_OPENED.with(|opened| std::mem::take(&mut *opened.borrow_mut()))
}

fn open(url: &'static str) {
    #[cfg(test)]
    {
        TEST_OPENED.with(|opened| opened.borrow_mut().push(url));
    }
    #[cfg(not(test))]
    ui::run(move || {
        if let Err(error) = crate::external_open::open(url) {
            log("shell.open_external_failed", json!({"error": error}));
        }
    });
}

/// The OS banner, its events through this module's `emit`, so a banner's click opens what it should too. UI thread.
fn banner(spec: &ToastSpec) {
    #[cfg(windows)]
    use crate::sys::toast as native;
    #[cfg(target_os = "macos")]
    use crate::sys_mac::toast as native;
    match native::show(spec, emit) {
        Ok(()) => emit(spec.id, "show", None),
        Err(why) => {
            log(
                "notification.failed",
                json!({ "id": spec.id, "error": why }),
            );
            emit(spec.id, "failed", Some(why));
        }
    }
}

fn with<R>(work: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|state| work(&mut state.borrow_mut()))
}

fn mute_path() -> PathBuf {
    crate::runtime().user_data.join("notification-mute.json")
}

/// The mute a previous run left.
pub fn install() {
    if let Some(until) = std::fs::read_to_string(mute_path())
        .ok()
        .as_deref()
        .and_then(super::read_mute)
    {
        MUTE_UNTIL.store(until, Ordering::Relaxed);
    }
}

/// Whether the gear's mute holds now (also read by `app.admitNotification`). Any thread.
pub fn muted() -> bool {
    MUTE_UNTIL.load(Ordering::Relaxed) > crate::wall_clock_ms()
}

/// Keeps the mute's end where a relaunch finds it. A failed write leaves the mute in memory for this run.
fn save_mute(until: i64) {
    let path = mute_path();
    let written = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no folder"))
        .and_then(|dir| {
            std::fs::create_dir_all(dir)?;
            let mut temp = tempfile::NamedTempFile::new_in(dir)?;
            temp.write_all(super::mute_file(until).as_bytes())?;
            crate::profile_file::persist(temp, &path)
        });
    if let Err(error) = written {
        log(
            "notification.mute_save_failed",
            json!({"error": error.to_string()}),
        );
    }
}

fn host() -> Host {
    if shell_core::facts::test_notification_popup() {
        Host::Test
    } else if cfg!(windows) {
        Host::Windows
    } else {
        Host::MacOs
    }
}

#[cfg(windows)]
fn gate() -> Result<(), String> {
    crate::sys::toast::popup_gate()
}

#[cfg(not(windows))]
fn gate() -> Result<(), String> {
    Ok(())
}

/// `notification.show`: the popup's, or the OS banner through this module's `banner`, so every show and failure
/// passes `emit`. UI thread.
pub(crate) fn show(spec: &ToastSpec) {
    #[cfg(feature = "test-automation")]
    crate::test_driver::notice(&spec.title, &spec.body);
    let (route, reason) = super::route(host(), muted(), gate);
    log(
        "notification.route",
        json!({"id": spec.id, "route": route.name(), "reason": reason}),
    );
    let landing = super::land(
        route,
        || {
            with(|state| state.hidden = route == Route::Hidden);
            ensure_window()
        },
        || with(|state| state.ready),
    );
    match landing {
        Landing::Muted => emit(spec.id, "close", Some("muted".to_owned())),
        Landing::Banner => banner(spec),
        Landing::NoWindow(error) => {
            log("notification.popup.failed", json!({"error": error}));
            banner(spec);
        }
        Landing::Card => admit(spec),
        Landing::Wait => {
            with(|state| state.early.push((spec.clone(), Instant::now())));
            ui::post_delayed(READY_MS as i64 + 50, give_up_waiting);
        }
    }
}

/// Removes notification `id` if the popup holds it.
pub(crate) fn close(id: u64) -> bool {
    let (removed, waited) = with(|state| {
        let before = state.early.len();
        state.early.retain(|(spec, _)| spec.id != id);
        (state.stack.remove(id), before != state.early.len())
    });
    if removed {
        render();
    }
    removed || waited
}

fn admit(spec: &ToastSpec) {
    let at = pointer();
    let hidden = with(|state| {
        if state.stack.is_empty() {
            state.pointer.appeared(at);
        }
        state
            .stack
            .push(Card::new(spec.id, &spec.title, &spec.body));
        state.hidden
    });
    emit(spec.id, "show", None);
    if !hidden && !spec.silent {
        #[cfg(windows)]
        crate::sys::toast::play_default_sound();
        #[cfg(target_os = "macos")]
        // The person's alert sound, as a banner with sound plays one.
        crate::sys_mac::shellops::beep();
    }
    render();
    if !hidden {
        start_ticking();
    }
}

/// The cards still waiting for a page that never got ready go to the OS banner.
fn give_up_waiting() {
    let late = with(|state| {
        let (late, keep) = super::overdue(
            state.ready,
            std::mem::take(&mut state.early),
            Instant::now(),
        );
        state.early = keep;
        late
    });
    for spec in late {
        log("notification.popup.not_ready", json!({"id": spec.id}));
        banner(&spec);
    }
}

/// Writes the page into the window's `about:blank` until the page runs. Tauri opens a `data:` URL only with its
/// `webview-data-url` feature and reports no load of the first `about:blank`, so the shell writes again every 250 ms:
/// a script sent before the webview has its document is lost. The page says it runs twice over, by the write script's
/// result and by its title (`momo-popup:ready`), whichever reaches the shell first.
fn write_page() {
    let Some((window, tries)) = with(|state| {
        if state.ready {
            return None;
        }
        state.writes += 1;
        Some((state.window.clone()?, state.writes))
    }) else {
        return;
    };
    let page = Value::String(page_html());
    let script = format!(
        "(()=>{{if(!window.render){{document.open();document.write({page});document.close();}}return typeof window.render;}})()"
    );
    let answered = window.eval_with_callback(script, move |answer: String| {
        if answer.contains("function") {
            ui::post(page_ready);
        } else {
            log(
                "notification.popup.write_answer",
                json!({"try": tries, "answer": answer}),
            );
        }
    });
    if let Err(error) = answered {
        log(
            "notification.popup.write_failed",
            json!({"try": tries, "error": error.to_string()}),
        );
    }
    if u64::from(tries) * WRITE_RETRY_MS < READY_MS {
        ui::post_delayed(WRITE_RETRY_MS as i64, write_page);
    }
}

/// The page is up: the cards that waited are drawn.
fn page_ready() {
    let early = with(|state| {
        if state.ready {
            return None;
        }
        state.ready = true;
        Some(std::mem::take(&mut state.early))
    });
    let Some(early) = early else {
        return;
    };
    log("notification.popup.ready", json!({"early": early.len()}));
    for (spec, _) in early {
        admit(&spec);
    }
}

fn act(action: Action) {
    match action {
        Action::Click(id) => {
            if with(|state| state.stack.remove(id)) {
                // A clicked card leaves without a `close`, as a clicked Windows toast does.
                emit(id, "click", None);
            }
        }
        Action::Close(id) => {
            if with(|state| state.stack.remove(id)) {
                emit(id, "close", Some("userCanceled".to_owned()));
            }
        }
        Action::Menu => with(|state| state.stack.toggle_menu()),
        Action::Mute(asked) => {
            let Some(until) = super::mute_until(crate::wall_clock_ms(), asked) else {
                log("notification.mute_refused", json!({"until": asked}));
                return;
            };
            MUTE_UNTIL.store(until, Ordering::Relaxed);
            save_mute(until);
            log("notification.muted", json!({"until": until}));
            for id in with(|state| state.stack.clear()) {
                emit(id, "close", Some("userCanceled".to_owned()));
            }
        }
        Action::Settings => {
            with(|state| state.stack.toggle_menu());
            // As the tray's Open: the window the person last used comes forward, then its page opens Settings.
            if let Some(win) = entry::target(&entry::app_windows()) {
                entry::op(win, "show");
                entry::op(win, "focus");
            }
            entry::menu_action("open-settings");
        }
        Action::Ready => return page_ready(),
    }
    render();
}

fn page_html() -> String {
    let icon = format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(ICON)
    );
    include_str!("page.html").replace("__ICON__", &icon)
}

fn ensure_window() -> Result<(), String> {
    if with(|state| state.window.is_some()) {
        return Ok(());
    }
    let page: url::Url = "about:blank".parse().map_err(|e| format!("{e}"))?;
    let own = page.clone();
    let mut builder =
        WebviewWindowBuilder::new(&crate::runtime().app, LABEL, WebviewUrl::External(page))
            .title("Momo notifications")
            .inner_size(WIDTH, CARD_HEIGHT)
            .visible(false)
            .focused(false)
            .focusable(false)
            .decorations(false)
            .resizable(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(true)
            .disable_drag_drop_handler()
            .theme(theme::for_new_window())
            // Only the blank page the shell writes into; the page asks through its title (`super::action`).
            .on_navigation(move |url| *url == own)
            .on_new_window(|_, _| NewWindowResponse::Deny)
            .on_document_title_changed(|_, title| {
                if let Some(action) = title
                    .parse::<url::Url>()
                    .ok()
                    .and_then(|url| super::action(&url))
                {
                    ui::post(move || act(action));
                }
            });
    if let Some(colour) = theme::window_background() {
        builder = builder.background_color(colour);
    }
    #[cfg(windows)]
    if let Some(args) = crate::webview_args()? {
        builder = builder.additional_browser_args(&args);
    }
    #[cfg(target_os = "macos")]
    {
        // The panel is never key: the first click must reach the page.
        builder = builder.accept_first_mouse(true);
    }
    // wcId 0: the page never downloads, the only thing the id names.
    builder = crate::sessions::configure_app(builder, "app", 0)?;
    let window = builder.build().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
        // The styles the popup needs, whatever tao makes of `focusable(false)` and `skip_taskbar(true)`.
        crate::sys::winops::set_focusable(hwnd, false);
        crate::sys::winops::set_skip_taskbar(hwnd, true);
        crate::sys::winops::set_round_corners(hwnd);
        let (no_activate, tool_window, topmost) = crate::sys::winops::unobtrusive_flags(hwnd);
        log(
            "notification.popup.window",
            json!({"noActivate": no_activate, "toolWindow": tool_window, "topmost": topmost}),
        );
    }
    #[cfg(target_os = "macos")]
    {
        // WKWebView answered no script on the window's first `about:blank` (macOS runner: no answer, no title), as if it
        // had no document yet; an explicit load gives it one. App windows get theirs from Node's `loadURL`.
        window
            .navigate("about:blank".parse().map_err(|e| format!("{e}"))?)
            .map_err(|e| e.to_string())?;
        let ns_window = window.ns_window().map_err(|e| e.to_string())? as isize;
        let panel = crate::sys_mac::popup_panel::adopt(ns_window)?;
        with(|state| state.panel = panel);
        log(
            "notification.popup.window",
            json!({"nonactivatingPanel": true}),
        );
    }
    with(|state| state.window = Some(window));
    write_page();
    Ok(())
}

/// What the page draws now.
fn view(stack: &Stack) -> Value {
    let lang = tray::language();
    let mut view = stack.view();
    let more = view["more"].as_u64().unwrap_or(0).to_string();
    view["corner"] = json!(if cfg!(target_os = "macos") {
        "top"
    } else {
        "bottom"
    });
    view["dark"] = json!(theme::new_window_dark());
    view["background"] = json!(theme::background_hex());
    view["reducedMotion"] = json!(system::reduced_motion());
    view["lang"] = json!(if lang == Lang::Ko { "ko" } else { "en" });
    view["labels"] = json!({
        "close": text(lang, "notificationPopup.close"),
        "options": text(lang, "notificationPopup.options"),
        "more": fill(lang, "notificationPopup.more", &[("count", &more)]),
        "muteHour": text(lang, "notificationPopup.muteHour"),
        "muteTomorrow": text(lang, "notificationPopup.muteTomorrow"),
        "settings": text(lang, "notificationPopup.settings"),
    });
    view
}

fn render() {
    let Some((window, view, size, empty, hidden)) = with(|state| {
        let window = state.window.clone()?;
        if !state.ready {
            return None;
        }
        Some((
            window,
            view(&state.stack),
            state.stack.size(),
            state.stack.is_empty(),
            state.hidden,
        ))
    }) else {
        return;
    };
    if let Err(error) = window.eval(format!("window.render({view})")) {
        log(
            "notification.popup.render_failed",
            json!({"error": error.to_string()}),
        );
    }
    if hidden {
        return;
    }
    if empty {
        surface_hide(&window);
    } else {
        surface_show(&window, size);
    }
}

#[cfg(windows)]
fn surface_show(window: &WebviewWindow, size: (f64, f64)) {
    let Ok(hwnd) = window.hwnd().map(|handle| handle.0 as isize) else {
        return;
    };
    if let Some(at) = super::place(&screens(), primary(), pointer(), size) {
        crate::sys::winops::show_topmost_at(hwnd, at.x, at.y, at.width as i32, at.height as i32);
    }
}

#[cfg(windows)]
fn surface_hide(window: &WebviewWindow) {
    if let Ok(hwnd) = window.hwnd() {
        crate::sys::winops::hide(hwnd.0 as isize);
    }
}

/// Whether the pointer is over the popup (its countdown pauses).
#[cfg(windows)]
fn hovered(window: &WebviewWindow) -> bool {
    let (Ok(at), Ok(size), Some((x, y))) =
        (window.outer_position(), window.outer_size(), pointer())
    else {
        return false;
    };
    x >= f64::from(at.x)
        && y >= f64::from(at.y)
        && x < f64::from(at.x) + f64::from(size.width)
        && y < f64::from(at.y) + f64::from(size.height)
}

#[cfg(target_os = "macos")]
fn surface_show(_: &WebviewWindow, size: (f64, f64)) {
    crate::sys_mac::popup_panel::show_top_right(
        with(|state| state.panel),
        size.0,
        size.1,
        super::MARGIN,
    );
}

#[cfg(target_os = "macos")]
fn surface_hide(_: &WebviewWindow) {
    crate::sys_mac::popup_panel::hide(with(|state| state.panel));
}

#[cfg(target_os = "macos")]
fn hovered(_: &WebviewWindow) -> bool {
    crate::sys_mac::popup_panel::contains_mouse(with(|state| state.panel))
}

#[cfg(windows)]
fn screens() -> Vec<super::Screen> {
    let rect = |x: i32, y: i32, width: u32, height: u32| super::Rect {
        x,
        y,
        width,
        height,
    };
    crate::runtime()
        .app
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|monitor| {
            let area = monitor.work_area();
            super::Screen {
                bounds: rect(
                    monitor.position().x,
                    monitor.position().y,
                    monitor.size().width,
                    monitor.size().height,
                ),
                work_area: rect(
                    area.position.x,
                    area.position.y,
                    area.size.width,
                    area.size.height,
                ),
                scale: monitor.scale_factor(),
            }
        })
        .collect()
}

#[cfg(windows)]
fn primary() -> Option<usize> {
    let app = &crate::runtime().app;
    let primary = app.primary_monitor().ok().flatten()?;
    app.available_monitors()
        .ok()?
        .iter()
        .position(|monitor| monitor.position() == primary.position())
}

/// The pointer on the screen, in physical pixels.
fn pointer() -> Option<(f64, f64)> {
    crate::runtime()
        .app
        .cursor_position()
        .ok()
        .map(|at| (at.x, at.y))
}

fn start_ticking() {
    let start = with(|state| {
        let start = !state.ticking && !state.stack.is_empty();
        if start {
            state.ticking = true;
            state.last_tick = Some(Instant::now());
        }
        start
    });
    if start {
        ui::post_delayed(TICK_MS, tick);
    }
}

fn tick() {
    let Some(window) = with(|state| state.window.clone()) else {
        return;
    };
    let over = hovered(&window);
    let at = pointer();
    let (expired, more) = with(|state| {
        let now = Instant::now();
        let elapsed = state
            .last_tick
            .map_or(0, |at| now.duration_since(at).as_millis() as u64);
        state.last_tick = Some(now);
        let held = state.pointer.holds(over, at);
        let expired = state.stack.tick(elapsed, held);
        state.ticking = !state.stack.is_empty();
        (expired, state.ticking)
    });
    for id in &expired {
        emit(*id, "close", Some("timedOut".to_owned()));
    }
    if !expired.is_empty() {
        render();
    }
    if more {
        ui::post_delayed(TICK_MS, tick);
    }
}

#[cfg(test)]
mod desktop_tests {
    use super::*;

    #[test]
    fn native_summary_uses_the_shell_language_and_limits_the_tab_list() {
        let data = json!({"counts":{"finished":1,"failed":2,"asks":1},"titles":["a","b","c","d"]});
        assert_eq!(
            summary_text(&data, Lang::En),
            (
                "1 task finished · 2 failed · 1 needs you".into(),
                "a, b, c +1 more".into()
            )
        );
        assert_eq!(summary_text(&data, Lang::Ko).1, "a, b, c 외 1개");
    }
}
