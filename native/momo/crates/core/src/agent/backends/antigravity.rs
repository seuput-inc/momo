//! Concrete [`AgentAdapter`] for Antigravity CLI (`agy --output-format stream-json --input-format stream-json -p=`).
//!
//! Spawns the user's installed `agy` CLI directly over `tokio::process` pipes, feeds stdout
//! NDJSON / ACP lines through [`AntigravityStreamParser`], persists the observed session ID across
//! turns and hibernation via `--resume`, and cleanly kills active child processes on `interrupt`,
//! `hibernate`, or `stop`.
//!
//! Approval modes ([`antigravity_approval_args`]) and the oldest agy each runs with ([`antigravity_min_version`],
//! checked when a session starts):
//!
//! | Momo mode   | agy flags                                    | agy     | Guarantee                                 |
//! |-------------|----------------------------------------------|---------|-------------------------------------------|
//! | Ask         | `--settings {"toolPermission":"strict",…}`   | 1.5.8   | agy denies every action needing approval  |
//! | Read only   | `--mode plan --settings {"toolPermission":…}`| 1.5.8   | the same; plan mode alone does not block  |
//! | Auto approve| `--mode auto`                                | 1.3.5 (Windows 1.4.4) | none: agy may fall back, warned |
//! | Full access | `--dangerously-skip-permissions`             | 1.1.15  | agy runs tools without asking             |
//!
//! Momo cannot answer agy's approval prompts (only `agy acp` sends them to a client), so the strict modes are
//! enforced by agy. Under them Momo writes the user's message to agy only after agy's `init` reports
//! `permission_mode: strict`; a run that reports another policy, or none, is stopped without the message.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};

use serde_json::{Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use super::detect::{
    CliCommandSpec, DiscoveryEnv, STDERR_TAIL_LIMIT_BYTES, TurnCancelSlot, build_tokio_command,
    detect_cli, detect_cli_in, finish_cli_child, format_nonzero_exit, resolve_effective_cli_env,
    spawn_managed_child,
};
use crate::agent::adapter::{AgentAdapter, AgentSession, BoxFuture};
use crate::agent::journal::{CliTranscriptJournal, JournalStore};
use crate::agent::parsers::{extract_text_content, non_empty_str, value_as_u32, value_as_u64};
use crate::agent::types::{
    AgentCapabilities, AgentError, AgentEvent, ApprovalKind, ApprovalMode, BackendId,
    DiscoverySource, InstalledBackend, ProviderCliKind, ResumeHandle, SessionLifecycleState,
    SessionSpec, TokenUsage, TurnFinishReason, TurnInput,
};

const EVENT_CHANNEL_CAPACITY: usize = 256;

/// agy's `toolPermission` setting under which a headless (`-p`) run denies every action that needs approval:
/// print mode cannot show agy's approval prompt, so `strict` turns each one into a denied tool step (verified
/// with agy 1.5.20, including workspace reads). The `init` event reports it as `permission_mode`.
const AGY_STRICT_PERMISSION_MODE: &str = "strict";
/// `Ask`: strict tool permission in agy's Default agent mode. agy's own default mode is the user's saved
/// `agentMode` (Auto since agy 1.5.7), whose edits and commands run without asking.
const AGY_ASK_SETTINGS: &str = r#"{"toolPermission":"strict","agentMode":""}"#;
const AGY_STRICT_SETTINGS: &str = r#"{"toolPermission":"strict"}"#;

/// Maps Momo [`ApprovalMode`] onto the flags agy defines (it has no `--approval-mode`).
///
/// Momo cannot answer agy's approval prompts: only `agy acp` sends them to a client, and print mode cannot ask.
/// So `Ask` and `ReadOnly` run under strict tool permission, where agy itself denies every action that needs
/// approval, and Momo sends the user's message only once agy's `init` reports that policy
/// ([`antigravity_required_permission_mode`]). `ReadOnly` adds `--mode plan`, which alone does not block writes:
/// agy 1.5.20 still called `write_file` in plan mode; with the strict policy added, real 1.5.20 turns had that
/// `write_file` and a `run_command` denied and left the workspace unchanged. `AutoApprove` is `--mode auto` (agy warns and falls back
/// to its default mode where Auto is unavailable; Momo shows that warning), `FullAccess` skips agy's permission
/// prompts.
pub const fn antigravity_approval_args(mode: ApprovalMode) -> &'static [&'static str] {
    match mode {
        ApprovalMode::Ask => &["--settings", AGY_ASK_SETTINGS],
        ApprovalMode::AutoApprove => &["--mode", "auto"],
        ApprovalMode::ReadOnly => &["--mode", "plan", "--settings", AGY_STRICT_SETTINGS],
        ApprovalMode::FullAccess => &["--dangerously-skip-permissions"],
    }
}

/// The `init.permission_mode` agy must report before Momo lets a turn of `mode` run.
pub const fn antigravity_required_permission_mode(mode: ApprovalMode) -> Option<&'static str> {
    match mode {
        ApprovalMode::Ask | ApprovalMode::ReadOnly => Some(AGY_STRICT_PERMISSION_MODE),
        ApprovalMode::AutoApprove | ApprovalMode::FullAccess => None,
    }
}

/// Oldest agy release Momo runs `mode` with, from agy's release notes: `--input-format stream-json` (1.1.15) for
/// every mode, `--settings` for the strict modes (1.5.8 is the first release that names it), `--mode auto`
/// (1.3.5 on macOS and Linux, 1.4.4 on Windows 11 24H2 and later).
pub const fn antigravity_min_version(mode: ApprovalMode, is_windows: bool) -> (u32, u32, u32) {
    match mode {
        ApprovalMode::Ask | ApprovalMode::ReadOnly => (1, 5, 8),
        ApprovalMode::AutoApprove if is_windows => (1, 4, 4),
        ApprovalMode::AutoApprove => (1, 3, 5),
        ApprovalMode::FullAccess => (1, 1, 15),
    }
}

const fn approval_mode_label(mode: ApprovalMode) -> &'static str {
    match mode {
        ApprovalMode::Ask => "Ask",
        ApprovalMode::AutoApprove => "Auto approve",
        ApprovalMode::ReadOnly => "Read only",
        ApprovalMode::FullAccess => "Full access",
    }
}

/// What a strict mode lets Antigravity do in Momo, shown once when a session's first turn starts so a denied read
/// does not look like a fault. Allow rules do not lift it: agy 1.5.20 still denied a `read_file(<path>)` rule
/// passed with the strict policy.
pub const fn antigravity_mode_notice(mode: ApprovalMode) -> Option<&'static str> {
    match mode {
        ApprovalMode::Ask => Some(
            "Antigravity can answer here but cannot read or change files: Momo cannot show Antigravity's approval prompts yet, so Antigravity denies every action that needs approval. For work on files, use `agy` in a terminal, where it can ask you.",
        ),
        ApprovalMode::ReadOnly => Some(
            "Antigravity is read only here and plans without acting; it cannot read or change files, because Momo cannot show Antigravity's approval prompts yet. For work on files, use `agy` in a terminal, where it can ask you.",
        ),
        ApprovalMode::AutoApprove | ApprovalMode::FullAccess => None,
    }
}

