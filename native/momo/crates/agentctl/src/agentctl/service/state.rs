//! What a session is doing right now and how a line says it (`service.ts`: `#state`, `#stateLine`, `#withPickup`).

use serde_json::{Value, json};

use super::AgentControl;
use super::host::{Deadline, HostState};
use super::js::{one_line, trim};
use super::resolve::{LinkRead, VisibilityFailure};
use super::text::{
    ask_title, current_step, elapsed_text, live_activity, open_in_text, tool_activity_label,
    transcript_ending, transcript_page,
};
use super::types::{
    ControlDevice, ControlTab, SessionStateInfo, StoredWork, TabStatus, running_agent_count,
};
use crate::agent::SpeedMode;
use crate::agentctl::rules::pickup::{PickupFacts, PickupReport, pickup_of};

/// `SessionState`: a session as its omp says it now.
#[derive(Clone, Debug, Default)]
pub struct SessionState {
    pub state: Option<SessionStateInfo>,
    pub last: Option<String>,
    pub step: Option<String>,
    /// Its subagents that run now, from the summary every row reads.
    pub subagents: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkerRead {
    Activity,
    Rate,
}

/// A running worker's live activity snapshot, read once on the host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveWorkerInfo {
    pub tool: Option<String>,
    pub detail: Option<String>,
    /// Current turn phase (`thinking`, `responding`, `tool_running`, `compacting`, `awaiting_approval`, `rate_limited`,
    /// `starting`, `cancelling`) when known from the lane or `get_state`.
    pub phase: Option<String>,
    pub model: Option<String>,
    pub speed: SpeedMode,
    pub progress: Option<String>,
    pub elapsed: Option<u64>,
    /// Before adding the provisional stream estimate. Never sent over the wire.
    pub committed: Option<u64>,
    pub total_tokens: u64,
    pub output_rate: Option<(f64, bool)>,
}

impl LiveWorkerInfo {
    pub fn is_empty(&self) -> bool {
        self.tool.is_none()
            && self.detail.is_none()
            && self.phase.is_none()
            && self.model.is_none()
            && self.speed.is_standard()
            && self.progress.is_none()
            && self.elapsed.is_none()
            && self.total_tokens == 0
            && self.output_rate.is_none()
    }

    pub fn to_worker_json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        if let Some(tool) = &self.tool {
            obj.insert("tool".into(), json!(tool));
        }
        if let Some(detail) = &self.detail {
            obj.insert("detail".into(), json!(detail));
        }
        if let Some(phase) = &self.phase {
            obj.insert("phase".into(), json!(phase));
        }
        if let Some(model) = &self.model {
            obj.insert("model".into(), json!(model));
        }
        if !self.speed.is_standard() {
            obj.insert("speed".into(), json!(self.speed));
        }
        if let Some(progress) = &self.progress {
            obj.insert("progress".into(), json!(progress));
        }
        if let Some(elapsed) = self.elapsed {
            obj.insert("elapsed".into(), json!(elapsed));
        }
        if self.total_tokens > 0 {
            obj.insert("usageTotal".into(), json!(self.total_tokens));
        }
        if let Some((rate, estimated)) = self.output_rate
            && rate.is_finite()
            && rate > 0.0
        {
            obj.insert("tokensPerSecond".into(), json!(rate));
            if estimated {
                obj.insert("estimatedRate".into(), json!(true));
            }
        }
        Value::Object(obj)
    }

    pub fn to_item_json(&self, item: &str, session: Option<&str>, include_extended: bool) -> Value {
        let mut line = self.to_worker_json();
        line["item"] = json!(item);
        if include_extended {
            if let Some(session) = session {
                line["session"] = json!(session);
            }
        } else if let Some(obj) = line.as_object_mut() {
            obj.remove("phase");
            obj.remove("progress");
        }
        line
    }
}

