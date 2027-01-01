use super::*;
use serde_json::json;

const ROOM: &str = "room-fixture";
const MAIN: &str = "# 기억\r\n- [분류](memory/topic.md)\r\n";
const ATTACHED: &[u8] = b"\xff\0binary\r\n";

struct Side {
    home: tempfile::TempDir,
    root: PathBuf,
    bots: Folders,
}

impl Side {
    fn new(local: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let bot = home.path().join(local);
        fs::create_dir(&bot).unwrap();
        Self {
            root: home.path().join("room-files"),
            bots: BTreeMap::from([("bot-source".into(), bot)]),
            home,
        }
    }

    fn folder(&self) -> &Path {
        &self.bots["bot-source"]
    }

    fn seed(&self) -> RoomFile {
        let file = RoomFile {
            path: format!("{ROOM}/{}/자료.bin", uploads::uuid()),
            name: "자료.bin".into(),
            mime_type: "application/octet-stream".into(),
            size: ATTACHED.len() as u64,
        };
        let path = file.at(&self.root).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, ATTACHED).unwrap();
        fs::create_dir_all(self.folder().join("memory/history")).unwrap();
        for (rel, text) in [
            (MEMORY_FILE, MAIN),
            ("memory/topic.md", "주제"),
            ("memory/archive.md", ""),
            ("memory/history/day.md", "- past"),
            ("SOUL.md", "local soul"),
            ("settings.json", "{}"),
            ("memory/topics.db", "excluded"),
            ("memory/history/other.json", "excluded"),
        ] {
            fs::write(self.folder().join(rel), text).unwrap();
        }
        file
    }

    fn bundle(&self, file: &RoomFile) -> R<Bundle> {
        export(ROOM, &self.root, std::slice::from_ref(file), &self.bots)
    }

    fn receive(&self, file: &RoomFile, bundle: &Bundle, commit: bool) -> R<()> {
        apply(
            ROOM,
            &self.root,
            std::slice::from_ref(file),
            &self.bots,
            bundle,
            commit,
        )
    }
}

#[test]
fn post_and_mapped_bot_reopen_only_their_own_files() {
    let from = Side::new("bot-source");
    let file = from.seed();
    fs::write(from.root.join("other-room"), "excluded").unwrap();
    let pack = export(ROOM, &from.root, &[file.clone(), file.clone()], &from.bots).unwrap();
    assert_eq!(pack.entries.len(), 5);
    let wire = serde_json::to_vec(&pack).unwrap();
    assert!(
        !std::str::from_utf8(&wire)
            .unwrap()
            .contains(from.folder().to_str().unwrap())
    );
    let to = Side::new("bot-different");
    let pack: Bundle = serde_json::from_slice(&wire).unwrap();
    to.receive(&file, &pack, false).unwrap();
    assert!(!to.root.exists());
    assert!(!to.folder().join(MEMORY_FILE).exists());
    to.receive(&file, &pack, true).unwrap();
    to.receive(&file, &pack, true).unwrap();
    for side in [&from, &to] {
        assert_eq!(fs::read(file.at(&side.root).unwrap()).unwrap(), ATTACHED);
        for (rel, expected) in [
            (MEMORY_FILE, MAIN),
            ("memory/topic.md", "주제"),
            ("memory/archive.md", ""),
            ("memory/history/day.md", "- past"),
        ] {
            let read = bot_files::file_request(side.folder(), &json!({"file":rel})).unwrap();
            assert_eq!(read["content"], expected);
            assert_eq!(read["topics"], json!(["archive.md", "topic.md"]));
            assert_eq!(read["history"], json!(["day.md"]));
        }
    }
    assert!(!to.root.join("other-room").exists());
    for rel in [
        "SOUL.md",
        "settings.json",
        "memory/topics.db",
        "memory/history/other.json",
    ] {
        assert!(!to.folder().join(rel).exists());
        assert!(from.folder().join(rel).exists());
    }
}

