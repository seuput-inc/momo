//! `power.*`: suspend/resume/lock/battery events, idle time and the blockers
//! (`powerSaveBlocker`).
//!
//! momo-core's keep-awake (`core/src/hub/desktop/awake.rs`) asks for its blockers on the shell's port
//! (`power.blockerStart`/`power.blockerStop`, `core_ask`) and hears each change of the power source
//! (`desktop.power {onAc}`, its lid on a charging laptop). The blockers a core asked for are its own: when that core
//! ends or the next one starts they go (`core_gone`), so a core that crashed never leaves this computer awake.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use serde_json::{Value, json};
use shell_core::desk_state::{BlockerKind, Blockers, Msg};

use crate::host::Call;
use crate::system;
use crate::wire::WireError;

thread_local! {
    static BLOCKERS: RefCell<Blockers> = RefCell::new(Blockers::default());
    /// The ids of `BLOCKERS` that momo-core asked for (`core_ask`).
    static CORE_OWNED: RefCell<HashSet<String>> = RefCell::default();
    static ON_BATTERY: Cell<bool> = const { Cell::new(false) };
    static SUSPENDED: Cell<bool> = const { Cell::new(false) };
}

fn event(name: &str) {
    crate::native_services::watchdog::power(name);
    crate::preview::tabs::power(name);
    crate::native_sink::emit("power.event", json!({ "name": name }));
}

#[cfg(any(test, feature = "test-automation"))]
pub fn blocked() -> bool {
    BLOCKERS.with(|b| b.borrow().wanted().0)
}

/// UI thread.
pub fn init() {
    ON_BATTERY.set(system::on_battery());
}

/// One message of the hidden window. UI thread.
pub fn message(msg: Msg) {
    match msg {
        Msg::Suspend => {
            SUSPENDED.set(true);
            event("suspend");
        }
        // Windows sends RESUMEAUTOMATIC and then RESUMESUSPEND on input; Electron's `resume` fires once.
        Msg::Resume => {
            if SUSPENDED.replace(false) {
                event("resume");
            }
        }
        Msg::Lock => {
            event("lock-screen");
        }
        Msg::Unlock => {
            event("unlock-screen");
        }
        Msg::Shutdown => event("shutdown"),
        Msg::PowerStatus => {
            let battery = system::on_battery();
            if ON_BATTERY.replace(battery) != battery {
                crate::native_sink::emit(
                    "power.event",
                    json!({ "name": if battery { "on-battery" } else { "on-ac" }, "onBattery": battery }),
                );
                // A core that is not running reads the source again when its desktop starts (`tools.onBattery`).
                crate::core_ipc::push_method("desktop.power", json!({ "onAc": !battery }));
            }
        }
        Msg::SettingChange | Msg::DisplayChange | Msg::Hotkey(_) => {}
    }
}

pub fn handle(call: Call) {
    match call.method.as_str() {
        "power.idleTime" => {
            let seconds = system::idle_seconds().unwrap_or(0);
            call.ok(json!({ "seconds": seconds }));
        }
        "power.blockerStart" => {
            let Some(id) = blocker_id(&call.params) else {
                return call.err("invalid", "power.blockerStart needs an id");
            };
            let Some(kind) = call.str("type").as_deref().and_then(BlockerKind::parse) else {
                return call.err("invalid", "power.blockerStart: type must be prevent-app-suspension or prevent-display-sleep");
            };
            crate::ui::run(move || {
                let result = change(&id, |b, _| b.start(id.clone(), kind), &system::set_blockers);
                answer(call, result);
            });
        }
        "power.blockerStop" => {
            let Some(id) = blocker_id(&call.params) else {
                return call.err("invalid", "power.blockerStop needs an id");
            };
            crate::ui::run(move || {
                let result = change(
                    &id,
                    |b, _| {
                        b.stop(&id);
                    },
                    &system::set_blockers,
                );
                answer(call, result);
            });
        }
        _ => call.unsupported(),
    }
}

/// A blocker's id as both callers name it.
fn blocker_id(params: &Value) -> Option<String> {
    params.get("id").map(ToString::to_string)
}

fn answer(call: Call, result: Result<(), String>) {
    match result {
        Ok(()) => call.ok(json!({})),
        Err(message) => call.err("failed", message),
    }
}

/// What the OS is told the table wants: `system::set_blockers` (the UI thread's execution state on Windows), a fake in
/// the tests.
type Os<'a> = &'a dyn Fn(bool, bool) -> Result<(), String>;

