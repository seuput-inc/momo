use super::*;
use crate::git::{repo_at, sh};
use crate::ports::apply_answer;
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::test(start_paused = true)]
async fn settle_expiry_at_the_journal_prevents_a_late_push() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("work");
    let remote = dir.path().join("remote.git");
    repo_at(&root);
    sh(&root, &["init", "--bare", "-q", remote.to_str().unwrap()]);
    sh(
        &root,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    let sha = sh(&root, &["rev-parse", "HEAD"]);
    let root = root.to_str().unwrap().to_owned();

    let (writer, reader) = tokio::io::duplex(65536);
    let (frames, written) = crate::wire::spawn_writer(writer);
    let mut lines = BufReader::new(reader).lines();
    let id = 985_301;
    let bound = Duration::from_millis(300);
    let params = json!({"port":id,"state":null,"tuning":{"stepMaxMs":300},"contracts":{
        "bridge":{"arm":"arm","status":"status","configure":"configure","note":"note",
            "dismiss":"dismiss","setState":"setState","shipAction":"shipAction","markReverted":"markReverted",
            "takeShipRequests":"takeShipRequests","cycleAmend":"cycleAmend","disarm":"disarm","guide":"guide"},
        "objective":"","guideFile":"","guideCommitMaxBytes":0,"childTag":"","defaultShipPolicy":{},"noLimits":{},"presets":{}
    }});
    open(Call {
        params: serde_json::value::to_raw_value(&params).unwrap(),
        events: crate::server::test_events(&frames),
        scope: crate::server::Scope::detached(),
        bin: None,
    })
    .await
    .unwrap();
    let co = instance(id).unwrap();
    let run = co.new_run(
        "ap",
        RunState::begin(crate::autopilot::start::NewRun {
            run: "test".into(),
            root: root.clone(),
            checkout_root: root,
            branch: "main".into(),
            base_branch: "main".into(),
            target: None,
            land_to: None,
            settings: Settings(json!({})),
            release_procedure: None,
            release_blocked: None,
        }),
    );
    run.ship.enqueue(
        &serde_json::from_value(json!({"kind":"push"})).unwrap(),
        "push".into(),
        0,
    );
    let runner = crate::git::run::test_support::runner();
    let git = json!({"bin":runner.bin,"args":runner.args,"env":runner.env,
        "timeoutMs":runner.timeout_ms,"maxBytes":runner.max_bytes});

    // A live blocking task inhibits Tokio's idle-time advance while real git is running.
    let (unfreeze, frozen) = oneshot::channel::<()>();
    let clock_guard = tokio::task::spawn_blocking(move || frozen.blocking_recv());
    let start = tokio::time::Instant::now();
    co.frame("ap", &json!({"type":"autopilot_settled","reason":"user"}));
    let journal = loop {
        let line = lines.next_line().await.unwrap().expect("main port closed");
        let frame: Value = serde_json::from_str(&line).unwrap();
        let event = &frame["data"];
        assert!(
            run.lock().stalls.is_empty(),
            "settle expired before journal"
        );
        let item = &run.ship.queue()[0];
        assert_ne!(
            item.state, "failed",
            "pre-journal failure: {:?}",
            item.detail
        );
        let Some(ask) = event["ask"].as_u64() else {
            continue;
        };
        let args = &event["args"];
        match event["method"].as_str() {
            Some("bridge") if args["method"] == "shipAction" => {
                assert_eq!(args["params"]["sha"], sha.trim());
                break ask;
            }
            Some("bridge") => apply_answer(&co.port, ask, Ok(r#"{"success":true}"#)),
            Some("gitRunner") => apply_answer(&co.port, ask, Ok(&git.to_string())),
            other => panic!("unexpected request before journal: {other:?}"),
        }
    };
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert_eq!(run.ship.queue()[0].state, "running");
    tokio::time::advance(bound).await;
    run.steps.idle().await;
    assert_eq!(run.lock().stalls[0].step, "settle");
    assert_eq!(run.ship.queue()[0].state, "failed");

    apply_answer(&co.port, journal, Ok(r#"{"success":true}"#));
    run.ship.wait_for_drain().await;
    assert!(
        sh(&remote, &["for-each-ref", "refs/heads"]).is_empty(),
        "late journal reply pushed to the remote"
    );
    co.port.close();
    drop(frames);
    written.await.unwrap().unwrap();
    drop(unfreeze);
    let _ = clock_guard.await.unwrap();
}

pub(crate) async fn open_test_coordinator(
    id: u64,
) -> (
    Arc<Coordinator>,
    tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
    mpsc::UnboundedSender<crate::wire::Frame>,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (writer, reader) = tokio::io::duplex(262_144);
    let (frames, written) = crate::wire::spawn_writer(writer);
    let lines = BufReader::new(reader).lines();
    let params = json!({
        "port": id,
        "state": null,
        "tuning": { "stepMaxMs": 5_000, "repoRecheckMs": 10 },
        "contracts": {
            "bridge": {
                "arm": "modes.autopilot_arm",
                "status": "modes.autopilot_status",
                "configure": "modes.autopilot_configure",
                "note": "modes.autopilot_note",
                "dismiss": "modes.autopilot_dismiss",
                "setState": "modes.autopilot_set_state",
                "shipAction": "modes.autopilot_ship_action",
                "markReverted": "modes.autopilot_mark_reverted",
                "takeShipRequests": "modes.autopilot_take_ship_requests",
                "cycleAmend": "modes.autopilot_cycle_amend",
                "disarm": "modes.autopilot_disarm",
                "guide": "modes.autopilot_guide"
            },
            "objective": "Autopilot: run one cycle per turn.",
            "guideFile": "AUTOPILOT.md",
            "guideCommitMaxBytes": 262_144,
            "childTag": "autopilot-child",
            "defaultShipPolicy": {
                "autoPush": false,
                "autoRelease": { "on": false, "cadence": { "kind": "agent" } },
                "remote": "origin"
            },
            "noLimits": { "tokens": null, "minutes": null, "cycles": null, "usd": null },
            "presets": {
                "local": {
                    "autoPush": false,
                    "autoRelease": { "on": false, "cadence": { "kind": "agent" } },
                    "remote": "origin"
                },
                "push": {
                    "autoPush": true,
                    "autoRelease": { "on": false, "cadence": { "kind": "agent" } },
                    "remote": "origin"
                },
                "release": {
                    "autoPush": true,
                    "autoRelease": { "on": true, "cadence": { "kind": "agent" } },
                    "remote": "origin"
                }
            }
        }
    });
    open(Call {
        params: serde_json::value::to_raw_value(&params).unwrap(),
        events: crate::server::test_events(&frames),
        scope: crate::server::Scope::detached(),
        bin: None,
    })
    .await
    .unwrap();
    (instance(id).unwrap(), lines, frames, written)
}

pub(crate) fn test_git_runner_json() -> String {
    let runner = crate::git::run::test_support::runner();
    json!({
        "bin": runner.bin,
        "args": runner.args,
        "env": runner.env,
        "timeoutMs": runner.timeout_ms,
        "maxBytes": runner.max_bytes
    })
    .to_string()
}

#[tokio::test]
async fn start_rolls_back_worktree_branch_and_tab_when_arm_fails() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let wt_dir = dir.path().join("wt-ap");
    repo_at(&repo);
    let repo_str = repo.to_str().unwrap().to_owned();
    let wt_str = wt_dir.to_str().unwrap().to_owned();
    let git_json = test_git_runner_json();

    let (co, mut lines, frames, written) = open_test_coordinator(985_302).await;
    let params = CommandParams {
        call: 1,
        tab: "src-tab".into(),
        command: json!({ "type": "set_autopilot", "action": "start", "preset": "local" }),
        source: Source {
            device: false,
            cwd: repo_str.clone(),
        },
        today: "2026-12-07".into(),
        now: Some(1_000),
    };
    let co_start = co.clone();
    let start_task = tokio::spawn(async move { co_start.command(&params).await });

    let mut released_tabs = Vec::new();
    let mut disarmed = false;
    while !start_task.is_finished() {
        let line = match tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await {
            Ok(Ok(Some(line))) => line,
            _ => break,
        };
        let frame: Value = serde_json::from_str(&line).unwrap();
        let event = &frame["data"];
        let Some(ask) = event["ask"].as_u64() else {
            continue;
        };
        let args = &event["args"];
        match event["method"].as_str() {
            Some("gitRunner") => apply_answer(&co.port, ask, Ok(&git_json)),
            Some("sidecar") => apply_answer(
                &co.port,
                ask,
                Ok(&json!({"cwd": repo_str, "status": "ready", "device": false}).to_string()),
            ),
            Some("text") => apply_answer(&co.port, ask, Ok(&json!(args["key"]).to_string())),
            Some("dispatch") => {
                let branch = "autopilot/2026-12-07";
                sh(&repo, &["worktree", "add", "-q", "-b", branch, &wt_str]);
                apply_answer(
                    &co.port,
                    ask,
                    Ok(&json!({
                        "success": true,
                        "data": { "path": wt_str, "branch": branch, "baseCwd": repo_str }
                    })
                    .to_string()),
                );
            }
            Some("spawnTab") => {
                apply_answer(&co.port, ask, Ok(&json!({"tabId": "ap-tab-1"}).to_string()));
            }
            Some("ready") => apply_answer(&co.port, ask, Ok("null")),
            Some("stock") => {
                apply_answer(
                    &co.port,
                    ask,
                    Ok(&json!({"success": true, "data": {}}).to_string()),
                );
            }
            Some("bridge") => match args["method"].as_str() {
                Some("modes.autopilot_guide") => apply_answer(
                    &co.port,
                    ask,
                    Ok(&json!({
                        "success": true,
                        "data": {
                            "text": "# Guide\n\n## Release\nReleases: no\n",
                            "source": "template",
                            "release": "added",
                            "releases": false
                        }
                    })
                    .to_string()),
                ),
                Some("modes.autopilot_arm") => apply_answer(
                    &co.port,
                    ask,
                    Ok(&json!({
                        "success": false,
                        "error": "simulated arm failure"
                    })
                    .to_string()),
                ),
                Some("modes.autopilot_disarm") => {
                    disarmed = true;
                    apply_answer(
                        &co.port,
                        ask,
                        Ok(&json!({"success": true, "data": {"active": false}}).to_string()),
                    );
                }
                _ => apply_answer(
                    &co.port,
                    ask,
                    Ok(&json!({"success": true, "data": {"active": false}}).to_string()),
                ),
            },
            Some("release") => {
                if let Some(tab) = args["tab"].as_str() {
                    released_tabs.push(tab.to_owned());
                }
                apply_answer(&co.port, ask, Ok("null"));
            }
            other => panic!("unexpected port ask: {other:?} ({args})"),
        }
    }

    let result = start_task.await.unwrap();
    assert!(result.is_err(), "start must fail when arm fails");
    assert!(
        result
            .unwrap_err()
            .message
            .contains("simulated arm failure"),
        "error message should propagate arm failure"
    );
    assert!(disarmed, "disarm should be attempted on arm failure");
    assert_eq!(released_tabs, vec!["ap-tab-1"]);
    assert!(
        !wt_dir.exists(),
        "orphan worktree directory must be removed"
    );
    assert!(
        sh(&repo, &["branch", "--list", "autopilot/*"])
            .trim()
            .is_empty(),
        "orphan autopilot branch must be deleted"
    );
    assert!(
        !sh(&repo, &["worktree", "list", "--porcelain"]).contains(&wt_str),
        "git worktree list must not retain the rolled-back worktree"
    );
    assert!(co.runs_get("ap-tab-1").is_none());

    co.port.close();
    drop(frames);
    written.await.unwrap().unwrap();
}

#[tokio::test]
async fn start_rolls_back_worktree_and_branch_when_spawn_tab_fails() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let wt_dir = dir.path().join("wt-spawn-fail");
    repo_at(&repo);
    let repo_str = repo.to_str().unwrap().to_owned();
    let wt_str = wt_dir.to_str().unwrap().to_owned();
    let git_json = test_git_runner_json();

    let (co, mut lines, frames, written) = open_test_coordinator(985_303).await;
    let params = CommandParams {
        call: 2,
        tab: "src-tab".into(),
        command: json!({ "type": "set_autopilot", "action": "start", "preset": "local" }),
        source: Source {
            device: false,
            cwd: repo_str.clone(),
        },
        today: "2026-12-07".into(),
        now: Some(2_000),
    };
    let co_start = co.clone();
    let start_task = tokio::spawn(async move { co_start.command(&params).await });

    while !start_task.is_finished() {
        let line = match tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await {
            Ok(Ok(Some(line))) => line,
            _ => break,
        };
        let frame: Value = serde_json::from_str(&line).unwrap();
        let event = &frame["data"];
        let Some(ask) = event["ask"].as_u64() else {
            continue;
        };
        let args = &event["args"];
        match event["method"].as_str() {
            Some("gitRunner") => apply_answer(&co.port, ask, Ok(&git_json)),
            Some("sidecar") => apply_answer(
                &co.port,
                ask,
                Ok(&json!({"cwd": repo_str, "status": "ready", "device": false}).to_string()),
            ),
            Some("text") => apply_answer(&co.port, ask, Ok(&json!(args["key"]).to_string())),
            Some("dispatch") => {
                let branch = "autopilot/2026-12-07";
                sh(&repo, &["worktree", "add", "-q", "-b", branch, &wt_str]);
                apply_answer(
                    &co.port,
                    ask,
                    Ok(&json!({
                        "success": true,
                        "data": { "path": wt_str, "branch": branch, "baseCwd": repo_str }
                    })
                    .to_string()),
                );
            }
            Some("spawnTab") => apply_answer(&co.port, ask, Ok("{}")),
            Some("bridge") => apply_answer(
                &co.port,
                ask,
                Ok(&json!({"success": true, "data": {"active": false}}).to_string()),
            ),
            other => panic!("unexpected port ask: {other:?}"),
        }
    }

    let result = start_task.await.unwrap();
    assert!(result.is_err());
    assert!(
        !wt_dir.exists(),
        "worktree must be rolled back on spawnTab failure"
    );
    assert!(
        sh(&repo, &["branch", "--list", "autopilot/*"])
            .trim()
            .is_empty(),
        "new autopilot branch must be rolled back on spawnTab failure"
    );

    co.port.close();
    drop(frames);
    written.await.unwrap().unwrap();
}

#[tokio::test]
async fn start_keeps_existing_local_branch_when_arm_fails() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let wt_dir = dir.path().join("wt-existing");
    repo_at(&repo);
    sh(&repo, &["branch", "feature/keep-me"]);
    let repo_str = repo.to_str().unwrap().to_owned();
    let wt_str = wt_dir.to_str().unwrap().to_owned();
    let git_json = test_git_runner_json();

    let (co, mut lines, frames, written) = open_test_coordinator(985_304).await;
    let params = CommandParams {
        call: 3,
        tab: "src-tab".into(),
        command: json!({
            "type": "set_autopilot",
            "action": "start",
            "preset": "local",
            "branch": { "kind": "existing", "name": "feature/keep-me" }
        }),
        source: Source {
            device: false,
            cwd: repo_str.clone(),
        },
        today: "2026-12-07".into(),
        now: Some(3_000),
    };
    let co_start = co.clone();
    let start_task = tokio::spawn(async move { co_start.command(&params).await });

    while !start_task.is_finished() {
        let line = match tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await {
            Ok(Ok(Some(line))) => line,
            _ => break,
        };
        let frame: Value = serde_json::from_str(&line).unwrap();
        let event = &frame["data"];
        let Some(ask) = event["ask"].as_u64() else {
            continue;
        };
        let args = &event["args"];
        match event["method"].as_str() {
            Some("gitRunner") => apply_answer(&co.port, ask, Ok(&git_json)),
            Some("sidecar") => apply_answer(
                &co.port,
                ask,
                Ok(&json!({"cwd": repo_str, "status": "ready", "device": false}).to_string()),
            ),
            Some("text") => apply_answer(&co.port, ask, Ok(&json!(args["key"]).to_string())),
            Some("dispatch") => {
                sh(
                    &repo,
                    &["worktree", "add", "-q", &wt_str, "feature/keep-me"],
                );
                apply_answer(
                    &co.port,
                    ask,
                    Ok(&json!({
                        "success": true,
                        "data": { "path": wt_str, "branch": "feature/keep-me", "baseCwd": repo_str }
                    })
                    .to_string()),
                );
            }
            Some("spawnTab") => {
                apply_answer(&co.port, ask, Ok(&json!({"tabId": "ap-exist"}).to_string()));
            }
            Some("ready") | Some("release") => apply_answer(&co.port, ask, Ok("null")),
            Some("stock") => {
                apply_answer(
                    &co.port,
                    ask,
                    Ok(&json!({"success": true, "data": {}}).to_string()),
                );
            }
            Some("bridge") if args["method"] == "modes.autopilot_arm" => apply_answer(
                &co.port,
                ask,
                Ok(&json!({"success": false, "error": "arm refused"}).to_string()),
            ),
            Some("bridge") => apply_answer(
                &co.port,
                ask,
                Ok(&json!({"success": true, "data": {"active": false}}).to_string()),
            ),
            other => panic!("unexpected port ask: {other:?}"),
        }
    }

    let result = start_task.await.unwrap();
    assert!(result.is_err());
    assert!(!wt_dir.exists(), "worktree should be removed");
    assert_eq!(
        sh(&repo, &["branch", "--list", "feature/keep-me"]).trim(),
        "feature/keep-me",
        "pre-existing local branch must NOT be deleted on rollback"
    );

    co.port.close();
    drop(frames);
    written.await.unwrap().unwrap();
}
