//! The native admission queue contains both user input and internal worker wakes.
//! Only entries admitted from the composer have a row and accept queue commands.
use super::{AgentBackend, DispatchOutcome};
use crate::server::Fault;
use serde_json::{Value, json};

pub(in crate::sidecar) struct QueuedPrompt {
    pub seq: u64,
    pub request: Value,
    pub queued_at: Option<u64>,
}

impl QueuedPrompt {
    fn id(&self) -> String {
        format!("native-{}-{}", self.queued_at.unwrap_or_default(), self.seq)
    }

    fn row(&self) -> Option<Value> {
        let timestamp = self.queued_at?;
        let text = self.request["message"].as_str().unwrap_or_default();
        Some(json!({
            "id":self.id(), "text":text, "editable":!text.is_empty(), "timestamp":timestamp,
            "images":self.request["images"].as_array().map(Vec::as_slice).unwrap_or_default(),
        }))
    }
}

impl AgentBackend {
    pub(in crate::sidecar) fn queue_snapshot(&self) -> Value {
        let rows: Vec<_> = self
            .judge
            .queue
            .iter()
            .filter_map(QueuedPrompt::row)
            .collect();
        json!({"steering":[], "followUp":rows})
    }

    pub(in crate::sidecar) fn queue_changed(&mut self) {
        let mut frame = self.queue_snapshot();
        frame["type"] = json!("queue_update");
        self.outbox.push(frame);
    }

    /// A refused promotion returns the exact request (including attachments) to its original place.
    pub(in crate::sidecar) fn settle_promotion(
        &mut self,
        seq: u64,
        result: &mut Result<Value, Fault>,
    ) -> bool {
        let Some(item) = self.promoting.remove(&seq) else {
            return false;
        };
        if let Ok(response) = result {
            response["command"] = json!("queue_move");
            if response["success"] == true {
                response["data"] = json!({"lane":"steering","index":0});
                return false;
            }
        }
        let index = self
            .judge
            .queue
            .iter()
            .position(|queued| queued.seq > item.seq)
            .unwrap_or(self.judge.queue.len());
        self.judge.queue.insert(index, item);
        self.queue_changed();
        true
    }

    pub(super) fn queued_position(&self, command: &Value) -> Result<usize, Fault> {
        let id = command["queueId"].as_str().unwrap_or_default();
        self.judge
            .queue
            .iter()
            .position(|item| item.queued_at.is_some() && item.id() == id)
            .ok_or_else(|| Fault::new("queue_error", "The message is no longer queued"))
    }

    pub(super) fn queue_command(
        &mut self,
        command: &Value,
        req_id: &str,
    ) -> Result<DispatchOutcome, Fault> {
        let kind = command["type"].as_str().unwrap_or_default();
        let data = match kind {
            "get_queue" => self.queue_snapshot(),
            "queue_remove" => {
                let removed = self
                    .queued_position(command)
                    .ok()
                    .and_then(|index| self.judge.queue.remove(index))
                    .is_some();
                if removed {
                    self.queue_changed();
                }
                json!({"removed":removed})
            }
            "queue_clear" => {
                let before = self.judge.queue.len();
                match command.get("lane").and_then(Value::as_str) {
                    None if command.get("lane").is_none() => {
                        self.judge.queue.retain(|item| item.queued_at.is_none())
                    }
                    Some("followUp") => self.judge.queue.retain(|item| item.queued_at.is_none()),
                    Some("steering") => (),
                    _ => return Err(Fault::new("queue_error", "Invalid queue lane")),
                }
                let removed = before - self.judge.queue.len();
                if removed != 0 {
                    self.queue_changed();
                }
                json!({"removed":removed})
            }
            // The composer's edit of a queued message: its text changes in place, its attachments stay.
            "queue_edit" => {
                let Some(text) = command["text"].as_str() else {
                    return Err(Fault::new("queue_error", "text must be a string"));
                };
                let index = self.queued_position(command)?;
                let item = &mut self.judge.queue[index];
                let has_images = item.request["images"]
                    .as_array()
                    .is_some_and(|images| !images.is_empty());
                if text.trim().is_empty() && !has_images {
                    return Err(Fault::new(
                        "queue_error",
                        "A queued message needs text or an attachment",
                    ));
                }
                if item.request["message"].as_str() != Some(text) {
                    item.request["message"] = json!(text);
                    self.queue_changed();
                }
                json!({"updated":true})
            }
            // ↑ in an empty composer (TUI dequeue): the newest message the person queued comes back to it, unsent.
            "dequeue" => {
                let popped = self
                    .judge
                    .queue
                    .iter()
                    .rposition(|item| item.queued_at.is_some())
                    .and_then(|index| self.judge.queue.remove(index));
                match popped {
                    Some(item) => {
                        self.queue_changed();
                        json!({
                            "text": item.request["message"].as_str().unwrap_or_default(),
                            "images": item.request["images"].as_array().cloned().unwrap_or_default(),
                            "mode": "followUp",
                        })
                    }
                    None => Value::Null,
                }
            }
            _ => unreachable!(),
        };
        Ok(DispatchOutcome::Immediate(
            json!({"id":req_id, "type":"response", "command":kind, "success":true, "data":data}),
        ))
    }
}
