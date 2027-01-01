use super::*;
use serde_json::json;

fn world() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    rules::read_state(
        &temp.path().join("disk-care/cleanup.json"),
        crate::clock::now_ms(),
    )
    .unwrap();
    temp
}

fn stage(profile: &Path, id: &str) -> PathBuf {
    let folder = profile.join(INCOMING).join(id);
    fs::create_dir_all(folder.join("artifacts")).unwrap();
    fs::write(folder.join("session.jsonl"), b"temporary journal").unwrap();
    fs::write(folder.join("artifacts/review.log"), b"temporary evidence").unwrap();
    folder
}

fn later() -> SystemTime {
    SystemTime::now() + TRANSFER_TTL + Duration::from_secs(120)
}

// A sibling test can fork while inspection holds a descriptor, extending
// its flock or making lsof see another reader. Run each case in its own
// process so other tests cannot inherit its descriptors.
pub(in crate::disk) fn isolated_fixture_test(check: fn()) {
    const CHILD: &str = "MOMO_TEST_TEMP_FIXTURE";
    let thread = std::thread::current();
    let name = thread.name().unwrap();
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return check();
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env(CHILD, name)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// Keep a duplicate alive after unlock, just as a child could. The later
// checks on a separate fixture must still reach their callbacks.
#[cfg(target_os = "macos")]
pub(super) fn hold_fixture_reader(temp: &Path, file: &Path, now: SystemTime) -> File {
    let kept = |reason: &str| {
        let mut candidates = scan(temp, temp, now, false);
        assert_eq!(candidates.len(), 1);
        let candidate = candidates.pop().unwrap();
        let report = candidate.retire_report(&|| true, test_digest);
        assert_eq!(report.kept.get(reason), Some(&1), "{report:?}");
        assert_eq!(report.count, 0);
        assert!(file.exists());
    };
    let reader = File::open(file).unwrap();
    kept("process_open_file");
    reader.try_lock().unwrap();
    kept("fixture_busy");
    let inherited = reader.try_clone().unwrap();
    reader.unlock().unwrap();
    drop(reader);
    kept("process_open_file");
    inherited
}

#[cfg(target_os = "macos")]
mod attach {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    // The former pictures_for_a_paired_device_stay_under_the_links_frame_cap
    // fixture. Compute the filenames from its bytes as the real store does.
    fn fixture(temp: &Path, inline: bool, pid: u32) -> PathBuf {
        let root = temp.join(format!("attach-device-{}-{pid}", u8::from(inline)));
        let store = root.join("agent-attachments");
        fs::create_dir_all(&store).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
        let write = |file: PathBuf, bytes: &[u8]| {
            fs::write(&file, bytes).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
        };
        let size = if inline { 7 } else { 10 } * 1024 * 1024;
        let mut files = Vec::new();
        let mut images = Vec::new();
        let mut message = "<momo-agent-message from=\"a\" session=\"1\">\nlook\n".to_owned();
        for digit in ['1', '2'] {
            let name = format!("{}{digit}.png", if inline { 's' } else { 'p' });
            let mut bytes = vec![7; size];
            bytes[..11].copy_from_slice(b"\x89PNG\r\n\x1a\n\x01\x02\x03");
            bytes[11] = digit as u8;
            let sha = crate::sha256_hex(&bytes);
            write(store.join(&sha), &bytes);
            let mut item = json!({"sha256":sha,"name":name,"mimeType":"image/png","size":size});
            if inline && digit == '1' {
                images.push(item);
            } else {
                message.push_str(&format!("\nAttached: /up/{name}"));
                item["path"] = json!(format!("/up/{name}"));
                item["landedAt"] = json!(crate::clock::wall_ms());
                files.push(item);
            }
        }
        message.push_str("\n\n[momo dispatch d1: report with momo_report, dispatch \"d1\"]\n</momo-agent-message>");
        let outbox = json!([{
            "mark":"[momo dispatch d1:", "dispatch":1, "sessionPath":"/s/b_1.jsonl",
            "device":"dev-1","from":"/s/a_1.jsonl","body":"look","message":message,
            "attachments":{"images":images,"files":files},"streamingBehavior":"steer",
            "at":crate::clock::wall_ms(),"instance":"tab:b"
        }])
        .to_string();
        assert_eq!(outbox.len(), if inline { 713 } else { 783 });
        write(root.join("send-outbox.json"), outbox.as_bytes());
        root
    }

    #[test]
    fn only_old_paired_device_fixtures_expire_even_under_pressure() {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path();
        let pid = exited_owner();
        let both = fixture(profile, false, pid);
        let inline = profile.join(format!("attach-device-1-{pid}-ab90KL3471jKm420dJn8"));
        fs::rename(fixture(profile, true, pid), &inline).unwrap();
        fs::set_permissions(&inline, fs::Permissions::from_mode(0o700)).unwrap();
        let now = SystemTime::now();
        assert!(
            scan_in(profile, profile, later(), true, |_| Ok(()), private_temp)
                .0
                .is_empty(),
            "an arbitrary temporary root is not the private OS temp directory"
        );
        assert!(scan(profile, profile, now + Duration::from_secs(7190), true).is_empty());
        let candidates = scan(profile, profile, now + Duration::from_secs(7210), true);
        assert_eq!(candidates.len(), 2);
        for candidate in candidates {
            assert!(
                candidate.held_by(&[candidate
                    .path()
                    .join("agent-attachments")
                    .display()
                    .to_string()])
            );
            let report = candidate.retire_report(&|| true, test_digest);
            assert_eq!(report.count, 1, "{report:?}");
            assert!(report.bytes > 0);
        }
        assert!(!both.exists() && !inline.exists());
    }

    #[test]
    fn a_single_recent_or_changed_fixture_entry_holds_the_entire_pair() {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path();
        let root = fixture(profile, false, exited_owner());
        let outbox = root.join("send-outbox.json");
        let record = fs::read_to_string(&outbox).unwrap();
        let row: serde_json::Value = serde_json::from_str(&record).unwrap();
        let blob = root.join("agent-attachments").join(
            row[0]["attachments"]["files"][0]["sha256"]
                .as_str()
                .unwrap(),
        );
        let before = blob.metadata().unwrap().modified().unwrap();
        let at = later();
        File::open(&blob).unwrap().set_modified(at).unwrap();
        assert_eq!(sweep(profile, at), 0);
        File::open(&blob).unwrap().set_modified(before).unwrap();
        fs::set_permissions(&outbox, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(sweep(profile, at), 0);
        fs::set_permissions(&outbox, fs::Permissions::from_mode(0o600)).unwrap();
        let selected = scan(profile, profile, at, false).pop().unwrap();
        let changed = record.replace("look", "mine");
        let before = outbox.metadata().unwrap().modified().unwrap();
        let report = selected.retire_report(
            &|| {
                fs::write(&outbox, &changed).unwrap();
                File::open(&outbox).unwrap().set_modified(before).unwrap();
                true
            },
            test_digest,
        );
        assert_eq!(report.kept.get("changed"), Some(&1));
        assert_eq!(fs::read_to_string(outbox).unwrap(), changed);
        assert!(blob.exists());
        assert_eq!(
            fs::read_dir(root.join("agent-attachments"))
                .unwrap()
                .count(),
            2
        );
    }

    #[test]
    fn a_paired_device_folder_is_not_disposable_by_name_or_hash_alone() {
        isolated_fixture_test(check_paired_device_folder);
    }

    fn check_paired_device_folder() {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path();
        let pid = exited_owner();
        let root = fixture(profile, true, pid);
        let outbox = root.join("send-outbox.json");
        let original = fs::read_to_string(&outbox).unwrap();
        let row: serde_json::Value = serde_json::from_str(&original).unwrap();
        let store = root.join("agent-attachments");
        let png = store.join(
            row[0]["attachments"]["images"][0]["sha256"]
                .as_str()
                .unwrap(),
        );
        let bytes = fs::read(&png).unwrap();
        let kept = || {
            assert_eq!(sweep(profile, later()), 0);
            assert!(outbox.exists() && png.exists());
        };
        for (from, to) in [
            ("look", "mine"),
            ("/s/a_1.jsonl", "/s/x_1.jsonl"),
            ("dev-1", "dev-2"),
            ("s1.png", "s2.png"),
            ("image/png", "image/gif"),
            ("/up/s2.png", "/up/s1.png"),
            ("7340032", "7340033"),
            ("tab:b", "tab:c"),
            ("\"at\":", "\"other\":1,\"at\":"),
        ] {
            let altered = original.replacen(from, to, 1);
            assert_ne!(original, altered);
            fs::write(&outbox, altered).unwrap();
            kept();
        }
        let mut future = row;
        future[0]["attachments"]["files"][0]["landedAt"] = json!(9999999999999_u64);
        fs::write(&outbox, future.to_string()).unwrap();
        kept();
        fs::write(&outbox, &original).unwrap();
        for index in [0, 11, bytes.len() - 1] {
            let mut changed = bytes.clone();
            changed[index] ^= 1;
            fs::write(&png, changed).unwrap();
            kept();
        }
        fs::write(&png, &bytes).unwrap();
        let other = profile.join("elsewhere");
        fs::hard_link(&png, &other).unwrap();
        kept();
        fs::remove_file(&png).unwrap();
        link(&other, &png);
        kept();
        assert_eq!(fs::read(&other).unwrap(), bytes);
        fs::remove_file(&png).unwrap();
        fs::rename(&other, &png).unwrap();
        for extra in [root.join("notes"), store.join("lock")] {
            fs::write(&extra, "keep").unwrap();
            kept();
            fs::remove_file(extra).unwrap();
        }
        fs::rename(&png, &other).unwrap();
        assert_eq!(sweep(profile, later()), 0);
        assert!(outbox.exists());
        fs::rename(&other, &png).unwrap();
        let busy = tempfile::tempdir().unwrap();
        let pair = fixture(busy.path(), true, pid);
        let image = pair
            .join("agent-attachments")
            .join(png.file_name().unwrap());
        let _reader = hold_fixture_reader(busy.path(), &image, later());
        assert!(pair.join("send-outbox.json").exists() && image.exists());

        let vetoed = scan(profile, profile, later(), false).pop().unwrap();
        let report = vetoed.retire_report(&|| false, test_digest);
        assert_eq!(report.kept.get("state_changed"), Some(&1), "{report:?}");
        assert_eq!(report.count, 0);
        assert_eq!(fs::read_to_string(&outbox).unwrap(), original);
        assert_eq!(fs::read(&png).unwrap(), bytes);
        for suffix in [
            std::process::id().to_string(),
            format!("0{pid}"),
            format!("{pid}-extra"),
            format!("{pid}-{}", "_".repeat(20)),
            format!("{pid}-{}-x", "a".repeat(20)),
        ] {
            let changed = profile.join(format!("attach-device-1-{suffix}"));
            fs::rename(&root, &changed).unwrap();
            assert_eq!(sweep(profile, later()), 0);
            fs::rename(&changed, &root).unwrap();
        }
        assert_eq!(sweep(profile, later()), 1);
    }
}

fn sweep(profile: &Path, now: SystemTime) -> usize {
    scan(profile, profile, now, false)
        .into_iter()
        .map(Candidate::retire)
        .filter(|removed| *removed)
        .count()
}

fn link(target: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    #[cfg(windows)]
    crate::sys::junction(target, at).unwrap();
}

#[test]
fn only_stale_terminal_transfers_go_and_decisions_remain() {
    let temp = world();
    let profile = temp.path();
    let record = profile.join("session-handoffs-in.json");
    let rows = json!({
        "transfer-1":{"from":"peer","state":{"kind":"done","path":"session.jsonl"}},
        "transfer-2":{"from":"peer","state":{"kind":"aborted"}},
        "transfer-3":{"from":"peer","state":{"kind":"staged"}},
        "transfer-4":{"from":"peer","state":{"kind":"committing"}},
        "transfer-5":{"from":"peer","state":{"kind":"done"}},
        "transfer-6":{"from":"peer","state":{"kind":"aborted"}},
        "transfer-7":{"from":"peer","state":{"kind":"aborted"}}
    })
    .to_string();
    fs::write(&record, &rows).unwrap();
    let dirs: Vec<_> = (1..=8)
        .map(|i| stage(profile, &format!("transfer-{i}")))
        .collect();
    fs::write(dirs[5].join("notes.txt"), b"mine").unwrap();
    let now = later();
    File::options()
        .write(true)
        .open(dirs[6].join("artifacts/review.log"))
        .unwrap()
        .set_modified(now - Duration::from_secs(1))
        .unwrap();
    assert_eq!(sweep(profile, SystemTime::now()), 0);
    assert_eq!(sweep(profile, now), 2);
    assert!(dirs[..2].iter().all(|p| !p.exists()));
    assert!(dirs[2..].iter().all(|p| p.join("session.jsonl").exists()));
    assert_eq!(fs::read_to_string(record).unwrap(), rows);
}

#[test]
fn unrelated_handoffs_do_not_restart_the_ttl_and_the_selected_decision_must_still_match() {
    let temp = world();
    let profile = temp.path();
    let record = profile.join("session-handoffs-in.json");
    let mut rows = json!({
        "transfer-1":{"from":"peer","state":{"kind":"done","path":"session.jsonl"}},
        "transfer-2":{"from":"peer","state":{"kind":"aborted"}},
        "transfer-3":{"from":"peer","state":{"kind":"committing"}}
    });
    let done = stage(profile, "transfer-1");
    let aborted = stage(profile, "transfer-2");
    let active = stage(profile, "transfer-3");
    let now = later();
    let save = |rows: &serde_json::Value| {
        fs::write(&record, rows.to_string()).unwrap();
        File::options()
            .write(true)
            .open(&record)
            .unwrap()
            .set_modified(now)
            .unwrap();
    };
    save(&rows);
    let candidates = scan(profile, profile, now, false);
    assert_eq!(candidates.len(), 2);
    rows["transfer-2"]["from"] = json!("other");
    rows["transfer-4"] = json!({"from":"other","state":{"kind":"staged"}});
    save(&rows);
    for item in candidates {
        let expected = item.path().ends_with("transfer-1");
        assert_eq!(item.retire(), expected);
    }
    assert!(!done.exists());
    assert!(aborted.exists());
    assert!(active.exists());
    assert_eq!(sweep(profile, now), 1);
    assert!(!aborted.exists());
    assert!(active.exists());
}

#[test]
fn changed_policy_or_unknown_state_keeps_previously_selected_folders() {
    let temp = world();
    let profile = temp.path();
    let record = profile.join("session-handoffs-in.json");
    fs::write(
        &record,
        r#"{"transfer-1":{"from":"peer","state":{"kind":"aborted"}}}"#,
    )
    .unwrap();
    let folder = stage(profile, "transfer-1");
    let now = later();
    let selected = scan(profile, profile, now, false).pop().unwrap();
    let policy = profile.join("disk-care/cleanup.json");
    rules::set_policy(&policy, None, Some(("/disabled", &json!({"mode":"off"})))).unwrap();
    assert!(!selected.retire());
    assert!(scan(profile, profile, now, false).is_empty());
    fs::write(&policy, b"corrupt").unwrap();
    assert!(scan(profile, profile, now, false).is_empty());
    assert!(folder.join("session.jsonl").exists());
}

#[test]
fn links_and_protected_entries_keep_the_whole_tree() {
    let temp = world();
    let profile = temp.path();
    let outside = profile.join("outside");
    fs::create_dir(&outside).unwrap();
    let keep = outside.join("keep");
    fs::write(&keep, b"mine").unwrap();
    let mut rows = BTreeMap::new();
    for (i, name) in [
        ".git",
        "MEMORY.md",
        "saved.json",
        "sessions",
        "items.sqlite3",
        "bots.json",
        "prefs.json",
        "link",
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("transfer-{i}");
        let path = stage(profile, &id).join("artifacts").join(name);
        if name == "link" {
            link(&outside, &path);
        } else {
            fs::write(path, b"keep").unwrap();
        }
        rows.insert(id, json!({"from":"peer","state":{"kind":"aborted"}}));
    }
    rows.insert(
        "transfer-link".into(),
        json!({"from":"peer","state":{"kind":"aborted"}}),
    );
    link(&outside, &profile.join(INCOMING).join("transfer-link"));
    fs::write(
        profile.join("session-handoffs-in.json"),
        serde_json::to_vec(&rows).unwrap(),
    )
    .unwrap();
    assert_eq!(sweep(profile, later()), 0);
    assert!(keep.exists());
    for id in rows.keys().filter(|id| *id != "transfer-link") {
        assert!(
            profile
                .join(INCOMING)
                .join(id)
                .join("session.jsonl")
                .exists()
        );
    }
}

pub(super) fn exited_owner() -> u32 {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(child.wait().unwrap().success());
    pid
}

fn private_root(profile: &Path) -> PathBuf {
    let root = profile.join(worker::ROOT);
    fs::create_dir(&root).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    }
    root
}

fn abandoned_slot(profile: &Path) -> PathBuf {
    let root = private_root(profile);
    let slot = root.join(format!("{}-{}", exited_owner(), "a".repeat(worker::RANDOM)));
    fs::create_dir_all(slot.join("work")).unwrap();
    fs::write(slot.join(worker::CLOSED), worker::identity(&slot).unwrap()).unwrap();
    slot
}

#[test]
fn worker_scratch_keep_blocks_idle_and_pressure_sweeps_even_after_selection() {
    for pressure in [false, true] {
        for location in ["work/KEEP.txt", "KEEP.txt"] {
            let temp = tempfile::tempdir().unwrap();
            let profile = temp.path();
            let slot = abandoned_slot(profile);
            fs::write(slot.join("work/progress"), "draft").unwrap();
            let selected = scan(profile, profile, later(), pressure).pop().unwrap();
            let report = selected.retire_report(
                &|| {
                    fs::write(slot.join(location), "retain").unwrap();
                    true
                },
                #[cfg(target_os = "macos")]
                test_digest,
            );
            assert_eq!(report.count, 0);
            assert_eq!(report.kept.get("worker_keep"), Some(&1));
            assert!(scan(profile, profile, later(), pressure).is_empty());
            assert_eq!(
                fs::read_to_string(slot.join("work/progress")).unwrap(),
                "draft"
            );
            assert_eq!(fs::read_to_string(slot.join(location)).unwrap(), "retain");
        }
    }
}

#[test]
fn worker_scratch_interrupted_cleanup_keeps_unidentified_remnants_on_restart() {
    // Model the state left behind, without assuming how the other file disappeared.
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    let root = private_root(profile);
    let pid = exited_owner();
    let mut remnants = Vec::new();
    for (code, receipt, keep) in [
        ("u", Some(format!("session-{}", "a".repeat(64))), None),
        ("l", None, None),
        ("c", Some("closed".into()), None),
        ("k", Some(worker::CLOSED.into()), Some("KEEP.txt")),
        ("w", Some(worker::CLOSED.into()), Some("work/KEEP.txt")),
        ("f", Some(worker::CLOSED.into()), None),
    ] {
        let slot = root.join(format!("{pid}-{}", code.repeat(worker::RANDOM)));
        fs::create_dir_all(slot.join("work")).unwrap();
        if let Some(receipt) = receipt {
            fs::write(slot.join(receipt), worker::identity(&slot).unwrap()).unwrap();
        }
        let lost = slot.join("work/first");
        fs::write(&lost, "first").unwrap();
        fs::write(slot.join("work/second"), "remaining").unwrap();
        fs::remove_file(lost).unwrap();
        if let Some(keep) = keep {
            fs::write(slot.join(keep), "retain").unwrap();
        }
        remnants.push((slot, code == "f", keep));
    }
    for (now, pressure, expired) in [
        (SystemTime::now(), false, false),
        (later(), false, true),
        (later(), true, true),
    ] {
        for candidate in scan(profile, profile, now, pressure) {
            candidate.retire();
        }
        for (slot, finished, keep) in &remnants {
            if *finished && expired {
                assert!(!slot.exists());
                continue;
            }
            assert_eq!(
                fs::read_to_string(slot.join("work/second")).as_deref().ok(),
                Some("remaining"),
                "{slot:?}, pressure={pressure}"
            );
            if let Some(keep) = keep {
                assert_eq!(fs::read(slot.join(keep)).unwrap(), b"retain");
            }
        }
    }
}

#[test]
fn worker_scratch_restart_does_not_prove_an_unidentified_session_finished() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    let root = private_root(profile);
    let slot = root.join(format!("{}-{}", exited_owner(), "r".repeat(worker::RANDOM)));
    fs::create_dir_all(slot.join("work")).unwrap();
    let progress = slot.join("work/progress");
    fs::write(&progress, "in flight").unwrap();
    for pressure in [true, false] {
        assert!(scan(profile, profile, later(), pressure).is_empty());
        assert_eq!(fs::read_to_string(&progress).unwrap(), "in flight");
    }
    let closed = slot.join(worker::CLOSED);
    fs::write(&closed, "0".repeat(64)).unwrap();
    assert!(scan(profile, profile, later(), true).is_empty());
    fs::write(&closed, worker::identity(&slot).unwrap()).unwrap();
    let selected = scan(profile, profile, later(), true).pop().unwrap();
    fs::remove_file(closed).unwrap();
    assert!(!selected.retire());
    assert_eq!(fs::read_to_string(progress).unwrap(), "in flight");
}

