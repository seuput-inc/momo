//! A bot's memory upkeep on a non-OMP tab: this lane's half of the core's turn scope (`agentctl/runtime/wake.rs`,
//! `service/turn_scope.rs`), the protocol omp's bridge serves in `resources/gui-bridge/turn-scope.ts`.
//!
//! `agent_turn_scope` `start {scope, bot, token, content, details}` takes the scope and starts the wake-up's own turn in
//! one step: refused (`busy`) while a turn runs, is being set up or waits in the queue, or while another memory upkeep
//! holds the chat; refused (`unsupported_capability`) where this backend's tools cannot be held to it. The wake-up is
//! journaled like any mail that starts a turn, but never through the outbox, so it is never replayed unscoped. The
//! turn it starts carries the scope (`TurnInput.permission_scope`), which each backend holds at its own tool boundary:
//! a direct API's tool loop, Claude Code's per-turn `--permission-mode`, tool and MCP flags, Codex's per-turn
//! `exec` sandbox (`agent/backends`). `clear {token}` asks how that turn stands: `{released: false}` while it runs,
//! else `{released: true, end?}` with how it ended, kept for the last [`ENDS_KEPT`] tokens. `stop {token}` aborts that
//! token's turn alone, never one that came after it.

use std::collections::VecDeque;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{AgentBackend, DispatchOutcome};
use crate::agent::{AgentEvent, ApprovalMode, BackendId, ProviderCliKind, TurnFinishReason};
use crate::agent::{TurnPermissionScope, backend_display_name};
use crate::server::Fault;

/// How many ended scopes' outcomes are kept for the core's late question (the bridge's `ENDED_KEPT`).
pub(super) const ENDS_KEPT: usize = 16;

/// The memory upkeep holding this chat now.
#[derive(Debug, Clone)]
pub(super) struct HeldScope {
    token: String,
    /// The generation of the turn its wake-up started; None while that turn is being set up.
    turn_gen: Option<u64>,
    /// The core stopped this run: its turn was aborted.
    stop_requested: bool,
}

/// The scopes of this lane: the one held now and how the last ones' turns ended.
#[derive(Debug, Default)]
pub(super) struct Scopes {
    held: Option<HeldScope>,
    ends: VecDeque<(String, Value)>,
}

fn invalid(message: impl Into<String>) -> Fault {
    Fault::new("invalid_params", message)
}

