use super::super::*;
use super::*;
use crate::ipc::Caller;
use serde_json::json;
use std::io::Write;
use tempfile::TempDir;

fn setup() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::new(&dir.path().canonicalize().unwrap());
    store.space = |_| Some((1 << 30, 4 << 30));
    (dir, store)
}

fn desktop() -> Caller {
    serde_json::from_value(json!({"key":"w1","window":1,"nativeWindow":true})).unwrap()
}

const ID: &str = "transfer-1";
fn request(cmd: Command) -> Request {
    Request {
        id: ID.into(),
        command: cmd,
    }
}
fn begin(offer: &Offer) -> Request {
    request(Command::Begin {
        offer: offer.clone(),
    })
}
fn resume(offer: &Offer) -> Request {
    request(Command::Resume {
        offer: offer.clone(),
    })
}
fn part(offset: u64, data: &[u8]) -> Request {
    request(Command::Part {
        offset,
        data_base64: STANDARD.encode(data),
        sha256: crate::sha256_hex(data),
    })
}
async fn receive(store: &Store, req: Request) -> Result<Reply, Refusal> {
    store.receive("peer", "room", req).await
}

async fn fixture() -> (Offer, Vec<u8>) {
    use tokio::io::AsyncReadExt;
    let source = tempfile::tempdir().unwrap();
    fs::create_dir(source.path().join("src")).unwrap();
    fs::write(source.path().join("src/file"), b"data").unwrap();
    fs::write(source.path().join("src/.env"), b"fixture").unwrap();
    let mut packed = Selection::scan(
        source.path().canonicalize().unwrap(),
        vec!["src".into()],
        Default::default(),
        ID.into(),
        "room".into(),
    )
    .await
    .unwrap()
    .pack()
    .await
    .unwrap();
    let mut bytes = Vec::new();
    packed.archive.read_to_end(&mut bytes).await.unwrap();
    (packed.offer, bytes)
}

#[test]
fn a_guarded_slot_allows_profile_saves_and_keeps_both_directories_in_place() {
    let (_profile, store) = setup();
    let profile = store.root.parent().unwrap();
    let prefs = profile.join("prefs.json");
    fs::write(&prefs, b"{}").unwrap();
    let _root = store.init().unwrap();
    let dir = store.root.join(key("peer", "room", ID).unwrap());
    let _guard = directory(&dir).unwrap().for_receipts().unwrap();
    let _slot = lock(&dir).unwrap();
    let next = br#"{"locale":"en"}"#;
    tree::write_json::<serde_json::Value>(&prefs, next, |_| Ok(())).unwrap();
    assert_eq!(fs::read(&prefs).unwrap(), next);
    #[cfg(windows)]
    {
        assert!(fs::rename(&store.root, profile.join("moved-root")).is_err());
        assert!(fs::rename(&dir, store.root.join("moved-slot")).is_err());
    }
}

#[test]
fn receipt_replacement_keeps_the_slot_pinned_even_while_another_caller_waits() {
    let (_profile, store) = setup();
    let _root = store.init().unwrap();
    let dir = store.root.join(key("peer", "room", ID).unwrap());
    let state = dir.join(STATE);
    {
        let _guard = directory(&dir).unwrap().for_receipts().unwrap();
        #[cfg(windows)]
        {
            // Even before a receipt exists, the directory cannot become empty.
            assert!(dir.join(LOCK).is_file());
            assert!(fs::rename(dir.join(LOCK), dir.join("moved")).is_err());
            assert!(fs::rename(&dir, store.root.join("moved")).is_err());
        }
        let _slot = lock(&dir).unwrap();
        durable(&state, b"first").unwrap();
        // A second caller opens the guard before it waits for the slot lock.
        let _waiting = Dir::open(&dir).unwrap().for_receipts().unwrap();
        durable(&state, b"next").unwrap();
        assert_eq!(fs::read(&state).unwrap(), b"next");
    }
    // A disk-full retry must protect its own publication after both guards drop.
    durable(&state, DELETED).unwrap();
    assert_eq!(fs::read(state).unwrap(), DELETED);
}

