//! The native admission queue contains both user input and internal worker wakes.
//! Only entries admitted from the composer have a row and accept queue commands.
use super::{AgentBackend, DispatchOutcome, TurnInput, parse_turn_attachments};
use crate::server::Fault;
use serde_json::{Value, json};

pub(in crate::sidecar) struct QueuedPrompt {
    pub seq: u64,
    pub request: Value,
    pub queued_at: Option<u64>,
}

impl QueuedPrompt {
    pub(in crate::sidecar) fn id(&self) -> String {
        format!("native-{}-{}", self.queued_at.unwrap_or_default(), self.seq)
    }

    pub(in crate::sidecar) fn steering(&self) -> bool {
        self.request["streamingBehavior"] == "steer"
    }

    /// Another session's report or a group's question, not a message of the person's.
    pub(super) fn is_mail(&self) -> bool {
        self.request["turnId"]
            .as_str()
            .is_some_and(|id| id.starts_with("momo-mail:"))
    }

    fn lane(&self) -> &'static str {
        if self.steering() {
            "steering"
        } else {
            "followUp"
        }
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
    /// Single-request transports can only accept new input after the current request finishes.
    /// Keep instructions ahead of ordinary follow-ups, in arrival order even if acknowledgements cross.
    pub(in crate::sidecar) fn enqueue_instruction(
        &mut self,
        mut request: Value,
        seq: u64,
        now_ms: u64,
    ) {
        request["type"] = json!("prompt");
        request["streamingBehavior"] = json!("steer");
        let mut item = QueuedPrompt {
            seq,
            request,
            queued_at: Some(now_ms),
        };
        if let Some(original) = self.promoting.get(&seq) {
            item.seq = original.seq;
            item.queued_at = original.queued_at;
        }
        self.insert_in_order(item);
        self.yield_to_instruction();
    }

    /// The adapter confirms ownership of the prompt and checks for permissions
    /// still in transit. Never let a delayed cancel cross into a newer turn.
    pub(super) fn interrupt_for_instruction(&self) -> bool {
        let generation = self.current_turn_gen();
        if self.waits_on_person()
            || self.judge.waiting()
            || self.judge.booting
            || !self.active_turn_in_flight()
            || self.compacts_on_request()
            || !self.turn_observer.can_interrupt_for_steer(generation)
        {
            return false;
        }
        let Some(active) = &self.active else {
            return false;
        };
        let Ok(session) = active.session.try_lock() else {
            return false;
        };
        active.adapter.interrupt_for_steer(&session, generation)
    }

    /// Retry an instruction that raced startup or an approval.
    pub(super) fn yield_to_instruction(&mut self) {
        if self.judge.queue.front().is_some_and(QueuedPrompt::steering)
            && self.interrupt_for_instruction()
        {
            self.turn_observer.request_cancel();
        }
    }

    fn insert_in_order(&mut self, item: QueuedPrompt) {
        let key = |prompt: &QueuedPrompt| (!prompt.steering(), prompt.seq);
        let at = self
            .judge
            .queue
            .iter()
            .position(|other| key(other) > key(&item))
            .unwrap_or(self.judge.queue.len());
        self.judge.queue.insert(at, item);
        self.queue_changed();
    }

    /// Before dispatch, the provider has not received the initial prompt yet.
    /// Send the instructions together, preserving the individual messages in the transcript.
    pub(super) fn include_instructions(&mut self, input: &mut TurnInput, tab: &str, now_ms: u64) {
        let session = self
            .resume_handle
            .as_ref()
            .map_or(tab, |h| h.native_id.as_str());
        let mut changed = false;
        while let Some(item) = self.judge.queue.front().filter(|item| item.steering()) {
            // A queued instruction passed validation on entry. If the backend changed meanwhile,
            // leave an incompatible attachment in place for normal dispatch to report.
            let Ok(attachments) = parse_turn_attachments(&item.request, self.backend) else {
                break;
            };
            let text = item.request["message"].as_str().unwrap_or_default();
            self.transcript.record_user_message(
                session,
                text,
                &attachments,
                input.turn_gen,
                item.queued_at.unwrap_or(now_ms),
            );
            if !text.is_empty() {
                input.prompt.push_str("\n\n");
                input.prompt.push_str(text);
            }
            input.attachments.extend(attachments);
            self.judge.queue.pop_front();
            changed = true;
        }
        if changed {
            self.queue_changed();
        }
    }

    fn queue_lanes(&self, row: impl Fn(&QueuedPrompt) -> Option<Value>) -> Value {
        let mut steering = Vec::new();
        let mut follow_up = Vec::new();
        for item in &self.judge.queue {
            if let Some(entry) = row(item) {
                if item.steering() {
                    steering.push(entry);
                } else {
                    follow_up.push(entry);
                }
            }
        }
        json!({"steering":steering, "followUp":follow_up})
    }

    pub(in crate::sidecar) fn queue_snapshot(&self) -> Value {
        self.queue_lanes(QueuedPrompt::row)
    }

    pub(super) fn withdraw_queue(&mut self) -> Value {
        let restored = self.queue_lanes(|item| {
            let mut entry = json!({"text":item.request["message"]});
            if let Some(images) = item.request.get("images") {
                entry["images"] = images.clone();
            }
            Some(entry)
        });
        if !self.judge.queue.is_empty() {
            self.judge.queue.clear();
            self.queue_changed();
        }
        restored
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
        self.insert_in_order(item);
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
                    Some(lane @ ("followUp" | "steering")) => self
                        .judge
                        .queue
                        .retain(|item| item.queued_at.is_none() || item.lane() != lane),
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
            // ↑ in an empty composer: take the last instruction first, then the last follow-up.
            "dequeue" => {
                let popped = self
                    .judge
                    .queue
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| item.queued_at.is_some())
                    .max_by_key(|(index, item)| (item.steering(), *index))
                    .map(|(index, _)| index)
                    .and_then(|index| self.judge.queue.remove(index));
                match popped {
                    Some(item) => {
                        self.queue_changed();
                        json!({
                            "text": item.request["message"].as_str().unwrap_or_default(),
                            "images": item.request["images"].as_array().cloned().unwrap_or_default(),
                            "mode": item.lane(),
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
