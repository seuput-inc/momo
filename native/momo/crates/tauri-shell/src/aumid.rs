//! Windows groups taskbar windows by AppUserModelID. The host sets the installer's Start-menu
//! shortcut id before creating any window. Legacy `app.init` and `app.setAppUserModelId` can override it.

use serde_json::Value;

/// The bundle identifier in `tauri.conf.json` and electron-builder's `appId`.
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
}
