//! The owner's artifact ledger across two computers: the execution host's worktree read by `artifact::export`, the
//! owner's `pull` and `Ledger::keep`, with the link between them a closure that may drop or lie.

use std::fs;
use std::path::Path;
use std::sync::Mutex;

use sha2::{Digest, Sha256};

use super::*;
use crate::remotebytes::artifact::{blob_path, export, incoming_dir};

const ITEM: &str = "item-7";
const HOST: &str = "host-B";

fn key(c: char) -> String {
    c.to_string().repeat(32)
}

#[test]
fn host_parts_have_a_nullable_hash_and_safe_identifiers() {
    let mut part = json!({
        "item": ITEM, "generation": 1, "effectKey": key('a'),
        "size": 4, "offset": 2, "dataBase64": "YWI="
    });
    let valid = |part: &Value| {
        serde_json::from_value::<HostChunk>(part.clone())
            .is_ok_and(|chunk| chunk.validate().is_ok())
    };
    assert!(!valid(&part));
    part["sha256"] = Value::Null;
    assert!(valid(&part));
    for (field, bad) in [
        ("sha256", json!("bad-hash")),
        ("generation", json!(9_007_199_254_740_992_u64)),
        ("effectKey", json!(key('A'))),
        ("item", json!("💡".repeat(101))),
    ] {
        let mut invalid = part.clone();
        invalid[field] = bad;
        assert!(!valid(&invalid));
    }
}

fn sha(bytes: &[u8]) -> String {
    crate::hex(&Sha256::digest(bytes))
}

fn code(error: &Fail) -> String {
    match error {
        Fail::Other {
            code: Some(code), ..
        } => code.clone(),
        other => format!("tool:{}", other.message()),
    }
}

fn live(generation: u64, c: char) -> Live {
    Live {
        generation,
        device: Some(HOST.into()),
        effect_key: key(c),
        accepted_tab: Some(format!("item-{}", key(c))),
    }
}

struct Owner {
    _dir: tempfile::TempDir,
    items: std::path::PathBuf,
    store: std::path::PathBuf,
}

fn owner() -> Owner {
    let dir = tempfile::tempdir().unwrap();
    let items = dir.path().join("items.json");
    let store = dir.path().join("paired-artifacts");
    Owner {
        _dir: dir,
        items,
        store,
    }
}

fn staged(dir: &Path) -> usize {
    fs::read_dir(incoming_dir(dir)).map_or(0, |entries| entries.count())
}

fn host_tree(body: &[u8]) -> tempfile::TempDir {
    let tree = tempfile::tempdir().unwrap();
    fs::create_dir(tree.path().join("out")).unwrap();
    fs::write(tree.path().join("out/result.md"), body).unwrap();
    tree
}

/// The host's side of the link: `export` in `tree`, `step` bytes a request, as the core answers `host.item.artifact`.
fn from_host(tree: &Path, name: &str, step: u64, offset: u64) -> R<Chunk> {
    let read = export(tree, name, offset, step).map_err(refused)?;
    Ok(Chunk {
        size: read.size,
        sha256: read.sha256,
        offset: read.offset,
        bytes: read.bytes,
    })
}

async fn recall(
    ledger: &Mutex<Ledger>,
    tree: &Path,
    name: &str,
    dispatch: &Dispatch,
    live_now: impl Fn() -> Option<Live>,
) -> R<Artifact> {
    let dir = ledger.lock().unwrap().dir()?;
    let fence = || {
        let now = live_now();
        let mut ledger = ledger.lock().unwrap();
        ledger.observe(ITEM, now.as_ref())?;
        ledger
            .fence(&dispatch.id, dispatch.generation, &dispatch.device)
            .map(|_| ())
    };
    let incoming = pull(&dir, fence, |offset| {
        let chunk = from_host(tree, name, 7, offset);
        async move { chunk }
    })
    .await?;
    let now = live_now();
    ledger
        .lock()
        .unwrap()
        .keep(ITEM, now.as_ref(), dispatch, name, incoming, 5.0)
}

