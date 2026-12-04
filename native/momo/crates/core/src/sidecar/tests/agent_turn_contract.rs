//! The honest turn-state contract of a Provider CLI or direct API tab (Item 185 Wave 1B): `get_state` says what the
//! backend's accepted events showed (`turnState`), refuses what Momo cannot do there, and says `null` where the backend
//! is silent. Each case drives the lane's own path: the generation gate (`accept_event`), the translation that feeds the
//! observer (`translate_event`), and `dispatch_command` for `get_state`, `compact`, `prompt` and `abort`.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex as StdMutex};

use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc};

use crate::agent::parsers::claude_stream::ClaudeStreamParser;
use crate::agent::parsers::codex_stream::CodexStreamParser;
use crate::agent::{
    AgentAdapter, AgentCapabilities, AgentError, AgentEvent, AgentSession, ApprovalDecision,
    ApprovalKind, BackendId, BoxFuture, DirectApiProvider, DiscoverySource, InstalledBackend,
    ProviderCliKind, ResumeHandle, SessionSpec, TurnFinishReason, TurnInput,
};
use crate::sidecar::agent_lane::{ActiveAgent, AgentBackend, DispatchOutcome};
use crate::sidecar::lane::Msg;

const CLAUDE: BackendId = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);

/// A backend that holds approvals for the person and logs, in order, every prompt, decision and interrupt it gets.
struct LoggingAdapter {
    backend: BackendId,
    log: Arc<StdMutex<Vec<String>>>,
}

impl AgentAdapter for LoggingAdapter {
    fn id(&self) -> BackendId {
        self.backend
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::provider_cli(ProviderCliKind::ClaudeCode)
    }

    fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
        Box::pin(async { InstalledBackend::available(self.id(), DiscoverySource::UserInstall) })
    }

    fn start(&self, _spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        unreachable!("the test builds the session")
    }

    fn send_turn<'a>(
        &'a self,
        _session: &'a AgentSession,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("send:{}", input.prompt));
        Box::pin(async { Ok(()) })
    }

    fn interrupt<'a>(
        &'a self,
        _session: &'a AgentSession,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.log.lock().unwrap().push("interrupt".to_owned());
        Box::pin(async { Ok(()) })
    }

    fn answers_approvals(&self) -> bool {
        true
    }

    fn offers_session_approval(&self, _session_id: &str, _request_id: &str) -> bool {
        false
    }

    fn respond_approval<'a>(
        &'a self,
        _session: &'a AgentSession,
        request_id: &'a str,
        decision: ApprovalDecision,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let word = match decision {
            ApprovalDecision::AllowOnce => "allow",
            ApprovalDecision::AllowSession => "allow_session",
            ApprovalDecision::Deny { .. } => "deny",
            ApprovalDecision::Cancelled => "cancelled",
        };
        self.log
            .lock()
            .unwrap()
            .push(format!("{request_id}:{word}"));
        Box::pin(async { Ok(()) })
    }

    fn hibernate<'a>(
        &'a self,
        _session: &'a mut AgentSession,
    ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
        let id = self.id();
        Box::pin(async move { Ok(ResumeHandle::new(id, "sess")) })
    }

    fn stop<'a>(&'a self, _session: &'a mut AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        self.log.lock().unwrap().push("stop".to_owned());
        Box::pin(async { Ok(()) })
    }
}

fn started_backend(backend_id: BackendId) -> (AgentBackend, Arc<StdMutex<Vec<String>>>) {
    let log = Arc::new(StdMutex::new(Vec::new()));
    let mut backend = AgentBackend::new(backend_id, None, None, None);
    let (_events_tx, events_rx) = mpsc::channel(1);
    let caps = AgentCapabilities::provider_cli(ProviderCliKind::ClaudeCode);
    backend.active = Some(ActiveAgent {
        adapter: Arc::new(LoggingAdapter {
            backend: backend_id,
            log: Arc::clone(&log),
        }),
        session_id: "sess".to_owned(),
        session: Arc::new(AsyncMutex::new(AgentSession::new(
            "sess",
            backend_id,
            caps.clone(),
            events_rx,
        ))),
        pid: None,
        capabilities: caps,
        streaming: Arc::new(AtomicBool::new(false)),
    });
    (backend, log)
}