/// Reads the first `X.Y.Z` in `agy --version` output (`1.5.20`).
pub fn parse_agy_version(output: &str) -> Option<(u32, u32, u32)> {
    output.split_whitespace().find_map(|word| {
        let word = word.trim_start_matches('v');
        let mut parts = word.splitn(3, '.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch_text = parts.next()?;
        let digits = patch_text
            .find(|c: char| !c.is_ascii_digit())
            .map_or(patch_text, |end| &patch_text[..end]);
        Some((major, minor, digits.parse().ok()?))
    })
}

/// Refuses a session whose agy is older than its approval mode needs, so the user reads why instead of a failed
/// turn. An unknown version (the probe failed or printed no version) is let through: its turn reports the real
/// failure, and the strict modes still check agy's `init`.
fn check_agy_version(
    version: Option<(u32, u32, u32)>,
    mode: ApprovalMode,
    is_windows: bool,
) -> Result<(), AgentError> {
    let Some(found) = version else { return Ok(()) };
    let min = antigravity_min_version(mode, is_windows);
    if found >= min {
        return Ok(());
    }
    Err(AgentError::UnsupportedCapability {
        backend: BackendId::ProviderCli(ProviderCliKind::Antigravity),
        capability: format!(
            "{} with agy {}.{}.{}: Momo needs agy {}.{}.{} or later for this approval mode; run `agy update`",
            approval_mode_label(mode),
            found.0,
            found.1,
            found.2,
            min.0,
            min.1,
            min.2,
        ),
    })
}

async fn probe_agy_version(
    binary: &std::path::Path,
    is_windows: bool,
    env: &std::collections::BTreeMap<String, String>,
) -> Option<(u32, u32, u32)> {
    let spec = CliCommandSpec::new(
        binary.to_path_buf(),
        vec!["--version".to_owned()],
        is_windows,
    );
    let mut cmd = build_tokio_command(&spec, None, env, &[]);
    cmd.stdin(std::process::Stdio::null());
    let output = tokio::time::timeout(AGY_VERSION_PROBE_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    parse_agy_version(&String::from_utf8_lossy(&output.stdout))
}

const AGY_VERSION_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// How long a turn sent right after the previous result waits for that agy run to exit before stopping it.
const AGY_SETTLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// How long a strict-mode run may take to report its permission policy (`init`) before Momo refuses the turn
/// without sending the user's message (agy 1.5.20 takes about 3 s).
const AGY_INIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Prefix of the id a tab's conversation has before agy reports its own: it names the tab's journal so the first
/// message is on disk before agy may run, and it is never passed to agy as `--resume`.
const PENDING_CONVERSATION_PREFIX: &str = "momo-pending-";

fn is_pending_conversation(native_id: &str) -> bool {
    native_id.starts_with(PENDING_CONVERSATION_PREFIX)
}

fn new_pending_conversation() -> Result<ResumeHandle, AgentError> {
    let mut bytes = [0u8; 16];
    crate::sys::random(&mut bytes).map_err(|error| AgentError::SpawnFailed {
        message: format!("could not name the Antigravity conversation: {error}"),
    })?;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(ResumeHandle::new(
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        format!("{PENDING_CONVERSATION_PREFIX}{hex}"),
    ))
}

/// Builds the exact `agy` CLI invocation spec for a structured JSON streaming turn.
///
/// agy's `-p`/`--print` takes the prompt as its value; a bare `-p` followed by another flag takes that flag as
/// the prompt (an error since agy 1.1.18). Every turn therefore runs as `-p=` (empty value) with
/// `--input-format stream-json` (agy 1.1.15+), and its prompt is written to stdin as one stream-json user message
/// ([`antigravity_stdin_turn`]), which also keeps long prompts off the command line.
pub fn build_antigravity_command(
    binary: PathBuf,
    spec: &SessionSpec,
    turn: Option<&TurnInput>,
    resume_id: Option<&str>,
    is_windows: bool,
) -> CliCommandSpec {
    let mut args = vec![
        "--output-format".to_owned(),
        "stream-json".to_owned(),
        "--input-format".to_owned(),
        "stream-json".to_owned(),
    ];

    let effective_resume = resume_id
        .filter(|id| !id.is_empty())
        .or_else(|| spec.resume.as_ref().map(|handle| handle.native_id.as_str()))
        .filter(|id| !id.is_empty() && !is_pending_conversation(id));
    if let Some(id) = effective_resume {
        args.push("--resume".to_owned());
        args.push(id.to_owned());
    }

    let effective_model = turn
        .and_then(|input| input.model_override.as_deref())
        .filter(|model| !model.is_empty())
        .or_else(|| spec.model.as_deref().filter(|model| !model.is_empty()));
    if let Some(model) = effective_model {
        args.push("--model".to_owned());
        args.push(model.to_owned());
    }

    args.extend(
        antigravity_approval_args(spec.approval_mode)
            .iter()
            .map(|flag| (*flag).to_owned()),
    );

    // agy defines no `--system-prompt` (verified with 1.5.20): a session's `system_prompt` is not passed to agy.
    // Nothing in Momo sets one for Antigravity today; agy reads instructions from rules files (`AGENTS.md`), which
    // a session would provide through a Momo-owned `--add-dir`.

    args.extend(spec.extra_args.iter().cloned());
    args.push("-p=".to_owned());
    CliCommandSpec::new(binary, args, is_windows)
}

/// One turn's prompt as the single stream-json user message agy reads from stdin (`--input-format stream-json`,
/// agy 1.1.15+): text print mode takes its prompt only as the `-p` value and never reads stdin.
pub fn antigravity_stdin_turn(prompt: &str) -> String {
    let mut line =
        serde_json::json!({ "event": "user", "message": { "content": prompt } }).to_string();
    line.push('\n');
    line
}

/// Stateful line-by-line parser normalizing Antigravity CLI (`agy`) stream-json and ACP JSON-RPC
/// notifications into [`AgentEvent`].
#[derive(Debug, Default)]
pub struct AntigravityStreamParser {
    session_id: Option<String>,
    current_turn_id: Option<String>,
    turn_open: bool,
    tool_names: HashMap<String, String>,
    started_tools: HashSet<String>,
    finished_tools: HashSet<String>,
    /// `init.permission_mode` of the current run; `Some("")` when its `init` named none.
    permission_mode: Option<String>,
    /// Usage of this turn's completed `agent_response` steps, each counted once: agy's `result.usage` adds up
    /// every turn of a resumed conversation.
    turn_usage: TokenUsage,
    usage_steps: HashSet<u64>,
    /// Whether this turn streamed any answer text; a result whose answer came without deltas shows its `response`.
    saw_text: bool,
}

impl AntigravityStreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn resume_handle(&self) -> Option<ResumeHandle> {
        self.session_id
            .as_deref()
            .map(|id| ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::Antigravity), id))
    }

    /// The `permission_mode` agy's `init` reported (empty when it named none); `None` before `init`.
    pub fn permission_mode(&self) -> Option<&str> {
        self.permission_mode.as_deref()
    }

    /// Resets per-turn state while preserving the observed Antigravity session ID and tool names.
    pub fn reset_turn(&mut self) {
        self.current_turn_id = None;
        self.turn_open = false;
        self.started_tools.clear();
        self.finished_tools.clear();
        self.turn_usage = TokenUsage::default();
        self.usage_steps.clear();
        self.saw_text = false;
    }

    /// Parses one NDJSON line emitted by `agy` into zero or more normalized [`AgentEvent`]s.
    pub fn parse_line(&mut self, line: &str) -> Result<Vec<AgentEvent>, AgentError> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let value: Value = serde_json::from_str(trimmed)?;
        let Some(obj) = value.as_object() else {
            return Err(AgentError::Protocol {
                message: "expected JSON object in Antigravity stream line".to_owned(),
            });
        };

        self.capture_session_id(obj);

        let mut events = Vec::new();
        if let Some(method) = non_empty_str(obj, "method") {
            self.handle_acp_method(method, obj, &mut events);
            return Ok(events);
        }

        if let Some(kind) = non_empty_str(obj, "type") {
            self.handle_stream_event(kind, obj, &mut events);
        } else if let Some(event) = non_empty_str(obj, "event") {
            self.handle_agy_event(event, obj, &mut events);
        }
        Ok(events)
    }

    /// agy's own stream-json schema (1.1.8+, verified with 1.5.20): `{"event": "init" | "step_update" | "result",
    /// "<event>": {...}}`. `user_input` and `system_message` steps and `agent_response` completions without text
    /// carry nothing to show; a completed `agent_response` step carries that model call's usage.
    fn handle_agy_event(
        &mut self,
        event: &str,
        obj: &Map<String, Value>,
        events: &mut Vec<AgentEvent>,
    ) {
        let body = obj.get(event).and_then(Value::as_object);
        if let Some(body) = body {
            self.capture_session_id(body);
        }
        match event {
            "init" => {
                let init = body.unwrap_or(obj);
                self.permission_mode = Some(
                    non_empty_str(init, "permission_mode")
                        .unwrap_or("")
                        .to_owned(),
                );
                self.handle_stream_event("init", init, events);
            }
            "step_update" => {
                let Some(step) = body else { return };
                match non_empty_str(step, "step_type") {
                    Some("tool") => self.handle_agy_tool_step(step, events),
                    Some("agent_response") => {
                        if let Some(delta) = non_empty_str(step, "text_delta") {
                            let mut normalized = Map::new();
                            normalized.insert("delta".to_owned(), Value::from(delta));
                            self.handle_stream_event("text_delta", &normalized, events);
                        }
                        self.count_step_usage(step);
                    }
                    Some(ty) if ty.contains("think") || ty.contains("thought") => {
                        if let Some(delta) = non_empty_str(step, "text_delta") {
                            let mut normalized = Map::new();
                            normalized.insert("delta".to_owned(), Value::from(delta));
                            self.handle_stream_event("thinking_delta", &normalized, events);
                        }
                    }
                    _ => {}
                }
            }
            "result" => {
                if let Some(result) = body {
                    self.finish_agy_result(result, events);
                }
            }
            _ => {}
        }
    }

    /// A `step_type: "tool"` step: its call id is `<conversation_id>:<step_index>`, `ACTIVE` starts the tool card
    /// with `tool_info.parameters`, `DONE` finishes it with `tool_info.output` (none for an edit), and `ERROR`
    /// finishes it as failed with `tool_info.error.message` (agy's form for a denied or failed tool).
    fn handle_agy_tool_step(&mut self, step: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        let Some(index) = step.get("step_index").and_then(Value::as_u64) else {
            return;
        };
        let conversation = non_empty_str(step, "conversation_id")
            .or(self.session_id.as_deref())
            .unwrap_or("agy");
        let call_id = format!("{conversation}:{index}");
        let info = step.get("tool_info").and_then(Value::as_object);
        let name = non_empty_str(step, "tool_name")
            .or_else(|| info.and_then(|info| non_empty_str(info, "name")))
            .unwrap_or("tool")
            .to_owned();
        let state = non_empty_str(step, "state").unwrap_or("ACTIVE");
        let error = info
            .and_then(|info| info.get("error"))
            .or_else(|| step.get("error"))
            .filter(|error| {
                !matches!(error, Value::Null | Value::Bool(false)) && error.as_str() != Some("")
            });
        // A step that carries an error failed, whatever its state: a real Ask run once finished a denied read
        // without the `ERROR` state, and it showed as a successful read.
        let failed =
            error.is_some() || matches!(state, "ERROR" | "FAILED" | "CANCELED" | "CANCELLED");
        let finished = failed || state == "DONE";

        if !self.started_tools.contains(&call_id) && !self.finished_tools.contains(&call_id) {
            self.ensure_turn_open(None, None, events);
            self.tool_names.insert(call_id.clone(), name.clone());
            self.started_tools.insert(call_id.clone());
            events.push(AgentEvent::ToolCallStarted {
                call_id: call_id.clone(),
                name: name.clone(),
                arguments: info
                    .and_then(|info| info.get("parameters"))
                    .cloned()
                    .map(Box::new),
            });
        }
        if !finished || !self.finished_tools.insert(call_id.clone()) {
            return;
        }
        let output = if failed {
            error.and_then(|error| match error {
                Value::Object(error) => non_empty_str(error, "message").map(str::to_owned),
                other => extract_text_content(other),
            })
        } else {
            info.and_then(|info| info.get("output"))
                .and_then(extract_text_content)
        };
        events.push(AgentEvent::ToolCallFinished {
            call_id,
            name: Some(name),
            output,
            is_error: failed,
        });
    }

    fn count_step_usage(&mut self, step: &Map<String, Value>) {
        if non_empty_str(step, "state") != Some("DONE") {
            return;
        }
        let (Some(index), Some(usage)) = (
            step.get("step_index").and_then(Value::as_u64),
            step.get("usage").and_then(Value::as_object),
        ) else {
            return;
        };
        if self.usage_steps.insert(index) {
            add_usage(&mut self.turn_usage, &parse_antigravity_usage(usage));
        }
    }

    /// agy's `result`: the turn's own usage (summed from its steps), a failed `status`, `finished_reason`
    /// (`print_timeout`: the answer is partial; agy 1.4.11+) and the `denied_actions` it could not ask for.
    fn finish_agy_result(&mut self, result: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        if !self.saw_text
            && let Some(response) = non_empty_str(result, "response")
        {
            let mut normalized = Map::new();
            normalized.insert("delta".to_owned(), Value::from(response));
            self.handle_stream_event("text_delta", &normalized, events);
        }
        let usage = std::mem::take(&mut self.turn_usage);
        if !usage.is_empty() {
            events.push(AgentEvent::Usage { usage });
        }
        let finished_reason = non_empty_str(result, "finished_reason");
        let failed = non_empty_str(result, "status").is_some_and(|status| status != "SUCCESS")
            || finished_reason == Some("error");
        let reason = if failed {
            events.push(AgentEvent::Error {
                code: "antigravity_error".to_owned(),
                message: non_empty_str(result, "error")
                    .unwrap_or("Antigravity CLI turn failed")
                    .to_owned(),
                retryable: false,
            });
            TurnFinishReason::Error
        } else if finished_reason == Some("print_timeout") {
            events.push(AgentEvent::Error {
                code: "antigravity_timeout_warning".to_owned(),
                message: "Antigravity stopped at its print timeout (--print-timeout): the answer is partial."
                    .to_owned(),
                retryable: false,
            });
            TurnFinishReason::MaxTokens
        } else {
            map_antigravity_finish_reason(finished_reason)
        };
        let denied: Vec<&str> = result
            .get("denied_actions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .filter_map(|action| {
                non_empty_str(action, "display_name").or_else(|| non_empty_str(action, "action"))
            })
            .collect();
        if !denied.is_empty() {
            events.push(AgentEvent::Error {
                code: "antigravity_denied_warning".to_owned(),
                message: format!(
                    "Antigravity denied {}: the action needs approval, which Momo cannot give Antigravity yet. For work on files, use `agy` in a terminal, where it can ask you.",
                    denied.join(", ")
                ),
                retryable: false,
            });
        }
        let turn_id = self.current_turn_id.clone();
        let resume_handle = self.resume_handle().map(Box::new);
        self.reset_turn();
        events.push(AgentEvent::TurnFinished {
            turn_id,
            reason,
            resume_handle,
        });
    }

    fn capture_session_id(&mut self, obj: &Map<String, Value>) {
        let direct = non_empty_str(obj, "session_id")
            .or_else(|| non_empty_str(obj, "sessionId"))
            .or_else(|| non_empty_str(obj, "conversation_id"))
            .or_else(|| non_empty_str(obj, "conversationId"));
        if let Some(id) = direct {
            self.session_id = Some(id.to_owned());
            return;
        }
        if let Some(params) = obj.get("params").and_then(Value::as_object)
            && let Some(id) =
                non_empty_str(params, "sessionId").or_else(|| non_empty_str(params, "session_id"))
        {
            self.session_id = Some(id.to_owned());
        }
    }

    fn ensure_turn_open(
        &mut self,
        turn_id: Option<String>,
        model: Option<String>,
        events: &mut Vec<AgentEvent>,
    ) {
        if self.turn_open {
            return;
        }
        self.turn_open = true;
        if turn_id.is_some() {
            self.current_turn_id = turn_id.clone();
        }
        events.push(AgentEvent::TurnStarted {
            turn_id: self.current_turn_id.clone(),
            model,
            resume_handle: self.resume_handle().map(Box::new),
        });
    }

    fn handle_stream_event(
        &mut self,
        kind: &str,
        obj: &Map<String, Value>,
        events: &mut Vec<AgentEvent>,
    ) {
        match kind {
            "init" | "system" | "session_started" => {
                let model = non_empty_str(obj, "model").map(str::to_owned);
                events.push(AgentEvent::SessionStateChanged {
                    state: SessionLifecycleState::Ready,
                    detail: model,
                });
            }
            "turn_start" | "message_start" => {
                let turn_id = non_empty_str(obj, "turn_id")
                    .or_else(|| non_empty_str(obj, "turnId"))
                    .or_else(|| non_empty_str(obj, "id"))
                    .map(str::to_owned);
                let model = non_empty_str(obj, "model").map(str::to_owned);
                self.ensure_turn_open(turn_id, model, events);
            }
            "text_delta" | "content_delta" | "assistant_delta" => {
                let resolved = non_empty_str(obj, "delta")
                    .or_else(|| non_empty_str(obj, "text"))
                    .map(str::to_owned)
                    .or_else(|| obj.get("content").and_then(extract_text_content));
                if let Some(text) = resolved {
                    self.ensure_turn_open(None, None, events);
                    self.saw_text = true;
                    events.push(AgentEvent::TextDelta {
                        text,
                        block_index: value_as_u32(
                            obj.get("block_index").or_else(|| obj.get("index")),
                        ),
                    });
                }
            }
            "thinking_delta" | "thought_delta" => {
                if let Some(text) =
                    non_empty_str(obj, "delta").or_else(|| non_empty_str(obj, "text"))
                {
                    self.ensure_turn_open(None, None, events);
                    events.push(AgentEvent::ThinkingDelta {
                        text: text.to_owned(),
                        block_index: value_as_u32(
                            obj.get("block_index").or_else(|| obj.get("index")),
                        ),
                    });
                }
            }
            "tool_call_start" | "tool_use" => {
                let call_id = non_empty_str(obj, "call_id")
                    .or_else(|| non_empty_str(obj, "callId"))
                    .or_else(|| non_empty_str(obj, "id"))
                    .unwrap_or("agy-tool")
                    .to_owned();
                let name = non_empty_str(obj, "name")
                    .or_else(|| non_empty_str(obj, "tool_name"))
                    .or_else(|| non_empty_str(obj, "toolName"))
                    .unwrap_or("tool")
                    .to_owned();
                let arguments = obj
                    .get("arguments")
                    .or_else(|| obj.get("input"))
                    .cloned()
                    .map(Box::new);
                self.ensure_turn_open(None, None, events);
                self.tool_names.insert(call_id.clone(), name.clone());
                self.started_tools.insert(call_id.clone());
                events.push(AgentEvent::ToolCallStarted {
                    call_id,
                    name,
                    arguments,
                });
            }
            "tool_call_delta" => {
                let Some(call_id) = non_empty_str(obj, "call_id")
                    .or_else(|| non_empty_str(obj, "callId"))
                    .or_else(|| non_empty_str(obj, "id"))
                else {
                    return;
                };
                let arguments_delta = non_empty_str(obj, "arguments_delta")
                    .or_else(|| non_empty_str(obj, "argumentsDelta"))
                    .map(str::to_owned);
                let output_delta = non_empty_str(obj, "output_delta")
                    .or_else(|| non_empty_str(obj, "outputDelta"))
                    .or_else(|| non_empty_str(obj, "delta"))
                    .map(str::to_owned);
                if arguments_delta.is_some() || output_delta.is_some() {
                    self.ensure_turn_open(None, None, events);
                    events.push(AgentEvent::ToolCallDelta {
                        call_id: call_id.to_owned(),
                        arguments_delta,
                        output_delta,
                    });
                }
            }
            "tool_call_end" | "tool_result" => {
                let Some(call_id) = non_empty_str(obj, "call_id")
                    .or_else(|| non_empty_str(obj, "callId"))
                    .or_else(|| non_empty_str(obj, "id"))
                else {
                    return;
                };
                let name = non_empty_str(obj, "name")
                    .or_else(|| non_empty_str(obj, "tool_name"))
                    .or_else(|| non_empty_str(obj, "toolName"))
                    .map(str::to_owned)
                    .or_else(|| self.tool_names.get(call_id).cloned());
                let output = obj
                    .get("output")
                    .or_else(|| obj.get("result"))
                    .or_else(|| obj.get("content"))
                    .and_then(extract_text_content);
                let is_error = obj
                    .get("is_error")
                    .or_else(|| obj.get("isError"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                events.push(AgentEvent::ToolCallFinished {
                    call_id: call_id.to_owned(),
                    name,
                    output,
                    is_error,
                });
            }
            "approval_request" | "permission_request" => {
                self.push_approval(obj, events);
            }
            "usage" => {
                let target = obj.get("usage").and_then(Value::as_object).unwrap_or(obj);
                let usage = parse_antigravity_usage(target);
                if !usage.is_empty() {
                    events.push(AgentEvent::Usage { usage });
                }
            }
            "result" | "turn_end" | "done" => {
                if let Some(usage_obj) = obj.get("usage").and_then(Value::as_object) {
                    let usage = parse_antigravity_usage(usage_obj);
                    if !usage.is_empty() {
                        events.push(AgentEvent::Usage { usage });
                    }
                }
                let is_error = obj
                    .get("is_error")
                    .or_else(|| obj.get("isError"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if is_error {
                    let message = non_empty_str(obj, "error")
                        .or_else(|| non_empty_str(obj, "message"))
                        .unwrap_or("Antigravity CLI turn failed")
                        .to_owned();
                    events.push(AgentEvent::Error {
                        code: "antigravity_error".to_owned(),
                        message,
                        retryable: false,
                    });
                }
                let reason = if is_error {
                    TurnFinishReason::Error
                } else {
                    map_antigravity_finish_reason(
                        non_empty_str(obj, "reason")
                            .or_else(|| non_empty_str(obj, "stop_reason"))
                            .or_else(|| non_empty_str(obj, "stopReason"))
                            .or_else(|| non_empty_str(obj, "subtype")),
                    )
                };
                let turn_id = non_empty_str(obj, "turn_id")
                    .or_else(|| non_empty_str(obj, "turnId"))
                    .map(str::to_owned)
                    .or_else(|| self.current_turn_id.clone());
                let resume_handle = self.resume_handle().map(Box::new);
                self.reset_turn();
                events.push(AgentEvent::TurnFinished {
                    turn_id,
                    reason,
                    resume_handle,
                });
            }
            "error" => {
                let code = non_empty_str(obj, "code")
                    .unwrap_or("antigravity_error")
                    .to_owned();
                let message = non_empty_str(obj, "message")
                    .or_else(|| non_empty_str(obj, "error"))
                    .unwrap_or("Antigravity CLI error")
                    .to_owned();
                let retryable = obj
                    .get("retryable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                events.push(AgentEvent::Error {
                    code,
                    message,
                    retryable,
                });
            }
            _ => {}
        }
    }

    fn handle_acp_method(
        &mut self,
        method: &str,
        obj: &Map<String, Value>,
        events: &mut Vec<AgentEvent>,
    ) {
        let Some(params) = obj.get("params").and_then(Value::as_object) else {
            return;
        };
        match method {
            "session/update" => {
                let update = params
                    .get("update")
                    .and_then(Value::as_object)
                    .unwrap_or(params);
                match non_empty_str(update, "sessionUpdate") {
                    Some("agent_message_chunk") => {
                        if let Some(text) = update
                            .get("content")
                            .and_then(extract_text_content)
                            .or_else(|| non_empty_str(update, "text").map(str::to_owned))
                        {
                            self.ensure_turn_open(None, None, events);
                            events.push(AgentEvent::TextDelta {
                                text,
                                block_index: None,
                            });
                        }
                    }
                    Some("agent_thought_chunk") => {
                        if let Some(text) = update
                            .get("content")
                            .and_then(extract_text_content)
                            .or_else(|| non_empty_str(update, "text").map(str::to_owned))
                        {
                            self.ensure_turn_open(None, None, events);
                            events.push(AgentEvent::ThinkingDelta {
                                text,
                                block_index: None,
                            });
                        }
                    }
                    Some("tool_call") => {
                        let call_id = non_empty_str(update, "toolCallId")
                            .unwrap_or("acp-tool")
                            .to_owned();
                        let name = non_empty_str(update, "title")
                            .or_else(|| non_empty_str(update, "kind"))
                            .unwrap_or("tool")
                            .to_owned();
                        let arguments = update.get("rawInput").cloned().map(Box::new);
                        self.ensure_turn_open(None, None, events);
                        self.tool_names.insert(call_id.clone(), name.clone());
                        self.started_tools.insert(call_id.clone());
                        events.push(AgentEvent::ToolCallStarted {
                            call_id,
                            name,
                            arguments,
                        });
                    }
                    Some("tool_call_update") => {
                        let Some(call_id) = non_empty_str(update, "toolCallId") else {
                            return;
                        };
                        let status = non_empty_str(update, "status");
                        let output = update
                            .get("rawOutput")
                            .or_else(|| update.get("content"))
                            .and_then(extract_text_content);
                        match status {
                            Some("completed" | "failed") => {
                                events.push(AgentEvent::ToolCallFinished {
                                    call_id: call_id.to_owned(),
                                    name: self.tool_names.get(call_id).cloned(),
                                    output,
                                    is_error: status == Some("failed"),
                                });
                            }
                            _ => {
                                if let Some(delta) = output {
                                    events.push(AgentEvent::ToolCallDelta {
                                        call_id: call_id.to_owned(),
                                        arguments_delta: None,
                                        output_delta: Some(delta),
                                    });
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            "session/request_permission" => {
                let request_id = obj
                    .get("id")
                    .map(|val| match val {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_else(|| "acp-perm".to_owned());
                let tool_call = params.get("toolCall").and_then(Value::as_object);
                let tool_name = tool_call
                    .and_then(|tc| non_empty_str(tc, "title").or_else(|| non_empty_str(tc, "kind")))
                    .map(str::to_owned);
                let summary = tool_name
                    .clone()
                    .unwrap_or_else(|| "Antigravity permission requested".to_owned());
                let kind = classify_approval_kind(
                    tool_call.and_then(|tc| non_empty_str(tc, "kind")),
                    tool_name.as_deref(),
                );
                events.push(AgentEvent::ApprovalRequested {
                    request_id,
                    tool_name,
                    summary,
                    kind,
                    payload: Some(Box::new(Value::Object(params.clone()))),
                });
                events.push(AgentEvent::SessionStateChanged {
                    state: SessionLifecycleState::WaitingForApproval,
                    detail: Some(method.to_owned()),
                });
            }
            _ => {}
        }
    }

    fn push_approval(&self, obj: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        let request_id = non_empty_str(obj, "request_id")
            .or_else(|| non_empty_str(obj, "requestId"))
            .or_else(|| non_empty_str(obj, "id"))
            .unwrap_or("agy-approval")
            .to_owned();
        let tool_name = non_empty_str(obj, "tool_name")
            .or_else(|| non_empty_str(obj, "toolName"))
            .or_else(|| non_empty_str(obj, "tool"))
            .map(str::to_owned);
        let summary = non_empty_str(obj, "summary")
            .or_else(|| non_empty_str(obj, "reason"))
            .or_else(|| non_empty_str(obj, "message"))
            .unwrap_or("Antigravity approval requested")
            .to_owned();
        let kind = classify_approval_kind(non_empty_str(obj, "kind"), tool_name.as_deref());
        events.push(AgentEvent::ApprovalRequested {
            request_id,
            tool_name,
            summary,
            kind,
            payload: Some(Box::new(Value::Object(obj.clone()))),
        });
        events.push(AgentEvent::SessionStateChanged {
            state: SessionLifecycleState::WaitingForApproval,
            detail: None,
        });
    }
}

fn classify_approval_kind(kind_hint: Option<&str>, tool_name: Option<&str>) -> ApprovalKind {
    let hint = kind_hint
        .or(tool_name)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if hint.contains("command") || hint.contains("shell") || hint.contains("exec") {
        ApprovalKind::CommandExecution
    } else if hint.contains("edit") || hint.contains("write") || hint.contains("file") {
        ApprovalKind::FileEdit
    } else if hint.contains("question") || hint.contains("ask") {
        ApprovalKind::UserQuestion
    } else if !hint.is_empty() {
        ApprovalKind::ToolExecution
    } else {
        ApprovalKind::Generic
    }
}

fn parse_antigravity_usage(obj: &Map<String, Value>) -> TokenUsage {
    TokenUsage {
        input_tokens: value_as_u64(obj.get("input_tokens").or_else(|| obj.get("inputTokens"))),
        output_tokens: value_as_u64(obj.get("output_tokens").or_else(|| obj.get("outputTokens"))),
        cache_read_tokens: value_as_u64(
            obj.get("cache_read_tokens")
                .or_else(|| obj.get("cacheReadTokens")),
        ),
        cache_write_tokens: value_as_u64(
            obj.get("cache_write_tokens")
                .or_else(|| obj.get("cacheWriteTokens")),
        ),
        // agy reports reasoning as `thinking_tokens`.
        reasoning_tokens: value_as_u64(
            obj.get("reasoning_tokens")
                .or_else(|| obj.get("reasoningTokens"))
                .or_else(|| obj.get("thinking_tokens")),
        ),
        cost_usd: obj
            .get("cost_usd")
            .or_else(|| obj.get("costUsd"))
            .and_then(Value::as_f64),
    }
}

fn add_usage(total: &mut TokenUsage, step: &TokenUsage) {
    total.input_tokens += step.input_tokens;
    total.output_tokens += step.output_tokens;
    total.cache_read_tokens += step.cache_read_tokens;
    total.cache_write_tokens += step.cache_write_tokens;
    total.reasoning_tokens += step.reasoning_tokens;
    total.cost_usd = match (total.cost_usd, step.cost_usd) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    };
}

fn map_antigravity_finish_reason(reason: Option<&str>) -> TurnFinishReason {
    match reason {
        Some("completed" | "success" | "end_turn" | "stop") | None => TurnFinishReason::Completed,
        Some("interrupted" | "cancelled" | "aborted") => TurnFinishReason::Interrupted,
        Some("max_tokens" | "length") => TurnFinishReason::MaxTokens,
        Some("tool_use" | "tool_calls") => TurnFinishReason::ToolUse,
        Some("error" | "failed") => TurnFinishReason::Error,
        _ => TurnFinishReason::Unknown,
    }
}

/// Pumps NDJSON / ACP lines from `reader` through [`AntigravityStreamParser`] into `tx`, returning
/// the observed [`ResumeHandle`] if `agy` reported a session ID.
pub async fn pump_antigravity_stream<R: AsyncBufRead + Unpin>(
    reader: R,
    parser: &mut AntigravityStreamParser,
    tx: &mpsc::Sender<AgentEvent>,
) -> Result<Option<ResumeHandle>, AgentError> {
    let mut reader = reader;
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            break;
        }
        match parser.parse_line(&line) {
            Ok(events) => {
                for event in events {
                    if tx.send(event).await.is_err() {
                        return Ok(parser.resume_handle());
                    }
                }
            }
            Err(error) => {
                let _ = tx
                    .send(AgentEvent::Error {
                        code: error.code().to_owned(),
                        message: error.to_string(),
                        retryable: false,
                    })
                    .await;
            }
        }
    }
    Ok(parser.resume_handle())
}

/// What one agy run's stdout left for the turn's closing: whether a `TurnFinished` reached the session, the
/// failed or cut-off result held back until agy exits (so its exit status and stderr join that one diagnostic),
/// and why the approval mode's permission policy was not confirmed (the user's message then never reached agy).
#[derive(Debug, Default)]
struct PumpOutcome {
    saw_turn_finished: bool,
    held_result: Vec<AgentEvent>,
    policy_failure: Option<PolicyFailure>,
}

/// The permission policy a run must report in `init` before it acts, and the user's message held back until it does.
struct PolicyGate<'a> {
    required_permission_mode: Option<&'a str>,
    held_input: Option<(tokio::process::ChildStdin, String)>,
    /// Set once the held message is written to agy.
    input_sent: &'a std::sync::atomic::AtomicBool,
}

/// Why a strict-mode run was stopped before Momo wrote the user's message to agy.
#[derive(Debug)]
enum PolicyFailure {
    /// agy's `init` reported this `permission_mode` (empty: none, or agy acted before its `init`).
    Mode(String),
    /// agy ended or stayed silent past [`AGY_INIT_TIMEOUT`] without an `init`.
    NotReported,
}

async fn send_tagged(
    tx: &mpsc::Sender<(Option<u64>, AgentEvent)>,
    my_gen: Option<u64>,
    runtime: &AntigravitySessionRuntime,
    event: AgentEvent,
) -> bool {
    if let Err(error) = runtime.observe_event(&event) {
        let _ = tx
            .send((
                my_gen,
                AgentEvent::Error {
                    code: error.code().to_owned(),
                    message: error.to_string(),
                    retryable: false,
                },
            ))
            .await;
    }
    tx.send((my_gen, event)).await.is_ok()
}

async fn pump_antigravity_stream_inner<R: AsyncBufRead + Unpin>(
    mut reader: R,
    parser: &mut AntigravityStreamParser,
    tx: &mpsc::Sender<(Option<u64>, AgentEvent)>,
    my_gen: Option<u64>,
    runtime: &AntigravitySessionRuntime,
    gate: PolicyGate<'_>,
    exited: &tokio::sync::watch::Receiver<bool>,
) -> Result<PumpOutcome, AgentError> {
    let PolicyGate {
        required_permission_mode,
        mut held_input,
        input_sent,
    } = gate;
    let mut outcome = PumpOutcome::default();
    let mut line = String::new();
    let mut bound_id: Option<String> = None;
    let mut policy_checked = required_permission_mode.is_none();
    let init_deadline = tokio::time::Instant::now() + AGY_INIT_TIMEOUT;
    loop {
        line.clear();
        let read = if policy_checked {
            reader.read_line(&mut line).await?
        } else {
            match tokio::time::timeout_at(init_deadline, reader.read_line(&mut line)).await {
                Ok(read) => read?,
                Err(_) => {
                    outcome.policy_failure = Some(PolicyFailure::NotReported);
                    return Ok(outcome);
                }
            }
        };
        if read == 0 {
            if !policy_checked {
                outcome.policy_failure = Some(PolicyFailure::NotReported);
            }
            break;
        }
        let events = match parser.parse_line(&line) {
            Ok(events) => events,
            Err(error) => {
                let _ = tx
                    .send((
                        my_gen,
                        AgentEvent::Error {
                            code: error.code().to_owned(),
                            message: error.to_string(),
                            retryable: false,
                        },
                    ))
                    .await;
                continue;
            }
        };
        if !policy_checked {
            match parser.permission_mode() {
                Some(mode) if Some(mode) == required_permission_mode => {
                    policy_checked = true;
                    // agy reports its policy in `init` before it reads stdin (agy 1.5.20 prints `init` about 3 s
                    // after start with stdin open and empty), so the user's message is written only now.
                    if let Some((mut stdin, message)) = held_input.take() {
                        input_sent.store(true, std::sync::atomic::Ordering::Relaxed);
                        stdin.write_all(message.as_bytes()).await?;
                        stdin.shutdown().await?;
                    }
                }
                Some(mode) => {
                    outcome.policy_failure = Some(PolicyFailure::Mode(mode.to_owned()));
                    return Ok(outcome);
                }
                // Anything agy does before its `init` would run unchecked.
                None if !events.is_empty() => {
                    outcome.policy_failure = Some(PolicyFailure::Mode(String::new()));
                    return Ok(outcome);
                }
                None => {}
            }
        }
        // The next turn resumes this conversation: bind its id before any event (above all `TurnFinished`)
        // reaches the session, not after agy exits.
        if parser.session_id() != bound_id.as_deref()
            && let Some(handle) = parser.resume_handle()
        {
            bound_id = Some(handle.native_id.clone());
            if let Err(error) = runtime.set_resume_handle(handle) {
                let _ = tx
                    .send((
                        my_gen,
                        AgentEvent::Error {
                            code: error.code().to_owned(),
                            message: error.to_string(),
                            retryable: false,
                        },
                    ))
                    .await;
            }
        }
        let closes_abnormally = events.iter().any(|event| {
            matches!(
                event,
                AgentEvent::TurnFinished {
                    reason: TurnFinishReason::Error | TurnFinishReason::MaxTokens,
                    ..
                }
            )
        });
        if closes_abnormally {
            outcome.held_result.extend(events);
            continue;
        }
        for event in events {
            let finished = matches!(event, AgentEvent::TurnFinished { .. });
            if finished {
                runtime.mark_settling(exited.clone());
            }
            if !send_tagged(tx, my_gen, runtime, event).await {
                return Ok(outcome);
            }
            outcome.saw_turn_finished |= finished;
        }
    }
    Ok(outcome)
}

/// Folds agy's exit status and stderr into the held result's diagnostic, leaving out the stderr lines that only
/// repeat it (`error: <the same message>`) and agy's machine-readable `AGY_ERROR:` line.
fn fold_exit_into_result(
    held: &mut [AgentEvent],
    status: Option<std::process::ExitStatus>,
    stderr_tail: &str,
) {
    let Some(status) = status.filter(|status| !status.success()) else {
        return;
    };
    let Some(AgentEvent::Error { message, .. }) = held
        .iter_mut()
        .find(|event| matches!(event, AgentEvent::Error { .. }))
    else {
        return;
    };
    let known = message.trim().to_owned();
    let extra: Vec<&str> = stderr_tail
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty() && !line.starts_with("AGY_ERROR:") && !line.contains(&known)
        })
        .collect();
    message.push_str(&format!(
        " ({})",
        format_nonzero_exit("agy CLI", status, &extra.join("\n"))
    ));
}

/// Drains agy's stderr into a bounded tail like `spawn_bounded_stderr`, and shows each `warning:` line as it
/// arrives: agy reports there that a chosen mode is not in effect (`warning: --mode auto is not available for
/// this account; continuing in the default mode.`) and still exits 0.
fn spawn_agy_stderr(
    stderr: Option<tokio::process::ChildStderr>,
    tx: mpsc::Sender<(Option<u64>, AgentEvent)>,
    my_gen: Option<u64>,
) -> tokio::task::JoinHandle<String> {
    const LINE_LIMIT: usize = 4096;
    tokio::spawn(async move {
        let Some(mut stderr) = stderr else {
            return String::new();
        };
        let mut tail: std::collections::VecDeque<u8> = std::collections::VecDeque::new();
        let mut current: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = match tokio::io::AsyncReadExt::read(&mut stderr, &mut buf).await {
                Ok(0) | Err(_) => 0,
                Ok(n) => n,
            };
            let at_eof = n == 0;
            for &byte in &buf[..n] {
                if byte == b'\n' {
                    forward_agy_warning(&tx, my_gen, &current).await;
                    current.clear();
                } else if current.len() < LINE_LIMIT {
                    current.push(byte);
                }
            }
            tail.extend(&buf[..n]);
            let overflow = tail.len().saturating_sub(STDERR_TAIL_LIMIT_BYTES);
            if overflow > 0 {
                tail.drain(..overflow);
            }
            if at_eof {
                forward_agy_warning(&tx, my_gen, &current).await;
                break;
            }
        }
        let bytes: Vec<u8> = tail.into_iter().collect();
        String::from_utf8_lossy(&bytes).trim().to_owned()
    })
}

async fn forward_agy_warning(
    tx: &mpsc::Sender<(Option<u64>, AgentEvent)>,
    my_gen: Option<u64>,
    line: &[u8],
) {
    let line = String::from_utf8_lossy(line);
    let Some(warning) = line.trim().strip_prefix("warning:") else {
        return;
    };
    let _ = tx
        .send((
            my_gen,
            AgentEvent::Error {
                code: "antigravity_warning".to_owned(),
                message: format!("Antigravity: {}", warning.trim()),
                retryable: false,
            },
        ))
        .await;
}

struct AntigravitySessionRuntime {
    spec: SessionSpec,
    binary: PathBuf,
    is_windows: bool,
    event_tx: mpsc::Sender<(Option<u64>, AgentEvent)>,
    resume_handle: StdMutex<Option<ResumeHandle>>,
    transcript: StdMutex<CliTranscriptJournal>,
    active_cancel: TurnCancelSlot,
    /// Exit signal of the last agy run whose result already reached the session: agy keeps running (saving the
    /// conversation) for a moment after it, and the next turn waits for that instead of killing it.
    settling: StdMutex<Option<tokio::sync::watch::Receiver<bool>>>,
    mode_notice_shown: std::sync::atomic::AtomicBool,
    /// R8 P1-6: Prior conversation history handed off on fresh thread after account switch.
    pending_handoff_history: StdMutex<Vec<crate::agent::types::HistoryMessage>>,
}

impl AntigravitySessionRuntime {
    fn mark_settling(&self, exited: tokio::sync::watch::Receiver<bool>) {
        *self
            .settling
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(exited);
    }

    async fn wait_previous_run(&self) {
        let previous = self
            .settling
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(mut exited) = previous {
            let _ = tokio::time::timeout(AGY_SETTLE_TIMEOUT, exited.wait_for(|done| *done)).await;
        }
    }

    fn cancel_active_turn(&self) -> bool {
        self.active_cancel.cancel()
    }

    fn current_resume_handle(&self) -> Option<ResumeHandle> {
        self.resume_handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn set_resume_handle(&self, mut handle: ResumeHandle) -> Result<(), AgentError> {
        if let Some(acct) = &self.spec.account_id {
            handle.set_account_id(acct.clone());
        }
        let previous = self
            .resume_handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .replace(handle.clone());
        let mut transcript = self
            .transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        transcript.bind_native_id(&handle.native_id)?;
        // The tab's Momo id served until agy named the conversation: its journal was just copied to agy's id.
        if let Some(previous) = previous
            && previous.native_id != handle.native_id
            && is_pending_conversation(&previous.native_id)
        {
            transcript.forget_native_id(&previous.native_id)?;
        }
        Ok(())
    }

    fn record_not_sent(&self, notice: &str) -> Result<(), AgentError> {
        self.transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .record_not_sent(notice)
    }

    fn flush_checkpoint(&self, handle: &ResumeHandle) -> Result<(), AgentError> {
        self.transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .flush_checkpoint(&handle.native_id)?;
        *self
            .resume_handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle.clone());
        Ok(())
    }

    fn record_user(
        &self,
        prompt: &str,
        attachments: &[crate::agent::types::TurnAttachment],
    ) -> Result<(), AgentError> {
        self.transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .record_user(prompt, attachments)
    }

    fn observe_event(&self, event: &AgentEvent) -> Result<(), AgentError> {
        self.transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .observe_event(event)
    }

    fn transcript_messages(&self) -> Vec<Value> {
        self.transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .omp_messages()
    }
}

static ACTIVE_ANTIGRAVITY_TURN_DIRS: std::sync::LazyLock<
    StdMutex<std::collections::HashSet<PathBuf>>,
> = std::sync::LazyLock::new(|| StdMutex::new(std::collections::HashSet::new()));

/// Ephemeral per-turn `0600` credential directory (`<ANTIGRAVITY_HOME>/.turns/<account>-<rand>/auth.json`)
/// materialized for the lifetime of a single `agy` turn. Each concurrent turn receives its own
/// unique directory so concurrent turns on the same account NEVER overwrite or delete each other's
/// `auth.json`. Automatically removed on drop, with orphan sweep for directories left by crashed runs.
pub(crate) struct EphemeralAntigravityAuth {
    pub(crate) turn_dir: PathBuf,
    pub(crate) auth_path: PathBuf,
}

impl Drop for EphemeralAntigravityAuth {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.auth_path);
        let _ = std::fs::remove_dir_all(&self.turn_dir);
        ACTIVE_ANTIGRAVITY_TURN_DIRS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.turn_dir);
    }
}

