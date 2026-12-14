//! #626: a worker asks its opener (`d1`); the opener answers twice while the worker still works (`d2`, `d3` wait as
//! asides); the worker ends `d1` blocked and finishes `d2`/`d3` with `Result: ok`. The opener hears one `done` for
//! `d3`, with the final answer, and the worker holds no worker slot once it idles.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::super::super::host::Caps;
use super::super::super::tests::Asked;
use super::super::super::{AgentControl, Files, JournalFile};
use super::{facts, mails_to, main_of, rig_files, run, silent_family};
use crate::agentctl::journal::items::{ItemRecord, ItemWork};

/// What the worker's omp (or lane) answers.
#[derive(Default)]
struct Kid {
    busy: bool,
    /// `agentMessagesPending`: a lane of another backend holds messages for its next turn, or starts that turn.
    pending: bool,
    journal: Vec<Value>,
    /// Asides handed to it and not yet read.
    asides: Vec<String>,
    answer: String,
    /// Deliveries to the opener that fail before one goes through.
    mail_failures: u32,
}

impl Kid {
    fn read_asides(&mut self) {
        for aside in std::mem::take(&mut self.asides) {
            self.journal
                .push(json!({ "role": "user", "attribution": "agent", "content": aside }));
        }
    }

    fn answers(&mut self, text: &str) {
        self.answer = text.to_owned();
        self.journal.push(json!({
            "role": "assistant",
            "content": [{ "type": "text", "text": text }],
            "stopReason": "stop"
        }));
    }
}

/// Main's state with the worker busy, or idle on ended turn `turn`.
fn world(kid: &Kid, turn: Option<u64>, item: bool) -> Value {
    let mut state = silent_family(json!({
        "busy": kid.busy,
        "busySince": if kid.busy { json!(10) } else { Value::Null },
        "lastRun": turn.map_or(Value::Null, |id| json!({ "id": id, "stopReason": "stop", "reply": kid.answer })),
        "closeTurn": turn.map_or(Value::Null, |id| json!({ "pool": 1, "entry": 1, "turn": id })),
        "openedBySession": "/s/boss.jsonl",
        "agentOpened": true,
    }));
    if item {
        state["tabs"][1]["worktree"] = Value::Null;
    }
    state
}

fn apply(control: &AgentControl, version: u64, state: &Value) {
    crate::ports::apply_state(control.host.port(), version, &state.to_string()).unwrap();
}

fn family(item: bool) -> (AgentControl, Asked, Arc<Mutex<Kid>>) {
    let kid = Arc::new(Mutex::new(Kid {
        busy: true,
        journal: vec![json!({
            "role": "user",
            "attribution": "agent",
            "content": "<momo-agent-message from=\"Boss\">\nFix it\n\n[momo dispatch d1: report with momo_report, dispatch \"d1\"]\n</momo-agent-message>"
        })],
        ..Kid::default()
    }));
    let dir = tempfile::tempdir().unwrap();
    let files = Files {
        send_outbox: Some(JournalFile {
            file: Some(dir.keep().join("send-outbox.json")),
        }),
        ..Files::default()
    };
    let seen = kid.clone();
    let (control, asked) = rig_files(
        world(&kid.lock().unwrap(), None, item),
        Caps {
            sent_marks: true,
            review_changed: true,
            ..Caps::default()
        },
        &files,
        move |method, args| {
            let mut kid = seen.lock().unwrap();
            match (method, args["command"]["type"].as_str()) {
                ("mail", _) if args["tabId"] == "main0001" && kid.mail_failures > 0 => {
                    kid.mail_failures -= 1;
                    return Err("the opener's omp did not take it".to_owned());
                }
                ("sentMarks", _) => {
                    let journaled: Vec<Value> = args["marks"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|mark| {
                            kid.journal.iter().any(|message| {
                                message["content"]
                                    .as_str()
                                    .zip(mark.as_str())
                                    .is_some_and(|(text, mark)| text.contains(mark))
                            })
                        })
                        .cloned()
                        .collect();
                    return Ok(json!({ "instance": "one", "journaled": journaled }));
                }
                _ => {}
            }
            let kid_command = method == "command" && args["tabId"] == "kid00001";
            let reply = match args["command"]["type"].as_str() {
                Some("get_state") if kid_command => Some(json!({
                    "success": true,
                    "data": {
                        "isStreaming": kid.busy,
                        "isSettled": true,
                        "queuedMessageCount": 0,
                        "agentMessagesPending": kid.pending,
                    }
                })),
                Some("get_last_assistant_text") if kid_command => {
                    Some(json!({ "success": true, "data": { "text": kid.answer } }))
                }
                Some("get_transcript_page") if kid_command => Some(json!({
                    "success": true,
                    "data": { "totalMessages": kid.journal.len(), "messages": kid.journal }
                })),
                Some("agent_control_aside") if kid_command => {
                    let message = args["command"]["message"].as_str().unwrap().to_owned();
                    kid.asides.push(message);
                    Some(json!({ "success": true, "data": { "queued": kid.asides.len() } }))
                }
                Some("prompt") if kid_command => Some(json!({ "success": true })),
                _ => None,
            };
            drop(kid);
            main_of(move |method, _| match method {
                "landing" => Some(json!({ "hasWork": true, "landed": false, "clean": true })),
                "branchFacts" => Some(facts("omp/agent/kid", 0)),
                "mail" => Some(json!(true)),
                _ => reply.clone(),
            })(method, args)
        },
    );
    (control, asked, kid)
}