/// What the lane does with an adapter event: the generation gate, then the translation that feeds the observer.
/// `None` when the gate dropped it.
fn deliver(
    backend: &mut AgentBackend,
    turn_gen: Option<u64>,
    event: &AgentEvent,
) -> Option<Vec<Value>> {
    let accepted = backend.accept_event(turn_gen, event)?;
    backend.translate_event(event, accepted, "sess", 1_000)
}

fn dispatch(
    backend: &mut AgentBackend,
    command: Value,
) -> (
    Result<DispatchOutcome, crate::server::Fault>,
    mpsc::UnboundedReceiver<Msg>,
) {
    let (inbox, rx) = mpsc::unbounded_channel();
    let mut no_reply = None;
    let result = backend.dispatch_command(
        &command.to_string(),
        "tab",
        "/repo",
        1,
        1,
        1_000,
        inbox,
        &mut no_reply,
    );
    (result, rx)
}

fn state(backend: &mut AgentBackend) -> Value {
    let (result, _rx) = dispatch(backend, json!({"type": "get_state", "id": "s"}));
    let Ok(DispatchOutcome::Immediate(answer)) = result else {
        panic!("get_state answers at once");
    };
    answer["data"].clone()
}

fn claude_events(lines: &[&str]) -> Vec<AgentEvent> {
    let mut parser = ClaudeStreamParser::new();
    lines
        .iter()
        .flat_map(|line| parser.parse_line(line).unwrap())
        .collect()
}

/// Sends a real `prompt` through the lane and waits until the adapter has it: the turn generation it began.
async fn prompt(backend: &mut AgentBackend, log: &Arc<StdMutex<Vec<String>>>, text: &str) -> u64 {
    let (result, mut rx) = dispatch(backend, json!({"type": "prompt", "message": text}));
    assert!(matches!(result, Ok(DispatchOutcome::Deferred)));
    while let Some(msg) = rx.recv().await {
        if matches!(msg, Msg::AgentCommandDone { .. }) {
            break;
        }
    }
    assert!(log.lock().unwrap().contains(&format!("send:{text}")));
    state(backend)["turnState"]["turnGeneration"]
        .as_u64()
        .expect("a prompt begins a turn generation")
}

fn turn_started(turn_gen: u64) -> AgentEvent {
    AgentEvent::TurnStarted {
        turn_id: Some(format!("turn-{turn_gen}")),
        model: None,
        resume_handle: None,
    }
}

fn turn_finished(turn_gen: u64, reason: TurnFinishReason) -> AgentEvent {
    AgentEvent::TurnFinished {
        turn_id: Some(format!("turn-{turn_gen}")),
        reason,
        resume_handle: None,
    }
}