/// One live background task (async bash/tool job, running/event-waiting schedule, or active bot-home shell command)
/// surfaced in `botHome.backgroundTasks` (#159).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackgroundTaskInfo {
    pub id: String,
    pub title: String,
    /// `"terminal"`, `"schedule"`, or `"task"`.
    pub kind: &'static str,
    /// Epoch milliseconds when the task started, if known.
    pub started_at_ms: Option<u64>,
}

impl BackgroundTaskInfo {
    pub fn to_json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), json!(self.id));
        obj.insert("title".into(), json!(self.title));
        obj.insert("kind".into(), json!(self.kind));
        if let Some(started_at_ms) = self.started_at_ms {
            obj.insert("startedAtMs".into(), json!(started_at_ms));
        }
        Value::Object(obj)
    }
}

fn active_turn_phase(raw: &str) -> Option<String> {
    match raw {
        "starting" | "thinking" | "responding" | "tool_running" | "awaiting_approval"
        | "compacting" | "rate_limited" | "cancelling" => Some(raw.to_owned()),
        _ => None,
    }
}

/// A plan's progress (`"done/total"`), counting non-abandoned tasks across every phase; None without a plan.
fn todo_progress(phases: &[super::types::TodoPhase]) -> Option<String> {
    let mut done = 0usize;
    let mut total = 0usize;
    for phase in phases {
        for task in &phase.tasks {
            if task.status == "abandoned" {
                continue;
            }
            total += 1;
            if task.status == "completed" {
                done += 1;
            }
        }
    }
    (total > 0).then(|| format!("{done}/{total}"))
}

impl HostState {
    pub(super) fn down_link(&self, tab: &ControlTab) -> Option<&ControlDevice> {
        self.device(tab.device.as_deref()?)
            .filter(|link| link.state != super::types::DeviceState::Online)
    }
}

impl ControlDevice {
    pub(super) fn down_line(&self) -> String {
        format!(
            "starting: {} is {} (its link is down; this session goes on once it is back)",
            self.name,
            self.state.as_str()
        )
    }
}

impl AgentControl {
    pub(super) async fn state_data(&self, tab: &ControlTab, command: Value) -> Option<Value> {
        let response = self
            .host
            .command(
                &tab.tab_id,
                &command,
                Deadline::Ms(self.tuning.state_timeout_ms),
            )
            .await
            .ok()?;
        response.success.then_some(response.data).flatten()
    }

    async fn brief(&self, tab: &ControlTab) -> Option<SessionStateInfo> {
        self.state_data(tab, json!({ "type": "get_state", "brief": true }))
            .await
            .and_then(|data| serde_json::from_value(data).ok())
    }

    /// Internal worker retirement needs the lane's busy flags even before
    /// the owner's catalog catches up. No reply, task details or tool arguments
    /// are supplied by this fallback. Agent-facing reads always use the check below.
    pub async fn session_state(&self, tab: &ControlTab) -> SessionState {
        match self.checked_session_state(tab, LinkRead::Once).await {
            Ok(state) => state,
            Err(VisibilityFailure::Unconfirmed(_))
                if tab.auto_closable && tab.device.is_some() && tab.status.is_up() =>
            {
                let state = self.brief(tab).await.map(|s| SessionStateInfo {
                    is_streaming: s.is_streaming,
                    is_compacting: s.is_compacting,
                    is_settled: s.is_settled,
                    queued_message_count: s.queued_message_count,
                    agent_messages_pending: s.agent_messages_pending,
                    ..Default::default()
                });
                SessionState {
                    state,
                    ..Default::default()
                }
            }
            Err(_) => SessionState::default(),
        }
    }

    /// The open list and the work board never wait for a link. Check again
    /// after the read in case the host went away while confirming the page.
    pub(super) async fn session_snapshot(&self, tab: &ControlTab) -> Option<SessionState> {
        if self.host.state().down_link(tab).is_some() {
            return None;
        }
        let result = self.checked_session_state(tab, LinkRead::Once).await;
        result
            .ok()
            .filter(|_| self.host.state().down_link(tab).is_none())
    }

