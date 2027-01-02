use super::*;
use crate::agent::BackendId;
use crate::routines::sidebar_projects::Listed;

fn open(dir: &Path) -> Bots {
    Bots::new(Some(dir.join("bots.json")))
}
fn rooms(dir: &Path) -> Rooms {
    Rooms::new(Some(dir.join("rooms.json")))
}
fn legacy_ledger(dir: &Path, claim: &Claim) {
    let file = dir.join("bot-ownership.json");
    let mut old: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    old[&claim.operation]
        .as_object_mut()
        .unwrap()
        .remove("registered")
        .unwrap();
    std::fs::write(file, serde_json::to_vec(&old).unwrap()).unwrap();
}

fn bot(id: &str, root: &Path) -> BotRecord {
    let dir = root.join(id);
    std::fs::create_dir(&dir).unwrap();
    BotRecord {
        id: id.into(),
        name: format!("bot-{id}"),
        folder: dir.to_str().unwrap().to_owned(),
        reach: vec!["target".into()],
        all_paired: Some(false),
        paused: id == "idle",
        home: Some(format!("private-{id}")),
        sessions: vec![format!("private-{id}")],
        kickoff: Some("private-kickoff".into()),
        first_run: true,
        ..Default::default()
    }
}

#[test]
fn registration_moves_five_only_after_room_receipt_or_restores_on_cancel() {
    for abort in [true, false] {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let (a, b) = (source.path(), target.path());
        let ids = [
            "lead", "idle", "third", "fourth", "fifth", "desk", "resident",
        ];
        let mapping: BTreeMap<_, _> = ids.iter().map(|id| (id, id)).collect();
        let plan:Plan=decode(json!({"id":"room","mapping":mapping,"target":"target","leader":"lead","paused":["idle"],"release":[],"moveBots":&ids[..5]})).unwrap();
        let room = RoomRecord {
            id: "room".into(),
            name: "Team".into(),
            owner_seen: Some(0),
            members: ids.iter().map(|id| id.to_string()).collect(),
            reply_mode: "bot:lead".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            ..Default::default()
        };
        plan.check(&room.members).unwrap();
        let from = claim(&plan, "target", &"1".repeat(64), &"2".repeat(64));
        let to = claim(&plan, "source", &from.operation, &from.digest);
        let mut registry = open(a);
        let mut received = Vec::new();
        for id in &ids[..5] {
            let original = bot(id, a);
            let row = portable(
                &original,
                true,
                &json!({"backend":BackendId::Omp,"modelId":"sample-model"}),
                BTreeSet::from(["server".into()]),
                BTreeMap::new(),
                &Default::default(),
            )
            .unwrap();
            assert!(!json!(row).to_string().contains("private-"));
            let next =
                incoming(id, &row, &plan, "source", &b.join(id), &Listed::default()).unwrap();
            assert!(next.home.is_none() && next.sessions.is_empty() && next.workers.is_empty());
            assert!(!next.first_run && next.kickoff.is_none());
            assert_eq!(next.reach, ["source"]);
            assert_eq!(next.paused, original.paused);
            assert_eq!(next.id, original.id);
            received.push(next);
            registry.add_checked(original).unwrap();
        }
        registry.add_checked(bot("desk", a)).unwrap();
        open(b).add_checked(bot("resident", b)).unwrap();
        let original = registry.all().to_vec();
        assert!(rooms(a).add(room.clone()));
        let staged = rooms(b)
            .plan_transfer(&room, &plan.mapping, &plan.leader)
            .unwrap();
        let store = Store::new(Some(&b.join("test.db")));
        let saved = Receipt {
            workers: vec![],
            binding: None,
            digest: to.digest.clone(),
            expected: "expected".into(),
            phase: Decision::Installing,
            registry: Some(Pending {
                claim: to.clone(),
                records: received.clone(),
            }),
        };
        store.save("move.json", &saved).unwrap();
        let restored: Receipt = store.load("move.json").unwrap().unwrap();
        let pending = restored.registry.unwrap();
        assert!(
            pending
                .reserve(&open(b), "unrelated", &to.operation, &to.digest, &staged)
                .is_err()
        );
        assert!(
            pending
                .reserve(&open(b), "source", &to.operation, &"9".repeat(64), &staged)
                .is_err()
        );
        pending
            .reserve(&open(b), "source", &to.operation, &to.digest, &staged)
            .unwrap();
        assert_eq!(pending.records, received);
        assert!(
            publish(
                &mut open(b),
                &to,
                &received,
                publication_applied(&rooms(b), &staged).unwrap(),
                &staged,
                |_| panic!()
            )
            .is_err()
        );
        rooms(a).park_source(&room).unwrap();
        for _ in 0..2 {
            seal(&mut open(a), &from).unwrap();
            assert!(sealed(&open(a), &from).unwrap());
            assert_eq!(open(a).all()[0].id, "desk");
            assert_eq!(open(b).all().len(), 1);
        }
        if abort {
            pending
                .cancel(&open(b), "source", &to.operation, &to.digest, &staged)
                .unwrap();
            assert!(
                pending
                    .reserve(&open(b), "source", &to.operation, &to.digest, &staged)
                    .is_err()
            );
            for _ in 0..2 {
                restore(&mut open(a), &from, || {
                    rooms(a).restore_source(&room).map_err(Fail::other)
                })
                .unwrap();
            }
            assert!(Ledger::decide(b, &to, Ownership::Active).is_err());
            assert!(seal(&mut open(a), &from).is_err());
            assert_eq!(rooms(a).export_room(&room.id).unwrap(), room);
            for old in &original {
                assert_eq!(open(a).find(&old.id), Some(old));
            }
            legacy_ledger(a, &from);
            let edited = open(a).change("lead", |bot| bot.paused = true).unwrap();
            restore(&mut open(a), &from, || Ok(())).unwrap();
            assert_eq!(open(a).find("lead"), Some(&edited));
            legacy_ledger(a, &from);
            for id in &from.bots {
                open(a).remove(id).unwrap().unwrap();
                assert!(restore(&mut open(a), &from, || panic!()).is_err());
                assert!(open(a).find(id).is_none());
            }
        } else {
            rooms(b).apply_transfer(&staged, &[]).unwrap();
            assert!(publish(&mut open(b), &to, &received, true, &staged, |_| panic!()).is_err());
            assert!(Ledger::load(b).unwrap().blocked("lead"));
            for bot in &mut received {
                let folder = Path::new(&bot.folder);
                std::fs::create_dir(folder).unwrap();
                bot.folder_identity = Some(crate::fs::disk::directory_identity(folder).unwrap());
            }
            // Crash after bots.json but before recording registration. The
            // entire batch stays hidden and retry must keep its original cursor.
            let receipt = momo_base::sha256_hex(&serde_json::to_vec(&to).unwrap());
            install_registration(&mut open(b), &to, &received, &receipt, &mut |_| {
                assert!(!Ledger::load(b).unwrap().blocked("lead"));
                17
            })
            .unwrap();
            assert_eq!(open(b).fenced_records(&to).len(), received.len());
            assert!(open(b).remove("lead").unwrap().is_none());
            for event in [19, 22] {
                publish(
                    &mut open(b),
                    &to,
                    &received,
                    publication_applied(&rooms(b), &staged).unwrap(),
                    &staged,
                    |_| {
                        assert!(!Ledger::load(b).unwrap().blocked("lead"));
                        event
                    },
                )
                .unwrap();
                for id in &to.bots {
                    assert_eq!(open(b).find(id).unwrap().items_seen, 17);
                }
                assert_eq!(
                    rooms(b).export_room(&room.id).unwrap().members,
                    room.members
                );
                assert_eq!(open(b).all().len(), 6);
                assert!(open(b).find("idle").unwrap().paused);
                assert!(open(a).find("lead").is_none());
                assert!(rooms(a).find("room").is_none());
                assert!(Ledger::decide(b, &to, Ownership::Cancelled).is_err());
            }
            // Completed moves from before the batch marker stay visible.
            legacy_ledger(b, &to);
            assert_eq!(open(b).all().len(), 6);
            // Existing IDs alone cannot attest to registration by this transfer.
            open(b)
                .change("lead", |bot| bot.ownership_receipt = None)
                .unwrap();
            assert!(publish(&mut open(b), &to, &received, true, &staged, |_| panic!()).is_err());
            assert!(open(b).find("lead").unwrap().ownership_receipt.is_none());
            // Legacy Active also cannot distinguish all deleted from never installed.
            for id in &to.bots {
                open(b).remove(id).unwrap().unwrap();
            }
            assert!(publish(&mut open(b), &to, &received, true, &staged, |_| 23).is_err());
            assert_eq!(open(b).all().len(), 1);
        }
    }
}

