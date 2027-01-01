//! Observe the live turn only. Never replay a stock transcript or send tool
//! arguments, output, thoughts or session metadata to the adviser.
use super::*;
use crate::agentctl::service::{text::content_text, types::Content};
use serde_json::value::RawValue;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Frame<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    tool_name: Option<&'a str>,
    is_error: Option<bool>,
    is_terminal: Option<bool>,
    aborted: Option<bool>,
    error: Option<&'a RawValue>,
    args: Option<&'a RawValue>,
    result: Option<&'a RawValue>,
    message: Option<&'a RawValue>,
    #[serde(borrow)]
    messages: Option<Vec<&'a RawValue>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message<'a> {
    role: &'a str,
    stop_reason: Option<&'a str>,
    error_message: Option<&'a RawValue>,
    retry_blocked: Option<bool>,
    content: Option<&'a RawValue>,
    exit_code: Option<i64>,
    is_error: Option<bool>,
}

impl Message<'_> {
    fn text(&self) -> Option<String> {
        let raw = self.content?.get();
        if raw.len() > 64 * 1024 {
            return None;
        }
        let content: Content = serde_json::from_str(raw).ok()?;
        let text = content_text(Some(&content));
        model::safe(&text).then_some(text)
    }
}

pub(super) struct Watch {
    // An Undo outlives the subscription but never the next routed turn.
    _turn: Arc<()>,
    pub(super) pending: tokio::task::AbortHandle,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.pending.abort();
    }
}

fn sensitive_tool(raw: &RawValue) -> bool {
    let text = raw.get();
    text.len() > 256 * 1024
        || crate::redact::secret_like(text) != text
        || text.contains("PRIVATE KEY-----")
}

pub(super) async fn completed(
    mut events: tokio::sync::mpsc::Receiver<crate::sidecar::LaneEvent>,
    mut request: String,
) -> Option<model::Evidence> {
    if request.trim().is_empty() || request.len() > 4096 || !model::safe(&request) {
        return None;
    }
    let mut flow = Workflow::default();
    let mut started = false;
    let mut correction = correction_text(&request);
    while let Some(event) = events.recv().await {
        if event.name != "sidecar.frame" {
            continue;
        }
        let bin = event.bin?;
        let frame = serde_json::from_slice::<Frame>(&bin).ok()?;
        match frame.kind {
            "agent_start" if started => return None,
            "agent_start" => started = true,
            "tool_execution_start" if frame.args.is_some_and(sensitive_tool) => return None,
            "tool_execution_end" => {
                if frame.result.is_some_and(sensitive_tool) {
                    return None;
                }
                started = true;
                flow.observe(frame.tool_name?, frame.is_error?);
            }
            "message_end" => {
                let raw = frame.message?;
                let msg = serde_json::from_str::<Message>(raw.get()).ok()?;
                match msg.role {
                    "bashExecution" => {
                        if sensitive_tool(raw) {
                            return None;
                        }
                        flow.observe(
                            "bashExecution",
                            msg.exit_code? != 0 || msg.is_error == Some(true),
                        );
                    }
                    "user" => {
                        let text = msg.text()?;
                        if text != request && correction_text(&text) {
                            correction = true;
                            request.push('\n');
                            request.push_str(&text);
                            if request.len() > 4096 {
                                return None;
                            }
                        }
                    }
                    _ => {}
                }
            }
            "agent_end" if frame.is_terminal != Some(false) => {
                let trace = flow.evidence(correction)?;
                let last = serde_json::from_str::<Message>(frame.messages?.last()?.get()).ok()?;
                if frame.aborted == Some(true)
                    || frame.error.is_some()
                    || last.role != "assistant"
                    || last.stop_reason != Some("stop")
                    || last.error_message.is_some()
                    || last.retry_blocked == Some(true)
                {
                    return None;
                }
                let answer = last.text()?;
                return (!answer.trim().is_empty()).then(|| model::Evidence {
                    request,
                    trace,
                    answer: answer.chars().take(1600).collect(),
                });
            }
            _ => {}
        }
    }
    None
}

impl AgentControl {
    pub(in crate::agentctl::service::work::skills) fn watch_skills(
        &self,
        tab: &ControlTab,
        prompt: &str,
        writable: bool,
    ) {
        let Some(lane) = tab.lane_tab.as_deref() else {
            return;
        };
        let state = self.host.state();
        let allowed = writable && self.may_review(tab);
        let mut store = self.skills.relock();
        let background = &mut store.background;
        background.watchers.retain(|id, _| {
            id != lane && state.tabs.iter().any(|t| t.lane_tab.as_ref() == Some(id))
        });
        background
            .receipts
            .retain(|r| r.turn.strong_count() > 0 && !r.session.held_by(tab));
        if !allowed {
            return;
        }
        let events = crate::sidecar::subscribe(lane);
        let session = tab.pin();
        let tab = tab.clone();
        let owner = Arc::downgrade(&self.0);
        let current = Arc::new(());
        let turn = Arc::downgrade(&current);
        let request = prompt.to_owned();
        let task = tokio::spawn(async move {
            let Ok(Some(evidence)) = tokio::time::timeout(
                std::time::Duration::from_secs(3600),
                completed(events, request),
            )
            .await
            else {
                return;
            };
            let Some(control) = owner.upgrade().map(AgentControl) else {
                return;
            };
            let profile = control.bots().profile().map(Path::to_owned);
            let Some(profile) = profile else { return };
            let now = control.now() as u64;
            control
                .run_review(session, turn, evidence, now, async |prompt| {
                    let state = control
                        .state_data(&tab, json!({"type":"get_state","brief":true}))
                        .await
                        .unwrap_or_default();
                    crate::sidecar::single_shot::skill_review(profile, state, prompt).await
                })
                .await;
        });
        background.watchers.insert(
            lane.into(),
            Watch {
                _turn: current,
                pending: task.abort_handle(),
            },
        );
    }

    pub(super) async fn run_review(
        &self,
        session: SessionPin,
        turn: Weak<()>,
        evidence: model::Evidence,
        now: u64,
        ask: impl AsyncFnOnce(String) -> Option<String>,
    ) {
        let control = self.clone();
        let pin = session.clone();
        let ticket = turn.clone();
        let Ok(Some(review)) =
            tokio::task::spawn_blocking(move || control.prepare_review(&pin, &ticket, now)).await
        else {
            return;
        };
        let Some(prompt) = review.prompt(evidence) else {
            return;
        };
        if turn.strong_count() == 0 || self.host.port().is_closed() {
            return;
        }
        let Some(reply) = ask(prompt).await else {
            return;
        };
        let Some(proposal) = model::parse(&reply) else {
            return;
        };
        let control = self.clone();
        if !matches!(
            tokio::task::spawn_blocking(
                move || control.record_skill(session, turn, review, proposal, now)
            )
            .await,
            Ok(Ok(()))
        ) {
            eprintln!("[skills] skipped a background recording");
        }
    }
}
