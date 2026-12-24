//! A compaction the person asks for (`compact`). Every native backend runs it as a turn of its own ([`TurnInput::compact`]),
//! which the lane keeps out of the conversation: no message, no run, only the maintenance row (`manual_compaction_*`)
//! and the command's answer at its end. What is sent meanwhile waits in the queue, and Stop ends the compaction.

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::super::lane::{Msg, StockReply, disconnected};
use super::{ActiveAgent, AgentBackend, DispatchOutcome, notice_level};
use crate::agent::turn_state::{
    COMPACTION_FAILED, DETAIL_COMPACTED, DETAIL_COMPACTING, NOTHING_TO_COMPACT, Support,
    TurnCapabilities,
};
use crate::agent::types::{AgentEvent, SessionLifecycleState, TurnFinishReason, TurnInput};
use crate::relock::Relock;
use crate::server::Fault;
use std::sync::Arc;

/// The answer to a `compact` with nothing to fold into a summary. The renderer reads it as no failure by its start
/// (`isCompactionNoOp`, `src/renderer/lib/messages.ts`), as stock's.
const NOTHING: &str = "Nothing to compact yet";
const CANCELLED: &str = "Compaction cancelled";

/// The compaction turn that runs now.
pub(super) struct CompactTurn {
    turn_gen: u64,
    seq: u64,
    req_id: String,
    reply: Option<StockReply>,
    /// The backend said the conversation was compacted.
    confirmed: bool,
    /// The first error it reported.
    error: Option<(String, String)>,
}

/// The `compact` a compaction turn answers once it ended.
pub(in crate::sidecar) struct CompactDone {
    pub seq: u64,
    pub reply: Option<StockReply>,
    pub result: Result<Value, Fault>,
}

fn answer(req_id: &str, failure: Option<(&str, &str)>) -> Value {
    let mut answer =
        json!({"id":req_id, "type":"response", "command":"compact", "success":failure.is_none()});
    match failure {
        None => answer["data"] = json!({"compacted":true, "transcriptRewritten":false}),
        Some((code, message)) => {
            answer["code"] = json!(code);
            answer["error"] = json!(message);
        }
    }
    answer
}

