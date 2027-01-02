use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, params};
use serde_json::value::RawValue;

use super::{invalid, save_row, sql, stamp};
use crate::agentctl::journal::items::{
    BoardNumbers, EVENTS_KEPT, ItemRecord, Items, MarkerLock, STATUSES,
};

const SCHEMA: &str = include_str!("../items_v1.sql");
const MAIL_INDEXES: &str = include_str!("../items_v2.sql");
const MEMORY: &str = include_str!("../items_v3.sql");
const QUESTIONS: &str = include_str!("../items_v4.sql");

const MOVES: &str = include_str!("moves.sql");

fn regular(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(invalid("expected a regular items file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn disk(path: &Path) -> io::Result<Connection> {
    // Never let SQLite create an empty replacement for a database we intended to reopen.
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(sql)?;
    // The marker serializes Momo writers. Give SQLite a short retry window for transient file locks.
    db.busy_timeout(Duration::from_millis(500)).map_err(sql)?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA fullfsync=OFF;")
        .map_err(sql)?;
    Ok(db)
}

fn enable_wal(db: &Connection) -> io::Result<()> {
    // Only switch the verified canonical file. The import must reach its final name as one file.
    // FULL flushes the WAL on commit, so receipts and pending mail survive an acknowledged write.
    let journal: String = db
        .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
        .map_err(sql)?;
    if journal != "wal" {
        return Err(invalid("could not enable the items write-ahead log"));
    }
    // The writer stays open. Checkpoint passively at about 1 MiB of 4 KiB pages.
    // A reader may pin a larger log. Reclaim the excess on reuse once it lets go.
    db.pragma_update(None, "wal_autocheckpoint", 256)
        .map_err(sql)?;
    db.pragma_update(None, "journal_size_limit", 1024 * 1024)
        .map_err(sql)
}

fn initialize(db: &mut Connection, original: Option<&str>) -> io::Result<()> {
    let tx = db.transaction().map_err(sql)?;
    tx.execute_batch(SCHEMA).map_err(sql)?;
    tx.execute_batch(MAIL_INDEXES).map_err(sql)?;
    tx.execute_batch(MEMORY).map_err(sql)?;
    tx.execute_batch(QUESTIONS).map_err(sql)?;
    tx.execute_batch(MOVES).map_err(sql)?;
    if let Some(text) = original {
        // Untagged Serde buffers decimal timestamps as maps with serde_json's arbitrary_precision.
        // Decode each original object directly so numeric types and duplicate-field checks survive.
        let rows: Vec<&RawValue> = serde_json::from_str(text)?;
        // Serde also accepts positional tuples for structs. The journal format never did.
        let tuple: bool = tx
            .query_row(
                "WITH t AS (SELECT id, parent, key, type FROM json_tree(?1))
                 SELECT EXISTS(SELECT 1 FROM t WHERE type='array' AND parent IS NOT NULL
                 AND key NOT IN ('options','decisions','links','events','retired')
                 AND NOT EXISTS (SELECT 1 FROM t p WHERE p.id = t.parent AND p.key = 'retired'))",
                [text],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if tuple {
            return Err(invalid("an items.json record is not an object"));
        }
        let mut numbers = BoardNumbers::default();
        let mut items: Vec<ItemRecord> = Vec::new();
        for row in rows {
            if let Ok(board) = serde_json::from_str::<BoardNumbers>(row.get()) {
                numbers.last_issued.extend(board.last_issued);
            } else {
                items.push(serde_json::from_str(row.get())?);
            }
        }
        for item in &items {
            if numbers
                .last_issued
                .get(&item.bot)
                .is_some_and(|n| *n < item.number)
            {
                numbers.last_issued.remove(&item.bot);
            }
        }
        let mut last = items
            .iter()
            .flat_map(|i| &i.events)
            .map(|e| e.id)
            .max()
            .unwrap_or(0);
        let mut ids = HashSet::new();
        for item in &mut items {
            stamp(item, 0, &mut last)?;
            for event in &item.events {
                if !ids.insert(event.id) {
                    return Err(invalid("duplicate items.json event id"));
                }
            }
        }
        for mut item in items {
            if item.id.trim().is_empty()
                || item.bot.trim().is_empty()
                || item.session.trim().is_empty()
                || item.title.trim().is_empty()
                || !STATUSES.contains(&item.status.as_str())
            {
                return Err(invalid("invalid items.json item identity, title or status"));
            }
            // Old versions discarded a prefix. A retained answer or active question can still
            // name an ask in that prefix; it must not be fabricated or silently renumbered.
            let lowest = item.events.iter().map(|e| e.id).min();
            let pruned = |id: u64| id > 0 && lowest.is_some_and(|n| id < n) && !ids.contains(&id);
            let mut earlier = HashSet::new();
            for event in &item.events {
                if event.at.is_empty()
                    || event.kind.is_empty()
                    || !matches!(event.actor.as_str(), "bot" | "owner")
                {
                    return Err(invalid("invalid items.json event"));
                }
                if let Some(id) = event.question
                    && !earlier.contains(&id)
                    && !pruned(id)
                {
                    return Err(invalid("an items.json event names a missing question"));
                }
                earlier.insert(event.id);
            }
            if let Some(q) = &item.question
                && !(earlier.contains(&q.id) || pruned(q.id) || q.id == 0 && item.events.is_empty())
            {
                return Err(invalid("an items.json item names a missing question"));
            }
            save_row(&tx, &mut item, 0, true)?;
        }
        for (bot, last) in &numbers.last_issued {
            tx.execute(
                "INSERT INTO item_board(bot,last_issued) VALUES (?1,?2)",
                params![bot, last],
            )
            .map_err(sql)?;
        }
    }
    tx.commit().map_err(sql)
}

fn verify(db: &Connection, path: &Path) -> io::Result<i64> {
    let integer = |p| db.query_row(p, [], |r| r.get::<_, i64>(0)).map_err(sql);
    let version = integer("PRAGMA user_version")?;
    if integer("PRAGMA application_id")? != 0x4f49544d || !matches!(version, 1..=5) {
        return Err(invalid("unrecognized or incomplete items database"));
    }
    // After a crash page_count can include committed pages still in the WAL. Finish recovery
    // before comparing it with the main file length. A pinned reader can delay recovery.
    let busy = integer("PRAGMA wal_checkpoint(FULL)")?;
    if busy != 0 {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "items recovery is busy",
        ));
    }
    if integer("PRAGMA page_count")?
        .checked_mul(integer("PRAGMA page_size")?)
        .and_then(|bytes| u64::try_from(bytes).ok())
        != Some(fs::metadata(path)?.len())
    {
        return Err(invalid(
            "items database length disagrees with its page count",
        ));
    }
    // A version number alone can't distinguish a damaged or dropped table/index from an empty one.
    let schemas = [
        SCHEMA,
        if version >= 2 { MAIL_INDEXES } else { "" },
        if version >= 3 { MEMORY } else { "" },
        if version >= 4 { QUESTIONS } else { "" },
        if version >= 5 { MOVES } else { "" },
    ];
    let expected: Vec<_> = schemas
        .into_iter()
        .flat_map(|s| s.split(';'))
        .filter_map(|s| s.find("CREATE ").map(|i| &s[i..]))
        .collect();
    let mut stmt = db
        .prepare("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT GLOB 'sqlite_*'")
        .map_err(sql)?;
    let mut rows = stmt.query([]).map_err(sql)?;
    let mut count = 0;
    while let Some(row) = rows.next().map_err(sql)? {
        let ddl: String = row.get(0).map_err(sql)?;
        if !expected
            .iter()
            .any(|s| s.split_whitespace().eq(ddl.split_whitespace()))
        {
            // An unreleased build's v3 (review build 3fff96f) kept copies of MEMORY.md and of tidied files in these
            // tables. No release ever wrote them, so there is nothing to migrate; the file is refused by name.
            let mut words = ddl.split_whitespace();
            if words
                .nth(2)
                .is_some_and(|table| table == "bot_memory" || table == "bot_memory_tidy")
            {
                return Err(invalid(
                    "items database written by an unreleased test build of bot memory (it keeps copies of MEMORY.md); quit Momo and delete items.sqlite3 to start a new one",
                ));
            }
            return Err(invalid("unexpected items database schema"));
        }
        count += 1;
    }
    if count != expected.len() {
        return Err(invalid("incomplete items database schema"));
    }
    let integrity: String = db
        .query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))
        .map_err(sql)?;
    if integrity != "ok" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, integrity));
    }
    if integer("SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)")? != 0 {
        return Err(invalid("orphaned item event"));
    }
    Ok(version)
}

