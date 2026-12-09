//! What a host announces to its devices, checked by the link's client before main acts on it (was `RemoteDevices`'
//! event branches and `#readSummaries` in `src/main/remote/devices.ts`, with `ModelWaitCountsSchema`,
//! `VersionedSummariesSchema`, `SummaryDeltaSchema`, `AutopilotNoticeEvent`, `SharedBotsDeltaSchema` and
//! `ItemsV2Changed`): the sessions waiting on each of its providers (`host.modelWait.changed`), a change of its
//! sessions' links (`host.sessionLinks.changed`) and of its models.yml (`host.models.changed`), its sidebar projects
//! (`host.projects.changed`), the sessions it deleted (`host.sessionsDeleted`), an Autopilot run's notice
//! (`host.autopilotNotice`), a change of its bots on the version a legacy reader holds (`host.bots.changed`) and of its
//! item feed (`host.bots.itemsV2Changed`), and its sessions' summaries (`host.summaries`, read whole as
//! `sessions.summaries` as the link comes up and whenever a change was made on a version this computer does not hold).
//! Main hears each as `remote.client.notice {client, kind, data}`, a summary change only when it applies on the copy
//! main holds, which main builds with the one `applySummaryChange` (`src/shared/session-summary.ts`) the windows use.
//! The project list is passed on as sent: main checks it with the `SidebarProjectsStateSchema` its own reads of
//! `host.projects.command` share. The bots' version is the core's bots mirror's (`bots_share.rs`), not the link's.

use serde_json::{Map, Value, json};

/// The sessions waiting on each provider on the host changed (`MODEL_WAIT_EVENT`, app-protocol.ts): `{ counts }`.
pub const MODEL_WAIT_EVENT: &str = "host.modelWait.changed";
/// A session's links on the host changed (`SESSION_LINKS_EVENT`; no data).
pub const SESSION_LINKS_EVENT: &str = "host.sessionLinks.changed";
/// The host changed its own models.yml (`MODELS_CHANGED_EVENT`; no data).
pub const MODELS_CHANGED_EVENT: &str = "host.models.changed";
/// The host's session summaries changed (`SUMMARIES_EVENT`: a `SummaryDelta`); `sessions.summaries {}` answers the
/// whole set (`VersionedSummaries`).
pub const SUMMARIES_EVENT: &str = "host.summaries";
pub const SUMMARIES_METHOD: &str = "sessions.summaries";

/// The host's sidebar project list changed (`PROJECTS_EVENT`: a `SidebarProjectsState`, checked by main).
pub const PROJECTS_EVENT: &str = "host.projects.changed";
/// Sessions the host deleted (`SESSIONS_DELETED_EVENT`: `{ paths, backend? }`).
pub const SESSIONS_DELETED_EVENT: &str = "host.sessionsDeleted";
/// An Autopilot run of the host stopped, ended or released (`AUTOPILOT_NOTICE_EVENT`).
pub const AUTOPILOT_NOTICE_EVENT: &str = "host.autopilotNotice";
/// What a legacy reader lists of the host's bots changed (`BOTS_EVENT`: a `SharedBotsDelta`).
pub const BOTS_EVENT: &str = "host.bots.changed";
/// The host's item feed changed (`ITEMS_V2_CHANGED`: exactly `{ protocol: 2 }`).
pub const ITEMS_V2_CHANGED: &str = "host.bots.itemsV2Changed";

/// The host's plain notices, which the client takes off the link whether or not they read well.
pub const NOTICES: [&str; 8] = [
    MODEL_WAIT_EVENT,
    SESSION_LINKS_EVENT,
    MODELS_CHANGED_EVENT,
    PROJECTS_EVENT,
    SESSIONS_DELETED_EVENT,
    AUTOPILOT_NOTICE_EVENT,
    BOTS_EVENT,
    ITEMS_V2_CHANGED,
];

