//! Tests of the service skeleton: the pure functions replayed against tables captured from the TypeScript
//! (`captured.json`: `service.ts`, `branches.ts`, `shared/agent-control.ts`, `shared/schedules.ts` and `fill-text.ts` run
//! over the inputs of `service.test.ts` and edge cases: emoji at cut points, every white space, every shape), the
//! snapshot lookups, the waiters over pushed snapshots and the call pipeline against a fake main.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};

use super::fail::Fail;
use super::host::{Caps, HostState, fill_text};
use super::js::one_line;
use super::text::*;
use super::tuning::Tuning;
use super::types::*;
use super::wrap::*;
use super::{AgentControl, Files, JournalFile};
use crate::agentctl::journal::system_clock;
use crate::git::branches::{bound_diff, merge_problem};
use crate::ports::Port;

// ---- captured tables ------------------------------------------------------------------------------------------------

struct Case {
    args: Vec<Value>,
    out: Result<Value, String>,
}

fn cases(name: &str) -> Vec<Case> {
    let table: Value =
        serde_json::from_str(include_str!("captured.json")).expect("captured.json is JSON");
    table[name]
        .as_array()
        .unwrap_or_else(|| panic!("no captured table {name}"))
        .iter()
        .map(|case| Case {
            args: case["in"].as_array().cloned().unwrap_or_default(),
            out: match case.get("throws") {
                Some(message) => Err(message.as_str().unwrap_or("").to_owned()),
                None => Ok(case["out"].clone()),
            },
        })
        .collect()
}

/// Numbers compare as numbers: `1700000000000` and `1700000000000.0` are the same one.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| same(a, b)))
        }
        _ => a == b,
    }
}

/// Replays `name`: `f` maps one case's arguments to its result.
fn replay(name: &str, f: impl Fn(&[Value]) -> Result<Value, String>) {
    for (index, case) in cases(name).into_iter().enumerate() {
        let got = f(&case.args);
        let ok = match (&got, &case.out) {
            (Ok(got), Ok(want)) => same(got, want),
            (Err(got), Err(want)) => got == want,
            _ => false,
        };
        assert!(
            ok,
            "{name} case {index}: in {:?}\n got  {got:?}\n want {:?}",
            case.args, case.out
        );
    }
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn opt(value: &Value) -> Option<&str> {
    value.as_str()
}

fn n(value: &Value) -> usize {
    value.as_u64().unwrap_or(0) as usize
}

fn text(value: String) -> Result<Value, String> {
    Ok(Value::String(value))
}

fn tab(value: &Value) -> ControlTab {
    let mut fields = value.as_object().cloned().unwrap_or_default();
    fields.entry("tabId").or_insert(json!("x"));
    fields.entry("status").or_insert(json!("ready"));
    serde_json::from_value(Value::Object(fields)).expect("a tab")
}

fn row(value: &Value) -> StoredSession {
    let mut fields = value.as_object().cloned().unwrap_or_default();
    fields.entry("id").or_insert(json!("id"));
    fields.entry("path").or_insert(json!("/p"));
    serde_json::from_value(Value::Object(fields)).expect("a stored session")
}

fn from<T: serde::de::DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone()).unwrap_or_else(|error| panic!("{error}: {value}"))
}

fn messages(value: &Value) -> Vec<AgentMessage> {
    from(value)
}

fn json_or_null<T: serde::Serialize>(value: Option<T>) -> Result<Value, String> {
    Ok(value.map_or(Value::Null, |value| {
        serde_json::to_value(value).expect("serializes")
    }))
}

#[test]
fn strings_cut_where_javascript_cut_them() {
    replay("oneLine", |a| text(one_line(s(&a[0]), n(&a[1]))));
    replay("head", |a| text(super::js::head(s(&a[0]), n(&a[1]))));
    replay("cut", |a| text(super::js::cut(s(&a[0]), n(&a[1]))));
    replay("outputTail", |a| text(output_tail(s(&a[0]))));
    replay("elapsedText", |a| {
        text(elapsed_text(a[0].as_f64().unwrap_or(0.0)))
    });
}

#[test]
fn ids_names_and_paths() {
    replay("savedIdOfPath", |a| {
        json_or_null(saved_id_of_path(opt(&a[0])))
    });
    replay("unquoted", |a| text(unquoted(s(&a[0]))));
    replay("folderKey", |a| text(folder_key(s(&a[0]))));
    replay("label", |a| text(label(&tab(&a[0]))));
    replay("named", |a| text(named(&tab(&a[0]))));
    replay("idsOf", |a| Ok(json!(ids_of(&tab(&a[0])))));
    replay("byCaller", |a| text(by_caller(&tab(&a[0]))));
    replay("cleanupCaller", |a| text(cleanup_caller(&tab(&a[0]))));
    replay("waits", |a| Ok(json!(waits(&tab(&a[0])))));
    replay("storedTitle", |a| text(stored_title(&row(&a[0]))));
    replay("openInText", |a| text(open_in_text(s(&a[0]), opt(&a[1]))));
    replay("openElsewhereText", |a| {
        text(open_elsewhere_text(&row(&a[0]), opt(&a[1])))
    });
    replay("unreachedText", |a| {
        text(unreached_text(&from::<Vec<String>>(&a[0])))
    });
    replay("pickOption", |a| {
        pick_option(&from::<Vec<String>>(&a[0]), s(&a[1]))
            .map(Value::String)
            .map_err(|error| error.message())
    });
}

fn flags(value: &Value) -> StopFlags {
    StopFlags {
        close: value["close"].as_bool().unwrap_or(false),
        delete: value["delete"].as_bool().unwrap_or(false),
    }
}

#[test]
fn cleanups_and_refusals() {
    replay("cleanupOf", |a| {
        Ok(cleanup_of(&tab(&a[0]), &tab(&a[1]), flags(&a[2]), 1_700_000_000_000.0).to_json())
    });
    replay("inUseRefusal", |a| {
        text(in_use_refusal(&tab(&a[0]), flags(&a[1])))
    });
    // Retain the captured diagnostics and truncation. The old launcher's name and
    // the empty diagnostic have been replaced by session-level instructions.
    for case in cases("startFailure") {
        let old = case.out.unwrap();
        let expected = old
            .as_str()
            .unwrap()
            .replace(
                "The session could not start: its omp process exited",
                "The session ended before it was ready",
            )
            .replace(
                "The session could not start: its omp failed to start",
                "The session could not start",
            )
            .replace(
                ", and it gave no reason.",
                ". Open the conversation on its computer to check its status.",
            );
        assert_eq!(start_failure(&tab(&case.args[0])), expected);
    }
    replay("hookFailure", |a| text(hook_failure(&from(&a[0]))));
    replay("unanswered", |a| {
        let error = match &a[0] {
            Value::Object(fields) => Fail::Other {
                message: String::new(),
                code: fields
                    .get("code")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            },
            Value::String(message) => Fail::other(message.clone()),
            _ => Fail::other(""),
        };
        Ok(json!(error.unanswered()))
    });
    replay("unansweredText", |a| {
        Ok(json!(Fail::other(s(&a[0])).unanswered()))
    });
    replay("withDispatch", |a| {
        text(with_dispatch(s(&a[0]), opt(&a[1]), opt(&a[2])))
    });
}

#[test]
fn wrapped_messages_and_titles() {
    replay("wrapAgentMessage", |a| {
        text(wrap_agent_message(
            s(&a[0]),
            s(&a[1]),
            a.get(2).and_then(opt),
        ))
    });
    replay("parseAgentMessage", |a| {
        Ok(
            parse_agent_message(s(&a[0])).map_or(Value::Null, |wrapped| {
                let mut fields = Map::new();
                fields.insert("from".into(), json!(wrapped.from));
                if let Some(session) = wrapped.session {
                    fields.insert("session".into(), json!(session));
                }
                fields.insert("body".into(), json!(wrapped.body));
                Value::Object(fields)
            }),
        )
    });
    replay("agentTaskTitle", |a| {
        json_or_null(agent_task_title(s(&a[0])))
    });
    replay("dispatchMark", |a| text(dispatch_mark(s(&a[0]))));
    replay("requestMark", |a| text(request_mark(s(&a[0]))));
}

