//! A relaunch continuation whose tries fail, driven through the hub as main drives it: an owner whose answers are ready
//! at once (every task runs up to its next question inside the call that started it), one tab, and the timers the
//! machine sets fired by the test.

use std::cell::RefCell;
use std::collections::HashSet;

use serde_json::{Value, json};

use crate::hub::{self, LocalFuture, Outcome};
use crate::resume::RESUME_KIND;
use crate::server::Fault;

const TAB: &str = "tab-1";
const SESSION: &str = "/work/session.jsonl";

/// The tab's omp as the pool shows it, and everything the machine told main.
#[derive(Default)]
struct World {
    status: String,
    /// The tab has no account to run on: only the person can bring its omp up.
    needs_account: bool,
    /// Whether the omp answers commands (else the tab has no omp connection).
    answers: bool,
    /// The tab's moves to another session or branch.
    touched: i64,
    last_run: Option<Value>,
    finish_during_command: Option<Value>,
    restarts: u32,
    commands: Vec<Value>,
    items: Vec<Value>,
    listeners: HashSet<u64>,
    fired: HashSet<u64>,
}

impl World {
    fn ended(&self) -> bool {
        self.needs_account || matches!(self.status.as_str(), "error" | "exited")
    }
}

thread_local! {
    static WORLD: RefCell<World> = RefCell::default();
}

fn world<T>(look: impl FnOnce(&mut World) -> T) -> T {
    WORLD.with_borrow_mut(look)
}

fn env() -> Value {
    let (touched, last_run) = world(|w| (w.touched, w.last_run.clone()));
    let fact = json!({"tabId": TAB, "winId": 1, "sessionFile": SESSION, "cwd": "/work", "kind": "agent",
        "touched": touched, "lastRun": last_run});
    json!({"enabled": true, "frozen": false, "now": 1000.0, "online": true, "shouldWait": false,
        "facts": [fact], "fact": fact})
}

fn ask(_id: u64, q: &str, item: Value) -> LocalFuture<Result<Value, Fault>> {
    let answer = match q {
        "launchRead" => Ok(
            json!({"enabled": true, "markers": [{"window": 1, "tab": "before",
            "sessionPath": SESSION, "cwd": "/work", "kind": "agent", "startedAt": 1.0, "reason": "running"}]}),
        ),
        "tabForSession" => Ok(json!(TAB)),
        "look" | "settled" => Ok(env()),
        "resumeRank" => Ok(json!([0])),
        "startTab" => Ok(world(|w| {
            // A try after a failed one starts an omp that ended again, as the person's Restart does: the pool reads
            // `starting` at once.
            if item["revive"] == true && w.ended() && !w.needs_account {
                w.restarts += 1;
                w.status = "starting".into();
            }
            let listening = item["listener"]
                .as_u64()
                .filter(|_| w.status != "ready" && !w.ended());
            w.listeners.extend(listening);
            json!({"sidecar": 1, "status": w.status, "payloadStatus": w.status, "sessionHeld": false,
                "rpc": true, "listening": listening.is_some(), "needsAccount": w.needs_account})
        })),
        "command" => Ok(world(|w| {
            w.commands.push(item["command"].clone());
            if item["command"]["type"] == "get_settings" {
                json!({"response": {"success": true, "data": {"values": {"retry.enabled": true}}}})
            } else if w.answers {
                if let Some(outcome) = w.finish_during_command.take() {
                    w.last_run = Some(outcome);
                }
                json!({"response": {"success": true, "data": {"turn": true}}})
            } else {
                json!({"none": true})
            }
        })),
        other => Err(Fault::new("unsupported", other.to_owned())),
    };
    Box::pin(async move { answer })
}

fn push(_id: u64, item: Value) {
    world(|w| {
        let listener = item["listener"].as_u64().unwrap_or_default();
        match item["k"].as_str() {
            Some("listen") => {
                w.listeners.insert(listener);
            }
            Some("unlisten") => {
                w.listeners.remove(&listener);
            }
            _ => {}
        }
        w.items.push(item);
    });
}

fn open(id: u64, status: &str) {
    WORLD.set(World {
        status: status.into(),
        answers: true,
        ..World::default()
    });
    let opts =
        json!({"delays": [30000, 120000, 600000], "launchAttempts": 3, "commandTimeoutMs": 120000});
    hub::open_local(&RESUME_KIND, id, &opts, hub::Local { ask, push }).unwrap();
}

