//! All paths here are inside a disposable host or isolated test profile.
use super::*;
use crate::agentctl::journal::bots::{BotRecord, slug};
use std::fs;
use std::path::PathBuf;

fn host(root: &Scratch, bots: Value) -> (AgentControl, Asked) {
    let folder = root.0.join("bots");
    fs::create_dir_all(&folder).unwrap();
    let files = Files {
        bots_root: Some(folder),
        ..kept_files(root)
    };
    let registry = root.0.join("bots.json");
    if !registry.exists() {
        fs::write(registry, bots.to_string()).unwrap();
    }
    rig_files(
        quiet_world(),
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    )
}

fn folder(root: &Scratch, name: &str) -> PathBuf {
    // hold_integration checks the exact spelling returned by integration_folders.
    let mut path = root.0.join("bots");
    path.extend(name.split('/'));
    fs::create_dir_all(&path).unwrap();
    path
}

fn write(path: &Path, name: &str) {
    let file = path.join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, name).unwrap();
}

fn remember_ask(control: &AgentControl, id: &str, chat: &str) {
    control.across().remember(
        super::super::bots_share::AskedRoom {
            bot: id.into(),
            room: "away".into(),
            name: "Group".into(),
            device: "peer".into(),
            device_name: "Peer".into(),
            turns: Vec::new(),
        },
        "mail",
        chat,
        true,
        true,
    );
}

fn restored_asks(root: &Scratch) -> Vec<super::super::bots_share::AskedRoom> {
    super::super::bots_share::Across::started(Some(root.0.join("bots-remote.json")), system_clock())
        .asked
}

async fn confirm(control: &AgentControl, id: &str) -> Value {
    let expected = control
        .bots_command(json!({"action":"deletePreview","id":id}))
        .await
        .unwrap();
    let result = control
        .bots_command(json!({"action":"delete","id":id,"expected":expected}))
        .await
        .unwrap();
    assert!(result.get("deleteChanged").is_none(), "{result}");
    assert!(control.bot_named(id).is_err());
    expected
}

#[tokio::test]
async fn integration_folders_are_only_the_direct_checkout_and_hold_off_bot_moves() {
    let root = Scratch::new();
    let home = folder(&root, "managed");
    let repo = folder(&root, "managed/integration");
    let nested = folder(&root, "managed/tools/integration");
    let other = folder(&root, "unknown/integration");
    let (control, _) = host(
        &root,
        json!([{"id":"one","name":"Bot","folder":home,"managedFolder":true}]),
    );
    assert_eq!(control.integration_folders(), std::slice::from_ref(&repo));
    for path in [&home, &nested, &other, &repo.join("../integration")] {
        assert!(control.hold_integration(path).is_none());
    }
    let hold = control.hold_integration(&repo).unwrap();
    assert!(control.bot_moves.try_write().is_err());
    drop(hold);
    let moving = control.bot_moves.try_write().unwrap();
    assert!(control.integration_folders().is_empty());
    assert!(control.hold_integration(&repo).is_none());
    drop(moving);
    control.bots().remove("one").unwrap();
    assert!(control.hold_integration(&repo).is_none());
    assert!(repo.is_dir());
}

#[tokio::test]
async fn integration_folders_require_a_unique_stationary_owner() {
    for conflict in ["moving", "id", "identity", "shared", "custom"] {
        let root = Scratch::new();
        let home = folder(&root, "managed");
        let repo = folder(&root, "managed/integration");
        let id = crate::fs::disk::directory_identity(&home).unwrap();
        let (control, _) = host(
            &root,
            json!([{"id":"one","name":"Bot","folder":home,"managedFolder":conflict != "custom",
                "folderIdentity":id}]),
        );
        match conflict {
            "moving" => {
                control
                    .bots()
                    .change("one", |bot| bot.moving = Some(Default::default()))
                    .unwrap();
            }
            "custom" => {}
            _ => control.bots().add(BotRecord {
                id: if conflict == "id" { "one" } else { "other" }.into(),
                name: "Other".into(),
                folder: if conflict == "shared" {
                    repo.clone()
                } else {
                    folder(&root, "other")
                }
                .to_string_lossy()
                .into_owned(),
                folder_identity: (conflict == "identity").then_some(id),
                ..Default::default()
            }),
        }
        assert!(control.integration_folders().is_empty(), "{conflict}");
        assert!(control.hold_integration(&repo).is_none(), "{conflict}");
    }
}

#[tokio::test]
async fn integration_folders_do_not_follow_links_or_adopt_another_bots_directory() {
    let root = Scratch::new();
    let home = folder(&root, "managed");
    let repo = home.join("integration");
    let other = folder(&root, "other");
    let (control, _) = host(
        &root,
        json!([
            {"id":"one","name":"Bot","folder":home,"managedFolder":true,
                "folderIdentity":crate::fs::disk::directory_identity(&home).unwrap()},
            {"id":"two","name":"Other","folder":other,"managedFolder":true,
                "folderIdentity":crate::fs::disk::directory_identity(&other).unwrap()}
        ]),
    );
    let blocked = || {
        assert!(control.integration_folders().is_empty());
        assert!(control.hold_integration(&repo).is_none());
    };
    blocked();
    link(&other, &repo);
    blocked();
    fs::rename(&repo, home.join("alias")).unwrap();
    fs::rename(&other, &repo).unwrap();
    blocked();
    fs::rename(&home, root.0.join("original")).unwrap();
    fs::create_dir_all(&repo).unwrap();
    blocked();
}

#[tokio::test]
async fn integration_folders_respect_a_protected_directory_at_the_checkout_path() {
    let root = Scratch::new();
    let home = folder(&root, "managed");
    let repo = folder(&root, "managed/integration");
    let (control, _) = host(
        &root,
        json!([{"id":"one","name":"Bot","folder":home,"managedFolder":true}]),
    );
    assert!(control.hold_integration(&repo).is_some());
    let id = crate::fs::disk::directory_identity(&repo).unwrap();
    fs::write(
        root.0.join("bot-folder-cleanup.json"),
        json!({"pending": {}, "protected": [id]}).to_string(),
    )
    .unwrap();
    assert!(control.integration_folders().is_empty());
    assert!(control.hold_integration(&repo).is_none());
}

#[test]
fn bot_folder_components_are_portable_and_preserve_case_and_korean() {
    assert_eq!(slug("  RNGAN . "), "RNGAN");
    assert_eq!(slug("모모"), "모모");
    assert_eq!(slug("A<>:\"/\\|?*Z."), "A-Z");
    for name in ["", ".", "  ..  ", "?!<>", "🌵", "\0"] {
        assert_eq!(slug(name), "bot");
    }
    for name in ["CON", "pRn", "aux", "NuL", "COM¹", "lpt³"] {
        assert_eq!(slug(name), format!("{name}-bot"));
    }
    for prefix in ["Com", "LPT"] {
        for index in 1..=9 {
            let name = format!("{prefix}{index}");
            assert_eq!(slug(&name), format!("{name}-bot"));
        }
    }
    assert_eq!(slug("CON.txt"), "CON-txt");
    assert_eq!(slug("COM10"), "COM10");
    assert!(slug(&"봇".repeat(300)).len() <= 240);
}

#[tokio::test]
async fn an_upgrade_sweeps_safe_orphans_before_reconciling_and_preserves_every_unknown_file() {
    let root = Scratch::new();
    let old = folder(&root, "모모-2");
    let canonical = folder(&root, "모모");
    let empty = folder(&root, "깃허브");
    let notes = folder(&root, "유유");
    for file in ["SOUL.md", "MEMORY.md"] {
        write(&notes, file);
    }
    for file in [".DS_Store", "Thumbs.db", "desktop.ini"] {
        write(&canonical, file);
    }
    let saved = [
        "SOUL.md",
        "MEMORY.md",
        "attachments/file.txt",
        "preview/1.png",
        "memory/journal/2026-12.md",
        "skills/pixelbanana/SKILL.md",
    ];
    let project = folder(&root, "스풋");
    for file in saved {
        write(&project, file);
        write(&old, file);
    }
    // Mirror the 175-file retired installation. No traversal or merge is allowed.
    let assets = (saved.len()..175)
        .map(|n| format!("skills/pixelbanana/assets/{n}.txt"))
        .collect::<Vec<_>>();
    for file in &assets {
        write(&project, file);
    }
    let current = folder(&root, "스풋-2");
    write(&current, "new.txt");
    write(&current, "MEMORY.md");
    let lowercase = folder(&root, "rngan");
    write(&lowercase, "SOUL.md");
    let records = json!([
        {"id":"first","name":"모모","folder":old},
        {"id":"second","name":"스풋","folder":current},
        {"id":"third","name":"RNGAN","folder":lowercase}
    ]);
    for _ in 0..2 {
        let (control, _) = host(&root, records.clone());
        control.bots_command(json!({"action":"get"})).await.unwrap();
        assert_eq!(
            Path::new(&control.bot_named("first").unwrap().folder),
            canonical
        );
        assert_eq!(
            Path::new(&control.bot_named("second").unwrap().folder),
            current
        );
        assert!(current.join("new.txt").is_file());
        let uppercase = lowercase.with_file_name("RNGAN");
        assert_eq!(
            Path::new(&control.bot_named("third").unwrap().folder),
            uppercase
        );
        assert!(
            fs::read_dir(root.0.join("bots"))
                .unwrap()
                .any(|entry| entry.unwrap().file_name() == "RNGAN")
        );
        assert_eq!(
            fs::read_to_string(uppercase.join("SOUL.md")).unwrap(),
            "SOUL.md"
        );
        for file in &assets {
            assert_eq!(fs::read_to_string(project.join(file)).unwrap(), *file);
        }
        assert!(!empty.exists() && !notes.exists() && !old.exists());
        for file in saved {
            for tree in [&canonical, &project] {
                assert_eq!(fs::read_to_string(tree.join(file)).unwrap(), file);
            }
        }
    }
    let mut recovery = fs::read_dir(root.0.join("recovered-bots")).unwrap();
    let archived = recovery.next().unwrap().unwrap().path();
    assert!(recovery.next().is_none());
    for file in ["SOUL.md", "MEMORY.md"] {
        assert_eq!(fs::read_to_string(archived.join(file)).unwrap(), file);
    }
}

