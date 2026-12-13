//! The taskbar and Windows notifications share an AppUserModelID. The host sets the installer's Start-menu
//! shortcut id before creating any window. Legacy `app.init` and `app.setAppUserModelId` can override it.

use serde_json::Value;

/// The bundle identifier in `tauri.conf.json` and electron-builder's `appId`.
pub const DEFAULT: &str = "com.seuput.momo";

/// If Windows cannot read back the process AppUserModelID, restore it for the taskbar and
/// pass the shortcut id directly to WinRT without depending on a second read.
#[cfg(any(windows, test))]
pub fn notification_id(current: Option<&str>, restore: impl FnOnce(&str)) -> &str {
    current
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| {
            restore(DEFAULT);
            DEFAULT
        })
}

/// The id `params` names under `key`, trimmed; none when it is missing or blank.
pub fn requested<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params[key]
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// Makes `id` this process's AppUserModelID. Nothing off Windows.
pub fn set(id: &str) {
    #[cfg(windows)]
    shell_core::sys::system::set_app_user_model_id(id);
    #[cfg(not(windows))]
    let _ = id;
}

/// `app.init` and `app.setAppUserModelId`: the id Node names, if it names one; the start's id stays otherwise.
pub fn apply(params: &Value, key: &str) {
    if let Some(id) = requested(params, key) {
        set(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_default_is_the_bundle_identifier() {
        let config: Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
        assert_eq!(config["identifier"], DEFAULT);
        let builder = include_str!("../../../../../electron-builder.win.yml");
        assert!(
            builder
                .lines()
                .any(|line| line == format!("appId: {DEFAULT}"))
        );
    }

    #[test]
    fn notifications_restore_a_missing_id_and_keep_an_explicit_one() {
        for missing in [None, Some(""), Some(" ")] {
            let mut restored = String::new();
            let id = notification_id(missing, |id| restored.push_str(id));
            assert_eq!(id, DEFAULT);
            assert_eq!(restored, DEFAULT);
        }
        let explicit = "com.seuput.momo.test";
        assert_eq!(
            notification_id(Some(explicit), |_| panic!("overwrote explicit id")),
            explicit
        );
    }

    #[test]
    fn only_a_named_id_is_requested() {
        assert_eq!(
            requested(
                &json!({"appUserModelId": " com.example.app "}),
                "appUserModelId"
            ),
            Some("com.example.app")
        );
        assert_eq!(
            requested(&json!({"appUserModelId": ""}), "appUserModelId"),
            None
        );
        assert_eq!(
            requested(&json!({"appUserModelId": 3}), "appUserModelId"),
            None
        );
        assert_eq!(requested(&json!({}), "appUserModelId"), None);
        assert_eq!(requested(&json!({"id": "a.b"}), "id"), Some("a.b"));
    }

    /// The process-wide id is shared by every test of this binary, so the whole sequence is one test.
    #[cfg(windows)]
    #[test]
    fn app_init_s_id_is_the_one_a_toast_is_attributed_to() {
        assert_eq!(notification_id(None, set), DEFAULT);
        assert_eq!(
            crate::sys::toast::app_user_model_id().as_deref(),
            Some(DEFAULT)
        );
        apply(
            &json!({"appUserModelId": "com.seuput.momo.test"}),
            "appUserModelId",
        );
        assert_eq!(
            crate::sys::toast::app_user_model_id().as_deref(),
            Some("com.seuput.momo.test")
        );
        // An init that names none keeps the start's id: never an empty one.
        apply(&json!({"name": "momo"}), "appUserModelId");
        assert_eq!(
            crate::sys::toast::app_user_model_id().as_deref(),
            Some("com.seuput.momo.test")
        );
        apply(&json!({"id": DEFAULT}), "id");
        assert_eq!(
            crate::sys::toast::app_user_model_id().as_deref(),
            Some(DEFAULT)
        );
    }
}
