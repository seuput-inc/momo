//! Lightweight, atomic JSONL session journal for [`crate::agent::DirectApiAdapter`].
//!
//! Persists conversation messages, tool calls/results, token usage, and metadata under
//! `<journal_dir>/<journal_id>.jsonl` so [`ResumeHandle`] (`direct:<journal_id>`) survives app
//! restarts and idle hibernation with crash-safe corrupt-tail recovery.

mod blobs;
mod images;
mod index;
pub mod ownership;
mod reports;
mod tail;

#[cfg(any(test, feature = "test-support"))]
pub use images::PICTURE_READS;

use crate::relock::Relock;
use index::{Indexed, Progress, Replay};

pub fn image_reference_len(data: &str) -> Option<usize> {
    images::reference_len(data)
}

use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::hash::{Hash as _, Hasher as _};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::backends::direct_api::{
    ConversationMessage, ConversationRole, RecordedToolCall, ReplyMeta,
};
use super::concrete_model;
use super::types::{
    AgentError, AgentEvent, BackendId, ProviderCliKind, ResumeHandle, TokenUsage, TurnAttachment,
    TurnFinishReason, TurnInput,
};

/// Schema version emitted on the header line of every Direct API session journal.
pub const JOURNAL_FORMAT_VERSION: u32 = 1;

/// Canonical prefix used in [`ResumeHandle::native_id`] for Direct API session journals.
pub const DIRECT_RESUME_PREFIX: &str = "direct:";

const CODEX_DELIVERY: &str = "momo-codex-delivery-v1";

const MAX_JOURNAL_ID_LEN: usize = 128;

/// Formats a journal identifier as a canonical `direct:<journal_id>` resume handle ID.
pub fn format_direct_resume_id(journal_id: &str) -> String {
    let stripped = parse_direct_journal_id(journal_id);
    format!("{DIRECT_RESUME_PREFIX}{stripped}")
}

/// Extracts the bare journal identifier from either `direct:<journal_id>` or `<journal_id>`.
pub fn parse_direct_journal_id(native_id: &str) -> &str {
    native_id
        .strip_prefix(DIRECT_RESUME_PREFIX)
        .unwrap_or(native_id)
}

/// Maps an arbitrary session ID into a filesystem-safe journal identifier (`[A-Za-z0-9._-]`).
pub fn sanitize_journal_id(raw: &str) -> String {
    let trimmed = parse_direct_journal_id(raw).trim();
    let mut out = String::with_capacity(trimmed.len().min(MAX_JOURNAL_ID_LEN));
    for ch in trimmed.chars() {
        if out.len() >= MAX_JOURNAL_ID_LEN {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out == "." || out == ".." {
        "session".to_owned()
    } else {
        out
    }
}

/// Validates that `journal_id` is safe to use as a single filename stem (no path traversal).
pub fn validate_journal_id(journal_id: &str) -> Result<&str, AgentError> {
    let id = parse_direct_journal_id(journal_id);
    if id.is_empty() || id.len() > MAX_JOURNAL_ID_LEN || id == "." || id == ".." {
        return Err(AgentError::InvalidSpec {
            message: format!("invalid Direct API journal id: `{journal_id}`"),
        });
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(AgentError::InvalidSpec {
            message: format!(
                "Direct API journal id contains unsupported characters: `{journal_id}`"
            ),
        });
    }
    Ok(id)
}

// Both the header and per-reply metadata can carry a role selector from an old build.
// Treat it as missing on replay and omit it on every write, including snapshot rewrites.
pub(super) fn missing_model(model: &Option<String>) -> bool {
    model.as_deref().and_then(concrete_model).is_none()
}

pub fn read_model<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .as_deref()
        .and_then(concrete_model)
        .map(str::to_owned))
}

/// Header metadata written at the start of a session journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalHeader {
    pub version: u32,
    pub journal_id: String,
    pub backend: BackendId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(
        default,
        skip_serializing_if = "missing_model",
        deserialize_with = "read_model"
    )]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
    pub created_at_ms: u64,
}

pub const RESTART_TURN_MARKER: &str = "[momo-restart-turn]\n";
pub const RETRY_TURN_MARKER: &str = "[momo-retry-turn]\n";
pub const QUOTA_TURN_PROMPT: &str = concat!(
    "Continue the interrupted request in the conversation above. ",
    "Check existing work and tool effects first. ",
    "Do not repeat completed actions. Finish only the remaining work."
);
pub const RESTART_TURN_PROMPT: &str = "Momo restarted while you were working and cut your turn off before it finished; any call it stopped shows as interrupted or aborted above.\n\
Check what already ran before repeating side-effecting commands, then carry on with the task from where it left off.\n\
Say nothing about the restart or this notice: no recap, no apology, no question. Carry on with the task as if nothing happened.";
pub const RETRY_TURN_PROMPT: &str = "The previous turn failed before it finished.\n\
Check what already ran before repeating side-effecting commands, then carry on with the task from where it left off.\n\
Say nothing about the retry or this notice: no recap, no apology, no question. Carry on with the task as if nothing happened.";

/// Continuation and delivery envelopes can occupy a user row in a backend transcript.
/// Never let those rows (or a title saved from them by an older build) name a session.
pub fn usable_session_title(text: &str) -> bool {
    let text = text.trim();
    !text.is_empty()
        && ![
            RETRY_TURN_MARKER.trim_end(),
            RESTART_TURN_MARKER.trim_end(),
            "[momo-mail:",
            "<momo-mail>",
            "<momo-mail ",
            "<momo-worker>",
            RETRY_TURN_PROMPT,
            RESTART_TURN_PROMPT,
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
}

impl JournalHeader {
    pub fn new(journal_id: impl Into<String>, backend: BackendId) -> Self {
        Self {
            version: JOURNAL_FORMAT_VERSION,
            journal_id: journal_id.into(),
            backend,
            cwd: None,
            model: None,
            system_prompt: None,
            metadata: BTreeMap::new(),
            created_at_ms: now_unix_ms(),
        }
    }
    pub fn assigned_title(&self) -> Option<&String> {
        ["sessionTitle", "title"].into_iter().find_map(|key| {
            self.metadata
                .get(key)
                .filter(|value| usable_session_title(value))
        })
    }

    pub fn display_title(&self) -> Option<&String> {
        self.assigned_title().or_else(|| {
            self.metadata
                .get("firstPromptTitle")
                .filter(|value| usable_session_title(value))
        })
    }
}

/// One append-only JSONL record stored in a Direct API session journal.
///
/// Uses a manual tag-dispatched [`Deserialize`] impl (never `#[derive(Deserialize)]` with
/// `#[serde(tag = "type")]`): workspace builds unify `momo-cli`'s `serde_json/arbitrary_precision`,
/// under which serde's internal-tag `Content` buffering turns decimal numbers such as
/// [`TokenUsage::cost_usd`] into private number maps that fail to deserialize as `f64`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JournalEntry {
    Header(JournalHeader),
    Message {
        seq: u64,
        timestamp_ms: u64,
        message: ConversationMessage,
    },
    Usage {
        seq: u64,
        timestamp_ms: u64,
        usage: TokenUsage,
    },
    Metadata {
        seq: u64,
        timestamp_ms: u64,
        key: String,
        value: String,
    },
    /// A durable cursor. A Wave 1B lifecycle record of a CLI or Direct API turn rides here as `turn` (absent on a
    /// plain hibernation checkpoint), so a reader from before it, which ignores the field, still opens the journal.
    Checkpoint {
        seq: u64,
        timestamp_ms: u64,
        message_count: usize,
        total_usage: TokenUsage,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<TurnCheckpoint>,
    },
}

impl<'de> Deserialize<'de> for JournalEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct MessagePayload {
            seq: u64,
            timestamp_ms: u64,
            message: ConversationMessage,
        }

        #[derive(Deserialize)]
        struct UsagePayload {
            seq: u64,
            timestamp_ms: u64,
            usage: TokenUsage,
        }

        #[derive(Deserialize)]
        struct MetadataPayload {
            seq: u64,
            timestamp_ms: u64,
            key: String,
            value: String,
        }

        #[derive(Deserialize)]
        struct CheckpointPayload {
            seq: u64,
            timestamp_ms: u64,
            message_count: usize,
            total_usage: TokenUsage,
            #[serde(default)]
            turn: Option<TurnCheckpoint>,
        }

        let mut obj = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let kind_value = obj
            .remove("type")
            .ok_or_else(|| serde::de::Error::missing_field("type"))?;
        let kind = String::deserialize(kind_value).map_err(serde::de::Error::custom)?;
        let payload = serde_json::Value::Object(obj);

        match kind.as_str() {
            "header" => serde_json::from_value::<JournalHeader>(payload)
                .map(Self::Header)
                .map_err(serde::de::Error::custom),
            "message" => serde_json::from_value::<MessagePayload>(payload)
                .map(|p| Self::Message {
                    seq: p.seq,
                    timestamp_ms: p.timestamp_ms,
                    message: p.message,
                })
                .map_err(serde::de::Error::custom),
            "usage" => serde_json::from_value::<UsagePayload>(payload)
                .map(|p| Self::Usage {
                    seq: p.seq,
                    timestamp_ms: p.timestamp_ms,
                    usage: p.usage,
                })
                .map_err(serde::de::Error::custom),
            "metadata" => serde_json::from_value::<MetadataPayload>(payload)
                .map(|p| Self::Metadata {
                    seq: p.seq,
                    timestamp_ms: p.timestamp_ms,
                    key: p.key,
                    value: p.value,
                })
                .map_err(serde::de::Error::custom),
            "checkpoint" => serde_json::from_value::<CheckpointPayload>(payload)
                .map(|p| Self::Checkpoint {
                    seq: p.seq,
                    timestamp_ms: p.timestamp_ms,
                    message_count: p.message_count,
                    total_usage: p.total_usage,
                    turn: p.turn,
                })
                .map_err(serde::de::Error::custom),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["header", "message", "usage", "metadata", "checkpoint"],
            )),
        }
    }
}

/// Host mail belongs to the receiver's conversation. The adapter's input-accepted checkpoint
/// acknowledges a wake; the sender keeps its outbox entry until that checkpoint exists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMail {
    pub key: String,
    pub details: Value,
    pub content: Value,
    pub wake: bool,
    #[serde(default)]
    pub folded: bool,
    pub timestamp: u64,
    #[serde(default)]
    pub accepted: bool,
}

/// The report ids (`details.id`) a session's journal answers for (`SessionMail::journaled`), in no set order.
pub fn journaled_mail_ids<'a>(mail: impl IntoIterator<Item = &'a SessionMail>) -> Vec<String> {
    mail.into_iter()
        .filter(|mail| mail.journaled())
        .filter_map(|mail| mail.details["id"].as_str().filter(|id| !id.is_empty()))
        .map(str::to_owned)
        .collect()
}

/// A sibling or checkout peer can receive a review as a plain note.
pub fn review_verdict(text: &str) -> bool {
    text.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .any(|word| matches!(word, "APPROVE" | "CHANGES_REQUESTED"))
}

impl SessionMail {
    /// A model rejected the turn before it could act. Keep the sender's receipt, but
    /// deliver the report with a later input instead of starting another wake.
    pub const UNANSWERED: &str = "momo-unanswered-mail";

    pub fn defer(&mut self) {
        self.folded = true;
        self.accepted = false;
    }

    pub fn wakes_turn(&self) -> bool {
        self.wake && !self.folded
    }

    /// The receiving journal answers for this report (`agent_control_mail`'s `journaled`): it wakes no turn, or the
    /// turn it woke was accepted. A waking report only shown so far is not, and a sender keeps it.
    pub fn journaled(&self) -> bool {
        !self.wakes_turn() || self.accepted
    }

    /// Quiet session-close receipt written into the caller after `momo_session_stop` already returned its tool result.
    pub fn is_close_receipt(&self) -> bool {
        let details = &self.details;
        if details["kind"].as_str() != Some("note") {
            return false;
        }
        let id = details["id"].as_str().unwrap_or_default();
        if !id.starts_with("close:") {
            return false;
        }
        let text = details["text"]
            .as_str()
            .or_else(|| self.content.as_str())
            .unwrap_or_default();
        text.starts_with("Deleted ") || text.starts_with("Closed ")
    }

    /// Automatic session-cleanup receipt (`close:` / `throwaway:` `Deleted`/`Closed` or `details.silent == true`)
    /// that must not clutter the visible chat transcript.
    pub fn is_silent(&self) -> bool {
        if self.details["silent"] == Value::Bool(true) || self.is_close_receipt() {
            return true;
        }
        let details = &self.details;
        if details["kind"].as_str() != Some("note") {
            return false;
        }
        let id = details["id"].as_str().unwrap_or_default();
        let text = details["text"]
            .as_str()
            .or_else(|| self.content.as_str())
            .unwrap_or_default();
        id.starts_with("throwaway:") && text.starts_with("Deleted ")
    }

    pub fn message(&self) -> Value {
        json!({"role": "custom", "customType": "momo.mail", "details": self.details,
            "content": self.content, "display": !self.is_silent(), "timestamp": self.timestamp, "entryId": self.key})
    }

    // Stored as metadata for compatibility with older journal readers.
    pub fn entry(&self) -> Result<JournalEntry, AgentError> {
        Ok(JournalEntry::Metadata {
            seq: 0,
            timestamp_ms: self.timestamp,
            key: self.key.clone(),
            value: serde_json::to_string(self)?,
        })
    }
}

/// The provider's latest context reading and the boundary for estimates if it compacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ContextReading {
    pub tokens: Option<u64>,
    pub window: Option<u64>,
    pub compacted_at_ms: Option<u64>,
    /// `tokens` is what the backend estimates its compaction left; no request measured it yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub estimated: bool,
    /// Where the backend compacts by itself ([`TokenUsage::compact_at`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_at: Option<u64>,
}

impl ContextReading {
    pub(in crate::agent) const JOURNAL_KEY: &'static str = "momo-context-reading";

    /// What a compaction left, as the event about it said it ([`TokenUsage::left_by_compaction`]).
    pub(in crate::agent) fn left_by_compaction(usage: &TokenUsage) -> Self {
        let mut reading = Self::default();
        reading.on_compacted(now_unix_ms());
        reading.observe(usage);
        reading
    }

    pub fn observe(&mut self, usage: &TokenUsage) {
        if let Some(window) = usage.context_window.filter(|&w| w > 0) {
            self.window = Some(window);
        }
        self.compact_at = usage.compact_at.or(self.compact_at);
        if let Some(tokens) = usage.context_tokens {
            self.tokens = Some(tokens);
            self.estimated = usage.context_estimated;
        }
    }

    pub fn on_compacted(&mut self, now_ms: u64) {
        self.tokens = None;
        self.estimated = false;
        self.compacted_at_ms = Some(now_ms);
    }
}

/// The facts the sidecar needs when restoring or accepting mail in an open conversation.
pub struct JournalMail {
    pub mail: BTreeMap<String, SessionMail>,
    pub mail_positions: HashMap<String, usize>,
    pub usage_records: Vec<TokenUsage>,
    pub context_reading: Option<ContextReading>,
}

/// Reconstructed in-memory state after replaying a Direct API session journal from disk.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalSnapshot {
    pub mail: BTreeMap<String, SessionMail>,
    /// Number of `messages` that existed when each `momo-mail:*` key was first written in the journal.
    pub mail_positions: HashMap<String, usize>,
    pub journal_id: String,
    pub backend: Option<BackendId>,
    pub cwd: Option<PathBuf>,
    pub model: Option<String>,
    pub system_prompt: Option<String>,
    pub messages: Vec<ConversationMessage>,
    /// Epoch-ms timestamp of each entry in `messages` (same length as `messages`).
    pub message_timestamps: Vec<u64>,
    /// User rows proven to be Momo's own notices by the input checkpoint, for saved worker history.
    pub continuation_inputs: Vec<usize>,
    /// Native worker dispatch receipts, keyed by the input accepted at this checkpoint.
    pub dispatch_inputs: BTreeMap<usize, String>,
    /// Waking mail present before this exact input was accepted. A later receipt or a
    /// passive note folded into a person's prompt cannot establish its origin.
    pub mail_inputs: BTreeMap<usize, String>,
    pub usage_records: Vec<TokenUsage>,
    usage_timestamps: Vec<u64>,
    pub total_usage: TokenUsage,
    pub metadata: BTreeMap<String, String>,
    pub last_seq: u64,
    pub created_at_ms: Option<u64>,
    pub recovered_corrupt_tail: bool,
    pub discarded_lines: usize,
    /// The turn whose input was accepted but whose end no record confirms (a crash or kill mid-turn), with the tool
    /// calls it started and the results it confirmed. `None` for a journal written before lifecycle records.
    pub open_turn: Option<OpenTurnCheckpoint>,
    /// How the last turn with a recorded end ended.
    pub last_turn_outcome: Option<TurnCheckpointOutcome>,
}

fn reply_model(message: &ConversationMessage) -> Option<&str> {
    if message.role != ConversationRole::Assistant {
        return None;
    }
    concrete_model(message.reply.as_ref()?.model.as_deref()?)
}

impl JournalSnapshot {
    /// The header names the model at creation. A later reply records a change made in the same chat.
    pub fn last_model(&self) -> Option<&str> {
        self.messages
            .iter()
            .rev()
            .find_map(reply_model)
            .or_else(|| self.model.as_deref().and_then(concrete_model))
    }

    pub fn context_reading(&self) -> Option<ContextReading> {
        serde_json::from_str(self.metadata.get(ContextReading::JOURNAL_KEY)?).ok()
    }

    pub fn empty(journal_id: impl Into<String>) -> Self {
        Self {
            journal_id: journal_id.into(),
            mail: BTreeMap::new(),
            mail_positions: HashMap::new(),
            backend: None,
            cwd: None,
            model: None,
            system_prompt: None,
            messages: Vec::new(),
            message_timestamps: Vec::new(),
            continuation_inputs: Vec::new(),
            dispatch_inputs: BTreeMap::new(),
            mail_inputs: BTreeMap::new(),
            usage_records: Vec::new(),
            usage_timestamps: Vec::new(),
            total_usage: TokenUsage::default(),
            metadata: BTreeMap::new(),
            last_seq: 0,
            created_at_ms: None,
            recovered_corrupt_tail: false,
            discarded_lines: 0,
            open_turn: None,
            last_turn_outcome: None,
        }
    }

    /// Builds a [`ResumeHandle`] pointing at this journal and its current message cursor.
    pub fn to_resume_handle(&self, fallback_backend: BackendId) -> ResumeHandle {
        let backend = self.backend.unwrap_or(fallback_backend);
        let mut handle = ResumeHandle::new(backend, format_direct_resume_id(&self.journal_id));
        handle.cwd = self.cwd.clone();
        handle.checkpoint_cursor = Some(self.messages.len().to_string());
        handle.metadata = self.metadata.clone();
        handle
    }
}

/// How a turn ended, as its lifecycle checkpoint records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnCheckpointOutcome {
    /// The provider reported the turn over (an answer, a token limit, a stop at a tool).
    Completed,
    /// The person (or Momo) stopped it.
    Aborted,
    /// It failed.
    Error,
    /// Its end was never confirmed: Momo closed, crashed or was killed mid-turn, and recovery closed it.
    Interrupted,
}

impl TurnCheckpointOutcome {
    /// The outcome of a turn that ended with `reason`.
    pub fn from_finish(reason: TurnFinishReason) -> Self {
        match reason {
            TurnFinishReason::Completed
            | TurnFinishReason::MaxTokens
            | TurnFinishReason::ToolUse
            | TurnFinishReason::Unknown => Self::Completed,
            TurnFinishReason::Interrupted => Self::Aborted,
            TurnFinishReason::Error => Self::Error,
        }
    }
}

/// One compact lifecycle record of a Provider CLI or Direct API turn, written at the turn's few durable boundaries
/// (never per streamed delta): its input accepted, a tool call started, a tool result confirmed, the turn's end.
/// Externally tagged (`{"tool_started": {..}}`), never internally: see [`JournalEntry`] on `arbitrary_precision`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnCheckpoint {
    /// The person's message (the journal's message at `message_index`) was accepted as a turn's input.
    InputAccepted {
        message_index: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_gen: Option<u64>,
    },
    /// A tool call began to run, with its arguments (cut to [`CHECKPOINT_ARGUMENTS_MAX`]).
    ToolStarted {
        call_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        arguments: Value,
    },
    /// A tool call's result was confirmed, with its output (cut to [`CHECKPOINT_OUTPUT_MAX`]).
    ToolResult {
        call_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        is_error: bool,
        #[serde(default)]
        output: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        output_truncated: bool,
    },
    /// The turn ended. `recovered`: a later open closed a turn whose end was never confirmed.
    Finished {
        outcome: TurnCheckpointOutcome,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        recovered: bool,
    },
}

/// Bytes of a tool call's arguments a [`TurnCheckpoint::ToolStarted`] keeps.
pub const CHECKPOINT_ARGUMENTS_MAX: usize = 2 * 1024;
/// Bytes of a tool result's output a [`TurnCheckpoint::ToolResult`] keeps.
pub const CHECKPOINT_OUTPUT_MAX: usize = 4 * 1024;

/// What a recovered tool call whose start was recorded but whose result never was says in place of a result.
pub const UNCONFIRMED_TOOL_RESULT: &str = "Interrupted: Momo stopped before this tool's result was confirmed, so \
     whether it finished is unknown. It was not run again.";
/// What a recovered tool call that never started says in place of a result.
pub const NOT_STARTED_TOOL_RESULT: &str =
    "Not run: the turn was interrupted before this tool started. It was not run again.";
/// The notice a recovered turn ends with.
pub const INTERRUPTED_TURN_NOTICE: &str = "This turn was interrupted before it finished (Momo closed or stopped \
     mid-turn). Nothing was sent again.";

impl TurnCheckpoint {
    /// A `ToolStarted` record, its arguments cut to [`CHECKPOINT_ARGUMENTS_MAX`].
    pub fn tool_started(call_id: &str, name: &str, arguments: &Value) -> Self {
        let text = arguments.to_string();
        let arguments = if text.len() > CHECKPOINT_ARGUMENTS_MAX {
            json!({ "_truncated": truncate_utf8(&text, CHECKPOINT_ARGUMENTS_MAX) })
        } else {
            arguments.clone()
        };
        Self::ToolStarted {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            arguments,
        }
    }

    /// A `ToolResult` record, its output cut to [`CHECKPOINT_OUTPUT_MAX`].
    pub fn tool_result(call_id: &str, name: Option<&str>, output: &str, is_error: bool) -> Self {
        let cut = truncate_utf8(output, CHECKPOINT_OUTPUT_MAX);
        Self::ToolResult {
            call_id: call_id.to_owned(),
            name: name.map(str::to_owned),
            is_error,
            output_truncated: cut.len() < output.len(),
            output: cut.to_owned(),
        }
    }
}

/// The longest prefix of `text` within `max` bytes that ends on a character boundary.
fn truncate_utf8(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// A tool call of an [`OpenTurnCheckpoint`].
#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointTool {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
    /// Its `ToolStarted` record was written (a result can arrive for a call whose start was never recorded).
    pub started: bool,
    /// `(is_error, output, output_truncated)` once its result was confirmed.
    pub result: Option<(bool, String, bool)>,
}

/// A turn replayed from lifecycle records whose end no record confirms.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenTurnCheckpoint {
    pub turn_id: Option<String>,
    pub turn_gen: Option<u64>,
    /// Index of the turn's input message in the journal's messages.
    pub message_index: usize,
    pub tools: Vec<CheckpointTool>,
}

impl OpenTurnCheckpoint {
    /// The lifecycle records that reopen this turn on a rewritten journal.
    fn to_checkpoints(&self) -> Vec<TurnCheckpoint> {
        let mut out = vec![TurnCheckpoint::InputAccepted {
            message_index: self.message_index,
            turn_id: self.turn_id.clone(),
            turn_gen: self.turn_gen,
        }];
        for tool in &self.tools {
            if tool.started {
                out.push(TurnCheckpoint::ToolStarted {
                    call_id: tool.call_id.clone(),
                    name: tool.name.clone(),
                    arguments: tool.arguments.clone(),
                });
            }
            if let Some((is_error, output, output_truncated)) = &tool.result {
                out.push(TurnCheckpoint::ToolResult {
                    call_id: tool.call_id.clone(),
                    name: Some(tool.name.clone()),
                    is_error: *is_error,
                    output: output.clone(),
                    output_truncated: *output_truncated,
                });
            }
        }
        out
    }

    fn apply(&mut self, turn: TurnCheckpoint) {
        match turn {
            TurnCheckpoint::ToolStarted {
                call_id,
                name,
                arguments,
            } => match self.tools.iter_mut().find(|t| t.call_id == call_id) {
                Some(tool) => tool.started = true,
                None => self.tools.push(CheckpointTool {
                    call_id,
                    name,
                    arguments,
                    started: true,
                    result: None,
                }),
            },
            TurnCheckpoint::ToolResult {
                call_id,
                name,
                is_error,
                output,
                output_truncated,
            } => match self.tools.iter_mut().find(|t| t.call_id == call_id) {
                // The first confirmed result stands: a replayed record never changes it.
                Some(tool) => {
                    if tool.result.is_none() {
                        tool.result = Some((is_error, output, output_truncated));
                    }
                }
                None => self.tools.push(CheckpointTool {
                    call_id,
                    name: name.unwrap_or_else(|| "tool".to_owned()),
                    arguments: json!({}),
                    started: false,
                    result: Some((is_error, output, output_truncated)),
                }),
            },
            TurnCheckpoint::InputAccepted { .. } | TurnCheckpoint::Finished { .. } => {}
        }
    }
}

/// The messages that close `snapshot`'s open turn after a crash, `None` when no turn is open. Every tool call of the
/// turn ends up in an assistant message exactly once with exactly one result: a confirmed result as recorded, a call
/// that started without a confirmed result as interrupted ([`UNCONFIRMED_TOOL_RESULT`]), a call that never started as
/// not run. Nothing is run or sent again. The turn ends with [`INTERRUPTED_TURN_NOTICE`] unless it already does, so a
/// recovery that was itself cut off and runs again adds nothing twice.
pub fn interrupted_turn_repair(snapshot: &JournalSnapshot) -> Option<Vec<ConversationMessage>> {
    let open = snapshot.open_turn.as_ref()?;
    let start = open.message_index.min(snapshot.messages.len());
    let turn_messages = &snapshot.messages[start..];
    let mut declared: Vec<(String, String)> = Vec::new();
    let mut answered: std::collections::HashSet<String> = std::collections::HashSet::new();
    for message in turn_messages {
        match message.role {
            ConversationRole::Assistant => {
                for call in &message.tool_calls {
                    if !declared.iter().any(|(id, _)| *id == call.call_id) {
                        declared.push((call.call_id.clone(), call.name.clone()));
                    }
                }
            }
            ConversationRole::Tool => {
                if let Some(id) = &message.tool_call_id {
                    answered.insert(id.clone());
                }
            }
            ConversationRole::User => {}
        }
    }
    let mut out = Vec::new();
    let missing: Vec<RecordedToolCall> = open
        .tools
        .iter()
        .filter(|tool| !declared.iter().any(|(id, _)| *id == tool.call_id))
        .map(|tool| RecordedToolCall {
            call_id: tool.call_id.clone(),
            name: tool.name.clone(),
            arguments: tool.arguments.clone(),
        })
        .collect();
    for call in &missing {
        declared.push((call.call_id.clone(), call.name.clone()));
    }
    if !missing.is_empty() {
        out.push(ConversationMessage::assistant_with_tools(
            String::new(),
            missing,
        ));
    }
    for (call_id, name) in declared {
        if answered.contains(&call_id) {
            continue;
        }
        let tool = open.tools.iter().find(|tool| tool.call_id == call_id);
        let message = match tool.and_then(|tool| tool.result.as_ref()) {
            Some((is_error, output, truncated)) => {
                let text = if *truncated {
                    format!("{output}\n[output cut in the crash-recovery record]")
                } else {
                    output.clone()
                };
                ConversationMessage::tool_result(call_id.clone(), name, text, *is_error)
            }
            None if tool.is_some_and(|tool| tool.started) => ConversationMessage::tool_result(
                call_id.clone(),
                name,
                UNCONFIRMED_TOOL_RESULT,
                true,
            ),
            None => ConversationMessage::tool_result(
                call_id.clone(),
                name,
                NOT_STARTED_TOOL_RESULT,
                true,
            ),
        };
        answered.insert(call_id);
        out.push(message);
    }
    let noticed = turn_messages.iter().any(is_interrupted_notice);
    if !noticed {
        let mut notice = ConversationMessage::assistant(INTERRUPTED_TURN_NOTICE);
        notice.is_error = true;
        out.push(notice);
    }
    Some(out)
}

fn is_interrupted_notice(message: &ConversationMessage) -> bool {
    message.role == ConversationRole::Assistant
        && message.is_error
        && message.tool_calls.is_empty()
        && message.content == INTERRUPTED_TURN_NOTICE
}