/// What main is told of one of the host's plain notices: `(kind, data)`. None: not one of them, or malformed, so main
/// hears nothing of it.
pub fn notice(event: &str, data: &Value) -> Option<(&'static str, Value)> {
    match event {
        MODEL_WAIT_EVENT => model_wait(data).map(|counts| ("modelWait", json!({"counts": counts}))),
        SESSION_LINKS_EVENT => Some(("sessionLinks", Value::Null)),
        MODELS_CHANGED_EVENT => Some(("models", Value::Null)),
        PROJECTS_EVENT => data.is_object().then(|| ("projects", data.clone())),
        SESSIONS_DELETED_EVENT => sessions_deleted(data).map(|data| ("sessionsDeleted", data)),
        AUTOPILOT_NOTICE_EVENT => autopilot(data).map(|data| ("autopilot", data)),
        BOTS_EVENT => bots_delta(data).then(|| ("bots", data.clone())),
        ITEMS_V2_CHANGED => items_changed(data).then_some(("itemsV2", Value::Null)),
        _ => None,
    }
}

/// `{ paths, backend? }` (`SessionsDeletedReply`): the paths that name a session; None when none does. `backend` as
/// sent, which main reads as a backend id (an unreadable one records the path's tombstone, as an older host's push).
fn sessions_deleted(data: &Value) -> Option<Value> {
    let paths: Vec<&Value> = data
        .get("paths")?
        .as_array()?
        .iter()
        .filter(|path| path.as_str().is_some_and(|path| !path.is_empty()))
        .collect();
    if paths.is_empty() {
        return None;
    }
    let mut told = json!({"paths": paths});
    if let Some(backend) = data.get("backend").filter(|backend| !backend.is_null()) {
        told["backend"] = backend.clone();
    }
    Some(told)
}

/// `{ kind, title, body, sessionPath? }` (`AutopilotNoticeEvent`), only those fields.
fn autopilot(data: &Value) -> Option<Value> {
    let kind = data.get("kind")?.as_str()?;
    if !matches!(kind, "completion" | "error") {
        return None;
    }
    let text = |key: &str, max: usize| {
        data.get(key)
            .and_then(Value::as_str)
            .filter(|text| units(text) <= max)
    };
    let mut told = json!({"kind": kind, "title": text("title", 200)?, "body": text("body", 2000)?});
    if data.get("sessionPath").is_some() {
        told["sessionPath"] = json!(text("sessionPath", 4096)?);
    }
    Some(told)
}

/// `{ base, version, set: { bots, items }, remove: { bots, items } }` (`SharedBotsDeltaSchema`): every row set has a
/// string id and every one removed is an id; other fields are kept as sent, and the core's mirror checks every row.
fn bots_delta(data: &Value) -> bool {
    let rows = |part: &str, check: &dyn Fn(&Value) -> bool| {
        data.get(part).is_some_and(|part| {
            ["bots", "items"].iter().all(|list| {
                part.get(list)
                    .and_then(Value::as_array)
                    .is_some_and(|rows| rows.iter().all(check))
            })
        })
    };
    data.is_object()
        && filled(data.get("base"), usize::MAX)
        && filled(data.get("version"), usize::MAX)
        && rows("set", &|row| {
            row.is_object() && row.get("id").is_some_and(Value::is_string)
        })
        && rows("remove", &Value::is_string)
}

/// Exactly `{ protocol: 2 }` (`ItemsV2Changed`).
fn items_changed(data: &Value) -> bool {
    data.as_object().is_some_and(|data| {
        data.len() == 1 && data.get("protocol").and_then(Value::as_f64) == Some(2.0)
    })
}

/// `{ counts: { [provider]: non-negative integer } }` (`ModelWaitCountsSchema`): the counts as sent.
fn model_wait(data: &Value) -> Option<Map<String, Value>> {
    let counts = data.get("counts")?.as_object()?;
    counts
        .values()
        .all(|count| count.as_f64().is_some_and(|n| n >= 0.0 && is_int(n)))
        .then(|| counts.clone())
}

/// The version of the host's summaries this computer holds, as the link's client keeps it; empty while it is down.
#[derive(Default, PartialEq, Debug)]
pub struct Summaries {
    version: Option<String>,
}

/// What a summary change from the host does to the copy held here.
#[derive(Debug, PartialEq)]
pub enum Change {
    /// Main applies it: the change as checked (a delta on the held version, or the whole set).
    Tell(Value),
    /// A delta on a version not held: this computer missed one, so it reads the whole set.
    ReadWhole,
    /// Malformed, or a whole set older than the one held.
    Nothing,
}

