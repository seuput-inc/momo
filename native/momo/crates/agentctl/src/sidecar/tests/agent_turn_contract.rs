//! The honest turn-state contract of a Provider CLI or direct API tab (Item 185 Wave 1B): `get_state` says what the
//! backend's accepted events showed (`turnState`), refuses what Momo cannot do there, and says `null` where the backend
//! is silent. Each case drives the lane's own path: the generation gate (`accept_event`), the translation that feeds the
//! observer (`translate_event`), and `dispatch_command` for `get_state`, `compact`, `prompt` and `abort`.

use std::sync::atomic::{AtomicBool, Ordering};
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

/// A backend that logs, in order, every prompt, decision and interrupt it gets; `answers`: it holds approvals for the
/// person (a CLI), or answers them by itself (a direct API tab's policy).
struct LoggingAdapter {
    backend: BackendId,
    log: Arc<StdMutex<Vec<String>>>,
    answers: bool,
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
        self.log.lock().unwrap().push(match input.compact {
            Some(focus) => format!("compact:{focus}"),
            None => format!("send:{}", input.prompt),
        });
        Box::pin(async { Ok(()) })
    }

    fn steer<'a>(
        &'a self,
        _session: &'a AgentSession,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("steer:{}", input.prompt));
        Box::pin(async { Ok(()) })
    }

    fn interrupt_for_steer(&self, _session: &AgentSession, _turn_gen: u64) -> bool {
        if self.backend != BackendId::ProviderCli(ProviderCliKind::Antigravity) {
            return false;
        }
        self.log.lock().unwrap().push("yield".into());
        true
    }

    fn interrupt<'a>(
        &'a self,
        _session: &'a AgentSession,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.log.lock().unwrap().push("interrupt".to_owned());
        Box::pin(async { Ok(()) })
    }

    fn answers_approvals(&self) -> bool {
        self.answers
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
    started_backend_answering(backend_id, true)
}

