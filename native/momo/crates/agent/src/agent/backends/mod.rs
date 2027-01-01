//! Concrete backend adapters for Momo's agent-neutral Rust runtime (Stage 2A + 2C).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use tokio::sync::mpsc;

use super::adapter::AgentSession;
use super::journal::{
    CliTranscriptJournal, JournalStore, TurnCheckpointOutcome, journal_io, journal_lock,
};
use super::types::{
    AgentError, AgentEvent, BackendId, ResumeHandle, SessionLifecycleState, SessionSpec, TurnInput,
};
use crate::relock::Relock;

pub mod acp_shared;
pub mod antigravity;
pub mod claude_cli;
#[cfg(test)]
mod cli_probe;
mod codex_bot;
pub mod codex_cli;
mod codex_config;
pub mod codex_shared;
pub mod context_compiler;
pub mod detect;
pub mod direct_api;
mod image_budget;
mod instructions;
pub mod shared_server;

/// Shared by the native tool host's MCP annotations and Direct API's
/// permission checks. Only exact built-in names can qualify.
pub fn home_read_tool(name: &str) -> bool {
    matches!(
        name,
        "momo_home_search" | "momo_home_read" | "momo_home_links"
    )
}

pub use antigravity::{
    AntigravityCliAdapter, AntigravityStreamParser, acp_permission_response_frame,
    antigravity_acp_mode, antigravity_approval_args, build_antigravity_acp_command,
    build_antigravity_command, pump_antigravity_stream,
};
pub use claude_cli::{
    ClaudeCliAdapter, build_claude_command, claude_permission_mode, pump_claude_stream,
};
pub use codex_cli::{
    AppServerThread, CODEX_VERIFIED_VERSIONS, CodexCliAdapter, CodexExecPolicy, CodexThreadPolicy,
    CodexTransportMode, SandboxFit, WORKSPACE_LIMITS, app_server_approval_response_frame,
    app_server_initialize_frame, app_server_initialized_frame, app_server_refusal_frame,
    app_server_thread_resume_frame, app_server_thread_start_frame, app_server_turn_interrupt_frame,
    app_server_turn_start_frame, build_codex_app_server_command, build_codex_exec_command,
    codex_exec_policy_args, codex_thread_policy, describe_codex_exit, parse_codex_version,
    pump_codex_stream, sandbox_fit, verify_thread_policy,
};
pub use detect::{
    CliCommandSpec, CliDescriptor, DiscoveryEnv, HostEnvironmentProbe, InstalledBackendInfo,
    cli_descriptor, detect_all_clis, detect_all_clis_in, detect_cli, detect_cli_in,
    detect_direct_api, detect_direct_api_in, has_existing_host_cli_login, is_windows_cmd_shim,
    probe_cli_version, probe_host_environment, probe_host_environment_in, quote_cmd_arg,
    resolve_effective_cli_env,
};
pub use direct_api::{
    ConversationMessage, ConversationRole, DEFAULT_MAX_TOOL_ROUNDS, DirectApiAdapter,
    DirectApiHttpRequest, HyperSseTransport, NoopToolExecutor, RecordedToolCall, RoundCollector,
    RoundOutcome, SecretHeader, SseTransport, ToolExecutionResult, ToolExecutor, ToolInvocation,
    ToolSchema, build_http_request, default_api_key_env, default_model, drive_sse_byte_chunks,
    drive_sse_round, resolve_endpoint_url,
};

/// Forwards the events from each JSON line, reporting malformed input and continuing with the next line.
async fn pump_cli_lines(
    mut reader: impl AsyncBufRead + Unpin,
    tx: &mpsc::Sender<AgentEvent>,
    mut parse: impl FnMut(&str) -> Result<Vec<AgentEvent>, AgentError>,
) -> Result<(), AgentError> {
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        match parse(&line) {
            Ok(events) => {
                for event in events {
                    if tx.send(event).await.is_err() {
                        return Ok(());
                    }
                }
            }
            Err(error) => {
                let _ = tx.send(AgentEvent::failed(&error)).await;
            }
        }
    }
}

type Sessions<T> = Arc<Mutex<HashMap<u64, Arc<T>>>>;

