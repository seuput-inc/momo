use super::*;
use crate::agent::{AgentEvent, ProviderCliKind as Cli, ResumeHandle, journal::new_pending_handle};
use crate::sidecar::agent_lane::{AgentBackend, PreparedContext};

fn tool(lane: &mut AgentBackend, id: &str, name: &str, args: Value, failed: bool, text: &str) {
    let session = lane.resume_handle.as_ref().unwrap().native_id.clone();
    for event in [
        AgentEvent::ToolCallStarted {
            call_id: id.into(),
            name: name.into(),
            arguments: Some(Box::new(args)),
        },
        AgentEvent::ToolCallFinished {
            call_id: id.into(),
            name: Some(name.into()),
            output: Some(text.into()),
            is_error: failed,
        },
    ] {
        let generation = lane.accept_event(Some(1), &event).unwrap();
        lane.translate_accepted(&event, generation, &session, 10);
    }
}

async fn first_turn(cli: Cli, timeout: bool) {
    let backend = BackendId::ProviderCli(cli);
    let mut pending = new_pending_handle(backend).unwrap();
    pending.set_account_id("worker-account");
    let fixture = Fixture::new().await;
    fixture
        .save(
            "lessons/types.md",
            "# Parser E0308\nCheck the expected type.\n",
        )
        .await;
    let (control, _) = fixture.owner();
    let tab = Fixture::name_session(&control, &pending, 1, 1);
    let owner = (control, tab);
    let mut lane = AgentBackend::new(backend, None, None, Some(pending)).with_account(
        Some("worker-account".into()),
        None,
        Default::default(),
    );
    lane.worker = true;
    let mut input = TurnInput::text("Parser E0308");
    let (generation, turn_id) = lane.begin_turn(None);
    input.turn_gen = Some(generation);
    let request = lane.memory.home.start(Some(&owner), backend, &input);
    assert!(request.is_some());
    let deferred = if timeout {
        tokio::time::pause();
        let (context, ()) = tokio::join!(biased;
            PreparedContext::prepare(None, None, None, request),
            tokio::time::advance(DEADLINE)
        );
        tokio::time::resume();
        assert!(context.home.is_none());
        let text = context
            .inject(&mut input)
            .scope(async { TurnReference::test_current_text() })
            .await;
        assert!(text.is_empty());
        assert_eq!(input.prompt, "Parser E0308");
        None
    } else if cli == Cli::Antigravity {
        // ACP emits TurnStarted before it renders the outbound prompt.
        Some(prepare_turn(request).await.unwrap().inject())
    } else {
        let text = prepare_turn(request)
            .await
            .unwrap()
            .inject()
            .scope(async { TurnReference::test_current_text() })
            .await;
        assert!(text.contains("lessons/types.md"), "{text}");
        None
    };
    let (shell, command, edit, path) = match cli {
        Cli::Codex => (
            "shell",
            json!({"command":"cargo test"}),
            "apply_patch",
            json!({"changes":[{"path":"src/parser.rs"}]}),
        ),
        Cli::ClaudeCode => (
            "Bash",
            json!({"command":"cargo test"}),
            "Edit",
            json!({"file_path":"src/parser.rs"}),
        ),
        Cli::Antigravity => (
            "run_command",
            json!({"CommandLine":"cargo test"}),
            "write_to_file",
            json!({"TargetFile":"src/parser.rs"}),
        ),
        _ => unreachable!(),
    };
    // A CLI can report a tool before it names the conversation.
    let fail = |lane: &mut AgentBackend| {
        tool(
            lane,
            "fail",
            shell,
            command.clone(),
            true,
            "error[E0308]: mismatch",
        );
    };
    if deferred.is_none() {
        fail(&mut lane);
    }
    let event = AgentEvent::TurnStarted {
        turn_id: Some(turn_id),
        model: None,
        resume_handle: Some(Box::new(ResumeHandle::new(backend, "thread-1"))),
    };
    lane = crate::sidecar::lane::dispatch_cli_start(lane, generation, event);
    let named = lane.resume_handle.clone().unwrap();
    assert_eq!(named.native_id, "thread-1");
    assert_eq!(named.account_id(), Some("worker-account"));
    assert!(named.is_worker());
    if !timeout {
        Fixture::name_session(&owner.0, &named, 2, 1);
    }
    if let Some(reference) = deferred {
        let text = reference
            .scope(async { TurnReference::test_current_text() })
            .await;
        assert!(text.contains("lessons/types.md"), "{text}");
        fail(&mut lane);
    }
    tool(&mut lane, "edit", edit, path, false, "");
    tool(
        &mut lane,
        "pass",
        shell,
        command,
        false,
        "test result: ok. 1 passed; 0 failed",
    );
    let checks = &lane
        .memory
        .home
        .pending
        .as_ref()
        .expect("the same turn is still running")
        .checks;
    assert_eq!(checks.outcomes(), [false, true], "{cli:?}");
    let finish = lane
        .memory
        .home
        .finish(TurnFinishReason::Completed)
        .unwrap();
    // Even a short turn can finish before the pool publishes the real ID.
    let (result, ()) = tokio::join!(biased; finish, async {
        if timeout {
            Fixture::name_session(&owner.0, &named, 2, 1);
        }
    });
    result.unwrap();
    let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
    let rows = inbox["receipts"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{inbox}");
    assert_eq!(rows[0]["proposal"]["kind"], "lesson");
    assert!(
        rows[0]["proposal"]["title"]
            .as_str()
            .unwrap()
            .contains("E0308")
    );
    let status = fixture.read(json!({"op":"status"})).await.unwrap();
    assert_eq!(
        status["snapshot"]["automation"]["jitHits"],
        usize::from(!timeout)
    );
}

#[tokio::test]
async fn codex_first_turn_survives_naming() {
    first_turn(Cli::Codex, false).await;
}

#[tokio::test]
async fn claude_first_turn_survives_naming() {
    first_turn(Cli::ClaudeCode, false).await;
}

#[tokio::test]
async fn antigravity_first_turn_survives_naming() {
    first_turn(Cli::Antigravity, false).await;
}

#[tokio::test]
async fn lookup_timing_out_does_not_discard_learning() {
    first_turn(Cli::Codex, true).await;
}

#[tokio::test]
async fn missing_generation_counts_a_completed_turn_without_retaining_its_tracker() {
    let fixture = Fixture::new().await;
    let (control, tab) = fixture.owner();
    let backend = BackendId::ProviderCli(Cli::Codex);
    let pending = new_pending_handle(backend).unwrap();
    let legacy = json!({
        "enabled":true, "windowOf":{"t":"1"},
        "tabs":[{"tabId":"t","laneTab":"lane","status":"ready","cwd":tab.cwd,
            "processTag":tab.process_tag, "sessionPath":pending.native_id,
            "nativeHandle":pending,"backend":backend}]
    });
    crate::ports::apply_state(control.host.port(), 1, &legacy.to_string()).unwrap();
    let caller = control.host.state().tabs[0].clone();
    let owner = (control, caller);
    for reason in [TurnFinishReason::Completed, TurnFinishReason::Interrupted] {
        let mut lane = AgentBackend::new(backend, None, None, Some(pending.clone()));
        let mut input = TurnInput::text("Parser E0308");
        input.turn_gen = Some(lane.begin_turn(None).0);
        let request = lane
            .memory
            .home
            .start(Some(&owner), backend, &input)
            .unwrap();
        lane.adopt_turn_handle(ResumeHandle::new(backend, "thread"), input.turn_gen);
        assert!(request.receipt.upgrade().is_none());
        assert!(lane.memory.home.pending.is_none());
        assert!(lane.memory.home.finish(reason).is_none());
    }
    let health = fixture.read(json!({"op":"health"})).await.unwrap();
    let pipeline = &health["pipeline"];
    assert_eq!(pipeline["completedTurns"], 1);
    assert_eq!(pipeline["trackerPreserved"], 0);
    assert_eq!(pipeline["droppedByReason"]["missing_session_generation"], 2);
    assert_eq!(pipeline["queued"], 0);
}

#[tokio::test]
async fn a_switch_or_another_turn_cannot_take_pending_evidence() {
    let fixture = Fixture::new().await;
    let (control, _) = fixture.owner();
    let backend = BackendId::ProviderCli(Cli::Codex);
    let mut pending = new_pending_handle(backend).unwrap();
    pending.set_account_id("original");
    let tab = Fixture::name_session(&control, &pending, 1, 1);
    let owner = (control, tab);
    let mut wrong_account = ResumeHandle::new(backend, "other");
    wrong_account.set_account_id("foreign");
    let mut same_id = pending.clone();
    same_id.set_account_id("foreign");
    for (started, next) in [
        (None, ResumeHandle::new(backend, "switch")),
        (Some(2), ResumeHandle::new(backend, "stale")),
        (Some(1), new_pending_handle(backend).unwrap()),
        (Some(1), ResumeHandle::new(backend, "/elsewhere/thread")),
        (
            Some(1),
            ResumeHandle::new(BackendId::ProviderCli(Cli::ClaudeCode), "other"),
        ),
        (Some(1), wrong_account),
        (Some(1), same_id),
    ] {
        let mut lane = AgentBackend::new(backend, None, None, Some(pending.clone())).with_account(
            Some("original".into()),
            None,
            Default::default(),
        );
        let mut input = TurnInput::text("Parser E0308");
        input.turn_gen = Some(lane.begin_turn(None).0);
        let request = lane
            .memory
            .home
            .start(Some(&owner), backend, &input)
            .unwrap();
        lane.adopt_turn_handle(next, started);
        assert!(request.receipt.upgrade().is_none());
        assert!(lane.memory.home.pending.is_none());
    }
}

#[tokio::test]
async fn the_host_must_confirm_the_same_session_and_generation() {
    let fixture = Fixture::new().await;
    let (control, _) = fixture.owner();
    let backend = BackendId::ProviderCli(Cli::Codex);
    let real = ResumeHandle::new(backend, "thread");
    let mut wrong_account = real.clone();
    wrong_account.set_account_id("foreign");
    for (seq, (generation, replacement)) in (1..).step_by(2).zip([
        (2, real.clone()),
        (1, ResumeHandle::new(backend, "another-thread")),
        (1, wrong_account),
    ]) {
        let pending = new_pending_handle(backend).unwrap();
        let tab = Fixture::name_session(&control, &pending, seq, 1);
        let mut origin = control.home_turn(&tab).unwrap();
        let old = origin.clone().open().await.unwrap();
        assert!(origin.promote(&pending, &real));
        assert!(!origin.promote(&pending, &real));
        Fixture::name_session(&control, &replacement, seq + 1, generation);
        assert!(!(old.access)());
        assert!(origin.named_revision().is_none());
        assert!(matches!(
            origin.finish(Some(old)).await,
            Err(Error::Forbidden)
        ));
    }
}
