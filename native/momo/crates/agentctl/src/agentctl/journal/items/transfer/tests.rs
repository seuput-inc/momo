use super::super::{EVENTS_KEPT, ItemLink, ItemMailState, ItemQuestion, ItemWait, MemoryAuthor};
use super::*;
use crate::agentctl::rules::mail::MailKind;
use serde_json::json;
use tempfile::tempdir;

fn bot(id: &str) -> BotRecord {
    BotRecord {
        id: id.into(),
        name: "Same display name".into(),
        home: Some(format!("home-{id}")),
        sessions: vec![format!("home-{id}"), format!("room-{id}")],
        room_chats: vec![format!("room-{id}")],
        folder: format!("/bot-{id}"),
        items_seen: 3,
        paused: true,
        reach: vec!["grant-must-stay-local".into()],
        auto_approve: true,
        ..Default::default()
    }
}

pub(super) fn item(id: &str, bot: &str) -> ItemRecord {
    ItemRecord {
        bot: bot.into(),
        id: id.into(),
        title: id.into(),
        session: format!("room-{bot}"),
        status: "planned".into(),
        ..Default::default()
    }
}

pub(super) fn source(store: &mut Items) {
    store.new_board("a");
    store.add(item("elsewhere", "remote")).unwrap();
    let mut row = item("old", "a");
    row.status = "needs_you".into();
    row.question = Some(ItemQuestion {
        text: "choose".into(),
        ..Default::default()
    });
    row.event("then", "bot", "asked", Some("choose"));
    for _ in 0..EVENTS_KEPT + 8 {
        row.event("then", "bot", "commented", Some("note"));
    }
    let mut row = store.add(row).unwrap();
    let q = row.question.take().unwrap().id;
    row.status = "done".into();
    row.closed = Some(1.);
    row.version += 1;
    let answered = row.event("later", "owner", "answered", Some("choice"));
    answered.question = Some(q);
    answered.request = Some("receipt".into());
    let notice = |path: &str| {
        (
            path.to_owned(),
            Mail::new(path, "owner", "Owner", "", MailKind::Question, "choice", 1.),
        )
    };
    store
        .commit_owner_scoped(
            vec![row],
            Some("receipt"),
            None,
            &[notice("room-a"), notice("room-remote")],
            &["old", "elsewhere"],
            &[("elsewhere", None)],
        )
        .unwrap();
    let mut row = item("waiting", "a");
    row.status = "waiting".into();
    row.wait = Some(ItemWait {
        text: "hold".into(),
        ..Default::default()
    });
    row.after = Some("old".into());
    for kind in ["schedule", "session", "file"] {
        row.links.push(ItemLink {
            kind: kind.into(),
            target: format!("original-{kind}"),
            ..Default::default()
        });
    }
    row.work = Some(
        serde_json::from_value(json!({
            "generation":3, "requestedBy":"room-a", "released":true,
            "effectKey":"private-launch", "processTag":"private-tag", "session":"worker"
        }))
        .unwrap(),
    );
    row.mail.insert(
        "delivery".into(),
        ItemMail {
            generation: 3,
            sender: "room-a".into(),
            session: "worker".into(),
            device: None,
            input: "prior delivery".into(),
            at: 4.,
            state: ItemMailState::Pending("held".into()),
        },
    );
    store.add(row).unwrap();
    let mut row = item("open", "a");
    row.status = "needs_you".into();
    row.question = Some(ItemQuestion {
        text: "another".into(),
        ..Default::default()
    });
    row.event("today", "bot", "asked", Some("another"));
    store.add(row).unwrap();
    for id in ["a", "remote"] {
        let mut delta = MemoryChange::by(MemoryAuthor {
            kind: "owner".into(),
            ..Default::default()
        });
        delta.added.push(format!("change-{id}"));
        store.memory_append(id, &delta, 4.).unwrap();
        store.record_question(QuestionEntry {
            key: format!("key-{id}"),
            source: "approval".into(),
            outcome: "answered".into(),
            session: Some(format!("home-{id}")),
            confirmed: Some(true),
            at: 9,
            ..Default::default()
        });
    }
}

