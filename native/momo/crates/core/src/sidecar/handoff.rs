//! The per-tab handoff authority of a stock OMP lane (R14): the only code that stages, takes, restores, consumes or
//! drops the prior-conversation handoff (`OpenParams.initial_history`) a lane is opened with after an account or
//! backend switch.
//!
//! # Ownership
//!
//! The handoff is staged, owned by exactly one in-flight request that carries it, or gone. A request takes it only if
//! it is staged; it goes back to staged only when THAT request definitively did not run, and only if no session change
//! committed since it was taken (`epoch`). A committed session change drops it, staged or owned: it belonged to the
//! session the lane opened on. A session change that is in flight (or whose result is being verified) holds it, so no
//! snapshot or prompt of the next session reads it meanwhile.
//!
//! # Outcomes, from authoritative signals only
//!
//! - The agent ran: `success && !data.cancelled && data.agentInvoked != false` ([`ran`]). `agentInvoked: false` is an
//!   input stock handled locally: not a turn.
//! - A lost answer (the process exited, the channel closed): the turn evidence stock emitted after the input was
//!   delivered (`agent_start`, `turn_start`, `message_*`, `agent_end`) decides; without it, the session transcript is
//!   read for the input. Never a default.
//! - A session change commits only when the session actually changed: another target than the current session, or
//!   (for a same-place `open_session`) another identity at the next `get_state`. A same-session reopen is a no-op.
//!
//! # Entry points (every path that delivers input to stock/the guest or changes the session)
//!
//! | Entry | Handling |
//! |---|---|
//! | open (`initial_history`) | [`Handoff::stage`] |
//! | `get_messages` before the first prompt | answered from [`Handoff::staged`] |
//! | correlated `prompt` / `abort_and_prompt` (native) | [`Handoff::take`] → [`Handoff::own`] (`Key::Stock`); answer → [`ran`] |
//! | correlated `prompt` (WSL guest) | take → own (`Key::Guest`); the guest queue settles it (`Msg::GuestSettled`) |
//! | `switch_session` / `new_session` / `fork` / `branch` / `handoff` / `open_session` | take → own; answer → commit, no-op or verify |
//! | raw `sidecar.send` of an input or a session change | refused (not written) while the handoff is held |
//! | `sidecar.restart` with another `resumeSessionPath` or cwd | [`Handoff::commit`] after the stop |
//! | sleep / wake / respawn (generation change) | owners keyed by request, not generation: settled as lost |
//! | native ordering buffer (`Msg::Seq`) | a caller gone by dequeue is never written |
//! | WSL guest queue | a caller gone by dequeue is never sent; outcome follows the guest |
//! | answers after the deadline / from a gone caller | settled and observed like any answer |
//! | queue `steer` / `follow_up` | start no run: never touch the handoff |
//! | auto-fallback (main) | reads history through `snapshotHistoryForSwitch` like a direct switch |

use serde_json::Value;

use crate::agent::types::HistoryMessage;

/// The request that carries the handoff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Key {
    /// A native stock command, by its spawn and id.
    Stock { spawn: u64, id: String },
    /// A WSL guest prompt, by main's `seq`.
    Guest(u64),
    /// A bridge method that starts a turn of its own (`modes.guided_goal`), by main's `seq`.
    Bridge(u64),
}

/// What the request that carried the handoff turned out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Ran,
    NotRun,
}

/// The identity a session change is verified against (`sessionId`, `sessionFile`).
pub(super) type Identity = (Option<String>, Option<String>);

struct Owner {
    key: Key,
    history: Vec<HistoryMessage>,
    epoch: u64,
    /// The message the input carried (to find in a transcript after a lost answer); none for a session change.
    sent: Option<String>,
    /// Stock or the guest reported turn activity after the input was delivered.
    evidence: bool,
}

/// A successful same-place `open_session` waits for the next identity to know whether the session changed.
struct Verify {
    before: Identity,
    owner: Option<Owner>,
}

