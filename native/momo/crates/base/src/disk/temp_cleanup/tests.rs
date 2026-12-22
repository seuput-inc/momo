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
    SystemTime::now() + TTL + Duration::from_secs(120)
}

fn sweep(profile: &Path, now: SystemTime) -> usize {
    scan(profile, profile, now)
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
    let candidates = scan(profile, profile, now);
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
    let selected = scan(profile, profile, now).pop().unwrap();
    let policy = profile.join("disk-care/cleanup.json");
    rules::set_policy(&policy, None, Some(("/disabled", &json!({"mode":"off"})))).unwrap();
    assert!(!selected.retire());
    assert!(scan(profile, profile, now).is_empty());
    fs::write(&policy, b"corrupt").unwrap();
    assert!(scan(profile, profile, now).is_empty());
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

#[test]
fn stale_worker_needs_a_private_root_an_exited_owner_and_only_disposable_contents() {
    let temp = world();
    let profile = temp.path();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(child.wait().unwrap().success());
    let root = profile.join(worker::ROOT);
    fs::create_dir(&root).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let slot = |pid, code: &str| {
        let folder = root.join(format!("{pid}-{}", code.repeat(worker::RANDOM)));
        fs::create_dir_all(folder.join("work/verification")).unwrap();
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
    let selected = scan(profile, profile, later()).pop().unwrap();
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
    use std::os::windows::fs::OpenOptionsExt;

    let temp = world();
    let name = Path::new("folder");
    let path = temp.path().join(name);
    fs::create_dir(&path).unwrap();
    let entry = Entry::at(temp.path(), name, false).unwrap();
    let cwd = || {
        File::options()
            .access_mode(1)
            .share_mode(3)
            .custom_flags(0x0200_0000)
            .open(&path)
    };
    let held = cwd().unwrap();
    assert!(entry.open_directory().is_err());
    drop(held);
    let held = entry.open_directory().unwrap();
    assert!(cwd().is_err());
    drop(held);
    assert!(cwd().is_ok());
}