    /// An ordinary viewer's last-text response or a local cache does not prove
    /// that the paired owner still permits an agent to see this conversation.
    pub(super) async fn checked_session_state(
        &self,
        tab: &ControlTab,
        mode: LinkRead,
    ) -> Result<SessionState, VisibilityFailure> {
        if tab.hidden {
            return Ok(SessionState::default());
        }
        self.check_owner(tab, mode).await?;
        self.visible_session_state(tab, mode)
            .await
            .map_err(VisibilityFailure::Unconfirmed)
    }

    async fn visible_session_state(
        &self,
        tab: &ControlTab,
        mode: LinkRead,
    ) -> super::fail::R<SessionState> {
        if tab.device.is_some() && tab.status.is_up() {
            // Retain the work/settlement flags. Release them only with the
            // owner's subsequent confirmation of this same session.
            let state = self.brief(tab).await;
            let response = self
                .transcript_command(
                    mode,
                    tab,
                    json!({
                        "type":"get_transcript_page","fromEnd":true,"limit":20
                    }),
                )
                .await?;
            let Some(page) = response
                .success
                .then_some(response.data)
                .flatten()
                .as_ref()
                .and_then(transcript_page)
            else {
                return super::fail::fail("The host could not confirm this session's transcript.");
            };
            return Ok(SessionState {
                state,
                last: transcript_ending(&page.messages).last,
                step: current_step(&page.messages),
                subagents: running_agent_count(self.host.state().summary_of(tab)),
            });
        }
        let run_reply = || {
            tab.last_run
                .as_ref()
                .and_then(|run| run.reply.as_deref())
                .map(trim)
                .filter(|reply| !reply.is_empty())
                .map(str::to_owned)
        };
        if !tab.status.is_up() {
            let last = run_reply();
            if last.is_some() && Self::needs_confirmation(tab) {
                let Some(path) = tab.session_path.as_deref().filter(|path| !path.is_empty()) else {
                    return super::fail::fail(
                        "The owner could not confirm visibility without a saved session.",
                    );
                };
                self.stored_read(mode, &self.tab_row(tab, path)).await?;
            }
            return Ok(SessionState {
                last,
                ..SessionState::default()
            });
        }
        let call = |command| self.state_data(tab, command);
        let (state_info, last, page) = tokio::join!(
            self.brief(tab),
            call(json!({ "type": "get_last_assistant_text" })),
            async {
                if tab.busy {
                    call(json!({ "type": "get_transcript_page", "fromEnd": true, "limit": 8 }))
                        .await
                } else {
                    None
                }
            }
        );
        let page_parsed = page.and_then(|data| transcript_page(&data));
        let step = page_parsed
            .as_ref()
            .and_then(|page| current_step(&page.messages));
        let mut last = last
            .and_then(|data| data.get("text").and_then(Value::as_str).map(str::to_owned))
            .filter(|text| !trim(text).is_empty())
            .or_else(run_reply);
        if last.is_none() {
            let transcript_last = if let Some(parsed) = &page_parsed {
                transcript_ending(&parsed.messages).last
            } else {
                call(json!({ "type": "get_transcript_page", "fromEnd": true, "limit": 20 }))
                    .await
                    .and_then(|data| transcript_page(&data))
                    .and_then(|parsed| transcript_ending(&parsed.messages).last)
            };
            last = transcript_last.filter(|text| !trim(text).is_empty());
        }
        Ok(SessionState {
            state: state_info,
            last,
            step,
            subagents: running_agent_count(self.host.state().summary_of(tab)),
        })
    }

    /// Read the same counter as the live board when a report or closure commits.
    pub(super) async fn final_worker_tokens(&self, tab: &ControlTab) -> u64 {
        self.worker_baseline(tab).await.unwrap_or_default()
    }