#[test]
fn worker_scratch_deleted_session_needs_an_idle_unchanged_lease_and_current_proof() {
    // Both the active worker and each rejected inspection briefly own the same lease.
    isolated_fixture_test(check_deleted_session_lease);
}

fn check_deleted_session_lease() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    let slot = abandoned_slot(profile);
    let progress = slot.join("work/progress");
    fs::write(&progress, "keep").unwrap();
    let marker = format!("session-{}", crate::sha256_hex(b"saved"));
    let receipt = slot.join(&marker);
    let pending = slot.join("pending");
    fs::rename(slot.join(worker::CLOSED), &pending).unwrap();
    let idle = Arc::new(AtomicBool::new(true));
    let current = idle.clone();
    let mut deleted = worker::Deletions::new();
    deleted.insert(marker, Arc::new(move || current.load(Ordering::SeqCst)));
    let candidates = || {
        scan_with_deletions(
            profile,
            profile,
            later(),
            true,
            &deleted,
            #[cfg(target_os = "macos")]
            |_| Ok(()),
            #[cfg(target_os = "macos")]
            |_| true,
        )
        .0
    };
    assert!(candidates().is_empty(), "pending");
    fs::rename(&pending, &receipt).unwrap();
    assert!(scan(profile, profile, later(), true).is_empty(), "no proof");
    for location in ["KEEP.txt", "work/KEEP.txt"] {
        let keep = slot.join(location);
        let selected = candidates().pop().unwrap();
        let report = selected.retire_report(
            &|| {
                fs::write(&keep, "retain").unwrap();
                true
            },
            #[cfg(target_os = "macos")]
            test_digest,
        );
        assert_eq!(report.kept.get("worker_keep"), Some(&1));
        assert!(candidates().is_empty());
        assert_eq!(fs::read_to_string(&progress).unwrap(), "keep");
        fs::rename(keep, profile.join(location.replace('/', "-"))).unwrap();
    }
    for legacy in ["closed", "unknown"] {
        let old = slot.join(legacy);
        fs::rename(&receipt, &old).unwrap();
        assert!(candidates().is_empty());
        fs::rename(&old, &receipt).unwrap();
    }
    fs::rename(slot.join("work"), profile.join("partial")).unwrap();
    assert!(candidates().is_empty());
    fs::rename(profile.join("partial"), slot.join("work")).unwrap();
    let candidate = candidates().pop().unwrap();
    idle.store(false, Ordering::SeqCst);
    assert!(!candidate.retire());
    assert!(candidates().is_empty());
    idle.store(true, Ordering::SeqCst);
    let candidate = candidates().pop().unwrap();
    let active = fs::File::options()
        .read(true)
        .write(true)
        .open(&receipt)
        .unwrap();
    active.try_lock().unwrap();
    assert!(!candidate.retire());
    drop(active);
    let candidate = candidates().pop().unwrap();
    fs::rename(slot.join("work"), profile.join("original")).unwrap();
    fs::create_dir(slot.join("work")).unwrap();
    fs::write(&progress, "unrelated").unwrap();
    assert!(!candidate.retire());
    assert_eq!(fs::read_to_string(&progress).unwrap(), "unrelated");
    fs::rename(slot.join("work"), profile.join("replacement")).unwrap();
    fs::rename(profile.join("original"), slot.join("work")).unwrap();
    assert_eq!(fs::read_to_string(&progress).unwrap(), "keep");
    let report = candidates().pop().unwrap().retire_report(
        &|| true,
        #[cfg(target_os = "macos")]
        test_digest,
    );
    assert_eq!(report.count, 1, "{report:?}");
    assert!(!slot.exists());
}

