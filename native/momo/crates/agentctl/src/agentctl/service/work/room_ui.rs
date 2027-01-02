//! A group's copy of a chat's momo_ui cards. Read the same successful calls as the chat, bounded by
//! the question's mail, never the preceding question or a later turn of the person's. Only the
//! assistant's prose and declarative messages cross to the group. Answers stay in the chat.

use momo_remote::remote::devices::notices::room_ui_offsets;
use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::a2ui::{MAX_MESSAGES_BYTES, check_a2ui_call, check_room_images, room_calls};
use super::super::host::Deadline;
use super::super::types::ControlTab;
use super::room_asked::AWAY_FIELD;
use super::room_runs::{ASK_FIELD, asked_by};
use super::rooms::POST_MAX;
use crate::agentctl::journal::rooms::{RoomFile, RoomLayout, RoomMessage};
use crate::agentctl::rules::mail::{MAIL_CUSTOM_TYPE, MailKind, delivery_for};
use crate::schedules::engine::without_no_reply_tail;

fn is_mail(m: &Value) -> bool {
    m["role"] == "custom" && m["customType"] == MAIL_CUSTOM_TYPE
}

fn starts_turn(m: &Value) -> bool {
    m["role"] == "user"
        || is_mail(m)
            && m["details"]["kind"]
                .as_str()
                .and_then(MailKind::parse)
                .is_none_or(|kind| delivery_for(kind).trigger_turn)
}

/// The cards and final words must use the same question boundary. A later question can
/// already have replaced the chat's last reply by the time the group checks it.
pub(super) fn turn_messages<'a>(
    history: &'a [Value],
    mail: &str,
) -> Option<(&'a [Value], &'a [Value])> {
    let start = history
        .iter()
        .rposition(|m| is_mail(m) && m["details"]["id"] == mail)?;
    let after = &history[start + 1..];
    Some(after.split_at(after.iter().position(starts_turn).unwrap_or(after.len())))
}

/// A complete replay, including updates and deletions. An empty replay changes nothing. One that
/// deletes every surface can clear a previously posted card, but makes no empty post on its own.
#[derive(Default)]
pub(super) struct RoomUi {
    pub messages: Vec<Value>,
    pub visible: bool,
    pub direct: bool,
    pub files: Vec<RoomFile>,
    pub layout: RoomLayout,
}

impl RoomUi {
    /// A peer's messages are checked against the same catalog and total size cap as a local call.
    pub(super) fn visibility(messages: &Value) -> Option<bool> {
        messages.as_array().filter(|list| !list.is_empty())?;
        let check = check_a2ui_call(Some(messages), &[]);
        check.errors.is_empty().then_some(!check.touched.is_empty())
    }

    pub(super) fn checked(messages: &Value) -> Self {
        let (Value::Array(list), Some(visible)) = (messages, Self::visibility(messages)) else {
            return Self::default();
        };
        Self {
            messages: list.clone(),
            visible,
            ..Self::default()
        }
    }

    /// A bad position cannot supply prose or invalidate an otherwise usable replay.
    pub(super) fn from_post(post: &Value) -> Self {
        let mut ui = Self::checked(&post["uiMessages"]);
        if !ui.messages.is_empty()
            && let Some(text) = post["text"].as_str()
            && text.trim() == text
            && text.chars().count() <= POST_MAX
            && let Some(offsets) = room_ui_offsets(post)
        {
            ui.layout = RoomLayout {
                text: text.to_owned(),
                offsets,
            };
        }
        ui
    }

    pub(super) fn put(self, post: &mut Value) {
        if !self.messages.is_empty() {
            post["uiMessages"] = Value::Array(self.messages);
            if !self.layout.is_empty() {
                post["uiOffsets"] = json!(self.layout.offsets);
                post["text"] = Value::String(self.layout.text);
            }
        }
    }