    /// An unavailable counter differs from a worker that has spent zero.
    pub(super) async fn worker_baseline(&self, tab: &ControlTab) -> Option<u64> {
        if tab.hidden {
            return None;
        }
        if tab.device.is_none()
            && let Some(lane) = tab.lane_tab.as_deref()
            && let Some(snap) = crate::sidecar::lane_live_snapshot(lane).await
            && snap.complete
        {
            return Some(snap.total_tokens.saturating_sub(snap.cache_read));
        }
        self.worker_tokens(tab).await
    }

    /// Prefer journal-wide usage, including requests before compaction.
    async fn worker_tokens(&self, tab: &ControlTab) -> Option<u64> {
        if tab.hidden || !tab.status.is_up() {
            return None;
        }
        let stats = self
            .state_data(tab, json!({"type":"get_session_stats"}))
            .await?;
        // Prefer one complete counter. A journal spans compactions and may have
        // very different cache totals from the current context.
        let (usage, total) = if let Some(total) = stats["history"]["totalTokens"].as_u64() {
            (&stats["history"], total)
        } else {
            (&stats["tokens"], stats["tokens"]["total"].as_u64()?)
        };
        Some(total.saturating_sub(usage["cacheRead"].as_u64().unwrap_or_default()))
    }

    /// A running worker's live activity on its host (#109, #140): what it does now (active/recent tool + argument
    /// summary, else its live turn phase such as `thinking`/`responding`/`compacting`), the model it runs on, its
    /// plan's progress (`todoPhases`) and how long its turn has run (`elapsed`, ms). Reads directly from the live
    /// `momo-core` lane when present on this host (instant, zero window dependency), and merges/falls back to
    /// `get_state` + `get_transcript_page` for OMP plans, paired-device tabs, and tests.
    pub(super) async fn live_worker_info(
        &self,
        tab: &ControlTab,
        read: WorkerRead,
    ) -> LiveWorkerInfo {
        let mut info = LiveWorkerInfo {
            elapsed: tab
                .busy_since
                .filter(|since| *since > 0.0)
                .map(|since| (self.now() - since).max(0.0).round() as u64),
            ..Default::default()
        };
        if tab.hidden || !tab.status.is_up() {
            return info;
        }
        let lane_snap = if tab.device.is_none()
            && let Some(lane_tab) = tab.lane_tab.as_deref()
        {
            crate::sidecar::lane_live_snapshot(lane_tab).await
        } else {
            None
        };
        if let Some(snap) = &lane_snap {
            info.phase = snap.phase.as_deref().and_then(active_turn_phase);
            info.output_rate = snap.output_rate;
            if read == WorkerRead::Rate {
                // Even an incomplete OMP lane owns the rate. Only its missing phase needs a brief.
                if info.phase.is_some() {
                    return info;
                }
            } else {
                if let Some((name, args)) = &snap.tool {
                    let (tool, detail) = tool_activity_label(name, args, None);
                    info.tool = Some(tool);
                    info.detail = detail;
                }
                info.model = snap.model.clone();
                info.speed = snap.speed;
                let committed = snap.total_tokens.saturating_sub(snap.cache_read);
                info.committed = Some(committed);
                info.total_tokens = committed.saturating_add(snap.pending_tokens);
            }
            if snap.complete {
                return info;
            }
        }
        let brief = self.state_data(tab, json!({ "type": "get_state", "brief": true }));
        let (tokens, state, page) = match read {
            WorkerRead::Rate => (None, brief.await, None),
            WorkerRead::Activity => tokio::join!(
                self.worker_tokens(tab),
                brief,
                self.state_data(
                    tab,
                    json!({ "type": "get_transcript_page", "fromEnd": true, "limit": 8 })
                ),
            ),
        };
        info.committed = tokens;
        let tokens = tokens.unwrap_or_default();
        info.total_tokens = tokens;
        if lane_snap.is_some() {
            // OMP can finish a message while get_session_stats is in flight. Read
            // the open message after the journal so we never add it twice.
            if let Some(lane) = tab.lane_tab.as_deref()
                && let Some(current) = crate::sidecar::lane_live_snapshot(lane).await
            {
                if read == WorkerRead::Rate {
                    info.phase = current.phase.as_deref().and_then(active_turn_phase);
                } else {
                    info.total_tokens = tokens.saturating_add(current.pending_tokens);
                }
                info.output_rate = current.output_rate;
            }
        } else if let Some(state) = state.as_ref().filter(|s| s["isStreaming"] == true)
            && let Some(rate) = state["tokensPerSecond"].as_f64().filter(|rate| *rate > 0.0)
        {
            info.output_rate = Some((rate, state["estimatedRate"] == true));
        }
        let phase = |name: Option<&str>, compacting: bool| {
            name.and_then(active_turn_phase)
                .or_else(|| compacting.then(|| "compacting".to_owned()))
        };
        if read == WorkerRead::Rate {
            // Skip deserializing the model, task list and tool arguments in a brief.
            if info.phase.is_none()
                && let Some(state) = state
            {
                info.phase = phase(
                    state["turnState"]["phase"].as_str(),
                    state["isCompacting"] == true,
                );
            }
            return info;
        }
        let parsed_state =
            state.and_then(|data| serde_json::from_value::<SessionStateInfo>(data).ok());
        if info.phase.is_none() {
            info.phase = parsed_state.as_ref().and_then(|state| {
                phase(
                    state.turn_state.as_ref().and_then(|ts| ts.phase.as_deref()),
                    state.is_compacting,
                )
            });
        }
        if let Some(state) = &parsed_state {
            // Older hosts only report enabled. An explicit inactive tier wins over a saved preference.
            info.speed = match state.fast_mode_active {
                Some(false) => SpeedMode::Standard,
                _ if state.ultrafast_enabled => SpeedMode::Ultrafast,
                Some(true) => SpeedMode::Fast,
                None if state.fast_mode_enabled => SpeedMode::Fast,
                None => SpeedMode::Standard,
            };
        }
        info.progress = parsed_state
            .as_ref()
            .and_then(|state| todo_progress(&state.todo_phases));
        let model = parsed_state
            .as_ref()
            .and_then(|state| state.model.as_ref())
            .filter(|model| !model.id.is_empty())
            .map(|model| format!("{}/{}", model.provider, model.id));
        // A provider CLI can choose its default at turn start. In that case get_state has no
        // selected model, but the assistant step records the model the CLI actually used.
        if info.model.is_none() {
            info.model = model.or_else(|| {
                page.as_ref()?
                    .get("messages")?
                    .as_array()?
                    .iter()
                    .rev()
                    .take_while(|message| message["role"] != "user")
                    .filter(|message| message["role"] == "assistant")
                    .find_map(|message| {
                        let id = message["model"].as_str().filter(|id| !id.is_empty())?;
                        let provider = message["provider"]
                            .as_str()
                            .or_else(|| tab.backend.map(|b| b.canonical_name()));
                        Some(provider.map_or_else(|| id.to_owned(), |p| format!("{p}/{id}")))
                    })
            });
        }
        let transcript_activity = page
            .and_then(|data| transcript_page(&data))
            .and_then(|page| live_activity(&page.messages));
        let state_activity = parsed_state
            .as_ref()
            .and_then(|state| state.active_tool.as_ref())
            .filter(|tool| !tool.name.is_empty())
            .map(|tool| tool_activity_label(&tool.name, &tool.arguments, None));
        if info.tool.is_none() {
            if let Some((tool, subject)) = state_activity.or(transcript_activity) {
                info.tool = Some(tool);
                info.detail = subject;
            }
        } else if info.detail.is_none()
            && let Some((tool, Some(subject))) = transcript_activity
            && info.tool.as_deref() == Some(tool.as_str())
        {
            // Keep OMP's richer `intent` detail from the transcript when `tool_execution_start` had none.
            info.detail = Some(subject);
        }
        info
    }

