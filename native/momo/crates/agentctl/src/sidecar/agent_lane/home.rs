//! One short-lived home lookup for the originating lane. Keep raw requests
//! and all excerpts out of the lane's transcript and long-lived state.
#[cfg(feature = "test-support")]
mod desktop_test;
mod stock;
use super::super::bot_rules;
use super::{
    AgentControl, BackendId, ResumeHandle, TurnFinishReason, TurnInput,
    context_compiler::TurnReference,
};
use crate::agentctl::service::{
    home_repo::{HomeAccess, HomeTurn, correction_text, jit, learning::Tracker},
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
pub(in crate::sidecar) use stock::StockTurn;

const DEADLINE: Duration = Duration::from_millis(80);

#[derive(Default)]
pub(super) struct Memory {
    held: Vec<String>,
    pending: Option<Pending>,
    // A vetoed turn keeps only its identity for later owner instructions
    // and the first CLI session ID. No query, receipt or evidence survives.
    excluded: Option<(u64, HomeTurn)>,
    dropped: Option<Box<dyn FnOnce() + Send + Sync>>,
}

struct Pending {
    generation: u64,
    backend: BackendId,
    origin: HomeTurn,
    query: String,
    correction: bool,
    receipt: Arc<OnceLock<Receipt>>,
    checks: Tracker,
}

struct Receipt {
    ctx: HomeAccess,
    named: OnceLock<HomeTurn>,
    sent: AtomicBool,
    versions: Vec<String>,
}

pub(super) struct Request {
    origin: HomeTurn,
    query: String,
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
        self.excluded = None;
        self.dropped = None;
        let (control, caller) = owner?;
        if input.permission_scope.is_some() || !bot_rules::takes_instructions(backend) {
            return None;
        }
        let origin = control.home_turn(caller).ok()?;
        let generation = input.turn_gen?;
        let request = if apply_privacy(&origin, &input.prompt) {
            None
        } else {
            task(&input.prompt)
        };
        let Some((query, correction)) = request else {
            self.excluded = Some((generation, origin));
            return None;
        };
        let receipt = Arc::default();
        let weak = Arc::downgrade(&receipt);
        self.pending = Some(Pending {
            generation,
            backend,
            origin: origin.clone(),
            query: query.clone(),
            correction,
            receipt,
            checks: Tracker::for_turn(&origin),
        });
        // Direct API rebuilds the conversation without private excerpts.
        // CLI sessions can retain the previous version in provider context.
        if matches!(backend, BackendId::DirectApi(_)) {
            self.held.clear();
        }
        (!query.is_empty()).then(|| Request {
            origin,
            query,
            held: self.held.clone(),
            receipt: weak,
        })
    }

    pub(super) fn steer(&mut self, generation: u64, text: &str) {
        if !bot_rules::owner_typed(bot_rules::owner_words(text)) {
            return;
        }
        if let Some((active, origin)) = &self.excluded {
            if *active == generation {
                // A later opt-in only applies to subsequent turns.
                apply_privacy(origin, text);
            }
            return;
        }
        let Some(turn) = self.pending.as_mut().filter(|p| p.generation == generation) else {
            return;
        };
        if apply_privacy(&turn.origin, text) {
            self.excluded = self.pending.take().map(|p| (p.generation, p.origin));
        } else if let Some((_, correction)) = task(text) {
            turn.correction |= correction;
        }
    }

    /// Only an accepted start of this turn can bind its provisional ID.
    /// The authority itself is checked against the live tab at completion.
    pub(super) fn promote(
        &mut self,
        generation: u64,
        old: &ResumeHandle,
        next: &ResumeHandle,
    ) -> bool {
        if let Some((active, origin)) = &mut self.excluded {
            return *active == generation && origin.promote(old, next);
        }
        let Some(turn) = self.pending.as_mut() else {
            return false;
        };
        if turn.generation != generation
            || turn.backend != old.backend
            || !turn.origin.promote(old, next)
        {
            return false;
        }
        if let Some(receipt) = turn.receipt.get() {
            // The provider can still be assembling the first request.
            let _ = receipt.named.set(turn.origin.clone());
        }
        turn.checks.promoted(&turn.origin);
        true
    }

    pub(super) fn after_identity_change(&mut self, generation: Option<u64>) -> Self {
        let dropped = self
            .pending
            .take()
            .filter(|turn| Some(turn.generation) == generation)
            .map(|turn| Box::new(turn.origin.into_completion_counter()) as _);
        Self {
            dropped,
            ..Self::default()
        }
    }

    pub(super) fn observe(&mut self, generation: u64, frame: &Value) {
        if let Some(turn) = self.pending.as_mut().filter(|p| p.generation == generation) {
            turn.checks.observe(turn.backend, frame, turn.origin.cwd());
        }
    }

    pub(super) fn complete_text(&mut self, text: &str) {
        if let Some(turn) = &mut self.pending {
            turn.checks.complete_text(text, turn.correction);
        }
    }

    pub(super) fn finish(
        &mut self,
        reason: TurnFinishReason,
    ) -> Option<impl Future<Output = Result<()>> + Send + 'static> {
        self.excluded = None;
        if let Some(completed) = self.dropped.take()
            && reason == TurnFinishReason::Completed
        {
            completed();
        }
        let Pending {
            receipt,
            checks,
            origin,
            query,
            correction,
            ..
        } = self.pending.take()?;
        // Drop all outstanding weak send handles before recording the turn.
        let turn = Arc::into_inner(receipt).and_then(OnceLock::into_inner);
        let versions = turn
            .as_ref()
            .filter(|r| reason.delivered() && r.sent.load(Ordering::Acquire))
            .map(|r| r.versions.clone())
            .unwrap_or_default();
        let injected = !versions.is_empty();
        if injected {
            self.held.extend_from_slice(&versions);
            self.held.drain(..self.held.len().saturating_sub(32));
        }
        let learn = reason == TurnFinishReason::Completed
            && (correction || !checks.outcomes().is_empty() || checks.observation().is_some());
        if reason == TurnFinishReason::Completed {
            checks.completed();
        }
        if !injected && !learn {
            return None;
        }
        // The same live identity that read the index must authorize learning.
        Some(async move {
            let ctx = origin
                .finish(turn.map(|r| r.ctx))
                .await
                .inspect_err(|error| {
                    if learn {
                        checks.rejected(error);
                    }
                })?;
            if injected {
                ctx.note_jit(versions.len()).await;
            }
            if !learn {
                return Ok(());
            }
            ctx.delivered(&versions);
            record(&ctx, checks, &query, correction).await
        })
    }
}

