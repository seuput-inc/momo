//! Pure-Rust JSONL parser for Codex CLI output.
//!
//! Supports both:
//! - `codex app-server` JSON-RPC 2.0 notifications & approval server requests
//! - `codex exec --json` NDJSON lifecycle and item events

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use super::{extract_text_content, non_empty_str, value_as_u64};
use crate::agent::turn_state::{DETAIL_COMPACTED, DETAIL_COMPACTING};
use crate::agent::types::{
    AgentError, AgentEvent, ApprovalKind, BackendId, ProviderCliKind, ResumeHandle,
    SessionLifecycleState, TokenUsage, TurnFinishReason, UsageScope,
};

/// Extract the provider's error from app-server notifications, RPC error data and exec JSONL.
/// Only expose the named error fields, never an entire RPC payload.
pub(crate) fn codex_error_fields<'a>(
    error: Option<&'a Value>,
    envelope: Option<&'a Map<String, Value>>,
) -> (Option<&'a str>, Option<String>) {
    let inner = error.and_then(Value::as_object);
    let turn = envelope
        .and_then(|obj| obj.get("turn"))
        .and_then(Value::as_object);
    let field = |key: &str| {
        [inner, turn, envelope]
            .into_iter()
            .flatten()
            .find_map(|obj| {
                non_empty_str(obj, key)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
            })
    };
    let (code, message) = super::error_fields(error);
    let code = field("codexErrorInfo")
        .or_else(|| field("codex_error_info"))
        .or(code)
        .or_else(|| field("code"));
    let message = message.or_else(|| field("message"));
    let details = field("additionalDetails").or_else(|| field("additional_details"));
    let message = match (message, details) {
        (Some(text), Some(details)) if !text.contains(details) => {
            Some(format!("{text} ({details})"))
        }
        _ => message.or(details).map(str::to_owned),
    };
    (code, message)
}

/// Stateful line-by-line parser normalizing Codex CLI events into [`AgentEvent`].
#[derive(Debug, Default)]
pub struct CodexStreamParser {
    thread_id: Option<String>,
    current_turn_id: Option<String>,
    /// Thread-wide counter. Survives reset_turn, but never a change of thread.
    token_total: Option<TokenUsage>,
    total_changed: bool,
    streamed_text_len: HashMap<String, usize>,
    streamed_tool_len: HashMap<String, usize>,
    streamed_deltas: HashSet<String>,
    started_tools: HashSet<String>,
    /// Whether a turn of the thread started: only then does the thread have a rollout Codex can
    /// resume, so only then is it a resume target.
    turn_seen: bool,
    /// Codex may send the reason in an error notification and leave the failed turn empty.
    reported_error: bool,
    /// What Codex estimates its compaction left in the context, said just before the compaction's end.
    left: Option<u64>,
}

