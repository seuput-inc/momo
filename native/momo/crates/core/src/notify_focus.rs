//! `notify.focus` → `{quiet}` (unit 13, A01; Orca's notification-focus-state.ts, macos-focus-state.ts and
//! windows-focus-state.ts, MIT): whether the OS holds notifications back now (macOS Focus or Do Not Disturb, Windows
//! Focus assist). Momo's own notification sound plays only when it does not (main's `system.notify` answers `quiet`):
//! the OS silences its banners then, and a sound of the app's own would break the person's Focus. macOS has no public
//! API; the Focus daemon writes its live assertions to `~/Library/DoNotDisturb/DB/Assertions.json`. Every failed read
//! is "not quiet", so an unreadable store never mutes. The person's own sound file is read through `fs.readBinary`.

use serde_json::{Value, json};

use crate::server::{Registry, Reply};

/// Whether the Focus daemon's assertions name one live record (macOS).
pub fn assertions_active(text: &str) -> bool {
    let Ok(root) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    root.get("data")
        .and_then(Value::as_array)
        .is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry
                    .get("storeAssertionRecords")
                    .and_then(Value::as_array)
                    .is_some_and(|records| !records.is_empty())
            })
        })
}

/// Whether the OS holds notifications back right now; false wherever that cannot be told.
pub fn quiet() -> bool {
    #[cfg(target_os = "macos")]
    {
        let Some(home) = std::env::var_os("HOME") else {
            return false;
        };
        let file = std::path::Path::new(&home).join("Library/DoNotDisturb/DB/Assertions.json");
        std::fs::read_to_string(file).is_ok_and(|text| assertions_active(&text))
    }
    #[cfg(windows)]
    {
        matches!(crate::sys::focus_assist_profile(), Some(1 | 2))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        false
    }
}

pub fn register(registry: &mut Registry) {
    registry.add("notify.focus", |_call| {
        Box::pin(async move { Reply::json(&json!({ "quiet": quiet() })) })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_focus_from_the_daemon_s_live_assertions() {
        assert!(!assertions_active(
            r#"{"data":[{"storeAssertionRecords":[]}]}"#
        ));
        assert!(!assertions_active(r#"{"data":[]}"#));
        assert!(!assertions_active("not json"));
        assert!(!assertions_active(
            r#"{"data":{"storeAssertionRecords":[1]}}"#
        ));
        assert!(assertions_active(
            r#"{"data":[{"storeAssertionRecords":[]},{"storeAssertionRecords":[{"assertionDetails":{"assertionDetailsModeIdentifier":"com.apple.donotdisturb.mode.default"}}]}]}"#
        ));
    }
}
