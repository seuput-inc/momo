//! A same-ID move uses the retained history reader but installs real board
//! rows. The coordinator alone commits the visibility decision in Ledger.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use serde_json::Value;

use super::{
    BTreeMap, BTreeSet, BotRecord, Deserialize, Items, Serialize, Snapshot, invalid, io, sql,
};
use crate::agentctl::journal::items::{ItemRecord, storage};
use crate::agentctl::journal::ownership::{Claim, Ledger, Phase};

#[path = "ownership/files.rs"]
mod files;
#[cfg(test)]
#[path = "ownership/tests.rs"]
mod tests;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Boards {
    history: Snapshot,
    attachments: files::Files,
}

struct Import {
    claim: Claim,
    digest: String,
    last_event: u64,
    pending: Cell<bool>,
}

#[derive(Default)]
pub(in crate::agentctl::journal::items) struct Moves {
    imports: Vec<Import>,
    profile: Option<PathBuf>,
    // A visibility change invalidates every outstanding delta, including
    // one taken after install but before the separate Active decision.
    revision: RefCell<(BTreeSet<String>, u64)>,
}

impl Moves {
    pub(in crate::agentctl::journal::items) fn load(db: &Connection) -> io::Result<Self> {
        let mut stmt = db
            .prepare("SELECT claim,digest,last_event,pending IS NOT NULL FROM item_move")
            .map_err(sql)?;
        let mut rows = stmt.query([]).map_err(sql)?;
        let mut moves = Self::default();
        while let Some(row) = rows.next().map_err(sql)? {
            moves.imports.push(Import {
                claim: serde_json::from_str(&row.get::<_, String>(0).map_err(sql)?)?,
                digest: row.get(1).map_err(sql)?,
                last_event: u64::try_from(row.get::<_, i64>(2).map_err(sql)?)
                    .map_err(|_| invalid())?,
                pending: Cell::new(row.get(3).map_err(sql)?),
            });
        }
        Ok(moves)
    }

    pub(in crate::agentctl::journal::items) fn offset(&self, blocked: BTreeSet<String>) -> u64 {
        let mut current = self.revision.borrow_mut();
        if current.0 != blocked {
            current.0 = blocked;
            current.1 += 1 << 32;
        }
        current.1
    }

    pub(in crate::agentctl::journal::items) fn baseline(&self, bot: &str) -> u64 {
        self.imports
            .iter()
            .find(|i| i.claim.bots.contains(bot))
            .map_or(0, |i| i.last_event)
    }
}

impl Import {
    fn publish(&self, db: &Connection, profile: &Path) -> io::Result<()> {
        if self.pending.get() {
            let data: String = db
                .query_row(
                    "SELECT pending FROM item_move WHERE operation=?1",
                    [&self.claim.operation],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            // Keep the authoritative copy through any partial write or crash.
            serde_json::from_str::<files::Files>(&data)?.publish(profile)?;
            db.execute(
                "UPDATE item_move SET pending=NULL WHERE operation=?1",
                [&self.claim.operation],
            )
            .map_err(sql)?;
            self.pending.set(false);
        }
        Ok(())
    }
}

pub(in crate::agentctl::journal::items) struct Access {
    ledger: Option<Ledger>,
    hidden: BTreeSet<String>,
}

impl Access {
    pub(in crate::agentctl::journal::items) fn blocked(&self, bot: &str) -> bool {
        self.hidden.contains(bot)
            || self
                .ledger
                .as_ref()
                .is_none_or(|ledger| ledger.blocked(bot))
    }
}

impl Items {
    fn profile(&self) -> Option<&Path> {
        self.file
            .as_deref()
            .and_then(Path::parent)
            .or(self.moves.profile.as_deref())
    }

    pub(in crate::agentctl::journal::items) fn access(&self) -> Access {
        let Some(profile) = self.profile() else {
            return Access {
                ledger: Some(Ledger::default()),
                hidden: BTreeSet::new(),
            };
        };
        let ledger = Ledger::load(profile).ok();
        let mut hidden = BTreeSet::new();
        for import in &self.moves.imports {
            let claim = &import.claim;
            if !ledger
                .as_ref()
                .and_then(|l| l.get(&claim.operation))
                .is_some_and(|e| e.phase == Phase::Active && e.claim == *claim)
                || import.publish(&self.db, profile).is_err()
            {
                hidden.extend(claim.bots.iter().cloned());
            }
        }
        Access { ledger, hidden }
    }

