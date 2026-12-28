use super::*;
use crate::agent::{BackendId, DirectApiProvider, ProviderCliKind as Cli};
use crate::agentctl::service::home_repo::learning::Tracker;
use crate::agentctl::service::types::ControlTab;
use std::{io::Write, time::SystemTime};

const REPORT: &str = "| 구분 | 내용 |\n| --- | --- |\n| 문제 | 검색 결과에 중복 항목이 노출됩니다. |\n| 원인 | 페이지 경계에서 정렬 순서가 달라졌습니다. |\n| 해결 | 동일한 시각에는 고유 키로 순서를 고정했습니다. |\n| 검증 | 동시 입력과 페이지 이동 회귀 테스트 통과 |\nResult: ok";

fn observe(
    tracker: &mut Tracker,
    tab: &ControlTab,
    tool: &str,
    cmd: &str,
    code: i32,
    output: &str,
) {
    let args = match tool {
        "run_command" => json!({"CommandLine":cmd, "Cwd":tab.cwd}),
        "exec_command" => json!({"cmd":cmd}),
        _ => json!({"command":cmd}),
    };
    for frame in [
        json!({"type":"tool_execution_start","toolCallId":"run","toolName":tool,"args":args}),
        json!({"type":"tool_execution_end","toolCallId":"run","toolName":tool,
            "isError":false,"result":{"details":{"exitCode":code},"content":[{"type":"text","text":output}]}}),
    ] {
        tracker.observe(tab.backend.unwrap(), &frame, Path::new(&tab.cwd));
    }
}

fn edit_after_check(path: impl AsRef<Path>, contents: &str) {
    let mut file = fs::File::create(path).unwrap();
    file.write_all(contents.as_bytes()).unwrap();
    // Linux can round an automatic mtime back before the check started.
    // Use the check's clock so even a late input capture sees the edit.
    file.set_modified(SystemTime::now()).unwrap();
}

fn proposal(cmd: &str) -> Value {
    json!({"kind":"decision","title":"Stable pagination","problem":"Duplicate search results",
        "resolution":"Use the primary key to break timestamp ties during pagination.","evidence":[cmd]})
}

async fn chat_world(
    root: &Scratch,
    fixture: &Fixture,
    backend: BackendId,
) -> (AgentControl, Value) {
    let work = root.0.join("work");
    fs::create_dir_all(work.join("src")).unwrap();
    fs::write(work.join("src/index.rs"), "// stable").unwrap();
    let (ctl, _, _) = ada(root, Mails::default(), |op, args| {
        (op == "command" && args["command"]["type"] == "get_settings")
            .then(|| json!({"success":true,"data":{"values":{"tools.approvalMode":"always-ask"}}}))
    })
    .await;
    let mut world = bot_world(&ctl.host.state().tabs[1].cwd);
    world["windowOf"]["bot1"] = json!("1");
    world["tabs"][1]["backend"] = json!(backend);
    world["tabs"][1]["laneTab"] = json!("bot-lane");
    world["tabs"][1]["processTag"] = json!("bot-lane-tag");
    world["tabs"][1]["sessionGeneration"] = json!(1);
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    world["windowOf"]["work1"] = json!("1");
    world["tabs"][3] = tab(
        "work1",
        json!({
            "cwd":work,"sessionPath":"/s/work.jsonl","laneTab":"lane","processTag":TAG,
            "sessionGeneration":1,"backend":backend
        }),
    );
    crate::ports::apply_state(ctl.host.port(), 1, &world.to_string()).unwrap();
    ctl.set_home_window(|win, _| (win > 0).then(|| win.to_string()));
    ctl.connect_home_repo(fixture.home.clone(), None).unwrap();
    (ctl, world)
}

async fn worker(root: &Scratch, fixture: &Fixture, backend: BackendId) -> (AgentControl, Value) {
    let (ctl, world) = chat_world(root, fixture, backend).await;
    for args in [
        json!({"action":"add","title":"Search pagination"}),
        json!({"action":"link","item":"1","session":"work1"}),
    ] {
        let reply = ctl.run("bot1", "momo_item", args, None).await;
        assert!(!reply.is_error, "{}", reply.text);
    }
    (ctl, world)
}