fn snapshot(store: &Items) -> Snapshot {
    read(
        store,
        &[bot("a"), bot("remote")],
        &BTreeSet::from(["a".into()]),
        |_, path| Ok(vec![json!({"role":"assistant","content":path})]),
    )
    .unwrap()
}

#[test]
fn captures_retained_history_and_scopes_shared_requests_without_replaying_them() {
    let root = tempdir().unwrap();
    let file = root.path().join("items.json");
    let mut store = Items::new(Some(file.clone())).unwrap();
    source(&mut store);
    let snap = snapshot(&store);
    let board = &snap.boards["a"];
    assert_eq!(board.items.len(), 3);
    assert_eq!(board.last_issued, Some(3));
    assert_eq!(board.items_seen, 3);
    assert!(board.paused);
    assert_eq!(board.chats.len(), 2);
    assert_eq!(board.room_chats, ["room-a"]);
    let old = &board.items[0].item;
    assert_eq!(old.events.len(), EVENTS_KEPT + 10);
    assert_eq!(old.events.last().unwrap().question, Some(old.events[0].id));
    assert_eq!(store.get("old").unwrap().events.len(), EVENTS_KEPT);
    assert_eq!(board.items[1].item.after.as_deref(), Some("old"));
    assert_eq!(board.items[1].item.wait.as_ref().unwrap().text, "hold");
    assert_eq!(board.items[1].item.links.len(), 3);
    assert_eq!(board.items[1].assignment.as_ref().unwrap().generation, 3);
    assert_eq!(board.items[1].deliveries.len(), 1);
    assert_eq!(
        board.items[2].item.question.as_ref().unwrap().id,
        board.items[2].item.events[0].id
    );
    assert_eq!(board.changes.len(), 1);
    assert_eq!(snap.questions.len(), 2);
    assert_eq!(snap.questions[1].confirmed, Some(true));
    assert_eq!(snap.notices.len(), 1);
    assert_eq!(snap.requests["receipt"].ids, ["old"]);
    let bytes = serde_json::to_string(&snap).unwrap();
    for excluded in [
        "elsewhere",
        "remote",
        "key-a",
        "private-launch",
        "private-tag",
        "grant-must-stay-local",
        "autoApprove",
    ] {
        assert!(!bytes.contains(excluded));
    }
    assert!(serde_json::from_str::<Snapshot>(&bytes).unwrap() == snap);
    drop(store);
    let store = Items::new(Some(file)).unwrap();
    assert!(snapshot(&store) == snap);
    assert_eq!(store.pending_mail().unwrap().len(), 2);
    assert_eq!(store.pending_worker_mail().len(), 1);
}

#[test]
fn rejects_ambiguous_bots_missing_transcripts_and_cross_board_references() {
    let mut store = Items::new(None).unwrap();
    source(&mut store);
    let ids = BTreeSet::from(["a".to_owned()]);
    let attempt = |bots: &[BotRecord]| read(&store, bots, &ids, |_, _| Ok(Vec::new()));
    assert!(attempt(&[bot("a"), bot("a")]).is_err());
    assert!(attempt(&[bot("else")]).is_err());
    let mut other = bot("other");
    other.sessions.push("room-a".to_owned());
    assert!(attempt(&[bot("a"), other]).is_err());
    assert!(read(&store, &[bot("a")], &ids, |_, _| Err(invalid())).is_err());
    let snap = snapshot(&store);
    let mut damaged = snap.clone();
    damaged.boards.get_mut("a").unwrap().items[1].item.after = Some("elsewhere".into());
    assert!(damaged.validate().is_err());
    let mut damaged = snap.clone();
    damaged.boards.get_mut("a").unwrap().items[0].item.after = Some("waiting".into());
    assert!(damaged.validate().is_err());
    let mut damaged = snap.clone();
    damaged.boards.get_mut("a").unwrap().items[1].item.number = 1;
    assert!(damaged.validate().is_err());
    let mut damaged = snap.clone();
    // A retained event of another item cannot identify this question.
    damaged.boards.get_mut("a").unwrap().items[2]
        .item
        .question
        .as_mut()
        .unwrap()
        .id = snap.boards["a"].items[0].item.events[0].id;
    assert!(damaged.validate().is_err());
    let mut damaged = snap.clone();
    damaged.questions[0].bot = Some("other".into());
    assert!(damaged.validate().is_err());
    let mut damaged = snap.clone();
    damaged
        .requests
        .get_mut("receipt")
        .unwrap()
        .ids
        .push("elsewhere".into());
    assert!(damaged.validate().is_err());
    store.unsaved_questions.push(QuestionEntry::default());
    assert!(read(&store, &[bot("a")], &ids, |_, _| Ok(Vec::new())).is_err());
}

