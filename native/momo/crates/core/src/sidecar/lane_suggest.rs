//! The lane's side of prompt suggestions on a tab of another backend (`suggest.rs`): the bridge's next-prompt
//! commands answered here, the request started after a clean turn end and stopped when its moment passes, and the
//! `next_prompt_config` / `next_prompt_update` frames the composer reads.

use std::time::Instant;

use serde_json::{Value, json};
use tokio::sync::watch;

use super::super::suggest::{self, Failure, Own};
use super::{Lane, Msg, now_ms, value_frame};
use crate::agent::{AgentEvent, TurnFinishReason};
use crate::server::Fault;

/// What a finished request hands back to the lane.
pub(in crate::sidecar) struct SuggestDone {
    pub generation: u64,
    pub epoch: u64,
    pub moment: u64,
    pub trigger: &'static str,
    pub ms: u64,
    pub used: Value,
    pub result: Result<Vec<String>, Failure>,
}

/// The commands a turn starts with: whatever suggestion is on its way is no longer wanted.
const TURN_COMMANDS: [&str; 3] = ["prompt", "steer", "follow_up"];

impl Lane {
    /// The session key the composer files a suggestion under (`sessionFile || sessionId`), as `get_state` says it.
    fn suggest_identity(&self) -> (Option<String>, String) {
        let file = self
            .agent
            .resume_handle
            .as_ref()
            .map(|handle| handle.native_id.clone());
        let id = file.clone().unwrap_or_else(|| self.tab.clone());
        (file, id)
    }

    fn emit_suggest_frame(&mut self, mut frame: Value) {
        let (file, id) = self.suggest_identity();
        frame["sessionId"] = json!(id);
        if let Some(file) = file {
            frame["sessionFile"] = json!(file);
        }
        self.emit_frame(value_frame(&frame), None);
    }

    fn emit_suggest_config(&mut self) {
        let mut frame = self.suggest.state(false);
        frame["type"] = json!("next_prompt_config");
        self.emit_frame(value_frame(&frame), None);
    }

    /// A next-prompt command of the composer or main, answered here (`None`: not one of them).
    pub(super) fn suggest_command(&mut self, request: &Value) -> Option<Result<Value, Fault>> {
        let ty = request.get("type").and_then(Value::as_str)?;
        if TURN_COMMANDS.contains(&ty) {
            self.suggest.cancel();
            return None;
        }
        let data = match ty {
            "get_next_prompt" => self.suggest.state(true),
            "next_prompt_set" => {
                let enabled = suggest::enabled_of(request);
                if enabled != self.suggest.enabled {
                    self.suggest.enabled = enabled;
                    if enabled {
                        self.suggest_ask("switch", false);
                    } else {
                        self.suggest.cancel();
                        self.suggest.last = None;
                        self.emit_suggest_frame(
                            json!({ "type": "next_prompt_update", "status": "cleared" }),
                        );
                    }
                }
                self.emit_suggest_config();
                self.suggest.state(false)
            }
            "next_prompt_shown" => {
                let shown = request.get("shown").and_then(Value::as_bool) != Some(false);
                let was = self.suggest.shown;
                self.suggest.shown = shown;
                if shown && !was {
                    self.suggest_ask("shown", false);
                }
                json!({})
            }
            "set_next_prompt_draft" => {
                let empty = request.get("empty").and_then(Value::as_bool) == Some(true);
                self.suggest.drafting = !empty;
                if empty {
                    self.suggest_ask("draft", false);
                } else {
                    // Typing stops a request; the suggestion the person saw stays theirs to bring back.
                    self.suggest.cancel();
                }
                json!({})
            }
            "refresh_next_prompt" => {
                let reason = match request.get("reason").and_then(Value::as_str) {
                    Some("bash") => "bash",
                    Some("switch") => "switch",
                    _ => "refresh",
                };
                self.suggest_ask(reason, true);
                json!({})
            }
            "cancel_next_prompt" => {
                if request.get("scope").and_then(Value::as_str) != Some("inline") {
                    self.suggest.cancel();
                }
                json!({})
            }
            "set_next_prompt_children" => {
                self.suggest.children = suggest::children_of(request);
                json!({})
            }
            // No inline completion on another backend (`inline: false` in the state): nothing fits.
            "complete_inline" => json!({
                "requestId": request.get("requestId").cloned().unwrap_or(Value::Null),
                "text": null,
            }),
            _ => return None,
        };
        let id = request.get("id").and_then(Value::as_str).map(str::to_owned);
        Some(Ok(json!({
            "id": id,
            "type": "response",
            "command": ty,
            "success": true,
            "data": data,
        })))
    }

