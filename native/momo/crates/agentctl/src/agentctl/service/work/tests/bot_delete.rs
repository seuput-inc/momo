use super::*;
use crate::agentctl::journal::bots::{BotRecord, BotWorker, WorkerOrigin};

#[tokio::test]
async fn switched_bot_delete_includes_its_unpinned_predecessor_outside_managed_folders() {
    let root = Scratch::new();
    let cwd = root.0.join("custom");
    std::fs::create_dir_all(&cwd).unwrap();
    let [a, b, foreign] = ["a", "b", "foreign"].map(|s| {
        root.0
            .join(format!("{s}.jsonl"))
            .to_string_lossy()
            .into_owned()
    });
    for (path, folder) in [(&a, &cwd), (&b, &cwd), (&foreign, &root.0)] {
        std::fs::write(
            path,
            format!("{}\n", json!({"type":"session","id":path,"cwd":folder})),
        )
        .unwrap();
    }
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        bots_root: Some(root.0.join("managed")),
        ..bot_files(&root)
    };
    let (host, _) = rig_files(json!({}), Caps::default(), &files, |method, args| {
        Ok(match method {
            "stored" => json!([]),
            "bots.cleanupSession" => {
                let file = std::path::Path::new(args["session"].as_str().unwrap());
                if file.with_extension("blocked").exists() {
                    return Err("[bot_session_file] synthetic refusal".into());
                }
                std::fs::remove_file(file).unwrap();
                Value::Null
            }
            _ => Value::Null,
        })
    });
    let mut bot = BotRecord {
        id: "ada".into(),
        name: "Ada".into(),
        folder: cwd.display().to_string(),
        sessions: vec![a.clone()],
        ..Default::default()
    };
    bot.continue_session(&a, &b);
    bot.superseded_sessions
        .insert("prior-native".into(), b.clone());
    bot.superseded_sessions.insert(foreign.clone(), b.clone());
    host.bots().add(bot.clone());
    let plan = host.bot_delete_plan(&bot).await.unwrap();
    assert!(plan.chats().any(|s| s == &a));
    assert!(plan.chats().any(|s| s == &b));
    assert!(!plan.chats().any(|s| s == &foreign));
    let block = std::path::Path::new(&a).with_extension("blocked");
    std::fs::write(&block, "").unwrap();
    assert!(plan.apply(&host, "ada").await.is_err());
    assert!(std::path::Path::new(&b).exists());
    std::fs::remove_file(&block).unwrap();
    let active = json!({"tabs":[tab("busy",json!({"cwd":cwd,"sessionPath":a,"busy":true}))]});
    crate::ports::apply_state(host.host.port(), 1, &active.to_string()).unwrap();
    assert!(host.bot_delete_plan(&bot).await.is_err());
    let active = json!({"tabs":[tab("busy",json!({"cwd":cwd,"sessionPath":"prior-native",
        "backend":{"kind":"provider_cli","provider":"codex"},"busy":true}))]});
    crate::ports::apply_state(host.host.port(), 2, &active.to_string()).unwrap();
    assert!(host.bot_delete_plan(&bot).await.is_err());
    crate::ports::apply_state(host.host.port(), 3, "{}").unwrap();
    host.bots().add(BotRecord {
        id: "other".into(),
        name: "Other".into(),
        folder: root.0.display().to_string(),
        sessions: vec![a.clone()],
        ..Default::default()
    });
    assert!(
        !host
            .bot_delete_plan(&bot)
            .await
            .unwrap()
            .chats()
            .any(|s| s == &a)
    );
    host.bots().change("other", |b| b.sessions.clear());
    let retry = host.bot_delete_plan(&bot).await.unwrap();
    retry.apply(&host, "ada").await.unwrap();
    assert!([a, b].iter().all(|p| !std::path::Path::new(p).exists()));
    assert!(std::path::Path::new(&foreign).exists());
    host.host.port().close();
}

