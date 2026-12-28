//! Only the local stock process's own turn and tool events reach this tracker.
//! No transcript replay, bridge calls, raw text retention or inferred owner correction.
use super::{BackendId, HomeTurn, Result, Tracker, Value, record, task};

pub(in crate::sidecar) struct StockTurn {
    origin: HomeTurn,
    checks: Tracker,
    query: Option<String>,
    correction: bool,
    private: bool,
    stopped: bool,
}

fn completed(message: &Value) -> bool {
    message["role"] == "assistant"
        && message["stopReason"] == "stop"
        && message["errorMessage"].is_null()
        && message["retryBlocked"] != true
}

fn message_text(message: &Value) -> Option<std::borrow::Cow<'_, str>> {
    let content = &message["content"];
    if let Some(text) = content.as_str() {
        return Some(text.into());
    }
    Some(
        content
            .as_array()?
            .iter()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .into(),
    )
}

impl StockTurn {
    pub(in crate::sidecar) fn owner_input(
        privacy: &mut crate::agentctl::service::home_repo::SessionPrivacy,
        lane: &str,
        path: Option<&str>,
        message: &Value,
    ) {
        let change = message_text(message).and_then(|text| super::privacy_change(&text));
        privacy.request(lane, change);
        if let Some(path) = path {
            privacy.stock_named(path);
        }
    }

    pub(in crate::sidecar) fn new(origin: HomeTurn) -> Self {
        Self {
            checks: Tracker::for_turn(&origin),
            origin,
            query: None,
            correction: false,
            private: false,
            stopped: false,
        }
    }

    fn complete_text(&mut self, message: &Value) {
        self.checks.complete_text("", false);
        // Stock messages cannot establish that the owner typed a correction.
        // Suppress an unverified observation without giving it that authority.
        if self.correction && self.checks.outcomes().is_empty() {
            return;
        }
        if let Some(text) = message_text(message) {
            self.checks.complete_text(&text, false);
        }
    }

    // Stock can emit a completed foreground shell message instead of a
    // tool pair. Only accept it on the live agent stream, never in the
    // agent_end transcript (which can contain previous turns).
    fn bash_execution(&mut self, message: &Value) {
        use serde_json::json;
        let (Some(command), Some(code), Some(output)) = (
            message["command"].as_str(),
            message["exitCode"].as_i64(),
            message["output"].as_str(),
        ) else {
            return;
        };
        if command.len() > 1024 || output.len() > 256 * 1024 {
            return;
        }
        for frame in [
            json!({"type":"tool_execution_start","toolCallId":"stock-bash","toolName":"bashExecution",
                "args":message}),
            json!({"type":"tool_execution_end","toolCallId":"stock-bash","toolName":"bashExecution",
                "isError":code != 0 || message["isError"] == true,
                "result":{"content":[{"type":"text","text":output}],"details":message}}),
        ] {
            self.checks
                .observe(BackendId::Omp, &frame, self.origin.cwd());
        }
    }

    pub(in crate::sidecar) fn observe(&mut self, ty: &str, frame: &Value) {
        if ty == "message_end" && frame["message"]["role"] == "user" {
            self.stopped = false;
            if let Some(text) = message_text(&frame["message"]) {
                // A release never restores the current turn's discarded work.
                if super::private_turn(&self.origin, &text) {
                    self.private = true;
                    self.query = None;
                    self.checks = Tracker::default();
                } else if !self.private
                    && let Some((query, correction)) = task(&text)
                {
                    self.query.get_or_insert(query);
                    self.correction |= correction;
                }
            }
            return;
        }
        if self.private {
            return;
        }
        match ty {
            "tool_execution_start" | "tool_execution_end" => {
                self.stopped = false;
                self.checks
                    .observe(BackendId::Omp, frame, self.origin.cwd());
            }
            "message_end" => {
                let message = &frame["message"];
                self.stopped = completed(message);
                if message["role"] == "bashExecution" {
                    self.bash_execution(message);
                }
                if self.stopped {
                    self.complete_text(message);
                }
            }
            "message_start" | "auto_retry_start" => {
                self.stopped = false;
                self.checks.complete_text("", false);
            }
            _ => {}
        }
    }

