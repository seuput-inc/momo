use super::*;
use crate::ipc::Caller;
use serde_json::json;
use std::{
    fs,
    io::{Seek, Write},
    path::Path,
};

fn desktop() -> Caller {
    serde_json::from_value(json!({"window":1,"key":"w1","nativeWindow":true})).unwrap()
}

async fn scan(root: &Path, roots: &[&str], include: &[&str]) -> Selection {
    Selection::scan(
        root.canonicalize().unwrap(),
        roots.iter().map(|s| s.to_string()).collect(),
        include.iter().map(|s| s.to_string()).collect(),
        "transfer-1".into(),
        "room-a".into(),
    )
    .await
    .unwrap()
}

#[cfg(windows)]
#[tokio::test]
async fn a_writer_blocks_scan_and_pack_until_the_same_file_is_closed() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path().canonicalize().unwrap();
    fs::create_dir(root.join("reports")).unwrap();
    let path = root.join("reports/data.txt");
    fs::write(&path, b"original").unwrap();
    let plan = scan(&root, &["reports"], &[]).await;

    // The writer allows reads. The attachment's own share mode must still reject it.
    let writer = fs::File::options().write(true).open(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert!(matches!(
        Folders::pack(root.clone(), vec!["reports".into()]).await,
        Err(Unsent {
            error: Refusal::FileInUse,
            ..
        })
    ));
    assert!(matches!(plan.pack().await, Err(Refusal::FileInUse)));
    drop(writer);

    let packed = Folders::pack(root, vec!["reports".into()])
        .await
        .unwrap()
        .packed;
    let dest = tempfile::tempdir().unwrap();
    unpack(
        packed.archive.into_std().await,
        packed.offer,
        dest.path().canonicalize().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read(dest.path().join("reports/data.txt")).unwrap(),
        b"original"
    );
    assert_eq!(fs::read(path).unwrap(), b"original");
}

#[tokio::test]
async fn folders_round_trip_empty_deep_and_both_korean_spellings() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    let deep = format!("작업/{}빈 폴더", "a/".repeat(42));
    fs::create_dir_all(root.join(&deep)).unwrap();
    for name in ["작업/한글.txt", "작업/가.txt"] {
        fs::write(root.join(name), name.as_bytes()).unwrap();
    }
    let packed = scan(root, &["작업"], &[]).await.pack().await.unwrap();
    let dest = tempfile::tempdir().unwrap();
    unpack(
        packed.archive.into_std().await,
        packed.offer,
        dest.path().canonicalize().unwrap(),
    )
    .await
    .unwrap();
    assert!(dest.path().join(deep).is_dir());
    for name in ["작업/한글.txt", "작업/가.txt"] {
        assert_eq!(fs::read(dest.path().join(name)).unwrap(), name.as_bytes());
    }
}

#[tokio::test]
async fn opt_in_is_per_directory_and_never_authorizes_secrets() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    for name in ["node_modules", "target"] {
        let path = root.join("repo").join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join(".env.local"), b"fixture").unwrap();
        fs::write(path.join("data"), b"ok").unwrap();
    }
    let plan = scan(root, &["repo"], &[]).await;
    assert_eq!(plan.excluded().len(), 2);
    assert!(
        plan.excluded()
            .iter()
            .all(|e| e.reason == Skip::Regenerable)
    );
    let plan = scan(root, &["repo"], &["repo/node_modules"]).await;
    assert_eq!(plan.excluded()[0].source, "repo/node_modules/.env.local");
    let packed = plan.pack().await.unwrap();
    assert_eq!(
        packed.offer.omitted,
        Omissions {
            regenerable: 1,
            secrets: 1,
            links: 0
        }
    );
    let dest = tempfile::tempdir().unwrap();
    unpack(
        packed.archive.into_std().await,
        packed.offer,
        dest.path().canonicalize().unwrap(),
    )
    .await
    .unwrap();
    assert!(dest.path().join("repo/node_modules/data").exists());
    assert!(!dest.path().join("repo/node_modules/.env.local").exists());
    assert!(!dest.path().join("repo/target").exists());
}