async fn record(ctx: &HomeAccess, checks: Tracker, query: &str, correction: bool) -> Result<()> {
    if let Some(proposal) = checks.observation() {
        return ctx
            .observe_completion(proposal.clone())
            .await
            .map(|_| ())
            .inspect_err(|error| checks.rejected(error));
    }
    if correction && checks.outcomes().is_empty() {
        ctx.note_correction(query).await;
    }
    for (index, passed) in checks.outcomes().iter().enumerate() {
        ctx.note_outcome(query, *passed, correction && index == 0)
            .await;
    }
    let mut result = Ok(());
    for (run, proposal) in checks.candidates(correction).await {
        if !(ctx.access)() {
            checks.rejected(&Error::Forbidden);
            return Err(Error::Forbidden);
        }
        let topic = if query.is_empty() {
            proposal.problem.clone()
        } else {
            query.to_owned()
        };
        if let Err(error) = ctx.verified_recovery(&topic, proposal, &run).await {
            checks.rejected(&error);
            result = Err(error);
        }
    }
    result
}

/// Update only a session-wide instruction from the owner. Fail closed on
/// unreadable state and apply the ordinary content veto to this turn alone.
fn apply_privacy(origin: &HomeTurn, text: &str) -> bool {
    use momo_services::home_repo::curator::{private_report, session_privacy_request};
    let words = bot_rules::owner_words(text).trim();
    let change = if bot_rules::owner_typed(words) && !words.starts_with(['/', '!', '$']) {
        session_privacy_request(&bot_rules::typed_words(words))
    } else {
        None
    };
    origin.session_private(change) != Ok(false) || private_report(words)
}

