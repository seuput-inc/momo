//! Tests of the work tools against a fake main (what `service.test.ts` asks of compare, merge, schedule, the
//! review board, family edits, auto-close and the app tools; the full run of that file against the real core is the
//! parity suite at cutover) and of the pure cuts (`turnEdits`, `costSplitOf`, the command timeouts) against tables
//! captured from the TypeScript (`captured.json`).

mod bot_delete;
mod bot_flow;
mod bot_folders;
mod bot_memory;
mod bot_provenance;
mod dispatch_queue;
mod home_repo;
mod hosted_workers;
#[cfg(target_os = "linux")]
mod item_cost;
mod item_mail;
mod item_review;
mod items_feed;
mod owner_replay;
mod paired_artifacts;
mod peer_create;
mod question_history;
mod retire;
mod rooms;
mod skills;
mod wave2;
mod worker_opener;
mod workers_offline;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::super::host::{Caps, HostState};
use super::super::tests::{Asked, Away, play_main, play_main_of, port_for};
use super::super::tuning::Tuning;
use super::super::{AgentControl, Files};
use super::command_timeout;
use super::review::{cost_split_of, saved_edits};
use crate::agentctl::journal::{Clock, system_clock};

#[tokio::test]
async fn simultaneous_bot_creates_claim_one_name_and_folder() {
    let root = Scratch::new();
    let (host, _, _) = ada(&root, Mails::default(), |_, _| None).await;
    let start = std::sync::Barrier::new(2);
    let runtime = tokio::runtime::Handle::current();
    let create = || {
        let _entered = runtime.enter();
        start.wait();
        host.create_bot("Concurrent", None, None).is_ok()
    };
    let (a, b) = std::thread::scope(|scope| {
        let other = scope.spawn(create);
        (create(), other.join().unwrap())
    });
    assert_ne!(a, b);
    assert!(root.0.join("Concurrent").is_dir());
    assert!(!root.0.join("Concurrent-2").exists());
}

/// A control over a fake main: `reply` answers every ask; what was asked and told is kept in order.
fn rig(
    state: Value,
    caps: Caps,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Asked) {
    rig_files(state, caps, &Files::default(), reply)
}

/// `rig` over journals in `files`.
fn rig_files(
    state: Value,
    caps: Caps,
    files: &Files,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Asked) {
    rig_files_at(state, caps, files, system_clock(), reply)
}

fn rig_files_at(
    state: Value,
    caps: Caps,
    files: &Files,
    clock: Clock,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Asked) {
    rig_away(state, caps, files, clock, reply, |_, _| None)
}

/// `rig_files_at` with other computers behind `away`.
fn rig_away(
    state: Value,
    caps: Caps,
    files: &Files,
    clock: Clock,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
    away: impl Fn(&str, &Value) -> Option<Away> + Send + 'static,
) -> (AgentControl, Asked) {
    let (port, lines) = port_for(state);
    let asked = play_main_of(port.clone(), lines, reply, away);
    let tuning = Tuning {
        close_wait_ms: 50,
        ready_poll_ms: 20,
        // No main here starts a turn on a send: a receipt stops waiting for one sooner than 1.5 s.
        turn_start_wait_ms: 50,
        room_watch_ms: 5,
        ..Tuning::default()
    };
    let control = AgentControl::new(port, caps, files, tuning, clock).unwrap();
    (control, asked)
}

fn tab(id: &str, fields: Value) -> Value {
    let mut tab = json!({ "tabId": id, "status": "ready", "title": id, "cwd": "/repo" });
    for (key, value) in fields.as_object().cloned().unwrap_or_default() {
        tab[key] = value;
    }
    tab
}

fn worktree(branch: &str) -> Value {
    json!({ "name": branch, "branch": branch, "baseCwd": "/repo", "path": format!("/wt/{branch}") })
}

const CLEAN: &str = r#"{"branch":"omp/agent/a","baseBranch":"main","commitsAhead":2,"files":[{"path":"src/a.ts","added":10,"removed":2},{"path":"src/b.ts","added":5,"removed":0}],"uncommitted":0,"untracked":0,"merged":false}"#;

fn facts(branch: &str, uncommitted: u32) -> Value {
    let mut facts: Value = serde_json::from_str(CLEAN).unwrap();
    facts["branch"] = json!(branch);
    facts["uncommitted"] = json!(uncommitted);
    facts
}

/// The caller `main0001` and two worktree children it opened.
fn family() -> Value {
    json!({
        "enabled": true,
        "tabs": [
            tab("main0001", json!({ "title": "Boss", "sessionPath": "/s/boss.jsonl" })),
            tab("alpha001", json!({ "title": "Alpha", "worktree": worktree("omp/agent/a"), "sessionPath": "/s/a.jsonl" })),
            tab("beta0002", json!({ "title": "Beta", "worktree": worktree("omp/agent/b"), "sessionPath": "/s/b.jsonl" })),
        ],
        "windowOf": { "main0001": "w", "alpha001": "w", "beta0002": "w" },
        "parents": {
            "alpha001": { "callerTabId": "main0001" },
            "beta0002": { "callerTabId": "main0001" },
        },
        "texts": {
            "mergeTitle": "Merge?",
            "mergeMessage": "{caller} merges {target} ({branch} into {base} in {cwd})",
            "scheduleTitle": "Schedule?",
            "scheduleMessage": "{caller} schedules {name} {when} in {folder}",
        },
    })
}

fn branch_of(args: &Value) -> String {
    args["worktree"]["branch"].as_str().unwrap_or("").to_owned()
}

/// What a fake main answers about git and the omp of a session, for the tools of this family.
fn main_of(
    reply: impl Fn(&str, &Value) -> Option<Value> + Send + 'static,
) -> impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static {
    move |method, args| {
        if let Some(value) = reply(method, args) {
            return Ok(value);
        }
        match method {
            "args.parse" => Ok(json!({ "ok": true, "args": args["args"] })),
            "state" => Ok(Value::Null),
            "branchFacts" => Ok(facts(&branch_of(args), 0)),
            "branchEvidence" => {
                Ok(json!({ "diff": "", "diffOmitted": 0, "merge": { "kind": "clean" } }))
            }
            "confirm" => Ok(json!(true)),
            "command" => match args["command"]["type"].as_str() {
                Some("get_state") => Ok(
                    json!({ "success": true, "data": { "isStreaming": false, "isSettled": true } }),
                ),
                Some("get_last_assistant_text") => {
                    let text = if args["tabId"] == "alpha001" {
                        "Alpha is done: tests pass"
                    } else {
                        "Beta is done"
                    };
                    Ok(json!({ "success": true, "data": { "text": text } }))
                }
                Some("get_transcript_page") => {
                    Ok(json!({ "success": true, "data": { "messages": [], "totalMessages": 0 } }))
                }
                _ => Ok(json!({ "success": false, "error": "no" })),
            },
            _ => Ok(Value::Null),
        }
    }
}

async fn run(control: &AgentControl, tool: &str, args: Value) -> (String, bool) {
    let outcome = control.run("main0001", tool, args, None).await;
    (outcome.text, outcome.is_error)
}

#[tokio::test]
async fn bot_worker_snapshots_mark_only_live_throwaway_tabs() {
    let root = Scratch::new();
    let (host, _, id) = ada(&root, Mails::default(), |_, _| None).await;
    let state = host.host.state();
    host.bots().change(&id, |bot| {
        for tab in &state.tabs[2..] {
            bot.workers
                .push(super::bots::worker_seen(tab, None, "", None));
        }
    });
    host.mem().throwaway.insert("work1".into());
    let peer = host
        .items_query_from(&json!({"protocol": 2, "action": "itemsFeed"}))
        .unwrap();
    let query = json!({"protocol": 2, "action": "botHome", "bot": id});
    let peer_home = host.items_answer_from(&query).await.unwrap();
    let mut local_query = query;
    local_query["device"] = Value::Null;
    let home = host.items_query(local_query).await.unwrap();
    for workers in [
        &host.bots_state()["bots"][0]["workers"],
        &peer["bots"][0]["workers"],
        &home["workers"],
        &peer_home["workers"],
    ] {
        assert_eq!(workers[0]["tabId"], "send1");
        assert!(workers[0].get("throwaway").is_none());
        assert_eq!(workers[1]["tabId"], "work1");
        assert_eq!(workers[1]["throwaway"], true);
    }
    host.mem().throwaway.remove("work1");
    assert!(
        host.bots_state()["bots"][0]["workers"][1]
            .get("throwaway")
            .is_none()
    );
}

#[tokio::test]
async fn worker_session_references_round_trip_through_read_and_send() {
    for session in [
        "01a26b2f-74af-7808-8af4-398bf6e00000",
        "/s/task_worker.jsonl",
    ] {
        let mut state = family();
        state["tabs"][1]["sessionPath"] = json!(session);
        let (control, asked) = rig(
            state,
            Caps::default(),
            main_of(
                |method, args| match (method, args["command"]["type"].as_str()) {
                    ("command", Some("prompt")) => Some(json!({"success": true})),
                    ("command", Some("get_transcript_page")) => Some(json!({
                        "success": true, "data": {
                            "messages": [{"role": "assistant", "content": "worker reply"}],
                            "totalMessages": 1
                        }
                    })),
                    _ => None,
                },
            ),
        );
        let state = control.host.state();
        let worker = super::bots::worker_seen(&state.tabs[1], None, "", None);
        let listed = super::bots::worker_json(&worker, &state.tabs, None);
        assert_eq!(listed["session"], session);
        let (read, error) = run(
            &control,
            "momo_session_read",
            json!({"session": listed["session"]}),
        )
        .await;
        assert!(!error && read.contains("worker reply"), "{read}");
        let (sent, error) = run(
            &control,
            "momo_session_send",
            json!({"session": listed["session"], "message": "continue"}),
        )
        .await;
        assert!(!error, "{sent}");
        assert!(asked.lock().unwrap().iter().any(|(method, args)| {
            method == "command"
                && args["tabId"] == "alpha001"
                && args["command"]["type"] == "prompt"
        }));
    }
}

#[tokio::test]
async fn worker_session_references_are_unambiguous_and_device_scoped() {
    let mut state = family();
    state["tabs"][1]["sessionPath"] = json!("native-thread");
    state["tabs"][2]["sessionPath"] = json!("native-thread");
    state["tabs"][2]["device"] = json!("peer");
    let (control, _) = rig(state, Caps::default(), main_of(|_, _| None));
    let state = control.host.state();
    assert!(
        control
            .find(&state.tabs, "native-thread", None)
            .await
            .is_err()
    );
    let found = control
        .find(&state.tabs, "native-thread", Some(&None))
        .await
        .unwrap();
    assert!(matches!(found.target, Some(super::Target::Tab(tab)) if tab.tab_id == "alpha001"));
}

#[tokio::test]
async fn asleep_worker_result_distinguishes_owner_refusal_from_empty_history() {
    check_asleep_result(false).await;
}

#[tokio::test]
async fn asleep_worker_result_rechecks_cached_reply_with_owner() {
    check_asleep_result(true).await;
}

async fn check_asleep_result(cached: bool) {
    let backend = crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
    for case in ["empty", "hidden", "missing", "offline", "denied"] {
        let mut state = family();
        state["tabs"][1] = tab(
            "alpha001",
            json!({
                "sessionPath":"native-worker", "backend":backend, "status":"asleep",
                "agentWorker":true, "device":"desk"
            }),
        );
        if cached {
            state["tabs"][1]["lastRun"] =
                json!({"id":1,"stopReason":"stop","reply":"cached reply"});
        }
        let journal = crate::sessions::journal_ref(
            backend,
            &crate::agent::journal::cli_journal_id(backend, "native-worker"),
        );
        let (control, asked) = rig(state, Caps::default(), move |method, args| match method {
            "stored" if case == "offline" => Err("Owner unavailable".into()),
            "stored" if case == "missing" => Ok(json!([])),
            "stored" => Ok(json!([{"id":journal, "path":journal, "hidden":case == "hidden"}])),
            "storedMessages" if case == "denied" => {
                Err("No visible session for this caller.".into())
            }
            "storedMessages" => Ok(json!([])),
            _ => main_of(|_, _| None)(method, args),
        });
        for tool in ["momo_session_read", "momo_session_result"] {
            let (text, error) = run(&control, tool, json!({"session":"alpha001"})).await;
            assert_eq!(error, case != "empty", "{case} {tool}: {text}");
            assert_eq!(
                text.contains("cached reply"),
                cached && case == "empty" && tool == "momo_session_result"
            );
            if case == "denied" {
                assert!(
                    text.contains("No visible session for this caller."),
                    "{text}"
                );
            }
        }
        assert_eq!(
            control.mem().collected.contains("alpha001"),
            case == "empty"
        );
        for (method, args) in asked.lock().unwrap().iter() {
            if method == "stored" {
                assert_eq!(args["device"], "desk");
                assert_eq!(args["forAgents"], true);
            } else if method == "storedMessages" {
                assert!(matches!(case, "empty" | "denied"));
                assert_eq!(args["session"]["device"], "desk");
            }
        }
    }
}

#[tokio::test]
async fn worker_session_references_read_native_history_after_sleep_and_close() {
    let backend = crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
    let native = "01a26b2f-74af-7808-8af4-398bf6e00000";
    let journal = crate::sessions::journal_ref(
        backend,
        &crate::agent::journal::cli_journal_id(backend, native),
    );
    let mut state = family();
    state["tabs"][1] = tab(
        "alpha001",
        json!({
            "sessionPath":native, "backend":backend, "status":"asleep",
            "agentWorker":true, "formerIds":["before-relaunch"]
        }),
    );
    state["tabs"][2] = tab(
        "peer-asleep",
        json!({
            "sessionPath":native, "backend":backend, "status":"asleep", "device":"desk",
            "agentWorker":true
        }),
    );
    let (control, asked) = rig(state, Caps::default(), move |method, args| match method {
        "stored" => Ok(json!([{"id":journal, "path":journal}])),
        "storedMessages" if args["session"]["path"] == journal => {
            let reply = match args["session"]["device"].as_str() {
                Some("peer") => "peer reply",
                Some("desk") => "desk reply",
                _ => "local reply",
            };
            Ok(json!([{"role":"assistant","content":reply,"stopReason":"stop"}]))
        }
        "storedMessages" => Err("No visible session for this caller.".into()),
        _ => main_of(|_, _| None)(method, args),
    });
    let mut peer = control.host.state().tabs[1].clone();
    peer.device = Some("peer".into());
    peer.tab_id = "closed-peer".into();
    peer.former_ids.clear();
    control.remember_closed(&peer, None, "test");
    for (id, reply) in [
        ("before-relaunch", "local reply"),
        ("closed-peer", "peer reply"),
    ] {
        for tool in ["momo_session_read", "momo_session_result"] {
            let (text, error) = run(&control, tool, json!({"session":id})).await;
            assert!(!error && text.contains(reply), "{tool} {id}: {text}");
        }
    }
    let (text, error) = run(
        &control,
        "momo_session_read",
        json!({"session":"peer-asleep","after":"0"}),
    )
    .await;
    assert!(!error && text.contains("desk reply"), "{text}");
    control
        .fates()
        .deleted(control.fated(&peer, None), "throwaway", None);
    let (text, error) = run(
        &control,
        "momo_session_read",
        json!({"session":"closed-peer"}),
    )
    .await;
    assert!(error && text.contains("deleted"), "{text}");
    let calls = asked.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|(method, _)| method == "storedMessages")
            .count(),
        5
    );
    assert!(!calls.iter().any(|(method, _)| method == "spawn"));
}

#[tokio::test]
async fn worker_session_references_list_only_visible_closed_journals_on_their_device() {
    let root = Scratch::new();
    let backend = crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
    let native = "closed-codex-worker";
    let journal = crate::sessions::journal_ref(
        backend,
        &crate::agent::journal::cli_journal_id(backend, native),
    );
    let hidden = Arc::new(Mutex::new(false));
    let hide = hidden.clone();
    let (control, asked, bot) = ada(&root, Mails::default(), move |method, args| match method {
        "stored" => Some(json!([{
            "id":journal, "path":journal,
            "hidden":args["forAgents"] == true && (args["device"] == "peer" || *hide.lock().unwrap())
        }])),
        "storedMessages" => Some(json!([{"role":"assistant","content":"visible reply","stopReason":"stop"}])),
        _ => None,
    })
    .await;
    for device in [None, Some("peer")] {
        let mut worker = control.host.state().tabs[3].clone();
        worker.device = device.map(str::to_owned);
        worker.tab_id = device.unwrap_or("local").into();
        worker.backend = Some(backend);
        worker.session_path = Some(native.into());
        control.remember_closed(&worker, None, "test");
        let seen = super::bots::worker_seen(&worker, None, "", None);
        control
            .bots()
            .change(&bot, |record| record.workers.push(seen));
    }
    let listing = control
        .run("bot1", "momo_bot", json!({"action":"workers"}), None)
        .await;
    assert!(!listing.is_error, "{}", listing.text);
    let rows: Vec<Value> = serde_json::from_str(&listing.text).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["session"], native);
    assert_eq!(rows[0]["state"], "closed");
    assert!(rows[0]["device"].is_null());
    let (text, error) = run(&control, "momo_session_read", json!({"session":"peer"})).await;
    assert!(error && text.contains("hid"), "{text}");
    let reads = || {
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, _)| method == "storedMessages")
            .count()
    };
    assert_eq!(reads(), 0);
    for hidden_now in [false, true] {
        *hidden.lock().unwrap() = hidden_now;
        for id in [rows[0]["session"].as_str().unwrap(), "local"] {
            for tool in ["momo_session_read", "momo_session_result"] {
                let answer = control.run("bot1", tool, json!({"session":id}), None).await;
                assert_eq!(answer.is_error, hidden_now, "{id} {tool}: {}", answer.text);
                assert_eq!(answer.text.contains("visible reply"), !hidden_now);
            }
        }
        assert_eq!(reads(), 4);
    }
}

#[tokio::test]
async fn worker_session_references_reach_a_closed_native_journal_in_the_catalog() {
    let (control, _) = rig(family(), Caps::default(), main_of(|_, _| None));
    let native_id = "01a26b2f-74af-7808-8af4-398bf6e00000";
    let backend = crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
    let journal = crate::sessions::journal_ref(
        backend,
        &crate::agent::journal::cli_journal_id(backend, native_id),
    );
    let row = super::StoredSession {
        id: journal.clone(),
        path: journal.clone(),
        ..Default::default()
    };
    control.mem().stored.set(&journal, row.clone());
    let (found, _) = control
        .stored_session(native_id, Some(&None))
        .await
        .unwrap();
    assert_eq!(found, Some(row));
}

#[tokio::test]
async fn compare_discovers_a_linked_checkout_without_granting_a_merge_binding() {
    let root = Scratch::new();
    let repo = root.0.join("repo");
    let checkout = root.0.join("worker");
    let cwd = checkout.to_str().unwrap();
    crate::git::repo_at(&repo);
    crate::git::sh(&repo, &["branch", "test"]);
    std::fs::write(repo.join("upstream"), "inherited\n").unwrap();
    crate::git::sh(&repo, &["add", "upstream"]);
    crate::git::sh(&repo, &["commit", "-qm", "base change"]);
    crate::git::sh(&repo, &["worktree", "add", "-qb", "task", cwd, "main"]);
    std::fs::write(checkout.join("README.md"), "new content\n").unwrap();
    crate::git::sh(&checkout, &["commit", "-qam", "worker change"]);
    let mut state = family();
    state["tabs"][1] = tab(
        "alpha001",
        json!({"cwd": cwd, "sessionPath": "worker-thread"}),
    );
    state["tabs"][2] = tab("beta0002", json!({"cwd": repo}));
    let (control, _) = rig(
        state,
        Caps {
            services: super::super::host::Services::Desktop,
            ..Caps::default()
        },
        main_of(|_, _| None),
    );
    for args in [json!({}), json!({"sessions": ["worker-thread"]})] {
        let (text, error) = run(&control, "momo_compare", args).await;
        assert!(!error, "{text}");
        assert!(
            text.contains("branch task → main: 1 commit(s) ahead"),
            "{text}"
        );
        assert!(text.contains("README.md"), "{text}");
        assert!(!text.contains("beta0002"), "{text}");
        assert!(!text.contains("ready to merge with momo_merge"), "{text}");
    }
    // The primary checkout can switch branches after a worker forks. Comparison
    // and the Git line on a done report must still describe only that worker.
    crate::git::sh(&repo, &["checkout", "-q", "test"]);
    let (text, error) = run(&control, "momo_compare", json!({})).await;
    assert!(!error, "{text}");
    assert!(
        text.contains("branch task → main: 1 commit(s) ahead, 1 file(s) changed"),
        "{text}"
    );
    assert!(!text.contains("inherited"), "{text}");
    assert!(text.contains("merge: no conflict with test"), "{text}");
    let tree = control.host.linked_checkout(cwd, None).await.unwrap();
    let branch = control.host.branch_facts(&tree, None).await.unwrap();
    let report = crate::agentctl::rules::custody::custody_of(&branch, &["README.md".into()]);
    assert_eq!(report.line, "Git (task): 1 commit(s) not in main yet.");
    assert_eq!(report.gap, None);
    assert!(control.host.state().tabs[1].worktree.is_none());
    assert!(
        control
            .host
            .linked_checkout(cwd, Some("peer"))
            .await
            .is_none()
    );
    crate::git::sh(&checkout, &["checkout", "--detach"]);
    assert!(control.host.linked_checkout(cwd, None).await.is_none());
}

#[tokio::test]
async fn compare_gives_each_branch_its_facts_its_answer_and_runs_no_tests() {
    let (control, asked) = rig(
        family(),
        Caps::default(),
        main_of(|method, args| match method {
            "branchFacts" if branch_of(args) == "omp/agent/b" => {
                let mut facts = facts("omp/agent/b", 3);
                facts["baseBranch"] = json!("test");
                facts["comparisonBase"] = json!("main");
                facts["commitsAhead"] = json!(0);
                facts["commitsToMerge"] = json!(2);
                facts["commitsBehind"] = json!(12);
                Some(facts)
            }
            _ => None,
        }),
    );
    let (text, is_error) = run(&control, "momo_compare", json!({})).await;
    assert!(!is_error, "{text}");
    assert!(text.contains("- alpha001 \"Alpha\""), "{text}");
    assert!(
        text.contains("branch omp/agent/a → main: 2 commit(s) ahead, 2 file(s) changed (+15 −2)"),
        "{text}"
    );
    assert!(
        text.contains("files: src/a.ts +10 −2, src/b.ts +5 −0"),
        "{text}"
    );
    assert!(
        text.contains("final answer: Alpha is done: tests pass"),
        "{text}"
    );
    assert!(text.contains("ready to merge with momo_merge"), "{text}");
    assert!(
        text.contains("cannot merge yet: omp/agent/b has 3 uncommitted file(s)"),
        "{text}"
    );
    assert!(
        text.contains("12 commits behind main (rebase or merge main before landing)"),
        "{text}"
    );
    assert_eq!(text.matches("behind main").count(), 1, "{text}");
    assert!(
        text.contains(
            "momo_merge targets the parent checkout (test) and would bring in 2 commit(s)"
        ),
        "{text}"
    );
    assert!(text.contains("Compare runs no tests"), "{text}");
    // Reading them counts as collecting their answers.
    assert!(control.mem().collected.contains("alpha001"));
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "branchEvidence")
    );
}

#[tokio::test]
async fn compare_says_when_no_session_has_a_worktree_and_names_a_judge_that_failed() {
    let state = json!({
        "enabled": true,
        "tabs": [tab("main0001", json!({})), tab("plain002", json!({ "title": "Plain" }))],
        "windowOf": { "main0001": "w", "plain002": "w" },
    });
    let (control, _) = rig(state, Caps::default(), main_of(|_, _| None));
    let (text, is_error) = run(&control, "momo_compare", json!({})).await;
    assert!(is_error);
    assert!(text.contains("No worktree sessions to compare"), "{text}");
    let (text, _) = run(
        &control,
        "momo_compare",
        json!({ "sessions": ["plain002"], "criteria": ["it works"] }),
    )
    .await;
    assert!(
        text.starts_with("Verdict: unavailable (Judging failed: no)."),
        "{text}"
    );
    assert!(text.contains("no worktree: no branch to diff"), "{text}");
}

#[tokio::test]
async fn compare_names_the_judge_and_ranks_the_sessions_it_knows() {
    let verdict = json!({
        "ranking": [
            { "session": "beta0002", "score": 40, "criteria": [{ "criterion": "ok", "met": "no", "why": "no hunk" }], "reasons": "weak" },
            { "session": "alpha001", "score": 90, "criteria": [{ "criterion": "ok", "met": "yes" }], "reasons": "strong" },
            { "session": "ghost999", "score": 99, "criteria": [], "reasons": "unknown id" },
        ],
        "winner": "alpha001",
        "why": "it did the work",
    });
    let (control, asked) = rig(
        family(),
        Caps::default(),
        main_of(move |method, args| {
            (method == "command" && args["command"]["type"] == "agent_control_judge").then(|| {
                json!({ "success": true, "data": { "text": verdict.to_string(), "model": "m/x", "role": "slow", "family": "openai", "mainFamily": "anthropic", "crossFamily": true, "usd": 0.01234 } })
            })
        }),
    );
    let (text, is_error) = run(&control, "momo_compare", json!({ "criteria": ["ok"] })).await;
    assert!(!is_error, "{text}");
    assert!(
        text.starts_with(
            "Verdict by m/x (slow role, openai family; your model is anthropic), $0.0123:\n1. alpha001: 90/100. strong\n   - yes: ok\n2. beta0002: 40/100. weak\n   - no: ok (no hunk)\nWinner: alpha001. it did the work\n\nEvidence:\n"
        ),
        "{text}"
    );
    let judged = asked
        .lock()
        .unwrap()
        .iter()
        .find(|(_, args)| args["command"]["type"] == "agent_control_judge")
        .map(|(_, args)| args.clone())
        .expect("the judge was asked");
    assert_eq!(judged["timeoutMs"], json!(180_000));
    let user = judged["command"]["user"].as_str().unwrap();
    assert!(
        user.starts_with("Acceptance criteria:\n1. ok\n\n<session id=\"alpha001\">"),
        "{user}"
    );
}

#[tokio::test]
async fn merge_asks_first_merges_and_never_pushes() {
    let (control, asked) = rig(
        family(),
        Caps::default(),
        main_of(|method, _| {
            (method == "mergeBranch")
                .then(|| json!({ "merged": true, "sha": "abc1234", "summary": "2 files changed" }))
        }),
    );
    let (text, is_error) = run(&control, "momo_merge", json!({ "session": "alpha001" })).await;
    assert!(!is_error, "{text}");
    assert_eq!(
        text,
        "Merged omp/agent/a into /repo (abc1234: 2 files changed). Nothing was pushed."
    );
    let asked = asked.lock().unwrap();
    let card = asked
        .iter()
        .find(|(method, _)| method == "confirm")
        .expect("a card");
    assert_eq!(card.1["title"], "Merge?");
    assert_eq!(
        card.1["message"],
        "Boss merges Alpha (omp/agent/a into main in /repo)"
    );
    drop(asked);
    // Merged: its review item is settled and its conflict gone.
    assert!(control.mem().reviewed.contains_key("alpha001"));
}

#[tokio::test]
async fn merge_declined_conflicting_and_hooked() {
    let declined = Arc::new(Mutex::new(false));
    let seen = declined.clone();
    let result = Arc::new(Mutex::new(json!(null)));
    let outcome = result.clone();
    let (control, asked) = rig(
        family(),
        Caps::default(),
        main_of(move |method, args| match method {
            "confirm" => Some(json!(!*seen.lock().unwrap())),
            "mergeBranch" => Some(outcome.lock().unwrap().clone()),
            "branchFacts" if branch_of(args) == "omp/agent/b" => Some(facts("omp/agent/b", 2)),
            _ => None,
        }),
    );
    *declined.lock().unwrap() = true;
    let (text, _) = run(&control, "momo_merge", json!({ "session": "alpha001" })).await;
    assert!(
        text.contains("The user declined the merge of omp/agent/a. Do not ask again"),
        "{text}"
    );
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "mergeBranch")
    );
    *declined.lock().unwrap() = false;

    *result.lock().unwrap() =
        json!({ "merged": false, "reason": "conflict", "files": ["src/a.ts"], "predicted": false });
    let (text, is_error) = run(&control, "momo_merge", json!({ "session": "alpha001" })).await;
    assert!(is_error);
    assert!(
        text.contains("Merge conflict in src/a.ts: the merge was aborted and /repo is unchanged."),
        "{text}"
    );
    assert_eq!(
        control.mem().conflicts.get("alpha001"),
        Some(&vec!["src/a.ts".to_owned()])
    );

    *result.lock().unwrap() = json!({ "merged": false, "reason": "conflict", "files": ["README.md", "src/a.ts"], "predicted": true });
    let (text, _) = run(&control, "momo_merge", json!({ "session": "alpha001" })).await;
    assert!(text.contains("Merging omp/agent/a would conflict in README.md, src/a.ts (predicted by git merge-tree): no merge was attempted and /repo is unchanged."), "{text}");

    let report = json!({ "script": ".momo/worktree-pre-merge", "ok": false, "exitCode": 3, "timedOut": false, "durationMs": 900, "logPath": "/repo/.git/x.log", "outputTail": "lint failed: src/a.ts" });
    *result.lock().unwrap() = json!({ "merged": false, "reason": "hook", "hook": report });
    let (text, _) = run(&control, "momo_merge", json!({ "session": "alpha001" })).await;
    assert!(text.contains("Pre-merge hook .momo/worktree-pre-merge failed (exit 3) in /wt/omp/agent/a; the merge was not started. Output tail:\nlint failed: src/a.ts\nLog: /repo/.git/x.log"), "{text}");

    let (text, _) = run(&control, "momo_merge", json!({ "session": "beta0002" })).await;
    assert!(text.contains("uncommitted file"), "{text}");

    let post = json!({ "script": ".momo/worktree-post-merge", "ok": false, "exitCode": null, "timedOut": true, "durationMs": 120000, "logPath": "/l", "outputTail": "t" });
    *result.lock().unwrap() =
        json!({ "merged": true, "sha": "abc1234", "summary": "", "postMerge": post });
    let (text, is_error) = run(&control, "momo_merge", json!({ "session": "alpha001" })).await;
    assert!(!is_error);
    assert!(text.starts_with("Merged omp/agent/a into /repo (abc1234). Nothing was pushed. Post-merge hook .momo/worktree-post-merge failed (timed out after 120s); the merge stays."), "{text}");
}

#[tokio::test]
async fn merge_refuses_a_session_without_a_branch_or_still_working() {
    let mut state = family();
    state["tabs"][2]["busy"] = json!(true);
    state["tabs"]
        .as_array_mut()
        .unwrap()
        .push(tab("plain003", json!({})));
    state["windowOf"]["plain003"] = json!("w");
    let (control, _) = rig(state, Caps::default(), main_of(|_, _| None));
    let (text, _) = run(&control, "momo_merge", json!({ "session": "plain003" })).await;
    assert!(text.contains("has no worktree branch to merge"), "{text}");
    let (text, _) = run(&control, "momo_merge", json!({ "session": "beta0002" })).await;
    assert!(
        text.contains("is still working or waiting; collect its result first."),
        "{text}"
    );
}

fn scheduled(id: &str, name: &str, frequency: Value) -> Value {
    json!({ "id": id, "createdAt": "2026-01-01T00:00:00.000Z", "name": name, "prompt": "p", "cwd": "/repo", "frequency": frequency, "model": null, "autoApprove": false, "enabled": true })
}

#[tokio::test]
async fn schedule_creates_after_a_card_lists_and_changes_only_the_agent_s_own() {
    let mut state = family();
    state["scheduleDevices"] = json!([""]);
    let saved = Arc::new(Mutex::new(Vec::<Value>::new()));
    let book = saved.clone();
    let (control, asked) = rig(
        state,
        Caps::default(),
        main_of(move |method, args| match method {
            "schedules.create" => {
                let draft = args["draft"].clone();
                let made = scheduled(
                    "sch00001",
                    draft["name"].as_str().unwrap(),
                    draft["frequency"].clone(),
                );
                book.lock().unwrap().push(made);
                Some(
                    json!({ "id": "sch00001", "state": { "schedules": book.lock().unwrap().clone(), "nextRuns": { "sch00001": "2026-01-02T09:00:00.000Z" } } }),
                )
            }
            "schedules.command" => {
                let mut schedules = book.lock().unwrap().clone();
                schedules.push(scheduled(
                    "user0001",
                    "Mine",
                    json!({ "kind": "interval", "minutes": 5 }),
                ));
                if args["request"]["action"].as_str() == Some("delete") {
                    schedules.retain(|row| row["id"] != args["request"]["id"]);
                }
                Some(
                    json!({ "schedules": schedules, "runs": [], "nextRuns": { "sch00001": "2026-01-02T09:00:00.000Z" } }),
                )
            }
            _ => None,
        }),
    );
    let (text, is_error) = run(
        &control,
        "momo_schedule",
        json!({ "action": "create", "name": "nightly", "prompt": "do it", "daily_at": "09:00", "days": [3, 1, 3], "folder": "/repo" }),
    )
    .await;
    assert!(!is_error, "{text}");
    assert!(text.starts_with("Scheduled “[agent] nightly” "), "{text}");
    assert!(text.contains("id sch00001; next run 2026-01-02T09:00:00.000Z. It runs only while Momo is open on this computer, never with auto-approve; cancel it with momo_schedule {\"action\":\"cancel\",\"id\":\"sch00001\"}."), "{text}");
    let asked_now = asked.lock().unwrap().clone();
    let card = asked_now
        .iter()
        .find(|(method, _)| method == "confirm")
        .unwrap();
    assert_eq!(card.1["title"], "Schedule?");
    let create = asked_now
        .iter()
        .find(|(method, _)| method == "schedules.create")
        .unwrap();
    assert_eq!(create.1["draft"]["name"], "[agent] nightly");
    assert_eq!(create.1["draft"]["autoApprove"], false);
    assert_eq!(
        create.1["draft"]["frequency"],
        json!({ "kind": "daily", "time": "09:00", "days": [1, 3] })
    );

    let (text, _) = run(&control, "momo_schedule", json!({ "action": "list" })).await;
    assert!(
        text.starts_with("Scheduled runs on this computer:\n- sch00001 “[agent] nightly” "),
        "{text}"
    );
    assert!(
        text.contains("[made by an agent: you can change it]"),
        "{text}"
    );
    assert!(
        text.contains("- user0001 “Mine” every 5 min in /repo; next —"),
        "{text}"
    );
    assert!(
        text.ends_with("[the user's own: leave it]") || text.contains("[the user's own: leave it]"),
        "{text}"
    );

    let (text, is_error) = run(
        &control,
        "momo_schedule",
        json!({ "action": "cancel", "id": "user0001" }),
    )
    .await;
    assert!(is_error);
    assert!(
        text.contains(
            "is the user's own schedule; only the user changes it (Settings › Schedules)."
        ),
        "{text}"
    );
    let (text, _) = run(
        &control,
        "momo_schedule",
        json!({ "action": "cancel", "id": "sch0" }),
    )
    .await;
    assert_eq!(text, "Cancelled “[agent] nightly” on this computer.");
    let (text, _) = run(
        &control,
        "momo_schedule",
        json!({ "action": "runs", "id": "nope" }),
    )
    .await;
    assert!(
        text.contains("No scheduled run \"nope\" on this computer."),
        "{text}"
    );
}

#[tokio::test]
async fn schedule_cancel_passes_caller_session_only_for_local_wake_schedules() {
    let mut state = family();
    state["scheduleDevices"] = json!([""]);
    let mut wake = scheduled(
        "sch_wake",
        "[agent] self wake",
        json!({ "kind": "interval", "minutes": 5 }),
    );
    wake["wakeSession"] = json!("/s/boss.jsonl");
    let fresh = scheduled(
        "sch_fresh",
        "[agent] fresh run",
        json!({ "kind": "interval", "minutes": 5 }),
    );
    let rows = json!([wake, fresh]);
    let (control, asked) = rig(
        state,
        Caps::default(),
        main_of(move |method, _| {
            (method == "schedules.command")
                .then(|| json!({ "schedules": rows, "runs": [], "nextRuns": {} }))
        }),
    );

    let (text, is_error) = run(
        &control,
        "momo_schedule",
        json!({ "action": "cancel", "id": "sch_wake" }),
    )
    .await;
    assert!(!is_error, "{text}");
    let wake_delete = asked
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(m, a)| m == "schedules.command" && a["request"]["action"] == "delete")
        .map(|(_, a)| a["request"].clone())
        .expect("wake delete request");
    assert_eq!(
        wake_delete,
        json!({ "action": "delete", "id": "sch_wake", "callerSession": "/s/boss.jsonl" })
    );

    let (text, is_error) = run(
        &control,
        "momo_schedule",
        json!({ "action": "cancel", "id": "sch_fresh" }),
    )
    .await;
    assert!(!is_error, "{text}");
    let fresh_delete = asked
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(m, a)| m == "schedules.command" && a["request"]["action"] == "delete")
        .map(|(_, a)| a["request"].clone())
        .expect("fresh delete request");
    assert_eq!(
        fresh_delete,
        json!({ "action": "delete", "id": "sch_fresh" })
    );
}

#[tokio::test]
async fn schedule_says_so_without_a_service_and_needs_one_start() {
    let (control, _) = rig(family(), Caps::default(), main_of(|_, _| None));
    let (text, _) = run(&control, "momo_schedule", json!({ "action": "list" })).await;
    assert_eq!(text, "Scheduled runs are not available on this computer.");
    let mut state = family();
    state["scheduleDevices"] = json!([""]);
    let (control, _) = rig(
        state,
        Caps::default(),
        main_of(|method, _| (method == "schedules.command").then(|| json!({ "schedules": [] }))),
    );
    let (text, _) = run(
        &control,
        "momo_schedule",
        json!({ "action": "create", "name": "x" }),
    )
    .await;
    assert_eq!(
        text,
        "Invalid arguments for momo_schedule: create needs prompt; create needs exactly one of every_minutes, daily_at, cron, at, in_minutes or on"
    );
    let (text, _) = run(
        &control,
        "momo_schedule",
        json!({ "action": "create", "name": "x", "prompt": "p", "every_minutes": 5, "folder": "repo" }),
    )
    .await;
    assert_eq!(text, "folder must be an absolute path.");
    let (text, _) = run(&control, "momo_schedule", json!({ "action": "list" })).await;
    assert_eq!(text, "No scheduled runs on this computer.");
}

