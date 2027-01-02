use serde_json::json;
use std::fs;
use tempfile::tempdir;

use super::super::tests::{item, source};
use super::*;
use crate::agentctl::journal::{
    attachments::{ATTACHMENT_MAX_BYTES, AttachmentStore},
    items::{ItemDecision, ItemImage, QuestionEntry},
};
use crate::fs::{picture, workspace::IMAGE_SNAPSHOTS};

fn open(root: &Path) -> Items {
    Items::new(Some(root.join("items.json"))).unwrap()
}

fn claim() -> Claim {
    Claim {
        operation: "a".repeat(64),
        digest: "b".repeat(64),
        peer: "source".into(),
        room: "group".into(),
        bots: ["a", "b", "c", "d", "e"].map(String::from).into(),
    }
}

fn fixture(root: &Path) -> (Items, Value) {
    let mut from = open(root);
    source(&mut from);
    for bot in ["b", "c", "d", "e"] {
        from.new_board(bot);
        from.add(item(&format!("first-{bot}"), bot)).unwrap();
    }
    let dir = root.join(IMAGE_SNAPSHOTS);
    fs::create_dir_all(&dir).unwrap();
    let bytes = picture::pixel_png();
    let sha = crate::sha256_hex(&bytes);
    fs::write(dir.join(&sha), bytes).unwrap();
    let image = ItemImage {
        name: "pic".into(),
        url: format!("momo-image:{sha}"),
    };
    from.change("open", |i| {
        let q = i.question.as_mut().unwrap();
        q.decisions.push(ItemDecision {
            question: "keep?".into(),
            images: vec![image],
            ..Default::default()
        });
        i.event("now", "bot", "worker", Some("summary")).report = Some("report".into());
    })
    .unwrap();
    AttachmentStore::new(Some(root.join("agent-attachments")))
        .put_report("full", "report", "journal", None)
        .unwrap();
    from.record_question(QuestionEntry {
        key: "allow".into(),
        source: "approval".into(),
        session: Some("room-a".into()),
        confirmed: Some(true),
        at: 15,
        outcome: "answered".into(),
        ..Default::default()
    });
    let value = capture(root, &from, &claim().bots).unwrap();
    (from, value)
}

fn history(items: &mut Items) -> Vec<QuestionEntry> {
    items.question_history(None, |_| false, |_| true).unwrap().0
}

