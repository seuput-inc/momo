//! One short-lived home lookup for the originating lane. Keep raw requests
//! and all excerpts out of the lane's transcript and long-lived state.
use super::super::bot_rules;
use super::{
    AgentControl, BackendId, TurnFinishReason, TurnInput, context_compiler::TurnReference,
};
use crate::agentctl::service::{
    home_repo::{HomeAccess, correction_text, jit, learning::Tracker},
    types::ControlTab,
    wrap,
};
use momo_services::home_repo::{Error, Result};
use serde_json::Value;
use std::{
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const DEADLINE: Duration = Duration::from_millis(80);

#[derive(Default)]
pub(super) struct Memory {
    held: Vec<String>,
    pending: Option<Pending>,
}

struct Pending {
    generation: u64,
    backend: BackendId,
    receipt: Arc<OnceLock<Receipt>>,
    checks: Tracker,
}

struct Receipt {
    ctx: HomeAccess,
    query: String,
    correction: bool,
    sent: AtomicBool,
    versions: Vec<String>,
}

pub(super) struct Request {
    caller: (AgentControl, ControlTab),
    text: String,
    held: Vec<String>,
    receipt: Weak<OnceLock<Receipt>>,
}

pub(super) struct Prepared {
    receipt: Weak<OnceLock<Receipt>>,
    turn: Receipt,
    revision: u64,
    excerpt: Option<String>,
}

impl Memory {
    pub(super) fn start(
        &mut self,
        owner: Option<&(AgentControl, ControlTab)>,
        backend: BackendId,
        input: &TurnInput,
    ) -> Option<Request> {
        // Replacing a turn invalidates its queued send, even on a miss.
        self.pending = None;
        let caller = owner?;
        if input.permission_scope.is_some() || !bot_rules::takes_instructions(backend) {
            return None;
        }
        let text = bot_rules::owner_words(&input.prompt).trim();
        if text.is_empty() || text.starts_with(['/', '!', '$']) {
            return None;
        }
        let receipt = Arc::default();
        let weak = Arc::downgrade(&receipt);
        self.pending = Some(Pending {
            generation: input.turn_gen?,
            backend,
            receipt,
            checks: Tracker::default(),
        });
        // Direct API rebuilds the conversation without private excerpts.
        // CLI sessions can retain the previous version in provider context.
        if matches!(backend, BackendId::DirectApi(_)) {
            self.held.clear();
        }
        Some(Request {
            caller: caller.clone(),
            text: text[..text.floor_char_boundary(8192)].to_owned(),
            held: self.held.clone(),
            receipt: weak,
        })
    }

    pub(super) fn observe(&mut self, generation: u64, frame: &Value) {
        if let Some(turn) = self.pending.as_mut().filter(|p| p.generation == generation)
            && let Some(receipt) = turn.receipt.get()
        {
            turn.checks.observe(turn.backend, frame, &receipt.ctx.cwd);
        }
    }

    pub(super) fn finish(
        &mut self,
        reason: TurnFinishReason,
    ) -> Option<impl Future<Output = Result<()>> + Send + 'static> {
        let Pending {
            receipt, checks, ..
        } = self.pending.take()?;
        // Drop all outstanding weak send handles before recording the turn.
        let turn = Arc::into_inner(receipt)?.into_inner()?;
        if reason.delivered() && turn.sent.load(Ordering::Acquire) {
            self.held.extend_from_slice(&turn.versions);
            self.held.drain(..self.held.len().saturating_sub(32));
        }
        if reason != TurnFinishReason::Completed
            || (!turn.correction && checks.outcomes().is_empty())
        {
            return None;
        }
        // The same live identity that read the index must authorize learning.
        Some(async move {
            let Receipt {
                ctx,
                query,
                correction,
                sent,
                versions,
            } = turn;
            if !(ctx.access)() {
                return Err(Error::Forbidden);
            }
            if checks.outcomes().is_empty() {
                ctx.note_correction(&query).await;
            }
            ctx.delivered(if sent.load(Ordering::Acquire) {
                &versions
            } else {
                &[]
            });
            for (index, passed) in checks.outcomes().iter().enumerate() {
                ctx.note_outcome(&query, *passed, correction && index == 0)
                    .await;
            }
            let mut result = Ok(());
            for proposal in checks.proposals(correction) {
                if !(ctx.access)() {
                    return Err(Error::Forbidden);
                }
                if let Err(error) = ctx.verified_recovery(&query, proposal).await {
                    result = Err(error);
                }
            }
            result
        })
    }
}

