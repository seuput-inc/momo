use super::*;
use tempfile::tempdir;

fn fixture(marker: &str) -> (tempfile::TempDir, PathBuf) {
    let root = tempdir().unwrap();
    let pending = root.path().join("pending");
    fs::create_dir(&pending).unwrap();
    let file = pending.join(SETUP);
    fs::write(&file, "setup").unwrap();
    fs::write(file.with_added_extension("version"), marker).unwrap();
    fs::write(file.with_added_extension("partial"), "bytes").unwrap();
    (root, file)
}
fn download() -> Download {
    Download {
        current: "1.0".into(),
        target: "1.1".into(),
    }
}

#[test]
fn removes_only_its_names_and_counts_bytes() {
    let (root, file) = fixture("1.0-beta");
    let pending = file.parent().unwrap();
    fs::write(root.path().join("Installer.EXE"), "x").unwrap();
    let uuid = "0f0e0d0c-0b0a-4908-8706-050403020100";
    fs::write(
        root.path().join(format!("momo-updater.lock.{uuid}.stale")),
        "x",
    )
    .unwrap();
    for name in [
        "UPDATE-INFO.json",
        "temp-momo-0.9.0-beta.1-setup.exe",
        "momo-0.9.0-setup.exe",
        &format!("{SETUP}.version.{uuid}.tmp"),
    ] {
        fs::write(pending.join(name), "x").unwrap();
    }
    for name in ["notes", "momo-1.2-setup.exe", "another-setup.exe"] {
        fs::write(pending.join(name), "keep").unwrap();
    }
    fs::create_dir(pending.join("sub")).unwrap();
    fs::write(pending.join("sub").join(SETUP), "keep").unwrap();
    let pass = prune_once(root.path(), "1.0").unwrap();
    assert_eq!((pass.files, pass.bytes, pass.kept), (9, 24, 0));
    assert_eq!(fs::read_dir(pending).unwrap().count(), 4);
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    assert_eq!(
        prune_once(&root.path().join("absent"), "1").unwrap().files,
        0
    );
}

#[test]
fn absent_unknown_and_newer_markers_keep_the_download() {
    for version in [None, Some("bad"), Some("1.1\n")] {
        let (root, file) = fixture(version.unwrap_or(""));
        if version.is_none() {
            fs::remove_file(file.with_added_extension("version")).unwrap();
        }
        assert_eq!(prune_once(root.path(), "1").unwrap().files, 0);
        assert!(file.exists() && file.with_added_extension("partial").exists());
    }
}

#[test]
fn matching_partial_resumes_under_the_lock_an_unrelated_partial_goes() {
    let (root, file) = fixture("1.1");
    let partial = file.with_added_extension("partial");
    let (lock, _) = prepare(&file, &download()).unwrap();
    assert_eq!(fs::read(&partial).unwrap(), b"bytes");
    assert_eq!(
        prune_once(root.path(), "1.1").err().unwrap().code,
        "cache_locked"
    );
    drop(lock);
    assert!(!root.path().join(cache_lock::NAME).exists());
    drop(
        prepare(
            &file,
            &Download {
                target: "1.2".into(),
                ..download()
            },
        )
        .unwrap(),
    );
    assert!(!partial.exists());
    assert_eq!(
        marker_text(&file.with_added_extension("version")).unwrap(),
        "1.2"
    );
}

#[test]
fn hard_links_do_not_carry_marker_or_partial_writes_elsewhere() {
    let (root, file) = fixture("1.1");
    let marker = file.with_added_extension("version");
    let partial = file.with_added_extension("partial");
    let outside = root.path().join("another-file");
    fs::hard_link(&partial, &outside).unwrap();
    drop(prepare(&file, &download()).unwrap());
    assert!(!partial.exists());
    fs::remove_file(&marker).unwrap();
    fs::hard_link(&outside, &marker).unwrap();
    drop(prepare(&file, &download()).unwrap());
    assert_eq!(fs::read_to_string(outside).unwrap(), "bytes");
    assert_eq!(marker_text(&marker).unwrap(), "1.1");
}

fn directory_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    crate::sys::junction(target, link).unwrap();
}

