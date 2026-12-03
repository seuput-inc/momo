//! Windows' AppUserModelID of this process: what the taskbar groups by and what a toast is attributed to
//! (`shell_core::sys::toast`). A process without one gets no toast at all, and the popup's gate cannot read the
//! notification setting either, so every notification was lost. The host takes the bundle identifier at start (the id
//! the installer's Start-menu shortcut carries) and Node's when it names one (`app.init`'s `appUserModelId`,
//! `app.setAppUserModelId`), before any window exists.

use serde_json::Value;

/// The bundle identifier: `tauri.conf.json`'s `identifier`, electron-builder's `appId`, `src/main/index.ts`' id.
pub const DEFAULT: &str = "com.seuput.momo";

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
        set(DEFAULT);
        assert_eq!(
            shell_core::sys::toast::app_user_model_id().as_deref(),
            Some(DEFAULT)
        );
        apply(
            &json!({"appUserModelId": "com.seuput.momo.test"}),
            "appUserModelId",
        );
        assert_eq!(
            shell_core::sys::toast::app_user_model_id().as_deref(),
            Some("com.seuput.momo.test")
        );
        // An init that names none keeps the start's id: never an empty one.
        apply(&json!({"name": "momo"}), "appUserModelId");
        assert_eq!(
            shell_core::sys::toast::app_user_model_id().as_deref(),
            Some("com.seuput.momo.test")
        );
        apply(&json!({"id": DEFAULT}), "id");
        assert_eq!(
            shell_core::sys::toast::app_user_model_id().as_deref(),
            Some(DEFAULT)
        );
    }
}
