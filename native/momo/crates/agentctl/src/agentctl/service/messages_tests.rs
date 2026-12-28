//! Tests of the message tools against a fake main: what an agent reads back from a send, a report, an answer and a
//! card, and what main is asked or told meanwhile.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::super::host::Caps;
use super::super::tests::{
    Asked, asked_with, message_state as state, message_tab as tab, port_with_id, rig_with_port,
};
use super::super::tuning::Tuning;
use super::super::{AgentControl, Files};

fn rig(
    id: u64,
    state: Value,
    tuning: Tuning,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Asked) {
    rig_with_files(id, state, tuning, &Files::default(), reply)
}

fn rig_with_files(
    id: u64,
    state: Value,
    tuning: Tuning,
    files: &Files,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Asked) {
    rig_with_port(
        port_with_id(id, state, 1 << 20),
        Caps {
            sent_marks: true,
            review_changed: true,
            ..Caps::default()
        },
        files,
        tuning,
        reply,
    )
}

fn main_replies(method: &str, args: &Value) -> Result<Value, String> {
    match method {
        "args.parse" => Ok(json!({ "ok": true, "args": args["args"] })),
        "command" => match args["command"]["type"].as_str() {
            Some("prompt") => Ok(json!({ "success": true })),
            // The bridge takes another session's message to a working session as stock's aside.
            Some("agent_control_aside") => Ok(json!({ "success": true, "data": {} })),
            Some("get_state") => Ok(json!({ "success": true, "data": { "isStreaming": false } })),
            _ => Ok(json!({ "success": false, "error": "no" })),
        },
        "mail" | "answer" | "markAnswered" => Ok(Value::Null),
        other => Err(format!("fake main has no {other}")),
    }
}

#[tokio::test]
async fn a_send_to_an_idle_child_hands_over_a_numbered_dispatch_and_repeats_its_receipt() {
    let tuning = Tuning {
        turn_start_wait_ms: 40,
        ..Tuning::default()
    };
    let (control, asked) = rig(9_301, state(vec![tab("a"), tab("b")]), tuning, main_replies);
    let args = json!({ "session": "b", "message": "do it", "request_id": "r1" });
    let first = control
        .run("a", "momo_session_send", args.clone(), None)
        .await;
    assert!(!first.is_error, "{}", first.text);
    assert_eq!(
        first.text,
        "Sent to \"b\" (saved id 1): accepted; it was idle, but no turn started within 0.04 s: see momo_session_result before sending it again. Dispatch d1: it reports back with momo_report."
    );
    let prompts: Vec<Value> = asked_with(&asked, "command")
        .into_iter()
        .filter(|args| args["command"]["type"] == "prompt")
        .collect();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0]["command"]["streamingBehavior"], "steer");
    assert!(
        prompts[0]["command"]["message"]
            .as_str()
            .unwrap()
            .contains("[momo dispatch d1:")
    );
    let again = control.run("a", "momo_session_send", args, None).await;
    assert_eq!(
        again.text,
        format!(
            "{} (request r1 was already delivered; nothing sent again)",
            first.text
        )
    );
    let to_itself = control
        .run(
            "a",
            "momo_session_send",
            json!({ "session": "a", "message": "x" }),
            None,
        )
        .await;
    // The tool resolves its target first, and that refuses the caller's own session (`#sendTarget`), as the
    // TypeScript did before `#send` could say it.
    assert_eq!(
        to_itself.text,
        "You cannot send to your own session with this tool."
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_native_send_observes_the_running_lane_before_the_pool_announces_busy() {
    let mut child = tab("b");
    child["backend"] = json!({"kind":"provider_cli","provider":"codex"});
    let (control, asked) = rig(9_332, state(vec![tab("a"), child]), Tuning::default(), {
        let running = std::sync::atomic::AtomicBool::new(false);
        move |method, args| {
            if method == "command" && args["tabId"] == "b" {
                match args["command"]["type"].as_str() {
                    Some("prompt") => running.store(true, std::sync::atomic::Ordering::Relaxed),
                    Some("get_state") => {
                        return Ok(json!({"success":true, "data":{
                            "isStreaming": running.load(std::sync::atomic::Ordering::Relaxed)
                        }}));
                    }
                    _ => {}
                }
            }
            main_replies(method, args)
        }
    });
    let sent = control
        .run(
            "a",
            "momo_session_send",
            json!({"session":"b","message":"resume"}),
            None,
        )
        .await;
    assert!(
        !sent.is_error && sent.text.contains("accepted, turn started"),
        "{}",
        sent.text
    );
    assert_eq!(
        asked_with(&asked, "command")
            .iter()
            .filter(|args| args["command"]["type"] == "prompt")
            .count(),
        1
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_send_observes_a_turn_that_ended_before_the_busy_snapshot() {
    let mut child = tab("b");
    child["lastRun"] = json!({"id":7,"stopReason":"stop"});
    let (control, _) = rig(
        9_333,
        state(vec![tab("a"), child.clone()]),
        Tuning {
            turn_start_wait_ms: 0,
            ..Tuning::default()
        },
        main_replies,
    );
    let before = control.host.state().tabs[1].clone();
    assert!(!control.turn_starts("a", &before).await);
    child["lastRun"]["id"] = json!(8);
    let after = state(vec![tab("a"), child]);
    crate::ports::apply_state(control.host.port(), 1, &after.to_string()).unwrap();
    assert!(control.turn_starts("a", &before).await);
    control.host.port().close();
}

#[tokio::test]
async fn a_report_reaches_the_opener_once_and_says_what_to_do_next() {
    let (control, asked) = rig(
        9_302,
        state(vec![tab("a"), tab("b")]),
        Tuning::default(),
        main_replies,
    );
    let args = json!({ "kind": "question", "text": "which one?" });
    let first = control.run("b", "momo_report", args.clone(), None).await;
    assert_eq!(
        first.text,
        "Delivered. Wait for the answer: it comes as a message (between your steps while this turn runs); do not guess the decision meanwhile."
    );
    let mails = asked_with(&asked, "mail");
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0]["tabId"], "a");
    assert!(mails[0]["content"].as_str().unwrap().contains("which one?"));
    let again = control.run("b", "momo_report", args, None).await;
    assert!(
        again.text.starts_with("Report ")
            && again
                .text
                .contains("was already delivered; nothing sent again."),
        "{}",
        again.text
    );
    assert_eq!(asked_with(&asked, "mail").len(), 1);
    // A session nobody opened has no one to report to.
    let alone = control
        .run(
            "a",
            "momo_report",
            json!({ "kind": "done", "text": "x" }),
            None,
        )
        .await;
    assert!(
        alone.is_error
            && alone
                .text
                .starts_with("momo_report goes to the session that opened you")
    );
    control.host.port().close();
}

#[tokio::test]
async fn an_answer_picks_the_option_and_a_tool_approval_needs_the_user_s_leave() {
    let mut card = tab("b");
    card["asks"] = json!([{ "id": "r1", "request": { "id": "r1", "method": "select", "title": "Pick", "options": ["Red", "Blue"] } }]);
    let (control, asked) = rig(
        9_303,
        state(vec![tab("a"), card.clone()]),
        Tuning::default(),
        main_replies,
    );
    let done = control
        .run(
            "a",
            "momo_session_answer",
            json!({ "session": "b", "choice": "blue" }),
            None,
        )
        .await;
    assert_eq!(
        done.text,
        "Answered \"b\": \"Blue\" to \"Pick\". It continues now."
    );
    assert_eq!(asked_with(&asked, "answer")[0]["response"]["value"], "Blue");
    let missing = control
        .run("a", "momo_session_answer", json!({ "session": "b" }), None)
        .await;
    assert_eq!(
        missing.text,
        "No choice given: pass `choice` with one of: \"Red\" | \"Blue\"."
    );
    control.host.port().close();

    let mut approval = tab("b");
    approval["asks"] = json!([{ "id": "r2", "request": { "id": "r2", "method": "select", "title": "Allow tool: bash\nrm", "options": ["Approve", "Deny"] } }]);
    let mut off = state(vec![tab("a"), approval]);
    off["approveEnabled"] = json!(false);
    let (control, _) = rig(9_304, off, Tuning::default(), main_replies);
    let refused = control
        .run(
            "a",
            "momo_session_answer",
            json!({ "session": "b", "approve": true }),
            None,
        )
        .await;
    assert!(
        refused.is_error && refused.text.starts_with("사용자 승인이 필요해요:"),
        "{}",
        refused.text
    );
    let denied = control
        .run(
            "a",
            "momo_session_answer",
            json!({ "session": "b", "approve": false }),
            None,
        )
        .await;
    assert!(!denied.is_error, "{}", denied.text);
    control.host.port().close();
}

#[tokio::test]
async fn a_childs_card_reaches_its_opener_once_and_focus_tells_main() {
    let mut card = tab("b");
    card["asks"] =
        json!([{ "id": "r1", "request": { "id": "r1", "method": "confirm", "title": "Go on?" } }]);
    let (control, asked) = rig(
        9_305,
        state(vec![tab("a"), card]),
        Tuning::default(),
        main_replies,
    );
    control.child_asked("a", "b", "r1").await.unwrap();
    control.child_asked("a", "b", "r1").await.unwrap();
    let mails = asked_with(&asked, "mail");
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0]["tabId"], "a");
    assert_eq!(mails[0]["details"]["kind"], "question");
    let shown = control
        .run("a", "momo_tab_focus", json!({ "session": "b" }), None)
        .await;
    assert_eq!(shown.text, "Showing \"b\" (focus).");
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(asked_with(&asked, "view")[0]["event"]["tabId"], "b");
    control.host.port().close();
}