impl CodexStreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install the journal's counter before even the first thread/resume notification.
    /// This is not a turn start and does not publish a new resume handle.
    pub(crate) fn from_usage_baseline(baseline: Option<(&str, &TokenUsage)>) -> Self {
        let mut parser = Self::new();
        if let Some((id, total)) = baseline {
            parser.thread_id = Some(id.to_owned());
            parser.token_total = Some(total.clone());
        }
        parser
    }

    pub(crate) fn changed_total(&self) -> Option<(&str, &TokenUsage)> {
        self.total_changed
            .then_some((self.thread_id()?, self.token_total.as_ref()?))
    }

    pub fn thread_id(&self) -> Option<&str> {
        self.thread_id.as_deref()
    }

    /// The thread to resume, once a turn of it started (a thread with no turn has no rollout:
    /// `thread/resume` answers "no rollout found").
    pub fn resume_handle(&self) -> Option<ResumeHandle> {
        if !self.turn_seen {
            return None;
        }
        self.thread_id
            .as_deref()
            .map(|id| ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::Codex), id))
    }

    /// Resets per-turn item tracking while preserving the Codex `thread_id`.
    pub fn reset_turn(&mut self) {
        self.current_turn_id = None;
        self.reported_error = false;
        self.streamed_text_len.clear();
        self.streamed_tool_len.clear();
        self.streamed_deltas.clear();
        self.started_tools.clear();
    }

    fn error_event(
        &mut self,
        error: Option<&Value>,
        envelope: Option<&Map<String, Value>>,
        fallback: (&str, &str),
        retryable: bool,
    ) -> Option<AgentEvent> {
        let (code, message) = codex_error_fields(error, envelope);
        if self.reported_error && code.is_none() && message.is_none() {
            return None;
        }
        self.reported_error = true;
        Some(AgentEvent::Error {
            code: code.unwrap_or(fallback.0).to_owned(),
            message: message.unwrap_or_else(|| code.unwrap_or(fallback.1).to_owned()),
            retryable,
        })
    }

    /// Parses one JSONL line from Codex `app-server` or `exec --json` stdout.
    pub fn parse_line(&mut self, line: &str) -> Result<Vec<AgentEvent>, AgentError> {
        self.total_changed = false;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let value: Value = serde_json::from_str(trimmed)?;
        let Some(obj) = value.as_object() else {
            return Err(AgentError::Protocol {
                message: "expected JSON object in Codex JSONL line".to_owned(),
            });
        };

        let mut events = Vec::new();
        if let Some(method) = non_empty_str(obj, "method") {
            if let Some(id_val) = obj.get("id")
                && (id_val.is_string() || id_val.is_number())
            {
                self.handle_app_server_request(id_val, method, obj.get("params"), &mut events);
            } else {
                self.handle_app_server_notification(method, obj.get("params"), &mut events);
            }
        } else if let Some(kind) = non_empty_str(obj, "type") {
            self.handle_exec_event(kind, obj, &mut events);
        }
        Ok(events)
    }

    fn handle_app_server_request(
        &mut self,
        id_val: &Value,
        method: &str,
        params: Option<&Value>,
        events: &mut Vec<AgentEvent>,
    ) {
        let request = CodexServerRequest::classify(method, params);
        let Some(kind) = request.approval_kind() else {
            // Not an approval: the adapter answers it itself (`CodexServerRequest::refusal`).
            return;
        };
        let request_id = codex_request_key(id_val);
        let params_obj = params.and_then(Value::as_object);
        let (tool_name, summary) = request.describe(params_obj);
        events.push(AgentEvent::ApprovalRequested {
            request_id,
            tool_name: Some(tool_name.to_owned()),
            summary,
            kind,
            payload: params.cloned().map(Box::new),
        });
        events.push(AgentEvent::SessionStateChanged {
            state: SessionLifecycleState::WaitingForApproval,
            detail: Some(method.to_owned()),
        });
    }

    fn handle_app_server_notification(
        &mut self,
        method: &str,
        params: Option<&Value>,
        events: &mut Vec<AgentEvent>,
    ) {
        let params_obj = params.and_then(Value::as_object);
        if let Some(tid) = params_obj.and_then(|map| {
            non_empty_str(map, "threadId").or_else(|| {
                map.get("thread")
                    .and_then(Value::as_object)
                    .and_then(|thread| non_empty_str(thread, "id"))
            })
        }) {
            if self.thread_id.as_deref() != Some(tid) {
                self.token_total = None;
            }
            self.thread_id = Some(tid.to_owned());
        }

        match method {
            "thread/started" => {
                events.push(AgentEvent::SessionStateChanged {
                    state: SessionLifecycleState::Ready,
                    detail: self.thread_id.clone(),
                });
            }
            "thread/status/changed" => {
                let status = params_obj.and_then(|map| {
                    non_empty_str(map, "status").or_else(|| {
                        map.get("status")
                            .and_then(Value::as_object)
                            .and_then(|obj| non_empty_str(obj, "type"))
                    })
                });
                let state = match status {
                    Some("active" | "running" | "inProgress") => SessionLifecycleState::Running,
                    Some("idle" | "ready") => SessionLifecycleState::Ready,
                    Some("error" | "failed") => SessionLifecycleState::Error,
                    _ => return,
                };
                events.push(AgentEvent::SessionStateChanged {
                    state,
                    detail: status.map(str::to_owned),
                });
            }
            "turn/started" => {
                let turn_id = params_obj
                    .and_then(|map| {
                        non_empty_str(map, "turnId").or_else(|| {
                            map.get("turn")
                                .and_then(Value::as_object)
                                .and_then(|turn| non_empty_str(turn, "id"))
                        })
                    })
                    .map(str::to_owned);
                let model = params_obj
                    .and_then(|map| non_empty_str(map, "model"))
                    .map(str::to_owned);
                self.reported_error = false;
                self.current_turn_id = turn_id.clone();
                self.turn_seen = true;
                events.push(AgentEvent::TurnStarted {
                    turn_id,
                    model,
                    resume_handle: self.resume_handle().map(Box::new),
                });
            }
            "turn/completed" => {
                let turn = params_obj.and_then(|map| map.get("turn").and_then(Value::as_object));
                let status = turn
                    .and_then(|map| non_empty_str(map, "status"))
                    .or_else(|| params_obj.and_then(|map| non_empty_str(map, "status")));
                let reason = match status {
                    Some("completed" | "success") | None => TurnFinishReason::Completed,
                    Some("interrupted" | "cancelled" | "aborted") => TurnFinishReason::Interrupted,
                    Some("incomplete" | "max_tokens") => TurnFinishReason::MaxTokens,
                    Some("failed" | "error") => TurnFinishReason::Error,
                    _ => TurnFinishReason::Unknown,
                };
                if reason == TurnFinishReason::Error {
                    let error = turn
                        .and_then(|map| map.get("error"))
                        .filter(|value| !value.is_null())
                        .or_else(|| params_obj?.get("error"));
                    events.extend(self.error_event(
                        error,
                        params_obj,
                        ("codex_error", "Codex turn failed"),
                        false,
                    ));
                }
                let turn_id = turn
                    .and_then(|map| non_empty_str(map, "id"))
                    .map(str::to_owned)
                    .or_else(|| self.current_turn_id.take());
                let resume_handle = self.resume_handle().map(Box::new);
                events.push(AgentEvent::TurnFinished {
                    turn_id,
                    reason,
                    resume_handle,
                });
                self.reset_turn();
            }
            "item/agentMessage/delta" => {
                if let Some(map) = params_obj
                    && let Some(delta) = non_empty_str(map, "delta")
                {
                    if let Some(item_id) = non_empty_str(map, "itemId") {
                        self.streamed_deltas.insert(item_id.to_owned());
                    }
                    events.push(AgentEvent::TextDelta {
                        text: delta.to_owned(),
                        block_index: None,
                    });
                }
            }
            "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
                if let Some(map) = params_obj
                    && let Some(delta) = non_empty_str(map, "delta")
                {
                    if let Some(item_id) = non_empty_str(map, "itemId") {
                        self.streamed_deltas.insert(item_id.to_owned());
                    }
                    events.push(AgentEvent::ThinkingDelta {
                        text: delta.to_owned(),
                        block_index: None,
                    });
                }
            }
            "item/started" => {
                if let Some(item) = params_obj
                    .and_then(|map| map.get("item"))
                    .and_then(Value::as_object)
                {
                    self.handle_item_started(item, events);
                }
            }
            "item/commandExecution/outputDelta"
            | "item/fileChange/outputDelta"
            | "command/exec/outputDelta"
            | "process/outputDelta" => {
                if let Some(map) = params_obj
                    && let Some(delta) = non_empty_str(map, "delta")
                {
                    let call_id = non_empty_str(map, "itemId")
                        .or_else(|| non_empty_str(map, "callId"))
                        .or_else(|| non_empty_str(map, "processId"))
                        .unwrap_or("codex-tool")
                        .to_owned();
                    events.push(AgentEvent::ToolCallDelta {
                        call_id,
                        arguments_delta: None,
                        output_delta: Some(delta.to_owned()),
                    });
                }
            }
            // The app-server's own word that the thread's context was compacted.
            "thread/compacted" => self.push_compacted(events),
            "item/completed" => {
                if let Some(item) = params_obj
                    .and_then(|map| map.get("item"))
                    .and_then(Value::as_object)
                {
                    self.handle_item_completed(item, events);
                }
            }
            "thread/tokenUsage/updated" => {
                let token_usage = params_obj
                    .and_then(|map| map.get("tokenUsage"))
                    .and_then(Value::as_object);
                let counts = |key| token_usage?.get(key)?.as_object().map(parse_codex_usage);
                // A last "call" with a total and no parts is no call: Codex's estimate of the compacted context
                // (codex-cli 0.180.0, `agent/backends/fixtures/codex/manual_compaction.ndjson`).
                if let Some(last) = token_usage.and_then(|usage| usage.get("last")?.as_object())
                    && parse_codex_usage(last).context_tokens.is_none()
                {
                    self.left = last.get("totalTokens").and_then(Value::as_u64);
                }
                // A window refresh or a last-only update cannot erase the last known total.
                // The model's context window is not part of this counter.
                let total = counts("total").map(|counts| TokenUsage {
                    scope: None,
                    context_window: None,
                    context_tokens: None,
                    ..counts
                });
                // A refresh can repeat both the total and the last call. Never bill it twice.
                let mut usage = match (&total, &self.token_total) {
                    (Some(current), Some(prior)) if current == prior => TokenUsage::default(),
                    (current, prior) => counts("last").unwrap_or_else(|| match (current, prior) {
                        // The first total may include an entire resumed thread. It establishes
                        // a baseline only. A difference is billable but supplies no context.
                        (Some(now), Some(old)) => TokenUsage {
                            scope: Some(UsageScope::Turn),
                            input_tokens: now.input_tokens.saturating_sub(old.input_tokens),
                            cache_read_tokens: now
                                .cache_read_tokens
                                .saturating_sub(old.cache_read_tokens),
                            output_tokens: now.output_tokens.saturating_sub(old.output_tokens),
                            reasoning_tokens: now
                                .reasoning_tokens
                                .saturating_sub(old.reasoning_tokens),
                            ..Default::default()
                        },
                        _ => params_obj
                            .and_then(|map| map.get("usage"))
                            .and_then(Value::as_object)
                            .map(|raw| TokenUsage {
                                scope: Some(UsageScope::Turn),
                                context_tokens: None,
                                ..parse_codex_usage(raw)
                            })
                            .unwrap_or_default(),
                    }),
                };
                if total.is_some() && total != self.token_total {
                    self.token_total = total;
                    self.total_changed = true;
                }
                usage.context_window = token_usage
                    .and_then(|tu| {
                        tu.get("modelContextWindow")
                            .or_else(|| tu.get("model_context_window"))
                            .and_then(Value::as_u64)
                    })
                    .filter(|&cw| cw > 0);
                if !usage.is_empty() {
                    events.push(AgentEvent::Usage { usage });
                }
            }
            "error" => {
                let retryable = params_obj
                    .and_then(|map| map.get("willRetry"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                events.extend(self.error_event(
                    params_obj.and_then(|map| map.get("error")),
                    params_obj,
                    ("codex_error", "Codex error"),
                    retryable,
                ));
            }
            _ => {}
        }
    }

    fn handle_exec_event(
        &mut self,
        kind: &str,
        obj: &Map<String, Value>,
        events: &mut Vec<AgentEvent>,
    ) {
        if let Some(tid) = non_empty_str(obj, "thread_id") {
            self.thread_id = Some(tid.to_owned());
        }

        match kind {
            "thread.started" => {
                events.push(AgentEvent::SessionStateChanged {
                    state: SessionLifecycleState::Ready,
                    detail: self.thread_id.clone(),
                });
            }
            "turn.started" => {
                let turn_id = non_empty_str(obj, "turn_id").map(str::to_owned);
                let model = non_empty_str(obj, "model").map(str::to_owned);
                self.reported_error = false;
                self.current_turn_id = turn_id.clone();
                self.turn_seen = true;
                events.push(AgentEvent::TurnStarted {
                    turn_id,
                    model,
                    resume_handle: self.resume_handle().map(Box::new),
                });
            }
            "item.started" => {
                if let Some(item) = obj.get("item").and_then(Value::as_object) {
                    self.handle_item_started(item, events);
                }
            }
            "item.updated" => {
                if let Some(item) = obj.get("item").and_then(Value::as_object) {
                    self.handle_item_updated(item, events);
                }
            }
            "item.completed" => {
                if let Some(item) = obj.get("item").and_then(Value::as_object) {
                    self.handle_item_completed(item, events);
                }
            }
            "turn.completed" => {
                if let Some(usage_obj) = obj.get("usage").and_then(Value::as_object) {
                    // `codex exec`'s `turn.completed.usage` adds up the thread's model calls (its
                    // `total_token_usage`): billing, never the context the window holds now.
                    let usage = TokenUsage {
                        scope: Some(UsageScope::Turn),
                        context_tokens: None,
                        ..parse_codex_usage(usage_obj)
                    };
                    if !usage.is_empty() {
                        events.push(AgentEvent::Usage { usage });
                    }
                }
                let turn_id = non_empty_str(obj, "turn_id")
                    .map(str::to_owned)
                    .or_else(|| self.current_turn_id.take());
                let resume_handle = self.resume_handle().map(Box::new);
                events.push(AgentEvent::TurnFinished {
                    turn_id,
                    reason: TurnFinishReason::Completed,
                    resume_handle,
                });
                self.reset_turn();
            }
            "turn.failed" => {
                events.extend(self.error_event(
                    obj.get("error"),
                    Some(obj),
                    ("turn_failed", "Codex turn failed"),
                    false,
                ));
                let turn_id = self.current_turn_id.take();
                let resume_handle = self.resume_handle().map(Box::new);
                events.push(AgentEvent::TurnFinished {
                    turn_id,
                    reason: TurnFinishReason::Error,
                    resume_handle,
                });
                self.reset_turn();
            }
            "error" => events.extend(self.error_event(
                obj.get("error"),
                Some(obj),
                ("codex_error", "Codex stream error"),
                false,
            )),
            _ => {}
        }
    }

    fn handle_item_started(&mut self, item: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        let Some(item_type) = non_empty_str(item, "type") else {
            return;
        };
        if is_compaction_item(item_type) {
            self.left = None;
            events.push(compaction_event(DETAIL_COMPACTING));
            return;
        }
        if !is_codex_tool_item(item_type) {
            return;
        }
        let call_id = item_id(item);
        if !self.started_tools.insert(call_id.clone()) {
            return;
        }
        let name = codex_tool_name(item_type, item);
        let arguments = codex_tool_arguments(item);
        events.push(AgentEvent::ToolCallStarted {
            call_id,
            name,
            arguments,
        });
    }

    fn handle_item_updated(&mut self, item: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        let Some(item_type) = non_empty_str(item, "type") else {
            return;
        };
        let id = item_id(item);
        match item_type {
            "agent_message" | "agentMessage" => {
                if let Some(text) = codex_item_text(item)
                    && let Some(delta) =
                        compute_suffix_delta(&mut self.streamed_text_len, &id, &text)
                {
                    events.push(AgentEvent::TextDelta {
                        text: delta,
                        block_index: None,
                    });
                }
            }
            "reasoning" => {
                if let Some(text) = codex_item_text(item)
                    && let Some(delta) =
                        compute_suffix_delta(&mut self.streamed_text_len, &id, &text)
                {
                    events.push(AgentEvent::ThinkingDelta {
                        text: delta,
                        block_index: None,
                    });
                }
            }
            ty if is_codex_tool_item(ty) => {
                if let Some(output) = codex_tool_output(item)
                    && let Some(delta) =
                        compute_suffix_delta(&mut self.streamed_tool_len, &id, &output)
                {
                    events.push(AgentEvent::ToolCallDelta {
                        call_id: id,
                        arguments_delta: None,
                        output_delta: Some(delta),
                    });
                }
            }
            _ => {}
        }
    }

    fn push_compacted(&mut self, events: &mut Vec<AgentEvent>) {
        events.push(compaction_event(DETAIL_COMPACTED));
        if let Some(tokens) = self.left.take().filter(|&tokens| tokens > 0) {
            events.push(AgentEvent::Usage {
                usage: TokenUsage::left_by_compaction(tokens),
            });
        }
    }

    fn handle_item_completed(&mut self, item: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        let Some(item_type) = non_empty_str(item, "type") else {
            return;
        };
        let id = item_id(item);
        match item_type {
            ty if is_compaction_item(ty) => self.push_compacted(events),
            "agent_message" | "agentMessage" => {
                if !self.streamed_deltas.contains(&id)
                    && let Some(text) = codex_item_text(item)
                    && let Some(delta) =
                        compute_suffix_delta(&mut self.streamed_text_len, &id, &text)
                {
                    events.push(AgentEvent::TextDelta {
                        text: delta,
                        block_index: None,
                    });
                }
            }
            "reasoning" => {
                if !self.streamed_deltas.contains(&id)
                    && let Some(text) = codex_item_text(item)
                    && let Some(delta) =
                        compute_suffix_delta(&mut self.streamed_text_len, &id, &text)
                {
                    events.push(AgentEvent::ThinkingDelta {
                        text: delta,
                        block_index: None,
                    });
                }
            }
            ty if is_codex_tool_item(ty) => {
                let name = codex_tool_name(ty, item);
                if self.started_tools.insert(id.clone()) {
                    events.push(AgentEvent::ToolCallStarted {
                        call_id: id.clone(),
                        name: name.clone(),
                        arguments: codex_tool_arguments(item),
                    });
                }
                let failed_exit = ["exit_code", "exitCode"].iter().any(|key| {
                    item.get(*key)
                        .is_some_and(|value| value.as_i64() != Some(0))
                });
                let status = non_empty_str(item, "status");
                let mcp_error = matches!(ty, "mcp_tool_call" | "mcpToolCall")
                    .then(|| super::error_fields(item.get("error")).1)
                    .flatten();
                let is_error = mcp_error.is_some()
                    || failed_exit
                    || (matches!(ty, "command_execution" | "commandExecution")
                        && (matches!(
                            status,
                            Some(
                                "inProgress"
                                    | "in_progress"
                                    | "running"
                                    | "cancelled"
                                    | "canceled"
                                    | "pending"
                                    | "queued"
                                    | "background"
                            )
                        ) || ["background", "run_in_background", "isBackground"]
                            .iter()
                            .any(|field| {
                                item.get(*field).is_some_and(|v| !v.is_null() && v != false)
                            })))
                    || matches!(status, Some("failed" | "error" | "declined"));
                events.push(AgentEvent::ToolCallFinished {
                    call_id: id,
                    name: Some(name),
                    output: codex_tool_output(item).or_else(|| mcp_error.map(str::to_owned)),
                    is_error,
                });
            }
            _ => {}
        }
    }
}