#[test]
fn host_route_in_a_transcript_is_descriptive_and_answer_followups_are_not_bot_sends() {
    let mut chat = tab(&json!({ "tabId": "a", "status": "ready", "sessionPath": "/s/t_s1.jsonl" }));
    chat.host_bot_call = Some(HostBotCall::Message("bot&17".into()));
    let message = chat.wrap_message("Title: Work", "Ada", Some("d3"));
    let user = from(&json!({ "role": "user", "content": message }));
    assert_eq!(
        render_message(&user).as_deref(),
        Some(
            "[user, host-routed bot message (Ada, saved id s1, bot id bot&17, dispatch d3)] Title: Work"
        )
    );
    assert_eq!(agent_task_title(&message).as_deref(), Some("Work"));

    chat.host_bot_call = Some(HostBotCall::Answer("bot&17".into()));
    let followup = chat.wrap_message(&message, "Ada", Some("d4"));
    let parsed = parse_agent_message(&followup).unwrap();
    assert_eq!(parsed.route, None);
    assert!(!parsed.body.contains("<momo-agent-message"));
}

#[test]
fn schedules() {
    replay("describeFrequency", |a| {
        text(describe_frequency(&from(&a[0])))
    });
    replay("scheduleState", |a| text(schedule_state(&from(&a[0]))));
    replay("webhookLine", |a| text(webhook_line(&from(&a[0]))));
    replay("scheduleRunsText", |a| {
        text(schedule_runs_text(
            &from(&a[0]),
            &from::<Vec<ScheduleRun>>(&a[1]),
        ))
    });
}

#[test]
fn transcripts() {
    replay("renderMessage", |a| {
        json_or_null(render_message(&from(&a[0])))
    });
    replay("contentText", |a| {
        let content: Option<Content> = if a[0].is_null() {
            None
        } else {
            Some(from(&a[0]))
        };
        text(content_text(content.as_ref()))
    });
    replay("renderPage", |a| {
        text(render_page(
            s(&a[0]),
            s(&a[1]),
            &messages(&a[2]),
            n(&a[3]),
            opt(&a[4]),
            a.get(5).and_then(opt),
        ))
    });
    replay("staleCursorNote", |a| text(stale_cursor_note(opt(&a[0]))));
    replay("transcriptPage", |a| {
        // The TypeScript answers the payload itself; what matters is which payloads are pages.
        Ok(match transcript_page(&a[0]) {
            Some(_) => a[0].clone(),
            None => Value::Null,
        })
    });
    replay("currentStep", |a| {
        json_or_null(current_step(&messages(&a[0])))
    });
    replay("checksRun", |a| Ok(json!(checks_run(&messages(&a[0])))));
    replay("isDoneReport", |a| {
        Ok(json!(is_done_report(s(&a[0]), &a[1])))
    });
    replay("transcriptEnding", |a| {
        let ending = transcript_ending(&messages(&a[0]));
        Ok(json!({
            "last": ending.last,
            "stopReason": ending.stop_reason,
            "reportedDone": ending.reported_done,
            "personPrompted": ending.person_prompted,
        }))
        .map(|mut value| {
            if ending.stop_reason.is_none() {
                value
                    .as_object_mut()
                    .map(|fields| fields.remove("stopReason"));
            }
            value
        })
    });
    replay("journalMarks", |a| {
        let marks = journal_marks(&messages(&a[0]));
        let mut requests: Vec<String> = marks.requests.into_iter().collect();
        requests.sort();
        Ok(json!({ "dispatch": marks.dispatch, "requests": requests }))
    });
}

#[test]
fn checks_come_from_commands_not_their_lookup_arguments() {
    for command in [
        "cat src/App.test.tsx",
        "cd app && /bin/cat *.test.tsx | head -n 10",
        "rg -n 'cargo test|bun run check' scripts/",
        "rg --files tests | grep -E 'build|lint'",
        "git diff -- src/App.test.tsx",
        "echo 'npm test && cargo clippy'",
        "sed -n '1,80p' tests/check.rs",
    ] {
        assert!(!is_check_command(command), "{command}");
    }
    for command in [
        "cat package.json && bun run check",
        "cd app && CI=true bunx vitest run App.test.tsx | tail -n 5",
        "rg build .; cargo +stable clippy --all-targets",
        "momo check -- cargo test -p momo-agentctl",
        "git diff --check",
        "python3 -m pytest tests",
    ] {
        assert!(is_check_command(command), "{command}");
    }
}

#[test]
fn command_done_report_needs_a_successful_dispatch_to_the_opener() {
    let call = json!({"role":"assistant","content":[{
        "type":"toolCall","id":"sh","name":"bash","arguments":{"command":"echo momo_report --kind done"}
    }]});
    let report = json!({"tool":"momo_report","mode":"execute","exitCode":0,"args":{"kind":"done"}});
    let result = |dispatch: Value, shell_failed: bool| {
        json!({
            "role":"toolResult","toolCallId":"sh","toolName":"bash","isError":shell_failed,
            "content":"momo_report --kind done", "details":{"toolCommands":[dispatch]}
        })
    };
    let done = |page: Value| transcript_ending(&messages(&page)).reported_done;
    let success = result(report.clone(), true);
    let prompt = json!({"role":"user","content":"new job"});
    assert!(done(json!([call, success])));
    assert!(!done(json!([success])));
    assert!(!done(json!([call, prompt, success])));
    assert!(!done(json!([call, success, prompt])));
    for (key, invalid) in [
        ("tool", json!("other")),
        ("exitCode", json!(1)),
        ("mode", json!("help")),
        ("args", json!({"kind":"done","to":"peer"})),
        ("args", json!({"kind":"progress"})),
    ] {
        let mut dispatch = report.clone();
        dispatch[key] = invalid;
        assert!(!done(json!([call, result(dispatch, false)])));
    }
    assert!(!done(json!([call, result(Value::Null, false)])));
}

#[test]
fn cards_verdicts_and_branches() {
    replay("askTitle", |a| text(ask_title(&from(&a[0]))));
    replay("cardText", |a| text(card_text(&from(&a[0]))));
    replay("predictionLine", |a| {
        text(prediction_line(&from(&a[0]), opt(&a[1])))
    });
    replay("judgeLabel", |a| {
        let reply: Option<JudgeReply> = if a[0].is_null() {
            None
        } else {
            Some(from(&a[0]))
        };
        text(judge_label(reply.as_ref()))
    });
    replay("parseVerdict", |a| json_or_null(parse_verdict(s(&a[0]))));
    replay("mergeProblem", |a| {
        json_or_null(merge_problem(&from(&a[0]), &from(&a[1])))
    });
    replay("boundDiff", |a| {
        let (text, omitted) = bound_diff(s(&a[0]), n(&a[1]));
        Ok(json!([text, omitted]))
    });
}

#[test]
fn calls_that_change_something_are_recorded() {
    replay("mutates", |a| {
        let tool = Tool::from_name(s(&a[0])).expect("a tool");
        Ok(json!(mutates(tool, &a[1])))
    });
    replay("callIntent", |a| {
        let tool = Tool::from_name(s(&a[0])).expect("a tool");
        Ok(
            call_intent(tool, &a[1], &tab(&a[2])).map_or(Value::Null, |intent| {
                let mut fields = Map::new();
                if let Some(open) = intent.open {
                    fields.insert("open".into(), json!(open));
                }
                if let Some(schedule) = intent.schedule {
                    let mut inner = Map::new();
                    inner.insert("name".into(), json!(schedule.name));
                    if let Some(device) = schedule.device {
                        inner.insert("device".into(), json!(device));
                    }
                    fields.insert("schedule".into(), Value::Object(inner));
                }
                Value::Object(fields)
            }),
        )
    });
}