#[tokio::test]
async fn native_chats_preserve_messages_without_account_or_resume_authority() {
    use crate::agent::journal::{JournalEntry, JournalHeader, JournalStore, cli_journal_id};
    use crate::agent::{BackendId, ProviderCliKind};
    use crate::agentctl::service::host::HostState;
    let root = tempdir().unwrap();
    let profile = root.path();
    let mut owner = bot("a");
    owner.folder = profile.join("folder").display().to_string();
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let native = "test-native-home";
    let id = cli_journal_id(backend, native);
    let store = JournalStore::new(profile.join("agent-journals"));
    let mut header = JournalHeader::new(&id, backend);
    header.cwd = Some(owner.folder.clone().into());
    header
        .metadata
        .insert("accountId".into(), "local-only".into());
    header
        .metadata
        .insert("catalogNativeId".into(), native.into());
    let path = store.create_new(&header).unwrap();
    store
        .append_entry(
            &id,
            &JournalEntry::Message {
                seq: 1,
                timestamp_ms: 1,
                message: serde_json::from_value(
                    json!({"role":"user","content":"retained message"}),
                )
                .unwrap(),
            },
        )
        .unwrap();
    store
        .append_mail(
            &id,
            &crate::agent::journal::SessionMail {
                key: "momo-mail:notice".into(),
                details: json!({"kind":"note"}),
                content: json!("retained report"),
                wake: false,
                folded: false,
                timestamp: 2,
                accepted: true,
            },
        )
        .unwrap();
    let state = HostState {
        prefs_file: Some(profile.join("prefs.json").display().to_string()),
        ..Default::default()
    };
    owner.home = Some(native.into());
    owner.sessions = vec![native.into()];
    owner.room_chats.clear();
    let ctx = crate::ipc::IpcContext {
        caller: serde_json::from_value(json!({"key":"fixture","window":1})).unwrap(),
        user_data: Some(profile.to_owned()),
    };
    let records = [owner.clone()];
    let selection = BTreeSet::from([owner.id.clone()]);
    let store_items = Items::new(None).unwrap();
    let pending = Transcripts::load(&ctx, &state, &records, &selection)
        .await
        .unwrap();
    let mut changed = owner.clone();
    changed.paused = false;
    assert!(pending.capture(&store_items, &[changed], &state).is_err());
    let captured = Transcripts::load(&ctx, &state, &records, &selection)
        .await
        .unwrap()
        .capture(&store_items, &records, &state)
        .unwrap();
    let read =
        |bot: &BotRecord, hidden: &[String]| chats::native(profile, &state, hidden, bot, native);
    let rows = read(&owner, &[]).unwrap();
    assert!(captured.boards["a"].chats[native] == view::transcript(rows.clone()));
    assert_eq!(rows[0]["content"][0]["text"], "retained message");
    assert_eq!(rows[1]["content"], "retained report");
    assert!(!json!(rows).to_string().contains("local-only"));
    assert!(read(&bot("other"), &[]).is_err());
    assert!(read(&owner, &[native.into()]).is_err());
    assert!(read(&owner, &[crate::sessions::journal_ref(backend, &id)]).is_err());
    let mut body = std::fs::read(&path).unwrap();
    body.extend_from_slice(b"{bad");
    std::fs::write(&path, &body).unwrap();
    assert!(read(&owner, &[]).is_err());
    assert_eq!(std::fs::read(path).unwrap(), body);
}