/// Only local notices from record_not_sent mean the previous prompt never
/// reached the provider. A failed provider reply still has reply metadata.
pub(super) fn is_unsent_notice(message: &ConversationMessage) -> bool {
    message.role == ConversationRole::Assistant
        && message.is_error
        && message.reply.is_none()
        && message.tool_calls.is_empty()
        && message.content != INTERRUPTED_TURN_NOTICE
}

/// Fixed lock count, regardless of how many journals the process has ever opened.
/// Each stripe keeps handles only for its currently dirty journals.
const JOURNAL_LOCK_STRIPES: usize = 128;

static JOURNAL_LOCK_TABLE: LazyLock<[Mutex<JournalFiles>; JOURNAL_LOCK_STRIPES]> =
    LazyLock::new(|| std::array::from_fn(|_| Mutex::default()));

/// Any store that replaces a file must first release its open append handle,
/// particularly on Windows. Keep both operations under the same stripe.
#[derive(Default)]
struct JournalFiles {
    dirty: BTreeMap<PathBuf, (fs::File, JournalStamp)>,
}

impl JournalFiles {
    fn close(&mut self, path: &Path) -> Result<(), AgentError> {
        if let Some((file, _)) = self.dirty.remove(journal_key(path).as_ref()) {
            file.sync_data()?;
        }
        Ok(())
    }
}

/// A store opened with a relative path shares its stripe, queue and file
/// handle with another store using the absolute spelling.
fn journal_key(path: &Path) -> Cow<'_, Path> {
    if path.is_absolute() {
        Cow::Borrowed(path)
    } else {
        std::path::absolute(path)
            .map(Cow::Owned)
            .unwrap_or(Cow::Borrowed(path))
    }
}

fn journal_stripe_index(path: &Path) -> usize {
    let key = journal_key(path);
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    (hasher.finish() as usize) % JOURNAL_LOCK_STRIPES
}

fn journal_lock_for(path: &Path) -> &'static Mutex<JournalFiles> {
    &JOURNAL_LOCK_TABLE[journal_stripe_index(path)]
}

/// What a journal folder's listing says of one journal without opening it: its size, its times and, on Unix, its
/// inode and status-change time. Windows hands these over with the listing itself, so comparing them costs no read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JournalStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    inode: (u64, u64, i64, i64),
}

impl JournalStamp {
    fn of(meta: &fs::Metadata) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            #[cfg(unix)]
            inode: {
                use std::os::unix::fs::MetadataExt as _;
                (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
            },
        }
    }
}

/// A journal's catalog read (`JournalStore::catalog_header`): its header and modification time, or `None` for a
/// journal that lists no row yet (its header alone).
pub type CatalogRead = Option<(JournalHeader, u64)>;

/// Every listed journal's id with its catalog read, or the error that read met (`JournalStore::catalog_headers`).
pub type CatalogReads = Vec<(String, Result<CatalogRead, AgentError>)>;

/// Catalog reads of one journal folder kept from one list to the next (`JournalStore::catalog_headers`). A journal
/// is opened again only when its listing stamp changed or it was named changed (`changed`); `clear` makes the next
/// list open every journal. A failed read is never kept.
#[derive(Debug, Default)]
pub struct CatalogHeaders {
    kept: HashMap<String, (JournalStamp, CatalogRead)>,
    opened: u64,
}

impl CatalogHeaders {
    /// The next list opens `id` again, whatever its stamp says.
    pub fn changed(&mut self, id: &str) {
        self.kept.remove(id);
    }

    /// The next list opens every journal again.
    pub fn clear(&mut self) {
        self.kept.clear();
    }

    /// How many journals the lists with this cache opened so far.
    pub fn opened(&self) -> u64 {
        self.opened
    }
}

/// The last complete JSONL line of this handle is ours. A rename (catalog title, repair),
/// another writer (mail), or an external edit invalidates it. Only an active turn
/// keeps an open handle. A durable boundary closes it again.
#[derive(Default)]
pub(super) struct JournalWriter {
    open: Option<PathBuf>,
}

impl JournalWriter {
    pub(super) fn sync(&mut self) -> Result<(), AgentError> {
        if let Some(path) = &self.open {
            JournalFiles::enter(path)?.close(path)?;
            self.open = None;
        }
        Ok(())
    }

    pub(super) fn append(
        &mut self,
        store: &JournalStore,
        journal_id: &str,
        entries: &[JournalEntry],
        durable: bool,
    ) -> Result<(), AgentError> {
        let Some(entry) = entries.first() else {
            return if durable { self.sync() } else { Ok(()) };
        };
        let path = store.path_for(journal_id)?;
        let _blobs = entries
            .iter()
            .any(has_blobs)
            .then(|| blobs::lock(store, false))
            .transpose()?;
        let line = encode_batch(store.root(), entries)?;
        if self.open.as_ref().is_some_and(|old| old != &path) {
            self.sync()?;
        }
        let mut files = JournalFiles::enter(&path)?;
        files.append(&path, entry, line, durable)?;
        let dirty = files.dirty.contains_key(journal_key(&path).as_ref());
        self.open = dirty.then_some(path);
        Ok(())
    }
}

fn encode_batch(root: &Path, entries: &[JournalEntry]) -> Result<Vec<u8>, AgentError> {
    let mut line = Vec::new();
    for item in entries {
        encode_stored(root, &mut line, item)?;
    }
    Ok(line)
}

impl JournalFiles {
    /// Take the disk lock before claiming queued entries. A replay either waits
    /// for the active write or performs it itself, even on a saturated pool.
    /// The queue mutex is never held across file I/O.
    fn enter(path: &Path) -> Result<std::sync::MutexGuard<'static, Self>, AgentError> {
        let lock = journal_lock_for(path);
        let mut files = journal_lock(lock);
        let key = journal_key(path);
        let queue = CLI_QUEUES
            .relock()
            .get(key.as_ref())
            .and_then(std::sync::Weak::upgrade);
        if let Some(queue) = queue {
            journal_io(|| files.drain(path, &queue))?;
        }
        Ok(files)
    }

    fn drain(&mut self, path: &Path, queue: &Queue) -> Result<(), AgentError> {
        let entries = std::mem::take(&mut queue.relock().entries);
        let Some(first) = entries.first() else {
            return Ok(());
        };
        if let Err(error) = encode_batch(path.parent().expect("journal root"), &entries)
            .and_then(|line| self.append(path, first, line, false))
        {
            let mut pending = queue.relock();
            pending.scheduled = false;
            pending.entries.splice(..0, entries);
            return Err(error);
        }
        queue.relock().error = None;
        Ok(())
    }

    fn append(
        &mut self,
        path: &Path,
        entry: &JournalEntry,
        mut line: Vec<u8>,
        durable: bool,
    ) -> Result<(), AgentError> {
        // Every path here came from path_for, with a validated UTF-8 stem.
        let root = path.parent().expect("journal folder");
        let clean_id = path
            .file_stem()
            .and_then(|name| name.to_str())
            .expect("journal id");
        let key = journal_key(path);
        if let Some((file, stamp)) = self.dirty.get_mut(key.as_ref()) {
            if fs::metadata(path).is_ok_and(|m| *stamp == JournalStamp::of(&m)) {
                append_bytes_with_rollback(path, file, stamp.len, &line, durable)?;
                if durable {
                    self.dirty.remove(key.as_ref());
                } else if let Ok(meta) = file.metadata() {
                    *stamp = JournalStamp::of(&meta);
                } else {
                    self.close(path)?;
                }
                return Ok(());
            }
            self.close(path)?;
        }
        fs::create_dir_all(root)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let stamp = JournalStamp::of(&file.metadata()?);
        let orig_len = stamp.len;
        if orig_len > 0 && !index::complete(path, stamp) {
            let last = read_last_non_empty_line(&mut file, orig_len)?;
            let tail = last
                .as_deref()
                .and_then(|line| serde_json::from_slice::<JournalEntry>(line).ok());
            // The first user entry and its bounded display label become visible in the same write.
            // Only replace a file consisting of its own header and the final newline.
            let tail_valid = tail.is_some();
            if let Some(JournalEntry::Header(mut header)) = tail
                && header.version == JOURNAL_FORMAT_VERSION
                && header.journal_id == clean_id
                && last.is_some_and(|bytes| bytes.len() as u64 + 1 == orig_len)
                && let JournalEntry::Message { message, .. } = entry
                && message.role == ConversationRole::User
                && let Some(title) = crate::hooks::catalog_prompt_title(&message.content)
            {
                header.metadata.insert("firstPromptTitle".into(), title);
                let mut bytes = Vec::new();
                encode_jsonl_line(&mut bytes, &JournalEntry::Header(header))?;
                bytes.extend_from_slice(&line);
                drop(file);
                return write_bytes_atomic(root, path, &bytes);
            }
            if !tail_valid {
                file.rewind()?;
                let (_, end) = read_journal(
                    root,
                    clean_id,
                    &mut file,
                    Replay::State,
                    Indexed::empty(clean_id),
                )?;
                let mut clean_bytes = repair_prefix(file, end.unwrap_or(orig_len))?;
                clean_bytes.extend_from_slice(&line);
                return write_bytes_atomic(root, path, &clean_bytes);
            }
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0u8; 1];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                line.insert(0, b'\n');
            }
        }
        append_bytes_with_rollback(path, &mut file, orig_len, &line, durable)?;
        if !durable {
            if let Ok(meta) = file.metadata() {
                self.dirty
                    .insert(key.into_owned(), (file, JournalStamp::of(&meta)));
            } else {
                file.sync_data()?;
            }
        }
        Ok(())
    }
}

impl Drop for JournalWriter {
    fn drop(&mut self) {
        if self.open.is_some() {
            journal_io(|| {
                if let Err(error) = self.sync() {
                    eprintln!("journal: final sync failed: {error}");
                }
            });
        }
    }
}

pub(super) fn journal_lock<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match lock.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => journal_io(|| lock.relock()),
    }
}

/// CLI callbacks are synchronous. At a durability barrier give the core runtime
/// back its worker while this thread waits. Also supports offline journal tools.
pub(super) fn journal_io<T>(work: impl FnOnce() -> T) -> T {
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|rt| rt.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        tokio::task::block_in_place(work)
    } else {
        work()
    }
}

/// Filesystem-backed store for Direct API JSONL session journals.
#[derive(Debug, Clone)]
pub struct JournalStore {
    root: PathBuf,
}

