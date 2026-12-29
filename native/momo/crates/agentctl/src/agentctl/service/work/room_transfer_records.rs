//! The host service owns authorization, confirmation, fencing and activation.
//! This module selects the records moving with a room and projects a recovered
//! archive for the owner, without adding any live item, question or session.
use std::collections::{BTreeMap, BTreeSet};
use std::io;

use serde_json::{Value, json};

use crate::agentctl::journal::items::transfer::Archive;
use crate::agentctl::journal::rooms::{MEMBERS_MAX, RoomRecord};
use crate::agentctl::service::{text::content_text, types::Content};

#[cfg(test)]
mod tests;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid room history or member mapping",
    )
}

/// Apply the same selection to source capture and destination binding. An
/// unchanged id is a member staying with its current bot on either computer.
/// Such a member requires no transcript lookup, even when its host is offline.
pub fn moved(
    room: &RoomRecord,
    mapping: &BTreeMap<String, String>,
) -> io::Result<BTreeMap<String, String>> {
    let valid = |id: &str| !id.is_empty() && id.trim() == id && !id.chars().any(char::is_control);
    if !valid(&room.id)
        || !(1..=MEMBERS_MAX).contains(&room.members.len())
        || room.members.len() != mapping.len()
    {
        return Err(invalid());
    }
    let mut targets = BTreeSet::new();
    let mut moving = BTreeMap::new();
    for source in &room.members {
        let target = mapping.get(source).ok_or_else(invalid)?;
        if !valid(source) || !valid(target) || !targets.insert(target) {
            return Err(invalid());
        }
        if source != target {
            moving.insert(source.clone(), target.clone());
        }
    }
    Ok(moving)
}

fn masked(text: &str) -> String {
    crate::redact::secret_lines(&text.split('\n').map(str::to_owned).collect::<Vec<_>>()).join("\n")
}

fn words(value: &Value) -> Option<String> {
    value.as_str().map(masked)
}

fn message(row: &Value) -> Option<Value> {
    let role = match row["role"].as_str()? {
        "user" => "user",
        "assistant" => "assistant",
        "custom" if row["customType"] == "momo.mail" && row["display"] != false => "report",
        _ => return None,
    };
    let content: Content = serde_json::from_value(row["content"].clone()).ok()?;
    let text = content_text(Some(&content));
    (!text.is_empty())
        .then(|| json!({"role":role,"text":masked(&text),"at":row["timestamp"].as_u64()}))
}

fn item(row: &Value) -> io::Result<Value> {
    let item = &row["item"];
    let events: Vec<_> = item["events"].as_array().ok_or_else(invalid)?.iter().map(|event| {
        json!({
            "at":event["at"], "actor":event["actor"], "kind":event["kind"],
            "text":words(&event["text"]), "note":words(&event["note"]),
            "field":event["field"], "before":words(&event["before"]), "after":words(&event["after"])
        })
    }).collect();
    Ok(json!({
        "sourceItem":item["id"],"number":item["number"],"status":item["status"],
        "title":words(&item["title"]), "description":words(&item["description"]),
        "doneMeans":words(&item["doneMeans"]), "after":item["after"],
        "wait":words(&item["wait"]["text"]), "question":words(&item["question"]["text"]),
        "events":events
    }))
}

/// Call only after the owner route has checked activation and recovered this
/// archive using the separately confirmed binding. The serialized snapshot
/// is private host data. Whitelist plain history fields, including for old
/// transcripts containing tool calls, command results and interactive cards.
pub fn owner_history(archive: &Archive) -> io::Result<Value> {
    archive.records().ok_or_else(invalid)?.validate()?;
    let data = serde_json::to_value(archive)?;
    let mapping = data["binding"]["bots"].as_object().ok_or_else(invalid)?;
    let records = &data["records"];
    let mut boards = Vec::new();
    for (id, board) in records["boards"].as_object().ok_or_else(invalid)? {
        let target = mapping
            .get(id)
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        let items = board["items"]
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .map(item)
            .collect::<io::Result<Vec<_>>>()?;
        let mut chats = Vec::new();
        let rooms = board["roomChats"].as_array().ok_or_else(invalid)?;
        for (path, transcript) in board["chats"].as_object().ok_or_else(invalid)? {
            let messages: Vec<_> = transcript
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .filter_map(message)
                .collect();
            let kind = if board["home"] == path.as_str() {
                "home"
            } else if rooms.iter().any(|room| room == path.as_str()) {
                "room"
            } else {
                "other"
            };
            chats.push(json!({"kind":kind, "messages":messages}));
        }
        boards.push(json!({
            "sourceBot":id, "targetBot":target, "paused":board["paused"], "items":items, "chats":chats
        }));
    }
    let questions: Vec<_> = records["questions"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|entry| {
            json!({
                "source":entry["source"], "sourceBot":entry["bot"], "sourceItem":entry["item"],
                "title":words(&entry["title"]), "question":words(&entry["question"]["text"]),
                "outcome":entry["outcome"], "answer":words(&entry["answer"]),
                "confirmed":entry["confirmed"], "at":entry["at"]
            })
        })
        .collect();
    Ok(json!({"boards":boards, "questions":questions}))
}