#[test]
fn abandoned_worker_is_disposable_after_two_hours_even_without_workspace_cleanup() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    let slot = abandoned_slot(profile);
    let target = slot.join("work/before-artifacts/apps/workspace/native/target");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("unit.rlib"), b"compiler output").unwrap();
    let now = SystemTime::now();
    assert_eq!(sweep(profile, now + Duration::from_secs(7190)), 0);
    assert_eq!(sweep(profile, now + Duration::from_secs(7210)), 1);
    assert!(!slot.exists());
    assert!(!profile.join("disk-care/cleanup.json").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn a_nonwritable_worker_directory_does_not_leave_a_partly_removed_slot() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let temp = world();
    let profile = temp.path();
    let slot = abandoned_slot(profile);
    let work = slot.join("work");
    let locked = work.join("nested");
    fs::create_dir(&locked).unwrap();
    let file = locked.join("output");
    fs::write(&file, b"generated").unwrap();
    // Aliases go before ordinary files regardless of directory enumeration order.
    let alias = work.join("alias");
    symlink("nested/output", &alias).unwrap();
    let retire = |go| {
        scan(profile, profile, later(), false)
            .pop()
            .unwrap()
            .retire_report(&|| go, test_digest)
    };
    // An exhausted descriptor table can leave scan empty. Restore the fixture
    // before propagating a panic, without holding it open during the lsof check.
    let dir = entry::directory(&locked).unwrap();
    let id = entry::identity(&dir).unwrap();
    let original = dir.metadata().unwrap().permissions();
    dir.set_permissions(fs::Permissions::from_mode(0o555))
        .unwrap();
    drop(dir);
    let attempts = std::panic::catch_unwind(|| (retire(false), retire(true)));
    let dir = entry::directory(&locked).unwrap();
    assert_eq!(entry::identity(&dir).unwrap(), id);
    let before_restore = dir.metadata();
    dir.set_permissions(original).unwrap();
    drop(dir);
    let (held, denied) = attempts.unwrap_or_else(|panic| std::panic::resume_unwind(panic));

    assert_eq!(held.kept.get("state_changed"), Some(&1));
    assert_eq!(held.failed, 0);
    assert_eq!(denied.failed, 1);
    assert_eq!(denied.totals(), (0, 0));
    assert_eq!(before_restore.unwrap().permissions().mode() & 0o777, 0o555);
    assert!(file.exists() && alias.is_symlink());
    // Only the parent of an entry needs to be writable.
    let empty = work.join("empty");
    fs::create_dir(&empty).unwrap();
    fs::set_permissions(&empty, fs::Permissions::from_mode(0o555)).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(retire(true).count, 1);
    assert!(!slot.exists());
}