fn task(text: &str) -> Option<(String, bool)> {
    fn prefix(text: &str) -> &str {
        &text[..text.floor_char_boundary(8192)]
    }
    let text = bot_rules::owner_words(text).trim();
    if text.is_empty() || text.starts_with(['/', '!', '$']) {
        return None;
    }
    let (query, correction) = if let Some(message) = wrap::parse_agent_message(text) {
        (jit::features(prefix(&message.body)), false)
    } else if text.starts_with("<momo-") {
        return None;
    } else {
        let text = prefix(text);
        let correction =
            wrap::message_request(text).is_none() && correction_text(&bot_rules::typed_words(text));
        (jit::features(text), correction)
    };
    Some((query, correction))
}

async fn within_budget<T>(lookup: impl Future<Output = Option<T>>) -> Option<T> {
    let end = tokio::time::Instant::now() + DEADLINE;
    let result = tokio::time::timeout_at(end, lookup).await.ok()?;
    result.filter(|_| tokio::time::Instant::now() < end)
}

pub(super) async fn prepare(request: Option<Request>) -> Option<Prepared> {
    let Request {
        origin,
        query,
        held,
        receipt,
    } = request?;
    within_budget(async {
        let ctx = origin.open().await.ok()?;
        lookup(ctx, &query, &held, receipt).await
    })
    .await
}

