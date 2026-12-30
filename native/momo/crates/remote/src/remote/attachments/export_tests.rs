use super::*;
use std::fs;
use tempfile::TempDir;

fn folder() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("docs")).unwrap();
    fs::write(dir.path().join("docs/a.txt"), "hello").unwrap();
    fs::write(dir.path().join("docs/.env"), "TOKEN=fixture").unwrap();
    dir
}

async fn prepare(exports: &Exports, dir: &TempDir, path: &str) -> (ExportReply, Exported) {
    let (tell, told) = tokio::sync::oneshot::channel();
    let reply = exports
        .prepare(
            "peer",
            "export-read-1",
            dir.path().to_owned(),
            vec![path.into()],
            |left| {
                let _ = tell.send(left);
            },
        )
        .await;
    (reply, told.await.unwrap_or_default())
}

#[tokio::test]
async fn the_folder_is_read_by_part_and_only_by_its_own_view() {
    let (dir, exports) = (folder(), Exports::default());
    let (reply, left) = prepare(&exports, &dir, "docs").await;
    let wire = serde_json::to_string(&reply).unwrap();
    assert!(!wire.contains(".env"), "{wire}");
    assert_eq!(left.excluded[0].source, "docs/.env");
    let ExportReply::Ready {
        offer,
        names,
        files,
    } = reply.clone()
    else {
        panic!("{reply:?}")
    };
    assert_eq!(names, ["docs"]);
    assert!(files.is_empty());
    // The reply was lost and the same read is prepared again: nothing is packed twice.
    let (again, silent) = prepare(&exports, &dir, "docs").await;
    assert_eq!((again, silent), (reply, Exported::default()));
    let (other, _) = prepare(&exports, &dir, "elsewhere").await;
    assert_eq!(other, Refusal::AccessDenied.into(), "one id, one selection");

    let bytes = offer.archive_bytes as usize;
    let part = exports.read("peer", "export-read-1", 0).await;
    let data = part.clone().part(bytes).unwrap();
    assert_eq!(crate::sha256_hex(&data), offer.sha256);
    assert_eq!(part.part(bytes - 1), Err(Refusal::Integrity));
    let tail = exports.read("peer", "export-read-1", 10).await;
    assert_eq!(tail.part(bytes - 10).unwrap(), data[10..]);
    assert!(matches!(
        exports
            .read("peer", "export-read-1", offer.archive_bytes)
            .await,
        ExportReply::Refused { .. }
    ));
    for (scope, id) in [("other", "export-read-1"), ("peer", "export-read-2")] {
        let refused = exports.read(scope, id, 0).await;
        assert_eq!(refused, Refusal::RestartRequired.into());
    }
    exports.release("peer", "export-read-1");
    let gone = exports.read("peer", "export-read-1", 0).await;
    assert_eq!(gone, Refusal::RestartRequired.into());
}

#[tokio::test]
async fn a_refused_folder_leaves_nothing_behind_and_can_be_tried_again() {
    let (dir, exports) = (folder(), Exports::default());
    let (reply, left) = prepare(&exports, &dir, "../elsewhere").await;
    assert_eq!(reply, Refusal::AccessDenied.into());
    assert_eq!(left.unsent.unwrap().error, Refusal::AccessDenied);
    assert!(exports.0.relock().is_empty());
    let (reply, _) = prepare(&exports, &dir, "docs").await;
    assert!(matches!(reply, ExportReply::Ready { .. }));
}

#[tokio::test(start_paused = true)]
async fn an_archive_nobody_reads_is_given_up() {
    let (dir, exports) = (folder(), Exports::default());
    let (reply, _) = prepare(&exports, &dir, "docs").await;
    assert!(matches!(reply, ExportReply::Ready { .. }), "{reply:?}");
    // The idle time is wall-clock, so age the entry instead of the test clock.
    {
        let mut held = exports.0.relock();
        let export = held.values_mut().next().unwrap();
        export.used -= IDLE;
    }
    let gone = exports.read("peer", "export-read-1", 0).await;
    assert_eq!(gone, Refusal::RestartRequired.into());
    assert!(exports.0.relock().is_empty());
}
