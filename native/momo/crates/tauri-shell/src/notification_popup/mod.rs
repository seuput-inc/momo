//! Momo's own notification popup (docs/design/custom-notifications.md): a small always-on-top card stack in a
//! corner of the screen, shown instead of the OS banner. This module holds the rules (which route a notification
//! takes, the stack, where the window goes, the mute, what the page may ask); `window.rs` holds the window and its page.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub mod window;

/// Logical size of the stack: every pixel of the window is a card, the menu or the "+N more" row, so nothing beside
/// them catches a click.
pub const WIDTH: f64 = 360.0;
pub const CARD_HEIGHT: f64 = 64.0;
pub const MORE_HEIGHT: f64 = 28.0;
/// The gear's menu: three 32 px items and 4 px above and below.
pub const MENU_HEIGHT: f64 = 104.0;
/// Logical distance from the work area's edges.
pub const MARGIN: f64 = 12.0;
/// Cards on screen at once; the rest wait behind "+N more".
pub const VISIBLE: usize = 3;
/// Time a card stays on screen while it counts down. It counts down whether or not the person is at the computer and
/// whatever Momo's windows do, as an OS banner does: what finished stays on the tab and in the sidebar (the owner's
/// report on v0.3.0, "momo 열기전까지 안사라짐": a pause while the person was idle pinned the card until Momo opened).
pub const SHOWN_MS: u64 = 6_000;
/// A card whose page is not ready by then goes to the OS banner.
pub const READY_MS: u64 = 3_000;
/// The longest mute the page may ask for ("until tomorrow" 08:00 is at most 32 h away).
pub const MUTE_MAX_MS: i64 = 36 * 3_600_000;

/// Where one `notification.show` goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// The person muted notifications from the gear: nothing shows.
    Muted,
    /// The popup, on screen.
    Popup,
    /// Today's OS banner (the Windows toast).
    Banner,
    /// A test run's popup: the page gets the card, the window never shows.
    Hidden,
}

impl Route {
    pub fn name(self) -> &'static str {
        match self {
            Self::Muted => "muted",
            Self::Popup => "popup",
            Self::Banner => "banner",
            Self::Hidden => "hidden",
        }
    }
}

/// What kind of run this is, for `route`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    /// `MOMO_HEADLESS=1` with `MOMO_TEST_NOTIFICATION_POPUP=1`.
    Test,
    Windows,
    MacOs,
}

/// The route of one notification and why. `gate` asks the OS whether the person may be interrupted now (Windows); it
/// is only called where its answer decides.
pub fn route(
    host: Host,
    muted: bool,
    gate: impl FnOnce() -> Result<(), String>,
) -> (Route, String) {
    if muted {
        return (Route::Muted, "muted from the popup".into());
    }
    match host {
        Host::Test => (Route::Hidden, "test run".into()),
        // Focus cannot be read without an entitlement a self-signed app cannot carry; the owner chose the popup
        // anyway, with the gear's mute as the person's control (26 Nov 2026).
        Host::MacOs => (Route::Popup, "macOS: Focus is not read".into()),
        Host::Windows => match gate() {
            Ok(()) => (Route::Popup, "the OS accepts notifications".into()),
            Err(why) => (Route::Banner, why),
        },
    }
}

/// Where `show` puts one notification once `route` picked its way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Landing {
    /// Muted from the gear: Node hears its `close` at once.
    Muted,
    /// The OS banner, as the route asked.
    Banner,
    /// The OS banner, because the popup's window could not be made (the error).
    NoWindow(String),
    /// A card on the popup's ready page.
    Card,
    /// A card waiting for the page, at most `READY_MS`.
    Wait,
}