    pub(in crate::sidecar) fn finish(
        mut self,
        session: &str,
        frame: &Value,
    ) -> Option<impl Future<Output = Result<()>> + Send + 'static + use<>> {
        // agent_end may reference messages already streamed via message_end.
        let last = frame["messages"]
            .as_array()
            .and_then(|messages| messages.last());
        if !self.origin.matches_session(session)
            || !last
                .filter(|m| m["role"].is_string())
                .map_or(self.stopped, completed)
            || frame["aborted"] == true
            || !frame["error"].is_null()
        {
            return None;
        }
        let query = self.query.take()?;
        if !self.stopped {
            // An agent_end transcript alone may contain older answers.
            self.checks.complete_text("", false);
            if !self.checks.outcomes().is_empty()
                && let Some(last) = last.filter(|m| completed(m))
            {
                self.complete_text(last);
            }
        }
        self.checks.completed();
        if self.checks.outcomes().is_empty() && self.checks.observation().is_none() {
            return None;
        }
        Some(async move {
            let ctx = self
                .origin
                .open()
                .await
                .inspect_err(|error| self.checks.rejected(error))?;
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
    async fn home_learning_stock_session_privacy_vetoes_queued_and_later_observations() {
        let fixture = Fixture::new().await;
        let (control, tab) = fixture.owner();
        let lane = "stock-session-privacy";
        let _registration = Fixture::register_lane(&control, tab.clone(), lane);
        let tab = control.host.state().tabs[0].clone();
        let session = tab.session_path.as_deref().unwrap();
        let answer = json!({"role":"assistant","stopReason":"stop",
            "content":"Problem: Reconnects can deliver events more than once.\nDecision: Persist the cursor before acknowledging delivery."});
        let mut privacy = Default::default();
        let mut run = |prompt: &str| {
            let mut turn = StockTurn::new(control.home_turn(&tab).unwrap());
            let message = json!({"role":"user","content":prompt});
            StockTurn::owner_input(&mut privacy, lane, Some(session), &message);
            turn.observe("message_end", &json!({"message":message}));
            turn.observe("message_end", &json!({"message":answer}));
            turn.finish(session, &json!({"messages":[answer]}))
        };
        run("Design reconnect handling.").unwrap().await.unwrap();
        let before = fixture.server(&["rev-parse", "HEAD"]);
        assert!(run("From now on, do not save anything.").is_none());
        let _ = fixture.manage(json!({"op":"runCurator"})).await;
        assert_eq!(fixture.server(&["rev-parse", "HEAD"]), before);
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        assert_eq!(history["receipts"][0]["reason"], "forbidden");
        assert!(!history.to_string().contains("Persist the cursor"));
        assert!(run("Design reconnect handling.").is_none());
        assert!(run("You can save this chat again.").is_some());
    }

    #[tokio::test]
    async fn home_learning_stock_respects_privacy_in_later_prompt_parts_and_steering() {
        let fixture = Fixture::new().await;
        let (control, tab) = fixture.owner();
        let answer = json!({"role":"assistant","stopReason":"stop",
            "content":"Problem: Reconnects can deliver events more than once.\nDecision: Persist the cursor before acknowledging delivery."});
        for separate in [false, true] {
            let mut turn = StockTurn::new(control.home_turn(&tab).unwrap());
            let task = json!({"type":"text","text":"Design reconnect handling."});
            let private = json!({"type":"text","text":"Do not save this decision."});
            if separate {
                turn.observe(
                    "message_end",
                    &json!({"message":{"role":"user","content":[task]}}),
                );
                turn.observe(
                    "message_end",
                    &json!({"message":{"role":"user","content":[private]}}),
                );
            } else {
                turn.observe(
                    "message_end",
                    &json!({"message":{"role":"user","content":[task,private]}}),
                );
            }
            turn.observe("message_end", &json!({"message":answer}));
            assert!(
                turn.finish(
                    tab.session_path.as_deref().unwrap(),
                    &json!({"messages":[answer]})
                )
                .is_none()
            );
        }
    }

    #[tokio::test]
    async fn home_learning_stock_requires_a_live_final_answer_for_an_observation() {
        let fixture = Fixture::new().await;
        let (control, tab) = fixture.owner();
        let session = tab.session_path.as_deref().unwrap();
        let answer = json!({"role":"assistant","stopReason":"stop","content":[{"type":"text",
            "text":"Problem: Reconnects can deliver events more than once.\nDecision: Persist the cursor before acknowledging delivery."}]});
        for live in [false, true] {
            let mut turn = StockTurn::new(control.home_turn(&tab).unwrap());
            turn.observe(
                "message_end",
                &json!({"message":{"role":"user","content":"Design reconnect handling."}}),
            );
            if live {
                turn.observe("message_end", &json!({"message":answer}));
            }
            if let Some(finish) = turn.finish(session, &json!({"messages":[answer]})) {
                finish.await.unwrap();
            }
            let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
            assert_eq!(
                inbox["receipts"].as_array().unwrap().len(),
                usize::from(live),
                "{inbox}"
            );
            if live {
                assert_eq!(inbox["receipts"][0]["evidenceKind"], "observation");
            }
        }
    }

    #[tokio::test]
    async fn live_stock_bash_execution_publishes_a_checked_document_edit_only_once() {
        let fixture = Fixture::new().await;
        let (control, tab) = fixture.owner();
        let session = tab.session_path.as_deref().unwrap();
        let cwd = std::path::Path::new(&tab.cwd);
        let done = json!({"role":"assistant","stopReason":"stop","content":[{"type":"text",
            "text":"- Issue: Duplicate deliveries on reconnect\n- Cause: Retries replayed pending events\n- Solution: Persist the cursor before acknowledging delivery\n- Coverage: Reconnect regression passed"}]});
        let shell =
            json!({"role":"bashExecution","command":"pytest","exitCode":0,"output":"4 passed"});
        for mode in ["replay", "failed", "background", "live"] {
            let mut turn = StockTurn::new(control.home_turn(&tab).unwrap());
            turn.observe(
                "message_end",
                &json!({"message":{"role":"user","content":"Write the recovery guide."}}),
            );
            turn.observe(
                "tool_execution_start",
                &json!({"type":"tool_execution_start","toolCallId":"update","toolName":"write",
                "args":{"path":"guide.md"}}),
            );
            std::fs::write(cwd.join("guide.md"), mode).unwrap();
            turn.observe(
                "tool_execution_end",
                &json!({"type":"tool_execution_end","toolCallId":"update","toolName":"write",
                "isError":false,"result":{}}),
            );
            let mut run = shell.clone();
            match mode {
                "failed" => run["exitCode"] = json!(1),
                "background" => run["background"] = json!(true),
                _ => (),
            }
            if mode != "replay" {
                turn.observe("message_end", &json!({"message":run}));
            }
            turn.observe("message_end", &json!({"message":done}));
            if let Some(finish) = turn.finish(session, &json!({"messages":[shell,done]})) {
                finish.await.unwrap();
            }
            let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
            assert_eq!(
                inbox["receipts"].as_array().unwrap().len(),
                usize::from(mode == "live"),
                "{mode} {inbox}"
            );
        }
        fixture.manage(json!({"op":"runCurator"})).await.unwrap();
        let log = fixture.server(&["log", "--all", "-p"]);
        assert!(
            log.contains("Persist the cursor") && log.contains("guide.md"),
            "{log}"
        );
        assert!(!log.contains("Write the recovery guide") && !log.contains("4 passed"));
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