/// Changes the table for `id` (`edit`), then has the OS hold what the table now wants. When the OS refuses, `id` goes
/// back to what it was, its kind and whether the core owned it, and the OS is told that table again (macOS takes one
/// assertion per kind, so a refusal may have been applied in part). The table never counts a blocker the OS was not
/// given, and a stop the OS refused stays the core's for `core_gone` to let go. UI thread.
fn change(
    id: &str,
    edit: impl FnOnce(&mut Blockers, &mut HashSet<String>),
    os: Os<'_>,
) -> Result<(), String> {
    BLOCKERS.with(|blockers| {
        CORE_OWNED.with(|owned| {
            let (mut blockers, mut owned) = (blockers.borrow_mut(), owned.borrow_mut());
            let (kind, core) = (blockers.kind(id), owned.contains(id));
            edit(&mut blockers, &mut owned);
            let (system_on, display) = blockers.wanted();
            let Err(message) = os(system_on, display) else {
                return Ok(());
            };
            match kind {
                Some(kind) => blockers.start(id.to_owned(), kind),
                None => {
                    blockers.stop(id);
                }
            }
            if core {
                owned.insert(id.to_owned());
            } else {
                owned.remove(id);
            }
            let (system_on, display) = blockers.wanted();
            if let Err(again) = os(system_on, display) {
                crate::log::log("power.restore_failed", json!({ "error": again }));
            }
            Err(message)
        })
    })
}

/// Whether `method` is one of the blocker asks momo-core sends on the shell's port.
pub fn core_asks(method: &str) -> bool {
    matches!(method, "power.blockerStart" | "power.blockerStop")
}

/// momo-core's `power.blockerStart {id, type}` / `power.blockerStop {id}`: the same blockers as a service call's, held
/// as the core's. UI thread.
pub fn core_ask(method: &str, params: &Value) -> Result<Value, WireError> {
    core_ask_with(method, params, &system::set_blockers)
}

fn core_ask_with(method: &str, params: &Value, os: Os<'_>) -> Result<Value, WireError> {
    let (id, start) = parse_core_ask(method, params)?;
    let edit = |blockers: &mut Blockers, owned: &mut HashSet<String>| match start {
        Some(kind) => {
            blockers.start(id.clone(), kind);
            owned.insert(id.clone());
        }
        None => {
            blockers.stop(&id);
            owned.remove(&id);
        }
    };
    change(&id, edit, os)
        .map(|()| json!({}))
        .map_err(|message| WireError::new("failed", message))
}

/// A core ask's blocker id, and the kind it starts (`None`: a stop).
fn parse_core_ask(
    method: &str,
    params: &Value,
) -> Result<(String, Option<BlockerKind>), WireError> {
    let id = blocker_id(params)
        .ok_or_else(|| WireError::new("invalid", format!("{method} needs an id")))?;
    if method != "power.blockerStart" {
        return Ok((id, None));
    }
    let kind = params["type"]
        .as_str()
        .and_then(BlockerKind::parse)
        .ok_or_else(|| {
            WireError::new(
                "invalid",
                "power.blockerStart: type must be prevent-app-suspension or prevent-display-sleep",
            )
        })?;
    Ok((id, Some(kind)))
}

/// The core that asked for blockers ended, or the next one starts: what it asked for goes. Nobody is left to let go
/// of them later, so the table drops them even if the OS refuses (the next change tells the OS again). UI thread.
pub fn core_gone() {
    core_gone_with(&system::set_blockers);
}

