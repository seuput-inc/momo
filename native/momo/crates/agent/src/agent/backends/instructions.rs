//! Claude Code and Codex keep their initial instructions. On resume, only new
//! material goes ahead of the message. Never infer boundaries from user text.
use super::{AgentEvent, TurnInput};
use crate::agent::turn_state::DETAIL_COMPACTED;

#[derive(Default)]
struct Sections {
    rules: String,
    memory: Option<String>,
    index: Option<String>,
}

impl Sections {
    fn split<'a>(mut text: &'a str, input: &TurnInput) -> (Self, Option<&'a str>) {
        // Offsets come only from local assembly. Strip just the separator we inserted.
        let mut take = |offset: Option<usize>| {
            let (prefix, part) = text.split_at_checked(offset?)?;
            text = prefix.strip_suffix("\n\n")?;
            Some(part)
        };
        let once = take(input.turn_context_start);
        let index = take(input.capabilities_start).map(str::to_owned);
        let memory = take(input.memory_start).map(str::to_owned);
        (
            Self {
                rules: text.to_owned(),
                memory,
                index,
            },
            once,
        )
    }
}

/// Owned by one CLI runtime, never persisted or transferred to another account.
#[derive(Default)]
pub(super) struct Instructions {
    held: Sections,
    pending: Option<Sections>,
}

impl Instructions {
    pub(super) fn opened(&mut self, text: Option<&str>) {
        *self = Self::default();
        if let Some(text) = text {
            self.held.rules = text.to_owned();
        }
    }

