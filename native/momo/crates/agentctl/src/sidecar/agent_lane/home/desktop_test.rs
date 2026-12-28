//! The desktop pool owns both snapshots. Use the same gate, handle adoption,
//! tool translation and checked completion as a native provider turn.
use super::*;
use crate::agent::{AgentEvent, ProviderCliKind as Cli};
use crate::sidecar::agent_lane::AgentBackend;
use serde_json::json;

impl AgentControl {
    pub async fn test_home_cli_turn(&self, named: ResumeHandle, snapshot: Value, recover: bool) {
        let tab = self.host.state().tabs[0].clone();
        let backend = named.backend;
        let (shell, command, edit, path) = match backend {
            BackendId::ProviderCli(Cli::Codex) => (
                "shell",
                json!({"command":"cargo test"}),
                "apply_patch",
                json!({"changes":[{"path":"src/parser.rs"}]}),
            ),
            BackendId::ProviderCli(Cli::ClaudeCode) => (
                "Bash",
                json!({"command":"cargo test"}),
                "Edit",
                json!({"file_path":"src/parser.rs"}),
            ),
            BackendId::ProviderCli(Cli::Antigravity) => (
                "run_command",
                json!({"CommandLine":"cargo test"}),
                "write_to_file",
                json!({"TargetFile":"src/parser.rs"}),
            ),
            _ => unreachable!(),
        };
        let mut lane = AgentBackend::new(backend, None, None, tab.native_handle.clone());
        let (generation, turn_id) = lane.begin_turn(None);
        let mut input = TurnInput::text("Update parser type handling");
        input.turn_gen = Some(generation);
        let owner = (self.clone(), tab);
        lane.memory
            .home
            .start(Some(&owner), backend, &input)
            .unwrap();
        let accept = |lane: &mut AgentBackend, event: AgentEvent| {
            let gen_id = lane.accept_event(Some(generation), &event).unwrap();
            lane.settle_turn(&event);
            if let AgentEvent::TurnStarted {
                resume_handle: Some(handle),
                ..
            } = &event
            {
                lane.adopt_turn_handle(*handle.clone(), Some(gen_id));
            }
            lane.translate_event(&event, gen_id, "first-turn", 10)
                .unwrap();
        };
        let tool = |lane: &mut AgentBackend,
                    id: &str,
                    name: &str,
                    args: Value,
                    failed: bool,
                    text: &str| {
            accept(
                lane,
                AgentEvent::ToolCallStarted {
                    call_id: id.into(),
                    name: name.into(),
                    arguments: Some(Box::new(args)),
                },
            );
            accept(
                lane,
                AgentEvent::ToolCallFinished {
                    call_id: id.into(),
                    name: Some(name.into()),
                    output: Some(text.into()),
                    is_error: failed,
                },
            );
        };
        if recover {
            tool(
                &mut lane,
                "failed",
                shell,
                command.clone(),
                true,
                "error[E0308]: mismatch",
            );
        }
        accept(
            &mut lane,
            AgentEvent::TurnStarted {
                turn_id: Some(turn_id.clone()),
                model: None,
                resume_handle: Some(Box::new(named)),
            },
        );
        assert!(
            lane.memory.home.pending.is_some(),
            "first turn lost after naming"
        );
        self.host.port().push_value(1, snapshot).unwrap();
        std::fs::write(
            std::path::Path::new(&owner.1.cwd).join("src/parser.rs"),
            "// updated",
        )
        .unwrap();
        tool(&mut lane, "edit", edit, path, false, "updated");
        tool(
            &mut lane,
            "pass",
            shell,
            command,
            false,
            "test result: ok. 2 passed; 0 failed",
        );
        accept(&mut lane, AgentEvent::TextDelta {
            text: "- 문제: 변환된 값의 형식이 일치하지 않습니다.\n- 해결: 입력을 검증하고 반환 형식을 통일했습니다.\n- 검증: 입력 변환 회귀 테스트 통과".into(),
            block_index: None,
        });
        accept(
            &mut lane,
            AgentEvent::TurnFinished {
                turn_id: Some(turn_id),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
        );
        lane.memory
            .home_record
            .take()
            .unwrap()
            .await
            .unwrap()
            .unwrap();
    }
}