#[tokio::test]
async fn schedule_asks_for_every_precheck_and_sends_the_answer_where_asked() {
    let mut state = family();
    state["scheduleDevices"] = json!([""]);
    state["manageEnabled"] = json!(true);
    state["texts"]["schedulePrecheckMessage"] = json!("{caller} prechecks {name} with {command}");
    let (control, asked) = rig(
        state,
        Caps::default(),
        main_of(|method, args| match method {
            "schedules.create" => {
                let draft = args["draft"].clone();
                let made = scheduled(
                    "sch00002",
                    draft["name"].as_str().unwrap(),
                    draft["frequency"].clone(),
                );
                Some(json!({ "id": "sch00002", "state": { "schedules": [made], "nextRuns": {} } }))
            }
            "schedules.command" => Some(json!({ "schedules": [], "runs": [], "nextRuns": {} })),
            _ => None,
        }),
    );
    let (text, is_error) = run(
        &control,
        "momo_schedule",
        json!({ "action": "create", "name": "standup", "prompt": "brief me", "folder": "/repo",
            "on": { "source": "calendar", "url": "https://example.com/a.ics" }, "within_minutes": 60,
            "precheck": "test -f ready", "results_to": "self" }),
    )
    .await;
    assert!(!is_error, "{text}");
    let asked = asked.lock().unwrap().clone();
    let card = asked
        .iter()
        .find(|(method, _)| method == "confirm")
        .expect("a precheck asks even while agents may manage sessions");
    assert_eq!(
        card.1["message"],
        "Boss prechecks standup with test -f ready"
    );
    let draft = &asked
        .iter()
        .find(|(method, _)| method == "schedules.create")
        .unwrap()
        .1["draft"];
    assert_eq!(draft["precheck"], "test -f ready");
    assert_eq!(
        draft["resultsTo"],
        json!({ "kind": "session", "session": "/s/boss.jsonl" })
    );
    assert_eq!(
        draft["frequency"]["event"],
        json!({ "source": "calendar", "url": "https://example.com/a.ics", "leadMinutes": 10 })
    );
    assert!(draft["frequency"]["by"].is_string(), "{draft}");

    let (text, is_error) = run(
        &control,
        "momo_schedule",
        json!({ "action": "create", "name": "x", "prompt": "p", "every_minutes": 30, "within_minutes": 5,
            "results_to": "self", "target": "self" }),
    )
    .await;
    assert!(is_error);
    assert!(text.contains("by and within_minutes go with on"), "{text}");
    assert!(
        text.contains("results_to is for a fresh run: it takes no target"),
        "{text}"
    );
}

#[tokio::test]
async fn a_paired_hosts_precheck_asks_here_and_an_older_host_is_told_to_update() {
    for takes in [true, false] {
        let mut state = family();
        state["scheduleDevices"] = json!(["studio"]);
        state["manageEnabled"] = json!(true);
        state["devices"] = json!([{ "id": "studio", "name": "Studio", "state": "online" }]);
        state["texts"]["schedulePrecheckMessage"] =
            json!("{caller} prechecks {name} with {command}");
        let (control, asked) = rig(
            state,
            Caps::default(),
            main_of(move |method, args| match method {
                "schedules.create" => {
                    let draft = args["draft"].clone();
                    let made = scheduled(
                        "sch00003",
                        draft["name"].as_str().unwrap(),
                        draft["frequency"].clone(),
                    );
                    Some(
                        json!({ "id": "sch00003", "state": { "schedules": [made], "nextRuns": {} } }),
                    )
                }
                "schedules.command" => {
                    let mut state = json!({ "schedules": [], "runs": [], "nextRuns": {} });
                    if takes {
                        state["devicePrechecks"] = json!(true);
                    }
                    Some(state)
                }
                _ => None,
            }),
        );
        let (text, is_error) = run(
            &control,
            "momo_schedule",
            json!({ "action": "create", "name": "standup", "prompt": "brief me", "folder": "/repo",
                "every_minutes": 60, "precheck": "test -f ready", "device": "Studio" }),
        )
        .await;
        let asked = asked.lock().unwrap().clone();
        let carded = asked.iter().any(|(method, _)| method == "confirm");
        let made = asked
            .iter()
            .find(|(method, _)| method == "schedules.create");
        assert_eq!(
            (is_error, carded, made.is_some()),
            (!takes, takes, takes),
            "{text}"
        );
        match made {
            Some((_, args)) => assert_eq!(args["draft"]["precheck"], "test -f ready"),
            None => assert!(text.contains("Update Momo on it"), "{text}"),
        }
    }
}

#[tokio::test]
async fn an_agent_removes_a_paired_schedules_precheck_by_naming_an_empty_one() {
    let mut state = family();
    state["scheduleDevices"] = json!(["studio"]);
    state["manageEnabled"] = json!(true);
    state["devices"] = json!([{ "id": "studio", "name": "Studio", "state": "online" }]);
    let mut row = scheduled(
        "sch00004",
        "[agent] standup",
        json!({ "kind": "interval", "minutes": 60 }),
    );
    row["precheck"] = json!("test -f ready");
    let (control, asked) = rig(
        state,
        Caps::default(),
        main_of(move |method, _| {
            (method == "schedules.command").then(|| {
                json!({ "schedules": [row], "runs": [], "nextRuns": {}, "devicePrechecks": true })
            })
        }),
    );
    for (change, sent) in [
        (json!({ "precheck": "" }), Value::Null),
        (json!({ "name": "daily" }), json!("test -f ready")),
    ] {
        let mut args = json!({ "action": "update", "id": "sch00004", "device": "Studio" });
        args.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let (text, is_error) = run(&control, "momo_schedule", args).await;
        assert!(!is_error, "{text}");
        let asked = asked.lock().unwrap();
        let (_, saved) = asked
            .iter()
            .rfind(|(method, args)| {
                method == "schedules.command" && args["request"]["action"] == "save"
            })
            .unwrap();
        assert_eq!(saved["request"]["draft"].get("precheck"), Some(&sent));
    }
}

#[tokio::test]
async fn the_review_board_lists_what_waits_and_what_each_session_cost() {
    let mut state = family();
    state["tabs"][2]["busy"] = json!(true);
    state["tabs"][2]["busySince"] = json!(1_700_000_000_000u64);
    let (control, _) = rig(
        state,
        Caps::default(),
        main_of(|method, args| match method {
            "branchFacts" if branch_of(args) == "omp/agent/b" => Some(facts("omp/agent/b", 1)),
            "command" => match args["command"]["type"].as_str() {
                Some("get_session_stats") => Some(
                    json!({ "success": true, "data": { "cost": 0.5, "history": { "cost": 1.25 } } }),
                ),
                Some("get_session_spend") => Some(
                    json!({ "success": true, "data": { "providers": { "a": { "billing": "metered", "cost": 1 }, "b": { "billing": "subscription", "cost": 0.25 }, "c": { "billing": "metered", "cost": 0 } } } }),
                ),
                _ => None,
            },
            _ => None,
        }),
    );
    let review = control.review("main0001").await.unwrap();
    let items = review["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["tabId"], "alpha001");
    assert_eq!(items[0]["state"], "needs-review");
    assert_eq!(items[0]["branch"], "omp/agent/a");
    assert_eq!(items[0]["commitsAhead"], 2);
    assert_eq!(items[0]["files"], 2);
    assert_eq!(items[0]["added"], 15);
    assert_eq!(items[0]["answer"], "Alpha is done: tests pass");
    assert_eq!(items[1]["state"], "running");
    assert_eq!(items[1]["runningSince"], json!(1_700_000_000_000u64));
    assert_eq!(items[1]["uncommitted"], 1);
    let usage = &review["usage"];
    assert_eq!(usage["/s/a.jsonl"]["cost"], 1.25);
    assert_eq!(
        usage["/s/a.jsonl"]["split"],
        json!({ "charged": 1.0, "estimate": 0.25 })
    );
    // The caller's own journal is part of the family's cost.
    assert_eq!(usage["/s/boss.jsonl"]["cost"], 1.25);
    assert_eq!(
        control.review_items("main0001").await.unwrap(),
        review["items"]
    );

    // A running child's step and cost are read again between full reviews; the rest stays as sent.
    let live = control
        .live_review("main0001", review.clone(), Some(vec!["beta0002".into()]))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(live["items"][0], review["items"][0]);
    assert_eq!(live["usage"]["/s/b.jsonl"]["cost"], 1.25);
    assert!(
        control
            .live_review("main0001", review, Some(vec!["alpha001".into()]))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_merged_clean_child_is_no_review_item_but_a_conflict_one_is() {
    let (control, _) = rig(
        family(),
        Caps::default(),
        main_of(|method, args| {
            (method == "branchFacts").then(|| {
                let mut facts = facts(&branch_of(args), 0);
                facts["merged"] = json!(true);
                facts
            })
        }),
    );
    assert_eq!(
        control.review("main0001").await.unwrap()["items"],
        json!([])
    );
    control
        .mem()
        .conflicts
        .insert("beta0002".into(), vec!["a.ts".into(), "b.ts".into()]);
    let review = control.review("main0001").await.unwrap();
    // Merged and clean: still nothing to review, and its conflict note is dropped.
    assert_eq!(review["items"], json!([]));
    assert!(control.mem().conflicts.is_empty());
}

#[tokio::test]
async fn family_edits_read_each_childs_turn_and_each_closed_childs_file_once() {
    let mut state = family();
    state["tabs"][2]["status"] = json!("asleep");
    state["tabs"][2]["cwd"] = json!("/worktree/asleep");
    state["closedChildren"] = json!([
        { "path": "/s/old.jsonl", "openedBySession": "/s/boss.jsonl", "title": "Old", "cwd": "/worktree/closed", "closedAt": 2000 },
        { "path": "/s/older.jsonl", "openedBySession": "/s/boss.jsonl", "title": "Older", "cwd": "/repo", "closedAt": 500 },
        { "path": "/s/a.jsonl", "openedBySession": "/s/boss.jsonl", "title": "Open still", "cwd": "/repo", "closedAt": 3000 },
    ]);
    let edit = |id: &str, at: u64| {
        json!([
            { "role": "user", "content": "go", "timestamp": at },
            { "role": "assistant", "content": [{ "type": "toolCall", "id": id, "name": "edit", "arguments": { "path": "a" } }, { "type": "text", "text": "x" }], "timestamp": at + 1 },
            { "role": "toolResult", "toolCallId": id, "toolName": "edit", "content": [], "timestamp": at + 2 },
        ])
    };
    let stored_reads = Arc::new(Mutex::new(0));
    let reads = stored_reads.clone();
    let (control, _) = rig(
        state,
        Caps::default(),
        main_of(move |method, args| match method {
            "storedMessages" => {
                *reads.lock().unwrap() += 1;
                Some(if args["session"]["path"] == "/s/old.jsonl" {
                    edit("c1", 100)
                } else {
                    edit("c2", 200)
                })
            }
            "command" => match args["command"]["type"].as_str() {
                Some("get_turn_edits") => Some(
                    json!({ "success": true, "data": { "cwd": "/repo", "startedAt": 1, "endedAt": 2, "messages": [] } }),
                ),
                Some("get_git_unlanded") => Some(
                    json!({ "success": true, "data": { "branch": "b", "target": "main", "files": [], "truncated": false } }),
                ),
                _ => None,
            },
            _ => None,
        }),
    );
    let first = control
        .family_edits("main0001", Some(1000.0))
        .await
        .unwrap();
    let members = first["members"].as_array().unwrap();
    assert_eq!(members.len(), 3, "{first}");
    assert_eq!(members[0]["key"], "/s/a.jsonl");
    assert_eq!(members[0]["live"], false);
    assert_eq!(members[0]["edits"]["cwd"], "/repo");
    assert_eq!(members[0]["unlanded"]["target"], "main");
    // Asleep: read from its saved file, and no git read.
    assert_eq!(members[1]["key"], "/s/b.jsonl");
    assert_eq!(members[1]["edits"]["cwd"], "/worktree/asleep");
    assert_eq!(members[1]["edits"]["messages"].as_array().unwrap().len(), 2);
    assert_eq!(members[1]["unlanded"], Value::Null);
    // Closed since `since`: its last turn only; a close before it, or one still open, is left out.
    assert_eq!(members[2]["key"], "/s/old.jsonl");
    assert_eq!(members[2]["edits"]["cwd"], "/worktree/closed");
    assert_eq!(members[2]["edits"]["startedAt"], 100);
    assert_eq!(members[2]["edits"]["endedAt"], 102);
    let before = *stored_reads.lock().unwrap();
    control
        .family_edits("main0001", Some(1000.0))
        .await
        .unwrap();
    // The closed child's turn never changes: read once. The asleep child's file is read again.
    assert_eq!(*stored_reads.lock().unwrap(), before + 1);
    assert_eq!(
        control.family_edits("main0001", None).await.unwrap()["members"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn stored_edits_resolve_relative_paths_in_the_owner_not_the_session_index() {
    let row = super::super::types::StoredSession {
        path: "/s/asleep.jsonl".into(),
        cwd: "/original".into(),
        ..Default::default()
    };
    let (control, _) = rig(
        family(),
        Caps::default(),
        main_of(|method, args| {
            (method == "storedMessages" && args["session"]["cwd"] == "/original").then(|| {
                json!([{ "role": "assistant", "content": [
                    { "type": "toolCall", "name": "edit", "arguments": { "path": "src/app.ts" } }
                ] }])
            })
        }),
    );
    let edits = control.stored_edits(&row, "/current").await.unwrap();
    assert_eq!(edits["cwd"], "/current");
    assert_eq!(
        edits["messages"][0]["content"][0]["arguments"]["path"],
        "src/app.ts"
    );
}

#[tokio::test]
async fn model_roles_for_a_bot_skip_an_unsupported_host_session() {
    let mut state = family();
    for tab in state["tabs"].as_array_mut().unwrap() {
        tab["backend"] = json!({"kind":"direct_api", "provider":"open_ai"});
    }
    let (control, asked) = rig(state, Caps::default(), main_of(|_, _| None));
    let models = control
        .bots_command(json!({"action":"createModels","callerTabId":"main0001"}))
        .await;
    assert!(!asked.lock().unwrap().iter().any(|(method, args)| {
        method == "command" && args["command"]["type"] == "get_model_roles"
    }));
    assert_eq!(models.unwrap(), json!({"roles":[]}));
}

#[tokio::test]
async fn create_models_reads_only_model_roles_on_the_selected_computer() {
    let mut state = family();
    state["devices"] = json!([{"id":"dev-studio","name":"Studio","state":"online"}]);
    state["tabs"]
        .as_array_mut()
        .unwrap()
        .push(tab("studio001", json!({"device":"dev-studio"})));
    state["windowOf"]["studio001"] = json!("w");
    let (control, _) = rig(
        state,
        Caps::default(),
        main_of(|method, args| {
            (method == "command").then(|| {
                assert_eq!(args["command"], json!({"type":"get_model_roles"}));
                json!({"success": true, "data": {"servedBy":args["tabId"]}})
            })
        }),
    );
    let mut request = json!({"action":"createModels","callerTabId":"main0001"});
    assert_eq!(
        control.bots_command(request.clone()).await.unwrap()["servedBy"],
        "main0001"
    );
    request["device"] = json!("dev-studio");
    assert_eq!(
        control.bots_command(request.clone()).await.unwrap()["servedBy"],
        "studio001"
    );
    request["device"] = json!("Studio");
    assert!(control.bots_command(request.clone()).await.is_err());
    assert!(
        control
            .bots_from(request, "dev-b", "MacBook", None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_bot_home_diagnostic_bundle_defaults_to_its_own_visible_tab() {
    for hidden in [false, true] {
        let mut state = family();
        state["tabs"][0]["botChatId"] = json!("ada");
        state["tabs"][0]["hidden"] = json!(hidden);
        let (control, asked) = rig(
            state,
            Caps {
                app_ports: true,
                ..Default::default()
            },
            main_of(|method, args| {
                (method == "appPorts.invoke").then(|| {
                    assert_eq!(args["channel"], "sessions:dump-bundle");
                    assert_eq!(
                        args["args"],
                        json!([{
                            "tabId":"main0001","forAgent":true,"anonymized":true,
                            "destination":{"kind":"downloads"}
                        }])
                    );
                    json!({"ok":true,"path":"/out.zip","files":["momo-diagnostics.txt"],
                        "anonymized":true,"diagnosticsOnly":true})
                })
            }),
        );
        let (text, error) = run(
            &control,
            "momo_app",
            json!({"action":"sessions.dump_bundle"}),
        )
        .await;
        assert_eq!(error, hidden, "{text}");
        if hidden {
            assert!(text.contains("hid"), "{text}");
            assert!(
                !asked
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(m, _)| m == "appPorts.invoke")
            );
        } else {
            assert!(
                text.contains("/out.zip") && text.contains("no transcript"),
                "{text}"
            );
        }
    }
}

#[tokio::test]
async fn project_discovery_resolves_a_paired_host_before_reading_its_sidebar() {
    let mut state = family();
    state["devices"] = json!([{"id":"mini1","name":"맥미니","state":"online"},{"id":"away1","name":"맥북","state":"offline"}]);
    let (control, asked) =
        rig(
            state,
            Caps {
                app_ports: true,
                ..Default::default()
            },
            main_of(|method, args| {
                (method == "appPorts.invoke").then(|| {
                assert_eq!(args["args"], json!([{"action":"get","registeredOnly":true},"mini1"]));
                json!({"projects":[{"path":"/sample"},{"path":"/foreign"}],"foreign":["/foreign"]})
            })
            }),
        );
    for (name, expected, fails) in [
        ("맥미니", "sample", false),
        ("맥북", "offline", true),
        ("unknown", "No paired device", true),
    ] {
        let (text, error) = run(
            &control,
            "momo_app",
            json!({"action":"sidebar.projects","args":{"device":name,"rows":true}}),
        )
        .await;
        assert_eq!(error, fails, "{text}");
        assert!(text.contains(expected), "{text}");
        assert!(!text.contains("/foreign"));
    }
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "appPorts.invoke")
            .count(),
        1
    );
}

#[tokio::test]
async fn an_app_action_runs_a_command_on_another_computer_in_one_background_session() {
    let mut state = family();
    state["devices"] = json!([{ "id": "dev-studio", "name": "Studio", "state": "online" }]);
    // The background session it opens is a tab of that computer main lists but agents never see.
    state["tabs"].as_array_mut().unwrap().push(tab(
        "util0001",
        json!({ "device": "dev-studio", "hidden": true }),
    ));
    state["windowOf"]["util0001"] = json!("w");
    let (control, asked) = rig(
        state,
        Caps::default(),
        main_of(|method, args| match method {
            "spawn" => Some(json!({ "tabId": "util0001" })),
            "command" => {
                Some(json!({ "success": true, "data": { "echo": args["command"]["type"] } }))
            }
            _ => None,
        }),
    );
    let response = control
        .rpc_on("main0001", "Studio", &json!({ "type": "get_state" }))
        .await
        .unwrap();
    assert_eq!(response.data, Some(json!({ "echo": "get_state" })));
    let asked = asked.lock().unwrap().clone();
    let methods: Vec<&str> = asked.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(methods, ["spawn", "command", "deleteSession"], "{asked:?}");
    assert_eq!(
        asked[0].1,
        json!({ "callerTabId": "main0001", "request": { "device": "dev-studio" } })
    );
    assert_eq!(asked[1].1["tabId"], "util0001");
    assert_eq!(asked[1].1["timeoutMs"], 30_000);
    assert_eq!(
        asked[2].1,
        json!({ "callerTabId": "main0001", "tabId": "util0001" })
    );
    assert!(control.mem().utility_tabs.is_empty());
    assert!(control.mem().closing.is_empty());
}

/// `usage.read` / `models.list` with `device`: an omp tab of that computer answers before a Claude Code or
/// Antigravity tab, and with no omp tab there at all the provider CLI tab that is up takes it (main answers it from
/// its host, `local/agent-host.ts`), never a background session nobody needs.
#[tokio::test]
async fn a_command_on_another_computer_prefers_its_omp_tab_and_takes_a_provider_cli_tab_when_none_is_up()
 {
    let claude = json!({ "kind": "provider_cli", "provider": "claude_code" });
    let antigravity = json!({ "kind": "provider_cli", "provider": "antigravity" });
    let served = |state: Value| async move {
        let (control, asked) = rig(
            state,
            Caps::default(),
            main_of(|method, args| {
                (method == "command")
                    .then(|| json!({ "success": true, "data": { "servedBy": args["tabId"] } }))
            }),
        );
        let response = control
            .rpc_on("main0001", "local", &json!({ "type": "get_usage" }))
            .await
            .unwrap();
        let methods: Vec<String> = asked
            .lock()
            .unwrap()
            .iter()
            .map(|(m, _)| m.clone())
            .collect();
        assert_eq!(methods, ["command"], "no background session opens");
        response.data.unwrap()["servedBy"].clone()
    };
    // The caller runs Claude Code, another tab runs omp: the omp tab answers.
    let mut state = family();
    state["tabs"][0]["backend"] = claude.clone();
    assert_eq!(served(state.clone()).await, "alpha001");
    // Zero omp tabs: the caller's own provider CLI tab answers.
    state["tabs"][1]["backend"] = antigravity.clone();
    state["tabs"][2]["backend"] = antigravity;
    assert_eq!(served(state).await, "main0001");
}

#[tokio::test]
async fn an_app_action_without_app_ports_says_so_and_the_catalog_lists_with_them() {
    let (control, _) = rig(family(), Caps::default(), main_of(|_, _| None));
    let (text, is_error) = run(&control, "momo_app", json!({ "action": "settings.get" })).await;
    assert!(is_error);
    assert_eq!(text, "App actions are not available here.");
    assert!(control.mem().app_runs.is_empty());
    let caps = Caps {
        app_ports: true,
        ..Caps::default()
    };
    let (control, _) = rig(family(), caps, main_of(|_, _| None));
    let (text, is_error) = run(&control, "momo_app_list", json!({ "area": "settings" })).await;
    assert!(!is_error, "{text}");
    assert!(text.contains("settings.get"), "{text}");
    let (text, is_error) = run(&control, "momo_app", json!({ "action": "no.such.action" })).await;
    assert!(is_error);
    assert!(text.contains("Unknown action"), "{text}");
}

// ---- pure cuts against the TypeScript ---------------------------------------------------------------------------

fn captured(name: &str) -> Vec<Value> {
    let table: Value =
        serde_json::from_str(include_str!("captured.json")).expect("captured.json is JSON");
    table[name]
        .as_array()
        .unwrap_or_else(|| panic!("no table {name}"))
        .clone()
}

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

#[test]
fn a_turn_s_edit_calls_are_cut_as_the_typescript_cut_them() {
    for (index, case) in captured("turnEdits").iter().enumerate() {
        let messages = serde_json::value::to_raw_value(&case["in"][0]).unwrap();
        let got = saved_edits(&messages, case["in"][1].as_str().unwrap()).unwrap();
        assert!(
            same(&got, &case["out"]),
            "turnEdits case {index}\n got  {got}\n want {}",
            case["out"]
        );
    }
}

#[test]
fn saved_results_follow_their_call_and_only_a_nullish_end_uses_the_prompt_time() {
    let call = json!({"type": "toolCall", "name": "write", "id": "x"});
    let assistant = json!({"role": "assistant", "timestamp": null, "content": [call]});
    let result = json!({"role": "toolResult", "toolCallId": "x", "extra": {"kept": true}});
    for (last, ended) in [
        (json!({"role": "custom"}), json!(42)),
        (json!({"role": "custom", "timestamp": null}), json!(42)),
        (
            json!({"role": "custom", "timestamp": "invalid"}),
            Value::Null,
        ),
        (json!({"role": "custom", "timestamp": false}), Value::Null),
    ] {
        let rows = json!([
            {"role": "user", "timestamp": 42},
            result,
            assistant,
            result,
            last
        ]);
        let raw = serde_json::value::to_raw_value(&rows).unwrap();
        assert_eq!(
            saved_edits(&raw, "/r").unwrap(),
            json!({"cwd": "/r", "startedAt": 42, "endedAt": ended, "messages": [assistant, result]})
        );
    }
}

#[test]
fn spend_is_split_as_the_typescript_split_it() {
    for (index, case) in captured("costSplitOf").iter().enumerate() {
        let got = cost_split_of(case["in"][0].as_object().unwrap());
        assert!(
            same(
                &json!({ "charged": got.charged, "estimate": got.estimate }),
                &case["out"]
            ),
            "costSplitOf case {index}"
        );
    }
}

#[test]
fn commands_get_the_windows_the_typescript_gave_them() {
    for (index, case) in captured("timeoutForCommand").iter().enumerate() {
        let got = command_timeout(case["in"][0].as_str().unwrap());
        assert_eq!(
            got.map(|ms| json!(ms)),
            case["out"].as_u64().map(|ms| json!(ms)),
            "timeoutForCommand case {index}: {}",
            case["in"][0]
        );
    }
}

/// Claude Code says nothing while it compacts: the command waits past the bound that ends the turn, so the backend's
/// own end is the answer and never this wait's.
#[test]
fn a_compaction_outlives_the_longest_silence_its_backend_is_allowed() {
    let silence = crate::agent::backends::claude_cli::DEFAULT_TOOL_IDLE_TIMEOUT.as_millis();
    assert!(u128::from(command_timeout("compact").unwrap()) >= silence + 60_000);
}

// ---- bots and items ---------------------------------------------------------------------------------------------------

/// A folder of the test's own, gone when it drops.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Scratch {
        // macOS often spells the temporary directory through the /var symlink.
        let root = crate::fs::disk::make_temp_dir("momo-bots-").unwrap();
        Scratch(crate::fs::disk::spelled(&root.canonicalize().unwrap()).into())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The ids of the reports main was asked to hand over, and which of them the fake bridge took as new (it drops an id
/// it already holds, as the real one does).
type Mails = Arc<Mutex<Vec<(String, bool)>>>;

/// A fake main whose bridge keeps the mail ids it took, plus `extra`.
fn bots_main(
    mails: Mails,
    extra: impl Fn(&str, &Value) -> Option<Value> + Send + 'static,
) -> impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static {
    move |method, args| {
        if let Some(value) = extra(method, args) {
            return Ok(value);
        }
        match method {
            "args.parse" => Ok(json!({ "ok": true, "args": args["args"] })),
            "mail" => {
                let id = args["details"]["id"].as_str().unwrap_or("").to_owned();
                let mut mails = mails.lock().unwrap();
                let fresh = !mails.iter().any(|(known, new)| *known == id && *new);
                mails.push((id, fresh));
                let mut ack = json!({ "duplicate": !fresh, "journaled": true });
                if let Some(session) = args["details"].get("itemSession") {
                    ack["itemSession"] = session.clone();
                }
                Ok(ack)
            }
            "command" => match args["command"]["type"].as_str() {
                Some("prompt") | Some("agent_control_bot") => Ok(json!({ "success": true })),
                Some("agent_control_aside") => {
                    Ok(json!({"success":false, "error":"Unknown command: agent_control_aside"}))
                }
                Some("get_state") => {
                    Ok(json!({ "success": true, "data": { "isStreaming": false } }))
                }
                _ => Ok(json!({ "success": false, "error": "no" })),
            },
            "stored" => Ok(json!([])),
            "schedules.command" => Ok(json!({ "schedules": [] })),
            // A bot's folder moved: each session lands in `<to>/.moved/` (stock files it under the new folder's dir).
            "bots.relocate" => {
                let to = args["to"].as_str().unwrap_or("");
                let moved: serde_json::Map<String, Value> = args["sessions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|session| (session.to_owned(), json!(moved_to(to, session))))
                    .collect();
                Ok(Value::Object(moved))
            }
            // The tab that holds the bot's chat now.
            "reach" => Ok(json!("bot1")),
            // A fresh worker would start on omp (the open's capability check).
            "spawnBackend" => Ok(json!({ "kind": "omp" })),
            _ => Ok(Value::Null),
        }
    }
}

/// Reports each id was delivered as new (the bridge's own count).
fn delivered(mails: &Mails, id: &str) -> usize {
    mails
        .lock()
        .unwrap()
        .iter()
        .filter(|(known, new)| known == id && *new)
        .count()
}

fn bot_files(root: &Scratch) -> Files {
    Files {
        mail_outbox: Some(super::super::JournalFile::default()),
        bots_root: Some(root.0.clone()),
        momo_home: Some(root.0.clone()),
        items: Some(root.0.join("items.json")),
        ..Files::default()
    }
}

/// The caller `main0001`, the bot Ada's chat `bot1` in `folder` and a sender `send1` that reports to it.
fn bot_world(folder: &str) -> Value {
    json!({
        "enabled": true,
        "manageEnabled": true,
        "scheduleDevices": [""],
        "tabs": [
            tab("main0001", json!({ "title": "Boss", "sessionPath": "/s/boss.jsonl" })),
            tab("bot1", json!({ "title": "Ada chat", "cwd": folder, "sessionPath": "/s/bot.jsonl" })),
            tab("send1", json!({ "title": "Sender", "sessionPath": "/s/sender.jsonl" })),
            tab("work1", json!({ "title": "Work", "sessionPath": "/s/work.jsonl" })),
        ],
        "windowOf": { "main0001": "w", "bot1": "w", "send1": "w", "work1": "w" },
    })
}

/// Where the fake main's `bots.relocate` puts `session` when the bot's folder moved to `to`.
fn moved_to(to: &str, session: &str) -> String {
    format!(
        "{to}/.moved/{}",
        session.rsplit('/').next().unwrap_or(session)
    )
}

/// Makes the bot Ada, shows main a world where `bot1` runs in its folder and lets the bot see its chat.
async fn ada(
    root: &Scratch,
    mails: Mails,
    extra: impl Fn(&str, &Value) -> Option<Value> + Send + 'static,
) -> (AgentControl, Asked, String) {
    ada_in(root, &bot_files(root), mails, extra).await
}

/// `ada` over the journals in `files`.
async fn ada_in(
    root: &Scratch,
    files: &Files,
    mails: Mails,
    extra: impl Fn(&str, &Value) -> Option<Value> + Send + 'static,
) -> (AgentControl, Asked, String) {
    let folder = root.0.join("Ada").to_string_lossy().into_owned();
    let (control, asked) = rig_files(
        bot_world(&folder),
        Caps::default(),
        files,
        bots_main(mails, extra),
    );
    let (text, is_error) = run(
        &control,
        "momo_bot",
        json!({ "action": "create", "name": "Ada" }),
    )
    .await;
    assert!(!is_error, "{text}");
    assert!(text.contains(&folder), "{text}");
    control.observe_bots();
    let bot = control.bot_named("Ada").unwrap();
    (control, asked, bot.id)
}

fn report(id: &str) -> Value {
    json!({ "id": id, "from": "send1", "fromTitle": "Sender", "kind": "note", "text": id })
}

const NOTE: crate::agentctl::rules::mail::MailDelivery =
    crate::agentctl::rules::mail::MailDelivery {
        trigger_turn: false,
        aside: false,
    };

#[tokio::test]
async fn bot_restart_self_is_limited_to_the_calling_live_chat() {
    let root = Scratch::new();
    let folder = root.0.join("Ada").to_string_lossy().into_owned();
    let mut state = bot_world(&folder);
    state["tabs"][1]["laneTab"] = json!("ada-lane");
    state["tabs"][1]["busy"] = json!(true);
    let (control, asked) = rig_files(
        state,
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), |_, _| None),
    );
    let bot = control.create_bot("Ada", None, None).unwrap();
    control.observe_bots();
    let restart = json!({"action":"restart_self"});
    for (tab, args) in [
        ("main0001", restart.clone()),
        ("bot1", json!({"action":"restart_self","bot":"Ada"})),
        ("bot1", json!({"action":"restart_self","session":"send1"})),
    ] {
        assert!(control.run(tab, "momo_bot", args, None).await.is_error);
    }
    let answer = control.run("bot1", "momo_bot", restart.clone(), None).await;
    assert!(!answer.is_error, "{}", answer.text);
    control
        .change_bot(&bot.id, |bot| bot.paused = true)
        .unwrap();
    assert!(
        control
            .run("bot1", "momo_bot", restart, None)
            .await
            .is_error
    );
    let calls: Vec<_> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == "bots.restartSelf")
        .map(|(_, args)| args.clone())
        .collect();
    assert_eq!(
        calls,
        [json!({"tabId":"bot1","laneTab":"ada-lane","sessionPath":"/s/bot.jsonl","botId":bot.id})]
    );
}

#[tokio::test]
async fn a_bot_is_made_in_its_own_folder_and_its_first_chat_becomes_its_home_once() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Mails::default(), |_, _| None).await;
    control.items_legacy_audience(true, false);
    assert!(root.0.join("Ada").is_dir());
    let bot = control.bot_named("ada").unwrap();
    assert_eq!(bot.home.as_deref(), Some("/s/bot.jsonl"));
    assert_eq!(bot.sessions, vec!["/s/bot.jsonl"]);
    assert_eq!(bot.stale_days, Some(7.0));
    // A second bot of the same name is refused; one with another name gets a folder of its own.
    let (text, is_error) = run(
        &control,
        "momo_bot",
        json!({ "action": "create", "name": "ada" }),
    )
    .await;
    assert!(is_error && text.contains("already a bot"), "{text}");
    std::fs::create_dir_all(root.0.join("bo")).unwrap();
    let (text, _) = run(
        &control,
        "momo_bot",
        json!({ "action": "create", "name": "Bo" }),
    )
    .await;
    assert!(
        text.contains(&*root.0.join("Bo-2").to_string_lossy()),
        "{text}"
    );
    // An offer makes nothing: the owner's Create bot on its card does; a taken name cannot be offered.
    let (text, is_error) = run(
        &control,
        "momo_bot",
        json!({ "action": "offer", "name": "Cy", "text": "Watches the release." }),
    )
    .await;
    assert!(!is_error && text.contains("Create bot"), "{text}");
    assert!(control.bot_named("Cy").is_err());
    let (text, is_error) = run(
        &control,
        "momo_bot",
        json!({ "action": "offer", "name": "Ada" }),
    )
    .await;
    assert!(is_error && text.contains("already exists"), "{text}");
    // Another chat joins; the home stays the first.
    let mut world = bot_world(&root.0.join("Ada").to_string_lossy());
    world["tabs"][3]["cwd"] = json!(root.0.join("Ada").to_string_lossy());
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    control.observe_bots();
    let bot = control.bot_named("Ada").unwrap();
    assert_eq!(bot.home.as_deref(), Some("/s/bot.jsonl"));
    assert_eq!(bot.sessions, vec!["/s/bot.jsonl", "/s/work.jsonl"]);
    let (text, _) = run(&control, "momo_bot", json!({ "action": "list" })).await;
    assert!(text.contains("- Ada (id "), "{text}");
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "botsChanged")
    );
}

#[tokio::test]
async fn a_paused_bot_holds_its_mail_and_a_resume_hands_each_held_report_over_once() {
    let root = Scratch::new();
    let mails = Mails::default();
    let (control, _, _) = ada(&root, mails.clone(), |_, _| None).await;
    let (text, is_error) = run(
        &control,
        "momo_bot",
        json!({ "action": "pause", "bot": "Ada" }),
    )
    .await;
    assert!(!is_error, "{text}");
    control
        .host
        .mail("bot1", "m1", &report("m1"), NOTE)
        .await
        .unwrap();
    control.redeliver_mail_now().await;
    assert_eq!(delivered(&mails, "m1"), 0, "held while paused");
    assert_eq!(
        control
            .host
            .outbox()
            .unwrap()
            .kept_for("/s/bot.jsonl")
            .len(),
        1
    );
    // Two resumes and a new report, all at once: each report reaches the chat once.
    let resume = json!({ "action": "resume", "bot": "Ada" });
    let m2 = report("m2");
    let (first, second, sent) = tokio::join!(
        control.run("main0001", "momo_bot", resume.clone(), None),
        control.run("main0001", "momo_bot", resume, None),
        control.host.mail("bot1", "m2", &m2, NOTE),
    );
    assert!(
        !first.is_error && !second.is_error,
        "{} / {}",
        first.text,
        second.text
    );
    sent.unwrap();
    control.redeliver_mail_now().await;
    control.redeliver_mail_now().await;
    assert_eq!(delivered(&mails, "m1"), 1);
    assert_eq!(delivered(&mails, "m2"), 1);
    assert!(control.host.outbox().unwrap().pending().is_empty());
}

/// Reopen an actual outbox against the synthetic receiving lane in agent_lane/mail.rs.
pub(crate) fn mail_sender(
    file: &Path,
    deleted: bool,
    receive: impl Fn(&Value) -> Result<Value, String> + Send + 'static,
) -> AgentControl {
    mail_sender_with_upload(
        file,
        deleted,
        false,
        None,
        system_clock(),
        || "/up/result.txt".into(),
        receive,
    )
}

pub(crate) fn mail_sender_with_upload(
    file: &Path,
    deleted: bool,
    restored: bool,
    uncommitted: Option<Arc<std::sync::atomic::AtomicU32>>,
    clock: Clock,
    upload: impl Fn() -> String + Send + 'static,
    receive: impl Fn(&Value) -> Result<Value, String> + Send + 'static,
) -> AgentControl {
    let files = Files {
        mail_outbox: Some(super::super::JournalFile {
            file: Some(file.to_owned()),
        }),
        ..Default::default()
    };
    let mut world = bot_world("/ada");
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    world["tabs"][3]["autoClosable"] = json!(true);
    world["tabs"][3]["looked"] = json!(true);
    world["tabs"][3]["lastRun"] = json!({"id":1, "stopReason":"stop", "reply":"Result: ok"});
    if restored {
        world["tabs"][3]["tabId"] = json!("work9");
        world["tabs"][3]["formerIds"] = json!(["work1"]);
        world["parents"] = json!({"work9":{"callerTabId":"bot1"}});
        world["windowOf"].as_object_mut().unwrap().remove("work1");
        world["windowOf"]["work9"] = json!("w");
    }
    if uncommitted.is_some() {
        world["tabs"][3]["worktree"] = worktree("omp/agent/a");
    }
    let main = main_of(|_, _| None);
    let (control, _) = rig_files_at(
        world.clone(),
        Caps::default(),
        &files,
        clock,
        move |method, args| match method {
            "mail" => receive(args),
            "branchFacts" => Ok(facts(
                &branch_of(args),
                uncommitted
                    .as_ref()
                    .map_or(0, |dirty| dirty.load(Ordering::Relaxed)),
            )),
            "command" if args["command"]["type"] == "agent_control_attachment" => {
                let path = &args["command"]["path"];
                if path == "/w/image.png" {
                    return Ok(
                        json!({"success":true, "data":{"name":"image.png", "mimeType":"image/png",
                        "dataBase64":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII="}}),
                    );
                }
                let name = if path == "/w/renamed.txt" {
                    "renamed.txt"
                } else {
                    "result.txt"
                };
                let bytes = if path == "/w/edited.txt" {
                    "ZWRpdGVk"
                } else {
                    "c2FtcGxl"
                };
                Ok(
                    json!({"success":true, "data":{"name":name, "mimeType":"text/plain", "dataBase64":bytes}}),
                )
            }
            "land" => Ok(json!({"ok":true, "path":upload()})),
            _ => main(method, args),
        },
    );
    control
        .host
        .attachments
        .put_now(&Arc::new(b"sample".to_vec()))
        .unwrap();
    if deleted {
        let worker = control.fated(&control.host.state().tabs[3], None);
        control.fates().deleted(worker, "throwaway", None);
        world["tabs"].as_array_mut().unwrap().remove(3);
        crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    }
    control
}

async fn repeat_after_note(tab: &str, linked: bool, remote: bool, changed: bool) {
    let dir = tempfile::tempdir().unwrap();
    let deliveries = Arc::new(AtomicU64::new(0));
    let count = deliveries.clone();
    let sender = mail_sender(&dir.path().join("outbox.json"), false, move |_| {
        count.fetch_add(1, Ordering::Relaxed);
        Ok(json!({"duplicate":false,"journaled":false}))
    });
    let mut done = json!({"kind":"done","id":"id1","text":"Result: ok"});
    for args in [
        done.clone(),
        json!({"kind":"note","id":"id2","text":"note"}),
    ] {
        let posted = sender.run("work1", "momo_report", args, None).await;
        assert!(!posted.is_error, "{}", posted.text);
    }
    if tab != "work1" || remote {
        let mut world = bot_world("/ada");
        world["tabs"][3]["tabId"] = json!(tab);
        world["parents"] = json!({(tab):{"callerTabId":"bot1"}});
        world["windowOf"][tab] = json!("w");
        if linked {
            world["tabs"][3]["formerIds"] = json!(["work1"]);
        }
        if remote {
            world["tabs"][3]["device"] = json!("other-host");
        }
        crate::ports::apply_state(sender.host.port(), 1, &world.to_string()).unwrap();
    }
    if changed {
        done["text"] = json!("Changed");
    }
    let retry = sender.run(tab, "momo_report", done, None).await;
    if changed || remote || !linked {
        assert!(
            retry.is_error && retry.text.contains("already names another report"),
            "{}",
            retry.text
        );
        assert!(!sender.mailbox.dispatch_finished(tab, "bot1"));
        assert_eq!(
            sender.mailbox.state("work1", "bot1").unwrap().last.text,
            "note"
        );
    } else {
        assert!(
            !retry.is_error && retry.text.contains("already delivered"),
            "{}",
            retry.text
        );
        assert!(sender.mailbox.dispatch_finished(tab, "bot1"));
    }
    assert_eq!(deliveries.load(Ordering::Relaxed), 2);
    sender.host.port().close();
}

#[tokio::test]
async fn done_history_changed_body_after_note() {
    repeat_after_note("work1", false, false, true).await;
}

#[tokio::test]
async fn done_history_unlinked_tab_after_note() {
    repeat_after_note("work9", false, false, false).await;
}

#[tokio::test]
async fn done_history_other_device_after_note() {
    repeat_after_note("work9", true, true, false).await;
}

#[tokio::test]
async fn done_history_linked_tab_finishes_after_note() {
    repeat_after_note("work9", true, false, false).await;
}

#[tokio::test]
async fn delayed_done_keeps_the_result_but_drops_obsolete_board_and_deleted_session_advice() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Mails::default(), |_, _| None).await;
    let (_, error) = run(&control, "momo_bot", json!({"action":"pause","bot":"Ada"})).await;
    assert!(!error);
    for (id, from, advice) in [
        (
            "deleted",
            "send1",
            "This child session ended its turn without calling momo_report.",
        ),
        (
            "silent",
            "work1",
            "This child session ended its turn without calling momo_report.",
        ),
        (
            "settled",
            "work1",
            "It was still working when it reported, so a momo_merge or collect then was early.",
        ),
        (
            "ordinary",
            "work1",
            "Judge it against the acceptance you gave.",
        ),
    ] {
        let details = json!({"id":id,"from":from,"kind":"done","text":"Result: ok"});
        let content = format!(
            "<momo-mail from=\"{from}\" kind=\"done\">\nResult: ok\n</momo-mail>\n{advice} momo_session_read #806 아직 working\nReady: #807"
        );
        control
            .host
            .mail(
                "bot1",
                &content,
                &details,
                crate::agentctl::rules::mail::delivery_for(
                    crate::agentctl::rules::mail::MailKind::Done,
                ),
            )
            .await
            .unwrap();
    }
    let state = control.host.state();
    let gone = control.fated(&state.tabs[2], None);
    control.fates().deleted(gone, "throwaway", None);
    let mut world = bot_world(&state.tabs[1].cwd);
    world["tabs"].as_array_mut().unwrap().remove(2);
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    let (_, error) = run(&control, "momo_bot", json!({"action":"resume","bot":"Ada"})).await;
    assert!(!error);
    let mails = mails_to(&asked, "bot1");
    assert_eq!(mails.len(), 4);
    for mail in mails {
        let text = mail["content"].as_str().unwrap();
        assert!(text.contains("Result: ok"));
        assert!(!text.contains("#806") && !text.contains("#807"), "{text}");
        if mail["details"]["from"] == "send1" {
            assert!(
                text.contains("deleted") && !text.contains("momo_session_read"),
                "{text}"
            );
        } else {
            assert!(text.contains("momo_session_read"), "{text}");
            match mail["details"]["id"].as_str().unwrap() {
                "silent" => assert!(
                    text.contains("without calling momo_report")
                        && text.contains("momo_session_send"),
                    "{text}"
                ),
                "settled" => assert!(
                    text.contains("still working when it reported") && text.contains("still idle"),
                    "{text}"
                ),
                _ => assert!(text.contains("Judge the report"), "{text}"),
            }
        }
    }
}

#[tokio::test]
async fn delayed_done_does_not_announce_an_obsolete_idle_turn() {
    use crate::agentctl::rules::mail::{Mail, MailKind, delivery_for, mail_details, mail_text};
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Mails::default(), |_, _| None).await;
    let (_, error) = run(&control, "momo_bot", json!({"action":"pause","bot":"Ada"})).await;
    assert!(!error);
    let old = "Work finished its turn and is idle now. Its earlier report on this dispatch stands; nothing new was reported.";
    for (id, from, dispatch) in [
        ("superseded", "work1", "d1"),
        ("current", "work1", "d2"),
        ("deleted", "send1", "d1"),
        ("busy", "main0001", "d1"),
        ("ordinary", "work1", "d1"),
    ] {
        let mut mail = Mail::new(id, from, "Work", "bot1", MailKind::Done, old, control.now());
        mail.dispatch = Some(dispatch.into());
        mail.instruction = Some(if id == "ordinary" {
            "Judge it against the acceptance you gave.".into()
        } else {
            "It was still working when it reported, so a momo_merge or collect then was early. Ready: #807".into()
        });
        control
            .host
            .mail(
                "bot1",
                &mail_text(&mail),
                &mail_details(&mail),
                delivery_for(MailKind::Done),
            )
            .await
            .unwrap();
    }
    control.mailbox.seed("work1", 2);
    control.mailbox.seed("main0001", 1);
    let state = control.host.state();
    control
        .fates()
        .deleted(control.fated(&state.tabs[2], None), "throwaway", None);
    let mut world = bot_world(&state.tabs[1].cwd);
    world["tabs"][0]["busy"] = json!(true);
    world["tabs"].as_array_mut().unwrap().remove(2);
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    let (_, error) = run(&control, "momo_bot", json!({"action":"resume","bot":"Ada"})).await;
    assert!(!error);
    let mails = mails_to(&asked, "bot1");
    assert_eq!(mails.len(), 5);
    for mail in mails {
        let id = mail["details"]["id"].as_str().unwrap();
        let text = mail["content"].as_str().unwrap();
        let body = mail["details"]["text"].as_str().unwrap();
        assert!(
            text.contains(body) && !text.contains("#807"),
            "{id}: {text}"
        );
        if id == "ordinary" {
            assert_eq!(body, old);
        } else if id == "current" {
            assert!(
                text.contains("still idle") && text.contains("momo_merge"),
                "{text}"
            );
        } else {
            assert!(
                !text.contains("is idle now")
                    && !text.contains("momo_merge")
                    && !text.contains("still idle"),
                "{id}: {text}"
            );
            assert!(!text.contains("momo_session_read"), "{id}: {text}");
        }
    }
}

#[tokio::test]
async fn a_send_to_a_paused_bot_is_refused_and_nothing_changes() {
    let root = Scratch::new();
    let (control, asked, id) = ada(&root, Mails::default(), |_, _| None).await;
    control
        .bots_command(json!({ "action": "update", "id": id, "paused": true }))
        .await
        .unwrap();
    assert_eq!(
        control.paused_bot_of("/s/bot.jsonl").as_deref(),
        Some("Ada")
    );
    let (text, is_error) = run(
        &control,
        "momo_session_send",
        json!({ "session": "bot1", "message": "hi" }),
    )
    .await;
    assert!(is_error && text.contains("The bot Ada is paused"), "{text}");
    let (text, is_error) = run(
        &control,
        "momo_session_send",
        json!({ "session": "bot:Ada", "message": "hi" }),
    )
    .await;
    assert!(is_error && text.contains("The bot Ada is paused"), "{text}");
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, args)| method == "command" && args["command"]["type"] == "prompt")
    );
}