/// A replacement session can reuse a tab id, so look up only the original instance.
fn lookup_session<T>(sessions: &Sessions<T>, session: &AgentSession) -> Result<Arc<T>, AgentError> {
    let instance_id = session.instance_id();
    sessions
        .relock()
        .get(&instance_id)
        .cloned()
        .ok_or(AgentError::SessionNotReady {
            state: SessionLifecycleState::Stopped,
        })
}

/// Ends a turn that was only to compact a conversation its backend holds nothing of yet.
async fn finish_uncompacted(
    tx: &mpsc::Sender<(Option<u64>, AgentEvent)>,
    turn_gen: Option<u64>,
    turn_id: Option<String>,
) {
    for event in [
        AgentEvent::Error {
            code: super::turn_state::NOTHING_TO_COMPACT.to_owned(),
            message: "Nothing to compact yet".to_owned(),
            retryable: false,
        },
        AgentEvent::TurnFinished {
            turn_id,
            reason: super::types::TurnFinishReason::Completed,
            resume_handle: None,
        },
    ] {
        let _ = tx.send((turn_gen, event)).await;
    }
}

/// The CLI must launch with the model its journal restored, including after the
/// provider assigned a new ID to a pending conversation.
async fn open_cli_transcript(
    backend: BackendId,
    spec: &mut SessionSpec,
    store: Option<Arc<JournalStore>>,
    handle: Option<&ResumeHandle>,
) -> Result<CliTranscriptJournal, AgentError> {
    let cwd = spec.cwd.clone();
    let model = spec.model.take();
    let native = handle.or(spec.resume.as_ref()).map(|h| h.native_id.clone());
    let account = spec.account_id.clone();
    let transcript = tokio::task::spawn_blocking(move || {
        CliTranscriptJournal::open(backend, cwd, model, store, native.as_deref())
            .map(|transcript| transcript.with_account(account))
    })
    .await
    .map_err(|error| AgentError::Transport {
        message: error.to_string(),
    })??;
    spec.model = transcript.model().map(str::to_owned);
    Ok(transcript)
}

/// The provider can update the resume handle while a turn is being recorded.
struct CliJournal {
    instructions: Mutex<instructions::Instructions>,
    resume_handle: Mutex<Option<ResumeHandle>>,
    transcript: Mutex<CliTranscriptJournal>,
}

use super::types::HistoryMessage;

/// Take whole lines newest first. Only shorten a line to fit if even the newest one is too large.
fn history_window(
    mut texts: impl Iterator<Item = (usize, HistoryMessage)>,
    mut remaining: usize,
) -> (Vec<HistoryMessage>, usize, usize) {
    let mut kept = Vec::new();
    let mut first = usize::MAX;
    for (index, mut message) in texts.by_ref() {
        let framing = message.framing_bytes();
        let body = message.content.trim();
        let bytes = framing + body.len();
        if bytes > remaining {
            // Leave space for the excerpt marker and readable text on both sides.
            if kept.is_empty() && remaining >= framing + 64 {
                message.content = direct_api::excerpt(body, remaining - framing);
                kept.push(message);
                return (kept, texts.count(), index);
            }
            kept.reverse();
            return (kept, 1 + texts.count(), first);
        }
        first = index;
        remaining -= bytes;
        kept.push(message);
    }
    kept.reverse();
    (kept, 0, first)
}

impl CliJournal {
    fn new(handle: Option<ResumeHandle>, transcript: CliTranscriptJournal) -> Self {
        Self {
            instructions: Mutex::default(),
            resume_handle: Mutex::new(handle),
            transcript: Mutex::new(transcript),
        }
    }

