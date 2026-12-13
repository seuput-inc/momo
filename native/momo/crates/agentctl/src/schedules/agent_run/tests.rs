use super::*;
use crate::agent::{
    AgentCapabilities, AgentError, AgentSession, BoxFuture, DirectApiProvider, InstalledBackend,
    ProviderCliKind, TurnFinishReason,
};
use tokio::sync::mpsc;

#[test]
fn only_the_selected_models_concrete_efforts_reach_the_adapter() {
    use ProviderCliKind::{Antigravity, ClaudeCode, Codex};
    for (backend, levels) in [
        (
            BackendId::ProviderCli(ClaudeCode),
            vec!["low", "high", "max"],
        ),
        (
            BackendId::ProviderCli(Codex),
            vec!["minimal", "low", "high", "xhigh"],
        ),
        (BackendId::ProviderCli(Antigravity), vec!["low", "high"]),
        (
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            vec!["minimal", "high"],
        ),
    ] {
        let model: AccountModelDescriptor = serde_json::from_value(json!({
            "id": "model", "name": "Model", "provider": backend.to_string(), "aliases": ["default"],
            "reasoningEfforts": levels,
        }))
        .unwrap();
        for requested in ["auto", "off", "minimal", "max", "high"] {
            let mut spec = SessionSpec::new("schedule", ".");
            spec.backend = Some(backend);
            spec.model = Some("default".into());
            spec.effort = Some(requested.into());
            configure_turn(
                &mut spec,
                std::slice::from_ref(&model),
                false,
                TurnInput::text("debug the error"),
            );
            assert_eq!(
                spec.effort.as_deref(),
                if requested == "auto" {
                    Some("high")
                } else {
                    levels.contains(&requested).then_some(requested)
                },
                "{backend} {requested}"
            );
            spec.model = Some("unlisted".into());
            spec.effort = Some(requested.into());
            configure_turn(
                &mut spec,
                std::slice::from_ref(&model),
                false,
                TurnInput::text("debug the error"),
            );
            assert!(spec.effort.is_none());
        }
    }
}

struct Script {
    events: Vec<AgentEvent>,
    decisions: Mutex<Vec<(String, ApprovalDecision)>>,
    mode: ApprovalMode,
}

impl AgentAdapter for Script {
    fn id(&self) -> BackendId {
        BackendId::ProviderCli(ProviderCliKind::Codex)
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::provider_cli(ProviderCliKind::Codex)
    }
    fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
        unreachable!()
    }
    fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        Box::pin(async move {
            assert_eq!(spec.approval_mode, self.mode);
            assert!(!spec.allow_session_grants);
            let (sender, receiver) = mpsc::channel(self.events.len().max(1));
            for event in &self.events {
                sender.try_send(event.clone()).unwrap();
            }
            Ok(AgentSession::new(
                spec.session_id,
                self.id(),
                self.capabilities(),
                receiver,
            ))
        })
    }
    fn send_turn<'a>(
        &'a self,
        _: &'a AgentSession,
        _: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async { Ok(()) })
    }
    fn answers_approvals(&self) -> bool {
        true
    }
    fn respond_approval<'a>(
        &'a self,
        _: &'a AgentSession,
        id: &'a str,
        decision: ApprovalDecision,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.decisions.lock().unwrap().push((id.into(), decision));
        Box::pin(async { Ok(()) })
    }
    fn interrupt<'a>(&'a self, _: &'a AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        unreachable!()
    }
    fn stop<'a>(&'a self, _: &'a mut AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        // A cleanup failure must preserve both successful and failed turn outcomes.
        Box::pin(async {
            Err(AgentError::Transport {
                message: "stop failed".into(),
            })
        })
    }
}

async fn run(
    events: Vec<AgentEvent>,
    mode: ApprovalMode,
) -> (Result<i32, String>, Vec<(String, ApprovalDecision)>) {
    let adapter = Script {
        events,
        decisions: Mutex::default(),
        mode,
    };
    let mut spec = SessionSpec::new("schedule", ".");
    let input = configure_turn(
        &mut spec,
        &[],
        mode == ApprovalMode::FullAccess,
        TurnInput::text("prompt"),
    );
    let (_cancel, cancelled) = oneshot::channel();
    let result = turn(
        &adapter,
        spec,
        input,
        &mut None,
        &mut RunFacts::default(),
        cancelled,
    )
    .await;
    (result, adapter.decisions.into_inner().unwrap())
}

fn error(code: &str, retryable: bool) -> AgentEvent {
    AgentEvent::Error {
        code: code.into(),
        message: code.into(),
        retryable,
    }
}
fn finish(reason: TurnFinishReason) -> AgentEvent {
    AgentEvent::TurnFinished {
        turn_id: None,
        reason,
        resume_handle: None,
    }
}

#[tokio::test]
async fn retries_warnings_and_notices_leave_the_turn_running_until_its_outcome() {
    let (result, _) = run(
        vec![
            error("api_retry", true),
            error("antigravity_warning", false),
            error("antigravity_not_sent_notice", false),
            finish(TurnFinishReason::Completed),
        ],
        ApprovalMode::Ask,
    )
    .await;
    assert_eq!(result, Ok(0));
    for (events, message) in [
        (vec![error("auth_failed", false)], "auth_failed"),
        (
            vec![error("api_retry", true), finish(TurnFinishReason::Error)],
            "The scheduled turn ended: Error",
        ),
        (
            vec![error("connection_warning", false)],
            "The scheduled turn ended without a result.",
        ),
    ] {
        assert_eq!(run(events, ApprovalMode::Ask).await.0.unwrap_err(), message);
    }
}

#[tokio::test]
async fn unattended_mode_is_explicit_and_any_pending_request_is_denied_without_ending_the_turn() {
    for mode in [ApprovalMode::Ask, ApprovalMode::FullAccess] {
        let request = AgentEvent::ApprovalRequested {
            request_id: "req-123".into(),
            tool_name: None,
            summary: "command".into(),
            kind: Default::default(),
            payload: None,
        };
        let (result, decisions) =
            run(vec![request, finish(TurnFinishReason::Completed)], mode).await;
        assert_eq!(result, Ok(0));
        assert_eq!(
            decisions,
            [(
                "req-123".into(),
                ApprovalDecision::Deny {
                    reason: Some("scheduled run cannot ask".into())
                }
            )]
        );
    }
}
