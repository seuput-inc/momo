//! A live ownership snapshot arrives on each change to this profile's tag registry.
//! Never read tag ownership from a page or infer it from the on-disk record
//! (which deliberately includes sessions waiting to return after a restart).
//! Recheck the live owners after sampling and drop the snapshot on disconnect.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use momo_services::logs::runtime;
use serde::Deserialize;
use serde_json::{Value, json};

use super::super::accounting::{self, SessionFootprintsReport, SessionMeta};
use super::super::{EndParams, Pinned, SESSION_TAG_ENV, STOCK_WORKER_ARG, end, leftovers};
use crate::relock::Relock;
use crate::server::{Events, Fault, Registry, Scope};

struct Snapshot {
    owner: Events,
    profile: PathBuf,
    facts: Arc<Value>,
}

static OWNERS: Mutex<Option<Snapshot>> = Mutex::new(None);

pub(super) fn register(registry: &mut Registry) {
    // Process in read order, including the initial publication on a new connection.
    registry.add_push("procs.owners", |call| {
        publish(
            call.events,
            serde_json::from_str(call.params.get()).unwrap_or_default(),
        );
    });
}

pub(super) fn publish(owner: Events, facts: Value) {
    *OWNERS.relock() = facts["profile"]
        .as_str()
        .map(PathBuf::from)
        .map(|profile| Snapshot {
            owner,
            profile,
            facts: Arc::new(facts),
        });
}

pub(super) fn snapshot(profile: Option<&Path>) -> Result<Arc<Value>, Fault> {
    OWNERS
        .relock()
        .as_ref()
        .filter(|s| profile.is_none_or(|p| s.profile == p) && s.owner.same_output(&s.owner))
        .map(|s| s.facts.clone())
        .ok_or_else(|| {
            Fault::new(
                "resources_unavailable",
                "No live process owners for this profile",
            )
        })
}

#[derive(Deserialize)]
struct Live {
    #[serde(flatten)]
    session: SessionMeta,
    device: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Ledger {
    sessions: Vec<Live>,
    owned: Vec<String>,
    pub(super) log_context: Option<runtime::Context>,
}

pub(super) fn read(profile: Option<&Path>) -> Result<Ledger, Fault> {
    Ledger::deserialize(snapshot(profile)?.as_ref()).map_err(Fault::invalid_params)
}

impl Ledger {
    pub(super) fn owners(&self, selected: Option<&str>) -> Result<leftovers::Owners, Fault> {
        if let Some(tag) = selected
            && !self.owned.iter().any(|t| t == tag)
        {
            return Err(Fault::new(
                "unknown_session",
                "This computer does not own that session",
            ));
        }
        let live = self
            .sessions
            .iter()
            .map(|s| s.session.tag.clone())
            .collect();
        let omp_pid = self
            .sessions
            .iter()
            .find(|s| Some(s.session.tag.as_str()) == selected)
            .and_then(|s| s.session.omp_pid);
        Ok(leftovers::Owners {
            live,
            owned: self.owned.clone(),
            omp_pid,
        })
    }

    fn stop_request(&self, target: Stop) -> Option<EndParams> {
        let owner = self
            .sessions
            .iter()
            .find(|s| s.session.omp_pid == Some(target.omp_pid))?;
        if target.pid == target.omp_pid || !self.owned.contains(&owner.session.tag) {
            return None;
        }
        Some(EndParams {
            env: SESSION_TAG_ENV.into(),
            tags: vec![owner.session.tag.clone()],
            keep_arg: Some(STOCK_WORKER_ARG.into()),
            only: Some(vec![Pinned {
                pid: target.pid,
                started_ms: target.started_ms,
            }]),
            grace_ms: leftovers::GRACE_MS,
            timeout_ms: leftovers::TIMEOUT_MS,
        })
    }