#[tokio::test]
async fn cancel_between_slot_creation_and_first_receipt_discards_the_transfer() {
    let (_profile, store) = setup();
    let (offer, _) = fixture().await;
    let key = key("peer", "room", ID).unwrap();
    let dir = store.slot(&key);
    // Pause Begin after mkdir but before it takes the slot lock.
    let _root = store.init().unwrap();
    let admission = lock(&store.root).unwrap();
    let _guard = directory(&dir).unwrap().for_receipts().unwrap();
    assert!(!dir.join(STATE).exists());

    let cancelled = store.apply(&key, request(Command::Cancel), |root| {
        // Finish Begin exactly when Cancel would wait for admission.
        {
            let _slot = lock(&dir)?;
            Receipt::new(&offer).save(&dir)?;
        }
        drop(admission);
        lock(root)
    });
    assert_eq!(cancelled, Ok(Reply::Cancelled));
    assert!(matches!(
        Receipt::load(&dir).unwrap().unwrap().status,
        Status::Cancelled
    ));
    assert_eq!(receive(&store, begin(&offer)).await, Ok(Reply::Cancelled));
    assert!(!dir.join(PAYLOAD).exists());
    assert!(!dir.join(ARCHIVE).exists());
}

#[tokio::test]
async fn disk_admission_includes_other_peers_across_reopen_and_releases_on_cancel() {
    let (_dir, mut store) = setup();
    let (offer, _) = fixture().await;
    store.space = |_| None;
    assert_eq!(
        receive(&store, begin(&offer)).await,
        Err(Refusal::SpaceUnknown)
    );
    store.space = |_| Some((0, 1 << 30));
    assert!(matches!(
        receive(&store, begin(&offer)).await,
        Err(Refusal::InsufficientSpace { available: 0, .. })
    ));
    store.space = |_| Some(((512 << 20) + 100_000, 1 << 30));
    let (a, b) = tokio::join!(
        receive(&store, begin(&offer)),
        store.receive("other", "room", begin(&offer))
    );
    let (winner, loser, error) = if a.is_ok() {
        ("peer", "other", b)
    } else {
        ("other", "peer", a)
    };
    assert!(matches!(error, Err(Refusal::InsufficientSpace { .. })));
    let mut reopened = Store::new(store.root.parent().unwrap());
    reopened.space = store.space;
    assert!(matches!(
        reopened.receive(loser, "room", begin(&offer)).await,
        Err(Refusal::InsufficientSpace { .. })
    ));
    assert_eq!(
        reopened
            .receive(winner, "room", request(Command::Cancel))
            .await,
        Ok(Reply::Cancelled)
    );
    assert_eq!(
        reopened.receive(loser, "room", begin(&offer)).await,
        Ok(Reply::Ready { received: 0 })
    );
}

