//! A bot's memory history in the items database (schema v3, `items_v3.sql`; Orca's bot memory history,
//! `src/main/bots/bot-memory-history.ts`, merged into the store that already holds the bot's items): each change to
//! MEMORY.md, who made it and where its words came from, and the lines it added and removed. Only that is kept on
//! disk, as Orca keeps it: secret-looking text masked (`crate::redact::secret_like`, Orca's `redactSecretLike`; such a
//! row cannot be undone), 90 days and 1,000 rows a bot at most, expired as it is written and as it is read. The text
//! a turn end compares with stays in the process (`work/bot_memory.rs`); no copy of a file is stored.

use std::io;

use rusqlite::params;
use serde::{Deserialize, Serialize};

use super::Items;
use super::storage::sql;

/// How long a change stays in the history, and how many a bot keeps (Orca's `BOT_MEMORY_HISTORY_DAYS`, `MAX_ROWS`).
pub const MEMORY_HISTORY_MS: f64 = 90.0 * 24.0 * 60.0 * 60_000.0;
pub const MEMORY_HISTORY_ROWS: i64 = 1_000;

/// Who changed a bot's memory.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryAuthor {
    /// `owner` (the Bots page, Settings, an Undo), `chat` (a turn of one of the bot's chats), `tidy` (a tidy-up the
    /// core applied), `guard` (a turn end kept out lines a tidy-up had moved) or `outside` (no chat's turn ended).
    pub kind: String,
    /// The chat's session file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Where that turn's words came from when the owner did not type them (a session's title, several chats);
    /// None for the owner's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// A tidy-up's stamp (when it ran, `YYYY-MM-DD-HHMMSS` UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<String>,
}

/// The lines one change put into MEMORY.md and took out of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryChange {
    pub by: MemoryAuthor,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// For each removed line, the line it followed ("" when it was first), so an Undo puts it back there (Orca's
    /// `BotMemoryLine.after`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<String>,
    /// A tidy-up's change list (`Merged:`, `Filed:`, `Archived:`), which the bot page reviews.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// False when any of its text looked like a secret: the row keeps it masked, so it cannot be undone (Orca's
    /// `undoable`).
    #[serde(default = "undoable", skip_serializing_if = "Clone::clone")]
    pub undoable: bool,
}

fn undoable() -> bool {
    true
}

impl MemoryChange {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    /// No lines, by `by`.
    pub fn by(by: MemoryAuthor) -> MemoryChange {
        MemoryChange {
            by,
            added: Vec::new(),
            removed: Vec::new(),
            anchors: Vec::new(),
            notes: Vec::new(),
            undoable: true,
        }
    }

    /// The change as a history row keeps it: every line, anchor, note and source masked; not undoable when any was.
    pub fn masked(&self) -> MemoryChange {
        let mask = |lines: &[String]| -> Vec<String> { crate::redact::secret_lines(lines) };
        let mut row = self.clone();
        row.added = mask(&self.added);
        row.removed = mask(&self.removed);
        row.anchors = mask(&self.anchors);
        row.notes = mask(&self.notes);
        row.by.source = self.by.source.as_deref().map(crate::redact::secret_like);
        row.undoable = self.undoable
            && row.added == self.added
            && row.removed == self.removed
            && row.anchors == self.anchors
            && row.notes == self.notes
            && row.by.source == self.by.source;
        row
    }
}

/// One row of a bot's memory history.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MemoryRow {
    pub at: f64,
    #[serde(flatten)]
    pub change: MemoryChange,
}

impl Items {
    /// Records `change` (masked) as a row of `bot`'s history at `at`, and drops rows past its age and count.
    pub fn memory_append(&mut self, bot: &str, change: &MemoryChange, at: f64) -> io::Result<()> {
        self.writable(bot)?;
        if change.is_empty() {
            return Ok(());
        }
        let tx = self.db.transaction().map_err(sql)?;
        tx.execute(
            "INSERT INTO bot_memory_change(bot,at,change_json) VALUES (?1,?2,?3)",
            params![bot, at, serde_json::to_string(&change.masked())?],
        )
        .map_err(sql)?;
        prune(&tx, bot, at)?;
        tx.commit().map_err(sql)
    }

