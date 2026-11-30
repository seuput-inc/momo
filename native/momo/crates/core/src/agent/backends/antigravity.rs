//! Concrete [`AgentAdapter`] for Antigravity CLI (`agy --output-format stream-json --input-format stream-json -p=`).
//!
//! Spawns the user's installed `agy` CLI directly over `tokio::process` pipes, feeds stdout
//! NDJSON / ACP lines through [`AntigravityStreamParser`], persists the observed session ID across
//! turns and hibernation via `--resume`, and cleanly kills active child processes on `interrupt`,
//! `hibernate`, or `stop`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};

use serde_json::{Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use super::detect::{
    CliCommandSpec, DiscoveryEnv, TurnCancelSlot, build_tokio_command, detect_cli, detect_cli_in,
    finish_cli_child, format_nonzero_exit, spawn_bounded_stderr, spawn_managed_child,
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

/// Maps Momo [`ApprovalMode`] onto the flags agy defines (it has no `--approval-mode`): `Ask` keeps agy's own
/// default agent mode, `AutoApprove` is `--mode auto` (agy falls back with a warning where Auto is unavailable),
/// `ReadOnly` is `--mode plan` (research and plan, no edits), `FullAccess` skips tool permission prompts.
pub const fn antigravity_approval_args(mode: ApprovalMode) -> &'static [&'static str] {
    match mode {
        ApprovalMode::Ask => &[],
        ApprovalMode::AutoApprove => &["--mode", "auto"],
        ApprovalMode::ReadOnly => &["--mode", "plan"],
        ApprovalMode::FullAccess => &["--dangerously-skip-permissions"],
    }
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
        .filter(|id| !id.is_empty());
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

    /// Resets per-turn state while preserving the observed Antigravity session ID and tool names.
    pub fn reset_turn(&mut self) {
        self.current_turn_id = None;
        self.turn_open = false;
        self.started_tools.clear();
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
    /// "<event>": {...}}`. Mapped onto the handlers above; step types not seen in agy's output yet (tool steps) are
    /// left alone rather than guessed.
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
            "init" => self.handle_stream_event("init", body.unwrap_or(obj), events),
            "step_update" => {
                let Some(step) = body else { return };
                let Some(delta) = non_empty_str(step, "text_delta") else {
                    return;
                };
                let kind = match non_empty_str(step, "step_type") {
                    Some("agent_response") => "text_delta",
                    Some(ty) if ty.contains("think") || ty.contains("thought") => "thinking_delta",
                    _ => return,
                };
                let mut normalized = Map::new();
                normalized.insert("delta".to_owned(), Value::from(delta));
                self.handle_stream_event(kind, &normalized, events);
            }
            "result" => {
                let Some(result) = body else { return };
                let mut normalized = Map::new();
                if let Some(usage) = result.get("usage") {
                    normalized.insert("usage".to_owned(), usage.clone());
                }
                let failed = non_empty_str(result, "status").is_some_and(|s| s != "SUCCESS");
                normalized.insert("is_error".to_owned(), Value::from(failed));
                if let Some(error) = non_empty_str(result, "error") {
                    normalized.insert("error".to_owned(), Value::from(error));
                }
                if let Some(reason) = non_empty_str(result, "finished_reason") {
                    normalized.insert("reason".to_owned(), Value::from(reason));
                }
                self.handle_stream_event("result", &normalized, events);
            }
            _ => {}
        }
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
        reasoning_tokens: value_as_u64(
            obj.get("reasoning_tokens")
                .or_else(|| obj.get("reasoningTokens")),
        ),
        cost_usd: obj
            .get("cost_usd")
            .or_else(|| obj.get("costUsd"))
            .and_then(Value::as_f64),
    }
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

async fn pump_antigravity_stream_inner<R: AsyncBufRead + Unpin>(
    mut reader: R,
    parser: &mut AntigravityStreamParser,
    tx: &mpsc::Sender<(Option<u64>, AgentEvent)>,
    my_gen: Option<u64>,
    runtime: &AntigravitySessionRuntime,
) -> Result<(Option<ResumeHandle>, bool), AgentError> {
    let mut line = String::new();
    let mut saw_turn_finished = false;
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            break;
        }
        match parser.parse_line(&line) {
            Ok(events) => {
                for event in events {
                    if matches!(event, AgentEvent::TurnFinished { .. }) {
                        saw_turn_finished = true;
                    }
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
                    if tx.send((my_gen, event)).await.is_err() {
                        return Ok((parser.resume_handle(), saw_turn_finished));
                    }
                }
            }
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
            }
        }
    }
    Ok((parser.resume_handle(), saw_turn_finished))
}

struct AntigravitySessionRuntime {
    spec: SessionSpec,
    binary: PathBuf,
    is_windows: bool,
    event_tx: mpsc::Sender<(Option<u64>, AgentEvent)>,
    resume_handle: StdMutex<Option<ResumeHandle>>,
    transcript: StdMutex<CliTranscriptJournal>,
    active_cancel: TurnCancelSlot,
}

impl AntigravitySessionRuntime {
    fn cancel_active_turn(&self) -> bool {
        self.active_cancel.cancel()
    }