#[tokio::test]
async fn deleting_a_bot_drops_its_held_mail_with_a_note_to_its_sender_and_removes_its_wakes() {
    let root = Scratch::new();
    let mails = Mails::default();
    let (control, asked, id) = ada(
        &root,
        mails.clone(),
        |method, args| {
            (method == "schedules.command" && args["request"]["action"] == "get").then(|| {
                let wake = |id: &str, session: &str| {
                    let mut row = scheduled(id, "wake", json!({ "kind": "interval", "minutes": 60 }));
                    row["wakeSession"] = json!(session);
                    row
                };
                json!({ "schedules": [wake("sch-bot", "/s/bot.jsonl"), wake("sch-other", "/s/sender.jsonl")] })
            })
        },
    )
    .await;
    control
        .bots_command(json!({ "action": "update", "id": id, "paused": true }))
        .await
        .unwrap();
    control
        .host
        .mail("bot1", "m1", &report("m1"), NOTE)
        .await
        .unwrap();
    control
        .host
        .mail("bot1", "m2", &report("m2"), NOTE)
        .await
        .unwrap();
    let expected = control
        .bots_command(json!({"action":"deletePreview","id":id}))
        .await
        .unwrap();
    let state = control
        .bots_command(json!({"action":"delete","id":id,"expected":expected}))
        .await
        .unwrap();
    assert_eq!(state["bots"], json!([]));
    assert!(!root.0.join("Ada").exists(), "the managed folder goes too");
    assert!(
        control
            .host
            .outbox()
            .unwrap()
            .kept_for("/s/bot.jsonl")
            .is_empty()
    );
    assert_eq!(delivered(&mails, "m1") + delivered(&mails, "m2"), 0);
    let notes: Vec<Value> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, args)| method == "mail" && args["tabId"] == "send1")
        .map(|(_, args)| args.clone())
        .collect();
    assert_eq!(notes.len(), 1, "one note per sender");
    assert!(
        notes[0]["content"]
            .as_str()
            .unwrap()
            .contains("The bot Ada was deleted")
    );
    assert_eq!(notes[0]["delivery"]["triggerTurn"], false);
    let deleted: Vec<Value> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, args)| {
            method == "schedules.command" && args["request"]["action"] == "delete"
        })
        .map(|(_, args)| args["request"]["id"].clone())
        .collect();
    assert_eq!(deleted, vec![json!("sch-bot")]);
}

#[tokio::test]
async fn bot_deletion_requires_the_files_in_the_confirmed_preview() {
    use crate::agentctl::journal::bots::BotRecord;

    let root = Scratch::new();
    let a = root.0.join("a.jsonl");
    let b = root.0.join("b.jsonl");
    std::fs::write(&a, b"A").unwrap();
    std::fs::write(&b, b"B").unwrap();
    let allowed = [a.clone(), b.clone()];
    let (control, asked) = rig_files(
        bot_world("/repo"),
        Caps::default(),
        &bot_files(&root),
        move |method, args| match method {
            "stored" => Ok(json!([])),
            "bots.cleanupSession" => {
                let path = Path::new(args["session"].as_str().unwrap());
                if !allowed.iter().any(|file| file == path) {
                    return Err(format!("unexpected cleanup target: {}", path.display()));
                }
                std::fs::remove_file(path).map_err(|e| e.to_string())?;
                Ok(Value::Null)
            }
            "schedules.command" => Ok(json!({"schedules":[]})),
            _ => Ok(Value::Null),
        },
    );
    control.bots().add(BotRecord {
        id: "ada".into(),
        name: "Ada".into(),
        folder: "/bots/ada".into(),
        sessions: vec![a.to_str().unwrap().into()],
        ..BotRecord::default()
    });
    let preview = || control.bots_command(json!({"action":"deletePreview","id":"ada"}));
    let delete = |expected: &Value| {
        control.bots_command(json!({"action":"delete","id":"ada","expected":expected}))
    };
    let first = preview().await.unwrap();
    assert_eq!(first["chats"], 1);
    let digest = first["digest"].as_str().unwrap();
    assert_eq!(digest.len(), 64);
    assert!(
        digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    control
        .bots()
        .change("ada", |bot| bot.sessions.push(b.to_str().unwrap().into()));
    let added = delete(&first).await.unwrap()["deleteChanged"].clone();
    assert_eq!(added, preview().await.unwrap());
    assert_eq!(added["chats"], 2);
    control.bots().change("ada", |bot| {
        bot.sessions.remove(0);
    });
    let replacement = delete(&first).await.unwrap()["deleteChanged"].clone();
    assert_eq!(replacement, preview().await.unwrap());
    for key in ["chats", "workers", "kept"] {
        assert_eq!(replacement[key], first[key]);
    }
    assert_ne!(replacement["digest"], first["digest"]);
    assert!(control.bot_named("ada").is_ok());
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(m, _)| m == "bots.cleanupSession")
    );
    assert_eq!(std::fs::read(&a).unwrap(), b"A");
    assert_eq!(std::fs::read(&b).unwrap(), b"B");
    assert_eq!(delete(&replacement).await.unwrap()["bots"], json!([]));
    assert_eq!(std::fs::read(&a).unwrap(), b"A");
    assert!(!b.exists());
    assert!(control.bot_named("ada").is_err());
}

#[tokio::test]
async fn bot_deletion_binds_each_workers_device_and_classification() {
    use crate::agentctl::journal::bots::{BotRecord, BotWorker, WorkerOrigin};

    let root = Scratch::new();
    let (control, asked) = rig_files(
        bot_world("/repo"),
        Caps::default(),
        &bot_files(&root),
        |method, _| {
            Ok(if method == "stored" {
                json!([])
            } else {
                Value::Null
            })
        },
    );
    let worker = |device: &str, origin| BotWorker {
        session: "/s/shared.jsonl".into(),
        device: Some(device.into()),
        origin: Some(origin),
        ..BotWorker::default()
    };
    control.bots().add(BotRecord {
        id: "ada".into(),
        name: "Ada".into(),
        folder: "/bots/ada".into(),
        workers: vec![
            worker("studio", WorkerOrigin::Opened),
            worker("mini", WorkerOrigin::Handed),
        ],
        ..BotRecord::default()
    });
    let preview = || control.bots_command(json!({"action":"deletePreview","id":"ada"}));
    let first = preview().await.unwrap();
    control.bots().change("ada", |bot| bot.workers.reverse());
    assert_eq!(preview().await.unwrap(), first);
    control.bots().change("ada", |bot| {
        for worker in &mut bot.workers {
            worker.origin = Some(if worker.device.as_deref() == Some("mini") {
                WorkerOrigin::Opened
            } else {
                WorkerOrigin::Handed
            });
        }
    });
    let current = preview().await.unwrap();
    for plan in [&first, &current] {
        assert_eq!(plan["workers"], 1);
        assert_eq!(plan["kept"], 1);
    }
    assert_ne!(current["digest"], first["digest"]);
    let request = json!({"action":"delete","id":"ada","expected":first});
    let reply = control
        .bots_from(request.clone(), "viewer", "Viewer", None)
        .await
        .unwrap();
    let (viewer, _) = rig(bot_world("/repo"), Caps::default(), move |method, _| {
        Ok(if method == "botsCommand" {
            reply.clone()
        } else {
            Value::Null
        })
    });
    viewer.bots_remote(&json!({
        "device":"host", "name":"Host", "online":true, "change":control.bots_share()
    }));
    let received = viewer.bots_command(request).await.unwrap();
    assert_eq!(received["deleteChanged"], current);
    assert_eq!(received["remote"][0]["bots"][0]["id"], "ada");
    assert!(viewer.bots_state().get("deleteChanged").is_none());
    assert!(control.bot_named("ada").is_ok());
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(m, _)| m == "bots.cleanupSession")
    );
}

#[tokio::test]
async fn bot_deletion_obeys_chat_homes_and_retries_after_session_cleanup() {
    use crate::agentctl::journal::bots::{BotRecord, BotWorker, WorkerOrigin};

    let root = Scratch::new();
    let mut world = bot_world("/bots/ada");
    world["tabs"].as_array_mut().unwrap().push(tab(
        "second",
        json!({ "cwd": "/bots/ada", "sessionPath": "/s/second.jsonl" }),
    ));
    let fault = std::sync::atomic::AtomicBool::new(true);
    let (control, asked) = rig_files(
        world,
        Caps::default(),
        &bot_files(&root),
        move |method, _args| {
            match method {
            "stored" => Ok(json!(["other","owned","handed","unknown"].map(|id| json!({
                "id": id, "path": format!("/s/{id}.jsonl"), "cwd": if id == "other" { "/bots/other" } else { "/repo" }
            })))),
            "schedules.command" if fault.swap(false, Ordering::Relaxed) => Err("injected schedule failure".into()),
            "schedules.command" => Ok(json!({"schedules":[]})),
            _ => Ok(Value::Null),
        }
        },
    );
    let link = |session: &str, cwd: &str, origin| BotWorker {
        session: session.into(),
        cwd: cwd.into(),
        opened_by_session: Some("/s/bot.jsonl".into()),
        origin,
        ..BotWorker::default()
    };
    control.bots().add(BotRecord {
        id: "other".into(),
        name: "Other".into(),
        folder: "/bots/other".into(),
        home: Some("/s/other.jsonl".into()),
        ..BotRecord::default()
    });
    control.bots().add(BotRecord {
        id: "ada".into(),
        name: "Ada".into(),
        folder: "/bots/ada".into(),
        home: Some("/s/bot.jsonl".into()),
        workers: vec![
            link("/s/second.jsonl", "/bots/ada", Some(WorkerOrigin::Handed)),
            link("/s/other.jsonl", "/bots/other", Some(WorkerOrigin::Opened)),
            link("/s/owned.jsonl", "/repo", Some(WorkerOrigin::Opened)),
            link("/s/handed.jsonl", "/repo", Some(WorkerOrigin::Handed)),
            link("/s/unknown.jsonl", "/repo", None),
        ],
        ..BotRecord::default()
    });
    let preview = || control.bots_command(json!({"action":"deletePreview", "id":"ada"}));
    let delete = |expected: Value| {
        control.bots_command(json!({"action":"delete","id":"ada","expected":expected}))
    };
    let expected = preview().await.unwrap();
    assert_eq!(expected["chats"], 2);
    assert_eq!(expected["workers"], 1);
    assert_eq!(expected["kept"], 3);
    let mut wrong_counts = expected.clone();
    wrong_counts["workers"] = json!(2);
    assert_eq!(
        delete(wrong_counts).await.unwrap()["deleteChanged"],
        expected
    );
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "bots.cleanupSession")
    );
    assert!(
        delete(expected.clone())
            .await
            .unwrap_err()
            .message()
            .contains("injected schedule failure")
    );
    assert!(control.bot_named("ada").is_ok());
    let actions: std::collections::BTreeMap<_, _> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, _)| method == "bots.cleanupSession")
        .map(|(_, args)| {
            (
                args["session"].as_str().unwrap().to_owned(),
                args["release"].as_bool().unwrap(),
            )
        })
        .collect();
    for path in ["/s/bot.jsonl", "/s/second.jsonl", "/s/owned.jsonl"] {
        assert_eq!(actions.get(path), Some(&false), "{path}");
    }
    for path in ["/s/other.jsonl", "/s/handed.jsonl", "/s/unknown.jsonl"] {
        assert_eq!(actions.get(path), Some(&true), "{path}");
    }
    let remaining = delete(expected).await.unwrap()["deleteChanged"].clone();
    assert_eq!(remaining, preview().await.unwrap());
    assert_eq!(remaining["workers"], 0);
    assert_eq!(remaining["kept"], 0);
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "bots.cleanupSession")
            .count(),
        actions.len()
    );
    assert!(control.bot_named("ada").is_ok());
    // The reply names exactly the chats the delete removed: what the owner's views drop, and nothing else.
    let done = delete(remaining).await.unwrap();
    assert!(done.get("deleteChanged").is_none());
    let deleted: Vec<&str> = done["deleted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["path"].as_str().unwrap())
        .collect();
    assert!(deleted.contains(&"/s/bot.jsonl"), "{deleted:?}");
    for kept in ["/s/other.jsonl", "/s/handed.jsonl", "/s/unknown.jsonl"] {
        assert!(!deleted.contains(&kept), "{kept} in {deleted:?}");
    }
    assert!(control.bot_named("ada").is_err());
    assert_eq!(
        control.bot_named("other").unwrap().home.as_deref(),
        Some("/s/other.jsonl")
    );
}

#[tokio::test]
async fn a_worker_cleanup_refusal_keeps_the_bot_for_retry() {
    use crate::agentctl::journal::bots::{BotRecord, BotWorker, WorkerOrigin};

    let root = Scratch::new();
    let running = std::sync::atomic::AtomicBool::new(true);
    let (control, _) = rig_files(
        bot_world("/repo"),
        Caps::default(),
        &bot_files(&root),
        move |method, args| match method {
            "stored" => Ok(json!([])),
            "bots.cleanupSession"
                if args["device"] == "studio" && running.swap(false, Ordering::Relaxed) =>
            {
                Err("[session_running] The session's turn did not end after Stop".into())
            }
            "schedules.command" => Ok(json!({"schedules":[]})),
            _ => Ok(Value::Null),
        },
    );
    control.bots().add(BotRecord {
        id: "ada".into(),
        name: "Ada".into(),
        folder: "/bots/ada".into(),
        workers: vec![BotWorker {
            session: "/s/remote.jsonl".into(),
            device: Some("studio".into()),
            origin: Some(WorkerOrigin::Opened),
            ..BotWorker::default()
        }],
        ..BotRecord::default()
    });
    let expected = control
        .bots_command(json!({"action":"deletePreview","id":"ada"}))
        .await
        .unwrap();
    let delete = || control.bots_command(json!({"action":"delete","id":"ada","expected":expected}));
    let reason = delete().await.unwrap_err().message().to_owned();
    assert!(
        reason.contains("/s/remote.jsonl") && reason.contains("session_running"),
        "{reason}"
    );
    assert_eq!(control.bot_named("ada").unwrap().workers.len(), 1);
    delete().await.unwrap();
    assert!(control.bot_named("ada").is_err());
}

#[tokio::test]
async fn an_owner_change_is_mailed_once_per_version_and_an_empty_one_or_a_gone_item_mails_nothing()
{
    let root = Scratch::new();
    let mails = Mails::default();
    let (control, _, _) = ada(&root, mails.clone(), |_, _| None).await;
    let out = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "add", "title": "Ship it" }),
            None,
        )
        .await;
    assert!(!out.is_error, "{}", out.text);
    let out = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "set", "item": "1", "ask": "Which day?", "options": ["Mon", "Tue"], "recommended": 1 }),
            None,
        )
        .await;
    assert!(
        out.text.contains("[needs_you]") && out.text.contains("Which day?"),
        "{}",
        out.text
    );
    let item = control
        .items()
        .find(&control.bot_named("Ada").unwrap().id, "1")
        .unwrap()
        .cloned()
        .unwrap();
    assert_eq!(item.version, 2);
    // A comment: a quiet note named by the new version.
    control
        .bots_command(json!({ "action": "item", "id": item.id, "comment": "soon" }))
        .await
        .unwrap();
    assert_eq!(delivered(&mails, &format!("item-{}-v3", item.id)), 1);
    // The same change again is a new version; nothing at all is no change.
    control
        .bots_command(json!({ "action": "item", "id": item.id }))
        .await
        .unwrap();
    assert_eq!(control.items().get(&item.id).unwrap().version, 3);
    // The answer starts a turn and clears the question.
    control
        .bots_command(json!({ "action": "item", "id": item.id, "answer": { "choice": 1 } }))
        .await
        .unwrap();
    let answered = control.items().get(&item.id).cloned().unwrap();
    assert_eq!(answered.version, 4);
    assert!(answered.question.is_none());
    assert_eq!(answered.status, "working");
    assert_eq!(delivered(&mails, &format!("item-{}-v4", item.id)), 1);
    // A change to an item that is gone: no mail, no question, no error.
    let before = mails.lock().unwrap().len();
    control
        .bots_command(json!({ "action": "item", "id": "item-gone", "answer": { "text": "x" } }))
        .await
        .unwrap();
    assert_eq!(mails.lock().unwrap().len(), before);
}

#[tokio::test]
async fn a_closed_item_writes_its_journal_line_and_items_work_only_in_a_bot_s_chat() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), |_, _| None).await;
    let (text, is_error) = run(&control, "momo_item", json!({ "action": "list" })).await;
    assert!(
        is_error && text.contains("momo_item works in a bot's chat"),
        "{text}"
    );
    control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "add", "title": "Tidy up" }),
            None,
        )
        .await;
    let out = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "done", "item": "#1", "note": "done" }),
            None,
        )
        .await;
    assert!(out.text.contains("[done]"), "{}", out.text);
    let journal = root.0.join("Ada").join("memory").join("journal");
    let month = std::fs::read_dir(&journal)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let text = std::fs::read_to_string(month).unwrap();
    assert!(
        text.starts_with("- 20") && text.trim_end().ends_with("| item #1 | done | Tidy up"),
        "{text}"
    );
    let listed = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "list", "status": "done" }),
            None,
        )
        .await;
    assert!(listed.text.contains("#1 [done] Tidy up"), "{}", listed.text);
}

#[tokio::test]
async fn an_item_reads_stale_snoozed_and_limited_from_what_it_links() {
    let root = Scratch::new();
    let (control, _, bot_id) = ada(&root, Mails::default(), |_, _| None).await;
    let bot = control.bot_named("Ada").unwrap();
    let now = control.now();
    let item = crate::agentctl::journal::items::ItemRecord {
        id: "item-x".into(),
        bot: bot_id,
        number: 1,
        status: "working".into(),
        touched: now - 8.0 * 24.0 * 60.0 * 60_000.0,
        snoozed_until: Some(crate::aimemory::value::iso((now + 60_000.0) as u64)),
        links: vec![crate::agentctl::journal::items::ItemLink {
            kind: "session".into(),
            target: "/s/work.jsonl".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut world = bot_world(&bot.folder);
    world["tabs"][3]["scheduledRetry"] =
        json!({ "at": 1_800_000_000_000.0, "attempt": 1, "limit": true });
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    let read = control.read_item(&control.host.state(), Some(&bot), &item, now);
    // A snoozed item is never stale.
    assert_eq!(read.stale, None);
    assert!(item.snoozed(now));
    assert_eq!(read.links[0].state.as_deref(), Some("done"));
    // Awake, In progress with no live worker, it is; Planned waits three times as long; Needs you does not wait.
    let awake = |status: &str| crate::agentctl::journal::items::ItemRecord {
        status: status.into(),
        snoozed_until: None,
        ..item.clone()
    };
    let stale = |status: &str| {
        control
            .read_item(&control.host.state(), Some(&bot), &awake(status), now)
            .stale
    };
    assert_eq!(stale("working"), Some(true));
    assert_eq!(stale("planned"), None);
    assert_eq!(stale("needs_you"), Some(true));
    assert_eq!(
        read.limit_until.as_deref(),
        Some(&*crate::aimemory::value::iso(1_800_000_000_000))
    );
    // A bot that never goes stale, and a linked session that is not waiting for a limit.
    let calm = crate::agentctl::journal::bots::BotRecord {
        stale_days: None,
        ..bot.clone()
    };
    world["tabs"][3]["scheduledRetry"] = Value::Null;
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    let read = control.read_item(&control.host.state(), Some(&calm), &item, now);
    assert_eq!(read.stale, None);
    assert_eq!(read.limit_until, None);
}

#[tokio::test]
async fn managed_item_open_recovers_only_a_tab_accepted_by_the_assigner() {
    use crate::agentctl::journal::items::ItemWork;
    let root = Scratch::new();
    let files = kept_files(&root);
    let (control, _, bot) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let add = control
        .run(
            "bot1",
            "momo_item",
            json!({"action":"add","title":"Interrupted"}),
            None,
        )
        .await;
    assert!(!add.is_error, "{}", add.text);
    let id = control
        .items()
        .find(&bot, "#1")
        .unwrap()
        .unwrap()
        .id
        .clone();
    let reservation = ItemWork {
        origin: None,
        review: false,
        generation: 1,
        device: None,
        released: false,
        revoked: false,
        rollback_pending: false,
        process_tag: None,
        retired: Vec::new(),
        revoked_workers: Vec::new(),
        effect_key: "accepted-effect".into(),
        request: None,
        requested_by: "/s/bot.jsonl".into(),
        accepted_tab: Some("before-restart".into()),
        session: None,
    };
    control.items().commit_work(&id, reservation).unwrap();
    drop(control);
    let mut state = bot_world(&root.0.join("Ada").to_string_lossy());
    state["tabs"][3]["formerIds"] = json!(["before-restart"]);
    state["tabs"][3]["processTag"] = json!(crate::hex(&[19; 16]));
    state["tabs"][3]["openedBySession"] = json!("/s/wrong.jsonl");
    for proven in [false, true] {
        if proven {
            state["tabs"][3]["openedBySession"] = json!("/s/bot.jsonl");
        }
        let (restarted, asked) = rig_files(
            state.clone(),
            Caps::default(),
            &files,
            bots_main(Mails::default(), |_, _| None),
        );
        let receipt = restarted
            .run(
                "bot1",
                "momo_session_open",
                json!({"item":id,"message":"go"}),
                None,
            )
            .await;
        assert!(!receipt.is_error, "{}", receipt.text);
        assert_eq!(
            receipt
                .text
                .contains("held on this computer: /s/work.jsonl"),
            proven
        );
        assert_eq!(
            restarted
                .items()
                .get(&id)
                .unwrap()
                .work
                .as_ref()
                .unwrap()
                .session
                .is_some(),
            proven
        );
        assert!(
            !asked
                .lock()
                .unwrap()
                .iter()
                .any(|(method, args)| method == "spawn" || args["command"]["type"] == "prompt")
        );
        if proven {
            // Quit has no released session. A hidden or disconnected tab is not proof of exit.
            assert!(restarted.released("work1", None).is_none());
            state["tabs"].as_array_mut().unwrap().pop();
            crate::ports::apply_state(restarted.host.port(), 2, &state.to_string()).unwrap();
            let release = serde_json::from_value(json!({
                "path": "/s/work.jsonl", "formerIds": ["before-restart"]
            }))
            .unwrap();
            restarted
                .released("work1", Some(&release))
                .unwrap()
                .await
                .unwrap();
            drop(restarted);
            let (next, calls) = rig_files(
                state.clone(),
                Caps::default(),
                &files,
                bots_main(Mails::default(), |_, _| None),
            );
            let view = next
                .run(
                    "bot1",
                    "momo_item",
                    json!({"action":"show","item":"#1"}),
                    None,
                )
                .await;
            assert!(
                !view.is_error && view.text.contains("generation 1 has no holder"),
                "{}",
                view.text
            );
            // This host declines the new spawn; the durable intent is already the next generation.
            let refused = next
                .run(
                    "bot1",
                    "momo_session_open",
                    json!({"item":"#1","message":"new work"}),
                    None,
                )
                .await;
            assert!(refused.is_error);
            let calls = calls.lock().unwrap();
            let mut spawns = calls.iter().filter(|(method, _)| method == "spawn");
            assert_eq!(
                spawns.next().unwrap().1["request"]["itemOpen"]["generation"],
                2
            );
            assert!(spawns.next().is_none());
        }
    }
}

#[tokio::test]
async fn managed_item_open_commits_before_spawn_and_first_prompt() {
    let root = Scratch::new();
    let receiver = Arc::new(Mutex::new(None::<AgentControl>));
    let receiving = receiver.clone();
    let (control, asked, bot) = ada(&root, Mails::default(), move |method, args| match method {
        "spawn" => {
            let service = receiving.lock().unwrap().clone().unwrap();
            let effect: super::super::types::ItemOpen =
                serde_json::from_value(args["request"]["itemOpen"].clone()).unwrap();
            let work = service.items().committed_rows()[0].work.clone().unwrap();
            assert_eq!(work.effect_key, effect.effect_key);
            assert!(work.session.is_none() && work.accepted_tab.is_none());
            assert!(service.accept_item_open("send1", &effect, "work1").is_err());
            assert!(service.accept_item_open("bot1", &effect, "work1").unwrap());
            assert!(!service.accept_item_open("bot1", &effect, "other").unwrap());
            assert_eq!(
                service
                    .items()
                    .committed_get(&effect.item)
                    .unwrap()
                    .work
                    .as_ref()
                    .unwrap()
                    .accepted_tab
                    .as_deref(),
                Some("work1")
            );
            assert!(args["request"]["worktree"].is_object());
            Some(json!({"tabId": "work1", "worktree": worktree("managed")}))
        }
        "command" if args["command"]["type"] == "prompt" => {
            let service = receiving.lock().unwrap().clone().unwrap();
            assert_eq!(
                service.items().committed_rows()[0]
                    .work
                    .as_ref()
                    .unwrap()
                    .session
                    .as_deref(),
                Some("/s/work.jsonl")
            );
            Some(json!({"success": true}))
        }
        "command" if args["command"]["type"] == "agent_control_worker" => {
            assert_eq!(args["command"]["managed"], true);
            Some(json!({"success": true, "data":{"itemFence":1}}))
        }
        _ => None,
    })
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    control
        .run(
            "bot1",
            "momo_item",
            json!({"action":"add","title":"One worker"}),
            None,
        )
        .await;
    let id = control.items().find(&bot, "1").unwrap().unwrap().id.clone();
    control.items().set_fail_writes(true).unwrap();
    assert!(
        control
            .items()
            .change(&id, |item| item.description = Some("ordinary edit".into()))
            .is_err()
    );
    let rejected = control
        .run(
            "bot1",
            "momo_item",
            json!({"action":"add","title":"unissued"}),
            None,
        )
        .await;
    assert!(rejected.is_error && control.items().find(&bot, "#2").unwrap().is_none());
    let open = json!({"item": id, "worktree": true, "message":"go"});
    let tool = "momo_session_open";
    let failed = control.run("bot1", tool, open.clone(), None).await;
    assert!(
        failed.is_error && failed.text.contains("ENOSPC"),
        "{}",
        failed.text
    );
    control.items().set_fail_writes(false).unwrap();
    control
        .items()
        .change(&id, |item| item.description = Some("ordinary edit".into()))
        .unwrap();
    let row = control.items().committed_get(&id).unwrap();
    assert!(row.work.is_none());
    assert_eq!(row.description.as_deref(), Some("ordinary edit"));
    let batch = control
        .run("bot1", tool, json!({"sessions":[open,open]}), None)
        .await;
    assert!(batch.is_error);
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, args)| method == "spawn" || args["command"]["type"] == "prompt")
    );

    let call = super::super::CallId {
        id: "same-call".into(),
        resent: false,
        local_session: None,
    };
    let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
    world["tabs"][3]["ompPid"] = 45120.into();
    let mut other = world["tabs"][1].clone();
    other["tabId"] = "bot2".into();
    other["sessionPath"] = "/s/other-bot.jsonl".into();
    world["tabs"].as_array_mut().unwrap().push(other);
    world["windowOf"]["bot2"] = "w".into();
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    control.observe_bots();
    let (a, b, contender) = tokio::join!(
        biased;
        control.run("bot1", tool, open.clone(), Some(call.clone())),
        control.run("bot1", tool, open.clone(), Some(call.clone())),
        control.run(
            "bot2",
            tool,
            open.clone(),
            Some(super::super::CallId {
                id: "another-call".into(),
                resent: false,
                local_session: None,
            })
        )
    );
    assert!(!a.is_error && !b.is_error, "{} / {}", a.text, b.text);
    assert!(contender.is_error, "{}", contender.text);
    assert!(
        contender
            .text
            .contains("held on this computer: /s/work.jsonl")
            || contender
                .text
                .contains("reserved by /s/bot.jsonl on this computer"),
        "{}",
        contender.text
    );
    let held = control.run("bot2", tool, open.clone(), None).await;
    assert!(held.is_error);
    for receipt in [&a.text, &b.text, &held.text] {
        assert!(
            receipt.contains(&format!("Item {id} generation 1")),
            "{receipt}"
        );
        assert!(
            receipt.contains("held on this computer: /s/work.jsonl"),
            "{receipt}"
        );
    }
    let mut changed = open.clone();
    changed["message"] = json!("different work");
    let refused = control.run("bot1", tool, changed, Some(call.clone())).await;
    assert!(
        refused.is_error && refused.text.contains("different input"),
        "{}",
        refused.text
    );
    let retry = control
        .run(
            "bot1",
            tool,
            open,
            Some(super::super::CallId {
                resent: true,
                ..call
            }),
        )
        .await;
    assert_eq!(retry.text, a.text);
    assert_eq!(retry.text, b.text);
    let claim = json!({"action":"claim","item":id,"generation":1});
    let confirm = control.run("work1", "momo_item", claim.clone(), None).await;
    assert!(
        !confirm.is_error && confirm.text.contains("held by this session"),
        "{}",
        confirm.text
    );
    let stale = control
        .run(
            "work1",
            "momo_item",
            json!({"action":"claim","item":id,"generation":2}),
            None,
        )
        .await;
    assert!(stale.is_error);
    control
        .link_opened(&control.host.state().tabs[1], &id, "send1")
        .unwrap();
    let outsider = control.run("send1", "momo_item", claim.clone(), None).await;
    assert!(outsider.is_error && !outsider.text.contains("/s/work"));
    assert_eq!(
        control.worker_lease(45120, &id, 1, "/s/work.jsonl"),
        Some(true)
    );
    assert_ne!(
        control.worker_lease(45120, &id, 1, "/s/bot.jsonl"),
        Some(true)
    );
    assert_ne!(
        control.worker_lease(45120, &id, 2, "/s/work.jsonl"),
        Some(true)
    );
    assert_ne!(
        control.worker_lease(45121, &id, 1, "/s/work.jsonl"),
        Some(true)
    );
    control.bots().change(&bot, |board| board.paused = true);
    assert_eq!(
        control.worker_lease(45120, &id, 1, "/s/work.jsonl"),
        Some(false)
    );
    assert!(
        control
            .run("work1", "momo_item", claim, None)
            .await
            .is_error
    );
    let calls = asked.lock().unwrap();
    assert_eq!(
        calls.iter().filter(|(method, _)| method == "spawn").count(),
        1
    );
    assert_eq!(
        calls
            .iter()
            .filter(|(_, args)| args["command"]["type"] == "prompt")
            .count(),
        1
    );
}

/// A fake main for a bot's opens: every spawn answers `work1`, whose commands succeed (its model list offers
/// `host/pinned`, the bot's own model).
fn opens_work1(method: &str, args: &Value) -> Option<Value> {
    match method {
        "spawn" => Some(json!({ "tabId": "work1" })),
        "command" if args["tabId"] == "work1" => Some(match args["command"]["type"].as_str() {
            Some("get_available_models") => json!({
                "success": true,
                "data": { "models": [{ "provider": "host", "id": "pinned" }] }
            }),
            Some("agent_control_worker") => json!({ "success": true, "data": { "itemFence": 1 } }),
            _ => json!({ "success": true }),
        }),
        _ => None,
    }
}

/// The worker routes main was asked for (`spawnBackend` pre-flights, then spawns), and the models set on children.
fn routes_and_models(asked: &Asked) -> (Vec<Value>, Vec<Value>, Vec<Value>) {
    let calls = asked.lock().unwrap();
    let of = |name: &str| -> Vec<Value> {
        calls
            .iter()
            .filter(|(method, _)| method == name)
            .map(|(_, args)| {
                if name == "spawn" {
                    args["request"]["workerRoute"].clone()
                } else {
                    args["workerRoute"].clone()
                }
            })
            .collect()
    };
    let models = calls
        .iter()
        .filter(|(method, args)| method == "command" && args["command"]["type"] == "set_model")
        .map(|(_, args)| args["command"].clone())
        .collect();
    (of("spawnBackend"), of("spawn"), models)
}