#[tokio::test]
async fn duplicate_parts_crash_tail_resume_and_lost_finish_are_idempotent() {
    let (_dir, store) = setup();
    let (offer, bytes) = fixture().await;
    assert_eq!(
        receive(&store, resume(&offer)).await,
        Err(Refusal::RestartRequired)
    );
    assert_eq!(
        receive(&store, begin(&offer)).await,
        Ok(Reply::Ready { received: 0 })
    );
    assert_eq!(
        receive(&store, part(5, &bytes[5..])).await,
        Err(Refusal::OutOfOrder { expected: 0 })
    );
    let mut corrupt = part(0, &bytes[..5]);
    if let Command::Part { sha256, .. } = &mut corrupt.command {
        *sha256 = crate::sha256_hex(b"other")
    }
    assert_eq!(receive(&store, corrupt).await, Err(Refusal::Integrity));
    for req in [part(0, &bytes[..5]), part(0, &bytes[..5]), begin(&offer)] {
        assert_eq!(receive(&store, req).await, Ok(Reply::Ready { received: 5 }));
    }
    assert_eq!(
        receive(&store, part(0, b"other")).await,
        Err(Refusal::Integrity)
    );
    assert_eq!(
        receive(&store, request(Command::Finish)).await,
        Err(Refusal::OutOfOrder { expected: 5 })
    );
    let items = store.list(&desktop()).await.unwrap();
    assert!(
        items
            .iter()
            .any(|item| item.status == StoredStatus::Incoming)
    );
    assert!(items.iter().all(|item| item.directory.is_none()));
    assert!(store.delivered("peer", "room", ID).await.is_err());
    let mut changed = offer.clone();
    changed.omitted.links += 1;
    assert_eq!(
        receive(&store, resume(&changed)).await,
        Err(Refusal::Integrity)
    );
    let dir = store.root.join(key("peer", "room", ID).unwrap());
    let archive = dir.join(ARCHIVE);
    File::options()
        .append(true)
        .open(&archive)
        .unwrap()
        .write_all(b"uncommitted")
        .unwrap();
    let mut reopened = Store::new(store.root.parent().unwrap());
    reopened.space = store.space;
    drop(store);
    assert_eq!(
        receive(&reopened, resume(&offer)).await,
        Ok(Reply::Ready { received: 5 })
    );
    assert_eq!(fs::metadata(&archive).unwrap().len(), 5);
    assert_eq!(
        receive(&reopened, part(5, &bytes[5..])).await,
        Ok(Reply::Ready {
            received: offer.archive_bytes
        })
    );
    let complete = Reply::Complete {
        sha256: offer.sha256.clone(),
        omitted: offer.omitted,
    };
    for req in [
        request(Command::Finish),
        request(Command::Finish),
        begin(&offer),
        resume(&offer),
        request(Command::Cancel),
    ] {
        assert_eq!(receive(&reopened, req).await, Ok(complete.clone()));
    }
    assert!(!archive.exists());
    assert_eq!(
        receive(&reopened, begin(&changed)).await,
        Err(Refusal::Integrity)
    );
    let landed = reopened.delivered("peer", "room", ID).await.unwrap();
    assert_eq!(
        fs::read(landed.directory.join("src/file")).unwrap(),
        b"data"
    );
    assert!(!landed.directory.join("src/.env").exists());
    assert_eq!(landed.totals.bytes, 4);
    let items = reopened.list(&desktop()).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].key, landed.key);
    assert_eq!(items[0].stored_bytes, landed.totals.bytes);
    assert_eq!(items[0].directory.as_ref(), Some(&landed.directory));
}

#[tokio::test]
async fn cancel_is_scoped_and_never_publishes_a_corrupt_archive() {
    let (_dir, store) = setup();
    let (offer, mut bytes) = fixture().await;
    for dest in ["room", "different"] {
        store.receive("peer", dest, begin(&offer)).await.unwrap();
    }
    bytes[0] ^= 1;
    receive(&store, part(0, &bytes)).await.unwrap();
    assert_eq!(
        receive(&store, request(Command::Finish)).await,
        Err(Refusal::Integrity)
    );
    let items = store.list(&desktop()).await.unwrap();
    assert!(
        items
            .iter()
            .any(|item| item.status == StoredStatus::Extracting)
    );
    assert!(items.iter().all(|item| item.directory.is_none()));
    assert_eq!(
        store
            .receive("other", "room", request(Command::Cancel))
            .await,
        Err(Refusal::RestartRequired)
    );
    for req in [
        request(Command::Cancel),
        request(Command::Cancel),
        begin(&offer),
    ] {
        assert_eq!(receive(&store, req).await, Ok(Reply::Cancelled));
    }
    assert!(
        !store
            .root
            .join(key("peer", "room", ID).unwrap())
            .join(ARCHIVE)
            .exists()
    );
    assert_eq!(
        store.receive("peer", "different", resume(&offer)).await,
        Ok(Reply::Ready { received: 0 })
    );
}

#[tokio::test]
async fn owner_only_inventory_and_deletion_leave_a_replay_fence() {
    let (_dir, store) = setup();
    let (offer, bytes) = fixture().await;
    for req in [begin(&offer), part(0, &bytes), request(Command::Finish)] {
        receive(&store, req).await.unwrap();
    }
    let reopened = Store::new(store.root.parent().unwrap());
    let item = reopened.list(&desktop()).await.unwrap().pop().unwrap();
    let mut remote = desktop();
    remote.conn_id = Some("peer".into());
    let mut bot = desktop();
    bot.native_window = Some(false);
    for caller in [remote, bot] {
        assert_eq!(reopened.list(&caller).await, Err(Refusal::AccessDenied));
        assert_eq!(
            reopened.delete(&caller, &item.key).await,
            Err(Refusal::AccessDenied)
        );
    }
    assert_eq!(
        reopened.delete(&desktop(), "../").await,
        Err(Refusal::UnsafePath)
    );
    let directory = item.directory.unwrap();
    assert!(directory.is_dir());
    for _ in 0..2 {
        reopened.delete(&desktop(), &item.key).await.unwrap()
    }
    assert!(!directory.exists());
    assert_eq!(
        receive(&store, begin(&offer)).await,
        Err(Refusal::Cancelled)
    );
    assert!(store.list(&desktop()).await.unwrap().is_empty());
}