    /// The last step can already be present, or the outcome may join the text blocks of
    /// a single message. An explicit room post can instead be the final paragraph itself.
    pub(super) fn complete(&mut self, words: &str) -> String {
        if self.layout.is_empty() {
            return words.to_owned();
        }
        let body = &mut self.layout.text;
        let words = remaining_words(body, words);
        if !words.is_empty() {
            // Keep the explicit answer whole when the turn has more prose than one post holds.
            let room = POST_MAX.saturating_sub(words.encode_utf16().count() + 2);
            if body.encode_utf16().count() > room {
                let end = truncate(body, room);
                for at in &mut self.layout.offsets {
                    *at = (*at).min(end);
                }
            }
            if !body.is_empty() {
                body.push_str("\n\n");
            }
            body.push_str(words);
        }
        body.clone()
    }

    /// Keep the lead and tail on either side of an addressed task. Positions in the task
    /// collapse onto the join, and all those in the tail shift by the same amount.
    pub(super) fn owner(&mut self, lead: usize, owner: &str) {
        if self.layout.is_empty() {
            return;
        }
        let removed = self
            .layout
            .text
            .encode_utf16()
            .count()
            .saturating_sub(owner.encode_utf16().count());
        for at in &mut self.layout.offsets {
            if *at > lead {
                *at = lead.max(at.saturating_sub(removed));
            }
        }
        owner.clone_into(&mut self.layout.text);
    }

    /// A tool post can contain words that never appeared in an assistant text block.
    /// Keep those words and the cards already shown, then place new calls in the continuation.
    pub(super) fn update(self, reply: &mut RoomMessage) {
        let RoomLayout { text, offsets } = self.layout;
        if reply.text == text {
            reply.ui_offsets = offsets;
        } else if self.messages.starts_with(&reply.ui_messages)
            && offsets.len() == self.messages.len()
        {
            let prior = reply.ui_messages.len();
            let common = text
                .split("\n\n")
                .zip(reply.text.split("\n\n"))
                .take_while(|(a, b)| a == b)
                .map(|(part, _)| part.len() + 2)
                .sum::<usize>()
                .saturating_sub(2);
            let shared = text[..common].encode_utf16().count();
            let end = reply.text.encode_utf16().count();
            let rest = &text[common..];
            let join = common == 0 && !reply.text.is_empty() && !rest.is_empty();
            if join {
                reply.text.push_str("\n\n");
            }
            reply.text.push_str(rest);
            let limit = truncate(&mut reply.text, POST_MAX.max(end));
            reply.ui_offsets.resize(prior, end);
            reply.ui_offsets.extend(offsets[prior..].iter().map(|&at| {
                if at <= shared {
                    end
                } else {
                    (end + usize::from(join) * 2 + at - shared).min(limit)
                }
            }));
        } else if !reply.ui_offsets.is_empty() && self.messages.starts_with(&reply.ui_messages) {
            reply
                .ui_offsets
                .resize(self.messages.len(), reply.text.encode_utf16().count());
        } else {
            reply.ui_offsets.clear();
        }
        reply.ui_in_room = !self.files.is_empty();
        reply.ui_files = self.files;
        reply.ui_messages = self.messages;
    }

    pub(super) fn saved(messages: Vec<Value>, layout: RoomLayout) -> Self {
        let value = Value::Array(messages);
        match (Self::visibility(&value), value) {
            (Some(visible), Value::Array(messages)) => Self {
                messages,
                visible,
                layout,
                ..Default::default()
            },
            _ => Self::default(),
        }
    }

    /// Keep a deleted card's id and history for deduplication, but no empty row for the person
    /// or a member reading the room. A nonempty replay can only end empty on a deletion.
    pub(super) fn show_post(post: &RoomMessage) -> bool {
        if post.turns.iter().any(|turn| turn.followup.is_some()) {
            return false;
        }
        !post.text.is_empty()
            || !post.attachments.is_empty()
            || post.member_files.is_some()
            || !post.turns.is_empty()
            || !post
                .ui_messages
                .last()
                .is_some_and(|m| m["deleteSurface"].is_object())
            || Self::saved(post.ui_messages.clone(), RoomLayout::default()).visible
    }

