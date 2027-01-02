//! A room move takes the retained history, never a feed page or a database file.
//! All identifiers below are relative to the source store. In particular an "asked"
//! event, an owner receipt and an undelivered letter must never enter the destination's
//! live Items, question inbox, outbox, schedule service or session catalog.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::super::bots::{BotRecord, BotWorker};
use super::storage::sql;
use super::{ItemMail, ItemRecord, Items, MemoryChange, QuestionEntry, STATUSES};
use crate::agentctl::rules::mail::Mail;

// Both forms of transfer use the same full-history reader and validation.
mod chats;
#[path = "ownership.rs"]
pub mod ownership;
mod view;
pub use chats::Transcripts;
pub use view::{moved, owner_history};
mod archive;
pub use archive::Archive;
#[cfg(test)]
mod tests;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Inconsistent bot history")
}

#[derive(Debug)]
pub(crate) struct HeldWorker {
    pub bot: String,
    pub number: u32,
    pub generation: u64,
    pub device: Option<String>,
    pub reserved: bool,
    pub revoked: bool,
}

impl std::fmt::Display for HeldWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Item #{} worker generation {} has not stopped",
            self.number, self.generation
        )
    }
}

impl std::error::Error for HeldWorker {}

fn worker_busy() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, "A bot worker has not stopped")
}

fn valid(id: &str) -> bool {
    !id.is_empty() && id.trim() == id && !id.chars().any(char::is_control)
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    owner: String,
    boards: BTreeMap<String, Board>,
    requests: BTreeMap<String, Outcome>,
    notices: Vec<(String, Mail)>,
    questions: Vec<QuestionEntry>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Board {
    paused: bool,
    items_seen: u64,
    // None is significant. Legacy boards cannot infer a counter from surviving rows.
    last_issued: Option<u32>,
    items: Vec<History>,
    changes: Vec<(i64, f64, MemoryChange)>,
    home: Option<String>,
    room_chats: Vec<String>,
    superseded: BTreeMap<String, String>,
    workers: Vec<BotWorker>,
    chats: BTreeMap<String, Vec<view::Line>>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    item: ItemRecord,
    assignment: Option<Assignment>,
    deliveries: BTreeMap<String, ItemMail>,
}

// No launch key, process tag, worker authority, account or open request.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Assignment {
    generation: u64,
    review: bool,
    requested_by: String,
    device: Option<String>,
    session: Option<String>,
    released: bool,
    revoked: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Outcome {
    ids: Vec<String>,
    changed: Vec<Change>,
    refused: Option<String>,
    #[serde(default)]
    refused_items: Vec<(String, String, Option<u64>)>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    id: String,
    bot: String,
    version: u32,
}

impl Outcome {
    // One owner operation can span boards, including bots staying on another host.
    fn restrict(&mut self, ids: &BTreeMap<&str, &str>) -> bool {
        self.ids.retain(|id| ids.contains_key(id.as_str()));
        self.changed
            .retain(|c| ids.get(c.id.as_str()) == Some(&c.bot.as_str()));
        self.refused_items
            .retain(|(bot, id, _)| ids.get(id.as_str()) == Some(&bot.as_str()));
        !(self.ids.is_empty() && self.changed.is_empty() && self.refused_items.is_empty())
    }
}

fn rows<T: serde::de::DeserializeOwned>(
    db: &rusqlite::Connection,
    query: &str,
    key: &str,
) -> io::Result<Vec<T>> {
    let mut stmt = db.prepare(query).map_err(sql)?;
    stmt.query_map([key], |row| row.get::<_, String>(0))
        .map_err(sql)?
        .map(|row| Ok(serde_json::from_str(&row.map_err(sql)?)?))
        .collect()
}

fn read_board(
    db: &rusqlite::Connection,
    bot: &BotRecord,
    chats: BTreeMap<String, Vec<view::Line>>,
) -> io::Result<Board> {
    let last_issued = db
        .query_row(
            "SELECT last_issued FROM item_board WHERE bot=?1",
            [&bot.id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)?;
    let mut items = Vec::new();
    for mut item in rows::<ItemRecord>(
        db,
        "SELECT current_json FROM item WHERE bot=?1 ORDER BY ordinal",
        &bot.id,
    )? {
        item.events = rows(
            db,
            "SELECT event_json FROM item_event WHERE item=?1 ORDER BY position",
            &item.id,
        )?;
        item.origin = item.group_origin().cloned();
        let assignment = item.work.take().map(|work| Assignment {
            generation: work.generation,
            review: work.review,
            requested_by: work.requested_by,
            device: work.device,
            session: work.session,
            released: work.released,
            revoked: work.revoked,
        });
        items.push(History {
            assignment,
            deliveries: std::mem::take(&mut item.mail),
            item,
        });
    }
    let mut stmt = db
        .prepare("SELECT id,at,change_json FROM bot_memory_change WHERE bot=?1 ORDER BY id")
        .map_err(sql)?;
    let mut cursor = stmt.query([&bot.id]).map_err(sql)?;
    let mut changes = Vec::new();
    while let Some(row) = cursor.next().map_err(sql)? {
        let text: String = row.get(2).map_err(sql)?;
        changes.push((
            row.get(0).map_err(sql)?,
            row.get(1).map_err(sql)?,
            serde_json::from_str(&text)?,
        ));
    }
    Ok(Board {
        paused: bot.paused,
        items_seen: bot.items_seen,
        last_issued,
        items,
        changes,
        home: bot.home.clone(),
        room_chats: bot.room_chats.clone(),
        superseded: bot.superseded_sessions.clone(),
        workers: bot.workers.clone(),
        chats,
    })
}

impl Board {
    fn sessions(&self) -> impl Iterator<Item = &str> {
        self.chats
            .keys()
            .chain(self.superseded.keys())
            .chain(self.items.iter().map(|h| &h.item.session))
            .map(String::as_str)
    }
}

fn sessions(bot: &BotRecord) -> BTreeSet<&str> {
    bot.home
        .iter()
        .chain(&bot.sessions)
        .chain(&bot.room_chats)
        .chain(bot.superseded_sessions.keys())
        .chain(bot.chat_pins.iter().map(|pin| &pin.path))
        .map(String::as_str)
        .collect()
}

fn selected<'a>(bots: &'a [BotRecord], id: &str) -> io::Result<&'a BotRecord> {
    let mut exact = bots.iter().filter(|bot| bot.id == id);
    let bot = exact.next().ok_or_else(invalid)?;
    if !valid(id) || exact.next().is_some() || bot.moving.is_some() {
        return Err(invalid());
    }
    Ok(bot)
}