fn token_of(request: &Value) -> Result<String, Fault> {
    request
        .get("token")
        .and_then(Value::as_str)
        .filter(|token| {
            (16..=128).contains(&token.len())
                && token
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .map(str::to_owned)
        .ok_or_else(|| invalid("turn scope needs its token"))
}

fn answer(req_id: &str, data: Value) -> DispatchOutcome {
    DispatchOutcome::Immediate(json!({
        "id": req_id,
        "type": "response",
        "command": "agent_turn_scope",
        "success": true,
        "data": data,
    }))
}

impl AgentBackend {
    /// Whether a turn of this tab can be held to a host-issued scope now: the backend holds it
    /// ([`BackendId::holds_turn_scope`]) and, for Codex CLI, its turns run through `codex exec` (a mode that does not
    /// ask), never through `app-server`, whose thread keeps the policy it opened with.
    pub(super) fn holds_turn_scope_now(&self) -> bool {
        self.backend.holds_turn_scope()
            && !(self.backend == BackendId::ProviderCli(ProviderCliKind::Codex)
                && self.approval_mode == ApprovalMode::Ask)
    }

    /// `agent_turn_scope` (`start`, `clear`, `stop`): see the module's words.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn turn_scope_command(
        &mut self,
        parsed: &Value,
        req_id: &str,
        tab: &str,
        cwd: &str,
        seq: u64,
        generation: u64,
        now_ms: u64,
        inbox: mpsc::UnboundedSender<super::super::lane::Msg>,
    ) -> Result<DispatchOutcome, Fault> {
        match parsed.get("action").and_then(Value::as_str) {
            Some("start") => {
                self.start_scoped_turn(parsed, req_id, tab, cwd, seq, generation, now_ms, inbox)
            }
            Some("clear") => {
                let token = token_of(parsed)?;
                if self
                    .scopes
                    .held
                    .as_ref()
                    .is_some_and(|held| held.token == token)
                {
                    return Ok(answer(req_id, json!({ "released": false })));
                }
                let end = self
                    .scopes
                    .ends
                    .iter()
                    .find(|(kept, _)| *kept == token)
                    .map(|(_, end)| end.clone());
                Ok(answer(
                    req_id,
                    match end {
                        Some(end) => json!({ "released": true, "end": end }),
                        None => json!({ "released": true }),
                    },
                ))
            }
            Some("stop") => {
                let token = token_of(parsed)?;
                let running = match self.scopes.held.as_mut() {
                    Some(held) if held.token == token => {
                        held.stop_requested = true;
                        held.turn_gen
                    }
                    _ => return Ok(answer(req_id, json!({ "stopped": false }))),
                };
                // Only while that token's own turn is the one running: a later turn is never touched.
                if running.is_some_and(|turn| turn == self.current_turn_gen()) {
                    let abort = json!({ "type": "abort", "id": format!("{req_id}:abort") });
                    self.dispatch_request(
                        &abort, tab, cwd, seq, generation, now_ms, inbox, &mut None, true,
                    )?;
                }
                Ok(answer(req_id, json!({ "stopped": true })))
            }
            _ => Err(invalid(
                "agent_turn_scope needs an action: start, clear or stop",
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_scoped_turn(
        &mut self,
        parsed: &Value,
        req_id: &str,
        tab: &str,
        cwd: &str,
        seq: u64,
        generation: u64,
        now_ms: u64,
        inbox: mpsc::UnboundedSender<super::super::lane::Msg>,
    ) -> Result<DispatchOutcome, Fault> {
        let scope = parsed
            .get("scope")
            .and_then(Value::as_str)
            .and_then(TurnPermissionScope::parse)
            .ok_or_else(|| invalid("unknown turn scope"))?;
        if parsed
            .get("bot")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            return Err(invalid("turn scope needs its bot"));
        }
        let token = token_of(parsed)?;
        let content = parsed
            .get("content")
            .filter(|content| content.is_string() || content.is_array())
            .ok_or_else(|| invalid("turn scope needs its wake-up"))?;
        let mut details = parsed
            .get("details")
            .filter(|details| details.is_object())
            .cloned()
            .ok_or_else(|| invalid("turn scope needs the wake-up's details"))?;
        if !self.holds_turn_scope_now() {
            return Err(Fault::new(
                crate::agent::CapabilityGap::CODE,
                format!(
                    "{} cannot hold a turn to {}: its own CLI runs its tools{}.",
                    backend_display_name(self.backend),
                    scope.name(),
                    if self.backend == BackendId::ProviderCli(ProviderCliKind::Codex) {
                        " while it asks before each action (codex app-server)"
                    } else {
                        ""
                    }
                ),
            ));
        }
        if self.scopes.held.is_some() {
            return Err(Fault::new("busy", "Another memory upkeep holds this chat."));
        }
        if self.active_turn_in_flight()
            || self.is_streaming()
            || self.judge.waiting()
            || self.judge.booting
            || !self.judge.queue.is_empty()
        {
            return Err(Fault::new(
                "busy",
                "This chat is in a turn, which memory upkeep never joins.",
            ));
        }
        // The scope rides the wake-up's own turn: taken by the prompt it dispatches now, never a later one.
        if let Some(fields) = details.as_object_mut() {
            fields.remove("turnScope");
        }
        self.scopes.held = Some(HeldScope {
            token: token.clone(),
            turn_gen: None,
            stop_requested: false,
        });
        // A one-turn grant boundary invalidates receipts in both directions.
        self.memory = Default::default();
        self.turn_scope = Some(scope);
        let before = self.current_turn_gen();
        let mail = json!({
            "type": "agent_control_mail",
            "id": format!("{req_id}:wake"),
            "content": content,
            "details": details,
            "triggerTurn": true,
        });
        let delivered = self.receive_mail(&mail, tab, cwd, seq, generation, now_ms, inbox);
        // A turn began for the wake-up: it took the scope, or takes it once the thinking judge admitted it.
        let started = self.current_turn_gen();
        match delivered {
            Ok(_) if started != before => {
                if let Some(held) = self.scopes.held.as_mut() {
                    held.turn_gen = Some(started);
                }
                Ok(answer(req_id, json!({ "scope": scope.name() })))
            }
            outcome => {
                self.turn_scope = None;
                self.scopes.held = None;
                Err(outcome.err().unwrap_or_else(|| {
                    Fault::new("busy", "The wake-up was dropped before its turn started.")
                }))
            }
        }
    }

    /// A turn began (`begin_turn`): one that replaces the memory upkeep's own turn (a steer run as a new turn) ends it.
    pub(super) fn note_scope_turn_begun(&mut self, turn_gen: u64) {
        if self
            .scopes
            .held
            .as_ref()
            .and_then(|held| held.turn_gen)
            .is_some_and(|own| own != turn_gen)
        {
            self.end_scope(json!({ "status": "ended", "stopReason": "superseded" }));
        }
    }

    /// The current turn ended (an accepted `TurnFinished`): the memory upkeep whose turn it was lets go of the chat.
    pub(super) fn note_scope_turn_finished(&mut self, event: &AgentEvent) {
        let AgentEvent::TurnFinished { reason, .. } = event else {
            return;
        };
        if !self
            .scopes
            .held
            .as_ref()
            .and_then(|held| held.turn_gen)
            .is_some_and(|own| own == self.current_turn_gen())
        {
            return;
        }
        let end = match reason {
            TurnFinishReason::Completed
            | TurnFinishReason::MaxTokens
            | TurnFinishReason::ToolUse => {
                json!({ "status": "ended", "stopReason": stop_reason(*reason) })
            }
            TurnFinishReason::Interrupted => json!({ "status": "ended", "stopReason": "aborted" }),
            TurnFinishReason::Error | TurnFinishReason::Unknown => json!({
                "status": "ended",
                "stopReason": "error",
                "error": "The memory upkeep's turn failed.",
            }),
        };
        self.end_scope(end);
    }

    /// Ends the held scope: how its turn ended is kept under its token; a stopped one reads as stopped.
    fn end_scope(&mut self, end: Value) {
        let Some(held) = self.scopes.held.take() else {
            return;
        };
        // A scope its turn never took (a judged turn cancelled before it ran) reaches no later turn.
        self.turn_scope = None;
        self.memory = Default::default();
        let end = if held.stop_requested {
            json!({ "status": "stopped" })
        } else {
            end
        };
        self.scopes.ends.retain(|(token, _)| *token != held.token);
        self.scopes.ends.push_back((held.token, end));
        while self.scopes.ends.len() > ENDS_KEPT {
            self.scopes.ends.pop_front();
        }
    }
}

fn stop_reason(reason: TurnFinishReason) -> &'static str {
    match reason {
        TurnFinishReason::MaxTokens => "length",
        TurnFinishReason::ToolUse => "toolUse",
        _ => "stop",
    }
}
