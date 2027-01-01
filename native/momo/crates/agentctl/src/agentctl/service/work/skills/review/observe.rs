//! Consume the existing bounded native event subscription. Decode only the
//! classification fields. In particular never retain tool input, output or text.
use super::*;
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
    #[serde(borrow)]
    messages: Option<Vec<Message<'a>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message<'a> {
    role: &'a str,
    stop_reason: Option<&'a str>,
    error_message: Option<&'a RawValue>,
}

pub(super) struct Watch {
    // An Undo outlives the subscription but never the next routed turn.
    _turn: Arc<()>,
    pending: tokio::task::AbortHandle,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.pending.abort();
    }
}

async fn completed(
    mut events: tokio::sync::mpsc::Receiver<crate::sidecar::LaneEvent>,
) -> Option<&'static str> {
    let mut flow = Workflow::default();
    let mut started = false;
    while let Some(event) = events.recv().await {
        if event.name != "sidecar.frame" {
            continue;
        }
        let Some(bin) = event.bin else { continue };
        let Ok(frame) = serde_json::from_slice::<Frame>(&bin) else {
            continue;
        };
        match frame.kind {
            "agent_start" if started => return None,
            "agent_start" => started = true,
            "tool_execution_end" => {
                started = true;
                flow.observe(
                    frame.tool_name.unwrap_or_default(),
                    frame.is_error == Some(true),
                );
            }
            "agent_end" if frame.is_terminal != Some(false) => {
                let last = frame.messages.as_ref()?.last()?;
                if frame.aborted == Some(true)
                    || frame.error.is_some()
                    || last.role != "assistant"
                    || last.stop_reason != Some("stop")
                    || last.error_message.is_some()
                {
                    return None;
                }
                return flow.lesson();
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
    ) {
        use momo_services::home_repo::curator::private_report;
        let Some(lane) = tab.lane_tab.as_deref() else {
            return;
        };
        let state = self.host.state();
        let allowed = self.may_review(tab) && !private_report(prompt);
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
        let owner = Arc::downgrade(&self.0);
        let current = Arc::new(());
        let turn = Arc::downgrade(&current);
        let task = tokio::spawn(async move {
            // Releasing the subscription before any I/O leaves the next turn
            // with its own privacy checks. A missed end cannot hold it forever.
            let Ok(Some(lesson)) =
                tokio::time::timeout(std::time::Duration::from_secs(3600), completed(events)).await
            else {
                return;
            };
            let Some(control) = owner.upgrade().map(AgentControl) else {
                return;
            };
            tokio::task::spawn_blocking(move || {
                if control
                    .record_skill(session, turn, lesson, control.now() as u64)
                    .is_err()
                {
                    eprintln!("[skills] skipped a background recording");
                }
            });
        });
        background.watchers.insert(
            lane.into(),
            Watch {
                _turn: current,
                pending: task.abort_handle(),
            },
        );
    }
}

#[tokio::test]
async fn only_one_clean_turn_is_observed_and_text_is_never_used() {
    for outcome in ["stop", "aborted", "error"] {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        for event in [
            json!({"type":"agent_start"}),
            json!({"type":"tool_execution_end","toolName":"shell","isError":true,"result":{"text":"secret"}}),
            json!({"type":"tool_execution_end","toolName":"shell","isError":false}),
            json!({"type":"tool_execution_end","toolName":"apply_patch","isError":false}),
            json!({"type":"tool_execution_end","toolName":"shell","isError":false}),
            json!({"type":"agent_end","messages":[{"role":"assistant","content":"private log","stopReason":outcome}]}),
            json!({"type":"agent_start"}),
        ] {
            tx.send(crate::sidecar::LaneEvent {
                name: "sidecar.frame".into(),
                data: Value::Null,
                bin: Some(event.to_string().into_bytes().into()),
            })
            .await
            .unwrap();
        }
        assert_eq!(
            completed(rx).await,
            (outcome == "stop").then_some(workflow::LESSONS[1])
        );
        assert!(tx.is_closed());
    }
}