    /// Walk the original assistant blocks. Tool results establish success, never display
    /// order. A pending native call needs the prose even before its first result is logged.
    fn of_turn(history: &[Value], mail: &str, pending: bool) -> (Vec<Value>, RoomLayout) {
        let Some((turn, _)) = turn_messages(history, mail) else {
            return Default::default();
        };
        let mut calls = room_calls(turn)
            .into_iter()
            .filter(|call| call.ok)
            .peekable();
        if calls.peek().is_none() && !pending {
            return Default::default();
        }
        let mut messages = Vec::new();
        let mut layout = RoomLayout::default();
        let mut units = 0;
        let mut bytes = 2; // JSON array brackets
        let mut append = |batch: Vec<Value>, at: usize| {
            if batch.is_empty() || bytes > MAX_MESSAGES_BYTES {
                return;
            }
            // Never truncate an envelope, a call, or a UTF-8 path to make it fit.
            bytes += serde_json::to_vec(&batch).map_or(MAX_MESSAGES_BYTES, |b| b.len() - 2)
                + usize::from(!messages.is_empty());
            if bytes <= MAX_MESSAGES_BYTES {
                layout.offsets.extend(std::iter::repeat_n(at, batch.len()));
                messages.extend(batch);
            }
        };
        for (index, message) in turn.iter().enumerate() {
            if message["role"] != "assistant" {
                continue;
            }
            let mut write = |text: &str, units: &mut usize| {
                let text = text.trim();
                if text.is_empty()
                    || *units >= POST_MAX
                    || matches!(message["stopReason"].as_str(), Some("error" | "aborted"))
                {
                    return;
                }
                if *units > 0 {
                    layout.text.push_str("\n\n");
                    *units += 2;
                }
                layout.text.push_str(text);
                *units += text.encode_utf16().count();
                if *units > POST_MAX {
                    *units = truncate(&mut layout.text, POST_MAX);
                }
            };
            if let Some(text) = message["content"].as_str() {
                write(without_no_reply_tail(text), &mut units);
            }
            // A model can split both the marker and a normal mention anywhere. Judge adjacent
            // text together, preserving the original paragraph breaks and call positions.
            let Some(blocks) = message["content"].as_array() else {
                continue;
            };
            let mut next = 0;
            for group in blocks.chunk_by(|a, b| a["type"] == "text" && b["type"] == "text") {
                let position = next;
                next += group.len();
                if group[0]["type"] == "text" {
                    let mut parts: Vec<_> = group
                        .iter()
                        .filter_map(|block| block["text"].as_str())
                        .collect();
                    if parts.len() > 1 {
                        // Map the retained UTF-8 prefix back to the original blocks.
                        let mut kept = without_no_reply_tail(&parts.concat()).len();
                        for part in &mut parts {
                            *part = &part[..kept.min(part.len())];
                            kept -= part.len();
                        }
                    }
                    // A final marker can also occupy a paragraph of its own after real words.
                    while let Some(last) = parts.last_mut() {
                        *last = without_no_reply_tail(last);
                        if !last.trim().is_empty() {
                            break;
                        }
                        parts.pop();
                    }
                    for text in parts {
                        write(text, &mut units);
                    }
                } else if let Some(call) = calls.next_if(|call| call.at == (index, position))
                    && let Some(Value::Array(batch)) = call.messages
                {
                    append(batch, units);
                }
            }
        }
        (messages, layout)
    }
}

/// The outcome joins blocks with a single newline. A tool post can also repeat the
/// complete answer before adding a last paragraph. Never drop part of a word.
fn remaining_words<'a>(body: &str, words: &'a str) -> &'a str {
    let mut previous = body.split_whitespace().rev();
    if words
        .split_whitespace()
        .rev()
        .all(|word| previous.next() == Some(word))
    {
        return "";
    }
    let mut rest = words;
    for word in body.split_whitespace() {
        let Some(after) = rest
            .trim_start()
            .strip_prefix(word)
            .filter(|s| s.is_empty() || s.starts_with(char::is_whitespace))
        else {
            return words;
        };
        rest = after;
    }
    rest.trim_start()
}

fn truncate(text: &mut String, units: usize) -> usize {
    let mut used = 0;
    for (cut, ch) in text.char_indices() {
        if used + ch.len_utf16() > units {
            text.truncate(cut);
            let trimmed = text.trim_end().len();
            used -= text[trimmed..].encode_utf16().count();
            text.truncate(trimmed);
            break;
        }
        used += ch.len_utf16();
    }
    used
}