#[derive(Default)]
pub(super) struct Handoff {
    staged: Vec<HistoryMessage>,
    owner: Option<Owner>,
    verify: Option<Verify>,
    epoch: u64,
}

/// Whether an answer says the agent ran the input (or the session change happened).
pub(super) fn ran(answer: &Value) -> bool {
    answer["success"] == true
        && answer["data"]["cancelled"] != true
        && answer["data"]["agentInvoked"] != false
}

/// Whether an input carries the handoff: a slash command (stock reads `text.startsWith("/")` for its built-ins, skills,
/// prompt templates and extension commands) goes as typed, and the handoff waits for the next input.
pub(super) fn carries(message: &str) -> bool {
    !message.starts_with('/')
}

/// The bridge method that starts a turn of its own and takes the handoff as `context` (`modes/goal.ts`).
pub(super) const GUIDED_GOAL: &str = "modes.guided_goal";

/// The text a turn started outside stock's `prompt` puts in front of its own message: `prefix + message` is what
/// [`crate::agent::types::format_history_handoff_prompt`] makes of `message`.
pub(super) fn prefix(history: &[HistoryMessage]) -> String {
    crate::agent::types::format_history_handoff_prompt(history, "")
}

/// The turn activity that shows an input reached the agent.
pub(super) fn is_turn_evidence(ty: &str) -> bool {
    matches!(
        ty,
        "agent_start" | "turn_start" | "message_start" | "message_end" | "agent_end"
    )
}

/// Whether a transcript's messages (stock's `{role, content}`) hold the user input `sent`.
pub(super) fn transcript_holds(messages: &[Value], sent: &str) -> bool {
    messages.iter().any(|m| {
        m["role"] == "user"
            && match &m["content"] {
                Value::String(text) => text == sent,
                Value::Array(blocks) => blocks.iter().any(|b| b["text"] == sent),
                _ => false,
            }
    })
}

impl Handoff {
    pub fn stage(&mut self, history: Vec<HistoryMessage>) {
        self.staged = history;
    }

    pub fn staged(&self) -> &[HistoryMessage] {
        &self.staged
    }

    /// The prior conversation not yet delivered: staged, or held by a request whose outcome is not known yet. A
    /// snapshot for another switch reads it, so a switch made while the first input is in flight keeps it.
    pub fn pending(&self) -> &[HistoryMessage] {
        if !self.staged.is_empty() {
            return &self.staged;
        }
        self.owner
            .as_ref()
            .or_else(|| self.verify.as_ref().and_then(|v| v.owner.as_ref()))
            .map_or(&[], |o| o.history.as_slice())
    }

    /// Staged, owned or under verification: a raw input or session change must not bypass it.
    pub fn held(&self) -> bool {
        !self.staged.is_empty() || self.owner.is_some() || self.verify.is_some()
    }

    /// The staged handoff, for a request about to carry it (then [`Handoff::own`] or [`Handoff::give_back`]).
    pub fn take(&mut self) -> Option<Vec<HistoryMessage>> {
        (!self.staged.is_empty()).then(|| std::mem::take(&mut self.staged))
    }

    /// The request never left: the handoff is staged again at once (before its caller hears the refusal).
    pub fn give_back(&mut self, history: Vec<HistoryMessage>) {
        if self.staged.is_empty() {
            self.staged = history;
        }
    }

    pub fn own(&mut self, key: Key, history: Vec<HistoryMessage>, sent: Option<String>) {
        self.owner = Some(Owner {
            key,
            history,
            epoch: self.epoch,
            sent,
            evidence: false,
        });
    }

    pub fn owns(&self, key: &Key) -> bool {
        self.owner.as_ref().is_some_and(|o| o.key == *key)
    }

    /// The owning input's text, for a transcript check after a lost answer.
    pub fn sent(&self, key: &Key) -> Option<&str> {
        self.owner
            .as_ref()
            .filter(|o| o.key == *key)
            .and_then(|o| o.sent.as_deref())
    }