/// #982: a Full Access Codex worker's forced delete waits on a card. Its opener reads the whole
/// command in the mail and its approval answers this one call.
#[tokio::test]
async fn an_opener_reads_and_approves_its_workers_forced_delete() {
    let command = "Remove-Item -LiteralPath 'C:\\Temp\\old' -Recurse -Force";
    let mut card = tab("b");
    card["asks"] = json!([{ "id": "r1", "request": { "id": "r1", "method": "select",
        "title": format!("Allow tool: command\n{command}"),
        "options": ["Approve", "Approve command for this session", "Deny"] } }]);
    let mut world = state(vec![tab("a"), card]);
    world["approveEnabled"] = json!(true);
    let (control, asked) = rig(9_308, world, Tuning::default(), main_replies);
    control.child_asked("a", "b", "r1").await.unwrap();
    let mails = asked_with(&asked, "mail");
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0]["details"]["kind"], "question");
    assert!(mails[0].to_string().contains("Remove-Item -LiteralPath"));
    let done = control
        .run(
            "a",
            "momo_session_answer",
            json!({ "session": "b", "approve": true }),
            None,
        )
        .await;
    assert!(!done.is_error, "{}", done.text);
    assert_eq!(
        asked_with(&asked, "answer")[0]["response"]["value"],
        "Approve"
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_childs_card_closing_tells_its_opener_how_unless_the_opener_answered_it_or_the_omp_went()
{
    let card = |id: &str| json!([{ "id": id, "request": { "id": id, "method": "confirm", "title": "Go on?" } }]);
    let mut child = tab("b");
    child["asks"] = card("r1");
    let (control, asked) = rig(
        9_306,
        state(vec![tab("a"), child]),
        Tuning::default(),
        main_replies,
    );
    control.child_asked("a", "b", "r1").await.unwrap();
    control.child_ask_closed("a", "b", "r1", Some("Yes")).await;
    control.child_ask_closed("a", "b", "r1", Some("Yes")).await;
    let notes: Vec<Value> = asked_with(&asked, "mail")
        .into_iter()
        .filter(|mail| mail["details"]["kind"] == "note")
        .collect();
    assert_eq!(notes.len(), 1, "once per card");
    assert!(
        notes[0]["content"]
            .as_str()
            .unwrap()
            .contains("answered in its session")
            && notes[0]["content"].as_str().unwrap().contains("\"Yes\""),
        "{}",
        notes[0]
    );
    // A card nobody told the opener of closes quietly.
    control.child_ask_closed("a", "b", "r9", None).await;
    assert_eq!(asked_with(&asked, "mail").len(), 2);
    control.host.port().close();

    // The child's omp went away with the card: no withdrawal is told.
    let mut gone = tab("b");
    gone["asks"] = card("r2");
    let (control, asked) = rig(
        9_307,
        state(vec![tab("a"), gone]),
        Tuning::default(),
        main_replies,
    );
    control.child_asked("a", "b", "r2").await.unwrap();
    let mut down = state(vec![tab("a"), tab("b")]);
    down["tabs"][1]["status"] = json!("restarting");
    crate::ports::apply_state(control.host.port(), 1, &down.to_string()).unwrap();
    control.child_ask_closed("a", "b", "r2", None).await;
    assert_eq!(asked_with(&asked, "mail").len(), 1, "only the question");
    control.host.port().close();
}

fn busy(id: &str) -> Value {
    let mut tab = tab(id);
    tab["busy"] = json!(true);
    tab["busySince"] = json!(1);
    tab
}

/// 13 Nov 2026: a steer to a session inside `momo_session_result {wait: true}` was read 50 minutes later, when the
/// wait ended: stock's host tool call cannot be cut by a steer. The wait now returns when a message reaches it.
#[tokio::test]
async fn a_steer_ends_the_receiver_s_blocking_wait_and_the_receipt_says_so() {
    let (control, asked) = rig(
        9_310,
        state(vec![tab("s"), busy("a"), busy("w")]),
        Tuning::default(),
        main_replies,
    );
    let waiting = {
        let control = control.clone();
        tokio::spawn(async move {
            control
                .run(
                    "a",
                    "momo_session_result",
                    json!({ "session": "w", "wait": true, "timeout_seconds": 60 }),
                    None,
                )
                .await
        })
    };
    while !control.is_blocked("a") {
        tokio::task::yield_now().await;
    }
    let receipt = control
        .run(
            "s",
            "momo_session_send",
            json!({ "session": "a", "message": "read me now" }),
            None,
        )
        .await;
    assert!(
        receipt
            .text
            .contains("inside a blocking momo_session_result wait")
            && receipt.text.contains("returns now"),
        "{}",
        receipt.text
    );
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
        .await
        .expect("the wait never returned")
        .unwrap();
    assert!(result.text.contains("Returned early"), "{}", result.text);
    assert!(!result.text.contains("Still running"), "{}", result.text);
    assert!(!control.is_blocked("a"));
    let asides: Vec<Value> = asked_with(&asked, "command")
        .into_iter()
        .filter(|args| args["command"]["type"] == "agent_control_aside")
        .collect();
    assert_eq!(asides.len(), 1);
    assert!(
        asides[0]["command"]["message"]
            .as_str()
            .unwrap()
            .contains("read me now")
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_report_or_the_person_s_prompt_ends_the_blocking_wait_too() {
    let (control, _asked) = rig(
        9_311,
        state(vec![busy("a"), busy("b"), busy("w")]),
        Tuning::default(),
        main_replies,
    );
    // The state's parents make "a" the opener of "b".
    for wake in 0..2 {
        let waiting = {
            let control = control.clone();
            tokio::spawn(async move {
                control
                    .run(
                        "a",
                        "momo_session_result",
                        json!({ "session": "w", "wait": true, "timeout_seconds": 60 }),
                        None,
                    )
                    .await
            })
        };
        while !control.is_blocked("a") {
            tokio::task::yield_now().await;
        }
        if wake == 0 {
            control
                .run(
                    "b",
                    "momo_report",
                    json!({ "kind": "done", "text": "finished" }),
                    None,
                )
                .await;
        } else {
            let _ = control.person_typed("a");
        }
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .expect("the wait never returned")
            .unwrap();
        assert!(result.text.contains("Returned early"), "{}", result.text);
    }
    control.host.port().close();
}

/// 13 Nov 2026: three default sends to a session waiting for the person's answer closed its question card each time,
/// while the receipt said they would be read after the user answers. Stock's aside leaves the card open; where the
/// receiver's computer does not know it, the message waits as a follow-up, never a steer.
#[tokio::test]
async fn a_message_to_a_session_with_an_open_card_never_closes_it() {
    for aside_known in [true, false] {
        let mut card = busy("c");
        card["asks"] = json!([{ "id": "r1", "request": { "id": "r1", "method": "select", "title": "Which?", "options": ["x", "y"] } }]);
        let (control, asked) = rig(
            9_312 + u64::from(aside_known),
            state(vec![tab("s"), card]),
            Tuning::default(),
            move |method, args| {
                if !aside_known && args["command"]["type"] == "agent_control_aside" {
                    return Ok(
                        json!({ "success": false, "error": "Unknown command: agent_control_aside" }),
                    );
                }
                main_replies(method, args)
            },
        );
        let args = json!({ "session": "c", "message": "an update" });
        let receipt = control.run("s", "momo_session_send", args, None).await;
        let kinds: Vec<Value> = asked_with(&asked, "command")
            .into_iter()
            .filter_map(|args| match args["command"]["type"].as_str() {
                Some("agent_control_aside") => Some(json!("aside")),
                Some("prompt") => Some(args["command"]["streamingBehavior"].clone()),
                _ => None,
            })
            .collect();
        let expected = if aside_known {
            vec![json!("aside")]
        } else {
            vec![json!("aside"), json!("followUp")]
        };
        assert_eq!(kinds, expected, "aside known: {aside_known}");
        assert!(
            receipt.text.contains("that card stays open")
                && receipt.text.contains("after the user has answered")
                && !receipt.text.contains("delivered as steer"),
            "{}",
            receipt.text
        );
        control.host.port().close();
    }
}

/// 18 Nov 2026: the hub's send to a session still starting on another computer never returned, and the person's own
/// messages waited behind that tool call. A send waits for a start only `send_ready_wait_ms`.
#[tokio::test]
async fn a_send_to_a_session_still_starting_returns_within_its_bound() {
    let mut starting = tab("t");
    starting["status"] = json!("starting");
    let tuning = Tuning {
        send_ready_wait_ms: 100,
        ready_poll_ms: 10,
        ..Tuning::default()
    };
    let (control, asked) = rig(9_330, state(vec![tab("s"), starting]), tuning, main_replies);
    let receipt = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        control.run(
            "s",
            "momo_session_send",
            json!({ "session": "t", "message": "when you are up" }),
            None,
        ),
    )
    .await
    .expect("the send waited for the start");
    assert!(receipt.is_error, "{}", receipt.text);
    assert!(receipt.text.contains("still starting"), "{}", receipt.text);
    assert!(
        asked_with(&asked, "command")
            .iter()
            .all(|args| args["tabId"] != "t"),
        "nothing reaches a tab that is not up"
    );
    control.host.port().close();
}

/// A paired host's tab whose `tab.command` timed out on the link (main answers `rpc_delivery_unknown`): the host may
/// have delivered it (19 Nov 2026: the hub got all three copies of one request id after two "nothing was sent").
#[tokio::test]
async fn an_unanswered_send_is_not_confirmed_and_its_resend_answers_from_the_record() {
    let tuning = Tuning {
        turn_start_wait_ms: 40,
        ..Tuning::default()
    };
    let mut remote = tab("b");
    remote["device"] = json!("macbook");
    let (control, asked) = rig(
        9_331,
        state(vec![tab("a"), remote]),
        tuning,
        |method, args| match (method, args["command"]["type"].as_str()) {
            ("command", Some("prompt")) => Ok(json!({
                "success": false,
                "code": "rpc_delivery_unknown",
                "error": "tab.command timed out after 35000 ms",
            })),
            _ => main_replies(method, args),
        },
    );
    let args = json!({ "session": "b", "message": "gate green", "request_id": "main-gate3" });
    let first = control
        .run("a", "momo_session_send", args.clone(), None)
        .await;
    assert!(!first.is_error, "{}", first.text);
    assert!(first.text.contains("not confirmed"), "{}", first.text);
    assert!(!first.text.contains("nothing was sent"), "{}", first.text);
    let again = control.run("a", "momo_session_send", args, None).await;
    assert!(!again.is_error, "{}", again.text);
    assert!(again.text.contains("nothing sent again"), "{}", again.text);
    let prompts = asked_with(&asked, "command")
        .into_iter()
        .filter(|args| args["command"]["type"] == "prompt")
        .count();
    assert_eq!(prompts, 1, "the resend reached the host again");
    control.host.port().close();
}

#[tokio::test]
async fn queued_dispatches_keep_their_bodies_and_fence_only_after_the_worker_reads_them() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("send-outbox.json");
    let files = Files {
        send_outbox: Some(super::super::JournalFile {
            file: Some(file.clone()),
        }),
        ..Files::default()
    };
    let journal = Arc::new(Mutex::new(1));
    let read = journal.clone();
    let (ctl, asked) = rig_with_files(
        9_338,
        state(vec![tab("a"), busy("b")]),
        Tuning::default(),
        &files,
        move |method, args| match (method, args["command"]["type"].as_str()) {
            ("command", Some("get_transcript_page")) => {
                let n = *read.lock().unwrap();
                Ok(
                    json!({"success":true,"data":{"messages":[{"role":"user","content":format!("[momo dispatch d{n}: report]")}]}}),
                )
            }
            ("command", Some("get_state")) => Ok(
                json!({"success":true,"data":{"isStreaming":false,"queuedMessageCount":0,"agentMessagesPending":true}}),
            ),
            ("sentMarks", _) => Ok(json!({"instance":"one","journaled":[]})),
            _ => main_replies(method, args),
        },
    );
    let report = |dispatch: &str, text: &str| {
        ctl.run(
            "b",
            "momo_report",
            json!({"dispatch":dispatch,"kind":"question","text":text}),
            None,
        )
    };
    assert!(report("d1", "which?").await.text.starts_with("Delivered"));
    assert!(ctl.mailbox.state("b", "a").unwrap().waiting);
    for (body, n) in [("the first option", 2), ("also check it", 3)] {
        let sent = ctl
            .run(
                "a",
                "momo_session_send",
                json!({"session":"b","message":body}),
                None,
            )
            .await;
        assert!(
            sent.text.contains(&format!("Dispatch d{n}")),
            "{}",
            sent.text
        );
        assert!(!ctl.mailbox.state("b", "a").unwrap().waiting);
    }
    let restored = crate::agentctl::journal::send_outbox::SendOutbox::new(Some(file));
    let pending = restored.pending();
    assert_eq!(pending.len(), 2);
    let asides: Vec<_> = asked_with(&asked, "command")
        .into_iter()
        .filter(|v| v["command"]["type"] == "agent_control_aside")
        .collect();
    assert_eq!(asides.len(), 2);
    for (i, body) in ["the first option", "also check it"].iter().enumerate() {
        let entry = &pending[i];
        assert_eq!(entry.dispatch, Some(i as i64 + 2));
        assert!(entry.message.contains(body) && entry.message.contains(&entry.mark));
        assert_eq!(asides[i]["command"]["message"], entry.message);
    }
    assert!(
        report("d1", "still reading one")
            .await
            .text
            .starts_with("Delivered")
    );
    assert!(!ctl.mailbox.state("b", "a").unwrap().waiting);
    // Losing the in-memory cursor on restart does not undo the queued answer.
    ctl.mailbox.forget("b");
    assert!(
        report("d1", "before the first sweep")
            .await
            .text
            .starts_with("Delivered")
    );
    assert_eq!(ctl.mailbox.current("b").as_deref(), Some("d3"));
    assert!(!ctl.mailbox.state("b", "a").unwrap().waiting);
    *journal.lock().unwrap() = 2;
    assert!(report("d1", "old").await.text.starts_with("Ignored"));
    assert!(
        report("d2", "now on two")
            .await
            .text
            .starts_with("Delivered")
    );
    *journal.lock().unwrap() = 3;
    assert!(report("d2", "late").await.text.starts_with("Ignored"));
    assert!(
        report("d3", "new question")
            .await
            .text
            .starts_with("Delivered")
    );
    assert!(ctl.mailbox.state("b", "a").unwrap().waiting);
    ctl.host.port().close();
}

#[tokio::test]
async fn restored_native_dispatch_survives_a_long_turn_and_a_retry() {
    for (id, child, command) in [
        (9_345, busy("b"), "agent_control_aside"),
        (9_346, tab("b"), "prompt"),
    ] {
        let (ctl, asked) = restored_native_worker(id, child, false);
        // A previous collision left a low number in the mailbox.
        if command == "prompt" {
            ctl.mailbox.seed("b", 3);
        }
        let send = |request: &str| {
            ctl.run(
                "a",
                "momo_session_send",
                json!({"session":"b","message":format!("task {request}"),"request_id":request}),
                None,
            )
        };
        let first = send("new").await;
        assert!(first.text.contains("Dispatch d22"), "{}", first.text);
        assert!(send("new").await.text.contains("nothing sent again"));
        assert!(send("old").await.text.contains("nothing sent again"));
        let delivered: Vec<_> = asked_with(&asked, "command")
            .into_iter()
            .filter(|v| {
                matches!(
                    v["command"]["type"].as_str(),
                    Some("agent_control_aside" | "prompt")
                )
            })
            .collect();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0]["command"]["type"], command);
        let message = delivered[0]["command"]["message"].as_str().unwrap();
        assert!(message.contains("[momo dispatch d22:"));
        assert!(message.contains("[momo request new]"));
        ctl.host.port().close();
    }
}