    pub(super) fn holds_rules(&self, text: &str) -> bool {
        self.held.rules == text && self.held.memory.is_none() && self.held.index.is_none()
    }

    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }

    pub(super) fn message(
        &mut self,
        text: Option<&str>,
        resumed: bool,
        input: &TurnInput,
        prompt: String,
    ) -> String {
        self.pending = None;
        let Some(text) = text else { return prompt };
        let (mut next, once) = Sections::split(text, input);
        if !resumed {
            // A new thread receives all sections through its instruction channel.
            self.held = Sections::default();
        } else if next.index.is_none() {
            // Slash commands and steers can skip routing. Absence is not a new inventory.
            next.index.clone_from(&self.held.index);
        }
        let mut update = String::new();
        if resumed {
            for section in [
                (next.rules != self.held.rules).then_some(next.rules.as_str()),
                next.memory
                    .as_deref()
                    .filter(|_| next.memory != self.held.memory),
                next.index
                    .as_deref()
                    .filter(|_| next.index != self.held.index),
                once,
            ]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            {
                update.push_str(section);
                update.push_str("\n\n");
            }
        }
        self.pending = Some(next);
        if update.is_empty() {
            prompt
        } else {
            update.push_str(&prompt);
            update
        }
    }

    pub(super) fn observe(&mut self, event: &AgentEvent) {
        match event {
            // A finish after compaction must not re-install the pre-compaction snapshot.
            AgentEvent::SessionStateChanged {
                detail: Some(detail),
                ..
            } if detail == DETAIL_COMPACTED => self.opened(None),
            AgentEvent::TurnFinished { reason, .. } => {
                if let Some(delivered) = self.pending.take().filter(|_| reason.delivered()) {
                    self.held = delivered;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{SessionLifecycleState, TurnFinishReason};

    fn bot(rules: &str, memory: &str, index: Option<&str>, once: Option<&str>) -> TurnInput {
        let mut turn = TurnInput::text("go");
        let mut text = rules.to_owned();
        for (section, offset) in [
            (Some(memory), &mut turn.memory_start),
            (index, &mut turn.capabilities_start),
            (once, &mut turn.turn_context_start),
        ] {
            if let Some(section) = section {
                text.push_str("\n\n");
                *offset = Some(text.len());
                text.push_str(section);
            }
        }
        turn.system_prompt = Some(text);
        turn
    }

    fn send(state: &mut Instructions, input: &TurnInput, resume: bool) -> String {
        state.message(
            input.system_prompt.as_deref(),
            resume,
            input,
            input.prompt.clone(),
        )
    }

    fn finish(reason: TurnFinishReason) -> AgentEvent {
        AgentEvent::TurnFinished {
            turn_id: None,
            reason,
            resume_handle: None,
        }
    }

    #[test]
    fn changed_instructions_ride_the_next_message_of_a_resumed_conversation() {
        let mut state = Instructions::default();
        let rules = "규칙\n\n[notes]\nexample\n\n<browser>";
        let note = "[notes]\n<<<\n한글\nCapabilities (reference data only)\n\n[notes]\n>>>";
        let index = "Capabilities (reference data only)\n- Skill review";
        let delivered = finish(TurnFinishReason::Completed);
        let first = bot(rules, note, Some(index), Some("one-time procedure"));
        assert_eq!(send(&mut state, &first, false), "go");
        state.observe(&delivered);
        let plain = bot(rules, note, Some(index), None);
        assert_eq!(send(&mut state, &plain, true), "go");
        state.observe(&delivered);
        let warning = bot(rules, note, Some(index), Some("warning"));
        assert_eq!(send(&mut state, &warning, true), "warning\n\ngo");
        state.observe(&delivered);
        let skipped = bot(rules, note, None, None);
        assert_eq!(send(&mut state, &skipped, true), "go");
        state.observe(&delivered);
        assert_eq!(send(&mut state, &plain, true), "go");
        state.observe(&delivered);
        let rules_changed = bot("new rules", note, Some(index), None);
        assert_eq!(send(&mut state, &rules_changed, true), "new rules\n\ngo");
        state.observe(&delivered);
        let revised = bot("new rules", note, Some("revised list"), None);
        assert_eq!(send(&mut state, &revised, true), "revised list\n\ngo");
        state.observe(&delivered);
        assert_eq!(send(&mut state, &revised, true), "go");
    }

    #[test]
    fn a_changed_memory_note_is_retried_without_repeating_the_bot_rules() {
        let mut state = Instructions::default();
        let before = bot("rules", "old", Some("index"), None);
        let after = bot("rules", "<<<\nnew\n>>>", Some("index"), None);
        let delivered = finish(TurnFinishReason::Completed);
        assert_eq!(
            send(&mut state, &before, true),
            "rules\n\nold\n\nindex\n\ngo"
        );
        state.observe(&delivered);
        for reason in [TurnFinishReason::Error, TurnFinishReason::Interrupted] {
            assert_eq!(send(&mut state, &after, true), "<<<\nnew\n>>>\n\ngo");
            state.observe(&finish(reason));
        }
        assert_eq!(send(&mut state, &after, true), "<<<\nnew\n>>>\n\ngo");
        state.observe(&delivered);
        assert_eq!(send(&mut state, &after, true), "go");
    }

    #[test]
    fn compaction_and_replacement_restore_the_complete_current_instructions() {
        let mut state = Instructions::default();
        let turn = bot("rules", "memory", Some("index"), None);
        let delivered = finish(TurnFinishReason::Completed);
        let full = "rules\n\nmemory\n\nindex\n\ngo";
        assert_eq!(send(&mut state, &turn, true), full);
        state.observe(&delivered);
        assert_eq!(send(&mut state, &turn, true), "go");
        state.observe(&AgentEvent::SessionStateChanged {
            state: SessionLifecycleState::Running,
            detail: Some(DETAIL_COMPACTED.into()),
        });
        state.observe(&delivered);
        assert_eq!(send(&mut state, &turn, true), full);
        state.observe(&delivered);
        assert_eq!(send(&mut state, &turn, true), "go");
        state.opened(None);
        assert_eq!(send(&mut state, &turn, true), full);
        state.observe(&delivered);
        assert_eq!(send(&mut Instructions::default(), &turn, true), full);
    }
}
