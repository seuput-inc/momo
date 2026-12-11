//! A non-stock lane receives worker mail through its own adapter and journal.
use super::*;
use crate::agent::journal::{JournalEntry, SessionMail};
use crate::relock::Relock;
use sha2::{Digest, Sha256};

fn fault(error: impl std::fmt::Display) -> Fault {
    Fault::new("mail_unavailable", error.to_string())
}

fn parts(content: &Value) -> Result<(String, Vec<Value>), Fault> {
    if let Some(text) = content.as_str() {
        return Ok((text.to_owned(), Vec::new()));
    }
    let mut texts = Vec::new();
    let mut images = Vec::new();
    for block in content
        .as_array()
        .ok_or_else(|| fault("Invalid mail content"))?
    {
        match block["type"].as_str() {
            Some("text") => texts.push(
                block["text"]
                    .as_str()
                    .ok_or_else(|| fault("Invalid mail text"))?,
            ),
            Some("image") => images.push(block.clone()),
            _ => return Err(fault("Invalid mail block")),
        }
    }
    Ok((texts.join("\n"), images))
}

impl AgentBackend {
    pub(super) fn mail_store(
        &self,
    ) -> Result<(crate::agent::journal::JournalStore, String), Fault> {
        let id = self
            .resume_handle
            .as_ref()
            .and_then(ResumeHandle::journal_id)
            .ok_or_else(|| fault("The receiving session has no journal yet"))?;
        let store = self
            .effective_registry()
            .journal_store()
            .cloned()
            .ok_or_else(|| fault("The receiving journal is unavailable"))?;
        Ok((store, id))
    }

    /// A passive report enters context on the next turn. The marker travels with that input
    /// into the adapter journal, so a restored lane can distinguish notes that model already saw.
    pub(super) fn include_mail_notes(&mut self, input: &mut TurnInput) {
        let notes = std::mem::take(&mut self.mail_notes);
        let mut prefix = String::new();
        for note in &notes {
            if let Ok((text, images)) = parts(&note.content) {
                prefix.push_str(&format!("[{}]\n{text}\n\n", note.key));
                if let Ok(attachments) =
                    parse_turn_attachments(&json!({"images":images}), self.backend)
                {
                    input.attachments.extend(attachments);
                }
            }
        }
        input.prompt.insert_str(0, &prefix);
    }

