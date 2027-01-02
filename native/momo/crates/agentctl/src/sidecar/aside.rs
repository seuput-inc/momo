//! Another session's message to a tab on another backend while it works (`agent_control_aside`, `momo_session_send`).
//!
//! omp hands such a message to stock as an aside, read at its next step boundary together with every other one waiting.
//! A provider CLI or a direct API has no step boundary Momo can reach into without cutting its run, so the lane keeps
//! them here, answers the sender at once, and when the turn ends hands every waiting one over together as one prompt
//! (`Lane::start_next_prompt`), ahead of the person's queued follow-ups. Like omp's asides they sit in no queue the
//! person sees, and a Stop drops them with the turn they waited for.

use std::collections::VecDeque;

use serde_json::{Value, json};

/// How many delivered asides are remembered against a resend of the same message.
const RECENT: usize = 32;

#[derive(Default)]
pub(super) struct Asides {
    waiting: Vec<Aside>,
    /// Keys of asides already handed over, newest last: a resend of one of them is acknowledged and dropped.
    recent: VecDeque<String>,
}

struct Aside {
    key: String,
    message: String,
    images: Vec<Value>,
}

/// What [`Asides::admit`] did with a message.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Admitted {
    Waiting,
    Duplicate,
}

impl Asides {
    /// The key a message is told apart by: the sender's `requestId` when it names one, else the message itself, which
    /// carries its `[momo request …]` / `[momo dispatch …]` mark (omp's aside keys by the text too).
    pub(super) fn key(request: &Value) -> String {
        match request.get("requestId").and_then(Value::as_str) {
            Some(id) if !id.trim().is_empty() => format!("request:{}", id.trim()),
            _ => format!(
                "aside:{}",
                request
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            ),
        }
    }

    /// Whether a message with this key was already taken (waiting or handed over).
    pub(super) fn seen(&self, key: &str) -> bool {
        self.waiting.iter().any(|aside| aside.key == key) || self.recent.iter().any(|k| k == key)
    }

    /// Keeps a message until the running turn ends.
    pub(super) fn admit(&mut self, key: String, message: String, images: Vec<Value>) -> Admitted {
        if self.seen(&key) {
            return Admitted::Duplicate;
        }
        self.waiting.push(Aside {
            key,
            message,
            images,
        });
        Admitted::Waiting
    }

    /// Notes a message handed over at once (the session was idle), so a resend is not run again.
    pub(super) fn delivered(&mut self, key: String) {
        self.remember(key);
    }

    fn remember(&mut self, key: String) {
        if self.recent.len() == RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(key);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.waiting.len()
    }

    pub(super) fn request_marks(&self) -> impl Iterator<Item = String> {
        use crate::agentctl::service::wrap::{parse_agent_message, request_mark};
        self.waiting.iter().filter_map(|aside| {
            let wrapped = parse_agent_message(&aside.message)?;
            let id = wrapped
                .body
                .lines()
                .next_back()?
                .strip_prefix("[momo request ")?
                .strip_suffix(']')?;
            Some(request_mark(id))
        })
    }

    /// Drops every waiting aside (a Stop, a stopped lane): nothing of them runs.
    pub(super) fn clear(&mut self) {
        self.waiting.clear();
    }

    /// Every waiting aside as one `prompt` request, in arrival order: their messages one after another (each keeps its
    /// own `<momo-agent-message>` envelope and attachment paths), their pictures together.
    pub(super) fn take_prompt(&mut self) -> Option<Value> {
        if self.waiting.is_empty() {
            return None;
        }
        let waiting = std::mem::take(&mut self.waiting);
        let mut messages = Vec::with_capacity(waiting.len());
        let mut images = Vec::new();
        for aside in waiting {
            messages.push(aside.message);
            images.extend(aside.images);
            self.remember(aside.key);
        }
        // This private queue contains only agent-control messages. Bind
        // the accepted checkpoint to the complete batch, including order.
        let message = messages.join("\n\n");
        let mut prompt = json!({ "type": "prompt", "message": message,
            "turnId": crate::agent::journal::dispatch_turn_id(&message) });
        if !images.is_empty() {
            prompt["images"] = Value::Array(images);
        }
        Some(prompt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_asides_are_handed_over_together_in_order_and_once() {
        let mut asides = Asides::default();
        let first = json!({"message": "<momo-agent-message>one</momo-agent-message>"});
        let second = json!({"message": "two", "requestId": "r-2"});
        assert_eq!(
            asides.admit(Asides::key(&first), "one".into(), vec![]),
            Admitted::Waiting
        );
        assert_eq!(
            asides.admit(
                Asides::key(&second),
                "two".into(),
                vec![json!({"type":"image","mimeType":"image/png","data":"AQ=="})]
            ),
            Admitted::Waiting
        );
        assert_eq!(
            asides.admit(Asides::key(&second), "two again".into(), vec![]),
            Admitted::Duplicate
        );
        assert_eq!(asides.len(), 2);
        let prompt = asides.take_prompt().unwrap();
        assert_eq!(prompt["type"], "prompt");
        assert_eq!(prompt["message"], "one\n\ntwo");
        assert_eq!(
            prompt["turnId"],
            crate::agent::journal::dispatch_turn_id("one\n\ntwo")
        );
        assert_eq!(prompt["images"].as_array().unwrap().len(), 1);
        assert!(asides.is_empty() && asides.take_prompt().is_none());
        // A resend after the handover is still known.
        assert!(asides.seen(&Asides::key(&first)));
        assert_eq!(
            asides.admit(Asides::key(&first), "one".into(), vec![]),
            Admitted::Duplicate
        );
    }

    #[test]
    fn recent_keys_are_bounded() {
        let mut asides = Asides::default();
        for n in 0..=RECENT {
            asides.delivered(format!("k{n}"));
        }
        assert!(!asides.seen("k0"));
        assert!(asides.seen(&format!("k{RECENT}")));
    }
}
