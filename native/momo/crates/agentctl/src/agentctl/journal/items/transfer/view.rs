//! The host service owns authorization, confirmation, fencing and activation.
//! This module selects the records moving with a room and projects a recovered
//! archive for the owner, without adding any live item, question or session.
use std::collections::{BTreeMap, BTreeSet};
use std::io;

use serde_json::{Value, json};

use super::super::{ItemQuestion, names_secret};
use super::{Archive, Deserialize, ItemRecord, Serialize, invalid, valid};
use crate::agentctl::journal::rooms::{MEMBERS_MAX, RoomRecord};
use crate::agentctl::service::{text::content_text, types::Content};

#[cfg(test)]
mod tests;

/// Apply the same selection to source capture and destination binding. An
/// unchanged id is a member staying with its current bot on either computer.
/// Such a member requires no transcript lookup, even when its host is offline.
/// Pass a private copy of the approved mapping overlaid with validated roles.
/// This selection is only for board history, never authorship or read cursors.
/// One handoff can target a member whose own identity stays in the room.
/// RoomRecord has no device field. The host verifies device membership and
/// owner confirmation, and Binding checks the destination's local registry.
pub fn moved(
    room: &RoomRecord,
    mapping: &BTreeMap<String, String>,
) -> io::Result<BTreeMap<String, String>> {
    if !valid(&room.id)
        || !(1..=MEMBERS_MAX).contains(&room.members.len())
        || room.members.len() != mapping.len()
    {
        return Err(invalid());
    }
    let mut members = BTreeSet::new();
    let mut targets = BTreeSet::new();
    let mut moving = BTreeMap::new();
    for source in &room.members {
        let target = mapping.get(source).ok_or_else(invalid)?;
        if !valid(source) || !valid(target) || !members.insert(source) {
            return Err(invalid());
        }
        if source == target {
            continue;
        }
        if !targets.insert(target) || mapping.get(target).is_some_and(|next| next != target) {
            return Err(invalid());
        }
        moving.insert(source.clone(), target.clone());
    }
    Ok(moving)
}

fn masked(text: &str) -> String {
    crate::redact::secret_lines(&text.split('\n').map(str::to_owned).collect::<Vec<_>>()).join("\n")
}

fn secret(question: &ItemQuestion) -> bool {
    names_secret(&question.text) || question.decisions.iter().any(|d| names_secret(&d.question))
}

// Unlike the bounded question inbox, item_event retains the original ask
// (including all the decisions). Only its own earlier ask can clear a legacy
// answer for display. A missing or secret prompt never does.
fn public_ask_ids(item: &ItemRecord) -> BTreeSet<u64> {
    item.events
        .iter()
        .filter(|event| {
            event.kind == "asked"
                && event
                    .text
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty() && !names_secret(text))
        })
        .map(|event| event.id)
        .collect()
}

