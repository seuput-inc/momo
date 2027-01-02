use std::fs;
use std::io::{self, Seek, SeekFrom, Write};

use rusqlite::{Connection, DEFAULT_NAME, FileControl, OpenFlags};
use serde_json::json;
use tempfile::tempdir;

use super::{initialize, load};
use crate::agentctl::journal::items::{
    HISTORY_APPROVALS, HISTORY_PAGE, HISTORY_ROWS, ItemLink, ItemQuestion, ItemRecord, ItemWork,
    Items, QuestionEntry,
};
use crate::agentctl::rules::mail::{Mail, MailKind};

fn item(id: &str, bot: &str, number: u32) -> ItemRecord {
    ItemRecord {
        id: id.into(),
        bot: bot.into(),
        title: id.into(),
        number,
        session: format!("/{bot}"),
        status: "planned".into(),
        ..Default::default()
    }
}

fn changed(items: &Items, id: &str) -> ItemRecord {
    let mut row = items.get(id).unwrap().v1();
    row.version += 1;
    row.title = "changed".into();
    row.event("today", "owner", "commented", Some("new"));
    row
}

fn mail(id: &str) -> (String, Mail) {
    (
        "/b".into(),
        Mail::new(id, "owner", "Owner", "", MailKind::Note, "notes", 12.5),
    )
}

#[test]
fn room_origin_survives_reopen_and_only_the_reserved_generation_controls_delivery() {
    use crate::agentctl::journal::rooms::GroupOrigin;

    let root = tempdir().unwrap();
    let file = root.path().join("items.json");
    let mut items = Items::new(Some(file.clone())).unwrap();
    let mut row = item("task", "b", 0);
    assert!(json!(row).get("origin").is_none());
    let origin = GroupOrigin {
        bot: row.bot.clone(),
        room: "team".into(),
        host: Some("peer".into()),
        seq: 1,
        ..Default::default()
    };
    row.origin = Some(origin.clone());
    items.add(row).unwrap();
    let mut first: ItemWork = serde_json::from_value(json!({
        "generation":1, "requestedBy":"/room", "effectKey":"first", "released":true
    }))
    .unwrap();
    assert!(json!(first).get("origin").is_none());
    let work_origin = GroupOrigin { seq: 9, ..origin };
    first.origin = Some(work_origin.clone());
    items.commit_work("task", first.clone()).unwrap();
    drop(items);
    let mut items = Items::new(Some(file)).unwrap();
    let row = items.get("task").unwrap();
    assert_eq!(row.group_origin(), Some(&work_origin));
    assert!(json!(row.v1()).get("origin").is_none());
    let home = serde_json::from_value(json!({
        "generation":2, "requestedBy":"/home", "effectKey":"second"
    }))
    .unwrap();
    items.commit_work("task", home).unwrap();
    assert!(
        items
            .committed_get("task")
            .unwrap()
            .group_origin()
            .is_none()
    );
    assert!(items.undo_work("task", "second", Some(first)).unwrap());
    assert_eq!(
        items.get("task").unwrap().group_origin(),
        Some(&work_origin)
    );
}

#[test]
fn a_model_handoff_moves_items_and_waiting_owner_mail_together() {
    let root = tempdir().unwrap();
    let file = root.path().join("items.json");
    let mut items = Items::new(Some(file.clone())).unwrap();
    for id in ["one", "two"] {
        items.add(item(id, "b", 0)).unwrap();
    }
    let reply = mail("reply");
    items
        .commit_owner_scoped(vec![], None, None, std::slice::from_ref(&reply), &[], &[])
        .unwrap();
    items.set_fail_writes(true).unwrap();
    assert!(items.promote_local_session("/b", "new").is_err());
    assert_eq!(items.first_mail("/b").unwrap().as_ref(), Some(&reply.1));
    assert!(items.committed_rows().iter().all(|row| row.session == "/b"));
    items.set_fail_writes(false).unwrap();
    assert!(items.promote_local_session("/b", "new").unwrap());
    drop(items);
    let stored = Items::new(Some(file)).unwrap();
    assert!(stored.first_mail("/b").unwrap().is_none());
    assert_eq!(stored.first_mail("new").unwrap().as_ref(), Some(&reply.1));
    for id in ["one", "two"] {
        assert_eq!(stored.get(id).unwrap().session, "new");
    }
}

#[test]
fn a_second_process_cannot_serve_a_stale_cache() {
    const CHILD_PATH: &str = "MOMO_ITEMS_TEST_SECOND_WRITER";
    if let Some(path) = std::env::var_os(CHILD_PATH) {
        let error = Items::new(Some(path.into())).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        return;
    }
    let dir = tempdir().unwrap();
    let path = dir.path().join("items.json");
    let owner = Items::new(Some(path.clone())).unwrap();
    let (_, module) = module_path!().split_once("::").unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(format!(
            "{module}::a_second_process_cannot_serve_a_stale_cache"
        ))
        .env(CHILD_PATH, &path)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    drop(owner);
    assert!(Items::new(Some(path)).is_ok());
}

#[test]
fn dropping_items_releases_the_marker_even_if_a_child_keeps_a_descriptor() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("items.json");
    let owner = Items::new(Some(path.clone())).unwrap();
    // Like fork, try_clone keeps the same open file description alive across drop.
    let inherited = owner._writer.as_ref().unwrap().0.try_clone().unwrap();
    drop(owner);
    let reopened = Items::new(Some(path)).unwrap();
    drop(inherited);
    drop(reopened);
}

#[test]
fn a_reopen_waits_out_a_marker_lock_a_spawned_child_briefly_inherited() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("items.json");
    drop(Items::new(Some(path.clone())).unwrap());
    let marker = path.with_extension("sqlite3.committed");
    let open_marker = || {
        fs::File::options()
            .read(true)
            .write(true)
            .open(&marker)
            .unwrap()
    };
    let inherited = open_marker();
    inherited.try_lock().unwrap();
    // Simulate exec on the first contention, independent of thread scheduling.
    let mut retries = 0;
    let live = super::lock_marker(open_marker(), |_| {
        retries += 1;
        inherited.unlock().unwrap();
    })
    .unwrap();
    assert_eq!(retries, 1);
    assert_eq!(
        Items::new(Some(path.clone())).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    drop(live);
    assert!(Items::new(Some(path)).is_ok());
}

#[test]
fn migration_keeps_the_original_and_ids_across_a_pruned_prefix_and_a_reload() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("items.json");
    let original = json!([
        {"lastIssued":{"b":9}},
        {"id":"old", "bot":"b", "number":1, "session":"/b", "title":"old", "status":"needs_you", "touched":12.5,
         "events":[{"at":"x", "actor":"bot", "kind":"made"},
                   {"id":10, "at":"between", "actor":"bot", "kind":"edited"},
                   {"at":"y", "actor":"bot", "kind":"asked"}], "question":{"text":"which?"}},
        {"id":"pruned", "bot":"b", "number":2, "session":"/b", "title":"pruned", "status":"needs_you",
         "events":[{"id":90, "at":"a", "actor":"owner", "kind":"answered", "question":7, "request":"legacy"}],
         "question":{"id":89,"text":"still open"}}
    ]).to_string();
    fs::write(&path, &original).unwrap();
    let mode = fs::metadata(&path).unwrap().permissions();
    let mut items = Items::new(Some(path.clone())).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    assert_eq!(items.get("old").unwrap().question.as_ref().unwrap().id, 92);
    assert_eq!(items.get("old").unwrap().events[0].id, 91);
    assert_eq!(
        items.get("pruned").unwrap().question.as_ref().unwrap().id,
        89
    );
    assert_eq!(items.get("pruned").unwrap().events[0].question, Some(7));
    items
        .change("pruned", |r| {
            for _ in 0..55 {
                r.event("z", "bot", "edited", None);
            }
        })
        .unwrap();
    drop(items);
    let items = Items::new(Some(path.clone())).unwrap();
    assert_eq!(items.get("old").unwrap().touched, 12.5);
    assert_eq!(items.next_number("b"), 10);
    assert_eq!(
        items
            .visible(0.0)
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["old", "pruned"]
    );
    assert_eq!(
        items
            .get("old")
            .unwrap()
            .events
            .iter()
            .map(|e| e.id)
            .collect::<Vec<_>>(),
        [91, 10, 92]
    );
    let pruned = items.get("pruned").unwrap();
    assert_eq!(pruned.events.len(), 50);
    assert_eq!(pruned.events[0].id, 98);
    assert!(items.has_request("pruned", "legacy").unwrap());
    assert!(!items.has_request("old", "legacy").unwrap());
    assert_eq!(
        items
            .item_receipt("b", &json!("pruned"), "legacy", Some(7))
            .unwrap(),
        json!({"outcome":"answered"})
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    drop(items);
    fs::set_permissions(&path, mode).unwrap();
}