#[tokio::test]
async fn home_learning_preserves_worker_observations_only_for_unchanged_authorized_work() {
    if !isolated_child() {
        return;
    }
    for outcome in ["accepted", "revoked", "changed", "rejected"] {
        let root = Scratch::new();
        let fixture = Fixture::new().await;
        let (ctl, _) = worker(&root, &fixture, BackendId::ProviderCli(Cli::Codex)).await;
        let tab = ctl.host.state().tabs[3].clone();
        let item = ctl.items().visible(ctl.now()).next().unwrap().clone();
        let work = serde_json::from_value(json!({"generation":1,"requestedBy":"/s/bot.jsonl",
            "effectKey":"open-1","acceptedTab":"work1","session":tab.session_path,"processTag":TAG})).unwrap();
        ctl.items().commit_work(&item.id, work).unwrap();
        let mut tracker = Tracker::for_turn(&ctl.home_turn(&tab).unwrap());
        let report = "문제: 같은 시각에 변경된 항목은 페이지 경계에서 순서가 다릅니다.\n결정: 고유 키를 보조 정렬 기준으로 사용합니다.\nResult: ok";
        tracker.complete_text(report, false);
        let ctx = ctl.home_access(&tab).await.unwrap();
        let mut observation = tracker.observation().unwrap().clone();
        ctx.observe_completion(observation.clone()).await.unwrap();
        observation.applies_to.push("project/another".into());
        assert!(ctx.observe_completion(observation).await.is_err());
        ctl.item_worker_report(&tab, "done", report, "complete", None)
            .await
            .unwrap();
        if outcome == "rejected" {
            ctl.item_worker_report(&tab, "review", "CHANGES_REQUESTED", "review", None)
                .await
                .unwrap();
        }
        ctl.items()
            .change(&item.id, |row| {
                row.status = "done".into();
                let work = row.work.as_mut().unwrap();
                work.released = true;
                work.revoked = outcome == "revoked";
                if outcome == "changed" {
                    row.done_means = Some("Changed scope".into());
                }
            })
            .unwrap();
        let result = fixture.manage(json!({"op":"runCurator"})).await;
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        let row = &history["receipts"][0];
        assert_eq!(
            result.is_ok(),
            outcome == "accepted",
            "{outcome} {result:?} {history}"
        );
        assert_eq!(row["state"] == "published", outcome == "accepted");
        assert_eq!(row["evidenceKind"], "observation");
        assert!(row.get("verifiedCount").is_none());
        ctl.host.port().close();
    }
}

#[tokio::test]
async fn home_learning_accepts_the_full_eight_receipts_with_worker_and_privacy_pins() {
    if !isolated_child() {
        return;
    }
    let root = Scratch::new();
    let fixture = Fixture::new().await;
    let (ctl, _) = worker(&root, &fixture, BackendId::ProviderCli(Cli::Codex)).await;
    let caller = ctl.host.state().tabs[3].clone();
    let mut tracker = Tracker::for_turn(&ctl.home_turn(&caller).unwrap());
    let commands = (1..=8)
        .map(|n| format!("cargo test case_{n}"))
        .collect::<Vec<_>>();
    for command in &commands {
        observe(
            &mut tracker,
            &caller,
            "exec_command",
            command,
            0,
            "test result: ok. 1 passed",
        );
    }
    let mut candidate = proposal(&commands[0]);
    candidate["evidence"] = json!(commands);
    let result = ctl.run("work1", "momo_home_propose", candidate, None).await;
    assert!(
        !result.is_error && result.text.contains("receipt"),
        "{}",
        result.text
    );
    let queue = fixture.read(json!({"op":"inbox"})).await.unwrap();
    assert_eq!(queue["receipts"][0]["evidenceKind"], "check");
    assert!(!queue.to_string().contains("case_"));
    ctl.host.port().close();
}