/// Where a notification goes after `route`: `window` makes the popup's window (asked only for a popup), `ready` reads
/// whether its page is up (asked only once the window is there).
pub fn land(
    route: Route,
    window: impl FnOnce() -> Result<(), String>,
    ready: impl FnOnce() -> bool,
) -> Landing {
    match route {
        Route::Muted => Landing::Muted,
        Route::Banner => Landing::Banner,
        Route::Popup | Route::Hidden => match window() {
            Err(error) => Landing::NoWindow(error),
            Ok(()) if ready() => Landing::Card,
            Ok(()) => Landing::Wait,
        },
    }
}

/// The cards that waited `READY_MS` or longer for a page that is still not ready, in arrival order: they go to the OS
/// banner. The rest keep waiting. A ready page takes none.
pub fn overdue<T>(
    ready: bool,
    early: Vec<(T, Instant)>,
    now: Instant,
) -> (Vec<T>, Vec<(T, Instant)>) {
    if ready {
        return (Vec::new(), early);
    }
    let (late, keep) = early.into_iter().partition::<Vec<_>, _>(|(_, at)| {
        now.saturating_duration_since(*at).as_millis() as u64 >= READY_MS
    });
    (late.into_iter().map(|(card, _)| card).collect(), keep)
}

/// The mute's end the page asked for, if it is one to keep: after `now` and at most `MUTE_MAX_MS` away.
pub fn mute_until(now: i64, asked: i64) -> Option<i64> {
    (asked > now && asked - now <= MUTE_MAX_MS).then_some(asked)
}

/// `notification-mute.json` as written by `mute_file`.
pub fn read_mute(text: &str) -> Option<i64> {
    serde_json::from_str::<Value>(text).ok()?["until"].as_i64()
}

pub fn mute_file(until: i64) -> String {
    json!({ "until": until }).to_string()
}

/// The system refused the last banner (Windows reports `failed`; macOS reports nothing): main's next `system:notify`
/// answers `blocked`, and the window says so once (`app.bannersFailing`). Every `show` and `failed` of a notification
/// the shell shows sets it, whoever asked for it (was main's `bannersFailing`).
static BANNERS_FAILING: AtomicBool = AtomicBool::new(false);
/// Waits on one notification's first `show` or `failed` (`notify_test`), as (id, whether it failed).
static WAITING: Mutex<Vec<(u64, mpsc::Sender<bool>)>> = Mutex::new(Vec::new());
/// How long the test banner waits for word from the system: none reads as shown, since macOS reports no refusal.
pub const TEST_WAIT_MS: u64 = 1_500;

fn waiting() -> MutexGuard<'static, Vec<(u64, mpsc::Sender<bool>)>> {
    WAITING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether the last banner the system answered was refused. Any thread.
pub fn banners_failing() -> bool {
    BANNERS_FAILING.load(Ordering::Relaxed)
}

/// Notes notification `id`'s event `name` on its way to Node: a `show` or `failed` decides `banners_failing` and
/// answers whoever waits on it.
pub fn heard(id: u64, name: &str) {
    let failed = match name {
        "show" => false,
        "failed" => true,
        _ => return,
    };
    BANNERS_FAILING.store(failed, Ordering::Relaxed);
    let waiter = {
        let mut waiting = waiting();
        let at = waiting.iter().position(|(shown, _)| *shown == id);
        at.map(|at| waiting.remove(at).1)
    };
    if let Some(waiter) = waiter {
        let _ = waiter.send(failed);
    }
}

/// `system:notify-test`'s answer for notification `id`, which `show` puts up: `failed` when the system refuses it,
/// `shown` on its show or on no word within `TEST_WAIT_MS` (Settings › General then points at the system's settings).
/// Blocks its thread up to that wait.
pub fn notify_test(id: u64, show: impl FnOnce()) -> &'static str {
    let (answer, answered) = mpsc::channel();
    waiting().push((id, answer));
    show();
    let failed = answered
        .recv_timeout(Duration::from_millis(TEST_WAIT_MS))
        .unwrap_or(false);
    waiting().retain(|(shown, _)| *shown != id);
    if failed { "failed" } else { "shown" }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub id: u64,
    pub title: String,
    pub body: String,
    /// Countdown left while on screen.
    pub left_ms: u64,
}