#[tokio::test]
async fn a_bot_chats_item_open_goes_to_the_role_pool_even_with_a_bot_model() {
    // The bot has a model of its own and its chat runs on another: an item opened with no model still asks for the
    // worker pool, one with `design` the design pool, and neither gets a `set_model` to the bot's or the chat's model.
    for (open, role) in [
        (json!({ "item": "1", "message": "build it" }), "worker"),
        (
            json!({ "item": "1", "message": "draw it", "model": "design" }),
            "design",
        ),
    ] {
        let root = Scratch::new();
        let receiver = Arc::new(Mutex::new(None));
        let (control, asked, bot) = ada(
            &root,
            Mails::default(),
            bot_flow::worker_main(receiver.clone()),
        )
        .await;
        *receiver.lock().unwrap() = Some(control.clone());
        control
            .bots()
            .change(&bot, |board| board.model = Some("host/pinned".into()));
        let added = control
            .run(
                "bot1",
                "momo_item",
                json!({"action":"add","title":"Task"}),
                None,
            )
            .await;
        assert!(!added.is_error, "{}", added.text);
        let opened = control.run("bot1", "momo_session_open", open, None).await;
        assert!(!opened.is_error, "{}", opened.text);
        let (checked, spawned, models) = routes_and_models(&asked);
        let expected = vec![json!({"role":role,"slot":0})];
        assert_eq!(checked, expected);
        assert_eq!(spawned, expected);
        assert!(models.is_empty(), "{models:?}");
        receiver.lock().unwrap().take();
    }
}

#[tokio::test]
async fn an_outside_callers_open_in_a_bot_folder_takes_the_bot_model_only_while_the_worker_pool_is_empty()
 {
    // A caller outside Momo (the momo CLI) has no live selection: the bot's model stands in for it while
    // Settings › Orchestration leaves the worker role empty, and never over a worker pool that is set.
    for pool in [false, true] {
        let root = Scratch::new();
        if pool {
            // The registry prunes references to deleted accounts on read (#562).
            let accounts = ["acc_a","acc_b","acc_c"].map(|id| json!({
                "id":id,"kind":"omp","backend":{"kind":"omp"},"label":id,"enabled":true,
                "storageSpec":{"kind":"omp_profile","isolated":true,"relative_dir":format!("omp/{id}")},
                "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1
            }));
            std::fs::write(
                root.0.join("accounts.json"),
                json!({"version":2,"revision":1,"accounts":accounts}).to_string(),
            )
            .unwrap();
            std::fs::write(
                root.0.join("orchestration.json"),
                json!({
                    "version": 1,
                    "revision": 1,
                    "config": {
                        "worker": { "accountId": "acc_a", "modelId": "model-a" },
                        "roleAlternates": { "worker": [
                            { "accountId": "acc_b", "modelId": "model-b" },
                            { "accountId": "acc_c", "modelId": "model-c" },
                        ] },
                    },
                })
                .to_string(),
            )
            .unwrap();
        }
        let files = kept_files(&root);
        let (control, _, bot) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
        control
            .bots()
            .change(&bot, |board| board.model = Some("host/pinned".into()));
        let folder = control.bot_named("Ada").unwrap().folder;
        let mut state = bot_world(&folder);
        state["outsideCallers"] = json!({ "outside:cli#1": {
            "tabId": "outside:cli#1", "title": "cli", "cwd": folder, "status": "ready", "busy": false, "asks": [], "hidden": false
        } });
        state["outsideWindow"] = json!("w");
        drop(control);
        let (control, asked) = rig_files(
            state,
            Caps::default(),
            &files,
            bots_main(Mails::default(), opens_work1),
        );
        let opened = control
            .run(
                "outside:cli#1",
                "momo_session_open",
                json!({ "message": "go" }),
                None,
            )
            .await;
        assert!(!opened.is_error, "{}", opened.text);
        let (_, spawned, models) = routes_and_models(&asked);
        if pool {
            assert_eq!(spawned, vec![json!({"role":"worker","slot":0})]);
            assert!(models.is_empty(), "{models:?}");
        } else {
            // A named model opens no pool: the child is put on it.
            assert_eq!(spawned, vec![Value::Null]);
            assert_eq!(
                models,
                vec![json!({ "type": "set_model", "provider": "host", "modelId": "pinned" })]
            );
        }
    }
}

#[tokio::test]
async fn a_session_an_item_opened_is_linked_and_names_its_file_once_it_has_one() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), |_, _| None).await;
    let (text, is_error) = run(
        &control,
        "momo_session_open",
        json!({ "message": "go", "item": "1" }),
    )
    .await;
    assert!(
        is_error && text.contains("item works only from a bot's chat"),
        "{text}"
    );
    control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "add", "title": "Build it" }),
            None,
        )
        .await;
    let caller = control
        .host
        .state()
        .tabs
        .iter()
        .find(|tab| tab.tab_id == "bot1")
        .cloned()
        .unwrap();
    control.link_opened(&caller, "1", "child1").unwrap();
    let bot = control.bot_named("Ada").unwrap();
    let item = control
        .items()
        .find(&bot.id, "1")
        .unwrap()
        .cloned()
        .unwrap();
    assert_eq!(item.status, "working");
    assert_eq!(item.links[0].target, "child1");
    control
        .items()
        .change(&item.id, |row| {
            let original = row.links[0].clone();
            for (kind, target) in [
                ("url", "child1"),
                ("session", "pending"),
                ("session", "child1"),
            ] {
                row.links.push(crate::agentctl::journal::items::ItemLink {
                    kind: kind.into(),
                    target: target.into(),
                    ..original.clone()
                });
            }
        })
        .unwrap();
    let mut world = bot_world(&bot.folder);
    world["tabs"]
        .as_array_mut()
        .unwrap()
        .push(tab("child1", json!({ "sessionPath": "/s/child.jsonl" })));
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    control.observe_bots();
    let store = control.items();
    let row = store.get(&item.id).unwrap();
    assert_eq!(
        row.links
            .iter()
            .map(|l| l.target.as_str())
            .collect::<Vec<_>>(),
        ["/s/child.jsonl", "child1", "pending", "/s/child.jsonl"]
    );
    let base = store.feed_revision();
    let reads = store.full_reads();
    drop(store);
    assert!(!control.settle_item_links(&control.host.state()));
    let store = control.items();
    assert_eq!(store.feed_revision(), base);
    assert_eq!(store.full_reads(), reads);
}

#[tokio::test]
async fn a_bot_by_name_is_its_home_chat_even_when_the_paired_sender_is_not_listed() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), |_, _| None).await;
    let tabs = control.host.state().tabs.clone();
    let caller = tabs[0].clone();
    assert_eq!(
        control
            .bot_target(&caller, &tabs, "Ada")
            .await
            .unwrap()
            .tab_id,
        "bot1"
    );
    assert_eq!(
        control
            .bot_home("Ada", "dev1", Some("MacBook"), false)
            .unwrap()["path"],
        "/s/bot.jsonl"
    );
    control
        .bots_command(
            json!({ "action": "update", "id": control.bot_named("Ada").unwrap().id, "reach": [] }),
        )
        .await
        .unwrap();
    assert_eq!(
        control
            .bot_home("Ada", "dev1", Some("MacBook"), true)
            .unwrap()["path"],
        "/s/bot.jsonl"
    );
    control
        .bots_command(json!({ "action": "update", "id": control.bot_named("Ada").unwrap().id, "reach": ["dev1"] }))
        .await
        .unwrap();
    assert_eq!(
        control
            .bot_home("Ada", "dev1", Some("MacBook"), true)
            .unwrap()["path"],
        "/s/bot.jsonl"
    );
    assert!(control.bot_target(&caller, &tabs, "Nobody").await.is_err());
}

/// A world where the paired computer `맥북` is online and shows its tab `yuyu1` holding `home`.
fn paired_bot_world(folder: &str, home: &str) -> Value {
    let mut world = bot_world(folder);
    world["devices"] = json!([{ "id": "mac1", "name": "맥북", "state": "online" }]);
    world["tabs"].as_array_mut().unwrap().push(tab(
        "yuyu1",
        json!({ "title": "유유 chat", "device": "mac1", "cwd": "/bots/yuyu", "sessionPath": home }),
    ));
    world["windowOf"]["yuyu1"] = json!("w");
    world
}

#[tokio::test]
async fn paired_delivery_picks_the_live_home_or_refuses_ambiguous_holders() {
    let root = Scratch::new();
    let home = "/bots/yuyu/home.jsonl";
    let (ctl, _, _) = ada(&root, Mails::default(), move |method, _| {
        (method == "botHome").then(|| json!({"path":home}))
    })
    .await;
    let mut world = paired_bot_world("/bots/Ada", home);
    for (id, path) in [("other", "/bots/yuyu/old.jsonl"), ("live", home)] {
        world["tabs"].as_array_mut().unwrap().push(tab(
            id,
            json!({
                "device":"mac1","cwd":"/bots/yuyu","sessionPath":path
            }),
        ));
        world["windowOf"][id] = json!("second");
    }
    for (version, status) in [(1, "asleep"), (2, "ready")] {
        world["tabs"][4]["status"] = json!(status);
        crate::ports::apply_state(ctl.host.port(), version, &world.to_string()).unwrap();
        let tabs = &ctl.host.state().tabs;
        let found = ctl.bot_target(&tabs[0], tabs, "유유@맥북").await;
        if version == 1 {
            assert_eq!(found.unwrap().tab_id, "live");
        } else {
            assert!(found.unwrap_err().message().contains("multiple"));
        }
    }
}

#[tokio::test]
async fn paired_delivery_never_retries_a_refused_aside_as_a_prompt() {
    let root = Scratch::new();
    let home = "/bots/yuyu/home.jsonl";
    let (ctl, asked, _) = ada(&root, Mails::default(), move |method, args| {
        match (method, args["command"]["type"].as_str()) {
            ("botHome", _) => Some(json!({"path":home})),
            ("command", Some("agent_control_aside")) => {
                Some(json!({"success":false,"error":"receiver paused"}))
            }
            _ => None,
        }
    })
    .await;
    let mut world = paired_bot_world("/bots/Ada", home);
    world["tabs"][4]["busy"] = json!(true);
    crate::ports::apply_state(ctl.host.port(), 1, &world.to_string()).unwrap();
    let (text, error) = run(
        &ctl,
        "momo_session_send",
        json!({
            "session":"bot:유유@맥북", "message":"hello"
        }),
    )
    .await;
    assert!(error && text.contains("receiver paused"), "{text}");
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(_, args)| args["command"]["type"] == "prompt")
    );
}

#[tokio::test]
async fn paired_delivery_retries_only_unconfirmed_requests_after_an_update() {
    let root = Scratch::new();
    let home = "/bots/yuyu/home.jsonl";
    let files = Files {
        send_outbox: Some(super::super::JournalFile {
            file: Some(root.0.join("outbox.json")),
        }),
        ..Files::default()
    };
    let caps = Caps {
        sent_marks: true,
        ..Caps::default()
    };
    let mut world = paired_bot_world("/bots/Ada", home);
    world["tabs"][4]["busy"] = json!(true);
    let (before, _) = rig_files(
        world.clone(),
        caps,
        &files,
        bots_main(Mails::default(), move |method, args| {
            match (method, args["command"]["type"].as_str()) {
                ("botHome", _) => Some(json!({"path":home})),
                ("sentMarks", _) => Some(json!({"instance":"old","journaled":[]})),
                ("command", Some("agent_control_aside")) => {
                    Some(json!({"success":true,"data":{"queued":1}}))
                }
                ("command", Some("get_state")) => {
                    Some(json!({"success":true,"data":{"isStreaming":true}}))
                }
                _ => None,
            }
        }),
    );
    for key in ["done", "stopped", "retry"] {
        let (text, error) = run(
            &before,
            "momo_session_send",
            json!({
                "session":"bot:유유@맥북","message":key,"request_id":key
            }),
        )
        .await;
        assert!(!error && text.contains("next turn"), "{text}");
    }
    before.host.port().close();
    drop(before);
    let (after, asked) = rig_files(
        world,
        caps,
        &files,
        bots_main(Mails::default(), |method, args| {
            match (method, args["command"]["type"].as_str()) {
                ("sentMarks", _) => {
                    Some(json!({"instance":"new","journaled":["[momo request done]"],
                "withdrawn":["[momo request stopped]"]}))
                }
                ("command", Some("agent_control_aside")) => {
                    Some(json!({"success":true,"data":{"queued":1}}))
                }
                _ => None,
            }
        }),
    );
    after.redeliver_sends().await.unwrap();
    after.redeliver_sends().await.unwrap();
    let pending = after.send_outbox.as_ref().unwrap().pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].body, "retry");
    let calls = asked.lock().unwrap();
    let commands: Vec<_> = calls
        .iter()
        .filter(|(_, args)| args["command"]["type"] == "agent_control_aside")
        .collect();
    assert_eq!(commands.len(), 1);
    assert!(
        commands[0].1["command"]["message"]
            .as_str()
            .unwrap()
            .contains("[momo request retry]")
    );
}

#[tokio::test]
async fn paired_delivery_receipts_are_scoped_to_the_destination_computer() {
    let mut world = paired_bot_world("/bots/Ada", "/same.jsonl");
    world["devices"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"second","name":"second","state":"online"}));
    world["tabs"].as_array_mut().unwrap().push(tab(
        "secondTab",
        json!({"device":"second","sessionPath":"/same.jsonl"}),
    ));
    world["windowOf"]["secondTab"] = json!("w");
    let (control, asked) = rig(
        world,
        Caps::default(),
        bots_main(Mails::default(), |m, _| {
            (m == "botHome").then(|| json!({"path":"/same.jsonl"}))
        }),
    );
    for device in ["mac1", "second", "second"] {
        let (text, error) = run(
            &control,
            "momo_session_send",
            json!({
                "session":format!("bot:remote@{device}"),"message":"test","request_id":"one"
            }),
        )
        .await;
        assert!(!error, "{text}");
    }
    let calls = asked.lock().unwrap();
    let targets: Vec<_> = calls
        .iter()
        .filter(|(_, args)| args["command"]["type"] == "prompt")
        .map(|(_, args)| args["tabId"].as_str().unwrap())
        .collect();
    assert_eq!(targets, ["yuyu1", "secondTab"]);
}

#[tokio::test]
async fn a_paired_bot_home_never_resolves_its_saved_id_on_another_computer() {
    let root = Scratch::new();
    let path = r"\\?\c:\스풋게임즈\chat_same1234.jsonl";
    let (control, _, _) = ada(&root, Mails::default(), move |method, args| match method {
        "botHome" => Some(json!({"path":path,"name":"스풋"})),
        "stored" if args["device"] == "mac1" => Some(json!([{
            "id":"same1234","path":"C:/스풋게임즈/chat_same1234.jsonl","heldOnHost":true,
        }])),
        "spawn" if args["request"]["device"] == "mac1" => Some(json!({"tabId":"yuyu1"})),
        _ => None,
    })
    .await;
    let mut world = paired_bot_world(&root.0.join("Ada").to_string_lossy(), "");
    world["tabs"][2]["sessionPath"] = json!("/local/chat_same1234.jsonl");
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    let tabs = control.host.state().tabs.clone();
    let target = control
        .bot_target(&tabs[0], &tabs, "스풋@맥북")
        .await
        .unwrap();
    assert_eq!(target.tab_id, "yuyu1");
    assert_eq!(target.device.as_deref(), Some("mac1"));
}

#[tokio::test]
async fn a_paired_antigravity_home_accepts_a_send_before_the_catalog_lists_it() {
    let root = Scratch::new();
    let cwd = r"\\?\C:\Users\owner\봇\스풋게임즈";
    let id = "0b9f6c1e-2c33-4f1d-9a51-7d1c2f0e4a10";
    let mut handle = crate::agent::ResumeHandle::new(
        crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
        id,
    );
    handle.set_account_id("owner");
    let journal = crate::sessions::journal_ref(handle.backend, &handle.journal_id().unwrap());
    let (host, _) = started_with(
        &root,
        json!([{
            "id":"games", "name":"스풋게임즈", "folder":cwd, "home":id,
            "homeHandle":handle, "reach":["mini"]
        }]),
    );
    let answer = host.bot_home("스풋게임즈", "mini", None, false).unwrap();
    handle.cwd = Some(cwd.into());
    assert_eq!(answer["resumeHandle"], json!(handle));
    // The same UUID on the sender must never receive either message.
    let mut world = bot_world("/bots/local");
    world["devices"] = json!([{"id":"win","name":"데스크탑","state":"online"}]);
    world["tabs"][2]["sessionPath"] = json!(id);
    let (port, lines) = port_for(world.clone());
    let sender = AgentControl::new(
        port.clone(),
        Caps::default(),
        &Files::default(),
        Tuning::default(),
        system_clock(),
    )
    .unwrap();
    // The desktop creates a view on the first send. The next send finds
    // that same conversation under the device's journal reference.
    world["tabs"].as_array_mut().unwrap().push(tab(
        "gamesTab",
        json!({
            "device":"win", "cwd":cwd, "sessionPath":journal, "backend":handle.backend, "busy":true
        }),
    ));
    world["windowOf"]["gamesTab"] = json!("w");
    let asked = play_main(
        port.clone(),
        lines,
        bots_main(Mails::default(), move |method, _| match method {
            "botHome" => Some(answer.clone()),
            "spawn" => {
                crate::ports::apply_state(&port, 1, &world.to_string()).unwrap();
                Some(json!({"tabId":"gamesTab"}))
            }
            _ => None,
        }),
    );
    for message in ["first", "second"] {
        let (text, error) = run(
            &sender,
            "momo_session_send",
            json!({"session":"bot:스풋게임즈@데스크탑","message":message}),
        )
        .await;
        assert!(!error, "{text}");
    }
    let asked = asked.lock().unwrap();
    let spawns: Vec<_> = asked
        .iter()
        .filter(|(m, _)| m == "spawn")
        .map(|(_, a)| &a["request"])
        .collect();
    assert_eq!(spawns.len(), 1);
    assert_eq!(spawns[0]["join"], true);
    assert_eq!(spawns[0]["device"], "win");
    assert_eq!(spawns[0]["sessionPath"], id);
    assert_eq!(spawns[0]["resumeHandle"], json!(handle));
    assert!(!asked.iter().any(|(m, _)| m == "stored"));
    let deliveries: Vec<_> = asked
        .iter()
        .filter(|(m, a)| m == "command" && a["command"]["type"] == "prompt")
        .map(|(_, a)| a["tabId"].as_str().unwrap())
        .collect();
    assert_eq!(deliveries, ["gamesTab", "gamesTab"]);
    let prefs = root.0.join("prefs.json");
    crate::prefs::set(
        prefs.to_str().unwrap(),
        "sidebar.agentHidden",
        json!([journal]),
    )
    .unwrap();
    crate::ports::apply_state(host.host.port(), 1, &json!({"prefsFile":prefs}).to_string())
        .unwrap();
    assert!(
        host.bot_home("스풋게임즈", "mini", None, false)
            .unwrap_err()
            .message()
            .contains("hid")
    );
}

#[tokio::test]
async fn a_paired_bot_whose_home_is_a_native_conversation_is_its_open_tab_there() {
    let root = Scratch::new();
    let home = "0b9f6c1e-2c33-4f1d-9a51-7d1c2f0e4a10";
    let (control, asked, _) = ada(&root, Mails::default(), move |method, _| {
        (method == "botHome").then(|| json!({ "path": home, "name": "유유" }))
    })
    .await;
    let world = paired_bot_world(&root.0.join("Ada").to_string_lossy(), home);
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    let tabs = control.host.state().tabs.clone();
    let caller = tabs
        .iter()
        .find(|tab| tab.tab_id == "bot1")
        .unwrap()
        .clone();
    let target = control
        .bot_target(&caller, &tabs, "유유@맥북")
        .await
        .unwrap();
    assert_eq!(target.tab_id, "yuyu1");
    let asked = asked.lock().unwrap();
    let (_, args) = asked
        .iter()
        .find(|(method, _)| method == "botHome")
        .unwrap();
    assert_eq!(args["device"], "mac1");
    assert_eq!(args["fromBot"], true);
}

#[tokio::test]
async fn a_reply_to_a_bot_of_a_paired_computer_by_its_bare_name_reaches_that_computer() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Mails::default(), |method, _| {
        (method == "botHome").then(|| json!({ "path": "/s/t_remote.jsonl", "name": "유유" }))
    })
    .await;
    let world = paired_bot_world(&root.0.join("Ada").to_string_lossy(), "/s/t_remote.jsonl");
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    let tabs = control.host.state().tabs.clone();
    let caller = tabs
        .iter()
        .find(|tab| tab.tab_id == "bot1")
        .unwrap()
        .clone();
    // Before the paired computer shared its bots, the name is no bot anywhere.
    let none = control
        .bot_target(&caller, &tabs, "유유")
        .await
        .unwrap_err();
    assert!(none.message().contains("No bot"), "{}", none.message());
    let copy = |version: &str| json!({ "version": version, "state": { "bots": [{ "id": "yy", "name": "유유", "folder": "/bots/yuyu" }], "items": [] } });
    assert!(
        control
            .across()
            .copies
            .apply("mac1", "맥북", true, Some(&copy("e1.1")))
    );
    assert_eq!(
        control
            .bot_target(&caller, &tabs, "유유")
            .await
            .unwrap()
            .tab_id,
        "yuyu1"
    );
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, args)| method == "botHome" && args["device"] == "mac1")
    );
    // This computer's own bot of that name stays the one a bare name means.
    assert_eq!(
        control
            .bot_target(&caller, &tabs, "Ada")
            .await
            .unwrap()
            .tab_id,
        "bot1"
    );
    // Two paired computers with a bot of that name: the address has to say which.
    assert!(
        control
            .across()
            .copies
            .apply("mini1", "맥미니", true, Some(&copy("e2.1")))
    );
    let both = control
        .bot_target(&caller, &tabs, "유유")
        .await
        .unwrap_err();
    assert!(
        both.message().contains("bot:유유@<computer>"),
        "{}",
        both.message()
    );
}

#[tokio::test]
async fn a_failed_legacy_grant_leaves_access_unchanged_and_messaging_available() {
    let root = Scratch::new();
    let (host, _) = started_with(
        &root,
        json!([{"id":"ada","name":"Ada","folder":root.0,"home":"/s/ada.jsonl"}]),
    );
    let registry = root.0.join("bots.json");
    std::fs::remove_file(&registry).unwrap();
    std::fs::create_dir(&registry).unwrap();
    assert!(
        host.bots_command(json!({"action":"allowLegacyPeers","ids":["ada"]}))
            .await
            .is_err()
    );
    assert!(host.bot_named("ada").unwrap().undecided_reach());
    assert_eq!(
        host.bot_home("Ada", "peer", None, true).unwrap()["path"],
        "/s/ada.jsonl"
    );
}

#[tokio::test]
async fn paired_messages_ignore_legacy_reach_without_rewriting_the_bot() {
    for fields in [
        json!({"reach":[],"allPaired":false}),
        json!({"reach":["other"]}),
        json!({"reach":[],"legacyPeerRequest":"Old laptop"}),
        json!({}),
    ] {
        let root = Scratch::new();
        let mut row = json!({"id":"ada","name":"Ada","folder":root.0,"home":"/s/ada.jsonl"});
        row.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let (host, _) = started_with(&root, json!([row]));
        let registry = root.0.join("bots.json");
        let before = std::fs::read(&registry).unwrap();
        for from_bot in [true, false] {
            let home = host
                .bot_home("aDa", "peer", Some("Mini"), from_bot)
                .unwrap();
            assert_eq!(home["path"], "/s/ada.jsonl");
        }
        assert!(host.bot_home("Ada", "", Some("Mini"), true).is_err());
        assert_eq!(std::fs::read(&registry).unwrap(), before);
        assert!(
            host.bots_state()["bots"][0]
                .get("legacyPeerRequest")
                .is_none()
        );
    }
}

#[tokio::test]
async fn paired_messages_keep_pause_and_legacy_access_settings_independent() {
    let root = Scratch::new();
    let (host, _) = started_with(
        &root,
        json!([
            {"id":"a","name":"Ada","folder":root.0,"home":"/s/a.jsonl"},
            {"id":"b","name":"Paused","folder":root.0,"paused":true},
        ]),
    );
    assert!(
        host.bot_home("Paused", "peer", None, true)
            .unwrap_err()
            .message()
            .contains("paused")
    );
    let (_, denied) = run(
        &host,
        "momo_bot",
        json!({"action":"set","bot":"Ada","reach":[]}),
    )
    .await;
    assert!(denied);
    for request in [
        json!({"action":"update","id":"a","reach":[],"pairedWeb":true}),
        json!({"action":"allowLegacyPeers","ids":["a"],"allow":"false"}),
        json!({"action":"allowLegacyPeers","ids":["a"],"allow":null}),
        json!({"action":"allowLegacyPeers","ids":["a","b"]}),
    ] {
        assert!(host.bots_command(request).await.is_err());
    }
    host.bots_command(json!({"action":"allowLegacyPeers","ids":["a"],"allow":false}))
        .await
        .unwrap();
    drop(host);
    let (host, _) = started_with(&root, Value::Null);
    assert_eq!(host.bot_named("a").unwrap().all_paired, Some(false));
    assert!(
        host.bots_command(json!({"action":"allowLegacyPeers","ids":["a"]}))
            .await
            .is_err()
    );
    assert_eq!(
        host.bot_home("Ada", "peer", None, true).unwrap()["path"],
        "/s/a.jsonl"
    );
}

/// Orca's `bot-types.ts:207` `permissionMode`: the owner picks how a bot's chats start; the bot cannot widen it.
#[tokio::test]
async fn only_the_owner_picks_the_approval_mode_and_skill_projects_a_bots_chats_start_with() {
    let root = Scratch::new();
    let (control, _, id) = ada(&root, Mails::default(), |_, _| None).await;
    let launch = |control: &AgentControl| control.bots_state()["bots"][0]["launch"].clone();
    assert_eq!(launch(&control), json!([]));
    let outcome = control
        .run(
            "bot1",
            "momo_bot",
            json!({ "action": "set", "approval": "yolo" }),
            None,
        )
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert_eq!(control.bot_named("Ada").unwrap().chat_approval, None);
    assert_eq!(launch(&control), json!([]));

    let repo = root.0.join("repo").to_string_lossy().into_owned();
    control
        .bots_command(json!({ "action": "update", "id": id, "chatApproval": "always-ask", "skillProjects": [repo] }))
        .await
        .unwrap();
    let flags = launch(&control);
    assert_eq!(flags[0], "--approval-mode");
    assert_eq!(flags[1], "always-ask");
    assert_eq!(flags[2], "--config");
    // A v2 seed does not prepare the skill overlay. A real local spawn does.
    let overlay_path = flags[3].as_str().unwrap();
    std::fs::remove_file(overlay_path).unwrap();
    control
        .items_query(json!({"device":null,"action":"itemsFeed","protocol":2}))
        .await
        .unwrap();
    assert!(!Path::new(overlay_path).exists());
    assert_eq!(
        control.bot_launch_for("/somewhere/else"),
        json!({ "args": [], "env": {} })
    );
    let folder = control.bot_named(&id).unwrap().folder;
    let bot_launch = control.bot_launch_for(&folder);
    assert_eq!(bot_launch["args"], flags);
    assert_eq!(bot_launch["approvalMode"], "always-ask");
    let overlay = std::fs::read_to_string(flags[3].as_str().unwrap()).unwrap();
    let overlay: Value = serde_json::from_str(&overlay).unwrap();
    let dirs = overlay["skills"]["customDirectories"].as_array().unwrap();
    assert_eq!(dirs, &[json!(Path::new(&repo).join(".momo/skills"))]);
    assert!(
        control
            .bots_command(json!({ "action": "update", "id": id, "chatApproval": "everything" }))
            .await
            .is_err()
    );
    control
        .bots_command(
            json!({ "action": "update", "id": id, "chatApproval": null, "skillProjects": [] }),
        )
        .await
        .unwrap();
    assert_eq!(launch(&control), json!([]));
}

/// A bot chat's omp starts held to its owner's host MCP scope (`MOMO_BOT_HOST_MCP`, read by the bridge before stock
/// builds the session): JSON null = every server, `[]` = none, a list = only those; a folder that is no bot's gets none.
#[tokio::test]
async fn a_bot_chats_spawn_carries_its_owners_host_mcp_scope() {
    let root = Scratch::new();
    let (control, _, id) = ada(&root, Mails::default(), |_, _| None).await;
    let folder = control.bot_named(&id).unwrap().folder;
    let env = |control: &AgentControl| control.bot_launch_for(&folder)["env"].clone();
    assert_eq!(env(&control)["MOMO_BOT_HOST_MCP"], "null");
    assert_eq!(
        env(&control)["MOMO_BOT_TITLE_HOME"],
        json!(control.bot_named(&id).unwrap().home)
    );
    for (scope, seen) in [
        (json!([]), "[]"),
        (json!(["linear"]), "[\"linear\"]"),
        (Value::Null, "null"),
    ] {
        control
            .bots_command(json!({ "action": "update", "id": id, "hostMcp": scope }))
            .await
            .unwrap();
        assert_eq!(env(&control)["MOMO_BOT_HOST_MCP"], seen);
    }
    assert_eq!(control.bot_launch_for("/somewhere/else")["env"], json!({}));
}

/// Orca's `bot-host-mcp-access.ts`, narrowed per server: only the owner sets which host MCP servers a bot's chats may
/// use, every live chat is handed the change before the owner's answer (so a revoked server is refused from then on),
/// and a paired device's feed never carries the list.
#[tokio::test]
async fn only_the_owner_narrows_a_bots_host_mcp_and_its_live_chat_has_it_before_the_answer() {
    let root = Scratch::new();
    let (control, asked, id) = ada(&root, Mails::default(), |_, _| None).await;
    control.bots_tick().await;
    let last = || bot_calls(&asked).last().map(|call| call.0.clone()).unwrap();
    assert_eq!(
        last()["hostMcp"],
        Value::Null,
        "every server until the owner narrows it"
    );
    assert!(control.bot_named(&id).unwrap().host_mcp_allows("github"));

    let sent = bot_calls(&asked).len();
    control
        .bots_command(
            json!({ "action": "update", "id": id, "hostMcp": [" github ", "linear", "github"] }),
        )
        .await
        .unwrap();
    assert_eq!(
        bot_calls(&asked).len(),
        sent + 1,
        "handed to the live chat within the update"
    );
    assert_eq!(last()["hostMcp"], json!(["github", "linear"]));
    let bot = control.bot_named(&id).unwrap();
    assert!(bot.host_mcp_allows("linear") && !bot.host_mcp_allows("slack"));
    assert_eq!(
        control.bots_state()["bots"][0]["hostMcp"],
        json!(["github", "linear"])
    );

    // A revocation reaches the chat before the answer too; an unchanged list asks it nothing.
    control
        .bots_command(json!({ "action": "update", "id": id, "hostMcp": ["linear"] }))
        .await
        .unwrap();
    assert_eq!(last()["hostMcp"], json!(["linear"]));
    let sent = bot_calls(&asked).len();
    control
        .bots_command(json!({ "action": "update", "id": id, "hostMcp": ["linear"] }))
        .await
        .unwrap();
    assert_eq!(bot_calls(&asked).len(), sent);

    for wrong in [json!("linear"), json!([""]), json!(["../x"]), json!([7])] {
        assert!(
            control
                .bots_command(json!({ "action": "update", "id": id, "hostMcp": wrong }))
                .await
                .is_err()
        );
    }
    assert_eq!(
        control.bot_named(&id).unwrap().host_mcp,
        Some(vec!["linear".to_owned()])
    );

    // The row a paired device keeps carries no list: its settings page asks for it, and changes it there.
    let peer = control
        .items_query_from(&json!({"protocol":2,"action":"itemsFeed"}))
        .unwrap();
    assert!(peer["bots"][0].get("hostMcp").is_none(), "{peer}");
    let access = control
        .bots_from(
            json!({"action":"access", "id": id}),
            "dev-b",
            "MacBook",
            None,
        )
        .await
        .unwrap();
    assert_eq!(access["hostMcp"], json!(["linear"]));

    // Back to every server: the chat is told null, and the record carries no list.
    control
        .bots_from(
            json!({"action":"update", "id": id, "hostMcp": null}),
            "dev-b",
            "MacBook",
            None,
        )
        .await
        .unwrap();
    assert_eq!(last()["hostMcp"], Value::Null);
    assert_eq!(control.bot_named(&id).unwrap().host_mcp, None);
}

/// Orca's `bot-work-store.ts`: a session a bot's chat opened is its worker, with its branch; one of the bot's own chats
/// never is.
#[tokio::test]
async fn a_session_a_bots_chat_opened_is_its_worker_with_its_branch() {
    let root = Scratch::new();
    let folder = root.0.join("Ada").to_string_lossy().into_owned();
    let mut world = bot_world(&folder);
    world["tabs"].as_array_mut().unwrap().extend([
        tab("kid1", json!({ "title": "Fix the build", "cwd": "/other-repo", "sessionPath": "/s/worker.jsonl", "openedBySession": "/s/chat2.jsonl", "worktree": worktree("omp/agent/fix"), "busy": true })),
        tab("manual", json!({ "title": "Fix the build", "cwd": "/other-repo", "sessionPath": "/s/manual.jsonl" })),
        tab("chat2", json!({ "cwd": folder, "sessionPath": "/s/now-in-this-tab.jsonl" })),
        tab("reopened", json!({ "cwd": folder, "sessionPath": "/s/chat2.jsonl" })),
        tab("peer", json!({ "device": "other-host", "cwd": folder, "sessionPath": "/s/chat2.jsonl" })),
    ]);
    world["parents"] = json!({
        "kid1": { "callerTabId": "chat2" },
        "work1": { "callerTabId": "peer" }
    });
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        items: None,
        ..bot_files(&root)
    };
    let (control, asked) = rig_files(
        world,
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    );
    let (text, is_error) = run(
        &control,
        "momo_bot",
        json!({ "action": "create", "name": "Ada" }),
    )
    .await;
    assert!(!is_error, "{text}");
    control.observe_bots();
    let workers = control.bots_state()["bots"][0]["workers"].clone();
    assert_eq!(workers.as_array().unwrap().len(), 1, "{workers}");
    assert_eq!(workers[0]["session"], "/s/worker.jsonl");
    assert_eq!(workers[0]["openedBySession"], "/s/chat2.jsonl");
    assert_eq!(workers[0]["branch"], "omp/agent/fix");
    assert_eq!(workers[0]["state"], "working");
    assert_eq!(workers[0]["tabId"], "kid1");

    let listing = control
        .run("reopened", "momo_bot", json!({"action":"workers"}), None)
        .await;
    assert!(!listing.is_error, "{}", listing.text);
    assert!(listing.text.contains("Fix the build"));
    assert!(!listing.text.contains("openedBySession"));
    let outside = control
        .run(
            "manual",
            "momo_bot",
            json!({"action":"workers","bot":"Ada"}),
            None,
        )
        .await;
    assert!(outside.is_error);

    let (restored, _) = rig_files(
        json!({ "tabs": [] }),
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    );
    let closed = restored.bots_state()["bots"][0]["workers"][0].clone();
    assert_eq!(closed["session"], "/s/worker.jsonl");
    assert_eq!(closed["openedBySession"], "/s/chat2.jsonl");
    assert_eq!(closed["state"], "closed");

    let hand = control
        .run(
            "kid1",
            "momo_bot",
            json!({ "action": "hand", "bot": "Ada", "session": "work1", "text": "Take over" }),
            None,
        )
        .await;
    assert!(hand.is_error && hand.text.contains("Report to your opener"));
    let calls = asked.lock().unwrap();
    assert!(!calls.iter().any(|(op, _)| op == "setOpener"));
}

