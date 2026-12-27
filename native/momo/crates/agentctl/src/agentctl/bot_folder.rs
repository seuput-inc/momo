//! The host side of a bot folder move: which tabs it stops, moves and starts again. The desktop
//! (`core/src/pool/desktop_control/callbacks/bot_move.rs`) supplies the pool's rows and acts on the answer.
//! Filesystem recovery runs on the blocking pool and only needs the stored session list when the old file is missing.

use std::collections::{HashMap, HashSet};
use std::path::Path;

pub use super::runtime::bot_cleanup::plan as cleanup;
use crate::server::Fault;
use serde::Deserialize;
use serde_json::{Value, json};

/// A job survived hibernation. Do not sleep and wake the same chat on every bot pass.
pub const PROCESS_HELD: &str = "bot_folder_process_held";

fn refused(message: impl Into<String>) -> Fault {
    Fault::new("bot_folder", message)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tab {
    tab_id: String,
    cwd: String,
    device: Option<String>,
    session_path: Option<String>,
    facts: Option<Value>,
    compacting: Option<bool>,
    resuming: Option<bool>,
    status: String,
    alive: Option<bool>,
}

#[derive(Deserialize)]
struct Query {
    folder: String,
    rows: Vec<Tab>,
    #[serde(default)]
    sessions: Vec<String>,
    #[serde(default)]
    preflight: bool,
    #[serde(default)]
    paths: HashMap<String, String>,
}

/// Only these system aliases are established before the app starts. Never resolve
/// a user-controlled symlink to decide which tabs or files can be moved.
pub(super) fn system_spelling(path: &str) -> &str {
    if cfg!(target_os = "macos")
        && let Some(short) = path
            .strip_prefix("/private")
            .filter(|suffix| suffix.starts_with('/'))
        && matches!(short.split('/').nth(1), Some("tmp" | "var" | "etc"))
        && !short.split('/').any(|part| part == "..")
    {
        return short;
    }
    path
}

/// Compare lexical path components without following links. Match case and Unicode
/// aliases conservatively on the two platforms that normally accept them.
pub(super) fn folder_key(path: &str) -> String {
    let resolved = super::service::host::node_resolve(if path.is_empty() { "." } else { path });
    #[cfg(windows)]
    let resolved = super::service::host::windows_session_path(&resolved).unwrap_or(resolved);
    let resolved = crate::paths::nfc(system_spelling(&resolved));
    if cfg!(windows) || cfg!(target_os = "macos") {
        resolved.to_lowercase()
    } else {
        resolved
    }
}

pub fn inside(cwd: &str, folder: &str) -> bool {
    !cwd.is_empty() && Path::new(&folder_key(cwd)).starts_with(folder_key(folder))
}

/// `release`, `released`, `relocate` and `restart` over the pool's `rows`.
pub fn plan(method: &str, query: Value) -> Result<Value, Fault> {
    tabs(
        method,
        serde_json::from_value(query).map_err(Fault::invalid_params)?,
    )
}

fn tabs(method: &str, query: Query) -> Result<Value, Fault> {
    let folder = folder_key(&query.folder);
    let mut seen = HashSet::new();
    let mut local = query.rows.iter().filter_map(|row| {
        if row.device.as_deref().is_some_and(|id| !id.is_empty()) || seen.contains(&row.tab_id) {
            return None;
        }
        let cwd = folder_key(&row.cwd);
        let sub = Path::new(&cwd).strip_prefix(&folder).ok()?;
        seen.insert(&row.tab_id);
        Some((row, sub.as_os_str().is_empty()))
    });

    match method {
        "release" => {
            let mut ids = Vec::new();
            for (tab, exact) in local {
                if !exact
                    || tab.facts.as_ref().is_some_and(|f| f["busy"] == true)
                    || tab.compacting == Some(true)
                    || tab.resuming == Some(true)
                    || matches!(tab.status.as_str(), "running" | "starting" | "restarting")
                {
                    return Err(refused(format!(
                        "Chat {} still uses {}.",
                        tab.tab_id, tab.cwd
                    )));
                }
                ids.push(&tab.tab_id);
            }
            Ok(json!(ids))
        }
        "released" => {
            if local.any(|(tab, exact)| !exact || tab.alive == Some(true)) {
                return Err(refused(format!(
                    "A chat started in {} while it was being released.",
                    query.folder
                )));
            }
            Ok(Value::Null)
        }
        "relocate" => {
            let mut sessions = Vec::new();
            let mut unique = HashSet::new();
            let mut unwritten = Vec::new();
            for path in &query.sessions {
                if unique.insert(path) {
                    sessions.push(path);
                }
            }
            let mut changed = false;
            for (tab, exact) in local {
                if !exact
                    || tab
                        .session_path
                        .as_deref()
                        .is_some_and(|s| crate::wsl_copy::reference::parse_ref(s).is_some())
                {
                    return Err(refused("A chat in this folder cannot be relocated."));
                }
                match &tab.session_path {
                    Some(path) if !path.is_empty() => {
                        if unique.insert(path) {
                            changed = true;
                            sessions.push(path);
                        }
                    }
                    _ => unwritten.push(&tab.tab_id),
                }
            }
            if !query.preflight && changed {
                return Err(refused("A chat changed after the folder move was checked."));
            }
            Ok(json!({"sessions":sessions,"unwritten":unwritten}))
        }
        "restart" => {
            let tabs: Vec<_> = local
                .filter(|(_, exact)| *exact)
                .map(|(tab, _)| {
                    let mut restart = json!({"tabId":tab.tab_id});
                    if let Some(path) = tab.session_path.as_ref().filter(|p| !p.is_empty()) {
                        restart["sessionPath"] = json!(query.paths.get(path).unwrap_or(path));
                    }
                    restart
                })
                .collect();
            Ok(json!(tabs))
        }
        _ => Err(Fault::new("no_method", method.to_owned())),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Lookup {
    session_path: String,
    cwd: String,
    stored: Option<Vec<Stored>>,
}

#[derive(Deserialize)]
struct Stored {
    path: String,
    id: String,
    cwd: String,
}

fn relocated_session(lookup: Lookup) -> Result<Value, Fault> {
    let path = Path::new(&lookup.session_path);
    let Some(stored) = lookup.stored else {
        return Ok(json!({"exists": path.try_exists().map_err(Fault::io)?}));
    };
    // A prior pass moved the file before the bot registry recorded its destination. Its basename
    // and stock id must identify one journal in the new cwd; never restart on an ambiguous match.
    let name = path.file_name().and_then(|n| n.to_str());
    let mut matches = stored.iter().filter(|info| {
        crate::agentctl::runtime::same_bot_cwd(&info.cwd, &lookup.cwd)
            && Path::new(&info.path).file_name() == path.file_name()
            && name.is_some_and(|name| name.ends_with(&format!("_{}.jsonl", info.id)))
    });
    match (matches.next(), matches.next()) {
        (Some(info), None) => {
            std::fs::metadata(&info.path).map_err(Fault::io)?;
            Ok(json!({"exists":false, "path":info.path}))
        }
        _ => Err(refused(format!(
            "Cannot locate the moved session {} in {}.",
            lookup.session_path, lookup.cwd
        ))),
    }
}

/// `{exists}` for a session still at its old path, else `{path}`: the one `stored` row an earlier pass moved it to.
pub async fn relocated(lookup: Value) -> Result<Value, Fault> {
    let lookup = serde_json::from_value(lookup).map_err(Fault::invalid_params)?;
    crate::server::on_pool(move || relocated_session(lookup), "Session lookup panicked").await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_and_recheck_use_the_first_local_view_in_the_folder() {
        let row = json!({"tabId":"chat","cwd":"/bots/work/../home","status":"ready"});
        let mut query = json!({"folder":"/bots/home", "rows":[
            {"tabId":"chat","cwd":"/bots/home","status":"running","device":"paired"},
            {"tabId":"other","cwd":"/bots/homework","status":"running"},
            row, {"tabId":"chat","cwd":"/bots/home","status":"running"}
        ]});
        assert_eq!(plan("release", query.clone()).unwrap(), json!(["chat"]));
        assert_eq!(plan("released", query.clone()).unwrap(), Value::Null);
        for (flag, value) in [
            ("facts", json!({"busy":true})),
            ("compacting", json!(true)),
            ("resuming", json!(true)),
            ("status", json!("starting")),
        ] {
            let mut busy = query.clone();
            busy["rows"][2][flag] = value;
            assert!(
                plan("release", busy)
                    .unwrap_err()
                    .message
                    .contains("still uses")
            );
        }
        query["rows"][2]["alive"] = json!(true);
        assert!(
            plan("released", query.clone())
                .unwrap_err()
                .message
                .contains("while it was being released")
        );
        query["rows"][2]["cwd"] = json!("/bots/home/child");
        assert!(
            plan("release", query)
                .unwrap_err()
                .message
                .contains("/child")
        );
    }

    #[test]
    fn movement_uses_checked_paths_in_order_and_restarts_only_exact_roots() {
        let mut query = json!({"folder":"/bot","sessions":["old","old"],"rows":[
            {"tabId":"new","cwd":"/bot","status":"ready","sessionPath":"after"},
            {"tabId":"draft","cwd":"/bot","status":"ready","backend":{"kind":"omp"}}
        ]});
        assert!(
            plan("relocate", query.clone())
                .unwrap_err()
                .message
                .contains("changed")
        );
        query["preflight"] = json!(true);
        assert_eq!(
            plan("relocate", query.clone()).unwrap(),
            json!({"sessions":["old","after"],"unwritten":["draft"]})
        );
        query["rows"]
            .as_array_mut()
            .unwrap()
            .push(json!({"tabId":"child","cwd":"/bot/sub","status":"asleep"}));
        assert!(
            plan("relocate", query.clone())
                .unwrap_err()
                .message
                .contains("cannot be relocated")
        );
        query["paths"] = json!({"after":"moved"});
        assert_eq!(
            plan("restart", query).unwrap(),
            json!([{"tabId":"new","sessionPath":"moved"},{"tabId":"draft"}])
        );
    }

    #[test]
    fn recovers_only_one_still_existing_moved_journal() {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("old");
        let to = root.path().join("new");
        std::fs::create_dir(&from).unwrap();
        std::fs::create_dir(&to).unwrap();
        let source = from.join("time_id.jsonl");
        let target = to.join("time_id.jsonl");
        let mut lookup = json!({"sessionPath":source,"cwd":to});
        let read =
            |lookup: &Value| relocated_session(serde_json::from_value(lookup.clone()).unwrap());
        assert_eq!(read(&lookup).unwrap(), json!({"exists":false}));
        std::fs::write(&source, "").unwrap();
        assert_eq!(read(&lookup).unwrap(), json!({"exists":true}));
        std::fs::rename(&source, &target).unwrap();
        let row = json!({"path":target,"cwd":to,"id":"id"});
        lookup["stored"] = json!([{"path":source,"cwd":from,"id":"id"},row]);
        assert_eq!(
            read(&lookup).unwrap(),
            json!({"exists":false,"path":target})
        );
        std::fs::remove_file(&target).unwrap();
        assert_eq!(read(&lookup).unwrap_err().code, "io");
        lookup["stored"] = json!([row, row]);
        assert!(read(&lookup).unwrap_err().message.contains("Cannot locate"));
    }
}