    /// The common case (including text deltas) only updates memory. A
    /// simultaneous turn boundary can still hold the lock while it syncs.
    fn transcript(&self) -> std::sync::MutexGuard<'_, CliTranscriptJournal> {
        journal_lock(&self.transcript)
    }

    fn current_resume_handle(&self) -> Option<ResumeHandle> {
        self.resume_handle.relock().clone()
    }

    /// Claude and Codex publish a live handle before binding the transcript.
    /// Antigravity also retires its pending id under the same transcript lock.
    fn bind_resume_handle(
        &self,
        spec: &SessionSpec,
        mut handle: ResumeHandle,
    ) -> Result<(), AgentError> {
        if let Some(acct) = &spec.account_id {
            handle.set_account_id(acct.clone());
        }
        let previous = self.resume_handle.relock().replace(handle.clone());
        if previous.is_some_and(|old| {
            (old.native_id != handle.native_id
                && !crate::agent::journal::is_pending_native_id(&old.native_id))
                || matches!((old.account_id(), handle.account_id()), (Some(a), Some(b)) if a != b)
        }) {
            self.instructions.relock().opened(None);
        }
        journal_io(|| self.transcript().bind_native_id(&handle.native_id))
    }

    /// Publish the hibernation handle only after the checkpoint succeeds.
    fn flush_checkpoint(&self, handle: &ResumeHandle) -> Result<(), AgentError> {
        self.transcript().flush_checkpoint(&handle.native_id)?;
        *self.resume_handle.relock() = Some(handle.clone());
        Ok(())
    }

    /// Record both the message and the start of the turn for crash recovery. A turn that only compacts has neither.
    fn record_user(&self, input: &TurnInput) -> Result<(), AgentError> {
        if input.compact.is_some() {
            return self.transcript().begin_compaction(input.turn_gen);
        }
        self.transcript().record_input(input)
    }

    // A provider may name its new thread before the first send. Rebuild
    // the same bounded text handoff even after a restart in that interval.
    fn handoff_prompt(&self, initial: &[HistoryMessage], prompt: &str) -> String {
        use direct_api::ConversationRole;
        let transcript = self.transcript();
        if !transcript.handoff_pending() {
            return super::types::format_history_handoff_prompt(initial, prompt);
        }
        let history = transcript.messages_before(transcript.turn_input());
        let messages = history.iter().enumerate().rev().filter_map(|(i, message)| {
            let role = match message.role {
                ConversationRole::Assistant if !message.is_error => "assistant",
                ConversationRole::User => "user",
                _ => return None,
            };
            (!message.content.trim().is_empty()).then(|| {
                (
                    i,
                    HistoryMessage {
                        attribution: None,
                        role: role.into(),
                        content: message.content.clone(),
                    },
                )
            })
        });
        let (prior, _, _) = history_window(messages, 64 * 1024);
        super::types::format_history_handoff_prompt(&prior, prompt)
    }

    fn record_steer(&self, input: &TurnInput) -> Result<(), AgentError> {
        self.transcript().record_steer(input)
    }

    fn observe_event(&self, event: &AgentEvent, turn_gen: Option<u64>) -> Result<(), AgentError> {
        let mut transcript = self.transcript();
        if !transcript.is_stale(turn_gen)
            && matches!(
                event,
                AgentEvent::TurnFinished { .. } | AgentEvent::SessionStateChanged { .. }
            )
        {
            let mut instructions = self.instructions.relock();
            if let AgentEvent::TurnFinished {
                reason: super::types::TurnFinishReason::Completed,
                turn_id: Some(id),
                ..
            } = event
            {
                transcript.confirm_codex_delivery(id, || instructions.pending_digest());
            }
            instructions.observe(event);
        }
        transcript.observe_event(event, turn_gen)
    }

    /// Close the turn if its message never reached the CLI.
    fn record_not_sent(
        &self,
        notice: &str,
        outcome: TurnCheckpointOutcome,
        turn_gen: Option<u64>,
    ) -> Result<(), AgentError> {
        self.transcript().record_not_sent(notice, outcome, turn_gen)
    }

    fn transcript_messages(&self) -> Vec<Value> {
        self.transcript().omp_messages()
    }
}

/// The steps every backend's tests repeat around an adapter.
#[cfg(test)]
mod test_steps {
    use std::time::{Duration, Instant};

    use crate::agent::adapter::{AgentAdapter, AgentEventStream, AgentSession};
    use crate::agent::types::{SessionSpec, TurnInput};

