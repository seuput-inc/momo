//! A disposable projection, never a source of session paths or snippets. FTS
//! only rejects candidates. Every positive still needs a fresh authorized read.
use crate::relock::Relock;
use std::collections::HashSet;
use std::fs::{self, File, Metadata, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use momo_base::fs::disk::linked;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, params};

const SCHEMA: &str = "
    CREATE TABLE sources(id INTEGER PRIMARY KEY, key TEXT UNIQUE NOT NULL, stamp TEXT NOT NULL);
    CREATE TABLE chunks(id INTEGER PRIMARY KEY, source INTEGER NOT NULL);
    CREATE INDEX by_source ON chunks(source);
    CREATE VIRTUAL TABLE terms USING fts5(body, tokenize='trigram case_sensitive 1',
        content='', contentless_delete=1, detail=none);
    PRAGMA user_version=2;";

// A non-ASCII scalar between separators makes even one CJK character
// searchable. Keep ASCII contiguous for paths, source identifiers and URLs.
// SQLite's tokenizer stops at NUL, including holes in sparse journal files.
fn grams(lower: &str) -> String {
    let mut text = String::with_capacity(lower.len());
    for c in lower.chars() {
        if c.is_ascii() {
            text.push(if c == '\0' { ' ' } else { c });
        } else {
            text.extend(['\u{1}', c, '\u{1}']);
        }
    }
    text
}

// detail=none indexes unordered trigrams only. A bounded conjunction is
// sufficient since the existing literal matcher verifies all terms, including
// one- and two-byte ASCII and lone UTF-16 units, on the source.
pub(crate) fn expression<'a>(terms: impl Iterator<Item = &'a str>) -> Option<String> {
    // All trigrams of one term occur in the same JSONL chunk. Other
    // terms may be in different messages, so verify them on the source.
    let term = terms
        .filter(|term| term.len() >= 3 || !term.is_ascii())
        .max_by_key(|term| term.len())?;
    let text = grams(term);
    let mut clauses = Vec::new();
    let mut chars = text.chars();
    while let (Some(a), Some(b), Some(c)) = (chars.next(), chars.next(), chars.next()) {
        let gram = String::from_iter([a, b, c]);
        clauses.push(format!("\"{}\"", gram.replace('"', "\"\"")));
        if clauses.len() == 32 {
            break;
        }
    }
    (!clauses.is_empty()).then(|| clauses.join(" AND "))
}

fn regular(path: &Path) -> bool {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && !linked(&meta) => {
            #[cfg(unix)]
            {
                std::os::unix::fs::MetadataExt::nlink(&meta) == 1
            }
            #[cfg(not(unix))]
            {
                true
            }
        }
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        _ => false,
    }
}

fn initialize(db: &mut Connection, check: bool) -> rusqlite::Result<bool> {
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")?;
    let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version == 0
        && !db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
            r.get::<_, bool>(0)
        })?
    {
        let tx = db.transaction()?;
        tx.execute_batch(SCHEMA)?;
        tx.commit()?;
        return Ok(true);
    }
    if version != 2
        || !db.query_row(
            "SELECT count(*)=7 FROM sqlite_schema WHERE type='table' AND name IN
        ('sources','chunks','terms','terms_data','terms_idx','terms_config','terms_docsize')",
            [],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(false);
    }
    if check {
        if db.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0))? != "ok" {
            return Ok(false);
        }
        db.execute("INSERT INTO terms(terms) VALUES('integrity-check')", [])?;
    }
    Ok(true)
}

pub(crate) struct Index {
    db: Connection,
    _lock: Option<File>,
}

impl Index {
    pub(crate) fn memory() -> Option<Self> {
        let mut db = Connection::open_in_memory().ok()?;
        initialize(&mut db, false).ok()?;
        Some(Self { db, _lock: None })
    }

    pub(crate) fn open(profile: &Path) -> Option<Self> {
        let dir = profile.canonicalize().ok()?.join("session-search");
        crate::disk::tree::make_dirs(&dir, 0o700).ok()?;
        let meta = dir.symlink_metadata().ok()?;
        if !meta.is_dir() || linked(&meta) {
            return None;
        }
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let lock = dir.join("index.lock");
        if !regular(&lock) {
            return None;
        }
        let lock = options.open(lock).ok()?;
        lock.try_lock().ok()?;
        let path = dir.join("index.sqlite");
        let files = [
            "index.sqlite",
            "index.sqlite-journal",
            "index.sqlite-wal",
            "index.sqlite-shm",
        ]
        .map(|n| dir.join(n));
        if !files.iter().all(|file| regular(file)) {
            return None;
        }
        // Integrity walks every posting. Once per process and database is
        // enough. A corrupt query also marks the cache for reconstruction.
        static CHECKED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);
        let check = !CHECKED.relock().contains(&path);
        for attempt in 0..2 {
            options.open(&path).ok()?;
            let mut db = Connection::open_with_flags(
                &path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )
            .ok()?;
            match initialize(&mut db, check) {
                Ok(true) => {
                    CHECKED.relock().insert(path.clone());
                    return Some(Self {
                        db,
                        _lock: Some(lock),
                    });
                }
                Ok(false) => (),
                Err(error)
                    if matches!(
                        error.sqlite_error_code(),
                        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
                    ) => {}
                Err(_) => return None,
            }
            drop(db);
            if attempt == 0 {
                // Only the dedicated cache and its sidecars, under the same
                // lock that serializes refresh and rebuild across processes.
                for file in &files {
                    if let Err(e) = fs::remove_file(file)
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        return None;
                    }
                }
            }
        }
        None
    }

    pub(crate) fn refresh(
        &mut self,
        expression: &str,
        update: impl FnOnce(&Writer<'_>) -> rusqlite::Result<()>,
    ) -> rusqlite::Result<HashSet<String>> {
        let result = (|| {
            let tx = self.db.transaction()?;
            update(&Writer(&tx))?;
            let matches = tx
                .prepare(
                    "SELECT key FROM terms JOIN chunks ON chunks.id=terms.rowid
                 JOIN sources ON sources.id=chunks.source WHERE terms MATCH ?",
                )?
                .query_map([expression], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            tx.commit()?;
            Ok(matches)
        })();
        if let Err(rusqlite::Error::SqliteFailure(error, _)) = &result
            && matches!(
                error.code,
                ErrorCode::DatabaseCorrupt
                    | ErrorCode::NotADatabase
                    | ErrorCode::SchemaChanged
                    | ErrorCode::Unknown
            )
        {
            // The current search falls back to the source. On the next open
            // a bad projection cannot be mistaken for an empty result.
            let _ = self.db.pragma_update(None, "user_version", 0);
        }
        result
    }
}

fn stamp(meta: &Metadata) -> String {
    format!(
        "{}:{:?}:{:?}",
        meta.len(),
        meta.modified().ok(),
        meta.created().ok()
    )
}

pub(crate) struct Writer<'a>(&'a Connection);

