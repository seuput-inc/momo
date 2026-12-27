//! A disposable projection of the validated working tree. FTS row IDs refer
//! to sections. Links keep the text the person wrote even when their
//! target has gone away or a new document makes the name ambiguous.

mod graph;
mod health;
mod markdown;
pub(super) mod refactor;
mod search;
mod terms;
mod update;
mod validate;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{CachedStatement, Connection, ErrorCode, OptionalExtension};
use serde_json::{Value, json};

use super::{Error, Result, firewall, open_database};
pub(super) use health::{Repair, RepairKind};

pub(super) struct Index {
    db: Connection,
    root: Option<PathBuf>,
    references: RefCell<VecDeque<search::Reference>>,
    graph_checks: graph::Verifier,
}

/// Apply the index's decoded-value checks before accepting a save or checking
/// out a changed blob. Incomplete frontmatter can still be saved as a draft.
pub(super) fn check_metadata(path: &str, text: &str) -> Result<()> {
    if path != ".gitignore"
        && let Some(parsed) = markdown::parse(path, text)
    {
        parsed.validate(path)?;
    }
    Ok(())
}

/// Automatic edits must preserve fields owned by other Markdown tools.
pub(super) fn check_replacement(old: Option<&str>, new: &str) -> Result<()> {
    let metadata = |text: &str| {
        markdown::frontmatter(text)
            .map(|(meta, _)| meta)
            .ok_or(Error::RevisionConflict)
    };
    let prior = old.map(metadata).transpose()?.unwrap_or_default();
    // A malformed generated page cannot be repaired by retrying the same
    // revision. Keep revision conflicts for the owner's existing draft.
    let next = metadata(new).map_err(|_| Error::InvalidPath)?;
    if prior.pinned
        || prior
            .custom
            .iter()
            .any(|(key, value)| next.custom.get(key) != Some(value))
    {
        return Err(Error::Forbidden);
    }
    Ok(())
}

fn initialize(db: &mut Connection) -> rusqlite::Result<bool> {
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version == 0 {
        if db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
            r.get(0)
        })? {
            return Ok(false);
        }
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("schema.sql"))?;
        tx.commit()?;
    } else if version == 2 {
        let check: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        // quick_check verifies pages, but a missing projection table or
        // state row is also unusable even with a valid SQLite header.
        if check != "ok"
            || !db.query_row(
                "SELECT count(*)=12 FROM sqlite_schema WHERE type='table' AND name IN (
                    'index_state','documents','sections','aliases','tags','scopes','edges',
                    'document_fts','document_cjk_fts','vocabulary','usage','code_drift')",
                [],
                |r| r.get::<_, bool>(0),
            )?
            || !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM index_state WHERE id=1 AND schema_version=2)",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok(false);
        }
    } else {
        return Ok(false);
    }
    // Only this disposable projection can lose its latest commit on power
    // loss. The first refresh always reconciles it against the working tree.
    // Never change the journal policy of the separately opened inbox.
    db.set_prepared_statement_cache_capacity(96);
    db.execute_batch(
        "PRAGMA trusted_schema=OFF;
         PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA cache_size=-32768;
         PRAGMA mmap_size=67108864;
         PRAGMA temp_store=MEMORY;
         CREATE TEMP TABLE changed(lookup TEXT PRIMARY KEY, target INTEGER) WITHOUT ROWID;",
    )?;
    Ok(true)
}

// Reads share the binding's secured connection and prepared statement
// cache with updates. Keep the query path read-only without reopening the
// cache by pathname or toggling connection-wide settings between calls.
fn select<'a>(db: &'a Connection, sql: &str) -> Result<CachedStatement<'a>> {
    let stmt = db.prepare_cached(sql)?;
    if !stmt.readonly() {
        return Err(Error::Forbidden);
    }
    Ok(stmt)
}

