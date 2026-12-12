//! `prefs.watch {file, keys}` (the shell's `client: "shell"` connection, `tauri-shell/src/last_close.rs`): answers the
//! keys' values now (`{key: value}`, `null` for a key that is not set) and then sends `prefs.changed {file, values}`
//! on that connection each time one of them holds something else, whoever changed it: main's `prefs` hub calls, the
//! shell's own `prefs.update`, a migration, or a person's edit of the file the core reads again. So the shell decides
//! with what is stored without main pushing it (main's `app.closeToTray` push, deleted).
//!
//! A watch reads and registers under the file's one lock, so no change lands between its answer and its first event;
//! `values` always carries every watched key. A connection's second watch of the same file replaces its first; one
//! whose connection ended goes with the next watch of that file. Changes are told under the file's lock too, so the
//! events keep the order of the changes. The shell's `themeSource` is derived from both saved theme keys.

use std::sync::{Arc, LazyLock, Mutex};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Prefs, prefs, read_key};
use crate::relock::Relock;
use crate::server::{Events, Fault, Registry, Reply};

struct Watcher {
    prefs: Arc<Prefs>,
    /// The file as the watcher named it, echoed in its events.
    file: String,
    keys: Vec<String>,
    /// The values it was last told (or answered).
    told: Map<String, Value>,
    events: Events,
}

static WATCHERS: LazyLock<Mutex<Vec<Watcher>>> = LazyLock::new(Mutex::default);

fn values(store: &Map<String, Value>, keys: &[String]) -> Result<Map<String, Value>, Fault> {
    keys.iter()
        .map(|key| {
            let value = if key == "themeSource" {
                json!(super::theme::source(
                    store.get("themeName").unwrap_or(&Value::Null),
                    store.get("theme").unwrap_or(&Value::Null),
                ))
            } else {
                read_key(store, key)?.unwrap_or(Value::Null)
            };
            Ok((key.clone(), value))
        })
        .collect()
}

/// Answers the keys' values and tells `events` of each later change of them.
pub(super) fn watch(
    file: &str,
    keys: Vec<String>,
    events: Events,
) -> Result<Map<String, Value>, Fault> {
    let prefs = prefs(file)?;
    let state = prefs.current()?;
    let told = values(&state.store, &keys)?;
    let mut watchers = WATCHERS.relock();
    watchers.retain(|w| !Arc::ptr_eq(&w.prefs, &prefs) || w.events.reaches_another(&events));
    watchers.push(Watcher {
        prefs: Arc::clone(&prefs),
        file: file.to_owned(),
        keys,
        told: told.clone(),
        events,
    });
    drop(watchers);
    drop(state);
    Ok(told)
}

/// `prefs`' store is now `store` (the caller holds the file's lock): each watcher of it whose keys now hold something
/// else hears `prefs.changed`.
pub(super) fn changed(prefs: &Arc<Prefs>, store: &Map<String, Value>) {
    let mut watchers = WATCHERS.relock();
    for watcher in watchers.iter_mut().filter(|w| Arc::ptr_eq(&w.prefs, prefs)) {
        let Ok(now) = values(store, &watcher.keys) else {
            continue;
        };
        if now == watcher.told {
            continue;
        }
        watcher.told = now.clone();
        watcher.events.send(
            "prefs.changed",
            &json!({"file": watcher.file, "values": now}),
        );
    }
}

#[derive(Deserialize)]
struct Watch {
    file: String,
    keys: Vec<String>,
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("prefs.watch", |call| {
        let events = call.events.clone();
        let read = call
            .params::<Watch>()
            .and_then(|Watch { file, keys }| watch(&file, keys, events));
        Box::pin(async move { Reply::json(&read?) })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use momo_base::wire::Frame;
    use tokio::sync::mpsc::UnboundedReceiver;

    fn told(frames: &mut UnboundedReceiver<Frame>) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let line: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(line["event"], "prefs.changed");
            out.push(line["data"].clone());
        }
        out
    }

    #[test]
    fn answers_the_keys_then_tells_each_change_of_them_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prefs.json");
        std::fs::write(&file, r#"{"closeToTray": false, "other": 1}"#).unwrap();
        let file = file.to_string_lossy().into_owned();
        let keys = ["closeToTray", "closeToTrayNoticeShown"].map(String::from);
        let (events, _keep, mut frames) = Events::capture();

        // As `prefs.read` answered: the values held now, `null` for a key that is not set.
        let answer = watch(&file, keys.to_vec(), events).unwrap();
        assert_eq!(
            Value::Object(answer),
            json!({"closeToTray": false, "closeToTrayNoticeShown": null})
        );
        assert!(told(&mut frames).is_empty());

        // Main's change (the hub's `set`): told with every watched key.
        super::super::set(&file, "closeToTray", json!(true)).unwrap();
        assert_eq!(
            told(&mut frames),
            vec![
                json!({"file": file, "values": {"closeToTray": true, "closeToTrayNoticeShown": null}})
            ]
        );
        // Another key, or the same value again: nothing to tell.
        super::super::set(&file, "other", json!(2)).unwrap();
        super::super::set(&file, "closeToTray", json!(true)).unwrap();
        assert!(told(&mut frames).is_empty());
        // The shell's own `prefs.update` and a delete are changes like any other.
        super::super::set_if_changed(&file, "closeToTrayNoticeShown", json!(true)).unwrap();
        super::super::delete(&file, "closeToTray").unwrap();
        assert_eq!(
            told(&mut frames),
            vec![
                json!({"file": file, "values": {"closeToTray": true, "closeToTrayNoticeShown": true}}),
                json!({"file": file, "values": {"closeToTray": null, "closeToTrayNoticeShown": true}}),
            ]
        );
        super::super::flush(std::time::Duration::from_secs(5));
    }

    #[test]
    fn the_shell_gets_the_saved_scheme_then_only_effective_source_changes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prefs.json");
        std::fs::write(&file, r#"{"themeName":"github-dark","theme":"light"}"#).unwrap();
        let file = file.to_string_lossy().into_owned();
        let (events, _keep, mut frames) = Events::capture();
        let answer = watch(&file, vec!["themeSource".into()], events).unwrap();
        assert_eq!(answer["themeSource"], "dark");
        super::super::set(&file, "themeName", json!("gruvbox-dark")).unwrap();
        assert!(told(&mut frames).is_empty());
        super::super::set(&file, "themeName", json!("system")).unwrap();
        super::super::delete(&file, "themeName").unwrap();
        assert_eq!(
            told(&mut frames),
            vec![
                json!({"file":file,"values":{"themeSource":"system"}}),
                json!({"file":file,"values":{"themeSource":"light"}})
            ]
        );
        super::super::flush(std::time::Duration::from_secs(5));
    }

    #[test]
    fn a_connections_second_watch_replaces_its_first() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prefs.json");
        let file = file.to_string_lossy().into_owned();
        let keys = vec!["closeToTray".to_owned()];
        let (events, _keep, mut frames) = Events::capture();
        watch(&file, keys.clone(), events.clone()).unwrap();
        watch(&file, keys.clone(), events).unwrap();
        // Another connection's watch stays beside it.
        let (other, _keep_other, mut other_frames) = Events::capture();
        watch(&file, keys, other).unwrap();

        super::super::set(&file, "closeToTray", json!(false)).unwrap();
        assert_eq!(told(&mut frames).len(), 1);
        assert_eq!(told(&mut other_frames).len(), 1);
        super::super::flush(std::time::Duration::from_secs(5));
    }
}