    #[test]
    fn ownership_handoff_is_bounded_but_the_journal_is_not() {
        use crate::agent::journal::{
            CliTranscriptJournal, cli_journal_id, ownership::LOGICAL_CHAT,
        };
        use crate::agent::{
            AgentEvent, BackendId, ConversationMessage, JournalHeader, JournalStore,
            ProviderCliKind, TurnFinishReason,
        };
        use std::sync::Arc;
        for kind in [ProviderCliKind::ClaudeCode, ProviderCliKind::Codex] {
            let dir = tempfile::tempdir().unwrap();
            let backend = BackendId::ProviderCli(kind);
            let store = Arc::new(JournalStore::new(dir.path().join("agent-journals")));
            let pending = "momo-pending-ownership";
            let mut header = JournalHeader::new(cli_journal_id(backend, pending), backend);
            header.cwd = Some(dir.path().into());
            header
                .metadata
                .insert(LOGICAL_CHAT.into(), "logical".into());
            let long = "가나다".repeat(10000);
            store
                .stage_conversation(
                    header,
                    &[
                        (1, ConversationMessage::user(&long)),
                        (
                            2,
                            ConversationMessage::tool_result("old", "tool", "inert", false),
                        ),
                        (3, ConversationMessage::assistant("last reply")),
                    ],
                    &[],
                )
                .unwrap();
            let open = |id| {
                CliTranscriptJournal::new(
                    backend,
                    dir.path().into(),
                    None,
                    Some(store.clone()),
                    Some(id),
                )
            };
            open(pending).bind_native_id("confirmed").unwrap();
            let journal = super::CliJournal::new(None, open("confirmed"));
            journal.record_user(&TurnInput::text("next")).unwrap();
            let prompt = journal.handoff_prompt(&[], "next");
            assert!(prompt.contains("last reply") && !prompt.contains("inert"));
            assert_eq!(prompt.matches("next").count(), 1);
            assert!(prompt.len() < long.len());
            journal
                .observe_event(
                    &AgentEvent::TurnFinished {
                        turn_id: None,
                        reason: TurnFinishReason::Completed,
                        resume_handle: None,
                    },
                    None,
                )
                .unwrap();
            drop(journal);
            let reopened = open("confirmed");
            assert!(!reopened.handoff_pending());
            assert_eq!(reopened.messages_before(4)[0].content, long);
        }
    }

    #[cfg(unix)]
    pub(super) fn write_fake_cli(
        dir: &std::path::Path,
        name: &str,
        script: &str,
    ) -> std::path::PathBuf {
        momo_base::test_script::write_script(dir, name, script);
        dir.join(name)
    }

    /// Starts a session from `spec` and takes its event stream.
    pub(super) async fn start_session(
        adapter: &impl AgentAdapter,
        spec: SessionSpec,
    ) -> (AgentSession, AgentEventStream) {
        let mut session = adapter.start(spec).await.unwrap();
        let events = session.take_events().unwrap();
        (session, events)
    }

