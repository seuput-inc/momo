//! What a session is doing right now and how a line says it (`service.ts`: `#state`, `#stateLine`, `#withPickup`).

use serde_json::{Value, json};

use super::AgentControl;
use super::host::{Deadline, HostState};
use super::js::{one_line, trim};
use super::text::{
    ask_title, current_step, elapsed_text, live_activity, open_in_text, transcript_ending,
    transcript_page,
};
use super::types::{ControlTab, SessionStateInfo, StoredWork, TabStatus, running_agent_count};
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

impl AgentControl {
    async fn state_data(&self, tab: &ControlTab, command: Value) -> Option<Value> {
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

    /// `#state`: `get_state`, the last assistant text and, while a turn runs, the tail of its transcript, each with
    /// `state_timeout_ms` and a failure read as nothing. A hidden session, or one whose omp is not up, says nothing.
    pub async fn session_state(&self, tab: &ControlTab) -> SessionState {
        if tab.hidden {
            return SessionState::default();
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
            return SessionState {
                last: run_reply(),
                ..SessionState::default()
            };
        }
        let call = |command| self.state_data(tab, command);
        let (state, last, page) = tokio::join!(
            call(json!({ "type": "get_state", "brief": true })),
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
        let state_info = state.and_then(|data| {
            if data.is_null() {
                None
            } else {
                serde_json::from_value(data).ok()
            }
        });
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
        SessionState {
            state: state_info,
            last,
            step,
            subagents: running_agent_count(self.host.state().summary_of(tab)),
        }
    }

    /// A running worker's line on its item's row (#109, the bot Home's `itemsLive`): what it does now
    /// (`live_activity`), the model it runs on and how long its turn has run (`elapsed`, ms: a paired viewer places it
    /// on its own clock). Read the way `session_state` reads a session, from its omp or non-OMP lane alike, so a
    /// worker shows the same wherever its item is listed; a hidden session or one whose omp is not up says only its
    /// clock.
    pub async fn live_line(&self, item: &str, tab: &ControlTab) -> Value {
        let mut line = json!({ "item": item });
        if let Some(since) = tab.busy_since.filter(|since| *since > 0.0) {
            line["elapsed"] = json!((self.now() - since).max(0.0).round() as u64);
        }
        if tab.hidden || !tab.status.is_up() {
            return line;
        }
        let call = |command| self.state_data(tab, command);
        let (state, page) = tokio::join!(
            call(json!({ "type": "get_state", "brief": true })),
            call(json!({ "type": "get_transcript_page", "fromEnd": true, "limit": 8 })),
        );
        let model = state
            .and_then(|data| serde_json::from_value::<SessionStateInfo>(data).ok())
            .and_then(|state| state.model)
            .filter(|model| !model.id.is_empty())
            .map(|model| format!("{}/{}", model.provider, model.id));
        // A provider CLI can choose its default at turn start. In that case get_state has no
        // selected model, but the assistant step records the model the CLI actually used.
        let model = model.or_else(|| {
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
        if let Some(model) = model {
            line["model"] = json!(model);
        }
        if let Some((tool, subject)) = page
            .and_then(|data| transcript_page(&data))
            .and_then(|page| live_activity(&page.messages))
        {
            line["tool"] = json!(tool);
            if let Some(subject) = subject {
                line["detail"] = json!(subject);
            }
        }
        line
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
        match tab.status {
            TabStatus::Asleep => {
                return match tab.host_work() {
                    Some(work) => asleep_on_host_line(state, tab, work),
                    None => "not started (it starts when shown or messaged)".to_owned(),
                };
            }
            TabStatus::Starting | TabStatus::Restarting | TabStatus::Waiting => {
                let link = tab.device.as_deref().and_then(|id| state.device(id));
                if let Some(link) = link
                    && link.state != super::types::DeviceState::Online
                {
                    return format!(
                        "starting: {} is {} (its link is down; this session goes on once it is back)",
                        link.name,
                        link.state.as_str()
                    );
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