    fn rows(&self, report: SessionFootprintsReport) -> Value {
        let live: HashMap<_, _> = self.sessions.iter().map(|s| (&s.session.tag, s)).collect();
        Value::Array(report.sessions.into_iter().filter_map(|sample| {
            let owner = live.get(&sample.tag)?;
            let mut processes = Vec::with_capacity(sample.top_processes.len());
            for process in sample.top_processes {
                let mut row = json!({
                    "pid": process.pid, "name": process.name,
                    "bytes": process.bytes, "omp": process.omp,
                });
                if let Some(started) = process.started_ms {
                    row["startedMs"] = json!(started);
                }
                processes.push(row);
            }
            let mut row = json!({"cwd":owner.session.cwd, "bytes":sample.total_bytes, "processes": processes});
            if let Some(pid) = owner.session.omp_pid {
                row["ompPid"] = json!(pid);
            }
            if let Some(path) = &owner.session.session_path {
                row["sessionPath"] = json!(path);
            }
            if let Some(device) = &owner.device {
                row["device"] = json!(device);
            }
            Some(row)
        }).collect())
    }
}

pub(super) async fn session_rows(profile: Option<&Path>) -> Result<Value, Fault> {
    let sessions: Vec<_> = read(profile)?
        .sessions
        .into_iter()
        .map(|s| s.session)
        .collect();
    if sessions.is_empty() {
        return Ok(json!([]));
    }
    let scope = Scope::detached();
    let report = tokio::time::timeout(
        Duration::from_secs(10),
        accounting::board(sessions, scope.clone()),
    )
    .await;
    match report {
        Ok(Ok(report)) => Ok(read(profile)?.rows(report)),
        _ => {
            scope.cancel();
            Ok(Value::Null)
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Stop {
    pub(super) omp_pid: u32,
    pub(super) pid: u32,
    started_ms: u64,
}

pub(super) async fn stop(profile: Option<&Path>, target: Stop) -> bool {
    let pid = target.pid;
    let Some(request) = read(profile)
        .ok()
        .and_then(|ledger| ledger.stop_request(target))
    else {
        return false;
    };
    let scope = Scope::detached();
    match tokio::time::timeout(
        Duration::from_millis(request.timeout_ms + 5_000),
        end(request, scope.clone()),
    )
    .await
    {
        Ok(Ok(report)) => report.ended.iter().any(|ended| ended.pid == pid),
        _ => {
            scope.cancel();
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::Row;

    #[tokio::test]
    async fn ownership_follows_the_live_publisher_and_its_profile() {
        let _guard = crate::TEST_LOCK.lock().await;
        let (events, keep, _frames) = Events::capture();
        let here = Some(Path::new("/here"));
        publish(
            events.clone(),
            json!({"profile":"/here","sessions":[{"tag":"a","ompPid":9}],"owned":["a"]}),
        );
        assert!(read(Some(Path::new("/elsewhere"))).is_err());
        assert_eq!(
            read(here).unwrap().owners(Some("a")).unwrap().omp_pid,
            Some(9)
        );
        publish(events, json!({"profile":"/here","sessions":[],"owned":[]}));
        assert!(read(here).unwrap().owners(Some("a")).is_err());
        drop(keep);
        assert!(read(here).is_err());
    }

    fn ledger() -> Ledger {
        serde_json::from_value(json!({
            "sessions": [
                {"tag": "big", "cwd": "/work/big", "sessionPath": "/s/big.jsonl", "ompPid": 100, "device":"host"},
                {"tag": "small", "cwd": "/work/small", "ompPid": 200}
            ],
            "owned": ["big", "small", "closed"]
        })).unwrap()
    }

    #[test]
    fn groups_live_sessions_largest_first_keeps_omp_first_and_omits_unrelated_processes() {
        let mut ledger = ledger();
        let rows: Vec<Row> = serde_json::from_value(json!([
            {"pid": 100, "ppid": 1, "bytes": 300, "name": "bun", "tag": "big"},
            {"pid": 101, "ppid": 100, "bytes": 900, "name": "next-server", "tag": "big", "startedMs": 5},
            {"pid": 200, "ppid": 1, "bytes": 250, "name": "bun", "tag": "small"},
            {"pid": 300, "ppid": 1, "bytes": 9000, "name": "elsewhere"}
        ])).unwrap();
        let sessions: Vec<_> = ledger.sessions.iter().map(|s| s.session.clone()).collect();
        let report = accounting::aggregate(
            &rows,
            &[None; 4],
            &sessions,
            1,
            Some(STOCK_WORKER_ARG),
            false,
            false,
            None,
            32,
            1000,
        );
        let expected = json!([
            {"ompPid":100, "cwd":"/work/big", "sessionPath":"/s/big.jsonl", "device":"host", "bytes":1200,
             "processes":[{"pid":100,"name":"bun","bytes":300,"omp":true},
                          {"pid":101,"name":"next-server","bytes":900,"startedMs":5,"omp":false}]},
            {"ompPid":200, "cwd":"/work/small", "bytes":250, "processes":[{"pid":200,"name":"bun","bytes":250,"omp":true}]}
        ]);
        assert_eq!(ledger.rows(report.clone()), expected);
        // The sample raced the small session's close.
        ledger.sessions.pop();
        assert_eq!(ledger.rows(report), json!([expected[0]]));
    }

    #[test]
    fn refuses_a_foreign_tag_and_an_omp_and_pins_the_live_sessions_child_by_start() {
        let ledger = ledger();
        assert!(ledger.owners(Some("other-profile")).is_err());
        assert_eq!(ledger.owners(Some("big")).unwrap().omp_pid, Some(100));
        assert_eq!(ledger.owners(Some("closed")).unwrap().omp_pid, None);
        let owners = ledger.owners(None).unwrap();
        assert_eq!(owners.live, ["big", "small"]);
        assert_eq!(owners.owned, ["big", "small", "closed"]);
        let target = |omp_pid, pid| Stop {
            omp_pid,
            pid,
            started_ms: 5,
        };
        assert!(ledger.stop_request(target(100, 100)).is_none());
        assert!(ledger.stop_request(target(999, 101)).is_none());
        let request = ledger.stop_request(target(100, 101)).unwrap();
        assert_eq!(request.tags, ["big"]);
        assert_eq!(request.keep_arg.as_deref(), Some(STOCK_WORKER_ARG));
        let only = request.only.unwrap();
        assert_eq!(only.len(), 1);
        assert_eq!((only[0].pid, only[0].started_ms), (101, 5));
    }
}
