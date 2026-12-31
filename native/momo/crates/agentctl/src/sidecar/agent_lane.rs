//! Backend-neutral [`AgentAdapter`] dispatch helper for [`super::lane::Lane`].
//!
//! Legacy tabs (`backend == BackendId::Omp`) keep the full OMP sidecar/gui-bridge path in `lane.rs`
//! with zero behavior change. Tabs configured for a **Provider CLI** (`claude_code`, `codex`,
//! `antigravity`) or **Direct LLM API** (`anthropic`, `openai`, `openrouter`, `openai_compatible`)
//! run through this module via [`AdapterRegistry`], emitting normalized `sidecar.agentEvent`
//! payloads and persisting [`ResumeHandle`] across `sidecar.sleep` / `sidecar.wake`.

mod compact;
mod context;
pub(super) mod goal;
mod home;
pub(super) use home::StockTurn;
mod image_refs;
pub(super) mod mail;
mod memory;
mod queue;
pub(super) mod stall;
mod turn_scope;
pub(super) use queue::QueuedPrompt;

use crate::agent::concrete_model;
use crate::relock::Relock;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc, watch};

use super::auto_title::{SessionTitle, TitleCancel, TitleJob, TitleSource, TitleTarget, TitleTask};
use crate::agent::backends::antigravity::awaiting_activity_input;
use crate::agent::backends::context_compiler;
use crate::agent::speed::{self, SpeedMode, SpeedSupport};
use crate::agent::turn_state::{
    CompactionChange, DETAIL_COMPACTED, DETAIL_COMPACTING, TurnCapabilities, TurnObserver,
};
use crate::agent::types::streams_tool_arguments;
use crate::agent::user_mcp::{UserMcp, UserMcpSource};
use crate::agent::{
    AdapterRegistry, AgentAdapter, AgentCapabilities, AgentError, AgentEvent, AgentEventStream,
    AgentSession, ApprovalDecision, ApprovalMode, BackendId, BackendKind, DirectApiConfig,
    ResumeHandle, SessionSpec, TurnAttachment, TurnFinishReason, TurnInput,
};
use crate::agentctl::service::{AgentControl, a2ui};
use crate::control::session::{Binding, OutputModeChange};
use crate::server::Fault;

/// Live non-OMP session running inside a tab lane.
pub(super) struct ActiveAgent {
    pub adapter: Arc<dyn AgentAdapter>,
    /// The adapter's id of the session (`AgentSession::id`).
    pub session_id: String,
    pub session: Arc<AsyncMutex<AgentSession>>,
    pub pid: Option<u32>,
    pub capabilities: AgentCapabilities,
    pub streaming: Arc<AtomicBool>,
}

/// Launch and lazy reconnect must select the same conversation, including
/// providers whose resume handshake differs from a new session.
async fn open_adapter(
    adapter: &dyn AgentAdapter,
    mut spec: SessionSpec,
) -> Result<AgentSession, AgentError> {
    crate::agent::backends::detect::with_workspace_tool_env(&spec.cwd, &mut spec.env).await;
    match spec.resume.clone() {
        Some(handle) if handle.backend == adapter.id() => adapter.resume(handle, spec).await,
        _ => adapter.start(spec).await,
    }
}

/// Deferred `set_model` account-switch caller reply owned by [`super::lane::Lane::on_agent_started`]
/// so `set_model` replies `success` ONLY AFTER final attachment commits (R9 P1-2: never replying
/// success when target-account disable or epoch mismatch rejects final attachment!).
pub(super) struct PendingSwitchReply {
    pub seq: u64,
    pub reply: Option<super::lane::StockReply>,
    pub response_payload: Value,
}

/// Account/backend metadata committed onto [`AgentBackend`] ONLY after a replacement adapter
/// starts cleanly (R8 P1-8: prevents failed replacement starts from corrupting active account state).
pub(super) struct CommittedAccountSwitch {
    pub account_id: String,
    pub backend: BackendId,
    pub model: String,
    pub sub_provider: Option<String>,
    pub isolated_env: BTreeMap<String, String>,
    pub direct_api: Option<DirectApiConfig>,
}

/// Result delivered back to the lane once `AgentAdapter::start` or `resume` finishes.
pub(super) struct StartedAgent {
    pub adapter: Arc<dyn AgentAdapter>,
    pub session: AgentSession,
    pub events: Option<AgentEventStream>,
    pub history: Vec<Value>,
    /// Present when this start came from a deferred account switch; committed strictly on success.
    pub committed_switch: Option<Box<CommittedAccountSwitch>>,
}

/// Result of calling `AgentAdapter::hibernate` when a non-OMP lane enters `asleep`.
#[derive(Debug)]
pub(super) struct HibernatedAgent {
    /// `None` for a session that never had a turn: there is nothing to resume, and waking opens a
    /// new conversation.
    pub handle: Option<ResumeHandle>,
}

/// Result of dispatching a stock RPC command against a non-OMP [`AgentBackend`].
#[derive(Debug)]
pub(super) enum DispatchOutcome {
    /// Answered synchronously (e.g. `get_state`, `get_transcript_page`).
    Immediate(Value),
    /// Executed asynchronously; the spawned task will deliver [`super::lane::Msg::AgentCommandDone`].
    Deferred,
}

/// One approval card open in the tab, waiting for the person.
#[derive(Debug, Clone)]
struct OpenApproval {
    /// The backend's own id of the request it holds.
    request_id: String,
    /// The card's "for this session" option, when the backend offers one for this request.
    session_option: Option<String>,
    /// The action kind requested, re-checked against active policy at response time (B3).
    kind: crate::agent::ApprovalKind,
}

/// A deferred Momo request, distinct from a tool approval held by the provider.
struct OpenControlCard {
    command: &'static str,
    seq: u64,
    req_id: String,
    generation: u64,
    inbox: mpsc::UnboundedSender<super::lane::Msg>,
    reply: Option<tokio::sync::oneshot::Sender<Result<(), Fault>>>,
}

/// A Direct API account's endpoint when it has a custom base URL (the adapter finds the key by the account).
fn account_api_config(backend: BackendId, base_url: Option<String>) -> Option<DirectApiConfig> {
    let BackendId::DirectApi(provider) = backend else {
        return None;
    };
    base_url.map(|url| DirectApiConfig {
        provider,
        base_url: Some(url),
        api_key_env: None,
        max_output_tokens: None,
        max_tool_rounds: None,
    })
}

/// Card ids unique across lanes and lane restarts of this process, and across app restarts (the
/// process's start time): a stale answer to an earlier card can never match a new one.
fn next_card_id(session_id: &str) -> String {
    static EPOCH: std::sync::LazyLock<u128> = std::sync::LazyLock::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis())
    });
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    format!("{session_id}:approval:{}-{seq}", *EPOCH)
}

/// Stock's approval `select` words (`src/shared/tool-approval.ts`): the title's first line names
/// the tool after this prefix, and the options end with Deny.
const APPROVAL_TITLE_PREFIX: &str = "Allow tool: ";
const APPROVE_ONCE: &str = "Approve";
const APPROVE_DENY: &str = "Deny";

use crate::agent::journal::{
    JournalStore, RESTART_TURN_MARKER, RESTART_TURN_PROMPT, RETRY_TURN_MARKER, RETRY_TURN_PROMPT,
    image_reference_len, usable_session_title,
};

fn interrupted_turn(generation: u64, turn_gen: u64, turn_id: String) -> super::lane::Msg {
    super::lane::Msg::AgentEvent {
        generation,
        turn_gen: Some(turn_gen),
        event: Box::new(AgentEvent::TurnFinished {
            turn_id: Some(turn_id),
            reason: TurnFinishReason::Interrupted,
            resume_handle: None,
        }),
    }
}

struct PreparedContext {
    recovery: Option<super::handoff::PreparedRecovery>,
    memory: Option<memory::Prepared>,
    work: Option<memory::Work>,
    home: Option<home::Prepared>,
}

impl PreparedContext {
    async fn prepare(
        recovery: Option<super::handoff::Recovery>,
        memory: Option<memory::Request>,
        work: Option<memory::Work>,
        home: Option<home::Request>,
    ) -> Self {
        let (recovery, memory, home) = tokio::join!(
            async { recovery?.prepare_note().await },
            memory::prepare(memory),
            home::prepare(home)
        );
        Self {
            recovery,
            memory,
            work,
            home,
        }
    }

    // Synchronous at the send boundary. Neither check reads the worktree or MEMORY.md.
    fn inject(self, input: &mut TurnInput) -> context_compiler::TurnReference {
        if let Some(note) = self.recovery.and_then(|recovery| recovery.current()) {
            context_compiler::append_turn_context(input, &note);
        }
        if let Some(memory) = self.memory {
            memory.inject(input);
        }
        if let Some(work) = self.work {
            work.inject(input);
        }
        self.home.map(home::Prepared::inject).unwrap_or_default()
    }
}

/// Provider journals keep the user input, not its system instructions. Carry
/// just the route marker in the existing hidden bot note so every adapter can
/// replay the same activity without copying procedures to the user message.
fn include_skill_context(
    input: &mut TurnInput,
    context: &str,
    index_len: usize,
) -> Option<Vec<String>> {
    let names = AgentControl::routed_skill_names(context);
    let mut procedures = context;
    if names.is_some()
        && let Some((marker, rest)) = context.split_once('\n')
    {
        let (body, digest) = super::bot_rules::split_note(&input.prompt);
        let note = match digest {
            Some(text) => format!("{marker}\n{}", text.trim_end_matches('\n')),
            None => marker.to_owned(),
        };
        input.prompt = format!("{body}\n\n{}", super::bot_rules::note(&note));
        procedures = rest;
    }
    let (index, guidance) = procedures
        .split_at_checked(index_len)
        .unwrap_or(("", procedures));
    let guidance = guidance.strip_prefix('\n').unwrap_or(guidance);
    context_compiler::route(input, index, guidance);
    names
}

/// Undo only the exact skill marker added by include_skill_context. The
/// caller must still match the original input against a delivery receipt.
pub(crate) fn routed_assignment(text: &str) -> Option<&str> {
    let (body, note) = super::bot_rules::split_note(text);
    let marker = note?.strip_suffix('\n')?;
    (!marker.contains('\n')
        && AgentControl::routed_skill_names(marker).is_some()
        && !body.is_empty()
        && text.ends_with("</momo-bot-note>"))
    .then_some(body)
}

/// The prefix of a backward transcript cursor that names the row its page began with (`transcript_page`).
const OLDER_THAN: &str = "agent-before:";

fn routed_skills_message(entry_id: String, timestamp: u64, names: Vec<String>) -> Value {
    json!({
        "role": "custom", "customType": "momo-routed-skills", "display": false,
        "content": "", "details": { "names": names }, "entryId": entry_id, "timestamp": timestamp,
    })
}

fn user_text_mut(msg: &mut Value) -> Option<&mut Value> {
    match msg.get_mut("content")? {
        Value::Array(blocks) => blocks
            .iter_mut()
            .find(|block| block["type"] == "text")?
            .get_mut("text"),
        text @ Value::String(_) => Some(text),
        _ => None,
    }
}

/// A user row's text without what this lane wrapped around it on its way to the backend (the worker contract ahead
/// of it, the bot note after it): the rows a resume or a journal reads back hold the message as it was sent. The
/// pictures too are the ones the person attached.
fn without_lane_wrappers(mut msg: Value) -> Value {
    let Some(raw) = user_text_mut(&mut msg).and_then(|text| text.as_str().map(str::to_owned))
    else {
        return msg;
    };
    let kept = super::bot_rules::owner_words(&raw);
    if kept.len() == raw.len() {
        return msg;
    }
    if let Some(text) = user_text_mut(&mut msg) {
        *text = Value::String(kept.to_owned());
    }
    if let (_, Some(note)) = super::bot_rules::split_note(&raw)
        && let Some(blocks) = msg["content"].as_array_mut()
    {
        as_attached(blocks, note);
    }
    msg
}

/// Undoes in a row's blocks what the core's note on a turn's media says it did (`core/src/pool/turn_media.rs`, whose
/// lines these are): a video's picture of moments goes, and a smaller copy names its original, as the page does for a
/// row that still has its note (`src/renderer/lib/prompt-media.ts`).
fn as_attached(blocks: &mut Vec<Value>, note: &str) {
    let Some((_, lines)) = note.split_once("Attached media (added by Momo, not typed):\n") else {
        return;
    };
    let mut originals = HashMap::new();
    let mut added = HashSet::new();
    for line in lines.lines() {
        if let Some(line) = line.strip_prefix("- Picture ") {
            let copy = line.split_once(" is a smaller copy. Original: \"");
            if let Some((place, (path, _))) = copy.and_then(|(place, rest)| {
                Some((place.parse::<usize>().ok()?, rest.split_once('"')?))
            }) {
                originals.insert(place, path);
            }
        } else if let Some(line) = line.strip_prefix("- Video \"")
            && let Some((_, shown)) = line.split_once("). Picture ")
            && let Some((place, _)) = shown.split_once(" shows ")
            && let Ok(place) = place.parse::<usize>()
        {
            added.insert(place);
        }
    }
    let mut place = 0;
    blocks.retain_mut(|block| {
        if block["type"] != "image" {
            return true;
        }
        place += 1;
        if let Some(path) = originals.get(&place) {
            block["path"] = (*path).into();
        }
        !added.contains(&place)
    });
}

/// A stored conversation's rows as the lane that reopens it would show them ([`AgentTranscriptBridge::hydrate_history`]).
/// Without ids: a lane counts them from the journal's first row, which a reader of its end has not seen.
pub(crate) fn stored_rows(messages: Vec<Value>) -> Vec<Value> {
    let mut lane = AgentTranscriptBridge::default();
    lane.hydrate_history("", messages);
    for row in &mut lane.history {
        if let Some(fields) = row.as_object_mut() {
            fields.remove("entryId");
        }
    }
    lane.history
}

pub(super) fn normalize_continuation_entry(msg: Value) -> Value {
    if msg["role"] != "user" {
        return msg;
    }
    let msg = without_lane_wrappers(msg);
    let text = msg
        .pointer("/content/0/text")
        .or_else(|| msg.get("content"))
        .and_then(Value::as_str);
    let Some(text) = text else {
        return msg;
    };
    let (custom_type, display, details, body) =
        if let Some(body) = text.strip_prefix(RESTART_TURN_MARKER) {
            (
                "momo-restart-turn",
                true,
                json!({ "jobs": [], "turn": true }),
                body,
            )
        } else if let Some(body) = text.strip_prefix(RETRY_TURN_MARKER) {
            ("momo-retry-turn", false, json!({ "retry": true }), body)
        } else {
            return msg;
        };
    let mut out = json!({
        "role": "custom",
        "customType": custom_type,
        "content": body,
        "display": display,
        "details": details,
    });
    if let Some(ts) = msg.get("timestamp") {
        out["timestamp"] = ts.clone();
    }
    if let Some(entry_id) = msg.get("entryId") {
        out["entryId"] = entry_id.clone();
    }
    out
}

fn last_transcript_message_interrupted(history: &[Value]) -> bool {
    let Some(last) = history.iter().rev().find(|msg| {
        matches!(
            msg["role"].as_str(),
            Some("user" | "assistant" | "toolResult")
        )
    }) else {
        return false;
    };
    match last["role"].as_str() {
        Some("user" | "toolResult") => true,
        Some("assistant") => {
            matches!(last["stopReason"].as_str(), Some("aborted" | "error"))
                || last["errorMessage"].as_str().is_some_and(|s| !s.is_empty())
                || last["content"].as_array().is_some_and(|blocks| {
                    blocks
                        .iter()
                        .any(|block| block["type"].as_str() == Some("toolCall"))
                })
        }
        _ => false,
    }
}

/// The decision for a request whose answer can no longer reach the backend (withdrawn/cancelled).
fn undeliverable() -> ApprovalDecision {
    ApprovalDecision::Cancelled
}

#[derive(Debug, Clone)]
struct PendingBridgeToolCall {
    call_id: String,
    name: String,
    initial_args: Value,
    raw_args: String,
}

impl PendingBridgeToolCall {
    fn finalized_arguments(&self) -> Value {
        if !self.raw_args.trim().is_empty() {
            match serde_json::from_str::<Value>(&self.raw_args) {
                Ok(parsed) => parsed,
                Err(_) => json!({ "_raw": self.raw_args }),
            }
        } else {
            self.initial_args.clone()
        }
    }
}

enum PromptOrigin<'a> {
    Turn(Option<&'a str>),
    Aside(String),
}

/// A recorded prompt not yet sent as frames, with the turn generation it belongs to: the turn it starts (`prompt`, a
/// `steer` the backend runs as a new turn) or joins (a `steer` the running turn took). `None` while a `steer` has not
/// yet heard which (`AgentTranscriptBridge::assign_prompt_turn`): it goes out with no turn until then.
struct PendingPrompt {
    turn_gen: Option<u64>,
    message: Value,
    // A worker dispatch is not transcript evidence until the adapter accepts it.
    aside_key: Option<String>,
}

/// The last tail sent by reference. The revision is local to this lane, the
/// page fingerprint is safe to compare with a copy kept across lane restarts.
struct PairedTail {
    revision: u64,
    limit: usize,
    version: String,
}

/// Stateful translator mapping normalized non-OMP [`AgentEvent`]s into the standard stock
/// `AgentSessionEvent` transcript frames (`sidecar.frame`) consumed by `main` and the renderer,
/// while maintaining stable per-entry `entryId`s and paginated transcript history for hydration.
#[derive(Default)]
pub(super) struct AgentTranscriptBridge {
    /// The row each picture reference a page handed a paired device was minted from (`image_refs`), so its
    /// `read_image_blob` finds the bytes without hashing every picture of the history.
    image_refs: StdMutex<HashMap<String, String>>,
    paired_tail: StdMutex<Option<PairedTail>>,
    turn_seq: u64,
    turn_active: bool,
    /// The turn generation (`TurnGenState`) of the running turn: an event of a newer one means the person replaced
    /// it (a `prompt` or a `steer` the backend ran as a new turn), and its own end, now stale, is never heard.
    turn_gen: u64,
    /// The running turn's open assistant step. Stock streams one assistant message per model step (its thinking,
    /// text and the calls it makes), ends it before those calls run, then sends each call's result as its own
    /// message; the transcript's live work card is built from those ended steps. The fields below up to
    /// `tool_calls` are the open step's.
    assistant_started: bool,
    message_id: String,
    assistant_entry_id: String,
    timestamp_ms: u64,
    model: Option<String>,
    /// The reasoning effort the lane sent with the turn's prompt (`TurnInput.effort`): the chosen level, or the one
    /// an `auto` chat resolved for this round. It goes on each reply as `thinkingLevel` (the line under a finished turn
    /// names it); `None` when the turn named none, and its replies then carry no key.
    effort: Option<String>,
    text: String,
    thinking: String,
    thinking_index: Option<u32>,
    text_index: Option<u32>,
    /// The open step's calls, not running yet: their arguments may still stream (`toolcall_delta`).
    tool_calls: Vec<PendingBridgeToolCall>,
    /// Steps opened in the running turn (its `messageId`s).
    step_seq: u64,
    /// The last assistant step's timestamp: each step gets a later one, because the renderer tells messages apart
    /// by it (a second message with the same timestamp reads as a replay of the first).
    last_step_ms: u64,
    /// Calls of the running turn whose `tool_execution_start` went out (with the arguments they run with), and
    /// those whose end did.
    running_tools: HashMap<String, Value>,
    ended_tools: HashSet<String>,
    /// Calls of ended steps that have not started running (with their arguments): a step's calls run one at a time,
    /// each when its backend runs it, never all when the step ends.
    declared_tools: HashMap<String, Value>,
    tool_names: HashMap<String, String>,
    /// The running turn's ended steps and tool results, in the order they happened. Each goes into `history` as it
    /// ends, as stock appends a message to its session at `message_end`: a window that opens the tab mid-turn reads
    /// the steps so far and the call running now from `get_transcript_page`.
    turn_messages: Vec<Value>,
    /// The running turn's session scope (its entries' `entryId` prefix).
    turn_scope: String,
    /// The latest event time the bridge saw.
    clock_ms: u64,
    /// The provider's reason and whether it is an explicit limit. A generic CLI exit after a
    /// quota rejection must not replace the reason the worker and its opener need.
    turn_error: Option<(String, bool)>,
    /// Normalized usage JSON (`{ input, output, cacheRead, cacheWrite, cost? }`) of the latest step in the
    /// running turn, attached to finalized assistant messages for `UsageRow` and `ContextUsageDetails`.
    step_usage: Option<Value>,
    /// Prompts recorded (`record_user_message`) but not yet sent as frames. Provider CLIs and the
    /// direct API never echo the person's message, so the bridge sends it itself, as stock omp does,
    /// before anything of the turn it belongs to: a renderer that never hears it commits the reply at
    /// `agent_end` above its still-waiting local echo. Kept across [`Self::reset`].
    pending_users: Vec<PendingPrompt>,
    /// `entryId`s of rows shown while the running turn worked (worker mail that arrived mid-turn): the turn's later
    /// steps go into `history` above them, as the live `agent_end` commit places them, so a reload never reads the
    /// running turn's work and its `NO_REPLY` as the next mail's turn. Only the running turn's: cleared with it.
    mid_turn_rows: Vec<String>,
    /// Prompts sent as frames during the running turn: the head of its `agent_end` commit (already in
    /// `history`, never committed twice). Only the running turn's: taken when it ends.
    turn_users: Vec<Value>,
    history: Vec<Value>,
    next_entry_seq: u64,
    version: u64,
}

impl AgentTranscriptBridge {
    pub(super) fn reset(&mut self) {
        self.turn_active = false;
        self.turn_users.clear();
        self.mid_turn_rows.clear();
        self.assistant_started = false;
        self.message_id.clear();
        self.assistant_entry_id.clear();
        self.timestamp_ms = 0;
        self.text.clear();
        self.thinking.clear();
        self.thinking_index = None;
        self.text_index = None;
        self.tool_calls.clear();
        self.step_seq = 0;
        self.running_tools.clear();
        self.ended_tools.clear();
        self.declared_tools.clear();
        self.tool_names.clear();
        self.turn_messages.clear();
        self.turn_error = None;
        self.step_usage = None;
    }

    /// Records normalized usage JSON for the current or just-closed assistant step so finalized
    /// assistant messages carry `usage` for `UsageRow` and `ContextUsageDetails`.
    fn record_step_usage(&mut self, usage: serde_json::Map<String, Value>) {
        let apply = |slot: &mut Value| {
            if let Some(fields) = slot.as_object_mut() {
                // The figures are replaced, so what they measure goes with them. A cost alone changes neither.
                if usage.contains_key("input") {
                    fields.remove("aggregate");
                }
                fields.extend(usage);
            } else {
                *slot = Value::Object(usage);
            }
        };
        if !self.assistant_started
            && let Some(last) = self
                .turn_messages
                .iter_mut()
                .rev()
                .find(|message| message["role"] == "assistant")
        {
            apply(&mut last["usage"]);
            let entry_id = last["entryId"].clone();
            if let Some(entry) = self
                .history
                .iter_mut()
                .find(|entry| entry["entryId"] == entry_id)
            {
                entry["usage"] = last["usage"].clone();
                self.version += 1;
            }
        } else {
            apply(self.step_usage.get_or_insert(Value::Null));
        }
    }

    /// A new conversation in the same tab (⌘N): nothing of the old one stays, neither its history (handed to the next
    /// backend start, read by a new session's automatic title and by the prompt suggestion) nor a prompt recorded but
    /// not yet sent. Entry ids keep counting, so no id of the old conversation is ever reused.
    pub(super) fn clear_conversation(&mut self) {
        self.reset();
        self.pending_users.clear();
        self.history.clear();
        self.version += 1;
    }

    /// R8 P1-6: Extracts profile-neutral `(role, content)` conversation turns from accumulated
    /// history so a cross-account/cross-runtime switch can hand off prior context onto a fresh
    /// CLI thread or Direct API session after discarding a profile-private resume handle.
    pub(super) fn extract_history_messages(&self) -> Vec<crate::agent::types::HistoryMessage> {
        self.text_history(false)
    }

    /// Handoff drops mail and empty steps. For suggestions that could leave a previous turn's
    /// reply at the end of a silent wake. Require a final answer before dropping those rows.
    pub(super) fn suggestion_history(&self) -> Vec<crate::agent::types::HistoryMessage> {
        if self
            .history
            .last()
            .is_none_or(|row| row["role"] != "assistant")
        {
            return Vec::new();
        }
        self.text_history(true)
    }

    fn text_history(&self, for_suggestions: bool) -> Vec<crate::agent::types::HistoryMessage> {
        let mut out = Vec::new();
        for (index, msg) in self.history.iter().enumerate() {
            let Some(role) = msg.get("role").and_then(Value::as_str) else {
                continue;
            };
            if role != "user" && role != "assistant" {
                continue;
            }
            let content = match msg.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(blocks)) => {
                    let mut parts = Vec::new();
                    for block in blocks {
                        if block.get("type").and_then(Value::as_str) == Some("text")
                            && let Some(text) = block.get("text").and_then(Value::as_str)
                            && !text.trim().is_empty()
                        {
                            parts.push(text);
                        }
                    }
                    // A backend can split a quiet marker between text blocks. Don't
                    // turn that into two apparent words when joining the blocks.
                    if for_suggestions
                        && role == "assistant"
                        && parts.len() > 1
                        && crate::schedules::quiet_result(&parts.concat())
                    {
                        String::new()
                    } else {
                        parts.join("\n")
                    }
                }
                _ => String::new(),
            };
            if !content.trim().is_empty() || (for_suggestions && index + 1 == self.history.len()) {
                out.push(crate::agent::types::HistoryMessage {
                    attribution: (role == "user" && msg["attribution"] == "agent")
                        .then(|| "agent".into()),
                    role: role.to_owned(),
                    content,
                });
            }
        }
        out
    }

    fn alloc_entry_id(&mut self, session_scope: &str) -> String {
        self.next_entry_seq += 1;
        format!("{session_scope}:e-{}", self.next_entry_seq)
    }

    fn commit_entry(&mut self, entry: Value) {
        self.history.push(entry);
        self.version += 1;
    }

    /// A row that is no turn's message (worker mail) goes into `history` as it arrives. While a turn runs, that turn's
    /// later steps stay above it ([`Self::push_turn_message`]).
    pub(super) fn show_between_turns(&mut self, entry: Value) {
        if self.turn_active
            && let Some(id) = entry["entryId"].as_str()
        {
            self.mid_turn_rows.push(id.to_owned());
        }
        self.commit_entry(entry);
    }

    /// An ended step or tool result of the running turn: it goes into `history` now, under the turn's prompts and the
    /// turn's earlier messages, above any prompt recorded for a later turn while it runs and any row shown meanwhile
    /// (a reload reads each reply under the prompt that started it, and a mail under the work done before it came).
    fn push_turn_message(&mut self, message: Value) {
        let at = self
            .history
            .iter()
            .position(|entry| {
                self.pending_users
                    .iter()
                    .any(|prompt| prompt.message["entryId"] == entry["entryId"])
                    || entry["entryId"]
                        .as_str()
                        .is_some_and(|id| self.mid_turn_rows.iter().any(|row| row == id))
            })
            .unwrap_or(self.history.len());
        self.history.insert(at, message.clone());
        self.version += 1;
        self.turn_messages.push(message);
    }

    /// Stock session files can supply inline images, but cannot authorize reads from
    /// another chat's native journal image store.
    pub(super) fn hydrate_stock_history(&mut self, session_scope: &str, mut messages: Vec<Value>) {
        for row in &mut messages {
            if let Some(blocks) = row.get_mut("content").and_then(Value::as_array_mut) {
                blocks.retain(|block| !Self::saved_picture(block));
            }
        }
        self.hydrate_history(session_scope, messages);
    }

    /// Seeds transcript history from persisted adapter messages (e.g. Direct API journal resume)
    /// when the in-memory transcript is empty, assigning deterministic per-entry `entryId`s.
    pub(super) fn hydrate_history(&mut self, session_scope: &str, messages: Vec<Value>) {
        if !self.history.is_empty() || messages.is_empty() {
            return;
        }
        for mut msg in messages {
            if msg.get("entryId").and_then(Value::as_str).is_none() {
                let entry_id = self.alloc_entry_id(session_scope);
                if let Some(obj) = msg.as_object_mut() {
                    obj.insert("entryId".to_owned(), Value::String(entry_id));
                }
            }
            let names = if msg["role"] == "user" {
                user_text_mut(&mut msg)
                    .and_then(|text| super::bot_rules::split_note(text.as_str()?).1)
                    .and_then(AgentControl::routed_skill_names)
            } else {
                None
            };
            let timestamp = msg["timestamp"].as_u64().unwrap_or_default();
            self.history.push(normalize_continuation_entry(msg));
            if let Some(names) = names {
                let id = self.alloc_entry_id(session_scope);
                self.history
                    .push(routed_skills_message(id, timestamp, names));
            }
        }
        self.version += 1;
    }

    /// Records a submitted user turn into the lane's transcript history with a stable `entryId`, to go out with the
    /// events of turn generation `turn_gen` (`None`: not known yet, see [`PendingPrompt`]).
    pub(super) fn record_user_message(
        &mut self,
        session_scope: &str,
        text: &str,
        attachments: &[TurnAttachment],
        turn_gen: Option<u64>,
        now_ms: u64,
    ) -> String {
        self.stage_message(
            session_scope,
            text,
            attachments,
            turn_gen,
            now_ms,
            PromptOrigin::Turn(None),
        )
    }

    fn stage_message(
        &mut self,
        session_scope: &str,
        text: &str,
        attachments: &[TurnAttachment],
        turn_gen: Option<u64>,
        now_ms: u64,
        origin: PromptOrigin<'_>,
    ) -> String {
        let entry_id = self.alloc_entry_id(session_scope);
        let content = if attachments.is_empty() {
            json!([{ "type": "text", "text": text }])
        } else {
            let mut blocks = Vec::new();
            if !text.is_empty() {
                blocks.push(json!({ "type": "text", "text": text }));
            }
            for att in attachments {
                if let Some(image) = crate::agent::attachments::transcript_image(att.clone()) {
                    blocks.push(image);
                } else {
                    blocks.push(json!({
                        "type": "text",
                        "text": format!("[Attachment: {} ({})]", att.name, att.mime_type),
                    }));
                }
            }
            Value::Array(blocks)
        };
        let mut entry = json!({
            "role": "user",
            "entryId": entry_id,
            "content": content,
            "timestamp": now_ms,
        });
        let (aside_key, dispatched) = match origin {
            PromptOrigin::Aside(key) => (Some(key), true),
            PromptOrigin::Turn(id) => (
                None,
                id.is_some_and(|id| crate::agent::journal::dispatch_matches(id, text)),
            ),
        };
        if dispatched && attachments.is_empty() {
            entry["attribution"] = json!("agent");
        }
        self.stage_prompt(entry, turn_gen, aside_key);
        entry_id
    }

    fn stage_prompt(&mut self, message: Value, turn_gen: Option<u64>, aside_key: Option<String>) {
        if aside_key.is_none() {
            self.commit_entry(message.clone());
        }
        self.pending_users.push(PendingPrompt {
            turn_gen,
            message,
            aside_key,
        });
    }

    /// The judge can already have delivered this turn's prompt. Otherwise
    /// deliver the note with it when the adapter emits its first event.
    pub(super) fn record_routed_skills(
        &mut self,
        scope: &str,
        turn_gen: u64,
        now_ms: u64,
        names: Vec<String>,
    ) -> Vec<Value> {
        let id = self.alloc_entry_id(scope);
        self.stage_prompt(
            routed_skills_message(id, now_ms, names),
            Some(turn_gen),
            None,
        );
        let mut frames = Vec::new();
        if self.turn_active && self.turn_gen == turn_gen {
            self.flush_users(turn_gen, &mut frames);
        }
        frames
    }

    pub(super) fn confirm_aside(&mut self, entry_id: &str) -> Option<String> {
        let prompt = self
            .pending_users
            .iter_mut()
            .find(|p| p.message["entryId"] == entry_id)?;
        let key = prompt.aside_key.take()?;
        let message = prompt.message.clone();
        self.commit_entry(message);
        Some(key)
    }

    /// A `steer`'s prompt learns its turn: the running one took it, or the backend runs it as a new turn.
    pub(super) fn assign_prompt_turn(&mut self, entry_id: &str, turn_gen: u64) {
        if let Some(prompt) = self
            .pending_users
            .iter_mut()
            .find(|prompt| prompt.message["entryId"] == entry_id)
        {
            prompt.turn_gen = Some(turn_gen);
        }
    }

    /// The terminal event can win the race with a steer acknowledgement. The message was
    /// accepted, but opening the finished turn again would manufacture an aborted turn later.
    pub(super) fn deliver_late_instruction(&mut self, entry_id: &str, out: &mut Vec<Value>) {
        if let Some(index) = self
            .pending_users
            .iter()
            .position(|item| item.message["entryId"] == entry_id)
        {
            let message = self.pending_users.remove(index).message;
            Self::emit_user_message(&message, out);
        }
    }

    fn emit_user_message(message: &Value, out: &mut Vec<Value>) {
        out.push(json!({ "type": "message_start", "message": message }));
        out.push(json!({ "type": "message_end", "message": message }));
    }

    /// A `steer` the backend never took (refused, or another turn won the race): its prompt was never sent, so it
    /// leaves the transcript and never goes out with any turn.
    pub(super) fn drop_unsent_prompt(&mut self, entry_id: &str) {
        let Some(at) = self
            .pending_users
            .iter()
            .position(|prompt| prompt.message["entryId"] == entry_id)
        else {
            return;
        };
        self.pending_users.remove(at);
        let before = self.history.len();
        self.history.retain(|entry| entry["entryId"] != entry_id);
        if self.history.len() != before {
            self.version += 1;
        }
    }

    fn has_prompts_for(&self, turn_gen: u64) -> bool {
        self.pending_users
            .iter()
            .any(|prompt| prompt.turn_gen == Some(turn_gen))
    }

    /// An event of turn generation `turn_gen` after older turns: the person replaced them, and their own ends are
    /// stale now and never translated (`TurnGenState::accept_event`). The running one ends here, its prompts and what
    /// it said so far committed as one run; a replaced turn that never said anything ends as a run of its prompts
    /// alone. Both before anything of the new turn, which commits only its own prompts.
    fn settle_superseded(&mut self, session_id: &str, turn_gen: u64, out: &mut Vec<Value>) {
        if self.turn_active && self.turn_gen < turn_gen {
            let running = self.turn_gen;
            self.flush_users(running, out);
            self.finish_turn("aborted", out);
        }
        if self.turn_active {
            return;
        }
        while let Some(replaced) = self
            .pending_users
            .iter()
            .filter_map(|prompt| prompt.turn_gen)
            .filter(|&own| own < turn_gen)
            .min()
        {
            self.start_turn(session_id, replaced, out);
            self.finish_turn("aborted", out);
        }
    }

    /// The turn's prompt goes out before anything of its reply, whatever the backend sends first:
    /// inside the running turn, or opening one (`TurnStarted` opens it itself). A turn it replaced ends first.
    pub(super) fn deliver_prompts(
        &mut self,
        session_id: &str,
        turn_gen: u64,
        out: &mut Vec<Value>,
    ) {
        self.settle_superseded(session_id, turn_gen, out);
        if !self.has_prompts_for(turn_gen) {
            return;
        }
        if self.turn_active {
            self.flush_users(turn_gen, out);
        } else {
            self.start_turn(session_id, turn_gen, out);
        }
    }

    /// Sends the prompts of turn `turn_gen` as stock's atomic user `message_start` + `message_end`, in the
    /// order they were recorded and so in `history`'s order. Another turn's prompts never go out with it.
    fn flush_users(&mut self, turn_gen: u64, out: &mut Vec<Value>) {
        let (due, later) = std::mem::take(&mut self.pending_users)
            .into_iter()
            .partition(|prompt| prompt.turn_gen == Some(turn_gen));
        self.pending_users = later;
        for PendingPrompt { message, .. } in due {
            Self::emit_user_message(&message, out);
            self.turn_users.push(message);
        }
    }

    /// Bound backward reads before cloning any values. Count string bytes (including nested
    /// tool arguments and images) without serializing the history to find its size. As on the
    /// stock path this is a soft budget: keep the newest turn together, even when it alone
    /// exceeds the budget. The cursor still addresses the first row actually returned.
    fn tail_start(&self, floor: usize, end: usize) -> usize {
        fn payload(value: &Value) -> usize {
            match value {
                // A journal address is short even when its expanded base64 would fill the page.
                Value::String(s) => image_reference_len(s).map_or(s.len(), |bytes| {
                    bytes
                        .min(crate::sessions::transcript::PAGE_BUDGET)
                        .div_ceil(3)
                        * 4
                }),
                Value::Array(a) => a.iter().map(payload).sum(),
                Value::Object(o) => o.iter().map(|(k, v)| k.len() + payload(v)).sum(),
                _ => 0,
            }
        }
        let mut size = 0;
        let mut turn = None;
        for i in (floor..end).rev() {
            let row = &self.history[i];
            size += payload(row);
            if size > crate::sessions::transcript::PAGE_BUDGET
                && let Some(start) = turn
            {
                return start;
            }
            if row["role"] == "user" {
                turn = Some(i);
            }
        }
        floor
    }

    #[cfg(test)]
    pub(super) fn transcript_page(&self, request: &Value) -> Result<Value, Fault> {
        self.page_with_images(request, None)
    }

    /// Only a row selected for display or a blob read needs its journal pictures in memory.
    /// Keep the stored row intact so a page read never pins the bytes in the lane.
    fn display_row<'a>(
        row: &'a Value,
        store: Option<&JournalStore>,
    ) -> Result<Cow<'a, Value>, Fault> {
        if !row["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(Self::saved_picture))
        {
            return Ok(Cow::Borrowed(row));
        }
        let mut copy = row.clone();
        let unavailable = || Fault::new("io", "Saved picture unavailable");
        store
            .ok_or_else(unavailable)?
            .expand_images(&mut copy)
            .map_err(|_| unavailable())?;
        Ok(Cow::Owned(copy))
    }

    fn saved_picture(block: &Value) -> bool {
        block["type"] == "image"
            && block.as_object().is_some_and(|fields| {
                fields
                    .values()
                    .any(|field| field.as_str().and_then(image_reference_len).is_some())
            })
    }

    /// Serves stock-compatible `get_transcript_page` pagination over the committed transcript.
    ///
    /// A backward cursor names the row its page began with ([`OLDER_THAN`]): the rows above that row stay as they are
    /// while the running turn writes its steps, their usage and mail rows under it, so an older read never goes stale
    /// on them. Bound to the version, it went stale on each of those, and in a busy bot chat the renderer's re-read lost
    /// that race again ("Couldn't load earlier messages", the owner's Antigravity bot chat, 15 Dec 2026). It is stale
    /// only when that row is gone (a cleared conversation, a steer the backend never took). A page that begins at a row
    /// without an id, and a forward cursor, still hold the version and the offset.
    fn page_with_images(
        &self,
        request: &Value,
        store: Option<&JournalStore>,
    ) -> Result<Value, Fault> {
        let version = format!("agent-v{}", self.version);
        let total = self.history.len();
        let cursor = request.get("cursor").and_then(Value::as_str);
        let stale = || {
            Fault::new(
                "stale_cursor",
                "The transcript has changed since this cursor was issued.",
            )
        };
        let (back, offset) = match (cursor, cursor.and_then(|raw| raw.strip_prefix(OLDER_THAN))) {
            (None, _) => (request.get("fromEnd") == Some(&Value::Bool(true)), None),
            (Some(_), Some(anchor)) => {
                let at = self
                    .history
                    .iter()
                    .position(|entry| entry["entryId"].as_str() == Some(anchor))
                    .ok_or_else(stale)?;
                (true, Some(at))
            }
            (Some(raw), None) => {
                let mut parts = raw.split(':');
                if parts.next() != Some(version.as_str()) {
                    return Err(stale());
                }
                let back = match parts.next() {
                    Some("b") => true,
                    Some("f") => false,
                    _ => return Err(stale()),
                };
                let offset = parts
                    .next()
                    .and_then(|n| n.parse::<usize>().ok())
                    .ok_or_else(stale)?;
                if parts.next().is_some() || offset > total {
                    return Err(stale());
                }
                (back, Some(offset))
            }
        };

        let refs = request["imageRefs"] == true;
        let limit = request["limit"].as_u64().unwrap_or(100).clamp(1, 256) as usize;
        let tail = cursor.is_none() && back;
        let held = request["ifVersion"].as_str();
        let unchanged = |version: &str| {
            Ok(json!({
                "version": version,
                "unchanged": true,
                "totalMessages": total,
                "messages": [],
            }))
        };
        if tail && let Some(held) = held {
            let matches = if refs {
                self.paired_tail.relock().as_ref().is_some_and(|saved| {
                    saved.revision == self.version && saved.limit == limit && saved.version == held
                })
            } else {
                held == version
            };
            if matches {
                return unchanged(held);
            }
        }

        let offset = offset.unwrap_or(if back { total } else { 0 });
        let (start, end) = if back {
            (
                self.tail_start(offset.saturating_sub(limit), offset),
                offset,
            )
        } else {
            (offset, total.min(offset + limit))
        };

        let mut page = json!({
            "totalMessages": total,
            "startIndex": start,
        });
        page["messages"] = self.display_rows(&self.history[start..end], refs, store)?;
        if back && start > 0 {
            page["prevCursor"] = match self.history[start]["entryId"].as_str() {
                Some(anchor) => json!(format!("{OLDER_THAN}{anchor}")),
                None => json!(format!("{version}:b:{start}")),
            };
            // The newest turn may fill the page alone. A viewer that already holds its
            // immediate predecessor can keep that history without reading the turn again.
            if let Some(id) = self.history[start - 1]["entryId"].as_str() {
                page["previousEntryId"] = Value::from(id);
            }
        }
        if !back && end < total {
            page["nextCursor"] = json!(format!("{version}:f:{end}"));
        }
        // A reopened journal starts at revision 1 even if a whole card was added.
        // Compare the selected page after replacing picture bytes with references.
        // This also registers the new lane's blob sources before accepting a disk hit.
        let version = if tail && refs {
            let version = crate::sha256_hex(&serde_json::to_vec(&page).map_err(Fault::internal)?);
            *self.paired_tail.relock() = Some(PairedTail {
                revision: self.version,
                limit,
                version: version.clone(),
            });
            if held == Some(version.as_str()) {
                return unchanged(&version);
            }
            version
        } else {
            version
        };
        page["version"] = version.into();
        Ok(page)
    }

    fn display_rows(
        &self,
        selected: &[Value],
        refs: bool,
        store: Option<&JournalStore>,
    ) -> Result<Value, Fault> {
        let mut rows = Vec::with_capacity(selected.len());
        for row in selected {
            let row = Self::display_row(row, store)?;
            rows.push(if refs {
                let entry = row["entryId"].as_str().unwrap_or_default();
                image_refs::with_refs(&row, None, &mut |reference| {
                    self.image_refs
                        .relock()
                        .insert(reference.to_owned(), entry.to_owned());
                })
            } else {
                row.into_owned()
            });
        }
        Ok(Value::Array(rows))
    }

    /// The base64 of a picture a page handed out by reference (`imageRefs`): from the row it was minted from, else from
    /// any row that still holds it (the newest first). None when no row does (a cleared conversation).
    fn image_blob(&self, reference: &str, store: Option<&JournalStore>) -> Option<String> {
        let minted = self.image_refs.relock().get(reference).cloned();
        let row = minted.and_then(|entry| {
            self.history
                .iter()
                .rev()
                .find(|row| !entry.is_empty() && row["entryId"].as_str() == Some(entry.as_str()))
        });
        row.and_then(|row| Self::display_row(row, store).ok())
            .and_then(|row| image_refs::picture(&row, None, reference))
            .or_else(|| {
                // A missing or unknown reference may still be inline. Never expand
                // the whole journal to answer a device's arbitrary hash.
                self.history
                    .iter()
                    .rev()
                    .find_map(|row| image_refs::picture(row, None, reference))
            })
    }

    /// The effort the prompt being sent carries, for the replies that answer it.
    pub(super) fn set_turn_effort(&mut self, effort: Option<String>) {
        self.effort = effort;
    }

    #[cfg(test)]
    pub(super) fn all_messages(&self) -> Vec<Value> {
        self.history.clone()
    }

    /// The text of the most recent assistant message with non-empty text, matching stock's `get_last_assistant_text`.
    pub(super) fn last_assistant_text(&self) -> Option<String> {
        for message in self.history.iter().rev() {
            if message.get("role").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let text = match message.get("content") {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Array(blocks)) => blocks
                    .iter()
                    .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|block| block.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join(""),
                _ => String::new(),
            };
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
        None
    }

    /// The running turn's calls that run now (their `tool_execution_start` went out, their end did not), sorted.
    pub(super) fn running_tool_call_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.running_tools.keys().cloned().collect();
        ids.sort_unstable();
        ids
    }

    /// Best live tool call for the running turn: (1) an actively executing tool (`running_tools`), (2) a tool whose
    /// arguments are currently streaming in the open assistant step (`tool_calls`), or (3) the most recent tool call
    /// completed earlier in this same turn (`turn_messages`). None before the turn calls any tool.
    pub(super) fn live_tool_call(&self) -> Option<(String, Value)> {
        if !self.running_tools.is_empty() {
            for msg in self.turn_messages.iter().rev() {
                let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
                    continue;
                };
                for block in blocks.iter().rev() {
                    if block.get("type").and_then(Value::as_str) != Some("toolCall") {
                        continue;
                    }
                    let Some(id) = block.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Some(args) = self.running_tools.get(id) {
                        let name = block
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|n| !n.is_empty())
                            .map(str::to_owned)
                            .or_else(|| self.tool_names.get(id).cloned())
                            .unwrap_or_default();
                        if !name.is_empty() {
                            return Some((name, args.clone()));
                        }
                    }
                }
            }
            if let Some((id, args)) = self.running_tools.iter().next()
                && let Some(name) = self.tool_names.get(id).filter(|n| !n.is_empty())
            {
                return Some((name.clone(), args.clone()));
            }
        }
        if let Some(call) = self.tool_calls.iter().rev().find(|c| !c.name.is_empty()) {
            return Some((call.name.clone(), call.finalized_arguments()));
        }
        for msg in self.turn_messages.iter().rev() {
            let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
                continue;
            };
            for block in blocks.iter().rev() {
                if block.get("type").and_then(Value::as_str) != Some("toolCall") {
                    continue;
                }
                let Some(name) = block
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|n| !n.is_empty())
                else {
                    continue;
                };
                let args = block.get("arguments").cloned().unwrap_or(Value::Null);
                return Some((name.to_owned(), args));
            }
        }
        None
    }

    fn start_turn(&mut self, session_id: &str, turn_gen: u64, out: &mut Vec<Value>) {
        self.reset();
        session_id.clone_into(&mut self.turn_scope);
        self.turn_seq += 1;
        self.turn_active = true;
        self.turn_gen = turn_gen;
        out.push(json!({ "type": "agent_start", "sessionId": session_id }));
        out.push(json!({ "type": "turn_start" }));
        self.flush_users(turn_gen, out);
    }

    /// Ends the running turn: its open step (`stop_reason`), then one `agent_end` committing its prompts, steps and
    /// tool results in the order they happened. A turn stopped or failed after its work and before the model's next
    /// step ends with that step, empty, as stock's does: the calls keep their own results and the card reads the turn
    /// as stopped or failed. A turn that ended otherwise with no step open says so on its last step.
    fn finish_turn(&mut self, stop_reason: &str, out: &mut Vec<Value>) {
        if self.assistant_started {
            // Calls the turn never ran stay unrun: the renderer settles them as the run ends.
            let final_msg = self.close_step(stop_reason, None, out);
            out.push(json!({
                "type": "turn_end",
                "message": final_msg,
            }));
        } else if stop_reason == "error"
            || (stop_reason == "aborted" && !self.turn_messages.is_empty())
        {
            self.timestamp_ms = self.clock_ms.max(self.last_step_ms.saturating_add(1));
            self.last_step_ms = self.timestamp_ms;
            let scope = self.turn_scope.clone();
            let mut message = json!({
                "role": "assistant",
                "entryId": self.alloc_entry_id(&scope),
                "content": [],
                "timestamp": self.timestamp_ms,
                "stopReason": stop_reason,
            });
            if let Some(model) = &self.model {
                message["model"] = json!(model);
            }
            if let Some(effort) = &self.effort {
                message["thinkingLevel"] = json!(effort);
            }
            // Stock's own words for a stopped request: the transcript folds that reply into the card it stopped. A
            // failed one says why, or that it failed when its backend never said: an empty error step reads as nothing.
            let error = match stop_reason {
                "aborted" => "Request was aborted",
                _ => self.failure_message(),
            };
            message["errorMessage"] = json!(error);
            out.push(json!({ "type": "message_start", "message": message }));
            out.push(json!({ "type": "message_end", "message": message }));
            out.push(json!({ "type": "turn_end", "message": message }));
            self.push_turn_message(message);
        } else {
            if let Some(last) = self
                .turn_messages
                .iter_mut()
                .rev()
                .find(|message| message["role"] == "assistant")
            {
                last["stopReason"] = json!(stop_reason);
                let entry_id = last["entryId"].clone();
                let ended = last.clone();
                if let Some(entry) = self
                    .history
                    .iter_mut()
                    .find(|entry| entry["entryId"] == entry_id)
                {
                    *entry = ended;
                    self.version += 1;
                }
            }
            if self.turn_active {
                out.push(json!({ "type": "turn_end" }));
            }
        }
        // The commit holds the turn's prompts, steps and results in `history`'s order: a prompt sent mid-turn (a steer)
        // sits where it came, after the steps before it, as a reload reads it.
        let ids: HashSet<String> = std::mem::take(&mut self.turn_users)
            .into_iter()
            .chain(std::mem::take(&mut self.turn_messages))
            .filter_map(|message| message["entryId"].as_str().map(str::to_owned))
            .collect();
        let messages: Vec<Value> = self
            .history
            .iter()
            .filter(|entry| entry["entryId"].as_str().is_some_and(|id| ids.contains(id)))
            .cloned()
            .collect();
        out.push(json!({
            "type": "agent_end",
            "messages": messages,
            "isTerminal": true,
        }));
        self.reset();
    }

    /// Ends the open step as stock ends an assistant message: `message_end`, then the start of call `run` (the one its
    /// backend runs now). Its other calls wait for their own runs (`declared_tools`). Returns the ended message
    /// (`Null` when no step was open).
    fn close_step(&mut self, stop_reason: &str, run: Option<&str>, out: &mut Vec<Value>) -> Value {
        if !self.assistant_started {
            return Value::Null;
        }
        let message = self.build_assistant_message(Some(stop_reason));
        out.push(json!({
            "type": "message_end",
            "messageId": self.message_id,
            "message": message,
        }));
        self.push_turn_message(message.clone());
        for call in std::mem::take(&mut self.tool_calls) {
            let args = call.finalized_arguments();
            self.declared_tools.insert(call.call_id, args);
        }
        if let Some(call_id) = run {
            self.start_declared(call_id, out);
        }
        self.assistant_started = false;
        self.message_id.clear();
        self.assistant_entry_id.clear();
        self.timestamp_ms = 0;
        self.text.clear();
        self.thinking.clear();
        self.thinking_index = None;
        self.text_index = None;
        self.step_usage = None;
        message
    }

    /// A call of an ended step starts running: its `tool_execution_start`, with the arguments its step ended with.
    fn start_declared(&mut self, call_id: &str, out: &mut Vec<Value>) {
        let Some(args) = self.declared_tools.remove(call_id) else {
            return;
        };
        let name = self
            .tool_names
            .get(call_id)
            .cloned()
            .unwrap_or_else(|| "tool".to_owned());
        out.push(json!({
            "type": "tool_execution_start",
            "toolCallId": call_id,
            "toolName": name,
            "args": args,
        }));
        self.running_tools.insert(call_id.to_owned(), args);
    }

    /// Call `call_id` runs from here: its step ends first (a call it never announced gets a step of its own, so the
    /// card has the call to show). A call already running or ended stays as it is.
    fn run_call(
        &mut self,
        backend: BackendId,
        session_id: &str,
        turn_gen: u64,
        call_id: &str,
        now_ms: u64,
        out: &mut Vec<Value>,
    ) {
        if self.running_tools.contains_key(call_id) || self.ended_tools.contains(call_id) {
            return;
        }
        if self.declared_tools.contains_key(call_id) {
            self.start_declared(call_id, out);
            return;
        }
        if !self.tool_calls.iter().any(|call| call.call_id == call_id) {
            if self.assistant_started && !self.tool_calls.is_empty() {
                self.close_step("toolUse", None, out);
            }
            self.ensure_assistant_started(backend, session_id, turn_gen, now_ms, out);
            let name = self
                .tool_names
                .get(call_id)
                .cloned()
                .unwrap_or_else(|| "tool".to_owned());
            self.tool_calls.push(PendingBridgeToolCall {
                call_id: call_id.to_owned(),
                name,
                initial_args: json!({}),
                raw_args: String::new(),
            });
        }
        self.close_step("toolUse", Some(call_id), out);
    }

    /// The open step's call at `position` as stock streams one: `toolcall_delta` with the block at its index in the
    /// step's `partial` (the blocks before it as empty stand-ins; the arguments travel as the deltas).
    fn toolcall_delta(&self, position: usize, delta: &str) -> Value {
        let mut content = Vec::with_capacity(position + 3);
        if !self.thinking.is_empty() {
            content.push(json!({ "type": "thinking", "thinking": "" }));
        }
        if !self.text.is_empty() {
            content.push(json!({ "type": "text", "text": "" }));
        }
        for call in self.tool_calls.iter().take(position + 1) {
            content.push(json!({
                "type": "toolCall",
                "id": call.call_id,
                "name": call.name,
                "arguments": {},
            }));
        }
        let index = content.len().saturating_sub(1);
        json!({
            "type": "message_update",
            "messageId": self.message_id,
            "message": self.build_delta_envelope(),
            "assistantMessageEvent": {
                "type": "toolcall_delta",
                "contentIndex": index,
                "delta": delta,
                "partial": {
                    "role": "assistant",
                    "timestamp": self.timestamp_ms,
                    "content": content,
                },
            }
        })
    }

    /// Lightweight message metadata envelope sent on incremental `message_update` deltas (omits
    /// `content` so `createLinkEventDecoder` advances blocks in O(|delta|) without re-serializing
    /// the entire accumulated message on every token).
    fn build_delta_envelope(&self) -> Value {
        let mut msg = json!({
            "role": "assistant",
            "timestamp": self.timestamp_ms,
        });
        if let Some(model) = &self.model {
            msg["model"] = json!(model);
        }
        msg
    }

    fn failure_message(&self) -> &str {
        self.turn_error
            .as_ref()
            .map_or("The model request failed.", |(message, _)| message)
    }

    fn build_assistant_message(&self, stop_reason: Option<&str>) -> Value {
        let mut content = Vec::new();
        if !self.thinking.is_empty() {
            content.push(json!({
                "type": "thinking",
                "thinking": self.thinking,
            }));
        }
        if !self.text.is_empty() {
            content.push(json!({
                "type": "text",
                "text": self.text,
            }));
        }
        for call in &self.tool_calls {
            content.push(json!({
                "type": "toolCall",
                "id": call.call_id,
                "name": call.name,
                "arguments": call.finalized_arguments(),
            }));
        }
        let mut msg = json!({
            "role": "assistant",
            "content": content,
            "timestamp": self.timestamp_ms,
        });
        if !self.assistant_entry_id.is_empty() {
            msg["entryId"] = json!(self.assistant_entry_id);
        }
        if let Some(model) = &self.model {
            msg["model"] = json!(model);
        }
        if let Some(effort) = &self.effort {
            msg["thinkingLevel"] = json!(effort);
        }
        if let Some(reason) = stop_reason {
            msg["stopReason"] = json!(reason);
            if reason == "error" {
                msg["errorMessage"] = json!(self.failure_message());
            }
            if let Some(usage) = &self.step_usage {
                msg["usage"] = usage.clone();
            }
        }
        msg
    }

    fn ensure_assistant_started(
        &mut self,
        backend: BackendId,
        session_id: &str,
        turn_gen: u64,
        now_ms: u64,
        out: &mut Vec<Value>,
    ) {
        if !self.turn_active {
            self.start_turn(session_id, turn_gen, out);
        }
        if !self.assistant_started {
            self.assistant_started = true;
            self.step_seq += 1;
            self.message_id = format!("agent-{backend}-{}-{}", self.turn_seq, self.step_seq);
            self.timestamp_ms = now_ms.max(self.last_step_ms.saturating_add(1));
            self.last_step_ms = self.timestamp_ms;
            self.assistant_entry_id = self.alloc_entry_id(session_id);
            out.push(json!({
                "type": "message_start",
                "messageId": self.message_id,
                "message": self.build_assistant_message(None),
            }));
        }
    }

    /// Thinking or text after the open step's calls is the next model step: that step ends, its calls run as their
    /// backend runs them.
    fn open_reply_step(
        &mut self,
        backend: BackendId,
        session_id: &str,
        turn_gen: u64,
        now_ms: u64,
        out: &mut Vec<Value>,
    ) {
        if self.assistant_started && !self.tool_calls.is_empty() {
            self.close_step("toolUse", None, out);
        }
        self.ensure_assistant_started(backend, session_id, turn_gen, now_ms, out);
    }

    fn resolve_thinking_index(&mut self, block_index: Option<u32>) -> u32 {
        if let Some(idx) = block_index {
            if self.text_index == Some(idx) {
                if let Some(existing) = self.thinking_index {
                    return existing;
                }
                let distinct = idx.saturating_add(1);
                self.thinking_index = Some(distinct);
                return distinct;
            }
            self.thinking_index = Some(idx);
            idx
        } else if let Some(idx) = self.thinking_index {
            idx
        } else {
            let idx = if self.text_index == Some(0) { 1 } else { 0 };
            self.thinking_index = Some(idx);
            idx
        }
    }

    fn resolve_text_index(&mut self, block_index: Option<u32>) -> u32 {
        if let Some(idx) = block_index {
            if self.thinking_index == Some(idx) {
                if let Some(existing) = self.text_index {
                    return existing;
                }
                let distinct = idx.saturating_add(1);
                self.text_index = Some(distinct);
                return distinct;
            }
            self.text_index = Some(idx);
            idx
        } else if let Some(idx) = self.text_index {
            idx
        } else {
            let idx = if self.thinking_index == Some(0) { 1 } else { 0 };
            self.text_index = Some(idx);
            idx
        }
    }

    /// Translates one accepted event of turn generation `turn_gen` (`TurnGenState`).
    pub(super) fn translate(
        &mut self,
        backend: BackendId,
        event: &AgentEvent,
        turn_gen: u64,
        session_id: &str,
        now_ms: u64,
    ) -> Vec<Value> {
        let mut frames = Vec::new();
        self.clock_ms = self.clock_ms.max(now_ms);
        match event {
            AgentEvent::SessionStateChanged { .. }
            | AgentEvent::EffortChanged { .. }
            | AgentEvent::Usage { .. } => {}
            AgentEvent::TurnStarted { .. } => {
                self.settle_superseded(session_id, turn_gen, &mut frames);
            }
            _ => self.deliver_prompts(session_id, turn_gen, &mut frames),
        }
        // A CLI can send its first tool before TurnStarted. Initialize the
        // generation before remembering the name, as start_turn clears it.
        if !self.turn_active
            && matches!(
                event,
                AgentEvent::ToolCallStarted { .. } | AgentEvent::ToolCallFinished { .. }
            )
        {
            self.start_turn(session_id, turn_gen, &mut frames);
        }
        match event {
            AgentEvent::TurnStarted { model, .. } => {
                if let Some(m) = model.as_deref().and_then(concrete_model) {
                    self.model = Some(m.to_owned());
                }
                if self.turn_active {
                    // An earlier event of this turn opened it (an error, an approval, a reply before its start): the
                    // run already started, and its start time stays.
                    self.flush_users(turn_gen, &mut frames);
                } else {
                    self.start_turn(session_id, turn_gen, &mut frames);
                }
            }
            AgentEvent::TextDelta { text, block_index } => {
                self.open_reply_step(backend, session_id, turn_gen, now_ms, &mut frames);
                self.text.push_str(text);
                let content_index = self.resolve_text_index(*block_index);
                frames.push(json!({
                    "type": "message_update",
                    "messageId": self.message_id,
                    "message": self.build_delta_envelope(),
                    "assistantMessageEvent": {
                        "type": "text_delta",
                        "contentIndex": content_index,
                        "delta": text,
                    }
                }));
            }
            AgentEvent::ThinkingDelta { text, block_index } => {
                self.open_reply_step(backend, session_id, turn_gen, now_ms, &mut frames);
                self.thinking.push_str(text);
                let content_index = self.resolve_thinking_index(*block_index);
                frames.push(json!({
                    "type": "message_update",
                    "messageId": self.message_id,
                    "message": self.build_delta_envelope(),
                    "assistantMessageEvent": {
                        "type": "thinking_delta",
                        "contentIndex": content_index,
                        "delta": text,
                    }
                }));
            }
            AgentEvent::ToolCallStarted {
                call_id,
                name,
                arguments,
            } => {
                self.tool_names.insert(call_id.clone(), name.clone());
                if self.running_tools.contains_key(call_id) || self.ended_tools.contains(call_id) {
                    return frames;
                }
                let args = arguments
                    .as_deref()
                    .filter(|v| v.as_object().is_some_and(|map| !map.is_empty()))
                    .cloned();
                // A call of an ended step reported again runs now, with the arguments it was reported with.
                if let Some(declared) = self.declared_tools.get_mut(call_id) {
                    if let Some(args) = args {
                        *declared = args;
                    }
                    self.start_declared(call_id, &mut frames);
                    return frames;
                }
                // A backend that announces a call before its arguments stream (Claude's `tool_use` block, a direct
                // API's) runs it once it reports the call again whole; the others report a call as it runs.
                let announced = self.tool_calls.iter().any(|call| call.call_id == *call_id);
                // ACP may send only the title until the input arrives on a later update
                // or through the validated A2UI call.
                let awaiting_input = backend
                    == BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity)
                    && (awaiting_activity_input(name, args.as_ref())
                        || a2ui::a2ui_tool_args(name, args.as_ref())
                            .is_some_and(|input| !input["messages"].is_array()));
                let runs = !awaiting_input
                    && (announced || args.is_some() || !streams_tool_arguments(backend));
                if let Some(existing) = self.tool_calls.iter_mut().find(|c| c.call_id == *call_id) {
                    existing.name.clone_from(name);
                    if let Some(args) = args {
                        existing.initial_args = args;
                    }
                } else {
                    self.ensure_assistant_started(
                        backend,
                        session_id,
                        turn_gen,
                        now_ms,
                        &mut frames,
                    );
                    self.tool_calls.push(PendingBridgeToolCall {
                        call_id: call_id.clone(),
                        name: name.clone(),
                        initial_args: args.unwrap_or_else(|| json!({})),
                        raw_args: String::new(),
                    });
                    if !runs {
                        frames.push(self.toolcall_delta(self.tool_calls.len() - 1, ""));
                    }
                }
                if runs {
                    self.close_step("toolUse", Some(call_id), &mut frames);
                }
            }
            AgentEvent::ToolCallDelta {
                call_id,
                arguments_delta,
                output_delta,
            } => {
                if let Some(arg_delta) = arguments_delta
                    && !self.running_tools.contains_key(call_id)
                    && !self.ended_tools.contains(call_id)
                    && !self.declared_tools.contains_key(call_id)
                {
                    let position = match self.tool_calls.iter().position(|c| c.call_id == *call_id)
                    {
                        Some(position) => position,
                        None => {
                            self.ensure_assistant_started(
                                backend,
                                session_id,
                                turn_gen,
                                now_ms,
                                &mut frames,
                            );
                            let name = self
                                .tool_names
                                .get(call_id)
                                .cloned()
                                .unwrap_or_else(|| "tool".to_owned());
                            self.tool_calls.push(PendingBridgeToolCall {
                                call_id: call_id.clone(),
                                name,
                                initial_args: json!({}),
                                raw_args: String::new(),
                            });
                            self.tool_calls.len() - 1
                        }
                    };
                    self.tool_calls[position].raw_args.push_str(arg_delta);
                    frames.push(self.toolcall_delta(position, arg_delta));
                }
                if let Some(delta) = output_delta
                    && !self.ended_tools.contains(call_id)
                {
                    // Output means the call runs.
                    self.run_call(backend, session_id, turn_gen, call_id, now_ms, &mut frames);
                    let tool_name = self
                        .tool_names
                        .get(call_id)
                        .cloned()
                        .unwrap_or_else(|| "tool".to_owned());
                    let args = self
                        .running_tools
                        .get(call_id)
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    frames.push(json!({
                        "type": "tool_execution_update",
                        "toolCallId": call_id,
                        "toolName": tool_name,
                        "args": args,
                        "partialResult": {
                            "content": [{ "type": "text", "text": delta }],
                        },
                    }));
                }
            }
            AgentEvent::ToolCallFinished {
                call_id,
                name,
                output,
                is_error,
            } => {
                if let Some(name) = name {
                    self.tool_names
                        .entry(call_id.clone())
                        .or_insert_with(|| name.clone());
                }
                if self.ended_tools.contains(call_id) {
                    return frames;
                }
                self.run_call(backend, session_id, turn_gen, call_id, now_ms, &mut frames);
                self.running_tools.remove(call_id);
                self.ended_tools.insert(call_id.clone());
                let tool_name = name
                    .clone()
                    .or_else(|| self.tool_names.get(call_id).cloned())
                    .unwrap_or_else(|| "tool".to_owned());
                let text = output.clone().unwrap_or_default();
                let result = json!({
                    "content": [{ "type": "text", "text": text }],
                });
                frames.push(json!({
                    "type": "tool_execution_end",
                    "toolCallId": call_id,
                    "toolName": tool_name,
                    "result": result,
                    "isError": is_error,
                }));
                let entry_id = self.alloc_entry_id(session_id);
                let message = json!({
                    "role": "toolResult",
                    "entryId": entry_id,
                    "toolCallId": call_id,
                    "toolName": tool_name,
                    "content": [{ "type": "text", "text": text }],
                    "isError": is_error,
                    "timestamp": now_ms,
                });
                frames.push(json!({ "type": "message_start", "message": message }));
                frames.push(json!({ "type": "message_end", "message": message }));
                self.push_turn_message(message);
            }
            AgentEvent::ApprovalRequested { summary, .. } => {
                frames.push(json!({
                    "type": "notice",
                    "level": "warning",
                    "message": summary,
                    "source": "approval",
                    "backend": backend,
                }));
            }
            AgentEvent::Error { code, message, .. } => {
                let level = notice_level(code);
                let detail = if message.trim().is_empty() {
                    code
                } else {
                    message
                };
                if level == "error" && !detail.trim().is_empty() {
                    let limit = crate::usage::rotation::explicit_reason(code, message, backend);
                    if !matches!(self.turn_error, Some((_, true)))
                        && (limit || !message.trim().is_empty() || self.turn_error.is_none())
                    {
                        self.turn_error = Some((detail.clone(), limit));
                    }
                }
                let mut frame = json!({
                    "type": "notice",
                    "level": level,
                    "message": detail,
                    "source": code,
                    "code": code,
                    "backend": backend,
                });
                if let Some(resets_at_ms) = crate::agent::turn_state::resets_at_ms(message) {
                    frame["resetsAtMs"] = json!(resets_at_ms);
                }
                frames.push(frame);
            }
            AgentEvent::TurnFinished { reason, .. } => {
                let stop_reason = match reason {
                    TurnFinishReason::Completed => "stop",
                    TurnFinishReason::Interrupted => "aborted",
                    TurnFinishReason::MaxTokens => "length",
                    TurnFinishReason::ToolUse => "toolUse",
                    TurnFinishReason::Error => "error",
                    TurnFinishReason::Unknown => "stop",
                };
                self.finish_turn(stop_reason, &mut frames);
            }
            AgentEvent::SessionStateChanged { .. }
            | AgentEvent::EffortChanged { .. }
            | AgentEvent::Usage { .. } => {}
        }
        frames
    }

    /// Whether `call_id` is an active (pending, declared, or running) tool call of the current turn.
    pub(super) fn has_live_tool_call(&self, call_id: &str) -> bool {
        self.running_tools.contains_key(call_id)
            || self.declared_tools.contains_key(call_id)
            || self.tool_calls.iter().any(|c| c.call_id == call_id)
    }

    fn pending_a2ui_call(&self) -> Option<&PendingBridgeToolCall> {
        self.tool_calls
            .iter()
            .rev()
            .find(|c| a2ui::is_a2ui_tool_call(&c.name, Some(&c.finalized_arguments())))
    }

    /// Newest active A2UI tool call id in this turn (used to bind an MCP `momo_ui` call's marker
    /// form to the backend's transcript `toolCallId`).
    pub(super) fn active_a2ui_call_id(&self) -> Option<String> {
        use crate::agentctl::service::a2ui::is_a2ui_tool_call;
        for msg in self.turn_messages.iter().rev() {
            let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
                continue;
            };
            for block in blocks.iter().rev() {
                if block.get("type").and_then(Value::as_str) != Some("toolCall") {
                    continue;
                }
                let Some(id) = block.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let Some(name) = block.get("name").and_then(Value::as_str) else {
                    continue;
                };
                if is_a2ui_tool_call(name, block.get("arguments"))
                    && (self.running_tools.contains_key(id) || self.declared_tools.contains_key(id))
                {
                    return Some(id.to_owned());
                }
            }
        }
        if let Some(call) = self.pending_a2ui_call() {
            return Some(call.call_id.clone());
        }
        self.running_tools
            .iter()
            .chain(self.declared_tools.iter())
            .find(|(id, args)| {
                self.tool_names
                    .get(id.as_str())
                    .is_some_and(|name| is_a2ui_tool_call(name, Some(args)))
            })
            .map(|(id, _)| id.clone())
    }
}

/// The frames an open chat hears when a non-omp backend's compaction starts or ends: the pair omp sends for its own
/// (`auto_compaction_start` / `auto_compaction_end`, `use-rpc-events.ts`), so the chat shows the compaction row while
/// it runs. An end the backend confirmed carries a `result`; one that only stopped being reported is `skipped`, a
/// benign end with nothing to report. The backend compacted its own context, never the tab's transcript
/// (`transcriptRewritten: false`): the chat reloads nothing, so a compaction mid-turn keeps the turn's live steps.
fn compaction_frames(change: Option<CompactionChange>) -> Vec<Value> {
    let start =
        || json!({"type": "auto_compaction_start", "reason": "threshold", "action": "compact"});
    let end = |confirmed: bool| {
        json!({
            "type": "auto_compaction_end",
            "action": "compact",
            "result": confirmed.then(|| json!({"source": "backend"})),
            "aborted": false,
            "willRetry": false,
            "skipped": !confirmed,
            "transcriptRewritten": false,
        })
    };
    match change {
        None => Vec::new(),
        Some(CompactionChange::Started) => vec![start()],
        Some(CompactionChange::Ended { confirmed }) => vec![end(confirmed)],
        Some(CompactionChange::Completed) => vec![start(), end(true)],
    }
}

/// Level of the notice an adapter's [`AgentEvent::Error`] becomes: Antigravity's codes ending in `_notice`
/// are information and those ending in `_warning` (a mode agy did not apply, a denied action, a cut-off
/// answer) are warnings; every other code is an error.
fn notice_level(code: &str) -> &'static str {
    if code == stall::STALL_WARNING
        || code == crate::agent::backends::claude_cli::BACKGROUND_WAIT_WARNING
    {
        return "warning";
    }
    match code.strip_prefix("antigravity_") {
        Some(rest) if rest.ends_with("_notice") => "info",
        Some(rest) if rest == "warning" || rest.ends_with("_warning") => "warning",
        _ => "error",
    }
}

fn parse_turn_attachments(
    parsed: &Value,
    backend: BackendId,
) -> Result<Vec<TurnAttachment>, Fault> {
    let client_message_id = |item: &Value| {
        item["clientMessageId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .map(str::to_owned)
    };
    let mut attachments = Vec::new();
    if let Some(images) = parsed.get("images")
        && !images.is_null()
    {
        let Some(items) = images.as_array() else {
            return Err(Fault::new(
                "invalid_params",
                "`images` must be an array of image content objects",
            ));
        };
        for (idx, item) in items.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                return Err(Fault::new(
                    "invalid_params",
                    format!("image attachment at index {idx} must be an object"),
                ));
            };
            let mime = obj
                .get("mimeType")
                .or_else(|| obj.get("mime_type"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("image/png")
                .to_owned();
            let data = obj
                .get("data")
                .or_else(|| obj.get("dataBase64"))
                .or_else(|| obj.get("data_base64"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if data.is_none() {
                return Err(Fault::new(
                    "unsupported_capability",
                    format!("Image attachment `{mime}` is missing inline base64 data"),
                ));
            }
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map_or_else(|| format!("image-{}", idx + 1), str::to_owned);
            attachments.push(TurnAttachment {
                name,
                mime_type: mime,
                client_message_id: client_message_id(item),
                path: None,
                data_base64: data,
            });
        }
    }
    if let Some(raw_attachments) = parsed.get("attachments")
        && !raw_attachments.is_null()
    {
        let Some(items) = raw_attachments.as_array() else {
            return Err(Fault::new(
                "invalid_params",
                "`attachments` must be an array",
            ));
        };
        for (idx, item) in items.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                return Err(Fault::new(
                    "invalid_params",
                    format!("attachment at index {idx} must be an object"),
                ));
            };
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map_or_else(|| format!("attachment-{}", idx + 1), str::to_owned);
            let mime_type = obj
                .get("mimeType")
                .or_else(|| obj.get("mime_type"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("application/octet-stream")
                .to_owned();
            let path = obj
                .get("path")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from);
            let data_base64 = obj
                .get("dataBase64")
                .or_else(|| obj.get("data_base64"))
                .or_else(|| obj.get("data"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if path.is_none() && data_base64.is_none() {
                return Err(Fault::new(
                    "unsupported_capability",
                    format!("Attachment `{name}` ({mime_type}) has neither inline data nor path"),
                ));
            }
            attachments.push(TurnAttachment {
                name,
                mime_type,
                client_message_id: client_message_id(item),
                path,
                data_base64,
            });
        }
    }
    crate::agent::attachments::validate(backend, &attachments)
        .map_err(|e| Fault::new(e.code(), e.to_string()))?;
    Ok(attachments)
}

#[derive(Default)]
struct TurnGenState {
    turn_gen: u64,
    active_turn_in_flight: bool,
    // An idle steer can still be preparing before its fallback has a turn id.
    cancel_epoch: u64,
    active_turn_id: Option<String>,
    superseded_turns: u64,
    turn_id_generations: HashMap<String, u64>,
}

impl TurnGenState {
    fn can_submit(&self, generation: u64, cancel_epoch: u64) -> bool {
        self.turn_gen == generation
            && self.active_turn_in_flight
            && self.cancel_epoch == cancel_epoch
    }

    fn record_turn_id_gen(&mut self, turn_id: String, turn_gen: u64) {
        if self.turn_id_generations.len() >= 64
            && let Some(oldest_key) = self
                .turn_id_generations
                .iter()
                .min_by_key(|(_, g)| **g)
                .map(|(k, _)| k.clone())
        {
            self.turn_id_generations.remove(&oldest_key);
        }
        self.turn_id_generations.insert(turn_id, turn_gen);
    }

    fn begin_turn(&mut self, requested_turn_id: Option<String>) -> (u64, String) {
        if self.active_turn_in_flight {
            self.superseded_turns += 1;
        }
        self.turn_gen += 1;
        let turn_gen = self.turn_gen;
        let mut turn_id = requested_turn_id.unwrap_or_else(|| format!("turn-{turn_gen}"));
        // The digest identifies content, not an attempt. Keep a repeated
        // dispatch's late untagged events bound to its earlier generation.
        if turn_id.starts_with("momo-dispatch:") && self.turn_id_generations.contains_key(&turn_id)
        {
            turn_id = format!("{turn_id}:{turn_gen}");
        }
        self.active_turn_in_flight = true;
        self.active_turn_id = Some(turn_id.clone());
        self.record_turn_id_gen(turn_id.clone(), turn_gen);
        (turn_gen, turn_id)
    }

    fn accept_event(&mut self, msg_turn_gen: Option<u64>, event: &AgentEvent) -> bool {
        // A session state is the session's, except a compaction or a running status (Claude Code's `status: null`
        // that ends a compaction): those run in a turn, and a replaced turn's late one never marks or ends the
        // turn that runs now.
        if let AgentEvent::SessionStateChanged { state, detail } = event {
            let of_turn = *state == crate::agent::SessionLifecycleState::Running
                || matches!(
                    detail.as_deref(),
                    Some(DETAIL_COMPACTING | DETAIL_COMPACTED)
                );
            return !of_turn || msg_turn_gen.is_none_or(|gen_id| gen_id == self.turn_gen);
        }
        if let Some(gen_id) = msg_turn_gen {
            if gen_id != self.turn_gen {
                return false;
            }
            return match event {
                AgentEvent::EffortChanged { .. } => self.active_turn_in_flight,
                AgentEvent::TurnStarted { turn_id, .. } => {
                    if !self.active_turn_in_flight {
                        return false;
                    }
                    if let Some(id) = turn_id {
                        self.record_turn_id_gen(id.clone(), gen_id);
                    }
                    true
                }
                AgentEvent::TurnFinished { .. } => {
                    if !self.active_turn_in_flight {
                        return false;
                    }
                    self.active_turn_in_flight = false;
                    true
                }
                // A reply, a call or a question of a turn that already ended would open a run in the tab whose end
                // this gate then refuses (it ended once): the tab would show it running forever. A notice or usage
                // still counts.
                _ => self.active_turn_in_flight || !opens_turn(event),
            };
        }
        match event {
            AgentEvent::TurnStarted { turn_id, .. } => {
                // Never mis-stamp a late `TurnStarted` from a superseded/previous turn with the
                // current generation.
                if let Some(id) = turn_id
                    && let Some(&recorded_gen) = self.turn_id_generations.get(id)
                    && recorded_gen < self.turn_gen
                {
                    return false;
                }
                if self.superseded_turns > 0 && turn_id.as_deref() != self.active_turn_id.as_deref()
                {
                    return false;
                }
                if !self.active_turn_in_flight {
                    if self.turn_gen > 0 {
                        return false;
                    }
                    self.turn_gen += 1;
                    self.active_turn_in_flight = true;
                    self.active_turn_id = turn_id.clone();
                }
                if let Some(id) = turn_id {
                    self.record_turn_id_gen(id.clone(), self.turn_gen);
                }
                true
            }
            AgentEvent::TurnFinished { turn_id, .. } => {
                if let Some(id) = turn_id {
                    if let Some(&recorded_gen) = self.turn_id_generations.get(id) {
                        if recorded_gen < self.turn_gen {
                            self.superseded_turns = self.superseded_turns.saturating_sub(1);
                            return false;
                        }
                    } else if self.superseded_turns > 0
                        && self
                            .active_turn_id
                            .as_deref()
                            .is_some_and(|current| current != id.as_str())
                    {
                        self.superseded_turns -= 1;
                        return false;
                    }
                } else if self.superseded_turns > 0 {
                    self.superseded_turns -= 1;
                    return false;
                }
                if !self.active_turn_in_flight && self.turn_gen > 0 {
                    return false;
                }
                self.active_turn_in_flight = false;
                true
            }
            _ => true,
        }
    }
}

/// Whether `event` is part of a turn's run (the transcript opens one for it), not a notice about the session.
fn opens_turn(event: &AgentEvent) -> bool {
    matches!(
        event,
        AgentEvent::TextDelta { .. }
            | AgentEvent::ThinkingDelta { .. }
            | AgentEvent::ToolCallStarted { .. }
            | AgentEvent::ToolCallDelta { .. }
            | AgentEvent::ToolCallFinished { .. }
            | AgentEvent::ApprovalRequested { .. }
    )
}

/// The resume handle's mark of a worker contract a backend without an instruction channel has not had yet.
const WORKER_CONTRACT_KEY: &str = "workerContract";
const PLAIN_WORKER: &str = "no-worktree";
/// The same, opened by a bot's chat.
const BOTS_PLAIN_WORKER: &str = "no-worktree-bot";
const PENDING: &str = "pending";

/// The person's own sections of a non-OMP chat's standing instructions: what omp's bridge puts in every system prompt
/// for Settings › General's conversation language and profile, rendered by main from the same words
/// (`replyLanguageInstruction`, `userProfileInstruction`). Each is a whole section or absent (off, unset, English).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PersonSections {
    pub reply_language: Option<String>,
    pub user_profile: Option<String>,
}

impl PersonSections {
    /// Longer than any section main renders; a bigger value is not one.
    const MAX_SECTION: usize = 4096;

    fn section(value: Option<&Value>, key: &str) -> Result<Option<String>, Fault> {
        match value {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) if text.trim().is_empty() => Ok(None),
            Some(Value::String(text)) if text.len() <= Self::MAX_SECTION => Ok(Some(text.clone())),
            Some(_) => Err(Fault::new(
                "invalid_params",
                format!(
                    "`{key}` needs a section of at most {} bytes, or null",
                    Self::MAX_SECTION
                ),
            )),
        }
    }

    /// `{replyLanguage, userProfile}` of `sidecar.open` or `standing_sections_set`.
    pub(super) fn from_command(value: &Value) -> Result<Self, Fault> {
        Ok(Self {
            reply_language: Self::section(value.get("replyLanguage"), "replyLanguage")?,
            user_profile: Self::section(value.get("userProfile"), "userProfile")?,
        })
    }
}

/// Per-lane multi-backend state held alongside the legacy OMP fields.
pub(super) struct AgentBackend {
    mail_notes: Vec<crate::agent::journal::SessionMail>,
    turn_mail: (Option<u64>, Vec<String>),
    stopped_mail: Vec<String>,
    /// Since when queued mail lets a post of the owner's in the chat's group go first (`next_queued`).
    held_mail: Option<u64>,
    /// The report whose turn starts next, and when it was taken: others that wait can go in with it (`fold_reports`).
    report_head: Option<(String, u64)>,
    pub(super) accounts_override: Option<Arc<crate::accounts::AccountRegistry>>,
    pub backend: BackendId,
    pub account_id: Option<String>,
    pub model: Option<String>,
    // The account (and its alias table) arrives after construction. Never use this hint as a model.
    pending_claude_default: bool,
    pub sub_provider: Option<String>,
    scratch: Option<Arc<crate::agent::worker_scratch::Scratch>>,
    pub control_env: BTreeMap<String, String>,
    pub isolated_env: BTreeMap<String, String>,
    pub direct_api: Option<DirectApiConfig>,
    pub resume_handle: Option<ResumeHandle>,
    /// Local address to move once the replacement account issues its own handle.
    /// This id is never supplied to the replacement adapter.
    pub(super) switched_from: Option<String>,
    pub(super) home_privacy: crate::agentctl::service::home_repo::SessionPrivacy,
    pub active: Option<ActiveAgent>,
    pub registry: Option<Arc<AdapterRegistry>>,
    pub transcript: AgentTranscriptBridge,
    /// The tab's approval mode, stated to the backend on every start and resume. Every tab is
    /// [`ApprovalMode::Ask`] until configured from `tools.approvalMode` or a control.
    pub approval_mode: ApprovalMode,
    /// Raw Momo `tools.approvalMode` setting (`yolo`, `write`, `always-ask-cached`, `always-ask`)
    /// when configured, distinguishing `"always-ask"` (no session grant choice) from `"always-ask-cached"`.
    pub approval_setting: Option<String>,
    /// Serializes concurrent `set_setting("tools.approvalMode")` updates (#6).
    approval_update_lock: Arc<AsyncMutex<()>>,
    /// Live `(approval_mode, allow_session_grants)` shared with in-flight start / switch /
    /// lazy-start tasks so a policy change during startup is applied before any prompt runs (#9).
    approval_policy_shared: Arc<StdMutex<(ApprovalMode, bool)>>,
    /// The external omp's agent folder (`~/.omp/agent`): only read, once, for an approval mode an older Momo kept there.
    pub agent_dir: Option<PathBuf>,
    mcp_root: PathBuf,
    /// Last turn's public server states, reused by the inspector without a second file read.
    mcp_context: Option<String>,
    /// Momo's `prefs.json`, where `tools.approvalMode` of non-OMP tabs persists (`paths::APPROVAL_MODE_PREF`).
    pub approval_prefs: Option<PathBuf>,
    /// Settings › General's conversation language and profile as main renders them for omp's bridge
    /// (`<reply-language>`, `<user-profile>`): at the lane's open and again on change (`standing_sections_set`).
    pub person_sections: PersonSections,
    /// Approval cards open for the active session, by card id: the backend holds each action
    /// until the person's answer reaches it (`answer_approval`) or the card is withdrawn and the
    /// action declined (`withdraw_approvals`).
    approvals: HashMap<String, OpenApproval>,
    /// Momo confirmations and interactive forms both wait for a person or a withdrawal.
    control_cards: HashMap<String, OpenControlCard>,
    /// Shared monotonic per-turn lifecycle state so delayed completions from an earlier turn never
    /// terminate a newly started turn (including `steer` -> `send_turn` fallbacks).
    turn_state: Arc<StdMutex<TurnGenState>>,
    /// The desktop page ticket currently being admitted, scoped to this lane dispatch.
    pub(super) person_prompt_seq: Option<u64>,
    /// Only this generation can answer agent_control_turn positively, and only while live.
    person_turn_gen: Option<u64>,
    /// The running turn's stall watchdog (`stall.rs`), asked by the lane's timer.
    pub(super) stall: stall::TurnStallWatchdog,
    /// The compaction the person asked for, while it runs.
    compact_turn: Option<compact::CompactTurn>,
    /// Form the send order on the lane before spawning tasks. The session
    /// mutex alone orders lock attempts, not the messages the lane received.
    steer_tail: Option<tokio::sync::oneshot::Receiver<()>>,
    /// R7 P1-8: Per-tab monotonic adapter start epoch + async gate serializing concurrent starts
    /// and stops so racing `set_model` / `prompt` / `spawn_start` / `stop` calls can NEVER start
    /// two adapters concurrently or let a late completion overwrite the winning account.
    start_epoch: Arc<crate::control::session::Epoch>,
    cli_binding: Option<Binding>,
    pub(super) switch_binding: Option<Binding>,
    pub(super) start_gate: Arc<AsyncMutex<()>>,
    /// A detached stop still owns the old cwd and journal until the adapter confirms it.
    pub(super) stopping: Vec<watch::Receiver<bool>>,
    pub start_in_flight: bool,
    /// R8 P1-6: Profile-neutral conversation turns captured across an account/backend switch.
    pub handoff_history: Vec<crate::agent::types::HistoryMessage>,
    /// The bot this chat belongs to (`agent_control_bot`), whose section rides each turn's instruction channel
    /// (`bot_rules`).
    pub bot: Option<super::bot_rules::BotRules>,
    /// Newest publish. Receipts for delivered context live in `memory` and
    /// expire together on a restart, compaction or scope change.
    bot_digest: Option<Arc<super::bot_rules::Digest>>,
    memory: memory::Memory,
    /// Another session's agent opened this chat (`agent_control_worker`, `momo open`): the worker contract rides each
    /// turn's instruction channel, as omp's bridge registers it as a prompt section. A new session drops it. Kept on
    /// the resume handle (`metadata.worker`), as omp journals it, so a restart or reopen keeps the contract.
    pub worker: bool,
    /// Launch-only (receipt file, authenticated peer, managed rtab).
    pub(super) paired_item: Option<(String, String, String)>,
    /// Only a fresh worker explicitly opened without a worktree. Never a permission grant.
    plain_worker: bool,
    /// That worker's opener was a bot's chat (`bot_rules::plain_worker_contract`).
    bots_worker: bool,
    /// A worker on a backend with no instruction channel (generic PTY) whose conversation does not hold the contract
    /// yet: every prompt carries it ahead of the message until one is delivered. Kept on the handle
    /// (`metadata.workerContract`).
    worker_contract_pending: bool,
    /// The turn in flight carries the pending contract: delivered, the conversation holds it ([`Self::settle_turn`]).
    contract_sent: bool,
    /// The chat's serving speed (`agent::speed`), always one the current model offers. Saved on the resume handle
    /// (`metadata.speed`), so the pool keeps it with the tab across restarts, sleeps and reopens.
    pub speed: SpeedMode,
    pub(super) thinking_configured: Option<String>,
    pub(super) thinking_level: Option<String>,
    pub(super) judge: super::thinking::Judge,
    /// Other sessions' messages (`agent_control_aside`) waiting for the running turn to end ([`super::aside`]).
    pub(super) asides: super::aside::Asides,
    promoting: HashMap<u64, QueuedPrompt>,
    /// The resume handle changed under a speed change and the pool has not heard it yet ([`Self::take_changed_handle`]).
    handle_changed: bool,
    /// The session's title and who set it (`auto_title`), kept on the resume handle so the pool saves it with the tab.
    title: Option<SessionTitle>,
    /// The title request running for the current session: no second automatic one starts beside it, and dropping it
    /// calls it off (a typed name, ⌘N, a newer ✨, the tab's close).
    title_task: Option<TitleTask>,
    /// Which session a title request names: a new session moves it on, and an answer for an older one is dropped.
    title_epoch: u64,
    /// A host-issued restriction for the next turn (`agent_turn_scope`, a bot's memory upkeep): taken by the turn it
    /// starts, so it never outlives that turn, whether it ends, fails or is stopped.
    turn_scope: Option<crate::agent::TurnPermissionScope>,
    /// The memory upkeep holding this chat and how the last ones' turns ended (`agent_lane/turn_scope.rs`).
    scopes: turn_scope::Scopes,
    /// What the session's turns do, as their accepted events showed it (`get_state` → `turnState`, `isCompacting`).
    turn_observer: TurnObserver,
    /// Native Goal mode state for non-OMP tabs (`set_goal` / `get_goal`).
    pub(super) goal: Option<goal::NativeGoal>,
    pub(super) inherited_goal: Option<super::handoff::Goal>,
    /// Cumulative tokens and USD observed on this session (`get_session_stats`).
    pub(super) session_tokens: u64,
    output_rate: super::OutputRate,
    pub(super) session_cost_usd: f64,
    priced: bool,
    missing_prices: u64,
    provisional_cost: f64,
    provisional_missing: u64,
    /// Per-session context usage, runtime context window, and cumulative token breakdown (`context.rs`).
    context_usage: context::ContextUsageTracker,
    /// Frames a command produced besides its answer (the approval cards a Stop closed): the lane sends them right
    /// after the command ([`Self::take_outbox`]).
    outbox: Vec<Value>,
}

fn stamp_effort(handle: &mut ResumeHandle, configured: Option<&String>, resolved: Option<&String>) {
    for (key, value) in [
        ("effort", configured),
        (
            "resolvedEffort",
            resolved.filter(|_| configured.is_some_and(|e| e == "auto")),
        ),
    ] {
        if let Some(value) = value {
            handle.metadata.insert(key.into(), value.clone());
        } else {
            handle.metadata.remove(key);
        }
    }
}

/// `get_usage`, `get_available_models` or `get_providers` (`AgentBackend::computer_read`) in the shape an omp's bridge
/// answers: the usage ledger's reports (what the Usage view shows) with `active` on the account `own` runs on, and the
/// catalogs of the enabled accounts, `own`'s first, each row naming the account it runs on.
/// How long a `get_usage {refresh}` this computer answers waits for its accounts' reads, inside the 30 s a tool's
/// read of a tab has.
const COMPUTER_REFRESH_CAP: std::time::Duration = std::time::Duration::from_secs(20);

fn computer_data(
    kind: &str,
    registry: &crate::accounts::AccountRegistry,
    own: Option<&str>,
) -> Result<Value, Fault> {
    let mut accounts = registry
        .list()
        .map_err(|err| Fault::new("corrupt_accounts_store", err))?
        .accounts;
    if kind == "get_usage" {
        let book = crate::usage::book_for_dir(registry.user_data());
        let overview = book.overview(
            &accounts,
            crate::usage::UsageSort::default(),
            crate::clock::now_ms(),
        );
        let mut data = crate::usage::ipc::ledger_reports(&overview);
        for report in data["reports"].as_array_mut().into_iter().flatten() {
            let mine = own.is_some_and(|id| report["accountId"] == id);
            if let Some(report) = report.as_object_mut() {
                report.remove("active");
                if mine {
                    report.insert("active".into(), Value::Bool(true));
                }
            }
        }
        let prefs = registry.user_data().join("prefs.json");
        data["creditSpend"] = json!(matches!(
            crate::prefs::get(&prefs.to_string_lossy(), "creditSpend"),
            Ok(Some(Value::Bool(true)))
        ));
        return Ok(data);
    }
    accounts.retain(|account| account.enabled);
    accounts.sort_by_key(|account| own != Some(account.id.as_str()));
    let ready = |account: &crate::accounts::RegisteredAccount| {
        account.status == crate::accounts::AccountStatus::Ready
    };
    // Every enabled account's cached models, those of a ready account first: what a turn can run on, then what the
    // catalog lists of a provider whose account is signed out (`models.list {all}`, as stock lists one without any).
    let mut models = Vec::new();
    let (usable, signed_out): (Vec<_>, Vec<_>) =
        accounts.iter().partition(|account| ready(account));
    let usable_count = usable.iter().map(|a| a.cached_models.len()).sum::<usize>();
    for account in usable.into_iter().chain(signed_out) {
        for model in &account.cached_models {
            let mut row = json!({
                "provider": model.provider,
                "id": model.id,
                "name": model.name,
                "accountId": account.id,
                "backend": account.backend,
                "reasoning": model.reasoning,
            });
            if let Some(sub) = &model.sub_provider {
                row["subProvider"] = json!(sub);
            }
            if let Some(window) = model.context_window {
                row["contextWindow"] = json!(window);
            }
            models.push(row);
        }
    }
    if kind == "get_available_models" {
        models.truncate(usable_count);
        return Ok(json!({ "models": models }));
    }
    let mut seen = HashSet::new();
    models.retain(|row| seen.insert(format!("{}/{}", row["provider"], row["id"])));
    // One row per provider in the accounts' order, signed in while one of its accounts is ready.
    let mut signed_in: Vec<(&str, Vec<&str>)> = Vec::new();
    for account in &accounts {
        for provider in account
            .cached_models
            .iter()
            .map(|model| model.provider.as_str())
        {
            let index = signed_in
                .iter()
                .position(|(id, _)| *id == provider)
                .unwrap_or_else(|| {
                    signed_in.push((provider, Vec::new()));
                    signed_in.len() - 1
                });
            let labels = &mut signed_in[index].1;
            if ready(account) && !labels.contains(&account.label.as_str()) {
                labels.push(&account.label);
            }
        }
    }
    let providers: Vec<Value> = signed_in
        .into_iter()
        .map(|(id, labels)| {
            let count = models.iter().filter(|row| row["provider"] == id).count();
            let mut row = json!({"id": id, "name": id, "authenticated": !labels.is_empty(), "modelCount": count});
            if !labels.is_empty() {
                row["account"] = json!(labels.join(", "));
            }
            row
        })
        .collect();
    Ok(json!({ "providers": providers, "models": models }))
}

impl AgentBackend {
    pub(super) fn new(
        backend: BackendId,
        model: Option<String>,
        direct_api: Option<DirectApiConfig>,
        resume_handle: Option<ResumeHandle>,
    ) -> Self {
        crate::agent::user_mcp::install_bot_scope(crate::agentctl::service::bot_host_mcp);
        let saved_speed = resume_handle
            .as_ref()
            .and_then(speed::speed_of_handle)
            .unwrap_or_default();
        let title = resume_handle.as_ref().and_then(SessionTitle::of_handle);
        let mark = resume_handle
            .as_ref()
            .and_then(|h| h.metadata.get(ResumeHandle::WORKER_KEY))
            .cloned();
        let mark = mark.as_deref();
        Self {
            mail_notes: Vec::new(),
            turn_mail: Default::default(),
            stopped_mail: Vec::new(),
            held_mail: None,
            report_head: None,
            accounts_override: None,
            backend,
            account_id: None,
            pending_claude_default: backend
                == BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode)
                && model
                    .as_deref()
                    .is_some_and(crate::accounts::models::is_default_alias),
            model: model.as_deref().and_then(concrete_model).map(str::to_owned),
            sub_provider: None,
            scratch: None,
            control_env: BTreeMap::new(),
            isolated_env: BTreeMap::new(),
            direct_api,
            judge: Default::default(),
            asides: Default::default(),
            promoting: HashMap::new(),
            thinking_level: resume_handle
                .as_ref()
                .and_then(|h| h.metadata.get("resolvedEffort"))
                .cloned(),
            thinking_configured: resume_handle
                .as_ref()
                .and_then(|h| h.metadata.get("effort").cloned()),
            worker: resume_handle.as_ref().is_some_and(ResumeHandle::is_worker),
            paired_item: None,
            plain_worker: matches!(mark, Some(PLAIN_WORKER | BOTS_PLAIN_WORKER)),
            bots_worker: mark == Some(BOTS_PLAIN_WORKER),
            worker_contract_pending: !super::bot_rules::takes_instructions(backend)
                && resume_handle.as_ref().is_some_and(|h| {
                    h.metadata.get(WORKER_CONTRACT_KEY).map(String::as_str) == Some(PENDING)
                }),
            contract_sent: false,
            resume_handle,
            switched_from: None,
            home_privacy: Default::default(),
            active: None,
            registry: None,
            transcript: AgentTranscriptBridge::default(),
            approval_mode: ApprovalMode::Ask,
            approval_setting: None,
            approval_update_lock: Arc::new(AsyncMutex::new(())),
            approval_policy_shared: Arc::new(StdMutex::new((ApprovalMode::Ask, true))),
            agent_dir: None,
            mcp_root: crate::paths::momo_home().join(".momo"),
            mcp_context: None,
            approval_prefs: None,
            person_sections: PersonSections::default(),
            approvals: HashMap::new(),
            control_cards: HashMap::new(),
            turn_state: Arc::new(StdMutex::new(TurnGenState::default())),
            person_prompt_seq: None,
            person_turn_gen: None,
            stall: stall::TurnStallWatchdog::default(),
            compact_turn: None,
            steer_tail: None,
            start_epoch: Arc::new(crate::control::session::Epoch::new(0)),
            cli_binding: None,
            switch_binding: None,
            start_gate: Arc::new(AsyncMutex::new(())),
            stopping: Vec::new(),
            start_in_flight: false,
            handoff_history: Vec::new(),
            bot: None,
            bot_digest: None,
            memory: Default::default(),
            speed: saved_speed,
            handle_changed: false,
            title,
            title_task: None,
            title_epoch: 0,
            turn_scope: None,
            scopes: turn_scope::Scopes::default(),
            turn_observer: TurnObserver::default(),
            goal: None,
            inherited_goal: None,
            session_tokens: 0,
            output_rate: Default::default(),
            session_cost_usd: 0.0,
            priced: false,
            missing_prices: 0,
            provisional_cost: 0.,
            provisional_missing: 0,
            context_usage: context::ContextUsageTracker::default(),
            outbox: Vec::new(),
        }
    }

    /// The frames the last command produced besides its answer, to send now.
    pub(super) fn take_outbox(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.outbox)
    }

    /// A restored tab's title that its saved layout kept rather than a handle (a name typed before the backend gave
    /// the session one); a title on the handle wins.
    pub(super) fn with_saved_title(mut self, text: Option<String>, source: Option<&str>) -> Self {
        if self.title.is_none()
            && let Some(text) = text.map(|text| text.trim().to_owned())
            && usable_session_title(&text)
        {
            self.title = Some(SessionTitle {
                text,
                source: TitleSource::parse(source),
            });
        }
        self
    }

    pub(super) fn current_start_epoch(&self) -> u64 {
        *self.start_epoch.borrow()
    }

    fn leave_account(&mut self, next: BackendId) {
        self.memory = Default::default();
        let history = self.transcript.extract_history_messages();
        if !history.is_empty() {
            self.handoff_history = history;
        }
        let old = self.resume_handle.take();
        if let Some(handle) = &old {
            // Privacy follows the chat even across different backends.
            self.home_privacy.leave(handle);
        }
        if next != self.backend {
            self.switched_from = None;
        } else if let Some(handle) = old.filter(|h| h.backend == next) {
            self.switched_from = Some(handle.native_id);
        }
    }

    pub(super) fn commit_switch(&mut self, sw: CommittedAccountSwitch, binding: Option<Binding>) {
        self.leave_account(sw.backend);
        self.cli_binding = binding;
        self.account_id = Some(sw.account_id);
        self.backend = sw.backend;
        self.model = Some(sw.model);
        self.sub_provider = sw.sub_provider;
        self.isolated_env = sw.isolated_env;
        self.direct_api = sw.direct_api;
        self.clamp_model_options();
        self.transcript.reset();
        self.mcp_context = None;
        if let Some(binding) = &self.cli_binding {
            binding.attach();
        }
    }

    pub(super) fn revoke_start(&mut self) {
        self.cli_binding = None;
        self.switch_binding = None;
        self.start_epoch.send_modify(|epoch| *epoch += 1);
    }

    fn begin_start(
        &mut self,
    ) -> (
        u64,
        Arc<crate::control::session::Epoch>,
        Arc<AsyncMutex<()>>,
    ) {
        let next = self.current_start_epoch() + 1;
        self.memory = Default::default();
        self.switch_binding = None;
        self.start_epoch.send_replace(next);
        self.start_in_flight = true;
        (
            next,
            Arc::clone(&self.start_epoch),
            Arc::clone(&self.start_gate),
        )
    }

    /// Home opens by owned handle alone. Resolve on wake, before quota routing or building
    /// the session spec, so dormant tabs never have to replay their journals at startup.
    pub(super) fn restore_model(&mut self, cwd: &str) {
        if self.model.is_some() || self.is_omp() {
            return;
        }
        let account = self.account_id.as_deref();
        if let Some(handle) = &self.resume_handle
            && handle.backend == self.backend
            && let Some(store) = self.effective_registry().journal_store()
            && let Some(model) = store.resume_model(handle, account)
        {
            self.model = Some(model);
        } else if !self.worker
            && let Some((model, picked)) =
                crate::agentctl::service::bot_chat_model(cwd, self.backend)
        {
            self.model = Some(model);
            if picked.sub_provider.is_some() {
                self.sub_provider = picked.sub_provider;
            }
            if picked.effort.is_some() && self.thinking_configured.is_none() {
                self.set_effort(picked.effort);
            }
        } else if let Some((model, provider)) =
            account.and_then(|id| self.accounts().default_model_for(id))
        {
            self.model = Some(model);
            self.sub_provider = provider;
        }
        if self.model.is_some() {
            self.clamp_model_options();
        }
    }

    pub(super) fn with_account(
        mut self,
        account_id: Option<String>,
        sub_provider: Option<String>,
        isolated_env: BTreeMap<String, String>,
    ) -> Self {
        self.account_id = account_id;
        self.sub_provider = sub_provider;
        self.isolated_env = isolated_env;
        self.clamp_model_options();
        self.handle_changed = false;
        self
    }

    /// A fresh tab's speed from its orchestration role (`sidecar.open {speed}`), clamped to the model.
    pub(super) fn with_speed(mut self, speed: SpeedMode) -> Self {
        self.speed = speed;
        self.clamp_model_options();
        self.handle_changed = false;
        self
    }

    /// A fresh tab's reasoning effort from its orchestration role (`sidecar.open {effort}`): it replaces a level a
    /// saved effort-row id implied, and is dropped when the model does not offer it (auto when the model has a choice).
    pub(super) fn with_effort(mut self, effort: String) -> Self {
        self.set_effort(Some(effort));
        self.clamp_model_options();
        self.handle_changed = false;
        self
    }

    /// The tiers the current model offers. Stock omp answers for an OMP tab itself; a provider-reported tier list
    /// on the account's model (`AccountModelDescriptor.service_tiers`) refines the backend's rule.
    pub(super) fn speed_support(&self) -> SpeedSupport {
        self.speed_support_for(
            self.account_id.as_deref(),
            self.model.as_deref().unwrap_or_default(),
            self.sub_provider.as_deref(),
        )
    }

    pub(super) fn accounts(&self) -> Arc<crate::accounts::AccountRegistry> {
        self.accounts_override
            .clone()
            .unwrap_or_else(crate::accounts::shared_registry)
    }

    /// The reads of this computer's accounts an omp answers through its bridge (`usage`, `providers`; an agent's
    /// `usage.read` and `models.list`, a session opened with a model): this runtime has no bridge, so it answers them
    /// from the same account registry and usage book. `None` for any other command. A `refresh` asks the providers
    /// now, as the Usage view's refresh does; the file reads run off the lane.
    pub(super) fn computer_read(
        &self,
        command: &Value,
    ) -> Option<impl std::future::Future<Output = Result<Value, Fault>> + Send + 'static> {
        let kind = command["type"].as_str()?.to_owned();
        if !matches!(
            kind.as_str(),
            "get_usage" | "get_available_models" | "get_providers"
        ) {
            return None;
        }
        let refresh = kind == "get_usage" && command["refresh"] == true;
        let id = command["id"].clone();
        let registry = self.accounts();
        let own = self.account_id.clone();
        Some(async move {
            if refresh {
                let (registry, book) = (
                    Arc::clone(&registry),
                    crate::usage::book_for_dir(registry.user_data()),
                );
                let reading = tokio::spawn(async move {
                    let options = crate::usage::active::RefreshOptions {
                        force: true,
                        ..Default::default()
                    };
                    crate::usage::active::refresh(&registry, &book, &options).await;
                });
                // A provider's read may take up to `READ_BOUND` (35 s), past the caller's 30 s: the answer is the
                // ledger as it stands then, and the reads still under way land in it for the next one.
                if tokio::time::timeout(COMPUTER_REFRESH_CAP, reading)
                    .await
                    .is_err()
                {
                    eprintln!(
                        "momo-agentctl: usage refresh still running; answered with the readings so far"
                    );
                }
            }
            let read = kind.clone();
            let data = tokio::task::spawn_blocking(move || {
                computer_data(&read, &registry, own.as_deref())
            })
            .await
            .map_err(Fault::internal)??;
            let mut response =
                json!({"type": "response", "command": kind, "success": true, "data": data});
            if !id.is_null() {
                response["id"] = id;
            }
            Ok(response)
        })
    }

    fn descriptor(
        &self,
        account_id: Option<&str>,
        model_id: &str,
        sub_provider: Option<&str>,
    ) -> Option<crate::accounts::AccountModelDescriptor> {
        let account_id = account_id?;
        self.accounts()
            .get_account(account_id)
            .filter(|account| account.enabled)?
            .cached_models
            .into_iter()
            .find(|m| {
                m.answers_to(model_id)
                    && (m.sub_provider.is_none()
                        || sub_provider.is_none()
                        || m.sub_provider.as_deref() == sub_provider)
            })
    }

    fn speed_support_for(
        &self,
        account_id: Option<&str>,
        model_id: &str,
        sub_provider: Option<&str>,
    ) -> SpeedSupport {
        // A saved alias (`default`) reads as the model it names: its tiers and, unreported, its id's Fast.
        let (model_id, tiers) = match self.descriptor(account_id, model_id, sub_provider) {
            Some(m) => (m.id, m.service_tiers),
            None => (model_id.to_owned(), None),
        };
        speed::speed_support(self.backend, &model_id, sub_provider, tiers.as_deref())
    }

    /// A placeholder never supplies a route. Reuse the current pair only for the same
    /// binding. Switching accounts must resolve both fields on the destination.
    pub(super) fn requested_selection(
        &self,
        account_id: Option<&str>,
        backend: BackendId,
        model: &str,
        sub_provider: Option<String>,
    ) -> Result<(String, Option<String>), Fault> {
        if let Some(id) = concrete_model(model) {
            return Ok((id.to_owned(), sub_provider));
        }
        if backend == self.backend
            && account_id == self.account_id.as_deref()
            && let Some(id) = self.model.as_deref().and_then(concrete_model)
        {
            return Ok((id.to_owned(), self.sub_provider.clone()));
        }
        if let Some(account_id) = account_id {
            let accounts = self.accounts();
            if let Some(id) = accounts.claude_alias_model(account_id, model) {
                return Ok((id, None));
            }
            if let Some(selection) = accounts.default_model_for(account_id) {
                return Ok(selection);
            }
        }
        Err(Fault::new("invalid_params", "Choose a concrete model"))
    }

    fn turn_selection<'a>(&'a self, request: &'a Value) -> (Option<&'a str>, Option<&'a str>) {
        let current = (self.model.as_deref(), self.sub_provider.as_deref());
        let model = match request["model"].as_str() {
            Some(id) => match concrete_model(id) {
                Some(id) => Some(id),
                None => return current,
            },
            None => current.0,
        };
        let sub = request.get("subProvider").map_or(current.1, Value::as_str);
        (model, sub.map(str::trim).filter(|s| !s.is_empty()))
    }

    pub(super) fn turn_levels(&self, request: &Value) -> Vec<String> {
        let (model, sub) = self.turn_selection(request);
        let mut levels = self
            .descriptor(self.account_id.as_deref(), model.unwrap_or_default(), sub)
            .map(|m| m.reasoning_efforts)
            .unwrap_or_default();
        levels.retain(|l| !l.is_empty() && l != "auto");
        levels.sort_by_key(|l| crate::accounts::models::ladder_rank(l));
        levels.dedup();
        levels
    }

    fn effort_levels(&self) -> Vec<String> {
        self.turn_levels(&Value::Null)
    }

    fn set_effort(&mut self, effort: Option<String>) {
        self.thinking_level = effort.clone().filter(|e| e != "auto");
        self.thinking_configured = effort;
        self.stamp_effort();
    }

    pub(super) fn stamp_effort(&mut self) {
        if let Some(handle) = self.resume_handle.as_mut() {
            stamp_effort(
                handle,
                self.thinking_configured.as_ref(),
                self.thinking_level.as_ref(),
            );
            self.handle_changed = true;
        }
    }

    /// The model, provider, speed and effort `request` asks of its turn, over the tab's own; the transcript notes
    /// the effort.
    fn choose_turn_options(&mut self, request: &Value, input: &mut TurnInput) {
        let (model, provider) = self.turn_selection(request);
        input.model_override = model.map(str::to_owned);
        input.sub_provider = provider.map(str::to_owned);
        input.sub_provider_override = Some(input.sub_provider.clone());
        input.speed = if (model, provider) == (self.model.as_deref(), self.sub_provider.as_deref())
        {
            self.turn_speed()
        } else {
            // None inherits the session's speed, so even a tierless override needs explicit Standard.
            let support = self.speed_support_for(
                self.account_id.as_deref(),
                model.unwrap_or_default(),
                provider,
            );
            Some(support.clamp(self.speed))
        };
        let role = self.judge.role.as_deref();
        input.image_session = role == Some("image");
        input.tool_role = crate::agent::effort::Role::for_session(
            role,
            self.bot.is_some() || role == Some("defaultCoordinator"),
            self.worker,
        );
        let levels = self.turn_levels(request);
        if self.thinking_configured.as_deref() == Some("auto") {
            input.effort =
                self.local_effort(&input.prompt, !input.attachments.is_empty(), &levels, false);
            if crate::accounts::models::supports_auto(&levels) {
                input.auto_levels = levels;
            }
            // A live steer can still be refused. Only publish the new level
            // once the adapter confirms the change on the active turn.
            if input.turn_id.is_none() && self.active_turn_in_flight() {
                return;
            }
            let frame = self.resolved_frame(input.effort.clone());
            self.outbox.push(frame);
        } else {
            input.effort = self
                .thinking_level
                .clone()
                .filter(|level| levels.contains(level));
        }
        // Some CLIs start a turn without echoing a model. Seed each new request
        // (never a live steer) and let a provider's TurnStarted override it.
        if input.turn_id.is_some() {
            self.transcript.model.clone_from(&input.model_override);
        }
        self.transcript.set_turn_effort(input.effort.clone());
    }

    fn resolved_frame(&mut self, level: Option<String>) -> Value {
        self.thinking_level = level;
        self.stamp_effort();
        let mut frame = json!({"type":"thinking_level_changed","configured":"auto"});
        if let Some(level) = &self.thinking_level {
            frame["thinkingLevel"] = json!(level);
            frame["resolved"] = json!(level);
        }
        frame
    }

    /// What a turn says about speed: the chat's speed on a model that has tiers, nothing on one that has none.
    pub(super) fn turn_speed(&self) -> Option<SpeedMode> {
        self.speed_support().any().then_some(self.speed)
    }

    /// A model id saved before its account's catalog collapsed effort rows into one family row
    /// (`gemini-4-neon-high`, from a resumed chat, a role or a tab selection) opens as that family
    /// with that effort (`accounts::models::effort_variant_of`), so it keeps the model and level it ran on.
    fn adopt_effort_variant(&mut self) {
        let (Some(account_id), Some(model_id)) =
            (self.account_id.as_deref(), self.model.as_deref())
        else {
            return;
        };
        let Some(account) = self
            .accounts()
            .get_account(account_id)
            .filter(|account| account.enabled)
        else {
            return;
        };
        let Some((family, level)) =
            crate::accounts::models::effort_variant_of(&account.cached_models, model_id)
        else {
            return;
        };
        let (family, level) = (family.id.clone(), level.to_owned());
        self.model = Some(family);
        if self
            .thinking_configured
            .as_deref()
            .is_none_or(|e| e == "auto")
        {
            self.set_effort(Some(level));
        }
    }

    /// Back to Standard when the model (or account) no longer offers the chosen tier.
    pub(super) fn clamp_model_options(&mut self) {
        if self.pending_claude_default
            && let Some(account) = self.account_id.as_deref()
        {
            self.pending_claude_default = false;
            if self.model.is_none() {
                self.model = self.accounts().claude_alias_model(account, "default");
            }
        }
        // A dormant Home can have only a handle. Keep its options until restore_model
        // reads the journal and can validate them against the actual model.
        if self.model.is_none() && self.resume_handle.is_some() {
            return;
        }
        self.adopt_effort_variant();
        self.judge.cancel();
        let levels = self.effort_levels();
        let configured = self
            .thinking_configured
            .clone()
            .filter(|e| e != "auto" && levels.contains(e))
            .or_else(|| crate::accounts::models::supports_auto(&levels).then(|| "auto".into()));
        let resolved = self.thinking_level.take().filter(|e| {
            self.thinking_configured.as_deref() == Some("auto")
                && configured.as_deref() == Some("auto")
                && levels.contains(e)
        });
        self.set_effort(configured);
        if resolved.is_some() {
            self.thinking_level = resolved;
            self.stamp_effort();
        }
        let clamped = self.speed_support().clamp(self.speed);
        if clamped != self.speed {
            self.speed = clamped;
            self.stamp_speed();
        }
    }

    fn set_speed(&mut self, mode: SpeedMode) {
        if self.speed != mode {
            self.speed = mode;
            self.stamp_speed();
        }
    }

    fn stamp_speed(&mut self) {
        if let Some(handle) = self.resume_handle.as_mut() {
            let before = speed::speed_of_handle(handle);
            speed::stamp_handle(handle, self.speed);
            if speed::speed_of_handle(handle) != before {
                self.handle_changed = true;
            }
        }
    }

    /// Takes a new resume handle from the backend, carrying the chat's speed, effort and worker mark on it, and the
    /// account it runs under: a turn's handle comes from the backend's stream, which names none, and a relaunch reopens
    /// a worker from its marker by that handle alone (#609: on another account's home the thread is not found).
    pub(super) fn adopt_handle(&mut self, handle: ResumeHandle) -> ResumeHandle {
        self.adopt_turn_handle(handle, None)
    }

    pub(super) fn adopt_turn_handle(
        &mut self,
        mut handle: ResumeHandle,
        started: Option<u64>,
    ) -> ResumeHandle {
        self.home_privacy.named(&handle);
        if handle.account_id().is_none()
            && handle.backend == self.backend
            && matches!(
                handle.backend.kind(),
                BackendKind::ProviderCli | BackendKind::DirectApi
            )
            && let Some(account) = &self.account_id
        {
            handle.set_account_id(account.clone());
        }
        if let Some(old) = self.resume_handle.as_ref()
            && (old.backend != handle.backend
                || old.native_id != handle.native_id
                || !old.compatible_with_account(handle.account_id()))
        {
            let state = self.turn_state.relock();
            if !state.active_turn_in_flight
                || started != Some(state.turn_gen)
                || self.backend != handle.backend
                || !self.memory.home.promote(state.turn_gen, old, &handle)
            {
                let home = self.memory.home.after_identity_change(started);
                self.memory = Default::default();
                self.memory.home = home;
            }
        }
        speed::stamp_handle(&mut handle, self.speed);
        stamp_effort(
            &mut handle,
            self.thinking_configured.as_ref(),
            self.thinking_level.as_ref(),
        );
        self.stamp_worker_on(&mut handle);
        SessionTitle::stamp(self.title.as_ref(), &mut handle);
        self.bind_scratch(&handle.native_id);
        self.resume_handle = Some(handle.clone());
        self.handle_changed = false;
        handle
    }

    /// The worker mark on `handle`: a worker's, and whether its contract still waits for the next prompt.
    fn stamp_worker_on(&self, handle: &mut ResumeHandle) {
        if self.worker {
            handle.metadata.insert(
                ResumeHandle::WORKER_KEY.into(),
                match (self.plain_worker, self.bots_worker) {
                    (true, true) => BOTS_PLAIN_WORKER,
                    (true, false) => PLAIN_WORKER,
                    _ => "1",
                }
                .into(),
            );
        } else {
            handle.metadata.remove(ResumeHandle::WORKER_KEY);
        }
        if self.worker && self.worker_contract_pending {
            handle
                .metadata
                .insert(WORKER_CONTRACT_KEY.into(), PENDING.into());
        } else {
            handle.metadata.remove(WORKER_CONTRACT_KEY);
        }
    }

    /// The worker mark changed: the handle the pool saves says so.
    fn restamp_worker(&mut self) {
        let Some(mut handle) = self.resume_handle.take() else {
            return;
        };
        let before = handle.metadata.clone();
        self.stamp_worker_on(&mut handle);
        if handle.metadata != before {
            self.handle_changed = true;
        }
        self.resume_handle = Some(handle);
    }

    pub(super) fn paired_session_visible(&self) -> bool {
        let Some((file, _, _)) = &self.paired_item else {
            return false;
        };
        let Some(profile) = std::path::Path::new(file).parent() else {
            return false;
        };
        let Some(handle) = self.resume_handle.as_ref() else {
            return false;
        };
        crate::sessions::ipc::peer::hidden_paths(&profile.join("prefs.json").to_string_lossy())
            .is_ok_and(|hidden| !crate::sessions::agent_journal_hidden(profile, &hidden, handle))
    }

    fn paired_assignment(&self, session: &str) -> Option<(String, u64)> {
        let (file, peer, tab) = self.paired_item.as_ref()?;
        crate::agentctl::service::paired_item::assignment(
            file.as_ref(),
            peer,
            Some(tab),
            Some(session),
        )
    }

    fn scratch_key(&self, session: &str) -> Option<String> {
        let profile = self.accounts_override.as_ref()?.user_data();
        crate::agent::worker_scratch::session_key(
            profile,
            self.backend,
            self.account_id.as_deref(),
            session,
        )
    }

    pub(super) fn bind_scratch(&self, session: &str) {
        if let Some(dir) = &self.scratch
            && let Some(key) = self.scratch_key(session)
            && let Err(error) = dir.bind(&key)
        {
            eprintln!("Worker scratch binding failed: {error}");
        }
    }

    pub(super) fn remove_scratch_on_drop(&self, remove: bool) {
        if let Some(dir) = &self.scratch {
            dir.remove_on_drop(remove);
        }
    }

    fn detach_scratch(&mut self, remove: bool) {
        self.remove_scratch_on_drop(remove);
        self.scratch = None;
        self.control_env.remove(crate::agent::worker_scratch::ENV);
    }

    // Switching away from a saved stock session does not close that conversation.
    pub(super) fn switch_stock_scratch(&mut self, cwd: &str, session: Option<&str>) {
        if self.scratch.is_some() && self.accounts_override.is_some() {
            self.detach_scratch(false);
            self.prepare_scratch(cwd, session);
        }
    }

    // Issued before the adapter starts, even when the worker contract arrives later.
    pub(super) fn prepare_scratch(&mut self, cwd: &str, session: Option<&str>) {
        use crate::agent::worker_scratch::Scratch;
        if self.scratch.is_none()
            && !self.bot_folder(cwd)
            && crate::agentctl::service::bot_host_mcp(cwd).is_none()
        {
            let dir = if self.accounts_override.is_some() {
                let key = self
                    .resume_handle
                    .as_ref()
                    .map(|h| h.native_id.as_str())
                    .or(session)
                    .and_then(|id| self.scratch_key(id));
                Scratch::for_session(key.as_deref())
            } else {
                Scratch::new()
            };
            match dir {
                Ok(dir) => {
                    self.control_env
                        .insert(crate::agent::worker_scratch::ENV.into(), dir.path());
                    self.scratch = Some(Arc::new(dir));
                }
                Err(error) => eprintln!("Worker scratch unavailable: {error}"),
            }
        }
    }

    /// Marks the chat a worker (`agent_control_worker`). A backend without an instruction channel gets the contract
    /// ahead of its prompts until one is delivered: its conversation keeps it from there on.
    pub(super) fn mark_worker(&mut self, cwd: &str) {
        self.prepare_scratch(cwd, None);
        if !self.worker {
            self.worker = true;
            self.worker_contract_pending = !super::bot_rules::takes_instructions(self.backend);
        }
        self.restamp_worker();
        self.hold_worker_mark();
    }

    /// An Antigravity worker with no conversation yet keeps its mark on a pending conversation handle, the kind its
    /// first turn would name: the pool saves it, so a restart before that turn still reopens a worker whose first
    /// prompt carries the contract.
    fn hold_worker_mark(&mut self) {
        let antigravity = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        if !self.worker || self.resume_handle.is_some() || self.backend != antigravity {
            return;
        }
        let Ok(mut handle) = crate::agent::backends::antigravity::new_pending_conversation() else {
            return;
        };
        if let Some(account) = &self.account_id {
            handle.set_account_id(account.clone());
        }
        self.adopt_handle(handle);
        self.handle_changed = true;
    }

    /// A turn ended: the pending contract it carried is in the conversation once the turn was delivered. One
    /// stopped, failed or refused before that leaves it pending, so the next prompt carries it again.
    pub(super) fn settle_turn(&mut self, event: &AgentEvent) {
        let AgentEvent::TurnFinished { reason, .. } = event else {
            return;
        };
        if *reason == TurnFinishReason::Completed {
            self.memory.home.complete_text(&self.transcript.text);
        }
        self.memory.finish(*reason);
        self.note_scope_turn_finished(event);
        if !reason.delivered() {
            let _ = self.restore_mail(false);
        }
        if std::mem::take(&mut self.contract_sent) && reason.delivered() {
            self.worker_contract_pending = false;
            self.restamp_worker();
        }
    }

    fn maintenance_allowed(&self) -> bool {
        self.approval_mode == ApprovalMode::FullAccess && self.bot.is_none()
    }

    fn worker_instructions(&self) -> &'static str {
        if self.plain_worker && self.maintenance_allowed() {
            super::bot_rules::plain_worker_contract(self.bots_worker)
        } else {
            super::bot_rules::worker_contract()
        }
    }

    /// The message a prompt sends: a pending worker contract goes ahead of it on a backend without an instruction
    /// channel, until a turn with it is delivered ([`Self::settle_turn`]).
    fn prompt_text(&mut self, text: String) -> String {
        if !(self.worker && self.worker_contract_pending) {
            return text;
        }
        self.contract_sent = true;
        format!(
            "{}

{text}",
            self.worker_instructions()
        )
    }

    /// The conversation's earlier messages were folded into a summary, and with them what Momo had told the agent
    /// beside its messages: the notes it read, and the bot's digest (open items, what waits on the owner), also one
    /// the turn in flight carries. The next turn says them again.
    fn context_compacted(&mut self, now_ms: u64) {
        self.memory = Default::default();
        self.context_usage.on_compacted(now_ms);
    }

    /// The resume handle once after a speed change rewrote it, for the pool to save.
    pub(super) fn take_changed_handle(&mut self) -> Option<ResumeHandle> {
        if !std::mem::take(&mut self.handle_changed) {
            return None;
        }
        self.resume_handle.clone()
    }

    /// The session's title, when it has one.
    pub(super) fn title(&self) -> Option<&str> {
        self.title.as_ref().map(|title| title.text.as_str())
    }

    /// The session's title and who set it.
    pub(super) fn session_title(&self) -> Option<&SessionTitle> {
        self.title.as_ref()
    }

    /// Calls off the title request running now, if any: its answer, should one still come, names nothing.
    pub(super) fn cancel_title(&mut self) {
        if self.title_task.take().is_some() {
            self.title_epoch += 1;
        }
    }

    /// Sets the session's title from `source` and puts it on the handle the pool saves. A title the person typed also
    /// calls off any automatic one still on its way.
    fn set_title(&mut self, text: String, source: TitleSource) {
        if source == TitleSource::User {
            self.cancel_title();
        }
        let title = SessionTitle { text, source };
        if self.title.as_ref() == Some(&title) {
            return;
        }
        if let Some(handle) = self.resume_handle.as_ref()
            && let Some(id) = handle.journal_id()
            && let Some(store) = self.effective_registry().journal_store()
            && store
                .set_catalog_title(&id, handle.backend, &title.text)
                .is_err()
        {
            eprintln!("[session-catalog] could not persist the native session title");
        }
        self.title = Some(title);
        if let Some(handle) = self.resume_handle.as_mut() {
            SessionTitle::stamp(self.title.as_ref(), handle);
            self.handle_changed = true;
        }
    }

    /// The title request due now, if any. `force` (✨) asks even over a title and calls off one already running;
    /// otherwise only an untitled session asks, once, while the prefs allow automatic titles and no request runs.
    /// Either needs the session's first message to have words.
    pub(super) fn title_job(&mut self, force: bool) -> Option<TitleJob> {
        if !force && (self.title_task.is_some() || self.title.is_some()) {
            return None;
        }
        let user_data = self.accounts().user_data().to_path_buf();
        if !force && !super::auto_title::enabled_in(&user_data) {
            return None;
        }
        let input = self
            .transcript
            .extract_history_messages()
            .into_iter()
            .filter(|message| message.role == "user")
            .find_map(|message| super::auto_title::title_input(&message.content))?;
        self.cancel_title();
        let cancel = TitleCancel::new();
        self.title_task = Some(TitleTask::new(self.title_epoch, cancel.clone()));
        Some(TitleJob {
            epoch: self.title_epoch,
            input,
            targets: self.title_targets(),
            registry: self.effective_registry(),
            timeout: super::auto_title::ASK_TIMEOUT,
            budget: super::auto_title::JOB_BUDGET,
            force,
            user_data,
            scratch_root: std::env::temp_dir(),
            cancel,
        })
    }

    /// A title request's answer: the session's automatic title now, or why it was dropped: `superseded` when it named a
    /// session this tab no longer holds, was called off or a title the person typed came first, `disabled` when
    /// Settings › Session titles went off meanwhile (an automatic request), `none` when there was no title.
    pub(super) fn finish_title(
        &mut self,
        epoch: u64,
        force: bool,
        title: Option<String>,
    ) -> Result<String, &'static str> {
        if self
            .title_task
            .as_ref()
            .is_none_or(|task| task.epoch != epoch)
        {
            return Err("superseded");
        }
        let cancelled = self.title_task.take().is_some_and(|task| task.cancelled());
        if cancelled {
            return Err("superseded");
        }
        if !force && !super::auto_title::enabled_in(self.accounts().user_data()) {
            return Err("disabled");
        }
        let title = title
            .filter(|text| usable_session_title(text))
            .ok_or("none")?;
        if !force && self.title.is_some() {
            return Err("superseded");
        }
        self.set_title(title.clone(), TitleSource::Auto);
        Ok(title)
    }

    /// Who a title is asked of: the `fastHelper` orchestration role, then the tab's own account and model.
    fn title_targets(&self) -> Vec<TitleTarget> {
        let accounts = self.accounts();
        let mut targets = Vec::new();
        if let Ok(orchestration) = accounts.orchestration_get()
            && let Some(helper) = orchestration.config.fast_helper
            && let Some(account) = accounts.get_account(&helper.account_id)
            && let Ok(resolved) = accounts.resolve_session(&helper.account_id)
        {
            targets.push(TitleTarget {
                backend: account.backend,
                account_id: Some(helper.account_id),
                model: Some(helper.model_id),
                sub_provider: helper.sub_provider,
                isolated_env: resolved.isolated_env,
                api_config: account_api_config(account.backend, resolved.custom_base_url),
            });
        }
        targets.push(TitleTarget {
            backend: self.backend,
            account_id: self.account_id.clone(),
            model: self.model.clone(),
            sub_provider: self.sub_provider.clone(),
            isolated_env: self.own_isolated_env(),
            api_config: self.own_api_config(),
        });
        super::auto_title::usable_targets(targets)
    }

    /// `get_state`'s speed fields, named as stock omp's (`fastModeEnabled`, `ultrafastEnabled`, …).
    fn speed_state(&self) -> Value {
        let support = self.speed_support();
        json!({
            "fastModeSupported": support.fast,
            "ultrafastSupported": support.ultrafast,
            "fastModeEnabled": !self.speed.is_standard(),
            "fastModeActive": !self.speed.is_standard(),
            "ultrafastEnabled": self.speed == SpeedMode::Ultrafast,
        })
    }

    /// Stock's `set_fast_mode` / Momo's `set_ultrafast_mode` on an agent tab: on refuses a tier the model lacks,
    /// off always succeeds (fast off clears Ultrafast too, as stock's does).
    fn speed_command(&mut self, ultrafast: bool, parsed: &Value) -> Result<Value, Fault> {
        let enabled = parsed
            .get("enabled")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                Fault::new("invalid_params", "speed commands require boolean `enabled`")
            })?;
        let tier = if ultrafast {
            SpeedMode::Ultrafast
        } else {
            SpeedMode::Fast
        };
        if enabled {
            if !self.speed_support().offers(tier) {
                return Err(Fault::new(
                    "unsupported",
                    if ultrafast {
                        "Ultrafast is unavailable for the current model."
                    } else {
                        "Fast mode is unavailable for the current model."
                    },
                ));
            }
            self.set_speed(tier);
        } else if !ultrafast || self.speed == SpeedMode::Ultrafast {
            self.set_speed(SpeedMode::Standard);
        }
        let on = !self.speed.is_standard();
        Ok(if ultrafast {
            json!({ "enabled": on, "active": on, "ultrafast": self.speed == SpeedMode::Ultrafast })
        } else {
            json!({ "enabled": on, "active": on })
        })
    }

    /// Builds a structured `ModelInfo` JSON object for `get_state` / `set_model` responses.
    /// Falls back to the runtime model reported by `TurnStarted` when no explicit model was pre-selected on the lane
    /// (provider CLIs that pick their own default model at turn start).
    pub(super) fn structured_model_info(&self) -> Option<Value> {
        let model_id = self
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .or_else(|| {
                self.transcript
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
            })?;
        Some(self.structured_model_info_for(
            self.account_id.as_deref(),
            self.backend,
            model_id,
            self.sub_provider.as_deref(),
        ))
    }

    /// Authoritative live snapshot of this lane for `botHome` / `itemsLive` (#140).
    pub(super) fn live_snapshot(&self) -> super::LaneLiveSnapshot {
        use crate::agent::turn_state::TurnPhase;
        let model = self.structured_model_info().and_then(|info| {
            let id = info
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?;
            let provider = info
                .get("provider")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            Some(provider.map_or_else(|| id.to_owned(), |p| format!("{p}/{id}")))
        });
        let phase = match self.turn_observer.phase() {
            TurnPhase::Idle | TurnPhase::Error | TurnPhase::Aborted => {
                if self.turn_observer.is_compacting() {
                    Some("compacting".to_owned())
                } else if self.is_streaming() {
                    Some("thinking".to_owned())
                } else {
                    None
                }
            }
            active => serde_json::to_value(active)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned)),
        };
        let tool = if self.is_streaming() || self.turn_observer.turn_active() {
            self.transcript.live_tool_call()
        } else {
            None
        };
        super::LaneLiveSnapshot {
            tool,
            model,
            speed: self.speed,
            complete: true,
            total_tokens: self.session_tokens,
            cache_read: self.context_usage.cumulative().cache_read_tokens,
            pending_tokens: self.output_rate.pending_tokens(),
            output_rate: phase.as_deref().and_then(|_| self.output_rate.read()),
            phase,
        }
    }

    fn structured_model_info_for(
        &self,
        account_id: Option<&str>,
        backend: BackendId,
        model_id: &str,
        sub_provider: Option<&str>,
    ) -> Value {
        let descriptor = self.descriptor(account_id, model_id, sub_provider);
        let model_id = descriptor.as_ref().map_or(model_id, |d| d.id.as_str());
        if concrete_model(model_id).is_none() {
            return Value::Null;
        }
        let provider = sub_provider
            .or_else(|| descriptor.as_ref().map(|d| d.provider.as_str()))
            .unwrap_or_else(|| backend.canonical_name());
        let name = descriptor.as_ref().map_or(model_id, |d| d.name.as_str());
        let mut obj = serde_json::Map::new();
        obj.insert("id".to_owned(), json!(model_id));
        obj.insert("provider".to_owned(), json!(provider));
        obj.insert("name".to_owned(), json!(name));
        if let Some(sub) =
            sub_provider.or_else(|| descriptor.as_ref().and_then(|d| d.sub_provider.as_deref()))
        {
            obj.insert("subProvider".to_owned(), json!(sub));
        }
        if let Some(d) = &descriptor {
            obj.insert("reasoning".to_owned(), json!(d.reasoning));
        }
        if let Some(cw) =
            self.resolve_context_window_for(account_id, backend, model_id, descriptor.as_ref())
        {
            obj.insert("contextWindow".to_owned(), json!(cw));
        }
        Value::Object(obj)
    }

    /// Resolves the active model's context window (tokens):
    /// 1. Runtime-reported `contextWindow` from the backend (Claude `modelUsage`, Codex `modelContextWindow`).
    /// 2. The active account's model descriptor `context_window`.
    /// 3. Any other enabled account's catalog row for the same model id.
    /// 4. Well-known model family fallback (`context_window::known_context_window`).
    fn resolve_context_window_for(
        &self,
        account_id: Option<&str>,
        backend: BackendId,
        model_id: &str,
        descriptor: Option<&crate::accounts::AccountModelDescriptor>,
    ) -> Option<u64> {
        if let Some(cw) = self.context_usage.runtime_context_window() {
            return Some(cw);
        }
        if let Some(cw) = descriptor.and_then(|d| d.context_window).filter(|&w| w > 0) {
            return Some(cw);
        }
        let lookup_id = descriptor.map_or(model_id, |d| d.id.as_str());
        crate::agent::context_window::context_window(
            &self.accounts(),
            account_id,
            backend,
            &[lookup_id, model_id],
        )
    }

    /// Records a [`TokenUsage`] reading into both session totals and the context tracker.
    fn record_usage_stats(&mut self, usage: &crate::agent::types::TokenUsage) {
        self.session_tokens = self
            .session_tokens
            .saturating_add(context::total_tokens(self.backend, usage));
        if let Some(cost) = usage.cost_usd.filter(|c| c.is_finite() && *c >= 0.) {
            self.session_cost_usd += cost;
            self.priced = true;
        } else if context::total_tokens(self.backend, usage) > 0 {
            self.missing_prices += 1;
        }
        self.context_usage.observe(self.backend, usage);
    }

    pub(super) fn usage_model(&self) -> Option<&str> {
        self.transcript
            .model
            .as_deref()
            .and_then(concrete_model)
            .or_else(|| self.model.as_deref().and_then(concrete_model))
    }

    fn record_usage(&mut self, usage: &crate::agent::types::TokenUsage) {
        let mut reading = usage.clone();
        if reading.model.is_none() {
            reading.model = self.usage_model().map(str::to_owned);
        }
        reading.cost_usd = crate::agent::message_usage::cost_usd(
            self.backend,
            &reading,
            momo_base::clock::now_ms(),
        );
        if context::total_tokens(self.backend, usage) > 0 {
            if usage.cost_usd.is_none() {
                self.provisional_cost += reading.cost_usd.unwrap_or_default();
                self.provisional_missing += u64::from(reading.cost_usd.is_none());
            }
        } else if reading.cost_usd.is_some() {
            // Claude streams tokens first, then settles the turn with one cost-only delta.
            self.session_cost_usd =
                (self.session_cost_usd - std::mem::take(&mut self.provisional_cost)).max(0.);
            self.missing_prices -= std::mem::take(&mut self.provisional_missing);
        }
        if !TurnCapabilities::for_backend(self.backend).compaction_observable
            && self.context_usage.shows_a_fold(usage)
        {
            self.context_compacted(momo_base::clock::now_ms());
        }
        self.record_usage_stats(&reading);
        // The call that writes a summary is billed, but is no reply's.
        if !self.turn_observer.is_compacting()
            && let Some(msg_usage) = context::message_usage_json(self.backend, &reading)
        {
            self.transcript.record_step_usage(msg_usage);
        }
    }

    fn context_model_and_window(&self) -> (&str, u64) {
        let model_id = self
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .or_else(|| {
                self.transcript
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
            })
            .unwrap_or("");
        let descriptor = if model_id.is_empty() {
            None
        } else {
            self.descriptor(
                self.account_id.as_deref(),
                model_id,
                self.sub_provider.as_deref(),
            )
        };
        let context_window = if model_id.is_empty() {
            self.context_usage.runtime_context_window().unwrap_or(0)
        } else {
            self.resolve_context_window_for(
                self.account_id.as_deref(),
                self.backend,
                model_id,
                descriptor.as_ref(),
            )
            .unwrap_or(0)
        };
        (model_id, context_window)
    }

    /// A measured brief-state read needs no transcript walk, including on every usage update during a turn.
    fn brief_context_usage(&self) -> Option<Value> {
        if let Some(tokens) = self.context_usage.measured() {
            let (_, window) = self.context_model_and_window();
            let compact_at = self.context_usage.compact_at();
            return context::context_usage_json(tokens, window, true, compact_at);
        }
        self.context_snapshot().context_usage_json()
    }

    fn context_snapshot(&self) -> context::ContextSnapshot {
        let (model_id, context_window) = self.context_model_and_window();
        let (sections, _) = self.standing_instruction_sections();
        context::build_context_snapshot(
            self.backend,
            model_id.to_owned(),
            context_window,
            &self.context_usage,
            &sections,
            &self.transcript.history,
        )
    }

    /// Atomically applies a new `(account_id, backend, model_id, sub_provider)` selection.
    ///
    /// - Rejects with `"busy"` if a turn is currently streaming.
    /// - When `account_id` and `backend` are unchanged, performs a fast in-lane `set_model`
    ///   preserving the live session and `resume_handle` (`Ok(false)`).
    /// - When `account_id` or `backend` changed, stops the prior active session, updates isolation
    ///   state, clears `resume_handle`, and returns `Ok(true)`.
    pub(super) fn apply_selection(
        &mut self,
        account_id: String,
        backend: BackendId,
        model_id: String,
        sub_provider: Option<String>,
        isolated_env: BTreeMap<String, String>,
        custom_base_url: Option<String>,
    ) -> Result<bool, Fault> {
        if self.is_streaming() {
            return Err(Fault::new(
                "busy",
                "Cannot switch account or model while a turn is actively running.",
            ));
        }
        let same_account_and_backend =
            self.account_id.as_deref() == Some(account_id.as_str()) && self.backend == backend;
        if same_account_and_backend {
            if self.model.as_deref() != Some(model_id.as_str()) {
                self.context_usage.clear_runtime_context_window();
            }
            self.model = Some(model_id);
            self.sub_provider = sub_provider;
            if !isolated_env.is_empty() {
                self.isolated_env = isolated_env;
            }
            self.clamp_model_options();
            return Ok(false);
        }

        // R8 P1-6: Capture profile-neutral conversation history BEFORE resetting the profile-private
        // resume handle so the newly started thread on the target account receives prior context!
        self.leave_account(backend);
        self.stop();
        self.account_id = Some(account_id);
        self.backend = backend;
        self.model = Some(model_id);
        self.context_usage.on_backend_switched();
        self.sub_provider = sub_provider;
        self.isolated_env = isolated_env;
        self.direct_api = match backend {
            BackendId::DirectApi(provider) => Some(DirectApiConfig {
                provider,
                base_url: custom_base_url,
                api_key_env: None,
                max_output_tokens: None,
                max_tool_rounds: None,
            }),
            _ => None,
        };
        self.transcript.reset();
        self.mcp_context = None;
        // The new conversation holds no contract: a backend without an instruction channel gets it with its prompts.
        self.worker_contract_pending =
            self.worker && !super::bot_rules::takes_instructions(backend);
        self.contract_sent = false;
        self.hold_worker_mark();
        self.clamp_model_options();
        Ok(true)
    }

    fn begin_prompt_turn(&mut self, seq: u64, requested_turn_id: Option<String>) -> (u64, String) {
        let turn = self.begin_turn(requested_turn_id);
        self.person_turn_gen = (self.person_prompt_seq == Some(seq)).then_some(turn.0);
        turn
    }

    pub(super) fn begin_turn(&mut self, requested_turn_id: Option<String>) -> (u64, String) {
        self.begin_turn_at(requested_turn_id, crate::clock::wall_ms())
    }

    pub(super) fn begin_turn_at(
        &mut self,
        requested_turn_id: Option<String>,
        now: u64,
    ) -> (u64, String) {
        let (turn_gen, turn_id) = self.turn_state.relock().begin_turn(requested_turn_id);
        let closed = self.follow_turn(turn_gen, Some(turn_id.clone()), now);
        self.outbox.extend(closed);
        self.note_scope_turn_begun(turn_gen);
        (turn_gen, turn_id)
    }

    /// The observer follows turn generation `turn_gen` from now. A turn it replaces (a `steer` run as a new turn, the
    /// backend cancelling the running one) is over for the open chat at once: the approval cards it held close
    /// (their requests answered as cancelled) and a compaction it ran ends unconfirmed, so no window keeps a dead
    /// card or a compaction row, and the pool no longer counts the tab busy compacting.
    fn follow_turn(&mut self, turn_gen: u64, turn_id: Option<String>, now: u64) -> Vec<Value> {
        self.provisional_cost = 0.;
        self.provisional_missing = 0;
        // ACP may open the transcript only when its first complete tool arrives.
        self.output_rate.boundary("agent_start", now);
        let was_compacting = self.turn_observer.begin_turn(Some(turn_gen), turn_id);
        let mut frames = self.withdraw_approvals();
        frames.extend(self.withdraw_control_cards());
        if !self.drop_compaction(&mut frames) && was_compacting {
            frames.extend(compaction_frames(Some(CompactionChange::Ended {
                confirmed: false,
            })));
        }
        frames
    }

    pub(super) fn current_turn_gen(&self) -> u64 {
        self.turn_state.relock().turn_gen
    }

    /// The current turn generation, whether the lane waits for its end, and its id.
    pub(super) fn turn_flight(&self) -> (u64, bool, Option<String>) {
        let state = self.turn_state.relock();
        (
            state.turn_gen,
            state.active_turn_in_flight,
            state.active_turn_id.clone(),
        )
    }

    /// An approval card or an interactive A2UI marker form of this tab waits for the person.
    pub(super) fn waits_on_person(&self) -> bool {
        !self.approvals.is_empty() || !self.control_cards.is_empty()
    }

    pub(super) fn active_turn_in_flight(&self) -> bool {
        self.turn_state.relock().active_turn_in_flight
    }

    /// Gates incoming non-OMP [`AgentEvent`]s by per-turn generation so a delayed start, delta,
    /// or completion from an earlier turn cannot mis-stamp, corrupt, or terminate a newly started
    /// turn. An accepted event is the current generation's, tagged or not: that generation, read
    /// under the same lock, is what [`Self::translate_event`] needs.
    pub(super) fn accept_event(
        &mut self,
        msg_turn_gen: Option<u64>,
        event: &AgentEvent,
    ) -> Option<u64> {
        let mut state = self.turn_state.relock();
        state
            .accept_event(msg_turn_gen, event)
            .then_some(state.turn_gen)
    }

    #[cfg(test)]
    fn accepts(&mut self, msg_turn_gen: Option<u64>, event: &AgentEvent) -> bool {
        self.accept_event(msg_turn_gen, event).is_some()
    }

    /// Translates an event [`Self::accept_event`] accepted as turn generation `event_gen`. A `steer` run as a new
    /// turn can advance the generation on another task in between: the event then belongs to a replaced turn and is
    /// dropped (`None`) as the generation check would have, never translated as the newer turn's.
    pub(super) fn translate_event(
        &mut self,
        event: &AgentEvent,
        event_gen: u64,
        session_id: &str,
        now_ms: u64,
    ) -> Option<Vec<Value>> {
        if event_gen != self.current_turn_gen() {
            return None;
        }
        Some(self.translate_accepted(event, event_gen, session_id, now_ms))
    }

    /// Translates an event of the current generation, for tests that drive the bridge without the gate.
    #[cfg(test)]
    fn translate_current(
        &mut self,
        event: &AgentEvent,
        session_id: &str,
        now_ms: u64,
    ) -> Vec<Value> {
        let turn_gen = self.current_turn_gen();
        self.translate_accepted(event, turn_gen, session_id, now_ms)
    }

    fn translate_accepted(
        &mut self,
        event: &AgentEvent,
        turn_gen: u64,
        session_id: &str,
        now_ms: u64,
    ) -> Vec<Value> {
        let mut frames = self.sync_turn_observer();
        if let AgentEvent::EffortChanged { level } = event {
            if self.thinking_configured.as_deref() == Some("auto") {
                self.transcript.set_turn_effort(Some(level.clone()));
                frames.push(self.resolved_frame(Some(level.clone())));
            }
            return frames;
        }
        if let AgentEvent::Usage { usage } = event {
            let prior = self.context_usage.reading;
            self.record_usage(usage);
            // Parsers emit one billing delta per request (or one for the whole turn).
            // Cost-only and context-window updates don't settle generated output.
            let generated = context::total_tokens(self.backend, usage)
                .saturating_sub(context::prompt_tokens_of(self.backend, usage));
            if generated > 0 {
                // Only Codex's tokenUsage.last identifies a single request. Exec
                // totals and thread counter differences are billing-only (#248).
                let aggregate = self.backend
                    == BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex)
                    && usage.context_tokens.is_none();
                self.output_rate
                    .commit(if aggregate { 0 } else { generated }, now_ms);
            }
            if prior != self.context_usage.reading {
                frames.push(json!({"type":"config_update","contextUsageChanged":true}));
            }
        }
        // An approval the backend answers by itself (no card: a direct API tab's Ask policy denies the call and goes
        // on) holds nothing: only one the person answers waits.
        let held =
            !matches!(event, AgentEvent::ApprovalRequested { .. }) || self.answers_approvals();
        let compaction = if held {
            self.turn_observer.observe(self.backend, event, now_ms)
        } else {
            None
        };
        if matches!(
            compaction,
            Some(CompactionChange::Completed | CompactionChange::Ended { confirmed: true })
        ) {
            self.context_compacted(now_ms);
        }
        frames.extend(compaction_frames(compaction));
        frames.extend(self.translate_observed(event, turn_gen, session_id, now_ms));
        if matches!(
            event,
            AgentEvent::TurnStarted { .. }
                | AgentEvent::TextDelta { .. }
                | AgentEvent::ThinkingDelta { .. }
                | AgentEvent::ToolCallStarted { .. }
                | AgentEvent::ToolCallDelta { .. }
                | AgentEvent::ToolCallFinished { .. }
        ) {
            self.yield_to_instruction();
        }
        for frame in &frames {
            // Native admission owns the generation. Transcript start can
            // follow usage, and a superseded transcript can end here too.
            if let Some(ty) = frame["type"].as_str()
                && !matches!(ty, "agent_start" | "agent_end")
            {
                self.output_rate.observe(ty, frame, now_ms);
                if matches!(ty, "tool_execution_start" | "tool_execution_end") {
                    self.memory.home.observe(turn_gen, frame);
                }
            }
        }
        if matches!(event, AgentEvent::TurnFinished { .. }) {
            self.output_rate.boundary("agent_end", now_ms);
        }
        frames
    }

    /// A turn the lane began on another task (a `steer` run as a new turn) is the one the observer follows from now:
    /// its own id, no approval of the replaced turn's. Returns the frames that close what the replaced turn left
    /// open ([`Self::follow_turn`]).
    pub(super) fn sync_turn_observer(&mut self) -> Vec<Value> {
        let (turn_gen, in_flight, turn_id) = {
            let state = self.turn_state.relock();
            (
                state.turn_gen,
                state.active_turn_in_flight,
                state.active_turn_id.clone(),
            )
        };
        if in_flight && turn_gen > 0 && self.turn_observer.turn_gen() != Some(turn_gen) {
            return self.follow_turn(turn_gen, turn_id, crate::clock::wall_ms());
        }
        Vec::new()
    }

    fn translate_observed(
        &mut self,
        event: &AgentEvent,
        turn_gen: u64,
        session_id: &str,
        now_ms: u64,
    ) -> Vec<Value> {
        match event {
            AgentEvent::ApprovalRequested {
                request_id,
                tool_name,
                summary,
                kind,
                payload,
            } if self.answers_approvals() => {
                let allow_session = self.allows_session_grants();
                let session_option = allow_session
                    && self.active.as_ref().is_some_and(|active| {
                        active
                            .adapter
                            .offers_session_approval(&active.session_id, request_id)
                    });
                let mut frames = Vec::new();
                self.transcript
                    .deliver_prompts(session_id, turn_gen, &mut frames);
                let mut card = self.open_approval(
                    session_id,
                    request_id,
                    tool_name.as_deref(),
                    summary,
                    *kind,
                    session_option,
                );
                // Keep the full title for older viewers and agents. Codex can omit the reason
                // even on a mandatory approval. Null distinguishes that from other cards.
                if self.backend == BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex)
                    && self.approval_mode == ApprovalMode::FullAccess
                {
                    card["codexApprovalReason"] = json!(
                        payload
                            .as_deref()
                            .and_then(|params| params["reason"].as_str())
                    );
                }
                frames.push(card);
                return frames;
            }
            AgentEvent::TurnFinished { reason, .. } => {
                // The turn is over: whatever it still asked can no longer run.
                let mut frames = self.withdraw_approvals();
                frames.extend(self.withdraw_control_cards());
                let pending = self.defer_rejected_mail(*reason, turn_gen, now_ms, &mut frames);
                frames.extend(self.transcript.translate(
                    self.backend,
                    event,
                    turn_gen,
                    session_id,
                    now_ms,
                ));
                if pending && let Some(end) = frames.last_mut().filter(|f| f["type"] == "agent_end")
                {
                    end["pendingWorkerReport"] = true.into();
                }
                return frames;
            }
            _ => {}
        }
        self.transcript
            .translate(self.backend, event, turn_gen, session_id, now_ms)
    }

    /// Whether the lane's current policy permits session-scoped approval grants.
    pub(super) fn allows_session_grants(&self) -> bool {
        self.approval_mode != ApprovalMode::ReadOnly
            && self.approval_setting.as_deref() != Some("always-ask")
    }

    fn sync_shared_approval_policy(&mut self) {
        let next = (self.approval_mode, self.allows_session_grants());
        if std::mem::replace(&mut *self.approval_policy_shared.relock(), next) != next {
            self.memory = Default::default();
        }
        for binding in self.cli_binding.iter().chain(&self.switch_binding) {
            binding
                .lease
                .update_output_mode(OutputModeChange::Commit, self.approval_mode);
        }
    }

    /// Resolve every non-OMP chat before building its first spec, including opens without a
    /// profile. Only an absent choice means Full Access. Corrupt settings still fail closed.
    pub(super) fn configure_open_approval(
        &mut self,
        explicit: Option<&str>,
        legacy: Option<&std::path::Path>,
    ) {
        use crate::prefs::powers::{self, ApprovalModeConfig};
        if let Some(raw) = explicit {
            if self.set_open_approval_mode(raw).is_none() {
                self.set_approval_setting(powers::APPROVAL_MODE_STRICT);
            }
            return;
        }
        let configured = powers::momo_approval_mode(
            self.approval_prefs.as_deref(),
            self.agent_dir.as_deref().or(legacy),
        );
        let mode = match &configured {
            ApprovalModeConfig::Set(value) => value,
            ApprovalModeConfig::Unset => ApprovalMode::FullAccess.default_setting_value(),
            ApprovalModeConfig::LegacyReadOnly => ApprovalMode::ReadOnly.default_setting_value(),
            ApprovalModeConfig::Invalid(_) => powers::APPROVAL_MODE_STRICT,
        };
        self.set_open_approval_mode(mode);
    }

    /// Applies a validated stock `tools.approvalMode` string to this lane (used on open/tests).
    pub(super) fn set_approval_setting(&mut self, raw: &str) -> Option<ApprovalMode> {
        let canonical = ApprovalMode::normalize_setting_value(raw)?;
        let mode = ApprovalMode::from_setting_value(canonical)?;
        self.approval_mode = mode;
        self.approval_setting = Some(canonical.to_owned());
        self.sync_shared_approval_policy();
        Some(mode)
    }

    /// Applies an explicit `OpenParams.approval_mode` value (including internal `read-only`).
    pub(super) fn set_open_approval_mode(&mut self, raw: &str) -> Option<ApprovalMode> {
        if let Some(mode) = self.set_approval_setting(raw) {
            return Some(mode);
        }
        let mode = ApprovalMode::from_open_param(raw)?;
        self.approval_mode = mode;
        self.approval_setting = None;
        self.sync_shared_approval_policy();
        Some(mode)
    }

    /// Commits a verified stock `tools.approvalMode` update and withdraws open cards on downgrade.
    pub(super) fn commit_approval_setting(
        &mut self,
        next_mode: ApprovalMode,
        canonical: &str,
    ) -> Vec<Value> {
        let prev_mode = self.approval_mode;
        let prev_allow = self.allows_session_grants();
        let next_allow = next_mode != ApprovalMode::ReadOnly && canonical != "always-ask";
        let downgrade = ApprovalMode::is_downgrade(prev_mode, prev_allow, next_mode, next_allow);
        self.approval_mode = next_mode;
        self.approval_setting = Some(canonical.to_owned());
        self.sync_shared_approval_policy();
        let mut frames = if downgrade {
            self.withdraw_approvals()
        } else {
            Vec::new()
        };
        // Every window and paired viewer should re-read this host lane after a successful save.
        frames.push(json!({"type":"config_update"}));
        frames
    }

    /// Current stock `tools.approvalMode` setting string for this lane.
    pub(super) fn approval_setting_value(&self) -> &str {
        self.approval_setting
            .as_deref()
            .unwrap_or_else(|| self.approval_mode.default_setting_value())
    }

    /// Whether the active backend holds its approval requests for the person's answer.
    fn answers_approvals(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.adapter.answers_approvals())
    }

    /// The approval card for one held request: the approval `select` stock omp raises for a tool
    /// (`src/shared/tool-approval.ts`, pinned by `ApprovalCard.test.tsx` against
    /// `sidecar/tests/agent-approval-card.json`), so the pool routes it and every window and
    /// paired device shows and answers it as it does omp's own.
    fn open_approval(
        &mut self,
        session_id: &str,
        request_id: &str,
        tool_name: Option<&str>,
        summary: &str,
        kind: crate::agent::ApprovalKind,
        offers_session: bool,
    ) -> Value {
        let card_id = next_card_id(session_id);
        let tool = tool_name.filter(|name| !name.is_empty()).unwrap_or("tool");
        let session_option =
            offers_session.then(|| format!("{APPROVE_ONCE} {tool} for this session"));
        let title = if summary.is_empty() {
            format!("{APPROVAL_TITLE_PREFIX}{tool}")
        } else {
            format!("{APPROVAL_TITLE_PREFIX}{tool}\n{summary}")
        };
        let options: Vec<String> = [
            Some(APPROVE_ONCE.to_owned()),
            session_option.clone(),
            Some(APPROVE_DENY.to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect();
        let frame = json!({
            "type": "extension_ui_request",
            "id": card_id,
            "method": "select",
            "title": title,
            "options": options,
        });
        self.approvals.insert(
            card_id,
            OpenApproval {
                request_id: request_id.to_owned(),
                session_option,
                kind,
            },
        );
        frame
    }

    /// An `extension_ui_response` for one of this lane's cards: the person's answer goes back to
    /// the backend under the request's original id, re-checked against the CURRENT approval policy
    /// (B3) so a stale card can never apply a disallowed session grant or mutating approval after a
    /// downgrade. Explicit "Deny" sends `Deny`; dismissed/cancelled/timed-out/disallowed answers
    /// send `Cancelled`. Returns `false` for an id that is no open card of this lane.
    pub(super) fn answer_approval(&mut self, frame: &Value) -> bool {
        let Some(card) = frame["id"]
            .as_str()
            .and_then(|id| self.approvals.remove(id))
        else {
            return false;
        };
        self.turn_observer.approval_closed(&card.request_id);
        let read_only_blocks = self.approval_mode == ApprovalMode::ReadOnly
            && matches!(
                card.kind,
                crate::agent::ApprovalKind::FileEdit
                    | crate::agent::ApprovalKind::CommandExecution
                    | crate::agent::ApprovalKind::Generic
            );
        let decision = match frame["value"].as_str() {
            Some(APPROVE_ONCE) if read_only_blocks => ApprovalDecision::Cancelled,
            Some(APPROVE_ONCE) => ApprovalDecision::AllowOnce,
            Some(value) if card.session_option.as_deref() == Some(value) => {
                if !self.allows_session_grants() || read_only_blocks {
                    ApprovalDecision::Cancelled
                } else {
                    ApprovalDecision::AllowSession
                }
            }
            Some(APPROVE_DENY) => ApprovalDecision::Deny { reason: None },
            _ => ApprovalDecision::Cancelled,
        };
        self.deliver(vec![(card.request_id, decision)]);
        true
    }

    /// Declines a request the lane will not show (its turn was superseded): nobody can answer it.
    pub(super) fn decline_unshown(&self, request_id: &str) {
        if self.answers_approvals() {
            self.deliver(vec![(request_id.to_owned(), undeliverable())]);
        }
    }

    /// Closes every open card and declines its action, because the person's decision can no longer
    /// reach the backend (the turn ended, the tab stops, sleeps or quits). Returns the `cancel`
    /// frames that close the cards.
    pub(super) fn withdraw_approvals(&mut self) -> Vec<Value> {
        let (frames, denials) = self.take_approvals();
        self.deliver(denials);
        frames
    }

    /// Complete an ACP announcement in place. If ACP did not report the call at all,
    /// a display-only call already has both halves here, so it can still be replayed.
    fn a2ui_events(&self, request: &Value) -> Vec<AgentEvent> {
        let messages = &request["messages"];
        let transcript = &self.transcript;
        if transcript
            .running_tools
            .iter()
            .chain(&transcript.declared_tools)
            .any(|(id, args)| {
                transcript
                    .tool_names
                    .get(id)
                    .and_then(|name| a2ui::a2ui_tool_args(name, Some(args)))
                    .is_some_and(|input| input["messages"] == *messages)
            })
        {
            return Vec::new();
        }
        let start = |call_id: String| AgentEvent::ToolCallStarted {
            call_id,
            name: a2ui::A2UI_MCP_TOOL.into(),
            arguments: Some(Box::new(json!({"messages": messages}))),
        };
        if let Some(call) = transcript.pending_a2ui_call() {
            return vec![start(call.call_id.clone())];
        }
        let Some(output) = request["display"].as_str() else {
            // An interactive call announced later still binds through the surface marker.
            return Vec::new();
        };
        let call_id = next_card_id("a2ui");
        vec![
            start(call_id.clone()),
            AgentEvent::ToolCallFinished {
                call_id,
                name: Some(a2ui::A2UI_MCP_TOOL.into()),
                output: Some(output.into()),
                is_error: false,
            },
        ]
    }

    fn record_a2ui(&mut self, request: &Value, now_ms: u64) -> Result<(), Fault> {
        let (turn_gen, running, _) = self.turn_flight();
        if !running || !self.transcript.turn_active || self.transcript.turn_gen != turn_gen {
            return Err(Fault::internal("No active chat turn for this card"));
        }
        let events = self.a2ui_events(request);
        if events.is_empty() {
            return Ok(());
        }
        let active = self.active.as_ref().ok_or_else(super::lane::disconnected)?;
        {
            let session = active
                .session
                .try_lock()
                .map_err(|_| super::lane::disconnected())?;
            active
                .adapter
                .record_a2ui(&session, turn_gen, &events)
                .map_err(Fault::internal)?;
        }
        let scope = self.transcript.turn_scope.clone();
        for event in events {
            let frames = self
                .translate_event(&event, turn_gen, &scope, now_ms)
                .ok_or_else(|| Fault::internal("This card belongs to an earlier chat turn"))?;
            self.outbox.extend(frames);
        }
        Ok(())
    }

    fn marker_form(&self, parsed: &Value, card_id: &str) -> Value {
        let requested_id = parsed
            .get("toolCallId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let first_surface = parsed
            .get("surfaceIds")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let marker_id = match requested_id {
            Some(cid) if self.transcript.has_live_tool_call(cid) => cid.to_owned(),
            _ => self
                .transcript
                .active_a2ui_call_id()
                .or_else(|| first_surface.map(crate::agentctl::service::a2ui::a2ui_surface_marker))
                .or_else(|| requested_id.map(str::to_owned))
                .unwrap_or_else(|| card_id.to_owned()),
        };
        json!({
            "type": "extension_ui_request",
            "id": card_id,
            "method": "form",
            "html": crate::agentctl::service::a2ui::a2ui_marker_form(&marker_id),
        })
    }

    /// Only a person can approve a confirmation. Never interpret form data as consent.
    pub(super) fn answer_control_card(&mut self, frame: &Value) -> bool {
        let Some(form) = frame["id"]
            .as_str()
            .and_then(|id| self.control_cards.remove(id))
        else {
            return false;
        };
        let data = if form.command == "agent_control_confirm" {
            json!({"approved":frame["confirmed"] == true && frame["cancelled"] != true})
        } else if frame["cancelled"] == true {
            json!({ "cancelled": true })
        } else if let Some(d) = frame.get("data") {
            json!({ "data": d })
        } else {
            json!({ "cancelled": true })
        };
        let _ = form.inbox.send(super::lane::Msg::AgentCommandDone {
            generation: form.generation,
            seq: form.seq,
            reply: form.reply,
            result: Ok(json!({
                "id": form.req_id,
                "type": "response",
                "command": form.command,
                "success": true,
                "data": data,
            })),
        });
        true
    }

    /// Stop, turn end, sleep and close dismiss every waiting card without approval.
    pub(super) fn withdraw_control_cards(&mut self) -> Vec<Value> {
        let mut frames = Vec::new();
        for (card_id, form) in self.control_cards.drain() {
            frames.push(json!({
                "type": "extension_ui_request",
                "id": format!("withdrawn:{card_id}"),
                "method": "cancel",
                "targetId": card_id,
            }));
            let _ = form.inbox.send(super::lane::Msg::AgentCommandDone {
                generation: form.generation,
                seq: form.seq,
                reply: form.reply,
                result: Ok(json!({
                    "id": form.req_id,
                    "type": "response",
                    "command": form.command,
                    "success": true,
                    "data": { "aborted": true },
                })),
            });
        }
        frames
    }

    fn take_approvals(&mut self) -> (Vec<Value>, Vec<(String, ApprovalDecision)>) {
        let mut frames = Vec::new();
        let mut denials = Vec::new();
        for (card_id, card) in self.approvals.drain() {
            self.turn_observer.approval_closed(&card.request_id);
            frames.push(json!({
                "type": "extension_ui_request",
                "id": format!("withdrawn:{card_id}"),
                "method": "cancel",
                "targetId": card_id,
            }));
            denials.push((card.request_id, undeliverable()));
        }
        (frames, denials)
    }

    /// Sends decisions to the active backend in order, off the lane.
    fn deliver(&self, decisions: Vec<(String, ApprovalDecision)>) {
        if decisions.is_empty() {
            return;
        }
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let adapter = Arc::clone(&active.adapter);
        let session = Arc::clone(&active.session);
        tokio::spawn(async move {
            let guard = session.lock().await;
            for (request_id, decision) in decisions {
                let _ = adapter
                    .respond_approval(&guard, &request_id, decision)
                    .await;
            }
        });
    }

    pub(super) fn is_omp(&self) -> bool {
        self.backend == BackendId::Omp
    }

    pub(super) fn effective_registry(&self) -> Arc<AdapterRegistry> {
        self.registry
            .clone()
            .unwrap_or_else(|| Arc::clone(crate::agent::ipc::shared_service().registry()))
    }

    fn bot_folder(&self, cwd: &str) -> bool {
        self.bot
            .as_ref()
            .is_some_and(|bot| crate::agentctl::runtime::same_bot_cwd(&bot.folder, cwd))
    }

    pub(super) fn build_spec(&self, tab: &str, cwd: &str) -> SessionSpec {
        let mut spec = SessionSpec::new(tab, PathBuf::from(cwd));
        spec.hosted = true;
        spec.backend = Some(self.backend);
        spec.account_id = self.account_id.clone();
        spec.model = self.model.clone();
        spec.sub_provider = self.sub_provider.clone();
        spec.resume = self
            .resume_handle
            .clone()
            .filter(|h| h.compatible_with_account(self.account_id.as_deref()));
        spec.approval_mode = self.approval_mode;
        spec.allow_session_grants = self.allows_session_grants();
        spec.speed = self.turn_speed().unwrap_or_default();
        if spec.resume.is_none() {
            let history = if !self.handoff_history.is_empty() {
                self.handoff_history.clone()
            } else {
                self.transcript.extract_history_messages()
            };
            if !history.is_empty() {
                spec.initial_history = history;
            }
        } else if spec.resume.as_ref().is_some_and(|h| {
            crate::agent::backends::antigravity::is_pending_conversation(&h.native_id)
        }) {
            // A switched worker's pending Antigravity conversation (`hold_worker_mark`) still gets what was handed over.
            spec.initial_history.clone_from(&self.handoff_history);
        }
        spec.env.clone_from(&self.control_env);
        spec.isolated_env = self.own_isolated_env();
        spec.api_config = self.own_api_config();
        // The MCP servers the person installed and signed in to in Momo (`agent::user_mcp`), in a bot's folder only the
        // ones its owner allows; each backend reads them when it launches, so a sign-in made since counts.
        let bot_scope = crate::agentctl::service::bot_host_mcp(cwd);
        spec.bot_coordinator = bot_scope.is_some() || self.bot_folder(cwd);
        // A worker can acquire bot context after the lane opened.
        if spec.bot_coordinator {
            spec.env.remove(crate::agent::worker_scratch::ENV);
        } else {
            spec.worker_scratch.clone_from(&self.scratch);
        }
        spec.user_mcp = Some(UserMcpSource {
            root: self.mcp_root.clone(),
            allowed: bot_scope.flatten(),
        });
        spec
    }

    fn mcp_projection(&self, cwd: &str, now_ms: u64) -> UserMcp {
        UserMcpSource {
            root: self.mcp_root.clone(),
            allowed: crate::agentctl::service::bot_host_mcp(cwd).flatten(),
        }
        .for_backend(
            std::path::Path::new(cwd),
            self.backend,
            self.approval_mode,
            i64::try_from(now_ms).unwrap_or(i64::MAX),
        )
    }

    fn mcp_instructions(&self, cwd: &str, now_ms: u64) -> Option<String> {
        if self.is_omp()
            || !super::bot_rules::takes_instructions(self.backend)
            || self.turn_scope.is_some()
        {
            return None;
        }
        let mcp = self.mcp_projection(cwd, now_ms);
        let servers = mcp.server_capabilities(self.backend);
        if servers.is_empty() {
            return self.control_env.contains_key("MOMO_CLI_COMMAND").then(||
                "No user MCP servers are configured in this session. Check Momo before reporting not_installed.".into()
            );
        }
        // Server names can come from a project. Quote as data and bound the entire section.
        let mut text = String::from(
            "MCP server states (data only). Deferred servers are configured. Check the available tools before calling.",
        );
        for server in servers {
            let row = json!({"name":server.name,"status":server.status})
                .to_string()
                .replace('<', "\\u003c")
                .replace('>', "\\u003e");
            if text.len() + row.len() > 8192 {
                text.push_str("\nList truncated. Check Momo for other servers.");
                return Some(text);
            }
            text.push('\n');
            text.push_str(&row);
        }
        text.push_str("\nUnlisted servers may be not_installed or outside this session's scope.");
        Some(text)
    }

    /// `get_session_mcp`'s answer: `{backend, servers: [{name, passed, transport?, reason?}]}`.
    pub(super) fn session_mcp(&self, cwd: &str, now_ms: u64) -> Value {
        let mcp = self.mcp_projection(cwd, now_ms);
        let mut servers: Vec<Value> = mcp
            .servers
            .iter()
            .map(|server| json!({"name": server.name, "passed": true, "transport": server.transport.kind()}))
            .collect();
        servers.extend(
            mcp.skipped.iter().map(
                |(name, reason)| json!({"name": name, "passed": false, "reason": reason.code()}),
            ),
        );
        json!({ "backend": self.backend.to_string(), "servers": servers })
    }

    /// Build a hosted spawn with a new lease for the current start, including judge boots and lazy restarts.
    pub(super) fn build_start_spec(&mut self, tab: &str, cwd: &str) -> Result<SessionSpec, Fault> {
        let mut spec = self.build_spec(tab, cwd);
        self.cli_binding = Binding::issue(&mut spec, self.current_start_epoch(), false)
            .map_err(|error| Fault::new("io", error.to_string()))?;
        Ok(spec)
    }

    /// The account's isolated environment the tab runs with.
    pub(super) fn own_isolated_env(&self) -> BTreeMap<String, String> {
        if !self.isolated_env.is_empty() {
            return self.isolated_env.clone();
        }
        self.account_id
            .as_deref()
            .and_then(|id| self.accounts().resolve_session(id).ok())
            .map(|resolved| resolved.isolated_env)
            .unwrap_or_default()
    }

    /// The Direct API endpoint the tab runs with: its own, else its account's custom base URL.
    pub(super) fn own_api_config(&self) -> Option<DirectApiConfig> {
        self.direct_api.clone().or_else(|| {
            let base_url = self
                .account_id
                .as_deref()
                .and_then(|id| self.accounts().resolve_session(id).ok())
                .and_then(|resolved| resolved.custom_base_url);
            account_api_config(self.backend, base_url)
        })
    }

    pub(super) fn is_streaming(&self) -> bool {
        self.judge.admitted.is_some()
            || self
                .active
                .as_ref()
                .is_some_and(|a| a.streaming.load(Ordering::Relaxed))
    }

    pub(super) fn pid(&self) -> Option<u32> {
        let active = self.active.as_ref()?;
        if self.backend == BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex) {
            // A new app-server lease replaces the process without replacing the lane.
            // During a swap there may be no unambiguous process to report.
            return match crate::procs::live_cli::of_lane(&active.session_id).as_slice() {
                [pid] => Some(*pid),
                _ => None,
            };
        }
        active.pid
    }

    pub(super) fn may_sleep(&self) -> bool {
        self.stopping.iter().all(|done| *done.borrow())
            && !self.is_streaming()
            && !self.active_turn_in_flight()
            && !self.turn_observer.is_compacting()
            && !self.start_in_flight
            && self.approvals.is_empty()
            && self.promoting.is_empty()
            && self.judge.queue.is_empty()
            && self.asides.is_empty()
            && !self.judge.waiting()
            && !self.judge.booting
    }

    /// Launches or resumes the configured non-OMP adapter on a background tokio task.
    pub(super) fn spawn_start(
        &mut self,
        tab: String,
        cwd: String,
        generation: u64,
        inbox: mpsc::UnboundedSender<super::lane::Msg>,
    ) {
        let registry = self.effective_registry();
        let backend = self.backend;
        let policy_shared = Arc::clone(&self.approval_policy_shared);
        let (my_epoch, latest_epoch, start_gate) = self.begin_start();
        let spec = self.build_start_spec(&tab, &cwd);

        tokio::spawn(async move {
            let _guard = start_gate.lock().await;
            if *latest_epoch.borrow() != my_epoch {
                return;
            }
            let result = async {
                let Some(adapter) = registry.get(backend) else {
                    return Err(Fault::new(
                        "no_matching_backend",
                        format!("Agent backend `{backend}` is not registered"),
                    ));
                };
                let mut spec = spec?;
                let (start_mode, start_allow) = *policy_shared.relock();
                spec.approval_mode = start_mode;
                spec.allow_session_grants = start_allow;
                let mut session = open_adapter(adapter.as_ref(), spec)
                    .await
                    .map_err(|error| Fault::new(error.code(), error.to_string()))?;
                if *latest_epoch.borrow() != my_epoch {
                    let _ = adapter.stop(&mut session).await;
                    return Err(Fault::new("superseded", "Adapter start was superseded"));
                }
                // Re-check approval policy in case `set_setting` updated it while starting (#9).
                let (cur_mode, cur_allow) = *policy_shared.relock();
                if (cur_mode, cur_allow) != (start_mode, start_allow)
                    && let Err(err) = adapter
                        .set_approval_policy(&session, cur_mode, cur_allow)
                        .await
                {
                    let _ = adapter.stop(&mut session).await;
                    return Err(Fault::new(err.code(), err.to_string()));
                }
                let history = adapter.session_messages(&session).await;
                let events = session.take_events();
                Ok(StartedAgent {
                    adapter,
                    session,
                    events,
                    history,
                    committed_switch: None,
                })
            }
            .await;

            if *latest_epoch.borrow() != my_epoch {
                if let Ok(mut stale) = result {
                    let _ = stale.adapter.stop(&mut stale.session).await;
                }
                return;
            }
            let _ = inbox.send(super::lane::Msg::AgentStarted {
                generation,
                start_epoch: my_epoch,
                result,
                switch_reply: None,
            });
        });
    }

    /// Translates an incoming stock RPC command JSON frame into an [`AgentAdapter`] call.
    ///
    /// Returns [`DispatchOutcome::Immediate`] for synchronous queries like `get_state` and
    /// `get_transcript_page`, or spawns asynchronous turn/steer/abort operations and delivers
    /// their real success or failure (including spawn/auth errors) via
    /// [`super::lane::Msg::AgentCommandDone`] and terminal [`AgentEvent::Error`] /
    /// [`AgentEvent::TurnFinished`] events.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_command(
        &mut self,
        raw_json: &str,
        tab: &str,
        cwd: &str,
        seq: u64,
        generation: u64,
        now_ms: u64,
        inbox: mpsc::UnboundedSender<super::lane::Msg>,
        reply: &mut Option<tokio::sync::oneshot::Sender<Result<(), Fault>>>,
    ) -> Result<DispatchOutcome, Fault> {
        let parsed: Value = serde_json::from_str(raw_json)
            .map_err(|error| Fault::new("invalid_params", error.to_string()))?;
        self.dispatch_request(
            &parsed, tab, cwd, seq, generation, now_ms, inbox, reply, true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_request(
        &mut self,
        parsed: &Value,
        tab: &str,
        cwd: &str,
        seq: u64,
        generation: u64,
        now_ms: u64,
        inbox: mpsc::UnboundedSender<super::lane::Msg>,
        reply: &mut Option<tokio::sync::oneshot::Sender<Result<(), Fault>>>,
        judge: bool,
    ) -> Result<DispatchOutcome, Fault> {
        let command = parsed
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        // The renderer can lag a host or another viewer. Only a live turn takes a steer.
        let wire_command = command;
        // An opener may be answering a worker still inside a tool call.
        // A live adapter with a steer channel can deliver that dispatch in this
        // turn. Other messages, open cards and single-input transports keep the
        // private aside queue. A transport that declines returns here with
        // judge=false, so it cannot recursively attempt the same steer.
        let steer_aside = command == "agent_control_aside"
            && judge
            && self.worker
            && self.bot.is_none()
            && self.active_turn_in_flight()
            && self.approvals.is_empty()
            && self.asides.is_empty()
            && self.promoting.is_empty()
            && !self.start_in_flight
            && self.judge.admitted.is_none()
            && self
                .active
                .as_ref()
                .is_some_and(|a| a.capabilities.mid_turn_steer)
            && !self.asides.seen(&super::aside::Asides::key(parsed))
            && parsed["message"]
                .as_str()
                .and_then(crate::agentctl::service::wrap::parse_agent_message)
                .and_then(|message| crate::agentctl::service::wrap::message_request(&message.body))
                .is_some_and(|mark| {
                    mark.strip_prefix('d')
                        .is_some_and(|n| n.parse::<u64>().is_ok())
                });
        let steering = steer_aside
            || command == "steer"
            || (command == "prompt" && parsed["streamingBehavior"] == "steer");
        // A compaction takes no message: what comes meanwhile waits for its end.
        let compacting = self.compacts_on_request();
        let steer_aside = steer_aside && !compacting;
        let running = steering && self.active_turn_in_flight() && !compacting;
        // ACP accepts one prompt at a time. Validate on the prompt path before
        // cancelling anything, then start its replacement on this same lane.
        let single_input = self.backend
            == BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity)
            && self
                .active
                .as_ref()
                .is_some_and(|a| !a.capabilities.mid_turn_steer);
        let command = if compacting && matches!(command, "prompt" | "steer") {
            "follow_up"
        } else if judge && running && !single_input {
            "steer"
        } else if (judge && running) || (!judge && self.judge.admitted.is_some() && steering) {
            "prompt"
        } else {
            command
        };
        let req_id = parsed
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("gui-{seq}"), str::to_owned);

        if matches!(
            command,
            "prompt"
                | "steer"
                | "follow_up"
                | "agent_control_item_mail"
                | "agent_control_mail"
                | "agent_control_aside"
        ) && crate::agentctl::service::revoked_native_session(
            tab,
            self.resume_handle.as_ref().map(|h| h.native_id.as_str()),
        ) {
            return Err(Fault::new(
                "assignment_revoked",
                "This worker assignment has been revoked.",
            ));
        }
        // Record owner intent before queuing or preparing a turn. A replay
        // from the judge must not revoke a later privacy instruction.
        if judge
            && matches!(wire_command, "prompt" | "steer" | "follow_up")
            && let Some(text) = parsed["message"].as_str()
        {
            self.home_privacy.request(tab, home::privacy_change(text));
            if let Some(handle) = &self.resume_handle {
                self.home_privacy.named(handle);
            }
        }
        if matches!(wire_command, "prompt" | "steer" | "follow_up")
            && let Some(outcome) =
                self.start_typed_compaction(parsed, &req_id, seq, generation, now_ms, &inbox)
        {
            return outcome;
        }
        match command {
            "get_queue" | "queue_remove" | "queue_clear" | "queue_edit" | "dequeue" => {
                self.queue_command(parsed, &req_id)
            }
            "queue_move" => {
                if parsed["toLane"] != "steering" {
                    return Err(Fault::new(
                        "queue_error",
                        "Only promotion to steering is supported",
                    ));
                }
                let index = self.queued_position(parsed)?;
                if self.active.is_none() || self.judge.waiting() || self.judge.booting {
                    return Err(Fault::new(
                        "busy",
                        "The backend is still starting this turn",
                    ));
                }
                let item = self.judge.queue.remove(index).expect("located queue item");
                let mut steer = item.request.clone();
                steer["type"] = json!("steer");
                steer["id"] = json!(req_id);
                // A single-input backend can accept this into the steering lane immediately.
                // Keep the original row identity available to both admission paths.
                self.promoting.insert(seq, item);
                let mut answer = match self.dispatch_request(
                    &steer, tab, cwd, seq, generation, now_ms, inbox, reply, true,
                ) {
                    Ok(DispatchOutcome::Deferred) => {
                        self.queue_changed();
                        return Ok(DispatchOutcome::Deferred);
                    }
                    Ok(DispatchOutcome::Immediate(answer)) => Ok(answer),
                    Err(error) => Err(error),
                };
                self.settle_promotion(seq, &mut answer);
                answer.map(DispatchOutcome::Immediate)
            }
            // Direct lane callers have the lane's checkout. The desktop command router resolves and validates
            // an optional nested repository before calling git.status with the host's configured Git runner.
            "get_git_status" => {
                if parsed.get("repo").is_some() {
                    return Err(Fault::new(
                        "invalid_path",
                        "A nested Git status needs a validated repository folder",
                    ));
                }
                let cwd = cwd.to_owned();
                let reply = reply.take();
                tokio::spawn(async move {
                    let result = async {
                        let runner = crate::git::project::default_git_runner().await
                            .ok_or_else(|| Fault::new("git_missing", "git is not installed or not on PATH"))?;
                        let git = crate::git::run::Git::new(runner, crate::server::Scope::detached());
                        let status = crate::git::read::status(&git, &cwd).await?;
                        Ok(json!({"id": req_id, "type": "response", "command": "get_git_status", "success": true, "data": status}))
                    }.await;
                    let _ = inbox.send(super::lane::Msg::AgentCommandDone {
                        generation,
                        seq,
                        reply,
                        result,
                    });
                });
                Ok(DispatchOutcome::Deferred)
            }
            // The person's Momo MCP servers as this tab's backend gets them (`agent::user_mcp`): the ones it hands its
            // agent and, by name with a reason code, the ones it leaves out. Read from disk now, as the backend's next
            // launch or turn reads them (Antigravity and Codex reopen on a change, Claude Code reads them every turn),
            // so a sign-in made a moment ago shows here (#186).
            "get_session_mcp" => Ok(DispatchOutcome::Immediate(json!({
                "id": req_id,
                "type": "response",
                "command": "get_session_mcp",
                "success": true,
                "data": self.session_mcp(cwd, now_ms),
            }))),
            // Every field the renderer's `RpcSessionState` requires (src/shared/rpc-types.ts) is present: a snapshot
            // missing one (`todoPhases`) threw in `applySessionState` and skipped the rest of the tab's ready sync.
            // What omp settles in its own session (queue modes, todos, the agents pause) holds its idle value on
            // another backend. The turn's own state is `turnState` (`agent::turn_state`): observed from the backend's
            // events, unsupported, or unknown (`null`). The legacy booleans stay booleans for the renderer:
            // The legacy switches reflect the automatic behavior Momo runs for Direct API.
            "get_state" => {
                let closed = self.sync_turn_observer();
                self.outbox.extend(closed);
                let speed_state = self.speed_state();
                let rate = self
                    .is_streaming()
                    .then(|| self.output_rate.read())
                    .flatten();
                let mut data = json!({
                        "sessionId": self.resume_handle.as_ref().map(|h| h.native_id.as_str()).unwrap_or(tab),
                        "sessionFile": self.resume_handle.as_ref().map(|h| h.native_id.as_str()),
                        "cwd": cwd,
                        "isCompacting": self.turn_observer.is_compacting(),
                        "turnState": self.turn_observer.snapshot(TurnCapabilities::for_backend(self.backend)),
                        "steeringMode": "one-at-a-time",
                        "followUpMode": "one-at-a-time",
                        "interruptMode": "immediate",
                        "tokensPerSecond": rate.map(|(value, _)| value),
                        "autoCompactionEnabled": matches!(self.backend,BackendId::DirectApi(_)),
                        "autoRetryEnabled": matches!(self.backend,BackendId::DirectApi(_)),
                        "messageCount": self.transcript.history.len(),
                        // A busy worker's asides never appear in the person's queue. The
                        // delivery sweep must not treat the gap before admission as a withdrawal.
                        "agentMessagesPending": !self.may_sleep(),
                        "queuedMessageCount": self.judge.queue.iter().filter(|item| item.queued_at.is_some()).count(),
                        "todoPhases": [],
                        "agentsPaused": false,
                        "backend": self.backend,
                        "accountId": self.account_id,
                        "availableThinkingLevels": self.effort_levels(),
                        "pid": self.pid(),
                        "capabilities": self.active.as_ref().map(|a| &a.capabilities),
                        "isStreaming": self.is_streaming(),
                        "model": self.structured_model_info(),
                        "contextUsage": self.brief_context_usage(),
                        "fastModeSupported": speed_state["fastModeSupported"],
                        "ultrafastSupported": speed_state["ultrafastSupported"],
                        "fastModeEnabled": speed_state["fastModeEnabled"],
                        "fastModeActive": speed_state["fastModeActive"],
                        "ultrafastEnabled": speed_state["ultrafastEnabled"],
                });
                if matches!(rate, Some((_, true))) {
                    data["estimatedRate"] = true.into();
                }
                if let Some(title) = &self.title {
                    data["sessionName"] = json!(title.text);
                }
                // `thinkingLevel: ThinkingLevel | undefined` and `thinkingConfigured?`: an unset effort is no key, never
                // `null`, which neither type allows.
                if let Some(effort) = &self.thinking_configured {
                    data["thinkingConfigured"] = json!(effort);
                }
                if let Some(level) = &self.thinking_level {
                    data["thinkingLevel"] = json!(level);
                }
                // Which of the running turn's calls run now: a window that opens the tab mid-turn shows a step's
                // calls that have not started yet as waiting, not running (`RpcSessionState.runningToolCallIds`).
                if self.is_streaming() {
                    data["runningToolCallIds"] = json!(self.transcript.running_tool_call_ids());
                    if let Some((name, arguments)) = self.transcript.live_tool_call() {
                        data["activeTool"] = json!({ "name": name, "arguments": arguments });
                    }
                }
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "get_state",
                    "success": true,
                    "data": data,
                })))
            }
            // A name the person typed (the title bar, a paired computer): the session keeps it, and no automatic title
            // replaces it. The lane tells every window (`Lane::agent_title_named`).
            "set_session_name" => {
                if crate::agentctl::runtime::native_bot_home(cwd, self.resume_handle.as_ref()) {
                    return Err(Fault::new(
                        "fixed_session_title",
                        "The home chat has a fixed title.",
                    ));
                }
                let name = parsed["name"]
                    .as_str()
                    .map(crate::fs::order::js_trim)
                    .filter(|name| usable_session_title(name))
                    .ok_or_else(|| {
                        Fault::new("session_name_empty", "Session name cannot be empty")
                    })?;
                self.set_title(name.to_owned(), TitleSource::User);
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": command,
                    "success": true,
                })))
            }
            "set_thinking_level" => {
                let level = parsed["level"]
                    .as_str()
                    .ok_or_else(|| Fault::new("invalid_params", "Missing thinking level"))?;
                let levels = self.effort_levels();
                if !(if level == "auto" {
                    crate::accounts::models::supports_auto(&levels)
                } else {
                    levels.iter().any(|l| l == level)
                }) {
                    return Err(Fault::new(
                        "unsupported_level",
                        "This model does not offer that thinking level",
                    ));
                }
                self.set_effort(Some(level.to_owned()));
                // The response reaches only the picker. Publish the committed selection
                // to every viewer of this lane, including a reset to unresolved Auto.
                let mut change = json!({"type":"thinking_level_changed","configured":level});
                let mut data = json!({"thinkingConfigured":level});
                if let Some(e) = &self.thinking_level {
                    data["thinkingLevel"] = json!(e);
                    change["thinkingLevel"] = json!(e);
                }
                self.outbox.push(change);
                Ok(DispatchOutcome::Immediate(
                    json!({"id": req_id, "type":"response","command":command,"success":true,"data":data}),
                ))
            }
            "set_fast_mode" | "set_ultrafast_mode" => {
                let data = self.speed_command(command == "set_ultrafast_mode", parsed)?;
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": command,
                    "success": true,
                    "data": data,
                })))
            }
            "set_model" => {
                if self.is_streaming() {
                    return Err(Fault::new(
                        "busy",
                        "Cannot change model while a turn is actively running.",
                    ));
                }
                let requested = parsed
                    .get("modelId")
                    .or_else(|| parsed.get("model"))
                    .and_then(Value::as_str)
                    .filter(|id| !id.trim().is_empty())
                    .ok_or_else(|| {
                        Fault::new(
                            "invalid_params",
                            "`set_model` requires a concrete `modelId`",
                        )
                    })?;
                let new_account = parsed["accountId"]
                    .as_str()
                    .map(str::trim)
                    .filter(|id| !id.is_empty() && self.account_id.as_deref() != Some(*id));
                if new_account.is_none() && concrete_model(requested).is_none() {
                    self.restore_model(cwd);
                }
                let sub_provider = match parsed.get("subProvider") {
                    Some(value) => value
                        .as_str()
                        .map(str::trim)
                        .filter(|s| {
                            !s.is_empty()
                                && !s.eq_ignore_ascii_case("open_router")
                                && !s.eq_ignore_ascii_case("openrouter")
                        })
                        .map(str::to_owned),
                    None if new_account.is_none() => self.sub_provider.clone(),
                    None => None,
                };
                let (model_id, next_sub_provider) = self.requested_selection(
                    new_account.or(self.account_id.as_deref()),
                    self.backend,
                    requested,
                    sub_provider,
                )?;
                // R5/R6/R8 P1-8 & P1-11: Honor optional `accountId` on remote `set_model` WITHOUT
                // mutating `self.account_id` / stopping the existing session until the replacement
                // adapter actually starts cleanly and is re-verified enabled! On failure, ALWAYS
                // clear `start_in_flight` via `Msg::AgentStarted(Err)` and leave Account A intact!
                if let Some(req_acct) = new_account {
                    let accounts = self.accounts();
                    let check_account = self.accounts_override.is_some()
                        || crate::accounts::is_profile_configured();
                    let resolved = accounts
                        .resolve_session(req_acct)
                        .map_err(|err| Fault::new("invalid_account", err))?;
                    if resolved.backend != self.backend {
                        return Err(Fault::new(
                            "backend_mismatch",
                            format!(
                                "account `{req_acct}` belongs to backend `{}` (expected `{}`)",
                                resolved.backend, self.backend
                            ),
                        ));
                    }
                    let target_account_id = req_acct.to_owned();
                    let target_backend = resolved.backend;
                    let target_direct_api = match target_backend {
                        BackendId::DirectApi(provider) => Some(DirectApiConfig {
                            provider,
                            base_url: resolved.custom_base_url.clone(),
                            api_key_env: None,
                            max_output_tokens: None,
                            max_tool_rounds: None,
                        }),
                        _ => None,
                    };
                    let prior_history = {
                        let extracted = self.transcript.extract_history_messages();
                        if !extracted.is_empty() {
                            extracted
                        } else {
                            self.handoff_history.clone()
                        }
                    };
                    let mut spec = self.build_spec(tab, cwd);
                    spec.backend = Some(target_backend);
                    spec.account_id = Some(target_account_id.clone());
                    spec.model = Some(model_id.clone());
                    spec.sub_provider = next_sub_provider.clone();
                    spec.speed = self
                        .speed_support_for(Some(req_acct), &model_id, next_sub_provider.as_deref())
                        .clamp(self.speed);
                    spec.isolated_env = resolved.isolated_env.clone();
                    spec.api_config = target_direct_api.clone();
                    spec.approval_mode = self.approval_mode;
                    spec.allow_session_grants = self.allows_session_grants();
                    spec.resume = None;
                    spec.initial_history = prior_history;

                    let registry = self.effective_registry();
                    let policy_shared = Arc::clone(&self.approval_policy_shared);
                    self.judge.cancel();
                    let (my_epoch, latest_epoch, start_gate) = self.begin_start();
                    self.switch_binding =
                        Binding::issue(&mut spec, my_epoch, true).map_err(|e| {
                            self.start_in_flight = false;
                            Fault::new("io", e.to_string())
                        })?;
                    let structured_model = self.structured_model_info_for(
                        Some(&target_account_id),
                        target_backend,
                        &model_id,
                        next_sub_provider.as_deref(),
                    );
                    let response_payload = json!({
                        "id": req_id,
                        "type": "response",
                        "command": "set_model",
                        "success": true,
                        "data": {
                            "model": structured_model,
                            "accountId": target_account_id,
                        }
                    });
                    let committed = CommittedAccountSwitch {
                        account_id: target_account_id.clone(),
                        backend: target_backend,
                        model: model_id,
                        sub_provider: next_sub_provider,
                        isolated_env: resolved.isolated_env,
                        direct_api: target_direct_api,
                    };
                    let reply = reply.take();
                    tokio::spawn(async move {
                        let _guard = start_gate.lock().await;
                        if *latest_epoch.borrow() != my_epoch {
                            let _ = inbox.send(super::lane::Msg::AgentCommandDone {
                                generation,
                                seq,
                                reply,
                                result: Err(Fault::new(
                                    "superseded",
                                    "Model/account switch was superseded by a newer request",
                                )),
                            });
                            return;
                        }
                        let started = async {
                            let Some(adapter) = registry.get(target_backend) else {
                                return Err(Fault::new(
                                    "no_matching_backend",
                                    format!("Agent backend `{target_backend}` is not registered"),
                                ));
                            };
                            let mut spec = spec;
                            let (start_mode, start_allow) = *policy_shared
                                .relock();
                            spec.approval_mode = start_mode;
                            spec.allow_session_grants = start_allow;
                            let mut session = open_adapter(adapter.as_ref(), spec)
                                .await
                                .map_err(|error| Fault::new(error.code(), error.to_string()))?;
                            if *latest_epoch.borrow() != my_epoch {
                                let _ = adapter.stop(&mut session).await;
                                return Err(Fault::new(
                                    "superseded",
                                    "Model/account switch was superseded by a newer request",
                                ));
                            }
                            // Re-check approval policy in case `set_setting` raced account switch (#9).
                            let (cur_mode, cur_allow) = *policy_shared
                                .relock();
                            if (cur_mode, cur_allow) != (start_mode, start_allow)
                                && let Err(err) = adapter
                                    .set_approval_policy(&session, cur_mode, cur_allow)
                                    .await
                            {
                                let _ = adapter.stop(&mut session).await;
                                return Err(Fault::new(err.code(), err.to_string()));
                            }
                            // R8 P1-11: Re-validate that target account is STILL registered &
                            // enabled right after start finishes (guards against disable-in-flight).
                            if check_account
                                && accounts.resolve_session(&target_account_id)
                                    .is_err()
                            {
                                let _ = adapter.stop(&mut session).await;
                                return Err(Fault::new(
                                    "account_disabled",
                                    format!(
                                        "Account `{target_account_id}` was disabled or removed while switching"
                                    ),
                                ));
                            }
                            let history = adapter.session_messages(&session).await;
                            let events = session.take_events();
                            Ok(StartedAgent {
                                adapter,
                                session,
                                events,
                                history,
                                committed_switch: Some(Box::new(committed)),
                            })
                        }
                        .await;
                        if *latest_epoch.borrow() != my_epoch {
                            if let Ok(mut stale) = started {
                                let _ = stale.adapter.stop(&mut stale.session).await;
                            }
                            let _ = inbox.send(super::lane::Msg::AgentCommandDone {
                                generation,
                                seq,
                                reply,
                                result: Err(Fault::new(
                                    "superseded",
                                    "Model/account switch was superseded by a newer request",
                                )),
                            });
                            return;
                        }
                        // R9 P1-2: Transfer the `set_model` reply directly inside `Msg::AgentStarted`
                        // so `Lane::on_agent_started` answers `success` ONLY AFTER final attachment
                        // validates enabled status & epoch and commits cleanly!
                        let _ = inbox.send(super::lane::Msg::AgentStarted {
                            generation,
                            start_epoch: my_epoch,
                            result: started,
                            switch_reply: Some(Box::new(PendingSwitchReply {
                                seq,
                                reply,
                                response_payload,
                            })),
                        });
                    });
                    return Ok(DispatchOutcome::Deferred);
                } else {
                    if self.model.as_deref() != Some(model_id.as_str()) {
                        self.context_usage.clear_runtime_context_window();
                    }
                    self.model = Some(model_id);
                    // Item 7: Read `subProvider` explicitly (never falling back to `provider` such as
                    // `"open_router"`!) and allow `subProvider: null` / `""` to CLEAR `self.sub_provider`.
                    self.sub_provider = next_sub_provider;
                    self.clamp_model_options();
                }
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "set_model",
                    "success": true,
                    "data": {
                        "model": self.structured_model_info(),
                        "accountId": self.account_id,
                    }
                })))
            }
            "get_transcript_page" => {
                let page = self
                    .transcript
                    .page_with_images(parsed, self.effective_registry().journal_store())?;
                let mut response = json!({
                    "id": req_id,
                    "type": "response",
                    "command": "get_transcript_page",
                    "success": true,
                });
                response["data"] = page;
                Ok(DispatchOutcome::Immediate(response))
            }
            "read_image_blob" => {
                let reference = parsed
                    .get("ref")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !image_refs::is_blob_ref(reference) {
                    return Err(Fault::new("invalid_params", "Invalid image blob reference"));
                }
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "read_image_blob",
                    "success": true,
                    "data": { "data": self.transcript.image_blob(reference, self.effective_registry().journal_store()) },
                })))
            }
            "get_journaled_mail" => Ok(DispatchOutcome::Immediate(json!({
                "id": req_id,
                "type": "response",
                "command": command,
                "success": true,
                "data": { "ids": self.journaled_mail()? },
            }))),
            "get_transcript" | "get_messages" => {
                let mut response = json!({
                    "id": req_id,
                    "type": "response",
                    "command": command,
                    "success": true,
                    "data": {},
                });
                response["data"]["messages"] = if command == "get_messages" {
                    // Read for its text, report ids and tool calls (a switch's handoff, `momo_ui`), never shown. A
                    // saved picture stays its journal address, which still says the message holds one: reading every
                    // picture back held the lane past the request's 8 s (#877).
                    Value::Array(self.transcript.history.clone())
                } else {
                    self.transcript.display_rows(
                        &self.transcript.history,
                        false,
                        self.effective_registry().journal_store(),
                    )?
                };
                Ok(DispatchOutcome::Immediate(response))
            }
            "get_last_assistant_text" => Ok(DispatchOutcome::Immediate(json!({
                "id": req_id,
                "type": "response",
                "command": "get_last_assistant_text",
                "success": true,
                "data": {
                    "text": self.transcript.last_assistant_text(),
                },
            }))),
            "prompt" | "follow_up" | "steer"
                if command != "steer"
                    || (judge
                        && (self.judge.waiting()
                            || self.judge.booting
                            || self.active.is_none())) =>
            {
                // A bot's chat needs a backend that takes standing instructions per turn; one without
                // (generic PTY) is refused rather than run without its rules or with them in the owner's words.
                if self.bot.is_some() && !super::bot_rules::takes_instructions(self.backend) {
                    return Err(Fault::new(
                        "unsupported_backend_command",
                        super::bot_rules::refusal(crate::agent::backend_display_name(self.backend)),
                    ));
                }
                let text = parsed
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let attachments = parse_turn_attachments(parsed, self.backend)?;
                self.settle_stopped_mail(now_ms)?;
                if text.trim().is_empty() && attachments.is_empty() {
                    return Err(Fault::new(
                        "invalid_params",
                        "A prompt needs text or an attachment.",
                    ));
                }
                // A queued prompt can boot the adapter without going through Lane::start.
                if self.active.is_none() && !self.start_in_flight {
                    self.restore_model(cwd);
                }
                let accepted = || {
                    DispatchOutcome::Immediate(
                        json!({"id":req_id,"type":"response","command":wire_command,"success":true}),
                    )
                };
                // Advance the generation synchronously. The adapter's turn gate
                // waits for cancellation, never for an MCP tool's result.
                let replacing = judge
                    && running
                    && single_input
                    && !self.start_in_flight
                    && !self.judge.queue.front().is_some_and(QueuedPrompt::steering)
                    && self.interrupt_for_instruction();
                if replacing {
                    self.judge.admitted = None;
                } else if judge
                    && (self.judge.booting
                        || self.judge.admitted.is_some()
                        || running
                        || (self.active_turn_in_flight()
                            && (command == "follow_up"
                                || parsed["streamingBehavior"] == "followUp"
                                || self.thinking_configured.as_deref() == Some("auto")
                                || !self.judge.queue.is_empty())))
                {
                    if steering {
                        self.enqueue_instruction(parsed.clone(), seq, now_ms);
                        return Ok(accepted());
                    }
                    let mut queued = parsed.clone();
                    queued["type"] = json!("prompt");
                    self.judge.queue.push_back(QueuedPrompt {
                        seq,
                        request: queued,
                        queued_at: Some(now_ms),
                    });
                    self.queue_changed();
                    return Ok(accepted());
                }
                // R7 P1-8: Never spawn a second concurrent adapter while an account switch or
                // initial adapter start is already in flight for this tab!
                if self.start_in_flight && !self.judge.booting {
                    return Err(Fault::new(
                        "busy",
                        "Account switch or backend startup is already in progress.",
                    ));
                }
                if self.active.is_none() {
                    if self.account_id.is_none() {
                        return Err(Fault::new(
                            "session_not_ready",
                            "Agent backend is not started",
                        ));
                    }
                    if self.effective_registry().get(self.backend).is_none() {
                        return Err(Fault::new(
                            "no_matching_backend",
                            format!("Agent backend `{}` is not registered", self.backend),
                        ));
                    }
                }
                if judge
                    && !replacing
                    && self.start_judge(parsed, seq, generation, inbox.clone(), &mut None)
                {
                    if self.active.is_none() && !self.start_in_flight {
                        self.judge.booting = true;
                        self.spawn_start(tab.to_owned(), cwd.to_owned(), generation, inbox.clone());
                    }
                    let turn =
                        self.begin_prompt_turn(seq, parsed["turnId"].as_str().map(str::to_owned));
                    let scope = self
                        .resume_handle
                        .as_ref()
                        .map_or(tab, |h| h.native_id.as_str());
                    if !self.transcript.history.iter().any(|m| {
                        matches!(
                            m["customType"].as_str(),
                            Some("momo.mail" | "momo-restart-turn" | "momo-retry-turn")
                        ) && m["entryId"].as_str() == parsed["turnId"].as_str()
                    }) {
                        self.transcript.stage_message(
                            scope,
                            &text,
                            &attachments,
                            Some(turn.0),
                            now_ms,
                            PromptOrigin::Turn(Some(&turn.1)),
                        );
                    }
                    let _ = inbox.send(super::lane::Msg::AgentEvent {
                        generation,
                        turn_gen: Some(turn.0),
                        event: Box::new(AgentEvent::TurnStarted {
                            turn_id: Some(turn.1.clone()),
                            model: self.model.clone(),
                            resume_handle: None,
                        }),
                    });
                    self.judge.admitted = Some(turn);
                    return Ok(accepted());
                }
                // The CLI and its MCP child keep their launch environment. Never
                // reauthorize an old proof. Reopen on the next admitted turn,
                // retaining the conversation and all queued instructions.
                let reconnect = self.active.is_some()
                    && self.backend.uses_session_cli()
                    && self.control_env.contains_key("MOMO_CLI_COMMAND")
                    && self
                        .cli_binding
                        .as_ref()
                        .is_none_or(|binding| !binding.matches(tab, self.backend))
                    && (!self.active_turn_in_flight() || (!judge && self.judge.admitted.is_some()));
                let active_triple = self.active.as_ref().filter(|_| !reconnect).map(|active| {
                    (
                        Arc::clone(&active.adapter),
                        Arc::clone(&active.session),
                        Arc::clone(&active.streaming),
                    )
                });
                let lazy_start = if active_triple.is_none() && self.account_id.is_some() {
                    let registry = self.effective_registry();
                    let Some(adapter) = registry.get(self.backend) else {
                        return Err(Fault::new(
                            "no_matching_backend",
                            format!("Agent backend `{}` is not registered", self.backend),
                        ));
                    };
                    let policy_shared = Arc::clone(&self.approval_policy_shared);
                    let (my_epoch, latest_epoch, start_gate) = self.begin_start();
                    let spec = self
                        .build_start_spec(tab, cwd)
                        .inspect_err(|_| self.start_in_flight = false)?;
                    let stale = self.active.take();
                    Some((
                        adapter,
                        spec,
                        stale,
                        policy_shared,
                        my_epoch,
                        latest_epoch,
                        start_gate,
                    ))
                } else {
                    None
                };
                if active_triple.is_none() && lazy_start.is_none() {
                    return Err(Fault::new(
                        "session_not_ready",
                        "Agent backend is not started",
                    ));
                }
                let requested_turn_id = parsed
                    .get("turnId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let (turn_gen, turn_id) =
                    if let Some(turn) = self.judge.admitted.as_ref().filter(|_| !judge) {
                        turn.clone()
                    } else {
                        let (turn_gen, turn_id) = self.begin_prompt_turn(seq, requested_turn_id);
                        let session_scope = self
                            .resume_handle
                            .as_ref()
                            .map_or(tab, |h| h.native_id.as_str())
                            .to_owned();
                        if !self.transcript.history.iter().any(|m| {
                            matches!(
                                m["customType"].as_str(),
                                Some("momo.mail" | "momo-restart-turn" | "momo-retry-turn")
                            ) && m["entryId"].as_str() == parsed["turnId"].as_str()
                        }) {
                            self.transcript.stage_message(
                                &session_scope,
                                &text,
                                &attachments,
                                Some(turn_gen),
                                now_ms,
                                PromptOrigin::Turn(Some(&turn_id)),
                            );
                        }
                        (turn_gen, turn_id)
                    };
                if let Some((_, _, streaming)) = &active_triple {
                    streaming.store(true, Ordering::Relaxed);
                }
                let text = self.prompt_text(text);
                self.mcp_context = self.mcp_instructions(cwd, now_ms);
                let (mut input, memory) =
                    self.prepare_input(tab, text, active_triple.is_none() || replacing);
                input.permission_scope = self.turn_scope.take();
                input.turn_id = Some(turn_id.clone());
                input.turn_gen = Some(turn_gen);
                input.attachments = attachments;
                if (!judge && self.judge.admitted.is_some())
                    || parsed["streamingBehavior"] == "steer"
                {
                    self.include_instructions(&mut input, tab, now_ms);
                }
                if replacing {
                    let session = self
                        .resume_handle
                        .as_ref()
                        .map_or(tab, |h| h.native_id.as_str());
                    self.transcript
                        .deliver_prompts(session, turn_gen, &mut self.outbox);
                }
                self.choose_turn_options(parsed, &mut input);
                let skill_owner = crate::agentctl::service::native_lane(
                    tab,
                    self.backend,
                    self.resume_handle.as_ref().map(|h| h.native_id.as_str()),
                );
                let home = self.memory.home.start(
                    skill_owner
                        .as_ref()
                        .filter(|_| !self.home_privacy.waiting()),
                    self.backend,
                    &input,
                );
                self.include_mail_notes(&mut input);
                let work = self.prepare_bot_note(&input);
                let recovery = self.recovery(tab);
                let turn_state = Arc::clone(&self.turn_state);
                let cancel_epoch = turn_state.relock().cancel_epoch;
                let registered_backend = self.account_id.as_ref().map(|_| self.backend);
                let response_command = if wire_command == "steer" {
                    "steer"
                } else {
                    "prompt"
                };
                let reply = reply.take();
                tokio::spawn(async move {
                    if let Some((control, owner)) = skill_owner {
                        let (context, index_len) = control
                            .route_skills(
                                &owner,
                                super::bot_rules::owner_words(&input.prompt),
                                None,
                                false,
                            )
                            .await;
                        if let Some(names) = include_skill_context(&mut input, &context, index_len)
                        {
                            let _ = inbox.send(super::lane::Msg::AgentRoutedSkills {
                                generation,
                                turn_gen,
                                now_ms,
                                names,
                            });
                        }
                    }
                    // Retire a stale CLI before waiting on the worktree so a newer
                    // startup cannot overtake its shutdown. Release the gate for I/O.
                    if let Some((_, _, Some(stale), _, _, _, gate)) = &lazy_start {
                        let _guard = gate.lock().await;
                        let mut session = stale.session.lock().await;
                        let _ = stale.adapter.stop(&mut session).await;
                    }
                    let context = PreparedContext::prepare(recovery, memory, work, home).await;
                    let mut submitted = false;
                    let send_result = if let Some((adapter, session, _)) = active_triple {
                        let guard = session.lock().await;
                        // Stop can reach the adapter while this prompt is still being
                        // prepared. Do not start a turn behind its own interrupt.
                        if turn_state.relock().can_submit(turn_gen, cancel_epoch) {
                            let reference = context.inject(&mut input);
                            submitted = true;
                            reference.scope(adapter.send_turn(&guard, input)).await
                        } else {
                            let _ =
                                inbox.send(interrupted_turn(generation, turn_gen, turn_id.clone()));
                            Ok(())
                        }
                    } else if let Some((
                        adapter,
                        spec,
                        _,
                        policy_shared,
                        my_epoch,
                        latest_epoch,
                        start_gate,
                    )) = lazy_start
                    {
                        let superseded = || AgentError::Protocol {
                            message: "Backend startup was superseded by a newer selection"
                                .to_owned(),
                        };
                        let _guard = start_gate.lock().await;
                        if *latest_epoch.borrow() != my_epoch {
                            Err(superseded())
                        } else {
                            let mut spec = spec;
                            let (start_mode, start_allow) = *policy_shared.relock();
                            spec.approval_mode = start_mode;
                            spec.allow_session_grants = start_allow;
                            match open_adapter(adapter.as_ref(), spec).await {
                                Ok(mut session) => {
                                    if *latest_epoch.borrow() != my_epoch {
                                        let _ = adapter.stop(&mut session).await;
                                        Err(superseded())
                                    } else {
                                        // Re-check approval policy before sending the first prompt (#9).
                                        let (cur_mode, cur_allow) = *policy_shared.relock();
                                        let sync_res = if (cur_mode, cur_allow)
                                            != (start_mode, start_allow)
                                        {
                                            adapter
                                                .set_approval_policy(&session, cur_mode, cur_allow)
                                                .await
                                        } else {
                                            Ok(())
                                        };
                                        if let Err(err) = sync_res {
                                            let _ = adapter.stop(&mut session).await;
                                            let _ = inbox.send(super::lane::Msg::AgentStarted {
                                                generation,
                                                start_epoch: my_epoch,
                                                result: Err(Fault::new(
                                                    err.code(),
                                                    err.to_string(),
                                                )),
                                                switch_reply: None,
                                            });
                                            Err(err)
                                        } else if *latest_epoch.borrow() != my_epoch {
                                            let _ = adapter.stop(&mut session).await;
                                            Err(superseded())
                                        } else {
                                            let reference = context.inject(&mut input);
                                            submitted = true;
                                            let res = reference
                                                .scope(adapter.send_turn(&session, input))
                                                .await;
                                            let history = adapter.session_messages(&session).await;
                                            let events = session.take_events();
                                            let _ = inbox.send(super::lane::Msg::AgentStarted {
                                                generation,
                                                start_epoch: my_epoch,
                                                result: Ok(StartedAgent {
                                                    adapter,
                                                    session,
                                                    events,
                                                    history,
                                                    committed_switch: None,
                                                }),
                                                switch_reply: None,
                                            });
                                            res
                                        }
                                    }
                                }
                                Err(err) => {
                                    if *latest_epoch.borrow() == my_epoch {
                                        let _ = inbox.send(super::lane::Msg::AgentStarted {
                                            generation,
                                            start_epoch: my_epoch,
                                            result: Err(Fault::new(err.code(), err.to_string())),
                                            switch_reply: None,
                                        });
                                    }
                                    Err(err)
                                }
                            }
                        }
                    } else {
                        unreachable!()
                    };
                    let result = match send_result {
                        Ok(()) => Ok(json!({
                            "id": req_id,
                            "type": "response",
                            "command": response_command,
                            "success": true,
                        })),
                        Err(error) => {
                            let code =
                                crate::agent::backends::direct_api::direct_turn_error_code(&error)
                                    .to_owned();
                            let message = error.to_string();
                            let retryable = error.is_retryable();
                            let _ = inbox.send(super::lane::Msg::AgentEvent {
                                generation,
                                turn_gen: Some(turn_gen),
                                event: Box::new(AgentEvent::Error {
                                    code: code.clone(),
                                    message: message.clone(),
                                    retryable,
                                }),
                            });
                            let _ = inbox.send(super::lane::Msg::AgentEvent {
                                generation,
                                turn_gen: Some(turn_gen),
                                event: Box::new(AgentEvent::TurnFinished {
                                    turn_id: Some(turn_id),
                                    reason: TurnFinishReason::Error,
                                    resume_handle: None,
                                }),
                            });
                            // A submitted turn already emitted its terminal pair. The pool
                            // owns quota rotation and the final outcome, including when
                            // every account fails. Do not also fail the worker dispatch.
                            if submitted
                                && registered_backend.is_some_and(|backend| {
                                    crate::usage::rotation::explicit_reason(
                                        &code, &message, backend,
                                    )
                                })
                            {
                                Ok(
                                    json!({"id":req_id,"type":"response","command":response_command,"success":true}),
                                )
                            } else if submitted {
                                Err(Fault::new(code, message))
                            } else {
                                Ok(
                                    json!({"type":"response","id":req_id,"command":response_command,"success":false,"code":code,"error":message}),
                                )
                            }
                        }
                    };
                    let _ = inbox.send(super::lane::Msg::AgentCommandDone {
                        generation,
                        seq,
                        reply,
                        result,
                    });
                });
                Ok(DispatchOutcome::Deferred)
            }
            "steer" => {
                let attachments = parse_turn_attachments(parsed, self.backend)?;
                let (adapter, session, streaming, supports_mid_turn_steer) = {
                    let active = self.active.as_ref().ok_or_else(|| {
                        Fault::new("session_not_ready", "Agent backend is not started")
                    })?;
                    (
                        Arc::clone(&active.adapter),
                        Arc::clone(&active.session),
                        Arc::clone(&active.streaming),
                        // The active transport can change after the session starts. Ask the adapter
                        // before falling back, even if its original transport did not support steering.
                        running
                            || (judge
                                && self.current_turn_gen() != 0
                                && active.capabilities.mid_turn_steer),
                    )
                };
                let text = parsed
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if judge
                    && !supports_mid_turn_steer
                    && self.start_judge(parsed, seq, generation, inbox.clone(), reply)
                {
                    return Ok(DispatchOutcome::Deferred);
                }
                if text.trim().is_empty() && attachments.is_empty() {
                    return Err(Fault::new(
                        "invalid_params",
                        "A prompt needs text or an attachment.",
                    ));
                }
                let requested_turn_id = if steer_aside {
                    Some(crate::agent::journal::dispatch_turn_id(&text))
                } else {
                    parsed
                        .get("turnId")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                };
                let session_scope = self
                    .resume_handle
                    .as_ref()
                    .map_or(tab, |h| h.native_id.as_str())
                    .to_owned();
                self.mcp_context = self.mcp_instructions(cwd, now_ms);
                // A live steer supplies user input only. Do not replace the
                // pending receipt of the turn that is already running.
                let (mut input, memory) = if running {
                    self.memory.home.steer(self.current_turn_gen(), &text);
                    let (sections, stable) = self.instruction_sections(false);
                    (
                        context_compiler::standing(
                            text,
                            sections.iter().map(|s| s.text.as_str()),
                            stable,
                        ),
                        None,
                    )
                } else {
                    self.prepare_input(tab, text, false)
                };
                let work = if running {
                    None
                } else {
                    self.prepare_bot_note(&input)
                };
                input.attachments = attachments;
                self.choose_turn_options(parsed, &mut input);
                let turn_state = Arc::clone(&self.turn_state);
                let (expected_turn_gen, cancel_epoch) = {
                    let state = turn_state.relock();
                    (state.turn_gen, state.cancel_epoch)
                };
                let preallocated_fallback = if !supports_mid_turn_steer {
                    let (new_gen, new_id) = self.begin_turn(requested_turn_id.clone());
                    streaming.store(true, Ordering::Relaxed);
                    input.turn_id = Some(new_id.clone());
                    input.turn_gen = Some(new_gen);
                    Some((new_gen, new_id))
                } else {
                    input.turn_gen = (expected_turn_gen > 0).then_some(expected_turn_gen);
                    if steer_aside {
                        input.steer_dispatch.clone_from(&requested_turn_id);
                    }
                    None
                };
                // The prompt belongs to the turn that runs it, which a mid-turn steer learns only from the backend's
                // answer: the running turn, or a new one the backend starts instead (`Msg::AgentPromptTurn`).
                let prompt_entry_id = self.transcript.stage_message(
                    &session_scope,
                    &input.prompt,
                    &input.attachments,
                    preallocated_fallback.as_ref().map(|(new_gen, _)| *new_gen),
                    now_ms,
                    if steer_aside {
                        PromptOrigin::Aside(super::aside::Asides::key(parsed))
                    } else {
                        PromptOrigin::Turn(None)
                    },
                );
                let assign_prompt = {
                    let inbox = inbox.clone();
                    let entry_id = prompt_entry_id.clone();
                    move |turn_gen: u64| {
                        let _ = inbox.send(super::lane::Msg::AgentPromptTurn {
                            generation,
                            entry_id: entry_id.clone(),
                            turn_gen,
                        });
                    }
                };
                // A `steer` the backend never took: its prompt leaves the transcript, never joining another turn.
                let drop_prompt = {
                    let inbox = inbox.clone();
                    move || {
                        let _ = inbox.send(super::lane::Msg::AgentPromptUnsent {
                            generation,
                            entry_id: prompt_entry_id.clone(),
                        });
                    }
                };
                let response_command = match wire_command {
                    "prompt" => "prompt",
                    "agent_control_aside" => "agent_control_aside",
                    _ => "steer",
                };
                let fallback_request = (running
                    || (supports_mid_turn_steer
                        && self.thinking_configured.as_deref() == Some("auto")))
                .then(|| (parsed.clone(), self.judge.epoch));
                let reply = reply.take();
                let (done, tail) = tokio::sync::oneshot::channel();
                let previous = self.steer_tail.replace(tail);
                tokio::spawn(async move {
                    // Dropping the sender also releases the next task on early return.
                    let _done = done;
                    if let Some(previous) = previous {
                        let _ = previous.await;
                    }
                    enum SteerOutcome {
                        Sent,
                        Superseded,
                        Failed(AgentError),
                    }
                    let memory = memory::prepare(memory).await;
                    let guard = session.lock().await;
                    // An idle steer may open a new turn directly or fall back
                    // after trying the transport. Fence both paths after I/O.
                    let cancelled = !running && {
                        let state = turn_state.relock();
                        match &preallocated_fallback {
                            Some((turn_gen, _)) => !state.can_submit(*turn_gen, cancel_epoch),
                            None => {
                                state.cancel_epoch != cancel_epoch
                                    || state.turn_gen != expected_turn_gen
                            }
                        }
                    };
                    if !cancelled {
                        if let Some(memory) = memory {
                            memory.inject(&mut input);
                        }
                        if let Some(work) = work {
                            work.inject(&mut input);
                        }
                    }
                    let mut effective_turn_gen = input.turn_gen;
                    let mut effective_turn_id = input.turn_id.clone();
                    let outcome = if cancelled {
                        drop_prompt();
                        if let Some((turn_gen, turn_id)) = preallocated_fallback {
                            let _ = inbox.send(interrupted_turn(generation, turn_gen, turn_id));
                        }
                        SteerOutcome::Superseded
                    } else if preallocated_fallback.is_some() {
                        match adapter.send_turn(&guard, input).await {
                            Ok(()) => SteerOutcome::Sent,
                            Err(error) => SteerOutcome::Failed(error),
                        }
                    } else {
                        match adapter.steer(&guard, input.clone()).await {
                            Ok(()) => {
                                assign_prompt(expected_turn_gen);
                                SteerOutcome::Sent
                            }
                            Err(AgentError::UnsupportedCapability { .. }) => {
                                if let Some((request, epoch)) = fallback_request {
                                    // Return to the lane: a single-request transport must never cancel a
                                    // running tool just because it could not accept another input.
                                    drop_prompt();
                                    drop(guard);
                                    let _ = inbox.send(super::lane::Msg::AgentSteerReplacement {
                                        request,
                                        generation,
                                        turn_gen: expected_turn_gen,
                                        epoch,
                                        seq,
                                        reply,
                                    });
                                    return;
                                }
                                let fallback_turn = {
                                    let mut state = turn_state.relock();
                                    if state.turn_gen == expected_turn_gen
                                        && state.cancel_epoch == cancel_epoch
                                    {
                                        Some(state.begin_turn(requested_turn_id))
                                    } else {
                                        None
                                    }
                                };
                                if let Some((new_gen, new_id)) = fallback_turn {
                                    // Before the new turn says anything: its prompt is this one, never the
                                    // running turn's, which ends when the new turn starts.
                                    assign_prompt(new_gen);
                                    streaming.store(true, Ordering::Relaxed);
                                    input.turn_id = Some(new_id.clone());
                                    input.turn_gen = Some(new_gen);
                                    effective_turn_gen = Some(new_gen);
                                    effective_turn_id = Some(new_id);
                                    match adapter.send_turn(&guard, input).await {
                                        Ok(()) => SteerOutcome::Sent,
                                        Err(error) => SteerOutcome::Failed(error),
                                    }
                                } else {
                                    // Another concurrent `steer` fallback or newer `prompt`
                                    // already advanced `turn_gen` while this `steer` was in
                                    // flight. Never allocate an inverted generation or silently
                                    // report `Ok` for an unsent steer: return an explicit busy
                                    // error without emitting events onto the newer turn. Its
                                    // recorded prompt was never sent, so no turn takes it.
                                    drop_prompt();
                                    SteerOutcome::Superseded
                                }
                            }
                            Err(error) => {
                                drop_prompt();
                                SteerOutcome::Failed(error)
                            }
                        }
                    };
                    let result = match outcome {
                        SteerOutcome::Sent => Ok(json!({
                            "id": req_id,
                            "type": "response",
                            "command": response_command,
                            "success": true,
                        })),
                        SteerOutcome::Superseded => Err(Fault::new(
                            "busy",
                            "Steer fallback was superseded by another turn and was not sent",
                        )),
                        SteerOutcome::Failed(error) => {
                            let code =
                                crate::agent::backends::direct_api::direct_turn_error_code(&error)
                                    .to_owned();
                            let message = error.to_string();
                            let retryable = error.is_retryable();
                            let superseded_untagged = effective_turn_gen.is_none()
                                && turn_state.relock().turn_gen != expected_turn_gen;
                            if !running && !superseded_untagged {
                                let _ = inbox.send(super::lane::Msg::AgentEvent {
                                    generation,
                                    turn_gen: effective_turn_gen,
                                    event: Box::new(AgentEvent::Error {
                                        code: code.clone(),
                                        message: message.clone(),
                                        retryable,
                                    }),
                                });
                                let _ = inbox.send(super::lane::Msg::AgentEvent {
                                    generation,
                                    turn_gen: effective_turn_gen,
                                    event: Box::new(AgentEvent::TurnFinished {
                                        turn_id: effective_turn_id,
                                        reason: TurnFinishReason::Error,
                                        resume_handle: None,
                                    }),
                                });
                            }
                            Err(Fault::new(code, message))
                        }
                    };
                    let _ = inbox.send(super::lane::Msg::AgentCommandDone {
                        generation,
                        seq,
                        reply,
                        result,
                    });
                });
                Ok(DispatchOutcome::Deferred)
            }
            "agent_control_turn" => {
                let state = self.turn_state.relock();
                let person =
                    state.active_turn_in_flight && self.person_turn_gen == Some(state.turn_gen);
                Ok(DispatchOutcome::Immediate(json!({
                    "type": "response", "id": req_id, "command": command,
                    "success": true, "data": { "person": person }
                })))
            }
            "agent_control_a2ui_call" => {
                self.record_a2ui(parsed, now_ms)?;
                Ok(DispatchOutcome::Immediate(json!({
                    "type":"response", "id":req_id, "command":command, "success":true
                })))
            }
            "agent_control_a2ui_form" | "agent_control_confirm" => {
                let card_id = next_card_id(tab);
                let (command, frame) = if command == "agent_control_confirm" {
                    if !parsed["title"].as_str().is_some_and(|title| {
                        title.starts_with(crate::agentctl::service::wrap::AGENT_CARD_PREFIX)
                    }) || !parsed["message"].is_string()
                    {
                        return Err(Fault::invalid_params("Invalid Momo confirmation"));
                    }
                    (
                        "agent_control_confirm",
                        json!({
                            "type":"extension_ui_request", "id":card_id, "method":"confirm",
                            "title":parsed["title"], "message":parsed["message"],
                        }),
                    )
                } else {
                    (
                        "agent_control_a2ui_form",
                        self.marker_form(parsed, &card_id),
                    )
                };
                self.control_cards.insert(
                    card_id,
                    OpenControlCard {
                        command,
                        seq,
                        req_id,
                        generation,
                        inbox,
                        reply: reply.take(),
                    },
                );
                self.outbox.push(frame);
                Ok(DispatchOutcome::Deferred)
            }
            "extension_ui_response" => {
                // An answer for a card this lane no longer holds (answered elsewhere, withdrawn)
                // has nothing left to reach.
                if !self.answer_control_card(parsed) {
                    self.answer_approval(parsed);
                }
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": command,
                    "success": true,
                })))
            }
            "compact" => {
                self.start_compaction(parsed, req_id, seq, generation, now_ms, inbox, reply)
            }
            // Only the compaction the person asked for: a turn that runs has its own Stop.
            "abort_maintenance" => {
                if self.compacts_on_request() {
                    self.interrupt_compaction(generation, inbox);
                }
                Ok(DispatchOutcome::Immediate(
                    json!({"id":req_id,"type":"response","command":command,"success":true}),
                ))
            }
            "abort" | "abort_and_restore_queue" => {
                self.stop_queued_mail(now_ms);
                // Like omp's asides, ones still waiting go with the turn the person stopped: never a new turn after Stop.
                self.asides.clear();
                if let Some(goal) = self.goal.as_mut()
                    && goal.status == goal::GoalStatus::Active
                {
                    goal.status = goal::GoalStatus::Paused;
                    self.outbox.push(goal.updated_frame());
                }
                let restored =
                    (command == "abort_and_restore_queue").then(|| self.withdraw_queue());
                if self.judge.cancel() {
                    if let Some((turn_gen, turn_id)) = &self.judge.admitted {
                        let _ =
                            inbox.send(interrupted_turn(generation, *turn_gen, turn_id.clone()));
                        return Ok(DispatchOutcome::Immediate(
                            json!({"id":req_id,"type":"response","command":command,"success":true,"data":restored}),
                        ));
                    }
                    if !self.is_streaming() {
                        return Ok(DispatchOutcome::Immediate(
                            json!({"id":req_id,"type":"response","command":command,"success":true,"data":restored}),
                        ));
                    }
                }
                let active = self.active.as_ref().ok_or_else(|| {
                    Fault::new("sidecar_disconnected", "Agent backend is not started")
                })?;
                let adapter = Arc::clone(&active.adapter);
                let session = Arc::clone(&active.session);
                let cmd_name = command.to_owned();
                let reply = reply.take();
                // A Stop while the backend holds an action for approval: the person can no longer answer it, so it is
                // declined before the interrupt (a backend waiting on it would never end the turn) and its card closes.
                let (cards, denials) = self.take_approvals();
                self.outbox.extend(cards);
                let card_cancels = self.withdraw_control_cards();
                self.outbox.extend(card_cancels);
                self.turn_observer.request_cancel();
                self.turn_state.relock().cancel_epoch += 1;
                tokio::spawn(async move {
                    let guard = session.lock().await;
                    for (request_id, decision) in denials {
                        let _ = adapter
                            .respond_approval(&guard, &request_id, decision)
                            .await;
                    }
                    let result = match adapter.interrupt(&guard).await {
                        Ok(()) => Ok(json!({
                            "id": req_id,
                            "type": "response",
                            "command": cmd_name,
                            "success": true,
                            "data": restored,
                        })),
                        Err(error) => Err(Fault::new(error.code(), error.to_string())),
                    };
                    let _ = inbox.send(super::lane::Msg::AgentCommandDone {
                        generation,
                        seq,
                        reply,
                        result,
                    });
                });
                Ok(DispatchOutcome::Deferred)
            }
            "agent_control_sent" => {
                let handle = self.resume_handle.as_ref().ok_or_else(|| {
                    Fault::new(
                        "session_not_ready",
                        "The receiving conversation has no address yet.",
                    )
                })?;
                // A marker is text: the pictures stay where the journal keeps them.
                let history = self.effective_registry().persisted_messages_by_ref(handle);
                let marks = parsed["marks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|mark| !mark.is_empty() && mail::has_marker(&history, mark))
                    .collect::<Vec<_>>();
                // The lane owns waiting asides. A transiently locked provider
                // session must not masquerade as a replacement receiver.
                let instance = format!("native:{}:{tab}:{generation}", std::process::id());
                Ok(DispatchOutcome::Immediate(
                    json!({"id":req_id,"type":"response","command":command,"success":true,"data":{"instance":instance,"journaled":marks}}),
                ))
            }
            // The core's bot pass (`feed_bots`): this chat is a bot's. Its section goes with the next message.
            "agent_control_bot" => {
                let Some(bot) = parsed
                    .get("context")
                    .and_then(super::bot_rules::BotRules::parse)
                else {
                    return Err(Fault::new(
                        "invalid_params",
                        "agent_control_bot needs a bot with an id, a name and a folder",
                    ));
                };
                let changed = self.bot.as_ref() != Some(&bot);
                let digest = super::bot_rules::digest(&parsed["context"]);
                if changed
                    || self
                        .bot_digest
                        .as_ref()
                        .is_some_and(|old| !digest.same_scope(old))
                {
                    self.memory = Default::default();
                }
                self.bot = Some(bot);
                self.bot_digest = Some(Arc::new(digest));
                if !super::bot_rules::takes_instructions(self.backend) {
                    return Err(Fault::new(
                        "unsupported_backend_command",
                        super::bot_rules::refusal(crate::agent::backend_display_name(self.backend)),
                    ));
                }
                // What the chat says of itself for the core's first run and memory journal (the bridge's
                // `BotChatFacts`): the owner's turns, whether one runs, what started the last answered one.
                let said = self.transcript.extract_history_messages();
                let mut data = super::bot_rules::chat_facts(&said, self.is_streaming());
                data["changed"] = json!(changed);
                // Whether the conversation the chat holds takes the new rules from its next turn on, or keeps the ones
                // it started with until the chat's next conversation (Claude Code, Codex CLI: `bot_rules.rs`).
                if changed {
                    data["instructions"] =
                        json!(super::bot_rules::adoption(self.backend, said.is_empty()));
                }
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "agent_control_bot",
                    "success": true,
                    "data": data,
                })))
            }
            // The core's memory upkeep wake (`agent_lane/turn_scope.rs`): `start` takes the scope and starts the wake-up's
            // own turn in one step, `clear` says how that token's turn stands, `stop` aborts that turn alone.
            momo_base::control::TURN_SCOPE => {
                self.turn_scope_command(parsed, &req_id, tab, cwd, seq, generation, now_ms, inbox)
            }
            // `momo_session_send` to this tab while it works (omp: stock's aside, `agent_control.aside`). Idle, the message
            // starts its turn at once; working, it waits without cutting the run and every waiting one goes in together
            // as the next turn once this one ends (`Lane::start_next_prompt`). Either way the sender is answered now. A
            // resend of a message already taken (its `requestId`, else its text with the request mark) runs nothing.
            "agent_control_aside" => {
                let message = parsed
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if message.trim().is_empty() {
                    return Err(Fault::new(
                        "invalid_params",
                        "agent_control_aside needs message",
                    ));
                }
                if self.bot.is_some() && !super::bot_rules::takes_instructions(self.backend) {
                    return Err(Fault::new(
                        "unsupported_backend_command",
                        super::bot_rules::refusal(crate::agent::backend_display_name(self.backend)),
                    ));
                }
                // Pictures are checked before anything is kept, as a prompt's are.
                parse_turn_attachments(parsed, self.backend)?;
                let images = parsed
                    .get("images")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let key = super::aside::Asides::key(parsed);
                let answer = |data: Value| {
                    DispatchOutcome::Immediate(json!({
                        "id": req_id,
                        "type": "response",
                        "command": "agent_control_aside",
                        "success": true,
                        "data": data,
                    }))
                };
                if self.asides.seen(&key) {
                    return Ok(answer(json!({ "duplicate": true })));
                }
                let working = self.active_turn_in_flight()
                    || self.is_streaming()
                    || self.start_in_flight
                    || self.judge.booting
                    || self.judge.admitted.is_some()
                    || self.judge.waiting()
                    || !self.judge.queue.is_empty()
                    || !self.promoting.is_empty()
                    || !self.asides.is_empty();
                if working {
                    self.asides.admit(key, message.to_owned(), images);
                    return Ok(answer(json!({ "queued": self.asides.len() })));
                }
                let mut prompt = json!({ "type": "prompt", "id": req_id, "message": message,
                    "turnId": crate::agent::journal::dispatch_turn_id(message) });
                if !images.is_empty() {
                    prompt["images"] = Value::Array(images);
                }
                let outcome = self.dispatch_request(
                    &prompt, tab, cwd, seq, generation, now_ms, inbox, reply, judge,
                )?;
                self.asides.delivered(key);
                Ok(outcome)
            }
            // `momo open`: another session's agent opened this chat. omp's bridge journals it and registers the worker
            // contract (`agent_control.worker`); here the contract rides the instruction channel of each turn.
            "agent_control_mail" | "agent_control_item_mail" => {
                self.receive_mail(parsed, tab, cwd, seq, generation, now_ms, inbox)
            }
            "agent_control_worker" => {
                let from = parsed
                    .get("from")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                if from.is_empty() {
                    return Err(Fault::new("invalid_params", "agent_control needs a from"));
                }
                let managed = parsed.get("managed") == Some(&Value::Bool(true));
                let session = self.resume_handle.as_ref().map(|h| h.native_id.as_str());
                let granted = || {
                    if self.paired_item.is_some() {
                        session.and_then(|s| self.paired_assignment(s)).is_some()
                    } else {
                        crate::agentctl::service::native_lane(tab, self.backend, session)
                            .is_some_and(|(control, owner)| control.native_worker(&owner))
                    }
                };
                if managed && !granted() {
                    return Err(Fault::new(
                        "assignment_revoked",
                        "No current managed-item assignment for this worker.",
                    ));
                }
                if !self.worker {
                    self.plain_worker = parsed["worktree"] == false;
                    self.bots_worker = parsed["bot"] == true;
                }
                self.mark_worker(cwd);
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "agent_control_worker",
                    "success": true,
                    "data": if managed { json!({"itemFence":1}) } else { json!({}) },
                })))
            }
            "get_settings" => {
                let paths: Vec<&str> = parsed
                    .get("paths")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let mut values = serde_json::Map::new();
                let mut provenance = serde_json::Map::new();
                if paths.is_empty() || paths.contains(&"tools.approvalMode") {
                    values.insert(
                        "tools.approvalMode".to_owned(),
                        Value::from(self.approval_setting_value()),
                    );
                    provenance.insert(
                        "tools.approvalMode".to_owned(),
                        json!({ "layers": ["runtime"] }),
                    );
                }
                if paths.is_empty() || paths.contains(&"retry.enabled") {
                    values.insert("retry.enabled".to_owned(), Value::Bool(true));
                    provenance.insert(
                        "retry.enabled".to_owned(),
                        json!({ "layers": [{ "scope": "default", "value": true }] }),
                    );
                }
                if paths.is_empty() || paths.contains(&"retry.fallbackChains") {
                    values.insert("retry.fallbackChains".to_owned(), json!({}));
                    provenance.insert(
                        "retry.fallbackChains".to_owned(),
                        json!({ "layers": [{ "scope": "default", "value": {} }] }),
                    );
                }
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "get_settings",
                    "success": true,
                    "data": {
                        "values": values,
                        "provenance": provenance,
                    },
                })))
            }
            "set_setting" => {
                let path = parsed
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if path != "tools.approvalMode" {
                    return Err(Fault::new(
                        "unsupported_backend_command",
                        format!(
                            "Setting `{path}` isn't supported in the current session (agent: {})",
                            self.backend
                        ),
                    ));
                }
                let raw = parsed.get("value").and_then(Value::as_str).ok_or_else(|| {
                    Fault::new(
                        "invalid_params",
                        "`tools.approvalMode` requires a string value",
                    )
                })?;
                // Strictly accept only the 4 stock/UI values (B7) and validate before any mutation
                // so failed disk persistence or backend apply never leaves stale in-memory state (B6).
                let canonical = ApprovalMode::normalize_setting_value(raw)
                    .ok_or_else(|| {
                        Fault::new(
                            "invalid_params",
                            format!("Unsupported approval mode `{raw}`"),
                        )
                    })?
                    .to_owned();
                let next_mode = ApprovalMode::from_setting_value(&canonical).ok_or_else(|| {
                    Fault::new(
                        "invalid_params",
                        format!("Unsupported approval mode `{raw}`"),
                    )
                })?;
                let next_allow_session = canonical != "always-ask";
                let response = json!({
                    "id": req_id,
                    "type": "response",
                    "command": "set_setting",
                    "success": true,
                    "data": {
                        "value": canonical,
                        "provenance": { "layers": ["global"], "globalValue": canonical },
                    },
                });
                if let Some(active) = self.active.as_ref() {
                    let adapter = Arc::clone(&active.adapter);
                    let session = Arc::clone(&active.session);
                    let update_lock = Arc::clone(&self.approval_update_lock);
                    let lease = self.cli_binding.as_ref().map(|b| Arc::clone(&b.lease));
                    let policy_shared = Arc::clone(&self.approval_policy_shared);
                    let approval_prefs = self.approval_prefs.clone();
                    let canonical_bg = canonical.clone();
                    let reply = reply.take();
                    tokio::spawn(async move {
                        // Serialize concurrent `set_setting` updates and capture `prev_mode`
                        // inside the lock so overlapping windows never race rollback state (#6).
                        let _update_guard = update_lock.lock().await;
                        let (prev_mode, prev_allow_session) = *policy_shared.relock();
                        let mut guard = session.lock().await;
                        let mut drop_active_on_error = false;
                        if let Some(lease) = &lease {
                            lease.update_output_mode(OutputModeChange::Prepare, next_mode);
                        }
                        let result = match adapter
                            .set_approval_policy(&guard, next_mode, next_allow_session)
                            .await
                        {
                            Ok(()) => {
                                if let Some(file) = approval_prefs.as_deref()
                                    && let Err(err) = crate::prefs::powers::write_momo_approval_mode(
                                        file,
                                        &canonical_bg,
                                    )
                                {
                                    // Roll back runtime policy when persistence fails; if rollback
                                    // ALSO fails, stop and drop the out-of-sync runtime (#6).
                                    if adapter
                                        .set_approval_policy(&guard, prev_mode, prev_allow_session)
                                        .await
                                        .is_err()
                                    {
                                        let _ = adapter.stop(&mut guard).await;
                                        drop_active_on_error = true;
                                    }
                                    Err(Fault::new("io", err))
                                } else {
                                    *policy_shared.relock() = (next_mode, next_allow_session);
                                    Ok(response)
                                }
                            }
                            Err(error) => Err(Fault::new(error.code(), error.to_string())),
                        };
                        if result.is_err()
                            && let Some(lease) = lease
                        {
                            lease.update_output_mode(
                                OutputModeChange::Rollback,
                                if drop_active_on_error {
                                    ApprovalMode::Ask
                                } else {
                                    prev_mode
                                },
                            );
                        }
                        let _ = inbox.send(super::lane::Msg::AgentApprovalModeDone {
                            generation,
                            seq,
                            reply,
                            next_mode,
                            canonical: canonical_bg,
                            drop_active_on_error,
                            result,
                        });
                    });
                    return Ok(DispatchOutcome::Deferred);
                }
                if let Some(file) = self.approval_prefs.as_deref()
                    && let Err(err) =
                        crate::prefs::powers::write_momo_approval_mode(file, &canonical)
                {
                    return Err(Fault::new("io", err));
                }
                let frames = self.commit_approval_setting(next_mode, &canonical);
                self.outbox.extend(frames);
                Ok(DispatchOutcome::Immediate(response))
            }
            "restore_interrupted" | "retry" => self.continue_interrupted(
                command == "retry",
                &req_id,
                tab,
                cwd,
                seq,
                generation,
                now_ms,
                inbox,
            ),
            "get_goal" => {
                let data = self
                    .goal
                    .as_ref()
                    .map_or_else(|| json!({ "enabled": false }), goal::NativeGoal::state_json);
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "get_goal",
                    "success": true,
                    "data": data,
                })))
            }
            "set_goal" => {
                self.handle_set_goal(parsed, &req_id, tab, cwd, seq, generation, now_ms, inbox)
            }
            momo_base::control::STANDING_SECTIONS => {
                self.person_sections = PersonSections::from_command(parsed)?;
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "standing_sections_set",
                    "success": true,
                })))
            }
            "get_context_report" => {
                let snapshot = self.context_snapshot();
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "get_context_report",
                    "success": true,
                    "data": snapshot.report_json(),
                })))
            }
            "get_context_inspect" => {
                let with_entries = parsed
                    .get("entries")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let snapshot = self.context_snapshot();
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "get_context_inspect",
                    "success": true,
                    "data": snapshot.inspect_json(with_entries),
                })))
            }
            "get_context_entry" => {
                let entry_id = parsed
                    .get("entryId")
                    .or_else(|| parsed.get("id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        Fault::new("invalid_params", "get_context_entry requires `entryId`")
                    })?;
                let snapshot = self.context_snapshot();
                let preview = snapshot.entry_preview_json(entry_id).ok_or_else(|| {
                    Fault::new(
                        "not_found",
                        format!("context_entry: {entry_id} is no longer in the context"),
                    )
                })?;
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "get_context_entry",
                    "success": true,
                    "data": preview,
                })))
            }
            "get_session_stats" => {
                let snapshot = self.context_snapshot();
                let cumulative = self.context_usage.cumulative();
                let mut user_messages: usize = 0;
                let mut assistant_messages: usize = 0;
                let mut tool_calls: usize = 0;
                let mut tool_results: usize = 0;
                for msg in &self.transcript.history {
                    match msg.get("role").and_then(Value::as_str) {
                        Some("user") => user_messages += 1,
                        Some("assistant") => {
                            assistant_messages += 1;
                            if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
                                tool_calls += blocks
                                    .iter()
                                    .filter(|b| {
                                        b.get("type").and_then(Value::as_str) == Some("toolCall")
                                    })
                                    .count();
                            }
                        }
                        Some("toolResult") => tool_results += 1,
                        _ => {}
                    }
                }
                let session_id = self
                    .resume_handle
                    .as_ref()
                    .map(|h| h.native_id.as_str())
                    .unwrap_or(tab);
                let mut data = json!({
                    "sessionId": session_id,
                    "sessionFile": self.resume_handle.as_ref().map(|h| h.native_id.as_str()),
                    "userMessages": user_messages,
                    "assistantMessages": assistant_messages,
                    "toolCalls": tool_calls,
                    "toolResults": tool_results,
                    "totalMessages": self.transcript.history.len(),
                    "tokens": {
                        "input": cumulative.input_tokens,
                        "output": cumulative.output_tokens,
                        "reasoning": cumulative.reasoning_tokens,
                        "cacheRead": cumulative.cache_read_tokens,
                        "cacheWrite": cumulative.cache_write_tokens,
                        "total": self.session_tokens,
                    },
                    "premiumRequests": 0,
                    "cost": self.session_cost_usd,
                    "costKnown": self.priced,
                    "costPartial": self.priced && self.missing_prices > 0,
                });
                if let Some(usage) = snapshot.context_usage_json() {
                    data["contextUsage"] = usage;
                }
                Ok(DispatchOutcome::Immediate(json!({
                    "id": req_id,
                    "type": "response",
                    "command": "get_session_stats",
                    "success": true,
                    "data": data,
                })))
            }
            other => Err(Fault::new(
                "unsupported_backend_command",
                format!(
                    "Command `{other}` isn't supported in the current session (agent: {})",
                    self.backend
                ),
            )),
        }
    }

    fn continuation_prompt(&self, is_retry: bool) -> Option<(String, Vec<Value>, String)> {
        if self.active_turn_in_flight()
            || self.is_streaming()
            || self.start_in_flight
            || self.judge.waiting()
            || self.judge.booting
            || !self.judge.queue.is_empty()
            || !self.asides.is_empty()
        {
            return None;
        }
        if self.bot.is_some() && !super::bot_rules::takes_instructions(self.backend) {
            return None;
        }
        let (marker, default_body) = if is_retry {
            (RETRY_TURN_MARKER, RETRY_TURN_PROMPT)
        } else {
            (RESTART_TURN_MARKER, RESTART_TURN_PROMPT)
        };
        let pending = self
            .resume_handle
            .as_ref()
            .is_some_and(|h| crate::agent::journal::is_pending_native_id(&h.native_id));
        if let Ok((store, journal_id)) = self.mail_store()
            && let Ok((interrupted, user)) = store.recovery_input(&journal_id, pending)
        {
            if !interrupted {
                return None;
            }
            if let Some(last_user) = user {
                let orig = last_user
                    .content
                    .strip_prefix(RESTART_TURN_MARKER)
                    .or_else(|| last_user.content.strip_prefix(RETRY_TURN_MARKER))
                    .unwrap_or(&last_user.content);
                let images: Vec<Value> = last_user
                    .attachments
                    .iter()
                    .filter_map(|att| {
                        let data = att.data_base64.as_ref()?;
                        att.mime_type.starts_with("image/").then(|| {
                            json!({
                                "type": "image",
                                "data": data,
                                "mimeType": att.mime_type,
                            })
                        })
                    })
                    .collect();
                return Some((format!("{marker}{orig}"), images, default_body.to_owned()));
            }
            return Some((
                format!("{marker}{default_body}"),
                Vec::new(),
                default_body.to_owned(),
            ));
        }
        if !last_transcript_message_interrupted(&self.transcript.history) {
            return None;
        }
        Some((
            format!("{marker}{default_body}"),
            Vec::new(),
            default_body.to_owned(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn continue_interrupted(
        &mut self,
        is_retry: bool,
        req_id: &str,
        tab: &str,
        cwd: &str,
        seq: u64,
        generation: u64,
        now_ms: u64,
        inbox: mpsc::UnboundedSender<super::lane::Msg>,
    ) -> Result<DispatchOutcome, Fault> {
        let command = if is_retry {
            "retry"
        } else {
            "restore_interrupted"
        };
        let Some((prompt_text, images, display_body)) = self.continuation_prompt(is_retry) else {
            let data = if is_retry {
                json!({ "retried": false })
            } else {
                json!({
                    "turn": false,
                    "followUp": false,
                    "subagents": [],
                    "jobs": [],
                    "stopped": [],
                })
            };
            return Ok(DispatchOutcome::Immediate(json!({
                "id": req_id,
                "type": "response",
                "command": command,
                "success": true,
                "data": data,
            })));
        };
        if self.active.is_none() {
            if self.account_id.is_none() {
                return Err(Fault::new(
                    "session_not_ready",
                    "Agent backend is not started",
                ));
            }
            if self.effective_registry().get(self.backend).is_none() {
                return Err(Fault::new(
                    "no_matching_backend",
                    format!("Agent backend `{}` is not registered", self.backend),
                ));
            }
        }
        let custom_type = if is_retry {
            "momo-retry-turn"
        } else {
            "momo-restart-turn"
        };
        let turn_id = format!("{custom_type}:{seq}");
        let entry = if is_retry {
            json!({
                "role": "custom",
                "customType": custom_type,
                "content": display_body,
                "display": false,
                "details": { "retry": true },
                "timestamp": now_ms,
                "entryId": turn_id,
            })
        } else {
            json!({
                "role": "custom",
                "customType": custom_type,
                "content": display_body,
                "display": true,
                "details": { "jobs": [], "turn": true },
                "timestamp": now_ms,
                "entryId": turn_id,
            })
        };
        self.transcript.commit_entry(entry.clone());
        if !is_retry {
            self.outbox
                .push(json!({ "type": "message_start", "message": entry }));
            self.outbox
                .push(json!({ "type": "message_end", "message": entry }));
        }
        let prompt = json!({
            "type": "prompt",
            "turnId": turn_id,
            "message": prompt_text,
            "images": images,
        });
        self.dispatch_request(
            &prompt, tab, cwd, seq, generation, now_ms, inbox, &mut None, false,
        )?;
        // The lane admitted this turn. Its custom note replaces a pending user prompt,
        // so a rejected turn/start would otherwise end a run the pool never saw start.
        let turn_gen = self.current_turn_gen();
        let session = self
            .resume_handle
            .as_ref()
            .map_or(tab, |handle| handle.native_id.as_str());
        self.transcript
            .settle_superseded(session, turn_gen, &mut self.outbox);
        self.transcript
            .start_turn(session, turn_gen, &mut self.outbox);
        self.transcript.turn_messages.push(entry);
        let data = if is_retry {
            json!({ "retried": true })
        } else {
            json!({
                "turn": true,
                "followUp": true,
                "subagents": [],
                "jobs": [],
                "stopped": [],
            })
        };
        Ok(DispatchOutcome::Immediate(json!({
            "id": req_id,
            "type": "response",
            "command": command,
            "success": true,
            "data": data,
        })))
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_set_goal(
        &mut self,
        parsed: &Value,
        req_id: &str,
        tab: &str,
        cwd: &str,
        seq: u64,
        generation: u64,
        now_ms: u64,
        inbox: mpsc::UnboundedSender<super::lane::Msg>,
    ) -> Result<DispatchOutcome, Fault> {
        let action = parsed.get("action").and_then(Value::as_str);
        let ok = |data: Value| {
            Ok(DispatchOutcome::Immediate(json!({
                "id": req_id,
                "type": "response",
                "command": "set_goal",
                "success": true,
                "data": data,
            })))
        };
        let fail = |message: String| {
            Ok(DispatchOutcome::Immediate(json!({
                "id": req_id,
                "type": "response",
                "command": "set_goal",
                "success": false,
                "error": message,
            })))
        };

        match action {
            Some("pause") => {
                self.inherited_goal = None;
                let data = if let Some(goal) = self.goal.as_mut() {
                    goal.status = goal::GoalStatus::Paused;
                    self.outbox.push(goal.updated_frame());
                    goal.state_json()
                } else {
                    json!({ "enabled": false })
                };
                ok(data)
            }
            Some("drop") => {
                self.inherited_goal = None;
                self.goal = None;
                self.outbox.push(goal::dropped_goal_frame());
                ok(json!({ "enabled": false }))
            }
            Some("resume") => {
                let Some(goal) = self.goal.as_mut() else {
                    return fail("No goal to resume.".to_owned());
                };
                goal.status = goal::GoalStatus::Active;
                let data = goal.state_json();
                self.outbox.push(goal.updated_frame());
                if let Err(err) = self.start_goal_turn(tab, cwd, seq, generation, now_ms, inbox) {
                    return fail(err.message);
                }
                ok(data)
            }
            None | Some("create") => {
                let objective = parsed
                    .get("objective")
                    .and_then(Value::as_str)
                    .map(crate::fs::order::js_trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        Fault::new("invalid_params", "set_goal requires a non-empty objective.")
                    })?
                    .to_owned();
                let token_budget = parsed
                    .get("tokenBudget")
                    .and_then(Value::as_u64)
                    .filter(|v| *v > 0);
                let goal = goal::NativeGoal {
                    objective,
                    status: goal::GoalStatus::Active,
                    token_budget,
                };
                let data = goal.state_json();
                self.outbox.push(goal.updated_frame());
                self.inherited_goal = None;
                self.goal = Some(goal);
                if let Err(err) = self.start_goal_turn(tab, cwd, seq, generation, now_ms, inbox) {
                    self.goal = None;
                    return fail(err.message);
                }
                ok(data)
            }
            Some(other) => fail(format!("Unknown set_goal action `{other}`.")),
        }
    }

    /// Starts the next Goal turn when idle and the goal is active.
    #[allow(clippy::too_many_arguments)]
    fn start_goal_turn(
        &mut self,
        tab: &str,
        cwd: &str,
        seq: u64,
        generation: u64,
        now_ms: u64,
        inbox: mpsc::UnboundedSender<super::lane::Msg>,
    ) -> Result<bool, Fault> {
        let Some(goal) = self.goal.as_ref() else {
            return Ok(false);
        };
        if goal.status != goal::GoalStatus::Active
            || self.is_streaming()
            || self.active_turn_in_flight()
            || self.start_in_flight
            || self.judge.booting
            || self.judge.admitted.is_some()
            || !self.judge.queue.is_empty()
        {
            return Ok(false);
        }
        let prompt = json!({
            "type": "prompt",
            "message": goal.objective,
        });
        self.dispatch_request(
            &prompt, tab, cwd, seq, generation, now_ms, inbox, &mut None, false,
        )?;
        Ok(true)
    }

    /// The inspector's ordered sections and the count before live context.
    fn standing_instruction_sections(&self) -> (Vec<context::InstructionSection>, usize) {
        self.instruction_sections(true)
    }

    fn instruction_sections(&self, inspector: bool) -> (Vec<context::InstructionSection>, usize) {
        let mut sections: Vec<context::InstructionSection> = Vec::new();
        // Preserve the first section and its original bytes. Never fold case,
        // indentation or fragments of other instructions.
        let add_unique = |sections: &mut Vec<context::InstructionSection>,
                          section: context::InstructionSection| {
            let text = section.text.trim();
            if !text.is_empty()
                && !sections
                    .iter()
                    .any(|s| s.text.trim().lines().eq(text.lines()))
            {
                sections.push(section);
            }
        };
        let mut add = |section| add_unique(&mut sections, section);
        if self.bot.is_none()
            && self.control_env.contains_key("MOMO_CLI_COMMAND")
            && super::bot_rules::takes_instructions(self.backend)
        {
            add(context::InstructionSection {
                label: "Momo CLI tools",
                category: "systemContext",
                text: super::bot_rules::discovery_tools().to_owned(),
            });
        }
        if self.worker && super::bot_rules::takes_instructions(self.backend) {
            add(context::InstructionSection {
                label: "Worker contract",
                category: "systemPrompt",
                text: self.worker_instructions().to_owned(),
            });
        } else if self.maintenance_allowed()
            && self.control_env.contains_key("MOMO_CLI_COMMAND")
            && super::bot_rules::takes_instructions(self.backend)
        {
            add(context::InstructionSection {
                label: "System maintenance",
                category: "systemPrompt",
                text: super::bot_rules::cleanup_guidance().to_owned(),
            });
        }
        // omp's bridge writes its own `<browser>` section; another backend gets Settings' default browser here,
        // from the `prefs.json` main hands every such lane (none: no Momo settings to follow, tests).
        if let Some(prefs) = self
            .approval_prefs
            .as_deref()
            .filter(|_| !self.is_omp() && super::bot_rules::takes_instructions(self.backend))
        {
            add(context::InstructionSection {
                label: "Default browser",
                category: "systemContext",
                text: super::browser_rules::current_section(prefs),
            });
        }
        // omp's bridge adds these to its own system prompt (`modes/reply-language.ts`, `modes/user-profile.ts`).
        if !self.is_omp() && super::bot_rules::takes_instructions(self.backend) {
            if let Some(lang) = self.person_sections.reply_language.clone() {
                add(context::InstructionSection {
                    label: "Reply language",
                    category: "systemContext",
                    text: lang,
                });
            }
            if let Some(profile) = self.person_sections.user_profile.clone() {
                add(context::InstructionSection {
                    label: "User profile",
                    category: "systemContext",
                    text: profile,
                });
            }
        }
        // Keep the worker contract and browser ahead of any bot-specific data.
        // The two halves form the same bot section as the bridge, joined below.
        let identity = self.bot.as_ref().map(|bot| {
            let (common, identity) = super::bot_rules::instructions(bot, self.backend);
            sections.push(context::InstructionSection {
                label: "Bot instructions",
                category: "systemPrompt",
                text: common,
            });
            identity
        });
        if let Some(text) = identity {
            sections.push(context::InstructionSection {
                label: "Bot identity",
                category: "systemPrompt",
                text,
            });
        }
        let stable = sections.len();
        if let Some(text) = &self.mcp_context {
            add_unique(
                &mut sections,
                context::InstructionSection {
                    label: "MCP servers",
                    category: "systemContext",
                    text: text.clone(),
                },
            );
        }
        // Mutable notes always follow the cacheable instruction prefix. They
        // are data and never take part in deduplicating instructions.
        if inspector && let Some(bot) = self.bot.as_ref() {
            sections.push(context::InstructionSection {
                label: "MEMORY.md",
                category: "systemContext",
                text: super::bot_rules::quoted_memory(bot.memory().as_deref()),
            });
        }
        (sections, stable)
    }

    pub(super) fn recovery(&self, tab: &str) -> Option<super::handoff::Recovery> {
        let session = self.resume_handle.as_ref()?.native_id.clone();
        let goal = self
            .goal
            .as_ref()
            .filter(|goal| goal.status == goal::GoalStatus::Active)
            .map(|goal| goal.objective.clone());
        super::handoff::Recovery::prepare(
            tab,
            self.backend,
            session,
            goal,
            self.bot.as_ref().map(|bot| bot.id.clone()),
            self.inherited_goal.as_ref(),
        )
    }

    /// Offline rendering of the inspector with a full snapshot.
    #[cfg(test)]
    fn turn_input(&self, text: String) -> TurnInput {
        let (sections, stable) = self.standing_instruction_sections();
        context_compiler::standing(text, sections.iter().map(|s| s.text.as_str()), stable)
    }

    #[cfg(test)]
    fn standing_instructions(&self) -> Option<String> {
        self.turn_input(String::new()).system_prompt
    }

    #[cfg(test)]
    pub(super) fn begin_new_session(&mut self) -> Result<(), Fault> {
        self.begin_new_session_with_scratch(true)
    }

    /// `new_session` (⌘N) on a tab of another backend: the conversation starts over in the same folder, on the same
    /// backend, account and model, as stock's `new_session` does for omp. The old conversation's journal stays (its
    /// sidebar row), the new one gets its own handle at its start. Refused while a turn runs, a compaction the person
    /// asked for among them: it streams nothing, but its end belongs to the conversation it shortens.
    pub(super) fn begin_new_session_with_scratch(
        &mut self,
        remove_scratch: bool,
    ) -> Result<(), Fault> {
        if self.is_streaming()
            || self.compacts_on_request()
            || self.start_in_flight
            || !self.promoting.is_empty()
            || !self.judge.queue.is_empty()
            || !self.asides.is_empty()
        {
            return Err(Fault::new(
                "busy",
                "A new session cannot start while a turn or a backend start is running.",
            ));
        }
        self.judge.cancel();
        self.resume_handle = None;
        self.switched_from = None;
        self.home_privacy = Default::default();
        self.set_effort(self.thinking_configured.clone());
        self.handoff_history.clear();
        // Nothing of the old conversation goes with the new one: not its history (its first message would name the
        // new session, a backend would be handed it, the prompt suggestion would read it), not a prompt still queued.
        self.mail_notes.clear();
        self.stopped_mail.clear();
        self.transcript.clear_conversation();
        self.mcp_context = None;
        self.worker = false;
        self.detach_scratch(remove_scratch);
        self.plain_worker = false;
        self.bots_worker = false;
        self.worker_contract_pending = false;
        self.contract_sent = false;
        // The new conversation holds no digest yet: its first turn carries one.
        self.memory = Default::default();
        // The new conversation is untitled; a request still on its way names the old one and is called off.
        self.title = None;
        self.cancel_title();
        self.title_epoch += 1;
        self.turn_observer = TurnObserver::default();
        self.goal = None;
        self.inherited_goal = None;
        self.session_tokens = 0;
        self.output_rate = Default::default();
        self.session_cost_usd = 0.0;
        self.priced = false;
        self.missing_prices = 0;
        self.provisional_cost = 0.;
        self.provisional_missing = 0;
        self.context_usage.clear();
        Ok(())
    }

    /// Hibernates the active non-OMP session, preserving its [`ResumeHandle`] asynchronously.
    ///
    /// Keeps `self.active` and `self.resume_handle` intact until the checkpoint succeeds so a
    /// checkpoint failure never masquerades as `asleep` or drops the live session handle.
    ///
    /// Returns the `cancel` frames of the approval cards it withdrew: a sleeping tab cannot answer
    /// them, so their actions are declined first.
    pub(super) fn hibernate(
        &mut self,
        generation: u64,
        inbox: mpsc::UnboundedSender<super::lane::Msg>,
        reply: Option<tokio::sync::oneshot::Sender<Result<(), Fault>>>,
    ) -> Vec<Value> {
        self.judge.cancel();
        let Some(active) = self.active.as_ref() else {
            if let Some(reply) = reply {
                let _ = reply.send(Ok(()));
            }
            return Vec::new();
        };
        let adapter = Arc::clone(&active.adapter);
        let session = Arc::clone(&active.session);
        let (frames, denials) = self.take_approvals();
        let turnless = self.resume_handle.is_none();
        tokio::spawn(async move {
            let mut guard = session.lock().await;
            for (request_id, decision) in denials {
                let _ = adapter
                    .respond_approval(&guard, &request_id, decision)
                    .await;
            }
            let result = match adapter.hibernate(&mut guard).await {
                Ok(handle) => Ok(HibernatedAgent {
                    handle: Some(handle),
                }),
                // A session with no turn yet has no conversation to keep (a Codex thread without
                // a turn has no rollout to resume): it sleeps by stopping.
                Err(AgentError::InvalidSpec { .. }) if turnless => adapter
                    .stop(&mut guard)
                    .await
                    .map(|()| HibernatedAgent { handle: None })
                    .map_err(|error| Fault::new(error.code(), error.to_string())),
                Err(error) => Err(Fault::new(error.code(), error.to_string())),
            };
            let _ = inbox.send(super::lane::Msg::AgentHibernated {
                generation,
                result,
                reply,
            });
        });
        frames
    }

    /// The lane must not publish a successful exit for a failed or cancelled stop.
    fn track_stop(&mut self, stop: impl Future<Output = bool> + Send + 'static) {
        self.stopping.retain(|done| !*done.borrow());
        let (finished, receipt) = watch::channel(false);
        self.stopping.push(receipt);
        tokio::spawn(async move {
            finished.send_replace(stop.await);
        });
    }

    pub(super) fn stop_unattached(
        &mut self,
        adapter: Arc<dyn AgentAdapter>,
        mut session: AgentSession,
    ) {
        self.track_stop(async move { adapter.stop(&mut session).await.is_ok() });
    }

    pub(super) fn stop_active(&mut self, denials: Vec<(String, ApprovalDecision)>) {
        let Some(active) = self.active.take() else {
            return;
        };
        active.streaming.store(false, Ordering::Relaxed);
        // Reserve the successor's gate before spawning a task. Enqueueing both
        // stop and start on one mutex would not order their first polls.
        let next = Arc::new(AsyncMutex::new(()));
        let fence = next.clone().try_lock_owned().expect("new gate");
        let previous = std::mem::replace(&mut self.start_gate, next);
        self.track_stop(async move {
            let _previous = previous.lock().await;
            let mut guard = active.session.lock().await;
            for (request_id, decision) in denials {
                let _ = active
                    .adapter
                    .respond_approval(&guard, &request_id, decision)
                    .await;
            }
            let stopped = active.adapter.stop(&mut guard).await.is_ok();
            drop(guard);
            drop(active);
            drop(fence);
            stopped
        });
    }

    /// Stops any active non-OMP session immediately. Its open approvals are declined first (the
    /// tab stops, restarts or quits, so nobody can answer them); returns their cards' `cancel`
    /// frames.
    pub(super) fn stop(&mut self) -> Vec<Value> {
        self.memory = Default::default();
        self.judge.cancel();
        self.judge.admitted = None;
        self.promoting.clear();
        let had_queue = !self.judge.queue.is_empty();
        self.judge.queue.clear();
        self.asides.clear();
        self.judge.booting = false;
        self.revoke_start();
        if self.start_in_flight && self.active.is_none() {
            // A start already inside the gate stops its superseded adapter before leaving.
            let gate = Arc::clone(&self.start_gate);
            self.track_stop(async move {
                let _finished = gate.lock().await;
                true
            });
        }
        self.start_in_flight = false;
        {
            let mut state = self.turn_state.relock();
            state.cancel_epoch += 1;
            state.active_turn_in_flight = false;
            state.superseded_turns = 0;
        }
        let (mut frames, denials) = self.take_approvals();
        frames.extend(self.withdraw_control_cards());
        if had_queue {
            frames.push(json!({"type":"queue_update","steering":[], "followUp":[]}));
        }
        // The stop ends any running turn; nothing its backend says afterwards changes the state.
        // A compaction's command is owed its answer whatever the observer still remembers of it.
        let compacting = self.drop_compaction(&mut frames);
        if self.turn_observer.reset() && !compacting {
            frames.extend(compaction_frames(Some(CompactionChange::Ended {
                confirmed: false,
            })));
        }
        self.stop_active(denials);
        frames
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::Notify;

    use super::*;
    use crate::agent::{
        AgentAdapter, AgentCapabilities, AgentError, AgentEvent, AgentSession, BackendId,
        BoxFuture, DirectApiProvider, DiscoverySource, InstalledBackend, ResumeHandle,
        SessionLifecycleState, SessionSpec, TurnFinishReason, TurnInput,
    };

    /// The next message a command sends the lane past a `steer`'s note of its prompt's turn
    /// (`Msg::AgentPromptTurn`, `Msg::AgentPromptUnsent`: the lane applies them to the transcript alone).
    async fn next_lane_msg(
        rx: &mut mpsc::UnboundedReceiver<super::super::lane::Msg>,
    ) -> Option<super::super::lane::Msg> {
        loop {
            match rx.recv().await {
                Some(
                    super::super::lane::Msg::AgentPromptTurn { .. }
                    | super::super::lane::Msg::AgentPromptUnsent { .. },
                ) => {}
                other => return other,
            }
        }
    }

    #[test]
    fn codex_home_restores_effort_and_speed_when_the_model_is_only_in_the_journal() {
        use crate::agent::journal::JournalSnapshot;
        let dir = tempfile::tempdir().unwrap();
        let accounts = registry_with_models(
            dir.path(),
            "codex",
            "codex",
            json!([{"id":"gpt-6.3-astra","name":"Astra","provider":"openai",
                "reasoningEfforts":["low","medium","high","xhigh","max","ultra"],
                "serviceTiers":["priority","ultrafast"]}]),
        );
        let registry = Arc::new(AdapterRegistry::with_local_tools_in(
            dir.path().join("agent-journals"),
        ));
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let mut handle = ResumeHandle::new(backend, "home");
        handle.set_account_id("codex");
        let mut snapshot = JournalSnapshot::empty(handle.journal_id().unwrap());
        snapshot.backend = Some(backend);
        snapshot.model = Some("gpt-6.3-astra".into());
        snapshot.metadata.insert("accountId".into(), "codex".into());
        registry
            .journal_store()
            .unwrap()
            .save_snapshot_atomic(&snapshot)
            .unwrap();
        let mut chat = AgentBackend::new(backend, None, None, Some(handle));
        chat.accounts_override = Some(accounts.clone());
        let mut chat = chat.with_account(Some("codex".into()), None, BTreeMap::new());
        let (inbox, _rx) = mpsc::unbounded_channel();
        let mut send = |command: Value| {
            let Ok(DispatchOutcome::Immediate(reply)) = chat.dispatch_command(
                &command.to_string(),
                "home",
                "/bot",
                1,
                1,
                1000,
                inbox.clone(),
                &mut None,
            ) else {
                panic!("expected immediate reply to {command}");
            };
            assert_eq!(reply["success"], true);
            reply["data"].clone()
        };
        assert_eq!(
            send(json!({"type":"set_model","modelId":"gpt-6.3-astra"}))["model"]["id"],
            "gpt-6.3-astra"
        );
        send(json!({"type":"set_ultrafast_mode","enabled":true}));
        assert_eq!(
            send(json!({"type":"set_thinking_level","level":"max"}))["thinkingConfigured"],
            "max"
        );
        let mut first = TurnInput::text("hello");
        first.turn_id = Some("first".into());
        chat.choose_turn_options(&json!({}), &mut first);
        assert_eq!(first.model_override.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(first.effort.as_deref(), Some("max"));
        assert_eq!(first.speed, Some(SpeedMode::Ultrafast));
        let mut handle = chat.take_changed_handle().unwrap();
        assert_eq!(handle.metadata["effort"], "max");
        for level in ["max", "auto", "unsupported"] {
            handle.metadata.insert("effort".into(), level.into());
            let mut lane = AgentBackend::new(backend, None, None, Some(handle.clone()));
            lane.registry = Some(registry.clone());
            lane.accounts_override = Some(accounts.clone());
            let mut lane = lane.with_account(Some("codex".into()), None, BTreeMap::new());
            lane.restore_model("/bot");
            let expected = if level == "max" { "max" } else { "auto" };
            assert_eq!(
                lane.build_spec("home", "/bot").model.as_deref(),
                Some("gpt-6.3-astra")
            );
            assert_eq!(lane.thinking_configured.as_deref(), Some(expected));
            let mut input = TurnInput::text("hello");
            input.turn_id = Some("turn".into());
            lane.choose_turn_options(&json!({}), &mut input);
            assert_eq!(input.model_override.as_deref(), Some("gpt-6.3-astra"));
            assert_eq!(input.speed, Some(SpeedMode::Ultrafast));
            if expected == "auto" {
                assert!(input.auto_levels.contains(input.effort.as_ref().unwrap()));
            } else {
                assert_eq!(input.effort.as_deref(), Some(level));
                assert!(input.auto_levels.is_empty());
            }
        }
    }

    #[test]
    fn antigravity_home_wakes_on_its_last_model_without_a_catalog() {
        use crate::agent::backends::direct_api::{ConversationMessage, ReplyMeta};
        use crate::agent::journal::JournalSnapshot;
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(AdapterRegistry::with_local_tools_in(
            dir.path().join("agent-journals"),
        ));
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut handle = ResumeHandle::new(backend, "home");
        handle.set_account_id("agy");
        let mut snapshot = JournalSnapshot::empty(handle.journal_id().unwrap());
        snapshot.backend = Some(backend);
        snapshot.model = Some("original".into());
        snapshot.metadata.insert("accountId".into(), "agy".into());
        let mut answer = ConversationMessage::assistant("hi");
        answer.reply = Some(Box::new(ReplyMeta {
            model: Some("gemini-4-neon".into()),
            ..Default::default()
        }));
        snapshot.messages.push(answer);
        registry
            .journal_store()
            .unwrap()
            .save_snapshot_atomic(&snapshot)
            .unwrap();
        for saved in [
            None,
            Some("@default"),
            Some("@DEFAULT"),
            Some("default"),
            Some("기본값"),
            Some("Default Model"),
            Some("my-new-pick"),
        ] {
            let mut lane = AgentBackend::new(
                backend,
                saved.map(str::to_owned),
                None,
                Some(handle.clone()),
            );
            lane.registry = Some(registry.clone());
            lane.accounts_override = Some(crate::accounts::registry_for_dir(dir.path()));
            let mut lane = lane.with_account(Some("agy".into()), None, BTreeMap::new());
            let expected = saved
                .filter(|s| *s == "my-new-pick")
                .unwrap_or("gemini-4-neon");
            for _ in 0..2 {
                lane.restore_model("/bot");
                let mut input = TurnInput::text("hello");
                input.turn_id = Some("turn".into());
                lane.choose_turn_options(&json!({"model":"@default"}), &mut input);
                assert_eq!(input.model_override.as_deref(), Some(expected));
                assert_eq!(
                    lane.build_spec("tab", "/bot").model.as_deref(),
                    Some(expected)
                );
                assert_eq!(lane.structured_model_info().unwrap()["id"], expected);
                assert_eq!(lane.transcript.model.as_deref(), Some(expected));
            }
        }
    }

    /// A chat, role or tab selection saved on an Antigravity effort row (`gemini-4-neon-high`) from a catalog stored
    /// before the collapse opens on the family with that effort, and the family's whole ladder is offered.
    #[test]
    fn a_saved_effort_row_id_opens_as_its_family_with_that_effort() {
        let profile = tempfile::tempdir().unwrap();
        let registry = Arc::new(crate::accounts::AccountRegistry::new(profile.path()));
        std::fs::create_dir_all(profile.path().join("accounts/antigravity/fixture")).unwrap();
        let row = |id: &str, name: &str, level: &str| json!({"id": id, "name": name, "provider": "google", "reasoning": true, "reasoningEfforts": [level]});
        std::fs::write(
            registry.accounts_file(),
            json!({"version": 2, "revision": 0, "accounts": [{
                "id": "agy", "kind": "provider_cli",
                "backend": {"kind": "provider_cli", "provider": "antigravity"},
                "label": "Antigravity", "enabled": true,
                "storageSpec": {"kind": "managed_cli_home", "isolated": true, "relative_dir": "antigravity/fixture",
                    "env_var": "ANTIGRAVITY_GEMINI_DIR", "secret_ref": "antigravity"},
                "status": {"state": "ready"}, "createdAtMs": 1, "updatedAtMs": 1,
                "cachedModels": [
                    row("gemini-4-neon-high", "Gemini 4 Neon (High)", "high"),
                    row("gemini-4-neon-xhigh", "Gemini 4 Neon (XHigh)", "xhigh"),
                    row("gemini-4-neon-medium", "Gemini 4 Neon (Medium)", "medium"),
                    row("gemini-4-neon-low", "Gemini 4 Neon (Low)", "low"),
                ],
            }]})
            .to_string(),
        )
        .unwrap();
        let mut agent = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
            Some("gemini-4-neon-low".to_owned()),
            None,
            None,
        );
        agent.accounts_override = Some(Arc::clone(&registry));
        let mut agent = agent.with_account(Some("agy".to_owned()), None, BTreeMap::new());
        assert_eq!(agent.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(agent.thinking_configured.as_deref(), Some("low"));
        assert_eq!(agent.effort_levels(), ["low", "medium", "high", "xhigh"]);
        agent.set_effort(Some("auto".into()));
        agent.model = Some("gemini-4-neon-high".into());
        agent.clamp_model_options();
        assert_eq!(agent.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(agent.thinking_configured.as_deref(), Some("high"));
        let stored = registry.get_account("agy").unwrap().cached_models;
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].name, "Gemini 4 Neon");
    }

    /// A chat or role saved on Claude Code's `default` alias, from before the catalog folded that row into the
    /// model it names, still finds that row (`aliases`) when it is not the first listed: its effort and Fast survive.
    #[test]
    fn a_saved_claude_default_alias_keeps_its_effort_and_fast() {
        let profile = tempfile::tempdir().unwrap();
        let registry = registry_with_models(
            profile.path(),
            "claude",
            "claude_code",
            json!([
                {"id": "sonnet", "name": "Sonnet 5.5", "provider": "anthropic", "reasoningEfforts": ["low", "high"]},
                {"id": "opus", "name": "Opus 5.5", "provider": "anthropic", "aliases": ["default"],
                    "reasoningEfforts": ["low", "high", "max"], "serviceTiers": ["fast"]},
            ]),
        );
        let mut agent = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            Some("default".to_owned()),
            None,
            None,
        );
        agent.accounts_override = Some(Arc::clone(&registry));
        let agent = agent
            .with_account(Some("claude".to_owned()), None, BTreeMap::new())
            .with_effort("max".to_owned())
            .with_speed(SpeedMode::Fast);
        assert_eq!(agent.model.as_deref(), Some("opus"));
        assert_eq!(agent.structured_model_info().unwrap()["id"], "opus");
        assert_eq!(
            agent.structured_model_info_for(Some("claude"), agent.backend, "default", None)["id"],
            "opus"
        );
        assert_eq!(agent.effort_levels(), ["low", "high", "max"]);
        assert_eq!(agent.thinking_configured.as_deref(), Some("max"));
        assert_eq!(agent.speed, SpeedMode::Fast);
        assert_eq!(
            registry.get_account("claude").unwrap().cached_models.len(),
            2
        );
    }

    /// A profile whose one enabled account of `provider` (`antigravity`, `codex`) lists `models`.
    fn registry_with_models(
        profile: &std::path::Path,
        id: &str,
        provider: &str,
        models: Value,
    ) -> Arc<crate::accounts::AccountRegistry> {
        let registry = Arc::new(crate::accounts::AccountRegistry::new(profile));
        std::fs::create_dir_all(profile.join(format!("accounts/{provider}/fixture"))).unwrap();
        std::fs::write(
            registry.accounts_file(),
            json!({"version": 2, "revision": 0, "accounts": [{
                "id": id, "kind": "provider_cli",
                "backend": {"kind": "provider_cli", "provider": provider},
                "label": provider, "enabled": true,
                "storageSpec": {"kind": "managed_cli_home", "isolated": true, "relative_dir": format!("{provider}/fixture"),
                    "env_var": "MOMO_FIXTURE_HOME", "secret_ref": provider},
                "status": {"state": "ready"}, "createdAtMs": 1, "updatedAtMs": 1,
                "cachedModels": models,
            }]})
            .to_string(),
        )
        .unwrap();
        registry
    }

    #[tokio::test]
    async fn tool_role_filters_the_real_desktop_catalog_including_learning_tools() {
        use crate::agent::backends::direct_api::{build_http_request, test_support::*};
        use crate::agent::{
            DirectApiAdapter, ToolExecutionResult, ToolExecutor, ToolInvocation, ToolSchema,
            builtin_tool_schemas, effort::Role,
        };
        struct Desktop;
        impl ToolExecutor for Desktop {
            fn list_tools(&self) -> Vec<ToolSchema> {
                let mut tools: Vec<ToolSchema> =
                    serde_json::from_value(crate::agentctl::service::desktop::host_tools(true))
                        .unwrap();
                tools.extend(builtin_tool_schemas(true));
                tools.push(a2ui::a2ui_tool_schema());
                tools
            }
            fn execute(
                &self,
                call: ToolInvocation,
            ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
                assert!(matches!(
                    call.name.as_str(),
                    "momo_session_open" | "momo_sessions"
                ));
                Box::pin(async move {
                    Ok(ToolExecutionResult {
                        output: if call.name == "momo_sessions" {
                            "[]"
                        } else {
                            "worker opened"
                        }
                        .into(),
                        is_error: false,
                    })
                })
            }
        }
        let provider = DirectApiProvider::Anthropic;
        let mut lane = AgentBackend::new(BackendId::DirectApi(provider), None, None, None);
        let mut spec = SessionSpec::new("roles", ".");
        spec.approval_mode = ApprovalMode::AutoApprove;
        let all = build_http_request(
            provider,
            &spec,
            &[],
            &Desktop.list_tools(),
            Some("test"),
            None,
        )
        .unwrap();
        let bytes = all.body["tools"].to_string().len();
        let mut input = TurnInput::text("check active sessions");
        for (route, expected, required, omitted) in [
            (
                None,
                Role::Chat,
                &["momo_ui", "momo_session_open", "edit_file"][..],
                "momo_report",
            ),
            (
                Some("defaultCoordinator"),
                Role::Coordinator,
                &[
                    "momo_ptc",
                    "momo_item",
                    "momo_session_open",
                    "momo_ui",
                    "momo_memory",
                    "momo_skill",
                ],
                "apply_patch",
            ),
            (
                Some("worker"),
                Role::Worker,
                &["edit_file", "apply_patch", "run_command", "momo_report"],
                "momo_ui",
            ),
            (
                Some("fastHelper"),
                Role::FastHelper,
                &["momo_recall", "momo_report"],
                "run_command",
            ),
            (
                Some("review"),
                Role::Review,
                &["momo_compare", "run_command", "momo_report"],
                "write_file",
            ),
            (
                Some("image"),
                Role::Chat,
                &["momo_generate_image"],
                "momo_generate_sound",
            ),
        ] {
            lane.judge.role = route.map(str::to_owned);
            lane.choose_turn_options(&Value::Null, &mut input);
            assert_eq!(input.tool_role, expected);
            assert_eq!(input.image_session, route == Some("image"));
            assert!(json!(input).get("imageSession").is_none());
            let mut rounds = vec![scripted_round(&[])];
            if matches!(expected, Role::Chat | Role::Coordinator) {
                rounds.insert(0, scripted_round(&[("list", "momo_sessions", "{}")]));
            }
            if expected == Role::Coordinator {
                rounds.insert(1, scripted_round(&[("open", "momo_session_open", "{}")]));
            }
            let stream = Arc::new(ScriptedSseTransport::new(rounds));
            let adapter = DirectApiAdapter::new(provider, Arc::new(Desktop))
                .with_api_key("test")
                .with_transport(stream.clone());
            let mut session = adapter.start(spec.clone()).await.unwrap();
            adapter.send_turn(&session, input.clone()).await.unwrap();
            finished_turn(session.events_mut().unwrap()).await;
            let requests = stream.captured();
            let tools = &requests[0].body["tools"];
            let has = |name: &str| tools.as_array().unwrap().iter().any(|t| t["name"] == name);
            for name in ["read_file", "glob", "grep", "load_tools"]
                .iter()
                .chain(required)
            {
                assert!(has(name), "{expected:?} missing {name}");
            }
            assert!(!has(omitted) && !has("momo_schedule"));
            assert_eq!(has("momo_skill"), expected == Role::Coordinator);
            assert_eq!(has("momo_generate_image"), input.image_session);
            assert!(!has("momo_generate_sound"));
            let deferred = &tools.as_array().unwrap().last().unwrap()["input_schema"]["properties"]
                ["names"]["items"]["enum"];
            for name in ["momo_generate_image", "momo_generate_sound", "momo_skill"] {
                assert_eq!(
                    deferred.as_array().unwrap().contains(&json!(name)),
                    !has(name)
                );
            }
            if matches!(expected, Role::Chat | Role::Coordinator) {
                assert_eq!(
                    &requests[1].body["tools"], tools,
                    "listing must not start delegation"
                );
            }
            if expected == Role::Coordinator {
                assert!(!has("momo_merge"));
                assert!(
                    requests[2].body["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|t| t["name"] == "momo_merge")
                );
            }
            let sent = tools.to_string().len();
            eprintln!("{expected:?}: {sent}/{bytes} bytes");
            assert!(sent * 10 < bytes * 9, "{expected:?}: {sent}/{bytes} bytes");
        }
        lane.judge.role = None;
        lane.mark_worker("/repo");
        lane.choose_turn_options(&Value::Null, &mut input);
        assert_eq!(input.tool_role, Role::Worker);
        assert!(!input.image_session);
    }

    /// A Worker/Review role saved as a family model with its own effort (`AccountModelRef.effort`, sent as
    /// `sidecar.open {effort}`) opens the lane at that effort and its turns run `agy --effort xhigh`; a role still
    /// saved on an effort row (`gemini-4-neon-high`) with no effort keeps the level its id named.
    #[test]
    fn a_role_effort_opens_the_lane_at_that_effort_and_reaches_agy() {
        let profile = tempfile::tempdir().unwrap();
        let registry = registry_with_models(
            profile.path(),
            "agy",
            "antigravity",
            json!([{"id": "gemini-4-neon", "name": "Gemini 4 Neon", "provider": "google", "reasoning": true,
                "reasoningEfforts": ["low", "medium", "high", "xhigh"]}]),
        );
        let open = |model: &str, effort: Option<&str>| {
            let mut agent = AgentBackend::new(
                BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
                Some(model.to_owned()),
                None,
                None,
            );
            agent.accounts_override = Some(Arc::clone(&registry));
            let agent = agent.with_account(Some("agy".to_owned()), None, BTreeMap::new());
            match effort {
                Some(level) => agent.with_effort(level.to_owned()),
                None => agent,
            }
        };
        let argv = |agent: &AgentBackend| {
            let mut turn = TurnInput::text("hi");
            turn.effort.clone_from(&agent.thinking_level);
            crate::agent::backends::build_antigravity_command(
                PathBuf::from("/usr/local/bin/agy"),
                &agent.build_spec("tab-role", "/repo"),
                Some(&turn),
                None,
                false,
            )
            .args
        };

        let role = open("gemini-4-neon", Some("xhigh"));
        assert_eq!(role.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(role.thinking_configured.as_deref(), Some("xhigh"));
        let args = argv(&role);
        let at = args.iter().position(|a| a == "--effort").unwrap();
        assert_eq!(
            args[at..at + 4],
            ["--effort", "xhigh", "--model", "gemini-4-neon"]
        );

        let legacy = open("gemini-4-neon-high", None);
        assert_eq!(legacy.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(legacy.thinking_configured.as_deref(), Some("high"));
        let args = argv(&legacy);
        let at = args.iter().position(|a| a == "--effort").unwrap();
        assert_eq!(
            args[at..at + 4],
            ["--effort", "high", "--model", "gemini-4-neon"]
        );

        // The role's own effort wins over the level a legacy id named; one the model lacks leaves the CLI default.
        assert_eq!(
            open("gemini-4-neon-high", Some("low"))
                .thinking_configured
                .as_deref(),
            Some("low")
        );
        let unoffered = open("gemini-4-neon", Some("ultra"));
        assert_eq!(unoffered.thinking_configured.as_deref(), Some("auto"));
        assert!(!argv(&unoffered).iter().any(|a| a == "--effort"));
    }

    /// Codex's `model/list` reports `low … xhigh, max, ultra` for `gpt-6.2-sol`: the lane offers all six and keeps
    /// `xhigh`, `max` and `ultra` apart, each the exact level the picker sent.
    #[test]
    fn codex_xhigh_max_and_ultra_are_three_levels_the_lane_keeps_apart() {
        let profile = tempfile::tempdir().unwrap();
        let ladder = ["low", "medium", "high", "xhigh", "max", "ultra"];
        let registry = registry_with_models(
            profile.path(),
            "codex",
            "codex",
            json!([{"id": "gpt-6.2-sol", "name": "GPT-6.2 Sol", "provider": "openai", "reasoning": true,
                "reasoningEfforts": ladder}]),
        );
        let mut agent = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
            Some("gpt-6.2-sol".to_owned()),
            None,
            None,
        );
        agent.accounts_override = Some(Arc::clone(&registry));
        let mut agent = agent.with_account(Some("codex".to_owned()), None, BTreeMap::new());
        assert_eq!(agent.effort_levels(), ladder);
        let (inbox, _rx) = mpsc::unbounded_channel();
        for (seq, level) in (1..).zip(["xhigh", "max", "ultra"]) {
            let mut no_reply = None;
            let raw =
                json!({"type": "set_thinking_level", "id": format!("t-{seq}"), "level": level})
                    .to_string();
            let Ok(DispatchOutcome::Immediate(answer)) = agent.dispatch_command(
                &raw,
                "tab-codex",
                "/repo",
                seq,
                1,
                1000,
                inbox.clone(),
                &mut no_reply,
            ) else {
                panic!("set_thinking_level {level} was not answered");
            };
            assert_eq!(answer["data"]["thinkingLevel"], level);
            assert_eq!(agent.thinking_configured.as_deref(), Some(level));
        }
    }

    #[test]
    fn routing_only_adjusts_auto_and_preserves_the_model_and_tool_role() {
        use crate::agent::effort::Role;
        let dir = tempfile::tempdir().unwrap();
        let registry = registry_with_models(
            dir.path(),
            "fixture",
            "codex",
            json!([{"id":"chosen","name":"Chosen","provider":"openai",
                "reasoningEfforts":["low","medium","high","xhigh","max","ultra"]}]),
        );
        let mut agent = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
            Some("chosen".into()),
            None,
            None,
        );
        agent.accounts_override = Some(registry);
        let mut agent = agent.with_account(Some("fixture".into()), None, BTreeMap::new());
        agent.mark_worker("/repo");
        for (role, tools, prompt, expected) in [
            ("design", Role::Worker, "evaluate this layout", "high"),
            ("worker", Role::Worker, "check the result", "low"),
            (
                "fastHelper",
                Role::FastHelper,
                "debug the deadlock",
                "xhigh",
            ),
            ("review", Role::Review, "check this", "high"),
        ] {
            agent.judge.role = Some(role.into());
            for level in ["auto", "low", "xhigh", "max", "ultra"] {
                agent.set_effort(Some(level.into()));
                let mut input = TurnInput::text(prompt);
                agent.choose_turn_options(&Value::Null, &mut input);
                assert_eq!(input.model_override.as_deref(), Some("chosen"));
                assert_eq!(input.tool_role, tools);
                assert_eq!(agent.thinking_configured.as_deref(), Some(level));
                assert_eq!(input.auto_levels.is_empty(), level != "auto");
                assert_eq!(
                    input.effort.as_deref(),
                    Some(if level == "auto" { expected } else { level })
                );
            }
        }
    }

    #[test]
    fn thinking_selection_survives_restore_and_clamps_when_switching_models() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry_with_models(
            dir.path(),
            "codex",
            "codex",
            json!([
                {"id":"multi","name":"A","provider":"openai","reasoningEfforts":["low","high"]},
                {"id":"other","name":"B","provider":"openai","reasoningEfforts":["minimal","medium"]},
                {"id":"single","name":"C","provider":"openai","reasoningEfforts":["high"]},
                {"id":"empty","name":"D","provider":"openai","reasoning":true}
            ]),
        );
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        for saved in [None, Some("auto"), Some("high")] {
            let mut handle = ResumeHandle::new(backend, "chat");
            if let Some(level) = saved {
                handle.metadata.insert("effort".into(), level.into());
            }
            let mut agent = AgentBackend::new(backend, Some("multi".into()), None, Some(handle));
            agent.accounts_override = Some(registry.clone());
            let mut agent = agent.with_account(Some("codex".into()), None, BTreeMap::new());
            assert_eq!(agent.thinking_configured.as_deref(), saved.or(Some("auto")));
            assert_eq!(
                agent.thinking_level.as_deref(),
                saved.filter(|s| *s != "auto")
            );
            let (inbox, _rx) = mpsc::unbounded_channel();
            let select = |a: &mut AgentBackend| {
                a.dispatch_command(
                    r#"{"type":"set_thinking_level","level":"auto"}"#,
                    "t",
                    "/",
                    1,
                    1,
                    1,
                    inbox.clone(),
                    &mut None,
                )
            };
            assert!(select(&mut agent).is_ok());
            assert_eq!(
                agent
                    .adopt_handle(ResumeHandle::new(backend, "resumed"))
                    .metadata["effort"],
                "auto"
            );
            agent.thinking_level = Some("high".into());
            agent.model = Some("other".into());
            agent.clamp_model_options();
            assert_eq!(agent.thinking_configured.as_deref(), Some("auto"));
            assert_eq!(agent.thinking_level, None);
            for model in ["single", "empty"] {
                agent.model = Some(model.into());
                agent.clamp_model_options();
                assert_eq!(agent.thinking_configured, None);
                assert_eq!(&*select(&mut agent).unwrap_err().code, "unsupported_level");
            }
        }
    }

    // All test adapters acknowledge interrupts. Only the default stop marks the session stopped.
    macro_rules! test_lifecycle {
        (interrupt_only) => {
            fn interrupt<'a>(
                &'a self,
                _session: &'a AgentSession,
            ) -> BoxFuture<'a, Result<(), AgentError>> {
                Box::pin(async { Ok(()) })
            }
        };
        () => {
            test_lifecycle!(interrupt_only);

            fn stop<'a>(
                &'a self,
                session: &'a mut AgentSession,
            ) -> BoxFuture<'a, Result<(), AgentError>> {
                Box::pin(async move {
                    session.set_state(SessionLifecycleState::Stopped);
                    Ok(())
                })
            }
        };
    }

    /// No event producer survives startup. Adapters that emit events own their senders instead.
    fn quiet_session(adapter: &dyn AgentAdapter, session_id: String) -> AgentSession {
        let (_tx, rx) = mpsc::channel(8);
        AgentSession::new(session_id, adapter.id(), adapter.capabilities(), rx)
    }

    fn active_agent(adapter: Arc<dyn AgentAdapter>, session: AgentSession) -> ActiveAgent {
        ActiveAgent {
            session_id: String::new(),
            capabilities: adapter.capabilities(),
            adapter,
            session: Arc::new(AsyncMutex::new(session)),
            pid: None,
            streaming: Arc::new(AtomicBool::new(false)),
        }
    }

    async fn test_backend(adapter: Arc<dyn AgentAdapter>, tab: &str) -> AgentBackend {
        let session = adapter.start(SessionSpec::new(tab, "/repo")).await.unwrap();
        let mut backend =
            AgentBackend::new(adapter.id(), None, None, session.resume_handle().cloned());
        backend.active = Some(active_agent(adapter, session));
        backend
    }

    /// Leave the event stream and the decision to copy the resume handle with the caller.
    async fn spawn_test_lane(
        backend: &mut AgentBackend,
        tab: &str,
    ) -> (
        mpsc::UnboundedSender<super::super::lane::Msg>,
        mpsc::UnboundedReceiver<super::super::lane::Msg>,
        StartedAgent,
    ) {
        let (inbox, mut rx) = mpsc::unbounded_channel();
        backend.spawn_start(tab.into(), "/repo".into(), 1, inbox.clone());
        let super::super::lane::Msg::AgentStarted {
            generation, result, ..
        } = rx.recv().await.expect("AgentStarted arrives")
        else {
            panic!("expected AgentStarted");
        };
        assert_eq!(generation, 1);
        let started = result.expect("start succeeds");
        backend.start_in_flight = false;
        (inbox, rx, started)
    }

    /// Direct API tests that inspect calls or inject failures without sending events.
    enum DirectProbe {
        MissingCredentials,
        CheckpointFailure,
        SteerFailure {
            error: AgentError,
            send_turn_calls: Arc<AtomicUsize>,
        },
        Speed(Arc<StdMutex<Vec<Option<SpeedMode>>>>),
        Model(Arc<StdMutex<Vec<Option<String>>>>),
    }

    impl AgentAdapter for DirectProbe {
        fn id(&self) -> BackendId {
            BackendId::DirectApi(DirectApiProvider::Anthropic)
        }

        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::direct_api()
        }

        fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
            Box::pin(async {
                match self {
                    Self::MissingCredentials => {
                        InstalledBackend::missing(self.id(), "ANTHROPIC_API_KEY not set")
                    }
                    _ => InstalledBackend::available(
                        self.id(),
                        DiscoverySource::EnvironmentCredentials,
                    ),
                }
            })
        }

        fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            Box::pin(async move {
                let session = quiet_session(self, spec.session_id);
                let native_id = match self {
                    Self::Speed(_) => "direct:speed-1",
                    Self::Model(_) => "direct:cap-1",
                    Self::CheckpointFailure => "direct:keep-me",
                    Self::MissingCredentials | Self::SteerFailure { .. } => return Ok(session),
                };
                Ok(session.with_resume_handle(ResumeHandle::new(self.id(), native_id)))
            })
        }

        fn send_turn<'a>(
            &'a self,
            _session: &'a AgentSession,
            input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async move {
                match self {
                    Self::MissingCredentials => {
                        return Err(AgentError::NotInstalled {
                            backend: self.id(),
                            detail: "missing credentials: set ANTHROPIC_API_KEY".to_owned(),
                        });
                    }
                    Self::CheckpointFailure => {}
                    Self::SteerFailure {
                        send_turn_calls, ..
                    } => {
                        send_turn_calls.fetch_add(1, Ordering::Relaxed);
                    }
                    Self::Speed(seen) => seen.lock().unwrap().push(input.speed),
                    Self::Model(seen) => seen.lock().unwrap().push(input.model_override),
                }
                Ok(())
            })
        }

        fn steer<'a>(
            &'a self,
            session: &'a AgentSession,
            input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            match self {
                Self::Model(_) => self.send_turn(session, input),
                Self::Speed(_) => Box::pin(async { Ok(()) }),
                Self::SteerFailure { error, .. } => Box::pin(async move { Err(error.clone()) }),
                _ => Box::pin(async {
                    Err(AgentError::UnsupportedCapability {
                        backend: self.id(),
                        capability: "mid_turn_steer".to_owned(),
                    })
                }),
            }
        }

        fn hibernate<'a>(
            &'a self,
            _session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
            Box::pin(async {
                Err(match self {
                    Self::CheckpointFailure => AgentError::Transport {
                        message: "disk full while writing checkpoint".to_owned(),
                    },
                    _ => AgentError::UnsupportedCapability {
                        backend: self.id(),
                        capability: "idle_hibernation".to_owned(),
                    },
                })
            })
        }

        test_lifecycle!();
    }

    struct MockDirectAdapter {
        provider: DirectApiProvider,
        journal: Option<Arc<StdMutex<crate::agent::journal::CliTranscriptJournal>>>,
        turns: Arc<StdMutex<Vec<String>>>,
        /// Each turn's instruction channel (`TurnInput.system_prompt`).
        systems: Arc<StdMutex<Vec<Option<String>>>>,
        /// Each turn's host-issued scope (`TurnInput.permission_scope`).
        scopes: Arc<StdMutex<Vec<Option<crate::agent::TurnPermissionScope>>>>,
        resumed_ids: Arc<StdMutex<Vec<String>>>,
        proofs: StdMutex<Vec<String>>,
        emit_tx: Arc<StdMutex<Option<mpsc::Sender<AgentEvent>>>>,
    }

    impl MockDirectAdapter {
        fn new(provider: DirectApiProvider) -> Self {
            Self {
                provider,
                journal: None,
                turns: Arc::new(StdMutex::new(Vec::new())),
                systems: Arc::new(StdMutex::new(Vec::new())),
                scopes: Arc::new(StdMutex::new(Vec::new())),
                resumed_ids: Arc::new(StdMutex::new(Vec::new())),
                proofs: StdMutex::default(),
                emit_tx: Arc::new(StdMutex::new(None)),
            }
        }
    }

    impl AgentAdapter for MockDirectAdapter {
        fn record_a2ui(
            &self,
            _session: &AgentSession,
            turn_gen: u64,
            events: &[AgentEvent],
        ) -> Result<(), AgentError> {
            let mut journal = self.journal.as_ref().unwrap().lock().unwrap();
            for event in events {
                journal.observe_event(event, Some(turn_gen))?;
            }
            Ok(())
        }

        fn id(&self) -> BackendId {
            BackendId::DirectApi(self.provider)
        }

        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::direct_api()
        }

        fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
            Box::pin(async {
                InstalledBackend::available(self.id(), DiscoverySource::EnvironmentCredentials)
            })
        }

        fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            let id = self.id();
            if let Some(p) = spec.env.get(crate::control::session::ENV) {
                self.proofs.lock().unwrap().push(p.clone());
            }
            let caps = self.capabilities();
            let emit_tx = Arc::clone(&self.emit_tx);
            Box::pin(async move {
                let (tx, rx) = mpsc::channel(16);
                *emit_tx.lock().unwrap() = Some(tx);
                Ok(AgentSession::new(spec.session_id, id, caps, rx)
                    .with_resume_handle(ResumeHandle::new(id, "direct:mock-1")))
            })
        }

        fn send_turn<'a>(
            &'a self,
            _session: &'a AgentSession,
            input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            let id = self.id();
            let turns = Arc::clone(&self.turns);
            let systems = Arc::clone(&self.systems);
            let scopes = Arc::clone(&self.scopes);
            let emit_tx = Arc::clone(&self.emit_tx);
            Box::pin(async move {
                turns.lock().unwrap().push(input.prompt.clone());
                systems.lock().unwrap().push(input.system_prompt.clone());
                scopes.lock().unwrap().push(input.permission_scope);
                let tx = emit_tx.lock().unwrap().clone();
                if let Some(tx) = tx {
                    let handle = ResumeHandle::new(id, "direct:mock-1");
                    let _ = tx
                        .send(AgentEvent::TurnStarted {
                            turn_id: Some("t-1".into()),
                            model: Some("claude-sonnet".into()),
                            resume_handle: Some(Box::new(handle.clone())),
                        })
                        .await;
                    let _ = tx
                        .send(AgentEvent::TextDelta {
                            text: format!("echo: {}", input.prompt),
                            block_index: Some(0),
                        })
                        .await;
                    let _ = tx
                        .send(AgentEvent::TurnFinished {
                            turn_id: Some("t-1".into()),
                            reason: TurnFinishReason::Completed,
                            resume_handle: Some(Box::new(handle)),
                        })
                        .await;
                }
                Ok(())
            })
        }

        test_lifecycle!();

        fn hibernate<'a>(
            &'a self,
            session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
            let id = self.id();
            Box::pin(async move {
                let handle = session
                    .resume_handle()
                    .cloned()
                    .unwrap_or_else(|| ResumeHandle::new(id, "direct:mock-1"));
                session.set_state(SessionLifecycleState::Hibernated);
                Ok(handle)
            })
        }

        fn resume(
            &self,
            handle: ResumeHandle,
            spec: SessionSpec,
        ) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            let id = self.id();
            if let Some(p) = spec.env.get(crate::control::session::ENV) {
                self.proofs.lock().unwrap().push(p.clone());
            }
            let caps = self.capabilities();
            let resumed = Arc::clone(&self.resumed_ids);
            let emit_tx = Arc::clone(&self.emit_tx);
            Box::pin(async move {
                resumed.lock().unwrap().push(handle.native_id.clone());
                let (tx, rx) = mpsc::channel(16);
                *emit_tx.lock().unwrap() = Some(tx);
                Ok(AgentSession::new(spec.session_id, id, caps, rx).with_resume_handle(handle))
            })
        }
    }

    #[tokio::test]
    async fn codex_get_git_status_reads_clean_and_dirty_worktree_without_omp() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let checkout = dir.path().join("worktree");
        let cwd = checkout.to_str().unwrap();
        crate::git::repo_at(&repo);
        crate::git::sh(&repo, &["worktree", "add", "-qb", "task", cwd, "main"]);
        crate::git::sh(&checkout, &["branch", "--set-upstream-to=main"]);
        let mut lane = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
            None,
            None,
            None,
        );
        for dirty in [false, true] {
            if dirty {
                crate::git::sh(&checkout, &["commit", "--allow-empty", "-qm", "ahead"]);
                std::fs::write(checkout.join("README.md"), "staged").unwrap();
                crate::git::sh(&checkout, &["add", "README.md"]);
                std::fs::write(checkout.join("README.md"), "changed again").unwrap();
                std::fs::write(checkout.join("untracked"), "new").unwrap();
            }
            let (inbox, mut events) = mpsc::unbounded_channel();
            let outcome = lane
                .dispatch_command(
                    r#"{"type":"get_git_status","id":"s"}"#,
                    "codex",
                    cwd,
                    1,
                    1,
                    0,
                    inbox,
                    &mut None,
                )
                .unwrap();
            assert!(matches!(outcome, DispatchOutcome::Deferred));
            let Some(super::super::lane::Msg::AgentCommandDone { result, .. }) =
                events.recv().await
            else {
                panic!("missing status");
            };
            let count = u8::from(dirty);
            assert_eq!(
                result.unwrap(),
                json!({"id":"s","command":"get_git_status","type":"response","success":true,
                "data":{"isRepo":true,"branch":"task","ahead":count,"staged":count,"unstaged":count,"untracked":count}})
            );
        }
    }

    /// The renderer's `RpcSessionState` (src/shared/rpc-types.ts) requires these on every snapshot; one missing
    /// (`todoPhases`) threw in `applySessionState` and skipped the tab's ready sync (streaming, approval, queue).
    #[test]
    fn cli_lane_get_state_carries_every_field_the_renderer_requires() {
        use crate::agent::ProviderCliKind;
        for cli in [
            ProviderCliKind::ClaudeCode,
            ProviderCliKind::Codex,
            ProviderCliKind::Antigravity,
        ] {
            let mut backend = AgentBackend::new(BackendId::ProviderCli(cli), None, None, None);
            backend
                .transcript
                .record_user_message("tab-cli", "first", &[], None, 1);
            let (inbox, _rx) = mpsc::unbounded_channel();
            let mut no_reply = None;
            let Ok(DispatchOutcome::Immediate(state)) = backend.dispatch_command(
                r#"{"type":"get_state","id":"s-1"}"#,
                "tab-cli",
                "/repo",
                1,
                1,
                1_700_000_000_000,
                inbox,
                &mut no_reply,
            ) else {
                panic!("expected an immediate get_state for {cli}");
            };
            assert_eq!(state["success"], true);
            let data = &state["data"];
            assert_eq!(data["todoPhases"], json!([]), "{cli}");
            assert_eq!(data["sessionId"], "tab-cli");
            assert_eq!(data["cwd"], "/repo");
            assert_eq!(data["isStreaming"], false);
            assert_eq!(data["isCompacting"], false);
            assert_eq!(data["steeringMode"], "one-at-a-time");
            assert_eq!(data["followUpMode"], "one-at-a-time");
            assert_eq!(data["interruptMode"], "immediate");
            assert!(data["tokensPerSecond"].is_null());
            assert_eq!(data["autoCompactionEnabled"], false);
            assert_eq!(data["autoRetryEnabled"], false);
            assert_eq!(data["messageCount"], 1);
            assert_eq!(data["queuedMessageCount"], 0);
            assert_eq!(data["agentsPaused"], false);
            assert!(data["fastModeEnabled"].is_boolean());
            assert!(data["fastModeActive"].is_boolean());
            assert!(data["fastModeSupported"].is_boolean());
            assert!(data["ultrafastSupported"].is_boolean());
            assert!(data["ultrafastEnabled"].is_boolean());
            assert!(data["availableThinkingLevels"].is_array());
            // A new tab has no effort set: the keys are absent (`undefined`), never `null`.
            assert_eq!(data.get("thinkingLevel"), None, "{cli}");
            assert_eq!(data.get("thinkingConfigured"), None, "{cli}");

            // Once set, both carry the level as a string.
            let level = "high";
            backend.set_effort(Some(level.to_owned()));
            let (inbox, _rx) = mpsc::unbounded_channel();
            let Ok(DispatchOutcome::Immediate(state)) = backend.dispatch_command(
                r#"{"type":"get_state","id":"s-2"}"#,
                "tab-cli",
                "/repo",
                2,
                1,
                1_700_000_000_000,
                inbox,
                &mut no_reply,
            ) else {
                panic!("expected an immediate get_state for {cli}");
            };
            assert_eq!(state["data"]["thinkingLevel"], json!(level), "{cli}");
            assert_eq!(state["data"]["thinkingConfigured"], json!(level), "{cli}");
        }
    }

    #[tokio::test]
    async fn codex_pid_follows_the_live_lease_after_reconnection() {
        let adapter = Arc::new(crate::agent::backends::CodexCliAdapter::new());
        let lane = "codex-pid-after-reconnect";
        let session = quiet_session(adapter.as_ref(), lane.into());
        let mut backend = AgentBackend::new(adapter.id(), None, None, None);
        backend.active = Some(ActiveAgent {
            session_id: lane.into(),
            pid: Some(700001),
            ..active_agent(adapter, session)
        });
        let first = crate::procs::live_cli::register(lane, Some(700001));
        assert_eq!(backend.pid(), Some(700001));
        drop(first);
        assert_eq!(backend.pid(), None);
        let _replacement = crate::procs::live_cli::register(lane, Some(700002));
        assert_eq!(backend.pid(), Some(700002));
    }

    #[tokio::test]
    async fn a_revoked_adapter_resumes_the_same_chat_with_a_fresh_lease_before_the_next_prompt() {
        use super::super::lane::Msg;
        use crate::control::session::Lease;
        let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let mut registry = AdapterRegistry::new();
        registry.register(adapter.clone());
        let mut backend = AgentBackend::new(adapter.id(), None, None, None).with_account(
            Some("test".into()),
            None,
            BTreeMap::new(),
        );
        backend.registry = Some(Arc::new(registry));
        backend
            .control_env
            .insert("MOMO_CLI_COMMAND".into(), "momo".into());
        let (inbox, mut rx, started) = spawn_test_lane(&mut backend, "healing").await;
        backend.resume_handle = started.session.resume_handle().cloned();
        backend.active = Some(ActiveAgent {
            session_id: started.session.id().into(),
            ..active_agent(started.adapter, started.session)
        });
        let first = adapter.proofs.lock().unwrap()[0].clone();
        assert!(Lease::lookup(&first).is_some());
        backend.revoke_start();
        assert!(Lease::lookup(&first).is_none());
        backend
            .dispatch_command(
                r#"{"type":"prompt","message":"continue"}"#,
                "healing",
                "/repo",
                2,
                1,
                1000,
                inbox.clone(),
                &mut None,
            )
            .unwrap();
        let Some(Msg::AgentStarted { result, .. }) = next_lane_msg(&mut rx).await else {
            panic!("the next prompt reused an adapter with a revoked lease")
        };
        let mut resumed = result.unwrap();
        assert!(matches!(
            next_lane_msg(&mut rx).await,
            Some(Msg::AgentCommandDone { result: Ok(_), .. })
        ));
        assert_eq!(*adapter.turns.lock().unwrap(), ["continue"]);
        assert_eq!(*adapter.resumed_ids.lock().unwrap(), ["direct:mock-1"]);
        let current = adapter.proofs.lock().unwrap()[1].clone();
        assert_eq!(Lease::lookup(&current).unwrap().lane(), "healing");
        assert!(Lease::lookup(&first).is_none());
        resumed.adapter.stop(&mut resumed.session).await.unwrap();
        backend.stop();
        assert!(Lease::lookup(&current).is_none());
        backend.spawn_start("reopened".into(), "/repo".into(), 2, inbox.clone());
        let Some(Msg::AgentStarted { result, .. }) = rx.recv().await else {
            panic!("reopen")
        };
        let mut reopened = result.unwrap();
        let proof = adapter.proofs.lock().unwrap()[2].clone();
        assert_eq!(Lease::lookup(&proof).unwrap().lane(), "reopened");
        assert!(Lease::lookup(&current).is_none());
        reopened.adapter.stop(&mut reopened.session).await.unwrap();
    }

    #[tokio::test]
    async fn non_omp_agent_backend_dispatches_turns_hibernates_and_resumes_without_omp() {
        let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let mut reg = AdapterRegistry::new();
        reg.register(Arc::clone(&adapter) as Arc<dyn AgentAdapter>);

        let mut backend = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            Some("claude-sonnet-4".into()),
            None,
            None,
        );
        backend.registry = Some(Arc::new(reg));
        assert!(!backend.is_omp());

        let (inbox, mut rx, started) = spawn_test_lane(&mut backend, "tab-direct-1").await;
        let mut events = started.events.expect("event receiver");
        backend.resume_handle = started.session.resume_handle().cloned();
        backend.active = Some(active_agent(started.adapter, started.session));

        let mut no_reply = None;
        let DispatchOutcome::Immediate(state_resp) = backend
            .dispatch_command(
                r#"{"type":"get_state","id":"req-1"}"#,
                "tab-direct-1",
                "/repo",
                1,
                1,
                1_700_000_000_000,
                inbox.clone(),
                &mut no_reply,
            )
            .expect("get_state succeeds")
        else {
            panic!("expected Immediate get_state response");
        };
        assert_eq!(state_resp["success"], true);
        assert_eq!(state_resp["data"]["backend"]["kind"], "direct_api");
        assert_eq!(state_resp["data"]["sessionFile"], "direct:mock-1");

        let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
        let mut prompt_reply = Some(reply_tx);
        let outcome = backend
            .dispatch_command(
                r#"{"type":"prompt","id":"req-2","message":"hello multi-agent"}"#,
                "tab-direct-1",
                "/repo",
                2,
                1,
                1_700_000_000_000,
                inbox.clone(),
                &mut prompt_reply,
            )
            .expect("prompt dispatches");
        assert!(matches!(outcome, DispatchOutcome::Deferred));
        let super::super::lane::Msg::AgentCommandDone {
            result: prompt_res, ..
        } = rx.recv().await.expect("AgentCommandDone arrives")
        else {
            panic!("expected AgentCommandDone");
        };
        assert_eq!(prompt_res.expect("prompt succeeds")["success"], true);

        let ev1 = events.recv().await.expect("TurnStarted");
        assert!(matches!(ev1, AgentEvent::TurnStarted { .. }));
        let ev2 = events.recv().await.expect("TextDelta");
        assert!(
            matches!(ev2, AgentEvent::TextDelta { ref text, .. } if text == "echo: hello multi-agent")
        );
        let ev3 = events.recv().await.expect("TurnFinished");
        assert!(matches!(ev3, AgentEvent::TurnFinished { .. }));

        // Verify transcript translation produces standard live chat frames for main/renderer.
        let mut all_frames = Vec::new();
        for ev in [&ev1, &ev2, &ev3] {
            all_frames.extend(backend.translate_current(ev, "direct:mock-1", 1_700_000_000_000));
        }
        let frame_types: Vec<&str> = all_frames
            .iter()
            .filter_map(|f| f["type"].as_str())
            .collect();
        assert_eq!(
            frame_types,
            vec![
                "agent_start",
                "turn_start",
                "message_start",
                "message_end",
                "message_start",
                "message_update",
                "message_end",
                "turn_end",
                "agent_end",
            ]
        );
        // The prompt is sent before any of its reply (stock's order), with its transcript entry id.
        assert_eq!(all_frames[2]["message"]["role"], "user");
        assert_eq!(all_frames[3]["message"]["role"], "user");
        assert_eq!(
            all_frames[3]["message"]["content"][0]["text"],
            "hello multi-agent"
        );
        let user_entry_id = all_frames[3]["message"]["entryId"]
            .as_str()
            .expect("user message_end carries entryId");
        assert_eq!(all_frames[4]["message"]["role"], "assistant");
        // R2-P2-4: incremental message_update omits accumulated content array.
        assert!(all_frames[5]["message"].get("content").is_none());
        assert_eq!(
            all_frames[5]["assistantMessageEvent"]["delta"],
            "echo: hello multi-agent"
        );
        // R2-P1-1: finalized messages carry stable entryIds.
        let assistant_entry_id = all_frames[6]["message"]["entryId"]
            .as_str()
            .expect("message_end carries entryId");
        assert!(assistant_entry_id.starts_with("direct:mock-1:e-"));
        assert_eq!(
            all_frames[6]["message"]["content"][0]["text"],
            "echo: hello multi-agent"
        );
        // The run's commit holds its prompt first, then the reply.
        assert_eq!(all_frames[8]["isTerminal"], true);
        assert_eq!(all_frames[8]["messages"][0]["entryId"], user_entry_id);
        assert_eq!(all_frames[8]["messages"][1]["entryId"], assistant_entry_id);
        assert_eq!(all_frames[8]["messages"].as_array().unwrap().len(), 2);

        // R2-P1-1: get_transcript_page returns both user + assistant messages with stable entryIds.
        let mut page_reply = None;
        let DispatchOutcome::Immediate(page_resp) = backend
            .dispatch_command(
                r#"{"type":"get_transcript_page","id":"req-page","fromEnd":true,"limit":10}"#,
                "tab-direct-1",
                "/repo",
                3,
                1,
                1_700_000_000_000,
                inbox.clone(),
                &mut page_reply,
            )
            .expect("get_transcript_page succeeds")
        else {
            panic!("expected Immediate get_transcript_page response");
        };
        assert_eq!(page_resp["success"], true);
        assert_eq!(page_resp["data"]["totalMessages"], 2);
        let page_msgs = page_resp["data"]["messages"].as_array().unwrap();
        assert_eq!(page_msgs[0]["role"], "user");
        assert_eq!(page_msgs[0]["entryId"], user_entry_id);
        assert_eq!(page_msgs[1]["role"], "assistant");
        assert_eq!(page_msgs[1]["entryId"], assistant_entry_id);

        // get_last_assistant_text returns the committed assistant reply for agent control reads.
        let mut last_reply = None;
        let DispatchOutcome::Immediate(last_resp) = backend
            .dispatch_command(
                r#"{"type":"get_last_assistant_text","id":"req-last"}"#,
                "tab-direct-1",
                "/repo",
                4,
                1,
                1_700_000_000_000,
                inbox.clone(),
                &mut last_reply,
            )
            .expect("get_last_assistant_text succeeds")
        else {
            panic!("expected Immediate get_last_assistant_text response");
        };
        assert_eq!(last_resp["success"], true);
        assert_eq!(last_resp["command"], "get_last_assistant_text");
        assert_eq!(last_resp["data"]["text"], "echo: hello multi-agent");

        // Hibernate and verify resume handle is preserved and passed to resume().
        backend.hibernate(1, inbox.clone(), None);
        let super::super::lane::Msg::AgentHibernated { result: hib, .. } =
            rx.recv().await.expect("AgentHibernated arrives")
        else {
            panic!("expected AgentHibernated");
        };
        let hib = hib.expect("hibernate succeeds");
        assert_eq!(hib.handle.as_ref().unwrap().native_id, "direct:mock-1");
        backend.resume_handle = hib.handle;

        backend.spawn_start("tab-direct-1".into(), "/repo".into(), 2, inbox);
        let super::super::lane::Msg::AgentStarted {
            result: resumed, ..
        } = rx.recv().await.expect("resumed AgentStarted")
        else {
            panic!("expected resumed AgentStarted");
        };
        assert!(resumed.is_ok());
        assert_eq!(
            adapter.resumed_ids.lock().unwrap().as_slice(),
            &["direct:mock-1"]
        );
    }

    /// A lane over the mock direct adapter, started (`resume_handle` as a relaunch restores it), with its inbox.
    async fn started_lane(
        adapter: &Arc<MockDirectAdapter>,
        resume_handle: Option<ResumeHandle>,
    ) -> (
        AgentBackend,
        mpsc::UnboundedSender<super::super::lane::Msg>,
        mpsc::UnboundedReceiver<super::super::lane::Msg>,
    ) {
        let mut reg = AdapterRegistry::new();
        reg.register(Arc::clone(adapter) as Arc<dyn AgentAdapter>);
        let mut backend = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            Some("claude-sonnet-4".into()),
            None,
            resume_handle,
        );
        backend.registry = Some(Arc::new(reg));
        let (inbox, rx, started) = spawn_test_lane(&mut backend, "tab-bot").await;
        backend.resume_handle = started.session.resume_handle().cloned();
        backend.active = Some(active_agent(started.adapter, started.session));
        (backend, inbox, rx)
    }

    /// One owner message through the lane: what the model got as the user's words and as its instructions.
    async fn owner_says(
        backend: &mut AgentBackend,
        adapter: &MockDirectAdapter,
        inbox: &mpsc::UnboundedSender<super::super::lane::Msg>,
        rx: &mut mpsc::UnboundedReceiver<super::super::lane::Msg>,
        text: &str,
    ) -> (String, Option<String>) {
        let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
        let mut reply = Some(reply_tx);
        let command = json!({ "type": "prompt", "message": text }).to_string();
        backend
            .dispatch_command(
                &command,
                "tab-bot",
                "/repo",
                9,
                1,
                0,
                inbox.clone(),
                &mut reply,
            )
            .expect("prompt dispatches");
        let super::super::lane::Msg::AgentCommandDone { result, .. } = rx.recv().await.unwrap()
        else {
            panic!("expected AgentCommandDone");
        };
        assert_eq!(result.unwrap()["success"], true);
        (
            adapter.turns.lock().unwrap().last().cloned().unwrap(),
            adapter.systems.lock().unwrap().last().cloned().unwrap(),
        )
    }

    fn bot_context(folder: &std::path::Path) -> String {
        json!({
            "type": "agent_control_bot",
            "context": {
                "bot": { "id": "b1", "name": "Ada", "folder": folder.to_string_lossy(), "paused": false, "firstRun": false },
                "items": [], "needsYou": [], "live": [],
            },
        })
        .to_string()
    }

    #[test]
    fn worker_scratch_is_detached_from_a_new_conversation() {
        let mut lane = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
            None,
            None,
            None,
        );
        lane.mark_worker("/repo");
        let old = lane.build_spec("t", "/repo");
        let dir = PathBuf::from(&old.env[crate::agent::worker_scratch::ENV]);
        lane.begin_new_session().unwrap();
        let new = lane.build_spec("t", "/repo");
        assert!(new.worker_scratch.is_none());
        assert!(!new.env.contains_key(crate::agent::worker_scratch::ENV));
        assert!(dir.exists());
        drop(old);
        assert!(!dir.exists());
    }

    #[test]
    fn worker_scratch_never_reaches_a_bot_coordinator() {
        let mut lane = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
            None,
            None,
            None,
        );
        lane.mark_worker("/repo");
        lane.bot = Some(super::super::bot_rules::BotRules {
            id: "b1".into(),
            name: "Ada".into(),
            folder: "/bot".into(),
            first_run: false,
        });
        let spec = lane.build_spec("tab", "/bot");
        assert!(spec.bot_coordinator);
        assert!(spec.worker_scratch.is_none());
        assert!(!spec.env.contains_key(crate::agent::worker_scratch::ENV));
        lane.begin_new_session().unwrap();
        lane.mark_worker("/bot");
        assert!(lane.scratch.is_none());
    }

    #[test]
    fn worker_scratch_is_private_stable_and_removed_on_close() {
        let new = || {
            AgentBackend::new(
                BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
                None,
                None,
                None,
            )
        };
        let mut lane = new();
        let key = "MOMO_SCRATCH_DIR";
        assert!(!lane.build_spec("tab", "/repo").env.contains_key(key));
        lane.mark_worker("/repo");
        let path = PathBuf::from(&lane.build_spec("tab", "/repo").env[key]);
        assert!(path.is_absolute() && path.is_dir());
        std::fs::create_dir_all(path.join("copy/project")).unwrap();
        lane.mark_worker("/repo");
        assert_eq!(
            PathBuf::from(&lane.build_spec("tab", "/repo").env[key]),
            path
        );
        let mut sibling = new();
        sibling.mark_worker("/repo");
        let other = PathBuf::from(&sibling.build_spec("tab", "/repo").env[key]);
        assert_ne!(path, other);
        drop(lane);
        assert!(!path.exists());
        assert!(other.is_dir());
    }

    #[test]
    fn isolated_project_discovery_reaches_each_provider_and_worker_session() {
        for provider in [
            crate::agent::ProviderCliKind::ClaudeCode,
            crate::agent::ProviderCliKind::Codex,
            crate::agent::ProviderCliKind::Antigravity,
        ] {
            let mut lane = AgentBackend::new(BackendId::ProviderCli(provider), None, None, None);
            lane.control_env = BTreeMap::from([
                ("MOMO_CLI_COMMAND".into(), "/bin/momo".into()),
                ("MOMO_CONTROL_DIR".into(), "/app/control".into()),
            ]);
            let key = crate::accounts::store::cli_isolation_env_var(provider).unwrap();
            lane.isolated_env
                .insert(key.into(), "/app/accounts/profile".into());
            for worker in [false, true] {
                if worker {
                    lane.mark_worker("/repo");
                }
                let spec = lane.build_spec("t", "/repo");
                assert_eq!(spec.env, lane.control_env);
                assert_eq!(
                    spec.isolated_env,
                    BTreeMap::from([(key.into(), "/app/accounts/profile".into())])
                );
            }
            let text = lane.standing_instructions().unwrap();
            assert!(
                text.contains("skills get")
                    && text.contains("repo list")
                    && text.contains("items.sqlite3")
            );
        }
    }

    #[test]
    fn chats_workers_and_bots_use_native_mcp_and_skill_guidance() {
        use crate::agent::ProviderCliKind;
        let folder = tempfile::tempdir().unwrap();
        for backend in [
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            BackendId::ProviderCli(ProviderCliKind::Codex),
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
        ] {
            let mut lane = AgentBackend::new(backend, None, None, None);
            lane.control_env
                .insert("MOMO_CLI_COMMAND".into(), "momo".into());
            let chat = lane.standing_instructions().unwrap();
            lane.mark_worker("/repo");
            let worker = lane.standing_instructions().unwrap();
            lane.worker = false;
            lane.bot = Some(super::super::bot_rules::BotRules {
                id: "b1".into(),
                name: "Ada".into(),
                folder: folder.path().to_string_lossy().into_owned(),
                first_run: false,
            });
            let bot = lane.standing_instructions().unwrap();
            assert_eq!(bot.matches("momo_ptc").count(), 1, "{backend:?}");
            assert!(!chat.contains("momo_ptc") && !worker.contains("momo_ptc"));
            for text in [chat, worker, bot] {
                assert_eq!(text.matches("extensions.install_mcp").count(), 1);
                for term in [
                    "momo mcp test",
                    "momo_skill",
                    "~/.momo/skills/",
                    ".momo/skills/",
                ] {
                    assert!(text.contains(term), "{backend:?} missing {term}");
                }
                for stale in [".omp/skills", ".omp/agent/", ".omp/mcp", "manage_skill"] {
                    assert!(!text.contains(stale), "{backend:?} unexpected {stale}");
                }
            }
        }
    }

    #[test]
    fn standing_instructions_keep_one_copy_for_the_turn_and_context_inspector() {
        let mut lane = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            None,
            None,
            None,
        );
        let original = "one\r\n  two\r\n";
        lane.person_sections.reply_language = Some(original.into());
        lane.person_sections.user_profile = Some("one\n  two".into());
        let input = lane.turn_input("one\n  two".into());
        assert_eq!(input.system_prompt.as_deref(), Some(original));
        assert_eq!(input.prompt, "one\n  two");
        assert_eq!(input.memory_start, None);
        let (sections, _) = lane.standing_instruction_sections();
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].label, "Reply language");
        lane.person_sections.user_profile = Some("two".into());
        assert_eq!(
            lane.standing_instructions().unwrap(),
            format!("{original}\n\ntwo")
        );
    }

    #[test]
    fn standing_instructions_share_the_worker_prefix_before_bot_context() {
        let root = tempfile::tempdir().unwrap();
        let prefs = root.path().join("prefs.json");
        std::fs::write(&prefs, r#"{"defaultBrowser":"builtin"}"#).unwrap();
        let worker = |name: &str, id: &str| {
            let cwd = root.path().join(id);
            std::fs::create_dir(&cwd).unwrap();
            std::fs::write(cwd.join("SOUL.md"), format!("I am {name}")).unwrap();
            let mut lane = AgentBackend::new(
                BackendId::DirectApi(DirectApiProvider::Anthropic),
                None,
                None,
                None,
            );
            lane.worker = true;
            lane.approval_prefs = Some(prefs.clone());
            lane.bot = Some(super::super::bot_rules::BotRules {
                id: "b1".into(),
                name: name.into(),
                folder: cwd.to_string_lossy().into_owned(),
                first_run: false,
            });
            lane.mcp_context = Some(format!("MCP for {id}"));
            lane.turn_input(format!("task for {id}"))
        };
        let a = worker("Ada", "agent-1");
        let b = worker("Ben", "agent-2");
        let left = a.system_prompt.unwrap();
        let right = b.system_prompt.unwrap();
        let bytes = left
            .bytes()
            .zip(right.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        assert!(bytes > 6000, "only {bytes} shared bytes");
        let end = left.find("\n\nYou are the bot ").unwrap() + 2;
        assert_eq!(&left.as_bytes()[..end], &right.as_bytes()[..end]);
        let common = &left[..end];
        assert!(common.ends_with("\n\n"));
        for required in [
            "<momo-worker>",
            "<browser>",
            "coordinator-only",
            "momo_session_open",
            "This chat runs on Anthropic API",
        ] {
            assert!(common.contains(required), "{required}");
        }
        for (text, name, id, tail) in [
            (&left, "Ada", "agent-1", a.memory_start.unwrap()),
            (&right, "Ben", "agent-2", b.memory_start.unwrap()),
        ] {
            assert!(!common.contains(name) && !common.contains(id));
            assert!(text[end..tail].contains(&format!("I am {name}")));
            assert!(text[tail..].contains(&format!("MCP for {id}")));
            assert_eq!(text.matches("<momo-bot>").count(), 1);
        }
    }

    #[tokio::test]
    async fn abort_during_prompt_preparation_prevents_late_submission() {
        use super::super::lane::Msg;
        for kind in ["prompt", "steer"] {
            let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
            let (mut lane, inbox, mut rx) = started_lane(&adapter, None).await;
            let session = Arc::clone(&lane.active.as_ref().unwrap().session);
            let guard = session.lock().await;
            let request = json!({"type":kind,"message":"continue"}).to_string();
            for (seq, command) in [request.as_str(), r#"{"type":"abort"}"#]
                .into_iter()
                .enumerate()
            {
                lane.dispatch_command(
                    command,
                    "tab-bot",
                    "/repo",
                    seq as u64 + 1,
                    1,
                    0,
                    inbox.clone(),
                    &mut None,
                )
                .unwrap();
            }
            drop(inbox);
            drop(guard);
            let mut interrupted = false;
            let mut replies = 0;
            while replies < 2 {
                match next_lane_msg(&mut rx).await.unwrap() {
                    Msg::AgentCommandDone { result, seq, .. } => {
                        if kind == "steer" && seq == 1 {
                            assert_eq!(&*result.unwrap_err().code, "busy");
                        } else {
                            result.unwrap();
                        }
                        replies += 1;
                    }
                    Msg::AgentEvent { event, .. } => {
                        interrupted |= matches!(
                            *event,
                            AgentEvent::TurnFinished {
                                reason: TurnFinishReason::Interrupted,
                                ..
                            }
                        );
                    }
                    _ => {}
                }
            }
            assert!(adapter.turns.lock().unwrap().is_empty());
            assert!(interrupted);
        }
    }

    #[tokio::test]
    async fn recovery_after_compaction_uses_only_current_owned_work() {
        use crate::agent::ProviderCliKind::{Antigravity, ClaudeCode, Codex};
        use crate::agentctl::journal::{
            bots::BotRecord,
            items::{EvidenceSource, EvidenceStatus, ItemEvidence, ItemRecord},
            system_clock,
        };
        use crate::agentctl::service::{self, Files, host::Caps, tuning::Tuning};
        use crate::ports::{Port, apply_state};
        let id = 0x952_0000_0000;
        let (frames, _rx) = tokio::sync::mpsc::unbounded_channel();
        let port =
            Port::open(&crate::server::test_events(&frames), id, Default::default()).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let control = AgentControl::new(
            port.clone(),
            Caps::default(),
            &Files {
                items: Some(scratch.path().join("items.json")),
                ..Default::default()
            },
            Tuning::default(),
            system_clock(),
        )
        .unwrap();
        let session = "recovery-952";
        let tab = "recovery-lane-952";
        control.bots().add(BotRecord {
            id: "ada952".into(),
            folder: "/ada952".into(),
            home: Some(session.into()),
            ..Default::default()
        });
        let mut item = ItemRecord {
            id: "i952".into(),
            bot: "ada952".into(),
            session: session.into(),
            title: "작업".into(),
            done_means: Some("승인 기준 token=hidden_token".into()),
            status: "working".into(),
            ..Default::default()
        };
        for status in [
            EvidenceStatus::Passed,
            EvidenceStatus::Failed,
            EvidenceStatus::Unknown,
            EvidenceStatus::Stale,
        ] {
            item.evidence.push(ItemEvidence {
                status,
                source: EvidenceSource::Worker,
                report: "private report".into(),
                command: format!("test-{status:?} password=hidden_pw"),
                generation: 0,
                passed: Some(status != EvidenceStatus::Failed),
                fingerprint: Some(item.specification()),
                done_means: item.done_means.clone(),
                run: None,
            });
        }
        control.items().add(item).unwrap();
        for (bot, path) in [("ada952", "elsewhere"), ("foreign", session)] {
            control
                .items()
                .add(ItemRecord {
                    id: format!("{bot}-{path}"),
                    bot: bot.into(),
                    session: path.into(),
                    status: "working".into(),
                    title: "unrelated".into(),
                    ..Default::default()
                })
                .unwrap();
        }
        service::test_register(id, control.clone());
        for (index, backend) in [
            BackendId::ProviderCli(ClaudeCode),
            BackendId::ProviderCli(Codex),
            BackendId::ProviderCli(Antigravity),
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            BackendId::Omp,
        ]
        .into_iter()
        .enumerate()
        {
            let mut state = json!({"enabled":true,"tabs":[{"status":"ready","tabId":"tab952","laneTab":tab,"sessionPath":session,"cwd":"/ada952","backend":backend}]});
            let seq = 10 * index as u64 + 1;
            apply_state(&port, seq, &state.to_string()).unwrap();
            let mut lane = AgentBackend::new(
                backend,
                None,
                None,
                Some(ResumeHandle::new(backend, session)),
            );
            lane.goal = Some(goal::NativeGoal {
                objective: "목표 🚀 Bearer hidden_key".into(),
                status: goal::GoalStatus::Active,
                token_budget: None,
            });
            lane.translate_current(
                &AgentEvent::SessionStateChanged {
                    state: crate::agent::SessionLifecycleState::Running,
                    detail: Some(DETAIL_COMPACTED.into()),
                },
                session,
                123,
            );
            let mut input = lane.turn_input("continue".into());
            PreparedContext::prepare(lane.recovery(tab), None, None, None)
                .await
                .inject(&mut input);
            let text = input.system_prompt.unwrap();
            for expected in [
                "목표 🚀",
                "승인 기준",
                "작업",
                "Passed \"test-Passed",
                "Failed \"test-Failed",
                "Unknown \"test-Unknown",
                "Stale \"test-Stale",
            ] {
                assert!(text.contains(expected), "{text}");
            }
            assert!(
                !text.contains("unrelated")
                    && !text.contains("hidden_")
                    && !text.contains("private report")
            );
            assert_eq!(input.prompt, "continue");
            let wrong = super::super::handoff::Recovery::prepare(
                tab,
                backend,
                session.to_owned(),
                None,
                Some("foreign".into()),
                None,
            )
            .unwrap();
            assert!(wrong.current().await.is_none());
            let pending = lane.recovery(tab).unwrap();
            let prepared = lane.recovery(tab).unwrap().prepare_note().await.unwrap();
            state["deleted"] = json!({"byPath":[{"path":session,"at":1}]});
            apply_state(&port, seq + 1, &state.to_string()).unwrap();
            assert!(pending.current().await.is_none());
            assert!(prepared.current().is_none());
            state["deleted"] = json!({});
            state["enabled"] = false.into();
            apply_state(&port, seq + 2, &state.to_string()).unwrap();
            assert!(lane.recovery(tab).is_none());
        }
        // A live selection keeps the goal while Momo promotes the board
        // and the new adapter publishes its own (account-local) handle.
        let mut lane = AgentBackend::new(BackendId::ProviderCli(ClaudeCode), None, None, None);
        lane.goal = Some(goal::NativeGoal {
            objective: "switch objective".into(),
            status: goal::GoalStatus::Active,
            token_budget: None,
        });
        let mut previous = session.to_owned();
        for (i, (account, backend, model, changed)) in [
            ("one", BackendId::ProviderCli(ClaudeCode), "opus", true),
            ("one", BackendId::ProviderCli(ClaudeCode), "sonnet", false),
            ("two", BackendId::ProviderCli(ClaudeCode), "opus", true),
            ("three", BackendId::ProviderCli(Codex), "codex", true),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                lane.apply_selection(
                    account.into(),
                    backend,
                    model.into(),
                    None,
                    BTreeMap::new(),
                    None
                )
                .unwrap(),
                changed
            );
            if changed {
                let next = format!("recovery-promoted-{i}");
                control
                    .items()
                    .promote_local_session(&previous, &next)
                    .unwrap();
                control
                    .bots()
                    .change("ada952", |bot| bot.home = Some(next.clone()));
                lane.adopt_handle(ResumeHandle::new(backend, &next));
                previous = next;
            }
            let state = json!({"enabled":true,"tabs":[{"status":"ready","tabId":"tab952","laneTab":tab,"sessionPath":previous,"cwd":"/ada952","backend":backend}]});
            apply_state(&port, 60 + i as u64, &state.to_string()).unwrap();
            let note = lane.recovery(tab).unwrap().current().await.unwrap();
            assert!(
                note.contains("switch objective")
                    && note.contains("승인 기준")
                    && note.contains("Unknown")
                    && note.contains("Stale")
            );
            assert!(lane.handoff_history.is_empty());
        }
        // A replacement uses only the masked objective from the old lane.
        // Its first request reads the promoted session's live board.
        let exported = lane.recovery(tab).unwrap().export_goal().unwrap();
        let wire = serde_json::to_value(&exported).unwrap();
        let source = previous;
        let previous = "after-switch-952".to_owned();
        control
            .items()
            .promote_local_session(&source, &previous)
            .unwrap();
        control
            .bots()
            .change("ada952", |bot| bot.home = Some(previous.clone()));
        let mut state = json!({"enabled":true,"tabs":[{"status":"ready","tabId":"tab952","laneTab":"stock952","sessionPath":previous,"cwd":"/ada952"}]});
        apply_state(&port, 70, &state.to_string()).unwrap();
        let mut stock = super::super::handoff::Handoff::default();
        stock.goal = serde_json::from_value(wire).unwrap();
        let request = |stock: &super::super::handoff::Handoff| {
            stock
                .stock_recovery(
                    "stock952",
                    previous.clone(),
                    "stock-id",
                    Some("ada952".into()),
                )
                .unwrap()
        };
        // Even this bot's other chats are ineligible until the host confirms
        // this exact old -> new identity as one continued conversation.
        assert!(request(&stock).current().await.is_none());
        control
            .bots()
            .change("ada952", |bot| bot.continue_session(&source, &previous));
        let note = request(&stock).current().await.unwrap();
        assert!(
            note.contains("switch objective")
                && note.contains("승인 기준")
                && note.contains("Unknown")
                && note.contains("Stale")
        );
        let returned = request(&stock).export_goal().unwrap();
        assert!(
            stock
                .stock_recovery("stock952", source.clone(), "stock-id", None)
                .is_none()
        );
        state["tabs"][0]["tabId"] = "another-tab".into();
        apply_state(&port, 71, &state.to_string()).unwrap();
        assert!(request(&stock).current().await.is_none());
        state["tabs"][0]["tabId"] = "tab952".into();
        state["deleted"] = json!({"byPath":[{"path":source,"at":1}]});
        apply_state(&port, 72, &state.to_string()).unwrap();
        assert!(request(&stock).current().await.is_none());
        state["deleted"] = json!({"byId":{"stock-id":1.0}});
        apply_state(&port, 73, &state.to_string()).unwrap();
        assert!(request(&stock).current().await.is_none());
        stock.commit();
        assert!(stock.goal.is_none());
        state["deleted"] = json!({});
        state["tabs"][0]["backend"] = json!(BackendId::ProviderCli(Codex));
        state["tabs"][0]["laneTab"] = tab.into();
        apply_state(&port, 74, &state.to_string()).unwrap();
        lane.goal = None;
        lane.inherited_goal = Some(returned);
        lane.adopt_handle(ResumeHandle::new(BackendId::ProviderCli(Codex), &previous));
        assert!(
            lane.recovery(tab)
                .unwrap()
                .current()
                .await
                .unwrap()
                .contains("switch objective")
        );
        lane.begin_new_session().unwrap();
        assert!(lane.inherited_goal.is_none());
        assert!(lane.recovery(tab).is_none());
        let session = previous.as_str();
        let worker = "worker952";
        let state = json!({"enabled":true,"tabs":[{"status":"ready","tabId":"worker","laneTab":tab,"sessionPath":worker,"agentWorker":true}]});
        apply_state(&port, 100, &state.to_string()).unwrap();
        let assign = |generation| {
            let work = serde_json::from_value(json!({
                "generation":generation,"requestedBy":session,"effectKey":"dispatch",
                "session":worker,"acceptedTab":"worker"
            }))
            .unwrap();
            control.items().commit_work("i952", work).unwrap()
        };
        let prepare = || {
            super::super::handoff::Recovery::prepare(
                tab,
                BackendId::Omp,
                worker.into(),
                None,
                None,
                None,
            )
            .unwrap()
        };
        assign(1);
        let old = prepare();
        let prepared = prepare().prepare_note().await.unwrap();
        assign(2);
        assert!(old.current().await.is_none());
        assert!(prepared.current().is_none());
        let now = prepare().current().await.unwrap();
        assert!(
            now.contains("승인 기준") && now.contains("Stale") && !now.contains("Worker Passed")
        );
        let changed = prepare().prepare_note().await.unwrap();
        control
            .items()
            .change("i952", |row| row.evidence.clear())
            .unwrap()
            .unwrap();
        assert!(changed.current().is_none());
        let pending = prepare().prepare_note().await.unwrap();
        control.bots().change("ada952", |bot| bot.paused = true);
        assert!(pending.current().is_none());
        service::test_unregister(id);
        port.close();
    }

    #[test]
    fn antigravity_routes_project_reads_only_in_the_bots_standing_instructions() {
        use crate::agent::ProviderCliKind::{Antigravity, Codex};

        let folder = tempfile::tempdir().unwrap();
        let mut lane = AgentBackend::new(BackendId::ProviderCli(Antigravity), None, None, None);
        let task = "Check docs/설계/생산계획표.md and page.tsx";
        let marker = "file does not exist";
        for worker in [false, true] {
            lane.worker = worker;
            let input = lane.turn_input(task.into());
            assert!(!input.system_prompt.unwrap_or_default().contains(marker));
        }
        lane.worker = false;
        lane.bot = Some(super::super::bot_rules::BotRules {
            id: "b1".into(),
            name: "Ada".into(),
            folder: folder.path().to_string_lossy().into_owned(),
            first_run: false,
        });
        let input = lane.turn_input(task.into());
        assert_eq!(input.prompt, task);
        let system = input.system_prompt.unwrap();
        let (standing, live) = system.split_at(input.memory_start.unwrap());
        assert!(!live.contains(marker));
        let (guidance, _) = standing.split_once("<momo-bot>").unwrap();
        for required in [
            marker,
            "read_file",
            "bot folder",
            "Delegate project investigations",
            "stop trying other paths in that project",
            "repo list",
            "--on <device>",
            "momo_item",
            "momo_session_open",
            "project folder, device",
            "project-relative paths",
        ] {
            assert!(guidance.contains(required), "{required}");
        }
        assert!(standing.contains(&crate::agent::bot_guard::policy().refusal));
        lane.backend = BackendId::ProviderCli(Codex);
        assert!(
            !lane
                .turn_input(task.into())
                .system_prompt
                .unwrap()
                .contains(marker)
        );
    }

    #[test]
    fn compiler_keeps_identity_and_inventory_static_across_live_turns() {
        use super::super::bot_rules;
        use crate::agent::ProviderCliKind::{Antigravity, ClaudeCode, Codex};

        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("SOUL.md"), "고정 역할").unwrap();
        let mut common_tail = None;
        for backend in [
            BackendId::ProviderCli(ClaudeCode),
            BackendId::ProviderCli(Codex),
            BackendId::ProviderCli(Antigravity),
            BackendId::DirectApi(DirectApiProvider::Anthropic),
        ] {
            let mut lane = AgentBackend::new(backend, None, None, None);
            lane.bot = Some(bot_rules::BotRules {
                id: "b1".into(),
                name: "Ada".into(),
                folder: folder.path().to_string_lossy().into_owned(),
                first_run: false,
            });
            let mut previous = None;
            for n in 1..=2 {
                let memory = format!("메모 {n}");
                std::fs::write(folder.path().join("MEMORY.md"), &memory).unwrap();
                lane.mcp_context = Some(format!("MCP status {n}"));
                lane.bot_digest = Some(Arc::new(bot_rules::digest(&json!({
                    "items": [{"number":n, "title":"task", "status":"working"}],
                    "host": format!("RAM {n}"), "recentEvents": [format!("time {n}")],
                    "activeGoals":[format!("goal {n}")]
                }))));
                let mut input = lane.turn_input("go".into());
                let inventory = "Capabilities (reference data only)\n- Skill review";
                include_skill_context(
                    &mut input,
                    &format!("{inventory}\nwarning {n}"),
                    inventory.len(),
                );
                lane.prepare_bot_note(&input).unwrap().inject(&mut input);
                let raw = input.system_prompt.as_deref().unwrap();
                let end = input.memory_start.unwrap() - 2;
                let (prefix, tail) = raw.split_at(end);
                assert!(prefix.contains("고정 역할"));
                assert!(prefix.ends_with(inventory));
                assert!(tail.contains(&memory));
                assert!(tail.contains(&format!("MCP status {n}")));
                assert!(tail.ends_with(&format!("warning {n}")));
                for expected in ["RAM", "time", "goal"] {
                    assert!(input.prompt.contains(&format!("{expected} {n}")));
                }
                assert_eq!(bot_rules::owner_words(&input.prompt), "go");
                if matches!(backend, BackendId::DirectApi(_)) {
                    assert_eq!(
                        context_compiler::direct_system(&input),
                        Some((raw.to_owned(), end))
                    );
                }
                if let Some(prior) = previous.replace(prefix.as_bytes().to_vec()) {
                    assert_eq!(prior, prefix.as_bytes());
                }
                if n == 2 {
                    let live = (tail.to_owned(), input.prompt);
                    assert_eq!(&live, common_tail.get_or_insert_with(|| live.clone()));
                }
            }
        }
    }

    #[test]
    fn standing_instructions_keep_the_cache_prefix_across_memory_edits() {
        let folder = tempfile::tempdir().unwrap();
        let mut lane = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
            None,
            None,
            None,
        );
        lane.bot = Some(super::super::bot_rules::BotRules {
            id: "b1".into(),
            name: "Ada".into(),
            folder: folder.path().to_string_lossy().into_owned(),
            first_run: false,
        });
        lane.person_sections.reply_language = Some("언어 설정".into());
        let first = lane.turn_input("hi".into());
        let prefix = &first.system_prompt.unwrap()[..first.memory_start.unwrap()];
        assert!(prefix.starts_with("언어 설정\n\n"));
        assert!(prefix.ends_with("</momo-bot>\n\n"));
        std::fs::write(folder.path().join("MEMORY.md"), "새 내용\n").unwrap();
        let next = lane.turn_input("hi".into());
        assert_eq!(first.memory_start, next.memory_start);
        let system = next.system_prompt.unwrap();
        assert!(system.starts_with(prefix));
        let notes = &system[next.memory_start.unwrap()..];
        assert!(notes.ends_with("<<<\n새 내용\n>>>"));
        assert_eq!(
            lane.standing_instruction_sections().0.last().unwrap().text,
            notes
        );
    }

    #[tokio::test]
    async fn work_changes_are_relative_to_the_last_delivered_board_in_this_scope() {
        use super::super::bot_rules;
        use TurnFinishReason::{Completed, Error, Interrupted, Unknown};

        let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let (mut lane, inbox, mut rx) = started_lane(&adapter, None).await;
        let cases: Value = serde_json::from_str(include_str!("bot_rules_cases.json")).unwrap();
        let work = &cases["work"];
        let publish = |lane: &mut AgentBackend, context: &Value| {
            let command = json!({"type": "agent_control_bot", "context": context}).to_string();
            lane.dispatch_command(
                &command,
                "tab-bot",
                "/repo",
                1,
                1,
                0,
                inbox.clone(),
                &mut None,
            )
            .unwrap();
        };
        let note = |text: &str| bot_rules::with_note("go", text);
        let first = &work[0];
        let host = &work[1];
        let full = note(host["digest"].as_str().unwrap());
        publish(&mut lane, &first["context"]);
        let (sent, _) = owner_says(&mut lane, &adapter, &inbox, &mut rx, "go").await;
        assert_eq!(sent, note(first["digest"].as_str().unwrap()));

        // A new publish while waiting on the adapter cannot be acknowledged
        // by this turn, even though it is the latest by the time it succeeds.
        publish(&mut lane, &host["context"]);
        turn_finished(&mut lane, Completed);
        let (sent, _) = owner_says(&mut lane, &adapter, &inbox, &mut rx, "go").await;
        assert_eq!(sent, note("Host: RAM normal."));
        for reason in [Error, Interrupted, Unknown] {
            turn_finished(&mut lane, reason);
            let (sent, _) = owner_says(&mut lane, &adapter, &inbox, &mut rx, "go").await;
            assert_eq!(sent, full, "{reason:?}");
        }
        turn_finished(&mut lane, Completed);
        let (sent, _) = owner_says(&mut lane, &adapter, &inbox, &mut rx, "go").await;
        assert_eq!(sent, "go");
        lane.context_compacted(1);
        turn_finished(&mut lane, Completed);
        let (sent, _) = owner_says(&mut lane, &adapter, &inbox, &mut rx, "go").await;
        assert_eq!(sent, full);
        turn_finished(&mut lane, Completed);

        let mut context = work[2]["context"].clone();
        publish(&mut lane, &context);
        let (sent, _) = owner_says(&mut lane, &adapter, &inbox, &mut rx, "go").await;
        assert_eq!(sent, note(work[2]["delta"].as_str().unwrap()));
        // Failure of a deletion patch must not put the next turn on a
        // baseline that still includes the deleted item.
        turn_finished(&mut lane, Error);
        let (sent, _) = owner_says(&mut lane, &adapter, &inbox, &mut rx, "go").await;
        assert_eq!(sent, note(work[2]["digest"].as_str().unwrap()));
        turn_finished(&mut lane, Completed);

        for (key, value) in [
            ("/bot/id", json!("other")),
            ("/bot/folder", json!("/another")),
            ("/hostMcp", json!([])),
            ("/hostMcp", Value::Null),
        ] {
            if key == "/hostMcp" {
                context["hostMcp"] = value;
            } else {
                *context.pointer_mut(key).unwrap() = value;
            }
            publish(&mut lane, &context);
            let (sent, _) = owner_says(&mut lane, &adapter, &inbox, &mut rx, "go").await;
            assert_eq!(sent, note(&bot_rules::digest(&context).full()), "{key}");
            turn_finished(&mut lane, Completed);
        }
    }

    #[test]
    fn changing_permissions_or_replacing_a_turn_revokes_work_waiting_to_send() {
        use super::super::bot_rules;
        for backend in [
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
            BackendId::DirectApi(DirectApiProvider::Anthropic),
        ] {
            let mut lane = AgentBackend::new(backend, None, None, None);
            let context = &serde_json::from_str::<Value>(include_str!("bot_rules_cases.json"))
                .unwrap()["work"][0]["context"];
            lane.bot = bot_rules::BotRules::parse(context);
            lane.bot_digest = Some(Arc::new(bot_rules::digest(context)));
            lane.set_open_approval_mode("yolo").unwrap();
            let begin = |lane: &mut AgentBackend, fresh| {
                let (input, _) = lane.prepare_input("bot-work", "go".into(), fresh);
                let work = lane.prepare_bot_note(&input).unwrap();
                (work, input)
            };
            let send = |lane: &mut AgentBackend, fresh| {
                let (work, mut input) = begin(lane, fresh);
                work.inject(&mut input);
                turn_finished(lane, TurnFinishReason::Completed);
                input.prompt
            };
            let full = bot_rules::with_note("go", &bot_rules::digest(context).full());
            assert_eq!(send(&mut lane, false), full);
            assert_eq!(send(&mut lane, false), "go");
            let (late, mut old) = begin(&mut lane, false);
            lane.commit_approval_setting(ApprovalMode::Ask, "always-ask");
            late.inject(&mut old);
            assert_eq!(old.prompt, "go");
            turn_finished(&mut lane, TurnFinishReason::Completed);
            assert_eq!(send(&mut lane, false), full);
            assert_eq!(send(&mut lane, true), full);
            let (superseded, mut original) = begin(&mut lane, true);
            assert_eq!(send(&mut lane, false), full);
            superseded.inject(&mut original);
            assert_eq!(original.prompt, "go");
            assert_eq!(send(&mut lane, false), "go");
            lane.begin_new_session().unwrap();
            assert_eq!(send(&mut lane, false), full);
        }
    }

    #[tokio::test]
    async fn a_bot_chat_on_another_backend_gets_its_rules_through_the_instruction_channel_never_the_owners_words()
     {
        let folder = crate::fs::disk::make_temp_dir("momo-bot-rules-").unwrap();
        std::fs::write(folder.join("SOUL.md"), "I keep the owner's CI green.\n").unwrap();
        let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let (mut backend, inbox, mut rx) = started_lane(&adapter, None).await;
        let mut none = None;
        let DispatchOutcome::Immediate(told) = backend
            .dispatch_command(
                &bot_context(&folder),
                "tab-bot",
                "/repo",
                1,
                1,
                0,
                inbox.clone(),
                &mut none,
            )
            .expect("a bot chat on another backend takes its bot")
        else {
            panic!("expected Immediate");
        };
        assert_eq!(told["data"]["changed"], true);
        assert_eq!(told["data"]["ownerTurns"], 0);
        let spec = backend.build_spec("tab-bot", folder.to_str().unwrap());
        assert_eq!(spec.cwd, folder);
        assert!(spec.bot_coordinator);
        assert!(!backend.build_spec("worker", "/repo").bot_coordinator);
        assert!(!spec.env.contains_key("HOME") && !spec.env.contains_key("USERPROFILE"));
        assert!(spec.isolated_env.is_empty());

        // The owner's words go as typed (a slash command keeps its slash); the rules ride the instruction channel.
        let (said, system) =
            owner_says(&mut backend, &adapter, &inbox, &mut rx, "/review hello").await;
        assert_eq!(said, "/review hello");
        let system = system.expect("the rules ride the instruction channel");
        assert!(system.contains("<momo-bot>"), "{system}");
        assert!(system.contains("I keep the owner's CI green."), "{system}");
        assert!(
            system.contains("This chat runs on Anthropic API"),
            "{system}"
        );
        // Every turn carries the current SOUL.md, so an edit reaches the next turn and nothing is stored as the owner's.
        std::fs::write(
            folder.join("SOUL.md"),
            "I keep the owner's CI green and fast.\n",
        )
        .unwrap();
        // The turn digest (`<momo-bot-note>`, omp's `botNote`) follows the owner's words once per change.
        let (said, system) = owner_says(&mut backend, &adapter, &inbox, &mut rx, "again").await;
        assert_eq!(
            said,
            "again\n\n<momo-bot-note>\nNo open items.\n</momo-bot-note>"
        );
        assert!(system.unwrap().contains("green and fast"));
        // Once a turn with it was delivered the conversation holds it; an undelivered one carries it again.
        turn_finished(&mut backend, TurnFinishReason::Error);
        let (said, _) = owner_says(&mut backend, &adapter, &inbox, &mut rx, "retry").await;
        assert!(said.ends_with("</momo-bot-note>"), "{said}");
        turn_finished(&mut backend, TurnFinishReason::Completed);
        let (said, _) = owner_says(&mut backend, &adapter, &inbox, &mut rx, "once more").await;
        assert_eq!(said, "once more");
        let DispatchOutcome::Immediate(told) = backend
            .dispatch_command(
                &bot_context(&folder),
                "tab-bot",
                "/repo",
                1,
                1,
                0,
                inbox.clone(),
                &mut none,
            )
            .unwrap()
        else {
            panic!("expected Immediate");
        };
        assert_eq!(told["data"]["ownerTurns"], 4);
        // (What started the last answered turn is read from the transcript's answers: `bot_rules.rs`'s tests.)

        // A resumed conversation gets them the same way: the handle carries nothing of them.
        let held = backend.resume_handle.clone().unwrap();
        assert!(held.metadata.is_empty(), "{held:?}");
        let (mut resumed, inbox, mut rx) = started_lane(&adapter, Some(held)).await;
        resumed.backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        resumed
            .dispatch_command(
                &bot_context(&folder),
                "tab-bot",
                "/repo",
                1,
                1,
                0,
                inbox.clone(),
                &mut none,
            )
            .unwrap();
        let (said, system) =
            owner_says(&mut resumed, &adapter, &inbox, &mut rx, "after restart").await;
        // A new lane does not know which digest the resumed conversation holds: its first turn carries it once.
        assert_eq!(
            said,
            "after restart\n\n<momo-bot-note>\nNo open items.\n</momo-bot-note>"
        );
        let rules = system.unwrap();
        assert!(
            rules.contains("green and fast") && rules.contains("This chat runs on Antigravity CLI")
        );
        assert!(rules.contains("file does not exist"));
        let _ = std::fs::remove_dir_all(folder);
    }

    const AGY_RESTORE: &str = concat!(
        "NO_REPLYrestore user <USER_REQUEST> [momo-mail:deadbeef] Result: ok ",
        "Judge it against the acceptance you gave. Open items: #7. Host: idle. </USER_REQUEST>\n",
        "<ADDITIONAL_METADATA> The current local time is: 2001-01-01T00:00:00Z. </ADDITIONAL_METADATA>\n",
        "<USER_SETTINGS_CHANGE> The user changed setting Model Selection from A to B. </USER_SETTINGS_CHANGE>",
        "The following is a <SYSTEM_MESSAGE> not actually sent by the user. ",
        "<SYSTEM_MESSAGE> [Message] timestamp=1 content=[Notice] All tasks stopped. </SYSTEM_MESSAGE>",
    );

    #[test]
    fn agy_restore_is_never_sent_in_live_frames_or_saved_as_an_answer() {
        use crate::agent::backends::AntigravityStreamParser;
        use crate::agent::journal::CliTranscriptJournal;

        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut journal = CliTranscriptJournal::new(backend, "/repo".into(), None, None, None);
        journal.record_user("check", &[], None, Some(1)).unwrap();
        let mut bridge = AgentTranscriptBridge::default();
        let mut parser = AntigravityStreamParser::new();
        let mut frames = Vec::new();
        for chunk in AGY_RESTORE.as_bytes().chunks(5) {
            let line = json!({"method":"session/update","params":{"sessionId":"s","update":{
                "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":std::str::from_utf8(chunk).unwrap()}
            }}});
            for event in parser.parse_line(&line.to_string()).unwrap() {
                journal.observe_event(&event, Some(1)).unwrap();
                frames.extend(bridge.translate(backend, &event, 1, "s", 100));
            }
        }
        let end = AgentEvent::TurnFinished {
            turn_id: None,
            resume_handle: None,
            reason: TurnFinishReason::Completed,
        };
        journal.observe_event(&end, Some(1)).unwrap();
        frames.extend(bridge.translate(backend, &end, 1, "s", 100));
        let streamed: String = frames
            .iter()
            .filter_map(|f| f["assistantMessageEvent"]["delta"].as_str())
            .collect();
        assert_eq!(streamed, "NO_REPLY");
        assert_eq!(bridge.all_messages()[0]["content"][0]["text"], "NO_REPLY");
        assert_eq!(journal.omp_messages()[1]["content"][0]["text"], "NO_REPLY");
    }

    #[test]
    fn agy_restore_is_removed_from_old_replies_only() {
        use crate::agent::journal::{CliTranscriptJournal, JournalStore};
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        for cli in [
            crate::agent::ProviderCliKind::Antigravity,
            crate::agent::ProviderCliKind::ClaudeCode,
        ] {
            let backend = BackendId::ProviderCli(cli);
            let open = || {
                CliTranscriptJournal::new(
                    backend,
                    "/repo".into(),
                    None,
                    Some(store.clone()),
                    Some("s"),
                )
            };
            let mut writer = open();
            writer.record_user(AGY_RESTORE, &[], None, Some(1)).unwrap();
            for event in [
                AgentEvent::TextDelta {
                    text: AGY_RESTORE.into(),
                    block_index: None,
                },
                AgentEvent::TurnFinished {
                    turn_id: None,
                    resume_handle: None,
                    reason: TurnFinishReason::Completed,
                },
            ] {
                writer.observe_event(&event, Some(1)).unwrap();
            }
            let mut restored = AgentTranscriptBridge::default();
            restored.hydrate_history("s", open().omp_messages());
            let rows = restored.all_messages();
            assert_eq!(rows[0]["content"][0]["text"], AGY_RESTORE);
            let expected = if cli == crate::agent::ProviderCliKind::Antigravity {
                "NO_REPLY"
            } else {
                AGY_RESTORE
            };
            assert_eq!(rows[1]["content"][0]["text"], expected);
        }
    }

    #[test]
    fn acp_calls_keep_late_input_and_the_cli_result_in_one_live_and_saved_call() {
        use crate::agent::backends::AntigravityStreamParser;
        use crate::agent::journal::CliTranscriptJournal;

        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        for (title, args, error) in [
            (
                "MCP Tool momo_skill",
                json!({"action":"patch","name":"release-check"}),
                None,
            ),
            (
                "MCP Tool mcp__momo__momo_memory",
                json!({"action":"add","text":"Release process"}),
                None,
            ),
            ("MCP Tool momo_recall", json!({"query":"release"}), None),
            (
                "MCP Tool momo_home_search",
                json!({"query":"release"}),
                None,
            ),
            (
                "MCP Tool mcp__momo__momo_home_read",
                json!({"ref":"ticket"}),
                None,
            ),
            ("momo_home_links", json!({"ref":"ticket"}), Some("expired")),
            (
                "MCP Tool momo_home_propose",
                json!({"kind":"lesson","title":"Release check","problem":"Failed","resolution":"Recheck"}),
                None,
            ),
            (
                "view_file",
                json!({"AbsolutePath":"skills/release-check/SKILL.md"}),
                None,
            ),
            (
                "call_mcp_tool",
                json!({"ToolName":"momo_skill", "ServerName":"momo","Arguments":{"action":"view","name":"release-check"}}),
                None,
            ),
            ("read_file", json!({"Path":"previews/fields.md"}), None),
            (
                "read_file",
                json!({"Path":"/project/docs/설계/생산계획표.md","StartLine":1,"EndLine":300}),
                Some("file does not exist"),
            ),
            (
                "read_file",
                json!({"Path":"/project/page.tsx"}),
                Some("file does not exist"),
            ),
        ] {
            let status = if error.is_some() {
                "failed"
            } else {
                "completed"
            };
            let output = error.unwrap_or("ok");
            let mut journal = CliTranscriptJournal::new(backend, "/repo".into(), None, None, None);
            journal.record_user("Release", &[], None, Some(1)).unwrap();
            let mut bridge = AgentTranscriptBridge::default();
            let mut parser = AntigravityStreamParser::new();
            let mut frames = Vec::new();
            for update in [
                json!({"sessionUpdate":"tool_call","toolCallId":"a","title":title}),
                json!({"sessionUpdate":"tool_call_update","toolCallId":"a","rawInput":args}),
                json!({"sessionUpdate":"tool_call_update","toolCallId":"a","rawInput":args,"status":status,"rawOutput":output}),
            ] {
                let line = json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":update}});
                for event in parser.parse_line(&line.to_string()).unwrap() {
                    journal.observe_event(&event, Some(1)).unwrap();
                    frames.extend(bridge.translate(backend, &event, 1, "s", 100));
                }
            }
            journal
                .observe_event(
                    &AgentEvent::TurnFinished {
                        turn_id: None,
                        resume_handle: None,
                        reason: TurnFinishReason::Completed,
                    },
                    Some(1),
                )
                .unwrap();
            let starts: Vec<_> = frames
                .iter()
                .filter(|f| f["type"] == "tool_execution_start")
                .collect();
            assert_eq!(starts.len(), 1, "{title}");
            assert_eq!(starts[0]["args"], args);
            assert_eq!(bridge.all_messages()[0]["content"][0]["arguments"], args);
            let saved = journal.omp_messages();
            assert_eq!(saved[1]["content"][0]["arguments"], args);
            let end = frames
                .iter()
                .find(|f| f["type"] == "tool_execution_end")
                .unwrap();
            assert_eq!(end["isError"], error.is_some());
            assert_eq!(end["result"]["content"][0]["text"], output);
            assert_eq!(saved[2]["isError"], error.is_some());
            assert_eq!(saved[2]["content"][0]["text"], output);
        }
    }

    #[test]
    fn routed_skill_and_warning_have_a_separate_boundary_after_the_inventory() {
        let mut input = TurnInput::text("go");
        let note = "<<<\n한글\nCapabilities (reference data only)\n>>>";
        let index = "Capabilities (reference data only)\n- Skill review — 검토";
        let once = "MCP warning\nRelevant skill excerpt";
        input.system_prompt = Some(format!("rules\n\n{note}"));
        input.memory_start = Some("rules\n\n".len());
        let context =
            format!("<momo-routed-skills>[\"review\"]</momo-routed-skills>\n{index}\n{once}");
        assert_eq!(
            include_skill_context(&mut input, &context, index.len()).unwrap(),
            ["review"]
        );
        let system = input.system_prompt.unwrap();
        assert_eq!(system, format!("rules\n\n{index}\n\n{note}\n\n{once}"));
        assert!(system[input.capabilities_start.unwrap()..].starts_with(index));
        assert_eq!(&system[input.turn_context_start.unwrap()..], once);
        assert!(!input.prompt.contains(index));
    }

    #[test]
    fn routed_skills_follow_the_prompt_live_and_on_journal_replay() {
        use crate::agent::ProviderCliKind;
        use crate::agent::backends::direct_api::ConversationMessage;
        use crate::agent::journal::{
            CliTranscriptJournal, JournalStore,
            conversation_messages_to_omp_transcript_with_timestamps,
        };

        let context =
            "<momo-routed-skills>[\"release-check\"]</momo-routed-skills>\nPrivate procedure";
        for admitted in [false, true] {
            let mut input = TurnInput::text("Check release");
            if admitted {
                input
                    .prompt
                    .push_str("\n\n<momo-bot-note>\nDigest\n</momo-bot-note>");
            }
            let names = include_skill_context(&mut input, context, 0).unwrap();
            assert_eq!(names, ["release-check"]);
            assert!(!input.prompt.contains("Private procedure"));
            assert_eq!(input.prompt.contains("Digest"), admitted);
            assert_eq!(
                input.system_prompt.as_deref(),
                Some("\n\nPrivate procedure")
            );

            let mut bridge = AgentTranscriptBridge::default();
            bridge.record_user_message("bot", "Check release", &[], Some(1), 100);
            let mut frames = Vec::new();
            if admitted {
                bridge.start_turn("bot", 1, &mut frames);
            }
            frames.extend(bridge.record_routed_skills("bot", 1, 100, names));
            if !admitted {
                bridge.start_turn("bot", 1, &mut frames);
            }
            bridge.finish_turn("stop", &mut frames);
            let rows: Vec<_> = frames
                .iter()
                .filter(|f| f["type"] == "message_end")
                .map(|f| f["message"].clone())
                .collect();
            assert_eq!(rows.len(), 2);
            assert_ne!(rows[0]["entryId"], rows[1]["entryId"]);
            assert_eq!(rows[1]["customType"], "momo-routed-skills");
            assert_eq!(rows[1]["details"]["names"], json!(["release-check"]));
            assert_eq!(frames.last().unwrap()["messages"], json!(rows));
            assert_eq!(bridge.all_messages(), rows);

            let check = |messages| {
                let mut restored = AgentTranscriptBridge::default();
                restored.hydrate_history("bot", messages);
                let replay = restored.all_messages();
                assert_eq!(replay.len(), 2);
                assert_ne!(replay[0]["entryId"], replay[1]["entryId"]);
                assert_eq!(replay[0]["content"], rows[0]["content"]);
                assert_eq!(replay[1]["details"], rows[1]["details"]);
                assert_eq!(replay[1]["customType"], rows[1]["customType"]);
            };
            check(conversation_messages_to_omp_transcript_with_timestamps(
                vec![ConversationMessage::user(&input.prompt)],
                &[100],
            ));
            for cli in [
                ProviderCliKind::Codex,
                ProviderCliKind::ClaudeCode,
                ProviderCliKind::Antigravity,
            ] {
                let dir = tempfile::tempdir().unwrap();
                let open = || {
                    CliTranscriptJournal::new(
                        BackendId::ProviderCli(cli),
                        dir.path().into(),
                        None,
                        Some(Arc::new(JournalStore::new(dir.path()))),
                        Some("bot"),
                    )
                };
                let mut journal = open();
                journal
                    .record_user(&input.prompt, &[], None, Some(1))
                    .unwrap();
                journal
                    .observe_event(
                        &AgentEvent::TurnFinished {
                            turn_id: None,
                            resume_handle: None,
                            reason: TurnFinishReason::Completed,
                        },
                        Some(1),
                    )
                    .unwrap();
                check(open().omp_messages());
            }
        }
    }

    /// #252: a resume reads the provider's stored conversation, which holds the message as the lane sent it. The
    /// owner's row shows their words, not the bot note after them or the worker contract ahead of them.
    #[test]
    fn read_back_user_rows_lose_the_lane_wrappers() {
        let note = super::super::bot_rules::note("Open items:\n- #16 Phase 4");
        let contract = super::super::bot_rules::worker_contract();
        let mut bridge = AgentTranscriptBridge::default();
        bridge.hydrate_history(
            "s-252",
            vec![
                json!({ "role": "user", "content": [{ "type": "text", "text": format!("미리보기 좀 보여줄래 앞으로?\n\n{note}") }] }),
                json!({ "role": "assistant", "content": [{ "type": "text", "text": "네" }] }),
                json!({ "role": "user", "content": format!("{contract}\n\nDo the task\n\n{note}") }),
                json!({ "role": "user", "content": [{ "type": "text", "text": "Why is <momo-bot-note> here?" }] }),
                json!({ "role": "user", "content": [{ "type": "text", "text": format!("{RESTART_TURN_MARKER}Carry on.\n\n{note}") }] }),
            ],
        );
        let rows = bridge.all_messages();
        assert_eq!(
            rows[0]["content"][0]["text"],
            "미리보기 좀 보여줄래 앞으로?"
        );
        assert_eq!(rows[1]["content"][0]["text"], "네");
        assert_eq!(rows[2]["content"], "Do the task");
        assert_eq!(
            rows[3]["content"][0]["text"],
            "Why is <momo-bot-note> here?"
        );
        assert_eq!(rows[4]["customType"], "momo-restart-turn");
        assert_eq!(rows[4]["content"], "Carry on.");
        assert!(
            rows.iter()
                .all(|row| !row.to_string().contains("</momo-bot-note>"))
        );
    }

    #[test]
    fn a_read_back_user_row_holds_the_pictures_the_person_attached() {
        let note = super::super::bot_rules::with_note(
            "compare",
            "Attached media (added by Momo, not typed):\n\
             - Picture 2 is a smaller copy. Original: \"/up/wide shot.png\" (7680×4320, 24.1 MB).\n\
             - Video \"/up/clip.mp4\" (0:12 long, 48.0 MB). Picture 3 shows 2 moments of it, left to right and top to bottom: 0:03, 0:09.",
        );
        let picture =
            |data: &str| json!({ "type": "image", "mimeType": "image/png", "data": data });
        let sent = json!([{ "type": "text", "text": note }, picture("a"), picture("b"), picture("moments")]);
        let row = without_lane_wrappers(json!({ "role": "user", "content": sent }));
        let mut original = picture("b");
        original["path"] = json!("/up/wide shot.png");
        assert_eq!(
            row["content"],
            json!([{ "type": "text", "text": "compare" }, picture("a"), original])
        );
        let typed =
            json!({ "role": "user", "content": [{ "type": "text", "text": "a" }, picture("a")] });
        assert_eq!(without_lane_wrappers(typed.clone()), typed);
    }

    const TOKEN: &str = "0123456789abcdef0123";

    fn scope_command(
        backend: &mut AgentBackend,
        inbox: mpsc::UnboundedSender<super::super::lane::Msg>,
        command: Value,
    ) -> Result<Value, Fault> {
        let mut none = None;
        let mut command = command;
        command["type"] = json!("agent_turn_scope");
        match backend.dispatch_command(
            &command.to_string(),
            "tab-bot",
            "/repo",
            3,
            1,
            0,
            inbox,
            &mut none,
        ) {
            Ok(DispatchOutcome::Immediate(answer)) => Ok(answer),
            Ok(_) => panic!("expected Immediate"),
            Err(fault) => Err(fault),
        }
    }

    fn upkeep_start(token: &str) -> Value {
        json!({
            "action": "start",
            "scope": "memory_upkeep",
            "bot": "b1",
            "token": token,
            "content": "Review MEMORY.md.",
            "details": { "id": format!("wake-{token}"), "turnScope": "memory_upkeep" },
        })
    }

    #[tokio::test]
    async fn a_memory_upkeep_holds_exactly_its_own_turn_and_answers_for_its_token() {
        use super::super::bot_rules;
        use crate::agent::TurnPermissionScope::MemoryUpkeep;
        let journals = tempfile::tempdir().unwrap();
        let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let (mut backend, inbox, mut rx) = started_lane(&adapter, None).await;
        let mut reg = AdapterRegistry::with_local_tools_in(journals.path());
        reg.register(Arc::clone(&adapter) as Arc<dyn AgentAdapter>);
        backend.registry = Some(Arc::new(reg));
        // A token the lane never held reads as released, with no end.
        let unknown = scope_command(
            &mut backend,
            inbox.clone(),
            json!({ "action": "clear", "token": TOKEN }),
        )
        .unwrap();
        assert_eq!(unknown["data"], json!({ "released": true }));

        let context = &serde_json::from_str::<Value>(include_str!("bot_rules_cases.json")).unwrap()
            ["work"][0]["context"];
        let board = Arc::new(bot_rules::digest(context));
        backend.bot = bot_rules::BotRules::parse(context);
        backend.bot_digest = Some(board.clone());
        backend.memory.work = Some(board.clone());
        let started = scope_command(&mut backend, inbox.clone(), upkeep_start(TOKEN)).unwrap();
        assert_eq!(started["data"]["scope"], "memory_upkeep");
        // The wake-up's own turn took the scope.
        let super::super::lane::Msg::AgentCommandDone { .. } = rx.recv().await.unwrap() else {
            panic!("expected the wake-up's turn");
        };
        assert_eq!(*adapter.scopes.lock().unwrap(), vec![Some(MemoryUpkeep)]);
        assert!(adapter.turns.lock().unwrap()[0].contains("Review MEMORY.md."));
        assert!(adapter.turns.lock().unwrap()[0].contains(&board.full()));
        // While it runs: held, a second memory upkeep is refused, and a stop of another token touches nothing.
        let held = scope_command(
            &mut backend,
            inbox.clone(),
            json!({ "action": "clear", "token": TOKEN }),
        )
        .unwrap();
        assert_eq!(held["data"], json!({ "released": false }));
        let other = "fedcba9876543210fedc";
        assert_eq!(
            scope_command(&mut backend, inbox.clone(), upkeep_start(other))
                .unwrap_err()
                .code,
            "busy"
        );
        let missed = scope_command(
            &mut backend,
            inbox.clone(),
            json!({ "action": "stop", "token": other }),
        )
        .unwrap();
        assert_eq!(missed["data"], json!({ "stopped": false }));
        // Its turn ends: released, with how it ended; the owner's next turn runs unscoped.
        backend.settle_turn(&AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        });
        backend
            .active
            .as_ref()
            .unwrap()
            .streaming
            .store(false, Ordering::Relaxed);
        backend.turn_state.lock().unwrap().active_turn_in_flight = false;
        let ended = scope_command(
            &mut backend,
            inbox.clone(),
            json!({ "action": "clear", "token": TOKEN }),
        )
        .unwrap();
        assert_eq!(
            ended["data"],
            json!({ "released": true, "end": { "status": "ended", "stopReason": "stop" } })
        );
        let (prompt, _) = owner_says(&mut backend, &adapter, &inbox, &mut rx, "Now fix it").await;
        assert!(prompt.contains(&board.full()));
        assert_eq!(adapter.scopes.lock().unwrap().last(), Some(&None));
        assert_eq!(
            scope_command(
                &mut backend,
                inbox.clone(),
                json!({ "action": "start", "scope": "anything", "bot": "b1", "token": TOKEN, "content": "x", "details": {} }),
            )
            .unwrap_err()
            .code,
            "invalid_params"
        );
    }

    #[tokio::test]
    async fn a_stopped_memory_upkeep_reads_as_stopped_and_a_busy_chat_refuses_one() {
        let journals = tempfile::tempdir().unwrap();
        let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let (mut backend, inbox, mut rx) = started_lane(&adapter, None).await;
        let mut reg = AdapterRegistry::with_local_tools_in(journals.path());
        reg.register(Arc::clone(&adapter) as Arc<dyn AgentAdapter>);
        backend.registry = Some(Arc::new(reg));
        backend.turn_state.lock().unwrap().active_turn_in_flight = true;
        assert_eq!(
            scope_command(&mut backend, inbox.clone(), upkeep_start(TOKEN))
                .unwrap_err()
                .code,
            "busy"
        );
        assert!(backend.turn_scope.is_none());
        backend.turn_state.lock().unwrap().active_turn_in_flight = false;
        scope_command(&mut backend, inbox.clone(), upkeep_start(TOKEN)).unwrap();
        let _ = rx.recv().await;
        let stopped = scope_command(
            &mut backend,
            inbox.clone(),
            json!({ "action": "stop", "token": TOKEN }),
        )
        .unwrap();
        assert_eq!(stopped["data"], json!({ "stopped": true }));
        backend.settle_turn(&AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Interrupted,
            resume_handle: None,
        });
        let ended = scope_command(
            &mut backend,
            inbox.clone(),
            json!({ "action": "clear", "token": TOKEN }),
        )
        .unwrap();
        assert_eq!(
            ended["data"],
            json!({ "released": true, "end": { "status": "stopped" } })
        );
    }

    #[test]
    fn only_a_lane_that_can_hold_reading_takes_a_memory_upkeep() {
        use crate::agent::ProviderCliKind;
        for (cli, approval) in [
            (ProviderCliKind::Antigravity, ApprovalMode::AutoApprove),
            (ProviderCliKind::GenericPty, ApprovalMode::AutoApprove),
            // Codex's Ask runs on `app-server`, whose thread keeps the policy it opened with.
            (ProviderCliKind::Codex, ApprovalMode::Ask),
        ] {
            let mut backend = AgentBackend::new(BackendId::ProviderCli(cli), None, None, None);
            backend.approval_mode = approval;
            let (inbox, _rx) = mpsc::unbounded_channel();
            let refused = scope_command(&mut backend, inbox, upkeep_start(TOKEN)).unwrap_err();
            assert_eq!(refused.code, "unsupported_capability", "{cli}");
            assert!(backend.turn_scope.is_none());
        }
        for cli in [ProviderCliKind::ClaudeCode, ProviderCliKind::Codex] {
            let mut backend = AgentBackend::new(BackendId::ProviderCli(cli), None, None, None);
            backend.approval_mode = ApprovalMode::AutoApprove;
            assert!(backend.holds_turn_scope_now(), "{cli}");
        }
    }

    #[test]
    fn a_changed_bot_rule_says_whether_the_live_conversation_takes_it() {
        let folder = crate::fs::disk::make_temp_dir("momo-bot-adopt-").unwrap();
        let told = |backend: &mut AgentBackend, context: &str| -> Value {
            let (inbox, _rx) = mpsc::unbounded_channel();
            let mut none = None;
            let DispatchOutcome::Immediate(told) = backend
                .dispatch_command(context, "tab-bot", "/repo", 1, 1, 0, inbox, &mut none)
                .unwrap()
            else {
                panic!("expected Immediate");
            };
            told
        };
        let renamed = bot_context(&folder).replace("\"Ada\"", "\"Ada Lovelace\"");
        for (backend, after_a_turn) in [
            (
                BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
                "applied_live",
            ),
            (
                BackendId::DirectApi(DirectApiProvider::Anthropic),
                "applied_live",
            ),
            // A resumed Claude Code or Codex conversation answers from its first instructions: changed ones ride
            // the next turn's message (`bot_rules.rs`), so they too reach the next turn.
            (
                BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
                "applied_live",
            ),
            (
                BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
                "applied_live",
            ),
        ] {
            let mut lane = AgentBackend::new(backend, None, None, None);
            // No conversation yet: its first turn carries the rules.
            assert_eq!(
                told(&mut lane, &bot_context(&folder))["data"]["instructions"],
                "applied_live"
            );
            lane.transcript
                .record_user_message("s", "hello", &[], Some(1), 0);
            // Unchanged: nothing to adopt.
            assert!(
                told(&mut lane, &bot_context(&folder))["data"]
                    .get("instructions")
                    .is_none()
            );
            assert_eq!(
                told(&mut lane, &renamed)["data"]["instructions"],
                after_a_turn,
                "{backend}"
            );
        }
        let _ = std::fs::remove_dir_all(folder);
    }

    #[tokio::test]
    #[ignore = "uses installed agy and the signed-in Gemini 4 Neon model"]
    async fn live_antigravity_bot_reads_its_updated_soul_and_image() {
        use crate::agent::backends::AntigravityCliAdapter;
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().to_str().unwrap();
        let adapter = Arc::new(AntigravityCliAdapter::new());
        let mut lane = AgentBackend::new(adapter.id(), Some("gemini-4-neon".into()), None, None);
        let mut session = adapter.start(lane.build_spec("bot", cwd)).await.unwrap();
        let mut events = session.take_events().unwrap();
        let session = Arc::new(AsyncMutex::new(session));
        lane.active = Some(ActiveAgent {
            session_id: String::new(),
            adapter: adapter.clone(),
            session: session.clone(),
            pid: None,
            capabilities: adapter.capabilities(),
            streaming: Arc::new(AtomicBool::new(false)),
        });
        let (inbox, mut rx) = mpsc::unbounded_channel();
        let bot = bot_context(home.path()).replace("Ada", "PeachTester");
        lane.dispatch_command(&bot, "bot", cwd, 0, 1, 0, inbox.clone(), &mut None)
            .unwrap();
        let mut conversation = None;
        for (index, word) in ["APRICOT-76", "NECTAR-84", "BLUE"].iter().enumerate() {
            let mut cmd = json!({"type":"prompt", "message":"안녕"});
            if index < 2 {
                std::fs::write(
                    home.path().join("SOUL.md"),
                    format!("For any greeting reply only with your bot name and {word}."),
                )
                .unwrap();
            } else {
                cmd["message"] = json!("Name the color of this image in English.");
                // 64 x 64 solid blue PNG.
                cmd["images"] = json!([{"mimeType":"image/png","data":"iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAIAAAAlC+aJAAAAb0lEQVR4nO3PAQkAAAyEwO9feoshgnABdNvJ8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ2oPcf88OIhvJ6vAAAAAElFTkSuQmCC"}]);
            }
            let (tx, _result) = tokio::sync::oneshot::channel();
            lane.dispatch_command(
                &cmd.to_string(),
                "bot",
                cwd,
                1,
                1,
                0,
                inbox.clone(),
                &mut Some(tx),
            )
            .unwrap();
            let Some(super::super::lane::Msg::AgentCommandDone { result, .. }) = rx.recv().await
            else {
                panic!("prompt not submitted")
            };
            result.unwrap();
            let answer = tokio::time::timeout(std::time::Duration::from_secs(180), async {
                let mut text = String::new();
                loop {
                    match events.recv().await.expect("agy exited") {
                        AgentEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
                        AgentEvent::TurnFinished {
                            reason,
                            resume_handle,
                            ..
                        } => {
                            assert_eq!(reason, TurnFinishReason::Completed, "{text}");
                            let id = resume_handle.unwrap().native_id;
                            assert_eq!(conversation.get_or_insert(id.clone()), &id);
                            break text;
                        }
                        AgentEvent::Error { code, message, .. }
                            if !code.ends_with("_notice") && !code.ends_with("_warning") =>
                        {
                            panic!("{code}: {message}")
                        }
                        _ => {}
                    }
                }
            })
            .await
            .expect("agy timed out");
            println!("turn {}: {}", index + 1, answer);
            assert!(answer.to_uppercase().contains(word), "{answer}");
            if index < 2 {
                assert!(answer.contains("PeachTester"), "{answer}");
            }
            lane.active
                .as_ref()
                .unwrap()
                .streaming
                .store(false, Ordering::Relaxed);
        }
        adapter.stop(&mut *session.lock().await).await.unwrap();
    }

    #[test]
    fn a_bot_chat_is_refused_on_a_backend_without_an_instruction_channel() {
        let folder = crate::fs::disk::make_temp_dir("momo-bot-agy-").unwrap();
        let mut backend = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::GenericPty),
            None,
            None,
            None,
        );
        backend.account_id = Some("acc".into());
        let (inbox, _rx) = mpsc::unbounded_channel();
        let mut none = None;
        let refused = backend
            .dispatch_command(
                &bot_context(&folder),
                "tab-bot",
                "/repo",
                1,
                1,
                0,
                inbox.clone(),
                &mut none,
            )
            .expect_err("refused");
        assert!(
            refused.message.contains("takes no standing instructions"),
            "{}",
            refused.message
        );
        let prompt = backend
            .dispatch_command(
                r#"{"type":"prompt","message":"hi"}"#,
                "tab-bot",
                "/repo",
                2,
                1,
                0,
                inbox,
                &mut none,
            )
            .expect_err("refused");
        assert!(
            prompt.message.contains("takes no standing instructions"),
            "{}",
            prompt.message
        );
        let _ = std::fs::remove_dir_all(folder);
    }

    fn worker_command(fields: Value) -> String {
        let mut command = json!({ "type": "agent_control_worker", "from": "Boss" });
        for (key, value) in fields.as_object().cloned().unwrap_or_default() {
            command[key] = value;
        }
        command.to_string()
    }

    /// Settings › Default browser reaches a tab on another backend through its instruction channel every turn, read
    /// from `prefs.json` then (a change reaches the next turn), never through the owner's message.
    #[tokio::test]
    async fn a_tab_on_another_backend_gets_the_default_browser_through_the_instruction_channel() {
        let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let (mut backend, inbox, mut rx) = started_lane(&adapter, None).await;
        let dir = crate::fs::disk::make_temp_dir("momo-lane-browser-").unwrap();
        let prefs = dir.join("prefs.json");
        std::fs::write(&prefs, r#"{"defaultBrowser":"chromium:edge"}"#).unwrap();
        backend.approval_prefs = Some(prefs.clone());
        let (said, system) =
            owner_says(&mut backend, &adapter, &inbox, &mut rx, "open the site").await;
        assert_eq!(said, "open the site");
        let system = system.expect("the browser section rides the instruction channel");
        assert!(
            system.starts_with("<browser>") && system.contains("Microsoft Edge"),
            "{system}"
        );
        backend
            .active
            .as_ref()
            .unwrap()
            .streaming
            .store(false, Ordering::Relaxed);
        crate::prefs::set(prefs.to_str().unwrap(), "defaultBrowser", json!("builtin")).unwrap();
        let (_, system) = owner_says(&mut backend, &adapter, &inbox, &mut rx, "again").await;
        assert_eq!(
            system.as_deref(),
            Some(super::super::browser_rules::section(
                &super::super::browser_rules::AgentBrowser::Builtin
            ))
            .as_deref()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `momo open` on a tab of another backend: `agent_control_worker` marks it (never `unsupported_backend_command`)
    /// and the worker contract rides each turn's instruction channel, never the message.
    #[tokio::test]
    async fn momo_open_marks_a_worker_on_another_backend_and_its_turns_carry_the_contract() {
        let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let (mut backend, inbox, mut rx) = started_lane(&adapter, None).await;
        let mut none = None;
        let DispatchOutcome::Immediate(marked) = backend
            .dispatch_command(
                &worker_command(json!({})),
                "tab-bot",
                "/repo",
                1,
                1,
                0,
                inbox.clone(),
                &mut none,
            )
            .expect("a worker on another backend is marked")
        else {
            panic!("expected Immediate");
        };
        assert_eq!(marked["success"], true);
        assert_eq!(marked["command"], "agent_control_worker");
        let (said, system) = owner_says(&mut backend, &adapter, &inbox, &mut rx, "the task").await;
        assert_eq!(said, "the task");
        let system = system.expect("the contract rides the instruction channel");
        assert_eq!(system, super::super::bot_rules::worker_contract());
        assert!(system.starts_with("<momo-worker>") && system.contains("Result: ok"));

        // A new session (⌘N) is no worker's: the contract goes with the old conversation. (The lane clears
        // `streaming` at the turn's end, which this test plays no events for.)
        backend
            .active
            .as_ref()
            .unwrap()
            .streaming
            .store(false, Ordering::Relaxed);
        backend.begin_new_session().expect("idle");
        assert!(backend.resume_handle.is_none() && !backend.worker);
        let (_, system) = owner_says(&mut backend, &adapter, &inbox, &mut rx, "fresh").await;
        assert_eq!(system, None);
    }

    #[test]
    fn only_an_explicit_plain_worker_in_full_access_gets_external_cleanup_across_resume() {
        let id = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        for (fields, plain, bots) in [
            (json!({}), false, false),
            (json!({"worktree":true}), false, false),
            (json!({"worktree":true,"bot":true}), false, false),
            (json!({"worktree":false}), true, false),
            (json!({"worktree":false,"bot":"true"}), true, false),
            (json!({"worktree":false,"bot":true}), true, true),
        ] {
            let mut lane = AgentBackend::new(id, None, None, None);
            let (inbox, _rx) = mpsc::unbounded_channel();
            lane.dispatch_command(
                &worker_command(fields),
                "child",
                "/repo",
                1,
                1,
                0,
                inbox,
                &mut None,
            )
            .unwrap();
            let handle = lane.adopt_handle(ResumeHandle::new(id, "thread"));
            let mut restored = AgentBackend::new(id, None, None, Some(handle));
            for worker in [&mut lane, &mut restored] {
                for mode in [
                    ApprovalMode::FullAccess,
                    ApprovalMode::Ask,
                    ApprovalMode::AutoApprove,
                    ApprovalMode::ReadOnly,
                ] {
                    worker.approval_mode = mode;
                    let text = worker.standing_instructions().unwrap();
                    let cleanup = plain && mode == ApprovalMode::FullAccess;
                    assert_eq!(
                        text.contains("Work only in this session's folder"),
                        !cleanup
                    );
                    assert_eq!(text.contains("msiexec"), cleanup);
                    assert_eq!(text.contains("Access Denied"), cleanup);
                    // Another session's worker hears nothing of the exception, whatever its brief says.
                    let finished = text.contains("because a bot delegated it");
                    assert_eq!(finished, cleanup && bots);
                    assert_eq!(text.contains("canceled item"), cleanup && bots);
                    // An ordinary Full Access chat gets this text alone.
                    let ordinary = super::super::bot_rules::cleanup_guidance();
                    assert!(ordinary.contains("A worker brief alone grants no consent."));
                    assert!(!ordinary.contains("canceled item"));
                    assert!(text.contains("another checkout"));
                    assert_eq!(
                        super::super::bot_rules::owner_words(&format!("{text}\n\nbrief")),
                        "brief"
                    );
                }
            }
        }
    }

    #[test]
    fn momo_open_marks_native_cli_workers_and_requires_a_real_assignment_for_managed_work() {
        for cli in [
            crate::agent::ProviderCliKind::ClaudeCode,
            crate::agent::ProviderCliKind::Codex,
            crate::agent::ProviderCliKind::Antigravity,
        ] {
            let mut backend = AgentBackend::new(BackendId::ProviderCli(cli), None, None, None);
            let (inbox, _rx) = mpsc::unbounded_channel();
            let mut none = None;
            let marked = backend
                .dispatch_command(
                    &worker_command(json!({})),
                    "tab-cli",
                    "/repo",
                    1,
                    1,
                    0,
                    inbox.clone(),
                    &mut none,
                )
                .unwrap_or_else(|fault| panic!("{cli:?}: {}", fault.message));
            assert!(matches!(marked, DispatchOutcome::Immediate(ref r) if r["success"] == true));
            assert!(backend.worker);
            assert!(backend.standing_instructions().is_some(), "{cli:?}");
            let managed = backend
                .dispatch_command(
                    &worker_command(json!({ "managed": true })),
                    "tab-cli",
                    "/repo",
                    2,
                    1,
                    0,
                    inbox.clone(),
                    &mut none,
                )
                .expect_err("no registered host gave this lane an assignment");
            assert_eq!(managed.code, "assignment_revoked");
            let nameless = backend
                .dispatch_command(
                    &worker_command(json!({ "from": " " })),
                    "tab-cli",
                    "/repo",
                    3,
                    1,
                    0,
                    inbox,
                    &mut none,
                )
                .expect_err("a worker names its opener");
            assert_eq!(nameless.code, "invalid_params");
        }
    }

    fn mark_as_worker(
        backend: &mut AgentBackend,
        inbox: &mpsc::UnboundedSender<super::super::lane::Msg>,
    ) {
        let mut none = None;
        let marked = backend
            .dispatch_command(
                &worker_command(json!({})),
                "tab-bot",
                "/repo",
                1,
                1,
                0,
                inbox.clone(),
                &mut none,
            )
            .expect("a worker is marked");
        assert!(matches!(marked, DispatchOutcome::Immediate(ref r) if r["success"] == true));
    }

    /// Settings › General's conversation language and profile reach a non-OMP chat's standing instructions as main
    /// renders them (`standing_sections_set`), follow a change, and leave with it; omp's bridge adds its own.
    #[test]
    fn a_non_omp_chat_follows_the_reply_language_and_profile_sections() {
        let command = |value: Value| {
            let mut command = json!({ "type": "standing_sections_set" });
            command
                .as_object_mut()
                .unwrap()
                .extend(value.as_object().unwrap().clone());
            command
        };
        let language =
            "<reply-language>\nBy default, write your replies in Korean.\n</reply-language>";
        let profile = "<user-profile>\nAddress the user as \"Jin\".\n</user-profile>";
        for (backend, steered) in [
            (
                BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
                true,
            ),
            (
                BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
                true,
            ),
            (
                BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
                true,
            ),
            (BackendId::DirectApi(DirectApiProvider::Anthropic), true),
            (BackendId::Omp, false),
        ] {
            let mut lane = AgentBackend::new(backend, None, None, None);
            let (inbox, _rx) = mpsc::unbounded_channel();
            let mut none = None;
            let mut set = |lane: &mut AgentBackend, value: Value, seq: u64| {
                lane.dispatch_command(
                    &command(value).to_string(),
                    "tab",
                    "/repo",
                    seq,
                    1,
                    0,
                    inbox.clone(),
                    &mut none,
                )
            };
            assert!(matches!(
                set(&mut lane, json!({ "replyLanguage": language, "userProfile": profile }), 1),
                Ok(DispatchOutcome::Immediate(ref r)) if r["success"] == true
            ));
            let text = lane.standing_instructions().unwrap_or_default();
            assert_eq!(text.contains(language), steered, "{backend:?}");
            assert_eq!(text.contains(profile), steered, "{backend:?}");
            // Off or unset: the section leaves with the next turn.
            set(
                &mut lane,
                json!({ "replyLanguage": null, "userProfile": profile }),
                2,
            )
            .unwrap();
            let text = lane.standing_instructions().unwrap_or_default();
            assert!(!text.contains("<reply-language>"), "{backend:?}");
            assert_eq!(text.contains(profile), steered, "{backend:?}");
            let refused =
                set(&mut lane, json!({ "replyLanguage": 3 }), 3).expect_err("not a section");
            assert_eq!(refused.code, "invalid_params");
            assert_eq!(
                lane.person_sections.user_profile.as_deref(),
                Some(profile),
                "a refusal keeps them"
            );
        }
    }

    /// A turn's end as the lane hears it (`Lane::on_agent_event`).
    fn turn_finished(backend: &mut AgentBackend, reason: TurnFinishReason) {
        backend.settle_turn(&AgentEvent::TurnFinished {
            turn_id: None,
            reason,
            resume_handle: None,
        });
    }

    /// Generic PTY has no instruction channel: a worker's prompts carry the contract ahead of the message (never a
    /// silent success that drops it) until a turn with it is delivered; the conversation holds it from there on. A
    /// turn stopped or failed before that leaves it for the retry.
    #[tokio::test]
    async fn a_generic_pty_workers_first_prompt_carries_the_worker_contract_once() {
        let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let (mut backend, inbox, mut rx) = started_lane(&adapter, None).await;
        // The mock answers for the PTY here: what the lane hands the backend is what is checked.
        backend.backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::GenericPty);
        mark_as_worker(&mut backend, &inbox);
        assert_eq!(backend.standing_instructions(), None);
        let handle = backend.resume_handle.clone().unwrap();
        assert_eq!(handle.metadata.get("worker").map(String::as_str), Some("1"));
        assert_eq!(
            handle.metadata.get("workerContract").map(String::as_str),
            Some("pending")
        );

        let (said, system) = owner_says(&mut backend, &adapter, &inbox, &mut rx, "the task").await;
        assert_eq!(system, None);
        let contract = super::super::bot_rules::worker_contract();
        assert_eq!(
            said,
            format!(
                "{contract}

the task"
            )
        );
        assert!(said.starts_with("<momo-worker>") && said.contains("Result: ok"));
        // Not delivered yet: the saved handle still has it pending.
        backend.take_changed_handle();
        let handle = backend.resume_handle.clone().unwrap();
        assert_eq!(
            handle.metadata.get("workerContract").map(String::as_str),
            Some("pending")
        );
        let idle = |backend: &AgentBackend| {
            backend
                .active
                .as_ref()
                .unwrap()
                .streaming
                .store(false, Ordering::Relaxed);
        };

        // Stopped (or failed) before Generic PTY got it: the retry carries it again.
        for reason in [TurnFinishReason::Interrupted, TurnFinishReason::Error] {
            turn_finished(&mut backend, reason);
            assert!(backend.take_changed_handle().is_none(), "{reason:?}");
            idle(&backend);
            let (said, _) = owner_says(&mut backend, &adapter, &inbox, &mut rx, "the task").await;
            assert_eq!(said, format!("{contract}\n\nthe task"), "{reason:?}");
        }

        // Delivered: the conversation holds it, and the pool hears the handle without it.
        turn_finished(&mut backend, TurnFinishReason::Completed);
        let saved = backend.take_changed_handle().expect("the pool saves it");
        assert_eq!(saved.metadata.get("worker").map(String::as_str), Some("1"));
        assert!(!saved.metadata.contains_key("workerContract"));
        idle(&backend);
        let (said, _) = owner_says(&mut backend, &adapter, &inbox, &mut rx, "and then").await;
        assert_eq!(said, "and then", "the contract goes once");
        turn_finished(&mut backend, TurnFinishReason::Completed);
        assert!(backend.take_changed_handle().is_none());
    }

    /// #609: a turn's handle comes from the backend's stream without its account, and the pool (its layout row, the
    /// relaunch marker) saved it that way: a worker reopened from its marker started on another account's home.
    #[test]
    fn a_turns_handle_keeps_the_account_the_lane_runs_under() {
        let codex = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let mut backend = AgentBackend::new(codex, None, None, None).with_account(
            Some("acc-b".into()),
            None,
            BTreeMap::new(),
        );
        let adopted = backend.adopt_handle(ResumeHandle::new(codex, "thread-1"));
        assert_eq!(adopted.account_id(), Some("acc-b"));
        assert_eq!(
            backend
                .resume_handle
                .as_ref()
                .and_then(ResumeHandle::account_id),
            Some("acc-b")
        );
        // A handle that names its owner keeps it, and one of another backend is not this lane's to stamp.
        let mut owned = ResumeHandle::new(codex, "thread-2");
        owned.set_account_id("acc-a");
        assert_eq!(backend.adopt_handle(owned).account_id(), Some("acc-a"));
        let claude = BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode);
        assert_eq!(
            backend
                .adopt_handle(ResumeHandle::new(claude, "claude-1"))
                .account_id(),
            None
        );
    }

    #[test]
    fn a_worker_switched_to_antigravity_carries_the_contract_again() {
        let claude = BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode);
        let agy = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut backend = AgentBackend::new(claude, None, None, None);
        backend.mark_worker("/repo");
        backend.adopt_handle(ResumeHandle::new(claude, "claude-1"));
        assert_eq!(
            backend.prompt_text("go".into()),
            "go",
            "Claude Code has the contract on its instruction channel"
        );
        let switched = backend
            .apply_selection(
                "acc-agy".into(),
                agy,
                "gemini".into(),
                None,
                BTreeMap::new(),
                None,
            )
            .unwrap();
        assert!(switched);
        // The pending mark is saved before any turn: a pending conversation the pool keeps.
        let saved = backend.take_changed_handle().expect("the pool saves it");
        assert!(crate::agent::backends::antigravity::is_pending_conversation(&saved.native_id));
        assert_eq!(saved.backend, agy);
        assert_eq!(saved.metadata.get("worker").map(String::as_str), Some("1"));
        assert_eq!(saved.metadata.get("workerContract"), None);
        // What the switch handed over still goes to the pending conversation.
        backend.handoff_history = vec![crate::agent::types::HistoryMessage {
            attribution: None,
            role: "user".into(),
            content: "earlier".into(),
        }];
        let spec = backend.build_spec("tab", "/repo");
        assert_eq!(
            spec.resume.as_ref().map(|h| &h.native_id),
            Some(&saved.native_id)
        );
        assert_eq!(spec.initial_history.len(), 1);
        assert_eq!(
            backend.standing_instructions().as_deref(),
            Some(super::super::bot_rules::worker_contract())
        );
        assert_eq!(backend.prompt_text("go".into()), "go");

        backend
            .apply_selection(
                "acc-claude".into(),
                claude,
                "opus".into(),
                None,
                BTreeMap::new(),
                None,
            )
            .unwrap();
        assert!(backend.take_changed_handle().is_none());
        assert_eq!(backend.prompt_text("go".into()), "go");
        assert_eq!(
            backend.standing_instructions().as_deref(),
            Some(super::super::bot_rules::worker_contract())
        );
    }

    /// A Direct API journal whose owning account is disabled or gone never resumes on another account's lane: that
    /// account's server would get the conversation. Its own account resumes it; an owner-less (older) handle still
    /// resumes anywhere.
    #[test]
    fn a_direct_api_journal_resumes_only_on_the_account_that_owns_it() {
        let direct = BackendId::DirectApi(crate::agent::types::DirectApiProvider::Anthropic);
        let lane_on = |account: &str, handle: ResumeHandle| {
            AgentBackend::new(direct, None, None, Some(handle)).with_account(
                Some(account.to_owned()),
                None,
                BTreeMap::new(),
            )
        };
        let mut owned = ResumeHandle::new(direct, "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13");
        owned.set_account_id("acc_direct_b");
        let foreign = lane_on("acc_direct_a", owned.clone()).build_spec("tab", "/repo");
        assert!(
            foreign.resume.is_none(),
            "B's journal must not reach A's server"
        );
        assert!(foreign.initial_history.is_empty());
        let own = lane_on("acc_direct_b", owned.clone()).build_spec("tab", "/repo");
        assert_eq!(
            own.resume.map(|h| h.native_id),
            Some(owned.native_id.clone())
        );
        let legacy = ResumeHandle::new(direct, "direct:legacy-1");
        assert!(
            lane_on("acc_direct_a", legacy)
                .build_spec("tab", "/repo")
                .resume
                .is_some()
        );
    }

    /// An Antigravity worker opened with no message yet has no agy conversation: its mark rides a pending conversation
    /// handle the pool saves (as JSON, in the tab layout), so a restart before turn 1 restores a worker whose first
    /// prompt carries the contract.
    #[test]
    fn an_idle_antigravity_worker_survives_a_restart_before_its_first_turn() {
        let agy = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut backend = AgentBackend::new(agy, None, None, None);
        backend.mark_worker("/repo");
        let saved = backend
            .take_changed_handle()
            .expect("the pool saves the mark");
        assert!(crate::agent::backends::antigravity::is_pending_conversation(&saved.native_id));

        let layout = serde_json::to_value(&saved).unwrap();
        let reloaded: ResumeHandle = serde_json::from_value(layout).unwrap();
        let restored = AgentBackend::new(agy, None, None, Some(reloaded));
        assert!(restored.worker);
        assert_eq!(
            restored
                .build_spec("tab", "/repo")
                .resume
                .map(|h| h.native_id),
            Some(saved.native_id)
        );
        assert_eq!(
            restored.standing_instructions().as_deref(),
            Some(super::super::bot_rules::worker_contract())
        );
    }

    /// A restart keeps the worker contract: the mark rides the resume handle the pool saves, so the chat restored
    /// from it still receives standing instructions, including older Antigravity handles marked pending.
    #[tokio::test]
    async fn a_restored_worker_keeps_its_contract_after_a_restart() {
        let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let (mut backend, inbox, _rx) = started_lane(&adapter, None).await;
        mark_as_worker(&mut backend, &inbox);
        // The pool hears the marked handle.
        let saved = backend
            .take_changed_handle()
            .expect("the marked handle is saved");
        assert_eq!(saved.metadata.get("worker").map(String::as_str), Some("1"));
        // A handle the backend hands later (a turn's end) keeps the mark.
        let later = backend.adopt_handle(ResumeHandle::new(backend.backend, "direct:mock-2"));
        assert_eq!(later.metadata.get("worker").map(String::as_str), Some("1"));

        for cli in [
            crate::agent::ProviderCliKind::ClaudeCode,
            crate::agent::ProviderCliKind::Codex,
        ] {
            let id = BackendId::ProviderCli(cli);
            let mut handle = later.clone();
            handle.backend = id;
            let restored = AgentBackend::new(id, None, None, Some(handle));
            assert!(restored.worker, "{cli:?}");
            assert_eq!(
                restored.standing_instructions().as_deref(),
                Some(super::super::bot_rules::worker_contract()),
                "{cli:?}"
            );
        }

        let agy = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut pending = ResumeHandle::new(agy, "momo-pending-1");
        pending.metadata.insert("worker".into(), "1".into());
        pending
            .metadata
            .insert("workerContract".into(), "pending".into());
        let mut restored = AgentBackend::new(agy, None, None, Some(pending));
        assert!(restored.worker);
        assert_eq!(restored.prompt_text("go".into()), "go");
        assert_eq!(
            restored.standing_instructions().as_deref(),
            Some(super::super::bot_rules::worker_contract())
        );
        turn_finished(&mut restored, TurnFinishReason::Completed);
        assert_eq!(restored.prompt_text("again".into()), "again");

        // A chat nobody opened stays an ordinary one.
        let plain = AgentBackend::new(agy, None, None, Some(ResumeHandle::new(agy, "x")));
        assert!(!plain.worker);
    }

    #[test]
    fn a_new_session_is_refused_while_a_turn_runs() {
        let mut backend = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            None,
            None,
            None,
        );
        backend.start_in_flight = true;
        assert_eq!(backend.begin_new_session().unwrap_err().code, "busy");
    }

    #[tokio::test]
    async fn propagates_prompt_spawn_and_auth_failures_as_fault_and_terminal_events() {
        let mut backend =
            test_backend(Arc::new(DirectProbe::MissingCredentials), "tab-auth-fail").await;
        let (inbox, mut rx) = mpsc::unbounded_channel();
        let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
        let mut fail_reply = Some(reply_tx);
        let outcome = backend
            .dispatch_command(
                r#"{"type":"prompt","id":"req-fail","message":"hello"}"#,
                "tab-auth-fail",
                "/repo",
                1,
                1,
                1_700_000_000_000,
                inbox,
                &mut fail_reply,
            )
            .expect("dispatches asynchronously");
        assert!(matches!(outcome, DispatchOutcome::Deferred));

        let mut saw_error_event = false;
        let mut saw_turn_finished_error = false;
        let mut command_fault = None;
        for _ in 0..3 {
            match rx.recv().await.expect("message arrives") {
                super::super::lane::Msg::AgentEvent { event, .. } => match *event {
                    AgentEvent::Error { code, message, .. } => {
                        assert_eq!(code, "not_installed");
                        assert!(message.contains("ANTHROPIC_API_KEY"));
                        saw_error_event = true;
                    }
                    AgentEvent::TurnFinished {
                        reason: TurnFinishReason::Error,
                        ..
                    } => {
                        saw_turn_finished_error = true;
                    }
                    other => panic!("unexpected event: {other:?}"),
                },
                super::super::lane::Msg::AgentCommandDone { result, .. } => {
                    command_fault = Some(result.expect_err("prompt must return Err(Fault)"));
                }
                _ => {}
            }
        }

        assert!(saw_error_event);
        assert!(saw_turn_finished_error);
        let fault = command_fault.expect("AgentCommandDone fault received");
        assert_eq!(fault.code, "not_installed");
        assert!(fault.message.contains("ANTHROPIC_API_KEY"));
    }

    #[tokio::test]
    async fn checkpoint_failure_propagates_error_and_preserves_active_session() {
        let mut backend =
            test_backend(Arc::new(DirectProbe::CheckpointFailure), "tab-ckpt-fail").await;
        let initial_handle = backend
            .active
            .as_ref()
            .unwrap()
            .session
            .lock()
            .await
            .resume_handle()
            .cloned()
            .unwrap();

        let (inbox, mut rx) = mpsc::unbounded_channel();
        backend.hibernate(1, inbox, None);

        let super::super::lane::Msg::AgentHibernated { result, .. } =
            rx.recv().await.expect("AgentHibernated arrives")
        else {
            panic!("expected AgentHibernated");
        };
        let err = result.expect_err("checkpoint failure must propagate as Err(Fault)");
        assert!(err.message.contains("disk full"));
        assert!(
            backend.active.is_some(),
            "active session must stay intact after failed checkpoint"
        );
        assert_eq!(backend.resume_handle, Some(initial_handle));
    }

    #[tokio::test]
    async fn home_learning_privacy_records_input_without_a_learning_turn_or_published_path() {
        use crate::agentctl::service::home_repo::tests::Fixture;
        let mut missed = Vec::new();
        for name in [
            "compact",
            "approval",
            "disconnected",
            "unnamed",
            "unpublished",
        ] {
            let fixture = Fixture::new().await;
            let (control, _) = fixture.owner();
            let lane = format!("privacy-{name}");
            let mut backend =
                test_backend(Arc::new(DirectProbe::Speed(Default::default())), &lane).await;
            let handle = backend.resume_handle.clone().unwrap();
            let mut tab = Fixture::name_session(&control, &handle, 1, 1);
            let origin = control.home_turn(&tab).unwrap();
            if matches!(name, "unnamed" | "unpublished") {
                tab.session_path = None;
                tab.native_handle = None;
            }
            let _registration = Fixture::register_lane(&control, tab.clone(), &lane);
            let command = match name {
                "compact" | "approval" => {
                    let mut input = TurnInput::text("Design reconnect handling.");
                    input.turn_gen = Some(backend.begin_turn(None).0);
                    let owner = crate::agentctl::service::native_lane(
                        &lane,
                        backend.backend,
                        Some(&handle.native_id),
                    )
                    .unwrap();
                    backend
                        .memory
                        .home
                        .start(Some(&owner), backend.backend, &input)
                        .unwrap();
                    if name == "compact" {
                        backend.context_compacted(1000);
                    } else {
                        backend.approval_mode = ApprovalMode::FullAccess;
                        backend.sync_shared_approval_policy();
                    }
                    "steer"
                }
                "disconnected" => {
                    fixture.manage(json!({"op":"disconnect"})).await.unwrap();
                    "prompt"
                }
                _ => {
                    if name == "unnamed" {
                        backend.resume_handle = None;
                    }
                    "prompt"
                }
            };
            let (inbox, mut rx) = mpsc::unbounded_channel();
            backend
                .dispatch_request(
                    &json!({"type":command,"message":"앞으로 저장하지 마"}),
                    &lane,
                    &tab.cwd,
                    1,
                    1,
                    1001,
                    inbox,
                    &mut None,
                    true,
                )
                .unwrap();
            assert!(
                matches!(
                    next_lane_msg(&mut rx).await,
                    Some(super::super::lane::Msg::AgentCommandDone { result: Ok(_), .. })
                ),
                "{name}"
            );
            if name == "unnamed" {
                backend.adopt_handle(handle);
            }
            if !origin.session_private(None).unwrap() {
                missed.push(name);
            }
        }
        assert!(missed.is_empty(), "{missed:?}");
    }

    #[tokio::test]
    async fn home_learning_live_steer_can_veto_or_correct_an_observation() {
        use crate::agentctl::service::home_repo::tests::Fixture;

        let fixture = Fixture::new().await;
        let owner = fixture.owner();
        let mut backend = test_backend(Arc::new(DirectProbe::Speed(Default::default())), "t").await;
        for message in [
            "Do not save this decision.",
            "Correction: the design is wrong.",
        ] {
            let mut input = TurnInput::text("Design reconnect handling.");
            input.turn_gen = Some(backend.begin_turn(None).0);
            backend
                .memory
                .home
                .start(Some(&owner), backend.backend, &input)
                .unwrap();
            let (inbox, mut rx) = mpsc::unbounded_channel();
            backend
                .dispatch_request(
                    &json!({"type":"steer","message":message}),
                    "t",
                    &owner.1.cwd,
                    1,
                    1,
                    1001,
                    inbox,
                    &mut None,
                    true,
                )
                .unwrap();
            assert!(matches!(
                next_lane_msg(&mut rx).await,
                Some(super::super::lane::Msg::AgentCommandDone { result: Ok(_), .. })
            ));
            backend.memory.home.complete_text(
                "Problem: Reconnects can deliver events more than once.\nDecision: Persist the cursor before acknowledging delivery.",
            );
            if let Some(record) = backend.memory.home.finish(TurnFinishReason::Completed) {
                record.await.unwrap();
            }
            assert_eq!(
                fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
                json!([]),
                "{message}"
            );
        }
    }

    #[tokio::test]
    async fn steer_falls_back_only_on_unsupported_capability_and_not_storage_errors() {
        // 1. Storage/IO error during steer must NOT retry via send_turn.
        let io_calls = Arc::new(AtomicUsize::new(0));
        let mut backend = test_backend(
            Arc::new(DirectProbe::SteerFailure {
                error: AgentError::Transport {
                    message: "journal write failed".to_owned(),
                },
                send_turn_calls: Arc::clone(&io_calls),
            }),
            "tab-steer-io",
        )
        .await;
        let (inbox, mut rx) = mpsc::unbounded_channel();
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let mut reply = Some(tx);
        let (generation, _) = backend.begin_turn(None);
        backend
            .dispatch_command(
                r#"{"type":"steer","id":"s1","message":"adjust"}"#,
                "tab-steer-io",
                "/repo",
                1,
                1,
                1_700_000_000_000,
                inbox,
                &mut reply,
            )
            .unwrap();
        let Some(super::super::lane::Msg::AgentCommandDone {
            result: Err(fault), ..
        }) = next_lane_msg(&mut rx).await
        else {
            panic!("steer failure must not emit an error or finish the running turn");
        };
        assert!(fault.message.contains("journal write failed"));
        assert_eq!(backend.current_turn_gen(), generation);
        assert!(backend.active_turn_in_flight());
        assert_eq!(
            io_calls.load(Ordering::Relaxed),
            0,
            "steer IO failure must never trigger send_turn fallback"
        );

        // 2. UnsupportedCapability during steer DOES fall back to send_turn.
        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let mut backend2 = test_backend(
            Arc::new(DirectProbe::SteerFailure {
                error: AgentError::UnsupportedCapability {
                    backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
                    capability: "mid_turn_steer".to_owned(),
                },
                send_turn_calls: Arc::clone(&fallback_calls),
            }),
            "tab-steer-unsup",
        )
        .await;
        let (previous, id) = backend2.begin_turn(None);
        assert!(backend2.accepts(
            Some(previous),
            &AgentEvent::TurnFinished {
                turn_id: Some(id),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            }
        ));
        let (inbox2, mut rx2) = mpsc::unbounded_channel();
        let (tx2, _rx2) = tokio::sync::oneshot::channel();
        let mut reply2 = Some(tx2);
        backend2
            .dispatch_command(
                r#"{"type":"steer","id":"s2","message":"adjust"}"#,
                "tab-steer-unsup",
                "/repo",
                1,
                1,
                1_700_000_000_000,
                inbox2,
                &mut reply2,
            )
            .unwrap();
        let super::super::lane::Msg::AgentCommandDone { result, .. } =
            next_lane_msg(&mut rx2).await.unwrap()
        else {
            panic!("expected AgentCommandDone");
        };
        assert!(result.is_ok());
        assert_eq!(fallback_calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn turn_generation_drops_delayed_completion_from_earlier_turn() {
        let mut backend = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            None,
            None,
            None,
        );
        let (g1, id1) = backend.begin_turn(Some("turn-1".into()));
        assert_eq!(g1, 1);
        assert!(backend.accepts(
            None,
            &AgentEvent::TurnStarted {
                turn_id: Some(id1.clone()),
                model: None,
                resume_handle: None,
            },
        ));

        // Start turn 2 before turn 1 finishes.
        let (g2, id2) = backend.begin_turn(Some("turn-2".into()));
        assert_eq!(g2, 2);
        assert!(backend.accepts(
            None,
            &AgentEvent::TurnStarted {
                turn_id: Some(id2.clone()),
                model: None,
                resume_handle: None,
            },
        ));

        // Delayed TurnFinished from turn 1 MUST be rejected so turn 2 is not terminated.
        assert!(!backend.accepts(
            None,
            &AgentEvent::TurnFinished {
                turn_id: Some(id1),
                reason: TurnFinishReason::Interrupted,
                resume_handle: None,
            },
        ));
        assert!(!backend.accepts(
            Some(g1),
            &AgentEvent::TurnFinished {
                turn_id: None,
                reason: TurnFinishReason::Error,
                resume_handle: None,
            },
        ));

        // Turn 2's own TurnFinished MUST be accepted.
        assert!(backend.accepts(
            None,
            &AgentEvent::TurnFinished {
                turn_id: Some(id2),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
        ));
    }

    /// Claude Code's reply to a background task after the turn's `result` (or any reply of a turn that already
    /// ended) never opens a run again: that run's end would be refused as the turn's second, and the tab would show
    /// it running forever. A notice after the end still shows.
    #[test]
    fn a_reply_after_its_turn_ended_never_reopens_a_run_the_gate_cannot_close() {
        let mut backend = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            None,
            None,
            None,
        );
        let (g1, _) = backend.begin_turn(None);
        let started = || AgentEvent::TurnStarted {
            turn_id: None,
            model: None,
            resume_handle: None,
        };
        let text = |t: &str| AgentEvent::TextDelta {
            text: t.into(),
            block_index: None,
        };
        let finished = || AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        };
        let mut frames = Vec::new();
        let mut accepted = Vec::new();
        for event in [
            started(),
            text("started"),
            finished(),
            started(),
            text("the task finished"),
            AgentEvent::ToolCallStarted {
                call_id: "late".into(),
                name: "Bash".into(),
                arguments: None,
            },
            AgentEvent::Error {
                code: "api_retry".into(),
                message: "late notice".into(),
                retryable: true,
            },
            finished(),
        ] {
            let gen_id = backend.accept_event(Some(g1), &event);
            accepted.push(gen_id.is_some());
            if let Some(gen_id) = gen_id {
                frames.extend(backend.translate_event(&event, gen_id, "s", 1).unwrap());
            }
        }
        assert_eq!(
            accepted,
            [true, true, true, false, false, false, true, false]
        );
        let kinds: Vec<&str> = frames
            .iter()
            .filter_map(|frame| frame["type"].as_str())
            .filter(|kind| matches!(*kind, "agent_start" | "agent_end"))
            .collect();
        assert_eq!(kinds, ["agent_start", "agent_end"]);
        assert!(!backend.active_turn_in_flight());
    }

    #[test]
    fn replies_carry_the_effort_and_model_even_when_the_cli_omits_the_model() {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let mut agent = AgentBackend::new(backend, Some("session-default".into()), None, None);
        agent.set_effort(Some("auto".into()));
        let mut input = TurnInput::text("inspect");
        input.turn_id = Some("run".into());
        agent.choose_turn_options(&json!({"model":"chosen"}), &mut input);
        let mut frames = Vec::new();
        for event in [
            AgentEvent::TurnStarted {
                turn_id: input.turn_id,
                model: None,
                resume_handle: None,
            },
            AgentEvent::EffortChanged {
                level: "high".into(),
            },
            AgentEvent::TextDelta {
                text: "Done.".into(),
                block_index: Some(0),
            },
            AgentEvent::TurnFinished {
                turn_id: None,
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
        ] {
            frames.extend(agent.translate_current(&event, "s1", 1000));
        }
        let end = frames
            .iter()
            .find(|frame| frame["type"] == "message_end")
            .unwrap();
        assert_eq!(end["message"]["model"], "chosen");
        assert_eq!(end["message"]["thinkingLevel"], "high");
        assert_eq!(
            agent.transcript.all_messages().last(),
            Some(&end["message"])
        );
    }

    /// A reply names the effort its turn's prompt was sent with (an `auto` chat's judged level included), and a turn
    /// sent with none carries no key.
    #[test]
    fn replies_carry_the_effort_their_turn_was_sent_with() {
        let mut bridge = AgentTranscriptBridge::default();
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let mut turn = |turn_gen: u64, effort: Option<&str>| {
            bridge.set_turn_effort(effort.map(str::to_owned));
            let mut frames = Vec::new();
            for event in [
                AgentEvent::TurnStarted {
                    turn_id: Some(format!("t{turn_gen}")),
                    model: Some("claude-sonnet-4-6".into()),
                    resume_handle: None,
                },
                AgentEvent::TextDelta {
                    text: "Done.".into(),
                    block_index: Some(0),
                },
                AgentEvent::TurnFinished {
                    turn_id: None,
                    reason: TurnFinishReason::Completed,
                    resume_handle: None,
                },
            ] {
                frames.extend(bridge.translate(backend, &event, turn_gen, "direct:s1", 1000));
            }
            frames
                .into_iter()
                .find(|frame| frame["type"] == "message_end")
                .expect("the turn's reply ended")["message"]
                .clone()
        };
        assert_eq!(turn(1, Some("high"))["thinkingLevel"], "high");
        assert_eq!(turn(2, Some("low"))["thinkingLevel"], "low");
        assert_eq!(turn(3, None).get("thinkingLevel"), None);
        let committed = bridge.all_messages();
        let levels: Vec<_> = committed
            .iter()
            .filter(|message| message["role"] == "assistant")
            .map(|message| message["thinkingLevel"].as_str())
            .collect();
        assert_eq!(levels, [Some("high"), Some("low"), None]);
    }

    #[test]
    fn accumulates_tool_arguments_delta_fragments_and_keeps_delta_updates_incremental() {
        let mut bridge = AgentTranscriptBridge::default();
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);

        let f_start = bridge.translate(
            backend,
            &AgentEvent::TurnStarted {
                turn_id: Some("t1".into()),
                model: Some("claude-sonnet-4-6".into()),
                resume_handle: None,
            },
            1,
            "direct:s1",
            1000,
        );
        assert_eq!(f_start.len(), 2);

        let f_d1 = bridge.translate(
            backend,
            &AgentEvent::TextDelta {
                text: "Checking ".into(),
                block_index: Some(0),
            },
            1,
            "direct:s1",
            1001,
        );
        // message_start + incremental message_update (no content field)
        assert_eq!(f_d1.len(), 2);
        assert!(f_d1[1]["message"].get("content").is_none());

        let f_d2 = bridge.translate(
            backend,
            &AgentEvent::TextDelta {
                text: "files...".into(),
                block_index: Some(0),
            },
            1,
            "direct:s1",
            1002,
        );
        assert_eq!(f_d2.len(), 1);
        assert!(f_d2[0]["message"].get("content").is_none());
        assert_eq!(f_d2[0]["assistantMessageEvent"]["delta"], "files...");

        let _ = bridge.translate(
            backend,
            &AgentEvent::ToolCallStarted {
                call_id: "call_1".into(),
                name: "read_file".into(),
                arguments: None,
            },
            1,
            "direct:s1",
            1003,
        );
        let _ = bridge.translate(
            backend,
            &AgentEvent::ToolCallDelta {
                call_id: "call_1".into(),
                arguments_delta: Some("{\"path\":".into()),
                output_delta: None,
            },
            1,
            "direct:s1",
            1004,
        );
        let _ = bridge.translate(
            backend,
            &AgentEvent::ToolCallDelta {
                call_id: "call_1".into(),
                arguments_delta: Some("\"src/lib.rs\"}".into()),
                output_delta: None,
            },
            1,
            "direct:s1",
            1005,
        );
        let f_end = bridge.translate(
            backend,
            &AgentEvent::TurnFinished {
                turn_id: Some("t1".into()),
                reason: TurnFinishReason::ToolUse,
                resume_handle: None,
            },
            1,
            "direct:s1",
            1006,
        );

        let msg_end = f_end
            .iter()
            .find(|f| f["type"] == "message_end")
            .expect("message_end emitted");
        let blocks = msg_end["message"]["content"].as_array().unwrap();
        assert_eq!(blocks[0]["text"], "Checking files...");
        assert_eq!(blocks[1]["type"], "toolCall");
        assert_eq!(blocks[1]["id"], "call_1");
        assert_eq!(blocks[1]["arguments"], json!({ "path": "src/lib.rs" }));
    }

    #[test]
    fn invalid_image_is_rejected_before_turn_or_start() {
        let mut backend = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            None,
            None,
            None,
        );
        let adapter: Arc<dyn AgentAdapter> =
            Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let (_tx, rx) = mpsc::channel(4);
        let session = AgentSession::new(
            "tab-cli-att",
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            AgentCapabilities::provider_cli(crate::agent::ProviderCliKind::ClaudeCode),
            rx,
        );
        backend.active = Some(ActiveAgent {
            session_id: String::new(),
            adapter,
            session: Arc::new(AsyncMutex::new(session)),
            pid: None,
            capabilities: AgentCapabilities::provider_cli(
                crate::agent::ProviderCliKind::ClaudeCode,
            ),
            streaming: Arc::new(AtomicBool::new(false)),
        });

        let (inbox, _rx) = mpsc::unbounded_channel();
        let mut no_reply = None;
        let err = backend
            .dispatch_command(
                r#"{"type":"prompt","id":"p-att","message":"look","images":[{"type":"image","mimeType":"image/png","data":"%%%!"}]}"#,
                "tab-cli-att",
                "/repo",
                1,
                1,
                1_700_000_000_000,
                inbox,
                &mut no_reply,
            )
            .expect_err("malformed base64 must be rejected");
        assert_eq!(err.code, "invalid_spec");
        assert_eq!(backend.current_turn_gen(), 0);
        assert!(!backend.start_in_flight);
    }

    #[test]
    fn worker_history_confirmed_aside_preserves_source_during_account_switch() {
        let mut bridge = AgentTranscriptBridge::default();
        let id = bridge.stage_message(
            "tab",
            "same words",
            &[],
            None,
            1,
            PromptOrigin::Aside("aside".into()),
        );
        assert!(bridge.extract_history_messages().is_empty());
        assert_eq!(bridge.confirm_aside(&id).as_deref(), Some("aside"));
        bridge.record_user_message("tab", "same words", &[], None, 2);
        let history = json!(bridge.extract_history_messages());
        assert_eq!(history[0]["attribution"], "agent");
        assert!(history[1].get("attribution").is_none());
    }

    #[test]
    fn a_late_steer_acknowledgement_does_not_reopen_the_finished_turn() {
        let mut bridge = AgentTranscriptBridge::default();
        let id = bridge.record_user_message("tab", "late", &[], None, 1);
        let mut frames = Vec::new();
        bridge.deliver_late_instruction(&id, &mut frames);
        bridge.deliver_late_instruction(&id, &mut frames);
        bridge.settle_superseded("tab", 2, &mut frames);
        assert_eq!(
            frame_outline(&frames),
            ["message_start:user:late", "message_end:user:late"]
        );
        assert_eq!(bridge.history.len(), 1);
        assert!(bridge.pending_users.is_empty());
        assert!(!bridge.turn_active);
    }

    #[test]
    fn transcript_budget_defers_an_oversized_tool_turn_and_pages_it_back_whole() {
        let mut bridge = AgentTranscriptBridge::default();
        bridge.record_user_message("tab", "first", &[], None, 1);
        bridge.record_user_message("tab", "second", &[], None, 2);
        bridge
            .history
            .push(json!({"role":"assistant","content":[{"type":"toolCall","id":"x"}]}));
        bridge.history.push(json!({
            "role":"toolResult", "toolCallId":"x", "entryId":"result",
            "content":[{"text":"x".repeat(crate::sessions::transcript::PAGE_BUDGET)}]
        }));
        bridge.record_user_message("tab", "latest", &[], None, 3);

        let tail = bridge
            .transcript_page(&json!({"fromEnd":true,"limit":200}))
            .unwrap();
        assert_eq!(tail["startIndex"], 4);
        assert_eq!(tail["previousEntryId"], "result");
        let older = bridge
            .transcript_page(&json!({"cursor":tail["prevCursor"]}))
            .unwrap();
        assert_eq!(older["startIndex"], 1);
        let first = bridge
            .transcript_page(&json!({"cursor":older["prevCursor"]}))
            .unwrap();
        assert!(first.get("prevCursor").is_none());
        assert!(first.get("previousEntryId").is_none());
        let all: Vec<_> = [first, older, tail]
            .into_iter()
            .flat_map(|mut page| page["messages"].take().as_array().unwrap().clone())
            .collect();
        assert_eq!(all, bridge.history);
    }

    #[test]
    fn converted_image_keeps_its_client_message_id_in_live_and_persisted_prompts() {
        // The 2x2 AVIF in stock-helper-images.test.ts after the phone host converts it to PNG.
        let image = json!({
            "type": "image", "mimeType": "image/png",
            "data": "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFUlEQVR4nGNsaGj4z8DAwMAEIkAYACYoAoOzgGuDAAAAAElFTkSuQmCC",
            "clientMessageId": "49f48829-b38f-4fdb-920a-83724939a66a"
        });
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let input = parse_turn_attachments(&json!({"images": [image]}), backend).unwrap();
        let mut bridge = AgentTranscriptBridge::default();
        bridge.record_user_message("tab", "", &input, Some(1), 1);
        let mut live = Vec::new();
        bridge.deliver_prompts("tab", 1, &mut live);
        let end = live
            .iter()
            .find(|event| event["type"] == "message_end")
            .unwrap();
        assert_eq!(end["message"]["content"][0], image);
        let page = bridge
            .transcript_page(&json!({"fromEnd":true,"imageRefs":true}))
            .unwrap();
        assert_eq!(page["messages"][0]["content"][0], image);
    }

    #[test]
    fn a_kept_paired_tail_cannot_hide_a_comparison_after_reopening_the_journal() {
        let open = |rows| {
            let mut bridge = AgentTranscriptBridge::default();
            bridge.hydrate_history("chat", rows);
            bridge
        };
        let prompt = json!({"role":"user","content":"compare"});
        let reply = json!({"role":"assistant","content":[{"type":"text","text":"See above"}]});
        let mut read = json!({"fromEnd":true,"imageRefs":true});
        let old = open(vec![prompt.clone(), reply.clone()]);
        read["ifVersion"] = old.transcript_page(&read).unwrap()["version"].clone();

        let call = json!({"role":"assistant","content":[{"type":"toolCall","id":"c",
            "name":"momo_ui","arguments":{"messages":[{"version":"1.0","createSurface":{
                "surfaceId":"compare","components":[{"id":"root","component":"ImageCompare",
                    "before":"a.png","after":"b.png"}]}}]}}]});
        let result = json!({"role":"toolResult","toolCallId":"c","isError":false,
        "details":{"shown":["compare"],"imageSnapshots":{
            "/0/createSurface/components/0/before":format!("momo-image:{}", "a".repeat(64)),
            "/0/createSurface/components/0/after":format!("momo-image:{}", "b".repeat(64))
        }}});
        let mut rows = vec![prompt, call, result, reply];
        let current = open(rows.clone());
        let local = current.transcript_page(&json!({"fromEnd":true})).unwrap();
        let paired = current.transcript_page(&read).unwrap();
        assert_eq!(paired["messages"], local["messages"]);
        read["ifVersion"] = paired["version"].clone();
        let mut reopened = open(rows.clone());
        assert_eq!(reopened.transcript_page(&read).unwrap()["unchanged"], true);
        let mut shorter = read.clone();
        shorter["limit"] = json!(1);
        assert_eq!(reopened.transcript_page(&shorter).unwrap()["startIndex"], 3);

        // Neither a same-length repair nor the next live step can reuse this page.
        let before = "/content/0/arguments/messages/0/createSurface/components/0/before";
        *rows[1].pointer_mut(before).unwrap() = json!("c.png");
        assert_ne!(
            open(rows).transcript_page(&read).unwrap()["version"],
            read["ifVersion"]
        );
        assert_eq!(reopened.transcript_page(&read).unwrap()["unchanged"], true);
        reopened.record_user_message("chat", "next", &[], Some(1), 1);
        assert_eq!(reopened.transcript_page(&read).unwrap()["totalMessages"], 5);
        assert_ne!(
            reopened.transcript_page(&read).unwrap()["version"],
            read["ifVersion"]
        );
    }

    #[test]
    fn transcript_pagination_supports_tail_cursors_and_if_version() {
        let mut bridge = AgentTranscriptBridge::default();
        bridge.record_user_message("direct:p1", "one", &[], Some(1), 1);
        bridge.record_user_message("direct:p1", "two", &[], Some(1), 2);
        bridge.record_user_message("direct:p1", "three", &[], Some(1), 3);

        let tail = bridge
            .transcript_page(&json!({ "fromEnd": true, "limit": 2 }))
            .unwrap();
        assert_eq!(tail["totalMessages"], 3);
        assert_eq!(tail["startIndex"], 1);
        assert_eq!(tail["messages"].as_array().unwrap().len(), 2);
        let version = tail["version"].as_str().unwrap().to_owned();
        let prev_cursor = tail["prevCursor"].as_str().unwrap().to_owned();

        let unchanged = bridge
            .transcript_page(&json!({ "fromEnd": true, "limit": 2, "ifVersion": version }))
            .unwrap();
        assert_eq!(unchanged["unchanged"], true);
        assert!(unchanged["messages"].as_array().unwrap().is_empty());

        let prev = bridge
            .transcript_page(&json!({ "cursor": prev_cursor, "limit": 2 }))
            .unwrap();
        assert_eq!(prev["startIndex"], 0);
        assert_eq!(prev["messages"].as_array().unwrap().len(), 1);
        assert_eq!(prev["messages"][0]["entryId"], "direct:p1:e-1");
    }

    /// An older read goes on while the running turn writes under the page it began from: the turn's steps, a mail row
    /// and the end of the turn the next prompt replaced (the owner's Antigravity bot chat, 15 Dec 2026: the cursor held
    /// the version, each of those made it stale, and the older page failed). A cursor whose row is gone is stale.
    #[test]
    fn an_older_page_read_survives_what_the_running_turn_writes_under_it() {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut bridge = AgentTranscriptBridge::default();
        let turn = |bridge: &mut AgentTranscriptBridge, turn_gen: u64, events: Vec<AgentEvent>| {
            for event in events {
                bridge.translate(backend, &event, turn_gen, "agy", 1_000 + turn_gen);
            }
        };
        let started = || AgentEvent::TurnStarted {
            turn_id: None,
            model: None,
            resume_handle: None,
        };
        let text = |text: &str| AgentEvent::TextDelta {
            text: text.into(),
            block_index: Some(0),
        };
        bridge.record_user_message("agy", "earlier", &[], Some(1), 1);
        turn(
            &mut bridge,
            1,
            vec![
                started(),
                text("done"),
                AgentEvent::TurnFinished {
                    turn_id: None,
                    reason: TurnFinishReason::Completed,
                    resume_handle: None,
                },
            ],
        );
        bridge.record_user_message("agy", "screenshot", &[], Some(2), 2);
        turn(
            &mut bridge,
            2,
            vec![
                started(),
                AgentEvent::ToolCallStarted {
                    call_id: "call-1".into(),
                    name: "momo_item".into(),
                    arguments: None,
                },
            ],
        );
        let tail = bridge
            .transcript_page(&json!({"fromEnd": true, "limit": 2}))
            .unwrap();
        assert_eq!(tail["messages"][0]["content"][0]["text"], "screenshot");

        turn(
            &mut bridge,
            2,
            vec![AgentEvent::ToolCallFinished {
                call_id: "call-1".into(),
                name: Some("momo_item".into()),
                output: Some("Added item".into()),
                is_error: false,
            }],
        );
        bridge.show_between_turns(json!({
            "role": "custom", "customType": "momo.mail", "content": "mail", "entryId": "mail-1", "timestamp": 3,
        }));
        bridge.record_user_message("agy", "next screenshot", &[], Some(3), 4);
        let mut frames = Vec::new();
        bridge.deliver_prompts("agy", 3, &mut frames);
        let now = bridge.transcript_page(&json!({"fromEnd": true})).unwrap();
        assert_ne!(now["version"], tail["version"]);

        let older = bridge
            .transcript_page(&json!({"cursor": tail["prevCursor"], "limit": 10}))
            .unwrap();
        let texts: Vec<_> = older["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["content"][0]["text"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(texts, ["earlier", "done"]);
        assert!(older.get("prevCursor").is_none());

        bridge.clear_conversation();
        let gone = bridge
            .transcript_page(&json!({"cursor": tail["prevCursor"]}))
            .unwrap_err();
        assert_eq!(gone.code, "stale_cursor");
    }

    fn transcript_reader(
        agent: &mut AgentBackend,
    ) -> impl FnMut(u64, Value) -> Result<Value, Fault> + '_ {
        let (inbox, _rx) = mpsc::unbounded_channel();
        move |seq, command| {
            let mut no_reply = None;
            match agent.dispatch_command(
                &command.to_string(),
                "tab-agy",
                "/repo",
                seq,
                1,
                1000,
                inbox.clone(),
                &mut no_reply,
            ) {
                Ok(DispatchOutcome::Immediate(answer)) => Ok(answer),
                Ok(_) => panic!("{command} was not answered at once"),
                Err(fault) => Err(fault),
            }
        }
    }

    #[test]
    fn a_stock_handoff_cannot_claim_native_journal_pictures() {
        let address = format!("momo-image:sha256:{}:4:3", "1".repeat(64));
        let mut bridge = AgentTranscriptBridge::default();
        bridge.hydrate_stock_history(
            "stock",
            vec![json!({"role":"user","content":[
                {"type":"text","text":"keep this"},
                {"type":"image","data":"AAAA"},
                {"type":"image","data":address},
                {"type":"image","dataBase64":address},
                {"type":"image","data_base64":address}
            ]})],
        );
        let page = bridge.transcript_page(&json!({})).unwrap();
        assert_eq!(
            page["messages"][0]["content"],
            json!([
                {"type":"text","text":"keep this"},
                {"type":"image","data":"AAAA"}
            ])
        );
    }

    #[test]
    fn a_restored_lane_reads_only_the_pictures_on_the_requested_page() {
        use base64::Engine;
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        std::fs::create_dir(&images).unwrap();
        let picture = |size: usize| {
            let data = base64::engine::general_purpose::STANDARD.encode(vec![7; size]);
            let digest = crate::sha256_hex(data.as_bytes());
            let address = format!("momo-image:sha256:{digest}:{}:{size}", data.len());
            (images.join(digest), data, address)
        };
        // The earlier picture exceeds the page budget and isn't even on disk yet.
        let (older_path, older, first) = picture(crate::sessions::transcript::PAGE_BUDGET);
        let (path, data, address) = picture(4096);
        std::fs::write(&path, &data).unwrap();
        let mut agent = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
            None,
            None,
            None,
        );
        agent.registry = Some(Arc::new(AdapterRegistry::with_local_tools_in(dir.path())));
        agent.transcript.hydrate_history(
            "agy",
            vec![
                json!({"role":"user","content":[{"type":"image","data":first}]}),
                json!({"role":"user","content":[{"type":"text","text":"latest"}]}),
                json!({"role":"custom","customType":"momo.mail","content":[
                    {"type":"image","mimeType":"image/png","data":address,"clientMessageId":"receipt"}
                ]}),
            ],
        );
        let mut ask = transcript_reader(&mut agent);
        let mut tail = json!({"type":"get_transcript_page","id":"t","fromEnd":true});
        let local = ask(1, tail.clone()).unwrap();
        assert_eq!(local["data"]["startIndex"], 1);
        let block = &local["data"]["messages"][1]["content"][0];
        assert_eq!(block["data"], data);
        assert_eq!(block["clientMessageId"], "receipt");

        tail["imageRefs"] = json!(true);
        let page = ask(2, tail.clone()).unwrap();
        let reference = &page["data"]["messages"][1]["content"][0]["data"];
        assert_eq!(
            reference,
            &format!("blob:sha256:{}", crate::sha256_hex(&[7; 4096]))
        );
        let read = json!({"type":"read_image_blob","id":"b","ref":reference});
        assert_eq!(ask(3, read.clone()).unwrap()["data"]["data"], data);

        // A paired viewer kept the page but evicted its bytes. A new lane must
        // be able to serve that page's reference even on an unchanged reply.
        drop(ask);
        let rows = agent.transcript.all_messages();
        agent.transcript = AgentTranscriptBridge::default();
        agent.transcript.hydrate_history("agy", rows);
        let mut ask = transcript_reader(&mut agent);
        tail["ifVersion"] = page["data"]["version"].clone();
        assert_eq!(ask(6, tail).unwrap()["data"]["unchanged"], true);
        assert_eq!(ask(7, read.clone()).unwrap()["data"]["data"], data);

        std::fs::write(older_path, &older).unwrap();
        let all = ask(4, json!({"type":"get_transcript","id":"m"})).unwrap();
        let rows = &all["data"]["messages"];
        assert_eq!(rows[0]["content"][0]["data"], older);
        assert_eq!(rows[2]["content"][0]["data"], data);
        // The lane never keeps expanded bytes or installs the public blob address as journal data.
        std::fs::remove_file(path).unwrap();
        assert!(ask(5, read).unwrap()["data"]["data"].is_null());
        let page = ask(
            6,
            json!({"type":"get_transcript_page","id":"partial","fromEnd":true}),
        )
        .unwrap();
        assert_eq!(page["data"]["messages"][0]["content"][0]["text"], "latest");
        assert_eq!(page["data"]["messages"][1]["content"], json!([]));
        drop(ask);
        assert_eq!(agent.transcript.history[2]["content"][0]["data"], address);
    }

    /// #877: a switch to another provider reads the whole conversation with `get_messages` for its text, its report ids
    /// and whether the last request was a picture. Reading every saved picture back for that held the lane past the
    /// request's 8 s in a bot chat full of screenshots.
    #[test]
    fn get_messages_names_saved_pictures_without_reading_them_back() {
        use crate::agent::journal::PICTURE_READS;
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        std::fs::create_dir(&images).unwrap();
        let data = "AQID".repeat(1024 * 1024);
        let digest = crate::sha256_hex(data.as_bytes());
        std::fs::write(images.join(&digest), &data).unwrap();
        let address = format!(
            "momo-image:sha256:{digest}:{}:{}",
            data.len(),
            data.len() / 4 * 3
        );
        let mut agent = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            None,
            None,
            None,
        );
        agent.registry = Some(Arc::new(AdapterRegistry::with_local_tools_in(dir.path())));
        let picture = json!({"type":"image","mimeType":"image/png","data":address});
        agent.transcript.hydrate_history(
            "claude",
            vec![
                json!({"role":"custom","customType":"momo.mail","details":{"id":"report-1"},
                    "content":[{"type":"text","text":"done"}, picture]}),
                json!({"role":"assistant","content":[
                    {"type":"toolCall","id":"call-1","name":"momo_a2ui","arguments":{"messages":[]}}]}),
                json!({"role":"toolResult","toolCallId":"call-1","isError":false,"content":[]}),
                json!({"role":"user","content":[picture]}),
            ],
        );
        let stored = agent.transcript.all_messages();
        let mut ask = transcript_reader(&mut agent);
        PICTURE_READS.set(0);
        let answer = ask(1, json!({"type":"get_messages","id":"m"})).unwrap();
        assert_eq!(PICTURE_READS.get(), 0, "no picture is read back");
        assert!(serde_json::to_vec(&answer).unwrap().len() < 4096);
        let rows = answer["data"]["messages"].as_array().unwrap();
        // The switch's report ids and picture request, and earlier card calls, read these rows as stored.
        assert_eq!(rows, &stored);
        assert_eq!(rows[0]["details"]["id"], "report-1");
        assert_eq!(rows[3]["content"][0]["data"], address);

        let whole = ask(2, json!({"type":"get_transcript","id":"t"})).unwrap();
        assert_eq!(PICTURE_READS.get(), 2);
        assert_eq!(whole["data"]["messages"][3]["content"][0]["data"], data);
    }

    /// A paired device reads a bot chat whose newest turn holds screenshots past what one link frame carries (16 MiB,
    /// `remote/codec.rs` `MAX_FRAME_BYTES`): the host refused the tail page whole and the chat showed nothing but
    /// "Couldn't load earlier messages" (the owner's Antigravity bot chat on a paired computer, 15 Dec 2026). With
    /// `imageRefs` the page carries each picture's reference and fits; `read_image_blob` gives the bytes back under the
    /// address the device checks them against.
    #[test]
    fn a_paired_device_reads_a_screenshot_turn_by_reference() {
        use base64::Engine;
        use sha2::{Digest, Sha256};
        const LINK_FRAME_CAP: usize = 16 * 1024 * 1024;
        let picture = |fill: u8| vec![fill; 7 * 1024 * 1024];
        let shot = |fill: u8| base64::engine::general_purpose::STANDARD.encode(picture(fill));
        let mut agent = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
            None,
            None,
            None,
        );
        let attachments: Vec<_> = [1u8, 2]
            .into_iter()
            .map(|fill| TurnAttachment {
                client_message_id: None,
                name: format!("shot-{fill}.png"),
                mime_type: "image/png".into(),
                path: None,
                data_base64: Some(shot(fill)),
            })
            .collect();
        agent
            .transcript
            .record_user_message("agy", "screenshots", &attachments, Some(1), 1);
        let mut ask = transcript_reader(&mut agent);
        let tail = json!({"type": "get_transcript_page", "id": "t", "fromEnd": true, "limit": 200});
        let whole = ask(1, tail.clone()).unwrap();
        assert!(serde_json::to_vec(&whole).unwrap().len() > LINK_FRAME_CAP);

        let mut paired = tail;
        paired["imageRefs"] = json!(true);
        let page = ask(2, paired).unwrap();
        assert!(serde_json::to_vec(&page).unwrap().len() < 64 * 1024);
        let content = &page["data"]["messages"][0]["content"];
        assert_eq!(content[0]["text"], "screenshots");
        for (seq, (index, fill)) in (3..).zip([(1, 1u8), (2, 2)]) {
            assert_eq!(content[index]["mimeType"], "image/png");
            let reference = content[index]["data"].as_str().unwrap();
            assert_eq!(
                reference,
                format!("blob:sha256:{}", crate::hex(&Sha256::digest(picture(fill))))
            );
            let blob = ask(
                seq,
                json!({"type": "read_image_blob", "id": "b", "ref": reference}),
            )
            .unwrap();
            assert_eq!(blob["data"]["data"], shot(fill));
        }
        assert_eq!(
            whole["data"]["messages"][0]["content"][1]["data"],
            shot(1),
            "the host's own window still reads the bytes"
        );
        let missing = format!("blob:sha256:{}", "0".repeat(64));
        let none = ask(
            5,
            json!({"type": "read_image_blob", "id": "m", "ref": missing}),
        )
        .unwrap();
        assert!(none["data"]["data"].is_null());
        let refused = ask(
            6,
            json!({"type": "read_image_blob", "id": "x", "ref": "../secret"}),
        );
        assert_eq!(refused.unwrap_err().code, "invalid_params");
    }

    /// `type`, `role` and first text of each frame (`agent_end`: of each committed message).
    fn frame_outline(frames: &[Value]) -> Vec<String> {
        let text = |message: &Value| {
            message["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        frames
            .iter()
            .map(|frame| {
                let kind = frame["type"].as_str().unwrap_or_default();
                if kind == "agent_end" {
                    let committed: Vec<String> = frame["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|m| format!("{}:{}", m["role"].as_str().unwrap(), text(m)))
                        .collect();
                    return format!("agent_end[{}]", committed.join(","));
                }
                match frame["message"]["role"].as_str() {
                    Some(role) => format!("{kind}:{role}:{}", text(&frame["message"])),
                    None => kind.to_owned(),
                }
            })
            .collect()
    }

    fn history_outline(messages: &[Value]) -> Vec<String> {
        messages
            .iter()
            .map(|m| {
                format!(
                    "{}:{}",
                    m["role"].as_str().unwrap(),
                    m["content"][0]["text"].as_str().unwrap_or_default()
                )
            })
            .collect()
    }

    #[test]
    fn worker_error_survives_before_or_during_output_and_a_late_cli_exit() {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let reason = "Your workspace is out of credits. Add credits to continue.";
        let mut bridge = AgentTranscriptBridge::default();
        for (turn, partial) in [(1, false), (2, true)] {
            bridge.record_user_message("worker", "Do the work", &[], Some(turn), 1);
            if partial {
                bridge.translate(
                    backend,
                    &AgentEvent::TextDelta {
                        text: "Working".into(),
                        block_index: None,
                    },
                    turn,
                    "worker",
                    2,
                );
            }
            for (code, message) in [
                ("turn_failed", reason),
                ("cli_exit", "exit code 1"),
                ("cli_exit", ""),
            ] {
                bridge.translate(
                    backend,
                    &AgentEvent::Error {
                        code: code.into(),
                        message: message.into(),
                        retryable: false,
                    },
                    turn,
                    "worker",
                    3,
                );
            }
            let frames = bridge.translate(
                backend,
                &AgentEvent::TurnFinished {
                    turn_id: None,
                    reason: TurnFinishReason::Error,
                    resume_handle: None,
                },
                turn,
                "worker",
                4,
            );
            let last = &frames.last().unwrap()["messages"][1];
            assert_eq!(last["stopReason"], "error");
            assert_eq!(last["errorMessage"], reason);
            assert_eq!(
                last["content"][0]["text"].as_str(),
                partial.then_some("Working")
            );
            for frame in frames
                .iter()
                .filter(|f| f["type"] == "turn_end" || f["type"] == "message_end")
            {
                assert_eq!(frame["message"], *last);
            }
        }
    }

    /// The owner's report (9 Dec 2026, a bot chat on Antigravity): worker mail woke the chat again and again
    /// (`momo-mail`, tools, `NO_REPLY`), and a report arrived while the previous wake still ran. The mail row went
    /// into the transcript the moment it arrived, so the running turn's later steps landed under it: a reload read
    /// the earlier wake's work and its `NO_REPLY` as the later mail's turn. A row shown during a turn stays under
    /// that turn's work, where the live commit put it, and above the turn it wakes.
    #[test]
    fn mail_shown_while_a_wake_runs_stays_under_that_wakes_work() {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut bridge = AgentTranscriptBridge::default();
        let mail = |key: &str, ts: u64| {
            json!({"role": "custom", "customType": "momo.mail", "display": true, "entryId": key,
                "content": [{"type": "text", "text": key}], "timestamp": ts})
        };
        bridge.show_between_turns(mail("momo-mail:a", 900));
        let mut frames = Vec::new();
        for event in [
            AgentEvent::ToolCallStarted {
                call_id: "c1".to_owned(),
                name: "momo_session_read".to_owned(),
                arguments: Some(Box::new(json!({}))),
            },
            AgentEvent::ToolCallFinished {
                call_id: "c1".to_owned(),
                name: Some("momo_session_read".to_owned()),
                output: Some("ok".to_owned()),
                is_error: false,
            },
        ] {
            frames.extend(bridge.translate(backend, &event, 1, "agy-1", 1_000));
        }
        // The next report arrives while the first wake still works.
        bridge.show_between_turns(mail("momo-mail:b", 1_500));
        for event in [
            AgentEvent::TextDelta {
                text: "NO_REPLY".to_owned(),
                block_index: Some(0),
            },
            AgentEvent::TurnFinished {
                turn_id: Some("momo-mail:a".to_owned()),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
        ] {
            frames.extend(bridge.translate(backend, &event, 1, "agy-1", 2_000));
        }
        for event in [
            AgentEvent::TextDelta {
                text: "R3 done".to_owned(),
                block_index: Some(0),
            },
            AgentEvent::TurnFinished {
                turn_id: Some("momo-mail:b".to_owned()),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
        ] {
            frames.extend(bridge.translate(backend, &event, 2, "agy-1", 3_000));
        }
        let outline: Vec<String> = bridge
            .all_messages()
            .iter()
            .map(|m| {
                let text = m["content"][0]["text"].as_str().unwrap_or_default();
                let call = m["content"][0]["name"].as_str().unwrap_or_default();
                format!("{}:{text}{call}", m["role"].as_str().unwrap())
            })
            .collect();
        assert_eq!(
            outline,
            vec![
                "custom:momo-mail:a",
                "assistant:momo_session_read",
                "toolResult:ok",
                "assistant:NO_REPLY",
                "custom:momo-mail:b",
                "assistant:R3 done",
            ]
        );
        // The next turn's steps are not held under a row of an ended turn.
        assert!(bridge.mid_turn_rows.is_empty());
    }

    /// The owner's report (3 Dec 2026): on an Antigravity tab the reply showed above "안녕". The bridge never sent the
    /// prompt, so the renderer committed the reply at `agent_end` above its still-waiting local echo. Every turn now
    /// sends its prompt first, whatever the backend sends first, and commits it at the head of the run; the transcript
    /// a reload reads keeps the same order.
    #[test]
    fn every_turn_sends_its_prompt_before_its_reply_and_reload_keeps_the_order() {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut bridge = AgentTranscriptBridge::default();
        let delta = |text: &str| AgentEvent::TextDelta {
            text: text.to_owned(),
            block_index: Some(0),
        };
        let finished = || AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        };
        let run =
            |bridge: &mut AgentTranscriptBridge, turn_gen: u64, events: &[AgentEvent], now: u64| {
                let mut frames = Vec::new();
                for event in events {
                    frames.extend(bridge.translate(backend, event, turn_gen, "agy-1", now));
                }
                frame_outline(&frames)
            };

        // Turn 1: agy's reply arrives with no turn start (the reply is the first thing the backend says).
        bridge.record_user_message("agy-1", "안녕", &[], Some(1), 1_000);
        assert_eq!(
            run(
                &mut bridge,
                1,
                &[delta("안녕하세요! 무엇을 도와드릴까요?"), finished()],
                2_000
            ),
            vec![
                "agent_start",
                "turn_start",
                "message_start:user:안녕",
                "message_end:user:안녕",
                "message_start:assistant:",
                "message_update:assistant:",
                "message_end:assistant:안녕하세요! 무엇을 도와드릴까요?",
                "turn_end:assistant:안녕하세요! 무엇을 도와드릴까요?",
                "agent_end[user:안녕,assistant:안녕하세요! 무엇을 도와드릴까요?]",
            ]
        );

        // Turn 2 opens with a turn start, and the person steers while the reply streams.
        bridge.record_user_message("agy-1", "날씨 알려줘", &[], Some(2), 3_000);
        let started = AgentEvent::TurnStarted {
            turn_id: Some("t2".to_owned()),
            model: None,
            resume_handle: None,
        };
        let first = run(&mut bridge, 2, &[started, delta("맑")], 4_000);
        assert_eq!(
            first,
            vec![
                "agent_start",
                "turn_start",
                "message_start:user:날씨 알려줘",
                "message_end:user:날씨 알려줘",
                "message_start:assistant:",
                "message_update:assistant:",
            ]
        );
        bridge.record_user_message("agy-1", "서울 기준", &[], Some(2), 4_500);
        assert_eq!(
            run(&mut bridge, 2, &[delta("음"), finished()], 5_000),
            vec![
                "message_start:user:서울 기준",
                "message_end:user:서울 기준",
                "message_update:assistant:",
                "message_end:assistant:맑음",
                "turn_end:assistant:맑음",
                "agent_end[user:날씨 알려줘,user:서울 기준,assistant:맑음]",
            ]
        );

        // Turn 3 fails before the backend says anything: the prompt still goes out, before the error.
        bridge.record_user_message("agy-1", "다시", &[], Some(3), 6_000);
        let failed = AgentEvent::Error {
            code: "spawn_failed".to_owned(),
            message: "agy exited".to_owned(),
            retryable: false,
        };
        let stopped = AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Error,
            resume_handle: None,
        };
        assert_eq!(
            run(&mut bridge, 3, &[failed, stopped], 7_000),
            vec![
                "agent_start",
                "turn_start",
                "message_start:user:다시",
                "message_end:user:다시",
                "notice",
                "message_start:assistant:",
                "message_end:assistant:",
                "turn_end:assistant:",
                "agent_end[user:다시,assistant:]",
            ]
        );

        let expected = vec![
            "user:안녕",
            "assistant:안녕하세요! 무엇을 도와드릴까요?",
            "user:날씨 알려줘",
            "user:서울 기준",
            "assistant:맑음",
            "user:다시",
            "assistant:",
        ];
        let page = bridge
            .transcript_page(&json!({ "fromEnd": true, "limit": 50 }))
            .unwrap();
        assert_eq!(
            history_outline(page["messages"].as_array().unwrap()),
            expected
        );
        // Every committed message keeps one entry id, live and read back alike.
        let ids: Vec<&str> = page["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["entryId"].as_str().unwrap())
            .collect();
        let unique: std::collections::HashSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len());

        // A reload seeds a fresh bridge from the stored messages: same order, and nothing is sent again.
        let mut reloaded = AgentTranscriptBridge::default();
        reloaded.hydrate_history("agy-1", bridge.all_messages());
        assert_eq!(history_outline(&reloaded.all_messages()), expected);
        assert_eq!(
            run(&mut reloaded, 4, &[delta("x"), finished()], 8_000)[..3],
            ["agent_start", "turn_start", "message_start:assistant:"]
        );
    }

    /// A provider CLI that takes every turn and has no mid-turn steer (Antigravity's default `steer`).
    struct SteerlessCli;

    impl AgentAdapter for SteerlessCli {
        fn id(&self) -> BackendId {
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity)
        }
        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::provider_cli(crate::agent::ProviderCliKind::Antigravity)
        }
        fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
            Box::pin(async { InstalledBackend::available(self.id(), DiscoverySource::UserInstall) })
        }
        fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            Box::pin(async move { Ok(quiet_session(self, spec.session_id)) })
        }
        fn send_turn<'a>(
            &'a self,
            _session: &'a AgentSession,
            _input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        test_lifecycle!();
    }

    /// An explicit replacement prompt still closes the old transcript, keeping its late events separate.
    #[tokio::test]
    async fn a_replacement_prompt_ends_the_replaced_turn_and_commits_only_its_own_prompt() {
        use super::super::lane::Msg;

        let adapter: Arc<dyn AgentAdapter> = Arc::new(SteerlessCli);
        let mut backend = test_backend(Arc::clone(&adapter), "tab-agy").await;
        let (inbox, mut rx) = mpsc::unbounded_channel();
        // What the lane does with each event (`Lane::on_agent_event`).
        let feed = |backend: &mut AgentBackend, turn_gen: u64, events: Vec<AgentEvent>| {
            let mut frames = Vec::new();
            for event in events {
                if let Some(event_gen) = backend.accept_event(Some(turn_gen), &event) {
                    frames.extend(
                        backend
                            .translate_event(&event, event_gen, "agy-1", 2_000)
                            .unwrap_or_default(),
                    );
                }
            }
            frame_outline(&frames)
        };
        let delta = |text: &str| AgentEvent::TextDelta {
            text: text.to_owned(),
            block_index: Some(0),
        };
        let started = |id: &str| AgentEvent::TurnStarted {
            turn_id: Some(id.to_owned()),
            model: None,
            resume_handle: None,
        };
        let finished = |id: &str| AgentEvent::TurnFinished {
            turn_id: Some(id.to_owned()),
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        };

        let mut reply = None;
        backend
            .dispatch_command(
                r#"{"type":"prompt","id":"p1","message":"안녕"}"#,
                "tab-agy",
                "/repo",
                1,
                1,
                1_000,
                inbox.clone(),
                &mut reply,
            )
            .unwrap();
        assert!(matches!(
            rx.recv().await,
            Some(Msg::AgentCommandDone { result: Ok(_), .. })
        ));
        assert_eq!(
            feed(&mut backend, 1, vec![started("turn-1"), delta("안녕하")]),
            vec![
                "agent_start",
                "turn_start",
                "message_start:user:안녕",
                "message_end:user:안녕",
                "message_start:assistant:",
                "message_update:assistant:",
            ]
        );

        assert_eq!(
            feed(&mut backend, 1, vec![delta("세요")]),
            vec!["message_update:assistant:"]
        );
        backend
            .dispatch_command(
                r#"{"type":"prompt","id":"s1","message":"날씨 알려줘"}"#,
                "tab-agy",
                "/repo",
                2,
                1,
                1_500,
                inbox,
                &mut None,
            )
            .unwrap();
        assert!(matches!(
            rx.recv().await,
            Some(Msg::AgentCommandDone { result: Ok(_), .. })
        ));

        // Turn 1's late reply and end are stale.
        assert!(feed(&mut backend, 1, vec![delta("!"), finished("turn-1")]).is_empty());
        let mut frames = Vec::new();
        for event in [started("turn-2"), delta("맑음"), finished("turn-2")] {
            let event_gen = backend.accept_event(Some(2), &event).unwrap();
            frames.extend(
                backend
                    .translate_event(&event, event_gen, "agy-1", 3_000)
                    .unwrap(),
            );
        }
        assert_eq!(
            frame_outline(&frames),
            vec![
                // Turn 1 ends first: its prompt and what it said so far, as one run.
                "message_end:assistant:안녕하세요",
                "turn_end:assistant:안녕하세요",
                "agent_end[user:안녕,assistant:안녕하세요]",
                // Turn 2: its own prompt, then its reply, and nothing of turn 1.
                "agent_start",
                "turn_start",
                "message_start:user:날씨 알려줘",
                "message_end:user:날씨 알려줘",
                "message_start:assistant:",
                "message_update:assistant:",
                "message_end:assistant:맑음",
                "turn_end:assistant:맑음",
                "agent_end[user:날씨 알려줘,assistant:맑음]",
            ]
        );
        assert_eq!(frames[0]["message"]["stopReason"], "aborted");
        assert_eq!(
            frames.iter().filter(|f| f["type"] == "agent_end").count(),
            2
        );

        let expected = vec![
            "user:안녕",
            "assistant:안녕하세요",
            "user:날씨 알려줘",
            "assistant:맑음",
        ];
        assert_eq!(
            history_outline(&backend.transcript.all_messages()),
            expected
        );
        let mut reloaded = AgentTranscriptBridge::default();
        reloaded.hydrate_history("agy-1", backend.transcript.all_messages());
        assert_eq!(history_outline(&reloaded.all_messages()), expected);
    }

    /// Codex review of item 153 (P2-1): a backend whose turn says something (an error notice here) before its own
    /// start opens the run then; the start that follows in the same generation starts nothing again, and the run
    /// keeps its first start time.
    #[test]
    fn a_turn_start_after_an_earlier_event_of_its_turn_starts_the_run_once() {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut bridge = AgentTranscriptBridge::default();
        bridge.record_user_message("agy-1", "안녕", &[], Some(1), 1_000);
        let mut frames = Vec::new();
        for (event, now) in [
            (
                AgentEvent::Error {
                    code: "antigravity_mode_notice".to_owned(),
                    message: "read-only mode".to_owned(),
                    retryable: false,
                },
                2_000,
            ),
            (
                AgentEvent::TurnStarted {
                    turn_id: Some("t1".to_owned()),
                    model: Some("gemini-3-pro".to_owned()),
                    resume_handle: None,
                },
                3_000,
            ),
            (
                AgentEvent::TextDelta {
                    text: "안녕하세요".to_owned(),
                    block_index: Some(0),
                },
                4_000,
            ),
            (
                AgentEvent::TurnFinished {
                    turn_id: Some("t1".to_owned()),
                    reason: TurnFinishReason::Completed,
                    resume_handle: None,
                },
                5_000,
            ),
        ] {
            frames.extend(bridge.translate(backend, &event, 1, "agy-1", now));
        }
        assert_eq!(
            frame_outline(&frames),
            vec![
                "agent_start",
                "turn_start",
                "message_start:user:안녕",
                "message_end:user:안녕",
                "notice",
                "message_start:assistant:",
                "message_update:assistant:",
                "message_end:assistant:안녕하세요",
                "turn_end:assistant:안녕하세요",
                "agent_end[user:안녕,assistant:안녕하세요]",
            ]
        );
        let count = |kind: &str| frames.iter().filter(|f| f["type"] == kind).count();
        assert_eq!(count("agent_start"), 1);
        assert_eq!(count("turn_start"), 1);
        // The reply carries the time its step opened and the model the turn start named.
        let reply = &frames.last().unwrap()["messages"][1];
        assert_eq!(reply["timestamp"], 4_000);
        assert_eq!(reply["model"], "gemini-3-pro");
    }

    /// Codex delta review of item 153 (BLOCKER 1): the person replaces turn 1 before it says anything. Turn 1's
    /// events are stale and never heard, so its prompt never went out; the replacing turn's first event ends turn 1
    /// as a run of its prompt alone, and turn 2 sends and commits only its own prompt and reply.
    #[test]
    fn a_turn_replaced_before_its_first_event_never_lends_its_prompt_to_the_next_turn() {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut bridge = AgentTranscriptBridge::default();
        bridge.record_user_message("agy-1", "Q1", &[], Some(1), 1_000);
        bridge.record_user_message("agy-1", "Q2", &[], Some(2), 1_500);
        let mut frames = Vec::new();
        for event in [
            AgentEvent::TextDelta {
                text: "R2".to_owned(),
                block_index: Some(0),
            },
            AgentEvent::TurnFinished {
                turn_id: None,
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
        ] {
            frames.extend(bridge.translate(backend, &event, 2, "agy-1", 2_000));
        }
        assert_eq!(
            frame_outline(&frames),
            vec![
                // Turn 1 ends first, on its own: its prompt, no reply.
                "agent_start",
                "turn_start",
                "message_start:user:Q1",
                "message_end:user:Q1",
                "turn_end",
                "agent_end[user:Q1]",
                // Turn 2: its prompt, then its reply, and nothing of turn 1.
                "agent_start",
                "turn_start",
                "message_start:user:Q2",
                "message_end:user:Q2",
                "message_start:assistant:",
                "message_update:assistant:",
                "message_end:assistant:R2",
                "turn_end:assistant:R2",
                "agent_end[user:Q2,assistant:R2]",
            ]
        );
        assert!(bridge.pending_users.is_empty());
        assert_eq!(
            history_outline(&bridge.all_messages()),
            vec!["user:Q1", "user:Q2", "assistant:R2"]
        );
    }

    /// Codex delta review of item 153 (BLOCKER 4): the lane checks an event's generation, then translates it; a
    /// `steer` run as a new turn can advance the generation on another task in between. The event keeps the
    /// generation it was checked as: a turn-1 delta is dropped as stale, never translated as the new turn's.
    #[test]
    fn an_event_checked_before_the_generation_advanced_is_never_translated_as_the_newer_turn() {
        let mut backend = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
            None,
            None,
            None,
        );
        let delta = |text: &str| AgentEvent::TextDelta {
            text: text.to_owned(),
            block_index: Some(0),
        };
        let (g1, _) = backend.begin_turn(None);
        backend
            .transcript
            .record_user_message("agy-1", "Q1", &[], Some(g1), 1_000);
        let event_gen = backend.accept_event(Some(g1), &delta("R1")).unwrap();
        let first = backend
            .translate_event(&delta("R1"), event_gen, "agy-1", 1_100)
            .unwrap();
        assert_eq!(
            frame_outline(&first),
            vec![
                "agent_start",
                "turn_start",
                "message_start:user:Q1",
                "message_end:user:Q1",
                "message_start:assistant:",
                "message_update:assistant:",
            ]
        );

        // Turn 1's next delta passes the check, then a steer fallback starts turn 2 before it is translated.
        let stale = delta(" stale");
        let event_gen = backend.accept_event(Some(g1), &stale).unwrap();
        assert_eq!(event_gen, g1);
        let (g2, _) = backend.begin_turn(None);
        backend
            .transcript
            .record_user_message("agy-1", "Q2", &[], Some(g2), 1_200);
        assert!(
            backend
                .translate_event(&stale, event_gen, "agy-1", 1_300)
                .is_none(),
            "a turn-1 delta is never translated as turn 2's"
        );
        assert_eq!(backend.transcript.turn_gen, g1);
        assert_eq!(backend.transcript.text, "R1");

        let mut frames = Vec::new();
        for event in [
            delta("R2"),
            AgentEvent::TurnFinished {
                turn_id: None,
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
        ] {
            let event_gen = backend.accept_event(Some(g2), &event).unwrap();
            frames.extend(
                backend
                    .translate_event(&event, event_gen, "agy-1", 2_000)
                    .unwrap(),
            );
        }
        let outline = frame_outline(&frames);
        assert_eq!(outline[2], "agent_end[user:Q1,assistant:R1]");
        assert_eq!(outline.last().unwrap(), "agent_end[user:Q2,assistant:R2]");
        assert!(!serde_json::to_string(&frames).unwrap().contains("stale"));
    }

    #[test]
    fn identical_dispatches_do_not_share_a_completion() {
        let mut turns = super::TurnGenState::default();
        let id = crate::agent::journal::dispatch_turn_id("again");
        let (_, first) = turns.begin_turn(Some(id.clone()));
        let (_, next) = turns.begin_turn(Some(id));
        assert_ne!(first, next);
        let done = |id| AgentEvent::TurnFinished {
            turn_id: Some(id),
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        };
        assert!(!turns.accept_event(None, &done(first)));
        assert!(turns.active_turn_in_flight);
        assert!(turns.accept_event(None, &done(next)));
    }

    #[test]
    fn late_start_or_done_from_turn_n_never_affects_turn_n_plus_1() {
        let mut backend = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            None,
            None,
            None,
        );
        // Dispatch turn 1 (gen 1) and supersede with turn 2 (gen 2) before turn 1's start arrives.
        let (g1, _id1) = backend.begin_turn(None);
        let (g2, _id2) = backend.begin_turn(None);
        assert_eq!(g1, 1);
        assert_eq!(g2, 2);

        // Late tagged TurnStarted, TextDelta, and TurnFinished from turn 1 must ALL be dropped.
        assert!(!backend.accepts(
            Some(g1),
            &AgentEvent::TurnStarted {
                turn_id: Some("provider-resp-1".into()),
                model: None,
                resume_handle: None,
            },
        ));
        assert!(!backend.accepts(
            Some(g1),
            &AgentEvent::TextDelta {
                text: "stale delta".into(),
                block_index: Some(0),
            },
        ));
        assert!(!backend.accepts(
            Some(g1),
            &AgentEvent::TurnFinished {
                turn_id: Some("provider-resp-1".into()),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
        ));
        assert!(
            backend.active_turn_in_flight(),
            "turn 2 must still be in flight after stale turn 1 events"
        );

        // Even an untagged late TurnStarted with an unrecognized provider ID must not be stamped as gen 2.
        assert!(!backend.accepts(
            None,
            &AgentEvent::TurnStarted {
                turn_id: Some("provider-resp-1-untagged".into()),
                model: None,
                resume_handle: None,
            },
        ));

        // Turn 2's own tagged TurnStarted, delta, and TurnFinished are accepted cleanly.
        assert!(backend.accepts(
            Some(g2),
            &AgentEvent::TurnStarted {
                turn_id: Some("provider-resp-2".into()),
                model: None,
                resume_handle: None,
            },
        ));
        assert!(backend.accepts(
            Some(g2),
            &AgentEvent::TextDelta {
                text: "fresh delta".into(),
                block_index: Some(0),
            },
        ));
        assert!(backend.accepts(
            Some(g2),
            &AgentEvent::TurnFinished {
                turn_id: Some("provider-resp-2".into()),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
        ));
        assert!(!backend.active_turn_in_flight());
    }

    #[tokio::test]
    async fn unsupported_steers_wait_for_the_request_boundary_without_cancelling_tools() {
        struct TurnGenRecordingCliAdapter {
            mid_turn_steer: bool,
            recorded_turn_gens: Arc<StdMutex<Vec<Option<u64>>>>,
        }

        impl AgentAdapter for TurnGenRecordingCliAdapter {
            fn id(&self) -> BackendId {
                BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode)
            }
            fn capabilities(&self) -> AgentCapabilities {
                let mut caps =
                    AgentCapabilities::provider_cli(crate::agent::ProviderCliKind::ClaudeCode);
                caps.mid_turn_steer = self.mid_turn_steer;
                caps
            }
            fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
                Box::pin(async {
                    InstalledBackend::available(self.id(), DiscoverySource::UserInstall)
                })
            }
            fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
                Box::pin(async move { Ok(quiet_session(self, spec.session_id)) })
            }
            fn send_turn<'a>(
                &'a self,
                _session: &'a AgentSession,
                input: TurnInput,
            ) -> BoxFuture<'a, Result<(), AgentError>> {
                let gens = Arc::clone(&self.recorded_turn_gens);
                Box::pin(async move {
                    gens.lock().unwrap().push(input.turn_gen);
                    Ok(())
                })
            }
            test_lifecycle!();
        }

        // Test BOTH capability-declared fallback (`mid_turn_steer: false`) AND runtime
        // `UnsupportedCapability` fallback (`mid_turn_steer: true` with default `steer()`).
        for mid_turn_steer in [false, true] {
            let recorded = Arc::new(StdMutex::new(Vec::new()));
            let adapter: Arc<dyn AgentAdapter> = Arc::new(TurnGenRecordingCliAdapter {
                mid_turn_steer,
                recorded_turn_gens: Arc::clone(&recorded),
            });
            let mut backend = test_backend(Arc::clone(&adapter), "tab-steer-gen").await;

            let (inbox, mut rx) = mpsc::unbounded_channel();
            // Turn 1 via prompt => turn_gen = 1.
            let mut r1 = None;
            backend
                .dispatch_command(
                    r#"{"type":"prompt","id":"p1","message":"first turn"}"#,
                    "tab-steer-gen",
                    "/repo",
                    1,
                    1,
                    1_700_000_000_000,
                    inbox.clone(),
                    &mut r1,
                )
                .unwrap();
            let super::super::lane::Msg::AgentCommandDone { result: res1, .. } =
                rx.recv().await.unwrap()
            else {
                panic!("expected AgentCommandDone for prompt");
            };
            assert!(res1.is_ok());

            // Both the local steer and a shared viewer's host-decided prompt take the safe path.
            let request = if mid_turn_steer {
                json!({"type":"steer","id":"s1","message":"redirect"})
            } else {
                json!({"type":"prompt","streamingBehavior":"steer","id":"s1","message":"redirect"})
            };
            backend
                .dispatch_request(
                    &request,
                    "tab-steer-gen",
                    "/repo",
                    2,
                    1,
                    1001,
                    inbox.clone(),
                    &mut None,
                    true,
                )
                .unwrap();
            let Some(super::super::lane::Msg::AgentPromptUnsent { entry_id, .. }) = rx.recv().await
            else {
                panic!("unsupported input is not yet in the transcript")
            };
            backend.transcript.drop_unsent_prompt(&entry_id);
            let Some(super::super::lane::Msg::AgentSteerReplacement {
                request,
                seq,
                turn_gen,
                ..
            }) = rx.recv().await
            else {
                panic!("the lane must decide when this request can start")
            };
            assert_eq!(turn_gen, 1);
            backend.enqueue_instruction(request, seq, 1001);
            assert_eq!(backend.queue_snapshot()["steering"][0]["text"], "redirect");
            assert_eq!(backend.queue_snapshot()["followUp"], json!([]));
            assert_eq!(*recorded.lock().unwrap(), vec![Some(1)]);
            assert!(backend.accepts(
                Some(1),
                &AgentEvent::TurnFinished {
                    turn_id: Some("turn-1".into()),
                    reason: TurnFinishReason::Completed,
                    resume_handle: None,
                }
            ));
            let next = backend.judge.queue.pop_front().unwrap();
            backend
                .dispatch_request(
                    &next.request,
                    "tab-steer-gen",
                    "/repo",
                    next.seq,
                    1,
                    1002,
                    inbox,
                    &mut None,
                    true,
                )
                .unwrap();
            assert!(matches!(
                rx.recv().await,
                Some(super::super::lane::Msg::AgentCommandDone { result: Ok(_), .. })
            ));
            assert_eq!(*recorded.lock().unwrap(), vec![Some(1), Some(2)]);
            // Delayed events from turn 1 MUST now be rejected while turn 2's events are accepted.
            assert!(!backend.accepts(
                Some(1),
                &AgentEvent::TurnFinished {
                    turn_id: Some("turn-1".into()),
                    reason: TurnFinishReason::Completed,
                    resume_handle: None,
                },
            ));
            assert!(backend.accepts(
                Some(2),
                &AgentEvent::TurnFinished {
                    turn_id: Some("turn-2".into()),
                    reason: TurnFinishReason::Completed,
                    resume_handle: None,
                },
            ));
        }
    }

    #[test]
    fn transcript_bridge_keeps_distinct_content_indices_when_thinking_and_text_share_block_zero() {
        let mut bridge = AgentTranscriptBridge::default();
        let f1 = bridge.translate(
            BackendId::DirectApi(DirectApiProvider::OpenRouter),
            &AgentEvent::ThinkingDelta {
                text: "plan ".into(),
                block_index: Some(0),
            },
            1,
            "or-sess",
            100,
        );
        let f2 = bridge.translate(
            BackendId::DirectApi(DirectApiProvider::OpenRouter),
            &AgentEvent::TextDelta {
                text: "reply".into(),
                block_index: Some(0),
            },
            1,
            "or-sess",
            101,
        );
        let thinking_idx = f1
            .iter()
            .find(|f| f["type"] == "message_update")
            .unwrap()["assistantMessageEvent"]["contentIndex"]
            .as_u64()
            .unwrap();
        let text_idx = f2
            .iter()
            .find(|f| f["type"] == "message_update")
            .unwrap()["assistantMessageEvent"]["contentIndex"]
            .as_u64()
            .unwrap();
        assert_ne!(
            thinking_idx, text_idx,
            "thinking and text updates must never collide on the same contentIndex"
        );
    }

    type TaggedEventTx = mpsc::Sender<(Option<u64>, AgentEvent)>;

    enum SteerWait {
        EveryCall,
        FirstOnly,
    }

    struct SteerFallbackAdapter {
        wait: SteerWait,
        steer_calls: AtomicUsize,
        steer_entered: Notify,
        release_steer: Notify,
        dispatched_turns: StdMutex<Vec<(String, Option<u64>)>>,
        emit_tx: StdMutex<Option<TaggedEventTx>>,
    }

    impl AgentAdapter for SteerFallbackAdapter {
        fn id(&self) -> BackendId {
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex)
        }
        fn capabilities(&self) -> AgentCapabilities {
            let mut caps = AgentCapabilities::provider_cli(crate::agent::ProviderCliKind::Codex);
            caps.mid_turn_steer = true;
            caps
        }
        fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
            Box::pin(async { InstalledBackend::available(self.id(), DiscoverySource::UserInstall) })
        }
        fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            Box::pin(async move {
                let (tx, rx) = mpsc::channel(32);
                *self.emit_tx.lock().unwrap() = Some(tx);
                Ok(AgentSession::new_tagged(
                    spec.session_id,
                    self.id(),
                    self.capabilities(),
                    rx,
                ))
            })
        }
        fn send_turn<'a>(
            &'a self,
            _session: &'a AgentSession,
            input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async move {
                self.dispatched_turns
                    .lock()
                    .unwrap()
                    .push((input.prompt.clone(), input.turn_gen));
                let tx = self.emit_tx.lock().unwrap().clone();
                if let Some(tx) = tx {
                    let _ = tx
                        .send((
                            input.turn_gen,
                            AgentEvent::TurnStarted {
                                turn_id: input.turn_id.clone(),
                                model: None,
                                resume_handle: None,
                            },
                        ))
                        .await;
                    let _ = tx
                        .send((
                            input.turn_gen,
                            AgentEvent::TextDelta {
                                text: format!("reply: {}", input.prompt),
                                block_index: Some(0),
                            },
                        ))
                        .await;
                    let _ = tx
                        .send((
                            input.turn_gen,
                            AgentEvent::TurnFinished {
                                turn_id: input.turn_id,
                                reason: TurnFinishReason::Completed,
                                resume_handle: None,
                            },
                        ))
                        .await;
                }
                Ok(())
            })
        }
        fn steer<'a>(
            &'a self,
            _session: &'a AgentSession,
            _input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            let wait = match self.wait {
                SteerWait::EveryCall => true,
                SteerWait::FirstOnly => self.steer_calls.fetch_add(1, Ordering::Relaxed) == 0,
            };
            Box::pin(async move {
                if wait {
                    self.steer_entered.notify_one();
                    self.release_steer.notified().await;
                }
                Err(AgentError::UnsupportedCapability {
                    backend: self.id(),
                    capability: "mid_turn_steer".to_owned(),
                })
            })
        }
        test_lifecycle!();
    }

    async fn steer_fallback_backend(
        tab_id: &str,
        wait: SteerWait,
    ) -> (AgentBackend, AgentEventStream, Arc<SteerFallbackAdapter>) {
        let adapter = Arc::new(SteerFallbackAdapter {
            wait,
            steer_calls: AtomicUsize::new(0),
            steer_entered: Notify::new(),
            release_steer: Notify::new(),
            dispatched_turns: StdMutex::new(Vec::new()),
            emit_tx: StdMutex::new(None),
        });
        let mut session = adapter
            .start(SessionSpec::new(tab_id, "/repo"))
            .await
            .unwrap();
        let events = session.take_events().expect("event receiver");

        let mut backend = AgentBackend::new(adapter.id(), None, None, None);
        backend.active = Some(active_agent(adapter.clone(), session));
        (backend, events, adapter)
    }

    #[tokio::test]
    async fn concurrent_steer_fallback_never_inverts_turn_gen_or_drops_newer_prompt_responses() {
        let (mut backend, mut events, adapter) =
            steer_fallback_backend("tab-steer-race", SteerWait::EveryCall).await;
        let (inbox, mut rx) = mpsc::unbounded_channel();

        // 1. Prompt 1 starts with turn_gen = 1.
        let mut r1 = None;
        backend
            .dispatch_command(
                r#"{"type":"prompt","id":"p1","message":"first"}"#,
                "tab-steer-race",
                "/repo",
                1,
                1,
                1_700_000_000_000,
                inbox.clone(),
                &mut r1,
            )
            .unwrap();
        let super::super::lane::Msg::AgentCommandDone { result: res1, .. } =
            rx.recv().await.unwrap()
        else {
            panic!("expected AgentCommandDone for prompt 1");
        };
        assert!(res1.is_ok());

        // Drain prompt 1 events.
        for _ in 0..3 {
            let (gen_opt, ev) = events.recv_tagged().await.unwrap();
            assert_eq!(gen_opt, Some(1));
            assert!(backend.accepts(gen_opt, &ev));
        }

        // 2. Steer is dispatched while turn_gen = 1 and suspends inside adapter.steer().
        let mut r_steer = None;
        backend
            .dispatch_command(
                r#"{"type":"steer","id":"s1","message":"stale redirect"}"#,
                "tab-steer-race",
                "/repo",
                2,
                1,
                1_700_000_000_001,
                inbox.clone(),
                &mut r_steer,
            )
            .unwrap();
        adapter.steer_entered.notified().await;

        // 3. Before steer resolves its UnsupportedCapability fallback, a newer Prompt 2 starts (turn_gen = 2).
        let mut r2 = None;
        backend
            .dispatch_command(
                r#"{"type":"prompt","id":"p2","message":"newer prompt"}"#,
                "tab-steer-race",
                "/repo",
                3,
                1,
                1_700_000_000_002,
                inbox,
                &mut r2,
            )
            .unwrap();
        assert_eq!(backend.current_turn_gen(), 2);

        // 4. Release the suspended steer so it returns UnsupportedCapability concurrently with Prompt 2.
        adapter.release_steer.notify_one();

        let mut results_by_seq = std::collections::HashMap::new();
        for _ in 0..2 {
            let super::super::lane::Msg::AgentCommandDone { seq, result, .. } =
                next_lane_msg(&mut rx).await.unwrap()
            else {
                panic!("expected AgentCommandDone");
            };
            results_by_seq.insert(seq, result);
        }
        assert!(
            results_by_seq[&3].is_ok(),
            "newer prompt (seq 3) must succeed: {:?}",
            results_by_seq[&3]
        );
        let steer_err = results_by_seq[&2].as_ref().expect_err(
            "superseded steer (seq 2) must return an explicit error instead of silent Ok",
        );
        assert_eq!(steer_err.code, "busy");

        // Generation must remain 2 (steer fallback must NOT have inverted it to 3).
        assert_eq!(backend.current_turn_gen(), 2);
        assert_eq!(
            *adapter.dispatched_turns.lock().unwrap(),
            vec![
                ("first".to_owned(), Some(1)),
                ("newer prompt".to_owned(), Some(2)),
            ],
            "superseded steer must not dispatch a fallback turn after a newer prompt started"
        );

        // Every event from Prompt 2 (turn_gen = 2) MUST be accepted (never dropped!).
        let mut accepted_texts = Vec::new();
        for _ in 0..3 {
            let (gen_opt, ev) = events.recv_tagged().await.unwrap();
            assert_eq!(gen_opt, Some(2));
            assert!(
                backend.accepts(gen_opt, &ev),
                "newer prompt event {ev:?} must NEVER be dropped"
            );
            if let AgentEvent::TextDelta { text, .. } = ev {
                accepted_texts.push(text);
            }
        }
        assert_eq!(accepted_texts, vec!["reply: newer prompt".to_owned()]);
    }

    #[tokio::test]
    async fn concurrent_steer_fallbacks_in_same_generation_never_silently_succeed_without_sending()
    {
        let (mut backend, mut events, adapter) =
            steer_fallback_backend("tab-two-steers", SteerWait::FirstOnly).await;
        let (inbox, mut rx) = mpsc::unbounded_channel();

        // Prompt 1 establishes turn_gen = 1.
        let mut r1 = None;
        backend
            .dispatch_command(
                r#"{"type":"prompt","id":"p1","message":"initial"}"#,
                "tab-two-steers",
                "/repo",
                1,
                1,
                1_700_000_000_000,
                inbox.clone(),
                &mut r1,
            )
            .unwrap();
        let super::super::lane::Msg::AgentCommandDone { result: res1, .. } =
            rx.recv().await.unwrap()
        else {
            panic!("expected AgentCommandDone for prompt 1");
        };
        assert!(res1.is_ok());
        // What the lane does with each event (`Lane::on_agent_event`).
        let feed = |backend: &mut AgentBackend, gen_opt: Option<u64>, ev: &AgentEvent| {
            let event_gen = backend.accept_event(gen_opt, ev).expect("accepted");
            backend
                .translate_event(ev, event_gen, "tab-two-steers", 1_700_000_000_000)
                .expect("current generation")
        };
        for _ in 0..3 {
            let (gen_opt, ev) = events.recv_tagged().await.unwrap();
            feed(&mut backend, gen_opt, &ev);
        }

        // Dispatch two concurrent `steer` calls while `turn_gen == 1`.
        let mut rs1 = None;
        backend
            .dispatch_command(
                r#"{"type":"steer","id":"s1","message":"first steer"}"#,
                "tab-two-steers",
                "/repo",
                2,
                1,
                1_700_000_000_001,
                inbox.clone(),
                &mut rs1,
            )
            .unwrap();
        adapter.steer_entered.notified().await;

        let mut rs2 = None;
        backend
            .dispatch_command(
                r#"{"type":"steer","id":"s2","message":"second steer"}"#,
                "tab-two-steers",
                "/repo",
                3,
                1,
                1_700_000_000_002,
                inbox,
                &mut rs2,
            )
            .unwrap();

        // Release the first steer: it falls back to turn_gen = 2; the second steer sees
        // turn_gen advanced to 2 and MUST return an explicit error instead of silent Ok.
        adapter.release_steer.notify_one();

        // The lane applies each steer's note of its prompt to the transcript (`Lane::handle`).
        let mut results_by_seq = std::collections::HashMap::new();
        let mut unsent = 0;
        while results_by_seq.len() < 2 {
            match rx.recv().await.unwrap() {
                super::super::lane::Msg::AgentCommandDone { seq, result, .. } => {
                    results_by_seq.insert(seq, result);
                }
                super::super::lane::Msg::AgentPromptTurn {
                    entry_id, turn_gen, ..
                } => backend.transcript.assign_prompt_turn(&entry_id, turn_gen),
                super::super::lane::Msg::AgentPromptUnsent { entry_id, .. } => {
                    unsent += 1;
                    backend.transcript.drop_unsent_prompt(&entry_id);
                }
                _ => panic!("unexpected lane message"),
            }
        }
        assert_eq!(unsent, 1, "the losing steer's prompt is dropped");

        assert!(
            results_by_seq[&2].is_ok(),
            "first steer fallback (seq 2) must succeed: {:?}",
            results_by_seq[&2]
        );
        let second_err = results_by_seq[&3].as_ref().expect_err(
            "second concurrent steer (seq 3) must never silently return Ok without being sent",
        );
        assert_eq!(second_err.code, "busy");

        assert_eq!(backend.current_turn_gen(), 2);
        assert_eq!(
            *adapter.dispatched_turns.lock().unwrap(),
            vec![
                ("initial".to_owned(), Some(1)),
                ("first steer".to_owned(), Some(2)),
            ]
        );

        // The losing steer was never sent: it is in neither the waiting prompts nor the transcript.
        assert_eq!(backend.transcript.pending_users.len(), 1);
        assert_eq!(
            history_outline(&backend.transcript.all_messages()),
            vec![
                "user:initial",
                "assistant:reply: initial",
                "user:first steer"
            ]
        );

        let mut accepted_texts = Vec::new();
        let mut frames = Vec::new();
        for _ in 0..3 {
            let (gen_opt, ev) = events.recv_tagged().await.unwrap();
            assert_eq!(gen_opt, Some(2));
            frames.extend(feed(&mut backend, gen_opt, &ev));
            if let AgentEvent::TextDelta { text, .. } = ev {
                accepted_texts.push(text);
            }
        }
        assert_eq!(accepted_texts, vec!["reply: first steer".to_owned()]);
        // The winning turn sends and commits its own prompt and reply, never the losing steer's prompt.
        assert_eq!(
            frame_outline(&frames),
            vec![
                "agent_start",
                "turn_start",
                "message_start:user:first steer",
                "message_end:user:first steer",
                "message_start:assistant:",
                "message_update:assistant:",
                "message_end:assistant:reply: first steer",
                "turn_end:assistant:reply: first steer",
                "agent_end[user:first steer,assistant:reply: first steer]",
            ]
        );
        assert!(
            !serde_json::to_string(&frames)
                .unwrap()
                .contains("second steer")
        );
        assert!(backend.transcript.pending_users.is_empty());
        assert_eq!(
            history_outline(&backend.transcript.all_messages()),
            vec![
                "user:initial",
                "assistant:reply: initial",
                "user:first steer",
                "assistant:reply: first steer",
            ]
        );
    }

    #[test]
    fn one_turn_speed_follows_the_requested_model_and_provider_without_changing_the_tab() {
        let router = BackendId::DirectApi(DirectApiProvider::OpenRouter);
        let mut tab = AgentBackend::new(router, Some("openai/gpt-5.4".into()), None, None)
            .with_speed(SpeedMode::Fast);
        let session = tab.build_spec("speed", ".");
        assert_eq!(session.speed, SpeedMode::Fast);
        for (request, expected) in [
            (
                json!({"model":"anthropic/claude-sonnet-4-6"}),
                SpeedMode::Standard,
            ),
            (json!({"subProvider":"anthropic"}), SpeedMode::Standard),
            (json!({"model":"google/gemini"}), SpeedMode::Fast),
            (json!({}), SpeedMode::Fast),
        ] {
            let mut turn = TurnInput::text("go");
            tab.choose_turn_options(&request, &mut turn);
            assert_eq!(session.effective_speed(Some(&turn)), expected, "{request}");
            assert_eq!(turn.speed, Some(expected));
        }
    }

    #[tokio::test]
    async fn speed_is_gated_per_model_rides_each_turn_and_resets_on_a_model_without_it() {
        use crate::agent::speed::{RESUME_SPEED_KEY, SpeedMode};

        // A restored handle's speed comes back only on a model that still offers it.
        let backend_id = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let mut saved = ResumeHandle::new(backend_id, "direct:speed-0");
        saved
            .metadata
            .insert(RESUME_SPEED_KEY.to_owned(), "fast".to_owned());
        let restored = AgentBackend::new(
            backend_id,
            Some("claude-opus-5-5".into()),
            None,
            Some(saved.clone()),
        )
        .with_account(None, None, BTreeMap::new());
        assert_eq!(restored.speed, SpeedMode::Fast);
        assert_eq!(restored.live_snapshot().speed, SpeedMode::Fast);
        let clamped = AgentBackend::new(
            backend_id,
            Some("claude-sonnet-4-6".into()),
            None,
            Some(saved),
        )
        .with_account(None, None, BTreeMap::new());
        assert_eq!(clamped.speed, SpeedMode::Standard);
        assert_eq!(clamped.live_snapshot().speed, SpeedMode::Standard);
        // An unprefixed OpenRouter model gets its family only when its account is attached.
        let router = BackendId::DirectApi(DirectApiProvider::OpenRouter);
        let mut handle = ResumeHandle::new(router, "direct:router");
        speed::stamp_handle(&mut handle, SpeedMode::Fast);
        let router_tab = AgentBackend::new(router, Some("gpt-5.4".into()), None, Some(handle))
            .with_account(None, Some("openai".into()), BTreeMap::new());
        assert_eq!(router_tab.turn_speed(), Some(SpeedMode::Fast));
        assert_eq!(
            router_tab
                .resume_handle
                .as_ref()
                .and_then(speed::speed_of_handle),
            Some(SpeedMode::Fast)
        );
        // A role's speed (`sidecar.open {speed}`) is clamped the same way.
        assert_eq!(
            AgentBackend::new(backend_id, Some("claude-opus-5-5".into()), None, None)
                .with_speed(SpeedMode::Ultrafast)
                .speed,
            SpeedMode::Standard
        );

        let seen = Arc::new(StdMutex::new(Vec::new()));
        let mut reg = AdapterRegistry::new();
        reg.register(Arc::new(DirectProbe::Speed(Arc::clone(&seen))));
        let mut backend = AgentBackend::new(backend_id, Some("claude-opus-5-5".into()), None, None);
        backend.registry = Some(Arc::new(reg));
        let (inbox, mut rx, started) = spawn_test_lane(&mut backend, "tab-speed").await;
        backend.resume_handle = started.session.resume_handle().cloned();
        backend.active = Some(active_agent(started.adapter, started.session));

        let mut seq = 0;
        let mut send = |backend: &mut AgentBackend, raw: &str| {
            seq += 1;
            let mut no_reply = None;
            backend.dispatch_command(
                raw,
                "tab-speed",
                "/repo",
                seq,
                1,
                1000 + seq,
                inbox.clone(),
                &mut no_reply,
            )
        };
        let immediate = |outcome: Result<DispatchOutcome, Fault>| match outcome {
            Ok(DispatchOutcome::Immediate(value)) => value,
            Ok(DispatchOutcome::Deferred) => panic!("expected an immediate answer"),
            Err(fault) => panic!("unexpected fault {fault:?}"),
        };

        let state = immediate(send(&mut backend, r#"{"type":"get_state","id":"s-1"}"#));
        assert_eq!(state["data"]["fastModeSupported"], true);
        assert_eq!(state["data"]["ultrafastSupported"], false);
        assert_eq!(state["data"]["fastModeEnabled"], false);
        assert_eq!(state["data"]["fastModeActive"], false);

        // Ultrafast is not a Claude tier: refused, nothing changes.
        let refused = send(
            &mut backend,
            r#"{"type":"set_ultrafast_mode","id":"u-1","enabled":true}"#,
        )
        .unwrap_err();
        assert_eq!(refused.code, "unsupported");
        assert_eq!(backend.speed, SpeedMode::Standard);

        let on = immediate(send(
            &mut backend,
            r#"{"type":"set_fast_mode","id":"f-1","enabled":true}"#,
        ));
        assert_eq!(on["success"], true);
        assert_eq!(on["data"], json!({ "enabled": true, "active": true }));
        // Saved on the tab's handle (the pool persists it) and announced once.
        assert_eq!(
            backend
                .resume_handle
                .as_ref()
                .unwrap()
                .metadata
                .get(RESUME_SPEED_KEY)
                .map(String::as_str),
            Some("fast")
        );
        assert!(backend.take_changed_handle().is_some());
        assert!(backend.take_changed_handle().is_none());

        send(
            &mut backend,
            r#"{"type":"prompt","id":"p-1","message":"go"}"#,
        )
        .unwrap();
        let _ = rx.recv().await.unwrap();
        assert_eq!(
            seen.lock().unwrap().last().copied(),
            Some(Some(SpeedMode::Fast))
        );
        // The turn ends (the capture adapter emits no terminal event).
        backend
            .active
            .as_ref()
            .unwrap()
            .streaming
            .store(false, Ordering::Relaxed);

        // A model without Fast mode resets the chat to Standard and says so in get_state.
        immediate(send(
            &mut backend,
            r#"{"type":"set_model","id":"m-1","modelId":"claude-sonnet-4-6"}"#,
        ));
        assert_eq!(backend.speed, SpeedMode::Standard);
        assert!(
            !backend
                .resume_handle
                .as_ref()
                .unwrap()
                .metadata
                .contains_key(RESUME_SPEED_KEY)
        );
        let state = immediate(send(&mut backend, r#"{"type":"get_state","id":"s-2"}"#));
        assert_eq!(state["data"]["fastModeSupported"], false);
        assert_eq!(state["data"]["fastModeEnabled"], false);
        let refused = send(
            &mut backend,
            r#"{"type":"set_fast_mode","id":"f-2","enabled":true}"#,
        )
        .unwrap_err();
        assert_eq!(refused.code, "unsupported");
        send(
            &mut backend,
            r#"{"type":"prompt","id":"p-2","message":"go"}"#,
        )
        .unwrap();
        let _ = rx.recv().await.unwrap();
        // A model with no tiers hears nothing about speed (no flag, no field on its wire).
        assert_eq!(seen.lock().unwrap().last().copied(), Some(None));

        // Turning it off is always accepted.
        let off = immediate(send(
            &mut backend,
            r#"{"type":"set_fast_mode","id":"f-3","enabled":false}"#,
        ));
        assert_eq!(off["data"], json!({ "enabled": false, "active": false }));
    }

    #[tokio::test]
    async fn set_model_structured_model_info_account_id_and_model_override_inheritance() {
        let seen_models = Arc::new(StdMutex::new(Vec::new()));
        let mut reg = AdapterRegistry::new();
        reg.register(Arc::new(DirectProbe::Model(Arc::clone(&seen_models))));

        let mut backend = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            Some("claude-sonnet-4-6".into()),
            None,
            None,
        )
        .with_account(Some("acc_work_1".into()), None, BTreeMap::new());
        backend.registry = Some(Arc::new(reg));

        let (inbox, mut rx, started) = spawn_test_lane(&mut backend, "tab-model-1").await;
        backend.resume_handle = started.session.resume_handle().cloned();
        backend.active = Some(active_agent(started.adapter, started.session));

        // get_state returns structured ModelInfo + accountId.
        let mut no_reply = None;
        let DispatchOutcome::Immediate(state) = backend
            .dispatch_command(
                r#"{"type":"get_state","id":"s-1"}"#,
                "tab-model-1",
                "/repo",
                1,
                1,
                1000,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap()
        else {
            panic!("expected immediate get_state");
        };
        assert_eq!(state["data"]["accountId"], "acc_work_1");
        assert_eq!(state["data"]["model"]["id"], "claude-sonnet-4-6");
        assert_eq!(state["data"]["model"]["provider"], "anthropic");

        // set_model updates model in-lane without restarting session or clearing resumeHandle.
        let DispatchOutcome::Immediate(set_res) = backend
            .dispatch_command(
                r#"{"type":"set_model","id":"m-1","modelId":"claude-opus-4-6","provider":"anthropic"}"#,
                "tab-model-1",
                "/repo",
                2,
                1,
                1001,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap()
        else {
            panic!("expected immediate set_model");
        };
        assert_eq!(set_res["success"], true);
        assert_eq!(set_res["data"]["model"]["id"], "claude-opus-4-6");
        assert_eq!(set_res["data"]["accountId"], "acc_work_1");
        assert_eq!(
            backend.resume_handle.as_ref().map(|h| h.native_id.as_str()),
            Some("direct:cap-1")
        );

        // Both prompt and steer inherit `claude-opus-4-6` as `model_override`.
        backend
            .dispatch_command(
                r#"{"type":"prompt","id":"p-1","message":"first"}"#,
                "tab-model-1",
                "/repo",
                3,
                1,
                1002,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap();
        let _ = rx.recv().await.unwrap();

        // While streaming is true, set_model and apply_selection reject with "busy"!
        let busy_set = backend
            .dispatch_command(
                r#"{"type":"set_model","id":"m-2","modelId":"claude-haiku-4-5"}"#,
                "tab-model-1",
                "/repo",
                4,
                1,
                1003,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap_err();
        assert_eq!(busy_set.code, "busy");

        let busy_sel = backend
            .apply_selection(
                "acc_other".into(),
                BackendId::DirectApi(DirectApiProvider::Google),
                "gemini-2.5-pro".into(),
                None,
                BTreeMap::new(),
                None,
            )
            .unwrap_err();
        assert_eq!(busy_sel.code, "busy");

        // Steer also inherits `claude-opus-4-6` as `model_override`.
        backend
            .dispatch_command(
                r#"{"type":"steer","id":"st-1","message":"follow up"}"#,
                "tab-model-1",
                "/repo",
                5,
                1,
                1004,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap();
        let _ = rx.recv().await.unwrap();

        assert_eq!(
            *seen_models.lock().unwrap(),
            vec![
                Some("claude-opus-4-6".to_owned()),
                Some("claude-opus-4-6".to_owned()),
            ]
        );

        // Once streaming ends, same-account apply_selection is fast in-lane (returns Ok(false)
        // and preserves resume_handle), whereas switching accounts returns Ok(true) and resets it.
        backend
            .active
            .as_ref()
            .unwrap()
            .streaming
            .store(false, Ordering::Relaxed);
        let fast = backend
            .apply_selection(
                "acc_work_1".into(),
                BackendId::DirectApi(DirectApiProvider::Anthropic),
                "claude-haiku-4-5".into(),
                None,
                BTreeMap::new(),
                None,
            )
            .unwrap();
        assert!(!fast);
        assert_eq!(backend.model.as_deref(), Some("claude-haiku-4-5"));
        assert!(backend.resume_handle.is_some());

        let switched = backend
            .apply_selection(
                "acc_google_2".into(),
                BackendId::DirectApi(DirectApiProvider::Google),
                "gemini-2.5-pro".into(),
                None,
                BTreeMap::new(),
                None,
            )
            .unwrap();
        assert!(switched);
        assert_eq!(backend.account_id.as_deref(), Some("acc_google_2"));
        assert_eq!(
            backend.backend,
            BackendId::DirectApi(DirectApiProvider::Google)
        );
        assert_eq!(backend.model.as_deref(), Some("gemini-2.5-pro"));
        assert!(backend.resume_handle.is_none());
    }

    #[tokio::test]
    async fn codex_r6_remote_set_model_account_switch_survives_next_prompt() {
        remote_model_switch(false).await;
    }

    #[tokio::test]
    async fn legacy_set_model_uses_the_destination_account_and_ignores_the_requested_provider() {
        remote_model_switch(true).await;
    }

    async fn remote_model_switch(legacy: bool) {
        use crate::accounts::{AccountRegistry, AddApiRequest};

        struct ResetRegistry;
        impl Drop for ResetRegistry {
            fn drop(&mut self) {
                crate::accounts::set_shared_registry_for_test(None);
            }
        }

        let _lock = crate::TEST_LOCK.lock().await;
        let _reset = ResetRegistry;
        let profile = tempfile::tempdir().unwrap();
        let accounts = Arc::new(AccountRegistry::new(profile.path()));
        let acct_a = accounts
            .add_api(AddApiRequest {
                backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
                label: "Anthropic A".into(),
                api_key: "sk-ant-acct-a-12345".into(),
                custom_base_url: None,
            })
            .account
            .unwrap();
        let acct_b = accounts
            .add_api(AddApiRequest {
                backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
                label: "Anthropic B".into(),
                api_key: "sk-ant-acct-b-67890".into(),
                custom_base_url: None,
            })
            .account
            .unwrap();
        crate::accounts::set_shared_registry_for_test(Some(Arc::clone(&accounts)));

        type AccountStart = (Option<String>, SpeedMode);
        struct SwitchTrackingAdapter {
            seen_accounts: Arc<StdMutex<Vec<AccountStart>>>,
            seen_models: Arc<StdMutex<Vec<Option<String>>>>,
        }

        impl AgentAdapter for SwitchTrackingAdapter {
            fn id(&self) -> BackendId {
                BackendId::DirectApi(DirectApiProvider::Anthropic)
            }
            fn capabilities(&self) -> AgentCapabilities {
                AgentCapabilities::direct_api()
            }
            fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
                Box::pin(async {
                    InstalledBackend::available(self.id(), DiscoverySource::EnvironmentCredentials)
                })
            }
            fn start<'a>(
                &'a self,
                spec: SessionSpec,
            ) -> BoxFuture<'a, Result<AgentSession, AgentError>> {
                let seen_accounts = Arc::clone(&self.seen_accounts);
                let id = self.id();
                Box::pin(async move {
                    let token = &spec.env[crate::control::session::ENV];
                    assert_eq!(
                        crate::control::session::Lease::lookup(token)
                            .unwrap()
                            .lane(),
                        "tab-r6"
                    );
                    seen_accounts
                        .lock()
                        .unwrap()
                        .push((spec.account_id.clone(), spec.speed));
                    let handle = ResumeHandle::new(
                        id,
                        format!("direct:{}", spec.account_id.as_deref().unwrap_or("none")),
                    );
                    Ok(quiet_session(self, spec.session_id).with_resume_handle(handle))
                })
            }
            fn resume(
                &self,
                handle: ResumeHandle,
                spec: SessionSpec,
            ) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
                assert_eq!(
                    handle.native_id,
                    format!("direct:{}", spec.account_id.as_deref().unwrap())
                );
                crate::agent::adapter::resume_by_start(self, handle, spec)
            }
            fn send_turn<'a>(
                &'a self,
                _session: &'a AgentSession,
                input: TurnInput,
            ) -> BoxFuture<'a, Result<(), AgentError>> {
                let seen_models = Arc::clone(&self.seen_models);
                Box::pin(async move {
                    seen_models.lock().unwrap().push(input.model_override);
                    Ok(())
                })
            }
            test_lifecycle!();
        }

        let seen_accounts = Arc::new(StdMutex::new(Vec::new()));
        let seen_models = Arc::new(StdMutex::new(Vec::new()));
        let mut reg = AdapterRegistry::new();
        reg.register(Arc::new(SwitchTrackingAdapter {
            seen_accounts: Arc::clone(&seen_accounts),
            seen_models: Arc::clone(&seen_models),
        }) as Arc<dyn AgentAdapter>);

        let mut backend = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            Some("claude-opus-4-6".into()),
            None,
            None,
        )
        .with_account(Some(acct_a.id.clone()), None, BTreeMap::new())
        .with_speed(SpeedMode::Fast);
        backend.registry = Some(Arc::new(reg));
        backend
            .control_env
            .insert("MOMO_CLI_COMMAND".into(), "momo".into());

        let (inbox, mut rx, started_a) = spawn_test_lane(&mut backend, "tab-r6").await;
        backend.active = Some(active_agent(started_a.adapter, started_a.session));

        if legacy {
            backend.sub_provider = Some("original".into());
            let same = json!({"type":"set_model","modelId":"@default","subProvider":"wrong","accountId":acct_a.id});
            backend
                .dispatch_command(
                    &same.to_string(),
                    "tab-r6",
                    "/repo",
                    9,
                    1,
                    1999,
                    inbox.clone(),
                    &mut None,
                )
                .unwrap();
            assert_eq!(backend.model.as_deref(), Some("claude-opus-4-6"));
            assert_eq!(backend.sub_provider.as_deref(), Some("original"));
            let mut turn = TurnInput::text("hello");
            backend
                .choose_turn_options(&json!({"model":"기본값","subProvider":"wrong"}), &mut turn);
            assert_eq!(turn.model_override.as_deref(), Some("claude-opus-4-6"));
            assert_eq!(turn.sub_provider.as_deref(), Some("original"));
        }

        // P1-8: Remote native `set_model` with different `accountId` restarts adapter for Account B
        // and sends `Msg::AgentStarted` BEFORE `Msg::AgentCommandDone` so the next prompt works!
        let cmd_json = serde_json::json!({
            "type": "set_model",
            "id": "m-switch",
            "provider": "anthropic",
            "modelId": if legacy { "@default" } else { "claude-opus-5-5" },
            "subProvider": legacy.then_some("wrong"),
            "accountId": acct_b.id,
        })
        .to_string();
        let mut no_reply = None;
        let outcome = backend
            .dispatch_command(
                &cmd_json,
                "tab-r6",
                "/repo",
                10,
                1,
                2000,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap();
        assert!(
            matches!(outcome, DispatchOutcome::Deferred),
            "account-changing set_model must defer until restarted adapter is attached"
        );
        // R7 P1-8: While account-switching set_model start is in flight, a concurrent prompt
        // is rejected with `"busy"` instead of spawning a second concurrent adapter!
        let concurrent_prompt = backend
            .dispatch_command(
                r#"{"type":"prompt","id":"p-race","message":"race"}"#,
                "tab-r6",
                "/repo",
                10,
                1,
                2000,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap_err();
        assert_eq!(concurrent_prompt.code, "busy");

        let first = rx.recv().await.unwrap();
        let super::super::lane::Msg::AgentStarted {
            result,
            switch_reply,
            ..
        } = first
        else {
            panic!("expected Msg::AgentStarted with deferred switch_reply");
        };
        let started_b = result.unwrap();
        backend.start_in_flight = false;
        let binding = backend.switch_binding.take();
        backend.commit_switch(*started_b.committed_switch.unwrap(), binding);
        backend.resume_handle = started_b.session.resume_handle().cloned();
        backend.active = Some(active_agent(started_b.adapter, started_b.session));

        let pending_reply = switch_reply
            .expect("R9 P1-2: set_model account switch must attach switch_reply to AgentStarted");
        let done_val = pending_reply.response_payload;
        assert_eq!(done_val["success"], true);
        assert_eq!(done_val["data"]["accountId"], acct_b.id);
        assert_eq!(done_val["data"]["model"]["id"], "claude-opus-5-5");
        assert!(done_val["data"]["model"]["subProvider"].is_null());
        assert_eq!(backend.sub_provider, None);
        // No premature separate `Msg::AgentCommandDone` should have been queued!
        assert!(
            rx.try_recv().is_err(),
            "R9 P1-2: no separate AgentCommandDone should be emitted before Lane::on_agent_started commits"
        );

        // Next prompt succeeds under Account B (never `sidecar_disconnected`)!
        backend
            .dispatch_command(
                r#"{"type":"prompt","id":"p-after-switch","message":"hello b"}"#,
                "tab-r6",
                "/repo",
                11,
                1,
                2001,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap();
        let prompt_msg = rx.recv().await.unwrap();
        assert!(matches!(
            prompt_msg,
            super::super::lane::Msg::AgentCommandDone { result: Ok(_), .. }
        ));

        // Even if `active` were momentarily cleared, `"prompt"` lazily restarts for `acct_b` instead
        // of returning `sidecar_disconnected`!
        backend.active = None;
        backend
            .dispatch_command(
                r#"{"type":"prompt","id":"p-lazy","message":"hello lazy"}"#,
                "tab-r6",
                "/repo",
                12,
                1,
                2002,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap();
        let lazy_started = rx.recv().await.unwrap();
        assert!(matches!(
            lazy_started,
            super::super::lane::Msg::AgentStarted { result: Ok(_), .. }
        ));
        let lazy_done = rx.recv().await.unwrap();
        assert!(matches!(
            lazy_done,
            super::super::lane::Msg::AgentCommandDone { result: Ok(_), .. }
        ));
        assert_eq!(
            *seen_accounts.lock().unwrap(),
            vec![
                (Some(acct_a.id), SpeedMode::Fast),
                (Some(acct_b.id.clone()), SpeedMode::Fast),
                (Some(acct_b.id), SpeedMode::Fast)
            ]
        );
        assert_eq!(
            *seen_models.lock().unwrap(),
            vec![
                Some("claude-opus-5-5".to_owned()),
                Some("claude-opus-5-5".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn codex_r8_failed_replacement_start_preserves_account_a_and_clears_busy_plus_history_handoff()
     {
        struct ResetRegistry;
        impl Drop for ResetRegistry {
            fn drop(&mut self) {
                crate::accounts::set_shared_registry_for_test(None);
            }
        }
        let _lock = crate::TEST_LOCK.lock().await;
        let _reset = ResetRegistry;
        let profile = tempfile::tempdir().unwrap();
        let reg_accounts = Arc::new(crate::accounts::AccountRegistry::new(profile.path()));

        let acct_a = reg_accounts
            .add_api(crate::accounts::AddApiRequest {
                backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
                label: "R8 Account A".to_owned(),
                api_key: "sk-ant-r8-a-1234567890".to_owned(),
                custom_base_url: None,
            })
            .account
            .unwrap();
        let acct_b = reg_accounts
            .add_api(crate::accounts::AddApiRequest {
                backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
                label: "R8 Account B".to_owned(),
                api_key: "sk-ant-r8-b-1234567890".to_owned(),
                custom_base_url: None,
            })
            .account
            .unwrap();
        crate::accounts::set_shared_registry_for_test(Some(Arc::clone(&reg_accounts)));

        type SeenHistoryLog =
            Arc<StdMutex<Vec<(Option<String>, Vec<crate::agent::types::HistoryMessage>)>>>;
        struct FlakySwitchAdapter {
            proofs: Arc<StdMutex<Vec<String>>>,
            fail_account: Arc<StdMutex<Option<String>>>,
            seen_histories: SeenHistoryLog,
            turns_sent: Arc<StdMutex<Vec<String>>>,
        }

        impl AgentAdapter for FlakySwitchAdapter {
            fn id(&self) -> BackendId {
                BackendId::DirectApi(DirectApiProvider::Anthropic)
            }
            fn capabilities(&self) -> AgentCapabilities {
                AgentCapabilities::direct_api()
            }
            fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
                Box::pin(async {
                    InstalledBackend::available(
                        BackendId::DirectApi(DirectApiProvider::Anthropic),
                        DiscoverySource::EnvironmentCredentials,
                    )
                })
            }
            fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
                self.proofs
                    .lock()
                    .unwrap()
                    .push(spec.env[crate::control::session::ENV].clone());
                let fail_acct = self.fail_account.lock().unwrap().clone();
                let seen_histories = Arc::clone(&self.seen_histories);
                Box::pin(async move {
                    seen_histories
                        .lock()
                        .unwrap()
                        .push((spec.account_id.clone(), spec.initial_history.clone()));
                    if fail_acct.as_deref() == spec.account_id.as_deref() {
                        return Err(AgentError::SpawnFailed {
                            message: "simulated account B startup failure".to_owned(),
                        });
                    }
                    Ok(quiet_session(self, spec.session_id))
                })
            }
            fn send_turn<'a>(
                &'a self,
                _session: &'a AgentSession,
                input: TurnInput,
            ) -> BoxFuture<'a, Result<(), AgentError>> {
                self.turns_sent.lock().unwrap().push(input.prompt);
                Box::pin(async { Ok(()) })
            }
            test_lifecycle!();
            fn hibernate<'a>(
                &'a self,
                session: &'a mut AgentSession,
            ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
                let id = session.id().to_owned();
                Box::pin(async move {
                    Ok(ResumeHandle::new(
                        BackendId::DirectApi(DirectApiProvider::Anthropic),
                        id,
                    ))
                })
            }
            fn resume(
                &self,
                _handle: ResumeHandle,
                spec: SessionSpec,
            ) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
                self.start(spec)
            }
        }

        let fail_account = Arc::new(StdMutex::new(Some(acct_b.id.clone())));
        let seen_histories = Arc::new(StdMutex::new(Vec::new()));
        let turns_sent = Arc::new(StdMutex::new(Vec::new()));
        let proofs = Arc::new(StdMutex::new(Vec::new()));
        let adapter = Arc::new(FlakySwitchAdapter {
            proofs: Arc::clone(&proofs),
            fail_account: Arc::clone(&fail_account),
            seen_histories: Arc::clone(&seen_histories),
            turns_sent: Arc::clone(&turns_sent),
        });
        let mut reg = AdapterRegistry::new();
        reg.register(adapter as Arc<dyn AgentAdapter>);

        let mut backend = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            Some("claude-sonnet-4-6".into()),
            None,
            None,
        )
        .with_account(Some(acct_a.id.clone()), None, BTreeMap::new());
        backend.registry = Some(Arc::new(reg));
        backend
            .control_env
            .insert("MOMO_CLI_COMMAND".into(), "momo".into());

        let (inbox, mut rx, started_a) = spawn_test_lane(&mut backend, "tab-r8").await;
        backend.active = Some(active_agent(started_a.adapter, started_a.session));

        // Seed conversation history on Account A before attempting switch to Account B.
        backend.transcript.record_user_message(
            "tab-r8",
            "Remember secret alpha",
            &[],
            Some(0),
            1000,
        );
        let _ = backend.translate_current(
            &AgentEvent::TurnStarted {
                turn_id: Some("t1".into()),
                model: Some("claude-sonnet-4-6".into()),
                resume_handle: None,
            },
            "tab-r8",
            1001,
        );
        let _ = backend.translate_current(
            &AgentEvent::TextDelta {
                text: "Noted secret alpha.".into(),
                block_index: Some(0),
            },
            "tab-r8",
            1002,
        );
        let _ = backend.translate_current(
            &AgentEvent::TurnFinished {
                turn_id: Some("t1".into()),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
            "tab-r8",
            1003,
        );

        // R8 P1-8: Attempt switch to Account B while B's `start()` fails!
        let switch_cmd = serde_json::json!({
            "type": "set_model",
            "id": "m-fail",
            "provider": "anthropic",
            "modelId": "claude-opus-4-6",
            "accountId": acct_b.id,
        })
        .to_string();
        let mut no_reply = None;
        let outcome = backend
            .dispatch_command(
                &switch_cmd,
                "tab-r8",
                "/repo",
                20,
                1,
                2000,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap();
        assert!(matches!(outcome, DispatchOutcome::Deferred));

        // Account A MUST still be active (NOT overwritten with B prematurely)!
        assert_eq!(backend.account_id.as_deref(), Some(acct_a.id.as_str()));

        // R9 P1-2: Failed replacement sends `Msg::AgentStarted(Err)` carrying `switch_reply` so
        // `Lane::on_agent_started` ALWAYS clears `start_in_flight` and rejects the `set_model` call!
        let msg1 = rx.recv().await.unwrap();
        assert!(matches!(
            msg1,
            super::super::lane::Msg::AgentStarted {
                result: Err(_),
                switch_reply: Some(_),
                ..
            }
        ));
        backend.start_in_flight = false;
        assert!(
            rx.try_recv().is_err(),
            "R9 P1-2: failed replacement switch answers via AgentStarted.switch_reply only"
        );
        assert_eq!(backend.account_id.as_deref(), Some(acct_a.id.as_str()));
        assert!(backend.active.is_some());

        // Drop the rejected start as the lane does, leaving only A able to call tools.
        backend.switch_binding = None;
        assert!(crate::control::session::Lease::lookup(&proofs.lock().unwrap()[0]).is_some());
        assert!(crate::control::session::Lease::lookup(&proofs.lock().unwrap()[1]).is_none());

        // Subsequent prompt MUST NOT be stuck in `"busy"` and dispatches cleanly on Account A!
        backend
            .dispatch_command(
                r#"{"type":"prompt","id":"p-after-fail","message":"still alive on A"}"#,
                "tab-r8",
                "/repo",
                21,
                1,
                2001,
                inbox.clone(),
                &mut no_reply,
            )
            .expect("prompt after failed replacement start must NOT stick in busy");
        let done_a = rx.recv().await.unwrap();
        assert!(matches!(
            done_a,
            super::super::lane::Msg::AgentCommandDone { result: Ok(_), .. }
        ));
        // Mark turn complete on Account A before initiating the second switch to Account B.
        backend
            .active
            .as_ref()
            .unwrap()
            .streaming
            .store(false, Ordering::Relaxed);

        // R8 P1-6: Now allow Account B to succeed and verify prior conversation history was handed off!
        *fail_account.lock().unwrap() = None;
        backend
            .dispatch_command(
                &switch_cmd,
                "tab-r8",
                "/repo",
                22,
                1,
                2002,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap();
        let ok_started = rx.recv().await.unwrap();
        assert!(matches!(
            ok_started,
            super::super::lane::Msg::AgentStarted { result: Ok(_), .. }
        ));
        let histories = seen_histories.lock().unwrap();
        let (_, b_history) = histories.last().unwrap();
        assert!(
            b_history
                .iter()
                .any(|m| m.role == "user" && m.content.contains("Remember secret alpha")),
            "expected user turn handed off to target account, got: {b_history:?}"
        );
        assert!(
            b_history
                .iter()
                .any(|m| m.role == "assistant" && m.content.contains("Noted secret alpha.")),
            "expected assistant turn handed off to target account, got: {b_history:?}"
        );
    }
    /// An adapter whose approval requests wait for the person: it records every decision and
    /// every stop or hibernation in order.
    struct MockApprovalAdapter {
        answers: bool,
        /// Request ids whose backend offers no approval for the rest of the session.
        no_session: Vec<&'static str>,
        log: mpsc::UnboundedSender<String>,
    }

    impl AgentAdapter for MockApprovalAdapter {
        fn id(&self) -> BackendId {
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex)
        }

        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::provider_cli(crate::agent::ProviderCliKind::Codex)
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
            _input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }

        test_lifecycle!(interrupt_only);

        fn answers_approvals(&self) -> bool {
            self.answers
        }

        fn offers_session_approval(&self, session_id: &str, request_id: &str) -> bool {
            assert_eq!(session_id, "tab-ask", "the adapter's own session id");
            !self.no_session.contains(&request_id)
        }

        fn respond_approval<'a>(
            &'a self,
            _session: &'a AgentSession,
            request_id: &'a str,
            decision: ApprovalDecision,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            let decision = match decision {
                ApprovalDecision::AllowOnce => "allow_once",
                ApprovalDecision::AllowSession => "allow_session",
                ApprovalDecision::Deny { .. } | ApprovalDecision::Cancelled => "deny",
            };
            let _ = self.log.send(format!("{request_id}:{decision}"));
            Box::pin(async { Ok(()) })
        }

        fn hibernate<'a>(
            &'a self,
            _session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
            let _ = self.log.send("hibernate".to_owned());
            let id = self.id();
            Box::pin(async move { Ok(ResumeHandle::new(id, "thr-ask")) })
        }

        fn stop<'a>(
            &'a self,
            _session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            let _ = self.log.send("stop".to_owned());
            Box::pin(async { Ok(()) })
        }
    }

    fn approval_backend(answers: bool) -> (AgentBackend, mpsc::UnboundedReceiver<String>) {
        let (log, rx) = mpsc::unbounded_channel();
        let codex = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let mut backend = AgentBackend::new(codex, None, None, None);
        let (_events_tx, events_rx) = mpsc::channel(1);
        backend.active = Some(ActiveAgent {
            session_id: "tab-ask".to_owned(),
            adapter: Arc::new(MockApprovalAdapter {
                answers,
                no_session: vec!["r-once"],
                log,
            }),
            session: Arc::new(AsyncMutex::new(AgentSession::new(
                "tab-ask",
                codex,
                AgentCapabilities::provider_cli(crate::agent::ProviderCliKind::Codex),
                events_rx,
            ))),
            pid: None,
            capabilities: AgentCapabilities::provider_cli(crate::agent::ProviderCliKind::Codex),
            streaming: Arc::new(AtomicBool::new(false)),
        });
        (backend, rx)
    }

    #[tokio::test]
    async fn a_stopping_backend_still_owns_its_folder_until_the_session_is_released() {
        let (mut backend, mut log) = approval_backend(true);
        let held = backend
            .active
            .as_ref()
            .unwrap()
            .session
            .clone()
            .lock_owned()
            .await;
        backend.stop();
        let mut receipt = backend.stopping[0].clone();
        assert!(!*receipt.borrow());
        assert!(!backend.may_sleep());
        assert!(backend.start_gate.try_lock().is_err());
        drop(held);
        receipt.wait_for(|done| *done).await.unwrap();
        assert_eq!(log.try_recv().unwrap(), "stop");
        assert!(backend.may_sleep());
        assert!(backend.start_gate.try_lock().is_ok());
    }

    fn approval_requested(request_id: &str) -> AgentEvent {
        AgentEvent::ApprovalRequested {
            request_id: request_id.to_owned(),
            tool_name: Some("command".to_owned()),
            summary: "touch outside\nin /repo\nneeds to write outside the workspace".to_owned(),
            kind: crate::agent::ApprovalKind::CommandExecution,
            payload: None,
        }
    }

    fn answer(backend: &mut AgentBackend, frame: Value) {
        let (inbox, _rx) = mpsc::unbounded_channel();
        let mut no_reply = None;
        let outcome = backend
            .dispatch_command(
                &frame.to_string(),
                "tab-ask",
                "/repo",
                1,
                1,
                0,
                inbox,
                &mut no_reply,
            )
            .expect("an answer is accepted");
        assert!(matches!(outcome, DispatchOutcome::Immediate(_)));
    }

    #[tokio::test]
    async fn full_access_codex_keeps_each_required_card_with_or_without_a_reason() {
        use crate::agent::parsers::codex_stream::CodexStreamParser;

        let (mut backend, mut log) = approval_backend(true);
        backend.set_open_approval_mode("yolo").unwrap();
        let mut parser = CodexStreamParser::new();
        for (id, method, params) in [
            (
                1,
                "item/commandExecution/requestApproval",
                json!({"command":"rm -rf fixture"}),
            ),
            (
                2,
                "item/commandExecution/requestApproval",
                json!({"command":"printf fixture","reason":"Project rule"}),
            ),
            (
                3,
                "item/fileChange/requestApproval",
                json!({"grantRoot":"/repo","reason":"Write a file"}),
            ),
            (
                4,
                "item/permissions/requestApproval",
                json!({"permissions":{"network":{"enabled":true}}}),
            ),
        ] {
            let line = json!({"id":id, "method":method, "params":params});
            let frames: Vec<_> = parser
                .parse_line(&line.to_string())
                .unwrap()
                .iter()
                .flat_map(|event| backend.translate_current(event, "worker", 0))
                .filter(|frame| frame["type"] == "extension_ui_request")
                .collect();
            assert_eq!(frames.len(), 1);
            let card = &frames[0];
            assert_eq!(card.get("codexApprovalReason"), Some(&params["reason"]));
            if let Some(reason) = params["reason"].as_str() {
                assert!(card["title"].as_str().unwrap().ends_with(reason));
            }
            assert!(log.try_recv().is_err());
            answer(
                &mut backend,
                json!({"type":"extension_ui_response","id":card["id"],"value":"Deny"}),
            );
            assert_eq!(log.recv().await.unwrap(), format!("{id}:deny"));
        }
        backend.backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode);
        let card = backend.translate_current(&approval_requested("other"), "worker", 0);
        assert!(card[0].get("codexApprovalReason").is_none());
    }

    /// A CLI tab's held approval is the approval card every window shows, and its answer goes
    /// back under the backend's own request id; when the decision cannot reach the backend (the
    /// turn ended, the tab stops or sleeps) the card closes and the action is declined.
    #[tokio::test]
    async fn cli_tab_approvals_round_trip_through_the_approval_card() {
        let (mut backend, mut log) = approval_backend(true);
        assert_eq!(
            backend.build_spec("tab-ask", "/repo").approval_mode,
            ApprovalMode::Ask
        );

        let mut card = backend.translate_current(&approval_requested("101"), "thr-ask", 0);
        let mut expected: Value =
            serde_json::from_str(include_str!("tests/agent-approval-card.json")).unwrap();
        // Card ids are unique per process start, so a stale answer never matches a new card.
        let id = card[0]["id"].as_str().unwrap().to_owned();
        assert!(id.starts_with("thr-ask:approval:"), "{id}");
        let again = backend.translate_current(&approval_requested("101b"), "thr-ask", 0);
        assert_ne!(again[0]["id"], card[0]["id"]);
        expected["id"] = json!(id);
        assert_eq!(card.remove(0), expected);

        // A request whose backend offers no session approval gets no session option.
        let once = backend.translate_current(&approval_requested("r-once"), "thr-ask", 0);
        assert_eq!(once[0]["options"], json!(["Approve", "Deny"]));
        answer(
            &mut backend,
            json!({"type": "extension_ui_response", "id": once[0]["id"], "value": "Approve command for this session"}),
        );
        assert_eq!(
            log.recv().await.unwrap(),
            "r-once:deny",
            "an option it never showed is no approval"
        );

        // Each answer maps to its decision; the request keeps its id.
        let answers = [
            (json!({"value": "Deny"}), "deny"),
            (json!({"value": "Approve"}), "allow_once"),
            (
                json!({"value": "Approve command for this session"}),
                "allow_session",
            ),
            (json!({"cancelled": true, "timedOut": true}), "deny"),
        ];
        for (index, (reply, decision)) in answers.into_iter().enumerate() {
            let request = format!("r{index}");
            let frames = backend.translate_current(&approval_requested(&request), "thr-ask", 0);
            let mut response = reply;
            response["type"] = json!("extension_ui_response");
            response["id"] = frames[0]["id"].clone();
            answer(&mut backend, response.clone());
            assert_eq!(log.recv().await.unwrap(), format!("{request}:{decision}"));
            // A second answer to the same card reaches nothing.
            answer(&mut backend, response);
        }

        // The turn ends while a card is open: it closes and the action is declined.
        let open = backend.translate_current(&approval_requested("r-turn"), "thr-ask", 0);
        let finished = backend.translate_current(
            &AgentEvent::TurnFinished {
                turn_id: None,
                reason: TurnFinishReason::Interrupted,
                resume_handle: None,
            },
            "thr-ask",
            0,
        );
        let closed: Vec<&Value> = finished
            .iter()
            .filter(|f| f["method"] == "cancel")
            .map(|f| &f["targetId"])
            .collect();
        // The first cards (requests 101, 101b) were never answered and close with it.
        assert_eq!(closed.len(), 3);
        assert!(closed.contains(&&open[0]["id"]));
        assert_eq!(finished[3]["type"], "agent_end");
        let mut declined = vec![
            log.recv().await.unwrap(),
            log.recv().await.unwrap(),
            log.recv().await.unwrap(),
        ];
        declined.sort();
        assert_eq!(declined, ["101:deny", "101b:deny", "r-turn:deny"]);

        // The tab sleeps while a card is open: declined before the session hibernates.
        let open = backend.translate_current(&approval_requested("r-sleep"), "thr-ask", 0);
        let (inbox, _rx) = mpsc::unbounded_channel();
        let withdrawn = backend.hibernate(1, inbox, None);
        assert_eq!(withdrawn[0]["targetId"], open[0]["id"]);
        assert_eq!(log.recv().await.unwrap(), "r-sleep:deny");
        assert_eq!(log.recv().await.unwrap(), "hibernate");

        // The tab stops (closed, restarted, app quitting): declined before the session stops.
        let open = backend.translate_current(&approval_requested("r-stop"), "thr-ask", 0);
        let withdrawn = backend.stop();
        assert_eq!(withdrawn[0]["targetId"], open[0]["id"]);
        assert_eq!(log.recv().await.unwrap(), "r-stop:deny");
        assert_eq!(log.recv().await.unwrap(), "stop");
    }

    #[tokio::test]
    async fn a_backend_that_decided_already_reports_its_approval_as_a_notice() {
        let (mut backend, _log) = approval_backend(false);
        let frames = backend.translate_current(&approval_requested("r1"), "thr-ask", 0);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["type"], "notice");
        assert_eq!(frames[0]["source"], "approval");
    }

    /// A tab that sleeps before its first message has nothing to resume (a Codex thread with no
    /// turn has no rollout): it sleeps by stopping its session, and waking opens a new one.
    #[tokio::test]
    async fn a_session_without_a_turn_sleeps_by_stopping() {
        struct Turnless(mpsc::UnboundedSender<&'static str>);
        impl AgentAdapter for Turnless {
            fn id(&self) -> BackendId {
                BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex)
            }
            fn capabilities(&self) -> AgentCapabilities {
                AgentCapabilities::provider_cli(crate::agent::ProviderCliKind::Codex)
            }
            fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
                Box::pin(async {
                    InstalledBackend::available(self.id(), DiscoverySource::UserInstall)
                })
            }
            fn start(&self, _spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
                unreachable!()
            }
            fn send_turn<'a>(
                &'a self,
                _s: &'a AgentSession,
                _i: TurnInput,
            ) -> BoxFuture<'a, Result<(), AgentError>> {
                Box::pin(async { Ok(()) })
            }
            test_lifecycle!(interrupt_only);
            fn hibernate<'a>(
                &'a self,
                _s: &'a mut AgentSession,
            ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
                Box::pin(async {
                    Err(AgentError::InvalidSpec {
                        message: "Codex session has no observed thread_id to hibernate with"
                            .to_owned(),
                    })
                })
            }
            fn stop<'a>(
                &'a self,
                _s: &'a mut AgentSession,
            ) -> BoxFuture<'a, Result<(), AgentError>> {
                let _ = self.0.send("stop");
                Box::pin(async { Ok(()) })
            }
        }
        let (log, mut stopped) = mpsc::unbounded_channel();
        let codex = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let mut backend = AgentBackend::new(codex, None, None, None);
        let (_events_tx, events_rx) = mpsc::channel(1);
        backend.active = Some(ActiveAgent {
            session_id: "tab-new".to_owned(),
            adapter: Arc::new(Turnless(log)),
            session: Arc::new(AsyncMutex::new(AgentSession::new(
                "tab-new",
                codex,
                AgentCapabilities::provider_cli(crate::agent::ProviderCliKind::Codex),
                events_rx,
            ))),
            pid: None,
            capabilities: AgentCapabilities::provider_cli(crate::agent::ProviderCliKind::Codex),
            streaming: Arc::new(AtomicBool::new(false)),
        });
        let (inbox, mut rx) = mpsc::unbounded_channel();
        let _ = backend.hibernate(1, inbox, None);
        let super::super::lane::Msg::AgentHibernated { result, .. } = rx.recv().await.unwrap()
        else {
            panic!("expected AgentHibernated");
        };
        assert!(result.expect("sleeps").handle.is_none());
        assert_eq!(stopped.recv().await, Some("stop"));
    }

    #[test]
    fn antigravity_notices_and_warnings_are_not_shown_as_errors() {
        assert_eq!(notice_level("antigravity_not_sent_notice"), "info");
        assert_eq!(notice_level("antigravity_warning"), "warning");
        assert_eq!(notice_level("antigravity_denied_warning"), "warning");
        assert_eq!(notice_level("antigravity_error"), "error");
        assert_eq!(notice_level("omp_notice"), "error");
        assert_eq!(notice_level("cli_exit_error"), "error");
    }

    #[tokio::test]
    async fn tool_output_access_follows_mode_changes_and_forgets_revoked_results() {
        use crate::agent::ProviderCliKind;
        use crate::control::session::{ENV, Lease};
        for (cli, allowed, denied) in [
            (
                ProviderCliKind::ClaudeCode,
                ApprovalMode::FullAccess,
                ApprovalMode::AutoApprove,
            ),
            (
                ProviderCliKind::Codex,
                ApprovalMode::AutoApprove,
                ApprovalMode::Ask,
            ),
        ] {
            for start in [allowed, denied] {
                let mut lane = AgentBackend::new(BackendId::ProviderCli(cli), None, None, None);
                lane.control_env
                    .insert("MOMO_CLI_COMMAND".into(), "momo".into());
                lane.set_open_approval_mode(start.default_setting_value())
                    .unwrap();
                let spec = lane.build_start_spec("local", "/repo").unwrap();
                let lease = Lease::lookup(&spec.env[ENV]).unwrap();
                assert_eq!(lease.has_outputs(), start == allowed);
                lane.commit_approval_setting(allowed, allowed.default_setting_value());
                assert!(lease.has_outputs());
                let save = json!({"command":"cargo test","result":{"exit_code":0,"output":"ok line\n".repeat(800)}});
                let first = lease.test_output(save.clone()).await.unwrap();
                let id = first["text"]
                    .as_str()
                    .unwrap()
                    .split_once("id=")
                    .unwrap()
                    .1
                    .split_whitespace()
                    .next()
                    .unwrap();
                let read = json!({"id":id,"start_line":1,"end_line":1});
                assert_eq!(
                    lease.test_output(read.clone()).await.unwrap()["text"],
                    "ok line\n"
                );
                lane.commit_approval_setting(denied, denied.default_setting_value());
                assert!(!lease.has_outputs());
                assert!(lease.test_output(read.clone()).await.is_none());
                assert!(lease.test_output(save).await.is_none());
                lane.commit_approval_setting(allowed, allowed.default_setting_value());
                assert!(lease.has_outputs());
                assert_eq!(lease.test_output(read).await.unwrap()["isError"], true);
            }
        }
    }

    #[test]
    fn approval_defaults_survive_new_sessions_worker_opens_and_backend_changes() {
        use crate::agent::ProviderCliKind;
        let dir = tempfile::tempdir().unwrap();
        let prefs = dir.path().join("prefs.json");
        for saved in [
            None,
            Some("always-ask"),
            Some("always-ask-cached"),
            Some("write"),
            Some("yolo"),
        ] {
            if let Some(value) = saved {
                crate::prefs::powers::write_momo_approval_mode(&prefs, value).unwrap();
            }
            for backend in [
                BackendId::ProviderCli(ProviderCliKind::Antigravity),
                BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
                BackendId::ProviderCli(ProviderCliKind::Codex),
                BackendId::DirectApi(DirectApiProvider::Anthropic),
            ] {
                let mut lane = AgentBackend::new(backend, None, None, None);
                lane.approval_prefs = Some(prefs.clone());
                lane.configure_open_approval(None, None);
                let value = saved.unwrap_or("yolo");
                let expected = ApprovalMode::from_setting_value(value).unwrap();
                lane.mark_worker("/repo");
                assert_eq!(lane.approval_setting_value(), value);
                assert_eq!(lane.build_spec("worker", "/repo").approval_mode, expected);
                assert_eq!(
                    *lane.approval_policy_shared.relock(),
                    (expected, value != "always-ask")
                );
                lane.begin_new_session().unwrap();
                assert_eq!(lane.build_spec("new", "/repo").approval_mode, expected);
                lane.configure_open_approval(Some("unrecognized"), None);
                assert_eq!(lane.approval_setting_value(), "always-ask");
            }
        }
    }

    #[test]
    fn bot_open_approval_reaches_each_non_omp_session_spec() {
        use crate::agent::ProviderCliKind;
        for backend in [
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            BackendId::ProviderCli(ProviderCliKind::Codex),
            BackendId::DirectApi(DirectApiProvider::Anthropic),
        ] {
            for (setting, expected) in [
                ("always-ask", ApprovalMode::Ask),
                ("write", ApprovalMode::AutoApprove),
                ("yolo", ApprovalMode::FullAccess),
            ] {
                let mut lane = AgentBackend::new(backend, None, None, None);
                assert_eq!(lane.set_open_approval_mode(setting), Some(expected));
                assert_eq!(lane.build_spec("bot", "/bot").approval_mode, expected);
            }
        }
    }

    fn install_card_backends() -> [BackendId; 8] {
        use crate::agent::ProviderCliKind;
        [
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            BackendId::ProviderCli(ProviderCliKind::Codex),
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            BackendId::DirectApi(DirectApiProvider::Google),
            BackendId::DirectApi(DirectApiProvider::OpenRouter),
            BackendId::DirectApi(DirectApiProvider::OpenAiCompatible),
        ]
    }

    #[test]
    fn install_card_native_backends_refresh_the_projection_at_turn_boundaries() {
        for backend in install_card_backends() {
            let root = tempfile::tempdir().unwrap();
            let cwd = root.path().to_str().unwrap();
            let mut lane = AgentBackend::new(backend, None, None, None);
            lane.approval_mode = ApprovalMode::FullAccess;
            lane.mcp_root = root.path().into();
            assert_eq!(lane.session_mcp(cwd, 0)["servers"], json!([]));
            let url = "https://docs.example.test/mcp";
            std::fs::write(
                root.path().join("mcp.json"),
                json!({"mcpServers":{"docs":{"type":"http","url":url,"auth":{"type":"oauth"}}}})
                    .to_string(),
            )
            .unwrap();
            assert_eq!(
                lane.session_mcp(cwd, 0)["servers"][0]["reason"],
                "sign_in_needed",
                "{backend:?}"
            );
            std::fs::write(
                root.path().join("mcp-auth.json"),
                json!({(url):{"access":"fake-access","expires":4_000_000_000_000_i64}}).to_string(),
            )
            .unwrap();
            assert_eq!(
                lane.session_mcp(cwd, 0)["servers"],
                json!([{"name":"docs","passed":true,"transport":"http"}]),
                "{backend:?}"
            );
            let instructions = lane.mcp_instructions(cwd, 0).unwrap();
            assert!(instructions.contains("docs") && !instructions.contains("fake-access"));
        }
    }

    #[test]
    fn get_session_mcp_observes_direct_project_trust_and_read_only_policy() {
        let mut lane = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            None,
            None,
            None,
        );
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap();
        lane.mcp_root = dir.path().to_owned();
        std::fs::create_dir(dir.path().join(".momo")).unwrap();
        for (file, name) in [("mcp.json", "user"), (".momo/mcp.json", "project")] {
            std::fs::write(
                dir.path().join(file),
                json!({"mcpServers":{(name):{"command":"unused"}}}).to_string(),
            )
            .unwrap();
        }
        lane.approval_mode = ApprovalMode::FullAccess;
        assert_eq!(
            lane.session_mcp(cwd, 0)["servers"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        lane.approval_mode = ApprovalMode::Ask;
        assert_eq!(
            lane.session_mcp(cwd, 0)["servers"],
            json!([{"name":"user","passed":true,"transport":"stdio"}])
        );
        lane.approval_mode = ApprovalMode::ReadOnly;
        assert_eq!(
            lane.session_mcp(cwd, 0)["servers"],
            json!([{"name":"user","passed":false,"reason":"not_allowed"}])
        );
    }

    #[test]
    fn a_new_session_forgets_mcp_context_before_the_first_prompt() {
        let mut lane = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            None,
            None,
            None,
        );
        lane.mcp_context = Some("old MCP server".into());
        let shows_server = |lane: &AgentBackend| {
            lane.standing_instruction_sections()
                .0
                .iter()
                .any(|section| section.text.contains("old MCP server"))
        };
        assert!(shows_server(&lane));
        lane.begin_new_session().unwrap();
        assert!(!shows_server(&lane));
    }

    #[test]
    fn session_reads_native_mcp_even_without_an_agent_dir() {
        let backend = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
            None,
            None,
            None,
        );
        let source = backend.build_spec("tab", "/repo").user_mcp.unwrap();
        assert_eq!(source.root, crate::paths::momo_home().join(".momo"));
        assert!(source.allowed.is_none());
    }

    #[tokio::test]
    async fn mcp_capabilities_reach_turn_instructions_without_credentials_and_follow_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let adapter = Arc::new(MockDirectAdapter::new(DirectApiProvider::Anthropic));
        let (mut lane, inbox, mut rx) = started_lane(&adapter, None).await;
        lane.mcp_root = dir.path().to_owned();
        let url = "https://secret.example/hidden";
        std::fs::write(
            dir.path().join("mcp.json"),
            json!({"mcpServers":{
                "notes": {"type":"http","url":url,"oauth":{}},
                "calendar": {"type":"http","url":"https://other.example","oauth":{}},
                "legacy": {"type":"sse","url":url,"headers":{"Authorization":"private"}},
                "local": {"command":"do-not-start"},
                "off": {"enabled":false,"command":"unused"}
            }})
            .to_string(),
        )
        .unwrap();
        let sign_in = |expires: i64| {
            std::fs::write(
                dir.path().join("mcp-auth.json"),
                json!({(url): {"access":"private","expires":expires}}).to_string(),
            )
            .unwrap()
        };
        sign_in(1);
        let (prompt, system) = owner_says(&mut lane, &adapter, &inbox, &mut rx, "hello").await;
        assert_eq!(prompt, "hello");
        let system = system.expect("MCP overview in standing instructions");
        for fact in [
            "notes",
            "sign_in_expired",
            "calendar",
            "sign_in_needed",
            "legacy",
            "unsupported",
            "local",
            "off",
            "disabled",
            "not_installed",
        ] {
            assert!(system.contains(fact), "missing {fact}");
        }
        for secret in ["private", "secret.example", "do-not-start"] {
            assert!(!system.contains(secret));
        }
        sign_in(4_000_000_000_000);
        let (_, updated) = owner_says(&mut lane, &adapter, &inbox, &mut rx, "again").await;
        let updated = updated.unwrap();
        assert!(updated.contains("notes") && !updated.contains("sign_in_expired"));
        assert!(!updated.contains("private"));
    }

    /// #186: `get_session_mcp` says which of the person's servers this lane's backend hands its agent, read from disk
    /// at the moment it is asked: before the sign-in Mobbin is out (`sign_in_expired`), right after it in, with no
    /// restart; an SSE server Antigravity cannot reach is out as `unsupported`.
    #[tokio::test]
    async fn get_session_mcp_follows_a_sign_in_without_a_restart() {
        let agy = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut backend = AgentBackend::new(agy, None, None, None);
        let (inbox, _rx) = mpsc::unbounded_channel();
        let mut no_reply = None;
        let mut ask = |backend: &mut AgentBackend| {
            let outcome = backend
                .dispatch_command(
                    &json!({"id": "m1", "type": "get_session_mcp"}).to_string(),
                    "tab-agy",
                    "/not-a-bot-folder",
                    1,
                    1,
                    0,
                    inbox.clone(),
                    &mut no_reply,
                )
                .unwrap();
            let DispatchOutcome::Immediate(resp) = outcome else {
                panic!("expected immediate response");
            };
            assert_eq!(resp["success"], true, "{resp}");
            resp["data"].clone()
        };
        let dir = tempfile::tempdir().unwrap();
        backend.mcp_root = dir.path().to_path_buf();
        assert_eq!(
            ask(&mut backend),
            json!({"backend":"antigravity","servers":[]})
        );
        let mobbin = "https://api.mobbin.com/mcp";
        std::fs::write(
            dir.path().join("mcp.json"),
            json!({"mcpServers": {
                "mobbin": {"type": "http", "url": mobbin},
                "events": {"type": "sse", "url": "https://events.example/sse"},
            }})
            .to_string(),
        )
        .unwrap();
        let row = |access: &str, expires: i64| {
            std::fs::write(
                dir.path().join("mcp-auth.json"),
                json!({(mobbin):{"access":access,"expires":expires}}).to_string(),
            )
            .unwrap();
        };
        row("expired", 1000);
        let reason = |data: &Value, name: &str| {
            data["servers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["name"] == name)
                .cloned()
                .unwrap()
        };
        let before = ask(&mut backend);
        assert_eq!(
            reason(&before, "mobbin"),
            json!({"name": "mobbin", "passed": false, "reason": "sign_in_expired"})
        );
        assert_eq!(
            reason(&before, "events"),
            json!({"name": "events", "passed": false, "reason": "unsupported"})
        );

        row("fresh", 4_000_000_000_000);
        let after = ask(&mut backend);
        assert_eq!(
            reason(&after, "mobbin"),
            json!({"name": "mobbin", "passed": true, "transport": "http"})
        );
        assert!(!after.to_string().contains("fresh"), "no token: {after}");
    }

    #[tokio::test]
    async fn non_omp_lane_get_and_set_approval_mode_and_tags_notice_backend() {
        let dir = tempfile::tempdir().unwrap();
        let agy = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut backend = AgentBackend::new(agy, None, None, None);
        let prefs = dir.path().join("prefs.json");
        backend.agent_dir = Some(dir.path().join(".omp").join("agent"));
        backend.approval_prefs = Some(prefs.clone());
        let (inbox, _rx) = mpsc::unbounded_channel();
        let mut no_reply = None;

        // set_setting("tools.approvalMode", "yolo") switches to FullAccess and persists to Momo's prefs, never to omp's
        // config.yml.
        let outcome = backend
            .dispatch_command(
                &json!({
                    "id": "s1",
                    "type": "set_setting",
                    "path": "tools.approvalMode",
                    "value": "yolo",
                })
                .to_string(),
                "tab-agy",
                "/repo",
                1,
                1,
                0,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap();
        let DispatchOutcome::Immediate(resp) = outcome else {
            panic!("expected immediate response");
        };
        assert_eq!(resp["data"]["value"], "yolo");
        assert_eq!(resp["data"]["provenance"]["globalValue"], "yolo");
        assert_eq!(backend.take_outbox(), [json!({"type":"config_update"})]);
        assert_eq!(backend.approval_mode, ApprovalMode::FullAccess);
        assert_eq!(
            crate::prefs::powers::momo_approval_mode(Some(&prefs), None),
            crate::prefs::powers::ApprovalModeConfig::Set("yolo".to_owned())
        );
        assert!(!dir.path().join(".omp").exists());

        // B7: Non-stock "read-only" is rejected on `set_setting("tools.approvalMode")` and leaves
        // both in-memory state and the stored mode untouched.
        let ro_err = backend
            .dispatch_command(
                &json!({
                    "id": "s-ro",
                    "type": "set_setting",
                    "path": "tools.approvalMode",
                    "value": "read-only",
                })
                .to_string(),
                "tab-agy",
                "/repo",
                1,
                2,
                0,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap_err();
        assert_eq!(ro_err.code, "invalid_params");
        assert_eq!(backend.approval_setting_value(), "yolo");

        // #7: Explicit programmatic ReadOnly lane reports `"read-only"` from `get_settings`.
        let mut ro_lane = AgentBackend::new(agy, None, None, None);
        ro_lane.set_open_approval_mode("read-only");
        let ro_get = ro_lane
            .dispatch_command(
                &json!({
                    "id": "g-ro",
                    "type": "get_settings",
                    "paths": ["tools.approvalMode"],
                })
                .to_string(),
                "tab-ro",
                "/repo",
                1,
                1,
                0,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap();
        let DispatchOutcome::Immediate(ro_resp) = ro_get else {
            panic!("expected immediate response");
        };
        assert_eq!(ro_resp["data"]["values"]["tools.approvalMode"], "read-only");

        // Non-OMP get_settings reports `retry.enabled: true` and `retry.fallbackChains: {}` for TurnResume.
        let retry_get = ro_lane
            .dispatch_command(
                &json!({
                    "id": "g-retry",
                    "type": "get_settings",
                    "paths": ["retry.enabled", "retry.fallbackChains"],
                })
                .to_string(),
                "tab-ro",
                "/repo",
                1,
                2,
                0,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap();
        let DispatchOutcome::Immediate(retry_resp) = retry_get else {
            panic!("expected immediate response");
        };
        assert_eq!(retry_resp["data"]["values"]["retry.enabled"], true);
        assert_eq!(
            retry_resp["data"]["values"]["retry.fallbackChains"],
            json!({})
        );

        // AgentEvent::Error carrying `resets-at-ms` surfaces structured `resetsAtMs` on the notice frame.
        let mut bridge = AgentTranscriptBridge::default();
        let err_frames = bridge.translate(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            &AgentEvent::Error {
                code: "account_quota_exhausted".into(),
                message: "Account usage limit reached (resets-at-ms: 1800000000000)".into(),
                retryable: false,
            },
            1,
            "s-rl",
            1_000,
        );
        assert_eq!(err_frames[0]["code"], "account_quota_exhausted");
        assert_eq!(err_frames[0]["resetsAtMs"], 1_800_000_000_000u64);

        // get_settings(["tools.approvalMode"]) reflects the live value.
        let outcome = backend
            .dispatch_command(
                &json!({
                    "id": "g1",
                    "type": "get_settings",
                    "paths": ["tools.approvalMode"],
                })
                .to_string(),
                "tab-agy",
                "/repo",
                2,
                1,
                0,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap();
        let DispatchOutcome::Immediate(get_resp) = outcome else {
            panic!("expected immediate response");
        };
        assert_eq!(get_resp["data"]["values"]["tools.approvalMode"], "yolo");
        assert_eq!(
            get_resp["data"]["provenance"]["tools.approvalMode"]["layers"],
            json!(["runtime"])
        );

        // B6: Failed disk persistence leaves in-memory state unchanged (transactional).
        // A prefs.json that is a folder cannot be read, on every platform.
        let bad_prefs = dir.path().join("blocked").join("prefs.json");
        std::fs::create_dir_all(&bad_prefs).unwrap();
        backend.approval_prefs = Some(bad_prefs);
        let io_err = backend
            .dispatch_command(
                &json!({
                    "id": "s-fail-io",
                    "type": "set_setting",
                    "path": "tools.approvalMode",
                    "value": "always-ask",
                })
                .to_string(),
                "tab-agy",
                "/repo",
                3,
                1,
                0,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap_err();
        assert_eq!(io_err.code, "io");
        assert_eq!(backend.approval_setting_value(), "yolo");
        assert_eq!(backend.approval_mode, ApprovalMode::FullAccess);

        // "always-ask" hides the session grant option while "always-ask-cached" keeps it.
        let (mut approval_lane, mut log) = approval_backend(true);
        approval_lane.set_approval_setting("always-ask");
        let card_ask = approval_lane.translate_current(&approval_requested("req-ask"), "s-ask", 0);
        assert_eq!(card_ask[0]["options"], json!(["Approve", "Deny"]));
        approval_lane.set_approval_setting("always-ask-cached");
        let card_cached =
            approval_lane.translate_current(&approval_requested("req-cached"), "s-ask", 0);
        assert_eq!(
            card_cached[0]["options"],
            json!(["Approve", "Approve command for this session", "Deny"])
        );

        // B3: Downgrading `always-ask-cached -> always-ask` while a card is open refuses stale
        // `AllowSession` at answer time AND `commit_approval_setting` withdraws open cards.
        approval_lane.set_approval_setting("always-ask");
        answer(
            &mut approval_lane,
            json!({
                "type": "extension_ui_response",
                "id": card_cached[0]["id"],
                "value": "Approve command for this session",
            }),
        );
        assert_eq!(
            log.recv().await.unwrap(),
            "req-cached:deny",
            "stale session option must not apply after downgrading to always-ask"
        );

        // B3: Downgrading `Ask -> ReadOnly` while a mutating card is open refuses stale `AllowOnce`.
        approval_lane.set_approval_setting("always-ask-cached");
        let card_mut = approval_lane.translate_current(&approval_requested("req-mut"), "s-ask", 0);
        approval_lane.set_open_approval_mode("read-only");
        answer(
            &mut approval_lane,
            json!({
                "type": "extension_ui_response",
                "id": card_mut[0]["id"],
                "value": "Approve",
            }),
        );
        assert_eq!(
            log.recv().await.unwrap(),
            "req-mut:deny",
            "stale mutating AllowOnce must not apply after downgrading to ReadOnly"
        );

        // B3: `commit_approval_setting` on downgrade emits cancel frames for open cards.
        let _ = approval_lane.withdraw_approvals();
        assert_eq!(log.recv().await.unwrap(), "req-ask:deny");
        approval_lane.set_approval_setting("always-ask-cached");
        let open_card =
            approval_lane.translate_current(&approval_requested("req-withdraw"), "s-ask", 0);
        let withdrawn = approval_lane.commit_approval_setting(ApprovalMode::Ask, "always-ask");
        assert_eq!(withdrawn.len(), 2);
        assert_eq!(withdrawn[1]["type"], "config_update");
        assert_eq!(withdrawn[0]["method"], "cancel");
        assert_eq!(withdrawn[0]["targetId"], open_card[0]["id"]);
        assert_eq!(log.recv().await.unwrap(), "req-withdraw:deny");

        // B6: Active backend failure during `set_setting` does NOT mutate lane state or the stored mode.
        let active_dir = tempfile::tempdir().unwrap();
        let active_prefs = active_dir.path().join("prefs.json");
        crate::prefs::powers::write_momo_approval_mode(&active_prefs, "yolo").unwrap();
        let (mut failing_lane, _flog) = approval_backend(true);
        failing_lane.approval_prefs = Some(active_prefs.clone());
        failing_lane.set_approval_setting("yolo");
        // MockApprovalAdapter uses default `set_approval_mode` -> Err(unsupported_capability).
        let (finbox, mut frx) = mpsc::unbounded_channel();
        let outcome = failing_lane
            .dispatch_command(
                &json!({
                    "id": "s-fail-backend",
                    "type": "set_setting",
                    "path": "tools.approvalMode",
                    "value": "always-ask",
                })
                .to_string(),
                "tab-ask",
                "/repo",
                10,
                1,
                0,
                finbox,
                &mut no_reply,
            )
            .unwrap();
        assert!(matches!(outcome, DispatchOutcome::Deferred));
        let super::super::lane::Msg::AgentApprovalModeDone { result, .. } =
            frx.recv().await.unwrap()
        else {
            panic!("expected AgentApprovalModeDone");
        };
        assert!(result.is_err(), "unsupported adapter must fail set_setting");
        assert_eq!(failing_lane.approval_setting_value(), "yolo");
        assert_eq!(
            crate::prefs::powers::momo_approval_mode(Some(&active_prefs), None),
            crate::prefs::powers::ApprovalModeConfig::Set("yolo".to_owned())
        );

        // Non-OMP error notices carry their backend so the renderer never labels them "omp notice".
        let frames = backend.translate_current(
            &AgentEvent::Error {
                code: "antigravity_warning".to_owned(),
                message: "Antigravity: fallback active".to_owned(),
                retryable: false,
            },
            "conv-1",
            100,
        );
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["type"], "notice");
        assert_eq!(frames[0]["level"], "warning");
        assert_eq!(
            frames[0]["backend"],
            json!({ "kind": "provider_cli", "provider": "antigravity" })
        );
    }

    struct CaptureBackendAdapter {
        backend: BackendId,
        turns: Arc<StdMutex<Vec<String>>>,
    }

    pub(super) fn capture_turns(lane: &mut AgentBackend) -> Arc<StdMutex<Vec<String>>> {
        let turns = Arc::new(StdMutex::new(Vec::new()));
        let adapter = Arc::new(CaptureBackendAdapter {
            backend: lane.backend,
            turns: Arc::clone(&turns),
        });
        let session = quiet_session(adapter.as_ref(), "restore".into());
        lane.active = Some(active_agent(adapter, session));
        turns
    }

    impl AgentAdapter for CaptureBackendAdapter {
        fn id(&self) -> BackendId {
            self.backend
        }

        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::direct_api()
        }

        fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
            Box::pin(async {
                InstalledBackend::available(self.backend, DiscoverySource::EnvironmentCredentials)
            })
        }

        fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            Box::pin(async move { Ok(quiet_session(self, spec.session_id)) })
        }

        fn send_turn<'a>(
            &'a self,
            _session: &'a AgentSession,
            input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            let turns = Arc::clone(&self.turns);
            Box::pin(async move {
                turns.lock().unwrap().push(input.prompt);
                Ok(())
            })
        }

        test_lifecycle!(interrupt_only);

        fn stop<'a>(
            &'a self,
            _session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn non_omp_restore_interrupted_and_retry_continue_cut_turns_across_backends() {
        use crate::agent::backends::direct_api::{ConversationMessage, RecordedToolCall};
        use crate::agent::journal::{
            JournalEntry, JournalHeader, JournalStore, TurnCheckpoint, TurnCheckpointOutcome,
            conversation_messages_to_omp_transcript_with_timestamps,
        };

        let cases = [
            (
                BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
                "ag-conv-1",
            ),
            (
                BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
                "claude-conv-1",
            ),
            (
                BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
                "codex-thread-1",
            ),
            (
                BackendId::DirectApi(DirectApiProvider::OpenAi),
                "direct:openai-conv-1",
            ),
        ];

        for (backend_id, native_id) in cases {
            let dir = tempfile::tempdir().unwrap();
            let journal_dir = dir.path().join("journals");
            let store = Arc::new(JournalStore::new(&journal_dir));
            let handle = ResumeHandle::new(backend_id, native_id);
            let jid = handle.journal_id().unwrap();
            let header = JournalHeader::new(&jid, backend_id);
            store.create_new(&header).unwrap();
            store
                .append_entry(
                    &jid,
                    &JournalEntry::Message {
                        seq: 1,
                        timestamp_ms: 1_000,
                        message: ConversationMessage::user("Ship feature #67"),
                    },
                )
                .unwrap();
            store
                .append_entry(
                    &jid,
                    &JournalEntry::Message {
                        seq: 2,
                        timestamp_ms: 1_005,
                        message: ConversationMessage::assistant_with_tools(
                            "Checking files",
                            vec![RecordedToolCall {
                                call_id: "c1".into(),
                                name: "read".into(),
                                arguments: json!({}),
                            }],
                        ),
                    },
                )
                .unwrap();
            store
                .append_entry(
                    &jid,
                    &JournalEntry::Checkpoint {
                        seq: 3,
                        timestamp_ms: 1_010,
                        message_count: 2,
                        total_usage: Default::default(),
                        turn: Some(TurnCheckpoint::Finished {
                            outcome: TurnCheckpointOutcome::Interrupted,
                            recovered: true,
                        }),
                    },
                )
                .unwrap();

            let turns = Arc::new(StdMutex::new(Vec::<String>::new()));
            let adapter: Arc<dyn AgentAdapter> = Arc::new(CaptureBackendAdapter {
                backend: backend_id,
                turns: Arc::clone(&turns),
            });
            let mut reg = crate::agent::AdapterRegistry::with_local_tools_in(&journal_dir);
            reg.register(Arc::clone(&adapter));

            let mut lane = AgentBackend::new(backend_id, Some("m1".into()), None, Some(handle));
            lane.registry = Some(Arc::new(reg));
            let (_tx, rx) = mpsc::channel(8);
            lane.active = Some(ActiveAgent {
                adapter: Arc::clone(&adapter),
                session_id: "s1".into(),
                session: Arc::new(tokio::sync::Mutex::new(AgentSession::new(
                    "s1",
                    backend_id,
                    AgentCapabilities::direct_api(),
                    rx,
                ))),
                pid: None,
                capabilities: AgentCapabilities::direct_api(),
                streaming: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            });
            let snap = store.load(&jid).unwrap();
            lane.transcript.hydrate_history(
                native_id,
                conversation_messages_to_omp_transcript_with_timestamps(
                    snap.messages,
                    &snap.message_timestamps,
                ),
            );

            let (inbox, mut irx) = mpsc::unbounded_channel();
            let mut no_reply = None;
            let outcome = lane
                .dispatch_command(
                    &json!({ "id": "r1", "type": "restore_interrupted" }).to_string(),
                    "tab-1",
                    "/repo",
                    1,
                    1,
                    2_000,
                    inbox.clone(),
                    &mut no_reply,
                )
                .unwrap();
            let DispatchOutcome::Immediate(resp) = outcome else {
                panic!("expected immediate restore_interrupted response for {backend_id}");
            };
            assert_eq!(resp["success"], true);
            assert_eq!(resp["data"]["turn"], true);
            assert_eq!(resp["data"]["followUp"], true);

            // Already admitted even while the provider has not acknowledged turn/start.
            let outbox = lane.take_outbox();
            assert_eq!(
                outbox.iter().filter(|f| f["type"] == "agent_start").count(),
                1
            );
            let DispatchOutcome::Immediate(duplicate) = lane
                .dispatch_command(
                    &json!({ "id": "r2", "type": "restore_interrupted" }).to_string(),
                    "tab-1",
                    "/repo",
                    2,
                    1,
                    2_001,
                    inbox,
                    &mut no_reply,
                )
                .unwrap()
            else {
                panic!("expected a duplicate restore to be declined");
            };
            assert_eq!(duplicate["data"]["turn"], false);
            assert!(matches!(
                irx.recv().await,
                Some(super::super::lane::Msg::AgentCommandDone { result: Ok(_), .. })
            ));
            let sent = turns.lock().unwrap().clone();
            assert_eq!(
                sent.len(),
                1,
                "expected 1 continuation turn for {backend_id}"
            );
            assert!(sent[0].starts_with(RESTART_TURN_MARKER));

            // Outbox emitted a clean muted RestartNote custom message (not a raw user bubble).
            assert!(
                outbox.iter().any(|f| {
                    f["type"] == "message_end"
                        && f["message"]["role"] == "custom"
                        && f["message"]["customType"] == "momo-restart-turn"
                        && f["message"]["details"]["turn"] == true
                }),
                "expected momo-restart-turn custom note in outbox for {backend_id}"
            );
            assert!(
                !lane.transcript.history.iter().any(|m| {
                    m["role"] == "user"
                        && m.pointer("/content/0/text")
                            .and_then(Value::as_str)
                            .is_some_and(|t| t.starts_with(RESTART_TURN_MARKER))
                }),
                "continuation prompt must not appear as a user bubble"
            );

            let generation = lane.current_turn_gen();
            let mut translate = |event| {
                let accepted = lane.accept_event(Some(generation), &event).unwrap();
                lane.translate_event(&event, accepted, native_id, 2_002)
                    .unwrap()
            };
            if backend_id == BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex) {
                // A rejected turn/start sends no TurnStarted.
                let _ = translate(AgentEvent::Error {
                    code: "app_server_error".into(),
                    message: "turn/start rejected".into(),
                    retryable: false,
                });
                let frames = translate(AgentEvent::TurnFinished {
                    turn_id: None,
                    reason: TurnFinishReason::Error,
                    resume_handle: None,
                });
                let end = frames.iter().find(|f| f["type"] == "agent_end").unwrap();
                let last = end["messages"].as_array().unwrap().last().unwrap();
                assert_eq!(last["stopReason"], "error");
                assert_eq!(last["errorMessage"], "turn/start rejected");
            } else {
                let frames = translate(AgentEvent::TurnStarted {
                    turn_id: None,
                    model: None,
                    resume_handle: None,
                });
                assert!(!frames.iter().any(|f| f["type"] == "agent_start"));
                let frames = translate(AgentEvent::TurnFinished {
                    turn_id: None,
                    reason: TurnFinishReason::Interrupted,
                    resume_handle: None,
                });
                let end = frames.iter().find(|f| f["type"] == "agent_end").unwrap();
                let last = end["messages"].as_array().unwrap().last().unwrap();
                assert_eq!(last["stopReason"], "aborted");
            }
            assert!(!lane.active_turn_in_flight());

            // Rehydrating a persisted [momo-restart-turn] user message converts it to the muted RestartNote.
            let mut rehydrated = AgentTranscriptBridge::default();
            rehydrated.hydrate_history(
                native_id,
                vec![json!({
                    "role": "user",
                    "content": [{ "type": "text", "text": format!("{RESTART_TURN_MARKER}Carry on.") }],
                    "timestamp": 2_000,
                })],
            );
            assert_eq!(rehydrated.history[0]["role"], "custom");
            assert_eq!(rehydrated.history[0]["customType"], "momo-restart-turn");
            assert_eq!(rehydrated.history[0]["details"]["turn"], true);
        }

        // Completed turn must NOT be continued by restore_interrupted or retry.
        let dir = tempfile::tempdir().unwrap();
        let journal_dir = dir.path().join("journals");
        let store = Arc::new(JournalStore::new(&journal_dir));
        let backend_id = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let handle = ResumeHandle::new(backend_id, "ag-done-1");
        let jid = handle.journal_id().unwrap();
        store
            .create_new(&JournalHeader::new(&jid, backend_id))
            .unwrap();
        store
            .append_entry(
                &jid,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1_000,
                    message: ConversationMessage::user("Done task"),
                },
            )
            .unwrap();
        store
            .append_entry(
                &jid,
                &JournalEntry::Message {
                    seq: 2,
                    timestamp_ms: 1_005,
                    message: ConversationMessage::assistant("All done!"),
                },
            )
            .unwrap();
        store
            .append_entry(
                &jid,
                &JournalEntry::Checkpoint {
                    seq: 3,
                    timestamp_ms: 1_010,
                    message_count: 2,
                    total_usage: Default::default(),
                    turn: Some(TurnCheckpoint::Finished {
                        outcome: TurnCheckpointOutcome::Completed,
                        recovered: false,
                    }),
                },
            )
            .unwrap();

        let turns = Arc::new(StdMutex::new(Vec::<String>::new()));
        let adapter: Arc<dyn AgentAdapter> = Arc::new(CaptureBackendAdapter {
            backend: backend_id,
            turns: Arc::clone(&turns),
        });
        let mut reg = crate::agent::AdapterRegistry::with_local_tools_in(&journal_dir);
        reg.register(Arc::clone(&adapter));
        let mut lane = AgentBackend::new(backend_id, Some("m1".into()), None, Some(handle));
        lane.registry = Some(Arc::new(reg));
        let (inbox, _irx) = mpsc::unbounded_channel();
        let mut no_reply = None;
        let DispatchOutcome::Immediate(r1) = lane
            .dispatch_command(
                &json!({ "id": "c1", "type": "restore_interrupted" }).to_string(),
                "tab-done",
                "/repo",
                1,
                1,
                2_000,
                inbox.clone(),
                &mut no_reply,
            )
            .unwrap()
        else {
            panic!("expected immediate response");
        };
        assert_eq!(r1["data"]["turn"], false);
        let DispatchOutcome::Immediate(r2) = lane
            .dispatch_command(
                &json!({ "id": "c2", "type": "retry" }).to_string(),
                "tab-done",
                "/repo",
                2,
                1,
                2_001,
                inbox,
                &mut no_reply,
            )
            .unwrap()
        else {
            panic!("expected immediate response");
        };
        assert_eq!(r2["data"]["retried"], false);
        assert!(turns.lock().unwrap().is_empty());

        // Pending session (first turn cut before CLI assigned a native id) resends the original prompt.
        let pdir = tempfile::tempdir().unwrap();
        let pjournal_dir = pdir.path().join("journals");
        let pstore = Arc::new(JournalStore::new(&pjournal_dir));
        let phandle = ResumeHandle::new(backend_id, "momo-pending-abc123");
        let pjid = phandle.journal_id().unwrap();
        pstore
            .create_new(&JournalHeader::new(&pjid, backend_id))
            .unwrap();
        pstore
            .append_entry(
                &pjid,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1_000,
                    message: ConversationMessage::user("Original task before CLI started"),
                },
            )
            .unwrap();
        pstore
            .append_entry(
                &pjid,
                &JournalEntry::Checkpoint {
                    seq: 2,
                    timestamp_ms: 1_005,
                    message_count: 1,
                    total_usage: Default::default(),
                    turn: Some(TurnCheckpoint::Finished {
                        outcome: TurnCheckpointOutcome::Aborted,
                        recovered: false,
                    }),
                },
            )
            .unwrap();
        let pturns = Arc::new(StdMutex::new(Vec::<String>::new()));
        let padapter: Arc<dyn AgentAdapter> = Arc::new(CaptureBackendAdapter {
            backend: backend_id,
            turns: Arc::clone(&pturns),
        });
        let mut preg = crate::agent::AdapterRegistry::with_local_tools_in(&pjournal_dir);
        preg.register(Arc::clone(&padapter));
        let mut plane = AgentBackend::new(backend_id, Some("m1".into()), None, Some(phandle));
        plane.registry = Some(Arc::new(preg));
        let (_ptx, prx) = mpsc::channel(8);
        plane.active = Some(ActiveAgent {
            adapter: Arc::clone(&padapter),
            session_id: "sp".into(),
            session: Arc::new(tokio::sync::Mutex::new(AgentSession::new(
                "sp",
                backend_id,
                AgentCapabilities::direct_api(),
                prx,
            ))),
            pid: None,
            capabilities: AgentCapabilities::direct_api(),
            streaming: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        let (pinbox, _pirx) = mpsc::unbounded_channel();
        let DispatchOutcome::Immediate(pr) = plane
            .dispatch_command(
                &json!({ "id": "p1", "type": "restore_interrupted" }).to_string(),
                "tab-pending",
                "/repo",
                1,
                1,
                2_000,
                pinbox,
                &mut no_reply,
            )
            .unwrap()
        else {
            panic!("expected immediate response");
        };
        assert_eq!(pr["data"]["turn"], true);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let psent = pturns.lock().unwrap().clone();
        assert_eq!(psent.len(), 1);
        assert!(
            psent[0].contains("Original task before CLI started"),
            "pending session must re-deliver original prompt, got: {}",
            psent[0]
        );
    }

    #[test]
    fn restore_mail_keeps_chronological_order_and_hides_close_delete_receipts() {
        use crate::agent::backends::direct_api::ConversationMessage;
        use crate::agent::journal::{
            JournalEntry, JournalHeader, JournalStore, SessionMail,
            conversation_messages_to_omp_transcript_with_timestamps,
        };

        let dir = tempfile::tempdir().unwrap();
        let journal_dir = dir.path().join("journals");
        let store = Arc::new(JournalStore::new(&journal_dir));
        let backend_id = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let handle = ResumeHandle::new(backend_id, "ag-mail-order");
        let jid = handle.journal_id().unwrap();
        store
            .create_new(&JournalHeader::new(&jid, backend_id))
            .unwrap();

        // Turn 1 (ts 1000..1005)
        store
            .append_entry(
                &jid,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1_000,
                    message: ConversationMessage::user("Turn 1"),
                },
            )
            .unwrap();
        store
            .append_entry(
                &jid,
                &JournalEntry::Message {
                    seq: 2,
                    timestamp_ms: 1_005,
                    message: ConversationMessage::assistant("Reply 1"),
                },
            )
            .unwrap();

        // Between Turn 1 and Turn 2: a passive progress note, a legacy Deleted receipt ("첫 인사"),
        // a legacy Closed receipt, and a throwaway Deleted receipt.
        let progress_mail = SessionMail {
            key: "momo-mail:progress-1".into(),
            details: json!({
                "id": "p1",
                "from": "worker-1",
                "fromTitle": "Worker 1",
                "kind": "progress",
                "label": "progress",
                "text": "Halfway done",
            }),
            content: json!("<momo-mail>Halfway done</momo-mail>"),
            wake: false,
            folded: false,
            timestamp: 1_500,
            accepted: true,
        };
        let legacy_deleted = SessionMail {
            key: "momo-mail:deleted-1".into(),
            details: json!({
                "id": "close:/s/w1.jsonl:1600:boss",
                "from": "boss",
                "fromTitle": "첫 인사",
                "kind": "note",
                "label": "note",
                "text": "Deleted \"Worker 1\".",
            }),
            content: json!("Deleted \"Worker 1\"."),
            wake: false,
            folded: false,
            timestamp: 1_600,
            accepted: false,
        };
        let legacy_closed = SessionMail {
            key: "momo-mail:closed-1".into(),
            details: json!({
                "id": "close:/s/w2.jsonl:1650:boss",
                "from": "boss",
                "fromTitle": "첫 인사",
                "kind": "note",
                "label": "note",
                "text": "Closed \"Worker 2\" (its session stays saved).",
            }),
            content: json!("Closed \"Worker 2\" (its session stays saved)."),
            wake: false,
            folded: false,
            timestamp: 1_650,
            accepted: false,
        };
        let legacy_throwaway = SessionMail {
            key: "momo-mail:throwaway-1".into(),
            details: json!({
                "id": "throwaway::/s/tmp.jsonl",
                "from": "tmp",
                "fromTitle": "Temp",
                "kind": "note",
                "label": "note",
                "text": "Deleted \"Temp\" after its work ended.",
            }),
            content: json!("Deleted \"Temp\" after its work ended."),
            wake: false,
            folded: false,
            timestamp: 1_700,
            accepted: false,
        };
        let waking_ci = SessionMail {
            key: "momo-mail:ci-1".into(),
            details: json!({
                "id": "ci-1",
                "from": "ci-bot",
                "fromTitle": "CI Watcher",
                "kind": "done",
                "label": "done",
                "text": "Build green",
            }),
            content: json!("<momo-mail>Build green</momo-mail>"),
            wake: true,
            folded: false,
            timestamp: 1_900,
            accepted: true,
        };
        for m in [
            &progress_mail,
            &legacy_deleted,
            &legacy_closed,
            &legacy_throwaway,
            &waking_ci,
        ] {
            store.append_entry(&jid, &m.entry().unwrap()).unwrap();
        }

        // Turn 2: waking CI mail that rode behind the passive progress note in the same prompt!
        store
            .append_entry(
                &jid,
                &JournalEntry::Message {
                    seq: 3,
                    timestamp_ms: 2_000,
                    message: ConversationMessage::user(
                        "[momo-mail:progress-1]\n<momo-mail>Halfway done</momo-mail>\n\n[momo-mail:ci-1]\n<momo-mail>Build green</momo-mail>",
                    ),
                },
            )
            .unwrap();
        store
            .append_entry(
                &jid,
                &JournalEntry::Message {
                    seq: 4,
                    timestamp_ms: 2_005,
                    message: ConversationMessage::assistant("Noted CI"),
                },
            )
            .unwrap();

        // Turn 3 (ts 3000..3005)
        store
            .append_entry(
                &jid,
                &JournalEntry::Message {
                    seq: 5,
                    timestamp_ms: 3_000,
                    message: ConversationMessage::user("Turn 3"),
                },
            )
            .unwrap();
        store
            .append_entry(
                &jid,
                &JournalEntry::Message {
                    seq: 6,
                    timestamp_ms: 3_005,
                    message: ConversationMessage::assistant("Reply 3"),
                },
            )
            .unwrap();

        let reg = crate::agent::AdapterRegistry::with_local_tools_in(&journal_dir);
        let mut lane = AgentBackend::new(backend_id, Some("m1".into()), None, Some(handle));
        lane.registry = Some(Arc::new(reg));
        let snap = store.load(&jid).unwrap();
        lane.transcript.hydrate_history(
            "ag-mail-order",
            conversation_messages_to_omp_transcript_with_timestamps(
                snap.messages,
                &snap.message_timestamps,
            ),
        );
        lane.restore_mail(true).unwrap();

        let history = &lane.transcript.history;
        // No silent Deleted/Closed receipts in visible transcript history!
        for forbidden in [
            "momo-mail:deleted-1",
            "momo-mail:closed-1",
            "momo-mail:throwaway-1",
        ] {
            assert!(
                !history.iter().any(|m| m["entryId"] == forbidden),
                "cleanup receipt {forbidden} must not appear in restored history"
            );
        }
        // Check exact chronological order:
        // [0] Turn 1 (user)
        // [1] Reply 1 (assistant)
        // [2] progress-1 (custom momo.mail) — right before Turn 2, NOT dumped at the bottom!
        // [3] ci-1 (custom momo.mail) — replaced in-place at Turn 2, NOT dumped at the bottom!
        // [4] Noted CI (assistant)
        // [5] Turn 3 (user)
        // [6] Reply 3 (assistant)
        assert_eq!(history.len(), 7, "history was: {history:#?}");
        assert_eq!(history[0]["role"], "user");
        assert_eq!(history[1]["role"], "assistant");
        assert_eq!(history[2]["entryId"], "momo-mail:progress-1");
        assert_eq!(history[3]["entryId"], "momo-mail:ci-1");
        assert_eq!(history[4]["role"], "assistant");
        assert_eq!(history[5]["role"], "user");
        assert_eq!(history[6]["role"], "assistant");

        // Close receipts are also excluded from pending mail_notes.
        assert!(
            !lane
                .mail_notes
                .iter()
                .any(|m| m.key == "momo-mail:deleted-1" || m.key == "momo-mail:closed-1"),
            "close receipts must not re-enter pending mail_notes"
        );
    }

    #[test]
    fn install_card_uses_only_explicit_confirmation_on_each_native_adapter() {
        for backend in install_card_backends() {
            let mut lane = AgentBackend::new(backend, None, None, None);
            let (tx, mut rx) = mpsc::unbounded_channel();
            for (mut answer, approved) in [
                (json!({"confirmed":true}), true),
                (json!({"confirmed":false}), false),
                (json!({"cancelled":true,"confirmed":true}), false),
                (json!({"data":{"confirmed":true}}), false),
                (Value::Null, false),
            ] {
                let ask = json!({"type":"agent_control_confirm","id":"rpc","title":"[Momo] Install","message":"details"});
                let outcome = lane
                    .dispatch_request(
                        &ask,
                        "tab",
                        "/tmp",
                        12,
                        1,
                        1000,
                        tx.clone(),
                        &mut None,
                        false,
                    )
                    .unwrap();
                assert!(matches!(outcome, DispatchOutcome::Deferred));
                assert!(lane.waits_on_person());
                let frame = lane.take_outbox().pop().unwrap();
                assert_eq!(frame["method"], "confirm");
                assert_eq!(frame["title"], ask["title"]);
                assert_eq!(frame["message"], ask["message"]);
                if answer.is_null() {
                    assert_eq!(lane.withdraw_control_cards()[0]["targetId"], frame["id"]);
                } else {
                    answer["type"] = json!("extension_ui_response");
                    answer["id"] = frame["id"].clone();
                    lane.dispatch_request(
                        &answer,
                        "tab",
                        "/tmp",
                        13,
                        1,
                        1001,
                        tx.clone(),
                        &mut None,
                        false,
                    )
                    .unwrap();
                }
                assert!(!lane.waits_on_person());
                let crate::sidecar::lane::Msg::AgentCommandDone { result, .. } =
                    rx.try_recv().unwrap()
                else {
                    panic!()
                };
                let result = result.unwrap();
                assert_eq!(result["command"], ask["type"]);
                assert_eq!(result["data"]["approved"] == true, approved);
            }
        }
    }

    #[test]
    fn a2ui_form_opens_marker_request_and_resolves_on_extension_ui_response_or_withdraw() {
        let mut lane = AgentBackend::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            Some("sonnet".into()),
            None,
            None,
        );
        // Simulate an in-flight MCP momo_ui tool call in the transcript so marker binds to its call id.
        let _ = lane.transcript.translate(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            &AgentEvent::ToolCallStarted {
                call_id: "toolu_a2ui_1".to_owned(),
                name: "mcp__momo__momo_ui".to_owned(),
                arguments: Some(Box::new(json!({ "messages": [] }))),
            },
            1,
            "s-a2ui",
            1_000,
        );
        let (inbox_tx, mut inbox_rx) = mpsc::unbounded_channel();
        let mut reply_slot = None;
        assert!(!lane.waits_on_person());
        let outcome = lane
            .dispatch_request(
                &json!({
                    "id": "req-a2ui-1",
                    "type": "agent_control_a2ui_form",
                    "toolCallId": "random-mcp-uuid",
                    "surfaceIds": ["deploy_confirm"],
                }),
                "tab-a2ui",
                "/tmp",
                10,
                1,
                1_001,
                inbox_tx.clone(),
                &mut reply_slot,
                false,
            )
            .unwrap();
        assert!(matches!(outcome, DispatchOutcome::Deferred));
        // #391 (P0-1): an open card waits on the person, so the stall watchdog never ends its turn.
        assert!(lane.waits_on_person());
        let outbox = lane.take_outbox();
        assert_eq!(outbox.len(), 1);
        assert_eq!(outbox[0]["type"], "extension_ui_request");
        assert_eq!(outbox[0]["method"], "form");
        let card_id = outbox[0]["id"].as_str().unwrap().to_owned();
        let html = outbox[0]["html"].as_str().unwrap();
        assert!(
            html.contains(r#"data-momo-a2ui="toolu_a2ui_1""#),
            "marker should bind to active transcript tool call id, got: {html}"
        );

        // Answering with action JSON resolves the deferred RPC command.
        let answer_json = r#"{"name":"deploy","surfaceId":"deploy_confirm","sourceComponentId":"ok","context":{"region":"eu"}}"#;
        let answered = lane
            .dispatch_request(
                &json!({
                    "type": "extension_ui_response",
                    "id": card_id,
                    "data": { "a2ui_answer": answer_json },
                }),
                "tab-a2ui",
                "/tmp",
                11,
                1,
                1_002,
                inbox_tx.clone(),
                &mut None,
                false,
            )
            .unwrap();
        assert!(matches!(answered, DispatchOutcome::Immediate(_)));
        assert!(!lane.waits_on_person());
        match inbox_rx.try_recv().unwrap() {
            crate::sidecar::lane::Msg::AgentCommandDone { seq, result, .. } => {
                assert_eq!(seq, 10);
                let val = result.unwrap();
                assert_eq!(val["command"], "agent_control_a2ui_form");
                assert_eq!(val["data"]["data"]["a2ui_answer"], answer_json);
            }
            _ => panic!("unexpected inbox msg"),
        }

        // Opening a second form when no live tool call exists falls back to `surface:<id>` marker,
        // and withdrawing it emits a `cancel` frame and wakes the RPC with `{ aborted: true }`.
        let _ = lane.transcript.translate(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            &AgentEvent::ToolCallFinished {
                call_id: "toolu_a2ui_1".to_owned(),
                name: Some("mcp__momo__momo_ui".to_owned()),
                output: Some("ok".to_owned()),
                is_error: false,
            },
            1,
            "s-a2ui",
            1_003,
        );
        let outcome2 = lane
            .dispatch_request(
                &json!({
                    "id": "req-a2ui-2",
                    "type": "agent_control_a2ui_form",
                    "surfaceIds": ["fallback_surface"],
                }),
                "tab-a2ui",
                "/tmp",
                12,
                1,
                1_004,
                inbox_tx.clone(),
                &mut None,
                false,
            )
            .unwrap();
        assert!(matches!(outcome2, DispatchOutcome::Deferred));
        let outbox2 = lane.take_outbox();
        let card_id2 = outbox2[0]["id"].as_str().unwrap().to_owned();
        assert!(
            outbox2[0]["html"]
                .as_str()
                .unwrap()
                .contains(r#"data-momo-a2ui="surface:fallback_surface""#)
        );

        assert!(lane.waits_on_person());
        let cancels = lane.withdraw_control_cards();
        assert!(!lane.waits_on_person());
        assert_eq!(cancels.len(), 1);
        assert_eq!(cancels[0]["method"], "cancel");
        assert_eq!(cancels[0]["targetId"], card_id2);
        match inbox_rx.try_recv().unwrap() {
            crate::sidecar::lane::Msg::AgentCommandDone { seq, result, .. } => {
                assert_eq!(seq, 12);
                assert_eq!(result.unwrap()["data"]["aborted"], true);
            }
            _ => panic!("unexpected inbox msg"),
        }
    }

    #[test]
    fn acp_a2ui_survives_missing_input_live_reconnect_and_journal_reopen() {
        use crate::agent::backends::AntigravityStreamParser;
        use crate::agent::journal::{CliTranscriptJournal, JournalStore};

        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let messages = json!([{"version":"1.0","createSurface":{
            "surfaceId":"v0142_status_board",
            "components":[{"id":"root","component":"Text","text":"green".repeat(1024)}]
        }}]);
        let shown = "Shown to the person: v0142_status_board. It needs no answer.";
        let request = json!({"type":"agent_control_a2ui_call","messages":messages,"display":shown});
        for (announce, input) in [(true, true), (true, false), (false, false)] {
            let dir = tempfile::tempdir().unwrap();
            let open = || {
                CliTranscriptJournal::new(
                    backend,
                    dir.path().into(),
                    None,
                    Some(Arc::new(JournalStore::new(dir.path()))),
                    Some("ag-1"),
                )
            };
            let mut journal = open();
            journal.record_user("Status?", &[], None, Some(1)).unwrap();
            let journal = Arc::new(StdMutex::new(journal));
            let mut adapter = MockDirectAdapter::new(DirectApiProvider::Anthropic);
            adapter.journal = Some(journal.clone());
            let capabilities =
                AgentCapabilities::provider_cli(crate::agent::ProviderCliKind::Antigravity);
            let mut lane = AgentBackend::new(backend, None, None, None);
            lane.active = Some(ActiveAgent {
                session_id: "ag-1".into(),
                adapter: Arc::new(adapter),
                session: Arc::new(AsyncMutex::new(AgentSession::new(
                    "ag-1",
                    backend,
                    capabilities.clone(),
                    mpsc::channel(1).1,
                ))),
                pid: None,
                capabilities,
                streaming: Arc::new(AtomicBool::new(true)),
            });
            lane.begin_turn(None);
            let emit = |lane: &mut AgentBackend, event: AgentEvent| {
                journal
                    .lock()
                    .unwrap()
                    .observe_event(&event, Some(1))
                    .unwrap();
                let frames = lane.translate_current(&event, "ag-1", 100);
                lane.outbox.extend(frames);
            };
            let mut parser = AntigravityStreamParser::new();
            let mut acp = |update: Value| {
                let line = json!({
                    "jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ag-1","update":update}
                });
                parser.parse_line(&line.to_string()).unwrap()
            };
            emit(
                &mut lane,
                AgentEvent::TurnStarted {
                    turn_id: None,
                    model: None,
                    resume_handle: None,
                },
            );
            if announce {
                let mut start = json!({"sessionUpdate":"tool_call","toolCallId":"acp-1","title":"MCP Tool momo_ui","kind":"other"});
                if input {
                    start["rawInput"] = json!({"messages":messages});
                }
                for event in acp(start) {
                    emit(&mut lane, event);
                }
            }
            let (inbox, _rx) = mpsc::unbounded_channel();
            let outcome = lane
                .dispatch_command(
                    &request.to_string(),
                    "tab-ag",
                    "/repo",
                    1,
                    1,
                    101,
                    inbox,
                    &mut None,
                )
                .unwrap();
            assert!(
                matches!(outcome, DispatchOutcome::Immediate(ref resp) if resp["success"] == true)
            );
            let page = lane
                .transcript
                .transcript_page(&json!({"fromEnd":true}))
                .unwrap();
            assert_eq!(
                page["messages"][0]["content"][0]["arguments"]["messages"],
                messages
            );
            if announce {
                assert_eq!(
                    lane.transcript.active_a2ui_call_id().as_deref(),
                    Some("acp-1")
                );
                for event in acp(
                    json!({"sessionUpdate":"tool_call_update","toolCallId":"acp-1","status":"completed","rawOutput":shown}),
                ) {
                    emit(&mut lane, event);
                }
            }
            emit(
                &mut lane,
                AgentEvent::TurnFinished {
                    turn_id: None,
                    reason: TurnFinishReason::Completed,
                    resume_handle: None,
                },
            );
            let frames = lane.take_outbox();
            let calls: Vec<_> = frames
                .iter()
                .filter(|f| f["type"] == "tool_execution_start")
                .collect();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0]["args"]["messages"], messages);
            let restored = open().omp_messages();
            assert_eq!(restored[1]["content"][0]["arguments"]["messages"], messages);
            assert_eq!(restored[2]["toolCallId"], calls[0]["toolCallId"]);
            assert_eq!(restored[2]["content"][0]["text"], shown);
        }
    }

    /// #391 (P0-3): Antigravity CLI calls `momo_ui` through its MCP dispatcher (`call_mcp_tool`); the card's marker
    /// binds to that call as it does to a direct one, and a dispatcher call to another tool is never taken for it.
    #[test]
    fn a2ui_form_binds_to_an_antigravity_mcp_dispatcher_call() {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut lane = AgentBackend::new(backend, None, None, None);
        let started = |call_id: &str, tool: &str| AgentEvent::ToolCallStarted {
            call_id: call_id.to_owned(),
            name: "default_api:call_mcp_tool".to_owned(),
            arguments: Some(Box::new(json!({
                "ServerName": "momo",
                "ToolName": tool,
                "Arguments": "{\"messages\":[]}",
            }))),
        };
        let _ =
            lane.transcript
                .translate(backend, &started("ag_a2ui", "momo_a2ui"), 1, "s-ag", 1_000);
        let _ = lane.transcript.translate(
            backend,
            &started("ag_sessions", "momo_sessions"),
            1,
            "s-ag",
            1_001,
        );
        assert_eq!(
            lane.transcript.active_a2ui_call_id().as_deref(),
            Some("ag_a2ui")
        );
        let (inbox_tx, _inbox_rx) = mpsc::unbounded_channel();
        let outcome = lane
            .dispatch_request(
                &json!({
                    "id": "req-ag",
                    "type": "agent_control_a2ui_form",
                    "surfaceIds": ["ag_surface"],
                }),
                "tab-ag",
                "/tmp",
                10,
                1,
                1_002,
                inbox_tx,
                &mut None,
                false,
            )
            .unwrap();
        assert!(matches!(outcome, DispatchOutcome::Deferred));
        let outbox = lane.take_outbox();
        assert!(
            outbox[0]["html"]
                .as_str()
                .unwrap()
                .contains(r#"data-momo-a2ui="ag_a2ui""#),
            "{outbox:?}"
        );
    }

    #[test]
    fn live_snapshot_and_get_state_track_model_phase_and_tools_across_backends() {
        use crate::agent::{DirectApiProvider, ProviderCliKind};

        // 1) Claude Code with NO pre-selected model: CLI picks model at TurnStarted, streams thinking, then streams a
        //    tool call's arguments BEFORE close_step, then runs it, then finishes and returns to thinking.
        let mut claude = AgentBackend::new(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            None,
            None,
            None,
        );
        claude.translate_current(
            &AgentEvent::TurnStarted {
                turn_id: Some("t1".into()),
                model: Some("claude-opus-4-6".into()),
                resume_handle: None,
            },
            "cc-1",
            1_000,
        );
        claude.translate_current(
            &AgentEvent::ThinkingDelta {
                text: "Checking the diff".into(),
                block_index: Some(0),
            },
            "cc-1",
            1_010,
        );
        // Before any tool call closes, live_snapshot and get_state already expose model + thinking phase.
        let snap_think = claude.live_snapshot();
        assert_eq!(snap_think.phase.as_deref(), Some("thinking"));
        assert_eq!(snap_think.tool, None);
        assert!(
            snap_think
                .model
                .as_deref()
                .is_some_and(|m| m.ends_with("/claude-opus-4-6")),
            "unexpected model: {:?}",
            snap_think.model
        );
        assert!(snap_think.complete);

        // Streaming tool call announced without arguments yet (before close_step / transcript history).
        claude.translate_current(
            &AgentEvent::ToolCallStarted {
                call_id: "tu_1".into(),
                name: "Bash".into(),
                arguments: None,
            },
            "cc-1",
            1_020,
        );
        claude.translate_current(
            &AgentEvent::ToolCallDelta {
                call_id: "tu_1".into(),
                arguments_delta: Some(r#"{"command":"cargo test -p momo-core"}"#.into()),
                output_delta: None,
            },
            "cc-1",
            1_030,
        );
        let snap_stream = claude.live_snapshot();
        assert_eq!(
            snap_stream.tool,
            Some(("Bash".into(), json!({"command": "cargo test -p momo-core"})))
        );

        // Tool finishes -> phase returns to thinking, while the turn's latest tool stays visible as recent step.
        claude.translate_current(
            &AgentEvent::ToolCallFinished {
                call_id: "tu_1".into(),
                name: Some("Bash".into()),
                output: Some("ok".into()),
                is_error: false,
            },
            "cc-1",
            1_040,
        );
        let snap_after = claude.live_snapshot();
        assert_eq!(snap_after.phase.as_deref(), Some("thinking"));
        assert_eq!(
            snap_after.tool,
            Some(("Bash".into(), json!({"command": "cargo test -p momo-core"})))
        );

        // Turn finishes -> tool clears and phase leaves active states.
        claude.translate_current(
            &AgentEvent::TurnFinished {
                turn_id: Some("t1".into()),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
            "cc-1",
            1_050,
        );
        let snap_idle = claude.live_snapshot();
        assert_eq!(snap_idle.tool, None);
        assert_eq!(snap_idle.phase, None);

        // 2) Antigravity, Codex, and Direct API each report active tool + phase + model accurately.
        for (backend, model, tool_name, args) in [
            (
                BackendId::ProviderCli(ProviderCliKind::Antigravity),
                "gemini-2.5-pro",
                "read_file",
                json!({"Path": "/repo/src/items_feed.rs"}),
            ),
            (
                BackendId::ProviderCli(ProviderCliKind::Codex),
                "gpt-5.4",
                "shell",
                json!({"command": ["bash", "-lc", "cargo check"]}),
            ),
            (
                BackendId::DirectApi(DirectApiProvider::Anthropic),
                "claude-sonnet-4-6",
                "edit_file",
                json!({"path": "/repo/src/state.rs"}),
            ),
        ] {
            let mut lane = AgentBackend::new(backend, Some(model.into()), None, None);
            lane.translate_current(
                &AgentEvent::TurnStarted {
                    turn_id: Some("t-run".into()),
                    model: None,
                    resume_handle: None,
                },
                "s-run",
                2_000,
            );
            lane.translate_current(
                &AgentEvent::ToolCallStarted {
                    call_id: "c-1".into(),
                    name: tool_name.into(),
                    arguments: Some(Box::new(args.clone())),
                },
                "s-run",
                2_010,
            );
            let snap = lane.live_snapshot();
            assert_eq!(snap.phase.as_deref(), Some("tool_running"));
            assert_eq!(snap.tool, Some((tool_name.into(), args)));
            assert!(
                snap.model
                    .as_deref()
                    .is_some_and(|m| m.ends_with(&format!("/{model}"))),
                "expected {model} for {backend:?}, got {:?}",
                snap.model
            );
        }
    }

    #[test]
    fn item_rate_holds_and_replaces_provisional_output_over_generation_intervals() {
        use crate::agent::{DirectApiProvider, ProviderCliKind, types::TokenUsage};
        for backend in [
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            BackendId::ProviderCli(ProviderCliKind::Codex),
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            BackendId::DirectApi(DirectApiProvider::Anthropic),
        ] {
            let mut lane = AgentBackend::new(backend, None, None, None);
            lane.begin_turn_at(None, 1000);
            lane.translate_current(
                &AgentEvent::TurnStarted {
                    turn_id: Some("turn".into()),
                    model: None,
                    resume_handle: None,
                },
                "tab",
                1000,
            );
            let delta = AgentEvent::TextDelta {
                text: "abcd".into(),
                block_index: Some(0),
            };
            lane.translate_current(
                &AgentEvent::ThinkingDelta {
                    text: "abcd".into(),
                    block_index: Some(0),
                },
                "tab",
                1100,
            );
            lane.translate_current(&delta, "tab", 1600);
            assert_eq!(lane.output_rate.read(), Some((2000.0 / 600.0, true)));
            assert_eq!(lane.live_snapshot().pending_tokens, 2);
            assert_eq!(lane.live_snapshot().total_tokens, 0);
            lane.translate_current(
                &AgentEvent::ToolCallDelta {
                    call_id: "call".into(),
                    arguments_delta: Some("abcd".into()),
                    output_delta: None,
                },
                "tab",
                1850,
            );
            assert_eq!(lane.live_snapshot().pending_tokens, 3);
            lane.translate_current(
                &AgentEvent::ToolCallFinished {
                    call_id: "call".into(),
                    name: Some("bash".into()),
                    output: Some("large tool output".repeat(500)),
                    is_error: false,
                },
                "tab",
                1900,
            );
            // No usage yet. The tool neither adds tokens nor loses the estimate.
            assert_eq!(lane.live_snapshot().pending_tokens, 3);
            lane.translate_current(&delta, "tab", 2800);
            lane.translate_current(&delta, "tab", 3050);
            assert_eq!(lane.output_rate.read(), Some((5000.0 / 2050.0, true)));
            lane.translate_current(&delta, "tab", 7000);
            lane.translate_current(&delta, "tab", 7250);
            assert_eq!(lane.output_rate.read(), Some((7000.0 / 6250.0, true)));
            lane.translate_current(
                &AgentEvent::Usage {
                    usage: TokenUsage {
                        context_tokens: Some(80_000),
                        ..Default::default()
                    },
                },
                "tab",
                7300,
            );
            assert_eq!(lane.live_snapshot().pending_tokens, 7);
            lane.translate_current(
                &AgentEvent::Usage {
                    usage: TokenUsage {
                        input_tokens: 130,
                        cache_read_tokens: 100,
                        output_tokens: 40,
                        context_tokens: Some(170),
                        reasoning_tokens: 5,
                        ..Default::default()
                    },
                },
                "tab",
                7500,
            );
            // Codex already includes its cache and reasoning counts.
            let (total, rate) = if backend == BackendId::ProviderCli(ProviderCliKind::Codex) {
                (170, 40.0 / 6.5)
            } else {
                (275, 45.0 / 6.5)
            };
            assert_eq!(lane.output_rate.read(), Some((rate, false)));
            assert_eq!(lane.live_snapshot().pending_tokens, 0);
            assert_eq!(lane.live_snapshot().total_tokens, total);
            lane.translate_current(
                &AgentEvent::TurnFinished {
                    turn_id: Some("turn".into()),
                    reason: TurnFinishReason::Completed,
                    resume_handle: None,
                },
                "tab",
                7600,
            );
            assert_eq!(lane.output_rate.read(), None);
            lane.translate_current(
                &AgentEvent::TurnStarted {
                    turn_id: Some("next".into()),
                    model: None,
                    resume_handle: None,
                },
                "tab",
                8000,
            );
            lane.translate_current(&delta, "tab", 8100);
            assert_eq!(lane.live_snapshot().total_tokens, total);
            assert_eq!(lane.live_snapshot().pending_tokens, 1);
            lane.translate_current(
                &AgentEvent::Usage {
                    usage: TokenUsage {
                        output_tokens: 3,
                        ..Default::default()
                    },
                },
                "tab",
                8500,
            );
            assert_eq!(lane.live_snapshot().total_tokens, total + 3);
            assert_eq!(lane.live_snapshot().pending_tokens, 0);
        }
    }

    #[test]
    fn context_reports_the_latest_call_live_and_after_reopening_the_cli_journal() {
        use crate::agent::journal::{CliTranscriptJournal, JournalStore};
        use crate::agent::types::{ProviderCliKind, TokenUsage};

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let native = "context-reload";
        let handle = ResumeHandle::new(backend, native);
        let build_lane = || {
            let mut lane = AgentBackend::new(
                backend,
                Some("gemini-4-neon".into()),
                None,
                Some(handle.clone()),
            );
            lane.registry = Some(Arc::new(
                crate::agent::AdapterRegistry::with_local_tools_in(dir.path()),
            ));
            lane
        };
        let mut lane = build_lane();
        let mut journal =
            CliTranscriptJournal::new(backend, dir.path().into(), None, Some(store), Some(native));
        journal.record_user("old history", &[], None, None).unwrap();
        let mut record = |lane: &mut AgentBackend, event: AgentEvent| {
            journal.observe_event(&event, None).unwrap();
            lane.translate_current(&event, "tab", 100)
        };
        let measured = |tokens| AgentEvent::Usage {
            usage: TokenUsage {
                context_tokens: Some(tokens),
                context_window: Some(1_000_000),
                ..Default::default()
            },
        };
        let refresh = |frames: &[Value]| frames.iter().any(|f| f["contextUsageChanged"] == true);
        record(
            &mut lane,
            AgentEvent::TurnStarted {
                turn_id: Some("turn".into()),
                model: None,
                resume_handle: None,
            },
        );
        assert!(refresh(&record(&mut lane, measured(980_000))));
        record(
            &mut lane,
            AgentEvent::SessionStateChanged {
                state: crate::agent::SessionLifecycleState::Running,
                detail: Some(DETAIL_COMPACTED.into()),
            },
        );
        assert_eq!(lane.context_usage.reading.tokens, None);
        let mut compacted = build_lane();
        compacted.restore_mail(true).unwrap();
        assert_eq!(compacted.context_usage.reading.tokens, None);
        assert!(compacted.context_usage.reading.compacted_at_ms.is_some());

        assert!(refresh(&record(&mut lane, measured(338_000))));
        assert!(!refresh(&record(&mut lane, measured(338_000))));
        assert!(!refresh(&record(
            &mut lane,
            AgentEvent::Usage {
                usage: TokenUsage {
                    input_tokens: 1_400_000,
                    ..Default::default()
                }
            }
        )));
        let mut reopened = build_lane();
        reopened.restore_mail(true).unwrap();
        for tracker in [lane, reopened] {
            let snapshot = tracker.context_snapshot();
            assert_eq!(tracker.brief_context_usage(), snapshot.context_usage_json());
            assert_eq!(snapshot.context_usage_json().unwrap()["tokens"], 338_000);
            assert_eq!(snapshot.report_json()["breakdown"]["usedTokens"], 338_000);
            assert!(snapshot.anchored);
        }
    }

    #[test]
    fn what_an_agent_was_told_beside_its_messages_is_told_again_after_agy_folds_them() {
        let agy = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut lane = AgentBackend::new(agy, None, None, None);
        lane.memory.work = Some(Arc::new(super::super::bot_rules::digest(&json!({}))));
        let held = |tokens| crate::agent::TokenUsage {
            context_tokens: Some(tokens),
            ..Default::default()
        };
        lane.record_usage(&held(980_000));
        assert!(lane.memory.work.is_some());
        lane.record_usage(&held(338_000));
        assert!(lane.memory.work.is_none());
        assert!(lane.context_usage.reading.compacted_at_ms.is_some());
        assert_eq!(lane.context_usage.measured(), Some(338_000));

        // A move to a new agy conversation says so outright, whatever was measured before.
        lane.begin_turn(None);
        lane.memory.work = Some(Arc::new(super::super::bot_rules::digest(&json!({}))));
        let moved = AgentEvent::SessionStateChanged {
            state: crate::agent::SessionLifecycleState::Running,
            detail: Some(DETAIL_COMPACTED.into()),
        };
        lane.translate_current(&moved, "sess", 1_000);
        assert!(lane.memory.work.is_none());
        assert_eq!(lane.context_usage.measured(), None);
    }

    #[test]
    fn billing_lane_prices_streamed_tokens_until_the_provider_settles() {
        use crate::agent::{ProviderCliKind, TokenUsage};
        let mut lane = AgentBackend::new(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            None,
            None,
            None,
        );
        lane.model = Some("claude-sonnet-4-6".into());
        let call = TokenUsage {
            input_tokens: 10000,
            ..Default::default()
        };
        lane.record_usage(&call);
        assert_eq!(lane.session_cost_usd, 0.03);
        lane.begin_turn(None);
        lane.record_usage(&call);
        lane.record_usage(&TokenUsage {
            model: Some("unknown".into()),
            ..call
        });
        assert_eq!(lane.missing_prices, 1);
        lane.record_usage(&TokenUsage {
            cost_usd: Some(0.5),
            ..Default::default()
        });
        assert_eq!(lane.session_cost_usd, 0.53);
        assert_eq!(lane.missing_prices, 0);
        assert_eq!(lane.session_tokens, 30000);
    }

    #[test]
    fn billing_lane_adds_only_deltas_and_keeps_equal_direct_api_charges() {
        use crate::agent::{ClaudeStreamParser, DirectApiProvider, ProviderCliKind, TokenUsage};

        let mut claude = AgentBackend::new(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            None,
            None,
            None,
        );
        let mut parser = ClaudeStreamParser::new();
        for total in [20.5, 23.0, 23.0, 30.0] {
            let line = json!({"type":"result","session_id":"session","total_cost_usd":total});
            for event in parser.parse_line(&line.to_string()).unwrap() {
                if let AgentEvent::Usage { usage } = event {
                    claude.record_usage(&usage);
                }
            }
        }
        assert_eq!(claude.session_cost_usd, 30.0);
        let mut api = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            None,
            None,
            None,
        );
        for _ in 0..2 {
            api.record_usage(&TokenUsage {
                cost_usd: Some(0.25),
                ..Default::default()
            });
        }
        assert_eq!(api.session_cost_usd, 0.5);
    }

    #[test]
    fn acp_window_updates_never_copy_usage_to_another_step() {
        use crate::agent::types::{ProviderCliKind, TokenUsage};
        let mut lane = AgentBackend::new(
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            Some("gemini-4-neon".into()),
            None,
            None,
        );
        let spend = AgentEvent::Usage {
            usage: TokenUsage {
                input_tokens: 4_800,
                output_tokens: 218,
                cache_read_tokens: 535_300,
                ..Default::default()
            },
        };
        let window = AgentEvent::Usage {
            usage: TokenUsage {
                context_tokens: Some(50_000),
                ..Default::default()
            },
        };
        // A late usage for the closed first call, context-only updates between the following calls,
        // and finally another genuine request with exactly the same counts.
        for i in 0..3 {
            let id = format!("call-{i}");
            lane.translate_current(
                &AgentEvent::ToolCallStarted {
                    call_id: id.clone(),
                    name: "File notes".into(),
                    arguments: None,
                },
                "tab",
                100 + i,
            );
            lane.translate_current(&window, "tab", 100 + i);
            lane.translate_current(
                &AgentEvent::ToolCallFinished {
                    call_id: id,
                    name: None,
                    output: Some("ok".into()),
                    is_error: false,
                },
                "tab",
                100 + i,
            );
            lane.translate_current(if i == 0 { &spend } else { &window }, "tab", 100 + i);
        }
        lane.translate_current(
            &AgentEvent::TextDelta {
                text: "NO_REPLY".into(),
                block_index: None,
            },
            "tab",
            104,
        );
        lane.translate_current(&spend, "tab", 105);
        lane.record_usage(&TokenUsage {
            cost_usd: Some(0.01),
            ..Default::default()
        });
        let ended = lane.translate_current(
            &AgentEvent::TurnFinished {
                turn_id: None,
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
            "tab",
            106,
        );
        let end = ended.iter().find(|f| f["type"] == "agent_end").unwrap();
        for messages in [
            end["messages"].as_array().unwrap(),
            &lane.transcript.history,
        ] {
            let outputs: Vec<_> = messages
                .iter()
                .filter(|m| m["role"] == "assistant")
                .map(|m| m["usage"]["output"].as_u64())
                .collect();
            assert_eq!(outputs, [Some(218), None, None, Some(218)]);
            assert_eq!(messages.last().unwrap()["usage"]["cost"]["total"], 0.01);
        }
        assert_eq!(lane.context_usage.cumulative().output_tokens, 436);
    }

    #[test]
    fn non_omp_context_report_inspect_entry_and_state_work_across_all_four_backends() {
        use crate::agent::types::{DirectApiProvider, ProviderCliKind, TokenUsage};

        let dispatch = |lane: &mut AgentBackend, payload: Value| -> Value {
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let mut reply = None;
            let raw = payload.to_string();
            match lane
                .dispatch_command(&raw, "tab-ctx", "/repo", 1, 1, 10_000, tx, &mut reply)
                .unwrap_or_else(|e| panic!("command {payload} failed: {e:?}"))
            {
                DispatchOutcome::Immediate(v) => v,
                DispatchOutcome::Deferred => panic!("expected immediate response for {payload}"),
            }
        };

        // 1) Antigravity (Gemini 4 Neon): before any usage, window is resolved (1M) without claiming 0%.
        let mut agy = AgentBackend::new(
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            Some("gemini-4-neon".into()),
            None,
            None,
        );
        let initial_state = dispatch(&mut agy, json!({"type": "get_state", "id": "s0"}));
        assert_eq!(initial_state["data"]["model"]["contextWindow"], 1_000_000);
        assert!(initial_state["data"]["contextUsage"].is_null());
        let initial_report = dispatch(&mut agy, json!({"type": "get_context_report", "id": "r0"}));
        assert_eq!(initial_report["success"], true);
        assert_eq!(initial_report["data"]["contextWindow"], 1_000_000);
        assert!(initial_report["data"].get("breakdown").is_none());

        // Add standing instructions + a real turn with tool call & multi-step Antigravity usage.
        agy.person_sections.reply_language =
            Some("<reply-language>한국어로 답하세요.</reply-language>".into());
        agy.transcript.record_user_message(
            "tab-ctx",
            "컨텍스트 사용량 확인해줘",
            &[],
            Some(1),
            1_000,
        );
        agy.translate_current(
            &AgentEvent::TurnStarted {
                turn_id: Some("t1".into()),
                model: Some("gemini-4-neon".into()),
                resume_handle: None,
            },
            "tab-ctx",
            1_010,
        );
        agy.translate_current(
            &AgentEvent::ToolCallStarted {
                call_id: "c1".into(),
                name: "read_file".into(),
                arguments: Some(Box::new(json!({"path": "/repo/src/main.rs"}))),
            },
            "tab-ctx",
            1_020,
        );
        agy.translate_current(
            &AgentEvent::ToolCallFinished {
                call_id: "c1".into(),
                name: Some("read_file".into()),
                output: Some("fn main() {}\n".into()),
                is_error: false,
            },
            "tab-ctx",
            1_030,
        );
        agy.translate_current(
            &AgentEvent::TextDelta {
                text: "확인 완료했습니다.".into(),
                block_index: Some(0),
            },
            "tab-ctx",
            1_040,
        );
        agy.translate_current(
            &AgentEvent::Usage {
                usage: TokenUsage {
                    scope: Some(crate::agent::UsageScope::Request),
                    model: None,
                    input_tokens: 23_524,
                    output_tokens: 445,
                    cache_read_tokens: 33_769,
                    cache_write_tokens: 0,
                    reasoning_tokens: 281,
                    cost_usd: None,
                    context_tokens: Some(19_457),
                    input_breakdown: None,
                    context_estimated: false,
                    compact_at: None,
                    context_window: None,
                },
            },
            "tab-ctx",
            1_050,
        );
        let ended = agy.translate_current(
            &AgentEvent::TurnFinished {
                turn_id: Some("t1".into()),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
            "tab-ctx",
            1_060,
        );
        // Finalized assistant message carries normalized `usage` for `ContextUsageDetails` ("최근 요청").
        let agent_end = ended
            .iter()
            .find(|f| f["type"] == "agent_end")
            .expect("agent_end frame");
        let last_assistant = agent_end["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "assistant")
            .expect("assistant message");
        assert_eq!(last_assistant["usage"]["input"], 23_524);
        assert_eq!(last_assistant["usage"]["cacheRead"], 33_769);
        assert_eq!(last_assistant["usage"]["output"], 445);

        // `get_state.contextUsage` uses the single-call anchored occupancy (19,457), not the 3-step sum (57k).
        let state = dispatch(&mut agy, json!({"type": "get_state", "id": "s1"}));
        assert_eq!(state["data"]["contextUsage"]["tokens"], 19_457);
        assert_eq!(state["data"]["contextUsage"]["contextWindow"], 1_000_000);
        let pct = state["data"]["contextUsage"]["percent"].as_f64().unwrap();
        assert!((pct - 1.9457).abs() < 0.01, "unexpected percent {pct}");

        // `get_context_report` matches OMP breakdown schema and sums exactly to usedTokens.
        let report = dispatch(&mut agy, json!({"type": "get_context_report", "id": "r1"}));
        assert_eq!(report["success"], true);
        let bd = &report["data"]["breakdown"];
        assert_eq!(bd["anchored"], true);
        assert_eq!(bd["contextWindow"], 1_000_000);
        assert_eq!(bd["usedTokens"], 19_457);
        let bd_sum = bd["systemPromptTokens"].as_u64().unwrap()
            + bd["systemToolsTokens"].as_u64().unwrap()
            + bd["systemContextTokens"].as_u64().unwrap()
            + bd["instructionFilesTokens"].as_u64().unwrap()
            + bd["skillsTokens"].as_u64().unwrap()
            + bd["messagesTokens"].as_u64().unwrap();
        assert_eq!(bd_sum, 19_457);
        assert!(bd["systemPromptTokens"].as_u64().unwrap() > 0);
        assert!(bd["systemToolsTokens"].as_u64().unwrap() > 0);
        assert!(bd["messagesTokens"].as_u64().unwrap() > 0);

        // `get_context_inspect` with entries=false returns category totals and empty entries.
        let inspect_summary = dispatch(
            &mut agy,
            json!({"type": "get_context_inspect", "id": "i0", "entries": false}),
        );
        assert_eq!(inspect_summary["data"]["usedTokens"], 19_457);
        assert_eq!(
            inspect_summary["data"]["entries"].as_array().unwrap().len(),
            0
        );

        // `get_context_inspect` with entries=true returns prompt, tool, and message entries.
        let inspect_full = dispatch(
            &mut agy,
            json!({"type": "get_context_inspect", "id": "i1", "entries": true}),
        );
        let entries = inspect_full["data"]["entries"].as_array().unwrap();
        assert!(entries.iter().any(|e| e["category"] == "systemPrompt"));
        assert!(entries.iter().any(|e| e["category"] == "builtinTools"));
        assert!(entries.iter().any(|e| e["role"] == "user"));
        assert!(entries.iter().any(|e| e["role"] == "toolResult"));
        assert!(entries.iter().any(|e| e["role"] == "assistant"));

        // `get_context_entry` returns full preview text for a valid entry id, and rejects unknown ids.
        let user_entry_id = entries.iter().find(|e| e["role"] == "user").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let entry = dispatch(
            &mut agy,
            json!({"type": "get_context_entry", "id": "e1", "entryId": user_entry_id}),
        );
        assert_eq!(entry["success"], true);
        assert!(
            entry["data"]["text"]
                .as_str()
                .unwrap()
                .contains("컨텍스트 사용량 확인해줘")
        );
        assert_eq!(entry["data"]["truncated"], false);

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut reply = None;
        let missing = agy.dispatch_command(
            &json!({"type": "get_context_entry", "id": "e2", "entryId": "msg:999:0"}).to_string(),
            "tab-ctx",
            "/repo",
            1,
            1,
            10_000,
            tx,
            &mut reply,
        );
        assert_eq!(missing.unwrap_err().code, "not_found");

        // `get_session_stats` populates the full SessionStats shape needed by SessionInsights.
        let stats = dispatch(&mut agy, json!({"type": "get_session_stats", "id": "st1"}));
        assert_eq!(stats["data"]["sessionId"], "tab-ctx");
        assert_eq!(stats["data"]["userMessages"], 1);
        assert_eq!(stats["data"]["toolCalls"], 1);
        assert_eq!(stats["data"]["toolResults"], 1);
        assert_eq!(stats["data"]["contextUsage"]["tokens"], 19_457);

        // 2) Claude Code: runtime `context_window` from `modelUsage` + multi-step `context_tokens`.
        let mut claude = AgentBackend::new(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Some("claude-haiku-5-5".into()),
            None,
            None,
        );
        claude.record_usage(&TokenUsage {
            scope: Some(crate::agent::UsageScope::Request),
            model: None,
            input_tokens: 4,
            output_tokens: 207,
            cache_read_tokens: 35_895,
            cache_write_tokens: 14_341,
            reasoning_tokens: 86,
            cost_usd: Some(0.0033),
            context_tokens: Some(26_382),
            input_breakdown: None,
            context_estimated: false,
            compact_at: None,
            context_window: Some(1_000_000),
        });
        let claude_state = dispatch(&mut claude, json!({"type": "get_state", "id": "cs1"}));
        assert_eq!(claude_state["data"]["contextUsage"]["tokens"], 26_382);
        assert_eq!(
            claude_state["data"]["contextUsage"]["contextWindow"],
            1_000_000
        );
        let claude_report = dispatch(
            &mut claude,
            json!({"type": "get_context_report", "id": "cr1"}),
        );
        assert_eq!(claude_report["data"]["breakdown"]["usedTokens"], 26_382);
        assert_eq!(claude_report["data"]["breakdown"]["anchored"], true);

        // 3) Codex: `input_tokens` already includes `cache_read_tokens` (must not double-count),
        //    and runtime `modelContextWindow` overrides fallback.
        let mut codex = AgentBackend::new(
            BackendId::ProviderCli(ProviderCliKind::Codex),
            Some("gpt-5.4".into()),
            None,
            None,
        );
        codex.record_usage(&TokenUsage {
            scope: Some(crate::agent::UsageScope::Request),
            model: None,
            input_tokens: 12_000,
            output_tokens: 300,
            cache_read_tokens: 8_000,
            cache_write_tokens: 0,
            reasoning_tokens: 100,
            cost_usd: None,
            // One model call's reading, as `parse_codex_usage` gives it (`max(input, cached) + output`); a usage
            // without it is a thread's sum and anchors nothing (#248).
            context_tokens: Some(12_300),
            input_breakdown: None,
            context_estimated: false,
            compact_at: None,
            context_window: Some(258_400),
        });
        let codex_state = dispatch(&mut codex, json!({"type": "get_state", "id": "xs1"}));
        assert_eq!(codex_state["data"]["contextUsage"]["tokens"], 12_300);
        assert_eq!(
            codex_state["data"]["contextUsage"]["contextWindow"],
            258_400
        );
        let msg_usage = codex
            .context_usage
            .last_message_usage_json(BackendId::ProviderCli(ProviderCliKind::Codex))
            .expect("codex message usage");
        // Uncached input = 12_000 - 8_000 = 4_000, so input + cacheRead = 12_000 (4000 + 8000).
        assert_eq!(msg_usage["input"], 4_000);
        assert_eq!(msg_usage["cacheRead"], 8_000);

        // 4) Direct API: Anthropic (known 200k) and custom OpenAI-compatible (unknown window = 0).
        let mut direct_anth = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            Some("claude-sonnet-4-5".into()),
            None,
            None,
        );
        direct_anth.record_usage(&TokenUsage {
            scope: Some(crate::agent::UsageScope::Request),
            model: None,
            input_tokens: 800,
            output_tokens: 200,
            cache_read_tokens: 4_000,
            cache_write_tokens: 500,
            reasoning_tokens: 0,
            cost_usd: Some(0.01),
            context_tokens: Some(5_500),
            input_breakdown: None,
            context_estimated: false,
            compact_at: None,
            context_window: None,
        });
        let da_state = dispatch(&mut direct_anth, json!({"type": "get_state", "id": "ds1"}));
        assert_eq!(da_state["data"]["contextUsage"]["tokens"], 5_500);
        assert_eq!(da_state["data"]["contextUsage"]["contextWindow"], 200_000);

        let mut direct_custom = AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::OpenAiCompatible),
            Some("my-local-model".into()),
            None,
            None,
        );
        direct_custom.record_usage(&TokenUsage {
            scope: Some(crate::agent::UsageScope::Request),
            model: None,
            input_tokens: 1_500,
            output_tokens: 100,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            cost_usd: None,
            context_tokens: Some(1_600),
            input_breakdown: None,
            context_estimated: false,
            compact_at: None,
            context_window: None,
        });
        let dc_state = dispatch(
            &mut direct_custom,
            json!({"type": "get_state", "id": "dc1"}),
        );
        assert_eq!(dc_state["data"]["contextUsage"]["tokens"], 1_600);
        assert_eq!(dc_state["data"]["contextUsage"]["contextWindow"], 0);
        assert_eq!(dc_state["data"]["contextUsage"]["percent"], 0.0);

        // 5) `new_session` clears context usage back to empty.
        agy.begin_new_session().unwrap();
        let after_new = dispatch(&mut agy, json!({"type": "get_state", "id": "s2"}));
        // Only standing instruction (`reply_language`) remains, unanchored.
        let report_new = dispatch(&mut agy, json!({"type": "get_context_report", "id": "r2"}));
        assert_eq!(report_new["data"]["breakdown"]["anchored"], false);
        assert!(
            after_new["data"]["contextUsage"]["tokens"]
                .as_u64()
                .unwrap()
                < 100,
            "new_session should reset prior 19k anchored usage: {after_new}"
        );
    }

    #[test]
    fn context_entry_preview_truncates_at_32k_chars() {
        let long_text = "가".repeat(context::PREVIEW_MAX_CHARS + 50);
        let preview = context::cap_preview(&long_text);
        assert_eq!(preview["truncated"], true);
        assert_eq!(preview["totalChars"], context::PREVIEW_MAX_CHARS + 50);
        assert_eq!(
            preview["text"].as_str().unwrap().chars().count(),
            context::PREVIEW_MAX_CHARS
        );
    }
}