#[test]
fn malformed_originals_never_publish_a_prefix_and_can_be_repaired() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("items.json");
    let good = serde_json::to_value(item("first", "b", 1)).unwrap();
    let second = serde_json::to_value(item("second", "b", 2)).unwrap();
    let mut cases = vec![
        "".into(),
        "{".into(),
        "{}".into(),
        "[]\0".into(),
        "null".into(),
        r#"[{"lastIssued":{"b":1},"lastIssued":{"b":2}}]"#.into(),
        json!([good, null]).to_string(),
    ];
    for (field, value) in [
        ("id", json!("first")),
        ("number", json!(1)),
        ("number", json!(0)),
        ("title", json!(42)),
        ("bot", json!("")),
        ("status", json!("later")),
        ("futureData", json!({"otherwise":"lost"})),
        ("links", json!([{"kind":"url","ref":"a","unknown":true}])),
        ("wait", json!(["positional tuple"])),
        (
            "events",
            json!([{"id":3,"at":"a","actor":"bot","kind":"made"},{"id":3,"at":"b","actor":"bot","kind":"made"}]),
        ),
        (
            "events",
            json!([{"id":2,"at":"a","actor":"owner","kind":"answered","question":1},{"id":1,"at":"b","actor":"bot","kind":"asked"}]),
        ),
        (
            "events",
            json!([{"id":2,"at":"a","actor":"owner","kind":"answered","question":3}]),
        ),
        (
            "events",
            json!([{"id":u64::MAX,"at":"a","actor":"bot","kind":"made"}]),
        ),
    ] {
        let mut bad = second.clone();
        bad[field] = value;
        cases.push(json!([good, bad]).to_string());
    }
    for original in cases {
        fs::write(&path, &original).unwrap();
        assert!(Items::new(Some(path.clone())).is_err(), "{original}");
        assert!(!path.with_extension("sqlite3").exists());
        assert!(!path.with_extension("sqlite3.committed").exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(!fs::metadata(&path).unwrap().permissions().readonly());
    }
    let mode = fs::metadata(&path).unwrap().permissions();
    fs::write(&path, json!([good]).to_string()).unwrap();
    assert!(
        Items::new(Some(path.clone()))
            .unwrap()
            .get("first")
            .is_some()
    );
    fs::set_permissions(path, mode).unwrap();
}

#[test]
fn damaged_or_missing_sqlite_is_never_replaced_with_the_original() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("items.json");
    fs::write(&path, "[]").unwrap();
    let mode = fs::metadata(&path).unwrap().permissions();
    let database = path.with_extension("sqlite3");
    let mut items = Items::new(Some(path.clone())).unwrap();
    items.add(item("post-import", "b", 1)).unwrap();
    let size: u32 = items
        .db
        .query_row("PRAGMA page_size", [], |r| r.get(0))
        .unwrap();
    // Damage a live page at EOF: every page of the file is in use.
    let unused: u32 = items
        .db
        .query_row("PRAGMA freelist_count", [], |r| r.get(0))
        .unwrap();
    assert_eq!(unused, 0);
    assert_eq!(
        Items::new(Some(path.clone())).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    drop(items);
    let clean = fs::read(&database).unwrap();
    let zeros = vec![0; size as usize];
    {
        let mut f = fs::OpenOptions::new().write(true).open(&database).unwrap();
        f.seek(SeekFrom::End(-i64::from(size))).unwrap();
        f.write_all(&zeros).unwrap();
    }
    assert!(Items::new(Some(path.clone())).is_err());
    for damaged in [
        [clean.as_slice(), zeros.as_slice()].concat(),
        [clean.as_slice(), &[0]].concat(),
        vec![0; clean.len()],
        Vec::new(),
    ] {
        fs::write(&database, &damaged).unwrap();
        assert!(Items::new(Some(path.clone())).is_err());
        assert_eq!(fs::read(&database).unwrap(), damaged);
    }
    for damage in [
        "DROP TABLE item_mail",
        "DROP INDEX item_mail_session",
        "DROP INDEX item_mail_wake",
        "DROP TABLE bot_memory_change",
        "DROP TABLE question_history",
        "DROP INDEX question_history_at",
        "DROP TABLE item_move",
        "PRAGMA user_version=6",
        "PRAGMA application_id=0",
    ] {
        fs::write(&database, &clean).unwrap();
        Connection::open(&database)
            .unwrap()
            .execute_batch(damage)
            .unwrap();
        assert!(Items::new(Some(path.clone())).is_err());
    }
    // A v3 file of the unreleased review build (copies of MEMORY.md in `bot_memory`) is refused by name.
    fs::write(&database, &clean).unwrap();
    Connection::open(&database)
        .unwrap()
        .execute_batch(
            "CREATE TABLE bot_memory (bot TEXT PRIMARY KEY NOT NULL CHECK(length(trim(bot)) > 0), text TEXT NOT NULL) STRICT",
        )
        .unwrap();
    let refused = Items::new(Some(path.clone())).err().unwrap().to_string();
    assert!(refused.contains("unreleased test build"), "{refused}");
    fs::remove_file(&database).unwrap();
    assert!(Items::new(Some(path.clone())).is_err());
    assert!(!database.exists());
    fs::write(&database, clean).unwrap();
    assert!(
        Items::new(Some(path.clone()))
            .unwrap()
            .get("post-import")
            .is_some()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "[]");
    fs::set_permissions(path, mode).unwrap();
}

