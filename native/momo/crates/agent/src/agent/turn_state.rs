//! The honest state of a non-OMP turn: what a tab's `get_state` says about a Provider CLI or direct API session
//! (`turnState`), apart from what omp settles in its own session.
//!
//! Three kinds of answer, never mixed up:
//! - **Observed**: read from the backend's own events as the lane accepted them ([`TurnObserver`]): the turn's phase
//!   (thinking, a tool running, an approval waiting, compacting, a rate-limit wait, cancelling), the approvals open,
//!   the last provider-confirmed compaction and rate limit, how the last turn ended.
//! - **Unsupported**: Momo cannot do it on this backend ([`Support::Unsupported`]): a `compact` request is refused, never
//!   answered as done.
//! - **Unknown**: the backend does not say ([`Support::Unknown`], `null`): a CLI's own auto-compaction or retry setting,
//!   or compaction on a backend whose events never report it. Never a made-up `false`.
//!
//! The observer only ever sees events the lane accepted for the current turn generation (`TurnGenState`): a superseded
//! turn's late end and anything after the session stopped never reach it, and anything outside a turn it ignores.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{Value, json};

use super::journal::TurnCheckpointOutcome;
use super::types::{
    AgentEvent, BackendId, ProviderCliKind, SessionLifecycleState, streams_tool_arguments,
};

/// `SessionStateChanged.detail` of a backend that reports a compaction running (Claude Code's `status: compacting`,
/// Codex's `contextCompaction` item started).
pub const DETAIL_COMPACTING: &str = "compacting";
/// `SessionStateChanged.detail` of a backend that confirms a compaction finished (Claude Code's `compact_boundary`,
/// Codex's `contextCompaction` item completed or `thread/compacted`).
pub const DETAIL_COMPACTED: &str = "compacted";
/// `Error.code` of a turn that was only to compact ([`super::types::TurnInput::compact`]) when the conversation has
/// nothing to fold into a summary yet: no failure, the tab says so and goes on.
pub const NOTHING_TO_COMPACT: &str = "nothing_to_compact";
/// `Error.code` of a turn that was only to compact and could not.
pub const COMPACTION_FAILED: &str = "compaction_failed";

/// What the running (or last) turn is doing now, as its events showed it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnPhase {
    /// No turn runs.
    #[default]
    Idle,
    /// A prompt went to the backend; nothing of its turn came back yet.
    Starting,
    /// The model works (reasoning, or waiting for its next step).
    Thinking,
    /// The model writes its answer or a tool call.
    Responding,
    /// A tool call runs.
    ToolRunning,
    /// The backend holds an action for the person's approval.
    AwaitingApproval,
    /// The backend compacts the conversation.
    Compacting,
    /// A provider rate or usage limit holds the turn (waiting to retry), or ended it.
    RateLimited,
    /// The person stopped the turn; its end is not confirmed yet.
    Cancelling,
    /// The last turn failed.
    Error,
    /// The last turn was stopped.
    Aborted,
}

/// Whether Momo can use a feature on a backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Support {
    Supported,
    Unsupported,
    /// The backend has it or not and does not tell Momo.
    Unknown,
}

/// What Momo can do and can see on one backend (`turnState.capabilities`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCapabilities {
    /// A `compact` request from Momo.
    pub compact: Support,
    /// The backend compacting by itself (a CLI's own setting).
    pub auto_compaction: Support,
    /// The backend retrying a failed request by itself.
    pub auto_retry: Support,
    /// A queue of messages Momo holds for the tab (none: a message during a turn steers or replaces it).
    pub message_queue: Support,
    /// Whether the backend's events say when it compacts: without it, `compacting` is `null`, not `false`.
    pub compaction_observable: bool,
}