#[test]
fn host_texts_fill_as_the_typescript_fills_them() {
    replay("fillText", |a| {
        let params: HashMap<String, String> = a[1]
            .as_object()
            .map(|fields| {
                fields
                    .iter()
                    .map(|(key, value)| (key.clone(), s(value).to_owned()))
                    .collect()
            })
            .unwrap_or_default();
        text(fill_text(s(&a[0]), &params))
    });
}

// ---- the snapshot ----------------------------------------------------------------------------------------------------

fn tab_json(id: &str, window: &str) -> (Value, (String, Value)) {
    let mut tab = json!({ "tabId": id, "title": id, "cwd": "/w", "status": "ready", "busy": false, "asks": [], "hidden": false });
    if id == "a" {
        tab["sessionPath"] = json!("/s/x_1.jsonl");
    }
    (tab, (id.to_owned(), json!(window)))
}

fn state_json(tabs: &[(&str, &str)]) -> Value {
    let (list, windows): (Vec<Value>, Vec<(String, Value)>) =
        tabs.iter().map(|(id, window)| tab_json(id, window)).unzip();
    json!({
        "enabled": true,
        "tabs": list,
        "windowOf": windows.into_iter().collect::<Map<String, Value>>(),
        "outsideCallers": { "outside:cli#1": { "tabId": "outside:cli#1", "title": "cli", "cwd": "/", "status": "ready", "busy": false, "asks": [], "hidden": false } },
        "outsideWindow": "w2",
        "parents": { "b": { "callerTabId": "a" } },
        "summaries": { "": [{ "sessionPath": "/s/x_1.jsonl", "tabId": "a", "status": "running", "agents": [{ "status": "running" }, { "status": "done" }] }, { "sessionPath": "tab:b", "tabId": "b", "status": "ready" }],
                       "dev1": [{ "sessionPath": "/s/y_2.jsonl", "status": "ready" }] },
        "deleted": { "byPath": [{ "path": super::host::node_resolve("/s/z_3.jsonl"), "at": 5.0 }, { "path": "/s/z_3.jsonl", "device": "dev1", "at": 6.0 }], "byId": { "z3": 7.0 } },
        "scheduleDevices": ["", "dev1"],
        "texts": { "stopTitle": "Stop {count} session{plural}?" },
    })
}

#[test]
fn every_synchronous_read_is_a_lookup_in_one_snapshot() {
    let state: HostState =
        serde_json::from_value(state_json(&[("a", "w1"), ("b", "w2"), ("c", "w1")])).unwrap();
    // The caller's window first, then the rest, each in the pool's order; `here` says which is which.
    let tabs = state.tabs("b").unwrap();
    assert_eq!(
        tabs.iter()
            .map(|t| (t.tab_id.as_str(), t.here))
            .collect::<Vec<_>>(),
        [("b", true), ("a", false), ("c", false)]
    );
    let tabs = state.tabs("a").unwrap();
    assert_eq!(
        tabs.iter()
            .map(|t| (t.tab_id.as_str(), t.here))
            .collect::<Vec<_>>(),
        [("a", true), ("c", true), ("b", false)]
    );
    // A caller that is no tab is gone; a process outside Momo acts through its window.
    assert!(state.tabs("nope").is_none());
    let outside = state.tabs("outside:cli#1").unwrap();
    assert_eq!(
        outside
            .iter()
            .map(|t| (t.tab_id.as_str(), t.here))
            .collect::<Vec<_>>(),
        [("b", true), ("a", false), ("c", false)]
    );
    assert_eq!(state.outside_caller("outside:cli#1").unwrap().title, "cli");
    assert_eq!(state.parent_of("b"), Some("a"));
    assert_eq!(state.parent_of("a"), None);
    // `summaryOf`: the tab's session file, else `tab:<id>`, on the computer that runs it.
    let a = &tabs[0];
    assert_eq!(running_agent_count(state.summary_of(a)), 1);
    assert!(state.summary_of(&state.tabs("b").unwrap()[0]).is_some());
    assert_eq!(state.summaries(Some("dev1")).len(), 1);
    assert_eq!(state.deleted_at_path("/s/z_3.jsonl", None), Some(5.0));
    assert_eq!(
        state.deleted_at_path("/s/z_3.jsonl", Some("dev1")),
        Some(6.0)
    );
    assert_eq!(state.deleted_at_id("z3"), Some(7.0));
    assert!(
        state.has_schedules(None)
            && state.has_schedules(Some("dev1"))
            && !state.has_schedules(Some("dev2"))
    );
    assert_eq!(
        state.text("stopTitle", &[("count", "2")]),
        "Stop 2 sessions?"
    );
    assert_eq!(
        state.text("stopTitle", &[("count", "1")]),
        "Stop 1 session?"
    );
    // No window for an outside caller: the call is refused.
    let mut none = state.clone();
    none.outside_window = None;
    assert!(none.tabs("outside:cli#1").is_none());
}

type MainPort = (
    Arc<Port<HostState>>,
    tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
);

pub(super) fn port_for(state: Value) -> MainPort {
    // All test connections share the port registry. Keep these IDs above the fixed IDs
    // used by other modules, including tests that deliberately reopen the same port.
    static NEXT_PORT: AtomicU64 = AtomicU64::new(1 << 32);
    let id = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
    port_with_id(id, state, 1 << 20)
}

pub(super) fn port_with_id(id: u64, state: Value, capacity: usize) -> MainPort {
    let (writer, reader) = tokio::io::duplex(capacity);
    let (tx, _task) = crate::wire::spawn_writer(writer);
    let events = crate::server::test_events(&tx);
    // The writer holds the sender weakly through `Events`: keep it for the test's life.
    std::mem::forget(tx);
    let port =
        Port::<HostState>::open(&events, id, serde_json::from_value(state).unwrap()).unwrap();
    (port, BufReader::new(reader).lines())
}

#[tokio::test]
async fn independent_main_connections_can_hold_the_same_host_state_at_once() {
    let state = state_json(&[("a", "w1")]);
    let (one, _first) = port_for(state.clone());
    let (two, _second) = port_for(state);
    assert_ne!(one.id(), two.id());
    one.close();
    assert!(!two.is_closed());
    two.close();
}

#[tokio::test]
async fn desktop_reads_the_live_profile_and_its_schedules_without_a_port() {
    let profile = tempfile::tempdir().unwrap();
    let prefs = profile.path().join("prefs.json");
    let (port, _lines) = port_for(json!({ "prefsFile": prefs }));
    port.close(); // Any unexpected ask fails immediately.
    let host = super::host::Host::new(
        port,
        Caps {
            services: super::host::Services::Desktop,
            ..Caps::default()
        },
    );
    assert_eq!(host.app_get_pref("autoTitle").await.unwrap(), None);
    crate::prefs::set(prefs.to_str().unwrap(), "autoTitle", json!(false)).unwrap();
    assert_eq!(
        host.app_get_pref("autoTitle").await.unwrap(),
        Some(json!(false))
    );

    let service =
        crate::schedules::open_for_test(&profile.path().join("schedules.json"), &json!({}));
    let draft = serde_json::from_value(json!({
        "name": "Read build results", "prompt": "Read the results", "cwd": profile.path(),
        "frequency": { "kind": "interval", "minutes": 15 }
    }))
    .unwrap();
    let made = host.schedules_create(None, &draft).await.unwrap();
    assert_eq!(made.state.schedules[0].id, made.id);
    let remove = json!({ "action": "delete", "id": made.id });
    let peer_failure = host
        .schedules_command(Some("not-paired"), &remove)
        .await
        .unwrap_err();
    assert!(peer_failure.has_code("remote_unknown_device"));
    let deleted = host.schedules_command(None, &remove).await.unwrap();
    assert!(deleted.schedules.is_empty());
    crate::schedules::close_for_test(&service);
}