    /// Live background tasks running in a bot home or worker tab (#159):
    /// 1) Running async jobs from `get_jobs` (`bash` -> `"terminal"`, others -> `"task"`).
    /// 2) Active shell/command tool running on a bot home tab (not already listed by `get_jobs`).
    /// 3) Fallback `"task"` entry when the tab is `settling` (turn ended, background work still running).
    pub async fn tab_background_tasks(
        &self,
        tab: &ControlTab,
        is_bot_home: bool,
    ) -> Vec<BackgroundTaskInfo> {
        if tab.hidden || !tab.status.is_up() {
            return Vec::new();
        }
        let lane_snap = if tab.device.is_none()
            && let Some(lane_tab) = tab.lane_tab.as_deref()
        {
            crate::sidecar::lane_live_snapshot(lane_tab).await
        } else {
            None
        };
        let mut tasks = Vec::new();
        let supports_jobs = tab
            .backend
            .is_none_or(|b| b == crate::agent::BackendId::Omp)
            && !lane_snap.as_ref().is_some_and(|snap| snap.complete);
        if supports_jobs
            && let Some(data) = self.state_data(tab, json!({ "type": "get_jobs" })).await
            && let Some(rows) = data.get("rows").and_then(Value::as_array)
        {
            for row in rows {
                let Some(job) = row.get("job") else {
                    continue;
                };
                if job.get("status").and_then(Value::as_str) != Some("running") {
                    continue;
                }
                let Some(job_id) = job
                    .get("id")
                    .and_then(Value::as_str)
                    .map(trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let label = job
                    .get("label")
                    .and_then(Value::as_str)
                    .map(|s| one_line(s, 80))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| job_id.to_owned());
                let kind = match job.get("type").and_then(Value::as_str) {
                    Some("bash") => "terminal",
                    _ => "task",
                };
                let started_at_ms = job
                    .get("startTime")
                    .and_then(|v| {
                        v.as_u64().or_else(|| {
                            v.as_f64()
                                .filter(|n| n.is_finite() && *n > 0.0)
                                .map(|n| n.round() as u64)
                        })
                    })
                    .filter(|ms| *ms > 0);
                tasks.push(BackgroundTaskInfo {
                    id: format!("job:{}:{job_id}", tab.tab_id),
                    title: label,
                    kind,
                    started_at_ms,
                });
            }
        }
        if is_bot_home
            && tab.busy
            && let Some(snap) = &lane_snap
            && let Some((name, args)) = &snap.tool
            && super::text::shell_tool(None, &name.to_ascii_lowercase())
        {
            let (tool, detail) = tool_activity_label(name, args, None);
            let title = one_line(detail.as_deref().unwrap_or(tool.as_str()), 80);
            if !title.is_empty() && !tasks.iter().any(|t| t.title == title) {
                let started_at_ms = tab
                    .busy_since
                    .filter(|s| s.is_finite() && *s > 0.0)
                    .map(|s| s.round() as u64);
                tasks.push(BackgroundTaskInfo {
                    id: format!("cmd:{}", tab.tab_id),
                    title,
                    kind: "terminal",
                    started_at_ms,
                });
            }
        }
        if tab.settling && tasks.is_empty() {
            let started_at_ms = tab
                .busy_since
                .filter(|s| s.is_finite() && *s > 0.0)
                .map(|s| s.round() as u64);
            tasks.push(BackgroundTaskInfo {
                id: format!("settling:{}", tab.tab_id),
                title: one_line(tab.name(), 80),
                kind: "task",
                started_at_ms,
            });
        }
        tasks
    }