async fn lookup(
    ctx: HomeAccess,
    query: &str,
    held: &[String],
    receipt: Weak<OnceLock<Receipt>>,
) -> Option<Prepared> {
    let revision = ctx.revision()?;
    let result = jit::search(&ctx, query, 3, true).await.ok()?;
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
            named: OnceLock::new(),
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
            let live = turn
                .ctx
                .revision()
                .or_else(|| turn.named.get()?.named_revision());
            if live != Some(revision) {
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

    mod first_turn;
    mod success;

    // A blocking task prevents Tokio's paused clock from jumping to the
    // deadline while waiting for real process I/O (especially Git on Windows).
    async fn prepare_turn(request: Option<Request>) -> Option<Prepared> {
        tokio::time::pause();
        let prepared = tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(prepare(request))
        })
        .await
        .unwrap();
        tokio::time::resume();
        prepared
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_local_home_cannot_hold_up_the_turn() {
        let start = tokio::time::Instant::now();
        assert_eq!(
            within_budget(std::future::pending::<Option<u8>>()).await,
            None
        );
        assert_eq!(start.elapsed(), Duration::from_millis(80));
        assert_eq!(within_budget(async { Some(7) }).await, Some(7));
        for (ms, expected) in [(79, Some(7)), (80, None)] {
            let result = within_budget(async {
                tokio::time::advance(Duration::from_millis(ms)).await;
                Some(7)
            })
            .await;
            assert_eq!(result, expected, "lookup completed at {ms} ms");
        }
    }

    #[tokio::test]
    async fn every_backend_injects_one_to_three_hits_and_sends_an_unchanged_prompt_on_timeout() {
        use super::super::PreparedContext;
        use crate::agent::{DirectApiProvider, ProviderCliKind};

        let backends = [
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            BackendId::ProviderCli(ProviderCliKind::Codex),
            BackendId::DirectApi(DirectApiProvider::OpenAi),
        ];
        let fixture = Fixture::new().await;
        let owner = fixture.owner();
        let ctx = owner.0.home_access(&owner.1).await.unwrap();
        let mut input = TurnInput::text("Parser E0308");
        input.turn_gen = Some(1);
        for count in 1..=3 {
            fixture
                .save(
                    &format!("lessons/{count}.md"),
                    &format!(
                        "# Parser E0308 {count}\n{}\n",
                        "형식을 확인하세요. ".repeat(30)
                    ),
                )
                .await;
            for backend in backends {
                let mut memory = Memory::default();
                let request = memory.start(Some(&owner), backend, &input).unwrap();
                let hit = lookup(ctx.clone(), &request.query, &request.held, request.receipt)
                    .await
                    .unwrap();
                assert_eq!(hit.turn.versions.len(), count, "{backend:?}");
                let text = hit
                    .inject()
                    .scope(async { TurnReference::test_current_text() })
                    .await;
                assert_eq!(text.matches("lessons/").count(), count, "{backend:?}");
                assert!(text.len() <= 400, "{backend:?}");
                memory
                    .finish(TurnFinishReason::Completed)
                    .unwrap()
                    .await
                    .unwrap();
                assert_eq!(memory.held.len(), count);
            }
        }
        // Neither preparing an excerpt nor starting a cancelled send
        // counts as delivery.
        for started in [false, true] {
            let mut memory = Memory::default();
            let request = memory.start(Some(&owner), backends[0], &input).unwrap();
            let reference = lookup(ctx.clone(), &request.query, &[], request.receipt)
                .await
                .unwrap()
                .inject();
            let reason = if started {
                assert!(
                    !reference
                        .scope(async { TurnReference::test_current_text() })
                        .await
                        .is_empty()
                );
                TurnFinishReason::Interrupted
            } else {
                TurnFinishReason::Completed
            };
            assert!(memory.finish(reason).is_none());
            assert!(memory.held.is_empty());
        }
        let status = fixture.read(json!({"op":"status"})).await.unwrap();
        assert_eq!(status["snapshot"]["automation"]["jitHits"], 4 * (1 + 2 + 3));
        assert_eq!(
            fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
            json!([])
        );

        // Let the real preparation start, then advance the clock while it is
        // resolving the local project. The send boundary must see no excerpt.
        tokio::time::pause();
        for backend in backends {
            let mut memory = Memory::default();
            let home = memory.start(Some(&owner), backend, &input);
            assert!(home.is_some());
            let (context, ()) = tokio::join!(biased;
                PreparedContext::prepare(None, None, None, home),
                tokio::time::advance(Duration::from_millis(80))
            );
            assert!(context.home.is_none(), "{backend:?}");
            let text = context
                .inject(&mut input)
                .scope(async { TurnReference::test_current_text() })
                .await;
            assert!(
                text.is_empty() && input.prompt == "Parser E0308",
                "{backend:?}"
            );
            assert!(memory.finish(TurnFinishReason::Completed).is_none());
            assert!(memory.held.is_empty());
        }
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
        let long = wrap::wrap_agent_message(
            &format!("Parser E0308 {}", "내용 ".repeat(3000)),
            "peer",
            None,
        );
        let (query, correction) = task(&long).unwrap();
        assert!(query.contains("E0308") && !correction);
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
    async fn accepted_lane_events_publish_one_lesson_and_skill_and_recall_only_the_lesson() {
        use super::super::AgentBackend;
        use crate::agent::{AgentEvent, ProviderCliKind};

        let fixture = Fixture::new().await;
        let owner = fixture.owner();
        let mut input = TurnInput::text("Parser E0308");
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let file = format!("parser_{}.rs", "part".repeat(24));
        let command = json!({"command":"cargo test -p private-argument"});
        let mut lane = AgentBackend::new(backend, None, None, None);
        for (generation, reason) in [
            (1, TurnFinishReason::Interrupted),
            (2, TurnFinishReason::Completed),
            (3, TurnFinishReason::Completed),
        ] {
            input.turn_gen = Some(generation);
            let request = lane.memory.home.start(Some(&owner), backend, &input);
            let prepared = prepare_turn(request).await.unwrap();
            assert!(prepared.excerpt.is_none());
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
                        call_id: format!("{generation}-{id}"),
                        name: name.into(),
                        arguments: Some(Box::new(args)),
                    },
                    AgentEvent::ToolCallFinished {
                        call_id: format!("{generation}-{id}"),
                        name: Some(name.into()),
                        output: Some(output.into()),
                        is_error: failed,
                    },
                ] {
                    lane.translate_accepted(&event, generation, "session", 10);
                }
            }
            let checks = &lane.memory.home.pending.as_ref().unwrap().checks;
            assert_eq!(checks.outcomes(), [false, true], "turn {generation}");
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
        let receipts = inbox["receipts"].as_array().unwrap();
        assert_eq!(receipts.len(), 2, "{inbox}");
        let proposal = &receipts
            .iter()
            .find(|r| r["proposal"]["kind"] == "lesson")
            .unwrap()["proposal"];
        assert!(receipts.iter().any(|r| r["proposal"]["kind"] == "skill"));
        let title = proposal["title"].as_str().unwrap();
        assert!(title.contains("E0308") && title.encode_utf16().count() <= 80);
        let units = ["problem", "resolution"]
            .iter()
            .map(|key| proposal[key].as_str().unwrap().encode_utf16().count())
            .sum::<usize>();
        assert!((40..=1800).contains(&units));
        assert!(!inbox.to_string().contains("private-"));
        assert!(fixture.inbox_exists());
        // The miss makes its verified resolution due on the first background
        // pass, below the batch threshold. Never expedite it by hand.
        fixture.publish_due().await;
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        let published = history["receipts"].as_array().unwrap();
        assert_eq!(published.len(), 2);
        for receipt in published {
            assert_eq!(receipt["state"], "published", "{history}");
            assert_eq!(receipt["curator"], json!({"mode":"rules"}));
            assert_eq!(receipt["commit"], fixture.server(&["rev-parse", "HEAD"]));
        }
        assert_eq!(fixture.server(&["rev-list", "--count", "HEAD"]), "2");
        let tree = fixture
            .read(json!({"op":"tree","prefix":"lessons/"}))
            .await
            .unwrap();
        let path = tree["documents"][0]["path"].as_str().unwrap();
        assert!(fixture.server(&["show", "HEAD:index.md"]).contains(path));
        let published = fixture.server(&["show", &format!("HEAD:{path}")]);
        assert!(published.contains("E0308") && !published.contains("private-"));
        assert_eq!(
            fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
            json!([])
        );

        input.turn_gen = Some(4);
        let request = lane.memory.home.start(Some(&owner), backend, &input);
        let started = std::time::Instant::now();
        let prepared = prepare_turn(request)
            .await
            .expect("next-turn lookup within the deadline");
        let elapsed = started.elapsed();
        assert_eq!(prepared.turn.versions.len(), 1);
        let text = prepared
            .inject()
            .scope(async { TurnReference::test_current_text() })
            .await;
        assert!(text.contains(path) && text.contains("E0308"), "{text}");
        assert!(text.len() <= 400 && !text.contains("private-"));
        eprintln!("Home JIT: 1 reference, {} bytes, {elapsed:?}", text.len());

        let (control, caller) = owner;
        for tool in ["momo_home_search", "momo_recall"] {
            let mut args = json!({"query":"E0308"});
            if tool == "momo_recall" {
                args["include_home"] = json!(true);
            }
            let result = control.run(&caller.tab_id, tool, args, None).await;
            assert!(!result.is_error, "{}", result.text);
            let response: Value = serde_json::from_str(&result.text).unwrap();
            let hit = &response["hits"][0];
            if tool == "momo_recall" {
                assert_eq!(hit["source"], "home", "{response}");
            }
            assert!(
                hit["ref"].is_string() && hit["path"].is_null(),
                "{response}"
            );
            let read = control
                .run(
                    &caller.tab_id,
                    "momo_home_read",
                    json!({"ref":hit["ref"]}),
                    None,
                )
                .await;
            assert!(
                !read.is_error && read.text.contains("E0308"),
                "{}",
                read.text
            );
        }
    }
}
