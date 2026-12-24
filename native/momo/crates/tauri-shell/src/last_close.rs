//! Closing the last shown app window (docs/rust-node-removal.md W4; was `quit-guard.ts` `lastWindowCloseAction`, the
//! `close` handler of `window.ts` and its wiring in `index.ts`). Settings › General › Window's close-to-tray prefs come
//! from the core's prefs store: read as each core connection opens and then told on every change, whoever made it
//! (`prefs.watch` and its `prefs.changed` events on the shell's connection), so a close decides at once, with no Node.

use crate::{entry, quit_chain, tray};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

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
}

impl Prefs {
    /// From the stored values by key (`{closeToTray}`, `null` when unset).
    fn parse(values: &Value) -> Self {
        Self {
            close_to_tray: values[CLOSE_TO_TRAY_PREF] != false,
        }
    }
}

/// Before the first read: the pref's default.
static PREFS: Mutex<Prefs> = Mutex::new(Prefs {
    close_to_tray: true,
});

/// Counts the core's change events, so a watch's answer sent before one never replaces what it told.
static CHANGES: AtomicU64 = AtomicU64::new(0);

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

/// Only watch snapshots contain `values`. A page edit's separate `{window, effect}` event must not reset them.
pub fn prefs_changed(data: &Value) {
    if let Some(values) = data.get("values") {
        told(&PREFS, &CHANGES, values);
        crate::preview::tabs::saver_prefs(values);
    }
}

fn told(prefs: &Mutex<Prefs>, changes: &AtomicU64, values: &Value) {
    let mut prefs = prefs.lock().expect("close prefs");
    changes.fetch_add(1, Ordering::SeqCst);
    *prefs = Prefs::parse(values);
    crate::theme::from_prefs(values);
}

/// `closeToTray` (`src/shared/desktop-prefs.ts` `CLOSE_TO_TRAY_PREF`).
const CLOSE_TO_TRAY_PREF: &str = "closeToTray";

/// The core keeps one watch per file and connection. Read all shell prefs together on the desktop
/// startup worker at each bind, so the saved scheme reaches the UI queue before window creation.
pub fn load() {
    let Some(file) = crate::core_ipc::prefs_file() else {
        return;
    };
    let before = CHANGES.load(Ordering::SeqCst);
    match crate::cores::call(
        "prefs.watch",
        json!({"file": file, "keys": [CLOSE_TO_TRAY_PREF, "themeSource", "previewMemorySaver",
            "previewMemorySaverHours"]}),
    ) {
        Ok(read) => {
            if read_answered(&PREFS, &CHANGES, before, &read) {
                crate::preview::tabs::saver_prefs(&read);
            }
        }
        Err(error) => crate::log::log("prefs.watch_failed", json!({"error": error.message})),
    }
}

/// The core's answer to a watch sent after `before` change events: kept unless one came since (its values are newer:
/// the core may send an event before the answer of the watch that registered it).
fn read_answered(prefs: &Mutex<Prefs>, changes: &AtomicU64, before: u64, read: &Value) -> bool {
    let mut prefs = prefs.lock().expect("close prefs");
    if changes.load(Ordering::SeqCst) != before {
        return false;
    }
    *prefs = Prefs::parse(read);
    crate::theme::from_prefs(read);
    true
}

/// App window `win` is asked to close by its person (caption button, Alt+F4, ⌘W, Close Window) or by Node
/// (`win.op close`, Electron's `close()`). UI thread. `Close`: the caller closes it. A window already closing, or
/// beside another shown one, just closes. A hidden window stays an app window, so the tray and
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
    let close_to_tray = PREFS.lock().expect("close prefs").close_to_tray;
    let chosen = action(approved, macos, tray::exists() && close_to_tray);
    match chosen {
        Action::Close => {}
        Action::Hide => entry::op(win, "hide"),
        Action::Quit => quit_chain::ask("last-window"),
    }
    chosen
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
    fn the_pref_is_on_unless_stored_false() {
        let read = |data: Value| Prefs::parse(&data);
        // quit-guard.test.ts: `closeToTrayEnabled(undefined | true)` on, `false` off.
        assert!(read(json!({})).close_to_tray);
        assert!(read(json!({"closeToTray":null})).close_to_tray);
        assert!(read(json!({"closeToTray":true})).close_to_tray);
        assert!(read(json!({"closeToTray":"no"})).close_to_tray);
        assert!(!read(json!({"closeToTray":false})).close_to_tray);
    }

    #[test]
    fn the_watchs_answer_sets_the_pref_unless_the_core_told_a_change_since() {
        let prefs = Mutex::new(Prefs::parse(&json!({})));
        let changes = AtomicU64::new(0);
        let read = json!({"closeToTray": false});
        assert!(read_answered(&prefs, &changes, 0, &read));
        let now = |prefs: &Mutex<Prefs>| *prefs.lock().expect("close prefs");
        assert_eq!(
            now(&prefs),
            Prefs {
                close_to_tray: false,
            }
        );
        // A `prefs.changed` event's values (a change in Settings, with no Node in between).
        told(&prefs, &changes, &json!({"closeToTray": true}));
        assert!(!read_answered(&prefs, &changes, 0, &read));
        assert_eq!(
            now(&prefs),
            Prefs {
                close_to_tray: true,
            }
        );
    }
}