#[cfg(target_os = "macos")]
#[test]
fn only_a_killed_core_that_owned_the_slot_shortens_the_grace_period() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    let slot = abandoned_slot(profile);
    let pid = worker::owner(&slot).unwrap();
    let created = slot.metadata().unwrap().created().unwrap();
    let at = created
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let shell = json!({"event":"shell.started","t":100,"at":at-10000,"pid":77});
    let started = json!({"event":"core.started","t":200,"generation":1,"pid":pid,"ready":true});
    let ended =
        json!({"event":"core.ended","t":15100,"generation":1,"code":null,"signal":"SIGKILL"});
    let write = |events: &[&serde_json::Value]| {
        let mut text = String::new();
        for row in events {
            text.push_str(&row.to_string());
            text.push('\n');
        }
        fs::write(profile.join("tauri-shell.jsonl"), text).unwrap();
    };
    let after = created + Duration::from_secs(930);
    let mut wrong_pid = started.clone();
    wrong_pid["pid"] = json!(pid + 1);
    let mut newer = started.clone();
    newer["t"] = json!(12000);
    let mut restart = shell.clone();
    restart["at"] = json!(at + 1000);
    let mut normal = ended.clone();
    normal["signal"] = json!(null);
    let mut other = ended.clone();
    other["generation"] = json!(2);
    for events in [
        vec![&started, &ended],
        vec![&shell, &wrong_pid, &ended],
        vec![&shell, &newer, &ended],
        vec![&shell, &started, &normal],
        vec![&shell, &started, &other],
        vec![&shell, &started, &restart, &ended],
        vec![&shell, &started, &started, &ended],
    ] {
        write(&events);
        assert_eq!(sweep(profile, after), 0, "{events:?}");
    }
    write(&[&shell, &started, &ended]);
    assert_eq!(sweep(profile, created + Duration::from_secs(903)), 0);
    assert_eq!(sweep(profile, after), 1);
    assert!(!slot.exists());
}