impl TurnCapabilities {
    pub fn for_backend(backend: BackendId) -> Self {
        match backend {
            // Claude Code and Codex compact and retry on their own, under their own settings, and report both. Each
            // also compacts when asked (`/compact`, `thread/compact/start`).
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode | ProviderCliKind::Codex) => Self {
                compact: Support::Supported,
                auto_compaction: Support::Unknown,
                auto_retry: Support::Unknown,
                message_queue: Support::Unsupported,
                compaction_observable: true,
            },
            // Momo compacts an Antigravity chat, asked or by itself, by going on in a new agy conversation
            // (`backends/antigravity/rollover.rs`). What agy folds on its own it still never reports.
            BackendId::ProviderCli(ProviderCliKind::Antigravity) => Self {
                compact: Support::Supported,
                auto_compaction: Support::Supported,
                auto_retry: Support::Unknown,
                message_queue: Support::Unsupported,
                compaction_observable: false,
            },
            // A bare terminal CLI never reports compaction, nor takes a request for one.
            BackendId::ProviderCli(ProviderCliKind::GenericPty) => Self {
                compact: Support::Unsupported,
                auto_compaction: Support::Unknown,
                auto_retry: Support::Unknown,
                message_queue: Support::Unsupported,
                compaction_observable: false,
            },
            BackendId::DirectApi(_) => Self {
                compact: Support::Supported,
                auto_compaction: Support::Supported,
                auto_retry: Support::Supported,
                message_queue: Support::Unsupported,
                compaction_observable: true,
            },
            // omp answers for itself; a lane never asks for it.
            BackendId::Omp => Self {
                compact: Support::Supported,
                auto_compaction: Support::Supported,
                auto_retry: Support::Supported,
                message_queue: Support::Supported,
                compaction_observable: true,
            },
        }
    }
}

/// A provider rate or usage limit the backend reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitNote {
    pub code: String,
    pub message: String,
    /// The backend waits and tries again by itself (the turn goes on); otherwise the limit ended the turn.
    pub retrying: bool,
    /// How long the provider said to wait, when it said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    /// When the provider said the limit resets (Unix ms), when it said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<u64>,
    pub at_ms: u64,
}

/// How an observed event moved a compaction: what the open chat hears as `auto_compaction_start` / `_end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionChange {
    /// A compaction began.
    Started,
    /// The running compaction ended: `confirmed` when the backend reported it done, otherwise it stopped being
    /// reported (the turn ended, or a status that is no longer compacting) without a confirmation.
    Ended { confirmed: bool },
    /// The backend confirmed a compaction it never reported starting.
    Completed,
}

/// The last error the running turn reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorNote {
    pub code: String,
    pub message: String,
}

/// The live state of a non-OMP tab's turns, fed every event the lane accepted ([`Self::observe`]).
#[derive(Debug, Default)]
pub struct TurnObserver {
    phase: TurnPhase,
    /// A turn's prompt went out (or the backend started one) and its end has not come.
    turn_active: bool,
    turn_gen: Option<u64>,
    turn_id: Option<String>,
    pending_approvals: BTreeSet<String>,
    running_tools: BTreeSet<String>,
    /// Calls a streaming backend announced whose arguments are still coming: not running yet.
    announced_tools: BTreeSet<String>,
    compacting: bool,
    last_compaction_ms: Option<u64>,
    rate_limit: Option<RateLimitNote>,
    last_error: Option<ErrorNote>,
    last_outcome: Option<TurnCheckpointOutcome>,
    cancel_requested: bool,
}

impl TurnObserver {
    pub fn phase(&self) -> TurnPhase {
        self.phase
    }

    /// A user steer can interrupt even parallel or partially announced tools.
    /// Keep approvals intact. The adapter confirms the prompt is in flight.
    pub fn can_interrupt_for_steer(&self, generation: u64) -> bool {
        self.turn_active
            && self.turn_gen == Some(generation)
            && !self.cancel_requested
            && self.phase != TurnPhase::AwaitingApproval
            && self.pending_approvals.is_empty()
    }

    pub fn is_compacting(&self) -> bool {
        self.compacting
    }

    pub fn turn_active(&self) -> bool {
        self.turn_active
    }