    /// `#stateLine`.
    pub fn state_line(
        &self,
        state: &HostState,
        tab: &ControlTab,
        session: &SessionState,
    ) -> String {
        let step = session.step.as_deref().filter(|step| !step.is_empty());
        if let Some(ask) = tab.asks.first() {
            return format!(
                "waiting for the user's answer: \"{}\"",
                one_line(&ask_title(&ask.request), 120)
            );
        }
        if tab.setting_up_worktree() {
            return "starting (worktree setup)".to_owned();
        }
        if tab.resuming {
            return "running (resuming)".to_owned();
        }
        match tab.status {
            TabStatus::Asleep => {
                return match tab.host_work() {
                    Some(work) => asleep_on_host_line(state, tab, work),
                    None => "not started (it starts when shown or messaged)".to_owned(),
                };
            }
            TabStatus::Starting | TabStatus::Restarting | TabStatus::Waiting => {
                if let Some(link) = state.down_link(tab) {
                    return link.down_line();
                }
                return match tab.start_wait {
                    Some(super::types::StartWait::Queued) => {
                        "starting (waits its turn behind other sessions starting; nothing to do)".to_owned()
                    }
                    Some(super::types::StartWait::Slow) => {
                        "starting (its omp has not answered yet and is still waited for; nothing was stopped)".to_owned()
                    }
                    None => "starting".to_owned(),
                };
            }
            TabStatus::Error | TabStatus::Exited => {
                if tab.session_held {
                    return "waiting for another omp process to let go of this session (it opens here by itself then; nothing to do)".to_owned();
                }
                return format!("stopped ({})", tab.status.as_str());
            }
            TabStatus::Ready | TabStatus::Running => {}
        }
        let streaming = session
            .state
            .as_ref()
            .is_some_and(|state| state.is_streaming);
        if tab.busy || streaming {
            let since = tab
                .busy_since
                .filter(|since| *since != 0.0)
                .map_or_else(String::new, |since| {
                    format!(", for {}", elapsed_text(self.now() - since))
                });
            return format!(
                "running{}{since}",
                step.map_or_else(String::new, |step| format!(", {step}"))
            );
        }
        if session
            .state
            .as_ref()
            .is_some_and(|state| state.is_settled == Some(false))
        {
            return "running (background work still going)".to_owned();
        }
        "idle".to_owned()
    }

