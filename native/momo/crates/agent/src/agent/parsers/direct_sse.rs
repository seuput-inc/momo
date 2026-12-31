//! Pure-Rust incremental SSE framer and parser for Direct LLM API streaming.
//!
//! Normalizes Server-Sent Events from:
//! - **Anthropic Messages API** (`/v1/messages`)
//! - **OpenAI Responses API** (`/v1/responses`)
//! - **OpenAI Chat Completions SSE** (used by OpenRouter and OpenAI-compatible gateways)

use std::collections::HashMap;

use serde_json::{Map, Value};

use super::{
    map_anthropic_stop_reason, non_empty_str, parse_anthropic_usage, value_as_u32, value_as_u64,
};
use crate::agent::types::{
    AgentError, AgentEvent, DirectApiProvider, ResumeHandle, TokenUsage, TurnFinishReason,
    UsageScope,
};

/// One decoded Server-Sent Event frame (dispatched on a blank line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub event: Option<String>,
    pub data: String,
    pub id: Option<String>,
}

/// Incremental W3C SSE byte-stream decoder safe across arbitrary chunk and UTF-8 splits.
#[derive(Debug, Default)]
pub struct SseFrameDecoder {
    line_buf: Vec<u8>,
    event: Option<String>,
    data_lines: Vec<String>,
    id: Option<String>,
}

impl SseFrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds arbitrary bytes from an HTTP chunk and returns every completed [`SseFrame`].
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Result<Vec<SseFrame>, AgentError> {
        let mut frames = Vec::new();
        for &byte in chunk {
            if byte == b'\n' {
                if self.line_buf.last() == Some(&b'\r') {
                    self.line_buf.pop();
                }
                let raw = std::mem::take(&mut self.line_buf);
                let line = String::from_utf8(raw).map_err(|error| AgentError::Protocol {
                    message: format!("invalid UTF-8 in SSE stream: {error}"),
                })?;
                if let Some(frame) = self.process_line(&line) {
                    frames.push(frame);
                }
            } else {
                self.line_buf.push(byte);
            }
        }
        Ok(frames)
    }

    pub fn push_str(&mut self, chunk: &str) -> Result<Vec<SseFrame>, AgentError> {
        self.push_bytes(chunk.as_bytes())
    }

    /// Flushes any trailing unterminated line and pending event data at EOF.
    pub fn finish(&mut self) -> Result<Vec<SseFrame>, AgentError> {
        let mut frames = Vec::new();
        if !self.line_buf.is_empty() {
            if self.line_buf.last() == Some(&b'\r') {
                self.line_buf.pop();
            }
            let raw = std::mem::take(&mut self.line_buf);
            let line = String::from_utf8(raw).map_err(|error| AgentError::Protocol {
                message: format!("invalid UTF-8 at SSE EOF: {error}"),
            })?;
            if let Some(frame) = self.process_line(&line) {
                frames.push(frame);
            }
        }
        if let Some(frame) = self.flush_frame() {
            frames.push(frame);
        }
        Ok(frames)
    }

    fn process_line(&mut self, line: &str) -> Option<SseFrame> {
        if line.is_empty() {
            return self.flush_frame();
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, raw_value) = match line.split_once(':') {
            Some((field, rest)) => (field, rest.strip_prefix(' ').unwrap_or(rest)),
            None => (line, ""),
        };
        match field {
            "event" => self.event = Some(raw_value.to_owned()),
            "data" => self.data_lines.push(raw_value.to_owned()),
            "id" if !raw_value.contains('\0') => self.id = Some(raw_value.to_owned()),
            _ => {}
        }
        None
    }

    fn flush_frame(&mut self) -> Option<SseFrame> {
        let event = self.event.take();
        if self.data_lines.is_empty() {
            return None;
        }
        let data = std::mem::take(&mut self.data_lines).join("\n");
        Some(SseFrame {
            event,
            data,
            id: self.id.clone(),
        })
    }
}

/// Stateful streaming parser converting Direct LLM API SSE bytes into [`AgentEvent`].
#[derive(Debug)]
pub struct DirectSseParser {
    provider: DirectApiProvider,
    decoder: SseFrameDecoder,
    turn_id: Option<String>,
    turn_started: bool,
    turn_finished: bool,
    stop_reason: Option<TurnFinishReason>,
    pending_usage: TokenUsage,
    /// The response's usage as far as Gemini (`usageMetadata` on every chunk) or a Chat Completions gateway (`usage`
    /// on every chunk, or once at the end) has reported it: each report is the response's running total, so only
    /// the last is passed on, once, when the response ends ([`Self::flush_held_usage`]).
    held_usage: Option<TokenUsage>,
    anthropic_tools: HashMap<u32, String>,
    openai_item_calls: HashMap<String, String>,
    chat_tool_calls: HashMap<u32, String>,
    chat_block_indices: HashMap<(u32, bool), u32>,
    next_chat_block_index: u32,
    saw_tool_call: bool,
    /// The model declined and said so in words of its own field.
    refused: bool,
    /// A chat or Gemini reply named why it ended. That is its end where no `[DONE]` follows.
    named_end: bool,
}

impl DirectSseParser {
    pub fn new(provider: DirectApiProvider) -> Self {
        Self {
            provider,
            decoder: SseFrameDecoder::new(),
            turn_id: None,
            turn_started: false,
            turn_finished: false,
            stop_reason: None,
            pending_usage: TokenUsage::default(),
            held_usage: None,
            anthropic_tools: HashMap::new(),
            openai_item_calls: HashMap::new(),
            chat_tool_calls: HashMap::new(),
            chat_block_indices: HashMap::new(),
            next_chat_block_index: 0,
            saw_tool_call: false,
            refused: false,
            named_end: false,
        }
    }

    fn alloc_chat_block_index(&mut self, choice_idx: u32, is_thinking: bool) -> u32 {
        *self
            .chat_block_indices
            .entry((choice_idx, is_thinking))
            .or_insert_with(|| {
                let idx = self.next_chat_block_index;
                self.next_chat_block_index += 1;
                idx
            })
    }

