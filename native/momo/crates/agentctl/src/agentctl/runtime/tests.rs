//! Tests of the runtime against a fake main: what it keeps and sends again (reports, a routine's wake-up), how a
//! wake-up ends, which tabs are openers and what a deleted session leaves out of the closed list. What main does with
//! the tells is main's (the vitest suite `host.test.ts` runs the whole through the real core).

use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};

use super::activity::{Activity, ActivityKind, Outcome};
use super::wake::WakeRoutine;
use super::{Runtime, RuntimeConfig, start};
use crate::agentctl::journal::system_clock;
use crate::agentctl::service::host::{Caps, HostState};
use crate::agentctl::service::tuning::Tuning;
use crate::agentctl::service::{AgentControl, Files, JournalFile};
use crate::ports::Port;

type Told = Arc<Mutex<Vec<(String, Value)>>>;

/// What a fake main replies to hold an ask.
const HOLD: &str = "__hold__";

fn port_for(
    id: u64,
    state: Value,
) -> (
    Arc<Port<HostState>>,
    tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
) {
    let (writer, reader) = tokio::io::duplex(1 << 20);
    let (tx, _task) = crate::wire::spawn_writer(writer);
    let events = crate::server::test_events(&tx);
    // The writer holds the sender weakly through `Events`: keep it for the test's life.
    std::mem::forget(tx);
    let port =
        Port::<HostState>::open(&events, id, serde_json::from_value(state).unwrap()).unwrap();
    (port, BufReader::new(reader).lines())
}

/// Plays main: records every ask and tell, answers an ask with `reply(method, args)`.
fn play_main(
    port: Arc<Port<HostState>>,
    mut lines: tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
) -> Told {
    let told: Told = Arc::default();
    let record = told.clone();
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            let event: Value = serde_json::from_str(&line).unwrap();
            let data = &event["data"];
            let method = data["method"].as_str().unwrap_or("").to_owned();
            let args = data["args"].clone();
            record.lock().unwrap().push((method.clone(), args.clone()));
            if let Some(ask) = data["ask"].as_u64() {
                match reply(&method, &args) {
                    // Main holds the ask: it is answered never (a git that reads for as long as the test runs).
                    Err(message) if message == HOLD => {}
                    Ok(value) => crate::ports::apply_answer(&port, ask, Ok(&value.to_string())),
                    Err(message) => crate::ports::apply_answer(&port, ask, Err((&message, None))),
                }
            }
        }
    });
    told
}

fn tab(id: &str, path: &str) -> Value {
    json!({ "tabId": id, "title": id, "cwd": "/w", "status": "ready", "backend": { "kind": "omp" }, "busy": false, "asks": [], "hidden": false, "sessionPath": path })
}

fn state(tabs: Vec<Value>) -> Value {
    let windows: Map<String, Value> = tabs
        .iter()
        .map(|tab| (tab["tabId"].as_str().unwrap().to_owned(), json!("w")))
        .collect();
    json!({ "enabled": true, "tabs": tabs, "windowOf": windows })
}

pub(super) fn rig(
    id: u64,
    state: Value,
    files: Files,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Arc<Runtime>, Told) {
    rig_tuned(id, state, files, reply, Tuning::default())
}

fn rig_tuned(
    id: u64,
    state: Value,
    files: Files,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
    tuning: Tuning,
) -> (AgentControl, Arc<Runtime>, Told) {
    let (port, lines) = port_for(id, state);
    let told = play_main(port.clone(), lines, reply);
    let control = AgentControl::new(port, Caps::default(), &files, tuning, system_clock()).unwrap();
    let runtime = start(
        control.clone(),
        id,
        RuntimeConfig {
            sweep_ms: 0,
            ..RuntimeConfig::default()
        },
    );
    (control, runtime, told)
}

fn with_outbox() -> Files {
    Files {
        mail_outbox: Some(JournalFile { file: None }),
        ..Files::default()
    }
}

fn told_of(told: &Told, method: &str) -> Vec<Value> {
    told.lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == method)
        .map(|(_, args)| args.clone())
        .collect()
}

fn mail_details(id: &str) -> Value {
    json!({ "id": id, "from": "kid", "kind": "done" })
}

const DELIVERY: crate::agentctl::rules::mail::MailDelivery =
    crate::agentctl::rules::mail::MailDelivery {
        trigger_turn: true,
        aside: true,
    };

#[tokio::test]
async fn a_report_is_kept_until_the_receiver_s_journal_holds_it() {
    // The bridge says queued, not journaled: the report stays kept.
    let (control, _runtime, _told) = rig(
        7_401,
        state(vec![tab("boss", "/s/boss.jsonl")]),
        with_outbox(),
        |method, _| match method {
            "mail" => Ok(json!({ "duplicate": false })),
            other => Err(format!("no {other}")),
        },
    );
    control
        .host
        .mail("boss", "text", &mail_details("m-1"), DELIVERY)
        .await
        .unwrap();
    let outbox = control.host.outbox().unwrap();
    assert_eq!(outbox.pending().len(), 1);
    assert_eq!(outbox.pending()[0].session_path, "/s/boss.jsonl");
    control.host.port().close();

    // The bridge already holds it in its journal: settled at once.
    let (control, _runtime, _told) = rig(
        7_402,
        state(vec![tab("boss", "/s/boss.jsonl")]),
        with_outbox(),
        |_, _| Ok(json!({ "duplicate": true, "journaled": true })),
    );
    control
        .host
        .mail("boss", "text", &mail_details("m-2"), DELIVERY)
        .await
        .unwrap();
    assert!(control.host.outbox().unwrap().pending().is_empty());
    control.host.port().close();
}

#[tokio::test]
async fn a_report_to_an_outside_caller_or_a_tab_with_no_session_file_is_kept_nowhere() {
    let mut bare = tab("bare", "");
    bare.as_object_mut().unwrap().remove("sessionPath");
    let (control, _runtime, told) = rig(7_403, state(vec![bare]), with_outbox(), |_, _| {
        Ok(Value::Null)
    });
    control
        .host
        .mail("bare", "t", &mail_details("m-3"), DELIVERY)
        .await
        .unwrap();
    control
        .host
        .mail("outside:cli#1", "t", &mail_details("m-4"), DELIVERY)
        .await
        .unwrap();
    assert!(control.host.outbox().unwrap().pending().is_empty());
    // Both still went to main, which sends the first to its omp and the second to its event stream.
    assert_eq!(told_of(&told, "mail").len(), 2);
    control.host.port().close();
}

#[tokio::test]
async fn a_pass_sends_a_kept_report_again_to_the_tab_that_holds_its_session_until_it_is_journaled()
{
    let answers: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![
        json!({ "duplicate": true, "journaled": false }),
        json!({ "duplicate": true, "journaled": true }),
    ]));
    let queue = answers.clone();
    let (control, runtime, told) = rig(
        7_404,
        state(vec![tab("boss9", "/s/boss.jsonl")]),
        with_outbox(),
        move |method, _| match method {
            "mail" => Ok(queue.lock().unwrap().remove(0)),
            other => Err(format!("no {other}")),
        },
    );
    // Kept when the report was accepted by an omp that is gone now.
    control
        .host
        .outbox()
        .unwrap()
        .keep(crate::agentctl::journal::mail_outbox::OutboxMail {
            id: "m-5".into(),
            session_path: "/s/boss.jsonl".into(),
            device: None,
            from: None,
            from_device: None,
            content: "c".into(),
            details: mail_details("m-5"),
            delivery: DELIVERY,
            attachments: None,
            attachments_corrupt: false,
            at: control.now(),
        });
    for _ in 0..2 {
        control.redeliver_mail_now().await;
    }
    assert!(control.host.outbox().unwrap().pending().is_empty());
    let sent = told_of(&told, "mail");
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|args| args["tabId"] == "boss9"));
    // Settled: a further pass sends nothing.
    runtime.redeliver_mail();
    tokio::task::yield_now().await;
    assert_eq!(told_of(&told, "mail").len(), 2);
    control.host.port().close();
}

