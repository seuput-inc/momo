//! A bot's memory in the items database (schema v3, `items_v3.sql`; Orca's bot memory record and history,
//! `src/main/bots/bot-memory-record.ts`, `bot-memory-history.ts`, merged into the store that already holds the bot's
//! items): `MEMORY.md` as the core last recorded it, every change to it with who made it and where its words came
//! from, and a tidy-up between its plan and its last file write, so a restart finishes it (`work/bot_memory.rs`).

use std::io;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::Items;
use super::storage::sql;

/// How long a change stays in the history, and how many a bot keeps (Orca's `BOT_MEMORY_HISTORY_DAYS`, `MAX_ROWS`).
pub const MEMORY_HISTORY_MS: f64 = 90.0 * 24.0 * 60.0 * 60_000.0;
pub const MEMORY_HISTORY_ROWS: i64 = 1_000;

/// The change as a history row keeps it: secret-looking lines masked, and then not undoable.
fn kept(change: &MemoryChange) -> MemoryChange {
    let mask = |lines: &[String]| -> Vec<String> {
        lines
            .iter()
            .map(|line| crate::agent::redact_secrets(line))
            .collect()
    };
    let mut row = change.clone();
    row.added = mask(&change.added);
    row.removed = mask(&change.removed);
    row.anchors = mask(&change.anchors);
    row.notes = mask(&change.notes);
    row.by.source = change
        .by
        .source
        .as_deref()
        .map(crate::agent::redact_secrets);
    row.undoable = change.undoable && row.added == change.added && row.removed == change.removed;
    row
}

/// Adds `change` as a row of `bot`'s history and drops rows past its age and count.
fn insert_row(
    tx: &rusqlite::Transaction<'_>,
    bot: &str,
    change: &MemoryChange,
    at: f64,
) -> io::Result<()> {
    tx.execute(
        "INSERT INTO bot_memory_change(bot,at,change_json) VALUES (?1,?2,?3)",
        params![bot, at, serde_json::to_string(&kept(change))?],
    )
    .map_err(sql)?;
    tx.execute(
        "DELETE FROM bot_memory_change WHERE bot=?1 AND (at<?2 OR id NOT IN
            (SELECT id FROM bot_memory_change WHERE bot=?1 ORDER BY id DESC LIMIT ?3))",
        params![bot, at - MEMORY_HISTORY_MS, MEMORY_HISTORY_ROWS],
    )
    .map_err(sql)?;
    Ok(())
}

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
    /// Where that turn's words came from when the owner did not type them (a session's title, a schedule, a paired
    /// computer); None for the owner's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// A tidy-up's stamp (when it ran, `YYYY-MM-DD-HHMMSS` UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<String>,
}

/// The lines one change put into MEMORY.md and took out of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MemoryChange {
    pub by: MemoryAuthor,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// For each removed line, the line it followed ("" when it was first), so an Undo puts it back there (Orca's
    /// `BotMemoryLine.after`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<String>,
    /// A tidy-up's change list (`Merged:`, `Replaced:`, `Filed:`, `Archived:`), which the bot page reviews.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// False when a line looked like a secret: the row keeps it masked, so it cannot be undone (Orca's `undoable`).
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
            undoable: true,
            ..MemoryChange::default()
        }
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
    /// MEMORY.md as last recorded for `bot`; None before the first record.
    pub fn memory_text(&self, bot: &str) -> io::Result<Option<String>> {
        self.db
            .query_row("SELECT text FROM bot_memory WHERE bot=?1", [bot], |row| {
                row.get(0)
            })
            .optional()
            .map_err(sql)
    }

    /// Records `text` as `bot`'s MEMORY.md and, with it in one transaction, the change that made it.
    pub fn memory_record(
        &mut self,
        bot: &str,
        text: &str,
        change: Option<&MemoryChange>,
        at: f64,
    ) -> io::Result<()> {
        let tx = self.db.transaction().map_err(sql)?;
        tx.execute(
            "INSERT INTO bot_memory(bot,text) VALUES (?1,?2)
             ON CONFLICT(bot) DO UPDATE SET text=excluded.text",
            params![bot, text],
        )
        .map_err(sql)?;
        if let Some(change) = change.filter(|change| !change.is_empty()) {
            insert_row(&tx, bot, change, at)?;
        }
        tx.commit().map_err(sql)
    }

    /// `bot`'s memory history since `since` (epoch ms), oldest first.
    pub fn memory_history(&self, bot: &str, since: f64) -> io::Result<Vec<MemoryRow>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT at, change_json FROM bot_memory_change WHERE bot=?1 AND at>=?2 ORDER BY id",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![bot, since], |row| {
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
        Ok(out)
    }

    /// The tidy-up `bot` planned and has not finished (its plan as JSON).
    pub fn memory_tidy(&self, bot: &str) -> io::Result<Option<String>> {
        self.db
            .query_row(
                "SELECT plan_json FROM bot_memory_tidy WHERE bot=?1",
                [bot],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)
    }

    /// Every bot's unfinished tidy-up, `(bot, plan)`.
    pub fn memory_tidies(&self) -> io::Result<Vec<(String, String)>> {
        let mut stmt = self
            .db
            .prepare("SELECT bot, plan_json FROM bot_memory_tidy ORDER BY bot")
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    /// Keeps `bot`'s tidy-up plan before any of its files is written; refused while another one is unfinished.
    pub fn memory_tidy_begin(&mut self, bot: &str, plan: &str) -> io::Result<()> {
        self.db
            .execute(
                "INSERT INTO bot_memory_tidy(bot,plan_json) VALUES (?1,?2)",
                params![bot, plan],
            )
            .map(|_| ())
            .map_err(sql)
    }

    /// `bot`'s tidy-up wrote its last file: its plan goes, and MEMORY.md is recorded with its change, at once.
    pub fn memory_tidy_finish(
        &mut self,
        bot: &str,
        text: &str,
        change: &MemoryChange,
        at: f64,
    ) -> io::Result<()> {
        let tx = self.db.transaction().map_err(sql)?;
        tx.execute("DELETE FROM bot_memory_tidy WHERE bot=?1", [bot])
            .map_err(sql)?;
        tx.execute(
            "INSERT INTO bot_memory(bot,text) VALUES (?1,?2)
             ON CONFLICT(bot) DO UPDATE SET text=excluded.text",
            params![bot, text],
        )
        .map_err(sql)?;
        if !change.is_empty() {
            insert_row(&tx, bot, change, at)?;
        }
        tx.commit().map_err(sql)
    }
}