#[tokio::test]
async fn a_saved_worker_restores_only_the_chat_its_journal_named() {
    let root = Scratch::new();
    let file = root.0.join("bots.json");
    let origin = "/s/dispatch.jsonl";
    let since = "2026-11-01T00:00:00Z";
    let workers = json!([
        { "session": "/s/worker.jsonl", "openedBySession": origin, "title": "Review", "cwd": "/repo", "branch": null, "since": since },
        { "session": "/s/older.jsonl", "title": "Review", "cwd": "/repo", "branch": null, "since": since }
    ]);
    let journal = json!([{
        "id": "courier", "name": "Courier", "folder": root.0.join("courier"),
        "home": "/s/home.jsonl", "sessions": ["/s/home.jsonl", origin], "workers": workers
    }]);
    std::fs::write(&file, journal.to_string()).unwrap();
    let (restored, _) = rig_files(
        json!({ "tabs": [] }),
        Caps::default(),
        &Files {
            bots: Some(file),
            ..bot_files(&root)
        },
        bots_main(Mails::default(), |_, _| None),
    );
    let state = restored.bots_state();
    let workers = state["bots"][0]["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2);
    assert_eq!(workers[0]["session"], "/s/worker.jsonl");
    assert_eq!(workers[0]["openedBySession"], origin);
    assert_eq!(workers[1]["session"], "/s/older.jsonl");
    assert!(workers[1].get("openedBySession").is_none());
}

/// Orca's `sharing/bot-package-archive.ts`, as a local file: a bot's soul, skills and memory topics go out and come
/// back as a new bot; one holding a credential is not exported.
#[tokio::test]
async fn a_bot_exported_to_a_package_file_comes_back_as_a_new_bot() {
    let root = Scratch::new();
    let (control, _, id) = ada(&root, Mails::default(), |_, _| None).await;
    let folder = root.0.join("Ada");
    std::fs::write(
        folder.join("SOUL.md"),
        "# Ada\n\nShe reviews pull requests.\n",
    )
    .unwrap();
    std::fs::create_dir_all(folder.join(".omp/skills/review")).unwrap();
    std::fs::write(
        folder.join(".omp/skills/review/SKILL.md"),
        "---\nname: review\n---\nRead the diff.\n",
    )
    .unwrap();
    std::fs::create_dir_all(folder.join("memory")).unwrap();
    std::fs::write(folder.join("memory/repos.md"), "- o/r is the main repo\n").unwrap();
    std::fs::write(folder.join("MEMORY.md"), "- the owner's private fact\n").unwrap();
    std::fs::write(folder.join("picture.png"), b"original picture").unwrap();
    let file = root
        .0
        .join("ada.momo-bot.json")
        .to_string_lossy()
        .into_owned();
    let answer = control
        .bots_command(json!({ "action": "export", "id": id, "file": file }))
        .await
        .unwrap();
    assert_eq!(answer["file"], file.as_str());
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(!written.contains("private fact"), "{written}");
    let mut legacy: Value = serde_json::from_str(&written).unwrap();
    assert!(legacy.get("picture").is_none());
    legacy["picture"] = json!(
        "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a1ZkAAAAASUVORK5CYII="
    );
    std::fs::write(&file, legacy.to_string()).unwrap();

    let selection = crate::fs::bot_package_pick::offer("phone-A", Path::new(&file)).unwrap();
    let import = |caller: &str, selection: &str| json!({ "action": "importPackage", "caller": caller, "selectionId": selection });
    for bad in [
        import("phone-B", &selection),
        import("phone-A", "unknown"),
        import("phone-A", &file),
        json!({"action":"importPackage","file":file}),
    ] {
        assert!(control.bots_command(bad).await.is_err());
    }
    let selected = import("phone-A", &selection);
    for denied in [selected.clone(), json!({"action":"pickPackage"})] {
        assert!(
            control
                .bots_from(denied, "peer", "Computer", None)
                .await
                .is_err()
        );
    }
    let state = control.bots_command(selected.clone()).await.unwrap();
    assert!(control.bots_command(selected).await.is_err());
    let copy = state["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["name"] == "Ada 2")
        .cloned()
        .unwrap();
    let copied = std::path::PathBuf::from(copy["folder"].as_str().unwrap());
    assert_ne!(copied, folder);
    assert!(
        std::fs::read_to_string(copied.join("SOUL.md"))
            .unwrap()
            .contains("reviews pull requests")
    );
    // A skill an older bot kept in `.omp/skills` comes back in the new bot's runtime-neutral `skills/`.
    assert!(copied.join("skills/review/SKILL.md").is_file());
    assert!(!copied.join(".omp").exists());
    assert!(
        std::fs::read_to_string(copied.join("memory/repos.md"))
            .unwrap()
            .contains("main repo")
    );
    assert!(!copied.join("MEMORY.md").exists());
    assert!(copy.get("picture").is_none());
    assert!(!copied.join("picture.png").exists());
    assert_eq!(
        std::fs::read(folder.join("picture.png")).unwrap(),
        b"original picture"
    );
    control
        .bots_command(json!({ "action": "export", "id": copy["id"], "file": file }))
        .await
        .unwrap();
    let exported: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert!(exported.get("picture").is_none());

    std::fs::write(
        folder.join("memory/keys.md"),
        "token ghp_0123456789abcdefghijABCDEFGHIJ\n",
    )
    .unwrap();
    let refused = control
        .bots_command(json!({ "action": "export", "id": id, "file": file }))
        .await;
    assert!(refused.is_err());
}

#[tokio::test]
async fn a_session_handed_to_a_bot_gets_its_home_chat_as_opener_and_the_text_from_it() {
    let root = Scratch::new();
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        items: None,
        ..bot_files(&root)
    };
    let (control, asked, id) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let mut world = bot_world(&root.0.join("Ada").to_string_lossy());
    let rex = root.0.join("Rex").to_string_lossy().into_owned();
    world["tabs"].as_array_mut().unwrap().push(tab(
        "rex1",
        json!({ "cwd": rex, "sessionPath": "/s/rex.jsonl" }),
    ));
    world["parents"] = json!({ "work1": { "callerTabId": "rex1" } });
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    control
        .bots_command(json!({ "action": "create", "name": "Rex" }))
        .await
        .unwrap();
    control.observe_bots();
    assert_eq!(
        control.bot_named("Rex").unwrap().workers[0].session,
        "/s/work.jsonl"
    );
    control
        .bots_command(json!({ "action": "handTo", "id": id, "session": "work1", "text": "Finish the release notes" }))
        .await
        .unwrap();
    let asked = asked.lock().unwrap().clone();
    let opener = asked
        .iter()
        .find(|(method, _)| method == "setOpener")
        .unwrap();
    assert_eq!(opener.1, json!({ "tabId": "work1", "openerTabId": "bot1" }));
    let prompt = asked
        .iter()
        .find(|(method, args)| {
            method == "command" && args["tabId"] == "work1" && args["command"]["type"] == "prompt"
        })
        .unwrap();
    assert!(
        prompt.1["command"]["message"]
            .as_str()
            .unwrap()
            .contains("Finish the release notes")
    );
    // Restart before another tick can see the new opener. Neither tab is open.
    let (restored, _) = rig_files(
        json!({ "tabs": [] }),
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    );
    assert!(restored.bot_named("Rex").unwrap().workers.is_empty());
    let ada = restored.bot_named("Ada").unwrap();
    assert_eq!(ada.workers.len(), 1);
    assert_eq!(ada.workers[0].session, "/s/work.jsonl");
    assert_eq!(
        ada.workers[0].opened_by_session.as_deref(),
        Some("/s/bot.jsonl")
    );
    assert_eq!(
        ada.workers[0].origin,
        Some(crate::agentctl::journal::bots::WorkerOrigin::Handed)
    );
    assert!(!restored.worker_opened_by_bot(&ada, &ada.workers[0]));
}

/// A tab of another computer may carry the id asked for, or its session file's path: neither is this computer's session.
#[tokio::test]
async fn a_hand_over_never_takes_another_computers_tab() {
    let root = Scratch::new();
    let (control, asked, id) = ada(&root, Mails::default(), |_, _| None).await;
    let mut world = bot_world(&root.0.join("Ada").to_string_lossy());
    let away = json!({ "device": "studio", "sessionPath": "/s/away.jsonl" });
    world["tabs"][3] = tab("work1", away);
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    for session in ["work1", "/s/away.jsonl"] {
        let hand = json!({ "action": "handTo", "id": id, "session": session, "text": "Finish" });
        let refused = control.bots_command(hand).await.unwrap_err();
        assert!(
            refused.message().contains("not open in a tab"),
            "{}",
            refused.message()
        );
    }
    assert!(control.bot_named("Ada").unwrap().workers.is_empty());
    let asked = asked.lock().unwrap();
    assert!(!asked.iter().any(|(method, _)| method == "setOpener"));
}

/// What refuses the message refuses the hand-over before the bot has the session: one hidden from agents
/// (`sidebar.agentHidden`), and a paused bot's chat.
#[tokio::test]
async fn a_refused_hand_over_leaves_the_session_and_the_bot_as_they_were() {
    let root = Scratch::new();
    let (control, asked, id) = ada(&root, Mails::default(), |_, _| None).await;
    let mut world = bot_world(&root.0.join("Ada").to_string_lossy());
    world["tabs"][3]["hidden"] = json!(true);
    let rex = root.0.join("Rex").to_string_lossy().into_owned();
    world["tabs"].as_array_mut().unwrap().push(tab(
        "rex1",
        json!({ "cwd": rex, "sessionPath": "/s/rex.jsonl" }),
    ));
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    control
        .bots_command(json!({ "action": "create", "name": "Rex" }))
        .await
        .unwrap();
    control.observe_bots();
    let rex = control.bot_named("Rex").unwrap().id;
    control
        .bots_command(json!({ "action": "update", "id": rex, "paused": true }))
        .await
        .unwrap();
    for (session, why) in [("work1", "hid this session"), ("rex1", "is paused")] {
        let hand = json!({ "action": "handTo", "id": id, "session": session, "text": "Finish" });
        let refused = control.bots_command(hand).await.unwrap_err();
        assert!(refused.message().contains(why), "{}", refused.message());
        assert!(control.bot_named("Ada").unwrap().workers.is_empty());
        let asked = asked.lock().unwrap();
        assert!(!asked.iter().any(|(method, _)| method == "setOpener"));
    }
}

#[tokio::test]
async fn bot_creation_persists_only_the_model_requested_by_the_caller() {
    let root = Scratch::new();
    let journal = root.0.join("bots.json");
    let mut files = bot_files(&root);
    files.bots = Some(journal.clone());
    let (control, _) = rig_files(
        bot_world("/empty"),
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    );
    control
        .bots_command(json!({"action":"create", "name":"Inherited"}))
        .await
        .unwrap();
    let (text, failed) = run(
        &control,
        "momo_bot",
        json!({"action":"create", "name":"Pinned", "model":"host/pinned"}),
    )
    .await;
    assert!(!failed, "{text}");
    let restored = crate::agentctl::journal::bots::Bots::new(Some(journal));
    assert_eq!(restored.find("Inherited").unwrap().model, None);
    assert_eq!(
        restored.find("Pinned").unwrap().model.as_deref(),
        Some("host/pinned")
    );
}

#[tokio::test]
async fn the_owners_create_carries_the_purpose_and_a_refused_seed_makes_no_bot() {
    let root = Scratch::new();
    let (control, _asked, _id) = ada(&root, Mails::default(), |_, _| None).await;
    let state = control
        .bots_command(json!({
            "action": "create",
            "name": "Rex",
            "purpose": "Reviews pull requests.",
            "skills": [{ "name": "pr-review", "content": "# Review\nRead the diff." }],
        }))
        .await
        .unwrap();
    let rex = state["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["name"] == "Rex")
        .unwrap();
    assert_eq!(rex["specialty"], json!("Reviews pull requests."));
    assert!(root.0.join("Rex/skills/pr-review/SKILL.md").is_file());
    let refused = control
        .bots_command(json!({ "action": "create", "name": "Bad", "skills": [{ "name": "../x", "content": "x" }] }))
        .await;
    assert!(refused.is_err());
    assert!(control.bot_named("Bad").is_err());
    assert!(
        !root.0.join("bad").exists(),
        "the folder it made goes with it"
    );
    let old_picture = root.0.join("Rex/picture.png");
    std::fs::write(&old_picture, b"owner's file").unwrap();
    let state = control
        .bots_command(json!({ "action": "update", "id": rex["id"], "picture": null, "quiet": ["done", "nonsense"] }))
        .await
        .unwrap();
    let rex = state["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["name"] == "Rex")
        .unwrap();
    assert!(rex.get("quiet").is_none());
    assert!(rex.get("picture").is_none());
    assert_eq!(std::fs::read(&old_picture).unwrap(), b"owner's file");
    let soul = control
        .bots_command(json!({ "action": "file", "id": rex["id"], "file": "SOUL.md" }))
        .await
        .unwrap();
    assert_eq!(soul["content"], json!("# Rex\n\nReviews pull requests.\n"));
}

#[tokio::test]
async fn the_local_and_paired_v1_snapshots_show_only_recent_items_and_events() {
    let root = Scratch::new();
    let events: Vec<_> = (1..=51)
        .map(|id| json!({"id":id,"actor":"bot","kind":"commented","at":"now"}))
        .collect();
    let recent = json!({"id":"open","bot":"b","number":1,"session":"chat","title":"Open","status":"working","events":events});
    let expired = json!({"id":"old","bot":"b","number":2,"session":"chat","title":"Old","status":"done","closed":-1e15});
    let file = root.0.join("items.json");
    let bytes = json!([recent, expired]).to_string();
    std::fs::write(&file, &bytes).unwrap();
    let (control, _) = rig_files(
        bot_world("demo"),
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), |_, _| None),
    );
    let local = control.bots_state();
    let paired = control.bots_share();
    for items in [&local["items"], &paired["state"]["items"]] {
        assert_eq!(items.as_array().unwrap().len(), 1);
        assert_eq!(items[0]["id"], "open");
        assert_eq!(items[0]["events"].as_array().unwrap().len(), 50);
        assert_eq!(items[0]["events"][0]["id"], 2);
        assert_eq!(items[0]["events"][49]["id"], 51);
    }
    assert_eq!(std::fs::read_to_string(file).unwrap(), bytes);
}

#[tokio::test]
async fn show_keeps_a_grouped_questions_context_after_its_event_scrolls_out() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), |_, _| None).await;
    let tool = |args: Value| control.run("bot1", "momo_item", args, None);
    let context = format!("{}Only the capture copies.", "가".repeat(350));
    for args in [
        json!({"action":"add", "title":"Clean up"}),
        json!({"action":"set", "item":"1", "ask":context, "asks":[
            {"question":"Delete copies?", "options":["Yes", "No"]},
            {"question":"Keep logs?", "options":["Yes", "No"]}
        ]}),
    ] {
        let out = tool(args).await;
        assert!(!out.is_error, "{}", out.text);
    }
    let show = || tool(json!({"action":"show", "item":"1"}));
    assert_eq!(show().await.text.matches(&context).count(), 1);
    for index in 0..10 {
        let out =
            tool(json!({"action":"comment", "item":"1", "text":format!("Note {index}")})).await;
        assert!(!out.is_error, "{}", out.text);
    }
    let out = show().await;
    assert!(out.text.contains("Delete copies?") && out.text.contains("Keep logs?"));
    assert_eq!(out.text.matches(&context).count(), 1, "{}", out.text);
}

#[tokio::test]
async fn a_questions_pictures_are_kept_with_it_and_only_real_ones_are_taken() {
    let root = Scratch::new();
    let files = Files {
        bots: Some(root.0.join("profile").join("bots.json")),
        ..bot_files(&root)
    };
    let (control, _, bot_id) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let tool = |args: Value| control.run("bot1", "momo_item", args, None);
    assert!(!tool(json!({"action":"add", "title":"Look"})).await.is_error);
    let question = || {
        let item = control.items().find(&bot_id, "1").unwrap().cloned();
        item.unwrap().question
    };
    let shots = root.0.join("새 폴더");
    std::fs::create_dir(&shots).unwrap();
    let png = momo_base::fs::picture::pixel_png();
    let shot = shots.join("비교 1.png").to_string_lossy().into_owned();
    std::fs::write(&shot, &png).unwrap();
    std::fs::write(root.0.join("Ada").join("near.png"), &png).unwrap();
    let text = shots.join("notes.png").to_string_lossy().into_owned();
    std::fs::write(&text, "no picture").unwrap();

    // One that may not be shown refuses the whole ask, and the item stays as it was.
    let gone = shots.join("gone.png").to_string_lossy().into_owned();
    let web = "https://example.com/a.png".to_owned();
    for bad in [&gone, &text, &web, &"../out.png".to_owned()] {
        let ask = json!({"action":"set", "item":"1", "ask":"Which?", "images":[shot, bad]});
        let out = tool(ask).await;
        assert!(out.is_error && out.text.contains(bad), "{}", out.text);
    }
    let many = vec![shot.clone(); 7];
    for bad in [
        json!({"action":"set", "item":"1", "ask":"Which?", "images":many}),
        json!({"action":"set", "item":"1", "asks":[{"question":"Which?", "images":many}]}),
        json!({"action":"set", "item":"1", "images":[shot]}),
    ] {
        assert!(tool(bad).await.is_error);
    }
    assert_eq!(question(), None);
    let store = root.0.join("profile").join("chat-images");
    assert!(!store.exists());

    // A path in the words alone is never read here.
    let words = format!("Which? {shot}");
    let out = tool(json!({"action":"set", "item":"1", "ask":words, "options":["A"]})).await;
    assert!(!out.is_error, "{}", out.text);
    let plain = question().unwrap();
    assert!(plain.images.is_empty() && !store.exists());
    assert_eq!(json!(plain).get("images"), None);

    // Pictures can join a question that waits: it stays the same question.
    let out = tool(json!({"action":"set", "item":"1", "images":[shot]})).await;
    assert!(!out.is_error, "{}", out.text);
    let joined = question().unwrap();
    assert_eq!((joined.id, joined.images.len()), (plain.id, 1));

    let ask = json!({"action":"set", "item":"1", "ask":"Two things", "images":[shot], "asks":[
        {"question":"First?"},
        {"question":"Second?", "images":["near.png", shot]}
    ]});
    let out = tool(ask).await;
    assert!(
        out.text.contains("Images shown with the question: 3."),
        "{}",
        out.text
    );
    let digest = momo_base::sha256_hex(&png);
    let image = |name: &str| json!({"name":name, "url":format!("momo-image:{digest}")});
    let kept = json!(question().unwrap());
    assert_eq!(kept["images"], json!([image("비교 1.png")]));
    assert_eq!(kept["decisions"][0].get("images"), None);
    assert_eq!(
        kept["decisions"][1]["images"],
        json!([image("near.png"), image("비교 1.png")])
    );
    // The files go; the copy the question names stays.
    std::fs::remove_dir_all(&shots).unwrap();
    assert_eq!(std::fs::read(store.join(digest)).unwrap(), png);
}

#[tokio::test]
async fn an_answer_names_its_question_and_a_resent_comment_posts_once() {
    let root = Scratch::new();
    let mails = Mails::default();
    let (control, _, bot_id) = ada(&root, mails.clone(), |_, _| None).await;
    let tool = |args: Value| control.run("bot1", "momo_item", args, None);
    assert!(
        !tool(json!({ "action": "add", "title": "Plan the trip" }))
            .await
            .is_error
    );
    let out = tool(json!({
        "action": "set",
        "item": "1",
        "ask": "Two things first.",
        "asks": [
            { "question": "Which day?", "options": ["Mon", "Tue"], "recommended": 1 },
            { "question": "Who comes?", "options": ["Ann", "Bo"], "multi": true }
        ]
    }))
    .await;
    assert!(!out.is_error, "{}", out.text);
    let item = control
        .items()
        .find(&bot_id, "1")
        .unwrap()
        .cloned()
        .unwrap();
    let question = item.question.clone().unwrap();
    assert_eq!(item.status, "needs_you");
    assert_eq!(question.decisions.len(), 2);
    let asked = item
        .events
        .iter()
        .rfind(|event| event.kind == "asked")
        .unwrap();
    assert_eq!(
        question.id, asked.id,
        "the question names the event that asked it"
    );
    assert!(asked.text.as_deref().unwrap().contains("2. Who comes?"));
    // A comment sent twice with one request id is one comment and one mail.
    for _ in 0..2 {
        control
            .bots_command(
                json!({ "action": "item", "id": item.id, "comment": "soon", "requestId": "r1" }),
            )
            .await
            .unwrap();
    }
    let commented = control.items().get(&item.id).cloned().unwrap();
    assert_eq!(commented.version, item.version + 1);
    assert_eq!(
        delivered(&mails, &format!("item-{}-v{}", item.id, commented.version)),
        1
    );
    // The bot asks again: an answer to the first question is refused and writes nothing.
    tool(
        json!({ "action": "set", "item": "1", "ask": "Rather Friday?", "options": ["Yes", "No"] }),
    )
    .await;
    let again = control.items().get(&item.id).cloned().unwrap();
    assert_ne!(again.question.as_ref().unwrap().id, question.id);
    let state = control
        .bots_command(json!({ "action": "item", "id": item.id, "answer": { "text": "Mon", "question": question.id } }))
        .await
        .unwrap();
    assert_eq!(state["refused"], json!("question_changed"));
    assert_eq!(
        control.items().get(&item.id).unwrap().version,
        again.version
    );
    // An answer to the question it names goes through and starts a turn.
    let state = control
        .bots_command(json!({ "action": "item", "id": item.id, "answer": { "choice": 0, "question": again.question.as_ref().unwrap().id } }))
        .await
        .unwrap();
    assert_eq!(state.get("refused"), None);
    let answered = control.items().get(&item.id).cloned().unwrap();
    assert_eq!(answered.status, "working");
    let event = answered
        .events
        .iter()
        .rfind(|event| event.kind == "answered")
        .unwrap();
    assert_eq!(event.text.as_deref(), Some("Yes"));
    assert_eq!(
        event.question,
        again.question.as_ref().map(|question| question.id)
    );
    assert_eq!(
        delivered(&mails, &format!("item-{}-v{}", item.id, answered.version)),
        1
    );
}

#[tokio::test]
async fn bot_self_decision_closes_inbox_but_does_not_authorize_dependents() {
    let root = Scratch::new();
    let (control, _, bot_id) = ada(&root, Mails::default(), |_, _| None).await;
    let tool = |args: Value| control.run("bot1", "momo_item", args, None);
    assert!(
        !tool(json!({"action":"add","title":"Ship the fix"}))
            .await
            .is_error
    );
    let mut previous = None;
    for (action, kind, reason) in [
        ("withdraw", "withdrawn", "Upstream removed this target."),
        (
            "self_decide",
            "self_decided",
            "The release policy specifies Current.",
        ),
    ] {
        let out =
            tool(json!({"action":"set","item":"1","ask":"Proceed?","options":["proceed"]})).await;
        let item = control
            .items()
            .find(&bot_id, "1")
            .unwrap()
            .cloned()
            .unwrap();
        let question = item.question.as_ref().unwrap().id;
        assert!(out.text.contains(&format!("[question {question}]")));
        if let Some(old) = previous {
            let stale =
                tool(json!({"action":action,"item":"1","question":old,"note":reason})).await;
            assert!(stale.is_error);
            let reply = control
                .bots_command(json!({
                    "action":"item","id":item.id,"answer":{"question":old,"text":"proceed"}
                }))
                .await
                .unwrap();
            assert_eq!(reply["refused"], "question_changed");
        }
        let empty = tool(json!({"action":action,"item":"1","question":question,"note":" "})).await;
        assert!(empty.is_error);
        assert_eq!(control.items().get(&item.id).unwrap().version, item.version);
        let out = tool(json!({"action":action,"item":"1","question":question,"note":reason})).await;
        assert!(!out.is_error, "{}", out.text);
        let settled = control.items().get(&item.id).cloned().unwrap();
        assert_eq!(settled.status, "working");
        assert!(settled.question.is_none());
        let event = settled
            .events
            .iter()
            .find(|e| e.question == Some(question))
            .unwrap();
        assert_eq!(event.kind, kind);
        assert_eq!(event.actor, "bot");
        assert_eq!(event.text.as_deref(), Some(reason));
        assert!(!settled.events.iter().any(|e| e.kind == "answered"));
        let late = control
            .bots_command(json!({
                "action":"item","id":item.id,"answer":{"question":question,"text":"proceed"}
            }))
            .await
            .unwrap();
        assert_eq!(late["refused"], "question_changed");
        assert_eq!(
            control.items().get(&item.id).unwrap().version,
            settled.version
        );
        previous = Some(question);
    }
    tool(json!({"action":"set","item":"1","ask":"Proceed?","options":["proceed"]})).await;
    let item = control
        .items()
        .find(&bot_id, "1")
        .unwrap()
        .cloned()
        .unwrap();
    let question = item.question.unwrap().id;
    let reply = control
        .bots_command(json!({
            "action":"item","id":item.id,"answer":{"question":question,"choice":0}
        }))
        .await
        .unwrap();
    assert!(reply.get("refused").is_none());
    let stored = control.items().get(&item.id).cloned().unwrap();
    assert!(stored.question.is_none());
    let allowed = stored
        .events
        .iter()
        .find(|event| event.kind == "answered")
        .unwrap();
    assert_eq!(allowed.actor, "owner");
    assert_eq!(allowed.question, Some(question));
    assert_ne!(allowed.question, previous);
    assert_eq!(allowed.text.as_deref(), Some("proceed"));
}

#[tokio::test]
async fn a_move_of_several_items_is_one_mail_and_waiting_says_what_it_waits_on() {
    let root = Scratch::new();
    let mails = Mails::default();
    let (control, asked, bot_id) = ada(&root, mails.clone(), |_, _| None).await;
    for title in ["One", "Two"] {
        control
            .run(
                "bot1",
                "momo_item",
                json!({ "action": "add", "title": title }),
                None,
            )
            .await;
    }
    let id = |number: &str| {
        control
            .items()
            .find(&bot_id, number)
            .unwrap()
            .unwrap()
            .id
            .clone()
    };
    let (one, two) = (id("1"), id("2"));
    control
        .bots_command(json!({ "action": "item", "ids": [one, two], "status": "waiting", "wait": "the vendor" }))
        .await
        .unwrap();
    for id in [&one, &two] {
        let item = control.items().get(id).cloned().unwrap();
        assert_eq!(item.status, "waiting");
        assert_eq!(item.wait.as_ref().unwrap().text, "the vendor");
        let moved = item
            .events
            .iter()
            .rfind(|event| event.kind == "status")
            .unwrap();
        assert_eq!(moved.from.as_deref(), Some("planned"));
        assert_eq!(moved.note.as_deref(), Some("the vendor"));
    }
    let mailed: Vec<Value> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, _)| method == "mail")
        .map(|(_, args)| args.clone())
        .collect();
    assert_eq!(mailed.len(), 1, "one mail for both items");
    assert_eq!(
        mailed[0]["details"]["id"],
        json!(format!("item-{one}-v2+2"))
    );
    // Waiting again edits what it waits on.
    control
        .bots_command(json!({ "action": "item", "id": one, "status": "waiting", "wait": "QA" }))
        .await
        .unwrap();
    let item = control.items().get(&one).cloned().unwrap();
    assert_eq!(item.wait.as_ref().unwrap().text, "QA");
    let edit = item
        .events
        .iter()
        .rfind(|event| event.kind == "status")
        .unwrap();
    assert_eq!(
        (edit.from.as_deref(), edit.note.as_deref()),
        (Some("waiting"), Some("QA"))
    );
    // A snooze alone keeps the status and mails nobody; opening the Items tab moves the seen mark.
    let before = mails.lock().unwrap().len();
    control
        .bots_command(json!({ "action": "item", "id": two, "snoozeUntil": "2099-01-01T09:00:00Z" }))
        .await
        .unwrap();
    assert_eq!(mails.lock().unwrap().len(), before);
    assert_eq!(control.items().get(&two).unwrap().status, "waiting");
    control
        .bots_command(json!({ "action": "itemsOpened", "id": bot_id }))
        .await
        .unwrap();
    let newest = control.items().newest_event(&bot_id, control.now());
    assert!(newest > 0);
    assert_eq!(control.bot_named("Ada").unwrap().items_seen, newest);
}

#[tokio::test]
async fn paired_create_uses_the_hosts_folder_and_returns_its_copy() {
    let root = Scratch::new();
    let (host, _, _) = ada_in(&root, &kept_files(&root), Mails::default(), |_, _| None).await;
    let original = host.bots_share();
    let from = |request: Value| {
        let key = super::bots::new_id("create");
        let host = &host;
        async move {
            host.bots_from(request, "dev-b", "MacBook", Some(&key))
                .await
        }
    };
    let outside = Scratch::new();
    let absolute = outside.0.join("forbidden");
    let inside = root.0.join("forbidden");
    for action in ["create", "createFolder"] {
        for extra in [
            json!({"folder": null}),
            json!({"folder": absolute}),
            json!({"folder": "../escape"}),
            json!({"folder": inside}),
            json!({"path": absolute}),
            json!({"skillProjects":[absolute]}),
            json!({"reach":[]}),
            json!({"chatApproval":"yolo"}),
            json!({"device":"dev-c"}),
            json!({"skills":[{"name":"../bad","content":"text"}]}),
            json!({"skills":[{"name":"ok","content":"text","path":absolute}]}),
            json!({"requestId":"retry"}),
        ] {
            let mut request = extra;
            request["action"] = json!(action);
            request["name"] = json!("Blocked");
            assert!(from(request).await.is_err());
        }
    }
    assert_eq!(host.bots_share(), original);
    assert!(!absolute.exists() && !inside.exists() && !root.0.join("blocked").exists());
    let folder = root.0.join("Ada-2");
    let preview = json!({"action":"createFolder","name":"Ada!"});
    let proposed = from(preview.clone()).await.unwrap();
    assert_eq!(proposed, json!({"folder":folder,"peerCreate":true}));
    assert_eq!(
        host.bots_command(preview.clone()).await.unwrap(),
        json!({"folder":folder})
    );
    assert_eq!(
        from(json!({"action":"createFolder","name":""}))
            .await
            .unwrap(),
        json!({"folder":root.0,"peerCreate":true})
    );
    assert!(!folder.exists());
    let request = json!({"action":"create","name":"Ada!","soul":"# Ada!\n\nReview.",
        "model":"host/review","purpose":"fallback","skills":[{"name":"audit","content":"Inspect."}],"kickoff":"Begin."});
    let created = from(request.clone()).await.unwrap();
    assert_eq!(created, host.bots_share());
    let bot = host.bot_named("Ada!").unwrap();
    assert_eq!(bot.kickoff.as_deref(), Some("Begin."));
    assert!(!bot.first_run);
    assert_eq!(bot.model.as_deref(), Some("host/review"));
    assert_eq!(
        std::fs::read_to_string(folder.join("SOUL.md")).unwrap(),
        "# Ada!\n\nReview.\n"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("skills/audit/SKILL.md")).unwrap(),
        "Inspect."
    );
    assert!(from(request.clone()).await.is_err());
    assert_eq!(host.bots_share(), created);
    assert!(!root.0.join("Ada-3").exists());

    let carried = created.clone();
    let expected = proposed.clone();
    let (creator, _) = rig(
        bot_world("/elsewhere"),
        Caps::default(),
        move |method, args| {
            Ok(if method != "botsCommand" {
                Value::Null
            } else {
                assert_eq!(args["device"], "dev-a");
                assert!(args["request"].get("device").is_none());
                if args["request"]["action"] == "createFolder" {
                    expected.clone()
                } else {
                    carried.clone()
                }
            })
        },
    );
    creator.bots_remote(&json!({"device":"dev-a","name":"Mini","online":true,"change":original}));
    let mut preview = preview;
    preview["device"] = json!("dev-a");
    assert_eq!(creator.bots_command(preview).await.unwrap(), proposed);
    let mut request = request;
    request["device"] = json!("dev-a");
    let copy = creator.bots_command(request).await.unwrap();
    assert_eq!(copy["bots"], json!([]));
    assert_eq!(copy["remote"][0]["bots"], created["state"]["bots"]);

    let changed = from(json!({"action":"update","id":bot.id,"model":"host/other"}))
        .await
        .unwrap();
    assert_eq!(changed, host.bots_share());
    assert_eq!(
        host.bot_named("Ada!").unwrap().model.as_deref(),
        Some("host/other")
    );
    let expected = from(json!({"action":"deletePreview","id":bot.id}))
        .await
        .unwrap();
    let mut deleted = from(json!({"action":"delete","id":bot.id,"expected":expected}))
        .await
        .unwrap();
    // The device hears exactly which chats the delete removed (none here: no chat of the bot was written or open).
    assert_eq!(deleted["deleted"], json!([]));
    deleted.as_object_mut().unwrap().remove("deleted");
    assert_eq!(deleted, host.bots_share());
    assert!(host.bot_named("Ada!").is_err());
    from(json!({"action":"create","name":"Purpose","purpose":"Find regressions."}))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(root.0.join("Purpose/SOUL.md")).unwrap(),
        "# Purpose\n\nFind regressions.\n"
    );
    assert!(!host.bot_named("Purpose").unwrap().first_run);
    from(json!({"action":"create","name":"Blank","kickoff":" \t"}))
        .await
        .unwrap();
    assert!(!host.bot_named("Blank").unwrap().first_run);
    host.bots_command(json!({"action":"create","name":"Local"}))
        .await
        .unwrap();
    assert!(host.bot_named("Local").unwrap().first_run);
}

#[tokio::test]
async fn a_lost_peer_create_answer_is_settled_from_its_host_receipt() {
    let root = Scratch::new();
    let files = kept_files(&root);
    let start = || {
        rig_files(quiet_world(), Caps::default(), &files, |_, _| {
            Ok(Value::Null)
        })
        .0
    };
    let host = start();
    let request = json!({"action":"create","name":"Ada","kickoff":"Begin."});
    assert!(
        host.bots_from(request.clone(), "peer", "Peer", None)
            .await
            .is_err()
    );
    assert!(!host.bots().peer_created("peer", "host-key").unwrap());
    let created = host
        .bots_from(request.clone(), "peer", "Peer", Some("host-key"))
        .await
        .unwrap();
    assert!(created["state"]["bots"][0].get("creationReceipt").is_none());
    drop(host);
    let host = start();
    assert!(host.bots().peer_created("peer", "host-key").unwrap());
    assert!(!host.bots().peer_created("other", "host-key").unwrap());
    host.bots_from(request, "peer", "Peer", Some("host-key"))
        .await
        .unwrap();
    assert_eq!(host.bots().all().len(), 1);
    assert!(!root.0.join("Ada-2").exists());
    std::fs::write(files.bots.as_ref().unwrap(), "{").unwrap();
    assert!(host.bots().peer_created("peer", "host-key").is_err());
}

#[tokio::test]
async fn bot_list_on_reads_only_the_named_paired_hosts_current_bots() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Mails::default(), |method, args| {
        (method == "args.parse").then(|| super::super::desktop::args::parse(args))
    })
    .await;
    let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
    world["devices"] = json!([
        {"id":"dev-a","name":"Office Mac","state":"online"},
        {"id":"dev-b","name":"Office PC","state":"offline"}
    ]);
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    let list = |device: &str| {
        control.run(
            "bot1",
            "momo_bot",
            json!({"action":"list","device":device}),
            None,
        )
    };
    let seed = json!({
        "kind":"seed","version":"1","counts":{},"open":[],
        "bots":[{"id":"bot-b","name":"Bea","folder":"/private","home":"private.jsonl"}]
    });
    for device in ["dev-a", "dev-b", "unpaired"] {
        control.bots_remote(&json!({"device":device,"online":true,"feed":seed}));
    }
    for device in ["Office Mac", "dev-a"] {
        let out = list(device).await;
        assert!(!out.is_error, "{}", out.text);
        assert!(out.text.contains("Office Mac") && out.text.contains("Bea (id bot-b)"));
        assert!(!out.text.contains("Ada") && !out.text.contains("private"));
    }
    for device in ["Office", "unpaired", "dev-b", " "] {
        let out = list(device).await;
        assert!(out.is_error, "{device}: {}", out.text);
    }
    let pause = json!({"action":"pause","bot":"Ada","device":"dev-a"});
    assert!(
        control
            .run("main0001", "momo_bot", pause, None)
            .await
            .is_error
    );
    assert!(!control.bot_named("Ada").unwrap().paused);
    for online in [false, true] {
        control.bots_remote(&json!({"device":"dev-a","online":online}));
        assert!(list("dev-a").await.is_error);
    }
    control.bots_remote(&json!({
        "device":"dev-a","online":true,
        "change":{"version":"2","state":{"bots":[],"items":[]}}
    }));
    let empty = list("dev-a").await;
    assert!(!empty.is_error && empty.text.contains("No bots on Office Mac"));
    assert!(list("local").await.text.contains("Ada"));
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(m, _)| m == "botsCommand")
    );
}

#[tokio::test]
async fn a_paired_device_lists_this_computers_bots_and_its_answer_lands_here_once() {
    // The host: Ada, whose item asks the owner.
    let root = Scratch::new();
    let mails = Mails::default();
    let (host, host_asked, ada_id) = ada(&root, mails.clone(), |_, _| None).await;
    host.items_legacy_audience(false, true);
    let tool = |args: Value| host.run("bot1", "momo_item", args, None);
    assert!(
        !tool(json!({ "action": "add", "title": "Pick a day" }))
            .await
            .is_error
    );
    let out = tool(
        json!({ "action": "set", "item": "1", "ask": "Which day?", "options": ["Mon", "Tue"] }),
    )
    .await;
    assert!(!out.is_error, "{}", out.text);
    let item = host.items().find(&ada_id, "1").unwrap().cloned().unwrap();
    let question = item.question.as_ref().unwrap().id;
    let whole = host.bots_share();
    assert_eq!(whole["state"]["bots"][0]["name"], "Ada");
    assert_eq!(whole["state"]["items"][0]["status"], "needs_you");
    assert_eq!(whole["state"].get("rooms"), None);
    // A round trip to the fake main: every tell before it is recorded.
    run(&host, "momo_bot", json!({ "action": "list" })).await;
    let told_before = host_asked.lock().unwrap().len();

    // The host makes a paired device's answer; sent again (a retry over the link), it changes nothing.
    let request = json!({ "action": "item", "id": item.id, "answer": { "choice": 0, "question": question }, "requestId": "r1" });
    let answer = host
        .bots_from(request.clone(), "dev-b", "MacBook", None)
        .await
        .unwrap();
    assert_eq!(answer["state"]["items"][0]["status"], "working");
    let again = host
        .bots_from(request.clone(), "dev-b", "MacBook", None)
        .await
        .unwrap();
    assert_eq!(again["version"], answer["version"]);
    let answered = host.items().get(&item.id).cloned().unwrap();
    assert_eq!(
        answered
            .events
            .iter()
            .filter(|event| event.kind == "answered")
            .count(),
        1
    );
    assert_eq!(
        delivered(&mails, &format!("item-{}-v{}", item.id, answered.version)),
        1
    );
    // Every device heard the change as the rows it touched, on the version it held.
    run(&host, "momo_bot", json!({ "action": "list" })).await;
    let shared: Vec<Value> = host_asked.lock().unwrap()[told_before..]
        .iter()
        .filter(|(method, _)| method == "botsShared")
        .map(|(_, args)| args["change"].clone())
        .collect();
    assert_eq!(
        shared.first().map(|change| &change["base"]),
        Some(&whole["version"])
    );
    assert!(
        shared
            .iter()
            .all(|change| change["set"]["bots"] == json!([]))
    );
    let from_device = |request| host.bots_from(request, "dev-b", "MacBook", None);
    // Whom an older bot first lets in is chosen in this computer's own window, whatever the request says of itself.
    assert!(
        from_device(json!({"action":"allowLegacyPeers", "ids":[ada_id]}))
            .await
            .is_err()
    );
    let decided = host.bot_named(&ada_id).unwrap();
    host.bots()
        .change(&ada_id, |bot| {
            bot.all_paired = None;
            bot.reach.clear();
        })
        .unwrap();
    let access = from_device(json!({"action":"access", "id":ada_id})).await;
    assert_eq!(access.unwrap()["undecided"], true);
    let first = json!({"action":"update", "id":ada_id, "reach":["dev-b"], "pairedWeb":false});
    assert!(from_device(first).await.is_err());
    assert!(host.bot_named(&ada_id).unwrap().undecided_reach());
    host.bots()
        .change(&ada_id, |bot| {
            bot.all_paired = Some(true);
            bot.reach.clone_from(&decided.reach);
        })
        .unwrap();
    // After it, the owner changes who and what reaches the bot from any of their computers.
    let app = if cfg!(windows) {
        r"C:\work\app"
    } else {
        "/work/app"
    };
    for request in [
        json!({"action":"update", "id":ada_id, "reach":["dev-b"]}),
        json!({"action":"update", "id":ada_id, "chatApproval":"always-ask"}),
        json!({"action":"update", "id":ada_id, "skillProjects":[app]}),
        json!({"action":"update", "id":ada_id, "hostMcp":["linear"]}),
    ] {
        from_device(request).await.unwrap();
    }
    assert_eq!(host.bot_named(&ada_id).unwrap().reach, ["dev-b"]);
    assert_eq!(
        from_device(json!({"action":"access", "id":ada_id}))
            .await
            .unwrap(),
        json!({"undecided":false, "skillProjects":[app], "hostMcp":["linear"], "chatApproval":"always-ask"})
    );

    // The device: its main carries a change of the host's to it (`botsCommand`) and hands back the host's answer.
    let carried = answer.clone();
    let (device, device_asked) = rig(
        bot_world("/elsewhere"),
        Caps::default(),
        move |method, _| {
            Ok(if method == "botsCommand" {
                carried.clone()
            } else {
                Value::Null
            })
        },
    );
    let heard = device.bots_remote(
        &json!({ "device": "dev-a", "name": "Mini", "online": true, "change": whole }),
    );
    assert_eq!(heard["applied"], true);
    let state = device.bots_state();
    assert_eq!(state["bots"], json!([]));
    assert_eq!(state["remote"][0]["device"], "dev-a");
    assert_eq!(state["remote"][0]["name"], "Mini");
    assert_eq!(state["remote"][0]["bots"][0]["id"], json!(ada_id));
    let state = device.bots_command(request.clone()).await.unwrap();
    assert_eq!(state["remote"][0]["items"][0]["status"], "working");
    assert!(
        device_asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, args)| method == "botsCommand"
                && args["device"] == "dev-a"
                && args["request"]["requestId"] == "r1")
    );
    // The host goes offline: the last copy stays, and a change waits for nobody: it is refused at once.
    device.bots_remote(&json!({ "device": "dev-a", "name": "Mini", "online": false }));
    let error = device.bots_command(request).await.unwrap_err();
    assert!(
        error.message().contains("Mini is offline"),
        "{}",
        error.message()
    );
    let state = device.bots_state();
    assert_eq!(state["remote"][0]["online"], false);
    assert_eq!(state["remote"][0]["items"][0]["status"], "working");
    // Unpaired, its copy goes.
    device.bots_remote(&json!({ "device": "dev-a", "forget": true }));
    assert_eq!(device.bots_state().get("remote"), None);
}