#[tokio::test]
async fn a_paired_update_and_delete_run_only_on_the_owning_host() {
    let root = Scratch::new();
    let outside = Scratch::new();
    let (control, asked) = host(&root, json!([]));
    let bot = control.create_bot("rngan", None, None).unwrap();
    let old = Path::new(&bot.folder);
    write(old, "skills/pixelbanana/nested/skill.txt");
    write(old, "MEMORY.md");
    write(&outside.0, "project.txt");
    link(&outside.0, &old.join("linked"));
    let from_peer = |request| control.bots_from(request, "peer", "Peer", None);
    from_peer(json!({"action":"update","id":bot.id,"name":"RNGAN"}))
        .await
        .unwrap();
    let target = root.0.join("bots").join("RNGAN");
    assert_eq!(
        Path::new(&control.bot_named(&bot.id).unwrap().folder),
        target
    );
    let names: Vec<_> = fs::read_dir(root.0.join("bots"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["RNGAN"]);
    assert!(target.join("skills/pixelbanana/nested/skill.txt").is_file());
    remember_ask(&control, &bot.id, "/s/group.jsonl");
    remember_ask(&control, "other", "/s/other.jsonl");
    let file = target.join("MEMORY.md");
    let mut perms = file.metadata().unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&file, perms).unwrap();
    let expected = from_peer(json!({"action":"deletePreview","id":bot.id}))
        .await
        .unwrap();
    assert_eq!(expected["deleteFolder"], json!(target));
    from_peer(json!({"action":"delete","id":bot.id,"expected":expected}))
        .await
        .unwrap();
    assert!(!target.exists());
    let receipts = restored_asks(&root);
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].bot, "other");
    assert_eq!(
        fs::read_to_string(outside.0.join("project.txt")).unwrap(),
        "project.txt"
    );
    assert!(control.bot_named(&bot.id).is_err());
    assert!(fs::read_dir(root.0.join("bots")).unwrap().next().is_none());
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "bots.folderIdle")
    );
    drop(control);
    let (again, _) = host(&root, json!([]));
    assert!(again.bots().all().is_empty());
}

#[tokio::test]
async fn an_explicit_project_is_never_moved_or_deleted_even_if_inside_the_managed_root() {
    let root = Scratch::new();
    let project = root.0.join("project");
    write(&project, "user.txt");
    let internal = folder(&root, "chosen-by-user");
    let (control, _) = host(&root, json!([]));
    for path in [&project, &internal] {
        let bot = control.create_bot("Ada", path.to_str(), None).unwrap();
        control
            .bots_command(json!({"action":"update","id":bot.id,"name":"New"}))
            .await
            .unwrap();
        assert_eq!(Path::new(&control.bot_named(&bot.id).unwrap().folder), path);
        assert!(
            confirm(&control, &bot.id)
                .await
                .get("deleteFolder")
                .is_none()
        );
    }
    drop(control);
    let (again, _) = host(&root, json!([]));
    again.bots_tick().await;
    assert!(internal.is_dir());
    assert_eq!(
        fs::read_to_string(project.join("user.txt")).unwrap(),
        "user.txt"
    );
}

#[tokio::test]
async fn removing_a_nested_custom_bot_first_never_grants_ownership_of_its_project() {
    for through_alias in [false, true] {
        let root = Scratch::new();
        let (control, _) = host(&root, json!([]));
        let parent = control.create_bot("Ada", None, None).unwrap();
        let project = Path::new(&parent.folder).join("chosen");
        write(&project, "private.txt");
        let alias = root.0.join("elsewhere");
        let custom = if through_alias {
            link(&project, &alias);
            &alias
        } else {
            &project
        };
        let child = control.create_bot("Child", custom.to_str(), None).unwrap();
        assert!(
            confirm(&control, &child.id)
                .await
                .get("deleteFolder")
                .is_none()
        );
        drop(control);

        let (again, _) = host(&root, json!([]));
        let (updated, _) = again.rename_bot(&parent, "Bea").await.unwrap();
        assert_eq!(updated.folder, parent.folder);
        assert!(
            confirm(&again, &parent.id)
                .await
                .get("deleteFolder")
                .is_none()
        );
        again.bots_tick().await;
        assert_eq!(
            fs::read_to_string(project.join("private.txt")).unwrap(),
            "private.txt"
        );
    }
}

#[tokio::test]
async fn deletion_cannot_be_replayed_on_a_replacement_or_a_shared_tree() {
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("Ada", None, None).unwrap();
    let expected = control
        .bots_command(json!({"action":"deletePreview","id":bot.id}))
        .await
        .unwrap();
    assert_eq!(expected["deleteFolder"], bot.folder);
    fs::rename(&bot.folder, root.0.join("saved")).unwrap();
    fs::create_dir(&bot.folder).unwrap();
    write(Path::new(&bot.folder), "mine.md");
    let changed = control
        .bots_command(json!({"action":"delete","id":bot.id,"expected":expected}))
        .await
        .unwrap();
    assert!(changed["deleteChanged"]["deleteFolder"].is_null());
    assert!(changed["deleteChanged"]["digest"].is_string());
    assert!(control.bot_named(&bot.id).is_ok());
    assert!(Path::new(&bot.folder).join("mine.md").is_file());
    let parent = folder(&root, "real");
    let nested = folder(&root, "real/another");
    for (id, path) in [("parent", &parent), ("other", &nested)] {
        control.bots().add(BotRecord {
            id: id.into(),
            name: id.into(),
            folder: path.display().to_string(),
            ..Default::default()
        });
    }
    assert!(
        confirm(&control, "parent")
            .await
            .get("deleteFolder")
            .is_none()
    );
    assert!(nested.is_dir() && control.bot_named("other").is_ok());
}

#[tokio::test]
async fn neither_a_link_nor_parent_components_authorize_a_folder_operation() {
    let root = Scratch::new();
    let outside = Scratch::new();
    let bots = folder(&root, "safe");
    let alias = root.0.join("bots").join("linked");
    link(&outside.0, &alias);
    write(&outside.0, "user.txt");
    let other = folder(&root, "keep");
    write(&other, "user.txt");
    let (control, _) = host(
        &root,
        json!([
            {"id":"one","name":"Foo","folder":alias},
            {"id":"two","name":"Bar","folder":bots.join("../keep")}
        ]),
    );
    control.bots_tick().await;
    for id in ["one", "two"] {
        assert!(confirm(&control, id).await.get("deleteFolder").is_none());
    }
    assert!(alias.symlink_metadata().is_ok());
    assert!(outside.0.join("user.txt").is_file() && other.join("user.txt").is_file());
}

#[tokio::test]
async fn a_damaged_registry_or_a_live_chat_prevents_the_sweep() {
    let root = Scratch::new();
    let dir = folder(&root, "orphan");
    let registry = root.0.join("bots.json");
    for content in ["[", r#"[{"id":"half"}]"#] {
        fs::write(&registry, content).unwrap();
        let (control, _) = host(&root, json!([]));
        control.bots_tick().await;
        assert!(dir.is_dir());
        assert!(control.create_bot("New", None, None).is_err());
        assert!(!dir.with_file_name("New").exists());
        assert_eq!(fs::read_to_string(&registry).unwrap(), content);
    }
    fs::write(registry, "[]").unwrap();
    let (control, _) = host(&root, json!([]));
    crate::ports::apply_state(
        control.host.port(),
        1,
        &bot_world(dir.to_str().unwrap()).to_string(),
    )
    .unwrap();
    control.bots_tick().await;
    assert!(dir.is_dir());
}