impl Index {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let mut db = open_database(path)?;
        let reset = match initialize(&mut db) {
            Ok(ready) => !ready,
            Err(e)
                if matches!(
                    e.sqlite_error_code(),
                    Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
                ) =>
            {
                true
            }
            Err(e) => return Err(e.into()),
        };
        if reset {
            // Never remove a journal, user file or queue passed in by mistake.
            if path.file_name().and_then(|p| p.to_str()) != Some("index.sqlite") {
                return Err(Error::IndexRebuilding);
            }
            drop(db);
            for suffix in ["-journal", "-wal", "-shm", ""] {
                let file = path.with_file_name(format!("index.sqlite{suffix}"));
                match fs::remove_file(file) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => (),
                }
            }
            db = open_database(path)?;
            if !initialize(&mut db)? {
                return Err(Error::IndexRebuilding);
            }
        }
        Ok(Self {
            db,
            root: None,
            references: RefCell::default(),
            graph_checks: graph::Verifier::default(),
        })
    }

    pub(super) fn generation(&self) -> Result<u64> {
        Ok(
            select(&self.db, "SELECT generation FROM index_state WHERE id=1")?
                .query_row([], |r| {
                    r.get::<_, i64>(0).map(|generation| generation as u64)
                })?,
        )
    }

    /// Count the current documents, including skills published on another
    /// device. Receipts are local and can represent edits to the same skill.
    pub(super) fn auto_skills(&self) -> Result<u64> {
        Ok(select(
            &self.db,
            "SELECT count(*) FROM documents
             WHERE path GLOB 'skills/*' AND status='active' AND index_error IS NULL",
        )?
        .query_row([], |row| row.get::<_, i64>(0).map(|count| count as u64))?)
    }

    pub(super) fn query(&self, request: &Value, binding: &str, epoch: u64) -> Result<Value> {
        if self.root.is_none() {
            return Err(Error::IndexRebuilding);
        }
        match request["op"].as_str() {
            Some("tree") => self.tree(request),
            Some("search") => self.search(request, binding, epoch),
            Some("document") => self.document(path(request)?),
            Some("section") => self.section(request, binding, epoch),
            Some("outline") => self.outline(path(request)?),
            Some("links") => self.links(path(request)?),
            Some("graph") => self.graph(request),
            _ => Err(Error::Forbidden),
        }
    }

    fn read(&self, path: &str) -> Result<String> {
        // firewall::read validates the complete path, including every
        // directory entry. Its only non-document exception is .gitignore.
        if path == ".gitignore" {
            return Err(Error::InvalidPath);
        }
        let root = self.root.as_deref().ok_or(Error::IndexRebuilding)?;
        match firewall::read(root, path) {
            Ok(text) => text.ok_or(Error::InvalidPath),
            Err(error) => {
                // A malformed request gets only a code. Preserve the
                // diagnostic for a valid path rejected during file I/O.
                validate_document(path)?;
                Err(error)
            }
        }
    }

    fn document(&self, path: &str) -> Result<Value> {
        let text = self.read(path)?;
        let blob = firewall::blob(text.as_bytes());
        let mut doc = json!({"op":"document","path":path,"blob":blob,"markdown":text});
        if markdown::frontmatter(&text).is_none() {
            doc["indexError"] = json!("frontmatter");
        }
        Ok(doc)
    }

    // Metadata may lag an external editor until the next reconciliation. Do
    // not apply cached byte ranges or release a snippet against another blob.
    fn current(&self, path: &str) -> Result<(String, String)> {
        let text = self.read(path)?;
        let blob = firewall::blob(text.as_bytes());
        self.check_blob(path, &blob)?;
        Ok((text, blob))
    }

    fn check_blob(&self, path: &str, blob: &str) -> Result<()> {
        let indexed: Option<String> = select(
            &self.db,
            "SELECT blob_oid FROM documents WHERE path = ? AND index_error IS NULL",
        )?
        .query_row([path], |r| r.get(0))
        .optional()?;
        if indexed.as_deref() != Some(blob) {
            return Err(Error::RevisionConflict);
        }
        Ok(())
    }

    fn outline(&self, path: &str) -> Result<Value> {
        self.current(path)?;
        let mut stmt = select(
            &self.db,
            "SELECT heading, level, start_byte, end_byte FROM sections
             WHERE document_id = (SELECT id FROM documents WHERE path = ?)
             AND heading IS NOT NULL ORDER BY ordinal",
        )?;
        let outline = stmt
            .query_map([path], |row| {
                Ok(json!({
                    "heading": row.get::<_, String>(0)?,
                    "level":row.get::<_, u8>(1)?,
                    "startByte":row.get::<_, u32>(2)?,
                    "endByte":row.get::<_, u32>(3)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"op":"outline","outline": outline}))
    }
}

fn validate_document(path: &str) -> Result<()> {
    if path == ".gitignore" {
        return Err(Error::InvalidPath);
    }
    firewall::validate_path(path)
}

fn path(request: &Value) -> Result<&str> {
    let path = request["path"].as_str().ok_or(Error::InvalidPath)?;
    validate_document(path)?;
    Ok(path)
}

fn limit(request: &Value, default: usize, max: usize) -> usize {
    request["limit"]
        .as_u64()
        .map_or(default, |n| n.clamp(1, max as u64) as usize)
}

fn excerpt(text: &str, at: usize) -> String {
    let start = text.floor_char_boundary(at.saturating_sub(60));
    let end = text.floor_char_boundary((start + 240).min(text.len()));
    text[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
