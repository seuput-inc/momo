//! Pure-Rust NDJSON parser for Claude Code `--output-format stream-json`.
//!
//! Handles both `--include-partial-messages` (`stream_event` wrapping Anthropic Messages SSE
//! deltas) and non-partial `assistant` / `user` / `control_request` / `result` envelopes without
//! duplicating streamed blocks.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use super::{
    extract_text_content, map_anthropic_stop_reason, non_empty_str, parse_anthropic_usage,
    value_as_u32,
};
use crate::agent::tools::is_momo_ui;
use crate::agent::turn_state::{
    COMPACTION_FAILED, DETAIL_COMPACTED, DETAIL_COMPACTING, NOTHING_TO_COMPACT,
};
use crate::agent::types::{
    AgentError, AgentEvent, ApprovalKind, BackendId, ProviderCliKind, ResumeHandle,
    SessionLifecycleState, TokenUsage, TurnFinishReason, UsageScope,
};

/// Claude Code's tool that sets its own wake-up (`/loop` pacing), and the delay bounds it clamps to.
const SCHEDULE_WAKEUP_TOOL: &str = "ScheduleWakeup";
/// Momo's question to Claude Code how it fills its context ([`ClaudeStreamParser::take_context_question`]).
const CONTEXT_QUESTION: &str = "momo-context";
/// The first Claude Code known to answer it from its own estimate (`detail: summary`). One that does not know the word
/// counts every part of the prompt with the API instead, 25 requests a turn.
const CONTEXT_ANSWER_SINCE: (u32, u32, u32) = (2, 1, 358);
const WAKEUP_MIN_SECS: u64 = 60;
const WAKEUP_MAX_SECS: u64 = 3600;

/// Stateful line-by-line parser for Claude Code `stream-json` stdout.
#[derive(Debug, Default)]
pub struct ClaudeStreamParser {
    session_id: Option<String>,
    // Claude Code reports the cost of the whole session, even across --resume.
    total_cost_usd: Option<f64>,
    current_turn_id: Option<String>,
    turn_open: bool,
    last_stop_reason: Option<TurnFinishReason>,
    active_tool_calls: HashMap<u32, String>,
    tool_names: HashMap<String, String>,
    started_tool_ids: HashSet<String>,
    /// Calls whose whole `tool_use` block arrived (the CLI's `assistant` message): they run from here.
    whole_tool_ids: HashSet<String>,
    /// Tool calls currently executing (started and not yet matched by a `tool_result`).
    running_tool_ids: HashSet<String>,
    streamed_text_in_msg: bool,
    streamed_thinking_in_msg: bool,
    last_message_id: Option<String>,
    /// Background tasks (`run_in_background` shells, background agents) Claude Code reports running. While one runs,
    /// a `result` is not the end of the turn: when the task ends, Claude Code tells the model and replies again in the
    /// same process, ending with a second `result` (Claude Code 2.1.337, `agent/backends/fixtures/claude/background_task.ndjson`).
    background_tasks: HashSet<String>,
    /// The `TurnFinished` of a `result` that came while background tasks ran: sent with the next `result`'s place, or
    /// by the reader when the stream ends without one ([`Self::take_held_finish`]).
    held_finish: Option<AgentEvent>,
    /// A background task's notice came while no turn ran. On a `--resume` after the process that ran the task ended
    /// (Momo restarted), Claude Code answers that notice first with a `result` of no model turn (`num_turns: 0`), then
    /// takes the prompt in the same process and ends it with its own `result`
    /// (Claude Code 2.1.340, `agent/backends/fixtures/claude/resume_after_stopped_task.ndjson`).
    notified: bool,
    /// The wake-up Claude Code's `ScheduleWakeup` set and that has not fired yet: how long after it was set. Claude Code
    /// keeps its process, silent, until then and takes the wake-up's prompt in the same process, ending it with another
    /// `result` (Claude Code 2.1.340, `agent/backends/fixtures/claude/schedule_wakeup.ndjson`). Like a background task,
    /// it holds the turn's end.
    pending_wakeup: Option<std::time::Duration>,
    /// What the reader has not taken yet of [`Self::pending_wakeup`]'s changes ([`Self::take_wakeup_change`]).
    wakeup_change: Option<Option<std::time::Duration>>,
    /// The delay each `ScheduleWakeup` call asked for (`None`: `stop`), applied once its `tool_result` says it took.
    wakeup_calls: HashMap<String, Option<std::time::Duration>>,
    /// Reset timestamp (Unix ms) observed on a `rate_limit_event` in the current turn, carried
    /// onto subsequent `rate_limit_error` / `result` errors so rotation records the exact cooldown.
    last_rate_limit_resets_at_ms: Option<u64>,
    /// Prompt token count (`input + cache_read + cache_write`) of the latest `message_start` in this turn.
    last_step_prompt_tokens: Option<u64>,
    /// Context occupancy (`prompt + output`) of the latest single model call in this turn.
    last_step_context_tokens: Option<u64>,
    /// The streamed model call's usage so far (`message_start`'s, completed by its `message_delta`): one Usage per
    /// call is emitted from it, so a call's prompt is counted once, never once per stream event.
    pending_step_usage: TokenUsage,
    /// Whether this turn's model calls reached the lane one by one: the `result`'s summed counts would then count
    /// them twice and only its cost, context and window are passed on.
    streamed_step_usage: bool,
    /// Claude Code compacted the conversation since the last model call: the `result`'s readings (the summary
    /// request reads the whole conversation before it) no longer say what the context holds.
    compacted_since_step: bool,
    /// Claude Code writes a summary now, and says nothing until it is done.
    compacting: bool,
    /// The turn is only `/compact` ([`Self::for_compaction`]).
    compaction_only: bool,
    /// The compaction's outcome was told already: `status: null` says it just before the `compact_boundary` does
    /// (Claude Code 2.1.358, `agent/backends/fixtures/claude/compact.ndjson`).
    compaction_told: bool,
    /// The question of [`Self::take_context_question`] stands to be sent.
    ask_context: bool,
    /// What Claude Code's instructions and tools take of every request, which a compaction leaves as it is and its
    /// `post_tokens` does not count.
    fixed_tokens: u64,
    /// Why Claude Code could not compact, in its own words.
    compact_error: Option<String>,
    /// The main model of the session (`init`, then each top-level call's `message.model`), whose `modelUsage`
    /// entry names the window: a turn's `modelUsage` also lists the small model Claude Code uses on the side.
    model: Option<String>,
}

/// Claude's result and legacy reply projections carry a session total.
/// After a reset the new series' first charge still counts.
pub fn claude_cost_delta(previous: &mut Option<f64>, total: f64) -> Option<f64> {
    if !total.is_finite() || total < 0.0 {
        return None;
    }
    let prior = previous.replace(total).filter(|prior| *prior <= total);
    Some(total - prior.unwrap_or_default())
}