    /// Sends a turn of `text` alone, which the adapter must accept.
    pub(super) async fn send_text(
        adapter: &impl AgentAdapter,
        session: &AgentSession,
        text: impl Into<String>,
    ) {
        adapter
            .send_turn(session, TurnInput::text(text))
            .await
            .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_turn_options_reach_fresh_and_resumed_processes() {
        use crate::agent::backends::direct_api::test_support::finished_turn;
        use crate::agent::effort::{Role, classify};
        use crate::agent::speed::SpeedMode;
        use crate::agent::types::{AgentEvent, ApprovalMode, TurnFinishReason};

        async fn capture(adapter: &impl AgentAdapter, dir: &std::path::Path, model: &str) {
            let mut spec = SessionSpec::new(model, dir);
            spec.model = Some(model.into());
            spec.approval_mode = ApprovalMode::FullAccess;
            let (mut session, mut events) = start_session(adapter, spec).await;
            let mut auto = TurnInput::text("ultrathink");
            auto.auto_levels = vec!["low".into(), "high".into()];
            auto.effort = classify(&auto.prompt, false, Role::Chat, &auto.auto_levels);
            auto.speed = Some(SpeedMode::Fast);
            let mut fixed = TurnInput::text("again");
            fixed.effort = Some("low".into());
            fixed.speed = Some(SpeedMode::Standard);
            for input in [auto, fixed] {
                adapter.send_turn(&session, input).await.unwrap();
                let events =
                    tokio::time::timeout(Duration::from_secs(15), finished_turn(&mut events))
                        .await
                        .unwrap();
                assert!(
                    matches!(
                        events.last(),
                        Some(AgentEvent::TurnFinished {
                            reason: TurnFinishReason::Completed,
                            ..
                        })
                    ),
                    "{events:?}"
                );
            }
            adapter.stop(&mut session).await.unwrap();
        }

        let dir = tempfile::tempdir().unwrap();
        let claude = write_fake_cli(
            dir.path(),
            "claude",
            r#"#!/bin/sh
IFS= read -r input
printf '%s\n' "$@" >> claude.args
echo '{"type":"result","subtype":"success","session_id":"cl-options"}'
"#,
        );
        capture(
            &super::ClaudeCliAdapter::with_binary(claude),
            dir.path(),
            "claude-opus-5-5",
        )
        .await;
        let args = std::fs::read_to_string(dir.path().join("claude.args")).unwrap();
        let (first, second) = args.split_once("--resume\ncl-options\n").unwrap();
        assert!(first.contains("--effort\nhigh\n--model\nclaude-opus-5-5\n--fast-mode\non\n"));
        assert!(second.contains("--effort\nlow\n--model\nclaude-opus-5-5\n--fast-mode\noff\n"));

        let codex = write_fake_cli(
            dir.path(),
            "codex",
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.172.0"; exit 0; fi
cat >/dev/null
printf '%s\n' "$@" >> codex.args
echo '{"type":"thread.started","thread_id":"thr-options"}'
echo '{"type":"turn.started","turn_id":"turn-options"}'
echo '{"type":"turn.completed"}'
"#,
        );
        capture(
            &super::CodexCliAdapter::with_binary(codex),
            dir.path(),
            "gpt-6.2-sol",
        )
        .await;
        let args = std::fs::read_to_string(dir.path().join("codex.args")).unwrap();
        let (first, second) = args.split_once("\n-\n").unwrap();
        assert!(
            first.contains("-c\nmodel_reasoning_effort=\"high\"\n-c\nservice_tier=\"priority\"\n")
        );
        assert!(second.contains("-c\nmodel_reasoning_effort=\"low\"\nresume\n"));
        assert!(!second.contains("service_tier"));
        assert!(second.ends_with("thr-options\n-\n"));
        assert_eq!(args.matches("--model\ngpt-6.2-sol\n").count(), 2);
    }

    /// Send a hit and a miss through the same CLI session. Only the first
    /// outgoing user message may contain the private reference.
    pub(super) async fn home_reference_turns(
        adapter: &impl AgentAdapter,
        mut spec: SessionSpec,
    ) -> [String; 2] {
        use super::context_compiler::TurnReference;
        use super::direct_api::test_support::finished_turn;
        use crate::agent::types::{AgentEvent, ApprovalMode, TurnFinishReason};

        const EXCERPT: &str = "\n\n<home-reference>private-example</home-reference>";
        spec.approval_mode = ApprovalMode::FullAccess;
        let (mut session, mut events) = start_session(adapter, spec).await;
        for (text, reference) in [
            ("inspect", TurnReference::new(|| Some(EXCERPT.into()))),
            ("again", TurnReference::default()),
        ] {
            reference.scope(send_text(adapter, &session, text)).await;
            let turn = tokio::time::timeout(Duration::from_secs(15), finished_turn(&mut events))
                .await
                .unwrap();
            assert!(
                matches!(
                    turn.last(),
                    Some(AgentEvent::TurnFinished {
                        reason: TurnFinishReason::Completed,
                        ..
                    })
                ),
                "{turn:?}"
            );
        }
        let history = adapter.session_messages(&session).await;
        adapter.stop(&mut session).await.unwrap();
        let prompts: Vec<_> = history
            .iter()
            .filter(|message| message["role"] == "user")
            .map(|message| message["content"][0]["text"].as_str().unwrap())
            .collect();
        assert_eq!(prompts, ["inspect", "again"]);
        assert!(
            !serde_json::Value::Array(history)
                .to_string()
                .contains("private-example")
        );
        [format!("inspect{EXCERPT}"), "again".into()]
    }

    /// The first CLI reports success but keeps stdout open. Downgrading must reap it
    /// without sending a second finish that the next turn could consume.
    #[cfg(unix)]
    pub(super) async fn downgrade_after_result(
        adapter: &impl AgentAdapter,
        mut spec: SessionSpec,
        mode: crate::agent::types::ApprovalMode,
    ) {
        use crate::agent::types::{AgentEvent, ApprovalMode, TurnFinishReason};

        spec.approval_mode = ApprovalMode::FullAccess;
        let (mut session, mut events) = start_session(adapter, spec).await;
        for generation in [1, 2] {
            if generation == 2 {
                adapter.set_approval_mode(&session, mode).await.unwrap();
            }
            let mut input = TurnInput::text(format!("turn {generation}"));
            input.turn_gen = Some(generation);
            adapter.send_turn(&session, input).await.unwrap();
            loop {
                let (tag, event) =
                    tokio::time::timeout(Duration::from_secs(10), events.recv_tagged())
                        .await
                        .unwrap()
                        .unwrap();
                if let AgentEvent::TurnFinished { reason, .. } = event {
                    assert_eq!(
                        (tag, reason),
                        (Some(generation), TurnFinishReason::Completed)
                    );
                    break;
                }
            }
        }
        adapter.stop(&mut session).await.unwrap();
    }

    /// Whether a shared server pool's `(active, draining)` count, read by `stats`, comes to `want` within 5 s.
    pub(super) async fn pool_reaches(
        stats: impl Fn() -> (usize, usize),
        want: (usize, usize),
    ) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while stats() != want {
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{ApprovalMode, DirectApiProvider, build_omp_command};

    fn assert_no_cli_model(alias: &str) {
        let mut spec = SessionSpec::new("old-tab", "/repo");
        spec.approval_mode = ApprovalMode::FullAccess;
        spec.model = Some(alias.into());
        let mut turn = TurnInput::text("hi");
        turn.model_override = Some(alias.into());
        for cmd in [
            build_omp_command("omp".into(), &spec, None, None, false),
            build_antigravity_command("agy".into(), &spec, Some(&turn), None, false),
            build_claude_command("claude".into(), &spec, Some(&turn), None, false, None, None),
            build_codex_exec_command("codex".into(), &spec, &turn, None, false, None).unwrap(),
        ] {
            assert!(
                !cmd.args
                    .iter()
                    .any(|arg| arg == "--model" || arg.contains("@default"))
            );
        }
        let thread = AppServerThread {
            cwd: &spec.cwd,
            model: spec.model.as_deref(),
            policy: codex_thread_policy(ApprovalMode::Ask),
            developer_instructions: None,
            ephemeral: false,
            service_tier: None,
        };
        for frame in [
            app_server_thread_start_frame(1, &thread),
            app_server_thread_resume_frame(2, "thread", &thread),
            app_server_turn_start_frame(
                3,
                "thread",
                "hi",
                &[],
                turn.model_override.as_deref(),
                None,
                None,
            ),
        ] {
            assert!(frame["params"].get("model").is_none(), "{frame}");
        }
    }

    #[test]
    fn default_role_is_never_a_cli_argument_or_an_api_model() {
        for alias in [
            " @default ",
            "default",
            "Default Model",
            "기본값",
            "@DEFAULT",
            "google/@DEFAULT",
        ] {
            assert_no_cli_model(alias);
            for provider in [
                DirectApiProvider::Anthropic,
                DirectApiProvider::OpenAi,
                DirectApiProvider::Google,
                DirectApiProvider::OpenRouter,
                DirectApiProvider::OpenAiCompatible,
            ] {
                let request = |id: &str| {
                    let mut spec = SessionSpec::new("old-tab", "/repo");
                    spec.model = Some(id.into());
                    build_http_request(
                        provider,
                        &spec,
                        &[ConversationMessage::user("hi")],
                        &[],
                        Some("key"),
                        Some(alias),
                    )
                    .unwrap()
                    .body
                };
                let fallback = request(alias);
                if provider == DirectApiProvider::OpenAiCompatible {
                    assert!(fallback.get("model").is_none(), "{fallback}");
                } else {
                    assert_eq!(fallback["model"], default_model(provider).unwrap());
                }
                for id in ["Default (v2) Pro", "router/default"] {
                    assert_eq!(request(id)["model"], id);
                }
            }
        }
    }
}