impl AgentControl {
    /// Native tools finish here before their result enters the transcript. Save the validated
    /// messages with the exact open question now, in case its chat is gone by the time we settle.
    pub(in crate::agentctl::service) fn remember_room_ui(
        &self,
        tab: &ControlTab,
        history: &[Value],
        original: &Value,
        call: &Value,
    ) {
        if !check_room_images(original) {
            return;
        }
        let Some(start) = history
            .iter()
            .rev()
            .find(|m| starts_turn(m))
            .filter(|m| is_mail(m))
        else {
            return;
        };
        let details = &start["details"];
        let (Some(mail), Some(chat), None) = (
            details["id"].as_str(),
            tab.session_path.as_deref(),
            &tab.device,
        ) else {
            return;
        };
        let Some(bot) = self
            .bot_of_folder(&tab.cwd)
            .filter(|bot| bot.room_chat(chat).is_some())
        else {
            return;
        };
        let ours = |name: &str| bot.room_chat(name) == bot.room_chat(chat);
        let (observed, prose) = RoomUi::of_turn(history, mail, true);
        let append = |pending: &mut Vec<Value>, layout: &mut RoomLayout| {
            let at = pending.len();
            pending.extend(call.as_array().into_iter().flatten().cloned());
            let composed = Value::Array(std::mem::take(pending));
            let accepted = RoomUi::visibility(&composed).is_some();
            if let Value::Array(mut messages) = composed {
                if !accepted {
                    messages.truncate(at);
                } else {
                    if messages[..at] == observed {
                        layout.clone_from(&prose);
                    } else if prose.text.starts_with(&layout.text) {
                        // A provider can run multiple tools before flushing any of their results.
                        layout.text.clone_from(&prose.text);
                    }
                    if layout.offsets.len() == at {
                        layout
                            .offsets
                            .resize(messages.len(), layout.text.encode_utf16().count());
                    }
                }
                *pending = messages;
            }
        };
        if let Some(room) = details[ASK_FIELD]["room"].as_str() {
            self.rooms().change(room, |record| {
                if record
                    .threads
                    .get(&bot.id)
                    .is_some_and(|thread| ours(thread))
                    && let Some(seq) = asked_by(record, &bot.id, mail)
                    && let Some(turn) = record
                        .messages
                        .iter_mut()
                        .find(|m| m.seq == seq)
                        .and_then(|m| m.turns.iter_mut().find(|t| t.bot == bot.id && t.open()))
                {
                    append(&mut turn.pending_ui, &mut turn.pending_layout);
                }
            });
        } else if let Some(room) = details[AWAY_FIELD]["room"].as_str() {
            let mut across = self.across();
            if let Some(turn) = across.turn(&bot.id, room, mail)
                && turn.room_chat
                && turn.sent
                && !turn.stopped
                && !turn.over
                && ours(&turn.chat)
            {
                append(&mut turn.pending_ui, &mut turn.pending_layout);
                across.save_asked();
            }
        }
    }

    /// All backends can add prose after the last saved tool result. A missing or
    /// incomplete transcript must not erase a successful call saved with the question.
    pub(super) async fn room_ui(
        &self,
        tab: &ControlTab,
        mail: &str,
        saved: &[Value],
        layout: &RoomLayout,
    ) -> RoomUi {
        let history = self
            .ui_transcript(tab, Deadline::Ms(self.tuning.state_timeout_ms))
            .await;
        RoomUi::replay(&history, mail, saved, layout)
    }
}

impl RoomUi {
    pub(super) fn replay(
        history: &[Value],
        mail: &str,
        saved: &[Value],
        layout: &RoomLayout,
    ) -> RoomUi {
        let (messages, newest) = RoomUi::of_turn(history, mail, !saved.is_empty());
        if !messages.is_empty() && messages.starts_with(saved) {
            let ui = RoomUi::saved(messages, newest);
            if !ui.messages.is_empty() {
                return ui;
            }
        } else if !layout.is_empty() && newest.text.starts_with(&layout.text) {
            return RoomUi::saved(
                saved.to_vec(),
                RoomLayout {
                    text: newest.text,
                    offsets: layout.offsets.clone(),
                },
            );
        }
        RoomUi::saved(saved.to_vec(), layout.clone())
    }
}