#[tokio::test]
async fn a_paired_hosts_bot_is_exported_imported_and_retried_like_ones_own() {
    let root = Scratch::new();
    let (host, _, ada_id) = ada(&root, Mails::default(), |_, _| None).await;
    let share = host.bots_share();
    // The device's main carries each request to that host.
    let (device, sent) = rig(bot_world("/elsewhere"), Caps::default(), |_, _| {
        Ok(Value::Null)
    });
    device.bots_remote(
        &json!({ "device": "dev-a", "name": "Mini", "online": true, "change": share }),
    );
    let asked = |action: &str| -> Value {
        sent.lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(method, args)| method == "botsCommand" && args["request"]["action"] == action)
            .map(|(_, args)| args["request"].clone())
            .unwrap_or_else(|| panic!("{action} never reached the host"))
    };
    let file = root.0.join("remote.momo-bot.json");
    let path = file.to_string_lossy().into_owned();
    // The export asks the host for the package; an answer that is none writes nothing.
    assert!(
        device
            .bots_command(json!({ "action": "export", "id": ada_id, "file": path }))
            .await
            .is_err()
    );
    assert!(!file.exists());
    let request = asked("packageExport");
    assert!(request.get("file").is_none(), "{request}");
    let answer = host
        .bots_from(request, "dev-b", "MacBook", None)
        .await
        .unwrap();
    assert_eq!(answer["package"]["name"], "Ada", "{answer}");
    std::fs::write(&file, answer["package"].to_string()).unwrap();

    // The import reads the picked file here and sends its package, never the selection or a path.
    let selection = crate::fs::bot_package_pick::offer("window", &file).unwrap();
    device
        .bots_command(json!({ "action": "importPackage", "caller": "window", "selectionId": selection, "device": "dev-a" }))
        .await
        .unwrap();
    let request = asked("packageImport");
    assert_eq!(request.as_object().unwrap().len(), 2, "{request}");
    let answer = host
        .bots_from(request.clone(), "dev-b", "MacBook", None)
        .await
        .unwrap();
    let names: Vec<&str> = answer["state"]["bots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bot| bot["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Ada", "Ada 2"]);
    let mut broken = request;
    broken["package"]["format"] = json!("other");
    assert!(
        host.bots_from(broken, "dev-b", "MacBook", None)
            .await
            .is_err()
    );
    assert_eq!(host.bots().all().len(), 2);

    // Import sources and the first message's Try again are the host's; one that sends nothing says so.
    assert!(
        host.bots_from(
            json!({ "action": "importSources" }),
            "dev-b",
            "MacBook",
            None
        )
        .await
        .unwrap()["state"]
            .is_null()
    );
    let _ = device
        .bots_command(json!({ "action": "kickoff", "id": ada_id, "asked": true }))
        .await;
    host.change_bot(&ada_id, |bot| bot.first_run = false)
        .unwrap();
    let answer = host
        .bots_from(asked("kickoff"), "dev-b", "MacBook", None)
        .await
        .unwrap();
    assert_eq!(answer["kickoffSent"], false);
    for action in ["handTo", "connect", "disconnect"] {
        let _ = device
            .bots_command(json!({ "action": action, "id": ada_id }))
            .await;
        let error = host
            .bots_from(asked(action), "dev-b", "MacBook", None)
            .await
            .unwrap_err();
        assert!(
            !error.message().ends_with("the bots of this computer."),
            "{action}: {}",
            error.message()
        );
    }
}

#[tokio::test]
async fn a_host_whose_momo_predates_an_action_asks_for_its_update() {
    let root = Scratch::new();
    let (host, _, ada_id) = ada(&root, Mails::default(), |_, _| None).await;
    let (device, _) = rig(bot_world("/elsewhere"), Caps::default(), |method, _| {
        if method == "botsCommand" {
            Err("MacBook cannot connect the bots of this computer.".into())
        } else {
            Ok(Value::Null)
        }
    });
    device.bots_remote(
        &json!({ "device": "dev-a", "name": "Mini", "online": true, "change": host.bots_share() }),
    );
    let error = device
        .bots_command(json!({ "action": "connect", "id": ada_id, "on": {} }))
        .await
        .unwrap_err();
    assert_eq!(
        error.message(),
        "Mini does not allow this yet. Update Momo on it, then try again."
    );
}

#[tokio::test]
async fn a_group_asks_another_computers_bot_on_its_host_and_takes_its_post_once() {
    // The device: Ada is its own; Rex lives on paired host dev-a, whose copy it keeps.
    let root = Scratch::new();
    let (device, asked, ada_id) = ada(&root, Mails::default(), |method, _| {
        (method == "botsCommand").then(|| json!({ "asked": true }))
    })
    .await;
    let rex = json!({ "id": "bot-rex", "name": "Rex", "folder": "/h/rex", "home": "/h/rex.jsonl", "sessions": ["/h/rex.jsonl"] });
    device.bots_remote(&json!({
        "device": "dev-a",
        "name": "Mini",
        "online": true,
        "change": { "version": "e1.1", "state": { "bots": [rex], "items": [] } },
    }));
    let state = device
        .bots_command(json!({ "action": "roomCreate", "name": "Team", "bots": [ada_id, "Rex"], "replyMode": "all" }))
        .await
        .unwrap();
    let room = state["rooms"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(state["rooms"][0]["members"], json!([ada_id, "bot-rex"]));
    device
        .bots_command(
            json!({ "action": "roomPost", "id": room, "text": "Which day?", "messageId": "m1" }),
        )
        .await
        .unwrap();
    // Rex is asked on its host, with the room's words. Each question goes out in a task of its own; this fake main
    // opens no chats, so Ada's own answer is `tests/rooms.rs`'s to show.
    let ask = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let sent = asked
                .lock()
                .unwrap()
                .iter()
                .find(|(method, args)| {
                    method == "botsCommand" && args["request"]["action"] == "roomAsk"
                })
                .map(|(_, args)| args.clone());
            match sent {
                Some(ask) => break ask,
                None => tokio::task::yield_now().await,
            }
        }
    })
    .await
    .expect("Rex was never asked");
    assert_eq!(ask["device"], "dev-a");
    assert_eq!(ask["request"]["id"], "bot-rex");
    assert_eq!(ask["request"]["room"], json!(room));
    assert!(
        ask["request"]["text"]
            .as_str()
            .unwrap()
            .contains("Which day?")
    );
    let turns = device.rooms().find(&room).unwrap().messages[0]
        .turns
        .clone();
    assert_eq!(turns.len(), 2);
    assert!(
        turns
            .iter()
            .any(|turn| turn.bot == "bot-rex" && turn.open())
    );
    // Its post comes back from the host, once by its id, and answers its ask.
    for _ in 0..2 {
        device
            .bots_room_post(&json!({ "device": "dev-a", "room": room, "bot": "bot-rex", "text": "Tuesday.", "id": "post-r1" }))
            .await
            .unwrap();
    }
    let kept = device.rooms().find(&room).cloned().unwrap();
    let posts: Vec<&str> = kept
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect();
    assert_eq!(posts, ["Which day?", "Tuesday."]);
    assert_eq!(kept.messages[1].name, "Rex");
    assert!(
        kept.messages[0]
            .turns
            .iter()
            .any(|turn| turn.bot == "bot-rex" && turn.state == "replied")
    );
    // Another device's word for Rex is not Rex's.
    assert!(device
        .bots_room_post(&json!({ "device": "dev-z", "room": room, "bot": "bot-rex", "text": "No.", "id": "post-z" }))
        .await
        .is_err());
    // Offline, Rex is not asked: its turn says why.
    device.bots_remote(&json!({ "device": "dev-a", "name": "Mini", "online": false }));
    device
        .bots_command(
            json!({ "action": "roomPost", "id": room, "text": "Still there?", "messageId": "m2" }),
        )
        .await
        .unwrap();
    let rex_turn = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let turn = device
                .rooms()
                .find(&room)
                .and_then(|record| record.messages.last())
                .and_then(|last| last.turns.iter().find(|turn| turn.bot == "bot-rex"))
                .cloned()
                .unwrap();
            if !turn.open() {
                break turn;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("Rex's turn never ended");
    assert_eq!(rex_turn.state, "failed");
    assert!(
        rex_turn
            .error
            .as_deref()
            .unwrap()
            .contains("Mini is offline")
    );
}

#[tokio::test]
async fn a_bot_asked_by_a_paired_computers_group_answers_it_there() {
    let root = Scratch::new();
    let mails = Mails::default();
    let (host, asked, ada_id) = ada(&root, mails.clone(), |method, _| {
        (method == "botsRoomPostTo").then(|| json!({ "sent": true }))
    })
    .await;
    let ask = json!({ "action": "roomAsk", "id": ada_id, "room": "room-b1", "roomName": "Team", "mailId": "room-room-b1-1-x", "text": "In the group “Team” (room room-b1), Owner: Which day?" });
    for _ in 0..2 {
        host.bots_from(ask.clone(), "dev-b", "MacBook", None)
            .await
            .unwrap();
    }
    // The question reached Ada's home chat once, as the group's on that computer.
    assert_eq!(delivered(&mails, "room-room-b1-1-x"), 1);
    let (text, is_error) = {
        let out = host
            .run("bot1", "momo_room", json!({ "action": "list" }), None)
            .await;
        (out.text, out.is_error)
    };
    assert!(
        !is_error && text.contains("Team (room room-b1): on MacBook"),
        "{text}"
    );
    let out = host
        .run(
            "bot1",
            "momo_room",
            json!({ "action": "post", "room": "Team", "text": "Tuesday." }),
            None,
        )
        .await;
    assert!(
        !out.is_error && out.text.contains("Posted in Team on MacBook"),
        "{}",
        out.text
    );
    let sent = asked
        .lock()
        .unwrap()
        .iter()
        .find(|(method, _)| method == "botsRoomPostTo")
        .map(|(_, args)| args.clone())
        .unwrap();
    assert_eq!(sent["device"], "dev-b");
    assert_eq!(sent["post"]["room"], "room-b1");
    assert_eq!(sent["post"]["bot"], json!(ada_id));
    assert_eq!(sent["post"]["text"], "Tuesday.");
    // A device's group is no group of this computer: reading it says where it is.
    let out = host
        .run(
            "bot1",
            "momo_room",
            json!({ "action": "read", "room": "Team" }),
            None,
        )
        .await;
    assert!(
        out.is_error && out.text.contains("on MacBook"),
        "{}",
        out.text
    );
}

/// A fake main whose bot chat's bridge answers `agent_control_bot` with what `facts` holds now.
fn chat_facts(
    facts: &Arc<Mutex<Value>>,
) -> impl Fn(&str, &Value) -> Option<Value> + Send + 'static {
    let facts = facts.clone();
    move |method, args| {
        (method == "command" && args["command"]["type"] == "agent_control_bot")
            .then(|| json!({ "success": true, "data": facts.lock().unwrap().clone() }))
    }
}

fn said(owner_turns: u64, streaming: bool, kickoff: &str) -> Value {
    json!({ "changed": false, "ownerTurns": owner_turns, "streaming": streaming, "kickoff": kickoff })
}

/// The bot contexts handed to `bot1`, oldest first, and the kickoff each asked about.
fn bot_calls(asked: &Asked) -> Vec<(Value, Value)> {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, args)| {
            method == "command"
                && args["tabId"] == "bot1"
                && args["command"]["type"] == "agent_control_bot"
        })
        .map(|(_, args)| {
            (
                args["command"]["context"].clone(),
                args["command"]["kickoff"].clone(),
            )
        })
        .collect()
}

// ---- a bot's folder follows its name (`bot_move.rs`) --------------------------------------------------------------

/// `bot_files` that also keeps the registry on disk (`bots.json`), as a restart reads it again.
fn kept_files(root: &Scratch) -> Files {
    Files {
        bots: Some(root.0.join("bots.json")),
        ..bot_files(root)
    }
}

/// A fake Schedules service over `book`: `get` lists it, `save` replaces the schedule of that id with the draft.
fn schedule_book(
    book: Arc<Mutex<Vec<Value>>>,
) -> impl Fn(&str, &Value) -> Option<Value> + Send + 'static {
    move |method, args| {
        (method == "schedules.command").then(|| {
            let request = &args["request"];
            let mut schedules = book.lock().unwrap();
            if request["action"] == "save"
                && let Some(row) = schedules.iter_mut().find(|row| row["id"] == request["id"])
            {
                let mut saved = request["draft"].clone();
                saved["id"] = row["id"].clone();
                // Main answers JSON numbers as JavaScript writes them (`5`, never the core's `5.0`, which a flattened
                // draft's tagged frequency cannot take back). Event watches can change their path.
                if row["frequency"]["kind"] != "event" {
                    saved["frequency"] = row["frequency"].clone();
                }
                *row = saved;
            }
            json!({ "schedules": schedules.clone(), "runs": [], "nextRuns": {} })
        })
    }
}

/// A routine of the bot in `folder` that wakes its home chat `/s/bot.jsonl`.
fn routine(id: &str, name: &str, folder: &str) -> Value {
    let mut row = scheduled(id, name, json!({ "kind": "interval", "minutes": 5 }));
    row["cwd"] = json!(folder);
    row["wakeSession"] = json!("/s/bot.jsonl");
    row
}

/// A world with only the caller: no chat runs in any bot's folder.
fn quiet_world() -> Value {
    json!({
        "enabled": true,
        "manageEnabled": true,
        "scheduleDevices": [""],
        "tabs": [tab("main0001", json!({ "title": "Boss", "sessionPath": "/s/boss.jsonl" }))],
        "windowOf": { "main0001": "w" },
    })
}

/// A control over `bots` written to the registry first (a start after an update), whose folders exist.
fn started_with(root: &Scratch, bots: Value) -> (AgentControl, Asked) {
    if !root.0.join("bots.json").exists() {
        std::fs::write(root.0.join("bots.json"), bots.to_string()).unwrap();
    }
    rig_files(
        quiet_world(),
        Caps::default(),
        &kept_files(root),
        bots_main(Mails::default(), |_, _| None),
    )
}

/// A link to the folder `target` at `at`: a symlink on POSIX, a junction on Windows (`disk/scratch.rs`'s fixture).
fn link(target: &std::path::Path, at: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    #[cfg(windows)]
    crate::sys::junction(target, at).unwrap();
}

fn relocations(asked: &Asked) -> usize {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, args)| method == "bots.relocate" && args["preflight"] != json!(true))
        .count()
}

/// A computer with no bot runs no bot pass every 10 s: nothing to move, remember or feed, nor the host line only a
/// bot's context carries, whose read goes through the heavy pool's files (#757). The first bot brings the pass back.
#[tokio::test]
async fn a_tick_without_a_bot_feeds_nothing_and_the_first_bot_brings_its_pass_back() {
    let root = Scratch::new();
    let folder = root.0.join("Ada").to_string_lossy().into_owned();
    let (control, _asked) = rig_files(
        bot_world(&folder),
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), |_, _| None),
    );
    let feeds = || super::bots::FEEDS.with(std::cell::Cell::get);
    let before = feeds();
    control.bots_tick().await;
    control.bots_tick().await;
    assert_eq!(feeds(), before, "no bot, no feed");
    let (text, is_error) = run(
        &control,
        "momo_bot",
        json!({ "action": "create", "name": "Ada" }),
    )
    .await;
    assert!(!is_error, "{text}");
    control.bots_tick().await;
    assert_eq!(feeds(), before + 1, "a bot is fed");
}

#[tokio::test]
async fn a_new_bot_speaks_first_once_and_its_first_run_ends_with_the_owners_first_turn() {
    let root = Scratch::new();
    let mails = Mails::default();
    let facts = Arc::new(Mutex::new(said(0, false, "none")));
    let (control, asked, id) = ada(&root, mails.clone(), chat_facts(&facts)).await;
    // Orca bot-new-record.ts:36: every new bot starts in its first run.
    assert!(control.bot_named("Ada").unwrap().first_run);
    control.bots_tick().await;
    let bot = control.bot_named("Ada").unwrap();
    assert_eq!(bot.kickoffs.len(), 1, "the home chat is sent the kickoff");
    let kickoff = bot.kickoffs[0].clone();
    assert!(kickoff.starts_with("kickoff-"), "{kickoff}");
    assert_eq!(delivered(&mails, &kickoff), 1);
    let mail = asked
        .lock()
        .unwrap()
        .iter()
        .find(|(method, args)| method == "mail" && args["details"]["id"] == kickoff)
        .map(|(_, args)| args.clone())
        .unwrap();
    assert_eq!(mail["tabId"], "bot1");
    assert_eq!(mail["details"]["kind"], "question");
    assert_eq!(mail["delivery"]["triggerTurn"], true);
    assert!(
        mail["content"]
            .as_str()
            .unwrap()
            .contains("you were just created")
    );
    let calls = bot_calls(&asked);
    assert_eq!(
        calls[0].0["bot"]["firstRun"], true,
        "the home chat carries the first-run rules"
    );
    // It answered: asked again (the kickoff was not answered at the first look), it is not sent twice.
    *facts.lock().unwrap() = said(0, false, "spoke");
    control.bots_tick().await;
    control.bots_tick().await;
    let bot = control.bot_named("Ada").unwrap();
    assert_eq!(bot.kickoffs, vec![kickoff.clone()]);
    assert!(bot.first_run && !bot.kickoff_silent);
    assert_eq!(bot_calls(&asked).last().unwrap().1, json!(kickoff));
    // The owner's first turn runs: nothing is asked while main says it is at work, and first run lasts.
    let folder = root.0.join("Ada").to_string_lossy().into_owned();
    let mut world = bot_world(&folder);
    world["tabs"][1]["busy"] = json!(true);
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    *facts.lock().unwrap() = said(1, true, "spoke");
    let before = bot_calls(&asked).len();
    control.bots_tick().await;
    assert_eq!(bot_calls(&asked).len(), before);
    assert!(control.bot_named("Ada").unwrap().first_run);
    // A turn ended there (main's last run moved): asked again; omp still says a turn runs, so asked at the next pass.
    world["tabs"][1]["busy"] = json!(false);
    world["tabs"][1]["lastRun"] = json!({ "id": 1, "stopReason": "stop" });
    crate::ports::apply_state(control.host.port(), 3, &world.to_string()).unwrap();
    control.bots_tick().await;
    assert_eq!(bot_calls(&asked).len(), before + 1);
    assert!(
        control.bot_named("Ada").unwrap().first_run,
        "omp still says a turn runs"
    );
    *facts.lock().unwrap() = said(1, false, "spoke");
    control.bots_tick().await;
    let bot = control.bot_named("Ada").unwrap();
    assert!(!bot.first_run, "the owner's first turn ended");
    assert_eq!(bot.kickoffs.len(), 1);
    control.bots_tick().await;
    assert_eq!(
        bot_calls(&asked).last().unwrap().0["bot"]["firstRun"],
        false
    );
    // Nothing is retried once first run is over.
    assert!(!control.kickoff_retry(&id, true).await.unwrap());
}

#[tokio::test]
async fn a_bot_made_with_a_purpose_still_runs_first_run_and_an_owner_first_gets_no_kickoff() {
    let root = Scratch::new();
    let mails = Mails::default();
    let facts = Arc::new(Mutex::new(said(1, false, "none")));
    let (control, _asked, _id) = ada(&root, mails.clone(), chat_facts(&facts)).await;
    let state = control
        .bots_command(
            json!({ "action": "create", "name": "Cy", "purpose": "Keeps the changelog honest." }),
        )
        .await
        .unwrap();
    let cy = control.bot_named("Cy").unwrap();
    assert!(Path::new(&cy.folder).join("SOUL.md").is_file());
    assert!(
        cy.first_run,
        "SOUL.md written from the purpose does not end first run"
    );
    let listed = state["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["name"] == "Cy")
        .cloned()
        .unwrap();
    assert_eq!(listed["firstRun"], true);
    // Ada's home chat already holds the owner's message: no kickoff, and its turn has ended.
    control.bots_tick().await;
    let ada = control.bot_named("Ada").unwrap();
    assert!(ada.kickoffs.is_empty());
    assert!(!ada.first_run);
}

#[tokio::test]
async fn a_kickoff_that_ended_silent_is_sent_again_once_by_itself_and_on_each_try_again() {
    let root = Scratch::new();
    let mails = Mails::default();
    let facts = Arc::new(Mutex::new(said(0, false, "none")));
    let (control, _asked, id) = ada(&root, mails.clone(), chat_facts(&facts)).await;
    control.bots_tick().await;
    // The page reopens before the next bot pass has noticed that the turn ended without a word.
    // The live chat, not the last listed silent flag, decides whether to retry.
    assert!(!control.bot_named("Ada").unwrap().kickoff_silent);
    *facts.lock().unwrap() = said(0, false, "silent");
    assert!(control.kickoff_retry(&id, false).await.unwrap());
    let bot = control.bot_named("Ada").unwrap();
    assert_eq!(bot.kickoffs.len(), 2);
    assert_ne!(bot.kickoffs[0], bot.kickoffs[1]);
    assert!(!bot.kickoff_silent);
    assert_eq!(delivered(&mails, &bot.kickoffs[1]), 1);
    // Opened again: Orca retries by itself only once.
    assert!(!control.kickoff_retry(&id, false).await.unwrap());
    // The owner's Try again sends it whenever it ended silent.
    control.bots_tick().await;
    assert!(control.bot_named("Ada").unwrap().kickoff_silent);
    assert!(control.kickoff_retry(&id, true).await.unwrap());
    assert_eq!(control.bot_named("Ada").unwrap().kickoffs.len(), 3);
    // Not while it speaks, a turn runs, or once the owner wrote.
    for facts_now in [
        said(0, false, "spoke"),
        said(0, true, "silent"),
        said(1, false, "silent"),
        said(0, false, "queued"),
    ] {
        *facts.lock().unwrap() = facts_now;
        assert!(!control.kickoff_retry(&id, true).await.unwrap());
    }
    // Two opens at once send one: the attempt is claimed in the record before the mail goes.
    *facts.lock().unwrap() = said(0, false, "silent");
    let (one, two) = tokio::join!(
        control.kickoff_retry(&id, true),
        control.kickoff_retry(&id, true)
    );
    assert_eq!(u8::from(one.unwrap()) + u8::from(two.unwrap()), 1);
    let bot = control.bot_named("Ada").unwrap();
    assert_eq!(bot.kickoffs.len(), 4);
    for kickoff in &bot.kickoffs {
        assert_eq!(delivered(&mails, kickoff), 1, "{kickoff}");
    }
}

#[tokio::test]
async fn a_bot_without_a_home_renames_its_seeded_title_and_signs_its_next_report() {
    let root = Scratch::new();
    let folder = |name: &str| root.0.join(name).to_string_lossy().into_owned();
    let world = |name: &str| {
        let mut world = bot_world(&folder(name));
        world["parents"] = json!({ "bot1": { "callerTabId": "main0001" } });
        world
    };
    let (control, asked) = rig_files(
        world("Ada"),
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), |_, _| None),
    );
    control
        .bots_command(json!({ "action": "create", "name": "Ada", "purpose": "Ask Ada." }))
        .await
        .unwrap();
    let bot = control.bot_named("Ada").unwrap();
    assert!(bot.home.is_none());
    let report = |text: &str| {
        control.run(
            "bot1",
            "momo_report",
            json!({ "kind": "note", "text": text }),
            None,
        )
    };
    assert!(!report("first").await.is_error);
    control.rename_bot(&bot, "Bea").await.unwrap();
    assert_eq!(
        std::fs::read(root.0.join("Bea/SOUL.md")).unwrap(),
        b"# Bea\n\nAsk Ada.\n"
    );
    crate::ports::apply_state(control.host.port(), 1, &world("Bea").to_string()).unwrap();
    assert!(!report("second").await.is_error);
    let asked = asked.lock().unwrap();
    let names: Vec<_> = asked
        .iter()
        .filter(|(method, args)| method == "mail" && args["details"]["fromBot"] == bot.id)
        .map(|(_, args)| args["details"]["fromTitle"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Ada", "Bea"]);
}

#[tokio::test]
async fn retrying_the_saved_name_finishes_its_pending_soul_rename() {
    let root = Scratch::new();
    let (control, _, id) = ada(&root, Mails::default(), |_, _| None).await;
    std::fs::write(root.0.join("Ada/SOUL.md"), "# Ada\n\nAda's notes").unwrap();
    let pending = control
        .change_bot(&id, |bot| {
            bot.renamed_from = Some(std::mem::replace(&mut bot.name, "Bea".into()));
        })
        .unwrap();
    control.rename_bot(&pending, "Bea").await.unwrap();
    assert_eq!(
        std::fs::read(root.0.join("Bea/SOUL.md")).unwrap(),
        b"# Bea\n\nAda's notes"
    );
    assert_eq!(control.bot_named(&id).unwrap().renamed_from, None);
}

#[tokio::test]
async fn switched_bot_rename_maps_both_ends_of_unpinned_links() {
    let root = Scratch::new();
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        ..bot_files(&root)
    };
    let (host, _, id) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let old_path = root.0.join("unpinned.jsonl");
    std::fs::write(&old_path, "").unwrap();
    let old = old_path.to_str().unwrap();
    let current = "/s/current.jsonl";
    host.bots().change(&id, |bot| {
        bot.sessions.push(old.into());
        bot.continue_session(old, current);
    });
    host.bots_command(json!({"action":"update","id":id,"name":"Bea"}))
        .await
        .unwrap();
    let folder = root.0.join("Bea").display().to_string();
    let reopened = crate::agentctl::journal::bots::Bots::new(files.bots);
    let bot = reopened.find(&id).unwrap();
    assert_eq!(bot.folder, folder);
    assert_eq!(
        bot.superseded_sessions,
        [
            (moved_to(&folder, old), moved_to(&folder, current)),
            (current.to_owned(), moved_to(&folder, current)),
            ("/s/bot.jsonl".to_owned(), moved_to(&folder, "/s/bot.jsonl")),
        ]
        .into()
    );
    host.host.port().close();
}

/// The owner renames a bot: its folder in the bots folder moves to the new name's slug with its files, its chats'
/// sessions and its routines (their titles too), and its home chat is notified.
#[tokio::test]
async fn a_rename_moves_the_bots_folder_its_sessions_and_routines_and_tells_its_home_chat() {
    let root = Scratch::new();
    let folder = root.0.join("Ada").to_string_lossy().into_owned();
    let book = Arc::new(Mutex::new(vec![
        routine("r1", "Ada: Weekly report", &folder),
        scheduled(
            "u1",
            "Ada: mine",
            json!({ "kind": "interval", "minutes": 5 }),
        ),
    ]));
    let (control, asked, id) = ada(&root, Mails::default(), schedule_book(book.clone())).await;
    std::fs::write(root.0.join("Ada").join("SOUL.md"), "I am Ada.").unwrap();
    control
        .bots_command(json!({ "action": "update", "id": id, "name": "Bea" }))
        .await
        .unwrap();
    let to = root.0.join("Bea").to_string_lossy().into_owned();
    assert!(root.0.join("Bea").join("SOUL.md").is_file());
    assert!(!root.0.join("Ada").exists());
    let bot = control.bot_named(&id).unwrap();
    assert_eq!(
        (bot.name.as_str(), bot.folder.as_str()),
        ("Bea", to.as_str())
    );
    assert_eq!(
        bot.home.as_deref(),
        Some(moved_to(&to, "/s/bot.jsonl").as_str())
    );
    assert_eq!((bot.moving, bot.renamed_from), (None, None));
    let book = book.lock().unwrap();
    assert_eq!(book[0]["name"], "Bea: Weekly report");
    assert_eq!(book[0]["cwd"], json!(to));
    assert_eq!(book[0]["wakeSession"], json!(moved_to(&to, "/s/bot.jsonl")));
    assert_eq!(
        book[1]["name"], "Ada: mine",
        "a schedule elsewhere keeps its title"
    );
    let asked = asked.lock().unwrap();
    assert!(asked.iter().any(|(method, args)| method == "bots.relocate"
        && args["preflight"] != json!(true)
        && args["from"] == json!(folder)));
    assert!(asked.iter().any(|(method, args)| {
        method == "mail"
            && args
                .to_string()
                .contains("You were renamed from Ada to Bea")
    }));
}

/// New bots go to `~/.momo/bots/<slug>` with their skills in `skills/<name>/SKILL.md`; a bot an older Momo made in
/// `~/.omp/bots` stays managed there: a rename moves its folder inside that folder, never to `~/.momo/bots`.
#[tokio::test]
async fn new_bots_land_under_momo_bots_and_a_legacy_omp_bot_stays_managed() {
    let root = Scratch::new();
    let home = root.0.clone();
    let files = Files {
        bots_root: Some(crate::paths::bots_root(&home)),
        ..bot_files(&root)
    };
    let legacy = crate::paths::legacy_bots_root(&home).join("old");
    std::fs::create_dir_all(&legacy).unwrap();
    let (control, _asked) = rig_files(
        bot_world(&legacy.to_string_lossy()),
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    );
    control
        .bots_command(json!({
            "action": "create",
            "name": "Rex",
            "skills": [{ "name": "pr-review", "content": "# Review" }],
        }))
        .await
        .unwrap();
    let rex = control.bot_named("Rex").unwrap();
    assert_eq!(
        Path::new(&rex.folder),
        crate::paths::bots_root(&home).join("Rex")
    );
    assert!(
        Path::new(&rex.folder)
            .join("skills/pr-review/SKILL.md")
            .is_file()
    );
    assert!(!Path::new(&rex.folder).join(".omp").exists());

    let (text, is_error) = run(
        &control,
        "momo_bot",
        json!({ "action": "create", "name": "Old", "folder": legacy.to_string_lossy() }),
    )
    .await;
    assert!(!is_error, "{text}");
    let old = control.bot_named("Old").unwrap();
    control
        .bots()
        .change(&old.id, |bot| bot.managed_folder = None);
    control
        .bots_command(json!({ "action": "update", "id": old.id, "name": "Elder" }))
        .await
        .unwrap();
    let elder = control.bot_named(&old.id).unwrap();
    assert_eq!(
        Path::new(&elder.folder),
        crate::paths::legacy_bots_root(&home).join("Elder")
    );
    assert!(!legacy.exists());
}

/// The bot `name` made in `folder` (an older Momo's `~/.omp/bots/<slug>` or anywhere) on a computer whose bots root is
/// `<home>/.momo/bots`, its chat `bot1` idle in that folder.
async fn legacy_bot(
    root: &Scratch,
    home: &Path,
    folder: &Path,
    name: &str,
) -> (AgentControl, Asked, String) {
    std::fs::create_dir_all(folder).unwrap();
    let files = Files {
        bots_root: Some(crate::paths::bots_root(home)),
        ..bot_files(root)
    };
    let (control, asked) = rig_files(
        bot_world(&folder.to_string_lossy()),
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    );
    let (text, is_error) = run(
        &control,
        "momo_bot",
        json!({ "action": "create", "name": name, "folder": folder.to_string_lossy() }),
    )
    .await;
    assert!(!is_error, "{text}");
    let id = control.bot_named(name).unwrap().id;
    control.bots().change(&id, |bot| bot.managed_folder = None);
    (control, asked, id)
}

/// An idle bot an older Momo made in `~/.omp/bots/<slug>` moves to `~/.momo/bots/<slug>` at a bot pass, by the rename's
/// durable intent: its files whole, its chats' sessions along, nothing left behind or set aside.
#[tokio::test]
async fn an_idle_legacy_bot_moves_to_momo_bots_with_its_files_and_chats() {
    let root = Scratch::new();
    let home = root.0.join("home");
    let legacy = crate::paths::legacy_bots_root(&home).join("old");
    let (control, asked, id) = legacy_bot(&root, &home, &legacy, "Old").await;
    std::fs::write(legacy.join("SOUL.md"), "I am Old.").unwrap();
    std::fs::create_dir_all(legacy.join("notes")).unwrap();
    std::fs::write(legacy.join("notes").join("a.md"), "kept").unwrap();
    control.bots_tick().await;
    let target = crate::paths::bots_root(&home).join("Old");
    let bot = control.bot_named(&id).unwrap();
    assert_eq!(Path::new(&bot.folder), target);
    assert_eq!((bot.moving.clone(), bot.renamed_from.clone()), (None, None));
    assert_eq!(
        std::fs::read_to_string(target.join("SOUL.md")).unwrap(),
        "I am Old."
    );
    assert_eq!(
        std::fs::read_to_string(target.join("notes").join("a.md")).unwrap(),
        "kept"
    );
    assert!(!legacy.exists());
    let left: Vec<_> = std::fs::read_dir(crate::paths::legacy_bots_root(&home))
        .unwrap()
        .collect();
    assert!(left.is_empty(), "nothing set aside in the legacy folder");
    assert_eq!(
        bot.home.as_deref(),
        Some(moved_to(&target.to_string_lossy(), "/s/bot.jsonl").as_str())
    );
    assert_eq!(relocations(&asked), 1);
    // Once moved, a later pass does nothing more.
    control.bots_tick().await;
    assert_eq!(relocations(&asked), 1);
}

/// A legacy bot stays where it is, whole, while a chat there runs a turn (it moves once the turn ends), when its target
/// is taken, when the rename fails (a folder held open, another volume), and when its folder is a link; a bot in a
/// folder the owner picked never moves.
#[tokio::test]
async fn a_legacy_bot_stays_whole_when_it_may_not_move() {
    // A running turn: it waits, then moves.
    let root = Scratch::new();
    let home = root.0.join("home");
    let legacy = crate::paths::legacy_bots_root(&home).join("busy");
    let (control, asked, id) = legacy_bot(&root, &home, &legacy, "Busy").await;
    let mut busy = bot_world(&legacy.to_string_lossy());
    busy["tabs"][1]["busy"] = json!(true);
    crate::ports::apply_state(control.host.port(), 1, &busy.to_string()).unwrap();
    control.bots_tick().await;
    assert_eq!(
        control.bot_named(&id).unwrap().folder,
        legacy.to_string_lossy()
    );
    assert!(legacy.is_dir());
    assert_eq!(relocations(&asked), 0);
    crate::ports::apply_state(
        control.host.port(),
        2,
        &bot_world(&legacy.to_string_lossy()).to_string(),
    )
    .unwrap();
    control.bots_tick().await;
    assert_eq!(
        Path::new(&control.bot_named(&id).unwrap().folder),
        crate::paths::bots_root(&home).join("Busy")
    );

    // A taken target: both folders stay as they are.
    let root = Scratch::new();
    let home = root.0.join("home");
    let legacy = crate::paths::legacy_bots_root(&home).join("ada");
    let taken = crate::paths::bots_root(&home).join("ada");
    std::fs::create_dir_all(&taken).unwrap();
    std::fs::write(taken.join("mine.txt"), "someone else's").unwrap();
    let (control, asked, id) = legacy_bot(&root, &home, &legacy, "Ada").await;
    std::fs::write(legacy.join("SOUL.md"), "I am Ada.").unwrap();
    control.bots_tick().await;
    control.bots_tick().await;
    assert_eq!(
        control.bot_named(&id).unwrap().folder,
        legacy.to_string_lossy()
    );
    assert_eq!(
        std::fs::read_to_string(legacy.join("SOUL.md")).unwrap(),
        "I am Ada."
    );
    assert_eq!(
        std::fs::read_to_string(taken.join("mine.txt")).unwrap(),
        "someone else's"
    );
    assert_eq!(relocations(&asked), 0);

    // A rename that fails: the intent is dropped and the folder stays, with no copy anywhere.
    let root = Scratch::new();
    let home = root.0.join("home");
    let legacy = crate::paths::legacy_bots_root(&home).join("cy");
    let (control, asked, id) = legacy_bot(&root, &home, &legacy, "Cy").await;
    std::fs::write(legacy.join("SOUL.md"), "I am Cy.").unwrap();
    super::bot_move::FAIL_RENAME.with(|fail| fail.set(true));
    control.bots_tick().await;
    let bot = control.bot_named(&id).unwrap();
    assert_eq!(
        (bot.folder.as_str(), bot.moving),
        (&*legacy.to_string_lossy(), None)
    );
    assert_eq!(
        std::fs::read_to_string(legacy.join("SOUL.md")).unwrap(),
        "I am Cy."
    );
    assert!(!crate::paths::bots_root(&home).join("Cy").exists());
    assert_eq!(relocations(&asked), 0);
    // Not tried again this launch.
    control.bots_tick().await;
    assert_eq!(
        control.bot_named(&id).unwrap().folder,
        legacy.to_string_lossy()
    );

    // A folder the owner picked, even one named like a bot, never moves.
    let root = Scratch::new();
    let home = root.0.join("home");
    let own = root.0.join("work").join("dee");
    let (control, asked, id) = legacy_bot(&root, &home, &own, "Dee").await;
    control.bots_tick().await;
    assert_eq!(
        control.bot_named(&id).unwrap().folder,
        own.to_string_lossy()
    );
    assert!(own.is_dir() && !crate::paths::bots_root(&home).join("dee").exists());
    assert_eq!(relocations(&asked), 0);

    // A legacy bot folder that is a link to a folder elsewhere stays, and so does what it leads to.
    let root = Scratch::new();
    let home = root.0.join("home");
    let elsewhere = root.0.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("SOUL.md"), "I am Eve.").unwrap();
    std::fs::create_dir_all(crate::paths::legacy_bots_root(&home)).unwrap();
    let linked = crate::paths::legacy_bots_root(&home).join("eve");
    if crate::fs::disk::test_symlink(&elsewhere, &linked) {
        let (control, asked, id) = legacy_bot(&root, &home, &linked, "Eve").await;
        control.bots_tick().await;
        assert_eq!(
            control.bot_named(&id).unwrap().folder,
            linked.to_string_lossy()
        );
        assert_eq!(
            std::fs::read_to_string(elsewhere.join("SOUL.md")).unwrap(),
            "I am Eve."
        );
        assert!(!crate::paths::bots_root(&home).join("eve").exists());
        assert_eq!(relocations(&asked), 0);
    }
}

/// A `~/.momo` or `~/.omp` that is a link to a folder elsewhere is never a bots folder: no bot is made through it, a bot
/// in it never moves, and its chats are never a bot's managed ones.
#[tokio::test]
async fn a_bots_root_reached_through_a_link_is_never_managed() {
    use crate::agentctl::journal::bots::managed_bot_root_keys;
    let root = Scratch::new();
    let home = root.0.join("home");
    let elsewhere = root.0.join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("bots").join("old")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    if !crate::fs::disk::test_symlink(&elsewhere, &home.join(".momo"))
        || !crate::fs::disk::test_symlink(&elsewhere, &home.join(".omp"))
    {
        return;
    }
    let canonical = crate::paths::bots_root(&home);
    assert!(managed_bot_root_keys(&canonical.to_string_lossy()).is_empty());
    let files = Files {
        bots_root: Some(canonical),
        ..bot_files(&root)
    };
    let legacy = crate::paths::legacy_bots_root(&home).join("old");
    let (control, _asked) = rig_files(
        bot_world(&legacy.to_string_lossy()),
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    );
    let refused = control
        .bots_command(json!({ "action": "create", "name": "Rex" }))
        .await
        .unwrap_err();
    assert!(
        refused.message().contains("is a link"),
        "{}",
        refused.message()
    );
    assert!(!elsewhere.join("bots").join("rex").exists());

    let (text, is_error) = run(
        &control,
        "momo_bot",
        json!({ "action": "create", "name": "Old", "folder": legacy.to_string_lossy() }),
    )
    .await;
    assert!(!is_error, "{text}");
    let old = control.bot_named("Old").unwrap();
    control
        .bots()
        .change(&old.id, |bot| bot.managed_folder = None);
    control
        .bots_command(json!({ "action": "update", "id": old.id, "name": "Elder" }))
        .await
        .unwrap();
    assert_eq!(
        control.bot_named(&old.id).unwrap().folder,
        legacy.to_string_lossy()
    );
    assert!(elsewhere.join("bots").join("old").is_dir());
    assert!(!elsewhere.join("bots").join("elder").exists());
}