#[tokio::test]
async fn only_the_local_window_can_confirm_the_exact_snapshot() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    let names = [
        ".env",
        ".npmrc",
        "ID_RSA",
        "certificate.CRT",
        "credentials.json",
        "key.pem",
        "private.key",
        "signing.p12",
    ]
    .map(str::to_owned);
    for name in &names {
        fs::write(root.join(name), b"x").unwrap();
    }
    let paths = names.iter().map(String::as_str).collect::<Vec<_>>();
    let plan = || scan(root, &paths, &[]);
    assert_eq!(plan().await.excluded().len(), names.len());
    let mut bot = desktop();
    bot.native_window = Some(false);
    let mut peer = desktop();
    peer.device_id = Some("remote".into());
    for (caller, id, dest, list) in [
        (bot, "transfer-1", "room-a", &names[..]),
        (peer, "transfer-1", "room-a", &names),
        (desktop(), "transfer-2", "room-a", &names),
        (desktop(), "transfer-1", "room-b", &names),
        (desktop(), "transfer-1", "room-a", &names[1..]),
    ] {
        assert!(matches!(
            plan().await.pack_confirmed(&caller, id, dest, list).await,
            Err(Refusal::AccessDenied)
        ));
    }
    let packed = plan()
        .await
        .pack_confirmed(&desktop(), "transfer-1", "room-a", &names)
        .await
        .unwrap();
    assert_eq!(packed.offer.totals.bytes, 8);
    assert_eq!(packed.offer.omitted.secrets, 0);
    let changed = plan().await;
    fs::write(root.join(".env"), b"changed").unwrap();
    assert!(matches!(
        changed
            .pack_confirmed(&desktop(), "transfer-1", "room-a", &names)
            .await,
        Err(Refusal::SourceChanged)
    ));
}

#[tokio::test]
async fn all_name_problems_are_reported_before_packing() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    for path in ["a/한", "b/한", "a/Readme", "b/README"] {
        fs::create_dir_all(root.join(path)).unwrap();
    }
    let plan = scan(
        root,
        &[
            "a/한",
            "b/한",
            "a/Readme",
            "b/README",
            "COM¹.txt",
            "bad.",
            "a:b",
            "bad?",
        ],
        &[],
    )
    .await;
    assert_eq!(plan.problems().len(), 8);
    assert_eq!(
        plan.problems()
            .iter()
            .filter(|p| p.reason == Refusal::NameCollision)
            .count(),
        4
    );
    assert!(plan.pack().await.is_err());
}

#[tokio::test]
async fn a_link_is_a_named_omission_even_as_a_parent() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("data"), b"x").unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), root.join("folder/link")).unwrap();
    #[cfg(windows)]
    crate::sys::junction(outside.path(), &root.join("folder/link")).unwrap();
    let plan = scan(root, &["folder", "folder/link/data"], &[]).await;
    assert_eq!(plan.excluded().len(), 2);
    assert!(plan.excluded().iter().all(|e| e.reason == Skip::Link));
    assert_eq!(plan.pack().await.unwrap().offer.omitted.links, 2);
}