#[cfg(unix)]
#[test]
fn pressure_reclaims_only_the_abandoned_workers_internal_cargo_links() {
    use std::os::unix::fs::MetadataExt;
    let temp = world();
    let profile = temp.path();
    let policy = profile.join("disk-care/cleanup.json");
    rules::set_policy(&policy, None, Some(("/disabled", &json!({"mode":"off"})))).unwrap();
    let slot = abandoned_slot(profile);
    let target = slot.join("work/before-artifacts/apps/workspace/native/target");
    fs::create_dir_all(target.join("debug/deps")).unwrap();
    fs::write(
        target.join("CACHEDIR.TAG"),
        b"Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();
    let artifact = target.join("debug/deps/app-123");
    fs::write(&artifact, b"compiler output").unwrap();
    fs::hard_link(&artifact, target.join("debug/app")).unwrap();
    let lock = File::create(target.join("debug/.cargo-build-lock")).unwrap();
    lock.try_lock().unwrap();
    let now = SystemTime::now();
    let recover = |seconds| {
        scan(profile, profile, now + Duration::from_secs(seconds), true)
            .into_iter()
            .any(Candidate::retire)
    };
    assert!(!recover(920), "a running Cargo build owns the lock");
    assert!(artifact.exists());
    drop(lock);
    assert!(!recover(880), "too recent even under pressure");
    let external = profile.join("mine");
    fs::hard_link(&artifact, &external).unwrap();
    assert!(!recover(920), "a hard link leads outside");
    assert_eq!(fs::read(&external).unwrap(), b"compiler output");
    fs::remove_file(external).unwrap();
    let key = target.join("forgotten.pem");
    fs::write(&key, b"private").unwrap();
    assert!(!recover(920));
    assert!(key.exists() && artifact.exists());
    fs::remove_file(key).unwrap();
    let expected = [
        slot.join(worker::CLOSED),
        artifact,
        target.join("CACHEDIR.TAG"),
        target.join("debug/.cargo-build-lock"),
    ]
    .iter()
    .map(|path| path.metadata().unwrap().blocks() * 512)
    .sum::<u64>();
    let selected = scan(profile, profile, now + Duration::from_secs(920), true)
        .pop()
        .unwrap();
    let report = selected.retire_report(
        &|| true,
        #[cfg(target_os = "macos")]
        test_digest,
    );
    assert_eq!(report.totals(), (expected, 1));
    assert!(!slot.exists());
}

#[cfg(unix)]
#[test]
fn worker_links_must_stay_in_the_same_work_directory_at_every_step() {
    use std::os::unix::fs::symlink;
    let temp = world();
    let profile = temp.path();
    let slot = abandoned_slot(profile);
    let target = slot.join("work/nested/target");
    fs::create_dir_all(target.join("debug/deps")).unwrap();
    fs::write(target.join("debug/deps/built"), b"generated").unwrap();
    let alias = target.join("debug/app");
    let outside = profile.join("mine");
    fs::write(&outside, b"keep").unwrap();
    for bad in [
        outside.as_path(),
        Path::new("app"),
        Path::new("gone"),
        Path::new("../../../.."),
    ] {
        symlink(bad, &alias).unwrap();
        assert_eq!(sweep(profile, later()), 0);
        assert!(alias.is_symlink());
        fs::remove_file(&alias).unwrap();
    }
    symlink("deps/built", &alias).unwrap();
    symlink("debug/app", target.join("app")).unwrap();
    let lock = target.join("debug/.cargo-lock");
    symlink("deps/built", &lock).unwrap();
    assert_eq!(
        sweep(profile, later()),
        0,
        "a Cargo lock must be a regular file"
    );
    assert!(lock.is_symlink() && alias.is_symlink());
    fs::remove_file(lock).unwrap();
    assert_eq!(sweep(profile, later()), 1);
    assert!(!slot.exists());
    assert_eq!(fs::read(&outside).unwrap(), b"keep");
}

#[test]
fn stale_worker_needs_a_private_root_an_exited_owner_and_only_disposable_contents() {
    let temp = world();
    let profile = temp.path();
    let pid = exited_owner();
    let root = private_root(profile);
    let slot = |pid, code: &str| {
        let folder = root.join(format!("{pid}-{}", code.repeat(worker::RANDOM)));
        fs::create_dir_all(folder.join("work/verification")).unwrap();
        fs::write(
            folder.join(worker::CLOSED),
            worker::identity(&folder).unwrap(),
        )
        .unwrap();
        fs::write(folder.join("work/verification/review.log"), b"report").unwrap();
        folder
    };
    let live = slot(std::process::id(), "a");
    let stale = slot(pid, "b");
    let malformed = slot(pid, "_");
    let extra = slot(pid, "d");
    fs::write(extra.join("document.txt"), b"keep").unwrap();
    let recent = slot(pid, "e");
    let linked = slot(pid, "f");
    let user = profile.join("momo-review-mine");
    fs::create_dir(&user).unwrap();
    fs::write(user.join("notes.txt"), b"mine").unwrap();
    link(&user, &linked.join("work/link"));
    let now = later();
    File::options()
        .write(true)
        .open(recent.join("work/verification/review.log"))
        .unwrap()
        .set_modified(now - Duration::from_secs(1))
        .unwrap();
    assert_eq!(sweep(profile, SystemTime::now()), 0);
    assert_eq!(sweep(profile, now), 1);
    assert!(!stale.exists());
    for kept in [live, malformed, extra, recent, linked] {
        assert!(kept.join("work/verification/review.log").exists());
    }
    assert!(user.join("notes.txt").exists());
}

#[cfg(target_os = "macos")]
pub(super) fn test_digest(body: &[u8], hash: &str) -> bool {
    // Verified against the complete transformHook output, including the
    // inline map. The production caller supplies the real digest function.
    hash == "ad3822eb236215eab423b4a915c05c415687d8fe"
        && body.len() == 473
        && body.starts_with(b"\"use strict\";")
}

#[cfg(target_os = "macos")]
fn transform_cache(temp: &Path) -> PathBuf {
    use base64::{Engine, engine::general_purpose::STANDARD};
    // The layout and output from the pinned Playwright 1.66.1 transformHook.
    let root = temp.join(format!(
        "playwright-transform-cache-{}",
        crate::sys::own_uid()
    ));
    let shard = root.join("00");
    fs::create_dir_all(&shard).unwrap();
    let stem = shard.join("00ab6ad6cb_f487238_fooe2e");
    let map = r#"{"version":3,"names":["count","exports"],"sources":["foo.e2e.ts"],"sourcesContent":["export const count: number = 3;"],"mappings":";;;;;;AAAO,MAAMA,KAAa,GAAAC,OAAA,CAAAD,KAAA,GAAG,CAAC","ignoreList":[]}"#;
    let code = format!(
        r#"// ad3822eb236215eab423b4a915c05c415687d8fe
"use strict";

Object.defineProperty(exports, "__esModule", {{
  value: true
}});
exports.count = void 0;
const count = exports.count = 3;
//# sourceMappingURL=data:application/json;charset=utf-8;base64,{}"#,
        STANDARD.encode(map)
    );
    fs::write(stem.with_extension("js"), code).unwrap();
    fs::write(stem.with_extension("map"), map).unwrap();
    root
}

#[cfg(target_os = "macos")]
#[test]
fn retired_playwright_transforms_need_format_proof_and_their_own_idle_period() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    let root = transform_cache(profile);
    let now = SystemTime::now();
    let run = |seconds, pressure| {
        scan(
            profile,
            profile,
            now + Duration::from_secs(seconds),
            pressure,
        )
        .into_iter()
        .any(Candidate::retire)
    };
    assert!(!run(1790, true));
    assert!(!run(7000, false));
    assert!(run(1810, true));
    assert!(!root.exists());
    transform_cache(profile);
    let unknown = root.join("00/mine.ts");
    fs::write(&unknown, b"keep").unwrap();
    assert!(!run(7300, false));
    assert!(unknown.exists());
    fs::remove_file(unknown).unwrap();
    assert!(run(7300, false));
    assert!(!root.exists());
}

