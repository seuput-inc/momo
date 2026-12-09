//! Closing the last shown app window (docs/rust-node-removal.md W4; was `quit-guard.ts` `lastWindowCloseAction`, the
//! `close` handler of `window.ts` and its wiring in `index.ts`). Settings › General › Window's close-to-tray prefs come
//! from the core's prefs store: read as each core connection opens and then told on every change, whoever made it
//! (`prefs.watch` and its `prefs.changed` events on the shell's connection), so a close decides at once, with no Node.

use crate::labels::text;
use crate::{entry, quit_chain, tray};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// What closing an app window does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Close,
    Hide,
    Quit,
}

/// The prefs as the core last answered or told them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Prefs {
    /// `closeToTray`: on unless stored `false` (Settings › General › Window).
    close_to_tray: bool,
    /// `closeToTrayNoticeShown`.
    notice_shown: bool,
}

impl Prefs {
    /// From the stored values by key (`{closeToTray, closeToTrayNoticeShown}`, `null` when unset).
    fn parse(values: &Value) -> Self {
        Self {
            close_to_tray: values[CLOSE_TO_TRAY_PREF] != false,
            notice_shown: values[crate::native_sink::CLOSE_TO_TRAY_NOTICE_PREF] == true,
        }
    }
}

/// Before the first read: the pref's default, and no notice, since nothing could record it was shown.
static PREFS: Mutex<Prefs> = Mutex::new(Prefs {
    close_to_tray: true,
    notice_shown: true,
});

/// Counts the core's change events, so a watch's answer sent before one never replaces what it told.
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// The app icon the notice carries, as Node's notifications do on Windows (`hello`'s `appIcon.path`).
static ICON: OnceLock<String> = OnceLock::new();

/// Closing a window while no other app window is shown. An approved quit lets every window close. macOS hides it, so
/// its tabs and their omp processes keep running and the Dock shows the same window again. Elsewhere close-to-tray
/// hides it; otherwise the app quits with it, asked for before the window goes like any quit: the confirmation for
/// running work, then the tabs end with the quit approved, so their resume markers stay (turn-resume.ts).
fn action(quit_approved: bool, macos: bool, close_to_tray: bool) -> Action {
    if quit_approved {
        Action::Close
    } else if macos || close_to_tray {
        Action::Hide
    } else {
        Action::Quit
    }
}

/// After a hide: whether the one-time "keeps running in the tray" notice shows now. Never on macOS, where the Dock is
/// the way back and needs no explanation.
fn take_notice(prefs: &mut Prefs, macos: bool) -> bool {
    if macos || prefs.notice_shown {
        return false;
    }
    prefs.notice_shown = true;
    true
}

/// `prefs.changed {file, values}` from the core (`core_ipc`'s read loop): both prefs as now stored, after any change.
pub fn prefs_changed(data: &Value) {
    told(&PREFS, &CHANGES, &data["values"]);
}

fn told(prefs: &Mutex<Prefs>, changes: &AtomicU64, values: &Value) {
    let mut prefs = prefs.lock().expect("close prefs");
    changes.fetch_add(1, Ordering::SeqCst);
    *prefs = Prefs::parse(values);
}

/// `closeToTray` (`src/shared/desktop-prefs.ts` `CLOSE_TO_TRAY_PREF`).
const CLOSE_TO_TRAY_PREF: &str = "closeToTray";

/// Watches both prefs in the core's store (`prefs.watch`: their values now, then `prefs.changed` on each change),
/// answered off the caller's thread. Called whenever the shell's core connection may have opened (`core_ipc`'s
/// `set_policy` and `started`): without `<userData>` or a running core it does nothing, a call held while the core
/// starts is answered once it is ready, and a second watch on the same connection replaces the first.
pub fn load() {
    let Some(file) = crate::core_ipc::prefs_file() else {
        return;
    };
    let before = CHANGES.load(Ordering::SeqCst);
    let started = crate::core_ipc::call_method(
        "prefs.watch",
        json!({"file": file, "keys": [CLOSE_TO_TRAY_PREF, crate::native_sink::CLOSE_TO_TRAY_NOTICE_PREF]}),
    );
    let Ok(started) = started else {
        return;
    };
    std::thread::spawn(move || match started.wait() {
        Ok(Some(read)) => {
            read_answered(&PREFS, &CHANGES, before, &read);
        }
        Ok(None) => {}
        Err(error) => crate::log::log("closeToTray.read_failed", json!({"error": error})),
    });
}

/// The core's answer to a watch sent after `before` change events: kept unless one came since (its values are newer:
/// the core may send an event before the answer of the watch that registered it).
fn read_answered(prefs: &Mutex<Prefs>, changes: &AtomicU64, before: u64, read: &Value) -> bool {
    let mut prefs = prefs.lock().expect("close prefs");
    if changes.load(Ordering::SeqCst) != before {
        return false;
    }
    *prefs = Prefs::parse(read);
    true
}

pub fn set_icon(path: Option<&str>) {
    if let Some(path) = path {
        let _ = ICON.set(path.to_owned());
    }
}