impl Summaries {
    /// A `host.summaries` push (`SummaryDeltaSchema`).
    pub fn delta(&mut self, data: &Value) -> Change {
        let Some(delta) = delta(data) else {
            return Change::Nothing;
        };
        if self.version.as_deref() != delta["base"].as_str() {
            return Change::ReadWhole;
        }
        self.version = delta["version"].as_str().map(str::to_owned);
        Change::Tell(delta)
    }

    /// A `sessions.summaries` answer (`VersionedSummariesSchema`): kept unless it is older than the set held (a read
    /// that crossed a newer push).
    pub fn whole(&mut self, data: &Value) -> Change {
        let Some(whole) = whole(data) else {
            return Change::Nothing;
        };
        let version = whole["version"].as_str().unwrap_or_default();
        if self
            .version
            .as_deref()
            .is_some_and(|held| older(version, held))
        {
            return Change::Nothing;
        }
        self.version = Some(version.to_owned());
        Change::Tell(whole)
    }
}

/// `olderSummaryVersion` (session-summary.ts): whether `a` comes before `b` of the same run (`epoch.n`).
fn older(a: &str, b: &str) -> bool {
    let (epoch_a, n_a) = split(a);
    let (epoch_b, n_b) = split(b);
    epoch_a == epoch_b && matches!((n_a, n_b), (Some(x), Some(y)) if x < y)
}

/// A version's epoch and number as `Number(...)` reads it (blank: 0; absent or not a number: none).
fn split(version: &str) -> (&str, Option<f64>) {
    let mut parts = version.split('.');
    let epoch = parts.next().unwrap_or_default();
    let n = parts.next().and_then(|n| {
        let n = n.trim();
        if n.is_empty() {
            Some(0.0)
        } else {
            n.parse().ok()
        }
    });
    (epoch, n)
}

/// `{ version, sessions }`, every session a summary; None otherwise.
fn whole(data: &Value) -> Option<Value> {
    let version = data.get("version")?.as_str()?;
    let sessions = summaries(data.get("sessions")?)?;
    Some(json!({"version": version, "sessions": sessions}))
}

/// `{ base, version, set, remove }`, every one set a summary and every one removed a path; None otherwise.
fn delta(data: &Value) -> Option<Value> {
    let base = data.get("base")?.as_str()?;
    let version = data.get("version")?.as_str()?;
    let set = summaries(data.get("set")?)?;
    let remove = data.get("remove")?.as_array()?;
    if !remove.iter().all(Value::is_string) {
        return None;
    }
    Some(json!({"base": base, "version": version, "set": set, "remove": remove}))
}

fn summaries(list: &Value) -> Option<&Vec<Value>> {
    let list = list.as_array()?;
    list.iter().all(is_summary).then_some(list)
}

/// One `SessionSummary` as it crosses the link (`SessionSummarySchema`; fields it does not name kept as sent).
fn is_summary(summary: &Value) -> bool {
    let Some(summary) = summary.as_object() else {
        return false;
    };
    let field = |key: &str| summary.get(key);
    let optional = |key: &str, check: &dyn Fn(&Value) -> bool| field(key).is_none_or(check);
    filled(field("sessionPath"), usize::MAX)
        && filled(field("tabId"), usize::MAX)
        && field("cwd").is_some_and(Value::is_string)
        && one_of(field("kind"), &["agent", "chat"])
        && one_of(
            field("status"),
            &[
                "asleep",
                "starting",
                "ready",
                "running",
                "exited",
                "error",
                "restarting",
                "waiting",
            ],
        )
        && optional("title", &Value::is_string)
        && optional("autoTitle", &Value::is_string)
        && optional("ask", &|ask| one_of(Some(ask), &["input", "approval"]))
        && optional("requests", &|requests| {
            requests
                .as_array()
                .is_some_and(|requests| requests.iter().all(is_request))
        })
        && field("agents")
            .and_then(Value::as_array)
            .is_some_and(|agents| agents.iter().all(is_agent))
}