#[test]
fn batch_receipts_and_chat_intents_survive_reload_and_removal_keeps_the_high_water() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("items.json");
    let mut s = Items::new(Some(path.clone())).unwrap();
    s.add(item("i", "b", 1)).unwrap();
    s.add(item("j", "b", 2)).unwrap();
    let changes = vec![changed(&s, "j"), changed(&s, "i")];
    let mails = vec![mail("batch")];
    s.commit_owner_scoped(
        changes,
        Some("key"),
        Some("question_changed"),
        &mails,
        &["gone", "j", "i", "i"],
        &[],
    )
    .unwrap();
    s.commit_owner_scoped(vec![], Some("skip"), None, &[], &["gone"], &[])
        .unwrap();
    drop(s);
    // Upgrade a valid v1 database with live receipts and unacknowledged mail.
    Connection::open(path.with_extension("sqlite3"))
        .unwrap()
        .execute_batch(
            "DROP TABLE item_move; DROP INDEX item_mail_wake; DROP INDEX item_mail_session; DROP TABLE bot_memory_change;
             DROP TABLE question_history; DROP TABLE question_owner;
             PRAGMA user_version=1;",
        )
        .unwrap();
    let mut s = Items::new(Some(path.clone())).unwrap();
    assert_eq!(
        s.receipt("key").unwrap(),
        Some(Some("question_changed".into()))
    );
    assert_eq!(s.receipt("skip").unwrap(), Some(None));
    assert_eq!(s.receipt("absent").unwrap(), None);
    // The upgrade adds the bots' memory history (v3).
    let kept = crate::agentctl::journal::items::MemoryChange {
        added: vec!["- kept".into()],
        ..crate::agentctl::journal::items::MemoryChange::by(Default::default())
    };
    s.memory_append("b", &kept, 0.0).unwrap();
    assert_eq!(s.memory_history("b", 1.0).unwrap().len(), 1);
    assert_eq!(
        s.batch_result("key").unwrap().unwrap(),
        json!({
            "ids":["gone","j","i","i"],"changed":[{"id":"j","version":1},{"id":"i","version":1}],"refused":"question_changed"
        })
    );
    assert_eq!(s.pending_mail().unwrap(), mails);
    assert_eq!(s.next_mail_session().unwrap().as_deref(), Some("/b"));
    assert!(!s.mail_wakes_session("/b").unwrap());
    assert_eq!(s.first_mail("/b").unwrap().as_ref(), Some(&mails[0].1));
    assert_eq!(s.get("i").unwrap().events[0].id, 2);
    s.ack_mail("batch").unwrap();
    let update = changed(&s, "i");
    s.commit_owner_scoped(vec![update], None, None, &[mail("next")], &["i"], &[])
        .unwrap();
    s.remove_bot("b").unwrap();
    assert!(s.pending_mail().unwrap().is_empty());
    drop(s);
    let mut s = Items::new(Some(path)).unwrap();
    assert_eq!(s.receipt("skip").unwrap(), Some(None));
    let mut next = item("next", "b", 1);
    next.event("now", "bot", "made", None);
    assert_eq!(s.add(next).unwrap().events[0].id, 4);
}

#[test]
fn vfs_disk_full_at_commit_does_not_publish_the_batch_or_consume_ids() {
    // The memdb VFS has a byte quota in xWrite. With spill off, the first database write is
    // COMMIT, after every row, receipt and mail INSERT succeeded. No host filesystem is filled.
    let connect = || {
        Connection::open_with_flags_and_vfs("/items-quota", OpenFlags::default(), "memdb").unwrap()
    };
    let reader = connect();
    let mut db = connect();
    db.execute_batch("PRAGMA journal_mode=MEMORY; PRAGMA foreign_keys=ON; PRAGMA cache_spill=OFF")
        .unwrap();
    initialize(&mut db, None).unwrap();
    let mut items = load(db, None).unwrap();
    let first = items.add(item("a", "b", 1)).unwrap();
    let second = items.add(item("b", "b", 2)).unwrap();
    let mut limit = 0;
    items
        .db
        .file_control(DEFAULT_NAME, FileControl::SizeLimit(&mut limit))
        .unwrap();
    assert!(limit > 0);
    let mut large = mail("large");
    large.1.text = "x".repeat(512 * 1024);
    let changes = |items: &Items| {
        let mut a = changed(items, "a");
        a.links.push(ItemLink {
            kind: "session".into(),
            target: "worker".into(),
            ..Default::default()
        });
        vec![a, changed(items, "b")]
    };
    let base = items.feed_revision();
    let error = items
        .commit_owner_scoped(
            changes(&items),
            Some("retry"),
            None,
            &[large],
            &["a", "b"],
            &[],
        )
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    assert!(error.to_string().starts_with("commit item batch:"));
    assert_eq!(items.feed_revision(), base);
    assert_eq!(items.items_linked("b", &["worker"])["links"], json!([]));
    assert_eq!(items.latest_event("b"), 0);
    assert_eq!(
        items.feed_rows(Some(base)),
        json!({"set":[],"remove":[],"counts":{}})
    );
    assert_eq!(items.get("a"), Some(&first));
    assert_eq!(items.get("b"), Some(&second));
    assert_eq!(items.receipt("retry").unwrap(), None);
    assert!(items.pending_mail().unwrap().is_empty());
    // Start from the VFS image through a separate connection and pager cache.
    drop(items);
    reader
        .execute_batch("PRAGMA journal_mode=MEMORY; PRAGMA foreign_keys=ON")
        .unwrap();
    let mut items = load(reader, None).unwrap();
    assert_eq!(items.get("a"), Some(&first));
    assert_eq!(items.get("b"), Some(&second));
    assert_eq!(items.receipt("retry").unwrap(), None);
    assert!(items.pending_mail().unwrap().is_empty());
    limit = 2 * 1024 * 1024;
    items
        .db
        .file_control(DEFAULT_NAME, FileControl::SizeLimit(&mut limit))
        .unwrap();
    items
        .commit_owner_scoped(
            changes(&items),
            Some("retry"),
            None,
            &[mail("ok")],
            &["a", "b"],
            &[],
        )
        .unwrap();
    assert_eq!(items.get("b").unwrap().events[0].id, 2);
    assert_eq!(items.latest_event("b"), 2);
    assert_eq!(
        items.items_linked("b", &["worker"])["links"],
        json!([{"session":"worker","number":1,"title":"changed"}])
    );
    assert_eq!(items.pending_mail().unwrap(), [mail("ok")]);
}

#[test]
fn one_session_cannot_take_another_item_by_link_or_assignment() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("items.json");
    let mut store = Items::new(Some(path.clone())).unwrap();
    let work = |session: &str| -> ItemWork {
        serde_json::from_value(json!({
            "generation": 1, "requestedBy": "/b", "effectKey": "open",
            "acceptedTab": "worker-tab", "session": session
        }))
        .unwrap()
    };
    let mut held = item("held", "b", 1);
    held.status = "working".into();
    held.work = Some(work("worker"));
    store.add(held).unwrap();
    let mut old = item("old", "b", 2);
    old.status = "done".into();
    old.closed = Some(0.0);
    for target in ["worker", "review"] {
        old.links.push(ItemLink {
            kind: "session".into(),
            target: target.into(),
            ..Default::default()
        });
        old.event("today", "bot", "linked", Some(target));
    }
    store.add(old).unwrap();
    store.add(item("new", "c", 1)).unwrap();
    drop(store);
    let mut store = Items::new(Some(path)).unwrap();
    for name in ["review", "worker", "worker-tab"] {
        let mut binding = work(name);
        binding.accepted_tab = None;
        let refusal = store.commit_work("new", binding).unwrap_err();
        assert!(refusal.contains("open a new session"), "{refusal}");
        assert!(store.committed_get("new").unwrap().work.is_none());
    }
    assert_eq!(
        store.items_linked("b", &["worker", "review"])["links"],
        json!([{"session":"review","number":2,"title":"old","doneId":"old"}])
    );
    let old = store.committed_get("old").unwrap();
    assert_eq!(old.links.len(), 2);
    assert_eq!(store.get("old").unwrap().events.len(), 2);
    assert_eq!(store.get("held").unwrap().work, Some(work("worker")));
    let mut remote = work("worker");
    remote.device = Some("another".into());
    store.commit_work("new", remote.clone()).unwrap();
    assert_eq!(
        store.session_owner(Some("another"), "worker").unwrap().id,
        "new"
    );
    assert!(!store.session_shared(Some("another"), "worker"));
    assert!(store.session_shared(None, "worker"));
    assert_eq!(store.session_owner(None, "worker").unwrap().id, "held");
    assert!(store.check_session("held", None, "worker").is_ok());
    assert!(store.check_session("old", None, "worker").is_err());
    assert!(
        store
            .check_session("new", Some("another"), "worker")
            .is_ok()
    );
    assert!(store.check_session("new", None, "worker").is_err());
    let mut reserved = remote.clone();
    reserved.accepted_tab = None;
    reserved.session = None;
    reserved.effect_key = "next".into();
    store.commit_work("new", reserved).unwrap();
    assert!(store.session_owner(Some("another"), "worker").is_none());
    assert!(store.undo_work("new", "next", Some(remote)).unwrap());
    assert_eq!(
        store.session_owner(Some("another"), "worker").unwrap().id,
        "new"
    );
    let mut released = work("worker");
    released.released = true;
    store.commit_work("held", released).unwrap();
}