impl Card {
    pub fn new(id: u64, title: &str, body: &str) -> Self {
        Self {
            id,
            title: title.to_owned(),
            body: body.to_owned(),
            left_ms: SHOWN_MS,
        }
    }
}

/// The cards on screen, oldest first, those waiting for a slot, in order, and whether the gear's menu is open.
#[derive(Debug, Default)]
pub struct Stack {
    shown: Vec<Card>,
    waiting: VecDeque<Card>,
    menu: bool,
}

impl Stack {
    pub fn push(&mut self, card: Card) {
        self.waiting.push_back(card);
        self.fill();
    }

    fn fill(&mut self) {
        while self.shown.len() < VISIBLE {
            let Some(card) = self.waiting.pop_front() else {
                break;
            };
            self.shown.push(card);
        }
        if self.is_empty() {
            self.menu = false;
        }
    }

    /// Takes card `id` out, on screen or waiting; a waiting card moves up into a freed slot.
    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.len();
        self.shown.retain(|card| card.id != id);
        self.waiting.retain(|card| card.id != id);
        self.fill();
        self.len() != before
    }

    /// Every card, on screen and waiting, taken out.
    pub fn clear(&mut self) -> Vec<u64> {
        let ids = self
            .shown
            .drain(..)
            .chain(self.waiting.drain(..))
            .map(|card| card.id)
            .collect();
        self.menu = false;
        ids
    }

    pub fn toggle_menu(&mut self) {
        self.menu = !self.menu && !self.is_empty();
    }

    /// `elapsed_ms` passed. The on-screen cards count down unless the pointer holds them (`Pointer::holds`): nothing
    /// else, neither an idle person nor a menu left open, keeps a card up. Returns the cards whose time ran out, now gone.
    pub fn tick(&mut self, elapsed_ms: u64, held: bool) -> Vec<u64> {
        if held {
            return Vec::new();
        }
        let mut expired = Vec::new();
        self.shown.retain_mut(|card| {
            card.left_ms = card.left_ms.saturating_sub(elapsed_ms);
            let done = card.left_ms == 0;
            if done {
                expired.push(card.id);
            }
            !done
        });
        self.fill();
        expired
    }

    pub fn len(&self) -> usize {
        self.shown.len() + self.waiting.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Logical window size for what is on screen.
    pub fn size(&self) -> (f64, f64) {
        let more = if self.waiting.is_empty() {
            0.0
        } else {
            MORE_HEIGHT
        };
        let menu = if self.menu { MENU_HEIGHT } else { 0.0 };
        (WIDTH, self.shown.len() as f64 * CARD_HEIGHT + more + menu)
    }

    /// What the page draws: the on-screen cards, oldest first, how many wait and whether the menu is open.
    pub fn view(&self) -> Value {
        json!({
            "cards": self.shown.iter().map(|card| json!({"id": card.id, "title": card.title, "body": card.body})).collect::<Vec<_>>(),
            "more": self.waiting.len(),
            "menu": self.menu,
        })
    }
}

/// Whether the pointer holds the countdown: it is over the stack and has moved since the stack appeared. A pointer
/// that rests where a card came up under it (a corner the person last clicked) is nobody reading the card, and would
/// otherwise keep it up until the person moved the mouse.
#[derive(Debug, Default)]
pub struct Pointer {
    /// Where the pointer was when the stack appeared, until it moves.
    parked: Option<(f64, f64)>,
}

impl Pointer {
    /// The stack appeared on an empty screen with the pointer at `at`.
    pub fn appeared(&mut self, at: Option<(f64, f64)>) {
        self.parked = at;
    }

    /// `over`: the pointer is over the stack now, at `at`.
    pub fn holds(&mut self, over: bool, at: Option<(f64, f64)>) -> bool {
        if self.parked.is_some() && at != self.parked {
            self.parked = None;
        }
        over && self.parked.is_none()
    }
}