fn read(
    store: &Items,
    bots: &[BotRecord],
    ids: &BTreeSet<String>,
    transcript: impl FnMut(&BotRecord, &str) -> io::Result<Vec<Value>>,
) -> io::Result<Snapshot> {
    read_review(store, bots, ids, &BTreeSet::new(), transcript)
}

// Only a local comparison may account for assignments that the owner
// will be asked to pause. Export and import still validate every hold.
fn read_review(
    store: &Items,
    bots: &[BotRecord],
    ids: &BTreeSet<String>,
    pausing: &BTreeSet<&str>,
    mut transcript: impl FnMut(&BotRecord, &str) -> io::Result<Vec<Value>>,
) -> io::Result<Snapshot> {
    if !store.unsaved_questions.is_empty() || ids.is_empty() {
        return Err(invalid());
    }
    let tx = store.db.unchecked_transaction().map_err(sql)?;
    let owner = store.question_owner()?;
    let mut boards = BTreeMap::new();
    for id in ids {
        let bot = selected(bots, id)?;
        let mut chats = BTreeMap::new();
        for path in sessions(bot) {
            if !valid(path) {
                return Err(invalid());
            }
            chats.insert(path.to_string(), view::transcript(transcript(bot, path)?));
        }
        boards.insert(id.clone(), read_board(&tx, bot, chats)?);
    }
    let paths = session_index(&boards)?;
    if bots
        .iter()
        .filter(|b| !ids.contains(&b.id))
        .any(|b| sessions(b).iter().any(|name| paths.contains_key(name)))
    {
        return Err(invalid());
    }
    let index = item_index(&boards);
    let mut requests = BTreeMap::new();
    {
        let mut stmt = tx
            .prepare("SELECT id,result_json FROM item_request")
            .map_err(sql)?;
        let mut cursor = stmt.query([]).map_err(sql)?;
        while let Some(row) = cursor.next().map_err(sql)? {
            let text: String = row.get(1).map_err(sql)?;
            let mut result: Outcome = serde_json::from_str(&text)?;
            if result.restrict(&index) {
                requests.insert(row.get(0).map_err(sql)?, result);
            }
        }
    }
    // Retain insertion order across the selected chats without reading mail
    // from unrelated boards or consuming the outbox's delivery cursor.
    let notices = rows(
        &tx,
        "SELECT json_array(session,json(mail_json)) FROM item_mail
         WHERE session IN (SELECT value FROM json_each(?1)) ORDER BY rowid",
        &serde_json::to_string(&paths.keys().collect::<Vec<_>>())?,
    )?;
    let mut questions = Vec::new();
    {
        let mut stmt = tx
            .prepare("SELECT entry_json FROM question_history ORDER BY id")
            .map_err(sql)?;
        let mut cursor = stmt.query([]).map_err(sql)?;
        while let Some(row) = cursor.next().map_err(sql)? {
            let text: String = row.get(0).map_err(sql)?;
            let entry: QuestionEntry = serde_json::from_str(&text)?;
            if belongs(&entry, &boards, &paths) {
                questions.push(entry);
            }
        }
    }
    tx.commit().map_err(sql)?;
    let mut snapshot = Snapshot {
        owner,
        boards,
        requests,
        notices,
        questions,
    };
    view::protect(&mut snapshot);
    snapshot.validate_review(pausing)?;
    Ok(snapshot)
}