    /// A turn started or finished on the tab's backend: a start makes the kept suggestion stale and stops a request
    /// under way; a clean finish is a new moment to suggest for.
    pub(super) fn suggest_on_event(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::TurnStarted { .. } => {
                self.suggest.cancel();
                self.suggest.last = None;
            }
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed | TurnFinishReason::Unknown,
                ..
            } => {
                self.suggest.moment += 1;
                self.suggest_ask("turn", false);
            }
            _ => {}
        }
    }

    /// Starts a request for the current moment when the gate lets it (`gateSuggestion`).
    pub(super) fn suggest_ask(&mut self, trigger: &'static str, forced: bool) {
        if self.disposed || self.quit || !self.suggest.may_ask(forced) || self.agent.is_streaming()
        {
            return;
        }
        let history = self.agent.transcript.extract_history_messages();
        let Some(prompt) = suggest::request(&history, &self.suggest.children) else {
            return;
        };
        let agent = &self.agent;
        // The tab's own account environment and direct API settings, as its own session gets them.
        let spec = agent.build_spec(&self.tab, &self.cwd);
        let own = Own {
            backend: agent.backend,
            account_id: agent.account_id.clone(),
            model: agent.model.clone(),
            sub_provider: agent.sub_provider.clone(),
            isolated_env: spec.isolated_env,
            direct_api: spec.api_config,
        };
        let moment = self.suggest.moment;
        self.suggest.asked = Some(moment);
        let helper = match suggest::helper(
            &agent.effective_registry(),
            &agent.accounts(),
            own,
            std::env::temp_dir(),
        ) {
            Ok(helper) => helper,
            Err(failure) => {
                self.suggest_failed(trigger, failure, 0);
                return;
            }
        };
        let used = helper.used.clone();
        self.suggest.model = Some(used.clone());
        self.suggest.requests += 1;
        let (cancel, cancelled) = watch::channel(false);
        self.suggest.running = Some(cancel);
        let epoch = self.suggest.epoch;
        let generation = self.generation;
        let inbox = self.inbox.clone();
        let timeout = self.suggest_timeout;
        tokio::spawn(async move {
            let started = Instant::now();
            let result = suggest::generate(helper, prompt, cancelled, timeout)
                .await
                .map(|reply| suggest::candidates(&reply, &history));
            let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let _ = inbox.send(Msg::AgentSuggestDone(Box::new(SuggestDone {
                generation,
                epoch,
                moment,
                trigger,
                ms,
                used,
                result,
            })));
        });
    }

    fn suggest_failed(&mut self, trigger: &'static str, failure: Failure, ms: u64) {
        self.suggest.unavailable = Some((failure.reason, failure.detail.clone()));
        let mut frame = json!({
            "type": "next_prompt_update",
            "status": "unavailable",
            "trigger": trigger,
            "reason": failure.reason,
            "ms": ms,
        });
        if let Some(detail) = failure.detail {
            frame["detail"] = json!(detail);
        }
        self.emit_suggest_frame(frame);
    }

    /// A request ended. Its answer counts only while its moment holds (no new turn, no keystroke, no cancel since);
    /// a failure never touches the tab's own session.
    pub(super) fn on_suggest_done(&mut self, done: SuggestDone) {
        if !self.is_live(done.generation) || done.epoch != self.suggest.epoch {
            return;
        }
        self.suggest.running = None;
        if done.moment != self.suggest.moment || self.agent.is_streaming() {
            // The moment moved while the request ran: ask for the new one.
            self.suggest.asked = None;
            self.suggest_ask(done.trigger, false);
            return;
        }
        match done.result {
            Ok(candidates) => {
                self.suggest.unavailable = None;
                let at = now_ms();
                let id = self.suggest.next_id(&self.tab, at);
                let (file, session) = self.suggest_identity();
                let mut last = json!({
                    "id": id,
                    "candidates": candidates,
                    "used": done.used,
                    "at": at,
                    "sessionId": session,
                });
                if let Some(file) = file {
                    last["sessionFile"] = json!(file);
                }
                self.suggest.last = Some(last);
                self.emit_suggest_frame(json!({
                    "type": "next_prompt_update",
                    "status": "ready",
                    "trigger": done.trigger,
                    "id": id,
                    "candidates": candidates,
                    "used": done.used,
                    "ms": done.ms,
                }));
            }
            Err(failure) => self.suggest_failed(done.trigger, failure, done.ms),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde_json::value::RawValue;
    use tokio::sync::{mpsc, oneshot};

    use super::super::codex_r10_lane_tests::bare_lane;
    use super::*;
    use crate::agent::adapter::{AgentAdapter, AgentSession, BoxFuture};
    use crate::agent::registry::AdapterRegistry;
    use crate::agent::types::{
        AgentCapabilities, AgentError, BackendId, DirectApiProvider, InstalledBackend,
        ProviderCliKind, SessionSpec, TurnInput,
    };
    use crate::server::Events;
    use crate::sidecar::agent_lane::AgentBackend;

    /// How the fake backend answers a one-off request.
    #[derive(Clone, Copy)]
    enum Answer {
        Lines,
        Error,
        Never,
    }

    /// A backend whose sessions answer a turn as `answer` says, recording every spec it started and every stop.
    struct Fake {
        id: BackendId,
        answer: Answer,
        specs: Mutex<Vec<SessionSpec>>,
        stops: Mutex<u32>,
        senders: Mutex<Vec<mpsc::Sender<AgentEvent>>>,
    }

    impl Fake {
        fn new(id: BackendId, answer: Answer) -> Arc<Self> {
            Arc::new(Self {
                id,
                answer,
                specs: Mutex::new(Vec::new()),
                stops: Mutex::new(0),
                senders: Mutex::new(Vec::new()),
            })
        }
    }

    impl AgentAdapter for Fake {
        fn id(&self) -> BackendId {
            self.id
        }
        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::provider_cli(ProviderCliKind::ClaudeCode)
        }
        fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
            Box::pin(async move {
                InstalledBackend::available(
                    self.id,
                    crate::agent::types::DiscoverySource::UserInstall,
                )
            })
        }
        fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            Box::pin(async move {
                let (tx, rx) = mpsc::channel(16);
                self.senders.lock().unwrap().push(tx);
                let session =
                    AgentSession::new(spec.session_id.clone(), self.id, self.capabilities(), rx);
                self.specs.lock().unwrap().push(spec);
                Ok(session)
            })
        }
        fn send_turn<'a>(
            &'a self,
            _session: &'a AgentSession,
            _input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async move {
                let tx = self.senders.lock().unwrap().last().cloned().unwrap();
                match self.answer {
                    Answer::Lines => {
                        for text in ["테스트 돌려줘\n", "1. PR 열어줘\n", "로그 보여줘"]
                        {
                            let _ = tx
                                .send(AgentEvent::TextDelta {
                                    text: text.into(),
                                    block_index: None,
                                })
                                .await;
                        }
                        let _ = tx
                            .send(AgentEvent::TurnFinished {
                                turn_id: None,
                                reason: TurnFinishReason::Completed,
                                resume_handle: None,
                            })
                            .await;
                        Ok(())
                    }
                    Answer::Error => Err(AgentError::Provider {
                        status: Some(429),
                        message: "rate limited".into(),
                        retryable: true,
                    }),
                    Answer::Never => Ok(()),
                }
            })
        }
        fn interrupt<'a>(
            &'a self,
            _session: &'a AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn stop<'a>(
            &'a self,
            _session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async move {
                *self.stops.lock().unwrap() += 1;
                Ok(())
            })
        }
    }

    struct Rig {
        lane: Lane,
        rx: mpsc::UnboundedReceiver<Msg>,
        frames: mpsc::UnboundedReceiver<crate::wire::Frame>,
        _keep: mpsc::UnboundedSender<crate::wire::Frame>,
        fake: Arc<Fake>,
        _accounts: tempfile::TempDir,
    }

    fn rig(backend: BackendId, answer: Answer) -> Rig {
        let (inbox, rx) = mpsc::unbounded_channel();
        let (events, keep, frames) = Events::capture();
        let fake = Fake::new(backend, answer);
        let mut registry = AdapterRegistry::new();
        registry.register(fake.clone());
        let mut agent = AgentBackend::new(backend, Some("model-x".into()), None, None);
        agent.registry = Some(Arc::new(registry));
        // An empty accounts folder: no fast helper role, so the tab's own backend and model run the request.
        let accounts = tempfile::tempdir().unwrap();
        agent.accounts_override = Some(crate::accounts::registry_for_dir(accounts.path()));
        let mut lane = bare_lane("tab-suggest", inbox, events, agent);
        lane.quiet = false;
        lane.agent.transcript.hydrate_history(
            "tab-suggest",
            vec![
                json!({ "role": "user", "content": "로그인 고쳐줘" }),
                json!({ "role": "assistant", "content": [{ "type": "text", "text": "로그인 검증 순서를 고쳤습니다." }] }),
            ],
        );
        Rig {
            lane,
            rx,
            frames,
            _keep: keep,
            fake,
            _accounts: accounts,
        }
    }

    fn finished() -> AgentEvent {
        AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        }
    }

    /// The `next_prompt_*` frames emitted so far.
    fn suggest_frames(frames: &mut mpsc::UnboundedReceiver<crate::wire::Frame>) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let (_, bin) = frame.parts();
            if let Some(bin) = bin
                && let Ok(value) = serde_json::from_slice::<Value>(bin)
                && value["type"]
                    .as_str()
                    .is_some_and(|ty| ty.starts_with("next_prompt_"))
            {
                out.push(value);
            }
        }
        out
    }

    async fn deliver(rig: &mut Rig) {
        let msg = tokio::time::timeout(Duration::from_secs(5), rig.rx.recv())
            .await
            .expect("the request ends")
            .expect("inbox open");
        let Msg::AgentSuggestDone(done) = msg else {
            panic!("expected a suggestion answer");
        };
        rig.lane.on_suggest_done(*done);
    }

    fn command(lane: &mut Lane, json: &str) -> Value {
        lane.suggest_command(&serde_json::from_str(json).unwrap())
            .expect("a next-prompt command")
            .expect("answered")
    }

    #[tokio::test]
    async fn a_clean_turn_end_on_a_provider_cli_tab_suggests_through_a_one_off_session() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        rig.lane.suggest_on_event(&finished());
        deliver(&mut rig).await;
        let frames = suggest_frames(&mut rig.frames);
        let ready = frames
            .iter()
            .find(|f| f["status"] == "ready")
            .expect("a ready frame");
        assert_eq!(
            ready["candidates"],
            json!(["테스트 돌려줘", "PR 열어줘", "로그 보여줘"])
        );
        assert_eq!(ready["trigger"], "turn");
        assert_eq!(ready["sessionId"], "tab-suggest");
        assert_eq!(
            ready["used"],
            json!({ "model": "model-x", "role": "session" })
        );
        // One-off, read-only, kept nowhere, in a folder of its own, and stopped.
        let specs = rig.fake.specs.lock().unwrap().clone();
        assert_eq!(specs.len(), 1);
        assert!(specs[0].ephemeral);
        assert_eq!(specs[0].approval_mode, crate::agent::ApprovalMode::ReadOnly);
        assert!(specs[0].resume.is_none() && specs[0].initial_history.is_empty());
        assert_ne!(specs[0].cwd, std::path::PathBuf::from("/repo"));
        assert_eq!(*rig.fake.stops.lock().unwrap(), 1);
        // The composer hydrates it back (`get_next_prompt` → `last`).
        let state = command(&mut rig.lane, r#"{"type":"get_next_prompt"}"#);
        assert_eq!(state["data"]["suggestions"], true);
        assert_eq!(state["data"]["inline"], false);
        assert_eq!(state["data"]["requests"]["suggest"], 1);
        assert_eq!(state["data"]["last"]["candidates"][0], "테스트 돌려줘");
        // The same moment is never asked twice.
        rig.lane.suggest_ask("draft", false);
        assert!(rig.lane.suggest.running.is_none());
    }

    #[tokio::test]
    async fn a_direct_api_tab_suggests_too() {
        let mut rig = rig(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            Answer::Lines,
        );
        rig.lane.suggest_on_event(&finished());
        deliver(&mut rig).await;
        let frames = suggest_frames(&mut rig.frames);
        assert!(frames.iter().any(|f| f["status"] == "ready"));
        assert!(rig.fake.specs.lock().unwrap()[0].ephemeral);
    }

    #[tokio::test]
    async fn an_aborted_or_failed_turn_suggests_nothing() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::Codex),
            Answer::Lines,
        );
        for reason in [TurnFinishReason::Interrupted, TurnFinishReason::Error] {
            rig.lane.suggest_on_event(&AgentEvent::TurnFinished {
                turn_id: None,
                reason,
                resume_handle: None,
            });
        }
        assert!(rig.lane.suggest.running.is_none());
        assert!(rig.fake.specs.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_new_turn_or_a_keystroke_cancels_the_request_and_drops_its_answer() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Never,
        );
        rig.lane.suggest_on_event(&finished());
        assert!(rig.lane.suggest.running.is_some());
        rig.lane.suggest_on_event(&AgentEvent::TurnStarted {
            turn_id: None,
            model: None,
            resume_handle: None,
        });
        assert!(rig.lane.suggest.running.is_none());
        deliver(&mut rig).await;
        assert!(
            suggest_frames(&mut rig.frames)
                .iter()
                .all(|f| f["status"] != "ready")
        );
        assert_eq!(
            *rig.fake.stops.lock().unwrap(),
            1,
            "the one-off session is stopped"
        );

        // A keystroke: the draft command stops the next request too; an emptied draft asks again.
        rig.lane.suggest_on_event(&finished());
        assert!(rig.lane.suggest.running.is_some());
        command(
            &mut rig.lane,
            r#"{"type":"set_next_prompt_draft","empty":false}"#,
        );
        assert!(rig.lane.suggest.running.is_none());
        deliver(&mut rig).await;
        command(
            &mut rig.lane,
            r#"{"type":"set_next_prompt_draft","empty":true}"#,
        );
        assert!(
            rig.lane.suggest.running.is_some(),
            "the unsuggested moment is asked again"
        );
        // A prompt the person sends cancels it before the turn even starts.
        assert!(
            rig.lane
                .suggest_command(&json!({ "type": "prompt", "message": "hi" }))
                .is_none()
        );
        assert!(rig.lane.suggest.running.is_none());
    }

    #[tokio::test]
    async fn closing_the_tab_cancels_the_request() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Never,
        );
        rig.lane.suggest_on_event(&finished());
        rig.lane.dispose(Duration::from_millis(1));
        assert!(rig.lane.suggest.running.is_none());
        deliver(&mut rig).await;
        assert_eq!(*rig.fake.stops.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn the_switch_off_asks_nothing_and_clears_what_was_shown() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        let answer = command(
            &mut rig.lane,
            r#"{"type":"next_prompt_set","suggestions":false,"inline":true}"#,
        );
        assert_eq!(answer["data"]["suggestions"], false);
        let frames = suggest_frames(&mut rig.frames);
        assert!(frames.iter().any(|f| f["status"] == "cleared"));
        assert!(
            frames
                .iter()
                .any(|f| f["type"] == "next_prompt_config" && f["suggestions"] == false)
        );
        rig.lane.suggest_on_event(&finished());
        command(
            &mut rig.lane,
            r#"{"type":"refresh_next_prompt","reason":"refresh"}"#,
        );
        assert!(rig.lane.suggest.running.is_none());
        assert!(rig.fake.specs.lock().unwrap().is_empty());
        // Back on: the moment it skipped is asked.
        command(
            &mut rig.lane,
            r#"{"type":"next_prompt_set","suggestions":true,"inline":true}"#,
        );
        deliver(&mut rig).await;
        assert!(
            suggest_frames(&mut rig.frames)
                .iter()
                .any(|f| f["status"] == "ready")
        );
    }

    #[tokio::test]
    async fn a_hidden_tab_asks_when_it_is_shown_again() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        command(
            &mut rig.lane,
            r#"{"type":"next_prompt_shown","shown":false}"#,
        );
        rig.lane.suggest_on_event(&finished());
        assert!(rig.lane.suggest.running.is_none());
        command(
            &mut rig.lane,
            r#"{"type":"next_prompt_shown","shown":true}"#,
        );
        deliver(&mut rig).await;
        let ready = suggest_frames(&mut rig.frames)
            .into_iter()
            .find(|f| f["status"] == "ready")
            .unwrap();
        assert_eq!(ready["trigger"], "shown");
    }

    #[tokio::test]
    async fn a_failure_or_timeout_is_a_quiet_unavailable_frame_and_the_session_runs_on() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Error,
        );
        rig.lane.suggest_on_event(&finished());
        deliver(&mut rig).await;
        let frame = suggest_frames(&mut rig.frames).pop().unwrap();
        assert_eq!(frame["status"], "unavailable");
        assert_eq!(frame["reason"], "refused");
        assert_eq!(
            rig.lane.status, "starting",
            "the tab's own state is untouched"
        );

        let mut rig = rig_with_timeout(Answer::Never, Duration::from_millis(30));
        rig.lane.suggest_on_event(&finished());
        deliver(&mut rig).await;
        let frame = suggest_frames(&mut rig.frames).pop().unwrap();
        assert_eq!(frame["reason"], "offline");
        assert_eq!(*rig.fake.stops.lock().unwrap(), 1);
        let state = command(&mut rig.lane, r#"{"type":"get_next_prompt"}"#);
        assert_eq!(state["data"]["unavailable"], "offline");
    }

    fn rig_with_timeout(answer: Answer, timeout: Duration) -> Rig {
        let mut rig = rig(BackendId::ProviderCli(ProviderCliKind::ClaudeCode), answer);
        rig.lane.suggest_timeout = timeout;
        rig
    }

    #[tokio::test]
    async fn the_inline_and_children_commands_are_answered_not_refused() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            Answer::Lines,
        );
        let inline = command(
            &mut rig.lane,
            r#"{"type":"complete_inline","draft":"run the","requestId":"r1"}"#,
        );
        assert_eq!(inline["data"], json!({ "requestId": "r1", "text": null }));
        command(
            &mut rig.lane,
            r#"{"type":"set_next_prompt_children","children":[{"title":"Review"}]}"#,
        );
        assert_eq!(rig.lane.suggest.children.len(), 1);
        // Through the lane's command path: answered, never `unsupported_backend_command`.
        let (reply, answered) = oneshot::channel();
        let raw = RawValue::from_string(r#"{"type":"get_next_prompt","id":"g1"}"#.into()).unwrap();
        rig.lane.stock(9, &raw, None, reply);
        answered.await.unwrap().unwrap();
    }
}