#[test]
fn changing_a_shared_session_owner_refreshes_both_boards() {
    let mut store = Items::new(None).unwrap();
    for bot in ["a", "b"] {
        let mut row = item(bot, bot, 1);
        row.links.push(ItemLink {
            kind: "session".into(),
            target: "C:/work/worker.jsonl".into(),
            ..Default::default()
        });
        store.add(row).unwrap();
    }
    assert_eq!(
        store
            .session_owner(None, "C:/work/worker.jsonl")
            .unwrap()
            .id,
        "b"
    );
    let base = store.feed_revision();
    store
        .change("a", |row| row.status = "working".into())
        .unwrap();
    let delta = store.feed_rows(Some(base));
    assert_eq!(delta["set"][0]["id"], "a");
    assert_eq!(delta["set"][1]["id"], "b");
    assert!(
        store
            .check_session("a", None, "C:/work/worker.jsonl")
            .is_ok()
    );
    assert!(
        store
            .check_session("b", None, r"c:\work\worker.jsonl")
            .is_err()
    );
}

#[test]
fn a_remote_session_link_survives_local_promotion_of_the_same_name() {
    let dir = tempdir().unwrap();
    let mut store = Items::new(Some(dir.path().join("items.json"))).unwrap();
    for (id, device) in [("local", None), ("remote", Some("peer".to_owned()))] {
        let mut row = item(id, "b", 0);
        row.links.push(ItemLink {
            kind: "session".into(),
            target: "same".into(),
            device,
            ..Default::default()
        });
        store.add(row).unwrap();
    }
    assert!(!store.session_shared(None, "same"));
    assert!(store.check_session("local", Some("peer"), "same").is_err());
    assert!(store.promote_local_session("same", "renamed").unwrap());
    assert!(store.session_owner(None, "same").is_none());
    assert_eq!(store.session_owner(None, "renamed").unwrap().id, "local");
    assert_eq!(
        store.session_owner(Some("peer"), "same").unwrap().id,
        "remote"
    );
    assert_eq!(
        store.committed_get("remote").unwrap().links[0].target,
        "same"
    );
}

#[test]
fn session_links_keep_history_but_only_one_item_owns_each_session() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("items.json");
    let mut store = Items::new(Some(path.clone())).unwrap();
    let link = |kind: &str, target: &str| ItemLink {
        kind: kind.into(),
        target: target.into(),
        ..Default::default()
    };
    let mut first = item("z", "b", 9);
    first.links = vec![
        link("session", "file"),
        link("url", "tab"),
        link("session", "file"),
    ];
    store.add(first).unwrap();
    let mut second = item("a", "b", 3);
    second.links = vec![link("session", "tab"), link("session", "file")];
    second.status = "done".into();
    second.closed = Some(0.0);
    second.event("day", "bot", "done", None);
    store.add(second).unwrap();
    let mut other = item("other", "c", 1);
    other.links = vec![link("session", "file")];
    other.event("day", "bot", "made", None);
    store.add(other).unwrap();

    let keys = ["tab", "file", "tab", "missing"];
    let expected = json!([
        {"session":"file","number":9,"title":"z"},
        {"session":"tab","number":3,"title":"a","doneId":"a"}
    ]);
    assert_eq!(store.items_linked("b", &keys)["links"], expected);
    assert_eq!(store.latest_event("b"), 1);
    drop(store);
    let mut store = Items::new(Some(path)).unwrap();
    assert_eq!(store.items_linked("b", &keys)["links"], expected);
    assert!(store.session_shared(None, "file"));
    assert_eq!(store.get("z").unwrap().links.len(), 3);
    assert_eq!(store.get("a").unwrap().links.len(), 2);
    assert_eq!(store.items_linked("c", &keys)["links"], json!([]));
    let day_seven = 7.0 * 86_400_000.0;
    assert_eq!(store.linking(keys, day_seven - 1.0), ["z", "a", "other"]);
    assert_eq!(store.linking(keys, day_seven), ["z", "other"]);
    assert_eq!(store.full_reads(), 0);
    assert_eq!(store.latest_event("b"), 1);
    store
        .change("z", |r| {
            r.links = vec![link("session", "tab")];
            r.title = "renamed".into();
            r.event("day", "bot", "edited", None);
        })
        .unwrap();
    assert_eq!(store.latest_event("b"), 3);
    assert_eq!(
        store.items_linked("b", &["tab"])["links"],
        json!([
            {"session":"tab","number":9,"title":"renamed"}
        ])
    );
    assert_eq!(store.items_linked("b", &["file"])["links"], json!([]));
    assert_eq!(store.items_linked("b", &[])["links"], json!([]));
    store.remove_bot("b").unwrap();
    assert_eq!(store.items_linked("b", &keys)["links"], json!([]));
    assert_eq!(store.latest_event("b"), 0);
    assert_eq!(
        store.items_linked("c", &keys)["links"],
        json!([
            {"session":"file","number":1,"title":"other"}
        ])
    );
}

#[test]
fn closed_keysets_keep_day_eight_ties_unread_and_reopens() {
    let mut store = Items::new(None).unwrap();
    let now = 8.0 * 86_400_000.0;
    for n in 1..=101 {
        let mut row = item(&format!("i{n}"), "b", n);
        row.status = "done".into();
        row.closed = Some(0.0);
        row.updated_at = "1970-01-01".into();
        row.event(
            "1970-01-01",
            if n == 51 { "bot" } else { "owner" },
            "commented",
            None,
        );
        store.add(row).unwrap();
    }
    assert!(store.v1(now).is_empty());
    let seed = store.feed_rows(None);
    assert_eq!(seed["open"], json!([]));
    assert_eq!(seed["counts"]["b"]["closedTotal"], 101);
    let page = store.items_page("b", None, None, now);
    assert_eq!(page["closed"].as_array().unwrap().len(), 50);
    assert_eq!(page["closed"][0]["number"], 101);
    assert_eq!(page["doneTotal"], 101);
    let exactly_fifty = store.items_page("b", Some((0.0, 51)), None, now);
    assert_eq!(exactly_fifty["closed"].as_array().unwrap().len(), 50);
    assert!(exactly_fifty["next"].is_null());
    assert_eq!(page["next"], json!({"at":0,"number":52}));
    let second = store.items_page("b", Some((0.0, 52)), None, now);
    assert_eq!(second["closed"][0]["number"], 51);
    assert_eq!(second["next"], json!({"at":0,"number":2}));
    let third = store.items_page("b", Some((0.0, 2)), None, now);
    assert_eq!(third["closed"].as_array().unwrap().len(), 1);
    assert_eq!(third["closed"][0]["number"], 1);
    assert!(third["next"].is_null());
    let unread = store.items_page("b", None, Some(0), now);
    assert_eq!(unread["closedTotal"], 101);
    assert_eq!(unread["unreadTotal"], 1);
    assert_eq!(unread["closed"][0]["number"], 51);
    let base = store.feed_revision();
    store
        .change("i51", |item| {
            item.status = "working".into();
            item.closed = None;
        })
        .unwrap();
    let delta = store.feed_rows(Some(base));
    assert_eq!(delta["set"][0]["id"], "i51");
    assert_eq!(delta["counts"]["b"]["openCount"], 1);
    assert_eq!(delta["counts"]["b"]["closedTotal"], 100);
    assert_ne!(
        delta["counts"]["b"]["archiveRevision"],
        seed["counts"]["b"]["archiveRevision"]
    );
    assert_eq!(store.items_page("b", None, Some(0), now)["unreadTotal"], 0);
    assert_eq!(store.items_page("b", None, None, now)["doneTotal"], 100);
    store
        .change("i52", |item| item.status = "canceled".into())
        .unwrap();
    let page = store.items_page("b", None, None, now);
    assert_eq!(page["doneTotal"], 99);
    assert_eq!(page["closedTotal"], 100);
    let base = store.feed_revision();
    store.remove_bot("b").unwrap();
    let removed = store.feed_rows(Some(base));
    assert!(
        removed["remove"]
            .as_array()
            .unwrap()
            .contains(&json!("i51"))
    );
    assert_eq!(removed["counts"]["b"]["closedTotal"], 0);
}