#[cfg(target_os = "macos")]
#[test]
fn an_unproven_or_recent_shard_keeps_only_its_own_files() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    let root = transform_cache(profile);
    let temporary = root.join("leftover.tmp");
    fs::write(&temporary, b"preserve").unwrap();
    let user = root.join("ab");
    fs::create_dir(&user).unwrap();
    fs::write(user.join("mine.txt"), b"keep").unwrap();
    link(&user, &root.join("bc"));
    let recent = root.join("cd");
    fs::create_dir(&recent).unwrap();
    let now = SystemTime::now() + Duration::from_secs(7300);
    File::open(&recent).unwrap().set_modified(now).unwrap();
    // A root mtime from a write to a different shard is not a shared lease.
    File::open(&root).unwrap().set_modified(now).unwrap();
    let selected = scan(profile, profile, now, false).pop().unwrap();
    let report = selected.retire_report(&|| true, test_digest);
    assert_eq!(report.count, 1);
    assert_eq!(report.failed, 0);
    assert_eq!(report.kept.get("unexpected_entry"), Some(&2));
    assert_eq!(report.kept.get("recent"), Some(&1));
    assert_eq!(report.kept.get("unproven_cache"), Some(&1));
    assert!(!root.join("00").exists());
    assert!(temporary.exists() && recent.exists() && root.join("bc").is_symlink());
    assert_eq!(fs::read(user.join("mine.txt")).unwrap(), b"keep");
}

