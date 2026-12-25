//! A phone's tabs follow its paired device id across launches. The pool still checks each tab
//! (deleted sessions, bot folders and paths) before the window exists. Only after every check
//! returns can we discard layouts of phones that are no longer paired.

use std::path::Path;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::store::FileDevices;
use crate::server::Fault;

/// `prefs::update` on `webTabLayouts`, including the lock and the desktop cache invalidation.
type Update =
    fn(&str, &mut dyn FnMut(Option<&Value>) -> Option<Value>) -> Result<Option<Value>, Fault>;
static UPDATE: OnceLock<Update> = OnceLock::new();

pub fn install(update: Update) {
    let _ = UPDATE.set(update);
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Request {
    user_data: String,
    file: String,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Action {
    Save {
        device_id: String,
        layout: Option<Value>,
    },
    Read,
    Prune,
}

fn save(current: Option<&Value>, device_id: &str, layout: Option<&Value>) -> Option<Value> {
    let mut all = current
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    match layout {
        Some(layout) => {
            // Compare in stored key order, as the desktop's layout writer does.
            if all.get(device_id).is_some_and(|old| {
                serde_json::to_string(old).ok() == serde_json::to_string(layout).ok()
            }) {
                return None;
            }
            all.insert(device_id.to_owned(), layout.clone());
        }
        None => {
            if all.shift_remove(device_id).is_none()
                && current.is_none_or(|v| v.is_null() || v.is_object())
            {
                return None;
            }
        }
    }
    Some(Value::Object(all))
}

/// Native windows use the same pairing check and serialized preferences as the hosted path.
fn desktop(profile: &Path, action: Action) -> Result<Value, Fault> {
    call(Request {
        file: profile.join("prefs.json").to_string_lossy().into_owned(),
        user_data: profile.to_string_lossy().into_owned(),
        action,
    })
}

/// The saved layouts of the devices still paired, those of any other device forgotten.
fn kept_layouts(profile: &Path) -> Result<Value, Fault> {
    let mut current = desktop(profile, Action::Read)?;
    if current["prune"] == true {
        desktop(profile, Action::Prune)?;
    }
    Ok(current["layouts"].take())
}

pub fn read_desktop(profile: &Path, device: &str) -> Result<Value, Fault> {
    Ok(kept_layouts(profile)?
        .get_mut(device)
        .map(Value::take)
        .unwrap_or_default())
}

/// The paired devices with tabs to give back at launch: never one whose cookie would be refused as expired. Its layout
/// and pairing stay until it next asks, so a wrong clock at launch loses nothing.
pub fn restorable(profile: &Path) -> Result<Vec<String>, Fault> {
    let layouts = kept_layouts(profile)?;
    let now = super::now_ms();
    Ok(FileDevices::open(profile)
        .devices()
        .into_iter()
        .filter(|device| !device.expired(now) && layouts.get(&device.device_id).is_some())
        .map(|device| device.device_id)
        .collect())
}

pub fn save_desktop(profile: &Path, device_id: String, layout: &Value) -> Result<(), Fault> {
    desktop(
        profile,
        Action::Save {
            device_id,
            layout: (!layout.is_null()).then(|| layout.clone()),
        },
    )
    .map(drop)
}

pub(super) fn call(request: Request) -> Result<Value, Fault> {
    let dir = Path::new(&request.user_data);
    if dir.join("prefs.json") != Path::new(&request.file) {
        return Err(Fault::new(
            "invalid_params",
            "Window layouts and paired devices must share a profile",
        ));
    }
    let update = UPDATE
        .get()
        .ok_or_else(|| Fault::new("no_instance", "Web layout preferences are not connected"))?;
    let file = &request.file;
    match request.action {
        Action::Save { device_id, layout } => {
            update(file, &mut |current| {
                save(current, &device_id, layout.as_ref())
            })?;
        }
        Action::Read => {
            let current = update(file, &mut |_| None)?.unwrap_or_default();
            let (paired, complete) = FileDevices::open(dir).paired();
            let mut layouts = Map::new();
            let mut prune = !current.is_null() && !current.is_object();
            if let Value::Object(all) = current {
                for (id, layout) in all {
                    if paired.contains(&id) {
                        layouts.insert(id, layout);
                    } else {
                        prune = true;
                    }
                }
            }
            return Ok(json!({"layouts": layouts, "prune": complete && prune}));
        }
        Action::Prune => {
            // Read both books afresh. Never write the snapshot we handed out before validation.
            let (paired, complete) = FileDevices::open(dir).paired();
            if complete {
                update(file, &mut |current| {
                    let current = current.filter(|v| !v.is_null())?;
                    let mut kept = current.as_object().cloned().unwrap_or_default();
                    kept.retain(|id, _| paired.contains(id));
                    (current.as_object() != Some(&kept)).then_some(Value::Object(kept))
                })?;
            }
        }
    }
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_only_changes_and_preserves_the_other_windows() {
        let current = json!({"first":{"tabs":[]}, "second":{"version":1}, "third":{}});
        assert_eq!(save(Some(&current), "first", Some(&current["first"])), None);
        assert_eq!(save(Some(&current), "absent", None), None);
        assert_eq!(save(None, "absent", None), None);
        let changed = save(Some(&current), "first", None).unwrap();
        assert_eq!(
            changed.to_string(),
            r#"{"second":{"version":1},"third":{}}"#
        );
    }
}