#[tokio::test]
async fn recover_only_a_recorded_unfinished_extraction() {
    let (_dir, store) = setup();
    let (offer, bytes) = fixture().await;
    for req in [begin(&offer), part(0, &bytes)] {
        receive(&store, req).await.unwrap();
    }
    let dir = store.root.join(key("peer", "room", ID).unwrap());
    let staging = dir.join(PAYLOAD);
    fs::create_dir(&staging).unwrap();
    let existing = staging.join("keep");
    fs::write(&existing, b"old").unwrap();
    assert_eq!(
        receive(&store, request(Command::Finish)).await,
        Err(Refusal::UnsafePath)
    );
    assert_eq!(fs::read(&existing).unwrap(), b"old");
    Receipt {
        offer: offer.clone(),
        status: Status::Extracting,
        contents: None,
    }
    .save(&dir)
    .unwrap();
    let item = store.list(&desktop()).await.unwrap().pop().unwrap();
    assert_eq!(item.status, StoredStatus::Extracting);
    assert_eq!(item.stored_bytes, offer.archive_bytes + 3);
    assert!(item.directory.is_none());
    assert_eq!(
        receive(&store, request(Command::Finish)).await,
        Ok(Reply::Complete {
            sha256: offer.sha256,
            omitted: offer.omitted
        })
    );
    assert!(!existing.exists());
    assert_eq!(fs::read(staging.join("src/file")).unwrap(), b"data");
}

#[tokio::test]
async fn a_linked_store_or_replaced_partial_cannot_redirect_a_write() {
    let (_dir, store) = setup();
    let (offer, bytes) = fixture().await;
    let elsewhere = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(elsewhere.path(), &store.root).unwrap();
    #[cfg(windows)]
    crate::sys::junction(elsewhere.path(), &store.root).unwrap();
    assert!(receive(&store, begin(&offer)).await.is_err());
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    let (_other, store) = setup();
    receive(&store, begin(&offer)).await.unwrap();
    let outside = elsewhere.path().join("outside");
    fs::write(&outside, b"original").unwrap();
    fs::hard_link(
        &outside,
        store
            .root
            .join(key("peer", "room", ID).unwrap())
            .join(ARCHIVE),
    )
    .unwrap();
    assert_eq!(receive(&store, part(0, &bytes)).await, Err(Refusal::Link));
    assert_eq!(fs::read(outside).unwrap(), b"original");
}

#[tokio::test]
async fn owner_can_reclaim_an_abandoned_prefix_and_its_reservation() {
    let (_dir, mut store) = setup();
    let (offer, bytes) = fixture().await;
    store.space = |_| Some(((512 << 20) + 100_000, 1 << 30));
    receive(&store, begin(&offer)).await.unwrap();
    receive(&store, part(0, &bytes[..5])).await.unwrap();
    let mut reopened = Store::new(store.root.parent().unwrap());
    reopened.space = store.space;
    let item = reopened.list(&desktop()).await.unwrap().pop().unwrap();
    assert_eq!(item.status, StoredStatus::Incoming);
    assert!(item.directory.is_none());
    assert_eq!(item.stored_bytes, 5);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(store.root.join(&item.key).join(ARCHIVE)).unwrap();
        assert_eq!(item.disk_bytes, m.blocks() * 512);
    }
    #[cfg(windows)]
    assert_eq!(item.disk_bytes, 5);
    assert_eq!(
        item.reserved_bytes,
        Receipt::new(&offer).remaining().unwrap() - 5
    );
    assert!(matches!(
        reopened.receive("other", "room", begin(&offer)).await,
        Err(Refusal::InsufficientSpace { .. })
    ));
    let mut bot = desktop();
    bot.native_window = Some(false);
    assert_eq!(
        reopened.delete(&bot, &item.key).await,
        Err(Refusal::AccessDenied)
    );
    reopened.delete(&desktop(), &item.key).await.unwrap();
    assert!(!store.root.join(&item.key).join(ARCHIVE).exists());
    assert!(store.list(&desktop()).await.unwrap().is_empty());
    for req in [part(5, &bytes[5..]), resume(&offer), begin(&offer)] {
        assert_eq!(receive(&store, req).await, Err(Refusal::Cancelled));
    }
    assert_eq!(
        store.receive("other", "room", begin(&offer)).await,
        Ok(Reply::Ready { received: 0 })
    );
}