fn fixture(path: &str, declared: u64, body: &[u8]) -> (fs::File, Offer) {
    let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
    zip.start_file(
        format!("payload/{path}"),
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(body).unwrap();
    zip.start_file("manifest.ndjson", zip::write::SimpleFileOptions::default())
        .unwrap();
    serde_json::to_writer(
        &mut zip,
        &Entry::File {
            path: path.into(),
            bytes: declared,
            sha256: crate::sha256_hex(body),
        },
    )
    .unwrap();
    let mut file = zip.finish().unwrap();
    file.rewind().unwrap();
    let mut buf = vec![];
    std::io::Read::read_to_end(&mut file, &mut buf).unwrap();
    file.rewind().unwrap();
    (
        file,
        Offer {
            archive_bytes: buf.len() as u64,
            sha256: crate::sha256_hex(&buf),
            totals: Totals {
                bytes: declared,
                entries: 1,
            },
            omitted: Omissions::default(),
        },
    )
}

#[tokio::test]
async fn extraction_is_exclusive_confined_and_bounded() {
    let dest = tempfile::tempdir().unwrap();
    let root = dest.path().canonicalize().unwrap().join("staging");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("keep"), b"old").unwrap();
    for (name, bytes) in [
        ("../outside", 3),
        ("keep", 3),
        ("bad", 2),
        ("long", 4),
        ("NUL", 3),
    ] {
        let (file, offer) = fixture(name, bytes, b"new");
        assert!(unpack(file, offer, root.clone()).await.is_err());
    }
    assert_eq!(fs::read(root.join("keep")).unwrap(), b"old");
    assert!(!dest.path().join("outside").exists());
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[tokio::test]
async fn project_names_and_design_tokens_are_not_credential_files() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    for dir in [
        "password-manager",
        "secret-tools",
        "token-tracker",
        ".ssh",
        ".git",
    ] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("readme"), b"x").unwrap();
    }
    for name in [
        "tokens.css",
        "tokens.ts",
        "tokens.scss",
        "token.json",
        "credentials.json",
        "secret.txt",
        "password.txt",
    ] {
        fs::write(root.join("token-tracker").join(name), b"x").unwrap();
    }
    let plan = scan(
        root,
        &[
            "password-manager",
            "secret-tools",
            "token-tracker",
            ".ssh",
            ".git",
        ],
        &[],
    )
    .await;
    let secrets = plan
        .excluded()
        .iter()
        .map(|e| e.source.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        secrets,
        [
            ".git",
            ".git/readme",
            ".ssh",
            ".ssh/readme",
            "token-tracker/credentials.json",
            "token-tracker/password.txt",
            "token-tracker/secret.txt",
            "token-tracker/token.json"
        ]
    );
    assert_eq!(plan.pack().await.unwrap().offer.totals.bytes, 6);
    assert!(matches!(
        scan(root, &["token-tracker/token.json"], &[])
            .await
            .pack()
            .await,
        Err(Refusal::NothingToSend {
            omitted: Omissions { secrets: 1, .. }
        })
    ));
}

#[tokio::test]
async fn reviewing_one_secret_includes_its_parents_but_never_its_siblings() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    fs::create_dir_all(root.join("repo/.ssh")).unwrap();
    for name in ["public", ".ssh/one", ".ssh/two", ".env"] {
        fs::write(root.join("repo").join(name), b"test").unwrap();
    }
    let plan = || async { scan(root, &["repo"], &[]).await };
    let name = "repo/.ssh/one".to_owned();
    for bad in [
        vec![name.clone(), name.clone()],
        vec!["repo/public".into()],
        vec!["repo/other".into()],
    ] {
        assert!(matches!(
            plan()
                .await
                .pack_selected(&desktop(), "transfer-1", "room-a", &bad, Totals::default())
                .await,
            Err(Refusal::AccessDenied)
        ));
    }
    let review = plan().await;
    assert_eq!(
        review.totals(),
        Totals {
            entries: 2,
            bytes: 4
        }
    );
    let previous = Totals {
        entries: 1,
        bytes: MAX_BYTES - 4,
    };
    assert!(matches!(
        plan()
            .await
            .pack_selected(
                &desktop(),
                "transfer-1",
                "room-a",
                std::slice::from_ref(&name),
                previous
            )
            .await,
        Err(Refusal::LimitExceeded { .. })
    ));
    let packed = review
        .pack_selected(
            &desktop(),
            "transfer-1",
            "room-a",
            &[name],
            Totals::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        packed.offer.totals,
        Totals {
            entries: 4,
            bytes: 8
        }
    );
    assert_eq!(packed.offer.omitted.secrets, 2);
    let dest = tempfile::tempdir().unwrap();
    unpack(
        packed.archive.into_std().await,
        packed.offer,
        dest.path().canonicalize().unwrap(),
    )
    .await
    .unwrap();
    assert!(dest.path().join("repo/.ssh/one").is_file());
    assert!(!dest.path().join("repo/.ssh/two").exists());
    assert!(!dest.path().join("repo/.env").exists());
}
