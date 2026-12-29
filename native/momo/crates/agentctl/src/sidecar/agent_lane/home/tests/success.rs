//! Ordinary private turns have no item, worker report or CLI check store.
use super::*;
use crate::agent::DirectApiProvider;

const STEPS: &str = "- 문제: 재시작 후 검색 결과가 누락됩니다.\n\
    1. 변경된 문서의 색인을 다시 생성했습니다.\n\
    2. 재시작 후 누락된 검색 결과를 확인했습니다.\n\
    - 검증: 문서 변경과 재시작 회귀 테스트 통과";

fn tool(memory: &mut Memory, name: &str, args: Value, output: &str) {
    memory.observe(
        1,
        &json!({"type":"tool_execution_start","toolCallId":name,"toolName":name,"args":args}),
    );
    memory.observe(
        1,
        &json!({"type":"tool_execution_end","toolCallId":name,"toolName":name,"isError":false,
        "result":{"content":[{"type":"text","text":output}],"details":{"exitCode":0}}}),
    );
}

fn chat(owner: &(AgentControl, ControlTab)) -> Memory {
    start_chat(owner).0
}

fn start_chat(owner: &(AgentControl, ControlTab)) -> (Memory, Request) {
    let mut memory = Memory::default();
    let mut input = TurnInput::text("Reindex documents after restart. private-question");
    input.turn_gen = Some(1);
    let request = memory
        .start(
            Some(owner),
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            &input,
        )
        .unwrap();
    (memory, request)
}

fn check(memory: &mut Memory) {
    tool(
        memory,
        "run_command",
        json!({"command":"go test ./..."}),
        "ok  example  0.1s",
    );
}

const DESIGN: &str = "Problem: Reconnects can deliver events more than once.\n\
    Decision: Persist the cursor before acknowledging delivery.\nResult: ok";