impl Writer<'_> {
    pub(super) fn invalidate(&self, dirty: &super::Dirty) -> rusqlite::Result<()> {
        if dirty.all {
            self.0
                .execute("UPDATE sources SET stamp='' WHERE key GLOB 's:*'", [])?;
        } else {
            let mut mark = self
                .0
                .prepare_cached("UPDATE sources SET stamp='' WHERE key=?")?;
            for path in &dirty.paths {
                if let Some(path) = path.to_str() {
                    mark.execute([super::stock_key(path)])?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn record(
        &self,
        key: &str,
        meta: &Metadata,
        load: impl FnOnce() -> Option<String>,
    ) -> rusqlite::Result<()> {
        self.parts(key, meta, || {
            std::iter::once(load().ok_or_else(|| std::io::ErrorKind::InvalidData.into()))
        })
    }

    pub(crate) fn parts<I: Iterator<Item = std::io::Result<String>>>(
        &self,
        key: &str,
        meta: &Metadata,
        load: impl FnOnce() -> I,
    ) -> rusqlite::Result<()> {
        let stamp = stamp(meta);
        let old = self
            .0
            .prepare_cached("SELECT id, stamp FROM sources WHERE key=?")?
            .query_row([key], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .optional()?;
        if let Some((id, prev)) = old {
            if stamp == prev {
                return Ok(());
            }
            self.0
                .prepare_cached(
                    "DELETE FROM terms WHERE rowid IN (SELECT id FROM chunks WHERE source=?)",
                )?
                .execute([id])?;
            self.0
                .prepare_cached("DELETE FROM chunks WHERE source=?")?
                .execute([id])?;
            self.0
                .prepare_cached("DELETE FROM sources WHERE id=?")?
                .execute([id])?;
        }
        self.0
            .prepare_cached("INSERT INTO sources(key,stamp) VALUES(?,?)")?
            .execute(params![key, stamp])?;
        let source = self.0.last_insert_rowid();
        for part in load() {
            let lower = part.map_err(|_| rusqlite::Error::InvalidQuery)?;
            self.0
                .prepare_cached("INSERT INTO chunks(source) VALUES(?)")?
                .execute([source])?;
            self.0
                .prepare_cached("INSERT INTO terms(rowid,body) VALUES(?,?)")?
                .execute(params![self.0.last_insert_rowid(), grams(&lower)])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_sources_survive_restart_and_rebuild_without_touching_journals() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("entry.jsonl");
        let cache = dir.path().join("session-search/index.sqlite");
        let body = "동기화 오류를 수정했어요 修正済み 变量";
        fs::write(&source, body).unwrap();
        let search = |term: &str, changed: bool| {
            let mut db = Index::open(dir.path()).unwrap();
            let mut read = false;
            let keys = db
                .refresh(&expression(term.split_whitespace()).unwrap(), |writer| {
                    writer.record("one", &source.metadata().unwrap(), || {
                        read = true;
                        fs::read_to_string(&source).ok()
                    })
                })
                .unwrap();
            assert_eq!(read, changed);
            keys.contains("one")
        };
        assert!(search("기화 오류 修正", true));
        assert!(search("修 变量", false));
        assert!(!search("내용없음", false));
        assert!(
            !fs::read(&cache)
                .unwrap()
                .windows(body.len())
                .any(|bytes| bytes == body.as_bytes())
        );
        fs::write(&cache, "damaged index").unwrap();
        assert!(search("오류", true));
        Connection::open(&cache)
            .unwrap()
            .execute_batch("PRAGMA user_version=99;")
            .unwrap();
        assert!(search("수정", true));
        assert_eq!(fs::read_to_string(&source).unwrap(), body);
        fs::write(&source, "replaced").unwrap();
        assert!(!search("오류", true));
        assert!(search("replaced", false));
    }

    #[cfg(unix)]
    #[test]
    fn indexed_cache_rejects_redirected_files_and_sidecars() {
        let root = tempfile::tempdir().unwrap();
        let journal = root.path().join("source.jsonl");
        fs::write(&journal, b"owner").unwrap();
        for file in [
            "index.sqlite",
            "index.sqlite-wal",
            "index.sqlite-journal",
            "index.lock",
        ] {
            let profile = tempfile::tempdir().unwrap();
            let dir = profile.path().join("session-search");
            fs::create_dir(&dir).unwrap();
            std::os::unix::fs::symlink(&journal, dir.join(file)).unwrap();
            assert!(Index::open(profile.path()).is_none());
            assert_eq!(fs::read(&journal).unwrap(), b"owner");
        }
    }
}