/// Removes orphaned `<home>/.turns/*` directories from prior crashed processes without touching
/// any directory currently owned by a live or starting concurrent turn.
///
/// Holds `ACTIVE_ANTIGRAVITY_TURN_DIRS` across directory enumeration + deletion while every new
/// turn inserts its `turn_dir` BEFORE creating it on disk, eliminating any race between concurrent
/// turn startup and orphan cleanup.
pub(crate) fn sweep_orphan_antigravity_turn_dirs(home_path: &std::path::Path) {
    let turns_root = home_path.join(".turns");
    let Ok(root_meta) = std::fs::symlink_metadata(&turns_root) else {
        return;
    };
    if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
        return;
    }
    let active = ACTIVE_ANTIGRAVITY_TURN_DIRS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Ok(entries) = std::fs::read_dir(&turns_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if active.contains(&path) {
            continue;
        }
        if let Ok(meta) = std::fs::symlink_metadata(&path)
            && !meta.file_type().is_symlink()
        {
            if meta.file_type().is_dir() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

pub(crate) fn materialize_antigravity_auth(
    account_id: &str,
    effective_env: &mut BTreeMap<String, String>,
) -> Result<Option<EphemeralAntigravityAuth>, AgentError> {
    let secret = crate::accounts::resolve_antigravity_secret(account_id).map_err(|message| {
        AgentError::InvalidSpec {
            message: format!(
                "failed to decrypt Antigravity credentials for `{account_id}`: {message}"
            ),
        }
    })?;
    let Some(secret_text) = secret else {
        return Ok(None);
    };
    let home = effective_env
        .get("ANTIGRAVITY_HOME")
        .ok_or_else(|| AgentError::InvalidSpec {
            message: format!("account `{account_id}` is missing isolated ANTIGRAVITY_HOME"),
        })?
        .clone();
    let home_path = PathBuf::from(&home);
    if let Ok(meta) = std::fs::symlink_metadata(&home_path)
        && meta.file_type().is_symlink()
    {
        return Err(AgentError::InvalidSpec {
            message: "refusing to use symlinked ANTIGRAVITY_HOME".to_owned(),
        });
    }
    sweep_orphan_antigravity_turn_dirs(&home_path);

    let turns_root = home_path.join(".turns");
    if let Ok(meta) = std::fs::symlink_metadata(&turns_root)
        && (meta.file_type().is_symlink() || !meta.file_type().is_dir())
    {
        return Err(AgentError::InvalidSpec {
            message: "refusing to use symlinked or invalid Antigravity .turns directory".to_owned(),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(&turns_root)
            .map_err(|err| AgentError::InvalidSpec {
                message: format!("failed to create Antigravity .turns directory: {err}"),
            })?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(&turns_root).map_err(|err| AgentError::InvalidSpec {
            message: format!("failed to create Antigravity .turns directory: {err}"),
        })?;
    }

    let mut nonce = [0u8; 16];
    crate::sys::random(&mut nonce).map_err(|err| AgentError::InvalidSpec {
        message: format!("failed to generate Antigravity turn token: {err}"),
    })?;
    let turn_dir = turns_root.join(format!("{account_id}-{}", crate::hex(&nonce)));
    let auth_path = turn_dir.join("auth.json");

    // Register `turn_dir` in `ACTIVE_ANTIGRAVITY_TURN_DIRS` BEFORE creating it on disk, and create
    // the drop guard immediately so any concurrent sweep sees it as active and any subsequent error
    // unregisters and removes it cleanly.
    ACTIVE_ANTIGRAVITY_TURN_DIRS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(turn_dir.clone());
    let guard = EphemeralAntigravityAuth {
        turn_dir: turn_dir.clone(),
        auth_path: auth_path.clone(),
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder
            .create(&turn_dir)
            .map_err(|err| AgentError::InvalidSpec {
                message: format!("failed to create ephemeral Antigravity turn directory: {err}"),
            })?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(&turn_dir).map_err(|err| AgentError::InvalidSpec {
            message: format!("failed to create ephemeral Antigravity turn directory: {err}"),
        })?;
    }
    crate::disk::tree::write_atomic_if(
        &auth_path,
        secret_text.as_bytes(),
        Some(0o600),
        0o700,
        &|| true,
    )
    .map_err(|fault| AgentError::InvalidSpec {
        message: format!(
            "failed to materialize isolated Antigravity credentials: {}",
            fault.message
        ),
    })?;
    // Point this turn's isolated env at its unique per-turn auth dir & file so concurrent turns
    // never overwrite or delete each other's credentials.
    effective_env.insert(
        "ANTIGRAVITY_HOME".to_owned(),
        turn_dir.to_string_lossy().into_owned(),
    );
    effective_env.insert(
        "GOOGLE_APPLICATION_CREDENTIALS".to_owned(),
        auth_path.to_string_lossy().into_owned(),
    );
    Ok(Some(guard))
}

/// Concrete [`AgentAdapter`] driving Google Antigravity CLI (`agy`) over structured JSON streams.
pub struct AntigravityCliAdapter {
    binary_override: Option<PathBuf>,
    discovery_env: Option<DiscoveryEnv>,
    journal_store: Option<Arc<JournalStore>>,
    sessions: Arc<StdMutex<HashMap<u64, Arc<AntigravitySessionRuntime>>>>,
}

impl Default for AntigravityCliAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl AntigravityCliAdapter {
    pub fn new() -> Self {
        Self {
            binary_override: None,
            discovery_env: None,
            journal_store: None,
            sessions: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    /// Pins an explicit `agy` binary path (useful for tests and custom installs).
    pub fn with_binary(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary_override: Some(binary.into()),
            discovery_env: None,
            journal_store: None,
            sessions: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    /// Uses a custom [`DiscoveryEnv`] instead of reading the host environment.
    pub fn with_discovery_env(env: DiscoveryEnv) -> Self {
        Self {
            binary_override: None,
            discovery_env: Some(env),
            journal_store: None,
            sessions: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    /// Persists CLI session transcripts in `store` so restored sessions hydrate prior history.
    pub fn with_journal_store(mut self, store: Arc<JournalStore>) -> Self {
        self.journal_store = Some(store);
        self
    }

    fn resolve_binary(&self) -> Result<(PathBuf, bool), AgentError> {
        let is_windows = self
            .discovery_env
            .as_ref()
            .map_or(cfg!(windows), |env| env.is_windows);
        if let Some(path) = &self.binary_override {
            return Ok((path.clone(), is_windows));
        }
        let info = match &self.discovery_env {
            Some(env) => detect_cli_in(self.id(), env),
            None => detect_cli(self.id()),
        };
        info.binary_path
            .map(|path| (path, is_windows))
            .ok_or_else(|| AgentError::NotInstalled {
                backend: self.id(),
                detail: info
                    .detail
                    .unwrap_or_else(|| "agy CLI binary not found on PATH".to_owned()),
            })
    }

    fn lookup_session(
        &self,
        instance_id: u64,
    ) -> Result<Arc<AntigravitySessionRuntime>, AgentError> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&instance_id)
            .cloned()
            .ok_or(AgentError::SessionNotReady {
                state: SessionLifecycleState::Stopped,
            })
    }
}

impl AgentAdapter for AntigravityCliAdapter {
    fn id(&self) -> BackendId {
        BackendId::ProviderCli(ProviderCliKind::Antigravity)
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::provider_cli(ProviderCliKind::Antigravity)
    }

    fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
        let report = if let Some(path) = &self.binary_override {
            let mut installed =
                InstalledBackend::available(self.id(), DiscoverySource::UserInstall);
            installed.executable_path = Some(path.clone());
            installed
        } else {
            let info = match &self.discovery_env {
                Some(env) => detect_cli_in(self.id(), env),
                None => detect_cli(self.id()),
            };
            info.to_installed_backend()
        };
        Box::pin(async move { report })
    }

    fn start(&self, mut spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        let resolved = self.resolve_binary();
        let backend = self.id();
        let caps = self.capabilities();
        let sessions = Arc::clone(&self.sessions);
        let journal_store = self.journal_store.clone();
        Box::pin(async move {
            let (binary, is_windows) = resolved?;
            if let Some(resume) = &spec.resume
                && resume.backend != backend
            {
                return Err(AgentError::InvalidResumeHandle {
                    expected: backend,
                    found: resume.backend,
                });
            }
            // Fail closed on invalid isolated_env / unisolated account_id before accepting the session.
            let effective_env = resolve_effective_cli_env(backend, &spec)?;
            check_agy_version(
                probe_agy_version(&binary, is_windows, &effective_env).await,
                spec.approval_mode,
                is_windows,
            )?;
            let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
            let initial_resume = spec
                .resume
                .clone()
                .filter(|h| h.compatible_with_account(spec.account_id.as_deref()));
            spec.resume = initial_resume.clone();
            let session_id = spec.session_id.clone();
            let transcript = CliTranscriptJournal::new(
                backend,
                spec.cwd.clone(),
                spec.model.clone(),
                journal_store,
                initial_resume.as_ref().map(|h| h.native_id.as_str()),
            );

            let handoff_history = if initial_resume.is_none() {
                spec.initial_history.clone()
            } else {
                Vec::new()
            };
            let runtime = Arc::new(AntigravitySessionRuntime {
                spec,
                binary,
                is_windows,
                event_tx: tx.clone(),
                resume_handle: StdMutex::new(initial_resume.clone()),
                transcript: StdMutex::new(transcript),
                active_cancel: TurnCancelSlot::new(),
                settling: StdMutex::new(None),
                mode_notice_shown: std::sync::atomic::AtomicBool::new(false),
                pending_handoff_history: StdMutex::new(handoff_history),
            });
            let mut session = AgentSession::new_tagged(session_id, backend, caps, rx);
            if let Some(handle) = initial_resume {
                session.set_resume_handle(handle);
            }
            sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(session.instance_id(), runtime);

            let _ = tx
                .send((
                    None,
                    AgentEvent::SessionStateChanged {
                        state: SessionLifecycleState::Ready,
                        detail: None,
                    },
                ))
                .await;

            Ok(session)
        })
    }

    fn send_turn<'a>(
        &'a self,
        session: &'a AgentSession,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = self.lookup_session(session.instance_id());
        let backend = self.id();
        Box::pin(async move {
            if !input.attachments.is_empty() {
                return Err(AgentError::UnsupportedCapability {
                    backend,
                    capability: "attachments".to_owned(),
                });
            }
            let runtime = runtime?;
            let my_gen = input.turn_gen;
            runtime.wait_previous_run().await;
            // A new tab's conversation gets a Momo id first, so its message is on disk before agy may run (and stays
            // there if agy is refused or stopped before it receives it).
            if runtime.current_resume_handle().is_none() {
                runtime.set_resume_handle(new_pending_conversation()?)?;
            }
            runtime.record_user(&input.prompt, &input.attachments)?;
            let resume_id = runtime
                .current_resume_handle()
                .map(|handle| handle.native_id);
            let cmd_spec = build_antigravity_command(
                runtime.binary.clone(),
                &runtime.spec,
                Some(&input),
                resume_id.as_deref(),
                runtime.is_windows,
            );
            let mut effective_env = resolve_effective_cli_env(backend, &runtime.spec)?;
            let ephemeral_auth = match runtime.spec.account_id.as_deref() {
                Some(account_id) => materialize_antigravity_auth(account_id, &mut effective_env)?,
                None => None,
            };
            let mut cmd =
                build_tokio_command(&cmd_spec, Some(&runtime.spec.cwd), &effective_env, &[]);

            let (mut child, mut process_tree) = spawn_managed_child(&mut cmd, "agy CLI")?;
            let tx = runtime.event_tx.clone();
            if let Some(notice) = antigravity_mode_notice(runtime.spec.approval_mode)
                && !runtime
                    .mode_notice_shown
                    .swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                let _ = tx
                    .send((
                        my_gen,
                        AgentEvent::Error {
                            code: "antigravity_mode_notice".to_owned(),
                            message: notice.to_owned(),
                            retryable: false,
                        },
                    ))
                    .await;
            }
            let stderr_task = spawn_agy_stderr(child.stderr.take(), tx.clone(), my_gen);

            let handoff = std::mem::take(
                &mut *runtime
                    .pending_handoff_history
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            );
            let effective_prompt =
                crate::agent::types::format_history_handoff_prompt(&handoff, &input.prompt);
            // Under a strict mode the message waits until agy's `init` confirms the policy (the pump writes it);
            // otherwise it goes now.
            let required_permission_mode =
                antigravity_required_permission_mode(runtime.spec.approval_mode);
            let message = antigravity_stdin_turn(&effective_prompt);
            let mut held_input = None;
            if let Some(mut stdin) = child.stdin.take() {
                if required_permission_mode.is_some() {
                    held_input = Some((stdin, message));
                } else {
                    stdin.write_all(message.as_bytes()).await?;
                    stdin.shutdown().await?;
                }
            }

            let stdout = child.stdout.take().ok_or_else(|| AgentError::SpawnFailed {
                message: "agy CLI child stdout pipe unavailable".to_owned(),
            })?;

            let (turn_gen, mut cancel_rx) = runtime.active_cancel.begin();

            let (exited_tx, exited_rx) = tokio::sync::watch::channel(false);
            let runtime_bg = Arc::clone(&runtime);
            tokio::spawn(async move {
                // Keep decrypted ephemeral auth file alive for the duration of the child turn
                // and remove it automatically as soon as this task finishes or is cancelled.
                let _ephemeral_auth_guard = ephemeral_auth;
                let mut parser = AntigravityStreamParser::new();
                let reader = BufReader::new(stdout);
                let mut stream_interrupted = false;
                let mut outcome = PumpOutcome::default();
                let mut stream_error: Option<AgentError> = None;
                let input_sent =
                    std::sync::atomic::AtomicBool::new(required_permission_mode.is_none());

                tokio::select! {
                    result = pump_antigravity_stream_inner(reader, &mut parser, &tx, my_gen, &runtime_bg, PolicyGate { required_permission_mode, held_input, input_sent: &input_sent }, &exited_rx) => {
                        match result {
                            Ok(done) => outcome = done,
                            Err(error) => stream_error = Some(error),
                        }
                    }
                    _ = &mut cancel_rx => {
                        stream_interrupted = true;
                    }
                }

                // A run whose permission policy was not confirmed is stopped before it gets the user's message.
                let breach = outcome.policy_failure.take();
                let (interrupted, exit_status, stderr_tail) = finish_cli_child(
                    &mut child,
                    &mut process_tree,
                    stderr_task,
                    &mut cancel_rx,
                    stream_interrupted || breach.is_some(),
                )
                .await;
                let _ = exited_tx.send(true);

                let finish = |reason| AgentEvent::TurnFinished {
                    turn_id: input.turn_id.clone(),
                    reason,
                    resume_handle: runtime_bg.current_resume_handle().map(Box::new),
                };
                let failure = |code: &str, message: String| AgentEvent::Error {
                    code: code.to_owned(),
                    message,
                    retryable: false,
                };
                let mut closing = Vec::new();
                if let Some(breach) = breach {
                    let label = approval_mode_label(runtime_bg.spec.approval_mode);
                    let required = required_permission_mode.unwrap_or_default();
                    let message = match breach {
                        PolicyFailure::Mode(found) => {
                            let found = if found.is_empty() {
                                "none".to_owned()
                            } else {
                                format!("`{found}`")
                            };
                            format!(
                                "Antigravity started with permission mode {found} instead of `{required}`, so Momo did not send your message. {label} mode runs agy only under strict tool permission; a `--settings` or permission flag among the session's extra arguments overrides it."
                            )
                        }
                        PolicyFailure::NotReported => {
                            let detail = match exit_status {
                                Some(status) if !status.success() => {
                                    format!(
                                        " ({})",
                                        format_nonzero_exit("agy CLI", status, &stderr_tail)
                                    )
                                }
                                _ if !stderr_tail.is_empty() => format!(" ({stderr_tail})"),
                                _ => String::new(),
                            };
                            format!(
                                "Antigravity did not report its permission mode, so Momo did not send your message: {label} mode runs agy only once agy confirms `{required}` tool permission.{detail}"
                            )
                        }
                    };
                    if let Err(error) = runtime_bg.record_not_sent(&message) {
                        closing.push(failure(error.code(), error.to_string()));
                    }
                    closing.push(failure("antigravity_policy", message));
                    closing.push(finish(TurnFinishReason::Error));
                } else if interrupted {
                    if !input_sent.load(std::sync::atomic::Ordering::Relaxed) {
                        let notice =
                            "Stopped before Antigravity received this message, so it was not sent.";
                        if let Err(error) = runtime_bg.record_not_sent(notice) {
                            closing.push(failure(error.code(), error.to_string()));
                        }
                        closing.push(failure("antigravity_not_sent_notice", notice.to_owned()));
                    }
                    closing.push(finish(TurnFinishReason::Interrupted));
                } else if !outcome.held_result.is_empty() {
                    fold_exit_into_result(&mut outcome.held_result, exit_status, &stderr_tail);
                    closing = std::mem::take(&mut outcome.held_result);
                } else if !outcome.saw_turn_finished {
                    // No result reached the session (truncated output, a crash, a failed read): close the turn
                    // with one diagnostic instead of leaving it open.
                    let message = match (stream_error, exit_status) {
                        (Some(error), _) => error.to_string(),
                        (None, Some(status)) if !status.success() => {
                            format_nonzero_exit("agy CLI", status, &stderr_tail)
                        }
                        (None, _) if stderr_tail.is_empty() => {
                            "agy CLI output ended before its result".to_owned()
                        }
                        (None, _) => {
                            format!("agy CLI output ended before its result: {stderr_tail}")
                        }
                    };
                    closing.push(failure("cli_exit_error", message));
                    closing.push(finish(TurnFinishReason::Error));
                } else if let Some(status) = exit_status
                    && !status.success()
                {
                    closing.push(failure(
                        "cli_exit_error",
                        format_nonzero_exit("agy CLI", status, &stderr_tail),
                    ));
                }
                for event in closing {
                    if !send_tagged(&tx, my_gen, &runtime_bg, event).await {
                        break;
                    }
                }
                runtime_bg.active_cancel.finish(turn_gen);
            });

            Ok(())
        })
    }

    fn interrupt<'a>(&'a self, session: &'a AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = self.lookup_session(session.instance_id());
        Box::pin(async move {
            let runtime = runtime?;
            let _ = runtime.cancel_active_turn();
            Ok(())
        })
    }

    fn hibernate<'a>(
        &'a self,
        session: &'a mut AgentSession,
    ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
        let instance_id = session.instance_id();
        let sessions = Arc::clone(&self.sessions);
        let runtime = sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&instance_id)
            .cloned();
        Box::pin(async move {
            let handle = if let Some(rt) = runtime {
                let found = rt
                    .current_resume_handle()
                    .or_else(|| session.resume_handle().cloned())
                    .or_else(|| rt.spec.resume.clone());
                let Some(handle) = found else {
                    return Err(AgentError::InvalidSpec {
                        message: "Antigravity session has no observed session_id to hibernate with"
                            .to_owned(),
                    });
                };
                rt.flush_checkpoint(&handle)?;
                let _ = rt.cancel_active_turn();
                sessions
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&instance_id);
                let _ = rt.event_tx.try_send((
                    None,
                    AgentEvent::SessionStateChanged {
                        state: SessionLifecycleState::Hibernated,
                        detail: None,
                    },
                ));
                handle
            } else {
                let Some(handle) = session.resume_handle().cloned() else {
                    return Err(AgentError::InvalidSpec {
                        message: "Antigravity session has no observed session_id to hibernate with"
                            .to_owned(),
                    });
                };
                handle
            };

            session.set_pid(None);
            session.set_state(SessionLifecycleState::Hibernated);
            session.set_resume_handle(handle.clone());
            Ok(handle)
        })
    }

    fn resume(
        &self,
        handle: ResumeHandle,
        mut spec: SessionSpec,
    ) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        let expected = self.id();
        if handle.backend != expected {
            return Box::pin(async move {
                Err(AgentError::InvalidResumeHandle {
                    expected,
                    found: handle.backend,
                })
            });
        }
        spec.resume = Some(handle);
        self.start(spec)
    }

    fn session_messages<'a>(&'a self, session: &'a AgentSession) -> BoxFuture<'a, Vec<Value>> {
        let messages = self
            .lookup_session(session.instance_id())
            .map(|rt| rt.transcript_messages())
            .unwrap_or_default();
        Box::pin(async move { messages })
    }

    fn stop<'a>(&'a self, session: &'a mut AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        let instance_id = session.instance_id();
        let runtime = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&instance_id);
        Box::pin(async move {
            if let Some(rt) = runtime {
                let _ = rt.cancel_active_turn();
                let _ = rt.event_tx.try_send((
                    None,
                    AgentEvent::SessionStateChanged {
                        state: SessionLifecycleState::Stopped,
                        detail: None,
                    },
                ));
            }
            session.set_pid(None);
            session.set_state(SessionLifecycleState::Stopped);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::agent::types::InstallStatus;

    /// The argv agy (1.1.18 and later, verified with 1.5.20) accepts: a value-taking prompt flag never swallows
    /// the next flag, and no flag agy does not define.
    fn assert_agy_accepts(args: &[String]) {
        for (i, arg) in args.iter().enumerate() {
            if matches!(
                arg.as_str(),
                "-p" | "--print" | "--prompt" | "-print" | "-prompt"
            ) {
                let next = args.get(i + 1).map(String::as_str).unwrap_or("");
                assert!(
                    !next.starts_with('-'),
                    "`{arg}` would take `{next}` as its prompt: {args:?}"
                );
            }
        }
        for undefined in ["--system-prompt", "--approval-mode"] {
            assert!(
                !args.iter().any(|a| a == undefined),
                "agy defines no `{undefined}`: {args:?}"
            );
        }
    }

    #[test]
    fn agy_accepts_the_turn_and_persistent_command_lines() {
        // R78: agy 1.5.20 rejects `-p --output-format …` ("-p took --output-format as its prompt"), and defines
        // neither `--system-prompt` nor `--approval-mode`.
        for mode in [
            ApprovalMode::Ask,
            ApprovalMode::AutoApprove,
            ApprovalMode::ReadOnly,
            ApprovalMode::FullAccess,
        ] {
            let mut spec = SessionSpec::new("tab-agy", "/repo");
            spec.approval_mode = mode;
            spec.system_prompt = Some("Focus on Rust safety.".to_owned());
            let turn = TurnInput::text("Audit agent/mod.rs");
            for turn in [Some(&turn), None] {
                let cmd = build_antigravity_command(
                    PathBuf::from("/usr/local/bin/agy"),
                    &spec,
                    turn,
                    Some("agy-sess-12"),
                    false,
                );
                assert_agy_accepts(&cmd.args);
                // The prompt goes to stdin as stream-json (text print mode reads no prompt from stdin).
                assert!(
                    cmd.args
                        .windows(2)
                        .any(|w| w[0] == "--input-format" && w[1] == "stream-json"),
                    "{:?}",
                    cmd.args
                );
            }
        }
    }

    #[test]
    fn parses_agy_1_5_event_stream() {
        // Recorded from agy 1.5.20 (`--output-format stream-json --input-format stream-json -p=`), tools elided.
        let lines = [
            r#"{"event":"init","conversation_id":"ebcf-1","init":{"cwd":"C:\\w","permission_mode":"request-review","tools":[]}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"ebcf-1","step_index":0,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"ebcf-1","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"OK"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"ebcf-1","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"\n","usage":{"input_tokens":12128,"output_tokens":22}}}"#,
            r#"{"event":"result","result":{"conversation_id":"ebcf-1","status":"SUCCESS","response":"OK\n","num_turns":1,"usage":{"input_tokens":12128,"output_tokens":22,"thinking_tokens":20,"cache_read_tokens":0,"total_tokens":12150}}}"#,
        ];
        let mut parser = AntigravityStreamParser::new();
        let mut events = Vec::new();
        for line in lines {
            events.extend(parser.parse_line(line).unwrap());
        }
        let text: String = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TextDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "OK\n");
        assert!(events.iter().any(|e| matches!(e, AgentEvent::Usage { .. })));
        let Some(AgentEvent::TurnFinished {
            reason,
            resume_handle,
            ..
        }) = events.last()
        else {
            panic!("the turn must finish: {events:?}");
        };
        assert_ne!(*reason, TurnFinishReason::Error);
        assert_eq!(
            resume_handle.as_ref().map(|h| h.native_id.as_str()),
            Some("ebcf-1")
        );

        // A failed run (`status: ERROR`) reports its error and finishes as an error.
        let mut parser = AntigravityStreamParser::new();
        let failed = parser
            .parse_line(r#"{"event":"result","result":{"conversation_id":"","status":"ERROR","response":"","error":"Error: empty prompt.","num_turns":0}}"#)
            .unwrap();
        assert!(failed.iter().any(
            |e| matches!(e, AgentEvent::Error { message, .. } if message.contains("empty prompt"))
        ));
        assert!(matches!(
            failed.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Error,
                ..
            })
        ));
    }

    #[test]
    fn agy_stdin_turn_is_one_stream_json_user_message() {
        let line = antigravity_stdin_turn("Audit \"agent\"\nmod.rs");
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
        let value: serde_json::Value = serde_json::from_str(line.trim_end()).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"event": "user", "message": {"content": "Audit \"agent\"\nmod.rs"}})
        );
    }

    /// One short real turn through the adapter with the installed `agy` (run explicitly: `--ignored`).
    #[tokio::test]
    #[ignore = "runs the installed agy: one short real model turn"]
    async fn real_agy_turn_through_the_adapter() {
        let cwd = std::env::temp_dir().join("momo-agy-real-turn");
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = AntigravityCliAdapter::new();
        let mut spec = SessionSpec::new("tab-agy-real", &cwd);
        // A session that sets a system prompt must not fail.
        spec.system_prompt = Some("Be brief.".to_owned());
        let mut session = adapter.start(spec).await.unwrap();
        let mut events = session.take_events().unwrap();
        // Two Ask turns: each message waits for agy's `init`, and the second resumes the conversation.
        for (prompt, word) in [
            ("Reply with the single word OK.", "OK"),
            ("Reply with the single word YES.", "YES"),
        ] {
            adapter
                .send_turn(&session, TurnInput::text(prompt))
                .await
                .unwrap();
            let mut text = String::new();
            let deadline = std::time::Duration::from_secs(180);
            loop {
                let event = tokio::time::timeout(deadline, events.recv())
                    .await
                    .expect("agy turn timed out")
                    .expect("event stream ended before the turn finished");
                match event {
                    AgentEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
                    AgentEvent::TurnFinished { .. } => break,
                    // The Ask notice and agy's warnings are not failures.
                    AgentEvent::Error { code, message, .. }
                        if !code.ends_with("_notice") && !code.ends_with("_warning") =>
                    {
                        panic!("agy turn failed: {code}: {message}")
                    }
                    _ => {}
                }
            }
            assert!(text.to_uppercase().contains(word), "agy answered: {text:?}");
        }
        adapter.stop(&mut session).await.unwrap();
    }

    #[test]
    fn builds_antigravity_argv_with_resume_model_approval_and_windows_shim() {
        let mut spec = SessionSpec::new("tab-agy", "/repo");
        spec.model = Some("gemini-2.5-pro".to_owned());
        spec.approval_mode = ApprovalMode::AutoApprove;
        spec.system_prompt = Some("Focus on Rust safety.".to_owned());
        spec.extra_args = vec!["--sandbox".to_owned(), "workspace".to_owned()];

        let mut turn = TurnInput::text("Audit agent/mod.rs");
        turn.model_override = Some("gemini-3-pro".to_owned());

        let cmd = build_antigravity_command(
            PathBuf::from("C:\\Users\\dev\\AppData\\Roaming\\npm\\agy.cmd"),
            &spec,
            Some(&turn),
            Some("agy-sess-12"),
            true,
        );

        assert!(cmd.use_cmd_shim);
        assert_eq!(
            cmd.args,
            [
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json",
                "--resume",
                "agy-sess-12",
                "--model",
                "gemini-3-pro",
                "--mode",
                "auto",
                "--sandbox",
                "workspace",
                "-p=",
            ]
        );

        let persistent = build_antigravity_command(
            PathBuf::from("/usr/local/bin/agy"),
            &SessionSpec::new("tab-agy-2", "/repo"),
            None,
            None,
            false,
        );
        assert!(!persistent.use_cmd_shim);
        assert_eq!(
            persistent.args,
            [
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json",
                "--settings",
                r#"{"toolPermission":"strict","agentMode":""}"#,
                "-p=",
            ]
        );
    }

    #[tokio::test]
    async fn pumps_antigravity_stream_json_and_acp_notifications() {
        let stream = concat!(
            "{\"type\":\"init\",\"session_id\":\"agy-conv-77\",\"model\":\"gemini-3-pro\"}\n",
            "{\"type\":\"thinking_delta\",\"delta\":\"Planning...\",\"block_index\":0}\n",
            "{\"type\":\"text_delta\",\"delta\":\"Hello from agy!\",\"block_index\":1}\n",
            "{\"type\":\"tool_call_start\",\"call_id\":\"tc-1\",\"name\":\"read_file\",\"arguments\":{\"path\":\"Cargo.toml\"}}\n",
            "{\"type\":\"tool_call_delta\",\"call_id\":\"tc-1\",\"output_delta\":\"[package]\"}\n",
            "{\"type\":\"tool_call_end\",\"call_id\":\"tc-1\",\"output\":\"[package]\\nname=\\\"momo-core\\\"\",\"is_error\":false}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"agy-conv-77\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":\" More text.\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"session/request_permission\",\"params\":{\"sessionId\":\"agy-conv-77\",\"toolCall\":{\"title\":\"run_command\",\"kind\":\"shell\"}}}\n",
            "{\"type\":\"result\",\"reason\":\"completed\",\"usage\":{\"input_tokens\":120,\"output_tokens\":45,\"reasoning_tokens\":15,\"cost_usd\":0.002}}\n",
        );

        let (tx, mut rx) = mpsc::channel(32);
        let mut parser = AntigravityStreamParser::new();
        let handle = pump_antigravity_stream(BufReader::new(Cursor::new(stream)), &mut parser, &tx)
            .await
            .unwrap()
            .unwrap();
        drop(tx);

        assert_eq!(
            handle,
            ResumeHandle::new(
                BackendId::ProviderCli(ProviderCliKind::Antigravity),
                "agy-conv-77"
            )
        );

        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            events.push(ev);
        }

        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::SessionStateChanged {
                state: SessionLifecycleState::Ready,
                detail: Some(model)
            } if model == "gemini-3-pro"
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::ThinkingDelta { text, block_index: Some(0) } if text == "Planning..."
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::TextDelta { text, .. } if text == "Hello from agy!"
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::TextDelta { text, .. } if text == " More text."
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::ToolCallStarted { call_id, name, .. } if call_id == "tc-1" && name == "read_file"
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::ToolCallFinished { call_id, is_error: false, .. } if call_id == "tc-1"
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::ApprovalRequested { request_id, kind: ApprovalKind::CommandExecution, .. } if request_id == "9"
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::Usage { usage } if usage.input_tokens == 120 && usage.output_tokens == 45 && usage.reasoning_tokens == 15
        )));
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                resume_handle: Some(h),
                ..
            }) if h.native_id == "agy-conv-77"
        ));
    }

    #[test]
    fn parser_rejects_non_object_and_malformed_json_and_handles_error_events() {
        let mut parser = AntigravityStreamParser::new();
        assert!(parser.parse_line("   \n").unwrap().is_empty());
        assert_eq!(
            parser.parse_line("[1, 2, 3]").unwrap_err().code(),
            "protocol"
        );
        assert_eq!(
            parser.parse_line("{not-json").unwrap_err().code(),
            "protocol"
        );

        let err_events = parser
            .parse_line(
                r#"{"type":"error","code":"rate_limit","message":"try later","retryable":true}"#,
            )
            .unwrap();
        assert_eq!(
            err_events,
            vec![AgentEvent::Error {
                code: "rate_limit".to_owned(),
                message: "try later".to_owned(),
                retryable: true,
            }]
        );
    }

    #[tokio::test]
    async fn declares_capabilities_reports_missing_binary_and_round_trips_hibernate_resume() {
        let empty_env = DiscoveryEnv {
            path_dirs: Vec::new(),
            extra_dirs: Vec::new(),
            managed_dirs: Vec::new(),
            pathext: vec![".exe".to_owned(), ".cmd".to_owned()],
            is_windows: cfg!(windows),
        };
        let missing_adapter = AntigravityCliAdapter::with_discovery_env(empty_env);
        assert_eq!(
            missing_adapter.id(),
            BackendId::ProviderCli(ProviderCliKind::Antigravity)
        );
        let caps = missing_adapter.capabilities();
        assert!(caps.streaming_text);
        assert!(caps.streaming_thinking);
        assert!(caps.structured_tool_calls);
        assert!(caps.resume);
        assert!(caps.idle_hibernation);
        assert!(caps.requires_external_cli);
        assert!(!caps.built_in_tool_loop);

        let detected = missing_adapter.detect_installed().await;
        assert_eq!(detected.status, InstallStatus::Missing);
        let start_err = missing_adapter
            .start(SessionSpec::new("tab-missing", "/tmp"))
            .await
            .unwrap_err();
        assert_eq!(start_err.code(), "not_installed");

        let adapter = AntigravityCliAdapter::with_binary("/usr/local/bin/agy");
        assert!(adapter.detect_installed().await.is_available());

        // Starting without a resume handle and hibernating before any turn fails cleanly.
        let mut fresh = adapter
            .start(SessionSpec::new("tab-fresh", "/tmp"))
            .await
            .unwrap();
        let no_handle_err = adapter.hibernate(&mut fresh).await.unwrap_err();
        assert_eq!(no_handle_err.code(), "invalid_spec");

        // Starting with an existing handle supports hibernate -> resume.
        let mut spec = SessionSpec::new("tab-resumed", "/tmp");
        spec.resume = Some(ResumeHandle::new(
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            "agy-resume-88",
        ));
        let mut session = adapter.start(spec).await.unwrap();
        let handle = adapter.hibernate(&mut session).await.unwrap();
        assert_eq!(session.state(), SessionLifecycleState::Hibernated);
        assert_eq!(handle.native_id, "agy-resume-88");

        let mut resumed = adapter
            .resume(handle.clone(), SessionSpec::new("tab-resumed", "/tmp"))
            .await
            .unwrap();
        assert_eq!(resumed.resume_handle(), Some(&handle));
        adapter.stop(&mut resumed).await.unwrap();
        assert_eq!(resumed.state(), SessionLifecycleState::Stopped);

        // Mismatched backend handle is rejected.
        let mismatch = adapter
            .resume(
                ResumeHandle::new(BackendId::Omp, "/tmp/omp.jsonl"),
                SessionSpec::new("tab-mismatch", "/tmp"),
            )
            .await
            .unwrap_err();
        assert_eq!(mismatch.code(), "invalid_resume_handle");
    }

    fn parse_fixture(fixture: &str) -> Vec<AgentEvent> {
        let mut parser = AntigravityStreamParser::new();
        fixture
            .lines()
            .flat_map(|line| parser.parse_line(line).unwrap())
            .collect()
    }

    fn usages(events: &[AgentEvent]) -> Vec<&TokenUsage> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Usage { usage } => Some(usage),
                _ => None,
            })
            .collect()
    }

    fn error_codes(events: &[AgentEvent]) -> Vec<&str> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Error { code, .. } => Some(code.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn agy_tool_steps_become_tool_cards_once_each() {
        // R78 review P1: agy 1.5.20 `step_type: "tool"` steps were dropped, so read_file and edit_file never showed.
        let events = parse_fixture(include_str!("fixtures/antigravity/tool-ask.ndjson"));
        let started: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCallStarted {
                    call_id,
                    name,
                    arguments,
                } => Some((
                    call_id.as_str(),
                    name.as_str(),
                    arguments.as_deref().cloned(),
                )),
                _ => None,
            })
            .collect();
        let sample = Some(serde_json::json!({"Path": "/work/sample.txt"}));
        assert_eq!(
            started,
            [
                ("conv-tool:2", "read_file", sample.clone()),
                ("conv-tool:4", "edit_file", sample),
            ]
        );
        let finished: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCallFinished {
                    call_id,
                    name,
                    output,
                    is_error,
                } => Some((
                    call_id.as_str(),
                    name.as_deref(),
                    output.as_deref(),
                    *is_error,
                )),
                _ => None,
            })
            .collect();
        // The edit's DONE carries no output: it stays empty rather than invented.
        assert_eq!(
            finished,
            [
                (
                    "conv-tool:2",
                    Some("read_file"),
                    Some("1 lines, 11 bytes"),
                    false
                ),
                ("conv-tool:4", Some("edit_file"), None, false),
            ]
        );
        let text: String = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TextDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "violet-728\n");
        assert!(error_codes(&events).is_empty(), "{events:?}");
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            })
        ));
    }

    #[test]
    fn agy_denied_tool_step_finishes_as_failed_and_names_the_denied_action() {
        // Recorded from agy 1.5.20 under Ask (strict tool permission): the read is denied and the turn ends.
        let events = parse_fixture(include_str!("fixtures/antigravity/strict-denied.ndjson"));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolCallStarted { call_id, name, .. }
                if call_id == "conv-strict:2" && name == "read_file"
        )));
        let failed: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCallFinished {
                    call_id,
                    output,
                    is_error: true,
                    ..
                } => Some((call_id.as_str(), output.as_deref().unwrap_or_default())),
                _ => None,
            })
            .collect();
        assert_eq!(failed.len(), 1, "{events:?}");
        assert_eq!(failed[0].0, "conv-strict:2");
        assert!(failed[0].1.contains("user denied permission for read_file"));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::Error { code, message, .. }
                if code == "antigravity_denied_warning" && message.contains("ReadFile")
        )));
    }

    #[test]
    fn agy_tool_step_with_an_error_fails_whatever_its_state() {
        // A real Ask run (agy 1.5.20) once showed a denied read as a successful read: the step ended without the
        // `ERROR` state. Its error decides, not its state.
        let mut parser = AntigravityStreamParser::new();
        let events = parser
            .parse_line(r#"{"event":"step_update","step_update":{"conversation_id":"conv-strict","step_index":2,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/work/sample.txt"},"error":{"type":"TOOL_ERROR","message":"permission check failed for read_file: user denied permission for read_file(/work/sample.txt)"}}}}"#)
            .unwrap();
        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCallFinished { call_id, output: Some(output), is_error: true, .. }
                    if call_id == "conv-strict:2" && output.contains("user denied permission")
            )),
            "{events:?}"
        );
    }

    #[test]
    fn agy_usage_is_the_turns_own_with_thinking_as_reasoning() {
        // R78 review P2: a resumed turn's `result.usage` adds up the whole conversation (25,831 / 497), and
        // `thinking_tokens` was read as 0.
        let resumed = parse_fixture(include_str!("fixtures/antigravity/resume.ndjson"));
        assert_eq!(
            usages(&resumed),
            [&TokenUsage {
                input_tokens: 2307,
                output_tokens: 52,
                cache_read_tokens: 17369,
                cache_write_tokens: 0,
                reasoning_tokens: 48,
                cost_usd: None,
            }]
        );
        // The resumed turn's user_input and system_message steps show nothing.
        assert!(!resumed.iter().any(|e| matches!(
            e,
            AgentEvent::ToolCallStarted { .. }
                | AgentEvent::ThinkingDelta { .. }
                | AgentEvent::Error { .. }
        )));

        // A first turn's three model calls are each counted once (their sum equals agy's result here).
        let first = parse_fixture(include_str!("fixtures/antigravity/tool-ask.ndjson"));
        assert_eq!(
            usages(&first),
            [&TokenUsage {
                input_tokens: 23524,
                output_tokens: 445,
                cache_read_tokens: 33769,
                cache_write_tokens: 0,
                reasoning_tokens: 281,
                cost_usd: None,
            }]
        );
    }

    #[test]
    fn agy_print_timeout_finishes_as_a_cut_off_answer() {
        // R78 review P2: `finished_reason: print_timeout` with `status: SUCCESS` and exit 0 read as a normal stop.
        let events = parse_fixture(include_str!("fixtures/antigravity/timeout.ndjson"));
        assert_eq!(error_codes(&events), ["antigravity_timeout_warning"]);
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::MaxTokens,
                ..
            })
        ));
    }

    #[test]
    fn ask_and_read_only_run_agy_under_strict_tool_permission() {
        // R78 review P1: Ask ran in agy's default mode, which edited a file without any approval.
        for (mode, plan) in [(ApprovalMode::Ask, false), (ApprovalMode::ReadOnly, true)] {
            let mut spec = SessionSpec::new("tab-agy", "/repo");
            spec.approval_mode = mode;
            let args =
                build_antigravity_command(PathBuf::from("agy"), &spec, None, None, false).args;
            let settings = args
                .windows(2)
                .find(|w| w[0] == "--settings")
                .map(|w| serde_json::from_str::<Value>(&w[1]).unwrap());
            assert_eq!(
                settings.as_ref().and_then(|s| s["toolPermission"].as_str()),
                Some("strict"),
                "{args:?}"
            );
            assert_eq!(
                args.windows(2).any(|w| w[0] == "--mode" && w[1] == "plan"),
                plan
            );
            assert!(!args.iter().any(|a| a == "--dangerously-skip-permissions"));
            assert_eq!(antigravity_required_permission_mode(mode), Some("strict"));
        }
        for mode in [ApprovalMode::AutoApprove, ApprovalMode::FullAccess] {
            assert_eq!(antigravity_required_permission_mode(mode), None);
        }
    }

    #[test]
    fn agy_version_gate_names_the_mode_and_the_version_it_needs() {
        assert_eq!(parse_agy_version("1.5.20\n"), Some((1, 5, 20)));
        assert_eq!(parse_agy_version("agy v1.4.11-beta"), Some((1, 4, 11)));
        assert_eq!(parse_agy_version("unknown"), None);

        let err = check_agy_version(Some((1, 5, 7)), ApprovalMode::Ask, false).unwrap_err();
        assert_eq!(err.code(), "unsupported_capability");
        let text = err.to_string();
        assert!(
            text.contains("Ask") && text.contains("1.5.7") && text.contains("1.5.8"),
            "{text}"
        );
        assert!(check_agy_version(Some((1, 5, 8)), ApprovalMode::Ask, false).is_ok());
        assert!(check_agy_version(Some((1, 3, 5)), ApprovalMode::AutoApprove, false).is_ok());
        assert!(check_agy_version(Some((1, 4, 3)), ApprovalMode::AutoApprove, true).is_err());
        assert!(check_agy_version(Some((1, 1, 15)), ApprovalMode::FullAccess, false).is_ok());
        assert!(check_agy_version(Some((1, 1, 14)), ApprovalMode::FullAccess, false).is_err());
        // An unknown version is let through: the turn reports the real failure.
        assert!(check_agy_version(None, ApprovalMode::Ask, false).is_ok());
    }

    #[cfg(unix)]
    const READ_STDIN: &str = "READ_STDIN";

    /// A stand-in `agy` that answers `--version`, records each run's argv in `args.log` and runs `body`. Like agy
    /// 1.5.20, a body prints `init` before it reads stdin (`READ_STDIN` appends what it read to `stdin.log`).
    #[cfg(unix)]
    fn fake_agy(dir: &std::path::Path, version: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("agy");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo {version}; exit 0; fi\necho \"$*\" >> \"{}\"\n{}\n",
            dir.join("args.log").display(),
            body.replace(
                READ_STDIN,
                &format!("cat >> \"{}\"", dir.join("stdin.log").display())
            )
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    async fn until_finished(
        events: &mut crate::agent::adapter::AgentEventStream,
    ) -> Vec<AgentEvent> {
        let mut seen = Vec::new();
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(15), events.recv())
                .await
                .expect("no TurnFinished in time")
                .expect("event stream ended");
            let done = matches!(event, AgentEvent::TurnFinished { .. });
            seen.push(event);
            if done {
                return seen;
            }
        }
    }

    #[cfg(unix)]
    async fn fake_session(
        body: &str,
        mode: ApprovalMode,
    ) -> (
        tempfile::TempDir,
        AntigravityCliAdapter,
        AgentSession,
        crate::agent::adapter::AgentEventStream,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let adapter = AntigravityCliAdapter::with_binary(fake_agy(dir.path(), "1.5.20", body));
        let mut spec = SessionSpec::new("tab-fake-agy", dir.path());
        spec.approval_mode = mode;
        let mut session = adapter.start(spec).await.unwrap();
        let events = session.take_events().unwrap();
        (dir, adapter, session, events)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn next_turn_sent_at_once_resumes_the_same_conversation() {
        // R78 review P1: the resume id was bound only at stdout EOF (323 ms after the result), so a turn sent at
        // once started a new conversation.
        let body = r#"echo '{"event":"init","conversation_id":"conv-fake","init":{"permission_mode":"strict"}}'
READ_STDIN
echo '{"event":"result","result":{"conversation_id":"conv-fake","status":"SUCCESS","response":"ok"}}'
sleep 1"#;
        let (dir, adapter, session, mut events) = fake_session(body, ApprovalMode::Ask).await;
        adapter
            .send_turn(&session, TurnInput::text("one"))
            .await
            .unwrap();
        let first = until_finished(&mut events).await;
        assert!(matches!(
            first.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            })
        ));
        adapter
            .send_turn(&session, TurnInput::text("two"))
            .await
            .unwrap();
        let second = until_finished(&mut events).await;
        assert!(
            matches!(
                second.last(),
                Some(AgentEvent::TurnFinished {
                    reason: TurnFinishReason::Completed,
                    ..
                })
            ),
            "{second:?}"
        );
        // The Ask limitation is told once, when the session's first turn starts.
        let notices: Vec<usize> = [&first, &second]
            .iter()
            .map(|seen| {
                error_codes(seen)
                    .iter()
                    .filter(|code| **code == "antigravity_mode_notice")
                    .count()
            })
            .collect();
        assert_eq!(notices, [1, 0]);
        assert!(
            antigravity_mode_notice(ApprovalMode::Ask).is_some_and(|text| {
                text.contains("cannot read or change files") && text.contains("terminal")
            })
        );
        assert!(antigravity_mode_notice(ApprovalMode::FullAccess).is_none());
        let runs = std::fs::read_to_string(dir.path().join("args.log")).unwrap();
        let runs: Vec<&str> = runs.lines().collect();
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert!(!runs[0].contains("--resume"), "{runs:?}");
        assert!(runs[1].contains("--resume conv-fake"), "{runs:?}");
        // Each prompt reached agy once its `init` confirmed the strict policy.
        let sent = std::fs::read_to_string(dir.path().join("stdin.log")).unwrap();
        assert_eq!(
            sent,
            antigravity_stdin_turn("one") + &antigravity_stdin_turn("two")
        );
        // A result whose answer came without deltas still shows it.
        let answer: String = first
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TextDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(answer, "ok");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ask_turn_stops_when_agy_did_not_apply_strict_permission() {
        // R78 re-review P1: the message was written before `init` was checked, so agy could start on it. This
        // agy reads stdin from its start (on fd 3: a background job's own stdin is /dev/null in `sh`), so it
        // records a message sent before its `init`.
        let body = r#"exec 3<&0
READ_STDIN <&3 2>/dev/null &
sleep 0.3
echo '{"event":"init","conversation_id":"conv-fake","init":{"permission_mode":"request-review"}}'
echo '{"event":"step_update","step_update":{"conversation_id":"conv-fake","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"edit_file","tool_info":{"name":"edit_file","parameters":{"Path":"x"}}}}'
sleep 10"#;
        let (dir, adapter, session, mut events) = fake_session(body, ApprovalMode::Ask).await;
        let started = std::time::Instant::now();
        adapter
            .send_turn(&session, TurnInput::text("edit"))
            .await
            .unwrap();
        let seen = until_finished(&mut events).await;
        assert_eq!(
            std::fs::read_to_string(dir.path().join("stdin.log")).unwrap_or_default(),
            "",
            "the message reached agy before its policy was confirmed"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(8),
            "agy was not stopped"
        );
        assert!(
            !seen
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCallStarted { .. })),
            "{seen:?}"
        );
        assert!(
            seen.iter().any(|e| matches!(
                e,
                AgentEvent::Error { code, message, .. }
                    if code == "antigravity_policy" && message.contains("request-review")
                        && message.contains("did not send your message")
            )),
            "{seen:?}"
        );
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Error,
                ..
            })
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ask_turn_is_refused_without_its_message_when_agy_reports_no_policy() {
        // R78 re-review P1: when agy ends without `init`, the policy in effect was never known.
        let body = r#"exec 3<&0
READ_STDIN <&3 2>/dev/null &
echo 'error: sign in to Antigravity first' >&2
sleep 0.3
exit 1"#;
        let (dir, adapter, session, mut events) = fake_session(body, ApprovalMode::Ask).await;
        adapter
            .send_turn(&session, TurnInput::text("edit"))
            .await
            .unwrap();
        let seen = until_finished(&mut events).await;
        assert_eq!(
            std::fs::read_to_string(dir.path().join("stdin.log")).unwrap_or_default(),
            "",
            "the message reached agy before its policy was confirmed"
        );
        assert!(
            seen.iter().any(|e| matches!(
                e,
                AgentEvent::Error { code, message, .. }
                    if code == "antigravity_policy"
                        && message.contains("did not send your message")
                        && message.contains("sign in to Antigravity first")
            )),
            "{seen:?}"
        );
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Error,
                ..
            })
        ));
    }

    /// A new tab's first message that agy never receives (`body` is refused or stopped) is on disk with why it was
    /// not sent: a restarted Momo reopens the tab from the id the turn's end gave it and shows both, and the next
    /// turn sends only its own message.
    #[cfg(unix)]
    async fn unsent_first_message_survives_a_restart(body: &str, stop: bool, notice: &str) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path().join("journal")));
        let first = dir.path().join("first");
        std::fs::create_dir_all(&first).unwrap();
        let adapter = AntigravityCliAdapter::with_binary(fake_agy(&first, "1.5.20", body))
            .with_journal_store(Arc::clone(&store));
        let mut session = adapter
            .start(SessionSpec::new("tab-new", dir.path()))
            .await
            .unwrap();
        let mut events = session.take_events().unwrap();
        adapter
            .send_turn(&session, TurnInput::text("keep this message"))
            .await
            .unwrap();
        if stop {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            adapter.interrupt(&session).await.unwrap();
        }
        let seen = until_finished(&mut events).await;
        let Some(AgentEvent::TurnFinished {
            resume_handle: Some(handle),
            ..
        }) = seen.last()
        else {
            panic!("the turn's end gives the tab no id to reopen: {seen:?}");
        };
        let handle = (**handle).clone();
        adapter.stop(&mut session).await.unwrap();
        drop(adapter);

        // Reopen Closed Tab hands back the handle as the tab list carried it (`tab_status`, then the renderer's
        // `tabs.spawn` → `acquire` with the closed tab's backend): the tab reopens from that JSON, a Momo journal id.
        let listed = serde_json::to_value(&handle).unwrap();
        assert_eq!(
            listed["backend"],
            serde_json::json!({"kind": "provider_cli", "provider": "antigravity"})
        );
        assert!(
            listed["nativeId"]
                .as_str()
                .is_some_and(is_pending_conversation),
            "{listed}"
        );
        let handle: ResumeHandle = serde_json::from_value(listed).unwrap();

        // Momo restarts and reopens the tab.
        let second = dir.path().join("second");
        std::fs::create_dir_all(&second).unwrap();
        let reply = r#"echo '{"event":"init","conversation_id":"conv-later","init":{"permission_mode":"strict"}}'
