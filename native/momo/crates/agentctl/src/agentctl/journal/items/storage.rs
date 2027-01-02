use std::collections::HashSet;
use std::io;
use std::path::PathBuf;

use rusqlite::{ErrorCode, OptionalExtension, Transaction, params};
use serde::Serialize;

use super::{EVENTS_KEPT, ItemRecord, ItemWork, Items};
use crate::agentctl::rules::mail::Mail;

#[path = "open.rs"]
mod open;

pub(super) fn sql(error: rusqlite::Error) -> io::Error {
    let kind = match error.sqlite_error_code() {
        Some(ErrorCode::DiskFull) => io::ErrorKind::StorageFull,
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => io::ErrorKind::WouldBlock,
        Some(
            ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase | ErrorCode::ConstraintViolation,
        ) => io::ErrorKind::InvalidData,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, error)
}

/// A paired worker can have the same address on another computer. Only local
/// destinations and the local origin of each held message follow this session.
fn addresses(row: &ItemRecord, session: &str) -> bool {
    row.session == session
        || row.links.iter().any(|link| {
            link.kind == "session" && link.target == session && row.link_device(link).is_none()
        })
        || row.work.as_ref().is_some_and(|work| {
            work.requested_by == session
                || (work.device.is_none() && work.session.as_deref() == Some(session))
        })
        || row.mail.values().any(|mail| {
            mail.sender == session || (mail.device.is_none() && mail.session == session)
        })
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn stamp(item: &mut ItemRecord, start: usize, next: &mut u64) -> io::Result<()> {
    for event in &mut item.events[start..] {
        if event.id == 0 {
            if *next >= i64::MAX as u64 {
                return Err(invalid("item event id exhausted"));
            }
            *next += 1;
            event.id = *next;
        }
    }
    if let Some(question) = item.question.as_mut().filter(|q| q.id == 0) {
        question.id = item
            .events
            .iter()
            .rev()
            .find(|e| e.kind == "asked")
            .or(item.events.last())
            .map_or(0, |e| e.id);
    }
    Ok(())
}

/// The current row carries no history. Append only the supplied suffix; restore the v1 tail by move.
pub(super) fn save_row(
    tx: &Transaction<'_>,
    item: &mut ItemRecord,
    start: usize,
    insert: bool,
) -> io::Result<()> {
    item.expire_evidence();
    let mut events = std::mem::take(&mut item.events);
    let row = serde_json::to_string(item)?;
    if insert {
        tx.execute(
            "INSERT INTO item(id,bot,number,current_json) VALUES (?1,?2,?3,?4)",
            params![item.id, item.bot, item.number, row],
        )
        .map_err(sql)?;
    } else if tx
        .execute(
            "UPDATE item SET current_json=?2 WHERE id=?1",
            (&item.id, row),
        )
        .map_err(sql)?
        != 1
    {
        return Err(invalid("missing item during update"));
    }
    if start < events.len() {
        let mut append = tx
            .prepare("INSERT INTO item_event(id,item,position,event_json) VALUES (?1,?2,?3,?4)")
            .map_err(sql)?;
        for (offset, event) in events[start..].iter().enumerate() {
            let id = i64::try_from(event.id).map_err(|_| invalid("item event id out of range"))?;
            // Initial rows keep their array offsets. A later global id exceeds every initial offset.
            let position = if insert { offset as i64 } else { id };
            append
                .execute((id, &item.id, position, serde_json::to_string(event)?))
                .map_err(sql)?;
        }
    }
    if events.len() > EVENTS_KEPT {
        events = events.split_off(events.len() - EVENTS_KEPT);
    }
    item.events = events;
    Ok(())
}

// Single-item owner answers have an exact item-<id>-v<version> key. A legacy
// multi-item batch (+count), a note or a worker report cannot be retired this way.
fn retire_answers(
    db: &rusqlite::Connection,
    session: &str,
    obsolete: impl Fn(&str) -> bool,
) -> io::Result<()> {
    let mut stmt = db.prepare(
        "SELECT id FROM item_mail WHERE session=?1 AND json_extract(mail_json,'$.kind')='question'"
    ).map_err(sql)?;
    let ids = stmt
        .query_map([session], |row| row.get::<_, String>(0))
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    for id in ids {
        if let Some((item, version)) = id.strip_prefix("item-").and_then(|s| s.rsplit_once("-v"))
            && version.parse::<u32>().is_ok()
            && obsolete(item)
        {
            db.execute("DELETE FROM item_mail WHERE id=?1", [&id])
                .map_err(sql)?;
        }
    }
    Ok(())
}

// Persist expiry with the transition, even if the item reopens before the
// next delivery pass. Ordinary edits and later questions keep prior answers.
fn expire_answers(tx: &Transaction<'_>, old: &ItemRecord, item: &ItemRecord) -> io::Result<()> {
    let replaced = old
        .work
        .as_ref()
        .zip(item.work.as_ref())
        .is_some_and(|(a, b)| a.generation != b.generation);
    if old.is_open() != item.is_open() || replaced {
        retire_answers(tx, &old.session, |id| id == old.id)?;
    }
    Ok(())
}

fn update(
    tx: &Transaction<'_>,
    old: &ItemRecord,
    item: &mut ItemRecord,
    next: &mut u64,
) -> io::Result<()> {
    if item.id != old.id
        || item.bot != old.bot
        || item.number != old.number
        || !item.events.starts_with(&old.events)
    {
        return Err(invalid("cannot replace item identity or event history"));
    }
    let start = old.events.len();
    if item.events[start..].iter().any(|e| e.id != 0) {
        return Err(invalid("a new item event already has an id"));
    }
    stamp(item, start, next)?;
    super::questions::close(tx, old, item)?;
    expire_answers(tx, old, item)?;
    save_row(tx, item, start, false)
}

#[cfg(any(test, feature = "test-support"))]
impl Items {
    #[cfg(test)]
    pub(crate) fn before_item_commit(&mut self, inspect: impl FnOnce()) {
        let tx = self.db.transaction().unwrap();
        tx.execute("UPDATE item SET current_json=current_json", [])
            .unwrap();
        inspect();
        tx.commit().unwrap();
    }

    /// Refuse every mail insert on this connection until it closes.
    pub fn fail_next_owner_mail(&self) -> io::Result<()> {
        self.db
            .execute_batch(
                "CREATE TEMP TRIGGER refuse_mail BEFORE INSERT ON item_mail
                 BEGIN SELECT raise(ABORT,'injected owner mail write failure'); END;",
            )
            .map_err(sql)
    }

    /// Toggle synthetic disk-full failures on item table writes.
    pub fn set_fail_writes(&self, fail: bool) -> io::Result<()> {
        if fail {
            self.db
                .execute_batch(
                    "CREATE TEMP TRIGGER IF NOT EXISTS refuse_item_insert BEFORE INSERT ON item
                     BEGIN SELECT raise(ABORT,'ENOSPC: test disk is full'); END;
                     CREATE TEMP TRIGGER IF NOT EXISTS refuse_item_update BEFORE UPDATE ON item
                     BEGIN SELECT raise(ABORT,'ENOSPC: test disk is full'); END;",
                )
                .map_err(sql)
        } else {
            self.db
                .execute_batch(
                    "DROP TRIGGER IF EXISTS refuse_item_insert;
                     DROP TRIGGER IF EXISTS refuse_item_update;",
                )
                .map_err(sql)
        }
    }

    /// Read committed rows directly from SQLite (asserting no open transaction).
    pub fn committed_rows(&self) -> Vec<ItemRecord> {
        assert!(self.db.is_autocommit(), "expected committed item state");
        let mut stmt = self
            .db
            .prepare("SELECT current_json FROM item ORDER BY ordinal")
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        let mut out = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            let text: String = row.get(0).unwrap();
            out.push(serde_json::from_str(&text).unwrap());
        }
        out
    }

    /// Read one committed row directly from SQLite (asserting no open transaction).
    pub fn committed_get(&self, id: &str) -> Option<ItemRecord> {
        assert!(self.db.is_autocommit(), "expected committed item state");
        let text: Option<String> = self
            .db
            .query_row("SELECT current_json FROM item WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .unwrap();
        text.map(|t| serde_json::from_str(&t).unwrap())
    }
}

#[derive(Serialize)]
struct Changed<'a> {
    id: &'a str,
    bot: &'a str,
    version: u32,
}