#[test]
fn detail_uses_positions_not_global_id_order_and_fetches_only_referenced_asks() {
    let mut db = Connection::open_in_memory().unwrap();
    let mut events = vec![
        json!({"at":"1970-01-02", "actor":"bot", "kind":"asked","id":99,"text":"scope?"}),
        json!({"at":"day", "actor":"owner","kind":"edited"}),
    ];
    for n in 1..=49 {
        events.push(json!({"id":n, "at":"day", "actor":"owner","kind":"commented"}));
    }
    events.push(
        json!({"id":50,"at":"day","actor":"owner","kind":"answered","question":99,"request":"yes"}),
    );
    let original = json!([{"id":"i","bot":"b","number":8,"session":"chat","title":"title","status":"working",
        "description":"detail only", "links":[{"kind":"session","ref":"/chat"},{"kind":"url","ref":"private-url"}],
        "events":events}]).to_string();
    initialize(&mut db, Some(&original)).unwrap();
    let store = load(db, None).unwrap();
    let seed = store.feed_rows(None);
    let row = &seed["open"][0];
    assert_eq!(row["sessionLinks"], json!(["/chat"]));
    for key in ["events", "links", "description", "doneMeans", "closeNote"] {
        assert!(row.get(key).is_none());
    }
    assert_eq!(row["othersLast"], 0);
    assert_eq!(row["lastEvent"], 50);
    let detail = store.item_detail("b", &json!(8), None, None).unwrap();
    assert_eq!(detail["item"]["description"], "detail only");
    assert!(detail["item"].get("events").is_none());
    assert_eq!(detail["events"].as_array().unwrap().len(), 50);
    assert_eq!(detail["events"][0]["id"], 1);
    assert_eq!(detail["beforeEvent"], 1);
    assert!(detail["afterEvent"].is_null());
    assert_eq!(
        detail["asks"],
        json!([{"at":"1970-01-02","actor":"bot","kind":"asked","id":99,"text":"scope?"}])
    );
    let prior = store.item_detail("b", &json!("i"), Some(1), None).unwrap();
    assert_eq!(prior["events"].as_array().unwrap().len(), 2);
    assert_eq!(prior["events"][0]["id"], 99);
    assert_eq!(prior["events"][1]["id"], 100);
    assert_eq!(prior["afterEvent"], 100);
    assert!(prior["beforeEvent"].is_null());
    let replay = store
        .item_detail("b", &json!("i"), None, Some(100))
        .unwrap();
    assert_eq!(replay, detail);
    assert_eq!(
        store
            .item_detail("other", &json!("i"), None, None)
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        store
            .item_detail("b", &json!("i"), Some(888), None)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
}

#[test]
fn receipt_proves_the_requested_item_and_question_even_after_tail_rollover() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("items.json");
    let mut s = Items::new(Some(path.clone())).unwrap();
    let mut first = item("a", "b", 1);
    first.event("day", "bot", "asked", Some("first?"));
    first
        .event("day", "owner", "commented", Some("original"))
        .request = Some("legacy".into());
    let answer = first.event("day", "owner", "answered", Some("yes"));
    answer.request = Some("answered".into());
    answer.question = Some(1);
    for _ in 0..51 {
        first.event("day", "owner", "edited", None);
    }
    s.add(first).unwrap();
    s.add(item("c", "b", 2)).unwrap();
    let change = changed(&s, "a");
    s.commit_owner_scoped(vec![change], Some("batch"), None, &[], &["a"], &[])
        .unwrap();
    s.commit_owner_scoped(
        vec![],
        Some("reject"),
        Some("question_changed"),
        &[],
        &["a", "c"],
        &[("c", Some(7))],
    )
    .unwrap();
    drop(s);
    let s = Items::new(Some(path)).unwrap();
    let outcome = |id, q, key| s.item_receipt("b", &json!(id), key, q).unwrap()["outcome"].clone();
    assert_eq!(outcome("a", None, "legacy"), "commented");
    assert_eq!(outcome("c", None, "legacy"), "unknown");
    assert_eq!(outcome("a", Some(1), "answered"), "answered");
    assert_eq!(outcome("a", Some(7), "answered"), "unknown");
    assert_eq!(outcome("a", Some(7), "reject"), "unknown");
    assert_eq!(outcome("c", Some(7), "reject"), "question_changed");
    assert_eq!(outcome("a", None, "batch"), "changed");
    assert_eq!(outcome("a", Some(1), "batch"), "unknown");
    assert_eq!(outcome("c", Some(9), "reject"), "unknown");
    assert_eq!(outcome("c", None, "missing"), "unknown");
    assert!(
        s.batch_result("reject")
            .unwrap()
            .unwrap()
            .get("refusedItems")
            .is_none()
    );
}