#[test]
fn a_retried_dispatch_after_a_dropped_link_is_the_same_dispatch_and_starts_nothing_again() {
    let o = owner();
    let mut ledger = Ledger::new(Some(&o.items));
    assert!(
        ledger
            .begin(&key('a'), ITEM, 1, HOST, &key('a'), 1.0)
            .unwrap()
    );
    // The answer was lost; the same request comes again, also after a relaunch.
    assert!(
        !ledger
            .begin(&key('a'), ITEM, 1, HOST, &key('a'), 2.0)
            .unwrap()
    );
    let mut ledger = Ledger::new(Some(&o.items));
    assert!(
        !ledger
            .begin(&key('a'), ITEM, 1, HOST, &key('a'), 3.0)
            .unwrap()
    );
    // The same request cannot be bent to another dispatch, host or generation.
    for (generation, device, id) in [
        (2, HOST, key('a')),
        (1, "host-C", key('a')),
        (1, HOST, key('b')),
    ] {
        assert!(
            ledger
                .begin(&key('a'), ITEM, generation, device, &id, 4.0)
                .is_err()
        );
    }
    // A newer generation supersedes; the older can never begin again.
    assert!(
        ledger
            .begin(&key('b'), ITEM, 2, HOST, &key('b'), 5.0)
            .unwrap()
    );
    assert_eq!(
        code(
            &ledger
                .begin(&key('a'), ITEM, 1, HOST, &key('a'), 6.0)
                .unwrap_err()
        ),
        "artifact_stale"
    );
    assert_eq!(
        code(
            &ledger
                .begin(&key('c'), ITEM, 2, HOST, &key('c'), 6.0)
                .unwrap_err()
        ),
        "artifact_stale"
    );
    assert_eq!(
        code(&ledger.fence(&key('a'), 1, HOST).unwrap_err()),
        "artifact_stale"
    );
    assert!(ledger.fence(&key('b'), 2, HOST).is_ok());
    assert_eq!(
        code(&ledger.fence(&key('b'), 2, "host-C").unwrap_err()),
        "artifact_denied"
    );
    assert_eq!(
        code(&ledger.fence(&key('b'), 1, HOST).unwrap_err()),
        "artifact_stale"
    );
    assert!(ledger.begin("", ITEM, 3, HOST, &key('d'), 7.0).is_err());
    assert!(
        ledger
            .begin(&key('d'), ITEM, 3, HOST, "short", 7.0)
            .is_err()
    );
}

#[tokio::test]
async fn both_computers_see_one_sha256_and_a_recall_refuses_the_peer_at_once() {
    let o = owner();
    let body = b"the worker's result\n".repeat(3);
    let tree = host_tree(&body);
    let ledger = Mutex::new(Ledger::new(Some(&o.items)));
    ledger
        .lock()
        .unwrap()
        .begin(&key('a'), ITEM, 1, HOST, &key('a'), 1.0)
        .unwrap();
    let dispatch = ledger.lock().unwrap().fence(&key('a'), 1, HOST).unwrap();
    let kept = recall(&ledger, tree.path(), "out/result.md", &dispatch, || {
        Some(live(1, 'a'))
    })
    .await
    .unwrap();
    // The host's hash, the owner's record and the owner's bytes agree.
    let on_host = export(tree.path(), "out/result.md", 0, 1)
        .unwrap()
        .sha256
        .unwrap();
    assert_eq!(kept.sha256, on_host);
    assert_eq!(kept.sha256, sha(&body));
    assert_eq!(kept.size, body.len() as u64);
    assert_eq!(
        (
            kept.device.as_str(),
            kept.dispatch.as_str(),
            kept.generation
        ),
        (HOST, key('a').as_str(), 1)
    );
    assert_eq!(kept.id, artifact_id(&key('a'), "out/result.md", &on_host));
    assert_eq!(staged(&o.store), 0);
    // Recalling again is the same record.
    let again = recall(&ledger, tree.path(), "out/result.md", &dispatch, || {
        Some(live(1, 'a'))
    })
    .await
    .unwrap();
    assert_eq!(again, kept);
    assert_eq!(ledger.lock().unwrap().list(Some(ITEM)).unwrap().len(), 1);

    // Unshared: refused. Shared: the peer reads the same bytes and hash.
    let peer = "peer-C";
    assert_eq!(
        code(&ledger.lock().unwrap().read(peer, &kept.id).unwrap_err()),
        "artifact_denied"
    );
    ledger.lock().unwrap().share(&kept.id, peer).unwrap();
    let (record, bytes) = ledger.lock().unwrap().read(peer, &kept.id).unwrap();
    assert_eq!(
        (record.sha256.as_str(), sha(&bytes)),
        (on_host.as_str(), on_host.clone())
    );
    assert_eq!(
        code(&ledger.lock().unwrap().read("peer-D", &kept.id).unwrap_err()),
        "artifact_denied"
    );
    assert_eq!(
        code(
            &ledger
                .lock()
                .unwrap()
                .read(peer, "art-unknown")
                .unwrap_err()
        ),
        "artifact_denied"
    );

    // Revoked: every read is refused at once, also after a relaunch, and the bytes are gone.
    let revoked = ledger.lock().unwrap().revoke(&kept.id, 9.0).unwrap();
    assert_eq!(revoked.revoked, Some(9.0));
    assert_eq!(
        code(&ledger.lock().unwrap().read(peer, &kept.id).unwrap_err()),
        "artifact_revoked"
    );
    assert_eq!(
        code(&ledger.lock().unwrap().preview(&kept.id).unwrap_err()),
        "artifact_revoked"
    );
    assert!(ledger.lock().unwrap().share(&kept.id, "peer-D").is_err());
    assert!(!blob_path(&o.store, &kept.sha256).exists());
    assert_eq!(
        ledger
            .lock()
            .unwrap()
            .revoke(&kept.id, 10.0)
            .unwrap()
            .revoked,
        Some(9.0)
    );
    let reopened = Ledger::new(Some(&o.items));
    assert_eq!(
        code(&reopened.read(peer, &kept.id).unwrap_err()),
        "artifact_revoked"
    );
    assert_eq!(reopened.list(None).unwrap()[0]["revoked"], 9.0);
    // The same bytes recalled again stay revoked.
    let ledger = Mutex::new(reopened);
    let refused = recall(&ledger, tree.path(), "out/result.md", &dispatch, || {
        Some(live(1, 'a'))
    })
    .await
    .unwrap_err();
    assert_eq!(code(&refused), "artifact_revoked");
    assert_eq!(staged(&o.store), 0);
}