fn restored_native_tab(mut child: Value) -> Value {
    child["backend"] = json!({"kind":"provider_cli","provider":"codex"});
    child["sessionPath"] = json!("native-worker");
    child["restored"] = json!(true);
    child
}

fn restored_native_worker(id: u64, child: Value, force_collision: bool) -> (AgentControl, Asked) {
    let backend = crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
    let child = restored_native_tab(child);
    let native = child["sessionPath"].as_str().unwrap();
    let journal = crate::sessions::journal_ref(
        backend,
        &crate::agent::journal::cli_journal_id(backend, native),
    );
    let history: Vec<_> = (1..=21)
        .map(|n| json!({"role":"user","content":format!("[momo dispatch d{n}: report]")}))
        .chain([json!({"role":"user","content":"[momo request old]"})])
        .collect();
    rig_with_files(
        id,
        state(vec![tab("a"), child]),
        Tuning {
            turn_start_wait_ms: 0,
            ..Tuning::default()
        },
        &Files {
            send_outbox: Some(super::super::JournalFile { file: None }),
            ..Files::default()
        },
        move |method, args| match method {
            "command" if args["command"]["type"] == "get_transcript_page" => Ok(json!({
                "success":true,"data":{"messages":[{"role":"assistant","content":"Finished.\nResult: ok","stopReason":"stop"}],"prevCursor":"older"}
            })),
            "storedMessages" if args["session"]["path"] == journal => Ok(json!(history)),
            "storedMessages" => Err("No visible session for this caller.".into()),
            // Exercise the refusal path even once the catalog lookup is fixed.
            "sentMarks" if force_collision => {
                Ok(json!({"instance":"one","journaled":args["marks"]}))
            }
            "sentMarks" => {
                let journaled: Vec<_> = args["marks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|mark| {
                        history.iter().any(|row| {
                            row["content"]
                                .as_str()
                                .unwrap()
                                .contains(mark.as_str().unwrap())
                        })
                    })
                    .collect();
                Ok(json!({"instance":"one","journaled":journaled}))
            }
            "command" if args["command"]["type"] == "get_last_assistant_text" => {
                Ok(json!({"success":true,"data":{"text":"Finished.\nResult: ok"}}))
            }
            "command" if args["command"]["type"] == "get_state" => Ok(
                json!({"success":true,"data":{"isStreaming":false,"isSettled":true,"queuedMessageCount":0}}),
            ),
            _ => main_replies(method, args),
        },
    )
}