async fn deletes_with_worker_error(device: Option<&str>, error: &'static str) {
    let root = Scratch::new();
    let stale = if device.is_some() {
        "stale"
    } else {
        "/s/stale.jsonl"
    };
    let (control, asked) = rig_files(
        bot_world("/bots/ada"),
        Caps::default(),
        &bot_files(&root),
        move |method, args| match method {
            "stored" => Ok(json!([{"id":"stale","path":"/s/stale.jsonl","cwd":"/repo"}])),
            "bots.cleanupSession" if args["session"] == stale => Err(error.into()),
            "schedules.command" => Ok(json!({"schedules":[]})),
            _ => Ok(Value::Null),
        },
    );
    let worker = |session: &str, device: Option<&str>| BotWorker {
        session: session.into(),
        device: device.map(str::to_owned),
        origin: Some(WorkerOrigin::Opened),
        ..BotWorker::default()
    };
    control.bots().add(BotRecord {
        id: "ada".into(),
        name: "Ada".into(),
        folder: "/bots/ada".into(),
        workers: vec![
            worker(stale, device),
            worker("/s/working.jsonl", Some("workstation")),
        ],
        ..BotRecord::default()
    });
    let preview = control
        .bots_command(json!({"action":"deletePreview","id":"ada"}))
        .await
        .unwrap();
    assert_eq!(preview["workers"], 2);
    let result = control
        .bots_command(json!({"action":"delete","id":"ada","expected":preview}))
        .await
        .unwrap();
    assert_eq!(result["bots"], json!([]));
    assert!(control.bot_named("ada").is_err());
    // Only what was removed is named: the skipped worker (offline, or gone already) is not.
    let deleted = result["deleted"].as_array().unwrap();
    assert!(
        !deleted.iter().any(|item| item["path"] == stale),
        "{deleted:?}"
    );
    assert!(deleted.contains(&json!({"path":"/s/working.jsonl","device":"workstation"})));
    let calls: Vec<_> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, _)| method == "bots.cleanupSession")
        .map(|(_, args)| (args["session"].clone(), args["release"].clone()))
        .collect();
    assert_eq!(
        calls,
        ["/s/bot.jsonl", stale, "/s/working.jsonl"].map(|id| (json!(id), json!(false)))
    );
}

#[tokio::test]
async fn missing_peer_worker_does_not_block_later_live_workers() {
    deletes_with_worker_error(
        Some("studio"),
        "Cannot identify session stale on Studio: Not found",
    )
    .await;
}

#[tokio::test]
async fn already_missing_local_session_is_cleaned_up() {
    deletes_with_worker_error(None, "[no_such_session] Not found").await;
}

#[tokio::test]
async fn a_closed_peer_worker_file_failure_does_not_block_bot_deletion() {
    deletes_with_worker_error(Some("studio"), "[bot_session_file] sharing violation").await;
}

