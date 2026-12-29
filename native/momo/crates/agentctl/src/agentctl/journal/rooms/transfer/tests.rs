use super::*;

fn source() -> RoomRecord {
    let mut room = RoomRecord {
        id: "room-original".into(),
        name: "Team".into(),
        members: vec!["old".into(), "resident".into(), "remote".into()],
        reply_mode: "bot:resident".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        asked: [("old".to_owned(), 1)].into(),
        seen: BTreeMap::from([("old".into(), 2), ("resident".into(), 1)]),
        threads: BTreeMap::from([
            ("old".into(), "chat-1".into()),
            ("resident".into(), "chat-2".into()),
        ]),
        reviews: BTreeMap::from([(
            "resident".into(),
            MemberReviews {
                lead: "old".into(),
                items: BTreeMap::from([(
                    "item-a".into(),
                    ItemReviews {
                        last: 4,
                        sent: vec![3, 4],
                    },
                )]),
            },
        )]),
        ..Default::default()
    };
    room.post(RoomMessage {
        id: "original-post".into(),
        author: "owner".into(),
        text: "Question".into(),
        attachments: vec![RoomFile {
            name: "notes.txt".into(),
            path: "room-original/upload/notes.txt".into(),
            ..Default::default()
        }],
        turns: vec![RoomTurn {
            bot: "old".into(),
            name: "Bot".into(),
            state: "replied".into(),
            posted: true,
            delivered: true,
            ..Default::default()
        }],
        ..Default::default()
    });
    room.post(RoomMessage {
        id: "answer".into(),
        author: "old".into(),
        name: "Bot".into(),
        text: "Answer".into(),
        root: 1,
        hops: 1,
        ui_messages: vec![serde_json::json!({"id":"card"})],
        ui_offsets: vec![2],
        ..Default::default()
    });
    room.post(RoomMessage {
        id: "review".into(),
        author: "resident".into(),
        name: "Bot".into(),
        text: "Review".into(),
        review: Some(RoomReview {
            item: "item-a".into(),
            number: 7,
            question: 4,
        }),
        ..Default::default()
    });
    room
}

fn waiting() -> RoomRecord {
    let mut room = RoomRecord {
        id: "room-other".into(),
        name: "Waiting".into(),
        members: vec!["new".into(), "stay".into()],
        reply_mode: "bot:new".into(),
        threads: BTreeMap::from([("new".into(), "chat-other".into())]),
        seen: BTreeMap::from([("new".into(), 1)]),
        reviews: BTreeMap::from([("new".into(), MemberReviews::default())]),
        ..Default::default()
    };
    room.post(RoomMessage {
        id: "kept".into(),
        author: "owner".into(),
        text: "Keep me".into(),
        ..Default::default()
    });
    room
}

fn mapping() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("old".into(), "new".into()),
        ("remote".into(), "remote".into()),
        ("resident".into(), "resident".into()),
    ])
}

