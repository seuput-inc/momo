//! The host side of a bot folder move. Sleep and restart act on main's live sidecars in the same
//! tick as the pool read. The synchronous hub supplies their targets; filesystem recovery runs on
//! the blocking pool and only asks for the stored session list when the old file is missing.

use std::collections::{HashMap, HashSet};
use std::path::Path;

pub use super::runtime::bot_cleanup::plan as cleanup;
use crate::hub::{Kind, Outcome, params};
use crate::server::{Fault, Registry, Reply};
use serde::Deserialize;
use serde_json::{Value, json};

pub const KIND: Kind = Kind {
    name: "agentHost",
    open: |_, _, _| Ok(()),
    call: |_, method, raw| {
        Outcome::Now(match method {
            "cleanup" => cleanup(raw),
            _ => params(raw).and_then(|query| tabs(method, query)),
        })
    },
    close: |_| {},
};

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
    backend: Option<Value>,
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

/// The lexical components compared by Node's path.relative on this host. Windows compares without
/// case, and neither platform resolves symlink aliases when deciding which working directories match.
fn folder_key(path: &str) -> String {
    let resolved = super::service::host::node_resolve(if path.is_empty() { "." } else { path });
    if cfg!(windows) {
        resolved.to_lowercase()
    } else {
        resolved
    }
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
                if !exact || tab.backend.as_ref().is_some_and(|b| b["kind"] != "omp") {
                    return Err(refused("A chat in this folder cannot be relocated."));
                }
                match &tab.session_path {
                    Some(path) => {
                        if unique.insert(path) {
                            changed |= !path.is_empty();
                            sessions.push(path);
                        }
                        if path.is_empty() {
                            unwritten.push(&tab.tab_id);
                        }
                    }
                    None => unwritten.push(&tab.tab_id),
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
        info.cwd == lookup.cwd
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

pub(super) fn register(registry: &mut Registry) {
    momo_base::handle!(
        registry,
        "agentControl.relocatedSession",
        |call| async move {
            let input = call.params()?;
            let found =
                crate::server::on_pool(move || relocated_session(input), "Session lookup panicked")
                    .await??;
            Reply::json(&found)
        }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(method: &str, query: Value) -> Result<Value, Fault> {
        tabs(method, serde_json::from_value(query).unwrap())
    }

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