    /// Turn activity arrived: the input that owns the handoff reached the agent.
    pub fn evidence(&mut self) {
        if let Some(owner) = self.owner.as_mut() {
            owner.evidence = true;
        }
    }

    /// Whether the owner saw turn evidence (a lost answer then counts as run).
    pub fn has_evidence(&self, key: &Key) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|o| o.key == *key && o.evidence)
    }

    /// The request `key` is over.
    pub fn settle(&mut self, key: &Key, outcome: Outcome) {
        if !self.owns(key) {
            return;
        }
        if let Some(owner) = self.owner.take() {
            self.restore_if_unrun(owner, outcome);
        }
    }

    fn restore_if_unrun(&mut self, owner: Owner, outcome: Outcome) {
        if outcome == Outcome::NotRun && owner.epoch == self.epoch && self.staged.is_empty() {
            self.staged = owner.history;
        }
    }

    /// A session change committed: the handoff of the previous session is gone.
    pub fn commit(&mut self) {
        self.epoch += 1;
        self.staged.clear();
        self.owner = None;
        self.verify = None;
    }

    /// A same-place session change succeeded: the next identity decides whether it committed.
    pub fn verify(&mut self, key: &Key, before: Identity) {
        let owner = if self.owns(key) {
            self.owner.take()
        } else {
            None
        };
        self.verify = Some(Verify { before, owner });
    }

    /// The session's identity was observed (`get_state`).
    pub fn identity(&mut self, now: &Identity) {
        let Some(verify) = self.verify.take() else {
            return;
        };
        if verify.before != *now {
            self.commit();
        } else if let Some(owner) = verify.owner {
            self.restore_if_unrun(owner, Outcome::NotRun);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn history() -> Vec<HistoryMessage> {
        vec![HistoryMessage {
            role: "user".into(),
            content: "A".into(),
        }]
    }

    #[test]
    fn ran_requires_success_no_cancel_and_an_invoked_agent() {
        assert!(ran(&json!({"success": true, "data": {}})));
        assert!(ran(&json!({"success": true})));
        assert!(!ran(&json!({"success": false})));
        assert!(!ran(&json!({"success": true, "data": {"cancelled": true}})));
        assert!(!ran(
            &json!({"success": true, "data": {"agentInvoked": false}})
        ));
    }

    #[test]
    fn a_refusal_after_a_committed_change_never_restores() {
        let mut h = Handoff::default();
        h.stage(history());
        let taken = h.take().unwrap();
        let key = Key::Guest(1);
        h.own(key.clone(), taken, Some("x".into()));
        h.commit();
        h.settle(&key, Outcome::NotRun);
        assert!(h.staged().is_empty());
    }

    #[test]
    fn a_same_identity_after_open_session_restores_its_owner() {
        let mut h = Handoff::default();
        h.stage(history());
        let key = Key::Stock {
            spawn: 1,
            id: "gui-1".into(),
        };
        let taken = h.take().unwrap();
        h.own(key.clone(), taken, None);
        let before = (Some("s".into()), Some("/a.jsonl".into()));
        h.verify(&key, before.clone());
        assert!(h.held() && h.staged().is_empty());
        h.identity(&before);
        assert_eq!(h.staged().len(), 1);
        let taken = h.take().unwrap();
        h.own(key.clone(), taken, None);
        h.verify(&key, before);
        h.identity(&(Some("t".into()), Some("/d.jsonl".into())));
        assert!(!h.held());
    }

    #[test]
    fn a_transcript_holds_text_in_either_content_shape() {
        let rows = [
            json!({"role": "user", "content": "q1"}),
            json!({"role": "user", "content": [{"type": "text", "text": "q2"}]}),
        ];
        assert!(transcript_holds(&rows, "q1") && transcript_holds(&rows, "q2"));
        assert!(!transcript_holds(&rows, "q3"));
    }
}