#[tokio::test]
async fn damage_and_a_moved_payload_are_local_to_their_slots() {
    let (profile, mut store) = setup();
    let (offer, bytes) = fixture().await;
    for peer in ["missing", "good", "broken"] {
        for req in [begin(&offer), part(0, &bytes), request(Command::Finish)] {
            store.receive(peer, "room", req).await.unwrap();
        }
    }
    let slot = |peer| key(peer, "room", ID).unwrap();
    let moved = profile.path().join("moved");
    fs::rename(store.root.join(slot("missing")).join(PAYLOAD), &moved).unwrap();
    fs::write(store.root.join(slot("broken")).join(STATE), b"{").unwrap();
    let items = store.list(&desktop()).await.unwrap();
    assert_eq!(items.len(), 3);
    let find = |peer| items.iter().find(|item| item.key == slot(peer)).unwrap();
    assert_eq!(find("good").status, StoredStatus::Complete);
    assert_eq!(find("missing").status, StoredStatus::Missing);
    assert_eq!(find("broken").status, StoredStatus::Corrupt);
    assert_eq!(find("broken").stored_bytes, 4);
    assert_eq!(find("broken").reserved_bytes, 0);
    store.space = |_| Some(((512 << 20) + 100_000, 1 << 30));
    assert_eq!(
        receive(&store, begin(&offer)).await,
        Ok(Reply::Ready { received: 0 })
    );
    for peer in ["missing", "broken"] {
        store.delete(&desktop(), &slot(peer)).await.unwrap();
        assert_eq!(
            store.receive(peer, "room", begin(&offer)).await,
            Err(Refusal::Cancelled)
        );
    }
    // Interrupted delete after the receipt was fenced: the owner can retry
    // cleanup, but the sender cannot resume or re-create the transfer.
    let stale = store.root.join(slot("broken")).join(ARCHIVE);
    fs::write(&stale, b"leftover").unwrap();
    assert!(
        store
            .list(&desktop())
            .await
            .unwrap()
            .iter()
            .any(|i| i.key == slot("broken") && i.stored_bytes == 8)
    );
    store.delete(&desktop(), &slot("broken")).await.unwrap();
    assert!(!stale.exists());
    assert_eq!(fs::read(moved.join("src/file")).unwrap(), b"data");
    assert!(store.delivered("good", "room", ID).await.is_ok());
    assert_eq!(store.list(&desktop()).await.unwrap().len(), 2);
}

#[tokio::test]
async fn interrupted_owner_delete_keeps_payload_visible_only_for_explicit_cleanup() {
    let (_profile, store) = setup();
    let (offer, bytes) = fixture().await;
    for (peer, legacy) in [("old", true), ("current", false)] {
        for req in [begin(&offer), part(0, &bytes), request(Command::Finish)] {
            store.receive(peer, "room", req).await.unwrap();
        }
        let landed = store.delivered(peer, "room", ID).await.unwrap();
        let dir = store.root.join(&landed.key);
        // Simulate exit after the durable fence but before the first unlink.
        if legacy {
            Receipt {
                offer: offer.clone(),
                status: Status::Deleted,
                contents: None,
            }
            .save(&dir)
            .unwrap();
        } else {
            durable(&dir.join(STATE), DELETED).unwrap();
        }
        let reopened = Store::new(store.root.parent().unwrap());
        let items = reopened.list(&desktop()).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].status, StoredStatus::CleanupPending);
        assert_eq!(items[0].key, landed.key);
        assert_eq!(items[0].stored_bytes, 4);
        assert_eq!(items[0].reserved_bytes, 0);
        assert!(items[0].directory.is_none());
        assert!(reopened.delivered(peer, "room", ID).await.is_err());
        for req in [
            begin(&offer),
            request(Command::Finish),
            request(Command::Cancel),
        ] {
            assert_eq!(
                reopened.receive(peer, "room", req).await,
                Err(Refusal::Cancelled)
            );
        }
        let mut bot = desktop();
        bot.native_window = Some(false);
        assert_eq!(
            reopened.delete(&bot, &landed.key).await,
            Err(Refusal::AccessDenied)
        );
        assert_eq!(
            fs::read(landed.directory.join("src/file")).unwrap(),
            b"data"
        );
        reopened.delete(&desktop(), &landed.key).await.unwrap();
        assert!(!landed.directory.exists());
        assert!(reopened.list(&desktop()).await.unwrap().is_empty());
        assert_eq!(
            reopened.receive(peer, "room", begin(&offer)).await,
            Err(Refusal::Cancelled)
        );
    }
}