    pub fn provider(&self) -> DirectApiProvider {
        self.provider
    }

    /// Transient provider response ID observed on this stream (e.g. `msg_...`, `resp_...`,
    /// `chatcmpl-...`). Never a persistent session/journal resume handle.
    pub fn response_id(&self) -> Option<&str> {
        self.turn_id.as_deref()
    }

    /// Direct API SSE streams only carry transient per-response IDs (`msg_...`, `resp_...`),
    /// never a persistent journal handle ID. Callers must preserve the persistent journal
    /// [`ResumeHandle`] owned by [`crate::agent::DirectApiAdapter`] instead.
    pub fn resume_handle(&self) -> Option<ResumeHandle> {
        None
    }

    pub fn feed_bytes(&mut self, chunk: &[u8]) -> Result<Vec<AgentEvent>, AgentError> {
        let frames = self.decoder.push_bytes(chunk)?;
        self.parse_frames(&frames)
    }

    pub fn feed_str(&mut self, chunk: &str) -> Result<Vec<AgentEvent>, AgentError> {
        let frames = self.decoder.push_str(chunk)?;
        self.parse_frames(&frames)
    }

    pub fn finish(&mut self) -> Result<Vec<AgentEvent>, AgentError> {
        let frames = self.decoder.finish()?;
        let mut events = self.parse_frames(&frames)?;
        self.flush_held_usage(&mut events);
        if self.named_end && !self.turn_finished {
            self.end_turn(TurnFinishReason::Completed, &mut events);
        }
        Ok(events)
    }

    /// Ends the turn with the reason the stream gave, or `fallback`. A refusal is no completed answer, as Anthropic's
    /// `refusal` is none.
    fn end_turn(&mut self, fallback: TurnFinishReason, events: &mut Vec<AgentEvent>) {
        self.turn_finished = true;
        let reason = if self.refused {
            TurnFinishReason::Error
        } else {
            self.stop_reason.unwrap_or(fallback)
        };
        events.push(AgentEvent::TurnFinished {
            turn_id: self.turn_id.clone(),
            reason,
            resume_handle: self.resume_handle().map(Box::new),
        });
    }

    /// A refusal's words, which are all the answer there is.
    fn refuse(&mut self, words: &str, block_index: Option<u32>, events: &mut Vec<AgentEvent>) {
        self.refused = true;
        events.push(AgentEvent::TextDelta {
            text: words.to_owned(),
            block_index,
        });
    }

    /// The count the response has given so far and no event has passed on yet.
    pub fn take_held_usage(&mut self) -> Option<TokenUsage> {
        self.held_usage.take().filter(|usage| !usage.is_empty())
    }

    /// Passes on the response's held usage once (see [`Self::held_usage`]).
    fn flush_held_usage(&mut self, events: &mut Vec<AgentEvent>) {
        if let Some(usage) = self.take_held_usage() {
            events.push(AgentEvent::Usage { usage });
        }
    }

    pub fn feed_frame(&mut self, frame: &SseFrame) -> Result<Vec<AgentEvent>, AgentError> {
        let data = frame.data.trim();
        if data.is_empty() {
            return Ok(Vec::new());
        }
        if data == "[DONE]" {
            let mut events = Vec::new();
            self.flush_held_usage(&mut events);
            if !self.turn_finished && self.turn_started {
                self.end_turn(TurnFinishReason::Completed, &mut events);
            }
            return Ok(events);
        }

        let value: Value = serde_json::from_str(data)?;
        let Some(obj) = value.as_object() else {
            return Err(AgentError::Protocol {
                message: "expected JSON object in SSE data payload".to_owned(),
            });
        };

        let mut events = Vec::new();
        // A rejection may be the only frame, with neither a start nor a terminal event.
        // Finish it here so a trailing [DONE] or EOF cannot turn it into a successful reply.
        let ty = non_empty_str(obj, "type").or(frame.event.as_deref());
        let error = value
            .pointer("/response/error")
            .or_else(|| obj.get("error"))
            .filter(|e| !e.is_null());
        if matches!(ty, Some("response.failed" | "error")) || error.is_some() {
            let (code, message) = super::error_fields(error);
            let code = code.or_else(|| non_empty_str(obj, "code"));
            let (fallback, why) = match self.provider {
                DirectApiProvider::Anthropic => ("anthropic_error", "Anthropic SSE error"),
                DirectApiProvider::OpenAi => ("openai_error", "OpenAI SSE error"),
                _ => ("api_error", "OpenAI-compatible API error"),
            };
            let message = message
                .or_else(|| non_empty_str(obj, "message"))
                .or(code)
                .unwrap_or(why);
            let code = code.unwrap_or(fallback);
            events.push(AgentEvent::Error {
                code: code.to_owned(),
                message: message.to_owned(),
                retryable: matches!(
                    code,
                    "rate_limit_exceeded"
                        | "server_error"
                        | "overloaded_error"
                        | "rate_limit_error"
                ),
            });
            if !self.turn_finished {
                self.turn_finished = true;
                self.flush_held_usage(&mut events);
                events.push(AgentEvent::TurnFinished {
                    turn_id: self.turn_id.clone(),
                    reason: TurnFinishReason::Error,
                    resume_handle: None,
                });
            }
            return Ok(events);
        }
        match self.provider {
            DirectApiProvider::Anthropic => {
                self.handle_anthropic(frame.event.as_deref(), obj, &mut events);
            }
            DirectApiProvider::OpenAi => {
                if obj.contains_key("choices") {
                    self.handle_chat_completions(obj, &mut events);
                } else {
                    self.handle_openai_responses(frame.event.as_deref(), obj, &mut events);
                }
            }
            DirectApiProvider::Google => {
                if obj.contains_key("candidates") {
                    self.handle_google_candidates(obj, &mut events);
                } else {
                    self.handle_chat_completions(obj, &mut events);
                }
            }
            DirectApiProvider::OpenRouter | DirectApiProvider::OpenAiCompatible => {
                let ev_type = non_empty_str(obj, "type").or(frame.event.as_deref());
                if ev_type.is_some_and(|ty| ty.starts_with("response.")) {
                    self.handle_openai_responses(frame.event.as_deref(), obj, &mut events);
                } else {
                    self.handle_chat_completions(obj, &mut events);
                }
            }
        }
        Ok(events)
    }