#[tokio::test]
async fn bot_deletion_finishes_with_a_missing_account_and_an_undeletable_chat() {
    let root = Scratch::new();
    let account = root
        .0
        .join("accounts/omp/acc_123/sessions/-.momo-bots-스풋");
    let missing = root
        .0
        .join("accounts/omp/acc_removed/sessions/p/gone.jsonl");
    let denied = account.join("a.jsonl");
    let later = account.join("b.jsonl");
    // A directory cannot be unlinked as a file even by an elevated test runner.
    std::fs::create_dir_all(&denied).unwrap();
    std::fs::write(&later, "{}").unwrap();
    let (control, _) = rig_files(
        bot_world("/repo"),
        Caps::default(),
        &bot_files(&root),
        |method, args| match method {
            "stored" => Ok(json!([])),
            "bots.cleanupSession" => {
                std::fs::remove_file(args["session"].as_str().unwrap())
                    .map_err(|error| format!("[bot_session_file] {error}"))?;
                Ok(Value::Null)
            }
            "schedules.command" => Ok(json!({"schedules":[]})),
            _ => Ok(Value::Null),
        },
    );
    control.bots().add(BotRecord {
        id: "bot".into(),
        name: "스풋".into(),
        folder: "/bots/스풋".into(),
        sessions: [&missing, &denied, &later]
            .map(|file| file.display().to_string())
            .to_vec(),
        ..Default::default()
    });
    let config = root.0.join("bot-config/bot.yml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "name: 스풋").unwrap();
    control
        .items()
        .add(crate::agentctl::journal::items::ItemRecord {
            id: "task".into(),
            bot: "bot".into(),
            session: denied.display().to_string(),
            title: "Test task".into(),
            status: "planned".into(),
            version: 1,
            ..Default::default()
        })
        .unwrap();
    assert!(control.items().committed_get("task").is_some());
    let expected = control
        .bots_command(json!({"action":"deletePreview","id":"bot"}))
        .await
        .unwrap();
    assert_eq!(expected["chats"], 2);
    let result = control
        .bots_command(json!({"action":"delete","id":"bot","expected":expected}))
        .await
        .unwrap();
    assert_eq!(result["deleted"], json!([{"path":later}]));
    assert!(denied.is_dir());
    assert!(!later.exists());
    assert!(control.bot_named("bot").is_err());
    assert!(!config.exists());
    assert!(control.items().committed_get("task").is_none());
}

#[tokio::test]
async fn offline_worker_does_not_block_its_owners_deletion() {
    deletes_with_worker_error(Some("studio"), "[remote_offline] Studio went offline").await;
}

#[tokio::test]
async fn delete_keeps_open_and_closed_chats_moved_to_a_user_project() {
    let root = Scratch::new();
    let folder = root.0.join("모모");
    std::fs::create_dir(&folder).unwrap();
    let mut world = bot_world(folder.to_str().unwrap());
    world["tabs"] = json!([
        tab("empty", json!({"cwd":format!("{}/.",folder.display())})),
        tab(
            "moved",
            json!({"cwd":"/code/app","botChatId":"momo","sessionPath":"/s/history.jsonl"})
        ),
        tab(
            "peer",
            json!({"cwd":folder,"device":"offline","botChatId":"momo"})
        ),
    ]);
    let (control, asked) =
        rig_files(
            world,
            Caps::default(),
            &bot_files(&root),
            |method, _| match method {
                "stored" => Ok(json!([
                    {"id":"closed","path":"/s/closed.jsonl","cwd":"/code/app","botChatId":"momo"},
                    {"id":"other","path":"/s/other.jsonl","cwd":"/code/app","botChatId":"other"}
                ])),
                "schedules.command" => Ok(json!({"schedules":[]})),
                _ => Ok(Value::Null),
            },
        );
    control.bots().add(BotRecord {
        id: "momo".into(),
        name: "모모".into(),
        folder: folder.display().to_string(),
        ..Default::default()
    });
    let preview = control
        .bots_command(json!({"action":"deletePreview","id":"momo"}))
        .await
        .unwrap();
    assert_eq!(preview["chats"], 1);
    control
        .bots_command(json!({"action":"delete","id":"momo","expected":preview}))
        .await
        .unwrap();
    let calls: Vec<_> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "bots.cleanupSession")
        .map(|(_, a)| a["session"].clone())
        .collect();
    assert_eq!(calls, [json!("empty")]);
}

#[tokio::test]
async fn native_close_failure_keeps_the_bot_and_names_remaining_chats() {
    let root = Scratch::new();
    let mut world = bot_world("/bots/momo");
    world["tabs"] = json!([
        tab(
            "native",
            json!({"cwd":"/bots/momo", "backend":{"kind":"provider_cli","provider":"codex"}, "sessionPath":"native-id"})
        ),
        tab("z-empty", json!({"cwd":"/bots/momo"})),
    ]);
    let (control, _) = rig_files(
        world,
        Caps::default(),
        &bot_files(&root),
        |method, _| match method {
            "stored" => Ok(json!([])),
            "bots.closeNative" => Err("backend changed".into()),
            _ => Ok(Value::Null),
        },
    );
    control.bots().add(BotRecord {
        id: "momo".into(),
        name: "모모".into(),
        folder: "/bots/momo".into(),
        ..Default::default()
    });
    let preview = control
        .bots_command(json!({"action":"deletePreview","id":"momo"}))
        .await
        .unwrap();
    let error = control
        .bots_command(json!({"action":"delete","id":"momo","expected":preview}))
        .await
        .unwrap_err();
    assert!(
        error.message().contains("Not processed: z-empty (local)"),
        "{}",
        error.message()
    );
    assert!(control.bot_named("momo").is_ok());
}

#[test]
fn custom_bot_folder_does_not_own_user_subprojects() {
    use crate::agentctl::journal::bots::BotStorage;
    let tmp = Scratch::new();
    let root = tmp.0.join("managed");
    let custom = tmp.0.join("code/app");
    let managed = root.join("momo");
    std::fs::create_dir_all(&root).unwrap();
    let file = tmp.0.join("bots.json");
    std::fs::write(&file, json!([
        {"id":"custom","folder":custom},{"id":"managed","folder":managed},{"id":"home","folder":tmp.0}
    ]).to_string()).unwrap();
    let bots = serde_json::from_value::<BotStorage>(json!({"file":file,"root":root}))
        .unwrap()
        .load()
        .unwrap();
    let owner = |cwd: &std::path::Path| bots.owner(cwd.to_str().unwrap(), None, None);
    assert_eq!(owner(&custom.join("web")), None);
    assert_eq!(owner(&custom), Some(Some("custom")));
    assert_eq!(owner(&managed.join("web")), Some(Some("managed")));
    assert_eq!(owner(&root.join("deleted")), Some(None));
}