    pub(in crate::sidecar) fn restore_mail(
        &mut self,
        restoring_session: bool,
    ) -> Result<(), Fault> {
        let (store, journal) = self.mail_store()?;
        let saved = store.catalog_history(&journal).map_err(fault)?;
        if self.session_tokens == 0 && !saved.usage_records.is_empty() {
            for usage in &saved.usage_records {
                self.record_usage_stats(usage);
            }
            if let Some(msg_usage) = self.context_usage.last_message_usage_json(self.backend)
                && let Some(last) = self
                    .transcript
                    .history
                    .iter_mut()
                    .rev()
                    .find(|m| m["role"] == "assistant")
                && last.get("usage").is_none()
            {
                last["usage"] = msg_usage;
            }
        }
        if restoring_session && let Some(reading) = saved.context_reading() {
            self.context_usage.reading = reading;
        }
        self.mail_notes.clear();
        let mut reports: Vec<_> = saved.mail.values().collect();
        reports.sort_by_key(|m| m.timestamp);

        // Pass 1: strip passive (non-waking) mail note prefixes from user messages first, recording
        // which user message each note rode on so it stays right before that turn instead of dumping at
        // the end, and exposing any waking mail marker that followed it in the same turn input.
        let mut anchors: HashMap<String, String> = HashMap::new();
        let mut empty_users: HashSet<usize> = HashSet::new();
        for mail in reports.iter().filter(|m| !m.wakes_turn()) {
            let marker = format!("[{}]\n", mail.key);
            let body = parts(&mail.content).ok().map(|(text, _)| text);
            for (idx, msg) in self.transcript.history.iter_mut().enumerate() {
                if msg["role"] != "user" {
                    continue;
                }
                let Some(text) = msg
                    .pointer("/content/0/text")
                    .or_else(|| msg.get("content"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                else {
                    continue;
                };
                if !text.contains(&marker) {
                    continue;
                }
                let mut restored = if let Some(body) = &body {
                    let with_blank = format!("{marker}{body}\n\n");
                    if text.contains(&with_blank) {
                        text.replace(&with_blank, "")
                    } else {
                        let with_nl = format!("{marker}{body}\n");
                        if text.contains(&with_nl) {
                            text.replace(&with_nl, "")
                        } else {
                            text.replace(&format!("{marker}{body}"), "")
                        }
                    }
                } else {
                    text.clone()
                };
                if restored == text && text.starts_with(&marker) {
                    restored = String::new();
                }
                if restored != text {
                    if restored.trim().is_empty() {
                        if mail.is_silent() {
                            empty_users.insert(idx);
                        } else {
                            *msg = mail.message();
                        }
                    } else {
                        if let Some(entry_id) = msg["entryId"].as_str() {
                            anchors.insert(mail.key.clone(), entry_id.to_owned());
                        }
                        if msg["content"].is_array() {
                            msg["content"][0]["text"] = json!(restored);
                        } else {
                            msg["content"] = json!(restored);
                        }
                    }
                }
            }
        }
        if !empty_users.is_empty() {
            let mut idx = 0usize;
            self.transcript.history.retain(|_| {
                let keep = !empty_users.contains(&idx);
                idx += 1;
                keep
            });
            self.transcript.version += 1;
        }

        // Pass 2: replace waking mail user turns in-place now that leading passive notes are gone.
        for mail in reports.iter().filter(|m| m.wakes_turn()) {
            let marker = format!("[{}]\n", mail.key);
            for msg in &mut self.transcript.history {
                if msg["role"] != "user" {
                    continue;
                }
                let Some(text) = msg
                    .pointer("/content/0/text")
                    .or_else(|| msg.get("content"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                if text.trim_start().starts_with(&marker) {
                    *msg = mail.message();
                }
            }
        }

        // Normalize any restart/retry continuation turns that became exposed after stripping passive notes.
        for msg in &mut self.transcript.history {
            if msg["role"] == "user" {
                let current = std::mem::replace(msg, Value::Null);
                *msg = normalize_continuation_entry(current);
            }
        }

        // Pass 3: place any remaining visible mails in chronological order at their turn boundary.
        for mail in &reports {
            if !mail.is_silent() {
                let anchor = anchors.get(&mail.key).map(String::as_str);
                let position = saved.mail_positions.get(&mail.key).copied();
                self.insert_mail_in_order(mail, anchor, position);
            }
            if !mail.wakes_turn() && !mail.accepted && !mail.is_close_receipt() {
                self.mail_notes.push((*mail).clone());
            }
        }
        Ok(())
    }

    fn insert_mail_in_order(
        &mut self,
        mail: &SessionMail,
        anchor_entry_id: Option<&str>,
        journal_position: Option<usize>,
    ) {
        if self
            .transcript
            .history
            .iter()
            .any(|m| m["entryId"] == mail.key)
        {
            return;
        }
        let message = mail.message();
        let insert_at = if let Some(anchor) = anchor_entry_id
            && let Some(pos) = self
                .transcript
                .history
                .iter()
                .position(|m| m["entryId"].as_str() == Some(anchor))
        {
            pos
        } else if mail.timestamp > 0
            && self
                .transcript
                .history
                .iter()
                .any(|m| m["timestamp"].as_u64().is_some_and(|ts| ts > 0))
        {
            self.transcript
                .history
                .iter()
                .position(|m| {
                    matches!(m["role"].as_str(), Some("user" | "custom"))
                        && m["timestamp"]
                            .as_u64()
                            .is_some_and(|ts| ts > mail.timestamp)
                })
                .unwrap_or(self.transcript.history.len())
        } else if let Some(pos) = journal_position {
            let clamped = pos.min(self.transcript.history.len());
            self.transcript.history[clamped..]
                .iter()
                .position(|m| matches!(m["role"].as_str(), Some("user" | "custom")))
                .map_or(self.transcript.history.len(), |offset| clamped + offset)
        } else {
            self.transcript.history.len()
        };
        self.transcript.history.insert(insert_at, message);
        self.transcript.version += 1;
    }

    // Take worker wakes out of the runnable queue before interrupting, even when disk is full.
    // A failed settlement is retried before the next delivery or prompt, never as a new wake.
    pub(super) fn stop_queued_mail(&mut self, now_ms: u64) {
        self.judge.queue.retain(|item| {
            let request = &item.request;
            if let Some(key) = request["turnId"]
                .as_str()
                .filter(|s| s.starts_with("momo-mail:"))
            {
                self.stopped_mail.push(key.to_owned());
                return false;
            }
            true
        });
        if let Err(error) = self.settle_stopped_mail(now_ms) {
            self.outbox.push(
                json!({"type":"notice","level":"error","code":error.code,"message":error.message}),
            );
        }
    }

    pub(super) fn settle_stopped_mail(&mut self, now_ms: u64) -> Result<(), Fault> {
        if self.stopped_mail.is_empty() {
            return Ok(());
        }
        let (store, journal) = self.mail_store()?;
        store
            .append_entry(
                &journal,
                &JournalEntry::Metadata {
                    seq: 0,
                    timestamp_ms: now_ms,
                    key: "momo-folded-mail".into(),
                    value: serde_json::to_string(&self.stopped_mail).map_err(fault)?,
                },
            )
            .map_err(fault)?;
        self.restore_mail(false)?;
        self.stopped_mail.clear();
        Ok(())
    }

    fn show_mail(&mut self, mail: &SessionMail, emit: bool) {
        if mail.is_silent() {
            return;
        }
        if self
            .transcript
            .history
            .iter()
            .any(|m| m["entryId"] == mail.key)
        {
            return;
        }
        let message = mail.message();
        self.transcript.show_between_turns(message.clone());
        if emit {
            self.outbox
                .push(json!({"type":"message_start","message":message}));
            self.outbox
                .push(json!({"type":"message_end","message":message}));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn receive_mail(
        &mut self,
        request: &Value,
        tab: &str,
        cwd: &str,
        seq: u64,
        generation: u64,
        now_ms: u64,
        inbox: mpsc::UnboundedSender<super::super::lane::Msg>,
    ) -> Result<DispatchOutcome, Fault> {
        self.settle_stopped_mail(now_ms)?;
        let item = request["type"] == "agent_control_item_mail";
        let normalized;
        let request = if item {
            let session = &self
                .resume_handle
                .as_ref()
                .ok_or_else(|| fault("Missing receiving session"))?
                .native_id;
            let id = request["key"]
                .as_str()
                .ok_or_else(|| fault("Missing item-mail key"))?;
            let message = request["message"]
                .as_str()
                .ok_or_else(|| fault("Missing item message"))?;
            let granted = crate::agentctl::service::native_lane(tab, self.backend, Some(session))
                .is_some_and(|(ctl, _)| {
                    request["session"].as_str() == Some(session.as_str())
                        && ctl.permits_item_mail(
                            request["item"].as_str().unwrap_or(""),
                            request["generation"].as_u64().unwrap_or(0),
                            session,
                            None,
                            id,
                            &crate::sha256_hex(message.as_bytes()),
                        )
                });
            if !granted {
                return Err(fault("This worker no longer holds the item mail."));
            }
            normalized = json!({"id":request["id"], "key":id,"details":{"id":format!("item-mail:{id}"),"itemSession":session},"content":message,"triggerTurn":true});
            &normalized
        } else {
            request
        };
        let details = &request["details"];
        // Scoped wakes belong to agent_turn_scope, which binds the restriction to its turn.
        if details.get("turnScope").is_some() {
            return Err(fault("Scoped wakes must use the scoped turn command"));
        }
        let id = details["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| fault("Missing report id"))?;
        if (!item && id.starts_with("item-mail:")) || details.get("peerBotHome").is_some() {
            return Err(fault(
                "This mail requires a verified item or paired bot home",
            ));
        }
        let session = self.resume_handle.as_ref().map(|h| h.native_id.as_str());
        if let Some(recipient) = details.get("quotaRecipient")
            && (session.is_none()
                || recipient["sessionPath"].as_str() != session
                || recipient["sessionId"].as_str() != session)
        {
            return Err(fault("The receiving session changed before mail delivery"));
        }
        let item_session = details.get("itemSession");
        if let Some(target) = item_session
            && (session.is_none() || target.as_str() != session)
        {
            return Err(fault("The report belongs to another item session"));
        }
        let (text, images) = parts(&request["content"])?;
        let wake = request["triggerTurn"]
            .as_bool()
            .ok_or_else(|| fault("Missing mail delivery mode"))?;
        if text.is_empty() && images.is_empty() {
            return Err(fault("Empty report"));
        }
        parse_turn_attachments(&json!({"images": images}), self.backend)?;
        let (store, journal) = self.mail_store()?;
        if !store.exists(&journal).map_err(fault)? {
            let mut header = crate::agent::journal::JournalHeader::new(&journal, self.backend);
            header.cwd = Some(cwd.into());
            header.model.clone_from(&self.model);
            if let Some(account) = &self.account_id {
                header.metadata.insert("accountId".into(), account.clone());
            }
            store.create_if_absent(&header).map_err(fault)?;
        }
        let saved = store.catalog_history(&journal).map_err(fault)?;
        let key = format!("momo-mail:{}", crate::hex(&Sha256::digest(id.as_bytes())));
        let prior = saved.mail.get(&key);
        let mail = SessionMail {
            key: key.clone(),
            details: details.clone(),
            content: request["content"].clone(),
            wake,
            folded: false,
            timestamp: now_ms,
            accepted: false,
        };
        let mail = match prior {
            Some(prior) => prior,
            None => {
                store
                    .append_entry(&journal, &mail.entry().map_err(fault)?)
                    .map_err(fault)?;
                &mail
            }
        };
        if mail.details != *details || mail.content != request["content"] || mail.wake != wake {
            return Err(fault("This report id already names another report"));
        }
        self.show_mail(mail, true);
        let journaled = !mail.wakes_turn() || mail.accepted;
        let mut duplicate = prior.is_some();
        if !wake
            && prior.is_none()
            && !mail.is_close_receipt()
            && !self.mail_notes.iter().any(|m| m.key == key)
        {
            self.mail_notes.push(mail.clone());
        }
        if !journaled {
            let running = self.turn_state.relock();
            let already_running =
                running.active_turn_in_flight && running.active_turn_id.as_ref() == Some(&key);
            drop(running);
            let queued = self
                .judge
                .queue
                .iter()
                .any(|item| item.request["turnId"] == key);
            if !already_running && !queued {
                let prompt = json!({"type":"prompt", "turnId":key, "message":format!("[{key}]\n{text}"), "images":images});
                if self.active_turn_in_flight() || self.is_streaming() || self.judge.waiting() {
                    self.judge.queue.push_back(super::QueuedPrompt {
                        seq,
                        request: prompt,
                        queued_at: None,
                    });
                } else {
                    self.dispatch_request(
                        &prompt, tab, cwd, seq, generation, now_ms, inbox, &mut None, true,
                    )?;
                }
                duplicate = false;
            }
        }
        let mut result = json!({"duplicate":duplicate,"journaled":journaled});
        if item {
            result["key"] = request["key"].clone();
        }
        if let Some(target) = item_session {
            result["itemSession"] = target.clone();
        }
        Ok(DispatchOutcome::Immediate(
            json!({"type":"response","id":request["id"],"command": if item { "agent_control_item_mail" } else { "agent_control_mail" },"success":true,"data":result}),
        ))
    }
}

pub(super) fn has_marker(history: &[Value], marker: &str) -> bool {
    history
        .iter()
        .filter(|entry| entry["role"] == "user")
        .any(|entry| {
            let found = |s: &str| s.contains(marker);
            match &entry["content"] {
                Value::String(text) => found(text),
                Value::Array(parts) => parts
                    .iter()
                    .any(|part| part["text"].as_str().is_some_and(found)),
                _ => false,
            }
        })
}