#[tokio::test]
async fn regression_first_begin_retries_without_creating_an_unowned_zip() {
    let (_dir, mut store) = setup();
    let (offer, _) = fixture().await;
    let slot = store.root.join(key("peer", "room", ID).unwrap());
    fs::create_dir_all(&slot).unwrap();
    store.space = |_| Some((0, 1 << 30));
    assert!(matches!(
        receive(&store, begin(&offer)).await,
        Err(Refusal::InsufficientSpace { .. })
    ));
    assert!(!slot.join(ARCHIVE).exists());
    store.space = |_| Some((1 << 30, 4 << 30));
    assert_eq!(
        receive(&store, begin(&offer)).await,
        Ok(Reply::Ready { received: 0 })
    );
    assert!(!slot.join(ARCHIVE).exists());
    let unknown = store.root.join(key("other", "room", ID).unwrap());
    fs::create_dir(&unknown).unwrap();
    fs::write(unknown.join(ARCHIVE), b"keep").unwrap();
    assert_eq!(
        store.receive("other", "room", begin(&offer)).await,
        Err(Refusal::Integrity)
    );
    assert_eq!(fs::read(unknown.join(ARCHIVE)).unwrap(), b"keep");
}

#[tokio::test]
async fn regression_parallel_finish_charges_only_the_unwritten_output() {
    const MIB: u64 = 1 << 20;
    const KEEP: u64 = 512 * MIB;
    let (_dir, mut store) = setup();
    let (mut offer, _) = fixture().await;
    offer.totals.bytes = 1024 * MIB;
    offer.archive_bytes = 100 * MIB;
    store.space = |_| Some((KEEP + 2500 * MIB, 4 << 30));
    for peer in ["a", "b"] {
        store.receive(peer, "room", begin(&offer)).await.unwrap();
    }
    let a = store.root.join(key("a", "room", ID).unwrap());
    let b = key("b", "room", ID).unwrap();
    Receipt {
        offer: offer.clone(),
        status: Status::Extracting,
        contents: None,
    }
    .save(&a)
    .unwrap();
    let finishing = Receipt {
        offer: offer.clone(),
        status: Status::Incoming(offer.archive_bytes),
        contents: None,
    };
    finishing.save(&store.root.join(&b)).unwrap();
    let progress = Extraction::start(&a);
    progress.written.store(512 * MIB, Ordering::Relaxed);
    // Both ZIPs and half of A's payload have already left free space.
    store.space = |_| Some((KEEP + (2500 - 200 - 512) * MIB, 4 << 30));
    assert_eq!(store.capacity(&b, &finishing), Ok(()));
    // C would fit only if A's remaining 512 MiB were incorrectly released.
    let mut third = offer.clone();
    third.totals.bytes = 300 * MIB;
    let overhead = (offer.totals.entries + 8) * 8192;
    assert_eq!(
        store.receive("c", "room", begin(&third)).await,
        Err(Refusal::InsufficientSpace {
            required: 400 * MIB + overhead,
            available: 252 * MIB - 2 * overhead
        })
    );
    drop(progress);
    // A failed extraction no longer earns credit for discarded bytes.
    assert!(matches!(
        store.capacity(&b, &finishing),
        Err(Refusal::InsufficientSpace { .. })
    ));
}

