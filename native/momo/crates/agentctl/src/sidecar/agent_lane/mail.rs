//! A non-stock lane receives worker mail through its own adapter and journal.
use super::*;
use crate::agent::attachments::{self, InlineImageSet, InlineMedia};
use crate::agent::journal::{JournalEntry, SessionMail};
use crate::agentctl::journal::attachments::AttachmentStore;
use crate::relock::Relock;
use sha2::{Digest, Sha256};
use std::ops::Range;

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

/// Prefix budget, including the receipts that prevent another delivery after a restart.
/// The waking message has first claim. Never shorten the person's own words.
const MAIL_BYTES: usize = 32 * 1024;

/// How long queued mail waits at most for a post of the owner's that should go first. One that cannot go in (its
/// account must sign in) never keeps the reports from the chat.
const HOLD_MAIL_MS: u64 = 30_000;

/// What a queued mail is to the queue (`request["mail"]`): a finished worker's report, or a group's question.
const REPORT: &str = "report";
/// What a report's receipt adds before and after it, at most.
const RECEIPT: usize = 256;
const ROOM: &str = "room";

fn queued_as(details: &Value) -> Option<&'static str> {
    if ["roomAsk", "roomAway"]
        .iter()
        .any(|field| details.get(field).is_some())
    {
        Some(ROOM)
    } else {
        // Only what its sender marked as finished: any other report may need an answer of its own.
        let failed = |checks: &Vec<Value>| checks.iter().any(|check| check["passed"] == false);
        (details["kind"] == "done"
            && details["result"] == "ok"
            && !details["checks"].as_array().is_some_and(failed))
        .then_some(REPORT)
    }
}

pub(super) struct RosterReceipt {
    mail: String,
    version: String,
}

fn roster_range(text: &str, details: &Value) -> Option<Range<usize>> {
    let roster = &details["roomRoster"];
    let start = usize::try_from(roster["start"].as_u64()?).ok()?;
    let end = usize::try_from(roster["end"].as_u64()?).ok()?;
    (text.get(start..end)?.starts_with("Members:\n- ") && text[..start].ends_with("\n\n"))
        .then_some(start..end)
}

/// In a long room wake reserve the roster before taking the two excerpts.
/// Derive its new offset from the original, never by matching owner text.
fn room_head(text: &str, range: &Range<usize>) -> usize {
    let room = MAIL_BYTES.saturating_sub(range.len()) / 3;
    text.floor_char_boundary((range.start - 2).min(MAIL_BYTES / 4).min(room))
}

fn priority(note: &SessionMail) -> bool {
    if !matches!(note.details["kind"].as_str(), Some("note" | "progress")) {
        return true;
    }
    let verdict = crate::agent::journal::review_verdict;
    note.details["text"].as_str().is_some_and(verdict)
        || note.content.as_str().is_some_and(verdict)
        || note.content.as_array().is_some_and(|blocks| {
            blocks
                .iter()
                .any(|b| b["text"].as_str().is_some_and(verdict))
        })
}

fn mail_images(images: Vec<Value>, backend: BackendId) -> Result<Vec<TurnAttachment>, Fault> {
    // A journal or outbox written before the sender-side limit can hold arbitrarily many.
    let mut parsed = Vec::new();
    for chunk in images.chunks(InlineMedia::TURN_LIMIT.count) {
        parsed.extend(parse_turn_attachments(&json!({"images":chunk}), backend)?);
    }
    Ok(parsed)
}

/// Keep the acceptance key on its own line. Earlier readers cannot expand an
/// external receipt, so every prefix must delimit the following user request.
fn prefix(key: &str, body: &str, references: &str) -> String {
    format!("[{key}]\n{body}{references}\n[/{key}]\n\n")
}

/// Only an accepted wake can identify a report turn. Match every folded
/// receipt before it in full. A prefix on a person's turn is never enough.
pub(crate) fn accepted_report(
    text: &str,
    head: &str,
    mail: &BTreeMap<String, SessionMail>,
) -> bool {
    let mut rest = text;
    let mut seen = HashSet::new();
    while let Some((key, body)) = rest.strip_prefix('[').and_then(|s| s.split_once("]\n")) {
        let Some(note) = mail.get(key) else {
            return false;
        };
        let Some(id) = note.details["id"].as_str() else {
            return false;
        };
        if !note.wake
            || !note.accepted
            || queued_as(&note.details) != Some(REPORT)
            || key.strip_prefix("momo-mail:") != Some(crate::sha256_hex(id.as_bytes()).as_str())
            || !seen.insert(key)
        {
            return false;
        }
        let Ok((original, images)) = parts(&note.content) else {
            return false;
        };
        if !images.is_empty() {
            return false;
        }
        if key == head {
            return note.wakes_turn() && body == original;
        }
        let Some(next) = rest.strip_prefix(&prefix(key, &original, "")) else {
            return false;
        };
        if !note.folded {
            return false;
        }
        rest = next;
    }
    false
}

// Roll both back together if a report cannot fit its receipt in the text budget.
#[derive(Clone, Default)]
struct PictureBudget {
    inline: InlineMedia,
    seen: InlineImageSet,
}

struct BatchNote {
    position: usize,
    text: String,
    minimum: String,
    stale: bool,
    images: Vec<TurnAttachment>,
}

impl BatchNote {
    fn extra(&self) -> usize {
        self.text.len().saturating_sub(self.minimum.len())
    }
}

impl AgentBackend {
    /// Only change the model input at the start of the actual turn. Queued
    /// wakes, display rows and idempotent journal retries keep the full mail.
    pub(super) fn prepare_roster(
        &self,
        input: &mut TurnInput,
        previous: Option<&RosterReceipt>,
    ) -> Option<RosterReceipt> {
        let key = self.turn_state.relock().active_turn_id.clone()?;
        if !key.starts_with("momo-mail:") {
            return None;
        }
        let marker = format!("[{key}]\n");
        let content = input.prompt.strip_prefix(&marker)?;
        let row = self
            .transcript
            .history
            .iter()
            .rev()
            .find(|row| row["customType"] == "momo.mail" && row["entryId"] == key)?;
        let details = &row["details"];
        let session = &self.resume_handle.as_ref()?.native_id;
        let ask = details.get("roomAsk").or_else(|| details.get("roomAway"))?;
        let room = ask["room"].as_str().filter(|room| !room.is_empty())?;
        if details["itemSession"] != *session
            || details["from"] != "momo"
            || details["kind"] != "question"
            || ask["bot"] != self.bot.as_ref()?.id
        {
            return None;
        }
        let roster = &details["roomRoster"];
        let original = row["content"].as_str().or_else(|| {
            row["content"]
                .as_array()?
                .iter()
                .find_map(|block| block["text"].as_str())
        })?;
        let range = roster_range(original, details)?;
        let body = &original[range.clone()];
        let start = if content.starts_with(&original[..range.end]) {
            range.start
        } else {
            let head = room_head(original, &range);
            if !content.starts_with(&original[..head]) || !content[head..].starts_with("\n\n") {
                return None;
            }
            head + 2
        };
        let end = start + body.len();
        if content.get(start..end) != Some(body) {
            return None;
        }
        let version = crate::sha256_hex(
            &serde_json::to_vec(&(
                roster["version"].as_str().filter(|s| !s.is_empty())?,
                room,
                &ask["bot"],
                session,
                self.backend,
                &self.account_id,
                self.approval_setting_value(),
                body,
            ))
            .ok()?,
        );
        let mail = details["id"].as_str()?.to_owned();
        if previous.is_some_and(|held| held.version == version && roster["previous"] == held.mail) {
            input.abbreviate_roster(marker.len() + start..marker.len() + end);
        }
        Some(RosterReceipt { mail, version })
    }

    /// Stock blocks carry bytes, not paths on the receiving computer. Reuse the attachment
    /// store, refreshing its grace period even on a restored turn or a paired delivery.
    fn keep_mail_file(&self, bytes: Vec<u8>) -> Result<PathBuf, Fault> {
        let dir = self.accounts().user_data().join("agent-attachments");
        let name = AttachmentStore::new(Some(dir.clone()))
            .put_now(&Arc::new(bytes))
            .map_err(fault)?;
        Ok(dir.join(name))
    }

    /// Only for a single decision or list of paths larger than the entire batch.
    /// Keep both ends (including the verdict) and a readable copy of the complete report.
    fn oversized_report(
        &self,
        text: &str,
        mail: &SessionMail,
        budget: Option<usize>,
    ) -> Result<String, Fault> {
        let (store, journal) = self.mail_store()?;
        let digest = if store.exists(&journal).map_err(fault)? {
            store
                .mail_report_digest(&journal, &mail.key)
                .map_err(fault)?
        } else {
            None
        };
        let dir = self.accounts().user_data().join("agent-attachments");
        let path = AttachmentStore::new(Some(dir))
            .put_report(
                text,
                mail.details["id"].as_str().unwrap_or(&mail.key),
                &journal,
                digest.as_deref(),
            )
            .map_err(fault)?;
        let link = format!("\n[Full report: {}]\n", path.display());
        if let Some(budget) = budget
            && let Some(range) = roster_range(text, &mail.details)
        {
            let head = &text[..room_head(text, &range)];
            let roster = &text[range.clone()];
            if let Some(left) = budget.checked_sub(head.len() + 2 + roster.len() + link.len()) {
                let tail = &text[range.end..];
                let from = tail.len().saturating_sub(left.min(MAIL_BYTES / 4));
                let tail = &tail[tail.ceil_char_boundary(from)..];
                return Ok(format!("{head}\n\n{roster}{link}{tail}"));
            }
        }
        let head = &text[..text.floor_char_boundary(MAIL_BYTES / 4)];
        let tail = &text[text.ceil_char_boundary(text.len() - MAIL_BYTES / 4)..];
        Ok(format!("{head}{link}{tail}"))
    }