#[test]
fn open_feed_merges_boards_in_insertion_order_even_after_reopening() {
    let mut store = Items::new(None).unwrap();
    store.add(item("z", "b", 1)).unwrap();
    store.add(item("a", "other", 1)).unwrap();
    store.add(item("y", "b", 2)).unwrap();
    let open = |items: &Items| {
        items.feed_rows(None)["open"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>()
    };
    store.change("z", |row| row.status = "done".into()).unwrap();
    assert_eq!(open(&store), ["a", "y"]);
    store
        .change("z", |row| row.status = "working".into())
        .unwrap();
    assert_eq!(open(&store), ["z", "a", "y"]);
}

#[test]
fn summary_and_delta_preserve_question_time_tail_and_insertion_order() {
    let mut store = Items::new(None).unwrap();
    let mut row = item("z", "b", 1);
    row.status = "needs_you".into();
    row.question = Some(ItemQuestion {
        text: "pick one".into(),
        options: vec!["one".into(), "two".into()],
        ..Default::default()
    });
    row.event("1970-01-02", "bot", "asked", Some("pick one"));
    store.add(row).unwrap();
    store.add(item("a", "b", 2)).unwrap();
    let seed = store.feed_rows(None);
    assert_eq!(seed["open"][0]["id"], "z");
    assert_eq!(seed["open"][1]["id"], "a");
    assert_eq!(seed["open"][0]["askedAt"], 86_400_000);
    assert_eq!(
        seed["open"][0]["question"]["options"],
        json!(["one", "two"])
    );
    let base = store.feed_revision();
    store
        .change("z", |r| {
            for _ in 0..50 {
                r.event("day", "owner", "commented", None);
            }
        })
        .unwrap();
    let delta = store.feed_rows(Some(base));
    assert_eq!(delta["set"].as_array().unwrap().len(), 1);
    assert_eq!(delta["counts"], json!({}));
    assert_eq!(delta["set"][0]["lastEvent"], 51);
    assert_eq!(delta["set"][0]["othersLast"], 0);
    assert!(delta["set"][0]["askedAt"].is_null());
    assert_eq!(delta["set"][0]["question"]["id"], 1);
    assert!(store.feed_rows(Some(u64::MAX)).get("open").is_some());
    for n in 3..=520 {
        store.add(item(&n.to_string(), "b", n)).unwrap();
    }
    let reseed = store.feed_rows(Some(base));
    assert_eq!(reseed["open"].as_array().unwrap().len(), 520);
    assert!(reseed.get("set").is_none());
}

/// A paired computer up to 0.18.56 that keeps a group reads its members' questions with these strict shapes and drops
/// the ones it cannot read, so the leader never gets them (`Ask::of_row` in `service/work/room_reviews.rs`).
#[test]
fn a_question_with_pictures_still_reads_on_an_older_paired_computer() {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[expect(dead_code, reason = "only what it accepts counts")]
    struct OldDecision {
        question: String,
        options: Vec<String>,
        recommended: Option<u32>,
        multi: Option<bool>,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[expect(dead_code, reason = "only what it accepts counts")]
    struct OldQuestion {
        text: String,
        options: Vec<String>,
        recommended: Option<u32>,
        id: u64,
        decisions: Vec<OldDecision>,
    }
    let image = |name: &str| crate::agentctl::journal::items::ItemImage {
        name: name.into(),
        url: "momo-image:0".into(),
    };
    let decision = |images| crate::agentctl::journal::items::ItemDecision {
        question: "Which?".into(),
        images,
        ..Default::default()
    };
    let mut store = Items::new(None).unwrap();
    let mut row = item("z", "b", 1);
    row.status = "needs_you".into();
    row.question = Some(ItemQuestion {
        text: "Two things".into(),
        images: vec![image("a.png")],
        decisions: vec![decision(vec![]), decision(vec![image("b.png")])],
        ..Default::default()
    });
    row.event("1970-01-02", "bot", "asked", Some("Two things"));
    store.add(row).unwrap();
    let sent = &store.feed_rows(None)["open"][0];
    let read = serde_json::from_value::<OldQuestion>(sent["question"].clone());
    assert_eq!(read.map(|question| question.id).unwrap(), 1);
    assert_eq!(
        sent["questionImages"],
        json!([[image("a.png")], [], [image("b.png")]])
    );
    // The item itself keeps them where they were asked.
    let kept = store.get("z").unwrap().question.as_ref().unwrap();
    assert_eq!((kept.images.len(), kept.decisions[1].images.len()), (1, 1));
}

#[test]
fn a_legacy_archive_wake_changes_order_and_revision_in_both_clock_directions() {
    let mut db = Connection::open_in_memory().unwrap();
    let mut waking = item("waking", "b", 1);
    waking.status = "done".into();
    waking.updated_at = "1970-01-01".into();
    waking.snoozed_until = Some("1970-01-03".into());
    let mut other = item("other", "b", 2);
    other.status = "done".into();
    other.updated_at = "1970-01-02".into();
    initialize(&mut db, Some(&json!([waking, other]).to_string())).unwrap();
    let mut store = load(db, None).unwrap();
    let wake = 2.0 * 86_400_000.0;
    assert!(!store.refresh_archive_clock(wake - 1.0));
    assert_eq!(
        store.items_page("b", None, None, wake - 1.0)["closed"][0]["id"],
        "other"
    );
    let base = store.feed_revision();
    assert!(store.refresh_archive_clock(wake));
    let delta = store.feed_rows(Some(base));
    assert_eq!(delta["counts"]["b"]["closedTotal"], 2);
    assert_eq!(
        delta["counts"]["b"]["archiveRevision"],
        store.feed_revision()
    );
    assert_eq!(delta["set"], json!([]));
    assert_eq!(delta["remove"], json!([]));
    assert_eq!(
        store.items_page("b", None, None, wake)["closed"][0]["id"],
        "waking"
    );
    assert!(!store.refresh_archive_clock(wake + 1.0));
    assert!(store.refresh_archive_clock(wake - 1.0));
    assert_eq!(
        store.items_page("b", None, None, wake - 1.0)["closed"][0]["id"],
        "other"
    );
    store
        .change("waking", |row| row.status = "working".into())
        .unwrap();
    assert!(!store.refresh_archive_clock(wake));
}

#[test]
fn a_bots_memory_history_keeps_ninety_days_masks_secrets_and_goes_with_the_bot() {
    use crate::agentctl::journal::items::{MemoryAuthor, MemoryChange};
    let mut items = Items::new(None).unwrap();
    let change = |line: &str| MemoryChange {
        added: vec![line.to_owned()],
        ..MemoryChange::by(MemoryAuthor {
            kind: "chat".into(),
            ..MemoryAuthor::default()
        })
    };
    let day = 24.0 * 60.0 * 60_000.0;
    items.memory_append("b", &change("- old"), 0.0).unwrap();
    // Read 91 days on with no change between: the old row is gone from disk as it is read.
    assert!(items.memory_history("b", 91.0 * day).unwrap().is_empty());
    items
        .memory_append("b", &change("- password=hunter2"), 92.0 * day)
        .unwrap();
    let mut anchored = change("- fine");
    anchored.removed = vec!["- gone".into()];
    anchored.anchors = vec!["- db \"password\": \"s3cr3t\"".into()];
    items.memory_append("b", &anchored, 93.0 * day).unwrap();
    let rows = items.memory_history("b", 93.0 * day).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].change.added, ["- password=[redacted]"]);
    assert!(!rows[1].change.undoable);
    assert!(
        !rows[0].change.anchors[0].contains("s3cr3t"),
        "{:?}",
        rows[0]
    );
    assert!(
        !rows[0].change.undoable,
        "a masked anchor alone makes the row not undoable"
    );
    // A key pasted on many lines and a URL whose password has a `!`: no line of either is readable.
    let mut key = change("- deploy key:");
    key.added.extend(
        [
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW",
            "QyNTUxOQAAACBr5Ik3kQ5kq6kq1ZfaKeYxYJ2pNqv0n9aZgS0dE4ma6wAAAJAvb2x0L29s",
            "-----END OPENSSH PRIVATE KEY-----",
            "- staging https://deploy:pa!ss#word@staging.example.com/app",
        ]
        .map(str::to_owned),
    );
    // A change inside a key lists body lines alone.
    key.removed =
        vec!["QyNTUxOQAAACBr5Ik3kQ5kq6kq1ZfaKeYxYJ2pNqv0n9aZgS0dE4ma6wAAAJAvb2x0L29s".into()];
    items.memory_append("b", &key, 94.0 * day).unwrap();
    let row = &items.memory_history("b", 94.0 * day).unwrap()[0].change;
    let said = serde_json::to_string(row).unwrap();
    for secret in ["b3BlbnNz", "QyNTUxOQ", "pa!ss", "word@"] {
        assert!(!said.contains(secret), "{secret} in {said}");
    }
    assert_eq!(row.added[0], "- deploy key:");
    assert!(!row.undoable);
    items.remove_bot("b").unwrap();
    assert!(items.memory_history("b", 93.0 * day).unwrap().is_empty());
}