#[test]
fn two_journals_reopen_with_history_and_restore_without_touching_the_source() {
    let from = tempfile::tempdir().unwrap();
    let to = tempfile::tempdir().unwrap();
    let source_file = from.path().join("rooms.json");
    let target_file = to.path().join("rooms.json");
    let open = || Rooms::new(Some(target_file.clone()));
    let mut origin = Rooms::new(Some(source_file.clone()));
    assert!(origin.add(source()));
    let mut target = open();
    assert!(target.add(waiting()));
    let original = std::fs::read(&source_file).unwrap();
    let other = std::fs::read(&target_file).unwrap();
    let record = origin.export_room("room-original").unwrap();
    assert_eq!(record, source());
    let plan = target.plan_transfer(&record, &mapping(), "new").unwrap();
    assert_eq!(plan.conflicts(), &[waiting()]);
    let stage = tempfile::tempdir_in(to.path()).unwrap();
    plan.stage(stage.path()).unwrap();
    plan.stage(stage.path()).unwrap();
    let plan = RoomTransfer::staged(stage.path()).unwrap();
    assert_eq!(plan.source(), &source());
    assert!(target.apply_transfer(&plan, &[]).is_err());
    assert_eq!(std::fs::read(&target_file).unwrap(), other);
    let approved = ["room-other".to_owned()];
    target.apply_transfer(&plan, &approved).unwrap();
    let mut reopened = open();
    reopened.apply_transfer(&plan, &approved).unwrap();
    assert_eq!(reopened.all().len(), 2);
    let mut expected = source();
    expected.members[0] = "new".into();
    expected.reply_mode = "bot:new".into();
    expected.seen.remove("old");
    expected.seen.insert("new".into(), 2);
    expected.asked = [("new".to_owned(), 1)].into();
    expected.threads.remove("old");
    expected.threads.insert("new".into(), "chat-1".into());
    expected.reviews.get_mut("resident").unwrap().lead = "new".into();
    expected.messages[0].turns[0].bot = "new".into();
    expected.messages[1].author = "new".into();
    assert_eq!(reopened.export_room("room-original").unwrap(), expected);
    let mut kept = waiting();
    kept.members.remove(0);
    kept.reply_mode = "bot:stay".into();
    assert_eq!(reopened.export_room("room-other").unwrap(), kept);
    reopened.rollback_transfer(&plan).unwrap();
    open().rollback_transfer(&plan).unwrap();
    assert_eq!(std::fs::read(&target_file).unwrap(), other);
    assert_eq!(std::fs::read(&source_file).unwrap(), original);
    assert_eq!(RoomTransfer::staged(stage.path()).unwrap(), plan);
}

#[test]
fn a_staged_snapshot_is_not_overwritten_or_followed_through_a_link() {
    let stage = tempfile::tempdir().unwrap();
    let target = Rooms::new(None);
    let plan = target.plan_transfer(&source(), &mapping(), "new").unwrap();
    plan.stage(stage.path()).unwrap();
    let other = target
        .plan_transfer(&source(), &mapping(), "resident")
        .unwrap();
    assert!(other.stage(stage.path()).is_err());
    assert_eq!(RoomTransfer::staged(stage.path()).unwrap(), plan);
    let dir = tempfile::tempdir().unwrap();
    if disk::test_symlink(&stage.path().join("room"), &dir.path().join("room")) {
        assert!(RoomTransfer::staged(dir.path()).is_err());
        assert!(plan.stage(dir.path()).is_err());
    }
    let file = stage.path().join("room/plan.json");
    std::fs::write(&file, b"{").unwrap();
    assert!(RoomTransfer::staged(stage.path()).is_err());
    assert!(plan.stage(stage.path()).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"{");
}

#[test]
fn exact_ids_and_complete_one_to_one_mapping_are_required_even_for_identical_names() {
    let mut origin = Rooms::new(None);
    origin.add(source());
    assert!(origin.export_room("Team").is_err());
    origin.add(source());
    assert!(origin.export_room("room-original").is_err());
    let target = Rooms::new(None);
    let plan = |mapping: &BTreeMap<String, String>| target.plan_transfer(&source(), mapping, "new");
    let mut missing = mapping();
    missing.remove("remote");
    assert!(plan(&missing).is_err());
    for id in ["new", "owner", "", "../bot"] {
        let mut invalid = mapping();
        invalid.insert("resident".into(), id.into());
        assert!(plan(&invalid).is_err());
    }
    let mut extra = mapping();
    extra.insert("not-member".into(), "extra".into());
    assert!(plan(&extra).is_err());
    assert!(target.plan_transfer(&source(), &mapping(), "old").is_err());
    let mut swapped = mapping();
    swapped.insert("old".into(), "resident".into());
    swapped.insert("resident".into(), "old".into());
    let room = target
        .plan_transfer(&source(), &swapped, "resident")
        .unwrap()
        .incoming()
        .unwrap();
    assert_eq!(room.threads["old"], "chat-2");
    assert_eq!(room.threads["resident"], "chat-1");
    assert_eq!(room.messages[1].author, "resident");
    assert_eq!(room.messages[2].author, "old");
    assert_eq!(room.reviews["old"].lead, "resident");
    assert_eq!(room.reviews["old"].items["item-a"].sent, [3, 4]);
}