/// One call of main's, then everything it woke, as the hub runs a call's tasks before its next job.
async fn call(id: u64, method: &str, params: Value) {
    let raw = serde_json::value::to_raw_value(&params).unwrap();
    match (RESUME_KIND.call)(id, method, &raw) {
        Outcome::Now(result) => result.unwrap(),
        Outcome::Later(future) => future.await.unwrap(),
    };
    hub::run_here();
}

/// The tab's omp reads `status` now: every listener the machine left with main hears it.
async fn status(id: u64, status: &str) {
    let (listeners, needs_account) = world(|w| {
        w.status = status.into();
        (
            w.listeners.iter().copied().collect::<Vec<_>>(),
            w.needs_account,
        )
    });
    for listener in listeners {
        let params = json!({"listener": listener, "status": status, "sessionHeld": false,
            "needsAccount": needs_account});
        call(id, "status", params).await;
    }
}

/// The timers the machine set that have neither run nor been called off.
fn armed() -> Vec<u64> {
    world(|w| {
        let off: HashSet<u64> = w
            .items
            .iter()
            .filter(|item| matches!(item["k"].as_str(), Some("cancelTimer" | "forgetTimer")))
            .filter_map(|item| item["timer"].as_u64())
            .collect();
        w.items
            .iter()
            .filter(|item| item["k"] == "schedule")
            .filter_map(|item| item["timer"].as_u64())
            .filter(|timer| !off.contains(timer) && !w.fired.contains(timer))
            .collect()
    })
}

async fn fire(id: u64, timer: u64) {
    world(|w| w.fired.insert(timer));
    call(id, "timer", json!({"timer": timer})).await;
}

fn items(kind: &str) -> Vec<Value> {
    world(|w| {
        w.items
            .iter()
            .filter(|item| item["k"] == kind)
            .cloned()
            .collect()
    })
}

fn the_one_armed() -> u64 {
    match armed()[..] {
        [timer] => timer,
        ref other => panic!("one pause before the next try, found {other:?}"),
    }
}

/// The turn is given up and offered: its opener heard once, the cut-off row shows, nothing waits for anything.
fn offered() {
    assert_eq!(items("continuationFailed").len(), 1);
    let cut = items("setCutOff");
    assert_eq!(
        cut.last().map(|item| &item["cutOff"]),
        Some(&json!("failed"))
    );
    assert_eq!(armed(), Vec::<u64>::new());
    assert!(world(|w| w.listeners.is_empty()));
}

#[tokio::test]
async fn an_omp_that_ended_is_started_again_and_only_the_last_failure_reaches_the_opener() {
    open(71, "error");
    call(71, "launch", json!({})).await;
    // The first try failed: its opener hears nothing yet, and a pause (not a `ready` nobody brings) leads to the next.
    assert!(items("continuationFailed").is_empty());
    let first = the_one_armed();
    fire(71, first).await;
    assert_eq!(world(|w| w.restarts), 1);
    // The omp started again fails again.
    status(71, "error").await;
    assert!(items("continuationFailed").is_empty());
    let second = the_one_armed();
    assert_ne!(first, second);
    fire(71, second).await;
    assert_eq!(world(|w| w.restarts), 2);
    status(71, "error").await;
    // The third try was the last.
    offered();
    assert!(world(|w| w.commands.is_empty()));
    let tries: Vec<Value> = items("log")
        .into_iter()
        .filter(|item| item["message"] == "continue")
        .map(|item| item["details"]["retrying"].clone())
        .collect();
    assert_eq!(tries, [json!(true), json!(true), json!(false)]);
}

#[tokio::test]
async fn a_tab_without_an_account_gives_the_continuation_up_at_once() {
    open(72, "error");
    world(|w| w.needs_account = true);
    call(72, "launch", json!({})).await;
    offered();
    assert_eq!(world(|w| w.restarts), 0);
}

#[tokio::test]
async fn an_omp_that_comes_up_without_an_account_gives_the_continuation_up_at_once() {
    open(73, "starting");
    call(73, "launch", json!({})).await;
    assert!(items("continuationFailed").is_empty());
    world(|w| w.needs_account = true);
    status(73, "error").await;
    offered();
    assert_eq!(world(|w| w.restarts), 0);
}