#[test]
fn an_item_saved_before_predecessors_loads_without_one_and_a_predecessor_survives_a_reload() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("items.json");
    fs::write(
        &path,
        json!([
            {"lastIssued":{"b":1}},
            {"id":"old", "bot":"b", "number":1, "session":"/b", "title":"old", "status":"planned", "events":[]}
        ])
        .to_string(),
    )
    .unwrap();
    let mut items = Items::new(Some(path.clone())).unwrap();
    assert_eq!(items.get("old").unwrap().after, None);
    let mut later = item("later", "b", 2);
    later.after = Some("old".into());
    items.add(later).unwrap();
    drop(items);
    let items = Items::new(Some(path)).unwrap();
    assert_eq!(items.get("later").unwrap().after.as_deref(), Some("old"));
    assert_eq!(items.get("old").unwrap().after, None);
    let rows = items.feed_rows(None).to_string();
    assert!(rows.contains(r#""after":"old","afterNumber":1"#), "{rows}");
}

/// `item` waiting on `text`, asked by an event of its own.
fn ask_owner(items: &mut Items, id: &str, text: &str) -> u64 {
    let asked = items
        .change(id, |row| {
            row.event("2026-12-01T09:00:00.000Z", "bot", "asked", Some(text));
        })
        .unwrap()
        .unwrap();
    let question = asked.events.last().unwrap().id;
    items
        .change(id, |row| {
            row.question = Some(ItemQuestion {
                id: question,
                text: text.into(),
                options: vec!["Yes".into(), "No".into()],
                ..Default::default()
            });
        })
        .unwrap();
    question
}

fn history(items: &mut Items) -> Vec<QuestionEntry> {
    items.question_history(None, |_| false, |_| true).unwrap().0
}

fn session_entry(source: &str, n: i64) -> QuestionEntry {
    QuestionEntry {
        key: format!("{source}:{n}"),
        source: source.into(),
        session: Some("/s/a.jsonl".into()),
        title: "Work".into(),
        outcome: "answered".into(),
        answer: Some(n.to_string()),
        at: n,
        ..Default::default()
    }
}

#[test]
fn every_way_a_bots_question_ends_is_kept_with_the_change_that_ended_it() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("items.json");
    let mut items = Items::new(Some(file.clone())).unwrap();
    for (number, id) in ["answered", "decided", "withdrawn", "replaced", "canceled"]
        .into_iter()
        .enumerate()
    {
        items.add(item(id, "b", number as u32 + 1)).unwrap();
        ask_owner(&mut items, id, "Ship it?");
    }
    // Still waiting: nothing has ended.
    assert!(history(&mut items).is_empty());
    let end = |items: &mut Items, id: &str, at: &str, kind: &str, text: Option<&str>| {
        items
            .change(id, |row| {
                let asked = row.question.take().unwrap().id;
                row.event(at, "owner", kind, text).question = Some(asked);
            })
            .unwrap();
    };
    // The write that ends a question and its history row are one: refused together, kept together.
    items.set_fail_writes(true).unwrap();
    assert!(
        items
            .change("answered", |row| {
                row.question = None;
                row.event("2026-12-01T09:01:00.000Z", "owner", "answered", Some("Yes"));
            })
            .is_err()
    );
    items.set_fail_writes(false).unwrap();
    assert!(history(&mut items).is_empty());
    assert!(items.get("answered").unwrap().question.is_some());

    end(
        &mut items,
        "answered",
        "2026-12-01T09:01:00.000Z",
        "answered",
        Some("Yes"),
    );
    end(
        &mut items,
        "decided",
        "2026-12-01T09:02:00.000Z",
        "self_decided",
        Some("No: too late"),
    );
    end(
        &mut items,
        "withdrawn",
        "2026-12-01T09:03:00.000Z",
        "withdrawn",
        None,
    );
    items
        .change("replaced", |row| {
            row.question.as_mut().unwrap().id += 100;
            row.event("2026-12-01T09:04:00.000Z", "bot", "asked", Some("Other?"));
        })
        .unwrap();
    items
        .change("canceled", |row| {
            row.question = None;
            row.event("2026-12-01T09:05:00.000Z", "owner", "status", None)
                .note = Some("Not needed".into());
        })
        .unwrap();
    // An edit that leaves the question waiting ends nothing.
    items
        .change("replaced", |row| row.title = "Renamed".into())
        .unwrap();
    drop(items);

    let mut items = Items::new(Some(file)).unwrap();
    let rows = history(&mut items);
    let seen: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row.item.as_deref().unwrap(),
                row.outcome.as_str(),
                row.answer.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("canceled", "canceled", Some("Not needed")),
            ("replaced", "withdrawn", None),
            ("withdrawn", "withdrawn", None),
            ("decided", "self_decided", Some("No: too late")),
            ("answered", "answered", Some("Yes")),
        ]
    );
    let row = &rows[4];
    assert_eq!((row.source.as_str(), row.number), ("item", Some(1)));
    assert_eq!(row.question.text, "Ship it?");
    assert_eq!(row.question.options, ["Yes", "No"]);
    assert_eq!(row.at - row.asked_at.unwrap(), 60_000);
    // A deleted bot takes its questions with it.
    items.remove_bot("b").unwrap();
    assert!(history(&mut items).is_empty());
}

#[test]
fn a_question_for_a_secret_is_known_however_its_words_are_joined() {
    use crate::agentctl::journal::items::names_secret;
    for name in [
        "verification code",
        "private key",
        "access key",
        "api key",
        "auth code",
        "security code",
        "recovery code",
        "인증 번호",
        "인증 코드",
        "보안 코드",
        "비밀 번호",
        "비밀 키",
        "개인 키",
        "액세스 키",
    ] {
        for gap in ["_", "-", " ", "", "  ", "\u{a0}"] {
            let name = name.replace(' ', gap);
            for text in [
                name.clone(),
                name.to_uppercase(),
                format!("Paste the {name}, please"),
                format!("NEW_{name}_2를 입력해 주세요"),
            ] {
                assert!(names_secret(&text), "{text}");
            }
        }
    }
    for text in [
        "otp",
        "OTP_CODE",
        "user_pin",
        "passcode",
        "privateKey",
        "비번은?",
    ] {
        assert!(names_secret(text), "{text}");
    }
    for text in [
        "Did it pass code review?",
        "Which key opens the menu?",
        "Is the footprint of shipping fine?",
        "어떤 코드를 먼저 볼까요?",
    ] {
        assert!(!names_secret(text), "{text}");
    }
}