fn item_index(boards: &BTreeMap<String, Board>) -> BTreeMap<&str, &str> {
    boards
        .iter()
        .flat_map(|(id, board)| {
            board
                .items
                .iter()
                .map(move |h| (h.item.id.as_str(), id.as_str()))
        })
        .collect()
}

fn session_index(boards: &BTreeMap<String, Board>) -> io::Result<BTreeMap<&str, &str>> {
    let mut index = BTreeMap::new();
    for (id, board) in boards {
        for path in board.sessions() {
            if !valid(path) || index.insert(path, id.as_str()).is_some_and(|old| old != id) {
                return Err(invalid());
            }
        }
    }
    Ok(index)
}

fn belongs(
    entry: &QuestionEntry,
    boards: &BTreeMap<String, Board>,
    paths: &BTreeMap<&str, &str>,
) -> bool {
    match entry.source.as_str() {
        "item" | "access" => entry.bot.as_ref().is_some_and(|id| boards.contains_key(id)),
        "ask" | "approval" => entry
            .session
            .as_deref()
            .is_some_and(|path| paths.contains_key(path)),
        _ => false,
    }
}

impl Snapshot {
    pub fn validate(&self) -> io::Result<()> {
        self.validate_review(&BTreeSet::new())
    }

    fn validate_review(&self, pausing: &BTreeSet<&str>) -> io::Result<()> {
        let paths = session_index(&self.boards)?;
        let ids = item_index(&self.boards);
        let mut events = HashSet::new();
        let mut count = 0;
        for board in self.boards.values() {
            for h in &board.items {
                // A reservation, including a revoked worker still stopping,
                // blocks preview on the source and validation on the peer.
                if let Some(work) = h.assignment.as_ref().filter(|work| !work.released)
                    && !pausing.contains(h.item.id.as_str())
                {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        HeldWorker {
                            bot: h.item.bot.clone(),
                            number: h.item.number,
                            generation: work.generation,
                            device: work.device.clone(),
                            reserved: work.session.is_none(),
                            revoked: work.revoked,
                        },
                    ));
                }
                count += 1;
                for e in &h.item.events {
                    if e.id == 0 || !events.insert(e.id) {
                        return Err(invalid());
                    }
                }
            }
        }
        if !valid(&self.owner) || self.boards.is_empty() || ids.len() != count {
            return Err(invalid());
        }
        for (id, board) in &self.boards {
            if !valid(id)
                || board
                    .home
                    .as_ref()
                    .is_some_and(|s| !board.chats.contains_key(s))
                || board
                    .room_chats
                    .iter()
                    .any(|s| !board.chats.contains_key(s))
                || board.superseded.iter().any(|(old, new)| {
                    !board.chats.contains_key(old)
                        || !board.chats.contains_key(new)
                        || board.superseded.contains_key(new)
                })
            {
                return Err(invalid());
            }
            let mut numbers = HashSet::new();
            let mut predecessors = BTreeMap::new();
            for h in &board.items {
                let item = &h.item;
                if !valid(&item.id)
                    || item.bot != *id
                    || item.number == 0
                    || !numbers.insert(item.number)
                    || board.last_issued.is_some_and(|n| n < item.number)
                    || item.work.is_some()
                    || !item.mail.is_empty()
                    || !STATUSES.contains(&item.status.as_str())
                    || item.title.trim().is_empty()
                    || item
                        .after
                        .as_ref()
                        .is_some_and(|p| p == &item.id || ids.get(p.as_str()) != Some(&id.as_str()))
                {
                    return Err(invalid());
                }
                if let Some(parent) = &item.after {
                    predecessors.insert(&item.id, parent);
                }
                // The legacy importer accepted references to a pruned prefix.
                let lowest = item.events.iter().map(|e| e.id).min();
                let pruned = |q| q > 0 && lowest.is_some_and(|lo| q < lo) && !events.contains(&q);
                let mut earlier = HashSet::new();
                for event in &item.events {
                    if event
                        .question
                        .is_some_and(|q| !earlier.contains(&q) && !pruned(q))
                    {
                        return Err(invalid());
                    }
                    earlier.insert(event.id);
                }
                if let Some(q) = &item.question
                    && !(earlier.contains(&q.id)
                        || pruned(q.id)
                        || q.id == 0 && item.events.is_empty())
                {
                    return Err(invalid());
                }
            }
            // Consume each edge once, including on long chains and shared tails.
            while let Some((first, mut next)) = predecessors.pop_first() {
                let mut chain = HashSet::from([first]);
                loop {
                    if !chain.insert(next) {
                        return Err(invalid());
                    }
                    let Some(parent) = predecessors.remove(next) else {
                        break;
                    };
                    next = parent;
                }
            }
        }
        let mut keys = HashSet::new();
        for entry in &self.questions {
            if !belongs(entry, &self.boards, &paths)
                || !keys.insert(&entry.key)
                || entry.source == "item"
                    && entry.item.as_deref().and_then(|i| ids.get(i).copied())
                        != entry.bot.as_deref()
            {
                return Err(invalid());
            }
        }
        let mut mail = HashSet::new();
        if self
            .notices
            .iter()
            .any(|(p, m)| !paths.contains_key(p.as_str()) || !mail.insert(&m.id))
            || self.requests.values().any(|result| {
                let mut checked = result.clone();
                !checked.restrict(&ids) || checked != *result
            })
        {
            return Err(invalid());
        }
        Ok(())
    }
}