#[test]
fn sealed_source_preserves_history_through_unrelated_saves_retry_and_cancel() {
    for retry in [false, true] {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let (a, b) = (source.path(), target.path());
        let mut registry = open(a);
        let mut originals = Vec::new();
        for id in ["lead", "idle", "third", "fourth", "fifth"] {
            let mut record = bot(id, a);
            let chat = format!("room-{id}");
            record.room_chats.push(chat.clone());
            record.sessions.push(chat);
            record.items_seen = 31;
            registry.add_checked(record.clone()).unwrap();
            originals.push(record);
        }
        registry.add_checked(bot("desk", a)).unwrap();
        let from = Claim {
            operation: "3".repeat(64),
            digest: "4".repeat(64),
            peer: "target".into(),
            bots: originals.iter().map(|r| r.id.clone()).collect(),
            room: "team".into(),
        };
        let to = Claim {
            peer: "source".into(),
            ..from.clone()
        };
        Ledger::decide(b, &to, Ownership::Reserved).unwrap();
        registry.fail_writes = true;
        assert!(seal(&mut registry, &from).is_err());
        assert!(!sealed(&registry, &from).unwrap());
        drop(registry);
        // A save by the sixth bot must not drop the five hidden records.
        let mut live = open(a);
        live.change("desk", |bot| bot.items_seen = 73).unwrap();
        drop(live);
        assert_eq!(open(a).fenced_records(&from), originals);
        assert_eq!(open(a).all().len(), 1);
        assert_eq!(open(a).parked_records(&from).unwrap(), originals);
        if retry {
            seal(&mut open(a), &from).unwrap();
            assert!(sealed(&open(a), &from).unwrap());
        }
        Ledger::decide(b, &to, Ownership::Cancelled).unwrap();
        for _ in 0..2 {
            restore(&mut open(a), &from, || Ok(())).unwrap();
            assert!(Ledger::decide(b, &to, Ownership::Active).is_err());
            let restored = open(a);
            assert_eq!(restored.all().len(), 6);
            assert_eq!(restored.find("desk").unwrap().items_seen, 73);
            for old in &originals {
                assert_eq!(restored.find(&old.id), Some(old));
                assert!(open(b).find(&old.id).is_none());
            }
        }
    }
}