#[cfg(target_os = "macos")]
#[test]
fn a_new_reader_or_changed_map_prevents_final_transform_removal() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    let root = transform_cache(profile);
    let item = scan_in(
        profile,
        profile,
        later(),
        false,
        |_| {
            if ACTIVE.load(Ordering::Acquire) {
                Err("playwright_busy")
            } else {
                Ok(())
            }
        },
        |_| true,
    )
    .0
    .pop()
    .unwrap();
    ACTIVE.store(true, Ordering::Release);
    assert!(!item.retire());
    let stem = root.join("00/00ab6ad6cb_f487238_fooe2e");
    fs::write(stem.with_extension("map"), b"personal").unwrap();
    assert_eq!(sweep(profile, later()), 0);
    assert!(stem.with_extension("js").exists());
    assert_eq!(fs::read(stem.with_extension("map")).unwrap(), b"personal");
    fs::remove_file(stem.with_extension("map")).unwrap();
    assert_eq!(sweep(profile, later()), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn a_body_that_no_longer_matches_its_digest_stays() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    let root = transform_cache(profile);
    let candidate = scan(profile, profile, later(), false).pop().unwrap();
    let report = candidate.retire_report(&|| true, |body, hash| {
        assert!(test_digest(body, hash));
        false
    });
    assert_eq!(report.count, 0);
    assert_eq!(report.kept.get("unproven_cache"), Some(&1));
    assert!(root.join("00/00ab6ad6cb_f487238_fooe2e.js").exists());
}