/// While a chat in its folder runs a turn the folder waits; the pass after the turn ends moves it.
#[tokio::test]
async fn a_renamed_bots_folder_waits_for_a_running_turn() {
    let root = Scratch::new();
    let (control, asked, id) = ada(&root, Mails::default(), |_, _| None).await;
    let folder = root.0.join("Ada").to_string_lossy().into_owned();
    let mut busy = bot_world(&folder);
    busy["tabs"][1]["busy"] = json!(true);
    busy["tabs"][1]["cwd"] = json!(root.0.join("Ada").join("child"));
    crate::ports::apply_state(control.host.port(), 1, &busy.to_string()).unwrap();
    control
        .bots_command(json!({ "action": "update", "id": id, "name": "Bea" }))
        .await
        .unwrap();
    let bot = control.bot_named(&id).unwrap();
    assert_eq!(bot.name, "Bea");
    assert_eq!(bot.folder, folder);
    assert_eq!(bot.renamed_from.as_deref(), Some("Ada"));
    assert!(root.0.join("Ada").is_dir() && !root.0.join("Bea").exists());
    assert_eq!(relocations(&asked), 0);

    crate::ports::apply_state(control.host.port(), 2, &bot_world(&folder).to_string()).unwrap();
    control.bots_tick().await;
    assert!(!root.0.join("Ada").exists() && root.0.join("Bea").is_dir());
    assert_eq!(control.bot_named(&id).unwrap().renamed_from, None);
    assert_eq!(relocations(&asked), 1);
}

/// A directory rename that fails (a folder held open on Windows) leaves the old folder whole and the registry on it.
#[tokio::test]
async fn a_move_that_fails_leaves_the_old_folder_whole() {
    let root = Scratch::new();
    let (control, asked, id) = ada(&root, Mails::default(), |_, _| None).await;
    std::fs::write(root.0.join("Ada").join("SOUL.md"), "I am Ada.").unwrap();
    super::bot_move::FAIL_RENAME.with(|fail| fail.set(true));
    let (text, is_error) = run(
        &control,
        "momo_bot",
        json!({ "action": "rename", "bot": "Ada", "name": "Bea" }),
    )
    .await;
    assert!(!is_error && text.contains("stays"), "{text}");
    assert_eq!(
        std::fs::read_to_string(root.0.join("Ada").join("SOUL.md")).unwrap(),
        "I am Ada."
    );
    assert!(!root.0.join("Bea").exists());
    let bot = control.bot_named(&id).unwrap();
    assert_eq!(bot.folder, root.0.join("Ada").to_string_lossy());
    assert_eq!(bot.moving, None);
    assert_eq!(relocations(&asked), 0);
}

/// A crash right after the directory moved, before the registry was saved: the next start names the new folder at
/// once, its first pass finishes the move (sessions, routines), and the old folder never comes back.
#[tokio::test]
async fn a_move_cut_off_by_a_crash_finishes_on_the_next_start() {
    let root = Scratch::new();
    let from = root.0.join("Ada").to_string_lossy().into_owned();
    let to = root.0.join("Bea").to_string_lossy().into_owned();
    {
        let (control, _, id) =
            ada_in(&root, &kept_files(&root), Mails::default(), |_, _| None).await;
        control.bots().change(&id, |record| {
            record.name = "Bea".to_owned();
            record.sessions.push("/s/other.jsonl".to_owned());
            record.moving = Some(crate::agentctl::journal::bots::FolderMove {
                bindings: None,
                pending_rename: true,
                sessions: None,
                from: from.clone(),
                to: to.clone(),
            });
        });
        std::fs::rename(&from, &to).unwrap();
    }
    let book = Arc::new(Mutex::new(vec![routine("r1", "Bea: Weekly report", &from)]));
    let schedules = schedule_book(book.clone());
    let (control, asked) = rig_files(
        bot_world(&from),
        Caps::default(),
        &kept_files(&root),
        bots_main(Mails::default(), schedules),
    );
    assert_eq!(control.bot_named("Bea").unwrap().folder, to);
    control.bots_tick().await;
    let bot = control.bot_named("Bea").unwrap();
    assert_eq!(bot.moving, None);
    assert!(bot.sessions.contains(&moved_to(&to, "/s/other.jsonl")));
    assert_eq!(
        bot.home.as_deref(),
        Some(moved_to(&to, "/s/bot.jsonl").as_str())
    );
    let routine = book.lock().unwrap()[0].clone();
    assert_eq!(
        routine["cwd"],
        json!(to),
        "the routine wakes in the new folder"
    );
    assert_eq!(routine["wakeSession"], json!(moved_to(&to, "/s/bot.jsonl")));
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, args)| method == "bots.relocate"
                && args["preflight"] != json!(true)
                && args["sessions"] == json!(["/s/bot.jsonl", "/s/other.jsonl"])),
        "the chat open on the old folder moves along"
    );
    assert!(!root.0.join("Ada").exists());
}

/// A clash left by an earlier build heals once, while a custom location stays put.
#[tokio::test]
async fn a_bot_never_renamed_reclaims_its_name_across_starts() {
    let root = Scratch::new();
    for name in ["Ada-2", "my-desk"] {
        std::fs::create_dir(root.0.join(name)).unwrap();
    }
    let bots = json!([
        { "id": "bot-a", "name": "Ada", "folder": root.0.join("Ada-2") },
        { "id": "bot-b", "name": "Bea", "folder": root.0.join("my-desk") },
    ]);
    for expected in [1, 0] {
        let (control, asked) = started_with(&root, bots.clone());
        control.bots_tick().await;
        assert_eq!(relocations(&asked), expected);
        assert_eq!(
            control.bot_named("bot-a").unwrap().folder,
            root.0.join("Ada").to_string_lossy()
        );
    }
    assert!(root.0.join("Ada").is_dir() && root.0.join("my-desk").is_dir());
    assert!(!root.0.join("Ada-2").exists() && !root.0.join("Bea").exists());
}

/// A rename to the same name is how a bot renamed before rename records asks for its move: once, then nothing.
#[tokio::test]
async fn a_same_name_rename_moves_an_old_names_folder_once() {
    let root = Scratch::new();
    std::fs::create_dir(root.0.join("old-cy")).unwrap();
    let (control, asked) = started_with(
        &root,
        json!([{ "id": "bot-c", "name": "Cy", "folder": root.0.join("old-cy") }]),
    );
    for _ in 0..2 {
        control
            .bots_command(json!({ "action": "update", "id": "bot-c", "name": "Cy" }))
            .await
            .unwrap();
    }
    assert!(root.0.join("Cy").is_dir() && !root.0.join("old-cy").exists());
    assert_eq!(
        control.bot_named("bot-c").unwrap().folder,
        root.0.join("Cy").to_string_lossy()
    );
    assert_eq!(relocations(&asked), 1);
}

/// A folder outside the bots folder, one that is a link, and one reached through a link stay where they are, and so
/// does what is behind the link, on a rename and on the pass of a start that finds a rename record.
#[tokio::test]
async fn a_folder_outside_the_bots_folder_or_behind_a_link_never_moves() {
    let root = Scratch::new();
    let outside = Scratch::new();
    for name in ["proj", "linked", "behind/proj"] {
        std::fs::create_dir_all(outside.0.join(name)).unwrap();
    }
    link(&outside.0.join("linked"), &root.0.join("lnk"));
    link(&outside.0.join("behind"), &root.0.join("through"));
    let bots = json!([
        { "id": "bot-d", "name": "Dee", "folder": outside.0.join("proj") },
        { "id": "bot-e", "name": "Eve", "folder": root.0.join("lnk") },
        { "id": "bot-f", "name": "Fay", "folder": root.0.join("through").join("proj") },
        { "id": "bot-g", "name": "Gus", "folder": root.0.join("lnk"), "renamedFrom": "Old" },
    ]);
    let (control, asked) = started_with(&root, bots);
    control.bots_tick().await;
    for (id, name) in [("bot-d", "Dee2"), ("bot-e", "Eve2"), ("bot-f", "Fay2")] {
        control
            .bots_command(json!({ "action": "update", "id": id, "name": name }))
            .await
            .unwrap();
    }
    assert_eq!(relocations(&asked), 0);
    for name in ["proj", "linked", "behind/proj"] {
        assert!(outside.0.join(name).is_dir(), "{name}");
    }
    assert!(std::fs::symlink_metadata(root.0.join("lnk")).is_ok());
    for name in ["dee2", "eve2", "fay2", "gus"] {
        assert!(!root.0.join(name).exists(), "{name}");
        assert!(!outside.0.join(name).exists(), "{name}");
    }
    assert_eq!(control.bot_named("bot-g").unwrap().renamed_from, None);
}

/// A folder nested in the bots folder moves beside itself; one that holds, or sits in, another bot's folder stays, and
/// so does that other bot's.
#[tokio::test]
async fn a_nested_folder_moves_beside_itself_unless_another_bots_folder_overlaps_it() {
    let root = Scratch::new();
    for name in ["team/old", "crew/lead/mate"] {
        std::fs::create_dir_all(root.0.join(name)).unwrap();
    }
    let (control, asked) = started_with(
        &root,
        json!([
            { "id": "bot-h", "name": "Old", "folder": root.0.join("team").join("old") },
            { "id": "bot-i", "name": "Lead", "folder": root.0.join("crew").join("lead") },
            { "id": "bot-j", "name": "Mate", "folder": root.0.join("crew").join("lead").join("mate") },
        ]),
    );
    for (id, name) in [("bot-h", "New"), ("bot-i", "Boss"), ("bot-j", "Pal")] {
        control
            .bots_command(json!({ "action": "update", "id": id, "name": name }))
            .await
            .unwrap();
    }
    assert!(root.0.join("team").join("New").is_dir() && !root.0.join("team").join("old").exists());
    assert_eq!(
        control.bot_named("bot-h").unwrap().folder,
        root.0.join("team").join("New").to_string_lossy()
    );
    assert!(root.0.join("crew").join("lead").join("mate").is_dir());
    assert!(!root.0.join("crew").join("boss").exists());
    assert!(!root.0.join("crew").join("lead").join("pal").exists());
    assert_eq!(
        control.bot_named("bot-j").unwrap().folder,
        root.0
            .join("crew")
            .join("lead")
            .join("mate")
            .to_string_lossy()
    );
    assert_eq!(relocations(&asked), 1);
}

#[tokio::test]
async fn a_replacement_lane_on_the_same_tab_receives_the_bot_context_once() {
    let root = Scratch::new();
    let facts = Arc::new(Mutex::new(said(1, false, "none")));
    let (control, asked, _) = ada(&root, Mails::default(), chat_facts(&facts)).await;
    control.bots_tick().await;
    // The first response ends first-run mode. Deliver that change to the
    // original lane before testing a replacement with an identical context.
    control.bots_tick().await;
    let before = bot_calls(&asked);
    assert!(!before.is_empty());
    let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
    world["tabs"][1]["laneTab"] = json!("replacement");
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    control.bots_tick().await;
    control.bots_tick().await;
    let after = bot_calls(&asked);
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(after.last(), before.last());
}

/// A changed bot rule says whether the chat's live conversation took it: what its lane answered (Claude Code keeps a
/// conversation's first rules), else what its backend does (omp builds the section into every turn).
#[tokio::test]
async fn a_bot_rule_change_records_whether_the_live_conversation_took_it() {
    let root = Scratch::new();
    let facts = Arc::new(Mutex::new(said(1, false, "none")));
    let (control, _asked, _id) = ada(&root, Mails::default(), chat_facts(&facts)).await;
    control.bots_tick().await;
    // omp's bridge says nothing of it: its section is rebuilt every turn.
    assert_eq!(
        control.mem().bot_instructions.get("bot1"),
        Some(&"applied_live")
    );
    *facts.lock().unwrap() = json!({ "changed": true, "ownerTurns": 1, "streaming": false, "instructions": "pending_next_session" });
    // The context changed (as an edit of its rules makes it): the next pass hands it over again.
    control.mem().bot_sent.remove("bot1");
    control.bots_tick().await;
    assert_eq!(
        control.mem().bot_instructions.get("bot1"),
        Some(&"pending_next_session")
    );
}

fn silent_family(child_fields: Value) -> Value {
    let mut child = tab(
        "kid00001",
        json!({
            "title": "Worker",
            "sessionPath": "/s/kid.jsonl",
            "autoClosable": true,
            "worktree": worktree("omp/agent/kid"),
            "lastRun": { "id": 1, "stopReason": "stop" },
            "closeTurn": { "pool": 1, "entry": 1, "turn": 1 },
        }),
    );
    for (k, v) in child_fields.as_object().cloned().unwrap_or_default() {
        child[k] = v;
    }
    json!({
        "enabled": true,
        "tabs": [
            tab("main0001", json!({ "title": "Boss", "sessionPath": "/s/boss.jsonl", "here": true })),
            child,
        ],
        "windowOf": { "main0001": "w", "kid00001": "w" },
        "parents": { "kid00001": { "callerTabId": "main0001" } },
        "texts": {
            "deleteTitle": "Delete?",
            "deleteMessage": "{caller} deletes {target}",
            "stopTitle": "Stop?",
            "stopMessage": "{caller} stops {target}",
            "closeTitle": "Close?",
            "closeMessage": "{caller} closes {target}",
            "scheduleTitle": "Schedule?",
            "scheduleMessage": "{caller} schedules {name} {when} in {folder}",
        },
    })
}

fn mails_to(asked: &Asked, tab_id: &str) -> Vec<Value> {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, args)| method == "mail" && args["tabId"] == tab_id)
        .map(|(_, args)| args.clone())
        .collect()
}

/// (a) A child that finishes a turn with a plain assistant message and no `momo_report` wakes its
/// opener once with its last answer, git custody summary, and guidance.
#[tokio::test]
async fn silent_child_wakes_opener_once_with_answer_and_git_summary() {
    let (control, asked) = rig(
        silent_family(json!({})),
        Caps::default(),
        main_of(|method, args| match method {
            "command" if args["tabId"] == "kid00001" => match args["command"]["type"].as_str() {
                Some("get_state") => Some(json!({
                    "success": true,
                    "data": { "isStreaming": false, "isSettled": true, "queuedMessageCount": 0 }
                })),
                Some("get_last_assistant_text") => Some(json!({
                    "success": true,
                    "data": { "text": "Implemented fix and committed to branch." }
                })),
                _ => None,
            },
            "landing" => Some(json!({ "hasWork": true, "landed": false, "clean": true })),
            "branchFacts" => Some(facts("omp/agent/kid", 0)),
            "mail" => Some(json!(true)),
            _ => None,
        }),
    );
    control.mailbox.seed("kid00001", 1);

    control.auto_close("main0001").await.unwrap();
    control.auto_close("main0001").await.unwrap();

    let to_opener = mails_to(&asked, "main0001");
    assert_eq!(
        to_opener.len(),
        1,
        "expected exactly 1 fallback mail: {to_opener:?}"
    );
    let mail = &to_opener[0];
    let content = mail["content"].as_str().unwrap_or("");
    assert!(
        content.contains("<momo-mail from=\"kid00001\""),
        "{content}"
    );
    assert!(content.contains("dispatch=\"d1\""), "{content}");
    assert!(
        content.contains("Implemented fix and committed to branch."),
        "{content}"
    );
    assert!(
        content.contains("omp/agent/kid"),
        "expected git summary in fallback mail: {content}"
    );
    assert!(
        content.contains("ended its turn without calling momo_report"),
        "{content}"
    );
    assert!(content.contains("momo_session_read"), "{content}");
    assert_eq!(
        mail["delivery"],
        json!({ "triggerTurn": true, "deliverAs": "aside" })
    );
    assert_eq!(mails_to(&asked, "kid00001").len(), 0);
}

/// (b) `momo_sessions` and `momo_session_result` return the last assistant message from the live
/// transcript when `get_last_assistant_text` is unavailable, instead of `has not answered yet` /
/// `(no answer yet)`.
#[tokio::test]
async fn sessions_and_result_sync_last_answer_from_transcript_when_get_last_assistant_text_is_missing()
 {
    let state = silent_family(json!({ "here": true }));
    let (control, _asked) = rig(
        state,
        Caps::default(),
        main_of(|method, args| match method {
            "command" if args["tabId"] == "kid00001" => match args["command"]["type"].as_str() {
                Some("get_state") => Some(json!({
                    "success": true,
                    "data": { "isStreaming": false, "isSettled": true }
                })),
                Some("get_last_assistant_text") => Some(json!({
                    "success": false,
                    "error": "unsupported_backend_command"
                })),
                Some("get_transcript_page") => Some(json!({
                    "success": true,
                    "data": {
                        "totalMessages": 2,
                        "messages": [
                            { "role": "user", "content": "Fix bug #59" },
                            {
                                "role": "assistant",
                                "content": [{ "type": "text", "text": "Committed fix in src/a.rs" }],
                                "stopReason": "stop"
                            }
                        ]
                    }
                })),
                _ => None,
            },
            _ => None,
        }),
    );

    let (listed, list_err) = run(&control, "momo_sessions", json!({})).await;
    assert!(!list_err, "{listed}");
    assert!(
        !listed.contains("has not answered yet"),
        "should not say has not answered yet: {listed}"
    );
    assert!(
        listed.contains("ended its turn with no verdict line and no done report"),
        "{listed}"
    );
    assert!(
        listed.contains("last answer: Committed fix in src/a.rs"),
        "{listed}"
    );

    let (result, res_err) = run(
        &control,
        "momo_session_result",
        json!({ "session": "kid00001" }),
    )
    .await;
    assert!(!res_err, "{result}");
    assert!(
        !result.contains("has not answered yet") && !result.contains("(no answer yet)"),
        "should not say no answer yet: {result}"
    );
    assert!(
        result.contains("ended its turn with no verdict line and no done report"),
        "{result}"
    );
    assert!(
        result.contains("Last answer:\nCommitted fix in src/a.rs"),
        "{result}"
    );
}

/// (c) When the child already called `momo_report` (`done`, `review`, `blocked`, `question`) for
/// the current dispatch, no duplicate fallback mail is sent. A `progress` report alone still gets
/// the fallback wakeup when the turn ends silently.
#[tokio::test]
async fn child_that_reported_terminal_or_decision_kind_gets_no_duplicate_fallback_mail() {
    for kind in ["done", "review", "blocked", "question"] {
        let (control, asked) = rig(
            silent_family(json!({})),
            Caps::default(),
            main_of(|method, args| match method {
                "command" if args["tabId"] == "kid00001" => {
                    match args["command"]["type"].as_str() {
                        Some("get_state") => Some(json!({
                            "success": true,
                            "data": { "isStreaming": false, "isSettled": true, "queuedMessageCount": 0 }
                        })),
                        Some("get_last_assistant_text") => Some(json!({
                            "success": true,
                            "data": { "text": "Finished work without Result line." }
                        })),
                        _ => None,
                    }
                }
                "landing" => Some(json!({ "hasWork": true, "landed": false, "clean": true })),
                "branchFacts" => Some(facts("omp/agent/kid", 0)),
                "mail" => Some(json!(true)),
                _ => None,
            }),
        );
        control.mailbox.seed("kid00001", 1);

        let report = control
            .run(
                "kid00001",
                "momo_report",
                json!({ "kind": kind, "text": format!("reported {kind}"), "dispatch": "d1" }),
                None,
            )
            .await;
        assert!(!report.is_error, "{kind}: {}", report.text);

        control.auto_close("main0001").await.unwrap();
        control.auto_close("main0001").await.unwrap();

        let to_opener = mails_to(&asked, "main0001");
        assert_eq!(
            to_opener.len(),
            1,
            "kind={kind}: expected only the explicit momo_report mail, got {to_opener:?}"
        );
        assert!(
            !to_opener[0]["content"]
                .as_str()
                .unwrap_or("")
                .contains("ended its turn without calling momo_report"),
            "kind={kind}: unexpected fallback mail"
        );
    }

    // A `progress` report does not stand for turn completion: fallback wakeup still fires once.
    let (control, asked) = rig(
        silent_family(json!({})),
        Caps::default(),
        main_of(|method, args| match method {
            "command" if args["tabId"] == "kid00001" => match args["command"]["type"].as_str() {
                Some("get_state") => Some(json!({
                    "success": true,
                    "data": { "isStreaming": false, "isSettled": true, "queuedMessageCount": 0 }
                })),
                Some("get_last_assistant_text") => Some(json!({
                    "success": true,
                    "data": { "text": "All tests passed." }
                })),
                _ => None,
            },
            "landing" => Some(json!({ "hasWork": true, "landed": false, "clean": true })),
            "branchFacts" => Some(facts("omp/agent/kid", 0)),
            "mail" => Some(json!(true)),
            _ => None,
        }),
    );
    control.mailbox.seed("kid00001", 1);
    let report = control
        .run(
            "kid00001",
            "momo_report",
            json!({ "kind": "progress", "text": "halfway", "dispatch": "d1" }),
            None,
        )
        .await;
    assert!(!report.is_error, "{}", report.text);

    control.auto_close("main0001").await.unwrap();
    control.auto_close("main0001").await.unwrap();

    let fallback: Vec<Value> = mails_to(&asked, "main0001")
        .into_iter()
        .filter(|m| {
            m["content"]
                .as_str()
                .unwrap_or("")
                .contains("ended its turn without calling momo_report")
        })
        .collect();
    assert_eq!(fallback.len(), 1, "{fallback:?}");
}

/// #447: a worker reports `done` mid-turn, then keeps working (builds, e2e checks) for minutes.
fn settle_rig() -> (AgentControl, Asked) {
    settle_rig_with_answer("Checks passed.")
}

fn settle_rig_with_answer(answer: &'static str) -> (AgentControl, Asked) {
    let mut state = silent_family(json!({ "busy": true }));
    state["tabs"][0]["lastRun"] = json!({ "id": 1, "stopReason": "stop" });
    let (control, asked) = rig(
        state,
        Caps::default(),
        main_of(move |method, args| match method {
            "command" if args["tabId"] == "kid00001" => match args["command"]["type"].as_str() {
                Some("get_state") => Some(json!({
                    "success": true,
                    "data": { "isStreaming": false, "isSettled": true, "queuedMessageCount": 0 }
                })),
                Some("get_last_assistant_text") => Some(json!({
                    "success": true,
                    "data": { "text": answer }
                })),
                _ => None,
            },
            "landing" => Some(json!({ "hasWork": true, "landed": false, "clean": true })),
            "branchFacts" => Some(facts("omp/agent/kid", 0)),
            "mail" => Some(json!(true)),
            _ => None,
        }),
    );
    control.mailbox.seed("kid00001", 1);
    (control, asked)
}

/// `settle_rig`'s world at `version`: the worker and the opener busy or idle, with their last ended turns.
fn settle_world(version: u64, control: &AgentControl, kid: (bool, u64), main: (bool, u64)) {
    let mut state = silent_family(json!({
        "busy": kid.0,
        "lastRun": { "id": kid.1, "stopReason": "stop" },
    }));
    state["tabs"][0]["busy"] = json!(main.0);
    state["tabs"][0]["lastRun"] = json!({ "id": main.1, "stopReason": "stop" });
    crate::ports::apply_state(control.host.port(), version, &state.to_string()).unwrap();
}

#[tokio::test]
async fn a_final_verdict_after_a_blocker_delivers_done_and_retires_the_wait() {
    for (kind, answer) in [
        ("blocked", "Result: problem — missing access"),
        ("question", "Result: ok"),
    ] {
        let (ctl, asked) = settle_rig_with_answer(answer);
        let sent = ctl
            .run(
                "kid00001",
                "momo_report",
                json!({"kind":kind,"text":"Which branch?","dispatch":"d1"}),
                None,
            )
            .await;
        assert!(!sent.is_error, "{}", sent.text);
        let mut delayed = ctl.review("main0001").await.unwrap();
        assert_eq!(delayed["items"][0]["waiting"], true);
        settle_world(1, &ctl, (false, 2), (true, 1));
        ctl.auto_close("main0001").await.unwrap();
        assert_eq!(mails_to(&asked, "main0001").len(), 2);
        ctl.refresh_review_waits("main0001", &mut delayed);
        assert_eq!(delayed["items"][0]["report"]["kind"], "done");
        assert!(delayed["items"][0].get("waiting").is_none());
        assert!(!ctl.mailbox.state("kid00001", "main0001").unwrap().waiting);
    }
}

fn settle_wakes(asked: &Asked) -> Vec<String> {
    mails_to(asked, "main0001")
        .into_iter()
        .filter_map(|m| m["content"].as_str().map(str::to_owned))
        .filter(|c| c.contains("finished its turn and is idle now"))
        .collect()
}

/// #447: the opener's `momo_merge` is refused while the worker still works after its `done`; the opener ends its
/// turn to wait. The worker's turn ending later wakes it once, and the merge then goes through.
#[tokio::test]
async fn a_merge_refused_after_a_mid_turn_done_is_woken_when_the_worker_goes_idle() {
    let (control, asked) = settle_rig();
    let report = control
        .run(
            "kid00001",
            "momo_report",
            json!({ "kind": "done", "text": "Implemented; running e2e now.", "dispatch": "d1" }),
            None,
        )
        .await;
    assert!(!report.is_error, "{}", report.text);
    assert_eq!(mails_to(&asked, "main0001").len(), 1);

    let (text, is_error) = run(&control, "momo_merge", json!({ "session": "kid00001" })).await;
    assert!(is_error);
    assert!(text.contains("is still working or waiting"), "{text}");
    assert!(control.mem().settle_owed["kid00001"].refused);

    // Still working: nothing yet.
    control.auto_close("main0001").await.unwrap();
    assert!(settle_wakes(&asked).is_empty());

    // Minutes later its turn really ends.
    settle_world(1, &control, (false, 2), (false, 1));
    control.auto_close("main0001").await.unwrap();
    control.auto_close("main0001").await.unwrap();
    let wakes = settle_wakes(&asked);
    assert_eq!(wakes.len(), 1, "{wakes:?}");
    assert!(
        wakes[0].contains("<momo-mail from=\"kid00001\""),
        "{}",
        wakes[0]
    );
    assert!(wakes[0].contains("dispatch=\"d1\""), "{}", wakes[0]);
    assert!(wakes[0].contains("momo_merge"), "{}", wakes[0]);
    assert!(!control.mem().settle_owed.contains_key("kid00001"));
    // No silent-turn fallback on top of it.
    assert!(!mails_to(&asked, "main0001").iter().any(|m| {
        m["content"]
            .as_str()
            .unwrap_or("")
            .contains("ended its turn without calling momo_report")
    }));
}

/// #447: the opener reads a mid-turn `done` and ends its turn while the worker still works (no merge tried): the
/// worker's idle wakes it once. An opener that was still in its own turn when the worker went idle is not woken.
#[tokio::test]
async fn an_opener_resting_on_a_mid_turn_done_is_woken_when_the_worker_goes_idle() {
    let (control, asked) = settle_rig();
    let report = control
        .run(
            "kid00001",
            "momo_report",
            json!({ "kind": "done", "text": "Done; final build running.", "dispatch": "d1" }),
            None,
        )
        .await;
    assert!(!report.is_error, "{}", report.text);

    // The opener ran a turn on the report and rests; the worker still works.
    settle_world(1, &control, (true, 1), (false, 2));
    control.auto_close("main0001").await.unwrap();
    assert!(settle_wakes(&asked).is_empty());

    settle_world(2, &control, (false, 2), (false, 2));
    control.auto_close("main0001").await.unwrap();
    control.auto_close("main0001").await.unwrap();
    assert_eq!(settle_wakes(&asked).len(), 1);

    // The common case: the worker goes idle while the opener is still on its report: no extra wakeup.
    let (control, asked) = settle_rig();
    let report = control
        .run(
            "kid00001",
            "momo_report",
            json!({ "kind": "done", "text": "Done.", "dispatch": "d1" }),
            None,
        )
        .await;
    assert!(!report.is_error, "{}", report.text);
    settle_world(1, &control, (false, 2), (true, 1));
    control.auto_close("main0001").await.unwrap();
    settle_world(2, &control, (false, 2), (false, 2));
    control.auto_close("main0001").await.unwrap();
    assert!(settle_wakes(&asked).is_empty());
}