#[tokio::test]
async fn restored_native_dispatch_matches_progress_and_automatic_done() {
    let mut child = tab("b");
    child["autoClosable"] = json!(true);
    child["lastRun"] = json!({"id":1,"stopReason":"stop"});
    child["closeTurn"] = json!({"pool":1,"entry":1,"turn":1});
    let (ctl, asked) = restored_native_worker(9_347, child, false);
    let progress = ctl
        .run(
            "b",
            "momo_report",
            json!({"kind":"progress","text":"checking","dispatch":"d21"}),
            None,
        )
        .await;
    assert!(!progress.is_error, "{}", progress.text);
    assert_eq!(
        ctl.mailbox
            .state("b", "a")
            .unwrap()
            .last
            .dispatch
            .as_deref(),
        Some("d21")
    );
    assert_eq!(ctl.mailbox.current("b").as_deref(), Some("d21"));
    // A restart between reports leaves automatic completion to recover independently.
    ctl.mailbox.forget("b");
    ctl.auto_close("a").await.unwrap();
    ctl.auto_close("a").await.unwrap();
    let mails = asked_with(&asked, "mail");
    let done: Vec<_> = mails
        .iter()
        .filter(|m| m["details"]["kind"] == "done")
        .collect();
    assert_eq!(done.len(), 1, "{mails:?}");
    assert_eq!(done[0]["details"]["dispatch"], "d21");
    ctl.host.port().close();
}