#[test]
fn preflight_checks_every_file_before_writing_and_a_retry_keeps_existing_bytes() {
    let from = Side::new("one");
    let file = from.seed();
    let pack = from.bundle(&file).unwrap();
    let to = Side::new("two");
    fs::create_dir(to.folder().join("memory")).unwrap();
    let topic = to.folder().join("memory/topic.md");
    fs::write(&topic, "mine").unwrap();
    let imported = to
        .folder()
        .join(transferred_memory(ROOM, "bot-source", "memory/topic.md"));
    fs::write(&imported, "previous transfer").unwrap();
    for commit in [false, true] {
        let why = to.receive(&file, &pack, commit).unwrap_err().message();
        assert!(why.contains("memory/topic.md") && why.contains("bot-source"));
        assert!(!why.contains("mine") && !why.contains("주제"));
        assert!(!why.contains(to.folder().to_str().unwrap()));
        assert_eq!(fs::read_to_string(&topic).unwrap(), "mine");
        assert_eq!(fs::read_to_string(&imported).unwrap(), "previous transfer");
        assert!(!to.root.exists());
        assert!(!to.folder().join(MEMORY_FILE).exists());
    }
    let partial = Side::new("three");
    fs::create_dir(&partial.root).unwrap();
    publish(&partial.root, &file.path, ATTACHED).unwrap();
    assert!(publish(&partial.root, &file.path, b"new").is_err());
    partial.receive(&file, &pack, true).unwrap();
    let path = file.at(&partial.root).unwrap();
    assert_eq!(fs::read(&path).unwrap(), ATTACHED);
    fs::write(&path, b"changed").unwrap();
    assert!(partial.receive(&file, &pack, true).is_err());
    assert_eq!(fs::read(path).unwrap(), b"changed");
}

#[test]
fn missing_changed_or_unreferenced_entries_fail_without_publication() {
    let from = Side::new("one");
    let file = from.seed();
    let pack = from.bundle(&file).unwrap();
    let to = Side::new("two");
    for case in 0..8 {
        let mut broken = pack.clone();
        match case {
            0 => broken.entries[0].data = STANDARD.encode(vec![0; ATTACHED.len()]),
            1 => {
                broken.entries.pop();
            }
            2 => {
                broken.entries.remove(0);
            }
            3 => broken.entries.push(broken.entries[1].clone()),
            4 => broken.entries[1].bot = Some("bot-other".into()),
            5 => broken.entries[1].path = "SOUL.md".into(),
            6 => broken.entries[0].path = "other".into(),
            _ => broken.entries[1].path = "memory/../../escape.md".into(),
        }
        if case >= 2 {
            broken.digest = digest(
                ROOM,
                &references(ROOM, std::slice::from_ref(&file)).unwrap(),
                &to.bots,
                &broken.entries,
            )
            .unwrap();
        }
        assert!(to.receive(&file, &broken, true).is_err(), "case {case}");
        assert!(!to.root.exists());
    }
    assert!(apply("other", &to.root, &[], &to.bots, &pack, true).is_err());
    assert!(apply(ROOM, &to.root, &[], &to.bots, &pack, true).is_err());
}

#[test]
fn refuses_bad_references_stale_sizes_and_large_or_sensitive_files() {
    let from = Side::new("one");
    let mut file = from.seed();
    for path in [
        "../x/file",
        "other/x/file",
        "C:/x/file",
        "/x/file",
        "room-fixture/../file",
        "room-fixture/x\\y/file",
    ] {
        assert!(
            attachment_path(
                ROOM,
                &RoomFile {
                    path: path.into(),
                    name: "file".into(),
                    ..file.clone()
                }
            )
            .is_err()
        );
    }
    for name in ["a:b", "..", "file.", "a\\b", "x\0", "a/b", ".env"] {
        let bad = RoomFile {
            path: format!("{ROOM}/{}/{name}", uploads::uuid()),
            name: name.into(),
            ..file.clone()
        };
        assert!(attachment_path(ROOM, &bad).is_err());
    }
    let memory = from.folder().join(MEMORY_FILE);
    for content in [
        b"password=synthetic_fixture".as_slice(),
        b"\xff",
        b"SQLite format 3\0",
    ] {
        fs::write(&memory, content).unwrap();
        assert!(from.bundle(&file).is_err());
    }
    fs::File::create(&memory)
        .unwrap()
        .set_len(bot_files::FILE_MAX as u64 + 1)
        .unwrap();
    assert!(from.bundle(&file).is_err());
    fs::write(memory, MAIN).unwrap();
    let path = file.at(&from.root).unwrap();
    fs::File::create(&path)
        .unwrap()
        .set_len(MAX_BYTES as u64 + 1)
        .unwrap();
    assert!(from.bundle(&file).is_err());
    file.size = MAX_BYTES as u64 + 1;
    assert!(from.bundle(&file).is_err());
    fs::remove_file(path).unwrap();
    file.size = 0;
    assert!(from.bundle(&file).is_err());
}