fn load(db: Connection, writer: Option<MarkerLock>) -> io::Result<Items> {
    let mut items = Vec::new();
    let mut by_id = HashMap::new();
    {
        let mut current = db
            .prepare("SELECT current_json FROM item ORDER BY ordinal")
            .map_err(sql)?;
        let mut history = db
            .prepare(
                "SELECT event_json FROM item_event WHERE item=?1 ORDER BY position DESC LIMIT ?2",
            )
            .map_err(sql)?;
        let mut rows = current.query([]).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            let text: String = row.get(0).map_err(sql)?;
            let mut item: ItemRecord = serde_json::from_str(&text)?;
            let mut tail = history.query((&item.id, EVENTS_KEPT as i64)).map_err(sql)?;
            while let Some(row) = tail.next().map_err(sql)? {
                let text: String = row.get(0).map_err(sql)?;
                item.events.push(serde_json::from_str(&text)?);
            }
            item.events.reverse();
            by_id.insert(item.id.clone(), items.len());
            items.push(item);
        }
    }
    let (last_event, largest): (i64, i64) = db
        .query_row(
            "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name='item_event'),0),
                coalesce(max(id),0) FROM item_event",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(sql)?;
    let last_event = u64::try_from(last_event).map_err(|_| invalid("negative event sequence"))?;
    if last_event < largest as u64 {
        return Err(invalid("invalid item event high-water mark"));
    }
    let mut numbers = BoardNumbers::default();
    {
        let mut boards = db
            .prepare("SELECT bot, last_issued FROM item_board")
            .map_err(sql)?;
        let mut rows = boards.query([]).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            let bot: String = row.get(0).map_err(sql)?;
            let last: i64 = row.get(1).map_err(sql)?;
            let last =
                u32::try_from(last).map_err(|_| invalid("board item number out of range"))?;
            numbers.last_issued.insert(bot, last);
        }
    }
    let loaded = Items {
        moves: super::super::ownership::Moves::load(&db)?,
        revocations: Default::default(),
        db,
        _writer: writer,
        file: None,
        numbers,
        feed: super::super::queries::Feed::load(&items),
        items,
        by_id,
        last_event,
        restored_through: last_event,
        mail_cursor: String::new(),
        unsaved_questions: Vec::new(),
        #[cfg(any(test, feature = "test-support"))]
        full_reads: Default::default(),
    };
    loaded.publish_revocations();
    Ok(loaded)
}