#[tokio::test]
async fn a_cancel_while_an_approval_waits_declines_it_first_and_settles_as_aborted() {
    let (mut backend, log) = started_backend(CLAUDE);
    let turn = prompt(&mut backend, &log, "delete the build folder").await;
    deliver(&mut backend, Some(turn), &turn_started(turn)).unwrap();
    let card = deliver(
        &mut backend,
        Some(turn),
        &AgentEvent::ApprovalRequested {
            request_id: "perm-1".to_owned(),
            tool_name: Some("Bash".to_owned()),
            summary: "rm -rf build".to_owned(),
            kind: ApprovalKind::CommandExecution,
            payload: None,
        },
    )
    .unwrap();
    let card_id = card
        .iter()
        .find(|frame| frame["method"] == "select")
        .and_then(|frame| frame["id"].as_str())
        .expect("the approval card")
        .to_owned();
    let before = state(&mut backend);
    assert_eq!(before["turnState"]["phase"], "awaiting_approval");
    assert_eq!(before["turnState"]["pendingApprovals"], 1);

    let (result, mut rx) = dispatch(&mut backend, json!({"type": "abort", "id": "stop-1"}));
    assert!(matches!(result, Ok(DispatchOutcome::Deferred)));
    // The card closes with the Stop, in the frames the lane sends right after the command.
    let closed = backend.take_outbox();
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0]["method"], "cancel");
    assert_eq!(closed[0]["targetId"], card_id.as_str());
    let cancelling = state(&mut backend);
    assert_eq!(cancelling["turnState"]["phase"], "cancelling");
    assert_eq!(cancelling["turnState"]["pendingApprovals"], 0);
    let Some(Msg::AgentCommandDone { result, .. }) = rx.recv().await else {
        panic!("the abort is answered");
    };
    assert!(result.is_ok());
    // Declined before the interrupt: the backend is never left waiting on an answer nobody can give.
    assert_eq!(
        *log.lock().unwrap(),
        vec![
            "send:delete the build folder".to_owned(),
            "perm-1:cancelled".to_owned(),
            "interrupt".to_owned()
        ]
    );

    deliver(
        &mut backend,
        Some(turn),
        &turn_finished(turn, TurnFinishReason::Interrupted),
    )
    .unwrap();
    let after = state(&mut backend);
    assert_eq!(after["turnState"]["phase"], "aborted");
    assert_eq!(after["turnState"]["active"], false);
    assert_eq!(after["turnState"]["lastOutcome"], "aborted");
    // An answer to the withdrawn card reaches nothing.
    let (answer, _rx) = dispatch(
        &mut backend,
        json!({"type": "extension_ui_response", "id": card_id, "value": "Approve"}),
    );
    assert!(answer.is_ok());
    tokio::task::yield_now().await;
    assert_eq!(log.lock().unwrap().len(), 3, "no decision after the cancel");
}

#[tokio::test]
async fn a_state_query_during_compaction_reflects_it_and_compact_is_refused_never_done() {
    let (mut backend, log) = started_backend(CLAUDE);
    let turn = prompt(&mut backend, &log, "keep going").await;
    for event in claude_events(&[
        r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_1","model":"claude-sonnet-4-6"}}}"#,
        r#"{"type":"system","subtype":"status","status":"compacting","session_id":"sess"}"#,
    ]) {
        deliver(&mut backend, Some(turn), &event);
    }
    let during = state(&mut backend);
    assert_eq!(
        during["isCompacting"], true,
        "a reload mid-compaction sees it"
    );
    assert_eq!(during["turnState"]["phase"], "compacting");
    assert_eq!(during["turnState"]["compacting"], true);
    assert_eq!(
        during["turnState"]["capabilities"]["compact"],
        "unsupported"
    );
    assert_eq!(
        during["turnState"]["capabilities"]["autoCompaction"],
        "unknown"
    );

    // Momo's own `compact` is refused as unsupported: never an answer that says it compacted.
    let (refused, _rx) = dispatch(&mut backend, json!({"type": "compact", "id": "c-1"}));
    let fault = refused.expect_err("compact is refused");
    assert_eq!(fault.code, "unsupported_capability");
    assert!(
        fault.message.contains("nothing was compacted"),
        "{}",
        fault.message
    );
    assert_eq!(
        state(&mut backend)["turnState"]["lastCompactionAt"],
        Value::Null
    );

    for event in claude_events(&[
        r#"{"type":"system","subtype":"compact_boundary","session_id":"sess","compact_metadata":{"trigger":"auto","pre_tokens":180000}}"#,
    ]) {
        deliver(&mut backend, Some(turn), &event);
    }
    let after = state(&mut backend);
    assert_eq!(after["isCompacting"], false);
    assert_eq!(after["turnState"]["lastCompactionAt"], 1_000);
    assert_ne!(after["turnState"]["phase"], "compacting");

    // A backend that never reports compaction says so: unknown, not "not compacting".
    let (mut agy, _log) = started_backend(BackendId::ProviderCli(ProviderCliKind::Antigravity));
    let agy_state = state(&mut agy);
    assert_eq!(agy_state["turnState"]["compacting"], Value::Null);
    assert_eq!(agy_state["isCompacting"], false);
    // Every non-omp backend refuses `compact`.
    for id in [
        BackendId::ProviderCli(ProviderCliKind::Codex),
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::DirectApi(DirectApiProvider::OpenAi),
    ] {
        let (mut other, _log) = started_backend(id);
        let (refused, _rx) = dispatch(&mut other, json!({"type": "compact"}));
        assert_eq!(refused.expect_err("refused").code, "unsupported_capability");
    }
    // Momo never compacts or retries a direct API conversation: known unsupported, not unknown.
    let (mut direct, _log) = started_backend(BackendId::DirectApi(DirectApiProvider::Anthropic));
    let direct_state = state(&mut direct);
    assert_eq!(
        direct_state["turnState"]["capabilities"]["autoCompaction"],
        "unsupported"
    );
    assert_eq!(
        direct_state["turnState"]["capabilities"]["autoRetry"],
        "unsupported"
    );
    assert_eq!(direct_state["turnState"]["compacting"], false);
}