READ_STDIN
echo '{"event":"result","result":{"conversation_id":"conv-later","status":"SUCCESS","response":"ok"}}'"#;
        let adapter = AntigravityCliAdapter::with_binary(fake_agy(&second, "1.5.20", reply))
            .with_journal_store(Arc::clone(&store));
        let mut session = adapter
            .resume(handle.clone(), SessionSpec::new("tab-new", dir.path()))
            .await
            .unwrap();
        let shown = Value::Array(adapter.session_messages(&session).await).to_string();
        assert!(shown.contains("keep this message"), "{shown}");
        assert!(
            shown.contains("errorMessage") && shown.contains(notice),
            "{shown}"
        );

        // Nothing is replayed: the next turn sends only its own message, as a new agy conversation.
        let mut events = session.take_events().unwrap();
        adapter
            .send_turn(&session, TurnInput::text("next"))
            .await
            .unwrap();
        until_finished(&mut events).await;
        assert_eq!(
            std::fs::read_to_string(second.join("stdin.log")).unwrap(),
            antigravity_stdin_turn("next")
        );
        let runs = std::fs::read_to_string(second.join("args.log")).unwrap();
        assert!(!runs.contains("--resume"), "{runs}");
        // The tab's history moved to agy's id with the new turn; the Momo id's journal is gone.
        let shown = Value::Array(adapter.session_messages(&session).await).to_string();
        assert!(
            shown.contains("keep this message") && shown.contains(notice) && shown.contains("next"),
            "{shown}"
        );
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        assert!(
            store
                .exists(&crate::agent::journal::cli_journal_id(
                    backend,
                    "conv-later"
                ))
                .unwrap()
        );
        assert!(
            !store
                .exists(&crate::agent::journal::cli_journal_id(
                    backend,
                    &handle.native_id
                ))
                .unwrap()
        );
        adapter.stop(&mut session).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refused_first_message_and_its_notice_survive_a_restart() {
        // R78 re-review 2 P1: a new tab's refused first message was never written to disk, so it was gone after
        // the tab or Momo reopened.
        let body = r#"echo '{"event":"init","conversation_id":"conv-refused","init":{"permission_mode":"request-review"}}'
sleep 10"#;
        unsent_first_message_survives_a_restart(body, false, "did not send your message").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn first_message_stopped_before_init_and_its_notice_survive_a_restart() {
        unsent_first_message_survives_a_restart("sleep 10", true, "it was not sent").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn truncated_output_then_exit_zero_closes_the_turn_with_an_error() {
        // R78 review P2: stdout ending without a result left the turn open.
        let body = r#"echo '{"event":"init","conversation_id":"conv-fake","init":{"permission_mode":"strict"}}'
READ_STDIN
echo 'progress...'
printf '%s' '{"event":"step_upd'"#;
        let (_dir, adapter, session, mut events) = fake_session(body, ApprovalMode::Ask).await;
        adapter
            .send_turn(&session, TurnInput::text("hi"))
            .await
            .unwrap();
        let seen = until_finished(&mut events).await;
        assert!(error_codes(&seen).contains(&"cli_exit_error"), "{seen:?}");
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Error,
                ..
            })
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn structured_failure_and_its_exit_status_are_one_diagnostic() {
        // R78 review P2: the empty-prompt failure came as `antigravity_error` and again as `cli_exit_error`.
        let fixture = include_str!("fixtures/antigravity/empty-prompt.ndjson")
            .replace("request-review", "strict");
        let (init, rest) = fixture.split_once('\n').unwrap();
        let body = format!(
            "echo '{init}'\nREAD_STDIN\ncat <<'FIXTURE'\n{rest}FIXTURE\necho 'error: Error: empty prompt. Usage: agy --print \"your prompt here\"' >&2\nexit 1"
        );
        let (_dir, adapter, session, mut events) = fake_session(&body, ApprovalMode::Ask).await;
        adapter
            .send_turn(&session, TurnInput::text(" "))
            .await
            .unwrap();
        let seen = until_finished(&mut events).await;
        let errors: Vec<_> = seen
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Error { code, message, .. } if code != "antigravity_mode_notice" => {
                    Some((code.as_str(), message.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].0, "antigravity_error");
        assert!(
            errors[0].1.starts_with("Error: empty prompt."),
            "{errors:?}"
        );
        assert!(errors[0].1.contains("exited with status 1"), "{errors:?}");
        assert_eq!(errors[0].1.matches("empty prompt").count(), 1, "{errors:?}");
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Error,
                ..
            })
        ));
        // Nothing follows the turn's end.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(300), events.recv())
                .await
                .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn auto_mode_fallback_warning_reaches_the_session() {
        // R78 review P2: agy warned on stderr that Auto was unavailable, exited 0, and Momo showed nothing.
        let body = r#"echo 'warning: --mode auto is not available for this account; continuing in the default mode.' >&2
sleep 0.2
READ_STDIN
echo '{"event":"init","conversation_id":"conv-fake","init":{"permission_mode":"request-review"}}'
echo '{"event":"result","result":{"conversation_id":"conv-fake","status":"SUCCESS","response":"ok"}}'"#;
        let (_dir, adapter, session, mut events) =
            fake_session(body, ApprovalMode::AutoApprove).await;
        adapter
            .send_turn(&session, TurnInput::text("hi"))
            .await
            .unwrap();
        let seen = until_finished(&mut events).await;
        assert!(
            seen.iter().any(|e| matches!(
                e,
                AgentEvent::Error { code, message, .. }
                    if code == "antigravity_warning" && message.contains("--mode auto is not available")
            )),
            "{seen:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn too_old_agy_is_refused_when_the_session_starts() {
        let dir = tempfile::tempdir().unwrap();
        let adapter = AntigravityCliAdapter::with_binary(fake_agy(dir.path(), "1.4.0", "exit 0"));
        let err = adapter
            .start(SessionSpec::new("tab-old-agy", dir.path()))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "unsupported_capability");
        assert!(err.to_string().contains("agy 1.4.0"), "{err}");
    }

    /// Short real tool-using turns through the adapter with the installed `agy`, one under Ask and one under Full
    /// access (run explicitly: `--ignored`).
    #[tokio::test]
    #[ignore = "runs the installed agy: two short real model turns"]
    async fn real_agy_tool_turns_through_the_adapter() {
        let prompt = "Use your file reading tool to read sample.txt, then append a second line \"checked\" to it with your file edit tool, then reply with its first line.";
        for mode in [ApprovalMode::Ask, ApprovalMode::FullAccess] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("sample.txt"), "violet-728\n").unwrap();
            let adapter = AntigravityCliAdapter::new();
            let mut spec = SessionSpec::new("tab-agy-real-tool", dir.path());
            spec.approval_mode = mode;
            let mut session = adapter.start(spec).await.unwrap();
            let mut events = session.take_events().unwrap();
            adapter
                .send_turn(&session, TurnInput::text(prompt))
                .await
                .unwrap();
            let mut seen = Vec::new();
            loop {
                let event =
                    tokio::time::timeout(std::time::Duration::from_secs(180), events.recv())
                        .await
                        .expect("agy turn timed out")
                        .expect("event stream ended before the turn finished");
                let done = matches!(event, AgentEvent::TurnFinished { .. });
                seen.push(event);
                if done {
                    break;
                }
            }
            let started: Vec<&str> = seen
                .iter()
                .filter_map(|e| match e {
                    AgentEvent::ToolCallStarted { call_id, .. } => Some(call_id.as_str()),
                    _ => None,
                })
                .collect();
            let finished: Vec<(&str, bool)> = seen
                .iter()
                .filter_map(|e| match e {
                    AgentEvent::ToolCallFinished {
                        call_id, is_error, ..
                    } => Some((call_id.as_str(), *is_error)),
                    _ => None,
                })
                .collect();
            assert!(!started.is_empty(), "{mode:?}: no tool card: {seen:?}");
            assert_eq!(
                started,
                finished.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                "{mode:?}: every tool card finishes once: {seen:?}"
            );
            let after = std::fs::read_to_string(dir.path().join("sample.txt")).unwrap();
            if mode == ApprovalMode::Ask {
                assert!(finished.iter().any(|(_, failed)| *failed), "{seen:?}");
                assert_eq!(after, "violet-728\n", "Ask changed the file");
            } else {
                assert!(finished.iter().any(|(_, failed)| !*failed), "{seen:?}");
                assert!(
                    after.contains("checked"),
                    "Full access did not edit: {after:?}"
                );
            }
            adapter.stop(&mut session).await.unwrap();
        }
    }
}