/// A rectangle in physical pixels.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[cfg(any(windows, test))]
impl Rect {
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= f64::from(self.x)
            && y >= f64::from(self.y)
            && x < f64::from(self.x) + f64::from(self.width)
            && y < f64::from(self.y) + f64::from(self.height)
    }
}

/// One monitor: its whole rectangle, its work area (without the taskbar) and its scale.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub bounds: Rect,
    pub work_area: Rect,
    pub scale: f64,
}

/// Where the stack of logical `size` goes on Windows, in physical pixels: the bottom-right of the work area of the
/// monitor under the pointer (the screen the person looks at), else the primary one, else the first.
#[cfg(any(windows, test))]
pub fn place(
    screens: &[Screen],
    primary: Option<usize>,
    pointer: Option<(f64, f64)>,
    size: (f64, f64),
) -> Option<Rect> {
    let screen = pointer
        .and_then(|(x, y)| screens.iter().find(|screen| screen.bounds.contains(x, y)))
        .or_else(|| primary.and_then(|at| screens.get(at)))
        .or_else(|| screens.first())?;
    let physical = |logical: f64| (logical * screen.scale).round();
    let (width, height) = (physical(size.0), physical(size.1));
    let margin = physical(MARGIN);
    let area = screen.work_area;
    Some(Rect {
        x: (f64::from(area.x) + f64::from(area.width) - width - margin) as i32,
        y: (f64::from(area.y) + f64::from(area.height) - height - margin) as i32,
        width: width as u32,
        height: height as u32,
    })
}

/// What the page asks, by setting its title to `momo-popup:<action>?…&n=<count>` (the shell reads title changes;
/// the page has no IPC, and a WebView2 page's navigation to an unknown scheme never reaches the shell).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// The card was clicked: open its session.
    Click(u64),
    /// Its close button was clicked.
    Close(u64),
    /// A gear was clicked: open or close the menu.
    Menu,
    /// "Mute for 1 hour" or "Mute until tomorrow": the end, in ms since the epoch, as the page computed it.
    Mute(i64),
    /// "Notification settings…".
    Settings,
    /// The page was written and runs: cards can be drawn.
    Ready,
}

pub const SCHEME: &str = "momo-popup";