#[tokio::test]
async fn a_fourth_refused_send_cannot_report_the_same_finished_turn_again() {
    let (ctl, asked) = restored_native_worker(9_349, busy("b"), true);
    let progress = ctl
        .run(
            "b",
            "momo_report",
            json!({"kind":"progress","text":"checking","dispatch":"d21"}),
            None,
        )
        .await;
    assert!(!progress.is_error, "{}", progress.text);
    for attempt in 1..=4 {
        let refused = ctl
            .run(
                "a",
                "momo_session_send",
                json!({"session":"b","message":format!("follow up {attempt}")}),
                None,
            )
            .await;
        assert!(
            refused.is_error && refused.text.contains("already has this dispatch number"),
            "{}",
            refused.text
        );
        assert!(ctl.send_outbox.as_ref().unwrap().pending().is_empty());
        assert!(!ctl.mailbox.awaiting_receipt("b"));
        if attempt == 3 {
            let mut ended = restored_native_tab(tab("b"));
            ended["autoClosable"] = json!(true);
            ended["lastRun"] = json!({"id":1,"stopReason":"stop"});
            ended["closeTurn"] = json!({"pool":1,"entry":1,"turn":1});
            let idle = state(vec![tab("a"), ended]);
            crate::ports::apply_state(ctl.host.port(), 1, &idle.to_string()).unwrap();
        }
        if attempt >= 3 {
            ctl.auto_close("a").await.unwrap();
        }
    }
    let done: Vec<_> = asked_with(&asked, "mail")
        .into_iter()
        .map(|mail| mail["details"].clone())
        .filter(|details| details["kind"] == "done")
        .collect();
    assert_eq!(done.len(), 1, "{done:?}");
    assert_eq!(done[0]["dispatch"], "d21");
    assert!(done[0]["text"].as_str().unwrap().contains("Finished."));
    assert_eq!(ctl.mailbox.current("b").as_deref(), Some("d21"));
    ctl.host.port().close();
}