#[tokio::test]
async fn home_learning_worker_receives_specific_check_failures_and_can_resubmit() {
    if !isolated_child() {
        return;
    }
    let root = Scratch::new();
    let fixture = Fixture::new().await;
    let (ctl, _) = worker(&root, &fixture, BackendId::ProviderCli(Cli::Codex)).await;
    let caller = ctl.host.state().tabs[3].clone();
    let command = "cargo test";
    let mut candidate = proposal(command);
    candidate["kind"] = json!("correction");
    let submit = || ctl.run("work1", "momo_home_propose", candidate.clone(), None);
    let missing = submit().await;
    assert!(
        missing.is_error && missing.text.contains("no_verified_check"),
        "{}",
        missing.text
    );
    let mut tracker = Tracker::for_turn(&ctl.home_turn(&caller).unwrap());
    observe(
        &mut tracker,
        &caller,
        "exec_command",
        command,
        1,
        "test result: FAILED. 1 failed",
    );
    let failed = submit().await;
    assert!(
        failed.is_error && failed.text.contains("failed_check"),
        "{}",
        failed.text
    );
    observe(
        &mut tracker,
        &caller,
        "exec_command",
        command,
        0,
        "test result: ok. 1 passed",
    );
    edit_after_check(
        Path::new(&caller.cwd).join("src/index.rs"),
        "// changed input",
    );
    let expired = submit().await;
    assert!(
        expired.is_error && expired.text.contains("evidence_expired"),
        "{}",
        expired.text
    );
    observe(
        &mut tracker,
        &caller,
        "exec_command",
        command,
        0,
        "test result: ok. 1 passed",
    );
    let accepted = submit().await;
    assert!(
        !accepted.is_error && accepted.text.contains("receipt"),
        "{}",
        accepted.text
    );
    let summary = fixture.read(json!({"op":"learning"})).await.unwrap()["summary"].take();
    assert_eq!(summary["noEvidence"], 3, "{summary}");
    assert_eq!(summary["accessDenied"], 0);
    assert_eq!(summary["pending"], 1);
    ctl.host.port().close();
}

#[tokio::test]
async fn itemless_bot_chat_publishes_a_first_success_without_the_user_prompt() {
    if !isolated_child() {
        return;
    }
    let root = Scratch::new();
    let fixture = Fixture::new().await;
    let (ctl, _) = chat_world(
        &root,
        &fixture,
        BackendId::DirectApi(DirectApiProvider::OpenAi),
    )
    .await;
    let bot = ctl.host.state().tabs[1].clone();
    assert!(ctl.items().visible(ctl.now()).next().is_none());
    ctl.test_home_successful_chat(&bot, REPORT).await;
    fixture.manage(json!({"op":"runCurator"})).await.unwrap();
    let log = fixture.server(&["log", "--all", "-p"]);
    assert!(
        log.contains("고유 키") && log.contains("페이지 경계"),
        "{log}"
    );
    assert!(!log.contains("bot-lane-tag") && !log.contains("private-question"));
    ctl.host.port().close();
}

#[tokio::test]
async fn automatic_and_worker_reports_of_one_run_cannot_promote_a_skill() {
    if !isolated_child() {
        return;
    }
    let root = Scratch::new();
    let fixture = Fixture::new().await;
    let (ctl, _) = worker(
        &root,
        &fixture,
        BackendId::DirectApi(DirectApiProvider::OpenAi),
    )
    .await;
    let worker = ctl.host.state().tabs[3].clone();
    let answer = "문제: 재시작 후 검색 결과가 누락됩니다.\n1. 변경된 문서의 색인을 다시 생성했습니다.\n2. 재시작 후 누락된 검색 결과를 확인했습니다.\nResult: ok";
    for turn in 1..=2 {
        let report = format!("turn-{turn}");
        ctl.test_home_successful_chat(&worker, answer).await;
        ctl.item_worker_report(&worker, "done", answer, &report, None)
            .await
            .unwrap();
        ctl.home_report(&worker, &report, answer).await;
        fixture.manage(json!({"op":"runCurator"})).await.unwrap();
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        let rows = history["receipts"].as_array().unwrap();
        assert_eq!(rows.len(), turn, "{history}");
        let playbook = rows
            .iter()
            .find(|r| r["proposal"]["kind"] == "playbook")
            .unwrap();
        assert_eq!(playbook["verifiedCount"], turn, "{history}");
        let tree = fixture.server(&[
            "-c",
            "core.quotePath=false",
            "ls-tree",
            "--name-only",
            "-r",
            "HEAD",
        ]);
        assert_eq!(
            tree.lines()
                .filter(|name| name.starts_with("playbooks/"))
                .count(),
            1,
            "{tree}"
        );
        assert_eq!(
            tree.lines()
                .filter(|name| name.ends_with("/SKILL.md"))
                .count(),
            turn - 1,
            "{tree}"
        );
    }
    ctl.host.port().close();
}