    fn parse_frames(&mut self, frames: &[SseFrame]) -> Result<Vec<AgentEvent>, AgentError> {
        let mut events = Vec::new();
        for frame in frames {
            events.extend(self.feed_frame(frame)?);
        }
        Ok(events)
    }

    fn handle_google_candidates(&mut self, obj: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        if !self.turn_started {
            self.turn_started = true;
            self.turn_finished = false;
            let model = non_empty_str(obj, "modelVersion").map(str::to_owned);
            events.push(AgentEvent::TurnStarted {
                turn_id: self.turn_id.clone(),
                model,
                resume_handle: self.resume_handle().map(Box::new),
            });
        }
        if let Some(candidates) = obj.get("candidates").and_then(Value::as_array) {
            for candidate in candidates {
                let Some(cand_obj) = candidate.as_object() else {
                    continue;
                };
                if let Some(parts) = cand_obj
                    .get("content")
                    .and_then(Value::as_object)
                    .and_then(|c| c.get("parts"))
                    .and_then(Value::as_array)
                {
                    for part in parts {
                        if let Some(text) = part.as_object().and_then(|p| non_empty_str(p, "text"))
                        {
                            let is_thought = part
                                .as_object()
                                .and_then(|p| p.get("thought"))
                                .and_then(Value::as_bool)
                                == Some(true);
                            if is_thought {
                                events.push(AgentEvent::ThinkingDelta {
                                    text: text.to_owned(),
                                    block_index: Some(0),
                                });
                            } else {
                                events.push(AgentEvent::TextDelta {
                                    text: text.to_owned(),
                                    block_index: Some(0),
                                });
                            }
                        }
                    }
                }
                if let Some(reason) = non_empty_str(cand_obj, "finishReason") {
                    self.stop_reason = Some(match reason {
                        "MAX_TOKENS" => TurnFinishReason::MaxTokens,
                        "STOP" => TurnFinishReason::Completed,
                        _ => TurnFinishReason::Unknown,
                    });
                    self.named_end = true;
                }
            }
        }
        if let Some(usage_obj) = obj.get("usageMetadata").and_then(Value::as_object) {
            let input_tokens = value_as_u64(usage_obj.get("promptTokenCount"));
            let output_tokens = value_as_u64(usage_obj.get("candidatesTokenCount"));
            let cache_read_tokens = value_as_u64(usage_obj.get("cachedContentTokenCount"));
            let ctx = input_tokens
                .max(cache_read_tokens)
                .saturating_add(output_tokens);
            let usage = TokenUsage {
                scope: Some(UsageScope::Request),
                model: None,
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens: 0,
                reasoning_tokens: value_as_u64(usage_obj.get("thoughtsTokenCount")),
                cost_usd: None,
                context_tokens: (ctx > 0).then_some(ctx),
                input_breakdown: None,
                context_estimated: false,
                compact_at: None,
                context_window: None,
            };
            if !usage.is_empty() {
                self.held_usage = Some(usage);
            }
        }
    }