    /// `bot`'s history as of `now`, newest first: rows past 90 days are dropped from disk first, so none is read.
    pub fn memory_history(&mut self, bot: &str, now: f64) -> io::Result<Vec<MemoryRow>> {
        if self.access().blocked(bot) {
            return Ok(Vec::new());
        }
        let tx = self.db.transaction().map_err(sql)?;
        prune(&tx, bot, now)?;
        let rows = {
            let mut stmt = tx
                .prepare(
                    "SELECT at, change_json FROM bot_memory_change WHERE bot=?1 ORDER BY id DESC LIMIT ?2",
                )
                .map_err(sql)?;
            let rows = stmt
                .query_map(params![bot, MEMORY_HISTORY_ROWS], |row| {
                    Ok((row.get::<_, f64>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(sql)?;
            let mut out = Vec::new();
            for row in rows {
                let (at, json) = row.map_err(sql)?;
                out.push(MemoryRow {
                    at,
                    change: serde_json::from_str(&json)?,
                });
            }
            out
        };
        tx.commit().map_err(sql)?;
        Ok(rows)
    }
}

/// Drops `bot`'s rows older than 90 days before `now` and past its newest 1,000.
fn prune(tx: &rusqlite::Transaction<'_>, bot: &str, now: f64) -> io::Result<()> {
    tx.execute(
        "DELETE FROM bot_memory_change WHERE bot=?1 AND (at<?2 OR id NOT IN
            (SELECT id FROM bot_memory_change WHERE bot=?1 ORDER BY id DESC LIMIT ?3))",
        params![bot, now - MEMORY_HISTORY_MS, MEMORY_HISTORY_ROWS],
    )
    .map_err(sql)?;
    Ok(())
}

impl Items {
    /// Read the owner evidence of completed episodes touched since the review
    /// cursor. The in-process tail can lose the owner's answer before close.
    /// A close after an earlier pass over an open item must include that answer.
    pub(crate) fn memory_episodes(
        &self,
        bot: &str,
        session: &str,
        after: u64,
    ) -> io::Result<Vec<super::ItemEvent>> {
        if self.access().blocked(bot) {
            return Ok(Vec::new());
        }
        let baseline = self.moves.baseline(bot);
        let after = after.max(baseline);
        let mut stmt = self
            .db
            .prepare(
                "WITH changed AS (SELECT DISTINCT item FROM item_event WHERE id > ?1)
             SELECT e.event_json FROM changed c
             JOIN item i ON i.id=c.item JOIN item_event e ON e.item=i.id
             WHERE i.bot=?2 AND json_extract(i.current_json,'$.session')=?3
               AND json_extract(i.current_json,'$.status')='done'
               AND e.id > ?4 AND json_extract(e.event_json,'$.actor')='owner'
               AND json_extract(e.event_json,'$.kind') IN ('answered','commented')
               AND (e.id > ?1 OR (
                 EXISTS (SELECT 1 FROM item_event d WHERE d.item=i.id AND d.id > ?1
                   AND json_extract(d.event_json,'$.kind')='status'
                   AND json_extract(d.event_json,'$.text')='done')
                 AND e.id > coalesce((SELECT max(p.id) FROM item_event p
                   WHERE p.item=i.id AND p.id <= ?1
                   AND json_extract(p.event_json,'$.kind')='status'
                   AND json_extract(p.event_json,'$.text')='done'),0)))
             ORDER BY e.id",
            )
            .map_err(sql)?;
        stmt.query_map(
            params![after as i64, bot, session, baseline as i64],
            |row| row.get::<_, String>(0),
        )
        .map_err(sql)?
        .map(|row| Ok(serde_json::from_str(&row.map_err(sql)?)?))
        .collect()
    }
}