#[test]
fn ambiguous_or_active_history_cannot_be_adopted() {
    let target = Rooms::new(None);
    let refused = |change: fn(&mut RoomRecord)| {
        let mut room = source();
        change(&mut room);
        assert!(target.plan_transfer(&room, &mapping(), "new").is_err());
    };
    refused(|r| r.id = "../untrusted".into());
    refused(|r| r.messages[1].id = "original-post".into());
    refused(|r| r.messages[1].seq = 1);
    refused(|r| r.messages[1].root = 3);
    refused(|r| r.owner_seen = Some(4));
    refused(|r| r.messages[0].turns[0].state = "asked".into());
    refused(|r| r.messages[0].turns[0].awaiting_receipt = true);
    refused(|r| r.messages[0].attachments[0].path = "room-other/upload/notes.txt".into());
    refused(|r| r.messages[1].author = "new".into());
    refused(|r| {
        r.threads.insert("new".into(), "different".into());
    });
    let mut room = source();
    // A retained reply can outlive its root, and a taken-back review leaves a gap.
    room.messages.remove(0);
    room.last_seq = 5;
    assert_eq!(
        target
            .plan_transfer(&room, &mapping(), "new")
            .unwrap()
            .incoming()
            .unwrap()
            .messages[0]
            .root,
        1
    );
}

#[test]
fn name_id_thread_and_open_turn_conflicts_are_never_silent_replacements() {
    let blocked = |change: fn(&mut RoomRecord)| {
        let mut room = waiting();
        change(&mut room);
        let mut target = Rooms::new(None);
        target.add(room.clone());
        assert!(target.plan_transfer(&source(), &mapping(), "new").is_err());
        assert_eq!(target.all(), &[room]);
    };
    blocked(|r| r.name = "TEAM".into());
    blocked(|r| r.id = "room-original".into());
    blocked(|r| {
        r.threads.insert("new".into(), "chat-1".into());
    });
    blocked(|r| {
        r.messages[0].turns.push(RoomTurn {
            bot: "new".into(),
            state: "asked".into(),
            ..Default::default()
        })
    });
}

#[test]
fn late_posts_and_changes_to_membership_block_the_switch_and_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rooms.json");
    let mut target = Rooms::new(Some(file.clone()));
    target.add(waiting());
    let plan = target.plan_transfer(&source(), &mapping(), "new").unwrap();
    let approved = ["room-other".into()];
    target
        .change("room-other", |r| r.messages[0].text.push('!'))
        .unwrap();
    let other = std::fs::read(&file).unwrap();
    assert!(target.apply_transfer(&plan, &approved).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), other);
    let plan = target.plan_transfer(&source(), &mapping(), "new").unwrap();
    target.apply_transfer(&plan, &approved).unwrap();
    target
        .change("room-original", |r| {
            r.post(RoomMessage {
                id: "after".into(),
                author: "owner".into(),
                ..Default::default()
            });
        })
        .unwrap();
    let after = std::fs::read(&file).unwrap();
    assert!(
        Rooms::new(Some(file.clone()))
            .transfer_applied(&plan)
            .unwrap()
    );
    assert!(target.rollback_transfer(&plan).is_err());
    assert!(target.apply_transfer(&plan, &approved).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), after);
    assert_eq!(target.all().len(), 2);
    let mut empty = Rooms::new(None);
    let plan = empty.plan_transfer(&source(), &mapping(), "new").unwrap();
    empty.add(waiting());
    assert!(empty.apply_transfer(&plan, &[]).is_err());
    assert_eq!(empty.all(), &[waiting()]);
}