    /// The lane's generation of the turn this observer follows.
    pub fn turn_gen(&self) -> Option<u64> {
        self.turn_gen
    }

    /// A prompt went to the backend as turn generation `turn_gen`: whatever the last turn left (its rate limit, its
    /// error, a cancel, a compaction it ran) belongs to it. Returns whether that compaction was running (it ended
    /// unconfirmed with the turn it ran in).
    pub fn begin_turn(&mut self, turn_gen: Option<u64>, turn_id: Option<String>) -> bool {
        let was_compacting = self.compacting;
        self.turn_active = true;
        self.turn_gen = turn_gen;
        self.turn_id = turn_id;
        self.pending_approvals.clear();
        self.running_tools.clear();
        self.announced_tools.clear();
        self.compacting = false;
        self.rate_limit = None;
        self.last_error = None;
        self.cancel_requested = false;
        self.phase = TurnPhase::Starting;
        was_compacting
    }

    pub fn manual_compaction_completed(&mut self, now_ms: u64) {
        self.last_compaction_ms = Some(now_ms);
    }

    /// The person stopped the running turn: until its end comes it is cancelling, and the approvals it waited on are
    /// declined (the lane declines them before it interrupts the backend).
    pub fn request_cancel(&mut self) {
        if !self.turn_active {
            return;
        }
        self.cancel_requested = true;
        self.pending_approvals.clear();
        self.phase = TurnPhase::Cancelling;
    }

    /// An approval was answered or withdrawn.
    pub fn approval_closed(&mut self, request_id: &str) {
        if self.pending_approvals.remove(request_id) && self.phase == TurnPhase::AwaitingApproval {
            self.settle(TurnPhase::Thinking);
        }
    }

    /// The session stopped (the tab stops, restarts, switches or starts a new conversation): no turn runs, and nothing
    /// a backend says afterwards changes this until the next turn begins. Returns whether a compaction was running
    /// (it ended unconfirmed).
    pub fn reset(&mut self) -> bool {
        let was_compacting = self.compacting;
        let interrupted = self.turn_active;
        *self = Self {
            last_outcome: if interrupted {
                Some(TurnCheckpointOutcome::Aborted)
            } else {
                self.last_outcome
            },
            last_compaction_ms: self.last_compaction_ms,
            ..Self::default()
        };
        was_compacting
    }