fn is_request(request: &Value) -> bool {
    filled(request.get("id"), 512)
        && one_of(request.get("kind"), &["input", "approval"])
        && request
            .get("label")
            .and_then(Value::as_str)
            .is_some_and(|label| units(label) <= 240)
        && request
            .get("askedAt")
            .and_then(Value::as_f64)
            .is_some_and(|at| at >= 0.0 && is_int(at))
}

fn is_agent(agent: &Value) -> bool {
    filled(agent.get("id"), usize::MAX)
        && agent.get("index").is_some_and(Value::is_number)
        && agent.get("agent").is_some_and(Value::is_string)
        && agent.get("status").is_some_and(Value::is_string)
        && agent.get("startedAt").is_some_and(Value::is_number)
}

/// A string of 1 to `max` UTF-16 units, as zod's `min(1).max(max)` counts them.
fn filled(value: Option<&Value>, max: usize) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty() && units(text) <= max)
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

fn one_of(value: Option<&Value>, names: &[&str]) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|name| names.contains(&name))
}

/// A safe integer, as zod's `int()` takes one.
fn is_int(n: f64) -> bool {
    n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(path: &str) -> Value {
        json!({
            "sessionPath": path, "tabId": "t1", "cwd": "/w", "kind": "agent", "status": "running",
            "requests": [{"id": "r1", "kind": "input", "label": "Pick", "askedAt": 5}],
            "agents": [{"id": "a1", "index": 0, "agent": "task", "status": "running", "startedAt": 1.5, "kept": 1}],
            "extra": "kept",
        })
    }

    #[test]
    fn passes_on_a_hosts_plain_notices_and_drops_malformed_counts() {
        assert_eq!(
            notice(
                MODEL_WAIT_EVENT,
                &json!({"counts": {"anthropic": 2, "openai": 0}})
            ),
            Some((
                "modelWait",
                json!({"counts": {"anthropic": 2, "openai": 0}})
            ))
        );
        for counts in [
            json!({"anthropic": -1}),
            json!({"anthropic": 1.5}),
            json!({"anthropic": "2"}),
        ] {
            assert_eq!(notice(MODEL_WAIT_EVENT, &json!({"counts": counts})), None);
        }
        assert_eq!(notice(MODEL_WAIT_EVENT, &json!({})), None);
        assert_eq!(
            notice(SESSION_LINKS_EVENT, &json!({})),
            Some(("sessionLinks", Value::Null))
        );
        assert_eq!(
            notice(MODELS_CHANGED_EVENT, &Value::Null),
            Some(("models", Value::Null))
        );
        assert!(!NOTICES.contains(&"host.schedules.changed"));
    }

    #[test]
    fn checks_projects_deletes_autopilot_and_bots_notices() {
        let projects = json!({"projects": [], "removed": []});
        assert_eq!(
            notice(PROJECTS_EVENT, &projects),
            Some(("projects", projects))
        );
        assert_eq!(notice(PROJECTS_EVENT, &json!([])), None);

        assert_eq!(
            notice(
                SESSIONS_DELETED_EVENT,
                &json!({"paths": ["/s/a", "", 3], "backend": {"kind": "codex"}})
            ),
            Some((
                "sessionsDeleted",
                json!({"paths": ["/s/a"], "backend": {"kind": "codex"}})
            ))
        );
        assert_eq!(
            notice(SESSIONS_DELETED_EVENT, &json!({"paths": ["", 1]})),
            None
        );
        assert_eq!(
            notice(SESSIONS_DELETED_EVENT, &json!({"paths": "/s"})),
            None
        );

        let run = json!({"kind": "error", "title": "Paused", "body": "Gone.", "sessionPath": "/s/r", "x": 1});
        assert_eq!(
            notice(AUTOPILOT_NOTICE_EVENT, &run),
            Some((
                "autopilot",
                json!({"kind": "error", "title": "Paused", "body": "Gone.", "sessionPath": "/s/r"})
            ))
        );
        for bad in [
            json!({"kind": "error", "title": 42, "body": ""}),
            json!({"kind": "done", "title": "", "body": ""}),
            json!({"kind": "error", "title": "x".repeat(201), "body": ""}),
            json!({"kind": "error", "title": "", "body": "", "sessionPath": null}),
        ] {
            assert_eq!(notice(AUTOPILOT_NOTICE_EVENT, &bad), None, "{bad}");
        }

        let delta = json!({
            "base": "v1", "version": "v2", "legacyOnly": true,
            "set": {"bots": [{"id": "b", "name": "x"}], "items": []},
            "remove": {"bots": [], "items": ["i"]},
        });
        assert_eq!(notice(BOTS_EVENT, &delta), Some(("bots", delta.clone())));
        for (key, value) in [
            ("base", json!("")),
            ("set", json!({"bots": [{"id": 1}], "items": []})),
            ("remove", json!({"bots": [], "items": [2]})),
            ("remove", json!({"bots": []})),
        ] {
            let mut bad = delta.clone();
            bad[key] = value;
            assert_eq!(notice(BOTS_EVENT, &bad), None, "{bad}");
        }

        assert_eq!(
            notice(ITEMS_V2_CHANGED, &json!({"protocol": 2})),
            Some(("itemsV2", Value::Null))
        );
        for bad in [
            json!({"protocol": 1}),
            json!({"protocol": 2, "x": 1}),
            json!(null),
        ] {
            assert_eq!(notice(ITEMS_V2_CHANGED, &bad), None);
        }
    }

    #[test]
    fn tells_a_change_only_on_the_version_it_holds() {
        let mut held = Summaries::default();
        let push = |base: &str, version: &str| json!({"base": base, "version": version, "set": [summary("/a")], "remove": []});
        // Nothing held yet: a push is read whole.
        assert_eq!(held.delta(&push("e.1", "e.2")), Change::ReadWhole);
        let whole = json!({"version": "e.2", "sessions": [summary("/a")]});
        assert_eq!(held.whole(&whole), Change::Tell(whole.clone()));
        let Change::Tell(told) = held.delta(&push("e.2", "e.3")) else {
            panic!("applies on e.2")
        };
        assert_eq!(told["set"][0]["extra"], json!("kept"));
        // A push missed: the next is read whole, and a read that crossed a newer push changes nothing.
        assert_eq!(held.delta(&push("e.4", "e.5")), Change::ReadWhole);
        assert_eq!(
            held.whole(&json!({"version": "e.2", "sessions": []})),
            Change::Nothing
        );
        // Another run's set replaces this one's.
        assert!(matches!(
            held.whole(&json!({"version": "f.1", "sessions": []})),
            Change::Tell(_)
        ));
        assert!(matches!(
            held.delta(&json!({"base": "f.1", "version": "f.2", "set": [], "remove": ["/a"]})),
            Change::Tell(_)
        ));
    }

    #[test]
    fn drops_a_change_with_any_malformed_summary() {
        let mut held = Summaries::default();
        let mut bad = vec![];
        for (key, value) in [
            ("sessionPath", json!("")),
            ("kind", json!("shell")),
            ("status", json!("idle")),
            ("title", Value::Null),
            ("ask", json!("maybe")),
            ("agents", json!([{"id": "a1"}])),
            (
                "requests",
                json!([{"id": "r", "kind": "input", "label": "x".repeat(241), "askedAt": 1}]),
            ),
        ] {
            let mut one = summary("/a");
            one[key] = value;
            bad.push(one);
        }
        for one in bad {
            assert_eq!(
                held.whole(&json!({"version": "e.1", "sessions": [summary("/b"), one]})),
                Change::Nothing
            );
        }
        assert_eq!(
            held.whole(&json!({"version": 1, "sessions": []})),
            Change::Nothing
        );
        assert_eq!(
            held.delta(&json!({"base": "e.1", "version": "e.2", "set": [], "remove": [1]})),
            Change::Nothing
        );
        assert_eq!(held.version, None);
    }

    #[test]
    fn compares_versions_of_one_run_only() {
        assert!(older("e.2", "e.10"));
        assert!(!older("e.10", "e.2"));
        assert!(!older("e.1", "f.2"));
        assert!(!older("e", "e.2"));
        assert!(older("e.", "e.1"));
    }
}