#[tokio::test]
async fn an_active_owner_and_a_real_collision_use_the_first_free_suffix() {
    let root = Scratch::new();
    let first = folder(&root, "Ada");
    let second = folder(&root, "Ada-2");
    let target = folder(&root, "Wrong");
    write(&target, "MEMORY.md");
    write(&target, "SOUL.md");
    write(&second, "personal.txt");
    let (control, _) = host(
        &root,
        json!([
            {"id":"first","name":"Ada","folder":first},
            {"id":"target","name":"Ada!","folder":target}
        ]),
    );
    control.bots_tick().await;
    assert_eq!(
        Path::new(&control.bot_named("target").unwrap().folder),
        root.0.join("bots").join("Ada-3")
    );
    assert!(first.is_dir() && second.join("personal.txt").is_file());
    control.finish_moves().await;
    assert_eq!(
        control.mem().folder_deferrals.get("target"),
        Some(&"target_occupied")
    );
    confirm(&control, "first").await;
    control.bots_tick().await;
    assert!(!control.mem().folder_deferrals.contains_key("target"));
    assert_eq!(
        Path::new(&control.bot_named("target").unwrap().folder),
        first
    );
    assert!(second.join("personal.txt").is_file());
    assert!(!target.exists());
}

#[tokio::test]
async fn a_deferred_folder_move_logs_only_the_changed_reason_and_a_private_bot_key() {
    let root = Scratch::new();
    let source = folder(&root, "모모-2");
    let target = folder(&root, "모모");
    write(&source, "MEMORY.md");
    let id = "private-bot-id";
    let files = Files {
        bots_root: Some(root.0.join("bots")),
        ..kept_files(&root)
    };
    fs::write(
        root.0.join("bots.json"),
        json!([{"id":id,"name":"모모","folder":source}]).to_string(),
    )
    .unwrap();
    let mut state = quiet_world();
    state["tabs"][0]["cwd"] = json!(source);
    state["tabs"][0]["busy"] = json!(true);
    let (port, mut lines) = port_for(state);
    let control = AgentControl::new(
        port.clone(),
        Caps::default(),
        &files,
        Tuning::default(),
        system_clock(),
    )
    .unwrap();
    control.host.set_bot_folder_claim(|_, _| {
        Box::pin(async { Err(crate::server::Fault::new("busy", "Private error")) })
    });
    for _ in 0..2 {
        control.finish_moves().await;
    }
    fs::remove_dir(&target).unwrap();
    control.finish_moves().await;
    port.push_value(1, quiet_world()).unwrap();
    for _ in 0..2 {
        control.finish_moves().await;
    }
    port.connection().send("test.done", &Value::Null);
    let mut logs = Vec::new();
    loop {
        let event: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        if event["event"] == "test.done" {
            break;
        }
        if event["event"] == "sessions.mutationLog" {
            logs.push(event["data"].clone());
        }
    }
    let expected = ["target_occupied", "source_active", "tab_claim"].map(|reason| {
        json!({"source":"user-data-migration","message":"bot_folder_move_deferred",
            "details":{"botHash":&crate::sha256_hex(id.as_bytes())[..12],"reason":reason}})
    });
    assert_eq!(logs, expected);
    assert!(source.join("MEMORY.md").is_file());
    assert!(!target.exists());
    assert!(control.mem().folder_unmoved.is_empty());
}

#[tokio::test]
async fn a_late_desktop_open_protects_a_bot_and_an_orphan_despite_an_idle_snapshot() {
    let root = Scratch::new();
    let orphan = folder(&root, "empty");
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("Ada", None, None).unwrap();
    let file = Path::new(&bot.folder).join("MEMORY.md");
    fs::write(&file, "Keep me").unwrap();
    control.host.set_bot_folder_claim(|_, _| {
        Box::pin(async { Err(crate::server::Fault::new("busy", "A tab is still closing.")) })
    });
    control.bots_tick().await;
    assert!(orphan.is_dir());
    control
        .bots_command(json!({"action":"update","id":bot.id,"name":"Grace"}))
        .await
        .unwrap();
    assert_eq!(control.bot_named(&bot.id).unwrap().folder, bot.folder);
    let preview = control
        .bots_command(json!({"action":"deletePreview","id":bot.id}))
        .await
        .unwrap();
    assert_eq!(preview["deleteFolder"], bot.folder);
    assert!(control.delete_bot(&bot.id, &preview).await.is_err());
    assert_eq!(control.bot_named(&bot.id).unwrap().folder, bot.folder);
    assert_eq!(fs::read_to_string(file).unwrap(), "Keep me");
}

#[tokio::test]
async fn a_surviving_job_does_not_make_the_same_open_chat_hibernate_on_every_pass() {
    let root = Scratch::new();
    let files = Files {
        bots_root: Some(root.0.join("bots")),
        ..kept_files(&root)
    };
    let answer = bots_main(Mails::default(), |_, _| None);
    let (control, asked) = rig_files(
        quiet_world(),
        Caps::default(),
        &files,
        move |method, args| {
            if method == "bots.release" {
                return Err(format!(
                    "[{}] held",
                    crate::agentctl::bot_folder::PROCESS_HELD
                ));
            }
            answer(method, args)
        },
    );
    let bot = control.create_bot("Ada", None, None).unwrap();
    control.rename_bot(&bot, "Grace").await.unwrap();
    for _ in 0..2 {
        control.finish_moves().await;
    }
    assert_eq!(
        control.mem().folder_deferrals.get(&bot.id),
        Some(&"process_held")
    );
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, _)| method == "bots.release")
            .count(),
        1
    );
    assert!(Path::new(&bot.folder).is_dir());
    drop(control);
    let (again, _) = host(&root, json!([]));
    again.bots_tick().await;
    assert_eq!(
        Path::new(&again.bot_named(&bot.id).unwrap().folder),
        root.0.join("bots/Grace")
    );
}

#[tokio::test]
async fn a_confirmed_delete_is_retried_by_identity_but_never_on_a_reused_name() {
    let root = Scratch::new();
    let retained = folder(&root, "retained");
    let staged = folder(&root, "staged");
    let unlocked = folder(&root, "unlocked");
    let pending =
        [&retained, &staged, &unlocked].map(|p| crate::fs::disk::directory_identity(p).unwrap());
    let receipt = json!({"pending":{(&pending[0]):retained,(&pending[1]):staged,(&pending[2]):unlocked},"protected":[]});
    fs::write(root.0.join("bot-folder-cleanup.json"), receipt.to_string()).unwrap();
    fs::rename(&retained, root.0.join("elsewhere")).unwrap();
    write(&retained, "new.md");
    write(&staged, "skills/old/SKILL.md");
    write(&unlocked, "memory/journal/old.md");
    let stage = root.0.join("bots").join(format!(
        ".momo-delete-{}",
        crate::sha256_hex(pending[1].as_bytes())
    ));
    fs::rename(&staged, &stage).unwrap();
    let (control, _) = host(&root, json!([]));
    control.bots_tick().await;
    assert!(retained.join("new.md").is_file());
    assert!(!stage.exists() && !unlocked.exists());
    assert!(root.0.join("elsewhere").is_dir());
}

#[cfg(windows)]
#[tokio::test]
async fn a_windows_handle_defers_removal_only_until_it_is_released() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("Held", None, None).unwrap();
    let dir = Path::new(&bot.folder);
    write(dir, "SOUL.md");
    let handle = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dir.join("SOUL.md"))
        .unwrap();
    confirm(&control, &bot.id).await;
    drop(handle);
    drop(control);
    let (again, _) = host(&root, json!([]));
    again.bots_tick().await;
    assert!(fs::read_dir(root.0.join("bots")).unwrap().next().is_none());
}

/// Only native Momo files in this fixture. Never start a server.
fn launch_settings(folder: &Path, original: &Path) -> Value {
    json!({
        (folder.to_str().unwrap()): {
            "config":folder.join("custom.yml"), "sessionDir":folder.join("sessions"),
            "addDirs":[folder.join("docs"), "relative", original.with_file_name("Bea")], "systemPrompt":original,
            "appendSystemPrompt":"leave this alone", "tools":["read"]
        },
        (folder.join("nested").to_str().unwrap()): {"noLsp":true},
        (original.with_file_name("Ada-2").to_str().unwrap()): {"config":"unrelated"}
    })
}

fn mcp_settings(root: &Path, original: &Path) -> Value {
    json!({"mcpServers":{
        "bot-server":{"command":"sample","cwd":root.join("server"),"args":[original],"env":{"NOTE":"example"}},
        "relative":{"command":"relative","cwd":"tools"},
        "external":{"command":"outside","cwd":original.with_file_name("Ada-2")},
        "existing":{"command":"outside","cwd":original.with_file_name("Bea")},
        "url":{"url":"https://example.com","cwd":original},
    },"other":original})
}

fn set_mcp(folder: &Path, document: &Value) {
    let config = folder.join(".momo");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("mcp.json"), document.to_string()).unwrap();
}

fn read_mcp(folder: &Path) -> Value {
    serde_json::from_slice(&fs::read(folder.join(".momo").join("mcp.json")).unwrap()).unwrap()
}