    /// `#withPickup`: an idle session the caller opened says where it left the work (`pickup.rs`); every other line is
    /// as it is.
    pub fn with_pickup(
        &self,
        state: &HostState,
        caller: &ControlTab,
        tab: &ControlTab,
        session: &SessionState,
        line: &str,
    ) -> String {
        if line != "idle" || state.parent_of(&tab.tab_id) != Some(caller.tab_id.as_str()) {
            return line.to_owned();
        }
        let report = self
            .mailbox
            .state(&tab.tab_id, &caller.tab_id)
            .map(|state| state.last);
        let facts = PickupFacts {
            answer: session.last.clone(),
            report: report.map(|mail| PickupReport {
                kind: mail.kind,
                dispatch: mail.dispatch.filter(|dispatch| !dispatch.is_empty()),
            }),
            dispatch: self.mailbox.current(&tab.tab_id),
        };
        match pickup_of(&facts) {
            Some(pickup) => format!("idle, {pickup}"),
            None => line.to_owned(),
        }
    }
}

/// An asleep tab here on a session a tab on its paired host holds: what that tab does (`work`, from the host's summary
/// every row reads), never "not started", which would read a session running there as stopped.
fn asleep_on_host_line(state: &HostState, tab: &ControlTab, work: StoredWork) -> String {
    let device = tab.device.as_deref().unwrap_or("");
    let computer = tab
        .device_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .or_else(|| state.device(device).map(|link| link.name.as_str()))
        .unwrap_or(device);
    let holder = tab
        .host_open
        .as_ref()
        .and_then(|open| open.holder.as_deref());
    let work = match work {
        StoredWork::Turn => "running",
        StoredWork::Background => "running, background work still going",
        StoredWork::Waiting => "waiting for the user's answer there",
        StoredWork::Idle => "idle",
    };
    format!(
        "{work} ({}; this app's tab on it starts when shown or messaged)",
        open_in_text(computer, holder)
    )
}