#[tokio::test]
async fn a_waiter_sees_a_state_that_held_between_two_pushes() {
    let (port, _lines) = port_for(state_json(&[("a", "w1")]));
    let host = super::host::Host::new(port.clone(), Caps::default());
    let waiter = {
        let host = host.clone();
        tokio::spawn(async move {
            host.wait_for(Some(5_000), |state| {
                state
                    .tabs("a")
                    .filter(|tabs| tabs.len() == 2)
                    .map(|_| "seen")
            })
            .await
        })
    };
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    // The transient state (two tabs) is pushed and replaced at once: only the second is `state()` when the waiter runs.
    crate::ports::apply_state(
        &port,
        1,
        &state_json(&[("a", "w1"), ("b", "w1")]).to_string(),
    )
    .unwrap();
    crate::ports::apply_state(&port, 2, &state_json(&[("a", "w1")]).to_string()).unwrap();
    assert_eq!(port.state().tabs.len(), 1);
    assert_eq!(waiter.await.unwrap(), Some("seen"));
    port.close();
}

#[tokio::test(start_paused = true)]
async fn a_wait_that_finds_nothing_ends_with_a_fresh_read() {
    let (port, mut lines) = port_for(state_json(&[("a", "w1")]));
    let host = super::host::Host::new(port.clone(), Caps::default());
    let waiting = tokio::spawn({
        let host = host.clone();
        async move {
            host.wait_for(Some(100), |state| {
                state.tabs("a").filter(|tabs| tabs.len() == 3).map(|_| ())
            })
            .await
        }
    });
    // After its time passed it asks main for the state (`fresh`), as the TypeScript read after its timer.
    let line = lines.next_line().await.unwrap().unwrap();
    let event: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(event["data"]["method"], "state");
    crate::ports::apply_answer(&port, event["data"]["ask"].as_u64().unwrap(), Ok("null"));
    assert_eq!(waiting.await.unwrap(), None);
    port.close();
}

// ---- the pipeline against a fake main ------------------------------------------------------------------------------------

pub(super) type Asked = Arc<Mutex<Vec<(String, Value)>>>;

pub(super) fn asked_with(asked: &Asked, method: &str) -> Vec<Value> {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == method)
        .map(|(_, args)| args.clone())
        .collect()
}

/// Records asks and tells in order and answers each ask with `reply(method, args)`.
pub(super) fn play_main(
    port: Arc<Port<HostState>>,
    lines: tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
) -> Asked {
    play_main_of(port, lines, reply, |_, _| None)
}

/// An answer that comes from elsewhere.
pub(super) type Away = std::pin::Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;

/// `play_main` where what `away` takes is answered when it is: main goes on meanwhile, as a real one does while
/// another computer works.
pub(super) fn play_main_of(
    port: Arc<Port<HostState>>,
    lines: tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
    away: impl Fn(&str, &Value) -> Option<Away> + Send + 'static,
) -> Asked {
    serve_main((port, lines), Box::new(reply), Box::new(away))
}

// Keep Tokio's task and its event loop shared across the hundreds of different test closures.
type Handler<T> = Box<dyn Fn(&str, &Value) -> T + Send>;

fn serve_main(
    (port, mut lines): MainPort,
    reply: Handler<Result<Value, String>>,
    away: Handler<Option<Away>>,
) -> Asked {
    fn answer(port: &Port<HostState>, ask: u64, said: &Result<Value, String>) {
        match said {
            Ok(value) => crate::ports::apply_answer(port, ask, Ok(&value.to_string())),
            Err(message) => crate::ports::apply_answer(port, ask, Err((message, None))),
        }
    }
    let asked: Asked = Arc::default();
    let record = asked.clone();
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            let event: Value = serde_json::from_str(&line).unwrap();
            let data = &event["data"];
            let (method, args) = (s(&data["method"]).to_owned(), data["args"].clone());
            record.lock().unwrap().push((method.clone(), args.clone()));
            let Some(ask) = data["ask"].as_u64() else {
                continue;
            };
            if let Some(later) = away(&method, &args) {
                let port = port.clone();
                tokio::spawn(async move { answer(&port, ask, &later.await) });
                continue;
            }
            answer(&port, ask, &reply(&method, &args));
        }
    });
    asked
}

fn plain_main(method: &str, args: &Value) -> Result<Value, String> {
    match method {
        "args.parse" => Ok(json!({ "ok": true, "args": args["args"] })),
        "stored" => Ok(json!([])),
        other => Err(format!("fake main has no {other}")),
    }
}

pub(super) fn session_tab(id: &str, path: &str) -> Value {
    json!({ "tabId": id, "title": id, "cwd": "/w", "status": "ready", "busy": false, "asks": [], "hidden": false, "sessionPath": path })
}

pub(super) fn message_tab(id: &str) -> Value {
    session_tab(id, &format!("/s/{id}_1.jsonl"))
}

pub(super) fn message_state(tabs: Vec<Value>) -> Value {
    state_with_parent(tabs, "b", "a")
}

pub(super) fn state_with_parent(tabs: Vec<Value>, child: &str, parent: &str) -> Value {
    let windows: Map<String, Value> = tabs
        .iter()
        .map(|tab| (tab["tabId"].as_str().unwrap().to_owned(), json!("w")))
        .collect();
    json!({
        "enabled": true,
        "approveEnabled": true,
        "tabs": tabs,
        "windowOf": windows,
        "parents": { (child): { "callerTabId": parent } },
    })
}

pub(super) fn rig_with_port(
    (port, lines): MainPort,
    caps: Caps,
    files: &Files,
    tuning: Tuning,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Asked) {
    let asked = play_main(port.clone(), lines, reply);
    let control = AgentControl::new(port, caps, files, tuning, system_clock()).unwrap();
    (control, asked)
}

fn rig(
    state: Value,
    files: Files,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Asked) {
    rig_with_port(
        port_for(state),
        Caps::default(),
        &files,
        Tuning::default(),
        reply,
    )
}

fn state_with(tabs: Vec<Value>, windows: &[(&str, &str)]) -> Value {
    json!({
        "enabled": true,
        "tabs": tabs,
        "windowOf": windows.iter().map(|(id, w)| ((*id).to_owned(), json!(w))).collect::<Map<String, Value>>(),
    })
}

#[tokio::test]
async fn a_call_is_refused_while_the_tools_are_off_or_the_tab_is_gone() {
    let mut off = state_with(vec![session_tab("a", "/s/x_1.jsonl")], &[("a", "w")]);
    off["enabled"] = json!(false);
    let (control, asked) = rig(off, Files::default(), plain_main);
    let outcome = control.run("a", "momo_sessions", json!({}), None).await;
    assert_eq!(
        outcome.text,
        "Momo control tools are turned off (Settings › Tools & extensions). Ask the user to turn them on."
    );
    assert!(outcome.is_error && asked.lock().unwrap().is_empty());
    control.host.port().close();
    let (control, _) = rig(state_with(vec![], &[]), Files::default(), plain_main);
    assert_eq!(
        control
            .run("a", "momo_sessions", json!({}), None)
            .await
            .text,
        "This session's tab is gone."
    );
    let unknown = control.run("a", "nope", json!({}), None).await;
    assert!(unknown.is_error);
    control.host.port().close();
}

#[tokio::test]
async fn an_invalid_call_is_answered_with_main_s_validation_and_a_valid_one_runs_its_family_body() {
    let state = state_with(vec![session_tab("a", "/s/x_1.jsonl")], &[("a", "w")]);
    let (control, _) = rig(state, Files::default(), |method, args| match method {
        "args.parse" if args["tool"] == "momo_session_stop" => {
            Ok(json!({ "ok": false, "error": "session: Required" }))
        }
        other => plain_main(other, args),
    });
    let bad = control.run("a", "momo_session_stop", json!({}), None).await;
    assert_eq!(
        bad.text,
        "Invalid arguments for momo_session_stop: session: Required"
    );
    let listing = control.run("a", "momo_sessions", json!({}), None).await;
    assert!(
        listing.text.starts_with("1 session in this window:\n- a "),
        "{}",
        listing.text
    );
    control.host.port().close();
}