/// The page's request in `url`, if it is one.
pub fn action(url: &url::Url) -> Option<Action> {
    if url.scheme() != SCHEME {
        return None;
    }
    let number = |key: &str| {
        url.query_pairs()
            .find(|(name, _)| name == key)
            .and_then(|(_, value)| value.parse::<i64>().ok())
    };
    let id = || number("id").and_then(|id| u64::try_from(id).ok());
    match url.path() {
        "click" => id().map(Action::Click),
        "close" => id().map(Action::Close),
        "menu" => Some(Action::Menu),
        "mute" => number("until").map(Action::Mute),
        "settings" => Some(Action::Settings),
        "ready" => Some(Action::Ready),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: u64) -> Card {
        Card::new(id, &format!("title {id}"), "body")
    }

    #[test]
    fn every_show_and_failure_decides_banners_failing_and_answers_the_test_banner() {
        heard(1, "failed");
        assert!(banners_failing());
        heard(1, "click");
        assert!(banners_failing(), "only show and failed decide");
        heard(2, "show");
        assert!(!banners_failing());

        assert_eq!(notify_test(10, || heard(10, "failed")), "failed");
        assert!(banners_failing());
        assert_eq!(notify_test(11, || heard(11, "show")), "shown");
        assert!(!banners_failing());
        // Another notification's word is not the test banner's; no word within the wait reads as shown.
        assert_eq!(notify_test(12, || heard(13, "failed")), "shown");
        assert!(banners_failing());
        assert!(waiting().is_empty());
    }

    fn ids(stack: &Stack) -> Vec<u64> {
        stack.view()["cards"]
            .as_array()
            .unwrap()
            .iter()
            .map(|card| card["id"].as_u64().unwrap())
            .collect()
    }

    #[test]
    fn a_mute_wins_then_a_test_run_hides_macos_pops_up_and_windows_asks_the_os() {
        let unasked = || -> Result<(), String> { panic!("the gate decides nothing here") };
        assert_eq!(route(Host::Windows, true, unasked).0, Route::Muted);
        assert_eq!(route(Host::Test, true, unasked).0, Route::Muted);
        assert_eq!(route(Host::Test, false, unasked).0, Route::Hidden);
        assert_eq!(route(Host::MacOs, false, unasked).0, Route::Popup);
        assert_eq!(route(Host::Windows, false, || Ok(())).0, Route::Popup);
        assert_eq!(
            route(Host::Windows, false, || Err("Do Not Disturb is on".into())),
            (Route::Banner, "Do Not Disturb is on".to_string())
        );
    }

    /// `show`'s fallbacks to the OS banner: the route asked for it (no window is made), the popup's window could not
    /// be made, or its page was not ready within `READY_MS`. A muted card makes no window either.
    #[test]
    fn show_falls_back_to_the_banner_without_a_window_or_a_ready_page() {
        let no_window = || -> Result<(), String> { panic!("no window for this route") };
        let unread = || -> bool { panic!("no page to read for this route") };
        assert_eq!(land(Route::Banner, no_window, unread), Landing::Banner);
        assert_eq!(land(Route::Muted, no_window, unread), Landing::Muted);
        for route in [Route::Popup, Route::Hidden] {
            assert_eq!(
                land(route, || Err("no webview".into()), unread),
                Landing::NoWindow("no webview".into())
            );
            assert_eq!(land(route, || Ok(()), || true), Landing::Card);
            assert_eq!(land(route, || Ok(()), || false), Landing::Wait);
        }

        let start = Instant::now();
        let waited = |ms| start + Duration::from_millis(ms);
        let early = || vec![(1, start), (2, waited(1_000)), (3, waited(2_000))];
        let (late, keep) = overdue(false, early(), waited(READY_MS + 1_000));
        assert_eq!(
            late,
            [1, 2],
            "cards that waited READY_MS go to the banner, oldest first"
        );
        assert_eq!(keep, [(3, waited(2_000))]);
        let (late, keep) = overdue(false, early(), waited(READY_MS - 1));
        assert!(late.is_empty());
        assert_eq!(keep.len(), 3);
        let (late, keep) = overdue(true, early(), waited(10 * READY_MS));
        assert!(late.is_empty(), "a page that came up takes them all");
        assert_eq!(keep, early());
    }

    /// A notification setting Windows cannot read (no AppUserModelID, an id it has not met) used to send the card to
    /// a toast Windows then dropped without a word: the popup takes it; a setting the person turned off still refuses.
    #[cfg(windows)]
    #[test]
    fn an_unreadable_notification_setting_does_not_refuse_the_popup() {
        use shell_core::sys::toast::{NotificationSetting, setting_allows_popup};
        assert_eq!(
            setting_allows_popup(Ok(NotificationSetting::Enabled)),
            Ok(())
        );
        assert_eq!(
            setting_allows_popup(Err("the process has no AppUserModelID".into())),
            Ok(())
        );
        for refused in [
            NotificationSetting::DisabledForApplication,
            NotificationSetting::DisabledForUser,
            NotificationSetting::DisabledByGroupPolicy,
            NotificationSetting::DisabledByManifest,
        ] {
            assert!(setting_allows_popup(Ok(refused)).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn a_mute_ends_after_now_and_within_a_day_and_a_half_and_survives_its_file() {
        let now = 1_000_000;
        assert_eq!(mute_until(now, now + 3_600_000), Some(now + 3_600_000));
        assert_eq!(mute_until(now, now + MUTE_MAX_MS), Some(now + MUTE_MAX_MS));
        assert_eq!(mute_until(now, now + MUTE_MAX_MS + 1), None);
        assert_eq!(mute_until(now, now), None);
        assert_eq!(mute_until(now, now - 1), None);
        assert_eq!(read_mute(&mute_file(now + 5)), Some(now + 5));
        assert_eq!(read_mute("{}"), None);
        assert_eq!(read_mute("not json"), None);
    }

    #[test]
    fn three_cards_show_and_the_rest_wait_in_order_behind_more() {
        let mut stack = Stack::default();
        for id in 1..=5 {
            stack.push(card(id));
        }
        assert_eq!(ids(&stack), [1, 2, 3]);
        assert_eq!(stack.view()["more"], 2);
        assert_eq!(stack.size(), (WIDTH, 3.0 * CARD_HEIGHT + MORE_HEIGHT));
        assert!(stack.remove(2));
        assert_eq!(ids(&stack), [1, 3, 4]);
        assert_eq!(stack.view()["more"], 1);
        // A waiting card closed from Node (its tab was seen) leaves without ever showing.
        assert!(stack.remove(5));
        assert_eq!(stack.view()["more"], 0);
        assert_eq!(stack.size(), (WIDTH, 3.0 * CARD_HEIGHT));
        assert!(!stack.remove(5));
        assert_eq!(stack.clear(), [1, 3, 4]);
        assert!(stack.is_empty());
    }

    #[test]
    fn the_menu_grows_the_stack_and_goes_with_the_last_card() {
        let mut stack = Stack::default();
        stack.toggle_menu();
        assert_eq!(stack.view()["menu"], false, "no menu without a card");
        stack.push(card(1));
        stack.toggle_menu();
        assert_eq!(stack.view()["menu"], true);
        assert_eq!(stack.size(), (WIDTH, CARD_HEIGHT + MENU_HEIGHT));
        stack.toggle_menu();
        assert_eq!(stack.size(), (WIDTH, CARD_HEIGHT));
        stack.toggle_menu();
        assert!(stack.remove(1));
        assert_eq!(stack.view()["menu"], false);
        assert_eq!(stack.size(), (WIDTH, 0.0));
    }

    #[test]
    fn a_menu_left_open_with_the_pointer_away_does_not_keep_the_card_up() {
        let mut stack = Stack::default();
        stack.push(card(1));
        stack.toggle_menu();
        assert_eq!(stack.tick(SHOWN_MS, false), [1]);
        assert!(stack.is_empty());
        assert_eq!(
            stack.view()["menu"],
            false,
            "the menu goes with the last card"
        );
    }

    #[test]
    fn cards_count_down_only_on_screen_and_not_while_held() {
        let mut stack = Stack::default();
        for id in 1..=4 {
            stack.push(card(id));
        }
        assert!(stack.tick(SHOWN_MS, true).is_empty());
        assert!(stack.tick(SHOWN_MS - 1, false).is_empty());
        assert_eq!(stack.tick(1, false), [1, 2, 3]);
        // The waiting card got its slot with a full countdown of its own.
        assert_eq!(ids(&stack), [4]);
        assert!(stack.tick(SHOWN_MS - 1, false).is_empty());
        assert_eq!(stack.tick(1, false), [4]);
        assert!(stack.is_empty());
        assert_eq!(stack.size(), (WIDTH, 0.0));
    }

    /// The owner's v0.3.0 report: a card that came while the person read or watched without touching the computer
    /// stayed until Momo was opened. Only the pointer on the card holds it; ticks every 500 ms as the shell runs them.
    #[test]
    fn a_card_times_out_while_nobody_touches_the_computer() {
        let mut stack = Stack::default();
        stack.push(card(1));
        let mut pointer = Pointer::default();
        pointer.appeared(Some((10.0, 10.0)));
        let mut expired = Vec::new();
        for _ in 0..(SHOWN_MS / 500) {
            let held = pointer.holds(false, Some((10.0, 10.0)));
            expired.extend(stack.tick(500, held));
        }
        assert_eq!(expired, [1]);
        assert!(stack.is_empty());
    }

    #[test]
    fn a_pointer_holds_the_card_only_once_it_moved_since_the_stack_appeared() {
        let mut pointer = Pointer::default();
        // A card came up under a resting pointer: it counts down.
        pointer.appeared(Some((100.0, 100.0)));
        assert!(!pointer.holds(true, Some((100.0, 100.0))));
        assert!(!pointer.holds(true, Some((100.0, 100.0))));
        // The person moved onto it: reading, held; moved off: counts down.
        assert!(pointer.holds(true, Some((101.0, 100.0))));
        assert!(pointer.holds(true, Some((101.0, 100.0))));
        assert!(!pointer.holds(false, Some((500.0, 500.0))));
        // A new stack under a pointer that cannot be read: hover alone decides.
        pointer.appeared(None);
        assert!(pointer.holds(true, None));
        assert!(!pointer.holds(false, None));
    }

    const LEFT: Screen = Screen {
        bounds: Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        },
        // Taskbar at the bottom.
        work_area: Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1032,
        },
        scale: 1.0,
    };
    const RIGHT: Screen = Screen {
        bounds: Rect {
            x: 1920,
            y: -200,
            width: 2880,
            height: 1800,
        },
        // Taskbar on the left, 96 physical pixels at 150 %.
        work_area: Rect {
            x: 2016,
            y: -200,
            width: 2784,
            height: 1800,
        },
        scale: 1.5,
    };

    #[test]
    fn the_stack_sits_in_the_work_area_corner_of_the_pointer_s_monitor() {
        let size = (WIDTH, 2.0 * CARD_HEIGHT);
        assert_eq!(
            place(&[LEFT, RIGHT], Some(0), Some((2500.0, 300.0)), size),
            Some(Rect {
                x: 2016 + 2784 - 540 - 18,
                y: -200 + 1800 - 192 - 18,
                width: 540,
                height: 192,
            })
        );
        // No pointer, or one between monitors: the primary monitor, above its taskbar.
        let on_primary = Some(Rect {
            x: 1920 - 360 - 12,
            y: 1032 - 128 - 12,
            width: 360,
            height: 128,
        });
        assert_eq!(place(&[LEFT, RIGHT], Some(0), None, size), on_primary);
        assert_eq!(
            place(&[LEFT, RIGHT], Some(0), Some((-5.0, 10.0)), size),
            on_primary
        );
        assert_eq!(place(&[], None, None, size), None);
    }

    #[test]
    fn the_page_may_only_ask_for_the_popup_s_own_actions() {
        let parse = |text: &str| action(&url::Url::parse(text).unwrap());
        assert_eq!(parse("momo-popup:click?id=7"), Some(Action::Click(7)));
        assert_eq!(parse("momo-popup:close?id=7"), Some(Action::Close(7)));
        assert_eq!(parse("momo-popup:menu"), Some(Action::Menu));
        assert_eq!(
            parse("momo-popup:mute?until=1800000000000"),
            Some(Action::Mute(1_800_000_000_000))
        );
        assert_eq!(parse("momo-popup:settings"), Some(Action::Settings));
        assert_eq!(parse("momo-popup:close?id=7&n=3"), Some(Action::Close(7)));
        assert_eq!(parse("momo-popup:ready?n=1"), Some(Action::Ready));
        assert_eq!(parse("momo-popup:open?id=7"), None);
        assert_eq!(parse("momo-popup:click?id=x"), None);
        assert_eq!(parse("momo-popup:click?id=-1"), None);
        assert_eq!(parse("momo-popup:click"), None);
        assert_eq!(parse("momo-popup:mute"), None);
        assert_eq!(parse("https://example.com/click?id=7"), None);
    }
}