#[test]
fn what_the_owner_typed_at_a_bots_question_for_a_secret_is_not_kept() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("items.json");
    let mut items = Items::new(Some(file)).unwrap();
    let decision =
        |question: &str, options: &[&str]| crate::agentctl::journal::items::ItemDecision {
            question: question.into(),
            options: options.iter().map(|label| (*label).into()).collect(),
            ..Default::default()
        };
    let mut number = 0;
    let mut kept = |id: &str, question: ItemQuestion, kind: &str, answer: &str| {
        number += 1;
        items.add(item(id, "b", number)).unwrap();
        ask_owner(&mut items, id, "");
        items
            .change(id, |row| {
                let asked = row.question.as_ref().unwrap().id;
                row.question = Some(ItemQuestion {
                    id: asked,
                    ..question
                });
            })
            .unwrap();
        items
            .change(id, |row| {
                let asked = row.question.take().unwrap().id;
                row.event("2026-12-01T09:01:00.000Z", "owner", kind, Some(answer))
                    .question = Some(asked);
            })
            .unwrap();
        let rows = history(&mut items);
        let row = rows.iter().find(|row| row.item.as_deref() == Some(id));
        row.unwrap().answer.clone()
    };
    let one = |text: &str, options: &[&str]| ItemQuestion {
        text: text.into(),
        options: options.iter().map(|label| (*label).into()).collect(),
        ..Default::default()
    };
    for (n, text) in [
        "What is the deploy password?",
        "Paste the private key",
        "GitHub 토큰을 알려 주세요",
        "인증번호가 뭐예요?",
        "OTP를 입력해 주세요",
        "verification_code?",
        "Value of private_key",
        "ACCESS_KEY for the bucket",
        "보안코드를 알려 주세요",
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("typed-{n}");
        assert_eq!(kept(&id, one(text, &[]), "answered", "blue horse"), None);
    }
    // A choice it offered is no secret; what was written beside it is, however the two were joined.
    let place = ["Keychain", "Keychain, shared"];
    for (n, (answer, left)) in [
        ("Keychain", Some("Keychain")),
        ("Keychain, shared, blue horse", Some("Keychain, shared")),
        ("Keychain — blue horse", Some("Keychain")),
        ("Keychains and a blue horse", None),
    ]
    .into_iter()
    .enumerate()
    {
        let asked = one("Where does the token go?", &place);
        let id = format!("picked-{n}");
        assert_eq!(kept(&id, asked, "answered", answer).as_deref(), left);
    }
    // Several at once are one text: a secret among them keeps all of it back.
    let several = ItemQuestion {
        decisions: vec![
            decision("Ship it?", &["Yes", "No"]),
            decision("Which API key?", &[]),
        ],
        ..Default::default()
    };
    let said = "Ship it? → Yes\nWhich API key? → blue horse";
    assert_eq!(kept("several", several, "answered", said), None);
    // The bot's own reason, and an answer to any other question, stay whole.
    let asked = one("Which password policy?", &[]);
    let reason = "The stricter one";
    assert_eq!(
        kept("reason", asked, "self_decided", reason).as_deref(),
        Some(reason)
    );
    let asked = one("Which option shipping today?", &[]);
    assert_eq!(
        kept("plain", asked, "answered", "blue horse").as_deref(),
        Some("blue horse")
    );
}

#[test]
fn question_history_pages_newest_first_and_prunes_approvals_apart() {
    let mut items = Items::new(None).unwrap();
    for n in 1..=(HISTORY_PAGE as i64 + 5) {
        items.record_question(session_entry("ask", n));
    }
    // Two that ended in the same millisecond are still one row each across the page break.
    items.record_question(QuestionEntry {
        key: "ask:twin".into(),
        ..session_entry("ask", 6)
    });
    let (first, next) = items.question_history(None, |_| false, |_| true).unwrap();
    assert_eq!(first.len(), HISTORY_PAGE);
    assert_eq!(first[0].at, HISTORY_PAGE as i64 + 5);
    let (rest, end) = items.question_history(next, |_| false, |_| true).unwrap();
    assert_eq!(end, None);
    let keys: std::collections::HashSet<_> = first
        .iter()
        .chain(&rest)
        .map(|row| row.key.clone())
        .collect();
    assert_eq!(keys.len(), HISTORY_PAGE + 6);
    // Hidden rows are stepped over and never leave a short page behind.
    let (odd, _) = items
        .question_history(None, |_| false, |row| row.at % 2 == 1)
        .unwrap();
    assert!(odd.iter().all(|row| row.at % 2 == 1));
    assert_eq!(odd.len(), 28);

    for n in 0..HISTORY_APPROVALS + 20 {
        items.record_question(session_entry("approval", 10_000 + n));
    }
    let count = |items: &Items, source: &str| -> i64 {
        items
            .db
            .query_row(
                "SELECT count(*) FROM question_history WHERE source=?1",
                [source],
                |row| row.get(0),
            )
            .unwrap()
    };
    assert_eq!(count(&items, "approval"), HISTORY_APPROVALS);
    assert_eq!(count(&items, "ask"), HISTORY_PAGE as i64 + 6);
    items
        .db
        .execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?1)
             INSERT INTO question_history(key,source,at,entry_json)
             SELECT 'fill:'||i,'ask',-i,json_object('key','fill:'||i,'source','ask','at',-i) FROM n",
            [HISTORY_ROWS],
        )
        .unwrap();
    items.record_question(session_entry("ask", 20_000));
    assert_eq!(count(&items, "ask"), HISTORY_ROWS);
    assert_eq!(history(&mut items)[0].at, 20_000);
}

#[test]
fn ended_questions_are_masked_follow_a_moved_chat_and_wait_for_a_full_disk() {
    let mut items = Items::new(None).unwrap();
    let mut entry = session_entry("ask", 1);
    entry.question.text = "Use password=hunter2?".into();
    entry.question.options = vec!["token=abcdef123456".into()];
    entry.answer = Some("password=hunter2".into());
    items.record_question(entry);
    let said = serde_json::to_string(&history(&mut items)[0]).unwrap();
    assert!(
        !said.contains("hunter2") && !said.contains("abcdef"),
        "{said}"
    );

    items.db.execute_batch("PRAGMA query_only=ON").unwrap();
    items.record_question(session_entry("ask", 2));
    assert_eq!(items.unsaved_questions.len(), 1);
    items.db.execute_batch("PRAGMA query_only=OFF").unwrap();
    items
        .move_questions("/s/a.jsonl", "/s/moved.jsonl")
        .unwrap();
    let rows = history(&mut items);
    assert!(items.unsaved_questions.is_empty());
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.session.as_deref() == Some("/s/moved.jsonl"))
    );

    // A deleted session's rows leave the disk as they are read.
    let (rows, _) = items
        .question_history(None, |row| row.at == 1, |_| true)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(history(&mut items).len(), 1);
}

#[test]
fn a_store_from_before_the_history_gains_it_once_and_keeps_its_owner_id() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("items.json");
    let mut items = Items::new(Some(file.clone())).unwrap();
    items.add(item("a", "b", 1)).unwrap();
    drop(items);
    Connection::open(file.with_extension("sqlite3"))
        .unwrap()
        .execute_batch(
            "DROP TABLE item_move; DROP TABLE question_history; DROP TABLE question_owner; PRAGMA user_version=3;",
        )
        .unwrap();
    let mut items = Items::new(Some(file.clone())).unwrap();
    assert_eq!(items.get("a").unwrap().title, "a");
    let owner = items.question_owner().unwrap();
    assert!(owner.len() >= 16, "{owner}");
    items.record_question(session_entry("ask", 1));
    drop(items);
    let mut items = Items::new(Some(file)).unwrap();
    assert_eq!(items.question_owner().unwrap(), owner);
    assert_eq!(history(&mut items).len(), 1);
    assert_ne!(Items::new(None).unwrap().question_owner().unwrap(), owner);
}

#[test]
fn transfer_1449_deleting_a_board_removes_held_and_reserved_work_on_disk() {
    let root = tempdir().unwrap();
    let file = root.path().join("items.json");
    let mut store = Items::new(Some(file.clone())).unwrap();
    for (bot, id, session) in [
        ("gone", "held", Some("worker")),
        ("gone", "reserved", None),
        ("kept", "other", Some("other-worker")),
    ] {
        let mut row = item(id, bot, 0);
        row.work = Some(
            serde_json::from_value(json!({
                "generation":2, "requestedBy":"home", "effectKey":id, "session":session
            }))
            .unwrap(),
        );
        store.add(row).unwrap();
    }
    assert_eq!(store.held_workers().count(), 3);
    store.remove_bot("gone").unwrap();
    assert_eq!(store.held_workers().count(), 1);
    drop(store);
    let store = Items::new(Some(file)).unwrap();
    assert_eq!(store.committed_rows().len(), 1);
    assert_eq!(store.held_workers().next().unwrap().0.id, "other");
}