#[tokio::test]
async fn workspace_settings_and_explicit_mcp_directories_follow_the_bot_after_a_restart() {
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("Ada", None, None).unwrap();
    let from = Path::new(&bot.folder);
    let to = root.0.join("bots").join("Bea");
    let prefs = root.0.join("prefs.json");
    fs::write(
        &prefs,
        json!({"launchProfiles":launch_settings(from, from)}).to_string(),
    )
    .unwrap();
    for location in [root.0.as_path(), from] {
        set_mcp(location, &mcp_settings(from, from));
    }
    control
        .change_bot(&bot.id, |b| b.name = "Bea".to_owned())
        .unwrap();
    let current = control.bot_named(&bot.id).unwrap();
    control
        .begin_move(&current, to.to_str().unwrap(), Default::default())
        .unwrap();
    let share = control.bots_share().to_string();
    assert!(!share.contains("bot-server") && !share.contains("bindings"));
    drop(control);
    let (restored, asked) = host(&root, json!([]));
    restored.bots_tick().await;
    assert_eq!(Path::new(&restored.bot_named(&bot.id).unwrap().folder), to);
    assert!(!from.exists());
    for location in [&root.0, &to] {
        assert_eq!(read_mcp(location), mcp_settings(&to, from));
    }
    let saved: Value = serde_json::from_slice(&fs::read(&prefs).unwrap()).unwrap();
    assert_eq!(saved["launchProfiles"], launch_settings(&to, from));
    let current = crate::prefs::get(prefs.to_str().unwrap(), "launchProfiles")
        .unwrap()
        .unwrap();
    assert_eq!(
        current[to.to_str().unwrap()]["config"],
        json!(to.join("custom.yml"))
    );
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, args)| method == "bots.restartTabs" && args["refreshUserMcp"] == true)
    );
}

#[tokio::test]
async fn moving_a_bot_never_edits_a_linked_mcp_store_or_a_linked_journal_file() {
    let root = Scratch::new();
    let outside = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("Ada", None, None).unwrap();
    let from = Path::new(&bot.folder);
    let document = mcp_settings(from, from);
    set_mcp(&outside.0, &document);
    link(&outside.0.join(".momo"), &from.join(".momo"));
    let journal = from.join("memory/journal/2026-12.md");
    fs::create_dir_all(journal.parent().unwrap()).unwrap();
    let file = outside.0.join("mine.md");
    fs::write(&file, "mine").unwrap();
    if crate::fs::disk::test_symlink(&file, &journal) {
        control.journal_line(&bot.id, "late", "2026-12-15");
    }
    let (new, _) = control.rename_bot(&bot, "Bea").await.unwrap();
    assert_ne!(new.folder, bot.folder);
    assert_eq!(read_mcp(&outside.0), document);
    assert_eq!(fs::read_to_string(file).unwrap(), "mine");
}

#[tokio::test]
async fn conflicting_launch_profiles_or_invalid_mcp_keep_the_original_folder_intact() {
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("Ada", None, None).unwrap();
    let from = Path::new(&bot.folder);
    let to = root.0.join("bots").join("Bea");
    let file = root.0.join("prefs.json");
    let prefs = json!({"launchProfiles":{
        (to.to_str().unwrap()):{"tools":["other"]},
        (bot.folder.as_str()):{"tools":["here"]}
    }});
    fs::write(&file, prefs.to_string()).unwrap();
    let refused = || {
        assert!(
            control
                .begin_move(&bot, to.to_str().unwrap(), Default::default())
                .is_err()
        );
        assert!(!to.exists() && from.is_dir());
        assert!(control.bot_named(&bot.id).unwrap().moving.is_none());
    };
    refused();
    assert_eq!(fs::read_to_string(&file).unwrap(), prefs.to_string());
    crate::prefs::delete_and_notify(file.to_str().unwrap(), "launchProfiles").unwrap();
    // Finish the asynchronous backup before the second case and the scratch folder's teardown.
    crate::prefs::flush(std::time::Duration::from_secs(5));
    let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert!(saved.get("launchProfiles").is_none());
    let config = from.join(".momo").join("mcp.json");
    fs::create_dir(config.parent().unwrap()).unwrap();
    fs::write(&config, "{").unwrap();
    refused();
    assert_eq!(fs::read_to_string(config).unwrap(), "{");
}

#[tokio::test]
async fn a_failed_registry_commit_reverses_the_folder_and_views_without_losing_data() {
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("Ada", None, None).unwrap();
    let to = root.0.join("bots").join("Bea");
    let from = Path::new(&bot.folder);
    write(from, "attachments/image.png");
    set_mcp(&root.0, &mcp_settings(from, from));
    set_mcp(from, &mcp_settings(from, from));
    let file = root.0.join("prefs.json");
    fs::write(
        &file,
        json!({"tabLayouts":[{"tabs":[{"cwd":bot.folder}]}],"launchProfiles":launch_settings(from, from)}).to_string(),
    )
    .unwrap();
    control
        .begin_move(&bot, to.to_str().unwrap(), Default::default())
        .unwrap();
    assert!(to.join("attachments/image.png").exists());
    control.bots().fail_writes = true;
    assert!(control.follow_name(&bot.id).await.is_err());
    assert!(
        Path::new(&bot.folder)
            .join("attachments/image.png")
            .is_file()
    );
    assert!(!to.exists());
    drop(control);
    let (restored, _) = host(&root, json!([]));
    restored.bots_tick().await;
    let record = restored.bot_named(&bot.id).unwrap();
    assert_eq!(record.folder, bot.folder);
    assert!(record.moving.is_none());
    let prefs: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(prefs["tabLayouts"][0]["tabs"][0]["cwd"], bot.folder);
    assert_eq!(prefs["launchProfiles"], launch_settings(from, from));
    assert_eq!(read_mcp(from), mcp_settings(from, from));
    assert_eq!(read_mcp(&root.0), mcp_settings(from, from));
}

#[tokio::test]
async fn the_last_case_only_step_can_be_recovered_without_guessing_a_temporary_name() {
    use crate::agentctl::journal::bots::FolderMove;
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("momo", None, None).unwrap();
    let to = root.0.join("bots").join("Momo");
    write(Path::new(&bot.folder), "SOUL.md");
    let identity = bot.folder_identity.as_ref().unwrap();
    let temp = to.with_file_name(format!(
        ".momo-moving-{}",
        crate::sha256_hex(identity.as_bytes())
    ));
    control.bots().change(&bot.id, |r| {
        r.name = "Momo".into();
        r.moving = Some(FolderMove {
            bindings: None,
            pending_rename: true,
            from: bot.folder.clone(),
            to: to.display().to_string(),
            sessions: Some(Default::default()),
        });
    });
    fs::rename(&bot.folder, &temp).unwrap();
    drop(control);
    for _ in 0..2 {
        let (again, _) = host(&root, json!([]));
        again.bots_tick().await;
        assert!(!temp.exists());
        assert!(
            Path::new(&again.bot_named(&bot.id).unwrap().folder)
                .join("SOUL.md")
                .exists()
        );
    }
    let (restored, _) = host(&root, json!([]));
    assert_eq!(Path::new(&restored.bot_named(&bot.id).unwrap().folder), to);
    assert_eq!(fs::read_to_string(to.join("SOUL.md")).unwrap(), "SOUL.md");
}

