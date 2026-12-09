//! `prefs.read {file, keys}` on the shell's `client: "shell"` connection: the values the shell decides with, read
//! from the core's own prefs store (`crate::prefs::get`), so the shell holds them from the core's start instead of
//! waiting for main to push them. First reader: the last-window close's `closeToTray` and `closeToTrayNoticeShown`
//! (`tauri-shell/src/last_close.rs`). Answers `{key: value}` with `null` for a key that is not set.

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::server::{Fault, Registry, Reply};

#[derive(Deserialize)]
struct Read {
    file: String,
    keys: Vec<String>,
}

fn read(file: &str, keys: &[String]) -> Result<Map<String, Value>, Fault> {
    keys.iter()
        .map(|key| {
            Ok((
                key.clone(),
                crate::prefs::get(file, key)?.unwrap_or(Value::Null),
            ))
        })
        .collect()
}

pub fn register(registry: &mut Registry) {
    registry.add("prefs.read", |call| {
        let read = call
            .params::<Read>()
            .and_then(|Read { file, keys }| read(&file, &keys));
        Box::pin(async move { Reply::json(&read?) })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_asked_keys_and_null_for_one_not_set() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prefs.json");
        std::fs::write(
            &file,
            r#"{"closeToTray": false, "closeToTrayNoticeShown": true, "other": 1}"#,
        )
        .unwrap();
        let file = file.to_string_lossy();
        let keys = ["closeToTray", "closeToTrayNoticeShown", "missing"].map(String::from);
        assert_eq!(
            Value::Object(read(&file, &keys).unwrap()),
            json!({"closeToTray": false, "closeToTrayNoticeShown": true, "missing": null})
        );
    }
}