/// The `wakeDone` of `run`, once main was told (a tell reaches the fake main on its own task).
async fn done(told: &Told, run: &str) -> Option<Value> {
    for _ in 0..200 {
        if let Some(found) = told_of(told, "wakeDone")
            .into_iter()
            .find(|args| args["runId"] == run)
        {
            return Some(found);
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    None
}

/// Lets what was told so far reach the fake main.
async fn settle() {
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
}

fn activity(kind: ActivityKind, tab: &str, outcome: Option<(&str, Option<&str>)>) -> Activity {
    Activity {
        kind,
        tab_id: tab.to_owned(),
        request_id: None,
        answered: None,
        outcome: outcome.map(|(reason, message)| Outcome {
            stop_reason: Some(reason.to_owned()),
            error_message: message.map(str::to_owned),
        }),
        parent: None,
        session: None,
    }
}

fn wake_main(method: &str, _args: &Value) -> Result<Value, String> {
    match method {
        "reach" => Ok(json!("boss")),
        "mail" => Ok(Value::Null),
        other => Err(format!("no {other}")),
    }
}

async fn woken(id: u64, run: &str) -> (AgentControl, Arc<Runtime>, Told) {
    let (control, runtime, told) = rig(
        id,
        state(vec![tab("boss", "/s/boss.jsonl")]),
        with_outbox(),
        wake_main,
    );
    runtime
        .wake(
            run,
            "/s/boss.jsonl",
            "check the build",
            "Look at it",
            130,
            None,
            None,
        )
        .await
        .unwrap();
    (control, runtime, told)
}

#[tokio::test]
async fn a_wake_up_is_kept_and_handed_to_the_tab_that_holds_the_session() {
    let (control, _runtime, told) = woken(7_405, "run-1").await;
    // Kept for the receiver's journal, sent to its tab as a note that starts a turn.
    let kept = control.host.outbox().unwrap().pending();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].id, "wake-run-1");
    // Marked as holding no scope, which is what has the outbox send it again (a memory upkeep run is never kept).
    assert_eq!(kept[0].details["wakeScope"], "none");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while told_of(&told, "mail").is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let sent = &told_of(&told, "mail")[0];
    assert_eq!(sent["tabId"], "boss");
    // For the session the wake was made for, whatever the tab holds when it gets there.
    assert_eq!(sent["expected"]["sessionPath"], "/s/boss.jsonl");
    assert_eq!(
        sent["delivery"],
        json!({ "triggerTurn": true, "deliverAs": "aside" })
    );
    assert_eq!(sent["details"]["id"], "wake-run-1");
    assert_eq!(sent["details"]["kind"], "note");
    assert!(sent["content"].as_str().unwrap().contains("Look at it"));
    assert!(
        sent["content"]
            .as_str()
            .unwrap()
            .contains("One of your routines started this turn")
    );
    control.host.port().close();
}