fn started_backend_answering(
    backend_id: BackendId,
    answers: bool,
) -> (AgentBackend, Arc<StdMutex<Vec<String>>>) {
    let log = Arc::new(StdMutex::new(Vec::new()));
    let mut backend = AgentBackend::new(backend_id, None, None, None);
    let (_events_tx, events_rx) = mpsc::channel(1);
    let caps = AgentCapabilities::provider_cli(ProviderCliKind::ClaudeCode);
    backend.active = Some(ActiveAgent {
        adapter: Arc::new(LoggingAdapter {
            backend: backend_id,
            log: Arc::clone(&log),
            answers,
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
    dispatch_for(backend, command, None)
}

/// [`dispatch`] for a caller waiting on `reply`.
fn dispatch_for(
    backend: &mut AgentBackend,
    command: Value,
    mut reply: Option<tokio::sync::oneshot::Sender<Result<(), crate::server::Fault>>>,
) -> (
    Result<DispatchOutcome, crate::server::Fault>,
    mpsc::UnboundedReceiver<Msg>,
) {
    let (inbox, rx) = mpsc::unbounded_channel();
    let result = backend.dispatch_command(
        &command.to_string(),
        "tab",
        "/repo",
        1,
        1,
        1_000,
        inbox,
        &mut reply,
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

#[tokio::test]
async fn native_queue_is_shared_by_the_three_cli_backends_and_moves_only_the_selected_entry() {
    for provider in [
        ProviderCliKind::ClaudeCode,
        ProviderCliKind::Codex,
        ProviderCliKind::Antigravity,
    ] {
        let (mut backend, log) = started_backend(BackendId::ProviderCli(provider));
        prompt(&mut backend, &log, "first").await;
        let (tx, _rx) = mpsc::unbounded_channel();
        let immediate = |backend: &mut AgentBackend, seq, request: Value| {
            let result = backend
                .dispatch_request(
                    &request,
                    "tab",
                    "/repo",
                    seq,
                    1,
                    1000,
                    tx.clone(),
                    &mut None,
                    true,
                )
                .unwrap();
            let DispatchOutcome::Immediate(response) = result else {
                panic!("expected immediate response")
            };
            response["data"].clone()
        };
        immediate(
            &mut backend,
            2,
            json!({"type":"follow_up","message":"same"}),
        );
        immediate(
            &mut backend,
            3,
            json!({"type":"prompt","message":"same","streamingBehavior":"followUp"}),
        );
        let snapshot = immediate(&mut backend, 4, json!({"type":"get_queue"}));
        let rows = snapshot["followUp"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0]["id"], rows[1]["id"]);
        let frame = backend.take_outbox().pop().unwrap();
        assert_eq!(frame["type"], "queue_update");
        assert_eq!(frame["followUp"], snapshot["followUp"]);
        assert_eq!(log.lock().unwrap().as_slice(), ["send:first"]);
        immediate(
            &mut backend,
            5,
            json!({"type":"queue_remove","queueId":rows[0]["id"]}),
        );
        let (result, mut rx) = dispatch(
            &mut backend,
            json!({"type":"queue_move","queueId":rows[1]["id"],"toLane":"steering","toIndex":10}),
        );
        assert!(matches!(result, Ok(DispatchOutcome::Deferred)));
        while let Some(msg) = rx.recv().await {
            if let Msg::AgentCommandDone {
                seq, mut result, ..
            } = msg
            {
                backend.settle_promotion(seq, &mut result);
                assert_eq!(result.unwrap()["command"], "queue_move");
                break;
            }
        }
        assert_eq!(log.lock().unwrap().as_slice(), ["send:first", "steer:same"]);
        assert_eq!(
            backend.queue_snapshot(),
            json!({"steering":[],"followUp":[]})
        );
    }
}

/// The composer's ✎ and ↑ on a non-OMP tab's queue: an edit changes the queued text in place (attachments stay, a
/// message left empty is refused), and a dequeue hands the newest queued message back unsent; omp's bridge does both
/// for omp (`composer.dequeue`, `queue_commands.rs`).
#[tokio::test]
async fn a_non_omp_queue_edits_in_place_and_dequeues_the_newest_message() {
    let (mut backend, log) = started_backend(CLAUDE);
    prompt(&mut backend, &log, "first").await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let answer = |backend: &mut AgentBackend, seq, request: Value| {
        backend
            .dispatch_request(
                &request,
                "tab",
                "/repo",
                seq,
                1,
                1000,
                tx.clone(),
                &mut None,
                true,
            )
            .map(|outcome| match outcome {
                DispatchOutcome::Immediate(response) => response["data"].clone(),
                _ => panic!("expected immediate response"),
            })
    };
    answer(
        &mut backend,
        2,
        json!({"type":"follow_up","message":"older"}),
    )
    .unwrap();
    answer(
        &mut backend,
        3,
        json!({"type":"follow_up","message":"newer"}),
    )
    .unwrap();
    let rows = answer(&mut backend, 4, json!({"type":"get_queue"})).unwrap()["followUp"].clone();
    backend.take_outbox();

    let edited = answer(
        &mut backend,
        5,
        json!({"type":"queue_edit","queueId":rows[0]["id"],"text":"older, edited"}),
    )
    .unwrap();
    assert_eq!(edited, json!({"updated":true}));
    let frame = backend.take_outbox().pop().expect("the edit is broadcast");
    assert_eq!(frame["type"], "queue_update");
    assert_eq!(frame["followUp"][0]["text"], "older, edited");
    assert_eq!(frame["followUp"][0]["id"], rows[0]["id"], "edited in place");
    let empty = answer(
        &mut backend,
        6,
        json!({"type":"queue_edit","queueId":rows[0]["id"],"text":"  "}),
    )
    .expect_err("a text-only message left empty");
    assert_eq!(empty.code, "queue_error");

    let popped = answer(&mut backend, 7, json!({"type":"dequeue"})).unwrap();
    assert_eq!(popped["text"], "newer");
    assert_eq!(popped["mode"], "followUp");
    let popped = answer(&mut backend, 8, json!({"type":"dequeue"})).unwrap();
    assert_eq!(popped["text"], "older, edited");
    assert_eq!(
        answer(&mut backend, 9, json!({"type":"dequeue"})).unwrap(),
        Value::Null
    );
    assert_eq!(
        backend.queue_snapshot(),
        json!({"steering":[],"followUp":[]})
    );
    // Nothing queued was sent meanwhile.
    assert_eq!(log.lock().unwrap().as_slice(), ["send:first"]);
}

#[tokio::test]
async fn fallback_instructions_keep_their_order_and_images_through_dequeue_clear_and_stop() {
    let (mut backend, log) = started_backend(CLAUDE);
    prompt(&mut backend, &log, "first").await;
    let immediate = |backend: &mut AgentBackend, command| {
        let (Ok(DispatchOutcome::Immediate(response)), _) = dispatch(backend, command) else {
            panic!("expected a queue response")
        };
        response["data"].clone()
    };
    let images = json!([{"type":"image","mimeType":"image/png","data":"AQ=="}]);
    // The two backend responses arrived in reverse order.
    backend.enqueue_instruction(json!({"message":"second"}), 3, 102);
    backend.enqueue_instruction(json!({"message":"first","images":images}), 2, 103);
    immediate(&mut backend, json!({"type":"follow_up","message":"later"}));
    let popped = immediate(&mut backend, json!({"type":"dequeue"}));
    assert_eq!(popped["text"], "second");
    assert_eq!(popped["mode"], "steering");
    let cleared = immediate(
        &mut backend,
        json!({"type":"queue_clear","lane":"followUp"}),
    );
    assert_eq!(cleared["removed"], 1);
    assert_eq!(backend.queue_snapshot()["steering"][0]["text"], "first");
    let (result, mut rx) = dispatch(&mut backend, json!({"type":"abort_and_restore_queue"}));
    assert!(matches!(result, Ok(DispatchOutcome::Deferred)));
    let Some(Msg::AgentCommandDone {
        result: Ok(ack), ..
    }) = rx.recv().await
    else {
        panic!("expected a stop response")
    };
    assert_eq!(
        ack["data"],
        json!({"steering":[{"text":"first","images":images}],"followUp":[]})
    );
    assert!(backend.judge.queue.is_empty());
    assert_eq!(log.lock().unwrap().as_slice(), ["send:first", "interrupt"]);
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
    assert!(!backend.may_sleep());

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
async fn a_state_query_during_compaction_reflects_it_and_a_running_turn_is_never_compacted_by_hand()
{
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
    assert_eq!(during["turnState"]["capabilities"]["compact"], "supported");
    assert_eq!(
        during["turnState"]["capabilities"]["autoCompaction"],
        "unknown"
    );

    // Momo's own `compact` waits for no turn: never an answer that says it compacted.
    let (refused, _rx) = dispatch(&mut backend, json!({"type": "compact", "id": "c-1"}));
    let fault = refused.expect_err("compact is refused");
    assert_eq!(fault.code, "session_busy");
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
    // Momo compacts its chat by moving it to a new agy conversation, so a request is taken.
    assert_eq!(
        agy_state["turnState"]["capabilities"]["compact"],
        "supported"
    );
    let (mut pty, _log) = started_backend(BackendId::ProviderCli(ProviderCliKind::GenericPty));
    assert_eq!(
        state(&mut pty)["turnState"]["capabilities"]["compact"],
        "unsupported"
    );
    let (refused, _rx) = dispatch(&mut pty, json!({"type": "compact"}));
    let fault = refused.expect_err("a bare terminal takes no compaction from outside");
    assert_eq!(fault.code, "unsupported_capability");
    assert!(
        fault.message.contains("nothing was compacted"),
        "{}",
        fault.message
    );
}

/// Ends `turn` as the lane does (`on_agent_event`), which tells a running prompt from an idle chat.
fn finish(backend: &mut AgentBackend, turn: u64) {
    let event = turn_finished(turn, TurnFinishReason::Completed);
    deliver(backend, Some(turn), &event);
    let active = backend.active.as_ref().unwrap();
    active.streaming.store(false, Ordering::Relaxed);
    backend.take_outbox();
}

/// Sends `compact` through the lane of a chat that holds a message: the turn the backend was given.
async fn compact(backend: &mut AgentBackend, log: &Arc<StdMutex<Vec<String>>>, focus: &str) -> u64 {
    let command = json!({"type": "compact", "id": "c1", "customInstructions": focus});
    let (result, _rx) = dispatch(backend, command);
    match result {
        Ok(DispatchOutcome::Deferred) => {}
        Ok(_) => panic!("answered before it ran"),
        Err(fault) => panic!("{}: {}", fault.code, fault.message),
    }
    let asked = format!("compact:{}", focus.trim());
    while !log.lock().unwrap().contains(&asked) {
        tokio::task::yield_now().await;
    }
    state(backend)["turnState"]["turnGeneration"]
        .as_u64()
        .expect("a compaction is a turn of its own")
}

/// The answer and the closing frame of a compaction whose backend said `events`.
fn compacted(backend: &mut AgentBackend, turn: u64, events: &[AgentEvent]) -> (Value, Value) {
    let mut frames = backend.take_outbox();
    let mut answer = None;
    for event in events {
        assert!(backend.accept_event(Some(turn), event).is_some());
        assert!(backend.is_compact_turn(turn));
        let (heard, done) = backend.on_compact_event(event, 2_000);
        frames.extend(heard);
        answer = done.map(|done| done.result.unwrap());
    }
    let of = |kind: &str| {
        frames
            .iter()
            .filter(|f| f["type"] == kind)
            .collect::<Vec<_>>()
    };
    assert_eq!(of("manual_compaction_start").len(), 1, "{frames:?}");
    // A chat of its own row hears no automatic compaction beside it.
    assert!(of("auto_compaction_start").is_empty() && of("auto_compaction_end").is_empty());
    let ends = of("manual_compaction_end");
    assert_eq!(ends.len(), 1, "{frames:?}");
    assert_eq!(ends[0]["transcriptRewritten"], false);
    (
        answer.expect("its end answers the command"),
        ends[0].clone(),
    )
}

/// The composer is not the only sender: a phone, the CLI or another window may send the command as a message.
#[tokio::test]
async fn a_typed_compact_command_compacts_whoever_sends_it_and_never_reaches_the_model() {
    for kind in ["prompt", "steer", "follow_up"] {
        let (mut backend, log) = started_backend(CLAUDE);
        let first = prompt(&mut backend, &log, "hello").await;
        // A running turn is neither steered with the command nor followed by it.
        let typed = json!({"type": kind, "id": "p", "message": "/compact  soft wording only "});
        let (busy, _rx) = dispatch(&mut backend, typed.clone());
        assert_eq!(busy.expect_err("a turn runs").code, "session_busy");
        finish(&mut backend, first);
        let said = state(&mut backend)["messageCount"].clone();

        let (sent, _rx) = dispatch(&mut backend, typed);
        let Ok(DispatchOutcome::Immediate(answer)) = sent else {
            panic!("accepted at once")
        };
        assert_eq!(answer["success"], true);
        assert_eq!(answer["command"], kind);
        assert_eq!(answer["id"], "p");
        while log.lock().unwrap().len() < 2 {
            tokio::task::yield_now().await;
        }
        assert_eq!(log.lock().unwrap()[1], "compact:soft wording only");
        let state = state(&mut backend);
        assert_eq!(state["isCompacting"], true);
        assert_eq!(state["messageCount"], said);
    }

    // Another word is a message as it is.
    let (mut backend, log) = started_backend(CLAUDE);
    let first = prompt(&mut backend, &log, "hello").await;
    finish(&mut backend, first);
    prompt(&mut backend, &log, "/compactor x").await;
    assert!(!backend.compacts_on_request());

    // An agent that takes no such request says so instead of reading the command as words.
    let (mut pty, log) = started_backend(BackendId::ProviderCli(ProviderCliKind::GenericPty));
    let (sent, _rx) = dispatch(&mut pty, json!({"type": "prompt", "message": "/compact"}));
    assert_eq!(sent.expect_err("refused").code, "unsupported_capability");
    assert!(log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_compaction_the_person_asks_for_is_no_turn_of_the_conversation() {
    use crate::agent::turn_state::NOTHING_TO_COMPACT;
    use crate::agent::types::TokenUsage;
    for backend_id in [
        CLAUDE,
        BackendId::ProviderCli(ProviderCliKind::Codex),
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::DirectApi(DirectApiProvider::OpenAi),
    ] {
        let (mut backend, log) = started_backend(backend_id);
        // Nothing was said yet, so no backend is asked.
        let (empty, _rx) = dispatch(&mut backend, json!({"type": "compact", "id": "c0"}));
        let Ok(DispatchOutcome::Immediate(empty)) = empty else {
            panic!("an empty chat answers at once")
        };
        assert_eq!(empty["success"], false);
        assert_eq!(empty["error"], "Nothing to compact yet");

        let first = prompt(&mut backend, &log, "hello").await;
        let call = AgentEvent::Usage {
            usage: TokenUsage {
                input_tokens: 90_000,
                output_tokens: 5,
                context_tokens: Some(90_005),
                compact_at: Some(150_000),
                ..TokenUsage::default()
            },
        };
        deliver(&mut backend, Some(first), &call);
        finish(&mut backend, first);
        let said = state(&mut backend)["messageCount"].clone();

        let turn = compact(&mut backend, &log, " keep the API names ").await;
        assert_ne!(turn, first);
        let during = state(&mut backend);
        assert_eq!(during["isCompacting"], true);
        assert_eq!(during["turnState"]["phase"], "compacting");
        // A second one waits for no answer it could never get.
        let (twice, _rx) = dispatch(&mut backend, json!({"type": "compact", "id": "c2"}));
        assert_eq!(twice.expect_err("one runs").code, "session_busy");
        // A message meanwhile waits: it neither joins nor replaces the compaction.
        for kind in ["prompt", "steer"] {
            let (sent, _rx) = dispatch(&mut backend, json!({"type": kind, "message": kind}));
            assert!(sent.is_ok(), "{kind}");
        }
        tokio::task::yield_now().await;
        assert_eq!(log.lock().unwrap().len(), 2);
        let queue = |backend: &mut AgentBackend, command: &str| {
            let Ok(DispatchOutcome::Immediate(answer)) =
                dispatch(backend, json!({"type": command})).0
            else {
                panic!("the queue answers at once")
            };
            answer["data"].to_string()
        };
        let waiting = queue(&mut backend, "get_queue");
        assert!(waiting.contains("\"text\":\"prompt\"") && waiting.contains("\"text\":\"steer\""));
        queue(&mut backend, "queue_clear");

        let summary = AgentEvent::Usage {
            usage: TokenUsage {
                input_tokens: 90_100,
                output_tokens: 700,
                ..TokenUsage::default()
            },
        };
        let left = AgentEvent::Usage {
            usage: TokenUsage::left_by_compaction(12_000),
        };
        let (answer, end) = compacted(
            &mut backend,
            turn,
            &[
                turn_started(turn),
                compaction("compacting"),
                summary,
                compaction("compacted"),
                left,
                turn_finished(turn, TurnFinishReason::Completed),
            ],
        );
        assert_eq!(answer["success"], true);
        assert_eq!(answer["data"]["compacted"], true);
        assert!(end["result"].is_object());
        assert_eq!(
            (&end["aborted"], &end["skipped"]),
            (&json!(false), &json!(false))
        );
        let after = state(&mut backend);
        assert_eq!(after["isCompacting"], false);
        assert_eq!(after["isStreaming"], false);
        assert_eq!(after["turnState"]["lastCompactionAt"], 2_000);
        assert_eq!(after["messageCount"], said);
        assert_eq!(after["contextUsage"]["tokens"], 12_000);
        assert_eq!(after["contextUsage"]["anchored"], false);
        assert_eq!(after["contextUsage"]["compactAt"], 150_000);

        // Nothing to fold is no failure, and a failure says what the backend said.
        for (code, message, skipped) in [
            (NOTHING_TO_COMPACT, "No messages to compact", true),
            ("provider", "The model is overloaded", false),
        ] {
            log.lock().unwrap().clear();
            let turn = compact(&mut backend, &log, "").await;
            let error = AgentEvent::Error {
                code: code.into(),
                message: message.into(),
                retryable: false,
            };
            let reason = if skipped {
                TurnFinishReason::Completed
            } else {
                TurnFinishReason::Error
            };
            let (answer, end) =
                compacted(&mut backend, turn, &[error, turn_finished(turn, reason)]);
            assert_eq!(answer["success"], false);
            assert_eq!(end["skipped"], skipped);
            assert_eq!(end["result"], Value::Null);
            if skipped {
                assert_eq!(answer["error"], "Nothing to compact yet");
                assert_eq!(end["errorMessage"], Value::Null);
            } else {
                assert_eq!(answer["error"], message);
                assert_eq!(end["errorMessage"], message);
            }
            assert_eq!(state(&mut backend)["isCompacting"], false);
        }
    }
}

#[tokio::test]
async fn stop_ends_the_compaction_the_person_asked_for_and_nothing_else() {
    for stop in ["abort", "abort_maintenance"] {
        let (mut backend, log) = started_backend(CLAUDE);
        let first = prompt(&mut backend, &log, "hello").await;
        // `abort_maintenance` never stops the turn that answers the person.
        if stop == "abort_maintenance" {
            let (kept, _rx) = dispatch(&mut backend, json!({"type": stop}));
            assert!(kept.is_ok());
            tokio::task::yield_now().await;
            assert_eq!(*log.lock().unwrap(), ["send:hello"]);
        }
        finish(&mut backend, first);
        let turn = compact(&mut backend, &log, "").await;
        let (stopped, _rx) = dispatch(&mut backend, json!({"type": stop}));
        assert!(stopped.is_ok(), "{stop}");
        while log.lock().unwrap().last().map(String::as_str) != Some("interrupt") {
            tokio::task::yield_now().await;
        }
        let (answer, end) = compacted(
            &mut backend,
            turn,
            &[turn_finished(turn, TurnFinishReason::Interrupted)],
        );
        assert_eq!(answer["code"], "aborted", "{stop}");
        assert_eq!(end["aborted"], true);
        assert_eq!(end["errorMessage"], Value::Null);
        assert_eq!(state(&mut backend)["isCompacting"], false);

        // A session that ends under one closes its row.
        compact(&mut backend, &log, "again").await;
        backend.take_outbox();
        let frames = backend.stop();
        let ends = frames
            .iter()
            .filter(|f| f["type"] == "manual_compaction_end");
        assert_eq!(ends.count(), 1, "{frames:?}");
        assert!(!frames.iter().any(|f| f["type"] == "auto_compaction_end"));
        assert!(!backend.compacts_on_request());
    }
}

#[tokio::test]
async fn a_new_conversation_waits_for_the_compaction_of_the_old_one() {
    for backend_id in [
        CLAUDE,
        BackendId::ProviderCli(ProviderCliKind::Codex),
        BackendId::DirectApi(DirectApiProvider::Anthropic),
    ] {
        let (mut backend, log) = started_backend(backend_id);
        let first = prompt(&mut backend, &log, "hello").await;
        finish(&mut backend, first);
        let turn = compact(&mut backend, &log, "").await;
        let refused = backend.begin_new_session().unwrap_err();
        assert_eq!(refused.code, "busy");
        // The refusal touched nothing: the compaction still ends as itself, and then the new one may begin.
        let (answer, end) = compacted(
            &mut backend,
            turn,
            &[
                AgentEvent::SessionStateChanged {
                    state: crate::agent::SessionLifecycleState::Running,
                    detail: Some("compacted".to_owned()),
                },
                turn_finished(turn, TurnFinishReason::Completed),
            ],
        );
        assert_eq!(answer["success"], true);
        assert_eq!(end["result"]["source"], "backend");
        assert!(!backend.compacts_on_request());
        backend.begin_new_session().unwrap();
        assert!(backend.transcript.extract_history_messages().is_empty());
    }
}

/// The window that asked stopped waiting (its command timed out): the compaction still ends for every open chat, and
/// the conversation goes on.
#[tokio::test]
async fn a_compaction_whose_caller_stopped_waiting_still_closes_its_row() {
    for (reason, compacts) in [
        (TurnFinishReason::Completed, true),
        (TurnFinishReason::Error, false),
    ] {
        let (mut backend, log) = started_backend(CLAUDE);
        let first = prompt(&mut backend, &log, "hello").await;
        finish(&mut backend, first);
        let (reply, waiting) = tokio::sync::oneshot::channel();
        let asked = json!({"type": "compact", "id": "c1"});
        let (sent, _rx) = dispatch_for(&mut backend, asked, Some(reply));
        assert!(matches!(sent, Ok(DispatchOutcome::Deferred)));
        drop(waiting);
        let turn = state(&mut backend)["turnState"]["turnGeneration"]
            .as_u64()
            .unwrap();
        assert_eq!(state(&mut backend)["isCompacting"], true);

        let mut events = Vec::new();
        if compacts {
            events.push(compaction("compacted"));
        }
        events.push(turn_finished(turn, reason));
        let (_, end) = compacted(&mut backend, turn, &events);
        assert_eq!(end["result"].is_object(), compacts, "{end}");
        assert_eq!(state(&mut backend)["isCompacting"], false);
        assert!(!backend.compacts_on_request());
        prompt(&mut backend, &log, "next").await;
    }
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
    // B8: when the limit resets, as Claude Code said it, not a static message.
    assert_eq!(
        held["turnState"]["rateLimit"]["resetsAtMs"],
        1_900_000_000_000_u64
    );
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

fn approval(request_id: &str) -> AgentEvent {
    AgentEvent::ApprovalRequested {
        request_id: request_id.to_owned(),
        tool_name: Some("Bash".to_owned()),
        summary: "rm -rf build".to_owned(),
        kind: ApprovalKind::CommandExecution,
        payload: None,
    }
}

fn compaction(detail: &str) -> AgentEvent {
    AgentEvent::SessionStateChanged {
        state: crate::agent::SessionLifecycleState::Running,
        detail: Some(detail.to_owned()),
    }
}

/// A typed instruction arriving locally or through the host joins the same turn, even with an
/// admitted auto-effort prompt and an explicit follow-up already waiting.
#[tokio::test]
async fn steers_do_not_replace_turns_or_close_pending_approvals() {
    for request in [
        json!({"type":"steer","message":"check tests"}),
        json!({"type":"prompt","streamingBehavior":"steer","message":"check tests"}),
    ] {
        let (mut backend, log) = started_backend(CLAUDE);
        let first = prompt(&mut backend, &log, "first").await;
        deliver(&mut backend, Some(first), &turn_started(first)).unwrap();
        deliver(&mut backend, Some(first), &approval("perm-a")).unwrap();
        let before = state(&mut backend);
        backend.judge.admitted = Some((first, "turn-1".into()));
        let (queued, _) = dispatch(&mut backend, json!({"type":"follow_up","message":"later"}));
        assert!(matches!(queued, Ok(DispatchOutcome::Immediate(_))));
        let (result, mut rx) = dispatch(&mut backend, request.clone());
        assert!(matches!(result, Ok(DispatchOutcome::Deferred)));
        let Some(Msg::AgentPromptTurn { turn_gen, .. }) = rx.recv().await else {
            panic!("expected original turn")
        };
        assert_eq!(turn_gen, first);
        let Some(Msg::AgentCommandDone {
            result: Ok(ack), ..
        }) = rx.recv().await
        else {
            panic!("expected acceptance")
        };
        assert_eq!(ack["command"], request["type"]);
        assert_eq!(
            log.lock().unwrap().as_slice(),
            ["send:first", "steer:check tests"]
        );
        assert_eq!(backend.queue_snapshot()["followUp"][0]["text"], "later");
        let now = state(&mut backend);
        assert_eq!(now["turnState"]["turnId"], before["turnState"]["turnId"]);
        assert_eq!(now["turnState"]["pendingApprovals"], 1);
        assert_eq!(now["turnState"]["phase"], "awaiting_approval");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_steers_reach_the_adapter_in_lane_order_once() {
    for provider in [ProviderCliKind::Codex, ProviderCliKind::ClaudeCode] {
        let (mut backend, log) = started_backend(BackendId::ProviderCli(provider));
        let turn = prompt(&mut backend, &log, "start").await;
        deliver(&mut backend, Some(turn), &turn_started(turn)).unwrap();
        let mut pending = Vec::new();
        let mut expected = vec!["send:start".to_owned()];
        for i in 0..20 {
            let request = if i % 2 == 0 {
                json!({"type":"steer","message":i.to_string()})
            } else {
                json!({"type":"prompt","streamingBehavior":"steer","message":i.to_string()})
            };
            let (result, rx) = dispatch(&mut backend, request);
            assert!(matches!(result, Ok(DispatchOutcome::Deferred)));
            pending.push(rx);
            expected.push(format!("steer:{i}"));
        }
        for mut rx in pending {
            assert!(
                matches!(rx.recv().await, Some(Msg::AgentPromptTurn {turn_gen,..}) if turn_gen == turn)
            );
            assert!(matches!(
                rx.recv().await,
                Some(Msg::AgentCommandDone { result: Ok(_), .. })
            ));
        }
        assert_eq!(*log.lock().unwrap(), expected);
        assert!(backend.judge.queue.is_empty());
    }
}

async fn responding_acp() -> (AgentBackend, Arc<StdMutex<Vec<String>>>, u64) {
    let provider = ProviderCliKind::Antigravity;
    let (mut backend, log) = started_backend(BackendId::ProviderCli(provider));
    backend.active.as_mut().unwrap().capabilities = AgentCapabilities::provider_cli(provider);
    let turn = prompt(&mut backend, &log, "start").await;
    deliver(&mut backend, Some(turn), &turn_started(turn)).unwrap();
    deliver(
        &mut backend,
        Some(turn),
        &AgentEvent::TextDelta {
            text: "part".into(),
            block_index: None,
        },
    )
    .unwrap();
    (backend, log, turn)
}

#[tokio::test]
async fn acp_steer_never_cancels_a_pending_approval() {
    let (mut backend, log, turn) = responding_acp().await;
    deliver(&mut backend, Some(turn), &approval("ask")).unwrap();
    let (result, _) = dispatch(&mut backend, json!({"type":"steer","message":"redirect"}));
    assert!(matches!(result, Ok(DispatchOutcome::Immediate(_))));
    assert_eq!(backend.queue_snapshot()["steering"][0]["text"], "redirect");
    assert_eq!(log.lock().unwrap().as_slice(), ["send:start"]);
    assert_eq!(state(&mut backend)["turnState"]["pendingApprovals"], 1);
}

#[tokio::test]
async fn acp_promoting_an_explicit_followup_replaces_the_reply_once() {
    let (mut backend, log, _) = responding_acp().await;
    let (result, _) = dispatch(&mut backend, json!({"type":"follow_up","message":"later"}));
    assert!(matches!(result, Ok(DispatchOutcome::Immediate(_))));
    let row = backend.queue_snapshot()["followUp"][0].clone();
    assert_eq!(log.lock().unwrap().as_slice(), ["send:start"]);
    let (result, mut rx) = dispatch(
        &mut backend,
        json!({"type":"queue_move","queueId":row["id"],"toLane":"steering"}),
    );
    assert!(matches!(result, Ok(DispatchOutcome::Deferred)));
    let Some(Msg::AgentCommandDone {
        seq, mut result, ..
    }) = rx.recv().await
    else {
        panic!("expected a replacement acknowledgement");
    };
    backend.settle_promotion(seq, &mut result);
    assert_eq!(result.unwrap()["command"], "queue_move");
    assert_eq!(
        log.lock().unwrap().as_slice(),
        ["send:start", "yield", "send:later"]
    );
    assert!(backend.judge.queue.is_empty());
}

#[tokio::test]
async fn acp_steers_replace_running_tools_before_any_result_and_leave_followups_alone() {
    for request in [
        json!({"type":"steer","message":"redirect"}),
        json!({"type":"prompt","streamingBehavior":"steer","message":"redirect"}),
    ] {
        let (mut backend, log, turn) = responding_acp().await;
        for id in ["a", "b"] {
            deliver(
                &mut backend,
                Some(turn),
                &AgentEvent::ToolCallStarted {
                    call_id: id.into(),
                    name: "momo_session_open".into(),
                    arguments: None,
                },
            )
            .unwrap();
        }
        let (queued, _) = dispatch(&mut backend, json!({"type":"follow_up","message":"later"}));
        assert!(matches!(queued, Ok(DispatchOutcome::Immediate(_))));
        backend.take_outbox();
        let (result, mut rx) = dispatch(&mut backend, request.clone());
        assert!(matches!(result, Ok(DispatchOutcome::Deferred)));
        let next = backend.current_turn_gen();
        assert_eq!(next, turn + 1);
        let frames = backend.take_outbox();
        assert!(!frames.iter().any(|frame| frame["type"] == "queue_update"));
        assert_eq!(
            frames
                .iter()
                .filter(|frame| frame["type"] == "message_end"
                    && frame["message"]["role"] == "user"
                    && frame["message"]["content"][0]["text"] == "redirect")
                .count(),
            1,
            "{frames:?}"
        );
        let Some(Msg::AgentCommandDone {
            result: Ok(ack), ..
        }) = rx.recv().await
        else {
            panic!("replacement must not wait for any tool or terminal event")
        };
        assert_eq!(ack["command"], request["type"]);
        assert_eq!(
            log.lock().unwrap().as_slice(),
            ["send:start", "yield", "send:redirect"]
        );
        assert!(
            deliver(
                &mut backend,
                Some(turn),
                &turn_finished(turn, TurnFinishReason::Interrupted)
            )
            .is_none()
        );
        let started = deliver(&mut backend, Some(next), &turn_started(next)).unwrap();
        assert!(
            !started
                .iter()
                .any(|frame| frame["message"]["role"] == "user")
        );
        assert_eq!(backend.queue_snapshot()["steering"], json!([]));
        assert_eq!(backend.queue_snapshot()["followUp"][0]["text"], "later");
    }
}

/// B7: a direct API tab's Ask policy with no card denies the call by itself and the turn streams on: the state never
/// says it waits on an approval, and the denied call's result clears anything it held.
#[tokio::test]
async fn a_tool_the_backend_denied_by_itself_never_holds_the_turn_in_awaiting_approval() {
    let direct = BackendId::DirectApi(DirectApiProvider::Anthropic);
    let (mut backend, log) = started_backend_answering(direct, false);
    let turn = prompt(&mut backend, &log, "edit the file").await;
    deliver(&mut backend, Some(turn), &turn_started(turn)).unwrap();
    deliver(&mut backend, Some(turn), &approval("tu_1")).unwrap();
    let asked = state(&mut backend);
    assert_ne!(asked["turnState"]["phase"], "awaiting_approval");
    assert_eq!(asked["turnState"]["pendingApprovals"], 0);
    deliver(
        &mut backend,
        Some(turn),
        &AgentEvent::ToolCallFinished {
            call_id: "tu_1".to_owned(),
            name: Some("write_file".to_owned()),
            output: Some("approval_required".to_owned()),
            is_error: true,
        },
    )
    .unwrap();
    deliver(
        &mut backend,
        Some(turn),
        &AgentEvent::TextDelta {
            text: "I could not edit it.".to_owned(),
            block_index: None,
        },
    )
    .unwrap();
    let streaming = state(&mut backend);
    assert_eq!(streaming["turnState"]["phase"], "responding");
    assert_eq!(streaming["turnState"]["pendingApprovals"], 0);

    // A held approval (a CLI's card) is cleared by its call's result too, never left behind.
    let (mut cli, cli_log) = started_backend(CLAUDE);
    let cli_turn = prompt(&mut cli, &cli_log, "run").await;
    deliver(&mut cli, Some(cli_turn), &turn_started(cli_turn)).unwrap();
    deliver(&mut cli, Some(cli_turn), &approval("toolu_7")).unwrap();
    assert_eq!(state(&mut cli)["turnState"]["pendingApprovals"], 1);
    deliver(
        &mut cli,
        Some(cli_turn),
        &AgentEvent::ToolCallFinished {
            call_id: "toolu_7".to_owned(),
            name: None,
            output: Some("denied".to_owned()),
            is_error: true,
        },
    )
    .unwrap();
    assert_eq!(state(&mut cli)["turnState"]["pendingApprovals"], 0);
}

/// A terminal Direct API 429 reports the provider's wait after internal retries are exhausted.
#[tokio::test]
async fn a_direct_api_429_reports_its_wait_and_never_retrying() {
    let direct = BackendId::DirectApi(DirectApiProvider::Anthropic);
    let (mut backend, log) = started_backend_answering(direct, false);
    let turn = prompt(&mut backend, &log, "go").await;
    deliver(&mut backend, Some(turn), &turn_started(turn)).unwrap();
    let error = crate::agent::backends::direct_api::provider_http_error(
        429,
        r#"{"type":"error","error":{"type":"rate_limit_error"}}"#,
        Some(30_000),
    );
    deliver(
        &mut backend,
        Some(turn),
        &AgentEvent::Error {
            code: error.code().to_owned(),
            message: error.to_string(),
            retryable: error.is_retryable(),
        },
    )
    .unwrap();
    let limited = state(&mut backend);
    assert_eq!(limited["turnState"]["phase"], "rate_limited");
    assert_eq!(limited["turnState"]["rateLimit"]["retrying"], false);
    assert_eq!(limited["turnState"]["rateLimit"]["retryAfterMs"], 30_000);
    deliver(
        &mut backend,
        Some(turn),
        &turn_finished(turn, TurnFinishReason::Error),
    )
    .unwrap();
    let ended = state(&mut backend);
    assert_eq!(ended["turnState"]["phase"], "rate_limited");
    assert_eq!(ended["turnState"]["rateLimit"]["retrying"], false);
    assert_eq!(ended["turnState"]["rateLimit"]["retryAfterMs"], 30_000);
    assert_eq!(ended["turnState"]["active"], false);

    // A CLI that was retrying by itself is not retrying once its turn ended on the limit.
    let (mut cli, cli_log) = started_backend(CLAUDE);
    let cli_turn = prompt(&mut cli, &cli_log, "go").await;
    deliver(&mut cli, Some(cli_turn), &turn_started(cli_turn)).unwrap();
    for event in claude_events(&[
        r#"{"type":"system","subtype":"api_retry","error":"rate_limit_error: 429 retry-after-ms=20000","session_id":"sess"}"#,
    ]) {
        deliver(&mut cli, Some(cli_turn), &event);
    }
    assert_eq!(state(&mut cli)["turnState"]["rateLimit"]["retrying"], true);
    deliver(
        &mut cli,
        Some(cli_turn),
        &turn_finished(cli_turn, TurnFinishReason::Error),
    )
    .unwrap();
    let cli_ended = state(&mut cli);
    assert_eq!(cli_ended["turnState"]["rateLimit"]["retrying"], false);
    assert_eq!(cli_ended["turnState"]["rateLimit"]["retryAfterMs"], 20_000);
    assert_eq!(
        *log.lock().unwrap(),
        vec!["send:go".to_owned()],
        "nothing re-sent"
    );
}

/// B9: a replaced turn's late compaction notification never marks the turn that runs now as compacting.
#[tokio::test]
async fn a_replaced_turns_late_compaction_never_marks_the_current_turn() {
    let (mut backend, log) = started_backend(CLAUDE);
    let first = prompt(&mut backend, &log, "first").await;
    deliver(&mut backend, Some(first), &turn_started(first)).unwrap();
    let second = prompt(&mut backend, &log, "second").await;
    deliver(&mut backend, Some(second), &turn_started(second)).unwrap();

    assert!(
        deliver(&mut backend, Some(first), &compaction("compacting")).is_none(),
        "dropped by the gate"
    );
    let now = state(&mut backend);
    assert_eq!(now["isCompacting"], false);
    assert_eq!(now["turnState"]["compacting"], false);
    assert_ne!(now["turnState"]["phase"], "compacting");
    // The current turn's own compaction still counts.
    deliver(&mut backend, Some(second), &compaction("compacting")).unwrap();
    assert_eq!(state(&mut backend)["isCompacting"], true);
}

/// B10: the open chat hears a non-omp compaction start and end live, as the pair omp sends for its own
/// (`auto_compaction_start` / `auto_compaction_end`).
#[tokio::test]
async fn an_open_chat_hears_a_compaction_start_and_end_live() {
    let (mut backend, log) = started_backend(CLAUDE);
    let turn = prompt(&mut backend, &log, "long").await;
    deliver(&mut backend, Some(turn), &turn_started(turn)).unwrap();
    let starts = deliver(&mut backend, Some(turn), &compaction("compacting")).unwrap();
    let start: Vec<&Value> = starts
        .iter()
        .filter(|f| f["type"] == "auto_compaction_start")
        .collect();
    assert_eq!(start.len(), 1, "{starts:?}");
    assert_eq!(start[0]["action"], "compact");
    // A repeated status is no second start.
    let again = deliver(&mut backend, Some(turn), &compaction("compacting")).unwrap();
    assert!(!again.iter().any(|f| f["type"] == "auto_compaction_start"));
    let ends = deliver(&mut backend, Some(turn), &compaction("compacted")).unwrap();
    let end: Vec<&Value> = ends
        .iter()
        .filter(|f| f["type"] == "auto_compaction_end")
        .collect();
    assert_eq!(end.len(), 1, "{ends:?}");
    assert_eq!(end[0]["aborted"], false);
    assert_eq!(end[0]["willRetry"], false);
    assert_eq!(
        end[0]["transcriptRewritten"], false,
        "the chat reloads nothing mid-turn"
    );
    assert!(
        end[0]["result"].is_object(),
        "a confirmed compaction: {end:?}"
    );
    assert!(!ends.iter().any(|f| f["type"] == "auto_compaction_start"));

    // A compaction the turn's end cut short closes without a result (no failure toast, no stuck row).
    deliver(&mut backend, Some(turn), &compaction("compacting")).unwrap();
    let finished = deliver(
        &mut backend,
        Some(turn),
        &turn_finished(turn, TurnFinishReason::Completed),
    )
    .unwrap();
    let cut: Vec<&Value> = finished
        .iter()
        .filter(|f| f["type"] == "auto_compaction_end")
        .collect();
    assert_eq!(cut.len(), 1, "{finished:?}");
    assert_eq!(cut[0]["skipped"], true);
    assert!(cut[0]["result"].is_null());

    // A stop mid-compaction closes the row too.
    let next = prompt(&mut backend, &log, "again").await;
    deliver(&mut backend, Some(next), &turn_started(next)).unwrap();
    deliver(&mut backend, Some(next), &compaction("compacting")).unwrap();
    let stopped = backend.stop();
    assert!(
        stopped.iter().any(|f| f["type"] == "auto_compaction_end"),
        "{stopped:?}"
    );
}

/// An explicit replacement (a prompt without streaming behavior) still closes the old UI.
async fn replace_turn(backend: &mut AgentBackend, text: &str) -> Vec<Value> {
    let _ = backend.take_outbox();
    let (result, mut rx) = dispatch(backend, json!({"type":"prompt","message":text}));
    assert!(matches!(result, Ok(DispatchOutcome::Deferred)));
    assert!(matches!(
        rx.recv().await,
        Some(Msg::AgentCommandDone { result: Ok(_), .. })
    ));
    backend.take_outbox()
}

/// B6: a prompt that replaces a turn waiting on an approval closes that card in the open chat at once (the
/// replaced turn's end never reaches the lane) and answers its request as cancelled, never leaving a dead card.
#[tokio::test]
async fn a_prompt_that_replaces_a_turn_withdraws_its_open_approval_card_at_once() {
    for provider in [ProviderCliKind::ClaudeCode, ProviderCliKind::Antigravity] {
        let (mut backend, log) = started_backend(BackendId::ProviderCli(provider));
        let first = prompt(&mut backend, &log, "first").await;
        deliver(&mut backend, Some(first), &turn_started(first)).unwrap();
        let opened = deliver(&mut backend, Some(first), &approval("perm-a")).unwrap();
        let card = opened
            .iter()
            .find(|f| f["method"] == "select")
            .expect("a card opens")["id"]
            .clone();

        let heard = replace_turn(&mut backend, "do this instead").await;
        let withdrawn: Vec<&Value> = heard.iter().filter(|f| f["method"] == "cancel").collect();
        assert_eq!(withdrawn.len(), 1, "{provider:?}: {heard:?}");
        assert_eq!(withdrawn[0]["type"], "extension_ui_request");
        assert_eq!(withdrawn[0]["targetId"], card);
        assert_eq!(state(&mut backend)["turnState"]["pendingApprovals"], 0);
        // The replaced request is answered, never left waiting in the backend.
        let answered = async {
            while !log.lock().unwrap().contains(&"perm-a:cancelled".to_owned()) {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), answered)
            .await
            .expect("the replaced request is declined");
        // The replaced turn's late end changes nothing and closes nothing twice.
        assert!(
            deliver(
                &mut backend,
                Some(first),
                &turn_finished(first, TurnFinishReason::Interrupted)
            )
            .is_none()
        );
    }
}

/// B10: a prompt that replaces a compacting turn ends that compaction in the open chat at once
/// (`auto_compaction_end`, nothing to reload), so no window keeps the compaction row and the pool no longer counts
/// the tab busy compacting.
#[tokio::test]
async fn a_prompt_that_replaces_a_compacting_turn_ends_its_compaction_at_once() {
    for provider in [ProviderCliKind::ClaudeCode, ProviderCliKind::Antigravity] {
        let (mut backend, log) = started_backend(BackendId::ProviderCli(provider));
        let first = prompt(&mut backend, &log, "long").await;
        deliver(&mut backend, Some(first), &turn_started(first)).unwrap();
        deliver(&mut backend, Some(first), &compaction("compacting")).unwrap();
        assert_eq!(state(&mut backend)["isCompacting"], true);

        let heard = replace_turn(&mut backend, "stop and do this").await;
        let ends: Vec<&Value> = heard
            .iter()
            .filter(|f| f["type"] == "auto_compaction_end")
            .collect();
        assert_eq!(ends.len(), 1, "{provider:?}: {heard:?}");
        assert_eq!(ends[0]["transcriptRewritten"], false);
        assert_eq!(ends[0]["aborted"], false);
        assert_eq!(ends[0]["skipped"], true);
        let now = state(&mut backend);
        assert_eq!(now["isCompacting"], false);
        // The UI ends compaction in both cases. ACP leaves the new turn's own status unknown.
        let reported = if provider == ProviderCliKind::Antigravity {
            Value::Null
        } else {
            json!(false)
        };
        assert_eq!(now["turnState"]["compacting"], reported);
        // Nothing ends it again.
        let second = now["turnState"]["turnGeneration"].as_u64().unwrap();
        let started = deliver(&mut backend, Some(second), &turn_started(second)).unwrap();
        assert!(!started.iter().any(|f| f["type"] == "auto_compaction_end"));
    }
}

/// B9: Claude Code's `status: null` (the end of a compaction) from a replaced turn arrives late: it never ends the
/// compaction the current turn runs; the current turn's own does.
#[tokio::test]
async fn a_replaced_turns_late_status_null_never_ends_the_current_turns_compaction() {
    let (mut backend, log) = started_backend(CLAUDE);
    let first = prompt(&mut backend, &log, "first").await;
    deliver(&mut backend, Some(first), &turn_started(first)).unwrap();
    let second = prompt(&mut backend, &log, "second").await;
    deliver(&mut backend, Some(second), &turn_started(second)).unwrap();
    deliver(&mut backend, Some(second), &compaction("compacting")).unwrap();

    let status_null = claude_events(&[
        r#"{"type":"system","subtype":"status","status":null,"session_id":"sess"}"#,
    ]);
    assert_eq!(status_null.len(), 1, "{status_null:?}");
    assert!(
        deliver(&mut backend, Some(first), &status_null[0]).is_none(),
        "dropped by the gate"
    );
    let still = state(&mut backend);
    assert_eq!(still["isCompacting"], true);
    assert_eq!(still["turnState"]["phase"], "compacting");

    let ended = deliver(&mut backend, Some(second), &status_null[0]).unwrap();
    assert!(
        ended.iter().any(|f| f["type"] == "auto_compaction_end"),
        "{ended:?}"
    );
    assert_eq!(state(&mut backend)["isCompacting"], false);
}

/// The items feed test consumes these lane reads. Replay wire records through
/// the production parsers and the generation gate, including the brief RPC a
/// viewer uses when it cannot address the lane directly.
pub(crate) fn worker_meter_snapshots()
-> Vec<(&'static str, crate::sidecar::LaneLiveSnapshot, Value)> {
    use crate::agent::backends::AntigravityStreamParser;
    use crate::agent::parsers::direct_sse::DirectSseParser;

    let mut codex = CodexStreamParser::new();
    let mut acp = AntigravityStreamParser::new();
    let mut claude = ClaudeStreamParser::new();
    let direct = DirectApiProvider::Anthropic;
    let mut sse = DirectSseParser::new(direct);
    let cases = [
        ("codex", BackendId::ProviderCli(ProviderCliKind::Codex),
            // 32s of silent reasoning, then a one-second visible tail. A
            // resumed thread's running total must never be charged to it.
            [
                r#"{"method":"turn/started","params":{"turn":{"id":"t"}}}"#,
                r#"{"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"total":{"outputTokens":90000}}}}"#,
                r#"{"method":"item/agentMessage/delta","params":{"itemId":"a","delta":"Checking"}}"#,
            ].iter().flat_map(|line| codex.parse_line(line).unwrap()).collect(),
            [
                r#"{"method":"item/agentMessage/delta","params":{"itemId":"a","delta":" tests"}}"#,
                r#"{"method":"item/started","params":{"item":{"type":"commandExecution","id":"c","command":"cargo test"}}}"#,
                r#"{"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"total":{"outputTokens":91320},"last":{"inputTokens":100,"outputTokens":1320,"reasoningOutputTokens":1280}}}}"#,
                r#"{"method":"item/commandExecution/outputDelta","params":{"itemId":"c","delta":"running all tests"}}"#,
            ].iter().flat_map(|line| codex.parse_line(line).unwrap()).collect()),
        ("antigravity", BackendId::ProviderCli(ProviderCliKind::Antigravity), vec![],
            // The first ACP update opens the transcript and runs the call
            // at once. Its usage_update describes context, not generation.
            [
                r#"{"method":"session/update","params":{"sessionId":"agy","update":{"sessionUpdate":"tool_call","toolCallId":"tc","title":"Read","rawInput":{"Path":"Cargo.toml"}}}}"#,
                r#"{"method":"session/update","params":{"sessionId":"agy","update":{"sessionUpdate":"usage_update","used":53000,"size":1048576}}}"#,
            ].iter().flat_map(|line| acp.parse_line(line).unwrap()).collect()),
        ("claude", CLAUDE,
            claude.parse_line(r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"plan"}}}"#).unwrap(),
            claude.parse_line(r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"done"}}}"#).unwrap()),
        ("direct", BackendId::DirectApi(direct),
            sse.feed_str("event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"read\"}}\n\n").unwrap(),
            sse.feed_str(concat!(
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call\",\"name\":\"Read\"}}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"p\\\":1}\"}}\n\n",
            )).unwrap()),
    ];
    let mut readings = Vec::new();
    for (name, id, first, second) in cases {
        let (mut lane, _) = started_backend(id);
        let (generation, _) = lane.begin_turn_at(None, 0);
        lane.active
            .as_ref()
            .unwrap()
            .streaming
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let (start, end) = if name == "codex" {
            (32_000, 33_000)
        } else {
            (500, 1000)
        };
        for (now, events) in [(start, first), (end, second)] {
            for event in events {
                let accepted = lane.accept_event(Some(generation), &event).unwrap();
                lane.translate_event(&event, accepted, "sess", now).unwrap();
            }
        }
        let snapshot = lane.live_snapshot();
        let remote = state(&mut lane);
        assert_eq!(
            remote["tokensPerSecond"].as_f64(),
            snapshot.output_rate.map(|r| r.0),
            "{name}"
        );
        readings.push((name, snapshot, remote));
    }
    readings.push((
        "omp",
        crate::sidecar::lane::omp_meter_snapshot(),
        Value::Null,
    ));
    readings
}

#[test]
fn antigravity_usage_only_steps_exclude_tool_time_and_do_not_count_whole_inputs_twice() {
    let mut parser = crate::agent::backends::AntigravityStreamParser::new();
    let (mut lane, _) = started_backend(BackendId::ProviderCli(ProviderCliKind::Antigravity));
    let (generation, _) = lane.begin_turn_at(None, 0);
    // Two model calls with no visible deltas, separated by a long tool run.
    let capture =
        include_str!("../../../../agent/src/agent/backends/fixtures/antigravity/tool-ask.ndjson");
    for (now, line) in [0, 0, 4000, 4000, 14000, 18000, 18000]
        .into_iter()
        .zip(capture.lines())
    {
        for event in parser.parse_line(line).unwrap() {
            let accepted = lane.accept_event(Some(generation), &event).unwrap();
            lane.translate_event(&event, accepted, "sess", now).unwrap();
        }
        if now == 14000 {
            assert_eq!(lane.live_snapshot().output_rate, Some((103.0, true)));
        }
    }
    let snap = lane.live_snapshot();
    assert_eq!(snap.pending_tokens, 0);
    // agy reports reasoning separately. The tool's ten seconds are excluded.
    assert_eq!(
        snap.output_rate,
        Some(((240.0 + 172.0 + 166.0 + 76.0) / 8.0, true))
    );
}