#[cfg(unix)]
#[test]
fn a_process_working_in_abandoned_scratch_keeps_it() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    let folder = abandoned_slot(profile).join("work");
    let mut child = std::process::Command::new("/bin/cat")
        .current_dir(&folder)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let removed = sweep(profile, later());
    assert!(child.wait().unwrap().success());
    assert_eq!(removed, 0);
    assert!(folder.exists());
    assert_eq!(sweep(profile, later()), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn an_open_file_outside_the_holders_cwd_preserves_the_slot() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    let slot = abandoned_slot(profile);
    let log = slot.join("work/held.log");
    let mut child = std::process::Command::new("/bin/cat")
        .current_dir(profile)
        .stdin(std::process::Stdio::piped())
        .stdout(File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let removed = sweep(profile, later());
    assert!(child.wait().unwrap().success());
    assert_eq!(removed, 0);
    assert!(log.exists());
    assert_eq!(sweep(profile, later()), 1);
}

#[test]
fn late_admission_failure_preserves_the_inspected_trees() {
    let temp = world();
    let profile = temp.path();
    let slot = abandoned_slot(profile);
    let folder = stage(profile, "transfer-1");
    fs::write(
        profile.join("session-handoffs-in.json"),
        r#"{"transfer-1":{"from":"peer","state":{"kind":"aborted"}}}"#,
    )
    .unwrap();
    #[cfg(target_os = "macos")]
    let cache = transform_cache(profile);
    let candidates = scan(profile, profile, later(), false);
    assert_eq!(
        candidates.len(),
        if cfg!(target_os = "macos") { 3 } else { 2 }
    );
    for item in candidates {
        let report = item.retire_report(
            &|| false,
            #[cfg(target_os = "macos")]
            test_digest,
        );
        assert_eq!(report.kept.get("state_changed"), Some(&1));
        assert_eq!(report.count, 0);
    }
    assert!(slot.join("work").exists() && folder.join("session.jsonl").exists());
    #[cfg(target_os = "macos")]
    assert!(cache.join("00").exists());
}

#[test]
fn a_session_inside_the_folder_holds_it_and_a_replacement_cannot_inherit_approval() {
    let temp = world();
    let profile = temp.path();
    let record = profile.join("session-handoffs-in.json");
    fs::write(
        record,
        r#"{"transfer-1":{"from":"peer","state":{"kind":"aborted"}}}"#,
    )
    .unwrap();
    let folder = stage(profile, "transfer-1");
    let selected = scan(profile, profile, later(), false).pop().unwrap();
    let cwd = selected
        .path()
        .join("artifacts")
        .to_string_lossy()
        .into_owned();
    assert!(selected.held_by(&[cwd]));
    assert!(!selected.held_by(&[format!("{}-other", selected.path().display())]));
    let moved = profile.join("moved");
    fs::rename(&folder, &moved).unwrap();
    stage(profile, "transfer-1");
    assert!(!selected.retire());
    assert!(folder.join("session.jsonl").exists());
    assert!(moved.join("session.jsonl").exists());
}

#[cfg(windows)]
#[test]
fn a_cleanup_handle_and_a_cwd_denying_delete_sharing_exclude_each_other() {
    let temp = world();
    let name = Path::new("folder");
    let path = temp.path().join(name);
    fs::create_dir(&path).unwrap();
    let entry = Entry::at(temp.path(), name, false).unwrap();
    let cwd = || super::super::facts::tests::open_as_cwd(&path);
    let held = cwd().unwrap();
    assert!(entry.open_directory().is_err());
    drop(held);
    let held = entry.open_directory().unwrap();
    assert!(cwd().is_err());
    drop(held);
    assert!(cwd().is_ok());
}