/// App window `win` is asked to close by its person (caption button, Alt+F4, ⌘W, Close Window) or by Node
/// (`win.op close`, Electron's `close()`). UI thread. `Close`: the caller closes it. A window already closing, or
/// beside another shown one, just closes. A hidden window stays an app window, so a notification click, the tray and
/// the Dock show it again.
pub fn requested(win: u64) -> Action {
    let windows = entry::app_windows();
    let live = windows.iter().any(|(id, _)| *id == win);
    let others_shown = windows
        .iter()
        .any(|(other, window)| *other != win && window.is_visible().unwrap_or(false));
    if !live || others_shown {
        return Action::Close;
    }
    let macos = cfg!(target_os = "macos");
    let approved = crate::runtime().quit.lock().expect("quit chain").approved();
    let (chosen, notice) = {
        let mut prefs = PREFS.lock().expect("close prefs");
        let chosen = action(approved, macos, tray::exists() && prefs.close_to_tray);
        (
            chosen,
            chosen == Action::Hide && take_notice(&mut prefs, macos),
        )
    };
    match chosen {
        Action::Close => {}
        Action::Hide => entry::op(win, "hide"),
        Action::Quit => quit_chain::ask("last-window"),
    }
    if notice {
        show_notice();
    }
    chosen
}

/// `closeToTrayNoticeShown` is stored (`native_sink`'s handler has the core's prefs owner write it), then the notice
/// shows.
fn show_notice() {
    crate::native_sink::emit("app.closeToTrayNoticeShown", json!({}));
    let lang = tray::language();
    let spec = shell_core::notify_spec::ToastSpec {
        // Node numbers its notifications from 1; this one never meets them.
        id: u64::MAX,
        title: text(lang, "tray.keepsRunningTitle").to_owned(),
        body: text(lang, "tray.keepsRunningBody").to_owned(),
        icon: ICON.get().cloned(),
        silent: false,
    };
    #[cfg(windows)]
    if let Err(error) = shell_core::sys::toast::show(&spec, |_, _, _| {}) {
        crate::log::log("closeToTray.notice_failed", json!({"error":error}));
    }
    #[cfg(not(windows))]
    let _ = spec;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_the_last_shown_window() {
        // quit-guard.test.ts: on Windows the quit is asked for before the window goes, so running turns are asked about
        // and resume.
        assert_eq!(action(false, false, false), Action::Quit);
        // It hides to the tray unless the person turned close-to-tray off.
        assert_eq!(action(false, false, true), Action::Hide);
        // Once a quit is approved it just closes.
        assert_eq!(action(true, false, false), Action::Close);
        assert_eq!(action(true, false, true), Action::Close);
        assert_eq!(action(true, true, false), Action::Close);
        // macOS hides whatever the pref, so tabs and omp keep running and the Dock brings it back.
        assert_eq!(action(false, true, false), Action::Hide);
        assert_eq!(action(false, true, true), Action::Hide);
    }

    #[test]
    fn the_pref_is_on_unless_stored_false_and_the_notice_shown_only_when_stored_true() {
        let read = |data: Value| Prefs::parse(&data);
        // quit-guard.test.ts: `closeToTrayEnabled(undefined | true)` on, `false` off.
        assert!(read(json!({})).close_to_tray);
        assert!(read(json!({"closeToTray":null})).close_to_tray);
        assert!(read(json!({"closeToTray":true})).close_to_tray);
        assert!(read(json!({"closeToTray":"no"})).close_to_tray);
        assert!(!read(json!({"closeToTray":false})).close_to_tray);
        // index.ts: `prefs.get(CLOSE_TO_TRAY_NOTICE_PREF) === true`.
        assert!(!read(json!({})).notice_shown);
        assert!(!read(json!({"closeToTrayNoticeShown":null})).notice_shown);
        assert!(!read(json!({"closeToTrayNoticeShown":"true"})).notice_shown);
        assert!(read(json!({"closeToTrayNoticeShown":true})).notice_shown);
    }

    #[test]
    fn the_notice_shows_once_and_never_on_macos() {
        let mut prefs = Prefs::parse(&json!({}));
        assert!(!take_notice(&mut prefs, true));
        assert!(take_notice(&mut prefs, false));
        assert!(!take_notice(&mut prefs, false));
        assert!(!take_notice(
            &mut Prefs::parse(&json!({"closeToTrayNoticeShown":true})),
            false
        ));
        // Before the first read nothing could record it, so it does not show.
        let mut before = *PREFS.lock().expect("close prefs");
        assert!(!take_notice(&mut before, false));
    }

    #[test]
    fn the_watchs_answer_sets_both_prefs_unless_the_core_told_a_change_since() {
        let prefs = Mutex::new(Prefs::parse(&json!({"closeToTrayNoticeShown": true})));
        let changes = AtomicU64::new(0);
        let read = json!({"closeToTray": false, "closeToTrayNoticeShown": null});
        assert!(read_answered(&prefs, &changes, 0, &read));
        let now = |prefs: &Mutex<Prefs>| *prefs.lock().expect("close prefs");
        assert_eq!(
            now(&prefs),
            Prefs {
                close_to_tray: false,
                notice_shown: false
            }
        );
        // A `prefs.changed` event's values (a change in Settings, with no Node in between).
        told(
            &prefs,
            &changes,
            &json!({"closeToTray": true, "closeToTrayNoticeShown": true}),
        );
        assert!(!read_answered(&prefs, &changes, 0, &read));
        assert_eq!(
            now(&prefs),
            Prefs {
                close_to_tray: true,
                notice_shown: true
            }
        );
    }
}
