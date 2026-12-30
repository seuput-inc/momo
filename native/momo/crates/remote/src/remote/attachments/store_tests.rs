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
    assert!(store.list(&desktop()).await.unwrap().is_empty());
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
    assert_eq!(reopened.list(&desktop()).await.unwrap(), vec![landed]);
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
    assert!(store.list(&desktop()).await.unwrap().is_empty());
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
    assert!(item.directory.is_dir());
    for _ in 0..2 {
        reopened.delete(&desktop(), &item.key).await.unwrap()
    }
    assert!(!item.directory.exists());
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
    }
    .save(&dir)
    .unwrap();
    assert!(store.list(&desktop()).await.unwrap().is_empty());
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