#[test]
fn bindings_require_exact_ids_a_distinct_owner_and_stopped_workers() {
    let mut store = Items::new(None).unwrap();
    source(&mut store);
    let snap = snapshot(&store);
    let mut target = Items::new(None).unwrap();
    source(&mut target);
    let map = BTreeMap::from([("a".into(), "target".into())]);
    let local = bot("target");
    let bind = |snap: &Snapshot, target: &Items, bots: &[BotRecord], mapping: &_| {
        Binding::checked("move", target, bots, snap, mapping)
    };
    assert!(bind(&snap, &store, std::slice::from_ref(&local), &map).is_err());
    assert!(bind(&snap, &target, &[bot("other")], &map).is_err());
    assert!(
        bind(
            &snap,
            &target,
            std::slice::from_ref(&local),
            &BTreeMap::new()
        )
        .is_err()
    );
    let mut active = local.clone();
    active.paused = false;
    assert!(bind(&snap, &target, &[active], &map).is_err());
    let mut working = snap.clone();
    let work = working.boards.get_mut("a").unwrap().items[1]
        .assignment
        .as_mut()
        .unwrap();
    work.released = false;
    work.revoked = true;
    assert!(bind(&working, &target, std::slice::from_ref(&local), &map).is_err());
    let mut two = snap.clone();
    two.boards.insert(
        "b".into(),
        read_board(&store.db, &BotRecord::default(), BTreeMap::new()).unwrap(),
    );
    let mut both = map.clone();
    both.insert("b".into(), "target".into());
    assert!(bind(&two, &target, std::slice::from_ref(&local), &both).is_err());
    let accepted = bind(&snap, &target, std::slice::from_ref(&local), &map).unwrap();
    assert!(accepted == bind(&snapshot(&store), &target, &[local], &map).unwrap());
}