    /// One event the lane accepted for the current turn generation. Returns how it moved a compaction, if it did.
    /// An `ApprovalRequested` given here is one the backend holds for the person: the lane never passes one it
    /// answers by itself (a direct API tab's Ask policy that has no card denies the call and goes on).
    pub fn observe(
        &mut self,
        backend: BackendId,
        event: &AgentEvent,
        now_ms: u64,
    ) -> Option<CompactionChange> {
        if let AgentEvent::TurnStarted { turn_id, .. } = event {
            if !self.turn_active {
                // A turn the backend began without a prompt of the lane's (none of the lane's paths does today).
                self.begin_turn(None, turn_id.clone());
            } else if self.turn_id.is_none() {
                self.turn_id.clone_from(turn_id);
            }
            self.progress(TurnPhase::Thinking);
            return None;
        }
        // Outside a turn nothing changes: a late event of a stopped session or an ended turn says nothing now.
        if !self.turn_active {
            return None;
        }
        let was_compacting = self.compacting;
        match event {
            AgentEvent::TurnStarted { .. }
            | AgentEvent::EffortChanged { .. }
            | AgentEvent::Usage { .. } => {}
            AgentEvent::ThinkingDelta { .. } => self.progress(TurnPhase::Thinking),
            AgentEvent::TextDelta { .. } => self.progress(TurnPhase::Responding),
            AgentEvent::ToolCallStarted {
                call_id, arguments, ..
            } => {
                let has_args = arguments
                    .as_deref()
                    .and_then(Value::as_object)
                    .is_some_and(|map| !map.is_empty());
                let runs = self.announced_tools.contains(call_id)
                    || has_args
                    || !streams_tool_arguments(backend);
                // A call that runs was approved: its card, if it had one, is answered.
                self.pending_approvals.remove(call_id);
                if runs {
                    self.announced_tools.remove(call_id);
                    self.running_tools.insert(call_id.clone());
                    self.progress(TurnPhase::ToolRunning);
                } else {
                    self.announced_tools.insert(call_id.clone());
                    self.progress(TurnPhase::Responding);
                }
            }
            AgentEvent::ToolCallDelta {
                call_id,
                output_delta,
                ..
            } => {
                if output_delta.is_some() {
                    self.announced_tools.remove(call_id);
                    self.running_tools.insert(call_id.clone());
                    self.progress(TurnPhase::ToolRunning);
                }
            }
            AgentEvent::ToolCallFinished { call_id, .. } => {
                // A call with a result (run, or denied) waits on no approval any more.
                self.pending_approvals.remove(call_id);
                self.announced_tools.remove(call_id);
                self.running_tools.remove(call_id);
                let next = if self.running_tools.is_empty() {
                    TurnPhase::Thinking
                } else {
                    TurnPhase::ToolRunning
                };
                self.progress(next);
            }
            AgentEvent::ApprovalRequested { request_id, .. } => {
                if !self.cancel_requested {
                    self.pending_approvals.insert(request_id.clone());
                }
                self.settle(TurnPhase::AwaitingApproval);
            }
            AgentEvent::SessionStateChanged { state, detail } => match (state, detail.as_deref()) {
                (_, Some(detail))
                    if detail.starts_with("rate_limit_error ")
                        && matches!(backend, BackendId::DirectApi(_)) =>
                {
                    self.rate_limit = Some(RateLimitNote {
                        code: "api_retry".into(),
                        message: detail.into(),
                        retrying: true,
                        retry_after_ms: tagged_number(detail, "retry-after-ms"),
                        resets_at_ms: None,
                        at_ms: now_ms,
                    });
                    self.settle(TurnPhase::RateLimited);
                }
                (_, Some(DETAIL_COMPACTING)) => {
                    self.compacting = true;
                    self.settle(TurnPhase::Compacting);
                }
                (_, Some(DETAIL_COMPACTED)) => {
                    self.compacting = false;
                    self.last_compaction_ms = Some(now_ms);
                    self.settle(TurnPhase::Thinking);
                }
                (SessionLifecycleState::WaitingForApproval, _) => {
                    self.settle(TurnPhase::AwaitingApproval);
                }
                // A status that is no longer compacting (Claude Code's `status: null`): the compaction is over,
                // unconfirmed.
                (SessionLifecycleState::Running, _) if self.compacting => {
                    self.compacting = false;
                    self.settle(TurnPhase::Thinking);
                }
                _ => {}
            },
            AgentEvent::Error {
                code,
                message,
                retryable,
            } => {
                if is_informational(code) {
                    return None;
                }
                if is_rate_limit(code, message) {
                    // Direct API reports its internal waits as state. A provider error is final.
                    let backend_retries = !matches!(backend, BackendId::DirectApi(_))
                        && TurnCapabilities::for_backend(backend).auto_retry
                            != Support::Unsupported;
                    self.rate_limit = Some(RateLimitNote {
                        code: code.clone(),
                        message: message.clone(),
                        retrying: *retryable && backend_retries,
                        retry_after_ms: crate::resume::retry_after_ms(Some(message))
                            .map(|ms| ms as u64),
                        resets_at_ms: tagged_number(message, RESETS_AT_TAG),
                        at_ms: now_ms,
                    });
                    self.settle(TurnPhase::RateLimited);
                } else {
                    self.last_error = Some(ErrorNote {
                        code: code.clone(),
                        message: message.clone(),
                    });
                }
            }
            AgentEvent::TurnFinished { reason, .. } => {
                let outcome = TurnCheckpointOutcome::from_finish(*reason);
                self.turn_active = false;
                self.running_tools.clear();
                self.announced_tools.clear();
                self.pending_approvals.clear();
                self.compacting = false;
                self.cancel_requested = false;
                self.last_outcome = Some(outcome);
                // Whatever limit the turn hit, nothing retries it once the turn is over.
                if let Some(limit) = self.rate_limit.as_mut() {
                    limit.retrying = false;
                }
                self.phase = match outcome {
                    TurnCheckpointOutcome::Completed => {
                        self.rate_limit = None;
                        TurnPhase::Idle
                    }
                    TurnCheckpointOutcome::Aborted | TurnCheckpointOutcome::Interrupted => {
                        TurnPhase::Aborted
                    }
                    // A limit that ended the turn stays the reason the tab is held.
                    TurnCheckpointOutcome::Error if self.rate_limit.is_some() => {
                        TurnPhase::RateLimited
                    }
                    TurnCheckpointOutcome::Error => TurnPhase::Error,
                };
            }
        }
        let confirmed = matches!(
            event,
            AgentEvent::SessionStateChanged { detail: Some(detail), .. } if detail == DETAIL_COMPACTED
        );
        match (was_compacting, self.compacting) {
            (false, true) => Some(CompactionChange::Started),
            (true, false) => Some(CompactionChange::Ended { confirmed }),
            (false, false) if confirmed => Some(CompactionChange::Completed),
            _ => None,
        }
    }