#[tokio::test]
async fn schedule_action_checks_refuse_before_any_host_effect() {
    let state = state_with(vec![session_tab("a", "/s/x_1.jsonl")], &[("a", "w")]);
    let (control, asked) = rig(state, Files::default(), plain_main);
    for (args, reason) in [
        (
            json!({"action":"list","prompt":"p","in_minutes":2}),
            "list takes only id (and device)",
        ),
        (
            json!({"action":"update","days":[2],"every_minutes":1,"in_minutes":2}),
            "days goes with daily_at; update needs id; update takes at most one of every_minutes, daily_at, cron, at, in_minutes or on",
        ),
        (json!({"action":"cancel"}), "cancel needs id"),
    ] {
        let outcome = control.run("a", "momo_schedule", args, None).await;
        assert!(outcome.is_error);
        assert_eq!(
            outcome.text,
            format!("Invalid arguments for momo_schedule: {reason}")
        );
    }
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .all(|(method, _)| method == "args.parse")
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_call_that_changes_something_runs_once_under_its_id() {
    let state = state_with(vec![session_tab("a", "/s/x_1.jsonl")], &[("a", "w")]);
    let files = Files {
        calls: Some(JournalFile { file: None }),
        ..Files::default()
    };
    let (control, asked) = rig(state, files, plain_main);
    let call = || {
        Some(super::CallId {
            id: "call-1".into(),
            resent: false,
            local_session: None,
        })
    };
    let first = control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": "ghost" }),
            call(),
        )
        .await;
    assert!(
        first.is_error && first.text.starts_with("No session \"ghost\""),
        "{}",
        first.text
    );
    let again = control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": "ghost" }),
            call(),
        )
        .await;
    assert_eq!(again, first);
    let parses = asked_with(&asked, "args.parse").len();
    assert_eq!(
        parses, 1,
        "the repeat is answered from the journal and runs nothing"
    );
    // A call without an id is not recorded and runs each time.
    control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": "ghost" }),
            None,
        )
        .await;
    let parses = asked_with(&asked, "args.parse").len();
    assert_eq!(parses, 2);
    control.host.port().close();
}

#[tokio::test]
async fn a_resent_call_with_no_record_is_reconciled_never_run() {
    let state = state_with(vec![session_tab("a", "/s/x_1.jsonl")], &[("a", "w")]);
    let files = Files {
        calls: Some(JournalFile { file: None }),
        ..Files::default()
    };
    let (control, asked) = rig(state, files, plain_main);
    let call = Some(super::CallId {
        id: "call-9".into(),
        resent: true,
        local_session: None,
    });
    let outcome = control
        .run(
            "a",
            "momo_session_open",
            json!({ "message": "Title: Work\nbody" }),
            call,
        )
        .await;
    assert!(outcome.is_error);
    assert!(outcome.text.starts_with("This momo_session_open call was started before Momo restarted, and its outcome is unknown"), "{}", outcome.text);
    assert!(outcome.text.contains("Check momo_sessions {\"mine\":true}"));
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .all(|(method, _)| method != "args.parse" && method != "spawn")
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_name_finds_a_session_every_way_the_tools_read_one() {
    let mut a = session_tab("tab-aaaa", "/s/2026_sid-aaaa.jsonl");
    a["formerIds"] = json!(["old-tab"]);
    a["title"] = json!("Fix the Parser");
    let mut b = session_tab("tab-bbbb", "/s/2026_sid-bbbb.jsonl");
    b["title"] = json!("Fix the Printer");
    let mut c = session_tab("caller", "/s/2026_sid-cccc.jsonl");
    c["title"] = json!("Boss");
    let mut hidden = session_tab("tab-hid", "/s/2026_sid-hhhh.jsonl");
    hidden["title"] = json!("Secret plan");
    hidden["hidden"] = json!(true);
    let mut state = state_with(
        vec![a, b, c, hidden],
        &[
            ("tab-aaaa", "w"),
            ("tab-bbbb", "w"),
            ("caller", "w"),
            ("tab-hid", "w"),
        ],
    );
    state["closedChildren"] = json!([{ "path": "/s/2026_gone-1.jsonl", "openedBySession": "/s/2026_sid-cccc.jsonl", "title": "Old child", "cwd": "/w", "tabIds": ["tab-closed"], "closedAt": 5.0 }]);
    state["deleted"] = json!({ "byId": { "dead-id": 9.0 } });
    let (control, _) = rig(state, Files::default(), plain_main);
    let tabs = control.host.state().tabs("caller").unwrap();
    let id = |name: &'static str| {
        let control = control.clone();
        let tabs = tabs.clone();
        async move {
            match control.find(&tabs, name, None).await {
                Ok(found) => match found.target {
                    Some(Target::Tab(tab)) => format!("tab {}", tab.tab_id),
                    Some(Target::Stored(row)) => format!("stored {}", row.path),
                    None => found.gone.map_or("none".to_owned(), |fate| {
                        format!("gone {}", fate.session.ids.join(","))
                    }),
                },
                Err(error) => format!("error {}", error.message()),
            }
        }
    };
    assert_eq!(id("tab-aaaa").await, "tab tab-aaaa");
    assert_eq!(id("old-tab").await, "tab tab-aaaa");
    assert_eq!(id("sid-bbbb").await, "tab tab-bbbb");
    assert_eq!(id("tab-bb").await, "tab tab-bbbb");
    assert_eq!(id("\"sid-aaaa\"").await, "tab tab-aaaa");
    assert_eq!(id("fix the parser").await, "tab tab-aaaa");
    assert_eq!(id("fix the pa").await, "tab tab-aaaa");
    assert!(id("fix the").await.starts_with("error \"fix the\" matches several sessions: tab-aaaa \"Fix the Parser\" (saved id sid-aaaa); tab-bbbb"));
    assert!(
        id("tab-")
            .await
            .starts_with("error \"tab-\" matches several sessions")
    );
    // A hidden session's title is private: no match by title, but its ids still name it.
    assert_eq!(id("secret plan").await, "none");
    assert_eq!(id("tab-hid").await, "tab tab-hid");
    // The id of a tab that closed names the saved session it held; a tombstoned saved id names a deleted session.
    assert_eq!(id("tab-closed").await, "stored /s/2026_gone-1.jsonl");
    assert_eq!(id("dead-id").await, "gone dead-id");
    assert_eq!(id("nothing-like-it").await, "none");
    control.host.port().close();
}

#[tokio::test]
async fn a_closed_tab_s_id_keeps_naming_its_session_and_a_delete_says_so() {
    let state = state_with(
        vec![session_tab("caller", "/s/2026_sid-cccc.jsonl")],
        &[("caller", "w")],
    );
    let (control, _) = rig(state, Files::default(), plain_main);
    control.released(
        "tab-gone",
        Some(&ReleasedSession {
            path: "/s/2026_sid-gone.jsonl".into(),
            device: None,
            title: "Done work".into(),
            cwd: "/w".into(),
            former_ids: vec!["older".into()],
            hidden: false,
            opened_by_session: None,
            opened_by_device: None,
            tell_opener: false,
            close_opener: None,
        }),
    );
    let tabs = control.host.state().tabs("caller").unwrap();
    let found = control.find(&tabs, "older", None).await.unwrap();
    assert!(
        matches!(found.target, Some(Target::Stored(row)) if row.path == "/s/2026_sid-gone.jsonl" && row.title == "Done work")
    );
    let caller = tabs[0].clone();
    // A tombstone turns the closed session into a deleted one.
    let mut deleted = state_with(
        vec![session_tab("caller", "/s/2026_sid-cccc.jsonl")],
        &[("caller", "w")],
    );
    deleted["deleted"] = json!({ "byPath": [{ "path": super::host::node_resolve("/s/2026_sid-gone.jsonl"), "at": 1_700_000_000_000.0 }] });
    crate::ports::apply_state(control.host.port(), 5, &deleted.to_string()).unwrap();
    let error = control
        .resolve_any(&tabs, "tab-gone", &caller, "read", None)
        .await
        .unwrap_err();
    assert!(error.message().starts_with("Session \"tab-gone\" (\"Done work\") was deleted on 2023-11-14 22:13 UTC by someone in Momo"), "{}", error.message());
    assert!(error.is_tool());
    control.host.port().close();
}

