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

// The queue, its reservations and the service registry are process-wide.
#[tokio::test(start_paused = true)]
async fn explicit_local_opens_share_the_default_reservation() {
    use super::{isolated, rig};
    use crate::agentctl::service::sessions::queue::{
        Admission, clear_for, host_budget, inflight, set_test_budget,
    };
    use crate::agentctl::service::types::OpenOne;

    if !isolated("MOMO_TEST_LOCAL_RESERVATION") {
        return;
    }
    let (control, _) = rig(
        silent_family(json!({})),
        Caps::default(),
        main_of(|_, _| None),
    );
    let state = control.host.state();
    let caller = &state.tabs[0];
    let requests = [None, Some("local"), Some("This Computer"), Some("Desk")].map(|name| OpenOne {
        device: name.map(str::to_owned),
        ..OpenOne::default()
    });
    let admitted = control.admit_opens(caller, &requests);
    for entry in &admitted[..3] {
        assert!(matches!(entry, Admission::Now { slot: Some(_) }));
    }
    assert!(matches!(admitted[3], Admission::Now { slot: None }));
    assert_eq!(inflight(), 3);
    drop(admitted);
    assert_eq!(inflight(), 0);
    let mut full = host_budget();
    full.active = full.code;
    set_test_budget(Some(full));
    let (text, error) = run(
        &control,
        "momo_session_open",
        json!({"device":"local","folder":"/a"}),
    )
    .await;
    assert!(!error && text.contains("Queued"), "{text}");
    clear_for(&control);
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn pressure_holds_six_opens_through_resumes_then_starts_each_once() {
    use super::{isolated, rig, tab};
    use crate::agentctl::resources::HostWorkerBudget;
    use crate::agentctl::service::sessions::queue::{kick, set_test_budget};
    use crate::agentctl::service::{host_worker_load, test_register, test_unregister};
    use momo_checks::heavy::BudgetSnapshot;
    use tokio::time::{Duration, sleep};

    if !isolated("MOMO_TEST_PRESSURE_QUEUE") {
        return;
    }
    let mut state = silent_family(json!({
        "openedBySession":"/s/boss.jsonl", "busy":true, "hidden":true
    }));
    for id in ["second", "third"] {
        state["tabs"].as_array_mut().unwrap().push(tab(
            id,
            json!({
                "openedBySession":"/s/boss.jsonl", "background":true, "status":"asleep"
            }),
        ));
        state["parents"][id] = json!({"callerTabId":"main0001"});
        state["windowOf"][id] = json!("w");
    }
    let (control, asked) = rig(
        state.clone(),
        Caps::default(),
        main_of(|method, args| match method {
            "spawn" => Some(
                json!({"tabId":args["request"]["folder"].as_str().unwrap().trim_start_matches('/')}),
            ),
            "command" => Some(json!({"success":true})),
            "mail" => Some(json!(true)),
            _ => None,
        }),
    );
    let port = control.host.port();
    test_register(port.id(), control.clone());
    let spawns = || {
        let mut names: Vec<_> = asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "spawn")
            .map(|(_, a)| a["request"]["folder"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    };
    let pressure = |critical, warning, free: u64| {
        let budget = HostWorkerBudget::compute(
            BudgetSnapshot {
                jobs: 8,
                available_bytes: free << 30,
                total_bytes: 63 << 30,
                warning,
                critical,
            },
            8,
            host_worker_load(),
        );
        set_test_budget(Some(budget));
        (budget.active, budget.code, budget.free())
    };
    assert_eq!(pressure(true, true, 11), (1, 1, 0));
    let folders = ["/a", "/b", "/c", "/d", "/e", "/f"];
    let mut sessions = folders.map(|folder| json!({"folder":folder}));
    sessions[0]["device"] = json!("local");
    let (text, error) = run(&control, "momo_session_open", json!({"sessions":sessions})).await;
    assert!(!error && text.contains("6 opens wait"), "{text}");
    sleep(Duration::from_secs(4)).await;
    assert!(spawns().is_empty());
    for active in 1..=3 {
        state["tabs"][active]["status"] = json!("running");
        state["tabs"][active]["busy"] = json!(true);
        apply(&control, active as u64, &state);
        assert_eq!(
            pressure(false, true, if active == 1 { 14 } else { 13 }),
            (active, active, 0)
        );
        sleep(Duration::from_secs(4)).await;
        assert!(spawns().is_empty());
    }
    state["tabs"][1]["status"] = json!("exited");
    for i in [2, 3] {
        state["tabs"][i]["status"] = json!("ready");
        state["tabs"][i]["busy"] = json!(false);
    }
    // Provide distinct ready tabs for the fake host's spawn replies.
    for folder in folders {
        let id = folder.trim_start_matches('/');
        state["tabs"]
            .as_array_mut()
            .unwrap()
            .push(tab(id, json!({"sessionPath":format!("/s/{id}.jsonl")})));
        state["windowOf"][id] = json!("w");
    }
    apply(&control, 4, &state);
    assert_eq!(host_worker_load(), 2);
    for id in ["second", "third"] {
        control.mailbox.opened_without_work(id);
    }
    assert_eq!(pressure(false, false, 24), (0, 8, 8));
    // No kick: recovery alone must be sufficient on the next poll.
    sleep(Duration::from_secs(4)).await;
    assert_eq!(spawns(), folders);
    kick();
    sleep(Duration::from_secs(4)).await;
    assert_eq!(spawns(), folders);
    assert_eq!(crate::agentctl::service::sessions::queue::inflight(), 0);
    test_unregister(port.id());
    port.close();
}

#[tokio::test(start_paused = true)]
async fn a_slow_open_holds_only_its_own_slot_while_queued_siblings_start() {
    use super::{Tuning, isolated, play_main_of, port_for, system_clock, tab};
    use crate::agentctl::service::{host_worker_load, test_register, test_unregister};
    use std::time::Duration;
    use tokio::sync::{Semaphore, mpsc};

    if !isolated("MOMO_TEST_BATCH_WORKER_SLOTS") {
        return;
    }
    let mut state = silent_family(json!({}));
    state["tabs"].as_array_mut().unwrap().truncate(1);
    state["parents"] = json!({});
    let (port, lines) = port_for(state.clone());
    let (started, mut setup) = mpsc::unbounded_channel();
    let fast = Arc::new(Semaphore::new(0));
    let slow = Arc::new(Semaphore::new(0));
    let (two, one) = (fast.clone(), slow.clone());
    let host = port.clone();
    let world = Mutex::new(state);
    let _asked = play_main_of(
        port.clone(),
        lines,
        main_of(move |method, args| {
            if method != "spawn" {
                return None;
            }
            let id = args["request"]["folder"]
                .as_str()
                .unwrap()
                .trim_start_matches('/');
            let mut state = world.lock().unwrap();
            state["tabs"].as_array_mut().unwrap().push(tab(
                id,
                json!({
                    "sessionPath": format!("/s/{id}.jsonl"), "openedBySession": "/s/boss.jsonl"
                }),
            ));
            state["parents"][id] = json!({"callerTabId":"main0001"});
            state["windowOf"][id] = json!("w");
            crate::ports::apply_state(
                &host,
                state["tabs"].as_array().unwrap().len() as u64,
                &state.to_string(),
            )
            .unwrap();
            Some(json!({"tabId":id}))
        }),
        move |method, args| {
            if method != "command" || args["command"]["type"] != "agent_control_worker" {
                return None;
            }
            let id = args["tabId"].as_str().unwrap();
            started.send(id.to_owned()).unwrap();
            let gate = if id == "slow" {
                one.clone()
            } else {
                two.clone()
            };
            Some(Box::pin(async move {
                gate.acquire().await.unwrap().forget();
                Ok(json!({"success":true}))
            }))
        },
    );
    let tuning = Tuning {
        worker_budget: Some(3),
        ..Tuning::default()
    };
    let control = AgentControl::new(
        port.clone(),
        Caps::default(),
        &Files::default(),
        tuning,
        system_clock(),
    )
    .unwrap();
    test_register(port.id(), control.clone());
    let batch = run(
        &control,
        "momo_session_open",
        json!({"sessions":[
            {"folder":"/slow"}, {"folder":"/first"}, {"folder":"/second"},
            {"folder":"/next"}, {"folder":"/last"}
        ]}),
    );
    tokio::pin!(batch);
    let exercise = async {
        let mut ids = Vec::new();
        for _ in 0..3 {
            ids.push(setup.recv().await.unwrap());
        }
        ids.sort();
        assert_eq!(ids, ["first", "second", "slow"]);
        assert_eq!(
            host_worker_load(),
            3,
            "a tab and its reservation count once"
        );
        fast.add_permits(2);
        let mut queued = [setup.recv().await.unwrap(), setup.recv().await.unwrap()];
        queued.sort();
        assert_eq!(queued, ["last", "next"]);
        assert_eq!(host_worker_load(), 3);
    };
    tokio::select! {
        result = &mut batch => panic!("the slow open is still pending: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(10), exercise) => result.unwrap(),
    }
    fast.add_permits(2);
    slow.add_permits(1);
    let (text, error) = batch.await;
    assert!(!error, "{text}");
    // Let the queued opens finish on the paused clock.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(host_worker_load(), 0);
    test_unregister(port.id());
    port.close();
}

#[tokio::test]
async fn cancelling_spawn_clears_the_openers_pending_child() {
    let mut state = silent_family(json!({}));
    state["tabs"].as_array_mut().unwrap().truncate(1);
    state["parents"] = json!({});
    let spawned = Arc::new(tokio::sync::Notify::new());
    let signal = spawned.clone();
    let (control, _) = super::rig_away(
        state,
        Caps::default(),
        &Files::default(),
        super::system_clock(),
        main_of(|_, _| None),
        move |method, _| {
            if method != "spawn" {
                return None;
            }
            signal.notify_one();
            Some(Box::pin(std::future::pending()))
        },
    );
    {
        let open = run(&control, "momo_session_open", json!({"folder":"/slow"}));
        tokio::pin!(open);
        tokio::select! {
            result = &mut open => panic!("spawn has not replied: {result:?}"),
            () = spawned.notified() => assert!(!control.dispatches_settled("main0001", false)),
        }
    }
    assert!(control.dispatches_settled("main0001", false));
    control.host.port().close();
}

#[tokio::test]
async fn a_restored_ready_worker_releases_only_the_delivered_dispatch_to_its_opener() {
    use super::{Mails, Scratch, ada, bot_world, retire::World, worktree};

    let root = Scratch::new();
    let (control, asked, bot) = ada(&root, Mails::default(), |method, _| match method {
        "storedMessages" => Some(json!([
            {"role":"user","attribution":"agent","content":"[momo dispatch d1: task]"},
            {"role":"assistant","content":"Complete.\nResult: ok","stopReason":"stop"}
        ])),
        "landing" => Some(json!({"hasWork":true,"landed":false,"clean":true})),
        _ => None,
    })
    .await;
    let mut state = bot_world(&control.bot_named("Ada").unwrap().folder);
    state["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    // report_opener compares alternate spellings only for absolute paths. /s has no drive on Windows.
    let opener = root.0.join("bot.jsonl");
    state["tabs"][1]["sessionPath"] = json!(opener);
    let child = &mut state["tabs"][3];
    child["agentWorker"] = json!(true);
    child["autoClosable"] = json!(true);
    child["openedBySession"] = json!(opener);
    child["worktree"] = worktree("momo/agent/work1");
    child["lastRun"] = json!({"id":1,"stopReason":"stop","reply":"Complete.\nResult: ok"});
    let world = World::new(&control, state);
    let worker = serde_json::from_value(
        json!({"session":"/s/work.jsonl","origin":"opened","openedBySession":opener}),
    )
    .unwrap();
    control.bots().observe_worker(Some(&bot), "work1", worker);
    control.mailbox.seed("work1", 1);
    control.auto_close("bot1").await.unwrap();
    assert!(control.mailbox.dispatch_finished("work1", "bot1"));
    let mails = || mails_to(&asked, "bot1").len();
    let before = mails();

    // Lose the in-memory mailbox as on restart. The unmerged worker stays open.
    control.mailbox.forget("work1");
    world.change(|s| {
        s["tabs"][3]["restored"] = json!(true);
        s["tabs"][3]["lastRun"] = Value::Null;
        for i in [1, 3] {
            s["tabs"][i]["closeTurn"] = json!({"pool":2,"entry":i,"turn":0});
            s["tabs"][i]["sessionGeneration"] = json!(i);
        }
    });
    assert_eq!(control.busy_workers(), ["work1"]);
    control.auto_close("bot1").await.unwrap();
    assert!(control.busy_workers().is_empty());
    assert_eq!(mails(), before, "the receipt must not send another report");

    world.change(|s| s["tabs"][3]["sessionPath"] = json!("/s/other.jsonl"));
    assert_eq!(control.busy_workers(), ["work1"]);
    world.change(|s| {
        s["tabs"][3]["sessionPath"] = json!("/s/work.jsonl");
        s["tabs"][1]["sessionPath"] = json!("/s/other-parent.jsonl");
        s["tabs"][3]["openedBySession"] = json!("/s/other-parent.jsonl");
    });
    control.auto_close("bot1").await.unwrap();
    assert_eq!(control.busy_workers(), ["work1"]);
    world.change(|s| {
        s["tabs"][1]["sessionPath"] = json!(opener);
        s["tabs"][3]["openedBySession"] = json!(opener);
    });
    control.auto_close("bot1").await.unwrap();
    assert!(control.busy_workers().is_empty());
    // The cached receipt must not cover a live turn, a pending approval,
    // a different conversation generation or a turn waiting for Continue.
    for (field, value) in [
        ("busy", json!(true)),
        ("asks", json!([{"id":"a","request":{"method":"confirm"}}])),
        ("resuming", json!(true)),
        ("cutOff", json!("off")),
        ("lastRun", json!({"id":2,"stopReason":"aborted"})),
    ] {
        world.change(|s| s["tabs"][3][field] = value);
        assert_eq!(control.busy_workers(), ["work1"], "{field}");
        world.change(|s| {
            s["tabs"][3].as_object_mut().unwrap().remove(field);
        });
    }
    for i in [1, 3] {
        world.change(|s| s["tabs"][i]["sessionGeneration"] = json!(4));
        assert_eq!(control.busy_workers(), ["work1"]);
        control.auto_close("bot1").await.unwrap();
        assert_eq!(control.busy_workers(), ["work1"], "generation changed");
        world.change(|s| s["tabs"][i]["sessionGeneration"] = json!(i));
        control.auto_close("bot1").await.unwrap();
        assert!(control.busy_workers().is_empty());
    }
    let alias = root.0.join(".").join("bot.jsonl");
    assert_ne!(opener.as_os_str(), alias.as_os_str());
    world.change(|s| s["tabs"][1]["sessionPath"] = json!(alias));
    control.auto_close("bot1").await.unwrap();
    assert!(control.busy_workers().is_empty(), "same local opener");
    assert_eq!(mails(), before);
    control.mailbox.issue("work1", 2);
    assert_eq!(control.busy_workers(), ["work1"]);
    control.host.port().close();
}

#[tokio::test]
async fn a_saved_verdict_without_a_delivery_keeps_the_restored_workers_slot() {
    let state = silent_family(json!({
        "openedBySession": "/s/boss.jsonl", "agentWorker": true,
        "restored": true, "lastRun": null
    }));
    let (control, _) = super::rig(
        state,
        Caps::default(),
        main_of(|method, _| {
            (method == "storedMessages").then(|| {
                json!([
                    {"role":"user","attribution":"agent","content":"[momo dispatch d1: task]"},
                    {"role":"assistant","content":"Complete.\nResult: ok","stopReason":"stop"}
                ])
            })
        }),
    );
    control.auto_close("main0001").await.unwrap();
    assert_eq!(control.busy_workers(), ["kid00001"]);
    control.host.port().close();
}

// #1339: the budget and open queue span bots and regular chats. A restored
// unmerged worker stays open, but its delivered dispatch is no longer work.
#[tokio::test(start_paused = true)]
async fn six_delivered_workers_release_five_queued_opens_once_after_restart() {
    use super::{
        Tuning, isolated, play_main_of, port_for, retire::World, system_clock, tab, worktree,
    };
    use crate::agentctl::service::{host_worker_load, test_register, test_unregister};
    use std::time::Duration;

    if !isolated("MOMO_TEST_RESTORED_WORKER_SLOTS") {
        return;
    }
    const ANSWER: &str = "Complete.\nResult: ok";
    let mut state = silent_family(json!({
        "openedBySession":"/s/boss.jsonl", "agentWorker":true,
        "lastRun":{"id":1,"stopReason":"stop","reply":ANSWER}
    }));
    let template = state["tabs"].as_array_mut().unwrap().pop().unwrap();
    let ids: Vec<_> = (1..=6).map(|i| format!("kid{i:05}")).collect();
    for id in &ids {
        let mut child = template.clone();
        child["tabId"] = json!(id);
        child["sessionPath"] = json!(format!("/s/{id}.jsonl"));
        child["worktree"] = worktree(&format!("momo/agent/{id}"));
        state["tabs"].as_array_mut().unwrap().push(child);
        state["parents"][id] = json!({"callerTabId":"main0001"});
        state["windowOf"][id] = json!("w");
    }
    let (port, lines) = port_for(state.clone());
    let files = Files {
        mail_outbox: Some(JournalFile::default()),
        ..Files::default()
    };
    let tuning = Tuning {
        worker_budget: Some(6),
        ..Tuning::default()
    };
    let control = AgentControl::new(
        port.clone(),
        Caps::default(),
        &files,
        tuning,
        system_clock(),
    )
    .unwrap();
    let world = Arc::new(World::new(&control, state));
    let host = world.clone();
    let asked = play_main_of(
        port.clone(),
        lines,
        main_of(move |method, args| match method {
            "storedMessages" => Some(json!([
                {"role":"user","attribution":"agent","content":"[momo dispatch d1: task]"},
                {"role":"assistant","content":ANSWER,"stopReason":"stop"}
            ])),
            "mail" => Some(json!({"duplicate":false,"journaled":true})),
            "landing" => Some(json!({"hasWork":true,"landed":false,"clean":true})),
            "command" if args["command"]["type"] == "get_last_assistant_text" => {
                Some(json!({"success":true,"data":{"text":ANSWER}}))
            }
            "command" if args["command"]["type"] == "agent_control_worker" => {
                Some(json!({"success":true}))
            }
            "spawn" => {
                let id = args["request"]["folder"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches('/');
                host.change(|s| {
                    let child = tab(
                        id,
                        json!({
                            "sessionPath":format!("/s/{id}.jsonl"),
                            "openedBySession":"/s/boss.jsonl"
                        }),
                    );
                    s["tabs"].as_array_mut().unwrap().push(child);
                    s["parents"][id] = json!({"callerTabId":"main0001"});
                    s["windowOf"][id] = json!("w");
                });
                Some(json!({"tabId":id}))
            }
            _ => None,
        }),
        |_, _| None,
    );
    test_register(port.id(), control.clone());
    for id in &ids {
        control.mailbox.seed(id, 1);
    }
    control.auto_close("main0001").await.unwrap();
    assert_eq!(dones(&asked).len(), 6);
    for id in &ids {
        assert!(control.mailbox.dispatch_finished(id, "main0001"));
        let key = crate::agentctl::service::messages::report_id(&[
            &format!("/s/{id}.jsonl"),
            "/s/boss.jsonl",
            "done",
            "d1",
            ANSWER,
        ]);
        assert!(control.host.outbox().unwrap().delivered_done_id(&key));
    }
    assert_eq!(host_worker_load(), 0);
    for id in &ids {
        control.mailbox.forget(id);
    }
    world.change(|s| {
        for (i, t) in s["tabs"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .skip(1)
            .enumerate()
        {
            // A replacement core can recover a live id and its explicit opener.
            t["restored"] = json!(i != 0);
            if i == 0 {
                t["formerIds"] = json!([ids[i]]);
            }
            t["lastRun"] = Value::Null;
            t["closeTurn"] = json!({"pool":2,"entry":i+1,"turn":0});
        }
    });
    assert_eq!(host_worker_load(), 6);
    let (msg, err) = run(
        &control,
        "momo_session_open",
        json!({"sessions":[
            {"folder":"/a"},{"folder":"/b"},{"folder":"/c"},{"folder":"/d"},{"folder":"/e"}
        ]}),
    )
    .await;
    assert!(!err && msg.contains("5 opens wait"), "{msg}");
    let spawns = || {
        let mut folders: Vec<_> = asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "spawn")
            .map(|(_, a)| a["request"]["folder"].as_str().unwrap().to_owned())
            .collect();
        folders.sort();
        folders
    };
    assert!(spawns().is_empty());
    control.auto_close("main0001").await.unwrap();
    assert!(
        control.busy_workers().iter().all(|id| !ids.contains(id)),
        "{:?}",
        control.busy_workers()
    );
    control.auto_close("main0001").await.unwrap();
    tokio::time::sleep(Duration::from_secs(25 * 60)).await;
    assert_eq!(spawns(), ["/a", "/b", "/c", "/d", "/e"]);
    assert_eq!(dones(&asked).len(), 6, "no repeat reports");
    test_unregister(port.id());
    port.close();
}