/// F22: the tab goes on in another session while its wake-up is on its way. Main refuses it, it stays kept, and the tab
/// that opens its session later gets it exactly once.
#[tokio::test]
async fn a_wake_up_refused_for_a_changed_session_reaches_the_right_one_once() {
    let right = Arc::new(Mutex::new(Vec::<Value>::new()));
    let journal = right.clone();
    let (control, runtime, told) = rig(
        7_490,
        state(vec![tab("boss", "/s/boss.jsonl")]),
        with_outbox(),
        move |method, args| match method {
            "reach" => Ok(json!("boss")),
            // As main does: `boss` holds another session by now.
            "mail" if args["tabId"] == "boss" => {
                Err("[target_changed] The tab went on in another session.".into())
            }
            "mail" => {
                let mut right = journal.lock().unwrap();
                let again = !right.is_empty();
                if !again {
                    right.push(args.clone());
                }
                Ok(json!({ "duplicate": again, "journaled": again }))
            }
            other => Err(format!("no {other}")),
        },
    );
    runtime
        .wake(
            "run-moved",
            "/s/boss.jsonl",
            "check the build",
            "Look at it",
            130,
            None,
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while told_of(&told, "mail").is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    settle().await;
    assert_eq!(control.host.outbox().unwrap().pending().len(), 1);
    let other = tab("boss", "/s/other.jsonl");
    let taken = state(vec![other.clone()]).to_string();
    crate::ports::apply_state(control.host.port(), 1, &taken).unwrap();
    control.redeliver_mail_now().await;
    assert_eq!(
        told_of(&told, "mail").len(),
        1,
        "never for the other session"
    );

    let back = state(vec![other, tab("boss2", "/s/boss.jsonl")]).to_string();
    crate::ports::apply_state(control.host.port(), 2, &back).unwrap();
    for _ in 0..3 {
        control.redeliver_mail_now().await;
    }
    assert!(control.host.outbox().unwrap().pending().is_empty());
    let right = right.lock().unwrap();
    assert_eq!(right.len(), 1);
    assert_eq!(right[0]["tabId"], "boss2");
    assert_eq!(right[0]["expected"]["sessionPath"], "/s/boss.jsonl");
    assert_eq!(right[0]["details"]["id"], "wake-run-moved");
    control.host.port().close();
}

#[tokio::test]
async fn a_wake_up_ends_with_the_turn_it_started() {
    let (control, runtime, told) = woken(7_406, "run-a").await;
    // Another tab's activity ends nothing.
    runtime.activity(activity(ActivityKind::Idle, "other", Some(("stop", None))));
    settle().await;
    assert!(told_of(&told, "wakeDone").is_empty());
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    runtime.activity(activity(
        ActivityKind::Idle,
        "boss",
        Some(("error", Some("rate limited"))),
    ));
    let ended = done(&told, "run-a").await.unwrap();
    assert_eq!(ended["code"], Value::Null);
    assert_eq!(ended["error"], "rate limited");
    control.host.port().close();
}

#[tokio::test]
async fn a_turn_that_started_and_ended_in_one_batch_ends_the_run_too_and_a_stop_is_its_own_code() {
    let (control, runtime, told) = woken(7_407, "run-q").await;
    runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
    assert_eq!(done(&told, "run-q").await.unwrap()["code"], 0);

    runtime
        .wake("run-s", "/s/boss.jsonl", "t", "p", 130, None, None)
        .await
        .unwrap();
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    let (holder, started, token) = runtime.wake_stop("run-s");
    assert_eq!(
        (holder.as_deref(), started, token),
        (Some("boss"), true, None)
    );
    assert_eq!(done(&told, "run-s").await.unwrap()["code"], 130);

    runtime
        .wake("run-x", "/s/boss.jsonl", "t", "p", 130, None, None)
        .await
        .unwrap();
    runtime.activity(activity(
        ActivityKind::Idle,
        "boss",
        Some(("aborted", None)),
    ));
    assert_eq!(done(&told, "run-x").await.unwrap()["code"], 130);

    runtime
        .wake("run-c", "/s/boss.jsonl", "t", "p", 130, None, None)
        .await
        .unwrap();
    runtime.activity(activity(ActivityKind::Released, "boss", None));
    assert_eq!(
        done(&told, "run-c").await.unwrap()["error"],
        "The session's tab closed before its turn ended"
    );
    control.host.port().close();
}

#[tokio::test]
async fn self_wake_tracks_a_restored_native_holder_before_the_next_snapshot() {
    let (control, runtime, told) = rig(7_489, state(vec![]), with_outbox(), wake_main);
    runtime
        .wake(
            "restored",
            "native-thread-id",
            "check",
            "work",
            130,
            None,
            None,
        )
        .await
        .unwrap();
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
    assert_eq!(done(&told, "restored").await.unwrap()["code"], 0);
    assert_eq!(
        told_of(&told, "reach")[0]["sessionPath"],
        "native-thread-id"
    );
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn a_wake_up_that_starts_no_turn_fails_its_run() {
    let (control, _runtime, told) = woken(7_408, "run-t").await;
    assert!(told_of(&told, "wakeDone").is_empty());
    tokio::time::sleep(std::time::Duration::from_millis(120_001)).await;
    assert_eq!(
        done(&told, "run-t").await.unwrap()["error"],
        "The session started no turn on the wake-up within 2 minutes"
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_wake_up_whose_session_cannot_be_reached_fails_and_keeps_nothing() {
    let (control, runtime, _told) =
        rig(
            7_409,
            state(vec![]),
            with_outbox(),
            |method, _| match method {
                "reach" => Err("No window to open the session in.".into()),
                other => Err(format!("no {other}")),
            },
        );
    let error = runtime
        .wake("run-f", "/s/gone.jsonl", "t", "p", 130, None, None)
        .await
        .unwrap_err();
    assert_eq!(error.message(), "No window to open the session in.");
    assert!(control.host.outbox().unwrap().pending().is_empty());
    assert!(runtime.rt().wakes.is_empty());
    control.host.port().close();
}

#[tokio::test]
async fn the_openers_are_the_tabs_that_opened_a_session_the_auto_close_may_close() {
    let mut kid = tab("kid", "/s/kid.jsonl");
    kid["autoClosable"] = json!(true);
    let mut from_outside = tab("by-outside", "/s/o.jsonl");
    from_outside["autoClosable"] = json!(true);
    let mut people = tab("person", "/s/p.jsonl");
    people["autoClosable"] = json!(false);
    let mut st = state(vec![
        tab("boss", "/s/boss.jsonl"),
        kid,
        from_outside,
        people,
    ]);
    st["parents"] = json!({
        "kid": { "callerTabId": "boss" },
        "by-outside": { "callerTabId": "outside:cli#1" },
        "person": { "callerTabId": "boss" },
    });
    let (control, runtime, _told) = rig(7_410, st, Files::default(), |_, _| Ok(Value::Null));
    // An outside caller has no session to collect into, and a tab the rules do not close counts for none.
    assert_eq!(runtime.openers(), vec!["boss".to_owned()]);
    control.host.port().close();
}

#[tokio::test]
async fn a_tab_no_opener_names_gets_back_the_one_the_call_journal_names() {
    use crate::agentctl::journal::call_journal::CallBegin;
    // Relaunched after a core loss: the child's tab has a new id, its layout named no opener.
    let mut kid = tab("kid-now", "/s/kid.jsonl");
    kid["formerIds"] = json!(["kid-before"]);
    let mut remote = tab("remote-kid", "/s/r.jsonl");
    remote["formerIds"] = json!(["remote-before"]);
    // A call that joined a session another window holds noted its view (a repeated call is answered by what it opened
    // or joined): a view is never anyone's child.
    let mut view = tab("joined-view", "/s/held.jsonl");
    view["viewing"] = json!(true);
    let mut explicit = tab("has-parent", "/s/sibling.jsonl");
    explicit["openedBySession"] = json!("/s/closed-parent.jsonl");
    let mut disputed = tab("disputed", "/s/disputed.jsonl");
    disputed["formerIds"] = json!(["kid-before", "remote-before"]);
    let st = state(vec![
        tab("boss-now", "/s/boss.jsonl"),
        kid,
        remote,
        tab("person", "/s/p.jsonl"),
        view,
        explicit,
        disputed,
    ]);
    let files = Files {
        calls: Some(JournalFile { file: None }),
        ..Files::default()
    };
    let (control, runtime, told) = rig(7_413, st, files, |_, _| Ok(Value::Null));
    {
        let mut calls = control.calls().unwrap();
        for (key, opened) in [
            ("\n/s/boss.jsonl\ncall-1", "kid-before"),
            // A paired device's session opened this one: no session here is its opener.
            ("dev\n/s/boss.jsonl\ncall-2", "remote-before"),
            ("\n/s/boss.jsonl\ncall-3", "joined-view"),
            ("\n/s/boss.jsonl\ncall-4", "has-parent"),
        ] {
            calls
                .begin(CallBegin {
                    key: key.into(),
                    tool: "momo_session_open".into(),
                    caller_tab_id: "boss-before".into(),
                    intent: None,
                    opened: None,
                })
                .unwrap();
            calls.note(key, opened).unwrap();
        }
    }
    runtime.recover_openers().await;
    assert_eq!(
        told_of(&told, "setOpener"),
        vec![json!({ "tabId": "kid-now", "openerTabId": "boss-now" })]
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_deleted_session_leaves_the_closed_list_and_its_ids_keep_naming_it() {
    let record = |path: &str, device: Option<&str>| {
        let mut row = json!({ "path": path, "openedBySession": "/s/parent.jsonl", "title": path, "cwd": "/repo", "closedAt": 1.0, "tabIds": ["t-1"] });
        if let Some(device) = device {
            row["device"] = json!(device);
        }
        row
    };
    let mut st = state(vec![]);
    st["closedChildren"] = json!([
        record("/s/kid.jsonl", None),
        record("/s/kid.jsonl", Some("dev-1")),
        record("/s/other.jsonl", None)
    ]);
    st["deleted"] = json!({ "byPath": [{ "path": "/s/kid.jsonl", "device": "dev-1", "at": 7.0 }] });
    let (control, runtime, told) = rig(7_411, st, Files::default(), |_, _| Ok(Value::Null));
    runtime.forget_deleted();
    settle().await;
    let rows = told_of(&told, "closedChildren");
    assert_eq!(rows.len(), 1);
    let kept: Vec<&str> = rows[0]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["device"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(kept, ["", ""], "only the device's own record went");
    assert!(
        control
            .fates()
            .of("/s/kid.jsonl", Some("dev-1"))
            .is_some_and(|fate| fate.session.ids == ["t-1"])
    );

    // Nothing deleted: main is told nothing.
    let (control, runtime, told) = rig(7_412, state(vec![]), Files::default(), |_, _| {
        Ok(Value::Null)
    });
    runtime.forget_deleted();
    settle().await;
    assert!(told_of(&told, "closedChildren").is_empty());
    control.host.port().close();
}

/// A boss with one child it opened (`autoClosable`), the child running a turn.
fn family() -> Value {
    let mut kid = tab("kid", "/s/kid.jsonl");
    kid["autoClosable"] = json!(true);
    kid["busy"] = json!(true);
    kid["lastRun"] = json!({ "stopReason": "stop" });
    let mut st = state(vec![tab("boss", "/s/boss.jsonl"), kid]);
    st["parents"] = json!({ "kid": { "callerTabId": "boss" } });
    st
}

fn quiet_main(method: &str, _args: &Value) -> Result<Value, String> {
    match method {
        "command" => Ok(json!({ "type": "response", "success": true, "data": {} })),
        other => Err(format!("no {other}")),
    }
}

fn asks_of(told: &Told, method: &str) -> usize {
    told_of(told, method).len()
}

#[tokio::test]
async fn a_timer_review_of_an_opener_never_starts_while_its_last_one_still_reads() {
    let (control, runtime, told) = rig(7_420, family(), Files::default(), |method, _| {
        // Whatever a review asks main for (the child's state, git) never answers.
        if method == "command" {
            Err(HOLD.to_owned())
        } else {
            Err(format!("no {method}"))
        }
    });
    runtime.sweep_all();
    for _ in 0..200 {
        if asks_of(&told, "command") > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let started = asks_of(&told, "command");
    assert!(started > 0, "the review began reading");
    assert!(runtime.rt().sweep_reviews.contains("boss"));
    // The next tick finds the last one still reading: it starts nothing.
    runtime.sweep_all();
    settle().await;
    assert_eq!(asks_of(&told, "command"), started);
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn a_released_child_loses_its_warning_before_the_debounced_read() {
    let (control, runtime, _) = rig(7_497, family(), Files::default(), quiet_main);
    runtime.send_review(
        "boss",
        json!({"items":[{"tabId":"kid","waiting":true}],"usage":{}}),
    );
    let next = state(vec![tab("boss", "/s/boss.jsonl")]);
    crate::ports::apply_state(control.host.port(), 1, &next.to_string()).unwrap();
    runtime.activity(activity(ActivityKind::Released, "kid", None));
    assert_eq!(runtime.rt().review_sent["boss"]["items"], json!([]));
    control.host.port().close();
}

#[tokio::test]
async fn a_running_child_is_read_again_only_when_it_moved_and_a_list_went_out() {
    let (control, runtime, told) = rig(7_421, family(), Files::default(), quiet_main);
    // Nothing was sent yet: a board that asks has nothing to compare to.
    runtime.live_review("boss").await;
    assert_eq!(asks_of(&told, "command"), 0);

    runtime.push_review("boss");
    for _ in 0..400 {
        if !told_of(&told, "reviewSent").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let sent = told_of(&told, "reviewSent");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["tabId"], "boss");
    assert_eq!(sent[0]["review"]["items"][0]["tabId"], "kid");
    // Its running child is told to the opener's prompt suggestions once.
    settle().await;
    assert_eq!(told_of(&told, "nextPromptChildren").len(), 1);
    let after_list = asks_of(&told, "command");

    // The child did nothing since the list went out: a board that asks reads nothing.
    runtime.live_review("boss").await;
    settle().await;
    assert_eq!(asks_of(&told, "command"), after_list);

    // It moved on (a tool call): the next ask reads it again; with nothing moved since, it reads nothing.
    let mut step = activity(ActivityKind::Step, "kid", None);
    step.parent = Some("boss".to_owned());
    runtime.activity(step);
    runtime.live_review("boss").await;
    settle().await;
    let after_live = asks_of(&told, "command");
    assert!(after_live > after_list, "the moved child was read again");
    runtime.live_review("boss").await;
    settle().await;
    assert_eq!(asks_of(&told, "command"), after_live);
    control.host.port().close();
}

#[tokio::test]
async fn an_opener_s_closed_tab_closes_its_resting_children_only() {
    let child = |id: &str, entry: u64, extra: Value| {
        let mut tab = tab(id, &format!("/s/{id}.jsonl"));
        tab["autoClosable"] = json!(true);
        tab["closeTurn"] = json!({ "pool": 1, "entry": entry, "turn": 0 });
        for (key, value) in extra.as_object().unwrap() {
            tab[key] = value.clone();
        }
        tab
    };
    let mut family = state(vec![
        tab("boss", "/s/boss.jsonl"),
        child("rest", 2, json!({})),
        child("busy", 3, json!({ "busy": true })),
        child("seen", 4, json!({ "looked": true })),
    ]);
    family["parents"] = json!({
        "rest": { "callerTabId": "boss" },
        "busy": { "callerTabId": "boss" },
        "seen": { "callerTabId": "boss" },
    });
    let (control, runtime, told) = rig(7_430, family, Files::default(), |_, _| Ok(Value::Null));
    assert_eq!(control.children_of("boss").len(), 3);
    let mut released = activity(ActivityKind::Released, "boss", None);
    released.session = Some(serde_json::from_value(json!({ "path": "/s/boss.jsonl" })).unwrap());
    runtime.activity(released);
    let mut closes = Vec::new();
    for _ in 0..100 {
        closes = told_of(&told, "view")
            .into_iter()
            .filter(|view| view["event"]["how"] == "close")
            .map(|view| view["event"]["tabId"].as_str().unwrap_or("").to_owned())
            .collect::<Vec<_>>();
        if !closes.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(closes, vec!["rest".to_owned()]);
    control.host.port().close();
}

#[tokio::test]
async fn a_wake_of_a_paused_bot_s_chat_is_refused_and_reaches_nothing() {
    let dir = crate::fs::disk::make_temp_dir("momo-bots-wake-").unwrap();
    let file = dir.join("bots.json");
    std::fs::write(
        &file,
        json!([{ "id": "bot-1", "name": "Ada", "folder": "/bots/ada", "home": "/s/boss.jsonl", "sessions": ["/s/boss.jsonl"], "paused": true }])
            .to_string(),
    )
    .unwrap();
    let (control, runtime, told) = rig(
        7_480,
        state(vec![tab("boss", "/s/boss.jsonl")]),
        Files {
            bots: Some(file),
            ..with_outbox()
        },
        |_, _| Ok(Value::Null),
    );
    let refused = runtime
        .wake("run-p", "/s/boss.jsonl", "t", "p", 130, None, None)
        .await
        .unwrap_err();
    assert_eq!(refused.message(), "The bot Ada is paused");
    assert!(told_of(&told, "reach").is_empty());
    assert!(control.host.outbox().unwrap().pending().is_empty());
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

/// A bot Ada whose home chat `/s/boss.jsonl` is held by the tab `boss` in its folder `/w`, with write approval on and the
/// memory upkeep schedule `memory-upkeep-bot-1`; `backend` is its configured backend (None: resolved from the running tab or enabled accounts).
fn upkeep_bots(backend: Option<Value>) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = crate::fs::disk::make_temp_dir("momo-upkeep-").unwrap();
    let file = dir.join("bots.json");
    let mut bot = json!({ "id": "bot-1", "name": "Ada", "folder": "/w", "home": "/s/boss.jsonl", "sessions": ["/s/boss.jsonl"], "autoApprove": true });
    if let Some(backend) = backend {
        bot["backend"] = backend;
    }
    std::fs::write(&file, json!([bot]).to_string()).unwrap();
    (dir, file)
}

/// The tab's bridge as a fake (`turn-scope.ts`): `start` holds its token (or refuses, as a chat whose turn started
/// first), `clear` answers for a token as the bridge does with how its turn ended, `stop` aborts the held token's turn
/// alone, and `end_turn` is the scoped turn's terminal end.
#[derive(Clone, Default)]
struct Bridge(Arc<Mutex<BridgeState>>);

#[derive(Default)]
struct BridgeState {
    held: Option<String>,
    /// How each token's turn ended (`TurnEnd`).
    ended: Vec<(String, Value)>,
    /// The held token's turn was stopped: it ends as stopped.
    stopping: bool,
    /// Each `stop` as `(token, whether it aborted a turn)`.
    stops: Vec<(String, bool)>,
    refuse: bool,
    /// The tab took the scope, but its answer to `start` was lost.
    lose_start: bool,
    /// Answers to `clear` lost before one comes back.
    lose_clears: usize,
}

impl Bridge {
    fn set(&self, change: impl FnOnce(&mut BridgeState)) {
        change(&mut self.0.lock().unwrap());
    }

    /// The scoped turn's terminal `agent_end`: the bridge lets go and keeps how its token's turn ended.
    fn end_turn(&self) {
        self.end_turn_with(json!({ "status": "ended", "stopReason": "stop" }));
    }

    fn end_turn_with(&self, end: Value) {
        let mut state = self.0.lock().unwrap();
        if let Some(token) = state.held.take() {
            let end = if std::mem::take(&mut state.stopping) {
                json!({ "status": "stopped" })
            } else {
                end
            };
            state.ended.push((token, end));
        }
    }

    fn tab(&self) -> impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static {
        let bridge = self.clone();
        move |method, args| match method {
            "reach" => Ok(json!("boss")),
            "command" if args["command"]["type"] == "agent_turn_scope" => {
                let mut state = bridge.0.lock().unwrap();
                let token = args["command"]["token"].as_str().unwrap_or("").to_owned();
                if args["command"]["action"] == "start" {
                    if state.refuse {
                        return Ok(json!({
                            "success": false,
                            "error": "This chat started a turn first, which memory upkeep never joins.",
                            "code": "busy",
                        }));
                    }
                    state.held = Some(token);
                    if state.lose_start {
                        return Err("timed out".to_owned());
                    }
                    return Ok(json!({ "success": true, "data": { "scope": "memory_upkeep" } }));
                }
                if args["command"]["action"] == "stop" {
                    let aborts = state.held.as_deref() == Some(token.as_str());
                    state.stopping |= aborts;
                    state.stops.push((token, aborts));
                    return Ok(json!({ "success": true, "data": { "stopped": aborts } }));
                }
                if state.lose_clears > 0 {
                    state.lose_clears -= 1;
                    return Err("timed out".to_owned());
                }
                if state.held.as_deref() == Some(token.as_str()) {
                    return Ok(json!({ "success": true, "data": { "released": false } }));
                }
                let end = state
                    .ended
                    .iter()
                    .find(|(ended, _)| *ended == token)
                    .map(|(_, end)| end.clone());
                Ok(json!({ "success": true, "data": { "released": true, "end": end } }))
            }
            "args.parse" => Ok(json!({ "ok": true, "args": args["args"] })),
            _ => Ok(Value::Null),
        }
    }
}

fn upkeep_main(method: &str, args: &Value) -> Result<Value, String> {
    Bridge::default().tab()(method, args)
}

/// The `agent_turn_scope` commands sent, as `(action, token)`.
fn scope_commands(told: &Told) -> Vec<(String, String)> {
    told_of(told, "command")
        .into_iter()
        .filter(|args| args["command"]["type"] == "agent_turn_scope")
        .map(|args| {
            (
                args["command"]["action"].as_str().unwrap_or("").to_owned(),
                args["command"]["token"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect()
}

fn scope_actions(told: &Told) -> Vec<String> {
    scope_commands(told)
        .into_iter()
        .map(|(action, _)| action)
        .collect()
}

/// Whether the control tool call was refused by the memory upkeep's scope.
async fn scope_refused(control: &AgentControl, tool: &str, args: Value) -> bool {
    let out = control.run("boss", tool, args, None).await;
    out.is_error && out.text.contains("memory_upkeep")
}

async fn upkeep(
    runtime: &Arc<Runtime>,
    run: &str,
) -> Result<(), crate::agentctl::service::fail::Fail> {
    runtime
        .wake(
            run,
            "/s/boss.jsonl",
            "Ada: memory upkeep",
            "Never use a stored prompt for system upkeep.",
            130,
            Some("memory-upkeep-bot-1"),
            Some(&WakeRoutine {
                kind: "memory_tidy".into(),
                bot: Some("bot-1".into()),
            }),
        )
        .await
}

/// Waits until the core's hold on the home chat is `held`.
async fn held_until(control: &AgentControl, held: bool) {
    for _ in 0..200 {
        if control.mem().turn_scopes.contains_key("/s/boss.jsonl") == held {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("the core's hold never became {held}");
}

/// A rig whose home chat's tab is `bridge`.
fn upkeep_rig(
    port: u64,
    bridge: &Bridge,
) -> (std::path::PathBuf, AgentControl, Arc<Runtime>, Told) {
    upkeep_rig_tuned(port, bridge, Tuning::default())
}

fn upkeep_rig_tuned(
    port: u64,
    bridge: &Bridge,
    tuning: Tuning,
) -> (std::path::PathBuf, AgentControl, Arc<Runtime>, Told) {
    let (dir, file) = upkeep_bots(None);
    let (control, runtime, told) = rig_tuned(
        port,
        state(vec![tab("boss", "/s/boss.jsonl")]),
        Files {
            bots: Some(file),
            ..with_outbox()
        },
        bridge.tab(),
        tuning,
    );
    (dir, control, runtime, told)
}

/// Short pauses between a scope's questions, so a test sees several in a moment.
fn quick_asks() -> Tuning {
    Tuning {
        scope_ask_retry_ms: 10,
        scope_reconcile_ms: 40,
        scope_reconcile_max_ms: 160,
        ..Tuning::default()
    }
}

/// Waits up to `ms` for run `run`'s end.
async fn done_within(told: &Told, run: &str, ms: u64) -> Option<Value> {
    for _ in 0..ms / 10 {
        if let Some(found) = told_of(told, "wakeDone")
            .into_iter()
            .find(|args| args["runId"] == run)
        {
            return Some(found);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    None
}

#[tokio::test]
async fn memory_upkeep_with_write_approval_can_only_read_and_propose_memory_changes_until_its_tab_released_it()
 {
    let bridge = Bridge::default();
    let (dir, control, runtime, told) = upkeep_rig(7_490, &bridge);
    upkeep(&runtime, "run-l").await.unwrap();
    // The scope and the wake-up reach the tab in one step: no separate mail, nothing kept to be sent again.
    settle().await;
    assert!(told_of(&told, "mail").is_empty());
    assert!(control.host.outbox().unwrap().pending().is_empty());
    let start = told_of(&told, "command")
        .into_iter()
        .find(|args| args["command"]["action"] == "start")
        .unwrap();
    assert_eq!(start["command"]["scope"], "memory_upkeep");
    assert_eq!(start["command"]["bot"], "bot-1");
    assert_eq!(start["command"]["details"]["turnScope"], "memory_upkeep");
    assert!(
        start["command"]["content"]
            .as_str()
            .unwrap()
            .contains("Tidy your memory")
    );
    let token = start["command"]["token"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 32);

    // Writes, worker launches, item changes and other bots' business: refused, nothing happens.
    for (tool, args) in [
        (
            "momo_session_open",
            json!({ "message": "fix it", "worktree": true }),
        ),
        (
            "momo_session_send",
            json!({ "session": "x", "message": "go" }),
        ),
        ("momo_merge", json!({ "session": "x" })),
        ("momo_item", json!({ "action": "add", "title": "New" })),
        ("momo_item", json!({ "action": "done", "item": "1" })),
        ("momo_item", json!({ "action": "cancel", "item": "1" })),
        ("momo_bot", json!({ "action": "create", "name": "Eve" })),
        (
            "momo_bot",
            json!({ "action": "memory_tidy", "bot": "Nobody" }),
        ),
        ("momo_schedule", json!({ "action": "add" })),
    ] {
        assert!(
            scope_refused(&control, tool, args.clone()).await,
            "{tool} {args}"
        );
    }
    assert!(told_of(&told, "spawn").is_empty());
    let answer = control
        .run(
            "boss",
            "momo_bot",
            json!({ "action": "memory_tidy", "changes":[] }),
            None,
        )
        .await;
    assert!(!answer.is_error, "{}", answer.text);
    assert!(answer.text.contains("Nothing to tidy"), "{}", answer.text);
    // The run ends with its own turn, which the tab says by its token: then the core lets go, and the chat's next
    // turn has its own permissions.
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    bridge.end_turn();
    runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
    assert_eq!(done(&told, "run-l").await.unwrap()["code"], 0);
    held_until(&control, false).await;
    assert!(scope_commands(&told).iter().all(|(_, sent)| *sent == token));
    assert!(
        !scope_refused(
            &control,
            "momo_session_open",
            json!({ "message": "fix it" })
        )
        .await
    );
    // A pass of the outbox later (the tab reopened, a relaunch) sends no memory upkeep again.
    control.redeliver_mail_now().await;
    settle().await;
    assert!(told_of(&told, "mail").is_empty());

    // An aborted upkeep run, one that failed and one whose tab went release the chat the same way, each by its own token.
    // How each ended is the tab's word for its own token's turn, never an idle's outcome.
    for (run, outcome) in [
        ("run-a", Some(("aborted", None))),
        ("run-e", Some(("error", Some("rate limited")))),
        ("run-r", None),
    ] {
        upkeep(&runtime, run).await.unwrap();
        assert!(scope_refused(&control, "momo_session_open", json!({ "message": "x" })).await);
        runtime.activity(activity(ActivityKind::Busy, "boss", None));
        match outcome {
            Some((reason, error)) => {
                bridge.end_turn_with(
                    json!({ "status": "ended", "stopReason": reason, "error": error }),
                );
                runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
            }
            None => {
                bridge.end_turn();
                runtime.activity(activity(ActivityKind::Released, "boss", None));
            }
        }
        let ended = done(&told, run).await.unwrap();
        match outcome {
            Some(("aborted", _)) => assert_eq!(ended["code"], 130),
            Some(("error", _)) => assert_eq!(ended["error"], "rate limited"),
            _ => assert!(ended["error"].as_str().unwrap().contains("closed")),
        }
        held_until(&control, false).await;
    }
    let tokens: std::collections::HashSet<String> = scope_commands(&told)
        .into_iter()
        .map(|(_, token)| token)
        .collect();
    assert_eq!(
        tokens.len(),
        4,
        "a fresh token per run that reached its tab"
    );
    assert!(control.mem().scope_releases.is_empty());
    // Another routine of the same chat is an ordinary wake: no scope.
    let before = scope_commands(&told).len();
    runtime
        .wake(
            "run-o",
            "/s/boss.jsonl",
            "Ada: Summary",
            "Summarize the day",
            130,
            Some("summary"),
            Some(&WakeRoutine {
                kind: "normal".into(),
                bot: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(scope_commands(&told).len(), before);
    assert!(control.mem().turn_scopes.is_empty());
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn memory_upkeep_ends_only_with_its_own_turn_regardless_of_idle_events() {
    let bridge = Bridge::default();
    let (dir, control, runtime, told) = upkeep_rig(7_494, &bridge);
    upkeep(&runtime, "run-i").await.unwrap();
    // An idle of another moment (the turn before's late one, a refresh, a user's turn's) while its own turn runs:
    // the tab says the token is still held, so the run and both holds go on.
    runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
    settle().await;
    assert!(told_of(&told, "wakeDone").is_empty());
    assert!(scope_refused(&control, "momo_session_open", json!({ "message": "x" })).await);
    assert!(control.mem().turn_scopes.contains_key("/s/boss.jsonl"));
    // Its own turn ended so fast that no busy was seen: its idle still ends it, by the token.
    bridge.end_turn();
    runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
    assert_eq!(done(&told, "run-i").await.unwrap()["code"], 0);
    held_until(&control, false).await;
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn memory_upkeep_whose_last_answer_was_lost_is_asked_again_and_ends_without_another_idle() {
    let bridge = Bridge::default();
    // The pauses before each ask again, from 10 ms rather than 500 ms: they still double.
    let tuning = Tuning {
        scope_ask_retry_ms: 10,
        ..Tuning::default()
    };
    let (dir, control, runtime, told) = upkeep_rig_tuned(7_499, &bridge, tuning);
    upkeep(&runtime, "run-q").await.unwrap();
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    // The turn ended, and the tab's answer to the core's question after it is lost twice: the core asks again with a
    // growing pause and finishes, no later idle needed.
    bridge.end_turn();
    bridge.set(|state| state.lose_clears = 2);
    runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
    let mut ended = None;
    for _ in 0..100 {
        ended = told_of(&told, "wakeDone")
            .into_iter()
            .find(|args| args["runId"] == "run-q");
        if ended.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(ended.unwrap()["code"], 0);
    assert!(control.mem().turn_scopes.is_empty());
    assert_eq!(
        scope_actions(&told),
        vec!["start", "clear", "clear", "clear"]
    );
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_stopped_memory_upkeep_keeps_the_chat_held_until_its_aborted_turn_ended() {
    let bridge = Bridge::default();
    let (dir, control, runtime, told) = upkeep_rig(7_495, &bridge);
    upkeep(&runtime, "run-s").await.unwrap();
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    // Stopped: main hears it at once and aborts the turn, which still runs meanwhile.
    let (holder, started, token) = runtime.wake_stop("run-s");
    assert_eq!((holder.as_deref(), started), (Some("boss"), true));
    assert_eq!(token.as_deref(), Some(scope_commands(&told)[0].1.as_str()));
    assert_eq!(done(&told, "run-s").await.unwrap()["code"], 130);
    settle().await;
    assert_eq!(scope_actions(&told), vec!["start", "clear"]);
    assert!(scope_refused(&control, "momo_session_open", json!({ "message": "x" })).await);
    assert!(
        scope_refused(
            &control,
            "momo_item",
            json!({ "action": "done", "item": "1" })
        )
        .await
    );
    // The aborted turn ended: asked again, the tab let go, and so does the core.
    bridge.end_turn();
    runtime.activity(activity(
        ActivityKind::Idle,
        "boss",
        Some(("aborted", None)),
    ));
    held_until(&control, false).await;
    assert_eq!(scope_actions(&told), vec!["start", "clear", "clear"]);
    assert!(control.mem().scope_releases.is_empty());
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn memory_upkeep_whose_idle_came_before_its_agent_end_ends_once_that_end_came_with_no_other_idle()
 {
    let bridge = Bridge::default();
    let (dir, control, runtime, told) = upkeep_rig_tuned(7_440, &bridge, quick_asks());
    upkeep(&runtime, "run-h").await.unwrap();
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    // Stock's idle comes first; the boundary's own `agent_end` has not run, so the tab still holds the token.
    runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
    settle().await;
    assert!(told_of(&told, "wakeDone").is_empty());
    // That `agent_end` comes: no further idle, no tab closed, and the core still ends the run and lets go.
    bridge.end_turn();
    assert_eq!(done_within(&told, "run-h", 3_000).await.unwrap()["code"], 0);
    held_until(&control, false).await;

    // The same after a stop: the release asked at the stop is held, and goes once the aborted turn ended.
    upkeep(&runtime, "run-k").await.unwrap();
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    let (_, _, token) = runtime.wake_stop("run-k");
    assert!(token.is_some());
    settle().await;
    assert!(control.mem().turn_scopes.contains_key("/s/boss.jsonl"));
    bridge.end_turn();
    for _ in 0..300 {
        if control.mem().turn_scopes.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(control.mem().turn_scopes.is_empty());
    assert!(control.mem().scope_releases.is_empty());
    assert!(control.mem().scope_probes.is_empty());
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn memory_upkeep_whose_answers_are_lost_more_than_its_attempts_ends_once_the_tab_answers_again()
 {
    let bridge = Bridge::default();
    let (dir, control, runtime, told) = upkeep_rig_tuned(7_441, &bridge, quick_asks());
    upkeep(&runtime, "run-w").await.unwrap();
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    bridge.end_turn();
    // More lost answers than one question's attempts: that question goes unanswered, and the core asks again later.
    bridge.set(|state| {
        state.lose_clears = super::super::service::turn_scope::SCOPE_ASK_ATTEMPTS as usize + 3
    });
    runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
    assert_eq!(done_within(&told, "run-w", 5_000).await.unwrap()["code"], 0);
    held_until(&control, false).await;
    assert!(
        scope_actions(&told).len()
            > 2 + super::super::service::turn_scope::SCOPE_ASK_ATTEMPTS as usize
    );

    // A stopped run's release lost the same way still goes once the tab answers.
    upkeep(&runtime, "run-v").await.unwrap();
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    runtime.wake_stop("run-v");
    bridge.end_turn();
    bridge.set(|state| {
        state.lose_clears = super::super::service::turn_scope::SCOPE_ASK_ATTEMPTS as usize + 3
    });
    for _ in 0..500 {
        if control.mem().turn_scopes.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(control.mem().turn_scopes.is_empty());
    assert!(control.mem().scope_releases.is_empty());
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn stopping_memory_upkeep_names_its_token_and_a_failed_start_fails_the_run() {
    let bridge = Bridge::default();
    let (dir, control, runtime, told) = upkeep_rig_tuned(7_442, &bridge, quick_asks());
    // Admitted, and stock's prompt settled before the turn started: the run fails, never reported as done.
    upkeep(&runtime, "run-f").await.unwrap();
    bridge.end_turn_with(json!({ "status": "failed", "error": "The model is unavailable" }));
    runtime.activity(activity(ActivityKind::Idle, "boss", None));
    let failed = done_within(&told, "run-f", 3_000).await.unwrap();
    assert_eq!(failed["code"], Value::Null);
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("failed before it started: The model is unavailable"),
        "{failed}"
    );
    held_until(&control, false).await;

    // A stop before the tab said busy: main gets the run's own token even though no turn was seen to start.
    upkeep(&runtime, "run-p").await.unwrap();
    let token = scope_commands(&told)
        .into_iter()
        .rev()
        .find(|(action, _)| action == "start")
        .unwrap()
        .1;
    let (holder, started, stopped) = runtime.wake_stop("run-p");
    assert_eq!(
        (holder.as_deref(), started, stopped.as_deref()),
        (Some("boss"), false, Some(token.as_str()))
    );
    // The bridge's `stop` with that token aborts it; the turn ends as stopped and the hold goes.
    let stop = |token: &str| {
        bridge.tab()(
            "command",
            &json!({ "command": { "type": "agent_turn_scope", "action": "stop", "token": token } }),
        )
        .unwrap()
    };
    assert_eq!(stop(&token)["data"]["stopped"], true);
    bridge.end_turn();
    held_until(&control, false).await;
    // After it ended, a person's turn runs in the same chat: the same stop aborts nothing.
    assert_eq!(stop(&token)["data"]["stopped"], false);
    assert_eq!(
        bridge.0.lock().unwrap().stops,
        vec![(token.clone(), true), (token, false)]
    );
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn memory_upkeep_whose_start_answer_was_lost_still_releases_its_token_and_holds_until_then() {
    let bridge = Bridge::default();
    bridge.set(|state| state.lose_start = true);
    let (dir, control, runtime, told) = upkeep_rig(7_496, &bridge);
    assert!(upkeep(&runtime, "run-t").await.is_err());
    settle().await;
    let sent = scope_commands(&told);
    assert_eq!((sent[1].0.as_str(), &sent[1].1), ("clear", &sent[0].1));
    assert!(told_of(&told, "mail").is_empty());
    assert!(runtime.rt().wakes.is_empty());
    // The tab's turn still runs: the core keeps the chat to reading.
    assert!(scope_refused(&control, "momo_session_open", json!({ "message": "x" })).await);
    bridge.end_turn();
    runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
    held_until(&control, false).await;
    // A closed port forgets every hold, so a later one starts clean.
    bridge.set(|state| state.lose_start = false);
    upkeep(&runtime, "run-u").await.unwrap();
    assert!(control.mem().turn_scopes.contains_key("/s/boss.jsonl"));
    runtime.drop_scopes();
    assert!(control.mem().turn_scopes.is_empty());
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn memory_upkeep_with_no_known_backend_or_enabled_account_never_opens_a_tab() {
    let (dir, file) = upkeep_bots(None);
    let (control, runtime, told) = rig(
        7_515,
        state(vec![]),
        Files {
            bots: Some(file),
            ..with_outbox()
        },
        upkeep_main,
    );
    let error = upkeep(&runtime, "no-account").await.unwrap_err();
    assert!(
        matches!(error, crate::agentctl::service::fail::Fail::Other { code: Some(code), .. } if code == "unsupported_capability")
    );
    assert!(told_of(&told, "reach").is_empty());
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn memory_upkeep_on_a_backend_that_cannot_hold_it_to_reading_is_refused_before_anything_is_sent()
 {
    // Antigravity keeps one ACP session's policy; omp, a direct API, Claude Code and Codex hold a turn to reading.
    for (port, backend, named) in [(
        7_491,
        json!({ "kind": "provider_cli", "provider": "antigravity" }),
        "Antigravity",
    )] {
        let (dir, file) = upkeep_bots(Some(backend));
        let (control, runtime, told) = rig(
            port,
            state(vec![tab("boss", "/s/boss.jsonl")]),
            Files {
                bots: Some(file),
                ..with_outbox()
            },
            upkeep_main,
        );
        let refused = upkeep(&runtime, "run-u").await.unwrap_err();
        let message = refused.message();
        assert!(message.contains("unsupported_capability"), "{message}");
        assert!(message.contains("memory_upkeep"), "{message}");
        assert!(message.contains(named), "{message}");
        assert!(message.contains("omp"), "{message}");
        assert!(
            matches!(&refused, crate::agentctl::service::fail::Fail::Other { code: Some(code), .. } if code == "unsupported_capability")
        );
        settle().await;
        assert!(told_of(&told, "reach").is_empty());
        assert!(told_of(&told, "mail").is_empty());
        assert!(told_of(&told, "command").is_empty());
        assert!(control.host.outbox().unwrap().pending().is_empty());
        assert!(runtime.rt().wakes.is_empty());
        control.host.port().close();
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn memory_upkeep_never_joins_a_turn_its_home_chat_is_in_nor_runs_when_the_tab_refuses_the_scope()
 {
    let (dir, file) = upkeep_bots(None);
    let mut busy = tab("boss", "/s/boss.jsonl");
    busy["busy"] = json!(true);
    let (control, runtime, told) = rig(
        7_492,
        state(vec![busy]),
        Files {
            bots: Some(file.clone()),
            ..with_outbox()
        },
        upkeep_main,
    );
    let refused = upkeep(&runtime, "run-b").await.unwrap_err();
    assert!(
        refused.message().contains("in a turn"),
        "{}",
        refused.message()
    );
    settle().await;
    assert!(told_of(&told, "mail").is_empty());
    assert!(told_of(&told, "command").is_empty());
    assert!(control.host.outbox().unwrap().pending().is_empty());
    assert!(control.mem().turn_scopes.is_empty());
    control.host.port().close();

    // The person's prompt started a turn after the core looked (the tab refuses `start` then), or an older bridge:
    // nothing is delivered, the token is released, and the core lets go once the tab said so.
    let (control, runtime, told) = rig(
        7_493,
        state(vec![tab("boss", "/s/boss.jsonl")]),
        Files {
            bots: Some(file),
            ..with_outbox()
        },
        {
            let bridge = Bridge::default();
            bridge.set(|state| state.refuse = true);
            bridge.tab()
        },
    );
    let refused = upkeep(&runtime, "run-n").await.unwrap_err();
    assert!(
        refused.message().contains("could not be held to reading"),
        "{}",
        refused.message()
    );
    assert!(
        matches!(&refused, crate::agentctl::service::fail::Fail::Other { code: Some(code), .. } if code == "busy")
    );
    held_until(&control, false).await;
    assert_eq!(scope_actions(&told), vec!["start", "clear"]);
    assert!(told_of(&told, "mail").is_empty());
    assert!(control.host.outbox().unwrap().pending().is_empty());
    assert!(runtime.rt().wakes.is_empty());
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

/// #781 review: a chat moved to another account or backend (`promote_local_session`) lives at a new path. The routine
/// run waking it and its recurring `self` routine follow, so a stop still reaches the turn and the next wake-up wakes
/// the chat the person is in, not the one it left.
#[tokio::test]
async fn a_switched_chat_keeps_its_routine_run_and_its_self_routine() {
    let (dir, file) = upkeep_bots(None);
    let stored = json!({ "schedules": [{
        "id": "self-1", "name": "Ada", "prompt": "Check in", "cwd": "/w",
        "frequency": { "kind": "interval", "minutes": 60 }, "model": null, "autoApprove": false,
        "enabled": true, "wakeSession": "/s/boss.jsonl", "createdAt": "2026-11-01T09:00:00.000Z",
    }] });
    let schedules = dir.join("schedules.json");
    let service = crate::schedules::open_for_test(&schedules, &stored);
    let (control, runtime, _told) = rig(
        7_781,
        state(vec![tab("boss", "/s/boss.jsonl")]),
        Files {
            bots: Some(file),
            ..with_outbox()
        },
        wake_main,
    );
    let wake_session = || {
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&schedules).unwrap()).unwrap();
        saved["schedules"][0]["wakeSession"].clone()
    };
    runtime
        .wake("run-m", "/s/boss.jsonl", "Ada", "Check in", 130, None, None)
        .await
        .unwrap();
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    // The chat moved, and another tab holds it now.
    let moved = state(vec![tab("other", "/s/boss-2.jsonl")]);
    crate::ports::apply_state(control.host.port(), 1, &moved.to_string()).unwrap();
    control.promote_local_session("/s/boss.jsonl", "/s/boss-2.jsonl");
    let (holder, started, _) = runtime.wake_stop("run-m");
    assert_eq!((holder.as_deref(), started), (Some("other"), true));
    assert_eq!(wake_session(), "/s/boss-2.jsonl");
    // Moved again before main's state names the new path: the stop still reaches the tab that took the run.
    runtime
        .wake(
            "run-n",
            "/s/boss-2.jsonl",
            "Ada",
            "Check in",
            130,
            None,
            None,
        )
        .await
        .unwrap();
    control.promote_local_session("/s/boss-2.jsonl", "/s/boss-3.jsonl");
    let (holder, _, _) = runtime.wake_stop("run-n");
    assert_eq!(holder.as_deref(), Some("other"));
    assert_eq!(wake_session(), "/s/boss-3.jsonl");
    crate::schedules::close_for_test(&service);
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

/// #781: memory upkeep holds its chat to reading by the chat's session path. When the chat moves to another session
/// file mid-run (an account or runtime switch, `promote_local_session`), the hold moves with the run: the chat at its
/// new path is still held, the old path holds nothing, and the end of the run lets go of it there.
#[tokio::test]
async fn a_switched_chat_keeps_its_memory_upkeep_hold_until_that_run_ends() {
    let bridge = Bridge::default();
    let (dir, control, runtime, told) = upkeep_rig_tuned(7_782, &bridge, quick_asks());
    upkeep(&runtime, "run-s").await.unwrap();
    runtime.activity(activity(ActivityKind::Busy, "boss", None));
    held_until(&control, true).await;
    let moved = state(vec![tab("boss", "/s/boss-2.jsonl")]);
    crate::ports::apply_state(control.host.port(), 1, &moved.to_string()).unwrap();
    control.promote_local_session("/s/boss.jsonl", "/s/boss-2.jsonl");
    {
        let mem = control.mem();
        let paths: Vec<_> = mem.turn_scopes.keys().cloned().collect();
        assert_eq!(paths, ["/s/boss-2.jsonl"]);
        assert_eq!(mem.turn_scopes["/s/boss-2.jsonl"].run, "run-s");
    }
    // The run ends: the tab released its token, and the core's hold at the new path goes with it.
    bridge.end_turn();
    runtime.activity(activity(ActivityKind::Idle, "boss", Some(("stop", None))));
    assert_eq!(done_within(&told, "run-s", 3_000).await.unwrap()["code"], 0);
    for _ in 0..300 {
        if control.mem().turn_scopes.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(control.mem().turn_scopes.is_empty());
    assert!(control.mem().scope_releases.is_empty());

    // A hold whose release still waits for its tab's answer when the chat moves again follows it too, and goes at
    // the path it moved to once the tab answers.
    use super::super::service::turn_scope::{ScopeRelease, ScopedTurn};
    control.mem().turn_scopes.insert(
        "/s/boss-2.jsonl".into(),
        ScopedTurn {
            scope: crate::agent::TurnPermissionScope::MemoryUpkeep,
            bot: "bot-1".into(),
            run: "run-u".into(),
            token: "token-u".into(),
        },
    );
    control.mem().scope_releases.insert(
        "run-u".into(),
        ScopeRelease {
            session_path: "/s/boss-2.jsonl".into(),
            token: "token-u".into(),
            tab_id: Some("boss".into()),
        },
    );
    control.promote_local_session("/s/boss-2.jsonl", "/s/boss-3.jsonl");
    assert_eq!(
        control.mem().scope_releases["run-u"].session_path,
        "/s/boss-3.jsonl"
    );
    let paths: Vec<_> = control.mem().turn_scopes.keys().cloned().collect();
    assert_eq!(paths, ["/s/boss-3.jsonl"]);
    control.scope_released("run-u");
    assert!(control.mem().turn_scopes.is_empty());
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_legacy_bot_connector_runs_but_an_unmarked_timer_still_needs_confirmation() {
    let (dir, file) = upkeep_bots(None);
    // The schedules as an older build saved them, with no routine stamps.
    let schedule = |id: &str, frequency: Value| {
        json!({
            "id": id, "name": "Ada", "prompt": "Answer", "cwd": "/w", "frequency": frequency, "model": null,
            "autoApprove": false, "enabled": true, "wakeSession": "/s/boss.jsonl",
            "createdAt": "2026-11-01T09:00:00.000Z",
        })
    };
    let stored = json!({ "schedules": [
        schedule("linear-1", json!({ "kind": "event", "event": { "source": "linear", "account": "acc-1", "handle": "ada", "from": ["*"] } })),
        schedule("slack-1", json!({ "kind": "event", "event": { "source": "slack", "account": "app-1", "from": ["*"] } })),
        schedule("daily-1", json!({ "kind": "interval", "minutes": 60 })),
    ] });
    let service = crate::schedules::open_for_test(&dir.join("schedules.json"), &stored);
    let (control, runtime, told) = rig(
        7_444,
        state(vec![tab("boss", "/s/boss.jsonl")]),
        Files {
            bots: Some(file),
            ..with_outbox()
        },
        upkeep_main,
    );
    let wake = |run: &'static str, schedule: &'static str| {
        let runtime = runtime.clone();
        async move {
            runtime
                .wake(
                    run,
                    "/s/boss.jsonl",
                    "Ada",
                    "Answer",
                    130,
                    Some(schedule),
                    None,
                )
                .await
        }
    };
    // A connector's ask starts on an event, independent of the clock: an ordinary wake, with no scope.
    wake("run-l", "linear-1").await.unwrap();
    wake("run-s", "slack-1").await.unwrap();
    // An unmarked timer into the same home chat still needs confirmation.
    let refused = wake("run-d", "daily-1").await.unwrap_err();
    assert!(
        matches!(&refused, crate::agentctl::service::fail::Fail::Other { code: Some(code), .. } if code == "unmarked_bot_wake"),
        "{}",
        refused.message()
    );
    settle().await;
    assert_eq!(told_of(&told, "reach").len(), 2);
    assert!(scope_commands(&told).is_empty());
    assert!(control.mem().turn_scopes.is_empty());
    crate::schedules::close_for_test(&service);
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn only_ordinary_wakes_keep_their_normal_permissions() {
    let (dir, file) = upkeep_bots(None);
    let (control, runtime, told) = rig(
        7_443,
        state(vec![tab("boss", "/s/boss.jsonl")]),
        Files {
            bots: Some(file),
            ..with_outbox()
        },
        upkeep_main,
    );
    let normal = WakeRoutine {
        kind: crate::agentctl::service::types::NORMAL_ROUTINE.to_owned(),
        bot: None,
    };
    let wake = |run: &'static str, schedule: &'static str, routine: Option<WakeRoutine>| {
        let runtime = runtime.clone();
        async move {
            runtime
                .wake(
                    run,
                    "/s/boss.jsonl",
                    "Ada: Daily summary",
                    "Summarize the day",
                    130,
                    Some(schedule),
                    routine.as_ref(),
                )
                .await
        }
    };
    wake("run-n", "daily-1", Some(normal)).await.unwrap();
    for kind in ["look_around", "memory_tidy"] {
        let retired = WakeRoutine {
            kind: kind.into(),
            bot: Some("bot-1".into()),
        };
        assert!(wake("run-t", "weekly", Some(retired)).await.is_err());
    }
    settle().await;
    assert_eq!(told_of(&told, "reach").len(), 1);
    assert!(scope_commands(&told).is_empty());
    assert!(control.mem().turn_scopes.is_empty());
    control.host.port().close();
    let _ = std::fs::remove_dir_all(dir);
}

/// A worker whose turn shows no step for half an hour is told to its opener once, as a mail that starts the opener's
/// turn with what to check; a step makes it count as moving again, and its turn's end ends the watch.
#[tokio::test]
async fn a_worker_without_a_step_for_half_an_hour_is_told_to_its_opener_once() {
    use std::sync::atomic::{AtomicU64, Ordering};
    const MIN: u64 = 60_000;
    let t0: u64 = 1_800_000_000_000;
    let clock_ms = Arc::new(AtomicU64::new(t0));
    let read = clock_ms.clone();
    let clock: crate::agentctl::journal::Clock =
        Arc::new(move || read.load(Ordering::Relaxed) as f64);
    let mut kid = tab("kid", "/s/kid.jsonl");
    kid["title"] = json!("#152 zombie fix");
    kid["busy"] = json!(true);
    kid["autoClosable"] = json!(true);
    kid["busySince"] = json!(t0 as f64);
    let mut st = state(vec![tab("boss", "/s/boss.jsonl"), kid]);
    st["parents"] = json!({ "kid": { "callerTabId": "boss" } });
    let (port, lines) = port_for(7_450, st);
    let told = play_main(port.clone(), lines, |method, _| match method {
        "mail" => Ok(json!({ "duplicate": false })),
        other => Err(format!("no {other}")),
    });
    let control = AgentControl::new(
        port,
        Caps::default(),
        &Files::default(),
        Tuning::default(),
        clock,
    )
    .unwrap();
    let runtime = start(
        control.clone(),
        7_450,
        RuntimeConfig {
            sweep_ms: 0,
            ..RuntimeConfig::default()
        },
    );
    let mut busy = activity(ActivityKind::Busy, "kid", None);
    busy.parent = Some("boss".to_owned());
    runtime.activity(busy);

    let at = |minutes: u64| clock_ms.store(t0 + minutes * MIN, Ordering::Relaxed);
    at(29);
    let _ = control.auto_close("boss").await;
    settle().await;
    assert!(told_of(&told, "mail").is_empty(), "29 min is no stall");

    at(31);
    let _ = control.auto_close("boss").await;
    settle().await;
    let mails = told_of(&told, "mail");
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0]["tabId"], "boss");
    assert_eq!(mails[0]["delivery"]["triggerTurn"], true);
    let text = mails[0]["content"].as_str().unwrap();
    assert!(text.contains("from=\"kid\""), "{text}");
    assert!(text.contains("kind=\"blocked\""), "{text}");
    assert!(text.contains("#152 zombie fix"), "{text}");
    assert!(text.contains("no activity for 31 min"), "{text}");
    assert!(text.contains("momo_session_read"), "{text}");
    // Told once per stall.
    at(45);
    let _ = control.auto_close("boss").await;
    settle().await;
    assert_eq!(told_of(&told, "mail").len(), 1);

    // It moved (a tool call): a new silence of half an hour is told again.
    let mut step = activity(ActivityKind::Step, "kid", None);
    step.parent = Some("boss".to_owned());
    runtime.activity(step);
    at(45 + 29);
    let _ = control.auto_close("boss").await;
    settle().await;
    assert_eq!(told_of(&told, "mail").len(), 1);
    at(45 + 30);
    let _ = control.auto_close("boss").await;
    settle().await;
    assert_eq!(told_of(&told, "mail").len(), 2);

    // Its turn ended: nothing is watched.
    runtime.activity(activity(ActivityKind::Idle, "kid", Some(("stop", None))));
    assert!(control.mem().stepped_at.is_empty());
    control.host.port().close();
}

/// Repro (#168): a worker told stalled to its opener, whose turn then ends without `momo_report`, still wakes its
/// opener once with the fallback mail.
#[tokio::test]
async fn a_worker_told_stalled_that_ends_its_turn_silently_still_wakes_its_opener() {
    use std::sync::atomic::{AtomicU64, Ordering};
    const MIN: u64 = 60_000;
    let t0: u64 = 1_800_000_000_000;
    let clock_ms = Arc::new(AtomicU64::new(t0));
    let read = clock_ms.clone();
    let clock: crate::agentctl::journal::Clock =
        Arc::new(move || read.load(Ordering::Relaxed) as f64);
    let mut kid = tab("kid", "/s/kid.jsonl");
    kid["title"] = json!("#157 worker");
    kid["busy"] = json!(true);
    kid["autoClosable"] = json!(true);
    kid["busySince"] = json!(t0 as f64);
    let mut st = state(vec![tab("boss", "/s/boss.jsonl"), kid.clone()]);
    st["parents"] = json!({ "kid": { "callerTabId": "boss" } });
    let (port, lines) = port_for(7_451, st.clone());
    let told = play_main(port.clone(), lines, |method, args| match method {
        "mail" => Ok(json!({ "duplicate": false })),
        "command" => match args["command"]["type"].as_str() {
            Some("get_state") => Ok(json!({
                "success": true,
                "data": { "isStreaming": false, "isSettled": true, "queuedMessageCount": 0 }
            })),
            Some("get_last_assistant_text") => Ok(json!({
                "success": true,
                "data": { "text": "Committed the fix." }
            })),
            _ => Err("no command".to_owned()),
        },
        "landing" => Ok(json!({ "hasWork": true, "landed": false, "clean": true })),
        other => Err(format!("no {other}")),
    });
    let control = AgentControl::new(
        port,
        Caps::default(),
        &Files::default(),
        Tuning::default(),
        clock,
    )
    .unwrap();
    let runtime = start(
        control.clone(),
        7_451,
        RuntimeConfig {
            sweep_ms: 0,
            ..RuntimeConfig::default()
        },
    );
    control.mailbox.seed("kid", 1);
    let mut busy = activity(ActivityKind::Busy, "kid", None);
    busy.parent = Some("boss".to_owned());
    runtime.activity(busy);

    clock_ms.store(t0 + 31 * MIN, Ordering::Relaxed);
    let _ = control.auto_close("boss").await;
    settle().await;
    assert_eq!(told_of(&told, "mail").len(), 1, "the stall is told");

    // Its turn ends without a report.
    clock_ms.store(t0 + 40 * MIN, Ordering::Relaxed);
    kid["busy"] = json!(false);
    kid["lastRun"] = json!({ "id": 1, "stopReason": "stop" });
    st["tabs"][1] = kid;
    crate::ports::apply_state(control.host.port(), 1, &st.to_string()).unwrap();
    let mut idle = activity(ActivityKind::Idle, "kid", Some(("stop", None)));
    idle.parent = Some("boss".to_owned());
    runtime.activity(idle);
    let _ = control.auto_close("boss").await;
    settle().await;
    let _ = control.auto_close("boss").await;
    settle().await;
    let mails = told_of(&told, "mail");
    let fallback: Vec<&Value> = mails
        .iter()
        .filter(|m| {
            m["content"]
                .as_str()
                .unwrap_or("")
                .contains("ended its turn without calling momo_report")
        })
        .collect();
    assert_eq!(fallback.len(), 1, "{mails:?}");
    control.host.port().close();
}

/// #167: a worker silent for half an hour while a tool call still runs (a long `cargo test`) is not told to its opener;
/// once nothing runs and it still shows nothing, it is, once.
#[tokio::test]
async fn a_silent_worker_whose_build_still_runs_is_not_told_but_a_zombie_is() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    const MIN: u64 = 60_000;
    let t0: u64 = 1_800_000_000_000;
    let clock_ms = Arc::new(AtomicU64::new(t0));
    let read = clock_ms.clone();
    let clock: crate::agentctl::journal::Clock =
        Arc::new(move || read.load(Ordering::Relaxed) as f64);
    let mut kid = tab("kid", "/s/kid.jsonl");
    kid["busy"] = json!(true);
    kid["autoClosable"] = json!(true);
    kid["busySince"] = json!(t0 as f64);
    let mut st = state(vec![tab("boss", "/s/boss.jsonl"), kid]);
    st["parents"] = json!({ "kid": { "callerTabId": "boss" } });
    let (port, lines) = port_for(7_452, st);
    let building = Arc::new(AtomicBool::new(true));
    let tool = building.clone();
    let told = play_main(port.clone(), lines, move |method, args| match method {
        "mail" => Ok(json!({ "duplicate": false })),
        "command" if args["command"]["type"] == "get_state" => Ok(json!({
            "success": true,
            "data": if tool.load(Ordering::Relaxed) {
                json!({ "isStreaming": true, "activeTool": { "name": "bash", "arguments": { "command": "cargo test" } } })
            } else {
                json!({ "isStreaming": true })
            },
        })),
        other => Err(format!("no {other}")),
    });
    let control = AgentControl::new(
        port,
        Caps::default(),
        &Files::default(),
        Tuning::default(),
        clock,
    )
    .unwrap();
    let runtime = start(
        control.clone(),
        7_452,
        RuntimeConfig {
            sweep_ms: 0,
            ..RuntimeConfig::default()
        },
    );
    let mut busy = activity(ActivityKind::Busy, "kid", None);
    busy.parent = Some("boss".to_owned());
    runtime.activity(busy);

    let at = |minutes: u64| clock_ms.store(t0 + minutes * MIN, Ordering::Relaxed);
    let mails = || {
        told_of(&told, "mail")
            .into_iter()
            .filter(|mail| {
                mail["content"]
                    .as_str()
                    .unwrap_or("")
                    .contains("no activity for")
            })
            .count()
    };
    at(31);
    let _ = control.auto_close("boss").await;
    settle().await;
    assert_eq!(mails(), 0, "a running build is no stall");
    at(50);
    let _ = control.auto_close("boss").await;
    settle().await;
    assert_eq!(mails(), 0, "a running build is no stall");

    // The tool call is gone, yet no step came: a zombie.
    building.store(false, Ordering::Relaxed);
    at(60);
    let _ = control.auto_close("boss").await;
    settle().await;
    assert_eq!(mails(), 1);
    at(70);
    let _ = control.auto_close("boss").await;
    settle().await;
    assert_eq!(mails(), 1, "told once");
    control.host.port().close();
}