#[tokio::test]
async fn an_update_rebases_local_desktop_web_workers_routines_and_room_threads_together() {
    use crate::agentctl::journal::bots::BotWorker;
    use crate::agentctl::journal::items::{ItemMail, ItemMailState, ItemRecord};
    use crate::agentctl::journal::rooms::RoomRecord;
    let root = Scratch::new();
    let old = root.0.join("Ada");
    let new = root.0.join("Bea");
    let old_file = "/s/bot.jsonl";
    let new_file = moved_to(new.to_str().unwrap(), old_file);
    let mut watch = scheduled(
        "files",
        "Ada: changes",
        json!({"kind":"event","event":{"source":"files","path":old.join("docs")}}),
    );
    watch["cwd"] = json!(old.join("docs"));
    watch["wakeSession"] = json!(old_file);
    let book = Arc::new(Mutex::new(vec![watch]));
    let (control, asked, id) = ada_in(
        &root,
        &kept_files(&root),
        Mails::default(),
        schedule_book(book.clone()),
    )
    .await;
    write(&old, "skills/summary/SKILL.md");
    write(&old, "docs/preview.png");
    let created_at = control.bot_named(&id).unwrap().created_at;
    let review = |folder: &Path| {
        let key = crate::sha256_hex(format!("{id}\0{created_at}\0{}", folder.display()).as_bytes());
        root.0.join(format!("memory-review-{key}.json"))
    };
    let position = json!({"journal":null,"end":12,"boundary":"b","event":4,"pending":{}});
    fs::write(
        review(&old),
        json!({"epoch":1,"chats":{(crate::sha256_hex(old_file.as_bytes())):position},
            "owned":{},"memory":null,"digest":"x","last_day":12})
        .to_string(),
    )
    .unwrap();
    let nested = old.join("projects").display().to_string();
    let remote =
        json!({"device":"peer","cwd":old,"sessionPath":old_file,"resumeHandle":{"cwd":old}});
    let layout = json!({"tabs":[
        {"cwd":old,"sessionPath":old_file,"resumeHandle":{"cwd":old,"nativeId":"same"},"title":old},
        {"cwd":"/work","openedBy":old_file},
        remote
    ]});
    let file = root.0.join("prefs.json");
    fs::write(
        &file,
        json!({"webTabLayouts":{"phone":layout},"tabLayouts":[layout],"lastProject":old,
        "sidebar":{"workspaceLastUsed":{(old.to_str().unwrap()):12},"pinnedSessions":[old_file]}})
        .to_string(),
    )
    .unwrap();
    control.bots().change(&id, |bot| {
        bot.room_chats.push("/s/group.jsonl".into());
        bot.model_due.push("/s/group.jsonl".into());
        bot.host_mcp = Some(vec!["allowed".into()]);
        bot.workers.push(BotWorker {
            session: "child".into(),
            opened_by_session: Some(old_file.into()),
            cwd: nested.clone(),
            ..Default::default()
        });
    });
    // The worker message may be the only reference left on an otherwise unrelated
    // item. A remote recipient with the same spelling stays on its own computer.
    let mail = |device| ItemMail {
        generation: 1,
        sender: "owner".into(),
        session: old_file.into(),
        device,
        input: "follow up".into(),
        at: 1.0,
        state: ItemMailState::Pending("dispatch".into()),
    };
    control
        .items()
        .add(ItemRecord {
            id: "held".into(),
            bot: id.clone(),
            session: "owner".into(),
            title: "Tracked".into(),
            status: "working".into(),
            mail: [
                ("here".into(), mail(None)),
                ("there".into(), mail(Some("peer".into()))),
            ]
            .into(),
            ..Default::default()
        })
        .unwrap();
    assert!(control.items().still_addresses(old_file).unwrap());
    remember_ask(&control, &id, "/s/group.jsonl");
    control.rooms().add(RoomRecord {
        id: "room".into(),
        name: "Room".into(),
        threads: [(id.clone(), "/s/group.jsonl".into())].into(),
        ..Default::default()
    });
    control
        .bots_command(json!({"action":"update","id":id,"name":"Bea","skillProjects":[nested]}))
        .await
        .unwrap();
    let bot = control.bot_named(&id).unwrap();
    assert_eq!(Path::new(&bot.folder), new);
    assert_eq!(bot.home.as_deref(), Some(new_file.as_str()));
    assert_eq!(bot.superseded_sessions[old_file], new_file);
    assert!(!control.items().still_addresses(old_file).unwrap());
    let saved_item = control.items().committed_get("held").unwrap();
    assert_eq!(saved_item.mail["here"].session, new_file);
    assert_eq!(saved_item.mail["there"].session, old_file);
    let room_file = moved_to(new.to_str().unwrap(), "/s/group.jsonl");
    assert_eq!(bot.room_chat("/s/group.jsonl").as_ref(), Some(&room_file));
    assert_eq!(restored_asks(&root)[0].turns[0].chat, room_file);
    assert!(!review(&old).exists());
    let memory: Value = serde_json::from_slice(&fs::read(review(&new)).unwrap()).unwrap();
    assert_eq!(
        memory["chats"],
        json!({(crate::sha256_hex(new_file.as_bytes())):position})
    );
    assert_eq!(bot.room_chats, std::slice::from_ref(&room_file));
    assert_eq!(bot.model_due, std::slice::from_ref(&room_file));
    assert_eq!(
        control.rooms().find("room").unwrap().threads[&id],
        room_file
    );
    assert_eq!(
        bot.workers[0].opened_by_session.as_deref(),
        Some(new_file.as_str())
    );
    assert_eq!(Path::new(&bot.workers[0].cwd), new.join("projects"));
    assert_eq!(
        bot.skill_projects,
        [new.join("projects").display().to_string()]
    );
    let overlay = root.0.join("bot-config").join(format!("{id}.yml"));
    let paths: Value = serde_json::from_slice(&fs::read(overlay).unwrap()).unwrap();
    assert_eq!(
        paths["skills"]["customDirectories"],
        json!([
            new.join("skills"),
            new.join("projects").join(super::super::skills::MOMO_SKILLS)
        ])
    );
    assert_eq!(
        control.bot_launch_for(new.to_str().unwrap())["env"]["MOMO_BOT_HOST_MCP"],
        r#"["allowed"]"#
    );
    let saved: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    for layout in [&saved["tabLayouts"][0], &saved["webTabLayouts"]["phone"]] {
        assert_eq!(layout["tabs"][0]["cwd"], json!(new));
        assert_eq!(layout["tabs"][0]["resumeHandle"]["cwd"], json!(new));
        assert_eq!(layout["tabs"][0]["sessionPath"], new_file);
        assert_eq!(layout["tabs"][0]["title"], json!(old));
        assert_eq!(layout["tabs"][1]["openedBy"], new_file);
        assert_eq!(layout["tabs"][2], remote);
    }
    assert_eq!(
        saved["sidebar"]["workspaceLastUsed"][new.to_str().unwrap()],
        12
    );
    assert_eq!(saved["lastProject"], json!(new));
    assert_eq!(saved["sidebar"]["pinnedSessions"][0], new_file);
    let schedules = book.lock().unwrap();
    assert_eq!(
        schedules[0]["frequency"]["event"]["path"],
        json!(new.join("docs"))
    );
    assert_eq!(schedules[0]["cwd"], json!(new.join("docs")));
    assert_eq!(schedules[0]["wakeSession"], new_file);
    let calls = asked.lock().unwrap();
    let at = |name| calls.iter().position(|(method, _)| method == name).unwrap();
    assert!(at("bots.release") < at("bots.restartTabs"));
}

#[tokio::test]
async fn a_korean_nfd_folder_and_registry_converge_once_without_a_suffix() {
    let root = Scratch::new();
    let nfd = folder(&root, "모모");
    write(&nfd, "memory/journal/기억.md");
    let canonical = root.0.join("bots").join("모모");
    let row = json!([{"id":"bot","name":"모모","folder":nfd}]);
    for pass in 0..2 {
        let (control, asked) = host(&root, row.clone());
        control.bots_tick().await;
        let bot = control.bot_named("모모").unwrap();
        assert_eq!(Path::new(&bot.folder), canonical);
        assert_eq!(relocations(&asked), usize::from(pass == 0));
        assert!(canonical.join("memory/journal/기억.md").exists());
        assert_eq!(fs::read_dir(root.0.join("bots")).unwrap().count(), 1);
        assert!(control.create_bot("모모", None, None).is_err());
    }
}

#[tokio::test]
async fn an_invalid_rename_or_an_occupied_staging_name_never_displaces_files() {
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("Momo", None, None).unwrap();
    let dir = Path::new(&bot.folder);
    write(dir, "MEMORY.md");
    for name in ["   ", "", &"가".repeat(81)] {
        assert!(
            control
                .bots_command(json!({"action":"update","id":bot.id,"name":name}))
                .await
                .is_err()
        );
        assert_eq!(control.bot_named(&bot.id).unwrap().name, "Momo");
    }
    let identity = bot.folder_identity.as_deref().unwrap();
    let held = folder(
        &root,
        &format!(".momo-moving-{}", crate::sha256_hex(identity.as_bytes())),
    );
    write(&held, "mine.txt");
    control
        .bots_command(json!({"action":"update","id":bot.id,"name":"momo"}))
        .await
        .unwrap();
    let record = control.bot_named(&bot.id).unwrap();
    assert_eq!(record.folder, bot.folder);
    assert!(record.moving.is_none());
    assert!(held.join("mine.txt").exists() && dir.join("MEMORY.md").exists());
}

#[tokio::test]
async fn the_profile_parent_and_the_bots_root_must_be_real_directories() {
    for parent in [true, false] {
        let root = Scratch::new();
        let external = Scratch::new();
        let profile = root.0.join("profile");
        let bots = profile.join("bots");
        if parent {
            link(&external.0, &profile);
        } else {
            fs::create_dir(&profile).unwrap();
            link(&external.0, &bots);
        }
        let path = bots.join("original");
        fs::create_dir_all(&path).unwrap();
        let other = bots.join("unlisted");
        fs::create_dir(&other).unwrap();
        fs::write(
            root.0.join("bots.json"),
            json!([{"id":"one","name":"name","folder":path}]).to_string(),
        )
        .unwrap();
        let files = Files {
            bots_root: Some(bots),
            ..kept_files(&root)
        };
        let (control, _) = rig_files(
            quiet_world(),
            Caps::default(),
            &files,
            bots_main(Mails::default(), |_, _| None),
        );
        control.bots_tick().await;
        assert!(control.create_bot("Two", None, None).is_err());
        assert!(confirm(&control, "one").await.get("deleteFolder").is_none());
        assert!(path.is_dir() && other.is_dir());
    }
}