#[test]
fn links_on_either_side_are_not_room_or_bot_files() {
    let from = Side::new("one");
    let file = from.seed();
    let pack = from.bundle(&file).unwrap();
    let to = Side::new("two");
    let outside = to.home.path().join("outside");
    fs::create_dir(&outside).unwrap();
    if crate::fs::disk::test_symlink(&outside, &to.folder().join("memory")) {
        assert!(to.receive(&file, &pack, true).is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        assert!(!to.root.exists());
    }
    let target = Side::new("three");
    if crate::fs::disk::test_symlink(&outside, &target.root) {
        assert!(target.receive(&file, &pack, true).is_err());
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }
    let path = file.at(&from.root).unwrap();
    fs::hard_link(&path, from.folder().join("alias")).unwrap();
    assert!(from.bundle(&file).is_err());
    fs::remove_file(&path).unwrap();
    if crate::fs::disk::test_symlink(&from.folder().join("alias"), &path) {
        assert!(from.bundle(&file).is_err());
    }
}

#[test]
fn a_restart_before_room_commit_recovers_from_the_preserved_snapshot() {
    use crate::agentctl::journal::rooms::Rooms;
    let from = Side::new("one");
    let file = from.seed();
    let pack = from.bundle(&file).unwrap();
    let to = Side::new("two");
    let topic = to.folder().join("memory/topic.md");
    fs::create_dir(to.folder().join("memory")).unwrap();
    fs::write(&topic, "주제").unwrap();
    let modified = topic.metadata().unwrap().modified().unwrap();
    let journal = to.home.path().join("rooms.json");
    fs::write(&journal, "[]").unwrap();
    let path = file.at(&to.root).unwrap();
    #[cfg(unix)]
    {
        crate::disk::tree::FAIL_NEXT_DIR_SYNC.set(true);
        assert!(to.receive(&file, &pack, true).is_err());
        assert!(!to.folder().join(MEMORY_FILE).exists());
    }
    #[cfg(windows)]
    to.receive(&file, &pack, true).unwrap();
    assert!(path.exists());
    let restart = || Rooms::new(Some(journal.clone()));
    assert_eq!(restart().files().unwrap(), to.root);
    assert!(!path.exists());
    to.receive(&file, &pack, true).unwrap();
    fs::write(
        &journal,
        json!([{"id": ROOM, "name":"fixture",
        "messages":[{"id":"post", "attachments":[file]}]}])
        .to_string(),
    )
    .unwrap();
    assert_eq!(topic.metadata().unwrap().modified().unwrap(), modified);
    let rooms = restart();
    let post = rooms.find(ROOM).unwrap().messages.last().unwrap();
    let landed = &post.attachments[0];
    assert_eq!(landed, &file);
    assert_eq!(
        fs::read(landed.at(&rooms.files().unwrap()).unwrap()).unwrap(),
        ATTACHED
    );
    assert_eq!(
        fs::read_to_string(to.folder().join(MEMORY_FILE)).unwrap(),
        MAIN
    );
}

#[test]
fn refuses_an_upload_directory_with_unrelated_files_and_ambiguous_maps() {
    let from = Side::new("one");
    let file = from.seed();
    let pack = from.bundle(&file).unwrap();
    let mut to = Side::new("two");
    to.bots.insert("second".into(), to.folder().to_owned());
    assert!(to.receive(&file, &pack, true).is_err());
    to.bots.remove("second");
    let path = file.at(&to.root).unwrap();
    let folder = path.parent().unwrap();
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join("unrelated"), "keep").unwrap();
    assert!(to.receive(&file, &pack, true).is_err());
    assert!(!path.exists());
    assert_eq!(
        fs::read_to_string(folder.join("unrelated")).unwrap(),
        "keep"
    );
}

#[test]
fn declared_total_is_checked_before_any_io_and_repeated_references_count_once() {
    let side = Side::new("source");
    let file = RoomFile {
        path: format!("{ROOM}/{}/payload.bin", uploads::uuid()),
        name: "payload.bin".into(),
        size: MAX_BYTES as u64,
        ..Default::default()
    };
    let other = RoomFile {
        path: format!("{ROOM}/{}/payload.bin", uploads::uuid()),
        size: 1,
        ..file.clone()
    };
    // Neither file exists. The aggregate size error must win over a missing file.
    let err = export(ROOM, &side.root, &[file.clone(), other], &side.bots)
        .err()
        .unwrap();
    assert!(err.message().contains(&MAX_BYTES.to_string()));
    let duplicate = export(ROOM, &side.root, &[file.clone(), file], &side.bots)
        .err()
        .unwrap();
    assert_eq!(duplicate.message(), invalid().message());
}