    /// The turn moved on: a rate-limit wait it retried through is over, and the phase is `phase` unless something
    /// holds it (a cancel, an open approval, a compaction).
    fn progress(&mut self, phase: TurnPhase) {
        if self.rate_limit.as_ref().is_some_and(|limit| limit.retrying) {
            self.rate_limit = None;
        }
        self.settle(phase);
    }

    fn settle(&mut self, phase: TurnPhase) {
        self.phase = if self.cancel_requested {
            TurnPhase::Cancelling
        } else if !self.pending_approvals.is_empty() {
            TurnPhase::AwaitingApproval
        } else if self.compacting {
            TurnPhase::Compacting
        } else if self.rate_limit.as_ref().is_some_and(|limit| limit.retrying)
            && phase != TurnPhase::RateLimited
        {
            TurnPhase::RateLimited
        } else {
            phase
        };
    }

    /// `turnState` of `get_state`.
    pub fn snapshot(&self, capabilities: TurnCapabilities) -> Value {
        json!({
            "phase": self.phase,
            "active": self.turn_active,
            "turnGeneration": self.turn_gen,
            "turnId": self.turn_id,
            "pendingApprovals": self.pending_approvals.len(),
            "cancelRequested": self.cancel_requested,
            // Observed where the backend reports compaction, unknown where it reports none of its own. One of Momo's
            // that runs is known anywhere.
            "compacting": (capabilities.compaction_observable || self.compacting)
                .then_some(self.compacting),
            "lastCompactionAt": self.last_compaction_ms,
            "rateLimit": self.rate_limit,
            "lastError": self.last_error,
            "lastOutcome": self.last_outcome,
            "capabilities": capabilities,
        })
    }
}

/// The tag a message carries a provider's reset time in (`resets-at-ms: <Unix ms>`), as `retry-after-ms` carries a
/// wait (`resume::retry_after_ms`).
pub const RESETS_AT_TAG: &str = "resets-at-ms";

/// Extracts the provider reset timestamp (Unix ms) tagged with [`RESETS_AT_TAG`] in `message`.
pub fn resets_at_ms(message: &str) -> Option<u64> {
    tagged_number(message, RESETS_AT_TAG)
}