#[test]
fn a_failed_atomic_commit_and_a_stale_or_unknown_journal_never_publish_the_proposal() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rooms.json");
    let mut target = Rooms::new(Some(file.clone()));
    target.add(waiting());
    let saved = std::fs::read(&file).unwrap();
    let snapshot = target.snapshots()[0].clone();
    let plan = target.plan_transfer(&source(), &mapping(), "new").unwrap();
    let incoming = plan.incoming().unwrap();
    let next = vec![switched(&waiting(), &incoming), incoming];
    assert!(
        target
            .publish_transfer(
                next,
                Transfers {
                    room_receipts: BTreeSet::from([plan.receipt().unwrap()]),
                    ..Default::default()
                },
                |path, bytes| {
                    assert_eq!(path, file);
                    assert_ne!(bytes, saved);
                    Err("disk full".into())
                }
            )
            .is_err()
    );
    assert_eq!(target.all(), &[waiting()]);
    assert!(!target.transfer_applied(&plan).unwrap());
    assert!(Arc::ptr_eq(&snapshot, &target.snapshots()[0]));
    assert_eq!(std::fs::read(&file).unwrap(), saved);
    let mut future = serde_json::to_value([waiting()]).unwrap();
    future[0]["messages"][0]["future"] = serde_json::json!({"cannot":"discard"});
    for changed in [
        serde_json::to_vec(&future).unwrap(),
        b"[]".to_vec(),
        b"[{}]".to_vec(),
        b"broken".to_vec(),
    ] {
        std::fs::write(&file, &changed).unwrap();
        assert!(
            target
                .apply_transfer(&plan, &["room-other".into()])
                .is_err()
        );
        assert_eq!(std::fs::read(&file).unwrap(), changed);
        assert_eq!(target.all(), &[waiting()]);
    }
}

#[test]
fn every_displaced_room_requires_confirmation_and_only_those_rooms_change() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rooms.json");
    let open = || Rooms::new(Some(file.clone()));
    let mut target = open();
    let single = RoomRecord {
        members: vec!["new".into()],
        owner_seen: None,
        ..waiting()
    };
    target.add(single);
    target.add(RoomRecord {
        id: "room-third".into(),
        name: "Third".into(),
        members: vec!["resident".into()],
        reply_mode: "mentions".into(),
        owner_seen: Some(0),
        ..Default::default()
    });
    let plan = target.plan_transfer(&source(), &mapping(), "new").unwrap();
    assert_eq!(plan.conflicts().len(), 2);
    let before = std::fs::read(&file).unwrap();
    let one = String::from("room-other");
    let two = String::from("room-third");
    for ids in [
        vec![one.clone()],
        vec![one.clone(), one.clone()],
        vec![one.clone(), "extra".into()],
    ] {
        assert!(target.apply_transfer(&plan, &ids).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }
    target.add(RoomRecord {
        id: "unrelated".into(),
        name: "Unrelated".into(),
        members: vec!["elsewhere".into()],
        reply_mode: "all".into(),
        owner_seen: Some(0),
        ..Default::default()
    });
    let approved = [two, one];
    target.apply_transfer(&plan, &approved).unwrap();
    let mut reopened = open();
    reopened.apply_transfer(&plan, &approved).unwrap();
    let other = reopened.find("room-other").unwrap();
    assert!(other.members.is_empty());
    assert_eq!(other.messages, waiting().messages);
    assert_eq!(other.threads, waiting().threads);
    assert_eq!(other.reply_mode, "all");
    assert!(reopened.find("room-third").unwrap().members.is_empty());
    reopened
        .change("unrelated", |room| room.name = "Edited".into())
        .unwrap();
    reopened.rollback_transfer(&plan).unwrap();
    let restored = open();
    assert_eq!(&restored.all()[..2], plan.conflicts());
    assert_eq!(restored.find("unrelated").unwrap().name, "Edited");
}