impl JournalStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves `<root>/<journal_id>.jsonl` after validating `journal_id`.
    pub fn path_for(&self, journal_id: &str) -> Result<PathBuf, AgentError> {
        let clean = validate_journal_id(journal_id)?;
        Ok(self.root.join(format!("{clean}.jsonl")))
    }

    /// Returns `true` when a journal file for `journal_id` already exists on disk.
    pub fn exists(&self, journal_id: &str) -> Result<bool, AgentError> {
        Ok(self.path_for(journal_id)?.is_file())
    }

    /// Creates a brand-new journal file exclusively with `OpenOptions::create_new(true)`.
    ///
    /// Fails with an `AlreadyExists` error if a journal file for `header.journal_id` already
    /// exists on disk, preventing silent collision or corruption of an existing conversation.
    pub fn create_new(&self, header: &JournalHeader) -> Result<PathBuf, AgentError> {
        self.create(header, false)
    }

    /// Creates a new journal file atomically with `header` if no journal file exists yet.
    pub fn create_if_absent(&self, header: &JournalHeader) -> Result<PathBuf, AgentError> {
        self.create(header, true)
    }

    fn create(&self, header: &JournalHeader, allow_existing: bool) -> Result<PathBuf, AgentError> {
        let path = self.path_for(&header.journal_id)?;
        let _guard = JournalFiles::enter(&path)?;
        fs::create_dir_all(&self.root)?;
        let mut line = Vec::new();
        encode_jsonl_line(&mut line, &JournalEntry::Header(header.clone()))?;
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                return if allow_existing {
                    Ok(path)
                } else {
                    Err(AgentError::InvalidSpec {
                        message: format!(
                            "journal `{}` already exists (AlreadyExists): {err}",
                            header.journal_id
                        ),
                    })
                };
            }
            Err(err) => return Err(AgentError::from(err)),
        };
        if let Err(err) = file
            .write_all(&line)
            .and_then(|()| file.flush())
            .and_then(|()| file.sync_all())
        {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(AgentError::from(err));
        }
        Ok(path)
    }

    /// Appends one serialized [`JournalEntry`] line durably to the journal file.
    ///
    /// Serialized under the per-journal lock. If a prior partial write left a truncated or
    /// corrupt trailing line on disk, it repairs the tail via [`read_journal`] and
    /// atomically rewrites the journal with the new entry (temp-file + sync + rename) so retries
    /// never turn a partial write into interior corruption. On the normal append path, if writing
    /// or syncing fails partway, the file is truncated back to its pre-write offset so no
    /// half-written line remains on disk.
    pub fn append_entry(&self, journal_id: &str, entry: &JournalEntry) -> Result<(), AgentError> {
        journal_io(|| {
            JournalWriter::default().append(self, journal_id, std::slice::from_ref(entry), true)
        })
    }

    /// Replays a journal from disk, tolerating a truncated or corrupt trailing tail.
    ///
    /// Interior corruption (a corrupt line followed by subsequent valid JSONL records) is rejected
    /// with [`AgentError::Protocol`].
    pub fn load(&self, journal_id: &str) -> Result<JournalSnapshot, AgentError> {
        self.replayed(journal_id, Replay::History)
    }

    /// [`Self::load`] with each picture left as its address and each packed report as its receipt.
    pub fn load_by_ref(&self, journal_id: &str) -> Result<JournalSnapshot, AgentError> {
        self.replayed(journal_id, Replay::Compact)
    }

    fn replayed(&self, journal_id: &str, mode: Replay) -> Result<JournalSnapshot, AgentError> {
        let clean_id = validate_journal_id(journal_id)?;
        let path = self.root.join(format!("{clean_id}.jsonl"));
        journal_io(|| {
            let (mut file, stamp) = index::open_at_boundary(&path)?;
            Ok(read_journal(
                &self.root,
                clean_id,
                (&mut file).take(stamp.len),
                mode,
                Indexed::empty(clean_id),
            )?
            .0
            .snapshot)
        })
    }

    pub fn load_and_repair(&self, journal_id: &str) -> Result<JournalSnapshot, AgentError> {
        journal_io(|| {
            self.repaired(journal_id, Replay::History)
                .map(|(snapshot, _)| snapshot)
        })
    }

    // Never keep the stripe during a replay. The checked handle and its captured end
    // give a single point-in-time read. Only publish a repair of that exact revision.
    fn repaired(
        &self,
        journal_id: &str,
        mode: Replay,
    ) -> Result<(JournalSnapshot, Option<JournalStamp>), AgentError> {
        let id = validate_journal_id(journal_id)?;
        let path = self.path_for(id)?;
        loop {
            let (mut file, stamp) = index::open_at_boundary(&path)?;
            let (mut read, repair) = read_journal(
                &self.root,
                id,
                (&mut file).take(stamp.len),
                mode,
                Indexed::empty(id),
            )?;
            if let Some(end) = repair {
                let clean_bytes = repair_prefix(file, end)?;
                let mut files = JournalFiles::enter(&path)?;
                files.close(&path)?;
                if JournalStamp::of(&fs::metadata(&path)?) != stamp {
                    continue;
                }
                write_bytes_atomic(&self.root, &path, &clean_bytes)?;
            } else if mode == Replay::Compact {
                index::remember_history(&path, stamp, &mut read);
            }
            return Ok((read.snapshot, repair.is_none().then_some(stamp)));
        }
    }

    /// Closes the turn a crash left open in `snapshot` (just loaded from this store): appends the messages of
    /// [`interrupted_turn_repair`], then a [`TurnCheckpoint::Finished`] record with
    /// [`TurnCheckpointOutcome::Interrupted`], and applies both to `snapshot` after the batch succeeds. Nothing
    /// is re-run or re-sent. Returns how many messages it added.
    pub fn close_interrupted_turn(
        &self,
        snapshot: &mut JournalSnapshot,
    ) -> Result<usize, AgentError> {
        let Some(open) = &snapshot.open_turn else {
            return Ok(0);
        };
        let open = open.clone();
        journal_io(|| self.close_current(snapshot, open, Replay::History, None))
    }

    fn close_current(
        &self,
        snapshot: &mut JournalSnapshot,
        open: OpenTurnCheckpoint,
        mode: Replay,
        revision: Option<JournalStamp>,
    ) -> Result<usize, AgentError> {
        let id = snapshot.journal_id.clone();
        let id = id.as_str();
        let path = self.path_for(id)?;
        let mut files = loop {
            if let Some(revision) = revision {
                let files = JournalFiles::enter(&path)?;
                if JournalStamp::of(&fs::metadata(&path)?) == revision {
                    break files;
                }
            }
            let (file, stamp) = index::open_at_boundary(&path)?;
            let latest = read_journal(
                &self.root,
                id,
                file.take(stamp.len),
                mode,
                Indexed::empty(id),
            )?
            .0
            .snapshot;
            let files = JournalFiles::enter(&path)?;
            if JournalStamp::of(&fs::metadata(&path)?) == stamp {
                *snapshot = latest;
                break files;
            }
        };
        let same_turn = snapshot.open_turn.as_ref().is_some_and(|current| {
            current.turn_id == open.turn_id
                && current.turn_gen == open.turn_gen
                && current.message_index == open.message_index
        });
        if !same_turn {
            return Ok(0);
        }
        let Some(messages) = interrupted_turn_repair(snapshot) else {
            return Ok(0);
        };
        let added = messages.len();
        let mut seq = snapshot.last_seq;
        let mut entries = Vec::with_capacity(added + 1);
        for message in messages {
            seq = seq.saturating_add(1);
            entries.push(JournalEntry::Message {
                seq,
                timestamp_ms: now_unix_ms(),
                message,
            });
        }
        entries.push(JournalEntry::Checkpoint {
            seq: seq.saturating_add(1),
            timestamp_ms: now_unix_ms(),
            message_count: snapshot.messages.len() + added,
            total_usage: TokenUsage::default(),
            turn: Some(TurnCheckpoint::Finished {
                outcome: TurnCheckpointOutcome::Interrupted,
                recovered: true,
            }),
        });
        files.append(
            &path,
            &entries[0],
            encode_batch(self.root(), &entries)?,
            true,
        )?;
        for entry in entries {
            apply_entry(snapshot, entry, Replay::History, &mut Progress::default());
        }
        Ok(added)
    }

    /// Atomically rewrites an entire [`JournalSnapshot`] to disk via temp-file + rename.
    pub fn save_snapshot_atomic(&self, snapshot: &JournalSnapshot) -> Result<PathBuf, AgentError> {
        let path = self.path_for(&snapshot.journal_id)?;
        let _blobs = (!snapshot.mail.is_empty()
            || snapshot.messages.iter().any(|m| !m.attachments.is_empty()))
        .then(|| blobs::lock(self, false))
        .transpose()?;
        // Hash and encode outside the stripe. A concurrent writer must not lose its append.
        let revision = {
            let mut files = JournalFiles::enter(&path)?;
            files.close(&path)?;
            regular_journal(&path)?.as_ref().map(JournalStamp::of)
        };
        let mut buf = Vec::new();

        if let Some(backend) = snapshot.backend {
            let header = JournalHeader {
                version: JOURNAL_FORMAT_VERSION,
                journal_id: validate_journal_id(&snapshot.journal_id)?.to_owned(),
                backend,
                cwd: snapshot.cwd.clone(),
                model: snapshot.model.clone(),
                system_prompt: snapshot.system_prompt.clone(),
                metadata: snapshot.metadata.clone(),
                created_at_ms: snapshot.created_at_ms.unwrap_or_else(now_unix_ms),
            };
            encode_stored(&self.root, &mut buf, &JournalEntry::Header(header))?;
        }

        let ts = now_unix_ms();
        let mut seq: u64 = 0;
        for (idx, message) in snapshot.messages.iter().enumerate() {
            seq += 1;
            let msg_ts = snapshot.message_timestamps.get(idx).copied().unwrap_or(ts);
            encode_stored(
                &self.root,
                &mut buf,
                &JournalEntry::Message {
                    seq,
                    timestamp_ms: msg_ts,
                    message: message.clone(),
                },
            )?;
        }
        for mail in snapshot.mail.values() {
            encode_stored(&self.root, &mut buf, &mail.entry()?)?;
        }
        for (index, usage) in snapshot.usage_records.iter().enumerate() {
            seq += 1;
            encode_stored(
                &self.root,
                &mut buf,
                &JournalEntry::Usage {
                    seq,
                    timestamp_ms: snapshot.usage_timestamps.get(index).copied().unwrap_or(ts),
                    usage: usage.clone(),
                },
            )?;
        }
        if snapshot.backend.is_none() {
            for (key, value) in &snapshot.metadata {
                seq += 1;
                encode_stored(
                    &self.root,
                    &mut buf,
                    &JournalEntry::Metadata {
                        seq,
                        timestamp_ms: ts,
                        key: key.clone(),
                        value: value.clone(),
                    },
                )?;
            }
        }
        seq += 1;
        encode_stored(
            &self.root,
            &mut buf,
            &JournalEntry::Checkpoint {
                seq,
                timestamp_ms: ts,
                message_count: snapshot.messages.len(),
                total_usage: snapshot.total_usage.clone(),
                turn: None,
            },
        )?;
        // A turn still open stays open: its lifecycle records follow, so a crash recovery after the rewrite still
        // finds which tool calls started and which results were confirmed.
        if let Some(open) = &snapshot.open_turn {
            for turn in open.to_checkpoints() {
                seq += 1;
                encode_stored(
                    &self.root,
                    &mut buf,
                    &JournalEntry::Checkpoint {
                        seq,
                        timestamp_ms: ts,
                        message_count: snapshot.messages.len(),
                        total_usage: TokenUsage::default(),
                        turn: Some(turn),
                    },
                )?;
            }
        }

        let mut files = JournalFiles::enter(&path)?;
        files.close(&path)?;
        if regular_journal(&path)?.as_ref().map(JournalStamp::of) != revision {
            return Err(AgentError::Transport {
                message: "Journal changed while saving a snapshot".into(),
            });
        }
        write_bytes_atomic(&self.root, &path, &buf)?;
        Ok(path)
    }

    /// Lists all journal IDs currently stored in `root` in deterministic sorted order.
    pub fn list_ids(&self) -> Result<Vec<String>, AgentError> {
        if !self.trusted_root()? {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_file()
                && path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && validate_journal_id(stem).is_ok()
            {
                ids.push(stem.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Every journal's catalog read (`catalog_header`), in `list_ids` order, opening only the journals `kept` has no
    /// read of at their current listing stamp: an unchanged journal is neither opened nor parsed again. A journal's own
    /// error is its answer and is tried again by the next list. What is no longer listed is forgotten.
    pub fn catalog_headers(&self, kept: &mut CatalogHeaders) -> Result<CatalogReads, AgentError> {
        match self.trusted_root() {
            Ok(true) => {}
            other => {
                kept.clear();
                return other.map(|_| Vec::new());
            }
        }
        let mut listed = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_file()
                && path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && validate_journal_id(stem).is_ok()
            {
                let stamp = match entry.metadata() {
                    Ok(meta) => Ok(JournalStamp::of(&meta)),
                    // Gone since it was listed: as `catalog_header` answers for a missing journal.
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => Err(AgentError::from(error)),
                };
                listed.push((stem.to_owned(), stamp));
            }
        }
        listed.sort_by(|a, b| a.0.cmp(&b.0));
        kept.kept
            .retain(|id, _| listed.binary_search_by(|(at, _)| at.cmp(id)).is_ok());
        Ok(listed
            .into_iter()
            .map(|(id, stamp)| {
                let read = match stamp {
                    Ok(stamp) => match kept.kept.get(&id) {
                        Some((was, read)) if *was == stamp => Ok(read.clone()),
                        _ => {
                            kept.opened += 1;
                            let read = self.catalog_header(&id);
                            match &read {
                                Ok(read) => {
                                    kept.kept.insert(id.clone(), (stamp, read.clone()));
                                }
                                Err(_) => {
                                    kept.kept.remove(&id);
                                }
                            }
                            read
                        }
                    },
                    Err(error) => {
                        kept.kept.remove(&id);
                        Err(error)
                    }
                };
                (id, read)
            })
            .collect())
    }

    /// Read only the header to identify a closed session without loading its transcript. A root that is a link out of
    /// its profile folder is refused (`trusted_root`), and so is a journal that is a link: never a file elsewhere.
    pub fn header(&self, id: &str) -> Result<Option<JournalHeader>, AgentError> {
        let Some(mut file) = self.open_catalog_file(id)? else {
            return Ok(None);
        };
        Ok(read_journal_header(&mut file, id)?)
    }

    /// Header-only journals have no row. Older headers lack a display label: project just the first
    /// user text from the verified file and discard it after making the bounded label.
    pub fn catalog_header(&self, id: &str) -> Result<Option<(JournalHeader, u64)>, AgentError> {
        let Some(file) = self.open_catalog_file(id)? else {
            return Ok(None);
        };
        let meta = file.metadata()?;
        let mut line = Vec::new();
        let mut reader = BufReader::new(file);
        (&mut reader)
            .take(MAX_HEADER_LINE_BYTES)
            .read_until(b'\n', &mut line)?;
        let mut header = read_journal_header(line.as_slice(), id)?
            .filter(|h| h.version == JOURNAL_FORMAT_VERSION)
            .ok_or_else(|| {
                untrusted_journal(
                    &self.path_for(id).unwrap_or_default(),
                    "has an unrecognized header",
                )
            })?;
        #[derive(Deserialize)]
        struct LegacyMessage {
            message: LegacyText,
        }
        #[derive(Deserialize)]
        struct LegacyText {
            role: ConversationRole,
            content: String,
        }
        let named = header.display_title().is_some();
        let mut has_message = false;
        loop {
            line.clear();
            (&mut reader).take(32).read_until(b'\n', &mut line)?;
            if line.is_empty() {
                if has_message {
                    break;
                }
                return Ok(None);
            }
            if line.starts_with(br#"{"type":"message","#) {
                has_message = true;
                if named {
                    break;
                }
                let mut json =
                    serde_json::Deserializer::from_reader(line.as_slice().chain(&mut reader));
                match LegacyMessage::deserialize(&mut json) {
                    Ok(entry) if entry.message.role == ConversationRole::User => {
                        if let Some(title) =
                            crate::hooks::catalog_prompt_title(&entry.message.content)
                        {
                            header.metadata.insert("firstPromptTitle".into(), title);
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            if line.last() != Some(&b'\n') {
                reader.skip_until(b'\n')?;
            }
        }
        let modified = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        Ok(Some((header, modified)))
    }

    /// The account a Provider CLI or Direct API conversation lives under, from its own journal's header: a handle saved
    /// without its owner (`ResumeHandle::account_id`) is still opened in that account's home, where its thread is. None
    /// when the journal is not this handle's conversation or names no account.
    pub fn owner_account(&self, handle: &ResumeHandle) -> Option<String> {
        let header = self.header(&handle.journal_id()?).ok()??;
        if header.backend != handle.backend
            || header
                .metadata
                .get("catalogNativeId")
                .is_some_and(|native| *native != handle.native_id)
        {
            return None;
        }
        header
            .metadata
            .get("accountId")
            .filter(|id| !id.is_empty())
            .cloned()
    }

    /// A header records the original model. Resume reads the last concrete answer
    /// from the same owned conversation, even when the catalog is unavailable.
    pub fn resume_model(&self, handle: &ResumeHandle, account: Option<&str>) -> Option<String> {
        if !handle.compatible_with_account(account) {
            return None;
        }
        journal_io(|| self.recent_model(handle, account))
            .ok()
            .flatten()
    }

    /// A verified header with the same handle rewound for replay or a streaming statistics read.
    /// A rename during the read cannot substitute another journal after identity verification.
    pub fn catalog_file(&self, id: &str) -> Result<(JournalHeader, fs::File), AgentError> {
        let _files = JournalFiles::enter(&self.path_for(id)?)?;
        self.verified_catalog_file(id)
    }

    fn verified_catalog_file(&self, id: &str) -> Result<(JournalHeader, fs::File), AgentError> {
        let missing = || AgentError::InvalidSpec {
            message: "Session journal unavailable".into(),
        };
        let mut file = self.open_catalog_file(id)?.ok_or_else(missing)?;
        let header = read_journal_header(&mut file, id)?.ok_or_else(missing)?;
        file.rewind()?;
        Ok((header, file))
    }

    fn catalog_boundary(&self, id: &str) -> Result<(fs::File, JournalStamp), AgentError> {
        let _guard = JournalFiles::enter(&self.path_for(id)?)?;
        let (_, file) = self.verified_catalog_file(id)?;
        let stamp = JournalStamp::of(&file.metadata()?);
        Ok((file, stamp))
    }

    pub fn catalog_history(&self, id: &str) -> Result<JournalSnapshot, AgentError> {
        journal_io(|| {
            let (file, stamp) = self.catalog_boundary(id)?;
            let len = stamp.len;
            Ok(read_journal(
                &self.root,
                id,
                file.take(len),
                Replay::History,
                Indexed::empty(id),
            )?
            .0
            .snapshot)
        })
    }

    pub fn expand_images(&self, row: &mut Value) -> Result<(), AgentError> {
        journal_io(|| images::expand_images(&self.root, row))
    }

    pub fn append_mail(&self, id: &str, mail: &SessionMail) -> Result<SessionMail, AgentError> {
        journal_io(|| {
            self.append_entry(id, &mail.entry()?)?;
            let mut saved = mail.clone();
            images::compact_mail(self.root(), &mut saved)?;
            Ok(saved)
        })
    }

    pub fn expand_mail(&self, mail: &mut SessionMail) -> Result<(), AgentError> {
        journal_io(|| {
            reports::body(&self.root, mail)?;
            images::restore_mail(&self.root, mail)
        })
    }

    pub fn catalog_mail(&self, id: &str) -> Result<JournalMail, AgentError> {
        let index = self.catalog_state(id)?;
        let state = &index.snapshot;
        let mut mail = state.mail.clone();
        journal_io(|| {
            for item in mail.values_mut() {
                reports::body(self.root(), item)?;
            }
            Ok::<_, AgentError>(())
        })?;
        Ok(JournalMail {
            context_reading: state.context_reading(),
            mail,
            mail_positions: state.mail_positions.clone(),
            usage_records: {
                let mut records = state.usage_records.clone();
                if let Some(backend) = state.backend {
                    records.extend(
                        index
                            .progress
                            .billing
                            .clone()
                            .drain(backend)
                            .map(|(_, usage)| usage),
                    );
                }
                records
            },
        })
    }

    /// Persist a displayed title on its own journal under the same lock as appends.
    pub fn set_catalog_title(
        &self,
        id: &str,
        backend: BackendId,
        title: &str,
    ) -> Result<(), AgentError> {
        if !usable_session_title(title) {
            return Err(AgentError::InvalidSpec {
                message: "Invalid session title".into(),
            });
        }
        self.edit_catalog_header(id, backend, |header| {
            if header
                .metadata
                .get("sessionTitle")
                .is_some_and(|old| old == title)
            {
                return Ok(false);
            }
            header.metadata.insert("sessionTitle".into(), title.into());
            Ok(true)
        })
        .map(|_| ())
    }

    /// A stopped bot chat keeps its native id and account. Verify its previous cwd again
    /// under the writer lock, and leave every byte after the header intact.
    pub fn move_catalog_cwd(
        &self,
        id: &str,
        backend: BackendId,
        from: &Path,
        to: &Path,
    ) -> Result<(), AgentError> {
        let found = self.edit_catalog_header(id, backend, |header| {
            if header.cwd.as_deref() == Some(to) {
                return Ok(false);
            }
            if header.cwd.as_deref() != Some(from) {
                return Err(AgentError::InvalidSpec {
                    message: "The chat folder changed.".into(),
                });
            }
            header.cwd = Some(to.to_owned());
            Ok(true)
        })?;
        if !found {
            return Err(AgentError::InvalidSpec {
                message: "The chat journal is unavailable.".into(),
            });
        }
        Ok(())
    }

    fn edit_catalog_header(
        &self,
        id: &str,
        backend: BackendId,
        edit: impl FnOnce(&mut JournalHeader) -> Result<bool, AgentError>,
    ) -> Result<bool, AgentError> {
        let path = self.path_for(id)?;
        let mut files = JournalFiles::enter(&path)?;
        files.close(&path)?;
        let Some(file) = self.open_catalog_file(id)? else {
            return Ok(false);
        };
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        (&mut reader)
            .take(MAX_HEADER_LINE_BYTES)
            .read_until(b'\n', &mut line)?;
        let mut header = read_journal_header(line.as_slice(), id)?
            .filter(|h| h.backend == backend)
            .ok_or_else(|| untrusted_journal(&path, "has another owner"))?;
        if !edit(&mut header)? {
            return Ok(true);
        }
        replace_journal(&path, move |writer| {
            serde_json::to_writer(&mut *writer, &JournalEntry::Header(header))
                .map_err(std::io::Error::other)?;
            writer.write_all(b"\n")?;
            std::io::copy(&mut reader, writer)?;
            // Release the checked source handle before the Windows replace.
            drop(reader);
            Ok(())
        })?;
        Ok(true)
    }

    fn open_catalog_file(&self, id: &str) -> Result<Option<fs::File>, AgentError> {
        let path = self.path_for(id)?;
        if !self.trusted_root()? {
            return Ok(None);
        }
        let meta = match regular_journal(&path) {
            Ok(Some(meta)) => meta,
            Ok(None) | Err(AgentError::InvalidSpec { .. }) => return Ok(None),
            Err(error) => return Err(error),
        };
        let parent = self
            .root
            .parent()
            .ok_or_else(|| untrusted_journal(&path, "has no profile"))?;
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let real = parent
            .canonicalize()?
            .join(
                self.root
                    .file_name()
                    .ok_or_else(|| untrusted_journal(&path, "has no root"))?,
            )
            .join(
                path.file_name()
                    .ok_or_else(|| untrusted_journal(&path, "has no file name"))?,
            );
        let Some(file) = crate::hooks::open_session(&real) else {
            return Ok(None);
        };
        same_journal_file(&meta, &file.metadata()?)?;
        Ok(Some(file))
    }

    /// Whether `root` exists as a real directory inside its parent (the profile folder): false when it does not exist
    /// yet; an error when it is a symlink or a Windows junction, is no directory, or resolves anywhere but
    /// `<real parent>/<its name>`, so nothing outside the profile is read or deleted through it.
    fn trusted_root(&self) -> Result<bool, AgentError> {
        let meta = match fs::symlink_metadata(&self.root) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        // `is_symlink` is true for a Windows junction too (a name-surrogate reparse point).
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(untrusted_journal(&self.root, "is not a real directory"));
        }
        let (Some(parent), Some(name)) = (self.root.parent(), self.root.file_name()) else {
            return Err(untrusted_journal(&self.root, "has no profile folder"));
        };
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let real_root = fs::canonicalize(&self.root)?;
        let real_parent = fs::canonicalize(parent)?;
        if real_root != real_parent.join(name) || !real_root.starts_with(&real_parent) {
            return Err(untrusted_journal(&self.root, "escapes its profile folder"));
        }
        Ok(true)
    }

    /// Deletes a journal file from disk, returning `true` if a file was removed. Only a regular file (never a link)
    /// under a trusted root (`trusted_root`) whose first line is this journal's `JournalHeader` is removed: a bot's
    /// or a session's delete never reaches a file outside the profile or another journal. With `backend`, the header
    /// must name that backend too: another provider's journal of the same id is never removed for it.
    pub fn delete(&self, journal_id: &str, backend: Option<BackendId>) -> Result<bool, AgentError> {
        Ok(self
            .delete_with_header(journal_id, backend, JournalDeleteSource::Store)?
            .is_some())
    }

    /// Return the header from the file actually removed, so pending aliases belong to that journal.
    pub fn delete_with_header(
        &self,
        journal_id: &str,
        backend: Option<BackendId>,
        source: JournalDeleteSource,
    ) -> Result<Option<JournalHeader>, AgentError> {
        let path = self.path_for(journal_id)?;
        if !self.trusted_root()? {
            return Ok(None);
        }
        let _blobs = blobs::lock(self, true)?;
        let mut files = JournalFiles::enter(&path)?;
        files.close(&path)?;
        let Some(before) = regular_journal(&path)? else {
            return Ok(None);
        };
        let real_root = fs::canonicalize(&self.root)?;
        if matches!(source, JournalDeleteSource::NativeSession) && real_root != self.root {
            return Err(untrusted_journal(&path, "escapes its verified profile"));
        }
        let real_path = real_root.join(path.file_name().expect("journal filename"));
        let Some(file) = crate::hooks::open_session(&real_path) else {
            if regular_journal(&path)?.is_none() {
                return Ok(None);
            }
            return Err(untrusted_journal(&path, "could not open verified journal"));
        };
        same_journal_file(&before, &file.metadata()?)?;
        // The header names the stem (`direct:<id>` is the same journal as `<id>`).
        let header_limit = match source {
            JournalDeleteSource::NativeSession => 64 * 1024,
            JournalDeleteSource::Store => MAX_HEADER_LINE_BYTES,
        };
        let header =
            match read_header_limited(&file, validate_journal_id(journal_id)?, header_limit)? {
                None => {
                    return Err(untrusted_journal(
                        &path,
                        "does not start with this journal's header",
                    ));
                }
                Some(header) if backend.is_some_and(|backend| backend != header.backend) => {
                    return Err(untrusted_journal(&path, "belongs to another backend"));
                }
                Some(header) => header,
            };
        if matches!(source, JournalDeleteSource::NativeSession)
            && (header.version == 0 || header.created_at_ms > (1 << 53) - 1)
        {
            return Err(untrusted_journal(&path, "has invalid header fields"));
        }
        let released = blobs::references(self, &file)?;
        // Checked again right before the unlink: a root or file swapped for a link meanwhile is refused.
        if !self.trusted_root()? || fs::canonicalize(&self.root)? != real_root {
            return Err(untrusted_journal(&path, "root changed before deletion"));
        }
        let Some(after) = regular_journal(&path)? else {
            return Ok(None);
        };
        same_journal_file(&before, &after)?;
        #[cfg(windows)]
        {
            let reopened = crate::hooks::open_session(&real_path)
                .ok_or_else(|| untrusted_journal(&path, "file changed before deletion"))?;
            if crate::sys::file_identity(&file)? != crate::sys::file_identity(&reopened)? {
                return Err(untrusted_journal(&path, "file changed before deletion"));
            }
        }
        match fs::remove_file(&path) {
            Ok(()) => {
                drop(files);
                drop(file);
                if let Err(error) = released.reclaim(self) {
                    eprintln!("[journal] attachment cleanup incomplete: {}", error.code());
                }
                Ok(Some(header))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(AgentError::from(error)),
        }
    }
}

fn untrusted_journal(path: &Path, why: &str) -> AgentError {
    AgentError::InvalidSpec {
        message: format!("Journal path `{}` {why}", path.display()),
    }
}

/// The journal at `path` without following a link: `None` when it does not exist, an error when it is a link or no
/// regular file.
fn regular_journal(path: &Path) -> Result<Option<fs::Metadata>, AgentError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            Err(untrusted_journal(path, "is not a regular file"))
        }
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The file opened (or found again) is the one checked: a regular file, the same inode on Unix.
fn same_journal_file(checked: &fs::Metadata, now: &fs::Metadata) -> Result<(), AgentError> {
    let same = now.is_file() && {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            checked.dev() == now.dev() && checked.ino() == now.ino()
        }
        #[cfg(not(unix))]
        {
            let _ = checked;
            true
        }
    };
    if same {
        Ok(())
    } else {
        Err(AgentError::InvalidSpec {
            message: "Journal file changed while it was checked".to_owned(),
        })
    }
}

/// The first line of `file` as the `JournalHeader` of `id`; `None` when it is no such header.
fn read_journal_header(file: impl Read, id: &str) -> std::io::Result<Option<JournalHeader>> {
    read_header_limited(file, id, MAX_HEADER_LINE_BYTES)
}

fn read_header_limited(
    file: impl Read,
    id: &str,
    limit: u64,
) -> std::io::Result<Option<JournalHeader>> {
    let mut line = Vec::new();
    BufReader::new(file)
        .take(limit)
        .read_until(b'\n', &mut line)?;
    if line.len() as u64 == limit && line.last() != Some(&b'\n') {
        return Ok(None);
    }
    Ok(match serde_json::from_slice(&line) {
        Ok(JournalEntry::Header(header)) if header.journal_id == id => Some(header),
        _ => None,
    })
}

/// Native session deletes keep the header size and JSON integer bounds of their public interface.
#[derive(Clone, Copy)]
pub enum JournalDeleteSource {
    NativeSession,
    Store,
}

/// The longest header line read back (a header holds a system prompt, never a transcript).
const MAX_HEADER_LINE_BYTES: u64 = 4 * 1024 * 1024;

/// Accumulates `delta` into `total` safely (saturating integer counters, additive optional cost).
pub fn accumulate_usage(total: &mut TokenUsage, delta: &TokenUsage) {
    total.input_tokens = total.input_tokens.saturating_add(delta.input_tokens);
    total.output_tokens = total.output_tokens.saturating_add(delta.output_tokens);
    total.cache_read_tokens = total
        .cache_read_tokens
        .saturating_add(delta.cache_read_tokens);
    total.cache_write_tokens = total
        .cache_write_tokens
        .saturating_add(delta.cache_write_tokens);
    total.reasoning_tokens = total
        .reasoning_tokens
        .saturating_add(delta.reasoning_tokens);
    if let Some(cost) = delta.cost_usd {
        total.cost_usd = Some(total.cost_usd.unwrap_or(0.0) + cost);
    }
    if delta.context_tokens.is_some() {
        total.context_tokens = delta.context_tokens;
    }
    if delta.context_window.is_some() {
        total.context_window = delta.context_window;
    }
}

pub fn now_unix_ms() -> u64 {
    crate::clock::wall_ms()
}

fn has_blobs(entry: &JournalEntry) -> bool {
    match entry {
        JournalEntry::Message { message, .. } => !message.attachments.is_empty(),
        JournalEntry::Metadata { key, .. } => key.starts_with("momo-mail:"),
        _ => false,
    }
}

fn encode_stored(root: &Path, buf: &mut Vec<u8>, entry: &JournalEntry) -> Result<(), AgentError> {
    if has_blobs(entry) {
        let mut stored = entry.clone();
        images::externalize(root, &mut stored)?;
        reports::pack(root, &mut stored)?;
        return encode_jsonl_line(buf, &stored);
    }
    encode_jsonl_line(buf, entry)
}

fn encode_jsonl_line(buf: &mut Vec<u8>, entry: &JournalEntry) -> Result<(), AgentError> {
    serde_json::to_writer(&mut *buf, entry)?;
    buf.push(b'\n');
    Ok(())
}

fn read_last_non_empty_line(
    file: &mut fs::File,
    file_len: u64,
) -> std::io::Result<Option<Vec<u8>>> {
    // Accumulate backwards. Prepending each block recopied a multi-MiB tool result thousands of times.
    let mut buf = [0; 4096];
    let mut end = file_len;
    let mut tail = Vec::new();
    while end > 0 {
        let start = end.saturating_sub(buf.len() as u64);
        let block = &mut buf[..(end - start) as usize];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(block)?;
        end = start;
        let mut bytes = &block[..];
        if tail.is_empty() {
            let Some(last) = bytes.iter().rposition(|b| !b.is_ascii_whitespace()) else {
                continue;
            };
            bytes = &bytes[..=last];
        }
        if let Some(nl) = bytes.iter().rposition(|&b| b == b'\n') {
            tail.extend(bytes[nl + 1..].iter().rev().copied());
            break;
        }
        tail.extend(bytes.iter().rev().copied());
    }
    tail.reverse();
    Ok((!tail.is_empty()).then_some(tail))
}

fn append_bytes_with_rollback(
    path: &Path,
    file: &mut fs::File,
    orig_len: u64,
    payload: &[u8],
    durable: bool,
) -> std::io::Result<()> {
    let before = file.metadata().ok().map(|m| JournalStamp::of(&m));
    file.seek(SeekFrom::End(0))?;
    let write_res = file
        .write_all(payload)
        .and_then(|()| file.flush())
        .and_then(|()| if durable { file.sync_data() } else { Ok(()) });
    if let Err(err) = write_res {
        let _ = file.set_len(orig_len);
        let _ = file.sync_data();
        return Err(err);
    }
    if let (Some(before), Ok(meta)) = (before, file.metadata()) {
        index::appended(path, before, JournalStamp::of(&meta));
    }
    Ok(())
}

fn write_bytes_atomic(dir: &Path, target: &Path, bytes: &[u8]) -> Result<(), AgentError> {
    fs::create_dir_all(dir)?;
    replace_journal(target, |writer| writer.write_all(bytes))
}

fn replace_journal(
    target: &Path,
    write: impl FnOnce(&mut std::io::BufWriter<fs::File>) -> std::io::Result<()>,
) -> Result<(), AgentError> {
    crate::disk::tree::write_durable(target, write).map_err(|error| AgentError::Transport {
        message: error.message,
    })
}

/// All views use the same tail recovery, validation and checkpoint rules.
fn read_journal(
    root: &Path,
    journal_id: &str,
    file: impl Read,
    replay: Replay,
    mut read: Indexed,
) -> Result<(Indexed, Option<u64>), AgentError> {
    let portable = replay == Replay::Portable;
    let replay = if portable { Replay::History } else { replay };
    let mut input = BufReader::with_capacity(64 * 1024, file);
    let snapshot = &mut read.snapshot;
    let mut line = Vec::new();
    let mut line_number = 0;
    let mut valid_end = read.end;
    let mut terminated = true;
    let mut first_bad = None;
    loop {
        line.clear();
        let len = if replay == Replay::History {
            input.read_until(b'\n', &mut line)?
        } else {
            images::read_compact_line(
                root,
                (
                    journal_id,
                    valid_end.saturating_sub(read.progress.header_end),
                ),
                &mut input,
                &mut line,
                replay == Replay::State,
            )?
        };
        if len == 0 {
            break;
        }
        line_number += 1;
        terminated = line.ends_with(b"\n");
        let trimmed = trim_ascii_bytes(&line);
        if trimmed.is_empty() {
            if first_bad.is_none() {
                valid_end += len as u64;
            }
            continue;
        }
        match serde_json::from_slice::<JournalEntry>(trimmed) {
            Ok(entry) => {
                if let Some((bad_line, reason)) = first_bad {
                    return Err(AgentError::Protocol {
                        message: format!(
                            "corrupt interior journal line {bad_line} in `{journal_id}`: invalid JSONL entry: {reason}"
                        ),
                    });
                }
                let mut entry = entry;
                reports::unpack(root, &mut entry, replay == Replay::History)?;
                if valid_end == 0 && matches!(entry, JournalEntry::Header(_)) {
                    read.progress.header_end = len as u64;
                }
                if portable {
                    // A viewer can omit damaged media. A move must refuse it.
                    images::entry_images(root, &mut entry, &mut images::load)?;
                    if matches!(&entry, JournalEntry::Header(_) if line_number != 1) {
                        return Err(untrusted_journal(root, "duplicate journal header"));
                    }
                } else {
                    images::replay(root, &mut entry, replay == Replay::History)?;
                }
                read.progress.observe(valid_end, &entry);
                apply_entry(snapshot, entry, replay, &mut read.progress);
                valid_end += len as u64;
            }
            Err(reason) => {
                first_bad.get_or_insert((line_number, reason));
                snapshot.discarded_lines += 1;
            }
        }
    }
    read.end = valid_end;
    if replay == Replay::State
        && let Some(model) = &read.progress.last_reply
    {
        snapshot.model = Some(model.clone());
    }
    snapshot.recovered_corrupt_tail = first_bad.is_some();
    let repair = (snapshot.recovered_corrupt_tail || !terminated).then_some(valid_end);
    Ok((read, repair))
}

/// Only a repair needs a second copy. Read the verified prefix from the same handle.
fn repair_prefix(mut file: fs::File, end: u64) -> std::io::Result<Vec<u8>> {
    file.rewind()?;
    let mut clean = Vec::new();
    for line in BufReader::new(file.take(end)).split(b'\n') {
        let line = line?;
        let trimmed = trim_ascii_bytes(&line);
        if !trimmed.is_empty() {
            clean.extend_from_slice(trimmed);
            clean.push(b'\n');
        }
    }
    Ok(clean)
}

fn trim_ascii_bytes(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |idx| idx + 1);
    &bytes[start..end]
}

const DISPATCH_TURN: &str = "momo-dispatch:";

/// Bind the lane's existing input checkpoint to the exact prompt sent by agent control.
pub fn dispatch_turn_id(prompt: &str) -> String {
    format!("{DISPATCH_TURN}{}", crate::sha256_hex(prompt.as_bytes()))
}

/// Dispatch ids may carry the lane generation when a prompt was sent more than once.
pub fn dispatch_matches(id: &str, prompt: &str) -> bool {
    if !id.starts_with(DISPATCH_TURN) {
        return false;
    }
    let expected = dispatch_turn_id(prompt);
    id == expected
        || id.rsplit_once(':').is_some_and(|(digest, generation)| {
            digest == expected && generation.parse::<u64>().is_ok()
        })
}

// A marker pasted by the person, or a pending prompt replayed with its original
// words after a restart, must never be enough to retire the conversation.
fn continuation_notice(id: &str, message: &ConversationMessage) -> bool {
    let Some((kind, seq)) = id.split_once(':') else {
        return false;
    };
    if seq.parse::<u64>().is_err()
        || message.role != ConversationRole::User
        || !message.attachments.is_empty()
    {
        return false;
    }
    let text = message.content.as_str();
    match kind {
        "momo-restart-turn" => text.strip_prefix(RESTART_TURN_MARKER) == Some(RESTART_TURN_PROMPT),
        "momo-retry-turn" => text.strip_prefix(RETRY_TURN_MARKER) == Some(RETRY_TURN_PROMPT),
        "momo-quota-turn" => text == QUOTA_TURN_PROMPT,
        _ => false,
    }
}

fn apply_entry(
    snapshot: &mut JournalSnapshot,
    entry: JournalEntry,
    replay: Replay,
    progress: &mut Progress,
) {
    match entry {
        JournalEntry::Header(header) => {
            snapshot.backend = Some(header.backend);
            snapshot.cwd = header.cwd;
            if replay == Replay::State {
                progress.billing.header(header.model.clone());
            }
            snapshot.model = header.model;
            snapshot.system_prompt = header.system_prompt;
            snapshot.created_at_ms = Some(header.created_at_ms);
            for (k, v) in header.metadata {
                snapshot.metadata.insert(k, v);
            }
        }
        JournalEntry::Message {
            seq,
            timestamp_ms,
            mut message,
        } => {
            snapshot.last_seq = snapshot.last_seq.max(seq);
            // Older agy journals can already contain the prompt echo. Clean the
            // in-memory replay for both a resumed tab and an offline transcript.
            if replay != Replay::State
                && snapshot.backend == Some(BackendId::ProviderCli(ProviderCliKind::Antigravity))
                && message.role == ConversationRole::Assistant
                && !message.is_error
            {
                super::backends::antigravity::clean_saved_reply(&mut message.content);
            }
            if message.role == ConversationRole::User && !snapshot.mail.is_empty() {
                for line in message.content.lines() {
                    if let Some(key) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
                        && let Some(mail) = snapshot.mail.get_mut(key)
                        && !mail.wakes_turn()
                    {
                        mail.accepted = true;
                    }
                }
            }
            if replay == Replay::State
                && message.role == ConversationRole::Assistant
                && let (Some(backend), Some(reply)) = (snapshot.backend, message.reply.as_deref())
            {
                progress.billing.reply(backend, timestamp_ms, reply);
            }
            if replay != Replay::State {
                snapshot.messages.push(message);
                snapshot.message_timestamps.push(timestamp_ms);
            }
        }
        JournalEntry::Usage {
            seq,
            usage,
            timestamp_ms,
        } => {
            snapshot.usage_timestamps.push(timestamp_ms);
            snapshot.last_seq = snapshot.last_seq.max(seq);
            accumulate_usage(&mut snapshot.total_usage, &usage);
            // Direct API records a reading only for what a compaction left: every other one is its latest call's.
            if matches!(snapshot.backend, Some(BackendId::DirectApi(_))) {
                let prior = snapshot.context_reading().unwrap_or_default();
                let mut reading = prior;
                reading.observe(&usage);
                if reading != prior
                    && let Ok(value) = serde_json::to_string(&reading)
                {
                    snapshot
                        .metadata
                        .insert(ContextReading::JOURNAL_KEY.into(), value);
                }
            }
            if replay == Replay::State
                && let Some(backend) = snapshot.backend
            {
                progress.billing.push(backend, timestamp_ms, usage);
            } else {
                snapshot.usage_records.push(usage);
            }
        }
        JournalEntry::Metadata {
            seq, key, value, ..
        } => {
            snapshot.last_seq = snapshot.last_seq.max(seq);
            if key == ContextReading::JOURNAL_KEY {
                snapshot.metadata.remove(CODEX_DELIVERY);
            }
            let unanswered = key == SessionMail::UNANSWERED;
            if unanswered || key == "momo-folded-mail" {
                if let Ok(keys) = serde_json::from_str::<Vec<String>>(&value) {
                    for key in keys {
                        if let Some(mail) = snapshot.mail.get_mut(&key) {
                            if unanswered {
                                mail.defer();
                            } else {
                                mail.folded = true;
                            }
                        }
                    }
                }
            } else if key.starts_with("momo-mail:")
                && let Ok(mut mail) = serde_json::from_str::<SessionMail>(&value)
                && mail.key == key
            {
                mail.folded |= snapshot.mail.get(&key).is_some_and(|prior| prior.folded);
                mail.accepted |= snapshot.mail.get(&key).is_some_and(|prior| prior.accepted)
                    || snapshot
                        .open_turn
                        .as_ref()
                        .and_then(|open| open.turn_id.as_ref())
                        == Some(&key);
                snapshot
                    .mail_positions
                    .entry(key.clone())
                    .or_insert(progress.messages);
                snapshot.mail.insert(key, mail);
            } else {
                snapshot.metadata.insert(key, value);
            }
        }
        JournalEntry::Checkpoint {
            seq,
            turn,
            message_count,
            ..
        } => {
            if replay == Replay::State
                && let Some(backend) = snapshot.backend
                && matches!(
                    turn,
                    Some(TurnCheckpoint::InputAccepted { .. } | TurnCheckpoint::Finished { .. })
                )
            {
                snapshot
                    .usage_records
                    .extend(progress.billing.drain(backend).map(|(_, usage)| usage));
            }
            snapshot.last_seq = snapshot.last_seq.max(seq);
            match turn {
                None => {}
                Some(TurnCheckpoint::InputAccepted {
                    message_index,
                    turn_id,
                    turn_gen,
                }) => {
                    if replay == Replay::History
                        && message_count == snapshot.messages.len()
                        && message_index.checked_add(1) == Some(message_count)
                        && let Some(id) = turn_id.as_deref()
                    {
                        let input = &snapshot.messages[message_index];
                        if continuation_notice(id, input) {
                            snapshot.continuation_inputs.push(message_index);
                        } else if id.starts_with(DISPATCH_TURN)
                            && input.role == ConversationRole::User
                            && input.attachments.is_empty()
                        {
                            snapshot
                                .dispatch_inputs
                                .insert(message_index, id.to_owned());
                        } else if input.role == ConversationRole::User
                            && input.attachments.is_empty()
                            && snapshot
                                .mail
                                .get(id)
                                .is_some_and(|mail| mail.wakes_turn() && !mail.accepted)
                        {
                            snapshot.mail_inputs.insert(message_index, id.to_owned());
                        }
                    }
                    if let Some(mail) = turn_id.as_ref().and_then(|id| snapshot.mail.get_mut(id)) {
                        mail.accepted = true;
                    }
                    snapshot.metadata.remove(CODEX_DELIVERY);
                    snapshot.open_turn = Some(OpenTurnCheckpoint {
                        turn_id,
                        turn_gen,
                        message_index,
                        tools: Vec::new(),
                    });
                }
                Some(TurnCheckpoint::Finished { outcome, .. }) => {
                    snapshot.metadata.remove(CODEX_DELIVERY);
                    snapshot.open_turn = None;
                    snapshot.last_turn_outcome = Some(outcome);
                }
                // A tool record outside an open turn (its input record was lost with a rewrite) has no turn to join.
                Some(tool) => {
                    if let Some(open) = snapshot.open_turn.as_mut() {
                        open.apply(tool);
                    }
                }
            }
        }
    }
}

/// Converts persisted [`ConversationMessage`] records with their epoch-ms timestamps into stock OMP transcript JSON.
pub fn conversation_messages_to_omp_transcript_with_timestamps(
    history: Vec<ConversationMessage>,
    timestamps: &[u64],
) -> Vec<Value> {
    history
        .into_iter()
        .enumerate()
        .map(|(idx, msg)| {
            let mut val = match msg.role {
                ConversationRole::User => {
                    let dispatched = msg.attachments.is_empty()
                        && msg
                            .dispatch_id
                            .as_deref()
                            .is_some_and(|id| dispatch_matches(id, &msg.content));
                    let mut blocks = Vec::new();
                    if !msg.content.is_empty() {
                        blocks.push(transcript_text(msg.content));
                    }
                    blocks.extend(
                        msg.attachments
                            .into_iter()
                            .filter_map(super::attachments::transcript_image),
                    );
                    let mut user = json!({ "role": "user", "content": "" });
                    if dispatched {
                        user["attribution"] = json!("agent");
                    }
                    if !blocks.is_empty() {
                        user["content"] = Value::Array(blocks);
                    }
                    user
                }
                // Local notices and provider failures belong in the error field, never in handoff text.
                ConversationRole::Assistant if msg.is_error && msg.tool_calls.is_empty() => json!({
                    "role": "assistant",
                    "content": [],
                    "stopReason": "error",
                    "errorMessage": msg.content,
                }),
                ConversationRole::Assistant => {
                    let mut content = Vec::new();
                    if !msg.content.is_empty() {
                        content.push(transcript_text(msg.content));
                    }
                    for tc in msg.tool_calls {
                        let mut call = json!({"type":"toolCall", "id":tc.call_id, "name":tc.name});
                        call["arguments"] = tc.arguments;
                        content.push(call);
                    }
                    let mut assistant = json!({"role":"assistant"});
                    assistant["content"] = Value::Array(content);
                    assistant
                }
                ConversationRole::Tool => {
                    let mut tool = json!({
                        "role": "toolResult",
                        "toolCallId": msg.tool_call_id.unwrap_or_default(),
                        "toolName": msg.tool_name.unwrap_or_else(|| "tool".to_owned()),
                        "isError": msg.is_error,
                    });
                    tool["content"] = Value::Array(vec![transcript_text(msg.content)]);
                    tool
                }
            };
            if msg.role == ConversationRole::Assistant
                && let Some(mut reply) = msg.reply
            {
                if let Some(model) = reply.model.as_deref().and_then(concrete_model) {
                    val["model"] = Value::String(model.to_owned());
                }
                if let Some(level) = reply.thinking_level {
                    val["thinkingLevel"] = Value::String(level);
                }
                reply.usage.remove("recorded");
                if !reply.usage.is_empty() {
                    val["usage"] = Value::Object(reply.usage);
                }
            }
            if let Some(&ts) = timestamps.get(idx)
                && ts > 0
                && let Some(obj) = val.as_object_mut()
            {
                obj.insert("timestamp".to_owned(), Value::from(ts));
            }
            val
        })
        .collect()
}

fn transcript_text(text: String) -> Value {
    let mut block = json!({"type":"text"});
    block["text"] = Value::String(text);
    block
}

/// Maps a CLI backend + native session/thread ID into a deterministic, collision-free,
/// filesystem-safe journal identifier.
pub fn cli_journal_id(backend: BackendId, native_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(backend.to_string().as_bytes());
    hasher.update(b":");
    hasher.update(native_id.trim().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    let prefix = sanitize_journal_id(&backend.to_string());
    format!("cli-{prefix}-{hex}")
}

/// Prefix of the conversation id Momo names a Provider CLI tab's conversation with before the CLI reports its own: it
/// names the tab's journal so the first message is on disk before the CLI may run, and it is never passed to the CLI
/// as `--resume`.
pub const PENDING_NATIVE_PREFIX: &str = "momo-pending-";

/// Whether `native_id` is a conversation id Momo named ([`new_pending_handle`]), not one the CLI reported.
pub fn is_pending_native_id(native_id: &str) -> bool {
    native_id.starts_with(PENDING_NATIVE_PREFIX)
}

/// A conversation id for a `backend` tab whose CLI has named none yet.
pub fn new_pending_handle(backend: BackendId) -> Result<ResumeHandle, AgentError> {
    let mut bytes = [0u8; 16];
    crate::sys::random(&mut bytes).map_err(|error| AgentError::SpawnFailed {
        message: format!("could not name the conversation: {error}"),
    })?;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(ResumeHandle::new(
        backend,
        format!("{PENDING_NATIVE_PREFIX}{hex}"),
    ))
}

#[derive(Debug, Clone)]
struct PendingCliToolCall {
    call_id: String,
    name: String,
    initial_args: Value,
    raw_args: String,
}

impl PendingCliToolCall {
    fn finalized_arguments(&self) -> Value {
        if !self.raw_args.trim().is_empty() {
            serde_json::from_str::<Value>(&self.raw_args)
                .unwrap_or_else(|_| json!({ "_raw": self.raw_args }))
        } else {
            self.initial_args.clone()
        }
    }
}

/// One step of the running turn, in the order the CLI reported it: an assistant message (its text and the tool calls
/// that followed it), a tool result, or an instruction accepted while the turn was running.
#[derive(Debug, Clone)]
enum PendingCliItem {
    Assistant {
        text: String,
        calls: Vec<PendingCliToolCall>,
        reply: ReplyMeta,
    },
    Message(ConversationMessage),
}

/// Journal header key: the message index from which the provider's current conversation holds the attachments
/// (decimal; absent is 0). Earlier messages reached it as text only ([`CliTranscriptJournal::continue_as`]).
const PROVIDER_MEDIA_FROM_KEY: &str = "providerMediaFrom";

/// Journal entry key: `"1"` while the provider's conversation has not taken the earlier messages a new conversation
/// that continues this one is sent first ([`CliTranscriptJournal::continue_as`]), any other value once it has
/// ([`CliTranscriptJournal::handoff_delivered`]). The latest entry holds.
const PROVIDER_HANDOFF_KEY: &str = "providerHandoffPending";

/// Journal header key: the message the provider's current conversation began with (decimal; absent is 0): earlier ones
/// reached it only as what [`CliTranscriptJournal::continue_as`] carried over.
const PROVIDER_FROM_KEY: &str = "providerFrom";

/// Journal entry key: what the person asked the next conversation to keep ([`CliTranscriptJournal::request_handoff`]);
/// empty once it was delivered. The latest entry holds.
const PROVIDER_FOCUS_KEY: &str = "providerHandoffFocus";

/// Registration must never wait for a disk operation. The producer owns the
/// queue until its turn is durable. Readers in any store can find it by path.
type Queue = Mutex<CliQueue>;
static CLI_QUEUES: Mutex<BTreeMap<PathBuf, std::sync::Weak<Queue>>> = Mutex::new(BTreeMap::new());

#[derive(Default)]
struct CliQueue {
    entries: Vec<JournalEntry>,
    scheduled: bool,
    error: Option<AgentError>,
}

impl CliQueue {
    fn register(path: &Path) -> Arc<Queue> {
        let key = journal_key(path);
        let mut queues = CLI_QUEUES.relock();
        if let Some(queue) = queues.get(key.as_ref()).and_then(std::sync::Weak::upgrade) {
            return queue;
        }
        queues.retain(|_, queue| queue.strong_count() > 0);
        let queue = Arc::new(Mutex::default());
        queues.insert(key.into_owned(), Arc::downgrade(&queue));
        queue
    }

    fn run(path: PathBuf, queue: Arc<Queue>) {
        loop {
            let mut files = journal_lock_for(&path).relock();
            if !queue.relock().scheduled {
                return;
            }
            let result = files.drain(&path, &queue);
            let mut pending = queue.relock();
            if result.is_err() || pending.entries.is_empty() {
                pending.scheduled = false;
                pending.error = result.err();
                return;
            }
        }
    }
}

#[derive(Default)]
struct CliWrites {
    writer: JournalWriter,
    queue: Option<Arc<Queue>>,
}

impl CliWrites {
    const MAX_PENDING: usize = 128;

    fn sync(&mut self) -> Result<(), AgentError> {
        self.writer.sync()?;
        self.queue = None;
        Ok(())
    }

    fn append(
        &mut self,
        store: &JournalStore,
        id: &str,
        entries: Vec<JournalEntry>,
        durable: bool,
    ) -> Result<(), AgentError> {
        if !durable
            && !entries.iter().any(has_blobs)
            && tokio::runtime::Handle::try_current().is_ok()
        {
            let path = store.path_for(id)?;
            let queue = self.queue.get_or_insert_with(|| CliQueue::register(&path));
            let mut pending = queue.relock();
            if let Some(error) = pending.error.take() {
                return Err(error);
            }
            if pending.entries.len().saturating_add(entries.len()) <= Self::MAX_PENDING {
                // Only the most recent reading between lifecycle records is meaningful.
                let reading = |entry: &JournalEntry| matches!(entry, JournalEntry::Metadata { key, .. } if key == ContextReading::JOURNAL_KEY);
                if entries.first().is_some_and(reading)
                    && pending.entries.last().is_some_and(reading)
                {
                    pending.entries.pop();
                }
                pending.entries.extend(entries);
                self.writer.open = Some(path.clone());
                if !pending.scheduled {
                    pending.scheduled = true;
                    drop(pending);
                    let queue = Arc::clone(queue);
                    tokio::task::spawn_blocking(move || CliQueue::run(path, queue));
                }
                return Ok(());
            }
        }
        // The same barrier covers backpressure, handoff and a durable turn end.
        journal_io(|| self.writer.append(store, id, &entries, durable))?;
        if durable {
            self.queue = None;
        }
        Ok(())
    }
}

/// Shared transcript recorder and [`JournalStore`] persister for Provider CLI adapters
/// (`ClaudeCliAdapter`, `CodexCliAdapter`, `AntigravityCliAdapter`) so restored CLI sessions
/// hydrate their prior user/assistant/tool history through `session_messages` and
/// `get_transcript_page`.
///
/// Besides the conversation it writes each turn's lifecycle records ([`TurnCheckpoint`]): the input accepted, every
/// tool call as it starts running, every confirmed result, the end. A turn's streamed text and its assistant messages
/// are committed only at its end (never a write per delta), in the order the turn said them (text, calls, results,
/// more text), so a reopened tab shows the steps as the live transcript did. After a crash mid-turn the lifecycle
/// records are what [`JournalStore::close_interrupted_turn`] rebuilds the turn's tool calls from when the session
/// opens again.
///
/// An in-place instruction ([`Self::record_steer`]) keeps the same generation. A new turn ([`Self::record_user`])
/// closes the running turn (aborted) before it opens the new one, and anything the replaced turn's generation reports
/// afterwards ([`Self::observe_event`]'s `turn_gen`) is dropped, never written into the new turn.
pub struct CliTranscriptJournal {
    // Last completed Codex turn and its standing sections, both hashed.
    codex_delivery: Option<(String, String)>,
    logical_chat: Option<String>,
    account_id: Option<String>,
    backend: BackendId,
    cwd: PathBuf,
    model: Option<String>,
    store: Option<Arc<JournalStore>>,
    journal_id: Option<String>,
    writes: CliWrites,
    /// The conversation id `journal_id` is named after.
    native_id: Option<String>,
    /// The journals of conversation ids the conversation moved off: a Momo-named one ([`is_pending_native_id`]) the
    /// CLI's own id replaced, or one the CLI continues in a new conversation ([`Self::continue_as`]). Each is deleted
    /// once the turn that moved the conversation off it has ended (the tab's saved handle names the new id by then).
    retired_native_ids: Vec<String>,
    /// The first message whose attachments the provider's conversation holds: 0, or where the conversation it
    /// continues in began ([`Self::continue_as`]; earlier ones reached it as text only). Kept in the journal header
    /// ([`PROVIDER_MEDIA_FROM_KEY`]).
    media_from: usize,
    /// The provider's conversation continues this one ([`Self::continue_as`]) and has not answered the message that
    /// gave it the earlier messages: the next turn gives them to a new conversation again
    /// ([`PROVIDER_HANDOFF_KEY`]).
    handoff_pending: bool,
    /// [`Self::handoff_pending`] changed since the journal last recorded it.
    handoff_dirty: bool,
    /// What the person asked the pending handoff to keep ([`Self::request_handoff`], [`PROVIDER_FOCUS_KEY`]).
    handoff_focus: Option<String>,
    /// The message the provider's conversation began with ([`PROVIDER_FROM_KEY`]).
    provider_from: usize,
    /// The open turn's input message (the latest [`Self::record_user`]).
    turn_input: Option<usize>,
    next_seq: u64,
    persisted_count: usize,
    context_reading: ContextReading,
    context_dirty: bool,
    // Keep the original times when a pending or continued journal moves to its new id.
    calls: Vec<(u64, TokenUsage)>,
    persisted_calls: usize,
    usage_baseline: Option<TokenUsage>,
    baseline_dirty: bool,
    history: Vec<ConversationMessage>,
    message_timestamps: Vec<u64>,
    pending: Vec<PendingCliItem>,
    next_reply: ReplyMeta,
    tool_names: HashMap<String, String>,
    /// The open turn's lifecycle records so far: a journal the session moves to mid-turn gets them again.
    turn_log: Vec<TurnCheckpoint>,
    /// Lifecycle records not written yet (no journal id yet, or a failed write), oldest first: each goes after the
    /// messages recorded before it.
    pending_checkpoints: Vec<TurnCheckpoint>,
    /// A turn's input was accepted and its end not recorded.
    turn_open: bool,
    /// The lane's generation of the latest input: events tagged with another are a replaced turn's.
    turn_gen: Option<u64>,
    /// A turn that only compacts runs ([`Self::begin_compaction`]).
    compaction: bool,
    /// The CLI compacts now, by itself or as asked: the call that writes the summary is billed, but is no reply's.
    compacting: bool,
}

impl CliTranscriptJournal {
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(
        backend: BackendId,
        cwd: PathBuf,
        model: Option<String>,
        store: Option<Arc<JournalStore>>,
        initial_native_id: Option<&str>,
    ) -> Self {
        Self::open(backend, cwd, model, store, initial_native_id).expect("test journal opens")
    }

    pub(crate) fn open(
        backend: BackendId,
        cwd: PathBuf,
        model: Option<String>,
        store: Option<Arc<JournalStore>>,
        initial_native_id: Option<&str>,
    ) -> Result<Self, AgentError> {
        let mut journal = Self {
            codex_delivery: None,
            logical_chat: None,
            account_id: None,
            backend,
            cwd,
            model: model.as_deref().and_then(concrete_model).map(str::to_owned),
            store,
            journal_id: None,
            writes: CliWrites::default(),
            native_id: None,
            retired_native_ids: Vec::new(),
            media_from: 0,
            handoff_pending: false,
            handoff_dirty: false,
            handoff_focus: None,
            provider_from: 0,
            turn_input: None,
            next_seq: 1,
            persisted_count: 0,
            context_reading: ContextReading::default(),
            context_dirty: false,
            calls: Vec::new(),
            persisted_calls: 0,
            usage_baseline: None,
            baseline_dirty: false,
            history: Vec::new(),
            message_timestamps: Vec::new(),
            pending: Vec::new(),
            next_reply: ReplyMeta::default(),
            tool_names: HashMap::new(),
            turn_log: Vec::new(),
            pending_checkpoints: Vec::new(),
            turn_open: false,
            turn_gen: None,
            compaction: false,
            compacting: false,
        };
        if let Some(native_id) = initial_native_id.map(str::trim).filter(|id| !id.is_empty()) {
            let jid = cli_journal_id(backend, native_id);
            if let Some(store) = &journal.store
                && store.trusted_root()?
                && regular_journal(&store.path_for(&jid)?)?.is_some()
            {
                // Only a missing file is a fresh session. A failed replay must never
                // start writing again at sequence one in an existing conversation.
                let header = store.header(&jid)?.ok_or_else(|| AgentError::Protocol {
                    message: "Missing or invalid CLI journal header".into(),
                })?;
                if header.backend != backend {
                    return Err(AgentError::InvalidResumeHandle {
                        expected: backend,
                        found: header.backend,
                    });
                }
                let (mut snapshot, revision) = store.repaired(&jid, Replay::Compact)?;
                // A turn a crash left open is closed here, once: its started calls show as interrupted, never run
                // again. A failed write leaves the rest to the next open (`close_interrupted_turn` is idempotent).
                if let Some(open) = snapshot.open_turn.clone() {
                    let _ = store.close_current(&mut snapshot, open, Replay::Compact, revision);
                }
                if journal.model.is_none() {
                    journal.model = snapshot.last_model().map(str::to_owned);
                }
                if !snapshot.recovered_corrupt_tail
                    && snapshot.discarded_lines == 0
                    && snapshot.open_turn.is_none()
                    && snapshot.last_turn_outcome == Some(TurnCheckpointOutcome::Completed)
                {
                    journal.codex_delivery = snapshot
                        .metadata
                        .get(CODEX_DELIVERY)
                        .and_then(|value| serde_json::from_str(value).ok());
                }
                journal.logical_chat = snapshot.metadata.get(ownership::LOGICAL_CHAT).cloned();
                journal.context_reading = snapshot.context_reading().unwrap_or_default();
                journal.media_from = snapshot
                    .metadata
                    .get(PROVIDER_MEDIA_FROM_KEY)
                    .and_then(|at| at.parse::<usize>().ok())
                    .unwrap_or(0)
                    .min(snapshot.messages.len());
                journal.provider_from = snapshot
                    .metadata
                    .get(PROVIDER_FROM_KEY)
                    .and_then(|at| at.parse::<usize>().ok())
                    .unwrap_or(0)
                    .min(snapshot.messages.len());
                journal.handoff_pending = snapshot
                    .metadata
                    .get(PROVIDER_HANDOFF_KEY)
                    .map(String::as_str)
                    == Some("1");
                journal.handoff_focus = snapshot
                    .metadata
                    .get(PROVIDER_FOCUS_KEY)
                    .filter(|focus| journal.handoff_pending && !focus.is_empty())
                    .cloned();
                journal.usage_baseline = snapshot
                    .metadata
                    .get(Self::USAGE_BASELINE)
                    .and_then(|value| serde_json::from_str(value).ok())
                    .or_else(|| {
                        // Before per-call records, Claude's last saved reply held the cumulative cost.
                        if backend != BackendId::ProviderCli(ProviderCliKind::ClaudeCode)
                            || !snapshot.usage_records.is_empty()
                        {
                            return None;
                        }
                        let cost = snapshot.messages.iter().rev().find_map(|message| {
                            let fields = &message.reply.as_ref()?.usage;
                            if fields.contains_key("recorded") {
                                return None;
                            }
                            fields.get("cost")?.get("total")?.as_f64()
                        })?;
                        Some(TokenUsage {
                            cost_usd: Some(cost),
                            ..Default::default()
                        })
                    });
                journal.calls = snapshot
                    .usage_timestamps
                    .into_iter()
                    .zip(snapshot.usage_records)
                    .collect();
                journal.persisted_calls = journal.calls.len();
                journal.history = snapshot.messages;
                journal.message_timestamps = snapshot.message_timestamps;
                journal.persisted_count = journal.history.len();
                journal.next_seq = snapshot.last_seq.saturating_add(1);
            }
            journal.journal_id = Some(jid);
            journal.native_id = Some(native_id.to_owned());
        }
        Ok(journal)
    }

    const USAGE_BASELINE: &str = "momo-usage-baseline";

    pub(super) fn usage_baseline(&self) -> Option<(&str, &TokenUsage)> {
        Some((self.native_id.as_deref()?, self.usage_baseline.as_ref()?))
    }

    /// The following usage event flushes the counter alongside the call it accounts for.
    pub(super) fn set_usage_baseline(
        &mut self,
        native_id: &str,
        total: TokenUsage,
        turn_gen: Option<u64>,
    ) {
        if !self.is_stale(turn_gen)
            && self.native_id.as_deref() == Some(native_id)
            && self.usage_baseline.as_ref() != Some(&total)
        {
            self.usage_baseline = Some(total);
            self.baseline_dirty = true;
        }
    }

    fn codex_turn(&self, turn_id: &str) -> Option<String> {
        let native = self.native_id.as_deref()?;
        if self.backend != BackendId::ProviderCli(ProviderCliKind::Codex)
            || is_pending_native_id(native)
            || turn_id.is_empty()
        {
            return None;
        }
        Some(crate::sha256_hex(
            &serde_json::to_vec(&(&self.account_id, native, turn_id)).ok()?,
        ))
    }

    pub(super) fn confirm_codex_delivery(
        &mut self,
        turn_id: &str,
        digest: impl FnOnce() -> Option<String>,
    ) {
        if self.turn_open && self.store.is_some() {
            self.codex_delivery = self
                .codex_turn(turn_id)
                .and_then(|id| Some((id, digest()?)));
        }
    }

    pub(super) fn codex_instructions(&self, turn_id: &str) -> Option<String> {
        let (id, digest) = self.codex_delivery.as_ref()?;
        (id == &self.codex_turn(turn_id)?).then(|| digest.clone())
    }

    /// The explicit selection or, on resume without one, the last model in this conversation.
    pub(super) fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// A switched CLI receives the prior turns with its first prompt. Save the same
    /// conversation locally before publishing the new handle, including a pending id.
    /// A restored journal already owns its history and must never be seeded twice.
    pub(super) fn with_handoff(
        mut self,
        prior: &[super::types::HistoryMessage],
    ) -> Result<Self, AgentError> {
        self.seed_handoff(prior)?;
        Ok(self)
    }

    pub(super) fn seed_handoff(
        &mut self,
        prior: &[super::types::HistoryMessage],
    ) -> Result<(), AgentError> {
        if !prior.is_empty()
            && self.history.is_empty()
            && self.native_id.as_deref().is_some_and(is_pending_native_id)
        {
            self.history
                .extend(prior.iter().filter_map(ConversationMessage::from_handoff));
            self.message_timestamps
                .resize(self.history.len(), now_unix_ms());
            self.flush_to_disk()?;
        }
        Ok(())
    }

    pub fn bind_native_id(&mut self, native_id: &str) -> Result<(), AgentError> {
        self.move_to(native_id, false)
    }

    /// The CLI goes on with this conversation in a new one of its own, `native_id`, that got the earlier messages as
    /// text: the journal moves there whole (its mail and title too) and the old id's goes once this turn has ended, as
    /// for a Momo-named id the CLI names. The new conversation holds the media of message `media_from` on, and has the
    /// earlier messages only once it answered the message that carries them ([`Self::handoff_delivered`]).
    pub fn continue_as(&mut self, native_id: &str, media_from: usize) -> Result<(), AgentError> {
        self.media_from = media_from.min(self.history.len());
        self.provider_from = self.turn_input();
        self.handoff_pending = true;
        self.move_to(native_id, true)
    }

    /// The next message goes to a new conversation with the earlier ones ([`Self::continue_as`]), as the person asked,
    /// keeping `focus` above all (empty: nothing in particular). Kept on disk, so a restart before it changes nothing.
    pub fn request_handoff(&mut self, focus: &str) -> Result<(), AgentError> {
        let before = (
            self.handoff_pending,
            self.handoff_focus.clone(),
            self.handoff_dirty,
        );
        self.handoff_pending = true;
        self.handoff_focus = Some(focus.trim().to_owned()).filter(|focus| !focus.is_empty());
        self.handoff_dirty = true;
        let written = self.flush_to_disk();
        if written.is_err() {
            (self.handoff_pending, self.handoff_focus, self.handoff_dirty) = before;
        }
        written
    }

    /// What the person asked the pending handoff to keep.
    pub fn handoff_focus(&self) -> Option<&str> {
        self.handoff_focus.as_deref()
    }

    /// The messages the provider's own conversation holds in full, as far as this journal knows them.
    pub fn provider_messages(&self) -> &[ConversationMessage] {
        &self.history[self.provider_from.min(self.history.len())..]
    }

    /// The latest measured occupancy, and the model whose call it measured.
    pub fn context_reading(&self) -> (ContextReading, Option<&str>) {
        let model = self
            .history
            .iter()
            .rev()
            .filter(|message| message.role == ConversationRole::Assistant)
            .find_map(|message| message.reply.as_ref()?.model.as_deref());
        (self.context_reading, model)
    }

    /// The provider's conversation continues this one and has not taken the earlier messages yet
    /// ([`Self::continue_as`]): the next message goes to a new conversation with them again.
    pub fn handoff_pending(&self) -> bool {
        self.handoff_pending
    }

    /// The provider's conversation answered the message that gave it the earlier messages.
    pub fn handoff_delivered(&mut self) -> Result<(), AgentError> {
        if !self.handoff_pending {
            return Ok(());
        }
        self.handoff_pending = false;
        self.handoff_focus = None;
        self.handoff_dirty = true;
        self.flush_to_disk()
    }

    fn move_to(&mut self, native_id: &str, continues: bool) -> Result<(), AgentError> {
        let trimmed = native_id.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let jid = cli_journal_id(self.backend, trimmed);
        let mut mail = None;
        if self.journal_id.as_deref() != Some(jid.as_str()) {
            journal_io(|| self.writes.sync())?;
            // A Momo-named conversation the CLI just named, or one it continues in a new conversation: its journal
            // goes once this turn has ended.
            if self
                .native_id
                .as_deref()
                .is_some_and(|old| continues || is_pending_native_id(old))
                && !is_pending_native_id(trimmed)
            {
                if let (Some(store), Some(old)) = (&self.store, &self.journal_id)
                    && store.exists(old)?
                {
                    mail = Some(store.catalog_mail(old)?);
                }
                self.retired_native_ids.extend(self.native_id.take());
            }
            self.codex_delivery = None;
            self.journal_id = Some(jid);
            self.native_id = Some(trimmed.to_owned());
            self.persisted_count = 0;
            self.persisted_calls = 0;
            self.usage_baseline = None;
            self.baseline_dirty = false;
            self.context_dirty = self.context_reading != ContextReading::default();
            self.handoff_dirty = self.handoff_pending;
            // The new journal gets the whole conversation and, mid-turn, the open turn's records so far.
            self.pending_checkpoints.clone_from(&self.turn_log);
        }
        self.flush_with_mail(mail)
    }

    /// Snapshot the request before the CLI can answer without naming a model.
    pub fn record_input(&mut self, input: &TurnInput) -> Result<(), AgentError> {
        self.record_user(
            &input.prompt,
            &input.attachments,
            input.turn_id.as_deref(),
            input.turn_gen,
        )?;
        self.next_reply.model = input
            .model_override
            .as_deref()
            .and_then(concrete_model)
            .or(self.model.as_deref())
            .map(str::to_owned);
        self.next_reply.thinking_level.clone_from(&input.effort);
        Ok(())
    }

    /// A turn that only has the CLI compact (`turn_gen`: the lane's id of it) says nothing in the conversation: no
    /// message, no steps, no turn a restart would take up again. What it spent and how full it left the context count.
    pub fn begin_compaction(&mut self, turn_gen: Option<u64>) -> Result<(), AgentError> {
        self.commit_pending_items();
        self.finish_turn(TurnCheckpointOutcome::Aborted);
        self.codex_delivery = None;
        self.turn_gen = turn_gen;
        self.next_reply = ReplyMeta::default();
        self.turn_input = None;
        self.compaction = true;
        self.flush_to_disk()
    }

    /// Records the person's message as the input of a new turn (`turn_id`, `turn_gen`: the lane's ids of it). A turn
    /// still open is the one this message replaces: it ends first (aborted, with what it said so far), so the new
    /// turn has its own input record and the old one's late end never closes it.
    pub fn record_user(
        &mut self,
        text: &str,
        attachments: &[TurnAttachment],
        turn_id: Option<&str>,
        turn_gen: Option<u64>,
    ) -> Result<(), AgentError> {
        self.commit_pending_items();
        self.finish_turn(TurnCheckpointOutcome::Aborted);
        self.codex_delivery = None;
        self.turn_gen = turn_gen;
        self.compaction = false;
        self.next_reply = ReplyMeta::default();
        let index = self.history.len();
        self.turn_input = Some(index);
        self.history.push(ConversationMessage::user_input(
            text.to_owned(),
            attachments.to_vec(),
            turn_id,
        ));
        self.message_timestamps.push(now_unix_ms());
        self.checkpoint(TurnCheckpoint::InputAccepted {
            message_index: index,
            turn_id: turn_id.map(str::to_owned),
            turn_gen,
        });
        self.turn_open = true;
        if let Err(err) = self.flush_to_disk() {
            // The turn never starts: its input record goes, and the message too unless it is already on disk. What
            // the replaced turn left stays queued for the next write.
            self.turn_open = false;
            self.turn_input = None;
            self.turn_log.clear();
            if matches!(
                self.pending_checkpoints.last(),
                Some(TurnCheckpoint::InputAccepted { message_index, .. }) if *message_index == index
            ) {
                self.pending_checkpoints.pop();
            }
            if self.persisted_count <= index {
                self.history.truncate(index);
                self.message_timestamps.truncate(index);
            }
            return Err(err);
        }
        Ok(())
    }

    /// The CLI took another instruction for this turn. Keep open calls and their argument buffers intact.
    pub fn record_steer(&mut self, input: &TurnInput) -> Result<(), AgentError> {
        if self.is_stale(input.turn_gen) {
            return Ok(());
        }
        let message = ConversationMessage::user_input(
            input.prompt.clone(),
            input.attachments.clone(),
            input.steer_dispatch.as_deref(),
        );
        if self.turn_open {
            self.pending.push(PendingCliItem::Message(message));
            Ok(())
        } else {
            // The acknowledgement can cross the final event on the way back from the CLI.
            self.history.push(message);
            self.message_timestamps.push(now_unix_ms());
            self.flush_to_disk()
        }
    }

    /// Deletes the journal of `native_id` (an id this transcript no longer uses).
    pub fn forget_native_id(&self, native_id: &str) -> Result<(), AgentError> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        store.delete(&cli_journal_id(self.backend, native_id), Some(self.backend))?;
        Ok(())
    }

    /// Keep a provider rejection as its own step after any successful calls.
    /// TurnFinished commits it together with the actual turn outcome.
    pub(super) fn record_provider_error(&mut self, detail: &str, turn_gen: Option<u64>) {
        if self.is_stale(turn_gen) || !self.turn_open {
            return;
        }
        let mut message = ConversationMessage::assistant(detail);
        message.is_error = true;
        message.reply = Some(Box::new(self.next_reply.clone()));
        self.pending.push(PendingCliItem::Message(message));
    }

    /// Records that the last user message of generation `turn_gen` was not sent to the CLI (or the CLI could not start
    /// it), with `notice` saying why, so a reopened tab shows the message and the notice (the message is never
    /// replayed). The turn it opened ends as `outcome`: stopped by the person is aborted, a failure is an error. A
    /// replaced turn's generation records nothing: its turn already ended when the newer message came.
    pub fn record_not_sent(
        &mut self,
        notice: &str,
        outcome: TurnCheckpointOutcome,
        turn_gen: Option<u64>,
    ) -> Result<(), AgentError> {
        if self.is_stale(turn_gen) || self.compaction {
            return Ok(());
        }
        self.commit_pending_items();
        let mut message = ConversationMessage::assistant(notice);
        message.is_error = true;
        self.history.push(message);
        self.message_timestamps.push(now_unix_ms());
        self.finish_turn(outcome);
        if let Err(err) = self.flush_to_disk() {
            if self.persisted_count < self.history.len() {
                self.history.pop();
                self.message_timestamps.pop();
            }
            return Err(err);
        }
        self.release_retired_journal();
        Ok(())
    }

    /// Whether `turn_gen` is a replaced turn's: the lane tagged it, and a newer input has another generation.
    pub fn is_stale(&self, turn_gen: Option<u64>) -> bool {
        matches!((turn_gen, self.turn_gen), (Some(event), Some(current)) if event != current)
    }

    /// Records one event of the CLI, `turn_gen` the lane's generation it belongs to (`None`: untagged). An event of a
    /// replaced turn changes nothing.
    pub fn observe_event(
        &mut self,
        event: &AgentEvent,
        turn_gen: Option<u64>,
    ) -> Result<(), AgentError> {
        if self.is_stale(turn_gen) {
            return Ok(());
        }
        match event {
            AgentEvent::SessionStateChanged {
                state: super::SessionLifecycleState::Running,
                detail,
            } => self.compacting = detail.as_deref() == Some(super::turn_state::DETAIL_COMPACTING),
            AgentEvent::TurnFinished { .. } => self.compacting = false,
            _ => {}
        }
        match event {
            AgentEvent::TextDelta { .. }
            | AgentEvent::ToolCallStarted { .. }
            | AgentEvent::ToolCallDelta { .. }
            | AgentEvent::ToolCallFinished { .. }
                if self.compaction =>
            {
                Ok(())
            }
            AgentEvent::TurnStarted {
                model,
                resume_handle,
                ..
            } => {
                if let Some(model) = model.as_deref().and_then(concrete_model) {
                    self.next_reply.model = Some(model.to_owned());
                }
                if let Some(handle) = resume_handle {
                    self.bind_native_id(&handle.native_id)?;
                }
                Ok(())
            }
            AgentEvent::EffortChanged { level } => {
                self.next_reply.thinking_level = Some(level.clone());
                Ok(())
            }
            AgentEvent::Usage { usage } => {
                let fields = super::message_usage::message_usage_json(self.backend, usage);
                let billed = super::message_usage::total_tokens(self.backend, usage) > 0
                    || usage
                        .cost_usd
                        .is_some_and(|cost| cost.is_finite() && cost >= 0.0);
                if self.store.is_some() && billed {
                    // The projection below describes the latest call for the context panel.
                    // Accounting must survive even when the call produces no assistant text.
                    let mut reading = usage.clone();
                    if reading.model.is_none() {
                        reading.model =
                            self.next_reply.model.clone().or_else(|| self.model.clone());
                    }
                    self.calls.push((now_unix_ms(), reading));
                }
                if let Some(fields) = fields.filter(|_| !self.compaction && !self.compacting) {
                    // A final cost event can follow the last tool result.
                    let reply = self
                        .pending
                        .iter_mut()
                        .rev()
                        .find_map(|item| match item {
                            PendingCliItem::Assistant { reply, .. } => Some(reply),
                            _ => None,
                        })
                        .unwrap_or(&mut self.next_reply);
                    reply.usage.extend(fields);
                    if self.store.is_some() {
                        reply.usage.insert("recorded".into(), Value::Bool(true));
                    }
                }
                let prior = self.context_reading;
                self.context_reading.observe(usage);
                self.context_dirty |= prior != self.context_reading;
                self.flush_to_disk()
            }
            AgentEvent::SessionStateChanged { detail, .. }
                if (self.turn_open || self.compaction || self.codex_delivery.is_some())
                    && detail.as_deref() == Some(super::turn_state::DETAIL_COMPACTED) =>
            {
                self.codex_delivery = None;
                self.context_reading.on_compacted(now_unix_ms());
                self.context_dirty = true;
                self.flush_to_disk()
            }
            AgentEvent::TextDelta { text, .. } => {
                match self.pending.last_mut() {
                    Some(PendingCliItem::Assistant {
                        text: so_far,
                        calls,
                        ..
                    }) if calls.is_empty() => {
                        so_far.push_str(text);
                    }
                    // Text after a tool call is the next step: its own message, after the call's result.
                    _ => self.push_step(text.clone(), Vec::new()),
                }
                Ok(())
            }
            AgentEvent::ToolCallStarted {
                call_id,
                name,
                arguments,
            } => {
                let args = arguments
                    .as_deref()
                    .filter(|v| v.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let has_args = !args.as_object().is_none_or(serde_json::Map::is_empty);
                self.tool_names.insert(call_id.clone(), name.clone());
                // The call runs now unless this is a streaming backend's first announcement of it, whose arguments
                // are still to come (`streams_tool_arguments`): it runs when it is reported again whole.
                let announced = self.pending_call_mut(call_id).is_some();
                let runs =
                    announced || has_args || !super::types::streams_tool_arguments(self.backend);
                if let Some(existing) = self.pending_call_mut(call_id) {
                    existing.name.clone_from(name);
                    if has_args {
                        existing.initial_args = args;
                    }
                } else {
                    self.push_call(PendingCliToolCall {
                        call_id: call_id.clone(),
                        name: name.clone(),
                        initial_args: args,
                        raw_args: String::new(),
                    });
                }
                if runs && !self.tool_started_recorded(call_id) {
                    let arguments = self
                        .pending_call_mut(call_id)
                        .map_or_else(|| json!({}), |call| call.finalized_arguments());
                    self.checkpoint(TurnCheckpoint::tool_started(call_id, name, &arguments));
                    return self.flush_to_disk();
                }
                Ok(())
            }
            AgentEvent::ToolCallDelta {
                call_id,
                arguments_delta: Some(delta),
                ..
            } => {
                if let Some(existing) = self.pending_call_mut(call_id) {
                    existing.raw_args.push_str(delta);
                } else {
                    let name = self
                        .tool_names
                        .get(call_id)
                        .cloned()
                        .unwrap_or_else(|| "tool".to_owned());
                    self.push_call(PendingCliToolCall {
                        call_id: call_id.clone(),
                        name,
                        initial_args: json!({}),
                        raw_args: delta.clone(),
                    });
                }
                Ok(())
            }
            AgentEvent::ToolCallFinished {
                call_id,
                name,
                output,
                is_error,
            } => {
                let tool_name = name
                    .clone()
                    .or_else(|| self.tool_names.get(call_id).cloned())
                    .unwrap_or_else(|| "tool".to_owned());
                let output = output.clone().unwrap_or_default();
                // A result reported twice is kept once.
                if self.pending.iter().any(|item| {
                    matches!(item, PendingCliItem::Message(m) if m.tool_call_id.as_deref() == Some(call_id.as_str()))
                }) {
                    return Ok(());
                }
                self.pending
                    .push(PendingCliItem::Message(ConversationMessage::tool_result(
                        call_id.clone(),
                        tool_name.clone(),
                        output.clone(),
                        *is_error,
                    )));
                self.checkpoint(TurnCheckpoint::tool_result(
                    call_id,
                    Some(&tool_name),
                    &output,
                    *is_error,
                ));
                self.flush_to_disk()
            }
            AgentEvent::TurnFinished {
                resume_handle,
                reason,
                ..
            } => {
                let bind_res = if let Some(handle) = resume_handle {
                    self.bind_native_id(&handle.native_id)
                } else {
                    Ok(())
                };
                let commit_res =
                    self.commit_pending_turn(TurnCheckpointOutcome::from_finish(*reason));
                bind_res.and(commit_res)
            }
            _ => Ok(()),
        }
    }

    /// The running turn's call `call_id`, wherever it stands in the turn.
    fn pending_call_mut(&mut self, call_id: &str) -> Option<&mut PendingCliToolCall> {
        self.pending.iter_mut().find_map(|item| match item {
            PendingCliItem::Assistant { calls, .. } => {
                calls.iter_mut().find(|call| call.call_id == call_id)
            }
            PendingCliItem::Message(_) => None,
        })
    }

    /// A new tool call: it joins the assistant message it follows, or after a result starts the next one.
    fn push_call(&mut self, call: PendingCliToolCall) {
        if let Some(PendingCliItem::Assistant { calls, .. }) = self.pending.last_mut() {
            calls.push(call);
        } else {
            self.push_step(String::new(), vec![call]);
        }
    }

    fn push_step(&mut self, text: String, calls: Vec<PendingCliToolCall>) {
        let reply = ReplyMeta {
            model: self.next_reply.model.clone(),
            thinking_level: self.next_reply.thinking_level.clone(),
            usage: std::mem::take(&mut self.next_reply.usage),
        };
        self.pending
            .push(PendingCliItem::Assistant { text, calls, reply });
    }

    /// Whether the open turn already has a start record for `call_id`: a call reported twice starts once.
    fn tool_started_recorded(&self, call_id: &str) -> bool {
        self.turn_log.iter().any(
            |turn| matches!(turn, TurnCheckpoint::ToolStarted { call_id: id, .. } if id == call_id),
        )
    }

    /// Queues one lifecycle record of the open turn (a tool record outside one has no turn and is not kept, nor is
    /// any record of a transcript that keeps no journal).
    fn checkpoint(&mut self, turn: TurnCheckpoint) {
        let opens = matches!(turn, TurnCheckpoint::InputAccepted { .. });
        if self.store.is_none() || (!opens && !self.turn_open) {
            return;
        }
        self.turn_log.push(turn.clone());
        self.pending_checkpoints.push(turn);
    }

    /// Queues the open turn's end record and closes it.
    fn finish_turn(&mut self, outcome: TurnCheckpointOutcome) {
        if !self.turn_open {
            return;
        }
        self.turn_open = false;
        self.turn_log.clear();
        if self.store.is_none() {
            return;
        }
        if self.logical_chat.is_some()
            && self.handoff_pending
            && matches!(
                self.backend,
                BackendId::ProviderCli(ProviderCliKind::Codex | ProviderCliKind::ClaudeCode)
            )
            && outcome == TurnCheckpointOutcome::Completed
        {
            self.handoff_pending = false;
            self.handoff_dirty = true;
        }
        self.pending_checkpoints.push(TurnCheckpoint::Finished {
            outcome,
            recovered: false,
        });
    }

    /// Moves the running turn's steps into the conversation, in the order they came.
    fn commit_pending_items(&mut self) {
        for item in std::mem::take(&mut self.pending) {
            match item {
                PendingCliItem::Assistant { text, calls, reply } => {
                    let calls: Vec<RecordedToolCall> = calls
                        .into_iter()
                        .map(|c| {
                            let arguments = c.finalized_arguments();
                            RecordedToolCall {
                                call_id: c.call_id,
                                name: c.name,
                                arguments,
                            }
                        })
                        .collect();
                    if !text.is_empty() || !calls.is_empty() {
                        let mut message = ConversationMessage::assistant_with_tools(text, calls);
                        message.reply = Some(Box::new(reply));
                        self.history.push(message);
                        self.message_timestamps.push(now_unix_ms());
                    }
                }
                PendingCliItem::Message(message) => {
                    self.history.push(message);
                    self.message_timestamps.push(now_unix_ms());
                }
            }
        }
        self.tool_names.clear();
    }

    fn commit_pending_turn(&mut self, outcome: TurnCheckpointOutcome) -> Result<(), AgentError> {
        self.commit_pending_items();
        self.finish_turn(outcome);
        self.flush_to_disk()?;
        self.release_retired_journal();
        Ok(())
    }

    /// Deletes the journals of the ids the conversation moved off ([`Self::retired_native_ids`]), once no turn is open
    /// (a failed delete is tried again after the next turn).
    fn release_retired_journal(&mut self) {
        if self.turn_open {
            return;
        }
        let Some(store) = &self.store else {
            return;
        };
        let backend = self.backend;
        if !self.retired_native_ids.is_empty() {
            journal_io(|| {
                self.retired_native_ids.retain(|native| {
                    store
                        .delete(&cli_journal_id(backend, native), Some(backend))
                        .is_err()
                });
            });
        }
    }

    /// The open turn's input message (the end of the conversation outside a turn): where a new conversation that
    /// continues this one starts holding media ([`Self::continue_as`]).
    pub fn turn_input(&self) -> usize {
        self.turn_input
            .filter(|_| self.turn_open)
            .unwrap_or(self.history.len())
            .min(self.history.len())
    }

    /// The messages before message `end`: what a new conversation that continues this one there gets as text.
    pub fn messages_before(&self, end: usize) -> &[ConversationMessage] {
        &self.history[..end.min(self.history.len())]
    }

    /// Images held since the current provider conversation began, excluding messages that never reached it.
    pub fn media_before(&self, end: usize) -> super::attachments::InlineMedia {
        super::attachments::InlineMedia::images(
            self.messages_before(end)
                .iter()
                .enumerate()
                .skip(self.media_from)
                .filter(|(at, message)| {
                    message.role == ConversationRole::User && !self.not_sent(*at)
                })
                .flat_map(|(_, message)| &message.attachments),
        )
    }

    /// Whether message `at` never reached the provider.
    fn not_sent(&self, at: usize) -> bool {
        self.history.get(at + 1).is_some_and(is_unsent_notice)
    }

    /// The open turn has steps already (text, a tool call or its result).
    pub fn turn_has_steps(&self) -> bool {
        self.turn_open && !self.pending.is_empty()
    }

    /// A partial reply alone does not confirm any tool effects.
    pub(super) fn turn_has_tools(&self) -> bool {
        self.turn_open
            && self.pending.iter().any(|item| match item {
                PendingCliItem::Assistant { calls, .. } => !calls.is_empty(),
                PendingCliItem::Message(message) => message.tool_call_id.is_some(),
            })
    }

    pub fn with_account(mut self, account: Option<String>) -> Self {
        self.account_id = account;
        self
    }

    fn header(&self, id: &str) -> JournalHeader {
        let mut header = JournalHeader::new(id, self.backend);
        header.cwd = Some(self.cwd.clone());
        header.model = self.model.clone();
        if let Some(chat) = &self.logical_chat {
            header
                .metadata
                .insert(ownership::LOGICAL_CHAT.into(), chat.clone());
        }
        if let Some(native) = &self.native_id
            && !is_pending_native_id(native)
        {
            // Promotion must remain identifiable even if the account is unavailable.
            if let Some(account) = &self.account_id {
                header.metadata.insert("accountId".into(), account.clone());
            }
            header
                .metadata
                .insert("catalogNativeId".into(), native.clone());
        }
        if self.persisted_count == 0 {
            if let Some(pending) = self
                .retired_native_ids
                .iter()
                .find(|id| is_pending_native_id(id))
            {
                header
                    .metadata
                    .insert("previousPendingId".into(), pending.clone());
            }
            // The latest id the conversation moved off names it.
            if let Some(title) = self.retired_native_ids.iter().rev().find_map(|retired| {
                let old = self
                    .store
                    .as_ref()?
                    .header(&cli_journal_id(self.backend, retired))
                    .ok()
                    .flatten()?;
                old.metadata
                    .get("sessionTitle")
                    .filter(|text| usable_session_title(text))
                    .cloned()
            }) {
                header.metadata.insert("sessionTitle".into(), title);
            }
        }
        if self.media_from > 0 {
            header
                .metadata
                .insert(PROVIDER_MEDIA_FROM_KEY.into(), self.media_from.to_string());
        }
        if self.provider_from > 0 {
            header
                .metadata
                .insert(PROVIDER_FROM_KEY.into(), self.provider_from.to_string());
        }
        header
    }

    /// Writes the messages and lifecycle records not on disk yet, messages first: a record never lands before the
    /// messages it follows.
    pub fn flush_to_disk(&mut self) -> Result<(), AgentError> {
        self.flush_with_mail(None)
    }

    fn flush_with_mail(&mut self, mail: Option<JournalMail>) -> Result<(), AgentError> {
        let (Some(store), Some(jid)) = (&self.store, &self.journal_id) else {
            return Ok(());
        };
        if self.persisted_count >= self.history.len()
            && mail.as_ref().is_none_or(|saved| saved.mail.is_empty())
            && self.pending_checkpoints.is_empty()
            && !self.context_dirty
            && !self.baseline_dirty
            && self.persisted_calls == self.calls.len()
            && !self.handoff_dirty
        {
            return Ok(());
        }
        let durable = !self.turn_open
            || self.persisted_count < self.history.len()
            || self.handoff_dirty
            || self.pending_checkpoints.iter().any(|turn| {
                matches!(
                    turn,
                    TurnCheckpoint::InputAccepted { .. } | TurnCheckpoint::Finished { .. }
                )
            });
        if self.persisted_count == 0 {
            journal_io(|| store.create_if_absent(&self.header(jid)))?;
        }
        let mut entries = Vec::new();
        let mut seq = self.next_seq;
        for index in self.persisted_count..self.history.len() {
            let timestamp_ms = self
                .message_timestamps
                .get(index)
                .copied()
                .unwrap_or_else(now_unix_ms);
            entries.push(JournalEntry::Message {
                seq,
                timestamp_ms,
                message: self.history[index].clone(),
            });
            seq = seq.saturating_add(1);
        }
        if let Some(saved) = mail {
            ownership::interleave(&mut entries, saved)?;
        }
        for (timestamp_ms, usage) in &self.calls[self.persisted_calls..] {
            entries.push(JournalEntry::Usage {
                seq,
                timestamp_ms: *timestamp_ms,
                usage: usage.clone(),
            });
            seq = seq.saturating_add(1);
        }
        if self.baseline_dirty
            && let Some(total) = &self.usage_baseline
        {
            entries.push(JournalEntry::Metadata {
                seq,
                timestamp_ms: now_unix_ms(),
                key: Self::USAGE_BASELINE.into(),
                value: serde_json::to_string(total)?,
            });
            seq = seq.saturating_add(1);
        }
        if self.context_dirty {
            entries.push(JournalEntry::Metadata {
                seq,
                timestamp_ms: now_unix_ms(),
                key: ContextReading::JOURNAL_KEY.into(),
                value: serde_json::to_string(&self.context_reading)?,
            });
            seq = seq.saturating_add(1);
        }
        if self.handoff_dirty {
            entries.push(JournalEntry::Metadata {
                seq,
                timestamp_ms: now_unix_ms(),
                key: PROVIDER_HANDOFF_KEY.into(),
                value: if self.handoff_pending { "1" } else { "0" }.into(),
            });
            seq = seq.saturating_add(1);
            entries.push(JournalEntry::Metadata {
                seq,
                timestamp_ms: now_unix_ms(),
                key: PROVIDER_FOCUS_KEY.into(),
                value: self.handoff_focus.clone().unwrap_or_default(),
            });
            seq = seq.saturating_add(1);
        }
        for turn in &self.pending_checkpoints {
            entries.push(JournalEntry::Checkpoint {
                seq,
                timestamp_ms: now_unix_ms(),
                message_count: self.history.len(),
                total_usage: TokenUsage::default(),
                turn: Some(turn.clone()),
            });
            seq = seq.saturating_add(1);
        }
        // Write after Finished. A partial batch, later input, or compaction invalidates the old receipt.
        if matches!(
            self.pending_checkpoints.last(),
            Some(TurnCheckpoint::Finished {
                outcome: TurnCheckpointOutcome::Completed,
                ..
            })
        ) && let Some(delivery) = &self.codex_delivery
        {
            entries.push(JournalEntry::Metadata {
                seq,
                timestamp_ms: now_unix_ms(),
                key: CODEX_DELIVERY.into(),
                value: serde_json::to_string(delivery)?,
            });
            seq = seq.saturating_add(1);
        }
        self.writes.append(store, jid, entries, durable)?;
        for message in &mut self.history[self.persisted_count..] {
            for attachment in &mut message.attachments {
                images::compact_attachment(store.root(), attachment)?;
            }
        }
        self.next_seq = seq;
        self.persisted_count = self.history.len();
        self.persisted_calls = self.calls.len();
        self.baseline_dirty = false;
        self.context_dirty = false;
        self.handoff_dirty = false;
        self.pending_checkpoints.clear();
        Ok(())
    }

    /// Binds `native_id`, flushes any unpersisted conversation entries, and writes a durable
    /// checkpoint record so hibernation fails explicitly if journal persistence cannot complete.
    pub fn flush_checkpoint(&mut self, native_id: &str) -> Result<(), AgentError> {
        self.bind_native_id(native_id)?;
        let (Some(store), Some(jid)) = (&self.store, &self.journal_id) else {
            return Ok(());
        };
        if self.persisted_count == 0 {
            journal_io(|| store.create_if_absent(&self.header(jid)))?;
        }
        let entry = JournalEntry::Checkpoint {
            seq: self.next_seq,
            timestamp_ms: now_unix_ms(),
            message_count: self.history.len(),
            total_usage: TokenUsage::default(),
            turn: None,
        };
        self.writes.append(store, jid, vec![entry], true)?;
        self.next_seq = self.next_seq.saturating_add(1);
        Ok(())
    }

    pub fn has_messages(&self) -> bool {
        !self.history.is_empty()
    }

    pub fn omp_messages(&self) -> Vec<Value> {
        conversation_messages_to_omp_transcript_with_timestamps(
            self.history.clone(),
            &self.message_timestamps,
        )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::agent::backends::direct_api::RecordedToolCall;
    use crate::agent::types::DirectApiProvider;

    /// Points `link` at the directory `target`: a symlink on Unix, a junction on Windows (no privilege needed).
    fn redirect_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/D", "/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "mklink /J failed");
        }
    }

    #[test]
    fn mail_ack_follows_accepted_input_and_survives_a_snapshot_rewrite() {
        let folder = tempfile::tempdir().unwrap();
        let store = JournalStore::new(folder.path());
        let id = "direct-test";
        store
            .create_new(&JournalHeader::new(
                id,
                BackendId::DirectApi(crate::agent::types::DirectApiProvider::OpenAiCompatible),
            ))
            .unwrap();
        let mail = SessionMail {
            key: "momo-mail:worker-question".to_owned(),
            details: json!({"id":"worker-question"}),
            content: json!("Question"),
            wake: true,
            folded: false,
            timestamp: 42,
            accepted: false,
        };
        store.append_entry(id, &mail.entry().unwrap()).unwrap();
        assert!(!store.load(id).unwrap().mail[&mail.key].accepted);
        store
            .append_entry(
                id,
                &JournalEntry::Checkpoint {
                    seq: 1,
                    timestamp_ms: 43,
                    message_count: 1,
                    total_usage: TokenUsage::default(),
                    turn: Some(TurnCheckpoint::InputAccepted {
                        message_index: 0,
                        turn_id: Some(mail.key.clone()),
                        turn_gen: Some(1),
                    }),
                },
            )
            .unwrap();
        let saved = store.load(id).unwrap();
        assert!(saved.mail[&mail.key].accepted);
        store.save_snapshot_atomic(&saved).unwrap();
        assert_eq!(store.load(id).unwrap().mail, saved.mail);
        assert!(saved.to_resume_handle(BackendId::Omp).metadata.is_empty());
    }

    #[test]
    fn a_redirected_journal_root_refuses_delete_and_header_reads() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        // A real journal outside the profile, reached through a redirected `agent-journals`.
        JournalStore::new(&outside)
            .create_if_absent(&JournalHeader::new("victim", backend))
            .unwrap();
        let root = profile.join("agent-journals");
        redirect_dir(&outside, &root);
        let store = JournalStore::new(&root);
        assert!(store.delete("victim", None).is_err());
        assert!(store.header("victim").is_err());
        // A kept read of a journal listed before the redirect never answers through it.
        let mut kept = CatalogHeaders::default();
        kept.kept.insert(
            "victim".into(),
            (
                JournalStamp::of(&fs::metadata(outside.join("victim.jsonl")).unwrap()),
                None,
            ),
        );
        assert!(store.catalog_headers(&mut kept).is_err());
        assert!(kept.kept.is_empty());
        assert!(outside.join("victim.jsonl").is_file());
    }

    fn user_message(store: &JournalStore, id: &str, text: &str) {
        store
            .append_entry(
                id,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1,
                    message: ConversationMessage::user(text),
                },
            )
            .unwrap();
    }

    #[test]
    fn a_bot_restores_model_and_mail_without_retaining_another_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let id = cli_journal_id(backend, "home");
        let mut header = JournalHeader::new(&id, backend);
        header.model = Some("original".into());
        store.create_new(&header).unwrap();
        user_message(&store, &id, &"x".repeat(1_000_000));
        let mut answer = ConversationMessage::assistant("done");
        answer.reply = Some(Box::new(ReplyMeta {
            model: Some("selected".into()),
            ..Default::default()
        }));
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq: 2,
                    timestamp_ms: 2,
                    message: answer,
                },
            )
            .unwrap();
        let mail = SessionMail {
            key: "momo-mail:note".into(),
            details: json!({"id":"note"}),
            content: json!("report"),
            wake: false,
            folded: false,
            timestamp: 3,
            accepted: false,
        };
        store.append_entry(&id, &mail.entry().unwrap()).unwrap();
        user_message(&store, &id, "[momo-mail:note]\nreport");
        let index = store.catalog_state(&id).unwrap();
        let state = &index.snapshot;
        assert_eq!(state.last_model(), Some("selected"));
        assert_eq!(state.mail_positions[&mail.key], 2);
        assert!(state.mail[&mail.key].accepted);
        assert!(state.messages.is_empty() && state.message_timestamps.is_empty());
        assert_eq!(store.catalog_history(&id).unwrap().messages.len(), 3);
    }

    /// What `catalog_headers` must answer: every listed journal read on its own, as before any cache.
    fn read_each(store: &JournalStore) -> CatalogReads {
        store
            .list_ids()
            .unwrap()
            .into_iter()
            .map(|id| {
                let read = store.catalog_header(&id);
                (id, read)
            })
            .collect()
    }

    #[test]
    fn catalog_headers_open_only_journals_whose_stamp_changed_or_that_were_named() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path().join("agent-journals"));
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        for id in ["a", "b", "c"] {
            store.create_new(&JournalHeader::new(id, backend)).unwrap();
        }
        user_message(&store, "a", "First of a");
        user_message(&store, "b", "First of b");
        let mut kept = CatalogHeaders::default();
        let first = store.catalog_headers(&mut kept).unwrap();
        assert_eq!(first, read_each(&store));
        assert_eq!(kept.opened(), 3);
        assert_eq!(first[2], ("c".to_owned(), Ok(None)));

        // Nothing changed: nothing is opened, and the answer is the same.
        assert_eq!(store.catalog_headers(&mut kept).unwrap(), first);
        assert_eq!(kept.opened(), 3);

        // An append moves the journal's stamp: that journal alone is opened again.
        user_message(&store, "c", "Now c has a turn");
        let appended = store.catalog_headers(&mut kept).unwrap();
        assert_eq!(appended, read_each(&store));
        assert_eq!(kept.opened(), 4);
        let (header, _) = appended[2].1.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(header.display_title(), Some(&"Now c has a turn".to_owned()));

        // A journal named changed is opened again whatever its stamp says; the others are not.
        kept.changed("a");
        assert_eq!(store.catalog_headers(&mut kept).unwrap(), appended);
        assert_eq!(kept.opened(), 5);

        // A removed journal leaves the answer and the cache; a new one is opened.
        fs::remove_file(store.path_for("b").unwrap()).unwrap();
        store.create_new(&JournalHeader::new("d", backend)).unwrap();
        user_message(&store, "d", "First of d");
        let moved = store.catalog_headers(&mut kept).unwrap();
        assert_eq!(moved, read_each(&store));
        assert_eq!(
            moved.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            ["a", "c", "d"]
        );
        assert_eq!(kept.opened(), 6);
        assert!(!kept.kept.contains_key("b"));

        // A journal that cannot be read is tried again by every list, never answered from the cache.
        fs::write(store.path_for("e").unwrap(), b"{\"type\":\"unknown\"}\n").unwrap();
        for opened in [7, 8] {
            let listed = store.catalog_headers(&mut kept).unwrap();
            assert!(listed.iter().any(|(id, read)| id == "e" && read.is_err()));
            assert_eq!(kept.opened(), opened);
        }
        fs::remove_file(store.path_for("e").unwrap()).unwrap();

        // Cleared: everything is opened again.
        kept.clear();
        assert_eq!(store.catalog_headers(&mut kept).unwrap(), read_each(&store));
        assert_eq!(kept.opened(), 11);
    }

    #[test]
    fn delete_removes_only_a_regular_journal_with_its_own_header() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("agent-journals");
        let store = JournalStore::new(&root);
        // No root yet: nothing to delete.
        assert!(!store.delete("sess", None).unwrap());
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        store
            .create_if_absent(&JournalHeader::new("sess", backend))
            .unwrap();
        // A file of the right name whose header names another journal is not this journal.
        fs::write(
            root.join("other.jsonl"),
            format!(
                "{}\n",
                serde_json::to_string(&JournalEntry::Header(JournalHeader::new("sess", backend)))
                    .unwrap()
            ),
        )
        .unwrap();
        assert!(store.delete("other", None).is_err());
        assert!(root.join("other.jsonl").is_file());
        // A file with no header at all is refused too.
        fs::write(root.join("bare.jsonl"), "not a header\n").unwrap();
        assert!(store.delete("bare", None).is_err());
        assert!(root.join("bare.jsonl").is_file());
        // Another backend's journal of this id is not this backend's to delete.
        let other_backend = BackendId::DirectApi(DirectApiProvider::OpenRouter);
        assert!(store.delete("sess", Some(other_backend)).is_err());
        assert!(root.join("sess.jsonl").is_file());
        assert!(store.delete("sess", Some(backend)).unwrap());
        assert!(!root.join("sess.jsonl").exists());
        // A Direct API id names the same journal with or without its `direct:` prefix.
        store
            .create_if_absent(&JournalHeader::new("direct-one", backend))
            .unwrap();
        assert!(store.delete("direct:direct-one", None).unwrap());
        assert!(!root.join("direct-one.jsonl").exists());
    }

    #[test]
    fn writes_and_reloads_messages_tool_calls_usage_and_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);

        let mut header = JournalHeader::new("sess-42", backend);
        header.cwd = Some(PathBuf::from("/repo/demo"));
        header.model = Some("claude-sonnet-4-6".to_owned());
        header.system_prompt = Some("Be concise.".to_owned());
        header.metadata.insert("tab".to_owned(), "main".to_owned());

        let path = store.create_if_absent(&header).unwrap();
        assert!(path.is_file());
        assert!(store.exists("direct:sess-42").unwrap());

        store
            .append_entry(
                "sess-42",
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1000,
                    message: ConversationMessage::user("Read Cargo.toml"),
                },
            )
            .unwrap();
        store
            .append_entry(
                "sess-42",
                &JournalEntry::Message {
                    seq: 2,
                    timestamp_ms: 1001,
                    message: ConversationMessage::assistant_with_tools(
                        "Checking now.",
                        vec![RecordedToolCall {
                            call_id: "call_1".to_owned(),
                            name: "read_file".to_owned(),
                            arguments: json!({ "path": "Cargo.toml" }),
                        }],
                    ),
                },
            )
            .unwrap();
        store
            .append_entry(
                "sess-42",
                &JournalEntry::Message {
                    seq: 3,
                    timestamp_ms: 1002,
                    message: ConversationMessage::tool_result(
                        "call_1",
                        "read_file",
                        "[package]\nname = \"momo-core\"",
                        false,
                    ),
                },
            )
            .unwrap();
        store
            .append_entry(
                "sess-42",
                &JournalEntry::Usage {
                    seq: 4,
                    timestamp_ms: 1003,
                    usage: TokenUsage {
                        input_tokens: 150,
                        output_tokens: 40,
                        cache_read_tokens: 20,
                        cache_write_tokens: 10,
                        reasoning_tokens: 5,
                        cost_usd: Some(0.003),
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        store
            .append_entry(
                "sess-42",
                &JournalEntry::Metadata {
                    seq: 5,
                    timestamp_ms: 1004,
                    key: "title".to_owned(),
                    value: "Cargo audit".to_owned(),
                },
            )
            .unwrap();

        let snap = store.load("direct:sess-42").unwrap();
        assert_eq!(snap.backend, Some(backend));
        assert_eq!(snap.cwd, Some(PathBuf::from("/repo/demo")));
        assert_eq!(snap.model.as_deref(), Some("claude-sonnet-4-6"));
        assert_eq!(snap.messages.len(), 3);
        assert_eq!(snap.messages[1].tool_calls.len(), 1);
        assert_eq!(snap.messages[1].tool_calls[0].call_id, "call_1");
        assert_eq!(snap.messages[2].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(snap.total_usage.input_tokens, 150);
        assert_eq!(snap.total_usage.output_tokens, 40);
        assert_eq!(snap.total_usage.cost_usd, Some(0.003));
        assert_eq!(snap.metadata.get("tab").map(String::as_str), Some("main"));
        assert_eq!(
            snap.metadata.get("title").map(String::as_str),
            Some("Cargo audit")
        );
        assert!(!snap.recovered_corrupt_tail);
        assert_eq!(snap.last_seq, 5);

        let handle = snap.to_resume_handle(backend);
        assert_eq!(handle.native_id, "direct:sess-42");
        assert_eq!(handle.checkpoint_cursor.as_deref(), Some("3"));

        assert_eq!(store.list_ids().unwrap(), vec!["sess-42".to_owned()]);
        assert!(store.delete("sess-42", None).unwrap());
        assert!(!store.delete("sess-42", None).unwrap());
    }

    #[test]
    fn large_tail_survives_chunk_boundaries_blank_lines_and_repair() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let path = store.path_for("large").unwrap();
        let message = "한글".repeat(20_000);
        let entry = JournalEntry::Message {
            seq: 1,
            timestamp_ms: 1,
            message: ConversationMessage::user(&message),
        };
        let row = serde_json::to_string(&entry).unwrap();
        let raw = format!("\n{row}  \r\n{}\n", " ".repeat(8192));
        fs::write(&path, &raw).unwrap();
        let mut file = fs::File::open(&path).unwrap();
        assert_eq!(
            read_last_non_empty_line(&mut file, raw.len() as u64)
                .unwrap()
                .unwrap(),
            row.as_bytes()
        );
        drop(file);
        assert_eq!(
            store.load_and_repair("large").unwrap().messages[0].content,
            message
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        fs::write(&path, format!("{raw}{{\n\n{{")).unwrap();
        assert_eq!(store.load_and_repair("large").unwrap().discarded_lines, 2);
        assert_eq!(fs::read_to_string(path).unwrap(), format!("{row}\n"));
    }

    #[test]
    fn recovers_truncated_json_and_utf8_tail_and_rejects_interior_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = BackendId::DirectApi(DirectApiProvider::OpenAi);

        store
            .create_if_absent(&JournalHeader::new("crash-tail", backend))
            .unwrap();
        store
            .append_entry(
                "crash-tail",
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 2000,
                    message: ConversationMessage::user("hello"),
                },
            )
            .unwrap();

        // Simulate power loss leaving a partial JSON line + invalid truncated UTF-8 bytes at EOF.
        let path = store.path_for("crash-tail").unwrap();
        {
            let mut f = OpenOptions::new().append(true).open(&path).unwrap();
            f.write_all(b"{\"type\":\"message\",\"seq\":2,\"message\":{\"role\":\"assistant\",\"content\":\"trun\xE2\x82")
                .unwrap();
            f.flush().unwrap();
        }

        let loaded = store.load("crash-tail").unwrap();
        assert!(loaded.recovered_corrupt_tail);
        assert_eq!(loaded.discarded_lines, 1);
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].content, "hello");

        // load_and_repair rewrites cleanly so subsequent appends succeed without corruption.
        let repaired = store.load_and_repair("crash-tail").unwrap();
        assert!(repaired.recovered_corrupt_tail);
        store
            .append_entry(
                "crash-tail",
                &JournalEntry::Message {
                    seq: 2,
                    timestamp_ms: 2005,
                    message: ConversationMessage::assistant("recovered!"),
                },
            )
            .unwrap();
        let after = store.load("crash-tail").unwrap();
        assert!(!after.recovered_corrupt_tail);
        assert_eq!(after.messages.len(), 2);
        assert_eq!(after.messages[1].content, "recovered!");

        // Interior corruption (corrupt line followed by a valid entry) must error cleanly.
        let bad_path = store.path_for("interior-bad").unwrap();
        let valid_line = serde_json::to_string(&JournalEntry::Message {
            seq: 2,
            timestamp_ms: 3000,
            message: ConversationMessage::user("later"),
        })
        .unwrap();
        fs::write(&bad_path, format!("{{corrupt-line\n{valid_line}\n")).unwrap();
        let err = store.load("interior-bad").unwrap_err();
        assert_eq!(err.code(), "protocol");
    }

    #[test]
    fn rejects_path_traversal_journal_ids_and_atomic_snapshot_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        for bad in ["", ".", "..", "../escape", "dir/file", "dir\\file", "a b"] {
            assert_eq!(
                store.path_for(bad).unwrap_err().code(),
                "invalid_spec",
                "expected `{bad}` to be rejected"
            );
        }
        assert_eq!(sanitize_journal_id("direct:tab/1:foo"), "tab_1_foo");

        let mut snap = JournalSnapshot::empty("snap-atomic");
        snap.backend = Some(BackendId::DirectApi(DirectApiProvider::OpenRouter));
        snap.messages.push(ConversationMessage::user("ping"));
        snap.messages.push(ConversationMessage::assistant("pong"));
        snap.total_usage.input_tokens = 10;
        snap.total_usage.output_tokens = 5;
        snap.total_usage.cost_usd = Some(0.0125);
        snap.usage_records.push(snap.total_usage.clone());
        store.save_snapshot_atomic(&snap).unwrap();

        let reloaded = store.load("snap-atomic").unwrap();
        assert_eq!(reloaded.messages, snap.messages);
        assert_eq!(reloaded.total_usage.input_tokens, 10);
        assert_eq!(reloaded.total_usage.output_tokens, 5);
        assert_eq!(reloaded.total_usage.cost_usd, Some(0.0125));
    }

    #[test]
    fn repairs_valid_last_line_missing_trailing_newline_before_append() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);

        let header = JournalEntry::Header(JournalHeader::new("no-newline-repair", backend));
        let msg1 = JournalEntry::Message {
            seq: 1,
            timestamp_ms: 1000,
            message: ConversationMessage::user("first line"),
        };
        let header_line = serde_json::to_string(&header).unwrap();
        let msg1_line = serde_json::to_string(&msg1).unwrap();

        // Write valid JSON records with NO trailing newline at EOF.
        let path = store.path_for("no-newline-repair").unwrap();
        fs::write(&path, format!("{header_line}\n{msg1_line}")).unwrap();
        assert!(!fs::read(&path).unwrap().ends_with(b"\n"));

        // load_and_repair must restore the trailing newline even though no line was corrupt.
        let repaired = store.load_and_repair("no-newline-repair").unwrap();
        assert!(!repaired.recovered_corrupt_tail);
        assert_eq!(repaired.messages.len(), 1);
        assert!(fs::read(&path).unwrap().ends_with(b"\n"));

        store
            .append_entry(
                "no-newline-repair",
                &JournalEntry::Message {
                    seq: 2,
                    timestamp_ms: 1001,
                    message: ConversationMessage::assistant("second line"),
                },
            )
            .unwrap();
        let reloaded = store.load("no-newline-repair").unwrap();
        assert!(!reloaded.recovered_corrupt_tail);
        assert_eq!(reloaded.messages.len(), 2);
        assert_eq!(reloaded.messages[0].content, "first line");
        assert_eq!(reloaded.messages[1].content, "second line");

        // Direct append_entry (without prior load_and_repair) must also insert a newline separator.
        let direct_path = store.path_for("no-newline-direct").unwrap();
        fs::write(&direct_path, format!("{header_line}\n{msg1_line}")).unwrap();
        store
            .append_entry(
                "no-newline-direct",
                &JournalEntry::Message {
                    seq: 2,
                    timestamp_ms: 1002,
                    message: ConversationMessage::assistant("appended cleanly"),
                },
            )
            .unwrap();
        let direct_reloaded = store.load("no-newline-direct").unwrap();
        assert!(!direct_reloaded.recovered_corrupt_tail);
        assert_eq!(direct_reloaded.messages.len(), 2);
        assert_eq!(direct_reloaded.messages[1].content, "appended cleanly");
    }

    #[test]
    fn serializes_concurrent_create_append_and_repair_without_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = BackendId::DirectApi(DirectApiProvider::OpenAi);
        let header = JournalHeader::new("concurrent-sess", backend);

        let mut handles = Vec::new();
        for worker in 0..8u64 {
            let store_clone = store.clone();
            let header_clone = header.clone();
            handles.push(std::thread::spawn(move || {
                store_clone.create_if_absent(&header_clone).unwrap();
                for step in 0..10u64 {
                    let seq = worker * 100 + step + 1;
                    store_clone
                        .append_entry(
                            "concurrent-sess",
                            &JournalEntry::Message {
                                seq,
                                timestamp_ms: 5000 + seq,
                                message: ConversationMessage::user(format!("msg-{worker}-{step}")),
                            },
                        )
                        .unwrap();
                }
                let _ = store_clone.load_and_repair("concurrent-sess").unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let snap = store.load("concurrent-sess").unwrap();
        assert!(!snap.recovered_corrupt_tail);
        assert_eq!(snap.messages.len(), 80);
    }

    #[test]
    fn lock_stripes_stay_fixed_size_across_thousands_of_unique_session_paths() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(JOURNAL_LOCK_TABLE.len(), JOURNAL_LOCK_STRIPES);
        let mut observed_stripes = std::collections::HashSet::new();
        for idx in 0..2048 {
            let path = dir.path().join(format!("session-{idx}.jsonl"));
            let stripe = journal_stripe_index(&path);
            assert!(stripe < JOURNAL_LOCK_STRIPES);
            observed_stripes.insert(stripe);
            let _guard = journal_lock_for(&path).lock().unwrap();
        }
        assert!(observed_stripes.len() > 1);
    }

    #[test]
    fn create_new_fails_with_already_exists_and_preserves_existing_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let header = JournalHeader::new("existing-session-id", backend);

        store.create_new(&header).unwrap();
        store
            .append_entry(
                "existing-session-id",
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1000,
                    message: ConversationMessage::user("Original user prompt"),
                },
            )
            .unwrap();
        store
            .append_entry(
                "existing-session-id",
                &JournalEntry::Message {
                    seq: 2,
                    timestamp_ms: 1001,
                    message: ConversationMessage::assistant("Original assistant reply"),
                },
            )
            .unwrap();

        let err = store
            .create_new(&JournalHeader::new("existing-session-id", backend))
            .expect_err("creating a new journal with an existing ID must fail");
        assert!(
            err.to_string().contains("AlreadyExists"),
            "expected AlreadyExists error, got: {err}"
        );

        let snap = store.load("existing-session-id").unwrap();
        assert_eq!(snap.messages.len(), 2);
        assert_eq!(snap.messages[0].content, "Original user prompt");
        assert_eq!(snap.messages[1].content, "Original assistant reply");
    }

    #[test]
    fn cli_account_handoff_survives_promotion_and_reopen_once() {
        use crate::agent::types::HistoryMessage;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        for cli in [
            ProviderCliKind::Codex,
            ProviderCliKind::ClaudeCode,
            ProviderCliKind::Antigravity,
        ] {
            let backend = BackendId::ProviderCli(cli);
            let open = |id| {
                CliTranscriptJournal::new(
                    backend,
                    "/repo".into(),
                    None,
                    Some(Arc::clone(&store)),
                    Some(id),
                )
                .with_account(Some("second".into()))
            };
            let mut prior = [
                ("user", "First question"),
                ("tool", "private"),
                ("assistant", "First reply"),
            ]
            .map(|(role, content)| HistoryMessage {
                attribution: None,
                role: role.into(),
                content: content.into(),
            });
            prior[0].attribution = Some("agent".into());
            let pending = "momo-pending-switch";
            let initial = open(pending).with_handoff(&prior).unwrap();
            assert_eq!(initial.history.len(), 2);
            assert_eq!(open(pending).history.len(), 2);
            let mut resumed = open(pending).with_handoff(&prior).unwrap();
            resumed.bind_native_id("confirmed").unwrap();
            resumed.record_user("Follow up", &[], None, None).unwrap();
            resumed
                .observe_event(&turn_end(TurnFinishReason::Completed), None)
                .unwrap();
            let saved = open("confirmed").with_handoff(&prior).unwrap();
            let rows = saved.omp_messages();
            assert_eq!(rows[0]["attribution"], "agent");
            assert!(rows[2].get("attribution").is_none());
            assert_eq!(
                saved
                    .history
                    .iter()
                    .map(|m| m.content.as_str())
                    .collect::<Vec<_>>(),
                ["First question", "First reply", "Follow up"]
            );
        }
    }

    #[test]
    fn cli_transcript_journal_persists_and_reloads_user_assistant_and_tool_history() {
        use crate::agent::types::{ProviderCliKind, TurnFinishReason};

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let native_id = "claude-sess-42";

        let mut writer = CliTranscriptJournal::new(
            backend,
            PathBuf::from("/repo"),
            Some("claude-sonnet-4-6".to_owned()),
            Some(Arc::clone(&store)),
            None,
        );
        writer
            .record_user("Inspect Cargo.toml", &[], None, None)
            .unwrap();
        writer
            .observe_event(
                &AgentEvent::TurnStarted {
                    turn_id: Some("t1".to_owned()),
                    model: Some("claude-sonnet-4-6".to_owned()),
                    resume_handle: Some(Box::new(ResumeHandle::new(backend, native_id))),
                },
                None,
            )
            .unwrap();
        writer
            .observe_event(
                &AgentEvent::TextDelta {
                    text: "Checking ".to_owned(),
                    block_index: Some(0),
                },
                None,
            )
            .unwrap();
        writer
            .observe_event(
                &AgentEvent::TextDelta {
                    text: "Cargo.toml.".to_owned(),
                    block_index: Some(0),
                },
                None,
            )
            .unwrap();
        assert!(!writer.turn_has_tools());
        writer
            .observe_event(
                &AgentEvent::ToolCallStarted {
                    call_id: "call-1".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: Some(Box::new(json!({ "path": "Cargo.toml" }))),
                },
                None,
            )
            .unwrap();
        assert!(writer.turn_has_tools());
        writer
            .observe_event(
                &AgentEvent::ToolCallFinished {
                    call_id: "call-1".to_owned(),
                    name: Some("read_file".to_owned()),
                    output: Some("[package]\nname = \"demo\"".to_owned()),
                    is_error: false,
                },
                None,
            )
            .unwrap();
        writer
            .observe_event(
                &AgentEvent::TurnFinished {
                    turn_id: Some("t1".to_owned()),
                    reason: TurnFinishReason::Completed,
                    resume_handle: Some(Box::new(ResumeHandle::new(backend, native_id))),
                },
                None,
            )
            .unwrap();

        let restored = CliTranscriptJournal::new(
            backend,
            PathBuf::from("/repo"),
            None,
            Some(store),
            Some(native_id),
        );
        let msgs = restored.omp_messages();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["content"][0]["text"], "Inspect Cargo.toml");
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["content"][0]["text"], "Checking Cargo.toml.");
        assert_eq!(msgs[1]["content"][1]["type"], "toolCall");
        assert_eq!(msgs[1]["content"][1]["id"], "call-1");
        assert_eq!(msgs[2]["role"], "toolResult");
        assert_eq!(msgs[2]["toolCallId"], "call-1");
        assert_eq!(msgs[2]["content"][0]["text"], "[package]\nname = \"demo\"");
    }

    #[test]
    fn journal_replays_legacy_default_selectors_as_missing_and_omits_them_on_write() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let id = "legacy";
        let mut header = serde_json::to_value(JournalEntry::Header(JournalHeader::new(
            id,
            BackendId::DirectApi(DirectApiProvider::Anthropic),
        )))
        .unwrap();
        let message = |seq: usize, model: &str| {
            json!({
                "type": "message", "seq": seq, "timestamp_ms": 10,
                "message": {"role":"assistant", "content":"hello", "reply":{"model":model}}
            })
        };
        let path = store.path_for(id).unwrap();
        let chosen = "vendor/default";
        for alias in [
            "@default",
            "default",
            "Default Model",
            "기본값",
            "@DEFAULT",
            "google/@DEFAULT",
        ] {
            header["model"] = json!(alias);
            fs::write(
                &path,
                format!("{header}\n{}\n{}\n", message(1, chosen), message(2, alias)),
            )
            .unwrap();
            let mut snapshot = store.load(id).unwrap();
            assert!(snapshot.model.is_none(), "{alias}");
            let reply = snapshot.messages[1].reply.as_mut().unwrap();
            assert!(reply.model.is_none(), "{alias}");

            reply.model = Some(alias.into());
            snapshot.model = Some(alias.into());
            assert_eq!(snapshot.last_model(), Some(chosen), "{alias}");
            store.save_snapshot_atomic(&snapshot).unwrap();
            let saved: Vec<Value> = fs::read_to_string(&path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert!(saved[0].get("model").is_none(), "{alias}");
            assert!(
                saved[2]["message"]["reply"].get("model").is_none(),
                "{alias}"
            );
            let transcript = conversation_messages_to_omp_transcript_with_timestamps(
                snapshot.messages,
                &snapshot.message_timestamps,
            );
            assert_eq!(transcript[0]["model"], chosen);
            assert!(transcript[1].get("model").is_none(), "{alias}");
        }
    }

    #[test]
    fn antigravity_reopen_keeps_the_latest_reply_model_through_default_overrides() {
        use crate::agent::types::ProviderCliKind;

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let native_id = "bot-home";
        let id = cli_journal_id(backend, native_id);
        let mut snapshot = JournalSnapshot::empty(&id);
        snapshot.backend = Some(backend);
        snapshot.model = Some("original".into());
        assert_eq!(snapshot.last_model(), Some("original"));
        let chosen = "google/gemini-4-neon";
        let mut answer = ConversationMessage::assistant("hello");
        answer.reply = Some(Box::new(ReplyMeta {
            model: Some(chosen.into()),
            ..Default::default()
        }));
        snapshot.messages.push(answer);
        snapshot
            .messages
            .push(ConversationMessage::assistant("unreported"));
        let path = store.save_snapshot_atomic(&snapshot).unwrap();

        let mut journal = CliTranscriptJournal::new(
            backend,
            dir.path().into(),
            Some("@default".into()),
            Some(store.clone()),
            Some(native_id),
        );
        let mut input = TurnInput::text("continue");
        input.model_override = Some("@default".into());
        journal.record_input(&input).unwrap();
        for event in [
            AgentEvent::TurnStarted {
                turn_id: None,
                model: Some("@default".into()),
                resume_handle: None,
            },
            AgentEvent::TextDelta {
                text: "resumed".into(),
                block_index: None,
            },
            AgentEvent::TurnFinished {
                turn_id: None,
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
        ] {
            journal.observe_event(&event, None).unwrap();
        }
        assert_eq!(journal.omp_messages().last().unwrap()["model"], chosen);
        assert_eq!(store.load(&id).unwrap().last_model(), Some(chosen));
        assert!(!fs::read_to_string(path).unwrap().contains("@default"));
    }

    /// Every provider CLI's stored conversation reads back prompt, reply, prompt, reply: a reopened tab shows each
    /// reply under the prompt that started it (the owner's report, 3 Dec 2026, was a reply above "안녕").
    #[test]
    fn cli_transcript_journal_reloads_several_turns_in_the_order_they_were_said() {
        use crate::agent::types::{ProviderCliKind, TurnFinishReason};

        for kind in [
            ProviderCliKind::Antigravity,
            ProviderCliKind::ClaudeCode,
            ProviderCliKind::Codex,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store = Arc::new(JournalStore::new(dir.path()));
            let backend = BackendId::ProviderCli(kind);
            let native_id = "sess-order";
            let mut writer = CliTranscriptJournal::new(
                backend,
                PathBuf::from("/repo"),
                None,
                Some(Arc::clone(&store)),
                None,
            );
            for (prompt, reply, level) in [
                ("안녕", "안녕하세요! 무엇을 도와드릴까요?", "low"),
                ("날씨 알려줘", "맑음", "high"),
            ] {
                let mut input = TurnInput::text(prompt);
                input.model_override = Some("chosen".into());
                input.effort = Some(level.into());
                writer.record_input(&input).unwrap();
                for event in [
                    AgentEvent::TurnStarted {
                        turn_id: None,
                        model: (level == "high").then(|| "reported".into()),
                        resume_handle: Some(Box::new(ResumeHandle::new(backend, native_id))),
                    },
                    AgentEvent::TextDelta {
                        text: reply.to_owned(),
                        block_index: Some(0),
                    },
                    AgentEvent::Usage {
                        usage: TokenUsage {
                            output_tokens: 42,
                            ..Default::default()
                        },
                    },
                    AgentEvent::TurnFinished {
                        turn_id: None,
                        reason: TurnFinishReason::Completed,
                        resume_handle: Some(Box::new(ResumeHandle::new(backend, native_id))),
                    },
                ] {
                    writer.observe_event(&event, None).unwrap();
                }
            }

            let restored = CliTranscriptJournal::new(
                backend,
                PathBuf::from("/repo"),
                None,
                Some(store),
                Some(native_id),
            );
            let replies = restored.omp_messages();
            assert_eq!(replies[1]["model"], "chosen");
            assert_eq!(replies[1]["thinkingLevel"], "low");
            assert_eq!(replies[3]["model"], "reported");
            assert_eq!(replies[3]["thinkingLevel"], "high");
            assert_eq!(replies[3]["usage"]["output"], 42);
            let said: Vec<String> = restored
                .omp_messages()
                .iter()
                .map(|m| {
                    format!(
                        "{}:{}",
                        m["role"].as_str().unwrap(),
                        m["content"][0]["text"].as_str().unwrap()
                    )
                })
                .collect();
            assert_eq!(
                said,
                [
                    "user:안녕",
                    "assistant:안녕하세요! 무엇을 도와드릴까요?",
                    "user:날씨 알려줘",
                    "assistant:맑음",
                ],
                "{kind:?}"
            );
        }
    }

    #[test]
    fn cli_transcript_journal_propagates_create_and_append_failures_without_swallowing() {
        use crate::agent::types::ProviderCliKind;

        let dir = tempfile::tempdir().unwrap();
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);

        // 1. Journal root blocked by a regular file => `create_if_absent` fails and propagates.
        let blocking_file = dir.path().join("not-a-dir");
        fs::write(&blocking_file, b"blocker").unwrap();
        let bad_store = Arc::new(JournalStore::new(&blocking_file));
        let mut journal =
            CliTranscriptJournal::new(backend, PathBuf::from("/repo"), None, Some(bad_store), None);
        // Before a native_id is bound, user history buffers in memory.
        journal
            .record_user("Remember this", &[], None, None)
            .unwrap();
        // Binding / checkpointing MUST fail instead of silently swallowing create_if_absent error.
        let create_err = journal
            .flush_checkpoint("claude-create-fail")
            .expect_err("journal create failure must propagate");
        assert!(
            matches!(create_err, AgentError::Transport { .. }),
            "expected Transport IO error, got: {create_err:?}"
        );
        assert_eq!(journal.persisted_count, 0);
        assert_eq!(journal.omp_messages().len(), 1);

        // 2. Append failure after header exists => `append_entry` fails and propagates.
        let good_dir = dir.path().join("journals");
        let store = Arc::new(JournalStore::new(&good_dir));
        let mut journal2 = CliTranscriptJournal::new(
            backend,
            PathBuf::from("/repo"),
            None,
            Some(Arc::clone(&store)),
            Some("claude-append-fail"),
        );
        journal2
            .record_user("First message", &[], None, None)
            .unwrap();
        assert_eq!(journal2.persisted_count, 1);

        // Replace the journal file with a directory so subsequent `append_entry` fails on all OSes.
        let jid = cli_journal_id(backend, "claude-append-fail");
        let jpath = store.path_for(&jid).unwrap();
        fs::remove_file(&jpath).unwrap();
        fs::create_dir(&jpath).unwrap();

        let append_err = journal2
            .flush_checkpoint("claude-append-fail")
            .expect_err("journal append failure must propagate during checkpoint");
        assert!(
            matches!(append_err, AgentError::Transport { .. }),
            "expected Transport IO error on checkpoint append, got: {append_err:?}"
        );
    }

    #[test]
    fn partial_checkpoint_write_retry_repairs_tail_and_reloads_losslessly() {
        use crate::agent::types::{ProviderCliKind, TurnFinishReason};

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let native_id = "codex-partial-ckpt";

        let mut journal = CliTranscriptJournal::new(
            backend,
            PathBuf::from("/repo"),
            Some("gpt-5.3-codex".to_owned()),
            Some(Arc::clone(&store)),
            Some(native_id),
        );
        journal
            .record_user("Remember alpha", &[], None, None)
            .unwrap();
        journal
            .observe_event(
                &AgentEvent::TextDelta {
                    text: "Noted alpha.".to_owned(),
                    block_index: Some(0),
                },
                None,
            )
            .unwrap();
        journal
            .observe_event(
                &AgentEvent::TurnFinished {
                    turn_id: Some("t1".to_owned()),
                    reason: TurnFinishReason::Completed,
                    resume_handle: Some(Box::new(ResumeHandle::new(backend, native_id))),
                },
                None,
            )
            .unwrap();

        let jid = cli_journal_id(backend, native_id);
        let jpath = store.path_for(&jid).unwrap();
        let seq_before_retry = journal.next_seq;

        // 1. Simulate a POSIX partial write mid-checkpoint (half-written JSONL line without `\n`).
        {
            let mut f = OpenOptions::new().append(true).open(&jpath).unwrap();
            f.write_all(b"{\"type\":\"checkpoint\",\"seq\":3,\"timestamp_m")
                .unwrap();
            f.flush().unwrap();
        }

        // Retrying flush_checkpoint must NOT leave interior corruption; it must repair the tail
        // atomically and advance next_seq only after the full checkpoint write succeeds.
        journal.flush_checkpoint(native_id).unwrap();
        assert_eq!(journal.next_seq, seq_before_retry + 1);

        let snap = store.load(&jid).unwrap();
        assert!(
            !snap.recovered_corrupt_tail,
            "retrying checkpoint after partial write must leave a clean journal"
        );
        assert_eq!(snap.messages.len(), 2);
        assert_eq!(snap.messages[0].content, "Remember alpha");
        assert_eq!(snap.messages[1].content, "Noted alpha.");

        // 2. Also simulate a partial write with invalid UTF-8 + trailing newline before a second retry.
        {
            let mut f = OpenOptions::new().append(true).open(&jpath).unwrap();
            f.write_all(b"{\"type\":\"checkpoint\",\"seq\":4,\"broken\":\"\xE2\x82\n")
                .unwrap();
            f.flush().unwrap();
        }
        journal.flush_checkpoint(native_id).unwrap();
        assert_eq!(journal.next_seq, seq_before_retry + 2);

        let snap2 = store.load(&jid).unwrap();
        assert!(!snap2.recovered_corrupt_tail);
        assert_eq!(snap2.messages.len(), 2);

        // Full CliTranscriptJournal reload restores 100% of the conversation losslessly.
        let restored = CliTranscriptJournal::new(
            backend,
            PathBuf::from("/repo"),
            None,
            Some(store),
            Some(native_id),
        );
        let msgs = restored.omp_messages();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["content"][0]["text"], "Remember alpha");
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["content"][0]["text"], "Noted alpha.");
    }

    // ---- Wave 1B: turn lifecycle checkpoints and crash recovery ------------------------------------------------------

    use crate::agent::types::{ProviderCliKind, TurnFinishReason};

    const CRASH_NATIVE_ID: &str = "claude-crash-1";

    fn crash_backend() -> BackendId {
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode)
    }

    fn open_cli(store: &Arc<JournalStore>) -> CliTranscriptJournal {
        CliTranscriptJournal::new(
            crash_backend(),
            PathBuf::from("/repo"),
            Some("claude-sonnet-4-6".to_owned()),
            Some(Arc::clone(store)),
            Some(CRASH_NATIVE_ID),
        )
    }

    #[test]
    fn billing_keeps_each_call_and_the_late_charge_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let mut journal = open_cli(&store);
        journal.record_user("start", &[], None, Some(1)).unwrap();
        journal
            .observe_event(
                &AgentEvent::TextDelta {
                    text: "answer".to_owned(),
                    block_index: None,
                },
                Some(1),
            )
            .unwrap();
        for (output_tokens, cost_usd) in [(42, None), (42, None), (0, Some(0.25))] {
            journal
                .observe_event(
                    &AgentEvent::Usage {
                        usage: TokenUsage {
                            output_tokens,
                            cost_usd,
                            ..Default::default()
                        },
                    },
                    Some(1),
                )
                .unwrap();
        }
        journal
            .observe_event(
                &AgentEvent::TurnFinished {
                    turn_id: None,
                    reason: crate::agent::types::TurnFinishReason::Completed,
                    resume_handle: None,
                },
                Some(1),
            )
            .unwrap();
        let snapshot = store
            .load(&cli_journal_id(crash_backend(), CRASH_NATIVE_ID))
            .unwrap();
        assert_eq!(snapshot.usage_records.len(), 3);
        assert!(
            snapshot
                .usage_records
                .iter()
                .all(|u| u.model.as_deref() == Some("claude-sonnet-4-6"))
        );
        let restored = store
            .catalog_mail(&cli_journal_id(crash_backend(), CRASH_NATIVE_ID))
            .unwrap();
        assert_eq!(
            restored
                .usage_records
                .iter()
                .filter_map(|u| u.cost_usd)
                .sum::<f64>(),
            0.25
        );
        assert_eq!(snapshot.total_usage.output_tokens, 84);
        assert_eq!(snapshot.total_usage.cost_usd, Some(0.25));
        assert_eq!(
            snapshot.messages[1].reply.as_ref().unwrap().usage["recorded"],
            true
        );
        assert_eq!(open_cli(&store).omp_messages()[1]["usage"]["output"], 42);
    }

    #[test]
    fn billing_cost_resumes_from_legacy_replies_then_uses_the_saved_counter() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let id = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        store
            .create_new(&JournalHeader::new(&id, crash_backend()))
            .unwrap();
        let mut message = ConversationMessage::assistant("legacy");
        let mut reply = ReplyMeta::default();
        reply.usage.insert("cost".into(), json!({"total":20.5}));
        message.reply = Some(Box::new(reply));
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1,
                    message,
                },
            )
            .unwrap();

        let mut journal = open_cli(&store);
        assert_eq!(journal.usage_baseline().unwrap().1.cost_usd, Some(20.5));
        journal.record_user("start", &[], None, Some(2)).unwrap();
        let counter = |value| TokenUsage {
            cost_usd: Some(value),
            ..Default::default()
        };
        journal.set_usage_baseline(CRASH_NATIVE_ID, counter(23.), Some(2));
        journal.set_usage_baseline(CRASH_NATIVE_ID, counter(24.), Some(1));
        journal.set_usage_baseline("other", counter(88.), Some(2));
        journal
            .observe_event(
                &AgentEvent::Usage {
                    usage: counter(2.5),
                },
                Some(2),
            )
            .unwrap();
        journal.flush_checkpoint(CRASH_NATIVE_ID).unwrap();
        let mut reopened = open_cli(&store);
        assert_eq!(reopened.usage_baseline().unwrap().1.cost_usd, Some(23.));
        let snapshot = store.load(&id).unwrap();
        assert_eq!(snapshot.total_usage.cost_usd, Some(2.5));
        reopened.continue_as("next", 0).unwrap();
        assert!(reopened.usage_baseline().is_none());
        let moved = store
            .load(&cli_journal_id(crash_backend(), "next"))
            .unwrap();
        assert_eq!(snapshot.usage_records, moved.usage_records);
        assert_eq!(snapshot.usage_timestamps, moved.usage_timestamps);
    }

    // A busy blocking pool can leave a successfully submitted checkpoint in memory
    // until after another store replays the same journal. Hold the first worker
    // at startup so the read always wins that race, independent of scheduling.
    fn with_queued_tool(
        read: impl FnOnce(&JournalStore, &str, JournalSnapshot),
    ) -> JournalSnapshot {
        let gate = Arc::new(Mutex::new(()));
        let worker = Arc::clone(&gate);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .on_thread_start(move || drop(worker.relock()))
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let mut producer = open_cli(&store);
        producer
            .record_user("read note", &[], None, Some(1))
            .unwrap();
        let id = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        let before = store.load(&id).unwrap();
        let held = gate.relock();
        producer
            .observe_event(
                &AgentEvent::ToolCallStarted {
                    call_id: "call".into(),
                    name: "Read".into(),
                    arguments: Some(Box::new(json!({"path":"note"}))),
                },
                Some(1),
            )
            .unwrap();
        producer
            .observe_event(
                &AgentEvent::ToolCallFinished {
                    call_id: "call".into(),
                    name: None,
                    output: Some("confirmed".into()),
                    is_error: false,
                },
                Some(1),
            )
            .unwrap();
        let reader = JournalStore::new(dir.path());
        read(&reader, &id, before);
        drop(held);
        drop(producer);
        reader.load(&id).unwrap()
    }

    #[test]
    fn another_store_replays_registered_checkpoints_before_the_worker_runs() {
        for load in [JournalStore::load, JournalStore::catalog_history] {
            with_queued_tool(|reader, id, _| {
                let open = load(reader, id).unwrap().open_turn.unwrap();
                assert_eq!(open.tools.len(), 1, "the reader overtook the queued tool");
                assert_eq!(
                    open.tools[0].result,
                    Some((false, "confirmed".into(), false))
                );
            });
        }
    }

    #[test]
    fn recovery_keeps_a_queued_confirmed_result_once() {
        for stale in [false, true] {
            let snapshot = with_queued_tool(|reader, id, before| {
                let mut snapshot = if stale {
                    before
                } else {
                    reader.load_and_repair(id).unwrap()
                };
                reader.close_interrupted_turn(&mut snapshot).unwrap();
            });
            assert!(snapshot.open_turn.is_none());
            let results = snapshot
                .messages
                .iter()
                .filter(|message| message.tool_call_id.as_deref() == Some("call"))
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>();
            assert_eq!(results, ["confirmed"]);
        }
    }

    fn hold_journal(path: PathBuf) -> impl FnOnce() {
        // A competing disk operation owns the stripe until the producer has accepted the burst.
        // The timeout only breaks a deadlock in a synchronous writer.
        let (sent, received) = std::sync::mpsc::channel();
        let (locked, ready) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _guard = journal_lock_for(&path).relock();
            locked.send(()).unwrap();
            received
                .recv_timeout(std::time::Duration::from_secs(5))
                .is_ok()
        });
        ready.recv().unwrap();
        move || {
            let _ = sent.send(());
            assert!(holder.join().unwrap(), "the disk stalled the event reader");
        }
    }

    #[tokio::test]
    async fn direct_journal_yields_the_runtime_until_the_write_completes() {
        use crate::agent::adapter::AgentAdapter;
        use crate::agent::backends::direct_api::{DirectApiAdapter, NoopToolExecutor};
        use crate::agent::types::SessionSpec;
        let dir = tempfile::tempdir().unwrap();
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_journal_dir(dir.path());
        let session = adapter
            .start(SessionSpec::new("direct-test", dir.path()))
            .await
            .unwrap();
        let store = JournalStore::new(dir.path());
        let id = &session.resume_handle().unwrap().native_id;
        let release = hold_journal(store.path_for(id).unwrap());
        let mut write = adapter.steer(&session, TurnInput::text("hello"));
        let initial = write
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        release();
        assert!(initial.is_pending());
        write.await.unwrap();
        assert_eq!(store.load(id).unwrap().messages[0].content, "hello");
    }

    #[tokio::test]
    async fn queued_cli_updates_keep_reading_while_the_journal_is_busy_and_reopen_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let mut journal = open_cli(&store);
        journal.record_user("start", &[], None, Some(1)).unwrap();
        let id = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        let path = store.path_for(&id).unwrap();

        let release = hold_journal(path);
        for n in 1..=100 {
            journal
                .observe_event(
                    &AgentEvent::Usage {
                        usage: TokenUsage {
                            context_tokens: Some(n),
                            ..Default::default()
                        },
                    },
                    Some(1),
                )
                .unwrap();
        }
        journal
            .observe_event(
                &AgentEvent::ToolCallStarted {
                    call_id: "call".into(),
                    name: "Read".into(),
                    arguments: Some(Box::new(json!({"path":"note"}))),
                },
                Some(1),
            )
            .unwrap();
        journal
            .observe_event(
                &AgentEvent::ToolCallFinished {
                    call_id: "call".into(),
                    name: None,
                    output: Some("data".into()),
                    is_error: false,
                },
                Some(1),
            )
            .unwrap();
        release();

        journal
            .observe_event(
                &AgentEvent::TurnFinished {
                    turn_id: None,
                    reason: TurnFinishReason::Completed,
                    resume_handle: None,
                },
                Some(1),
            )
            .unwrap();
        let fresh = JournalStore::new(dir.path());
        let snap = fresh.load(&id).unwrap();
        assert_eq!(snap.context_reading().unwrap().tokens, Some(100));
        assert_eq!(
            snap.last_turn_outcome,
            Some(TurnCheckpointOutcome::Completed)
        );
        assert!(snap.open_turn.is_none());
        assert_eq!(
            call_ids(&snap.messages),
            (vec!["call".to_owned()], vec!["call".to_owned()])
        );
        assert!(matches!(
            &lifecycle_records(&fresh, &id)[..],
            [
                TurnCheckpoint::InputAccepted { .. },
                TurnCheckpoint::ToolStarted { .. },
                TurnCheckpoint::ToolResult { .. },
                TurnCheckpoint::Finished { .. },
            ]
        ));
        let lines = fs::read_to_string(fresh.path_for(&id).unwrap()).unwrap();
        assert!(lines.matches(ContextReading::JOURNAL_KEY).count() <= 2);
    }

    #[test]
    fn moving_a_stopped_chat_preserves_the_account_title_and_every_transcript_byte() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = crash_backend();
        let id = "move-chat";
        let from = dir.path().join("모모-2");
        let to = dir.path().join("모모");
        let mut header = JournalHeader::new(id, backend);
        header.cwd = Some(from.clone());
        header
            .metadata
            .insert("accountId".into(), "same-account".into());
        store.create_new(&header).unwrap();
        store
            .set_catalog_title(id, backend, "Conversation")
            .unwrap();
        let path = store.path_for(id).unwrap();
        let suffix = b"unmodified transcript\r\nincluding a torn tail";
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(suffix)
            .unwrap();
        assert!(
            store
                .move_catalog_cwd(id, backend, dir.path(), &to)
                .is_err()
        );
        for _ in 0..2 {
            store.move_catalog_cwd(id, backend, &from, &to).unwrap();
            let after = store.header(id).unwrap().unwrap();
            assert_eq!(after.cwd.as_ref(), Some(&to));
            assert_eq!(after.metadata["accountId"], "same-account");
            assert_eq!(after.metadata["sessionTitle"], "Conversation");
            assert!(std::fs::read(&path).unwrap().ends_with(suffix));
        }
        store.move_catalog_cwd(id, backend, &to, &from).unwrap();
        assert_eq!(store.header(id).unwrap().unwrap().cwd, Some(from));
    }

    #[test]
    fn a_warm_journal_detects_replacements_and_torn_appends_before_the_durable_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = crash_backend();
        let id = "active";
        store.create_new(&JournalHeader::new(id, backend)).unwrap();
        let mut writer = JournalWriter::default();
        let usage = |seq| JournalEntry::Usage {
            seq,
            timestamp_ms: seq,
            usage: TokenUsage {
                input_tokens: seq,
                ..Default::default()
            },
        };
        writer
            .append(&store, id, &[usage(1), usage(2)], false)
            .unwrap();
        assert!(writer.open.is_some());
        store.set_catalog_title(id, backend, "New title").unwrap();
        writer.append(&store, id, &[usage(3)], false).unwrap();
        append_torn_line(&store, id);
        writer.append(&store, id, &[usage(4)], true).unwrap();
        assert!(writer.open.is_none());
        let reopened = JournalStore::new(dir.path()).load(id).unwrap();
        assert_eq!(reopened.metadata["sessionTitle"], "New title");
        assert!(!reopened.recovered_corrupt_tail);
        assert_eq!(reopened.usage_records.len(), 4);
        assert_eq!(reopened.total_usage.input_tokens, 10);
    }

    #[tokio::test]
    async fn a_failed_background_write_reaches_the_checkpoint_and_retries_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let mut journal = open_cli(&store);
        journal.record_user("start", &[], None, Some(1)).unwrap();
        let id = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        let path = store.path_for(&id).unwrap();
        let backup = path.with_extension("bak");
        fs::rename(&path, &backup).unwrap();
        fs::create_dir(&path).unwrap();
        journal
            .observe_event(
                &AgentEvent::Usage {
                    usage: TokenUsage {
                        context_tokens: Some(99),
                        ..Default::default()
                    },
                },
                Some(1),
            )
            .unwrap();
        assert!(journal.flush_checkpoint(CRASH_NATIVE_ID).is_err());
        fs::remove_dir(&path).unwrap();
        fs::rename(&backup, &path).unwrap();
        journal.flush_checkpoint(CRASH_NATIVE_ID).unwrap();
        assert_eq!(
            store.load(&id).unwrap().context_reading().unwrap().tokens,
            Some(99)
        );
        assert_eq!(
            fs::read_to_string(path)
                .unwrap()
                .matches(ContextReading::JOURNAL_KEY)
                .count(),
            1
        );
    }

    fn lifecycle_records(store: &JournalStore, jid: &str) -> Vec<TurnCheckpoint> {
        let raw = fs::read_to_string(store.path_for(jid).unwrap()).unwrap();
        raw.lines()
            .filter_map(|line| serde_json::from_str::<JournalEntry>(line).ok())
            .filter_map(|entry| match entry {
                JournalEntry::Checkpoint { turn, .. } => turn,
                _ => None,
            })
            .collect()
    }

    /// Simulates the process dying mid-`write`: half a JSONL line with no terminator.
    fn append_torn_line(store: &JournalStore, jid: &str) {
        let mut file = OpenOptions::new()
            .append(true)
            .open(store.path_for(jid).unwrap())
            .unwrap();
        file.write_all(
            b"{\"type\":\"checkpoint\",\"seq\":999,\"timestamp_ms\":1,\"turn\":{\"tool_res",
        )
        .unwrap();
    }

    /// Every call id of `history`'s assistant tool calls and of its tool results, in order.
    fn call_ids(history: &[ConversationMessage]) -> (Vec<String>, Vec<String>) {
        let declared = history
            .iter()
            .flat_map(|m| m.tool_calls.iter().map(|c| c.call_id.clone()))
            .collect();
        let answered = history
            .iter()
            .filter_map(|m| m.tool_call_id.clone())
            .collect();
        (declared, answered)
    }

    /// Runs a Claude turn's events up to `stop` (an index into the script below), then drops the transcript: the crash.
    fn run_turn_until(store: &Arc<JournalStore>, stop: usize) {
        let backend = crash_backend();
        let mut journal = open_cli(store);
        journal
            .record_user("Read Cargo.toml", &[], Some("turn-1"), Some(1))
            .unwrap();
        let script = [
            AgentEvent::TurnStarted {
                turn_id: Some("turn-1".to_owned()),
                model: None,
                resume_handle: Some(Box::new(ResumeHandle::new(backend, CRASH_NATIVE_ID))),
            },
            // The streamed announcement (no arguments yet): not running.
            AgentEvent::ToolCallStarted {
                call_id: "toolu_1".to_owned(),
                name: "Read".to_owned(),
                arguments: None,
            },
            AgentEvent::TextDelta {
                text: "Reading".to_owned(),
                block_index: Some(0),
            },
            // Reported again whole: it runs now.
            AgentEvent::ToolCallStarted {
                call_id: "toolu_1".to_owned(),
                name: "Read".to_owned(),
                arguments: Some(Box::new(json!({ "file_path": "Cargo.toml" }))),
            },
            AgentEvent::ToolCallFinished {
                call_id: "toolu_1".to_owned(),
                name: Some("Read".to_owned()),
                output: Some("[package]".to_owned()),
                is_error: false,
            },
            AgentEvent::TurnFinished {
                turn_id: Some("turn-1".to_owned()),
                reason: TurnFinishReason::Completed,
                resume_handle: Some(Box::new(ResumeHandle::new(backend, CRASH_NATIVE_ID))),
            },
        ];
        for event in script.iter().take(stop) {
            journal.observe_event(event, None).unwrap();
        }
    }

    /// Reopens the journal twice: the second open must find nothing more to recover (idempotent replay).
    fn reopen_twice(store: &Arc<JournalStore>) -> Vec<ConversationMessage> {
        let first = open_cli(store).history;
        let second = open_cli(store).history;
        assert_eq!(
            first, second,
            "a second open must replay exactly what the first left"
        );
        let snapshot = store
            .load(&cli_journal_id(crash_backend(), CRASH_NATIVE_ID))
            .unwrap();
        assert!(snapshot.open_turn.is_none(), "the recovered turn is closed");
        first
    }

    #[test]
    fn worker_history_steer_and_dispatch_survive_journal_move_without_covering_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let mut journal = open_cli(&store);
        let mut input = TurnInput::text("First");
        input.turn_id = Some(dispatch_turn_id(&input.prompt));
        input.turn_gen = Some(1);
        journal.record_input(&input).unwrap();
        input.prompt = "Steered".into();
        input.turn_id = None;
        input.steer_dispatch = Some(dispatch_turn_id(&input.prompt));
        journal.record_steer(&input).unwrap();
        input.steer_dispatch = None;
        journal.record_steer(&input).unwrap();
        journal
            .observe_event(&turn_end(TurnFinishReason::Completed), Some(1))
            .unwrap();
        journal.continue_as("moved", 0).unwrap();
        let rows = CliTranscriptJournal::new(
            crash_backend(),
            "/repo".into(),
            None,
            Some(store),
            Some("moved"),
        )
        .omp_messages();
        assert_eq!(rows[0]["attribution"], "agent");
        assert_eq!(rows[1]["attribution"], "agent");
        assert!(rows[2].get("attribution").is_none());
    }

    #[test]
    fn steering_does_not_end_a_turn_or_forget_its_open_tool() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let mut journal = open_cli(&store);
        journal
            .record_user("start", &[], Some("turn"), Some(2))
            .unwrap();
        let observe = |journal: &mut CliTranscriptJournal, event| {
            journal.observe_event(&event, Some(2)).unwrap();
        };
        observe(
            &mut journal,
            AgentEvent::ToolCallStarted {
                call_id: "call".into(),
                name: "Read".into(),
                arguments: Some(Box::new(json!({"file_path": "README.md"}))),
            },
        );
        let mut input = TurnInput::text("stale");
        input.turn_gen = Some(1);
        journal.record_steer(&input).unwrap();
        input.turn_gen = Some(2);
        input.prompt = "check tests".into();
        journal.record_steer(&input).unwrap();
        observe(
            &mut journal,
            AgentEvent::ToolCallFinished {
                call_id: "call".into(),
                name: None,
                output: Some("done".into()),
                is_error: false,
            },
        );
        observe(
            &mut journal,
            AgentEvent::TurnFinished {
                turn_id: Some("turn".into()),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
        );
        let history = reopen_twice(&store);
        assert_eq!(history.len(), 4);
        assert_eq!(history[2].content, "check tests");
        assert_eq!(history[3].tool_name.as_deref(), Some("Read"));
        assert_eq!(
            call_ids(&history),
            (vec!["call".to_string()], vec!["call".to_string()])
        );
        let records = lifecycle_records(&store, &cli_journal_id(crash_backend(), CRASH_NATIVE_ID));
        assert!(matches!(
            records.as_slice(),
            [
                TurnCheckpoint::InputAccepted { .. },
                TurnCheckpoint::ToolStarted { .. },
                TurnCheckpoint::ToolResult { .. },
                TurnCheckpoint::Finished {
                    outcome: TurnCheckpointOutcome::Completed,
                    ..
                },
            ]
        ));
    }

    #[test]
    fn crash_after_turn_input_accepted_closes_the_turn_as_interrupted_without_resending() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        // Only the input is accepted; the CLI never started (no TurnStarted).
        run_turn_until(&store, 1);
        let jid = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        append_torn_line(&store, &jid);
        assert!(matches!(
            lifecycle_records(&store, &jid).as_slice(),
            [TurnCheckpoint::InputAccepted { message_index: 0, turn_id: Some(id), turn_gen: Some(1) }] if id == "turn-1"
        ));

        let history = reopen_twice(&store);
        assert_eq!(history.len(), 2, "{history:?}");
        assert_eq!(history[0].role, ConversationRole::User);
        assert_eq!(history[0].content, "Read Cargo.toml");
        assert!(is_interrupted_notice(&history[1]));
        let (declared, answered) = call_ids(&history);
        assert!(declared.is_empty() && answered.is_empty());
        let snapshot = store.load(&jid).unwrap();
        assert_eq!(
            snapshot.last_turn_outcome,
            Some(TurnCheckpointOutcome::Interrupted)
        );
        // The recovery appended messages and its end record only: no input record, so nothing is sent again.
        let records = lifecycle_records(&store, &jid);
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(r, TurnCheckpoint::InputAccepted { .. }))
                .count(),
            1
        );
        assert!(matches!(
            records.last(),
            Some(TurnCheckpoint::Finished {
                outcome: TurnCheckpointOutcome::Interrupted,
                recovered: true
            })
        ));
    }

    #[test]
    fn crash_after_tool_start_marks_the_call_unconfirmed_once_and_never_reruns_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        // Up to and including the whole re-report: the call is running.
        run_turn_until(&store, 4);
        let jid = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        append_torn_line(&store, &jid);
        let records = lifecycle_records(&store, &jid);
        // The announcement wrote nothing; the run wrote one start with the arguments it ran with.
        let starts: Vec<_> = records
            .iter()
            .filter_map(|r| match r {
                TurnCheckpoint::ToolStarted {
                    call_id, arguments, ..
                } => Some((call_id, arguments)),
                _ => None,
            })
            .collect();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0].0, "toolu_1");
        assert_eq!(starts[0].1["file_path"], "Cargo.toml");

        let history = reopen_twice(&store);
        let (declared, answered) = call_ids(&history);
        assert_eq!(
            declared,
            vec!["toolu_1".to_owned()],
            "the call appears once"
        );
        assert_eq!(
            answered,
            vec!["toolu_1".to_owned()],
            "with exactly one result"
        );
        let result = history
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("toolu_1"))
            .unwrap();
        assert!(result.is_error);
        assert_eq!(result.content, UNCONFIRMED_TOOL_RESULT);
        assert!(is_interrupted_notice(history.last().unwrap()));
        // The recovery wrote no start: the call is never run again.
        let starts_after = lifecycle_records(&store, &jid)
            .iter()
            .filter(|r| matches!(r, TurnCheckpoint::ToolStarted { .. }))
            .count();
        assert_eq!(starts_after, 1);
        // The transcript the reopened tab shows carries the call once with its interrupted result.
        let omp = open_cli(&store).omp_messages();
        let tool_calls = omp
            .iter()
            .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
            .filter(|block| block["type"] == "toolCall")
            .count();
        assert_eq!(tool_calls, 1);
    }

    #[test]
    fn crash_after_tool_result_keeps_the_confirmed_result_once_and_closes_the_turn() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        run_turn_until(&store, 5);
        let jid = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        append_torn_line(&store, &jid);

        let history = reopen_twice(&store);
        let (declared, answered) = call_ids(&history);
        assert_eq!(declared, vec!["toolu_1".to_owned()]);
        assert_eq!(answered, vec!["toolu_1".to_owned()]);
        let result = history
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("toolu_1"))
            .unwrap();
        assert!(!result.is_error);
        assert_eq!(result.content, "[package]");
        assert_eq!(result.tool_name.as_deref(), Some("Read"));
        let call = history.iter().flat_map(|m| &m.tool_calls).next().unwrap();
        assert_eq!(call.arguments["file_path"], "Cargo.toml");
        assert!(is_interrupted_notice(history.last().unwrap()));
        assert_eq!(
            store.load(&jid).unwrap().last_turn_outcome,
            Some(TurnCheckpointOutcome::Interrupted)
        );
    }

    #[test]
    fn crash_right_before_the_completion_notification_replays_cleanly_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        // The adapter observed (journaled) the end; it died before the lane heard `TurnFinished`.
        run_turn_until(&store, 6);
        let jid = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        append_torn_line(&store, &jid);
        let before = store.load(&jid).unwrap();
        assert_eq!(
            before.last_turn_outcome,
            Some(TurnCheckpointOutcome::Completed)
        );
        assert!(before.open_turn.is_none());

        let history = reopen_twice(&store);
        // The steps in the order they came: the call (announced before the text), the text, the call's result.
        assert_eq!(history.len(), 4, "{history:?}");
        assert_eq!(history[1].tool_calls.len(), 1);
        assert_eq!(history[2].content, "Reading");
        assert_eq!(history[3].tool_call_id.as_deref(), Some("toolu_1"));
        let (declared, answered) = call_ids(&history);
        assert_eq!(declared, vec!["toolu_1".to_owned()]);
        assert_eq!(answered, vec!["toolu_1".to_owned()]);
        assert!(
            !history.iter().any(is_interrupted_notice),
            "a finished turn is never marked interrupted"
        );
        assert_eq!(
            store.load(&jid).unwrap().last_turn_outcome,
            Some(TurnCheckpointOutcome::Completed)
        );

        // The end record itself lost (the crash hit between the turn's messages and its end): its messages stay once,
        // and the turn is closed as interrupted with nothing duplicated.
        let path = store.path_for(&jid).unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        let kept: Vec<&str> = raw
            .lines()
            .filter(|line| !line.contains("\"finished\""))
            .collect();
        fs::write(&path, format!("{}\n", kept.join("\n"))).unwrap();
        let history = reopen_twice(&store);
        let (declared, answered) = call_ids(&history);
        assert_eq!(declared, vec!["toolu_1".to_owned()]);
        assert_eq!(answered, vec!["toolu_1".to_owned()]);
        assert_eq!(
            history.iter().filter(|m| is_interrupted_notice(m)).count(),
            1
        );
        assert_eq!(
            history
                .iter()
                .filter(|m| m.content == "Read Cargo.toml")
                .count(),
            1
        );
    }

    #[test]
    fn a_pre_wave_1b_journal_opens_unchanged_with_the_same_reader() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let jid = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        // Exactly what v0.7.4 wrote: header, messages and a hibernation checkpoint with no `turn`.
        let header = serde_json::to_string(&JournalEntry::Header(JournalHeader::new(
            &jid,
            crash_backend(),
        )))
        .unwrap();
        let legacy = format!(
            concat!(
                "{header}\n",
                "{{\"type\":\"message\",\"seq\":1,\"timestamp_ms\":2,\"message\":{{\"role\":\"user\",\"content\":\"hi\",\"isError\":false}}}}\n",
                "{{\"type\":\"message\",\"seq\":2,\"timestamp_ms\":3,\"message\":{{\"role\":\"assistant\",\"content\":\"hello\",\"isError\":false}}}}\n",
                "{{\"type\":\"checkpoint\",\"seq\":3,\"timestamp_ms\":4,\"message_count\":2,\"total_usage\":{{}}}}\n",
            ),
            header = header
        );
        let path = store.path_for(&jid).unwrap();
        fs::write(&path, &legacy).unwrap();

        let snapshot = store.load(&jid).unwrap();
        assert_eq!(snapshot.messages.len(), 2);
        assert_eq!(snapshot.last_seq, 3);
        assert!(snapshot.open_turn.is_none());
        assert!(snapshot.last_turn_outcome.is_none());
        assert!(!snapshot.recovered_corrupt_tail);
        let reopened = open_cli(&store);
        assert_eq!(reopened.history.len(), 2);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            legacy,
            "opening an old journal writes nothing"
        );

        // A torn last line of an old journal is dropped and everything before it kept.
        fs::write(
            &path,
            format!("{legacy}{{\"type\":\"message\",\"seq\":4,\"timest"),
        )
        .unwrap();
        let repaired = store.load_and_repair(&jid).unwrap();
        assert!(repaired.recovered_corrupt_tail);
        assert_eq!(repaired.messages.len(), 2);
        assert_eq!(fs::read_to_string(&path).unwrap(), legacy);
    }

    #[test]
    fn lifecycle_records_stay_compact_and_readable_by_an_older_reader() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let mut journal = open_cli(&store);
        journal
            .record_user("go", &[], Some("turn-1"), Some(7))
            .unwrap();
        let jid = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        let lines_before = fs::read_to_string(store.path_for(&jid).unwrap())
            .unwrap()
            .lines()
            .count();
        // Streamed text writes nothing.
        for _ in 0..500 {
            journal
                .observe_event(
                    &AgentEvent::TextDelta {
                        text: "token ".to_owned(),
                        block_index: Some(0),
                    },
                    None,
                )
                .unwrap();
        }
        // A huge result is kept cut.
        journal
            .observe_event(
                &AgentEvent::ToolCallStarted {
                    call_id: "c1".to_owned(),
                    name: "Bash".to_owned(),
                    arguments: Some(Box::new(json!({ "command": "x".repeat(10_000) }))),
                },
                None,
            )
            .unwrap();
        journal
            .observe_event(
                &AgentEvent::ToolCallFinished {
                    call_id: "c1".to_owned(),
                    name: None,
                    output: Some("é".repeat(20_000)),
                    is_error: false,
                },
                None,
            )
            .unwrap();
        let raw = fs::read_to_string(store.path_for(&jid).unwrap()).unwrap();
        assert_eq!(
            raw.lines().count(),
            lines_before + 2,
            "one start and one result, no delta writes"
        );
        assert!(
            raw.lines().all(|line| line.len() < 16 * 1024),
            "every record stays compact"
        );
        let records = lifecycle_records(&store, &jid);
        assert!(matches!(
            &records[2],
            TurnCheckpoint::ToolResult { output_truncated: true, output, .. } if output.len() <= CHECKPOINT_OUTPUT_MAX
        ));

        // v0.7.4's reader (`checkpoint` without `turn`) still parses every lifecycle record.
        #[derive(Deserialize)]
        #[expect(
            dead_code,
            reason = "deserializing these fields checks the legacy reader schema"
        )]
        struct LegacyCheckpoint {
            seq: u64,
            timestamp_ms: u64,
            message_count: usize,
            total_usage: TokenUsage,
        }
        for line in raw
            .lines()
            .filter(|l| l.contains("\"type\":\"checkpoint\""))
        {
            let mut obj: serde_json::Map<String, Value> = serde_json::from_str(line).unwrap();
            obj.remove("type");
            serde_json::from_value::<LegacyCheckpoint>(Value::Object(obj)).unwrap();
        }
    }

    #[test]
    fn a_direct_style_open_turn_answers_every_declared_call_exactly_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let jid = "direct-crash";
        store
            .create_new(&JournalHeader::new(
                jid,
                BackendId::DirectApi(DirectApiProvider::Anthropic),
            ))
            .unwrap();
        let mut seq = 0;
        let put = |entry: JournalEntry| store.append_entry(jid, &entry).unwrap();
        let mut message = |m: ConversationMessage| {
            seq += 1;
            JournalEntry::Message {
                seq,
                timestamp_ms: 1,
                message: m,
            }
        };
        let checkpoint = |seq: u64, turn: TurnCheckpoint| JournalEntry::Checkpoint {
            seq,
            timestamp_ms: 1,
            message_count: 0,
            total_usage: TokenUsage::default(),
            turn: Some(turn),
        };
        put(message(ConversationMessage::user("two reads")));
        put(checkpoint(
            100,
            TurnCheckpoint::InputAccepted {
                message_index: 0,
                turn_id: None,
                turn_gen: Some(3),
            },
        ));
        put(message(ConversationMessage::assistant_with_tools(
            "",
            vec![
                RecordedToolCall {
                    call_id: "a".into(),
                    name: "read_file".into(),
                    arguments: json!({}),
                },
                RecordedToolCall {
                    call_id: "b".into(),
                    name: "write_file".into(),
                    arguments: json!({}),
                },
                RecordedToolCall {
                    call_id: "c".into(),
                    name: "read_file".into(),
                    arguments: json!({}),
                },
            ],
        )));
        put(checkpoint(
            101,
            TurnCheckpoint::tool_started("a", "read_file", &json!({})),
        ));
        put(message(ConversationMessage::tool_result(
            "a",
            "read_file",
            "A",
            false,
        )));
        put(checkpoint(
            102,
            TurnCheckpoint::tool_result("a", Some("read_file"), "A", false),
        ));
        put(checkpoint(
            103,
            TurnCheckpoint::tool_started("b", "write_file", &json!({})),
        ));
        // Crash: `b` ran (or not) without a confirmed result; `c` never started.

        let mut snapshot = store.load_and_repair(jid).unwrap();
        assert_eq!(store.close_interrupted_turn(&mut snapshot).unwrap(), 3);
        let again = store.load(jid).unwrap();
        assert_eq!(again.messages, snapshot.messages);
        let (declared, answered) = call_ids(&again.messages);
        assert_eq!(declared, vec!["a", "b", "c"]);
        assert_eq!(answered, vec!["a", "b", "c"]);
        assert_eq!(again.messages.len(), 6);
        assert_eq!(
            again.messages[2].content, "A",
            "the confirmed result stays as it was"
        );
        assert_eq!(again.messages[3].content, UNCONFIRMED_TOOL_RESULT);
        assert_eq!(again.messages[4].content, NOT_STARTED_TOOL_RESULT);
        assert!(is_interrupted_notice(&again.messages[5]));
        let mut again = again;
        assert_eq!(
            store.close_interrupted_turn(&mut again).unwrap(),
            0,
            "nothing left to recover"
        );
    }

    fn text(text: &str) -> AgentEvent {
        AgentEvent::TextDelta {
            text: text.to_owned(),
            block_index: Some(0),
        }
    }

    fn tool_start(call_id: &str, name: &str) -> AgentEvent {
        AgentEvent::ToolCallStarted {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            arguments: Some(Box::new(json!({ "id": call_id }))),
        }
    }

    fn tool_done(call_id: &str, output: &str) -> AgentEvent {
        AgentEvent::ToolCallFinished {
            call_id: call_id.to_owned(),
            name: None,
            output: Some(output.to_owned()),
            is_error: false,
        }
    }

    fn turn_end(reason: TurnFinishReason) -> AgentEvent {
        AgentEvent::TurnFinished {
            turn_id: None,
            reason,
            resume_handle: None,
        }
    }

    #[test]
    fn codex_delivery_is_bound_to_the_last_completed_turn_and_account() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let open = |account: &str, native: &str| {
            CliTranscriptJournal::new(
                BackendId::ProviderCli(ProviderCliKind::Codex),
                dir.path().into(),
                None,
                Some(Arc::clone(&store)),
                Some(native),
            )
            .with_account(Some(account.into()))
        };
        let delivered = || {
            let mut journal = open("a", "thread");
            journal.record_user("task", &[], None, Some(1)).unwrap();
            journal.confirm_codex_delivery("t1", || Some("digest".into()));
            journal
                .observe_event(&turn_end(TurnFinishReason::Completed), Some(1))
                .unwrap();
            journal.flush_checkpoint("thread").unwrap();
        };
        delivered();
        let mut journal = open("a", "thread");
        assert_eq!(journal.codex_instructions("t1").as_deref(), Some("digest"));
        assert_eq!(journal.codex_instructions("t2"), None);
        assert_eq!(open("b", "thread").codex_instructions("t1"), None);
        assert_eq!(open("a", "other").codex_instructions("t1"), None);
        journal
            .observe_event(
                &AgentEvent::SessionStateChanged {
                    state: crate::agent::SessionLifecycleState::Running,
                    detail: Some(crate::agent::turn_state::DETAIL_COMPACTED.into()),
                },
                None,
            )
            .unwrap();
        journal.flush_checkpoint("thread").unwrap();
        assert_eq!(open("a", "thread").codex_instructions("t1"), None);
        delivered();
        let mut interrupted = open("a", "thread");
        interrupted.record_user("next", &[], None, Some(2)).unwrap();
        interrupted
            .observe_event(&turn_end(TurnFinishReason::Interrupted), Some(2))
            .unwrap();
        interrupted.flush_checkpoint("thread").unwrap();
        assert_eq!(open("a", "thread").codex_instructions("t1"), None);
    }

    #[test]
    fn the_call_that_writes_a_summary_is_billed_and_is_no_replys() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let state = |detail: &str| AgentEvent::SessionStateChanged {
            state: crate::agent::SessionLifecycleState::Running,
            detail: Some(detail.into()),
        };
        let call = |input_tokens, output_tokens| AgentEvent::Usage {
            usage: TokenUsage {
                input_tokens,
                output_tokens,
                context_tokens: Some(input_tokens),
                ..TokenUsage::default()
            },
        };
        let mut journal = open_cli(&store);
        journal
            .record_user("go", &[], Some("turn-1"), Some(1))
            .unwrap();
        for event in [
            text("done"),
            call(900, 9),
            state(crate::agent::turn_state::DETAIL_COMPACTING),
            call(1_000, 200),
            state(crate::agent::turn_state::DETAIL_COMPACTED),
            turn_end(TurnFinishReason::Completed),
        ] {
            journal.observe_event(&event, Some(1)).unwrap();
        }
        // One asked for between two turns, whose call the next reply must not take over either.
        journal.begin_compaction(Some(2)).unwrap();
        for event in [
            call(1_000, 200),
            text("a summary nobody reads"),
            turn_end(TurnFinishReason::Completed),
        ] {
            journal.observe_event(&event, Some(2)).unwrap();
        }
        journal
            .record_user("again", &[], Some("turn-3"), Some(3))
            .unwrap();
        for event in [
            text("done too"),
            call(300, 3),
            turn_end(TurnFinishReason::Completed),
        ] {
            journal.observe_event(&event, Some(3)).unwrap();
        }
        journal.flush_checkpoint(CRASH_NATIVE_ID).unwrap();

        let id = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        let kept = store.load(&id).unwrap();
        assert_eq!(kept.messages.len(), 4);
        assert_eq!(kept.usage_records.len(), 4);
        let outputs: Vec<_> = kept
            .messages
            .iter()
            .filter_map(|message| message.reply.as_ref()?.usage.get("output")?.as_u64())
            .collect();
        assert_eq!(outputs, [9, 3]);
    }

    /// B1: a message sent while a turn runs replaces it (every CLI runs it as a new turn). The new turn gets its own
    /// input record, the replaced one ends first (aborted), and the replaced turn's late end and output never touch
    /// the new turn: its tool records survive a crash and recovery closes it with them.
    #[test]
    fn a_replacement_turn_keeps_its_own_checkpoints_and_the_replaced_turns_late_end_never_closes_it()
     {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let jid = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
        {
            let mut journal = open_cli(&store);
            journal
                .record_user("first", &[], Some("turn-1"), Some(1))
                .unwrap();
            journal
                .observe_event(&text("Working on A"), Some(1))
                .unwrap();
            journal
                .observe_event(&tool_start("a1", "Bash"), Some(1))
                .unwrap();
            // The person sends B while A runs.
            journal
                .record_user("second", &[], Some("turn-2"), Some(2))
                .unwrap();
            // A's process dies late: its last output and its end, tagged with A's generation.
            journal.observe_event(&text("late A"), Some(1)).unwrap();
            journal
                .observe_event(&turn_end(TurnFinishReason::Interrupted), Some(1))
                .unwrap();
            journal
                .observe_event(&tool_start("b1", "Read"), Some(2))
                .unwrap();
            journal
                .observe_event(&tool_done("b1", "B read it"), Some(2))
                .unwrap();
            // The crash: B never ends.
        }
        let records = lifecycle_records(&store, &jid);
        let kinds: Vec<String> = records
            .iter()
            .map(|r| match r {
                TurnCheckpoint::InputAccepted { turn_gen, .. } => format!("input:{turn_gen:?}"),
                TurnCheckpoint::ToolStarted { call_id, .. } => format!("start:{call_id}"),
                TurnCheckpoint::ToolResult { call_id, .. } => format!("result:{call_id}"),
                TurnCheckpoint::Finished { outcome, .. } => format!("end:{outcome:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                "input:Some(1)",
                "start:a1",
                "end:Aborted",
                "input:Some(2)",
                "start:b1",
                "result:b1",
            ],
            "B has its own turn; A's late end closed nothing"
        );

        let history = reopen_twice(&store);
        let texts: Vec<(ConversationRole, String)> = history
            .iter()
            .map(|m| (m.role, m.content.clone()))
            .collect();
        assert_eq!(texts[0], (ConversationRole::User, "first".to_owned()));
        assert_eq!(
            texts[1],
            (ConversationRole::Assistant, "Working on A".to_owned())
        );
        assert_eq!(texts[2], (ConversationRole::User, "second".to_owned()));
        assert!(
            !history.iter().any(|m| m.content.contains("late A")),
            "the replaced turn's late output is nobody's"
        );
        // B's confirmed result is kept once, and B (not A) is the turn recovery closed.
        let b_results: Vec<&ConversationMessage> = history
            .iter()
            .filter(|m| m.tool_call_id.as_deref() == Some("b1"))
            .collect();
        assert_eq!(b_results.len(), 1);
        assert_eq!(b_results[0].content, "B read it");
        assert!(is_interrupted_notice(history.last().unwrap()));
        let snapshot = store.load(&jid).unwrap();
        assert_eq!(
            snapshot.last_turn_outcome,
            Some(TurnCheckpointOutcome::Interrupted)
        );
    }

    /// B5: a reopened conversation shows a turn's steps in the order they ran: text, a call, its result, more text,
    /// the next call, its result, the summary, never the summary ahead of the calls.
    #[test]
    fn a_reopened_turn_keeps_its_text_and_tool_steps_in_the_order_they_ran() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        {
            let mut journal = open_cli(&store);
            journal
                .record_user("check and test", &[], Some("turn-1"), Some(1))
                .unwrap();
            for event in [
                text("Reading the file."),
                tool_start("read-1", "Read"),
                tool_done("read-1", "contents"),
                text("Running the tests."),
                tool_start("test-1", "Bash"),
                tool_done("test-1", "ok"),
                text("All good: the summary."),
                turn_end(TurnFinishReason::Completed),
            ] {
                journal.observe_event(&event, Some(1)).unwrap();
            }
        }
        let shown = open_cli(&store).omp_messages();
        let steps: Vec<String> = shown
            .iter()
            .map(|m| match m["role"].as_str().unwrap() {
                "toolResult" => format!("result:{}", m["toolCallId"].as_str().unwrap()),
                "user" => "user".to_owned(),
                _ => m["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|block| match block["type"].as_str().unwrap() {
                        "toolCall" => format!("call:{}", block["id"].as_str().unwrap()),
                        _ => format!("text:{}", block["text"].as_str().unwrap()),
                    })
                    .collect::<Vec<_>>()
                    .join("+"),
            })
            .collect();
        assert_eq!(
            steps,
            vec![
                "user",
                "text:Reading the file.+call:read-1",
                "result:read-1",
                "text:Running the tests.+call:test-1",
                "result:test-1",
                "text:All good: the summary.",
            ]
        );
    }

    /// B3: before the CLI names its session, a tab's conversation is named by Momo (`momo-pending-…`) and its first
    /// message is on disk under that name: a crash then reopens it (interrupted, nothing re-sent). Once the CLI names
    /// the session, the conversation moves to that name, and the Momo-named journal goes when the turn has ended.
    #[test]
    fn a_first_message_before_the_cli_names_its_session_survives_a_crash_and_moves_to_the_cli_name()
    {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let backend = crash_backend();
        let pending = new_pending_handle(backend).unwrap();
        assert!(is_pending_native_id(&pending.native_id));
        let pending_jid = cli_journal_id(backend, &pending.native_id);
        let open_pending = || {
            CliTranscriptJournal::new(
                backend,
                PathBuf::from("/repo"),
                None,
                Some(Arc::clone(&store)),
                Some(&pending.native_id),
            )
        };
        {
            let mut journal = open_pending();
            journal
                .record_user("first words", &[], Some("turn-1"), Some(1))
                .unwrap();
            // The crash: the CLI never reported a session id.
        }
        assert!(store.exists(&pending_jid).unwrap(), "the input is on disk");
        let reopened = open_pending();
        assert_eq!(reopened.history.len(), 2);
        assert_eq!(reopened.history[0].content, "first words");
        assert!(is_interrupted_notice(&reopened.history[1]));
        drop(reopened);

        // The next turn: the CLI names the session mid-turn.
        let mut journal = open_pending();
        journal
            .record_user("again", &[], Some("turn-2"), Some(2))
            .unwrap();
        journal
            .observe_event(
                &AgentEvent::TurnStarted {
                    turn_id: None,
                    model: None,
                    resume_handle: Some(Box::new(ResumeHandle::new(backend, "cli-named-7"))),
                },
                Some(2),
            )
            .unwrap();
        let named_jid = cli_journal_id(backend, "cli-named-7");
        assert!(store.exists(&named_jid).unwrap());
        assert!(
            store.exists(&pending_jid).unwrap(),
            "kept while the turn that moved it runs"
        );
        journal.observe_event(&text("answer"), Some(2)).unwrap();
        journal
            .observe_event(&turn_end(TurnFinishReason::Completed), Some(2))
            .unwrap();
        assert!(
            !store.exists(&pending_jid).unwrap(),
            "cleaned up at the end"
        );
        let moved = CliTranscriptJournal::new(
            backend,
            PathBuf::from("/repo"),
            None,
            Some(Arc::clone(&store)),
            Some("cli-named-7"),
        );
        let contents: Vec<&str> = moved.history.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(
            contents,
            vec!["first words", INTERRUPTED_TURN_NOTICE, "again", "answer"]
        );
        assert!(store.load(&named_jid).unwrap().open_turn.is_none());
    }

    /// B4 and B11: a turn the CLI never started ends there, as failed when it could not start and as aborted when the
    /// person stopped it first; a restart never revives either as a turn Momo was running, and the backend's own
    /// late end of it adds nothing.
    #[test]
    fn a_turn_that_never_reached_the_cli_ends_as_failed_or_aborted_and_is_not_revived() {
        for (outcome, late) in [
            (TurnCheckpointOutcome::Error, TurnFinishReason::Error),
            (
                TurnCheckpointOutcome::Aborted,
                TurnFinishReason::Interrupted,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store = Arc::new(JournalStore::new(dir.path()));
            let jid = cli_journal_id(crash_backend(), CRASH_NATIVE_ID);
            {
                let mut journal = open_cli(&store);
                journal
                    .record_user("go", &[], Some("turn-1"), Some(1))
                    .unwrap();
                journal
                    .record_not_sent("could not start", outcome, Some(1))
                    .unwrap();
                journal.observe_event(&turn_end(late), Some(1)).unwrap();
            }
            let records = lifecycle_records(&store, &jid);
            assert!(
                matches!(
                    records.as_slice(),
                    [
                        TurnCheckpoint::InputAccepted { .. },
                        TurnCheckpoint::Finished { outcome: recorded, recovered: false },
                    ] if *recorded == outcome
                ),
                "{records:?}"
            );
            let history = reopen_twice(&store);
            assert_eq!(history.len(), 2, "{history:?}");
            assert_eq!(history[1].content, "could not start");
            assert!(!history.iter().any(is_interrupted_notice));
            assert_eq!(store.load(&jid).unwrap().last_turn_outcome, Some(outcome));
        }
    }

    /// agy goes on with a conversation in a new one (its old one held more images than a request can carry): the
    /// journal moves whole, with its title, the old one goes once the turn ends, and the images the new conversation
    /// holds are counted from where it began, also after a reopen.
    #[test]
    fn a_continued_conversation_moves_its_journal_and_counts_media_from_where_it_began() {
        use crate::agent::types::ProviderCliKind;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let image = |bytes: usize| TurnAttachment {
            client_message_id: Some(format!("shot-{bytes}")),
            name: "shot.png".into(),
            mime_type: "image/png".into(),
            data_base64: Some(base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                vec![7u8; bytes],
            )),
            path: None,
        };
        let finished = AgentEvent::TurnFinished {
            turn_id: None,
            resume_handle: None,
            reason: TurnFinishReason::Completed,
        };
        let open = |native: &str| {
            CliTranscriptJournal::new(
                backend,
                "/repo".into(),
                None,
                Some(store.clone()),
                Some(native),
            )
        };
        let mut journal = open("conv-full");
        journal
            .record_user("one", &[image(100)], None, Some(1))
            .unwrap();
        journal.observe_event(&finished, Some(1)).unwrap();
        store
            .set_catalog_title(&cli_journal_id(backend, "conv-full"), backend, "Neon chat")
            .unwrap();
        assert_eq!(journal.turn_input(), 1);
        journal
            .record_user("two", &[image(50)], None, Some(2))
            .unwrap();
        assert_eq!(journal.turn_input(), 1);
        assert_eq!(journal.messages_before(1).len(), 1);
        assert_eq!(journal.media_before(1).bytes, 100);
        assert!(!journal.turn_has_steps());

        journal.continue_as("conv-fresh", 1).unwrap();
        let old = cli_journal_id(backend, "conv-full");
        let new = cli_journal_id(backend, "conv-fresh");
        assert!(
            store.exists(&old).unwrap(),
            "the old journal stays while the turn runs"
        );
        assert_eq!(journal.media_before(2).bytes, 50);
        journal.observe_event(&finished, Some(2)).unwrap();
        assert!(!store.exists(&old).unwrap());
        let header = store.header(&new).unwrap().unwrap();
        assert_eq!(header.metadata["catalogNativeId"], "conv-fresh");
        assert_eq!(header.metadata["sessionTitle"], "Neon chat");
        assert_eq!(header.metadata[PROVIDER_MEDIA_FROM_KEY], "1");
        assert!(!header.metadata.contains_key("previousPendingId"));

        let reopened = open("conv-fresh");
        let messages = reopened.omp_messages();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["content"][1]["clientMessageId"], "shot-100");
        assert_eq!(messages[1]["content"][1]["clientMessageId"], "shot-50");
        assert_eq!(reopened.turn_input(), 2);
        assert_eq!(reopened.media_before(2).bytes, 50);
        assert_eq!(reopened.media_before(2).count, 1);
    }

    /// #693: a conversation that continues another holds the earlier messages only once it answered the message that
    /// carried them, and a reopened tab still knows it has not; a message that never reached the provider (too many
    /// images, stopped before it went) put no images there, while one a crash cut off may have.
    #[test]
    fn a_continuation_waits_for_its_answer_and_an_unsent_message_holds_no_media() {
        use crate::agent::types::ProviderCliKind;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let image = |bytes: usize| TurnAttachment {
            client_message_id: None,
            name: "shot.png".into(),
            mime_type: "image/png".into(),
            data_base64: Some(base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                vec![7u8; bytes],
            )),
            path: None,
        };
        let open = |native: &str| {
            CliTranscriptJournal::new(
                backend,
                "/repo".into(),
                None,
                Some(store.clone()),
                Some(native),
            )
        };
        let mut journal = open("conv-full");
        journal
            .record_user("one", &[image(100)], None, Some(1))
            .unwrap();
        assert!(!journal.handoff_pending());
        journal.continue_as("conv-fresh-1", 0).unwrap();
        assert!(journal.handoff_pending());
        let failed = AgentEvent::TurnFinished {
            turn_id: None,
            resume_handle: None,
            reason: TurnFinishReason::Error,
        };
        journal.observe_event(&failed, Some(1)).unwrap();
        drop(journal);

        let mut journal = open("conv-fresh-1");
        assert!(journal.handoff_pending(), "its first message failed");
        journal
            .record_user("too big", &[image(3000)], None, Some(2))
            .unwrap();
        journal
            .record_not_sent("not sent", TurnCheckpointOutcome::Error, Some(2))
            .unwrap();
        journal.record_user("text", &[], None, Some(3)).unwrap();
        assert_eq!(journal.media_before(journal.turn_input()).bytes, 100);
        assert_eq!(journal.media_before(journal.turn_input()).count, 1);
        let input = journal.turn_input();
        journal.continue_as("conv-fresh-2", input).unwrap();
        journal.handoff_delivered().unwrap();
        assert!(!journal.handoff_pending());
        drop(journal);
        let reopened = open("conv-fresh-2");
        assert!(!reopened.handoff_pending(), "answered");
        assert_eq!(reopened.media_before(input + 1).bytes, 0);

        // A crash cut the turn off: its message may have gone out.
        let mut journal = open("conv-crash");
        journal
            .record_user("cut", &[image(40)], None, Some(1))
            .unwrap();
        drop(journal);
        let mut reopened = open("conv-crash");
        reopened.record_user("next", &[], None, Some(2)).unwrap();
        assert_eq!(reopened.media_before(reopened.turn_input()).bytes, 40);
    }

    #[test]
    fn a_requested_handoff_and_where_the_provider_began_survive_a_reopen() {
        use crate::agent::types::ProviderCliKind;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let open = |native: &str| {
            CliTranscriptJournal::new(
                BackendId::ProviderCli(ProviderCliKind::Antigravity),
                "/repo".into(),
                None,
                Some(store.clone()),
                Some(native),
            )
        };
        let users = |journal: &CliTranscriptJournal| -> Vec<String> {
            let held = journal.provider_messages().iter();
            held.filter(|m| m.role == ConversationRole::User)
                .map(|m| m.content.clone())
                .collect()
        };
        let mut journal = open("conv-old");
        journal.record_user("one", &[], None, Some(1)).unwrap();
        journal.request_handoff("  the API names ").unwrap();
        assert!(journal.handoff_pending());
        drop(journal);

        let mut journal = open("conv-old");
        assert!(journal.handoff_pending());
        assert_eq!(journal.handoff_focus(), Some("the API names"));
        assert_eq!(users(&journal), ["one"]);
        journal.record_user("two", &[], None, Some(2)).unwrap();
        journal.continue_as("conv-new", 0).unwrap();
        // Until it answers, a restart carries the earlier messages and the focus again.
        drop(journal);
        let mut journal = open("conv-new");
        assert_eq!(journal.handoff_focus(), Some("the API names"));
        journal.handoff_delivered().unwrap();
        drop(journal);

        let journal = open("conv-new");
        assert!(!journal.handoff_pending());
        assert_eq!(journal.handoff_focus(), None);
        assert_eq!(
            users(&journal),
            ["two"],
            "the new conversation began with it"
        );
    }
}