/// Codex's context-compaction item (`contextCompaction` on the app-server, `context_compaction` on `exec --json`).
pub(in crate::agent) fn is_compaction_item(item_type: &str) -> bool {
    matches!(item_type, "contextCompaction" | "context_compaction")
}

/// A compaction running (`DETAIL_COMPACTING`) or confirmed done (`DETAIL_COMPACTED`).
fn compaction_event(detail: &str) -> AgentEvent {
    AgentEvent::SessionStateChanged {
        state: SessionLifecycleState::Running,
        detail: Some(detail.to_owned()),
    }
}

/// The `request_id` of an `app-server` request id (a string as is, a number as its digits), the
/// key both the event and the adapter's held request use.
pub fn codex_request_key(id: &Value) -> String {
    match id {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Every request `codex app-server` 0.172.0 can send to its client (`ServerRequest` in
/// `codex app-server generate-ts`). Approvals wait for the person's answer on Momo's
/// approval card; the rest are refused at once (`CodexServerRequest::refusal` in the adapter),
/// because Momo offers no surface for them and a request left unanswered would hold the turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexServerRequest {
    /// `item/commandExecution/requestApproval`: run a command (or escalate one) outside the sandbox.
    CommandApproval,
    /// `item/fileChange/requestApproval`: apply a patch (or write outside the writable roots).
    FileChangeApproval,
    /// `item/permissions/requestApproval`: grant extra filesystem or network permissions.
    PermissionsApproval,
    /// `execCommandApproval`: the v1 form of a command approval.
    LegacyExecApproval,
    /// `applyPatchApproval`: the v1 form of a patch approval.
    LegacyPatchApproval,
    /// `item/tool/requestUserInput`: the model's question form (experimental).
    UserInput,
    /// `mcpServer/elicitation/request`: an MCP server's form or link.
    McpElicitation,
    /// Codex's own confirmation for a tool invocation on the same elicitation channel.
    McpToolApproval,
    /// `item/tool/call`: a client-registered dynamic tool (Momo registers none).
    DynamicToolCall,
    /// `account/chatgptAuthTokens/refresh`: only for clients that manage ChatGPT tokens.
    AuthTokensRefresh,
    /// `attestation/generate`: only for clients that opted into attestation.
    Attestation,
    /// A method this list does not know (a newer Codex).
    Unknown,
}

/// Whether an MCP request is a form that asks for no input: Codex's own tool confirmation or a
/// server's plain yes/no. Codex accepts exactly these by itself under `never` without a sandbox.
pub fn fieldless_mcp_form(method: &str, params: Option<&Value>) -> bool {
    method == "mcpServer/elicitation/request"
        && params.is_some_and(|params| {
            params["mode"] == "form"
                && params["requestedSchema"]["properties"]
                    .as_object()
                    .is_some_and(Map::is_empty)
        })
}

impl CodexServerRequest {
    /// Both the router and the card parser must recognize the same subset. An MCP
    /// server's ordinary form, auth link or question cannot be answered by a yes/no card.
    pub fn classify(method: &str, params: Option<&Value>) -> Self {
        let request = Self::from_method(method);
        if fieldless_mcp_form(method, params)
            && let Some(params) = params
            && params["_meta"]["codex_approval_kind"] == "mcp_tool_call"
            && params["_meta"]["tool_name"]
                .as_str()
                .is_some_and(|name| !name.is_empty())
            && params["serverName"]
                .as_str()
                .is_some_and(|name| !name.is_empty())
        {
            Self::McpToolApproval
        } else {
            request
        }
    }

    pub fn from_method(method: &str) -> Self {
        match method {
            "item/commandExecution/requestApproval" => Self::CommandApproval,
            "item/fileChange/requestApproval" => Self::FileChangeApproval,
            "item/permissions/requestApproval" => Self::PermissionsApproval,
            "execCommandApproval" => Self::LegacyExecApproval,
            "applyPatchApproval" => Self::LegacyPatchApproval,
            "item/tool/requestUserInput" => Self::UserInput,
            "mcpServer/elicitation/request" => Self::McpElicitation,
            "item/tool/call" => Self::DynamicToolCall,
            "account/chatgptAuthTokens/refresh" => Self::AuthTokensRefresh,
            "attestation/generate" => Self::Attestation,
            _ => Self::Unknown,
        }
    }

    /// The approval card kind, or `None` for a request that is no approval.
    pub fn approval_kind(self) -> Option<ApprovalKind> {
        match self {
            Self::CommandApproval | Self::LegacyExecApproval => {
                Some(ApprovalKind::CommandExecution)
            }
            Self::FileChangeApproval | Self::LegacyPatchApproval => Some(ApprovalKind::FileEdit),
            Self::PermissionsApproval | Self::McpToolApproval => Some(ApprovalKind::ToolExecution),
            _ => None,
        }
    }

    /// The card's tool name and body: what would run or change, where, and Codex's reason.
    pub fn describe(self, params: Option<&Map<String, Value>>) -> (&str, String) {
        let text = |key: &str| params.and_then(|map| non_empty_str(map, key));
        let mut lines: Vec<String> = Vec::new();
        let tool = match self {
            Self::CommandApproval => {
                lines.extend(text("command").map(str::to_owned));
                lines.extend(text("cwd").map(|cwd| format!("in {cwd}")));
                "command"
            }
            Self::LegacyExecApproval => {
                let command = params
                    .and_then(|map| map.get("command"))
                    .and_then(Value::as_array)
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .filter(|line| !line.is_empty());
                lines.extend(command);
                lines.extend(text("cwd").map(|cwd| format!("in {cwd}")));
                "command"
            }
            Self::FileChangeApproval => {
                lines.extend(text("grantRoot").map(|root| format!("write access to {root}")));
                "apply_patch"
            }
            Self::LegacyPatchApproval => {
                if let Some(files) = params
                    .and_then(|map| map.get("fileChanges"))
                    .and_then(Value::as_object)
                {
                    lines.extend(files.keys().cloned());
                }
                lines.extend(text("grantRoot").map(|root| format!("write access to {root}")));
                "apply_patch"
            }
            Self::PermissionsApproval => {
                if let Some(permissions) = params
                    .and_then(|map| map.get("permissions"))
                    .filter(|value| !value.is_null())
                {
                    lines.push(permissions.to_string());
                }
                lines.extend(text("cwd").map(|cwd| format!("in {cwd}")));
                "permissions"
            }
            Self::McpToolApproval => {
                let meta = params.and_then(|map| map.get("_meta"));
                let name = meta.and_then(|m| m["tool_name"].as_str()).unwrap_or("mcp");
                lines.push(format!("{} / {name}", text("serverName").unwrap_or("MCP")));
                if let Some(args) = meta
                    .and_then(|m| m.get("tool_params"))
                    .filter(|a| !a.is_null())
                {
                    lines.push(args.to_string());
                }
                name
            }
            _ => "codex",
        };
        lines.extend(text("reason").map(str::to_owned));
        (tool, lines.join("\n"))
    }
}

fn is_codex_tool_item(item_type: &str) -> bool {
    matches!(
        item_type,
        "command_execution"
            | "commandExecution"
            | "file_change"
            | "fileChange"
            | "mcp_tool_call"
            | "mcpToolCall"
            | "web_search"
            | "webSearch"
            | "function_call"
    )
}

fn item_id(item: &Map<String, Value>) -> String {
    non_empty_str(item, "id")
        .or_else(|| non_empty_str(item, "call_id"))
        .or_else(|| non_empty_str(item, "callId"))
        .unwrap_or("codex-item")
        .to_owned()
}

fn codex_tool_name(item_type: &str, item: &Map<String, Value>) -> String {
    let name = non_empty_str(item, "tool")
        .or_else(|| non_empty_str(item, "name"))
        .unwrap_or(match item_type {
            "command_execution" | "commandExecution" => "shell",
            "file_change" | "fileChange" => "apply_patch",
            "mcp_tool_call" | "mcpToolCall" => "mcp_tool",
            "web_search" | "webSearch" => "web_search",
            other => other,
        });
    // Qualify server lookalikes before dropping the original item kind.
    // Downstream observers only have the name and arguments to go on.
    if matches!(name, "shell" | "exec_command" | "apply_patch")
        && (item.contains_key("server")
            || !matches!(
                (name, item_type),
                (
                    "shell" | "exec_command",
                    "command_execution" | "commandExecution"
                ) | ("apply_patch", "file_change" | "fileChange")
            ))
    {
        let server = non_empty_str(item, "server").unwrap_or("external");
        return format!("mcp__{server}__{name}");
    }
    name.to_owned()
}

fn codex_tool_arguments(item: &Map<String, Value>) -> Option<Box<Value>> {
    // The nested call repeats the original command result. Do not echo its
    // unmasked payload in a second tool card, journal entry or paired feed.
    if non_empty_str(item, "server") == Some("momo")
        && non_empty_str(item, "tool") == Some(crate::agent::tool_output::TOOL)
        && item
            .get("arguments")
            .is_some_and(|args| args.get("result").is_some())
    {
        return None;
    }
    if let Some(args) = item.get("arguments").or_else(|| item.get("input")) {
        return Some(Box::new(args.clone()));
    }
    if let Some(command) = item.get("command") {
        let mut args = serde_json::json!({ "command": command });
        for key in ["cwd", "workdir", "background", "run_in_background"] {
            if let Some(field) = item.get(key) {
                args[key] = field.clone();
            }
        }
        return Some(Box::new(args));
    }
    if let Some(changes) = item.get("changes") {
        return Some(Box::new(serde_json::json!({ "changes": changes })));
    }
    None
}

fn codex_item_text(item: &Map<String, Value>) -> Option<String> {
    if let Some(text) = non_empty_str(item, "text") {
        return Some(text.to_owned());
    }
    item.get("content")
        .or_else(|| item.get("summary"))
        .and_then(extract_text_content)
}

fn codex_tool_output(item: &Map<String, Value>) -> Option<String> {
    for key in ["aggregated_output", "aggregatedOutput", "output", "result"] {
        if let Some(val) = item.get(key)
            && let Some(text) = extract_text_content(val)
        {
            return Some(text);
        }
    }
    None
}

fn parse_codex_usage(usage: &Map<String, Value>) -> TokenUsage {
    let input_tokens = value_as_u64(
        usage
            .get("input_tokens")
            .or_else(|| usage.get("inputTokens")),
    );
    let output_tokens = value_as_u64(
        usage
            .get("output_tokens")
            .or_else(|| usage.get("outputTokens")),
    );
    let cache_read_tokens = value_as_u64(
        usage
            .get("cached_input_tokens")
            .or_else(|| usage.get("cachedInputTokens")),
    );
    let reasoning_tokens = value_as_u64(
        usage
            .get("reasoning_output_tokens")
            .or_else(|| usage.get("reasoningOutputTokens")),
    );
    let ctx = input_tokens
        .max(cache_read_tokens)
        .saturating_add(output_tokens);
    TokenUsage {
        scope: Some(UsageScope::Request),
        model: None,
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens: 0,
        reasoning_tokens,
        cost_usd: None,
        context_tokens: (ctx > 0).then_some(ctx),
        input_breakdown: None,
        context_estimated: false,
        compact_at: None,
        context_window: usage
            .get("modelContextWindow")
            .or_else(|| usage.get("model_context_window"))
            .or_else(|| usage.get("contextWindow"))
            .or_else(|| usage.get("context_window"))
            .and_then(Value::as_u64)
            .filter(|&cw| cw > 0),
    }
}

fn compute_suffix_delta(
    seen: &mut HashMap<String, usize>,
    item_id: &str,
    full_text: &str,
) -> Option<String> {
    let previous = seen.get(item_id).copied().unwrap_or(0);
    if previous >= full_text.len() || !full_text.is_char_boundary(previous) {
        return None;
    }
    seen.insert(item_id.to_owned(), full_text.len());
    let suffix = &full_text[previous..];
    (!suffix.is_empty()).then(|| suffix.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// codex-cli 0.180.0's answer to `thread/compact/start`, from a stand-in API.
    #[test]
    fn a_compaction_leaves_codexs_estimate_not_the_call_that_wrote_the_summary() {
        let mut parser = CodexStreamParser::new();
        let events: Vec<_> = include_str!("../backends/fixtures/codex/manual_compaction.ndjson")
            .lines()
            .flat_map(|line| parser.parse_line(line).unwrap())
            .collect();
        let at = events
            .iter()
            .position(|event| *event == compaction_event(DETAIL_COMPACTED))
            .unwrap();
        let usage = TokenUsage::left_by_compaction(6_637);
        assert_eq!(events[at + 1], AgentEvent::Usage { usage });
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            })
        ));
        // The summary's own call is billed once.
        let billed: u64 = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::Usage { usage } => Some(usage.output_tokens),
                _ => None,
            })
            .sum();
        assert_eq!(billed, 600, "the prior call (300) and the summary (300)");
    }

    #[test]
    fn external_tools_cannot_impersonate_native_checks_or_edits() {
        for name in ["shell", "exec_command", "apply_patch"] {
            for ty in ["mcpToolCall", "mcp_tool_call"] {
                let item = json!({"type":ty,"tool":name,"arguments":{"command":"cargo test"}});
                assert_eq!(
                    codex_tool_name(ty, item.as_object().unwrap()),
                    format!("mcp__external__{name}")
                );
            }
        }
        let item = json!({"type":"command_execution","command":"cargo test","cwd":"../other","background":true});
        let args = codex_tool_arguments(item.as_object().unwrap()).unwrap();
        assert_eq!(args["cwd"], "../other");
        assert_eq!(args["background"], true);
    }

    #[test]
    fn shell_completion_cannot_hide_a_nonzero_exit_or_running_job_behind_passing_text() {
        for (extra, failed) in [
            (json!({"exitCode":0,"status":"completed"}), false),
            (json!({"exit_code":1,"status":"completed"}), true),
            (json!({"exitCode":null}), true),
            (json!({"exitCode":"0"}), true),
            (json!({"exitCode":0,"exit_code":1}), true),
            (json!({"exitCode":0,"status":"running"}), true),
            (json!({"exitCode":0,"status":"canceled"}), true),
            (json!({"exitCode":0,"background":true}), true),
        ] {
            let mut item = json!({"id":"cmd","type":"command_execution","command":"cargo test",
                "aggregated_output":"1 passed"});
            item.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let frame = json!({"type":"item.completed","item":item});
            let events = CodexStreamParser::new()
                .parse_line(&frame.to_string())
                .unwrap();
            assert!(
                events.iter().any(|event| matches!(event,
                AgentEvent::ToolCallFinished{is_error, ..} if *is_error == failed)),
                "{frame} {events:?}"
            );
        }
    }

    #[test]
    fn tool_output_payload_is_omitted_only_from_the_local_archive_call() {
        for ty in ["mcpToolCall", "mcp_tool_call"] {
            let mut item = json!({"type":ty,"server":"momo","tool":"momo_output",
                "arguments":{"result":{"output":"private"}}});
            assert!(codex_tool_arguments(item.as_object().unwrap()).is_none());
            item["arguments"] = json!({"id":"a"});
            assert!(codex_tool_arguments(item.as_object().unwrap()).is_some());
            item["arguments"] = json!({"result":"ordinary"});
            item["server"] = json!("other");
            assert!(codex_tool_arguments(item.as_object().unwrap()).is_some());
        }
    }

    #[test]
    fn codex_failed_turn_keeps_the_provider_reason_before_the_end() {
        let credits = "Your workspace is out of credits. Add credits to continue.";
        for (frame, code, message) in [
            (
                json!({"method":"turn/completed","params":{"turn":{"status":"failed","error":credits}}}),
                "codex_error",
                credits,
            ),
            (
                json!({"method":"turn/completed","params":{"turn":{"status":"failed","message":credits,"codexErrorInfo":"usageLimitExceeded"}}}),
                "usageLimitExceeded",
                credits,
            ),
            (
                json!({"method":"turn/completed","params":{"status":"failed","error":{"code":"insufficient_quota","message":"  ","additionalDetails":credits}}}),
                "insufficient_quota",
                credits,
            ),
            (
                json!({"type":"turn.failed","error":{"code":"insufficient_quota","message":credits}}),
                "insufficient_quota",
                credits,
            ),
            (
                json!({"type":"turn.failed","message":credits}),
                "turn_failed",
                credits,
            ),
            (
                json!({"type":"turn.failed","error":{"code":"insufficient_quota"}}),
                "insufficient_quota",
                "insufficient_quota",
            ),
        ] {
            let events = CodexStreamParser::new()
                .parse_line(&frame.to_string())
                .unwrap();
            assert!(
                matches!(
                    events.as_slice(),
                    [AgentEvent::Error { code: actual_code, message: actual, retryable: false },
                     AgentEvent::TurnFinished { reason: TurnFinishReason::Error, .. }]
                        if actual_code == code && actual == message
                ),
                "{frame} emitted {events:?}"
            );
        }
    }

    #[test]
    fn codex_empty_failure_does_not_replace_an_earlier_error_or_leak_to_the_next_turn() {
        for (error, end) in [
            (
                r#"{"method":"error","params":{"error":{"code":"insufficient_quota","message":"out of credits"}}}"#,
                r#"{"method":"turn/completed","params":{"turn":{"status":"failed","error":{}}}}"#,
            ),
            (
                r#"{"type":"error","error":{"code":"insufficient_quota","message":"out of credits"}}"#,
                r#"{"type":"turn.failed","error":" "}"#,
            ),
        ] {
            let mut parser = CodexStreamParser::new();
            assert!(matches!(parser.parse_line(error).unwrap().as_slice(),
                [AgentEvent::Error {code, message, ..}] if code == "insufficient_quota" && message == "out of credits"));
            assert!(matches!(
                parser.parse_line(end).unwrap().as_slice(),
                [AgentEvent::TurnFinished {
                    reason: TurnFinishReason::Error,
                    ..
                }]
            ));
            assert!(matches!(parser.parse_line(end).unwrap().as_slice(),
                [AgentEvent::Error {message, ..}, AgentEvent::TurnFinished { reason: TurnFinishReason::Error, .. }]
                if message == "Codex turn failed"));
        }
    }

    #[test]
    fn only_one_model_calls_usage_reads_as_the_context_the_window_holds() {
        // #248: `codex exec`'s `turn.completed.usage` and app-server's `tokenUsage.total` add up the thread's model
        // calls; read as the window's fill they grow past the window on a long thread.
        let usage_of = |line: &str| {
            let mut parser = CodexStreamParser::new();
            parser
                .parse_line(line)
                .unwrap()
                .into_iter()
                .find_map(|event| match event {
                    AgentEvent::Usage { usage } => Some(usage),
                    _ => None,
                })
                .expect("usage event")
        };
        let exec = usage_of(
            r#"{"type":"turn.completed","usage":{"input_tokens":2400000,"cached_input_tokens":2100000,"output_tokens":9000}}"#,
        );
        assert_eq!(exec.input_tokens, 2_400_000);
        assert_eq!(exec.context_tokens, None);

        let total = usage_of(
            r#"{"jsonrpc":"2.0","method":"thread/tokenUsage/updated","params":{"threadId":"t","tokenUsage":{"total":{"inputTokens":2400000,"outputTokens":9000},"modelContextWindow":272000}}}"#,
        );
        assert_eq!(total.context_tokens, None);
        assert_eq!(total.context_window, Some(272_000));

        let last = usage_of(
            r#"{"jsonrpc":"2.0","method":"thread/tokenUsage/updated","params":{"threadId":"t","tokenUsage":{"total":{"inputTokens":2400000,"outputTokens":9000},"last":{"inputTokens":61000,"cachedInputTokens":60000,"outputTokens":800},"modelContextWindow":272000}}}"#,
        );
        assert_eq!(last.context_tokens, Some(61_800));
    }

    #[test]
    fn thread_totals_are_baselines_and_repeated_last_calls_are_not_new_output() {
        let mut parser = CodexStreamParser::new();
        let mut outputs = |thread: &str, total: u64, last: Option<u64>| {
            let line = serde_json::json!({"method":"thread/tokenUsage/updated","params":{
                "threadId":thread, "tokenUsage":{"total":{"outputTokens":total},
                "last":last.map(|n| serde_json::json!({"outputTokens":n}))}
            }});
            parser
                .parse_line(&line.to_string())
                .unwrap()
                .into_iter()
                .find_map(|event| match event {
                    AgentEvent::Usage { usage } => Some(usage.output_tokens),
                    _ => None,
                })
        };
        assert_eq!(outputs("a", 90_000, None), None);
        assert_eq!(outputs("a", 90_040, None), Some(40));
        assert_eq!(outputs("a", 90_040, None), None);
        assert_eq!(outputs("a", 90_080, Some(40)), Some(40));
        assert_eq!(outputs("a", 90_080, Some(40)), None);
        assert_eq!(outputs("b", 120_000, None), None);
    }

    #[test]
    fn codex_restored_total_survives_refreshes_and_is_scoped_to_one_thread() {
        let mut first = CodexStreamParser::new();
        let frame = |id: &str| {
            json!({"method":"thread/tokenUsage/updated","params":{
                "threadId":id, "tokenUsage":{"total":{"inputTokens":25},"last":{"inputTokens":25}}
            }})
            .to_string()
        };
        first.parse_line(&frame("a")).unwrap();
        let mut parser = CodexStreamParser::from_usage_baseline(first.changed_total());
        assert!(parser.resume_handle().is_none());
        parser.parse_line(r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"a","tokenUsage":{"modelContextWindow":100}}}"#).unwrap();
        assert!(parser.parse_line(&frame("a")).unwrap().is_empty());
        assert!(matches!(parser.parse_line(&frame("b")).unwrap().as_slice(),
            [AgentEvent::Usage { usage }] if usage.input_tokens == 25));
    }

    #[test]
    fn parses_codex_exec_jsonl_lifecycle_and_incremental_updates() {
        let mut parser = CodexStreamParser::new();

        let lines = [
            r#"{"type":"thread.started","thread_id":"thr-101"}"#,
            r#"{"type":"turn.started","turn_id":"turn-1","model":"gpt-5.3-codex"}"#,
            r#"{"type":"item.started","item":{"id":"cmd-1","type":"command_execution","command":"cargo fmt --check"}}"#,
            r#"{"type":"item.updated","item":{"id":"cmd-1","type":"command_execution","aggregated_output":"Checking..."}}"#,
            r#"{"type":"item.completed","item":{"id":"cmd-1","type":"command_execution","aggregated_output":"Checking... OK","exit_code":0,"status":"completed"}}"#,
            r#"{"type":"item.updated","item":{"id":"msg-1","type":"agent_message","text":"All "}}"#,
            r#"{"type":"item.completed","item":{"id":"msg-1","type":"agent_message","text":"All formatted."}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":500,"cached_input_tokens":200,"output_tokens":45}}"#,
        ];

        let mut all = Vec::new();
        for line in lines {
            all.extend(parser.parse_line(line).unwrap());
        }

        assert_eq!(parser.thread_id(), Some("thr-101"));
        assert!(matches!(
            &all[0],
            AgentEvent::SessionStateChanged {
                state: SessionLifecycleState::Ready,
                ..
            }
        ));
        assert!(matches!(
            &all[1],
            AgentEvent::TurnStarted {
                turn_id: Some(id),
                resume_handle: Some(handle),
                ..
            } if id == "turn-1" && handle.native_id == "thr-101"
        ));
        assert!(matches!(
            &all[2],
            AgentEvent::ToolCallStarted { call_id, name, .. } if call_id == "cmd-1" && name == "shell"
        ));
        assert!(matches!(
            &all[3],
            AgentEvent::ToolCallDelta {
                call_id,
                output_delta: Some(delta),
                ..
            } if call_id == "cmd-1" && delta == "Checking..."
        ));
        assert!(matches!(
            &all[4],
            AgentEvent::ToolCallFinished {
                call_id,
                is_error: false,
                ..
            } if call_id == "cmd-1"
        ));
        // Incremental text suffix: "All " followed only by "formatted."
        assert_eq!(
            all[5],
            AgentEvent::TextDelta {
                text: "All ".to_owned(),
                block_index: None,
            }
        );
        assert_eq!(
            all[6],
            AgentEvent::TextDelta {
                text: "formatted.".to_owned(),
                block_index: None,
            }
        );
        assert!(matches!(
            &all[7],
            AgentEvent::Usage { usage } if usage.input_tokens == 500 && usage.cache_read_tokens == 200
        ));
        assert!(matches!(
            &all[8],
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            }
        ));
    }

    #[test]
    fn parses_codex_app_server_notifications_and_approval_requests() {
        let mut parser = CodexStreamParser::new();

        let started = r#"{"method":"thread/started","params":{"thread":{"id":"thr-app-7"}}}"#;
        let _ = parser.parse_line(started).unwrap();
        assert_eq!(parser.thread_id(), Some("thr-app-7"));

        let delta =
            r#"{"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"Hi!"}}"#;
        assert_eq!(
            parser.parse_line(delta).unwrap(),
            vec![AgentEvent::TextDelta {
                text: "Hi!".to_owned(),
                block_index: None,
            }]
        );

        // Already-streamed item/completed must not re-emit text.
        let completed = r#"{"method":"item/completed","params":{"item":{"id":"m1","type":"agentMessage","text":"Hi!"}}}"#;
        assert!(parser.parse_line(completed).unwrap().is_empty());

        let approval = r#"{"id":14,"method":"item/commandExecution/requestApproval","params":{"command":"rm -rf target","cwd":"/repo","reason":"Clean build dir"}}"#;
        let evs = parser.parse_line(approval).unwrap();
        assert_eq!(evs.len(), 2);
        assert!(matches!(
            &evs[0],
            AgentEvent::ApprovalRequested {
                request_id,
                kind: ApprovalKind::CommandExecution,
                tool_name: Some(tool),
                summary,
                ..
            } if request_id == "14" && tool == "command" && summary == "rm -rf target\nin /repo\nClean build dir"
        ));

        // Every approval kind of 0.172.0 reaches the card; every other server request does not.
        for (method, kind) in [
            ("item/fileChange/requestApproval", ApprovalKind::FileEdit),
            (
                "item/permissions/requestApproval",
                ApprovalKind::ToolExecution,
            ),
            ("execCommandApproval", ApprovalKind::CommandExecution),
            ("applyPatchApproval", ApprovalKind::FileEdit),
        ] {
            let line = json!({"id": 15, "method": method, "params": {"reason": "why"}}).to_string();
            let evs = parser.parse_line(&line).unwrap();
            assert!(
                matches!(&evs[0], AgentEvent::ApprovalRequested { kind: k, .. } if *k == kind),
                "{method}: {evs:?}"
            );
        }
        for method in [
            "item/tool/requestUserInput",
            "mcpServer/elicitation/request",
            "item/tool/call",
            "account/chatgptAuthTokens/refresh",
            "attestation/generate",
            "some/future/request",
        ] {
            let line = json!({"id": 16, "method": method, "params": {}}).to_string();
            assert!(parser.parse_line(&line).unwrap().is_empty(), "{method}");
        }
        // Ordinary elicitation data is not a tool approval, even with a matching tool name.
        for (mode, kind, properties) in [
            ("url", "mcp_tool_call", json!({})),
            ("form", "browser_auth", json!({})),
            (
                "form",
                "mcp_tool_call",
                json!({"account":{"type":"string"}}),
            ),
        ] {
            let request = json!({"id":17,"method":"mcpServer/elicitation/request","params":{
                "serverName":"other","mode":mode,"requestedSchema":{"type":"object","properties":properties},
                "_meta":{"codex_approval_kind":kind,"tool_name":"momo_sessions"}
            }});
            assert!(parser.parse_line(&request.to_string()).unwrap().is_empty());
        }
    }
}