#[tokio::test]
async fn one_wrapped_check_has_one_execution_and_source_for_both_report_paths() {
    if !isolated_child() {
        return;
    }
    let root = Scratch::new();
    let fixture = Fixture::new().await;
    let (ctl, _) = worker(&root, &fixture, BackendId::ProviderCli(Cli::ClaudeCode)).await;
    let tab = ctl.host.state().tabs[3].clone();
    let work = Path::new(&tab.cwd);
    fs::write(
        work.join("Cargo.toml"),
        "[package]\nname = 'checked_source'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    let mut tracker = Tracker::for_turn(&ctl.home_turn(&tab).unwrap());
    let observe =
        |tracker: &mut Tracker, frame: Value| tracker.observe(tab.backend.unwrap(), &frame, work);
    observe(
        &mut tracker,
        json!({"type":"tool_execution_start","toolCallId":"edit",
        "toolName":"Write","args":{"file_path":"src/lib.rs"}}),
    );
    fs::write(work.join("src/lib.rs"), "#[test] fn input() {}\n").unwrap();
    observe(
        &mut tracker,
        json!({"type":"tool_execution_end","toolCallId":"edit",
        "toolName":"Write","isError":false,"result":{}}),
    );
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(work)
            .status()
            .unwrap()
            .success()
    );
    observe(
        &mut tracker,
        json!({"type":"tool_execution_start","toolCallId":"check",
        "toolName":"Bash","args":{"command":format!("momo check --full -- {CHECK}")}}),
    );
    check(work, "one", true);
    observe(
        &mut tracker,
        json!({"type":"tool_execution_end","toolCallId":"check",
        "toolName":"Bash","isError":false,"result":{"details":{"exitCode":0},
        "content":[{"type":"text","text":"test result: ok. 1 passed; 0 failed"}]}}),
    );
    tracker.complete_text(REPORT, false);
    ctl.item_worker_report(&tab, "done", REPORT, "wrapped", None)
        .await
        .unwrap();
    ctl.home_report(&tab, "wrapped", REPORT).await;
    let cases = tracker.candidates(false).await;
    assert_eq!(cases.len(), 1);
    let ctx = ctl.home_access(&tab).await.unwrap();
    for (run, proposal) in cases {
        assert_eq!(run, "one");
        ctx.verified_recovery("pagination", proposal, &run)
            .await
            .unwrap();
    }
    fixture.manage(json!({"op":"runCurator"})).await.unwrap();
    let history = fixture.read(json!({"op":"learning"})).await.unwrap();
    let rows = history["receipts"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{history}");
    assert_eq!(rows[0]["verifiedCount"], 1, "{history}");
    let log = fixture.server(&["log", "--all", "-p"]);
    assert!(
        log.contains("src/lib.rs") && log.contains("고유 키"),
        "{log}"
    );
    ctl.host.port().close();
}

#[tokio::test]
async fn shell_passes_attest_worker_reports_and_direct_proposals_without_a_wrapper() {
    if !isolated_child() {
        return;
    }
    for (backend, tool, command, output) in [
        (
            BackendId::ProviderCli(Cli::ClaudeCode),
            "Bash",
            "cargo test",
            "test result: ok. 1 passed; 0 failed",
        ),
        (
            BackendId::ProviderCli(Cli::Codex),
            "shell",
            "bunx vitest run src/search.test.ts",
            "Tests  4 passed (4)",
        ),
        (
            BackendId::ProviderCli(Cli::Antigravity),
            "run_command",
            "uv run pytest",
            "====== 2 passed in 0.1s ======",
        ),
        (
            BackendId::ProviderCli(Cli::Codex),
            "exec_command",
            "pwsh -NoProfile -Command \"& dotnet test\"",
            "Passed!  - Failed: 0, Passed: 5, Skipped: 0, Total: 5",
        ),
        (BackendId::Omp, "bash", "pytest", "2 passed"),
        (
            BackendId::ProviderCli(Cli::ClaudeCode),
            "Bash",
            "cd src && cargo check",
            "Finished dev profile",
        ),
        (
            BackendId::Omp,
            "bashExecution",
            "dotnet build",
            "Build succeeded.\n0 Error(s)",
        ),
    ] {
        let root = Scratch::new();
        let fixture = Fixture::new().await;
        let (ctl, _) = worker(&root, &fixture, backend).await;
        let worker = ctl.host.state().tabs[3].clone();
        let mut tracker = Tracker::for_turn(&ctl.home_turn(&worker).unwrap());
        let propose = || ctl.run("work1", "momo_home_propose", proposal(command), None);
        assert!(propose().await.is_error);
        observe(&mut tracker, &worker, tool, command, 0, output);
        let direct = propose().await;
        assert!(!direct.is_error, "{backend:?} {command} {}", direct.text);
        let done = ctl
            .run(
                "work1",
                "momo_report",
                json!({
                    "kind":"done","id":"checked","text":REPORT,
                    "checks":[{"command":command,"passed":true}],
                }),
                None,
            )
            .await;
        assert!(!done.is_error, "{}", done.text);
        let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
        assert_eq!(
            inbox["receipts"].as_array().unwrap().len(),
            2,
            "{backend:?} {inbox}"
        );
        fixture.manage(json!({"op":"runCurator"})).await.unwrap();
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        let receipts = history["receipts"].as_array().unwrap();
        assert_eq!(receipts.len(), 2, "{backend:?} {history}");
        assert!(
            receipts.iter().all(|r| r["state"] == "published"),
            "{history}"
        );
        let log = fixture.server(&["log", "--all", "-p"]);
        assert!(
            log.contains("고유 키") && log.contains("페이지 경계") && log.contains("primary key"),
            "{log}"
        );
        assert!(!log.contains(TAG));
        edit_after_check(root.0.join("work/src/index.rs"), "// edited");
        assert!(propose().await.is_error, "stale {command}");
        ctl.host.port().close();
    }
}

#[tokio::test]
async fn approved_completed_worker_survives_collection_but_not_revocation() {
    if !isolated_child() {
        return;
    }
    for outcome in [
        "approved", "canceled", "revoked", "removed", "changed", "rejected", "disabled",
    ] {
        let root = Scratch::new();
        let fixture = Fixture::new().await;
        let (ctl, mut world) = worker(&root, &fixture, BackendId::ProviderCli(Cli::Codex)).await;
        let worker = ctl.host.state().tabs[3].clone();
        let item = ctl.items().visible(ctl.now()).next().unwrap().clone();
        let work = serde_json::from_value(json!({"generation":1,"requestedBy":"/s/bot.jsonl",
            "effectKey":"open-1","acceptedTab":"work1","session":worker.session_path,"processTag":TAG})).unwrap();
        ctl.items().commit_work(&item.id, work).unwrap();
        let mut tracker = Tracker::for_turn(&ctl.home_turn(&worker).unwrap());
        observe(
            &mut tracker,
            &worker,
            "shell",
            "cargo test",
            0,
            "test result: ok. 4 passed; 0 failed",
        );
        if outcome == "approved" {
            let direct = ctl
                .run("work1", "momo_home_propose", proposal("cargo test"), None)
                .await;
            assert!(!direct.is_error, "{}", direct.text);
        }
        ctl.item_worker_report(&worker, "done", REPORT, "complete", None)
            .await
            .unwrap();
        ctl.home_report(&worker, "complete", REPORT).await;
        let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
        assert_eq!(
            inbox["receipts"].as_array().unwrap().len(),
            if outcome == "approved" { 2 } else { 1 },
            "{outcome} {inbox}"
        );
        let review = if outcome == "rejected" {
            "CHANGES_REQUESTED"
        } else {
            "APPROVE"
        };
        ctl.item_worker_report(&worker, "review", review, "review", None)
            .await
            .unwrap();
        ctl.items()
            .change(&item.id, |row| {
                assert_eq!(row.evidence.len(), 2);
                row.status = if outcome == "canceled" {
                    "canceled"
                } else {
                    "done"
                }
                .into();
                let work = row.work.as_mut().unwrap();
                work.released = true;
                work.revoked = outcome == "revoked";
                if outcome == "changed" {
                    row.done_means = Some("A different change".into());
                }
            })
            .unwrap();
        if outcome == "removed" {
            ctl.items().remove_bot(&item.bot).unwrap();
        }
        ctl.fates()
            .deleted(ctl.fated(&worker, None), "cleanup", None);
        if outcome == "disabled" {
            world["enabled"] = json!(false);
        }
        world["tabs"].as_array_mut().unwrap().remove(3);
        world["deleted"] = json!({"byPath":[{"path":"/s/work.jsonl","at":10.0}]});
        crate::ports::apply_state(ctl.host.port(), 2, &world.to_string()).unwrap();
        edit_after_check(root.0.join("work/src/index.rs"), "// after merge");
        let result = fixture.manage(json!({"op":"runCurator"})).await;
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        let published = outcome == "approved";
        assert_eq!(result.is_ok(), published, "{outcome} {result:?} {history}");
        assert_eq!(
            history["receipts"][0]["state"],
            if published { "published" } else { "rejected" },
            "{outcome} {history}"
        );
        let log = fixture.server(&["log", "--all", "-p"]);
        assert_eq!(log.contains("고유 키"), published, "{outcome}");
        assert_eq!(log.contains("primary key"), published, "{outcome}");
        ctl.host.port().close();
    }
}

#[tokio::test]
async fn a_shell_receipt_cannot_be_forged_reused_or_lent_to_another_session() {
    if !isolated_child() {
        return;
    }
    let root = Scratch::new();
    let fixture = Fixture::new().await;
    let (ctl, mut world) = worker(&root, &fixture, BackendId::ProviderCli(Cli::Codex)).await;
    let worker = ctl.host.state().tabs[3].clone();
    let mut tracker = Tracker::for_turn(&ctl.home_turn(&worker).unwrap());
    let propose = |command: &str| ctl.run("work1", "momo_home_propose", proposal(command), None);
    for (cmd, code, output) in [
        ("echo cargo test", 0, "4 passed"),
        ("cat tests", 0, "4 passed"),
        ("cargo test --no-run", 0, "4 passed"),
        ("cargo test || echo ok", 0, "4 passed"),
        ("cargo test", 1, "4 passed"),
        ("cargo test", 0, "4 passed; 1 failed"),
        (
            "cargo test",
            0,
            "4 passed\nProcess running with session ID 50",
        ),
        ("cargo test", 0, "0 passed; 0 failed"),
    ] {
        observe(&mut tracker, &worker, "shell", cmd, code, output);
        assert!(propose(cmd).await.is_error, "{cmd} {output}");
    }
    observe(&mut tracker, &worker, "shell", "cargo test", 0, "4 passed");
    assert!(propose("cargo check").await.is_error);
    world["tabs"][3]["sessionPath"] = json!("/s/another.jsonl");
    crate::ports::apply_state(ctl.host.port(), 2, &world.to_string()).unwrap();
    assert!(propose("cargo test").await.is_error);
    world["tabs"][3]["sessionPath"] = json!("/s/work.jsonl");
    world["tabs"][3]["sessionGeneration"] = json!(2);
    crate::ports::apply_state(ctl.host.port(), 3, &world.to_string()).unwrap();
    assert!(propose("cargo test").await.is_error);
    world["tabs"][3]["sessionGeneration"] = json!(1);
    world["tabs"][3]["processTag"] = json!("22222222222222222222222222222222");
    crate::ports::apply_state(ctl.host.port(), 4, &world.to_string()).unwrap();
    assert!(propose("cargo test").await.is_error);
    let done = ctl
        .run(
            "work1",
            "momo_report",
            json!({
                "kind":"done","id":"forged","text":REPORT,
                "checks":[{"command":"cargo test","passed":true}],
            }),
            None,
        )
        .await;
    assert!(!done.is_error, "{}", done.text);
    fixture.manage(json!({"op":"runCurator"})).await.unwrap();
    assert_eq!(
        fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
        json!([])
    );
    assert!(!fixture.server(&["log", "--all", "-p"]).contains("고유 키"));
    ctl.host.port().close();
}

#[tokio::test]
async fn a_new_pass_replaces_expired_proof_before_and_after_rejection() {
    if !isolated_child() {
        return;
    }
    for reject_first in [true, false] {
        let root = Scratch::new();
        let fixture = Fixture::new().await;
        let (ctl, _) = worker(&root, &fixture, BackendId::ProviderCli(Cli::ClaudeCode)).await;
        let worker = ctl.host.state().tabs[3].clone();
        let mut tracker = Tracker::for_turn(&ctl.home_turn(&worker).unwrap());
        let submit = || ctl.run("work1", "momo_home_propose", proposal("cargo test"), None);
        observe(&mut tracker, &worker, "Bash", "cargo test", 0, "2 passed");
        let first = submit().await;
        assert!(!first.is_error, "{}", first.text);
        edit_after_check(root.0.join("work/src/index.rs"), "// new code");
        assert!(submit().await.is_error);
        if reject_first {
            assert!(fixture.manage(json!({"op":"runCurator"})).await.is_err());
            let history = fixture.read(json!({"op":"learning"})).await.unwrap();
            assert_eq!(
                history["receipts"][0]["reason"], "invalid_evidence",
                "{history}"
            );
        }
        observe(&mut tracker, &worker, "Bash", "cargo test", 0, "2 passed");
        let fresh = submit().await;
        assert!(!fresh.is_error, "{}", fresh.text);
        let pending = fixture.read(json!({"op":"inbox"})).await.unwrap();
        assert_eq!(pending["receipts"].as_array().unwrap().len(), 1);
        assert_eq!(pending["receipts"][0]["state"], "queued");
        fixture.manage(json!({"op":"runCurator"})).await.unwrap();
        let tip = fixture.server(&["rev-parse", "HEAD"]);
        assert!(
            fixture
                .server(&["log", "--all", "-p"])
                .contains("primary key")
        );
        observe(&mut tracker, &worker, "Bash", "cargo test", 0, "3 passed");
        for _ in 0..2 {
            let duplicate = submit().await;
            assert!(!duplicate.is_error, "{}", duplicate.text);
        }
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        assert_eq!(
            history["receipts"].as_array().unwrap().len(),
            1,
            "{history}"
        );
        assert_eq!(history["receipts"][0]["verifiedCount"], 2, "{history}");
        assert_eq!(history["receipts"][0]["state"], "published");
        assert_eq!(fixture.server(&["rev-parse", "HEAD"]), tip);
        assert_eq!(
            fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
            json!([])
        );
        ctl.host.port().close();
    }
}

#[tokio::test]
async fn only_the_matching_verified_rerun_supersedes_a_reported_shell_failure() {
    if !isolated_child() {
        return;
    }
    for native in [true, false] {
        let root = Scratch::new();
        let fixture = Fixture::new().await;
        let (ctl, _) = worker(&root, &fixture, BackendId::ProviderCli(Cli::ClaudeCode)).await;
        let worker = ctl.host.state().tabs[3].clone();
        let mut tracker = Tracker::for_turn(&ctl.home_turn(&worker).unwrap());
        observe(
            &mut tracker,
            &worker,
            "Bash",
            "cargo test",
            1,
            "error[E0308]: wrong type",
        );
        let file = root.0.join("work/src/index.rs");
        tracker.observe(
            worker.backend.unwrap(),
            &json!({"type":"tool_execution_start","toolName":"Edit","toolCallId":"edit",
            "args":{"file_path":file}}),
            Path::new(&worker.cwd),
        );
        fs::write(&file, "// resolved").unwrap();
        tracker.observe(
            worker.backend.unwrap(),
            &json!({"type":"tool_execution_end","toolName":"Edit","toolCallId":"edit",
            "isError":false,"result":{}}),
            Path::new(&worker.cwd),
        );
        observe(&mut tracker, &worker, "Bash", "cargo test", 0, "2 passed");
        let mut checks =
            json!([{"command":"cargo test","passed":false},{"command":"cargo test","passed":true}]);
        if !native {
            checks
                .as_array_mut()
                .unwrap()
                .push(json!({"command":"pytest","passed":true}));
        }
        let done = ctl
            .run(
                "work1",
                "momo_report",
                json!({"kind":"done","id":"all","text":REPORT,"checks":checks}),
                None,
            )
            .await;
        assert!(!done.is_error, "{}", done.text);
        fixture.manage(json!({"op":"runCurator"})).await.unwrap();
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        assert_eq!(
            fixture.server(&["log", "--all", "-p"]).contains("고유 키"),
            native,
            "{history}"
        );
        ctl.host.port().close();
    }
}