#[derive(Serialize)]
struct Outcome<'a> {
    ids: &'a [&'a str],
    changed: Vec<Changed<'a>>,
    refused: Option<&'a str>,
    #[serde(rename = "refusedItems", skip_serializing_if = "Vec::is_empty")]
    refused_items: Vec<(&'a str, &'a str, Option<u64>)>,
}

impl Items {
    pub fn new(file: Option<PathBuf>) -> io::Result<Self> {
        open::open(file.as_deref())
    }

    pub fn new_board(&mut self, bot: &str) {
        if self.access().blocked(bot) {
            return;
        }
        // Another call can publish the first item between bot registration and this notification.
        if self.numbers.last_issued.contains_key(bot)
            || self.items.iter().any(|item| item.bot == bot)
        {
            return;
        }
        if let Err(error) = self.db.execute(
            "INSERT INTO item_board(bot,last_issued) VALUES (?1,0)",
            [bot],
        ) {
            eprintln!("[items] board numbers not saved: {error}");
            return;
        }
        self.numbers.last_issued.insert(bot.to_owned(), 0);
    }

    pub fn add(&mut self, mut item: ItemRecord) -> io::Result<ItemRecord> {
        self.writable(&item.bot)?;
        if item.number == 0 {
            item.number = self
                .last_number(&item.bot)
                .checked_add(1)
                .ok_or_else(|| invalid("This board has used every item number."))?;
        }
        let mut next = self.last_event;
        if item.events.iter().any(|e| e.id != 0) {
            return Err(invalid("a new item event already has an id"));
        }
        let tracked = self.numbers.last_issued.get(&item.bot).copied();
        let updated_last = tracked.map(|last| last.max(item.number));
        let tx = self.db.transaction().map_err(sql)?;
        stamp(&mut item, 0, &mut next)?;
        save_row(&tx, &mut item, 0, true)?;
        if let Some(last) = updated_last {
            tx.execute(
                "UPDATE item_board SET last_issued=?2 WHERE bot=?1",
                params![&item.bot, last],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        if let Some(last) = updated_last
            && let Some(entry) = self.numbers.last_issued.get_mut(&item.bot)
        {
            *entry = last;
        }
        self.feed.change(None, Some(&item));
        self.last_event = next;
        self.by_id.insert(item.id.clone(), self.items.len());
        let result = item.clone();
        self.items.push(item);
        if result.work.is_some() {
            self.publish_revocations();
        }
        Ok(result)
    }

    pub(super) fn persist_row(
        &mut self,
        id: &str,
        mutate: impl FnOnce(&mut ItemRecord),
    ) -> Result<(), String> {
        if self.file.is_none() {
            return Err("No durable item journal.".into());
        }
        let Some(&at) = self.by_id.get(id) else {
            return Err("That item is gone.".into());
        };
        self.writable(&self.items[at].bot)
            .map_err(|e| e.to_string())?;
        let mut updated = self.items[at].clone();
        let start = updated.events.len();
        mutate(&mut updated);
        let tx = self.db.transaction().map_err(|e| sql(e).to_string())?;
        expire_answers(&tx, &self.items[at], &updated).map_err(|e| e.to_string())?;
        save_row(&tx, &mut updated, start, false).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| sql(e).to_string())?;
        let changed = self.items[at].work != updated.work;
        if changed {
            self.feed.change(Some(&self.items[at]), Some(&updated));
        }
        self.items[at] = updated;
        if changed {
            self.publish_revocations();
        }
        Ok(())
    }

    fn queued_for(&self, session: &str) -> io::Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM item_mail WHERE session=?1)",
                [session],
                |row| row.get(0),
            )
            .map_err(sql)
    }

    /// A backend switch is already final when it notifies consumers. A folder move
    /// can still be reversed if a consumer couldn't persist the new address.
    pub(crate) fn still_addresses(&self, session: &str) -> io::Result<bool> {
        if self.items.iter().any(|row| addresses(row, session)) || self.queued_for(session)? {
            return Ok(true);
        }
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM question_history
             WHERE json_extract(entry_json,'$.session')=?1)",
                [session],
                |row| row.get(0),
            )
            .map_err(sql)
    }

    /// A provider may confirm a provisional id or receive a model handoff. Only rows bound to that exact
    /// host-assigned identity move. Unrelated workers and devices keep their own routing.
    /// Returns whether any item changed.
    pub fn promote_local_session(&mut self, old: &str, new: &str) -> Result<bool, String> {
        let access = self.access();
        let mut changes: Vec<_> = self
            .items
            .iter()
            .filter(|row| !access.blocked(&row.bot) && addresses(row, old))
            .cloned()
            .collect();
        if old == new || (changes.is_empty() && !self.queued_for(old).map_err(|e| e.to_string())?) {
            return Ok(false);
        }
        if self.file.is_none() {
            return Err("No durable item journal.".into());
        }
        // All linked items and undelivered owner replies follow the same
        // session in one transaction. Publish only after commit succeeds.
        let tx = self.db.transaction().map_err(|e| e.to_string())?;
        for row in &mut changes {
            if row.session == old {
                row.session = new.into();
            }
            let has_new_link = row.links.iter().any(|link| {
                link.kind == "session" && link.target == new && row.link_device(link).is_none()
            });
            let mut links = std::mem::take(&mut row.links);
            links.retain_mut(|link| {
                if link.kind == "session" && link.target == old && row.link_device(link).is_none() {
                    if has_new_link {
                        return false;
                    }
                    link.target = new.into();
                }
                true
            });
            row.links = links;
            if let Some(w) = &mut row.work {
                if w.requested_by == old {
                    w.requested_by = new.into();
                }
                if w.device.is_none() && w.session.as_deref() == Some(old) {
                    w.session = Some(new.into());
                }
            }
            for mail in row.mail.values_mut() {
                if mail.sender == old {
                    mail.sender = new.into();
                }
                if mail.device.is_none() && mail.session == old {
                    mail.session = new.into();
                }
            }
            let start = row.events.len();
            save_row(&tx, row, start, false).map_err(|e| e.to_string())?;
        }
        tx.execute(
            "UPDATE item_mail SET session=?2 WHERE session=?1",
            (old, new),
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        for row in changes {
            let at = self.by_id[&row.id];
            self.feed.change(Some(&self.items[at]), Some(&row));
            self.items[at] = row;
        }
        self.publish_revocations();
        Ok(true)
    }

    pub fn commit_work(&mut self, id: &str, work: ItemWork) -> Result<(), String> {
        // Releasing or revoking a legacy duplicate must remain possible. Check new addresses
        // only, on both the accepted tab and the saved session that may arrive later.
        let previous = self.get(id).and_then(|item| item.work.as_ref());
        for name in [&work.accepted_tab, &work.session].into_iter().flatten() {
            if !previous.is_some_and(|w| w.device == work.device && w.names(name)) {
                self.check_session(id, work.device.as_deref(), name)?;
            }
        }
        self.persist_row(id, |item| {
            // A released assignment can leave a task waiting to be picked up,
            // including after a transfer that discards the worker reservation.
            if work.released {
                item.origin.clone_from(&work.origin);
            }
            item.work = Some(work);
        })
    }

    /// Puts back the work `previous` that a reservation of `effect_key` replaced, while that reservation is still the
    /// item's and no tab accepted it (main refused the open before it made anything). Whether it was put back.
    pub fn undo_work(
        &mut self,
        id: &str,
        effect_key: &str,
        previous: Option<ItemWork>,
    ) -> Result<bool, String> {
        let unaccepted = self
            .get(id)
            .and_then(|item| item.work.as_ref())
            .is_some_and(|work| work.effect_key == effect_key && work.accepted_tab.is_none());
        if !unaccepted {
            return Ok(false);
        }
        self.persist_row(id, |item| item.work = previous)?;
        Ok(true)
    }

    pub fn change(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut ItemRecord),
    ) -> io::Result<Option<ItemRecord>> {
        let Some(&at) = self.by_id.get(id) else {
            return Ok(None);
        };
        let old = &self.items[at];
        self.writable(&old.bot)?;
        let mut item = old.clone();
        change(&mut item);
        let mut next = self.last_event;
        let tx = self.db.transaction().map_err(sql)?;
        update(&tx, old, &mut item, &mut next)?;
        tx.commit().map_err(sql)?;
        self.feed.change(Some(old), Some(&item));
        self.last_event = next;
        let result = item.clone();
        let changed = old.work != item.work;
        self.items[at] = item;
        if changed {
            self.publish_revocations();
        }
        Ok(Some(result))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn receipt(&self, request_id: &str) -> io::Result<Option<Option<String>>> {
        self.db
            .query_row(
                "SELECT json_extract(result_json,'$.refused') FROM item_request WHERE id=?1",
                [request_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)
    }

    pub fn batch_result(&self, key: &str) -> io::Result<Option<serde_json::Value>> {
        let text: Option<String> = self
            .db
            .query_row(
                "SELECT result_json FROM item_request WHERE id=?1",
                [key],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        let Some(text) = text else { return Ok(None) };
        let mut result: serde_json::Value = serde_json::from_str(&text)?;
        if let Some(fields) = result.as_object_mut() {
            fields.remove("refusedItems");
            if let Some(changes) = fields.get_mut("changed").and_then(|v| v.as_array_mut()) {
                for change in changes.iter_mut().filter_map(|v| v.as_object_mut()) {
                    change.remove("bot");
                }
            }
        }
        Ok(Some(result))
    }

    pub fn has_request(&self, id: &str, request: &str) -> io::Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM item_event WHERE item=?1 AND request=?2)",
                (id, request),
                |r| r.get(0),
            )
            .map_err(sql)
    }

    pub fn commit_owner_scoped(
        &mut self,
        mut changes: Vec<ItemRecord>,
        request_id: Option<&str>,
        refused: Option<&str>,
        mails: &[(String, Mail)],
        ids: &[&str],
        refused_items: &[(&str, Option<u64>)],
    ) -> io::Result<()> {
        let access = self.access();
        if changes.iter().any(|item| access.blocked(&item.bot)) {
            return Err(invalid("Board is not active"));
        }
        let mut next = self.last_event;
        let tx = self.db.transaction().map_err(sql)?;
        let mut seen = HashSet::with_capacity(changes.len());
        for item in &mut changes {
            let Some(&at) = self.by_id.get(&item.id) else {
                return Err(invalid("missing item in owner batch"));
            };
            if !seen.insert(at) {
                return Err(invalid("duplicate changed item in owner batch"));
            }
            update(&tx, &self.items[at], item, &mut next)?;
        }
        if let Some(key) = request_id {
            let outcome = Outcome {
                ids,
                changed: changes
                    .iter()
                    .map(|item| Changed {
                        id: &item.id,
                        bot: &item.bot,
                        version: item.version,
                    })
                    .collect(),
                refused,
                refused_items: refused_items
                    .iter()
                    .map(|&(id, question)| {
                        let at = self
                            .by_id
                            .get(id)
                            .ok_or_else(|| invalid("missing refused item"))?;
                        Ok((self.items[*at].bot.as_str(), id, question))
                    })
                    .collect::<io::Result<_>>()?,
            };
            tx.execute(
                "INSERT INTO item_request(id,result_json) VALUES (?1,?2)",
                (key, serde_json::to_string(&outcome)?),
            )
            .map_err(sql)?;
        }
        for (session, mail) in mails {
            tx.execute(
                "INSERT INTO item_mail(id,session,mail_json) VALUES (?1,?2,?3)",
                (&mail.id, session, serde_json::to_string(mail)?),
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(|error| {
            let error = sql(error);
            io::Error::new(error.kind(), format!("commit item batch: {error}"))
        })?;
        self.last_event = next;
        let mut changed = false;
        for item in changes {
            let at = self.by_id[&item.id];
            changed |= self.items[at].work != item.work;
            self.feed.change(Some(&self.items[at]), Some(&item));
            self.items[at] = item;
        }
        if changed {
            self.publish_revocations();
        }
        Ok(())
    }

    /// Seek past a whole chat, not through every intent of a chat that is still offline.
    pub fn next_mail_session(&mut self) -> io::Result<Option<String>> {
        loop {
            let session: Option<String> = self
                .db
                .prepare("SELECT session FROM item_mail WHERE session>?1 ORDER BY session LIMIT 1")
                .map_err(sql)?
                .query_row([&self.mail_cursor], |r| r.get(0))
                .optional()
                .map_err(sql)?;
            self.mail_cursor.clear();
            if let Some(path) = &session {
                self.mail_cursor.push_str(path);
                if self.session_blocked(path) {
                    continue;
                }
            }
            return Ok(session);
        }
    }

    /// A delivered report may have left the in-memory event tail. A review
    /// can also appear only in the item's evidence.
    pub(crate) fn open_report_keys(&self) -> io::Result<HashSet<String>> {
        use crate::agentctl::journal::attachments::report_key;
        let mut keys = HashSet::new();
        let mut query = self
            .db
            .prepare(
                "SELECT json_extract(event_json,'$.report') FROM item_event WHERE item=?1
             AND json_extract(event_json,'$.report') IS NOT NULL",
            )
            .map_err(sql)?;
        for item in self.all_open() {
            keys.extend(item.evidence.iter().map(|e| report_key(&e.report)));
            let mut rows = query.query([&item.id]).map_err(sql)?;
            while let Some(row) = rows.next().map_err(sql)? {
                keys.insert(report_key(&row.get::<_, String>(0).map_err(sql)?));
            }
        }
        Ok(keys)
    }

    /// The in-memory activity tail can have scrolled past a worker's delivery.
    pub fn last_worker_report(&self, id: &str, work: &ItemWork) -> io::Result<Option<String>> {
        self.db
            .query_row(
                "SELECT json_extract(event_json,'$.state') FROM item_event WHERE item=?1
                  AND json_extract(event_json,'$.kind')='worker'
                  AND json_extract(event_json,'$.link') IN (?2,?3)
                  AND json_extract(event_json,'$.state') IS NOT NULL
                  ORDER BY position DESC LIMIT 1",
                (id, &work.session, &work.accepted_tab),
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)
    }

    pub fn mail_wakes_session(&self, session: &str) -> io::Result<bool> {
        if self.session_blocked(session) {
            return Ok(false);
        }
        // Older versions could leave a closed item's answer ahead of live ones.
        retire_answers(&self.db, session, |id| {
            self.get(id)
                .is_some_and(|row| row.session == session && !row.is_open())
        })?;
        self.db
            .prepare(
                "SELECT EXISTS(SELECT 1 FROM item_mail WHERE session=?1
                  AND json_extract(mail_json,'$.kind') IN ('question','blocked'))",
            )
            .map_err(sql)?
            .query_row([session], |r| r.get(0))
            .map_err(sql)
    }

    pub fn first_mail(&self, session: &str) -> io::Result<Option<Mail>> {
        if self.session_blocked(session) {
            return Ok(None);
        }
        let mut stmt = self
            .db
            .prepare("SELECT mail_json FROM item_mail WHERE session=?1 ORDER BY rowid LIMIT 1")
            .map_err(sql)?;
        let mut rows = stmt.query([session]).map_err(sql)?;
        let Some(row) = rows.next().map_err(sql)? else {
            return Ok(None);
        };
        let text = row
            .get_ref(0)
            .map_err(sql)?
            .as_str()
            .map_err(|_| invalid("invalid item mail"))?;
        Ok(Some(serde_json::from_str(text)?))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_mail(&self) -> io::Result<Vec<(String, Mail)>> {
        let mut stmt = self
            .db
            .prepare("SELECT session,mail_json FROM item_mail ORDER BY rowid")
            .map_err(sql)?;
        let mut rows = stmt.query([]).map_err(sql)?;
        let mut pending = Vec::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let text: String = row.get(1).map_err(sql)?;
            pending.push((row.get(0).map_err(sql)?, serde_json::from_str(&text)?));
        }
        Ok(pending)
    }

    pub fn ack_mail(&mut self, id: &str) -> io::Result<()> {
        self.db
            .execute("DELETE FROM item_mail WHERE id=?1", [id])
            .map_err(sql)?;
        Ok(())
    }

    pub fn remove_bot(&mut self, bot: &str) -> io::Result<()> {
        self.writable(bot)?;
        let tx = self.db.transaction().map_err(sql)?;
        let deleted = tx
            .execute("DELETE FROM item WHERE bot=?1", [bot])
            .map_err(sql)?;
        tx.execute("DELETE FROM item_board WHERE bot=?1", [bot])
            .map_err(sql)?;
        tx.execute("DELETE FROM bot_memory_change WHERE bot=?1", [bot])
            .map_err(sql)?;
        tx.execute("DELETE FROM question_history WHERE bot=?1", [bot])
            .map_err(sql)?;
        if deleted != 0 {
            tx.execute(
                "DELETE FROM item_mail WHERE NOT EXISTS (
                    SELECT 1 FROM item WHERE json_extract(current_json,'$.session')=item_mail.session)",
                [],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        self.numbers.last_issued.remove(bot);
        if deleted != 0 {
            self.remove_cached(&[bot.to_owned()].into());
        }
        Ok(())
    }

    pub(super) fn remove_cached(&mut self, bots: &std::collections::BTreeSet<String>) {
        self.items.retain(|item| {
            if bots.contains(&item.bot) {
                self.feed.change(Some(item), None);
                self.by_id.remove(&item.id);
                false
            } else {
                true
            }
        });
        for (at, item) in self.items.iter().enumerate() {
            *self.by_id.get_mut(&item.id).expect("indexed item") = at;
        }
        self.publish_revocations();
    }
}