#[tokio::test]
async fn a_try_nothing_answered_goes_again_after_its_pause() {
    open(74, "ready");
    world(|w| w.answers = false);
    call(74, "launch", json!({})).await;
    assert!(items("continuationFailed").is_empty());
    let pause = the_one_armed();
    world(|w| w.answers = true);
    fire(74, pause).await;
    // Its omp was up: nothing restarted it, and the restore went out again and continued the turn.
    assert_eq!(world(|w| w.restarts), 0);
    let sent: Vec<Value> = world(|w| w.commands.iter().map(|c| c["type"].clone()).collect());
    assert_eq!(
        sent,
        ["restore_interrupted", "retry", "restore_interrupted"]
    );
    assert!(items("continuationFailed").is_empty());
    assert!(items("setCutOff").is_empty());
    assert_eq!(armed(), Vec::<u64>::new());
    assert!(world(|w| w.listeners.is_empty()));
}

#[tokio::test]
async fn an_omp_that_comes_up_during_the_pause_continues_at_once() {
    open(75, "error");
    call(75, "launch", json!({})).await;
    the_one_armed();
    // The person restarted the tab: its omp is up before the pause ends, which no longer runs.
    status(75, "ready").await;
    assert_eq!(armed(), Vec::<u64>::new());
    assert_eq!(world(|w| w.restarts), 0);
    let sent: Vec<Value> = world(|w| w.commands.iter().map(|c| c["type"].clone()).collect());
    assert_eq!(sent, ["restore_interrupted"]);
    assert!(items("continuationFailed").is_empty());
    assert!(world(|w| w.listeners.is_empty()));
}

#[tokio::test]
async fn a_tab_moved_during_the_pause_is_not_started_again() {
    open(76, "error");
    call(76, "launch", json!({})).await;
    let pause = the_one_armed();
    // The person switched the tab to another session or branch: the try sees it before it starts anything.
    world(|w| w.touched = 1);
    fire(76, pause).await;
    assert_eq!(world(|w| w.restarts), 0);
    assert!(world(|w| w.commands.is_empty()));
    assert!(items("continuationFailed").is_empty());
    assert!(items("setCutOff").is_empty());
    assert_eq!(armed(), Vec::<u64>::new());
    assert!(world(|w| w.listeners.is_empty()));
}

#[tokio::test]
async fn a_restored_turn_ending_before_the_first_busy_snapshot_retires_only_its_marker() {
    for (id, reason) in [(77, "error"), (78, "stop"), (79, "aborted")] {
        open(id, "ready");
        world(|w| w.last_run = Some(json!({"id": 1, "stopReason": "stop"})));
        call(id, "launch", json!({})).await;
        call(id, "sync", json!({"env": env()})).await;
        // The old outcome is not an acknowledgement. Keep the marker until the new turn is seen.
        assert_eq!(items("setResuming").last().unwrap()["resuming"], true);
        assert_eq!(
            items("storeWrite").last().unwrap()["markers"][0]["tab"],
            TAB
        );
        // Codex can reject turn/start without a turn/started, or the pool can batch start and end.
        world(|w| w.last_run = Some(json!({"id": 2, "stopReason": reason})));
        for _ in 0..2 {
            call(id, "sync", json!({"env": env()})).await;
        }
        assert_eq!(items("setResuming").last().unwrap()["resuming"], false);
        assert_eq!(items("storeWrite").last().unwrap()["markers"], json!([]));
        assert_eq!(world(|w| w.commands.len()), 1);
        // The ordinary child watcher owns a failed turn. No second failure from the command path.
        assert!(items("continuationFailed").is_empty());
        assert!(armed().is_empty());
    }
}

#[tokio::test]
async fn a_transient_failure_before_the_restore_reply_keeps_one_retry_instead_of_the_old_turn() {
    open(80, "ready");
    world(|w| {
        w.finish_during_command = Some(json!({
            "id": 1, "stopReason": "error", "errorMessage": "503 Service Unavailable"
        }));
    });
    call(80, "launch", json!({})).await;
    call(80, "sync", json!({"env": env()})).await;
    assert_eq!(items("setResuming").last().unwrap()["resuming"], false);
    let markers = items("storeWrite").pop().unwrap()["markers"].clone();
    assert_eq!(markers.as_array().unwrap().len(), 1);
    assert_eq!(markers[0]["reason"], "retry");
    assert_eq!(armed().len(), 1);
    assert!(items("continuationFailed").is_empty());
    let sent: Vec<Value> = world(|w| w.commands.iter().map(|c| c["type"].clone()).collect());
    assert_eq!(sent, ["restore_interrupted", "get_settings"]);
}