#[test]
fn inspecting_an_archived_journal_never_resumes_requests_or_sweeps_files() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rooms.json");
    let mut pending = waiting();
    pending.messages[0].turns.push(RoomTurn {
        bot: "new".into(),
        state: "asked".into(),
        ..Default::default()
    });
    let mut legacy = serde_json::to_value(source()).unwrap();
    legacy["maxHandoffDepth"] = 3.into();
    legacy.as_object_mut().unwrap().remove("ownerSeen");
    let bytes = serde_json::to_vec(&serde_json::json!([legacy, pending])).unwrap();
    std::fs::write(&file, &bytes).unwrap();
    let attachment = dir
        .path()
        .join(FILES_FOLDER)
        .join("room-other/unlisted/kept.txt");
    std::fs::create_dir_all(attachment.parent().unwrap()).unwrap();
    std::fs::write(&attachment, b"kept").unwrap();
    let mut expected = source();
    expected.owner_seen = Some(expected.last_seq);
    assert_eq!(
        Rooms::export_archived(&file, "room-original").unwrap(),
        expected
    );
    assert!(Rooms::export_archived(&file, "Team").is_err());
    assert!(Rooms::export_archived(&file, "room-other").is_err());
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert_eq!(std::fs::read(attachment).unwrap(), b"kept");
}

#[test]
fn a_parked_source_is_inactive_after_restart_and_keeps_the_room_and_files() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rooms.json");
    let open = || Rooms::new(Some(file.clone()));
    let mut host = open();
    host.add(source());
    host.add(waiting());
    let expected = host.export_room("room-original").unwrap();
    let before = std::fs::read(&file).unwrap();
    let path = dir
        .path()
        .join(FILES_FOLDER)
        .join("room-original/upload/notes.txt");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"notes").unwrap();
    let mut stale = expected.clone();
    stale.messages[1].text.push('!');
    assert!(host.park_source(&stale).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), before);
    host.park_source(&expected).unwrap();
    let mut host = open();
    assert_eq!(host.all(), &[waiting()]);
    assert_eq!(host.snapshots().len(), 1);
    assert!(host.find(&expected.id).is_none());
    assert!(host.export_room(&expected.id).is_err());
    assert_eq!(
        Rooms::export_archived(&file, &expected.id).unwrap(),
        expected
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"notes");
    host.park_source(&expected).unwrap();
    assert!(host.park_source(&stale).is_err());
    assert!(host.restore_source(&stale).is_err());
    assert!(!host.add(expected.clone()));
    host.restore_source(&expected).unwrap();
    open().restore_source(&expected).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert_eq!(std::fs::read(&path).unwrap(), b"notes");
}

#[test]
fn restore_cannot_displace_a_new_membership_or_a_name_taken_while_parked() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rooms.json");
    let mut host = Rooms::new(Some(file.clone()));
    host.add(source());
    host.park_source(&source()).unwrap();
    let mut conflicting = waiting();
    conflicting.members.push("resident".into());
    host.add(conflicting);
    assert!(host.restore_source(&source()).is_err());
    host.change("room-other", |room| {
        room.members.pop();
        room.name = "TEAM".into();
    })
    .unwrap();
    let bytes = std::fs::read(&file).unwrap();
    let mut reopened = Rooms::new(Some(file.clone()));
    assert!(reopened.restore_source(&source()).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert_eq!(
        Rooms::export_archived(&file, "room-original").unwrap(),
        source()
    );
}

#[test]
fn an_identical_room_without_the_matching_receipt_is_never_rolled_back() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rooms.json");
    let open = || Rooms::new(Some(file.clone()));
    let mut target = open();
    let plan = target.plan_transfer(&source(), &mapping(), "new").unwrap();
    let different = target
        .plan_transfer(&source(), &mapping(), "resident")
        .unwrap();
    assert!(!target.transfer_applied(&plan).unwrap());
    target.apply_transfer(&plan, &[]).unwrap();
    assert!(open().transfer_applied(&plan).unwrap());
    assert!(!open().transfer_applied(&different).unwrap());
    assert!(target.rollback_transfer(&different).is_err());
    target.rollback_transfer(&plan).unwrap();
    assert!(!open().transfer_applied(&plan).unwrap());
    target.add(plan.incoming().unwrap());
    let unchanged = std::fs::read(&file).unwrap();
    assert!(!target.transfer_applied(&plan).unwrap());
    assert!(target.rollback_transfer(&plan).is_err());
    assert!(target.apply_transfer(&plan, &[]).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), unchanged);
}

