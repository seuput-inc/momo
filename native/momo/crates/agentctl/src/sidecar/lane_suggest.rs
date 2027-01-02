//! The lane's side of prompt suggestions on a tab of another backend (`suggest.rs`): the bridge's next-prompt
//! commands answered here, the request started after a clean turn end and stopped when its moment passes, and the
//! `next_prompt_config` / `next_prompt_update` frames the composer reads.

use std::time::Instant;

use serde_json::{Value, json};
use tokio::sync::watch;

use super::super::single_shot::{self, Failure, Own};
use super::super::suggest;
use super::super::suggest_kept;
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

    /// A lane opening on a session whose last suggestion was kept (`suggest_kept.rs`): `get_next_prompt` answers it at
    /// once, and its moment counts as suggested, so showing the tab asks nothing until a new turn ends.
    pub(super) fn suggest_restore(&mut self) {
        // Switched off: nothing of before shows (the entry stays for when it is back on).
        if !self.suggest.enabled {
            return;
        }
        let (_, session) = self.suggest_identity();
        if let Some(last) = suggest_kept::kept(self.suggest_file.as_deref(), &session) {
            self.suggest.last = Some(last);
            self.suggest.moment = 1;
            self.suggest.asked = Some(1);
        }
    }

    /// The kept suggestion is stale (a turn starts, a prompt is sent, the switch goes off): a request under way stops
    /// and nothing of it stays, in memory or on disk.
    fn suggest_stale(&mut self) {
        self.suggest.cancel();
        self.suggest.last = None;
        let (_, session) = self.suggest_identity();
        suggest_kept::forget(self.suggest_file.as_deref(), &session);
    }

    /// No refresh (including one after a failed or interrupted turn) may reuse the previous turn's reply.
    fn suggest_before_turn(&mut self) {
        self.suggest_stale();
        self.suggest.moment = 0;
        self.suggest.asked = None;
    }

    /// ⌘N: the old conversation's suggestion state goes (`session` is its identity, taken before the new session
    /// dropped its handle); the children main reports stay, they are the board's.
    pub(super) fn suggest_start_over(&mut self, session: &str) {
        self.suggest.cancel();
        suggest_kept::forget(self.suggest_file.as_deref(), session);
        self.suggest.last = None;
        self.suggest.moment = 0;
        self.suggest.asked = None;
        self.suggest.unavailable = None;
        self.suggest.drafting = false;
    }

    /// The session identity [`Self::suggest_start_over`] takes.
    pub(super) fn suggest_session(&self) -> String {
        self.suggest_identity().1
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
            self.suggest_before_turn();
            return None;
        }
        let data = match ty {
            "get_next_prompt" => self.suggest.state(true),
            "next_prompt_set" => {
                let enabled = suggest::enabled_of(request);
                if enabled != self.suggest.enabled {
                    self.suggest.enabled = enabled;
                    if enabled {
                        // Back on (`next_prompt_set` in `next-prompt-engine.ts`): the moment is asked again, even one
                        // asked before the switch went off.
                        self.suggest.asked = None;
                        self.suggest_ask("refresh", true);
                    } else {
                        self.suggest_stale();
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
                // Like the bridge, only an explicit refresh bypasses a cached answer.
                self.suggest_ask(reason, reason == "refresh");
                json!({})
            }
            "cancel_next_prompt" => {
                if request.get("scope").and_then(Value::as_str) != Some("inline") {
                    self.suggest.cancel();
                }
                json!({})
            }
            "set_next_prompt_children" => {
                let children = suggest::children_of(request);
                if children != self.suggest.children {
                    self.suggest.children = children;
                    // The request and cleaner both read the children. Coalesce board changes during a request
                    // into one fresh read on completion. A suggestion already shown stays until the next turn.
                    if self.suggest.running.is_some() {
                        self.suggest.moment += 1;
                    }
                }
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
            AgentEvent::TurnStarted { .. } => self.suggest_before_turn(),
            // Only a turn that genuinely completed: an `Unknown` end (a backend that could not tell) is no clean end.
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            } => {
                self.suggest.moment += 1;
                self.suggest_ask("turn", false);
            }
            _ => {}
        }
    }

    /// Suggestions and explicit rewrites use the same fast helper, with the tab's own fallback only when unconfigured.
    pub(super) fn prompt_helper(&self) -> Result<single_shot::Helper, Failure> {
        let agent = &self.agent;
        // Only the account settings. Building a full session spec can copy the transcript and look up MCP
        // servers, neither of which the tool-free helper session receives.
        let own = Own {
            backend: agent.backend,
            account_id: agent.account_id.clone(),
            model: agent.model.clone(),
            sub_provider: agent.sub_provider.clone(),
            isolated_env: agent.own_isolated_env(),
            direct_api: agent.own_api_config(),
        };
        single_shot::helper(
            &agent.effective_registry(),
            &agent.accounts(),
            own,
            std::env::temp_dir(),
        )
    }

    /// Starts a request for the current moment when the gate lets it (`gateSuggestion`).
    pub(super) fn suggest_ask(&mut self, trigger: &'static str, forced: bool) {
        if self.disposed || self.quit || !self.suggest.may_ask(forced) || self.agent.is_streaming()
        {
            return;
        }
        let history = self.agent.transcript.suggestion_history();
        let Some(prompt) = suggest::request(&history, &self.suggest.children) else {
            return;
        };
        let children = self.suggest.children.clone();
        let moment = self.suggest.moment;
        let helper = match self.prompt_helper() {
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
            let result = single_shot::generate(helper, prompt, cancelled, timeout)
                .await
                .map(|reply| suggest::candidates(&reply, &history, &children));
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
        self.suggest.asked = Some(self.suggest.moment);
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
                self.suggest.asked = Some(done.moment);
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
                suggest_kept::keep(self.suggest_file.as_deref(), &session, &last);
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
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde_json::value::RawValue;
    use tokio::sync::{Notify, mpsc, oneshot};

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
        Level,
        Lines,
        Error,
        Never,
    }

    /// A backend whose sessions answer a turn as `answer` says, recording every spec it started, every prompt it was
    /// sent and every stop, and telling `sent` when a turn was sent.
    struct Fake {
        id: BackendId,
        answer: Answer,
        specs: Mutex<Vec<SessionSpec>>,
        prompts: Mutex<Vec<String>>,
        inputs: Mutex<Vec<TurnInput>>,
        stops: Mutex<u32>,
        /// The ids of the sessions stopped, in order.
        stopped: Mutex<Vec<String>>,
        senders: Mutex<std::collections::HashMap<String, mpsc::Sender<AgentEvent>>>,
        sent: Notify,
    }

    impl Fake {
        fn new(id: BackendId, answer: Answer) -> Arc<Self> {
            Arc::new(Self {
                id,
                answer,
                specs: Mutex::new(Vec::new()),
                prompts: Mutex::new(Vec::new()),
                inputs: Mutex::default(),
                stops: Mutex::new(0),
                stopped: Mutex::new(Vec::new()),
                senders: Mutex::default(),
                sent: Notify::new(),
            })
        }

        fn stops(&self) -> u32 {
            *self.stops.lock().unwrap()
        }

        fn started(&self) -> usize {
            self.specs.lock().unwrap().len()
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
                self.senders
                    .lock()
                    .unwrap()
                    .insert(spec.session_id.clone(), tx);
                let session =
                    AgentSession::new(spec.session_id.clone(), self.id, self.capabilities(), rx);
                self.specs.lock().unwrap().push(spec);
                Ok(session)
            })
        }
        fn send_turn<'a>(
            &'a self,
            session: &'a AgentSession,
            input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async move {
                self.prompts.lock().unwrap().push(input.prompt.clone());
                self.inputs.lock().unwrap().push(input);
                self.sent.notify_one();
                let tx = self.senders.lock().unwrap()[session.id()].clone();
                match self.answer {
                    Answer::Lines | Answer::Level => {
                        let lines: &[&str] = if matches!(self.answer, Answer::Level) {
                            &["high"]
                        } else {
                            &["테스트 돌려줘\n", "1. PR 열어줘\n", "로그 보여줘"]
                        };
                        for &text in lines {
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
        fn steer<'a>(
            &'a self,
            session: &'a AgentSession,
            input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            if self.id == BackendId::ProviderCli(ProviderCliKind::Codex) {
                return self.send_turn(session, input);
            }
            Box::pin(async move {
                Err(AgentError::UnsupportedCapability {
                    backend: self.id,
                    capability: "mid_turn_steer".into(),
                })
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
            session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async move {
                *self.stops.lock().unwrap() += 1;
                self.stopped.lock().unwrap().push(session.id().to_owned());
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
        /// The backend an OMP fast helper role runs on.
        omp: Arc<Fake>,
        _accounts: tempfile::TempDir,
    }

    fn rig(backend: BackendId, answer: Answer) -> Rig {
        rig_with(backend, answer, |_| {})
    }

    /// A lane on `backend` whose accounts folder `accounts` fills before the registry reads it.
    fn rig_with(backend: BackendId, answer: Answer, accounts: impl FnOnce(&Path)) -> Rig {
        let (inbox, rx) = mpsc::unbounded_channel();
        let (events, keep, frames) = Events::capture();
        let fake = Fake::new(backend, answer);
        let omp = Fake::new(BackendId::Omp, Answer::Lines);
        let mut registry = AdapterRegistry::new();
        registry.register(fake.clone());
        registry.register(omp.clone());
        let mut agent = AgentBackend::new(backend, Some("model-x".into()), None, None);
        agent.registry = Some(Arc::new(registry));
        // An empty accounts folder unless `accounts` fills it: no fast helper role, so the tab's own backend and model
        // run the request.
        let dir = tempfile::tempdir().unwrap();
        accounts(dir.path());
        agent.accounts_override = Some(crate::accounts::registry_for_dir(dir.path()));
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
            omp,
            _accounts: dir,
        }
    }

    fn judge_rig(answer: Answer, light: bool) -> Rig {
        let mut rig = rig_with(
            BackendId::ProviderCli(ProviderCliKind::Codex),
            answer,
            |dir| {
                let mut models = vec![
                    json!({"id":"model-x","name":"Target","provider":"openai","reasoningEfforts":["high","low","medium"]}),
                ];
                if light {
                    models.push(json!({"id":"family-mini","name":"Mini","provider":"openai","reasoningEfforts":["minimal","high"]}));
                }
                let reg = crate::accounts::AccountRegistry::new(dir);
                std::fs::create_dir_all(dir.join("accounts/codex/fixture")).unwrap();
                std::fs::write(reg.accounts_file(), json!({"version":2,"revision":0,"accounts":[{
                "id":"codex","kind":"provider_cli","backend":{"kind":"provider_cli","provider":"codex"},"label":"Codex","enabled":true,
                "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":"codex/fixture","env_var":"CODEX_HOME","secret_ref":"codex"},
                "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,"cachedModels":models}]}).to_string()).unwrap();
            },
        );
        rig.lane.agent.account_id = Some("codex".into());
        rig.lane.agent.clamp_model_options();
        rig.lane.suggest.enabled = false;
        immediate(
            &mut rig.lane,
            json!({"type":"set_session_name","name":"Judge test"}),
        );
        rig
    }

    fn immediate(lane: &mut Lane, request: Value) -> Value {
        let result = lane
            .agent
            .dispatch_request(
                &request,
                &lane.tab,
                &lane.cwd,
                2,
                lane.generation,
                0,
                lane.inbox.clone(),
                &mut None,
                true,
            )
            .unwrap();
        let crate::sidecar::agent_lane::DispatchOutcome::Immediate(ack) = result else {
            panic!("command was held behind the helper");
        };
        assert_eq!(ack["success"], true);
        ack
    }

    async fn drain_turns(rig: &mut Rig) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while rig.lane.agent.judge.admitted.is_some() || !rig.lane.agent.judge.queue.is_empty()
            {
                rig.lane.handle(rig.rx.recv().await.unwrap());
            }
        })
        .await
        .expect("all admitted turns finish");
    }

    #[tokio::test]
    async fn user_and_delegated_worker_tasks_judge_only_the_body_and_send_concrete_effort() {
        let body = "debug the intermittent deadlock";
        for light in [true, false] {
            let mut rig = judge_rig(Answer::Level, light);
            let text = if light {
                rig.lane.agent.mark_worker(&rig.lane.cwd);
                crate::agentctl::service::wrap::wrap_agent_message(body, "coordinator", None)
            } else {
                body.into()
            };
            immediate(
                &mut rig.lane,
                json!({"type":"prompt","message":text,"turnId":"t"}),
            );
            drain_turns(&mut rig).await;
            assert!(
                rig.fake
                    .specs
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|spec| !spec.ephemeral)
            );
            let inputs = rig.fake.inputs.lock().unwrap();
            assert_eq!(inputs.len(), 1);
            assert_eq!(inputs[0].effort.as_deref(), Some("high"));
            let lane = &mut rig.lane;
            assert_eq!(lane.agent.thinking_configured.as_deref(), Some("auto"));
            assert_eq!(lane.agent.thinking_level.as_deref(), Some("high"));
        }
    }

    #[tokio::test]
    async fn instructions_before_admission_reach_the_first_request_but_follow_ups_wait() {
        let mut rig = judge_rig(Answer::Level, true);
        for command in [
            json!({"type":"prompt","message":"first task","streamingBehavior":"steer"}),
            json!({"type":"follow_up","message":"later task"}),
            json!({"type":"steer","message":"check tests","images":[{"type":"image","mimeType":"image/png","data":"AQ=="}]}),
            json!({"type":"prompt","message":"also lint","streamingBehavior":"steer"}),
        ] {
            let ack = immediate(&mut rig.lane, command.clone());
            assert_eq!(ack["command"], command["type"]);
        }
        let queue = rig.lane.agent.queue_snapshot();
        assert_eq!(queue["steering"].as_array().unwrap().len(), 2);
        assert_eq!(queue["followUp"][0]["text"], "later task");
        drain_turns(&mut rig).await;
        let inputs = rig.fake.inputs.lock().unwrap();
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0].prompt, "first task\n\ncheck tests\n\nalso lint");
        assert_eq!(inputs[0].attachments.len(), 1);
        assert_eq!(inputs[1].prompt, "later task");
        assert!(inputs[1].attachments.is_empty());
    }

    #[tokio::test]
    async fn concurrent_prompts_are_acknowledged_before_judging_and_delivered_in_order() {
        let mut rig = judge_rig(Answer::Level, true);
        for text in ["first task", "second task"] {
            immediate(&mut rig.lane, json!({"type":"prompt","message":text}));
        }
        let state = immediate(&mut rig.lane, json!({"type":"get_state"}));
        assert_eq!(state["data"]["queuedMessageCount"], 1);
        assert_eq!(state["data"]["isStreaming"], true);
        drain_turns(&mut rig).await;
        let prompts = rig.fake.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert_eq!([&prompts[0], &prompts[1]], ["first task", "second task"]);
    }

    #[tokio::test]
    async fn auto_effort_rejects_invalid_images_before_ack_and_delivers_queued_images_with_judged_effort()
     {
        let mut rig = judge_rig(Answer::Level, true);
        assert_eq!(rig.lane.agent.thinking_configured.as_deref(), Some("auto"));
        let prompt = |text: &str, data: &str| {
            json!({
                "type": "prompt", "message": text,
                "images": [{"type": "image", "mimeType": "image/png", "data": data}]
            })
        };
        for (index, (text, data)) in [("first", "AQ=="), ("second", "Ag==")]
            .into_iter()
            .enumerate()
        {
            let lane = &mut rig.lane;
            let epoch = lane.agent.judge.epoch;
            let result = lane.agent.dispatch_request(
                &prompt("invalid", "!"),
                &lane.tab,
                &lane.cwd,
                1,
                lane.generation,
                0,
                lane.inbox.clone(),
                &mut None,
                true,
            );
            assert!(matches!(result, Err(fault) if fault.code == "invalid_spec"));
            assert_eq!(lane.agent.judge.epoch, epoch);
            assert_eq!(lane.agent.judge.admitted.is_some(), index != 0);
            assert!(lane.agent.judge.queue.is_empty());
            immediate(lane, prompt(text, data));
        }
        assert_eq!(rig.lane.agent.judge.queue.len(), 1);
        drain_turns(&mut rig).await;
        let inputs = rig.fake.inputs.lock().unwrap();
        assert_eq!(inputs.len(), 2);
        for (user, (text, data)) in inputs.iter().zip([("first", "AQ=="), ("second", "Ag==")]) {
            assert_eq!(user.prompt, text);
            assert_eq!(user.effort.as_deref(), Some("medium"));
            assert_eq!(user.attachments.len(), 1);
            assert_eq!(user.attachments[0].mime_type, "image/png");
            assert_eq!(user.attachments[0].data_base64.as_deref(), Some(data));
        }
    }

    #[tokio::test]
    async fn abort_before_dispatch_restores_queue_without_sending_a_prompt() {
        let mut rig = judge_rig(Answer::Never, true);
        immediate(
            &mut rig.lane,
            json!({"type":"prompt","message":"first task"}),
        );
        immediate(
            &mut rig.lane,
            json!({"type":"prompt","message":"second task"}),
        );
        let ack = immediate(&mut rig.lane, json!({"type":"abort_and_restore_queue"}));
        assert_eq!(ack["data"]["followUp"], json!([{"text":"second task"}]));
        drain_turns(&mut rig).await;
        while let Ok(msg) = rig.rx.try_recv() {
            rig.lane.handle(msg);
        }
        assert!(rig.fake.prompts.lock().unwrap().is_empty());
        assert_eq!(rig.lane.agent.thinking_level, None);
    }

    #[tokio::test(start_paused = true)]
    async fn auto_uses_no_helper_tokens_or_timer_and_reclassifies_retries() {
        let mut rig = judge_rig(Answer::Level, true);
        for (surface, text, expected) in [
            ("composer", "안녕", "low"),
            ("retry", "debug the deadlock", "high"),
            ("restore", "chillax", "low"),
            ("continuation", "Please ULTRATHINK!", "high"),
        ] {
            let start = tokio::time::Instant::now();
            immediate(
                &mut rig.lane,
                json!({"type":"prompt", "message":text, "turnId":"same", "origin":{"surface":surface}}),
            );
            drain_turns(&mut rig).await;
            assert_eq!(start.elapsed(), Duration::ZERO);
            assert_eq!(rig.lane.agent.thinking_level.as_deref(), Some(expected));
        }
        assert_eq!(rig.fake.prompts.lock().unwrap().len(), 4);
        assert_eq!(rig.fake.started(), 1);
    }

    #[tokio::test]
    async fn a_manual_selection_before_dispatch_wins_over_auto() {
        let mut rig = judge_rig(Answer::Level, true);
        immediate(&mut rig.lane, json!({"type":"prompt","message":"hi"}));
        immediate(
            &mut rig.lane,
            json!({"type":"set_thinking_level","level":"high"}),
        );
        drain_turns(&mut rig).await;
        assert_eq!(rig.lane.agent.thinking_configured.as_deref(), Some("high"));
        assert_eq!(
            rig.fake.inputs.lock().unwrap()[0].effort.as_deref(),
            Some("high")
        );
    }

    fn finished() -> AgentEvent {
        AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        }
    }

    fn started() -> AgentEvent {
        AgentEvent::TurnStarted {
            turn_id: None,
            model: None,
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

    /// Hands the lane the next suggestion answer (other messages, such as a tab's own backend start, are skipped).
    async fn deliver(rig: &mut Rig) {
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(5), rig.rx.recv())
                .await
                .expect("the request ends")
                .expect("inbox open");
            if let Msg::AgentSuggestDone(done) = msg {
                rig.lane.on_suggest_done(*done);
                return;
            }
        }
    }

    /// Waits until the fake was sent the request's turn: its one-off session has started.
    async fn until_sent(fake: &Fake) {
        tokio::time::timeout(Duration::from_secs(5), fake.sent.notified())
            .await
            .expect("the request's turn is sent");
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
        // One-off, read-only, without tools, kept nowhere, in a folder of its own, and stopped.
        let specs = rig.fake.specs.lock().unwrap().clone();
        assert_eq!(specs.len(), 1);
        assert!(specs[0].ephemeral);
        assert!(specs[0].disable_tools);
        assert_eq!(specs[0].approval_mode, crate::agent::ApprovalMode::ReadOnly);
        assert!(specs[0].resume.is_none() && specs[0].initial_history.is_empty());
        assert_ne!(specs[0].cwd, std::path::PathBuf::from("/repo"));
        assert_eq!(rig.fake.stops(), 1);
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
    async fn rewrite_prompt_uses_a_throwaway_helper_and_cancels_by_request_id() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::Codex),
            Answer::Never,
        );
        let (tx, rx) = tokio::sync::oneshot::channel();
        rig.lane.rewrite_prompt(11, &json!({"type":"rewrite_prompt","requestId":"current","system":"Edit","draft":"fix this"}),tx);
        until_sent(&rig.fake).await;
        {
            let specs = rig.fake.specs.lock().unwrap();
            assert!(specs[0].ephemeral && specs[0].disable_tools);
            assert_eq!(
                rig.fake.prompts.lock().unwrap()[0],
                "Edit\n{\"draft\":\"fix this\"}"
            );
        }
        for id in ["old", "current"] {
            let (tx, cancel) = tokio::sync::oneshot::channel();
            rig.lane.rewrite_prompt(
                12,
                &json!({"type":"cancel_prompt_rewrite","requestId":id}),
                tx,
            );
            cancel.await.unwrap().unwrap();
            assert_eq!(rig.lane.rewrite.is_some(), id == "old");
        }
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(5), rig.rx.recv())
                .await
                .unwrap()
                .unwrap();
            if let Msg::AgentCommandDone {
                seq: 11,
                ref result,
                ..
            } = msg
            {
                assert!(result.as_ref().unwrap()["data"].is_null());
                rig.lane.handle(msg);
                break;
            }
        }
        rx.await.unwrap().unwrap();
        assert_eq!(rig.fake.stops(), 1);
    }

    #[tokio::test]
    async fn a_cancelled_refresh_keeps_the_cached_choice_and_automatic_reads_cost_nothing() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::Codex),
            Answer::Lines,
        );
        rig.lane.suggest_on_event(&finished());
        deliver(&mut rig).await;
        let last = rig.lane.suggest.last.clone().unwrap();
        let refresh = r#"{"type":"refresh_next_prompt","reason":"refresh"}"#;
        command(&mut rig.lane, refresh);
        command(&mut rig.lane, refresh);
        assert_eq!(rig.lane.suggest.requests, 2, "shared in-flight refresh");
        command(
            &mut rig.lane,
            r#"{"type":"set_next_prompt_draft","empty":false}"#,
        );
        deliver(&mut rig).await;
        command(
            &mut rig.lane,
            r#"{"type":"set_next_prompt_draft","empty":true}"#,
        );
        command(
            &mut rig.lane,
            r#"{"type":"refresh_next_prompt","reason":"switch"}"#,
        );
        assert_eq!(rig.lane.suggest.requests, 2);
        assert_eq!(rig.lane.suggest.last.as_ref(), Some(&last));

        rig.lane.suggest_on_event(&started());
        rig.lane.suggest_on_event(&AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Interrupted,
            resume_handle: None,
        });
        command(&mut rig.lane, refresh);
        assert_eq!(rig.lane.suggest.requests, 2);
        assert!(rig.lane.suggest.last.is_none());
    }

    #[tokio::test]
    async fn work_that_changed_while_asking_replaces_the_stale_request_once() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::Codex),
            Answer::Lines,
        );
        rig.lane.suggest_on_event(&finished());
        until_sent(&rig.fake).await;
        let current = r#"{"type":"set_next_prompt_children","children":[{"title":"Review"}]}"#;
        command(
            &mut rig.lane,
            r#"{"type":"set_next_prompt_children","children":[{"title":"Build"}]}"#,
        );
        command(&mut rig.lane, current);
        deliver(&mut rig).await;
        assert!(suggest_frames(&mut rig.frames).is_empty());
        assert!(rig.lane.suggest.last.is_none());
        command(&mut rig.lane, current);
        deliver(&mut rig).await;
        assert_eq!(rig.lane.suggest.requests, 2);
        assert!(rig.fake.prompts.lock().unwrap()[1].contains("sessions-working-now: Review"));
        assert_eq!(suggest_frames(&mut rig.frames).len(), 1);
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
        let spec = rig.fake.specs.lock().unwrap()[0].clone();
        assert!(spec.ephemeral && spec.disable_tools);
    }

    #[tokio::test]
    async fn quiet_wakes_never_request_or_restore_a_follow_up() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            Answer::Lines,
        );
        for answer in [
            json!("NO_REPLY"),
            json!([{"type":"text","text":"**NO_"}, {"type":"text","text":"REPLY**"}]),
            json!([{"type":"text","text":"NO_REPLY 折\n\n"}, {"type":"text","text":"折\n\n折"}]),
            json!([]),
        ] {
            rig.lane.suggest_on_event(&started());
            rig.lane.agent.transcript.clear_conversation();
            rig.lane.agent.transcript.hydrate_history(
                "tab-suggest",
                vec![
                    json!({"role":"user","content":"로그인 고쳐줘"}),
                    json!({"role":"assistant","content":"고쳤습니다."}),
                    json!({"role":"custom","customType":"momo.mail",
                        "content":"<momo-mail>done</momo-mail>\nOne of your routines started this turn: act on it now."}),
                    json!({"role":"assistant","content":answer,"stopReason":"stop"}),
                ],
            );
            rig.lane.suggest_on_event(&finished());
            rig.lane.suggest_ask("refresh", true);
            assert_eq!(rig.lane.suggest.requests, 0, "{answer}");
            assert!(rig.lane.suggest.last.is_none());
            assert!(suggest_frames(&mut rig.frames).is_empty());
        }
    }

    #[tokio::test]
    async fn only_a_turn_that_completed_suggests() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::Codex),
            Answer::Lines,
        );
        for reason in [
            TurnFinishReason::Interrupted,
            TurnFinishReason::Error,
            TurnFinishReason::Unknown,
        ] {
            rig.lane.suggest_on_event(&AgentEvent::TurnFinished {
                turn_id: None,
                reason,
                resume_handle: None,
            });
        }
        assert!(rig.lane.suggest.running.is_none());
        assert_eq!(rig.fake.started(), 0);
    }

    /// Cancelled before its task ran: the request never starts a session, so nothing is stopped.
    #[tokio::test]
    async fn a_request_cancelled_before_it_starts_starts_nothing() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Never,
        );
        rig.lane.suggest_on_event(&finished());
        assert!(rig.lane.suggest.running.is_some());
        // Synchronously, before the request's task had a chance to run.
        rig.lane.suggest_on_event(&started());
        assert!(rig.lane.suggest.running.is_none());
        deliver(&mut rig).await;
        assert!(
            suggest_frames(&mut rig.frames)
                .iter()
                .all(|f| f["status"] != "ready")
        );
        assert_eq!(rig.fake.started(), 0, "no session was started");
        assert_eq!(rig.fake.stops(), 0, "nothing to stop");
    }

    /// Cancelled once its session runs: the session is stopped and the answer dropped.
    #[tokio::test]
    async fn a_new_turn_or_a_keystroke_cancels_a_running_request_and_stops_its_session() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Never,
        );
        rig.lane.suggest_on_event(&finished());
        until_sent(&rig.fake).await;
        rig.lane.suggest_on_event(&started());
        assert!(rig.lane.suggest.running.is_none());
        deliver(&mut rig).await;
        assert!(
            suggest_frames(&mut rig.frames)
                .iter()
                .all(|f| f["status"] != "ready")
        );
        assert_eq!(rig.fake.stops(), 1, "the one-off session is stopped");

        // A keystroke: the draft command stops the next request too; an emptied draft asks again.
        rig.lane.suggest_on_event(&finished());
        until_sent(&rig.fake).await;
        command(
            &mut rig.lane,
            r#"{"type":"set_next_prompt_draft","empty":false}"#,
        );
        assert!(rig.lane.suggest.running.is_none());
        deliver(&mut rig).await;
        assert_eq!(rig.fake.stops(), 2);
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
        until_sent(&rig.fake).await;
        rig.lane.dispose(Duration::from_millis(1));
        assert!(rig.lane.suggest.running.is_none());
        deliver(&mut rig).await;
        assert_eq!(rig.fake.stops(), 1);
    }

    #[tokio::test]
    async fn room_posts_use_one_tool_free_helper_request() {
        use crate::agentctl::journal::rooms::{RoomMessage, RoomRecord};
        let rig = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        let mut room = RoomRecord::default();
        for (author, text) in [
            ("owner", "로그인 고쳐줘"),
            ("a", "로그인을 수정했습니다."),
            ("b", "로그인 검증 순서를 고쳤습니다."),
        ] {
            room.post(RoomMessage {
                author: author.into(),
                text: text.into(),
                ..Default::default()
            });
        }
        let (_stop, cancel) = tokio::sync::watch::channel(false);
        let candidates =
            single_shot::suggest_posts(rig.lane.prompt_helper().unwrap(), &room, cancel)
                .await
                .unwrap();
        assert_eq!(candidates, ["테스트 돌려줘", "PR 열어줘", "로그 보여줘"]);
        assert_eq!(rig.fake.started(), 1);
        assert_eq!(rig.fake.stops(), 1);
        assert!(rig.fake.specs.lock().unwrap()[0].disable_tools);
    }

    #[tokio::test]
    async fn joining_a_group_cancels_the_request_and_ignores_a_late_result() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::Codex),
            Answer::Never,
        );
        rig.lane.suggest_on_event(&finished());
        until_sent(&rig.fake).await;
        command(
            &mut rig.lane,
            r#"{"type":"next_prompt_set","suggestions":false,"inline":true}"#,
        );
        deliver(&mut rig).await;
        assert_eq!(rig.fake.stops(), 1);
        assert!(
            suggest_frames(&mut rig.frames)
                .iter()
                .all(|f| f["status"] != "ready")
        );
        rig.lane.suggest_on_event(&finished());
        assert!(rig.lane.suggest.running.is_none());
        assert_eq!(rig.fake.started(), 1);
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
        // A replacement lane for a group member stays disabled across tab changes.
        command(
            &mut rig.lane,
            r#"{"type":"next_prompt_shown","shown":false}"#,
        );
        command(
            &mut rig.lane,
            r#"{"type":"next_prompt_shown","shown":true}"#,
        );
        command(
            &mut rig.lane,
            r#"{"type":"refresh_next_prompt","reason":"refresh"}"#,
        );
        assert!(rig.lane.suggest.running.is_none());
        assert_eq!(rig.fake.started(), 0);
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

    /// Off and back on in the same conversation: the moment already suggested is asked again, as the bridge does.
    #[tokio::test]
    async fn the_switch_back_on_asks_again_for_a_moment_already_suggested() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        rig.lane.suggest_on_event(&finished());
        deliver(&mut rig).await;
        assert_eq!(rig.fake.started(), 1);
        command(
            &mut rig.lane,
            r#"{"type":"next_prompt_set","suggestions":false,"inline":true}"#,
        );
        assert!(
            command(&mut rig.lane, r#"{"type":"get_next_prompt"}"#)["data"]
                .get("last")
                .is_none()
        );
        command(
            &mut rig.lane,
            r#"{"type":"next_prompt_set","suggestions":true,"inline":true}"#,
        );
        assert!(rig.lane.suggest.running.is_some(), "asked at once");
        deliver(&mut rig).await;
        assert_eq!(rig.fake.started(), 2);
        let ready = suggest_frames(&mut rig.frames)
            .into_iter()
            .rfind(|f| f["status"] == "ready")
            .unwrap();
        assert_eq!(ready["trigger"], "refresh");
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
        assert_eq!(rig.fake.stops(), 1);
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

    /// ⌘N: the next conversation's suggestion reads that conversation only, never a reply of the one before.
    #[tokio::test]
    async fn a_new_session_leaves_nothing_of_the_old_conversation_in_the_next_request() {
        let mut rig = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        rig.lane.agent.transcript.clear_conversation();
        rig.lane.agent.transcript.hydrate_history(
            "tab-suggest",
            vec![
                json!({ "role": "user", "content": "CSV 내보내기 만들어줘" }),
                json!({ "role": "assistant", "content": [{ "type": "text", "text": "CSV 내보내기 버튼을 추가했습니다." }] }),
            ],
        );
        rig.lane.suggest_on_event(&finished());
        deliver(&mut rig).await;
        assert!(rig.lane.suggest.last.is_some());

        let (reply, answered) = oneshot::channel();
        let raw = RawValue::from_string(r#"{"type":"new_session","id":"n1"}"#.into()).unwrap();
        rig.lane.stock(10, &raw, None, reply);
        answered.await.unwrap().unwrap();
        assert!(rig.lane.suggest.last.is_none(), "the old suggestion went");
        assert_eq!(rig.lane.suggest.moment, 0);
        assert!(
            rig.lane
                .agent
                .transcript
                .extract_history_messages()
                .is_empty(),
            "no message of the old conversation stays"
        );
        assert!(
            rig.lane
                .agent
                .build_spec("tab-suggest", "/repo")
                .initial_history
                .is_empty(),
            "nothing of it is handed to the next start"
        );

        // The new conversation's first turn (its transcript fills only because the old one was emptied).
        rig.lane.agent.transcript.hydrate_history(
            "tab-suggest",
            vec![
                json!({ "role": "user", "content": "로그인 오류 봐줘" }),
                json!({ "role": "assistant", "content": [{ "type": "text", "text": "로그인 오류는 토큰 만료 때문이었습니다." }] }),
            ],
        );
        rig.lane.suggest_on_event(&finished());
        deliver(&mut rig).await;
        let prompts = rig.fake.prompts.lock().unwrap().clone();
        let last = prompts.last().unwrap();
        assert!(last.contains("로그인 오류"), "{last}");
        assert!(!last.contains("CSV"), "the old conversation leaked: {last}");
    }

    /// A relaunch: the lane that opens on the session answers its kept suggestion at once and asks nothing for it;
    /// a turn starting lets it go.
    #[tokio::test]
    async fn the_last_suggestion_outlives_a_relaunch_until_a_turn_starts() {
        let kept = tempfile::tempdir().unwrap();
        let file = kept.path().join("next-prompt-kept.json");
        let mut first = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        first.lane.suggest_file = Some(file.clone());
        first.lane.suggest_on_event(&finished());
        deliver(&mut first).await;
        let made = first.lane.suggest.last.clone().unwrap();

        let mut reopened = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        reopened.lane.suggest_file = Some(file.clone());
        reopened.lane.suggest_restore();
        let state = command(&mut reopened.lane, r#"{"type":"get_next_prompt"}"#);
        assert_eq!(state["data"]["last"], made);
        command(
            &mut reopened.lane,
            r#"{"type":"next_prompt_shown","shown":true}"#,
        );
        reopened.lane.suggest_ask("shown", false);
        assert!(
            reopened.lane.suggest.running.is_none(),
            "the kept moment is not asked again"
        );

        reopened.lane.suggest_on_event(&started());
        let mut again = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        again.lane.suggest_file = Some(file);
        again.lane.suggest_restore();
        assert!(again.lane.suggest.last.is_none(), "a turn made it stale");
    }

    /// Writes one account and the fast helper role on it into an accounts folder.
    fn fast_helper_on(dir: &Path, account: Value, model: &str, effort: Option<&str>) {
        fast_helper_via(dir, account, None, model, effort);
    }

    /// [`fast_helper_on`] with the picker's `subProvider` saved beside the model.
    fn fast_helper_via(
        dir: &Path,
        account: Value,
        sub_provider: Option<&str>,
        model: &str,
        effort: Option<&str>,
    ) {
        std::fs::create_dir_all(dir.join("accounts/omp/fixture")).unwrap();
        let reg = crate::accounts::AccountRegistry::new(dir);
        std::fs::write(
            reg.accounts_file(),
            json!({ "version": 2, "revision": 0, "accounts": [account] }).to_string(),
        )
        .unwrap();
        let saved = reg.orchestration_update(crate::accounts::OrchestrationConfig {
            fast_helper: Some(crate::accounts::AccountModelRef {
                account_id: "omp-fast".into(),
                model_id: model.into(),
                sub_provider: sub_provider.map(str::to_owned),
                speed: Default::default(),
                effort: effort.map(str::to_owned),
            }),
            ..crate::accounts::OrchestrationConfig::default()
        });
        assert!(saved.ok, "{:?}", saved.error);
    }

    fn omp_account(state: &str) -> Value {
        json!({
            "id": "omp-fast", "kind": "omp", "backend": {"kind": "omp"}, "label": "OMP",
            "enabled": true, "identity": {},
            "storageSpec": {"kind": "omp_profile", "isolated": true, "relative_dir": "omp/fixture"},
            "cachedModels": [{"id": "anthropic/claude-haiku-4-5", "name": "Haiku", "provider": "anthropic",
                "reasoning": true, "reasoningEfforts": ["low", "high"]}],
            "status": {"state": state}, "createdAtMs": 1, "updatedAtMs": 1
        })
    }

    #[tokio::test]
    async fn configured_fast_helper_takes_precedence_and_never_classifies_itself() {
        let rig = rig_with(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Never,
            |dir| {
                fast_helper_on(
                    dir,
                    omp_account("ready"),
                    "anthropic/claude-haiku-4-5",
                    Some("auto"),
                );
            },
        );
        let agent = &rig.lane.agent;
        let helper = single_shot::helper(
            &agent.effective_registry(),
            &agent.accounts(),
            Own {
                backend: agent.backend,
                model: agent.model.clone(),
                account_id: None,
                sub_provider: None,
                isolated_env: Default::default(),
                direct_api: None,
            },
            std::env::temp_dir(),
        )
        .unwrap();
        assert_eq!(helper.spec.backend, Some(BackendId::Omp));
        assert_eq!(helper.spec.effort.as_deref(), Some("low"));
    }

    /// A fast helper role on an OMP account runs the request on that account's omp (with its effort), never on the
    /// tab's own account.
    #[tokio::test]
    async fn an_omp_fast_helper_runs_the_request() {
        let mut rig = rig_with(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
            |dir| {
                fast_helper_on(
                    dir,
                    omp_account("ready"),
                    "anthropic/claude-haiku-4-5",
                    Some("low"),
                )
            },
        );
        rig.lane.suggest_on_event(&finished());
        deliver(&mut rig).await;
        assert_eq!(rig.fake.started(), 0, "the tab's own account is not billed");
        let spec = rig.omp.specs.lock().unwrap()[0].clone();
        assert_eq!(spec.backend, Some(BackendId::Omp));
        assert_eq!(spec.account_id.as_deref(), Some("omp-fast"));
        assert_eq!(spec.model.as_deref(), Some("anthropic/claude-haiku-4-5"));
        assert_eq!(spec.effort.as_deref(), Some("low"));
        assert!(spec.ephemeral && spec.disable_tools);
        assert!(spec.isolated_env.contains_key("OMP_AGENT_DIR"));
        let ready = suggest_frames(&mut rig.frames)
            .into_iter()
            .find(|f| f["status"] == "ready")
            .unwrap();
        assert_eq!(
            ready["used"],
            json!({ "model": "anthropic/claude-haiku-4-5", "role": "fastHelper" })
        );
    }

    /// The picker saves an OMP model as `subProvider` + an id that may hold a `/` of its own: stock omp gets both,
    /// `<subProvider>/<id>`, as an OMP tab does, never the id alone (another provider's model) or the provider twice.
    #[tokio::test]
    async fn an_omp_fast_helper_names_the_sub_provider_the_picker_saved() {
        for (model, expected) in [
            (
                "anthropic/claude-sonnet-4-6",
                "openrouter/anthropic/claude-sonnet-4-6",
            ),
            (
                "openrouter/anthropic/claude-sonnet-4-6",
                "openrouter/anthropic/claude-sonnet-4-6",
            ),
        ] {
            let mut rig = rig_with(
                BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
                Answer::Lines,
                |dir| fast_helper_via(dir, omp_account("ready"), Some("openrouter"), model, None),
            );
            rig.lane.suggest_on_event(&finished());
            deliver(&mut rig).await;
            let spec = rig.omp.specs.lock().unwrap()[0].clone();
            assert_eq!(spec.model.as_deref(), Some(expected));
            assert_eq!(spec.sub_provider.as_deref(), Some("openrouter"));
        }
    }

    /// Two tabs whose requests start in the same millisecond each get a session of their own: an adapter files a
    /// session's stdin and stop handle by its id, so a shared one would stop or feed the other tab's.
    #[tokio::test]
    async fn requests_of_two_tabs_at_once_have_their_own_sessions() {
        let mut first = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Never,
        );
        let mut second = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Never,
        );
        // One adapter for both lanes, as the core shares one per backend.
        second.lane.agent.registry = first.lane.agent.registry.clone();
        first.lane.suggest_on_event(&finished());
        second.lane.suggest_on_event(&finished());
        tokio::time::timeout(Duration::from_secs(5), async {
            while first.fake.prompts.lock().unwrap().len() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("both requests' turns are sent");
        let ids: Vec<String> = first
            .fake
            .specs
            .lock()
            .unwrap()
            .iter()
            .map(|spec| spec.session_id.clone())
            .collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
        // Each tab's cancel stops its own session.
        first.lane.suggest_on_event(&started());
        deliver(&mut first).await;
        assert_eq!(*first.fake.stopped.lock().unwrap(), [ids[0].clone()]);
        second.lane.suggest_on_event(&started());
        deliver(&mut second).await;
        assert_eq!(*first.fake.stopped.lock().unwrap(), ids);
    }

    /// With suggestions switched off a lane opening on the session shows nothing kept from before.
    #[tokio::test]
    async fn a_lane_opened_with_suggestions_off_restores_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("next-prompt-kept.json");
        let mut first = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        first.lane.suggest_file = Some(file.clone());
        first.lane.suggest_on_event(&finished());
        deliver(&mut first).await;

        let mut off = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        off.lane.suggest_file = Some(file.clone());
        off.lane.suggest.enabled = false;
        off.lane.suggest_restore();
        assert!(off.lane.suggest.last.is_none());
        let state = command(&mut off.lane, r#"{"type":"get_next_prompt"}"#);
        assert!(state["data"].get("last").is_none());

        // Switched back on, the next lane still finds it: off only hides it.
        let mut on = rig(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
        );
        on.lane.suggest_file = Some(file);
        on.lane.suggest_restore();
        assert!(on.lane.suggest.last.is_some());
    }

    /// A fast helper that is set but cannot run (its account signed out, removed or off) is a quiet `unavailable`
    /// naming why, and never falls back to the tab's own account; only an unset role uses the tab's.
    #[tokio::test]
    async fn an_unavailable_fast_helper_is_reported_never_replaced_by_the_tabs_account() {
        let mut rig = rig_with(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
            |dir| {
                fast_helper_on(
                    dir,
                    omp_account("needs_auth"),
                    "anthropic/claude-haiku-4-5",
                    None,
                )
            },
        );
        rig.lane.suggest_on_event(&finished());
        let frame = suggest_frames(&mut rig.frames).pop().unwrap();
        assert_eq!(frame["status"], "unavailable");
        assert_eq!(frame["reason"], "no_credentials");
        assert_eq!(rig.fake.started() + rig.omp.started(), 0);

        let mut off = omp_account("ready");
        off["enabled"] = json!(false);
        let mut rig = rig_with(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            Answer::Lines,
            |dir| fast_helper_on(dir, off, "anthropic/claude-haiku-4-5", None),
        );
        rig.lane.suggest_on_event(&finished());
        let frame = suggest_frames(&mut rig.frames).pop().unwrap();
        assert_eq!(frame["reason"], "no_model");
        assert_eq!(rig.fake.started() + rig.omp.started(), 0);
    }

    // ---- `agent_control_aside` on a backend other than omp (#115) ---------------------------------------------------
    // These ride this module's fake backend: a turn it is sent stays running until the test ends it.

    const ASIDE_BACKENDS: [BackendId; 4] = [
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        BackendId::ProviderCli(ProviderCliKind::Codex),
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::DirectApi(DirectApiProvider::Anthropic),
    ];

    /// A lane on `backend` signed in to a registered account, whose fake backend holds every turn until the test ends it.
    fn aside_rig(backend: BackendId) -> Rig {
        let mut rig = rig_with(backend, Answer::Never, |dir| {
            let reg = crate::accounts::AccountRegistry::new(dir);
            std::fs::create_dir_all(dir.join("accounts/fixture")).unwrap();
            std::fs::write(reg.accounts_file(), json!({"version":2,"revision":0,"accounts":[{
                "id":"acct","kind":"provider_cli","backend":{"kind":"provider_cli","provider":"codex"},"label":"Fixture","enabled":true,
                "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":"fixture","env_var":"CODEX_HOME","secret_ref":"fixture"},
                "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1}]}).to_string()).unwrap();
        });
        rig.lane.agent.account_id = Some("acct".into());
        rig.lane.suggest.enabled = false;
        rig
    }

    fn aside(text: &str) -> Value {
        json!({ "type": "agent_control_aside", "message": text })
    }

    fn send(
        rig: &mut Rig,
        seq: u64,
        request: Value,
    ) -> crate::sidecar::agent_lane::DispatchOutcome {
        let lane = &mut rig.lane;
        lane.agent
            .dispatch_request(
                &request,
                &lane.tab,
                &lane.cwd,
                seq,
                lane.generation,
                0,
                lane.inbox.clone(),
                &mut None,
                true,
            )
            .expect("accepted")
    }

    /// Runs the lane's inbox until `done` holds.
    async fn pump_until(rig: &mut Rig, done: impl Fn(&Rig) -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !done(rig) {
                let msg = rig.rx.recv().await.expect("inbox open");
                rig.lane.handle(msg);
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "the lane gets there: sent {} in flight {} streaming {} asides {} queue {} active {}",
                sent(rig),
                rig.lane.agent.active_turn_in_flight(),
                rig.lane.agent.is_streaming(),
                rig.lane.agent.asides.len(),
                rig.lane.agent.judge.queue.len(),
                rig.lane.agent.active.is_some(),
            )
        });
    }

    /// The conversation's turns the backend was sent (not the one-off title request, which carries no turn).
    fn turns(rig: &Rig) -> Vec<TurnInput> {
        rig.fake
            .inputs
            .lock()
            .unwrap()
            .iter()
            .filter(|input| input.turn_id.is_some())
            .cloned()
            .collect()
    }

    fn sent(rig: &Rig) -> usize {
        turns(rig).len()
    }

    /// The backend ends its running turn (its event, as the lane's event pump hands it over).
    async fn end_turn(rig: &mut Rig) {
        rig.lane
            .inbox
            .send(Msg::AgentEvent {
                generation: rig.lane.generation,
                turn_gen: Some(rig.lane.agent.current_turn_gen()),
                event: Box::new(AgentEvent::TurnFinished {
                    turn_id: None,
                    reason: TurnFinishReason::Completed,
                    resume_handle: None,
                }),
            })
            .unwrap();
    }

    #[tokio::test]
    async fn an_aside_to_an_idle_session_starts_its_turn_at_once_on_every_other_backend() {
        for backend in ASIDE_BACKENDS {
            let mut rig = aside_rig(backend);
            let message = "<momo-agent-message from=\"hub\">look at #115</momo-agent-message>";
            let outcome = send(&mut rig, 1, aside(message));
            assert!(
                matches!(
                    outcome,
                    crate::sidecar::agent_lane::DispatchOutcome::Deferred
                ),
                "{backend}: an idle session runs it as its turn"
            );
            pump_until(&mut rig, |rig| sent(rig) == 1).await;
            assert_eq!(turns(&rig)[0].prompt, message, "{backend}");
            assert!(rig.lane.agent.active_turn_in_flight(), "{backend}");
            assert!(rig.lane.agent.asides.is_empty(), "{backend}");
            // The same message again (a resend whose first answer was lost) runs nothing.
            let crate::sidecar::agent_lane::DispatchOutcome::Immediate(again) =
                send(&mut rig, 2, aside(message))
            else {
                panic!("{backend}: a resend is answered at once");
            };
            assert_eq!(again["success"], true);
            assert_eq!(again["data"]["duplicate"], true, "{backend}");
            assert!(rig.lane.agent.asides.is_empty(), "{backend}");
        }
    }

    #[tokio::test]
    async fn paired_delivery_reaches_a_bot_during_a_long_turn() {
        let mut rig = aside_rig(BackendId::ProviderCli(ProviderCliKind::Codex));
        send(&mut rig, 1, json!({"type":"prompt","message":"long task"}));
        pump_until(&mut rig, |r| {
            sent(r) == 1 && r.lane.agent.active_turn_in_flight() && r.lane.agent.active.is_some()
        })
        .await;
        let generation = rig.lane.agent.current_turn_gen();
        send(
            &mut rig,
            2,
            json!({"type":"agent_control_bot","context":{
                "bot":{"id":"ada","name":"Ada","folder":"/ada"}
            }}),
        );
        let body = crate::agentctl::service::wrap::wrap_agent_message(
            "please reply\n[momo request m-123]",
            "sender",
            None,
        );
        let outcome = send(&mut rig, 3, aside(&body));
        assert!(matches!(
            outcome,
            crate::sidecar::agent_lane::DispatchOutcome::Deferred
        ));
        pump_until(&mut rig, |r| {
            r.fake
                .inputs
                .lock()
                .unwrap()
                .iter()
                .any(|i| i.prompt == body && i.turn_gen == Some(generation))
        })
        .await;
        assert!(rig.lane.agent.asides.is_empty());
    }

    #[tokio::test]
    async fn asides_deliver_a_worker_dispatch_inside_the_live_turn_only_on_acceptance() {
        use crate::agentctl::service::wrap::wrap_agent_message;
        let body = wrap_agent_message("answer now\n[momo dispatch d2: report]", "opener", None);
        for backend in [ProviderCliKind::Codex, ProviderCliKind::ClaudeCode] {
            let mut rig = aside_rig(BackendId::ProviderCli(backend));
            rig.lane.agent.mark_worker(&rig.lane.cwd);
            send(&mut rig, 1, json!({"type":"prompt","message":"long task"}));
            pump_until(&mut rig, |r| {
                sent(r) == 1
                    && r.lane.agent.active_turn_in_flight()
                    && r.lane.agent.active.is_some()
            })
            .await;
            let generation = rig.lane.agent.current_turn_gen();
            let outcome = send(&mut rig, 2, aside(&body));
            assert!(matches!(
                outcome,
                crate::sidecar::agent_lane::DispatchOutcome::Deferred
            ));
            let received = |r: &Rig| {
                r.lane
                    .agent
                    .transcript
                    .transcript_page(&json!({}))
                    .unwrap()
                    .to_string()
                    .contains("answer now")
            };
            assert!(!received(&rig), "an unconfirmed steer is not a receipt");
            if backend == ProviderCliKind::Codex {
                pump_until(&mut rig, received).await;
                assert!(rig.lane.agent.asides.is_empty());
                assert_eq!(rig.lane.agent.current_turn_gen(), generation);
                let receipt = crate::agent::journal::dispatch_turn_id(&body);
                assert!(rig.fake.inputs.lock().unwrap().iter().any(|input| {
                    input.prompt == body
                        && input.turn_gen == Some(generation)
                        && input.turn_id.is_none()
                        && input.steer_dispatch.as_ref() == Some(&receipt)
                }));
                let crate::sidecar::agent_lane::DispatchOutcome::Immediate(ack) =
                    send(&mut rig, 3, aside(&body))
                else {
                    panic!("repeat")
                };
                assert_eq!(ack["data"]["duplicate"], true);
            } else {
                // The transport declined the steer. The private queue owns
                // exactly one copy until this turn has really finished.
                pump_until(&mut rig, |r| r.lane.agent.asides.len() == 1).await;
                assert!(!received(&rig));
                assert!(rig.lane.agent.judge.queue.is_empty());
                end_turn(&mut rig).await;
                pump_until(&mut rig, |r| sent(r) == 2).await;
                assert_eq!(turns(&rig)[1].prompt, body);
            }
        }
    }

    #[tokio::test]
    async fn asides_to_a_working_session_wait_for_its_turn_and_then_run_together_once() {
        for backend in ASIDE_BACKENDS {
            let mut rig = aside_rig(backend);
            send(
                &mut rig,
                1,
                json!({ "type": "prompt", "message": "long task" }),
            );
            pump_until(&mut rig, |rig| {
                sent(rig) == 1
                    && rig.lane.agent.active_turn_in_flight()
                    && rig.lane.agent.active.is_some()
            })
            .await;

            // Two messages and the second one again, while the turn runs: each answered at once, none cuts the turn.
            let picture = json!({ "type": "image", "mimeType": "image/png", "data": "AQ==" });
            let mut second =
                aside("<momo-agent-message>second [momo request r-2]</momo-agent-message>");
            second["images"] = json!([picture]);
            for (seq, request, queued) in [
                (
                    2,
                    aside("<momo-agent-message>first</momo-agent-message>"),
                    1,
                ),
                (3, second.clone(), 2),
            ] {
                let crate::sidecar::agent_lane::DispatchOutcome::Immediate(ack) =
                    send(&mut rig, seq, request)
                else {
                    panic!("{backend}: a working session answers an aside at once");
                };
                assert_eq!(ack["success"], true, "{backend}");
                assert_eq!(ack["command"], "agent_control_aside");
                assert_eq!(ack["data"]["queued"], queued, "{backend}");
                assert!(
                    ack["data"].get("idle").is_none(),
                    "{backend}: never sent again as a prompt"
                );
            }
            let crate::sidecar::agent_lane::DispatchOutcome::Immediate(dup) =
                send(&mut rig, 4, second)
            else {
                panic!("{backend}: a resend is answered at once");
            };
            assert_eq!(dup["data"]["duplicate"], true, "{backend}");
            assert_eq!(rig.lane.agent.asides.len(), 2, "{backend}");
            assert_eq!(sent(&rig), 1, "{backend}: the running turn was not cut");
            assert_eq!(*rig.fake.stops.lock().unwrap(), 0, "{backend}");
            // Not in the person's queue.
            let state = immediate(&mut rig.lane, json!({"type":"get_state"}));
            assert_eq!(state["data"]["queuedMessageCount"], 0, "{backend}");

            assert_eq!(state["data"]["agentMessagesPending"], true, "{backend}");

            // The turn ends: both go in as one next turn, in order, with the picture.
            end_turn(&mut rig).await;
            pump_until(&mut rig, |rig| sent(rig) == 2).await;
            let inputs = turns(&rig);
            assert_eq!(
                inputs[1].prompt,
                "<momo-agent-message>first</momo-agent-message>\n\n<momo-agent-message>second [momo request r-2]</momo-agent-message>",
                "{backend}"
            );
            assert_eq!(inputs[1].attachments.len(), 1, "{backend}");
            assert_eq!(
                inputs[1].attachments[0].data_base64.as_deref(),
                Some("AQ==")
            );
            assert!(rig.lane.agent.asides.is_empty(), "{backend}");
            assert!(rig.lane.agent.active_turn_in_flight(), "{backend}");
        }
    }

    #[tokio::test]
    async fn asides_go_before_the_persons_queue_and_a_stop_drops_them() {
        let mut rig = aside_rig(BackendId::ProviderCli(ProviderCliKind::ClaudeCode));
        send(
            &mut rig,
            1,
            json!({ "type": "prompt", "message": "long task" }),
        );
        pump_until(&mut rig, |rig| {
            sent(rig) == 1
                && rig.lane.agent.active_turn_in_flight()
                && rig.lane.agent.active.is_some()
        })
        .await;
        send(
            &mut rig,
            2,
            json!({ "type": "follow_up", "message": "person's next" }),
        );
        send(&mut rig, 3, aside("from the hub"));
        end_turn(&mut rig).await;
        pump_until(&mut rig, |rig| sent(rig) == 2).await;
        assert_eq!(turns(&rig)[1].prompt, "from the hub");
        assert_eq!(
            rig.lane.agent.judge.queue.len(),
            1,
            "the person's follow-up waits its turn"
        );

        // A Stop: an aside still waiting never starts a turn after it.
        send(&mut rig, 4, aside("late"));
        assert_eq!(rig.lane.agent.asides.len(), 1);
        send(&mut rig, 5, json!({ "type": "abort" }));
        assert!(rig.lane.agent.asides.is_empty());
    }
}