fn core_gone_with(os: Os<'_>) {
    let released = BLOCKERS.with(|blockers| {
        CORE_OWNED.with(|owned| {
            let mut blockers = blockers.borrow_mut();
            let mut released = false;
            for id in owned.borrow_mut().drain() {
                released |= blockers.stop(&id);
            }
            released.then(|| blockers.wanted())
        })
    });
    if let Some((system_on, display)) = released
        && let Err(message) = os(system_on, display)
    {
        crate::log::log("power.release_failed", json!({ "error": message }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(id: &str) -> Value {
        json!({"id": id, "type": "prevent-app-suspension"})
    }

    fn stop(id: &str) -> Value {
        json!({"id": id})
    }

    fn core_owned() -> usize {
        CORE_OWNED.with(|owned| owned.borrow().len())
    }

    // Each test runs on its own thread, so each starts with empty thread-local tables, as the UI thread does.

    #[test]
    fn the_cores_blockers_hold_until_it_stops_them_or_ends_and_leave_the_others_alone() {
        let told = RefCell::new(Vec::new());
        let os = |system_on: bool, display: bool| {
            told.borrow_mut().push((system_on, display));
            Ok(())
        };
        // A blocker someone else started (a service call) is not the core's.
        let service = blocker_id(&json!({"id": 1})).unwrap();
        change(
            &service,
            |b, _| b.start(service.clone(), BlockerKind::AppSuspension),
            &os,
        )
        .unwrap();
        core_ask_with("power.blockerStart", &start("keepAwake:1"), &os).unwrap();
        core_ask_with("power.blockerStart", &start("keepAwake:2"), &os).unwrap();
        assert_eq!(core_owned(), 2);
        core_ask_with("power.blockerStop", &stop("keepAwake:1"), &os).unwrap();
        assert_eq!(core_owned(), 1);
        assert!(blocked());
        // The core ends: its last blocker goes, the service's stays.
        core_gone_with(&os);
        assert_eq!(core_owned(), 0);
        assert!(blocked());
        change(
            &service,
            |b, _| {
                b.stop(&service);
            },
            &os,
        )
        .unwrap();
        assert!(!blocked());
        // Nothing of the core's is left to release, so the OS hears nothing more.
        let asked = told.borrow().len();
        core_gone_with(&os);
        assert_eq!(told.borrow().len(), asked);
        assert_eq!(told.borrow().last(), Some(&(false, false)));
    }

    #[test]
    fn a_start_the_os_refuses_leaves_no_blocker_behind() {
        let told = RefCell::new(Vec::new());
        let refuse = |system_on: bool, display: bool| {
            told.borrow_mut().push((system_on, display));
            if system_on {
                Err("IOPMAssertionCreateWithName failed: -1".to_owned())
            } else {
                Ok(())
            }
        };
        let refused =
            core_ask_with("power.blockerStart", &start("keepAwake:1"), &refuse).unwrap_err();
        assert_eq!(refused.code, "failed");
        // No ghost entry: nothing reads held, nothing is the core's, and the OS was told the table again.
        assert!(!blocked());
        assert_eq!(core_owned(), 0);
        assert_eq!(*told.borrow(), [(true, false), (false, false)]);
        // A later start the OS accepts holds; its stop lets this computer sleep again.
        let accept = |_: bool, _: bool| Ok(());
        core_ask_with("power.blockerStart", &start("keepAwake:1"), &accept).unwrap();
        core_ask_with("power.blockerStop", &stop("keepAwake:1"), &accept).unwrap();
        assert!(!blocked());
    }

    #[test]
    fn a_stop_the_os_refuses_stays_the_cores_so_its_end_still_lets_go() {
        let accept = |_: bool, _: bool| Ok(());
        core_ask_with("power.blockerStart", &start("keepAwake:1"), &accept).unwrap();
        let refuse_release = |system_on: bool, _: bool| {
            if system_on {
                Ok(())
            } else {
                Err("SetThreadExecutionState failed".to_owned())
            }
        };
        let refused =
            core_ask_with("power.blockerStop", &stop("keepAwake:1"), &refuse_release).unwrap_err();
        assert_eq!(refused.code, "failed");
        // Still held, and still the core's.
        assert!(blocked());
        assert_eq!(core_owned(), 1);
        // The core ends before it asks again: its end releases the blocker and tells the OS.
        let told = RefCell::new(Vec::new());
        core_gone_with(&|system_on, display| {
            told.borrow_mut().push((system_on, display));
            Ok(())
        });
        assert!(!blocked());
        assert_eq!(core_owned(), 0);
        assert_eq!(*told.borrow(), [(false, false)]);
    }

    #[test]
    fn a_malformed_core_ask_changes_nothing() {
        let os =
            |_: bool, _: bool| -> Result<(), String> { panic!("the OS heard a malformed ask") };
        for (method, params) in [
            (
                "power.blockerStart",
                json!({"type": "prevent-app-suspension"}),
            ),
            (
                "power.blockerStart",
                json!({"id": "keepAwake:1", "type": "nap"}),
            ),
            ("power.blockerStop", json!({})),
        ] {
            let refused = core_ask_with(method, &params, &os).unwrap_err();
            assert_eq!(refused.code, "invalid", "{method} {params}");
        }
        assert_eq!(core_owned(), 0);
        assert!(!blocked());
        assert!(core_asks("power.blockerStart") && core_asks("power.blockerStop"));
        assert!(!core_asks("power.idleTime"));
    }
}