#[test]
fn restart_at_each_cutover_keeps_one_active_owner_and_the_history_of_inactive_members() {
    let from = tempfile::tempdir().unwrap();
    let to = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir().unwrap();
    let origin = || Rooms::new(Some(from.path().join("rooms.json")));
    let peer = || Rooms::new(Some(to.path().join("rooms.json")));
    let mut full = source();
    // Both bots already participated. Retiring the former leader must not
    // reattribute their answers, chats or reviews to the successor.
    full.members.push("new".into());
    full.threads.insert("new".into(), "successor".into());
    full.reply_mode = "bot:old".into();
    origin().add(full.clone());
    peer().add(waiting());
    let mut active = full.clone();
    active.members.retain(|id| id != "old");
    let identity = active
        .members
        .iter()
        .map(|id| (id.clone(), id.clone()))
        .collect();
    let plan = peer().plan_transfer(&active, &identity, "new").unwrap();
    plan.stage(stage.path()).unwrap();
    let owners = || [origin(), peer()].map(|journal| journal.find(&full.id).is_some());
    assert_eq!(owners(), [true, false]);
    origin().park_source(&full).unwrap();
    assert_eq!(owners(), [false, false]);
    let staged = RoomTransfer::staged(stage.path()).unwrap();
    assert!(!peer().transfer_applied(&staged).unwrap());
    assert!(peer().apply_transfer(&staged, &[]).is_err());
    assert_eq!(owners(), [false, false]);
    peer()
        .apply_transfer(&staged, &["room-other".into()])
        .unwrap();
    assert_eq!(owners(), [false, true]);
    assert!(peer().transfer_applied(&staged).unwrap());
    active.reply_mode = "bot:new".into();
    assert_eq!(peer().export_room(&full.id).unwrap(), active);
    peer().rollback_transfer(&staged).unwrap();
    assert_eq!(owners(), [false, false]);
    origin().restore_source(&full).unwrap();
    assert_eq!(owners(), [true, false]);
    assert_eq!(origin().export_room(&full.id).unwrap(), full);
    assert_eq!(peer().all(), &[waiting()]);
}

#[test]
fn an_older_writer_can_append_a_group_after_the_private_row() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rooms.json");
    let open = || Rooms::new(Some(file.clone()));
    let mut host = open();
    host.add(source());
    host.park_source(&source()).unwrap();
    // Since v0.18.48 a pre-transfer writer preserves unreadable rows in
    // place and inserts a newly created group after them.
    let mut saved: Vec<Box<RawValue>> =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let hidden: RoomRecord = serde_json::from_str(saved[0].get()).unwrap();
    assert!(hidden.id.is_empty() && hidden.name.is_empty());
    saved.push(serde_json::value::to_raw_value(&waiting()).unwrap());
    std::fs::write(&file, serde_json::to_vec(&saved).unwrap()).unwrap();
    let mut reopened = open();
    assert_eq!(reopened.all(), &[waiting()]);
    reopened.restore_source(&source()).unwrap();
    assert_eq!(open().all(), &[source(), waiting()]);
}

#[test]
fn a_downgrade_that_loses_the_private_row_cannot_silently_reactivate_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rooms.json");
    let mut host = Rooms::new(Some(file.clone()));
    host.add(source());
    let original = host.export_room("room-original").unwrap();
    // The service retains the complete source separately before parking.
    let archive = tempfile::tempdir().unwrap();
    let copy = archive.path().join("rooms.json");
    std::fs::copy(&file, &copy).unwrap();
    host.park_source(&original).unwrap();
    // v0.18.47 writes back only the rows it understood.
    let saved = serde_json::to_vec(&[waiting()]).unwrap();
    std::fs::write(&file, &saved).unwrap();
    let mut reopened = Rooms::new(Some(file.clone()));
    assert!(reopened.park_source(&original).is_err());
    assert!(reopened.restore_source(&original).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), saved);
    assert_eq!(
        Rooms::export_archived(&copy, &original.id).unwrap(),
        original
    );
}