#[test]
fn collision_retry_restart_and_rollback_never_mutate_or_deliver_on_either_host() {
    let src = tempdir().unwrap();
    let dst = tempdir().unwrap();
    let dir = tempdir().unwrap();
    let src_file = src.path().join("items.json");
    let dst_file = dst.path().join("items.json");
    let mut from = Items::new(Some(src_file.clone())).unwrap();
    let mut to = Items::new(Some(dst_file.clone())).unwrap();
    source(&mut from);
    source(&mut to);
    let bots = [bot("target"), bot("other")];
    // Force the same immutable item id, number, question event and request keys
    // in both databases, and a second number collision on the mapped board.
    to.new_board("target");
    to.add(item("existing", "target")).unwrap();
    let before = snapshot(&to);
    let snap = snapshot(&from);
    let mapping = BTreeMap::from([("a".into(), "target".into())]);
    let proof = Binding::checked("move", &to, &bots, &snap, &mapping).unwrap();
    let old = Archive::stage(dir.path(), &mut to, &bots, &proof, snap.clone()).unwrap();
    let retry = Archive::stage(dir.path(), &mut to, &bots, &proof, snap.clone()).unwrap();
    assert!(old == retry);
    let path = dir.path().join("board-history.json");
    let bytes = std::fs::read(&path).unwrap();
    let other = Binding::checked(
        "move",
        &to,
        &bots,
        &snap,
        &BTreeMap::from([("a".into(), "other".into())]),
    )
    .unwrap();
    assert!(Archive::stage(dir.path(), &mut to, &bots, &other, snap.clone()).is_err());
    assert!(Archive::rollback(dir.path(), &mut to, &other).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    from.add(item("extra", "a")).unwrap();
    assert!(Archive::stage(dir.path(), &mut to, &bots, &proof, snapshot(&from)).is_err());
    drop((from, to));
    let from = Items::new(Some(src_file)).unwrap();
    let mut to = Items::new(Some(dst_file.clone())).unwrap();
    let proof: Binding = serde_json::from_slice(&serde_json::to_vec(&proof).unwrap()).unwrap();
    let recovered = Archive::recover(dir.path(), &to, &proof).unwrap();
    assert!(recovered.records() == Some(&snap));
    assert!(Archive::recover(dir.path(), &from, &proof).is_err());
    assert!(snapshot(&to) == before);
    assert_eq!(to.write_address("target", "#1").unwrap().id, "existing");
    assert_eq!(to.next_number("target"), 2);
    assert_eq!(to.pending_worker_mail().len(), 1);
    assert_eq!(to.pending_mail().unwrap().len(), 2);
    assert_eq!(from.pending_mail().unwrap().len(), 2);
    assert!(from.get("extra").is_some());
    assert!(!to.mail_wakes_session("room-target").unwrap());
    Archive::rollback(dir.path(), &mut to, &proof).unwrap();
    Archive::rollback(dir.path(), &mut to, &proof).unwrap();
    drop(to);
    let mut to = Items::new(Some(dst_file)).unwrap();
    assert!(
        Archive::recover(dir.path(), &to, &proof)
            .unwrap()
            .records()
            .is_none()
    );
    assert!(Archive::stage(dir.path(), &mut to, &bots, &proof, snap).is_err());
    assert!(snapshot(&to) == before);
    assert_eq!(to.write_address("target", "#1").unwrap().id, "existing");
}

#[test]
fn damaged_stage_is_never_reinterpreted_as_absent() {
    let dir = tempdir().unwrap();
    let mut from = Items::new(None).unwrap();
    source(&mut from);
    let snap = snapshot(&from);
    let mut to = Items::new(None).unwrap();
    let bots = [bot("target")];
    let proof = Binding::checked(
        "move",
        &to,
        &bots,
        &snap,
        &BTreeMap::from([("a".into(), "target".into())]),
    )
    .unwrap();
    Archive::stage(dir.path(), &mut to, &bots, &proof, snap.clone()).unwrap();
    let path = dir.path().join("board-history.json");
    let bytes = std::fs::read(&path).unwrap();
    let mut edited: Value = serde_json::from_slice(&bytes).unwrap();
    edited["records"]["boards"]["a"]["items"][0]["item"]["title"] = json!("different");
    for bad in [
        serde_json::to_vec(&edited).unwrap(),
        bytes[..bytes.len() / 2].to_vec(),
    ] {
        std::fs::write(&path, &bad).unwrap();
        assert!(Archive::recover(dir.path(), &to, &proof).is_err());
        assert!(Archive::stage(dir.path(), &mut to, &bots, &proof, snap.clone()).is_err());
        assert!(Archive::rollback(dir.path(), &mut to, &proof).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bad);
    }
    assert!(to.get("old").is_none());
    assert!(to.pending_mail().unwrap().is_empty());
    assert!(to.pending_worker_mail().is_empty());
    assert!(to.receipt("receipt").unwrap().is_none());
}

#[test]
fn preview_blocks_unreleased_work_on_either_host_even_after_revocation() {
    let src = tempdir().unwrap();
    let dst = tempdir().unwrap();
    let mut from = Items::new(Some(src.path().join("items.json"))).unwrap();
    source(&mut from);
    let before = snapshot(&from);
    let mut work = from.get("waiting").unwrap().work.clone().unwrap();
    work.released = false;
    work.revoked = true;
    from.commit_work("waiting", work.clone()).unwrap();
    let error = read(&from, &[bot("a")], &BTreeSet::from(["a".into()]), |_, _| {
        Ok(vec![])
    })
    .err()
    .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    let mut to = Items::new(Some(dst.path().join("items.json"))).unwrap();
    to.add(item("local", "target")).unwrap();
    to.commit_work("local", work).unwrap();
    let mapping = BTreeMap::from([("a".into(), "target".into())]);
    let error = Binding::checked("move", &to, &[bot("target")], &before, &mapping)
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
}

#[test]
fn handoff_distinguishes_reassignment_question_and_wait_without_resuming() {
    let mut from = Items::new(None).unwrap();
    source(&mut from);
    from.add(item("pending", "a")).unwrap();
    let mut snap = snapshot(&from);
    snap.boards.get_mut("a").unwrap().paused = false;
    let mut to = Items::new(None).unwrap();
    let bots = [BotRecord {
        paused: false,
        ..bot("target")
    }];
    let mapping = BTreeMap::from([("a".into(), "target".into())]);
    let proof = Binding::checked("move", &to, &bots, &snap, &mapping).unwrap();
    let dir = tempdir().unwrap();
    let archive = Archive::stage(dir.path(), &mut to, &bots, &proof, snap).unwrap();
    let items = &owner_history(&archive).unwrap()["boards"][0]["items"];
    assert!(items[0]["handoff"].is_null());
    assert_eq!(items[1]["handoff"], "reviewWait");
    assert_eq!(items[2]["handoff"], "askAgain");
    assert_eq!(items[3]["handoff"], "newAssignment");
    assert!(to.items.is_empty());
    assert!(to.pending_worker_mail().is_empty());
}

#[cfg(unix)]
#[test]
fn retry_flushes_publication_after_ambiguous_directory_failure() {
    use crate::disk::tree::FAIL_NEXT_DIR_SYNC;
    let mut from = Items::new(None).unwrap();
    source(&mut from);
    let snap = snapshot(&from);
    let mut to = Items::new(None).unwrap();
    let bots = [bot("target")];
    let mapping = BTreeMap::from([("a".into(), "target".into())]);
    let proof = Binding::checked("move", &to, &bots, &snap, &mapping).unwrap();
    let dir = tempdir().unwrap();
    for _ in 0..2 {
        FAIL_NEXT_DIR_SYNC.set(true);
        assert!(Archive::stage(dir.path(), &mut to, &bots, &proof, snap.clone()).is_err());
    }
    Archive::stage(dir.path(), &mut to, &bots, &proof, snap).unwrap();
    for _ in 0..2 {
        FAIL_NEXT_DIR_SYNC.set(true);
        assert!(Archive::rollback(dir.path(), &mut to, &proof).is_err());
    }
    Archive::rollback(dir.path(), &mut to, &proof).unwrap();
    assert!(owner_history(&Archive::recover(dir.path(), &to, &proof).unwrap()).is_err());
}

#[test]
fn a_secret_answer_stays_local_even_when_pending_mail_and_transcript_repeat_it() {
    let mut from = Items::new(None).unwrap();
    let mut row = item("secret-question", "a");
    row.status = "needs_you".into();
    row.question = Some(ItemQuestion {
        text: "Password?".into(),
        ..Default::default()
    });
    row.event("now", "bot", "asked", Some("Password?"));
    let mut row = from.add(row).unwrap();
    let id = row.question.take().unwrap().id;
    row.status = "planned".into();
    row.version += 1;
    let reply = "private-reply";
    row.event("later", "owner", "answered", Some(reply))
        .question = Some(id);
    let notice = Mail::new("notice", "owner", "Owner", "", MailKind::Note, reply, 1.);
    from.commit_owner_scoped(
        vec![row],
        Some("receipt"),
        None,
        &[("room-a".into(), notice)],
        &["secret-question"],
        &[],
    )
    .unwrap();
    let snapshot = read(&from, &[bot("a")], &BTreeSet::from(["a".into()]), |_, _| {
        Ok(vec![
            json!({"role":"custom","customType":"momo.mail","content":reply}),
        ])
    })
    .unwrap();
    assert!(!json!(snapshot).to_string().contains(reply));
    assert_eq!(from.pending_mail().unwrap()[0].1.text, reply);
    assert_eq!(
        from.get("secret-question")
            .unwrap()
            .events
            .last()
            .unwrap()
            .text
            .as_deref(),
        Some(reply)
    );
}

#[test]
fn inbox_retention_does_not_erase_safe_board_answers_or_expose_private_ones() {
    let mut from = Items::new(None).unwrap();
    source(&mut from);
    // Simulate a retained event pair after question_history aged out.
    from.db
        .execute("DELETE FROM question_history WHERE source='item'", [])
        .unwrap();
    let snap = snapshot(&from);
    let old = &snap.boards["a"].items[0].item;
    assert_eq!(old.events.last().unwrap().text.as_deref(), Some("choice"));
    let mut private = snap.clone();
    private.boards.get_mut("a").unwrap().items[0].item.events[0].text = Some("Password?".into());
    view::protect(&mut private);
    assert!(
        private.boards["a"].items[0]
            .item
            .events
            .last()
            .unwrap()
            .text
            .is_none()
    );
    assert!(!json!(private).to_string().contains("choice"));
    let target = [bot("target")];
    let mut to = Items::new(None).unwrap();
    let mapping = BTreeMap::from([("a".into(), "target".into())]);
    let proof = Binding::checked("move", &to, &target, &snap, &mapping).unwrap();
    let dir = tempdir().unwrap();
    let archive = Archive::stage(dir.path(), &mut to, &target, &proof, snap).unwrap();
    let events = &owner_history(&archive).unwrap()["boards"][0]["items"][0]["events"];
    assert_eq!(events.as_array().unwrap().last().unwrap()["text"], "choice");
}

#[test]
fn five_handoffs_to_existing_members_preserve_all_twelve_boards() {
    use crate::agentctl::journal::rooms::RoomRecord;

    // Paired stores have distinct owners. The five pairs share names and
    // item ids, item numbers, approval keys and event ids across the hosts.
    fn populate(store: &mut Items, host: &str) -> Vec<BotRecord> {
        (0..6)
            .map(|n| {
                let id = format!("{host}-{n}");
                let mut member = bot(&id);
                member.name = if n < 5 {
                    format!("pair-{n}")
                } else {
                    id.clone()
                };
                member.paused = n == 4 || (n == 3 && host == "peer");
                store.new_board(&id);
                let mut record = item(&format!("task-{n}"), &id);
                record.title = format!("{id} history");
                record.event("earlier", "bot", "commented", Some(&id));
                store.add(record).unwrap();
                store.record_question(QuestionEntry {
                    key: format!("approval-{n}"),
                    source: "approval".into(),
                    outcome: "answered".into(),
                    title: format!("{id} approval"),
                    session: member.home.clone(),
                    confirmed: Some(host == "source"),
                    at: n,
                    ..Default::default()
                });
                member
            })
            .collect()
    }
    fn all(store: &Items, bots: &[BotRecord]) -> Snapshot {
        let ids = bots.iter().map(|b| b.id.clone()).collect();
        read(store, bots, &ids, |_, path| {
            Ok(vec![json!({"role":"user","content":path})])
        })
        .unwrap()
    }

    let src = tempdir().unwrap();
    let dst = tempdir().unwrap();
    let dir = tempdir().unwrap();
    let src_file = src.path().join("items.json");
    let dst_file = dst.path().join("items.json");
    let mut from = Items::new(Some(src_file.clone())).unwrap();
    let mut to = Items::new(Some(dst_file.clone())).unwrap();
    let sources = populate(&mut from, "source");
    let targets = populate(&mut to, "peer");
    let before_source = all(&from, &sources);
    let before_peer = all(&to, &targets);
    let room = RoomRecord {
        id: "shared".into(),
        members: targets
            .iter()
            .rev()
            .chain(&sources)
            .map(|b| b.id.clone())
            .collect(),
        reply_mode: format!("bot:{}", sources[0].id),
        ..Default::default()
    };
    let before_room = room.clone();
    let plan: BTreeMap<_, _> = room
        .members
        .iter()
        .map(|id| (id.clone(), id.clone()))
        .collect();
    let mut roles = BTreeMap::new();
    assert!(moved(&room, &plan).unwrap().is_empty());
    for (source, target) in sources.iter().zip(&targets).take(5) {
        assert_eq!(source.name, target.name);
        roles.insert(source.id.clone(), target.id.clone());
    }
    // Only the board selection receives the host's validated role overlay.
    let mut selection = plan.clone();
    selection.extend(roles.clone());
    assert_eq!(selection.len(), 12);
    assert_eq!(
        selection.iter().filter(|(id, target)| id == target).count(),
        7
    );
    let mapping = moved(&room, &selection).unwrap();
    assert_eq!(mapping, roles);
    assert_eq!(plan.len(), 12);
    assert!(plan.iter().all(|(id, target)| id == target));
    assert_eq!(mapping.len(), 5);
    let ids = mapping.keys().cloned().collect();
    let snapshot = read(&from, &sources, &ids, |member, path| {
        assert_ne!(member.id, sources[5].id);
        Ok(vec![json!({"role":"user","content":path})])
    })
    .unwrap();
    assert_eq!(snapshot.boards.len(), 5);
    assert_eq!(snapshot.questions.len(), 5);
    assert!(snapshot.questions.iter().all(|q| q.confirmed == Some(true)));
    assert!(!snapshot.boards.contains_key(&sources[5].id));
    assert!(targets.iter().all(|b| !snapshot.boards.contains_key(&b.id)));
    let check =
        |bots: &[BotRecord], map: &_| Binding::checked("confirmed", &to, bots, &snapshot, map);
    let mut wrong_host = mapping.clone();
    wrong_host.insert(sources[0].id.clone(), sources[5].id.clone());
    assert!(check(&targets, &wrong_host).is_err());
    assert!(check(&targets[..4], &mapping).is_err());
    let mut running = targets.clone();
    running[4].paused = false;
    assert!(check(&running, &mapping).is_err());
    let proof = check(&targets, &mapping).unwrap();
    let mut changed = targets.clone();
    changed[3].paused = false;
    assert!(Archive::stage(dir.path(), &mut to, &changed, &proof, snapshot.clone()).is_err());
    assert!(Archive::stage(dir.path(), &mut to, &running, &proof, snapshot.clone()).is_err());
    assert!(!dir.path().join("board-history.json").exists());
    Archive::stage(dir.path(), &mut to, &targets, &proof, snapshot.clone()).unwrap();
    drop((from, to));
    let from = Items::new(Some(src_file)).unwrap();
    let mut to = Items::new(Some(dst_file)).unwrap();
    let archive = Archive::recover(dir.path(), &to, &proof).unwrap();
    assert!(archive == Archive::stage(dir.path(), &mut to, &targets, &proof, snapshot).unwrap());
    let view = owner_history(&archive).unwrap();
    let boards = view["boards"].as_array().unwrap();
    assert_eq!(boards.len(), 5);
    for retained in [&sources[5], &targets[5]] {
        assert!(!view.to_string().contains(&retained.id));
        assert_eq!(selection[&retained.id], retained.id);
    }
    for (n, board) in boards.iter().enumerate() {
        assert_eq!(board["sourceBot"], sources[n].id);
        assert_eq!(board["targetBot"], targets[n].id);
        assert_eq!(board["paused"], sources[n].paused);
        assert_eq!(board["targetPaused"], targets[n].paused);
        assert_eq!(board["items"].as_array().unwrap().len(), 1);
        let old = &board["items"][0];
        assert_eq!(old["events"].as_array().unwrap().len(), 1);
        assert_eq!(old["title"], format!("{} history", sources[n].id));
        assert_eq!(
            view["questions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|q| q["title"] == format!("{} approval", sources[n].id)
                    && q["confirmed"] == true)
                .count(),
            1
        );
        let current = to.write_address(&targets[n].id, "#1").unwrap();
        assert_eq!(old["number"], current.number);
        assert_eq!(old["sourceItem"], current.id);
        assert_ne!(old["title"], current.title);
        assert_eq!(old["events"][0]["text"], sources[n].id);
        assert_eq!(
            old["handoff"],
            if targets[n].paused {
                "paused"
            } else {
                "newAssignment"
            }
        );
        assert_eq!(
            board["chats"][0]["messages"][0]["text"],
            format!("home-{}", sources[n].id)
        );
    }
    assert!(to.pending_mail().unwrap().is_empty());
    assert!(to.pending_worker_mail().is_empty());
    assert!(all(&from, &sources) == before_source);
    assert!(all(&to, &targets) == before_peer);
    Archive::rollback(dir.path(), &mut to, &proof).unwrap();
    assert!(owner_history(&Archive::recover(dir.path(), &to, &proof).unwrap()).is_err());
    assert!(all(&to, &targets) == before_peer);
    assert!(all(&from, &sources) == before_source);
    assert_eq!(room, before_room);
}