#[test]
fn linked_cache_pending_and_marker_refuse_writes_outside_the_cache() {
    let (elsewhere, file) = fixture("1.0");
    let root = tempdir().unwrap();
    let link = root.path().join("cache");
    directory_link(elsewhere.path(), &link);
    for root in [&link, root.path()] {
        if root != link {
            directory_link(file.parent().unwrap(), &root.join("pending"));
        }
        assert_eq!(prune_once(root, "1").err().unwrap().code, "cache_unsafe");
        assert_eq!(
            prepare(&root.join("pending").join(SETUP), &download())
                .err()
                .unwrap()
                .code,
            "cache_unsafe"
        );
    }
    let (own, file) = fixture("1.0");
    let marker = file.with_added_extension("version");
    fs::remove_file(&marker).unwrap();
    directory_link(elsewhere.path(), &marker);
    assert_eq!(prune_once(own.path(), "1").unwrap().files, 0);
    assert_eq!(
        prepare(&file, &download()).err().unwrap().code,
        "cache_unsafe"
    );
    assert!(!own.path().join(cache_lock::NAME).exists());
    assert_eq!(
        fs::read(elsewhere.path().join("pending").join(SETUP)).unwrap(),
        b"setup"
    );
}

#[test]
fn reclaim_never_takes_a_live_owner_and_waits_before_reclaiming_an_incomplete_claim() {
    let (root, _) = fixture("1");
    let lock = root.path().join(cache_lock::NAME);
    let old = std::time::SystemTime::now() - Duration::from_secs(61);
    fs::write(
        &lock,
        format!(r#"{{"pid":{}.0,"token":"busy"}}"#, std::process::id()),
    )
    .unwrap();
    File::options()
        .write(true)
        .open(&lock)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert!(Lock::take(root.path(), Duration::ZERO).unwrap().is_none());
    for text in ["", "null", "42", "[1]", "{\"pid\":"] {
        fs::write(&lock, text).unwrap();
        assert!(
            Lock::take(root.path(), Duration::from_millis(5))
                .unwrap()
                .is_none()
        );
        File::options()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(old)
            .unwrap();
        drop(Lock::take(root.path(), Duration::ZERO).unwrap().unwrap());
    }
}

#[test]
fn simultaneous_takers_of_a_dead_lock_and_reclaim_guard_have_one_winner() {
    let root = tempdir().unwrap();
    for _ in 0..16 {
        for name in [cache_lock::NAME, "momo-updater.lock.reclaim"] {
            fs::write(
                root.path().join(name),
                r#"{"pid":999999999,"token":"ended"}"#,
            )
            .unwrap();
        }
        let held = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| Lock::take(root.path(), Duration::from_millis(50)).unwrap())
                })
                .collect();
            threads
                .into_iter()
                .filter_map(|t| t.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(held.len(), 1);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        drop(held);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn cleanup_retries_at_the_four_deadlines_and_quit_cancels_a_waiting_or_future_retry() {
    let _clock = crate::clock::TEST_CLOCK.lock().await;
    let (tx, mut stop) = tokio::sync::watch::channel(false);
    let start = tokio::time::Instant::now();
    for (i, expected) in [10, 70, 370, 1270].into_iter().enumerate() {
        assert!(retry_after(i, &mut stop).await);
        assert_eq!(start.elapsed().as_secs(), expected);
    }
    assert!(!retry_after(4, &mut stop).await);
    let wait = tokio::spawn(async move { retry_after(0, &mut stop).await });
    tokio::task::yield_now().await;
    tx.send_replace(true);
    assert!(!wait.await.unwrap());
    assert!(!retry_after(0, &mut tx.subscribe()).await);
    assert_eq!(start.elapsed().as_secs(), 1270);
}

#[cfg(windows)]
#[test]
fn a_held_installer_keeps_the_marker_until_the_next_pass() {
    use std::os::windows::fs::OpenOptionsExt;
    let (root, file) = fixture("1");
    let held = File::options()
        .read(true)
        .share_mode(0)
        .open(&file)
        .unwrap();
    let pass = prune_once(root.path(), "1").unwrap();
    assert!(pass.transient);
    assert_eq!(pass.kept, 1);
    assert!(file.with_added_extension("version").exists());
    drop(held);
    assert_eq!(prune_once(root.path(), "1").unwrap().files, 2);
}