// The board event and its pending notice may still hold the original free
// text after question_history withheld it. Prefer the stored answer when
// available, including an explicit withholding of that answer.
pub(super) fn protect(snapshot: &mut super::Snapshot) {
    let mut answers = BTreeMap::new();
    for entry in &mut snapshot.questions {
        entry.key = crate::sha256_hex(entry.key.as_bytes());
        if secret(&entry.question) {
            entry.answer = None;
            entry.answers.clear();
        }
        if entry.source == "item"
            && let Some(item) = &entry.item
        {
            answers.insert((item.as_str(), entry.question.id), entry.answer.as_deref());
        }
    }
    for board in snapshot.boards.values_mut() {
        let mut withheld = BTreeSet::new();
        for history in &mut board.items {
            let item = &mut history.item;
            let public = public_ask_ids(item);
            for event in &mut item.events {
                if event.kind == "answered"
                    && let Some(text) = event.text.take()
                {
                    let kept = event
                        .question
                        .and_then(|id| answers.get(&(item.id.as_str(), id)))
                        .copied();
                    if kept.is_none() && event.question.is_some_and(|id| public.contains(&id)) {
                        event.text = Some(text);
                        continue;
                    }
                    let kept = kept.flatten();
                    if kept != Some(text.as_str()) && !text.is_empty() {
                        withheld.insert(text);
                    }
                    event.text = kept.map(str::to_owned);
                }
            }
        }
        let protect_text = |text: &mut String| {
            // Do not repeatedly substitute into the redaction marker.
            if withheld.iter().any(|value| text.contains(value)) {
                *text = crate::redact::REDACTED_SECRET.into();
            } else {
                *text = masked(text);
            }
        };
        for line in board.chats.values_mut().flatten() {
            protect_text(&mut line.text);
        }
        for history in &mut board.items {
            let item = &mut history.item;
            protect_text(&mut item.title);
            for text in [
                &mut item.description,
                &mut item.done_means,
                &mut item.close_note,
            ]
            .into_iter()
            .flatten()
            {
                protect_text(text);
            }
            if let Some(wait) = &mut item.wait {
                protect_text(&mut wait.text);
            }
            if let Some(q) = &mut item.question {
                protect_text(&mut q.text);
                for text in &mut q.options {
                    protect_text(text);
                }
                for decision in &mut q.decisions {
                    protect_text(&mut decision.question);
                    for text in &mut decision.options {
                        protect_text(text);
                    }
                }
            }
            for event in &mut item.events {
                for text in [
                    &mut event.text,
                    &mut event.note,
                    &mut event.before,
                    &mut event.after,
                ]
                .into_iter()
                .flatten()
                {
                    protect_text(text);
                }
            }
            for link in &mut item.links {
                if let Some(title) = &mut link.title {
                    protect_text(title);
                }
                if link.kind == "url" || link.kind == "pr" {
                    protect_text(&mut link.target);
                }
            }
            for check in &mut item.evidence {
                protect_text(&mut check.command);
            }
            for delivery in history.deliveries.values_mut() {
                protect_text(&mut delivery.input);
            }
        }
        let paths: BTreeSet<_> = board.sessions().collect();
        for (path, notice) in &mut snapshot.notices {
            if paths.contains(path.as_str()) {
                protect_text(&mut notice.text);
            }
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Speaker {
    User,
    Assistant,
    Report,
}

/// No transcript replay data, raw tool calls, provider metadata, grants or cards.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Line {
    role: Speaker,
    text: String,
    at: Option<u64>,
}

pub(super) fn transcript(rows: Vec<Value>) -> Vec<Line> {
    let mut private_reply = false;
    let mut messages = Vec::new();
    for mut row in rows {
        if row["display"] == false || row["hidden"] == true || row["attribution"] == "continuation"
        {
            continue;
        }
        let role = match row["role"].as_str() {
            Some("user") => Speaker::User,
            Some("assistant") => Speaker::Assistant,
            Some("custom") if row["customType"] == "momo.mail" => Speaker::Report,
            _ => continue,
        };
        let Ok(content) = serde_json::from_value::<Content>(row["content"].take()) else {
            continue;
        };
        let text = content_text(Some(&content));
        if text.is_empty() {
            continue;
        }
        let text = if role == Speaker::User && private_reply {
            crate::redact::REDACTED_SECRET.to_owned()
        } else {
            masked(&text)
        };
        if role != Speaker::Report {
            private_reply = role == Speaker::Assistant && names_secret(&text);
        }
        messages.push(Line {
            role,
            text,
            at: row["timestamp"].as_u64(),
        });
    }
    messages
}

/// Descriptive only. A new action requires a fresh assignment through the
/// target bot and any new question requires a new asking event on that board.
fn handoff(item: &ItemRecord, paused: bool, done: &BTreeSet<&str>) -> Option<&'static str> {
    if !item.is_open() {
        return None;
    }
    Some(if paused {
        "paused"
    } else if item.question.is_some() || item.status == "needs_you" {
        "askAgain"
    } else if item.wait.is_some()
        || item.status == "waiting"
        || item.snoozed_until.is_some()
        || item
            .after
            .as_deref()
            .is_some_and(|parent| !done.contains(parent))
    {
        "reviewWait"
    } else {
        "newAssignment"
    })
}

fn item_view(item: &ItemRecord, paused: bool, done: &BTreeSet<&str>) -> Value {
    let links: Vec<_> = item
        .links
        .iter()
        .map(|link| json!({"kind":link.kind,"title":link.title.as_deref().map(masked)}))
        .collect();
    let public = public_ask_ids(item);
    let events: Vec<_> = item.events.iter().map(|event| {
        let text = match event.kind.as_str() {
            "answered" if !event.question.is_some_and(|id| public.contains(&id)) => None,
            "linked" => None,
            _ => event.text.as_deref().map(masked),
        };
        json!({
            "at":event.at, "actor":event.actor, "kind":event.kind, "text":text,
            "note":event.note.as_deref().map(masked), "field":event.field,
            "before":event.before.as_deref().map(masked), "after":event.after.as_deref().map(masked)
        })
    }).collect();
    json!({
        "sourceItem":item.id,"number":item.number,"status":item.status,
        "title":masked(&item.title), "description":item.description.as_deref().map(masked),
        "doneMeans":item.done_means.as_deref().map(masked), "after":item.after,
        "wait":item.wait.as_ref().map(|w|masked(&w.text)),
        "question":item.question.as_ref().map(|q|masked(&q.text)),
        "links":links, "events":events, "handoff":handoff(item,paused,done)
    })
}

/// Only after owner authorization and activation, on an archive recovered
/// with the separately confirmed binding. Never return a Snapshot to a page.
pub fn owner_history(archive: &Archive) -> io::Result<Value> {
    let records = archive.records().ok_or_else(invalid)?;
    records.validate()?;
    let mut boards = Vec::new();
    for (id, board) in &records.boards {
        let target = archive.binding.bots.get(id).ok_or_else(invalid)?;
        let target_paused = archive.binding.paused_targets.contains(target);
        let done = board
            .items
            .iter()
            .filter(|h| h.item.status == "done")
            .map(|h| h.item.id.as_str())
            .collect();
        let items: Vec<_> = board
            .items
            .iter()
            .map(|h| item_view(&h.item, board.paused || target_paused, &done))
            .collect();
        let mut chats = Vec::new();
        for (path, messages) in &board.chats {
            let kind = if board.home.as_ref() == Some(path) {
                "home"
            } else if board.room_chats.contains(path) {
                "room"
            } else {
                "other"
            };
            let lines: Vec<_> = messages
                .iter()
                .map(|line| json!({"role":line.role, "at":line.at,"text":masked(&line.text)}))
                .collect();
            chats.push(json!({"kind":kind,"messages":lines}));
        }
        boards.push(json!({"sourceBot":id,"targetBot":target,"paused":board.paused,"targetPaused":target_paused,"items":items,"chats":chats}));
    }
    let questions: Vec<_> = records.questions.iter().map(|entry| {
        json!({
            "source":entry.source, "sourceBot":entry.bot, "sourceItem":entry.item,
            "title":masked(&entry.title), "question":masked(&entry.question.text),
            "outcome":entry.outcome, "answer":entry.answer.as_deref().filter(|_|!secret(&entry.question) && matches!(entry.source.as_str(),"ask"|"item")).map(masked),
            "confirmed":entry.confirmed, "at":entry.at
        })
    }).collect();
    Ok(json!({"boards":boards, "questions":questions}))
}