#[tokio::test]
async fn an_unrelated_bot_worker_or_skill_and_a_schedule_watch_protect_local_folders() {
    let root = Scratch::new();
    let owner = folder(&root, "Owner");
    let other = folder(&root, "Other");
    let held = folder(&root, "kept");
    let watched = folder(&root, "watched");
    let arriving = folder(&root, "arriving");
    crate::disk::arriving(&arriving).await.unwrap();
    let unused = folder(&root, "unused");
    let records = json!([
        {"id":"owner","name":"Owner","folder":owner},
        {"id":"other","name":"Other","folder":other,
        "workers":[{"cwd":held,"session":"other-session"}],
        "skillProjects":[owner]}
    ]);
    fs::write(root.0.join("bots.json"), records.to_string()).unwrap();
    let watch = scheduled(
        "watch",
        "Watch",
        json!({"kind":"event","event":{"source":"files","path":watched}}),
    );
    let book = Arc::new(Mutex::new(vec![watch]));
    let files = Files {
        bots_root: Some(root.0.join("bots")),
        ..kept_files(&root)
    };
    let (control, _) = rig_files(
        quiet_world(),
        Caps::default(),
        &files,
        bots_main(Mails::default(), schedule_book(book)),
    );
    control.bots_tick().await;
    assert!(!unused.exists());
    assert!(held.is_dir() && watched.is_dir() && arriving.is_dir());
    control
        .bots_command(json!({"action":"update","id":"owner","name":"Renamed"}))
        .await
        .unwrap();
    assert_eq!(
        Path::new(&control.bot_named("owner").unwrap().folder),
        owner
    );
    assert!(
        confirm(&control, "owner")
            .await
            .get("deleteFolder")
            .is_none()
    );
    assert!(owner.is_dir());
}

#[tokio::test]
async fn windows_style_move_failure_retries_on_launch_and_never_copies_the_tree() {
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("From", None, None).unwrap();
    let original = Path::new(&bot.folder);
    write(original, "skills/hello/SKILL.md");
    let target = original.with_file_name("To");
    super::super::bot_move::FAIL_RENAME.with(|fail| fail.set(true));
    control
        .bots_command(json!({"action":"update","id":bot.id,"name":"To"}))
        .await
        .unwrap();
    control.bots_tick().await;
    assert!(!target.exists());
    assert_eq!(control.bot_named(&bot.id).unwrap().folder, bot.folder);
    assert!(original.join("skills/hello/SKILL.md").is_file());
    drop(control);
    let (again, _) = host(&root, json!([]));
    again.bots_tick().await;
    assert_eq!(Path::new(&again.bot_named(&bot.id).unwrap().folder), target);
    assert!(target.join("skills/hello/SKILL.md").is_file() && !original.exists());
    assert_eq!(
        bot.folder_identity.as_deref(),
        Some(
            crate::fs::disk::directory_identity(&target)
                .unwrap()
                .as_str()
        )
    );
}

#[tokio::test]
async fn an_invalid_recovery_target_never_claims_an_external_folder() {
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("Ada", None, None).unwrap();
    let outside = root.0.join("project");
    write(&outside, "mine.txt");
    control.bots().change(&bot.id, |row| {
        row.moving = Some(crate::agentctl::journal::bots::FolderMove {
            bindings: None,
            pending_rename: true,
            sessions: None,
            from: bot.folder.clone(),
            to: outside.display().to_string(),
        });
    });
    control
        .host
        .set_bot_folder_claim(|_, _| panic!("untrusted path reached the desktop"));
    assert!(control.follow_name(&bot.id).await.is_err());
    assert_eq!(control.bot_named(&bot.id).unwrap().folder, bot.folder);
    assert_eq!(
        fs::read_to_string(outside.join("mine.txt")).unwrap(),
        "mine.txt"
    );
}

#[tokio::test]
async fn a_crash_before_the_rename_never_rewrites_a_different_projects_metadata() {
    let root = Scratch::new();
    let from = folder(&root, "Ada");
    let to = folder(&root, "Bea");
    write(&from, "SOUL.md");
    write(&to, "other.txt");
    let prefs = root.0.join("prefs.json");
    let original = json!({"tabLayouts":[{"tabs":[{"cwd":to}]}],"lastProject":to});
    fs::write(&prefs, original.to_string()).unwrap();
    let (control, asked) = host(
        &root,
        json!([{
            "id":"first", "name":"Ada", "folder":from, "managedFolder":true,
            "folderIdentity":crate::fs::disk::directory_identity(&from).unwrap(),
            "moving":{"from":from, "to":to, "sessions":{}, "pendingRename":true}
        }]),
    );
    control.bots_tick().await;
    let bot = control.bot_named("first").unwrap();
    assert!(bot.moving.is_none());
    assert_eq!(Path::new(&bot.folder), from);
    assert!(from.join("SOUL.md").is_file());
    assert!(to.join("other.txt").is_file());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&prefs).unwrap()).unwrap(),
        original
    );
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(key, _)| key == "bots.restartTabs")
    );
}

#[tokio::test]
async fn the_viewer_proxies_a_move_and_a_confirmed_delete_without_touching_its_own_bot() {
    let viewer_root = Scratch::new();
    let owner_root = Scratch::new();
    let (owner, _) = host(&owner_root, json!([]));
    let bot = owner.create_bot("Same", None, None).unwrap();
    write(Path::new(&bot.folder), "MEMORY.md");
    let host = owner.clone();
    let (viewer, _) = rig_away(
        quiet_world(),
        Caps::default(),
        &Files {
            bots_root: Some(viewer_root.0.join("bots")),
            ..kept_files(&viewer_root)
        },
        system_clock(),
        bots_main(Mails::default(), |_, _| None),
        move |method, args| {
            if method != "botsCommand" || args["device"] != "owner" {
                return None;
            }
            let owner = host.clone();
            let request = args["request"].clone();
            assert!(request.get("device").is_none());
            Some(Box::pin(async move {
                owner
                    .bots_from(request, "peer", "Viewer", None)
                    .await
                    .map_err(|e| e.message())
            }))
        },
    );
    let local = viewer.create_bot("Same", None, None).unwrap();
    // A copy of the profile on a second computer has the same ids.
    let local = viewer
        .bots()
        .change(&local.id, |copy| copy.id.clone_from(&bot.id))
        .unwrap();
    write(Path::new(&local.folder), "my-file");
    viewer.bots_remote(
        &json!({"device":"owner","name":"Desktop","online":true,"change":owner.bots_share()}),
    );
    let local_preview = viewer
        .bots_command(json!({"action":"deletePreview","id":bot.id,"device":null}))
        .await
        .unwrap();
    assert_eq!(local_preview["deleteFolder"], local.folder);
    for request in [
        json!({"action":"deletePreview","id":bot.id}),
        json!({"action":"update","id":bot.id,"name":"Wrong"}),
        json!({"action":"file","id":bot.id,"file":"MEMORY.md","content":"wrong host"}),
        json!({"action":"memoryHistory","id":bot.id}),
        json!({"action":"access","id":bot.id}),
        json!({"action":"delete","id":bot.id,"expected":local_preview}),
        json!({"action":"delete","id":bot.id,"expected":local_preview,"device":"missing"}),
        json!({"action":"update","id":bot.id,"name":"Wrong","device":""}),
        json!({"action":"update","id":"Same","name":"Wrong","device":null}),
        json!({"action":"deletePreview","id":"Same","device":"owner"}),
    ] {
        assert!(
            viewer.bots_command(request.clone()).await.is_err(),
            "{request}"
        );
    }
    let reply = viewer
        .bots_command(json!({"action":"update","id":bot.id,"name":"Remote","device":"owner"}))
        .await
        .unwrap();
    let target = owner_root.0.join("bots").join("Remote");
    assert_eq!(reply["remote"][0]["bots"][0]["folder"], json!(target));
    assert!(target.join("MEMORY.md").is_file());
    assert!(!Path::new(&bot.folder).exists());
    viewer.bots_command(json!({"action":"file","id":bot.id,"file":"MEMORY.md","device":"owner","content":"only on the owner"})).await.unwrap();
    assert_eq!(
        fs::read_to_string(target.join("MEMORY.md")).unwrap().trim(),
        "only on the owner"
    );
    assert!(!Path::new(&local.folder).join("MEMORY.md").exists());
    for (device, empty) in [(json!("owner"), false), (Value::Null, true)] {
        let read = viewer
            .bots_command(json!({"action":"memoryHistory","id":bot.id,"device":device}))
            .await
            .unwrap();
        assert_eq!(read["history"].as_array().unwrap().is_empty(), empty);
    }
    let expected = viewer
        .bots_command(json!({"action":"deletePreview","id":bot.id,"device":"owner"}))
        .await
        .unwrap();
    assert_eq!(expected["deleteFolder"], json!(target));
    viewer.bots_remote(&json!({"device":"owner","name":"Desktop","online":false}));
    let delete = json!({"action":"delete","id":bot.id,"expected":expected,"device":"owner"});
    assert!(
        viewer
            .bots_command(delete.clone())
            .await
            .unwrap_err()
            .message()
            .contains("offline")
    );
    assert!(target.is_dir());
    viewer.bots_remote(
        &json!({"device":"owner","name":"Desktop","online":true,"change":owner.bots_share()}),
    );
    let reply = viewer.bots_command(delete).await.unwrap();
    assert_eq!(reply["remote"][0]["bots"], json!([]));
    assert!(!target.exists() && owner.bots().all().is_empty());
    assert_eq!(viewer.bot_named(&local.id).unwrap().folder, local.folder);
    assert!(Path::new(&local.folder).join("my-file").is_file());
    viewer.host.port().close();
}

