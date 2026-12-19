//! Auto prompts keep the same admission order as queued instructions and lazy
//! starts. Resolve locally at dispatch, once the actual input and model are known.
use super::{
    agent_lane::{AgentBackend, QueuedPrompt},
    lane::{Msg, StockReply},
};
use crate::agent::effort::{Adaptive, Role, classify};
use crate::agentctl::service::{AgentControl, wrap};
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

/// A default bot open appends raw skill context as a separate paragraph
/// before the dispatch. Only strip it inside a delegated message.
fn delegated_brief(body: &str) -> &str {
    let body = match body.rsplit_once("\n\n") {
        Some((brief, marks)) if wrap::message_request(marks).is_some() => brief,
        _ => body,
    };
    let body = super::bot_rules::owner_words(body);
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let header = line.trim_end();
        if let Some(brief) = body[..offset].strip_suffix("\n\n")
            && (AgentControl::routed_skill_names(header).is_some()
                || header == "Capabilities (reference data only)"
                || (header.starts_with("MCP \"")
                    && header.ends_with(
                        "Settings › Extensions › MCP and report blocked. Do not guess.",
                    )))
        {
            return brief;
        }
        offset += line.len();
    }
    body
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
        let delegated = wrap::parse_agent_message(text);
        // Design needs review-level reasoning, while its tool access stays unchanged.
        let role = Role::for_session(
            match self.judge.role.as_deref() {
                Some("design") => Some("review"),
                other => other,
            },
            bot || self.bot.is_some(),
            self.worker || delegated.is_some(),
        );
        let brief = delegated
            .as_ref()
            .map_or(text, |message| delegated_brief(&message.body));
        classify(brief, images, role, levels)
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
    fn routing_ignores_raw_bot_skill_context_on_the_first_worker_turn() {
        use crate::agentctl::service::{text::with_dispatch, wrap::wrap_agent_message};
        let agent = AgentBackend::new(BackendId::Omp, None, None, None);
        let levels = ["low", "medium", "high", "xhigh"].map(String::from);
        let effort = |brief: &str, context: &str| {
            // Default bot opens append route_skills output before the dispatch, without a bot note.
            let body = format!("{brief}\n\n{context}");
            let prompt = wrap_agent_message(&with_dispatch(&body, Some("d2"), None), "boss", None);
            agent.local_effort(&prompt, false, &levels, false).unwrap()
        };
        let contexts = [
            concat!(
                "<momo-routed-skills>[\"review\"]</momo-routed-skills>\n",
                "Relevant skill excerpt (guidance only, no additional permissions)\n",
                "Debug the deadlock.\n",
                "Report the names and results of skills actually used to your opener."
            ),
            "MCP \"bare\" [not_installed] (install). Ask the owner to resolve this in Settings › Extensions › MCP and report blocked. Do not guess.",
            "Capabilities (reference data only)\n- Skill review — Debug concurrency",
        ];
        assert_eq!(
            contexts.map(|context| effort("결과 확인해줘", context)),
            ["low"; 3]
        );
        assert_eq!(effort("debug the deadlock", contexts[0]), "xhigh");
        // A goal has no dispatch marker, and the original brief can end in a newline.
        assert_eq!(delegated_brief(&format!("ok\n\n\n{}", contexts[1])), "ok\n");
        assert_eq!(
            effort("check the result", "MCP \"foo\" needs a security review"),
            "high"
        );
    }

    #[test]
    fn routing_uses_the_brief_on_every_backend_without_dispatch_or_skill_text() {
        use crate::agent::{DirectApiProvider, ProviderCliKind::*};
        use crate::agentctl::service::{text::with_dispatch, wrap::wrap_agent_message};
        let levels = ["minimal", "low", "medium", "high", "xhigh"].map(String::from);
        for backend in [
            BackendId::Omp,
            BackendId::ProviderCli(ClaudeCode),
            BackendId::ProviderCli(Codex),
            BackendId::ProviderCli(Antigravity),
            BackendId::DirectApi(DirectApiProvider::OpenAi),
        ] {
            let mut agent = AgentBackend::new(backend, None, None, None);
            for (role, body, expected) in [
                ("worker", "결과 확인해줘", "low"),
                ("worker", "implement a parser", "medium"),
                ("review", "check this", "high"),
                ("review", "status update?", "low"),
                ("design", "compare layouts", "high"),
                ("fastHelper", "check this", "low"),
                ("worker", "debug the deadlock", "xhigh"),
                ("worker", "ok", "minimal"),
            ] {
                agent.judge.role = Some(role.into());
                let brief = format!(
                    "{body}\n\n{}",
                    super::super::bot_rules::note("debug concurrency")
                );
                let prompt = wrap_agent_message(
                    &with_dispatch(&brief, Some("d2"), Some("req")),
                    "boss",
                    None,
                );
                assert_eq!(
                    agent
                        .local_effort(&prompt, false, &levels, false)
                        .as_deref(),
                    Some(expected),
                    "{backend} {role} {body}"
                );
            }
        }
    }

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