    fn handle_anthropic(
        &mut self,
        sse_event: Option<&str>,
        obj: &Map<String, Value>,
        events: &mut Vec<AgentEvent>,
    ) {
        let ev_type = non_empty_str(obj, "type").or(sse_event);
        match ev_type {
            Some("message_start") => {
                let message = obj.get("message").and_then(Value::as_object);
                let msg_id = message
                    .and_then(|msg| non_empty_str(msg, "id"))
                    .map(str::to_owned);
                let model = message
                    .and_then(|msg| non_empty_str(msg, "model"))
                    .map(str::to_owned);
                self.turn_id = msg_id.clone();
                self.turn_started = true;
                self.turn_finished = false;
                if let Some(usage_obj) = message
                    .and_then(|msg| msg.get("usage"))
                    .and_then(Value::as_object)
                {
                    self.pending_usage = parse_anthropic_usage(usage_obj);
                    // The prompt is billed even if the reply is cut off before `message_delta` settles its count.
                    self.held_usage = Some(self.pending_usage.clone());
                }
                events.push(AgentEvent::TurnStarted {
                    turn_id: msg_id,
                    model,
                    resume_handle: self.resume_handle().map(Box::new),
                });
            }
            Some("content_block_start") => {
                let index = value_as_u32(obj.get("index"));
                let Some(block) = obj.get("content_block").and_then(Value::as_object) else {
                    return;
                };
                if non_empty_str(block, "type") == Some("tool_use")
                    && let (Some(id), Some(name)) =
                        (non_empty_str(block, "id"), non_empty_str(block, "name"))
                {
                    let call_id = id.to_owned();
                    if let Some(idx) = index {
                        self.anthropic_tools.insert(idx, call_id.clone());
                    }
                    self.saw_tool_call = true;
                    events.push(AgentEvent::ToolCallStarted {
                        call_id,
                        name: name.to_owned(),
                        arguments: None,
                    });
                }
            }
            Some("content_block_delta") => {
                let index = value_as_u32(obj.get("index"));
                let Some(delta) = obj.get("delta").and_then(Value::as_object) else {
                    return;
                };
                match non_empty_str(delta, "type") {
                    Some("text_delta") => {
                        if let Some(text) = non_empty_str(delta, "text") {
                            events.push(AgentEvent::TextDelta {
                                text: text.to_owned(),
                                block_index: index,
                            });
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(thinking) = non_empty_str(delta, "thinking") {
                            events.push(AgentEvent::ThinkingDelta {
                                text: thinking.to_owned(),
                                block_index: index,
                            });
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(partial) = non_empty_str(delta, "partial_json") {
                            let call_id = index
                                .and_then(|idx| self.anthropic_tools.get(&idx).cloned())
                                .unwrap_or_else(|| format!("block-{}", index.unwrap_or_default()));
                            events.push(AgentEvent::ToolCallDelta {
                                call_id,
                                arguments_delta: Some(partial.to_owned()),
                                output_delta: None,
                            });
                        }
                    }
                    _ => {}
                }
            }
            Some("content_block_stop") => {
                if let Some(index) = value_as_u32(obj.get("index")) {
                    self.anthropic_tools.remove(&index);
                }
            }
            Some("message_delta") => {
                if let Some(delta) = obj.get("delta").and_then(Value::as_object)
                    && let Some(reason) = non_empty_str(delta, "stop_reason")
                {
                    self.stop_reason = Some(map_anthropic_stop_reason(Some(reason)));
                }
                if let Some(usage_obj) = obj.get("usage").and_then(Value::as_object) {
                    let delta_usage = parse_anthropic_usage(usage_obj);
                    if delta_usage.input_tokens > 0 {
                        self.pending_usage.input_tokens = delta_usage.input_tokens;
                    }
                    if delta_usage.output_tokens > 0 {
                        self.pending_usage.output_tokens = delta_usage.output_tokens;
                    }
                    if delta_usage.cache_read_tokens > 0 {
                        self.pending_usage.cache_read_tokens = delta_usage.cache_read_tokens;
                    }
                    if delta_usage.cache_write_tokens > 0 {
                        self.pending_usage.cache_write_tokens = delta_usage.cache_write_tokens;
                    }
                    let ctx = self
                        .pending_usage
                        .input_tokens
                        .saturating_add(self.pending_usage.cache_read_tokens)
                        .saturating_add(self.pending_usage.cache_write_tokens)
                        .saturating_add(self.pending_usage.output_tokens);
                    if ctx > 0 {
                        self.pending_usage.context_tokens = Some(ctx);
                    }
                    if !self.pending_usage.is_empty() {
                        self.held_usage = None;
                        events.push(AgentEvent::Usage {
                            usage: self.pending_usage.clone(),
                        });
                    }
                }
            }
            Some("message_stop") if !self.turn_finished => {
                self.turn_finished = true;
                let fallback = if self.saw_tool_call {
                    TurnFinishReason::ToolUse
                } else {
                    TurnFinishReason::Completed
                };
                events.push(AgentEvent::TurnFinished {
                    turn_id: self.turn_id.clone(),
                    reason: self.stop_reason.unwrap_or(fallback),
                    resume_handle: self.resume_handle().map(Box::new),
                });
            }
            _ => {}
        }
    }

    fn handle_openai_responses(
        &mut self,
        sse_event: Option<&str>,
        obj: &Map<String, Value>,
        events: &mut Vec<AgentEvent>,
    ) {
        let ev_type = non_empty_str(obj, "type").or(sse_event);
        match ev_type {
            Some("response.created") => {
                let resp = obj.get("response").and_then(Value::as_object);
                let id = resp
                    .and_then(|map| non_empty_str(map, "id"))
                    .map(str::to_owned);
                let model = resp
                    .and_then(|map| non_empty_str(map, "model"))
                    .map(str::to_owned);
                self.turn_id = id.clone();
                self.turn_started = true;
                self.turn_finished = false;
                events.push(AgentEvent::TurnStarted {
                    turn_id: id,
                    model,
                    resume_handle: self.resume_handle().map(Box::new),
                });
            }
            Some("response.output_item.added") => {
                let Some(item) = obj.get("item").and_then(Value::as_object) else {
                    return;
                };
                if matches!(
                    non_empty_str(item, "type"),
                    Some("function_call" | "mcp_call" | "custom_tool_call")
                ) {
                    let call_id = non_empty_str(item, "call_id")
                        .or_else(|| non_empty_str(item, "id"))
                        .unwrap_or("fn-call")
                        .to_owned();
                    let name = non_empty_str(item, "name")
                        .unwrap_or("function_call")
                        .to_owned();
                    if let Some(item_id) = non_empty_str(item, "id") {
                        self.openai_item_calls
                            .insert(item_id.to_owned(), call_id.clone());
                    }
                    self.saw_tool_call = true;
                    events.push(AgentEvent::ToolCallStarted {
                        call_id,
                        name,
                        arguments: None,
                    });
                }
            }
            Some("response.output_text.delta") => {
                if let Some(delta) = non_empty_str(obj, "delta") {
                    events.push(AgentEvent::TextDelta {
                        text: delta.to_owned(),
                        block_index: value_as_u32(obj.get("output_index")),
                    });
                }
            }
            Some("response.refusal.delta") => {
                if let Some(delta) = non_empty_str(obj, "delta") {
                    self.refuse(delta, value_as_u32(obj.get("output_index")), events);
                }
            }
            Some("response.reasoning_text.delta" | "response.reasoning_summary_text.delta") => {
                if let Some(delta) = non_empty_str(obj, "delta") {
                    events.push(AgentEvent::ThinkingDelta {
                        text: delta.to_owned(),
                        block_index: value_as_u32(obj.get("output_index")),
                    });
                }
            }
            Some("response.function_call_arguments.delta") => {
                if let Some(delta) = non_empty_str(obj, "delta") {
                    let item_id = non_empty_str(obj, "item_id").unwrap_or("fn-call");
                    let call_id = self
                        .openai_item_calls
                        .get(item_id)
                        .cloned()
                        .unwrap_or_else(|| item_id.to_owned());
                    events.push(AgentEvent::ToolCallDelta {
                        call_id,
                        arguments_delta: Some(delta.to_owned()),
                        output_delta: None,
                    });
                }
            }
            Some("response.completed") => {
                let resp = obj.get("response").and_then(Value::as_object);
                if let Some(usage_obj) = resp
                    .and_then(|map| map.get("usage"))
                    .and_then(Value::as_object)
                {
                    let usage = parse_openai_usage(usage_obj);
                    if !usage.is_empty() {
                        events.push(AgentEvent::Usage { usage });
                    }
                }
                if !self.turn_finished {
                    let reason = if self.saw_tool_call {
                        TurnFinishReason::ToolUse
                    } else {
                        TurnFinishReason::Completed
                    };
                    self.end_turn(reason, events);
                }
            }
            Some("response.incomplete") => {
                let resp = obj.get("response").and_then(Value::as_object);
                if let Some(usage_obj) = resp
                    .and_then(|map| map.get("usage"))
                    .and_then(Value::as_object)
                {
                    let usage = parse_openai_usage(usage_obj);
                    if !usage.is_empty() {
                        events.push(AgentEvent::Usage { usage });
                    }
                }
                let reason = match resp
                    .and_then(|map| map.get("incomplete_details"))
                    .and_then(Value::as_object)
                    .and_then(|details| non_empty_str(details, "reason"))
                {
                    Some("max_output_tokens") => TurnFinishReason::MaxTokens,
                    _ => TurnFinishReason::Interrupted,
                };
                if !self.turn_finished {
                    self.turn_finished = true;
                    events.push(AgentEvent::TurnFinished {
                        turn_id: self.turn_id.clone(),
                        reason,
                        resume_handle: self.resume_handle().map(Box::new),
                    });
                }
            }
            _ => {}
        }
    }

    fn handle_chat_completions(&mut self, obj: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        if !self.turn_started {
            self.turn_started = true;
            self.turn_id = non_empty_str(obj, "id").map(str::to_owned);
            let model = non_empty_str(obj, "model").map(str::to_owned);
            events.push(AgentEvent::TurnStarted {
                turn_id: self.turn_id.clone(),
                model,
                resume_handle: self.resume_handle().map(Box::new),
            });
        }

        if let Some(choices) = obj.get("choices").and_then(Value::as_array) {
            for choice in choices {
                let Some(choice_obj) = choice.as_object() else {
                    continue;
                };
                let choice_idx = value_as_u32(choice_obj.get("index")).unwrap_or(0);
                if let Some(delta) = choice_obj.get("delta").and_then(Value::as_object) {
                    if let Some(reasoning) = non_empty_str(delta, "reasoning_content")
                        .or_else(|| non_empty_str(delta, "reasoning"))
                    {
                        let block_idx = self.alloc_chat_block_index(choice_idx, true);
                        events.push(AgentEvent::ThinkingDelta {
                            text: reasoning.to_owned(),
                            block_index: Some(block_idx),
                        });
                    }
                    if let Some(content) = non_empty_str(delta, "content") {
                        let block_idx = self.alloc_chat_block_index(choice_idx, false);
                        events.push(AgentEvent::TextDelta {
                            text: content.to_owned(),
                            block_index: Some(block_idx),
                        });
                    }
                    if let Some(words) = non_empty_str(delta, "refusal") {
                        let block_idx = self.alloc_chat_block_index(choice_idx, false);
                        self.refuse(words, Some(block_idx), events);
                    }
                    if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
                        for tc in tool_calls {
                            let Some(tc_obj) = tc.as_object() else {
                                continue;
                            };
                            let tc_idx = value_as_u32(tc_obj.get("index")).unwrap_or(0);
                            let func = tc_obj.get("function").and_then(Value::as_object);
                            let call_id = if let Some(id) = non_empty_str(tc_obj, "id") {
                                let name = func
                                    .and_then(|f| non_empty_str(f, "name"))
                                    .unwrap_or("tool")
                                    .to_owned();
                                self.chat_tool_calls.insert(tc_idx, id.to_owned());
                                self.saw_tool_call = true;
                                events.push(AgentEvent::ToolCallStarted {
                                    call_id: id.to_owned(),
                                    name,
                                    arguments: None,
                                });
                                id.to_owned()
                            } else if let Some(existing_id) = self.chat_tool_calls.get(&tc_idx) {
                                existing_id.clone()
                            } else {
                                format!("tool-{tc_idx}")
                            };
                            if let Some(args_delta) =
                                func.and_then(|f| non_empty_str(f, "arguments"))
                            {
                                events.push(AgentEvent::ToolCallDelta {
                                    call_id,
                                    arguments_delta: Some(args_delta.to_owned()),
                                    output_delta: None,
                                });
                            }
                        }
                    }
                }
                if let Some(finish) = non_empty_str(choice_obj, "finish_reason") {
                    if finish == "content_filter" && self.stop_reason.is_none() {
                        // The provider ends the reply itself and says nothing more: the turn fails with this reason.
                        events.push(AgentEvent::Error {
                            code: "direct_api_content_filter".to_owned(),
                            message: "The provider's content filter stopped the reply.".to_owned(),
                            retryable: false,
                        });
                    }
                    let reason = match finish {
                        "stop" => TurnFinishReason::Completed,
                        "length" => TurnFinishReason::MaxTokens,
                        "tool_calls" | "function_call" => TurnFinishReason::ToolUse,
                        "content_filter" => TurnFinishReason::Error,
                        _ => TurnFinishReason::Unknown,
                    };
                    self.stop_reason = Some(reason);
                    self.named_end = true;
                }
            }
        }

        if let Some(usage_obj) = obj.get("usage").and_then(Value::as_object) {
            let usage = parse_openai_usage(usage_obj);
            if !usage.is_empty() {
                self.held_usage = Some(usage);
            }
        }
    }
}

fn parse_openai_usage(usage: &Map<String, Value>) -> TokenUsage {
    let input_tokens = value_as_u64(
        usage
            .get("input_tokens")
            .or_else(|| usage.get("prompt_tokens")),
    );
    let output_tokens = value_as_u64(
        usage
            .get("output_tokens")
            .or_else(|| usage.get("completion_tokens")),
    );
    let cache_read_tokens = value_as_u64(
        usage
            .get("input_tokens_details")
            .or_else(|| usage.get("prompt_tokens_details"))
            .and_then(Value::as_object)
            .and_then(|details| details.get("cached_tokens")),
    );
    let reasoning_tokens = value_as_u64(
        usage
            .get("output_tokens_details")
            .or_else(|| usage.get("completion_tokens_details"))
            .and_then(Value::as_object)
            .and_then(|details| details.get("reasoning_tokens")),
    );
    let cost_usd = usage.get("cost").and_then(Value::as_f64);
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
        cost_usd,
        context_tokens: (ctx > 0).then_some(ctx),
        input_breakdown: None,
        context_estimated: false,
        compact_at: None,
        context_window: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credit_rejection_alone_ends_the_request_as_failed_even_with_a_done_sentinel() {
        for provider in [
            DirectApiProvider::OpenAi,
            DirectApiProvider::Anthropic,
            DirectApiProvider::OpenRouter,
            DirectApiProvider::Google,
            DirectApiProvider::OpenAiCompatible,
        ] {
            let mut parser = DirectSseParser::new(provider);
            let events = parser
                .feed_str(concat!(
                    r#"data: {"error":{"type":"insufficient_quota","message":""}}"#,
                    "\n\ndata: [DONE]\n\n",
                ))
                .unwrap();
            assert!(
                matches!(events.as_slice(), [
                AgentEvent::Error { code, message, .. },
                AgentEvent::TurnFinished { reason: TurnFinishReason::Error, .. }
            ] if code == "insufficient_quota" && message == code),
                "{provider:?}: {events:?}"
            );
        }
    }

    fn usages_of(provider: DirectApiProvider, stream: &str) -> Vec<TokenUsage> {
        let mut parser = DirectSseParser::new(provider);
        let mut events = parser.feed_str(stream).unwrap();
        events.extend(parser.finish().unwrap());
        events
            .into_iter()
            .filter_map(|event| match event {
                AgentEvent::Usage { usage } => Some(usage),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_provider_reports_one_usage_per_request_with_cached_tokens_counted_once() {
        // #250: Gemini puts its running `usageMetadata` on every chunk; each was passed on, so the request's prompt
        // was counted once per chunk in the session's tokens.
        let gemini = usages_of(
            DirectApiProvider::Google,
            concat!(
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"He\"}]}}],\"usageMetadata\":{\"promptTokenCount\":9000,\"cachedContentTokenCount\":8000,\"totalTokenCount\":9000}}\n\n",
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"llo\"}]}}],\"usageMetadata\":{\"promptTokenCount\":9000,\"cachedContentTokenCount\":8000,\"candidatesTokenCount\":3}}\n\n",
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"!\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":9000,\"cachedContentTokenCount\":8000,\"candidatesTokenCount\":5,\"thoughtsTokenCount\":40}}\n\n",
            ),
        );
        assert_eq!(gemini.len(), 1, "{gemini:?}");
        assert_eq!(gemini[0].input_tokens, 9_000);
        assert_eq!(gemini[0].cache_read_tokens, 8_000);
        assert_eq!(gemini[0].reasoning_tokens, 40);
        // `promptTokenCount` already holds the cached tokens.
        assert_eq!(gemini[0].context_tokens, Some(9_005));

        // A Chat Completions gateway that repeats its running usage on every chunk (OpenRouter, OpenAI-compatible).
        let chat = concat!(
            "data: {\"id\":\"c1\",\"model\":\"x\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hi\"}}],\"usage\":{\"prompt_tokens\":7000,\"completion_tokens\":1,\"prompt_tokens_details\":{\"cached_tokens\":6000}}}\n\n",
            "data: {\"id\":\"c1\",\"model\":\"x\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":7000,\"completion_tokens\":12,\"prompt_tokens_details\":{\"cached_tokens\":6000}}}\n\n",
            "data: [DONE]\n\n",
        );
        for provider in [
            DirectApiProvider::OpenRouter,
            DirectApiProvider::OpenAiCompatible,
            DirectApiProvider::OpenAi,
        ] {
            let usages = usages_of(provider, chat);
            assert_eq!(usages.len(), 1, "{provider:?}: {usages:?}");
            assert_eq!(usages[0].output_tokens, 12);
            // `prompt_tokens` already holds the cached tokens: never 7000 + 6000.
            assert_eq!(usages[0].context_tokens, Some(7_012), "{provider:?}");
        }
        // The usage comes before the turn ends, so a round's collector has it.
        let mut parser = DirectSseParser::new(DirectApiProvider::OpenRouter);
        let events = parser.feed_str(chat).unwrap();
        let usage_at = events
            .iter()
            .position(|e| matches!(e, AgentEvent::Usage { .. }))
            .unwrap();
        let finish_at = events
            .iter()
            .position(|e| matches!(e, AgentEvent::TurnFinished { .. }))
            .unwrap();
        assert!(usage_at < finish_at);

        // OpenAI Responses: `input_tokens` holds `cached_tokens`, `output_tokens` holds the reasoning.
        let responses = usages_of(
            DirectApiProvider::OpenAi,
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r\",\"usage\":{\"input_tokens\":5000,\"input_tokens_details\":{\"cached_tokens\":4000},\"output_tokens\":300,\"output_tokens_details\":{\"reasoning_tokens\":200}}}}\n\n",
        );
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].context_tokens, Some(5_300));

        // Anthropic: the prompt is `input + cache_creation + cache_read`, said once at `message_delta`.
        let anthropic = usages_of(
            DirectApiProvider::Anthropic,
            concat!(
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"usage\":{\"input_tokens\":20,\"cache_creation_input_tokens\":1000,\"cache_read_input_tokens\":9000,\"output_tokens\":1}}}\n\n",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":20,\"cache_creation_input_tokens\":1000,\"cache_read_input_tokens\":9000,\"output_tokens\":70}}\n\n",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
            ),
        );
        assert_eq!(anthropic.len(), 1);
        assert_eq!(anthropic[0].input_tokens, 20);
        assert_eq!(anthropic[0].context_tokens, Some(10_090));
    }

    #[test]
    fn parses_anthropic_messages_sse_across_arbitrary_chunk_splits() {
        let stream = concat!(
            "event: message_start\r\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_a1\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":80,\"cache_read_input_tokens\":20}}}\r\n\r\n",
            ": keep-alive comment\r\n",
            "event: content_block_delta\r\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Plan...\"}}\r\n\r\n",
            "event: content_block_delta\r\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello!\"}}\r\n\r\n",
            "event: content_block_start\r\n",
            "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"read\"}}\r\n\r\n",
            "event: content_block_delta\r\n",
            "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"p\\\":1}\"}}\r\n\r\n",
            "event: message_delta\r\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":33}}\r\n\r\n",
            "event: message_stop\r\n",
            "data: {\"type\":\"message_stop\"}\r\n\r\n",
        );

        let mut parser = DirectSseParser::new(DirectApiProvider::Anthropic);
        let mut events = Vec::new();
        // Feed 17 bytes at a time to exercise mid-line and mid-frame chunk boundaries.
        for chunk in stream.as_bytes().chunks(17) {
            events.extend(parser.feed_bytes(chunk).unwrap());
        }
        events.extend(parser.finish().unwrap());

        assert!(matches!(
            &events[0],
            AgentEvent::TurnStarted { turn_id: Some(id), .. } if id == "msg_a1"
        ));
        assert_eq!(
            events[1],
            AgentEvent::ThinkingDelta {
                text: "Plan...".to_owned(),
                block_index: Some(0),
            }
        );
        assert_eq!(
            events[2],
            AgentEvent::TextDelta {
                text: "Hello!".to_owned(),
                block_index: Some(1),
            }
        );
        assert_eq!(
            events[3],
            AgentEvent::ToolCallStarted {
                call_id: "tu_1".to_owned(),
                name: "read".to_owned(),
                arguments: None,
            }
        );
        assert_eq!(
            events[4],
            AgentEvent::ToolCallDelta {
                call_id: "tu_1".to_owned(),
                arguments_delta: Some("{\"p\":1}".to_owned()),
                output_delta: None,
            }
        );
        assert_eq!(
            events[5],
            AgentEvent::Usage {
                usage: TokenUsage {
                    scope: Some(UsageScope::Request),
                    model: None,
                    input_tokens: 80,
                    output_tokens: 33,
                    cache_read_tokens: 20,
                    cache_write_tokens: 0,
                    reasoning_tokens: 0,
                    cost_usd: None,
                    context_tokens: Some(133),
                    input_breakdown: None,
                    context_estimated: false,
                    compact_at: None,
                    context_window: None,
                },
            }
        );
        assert!(matches!(
            &events[6],
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::ToolUse,
                resume_handle: None,
                ..
            }
        ));
        assert_eq!(parser.response_id(), Some("msg_a1"));
        assert!(parser.resume_handle().is_none());
    }

    #[test]
    fn parses_openai_responses_sse_text_reasoning_tool_and_usage() {
        let stream = concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_9\",\"model\":\"gpt-5.4\"}}\n\n",
            "event: response.reasoning_summary_text.delta\n",
            "data: {\"type\":\"response.reasoning_summary_text.delta\",\"output_index\":0,\"delta\":\"Thinking\"}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":1,\"delta\":\"Done\"}\n\n",
            "event: response.output_item.added\n",
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"id\":\"item_fc\",\"call_id\":\"call_77\",\"type\":\"function_call\",\"name\":\"run_cmd\"}}\n\n",
            "event: response.function_call_arguments.delta\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"item_fc\",\"delta\":\"{\\\"cmd\\\":\\\"ls\\\"}\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_9\",\"usage\":{\"input_tokens\":210,\"output_tokens\":60,\"input_tokens_details\":{\"cached_tokens\":50},\"output_tokens_details\":{\"reasoning_tokens\":15}}}}\n\n",
        );

        let mut parser = DirectSseParser::new(DirectApiProvider::OpenAi);
        let events = parser.feed_str(stream).unwrap();

        assert!(matches!(
            &events[0],
            AgentEvent::TurnStarted { turn_id: Some(id), .. } if id == "resp_9"
        ));
        assert_eq!(
            events[1],
            AgentEvent::ThinkingDelta {
                text: "Thinking".to_owned(),
                block_index: Some(0),
            }
        );
        assert_eq!(
            events[2],
            AgentEvent::TextDelta {
                text: "Done".to_owned(),
                block_index: Some(1),
            }
        );
        assert_eq!(
            events[3],
            AgentEvent::ToolCallStarted {
                call_id: "call_77".to_owned(),
                name: "run_cmd".to_owned(),
                arguments: None,
            }
        );
        assert_eq!(
            events[4],
            AgentEvent::ToolCallDelta {
                call_id: "call_77".to_owned(),
                arguments_delta: Some("{\"cmd\":\"ls\"}".to_owned()),
                output_delta: None,
            }
        );
        assert_eq!(
            events[5],
            AgentEvent::Usage {
                usage: TokenUsage {
                    scope: Some(UsageScope::Request),
                    model: None,
                    input_tokens: 210,
                    output_tokens: 60,
                    cache_read_tokens: 50,
                    cache_write_tokens: 0,
                    reasoning_tokens: 15,
                    cost_usd: None,
                    context_tokens: Some(270),
                    input_breakdown: None,
                    context_estimated: false,
                    compact_at: None,
                    context_window: None,
                },
            }
        );
        assert!(matches!(
            &events[6],
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::ToolUse,
                resume_handle: None,
                ..
            }
        ));
        assert_eq!(parser.response_id(), Some("resp_9"));
        assert!(parser.resume_handle().is_none());
    }

    #[test]
    fn parses_openrouter_chat_completions_sse_with_done_sentinel() {
        let stream = concat!(
            "data: {\"id\":\"chatcmpl-1\",\"model\":\"anthropic/claude-sonnet-4.6\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Hmm\",\"content\":\"Hi\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_or1\",\"function\":{\"name\":\"search\",\"arguments\":\"{\\\"q\\\":\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"rust\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":12,\"cost\":0.001}}\n\n",
            "data: [DONE]\n\n",
        );

        let mut parser = DirectSseParser::new(DirectApiProvider::OpenRouter);
        let events = parser.feed_str(stream).unwrap();

        assert!(matches!(
            &events[0],
            AgentEvent::TurnStarted { turn_id: Some(id), .. } if id == "chatcmpl-1"
        ));
        assert_eq!(
            events[1],
            AgentEvent::ThinkingDelta {
                text: "Hmm".to_owned(),
                block_index: Some(0),
            }
        );
        assert_eq!(
            events[2],
            AgentEvent::TextDelta {
                text: "Hi".to_owned(),
                block_index: Some(1),
            }
        );
        assert_eq!(
            events[3],
            AgentEvent::ToolCallStarted {
                call_id: "call_or1".to_owned(),
                name: "search".to_owned(),
                arguments: None,
            }
        );
        assert_eq!(
            events[4],
            AgentEvent::ToolCallDelta {
                call_id: "call_or1".to_owned(),
                arguments_delta: Some("{\"q\":".to_owned()),
                output_delta: None,
            }
        );
        assert_eq!(
            events[5],
            AgentEvent::ToolCallDelta {
                call_id: "call_or1".to_owned(),
                arguments_delta: Some("\"rust\"}".to_owned()),
                output_delta: None,
            }
        );
        assert!(matches!(
            &events[6],
            AgentEvent::Usage { usage } if usage.input_tokens == 40 && usage.cost_usd == Some(0.001)
        ));
        assert!(matches!(
            &events[7],
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::ToolUse,
                ..
            }
        ));
    }

    #[test]
    fn openrouter_interleaved_reasoning_and_text_on_choice_zero_keep_distinct_block_indices() {
        let stream = concat!(
            "data: {\"id\":\"chatcmpl-or2\",\"model\":\"deepseek/deepseek-r1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning\":\"Step 1. \"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-or2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Answer: \"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-or2\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning\":\"Step 2.\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-or2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"42\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-or2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );

        let mut parser = DirectSseParser::new(DirectApiProvider::OpenRouter);
        let events = parser.feed_str(stream).unwrap();

        let thinking: Vec<(&str, Option<u32>)> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ThinkingDelta { text, block_index } => {
                    Some((text.as_str(), *block_index))
                }
                _ => None,
            })
            .collect();
        let text: Vec<(&str, Option<u32>)> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TextDelta { text, block_index } => Some((text.as_str(), *block_index)),
                _ => None,
            })
            .collect();

        assert_eq!(thinking, vec![("Step 1. ", Some(0)), ("Step 2.", Some(0))]);
        assert_eq!(text, vec![("Answer: ", Some(1)), ("42", Some(1))]);
        assert_ne!(
            thinking[0].1, text[0].1,
            "reasoning and text deltas on choice.index == 0 must never share a block index"
        );
    }

    /// The words shown and the reasons the reply ended for, one per `TurnFinished`.
    fn end_of(provider: DirectApiProvider, stream: &str) -> (String, Vec<TurnFinishReason>) {
        let mut parser = DirectSseParser::new(provider);
        let mut events = parser.feed_str(stream).unwrap();
        events.extend(parser.finish().unwrap());
        let mut words = String::new();
        let mut ends = Vec::new();
        for event in events {
            match event {
                AgentEvent::TextDelta { text, .. } => words.push_str(&text),
                AgentEvent::TurnFinished { reason, .. } => ends.push(reason),
                _ => {}
            }
        }
        (words, ends)
    }

    #[test]
    fn a_reply_ends_once_as_its_provider_said_and_never_when_it_was_cut_off() {
        let chat = |finish: &str, done: &str| {
            format!(
                "data: {{\"id\":\"c\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"Hi\"}}}}]}}\n\n\
                 data: {{\"id\":\"c\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":{finish}}}]}}\n\n{done}"
            )
        };
        let gemini = |finish: &str| {
            format!(
                "data: {{\"candidates\":[{{\"content\":{{\"parts\":[{{\"text\":\"Hi\"}}]}}{finish}}}]}}\n\n"
            )
        };
        let done = "data: [DONE]\n\n";
        let compatible = DirectApiProvider::OpenAiCompatible;
        for (provider, stream, ends) in [
            // Some gateways close the stream after the reason, without `[DONE]`.
            (
                compatible,
                chat("\"stop\"", ""),
                vec![TurnFinishReason::Completed],
            ),
            (
                compatible,
                chat("\"stop\"", done),
                vec![TurnFinishReason::Completed],
            ),
            (
                compatible,
                chat("\"length\"", ""),
                vec![TurnFinishReason::MaxTokens],
            ),
            (compatible, chat("null", ""), vec![]),
            (
                DirectApiProvider::Google,
                gemini(",\"finishReason\":\"STOP\""),
                vec![TurnFinishReason::Completed],
            ),
            (
                DirectApiProvider::Google,
                gemini(",\"finishReason\":\"MAX_TOKENS\""),
                vec![TurnFinishReason::MaxTokens],
            ),
            (DirectApiProvider::Google, gemini(""), vec![]),
        ] {
            assert_eq!(
                end_of(provider, &stream),
                ("Hi".to_owned(), ends),
                "{stream}"
            );
        }
    }

    #[test]
    fn a_refusal_is_shown_and_is_no_completed_answer() {
        let refused = ("I can't.".to_owned(), vec![TurnFinishReason::Error]);
        let responses = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r\"}}\n\n",
            "data: {\"type\":\"response.refusal.delta\",\"output_index\":0,\"delta\":\"I can't.\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r\"}}\n\n",
        );
        assert_eq!(end_of(DirectApiProvider::OpenAi, responses), refused);
        let chat = concat!(
            "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"refusal\":\"I can't.\"}}]}\n\n",
            "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        assert_eq!(end_of(DirectApiProvider::OpenAiCompatible, chat), refused);
    }

    #[test]
    fn a_prompt_is_billed_once_even_when_its_reply_is_cut_off() {
        let start = "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"usage\":{\"input_tokens\":20,\"cache_read_input_tokens\":900,\"output_tokens\":1}}}\n\n";
        let cut = usages_of(DirectApiProvider::Anthropic, start);
        assert_eq!(cut.len(), 1, "{cut:?}");
        assert_eq!((cut[0].input_tokens, cut[0].cache_read_tokens), (20, 900));
        assert_eq!(cut[0].scope, Some(UsageScope::Request));
    }
}