/// A previous owner killed before MarkerLock dropped can still leave an inherited flock
/// until its child execs. SQLite's own fcntl locks are per process and never inherited.
const MARKER_SETTLE: Duration = Duration::from_millis(500);

fn lock_marker(writer: File, mut wait: impl FnMut(Duration)) -> io::Result<MarkerLock> {
    let deadline = std::time::Instant::now() + MARKER_SETTLE;
    loop {
        match writer.try_lock() {
            Ok(()) => return Ok(MarkerLock(writer)),
            Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                wait(Duration::from_millis(10));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

pub(super) fn open(legacy: Option<&Path>) -> io::Result<Items> {
    let Some(legacy) = legacy else {
        let mut db = Connection::open_in_memory().map_err(sql)?;
        db.execute_batch("PRAGMA foreign_keys=ON").map_err(sql)?;
        initialize(&mut db, None)?;
        return load(db, None);
    };
    let path = legacy.with_extension("sqlite3");
    let marker = legacy.with_extension("sqlite3.committed");
    if legacy == path || legacy == marker {
        return Err(invalid("items.json path collides with the database"));
    }
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let marked = regular(&marker)?;
    if !regular(&path)? {
        if marked {
            return Err(invalid("committed items database is missing"));
        }
        let original = if regular(legacy)? {
            Some(fs::read_to_string(legacy)?)
        } else {
            None
        };
        // Keep malformed/partially imported data out of the canonical filename, even on process death.
        let tmp = tempfile::NamedTempFile::new_in(dir)?.into_temp_path();
        let mut db = disk(&tmp)?;
        initialize(&mut db, original.as_deref())?;
        db.close().map_err(|(_, e)| sql(e))?;
        tmp.persist_noclobber(&path).map_err(|e| e.error)?;
    }
    if fs::metadata(&path)?.len() < 512 {
        return Err(invalid("empty or truncated items database"));
    }
    let mut marker_options = File::options();
    marker_options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        marker_options.mode(0o600);
    }
    // Lock an existing store before recovery. On first use, never leave a commitment marker
    // for a file that failed validation.
    let lock = || lock_marker(marker_options.open(&marker)?, std::thread::sleep);
    let writer = marked.then(lock).transpose()?;
    let mut db = disk(&path)?;
    let version = verify(&db, &path)?;
    if !marked && regular(legacy)? {
        let mut mode = fs::metadata(legacy)?.permissions();
        mode.set_readonly(true);
        fs::set_permissions(legacy, mode)?;
    }
    let writer = match writer {
        Some(held) => held,
        None => lock()?,
    };
    enable_wal(&db)?;
    writer.0.sync_all()?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    if version < 5 {
        let tx = db.transaction().map_err(sql)?;
        if version == 1 {
            tx.execute_batch(MAIL_INDEXES).map_err(sql)?;
        }
        if version < 3 {
            tx.execute_batch(MEMORY).map_err(sql)?;
        }
        if version < 4 {
            tx.execute_batch(QUESTIONS).map_err(sql)?;
        }
        tx.execute_batch(MOVES).map_err(sql)?;
        tx.commit().map_err(sql)?;
    }
    let mut loaded = load(db, Some(writer))?;
    loaded.file = Some(legacy.to_path_buf());
    Ok(loaded)
}

#[cfg(test)]
#[test]
fn items_wal_reopens_with_revocations_while_an_old_reader_retains_its_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("items.json");
    let mut items = Items::new(Some(file.clone())).unwrap();
    let old = items.revocations.clone();
    items
        .add(
            serde_json::from_value(serde_json::json!({
                "id":"i","bot":"b","session":"s","title":"task","status":"working","number":1,
                "work":{"generation":1,"requestedBy":"s","effectKey":"e","processTag":"tag",
                        "acceptedTab":"worker","session":"original","revoked":true}
            }))
            .unwrap(),
        )
        .unwrap();
    assert!(old.contains(None, "worker", Some("original")));
    drop(items);
    let mut reopened = Items::new(Some(file)).unwrap();
    let view = reopened.revocations.clone();
    let mut tags = HashSet::new();
    view.extend_stopping(&mut tags);
    assert_eq!(tags, HashSet::from(["tag".to_string()]));
    assert!(view.contains(None, "worker", Some("original")));
    reopened.remove_bot("b").unwrap();
    tags.clear();
    view.extend_stopping(&mut tags);
    assert!(tags.is_empty());
    assert!(!view.contains(None, "worker", Some("original")));
    assert!(old.contains(None, "worker", Some("original")));
}

#[cfg(test)]
#[test]
fn items_wal_does_not_mark_an_invalid_database_as_committed() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("items.json");
    let path = file.with_extension("sqlite3");
    fs::write(&file, "[]").unwrap();
    let mut db = Connection::open(&path).unwrap();
    initialize(&mut db, None).unwrap();
    db.execute_batch("DROP TABLE item_mail").unwrap();
    drop(db);
    let before = fs::read(&path).unwrap();
    assert_eq!(
        Items::new(Some(file.clone())).err().unwrap().kind(),
        io::ErrorKind::InvalidData,
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(!file.with_extension("sqlite3.committed").exists());
    assert!(!fs::metadata(&file).unwrap().permissions().readonly());
}

#[cfg(test)]
#[test]
fn items_wal_reclaims_a_pinned_log_on_reuse_without_reopening_the_writer() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("items.json");
    let wal = file.with_extension("sqlite3-wal");
    let wal_len = || File::open(&wal).unwrap().metadata().unwrap().len();
    let mut items = Items::new(Some(file.clone())).unwrap();
    let reader = Connection::open(file.with_extension("sqlite3")).unwrap();
    let count = || {
        reader
            .query_row("SELECT count(*) FROM item", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(count(), 0);
    let payload = "x".repeat(1280 * 1024);
    items
        .add(
            serde_json::from_value(serde_json::json!({
                "id":"i","bot":"b","number":1,"session":"s","title":"task",
                "status":"working","description":payload
            }))
            .unwrap(),
        )
        .unwrap();
    assert_eq!(count(), 0);
    assert!(wal_len() > 1024 * 1024);
    reader.execute_batch("COMMIT").unwrap();

    // The first commit can now finish the checkpoint. The next starts a new WAL cycle.
    items.new_board("one");
    items.new_board("two");
    assert!(wal_len() <= 1024 * 1024);
    assert_eq!(count(), 1);
    assert_eq!(items.committed_get("i").unwrap().description, Some(payload));
}

#[cfg(test)]
#[test]
fn items_wal_preserves_the_rollback_database_and_replays_uncheckpointed_pages() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("items.json");
    let path = file.with_extension("sqlite3");
    let mut legacy = Connection::open(&path).unwrap();
    legacy.execute_batch("PRAGMA journal_mode=DELETE").unwrap();
    initialize(
        &mut legacy,
        Some(r#"[{"id":"i","bot":"b","number":1,"session":"s","title":"before","status":"working"}]"#),
    )
    .unwrap();
    drop(legacy);
    let mut items = Items::new(Some(file.clone())).unwrap();
    let db = &items.db;
    let text = |q| db.query_row(q, [], |r| r.get::<_, String>(0)).unwrap();
    let number = |q| db.query_row(q, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(text("PRAGMA journal_mode"), "wal");
    assert_eq!(text("PRAGMA locking_mode"), "normal");
    assert_eq!(number("PRAGMA synchronous"), 2);
    assert_eq!(number("PRAGMA fullfsync"), 0);
    assert!(number("PRAGMA busy_timeout") > 0);
    assert_eq!(items.get("i").unwrap().title, "before");

    // An open reader pins the old pages. Even closing the writer cannot checkpoint the new ones.
    let reader = Connection::open(&path).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let description = || {
        reader
            .query_row(
                "SELECT json_extract(current_json,'$.description') FROM item",
                [],
                |row| row.get::<_, Option<String>>(0),
            )
            .unwrap()
    };
    assert!(description().is_none());
    let initial = fs::metadata(&path).unwrap().len();
    let payload = "x".repeat(128 * 1024);
    items
        .change("i", |row| row.description = Some(payload.clone()))
        .unwrap();
    assert!(description().is_none());
    drop(items);
    reader.execute_batch("COMMIT").unwrap();
    assert_eq!(fs::metadata(&path).unwrap().len(), initial);
    let loaded = Items::new(Some(file)).unwrap();
    assert_eq!(
        loaded.get("i").unwrap().description.as_ref(),
        Some(&payload)
    );
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