#[tokio::test]
async fn a_late_result_after_a_cancel_or_a_newer_generation_is_refused_and_never_kept() {
    let o = owner();
    let tree = host_tree(b"late result");
    let ledger = Mutex::new(Ledger::new(Some(&o.items)));
    ledger
        .lock()
        .unwrap()
        .begin(&key('a'), ITEM, 1, HOST, &key('a'), 1.0)
        .unwrap();
    let old = ledger.lock().unwrap().fence(&key('a'), 1, HOST).unwrap();

    // The transfer finished, but the owner reopened the item meanwhile: generation 2 holds it now.
    let dir = ledger.lock().unwrap().dir().unwrap();
    let incoming = pull(
        &dir,
        || Ok(()),
        |offset| {
            let chunk = from_host(tree.path(), "out/result.md", 64, offset);
            async move { chunk }
        },
    )
    .await
    .unwrap();
    assert_eq!(staged(&o.store), 1);
    let error = ledger
        .lock()
        .unwrap()
        .keep(
            ITEM,
            Some(&live(2, 'b')),
            &old,
            "out/result.md",
            incoming,
            2.0,
        )
        .unwrap_err();
    assert_eq!(code(&error), "artifact_stale");
    assert!(
        error.message().contains("superseded by generation 2"),
        "{}",
        error.message()
    );
    assert_eq!(staged(&o.store), 0);
    assert!(!o.store.join("blobs").exists());
    assert!(ledger.lock().unwrap().list(None).unwrap().is_empty());

    // Cancelled (the item was released) while the parts were still coming.
    ledger
        .lock()
        .unwrap()
        .begin(&key('b'), ITEM, 2, HOST, &key('b'), 3.0)
        .unwrap();
    let current = ledger.lock().unwrap().fence(&key('b'), 2, HOST).unwrap();
    let released = std::cell::Cell::new(false);
    let fence = || {
        let now = (!released.get()).then(|| live(2, 'b'));
        let mut ledger = ledger.lock().unwrap();
        ledger.observe(ITEM, now.as_ref())?;
        ledger.fence(&current.id, 2, HOST).map(|_| ())
    };
    let error = pull(&dir, fence, |offset| {
        let chunk = from_host(tree.path(), "out/result.md", 4, offset);
        released.set(true);
        async move { chunk }
    })
    .await
    .err()
    .unwrap();
    assert_eq!(code(&error), "artifact_stale");
    assert_eq!(staged(&o.store), 0);
    assert!(ledger.lock().unwrap().list(None).unwrap().is_empty());
    assert_eq!(
        code(
            &ledger
                .lock()
                .unwrap()
                .begin(&key('b'), ITEM, 2, HOST, &key('b'), 4.0)
                .unwrap_err()
        ),
        "artifact_stale"
    );
}

