//! Only the local stock process's own turn and tool events reach this tracker.
//! No transcript replay, bridge calls, raw text retention or inferred owner correction.
use super::{BackendId, HomeTurn, Result, Tracker, Value, record, task};

pub(in crate::sidecar) struct StockTurn {
    origin: HomeTurn,
    checks: Tracker,
    query: Option<String>,
    stopped: bool,
}

fn completed(message: &Value) -> bool {
    message["role"] == "assistant"
        && message["stopReason"] == "stop"
        && message["errorMessage"].is_null()
        && message["retryBlocked"] != true
}

impl StockTurn {
    pub(in crate::sidecar) fn new(origin: HomeTurn) -> Self {
        Self {
            origin,
            checks: Tracker::default(),
            query: None,
            stopped: false,
        }
    }

    pub(in crate::sidecar) fn observe(&mut self, ty: &str, frame: &Value) {
        match ty {
            "tool_execution_start" | "tool_execution_end" => {
                self.stopped = false;
                self.checks
                    .observe(BackendId::Omp, frame, self.origin.cwd());
            }
            "message_end" => {
                let message = &frame["message"];
                self.stopped = completed(message);
                if self.query.is_none() && message["role"] == "user" {
                    let content = &message["content"];
                    let text = content.as_str().or_else(|| {
                        content.as_array()?.iter().find(|p| p["type"] == "text")?["text"].as_str()
                    });
                    self.query = text.and_then(task).map(|(query, _)| query);
                }
            }
            "message_start" | "auto_retry_start" => self.stopped = false,
            _ => {}
        }
    }

    pub(in crate::sidecar) fn finish(
        self,
        session: &str,
        frame: &Value,
    ) -> Option<impl Future<Output = Result<()>> + Send + 'static + use<>> {
        // agent_end may reference messages already streamed via message_end.
        let last = frame["messages"]
            .as_array()
            .and_then(|messages| messages.last());
        if !self.origin.matches_session(session)
            || self.checks.outcomes().is_empty()
            || !last
                .filter(|m| m["role"].is_string())
                .map_or(self.stopped, completed)
            || frame["aborted"] == true
            || !frame["error"].is_null()
        {
            return None;
        }
        let query = self.query?;
        Some(async move {
            let ctx = self.origin.open().await?;
            record(&ctx, self.checks, &query, false).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agentctl::service::home_repo::tests::Fixture;
    use serde_json::json;

    fn recovery(origin: HomeTurn) -> StockTurn {
        let mut turn = StockTurn::new(origin);
        turn.observe(
            "message_end",
            &json!({"message":{"role":"user",
            "content":[{"type":"text","text":"Correction: parser E0308 private-request"}]}}),
        );
        for (id, name, args, details, output) in [
            (
                "fail",
                "bash",
                json!({"command":"bun test"}),
                json!({"exitCode":1}),
                "config assertion: private-output",
            ),
            (
                "edit",
                "edit",
                json!({"input":"private-patch"}),
                json!({"op":"update","path":turn.origin.cwd().join("config.json")}),
                "",
            ),
            (
                "pass",
                "bash",
                json!({"command":"bun test"}),
                json!({}),
                "1 pass\n0 fail",
            ),
        ] {
            turn.observe(
                "tool_execution_start",
                &json!({
                    "type":"tool_execution_start","toolCallId":id,"toolName":name,"args":args,
                }),
            );
            turn.observe("tool_execution_end", &json!({
                "type":"tool_execution_end","toolCallId":id,"toolName":name,"isError": id == "fail",
                "result":{"content":[{"type":"text","text":output}],"details":details},
            }));
        }
        assert_eq!(turn.checks.outcomes(), [false, true]);
        turn
    }

    #[tokio::test]
    async fn stock_requires_the_originating_session_and_a_successful_terminal_assistant() {
        let fixture = Fixture::new().await;
        let (control, tab) = fixture.owner();
        let origin = control.home_turn(&tab).unwrap();
        let completed = json!({"role":"assistant","stopReason":"stop"});
        let session = tab.session_path.as_deref().unwrap();
        let streamed = json!({"messages":[]});
        assert!(
            recovery(origin.clone())
                .finish(session, &streamed)
                .is_none()
        );
        assert!(
            recovery(origin.clone())
                .finish("another.jsonl", &json!({"messages":[completed]}))
                .is_none()
        );
        let finish = |frame: &Value| {
            let mut turn = recovery(origin.clone());
            turn.observe("message_end", &json!({"message":completed}));
            turn.finish(session, frame)
        };
        assert!(
            finish(&json!({"messages":[{"role":"assistant","stopReason":"aborted"}]})).is_none()
        );
        assert!(finish(&json!({"messages":[completed],"aborted":true})).is_none());
        assert!(finish(&json!({"messages":[],"error":"failure"})).is_none());
        finish(&streamed).unwrap().await.unwrap();
        let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
        assert_eq!(inbox["receipts"].as_array().unwrap().len(), 1, "{inbox}");
        assert_eq!(inbox["receipts"][0]["proposal"]["kind"], "lesson");
        assert!(inbox.to_string().contains("config.json"));
        assert!(!inbox.to_string().contains("private-"));
    }
}
