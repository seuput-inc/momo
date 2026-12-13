//! Auto prompts keep the same admission order as queued instructions and lazy
//! starts. Resolve locally at dispatch, once the actual input and model are known.
use super::{
    agent_lane::{AgentBackend, QueuedPrompt},
    lane::{Msg, StockReply},
};
use crate::agent::effort::{Adaptive, Role, classify};
use serde::Deserialize;
use serde_json::Value;
use std::collections::VecDeque;
use tokio::sync::mpsc;

#[derive(Default)]
pub(super) struct Judge {
    pub(super) epoch: u64,
    pending: bool,
    pub(super) role: Option<String>,
    /// An acknowledged user turn, through its terminal event. Subsequent prompts wait in admission order.
    pub(super) admitted: Option<(u64, String)>,
    pub(super) queue: VecDeque<QueuedPrompt>,
    pub(super) booting: bool,
    pub(super) ready: Option<Box<Judged>>,
}

impl Judge {
    pub fn waiting(&self) -> bool {
        self.pending
    }

    pub fn cancel(&mut self) -> bool {
        self.ready = None;
        self.epoch += 1;
        std::mem::take(&mut self.pending)
    }
}

pub(super) struct Judged {
    pub generation: u64,
    pub seq: u64,
    pub reply: Option<StockReply>,
    pub request: Value,
    pub(super) epoch: u64,
}

impl AgentBackend {
    pub(super) fn start_judge(
        &mut self,
        request: &Value,
        seq: u64,
        generation: u64,
        inbox: mpsc::UnboundedSender<Msg>,
        reply: &mut Option<StockReply>,
    ) -> bool {
        self.judge.cancel();
        if self.thinking_configured.as_deref() != Some("auto") {
            return false;
        }
        self.judge.pending = true;
        let _ = inbox.send(Msg::AgentJudged(Box::new(Judged {
            generation,
            seq,
            reply: reply.take(),
            request: request.clone(),
            epoch: self.judge.epoch,
        })));
        true
    }

    pub(super) fn finish_judge(&mut self, done: &Judged) -> bool {
        done.epoch == self.judge.epoch
            && std::mem::take(&mut self.judge.pending)
            && !done.reply.as_ref().is_some_and(StockReply::is_closed)
    }

    pub(super) fn local_effort(
        &self,
        text: &str,
        images: bool,
        levels: &[String],
        bot: bool,
    ) -> Option<String> {
        let text = super::bot_rules::owner_words(text);
        let delegated = crate::agentctl::service::wrap::parse_agent_message(text);
        let role = Role::for_session(
            self.judge.role.as_deref(),
            bot || self.bot.is_some(),
            self.worker || delegated.is_some(),
        );
        classify(
            delegated
                .as_ref()
                .map_or(text, |message| message.body.as_str()),
            images,
            role,
            levels,
        )
    }
}

#[derive(Deserialize)]
pub(super) struct OmpRound {
    pub id: String,
    prompt: Option<String>,
    #[serde(default)]
    images: bool,
    levels: Vec<String>,
    #[serde(default)]
    tools: Vec<ToolResult>,
}

#[derive(Deserialize)]
struct ToolResult {
    name: String,
    #[serde(default)]
    arguments: String,
    text: String,
    error: bool,
}

impl OmpRound {
    pub fn resolve(
        &self,
        agent: &AgentBackend,
        bot: bool,
        state: &mut Option<Adaptive>,
    ) -> Option<String> {
        if let Some(prompt) = &self.prompt {
            let level = agent.local_effort(prompt, self.images, &self.levels, bot);
            *state = level.as_deref().map(Adaptive::new);
            return level;
        }
        let active = state.as_mut()?;
        for tool in &self.tools {
            active.observe(&tool.name, &tool.arguments, &tool.text, tool.error);
        }
        active.next_round(&self.levels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::BackendId;
    use serde_json::json;

    #[test]
    fn omp_rounds_reset_per_prompt_and_follow_the_live_model() {
        let agent = AgentBackend::new(BackendId::Omp, None, None, None);
        let mut state = None;
        let mut step = |mut payload: Value| {
            payload["id"] = json!("test");
            if payload["levels"].is_null() {
                payload["levels"] = json!(["low", "medium", "high", "xhigh"]);
            }
            let round: OmpRound = serde_json::from_value(payload).unwrap();
            round.resolve(&agent, false, &mut state).unwrap()
        };
        assert_eq!(step(json!({"prompt":"ok","images":true})), "medium");
        let failed = json!({"tools":[{"name":"read","error":true,"text":"not found"}]});
        assert_eq!(step(failed.clone()), "high");
        assert_eq!(step(failed.clone()), "xhigh");
        assert_eq!(step(json!({"prompt":"hello"})), "low");
        assert_eq!(step(failed), "high");
        assert_eq!(
            step(
                json!({"levels":["low","medium"], "tools":[{"name":"bash","arguments":"cargo test","error":true,"text":""}]})
            ),
            "medium"
        );
    }
}