/// The worker asks on `d1`; its opener answers twice while it works; it ends `d1` blocked.
async fn ask_answer_twice_and_block(control: &AgentControl) {
    let asked = report(control, "question", "d1", "Which branch?").await;
    assert!(asked.starts_with("Delivered"), "{asked}");
    for body in ["Use the release branch.", "Also run the e2e suite."] {
        let (sent, is_error) = run(
            control,
            "momo_session_send",
            json!({ "session": "kid00001", "message": body }),
        )
        .await;
        assert!(!is_error, "{sent}");
    }
    assert_eq!(control.mailbox.current("kid00001").as_deref(), Some("d3"));
    let blocked = report(control, "blocked", "d1", "Waiting on the branch name.").await;
    assert!(blocked.starts_with("Delivered"), "{blocked}");
}

async fn report(control: &AgentControl, kind: &str, dispatch: &str, text: &str) -> String {
    control
        .run(
            "kid00001",
            "momo_report",
            json!({ "kind": kind, "text": text, "dispatch": dispatch }),
            None,
        )
        .await
        .text
}

/// One pass of the runtime's timer: the send outbox's sweep, then the opener's auto-close pass.
async fn pass(control: &AgentControl) {
    control.redeliver_sends().await.unwrap();
    let _ = control.auto_close("main0001").await;
    let _ = control.auto_close("main0001").await;
}

fn dones(asked: &Asked) -> Vec<String> {
    mails_to(asked, "main0001")
        .into_iter()
        .filter(|mail| mail["details"]["kind"] == "done")
        .filter_map(|mail| mail["content"].as_str().map(str::to_owned))
        .collect()
}

const FINAL: &str = "Committed the fix on the release branch; e2e passes.\nResult: ok";

#[tokio::test]
async fn queued_answers_after_a_question_end_in_one_done_for_the_latest_dispatch_and_free_the_slot()
{
    // How the worker ends d2/d3: silently with its verdict (Momo reports for it), or with its own report on the
    // latest dispatch, or on an older one (refused as stale; Momo reports for it).
    for explicit in [None, Some("d3"), Some("d2")] {
        // omp reads both answers at its next step in the same turn; another backend's lane hands them over together
        // as its next turn once this one ends, journaled before its backend starts that turn.
        for lane in [false, true] {
            let case = format!("lane {lane}, report {explicit:?}");
            let (control, asked, kid) = family(false);
            ask_answer_twice_and_block(&control).await;
            let mut turn = 1;
            let mut version = 1;
            if lane {
                {
                    let mut kid = kid.lock().unwrap();
                    kid.answers("Blocked: waiting on the branch name.");
                    kid.busy = false;
                    kid.pending = true;
                    kid.read_asides();
                    apply(&control, version, &world(&kid, Some(turn), false));
                }
                version += 1;
                pass(&control).await;
                assert_eq!(
                    dones(&asked),
                    Vec::<String>::new(),
                    "{case}: the turn that ended before the answers ran is no answer to d3"
                );
                assert_eq!(control.busy_workers(), ["kid00001"], "{case}");
                let mut kid = kid.lock().unwrap();
                kid.busy = true;
                kid.pending = false;
                apply(&control, version, &world(&kid, None, false));
                version += 1;
                turn += 1;
            } else {
                kid.lock().unwrap().read_asides();
            }
            if let Some(dispatch) = explicit {
                let told = report(&control, "done", dispatch, FINAL).await;
                let stale = dispatch != "d3";
                assert_eq!(told.starts_with("Ignored"), stale, "{case}: {told}");
            }
            {
                let mut kid = kid.lock().unwrap();
                kid.answers(FINAL);
                kid.busy = false;
                apply(&control, version, &world(&kid, Some(turn), false));
            }
            pass(&control).await;
            pass(&control).await;
            let dones = dones(&asked);
            assert_eq!(dones.len(), 1, "{case}: {dones:#?}");
            assert!(
                dones[0].contains("dispatch=\"d3\"") && dones[0].contains("e2e passes"),
                "{case}: {}",
                dones[0]
            );
            assert!(
                !dones[0].contains("Result: problem"),
                "{case}: {}",
                dones[0]
            );
            assert!(control.dispatches_settled("kid00001", true), "{case}");
            assert_eq!(control.busy_workers(), Vec::<String>::new(), "{case}");
            control.host.port().close();
        }
    }
}

#[tokio::test]
async fn an_item_worker_s_done_that_failed_to_arrive_is_sent_again_and_frees_its_slot() {
    let (control, asked, kid) = family(true);
    let work: ItemWork = serde_json::from_value(json!({
        "generation": 1, "requestedBy": "/s/boss.jsonl", "acceptedTab": "kid00001",
        "session": "/s/kid.jsonl", "effectKey": "effect-kid"
    }))
    .unwrap();
    control
        .items()
        .add(ItemRecord {
            id: "item-101".into(),
            bot: "bot-ada".into(),
            title: "Fix it".into(),
            status: "working".into(),
            work: Some(work),
            ..ItemRecord::default()
        })
        .unwrap();
    ask_answer_twice_and_block(&control).await;
    {
        let mut kid = kid.lock().unwrap();
        kid.read_asides();
        kid.answers(FINAL);
        kid.busy = false;
        // Its done report's first delivery fails (the opener's omp busy restarting, say).
        kid.mail_failures = 1;
        apply(&control, 1, &world(&kid, Some(1), true));
    }
    assert_eq!(
        control.worker_item_finished(&control.host.state().tabs[1]),
        Some(false)
    );
    pass(&control).await;
    pass(&control).await;
    let dones = dones(&asked);
    assert!(
        dones
            .iter()
            .all(|done| done.contains("dispatch=\"d3\"") && done.contains("e2e passes")),
        "{dones:#?}"
    );
    assert!(!dones.is_empty());
    assert!(control.dispatches_settled("kid00001", true));
    assert_eq!(control.busy_workers(), Vec::<String>::new());
    control.host.port().close();
}