    fn current_resume_handle(&self) -> Option<ResumeHandle> {
        self.resume_handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn set_resume_handle(&self, handle: ResumeHandle) -> Result<(), AgentError> {
        *self
            .resume_handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle.clone());
        self.transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .bind_native_id(&handle.native_id)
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

/// Concrete [`AgentAdapter`] driving Google Antigravity CLI (`agy`) over structured JSON streams.
pub struct AntigravityCliAdapter {
    binary_override: Option<PathBuf>,
    discovery_env: Option<DiscoveryEnv>,
    journal_store: Option<Arc<JournalStore>>,
    sessions: Arc<StdMutex<HashMap<String, Arc<AntigravitySessionRuntime>>>>,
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
        session_id: &str,
    ) -> Result<Arc<AntigravitySessionRuntime>, AgentError> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(session_id)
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

    fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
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
            let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
            let initial_resume = spec.resume.clone();
            let session_id = spec.session_id.clone();
            let transcript = CliTranscriptJournal::new(
                backend,
                spec.cwd.clone(),
                spec.model.clone(),
                journal_store,
                initial_resume.as_ref().map(|h| h.native_id.as_str()),
            );

            let runtime = Arc::new(AntigravitySessionRuntime {
                spec,
                binary,
                is_windows,
                event_tx: tx.clone(),
                resume_handle: StdMutex::new(initial_resume.clone()),
                transcript: StdMutex::new(transcript),
                active_cancel: TurnCancelSlot::new(),
            });
            sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(session_id.clone(), runtime);

            let _ = tx
                .send((
                    None,
                    AgentEvent::SessionStateChanged {
                        state: SessionLifecycleState::Ready,
                        detail: None,
                    },
                ))
                .await;

            let mut session = AgentSession::new_tagged(session_id, backend, caps, rx);
            if let Some(handle) = initial_resume {
                session.set_resume_handle(handle);
            }
            Ok(session)
        })
    }

    fn send_turn<'a>(
        &'a self,
        session: &'a AgentSession,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = self.lookup_session(session.id());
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
            let mut cmd =
                build_tokio_command(&cmd_spec, Some(&runtime.spec.cwd), &runtime.spec.env, &[]);

            let (mut child, mut process_tree) = spawn_managed_child(&mut cmd, "agy CLI")?;
            let stderr_task = spawn_bounded_stderr(child.stderr.take());

            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(antigravity_stdin_turn(&input.prompt).as_bytes())
                    .await?;
                stdin.shutdown().await?;
            }

            let stdout = child.stdout.take().ok_or_else(|| AgentError::SpawnFailed {
                message: "agy CLI child stdout pipe unavailable".to_owned(),
            })?;

            let (turn_gen, mut cancel_rx) = runtime.active_cancel.begin();

            let runtime_bg = Arc::clone(&runtime);
            tokio::spawn(async move {
                let mut parser = AntigravityStreamParser::new();
                let reader = BufReader::new(stdout);
                let tx = runtime_bg.event_tx.clone();
                let mut stream_interrupted = false;
                let mut saw_turn_finished = false;

                tokio::select! {
                    result = pump_antigravity_stream_inner(reader, &mut parser, &tx, my_gen, &runtime_bg) => {
                        match result {
                            Ok((Some(handle), finished)) => {
                                if let Err(error) = runtime_bg.set_resume_handle(handle) {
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
                                saw_turn_finished = finished;
                            }
                            Ok((None, finished)) => {
                                saw_turn_finished = finished;
                            }
                            Err(error) => {
                                let _ = tx
                                    .send((
                                        my_gen,
                                        AgentEvent::Error {
                                            code: error.code().to_owned(),
                                            message: error.to_string(),
                                            retryable: error.is_retryable(),
                                        },
                                    ))
                                    .await;
                            }
                        }
                    }
                    _ = &mut cancel_rx => {
                        stream_interrupted = true;
                    }
                }

                let (interrupted, exit_status, stderr_tail) = finish_cli_child(
                    &mut child,
                    &mut process_tree,
                    stderr_task,
                    &mut cancel_rx,
                    stream_interrupted,
                )
                .await;

                if let Some(handle) = parser.resume_handle()
                    && let Err(error) = runtime_bg.set_resume_handle(handle)
                {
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
                if interrupted {
                    let ev = AgentEvent::TurnFinished {
                        turn_id: input.turn_id,
                        reason: TurnFinishReason::Interrupted,
                        resume_handle: runtime_bg.current_resume_handle().map(Box::new),
                    };
                    if let Err(error) = runtime_bg.observe_event(&ev) {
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
                    let _ = tx.send((my_gen, ev)).await;
                } else if let Some(status) = exit_status
                    && !status.success()
                {
                    let _ = tx
                        .send((
                            my_gen,
                            AgentEvent::Error {
                                code: "cli_exit_error".to_owned(),
                                message: format_nonzero_exit("agy CLI", status, &stderr_tail),
                                retryable: false,
                            },
                        ))
                        .await;
                    if !saw_turn_finished {
                        let ev = AgentEvent::TurnFinished {
                            turn_id: input.turn_id,
                            reason: TurnFinishReason::Error,
                            resume_handle: runtime_bg.current_resume_handle().map(Box::new),
                        };
                        if let Err(error) = runtime_bg.observe_event(&ev) {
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
                        let _ = tx.send((my_gen, ev)).await;
                    }
                }
                runtime_bg.active_cancel.finish(turn_gen);
            });

            Ok(())
        })
    }

    fn interrupt<'a>(&'a self, session: &'a AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = self.lookup_session(session.id());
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
        let session_id = session.id().to_owned();
        let sessions = Arc::clone(&self.sessions);
        let runtime = sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&session_id)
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
                    .remove(&session_id);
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
            .lookup_session(session.id())
            .map(|rt| rt.transcript_messages())
            .unwrap_or_default();
        Box::pin(async move { messages })
    }

    fn stop<'a>(&'a self, session: &'a mut AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        let session_id = session.id().to_owned();
        let runtime = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&session_id);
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
        adapter
            .send_turn(&session, TurnInput::text("Reply with the single word OK."))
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
                AgentEvent::Error { code, message, .. } => {
                    panic!("agy turn failed: {code}: {message}")
                }
                _ => {}
            }
        }
        assert!(text.to_uppercase().contains("OK"), "agy answered: {text:?}");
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
}