#[tokio::test]
async fn a_collision_cannot_advance_the_mailbox_or_defeat_a_request_receipt() {
    let files = Files {
        send_outbox: Some(super::super::JournalFile { file: None }),
        ..Files::default()
    };
    let (ctl, asked) = rig_with_files(
        9_348,
        state(vec![tab("a"), busy("b")]),
        Tuning::default(),
        &files,
        |method, args| match method {
            "sentMarks" => Ok(json!({"instance":"one","journaled":args["marks"]})),
            _ => main_replies(method, args),
        },
    );
    for _ in 0..3 {
        let refused = ctl
            .run(
                "a",
                "momo_session_send",
                json!({"session":"b","message":"next"}),
                None,
            )
            .await;
        assert!(refused.text.contains("already has this dispatch number"));
    }
    assert!(!ctl.mailbox.knows("b"));
    let receipt = ctl
        .run(
            "a",
            "momo_session_send",
            json!({"session":"b","message":"retry","request_id":"old"}),
            None,
        )
        .await;
    assert!(
        receipt.text.contains("nothing sent again"),
        "{}",
        receipt.text
    );
    assert!(ctl.send_outbox.as_ref().unwrap().pending().is_empty());
    assert!(asked_with(&asked, "command").iter().all(|v| !matches!(
        v["command"]["type"].as_str(),
        Some("agent_control_aside" | "prompt")
    )));
    ctl.host.port().close();
}

#[tokio::test]
async fn an_old_dispatch_outside_the_live_page_cannot_settle_a_new_message() {
    let files = Files {
        send_outbox: Some(super::super::JournalFile { file: None }),
        ..Files::default()
    };
    let (ctl, _) = rig_with_files(
        9_341,
        state(vec![tab("a"), busy("b")]),
        Tuning::default(),
        &files,
        |method, args| match method {
            "storedMessages" => Ok(json!([{"role":"user","content":"[momo dispatch d5: report]"}])),
            "sentMarks" => Ok(json!({"instance":"one","journaled":[]})),
            _ => main_replies(method, args),
        },
    );
    let sent = ctl
        .run(
            "a",
            "momo_session_send",
            json!({"session":"b","message":"new instruction"}),
            None,
        )
        .await;
    assert!(sent.text.contains("Dispatch d6"), "{}", sent.text);
    let pending = ctl.send_outbox.as_ref().unwrap().pending();
    assert_eq!(pending[0].dispatch, Some(6));
    assert!(pending[0].message.contains("new instruction"));
    ctl.host.port().close();
}