#[tokio::test]
async fn extraction_counts_only_payload_writes_against_the_live_reservation() {
    let (_dir, store) = setup();
    let (offer, bytes) = fixture().await;
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&bytes).unwrap();
    let slot = store.root.join(key("peer", "room", ID).unwrap());
    let staging = slot.join(PAYLOAD);
    fs::create_dir_all(&staging).unwrap();
    let receipt = Receipt {
        offer: offer.clone(),
        status: Status::Extracting,
        contents: None,
    };
    receipt.save(&slot).unwrap();
    let progress = Extraction::start(&slot);
    archive::extract(file, &offer, &staging, &progress.written).unwrap();
    assert_eq!(progress.written.load(Ordering::Relaxed), offer.totals.bytes);
    let item = store.list(&desktop()).await.unwrap().pop().unwrap();
    assert_eq!(
        item.reserved_bytes,
        receipt.remaining().unwrap() - offer.totals.bytes
    );
}

#[tokio::test]
async fn a_finished_copy_goes_on_only_exactly_as_it_came() {
    use tokio::io::AsyncReadExt;
    let source = tempfile::tempdir().unwrap();
    let root = source.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("src/empty")).unwrap();
    fs::create_dir(root.join("src/node_modules")).unwrap();
    fs::write(root.join("src/file"), b"data").unwrap();
    fs::write(root.join("src/.env"), b"fixture").unwrap();
    // A person approved the secret. The regenerable folder stayed behind.
    let mut packed = Selection::scan(
        root,
        vec!["src".into()],
        Default::default(),
        ID.into(),
        "room".into(),
    )
    .await
    .unwrap()
    .pack_confirmed(&desktop(), ID, "room", &["src/.env".into()])
    .await
    .unwrap();
    let offer = packed.offer.clone();
    let mut bytes = Vec::new();
    packed.archive.read_to_end(&mut bytes).await.unwrap();
    let (_dir, store) = setup();
    receive(&store, begin(&offer)).await.unwrap();
    let early = store.repack("peer", "room", ID).await.err();
    assert_eq!(early, Some(Refusal::RestartRequired));
    receive(&store, part(0, &bytes)).await.unwrap();
    receive(&store, request(Command::Finish)).await.unwrap();

    let again = store.repack("peer", "room", ID).await.unwrap();
    assert_eq!(again.offer.totals, offer.totals);
    assert_eq!(again.offer.omitted, offer.omitted);
    assert_eq!(again.offer.omitted.regenerable, 1);
    // The next computer gets the same files, the approved one included.
    let (_next, member) = setup();
    let mut again = again;
    let mut sent = Vec::new();
    again.archive.read_to_end(&mut sent).await.unwrap();
    receive(&member, begin(&again.offer)).await.unwrap();
    receive(&member, part(0, &sent)).await.unwrap();
    receive(&member, request(Command::Finish)).await.unwrap();
    let there = member.delivered("peer", "room", ID).await.unwrap();
    let env = fs::read(there.directory.join("src/.env")).unwrap();
    assert_eq!(env, b"fixture");
    assert!(there.directory.join("src/empty").is_dir());

    // Nobody else's scope finds it, and nothing about it may differ.
    for (sender, destination) in [("other", "room"), ("peer", "other")] {
        assert!(store.repack(sender, destination, ID).await.is_err());
    }
    let payload = store.delivered("peer", "room", ID).await.unwrap().directory;
    let refused = async || store.repack("peer", "room", ID).await.err();
    let (file, extra) = (payload.join("src/file"), payload.join("src/extra"));
    fs::write(&file, b"DATA").unwrap();
    assert_eq!(refused().await, Some(Refusal::SourceChanged), "changed");
    fs::remove_file(&file).unwrap();
    assert_eq!(refused().await, Some(Refusal::SourceChanged), "missing");
    fs::write(&file, b"data").unwrap();
    fs::create_dir(&extra).unwrap();
    assert_eq!(refused().await, Some(Refusal::SourceChanged), "added");
    fs::remove_dir(&extra).unwrap();
    fs::rename(&file, payload.join("src/renamed")).unwrap();
    assert_eq!(refused().await, Some(Refusal::SourceChanged), "renamed");
    fs::rename(payload.join("src/renamed"), &file).unwrap();
    #[cfg(unix)]
    {
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(payload.join("src/.env"), &file).unwrap();
        assert_eq!(refused().await, Some(Refusal::SourceChanged), "a link");
        fs::remove_file(&file).unwrap();
        fs::write(&file, b"data").unwrap();
    }
    assert_eq!(refused().await, None, "back as it came");
}