#[test]
fn streaming_digest_matches_the_existing_wire_snapshot() {
    let side = Side::new("source");
    let file = side.seed();
    let pack = side.bundle(&file).unwrap();
    let refs = references(ROOM, std::slice::from_ref(&file)).unwrap();
    let ids: Vec<_> = side.bots.keys().collect();
    let json = serde_json::to_vec(&(ROOM, refs, ids, &pack.entries)).unwrap();
    assert_eq!(pack.digest, crate::sha256_hex(&json));
}

#[test]
fn a_binary_attachment_over_the_old_limit_reopens_after_transfer() {
    let from = Side::new("one");
    let mut file = from.seed();
    let mut bytes = vec![0xff; 8 * 1024 * 1024 + 1];
    for (index, part) in bytes.chunks_mut(2 * 1024 * 1024).enumerate() {
        part[0] = index as u8;
    }
    file.size = bytes.len() as u64;
    fs::write(file.at(&from.root).unwrap(), &bytes).unwrap();
    let bundle = from.bundle(&file).unwrap();
    let to = Side::new("two");
    to.receive(&file, &bundle, true).unwrap();
    assert_eq!(fs::read(file.at(&to.root).unwrap()).unwrap(), bytes);
}

#[test]
fn five_explicit_pairs_in_a_twelve_member_room_keep_both_devices_memories() {
    let one = tempfile::tempdir().unwrap();
    let two = tempfile::tempdir().unwrap();
    let mut source = Folders::new();
    let mut target = Folders::new();
    let mut originals = Vec::new();
    for index in 0..6 {
        // Same display name on each host, distinct local IDs and individual histories.
        let name = format!("member-{index}");
        let a = one.path().join(&name);
        let b = two.path().join(if index == 5 { "retained" } else { &name });
        for (device, folder) in [("one", &a), ("two", &b)] {
            fs::create_dir_all(folder.join("memory/history")).unwrap();
            for file in [MEMORY_FILE, "memory/topic.md", "memory/history/day.md"] {
                let text = format!("{device} {name} {file}\r\n");
                let path = folder.join(file);
                fs::write(&path, &text).unwrap();
                originals.push((path, text));
            }
        }
        if index < 5 {
            let id = format!("bot-a-{index}");
            source.insert(id.clone(), a);
            // Deliberately map across names, never by the matching display name.
            target.insert(id, two.path().join(format!("member-{}", (index + 1) % 5)));
        }
    }
    let pack = export(ROOM, &one.path().join("room-files"), &[], &source).unwrap();
    assert_eq!(pack.entries.len(), 15);
    let root = two.path().join("room-files");
    let mut wrong = target.clone();
    let folder = wrong.remove("bot-a-0").unwrap();
    wrong.insert("bot-b-0".into(), folder);
    assert!(apply(ROOM, &root, &[], &wrong, &pack, false).is_err());
    apply(ROOM, &root, &[], &target, &pack, false).unwrap();
    for folder in target.values() {
        assert_eq!(fs::read_dir(folder.join("memory")).unwrap().count(), 2);
    }
    for _ in 0..2 {
        apply(ROOM, &root, &[], &target, &pack, true).unwrap();
    }
    for (id, folder) in &target {
        let read = bot_files::file_request(folder, &json!({"file": MEMORY_FILE})).unwrap();
        assert_eq!(read["topics"].as_array().unwrap().len(), 3);
        assert_eq!(read["history"].as_array().unwrap().len(), 2);
        for file in [MEMORY_FILE, "memory/topic.md", "memory/history/day.md"] {
            let rel = transferred_memory(ROOM, id, file);
            let list = if file.contains("history/") {
                "history"
            } else {
                "topics"
            };
            let name = rel.rsplit('/').next().unwrap();
            assert!(read[list].as_array().unwrap().contains(&json!(name)));
            let imported = bot_files::file_request(folder, &json!({"file":rel})).unwrap();
            assert_eq!(
                imported["content"],
                fs::read_to_string(source[id].join(file)).unwrap()
            );
        }
    }
    for (file, text) in originals {
        assert_eq!(fs::read_to_string(file).unwrap(), text);
    }
    for unmapped in [one.path().join("member-5"), two.path().join("retained")] {
        assert_eq!(fs::read_dir(unmapped.join("memory")).unwrap().count(), 2);
    }
}