#[tokio::test]
async fn a_tampered_cut_or_changing_transfer_leaves_nothing_behind() {
    let o = owner();
    let body = b"0123456789abcdef".repeat(8);
    let tree = host_tree(&body);
    let ledger = Mutex::new(Ledger::new(Some(&o.items)));
    ledger
        .lock()
        .unwrap()
        .begin(&key('a'), ITEM, 1, HOST, &key('a'), 1.0)
        .unwrap();
    let dispatch = ledger.lock().unwrap().fence(&key('a'), 1, HOST).unwrap();
    let dir = ledger.lock().unwrap().dir().unwrap();

    // A byte flipped on the way: the declared SHA-256 does not match.
    let incoming = pull(
        &dir,
        || Ok(()),
        |offset| {
            let mut chunk = from_host(tree.path(), "out/result.md", 32, offset);
            if let Ok(chunk) = &mut chunk
                && offset == 32
            {
                chunk.bytes[0] ^= 1;
            }
            async move { chunk }
        },
    )
    .await
    .unwrap();
    let error = ledger
        .lock()
        .unwrap()
        .keep(
            ITEM,
            Some(&live(1, 'a')),
            &dispatch,
            "out/result.md",
            incoming,
            2.0,
        )
        .unwrap_err();
    assert_eq!(code(&error), "artifact_corrupt");

    // The link dropped after the first part.
    let error = pull(
        &dir,
        || Ok(()),
        |offset| {
            let chunk = if offset == 0 {
                from_host(tree.path(), "out/result.md", 32, offset)
            } else {
                Err(Fail::Other {
                    message: "link lost".into(),
                    code: Some("remote_disconnected".into()),
                })
            };
            async move { chunk }
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(code(&error), "remote_disconnected");

    // The file changed size on the host between parts.
    let error = pull(
        &dir,
        || Ok(()),
        |offset| {
            let mut chunk = from_host(tree.path(), "out/result.md", 32, offset);
            if let Ok(chunk) = &mut chunk
                && offset > 0
            {
                chunk.size += 1;
            }
            async move { chunk }
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(code(&error), "artifact_corrupt");

    // A host that declares no hash, or more than the bound.
    let error = pull(
        &dir,
        || Ok(()),
        |_| async {
            Ok(Chunk {
                size: 3,
                sha256: None,
                offset: 0,
                bytes: b"abc".to_vec(),
            })
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(code(&error), "artifact_corrupt");
    let error = pull(
        &dir,
        || Ok(()),
        |_| async {
            Ok(Chunk {
                size: ARTIFACT_MAX_BYTES + 1,
                sha256: Some(sha(b"")),
                offset: 0,
                bytes: Vec::new(),
            })
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(code(&error), "file_too_large");

    assert_eq!(staged(&o.store), 0);
    assert!(!o.store.join("blobs").exists());
    assert!(ledger.lock().unwrap().list(None).unwrap().is_empty());
}

#[test]
fn a_path_outside_the_worktree_is_refused_before_anything_moves() {
    let parent = tempfile::tempdir().unwrap();
    let tree = parent.path().join("tree");
    fs::create_dir(&tree).unwrap();
    fs::write(parent.path().join("secret"), b"host secret").unwrap();
    for name in [
        "../secret",
        "/etc/passwd",
        "C:\\Windows\\win.ini",
        "a/../../secret",
    ] {
        assert_eq!(
            code(&from_host(&tree, name, 8, 0).unwrap_err()),
            "artifact_denied",
            "{name}"
        );
    }
}

#[test]
fn an_unreadable_ledger_lets_nothing_in_or_out_and_a_failed_save_keeps_nothing() {
    let o = owner();
    fs::write(
        o.items.with_file_name("paired-artifacts.json"),
        b"truncated",
    )
    .unwrap();
    let mut ledger = Ledger::new(Some(&o.items));
    assert_eq!(
        code(
            &ledger
                .begin(&key('a'), ITEM, 1, HOST, &key('a'), 1.0)
                .unwrap_err()
        ),
        "artifact_unavailable"
    );
    assert_eq!(
        code(&ledger.read("peer", "art-x").unwrap_err()),
        "artifact_unavailable"
    );
    assert!(ledger.dir().is_err());

    let o = owner();
    let mut ledger = Ledger::new(Some(&o.items));
    // The ledger's file cannot be written: a folder stands where it goes.
    fs::create_dir(o.items.with_file_name("paired-artifacts.json")).unwrap();
    assert!(
        ledger
            .begin(&key('a'), ITEM, 1, HOST, &key('a'), 1.0)
            .is_err()
    );
    assert_eq!(
        code(&ledger.fence(&key('a'), 1, HOST).unwrap_err()),
        "artifact_stale"
    );
}

#[test]
fn a_crash_leftover_in_incoming_is_swept_when_the_ledger_opens() {
    let o = owner();
    fs::create_dir_all(incoming_dir(&o.store)).unwrap();
    fs::write(incoming_dir(&o.store).join("artifact-1.part"), b"half").unwrap();
    let _ledger = Ledger::new(Some(&o.items));
    assert_eq!(staged(&o.store), 0);
}

#[test]
fn settled_dispatches_are_trimmed_but_active_and_named_ones_stay() {
    let mut ledger = Ledger::new(None);
    for generation in 1..=(SETTLED_KEPT as u64 + 20) {
        let id = format!("{generation:032x}");
        ledger.begin(&id, ITEM, generation, HOST, &id, 1.0).unwrap();
    }
    let rows = ledger.rows().unwrap();
    assert_eq!(rows.dispatches.len(), SETTLED_KEPT + 1);
    assert_eq!(rows.dispatches.last().unwrap().state, DispatchState::Active);
}
