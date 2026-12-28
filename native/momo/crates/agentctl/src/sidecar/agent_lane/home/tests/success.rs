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
    let mut memory = Memory::default();
    let mut input = TurnInput::text("Reindex documents after restart. private-question");
    input.turn_gen = Some(1);
    memory
        .start(
            Some(owner),
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            &input,
        )
        .unwrap();
    memory
}

fn check(memory: &mut Memory) {
    tool(
        memory,
        "run_command",
        json!({"command":"go test ./..."}),
        "ok  example  0.1s",
    );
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