/// The number after `tag` and a `:` or `=` in `message`.
fn tagged_number(message: &str, tag: &str) -> Option<u64> {
    let rest = &message[message.find(tag)? + tag.len()..];
    let rest = rest.trim_start().strip_prefix([':', '='])?.trim_start();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Antigravity's information and warning notices (`antigravity_*_notice`, `*_warning`) are not failures.
fn is_informational(code: &str) -> bool {
    code.strip_prefix("antigravity_").is_some_and(|rest| {
        rest.ends_with("_notice") || rest == "warning" || rest.ends_with("_warning")
    })
}

/// A provider rate or usage limit: by the backend's code (Claude Code's `rate_limit_event`, an API's 429 type,
/// Codex's `usageLimitExceeded`) or by wording a limit uses (`resume::is_limit_error`).
fn is_rate_limit(code: &str, message: &str) -> bool {
    let code = code.to_ascii_lowercase();
    crate::usage::rotation::account_exhausted(&code, message)
        || code == "resource_exhausted"
        || code.contains("rate_limit")
        || code.contains("ratelimit")
        || code.contains("usage_limit")
        || code.contains("usagelimit")
        || crate::resume::is_limit_error(Some(message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{DirectApiProvider, TurnFinishReason};

    const CLAUDE: BackendId = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);

    fn error(code: &str, message: &str, retryable: bool) -> AgentEvent {
        AgentEvent::Error {
            code: code.to_owned(),
            message: message.to_owned(),
            retryable,
        }
    }

    fn finished(reason: TurnFinishReason) -> AgentEvent {
        AgentEvent::TurnFinished {
            turn_id: None,
            reason,
            resume_handle: None,
        }
    }

    fn started() -> AgentEvent {
        AgentEvent::TurnStarted {
            turn_id: Some("t".to_owned()),
            model: None,
            resume_handle: None,
        }
    }

    #[test]
    fn phases_follow_the_backend_events_of_a_turn() {
        let mut obs = TurnObserver::default();
        assert_eq!(obs.phase(), TurnPhase::Idle);
        obs.begin_turn(Some(1), Some("turn-1".to_owned()));
        assert_eq!(obs.phase(), TurnPhase::Starting);
        obs.observe(CLAUDE, &started(), 1);
        assert_eq!(obs.phase(), TurnPhase::Thinking);
        obs.observe(
            CLAUDE,
            &AgentEvent::TextDelta {
                text: "x".into(),
                block_index: None,
            },
            2,
        );
        assert_eq!(obs.phase(), TurnPhase::Responding);
        // Claude announces a call before its arguments: not running yet.
        let announce = AgentEvent::ToolCallStarted {
            call_id: "c".into(),
            name: "Bash".into(),
            arguments: None,
        };
        obs.observe(CLAUDE, &announce, 3);
        assert_eq!(obs.phase(), TurnPhase::Responding);
        obs.observe(CLAUDE, &announce, 4);
        assert_eq!(obs.phase(), TurnPhase::ToolRunning);
        obs.observe(
            CLAUDE,
            &AgentEvent::ToolCallFinished {
                call_id: "c".into(),
                name: None,
                output: None,
                is_error: false,
            },
            5,
        );
        assert_eq!(obs.phase(), TurnPhase::Thinking);
        obs.observe(CLAUDE, &finished(TurnFinishReason::Completed), 6);
        assert_eq!(obs.phase(), TurnPhase::Idle);
        assert!(!obs.turn_active());
        let snap = obs.snapshot(TurnCapabilities::for_backend(CLAUDE));
        assert_eq!(snap["lastOutcome"], "completed");
        assert_eq!(snap["compacting"], false);
    }

    #[test]
    fn compaction_is_observed_where_reported_and_unknown_where_not() {
        let mut obs = TurnObserver::default();
        obs.begin_turn(Some(1), None);
        let compacting = AgentEvent::SessionStateChanged {
            state: SessionLifecycleState::Running,
            detail: Some(DETAIL_COMPACTING.to_owned()),
        };
        obs.observe(CLAUDE, &compacting, 10);
        assert!(obs.is_compacting());
        assert_eq!(obs.phase(), TurnPhase::Compacting);
        // Streamed output does not end a compaction the backend still reports.
        obs.observe(
            CLAUDE,
            &AgentEvent::ThinkingDelta {
                text: "…".into(),
                block_index: None,
            },
            11,
        );
        assert_eq!(obs.phase(), TurnPhase::Compacting);
        let done = AgentEvent::SessionStateChanged {
            state: SessionLifecycleState::Running,
            detail: Some(DETAIL_COMPACTED.to_owned()),
        };
        obs.observe(CLAUDE, &done, 12);
        assert!(!obs.is_compacting());
        let snap = obs.snapshot(TurnCapabilities::for_backend(CLAUDE));
        assert_eq!(snap["lastCompactionAt"], 12);
        assert_eq!(snap["capabilities"]["compact"], "supported");
        assert_eq!(snap["capabilities"]["autoCompaction"], "unknown");
        let agy =
            TurnCapabilities::for_backend(BackendId::ProviderCli(ProviderCliKind::Antigravity));
        assert_eq!(obs.snapshot(agy)["compacting"], Value::Null);
        assert_eq!(agy.compact, Support::Supported);
        // Momo's own move to a new conversation is known while it runs.
        obs.observe(CLAUDE, &compacting, 13);
        assert_eq!(obs.snapshot(agy)["compacting"], true);
        obs.observe(CLAUDE, &done, 14);
        let direct =
            TurnCapabilities::for_backend(BackendId::DirectApi(DirectApiProvider::Anthropic));
        assert_eq!(direct.compact, Support::Supported);
        assert_eq!(direct.auto_compaction, Support::Supported);
        assert_eq!(direct.auto_retry, Support::Supported);
        assert_eq!(obs.snapshot(direct)["compacting"], false);
    }

    #[test]
    fn direct_retry_wait_ends_on_progress_or_final_failure() {
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let mut obs = TurnObserver::default();
        obs.begin_turn(Some(1), None);
        let wait = AgentEvent::SessionStateChanged {
            state: SessionLifecycleState::Running,
            detail: Some("rate_limit_error retry-after-ms=987".into()),
        };
        obs.observe(backend, &wait, 1);
        assert_eq!(obs.phase(), TurnPhase::RateLimited);
        let caps = TurnCapabilities::for_backend(backend);
        assert_eq!(obs.snapshot(caps)["rateLimit"]["retryAfterMs"], 987);
        obs.observe(backend, &started(), 2);
        assert_eq!(obs.snapshot(caps)["rateLimit"], Value::Null);
        obs.observe(backend, &wait, 3);
        obs.observe(backend, &error("rate_limit_error", "HTTP 429", true), 4);
        assert_eq!(obs.snapshot(caps)["rateLimit"]["retrying"], false);
    }

    #[test]
    fn a_rate_limit_wait_is_surfaced_and_cleared_when_the_turn_moves_on() {
        let mut obs = TurnObserver::default();
        obs.begin_turn(Some(1), None);
        obs.observe(
            CLAUDE,
            &error(
                "api_retry",
                "429 rate_limit_error: retry-after-ms=30000",
                true,
            ),
            5,
        );
        assert_eq!(obs.phase(), TurnPhase::RateLimited);
        let snap = obs.snapshot(TurnCapabilities::for_backend(CLAUDE));
        assert_eq!(snap["rateLimit"]["retrying"], true);
        assert_eq!(snap["rateLimit"]["retryAfterMs"], 30000);
        obs.observe(
            CLAUDE,
            &AgentEvent::TextDelta {
                text: "ok".into(),
                block_index: None,
            },
            6,
        );
        assert_eq!(obs.phase(), TurnPhase::Responding);
        assert_eq!(
            obs.snapshot(TurnCapabilities::for_backend(CLAUDE))["rateLimit"],
            Value::Null
        );

        // A usage limit that ends the turn stays the reason after it.
        obs.observe(
            CLAUDE,
            &error(
                "account_quota_exhausted",
                "Account usage limit reached",
                false,
            ),
            7,
        );
        obs.observe(CLAUDE, &finished(TurnFinishReason::Error), 8);
        assert_eq!(obs.phase(), TurnPhase::RateLimited);
        let snap = obs.snapshot(TurnCapabilities::for_backend(CLAUDE));
        assert_eq!(snap["rateLimit"]["code"], "account_quota_exhausted");
        assert_eq!(snap["rateLimit"]["retrying"], false);
        assert_eq!(snap["lastOutcome"], "error");
        // An ordinary failure is no rate limit.
        obs.begin_turn(Some(2), None);
        obs.observe(
            CLAUDE,
            &error("cli_exit_error", "claude exited 1", false),
            9,
        );
        obs.observe(CLAUDE, &finished(TurnFinishReason::Error), 10);
        assert_eq!(obs.phase(), TurnPhase::Error);
    }

    #[test]
    fn steering_can_interrupt_tools_only_in_the_live_generation() {
        let mut obs = TurnObserver::default();
        obs.begin_turn(Some(7), None);
        for arguments in [None, Some(Box::new(json!({"text":"start"})))] {
            obs.observe(
                CLAUDE,
                &AgentEvent::ToolCallStarted {
                    call_id: "mcp".into(),
                    name: "momo_session_open".into(),
                    arguments,
                },
                1,
            );
            assert!(obs.can_interrupt_for_steer(7));
            assert!(!obs.can_interrupt_for_steer(6));
        }
        obs.request_cancel();
        assert!(!obs.can_interrupt_for_steer(7));
        obs.observe(CLAUDE, &finished(TurnFinishReason::Interrupted), 2);
        assert!(!obs.can_interrupt_for_steer(7));
    }

    #[test]
    fn a_cancel_while_an_approval_waits_settles_as_aborted() {
        let mut obs = TurnObserver::default();
        obs.begin_turn(Some(1), None);
        obs.observe(
            CLAUDE,
            &AgentEvent::ApprovalRequested {
                request_id: "r1".into(),
                tool_name: None,
                summary: String::new(),
                kind: crate::agent::ApprovalKind::CommandExecution,
                payload: None,
            },
            1,
        );
        assert_eq!(obs.phase(), TurnPhase::AwaitingApproval);
        assert!(!obs.can_interrupt_for_steer(1));
        obs.request_cancel();
        assert_eq!(obs.phase(), TurnPhase::Cancelling);
        // Late output of the cancelled turn keeps it cancelling.
        obs.observe(
            CLAUDE,
            &AgentEvent::TextDelta {
                text: "x".into(),
                block_index: None,
            },
            2,
        );
        assert_eq!(obs.phase(), TurnPhase::Cancelling);
        obs.observe(CLAUDE, &finished(TurnFinishReason::Interrupted), 3);
        assert_eq!(obs.phase(), TurnPhase::Aborted);
        let snap = obs.snapshot(TurnCapabilities::for_backend(CLAUDE));
        assert_eq!(snap["pendingApprovals"], 0);
        assert_eq!(snap["cancelRequested"], false);
        assert_eq!(snap["lastOutcome"], "aborted");
    }

    #[test]
    fn nothing_after_a_turn_ends_or_the_session_stops_changes_the_state() {
        let mut obs = TurnObserver::default();
        obs.begin_turn(Some(1), None);
        obs.observe(CLAUDE, &started(), 1);
        obs.reset();
        assert_eq!(obs.phase(), TurnPhase::Idle);
        for late in [
            AgentEvent::TextDelta {
                text: "late".into(),
                block_index: None,
            },
            error("rate_limit_error", "429", true),
            finished(TurnFinishReason::Completed),
            AgentEvent::SessionStateChanged {
                state: SessionLifecycleState::Running,
                detail: Some(DETAIL_COMPACTING.to_owned()),
            },
        ] {
            obs.observe(CLAUDE, &late, 2);
            assert_eq!(obs.phase(), TurnPhase::Idle, "{late:?}");
        }
        let snap = obs.snapshot(TurnCapabilities::for_backend(CLAUDE));
        assert_eq!(
            snap["lastOutcome"], "aborted",
            "the stop ended the running turn"
        );
        assert_eq!(snap["rateLimit"], Value::Null);
        assert_eq!(snap["compacting"], false);
    }
}