#[tokio::test]
async fn a_legacy_viewer_cannot_guess_between_peers_with_the_same_bot_id() {
    let root = Scratch::new();
    let (viewer, asked) = host(&root, json!([]));
    for device in ["one", "two"] {
        viewer.bots_remote(&json!({"device":device,"online":true,"change":{
            "version":"old.1","state":{"bots":[{"id":"same"}],"items":[]}
        }}));
    }
    for action in ["update", "deletePreview", "delete"] {
        let error = viewer
            .bots_command(json!({"action":action,"id":"same"}))
            .await
            .unwrap_err();
        assert!(error.message().contains("Select the computer"));
    }
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .all(|(method, _)| method != "botsCommand")
    );
}

#[tokio::test]
async fn an_ambiguous_project_in_an_old_registry_keeps_its_path_and_contents() {
    let root = Scratch::new();
    let chosen = folder(&root, "research-project");
    write(&chosen, "client/notes.txt");
    let checkout = folder(&root, "Bea");
    write(&checkout, ".git/config");
    // Before managedFolder was recorded, a selected non-Git project could
    // coincidentally have exactly the name that Momo would have generated.
    let matching = folder(&root, "Research");
    write(&matching, "clients/only-copy.txt");
    // Legacy creation seeded notes even in explicitly selected projects.
    write(&matching, "SOUL.md");
    write(&matching, "MEMORY.md");
    let (control, _) = host(
        &root,
        json!([
            {"id":"old","name":"Ada","folder":chosen},
            {"id":"project","name":"Bea","folder":checkout},
            {"id":"matching","name":"Research","folder":matching}
        ]),
    );
    control.bots_tick().await;
    assert_eq!(
        control.mem().folder_deferrals.get("old"),
        Some(&"ownership_unverified")
    );
    control
        .bots_command(json!({"action":"update","id":"old","name":"research project"}))
        .await
        .unwrap();
    assert_eq!(Path::new(&control.bot_named("old").unwrap().folder), chosen);
    assert!(confirm(&control, "old").await.get("deleteFolder").is_none());
    assert!(
        confirm(&control, "project")
            .await
            .get("deleteFolder")
            .is_none()
    );
    assert!(checkout.join(".git/config").is_file());
    control
        .bots_command(json!({"action":"update","id":"matching","name":"Renamed"}))
        .await
        .unwrap();
    assert_eq!(
        Path::new(&control.bot_named("matching").unwrap().folder),
        matching
    );
    assert!(
        confirm(&control, "matching")
            .await
            .get("deleteFolder")
            .is_none()
    );
    drop(control);
    let (again, _) = host(&root, json!([]));
    again.bots_tick().await;
    assert_eq!(
        fs::read_to_string(chosen.join("client/notes.txt")).unwrap(),
        "client/notes.txt"
    );
    assert_eq!(
        fs::read_to_string(matching.join("clients/only-copy.txt")).unwrap(),
        "clients/only-copy.txt"
    );
}

#[cfg(not(windows))]
#[tokio::test]
async fn a_legacy_bot_can_leave_a_now_reserved_windows_name() {
    let root = Scratch::new();
    let old = folder(&root, "con");
    write(&old, "SOUL.md");
    let (control, _) = host(&root, json!([{"id":"con-bot","name":"Con!","folder":old}]));
    control.bots_tick().await;
    let portable = old.with_file_name("Con-bot");
    assert_eq!(
        Path::new(&control.bot_named("con-bot").unwrap().folder),
        portable
    );
    assert_eq!(
        fs::read_to_string(portable.join("SOUL.md")).unwrap(),
        "SOUL.md"
    );
    assert!(!old.exists());
}

#[tokio::test]
async fn editing_a_bot_can_reclaim_a_name_that_became_empty_after_startup() {
    let root = Scratch::new();
    let kept = folder(&root, "봇");
    write(&kept, "project.txt");
    let current = folder(&root, "봇-2");
    write(&current, "MEMORY.md");
    let (control, _) = host(&root, json!([{"id":"bot","name":"봇","folder":current}]));
    control.bots_tick().await;
    assert!(kept.join("project.txt").is_file());
    fs::remove_file(kept.join("project.txt")).unwrap();
    write(&kept, ".DS_Store");
    control
        .bots_command(json!({"action":"update","id":"bot","autoApprove":true}))
        .await
        .unwrap();
    assert_eq!(Path::new(&control.bot_named("bot").unwrap().folder), kept);
    assert_eq!(
        fs::read_to_string(kept.join("MEMORY.md")).unwrap(),
        "MEMORY.md"
    );
    assert!(!current.exists());
}

#[tokio::test]
async fn a_disabled_draft_guards_an_unknown_directory_but_allows_confirmed_cleanup_to_finish() {
    let root = Scratch::new();
    let pending = folder(&root, "confirmed");
    write(&pending, "attachments/old.txt");
    let identity = crate::fs::disk::directory_identity(&pending).unwrap();
    let other = folder(&root, "unconfirmed");
    let active = folder(&root, "active");
    let active_identity = crate::fs::disk::directory_identity(&active).unwrap();
    let receipt =
        json!({"pending":{(identity): pending, (active_identity):active}, "protected":[]});
    fs::write(root.0.join("bot-folder-cleanup.json"), receipt.to_string()).unwrap();
    fs::write(root.0.join("bots.json"), "[]").unwrap();
    let watches = [&pending, &other, &active]
        .into_iter()
        .enumerate()
        .map(|(i, path)| {
            let mut watch = scheduled(
                &format!("watch-{i}"),
                "Watch",
                json!({"kind":"event","event":{"source":"files","path":path}}),
            );
            watch["enabled"] = json!(path == &active);
            watch
        })
        .collect();
    let (control, _) = rig_files(
        quiet_world(),
        Caps::default(),
        &Files {
            bots_root: Some(root.0.join("bots")),
            ..kept_files(&root)
        },
        bots_main(
            Mails::default(),
            schedule_book(Arc::new(Mutex::new(watches))),
        ),
    );
    control.bots_tick().await;
    assert!(active.is_dir() && other.is_dir());
    assert!(!pending.exists());
}

#[tokio::test]
async fn late_item_logs_and_legacy_snapshots_cannot_restore_a_retired_folder_or_overlay() {
    use super::super::bots::BotView;
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("Ada", None, None).unwrap();
    let bot = control
        .change_bot(&bot.id, |record| {
            record
                .skill_projects
                .push(root.0.join("project").display().to_string());
        })
        .unwrap();
    let config = root.0.join("bot-config").join(format!("{}.yml", bot.id));
    let stale_snapshot = || {
        control.bot_metadata(
            vec![bot.clone()],
            &control.host.state(),
            BotView::Legacy,
            &Default::default(),
        )
    };
    let close_item = || control.journal_line(&bot.id, "item closed\n", "2026-12-17");
    let old = Path::new(&bot.folder);
    write(old, "skills/note/SKILL.md");
    stale_snapshot();
    assert!(config.is_file());
    close_item();
    let (new, _) = control.rename_bot(&bot, "Bea").await.unwrap();
    let target = Path::new(&new.folder);
    assert_ne!(old, target);
    close_item();
    stale_snapshot();
    assert_eq!(
        fs::read_to_string(target.join("memory/journal/2026-12.md")).unwrap(),
        "item closed\nitem closed\n"
    );
    let overlay: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert_eq!(
        overlay["skills"]["customDirectories"][0],
        json!(target.join("skills"))
    );
    assert!(!old.exists());
    confirm(&control, &bot.id).await;
    let unrelated = control.create_bot(&bot.id, None, None).unwrap();
    close_item();
    stale_snapshot();
    assert!(!old.exists() && !target.exists() && !config.exists());
    assert!(!Path::new(&unrelated.folder).join("memory").exists());
    assert!(
        control
            .bots_command(json!({"action":"file","id":bot.id,"file":"MEMORY.md","content":"late"}))
            .await
            .is_err()
    );
    assert!(!Path::new(&unrelated.folder).join("MEMORY.md").exists());
}