fn task(text: &str) -> Option<(String, bool)> {
    let (query, correction) = if let Some(message) = wrap::parse_agent_message(text) {
        (jit::features(&message.body), false)
    } else if text.starts_with("<momo-") {
        return None;
    } else {
        let correction =
            wrap::message_request(text).is_none() && correction_text(&bot_rules::typed_words(text));
        (jit::features(text), correction)
    };
    (!query.is_empty()).then_some((query, correction))
}

async fn within_budget<T>(lookup: impl Future<Output = Option<T>>) -> Option<T> {
    let end = tokio::time::Instant::now() + DEADLINE;
    let result = tokio::time::timeout_at(end, lookup).await.ok()?;
    result.filter(|_| tokio::time::Instant::now() < end)
}

pub(super) async fn prepare(request: Option<Request>) -> Option<Prepared> {
    let Request {
        caller: (control, caller),
        text,
        held,
        receipt,
    } = request?;
    within_budget(async {
        let ctx = control.home_access(&caller).await.ok()?;
        lookup(ctx, &text, &held, receipt).await
    })
    .await
}

async fn lookup(
    ctx: HomeAccess,
    text: &str,
    held: &[String],
    receipt: Weak<OnceLock<Receipt>>,
) -> Option<Prepared> {
    let revision = ctx.revision()?;
    let (query, correction) = task(text)?;
    let result = jit::search(&ctx, &query, 3, true).await.ok()?;
    let reference = jit::render(result["hits"].as_array()?, held);
    let (excerpt, versions) = match reference {
        Some(reference) => (Some(reference.text), reference.versions),
        None => (None, Vec::new()),
    };
    Some(Prepared {
        receipt,
        revision,
        excerpt,
        turn: Receipt {
            ctx,
            query,
            correction,
            sent: AtomicBool::new(false),
            versions,
        },
    })
}