#[test]
fn ownership_keeps_every_skill_and_soul_or_blocks_before_overwrite() {
    let source = Side::new("original");
    let target = Side::new("new");
    fs::write(source.folder().join("SOUL.md"), "persona").unwrap();
    for i in 0..27 {
        let dir = source.folder().join(format!("skills/skill-{i}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), format!("skill {i}")).unwrap();
    }
    let files = identity_files(source.folder()).unwrap();
    assert_eq!(files.len(), 28);
    install_identity(target.folder(), &files, false).unwrap();
    assert!(identity_files(target.folder()).unwrap().is_empty());
    for _ in 0..2 {
        install_identity(target.folder(), &files, true).unwrap();
        assert_eq!(identity_files(target.folder()).unwrap(), files);
    }
    fs::write(target.folder().join("SOUL.md"), "local").unwrap();
    assert!(install_identity(target.folder(), &files, true).is_err());
    assert_eq!(fs::read(target.folder().join("SOUL.md")).unwrap(), b"local");
    fs::write(source.folder().join("skills/skill-1/extra"), "keep").unwrap();
    assert!(identity_files(source.folder()).is_err());
    for path in [
        "../SOUL.md",
        "skills/../SKILL.md",
        "skills/evil/config.json",
    ] {
        assert!(
            install_identity(
                target.folder(),
                &BTreeMap::from([(path.into(), "x".into())]),
                true
            )
            .is_err()
        );
    }
}

#[test]
fn ownership_preview_reports_all_bots_and_all_unsupported_files_without_contents() {
    let mut issues = Vec::new();
    let private = format!("ghp_{}", "z".repeat(30));
    for index in 0..5 {
        let name = format!("fixture-{index}");
        let bot = Side::new(&name);
        let dir = bot.folder();
        fs::create_dir_all(dir.join("skills/example/docs")).unwrap();
        fs::create_dir_all(dir.join("memory/history")).unwrap();
        for path in [
            "skills/example/SKILL.md",
            "skills/example/docs/a.txt",
            "skills/example/docs/b.txt",
            "memory/history/extra.json",
        ] {
            fs::write(dir.join(path), "private fixture text").unwrap();
        }
        fs::write(dir.join("SOUL.md"), &private).unwrap();
        fs::write(dir.join("MEMORY.md"), &private).unwrap();
        fs::write(dir.join("memory/topic.md"), [255]).unwrap();
        let files = inspect_files(dir, &name, &mut issues);
        assert_eq!(files.len(), 1);
        assert_eq!(fs::read_to_string(dir.join("SOUL.md")).unwrap(), private);
        for path in [
            "SOUL.md",
            "MEMORY.md",
            "skills/example/docs/a.txt",
            "skills/example/docs/b.txt",
            "memory/history/extra.json",
            "memory/topic.md",
        ] {
            assert!(
                issues
                    .iter()
                    .any(|s| s.contains(&format!("{name} · {path} · ")))
            );
        }
    }
    assert_eq!(issues.len(), 30);
    assert!(
        issues
            .iter()
            .all(|s| !s.contains(&private) && !s.contains("private fixture text"))
    );
}

#[test]
fn transfer_1415_restricts_journal_paths() {
    for path in [
        "memory/journal/../escape.md",
        "/memory/journal/month.md",
        "memory/journal/x.json",
        "memory/other/x.md",
        "memory/journal/a/b.md",
        "memory/journal/..\\file.md",
    ] {
        assert!(!memory_path(path));
    }
}

#[test]
fn transfer_1415_rejects_linked_journals_and_non_files() {
    let from = Side::new("source");
    let file = from.seed();
    let dir = from.folder().join("memory/journal");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("month.md")).unwrap();
    assert!(from.bundle(&file).is_err());

    let linked = Side::new("linked");
    let file = linked.seed();
    if crate::fs::disk::test_symlink(
        &from.folder().join("memory/history"),
        &linked.folder().join("memory/journal"),
    ) {
        assert!(linked.bundle(&file).is_err());
    }
}