/// A read under way is never let go of (the next ask would read the file beside it), and one that fails takes only
/// itself along, not the read that took its place.
#[tokio::test]
async fn closed_turns_keep_the_reads_under_way_and_a_failed_one_removes_only_itself() {
    let (control, _) = rig(state_with(vec![], &[]), Files::default(), plain_main);
    let done = || Ok(json!({ "files": [] }));
    let failed = || Err(Fail::other("offline"));
    let mut mem = control.mem();
    let (slow, first) = mem.closed_turn("slow");
    assert!(first);
    for at in 0..super::CLOSED_TURNS_KEPT * 3 {
        let place = format!("closed-{at}");
        let (turn, _) = mem.closed_turn(&place);
        turn.settle(done());
        mem.closed_turn_read(&place, &turn, false);
    }
    assert_eq!(mem.closed_turns.values().count(), super::CLOSED_TURNS_KEPT);
    let (joined, first) = mem.closed_turn("slow");
    assert!(joined.same(&slow) && !first);

    // Many at once: all stay until they settle, and then only the newest do.
    let many: Vec<_> = (0..super::CLOSED_TURNS_KEPT * 2)
        .map(|at| {
            let place = format!("many-{at}");
            let turn = mem.closed_turn(&place).0;
            (place, turn)
        })
        .collect();
    assert_eq!(mem.closed_turns.values().count(), many.len() + 1);
    slow.settle(done());
    mem.closed_turn_read("slow", &slow, false);
    for (place, turn) in &many {
        turn.settle(done());
        mem.closed_turn_read(place, turn, false);
    }
    assert_eq!(mem.closed_turns.values().count(), super::CLOSED_TURNS_KEPT);

    let (old, _) = mem.closed_turn("again");
    mem.closed_turns.delete("again");
    let (new, first) = mem.closed_turn("again");
    assert!(first && !new.same(&old));
    old.settle(failed());
    mem.closed_turn_read("again", &old, true);
    assert!(mem.closed_turn("again").0.same(&new));
    new.settle(failed());
    mem.closed_turn_read("again", &new, true);
    assert!(mem.closed_turns.get("again").is_none());

    // A reader that went away is no answer: the next ask reads again.
    let (left, _) = mem.closed_turn("left");
    drop(left.guard());
    assert!(mem.closed_turn("left").1);
    drop(mem);
    control.host.port().close();
}

/// What the service remembers of a tab ends with it, however many come and go.
#[tokio::test]
async fn a_thousand_closed_sessions_leave_nothing_or_a_bounded_rest_behind() {
    let state = state_with(
        vec![session_tab("caller", "/s/2026_sid-cccc.jsonl")],
        &[("caller", "w")],
    );
    let (control, _) = rig(state, Files::default(), plain_main);
    let opener = control.host.state().tabs[0].clone();
    for at in 0..1200 {
        let id = format!("tab-{at}");
        {
            let mut mem = control.mem();
            mem.bot_unsupported.insert(id.clone());
            mem.memory_runs.insert(id.clone(), Some(at));
            mem.collected.insert(id.clone());
        }
        let mut closed = opener.clone();
        closed.tab_id.clone_from(&id);
        closed.session_path = Some(format!("/s/{at}.jsonl"));
        control.remember_closed(&closed, Some(&opener), "agent");
        control.released(&id, None);
    }
    {
        let mem = control.mem();
        assert!(mem.bot_unsupported.is_empty());
        assert!(mem.memory_runs.is_empty());
        assert!(mem.collected.is_empty());
        assert_eq!(
            mem.closed_openers.values().count(),
            super::CLOSED_OPENERS_KEPT
        );
        let opened = |at: u64| {
            let key = crate::agentctl::journal::send_outbox::receiver_key(
                &format!("/s/{at}.jsonl"),
                None,
            );
            mem.closed_openers.get(&key).cloned()
        };
        assert_eq!((opened(0), opened(1199)), (None, Some("caller".into())));
    }
    control.host.port().close();
}

#[tokio::test]
async fn a_device_is_found_by_id_name_or_a_unique_part_and_waited_for_while_it_connects() {
    let mut state = state_with(vec![], &[]);
    state["devices"] = json!([{ "id": "d1", "name": "Mac mini", "state": "connecting" }, { "id": "d2", "name": "Macbook", "state": "online" }]);
    let (control, _) = rig(state.clone(), Files { ..Files::default() }, plain_main);
    assert!(control.device("local").unwrap().is_none());
    assert_eq!(control.device("d2").unwrap().unwrap().name, "Macbook");
    assert_eq!(control.device("MAC MINI").unwrap().unwrap().id, "d1");
    assert_eq!(control.device("mini").unwrap().unwrap().id, "d1");
    assert_eq!(
        control.device("mac").unwrap_err().message(),
        "No paired device \"mac\". Paired: Mac mini (d1), Macbook (d2); \"local\" is this computer."
    );
    let connecting = control.device("d1").unwrap().unwrap();
    let waiting = tokio::spawn({
        let control = control.clone();
        async move { control.reach(connecting).await.map(|device| device.state) }
    });
    tokio::task::yield_now().await;
    state["devices"][0]["state"] = json!("online");
    crate::ports::apply_state(control.host.port(), 3, &state.to_string()).unwrap();
    assert_eq!(waiting.await.unwrap().unwrap(), DeviceState::Online);
    // One that stays away fails after the wait, naming what to do.
    let short = Tuning {
        link_wait_ms: 40,
        link_poll_ms: 10,
        ..Tuning::default()
    };
    let (impatient, _asked) = rig_with_port(
        port_for(state_json(&[])),
        Caps::default(),
        &Files::default(),
        short,
        plain_main,
    );
    let away = ControlDevice {
        id: "d9".into(),
        name: "Laptop".into(),
        state: DeviceState::Offline,
    };
    let error = impatient.reach(away).await.unwrap_err();
    assert!(
        error.message().starts_with("Laptop is no longer paired")
            || error
                .message()
                .starts_with("Laptop is offline (waited 0.04 s for its link)"),
        "{}",
        error.message()
    );
    control.host.port().close();
    impatient.host.port().close();
}