#[tokio::test]
async fn codex_compaction_items_are_observed() {
    let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
    let (mut backend, log) = started_backend(codex);
    let turn = prompt(&mut backend, &log, "long task").await;
    let mut parser = CodexStreamParser::new();
    let started = parser
        .parse_line(r#"{"method":"item/started","params":{"item":{"id":"cc1","type":"contextCompaction"}}}"#)
        .unwrap();
    for event in &started {
        deliver(&mut backend, Some(turn), event);
    }
    assert_eq!(state(&mut backend)["isCompacting"], true);
    let done = parser
        .parse_line(r#"{"method":"item/completed","params":{"item":{"id":"cc1","type":"contextCompaction"}}}"#)
        .unwrap();
    for event in &done {
        deliver(&mut backend, Some(turn), event);
    }
    let after = state(&mut backend);
    assert_eq!(after["isCompacting"], false);
    assert_eq!(after["turnState"]["lastCompactionAt"], 1_000);
}

#[tokio::test]
async fn a_rate_limit_wait_surfaces_its_reason_in_the_state() {
    let (mut backend, log) = started_backend(CLAUDE);
    let turn = prompt(&mut backend, &log, "go").await;
    deliver(&mut backend, Some(turn), &turn_started(turn));
    for event in claude_events(&[
        r#"{"type":"system","subtype":"api_retry","error":"rate_limit_error: 429 Too Many Requests retry-after-ms=20000","session_id":"sess"}"#,
    ]) {
        deliver(&mut backend, Some(turn), &event);
    }
    let waiting = state(&mut backend);
    assert_eq!(waiting["turnState"]["phase"], "rate_limited");
    assert_eq!(waiting["turnState"]["rateLimit"]["retrying"], true);
    assert_eq!(waiting["turnState"]["rateLimit"]["retryAfterMs"], 20_000);
    assert_eq!(waiting["turnState"]["active"], true);

    // The provider's usage limit ends the turn: the state keeps why.
    for event in claude_events(&[
        r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","resetsAt":1900000000,"utilization":1}}"#,
    ]) {
        deliver(&mut backend, Some(turn), &event);
    }
    deliver(
        &mut backend,
        Some(turn),
        &turn_finished(turn, TurnFinishReason::Error),
    )
    .unwrap();
    let held = state(&mut backend);
    assert_eq!(held["turnState"]["phase"], "rate_limited");
    assert_eq!(
        held["turnState"]["rateLimit"]["code"],
        "account_quota_exhausted"
    );
    assert_eq!(held["turnState"]["rateLimit"]["retrying"], false);
    assert_eq!(held["turnState"]["lastOutcome"], "error");
    // Nothing was sent again by itself.
    assert_eq!(*log.lock().unwrap(), vec!["send:go".to_owned()]);
}

#[tokio::test]
async fn a_stale_generations_late_completion_never_touches_the_current_turn() {
    let (mut backend, log) = started_backend(CLAUDE);
    let first = prompt(&mut backend, &log, "first").await;
    deliver(&mut backend, Some(first), &turn_started(first)).unwrap();
    // The person replaced the running turn.
    let second = prompt(&mut backend, &log, "second").await;
    assert!(second > first);
    deliver(&mut backend, Some(second), &turn_started(second)).unwrap();
    deliver(
        &mut backend,
        Some(second),
        &AgentEvent::TextDelta {
            text: "working".to_owned(),
            block_index: None,
        },
    )
    .unwrap();

    // The first turn's end, its rate limit and its compaction come late: the gate drops each.
    for late in [
        turn_finished(first, TurnFinishReason::Completed),
        AgentEvent::Error {
            code: "rate_limit_error".to_owned(),
            message: "429".to_owned(),
            retryable: true,
        },
        turn_finished(first, TurnFinishReason::Error),
    ] {
        assert!(
            deliver(&mut backend, Some(first), &late).is_none(),
            "{late:?}"
        );
    }
    let now = state(&mut backend);
    assert_eq!(now["turnState"]["turnGeneration"], second);
    assert_eq!(now["turnState"]["active"], true);
    assert_eq!(now["turnState"]["phase"], "responding");
    assert_eq!(now["turnState"]["rateLimit"], Value::Null);
    assert_eq!(now["turnState"]["lastOutcome"], Value::Null);

    // Its own end settles it.
    deliver(
        &mut backend,
        Some(second),
        &turn_finished(second, TurnFinishReason::Completed),
    )
    .unwrap();
    let done = state(&mut backend);
    assert_eq!(done["turnState"]["phase"], "idle");
    assert_eq!(done["turnState"]["lastOutcome"], "completed");
    assert_eq!(
        *log.lock().unwrap(),
        vec!["send:first".to_owned(), "send:second".to_owned()],
        "no turn was sent again"
    );
}

#[tokio::test]
async fn nothing_a_backend_says_after_the_session_stopped_changes_the_state() {
    let (mut backend, log) = started_backend(CLAUDE);
    let turn = prompt(&mut backend, &log, "run").await;
    deliver(&mut backend, Some(turn), &turn_started(turn)).unwrap();
    deliver(
        &mut backend,
        Some(turn),
        &AgentEvent::ToolCallStarted {
            call_id: "toolu_9".to_owned(),
            name: "Bash".to_owned(),
            arguments: Some(Box::new(json!({"command": "sleep 60"}))),
        },
    )
    .unwrap();
    assert_eq!(state(&mut backend)["turnState"]["phase"], "tool_running");

    let _closed = backend.stop();
    let stopped = state(&mut backend);
    assert_eq!(stopped["turnState"]["phase"], "idle");
    assert_eq!(stopped["turnState"]["lastOutcome"], "aborted");

    // The dying process's last words: a completion, output, an approval, a compaction, tagged and untagged.
    for late in [
        turn_finished(turn, TurnFinishReason::Completed),
        AgentEvent::TextDelta {
            text: "late".to_owned(),
            block_index: None,
        },
        AgentEvent::ApprovalRequested {
            request_id: "perm-late".to_owned(),
            tool_name: None,
            summary: String::new(),
            kind: ApprovalKind::Generic,
            payload: None,
        },
        AgentEvent::SessionStateChanged {
            state: crate::agent::SessionLifecycleState::Running,
            detail: Some("compacting".to_owned()),
        },
    ] {
        for tag in [Some(turn), None] {
            if let Some(frames) = deliver(&mut backend, tag, &late) {
                assert!(
                    frames.iter().all(|f| f["method"] != "select"),
                    "no approval card after the stop: {frames:?}"
                );
            }
        }
    }
    let after = state(&mut backend);
    assert_eq!(
        after["turnState"], stopped["turnState"],
        "the late events changed nothing"
    );
    assert_eq!(after["isCompacting"], false);
    assert_eq!(after["isStreaming"], false);
    tokio::task::yield_now().await;
    assert!(
        !log.lock()
            .unwrap()
            .iter()
            .any(|entry| entry.starts_with("send:") && entry != "send:run"),
        "nothing was sent again"
    );
}