    fn limit_pictures(
        &self,
        pictures: Vec<TurnAttachment>,
        budget: &mut PictureBudget,
    ) -> Result<(Vec<TurnAttachment>, String), Fault> {
        let mut inline = Vec::new();
        let mut references = String::new();
        for image in pictures {
            if self.backend == BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity)
                && !budget.seen.insert(&image)
            {
                continue;
            }
            if budget
                .inline
                .admit(attachments::decoded_len(&image), InlineMedia::TURN_LIMIT)
            {
                inline.push(image);
            } else {
                let path = self.keep_mail_file(attachments::decoded(&image).map_err(fault)?)?;
                references.push_str(&format!("\nAttached: {}", path.display()));
            }
        }
        Ok((inline, references))
    }

    fn batch_note(
        &self,
        note: &SessionMail,
        position: usize,
        important: bool,
        budget: &mut PictureBudget,
    ) -> Result<BatchNote, Fault> {
        let mut expanded;
        let note = if note
            .content
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(AgentTranscriptBridge::saved_picture))
        {
            expanded = note.clone();
            self.mail_store()?
                .0
                .expand_mail(&mut expanded)
                .map_err(fault)?;
            &expanded
        } else {
            note
        };
        let (body, blocks) = parts(&note.content)?;
        let pictures = mail_images(blocks, self.backend)?;
        let (images, refs) = self.limit_pictures(pictures, budget)?;
        let mut text = prefix(&note.key, &body, &refs);
        // Reserve every decision in full before spending anything on optional text.
        // A quiet report still needs its receipt and every file path, even when shortened.
        let mut minimum = if important {
            text.clone()
        } else {
            let paths = body
                .lines()
                .filter(|s| s.starts_with("Attached: "))
                .collect::<Vec<_>>()
                .join("\n");
            prefix(&note.key, &paths, &refs)
        };
        if minimum.len() > MAIL_BYTES {
            let summary = self.oversized_report(&format!("{body}{refs}"), note, None)?;
            text = prefix(&note.key, &summary, "");
            minimum.clone_from(&text);
        }
        Ok(BatchNote {
            position,
            text,
            minimum,
            stale: false,
            images,
        })
    }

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

    fn mail_store_for_write(
        &self,
        cwd: &str,
    ) -> Result<(crate::agent::journal::JournalStore, String), Fault> {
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
        Ok((store, journal))
    }

    /// A passive report enters context on the next turn. The marker travels with that input
    /// into the adapter journal, so a restored lane can distinguish notes that model already saw.
    pub(super) fn include_mail_notes(&mut self, input: &mut TurnInput) {
        // Only this input's wake and the notes that fit its budget may be retried.
        self.turn_mail = (input.turn_gen, Vec::new());
        if let Some(id) = input
            .turn_id
            .as_ref()
            .filter(|id| id.starts_with("momo-mail:"))
        {
            self.turn_mail.1.push(id.clone());
        }
        self.fold_reports(input);
        if self.mail_notes.is_empty() {
            return;
        }
        // The current request (including a wake) already has first claim on both budgets.
        let mut used = PictureBudget::default();
        if self.backend == BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity) {
            input.attachments.retain(|image| used.seen.insert(image));
        }
        used.inline = InlineMedia::images(&input.attachments);
        let mut room = if input
            .turn_id
            .as_deref()
            .is_some_and(|id| id.starts_with("momo-mail:"))
        {
            MAIL_BYTES.saturating_sub(input.full_prompt_len())
        } else {
            MAIL_BYTES
        };
        let mut notes = std::mem::take(&mut self.mail_notes);
        notes.sort_by_key(|m| m.timestamp);
        let mut order: Vec<_> = notes
            .into_iter()
            .enumerate()
            .rev()
            .map(|(i, note)| (i, priority(&note), note))
            .collect();
        order.sort_by_key(|(_, important, _)| !important);

        let mut batch = Vec::new();
        let mut seen = HashSet::new();
        let restoring = input.turn_id.as_deref().is_some_and(|id| {
            id.starts_with("momo-restart-turn:") || id.starts_with("momo-retry-turn:")
        });
        for (position, important, note) in order {
            // Before the CLI assigns an id, restore_interrupted includes the
            // original prompt and its pictures. Track the wake only once.
            if restoring && note.wake && input.prompt.contains(&format!("\n[{}]\n", note.key)) {
                self.turn_mail.1.push(note.key);
                continue;
            }
            let mut budget = used.clone();
            let mut prepared = match self.batch_note(&note, position, important, &mut budget) {
                Ok(prepared) => prepared,
                Err(error) => {
                    // No marker: retry the report next turn instead of losing its picture.
                    self.mail_notes.push(note);
                    self.outbox.push(json!({"type":"notice","level":"error","code":error.code,"message":error.message}));
                    continue;
                }
            };
            if prepared.minimum.len() > room {
                // Receipts and files alone can overflow. Keep these pending, including on restart.
                self.mail_notes.push(note);
                continue;
            }
            prepared.stale = !important
                && note.details["kind"] == "progress"
                && note.details["from"]
                    .as_str()
                    .is_some_and(|from| !seen.insert(from.to_owned()));
            room -= prepared.minimum.len();
            used = budget;
            if note.wake {
                self.turn_mail.1.push(note.key);
            }
            batch.push(prepared);
        }

        if batch.iter().map(BatchNote::extra).sum::<usize>() > room {
            for note in &mut batch {
                if note.stale || note.extra() > room {
                    note.text = std::mem::take(&mut note.minimum);
                } else {
                    room -= note.extra();
                }
            }
        }
        // Select by urgency and recency, then deliver text and pictures in matching order.
        batch.sort_by_key(|note| note.position);
        let mut prefix = String::new();
        for note in batch {
            prefix.push_str(&note.text);
            input.attachments.extend(note.images);
        }
        input.prepend_mail(&prefix);
    }

    pub(super) fn defer_rejected_mail(
        &mut self,
        reason: TurnFinishReason,
        turn_gen: u64,
        now_ms: u64,
        frames: &mut Vec<Value>,
    ) -> bool {
        use crate::agent::backends::antigravity::is_unknown_model_key;
        let (generation, keys) = std::mem::take(&mut self.turn_mail);
        if generation != Some(turn_gen)
            || keys.is_empty()
            || self.backend != BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity)
            || reason != TurnFinishReason::Error
            || !self.transcript.running_tools.is_empty()
            || !self.transcript.ended_tools.is_empty()
            || !self.transcript.tool_calls.is_empty()
            || !self.transcript.declared_tools.is_empty()
            || !is_unknown_model_key(self.transcript.failure_message())
        {
            return false;
        }
        self.defer_worker_reports(keys, now_ms)
            .unwrap_or_else(|error| {
                frames.push(json!({
                    "type":"notice","level":"error","code":error.code,"message":error.message
                }));
                false
            })
    }

    fn defer_worker_reports(&mut self, keys: Vec<String>, now_ms: u64) -> Result<bool, Fault> {
        use crate::agentctl::rules::mail::{MailKind, delivery_for};
        let (store, journal) = self.mail_store()?;
        let mut saved = store.catalog_mail(&journal).map_err(fault)?.mail;
        let mut pending = Vec::new();
        for key in keys {
            if let Some(mut report) = saved.remove(&key)
                && report.wake
                && report.accepted
                && report.details["id"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty())
                && report.details["kind"]
                    .as_str()
                    .and_then(MailKind::parse)
                    .is_some_and(|kind| delivery_for(kind).trigger_turn)
            {
                report.defer();
                pending.push(report);
            }
        }
        if pending.is_empty() {
            return Ok(false);
        }
        let keys: Vec<_> = pending.iter().map(|m| &m.key).collect();
        let result = store.append_entry(
            &journal,
            &JournalEntry::Metadata {
                seq: 0,
                timestamp_ms: now_ms,
                key: SessionMail::UNANSWERED.into(),
                value: serde_json::to_string(&keys).map_err(fault)?,
            },
        );
        self.mail_notes.extend(pending);
        result.map_err(fault)?;
        Ok(true)
    }

    pub(in crate::sidecar) fn restore_mail(
        &mut self,
        restoring_session: bool,
    ) -> Result<(), Fault> {
        let (store, journal) = self.mail_store()?;
        let saved = store.catalog_mail(&journal).map_err(fault)?;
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
        if restoring_session && let Some(reading) = saved.context_reading {
            self.context_usage.reading = reading;
        }
        self.mail_notes.clear();
        // Keep damaged report receipts for deduplication, but never replace
        // usable user text with a missing body or inject it into the next turn.
        let mut reports: Vec<_> = saved
            .mail
            .values()
            .filter(|m| !m.content.is_object())
            .collect();
        reports.sort_by_key(|m| m.timestamp);

        // Pass 1: strip passive (non-waking) mail note prefixes from user messages first, recording
        // which user message each note rode on so it stays right before that turn instead of dumping at
        // the end, and exposing any waking mail marker that followed it in the same turn input.
        let mut anchors: HashMap<String, String> = HashMap::new();
        let mut empty_users: HashSet<usize> = HashSet::new();
        // Index marker locations once. Most of the saved rows are tool calls or
        // replies, and should never be visited again for each individual report.
        let mut locations: HashMap<&str, Vec<usize>> = HashMap::new();
        for (idx, msg) in self.transcript.history.iter().enumerate() {
            if msg["role"] == "user"
                && let Some(text) = msg
                    .pointer("/content/0/text")
                    .or_else(|| msg.get("content"))
                    .and_then(Value::as_str)
            {
                for (start, _) in text.match_indices("[momo-mail:") {
                    if let Some((key, _)) = text[start + 1..].split_once("]\n")
                        && let Some(mail) = saved.mail.get(key)
                        && !mail.wakes_turn()
                    {
                        locations.entry(&mail.key).or_default().push(idx);
                    }
                }
            }
        }
        for mail in reports.iter().filter(|m| !m.wakes_turn()) {
            let Some(matches) = locations.get(mail.key.as_str()) else {
                continue;
            };
            let marker = format!("[{}]\n", mail.key);
            let body = parts(&mail.content).ok().map(|(text, _)| text);
            for &idx in matches {
                let msg = &mut self.transcript.history[idx];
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
                if !text.contains(&marker) {
                    continue;
                }
                let end = format!("\n[/{}]\n\n", mail.key);
                let mut restored = if let Some((before, rest)) = text.split_once(&marker)
                    && let Some((_, after)) = rest.split_once(&end)
                {
                    format!("{before}{after}")
                } else if let Some(body) = &body {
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
                    text.to_owned()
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
        for msg in &mut self.transcript.history {
            if msg["role"] == "user"
                && let Some(text) = msg
                    .pointer("/content/0/text")
                    .or_else(|| msg.get("content"))
                    .and_then(Value::as_str)
                && let Some((key, _)) = text
                    .trim_start()
                    .strip_prefix('[')
                    .and_then(|rest| rest.split_once("]\n"))
                && let Some(mail) = saved.mail.get(key)
                && mail.wakes_turn()
                && !mail.content.is_object()
            {
                *msg = mail.message();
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
        let present: HashSet<_> = self
            .transcript
            .history
            .iter()
            .filter_map(|row| {
                saved
                    .mail
                    .get(row["entryId"].as_str()?)
                    .map(|mail| mail.key.as_str())
            })
            .collect();
        for mail in &reports {
            if !mail.is_silent() && !present.contains(mail.key.as_str()) {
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

    /// The next message for a turn. Mail lets a post of the owner's that waits for this chat's group go first: the lane
    /// stays idle, so the room hands it over. Reports of finished workers that wait together are read in one turn.
    pub(in crate::sidecar) fn next_queued(
        &mut self,
        tab: &str,
        now_ms: u64,
    ) -> Option<super::QueuedPrompt> {
        // The owner answer may have expired during the running turn. No ACK
        // is issued here: if the host is unavailable it still owns the retry.
        while let Some(id) = self
            .judge
            .queue
            .front()
            .and_then(|q| q.request["ownerAnswer"].as_str())
        {
            if self.pending_answer(tab, id) {
                break;
            }
            self.judge.queue.pop_front();
        }
        let Some(front) = self.judge.queue.front() else {
            self.held_mail = None;
            return None;
        };
        if front.is_mail() && self.owner_waits(tab) {
            let since = *self.held_mail.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) < HOLD_MAIL_MS {
                return None;
            }
        }
        self.held_mail = None;
        let item = self.judge.queue.pop_front()?;
        self.report_head = (item.request["mail"] == REPORT)
            .then(|| item.request["turnId"].as_str())
            .flatten()
            .map(|id| (id.to_owned(), now_ms));
        Some(item)
    }

    fn owner_waits(&self, tab: &str) -> bool {
        let session = self.resume_handle.as_ref().map(|h| h.native_id.as_str());
        session.is_some_and(|session| {
            crate::agentctl::service::native_lane(tab, self.backend, Some(session))
                .is_some_and(|(control, _)| control.owner_waits_in(session))
        })
    }

    fn pending_answer(&self, tab: &str, id: &str) -> bool {
        self.resume_handle.as_ref().is_some_and(|handle| {
            let session = &handle.native_id;
            crate::agentctl::service::native_lane(tab, self.backend, Some(session))
                .is_some_and(|(control, _)| {
                    matches!(control.items().first_mail(session), Ok(Some(mail)) if mail.id == id)
                })
        })
    }

    /// The reports queued behind a report ride on its turn, as many as fit whole beside everything else that turn
    /// brings. The rest stay queued, each for a turn of its own.
    fn fold_reports(&mut self, input: &TurnInput) {
        let Some((head, now_ms)) = self.report_head.take() else {
            return;
        };
        if input.turn_id.as_ref() != Some(&head) {
            return;
        }
        let texts = |note: &SessionMail| match &note.content {
            Value::String(text) => text.len(),
            // A picture may become a line with its path.
            blocks => blocks.as_array().map_or(0, |blocks| {
                let sizes = blocks
                    .iter()
                    .map(|b| b["text"].as_str().map_or(512, str::len));
                sizes.sum()
            }),
        };
        let notes = self.mail_notes.iter().map(|note| texts(note) + RECEIPT);
        let mut room = MAIL_BYTES.saturating_sub(input.full_prompt_len() + notes.sum::<usize>());
        let keys: Vec<String> = self
            .judge
            .queue
            .iter()
            .filter(|item| item.request["mail"] == REPORT)
            .map_while(|item| {
                let text = item.request["message"].as_str().map_or(0, str::len);
                room = room.checked_sub(text + RECEIPT)?;
                item.request["turnId"].as_str().map(str::to_owned)
            })
            .collect();
        if keys.is_empty() {
            return;
        }
        match self.fold_mail(&keys, now_ms) {
            Ok(()) => self.judge.queue.retain(|item| {
                let id = item.request["turnId"].as_str();
                !id.is_some_and(|id| keys.iter().any(|key| key == id))
            }),
            // Each keeps a turn of its own.
            Err(error) => self.outbox.push(
                json!({"type":"notice","level":"error","code":error.code,"message":error.message}),
            ),
        }
    }

    /// These reports start no turn any more: they enter context with the next one.
    fn fold_mail(&mut self, keys: &[String], now_ms: u64) -> Result<(), Fault> {
        let (store, journal) = self.mail_store()?;
        store
            .append_entry(
                &journal,
                &JournalEntry::Metadata {
                    seq: 0,
                    timestamp_ms: now_ms,
                    key: "momo-folded-mail".into(),
                    value: serde_json::to_string(keys).map_err(fault)?,
                },
            )
            .map_err(fault)?;
        self.restore_mail(false)
    }

    pub(super) fn settle_stopped_mail(&mut self, now_ms: u64) -> Result<(), Fault> {
        if self.stopped_mail.is_empty() {
            return Ok(());
        }
        let keys = std::mem::take(&mut self.stopped_mail);
        let settled = self.fold_mail(&keys, now_ms);
        if settled.is_err() {
            self.stopped_mail = keys;
        }
        settled
    }

    /// Stop is different from losing a lane on upgrade. Save only request
    /// fingerprints, never the withdrawn instructions as user messages.
    pub(super) fn withdraw_asides(&mut self, cwd: &str, now_ms: u64) {
        let saved = (|| {
            let mut marks = self.asides.request_marks().peekable();
            if marks.peek().is_none() {
                return Ok(());
            }
            let (store, journal) = self.mail_store_for_write(cwd)?;
            for mark in marks {
                store
                    .append_entry(
                        &journal,
                        &JournalEntry::Metadata {
                            seq: 0,
                            timestamp_ms: now_ms,
                            key: withdrawn_key(&mark),
                            value: "1".into(),
                        },
                    )
                    .map_err(fault)?;
            }
            Ok::<_, Fault>(())
        })();
        self.asides.clear();
        if let Err(error) = saved {
            self.outbox
                .push(json!({"type":"notice","level":"error","code":error.code,
                "message":format!("Could not save message cancellation: {}",error.message)}));
        }
    }

    pub(super) fn send_receipt(&self, session: &str, marks: &Value) -> Result<Value, Fault> {
        let marks: Vec<_> = marks
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .collect();
        let (store, journal) = self.mail_store()?;
        let exists = store.exists(&journal).map_err(fault)?;
        // Same single-marker contract as the stock bridge. The durable
        // display row alone does not prove a turn accepted this mail.
        if let [mark] = marks.as_slice()
            && let Some((id, target)) = mark.rsplit_once(':')
            && let Some(key) = id.strip_prefix("item-mail:")
            && [key, target]
                .iter()
                .all(|s| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        {
            let matches = crate::sha256_hex(session.as_bytes()) == target;
            let key = format!("momo-mail:{}", crate::sha256_hex(id.as_bytes()));
            let delivered = matches
                && exists
                && store
                    .prior_mail(&journal, &key)
                    .map_err(fault)?
                    .is_some_and(|m| {
                        m.details["id"] == id
                            && m.details["itemSession"] == session
                            && m.journaled()
                    });
            let running = self.turn_state.relock();
            let queued = matches
                && !delivered
                && ((running.active_turn_in_flight
                    && running.active_turn_id.as_ref() == Some(&key))
                    || self
                        .judge
                        .queue
                        .iter()
                        .any(|item| item.request["turnId"] == key));
            return Ok(json!({"itemMail":mark,"matches":matches,"queued":queued,
                "journaled":if delivered { vec![mark] } else { vec![] }}));
        }
        if !exists {
            return Ok(json!({"journaled":[]}));
        }
        // A failed journal read cannot establish that a replay is safe.
        let saved = store.load_by_ref(&journal).map_err(fault)?;
        if saved.backend.is_some_and(|b| b != self.backend) {
            return Err(fault("The receiving journal belongs to another backend."));
        }
        let history =
            crate::agent::journal::conversation_messages_to_omp_transcript_with_timestamps(
                saved.messages,
                &saved.message_timestamps,
            );
        let mut journaled = Vec::new();
        let mut withdrawn = Vec::new();
        for mark in marks {
            if has_marker(&history, mark) {
                journaled.push(mark);
            } else if saved.metadata.contains_key(&withdrawn_key(mark)) {
                withdrawn.push(mark);
            }
        }
        Ok(json!({"journaled":journaled,"withdrawn":withdrawn}))
    }

    /// The report ids this session's journal answers for (`get_journaled_mail`): what a switch to another account or
    /// runtime may take as held. A waking report only shown, whose turn was never accepted, is not one of them.
    pub(super) fn journaled_mail(&self) -> Result<Vec<String>, Fault> {
        let Some(journal) = self
            .resume_handle
            .as_ref()
            .and_then(ResumeHandle::journal_id)
        else {
            // No journal yet: it took nothing.
            return Ok(Vec::new());
        };
        let (store, _) = self.mail_store()?;
        if !store.exists(&journal).map_err(fault)? {
            return Ok(Vec::new());
        }
        store.held_mail(&journal).map_err(fault)
    }

    fn show_mail(&mut self, mail: &SessionMail, stored: &SessionMail) {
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
        self.transcript.show_between_turns(stored.message());
        self.outbox
            .push(json!({"type":"message_start","message":message}));
        self.outbox
            .push(json!({"type":"message_end","message":message}));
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
            // The peer owner granted the message fingerprint at host.item.command.
            // A new generation or a session switch still invalidates that grant.
            let granted = request["session"].as_str() == Some(session.as_str())
                && if self.paired_item.is_some() {
                    self.paired_assignment(session)
                        .is_some_and(|(item, generation)| {
                            request["item"] == item && request["generation"] == generation
                        })
                } else {
                    crate::agentctl::service::native_lane(tab, self.backend, Some(session))
                        .is_some_and(|(ctl, _)| {
                            ctl.permits_item_mail(
                                request["item"].as_str().unwrap_or(""),
                                request["generation"].as_u64().unwrap_or(0),
                                session,
                                None,
                                id,
                                &crate::sha256_hex(message.as_bytes()),
                            )
                        })
                };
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
        let (mut text, images) = parts(&request["content"])?;
        let wake = request["triggerTurn"]
            .as_bool()
            .ok_or_else(|| fault("Missing mail delivery mode"))?;
        if text.is_empty() && images.is_empty() {
            return Err(fault("Empty report"));
        }
        if images.iter().any(|block| {
            ["data", "dataBase64", "data_base64"].iter().any(|key| {
                block[*key]
                    .as_str()
                    .is_some_and(|s| s.starts_with("momo-image:"))
            })
        }) {
            return Err(fault("Expected inline report images"));
        }
        let pictures = mail_images(images, self.backend)?;
        let (store, journal) = self.mail_store_for_write(cwd)?;
        let key = format!("momo-mail:{}", crate::hex(&Sha256::digest(id.as_bytes())));
        let mail = SessionMail {
            key: key.clone(),
            details: details.clone(),
            content: request["content"].clone(),
            wake,
            folded: false,
            timestamp: now_ms,
            accepted: false,
        };
        // The sender follows an installed conversation when its provider names it.
        // The receipt copied into this very journal still names the former address.
        // Keep the live recipient check above and verify the original body unchanged.
        let owner_answer = item_session.is_some()
            && details["from"] == "momo"
            && details["kind"] == "question"
            && id.starts_with("item-");
        let mut previous = store.delivery_receipt(&journal, &mail);
        if owner_answer
            && let Some(current) = item_session.and_then(Value::as_str)
            && (previous.is_err()
                || matches!(&previous, Ok(Some(saved)) if saved.details["itemSession"] != details["itemSession"]))
            && let Some(prior) = store.prior_mail(&journal, &key).map_err(fault)?
            && let Some(old) = prior.details["itemSession"].as_str()
            && old != current
            && !old.is_empty()
            && (store
                .header(&journal)
                .map_err(fault)?
                .is_some_and(|header| {
                    header
                        .metadata
                        .get("previousPendingId")
                        .is_some_and(|id| id == old)
                })
                || crate::agentctl::service::native_lane(tab, self.backend, Some(current))
                    .and_then(|(control, live)| control.bot_of_folder(&live.cwd))
                    .is_some_and(|bot| {
                        bot.has_session(current)
                            && bot
                                .superseded_sessions
                                .get(old)
                                .is_some_and(|id| id == current)
                    }))
        {
            let mut original = mail.clone();
            original.details["itemSession"] = json!(old);
            if let Some(mut saved) = store.delivery_receipt(&journal, &original).map_err(fault)? {
                saved.details["itemSession"] = json!(current);
                previous = Ok(Some(saved));
            }
        }
        let previous = previous.map_err(fault)?;
        let prior = previous.as_ref();
        let stored = if prior.is_none() {
            Some(store.append_mail(&journal, &mail).map_err(fault)?)
        } else {
            None
        };
        let mail = prior.unwrap_or(&mail);
        if mail.details != *details || mail.content != request["content"] || mail.wake != wake {
            return Err(fault("This report id already names another report"));
        }
        let stored = stored.as_ref().unwrap_or(mail);
        self.show_mail(mail, stored);
        let journaled = mail.journaled();
        let mut duplicate = prior.is_some();
        if !wake
            && prior.is_none()
            && !mail.is_close_receipt()
            && !self.mail_notes.iter().any(|m| m.key == key)
        {
            self.mail_notes.push(stored.clone());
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
                // Bound even a wake replayed by an older sender before prompt validation.
                let (inline, refs) =
                    self.limit_pictures(pictures, &mut PictureBudget::default())?;
                let mut whole = refs.is_empty();
                text.push_str(&refs);
                let budget = MAIL_BYTES - key.len() - 3;
                if text.starts_with("<momo-mail ") && text.len() > budget {
                    text = self.oversized_report(&text, mail, Some(budget))?;
                    whole = false;
                }
                let images: Vec<_> = inline.iter().map(attachments::image_block).collect();
                let mut prompt = json!({"type":"prompt", "turnId":key, "message":format!("[{key}]\n{text}"), "images":images});
                // One with a picture, or cut to fit, takes other room as a note: it keeps a turn of its own.
                let queued_as =
                    queued_as(details).filter(|kind| *kind != REPORT || whole && images.is_empty());
                if let Some(kind) = queued_as {
                    prompt["mail"] = json!(kind);
                }
                if self.active_turn_in_flight() || self.is_streaming() || self.judge.waiting() {
                    if owner_answer {
                        prompt["ownerAnswer"] = json!(id);
                    }
                    // A paired computer's group cannot wait for an idle chat. Its question passes the reports, never
                    // another question or a message of the person's.
                    let at = (queued_as == Some(ROOM))
                        .then(|| {
                            let mut queue = self.judge.queue.iter();
                            queue.position(|item| item.is_mail() && item.request["mail"] != ROOM)
                        })
                        .flatten()
                        .unwrap_or(self.judge.queue.len());
                    let item = super::QueuedPrompt {
                        seq,
                        request: prompt,
                        queued_at: None,
                    };
                    self.judge.queue.insert(at, item);
                } else {
                    self.dispatch_request(
                        &prompt, tab, cwd, seq, generation, now_ms, inbox, &mut None, true,
                    )?;
                }
                duplicate = false;
            } else if queued
                && self.held_mail.is_some()
                && !self.active_turn_in_flight()
                && !self.is_streaming()
                && !self.judge.waiting()
                && let Some(next) = self.next_queued(tab, now_ms)
            {
                // The owner's post went elsewhere (it was stopped, or cannot go in): the sender's next pass finds the
                // queue still waiting.
                self.dispatch_request(
                    &next.request,
                    tab,
                    cwd,
                    next.seq,
                    generation,
                    now_ms,
                    inbox,
                    &mut None,
                    true,
                )?;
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

fn withdrawn_key(mark: &str) -> String {
    format!("momo-withdrawn:{}", crate::sha256_hex(mark.as_bytes()))
}

fn has_marker(history: &[Value], marker: &str) -> bool {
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

#[cfg(test)]
pub(crate) use tests::test_report_batch;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::backends::antigravity::MODEL_UNAVAILABLE_MESSAGE as UNAVAILABLE;
    use base64::Engine;

    fn lane(dir: &std::path::Path) -> AgentBackend {
        lane_with_id(dir, "ag-mail-batch")
    }

    #[test]
    fn owner_answer_receipt_follows_native_id_confirmation_before_ack() {
        use crate::agent::journal::CliTranscriptJournal;
        let dir = tempfile::tempdir().unwrap();
        let old = "momo-pending-owner";
        let mut source = lane_with_id(dir.path(), old);
        let request = |session: &str| {
            json!({"type":"agent_control_mail","triggerTurn":true,
            "details":{"id":"item-one-v2","from":"momo","fromTitle":"the owner","kind":"question","itemSession":session},
            "content":"The owner answered: yes"})
        };
        let deliver = |lane: &mut AgentBackend, msg: Value| {
            lane.turn_state.relock().active_turn_in_flight = true;
            let result =
                lane.receive_mail(&msg, "bot1", "/ada", 1, 1, 1, mpsc::unbounded_channel().0);
            lane.turn_state.relock().active_turn_in_flight = false;
            result.map(|out| match out {
                DispatchOutcome::Immediate(reply) => reply["data"].clone(),
                _ => panic!("expected immediate reply"),
            })
        };
        assert_eq!(
            deliver(&mut source, request(old)).unwrap()["journaled"],
            false
        );
        let (store, _) = source.mail_store().unwrap();
        let mut journal = CliTranscriptJournal::new(
            source.backend,
            "/ada".into(),
            None,
            Some(Arc::new(store)),
            Some(old),
        );
        journal.bind_native_id("confirmed").unwrap();
        drop(source);
        let mut restored = lane_with_id(dir.path(), "confirmed");
        assert!(deliver(&mut restored, request(old)).is_err());
        let mut changed = request("confirmed");
        changed["content"] = json!("changed");
        assert!(deliver(&mut restored, changed).is_err());
        for _ in 0..2 {
            let reply = deliver(&mut restored, request("confirmed")).unwrap();
            assert_eq!(reply["journaled"], false);
            assert_eq!(reply["itemSession"], "confirmed");
        }
        assert_eq!(restored.judge.queue.len(), 1);
        let key = restored.judge.queue.pop_front().unwrap().request["turnId"]
            .as_str()
            .unwrap()
            .to_owned();
        let (store, journal) = restored.mail_store().unwrap();
        store
            .append_entry(
                &journal,
                &JournalEntry::Checkpoint {
                    seq: 1,
                    timestamp_ms: 2,
                    message_count: 0,
                    total_usage: crate::agent::TokenUsage::default(),
                    turn: Some(crate::agent::journal::TurnCheckpoint::InputAccepted {
                        message_index: 0,
                        turn_id: Some(key),
                        turn_gen: Some(1),
                    }),
                },
            )
            .unwrap();
        let mut restarted = lane_with_id(dir.path(), "confirmed");
        let reply = deliver(&mut restarted, request("confirmed")).unwrap();
        assert_eq!(
            reply,
            json!({"duplicate":true,"journaled":true,"itemSession":"confirmed"})
        );
        assert!(restarted.judge.queue.is_empty());
    }

    struct RegisteredMailControl {
        control: AgentControl,
        session: String,
        tab: String,
    }

    impl Drop for RegisteredMailControl {
        fn drop(&mut self) {
            let port = self.control.host.port();
            crate::agentctl::service::test_unregister(port.id());
            port.close();
        }
    }

    fn registered_lane(
        dir: &std::path::Path,
        events: &crate::server::Events,
        id: u64,
        cwd: &str,
    ) -> (AgentBackend, RegisteredMailControl) {
        use crate::agentctl::service::{self, Files, host::Caps, tuning::Tuning};
        // native_lane searches every registered control, even across separate tempdirs.
        let session = format!("ag-mail-session-{id:x}");
        let tab = format!("ag-mail-tab-{id:x}");
        let lane = lane_with_id(dir, &session);
        let port = crate::ports::Port::open(events, id, Default::default()).unwrap();
        let control = AgentControl::new(
            port.clone(),
            Caps::default(),
            &Files::default(),
            Tuning::default(),
            crate::agentctl::journal::system_clock(),
        )
        .unwrap();
        let state = json!({"enabled":true,"tabs":[{
            "status":"ready","tabId":tab,"laneTab":tab,"sessionPath":session,
            "cwd":cwd,"backend":lane.backend
        }]});
        crate::ports::apply_state(&port, 1, &state.to_string()).unwrap();
        service::test_register(id, control.clone());
        (
            lane,
            RegisteredMailControl {
                control,
                session,
                tab,
            },
        )
    }

    #[tokio::test]
    async fn owner_answer_expiring_while_busy_does_not_start_the_next_turn() {
        use crate::agentctl::journal::items::ItemRecord;
        use crate::agentctl::rules::mail::{Mail, MailKind};
        let dir = tempfile::tempdir().unwrap();
        let (events, _tx, _rx) = crate::server::Events::capture();
        let (mut lane, registered) = registered_lane(dir.path(), &events, 0x1419_0000_0000, "/ada");
        let control = &registered.control;
        let session = registered.session.as_str();
        let tab = registered.tab.as_str();
        lane.turn_state.relock().active_turn_in_flight = true;
        for item in ["old", "live"] {
            control
                .items()
                .add(ItemRecord {
                    id: item.into(),
                    bot: "ada".into(),
                    session: session.into(),
                    title: item.into(),
                    status: "working".into(),
                    ..Default::default()
                })
                .unwrap();
            let key = format!("item-{item}-v2");
            let mail = Mail::new(&key, "momo", "the owner", "", MailKind::Question, item, 1.);
            control
                .items()
                .commit_owner_scoped(vec![], None, None, &[(session.into(), mail)], &[], &[])
                .unwrap();
            let request = json!({"type":"agent_control_mail","triggerTurn":true,
                "details":{"id":key,"from":"momo","kind":"question","itemSession":session},"content":item});
            lane.receive_mail(&request, tab, "/ada", 1, 1, 1, mpsc::unbounded_channel().0)
                .unwrap();
            if item == "old" {
                control
                    .items()
                    .change(item, |row| row.status = "done".into())
                    .unwrap();
            }
        }
        lane.turn_state.relock().active_turn_in_flight = false;
        let next = lane.next_queued(tab, 2).unwrap();
        assert!(next.request["message"].as_str().unwrap().ends_with("live"));
        assert!(lane.next_queued(tab, 3).is_none());
    }

    fn lane_with_id(dir: &std::path::Path, native_id: &str) -> AgentBackend {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let handle = ResumeHandle::new(backend, native_id);
        let mut lane = AgentBackend::new(backend, None, None, Some(handle));
        lane.registry = Some(Arc::new(AdapterRegistry::with_local_tools_in(dir)));
        lane.accounts_override = Some(crate::accounts::registry_for_dir(dir));
        lane
    }

    fn room_turn(
        lane: &mut AgentBackend,
        member: usize,
        seq: u64,
        fresh: bool,
        delivered: bool,
    ) -> String {
        let session = &lane.resume_handle.as_ref().unwrap().native_id;
        let (content, details) = AgentControl::test_room_mail(member, seq, session);
        let key = format!(
            "momo-mail:{}",
            crate::sha256_hex(details["id"].as_str().unwrap().as_bytes())
        );
        let mail = SessionMail {
            key: key.clone(),
            details,
            content: json!([{"type":"text","text":content}]),
            timestamp: seq,
            wake: true,
            accepted: false,
            folded: false,
        };
        lane.show_mail(&mail, &mail);
        lane.begin_turn(Some(key.clone()));
        let raw = format!("[{key}]\n{content}");
        let (input, _) = lane.prepare_input("roster-test", raw.clone(), fresh);
        let meta = &mail.details["roomRoster"];
        let start = key.len() + 3 + meta["start"].as_u64().unwrap() as usize;
        let end = key.len() + 3 + meta["end"].as_u64().unwrap() as usize;
        assert!(raw[start..end].starts_with("Members:\n- Member 01"));
        assert!(input.prompt.starts_with(&raw[..start]));
        assert!(input.prompt.ends_with(&raw[end..]));
        assert!(input.prompt.contains("Members:\n- keep this"));
        assert_eq!(
            lane.transcript.history.last().unwrap()["content"],
            mail.content
        );
        lane.settle_turn(&AgentEvent::TurnFinished {
            turn_id: Some(key),
            reason: if delivered {
                TurnFinishReason::Completed
            } else {
                TurnFinishReason::Interrupted
            },
            resume_handle: None,
        });
        input.prompt[start..input.prompt.len() - (raw.len() - end)].to_owned()
    }

    fn room_lane(dir: &std::path::Path, member: usize) -> AgentBackend {
        let mut lane = lane(dir);
        lane.bot = Some(super::super::super::bot_rules::BotRules {
            id: format!("bot-{}", member + 1),
            name: format!("Member {:02}", member + 1),
            folder: dir.to_str().unwrap().into(),
            first_run: false,
        });
        lane
    }

    #[test]
    fn repeated_group_roster_size() {
        let dir = tempfile::tempdir().unwrap();
        let mut before = 0;
        let mut after = 0;
        for member in 0..32 {
            let mut lane = room_lane(dir.path(), member);
            let full = room_turn(&mut lane, member, 1, true, true);
            assert_eq!(full.matches("- Member ").count(), 32);
            let short = room_turn(&mut lane, member, 2, false, true);
            assert_eq!(short, context_compiler::BUDGETS.roster_reference);
            before += full.len();
            after += short.len();
        }
        assert!(after * 10 <= before, "{before} -> {after}");
    }

    #[test]
    fn an_oversized_group_question_keeps_the_full_roster_until_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = room_lane(dir.path(), 0);
        let session = lane.resume_handle.as_ref().unwrap().native_id.clone();
        for seq in 1..=3 {
            let (mut content, mut details) = AgentControl::test_room_mail(0, seq, &session);
            let original = roster_range(&content, &details).unwrap();
            let body = content[original.clone()].to_owned();
            let question = "가".repeat(14_000);
            content.insert_str(original.start - 2, &question);
            details["roomRoster"]["start"] = json!(original.start + question.len());
            details["roomRoster"]["end"] = json!(original.end + question.len());
            let key = format!("momo-mail:{seq}");
            let budget = MAIL_BYTES - key.len() - 3;
            let mail = SessionMail {
                key: key.clone(),
                details,
                content: json!(content),
                timestamp: seq,
                wake: true,
                accepted: false,
                folded: false,
            };
            let short = lane
                .oversized_report(&content, &mail, Some(budget))
                .unwrap();
            assert!(short.len() <= budget);
            assert!(short.contains("Preserve this instruction."));
            assert!(short.contains(&body));
            lane.show_mail(&mail, &mail);
            lane.begin_turn(Some(key.clone()));
            let (input, _) = lane.prepare_input("test", format!("[{key}]\n{short}"), false);
            assert_eq!(input.prompt.contains(&body), seq != 2);
            lane.settle_turn(&AgentEvent::TurnFinished {
                turn_id: Some(key),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            });
            if seq == 2 {
                lane.context_compacted(seq);
            }
        }
    }

    #[test]
    fn room_rosters_follow_only_successful_turns_of_the_same_live_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = room_lane(dir.path(), 0);
        let full = room_turn(&mut lane, 0, 1, false, true);
        assert!(full.contains("You lead:"));
        let next = |lane: &mut AgentBackend, seq| room_turn(lane, 0, seq, false, true);
        let reference = &context_compiler::BUDGETS.roster_reference;
        assert_eq!(next(&mut lane, 2), *reference);
        assert_eq!(room_turn(&mut lane, 0, 3, false, false), *reference);
        assert_eq!(next(&mut lane, 4), full);
        lane.context_compacted(42);
        assert_eq!(next(&mut lane, 5), full);
        assert_eq!(next(&mut lane, 6), *reference);
        assert_eq!(room_turn(&mut lane, 0, 7, true, true), full);
        lane.resume_handle = Some(ResumeHandle::new(lane.backend, "new-session"));
        assert_eq!(next(&mut lane, 8), full);
        lane.set_approval_setting("always-ask");
        assert_eq!(next(&mut lane, 9), full);
        assert_eq!(next(&mut lane, 10), *reference);
        // A missing turn or a restarted runtime has no matching receipt.
        assert_eq!(next(&mut lane, 12), full);
        assert_eq!(next(&mut room_lane(dir.path(), 0), 13), full);
    }

    fn report(index: u8, kind: &str, text: &str, png: &[u8]) -> SessionMail {
        let body = format!("<momo-mail from=\"kid\" kind=\"{kind}\">\n{text}\n</momo-mail>");
        let content = if png.is_empty() {
            json!(body)
        } else {
            json!([{"type":"text","text":body},{"type":"image","mimeType":"image/png",
                "data":base64::engine::general_purpose::STANDARD.encode(png)}])
        };
        SessionMail {
            key: format!("momo-mail:{index}"),
            details: json!({"from":"kid", "kind":kind, "text":text}),
            content,
            timestamp: index.into(),
            wake: false,
            folded: false,
            accepted: false,
        }
    }

    #[test]
    fn only_reports_the_journal_answers_for_count_as_held_by_this_session() {
        use crate::agent::journal::{JournalHeader, TurnCheckpoint};
        let dir = tempfile::tempdir().unwrap();
        let lane = lane(dir.path());
        assert_eq!(lane.journaled_mail().unwrap(), Vec::<String>::new());
        let (store, id) = lane.mail_store().unwrap();
        store
            .create_new(&JournalHeader::new(&id, lane.backend))
            .unwrap();
        let mail = |name: &str, wake: bool| SessionMail {
            key: format!("momo-mail:{name}"),
            details: json!({"id": name}),
            content: json!(format!("report {name}")),
            wake,
            folded: false,
            timestamp: 1,
            accepted: false,
        };
        for note in [
            mail("taken", true),
            mail("shown-only", true),
            mail("note", false),
        ] {
            store.append_entry(&id, &note.entry().unwrap()).unwrap();
        }
        store
            .append_entry(
                &id,
                &JournalEntry::Checkpoint {
                    seq: 1,
                    timestamp_ms: 2,
                    message_count: 0,
                    total_usage: crate::agent::TokenUsage::default(),
                    turn: Some(TurnCheckpoint::InputAccepted {
                        message_index: 0,
                        turn_id: Some("momo-mail:taken".into()),
                        turn_gen: Some(1),
                    }),
                },
            )
            .unwrap();
        let mut held = lane.journaled_mail().unwrap();
        held.sort();
        // The waking report whose turn was never accepted stays the sender's to deliver again.
        assert_eq!(held, ["note", "taken"]);
    }

    fn blocked_wake(lane: &mut AgentBackend, id: &str, tagged: bool) -> Option<Value> {
        let mut request = json!({
            "type":"agent_control_mail", "triggerTurn":true,
            "details":{"id":id,"from":"kid","kind":"blocked"},
            "content":format!("Waiting for {id}")
        });
        if !tagged {
            request["details"].as_object_mut().unwrap().remove("kind");
        }
        lane.turn_state.relock().active_turn_in_flight = true;
        let DispatchOutcome::Immediate(reply) = lane
            .receive_mail(
                &request,
                "bot1",
                "/ada",
                1,
                1,
                1,
                mpsc::unbounded_channel().0,
            )
            .unwrap()
        else {
            panic!("expected immediate reply")
        };
        lane.turn_state.relock().active_turn_in_flight = false;
        let wake = lane.judge.queue.pop_front().map(|item| item.request);
        if wake.is_none() {
            assert_eq!(reply["data"], json!({"duplicate":true,"journaled":true}));
        }
        wake
    }

    fn report_turn(
        lane: &mut AgentBackend,
        request: &Value,
        error: Option<&str>,
        ran_tool: bool,
    ) -> (String, bool) {
        use crate::agent::journal::CliTranscriptJournal;
        let (generation, turn_id) = lane.begin_turn(request["turnId"].as_str().map(str::to_owned));
        let mut input = TurnInput::text(request["message"].as_str().unwrap());
        input.turn_gen = Some(generation);
        input.turn_id = Some(turn_id.clone());
        lane.include_mail_notes(&mut input);
        let (store, _) = lane.mail_store().unwrap();
        let native_id = lane.resume_handle.as_ref().unwrap().native_id.clone();
        let mut journal = CliTranscriptJournal::new(
            lane.backend,
            "/ada".into(),
            None,
            Some(Arc::new(store)),
            Some(&native_id),
        );
        journal
            .record_user(&input.prompt, &[], Some(&turn_id), Some(generation))
            .unwrap();
        let mut emit = |event| {
            journal.observe_event(&event, Some(generation)).unwrap();
            assert!(lane.accepts(Some(generation), &event));
            lane.settle_turn(&event);
            lane.translate_current(&event, &native_id, 2)
        };
        emit(AgentEvent::TurnStarted {
            turn_id: Some(turn_id.clone()),
            model: None,
            resume_handle: None,
        });
        if ran_tool {
            emit(AgentEvent::ToolCallFinished {
                call_id: "action".into(),
                name: Some("momo_item".into()),
                output: Some("Added item".into()),
                is_error: false,
            });
        }
        if let Some(message) = error {
            emit(AgentEvent::Error {
                code: "model_not_found".into(),
                message: message.into(),
                retryable: false,
            });
        }
        let frames = emit(AgentEvent::TurnFinished {
            turn_id: Some(turn_id),
            reason: if error.is_some() {
                TurnFinishReason::Error
            } else {
                TurnFinishReason::Completed
            },
            resume_handle: None,
        });
        let end = frames.iter().find(|f| f["type"] == "agent_end").unwrap();
        (input.prompt, end["pendingWorkerReport"] == true)
    }

    #[test]
    fn unavailable_model_keeps_the_report_until_one_successful_turn() {
        let dir = tempfile::tempdir().unwrap();
        let mut receiver = lane(dir.path());
        let wake = blocked_wake(&mut receiver, "blocked-1", true).unwrap();
        // A later report is already visible, but its turn hasn't been accepted.
        assert!(blocked_wake(&mut receiver, "later", true).is_some());
        let (_, pending) = report_turn(&mut receiver, &wake, Some(UNAVAILABLE), false);
        assert!(pending);
        assert_eq!(receiver.journaled_mail().unwrap(), ["blocked-1"]);
        assert!(receiver.judge.queue.is_empty());
        let next = json!({"message":"Continue"});
        let (retry, pending) = report_turn(&mut receiver, &next, Some(UNAVAILABLE), false);
        assert_eq!(retry.matches("Waiting for blocked-1").count(), 1);
        assert!(!retry.contains("Waiting for later"));
        assert!(pending);
        let mut receiver = lane(dir.path());
        receiver.restore_mail(true).unwrap();
        assert!(blocked_wake(&mut receiver, "blocked-1", true).is_none());
        let (success, pending) = report_turn(&mut receiver, &next, None, false);
        assert_eq!(success.matches("Waiting for blocked-1").count(), 1);
        assert!(!pending);
        receiver.restore_mail(false).unwrap();
        assert!(receiver.mail_notes.is_empty());
        assert_eq!(receiver.journaled_mail().unwrap(), ["blocked-1"]);
    }

    #[tokio::test]
    async fn unavailable_model_restart_delivers_the_pending_report_once() {
        use crate::sidecar::lane::Msg;
        for native_id in ["ag-mail-batch", "momo-pending-mail"] {
            let dir = tempfile::tempdir().unwrap();
            let mut before = lane_with_id(dir.path(), native_id);
            let wake = blocked_wake(&mut before, "blocked-1", true).unwrap();
            assert!(report_turn(&mut before, &wake, Some(UNAVAILABLE), false).1);
            drop(before);

            let mut restored = lane_with_id(dir.path(), native_id);
            restored.restore_mail(true).unwrap();
            assert_eq!(restored.mail_notes.len(), 1);
            assert!(blocked_wake(&mut restored, "blocked-1", true).is_none());
            let turns = super::super::tests::capture_turns(&mut restored);
            let (inbox, mut replies) = mpsc::unbounded_channel();
            // A second restore reaches the lane before the provider acknowledges the first.
            for seq in [1, 2] {
                let DispatchOutcome::Immediate(reply) = restored
                    .dispatch_command(
                        &json!({"id":format!("r{seq}"),"type":"restore_interrupted"}).to_string(),
                        "bot1",
                        "/ada",
                        seq,
                        1,
                        2_000,
                        inbox.clone(),
                        &mut None,
                    )
                    .unwrap()
                else {
                    panic!("expected restore result");
                };
                assert_eq!(reply["data"]["turn"], seq == 1);
            }
            assert!(matches!(
                replies.recv().await,
                Some(Msg::AgentCommandDone { result: Ok(_), .. })
            ));
            let sent = turns.lock().unwrap();
            assert_eq!(sent.len(), 1);
            assert!(sent[0].contains(RESTART_TURN_MARKER));
            assert_eq!(
                sent[0].matches("Waiting for blocked-1").count(),
                1,
                "{native_id}"
            );
            assert!(restored.mail_notes.is_empty() && restored.judge.queue.is_empty());
            assert_eq!(
                restored
                    .take_outbox()
                    .iter()
                    .filter(|f| f["type"] == "agent_start")
                    .count(),
                1
            );
        }
    }

    #[test]
    fn unavailable_model_does_not_repeat_tools_or_reopen_untagged_or_past_mail() {
        for (tagged, ran_tool, previous) in [
            (true, true, false),
            (false, false, false),
            (true, false, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut receiver = lane(dir.path());
            let mut request = blocked_wake(&mut receiver, "blocked-1", tagged).unwrap();
            if previous {
                report_turn(&mut receiver, &request, None, false);
                request = json!({"message":"New turn"});
            }
            let (_, pending) = report_turn(&mut receiver, &request, Some(UNAVAILABLE), ran_tool);
            assert!(!pending);
            receiver.restore_mail(false).unwrap();
            assert!(receiver.mail_notes.is_empty());
            assert_eq!(receiver.journaled_mail().unwrap(), ["blocked-1"]);
        }
    }

    /// #877: the outbox asks whether a message reached this conversation by its marker, which is text.
    #[test]
    fn a_delivery_probe_reads_the_journal_without_its_pictures() {
        use crate::agent::backends::direct_api::ConversationMessage;
        use crate::agent::journal::{JournalHeader, PICTURE_READS};
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        let (store, id) = lane.mail_store().unwrap();
        store
            .create_new(&JournalHeader::new(&id, lane.backend))
            .unwrap();
        let mut message = ConversationMessage::user("[momo dispatch d1: check the build]");
        message.attachments = vec![TurnAttachment {
            client_message_id: None,
            name: "shot.png".into(),
            mime_type: "image/png".into(),
            path: None,
            data_base64: Some("AQID".repeat(64 * 1024)),
        }];
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1,
                    message,
                },
            )
            .unwrap();
        PICTURE_READS.set(0);
        let DispatchOutcome::Immediate(answer) = lane
            .dispatch_request(
                &json!({"type":"agent_control_sent","marks":["[momo dispatch d1:","[momo dispatch d2:"]}),
                "bot1",
                "/ada",
                1,
                1,
                1,
                mpsc::unbounded_channel().0,
                &mut None,
                false,
            )
            .unwrap()
        else {
            panic!("expected immediate reply")
        };
        assert_eq!(answer["data"]["journaled"], json!(["[momo dispatch d1:"]));
        assert_eq!(PICTURE_READS.get(), 0, "no picture is read back");
        // The whole conversation still comes back with its pictures where they are shown.
        let handle = lane.resume_handle.clone().unwrap();
        let shown = lane.effective_registry().persisted_messages(&handle);
        assert_eq!(shown[0]["content"][1]["data"], "AQID".repeat(64 * 1024));
        assert_eq!(PICTURE_READS.get(), 1);
    }

    // Deliver through receive_mail, including the journal's compact receipt comparison.
    // Hold the lane busy so the test controls when the queued input is accepted.
    fn replay_receiver(
        dir: &std::path::Path,
        lose_answer: bool,
        queues: Arc<std::sync::Mutex<Vec<String>>>,
    ) -> impl Fn(&Value) -> Result<Value, String> + Send + 'static {
        let lane = lane(dir);
        lane.turn_state.relock().active_turn_in_flight = true;
        let lane = std::sync::Mutex::new(Box::new(lane));
        move |args| {
            let mut lane = lane.lock().unwrap();
            let mut request = args.clone();
            request["type"] = json!("agent_control_mail");
            request["triggerTurn"] = args["delivery"]["triggerTurn"].clone();
            let before = lane.judge.queue.len();
            let DispatchOutcome::Immediate(response) = lane
                .receive_mail(
                    &request,
                    "bot1",
                    "/ada",
                    1,
                    1,
                    1,
                    mpsc::unbounded_channel().0,
                )
                .map_err(|err| err.message)?
            else {
                panic!("expected immediate reply")
            };
            if lane.judge.queue.len() > before {
                queues.lock().unwrap().push(
                    lane.judge.queue[before].request["message"]
                        .as_str()
                        .unwrap()
                        .into(),
                );
            }
            if lose_answer {
                return Err("lost response".into());
            }
            Ok(response["data"].clone())
        }
    }

    fn probe(lane: &mut AgentBackend, mark: &str) -> Value {
        let DispatchOutcome::Immediate(answer) = lane
            .dispatch_request(
                &json!({"type":"agent_control_sent","marks":[mark]}),
                "bot1",
                "/ada",
                1,
                1,
                1,
                mpsc::unbounded_channel().0,
                &mut None,
                false,
            )
            .unwrap()
        else {
            panic!("missing receipt")
        };
        answer["data"].clone()
    }

    #[test]
    fn paired_delivery_probes_the_native_item_receipt_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut receiver = lane(dir.path());
        let (store, journal) = receiver.mail_store().unwrap();
        let id = format!("item-mail:{}", crate::sha256_hex(b"key"));
        let session = "ag-mail-batch";
        let mark = format!("{id}:{}", crate::sha256_hex(session.as_bytes()));
        let empty = probe(&mut receiver, &mark);
        assert_eq!(empty["itemMail"], mark);
        assert_eq!(empty["matches"], true);
        assert_eq!(empty["queued"], false);
        store
            .create_new(&crate::agent::journal::JournalHeader::new(
                &journal,
                receiver.backend,
            ))
            .unwrap();
        let mail = SessionMail {
            key: format!("momo-mail:{}", crate::sha256_hex(id.as_bytes())),
            details: json!({"id":id,"itemSession":session}),
            content: json!("hello"),
            wake: true,
            folded: false,
            timestamp: 1,
            accepted: false,
        };
        store.append_mail(&journal, &mail).unwrap();
        // A display record alone survives a restart. Only the live queue
        // can justify withholding the unaccepted delivery.
        assert_eq!(probe(&mut receiver, &mark)["queued"], false);
        receiver.judge.queue.push_back(super::super::QueuedPrompt {
            seq: 1,
            request: json!({"turnId":mail.key}),
            queued_at: None,
        });
        let pending = probe(&mut receiver, &mark);
        assert_eq!(pending["queued"], true);
        assert_eq!(pending["journaled"], json!([]));
        accept_report(dir.path(), &id);
        let mut after = lane(dir.path());
        assert_eq!(probe(&mut after, &mark)["journaled"], json!([mark]));
        let mut other = lane_with_id(dir.path(), "another");
        assert_eq!(probe(&mut other, &mark)["matches"], false);
    }

    #[test]
    fn paired_delivery_stop_survives_restart_even_before_the_senders_next_sweep() {
        assert_stop_survives_restart(true);
    }

    #[test]
    fn paired_delivery_stop_creates_a_header_before_the_first_journal_entry() {
        assert_stop_survives_restart(false);
    }

    fn assert_stop_survives_restart(existing_journal: bool) {
        let dir = tempfile::tempdir().unwrap();
        let mut receiver = lane(dir.path());
        let (store, journal) = receiver.mail_store().unwrap();
        if existing_journal {
            store
                .create_new(&crate::agent::journal::JournalHeader::new(
                    &journal,
                    receiver.backend,
                ))
                .unwrap();
        }
        let mark = "[momo request m-stopped]";
        let body = crate::agentctl::service::wrap::wrap_agent_message(
            &format!("cancel me\n\n{mark}"),
            "sender",
            None,
        );
        receiver.turn_state.relock().active_turn_in_flight = true;
        receiver
            .dispatch_request(
                &json!({"type":"agent_control_aside","message":body}),
                "bot1",
                "/ada",
                1,
                1,
                1,
                mpsc::unbounded_channel().0,
                &mut None,
                true,
            )
            .unwrap();
        assert_eq!(receiver.asides.len(), 1);
        assert_eq!(store.exists(&journal).unwrap(), existing_journal);
        // The synthetic lane has no live adapter to interrupt after clearing its queue.
        assert!(matches!(receiver.dispatch_request(&json!({"type":"abort"}),
            "bot1","/ada",2,1,2,mpsc::unbounded_channel().0,&mut None,true),
            Err(error) if error.code=="sidecar_disconnected"));
        assert!(receiver.asides.is_empty());
        assert!(store.header(&journal).unwrap().is_some());
        let mut after = lane(dir.path());
        let receipt = probe(&mut after, mark);
        assert_eq!(receipt["journaled"], json!([]));
        assert_eq!(receipt["withdrawn"], json!([mark]));
    }

    fn accept_done(dir: &std::path::Path) {
        accept_report(dir, "done-1");
    }

    fn accept_report(dir: &std::path::Path, id: &str) {
        use crate::agent::journal::TurnCheckpoint;
        let receiver = lane(dir);
        let (store, journal) = receiver.mail_store().unwrap();
        let key = format!("momo-mail:{}", crate::hex(&Sha256::digest(id.as_bytes())));
        store
            .append_entry(
                &journal,
                &JournalEntry::Checkpoint {
                    seq: 1,
                    timestamp_ms: 2,
                    message_count: 0,
                    total_usage: crate::agent::TokenUsage::default(),
                    turn: Some(TurnCheckpoint::InputAccepted {
                        message_index: 0,
                        turn_id: Some(key),
                        turn_gen: Some(1),
                    }),
                },
            )
            .unwrap();
        assert_eq!(receiver.journaled_mail().unwrap(), [id]);
    }

    #[derive(Clone, Copy)]
    enum Rereport {
        Upload,
        NewTab { attached: bool },
        Commit,
        AfterConflict,
        MixedOrder,
    }

    // Run the tool twice, including the sender's current tab, git state and upload paths.
    async fn rereport(restart: bool, settled: bool, change: Rereport) {
        use crate::agentctl::journal::attachments::UPLOAD_TTL_MS;
        use crate::agentctl::service::work::mail_sender_with_upload;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicU32, Ordering};
        let attached = matches!(
            change,
            Rereport::Upload | Rereport::NewTab { attached: true }
        );
        let new_tab = matches!(change, Rereport::NewTab { .. } | Rereport::AfterConflict);
        let dirty = matches!(change, Rereport::Commit).then(|| Arc::new(AtomicU32::new(2)));
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("outbox.json");
        let queues = Arc::new(Mutex::new(Vec::new()));
        let uploads = Arc::new(Mutex::new(Vec::new()));
        let now = Arc::new(Mutex::new(1_800_000_000_000.0));
        let receiver = Arc::new(Mutex::new(replay_receiver(
            dir.path(),
            false,
            queues.clone(),
        )));
        let open = |restored| {
            let clock = now.clone();
            let paths = uploads.clone();
            let receive = receiver.clone();
            mail_sender_with_upload(
                &file,
                false,
                restored,
                dirty.clone(),
                Arc::new(move || *clock.lock().unwrap()),
                move || {
                    let path = format!("/up/{}/result.txt", momo_remote::web::uploads::uuid());
                    paths.lock().unwrap().push(path.clone());
                    path
                },
                move |args| receive.lock().unwrap()(args),
            )
        };
        let mut args = json!({"kind":"done", "id":"same-report", "text":"Result: ok"});
        if attached {
            args["attachments"] = json!([{"path":"/w/result.txt"}]);
        } else if matches!(change, Rereport::MixedOrder) {
            args["attachments"] =
                json!([{"path":"/w/result.txt"},{"path":"/w/image.png"},{"path":"/w/edited.txt"}]);
        }
        let mut sender = open(false);
        let first = sender.run("work1", "momo_report", args.clone(), None).await;
        assert!(!first.is_error, "{}", first.text);
        let id = sender.host.outbox().unwrap().pending()[0].id.clone();
        if let Some(dirty) = &dirty {
            assert!(first.text.contains("commit what belongs"), "{}", first.text);
            assert!(queues.lock().unwrap()[0].contains("2 uncommitted file(s)"));
            dirty.store(0, Ordering::Relaxed);
        }
        if settled {
            accept_report(dir.path(), &id);
            sender.redeliver_mail_now().await;
            assert!(sender.host.outbox().unwrap().pending().is_empty());
        }
        if restart {
            sender.host.port().close();
            drop(sender);
            sender = open(new_tab);
        } else if attached {
            *now.lock().unwrap() += UPLOAD_TTL_MS + 1.0;
        }
        let tab = if new_tab { "work9" } else { "work1" };
        if matches!(change, Rereport::AfterConflict | Rereport::MixedOrder) {
            let mut wrong = args.clone();
            if matches!(change, Rereport::MixedOrder) {
                wrong["attachments"].as_array_mut().unwrap().swap(0, 1);
            } else {
                wrong["text"] = json!("rejected input");
            }
            let rejected = sender.run(tab, "momo_report", wrong, None).await;
            assert!(
                rejected.is_error && rejected.text.contains("already names another report"),
                "{}",
                rejected.text
            );
            let after = sender.mailbox.state(tab, "bot1");
            let retry = sender.run(tab, "momo_report", args.clone(), None).await;
            assert!(
                !retry.is_error && retry.text.contains("already delivered"),
                "{}",
                retry.text
            );
            if restart {
                assert!(after.is_none(), "a rejected call changed the mailbox");
            }
        }
        let second = sender.run(tab, "momo_report", args.clone(), None).await;
        if attached {
            let paths = uploads.lock().unwrap();
            assert_eq!(paths.len(), 2);
            assert_ne!(paths[0], paths[1]);
            assert!(queues.lock().unwrap()[0].contains(&paths[0]));
        }
        assert!(
            !second.is_error && second.text.contains("already delivered"),
            "{}",
            second.text
        );
        assert!(sender.mailbox.dispatch_finished(tab, "bot1"));
        // A fresh mailbox must also reject changed inputs against the stored
        // report. Even a Git-looking line in the author's own text counts.
        for (field, replacement) in [
            (
                "text",
                json!(
                    "Result: ok\n\nGit (omp/agent/a): 2 commit(s) not in main yet; 2 uncommitted file(s)."
                ),
            ),
            ("files", json!(["src/a.ts"])),
            ("checks", json!([{"command":"test","passed":true}])),
            ("attachments", json!([{"path":"/w/edited.txt"}])),
            ("attachments", json!([{"path":"/w/renamed.txt"}])),
        ] {
            let mut changed = args.clone();
            changed[field] = replacement;
            let fresh = restart.then(|| open(new_tab));
            let worker = fresh.as_ref().unwrap_or(&sender);
            let rejected = worker.run(tab, "momo_report", changed, None).await;
            assert!(
                rejected.is_error && rejected.text.contains("already names another report"),
                "{field}: {}",
                rejected.text
            );
            if let Some(fresh) = fresh {
                assert!(!fresh.mailbox.dispatch_finished(tab, "bot1"));
                fresh.host.port().close();
            }
        }
        if !settled {
            accept_report(dir.path(), &id);
            sender.redeliver_mail_now().await;
        }
        sender.auto_close("bot1").await.unwrap();
        assert!(sender.host.outbox().unwrap().pending().is_empty());
        assert_eq!(queues.lock().unwrap().len(), 1);
        sender.host.port().close();
    }

    #[tokio::test]
    async fn done_history_original_after_restart_conflict() {
        rereport(true, true, Rereport::AfterConflict).await;
    }

    #[tokio::test]
    async fn done_history_mixed_attachment_order() {
        rereport(false, false, Rereport::MixedOrder).await;
    }

    #[tokio::test]
    async fn done_history_mixed_attachment_order_after_restart() {
        rereport(true, true, Rereport::MixedOrder).await;
    }

    #[tokio::test]
    async fn done_rereport_after_restart_before_acceptance() {
        rereport(true, false, Rereport::Upload).await;
    }

    #[tokio::test]
    async fn done_rereport_after_restart_after_acceptance() {
        rereport(true, true, Rereport::Upload).await;
    }

    #[tokio::test]
    async fn done_rereport_after_upload_expires() {
        rereport(false, true, Rereport::Upload).await;
    }

    #[derive(Clone, Copy)]
    enum FirstHandoff {
        Offline,
        Confirmed,
        LostReply,
    }

    async fn retry_expired_upload(first: FirstHandoff, sweep_first: bool) {
        use crate::agentctl::journal::attachments::UPLOAD_TTL_MS;
        use crate::agentctl::service::work::mail_sender_with_upload;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("outbox.json");
        let queues = Arc::new(Mutex::new(Vec::new()));
        let receiver = Arc::new(Mutex::new(replay_receiver(
            dir.path(),
            false,
            queues.clone(),
        )));
        let now = Arc::new(Mutex::new(1_800_000_000_000.0));
        let uploads = Arc::new(AtomicUsize::new(0));
        let initial = Arc::new(AtomicBool::new(true));
        let open = || {
            let clock = now.clone();
            let paths = uploads.clone();
            let receive = receiver.clone();
            let initial = initial.clone();
            mail_sender_with_upload(
                &file,
                false,
                false,
                None,
                Arc::new(move || *clock.lock().unwrap()),
                move || format!("/up/{}/result.txt", paths.fetch_add(1, Ordering::Relaxed)),
                move |args| {
                    if initial.swap(false, Ordering::Relaxed) {
                        match first {
                            FirstHandoff::Offline => return Err("offline".into()),
                            FirstHandoff::LostReply => {
                                receive.lock().unwrap()(args)?;
                                return Err("lost reply".into());
                            }
                            FirstHandoff::Confirmed => {}
                        }
                    }
                    receive.lock().unwrap()(args)
                },
            )
        };
        let args = json!({"kind":"done","id":"expired","text":"Original /up/0/result.txt\n완료\nResult: ok",
            "attachments":[{"path":"/w/result.txt"}]});
        let mut sender = open();
        let sent = sender.run("work1", "momo_report", args.clone(), None).await;
        let offline = matches!(first, FirstHandoff::Offline);
        assert_eq!(sent.is_error, !matches!(first, FirstHandoff::Confirmed));
        assert_eq!(queues.lock().unwrap().len(), usize::from(!offline));
        let pending = sender.host.outbox().unwrap().pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].details["attachments"][0]["path"],
            "/up/0/result.txt"
        );
        *now.lock().unwrap() += UPLOAD_TTL_MS + 1.0;
        if sweep_first {
            sender.redeliver_mail_now().await;
            assert_eq!(uploads.load(Ordering::Relaxed), 2);
            assert_eq!(queues.lock().unwrap().len(), 1);
            assert!(sender.mailbox.dispatch_finished("work1", "bot1"));
            if !offline {
                assert_eq!(sender.host.outbox().unwrap().pending(), pending);
            }
        }
        if !offline {
            // Force the retry through the persisted outbox, not the live seen map.
            sender.host.port().close();
            sender = open();
        }
        let retry = sender.run("work1", "momo_report", args.clone(), None).await;
        assert!(!retry.is_error, "{}", retry.text);
        let expected = if offline {
            "/up/1/result.txt"
        } else {
            "/up/0/result.txt"
        };
        if offline && !sweep_first {
            assert!(retry.text.contains(expected), "{}", retry.text);
        } else {
            assert!(retry.text.contains("already delivered"), "{}", retry.text);
        }
        let expected_body = pending[0]
            .content
            .split_once("\n</momo-mail>")
            .unwrap()
            .0
            .replace(
                "Attached: /up/0/result.txt",
                &format!("Attached: {expected}"),
            );
        assert!(queues.lock().unwrap()[0].contains(&expected_body));
        assert!(sender.mailbox.dispatch_finished("work1", "bot1"));
        sender.host.port().close();
        let sender = open();
        let pinned = sender.host.outbox().unwrap().pending().pop().unwrap();
        assert_eq!(pinned.details["attachments"][0]["path"], expected);
        assert_eq!(pinned.attachments.as_ref().unwrap().files[0].path, expected);
        assert_eq!(
            pinned.content.split_once("\n</momo-mail>").unwrap().0,
            expected_body
        );
        assert_eq!(pinned.details["text"], args["text"]);
        let again = sender.run("work1", "momo_report", args, None).await;
        assert!(
            !again.is_error && again.text.contains("already delivered"),
            "{}",
            again.text
        );
        assert_eq!(sender.host.outbox().unwrap().pending(), [pinned]);
        accept_report(dir.path(), &pending[0].id);
        sender.redeliver_mail_now().await;
        assert!(sender.host.outbox().unwrap().pending().is_empty());
        assert_eq!(queues.lock().unwrap().len(), 1);
        sender.host.port().close();
    }

    #[tokio::test]
    async fn done_expired_upload_uses_new_path_before_receipt() {
        retry_expired_upload(FirstHandoff::Offline, false).await;
    }

    #[tokio::test]
    async fn done_expired_upload_preserves_confirmed_path() {
        retry_expired_upload(FirstHandoff::Confirmed, false).await;
    }

    #[tokio::test]
    async fn done_expired_upload_recovers_a_lost_reply() {
        retry_expired_upload(FirstHandoff::LostReply, false).await;
    }

    #[tokio::test]
    async fn done_expired_upload_sweep_preserves_quoted_path_before_receipt() {
        retry_expired_upload(FirstHandoff::Offline, true).await;
    }

    #[tokio::test]
    async fn done_expired_upload_sweep_recovers_original_after_lost_reply() {
        retry_expired_upload(FirstHandoff::LostReply, true).await;
    }

    #[tokio::test]
    async fn done_rereport_new_tab_before_acceptance() {
        rereport(true, false, Rereport::NewTab { attached: false }).await;
    }

    #[tokio::test]
    async fn done_rereport_new_tab_after_acceptance() {
        rereport(true, true, Rereport::NewTab { attached: false }).await;
    }

    #[tokio::test]
    async fn done_rereport_new_tab_with_upload_before_acceptance() {
        rereport(true, false, Rereport::NewTab { attached: true }).await;
    }

    #[tokio::test]
    async fn done_rereport_new_tab_with_upload_after_acceptance() {
        rereport(true, true, Rereport::NewTab { attached: true }).await;
    }

    #[tokio::test]
    async fn done_rereport_commit_same_launch() {
        rereport(false, true, Rereport::Commit).await;
    }

    #[tokio::test]
    async fn done_rereport_commit_and_restart() {
        rereport(true, true, Rereport::Commit).await;
    }

    #[tokio::test]
    async fn done_replay_after_a_lost_answer_uses_the_receivers_exact_report() {
        use crate::agentctl::rules::mail::{Mail, MailKind, delivery_for, mail_details, mail_text};
        use crate::agentctl::service::work::mail_sender;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("outbox.json");
        let queues = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sender = mail_sender(
            &file,
            false,
            replay_receiver(dir.path(), true, queues.clone()),
        );
        let mut mail = Mail::new(
            "done-1",
            "work1",
            "Work",
            "bot1",
            MailKind::Done,
            "Original result",
            sender.now(),
        );
        mail.instruction = Some("momo_session_read #806 still working".into());
        let delivery = delivery_for(mail.kind);
        let error = sender
            .host
            .mail("bot1", &mail_text(&mail), &mail_details(&mail), delivery)
            .await
            .unwrap_err();
        assert!(error.message().contains("lost response"));
        accept_done(dir.path());
        sender.host.port().close();
        drop(sender);

        let sender = mail_sender(
            &file,
            true,
            replay_receiver(dir.path(), false, queues.clone()),
        );
        sender.redeliver_mail_now().await;
        assert!(
            sender.host.outbox().unwrap().pending().is_empty(),
            "accepted report remained stuck after restart"
        );
        assert_eq!(queues.lock().unwrap().len(), 1);
        // The same id with a different report must fail both directly and on replay.
        mail.text = "Different result".into();
        let error = sender
            .host
            .mail("bot1", &mail_text(&mail), &mail_details(&mail), delivery)
            .await
            .unwrap_err();
        assert!(error.message().contains("already names another report"));
        sender.redeliver_mail_now().await;
        assert_eq!(sender.host.outbox().unwrap().pending().len(), 1);
        assert_eq!(queues.lock().unwrap().len(), 1);
        sender.host.port().close();
    }

    async fn auto_done_retry(restart: bool, deleted: bool, lost: bool, settle_first: bool) {
        retry_report(restart, deleted, lost, settle_first, None).await;
    }

    async fn retry_report(
        restart: bool,
        deleted: bool,
        lost: bool,
        settle_first: bool,
        path: Option<&str>,
    ) {
        use crate::agentctl::journal::attachments::{
            AttachedSet, AttachmentRef, LandedFile, UPLOAD_TTL_MS, sha256_hex,
        };
        use crate::agentctl::rules::mail::{Mail, MailKind};
        use crate::agentctl::service::work::mail_sender;
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("outbox.json");
        let queues = Arc::new(std::sync::Mutex::new(Vec::new()));
        let receive = replay_receiver(dir.path(), lost, queues.clone());
        let first = AtomicBool::new(true);
        let mut sender = mail_sender(&file, false, move |args| {
            if first.swap(false, Ordering::Relaxed) {
                return Err("worker report offline".into());
            }
            receive(args)
        });
        let mut mail = Mail::new(
            "done-1",
            "work1",
            "Work",
            "bot1",
            MailKind::Done,
            "Result: ok",
            sender.now(),
        );
        mail.instruction = Some("Original board guidance".into());
        if let Some(path) = path {
            mail.attachments = Some(AttachedSet {
                files: vec![LandedFile {
                    file: AttachmentRef {
                        sha256: sha256_hex(b"sample"),
                        name: "result.txt".into(),
                        mime_type: "text/plain".into(),
                        size: 6,
                    },
                    path: path.into(),
                    landed_at: sender.now() - UPLOAD_TTL_MS - 1.0,
                    folder: None,
                }],
                ..Default::default()
            });
        }
        assert!(
            sender
                .mailbox
                .post_during(mail.clone(), Some(1.0))
                .await
                .is_err()
        );
        assert!(!sender.mailbox.dispatch_finished("work1", "bot1"));
        sender.redeliver_mail_now().await;
        assert_eq!(sender.host.outbox().unwrap().pending().len(), 1);
        assert!(!queues.lock().unwrap()[0].contains("Original board guidance"));
        if path.is_some() {
            let pending = sender.host.outbox().unwrap().pending();
            let landed = &pending[0].attachments.as_ref().unwrap().files[0];
            assert_eq!(landed.path, "/up/result.txt");
            assert!(landed.landed_at >= mail.at);
            assert!(queues.lock().unwrap()[0].contains("/up/result.txt"));
        }
        let finished_on_receipt = sender.mailbox.dispatch_finished("work1", "bot1");
        accept_done(dir.path());
        if settle_first {
            sender.redeliver_mail_now().await;
            assert!(sender.host.outbox().unwrap().pending().is_empty());
        }
        // A restart loses the live mailbox. Repost its original report just as
        // auto_done does with state.last, even if the sender tab has since gone.
        let retry = if restart {
            sender.host.port().close();
            sender = mail_sender(
                &file,
                deleted,
                replay_receiver(dir.path(), false, queues.clone()),
            );
            sender
                .mailbox
                .post_during(mail.clone(), Some(1.0))
                .await
                .map(|_| ())
        } else {
            sender
                .auto_close("bot1")
                .await
                .map_err(|error| error.message())
        };
        sender.redeliver_mail_now().await;
        sender.redeliver_mail_now().await;
        assert_eq!(queues.lock().unwrap().len(), 1);
        assert_eq!(
            (
                sender.host.outbox().unwrap().pending().len(),
                sender.mailbox.dispatch_finished("work1", "bot1")
            ),
            (0, true),
            "retry result: {retry:?}"
        );
        retry.unwrap();
        if path.is_some() {
            assert!(finished_on_receipt);
            let mut changed = mail.clone();
            changed.attachments.as_mut().unwrap().files[0].file.sha256 = sha256_hex(b"edited");
            assert!(
                sender
                    .mailbox
                    .post(changed)
                    .await
                    .unwrap_err()
                    .contains("already names another report")
            );
        }
        mail.text = "Another report under the same id".into();
        assert!(
            sender
                .mailbox
                .post(mail)
                .await
                .unwrap_err()
                .contains("already names another report")
        );
        assert!(sender.mailbox.dispatch_finished("work1", "bot1"));
        sender.host.port().close();
    }

    #[tokio::test]
    async fn done_repost_after_settle_restart_and_deletion() {
        auto_done_retry(true, true, false, true).await;
    }

    #[tokio::test]
    async fn done_repost_after_upload_renews_the_same_path() {
        retry_report(false, false, false, true, Some("/up/result.txt")).await;
    }

    #[tokio::test]
    async fn done_repost_after_upload_changes_the_path() {
        retry_report(false, false, false, true, Some("/old/result.txt")).await;
    }

    #[tokio::test]
    async fn done_repost_after_upload_and_restart() {
        retry_report(true, true, false, false, Some("/old/result.txt")).await;
    }

    #[tokio::test]
    async fn done_repost_auto_close_finishes_the_original_dispatch() {
        auto_done_retry(false, false, false, false).await;
    }

    #[tokio::test]
    async fn done_repost_after_outbox_settles_before_auto_close() {
        auto_done_retry(false, false, false, true).await;
    }

    #[tokio::test]
    async fn done_repost_after_restart_keeps_the_confirmed_version() {
        auto_done_retry(true, false, false, false).await;
    }

    #[tokio::test]
    async fn done_repost_after_restart_and_deletion_keeps_the_confirmed_version() {
        auto_done_retry(true, true, false, false).await;
    }

    #[tokio::test]
    async fn done_repost_after_a_lost_reply_keeps_the_attempt_history() {
        auto_done_retry(true, true, true, false).await;
    }

    #[tokio::test]
    async fn done_replay_keeps_a_queued_wake_until_input_acceptance() {
        use crate::agentctl::rules::mail::{Mail, MailKind, delivery_for, mail_details, mail_text};
        use crate::agentctl::service::work::mail_sender;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("outbox.json");
        let queues = Arc::new(std::sync::Mutex::new(Vec::new()));
        let receive = replay_receiver(dir.path(), false, queues.clone());
        let sender = mail_sender(&file, false, move |args| {
            assert!(
                args["content"]
                    .as_str()
                    .unwrap()
                    .ends_with("Initial guidance")
            );
            receive(args)
        });
        let mut mail = Mail::new(
            "done-1",
            "work1",
            "Work",
            "bot1",
            MailKind::Done,
            "Result",
            sender.now(),
        );
        mail.instruction = Some("Initial guidance".into());
        sender
            .host
            .mail(
                "bot1",
                &mail_text(&mail),
                &mail_details(&mail),
                delivery_for(mail.kind),
            )
            .await
            .unwrap();
        sender.mailbox.seed("work1", 2);
        sender.redeliver_mail_now().await;
        assert_eq!(sender.host.outbox().unwrap().pending().len(), 1);
        accept_done(dir.path());
        sender.redeliver_mail_now().await;
        assert!(sender.host.outbox().unwrap().pending().is_empty());
        assert_eq!(queues.lock().unwrap().len(), 1);
        sender.host.port().close();
    }

    #[tokio::test]
    async fn done_replay_of_legacy_outbox_refreshes_only_before_receipt() {
        use crate::agentctl::journal::{system_clock, write_text};
        use crate::agentctl::service::work::mail_sender;
        for deleted in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("outbox.json");
            let queues = Arc::new(std::sync::Mutex::new(Vec::new()));
            let text = "Work finished its turn and is idle now. Its earlier report on this dispatch stands; nothing new was reported.";
            let legacy = json!([{
                "id":"done-1", "sessionPath":"/s/bot.jsonl","from":"/s/work.jsonl",
                "details":{"kind":"done","id":"done-1","from":"work1","text":text},
                "content":format!("<momo-mail from=\"work1\" kind=\"done\">\n{text}\n</momo-mail>\nIt was still working when it reported, so a momo_merge or collect then was early. Ready: #807"),
                "delivery":{"triggerTurn":true,"deliverAs":"followUp"}, "at":system_clock()()
            }]);
            write_text(&file, &legacy.to_string(), Some(0o600)).unwrap();
            if deleted {
                // A failed handoff before receipt must not pin stale guidance.
                let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let count = attempts.clone();
                let sender = mail_sender(&file, false, move |_| {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    Err("receiver offline".into())
                });
                sender.redeliver_mail_now().await;
                assert_eq!(attempts.load(std::sync::atomic::Ordering::Relaxed), 1);
                sender.host.port().close();
            }
            let sender = mail_sender(
                &file,
                deleted,
                replay_receiver(dir.path(), true, queues.clone()),
            );
            sender.redeliver_mail_now().await;
            assert_eq!(sender.host.outbox().unwrap().pending().len(), 1);
            {
                let messages = queues.lock().unwrap();
                assert_eq!(messages.len(), 1);
                let first = &messages[0];
                assert!(!first.contains("is idle now") && !first.contains("#807"));
                assert_eq!(first.contains("momo_session_read"), !deleted);
                assert_eq!(first.contains("worker session was deleted"), deleted);
            }
            accept_done(dir.path());
            sender.host.port().close();
            drop(sender);
            let sender = mail_sender(
                &file,
                true,
                replay_receiver(dir.path(), false, queues.clone()),
            );
            sender.redeliver_mail_now().await;
            assert!(
                sender.host.outbox().unwrap().pending().is_empty(),
                "first delayed delivery was not acknowledged"
            );
            assert_eq!(queues.lock().unwrap().len(), 1);
            sender.host.port().close();
        }
    }

    /// Queues a mail while a turn runs.
    fn queue_mail(lane: &mut AgentBackend, id: &str, details: Value, now_ms: u64) {
        queue_mail_on_tab(lane, "hold1292", id, details, now_ms);
    }

    fn queue_mail_on_tab(
        lane: &mut AgentBackend,
        tab: &str,
        id: &str,
        details: Value,
        now_ms: u64,
    ) {
        let mut details = details;
        details["id"] = json!(id);
        details["from"] = json!(id);
        let request = json!({
            "type":"agent_control_mail", "triggerTurn":true, "details":details,
            "content":format!("<momo-mail from=\"{id}\">\nsays {id}\n</momo-mail>"),
        });
        let running = lane.turn_state.relock().active_turn_in_flight;
        lane.turn_state.relock().active_turn_in_flight = true;
        let inbox = mpsc::unbounded_channel().0;
        lane.receive_mail(&request, tab, "/ada", 1, 1, now_ms, inbox)
            .unwrap();
        lane.turn_state.relock().active_turn_in_flight = running;
    }

    pub(crate) fn test_report_batch(root: &std::path::Path, copy: bool) -> String {
        let mut lane = lane(&root.join("agent-journals"));
        for (i, id) in ["one", "two", "three"].into_iter().enumerate() {
            queue_mail(&mut lane, id, finished(), i as u64 + 1);
        }
        let head = lane.next_queued("hold1292", 10).unwrap();
        let (batch, _) = report_turn(&mut lane, &head.request, None, false);
        assert_eq!(batch.matches("says ").count(), 3);
        assert!(lane.next_queued("hold1292", 11).is_none());
        let (store, id) = lane.mail_store().unwrap();
        let saved = store.catalog_history(&id).unwrap();
        let key = head.request["turnId"].as_str().unwrap();
        assert!(!accepted_report(
            &batch.replace("says two", "edited"),
            key,
            &saved.mail
        ));
        assert!(!accepted_report(
            &format!("{batch} extra"),
            key,
            &saved.mail
        ));
        if copy {
            report_turn(&mut lane, &json!({"message":batch}), None, false);
        }
        crate::sessions::journal_ref(lane.backend, &id)
    }

    fn finished() -> Value {
        json!({ "kind": "done", "result": "ok" })
    }

    #[test]
    fn a_report_that_does_not_say_it_went_well_keeps_a_turn_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        let failed = json!([{ "command": "cargo test", "passed": false }]);
        for (n, (id, details)) in [
            ("ok-a", finished()),
            ("no-verdict", json!({ "kind": "done" })),
            (
                "red",
                json!({ "kind": "done", "result": "ok", "checks": failed }),
            ),
            ("review", json!({ "kind": "review", "result": "ok" })),
            ("blocked", json!({ "kind": "blocked", "result": "ok" })),
            ("asks", json!({ "kind": "question" })),
            ("ok-b", finished()),
        ]
        .into_iter()
        .enumerate()
        {
            queue_mail(&mut lane, id, details, n as u64 + 1);
        }
        let mut turns = Vec::new();
        while let Some(item) = lane.next_queued("hold1292", 10) {
            let (prompt, _) = report_turn(&mut lane, &item.request, None, false);
            let says = prompt.lines().filter_map(|line| line.strip_prefix("says "));
            turns.push(says.map(str::to_owned).collect::<Vec<_>>());
        }
        turns[0].sort();
        assert_eq!(turns[0], ["ok-a", "ok-b"]);
        let alone: Vec<_> = turns[1..].concat();
        assert_eq!(alone, ["no-verdict", "red", "review", "blocked", "asks"]);
        assert_eq!(turns.len(), 6);
    }

    fn queued(lane: &AgentBackend) -> Vec<String> {
        let messages = lane.judge.queue.iter();
        messages
            .map(|item| {
                let text = item.request["message"].as_str().unwrap();
                let said = text.split_once("says ").unwrap().1;
                said.lines().next().unwrap().to_owned()
            })
            .collect()
    }

    #[test]
    fn finished_reports_that_wait_are_read_in_one_turn_and_a_question_keeps_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        for (n, id) in ["done-a", "done-b", "stuck", "done-c"]
            .into_iter()
            .enumerate()
        {
            let details = match id {
                "stuck" => json!({ "kind": "blocked" }),
                _ => finished(),
            };
            queue_mail(&mut lane, id, details, n as u64 + 1);
        }
        let head = lane.next_queued("hold1292", 10).unwrap();
        let (prompt, _) = report_turn(&mut lane, &head.request, None, false);
        assert_eq!(queued(&lane), ["stuck"]);
        for id in ["done-a", "done-b", "done-c"] {
            assert_eq!(
                prompt.matches(&format!("says {id}\n")).count(),
                1,
                "{prompt}"
            );
        }
        assert!(!prompt.contains("says stuck"));
        // Nothing of them is read again, also after a restart.
        let next = lane.next_queued("hold1292", 11).unwrap();
        let (prompt, _) = report_turn(&mut lane, &next.request, None, false);
        assert!(prompt.contains("says stuck") && !prompt.contains("says done"));
        assert!(lane.next_queued("hold1292", 12).is_none());
        let mut restored = lane_with_id(dir.path(), "ag-mail-batch");
        restored.restore_mail(true).unwrap();
        assert!(restored.mail_notes.is_empty());
        let mut held = restored.journaled_mail().unwrap();
        held.sort();
        assert_eq!(held, ["done-a", "done-b", "done-c", "stuck"]);
    }

    /// #1301: a verdict that came later has first claim on the turn's room.
    #[test]
    fn a_report_the_turn_has_no_room_for_keeps_a_turn_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        lane.turn_state.relock().active_turn_in_flight = true;
        for (id, wakes, size) in [
            ("one", true, 15_600),
            ("two", true, 15_600),
            ("memo", false, 1_600),
        ] {
            let kind = if wakes { "done" } else { "note" };
            let end = "\n</momo-mail>";
            let mut content = format!("<momo-mail from=\"{id}\">\nAPPROVE says {id}\n");
            content.push_str(&"x".repeat(size - content.len() - end.len()));
            content.push_str(end);
            let request = json!({
                "type":"agent_control_mail", "triggerTurn":wakes, "content":content,
                "details":{"id":id, "from":id, "kind":kind, "result":"ok"},
            });
            let inbox = mpsc::unbounded_channel().0;
            lane.receive_mail(&request, "hold1292", "/ada", 1, 1, 1, inbox)
                .unwrap();
        }
        lane.turn_state.relock().active_turn_in_flight = false;
        let mut prompts = Vec::new();
        while let Some(item) = lane.next_queued("hold1292", 2) {
            prompts.push(report_turn(&mut lane, &item.request, None, false).0);
        }
        for id in ["one", "two", "memo"] {
            let told = prompts
                .iter()
                .map(|text| text.matches(&format!("says {id}\n")).count());
            assert_eq!(told.sum::<usize>(), 1, "{id} in {} turns", prompts.len());
        }
        assert!(prompts.iter().all(|text| text.len() <= MAIL_BYTES));
        assert!(lane.mail_notes.is_empty());
    }

    #[test]
    fn reports_too_long_for_one_turn_keep_their_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        let long = "x".repeat(MAIL_BYTES / 2);
        for id in ["a", "b", "c"] {
            queue_mail(&mut lane, id, finished(), 1);
            let last = lane.judge.queue.back_mut().unwrap();
            let text = format!("{}{long}", last.request["message"].as_str().unwrap());
            last.request["message"] = json!(text);
        }
        let head = lane.next_queued("hold1292", 2).unwrap();
        report_turn(&mut lane, &head.request, None, false);
        assert_eq!(queued(&lane), ["b", "c"]);
    }

    #[test]
    fn a_paired_groups_question_passes_the_reports_and_no_other_question() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        let asks = json!({ "kind": "question", "roomAway": { "room": "r", "bot": "b" } });
        queue_mail(&mut lane, "done-a", finished(), 1);
        queue_mail(&mut lane, "ask-1", asks.clone(), 2);
        queue_mail(&mut lane, "done-b", finished(), 3);
        queue_mail(&mut lane, "ask-2", asks, 4);
        assert_eq!(queued(&lane), ["ask-1", "ask-2", "done-a", "done-b"]);
        // The question's turn answers it alone.
        let head = lane.next_queued("hold1292", 5).unwrap();
        report_turn(&mut lane, &head.request, None, false);
        assert_eq!(queued(&lane), ["ask-2", "done-a", "done-b"]);
    }

    #[tokio::test]
    async fn queued_mail_lets_the_owners_post_go_first_but_never_waits_for_good() {
        use crate::agentctl::journal::bots::BotRecord;
        use crate::agentctl::journal::rooms::{RoomMessage, RoomRecord, RoomTurn};
        let dir = tempfile::tempdir().unwrap();
        let (events, _tx, _rx) = crate::server::Events::capture();
        let (mut lane, registered) =
            registered_lane(dir.path(), &events, 0x1292_0000_0000, "/ada1292");
        let control = &registered.control;
        let session = &registered.session;
        let tab = registered.tab.as_str();
        control.bots().add(BotRecord {
            id: "ada1292".into(),
            folder: "/ada1292".into(),
            room_chats: vec![session.clone()],
            ..Default::default()
        });
        let mut room = RoomRecord {
            id: "r1292".into(),
            name: "Team".into(),
            members: vec!["ada1292".into()],
            reply_mode: "bot:ada1292".into(),
            threads: [("ada1292".to_owned(), session.clone())].into(),
            ..Default::default()
        };
        room.post(RoomMessage {
            author: "owner".into(),
            text: "Now?".into(),
            turns: vec![RoomTurn {
                bot: "ada1292".into(),
                state: "asked".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        control.rooms().add(room);
        queue_mail_on_tab(&mut lane, tab, "done-a", finished(), 1);
        queue_mail_on_tab(&mut lane, tab, "stuck", json!({ "kind": "blocked" }), 2);
        assert!(lane.next_queued(tab, 1_000).is_none());
        assert!(lane.next_queued(tab, 2_000).is_none());
        assert_eq!(queued(&lane), ["done-a", "stuck"]);
        // It went in: the reports follow.
        let taken = |delivered: bool| {
            control.rooms().change("r1292", |room| {
                room.open_turns_mut(Some("ada1292"))
                    .for_each(|turn| turn.delivered = delivered);
            });
        };
        taken(true);
        assert!(lane.next_queued(tab, 3_000).is_some());
        // One that never goes in holds them for a while only.
        taken(false);
        assert!(lane.next_queued(tab, 4_000).is_none());
        let late = 4_000 + HOLD_MAIL_MS;
        assert!(lane.next_queued(tab, late).is_some());
    }

    #[test]
    fn mail_batch_keeps_newest_decisions_inline_and_every_other_picture_readable() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        let png = |i: u8| [137, 80, 78, 71, 13, 10, 26, 10, i];
        for i in 0..18 {
            let kind = match i {
                0 => "question",
                1 => "blocked",
                2 => "done",
                3 => "review",
                _ => "progress",
            };
            lane.mail_notes.push(report(i, kind, "update", &png(i)));
        }
        let mut input = TurnInput::text("now?");
        lane.include_mail_notes(&mut input);
        assert_eq!(input.attachments.len(), 6);
        let mut inline: Vec<_> = input
            .attachments
            .iter()
            .map(|a| crate::agent::attachments::decoded(a).unwrap()[8])
            .collect();
        inline.sort_unstable();
        assert_eq!(inline, [0, 1, 2, 3, 16, 17]);
        let mut files: Vec<_> = input
            .prompt
            .lines()
            .filter_map(|s| s.strip_prefix("Attached: "))
            .map(|path| std::fs::read(path).unwrap()[8])
            .collect();
        files.sort_unstable();
        assert_eq!(files, (4..16).collect::<Vec<_>>());
        assert!(input.prompt.ends_with("now?"));
    }

    #[test]
    fn mail_batch_caps_a_legacy_wake_before_queueing_and_deduplicates_replay() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        lane.turn_state.relock().active_turn_in_flight = true;
        let mut content = vec![json!({"type":"text","text":"done"})];
        content.extend((0..18u8).map(|i| {
            json!({"type":"image","mimeType":"image/png",
            "data":base64::engine::general_purpose::STANDARD.encode([i])})
        }));
        let request = json!({"type":"agent_control_mail","details":{"id":"legacy","kind":"done"},
            "content":content,"triggerTurn":true});
        for seq in 1..=2 {
            lane.receive_mail(
                &request,
                "tab",
                "/w",
                seq,
                1,
                seq,
                mpsc::unbounded_channel().0,
            )
            .unwrap();
        }
        assert_eq!(lane.judge.queue.len(), 1);
        assert!(AgentTranscriptBridge::saved_picture(
            &lane.transcript.history[0]["content"][1]
        ));
        assert_eq!(lane.outbox[0]["message"]["content"], request["content"]);
        let wake = &lane.judge.queue[0].request;
        assert_eq!(wake["images"].as_array().unwrap().len(), 6);
        assert_eq!(
            wake["message"]
                .as_str()
                .unwrap()
                .matches("Attached: ")
                .count(),
            12
        );
    }

    #[test]
    fn mail_batch_duplicates_leave_room_for_other_images_and_keep_every_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        let mut input = TurnInput::text("compare");
        input.attachments.push(TurnAttachment {
            client_message_id: None,
            name: "wake.png".into(),
            mime_type: "image/png".into(),
            data_base64: Some("AQ==".into()),
            path: None,
        });
        lane.mail_notes.push(report(0, "progress", "first", &[2]));
        for i in 1..=6 {
            lane.mail_notes.push(report(i, "progress", "same", &[1]));
        }
        lane.include_mail_notes(&mut input);
        assert_eq!(input.attachments.len(), 2);
        assert_eq!(attachments::decoded(&input.attachments[1]).unwrap(), [2]);
        for i in 0..=6 {
            assert!(input.prompt.contains(&format!("[momo-mail:{i}]")));
        }
    }

    #[test]
    fn mail_batch_shares_the_byte_budget_with_the_waking_report() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        lane.mail_notes
            .push(report(0, "progress", "first", &[1, 2]));
        let mut input = TurnInput::text("[momo-mail:wake]\nimportant");
        input.turn_id = Some("momo-mail:wake".into());
        let almost_full = vec![0u8; 8 * 1024 * 1024 - 1];
        input.attachments.push(TurnAttachment {
            client_message_id: None,
            name: "wake.png".into(),
            mime_type: "image/png".into(),
            data_base64: Some(base64::engine::general_purpose::STANDARD.encode(almost_full)),
            path: None,
        });
        lane.include_mail_notes(&mut input);
        assert_eq!(input.attachments.len(), 1);
        assert_eq!(input.attachments[0].name, "wake.png");
        assert!(input.prompt.contains("Attached: "));
    }

    #[test]
    fn mail_batch_restores_the_original_request_and_does_not_requeue_shortened_notes() {
        use crate::agent::backends::direct_api::ConversationMessage;
        use crate::agent::journal::{
            JournalHeader, conversation_messages_to_omp_transcript_with_timestamps,
        };
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        let (store, id) = lane.mail_store().unwrap();
        store
            .create_new(&JournalHeader::new(&id, lane.backend))
            .unwrap();
        let long = format!("{}\nAttached: /up/file.png", "stale".repeat(10_000));
        for note in [
            report(1, "progress", &long, &[]),
            report(2, "done", "all done", &[]),
        ] {
            store.append_entry(&id, &note.entry().unwrap()).unwrap();
            lane.mail_notes.push(note);
        }
        let mut input = TurnInput::text("실제 요청");
        lane.include_mail_notes(&mut input);
        assert!(input.prompt.contains("Attached: /up/file.png"));
        assert!(input.prompt.contains("all done"));
        assert!(!input.prompt.contains("stale"));
        // A reader from before external reports cannot obtain the body from
        // this receipt. It can remove both prefixes solely by their end markers.
        let mut legacy = input.prompt.as_str();
        for id in [1, 2] {
            legacy = legacy
                .strip_prefix(&format!("[momo-mail:{id}]\n"))
                .unwrap()
                .split_once(&format!("\n[/momo-mail:{id}]\n\n"))
                .expect("a receipt alone must delimit even a short, unabridged note")
                .1;
        }
        assert_eq!(legacy, "실제 요청");
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 3,
                    message: ConversationMessage::user(input.prompt),
                },
            )
            .unwrap();
        let saved = store.load(&id).unwrap();
        assert!(saved.mail.values().all(|m| m.accepted));
        lane.transcript.hydrate_history(
            "ag-mail-batch",
            conversation_messages_to_omp_transcript_with_timestamps(
                saved.messages,
                &saved.message_timestamps,
            ),
        );
        lane.restore_mail(true).unwrap();
        assert!(lane.mail_notes.is_empty());
        let user = lane
            .transcript
            .history
            .iter()
            .find(|m| m["role"] == "user")
            .unwrap();
        assert_eq!(
            user.pointer("/content/0/text").unwrap_or(&user["content"]),
            "실제 요청"
        );
    }

    #[test]
    fn full_report_survives_sweeps_until_the_receiving_journal_is_deleted() {
        use crate::agentctl::journal::attachments::ATTACHMENT_SWEEP_GRACE_MS;
        let dir = tempfile::tempdir().unwrap();
        let mut receiver = lane(dir.path());
        receiver.registry = Some(Arc::new(AdapterRegistry::with_local_tools_in(
            dir.path().join("agent-journals"),
        )));
        let (journals, id) = receiver.mail_store().unwrap();
        receiver.turn_state.relock().active_turn_in_flight = true;
        let note = report(0, "done", &"완료".repeat(MAIL_BYTES), &[]);
        receiver
            .receive_mail(
                &json!({"type":"agent_control_mail","details":{"id":"done-1","kind":"done"},
                "content":note.content,"triggerTurn":true}),
                "bot1",
                "/ada",
                1,
                1,
                1,
                mpsc::unbounded_channel().0,
            )
            .unwrap();
        let prompt = receiver.judge.queue[0].request["message"].as_str().unwrap();
        let path = PathBuf::from(
            prompt
                .split_once("[Full report: ")
                .unwrap()
                .1
                .split_once(']')
                .unwrap()
                .0,
        );
        drop(receiver);
        let body = note.content.as_str().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        let written = path
            .metadata()
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as f64;
        let sweep = |elapsed: f64| {
            let store = AttachmentStore::with_clock(
                Some(dir.path().join("agent-attachments")),
                Arc::new(move || written + elapsed),
            );
            store.sweep(&HashSet::new())
        };
        assert_eq!(sweep(ATTACHMENT_SWEEP_GRACE_MS), 0);
        let later = 87.0 * 60_000.0;
        sweep(later);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        // A CLI continuation takes the receipts with it before retiring the old journal.
        let continued = "continued";
        let received = journals.catalog_mail(&id).unwrap();
        let backend = journals.header(&id).unwrap().unwrap().backend;
        journals
            .create_new(&crate::agent::journal::JournalHeader::new(
                continued, backend,
            ))
            .unwrap();
        journals
            .append_mail(continued, received.mail.values().next().unwrap())
            .unwrap();
        assert!(journals.delete(&id, None).unwrap());
        assert_eq!(sweep(later), 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        assert!(journals.delete(continued, None).unwrap());
        assert_eq!(sweep(later), 1);
        assert!(!path.exists());
    }

    #[test]
    fn mail_batch_keeps_an_oversized_decision_readable_without_cutting_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        let body = format!("{}\nCHANGES_REQUESTED", "수정".repeat(MAIL_BYTES / 4));
        let note = report(0, "review", &body, &[]);
        let original = note.content.clone();
        lane.mail_notes.push(note);
        let mut input = TurnInput::text("next");
        lane.include_mail_notes(&mut input);
        assert!(input.prompt.len() <= MAIL_BYTES);
        assert!(input.prompt.contains("CHANGES_REQUESTED"));
        let path = input
            .prompt
            .split_once("[Full report: ")
            .unwrap()
            .1
            .split_once(']')
            .unwrap()
            .0;
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            original.as_str().unwrap()
        );
    }

    #[test]
    fn mail_batch_sheds_old_progress_before_questions_decisions_and_the_current_request() {
        let dir = tempfile::tempdir().unwrap();
        let mut lane = lane(dir.path());
        let decisions = [
            ("done", "completed"),
            ("question", "which one?"),
            ("blocked", "missing input"),
            ("review", "verdict"),
            ("note", "APPROVE"),
            ("progress", "CHANGES_REQUESTED"),
        ];
        lane.mail_notes
            .push(report(0, "progress", &"stale".repeat(16_000), &[]));
        for (i, (kind, text)) in decisions.iter().enumerate() {
            lane.mail_notes.push(report(i as u8 + 1, kind, text, &[]));
        }
        lane.mail_notes
            .push(report(7, "note", &"outdated".repeat(10_000), &[]));
        lane.mail_notes
            .push(report(8, "progress", "most recent", &[]));
        let mut input = TurnInput::text("current request");
        lane.include_mail_notes(&mut input);
        assert!(input.prompt.len() <= 32 * 1024, "{}", input.prompt.len());
        for (_, text) in decisions {
            assert!(input.prompt.contains(text));
        }
        assert!(input.prompt.contains("most recent"));
        assert!(!input.prompt.contains("stale"));
        assert!(input.prompt.ends_with("current request"));
        for i in 0..9 {
            assert!(
                input.prompt.contains(&format!("[momo-mail:{i}]\n")),
                "keep journal acknowledgement"
            );
        }
    }
}