#[tokio::test]
async fn a2ui_native_and_stock_save_the_same_image_for_the_session_that_owns_the_call() {
    use std::fs;
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let png = momo_base::fs::picture::pixel_png();
    fs::write(work.path().join("shot.png"), &png).unwrap();
    let session = "/s/chat-image.jsonl";
    let mut tab = session_tab("image", session);
    tab["laneTab"] = json!("image-lane");
    tab["cwd"] = json!(work.path());
    let (control, _) = rig(
        state_with(vec![tab], &[("image", "window")]),
        Files {
            bots: Some(profile.path().join("bots.json")),
            ..Default::default()
        },
        |method, args| {
            if method == "command" && args["command"]["type"] == "get_messages" {
                return Ok(json!({"success":true, "data":{"messages":[]}}));
            }
            plain_main(method, args)
        },
    );
    let args = json!({"messages":[{"version":"1.0","createSurface":{
        "surfaceId":"report","components":[{"id":"root","component":"Image","url":"shot.png"}]
    }}]});
    let result = control.run("image", "momo_ui", args.clone(), None).await;
    assert!(!result.is_error, "{}", result.text);
    let digest = momo_base::sha256_hex(&png);
    let reference = format!("momo-image:{digest}");
    let port = control.host.port().id();
    control
        .gui_tools
        .set(vec![super::a2ui::a2ui_tool_schema()])
        .unwrap();
    super::test_register(port, control.clone());
    let stock =
        super::a2ui::bridge_images("image-lane", Some(session), args["messages"].clone()).await;
    let stale =
        super::a2ui::bridge_images("image-lane", Some("/s/other"), args["messages"].clone()).await;
    super::test_unregister(port);
    control.host.port().close();
    assert!(stale.is_err());
    let stock = stock.unwrap();
    assert_eq!(stock["/0/createSurface/components/0/url"], reference);
    work.close().unwrap();
    let store = profile
        .path()
        .join(momo_base::fs::workspace::IMAGE_SNAPSHOTS);
    assert_eq!(fs::read_dir(&store).unwrap().count(), 1);
    assert_eq!(fs::read(store.join(digest)).unwrap(), png);
    for mut outcome in [
        json!({"content":[{"type":"text","text":result.text}]}),
        json!({"details":{"shown":["report"],"imageSnapshots":stock}}),
    ] {
        outcome["role"] = json!("toolResult");
        outcome["toolCallId"] = json!("id");
        let assistant = json!({"role":"assistant","content":[{"type":"toolCall","id":"id","name":"momo_ui","arguments":args}]});
        let calls = super::a2ui::prior_calls_from_messages(&[assistant, outcome], None);
        let replay = calls[0].messages.as_ref().unwrap();
        assert_eq!(
            replay[0]["createSurface"]["components"][0]["url"],
            reference
        );
    }
}