#[tokio::test]
async fn home_learning_session_privacy_survives_naming_and_reopen_until_the_owner_allows_saving() {
    use crate::agent::{ProviderCliKind, journal::new_pending_handle};
    use crate::agentctl::service::home_repo::SessionPrivacy;
    let lane = "session-privacy";
    let mut fixture = Fixture::new().await;
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let pending = new_pending_handle(backend).unwrap();
    let named = ResumeHandle::new(backend, "privacy-thread");
    let (control, _) = fixture.owner();
    let tab = Fixture::name_session(&control, &pending, 1, 1);
    let registration = Fixture::register_lane(&control, tab, lane);
    let tab = control.host.state().tabs[0].clone();
    let mut privacy = SessionPrivacy::default();
    let mut memory = Memory::default();
    let mut input = TurnInput::text("이 대화는 비공개야");
    input.turn_gen = Some(1);
    privacy.request(lane, privacy_change(&input.prompt));
    privacy.named(&pending);
    memory.start(Some(&(control.clone(), tab)), backend, &input);
    privacy.leave(&pending);
    privacy.named(&named);
    memory.promote(1, &pending, &named);
    Fixture::name_session(&control, &named, 3, 1);
    memory.complete_text(DESIGN);
    assert!(memory.finish(TurnFinishReason::Completed).is_none());
    drop(memory);
    drop(registration);
    drop(control);

    fixture.reopen().await;
    let (control, _) = fixture.owner();
    let tab = Fixture::name_session(&control, &named, 1, 2);
    let _registration = Fixture::register_lane(&control, tab, lane);
    let owner = (control.clone(), control.host.state().tabs[0].clone());
    let mut privacy = SessionPrivacy::default();
    let mut memory = Memory::default();
    let permit = "이제 다시 저장해도 돼";
    let allow_from_peer = wrap::wrap_agent_message(permit, "peer", None);
    let deny_from_worker = wrap::wrap_agent_message("앞으로 저장하지 마", "worker", None);
    for (i, (prompt, answer)) in [
        (allow_from_peer.as_str(), DESIGN),
        ("> 이제 다시 저장해도 돼", DESIGN),
        ("Design a reconnect strategy.", DESIGN),
        (permit, ""),
        ("이 결정은 저장하지 마", DESIGN),
        ("이 채팅에서 고객 요청을 조사해 주세요.", DESIGN),
        (deny_from_worker.as_str(), ""),
    ]
    .into_iter()
    .enumerate()
    {
        let mut input = TurnInput::text(prompt);
        input.turn_gen = Some(i as u64 + 2);
        privacy.request(lane, privacy_change(prompt));
        privacy.named(&named);
        memory.start(Some(&owner), backend, &input);
        memory.complete_text(answer);
        if let Some(record) = memory.finish(TurnFinishReason::Completed) {
            record.await.unwrap();
        }
        assert_eq!(
            fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
            json!([])
        );
    }
    let mut input = TurnInput::text("Design a reconnect strategy.");
    input.turn_gen = Some(9);
    memory.start(Some(&owner), backend, &input);
    memory.complete_text(DESIGN);
    memory
        .finish(TurnFinishReason::Completed)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn home_learning_drops_private_requests_and_checked_status_only_answers() {
    let fixture = Fixture::new().await;
    let owner = fixture.owner();
    for prompt in [
        "Do not save this design decision.",
        "고객 요청에 따라 조사해 주세요.",
    ] {
        let mut input = TurnInput::text(prompt);
        input.turn_gen = Some(1);
        let mut memory = Memory::default();
        assert!(
            memory
                .start(
                    Some(&owner),
                    BackendId::DirectApi(DirectApiProvider::OpenAi),
                    &input
                )
                .is_none()
        );
        memory.complete_text(DESIGN);
        assert!(memory.finish(TurnFinishReason::Completed).is_none());
    }
    let mut memory = chat(&owner);
    edit(
        &mut memory,
        &std::path::Path::new(&owner.1.cwd).join("index.go"),
        "// updated",
    );
    check(&mut memory);
    memory.complete_text("Done.\nResult: ok");
    memory
        .finish(TurnFinishReason::Completed)
        .unwrap()
        .await
        .unwrap();
    let history = fixture.read(json!({"op":"learning"})).await.unwrap();
    assert_eq!(history["summary"]["notSubmitted"], 1, "{history}");
    assert_eq!(history["summary"]["pending"], 0);
    assert_eq!(history["receipts"], json!([]));
}

#[tokio::test]
async fn home_learning_all_native_backends_capture_the_same_decision_once() {
    use crate::agent::ProviderCliKind;
    let fixture = Fixture::new().await;
    let owner = fixture.owner();
    let mut input = TurnInput::text("Design a reconnect strategy.");
    input.turn_gen = Some(1);
    for backend in [
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        BackendId::ProviderCli(ProviderCliKind::Codex),
        BackendId::DirectApi(DirectApiProvider::OpenAi),
    ] {
        let mut memory = Memory::default();
        memory.start(Some(&owner), backend, &input).unwrap();
        memory.complete_text(DESIGN);
        memory
            .finish(TurnFinishReason::Completed)
            .unwrap()
            .await
            .unwrap();
    }
    let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
    assert_eq!(inbox["receipts"].as_array().unwrap().len(), 1);
    assert_eq!(inbox["receipts"][0]["evidenceKind"], "observation");
    let counts = fixture.read(json!({"op":"learning"})).await.unwrap()["summary"].take();
    assert_eq!(counts["pending"], 1);
    assert_eq!(counts["duplicates"], 3);
}

#[tokio::test]
async fn home_learning_hidden_after_enqueue_cannot_publish_or_expose_the_answer() {
    let fixture = Fixture::new().await;
    let owner = fixture.owner();
    let mut memory = chat(&owner);
    memory.complete_text(DESIGN);
    memory
        .finish(TurnFinishReason::Completed)
        .unwrap()
        .await
        .unwrap();
    let mut tab = owner.1.clone();
    tab.hidden = true;
    let state = json!({"enabled":true,"windowOf":{"t":"1"},"tabs":[tab]});
    crate::ports::apply_state(owner.0.host.port(), 2, &state.to_string()).unwrap();
    let queue = fixture.read(json!({"op":"inbox"})).await.unwrap();
    assert!(!queue.to_string().contains("Persist the cursor"));
    assert!(queue["receipts"][0].get("sourceProject").is_none());
    let old = fixture.server(&["rev-parse", "HEAD"]);
    assert!(fixture.manage(json!({"op":"runCurator"})).await.is_err());
    assert_eq!(fixture.server(&["rev-parse", "HEAD"]), old);
    let history = fixture.read(json!({"op":"learning"})).await.unwrap();
    assert_eq!(history["summary"]["accessDenied"], 1);
    assert_eq!(history["receipts"][0]["reason"], "forbidden");
    assert!(!history.to_string().contains("Persist the cursor"));
}

#[tokio::test]
async fn home_learning_records_a_completed_design_once_without_check_or_skill_credit() {
    let fixture = Fixture::new().await;
    let owner = fixture.owner();
    let mut memory = chat(&owner);
    memory.complete_text(DESIGN);
    memory
        .finish(TurnFinishReason::Completed)
        .expect("a reusable decision must reach the inbox without a manual submission")
        .await
        .unwrap();
    let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
    let row = &inbox["receipts"][0];
    assert_eq!(row["evidenceKind"], "observation", "{inbox}");
    assert_eq!(row["proposal"]["kind"], "decision");
    assert!(row["sourceProject"].as_str().unwrap().starts_with("local-"));
    assert!(row["documents"].is_null());
    fixture.manage(json!({"op":"runCurator"})).await.unwrap();
    let tip = fixture.server(&["rev-parse", "HEAD"]);
    let mut repeat = chat(&owner);
    repeat.complete_text(DESIGN);
    repeat
        .finish(TurnFinishReason::Completed)
        .unwrap()
        .await
        .unwrap();
    let history = fixture.read(json!({"op":"learning"})).await.unwrap();
    assert_eq!(
        history["receipts"].as_array().unwrap().len(),
        1,
        "{history}"
    );
    let receipt = &history["receipts"][0];
    assert_eq!(receipt["commit"], tip);
    assert_eq!(receipt["evidenceKind"], "observation");
    assert!(receipt.get("verifiedCount").is_none());
    assert_eq!(history["summary"]["published"], 1);
    assert_eq!(history["summary"]["duplicates"], 1);
    assert_eq!(history["summary"]["pending"], 0);
    let paths = fixture.server(&["diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD"]);
    assert_eq!(
        receipt["documents"],
        json!(paths.lines().collect::<Vec<_>>())
    );
    let page = paths.lines().find(|p| p.starts_with("decisions/")).unwrap();
    let markdown = fixture.server(&["show", &format!("HEAD:{page}")]);
    assert!(markdown.contains("Persist the cursor"));
    assert!(markdown.contains("without an independent check"));
    assert!(!markdown.contains("high") && !markdown.contains("passed"));
    assert!(
        !fixture
            .server(&["log", "-1", "--format=%s"])
            .contains("verified")
    );
    for marker in ["private-question", "Result: ok", "s.jsonl", "processTag"] {
        assert!(!history.to_string().contains(marker));
        assert!(!markdown.contains(marker));
    }
    fixture
        .manage(json!({"op":"revert","oid":tip,"expectedHead":tip}))
        .await
        .unwrap();
    assert!(
        !fixture
            .server(&["ls-tree", "-r", "--name-only", "HEAD"])
            .contains(page)
    );
}

#[tokio::test]
async fn home_learning_never_relabels_failed_stale_private_or_unfinished_work_as_an_observation() {
    let fixture = Fixture::new().await;
    let owner = fixture.owner();
    let path = std::path::Path::new(&owner.1.cwd).join("index.go");
    for scenario in [
        "failed",
        "stale",
        "unfinished",
        "interrupted",
        "private",
        "status",
    ] {
        // Resolve the live grant with the fixture clock. An unprepared finish would
        // race the Windows Git lookup deadline before it could check the evidence.
        let (mut memory, request) = start_chat(&owner);
        let _reference = prepare_turn(Some(request)).await.unwrap().inject();
        match scenario {
            "failed" => tool(
                &mut memory,
                "run_command",
                json!({"command":"go test ./..."}),
                "FAIL",
            ),
            "stale" => {
                edit(&mut memory, &path, "// earlier");
                check(&mut memory);
                edit(&mut memory, &path, "// later");
            }
            "unfinished" => memory.observe(
                1,
                &json!({"type":"tool_execution_start","toolCallId":"t",
                "toolName":"run_command","args":{"command":"go test ./..."}}),
            ),
            _ => {}
        }
        memory.complete_text(match scenario {
            "private" => "Problem: Customer account is suspended.\nDecision: Notify customer Alice before retrying.",
            "status" => "Everything is done.\nResult: ok",
            _ => DESIGN,
        });
        let reason = if scenario == "interrupted" {
            TurnFinishReason::Interrupted
        } else {
            TurnFinishReason::Completed
        };
        if let Some(finish) = memory.finish(reason) {
            finish
                .await
                .unwrap_or_else(|error| panic!("{scenario}: {error:?}"));
        }
        assert_eq!(
            fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
            json!([]),
            "{scenario}"
        );
    }
    let summary = fixture.read(json!({"op":"learning"})).await.unwrap()["summary"].take();
    assert!(
        summary["notSubmitted"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "{summary}"
    );
    assert_eq!(summary["published"], 0);
}

fn edit(memory: &mut Memory, path: &std::path::Path, text: &str) {
    std::fs::write(path, text).unwrap();
    tool(memory, "write_file", json!({"path":path}), "saved");
}

// Exercise a real bot or project worker identity supplied by the item harness.
impl AgentControl {
    pub(crate) async fn test_home_successful_chat(&self, tab: &ControlTab, answer: &str) {
        let mut memory = chat(&(self.clone(), tab.clone()));
        let file = std::path::Path::new(&tab.cwd).join("index.go");
        edit(&mut memory, &file, "// updated");
        check(&mut memory);
        memory.complete_text(answer);
        memory
            .finish(TurnFinishReason::Completed)
            .unwrap()
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn ordinary_chat_promotes_a_first_pass_procedure_on_two_independent_runs() {
    let fixture = Fixture::new().await;
    let owner = fixture.owner();
    let path = std::path::Path::new(&owner.1.cwd).join("index.go");
    for turn in 1..=2 {
        let mut memory = chat(&owner);
        edit(&mut memory, &path, &format!("// update {turn}"));
        check(&mut memory);
        memory.complete_text(STEPS);
        memory
            .finish(TurnFinishReason::Completed)
            .unwrap()
            .await
            .unwrap();
        fixture.manage(json!({"op":"runCurator"})).await.unwrap();
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        let receipts = history["receipts"].as_array().unwrap();
        assert_eq!(receipts.len(), turn, "{history}");
        assert!(
            receipts
                .iter()
                .all(|r| r["state"] == "published" && r["curator"]["mode"] == "rules"),
            "{history}"
        );
        let case = receipts
            .iter()
            .find(|r| r["proposal"]["kind"] == "playbook")
            .unwrap();
        assert_eq!(case["verifiedCount"], turn, "{history}");
        assert!(
            case["proposal"]["resolution"]
                .as_str()
                .unwrap()
                .contains("변경된 문서의 색인")
        );
        let tree = fixture.server(&[
            "-c",
            "core.quotePath=false",
            "ls-tree",
            "-r",
            "--name-only",
            "HEAD",
        ]);
        assert_eq!(
            tree.lines().filter(|p| p.starts_with("playbooks/")).count(),
            1,
            "{tree}"
        );
        assert_eq!(
            tree.lines().filter(|p| p.ends_with("/SKILL.md")).count(),
            turn - 1,
            "{tree}"
        );
        if turn == 2 {
            let path = tree.lines().find(|p| p.starts_with("playbooks/")).unwrap();
            let skill = tree.lines().find(|p| p.ends_with("/SKILL.md")).unwrap();
            let body = fixture.server(&["show", &format!("HEAD:{skill}")]);
            let link = momo_services::home_repo::curator::markdown::target(path);
            assert!(body.contains(&format!("[[{link}]]")), "{body}");
        }
    }
    let log = fixture.server(&["log", "--all", "-p"]);
    assert!(log.contains("문서 변경과 재시작 회귀 테스트"), "{log}");
    for forbidden in [
        "private-question",
        "example  0.1s",
        "go test ./...",
        "s.jsonl",
    ] {
        assert!(!log.contains(forbidden), "{log}");
    }
    let status = fixture.read(json!({"op":"status"})).await.unwrap();
    let counts = &status["snapshot"]["automation"]["pipeline"];
    assert_eq!(counts["completedTurns"], 2);
    assert_eq!(counts["trackerPreserved"], 2);
    assert_eq!(counts["checksVerified"], 2);
    assert_eq!(counts["queued"], 2);
    assert_eq!(counts["published"], 2);
    assert_eq!(counts["rejected"], 0);
    assert!(counts["nextCuratorAt"].is_null());
    assert_eq!(
        &fixture.read(json!({"op":"health"})).await.unwrap()["pipeline"],
        counts
    );
}

#[tokio::test]
async fn status_unchecked_stale_interrupted_and_secret_turns_stay_local() {
    let fixture = Fixture::new().await;
    let owner = fixture.owner();
    let path = std::path::Path::new(&owner.1.cwd).join("index.go");
    for scenario in [
        "status",
        "unchecked",
        "no_edit",
        "stale",
        "interrupted",
        "secret",
        "formatted_secret",
        "table_secret",
        "not_verified",
        "problem",
    ] {
        let mut memory = chat(&owner);
        if !matches!(scenario, "status" | "no_edit") {
            edit(&mut memory, &path, scenario);
        }
        if scenario == "status" {
            tool(
                &mut memory,
                "run_command",
                json!({"command":"echo go test"}),
                "1 passed",
            );
        } else if scenario != "unchecked" {
            check(&mut memory);
        }
        if scenario == "stale" {
            std::fs::write(&path, "// changed after test").unwrap();
        }
        memory.complete_text(&match scenario {
            "secret" => format!("{STEPS}\napi_key=fixture-private-key"),
            "formatted_secret" => format!("{STEPS}\n**api_key**: fixture-private-key"),
            "table_secret" => {
                format!("{STEPS}\n\n| Key | Token |\n| --- | --- |\n| label | fixture |")
            }
            "not_verified" => STEPS.replace("문서 변경과 재시작 회귀 테스트 통과", "미실행"),
            "problem" => format!("{STEPS}\nResult: problem — needs further checks"),
            _ => STEPS.into(),
        });
        let reason = if scenario == "interrupted" {
            TurnFinishReason::Interrupted
        } else {
            TurnFinishReason::Completed
        };
        if let Some(record) = memory.finish(reason) {
            record.await.unwrap();
        }
        let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
        assert_eq!(inbox["receipts"], json!([]), "{scenario} {inbox}");
    }
    let status = fixture.read(json!({"op":"health"})).await.unwrap();
    let pipeline = &status["pipeline"];
    assert_eq!(pipeline["completedTurns"], 9);
    assert_eq!(pipeline["droppedByReason"]["firewall_blocked"], 3);
    assert_eq!(pipeline["queued"], 0);
    for reason in [
        "no_verified_check",
        "unsupported_command",
        "no_reusable_candidate",
        "evidence_expired",
        "firewall_blocked",
    ] {
        assert!(
            pipeline["droppedByReason"][reason]
                .as_u64()
                .unwrap_or_default()
                > 0,
            "{reason} {pipeline}"
        );
    }
    for private in [
        "private-question",
        "fixture-private-key",
        "go test",
        "index.go",
        "s.jsonl",
    ] {
        assert!(!pipeline.to_string().contains(private));
    }
}