#[test]
fn five_role_changes_between_existing_members_keep_all_twelve_histories_distinct() {
    let from = tempfile::tempdir().unwrap();
    let to = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir().unwrap();
    let origin = || Rooms::new(Some(from.path().join("rooms.json")));
    let peer = || Rooms::new(Some(to.path().join("rooms.json")));
    let mut full = RoomRecord {
        id: "room-team".into(),
        name: "Team".into(),
        reply_mode: "bot:west-0".into(),
        owner_seen: Some(5),
        ..Default::default()
    };
    for device in ["west", "east"] {
        let name = |i| {
            if i < 5 {
                format!("Shared {i}")
            } else {
                format!("Only {device}")
            }
        };
        for i in 0..6 {
            let id = format!("{device}-{i}");
            let next = (i + 1) % 6;
            let seq = full.post(RoomMessage {
                id: format!("post-{id}"),
                name: name(i),
                author: id.clone(),
                text: format!("From {id}"),
                root: 1,
                turns: vec![RoomTurn {
                    bot: format!("{device}-{next}"),
                    name: name(next),
                    state: "replied".into(),
                    delivered: true,
                    ..Default::default()
                }],
                ..Default::default()
            });
            full.seen.insert(id.clone(), seq);
            full.threads.insert(id.clone(), format!("chat-{id}"));
            full.reviews.insert(
                id.clone(),
                MemberReviews {
                    lead: format!("{device}-0"),
                    items: BTreeMap::from([(
                        "shared-item".into(),
                        ItemReviews {
                            last: seq,
                            sent: vec![seq],
                        },
                    )]),
                },
            );
            full.members.push(id);
        }
    }
    assert!(origin().add(full.clone()));
    let roles: BTreeMap<_, _> = (0..5)
        .map(|i| (format!("west-{i}"), format!("east-{i}")))
        .collect();
    let identity = |room: &RoomRecord| {
        room.members
            .iter()
            .map(|id| (id.clone(), id.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    let mut merged = identity(&full);
    merged.extend(roles.clone());
    assert!(peer().plan_transfer(&full, &merged, "east-0").is_err());
    assert!(peer().all().is_empty());

    // The service has confirmed the five roles. Only the active roster
    // changes. Nobody is invited and no historical bot id is substituted.
    let mut active = full.clone();
    active.members.retain(|id| !roles.contains_key(id));
    let plan = peer()
        .plan_transfer(&active, &identity(&active), "east-0")
        .unwrap();
    assert!(plan.conflicts().is_empty());
    plan.stage(stage.path()).unwrap();
    origin().park_source(&full).unwrap();
    let staged = RoomTransfer::staged(stage.path()).unwrap();
    peer().apply_transfer(&staged, &[]).unwrap();
    peer().apply_transfer(&staged, &[]).unwrap();
    assert!(origin().all().is_empty());
    assert_eq!(peer().all().len(), 1);
    let kept = peer().export_room(&full.id).unwrap();
    assert_eq!(
        kept.members,
        [
            "west-5", "east-0", "east-1", "east-2", "east-3", "east-4", "east-5"
        ]
    );
    assert_eq!(kept.reply_mode, "bot:east-0");
    assert_eq!(kept.messages, full.messages);
    assert_eq!(kept.owner_seen, full.owner_seen);
    assert_eq!(kept.seen, full.seen);
    assert_eq!(kept.threads, full.threads);
    assert_eq!(kept.reviews, full.reviews);
    for (before, after) in roles {
        assert_ne!(kept.seen[&before], kept.seen[&after]);
        assert_ne!(kept.threads[&before], kept.threads[&after]);
        assert_ne!(kept.reviews[&before], kept.reviews[&after]);
    }
    peer().rollback_transfer(&staged).unwrap();
    origin().restore_source(&full).unwrap();
    assert_eq!(origin().all(), &[full]);
    assert!(peer().all().is_empty());
}