#[tokio::test]
async fn momo_ui_validates_enforces_policies_and_completes_display_and_interactive_flows() {
    let display = json!({
        "messages": [{
            "version": "1.0",
            "createSurface": {
                "surfaceId": "status_1",
                "components": [
                    { "id": "root", "component": "Card", "child": "body" },
                    { "id": "body", "component": "Text", "text": "Build green" }
                ]
            }
        }]
    });
    let interactive = json!({
        "messages": [{
            "version": "1.0",
            "createSurface": {
                "surfaceId": "confirm_1",
                "sendDataModel": true,
                "components": [
                    { "id": "root", "component": "Column", "children": ["ok"] },
                    {
                        "id": "ok",
                        "component": "Button",
                        "variant": "primary",
                        "child": "lbl",
                        "action": { "event": { "name": "approve", "context": { "ok": true } } }
                    },
                    { "id": "lbl", "component": "Text", "text": "Approve" }
                ]
            }
        }]
    });

    let mut main_tab = session_tab("main-tab", "/s/main.jsonl");
    main_tab["backend"] = json!({ "kind": "provider_cli", "provider": "claude_code" });
    let mut worker_tab = session_tab("worker-tab", "/s/worker.jsonl");
    worker_tab["openedBySession"] = json!("/s/main.jsonl");
    let headless_tab = session_tab("headless-tab", "/s/headless.jsonl");

    let state = state_with(
        vec![main_tab, worker_tab, headless_tab],
        &[("main-tab", "win-1"), ("worker-tab", "win-1")],
    );

    let (control, _asked) = rig(state, Files::default(), |method, args| {
        if method == "command" {
            let cmd_type = args["command"]["type"].as_str().unwrap_or("");
            if cmd_type == "get_messages" {
                return Ok(
                    json!({ "type": "response", "success": true, "data": { "messages": [] } }),
                );
            }
            if cmd_type == "agent_control_a2ui_form" {
                let answer = json!({
                    "name": "approve",
                    "surfaceId": "confirm_1",
                    "sourceComponentId": "ok",
                    "context": { "ok": true }
                })
                .to_string();
                return Ok(json!({
                    "type": "response",
                    "success": true,
                    "data": { "data": { "a2ui_answer": answer } }
                }));
            }
        }
        plain_main(method, args)
    });

    // Both names reach the same dispatcher and the same validation and worker checks.
    for name in ["momo_ui", "momo_a2ui"] {
        let out = control.run("main-tab", name, display.clone(), None).await;
        assert!(!out.is_error, "{}", out.text);
        assert!(
            out.text.contains("Shown to the person: status_1"),
            "{}",
            out.text
        );
        let worker = control.run("worker-tab", name, display.clone(), None).await;
        assert!(worker.is_error);
        assert!(
            worker.text.contains("Worker sessions cannot call momo_ui"),
            "{}",
            worker.text
        );
        assert!(!worker.text.to_ascii_lowercase().contains("a2ui"));
    }

    // Invalid payload (Image.url binding) is rejected with Not shown:
    let bad = json!({
        "messages": [{
            "version": "1.0",
            "createSurface": {
                "surfaceId": "bad_1",
                "components": [{ "id": "root", "component": "Image", "url": { "@path": "/leak" } }]
            }
        }]
    });
    let err = control.run("main-tab", "momo_a2ui", bad, None).await;
    assert!(err.is_error);
    assert!(err.text.starts_with("Not shown:"), "{}", err.text);
    assert!(err.text.contains("call momo_ui again"));
    assert!(!err.text.to_ascii_lowercase().contains("a2ui"));

    // Interactive succeeds and returns formatted action JSON from form channel
    let ans = control
        .run("main-tab", "momo_ui", interactive.clone(), None)
        .await;
    assert!(!ans.is_error, "{}", ans.text);
    assert!(ans.text.contains(r#"action "approve""#), "{}", ans.text);
    assert!(
        ans.text.contains(r#""surfaceId":"confirm_1""#),
        "{}",
        ans.text
    );

    // Interactive on headless tab (no window_of) is refused without hanging
    let headless = control
        .run("headless-tab", "momo_ui", interactive.clone(), None)
        .await;
    assert!(headless.is_error);
    assert!(
        headless.text.contains("no Momo window"),
        "{}",
        headless.text
    );

    control.host.port().close();
}

/// #391 (P0-4): `momo_ui` is the chat's own UI, not a control action: it rides with the GUI tools, offered and run
/// on every backend with the control tools' switch off, while the control tools stay refused.
#[tokio::test]
async fn momo_ui_is_offered_and_runs_with_the_control_tools_off() {
    let schema = |name: &str| crate::agent::ToolSchema {
        name: name.to_owned(),
        description: name.to_owned(),
        input_schema: json!({ "type": "object" }),
    };
    let (host, gui) = super::split_host_tools(
        vec![
            schema("momo_sessions"),
            schema("momo_a2ui"),
            super::a2ui::a2ui_tool_schema(),
        ],
        vec![
            schema("gui_visualize"),
            schema("momo_a2ui"),
            schema("momo_ui"),
        ],
    );
    assert_eq!(
        host.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
        ["momo_sessions"]
    );
    assert_eq!(
        gui.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
        ["gui_visualize", "momo_ui"]
    );

    let mut main_tab = session_tab("main-tab", "/s/main.jsonl");
    main_tab["backend"] = json!({ "kind": "provider_cli", "provider": "antigravity" });
    let mut off = state_with(vec![main_tab], &[("main-tab", "win-1")]);
    off["enabled"] = json!(false);
    let (control, asked) = rig(off, Files::default(), |method, args| {
        if method == "command" && args["command"]["type"] == "agent_control_a2ui_call" {
            return Ok(
                json!({ "type": "response", "success": args["command"]["messages"][0]["createSurface"]["surfaceId"] == "off_1" }),
            );
        }
        if method == "command" && args["command"]["type"] == "get_messages" {
            return Ok(json!({ "type": "response", "success": true, "data": { "messages": [] } }));
        }
        if method == "state" {
            return Ok(Value::Null);
        }
        plain_main(method, args)
    });
    let _ = control.gui_tools.set(gui);
    let display = json!({
        "messages": [{
            "version": "1.0",
            "createSurface": {
                "surfaceId": "off_1",
                "components": [{ "id": "root", "component": "Text", "text": "Hi" }]
            }
        }]
    });
    for name in ["momo_ui", "momo_a2ui"] {
        let shown = control
            .gui_tool_call("main-tab", "/s/main.jsonl", name, display.clone(), None)
            .await;
        assert!(!shown.is_error, "{}", shown.text);
        assert!(shown.text.contains("off_1"), "{}", shown.text);
        assert!(
            asked
                .lock()
                .unwrap()
                .iter()
                .any(|(method, args)| method == "command"
                    && args["tabId"] == "main-tab"
                    && args["command"]["type"] == "agent_control_a2ui_call"
                    && args["command"]["display"] == shown.text)
        );
        let wrong_session = control
            .gui_tool("main-tab", "/s/other.jsonl", name, display.clone())
            .await;
        assert!(wrong_session.is_error && wrong_session.text.contains(super::TAB_GONE));
    }
    let unavailable = control
        .gui_tool_call(
            "main-tab",
            "/s/main.jsonl",
            "momo_ui",
            json!({
                "messages": [{"version":"1.0", "createSurface":{"surfaceId":"unavailable",
                   "components":[{"id":"root","component":"Text","text":"unavailable"}]}}]
            }),
            None,
        )
        .await;
    assert!(unavailable.is_error && unavailable.text.starts_with("Not shown:"));
    let refused = control
        .run("main-tab", "momo_sessions", json!({}), None)
        .await;
    assert!(
        refused.is_error && refused.text.contains("turned off"),
        "{}",
        refused.text
    );
    control.host.port().close();
}

#[test]
fn host_file_options_distinguish_an_absent_journal_from_an_in_memory_one() {
    let files: Files = serde_json::from_value(json!({
        "fates": "", "calls":null, "sendOutbox":"send.json", "items":null,
    }))
    .unwrap();
    assert!(files.fates.is_none() && files.items.is_none() && files.mail_outbox.is_none());
    assert!(files.calls.unwrap().file.is_none());
    assert_eq!(
        files.send_outbox.unwrap().file.unwrap(),
        std::path::Path::new("send.json")
    );
}

/// #254: main opens agent control again on the same port (an `agentControl.open` whose answer it never read, its
/// retry after `no_instance`). The open never fails with "port N is already open",
/// the new service answers on the port, and the stale one's end leaves it registered.
#[tokio::test]
async fn opening_agent_control_again_on_its_port_replaces_the_stale_service() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let events = crate::server::test_events(&tx);
    let open_call = || crate::server::Call {
        params: serde_json::value::to_raw_value(&json!({
            "port": 9_254,
            "itemsAudience": {"local": true, "peer": false},
            "state": state_json(&[("a", "w1")]),
        }))
        .unwrap(),
        bin: None,
        scope: crate::server::Scope::detached(),
        events: events.clone(),
    };
    super::open(open_call()).await.expect("first open");
    let stale = super::instance(9_254).unwrap();

    super::open(open_call())
        .await
        .expect("the same port opens again");
    let fresh = super::instance(9_254).unwrap();
    assert_eq!(fresh.mem().legacy_bot_audience, (true, false));
    assert!(stale.host.port().is_closed());
    assert!(!Arc::ptr_eq(stale.host.port(), fresh.host.port()));
    // The stale service's end ran (it waits on its port's close): the new one stays.
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let kept = super::instance(9_254).expect("the new service is still registered");
    assert!(Arc::ptr_eq(kept.host.port(), fresh.host.port()));
    assert!(!fresh.host.port().is_closed());

    fresh.host.port().close();
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(super::instance(9_254).is_err());
}

#[tokio::test]
async fn manual_child_release_pins_the_registered_parent_before_spawning() {
    let mut parent = session_tab("parent", "saved");
    parent["sessionGeneration"] = json!(7);
    let mut other = session_tab("other", "saved");
    other["device"] = json!("B");
    let initial = message_state(vec![other.clone(), parent.clone()]);
    let (control, asked) = rig(initial.clone(), Files::default(), |_, _| Ok(json!(true)));
    let mut session: ReleasedSession = from(
        &json!({"path":"child","tellOpener":true,"closeOpener":{"tab":"parent","path":"saved","generation":7}}),
    );
    let release = |s: &ReleasedSession| control.released("kid", Some(s));
    session.hidden = true;
    assert!(release(&session).is_none());
    session.hidden = false;
    release(&session).unwrap().await.unwrap();
    let mut revision = 0;
    let mut publish = |state| {
        revision += 1;
        control.host.port().push_value(revision, state).unwrap()
    };
    for (field, value) in [
        ("sessionPath", json!("changed")),
        ("device", json!("other")),
        ("sessionGeneration", json!(8)),
        ("hidden", json!(true)),
        ("tabId", json!("reopened")),
    ] {
        let job = release(&session).unwrap();
        let mut changed = parent.clone();
        changed[field] = value;
        publish(message_state(vec![changed]));
        job.await.unwrap();
        assert!(release(&session).is_none());
        publish(initial.clone());
    }
    other["device"] = Value::Null;
    publish(message_state(vec![other, parent]));
    assert!(release(&session).is_none());
    publish(initial);
    use crate::agentctl::rules::mail::{Mail, MailKind};
    control.mailbox.dispatch("kid");
    control
        .mailbox
        .post(Mail::new(
            "completed",
            "kid",
            "Worker",
            "parent",
            MailKind::Done,
            "Done",
            1.,
        ))
        .await
        .unwrap();
    assert!(control.mailbox.dispatch_finished("kid", "parent"));
    assert!(release(&session).is_none());
    let calls = asked.lock().unwrap();
    let mails: Vec<_> = calls
        .iter()
        .filter(|(q, args)| q == "mail" && args["details"]["kind"] == "note")
        .collect();
    assert_eq!(mails.len(), 1);
    let args = &mails[0].1;
    assert_eq!(args["tabId"], "parent");
    assert_eq!(
        args["expected"],
        json!({"sessionPath":"saved","generation":7})
    );
    assert_eq!(args["delivery"]["triggerTurn"], false);
    control.host.port().close();
}

#[tokio::test]
async fn manual_child_release_receipts_are_per_device_and_path() {
    use crate::agent::journal::{JournalHeader, JournalStore, SessionMail};
    use crate::agent::{BackendId, ProviderCliKind};

    let mut parent = session_tab("parent", "saved");
    parent["sessionGeneration"] = json!(7);
    let (control, asked) = rig(message_state(vec![parent]), Files::default(), |_, _| {
        Ok(json!(true))
    });
    let dir = tempfile::tempdir().unwrap();
    let store = JournalStore::new(dir.path());
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    store
        .create_if_absent(&JournalHeader::new("parent", backend))
        .unwrap();
    for (tab, device) in [("one", Some("A")), ("two", Some("B")), ("local", None)] {
        let session: ReleasedSession = from(&json!({
            "path":"child", "device":device, "tellOpener":true,
            "closeOpener":{"tab":"parent","path":"saved","generation":7}
        }));
        for duplicate in [false, true] {
            control
                .released(tab, Some(&session))
                .unwrap()
                .await
                .unwrap();
            let (method, args) = asked.lock().unwrap().pop().unwrap();
            assert_eq!(method, "mail");
            assert_eq!(args["tabId"], "parent");
            let id = args["details"]["id"].as_str().unwrap();
            if device.is_none() {
                assert_eq!(id, "closed:child");
            }
            // Use receive_mail's journal key and the actual delivery receipt lookup.
            let mail = SessionMail {
                key: format!("momo-mail:{}", crate::sha256_hex(id.as_bytes())),
                details: args["details"].clone(),
                content: args["content"].clone(),
                wake: args["delivery"]["triggerTurn"].as_bool().unwrap(),
                folded: false,
                timestamp: 1,
                accepted: false,
            };
            let prior = store.delivery_receipt("parent", &mail).unwrap();
            assert_eq!(prior.is_some(), duplicate, "{tab}: {id}");
            if prior.is_none() {
                store.append_mail("parent", &mail).unwrap();
            }
        }
    }
    control.host.port().close();
}