#[tokio::test]
async fn a_failed_save_or_refused_send_never_advances_dispatch_or_clears_a_blocker() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("invalid");
    std::fs::write(&parent, "not a folder").unwrap();
    let files = Files {
        send_outbox: Some(super::super::JournalFile {
            file: Some(parent.join("outbox")),
        }),
        ..Files::default()
    };
    let (ctl, asked) = rig_with_files(
        9_339,
        state(vec![tab("a"), tab("b")]),
        Tuning::default(),
        &files,
        |method, args| match (method, args["command"]["type"].as_str()) {
            ("command", Some("prompt")) => Ok(json!({"success":false,"error":"refused"})),
            ("sentMarks", _) => Ok(json!({"instance":"one","journaled":[]})),
            _ => main_replies(method, args),
        },
    );
    ctl.mailbox.seed("b", 1);
    assert!(
        !ctl.run(
            "b",
            "momo_report",
            json!({"kind":"blocked","dispatch":"d1","text":"need help"}),
            None
        )
        .await
        .is_error
    );
    for n in 0..2 {
        if n == 1 {
            std::fs::remove_file(&parent).unwrap();
        }
        let sent = ctl
            .run(
                "a",
                "momo_session_send",
                json!({"session":"b","message":"answer"}),
                None,
            )
            .await;
        assert!(sent.is_error, "{}", sent.text);
        assert_eq!(ctl.mailbox.current("b").as_deref(), Some("d1"));
        assert!(ctl.mailbox.state("b", "a").unwrap().waiting);
        assert!(ctl.send_outbox.as_ref().unwrap().pending().is_empty());
        assert_eq!(
            asked_with(&asked, "command")
                .iter()
                .filter(|v| v["command"]["type"] == "prompt")
                .count(),
            n
        );
    }
    ctl.host.port().close();
}

#[tokio::test]
async fn resuming_or_stopping_retires_a_wait_even_after_the_child_goes_idle() {
    let (ctl, _) = rig(
        9_340,
        state(vec![tab("a"), busy("b")]),
        Tuning::default(),
        main_replies,
    );
    for (seq, kind) in [(1, "blocked"), (2, "question")] {
        let sent = ctl
            .run("b", "momo_report", json!({"kind":kind,"text":kind}), None)
            .await;
        assert!(!sent.is_error, "{}", sent.text);
        assert!(ctl.mailbox.state("b", "a").unwrap().waiting);
        let mut resumed = busy("b");
        resumed["busySince"] = json!(seq + 1);
        crate::ports::apply_state(
            ctl.host.port(),
            seq * 2,
            &state(vec![tab("a"), resumed]).to_string(),
        )
        .unwrap();
        ctl.child_resumed("b", "a", seq == 2);
        crate::ports::apply_state(
            ctl.host.port(),
            seq * 2 + 1,
            &state(vec![tab("a"), tab("b")]).to_string(),
        )
        .unwrap();
        let snapshot = ctl.host.state();
        assert!(
            !ctl.report_fields(&snapshot, &snapshot.tabs[1])
                .contains_key("waiting")
        );
        assert!(!ctl.mailbox.state("b", "a").unwrap().waiting);
    }
    ctl.host.port().close();
}

#[tokio::test]
async fn a_delayed_review_cannot_revive_a_done_resumed_or_released_child_wait() {
    for (i, action) in ["ok", "problem", "send", "prompt", "release"]
        .into_iter()
        .enumerate()
    {
        let (ctl, _) = rig(
            9_350 + i as u64,
            state(vec![tab("a"), busy("b")]),
            Tuning::default(),
            main_replies,
        );
        ctl.mailbox.seed("b", 1);
        let sent = ctl
            .run(
                "b",
                "momo_report",
                json!({"kind":"blocked","text":"Which target?","dispatch":"d1"}),
                None,
            )
            .await;
        assert!(!sent.is_error, "{}", sent.text);
        let mut delayed = ctl.review("a").await.unwrap();
        assert_eq!(delayed["items"][0]["waiting"], true);
        let mut next = vec![tab("a"), tab("b")];
        match action {
            "release" => {
                next.pop();
                ctl.released("b", None);
            }
            "send" => {
                let sent = ctl
                    .run(
                        "a",
                        "momo_session_send",
                        json!({"session":"b","message":"dev"}),
                        None,
                    )
                    .await;
                assert!(!sent.is_error, "{}", sent.text);
            }
            "prompt" => {
                next[1] = busy("b");
                next[1]["busySince"] = json!(2);
            }
            _ => {
                let done = ctl
                    .run(
                        "b",
                        "momo_report",
                        json!({"kind":"done","text":format!("Result: {action}"),"dispatch":"d1"}),
                        None,
                    )
                    .await;
                assert!(!done.is_error, "{}", done.text);
            }
        }
        crate::ports::apply_state(ctl.host.port(), 1, &state(next).to_string()).unwrap();
        ctl.refresh_review_waits("a", &mut delayed);
        assert!(
            delayed["items"][0].get("waiting").is_none(),
            "{action}: {delayed}"
        );
        if action == "release" {
            assert_eq!(delayed["items"], json!([]));
        }
        ctl.host.port().close();
    }
}

