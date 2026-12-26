//! A group's copy of a chat's momo_ui cards. Read the same successful calls as the chat, bounded by
//! the question's mail, never the preceding question or a later turn of the person's. Only the
//! declarative messages cross to the group. The answering form and its result stay in the chat.

use serde_json::Value;

use super::super::AgentControl;
use super::super::a2ui::{MAX_MESSAGES_BYTES, check_a2ui_call, prior_calls_from_messages};
use super::super::host::Deadline;
use super::super::types::ControlTab;
use super::room_asked::AWAY_FIELD;
use super::room_runs::{ASK_FIELD, asked_by};
use crate::agentctl::journal::rooms::RoomMessage;
use crate::agentctl::rules::mail::{MAIL_CUSTOM_TYPE, MailKind, delivery_for};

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

/// A complete replay, including updates and deletions. An empty replay changes nothing. One that
/// deletes every surface can clear a previously posted card, but makes no empty post on its own.
#[derive(Default)]
pub(super) struct RoomUi {
    pub messages: Vec<Value>,
    pub visible: bool,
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
        }
    }

    pub(super) fn saved(messages: Vec<Value>) -> Self {
        let value = Value::Array(messages);
        match (Self::visibility(&value), value) {
            (Some(visible), Value::Array(messages)) => Self { messages, visible },
            _ => Self::default(),
        }
    }

    /// Keep a deleted card's id and history for deduplication, but no empty row for the person
    /// or a member reading the room. A nonempty replay can only end empty on a deletion.
    pub(super) fn show_post(post: &RoomMessage) -> bool {
        !post.text.is_empty()
            || !post.attachments.is_empty()
            || !post.turns.is_empty()
            || !post
                .ui_messages
                .last()
                .is_some_and(|m| m["deleteSurface"].is_object())
            || Self::saved(post.ui_messages.clone()).visible
    }

    fn of_turn(history: &[Value], mail: &str) -> Self {
        let Some(start) = history
            .iter()
            .rposition(|m| is_mail(m) && m["details"]["id"] == mail)
        else {
            return Self::default();
        };
        let after = &history[start + 1..];
        let end = after.iter().position(starts_turn).unwrap_or(after.len());
        let mut messages = Vec::new();
        let mut bytes = 2; // JSON array brackets
        for call in prior_calls_from_messages(&after[..end], None) {
            let Some(Value::Array(batch)) = call.messages.filter(|_| call.ok) else {
                continue;
            };
            if batch.is_empty() {
                continue;
            }
            // Never truncate an envelope, a call, or a UTF-8 path to make it fit.
            bytes += serde_json::to_vec(&batch).map_or(MAX_MESSAGES_BYTES, |b| b.len() - 2)
                + usize::from(!messages.is_empty());
            if bytes > MAX_MESSAGES_BYTES {
                break;
            }
            messages.extend(batch);
        }
        Self::saved(messages)
    }
}

impl AgentControl {
    /// Native tools finish here before their result enters the transcript. Save the validated
    /// messages with the exact open question now, in case its chat is gone by the time we settle.
    pub(in crate::agentctl::service) fn remember_room_ui(
        &self,
        tab: &ControlTab,
        history: &[Value],
        call: &Value,
    ) {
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
        let append = |pending: &mut Vec<Value>| {
            let at = pending.len();
            pending.extend(call.as_array().into_iter().flatten().cloned());
            let composed = Value::Array(std::mem::take(pending));
            let accepted = RoomUi::visibility(&composed).is_some();
            if let Value::Array(mut messages) = composed {
                if !accepted {
                    messages.truncate(at);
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
                    append(&mut turn.pending_ui);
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
                append(&mut turn.pending_ui);
                across.save_asked();
            }
        }
    }

    /// The bridge records successful calls in the chat itself. Read it on this route, including
    /// after a relaunch from a version that didn't keep the calls with the question.
    pub(super) async fn room_ui(&self, tab: &ControlTab, mail: &str, saved: &[Value]) -> RoomUi {
        if saved.is_empty()
            || tab
                .backend
                .is_none_or(|backend| backend == crate::agent::BackendId::Omp)
        {
            let history = self
                .ui_transcript(tab, Deadline::Ms(self.tuning.state_timeout_ms))
                .await;
            let ui = RoomUi::of_turn(&history, mail);
            if !ui.messages.is_empty() {
                return ui;
            }
        }
        RoomUi::saved(saved.to_vec())
    }
}