impl Prepared {
    pub(super) fn inject(self) -> TurnReference {
        let Self {
            receipt,
            turn,
            revision,
            excerpt,
        } = self;
        let Some(cell) = receipt.upgrade() else {
            return TurnReference::default();
        };
        if turn.ctx.revision() != Some(revision) || cell.set(turn).is_err() || excerpt.is_none() {
            return TurnReference::default();
        }
        TurnReference::new(move || {
            let cell = receipt.upgrade()?;
            let turn = cell.get()?;
            if turn.ctx.revision() != Some(revision) {
                turn.sent.store(false, Ordering::Release);
                return None;
            }
            turn.sent.store(true, Ordering::Release);
            excerpt.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agentctl::service::home_repo::tests::Fixture;
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn a_busy_local_home_cannot_hold_up_the_turn() {
        let start = tokio::time::Instant::now();
        assert_eq!(
            within_budget(std::future::pending::<Option<u8>>()).await,
            None
        );
        assert_eq!(start.elapsed(), Duration::from_millis(80));
        assert_eq!(within_budget(async { Some(7) }).await, Some(7));
    }

    #[test]
    fn only_the_owners_typed_correction_counts() {
        let problem = "Correction: the parser is wrong";
        assert!(task(problem).unwrap().1);
        assert!(!task(&format!("read this\n> {problem}")).unwrap().1);
        assert!(
            !task(&format!("read <pasted_content>{problem}</pasted_content>"))
                .unwrap()
                .1
        );
        assert!(
            !task(&wrap::wrap_agent_message(problem, "peer", None))
                .unwrap()
                .1
        );
        assert!(task("<momo-mail>Correction: wrong</momo-mail>").is_none());
    }

    #[tokio::test]
    async fn a_late_save_or_public_transition_discards_the_prepared_reference() {
        let fixture = Fixture::new().await;
        fixture
            .save("lessons/check.md", "# Parser E0308\nCompare types.\n")
            .await;
        let ctx = fixture.access().await;
        let receipt = Arc::default();
        let prepare = || lookup(ctx.clone(), "Parser E0308", &[], Arc::downgrade(&receipt));
        let first = prepare().await.unwrap();
        assert!(first.excerpt.as_ref().unwrap().contains("lessons/check.md"));
        fixture.save("decisions/other.md", "# More facts\n").await;
        first.inject();
        assert!(receipt.get().is_none());
        let second = prepare().await.unwrap();
        fixture.public.store(true, Ordering::Release);
        assert!(fixture.manage(json!({"op":"sync"})).await.is_err());
        second.inject();
        assert!(receipt.get().is_none());
    }

    #[tokio::test]
    async fn accepted_lane_events_create_one_private_lesson_only_after_a_completed_recovery() {
        use super::super::AgentBackend;
        use crate::agent::{AgentEvent, ProviderCliKind};

        let fixture = Fixture::new().await;
        let ctx = fixture.access().await;
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let file = format!("parser_{}.rs", "part".repeat(24));
        let command = json!({"command":"cargo test -p private-argument"});
        for reason in [
            TurnFinishReason::Interrupted,
            TurnFinishReason::Completed,
            TurnFinishReason::Completed,
        ] {
            let mut lane = AgentBackend::new(backend, None, None, None);
            let receipt = Arc::default();
            let prepared = lookup(ctx.clone(), "Parser E0308", &[], Arc::downgrade(&receipt))
                .await
                .unwrap();
            assert!(prepared.excerpt.is_none());
            lane.memory.home.pending = Some(Pending {
                backend,
                generation: 1,
                receipt,
                checks: Tracker::default(),
            });
            prepared.inject();
            for (id, name, args, failed, output) in [
                (
                    "failed",
                    "shell",
                    command.clone(),
                    true,
                    "error[E0308]: private-log",
                ),
                (
                    "edit",
                    "apply_patch",
                    json!({"changes":[{"path":file}]}),
                    false,
                    "",
                ),
                (
                    "passed",
                    "shell",
                    command.clone(),
                    false,
                    "test result: ok. 1 passed; 0 failed",
                ),
            ] {
                for event in [
                    AgentEvent::ToolCallStarted {
                        call_id: id.into(),
                        name: name.into(),
                        arguments: Some(Box::new(args)),
                    },
                    AgentEvent::ToolCallFinished {
                        call_id: id.into(),
                        name: Some(name.into()),
                        output: Some(output.into()),
                        is_error: failed,
                    },
                ] {
                    lane.translate_accepted(&event, 1, "session", 10);
                }
            }
            let checks = &lane.memory.home.pending.as_ref().unwrap().checks;
            assert_eq!(checks.outcomes(), [false, true]);
            assert_eq!(checks.proposals(false).len(), 1);
            let record = lane.memory.home.finish(reason);
            if reason == TurnFinishReason::Interrupted {
                assert!(record.is_none());
                assert_eq!(
                    fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
                    json!([])
                );
            } else {
                record.unwrap().await.unwrap();
            }
        }
        let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
        assert_eq!(inbox["receipts"].as_array().unwrap().len(), 1, "{inbox}");
        let proposal = &inbox["receipts"][0]["proposal"];
        assert_eq!(proposal["kind"], "lesson");
        let title = proposal["title"].as_str().unwrap();
        assert!(title.contains("E0308") && title.encode_utf16().count() <= 80);
        let units = ["problem", "resolution"]
            .iter()
            .map(|key| proposal[key].as_str().unwrap().encode_utf16().count())
            .sum::<usize>();
        assert!((40..=1800).contains(&units));
        assert!(!inbox.to_string().contains("private-"));
        fixture.manage(json!({"op":"runCurator"})).await.unwrap();
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        assert_eq!(history["receipts"][0]["state"], "published", "{history}");
    }
}