fn hidden(items: &mut Items) {
    assert!(items.get("waiting").is_none());
    assert!(items.find("a", "#2").unwrap().is_none());
    assert!(items.item_detail("a", &json!("old"), None, None).is_err());
    assert_eq!(items.items_page("a", None, None, 1.)["closedTotal"], 0);
    assert_eq!(items.bot_open("a").count(), 0);
    assert!(!items.all_open().any(|i| i.bot == "a"));
    assert!(!items.visible(0.).any(|i| i.bot == "a"));
    assert!(items.feed_rows(None)["counts"].get("a").is_none());
    assert!(
        items.items_linked("a", &["original-session"])["links"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(history(items).iter().all(|e| e.bot.as_deref() != Some("a")));
    assert!(items.memory_history("a", 5.).unwrap().is_empty());
    assert!(items.add(item("late", "a")).is_err());
    assert!(
        items
            .change("waiting", |i| i.status = "done".into())
            .is_err()
    );
}

#[test]
fn a_moved_board_keeps_only_the_claimed_rooms_current_assignment_origin() {
    use crate::agentctl::journal::rooms::GroupOrigin;

    let (src, dst) = (tempdir().unwrap(), tempdir().unwrap());
    let (mut from, _) = fixture(src.path());
    let c = claim();
    let origin = GroupOrigin {
        room: c.room.clone(),
        bot: "a".into(),
        seq: 7,
        ..Default::default()
    };
    let mut work = from.get("waiting").unwrap().work.clone().unwrap();
    work.origin = Some(origin.clone());
    from.commit_work("waiting", work).unwrap();
    from.change("open", |row| {
        row.origin = Some(GroupOrigin {
            room: "elsewhere".into(),
            ..origin.clone()
        });
    })
    .unwrap();
    let boards = capture_for_move(src.path(), &from, &c.bots).unwrap();
    let mut to = open(dst.path());
    Ledger::decide(dst.path(), &c, Phase::Reserved).unwrap();
    install(dst.path(), &mut to, &c, &boards).unwrap();
    Ledger::decide(dst.path(), &c, Phase::Active).unwrap();
    let row = to.get("waiting").unwrap();
    assert!(row.work.is_none());
    assert_eq!(row.group_origin(), Some(&origin));
    assert!(to.get("open").unwrap().group_origin().is_none());
}

#[test]
fn five_real_boards_reopen_without_redelivery_approval_or_worker_recovery() {
    let (src, dst) = (tempdir().unwrap(), tempdir().unwrap());
    let (mut from, data) = fixture(src.path());
    let c = claim();
    assert_eq!(capture(src.path(), &from, &c.bots).unwrap(), data);
    let p = dst.path();
    let mut to = open(p);
    let mut local = item("resident", "other");
    local.event("before", "bot", "made", None);
    to.add(local).unwrap();
    check(&to, &c.bots, &data).unwrap();
    assert!(install(p, &mut to, &c, &data).is_err());
    Ledger::decide(p, &c, Phase::Reserved).unwrap();
    install(p, &mut to, &c, &data).unwrap();
    hidden(&mut to);
    drop(to);
    let mut to = open(p);
    hidden(&mut to);
    let version = to.feed_revision();
    check(&to, &c.bots, &data).unwrap();
    install(p, &mut to, &c, &data).unwrap();
    let mut changed = data.clone();
    changed["history"]["boards"]["a"]["items"][0]["item"]["title"] = json!("different");
    assert!(install(p, &mut to, &c, &changed).is_err());
    assert!(!p.join(IMAGE_SNAPSHOTS).exists());
    Ledger::decide(p, &c, Phase::Active).unwrap();
    assert!(rollback(p, &mut to, &c).is_err());
    assert!(install(p, &mut to, &c, &data).is_err());
    assert_eq!(to.feed_rows(Some(version))["counts"]["a"]["openCount"], 2);
    assert_eq!(to.get("resident").unwrap().events[0].id, 1);
    assert_eq!(to.get("waiting").unwrap().after.as_deref(), Some("old"));
    assert_eq!(to.write_address("a", "#2").unwrap().id, "waiting");
    assert!(to.get("elsewhere").is_none());
    assert_eq!(to.memory_history("a", 5.).unwrap().len(), 1);
    let png = picture::pixel_png();
    assert_eq!(
        fs::read(p.join(IMAGE_SNAPSHOTS).join(crate::sha256_hex(&png))).unwrap(),
        png
    );
    assert_eq!(
        fs::read(p.join("agent-attachments").join(crate::sha256_hex(b"full"))).unwrap(),
        b"full"
    );
    for bot in &c.bots {
        assert!(
            to.bot_open(bot)
                .all(|i| i.snoozed(1_900_000_000_000.) && i.work.is_none())
        );
    }
    drop(to);
    let mut to = open(p);
    let detail = to.item_detail("a", &json!("old"), None, None).unwrap();
    let ask = &detail["asks"][0];
    assert_eq!(ask["text"], "choose");
    let answer = detail["events"].as_array().unwrap().last().unwrap();
    assert_eq!(answer["text"], "choice");
    assert_eq!(answer["question"], ask["id"]);
    assert_eq!(
        to.item_receipt("a", &json!("old"), "receipt", ask["id"].as_u64())
            .unwrap()["outcome"],
        "answered"
    );
    let entries = history(&mut to);
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .any(|e| e.source == "approval" && e.confirmed == Some(true))
    );
    assert!(entries.iter().any(
        |e| e.answer.as_deref() == Some("choice") && Some(e.question.id) == ask["id"].as_u64()
    ));
    assert!(to.memory_episodes("a", "room-a", 0).unwrap().is_empty());
    assert!(to.receipt("receipt").unwrap().is_none());
    assert!(to.pending_worker_mail().is_empty());
    assert!(to.next_mail_session().unwrap().is_none());
    assert!(!to.mail_wakes_session("room-a").unwrap());
    assert!(to.bound_worker(None, Some("worker")).is_none());
    assert!(to.finished_worker_sessions().is_empty());
    assert!(from.first_mail("room-a").unwrap().is_some());
    Ledger::decide(src.path(), &c, Phase::Sealed).unwrap();
    hidden(&mut from);
    assert!(!history(&mut from).iter().any(|e| e.key == "allow"));
    assert!(from.first_mail("room-a").unwrap().is_none());
    assert!(from.pending_worker_mail().is_empty());
    Ledger::decide(src.path(), &c, Phase::Restored).unwrap();
    assert!(from.first_mail("room-a").unwrap().is_some());
    assert_eq!(to.add(item("next", "a")).unwrap().number, 4);
    to.change("open", |i| i.snoozed_until = None).unwrap();
    assert!(!to.get("open").unwrap().snoozed(1.));
}

#[test]
fn late_failure_and_rollback_keep_resident_rows_files_and_other_claims() {
    let (src, dst) = (tempdir().unwrap(), tempdir().unwrap());
    let (_, data) = fixture(src.path());
    let c = claim();
    let p = dst.path();
    let mut to = open(p);
    let local = to.add(item("resident", "local")).unwrap();
    let dir = p.join(IMAGE_SNAPSHOTS);
    fs::create_dir(&dir).unwrap();
    let png = picture::pixel_png();
    let path = dir.join(crate::sha256_hex(&png));
    fs::write(&path, &png).unwrap();
    Ledger::decide(p, &c, Phase::Reserved).unwrap();
    to.db.execute_batch("CREATE TEMP TRIGGER reject_move BEFORE INSERT ON item_move BEGIN SELECT RAISE(ABORT,'fail'); END").unwrap();
    assert!(install(p, &mut to, &c, &data).is_err());
    assert_eq!(to.committed_rows(), vec![local.clone()]);
    assert!(to.committed_get("old").is_none());
    to.db.execute_batch("DROP TRIGGER reject_move").unwrap();
    install(p, &mut to, &c, &data).unwrap();
    let mut wrong = c.clone();
    wrong.peer = "other".into();
    assert!(rollback(p, &mut to, &wrong).is_err());
    assert!(to.committed_get("old").is_some());
    drop(to);
    let mut to = open(p);
    rollback(p, &mut to, &c).unwrap();
    Ledger::decide(p, &c, Phase::Cancelled).unwrap();
    rollback(p, &mut to, &c).unwrap();
    assert_eq!(fs::read(path).unwrap(), png);
    assert_eq!(to.committed_rows(), vec![local]);
    assert!(history(&mut to).is_empty());
    check(&to, &c.bots, &data).unwrap();
    to.new_board("b");
    assert!(check(&to, &c.bots, &data).is_err());
    rollback(p, &mut to, &c).unwrap();
    assert!(to.numbers.last_issued.contains_key("b"));
}

#[test]
fn refuses_unreleased_workers_corrupt_oversized_or_missing_bytes_and_collisions() {
    let (src, dst) = (tempdir().unwrap(), tempdir().unwrap());
    let (mut from, data) = fixture(src.path());
    let ids = claim().bots;
    let mut to = open(dst.path());
    let mut work = from.get("waiting").unwrap().work.clone().unwrap();
    work.released = false;
    work.revoked = true;
    from.commit_work("waiting", work).unwrap();
    assert_eq!(
        capture(src.path(), &from, &ids).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    for path in ["images", "files"] {
        let mut bad = data.clone();
        bad["attachments"][path] = json!({});
        assert!(check(&to, &ids, &bad).is_err());
    }
    let sha = crate::sha256_hex(&picture::pixel_png());
    for value in [
        "AAAA".to_owned(),
        "A".repeat(ATTACHMENT_MAX_BYTES.div_ceil(3) * 4 + 4),
    ] {
        let mut bad = data.clone();
        bad["attachments"]["images"][&sha] = Value::String(value);
        assert!(check(&to, &ids, &bad).is_err());
    }
    to.add(item("old", "other")).unwrap();
    assert!(check(&to, &ids, &data).is_err());
}

#[test]
fn reserved_approval_does_not_evict_a_local_answer() {
    let (src, dst) = (tempdir().unwrap(), tempdir().unwrap());
    let (_, data) = fixture(src.path());
    let c = claim();
    let p = dst.path();
    let mut to = open(p);
    Ledger::decide(p, &c, Phase::Reserved).unwrap();
    install(p, &mut to, &c, &data).unwrap();
    let limit = crate::agentctl::journal::items::HISTORY_APPROVALS;
    for i in 0..limit {
        to.record_question(QuestionEntry {
            key: format!("local-{i}"),
            source: "approval".into(),
            at: i,
            outcome: "answered".into(),
            ..Default::default()
        });
    }
    rollback(p, &mut to, &c).unwrap();
    let kept: i64 = to
        .db
        .query_row("SELECT count(*) FROM question_history", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, limit);
}