impl ClaudeStreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// A turn that only compacts: Claude Code answers a `/compact` it could not do like a prompt that went well, with
    /// the reason as its text, so the turn ends with that reason as its error.
    pub(crate) fn for_compaction() -> Self {
        Self {
            compaction_only: true,
            ..Self::default()
        }
    }

    /// The line that asks Claude Code where it compacts by itself (a setting, the plan and the model decide), once per
    /// process that can answer it for free.
    pub(crate) fn take_context_question(&mut self) -> Option<String> {
        std::mem::take(&mut self.ask_context).then(|| {
            let question = serde_json::json!({
                "type": "control_request",
                "request_id": CONTEXT_QUESTION,
                "request": {"subtype": "get_context_usage", "detail": "summary"},
            });
            format!("{question}\n")
        })
    }

    /// Kept between the processes of a session: a `/compact` turn's own cannot be asked in time.
    pub(crate) fn fixed_tokens(&self) -> u64 {
        self.fixed_tokens
    }

    pub(crate) fn with_fixed_tokens(mut self, tokens: u64) -> Self {
        self.fixed_tokens = tokens;
        self
    }

    /// Claude Code's answer to [`Self::take_context_question`].
    fn handle_context_answer(&mut self, answer: &Value, events: &mut Vec<AgentEvent>) {
        let fixed = answer["categories"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| {
                // The skills' list is a message, counted with those.
                part["kind"] == "used"
                    && !matches!(part["id"].as_str(), Some("messages" | "skills"))
            })
            .filter_map(|part| part["tokens"].as_u64())
            .sum();
        if fixed > 0 {
            self.fixed_tokens = fixed;
        }
        let compact_at = match answer["isAutoCompactEnabled"].as_bool() {
            Some(true) => answer["autoCompactThreshold"].as_u64(),
            Some(false) => Some(0),
            None => None,
        };
        if compact_at.is_some() {
            events.push(AgentEvent::Usage {
                usage: TokenUsage {
                    compact_at,
                    ..TokenUsage::default()
                },
            });
        }
    }

    pub(crate) fn restore_cost(&mut self, native_id: &str, total: f64) {
        self.session_id = Some(native_id.to_owned());
        self.total_cost_usd = Some(total);
    }

    pub(crate) fn total_cost(&self) -> Option<f64> {
        self.total_cost_usd
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn resume_handle(&self) -> Option<ResumeHandle> {
        self.session_id
            .as_deref()
            .map(|id| ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::ClaudeCode), id))
    }

    /// Whether a tool call or a compaction is in flight, either of which may take minutes without a word (used to pick
    /// a longer stream idle bound).
    pub fn works_in_silence(&self) -> bool {
        self.compacting || !self.running_tool_ids.is_empty()
    }

    /// Whether a running tool call waits on the person (an interactive `momo_ui` card), so a long silence is theirs
    /// to take and never a stalled stream.
    pub fn waits_on_person(&self) -> bool {
        self.running_tool_ids.iter().any(|id| {
            self.tool_names
                .get(id)
                .and_then(|name| name.strip_prefix("mcp__momo__"))
                .is_some_and(is_momo_ui)
        })
    }

    /// Whether Claude Code reports a background task still running (its own `background_tasks_changed`).
    pub fn has_background_tasks(&self) -> bool {
        !self.background_tasks.is_empty()
    }

    /// Whether a `ScheduleWakeup` wake-up is set and has not fired: Claude Code waits for it in the same process.
    pub fn has_pending_wakeup(&self) -> bool {
        self.pending_wakeup.is_some()
    }

    /// The last change of the pending wake-up since the reader asked: `Some(Some(delay))` one was set `delay` from now,
    /// `Some(None)` it fired or was cancelled.
    pub fn take_wakeup_change(&mut self) -> Option<Option<std::time::Duration>> {
        self.wakeup_change.take()
    }

    fn set_pending_wakeup(&mut self, delay: Option<std::time::Duration>) {
        self.pending_wakeup = delay;
        self.wakeup_change = Some(delay);
    }

    /// Whether a `result` came while background tasks ran and its `TurnFinished` waits for Claude Code's reply to them.
    pub fn holds_finish(&self) -> bool {
        self.held_finish.is_some()
    }

    /// The held `TurnFinished`, when the stream ends (or is ended) before Claude Code replied to its background tasks.
    pub fn take_held_finish(&mut self) -> Option<AgentEvent> {
        self.held_finish.take()
    }

    /// Resets per-turn streaming state while retaining `session_id` and tool-name lookup history.
    pub fn reset_turn(&mut self) {
        self.current_turn_id = None;
        self.turn_open = false;
        self.last_stop_reason = None;
        self.active_tool_calls.clear();
        self.started_tool_ids.clear();
        self.whole_tool_ids.clear();
        self.running_tool_ids.clear();
        self.streamed_text_in_msg = false;
        self.streamed_thinking_in_msg = false;
        self.last_message_id = None;
        self.last_rate_limit_resets_at_ms = None;
        self.last_step_prompt_tokens = None;
        self.last_step_context_tokens = None;
        self.pending_step_usage = TokenUsage::default();
        self.streamed_step_usage = false;
        self.compacted_since_step = false;
        self.compacting = false;
    }

    /// Parses one NDJSON line from Claude Code stdout into zero or more normalized events.
    pub fn parse_line(&mut self, line: &str) -> Result<Vec<AgentEvent>, AgentError> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let value: Value = serde_json::from_str(trimmed)?;
        let Some(obj) = value.as_object() else {
            return Err(AgentError::Protocol {
                message: "expected JSON object in Claude stream-json line".to_owned(),
            });
        };

        if let Some(session_id) = non_empty_str(obj, "session_id") {
            if self.session_id.as_deref() != Some(session_id) {
                self.total_cost_usd = None;
            }
            self.session_id = Some(session_id.to_owned());
        }

        let mut events = Vec::new();
        match non_empty_str(obj, "type") {
            Some("system") => self.handle_system(obj, &mut events),
            Some("stream_event") => self.handle_stream_event(obj, &mut events),
            Some("assistant") => self.handle_assistant(obj, &mut events),
            Some("user") => self.handle_user(obj, &mut events),
            Some("control_request") => self.handle_control_request(obj, &mut events),
            Some("control_response") => {
                let response = &value["response"];
                if response["request_id"] == CONTEXT_QUESTION {
                    self.handle_context_answer(&response["response"], &mut events);
                } else if response["subtype"] == "success"
                    && let Some((_, level)) = response["request_id"]
                        .as_str()
                        .and_then(|id| id.strip_prefix("momo-effort-"))
                        .and_then(|id| id.split_once('-'))
                    && crate::accounts::models::ladder_rank(level)
                        <= crate::accounts::models::ladder_rank("ultra")
                {
                    events.push(AgentEvent::EffortChanged {
                        level: level.into(),
                    });
                }
            }
            Some("rate_limit_event") => {
                if let Some(window) = crate::usage::normalize::claude_rate_limit_window(&value) {
                    if let Some(at) = window.resets_at_ms {
                        self.last_rate_limit_resets_at_ms = Some(at);
                    }
                    if window.kind != crate::usage::WindowKind::Model
                        && window.status == crate::usage::WindowStatus::Exhausted
                    {
                        // When the window resets rides along (`resets-at-ms`), so the lane can emit
                        // a structured `resetsAtMs` field for rotation cooldowns and tab state.
                        let message = Self::with_reset_tag(
                            "Account usage limit reached".to_owned(),
                            window.resets_at_ms,
                        );
                        events.push(AgentEvent::Error {
                            code: "account_quota_exhausted".into(),
                            message,
                            retryable: false,
                        });
                    }
                }
            }
            Some("result") => self.handle_result(obj, &mut events),
            // A `ScheduleWakeup` wake-up fired: Claude Code runs its prompt now, in this process.
            Some("command_lifecycle")
                if non_empty_str(obj, "state") == Some("started")
                    && non_empty_str(obj, "wakeup_source").is_some() =>
            {
                self.set_pending_wakeup(None);
            }
            _ => {}
        }
        Ok(events)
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
        self.notified = false;
        self.current_turn_id = turn_id.clone();
        events.push(AgentEvent::TurnStarted {
            turn_id,
            model,
            resume_handle: self.resume_handle().map(Box::new),
        });
    }

    /// The conversation was folded: what the calls before it read says nothing of the context any more.
    fn compacted(&mut self, events: &mut Vec<AgentEvent>) {
        self.last_step_prompt_tokens = None;
        self.last_step_context_tokens = None;
        self.compacted_since_step = true;
        self.compaction_only = false;
        self.compacting = false;
        events.push(AgentEvent::SessionStateChanged {
            state: SessionLifecycleState::Running,
            detail: Some(DETAIL_COMPACTED.to_owned()),
        });
    }

    fn handle_system(&mut self, obj: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        match non_empty_str(obj, "subtype") {
            Some("init") => {
                self.ask_context = non_empty_str(obj, "claude_code_version")
                    .and_then(|version| {
                        let mut parts = version.splitn(3, '.').map(|part| part.parse::<u32>().ok());
                        Some((parts.next()??, parts.next()??, parts.next()??))
                    })
                    .is_some_and(|version| version >= CONTEXT_ANSWER_SINCE);
                let model = non_empty_str(obj, "model").map(str::to_owned);
                if model.is_some() {
                    self.model.clone_from(&model);
                }
                events.push(AgentEvent::SessionStateChanged {
                    state: SessionLifecycleState::Ready,
                    detail: model,
                });
            }
            Some("status") => {
                let status = non_empty_str(obj, "status").map(str::to_owned);
                self.compacting = status.as_deref() == Some(DETAIL_COMPACTING);
                if status.is_some() {
                    self.compaction_told = false;
                } else if let Some(outcome) = non_empty_str(obj, "compact_result") {
                    self.compact_error = non_empty_str(obj, "compact_error").map(str::to_owned);
                    if outcome == "success" {
                        self.compacted(events);
                        self.compaction_told = true;
                        return;
                    }
                }
                events.push(AgentEvent::SessionStateChanged {
                    state: SessionLifecycleState::Running,
                    detail: status,
                });
            }
            // Claude Code's mark that the conversation was compacted (manual or automatic): `status: compacting` above
            // said it began.
            Some("compact_boundary") => {
                if !std::mem::take(&mut self.compaction_told) {
                    self.compacted(events);
                }
                if let Some(left) = obj
                    .get("compact_metadata")
                    .and_then(|meta| meta.get("post_tokens"))
                    .and_then(Value::as_u64)
                    .filter(|&tokens| tokens > 0)
                {
                    events.push(AgentEvent::Usage {
                        usage: TokenUsage::left_by_compaction(left + self.fixed_tokens),
                    });
                }
            }
            Some("api_retry") => {
                let message = non_empty_str(obj, "error")
                    .or_else(|| non_empty_str(obj, "message"))
                    .unwrap_or("retrying API request")
                    .to_owned();
                events.push(AgentEvent::Error {
                    code: "api_retry".to_owned(),
                    message,
                    retryable: true,
                });
            }
            // The whole list of running background tasks.
            Some("background_tasks_changed") => {
                self.background_tasks = obj
                    .get("tasks")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|task| task.get("task_id").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect();
            }
            Some("task_started")
                if obj
                    .get("is_backgrounded")
                    .and_then(Value::as_bool)
                    .unwrap_or(false) =>
            {
                if let Some(id) = non_empty_str(obj, "task_id") {
                    self.background_tasks.insert(id.to_owned());
                }
            }
            Some("task_notification") => {
                if let Some(id) = non_empty_str(obj, "task_id") {
                    self.background_tasks.remove(id);
                }
                self.notified |= !self.turn_open;
            }
            _ => {}
        }
    }

    fn handle_stream_event(&mut self, obj: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        let Some(event) = obj.get("event").and_then(Value::as_object) else {
            return;
        };
        match non_empty_str(event, "type") {
            Some("message_start") => {
                let message = event.get("message").and_then(Value::as_object);
                let msg_id = message
                    .and_then(|msg| non_empty_str(msg, "id"))
                    .map(str::to_owned);
                let model = message
                    .and_then(|msg| non_empty_str(msg, "model"))
                    .map(str::to_owned);

                self.streamed_text_in_msg = false;
                self.streamed_thinking_in_msg = false;
                self.active_tool_calls.clear();
                self.last_message_id = msg_id.clone();

                let top_level = !is_subagent(obj);
                if top_level && model.is_some() {
                    self.model.clone_from(&model);
                }
                self.ensure_turn_open(msg_id, model.clone(), events);

                // One call's usage is passed on once, at its `message_delta`; here only what the context holds as
                // the call begins (its prompt), so the ring moves before a long answer ends.
                self.pending_step_usage = message
                    .and_then(|msg| msg.get("usage"))
                    .and_then(Value::as_object)
                    .map(parse_anthropic_usage)
                    .unwrap_or_default();
                // A nested call can use a different model than the main conversation.
                self.pending_step_usage.model = model;
                if top_level {
                    let usage = &self.pending_step_usage;
                    let prompt = usage
                        .input_tokens
                        .saturating_add(usage.cache_read_tokens)
                        .saturating_add(usage.cache_write_tokens);
                    if prompt > 0 {
                        self.compacted_since_step = false;
                        self.last_step_prompt_tokens = Some(prompt);
                        let ctx = prompt.saturating_add(usage.output_tokens);
                        self.last_step_context_tokens = Some(ctx);
                        events.push(AgentEvent::Usage {
                            usage: TokenUsage {
                                context_tokens: Some(ctx),
                                ..TokenUsage::default()
                            },
                        });
                    }
                }
            }
            Some("content_block_start") => {
                let index = value_as_u32(event.get("index"));
                let Some(block) = event.get("content_block").and_then(Value::as_object) else {
                    return;
                };
                if non_empty_str(block, "type") == Some("tool_use")
                    && let (Some(id), Some(name)) =
                        (non_empty_str(block, "id"), non_empty_str(block, "name"))
                {
                    let call_id = id.to_owned();
                    let tool_name = name.to_owned();
                    if let Some(idx) = index {
                        self.active_tool_calls.insert(idx, call_id.clone());
                    }
                    self.tool_names.insert(call_id.clone(), tool_name.clone());
                    self.started_tool_ids.insert(call_id.clone());
                    self.running_tool_ids.insert(call_id.clone());
                    self.ensure_turn_open(None, None, events);
                    events.push(AgentEvent::ToolCallStarted {
                        call_id,
                        name: tool_name,
                        arguments: None,
                    });
                }
            }
            Some("content_block_delta") => {
                let index = value_as_u32(event.get("index"));
                let Some(delta) = event.get("delta").and_then(Value::as_object) else {
                    return;
                };
                match non_empty_str(delta, "type") {
                    Some("text_delta") => {
                        if let Some(text) = non_empty_str(delta, "text") {
                            self.ensure_turn_open(None, None, events);
                            self.streamed_text_in_msg = true;
                            events.push(AgentEvent::TextDelta {
                                text: text.to_owned(),
                                block_index: index,
                            });
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(thinking) = non_empty_str(delta, "thinking") {
                            self.ensure_turn_open(None, None, events);
                            self.streamed_thinking_in_msg = true;
                            events.push(AgentEvent::ThinkingDelta {
                                text: thinking.to_owned(),
                                block_index: index,
                            });
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(partial) = non_empty_str(delta, "partial_json") {
                            let call_id = index
                                .and_then(|idx| self.active_tool_calls.get(&idx).cloned())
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
                if let Some(index) = value_as_u32(event.get("index")) {
                    self.active_tool_calls.remove(&index);
                }
            }
            Some("message_delta") => {
                if let Some(delta) = event.get("delta").and_then(Value::as_object)
                    && let Some(reason) = non_empty_str(delta, "stop_reason")
                {
                    self.last_stop_reason = Some(map_anthropic_stop_reason(Some(reason)));
                }
                if let Some(usage_obj) = event.get("usage").and_then(Value::as_object) {
                    // `message_delta`'s counts are the call's running totals (the prompt's again, when it names
                    // them): they complete `message_start`'s, never add to them.
                    let delta = parse_anthropic_usage(usage_obj);
                    let mut usage = std::mem::take(&mut self.pending_step_usage);
                    for (slot, value) in [
                        (&mut usage.input_tokens, delta.input_tokens),
                        (&mut usage.output_tokens, delta.output_tokens),
                        (&mut usage.cache_read_tokens, delta.cache_read_tokens),
                        (&mut usage.cache_write_tokens, delta.cache_write_tokens),
                    ] {
                        if value > 0 {
                            *slot = value;
                        }
                    }
                    usage.scope = Some(UsageScope::Request);
                    if is_subagent(obj) {
                        usage.scope = Some(UsageScope::Subagent);
                    } else {
                        let prompt = usage
                            .input_tokens
                            .saturating_add(usage.cache_read_tokens)
                            .saturating_add(usage.cache_write_tokens);
                        let base = if prompt > 0 {
                            self.compacted_since_step = false;
                            self.last_step_prompt_tokens = Some(prompt);
                            Some(prompt)
                        } else {
                            self.last_step_prompt_tokens
                        };
                        if let Some(prompt_tokens) = base {
                            let ctx = prompt_tokens.saturating_add(usage.output_tokens);
                            self.last_step_context_tokens = Some(ctx);
                            usage.context_tokens = Some(ctx);
                        }
                    }
                    if !usage.is_empty() {
                        self.streamed_step_usage = true;
                        events.push(AgentEvent::Usage { usage });
                    }
                }
            }
            Some("error") => {
                let err_obj = event.get("error").and_then(Value::as_object);
                let (code, message) = super::error_fields(event.get("error"));
                let raw_code = code.unwrap_or("stream_error");
                let raw_message = message.or(code).unwrap_or("Claude stream error");
                let resets = err_obj
                    .and_then(Self::extract_reset_ms)
                    .or_else(|| Self::extract_reset_ms(obj))
                    .or(self.last_rate_limit_resets_at_ms);
                let (code, message) = Self::normalize_limit_error(raw_code, raw_message, resets);
                let retryable = matches!(
                    code.as_str(),
                    "overloaded_error" | "rate_limit_error" | "rate_limit"
                );
                events.push(AgentEvent::Error {
                    code,
                    message,
                    retryable,
                });
            }
            _ => {}
        }
    }

    fn handle_assistant(&mut self, obj: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        if let Some(err_code) = non_empty_str(obj, "error") {
            let raw_message = obj
                .get("message")
                .and_then(Value::as_object)
                .and_then(|msg| msg.get("content"))
                .and_then(extract_text_content)
                .unwrap_or_else(|| err_code.to_owned());
            let resets = Self::extract_reset_ms(obj).or(self.last_rate_limit_resets_at_ms);
            let (code, message) = Self::normalize_limit_error(err_code, &raw_message, resets);
            let retryable = matches!(
                code.as_str(),
                "rate_limit" | "rate_limit_error" | "overloaded" | "server_error"
            );
            events.push(AgentEvent::Error {
                code,
                message,
                retryable,
            });
            return;
        }

        let Some(message) = obj.get("message").and_then(Value::as_object) else {
            return;
        };
        let msg_id = non_empty_str(message, "id").map(str::to_owned);
        let model = non_empty_str(message, "model").map(str::to_owned);
        if msg_id.is_some() && msg_id != self.last_message_id {
            self.streamed_text_in_msg = false;
            self.streamed_thinking_in_msg = false;
            self.last_message_id = msg_id.clone();
        }

        self.ensure_turn_open(msg_id, model, events);

        if let Some(blocks) = message.get("content").and_then(Value::as_array) {
            for (index, block) in blocks.iter().enumerate() {
                let Some(part) = block.as_object() else {
                    continue;
                };
                let block_index = u32::try_from(index).ok();
                match non_empty_str(part, "type") {
                    Some("text") => {
                        if !self.streamed_text_in_msg
                            && let Some(text) = non_empty_str(part, "text")
                        {
                            events.push(AgentEvent::TextDelta {
                                text: text.to_owned(),
                                block_index,
                            });
                        }
                    }
                    Some("thinking") => {
                        if !self.streamed_thinking_in_msg
                            && let Some(thinking) = non_empty_str(part, "thinking")
                        {
                            events.push(AgentEvent::ThinkingDelta {
                                text: thinking.to_owned(),
                                block_index,
                            });
                        }
                    }
                    Some("tool_use") => {
                        if let (Some(id), Some(name)) =
                            (non_empty_str(part, "id"), non_empty_str(part, "name"))
                        {
                            let call_id = id.to_owned();
                            let tool_name = name.to_owned();
                            self.tool_names.insert(call_id.clone(), tool_name.clone());
                            self.started_tool_ids.insert(call_id.clone());
                            self.running_tool_ids.insert(call_id.clone());
                            if tool_name == SCHEDULE_WAKEUP_TOOL {
                                self.wakeup_calls.insert(
                                    call_id.clone(),
                                    Self::requested_wakeup(part.get("input")),
                                );
                            }
                            // The whole block, once: a call whose block streamed (`content_block_start`) was
                            // announced without arguments, and this report says it is complete and runs now.
                            if self.whole_tool_ids.insert(call_id.clone()) {
                                let arguments = part.get("input").cloned().map(Box::new);
                                events.push(AgentEvent::ToolCallStarted {
                                    call_id,
                                    name: tool_name,
                                    arguments,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        self.streamed_text_in_msg = false;
        self.streamed_thinking_in_msg = false;
    }

    fn handle_user(&mut self, obj: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        let Some(blocks) = obj
            .get("message")
            .and_then(Value::as_object)
            .and_then(|msg| msg.get("content"))
            .and_then(Value::as_array)
        else {
            return;
        };

        for block in blocks {
            let Some(part) = block.as_object() else {
                continue;
            };
            if non_empty_str(part, "type") != Some("tool_result") {
                continue;
            }
            let Some(tool_use_id) = non_empty_str(part, "tool_use_id") else {
                continue;
            };
            let is_error = part
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let output = part.get("content").and_then(extract_text_content);
            if let Some(requested) = self.wakeup_calls.remove(tool_use_id)
                && !is_error
            {
                // Claude Code rounds the wake-up to a whole minute and says when: "… (in 87s)".
                let delay = requested.map(|asked| {
                    output
                        .as_deref()
                        .and_then(Self::scheduled_in)
                        .unwrap_or(asked)
                });
                self.set_pending_wakeup(delay);
            }
            let name = self.tool_names.get(tool_use_id).cloned();
            self.running_tool_ids.remove(tool_use_id);
            events.push(AgentEvent::ToolCallFinished {
                call_id: tool_use_id.to_owned(),
                name,
                output,
                is_error,
            });
        }
    }

    fn handle_control_request(&mut self, obj: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        let Some(request_id) = non_empty_str(obj, "request_id") else {
            return;
        };
        let Some(request) = obj.get("request").and_then(Value::as_object) else {
            return;
        };
        let subtype = non_empty_str(request, "subtype");
        let tool_name = non_empty_str(request, "tool_name").map(str::to_owned);
        if subtype != Some("can_use_tool") && tool_name.is_none() {
            return;
        }
        let kind = match tool_name.as_deref() {
            Some("Bash" | "bash") => ApprovalKind::CommandExecution,
            Some("Edit" | "Write" | "MultiEdit" | "NotebookEdit") => ApprovalKind::FileEdit,
            Some("AskUserQuestion") => ApprovalKind::UserQuestion,
            Some(_) => ApprovalKind::ToolExecution,
            None => ApprovalKind::Generic,
        };
        let summary = non_empty_str(request, "description")
            .or_else(|| non_empty_str(request, "message"))
            .map(str::to_owned)
            .unwrap_or_else(|| match &tool_name {
                Some(name) => format!("Approve tool {name}"),
                None => "Approval requested".to_owned(),
            });
        let payload = request.get("input").cloned().map(Box::new);

        events.push(AgentEvent::ApprovalRequested {
            request_id: request_id.to_owned(),
            tool_name: tool_name.clone(),
            summary,
            kind,
            payload,
        });
        events.push(AgentEvent::SessionStateChanged {
            state: SessionLifecycleState::WaitingForApproval,
            detail: tool_name,
        });
    }

    fn handle_result(&mut self, obj: &Map<String, Value>, events: &mut Vec<AgentEvent>) {
        let usage_obj = obj.get("usage").and_then(Value::as_object);
        let mut usage = usage_obj.map(parse_anthropic_usage).unwrap_or_default();
        if let Some(cost) = obj.get("total_cost_usd").and_then(Value::as_f64) {
            usage.cost_usd = claude_cost_delta(&mut self.total_cost_usd, cost);
        }
        // `result.usage` adds up the turn's model calls; each streamed call already reached the lane on its own.
        if std::mem::take(&mut self.streamed_step_usage) {
            usage = TokenUsage {
                cost_usd: usage.cost_usd,
                ..TokenUsage::default()
            };
        }
        // Claude Code `result.usage` sums across all steps (`iterations`) in a multi-step turn;
        // prefer the last single iteration (or last streamed step) for context window occupancy.
        let last_iter_ctx = usage_obj
            .and_then(|u| u.get("iterations"))
            .and_then(Value::as_array)
            .and_then(|iters| {
                iters.iter().rev().find_map(|iter| {
                    let map = iter.as_object()?;
                    let step = parse_anthropic_usage(map);
                    let ctx = step
                        .input_tokens
                        .saturating_add(step.cache_read_tokens)
                        .saturating_add(step.cache_write_tokens)
                        .saturating_add(step.output_tokens);
                    (ctx > 0).then_some(ctx)
                })
            });
        // The summed usage is one call's only when the turn made one call.
        let one_call = obj.get("num_turns").and_then(Value::as_u64) == Some(1)
            && usage_obj
                .and_then(|usage| usage.get("iterations")?.as_array())
                .is_none_or(|iterations| iterations.len() <= 1);
        usage.scope = Some(if one_call {
            UsageScope::Request
        } else {
            UsageScope::Turn
        });
        let single_call_ctx = usage_obj
            .filter(|_| one_call)
            .map(parse_anthropic_usage)
            .map(|sum| {
                sum.input_tokens
                    .saturating_add(sum.cache_read_tokens)
                    .saturating_add(sum.cache_write_tokens)
                    .saturating_add(sum.output_tokens)
            })
            .filter(|&ctx| ctx > 0);
        // After a compaction with no model call since, the readings are the conversation before it.
        usage.context_tokens = if std::mem::take(&mut self.compacted_since_step) {
            None
        } else {
            last_iter_ctx
                .or(self.last_step_context_tokens)
                .or(single_call_ctx)
        };
        // Claude Code reports each model's exact contextWindow in `modelUsage` / `model_usage_since_last_result`.
        usage.context_window = ["model_usage_since_last_result", "modelUsage"]
            .into_iter()
            .find_map(|key| obj.get(key).and_then(Value::as_object))
            .and_then(|models| main_model_window(models, self.model.as_deref()));
        if !usage.is_empty() {
            events.push(AgentEvent::Usage { usage });
        }

        let is_error = obj
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let subtype = non_empty_str(obj, "subtype");
        if is_error {
            let (error_code, message) = super::error_fields(obj.get("error"));
            let errors = obj.get("errors").and_then(extract_text_content);
            let raw_message = non_empty_str(obj, "result")
                .filter(|s| !s.trim().is_empty())
                .or(message)
                .or(errors.as_deref())
                .or(error_code)
                .unwrap_or("Claude turn failed");
            let resets = Self::extract_reset_ms(obj).or(self.last_rate_limit_resets_at_ms);
            let (code, message) = Self::normalize_limit_error(
                error_code.or(subtype).unwrap_or("result_error"),
                raw_message,
                resets,
            );
            events.push(AgentEvent::Error {
                code,
                message,
                retryable: false,
            });
        }

        let mut failed = is_error;
        if std::mem::take(&mut self.compaction_only) && !is_error {
            let said = self
                .compact_error
                .take()
                .or_else(|| non_empty_str(obj, "result").map(str::to_owned))
                .unwrap_or_else(|| "Claude Code did not compact the conversation".to_owned());
            // "No messages to compact", "Not enough messages to compact."
            failed = !said.contains("messages to compact");
            events.push(AgentEvent::Error {
                code: if failed {
                    COMPACTION_FAILED
                } else {
                    NOTHING_TO_COMPACT
                }
                .to_owned(),
                message: said.trim_start_matches("Error: ").to_owned(),
                retryable: false,
            });
        }

        let reason = if failed {
            TurnFinishReason::Error
        } else {
            match subtype {
                Some("error_max_turns") => TurnFinishReason::MaxTokens,
                Some("interrupted" | "aborted") => TurnFinishReason::Interrupted,
                Some("success") => TurnFinishReason::Completed,
                _ => self.last_stop_reason.unwrap_or(TurnFinishReason::Completed),
            }
        };

        // The `result` of a background task's notice that ran no model turn is not the prompt's: the prompt's reply and
        // its own `result` follow in the same process. Ended here, the turn would close before the reply, whose run the
        // lane then refuses, and the turn's end would tell the previous turn's answer as this prompt's.
        let notice_only = std::mem::take(&mut self.notified)
            && !is_error
            && !self.turn_open
            && obj.get("num_turns").and_then(Value::as_u64) == Some(0);

        let turn_id = self.current_turn_id.take();
        let resume_handle = self.resume_handle().map(Box::new);
        let finished = AgentEvent::TurnFinished {
            turn_id,
            reason,
            resume_handle,
        };
        if notice_only {
            // Still ended by the reader if the stream closes before the prompt's `result` ([`Self::take_held_finish`]).
            self.held_finish.get_or_insert(finished);
            self.reset_turn();
            return;
        }
        // Claude Code replies again once its background tasks end, or runs its wake-up's prompt when that fires: the
        // turn goes on until that reply's `result`.
        self.held_finish = None;
        if self.background_tasks.is_empty() && self.pending_wakeup.is_none() {
            events.push(finished);
        } else {
            self.held_finish = Some(finished);
        }
        self.reset_turn();
    }

    /// The delay a `ScheduleWakeup` call asks for, as Claude Code clamps it (`None`: `stop: true` cancels).
    fn requested_wakeup(input: Option<&Value>) -> Option<std::time::Duration> {
        let input = input.and_then(Value::as_object);
        if input
            .and_then(|input| input.get("stop"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            return None;
        }
        let seconds = input
            .and_then(|input| input.get("delaySeconds"))
            .and_then(Value::as_f64)
            .filter(|seconds| seconds.is_finite())
            .unwrap_or(WAKEUP_MAX_SECS as f64)
            .clamp(WAKEUP_MIN_SECS as f64, WAKEUP_MAX_SECS as f64);
        Some(std::time::Duration::from_secs_f64(seconds))
    }

    /// The `(in 87s)` of a `ScheduleWakeup` result: when Claude Code will wake.
    fn scheduled_in(output: &str) -> Option<std::time::Duration> {
        let (_, rest) = output.split_once("(in ")?;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if !rest[digits.len()..].starts_with("s)") {
            return None;
        }
        digits.parse().ok().map(std::time::Duration::from_secs)
    }

    fn extract_reset_ms(obj: &Map<String, Value>) -> Option<u64> {
        for key in ["resetsAtMs", "resets_at_ms"] {
            if let Some(ms) = obj.get(key).and_then(Value::as_u64).filter(|&v| v > 0) {
                return Some(ms);
            }
        }
        for key in ["resetsAt", "resets_at"] {
            if let Some(val) = obj.get(key).and_then(Value::as_u64).filter(|&v| v > 0) {
                return Some(if val < 10_000_000_000 {
                    val.saturating_mul(1000)
                } else {
                    val
                });
            }
        }
        None
    }

    fn with_reset_tag(message: String, resets_at_ms: Option<u64>) -> String {
        match resets_at_ms {
            Some(at) if !message.contains(crate::agent::turn_state::RESETS_AT_TAG) => {
                format!(
                    "{message} ({}: {at})",
                    crate::agent::turn_state::RESETS_AT_TAG
                )
            }
            _ => message,
        }
    }

    fn normalize_limit_error(
        raw_code: &str,
        raw_message: &str,
        resets_at_ms: Option<u64>,
    ) -> (String, String) {
        let lower_code = raw_code.to_ascii_lowercase();
        let lower_msg = raw_message.to_ascii_lowercase().replace('’', "'");
        let is_quota_msg = [
            "you've hit your usage limit",
            "you have hit your usage limit",
            "you've hit your claude usage limit",
            "you've hit your plan limit",
            "you've hit your session limit",
            "you've hit your weekly limit",
            "you've hit your limit",
            "account usage limit reached",
            "usage_limit_reached",
        ]
        .iter()
        .any(|needle| lower_msg.contains(needle));
        let is_rate_limit = matches!(lower_code.as_str(), "rate_limit_error" | "rate_limit")
            || lower_msg.contains("rate_limit_error")
            || lower_msg.contains("rate limit")
            || lower_msg.contains("too many requests")
            || lower_msg.contains("api error: 429")
            || lower_msg.contains("http 429")
            || lower_msg.contains("status 429");
        if is_quota_msg || crate::usage::rotation::account_exhausted(raw_code, raw_message) {
            (
                "account_quota_exhausted".to_owned(),
                Self::with_reset_tag(raw_message.to_owned(), resets_at_ms),
            )
        } else if is_rate_limit {
            (
                "rate_limit_error".to_owned(),
                Self::with_reset_tag(raw_message.to_owned(), resets_at_ms),
            )
        } else {
            (raw_code.to_owned(), raw_message.to_owned())
        }
    }
}

/// Whether a stream-json line comes from a subagent (Task) Claude Code runs inside a tool call: its calls hold the
/// subagent's own context, never the conversation's.
fn is_subagent(obj: &Map<String, Value>) -> bool {
    non_empty_str(obj, "parent_tool_use_id").is_some()
}

/// The window of the conversation's model among `modelUsage`'s entries: the one named `model` (an entry's key may
/// carry a `[1m]`-style suffix), else the one that read the most prompt tokens (the main loop's, never the small
/// model's that titles and summarizes on the side).
fn main_model_window(models: &Map<String, Value>, model: Option<&str>) -> Option<u64> {
    let window = |entry: &Value| {
        entry
            .get("contextWindow")
            .or_else(|| entry.get("context_window"))
            .and_then(Value::as_u64)
            .filter(|&cw| cw > 0)
    };
    let base = |id: &str| {
        id.split('[')
            .next()
            .unwrap_or(id)
            .trim()
            .to_ascii_lowercase()
    };
    if let Some(model) = model.map(base).filter(|m| !m.is_empty())
        && let Some(cw) = models
            .iter()
            .find(|(key, _)| base(key) == model)
            .and_then(|(_, entry)| window(entry))
    {
        return Some(cw);
    }
    let prompt_read = |entry: &Value| {
        [
            "inputTokens",
            "cacheReadInputTokens",
            "cacheCreationInputTokens",
        ]
        .iter()
        .map(|key| entry.get(*key).and_then(Value::as_u64).unwrap_or(0))
        .fold(0u64, u64::saturating_add)
    };
    models
        .values()
        .filter(|entry| window(entry).is_some())
        .max_by_key(|entry| (prompt_read(entry), window(entry)))
        .and_then(window)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn usages_of(parser: &mut ClaudeStreamParser, lines: &[&str]) -> Vec<TokenUsage> {
        lines
            .iter()
            .flat_map(|line| parser.parse_line(line).unwrap())
            .filter_map(|event| match event {
                AgentEvent::Usage { usage } => Some(usage),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn billing_cost_is_the_session_increment_including_after_a_reset() {
        let mut parser = ClaudeStreamParser::new();
        for (session, total, expected) in [
            ("a", 20.5, 20.5),
            ("a", 23.0, 2.5),
            ("a", 23.0, 0.0),
            ("a", 1.0, 1.0),
            ("a", 1.5, 0.5),
            ("b", 4.0, 4.0),
        ] {
            parser.reset_turn();
            let line = json!({"type":"result","subtype":"success","session_id":session,
                "total_cost_usd":total, "usage":{"output_tokens":1}})
            .to_string();
            let usage = usages_of(&mut parser, &[&line]);
            assert_eq!(usage[0].cost_usd, Some(expected));
            assert_eq!(usage[0].output_tokens, 1);
        }
    }

    fn summed(usages: &[TokenUsage]) -> (u64, u64, u64, u64) {
        usages.iter().fold((0, 0, 0, 0), |acc, u| {
            (
                acc.0 + u.input_tokens,
                acc.1 + u.output_tokens,
                acc.2 + u.cache_read_tokens,
                acc.3 + u.cache_write_tokens,
            )
        })
    }

    #[test]
    fn each_model_call_counts_once_and_the_window_holds_the_last_calls_prompt() {
        // #250: `message_start`, `message_delta` (whose usage repeats the prompt's counts) and the `result`'s summed
        // usage each reached the lane, so a call's prompt was counted three times in the session's tokens.
        let mut parser = ClaudeStreamParser::new();
        let usages = usages_of(
            &mut parser,
            &[
                r#"{"type":"system","subtype":"init","session_id":"s","model":"claude-opus-4-6"}"#,
                r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","model":"claude-opus-4-6","usage":{"input_tokens":10,"cache_creation_input_tokens":2000,"cache_read_input_tokens":30000,"output_tokens":1}}}}"#,
                r#"{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"input_tokens":10,"cache_creation_input_tokens":2000,"cache_read_input_tokens":30000,"output_tokens":200}}}"#,
                r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m2","model":"claude-opus-4-6","usage":{"input_tokens":5,"cache_creation_input_tokens":300,"cache_read_input_tokens":32000,"output_tokens":1}}}}"#,
                r#"{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":90}}}"#,
                r#"{"type":"result","subtype":"success","is_error":false,"num_turns":2,"total_cost_usd":0.4,"usage":{"input_tokens":15,"cache_creation_input_tokens":2300,"cache_read_input_tokens":62000,"output_tokens":290},"modelUsage":{"claude-haiku-4-5":{"inputTokens":900,"contextWindow":200000},"claude-opus-4-6":{"inputTokens":15,"cacheReadInputTokens":62000,"contextWindow":1000000}}}"#,
            ],
        );
        // Each call's counts once; the result adds nothing but its cost, the context and the window.
        assert_eq!(summed(&usages), (15, 290, 62_000, 2_300));
        let last = usages.last().unwrap();
        assert_eq!(last.cost_usd, Some(0.4));
        assert_eq!(last.context_tokens, Some(5 + 300 + 32_000 + 90));
        // The main model's window, never the side model's that sorts first.
        assert_eq!(last.context_window, Some(1_000_000));
        // Every reading on the way named one call's occupancy, never the turn's sum.
        assert!(
            usages
                .iter()
                .filter_map(|u| u.context_tokens)
                .all(|ctx| ctx <= 32_395)
        );
    }

    #[test]
    fn a_turn_without_streamed_calls_keeps_the_results_counts_and_only_a_single_call_anchors() {
        let mut parser = ClaudeStreamParser::new();
        let single = usages_of(
            &mut parser,
            &[
                r#"{"type":"result","subtype":"success","is_error":false,"num_turns":1,"usage":{"input_tokens":100,"cache_read_input_tokens":900,"output_tokens":20}}"#,
            ],
        );
        assert_eq!(summed(&single), (100, 20, 900, 0));
        assert_eq!(single[0].context_tokens, Some(1_020));
        assert_eq!(single[0].scope, Some(UsageScope::Request));

        parser.reset_turn();
        let looped = usages_of(
            &mut parser,
            &[
                r#"{"type":"result","subtype":"success","is_error":false,"num_turns":4,"usage":{"input_tokens":400,"cache_read_input_tokens":3600,"output_tokens":80}}"#,
            ],
        );
        assert_eq!(summed(&looped), (400, 80, 3_600, 0));
        // Four calls' sum is not what the window holds.
        assert_eq!(looped[0].context_tokens, None);
        assert_eq!(looped[0].scope, Some(UsageScope::Turn));

        // Two calls whose prompts add up to less than the last one holds with its long answer.
        parser.reset_turn();
        let two = usages_of(
            &mut parser,
            &[
                r#"{"type":"result","subtype":"success","is_error":false,"num_turns":2,"usage":{"input_tokens":19000,"output_tokens":12050,"iterations":[{"input_tokens":10000,"output_tokens":12000}]}}"#,
            ],
        );
        assert_eq!(two[0].context_tokens, Some(22_000));
        assert_eq!(two[0].scope, Some(UsageScope::Turn));
    }

    #[test]
    fn a_compaction_drops_the_turns_stale_context_until_the_next_call() {
        let mut parser = ClaudeStreamParser::new();
        let usages = usages_of(
            &mut parser,
            &[
                r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","usage":{"input_tokens":5,"cache_read_input_tokens":180000,"output_tokens":1}}}}"#,
                r#"{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":50}}}"#,
                r#"{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"manual","pre_tokens":180055}}"#,
            ],
        );
        assert_eq!(usages.last().unwrap().context_tokens, Some(180_055));
        // The `result` after it (the summary request read the whole conversation before it) anchors nothing.
        let after = usages_of(
            &mut parser,
            &[
                r#"{"type":"result","subtype":"success","is_error":false,"num_turns":1,"usage":{"input_tokens":180000,"output_tokens":3000,"iterations":[{"input_tokens":180000,"output_tokens":3000}]}}"#,
            ],
        );
        assert!(
            after.iter().all(|u| u.context_tokens.is_none()),
            "{after:?}"
        );

        // A compaction-only turn whose calls were not streamed still counts its tokens, without a context.
        parser.reset_turn();
        let unstreamed = usages_of(
            &mut parser,
            &[
                r#"{"type":"system","subtype":"compact_boundary"}"#,
                r#"{"type":"result","subtype":"success","is_error":false,"num_turns":1,"usage":{"input_tokens":180000,"output_tokens":3000}}"#,
            ],
        );
        assert_eq!(summed(&unstreamed), (180_000, 3_000, 0, 0));
        assert_eq!(unstreamed[0].context_tokens, None);

        // The next call measures the compacted context again.
        parser.reset_turn();
        let next = usages_of(
            &mut parser,
            &[
                r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m2","usage":{"input_tokens":12000,"output_tokens":1}}}}"#,
            ],
        );
        assert_eq!(next[0].context_tokens, Some(12_001));
    }

    /// Both captures are Claude Code 2.1.358's answers to `/compact` over stream-json, from a stand-in API.
    #[test]
    fn a_compaction_asked_for_ends_once_with_what_it_left_or_with_why_it_did_nothing() {
        let done = include_str!("../backends/fixtures/claude/compact.ndjson");
        let nothing = include_str!("../backends/fixtures/claude/compact_nothing.ndjson");
        let events = |mut parser: ClaudeStreamParser, capture: &str| -> Vec<AgentEvent> {
            capture
                .lines()
                .flat_map(|line| parser.parse_line(line).unwrap())
                .collect()
        };
        let mut silent = ClaudeStreamParser::for_compaction();
        let waits: Vec<_> = done
            .lines()
            .map(|line| {
                silent.parse_line(line).unwrap();
                silent.works_in_silence()
            })
            .collect();
        let summary = waits.iter().filter(|wait| **wait).count();
        assert!(summary > 0 && waits[0] && !waits[summary], "{waits:?}");
        let compacted = events(ClaudeStreamParser::for_compaction(), done);
        let details: Vec<_> = compacted
            .iter()
            .filter_map(|event| match event {
                AgentEvent::SessionStateChanged {
                    state: SessionLifecycleState::Running,
                    detail,
                } => detail.as_deref(),
                _ => None,
            })
            .collect();
        assert_eq!(details, ["compacting", DETAIL_COMPACTED]);
        let left: Vec<_> = compacted
            .iter()
            .filter_map(|event| match event {
                AgentEvent::Usage { usage } => {
                    Some((usage.context_tokens, usage.context_estimated))
                }
                _ => None,
            })
            .collect();
        // The `result` after it bills the summary's cost and reads no context.
        assert_eq!(left, [(Some(2_973), true), (None, false)]);
        assert!(
            !compacted
                .iter()
                .any(|event| matches!(event, AgentEvent::Error { .. }))
        );
        assert!(matches!(
            compacted.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            })
        ));

        let refused = events(ClaudeStreamParser::for_compaction(), nothing);
        assert!(matches!(
            &refused[refused.len() - 2..],
            [
                AgentEvent::Error { code, message, .. },
                AgentEvent::TurnFinished { reason: TurnFinishReason::Completed, .. },
            ] if code == NOTHING_TO_COMPACT && message == "No messages to compact"
        ));
        let failed = nothing.replace(
            "Error: No messages to compact",
            "Error during compaction: Could not compact",
        );
        let failed = events(ClaudeStreamParser::for_compaction(), &failed);
        assert!(matches!(
            &failed[failed.len() - 2..],
            [
                AgentEvent::Error { code, .. },
                AgentEvent::TurnFinished { reason: TurnFinishReason::Error, .. },
            ] if code == COMPACTION_FAILED
        ));
        // A `/compact` typed as a prompt keeps Claude Code's own words as its answer.
        assert!(
            !events(ClaudeStreamParser::new(), nothing)
                .iter()
                .any(|event| matches!(event, AgentEvent::Error { .. }))
        );
    }

    #[test]
    fn claude_code_says_where_it_compacts_and_what_a_compaction_cannot_free() {
        let init = |version: &str| {
            json!({"type": "system", "subtype": "init", "claude_code_version": version}).to_string()
        };
        for (version, asked) in [
            ("2.1.357", false),
            ("2.1.358", true),
            ("2.2.0", true),
            ("next", false),
        ] {
            let mut parser = ClaudeStreamParser::new();
            assert!(parser.take_context_question().is_none());
            parser.parse_line(&init(version)).unwrap();
            assert_eq!(parser.take_context_question().is_some(), asked, "{version}");
            assert!(parser.take_context_question().is_none());
        }

        let mut parser = ClaudeStreamParser::new();
        let mut answer = |enabled: bool| {
            let answer = json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": "momo-context", "response": {
                    "isAutoCompactEnabled": enabled, "autoCompactThreshold": 967_000,
                    "categories": [
                        {"id": "system_prompt", "kind": "used", "tokens": 3_000},
                        {"id": "system_tools", "kind": "used", "tokens": 9_000},
                        {"id": "system_tools_deferred", "kind": "deferred", "tokens": 7_000},
                        {"id": "skills", "kind": "used", "tokens": 500},
                        {"id": "messages", "kind": "used", "tokens": 80_000},
                    ],
                },
            }});
            match parser.parse_line(&answer.to_string()).unwrap().as_slice() {
                [AgentEvent::Usage { usage }] => {
                    assert_eq!((usage.context_tokens, usage.context_window), (None, None));
                    usage.compact_at
                }
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(answer(true), Some(967_000));
        assert_eq!(answer(false), Some(0));
        let fixed = parser.fixed_tokens();
        assert_eq!(fixed, 12_000);

        // The `/compact` turn's own process adds what the last one said.
        let mut compaction = ClaudeStreamParser::for_compaction().with_fixed_tokens(fixed);
        let left = include_str!("../backends/fixtures/claude/compact.ndjson")
            .lines()
            .flat_map(|line| compaction.parse_line(line).unwrap())
            .find_map(|event| match event {
                AgentEvent::Usage { usage } => usage.context_tokens,
                _ => None,
            });
        assert_eq!(left, Some(14_973));
    }

    #[test]
    fn a_subagents_calls_count_but_never_read_as_the_conversations_context() {
        let mut parser = ClaudeStreamParser::new();
        let usages = usages_of(
            &mut parser,
            &[
                r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","usage":{"input_tokens":50000,"output_tokens":1}}}}"#,
                r#"{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":40}}}"#,
                r#"{"type":"stream_event","parent_tool_use_id":"toolu_task","event":{"type":"message_start","message":{"id":"sub1","usage":{"input_tokens":3000,"output_tokens":1}}}}"#,
                r#"{"type":"stream_event","parent_tool_use_id":"toolu_task","event":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":10}}}"#,
                r#"{"type":"result","subtype":"success","is_error":false,"num_turns":2,"usage":{"input_tokens":53000,"output_tokens":50}}"#,
            ],
        );
        assert_eq!(summed(&usages), (53_000, 50, 0, 0));
        assert!(
            usages
                .iter()
                .filter_map(|u| u.context_tokens)
                .all(|ctx| ctx >= 50_000)
        );
        assert_eq!(usages.last().unwrap().context_tokens, Some(50_040));
        // A single call without an occupancy is still said to be one, and whose.
        assert_eq!(
            usages
                .iter()
                .filter(|u| u.input_tokens > 0)
                .map(|u| u.scope)
                .collect::<Vec<_>>(),
            [Some(UsageScope::Request), Some(UsageScope::Subagent)]
        );
    }

    #[test]
    fn the_window_falls_back_to_the_model_that_read_the_most() {
        let models = json!({
            "claude-haiku-4-5": {"inputTokens": 900, "contextWindow": 200000},
            "claude-sonnet-4-6[1m]": {"inputTokens": 40, "cacheReadInputTokens": 90000, "contextWindow": 1000000}
        });
        let models = models.as_object().unwrap();
        assert_eq!(main_model_window(models, None), Some(1_000_000));
        assert_eq!(
            main_model_window(models, Some("claude-sonnet-4-6")),
            Some(1_000_000)
        );
        assert_eq!(
            main_model_window(models, Some("claude-haiku-4-5")),
            Some(200_000)
        );
    }

    #[test]
    fn parses_streaming_claude_turn_without_duplicating_final_assistant_blocks() {
        let mut parser = ClaudeStreamParser::new();

        let init = r#"{"type":"system","subtype":"init","session_id":"sess-42","model":"claude-sonnet-4-6"}"#;
        let evs = parser.parse_line(init).unwrap();
        assert_eq!(
            evs,
            vec![AgentEvent::SessionStateChanged {
                state: SessionLifecycleState::Ready,
                detail: Some("claude-sonnet-4-6".to_owned()),
            }]
        );
        assert_eq!(parser.session_id(), Some("sess-42"));

        let msg_start = r#"{"type":"stream_event","session_id":"sess-42","event":{"type":"message_start","message":{"id":"msg_1","model":"claude-sonnet-4-6","usage":{"input_tokens":120,"cache_read_input_tokens":30}}}}"#;
        let evs = parser.parse_line(msg_start).unwrap();
        assert_eq!(evs.len(), 2);
        assert!(matches!(
            &evs[0],
            AgentEvent::TurnStarted {
                turn_id: Some(id),
                model: Some(model),
                resume_handle: Some(handle),
            } if id == "msg_1" && model == "claude-sonnet-4-6" && handle.native_id == "sess-42"
        ));

        let thinking = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Inspecting Cargo.toml"}}}"#;
        assert_eq!(
            parser.parse_line(thinking).unwrap(),
            vec![AgentEvent::ThinkingDelta {
                text: "Inspecting Cargo.toml".to_owned(),
                block_index: Some(0),
            }]
        );

        let text = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Checking..."}}}"#;
        assert_eq!(
            parser.parse_line(text).unwrap(),
            vec![AgentEvent::TextDelta {
                text: "Checking...".to_owned(),
                block_index: Some(1),
            }]
        );

        let tool_start = r#"{"type":"stream_event","event":{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"Read"}}}"#;
        assert_eq!(
            parser.parse_line(tool_start).unwrap(),
            vec![AgentEvent::ToolCallStarted {
                call_id: "toolu_1".to_owned(),
                name: "Read".to_owned(),
                arguments: None,
            }]
        );

        let tool_delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"Cargo.toml\"}"}}}"#;
        assert_eq!(
            parser.parse_line(tool_delta).unwrap(),
            vec![AgentEvent::ToolCallDelta {
                call_id: "toolu_1".to_owned(),
                arguments_delta: Some("{\"path\":\"Cargo.toml\"}".to_owned()),
                output_delta: None,
            }]
        );

        // Complete assistant echo for the same message must NOT duplicate already-streamed items.
        let assistant_echo = r#"{"type":"assistant","session_id":"sess-42","message":{"id":"msg_1","role":"assistant","content":[{"type":"thinking","thinking":"Inspecting Cargo.toml"},{"type":"text","text":"Checking..."},{"type":"tool_use","id":"toolu_1","name":"Read","input":{"path":"Cargo.toml"}}]}}"#;
        // The echo repeats no thinking or text; it reports the streamed call whole, once, so the call runs.
        assert_eq!(
            parser.parse_line(assistant_echo).unwrap(),
            vec![AgentEvent::ToolCallStarted {
                call_id: "toolu_1".to_owned(),
                name: "Read".to_owned(),
                arguments: Some(Box::new(json!({ "path": "Cargo.toml" }))),
            }]
        );

        let tool_result = r#"{"type":"user","session_id":"sess-42","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":[{"type":"text","text":"[workspace]"}],"is_error":false}]}}"#;
        assert_eq!(
            parser.parse_line(tool_result).unwrap(),
            vec![AgentEvent::ToolCallFinished {
                call_id: "toolu_1".to_owned(),
                name: Some("Read".to_owned()),
                output: Some("[workspace]".to_owned()),
                is_error: false,
            }]
        );

        let result = r#"{"type":"result","subtype":"success","is_error":false,"session_id":"sess-42","total_cost_usd":0.012,"usage":{"input_tokens":120,"output_tokens":55,"cache_read_input_tokens":30}}"#;
        let evs = parser.parse_line(result).unwrap();
        assert_eq!(evs.len(), 2);
        assert!(matches!(
            &evs[0],
            AgentEvent::Usage { usage } if usage.output_tokens == 55 && usage.cost_usd == Some(0.012)
        ));
        assert!(matches!(
            &evs[1],
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                resume_handle: Some(handle),
                ..
            } if handle.native_id == "sess-42"
        ));
    }

    #[test]
    fn only_momos_current_and_legacy_ui_calls_wait_for_the_person() {
        for (name, waits) in [
            ("mcp__momo__momo_ui", true),
            ("mcp__momo__momo_a2ui", true),
            ("mcp__other__momo_ui", false),
            ("mcp__momo__momo_ui_extra", false),
        ] {
            let mut parser = ClaudeStreamParser::new();
            let start = json!({"type":"assistant","message":{"id":"m","role":"assistant","content":[
                {"type":"tool_use","id":"t","name":name,"input":{}}
            ]}});
            parser.parse_line(&start.to_string()).unwrap();
            assert_eq!(parser.waits_on_person(), waits, "{name}");
            let result = json!({"type":"user","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"t","content":"pressed"}
            ]}});
            parser.parse_line(&result.to_string()).unwrap();
            assert!(!parser.waits_on_person());
        }
    }

    #[test]
    fn parses_permission_control_request_and_rejects_invalid_json() {
        let mut parser = ClaudeStreamParser::new();
        let req = r#"{"type":"control_request","request_id":"perm-9","request":{"subtype":"can_use_tool","tool_name":"Bash","description":"Run cargo fmt","input":{"command":"cargo fmt --check"}}}"#;
        let evs = parser.parse_line(req).unwrap();
        assert_eq!(
            evs,
            vec![
                AgentEvent::ApprovalRequested {
                    request_id: "perm-9".to_owned(),
                    tool_name: Some("Bash".to_owned()),
                    summary: "Run cargo fmt".to_owned(),
                    kind: ApprovalKind::CommandExecution,
                    payload: Some(Box::new(json!({ "command": "cargo fmt --check" }))),
                },
                AgentEvent::SessionStateChanged {
                    state: SessionLifecycleState::WaitingForApproval,
                    detail: Some("Bash".to_owned()),
                },
            ]
        );

        assert!(parser.parse_line("   ").unwrap().is_empty());
        assert_eq!(
            parser.parse_line("not json").unwrap_err().code(),
            "protocol"
        );
        assert_eq!(parser.parse_line("[1, 2]").unwrap_err().code(), "protocol");
    }

    /// Claude Code 2.1.337, captured: a `run_in_background` shell, the reply "started" and its `result`, then the task's
    /// notification, a second reply in the same process and its `result`. The turn ends once, at the second `result`:
    /// a finish at the first let the reply after it reopen a run in the tab whose end the lane then refused (the tab
    /// showed running forever).
    #[test]
    fn a_result_while_a_background_task_runs_ends_the_turn_only_after_claude_replies_to_it() {
        let capture = include_str!("../backends/fixtures/claude/background_task.ndjson");
        let mut parser = ClaudeStreamParser::new();
        let mut finishes = Vec::new();
        let mut held_at = None;
        let lines: Vec<&str> = capture.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let events = parser.parse_line(line).unwrap();
            if line.contains(r#""type":"result""#) && held_at.is_none() {
                held_at = Some(index);
                assert!(parser.holds_finish(), "the first result waits for the task");
                assert!(parser.has_background_tasks());
            }
            for event in events {
                if let AgentEvent::TurnFinished { reason, .. } = event {
                    finishes.push((index, reason));
                }
            }
        }
        assert_eq!(
            finishes,
            vec![(lines.len() - 1, TurnFinishReason::Completed)]
        );
        assert!(!parser.holds_finish());
        assert!(!parser.has_background_tasks());
    }

    /// Claude Code 2.1.340, captured: a `--resume` of a conversation whose background shell the previous process left
    /// running (Momo restarted). Claude Code tells the stopped task's notice, ends it with a `result` of no model turn,
    /// then takes the new prompt in the same process. The turn ends once, at the prompt's own `result`: ended at the
    /// first, the reply was refused by the lane and the turn's end told the previous turn's answer as the new one's.
    #[test]
    fn a_resumed_conversation_s_stopped_task_notice_does_not_end_the_prompt_s_turn() {
        let capture = include_str!("../backends/fixtures/claude/resume_after_stopped_task.ndjson");
        let mut parser = ClaudeStreamParser::new();
        let mut seen = Vec::new();
        let lines: Vec<&str> = capture.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            for event in parser.parse_line(line).unwrap() {
                match event {
                    AgentEvent::TurnFinished { reason, .. } => {
                        seen.push((index, format!("{reason:?}")))
                    }
                    AgentEvent::TextDelta { text, .. } => seen.push((index, text)),
                    _ => {}
                }
            }
        }
        assert_eq!(
            seen,
            vec![
                (lines.len() - 2, "second-answer".to_owned()),
                (
                    lines.len() - 1,
                    format!("{:?}", TurnFinishReason::Completed)
                ),
            ]
        );
        assert!(!parser.holds_finish());

        // A stream that closes after the notice's `result` still ends the turn, once.
        let mut parser = ClaudeStreamParser::new();
        for line in &lines[..3] {
            assert!(
                !parser
                    .parse_line(line)
                    .unwrap()
                    .iter()
                    .any(|e| matches!(e, AgentEvent::TurnFinished { .. }))
            );
        }
        assert!(parser.take_held_finish().is_some());
        assert!(parser.take_held_finish().is_none());

        // A prompt that runs no model turn without a notice before it (a local command) still ends at its `result`.
        let mut parser = ClaudeStreamParser::new();
        let events = parser
            .parse_line(r#"{"type":"result","subtype":"success","is_error":false,"num_turns":0,"result":""}"#)
            .unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnFinished { .. }))
        );
    }

    /// Claude Code 2.1.340, captured: `ScheduleWakeup` (60 s), the reply "scheduled" and its `result`, then the wake-up
    /// fires in the same process (`command_lifecycle` started) and its prompt is answered with a second `result`. The
    /// turn ends once, after that reply; until the wake-up fires it is pending and its delay is the one Claude Code said.
    #[test]
    fn a_scheduled_wakeup_holds_the_turn_until_its_prompt_is_answered() {
        let capture = include_str!("../backends/fixtures/claude/schedule_wakeup.ndjson");
        let mut parser = ClaudeStreamParser::new();
        let mut finishes = 0;
        let mut results = 0;
        let mut changes = Vec::new();
        for line in capture.lines() {
            let events = parser.parse_line(line).unwrap();
            if let Some(change) = parser.take_wakeup_change() {
                changes.push(change);
            }
            finishes += events
                .iter()
                .filter(|event| matches!(event, AgentEvent::TurnFinished { .. }))
                .count();
            if line.contains(r#""type":"result""#) {
                results += 1;
                if results == 1 {
                    assert_eq!(finishes, 0, "the first result waits for the wake-up");
                    assert!(parser.holds_finish());
                    assert!(parser.has_pending_wakeup());
                }
            }
        }
        assert_eq!(results, 2);
        assert_eq!(finishes, 1);
        assert_eq!(
            changes,
            vec![Some(std::time::Duration::from_secs(60)), None],
            "set to Claude Code's own delay, then fired"
        );
        assert!(!parser.holds_finish());
        assert!(!parser.has_pending_wakeup());
    }

    /// A `ScheduleWakeup` the tool refused sets nothing; `stop: true` cancels the pending one; a result without its
    /// "(in Ns)" falls back to the asked delay clamped to Claude Code's 60..=3600 s.
    #[test]
    fn a_wakeup_is_set_only_by_a_call_that_took_and_stop_cancels_it() {
        use std::time::Duration;
        let call = |id: &str, input: &str| {
            format!(
                r#"{{"type":"assistant","message":{{"id":"m-{id}","role":"assistant","content":[{{"type":"tool_use","id":"{id}","name":"ScheduleWakeup","input":{input}}}]}}}}"#
            )
        };
        let result = |id: &str, text: &str, is_error: bool| {
            format!(
                r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{id}","content":"{text}","is_error":{is_error}}}]}}}}"#
            )
        };
        let mut parser = ClaudeStreamParser::new();
        parser
            .parse_line(&call("w1", r#"{"delaySeconds":1817}"#))
            .unwrap();
        parser.parse_line(&result("w1", "refused", true)).unwrap();
        assert!(!parser.has_pending_wakeup());
        assert_eq!(parser.take_wakeup_change(), None);

        parser
            .parse_line(&call("w2", r#"{"delaySeconds":99999}"#))
            .unwrap();
        parser
            .parse_line(&result("w2", "Next wakeup scheduled", false))
            .unwrap();
        assert_eq!(
            parser.take_wakeup_change(),
            Some(Some(Duration::from_secs(3600)))
        );

        parser
            .parse_line(&call("w3", r#"{"delaySeconds":1817}"#))
            .unwrap();
        parser
            .parse_line(&result(
                "w3",
                "Next wakeup scheduled for 07:01:00 (in 1817s).",
                false,
            ))
            .unwrap();
        assert_eq!(
            parser.take_wakeup_change(),
            Some(Some(Duration::from_secs(1817)))
        );

        parser.parse_line(&call("w4", r#"{"stop":true}"#)).unwrap();
        parser.parse_line(&result("w4", "stopped", false)).unwrap();
        assert_eq!(parser.take_wakeup_change(), Some(None));
        assert!(!parser.has_pending_wakeup());
        let finished = parser
            .parse_line(
                r#"{"type":"result","subtype":"success","is_error":false,"session_id":"s"}"#,
            )
            .unwrap();
        assert!(
            finished
                .iter()
                .any(|event| matches!(event, AgentEvent::TurnFinished { .. })),
            "nothing pending: the result ends the turn"
        );
    }

    /// A stream that ends while a background task still runs hands its held finish to the reader, once.
    #[test]
    fn a_held_finish_is_taken_once_when_the_stream_ends_before_the_reply() {
        let mut parser = ClaudeStreamParser::new();
        parser
            .parse_line(r#"{"type":"system","subtype":"task_started","task_id":"bg1","is_backgrounded":true}"#)
            .unwrap();
        let events = parser
            .parse_line(
                r#"{"type":"result","subtype":"success","is_error":false,"session_id":"s"}"#,
            )
            .unwrap();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnFinished { .. }))
        );
        assert!(matches!(
            parser.take_held_finish(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            })
        ));
        assert!(parser.take_held_finish().is_none());
        // A foreground task (no `is_backgrounded`) holds nothing.
        let mut parser = ClaudeStreamParser::new();
        parser
            .parse_line(r#"{"type":"system","subtype":"task_started","task_id":"t1"}"#)
            .unwrap();
        let events = parser
            .parse_line(r#"{"type":"result","subtype":"success","is_error":false}"#)
            .unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnFinished { .. }))
        );
    }

    #[test]
    fn failed_result_reports_structured_errors_and_errors_arrays() {
        for line in [
            r#"{"type":"result","is_error":true,"result":"","errors":["Add credits to continue."]}"#,
            r#"{"type":"result","is_error":true,"error":{"code":"insufficient_quota","message":"Add credits to continue."}}"#,
        ] {
            let events = ClaudeStreamParser::new().parse_line(line).unwrap();
            assert!(events.iter().any(|e| matches!(e, AgentEvent::Error { message, .. } if message == "Add credits to continue.")));
        }
    }

    #[test]
    fn normalizes_rate_limit_event_resets_and_429_rate_limit_errors() {
        let mut parser = ClaudeStreamParser::new();
        let rl = r#"{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","status":"rejected","utilization":1.0,"resetsAt":1800000000}}"#;
        let evs = parser.parse_line(rl).unwrap();
        assert_eq!(evs.len(), 1);
        match &evs[0] {
            AgentEvent::Error { code, message, .. } => {
                assert_eq!(code, "account_quota_exhausted");
                assert_eq!(
                    crate::agent::turn_state::resets_at_ms(message),
                    Some(1_800_000_000_000)
                );
            }
            other => panic!("expected Error, got {other:?}"),
        }

        // Subsequent 429 rate_limit_error in result carries normalized code and reset timestamp.
        let res = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"API Error: 429 rate_limit_error: too many requests"}"#;
        let evs = parser.parse_line(res).unwrap();
        assert!(evs.iter().any(|ev| matches!(
            ev,
            AgentEvent::Error { code, message, .. }
                if code == "rate_limit_error"
                    && crate::agent::turn_state::resets_at_ms(message) == Some(1_800_000_000_000)
        )));

        // Stream-level 429 rate_limit_error without prior rate_limit_event still emits rate_limit_error.
        let stream_rl = r#"{"type":"stream_event","event":{"type":"error","error":{"type":"rate_limit_error","message":"429 Too Many Requests"}}}"#;
        let evs = parser.parse_line(stream_rl).unwrap();
        assert!(matches!(
            &evs[0],
            AgentEvent::Error { code, retryable: true, .. } if code == "rate_limit_error"
        ));
    }
}