    pub(in crate::agentctl::journal::items) fn session_blocked(&self, session: &str) -> bool {
        let access = self.access();
        self.items
            .iter()
            .any(|item| item.session == session && access.blocked(&item.bot))
    }

    pub(in crate::agentctl::journal::items) fn writable(&self, bot: &str) -> io::Result<()> {
        if self.access().blocked(bot) {
            Err(invalid())
        } else {
            Ok(())
        }
    }
}

fn decision(profile: &Path, store: &Items, claim: &Claim) -> io::Result<Phase> {
    if store.profile().is_some_and(|path| path != profile) {
        return Err(invalid());
    }
    Ledger::load(profile)?
        .get(&claim.operation)
        .filter(|e| e.claim == *claim)
        .map(|e| e.phase)
        .ok_or_else(invalid)
}

#[cfg(test)]
pub fn committed_events(
    items: &Items,
    id: &str,
) -> Vec<crate::agentctl::journal::items::ItemEvent> {
    super::rows(
        &items.db,
        "SELECT event_json FROM item_event WHERE item=?1 ORDER BY position",
        id,
    )
    .unwrap()
}

pub fn capture_for_move(
    profile: &Path,
    items: &Items,
    ids: &BTreeSet<String>,
) -> io::Result<Value> {
    let mut data = capture_inner(profile, items, ids)?;
    for board in data.history.boards.values_mut() {
        for row in &mut board.items {
            for event in &mut row.item.events {
                event.request = None;
            }
        }
    }
    Ok(serde_json::to_value(data)?)
}

pub fn capture(profile: &Path, items: &Items, ids: &BTreeSet<String>) -> io::Result<Value> {
    Ok(serde_json::to_value(capture_inner(profile, items, ids)?)?)
}

fn capture_inner(profile: &Path, items: &Items, ids: &BTreeSet<String>) -> io::Result<Boards> {
    let history = source_history(profile, items, ids)?;
    let attachments = files::Files::capture(profile, &history)?;
    Ok(Boards {
        history,
        attachments,
    })
}

fn source_history(profile: &Path, items: &Items, ids: &BTreeSet<String>) -> io::Result<Snapshot> {
    review_history(profile, items, ids, &BTreeSet::new())
}

// A local fingerprint, never a transferable board. The affected rows have
// their own generation, version and pause receipt checks in the service.
pub fn pause_fingerprint(
    profile: &Path,
    items: &Items,
    ids: &BTreeSet<String>,
    pausing: &BTreeSet<&str>,
) -> io::Result<Value> {
    let mut history = review_history(profile, items, ids, pausing)?;
    let attachments = files::Files::capture(profile, &history)?;
    for board in history.boards.values_mut() {
        board
            .items
            .retain(|row| !pausing.contains(row.item.id.as_str()));
    }
    Ok(Value::String(crate::sha256_hex(&serde_json::to_vec(&(
        history,
        attachments,
    ))?)))
}

fn review_history(
    profile: &Path,
    items: &Items,
    ids: &BTreeSet<String>,
    pausing: &BTreeSet<&str>,
) -> io::Result<Snapshot> {
    let access = items.access();
    if ids.iter().any(|id| access.blocked(id)) || items.profile().is_some_and(|p| p != profile) {
        return Err(invalid());
    }
    // Registration and chat journals have their own owners. Only item-bound
    // session names participate in the selection of notices and questions.
    let bots: Vec<_> = ids
        .iter()
        .map(|id| BotRecord {
            id: id.clone(),
            ..Default::default()
        })
        .collect();
    let mut history = super::read_review(items, &bots, ids, pausing, |_, _| Err(invalid()))?;
    for board in history.boards.values_mut() {
        for row in &mut board.items {
            row.deliveries.clear();
        }
    }
    // The event journal already contains answers and owner request IDs.
    // Never copy the global replay cache or a pending delivery as authority.
    history.requests.clear();
    history
        .notices
        .retain(|(_, mail)| mail.attachments.is_some());
    Ok(history)
}

pub use files::attachment_blockers;

fn decode(items: &Items, ids: &BTreeSet<String>, boards: &Value) -> io::Result<Boards> {
    let data: Boards = serde_json::from_value(boards.clone())?;
    let history = &data.history;
    history.validate()?;
    if items.question_owner()? == history.owner
        || !history.boards.keys().eq(ids)
        || !history.requests.is_empty()
        || history.boards.values().any(|b| {
            !b.chats.is_empty()
                || !b.workers.is_empty()
                || b.items.iter().any(|h| !h.deliveries.is_empty())
        })
        || serde_json::to_value(&data)? != *boards
    {
        return Err(invalid());
    }
    data.attachments.check(history, items.profile())?;
    Ok(data)
}

fn vacant(items: &Items, history: &Snapshot) -> io::Result<()> {
    for (bot, board) in &history.boards {
        if items
            .moves
            .imports
            .iter()
            .any(|i| i.claim.bots.contains(bot))
            || items.numbers.last_issued.contains_key(bot)
            || items.items.iter().any(|i| i.bot == *bot)
            || board
                .items
                .iter()
                .any(|h| items.by_id.contains_key(&h.item.id))
            || items
                .unsaved_questions
                .iter()
                .any(|q| q.bot.as_ref() == Some(bot))
            || items
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM question_history WHERE bot=?1)
                OR EXISTS(SELECT 1 FROM bot_memory_change WHERE bot=?1)",
                    [bot],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(sql)?
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn digest(boards: &Value) -> io::Result<String> {
    Ok(crate::sha256_hex(&serde_json::to_vec(boards)?))
}

pub fn check(items: &Items, ids: &BTreeSet<String>, boards: &Value) -> io::Result<()> {
    let data = decode(items, ids, boards)?;
    if let Some(import) = items.moves.imports.iter().find(|i| i.claim.bots == *ids)
        && import.digest == digest(boards)?
        && decision(items.profile().ok_or_else(invalid)?, items, &import.claim)? == Phase::Reserved
    {
        return Ok(());
    }
    vacant(items, &data.history)
}

// SQLite event IDs are global to a profile. Shift the entire ordered space
// together, including references to a pruned prefix, never a board number.
fn shift(id: &mut u64, base: u64) -> io::Result<()> {
    if *id != 0 {
        *id = id
            .checked_add(base)
            .filter(|n| *n < i64::MAX as u64)
            .ok_or_else(invalid)?;
    }
    Ok(())
}

pub(crate) const FROZEN: &str = "9999-12-31T23:59:59.000Z";

fn freeze(item: &mut ItemRecord, base: u64) -> io::Result<()> {
    for event in &mut item.events {
        shift(&mut event.id, base)?;
        if let Some(id) = &mut event.question {
            shift(id, base)?;
        }
    }
    if let Some(q) = &mut item.question {
        shift(&mut q.id, base)?;
    }
    if item.is_open() {
        // Keep all work inert through staging. Only an owner unsnooze or a verified
        // transfer pause after publication may admit it back to the ready queue.
        item.snoozed_until = Some(FROZEN.into());
    }
    Ok(())
}

pub fn install(profile: &Path, items: &mut Items, claim: &Claim, boards: &Value) -> io::Result<()> {
    install_linked(profile, items, claim, boards, None)
}
pub fn install_linked(
    profile: &Path,
    items: &mut Items,
    claim: &Claim,
    boards: &Value,
    paths: Option<&BTreeMap<String, String>>,
) -> io::Result<()> {
    if decision(profile, items, claim)? != Phase::Reserved {
        return Err(invalid());
    }
    let digest = digest(boards)?;
    if let Some(old) = items
        .moves
        .imports
        .iter()
        .find(|i| i.claim.operation == claim.operation)
    {
        return if old.claim == *claim && old.digest == digest {
            Ok(())
        } else {
            Err(invalid())
        };
    }
    let Boards {
        mut history,
        attachments,
    } = decode(items, &claim.bots, boards)?;
    vacant(items, &history)?;
    let sessions = super::session_index(&history.boards)?;
    for entry in &mut history.questions {
        if matches!(entry.source.as_str(), "approval" | "ask") {
            let bot = sessions[entry.session.as_deref().ok_or_else(invalid)?];
            entry.bot = Some(bot.to_owned());
        } else if entry.source == "item" {
            shift(&mut entry.question.id, items.last_event)?;
        }
    }
    let mut last_event = items.last_event;
    let tx = items.db.transaction().map_err(sql)?;
    for (bot, board) in &mut history.boards {
        if let Some(last) = board.last_issued {
            tx.execute(
                "INSERT INTO item_board(bot,last_issued) VALUES (?1,?2)",
                (bot.as_str(), last),
            )
            .map_err(sql)?;
        }
        for row in &mut board.items {
            if let Some(paths) = paths {
                row.item.session = paths.get(&row.item.session).ok_or_else(invalid)?.clone();
            }
            // Only the room in this ownership claim moved with the bot. Local
            // remains local on the target. Never reinterpret another host's id.
            row.item.origin = row.item.origin.take().filter(|origin| {
                origin.host.is_none() && origin.room == claim.room && origin.bot == *bot
            });
            freeze(&mut row.item, items.last_event)?;
            last_event = last_event.max(row.item.events.iter().map(|e| e.id).max().unwrap_or(0));
            storage::save_row(&tx, &mut row.item, 0, true)?;
        }
        for (_, at, change) in &board.changes {
            tx.execute(
                "INSERT INTO bot_memory_change(bot,at,change_json) VALUES (?1,?2,?3)",
                params![bot, at, serde_json::to_string(change)?],
            )
            .map_err(sql)?;
        }
    }
    // Do not replace or prune any of the target's existing history at stage.
    for entry in &mut history.questions {
        if let (Some(paths), Some(path)) = (paths, &mut entry.session) {
            *path = paths.get(path).ok_or_else(invalid)?.clone();
        }
        entry.key = format!("move:{}:{}", claim.operation, entry.key);
        tx.execute(
            "INSERT INTO question_history(key,source,bot,at,entry_json) VALUES (?1,?2,?3,?4,?5)",
            params![
                entry.key,
                entry.source,
                entry.bot,
                entry.at,
                serde_json::to_string(entry)?
            ],
        )
        .map_err(sql)?;
    }
    tx.execute(
        "INSERT INTO item_move(operation,claim,digest,last_event,pending) VALUES (?1,?2,?3,?4,?5)",
        params![
            claim.operation,
            serde_json::to_string(claim)?,
            digest,
            i64::try_from(last_event).map_err(|_| invalid())?,
            serde_json::to_string(&attachments)?
        ],
    )
    .map_err(sql)?;
    tx.commit().map_err(sql)?;
    items.last_event = last_event;
    items.moves.profile = Some(profile.to_owned());
    items.moves.imports.push(Import {
        claim: claim.clone(),
        digest,
        last_event,
        pending: Cell::new(true),
    });
    for (bot, board) in history.boards {
        if let Some(last) = board.last_issued {
            items.numbers.last_issued.insert(bot, last);
        }
        for row in board.items {
            items.feed.change(None, Some(&row.item));
            items.by_id.insert(row.item.id.clone(), items.items.len());
            items.items.push(row.item);
        }
    }
    Ok(())
}

pub fn rollback(profile: &Path, items: &mut Items, claim: &Claim) -> io::Result<()> {
    if !matches!(
        decision(profile, items, claim)?,
        Phase::Reserved | Phase::Cancelled
    ) {
        return Err(invalid());
    }
    let Some(index) = items
        .moves
        .imports
        .iter()
        .position(|i| i.claim.operation == claim.operation)
    else {
        return Ok(());
    };
    if items.moves.imports[index].claim != *claim {
        return Err(invalid());
    }
    // These boards were empty at reservation, and every regular writer is
    // fenced until activation. Never call remove_bot: it also sweeps mail.
    let tx = items.db.transaction().map_err(sql)?;
    for bot in &claim.bots {
        tx.execute(
            "DELETE FROM question_history WHERE bot=?1 AND key GLOB 'move:'||?2||':*'",
            (bot, &claim.operation),
        )
        .map_err(sql)?;
        for table in ["item", "item_board", "bot_memory_change"] {
            tx.execute(&format!("DELETE FROM {table} WHERE bot=?1"), [bot])
                .map_err(sql)?;
        }
    }
    tx.execute(
        "DELETE FROM item_move WHERE operation=?1",
        [&claim.operation],
    )
    .map_err(sql)?;
    tx.commit().map_err(sql)?;
    items.moves.imports.remove(index);
    items
        .numbers
        .last_issued
        .retain(|bot, _| !claim.bots.contains(bot));
    items.remove_cached(&claim.bots);
    Ok(())
}