/// The caller keeps this with its confirmed plan. The local owner's identifier
/// disambiguates even an identical bot id, item id, number and question id.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Binding {
    operation: String,
    source: String,
    destination: String,
    bots: BTreeMap<String, String>,
    // Keep the target's own pause separate from the source history. A
    // change after preview invalidates the confirmed binding at stage.
    paused_targets: BTreeSet<String>,
    digest: String,
}

impl Binding {
    pub fn checked(
        operation: &str,
        destination: &Items,
        bots: &[BotRecord],
        snapshot: &Snapshot,
        mapping: &BTreeMap<String, String>,
    ) -> io::Result<Self> {
        snapshot.validate()?;
        let owner = destination.question_owner()?;
        if !valid(operation)
            || !valid(&owner)
            || snapshot.owner == owner
            || !snapshot.boards.keys().eq(mapping.keys())
        {
            return Err(invalid());
        }
        let mut used = HashSet::new();
        let mut paused_targets = BTreeSet::new();
        for (id, target) in mapping {
            let target = selected(bots, target)?;
            let source = &snapshot.boards[id];
            if mapping.contains_key(&target.id)
                || !used.insert(&target.id)
                || (source.paused && !target.paused)
            {
                return Err(invalid());
            }
            if target.paused {
                paused_targets.insert(target.id.clone());
            }
            if destination.items.iter().any(|row| {
                row.bot == target.id && row.work.as_ref().is_some_and(|work| !work.released)
            }) {
                return Err(worker_busy());
            }
        }
        Ok(Self {
            operation: operation.into(),
            source: snapshot.owner.clone(),
            destination: owner,
            bots: mapping.clone(),
            paused_targets,
            digest: crate::sha256_hex(&serde_json::to_vec(snapshot)?),
        })
    }
}