/// F22: a message is for the session its sender named. When the tab goes on in another session while the send is under
/// way (its journal is read, its draft waited for), every later step still names the first one, main refuses it, and the
/// sender hears that nothing arrived.
#[tokio::test]
async fn a_send_never_reaches_a_session_that_took_the_tab_meanwhile() {
    for (id, busy, at) in [
        (9_410, false, "get_transcript_page"),
        (9_411, true, "get_transcript_page"),
        (9_412, true, "agent_control_aside"),
    ] {
        let mut child = tab("b");
        child["busy"] = json!(busy);
        let port = port_with_id(id, state(vec![tab("a"), child]), 1 << 20);
        let live = port.0.clone();
        let (control, asked) = rig_with_port(
            port,
            Caps {
                sent_marks: true,
                review_changed: true,
                ..Caps::default()
            },
            &Files::default(),
            Tuning {
                turn_start_wait_ms: 40,
                ..Tuning::default()
            },
            {
                let moved = std::sync::atomic::AtomicBool::new(false);
                move |method, args| {
                    use std::sync::atomic::Ordering::Relaxed;
                    let kind = args["command"]["type"].as_str().unwrap_or(method);
                    if args["tabId"] == "b" && kind == at && !moved.swap(true, Relaxed) {
                        let mut other = tab("b");
                        other["busy"] = json!(busy);
                        other["sessionPath"] = json!("/s/other_2.jsonl");
                        let after = state(vec![tab("a"), other]);
                        crate::ports::apply_state(&live, 10, &after.to_string()).unwrap();
                    }
                    // As main does: a step that names the session the tab left is refused.
                    if args["tabId"] == "b"
                        && moved.load(Relaxed)
                        && args["expected"]["sessionPath"] == "/s/b_1.jsonl"
                    {
                        return Err("[target_changed] The tab went on in another session.".into());
                    }
                    main_replies(method, args)
                }
            },
        );
        let sent = control
            .run(
                "a",
                "momo_session_send",
                json!({ "session": "b", "message": "only for b_1" }),
                None,
            )
            .await;
        assert!(sent.is_error, "{at}: {}", sent.text);
        for (_, args) in asked.lock().unwrap().iter().filter(|(method, args)| {
            args["tabId"] == "b" && matches!(method.as_str(), "command" | "sentMarks")
        }) {
            assert_eq!(
                args["expected"]["sessionPath"], "/s/b_1.jsonl",
                "{at}: {args}"
            );
        }
        control.host.port().close();
    }
}

/// F22: a report kept for a session is handed to the tab holding it, naming that session.
#[tokio::test]
async fn a_report_names_the_session_it_is_kept_for() {
    let (control, asked) = rig_with_files(
        9_413,
        state(vec![tab("a"), tab("b")]),
        Tuning::default(),
        &Files {
            mail_outbox: Some(super::super::JournalFile { file: None }),
            ..Files::default()
        },
        main_replies,
    );
    let sent = control
        .run(
            "b",
            "momo_report",
            json!({ "kind": "question", "text": "which one?" }),
            None,
        )
        .await;
    assert!(!sent.is_error, "{}", sent.text);
    let mails = asked_with(&asked, "mail");
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0]["expected"]["sessionPath"], "/s/a_1.jsonl");
    control.host.port().close();
}

/// F22: the receiver goes on in another session while a report is on its way. Main refuses it, the report stays kept, no
/// pass gives it to the session that took the tab, and the tab that opens the right session gets it exactly once.
#[tokio::test]
async fn a_report_refused_for_a_changed_session_is_kept_and_reaches_the_right_one_once() {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    let with_path = |id: &str, path: &str| {
        let mut tab = tab(id);
        tab["sessionPath"] = json!(path);
        tab
    };
    let port = port_with_id(9_414, state(vec![tab("a"), tab("b")]), 1 << 20);
    let live = port.0.clone();
    let taken = state(vec![with_path("a", "/s/other_2.jsonl"), tab("b")]);
    let after = taken.to_string();
    let arrived = Arc::new(Mutex::new(Vec::<Value>::new()));
    let journal = arrived.clone();
    let moved = AtomicBool::new(false);
    let (control, asked) = rig_with_port(
        port,
        Caps {
            sent_marks: true,
            review_changed: true,
            ..Caps::default()
        },
        &Files {
            mail_outbox: Some(super::super::JournalFile { file: None }),
            ..Files::default()
        },
        Tuning::default(),
        move |method, args| {
            if method != "mail" {
                return main_replies(method, args);
            }
            if !moved.swap(true, Relaxed) {
                crate::ports::apply_state(&live, 10, &after).unwrap();
            }
            // As main does: the tab holds another session than the one the report names.
            if args["tabId"] == "a" {
                assert_eq!(args["expected"]["sessionPath"], "/s/a_1.jsonl");
                return Err("[target_changed] The tab went on in another session.".into());
            }
            let mut arrived = journal.lock().unwrap();
            let again = arrived
                .iter()
                .any(|mail| mail["details"]["id"] == args["details"]["id"]);
            if !again {
                arrived.push(args.clone());
            }
            Ok(json!({ "duplicate": again, "journaled": again }))
        },
    );
    let args = json!({ "kind": "question", "text": "which one?" });
    let sent = control.run("b", "momo_report", args, None).await;
    // The reporter hears of it, though the report itself waits for its session.
    assert!(
        sent.is_error && sent.text.contains("target_changed"),
        "{}",
        sent.text
    );
    let mails = || asked_with(&asked, "mail");
    assert_eq!(mails().len(), 1);
    let kept = control.host.outbox().unwrap().pending();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].session_path, "/s/a_1.jsonl");
    // Nobody holds its session: a pass leaves the one that took the tab alone.
    control.redeliver_mail_now().await;
    assert_eq!(mails().len(), 1);
    assert!(arrived.lock().unwrap().is_empty());

    let mut back = taken;
    back["tabs"]
        .as_array_mut()
        .unwrap()
        .push(with_path("a2", "/s/a_1.jsonl"));
    back["windowOf"]["a2"] = json!("w");
    crate::ports::apply_state(control.host.port(), 11, &back.to_string()).unwrap();
    for _ in 0..3 {
        control.redeliver_mail_now().await;
    }
    assert!(control.host.outbox().unwrap().pending().is_empty());
    let arrived = arrived.lock().unwrap();
    assert_eq!(arrived.len(), 1);
    assert_eq!(arrived[0]["tabId"], "a2");
    assert_eq!(arrived[0]["expected"]["sessionPath"], "/s/a_1.jsonl");
    assert!(
        arrived[0]["content"]
            .as_str()
            .unwrap()
            .contains("which one?")
    );
    // The first delivery and the one that found it journaled; settled, no pass sends it again.
    assert_eq!(mails().len(), 3);
    control.host.port().close();
}