#[tokio::test]
async fn custom_bot_folder_delete_plan_keeps_user_subprojects_even_with_a_stale_id() {
    let tmp = Scratch::new();
    let folder = tmp.0.join("code/app");
    let child = folder.join("web");
    let mut files = bot_files(&tmp);
    files.bots_root = Some(tmp.0.join("managed"));
    let (control, asked) = rig_files(
        bot_world(folder.to_str().unwrap()),
        Caps::default(),
        &files,
        move |method, _| match method {
            "stored" => Ok(json!([
                {"id":"ordinary","path":"/s/ordinary.jsonl","cwd":child},
                {"id":"stale","path":"/s/stale.jsonl","cwd":child,"botChatId":"custom"}
            ])),
            "schedules.command" => Ok(json!({"schedules":[]})),
            _ => Ok(Value::Null),
        },
    );
    control.bots().add(BotRecord {
        id: "custom".into(),
        name: "custom".into(),
        folder: folder.display().to_string(),
        ..Default::default()
    });
    let preview = control
        .bots_command(json!({"action":"deletePreview","id":"custom"}))
        .await
        .unwrap();
    assert_eq!(preview["chats"], 1);
    control
        .bots_command(json!({"action":"delete","id":"custom","expected":preview}))
        .await
        .unwrap();
    let removed: Vec<_> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "bots.cleanupSession")
        .map(|(_, a)| a["session"].clone())
        .collect();
    assert_eq!(removed, [json!("/s/bot.jsonl")]);
}

/// A bot made in `~/.momo/bots/<slug>` whose folder later became a link to an ordinary project owns no session there by
/// its folder: the project's unmarked sessions stay out of its delete and of its rows; its registered chat still goes.
#[tokio::test]
async fn a_managed_bot_folder_that_became_a_link_owns_no_project_session() {
    use crate::agentctl::journal::bots::BotStorage;
    let tmp = Scratch::new();
    let home = tmp.0.join("home");
    let project = tmp.0.join("project");
    let root = crate::paths::bots_root(&home);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    let folder = root.join("ada");
    if !crate::fs::disk::test_symlink(&project, &folder) {
        return;
    }
    let mut files = bot_files(&tmp);
    files.bots_root = Some(root.clone());
    let (in_project, in_link) = (project.clone(), folder.clone());
    let (control, asked) = rig_files(
        bot_world(folder.to_str().unwrap()),
        Caps::default(),
        &files,
        move |method, _| match method {
            "stored" => Ok(json!([
                {"id":"mine","path":"/s/mine.jsonl","cwd":in_project},
                {"id":"via","path":"/s/via.jsonl","cwd":in_link}
            ])),
            "schedules.command" => Ok(json!({"schedules":[]})),
            _ => Ok(Value::Null),
        },
    );
    control.bots().add(BotRecord {
        id: "ada".into(),
        name: "Ada".into(),
        folder: folder.display().to_string(),
        sessions: vec!["/s/bot.jsonl".into()],
        ..Default::default()
    });
    let preview = control
        .bots_command(json!({"action":"deletePreview","id":"ada"}))
        .await
        .unwrap();
    assert_eq!(preview["chats"], 1, "{preview}");
    control
        .bots_command(json!({"action":"delete","id":"ada","expected":preview}))
        .await
        .unwrap();
    let removed: Vec<_> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "bots.cleanupSession")
        .map(|(_, a)| a["session"].clone())
        .collect();
    assert_eq!(removed, [json!("/s/bot.jsonl")]);

    // The session list's owner: no row in the project, nor in the link, is the bot's or an orphan of it.
    let file = tmp.0.join("bots.json");
    std::fs::write(
        &file,
        json!([{"id":"ada","name":"Ada","folder":folder}]).to_string(),
    )
    .unwrap();
    let bots = serde_json::from_value::<BotStorage>(json!({"file":file,"root":root}))
        .unwrap()
        .load()
        .unwrap();
    assert_eq!(bots.owner(project.to_str().unwrap(), None, None), None);
    assert_eq!(
        bots.owner(project.join("web").to_str().unwrap(), None, None),
        None
    );
}