#[tokio::test]
async fn a_journal_cannot_create_a_missing_bot_or_write_through_a_link_or_replacement() {
    let root = Scratch::new();
    let outside = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bot = control.create_bot("Ada", None, None).unwrap();
    let old = Path::new(&bot.folder);
    let close_item = || control.journal_line(&bot.id, "item closed\n", "2026-12-17");
    link(&outside.0, &old.join("memory"));
    close_item();
    assert!(!outside.0.join("journal").exists());
    fs::rename(old, root.0.join("original")).unwrap();
    close_item();
    assert!(!old.exists());
    fs::create_dir(old).unwrap();
    close_item();
    assert!(!old.join("memory").exists());
}

#[tokio::test]
async fn neither_a_damaged_bot_id_nor_a_link_can_redirect_overlay_cleanup() {
    let root = Scratch::new();
    let outside = Scratch::new();
    let path = folder(&root, "First");
    write(&root.0, "settings.yml");
    let configs = root.0.join("bot-config");
    fs::create_dir(&configs).unwrap();
    let (control, _) = host(
        &root,
        json!([{"id":"../settings","name":"First","folder":path}]),
    );
    confirm(&control, "../settings").await;
    assert_eq!(
        fs::read_to_string(root.0.join("settings.yml")).unwrap(),
        "settings.yml"
    );
    let second = control.create_bot("Second", None, None).unwrap();
    let config = format!("{}.yml", second.id);
    write(&outside.0, &config);
    fs::remove_dir(&configs).unwrap();
    link(&outside.0, &configs);
    write(Path::new(&second.folder), "skills/test/SKILL.md");
    assert!(control.refresh_bot_launch(&second).is_err());
    confirm(&control, &second.id).await;
    assert_eq!(fs::read_to_string(outside.0.join(&config)).unwrap(), config);
}

#[tokio::test]
async fn an_unwritable_room_or_paired_receipt_reverts_the_folder_and_thread() {
    use crate::agentctl::journal::rooms::RoomRecord;
    for file in ["rooms.json", "room-asks.json"] {
        let root = Scratch::new();
        let (control, _, id) =
            ada_in(&root, &kept_files(&root), Mails::default(), |_, _| None).await;
        let chat = "/s/group.jsonl";
        control
            .bots()
            .change(&id, |bot| bot.room_chats.push(chat.into()));
        control.rooms().add(RoomRecord {
            id: "room".into(),
            name: "Group".into(),
            threads: [(id.clone(), chat.into())].into(),
            ..Default::default()
        });
        remember_ask(&control, &id, chat);
        let before = control.bot_named(&id).unwrap();
        let path = root.0.join(file);
        let saved = path.with_extension("saved");
        fs::rename(&path, &saved).unwrap();
        fs::create_dir(&path).unwrap();
        control.rename_bot(&before, "Bea").await.unwrap();
        let after = control.bot_named(&id).unwrap();
        assert!(after.moving.is_none());
        assert_eq!(after.folder, before.folder);
        assert_eq!(after.home, before.home);
        assert!(Path::new(&after.folder).is_dir() && !root.0.join("Bea").exists());
        assert_eq!(control.rooms().find("room").unwrap().threads[&id], chat);
        assert_eq!(control.across().asked[0].turns[0].chat, chat);
        fs::remove_dir(&path).unwrap();
        fs::rename(saved, &path).unwrap();
        assert_eq!(restored_asks(&root)[0].turns[0].chat, chat);
        let rooms: Value =
            serde_json::from_slice(&fs::read(root.0.join("rooms.json")).unwrap()).unwrap();
        assert_eq!(rooms[0]["threads"][&id], chat);
    }
}

#[tokio::test]
async fn a_worker_address_that_cannot_be_saved_rolls_the_directory_back() {
    use crate::agentctl::journal::items::ItemRecord;

    let root = Scratch::new();
    let files = Files {
        items: None,
        ..kept_files(&root)
    };
    let (control, _, id) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let before = control.bot_named(&id).unwrap();
    let home = before.home.clone().unwrap();
    write(Path::new(&before.folder), "attachments/picture.png");
    remember_ask(&control, &id, &home);
    // The in-memory fixture has no durable journal. Promotion must fail closed.
    control
        .items()
        .add(ItemRecord {
            id: "work".into(),
            bot: id.clone(),
            session: home.clone(),
            title: "Tracked".into(),
            status: "working".into(),
            ..Default::default()
        })
        .unwrap();
    control.rename_bot(&before, "Bea").await.unwrap();
    let after = control.bot_named(&id).unwrap();
    assert_eq!(after.folder, before.folder);
    assert_eq!(after.home, before.home);
    assert!(after.moving.is_none());
    assert_eq!(control.items().get("work").unwrap().session, home);
    assert_eq!(control.across().asked[0].turns[0].chat, home);
    assert!(
        Path::new(&before.folder)
            .join("attachments/picture.png")
            .is_file()
    );
    assert!(!root.0.join("Bea").exists());
}

#[tokio::test]
async fn partial_imports_and_failed_peer_receipts_leave_the_name_available() {
    use super::super::bot_package::{Package, PackageTopic};
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let bots = root.0.join("bots");
    let mut package = Package {
        name: "Book".into(),
        soul: Some("Keep this".into()),
        // Inject a failure after the soul was written, past wire validation.
        memory: vec![PackageTopic {
            topic: "../invalid".into(),
            text: "partial".into(),
        }],
        ..Default::default()
    };
    assert!(control.import_package(&package).is_err());
    assert_eq!(fs::read_dir(&bots).unwrap().count(), 0);
    assert!(control.bots().all().is_empty());
    assert!(!bots.join("invalid.md").exists());

    control.bots().fail_writes = true;
    let create = json!({"action":"create","name":"Book","purpose":"Review"});
    assert!(control.bots_command(create.clone()).await.is_err());
    assert!(control.create_bot("Book", None, None).is_err());
    package.memory.clear();
    assert!(control.import_package(&package).is_err());
    assert!(control.bots().all().is_empty());
    assert_eq!(fs::read_dir(&bots).unwrap().count(), 0);
    let failed = control
        .bots_from(create.clone(), "peer", "Peer", Some("create-id"))
        .await;
    assert!(failed.is_err());
    assert!(control.bots().all().is_empty());
    assert_eq!(fs::read_dir(&bots).unwrap().count(), 0);
    control.bots().fail_writes = false;
    control
        .bots_from(create, "peer", "Peer", Some("create-id"))
        .await
        .unwrap();
    assert!(bots.join("Book/SOUL.md").is_file());
    control.import_package(&package).unwrap();
    assert_eq!(
        fs::read_to_string(bots.join("Book-2/SOUL.md")).unwrap(),
        "Keep this\n"
    );
    assert_eq!(control.bots().all().len(), 2);
}

#[tokio::test]
async fn a_failed_create_never_removes_a_chosen_folder_or_a_replacement() {
    let root = Scratch::new();
    let (control, _) = host(&root, json!([]));
    let selected = folder(&root, "Chosen");
    write(&selected, "only_copy.txt");
    let invalid = json!({"action":"create","name":"Book","folder":selected,
        "skills":[{"name":"../invalid","content":"text"}]});
    assert!(control.bots_command(invalid).await.is_err());
    assert_eq!(
        fs::read_to_string(selected.join("only_copy.txt")).unwrap(),
        "only_copy.txt"
    );
    let replacement = folder(&root, "New");
    let unpublished = BotRecord {
        folder: replacement.to_string_lossy().into_owned(),
        managed_folder: Some(true),
        folder_identity: Some(crate::fs::disk::directory_identity(&replacement).unwrap()),
        ..Default::default()
    };
    fs::rename(&replacement, root.0.join("former")).unwrap();
    write(&replacement, "unrelated.txt");
    control.discard_unpublished(&control.bots(), &unpublished);
    assert!(replacement.join("unrelated.txt").is_file());
}

#[cfg(any(windows, target_os = "macos"))]
#[tokio::test]
async fn a_different_case_of_the_parent_must_resolve_to_the_real_bots_root() {
    let root = Scratch::new();
    let original = folder(&root, "rngan");
    write(&original, "SOUL.md");
    let alias = root.0.join("BOTS").join("rngan");
    let same = alias.is_dir();
    if !same {
        // On a case-sensitive volume this is a separate untrusted tree.
        write(&alias, "SOUL.md");
        write(&original, "owner.txt");
    }
    let (control, _) = host(&root, json!([{"id":"r","name":"RNGAN","folder":alias}]));
    control.bots_tick().await;
    let expected = confirm(&control, "r").await;
    if same {
        assert_eq!(
            expected["deleteFolder"],
            json!(alias.with_file_name("RNGAN"))
        );
        assert_eq!(fs::read_dir(root.0.join("bots")).unwrap().count(), 0);
    } else {
        assert!(expected.get("deleteFolder").is_none());
        assert!(alias.join("SOUL.md").is_file() && original.join("owner.txt").is_file());
    }
}