/// The focus of a typed `/compact [focus]`: a native backend has no compaction modes, so every word after it is focus.
/// The composer sends its own as `compact` for the long answer (`compactRequest`, `src/renderer/lib/composer-submit.ts`).
/// Any other sender's message is read here, or the model would get the command as words.
fn typed_focus(message: &str) -> Option<&str> {
    let rest = message.trim().strip_prefix("/compact")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// The end every open chat hears. The backend compacted its own context, never the tab's transcript.
fn ended(confirmed: bool, failure: Option<(&str, &str)>) -> Value {
    let mut frame = json!({
        "type": "manual_compaction_end",
        "aborted": matches!(failure, Some((_, CANCELLED))),
        "skipped": matches!(failure, Some((NOTHING_TO_COMPACT, _))),
        "transcriptRewritten": false,
    });
    if confirmed {
        frame["result"] = json!({"source": "backend"});
    } else if let Some((code, message)) = failure
        && code != NOTHING_TO_COMPACT
        && message != CANCELLED
    {
        frame["errorMessage"] = json!(message);
    }
    frame
}

impl AgentBackend {
    pub(in crate::sidecar) fn compacts_on_request(&self) -> bool {
        self.compact_turn.is_some()
    }

    /// Whether turn generation `turn_gen` is the compaction the person asked for.
    pub(in crate::sidecar) fn is_compact_turn(&self, turn_gen: u64) -> bool {
        self.compact_turn
            .as_ref()
            .is_some_and(|turn| turn.turn_gen == turn_gen)
    }

    /// Runs a message that is a typed `/compact [focus]`; `None` for any other message. It is accepted once the
    /// compaction runs, since a message's sender waits seconds, not minutes: the row and its frames say how it ends.
    pub(super) fn start_typed_compaction(
        &mut self,
        message: &Value,
        req_id: &str,
        seq: u64,
        generation: u64,
        now_ms: u64,
        inbox: &mpsc::UnboundedSender<Msg>,
    ) -> Option<Result<DispatchOutcome, Fault>> {
        let focus = typed_focus(message["message"].as_str()?)?;
        if !super::parse_turn_attachments(message, self.backend).is_ok_and(|files| files.is_empty())
        {
            return None;
        }
        let mut request = message.clone();
        request["customInstructions"] = json!(focus);
        let started = self.start_compaction(
            &request,
            req_id.to_owned(),
            seq,
            generation,
            now_ms,
            inbox.clone(),
            &mut None,
        );
        Some(started.map(|outcome| {
            let mut answer = match outcome {
                DispatchOutcome::Immediate(answer) => answer,
                DispatchOutcome::Deferred => json!({
                    "id":req_id, "type":"response", "success":true, "data":{"agentInvoked":false},
                }),
            };
            answer["command"] = message["type"].clone();
            DispatchOutcome::Immediate(answer)
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_compaction(
        &mut self,
        request: &Value,
        req_id: String,
        seq: u64,
        generation: u64,
        now_ms: u64,
        inbox: mpsc::UnboundedSender<Msg>,
        reply: &mut Option<StockReply>,
    ) -> Result<DispatchOutcome, Fault> {
        if TurnCapabilities::for_backend(self.backend).compact != Support::Supported {
            return Err(Fault::new(
                "unsupported_capability",
                format!(
                    "{} does not support compacting from Momo; nothing was compacted",
                    crate::agent::backend_display_name(self.backend)
                ),
            ));
        }
        if !self.may_sleep() {
            return Err(Fault::new(
                "session_busy",
                "Wait for the running turn to finish before compacting",
            ));
        }
        let Some(ActiveAgent {
            adapter, session, ..
        }) = &self.active
        else {
            return Err(Fault::new(
                "sidecar_disconnected",
                "Agent backend is not started",
            ));
        };
        if self.transcript.history.is_empty() {
            return Ok(DispatchOutcome::Immediate(answer(
                &req_id,
                Some((NOTHING_TO_COMPACT, NOTHING)),
            )));
        }
        let (adapter, session) = (Arc::clone(adapter), Arc::clone(session));
        let mut input = TurnInput::text("");
        input.compact = Some(
            request["customInstructions"]
                .as_str()
                .map(str::trim)
                .unwrap_or_default()
                .to_owned(),
        );
        // The same model, speed and effort as the turns before it, so the provider still holds their prefix.
        let (model, provider) = self.turn_selection(request);
        input.model_override = model.map(str::to_owned);
        input.sub_provider = provider.map(str::to_owned);
        input.sub_provider_override = Some(input.sub_provider.clone());
        input.speed = self.turn_speed();
        let levels = self.turn_levels(request);
        input.effort = self
            .thinking_level
            .clone()
            .filter(|level| levels.contains(level));
        let (turn_gen, turn_id) = self.begin_turn_at(None, now_ms);
        input.turn_gen = Some(turn_gen);
        input.turn_id = Some(turn_id.clone());
        self.turn_observer.observe(
            self.backend,
            &AgentEvent::SessionStateChanged {
                state: SessionLifecycleState::Running,
                detail: Some(DETAIL_COMPACTING.to_owned()),
            },
            now_ms,
        );
        self.compact_turn = Some(CompactTurn {
            turn_gen,
            seq,
            req_id,
            reply: reply.take(),
            confirmed: false,
            error: None,
        });
        self.outbox
            .push(json!({"type":"manual_compaction_start", "mode":"compact"}));

        let turn_state = Arc::clone(&self.turn_state);
        let cancel_epoch = turn_state.relock().cancel_epoch;
        tokio::spawn(async move {
            let guard = session.lock().await;
            if !turn_state.relock().can_submit(turn_gen, cancel_epoch) {
                let _ = inbox.send(super::interrupted_turn(generation, turn_gen, turn_id));
                return;
            }
            let Err(error) = adapter.send_turn(&guard, input).await else {
                return;
            };
            for event in [
                AgentEvent::failed(&error),
                AgentEvent::TurnFinished {
                    turn_id: Some(turn_id),
                    reason: TurnFinishReason::Error,
                    resume_handle: None,
                },
            ] {
                let _ = inbox.send(Msg::AgentEvent {
                    generation,
                    turn_gen: Some(turn_gen),
                    event: Box::new(event),
                });
            }
        });
        Ok(DispatchOutcome::Deferred)
    }

    /// Stops the running compaction: the conversation stays as it was. Its end comes as the turn's.
    pub(super) fn interrupt_compaction(
        &mut self,
        generation: u64,
        inbox: mpsc::UnboundedSender<Msg>,
    ) {
        let Some(ActiveAgent {
            adapter, session, ..
        }) = &self.active
        else {
            return;
        };
        let (adapter, session) = (Arc::clone(adapter), Arc::clone(session));
        self.turn_observer.request_cancel();
        self.turn_state.relock().cancel_epoch += 1;
        tokio::spawn(async move {
            let guard = session.lock().await;
            if let Err(error) = adapter.interrupt(&guard).await {
                let _ = inbox.send(Msg::AgentEvent {
                    generation,
                    turn_gen: None,
                    event: Box::new(AgentEvent::failed(&error)),
                });
            }
        });
    }

    /// Takes one event of the compaction turn: the frames the open chats hear, and at its end the answer due.
    pub(in crate::sidecar) fn on_compact_event(
        &mut self,
        event: &AgentEvent,
        now_ms: u64,
    ) -> (Vec<Value>, Option<CompactDone>) {
        let mut frames = Vec::new();
        let Some(turn) = self.compact_turn.as_mut() else {
            return (frames, None);
        };
        let moved = |frames: &mut Vec<Value>| {
            frames.push(json!({"type":"config_update", "contextUsageChanged":true}));
        };
        match event {
            AgentEvent::SessionStateChanged { detail, .. }
                if detail.as_deref() == Some(DETAIL_COMPACTED) =>
            {
                turn.confirmed = true;
                self.turn_observer.manual_compaction_completed(now_ms);
                self.context_compacted(now_ms);
                moved(&mut frames);
            }
            AgentEvent::Usage { usage } => {
                let prior = self.context_usage.reading;
                self.record_usage(usage);
                if prior != self.context_usage.reading {
                    moved(&mut frames);
                }
            }
            AgentEvent::Error { code, message, .. } if notice_level(code) == "error" => {
                turn.error
                    .get_or_insert_with(|| (code.clone(), message.clone()));
            }
            // No card of it could ever be answered.
            AgentEvent::ApprovalRequested { request_id, .. } => self.decline_unshown(request_id),
            AgentEvent::TurnFinished { reason, .. } => {
                let interrupted = *reason == TurnFinishReason::Interrupted;
                let failed = *reason == TurnFinishReason::Error;
                self.note_scope_turn_finished(event);
                self.turn_observer.observe(self.backend, event, now_ms);
                let (end, done) = self.end_compaction(|error| match error {
                    _ if interrupted => ("aborted", CANCELLED),
                    Some((code, message)) if code != NOTHING_TO_COMPACT => (code, message),
                    None if failed => (COMPACTION_FAILED, "The backend did not compact"),
                    _ => (NOTHING_TO_COMPACT, NOTHING),
                });
                frames.extend(end);
                return (frames, done);
            }
            _ => {}
        }
        (frames, None)
    }

    /// Closes the running compaction, if one runs, as `outcome` words what it reported unless it was confirmed.
    fn end_compaction(
        &mut self,
        outcome: impl for<'a> FnOnce(Option<(&'a str, &'a str)>) -> (&'a str, &'a str),
    ) -> (Option<Value>, Option<CompactDone>) {
        let Some(turn) = self.compact_turn.take() else {
            return (None, None);
        };
        let failure = (!turn.confirmed).then(|| {
            outcome(
                turn.error
                    .as_ref()
                    .map(|(code, message)| (code.as_str(), message.as_str())),
            )
        });
        (
            Some(ended(turn.confirmed, failure)),
            Some(CompactDone {
                seq: turn.seq,
                reply: turn.reply,
                result: Ok(answer(&turn.req_id, failure)),
            }),
        )
    }

    /// The session stopped, or another turn took over, while a compaction ran: its row closes and its command fails.
    /// Whether one ran.
    pub(super) fn drop_compaction(&mut self, frames: &mut Vec<Value>) -> bool {
        let (end, done) = self.end_compaction(|_| ("aborted", CANCELLED));
        if let Some(reply) = done.and_then(|done| done.reply) {
            let _ = reply.send(Err(disconnected()));
        }
        let ran = end.is_some();
        frames.extend(end);
        ran
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{BackendId, ProviderCliKind};

    #[test]
    fn a_session_that_ends_answers_its_compaction_whatever_the_observer_remembers() {
        let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let mut backend = AgentBackend::new(claude, None, None, None);
        let (reply, mut answered) = tokio::sync::oneshot::channel();
        backend.compact_turn = Some(CompactTurn {
            turn_gen: 1,
            seq: 1,
            req_id: "c".into(),
            reply: Some(reply),
            confirmed: false,
            error: None,
        });
        // Started over with the conversation, it has no compaction to end.
        assert!(!backend.turn_observer.is_compacting());
        let frames = backend.stop();
        let ends = frames
            .iter()
            .filter(|frame| frame["type"] == "manual_compaction_end");
        assert_eq!(ends.count(), 1, "{frames:?}");
        assert!(!backend.compacts_on_request());
        assert!(answered.try_recv().unwrap().is_err());
    }
}