/// #1292: the opener closed the worker's item on its report. That the worker rests now is told, but starts no turn.
#[tokio::test]
async fn a_worker_of_a_closed_item_going_idle_starts_no_turn() {
    use crate::agentctl::journal::items;
    for (status, wakes) in [("done", false), ("working", true)] {
        let (control, asked) = settle_rig();
        control
            .items()
            .add(items::ItemRecord {
                id: "closed-1292".into(),
                bot: "ada".into(),
                title: "Finished".into(),
                status: status.into(),
                links: vec![items::ItemLink {
                    kind: "session".into(),
                    target: "kid00001".into(),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
        let report = control
            .run(
                "kid00001",
                "momo_report",
                json!({ "kind": "done", "text": "Done; final build running.", "dispatch": "d1" }),
                None,
            )
            .await;
        assert!(!report.is_error, "{}", report.text);
        settle_world(1, &control, (false, 2), (false, 2));
        control.auto_close("main0001").await.unwrap();
        assert_eq!(settle_wakes(&asked).len(), 1, "{status}");
        let told = mails_to(&asked, "main0001").pop().unwrap();
        assert_eq!(told["delivery"]["triggerTurn"], json!(wakes), "{status}");
    }
}

/// #1292: what may share the opener's turn is the worker's own last line, not the git and pace Momo adds after it.
#[tokio::test]
async fn a_done_report_says_whether_the_worker_closed_it_as_finished() {
    for (text, result) in [
        ("Built.\nResult: ok", json!("ok")),
        ("Built.\nResult: problem \u{2014} no access", Value::Null),
        ("Built. Merge it?", Value::Null),
    ] {
        let (control, asked) = settle_rig();
        let args = json!({ "kind": "done", "text": text, "dispatch": "d1" });
        let report = control.run("kid00001", "momo_report", args, None).await;
        assert!(!report.is_error, "{}", report.text);
        let mail = mails_to(&asked, "main0001").pop().unwrap();
        assert_eq!(mail["details"]["result"], result, "{text}");
    }
}

/// #168: the opener hands an idle child its next dispatch and ends its own turn; a pass that runs before the child's
/// turn shows (a CLI backend like Antigravity takes seconds to start) must not spend that dispatch's one fallback
/// wakeup on the previous turn's ending. The dispatch's own turn ending without `momo_report` wakes the opener.
#[tokio::test]
async fn a_new_dispatch_s_silent_turn_end_wakes_the_opener_even_after_a_pass_saw_the_previous_turn()
{
    let answer = Arc::new(Mutex::new("Answer of d1.".to_owned()));
    let text = answer.clone();
    let (control, asked) = rig(
        silent_family(json!({})),
        Caps::default(),
        main_of(move |method, args| match method {
            "command" if args["tabId"] == "kid00001" => match args["command"]["type"].as_str() {
                Some("get_state") => Some(json!({
                    "success": true,
                    "data": { "isStreaming": false, "isSettled": true, "queuedMessageCount": 0 }
                })),
                Some("get_last_assistant_text") => Some(json!({
                    "success": true,
                    "data": { "text": text.lock().unwrap().clone() }
                })),
                Some("prompt") => Some(json!({ "success": true })),
                _ => None,
            },
            "landing" => Some(json!({ "hasWork": true, "landed": false, "clean": true })),
            "branchFacts" => Some(facts("omp/agent/kid", 0)),
            "mail" => Some(json!(true)),
            _ => None,
        }),
    );
    control.mailbox.seed("kid00001", 1);
    let fallbacks = |asked: &Asked| -> Vec<String> {
        mails_to(asked, "main0001")
            .into_iter()
            .filter_map(|m| m["content"].as_str().map(str::to_owned))
            .filter(|c| c.contains("ended its turn without calling momo_report"))
            .collect()
    };

    // d1's turn ended silently: told once.
    control.auto_close("main0001").await.unwrap();
    assert_eq!(fallbacks(&asked).len(), 1);

    // The opener hands it d2; its turn has not shown yet.
    let (sent, is_error) = run(
        &control,
        "momo_session_send",
        json!({ "session": "kid00001", "message": "Next: finish and report." }),
    )
    .await;
    assert!(!is_error, "{sent}");
    assert_eq!(control.mailbox.current("kid00001").as_deref(), Some("d2"));
    control.auto_close("main0001").await.unwrap();
    assert_eq!(
        fallbacks(&asked).len(),
        1,
        "d1's ended turn is no d2 ending: {:?}",
        fallbacks(&asked)
    );

    // d2's turn ran and ended without a report: the opener hears of it once.
    *answer.lock().unwrap() = "Answer of d2, waiting for a background task.".to_owned();
    let mut next = silent_family(json!({}));
    next["tabs"][1]["lastRun"] = json!({ "id": 2, "stopReason": "stop" });
    next["tabs"][1]["closeTurn"] = json!({ "pool": 1, "entry": 1, "turn": 2 });
    crate::ports::apply_state(control.host.port(), 1, &next.to_string()).unwrap();
    control.auto_close("main0001").await.unwrap();
    control.auto_close("main0001").await.unwrap();
    let told = fallbacks(&asked);
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(told[1].contains("dispatch=\"d2\""), "{}", told[1]);
    assert!(told[1].contains("Answer of d2"), "{}", told[1]);
}

/// A non-OMP tab's GUI tools (`gui_tools.rs`): listed whatever the control tools' switch says, run through main's
/// `guiTool` for the calling tab alone, refused for a tab that no longer holds the session and under a memory upkeep.
#[tokio::test]
async fn a_non_omp_tab_runs_the_gui_tools_through_main_for_its_own_tab_alone() {
    let lane = json!({ "kind": "provider_cli", "provider": "claude_code" });
    let (control, asked) = rig(
        json!({
            "enabled": false,
            "tabs": [tab("cc", json!({ "sessionPath": "native-cc", "laneTab": "lane-cc", "backend": lane }))],
        }),
        Caps::default(),
        |method, args| match method {
            "guiTool" => {
                Ok(json!({ "text": format!("read {}", args["args"]["lines"]), "isError": false }))
            }
            _ => Ok(Value::Null),
        },
    );
    let schema = |name: &str| crate::agent::ToolSchema {
        name: name.to_owned(),
        description: name.to_owned(),
        input_schema: json!({ "type": "object" }),
    };
    let _ = control
        .gui_tools
        .set(vec![schema("gui_terminal_read"), schema("gui_visualize")]);
    assert_eq!(control.gui_tools().len(), 2);
    let ran = control
        .gui_tool(
            "cc",
            "native-cc",
            "gui_terminal_read",
            json!({ "lines": 5 }),
        )
        .await;
    assert_eq!((ran.text.as_str(), ran.is_error), ("read 5", false));
    let sent = asked
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(m, _)| m == "guiTool")
        .cloned()
        .unwrap()
        .1;
    assert_eq!(
        sent,
        json!({ "tabId": "cc", "tool": "gui_terminal_read", "args": { "lines": 5 } })
    );
    // Another session's name, or a tool that is none of them, runs nothing.
    let asks = || {
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "guiTool")
            .count()
    };
    assert!(
        control
            .gui_tool("cc", "native-other", "gui_terminal_read", json!({}))
            .await
            .is_error
    );
    assert!(
        control
            .gui_tool("cc", "native-cc", "momo_sessions", json!({}))
            .await
            .is_error
    );
    assert_eq!(asks(), 1);
    // Under a memory upkeep run the scope decides, as omp's guard and a direct API's loop do: neither tool only reads files.
    control.scope_turn(
        "native-cc",
        crate::agentctl::service::turn_scope::ScopedTurn {
            scope: crate::agent::TurnPermissionScope::MemoryUpkeep,
            bot: "bot-1".into(),
            run: "run-1".into(),
            token: "0123456789abcdef".into(),
        },
    );
    let refused = control
        .gui_tool("cc", "native-cc", "gui_visualize", json!({}))
        .await;
    assert!(
        refused.is_error && refused.text.contains("memory_upkeep"),
        "{}",
        refused.text
    );
    assert_eq!(asks(), 1);
}

/// #185: a worker a relaunch restored is handed its next dispatch, and its backend ends that turn before taking the
/// message (Claude Code's `--resume` told a stopped background task's notice first). The previous answer is never
/// told as the new dispatch's: the opener hears that the turn ended without replying. A turn that did reply is told
/// with its own answer.
#[tokio::test]
async fn a_restored_worker_s_turn_that_never_took_its_dispatch_is_told_as_a_problem_not_the_old_answer()
 {
    let page = Arc::new(Mutex::new(json!([
        {
            "role": "user",
            "attribution": "agent",
            "content": "<momo-agent-message from=\"Boss\">\nFix bug #59\n</momo-agent-message>"
        },
        {
            "role": "assistant",
            "content": [{ "type": "text", "text": "Old answer of d1." }],
            "stopReason": "stop"
        },
    ])));
    let last = Arc::new(Mutex::new("Old answer of d1.".to_owned()));
    let (page_read, last_read) = (page.clone(), last.clone());
    let (control, asked) = rig(
        silent_family(json!({ "restored": true, "lastRun": null, "closeTurn": null })),
        Caps::default(),
        main_of(move |method, args| match method {
            "command" if args["tabId"] == "kid00001" => match args["command"]["type"].as_str() {
                Some("get_state") => Some(json!({
                    "success": true,
                    "data": { "isStreaming": false, "isSettled": true, "queuedMessageCount": 0 }
                })),
                Some("get_last_assistant_text") => Some(json!({
                    "success": true,
                    "data": { "text": last_read.lock().unwrap().clone() }
                })),
                Some("get_transcript_page") => {
                    let messages = page_read.lock().unwrap().clone();
                    Some(json!({
                        "success": true,
                        "data": { "totalMessages": messages.as_array().unwrap().len(), "messages": messages }
                    }))
                }
                Some("prompt") => Some(json!({ "success": true })),
                _ => None,
            },
            "landing" => Some(json!({ "hasWork": true, "landed": false, "clean": true })),
            "branchFacts" => Some(facts("omp/agent/kid", 0)),
            "mail" => Some(json!(true)),
            _ => None,
        }),
    );
    control.mailbox.seed("kid00001", 1);
    let told = |asked: &Asked| -> Vec<String> {
        mails_to(asked, "main0001")
            .into_iter()
            .filter_map(|m| m["content"].as_str().map(str::to_owned))
            .collect()
    };

    let (sent, is_error) = run(
        &control,
        "momo_session_send",
        json!({ "session": "kid00001", "message": "Run the checks and report." }),
    )
    .await;
    assert!(!is_error, "{sent}");
    assert_eq!(control.mailbox.current("kid00001").as_deref(), Some("d2"));
    page.lock().unwrap().as_array_mut().unwrap().push(json!({
        "role": "user",
        "attribution": "agent",
        "content": "<momo-agent-message from=\"Boss\">\nRun the checks and report.\n\n[momo dispatch d2: report with momo_report, dispatch \"d2\"]\n</momo-agent-message>"
    }));

    // Its backend ended the turn before taking the message: nothing after it in the transcript.
    let mut ended = silent_family(json!({ "restored": true }));
    ended["tabs"][1]["lastRun"] = json!({ "id": 1, "stopReason": "stop" });
    ended["tabs"][1]["closeTurn"] = json!({ "pool": 1, "entry": 1, "turn": 1 });
    crate::ports::apply_state(control.host.port(), 1, &ended.to_string()).unwrap();
    control.auto_close("main0001").await.unwrap();
    control.auto_close("main0001").await.unwrap();
    let mails = told(&asked);
    assert_eq!(mails.len(), 1, "{mails:?}");
    assert!(
        !mails[0].contains("Old answer of d1."),
        "the previous answer told as d2's: {}",
        mails[0]
    );
    assert!(mails[0].contains("dispatch=\"d2\""), "{}", mails[0]);
    assert!(
        mails[0].contains("ended without replying") && mails[0].contains("Result: problem"),
        "{}",
        mails[0]
    );

    // Sent again, its next turn replies: the opener hears that answer.
    let (sent, is_error) = run(
        &control,
        "momo_session_send",
        json!({ "session": "kid00001", "message": "Run the checks again and report." }),
    )
    .await;
    assert!(!is_error, "{sent}");
    assert_eq!(control.mailbox.current("kid00001").as_deref(), Some("d3"));
    page.lock().unwrap().as_array_mut().unwrap().push(json!({
        "role": "user",
        "attribution": "agent",
        "content": "<momo-agent-message from=\"Boss\">\nRun the checks again and report.\n</momo-agent-message>"
    }));
    page.lock().unwrap().as_array_mut().unwrap().push(json!({
        "role": "assistant",
        "content": [{ "type": "text", "text": "Checks pass.\nResult: ok" }],
        "stopReason": "stop"
    }));
    *last.lock().unwrap() = "Checks pass.\nResult: ok".to_owned();
    let mut replied = silent_family(json!({ "restored": true }));
    replied["tabs"][1]["lastRun"] = json!({ "id": 2, "stopReason": "stop" });
    replied["tabs"][1]["closeTurn"] = json!({ "pool": 1, "entry": 1, "turn": 2 });
    crate::ports::apply_state(control.host.port(), 2, &replied.to_string()).unwrap();
    control.auto_close("main0001").await.unwrap();
    let mails = told(&asked);
    assert_eq!(mails.len(), 2, "{mails:?}");
    assert!(mails[1].contains("Checks pass."), "{}", mails[1]);
    assert!(mails[1].contains("dispatch=\"d3\""), "{}", mails[1]);
}

#[tokio::test]
async fn a_tool_only_turn_cannot_repeat_an_old_verdict_or_spend_the_next_turn_wakeup() {
    let mut state = silent_family(json!({}));
    let (control, asked) = rig(
        state.clone(),
        Caps::default(),
        main_of(|method, args| {
            if method != "command" {
                return None;
            }
            match args["command"]["type"].as_str()? {
                "get_last_assistant_text" => {
                    Some(json!({"success":true,"data":{"text":"Earlier.\nResult: ok"}}))
                }
                "get_transcript_page" => {
                    Some(json!({"success":true,"data":{"totalMessages":3,"messages":[
                        {"role":"assistant","content":"Earlier.\nResult: ok"},
                        {"role":"user","attribution":"agent","content":"Try again"},
                        {"role":"assistant","content":[{"type":"toolCall","id":"c","name":"bash","arguments":{}}]}
                    ]}}))
                }
                _ => None,
            }
        }),
    );
    control.mailbox.seed("kid00001", 1);
    for turn in [1, 2] {
        state["tabs"][1]["lastRun"]["id"] = json!(turn);
        state["tabs"][1]["closeTurn"]["turn"] = json!(turn);
        crate::ports::apply_state(control.host.port(), turn, &state.to_string()).unwrap();
        control.auto_close("main0001").await.unwrap();
        control.auto_close("main0001").await.unwrap();
    }
    let wakes = mails_to(&asked, "main0001");
    assert_eq!(wakes.len(), 2, "{wakes:?}");
    assert_ne!(wakes[0]["details"]["id"], wakes[1]["details"]["id"]);
    for wake in wakes {
        let text = wake["content"].as_str().unwrap();
        assert!(!text.contains("Earlier."), "{text}");
        assert!(text.contains("without an answer"), "{text}");
        assert_eq!(wake["delivery"]["triggerTurn"], true);
    }
}

#[tokio::test]
async fn aborted_and_failed_turns_wake_once_each_even_when_the_sweep_missed_the_start() {
    let mut state = silent_family(json!({}));
    let (port, lines) = port_for(state.clone());
    let asked = play_main(port.clone(), lines, main_of(|_, _| None));
    let control = AgentControl::new(
        port,
        Caps::default(),
        &Files::default(),
        Tuning {
            failure_settle_ms: 0,
            ..Default::default()
        },
        system_clock(),
    )
    .unwrap();
    control.mailbox.seed("kid00001", 1);
    for (turn, reason) in [(1, "error"), (2, "aborted"), (3, "error")] {
        state["tabs"][1]["lastRun"] = json!({"id":turn,"stopReason":reason});
        state["tabs"][1]["closeTurn"]["turn"] = json!(turn);
        crate::ports::apply_state(control.host.port(), turn, &state.to_string()).unwrap();
        control.auto_close("main0001").await.unwrap();
        control.auto_close("main0001").await.unwrap();
        let wakes = mails_to(&asked, "main0001");
        assert_eq!(wakes.len(), turn as usize, "{reason} {wakes:?}");
        let last = wakes.last().unwrap();
        assert_eq!(last["details"]["kind"], "blocked");
        assert_eq!(last["delivery"]["triggerTurn"], true);
        assert!(last["content"].as_str().unwrap().contains(reason));
    }
}

fn coordinator_call() -> super::super::CallId {
    static NEXT_CALL: AtomicU64 = AtomicU64::new(1);
    super::super::CallId {
        id: format!(
            "coordinator-call-{}",
            NEXT_CALL.fetch_add(1, Ordering::Relaxed)
        ),
        resent: false,
        local_session: None,
    }
}

async fn run_ptc(control: &AgentControl, caller: &str, plan: Value) -> (Value, bool) {
    let out = control
        .run(caller, "momo_ptc", plan, Some(coordinator_call()))
        .await;
    assert!(out.text.len() <= 8192);
    (
        serde_json::from_str(&out.text).unwrap_or_else(|_| panic!("{}", out.text)),
        out.is_error,
    )
}

fn check_page(exit: u32) -> Value {
    json!({"success":true, "data":{"messages":[
        {"role":"bashExecution","command":"cargo test","exitCode":exit,"output":"checked"}
    ],"totalMessages":1}})
}

// Start each path from a fresh board. Only the model-facing calls below count,
// excluding fixture setup, the plan's internal calls and subsequent visibility probes.
async fn coordinator_calls(
    root: &Scratch,
    plan: Option<Value>,
) -> (AgentControl, Value, Vec<String>) {
    let receiver = Arc::new(Mutex::new(None));
    let worker = bot_flow::worker_main(receiver.clone());
    let git = main_of(|method, _| {
        (method == "mergeBranch").then(|| json!({"merged":true,"sha":"abcd123"}))
    });
    let (control, asked, board) = ada(root, Mails::default(), move |method, args| match method {
        "args.parse" => Some(super::super::desktop::args::parse(args)),
        "branchFacts" | "branchEvidence" | "mergeBranch" => Some(git(method, args).unwrap()),
        "command" if args["command"]["type"] == "get_transcript_page" => Some(check_page(0)),
        _ => worker(method, args),
    })
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let added = control
        .run(
            "bot1",
            "momo_item",
            json!({"action":"add","title":"Private task"}),
            None,
        )
        .await;
    assert!(!added.is_error, "{}", added.text);
    let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
    world["parents"] = json!({"send1":{"callerTabId":"bot1"}});
    world["tabs"][2]["worktree"] = worktree("omp/agent/a");
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();

    let item = control
        .items()
        .find(&board, "#1")
        .unwrap()
        .unwrap()
        .id
        .clone();
    let direct = [
        ("momo_sessions", json!({"mine":true})),
        ("momo_item", json!({"action":"show","item":"#1"})),
        ("momo_compare", json!({"sessions":["send1"]})),
        ("momo_merge", json!({"session":"send1"})),
        (
            "momo_session_open",
            json!({"item":item,"worktree":false,"message":"Continue."}),
        ),
    ];
    let requests = plan.map_or_else(|| direct.to_vec(), |args| vec![("momo_ptc", args)]);
    asked.lock().unwrap().clear();
    let mut replies = Vec::new();
    for (tool, args) in requests {
        let out = control
            .run("bot1", tool, args, Some(coordinator_call()))
            .await;
        assert!(!out.is_error, "{tool}: {}", out.text);
        replies.push(out.text);
    }
    *receiver.lock().unwrap() = None;

    // Both paths must dispatch the same resolved arguments. Only the two
    // independent reads may arrive in either order.
    let events = asked.lock().unwrap();
    let mut dispatched: Vec<_> = events
        .iter()
        .filter(|(method, _)| method == "args.parse")
        .map(|(_, req)| (req["tool"].as_str().unwrap(), req["args"].clone()))
        .collect();
    if dispatched.first() == Some(&direct[1]) {
        dispatched.swap(0, 1);
    }
    assert_eq!(dispatched, direct);
    let calls: Vec<_> = events
        .iter()
        .filter(|(method, _)| matches!(method.as_str(), "mergeBranch" | "spawn"))
        .map(|(m, _)| m.clone())
        .collect();
    assert_eq!(calls, ["mergeBranch", "spawn"]);

    let store = control.items();
    let assigned = store
        .find(&board, "#1")
        .unwrap()
        .unwrap()
        .work
        .as_ref()
        .unwrap();
    assert_eq!(assigned.accepted_tab.as_deref(), Some("work1"));
    assert_eq!(assigned.session.as_deref(), Some("/s/work.jsonl"));
    drop(store);
    (control, world, replies)
}

fn coordinator_plan() -> Value {
    json!({
        "request_id":"land-and-open",
        "steps":[
            {"id":"workers","tool":"momo_sessions","args":{"mine":true},"group":"look"},
            {"id":"task","tool":"momo_item","args":{"action":"show","item":"#1"},"group":"look"},
            {"id":"compare","tool":"momo_compare","args":{"sessions":{"$from":"workers/ids"}},
                "when":{"at":"task/status","eq":"planned"}},
            {"id":"land","tool":"momo_merge","args":{"session":{"$from":"compare/sessions/0/id"}},
                "when":{"in":"workers/ids","value":{"$from":"compare/ids/0"}}},
            {"id":"next","tool":"momo_session_open","args":{"item":{"$from":"task/id"},"worktree":false,"message":"Continue."},
                "when":{"at":"land/status","eq":"merged"}}
        ],
        "select":["task/worker","compare/mergeReady","compare/sessions/0/mergeable","compare/sessions/0/mergeReady",
            "land/status","land/sha","next/status","next/session","next/tabId"]
    })
}

#[tokio::test]
async fn ptc_coordinator_collects_merges_and_opens_the_next_managed_worker() {
    let root = Scratch::new();
    let (control, mut world, replies) = coordinator_calls(&root, Some(coordinator_plan())).await;
    let result: Value = serde_json::from_str(&replies[0]).unwrap();
    assert_eq!(result["ops"].as_array().unwrap().len(), 5);
    assert!(
        result["ops"]
            .as_array()
            .unwrap()
            .iter()
            .all(|op| op["status"] == "succeeded"),
        "{result}"
    );
    assert_eq!(result["status"], "ok");
    assert_eq!(result["truncated"], false);
    assert_eq!(result["retryable"], json!([]));
    assert_eq!(result["ops"][3]["effect"], "merged");
    assert_eq!(result["ops"][3]["sha"], "abcd123");
    assert_eq!(result["ops"][4]["effect"], "opened");
    assert_eq!(result["completedWrites"], json!(["land", "next"]));
    assert_eq!(
        result["selected"],
        json!({"task/worker":null, "compare/mergeReady":true,"compare/sessions/0/mergeable":true,
            "compare/sessions/0/mergeReady":true,"land/status":"merged","land/sha":"abcd123",
            "next/status":"opened","next/session":"work1","next/tabId":"work1"})
    );
    assert!(!result.to_string().contains("Private task"));
    // The board's v1 list omits work credentials. Both reads should project the
    // same live worker and stop naming it as soon as it becomes hidden.
    for (version, expected) in [(2, json!("work1")), (3, Value::Null)] {
        world["tabs"][3]["hidden"] = json!(expected.is_null());
        crate::ports::apply_state(control.host.port(), version, &world.to_string()).unwrap();
        let (read, error) = run_ptc(&control, "bot1", json!({
            "steps":[
                {"id":"one","tool":"momo_item","args":{"action":"show","item":"#1"},"group":"read"},
                {"id":"all","tool":"momo_item","args":{"action":"list"},"group":"read"}
            ],
            "select":["one/worker","all/items/0/worker"]
        })).await;
        assert!(!error, "{read}");
        assert_eq!(
            read["selected"],
            json!({"one/worker":expected, "all/items/0/worker":expected})
        );
    }
}

#[tokio::test]
async fn ptc_coordinator_reduces_model_calls_and_response_bytes() {
    let mut plan = coordinator_plan();
    plan["select"] = json!(["land/sha", "next/session"]);
    let (_, _, before) = coordinator_calls(&Scratch::new(), None).await;
    let (_, _, after) = coordinator_calls(&Scratch::new(), Some(plan)).await;
    assert_eq!((before.len(), after.len()), (5, 1));
    let result: Value = serde_json::from_str(&after[0]).unwrap();
    assert_eq!(
        result["selected"],
        json!({"land/sha":"abcd123","next/session":"work1"})
    );
    assert_eq!(result["truncated"], false);
    // Count the entire UTF-8 tool text, including all PTC receipts. The fixture's
    // timestamps and generated item ids have fixed widths. The direct item open's
    // receipt names its worker's tab (`(open as work1)`).
    let bytes = |replies: &[String]| replies.iter().map(String::len).sum::<usize>();
    let (direct, batched) = (bytes(&before), bytes(&after));
    let saved = |a: usize, b: usize| 100.0 * (1.0 - b as f64 / a as f64);
    eprintln!(
        "model calls {} -> {} ({:.0}% fewer), response bytes {direct} -> {batched} ({:.2}% fewer)",
        before.len(),
        after.len(),
        saved(before.len(), after.len()),
        saved(direct, batched)
    );
    assert_eq!((direct, batched), (849, 380));
}

#[tokio::test]
async fn ptc_decline_and_post_merge_hook_failure_each_block_the_next_write() {
    for approved in [false, true] {
        let (control, asked) = rig(
            family(),
            Caps::default(),
            main_of(move |method, _| match method {
                "confirm" => Some(json!(approved)),
                "mergeBranch" => Some(json!({"merged":true,"sha":"abc1234","postMerge":{
                    "script":".momo/worktree-post-merge","ok":false,"exitCode":3,"timedOut":false,
                    "durationMs":12,"logPath":"/l","outputTail":"failed"
                }})),
                _ => None,
            }),
        );
        let (result, error) = run_ptc(
            &control,
            "main0001",
            json!({"steps":[
                {"id":"first","tool":"momo_merge","args":{"session":"alpha001"}},
                {"id":"second","tool":"momo_merge","args":{"session":"beta0002"}}
            ]}),
        )
        .await;
        assert!(error, "{result}");
        assert_eq!(
            result["ops"][0]["status"],
            if approved {
                "committed_with_warning"
            } else {
                "declined"
            },
            "{result}"
        );
        assert_eq!(
            result["selected"]["first"]["status"],
            result["ops"][0]["status"]
        );
        assert_eq!(result["ops"][1]["status"], "skipped", "{result}");
        assert_eq!(
            result["completedWrites"],
            if approved {
                json!(["first"])
            } else {
                json!([])
            }
        );
        let asked = asked.lock().unwrap();
        assert_eq!(asked.iter().filter(|(m, _)| m == "confirm").count(), 1);
        assert_eq!(
            asked.iter().filter(|(m, _)| m == "mergeBranch").count(),
            usize::from(approved)
        );
    }
}

#[tokio::test]
async fn ptc_approval_does_not_authorize_a_hidden_target_or_a_replacement_generation() {
    for hide in [true, false] {
        let root = Scratch::new();
        let receiver = Arc::new(Mutex::new(std::sync::Weak::new()));
        let saved = receiver.clone();
        let (control, asked, board) =
            ada(&root, Mails::default(), move |method, args| match method {
                "branchFacts" => Some(facts(&branch_of(args), 0)),
                "confirm" => {
                    let control = AgentControl(saved.lock().unwrap().upgrade().unwrap());
                    let bot = control.bot_named("Ada").unwrap();
                    if hide {
                        let mut changed = bot_world(&bot.folder);
                        changed["tabs"][2]["hidden"] = json!(true);
                        changed["tabs"][2]["worktree"] = worktree("omp/agent/a");
                        crate::ports::apply_state(control.host.port(), 2, &changed.to_string())
                            .unwrap();
                    } else {
                        let mut items = control.items();
                        let current = items.find(&bot.id, "#1").unwrap().unwrap();
                        let id = current.id.clone();
                        let mut next = current.work.clone().unwrap();
                        next.generation += 1;
                        items.commit_work(&id, next).unwrap();
                    }
                    Some(json!(true))
                }
                _ => None,
            })
            .await;
        *receiver.lock().unwrap() = Arc::downgrade(&control.0);
        let added = control
            .run(
                "bot1",
                "momo_item",
                json!({"action":"add","title":"Work"}),
                None,
            )
            .await;
        assert!(!added.is_error, "{}", added.text);
        let id = control
            .items()
            .find(&board, "#1")
            .unwrap()
            .unwrap()
            .id
            .clone();
        let work = serde_json::from_value(json!({"generation":1,"requestedBy":"/s/bot.jsonl",
            "effectKey":"initial","acceptedTab":"work1","session":"/s/work.jsonl"}))
        .unwrap();
        control.items().commit_work(&id, work).unwrap();
        let mut state = bot_world(&control.bot_named("Ada").unwrap().folder);
        state["manageEnabled"] = json!(false);
        state["tabs"][2]["worktree"] = worktree("omp/agent/a");
        crate::ports::apply_state(control.host.port(), 1, &state.to_string()).unwrap();
        let (result, error) = run_ptc(
            &control,
            "work1",
            json!({"steps":[
            {"id":"see","tool":"momo_sessions","args":{"query":"Sender"}},
            {"id":"merge","tool":"momo_merge","args":{"session":{"$from":"see/ids/0"}}}
        ],"select":["see/ids"]}),
        )
        .await;
        assert!(error, "{result}");
        assert!(!result.to_string().contains("send1"), "{result}");
        let asked = asked.lock().unwrap();
        assert!(asked.iter().any(|(m, _)| m == "confirm"), "{result}");
        assert!(!asked.iter().any(|(m, _)| m == "mergeBranch"));
    }
}

#[tokio::test]
async fn ptc_compare_only_projects_known_winners_from_a_complete_json_reply() {
    for (reply, expected) in [
        (r#"{"ranking":[],"winner":"alpha001"}"#, json!("alpha001")),
        (r#"{"ranking":[],"winner":"elsewhere"}"#, Value::Null),
        (r#"Use {"ranking":[],"winner":"alpha001"} now"#, Value::Null),
    ] {
        let (ctl, _) = rig(
            family(),
            Caps::default(),
            main_of(move |_, args| {
                (args["command"]["type"] == "agent_control_judge")
                    .then(|| json!({"success":true,"data":{"text":reply}}))
            }),
        );
        let (out, error) = run_ptc(
            &ctl,
            "main0001",
            json!({
                "steps":[{"id":"rank","tool":"momo_compare","args":{"criteria":["ready"]}}],
                "select":["rank/winner"]
            }),
        )
        .await;
        assert!(!error, "{out}");
        assert_eq!(out["selected"], json!({"rank/winner":expected}));
    }
}

#[tokio::test]
async fn ptc_keeps_a_merge_receipt_when_a_later_step_fails() {
    let (ctl, asked) = rig(
        family(),
        Caps::default(),
        main_of(|method, _| {
            (method == "mergeBranch").then(|| json!({"merged":true,"sha":"abc1234"}))
        }),
    );
    let (out, error) = run_ptc(
        &ctl,
        "main0001",
        json!({
            "steps":[
                {"id":"land", "tool":"momo_merge", "args":{"session":"alpha001"}},
                {"id":"bad", "tool":"momo_merge", "args":{"session":"main0001"}}
            ],
            "select":["land/sha"]
        }),
    )
    .await;
    assert!(error, "{out}");
    assert_eq!(out["completedWrites"], json!(["land"]));
    assert_eq!(out["status"], "partial");
    assert_eq!(out["truncated"], false);
    assert_eq!(out["retryable"], json!([]));
    assert_eq!(out["ops"][0]["effect"], "merged");
    assert_eq!(out["ops"][0]["sha"], "abc1234");
    assert_eq!(out["selected"]["land/sha"], "abc1234");
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "mergeBranch")
            .count(),
        1
    );
}

#[tokio::test]
async fn ptc_only_retries_the_item_blocked_after_a_successful_merge() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Mails::default(), |method, args| match method {
        "branchFacts" => Some(facts(&branch_of(args), 0)),
        "mergeBranch" => Some(json!({"merged":true,"sha":"abc1234"})),
        _ => None,
    })
    .await;
    let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
    world["tabs"][2]["worktree"] = worktree("omp/agent/a");
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    for item in [
        json!({"action":"add","title":"First"}),
        json!({"action":"add","title":"Second","after":"#1"}),
    ] {
        let added = control.run("bot1", "momo_item", item, None).await;
        assert!(!added.is_error, "{}", added.text);
    }
    let (out, error) = run_ptc(&control, "bot1", json!({
        "steps":[
            {"id":"land","tool":"momo_merge","args":{"session":"send1"}},
            {"id":"next","tool":"momo_session_open","args":{"item":"#2","worktree":false,"message":"Continue."},
                "when":{"at":"land/status","eq":"merged"}}
        ],
        "select":["land/status","land/sha","next/status","next/tabId"]
    })).await;
    assert!(error, "{out}");
    assert_eq!(out["status"], "partial", "{out}");
    assert_eq!(out["completedWrites"], json!(["land"]));
    assert_eq!(out["ops"][0]["effect"], "merged");
    assert_eq!(out["ops"][0]["sha"], "abc1234");
    assert_eq!(out["ops"][1]["code"], "item_blocked", "{out}");
    assert_eq!(out["retryable"], json!(["next"]));
    assert_eq!(
        out["selected"],
        json!({"land/status":"merged","land/sha":"abc1234","next/status":"failed","next/tabId":null})
    );
    let asked = asked.lock().unwrap();
    assert_eq!(asked.iter().filter(|(m, _)| m == "mergeBranch").count(), 1);
    assert!(!asked.iter().any(|(m, _)| m == "spawn"));
}

#[tokio::test]
async fn ptc_compare_counts_only_checks_for_the_current_assignment() {
    for (old_exit, command, ready) in [
        (0, "cat src/App.test.tsx", false),
        (1, "momo check -- cargo test", true),
    ] {
        let page = json!({"success":true,"data":{"messages":[
            {"role":"bashExecution","command":"cargo test old","exitCode":old_exit},
            {"role":"user","content":"next assignment"},
            {"role":"bashExecution","command":command,"exitCode":0},
            {"role":"user","synthetic":true,"content":"reminder"},
            {"role":"bashExecution","command":"rg 'cargo test' src","exitCode":old_exit}
        ],"totalMessages":5}});
        let (ctl, _) = rig(
            family(),
            Caps::default(),
            main_of(move |method, args| {
                (method == "command" && args["command"]["type"] == "get_transcript_page")
                    .then(|| page.clone())
            }),
        );
        let (out, error) = run_ptc(
            &ctl,
            "main0001",
            json!({
                "steps":[{"id":"compare","tool":"momo_compare","args":{"sessions":["alpha001"]}}],
                "select":["compare/mergeReady","compare/sessions/0/checksPassed","compare/sessions/0/mergeReady"]
            }),
        )
        .await;
        assert!(!error, "{out}");
        assert_eq!(
            out["selected"],
            json!({"compare/mergeReady":ready,"compare/sessions/0/checksPassed":ready,
                "compare/sessions/0/mergeReady":ready}),
            "{command}"
        );
        ctl.host.port().close();
    }
}

#[tokio::test]
async fn ptc_merge_readiness_needs_a_clean_prediction_checked_branch_and_settled_session() {
    for missing in ["checks", "pass", "prediction", "settled", "clean"] {
        let (ctl, _) = rig(
            family(),
            Caps::default(),
            main_of(
                move |method, args| match (method, args["command"]["type"].as_str()) {
                    ("command", Some("get_transcript_page")) if missing != "checks" => {
                        Some(check_page(u32::from(missing == "pass")))
                    }
                    ("command", Some("get_state")) if missing == "settled" => {
                        Some(json!({"success":true,"data":{"isStreaming":false,"isSettled":false}}))
                    }
                    ("branchEvidence", _) if missing == "prediction" => Some(
                        json!({"diff":"","diffOmitted":0,"merge":{"kind":"unknown","reason":"unavailable"}}),
                    ),
                    ("branchFacts", _) if missing == "clean" => Some(facts(&branch_of(args), 1)),
                    _ => None,
                },
            ),
        );
        let (out, error) = run_ptc(
            &ctl,
            "main0001",
            json!({
                "steps":[{"id":"compare","tool":"momo_compare","args":{"sessions":["alpha001"]}}],
                "select":["compare/mergeReady","compare/sessions/0/mergeReady"]
            }),
        )
        .await;
        assert!(!error, "{missing} {out}");
        assert_eq!(
            out["selected"],
            json!({"compare/mergeReady":false,"compare/sessions/0/mergeReady":false}),
            "{missing}"
        );
    }
}

#[tokio::test]
async fn ptc_stop_distinguishes_a_refusal_from_a_completed_stop() {
    for approved in [true, false] {
        let mut world = family();
        world["parents"] = json!({});
        let (ctl, _) = rig(
            world,
            Caps::default(),
            main_of(move |method, _| (method == "confirm").then(|| json!(approved))),
        );
        let (out, error) = run_ptc(
            &ctl,
            "main0001",
            json!({
                "steps":[{"id":"stop","tool":"momo_session_stop","args":{"session":"alpha001"}}],
                "select":["stop/status"]
            }),
        )
        .await;
        assert_eq!(error, !approved, "{out}");
        assert_eq!(
            out["selected"]["stop/status"],
            if approved { "stopped" } else { "refused" },
            "{out}"
        );
    }
}

/// Whether the calling test runs in a process of its own (`mark` in its environment); otherwise it ran there now and
/// passed. A full process-wide queue would also hold unrelated tests' opens.
fn isolated(mark: &str) -> bool {
    if std::env::var_os(mark).is_some() {
        return true;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env(mark, "1")
        .output()
        .unwrap();
    assert!(child.status.success(), "{child:?}");
    false
}

#[tokio::test(start_paused = true)]
async fn ptc_queued_open_keeps_its_authority_after_the_synchronous_deadline() {
    use crate::agentctl::service::sessions::queue::{host_budget, kick, set_test_budget};
    use std::time::Duration;

    if !isolated("MOMO_TEST_PTC_QUEUE") {
        return;
    }
    for change in ["session", "lease", "none"] {
        let mut world = family();
        world["tabs"][0]["laneTab"] = json!("lane");
        let epoch = Arc::new(crate::control::session::Epoch::new(1));
        let (control, asked) = rig(
            world.clone(),
            Caps::default(),
            main_of(|method, _| match method {
                "spawn" => Some(json!({"tabId":"alpha001"})),
                "command" => Some(json!({"success":true})),
                "mail" => Some(json!(true)),
                _ => None,
            }),
        );
        let mut full = host_budget();
        full.active = full.code;
        set_test_budget(Some(full));
        let plan = json!({
            "timeout_ms":100,
            "steps":[{"id":"next","tool":"momo_session_open","args":{"message":"queued work"}}],
            "select":["next/status"]
        });
        let (out, error) = crate::control::desktop::tests::with_ptc_lease(
            &control.host.state().tabs[0],
            &epoch,
            run_ptc(&control, "main0001", plan),
        )
        .await;
        assert!(!error, "{out}");
        assert_eq!(out["selected"]["next/status"], "queued", "{out}");
        tokio::time::advance(Duration::from_secs(120)).await;
        if change == "lease" {
            epoch.send_replace(2);
        } else if change == "session" {
            world["tabs"][0]["sessionPath"] = json!("/s/replaced.jsonl");
            crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
        }
        let count = |name: &str| {
            asked
                .lock()
                .unwrap()
                .iter()
                .filter(|(m, _)| m == name)
                .count()
        };
        assert_eq!(count("spawn"), 0);
        set_test_budget(None);
        kick();
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(
            count("spawn"),
            usize::from(change == "none"),
            "change={change}"
        );
        assert_eq!(
            count("mail"),
            // Never alert a replacement conversation. The original chat can
            // still hear that its expired lease prevented the queued open.
            usize::from(change != "session"),
            "change={change}"
        );
        control.host.port().close();
    }
}

#[tokio::test]
async fn ptc_deleting_a_listed_session_preserves_its_receipt_but_never_overrides_hidden() {
    use std::sync::atomic::AtomicBool;
    for paired in [false, true] {
        let mut world = family();
        let (id, path) = if paired {
            world["tabs"][1]["device"] = json!("peer");
            world["devices"] = json!([{"id":"peer","name":"Peer","state":"online"}]);
            ("alpha001", "/s/a.jsonl")
        } else {
            ("kid22222", "/s/kid22222.jsonl")
        };
        let deleted = Arc::new(AtomicBool::new(false));
        let hidden = Arc::new(AtomicBool::new(false));
        let (gone, private) = (deleted.clone(), hidden.clone());
        let (control, asked) = rig(
            world.clone(),
            Caps::default(),
            main_of(move |method, _| match method {
                "stored" => {
                    let hidden = private.load(Ordering::SeqCst);
                    Some(if gone.load(Ordering::SeqCst) && !hidden {
                        json!([])
                    } else {
                        json!([{"id":id,"path":path,"hidden":hidden}])
                    })
                }
                "deleteStored" | "deleteSession" => {
                    gone.store(true, Ordering::SeqCst);
                    Some(Value::Null)
                }
                _ => None,
            }),
        );
        let mut list = json!({"scope":"stored"});
        if paired {
            list["device"] = json!("peer");
        }
        let read = json!({
            "request_id":"list-saved",
            "steps":[{"id":"saved","tool":"momo_sessions","args":list}],
            "select":["saved/ids"]
        });
        let before = run_ptc(&control, "main0001", read.clone()).await;
        assert!(!before.1, "{before:?}");
        let plan = json!({
            "request_id":"delete-saved",
            "steps":[
                {"id":"saved","tool":"momo_sessions","args":list},
                {"id":"remove","tool":"momo_session_stop","args":{"session":{"$from":"saved/ids/0"},"delete":true}}
            ],
            "select":["saved/ids","remove/status"]
        });
        let (out, error) = run_ptc(&control, "main0001", plan.clone()).await;
        assert!(deleted.load(Ordering::SeqCst), "{out}");
        assert!(!error, "{out}");
        assert_eq!(out["status"], "ok");
        assert_eq!(
            out["selected"],
            json!({"saved/ids":[id],"remove/status":"deleted"})
        );
        assert_eq!(out["completedWrites"], json!(["remove"]));
        assert_eq!(
            run_ptc(&control, "main0001", plan.clone()).await,
            (out, false)
        );
        // The earlier read had no delete of its own. A tombstone for a different
        // device cannot vouch for the missing row. A matching one can.
        for (version, device) in [(1, Some("other")), (2, paired.then_some("peer"))] {
            world["deleted"] = json!({"byPath":[{"path":path,"device":device,"at":1}]});
            crate::ports::apply_state(control.host.port(), version, &world.to_string()).unwrap();
            let replay = run_ptc(&control, "main0001", read.clone()).await;
            if version == 1 {
                assert!(replay.1, "{replay:?}");
                assert_eq!(replay.0["code"], "hidden");
            } else {
                assert_eq!(replay, before);
            }
        }
        hidden.store(true, Ordering::SeqCst);
        let (redacted, error) = run_ptc(&control, "main0001", plan).await;
        assert!(error, "{redacted}");
        assert_eq!(redacted["code"], "hidden");
        assert_eq!(redacted["selected"], json!({}));
        let delete = if paired {
            "deleteSession"
        } else {
            "deleteStored"
        };
        assert_eq!(
            asked
                .lock()
                .unwrap()
                .iter()
                .filter(|(m, _)| m == delete)
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn ptc_compare_rechecks_the_paired_host_after_collecting_evidence_before_judging() {
    use std::sync::atomic::AtomicBool;
    let mut world = family();
    world["tabs"][1]["device"] = json!("peer");
    world["devices"] = json!([{"id":"peer","name":"Peer","state":"online"}]);
    let collected = Arc::new(AtomicBool::new(false));
    let hidden = collected.clone();
    let (control, asked) = rig(
        world,
        Caps::default(),
        main_of(move |method, args| match method {
            "stored" => Some(
                json!([{"id":"alpha001","path":"/s/a.jsonl","device":"peer","hidden":hidden.load(Ordering::SeqCst)}]),
            ),
            "command" if args["command"]["type"] == "get_transcript_page" => {
                hidden.store(true, Ordering::SeqCst);
                Some(check_page(0))
            }
            _ => None,
        }),
    );
    let (out, error) = run_ptc(&control, "main0001", json!({
        "steps":[{"id":"compare","tool":"momo_compare","args":{"sessions":["alpha001"],"criteria":["ready"]}}]
    })).await;
    assert!(collected.load(Ordering::SeqCst), "{out}");
    assert!(error, "{out}");
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(_, args)| args["command"]["type"] == "agent_control_judge"),
        "{out}"
    );
}

#[tokio::test]
async fn decision_trace_read_is_local_bounded_and_does_not_start_collection() {
    use crate::agentctl::trace::{Decision, PrefixHash};

    let (control, _) = rig(json!({}), Caps::default(), |_, _| {
        panic!("unexpected host call")
    });
    for action in ["decisionTrace", "startDecisionTrace"] {
        let request = json!({"action":action});
        assert!(
            control
                .bots_from(request.clone(), "peer", "Peer", None)
                .await
                .is_err()
        );
        assert!(control.bots_command(request).await.is_err());
    }
    assert_eq!(
        control.decision_trace_snapshot(0),
        json!({"enabled":false,"records":[]})
    );
    control.trace_decision(|| panic!("read must not activate the producer"));
    control.enable_decision_trace();
    for _ in 0..256 {
        control.trace_decision(|| Decision::Memory { distilled: false });
    }
    let hash = PrefixHash::of(b"synthetic-private-marker");
    control.trace_decision(|| Decision::CachePrefix { hash: hash.clone() });
    let snapshot = control.decision_trace_snapshot(0);
    assert_eq!(snapshot["records"].as_array().unwrap().len(), 256);
    assert_eq!(snapshot["records"][0]["sequence"], 2);
    let last = control.decision_trace_snapshot(256);
    assert_eq!(
        last,
        json!({"enabled":true,"records":[{"sequence":257,"event":"cachePrefix","hash":hash}]})
    );
    assert_eq!(control.decision_trace_since(0).len(), 256);
}

#[tokio::test]
async fn messenger_routine_reply_requires_the_owners_exact_one_time_confirmation() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Mails::default(), |method, _| match method {
        "schedules.command" => {
            let mut schedule = scheduled("s", "Ada inbox", json!({"kind":"event","event":{"source":"linear","account":"linear-a","handle":"ada","from":["me"]}}));
            schedule["wakeSession"] = "/s/bot.jsonl".into();
            Some(json!({"schedules":[schedule],"runs":[{"id":"r","trigger":"event","scheduleId":"s","asked":["linear:linear-a/i1"]}]}))
        }
        "confirm" => Some(json!(false)),
        "connectorCredential" => Some(Value::Null),
        _ => None,
    }).await;
    let outcome = control
        .run(
            "bot1",
            "momo_bot",
            json!({"action":"reply","to":"linear:linear-a/i1","text":"Hi\nAda"}),
            None,
        )
        .await;
    assert!(outcome.is_error, "{}", outcome.text);
    let calls = asked.lock().unwrap();
    let (_, args) = calls
        .iter()
        .find(|(method, _)| method == "confirm")
        .expect("the owner must see the post");
    assert_eq!(args["callerTabId"], "bot1");
    let card: Value = serde_json::from_str(args["message"].as_str().unwrap()).unwrap();
    assert_eq!(card["kind"], "routineReply");
    assert_eq!(card["routine"], "Ada inbox");
    assert_eq!(card["recipient"], "linear:linear-a/i1");
    assert_eq!(card["scope"], "once");
    assert!(
        card["body"]
            .as_str()
            .unwrap()
            .starts_with("Hi\nAda\n\n— Ada, ")
    );
    assert!(
        !calls
            .iter()
            .any(|(method, _)| method == "connectorCredential")
    );
}

#[tokio::test]
async fn messenger_routine_binds_the_ask_to_its_chat_and_rechecks_after_approval() {
    use crate::agentctl::journal::connector_replies::{Begun, ReplyReceipts};
    const TO: &str = "telegram:telegram-0123456789abcdef/42/0/123";
    let root = Scratch::new();
    let paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let state = paused.clone();
    let (control, asked, id) = ada(&root, Mails::default(), move |method, _| match method {
        "schedules.command" => {
            let mut schedule = scheduled("s", "Ada inbox", json!({"kind":"event","event":{
                "source":"telegram","account":"telegram-0123456789abcdef","from":["42"]}}));
            schedule["wakeSession"] = "/s/bot.jsonl".into();
            Some(json!({"schedules":[schedule],"paused":state.load(Ordering::SeqCst),
                "threads":{"s":[{"session":"/s/sender.jsonl","key":"telegram-0123456789abcdef:42:0"}]},
                "runs":[{"id":"r","trigger":"event","scheduleId":"s","asked":[TO]}]}))
        }
        "confirm" => {
            state.store(true, Ordering::SeqCst);
            Some(json!(true))
        }
        _ => None,
    }).await;
    control
        .bots()
        .change(&id, |bot| bot.sessions.push("/s/sender.jsonl".into()));
    let send = |tab, text| {
        control.run(
            tab,
            "momo_bot",
            json!({"action":"reply","to":TO,"text":text}),
            None,
        )
    };
    let other = send("bot1", "test").await;
    assert!(
        other.is_error && other.text.contains("conversation"),
        "{}",
        other.text
    );
    let key = ReplyReceipts::key(&id, TO, "sent");
    {
        let mut receipts = control.replies.lock().unwrap();
        assert_eq!(receipts.begin(&key, TO), Ok(Begun::Fresh));
        receipts.posted(&key).unwrap();
    }
    let duplicate = send("send1", "sent").await;
    assert!(
        !duplicate.is_error && duplicate.text.contains("Already posted"),
        "{}",
        duplicate.text
    );
    let changed = send("send1", "new").await;
    assert!(
        changed.is_error && changed.text.contains("paused"),
        "{}",
        changed.text
    );
    assert!(paused.load(Ordering::SeqCst));
    let calls = asked.lock().unwrap();
    assert_eq!(calls.iter().filter(|(m, _)| m == "confirm").count(), 1);
    assert!(!calls.iter().any(|(m, _)| m == "connectorCredential"));
    let key = ReplyReceipts::key(&id, TO, "new");
    assert_eq!(control.replies.lock().unwrap().status(&key), Begun::Fresh);
}
