use super::*;
use crate::agentctl::journal::bots::FolderMove;
use crate::agentctl::runtime::tests::rig;
use crate::agentctl::service::Files;

const ADA: &str = "bot-aaaaaaaaaaaa";
const OTHER: &str = "bot-bbbbbbbbbbbb";

fn request(port: u64, id: &str, path: Option<&str>) -> Result<Value, Fault> {
    let params = json!({ "port": port, "botId": id, "sessionPath": path });
    launch(serde_json::from_value(params).unwrap(), false)
}

fn header(path: &str, cwd: &str, id: &str) {
    let head = json!({ "type": "session", "id": id, "cwd": cwd });
    std::fs::write(path, format!("{{\"type\":\"title\"}}\n{head}\n")).unwrap();
}

#[test]
fn a_missing_path_or_renderer_launch_options_do_not_request_a_new_bot_chat() {
    for params in [
        json!({ "port": 1, "botId": ADA }),
        json!({ "port": 1, "botId": ADA, "sessionPath": null, "cwd": "/another" }),
    ] {
        assert!(serde_json::from_value::<Launch>(params).is_err());
    }
}

#[tokio::test]
async fn legacy_folder_preflight_and_rollback_keep_chat_launch_available() {
    for (n, case) in [
        "native-pin",
        "missing-helper",
        "empty",
        "partial",
        "rename-native",
    ]
    .into_iter()
    .enumerate()
    {
        let dir = tempfile::tempdir().unwrap();
        let old = crate::paths::legacy_bots_root(dir.path()).join("ada");
        let new = crate::paths::bots_root(dir.path()).join("Ada");
        let sessions = dir.path().join(".omp/agent/sessions");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        let first = sessions.join("first.jsonl");
        let moved = sessions.join("moved.jsonl");
        header(first.to_str().unwrap(), old.to_str().unwrap(), "first");
        let port = 97_210 + n as u64;
        let files = Files {
            bots_root: Some(crate::paths::bots_root(dir.path())),
            ..Files::default()
        };
        let (control, _, calls) = rig(port, json!({}), files, {
            let (old, new, first, moved) = (old.clone(), new.clone(), first.clone(), moved.clone());
            move |method, args| match method {
                "stored" => Ok(json!([])),
                "bots.relocate" => {
                    let paths = args["sessions"].as_array().unwrap();
                    if paths.is_empty() {
                        assert_eq!(case, "empty");
                        return Ok(json!({}));
                    }
                    if args["preflight"] == true {
                        assert!(old.is_dir() && !new.exists());
                        if case == "partial" {
                            return Ok(
                                json!({ (first.to_str().unwrap()): moved, (first.with_file_name("second.jsonl").to_str().unwrap()): moved.with_file_name("second-moved.jsonl") }),
                            );
                        }
                        assert_eq!(paths.len(), 1);
                        if case == "missing-helper" {
                            assert!(first.is_file());
                        } else {
                            assert_eq!(paths[0], "direct:123");
                        }
                        Err("session cannot move".into())
                    } else {
                        assert_eq!(case, "partial");
                        assert!(!old.exists() && new.is_dir());
                        std::fs::rename(&first, &moved).unwrap();
                        Err("second session disappeared".into())
                    }
                }
                "bots.restoreSession" => {
                    assert_eq!(args["session"], json!(moved));
                    assert!(old.is_dir());
                    std::fs::rename(&moved, &first).unwrap();
                    Ok(json!(first))
                }
                _ => Ok(Value::Null),
            }
        });
        let mut bot = BotRecord {
            id: ADA.into(),
            name: "Ada".into(),
            folder: old.to_str().unwrap().into(),
            ..Default::default()
        };
        match case {
            "native-pin" | "rename-native" => {
                bot.chat_pins.push(crate::agentctl::journal::bots::ChatPin {
                    path: "direct:123".into(),
                    id: "123".into(),
                })
            }
            "missing-helper" | "partial" => bot.home = Some(first.to_str().unwrap().into()),
            _ => {}
        }
        if case == "partial" {
            let second = first.with_file_name("second.jsonl");
            header(second.to_str().unwrap(), old.to_str().unwrap(), "second");
            bot.sessions.push(second.to_str().unwrap().into());
        }
        if case == "rename-native" {
            bot.renamed_from = Some("Ada".into());
            bot.name = "Bea".into();
        }
        control.bots().add(bot);
        if case == "rename-native" {
            control.follow_name(ADA).await.unwrap();
        } else {
            control.relocate_legacy(ADA).await.unwrap();
        }
        let expected = if case == "empty" { &new } else { &old };
        assert!(expected.is_dir());
        assert_ne!(old.exists(), new.exists());
        assert!(control.bots().find(ADA).unwrap().moving.is_none());
        assert_eq!(request(port, ADA, None).unwrap()["cwd"], json!(expected));
        assert!(first.is_file() && !moved.exists());
        assert_eq!(
            std::fs::read_dir(old.parent().unwrap()).unwrap().count(),
            usize::from(case != "empty")
        );
        if matches!(case, "native-pin" | "missing-helper" | "rename-native") {
            assert!(
                !calls
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(m, _)| m == "bots.release")
            );
        }
        control.host.port().close();
    }
}

#[tokio::test]
async fn local_launch_pins_only_its_stock_pair_and_keeps_the_delivery_home() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let names = ["legacy.jsonl", "new.jsonl", "other.jsonl"]
        .map(|name| dir.path().join(name).to_str().unwrap().to_owned());
    let [old, new, foreign] = names.each_ref().map(String::as_str);
    let files = || Files {
        bots: Some(dir.path().join("bots.json")),
        ..Files::default()
    };
    let (control, _, _) = rig(7_601, json!({}), files(), |_, _| Ok(Value::Null));
    for (id, folder) in [(ADA, cwd), (OTHER, "elsewhere")] {
        control.bots().add(BotRecord {
            id: id.into(),
            name: if id == ADA { "Ada" } else { "Other" }.into(),
            folder: folder.into(),
            ..BotRecord::default()
        });
    }
    header(old, cwd, "old-stock");
    header(foreign, "elsewhere", "other-stock");
    control.bots().observe(cwd, old);
    control.bots().observe("elsewhere", foreign);
    let answer = request(7_601, ADA, None).unwrap();
    let port = answer["botChatPort"].as_u64().unwrap();
    assert_eq!(
        answer,
        json!({"cwd": cwd, "sessionPath": null, "botId": ADA, "botChatPort": port})
    );
    assert_eq!(
        request(7_601, ADA, Some(old)).unwrap()["botId"],
        Value::Null
    );
    assert!(bot_chat_authority(port, ADA, Some(old)).is_err());
    control.bots().change(ADA, |bot| bot.paused = true);
    assert!(request(7_601, ADA, Some(old)).unwrap()["botId"].is_null());
    assert!(request(7_601, ADA, None).is_err());
    control.bots().change(ADA, |bot| bot.paused = false);
    assert!(request(7_601, ADA, Some(foreign)).is_err());
    assert!(request(7_601, ADA, Some(new)).is_err());
    for id in ["Ada", " bot-aaaaaaaaaaaa", "bot-cccccccccccc"] {
        assert!(request(7_601, id, None).is_err());
    }
    let prior = bot_chat_prior_paths(port, ADA).unwrap();
    assert!(prior.contains(old) && prior.contains(foreign) && !prior.contains(new));
    assert!(!observe_bot_chat(port, ADA, cwd, None, new, "stock-one"));
    header(new, cwd, "stock-one");
    // The generic activity can arrive before the newly launched omp's own correlated state reply.
    control.bots().observe(cwd, new);
    assert!(request(7_601, ADA, Some(new)).unwrap()["botId"].is_null());
    assert!(!observe_bot_chat(
        port,
        ADA,
        cwd,
        None,
        foreign,
        "other-stock"
    ));
    assert!(!observe_bot_chat(port, ADA, cwd, None, new, "forged"));
    assert!(observe_bot_chat(port, ADA, cwd, None, new, "stock-one"));
    assert!(bot_chat_matches(port, ADA, cwd, Some((new, "stock-one"))));
    assert!(!bot_chat_matches(
        port,
        OTHER,
        cwd,
        Some((new, "stock-one"))
    ));
    let local = control.bots_state();
    assert_eq!(local["bots"][0]["home"], old);
    assert_eq!(local["bots"][0]["chatHome"], new);
    assert!(local["bots"][0].get("chatPins").is_none());
    let shared = control.bots_share();
    assert!(shared["state"]["bots"][0].get("chatHome").is_none());
    assert!(shared["state"]["bots"][0].get("chatPins").is_none());
    control.host.port().close();
    assert!(!bot_chat_matches(port, ADA, cwd, None));

    // Main reuses its control port on reconnect; the old incarnation cannot address the new runtime.
    let (restored, _, _) = rig(7_601, json!({}), files(), |_, _| Ok(Value::Null));
    let answer = request(7_601, ADA, Some(new)).unwrap();
    assert!(!bot_chat_matches(port, ADA, cwd, None));
    let reopened = answer["botChatPort"].as_u64().unwrap();
    assert_eq!(answer["botId"], ADA);
    assert_eq!(answer["sessionPath"], new);
    assert_eq!(
        bot_chat_authority(reopened, ADA, Some(new)).unwrap(),
        (cwd.to_owned(), Some("stock-one".to_owned()))
    );
    assert!(observe_bot_chat(
        reopened,
        ADA,
        cwd,
        Some(new),
        new,
        "stock-one"
    ));
    assert!(!observe_bot_chat(
        reopened,
        ADA,
        cwd,
        Some(new),
        new,
        "other"
    ));
    assert!(!observe_bot_chat(
        reopened,
        ADA,
        cwd,
        Some(new),
        old,
        "stock-one"
    ));
    header(new, cwd, "replacement");
    assert!(request(7_601, ADA, Some(new)).is_err());
    assert!(bot_chat_authority(reopened, ADA, Some(new)).is_err());
    std::fs::remove_file(new).unwrap();
    assert!(request(7_601, ADA, Some(new)).is_err());
    assert!(bot_chat_authority(reopened, ADA, Some(new)).is_err());
    restored.host.port().close();
}

#[tokio::test]
async fn paused_moving_deleted_and_removed_bots_do_not_keep_a_grant() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let path = dir.path().join("saved.jsonl");
    let path = path.to_str().unwrap();
    let (control, _, _) = rig(7_603, json!({}), Files::default(), |_, _| Ok(Value::Null));
    control.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        ..BotRecord::default()
    });
    let port = request(7_603, ADA, None).unwrap()["botChatPort"]
        .as_u64()
        .unwrap();
    control.bots().change(ADA, |bot| bot.paused = true);
    assert!(request(7_603, ADA, None).is_err());
    assert!(!bot_chat_matches(port, ADA, cwd, None));
    control.bots().change(ADA, |bot| {
        bot.paused = false;
        bot.moving = Some(FolderMove::default());
    });
    assert!(bot_chat_authority(port, ADA, None).is_err());
    control.bots().change(ADA, |bot| bot.moving = None);
    header(path, cwd, "deleted-stock");
    assert!(observe_bot_chat(
        port,
        ADA,
        cwd,
        None,
        path,
        "deleted-stock"
    ));
    let state = json!({"deleted":{"byId":{"deleted-stock":1}}});
    crate::ports::apply_state(control.host.port(), 1, &state.to_string()).unwrap();
    assert!(request(7_603, ADA, Some(path)).is_err());
    assert!(!bot_chat_matches(
        port,
        ADA,
        cwd,
        Some((path, "deleted-stock"))
    ));
    let state = json!({"deleted":{"byPath":[{"path":path, "at":2}]}});
    crate::ports::apply_state(control.host.port(), 2, &state.to_string()).unwrap();
    assert!(request(7_603, ADA, Some(path)).is_err());
    assert!(!bot_chat_matches(
        port,
        ADA,
        cwd,
        Some((path, "deleted-stock"))
    ));
    control.bots().remove(ADA).unwrap();
    assert!(request(7_603, ADA, None).is_err());
    assert!(!bot_chat_matches(port, ADA, cwd, None));
    control.host.port().close();
}

#[tokio::test]
async fn registered_non_hex_bot_id_opens_legacy_and_fresh_chats_while_names_and_duplicates_fail() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let home = dir.path().join("dispatch-home.jsonl");
    let home = home.to_str().unwrap();
    header(home, cwd, "dispatch-home");
    let (control, _, _) = rig(7_605, json!({}), Files::default(), |_, _| Ok(Value::Null));
    control.bots().add(BotRecord {
        id: "courier".into(),
        name: "Courier".into(),
        folder: cwd.into(),
        home: Some(home.into()),
        sessions: vec![home.into()],
        ..BotRecord::default()
    });
    assert_eq!(
        request(7_605, "courier", Some(home)).unwrap()["botId"],
        Value::Null
    );
    assert_eq!(
        request(7_605, "courier", None).unwrap()["botId"],
        json!("courier")
    );
    for invalid in ["Courier", " courier", "courier\n", ""] {
        assert!(request(7_605, invalid, Some(home)).is_err());
        assert!(request(7_605, invalid, None).is_err());
    }
    // Duplicate IDs in bots.json stay refused.
    control.bots().add(BotRecord {
        id: "courier".into(),
        name: "Courier 2".into(),
        folder: cwd.into(),
        ..BotRecord::default()
    });
    assert!(request(7_605, "courier", Some(home)).is_err());
    assert!(request(7_605, "courier", None).is_err());
    control.host.port().close();
}

#[tokio::test]
async fn deleting_bot_chats_evicts_pins_sessions_and_home_and_allows_fresh_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let first = dir.path().join("first.jsonl").to_str().unwrap().to_owned();
    let second = dir.path().join("second.jsonl").to_str().unwrap().to_owned();
    let files = Files {
        bots: Some(dir.path().join("bots.json")),
        ..Files::default()
    };
    let (control, _, _) = rig(7_607, json!({}), files, |_, _| Ok(Value::Null));
    control.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        ..BotRecord::default()
    });
    let port = request(7_607, ADA, None).unwrap()["botChatPort"]
        .as_u64()
        .unwrap();
    header(&first, cwd, "stock-first");
    header(&second, cwd, "stock-second");
    control.bots().observe(cwd, &first);
    control.bots().observe(cwd, &second);
    assert!(observe_bot_chat(
        port,
        ADA,
        cwd,
        None,
        &first,
        "stock-first"
    ));
    assert!(observe_bot_chat(
        port,
        ADA,
        cwd,
        None,
        &second,
        "stock-second"
    ));
    assert_eq!(control.bots_state()["bots"][0]["chatHome"], first);
    assert_eq!(control.bots_state()["bots"][0]["home"], first);

    // Tombstone the first chat: metadata immediately promotes the second chat even before forget_deleted.
    let state = json!({"deleted":{"byPath":[{"path": first, "at": 10}]}});
    crate::ports::apply_state(control.host.port(), 1, &state.to_string()).unwrap();
    let snap = control.bots_state();
    assert_eq!(snap["bots"][0]["chatHome"], second);
    assert_eq!(snap["bots"][0]["home"], second);
    assert_eq!(snap["bots"][0]["sessions"], json!([second]));
    // Re-observing a racing tab for the deleted chat must not resurrect it in bots.json.
    let racing = json!({
        "deleted": {"byPath": [{"path": first, "at": 10}]},
        "tabs": [{"tabId": "t1", "cwd": cwd, "status": "ready", "sessionPath": first}]
    });
    crate::ports::apply_state(control.host.port(), 2, &racing.to_string()).unwrap();
    let runtime = runtime_of(7_607).unwrap();
    runtime.forget_deleted();
    control.observe_bots();
    {
        let bots = control.bots();
        let bot = bots.find(ADA).unwrap();
        assert_eq!(bot.home.as_deref(), Some(second.as_str()));
        assert_eq!(bot.sessions, vec![second.clone()]);
        assert_eq!(bot.chat_pins.len(), 1);
        assert_eq!(bot.chat_pins[0].path, second);
    }

    // Tombstone the second chat by local stock id: forget_deleted clears home/chatHome/sessions so
    // clicking the bot starts a fresh chat cleanly instead of failing on a deleted path.
    let state = json!({
        "deleted": {
            "byPath": [{"path": first, "at": 10}],
            "byId": {"stock-second": 20},
            "localById": {"stock-second": 20}
        }
    });
    crate::ports::apply_state(control.host.port(), 3, &state.to_string()).unwrap();
    runtime.forget_deleted();
    let snap = control.bots_state();
    assert!(snap["bots"][0]["home"].is_null());
    assert!(snap["bots"][0].get("chatHome").is_none());
    assert_eq!(snap["bots"][0]["sessions"], json!([]));
    assert!(request(7_607, ADA, Some(&first)).is_err());
    assert!(request(7_607, ADA, Some(&second)).is_err());
    assert_eq!(request(7_607, ADA, None).unwrap()["botId"], ADA);
    control.host.port().close();
}

#[tokio::test]
async fn remote_device_by_id_tombstone_never_wipes_local_bot_chat_and_canonical_paths_match() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let local_chat = dir
        .path()
        .join("2026-11-30T00-00-00Z_shared-id.jsonl")
        .to_str()
        .unwrap()
        .to_owned();
    let (control, _, _) = rig(7_609, json!({}), Files::default(), |_, _| Ok(Value::Null));
    control.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        ..BotRecord::default()
    });
    let port = request(7_609, ADA, None).unwrap()["botChatPort"]
        .as_u64()
        .unwrap();
    header(&local_chat, cwd, "shared-id");
    control.bots().observe(cwd, &local_chat);
    assert!(observe_bot_chat(
        port,
        ADA,
        cwd,
        None,
        &local_chat,
        "shared-id"
    ));

    // A paired/remote computer deleted its copy of `shared-id`: byId contains it, but localById does not.
    let remote_only = json!({
        "deleted": {
            "byPath": [{"path": "/remote/2026-11-30T00-00-00Z_shared-id.jsonl", "device": "peer-1", "at": 100}],
            "byId": {"shared-id": 100},
            "localById": {}
        }
    });
    crate::ports::apply_state(control.host.port(), 1, &remote_only.to_string()).unwrap();
    let runtime = runtime_of(7_609).unwrap();
    runtime.forget_deleted();
    assert_eq!(control.bots_state()["bots"][0]["chatHome"], local_chat);
    assert_eq!(control.bots_state()["bots"][0]["home"], local_chat);
    assert_eq!(
        request(7_609, ADA, Some(&local_chat)).unwrap()["botId"],
        ADA
    );

    // Even when a legacy caller omits localById, a remote byPath entry for the id does not wipe local state.
    let remote_legacy = json!({
        "deleted": {
            "byPath": [{"path": "/remote/2026-11-30T00-00-00Z_shared-id.jsonl", "device": "peer-1", "at": 100}],
            "byId": {"shared-id": 100}
        }
    });
    crate::ports::apply_state(control.host.port(), 2, &remote_legacy.to_string()).unwrap();
    runtime.forget_deleted();
    assert_eq!(control.bots_state()["bots"][0]["chatHome"], local_chat);
    assert_eq!(
        request(7_609, ADA, Some(&local_chat)).unwrap()["botId"],
        ADA
    );

    // Canonical path comparison matches Windows drive-case, dot-segments, verbatim prefixes, and
    // macOS/POSIX symlink aliases via the cached canonical tombstone index.
    let state = HostState {
        deleted: crate::agentctl::service::host::Tombstones::new(
            vec![crate::agentctl::service::host::DeletedPath {
                path: r"\\?\C:\Users\Alice\.omp\sessions\sub\..\.\chat.jsonl".into(),
                device: None,
                at: 50.0,
            }],
            Default::default(),
            None,
        ),
        ..Default::default()
    };
    assert_eq!(
        state.deleted_at_path("c:/Users/Alice/.omp/./sessions/chat.jsonl", None),
        Some(50.0)
    );
    assert_eq!(
        state.deleted_at_path(r"C:\Users\Alice\..\Alice\.omp\sessions\chat.jsonl", None),
        Some(50.0)
    );
    // Distinct directory casing is NOT blindly lowercased, preserving case-sensitive NTFS directories.
    assert_eq!(
        state.deleted_at_path(r"C:\Users\Alice\.omp\Sessions\chat.jsonl", None),
        None
    );
    #[cfg(unix)]
    {
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(dir.path(), &alias).unwrap();
        let aliased = alias
            .join("2026-11-30T00-00-00Z_shared-id.jsonl")
            .to_str()
            .unwrap()
            .to_owned();
        let local_delete = json!({
            "deleted": {
                "byPath": [{"path": aliased, "at": 200}],
                "byId": {},
                "localById": {}
            }
        });
        crate::ports::apply_state(control.host.port(), 3, &local_delete.to_string()).unwrap();
        runtime.forget_deleted();
        assert!(control.bots_state()["bots"][0]["home"].is_null());
        assert_eq!(control.bots_state()["bots"][0]["sessions"], json!([]));
    }
    control.host.port().close();
}

fn home_accounts(dir: &Path, entries: &[(&str, crate::agent::BackendId)]) {
    use crate::agent::BackendId;
    let accounts: Vec<_> = entries.iter().map(|(id, backend)| {
        let storage = match backend {
            BackendId::Omp => json!({"kind":"omp_profile","isolated":true,"relative_dir":"omp/test"}),
            BackendId::ProviderCli(cli) => json!({
                "kind":"managed_cli_home", "isolated":true, "relative_dir":format!("fixture/{id}"),
                "env_var": crate::accounts::cli_isolation_env_var(*cli).unwrap_or("HOME"),
            }),
            BackendId::DirectApi(_) => json!({"kind":"encrypted_secret","secret_ref":id}),
        };
        json!({
            "id":id,"kind":crate::accounts::AccountRuntimeKind::from(backend.kind()),
            "backend":backend,"label":id,"enabled":true,"storageSpec":storage,
            "identity":{"email":"fixture","planTier":"fixture"},
            "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,
        })
    }).collect();
    std::fs::write(
        dir.join("accounts.json"),
        json!({"version":2,"revision":1,"accounts":accounts}).to_string(),
    )
    .unwrap();
}

#[tokio::test]
async fn home_after_an_account_reset_keeps_history_but_never_reuses_a_private_thread() {
    use crate::agent::{BackendId, DirectApiProvider, ProviderCliKind, ResumeHandle};
    let dir = tempfile::tempdir().unwrap();
    let cwd = r"C:\Users\admin\.momo\bots\스풋";
    let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
    let other = BackendId::DirectApi(DirectApiProvider::OpenAi);
    let mut old = ResumeHandle::new(codex, "thread-before-reset");
    old.set_account_id("old");
    let (host, _, _) = rig(
        98412,
        json!({}),
        Files {
            bots: Some(dir.path().join("bots.json")),
            ..Files::default()
        },
        |_, _| Err("unexpected stock launch".into()),
    );
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "스풋".into(),
        folder: cwd.into(),
        home: Some(old.native_id.clone()),
        home_handle: Some(old.clone()),
        ..Default::default()
    });

    let missing = host.open_home_chat(ADA, false).await.unwrap_err();
    assert!(missing.has_code("needs_account"));
    assert_eq!(
        host.bots().find(ADA).unwrap().home_handle.as_ref(),
        Some(&old)
    );

    // The first ready account is a different provider. Prefer the original backend.
    home_accounts(dir.path(), &[("other", other), ("new", codex)]);
    let home = host.open_home_chat(ADA, false).await.unwrap();
    assert_eq!(home["cwd"], cwd);
    assert_ne!(home["path"], old.native_id);
    assert_eq!(home["resumeHandle"]["backend"], json!(codex));
    assert_eq!(home["resumeHandle"]["metadata"]["accountId"], "new");
    assert!(
        host.bots()
            .find(ADA)
            .unwrap()
            .sessions
            .contains(&old.native_id)
    );
    assert_eq!(host.open_home_chat(ADA, false).await.unwrap(), home);

    // With no Codex account left, create a Home on the active backend.
    home_accounts(dir.path(), &[("other", other)]);
    let next = host.open_home_chat(ADA, false).await.unwrap();
    assert_ne!(next["path"], home["path"]);
    assert_eq!(next["resumeHandle"]["backend"], json!(other));
    assert_eq!(next["resumeHandle"]["metadata"]["accountId"], "other");
    assert_eq!(host.open_home_chat(ADA, false).await.unwrap(), next);
    host.host.port().close();
}

#[tokio::test]
async fn a_split_home_follows_only_its_own_worker_open_receipt_after_a_restart() {
    use crate::agent::{BackendId, ProviderCliKind, ResumeHandle};
    use crate::agentctl::journal::call_journal::CallBegin;
    use crate::agentctl::service::JournalFile;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    home_accounts(dir.path(), &[("owner", backend)]);
    let handle = |path: &str| {
        let mut h = ResumeHandle::new(backend, path);
        h.set_account_id("owner");
        h
    };
    let tab = |id: &str, path: &str, former: &str| {
        json!({
            "tabId":id, "sessionPath":path, "formerIds":[former], "cwd":cwd, "backend":backend,
            "nativeHandle":handle(path), "status":"ready", "title":"same title"
        })
    };
    let (control, _, _) = rig(
        98418,
        json!({"tabs":[tab("new-tab", "current", "home-tab"), tab("other-tab","sibling","unrelated")]}),
        Files {
            bots: Some(dir.path().join("bots.json")),
            calls: Some(JournalFile { file: None }),
            ..Files::default()
        },
        |_, _| Err("unexpected stock launch".into()),
    );
    control.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        home: Some("old".into()),
        home_handle: Some(handle("old")),
        sessions: vec!["old".into(), "sibling".into(), "current".into()],
        ..Default::default()
    });
    assert_eq!(
        control.open_home_chat(ADA, false).await.unwrap()["path"],
        "old"
    );
    {
        let mut calls = control.calls().unwrap();
        for (key, caller) in [
            ("peer\nold\ncall-1", "unrelated"),
            ("\nold\ncall-2", "home-tab"),
        ] {
            calls
                .begin(CallBegin {
                    key: key.into(),
                    tool: "momo_session_open".into(),
                    caller_tab_id: caller.into(),
                    intent: None,
                    opened: None,
                })
                .unwrap();
            calls.note(key, "child").unwrap();
        }
    }
    assert_eq!(
        control.open_home_chat(ADA, false).await.unwrap()["path"],
        "current"
    );
    assert_eq!(
        control.bot_named(ADA).unwrap().sessions,
        ["current", "sibling"]
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_split_pending_home_recovers_its_confirmed_chat_without_absorbing_a_side_chat() {
    use crate::agent::journal::{JournalHeader, JournalStore, cli_journal_id};
    use crate::agent::{BackendId, ProviderCliKind, ResumeHandle};
    use crate::agentctl::journal::bots::BotWorker;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    let old = "momo-pending-before-crash";
    let native = "confirmed";
    home_accounts(dir.path(), &[("owner", backend)]);
    let (control, _, _) = rig(
        98417,
        json!({}),
        Files {
            bots: Some(dir.path().join("bots.json")),
            ..Files::default()
        },
        |_, _| Err("unexpected stock launch".into()),
    );
    let mut pending = ResumeHandle::new(backend, old);
    pending.set_account_id("owner");
    control.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        home: Some(old.into()),
        home_handle: Some(pending),
        sessions: vec![old.into(), "other".into(), native.into()],
        workers: vec![BotWorker {
            session: "kid".into(),
            opened_by_session: Some(old.into()),
            ..Default::default()
        }],
        ..Default::default()
    });
    let store = JournalStore::new(dir.path().join("agent-journals"));
    let id = cli_journal_id(backend, native);
    let mut header = JournalHeader::new(&id, backend);
    header.cwd = Some(dir.path().into());
    header.metadata.insert("accountId".into(), "owner".into());
    header
        .metadata
        .insert("catalogNativeId".into(), native.into());
    header
        .metadata
        .insert("previousPendingId".into(), old.into());
    store.create_new(&header).unwrap();
    for _ in 0..2 {
        assert_eq!(
            control.open_home_chat(ADA, false).await.unwrap()["path"],
            native
        );
    }
    let saved = control.bot_named(ADA).unwrap();
    assert_eq!(saved.sessions, [native, "other"]);
    assert_eq!(saved.workers[0].opened_by_session.as_deref(), Some(native));
    // Older builds could observe the provisional id once more after Home was confirmed.
    // Only the alias proved by the Home journal can be collapsed; the other empty chat stays.
    control.bots().change(ADA, |bot| {
        bot.sessions.push(old.into());
        bot.sessions.push("momo-pending-user-created".into());
    });
    let restored = Bots::new(Some(dir.path().join("bots.json")));
    assert_eq!(
        restored.find(ADA).unwrap().sessions,
        [native, "other", "momo-pending-user-created"]
    );
    control.host.port().close();
}

fn save_cli_target(profile: &Path, backend: crate::agent::BackendId, id: &str) {
    use crate::agent::journal::{JournalHeader, JournalStore, cli_journal_id};
    JournalStore::new(profile.join("agent-journals"))
        .create_new(&JournalHeader::new(cli_journal_id(backend, id), backend))
        .unwrap();
}

#[tokio::test]
async fn a_switched_home_keeps_its_new_owner_across_reopen_and_late_events() {
    use crate::agent::{BackendId, ProviderCliKind, ResumeHandle};
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    home_accounts(dir.path(), &[("owner", backend)]);
    let (host, _, _) = rig(
        98414,
        json!({"tabs":[{"tabId":"home","cwd":cwd,"status":"ready",
            "backend":backend,"sessionPath":"old"}]}),
        Files {
            bots: Some(dir.path().join("bots.json")),
            ..Files::default()
        },
        |_, _| Err("unexpected stock launch".into()),
    );
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        home: Some("old".into()),
        ..Default::default()
    });
    let mut next = ResumeHandle::new(backend, "current");
    next.set_account_id("owner");
    assert!(
        host.switched_home(cwd, "sibling", "current", Some(next.clone()))
            .is_none()
    );
    assert!(
        host.switched_home("different", "old", "current", Some(next.clone()))
            .is_none()
    );
    let file = dir.path().join("bots.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    save_cli_target(dir.path(), backend, "current");
    assert!(
        host.switched_home(cwd, "old", "current", Some(next))
            .is_some()
    );
    assert_eq!(host.bot_named(ADA).unwrap().sessions, ["current"]);
    std::fs::remove_dir(&file).unwrap();
    // feed_desktop commits the new owner before the desktop's next control snapshot.
    host.observe_bots();
    assert_eq!(host.bots().find(ADA).unwrap().sessions, ["current"]);
    let late = ResumeHandle::new(backend, "late");
    assert!(host.switched_home(cwd, "old", "late", Some(late)).is_none());
    let home = host.open_home_chat(ADA, false).await.unwrap();
    assert_eq!(home["path"], "current");
    assert_eq!(home["resumeHandle"]["metadata"]["accountId"], "owner");
    assert_eq!(host.bots().find(ADA).unwrap().sessions, ["current"]);
    let mut reopened = Bots::new(Some(file));
    assert!(
        !reopened.observe(cwd, "old"),
        "a restored tab is still the old chat"
    );
    assert_eq!(reopened.find(ADA).unwrap().sessions, ["current"]);
    host.host.port().close();
}

#[tokio::test]
async fn switched_stock_home_does_not_publish_its_old_pin_or_reuse_it_on_delete() {
    use crate::agentctl::journal::bots::ChatPin;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let (host, _, _) = rig(
        98880,
        json!({}),
        Files {
            bots: Some(dir.path().join("bots.json")),
            ..Files::default()
        },
        |_, _| Err("unexpected launch".into()),
    );
    let [a, b, c, other] = ["a", "b", "c", "other"].map(|name| {
        dir.path()
            .join(format!("{name}.jsonl"))
            .to_string_lossy()
            .into_owned()
    });
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        home: Some(a.clone()),
        sessions: vec![a.clone(), other.clone()],
        chat_pins: vec![ChatPin {
            path: a.clone(),
            id: "original".into(),
        }],
        ..Default::default()
    });
    header(&c, cwd, "current");
    for (old, new) in [(&a, &b), (&b, &c)] {
        assert!(host.switched_home(cwd, old, new, None).is_some());
    }
    let published = &host.bots_state()["bots"][0];
    assert_eq!(published["home"], c);
    assert_ne!(published["chatHome"], a);
    assert!(published.get("supersededSessions").is_none());
    let mut reopened = Bots::new(Some(dir.path().join("bots.json")));
    for path in [&a, &b] {
        assert_eq!(
            reopened.find(ADA).unwrap().superseded_sessions.get(path),
            Some(&c)
        );
        assert!(!reopened.observe(cwd, path));
    }
    assert!(reopened.forget_sessions(|path, _| path == c));
    let after = Bots::new(Some(dir.path().join("bots.json")));
    let bot = after.find(ADA).unwrap();
    assert_eq!(bot.home.as_ref(), Some(&other));
    assert!(bot.superseded_sessions.is_empty());
    assert!(bot.chat_pins.iter().any(|pin| pin.path == a));
    host.host.port().close();
}

#[tokio::test]
async fn home_with_a_missing_stock_binary_uses_the_ready_coordinator() {
    use crate::agent::{BackendId, ProviderCliKind};
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let old = dir.path().join("home.jsonl").to_string_lossy().into_owned();
    header(&old, cwd, "home");
    let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
    let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
    home_accounts(
        dir.path(),
        &[
            ("stock", BackendId::Omp),
            ("first", claude),
            ("coordinator", codex),
        ],
    );
    let file = dir.path().join("accounts.json");
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    doc["accounts"][0]["status"] = json!({"state":"binary_missing"});
    std::fs::write(file, doc.to_string()).unwrap();
    std::fs::write(
        dir.path().join("orchestration.json"),
        json!({"version":1,"revision":1,"config":{
            "defaultCoordinator":{"accountId":"coordinator","modelId":"test-model"}
        }})
        .to_string(),
    )
    .unwrap();
    let (host, _, _) = rig(
        98413,
        json!({}),
        Files {
            bots: Some(dir.path().join("bots.json")),
            ..Files::default()
        },
        |_, _| Err("unexpected stock launch".into()),
    );
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        home: Some(old.clone()),
        backend: Some(BackendId::Omp),
        ..Default::default()
    });
    let home = host.open_home_chat(ADA, false).await.unwrap();
    assert_eq!(home["resumeHandle"]["backend"], json!(codex));
    assert_eq!(home["resumeHandle"]["metadata"]["accountId"], "coordinator");
    assert!(host.bots().find(ADA).unwrap().sessions.contains(&old));
    assert!(Path::new(&old).is_file());
    host.host.port().close();
}

#[tokio::test]
async fn one_home_survives_concurrent_opens_close_restart_promotion_and_new_chat() {
    use crate::agent::{BackendId, DirectApiProvider, ProviderCliKind};
    use std::sync::atomic::{AtomicUsize, Ordering};
    for (n, backend) in [
        BackendId::Omp,
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        BackendId::ProviderCli(ProviderCliKind::Codex),
        BackendId::DirectApi(DirectApiProvider::OpenAi),
    ]
    .into_iter()
    .enumerate()
    {
        let root = tempfile::tempdir().unwrap();
        home_accounts(root.path(), &[("owner", backend)]);
        let file = root.path().join("bots.json");
        let files = || Files {
            bots: Some(file.clone()),
            ..Files::default()
        };
        let port = 98210 + n as u64;
        let start = |port| {
            let seq = AtomicUsize::new(0);
            rig(port, json!({}), files(), move |method, args| {
                if method == "bots.stockHomes" {
                    return Ok(json!([]));
                }
                if method != "bots.createHome" {
                    return Ok(Value::Null);
                }
                let id = format!("{port}-{}", seq.fetch_add(1, Ordering::Relaxed));
                let cwd = args["cwd"].as_str().unwrap();
                let path = Path::new(cwd).join(format!("{id}.jsonl"));
                header(path.to_str().unwrap(), cwd, &id);
                Ok(json!({"path":path,"id":id}))
            })
            .0
        };
        let host = start(port);
        let cwd = root.path().to_str().unwrap();
        host.bots().add(BotRecord {
            id: ADA.into(),
            name: "Ada".into(),
            folder: cwd.into(),
            backend: Some(backend),
            ..Default::default()
        });
        let (a, b) = tokio::join!(
            host.open_home_chat(ADA, false),
            host.open_home_chat(ADA, false)
        );
        let mut home = a.unwrap();
        assert_eq!(b.unwrap(), home);
        if backend != BackendId::Omp {
            let handle = crate::agent::ResumeHandle::new(backend, home["path"].as_str().unwrap());
            assert!(crate::agentctl::runtime::native_bot_home(
                cwd,
                Some(&handle)
            ));
            let side = crate::agent::ResumeHandle::new(backend, "another-session");
            assert!(!crate::agentctl::runtime::native_bot_home(cwd, Some(&side)));
        }
        if matches!(backend, BackendId::ProviderCli(_)) {
            let next = crate::agent::ResumeHandle::new(backend, "thread-abcdef");
            crate::agentctl::runtime::promote_bot_home(cwd, home["path"].as_str().unwrap(), &next);
            home = host.open_home_chat(ADA, false).await.unwrap();
            assert_eq!(home["path"], next.native_id);
        }
        let reopened = start(port + 100);
        assert_eq!(reopened.open_home_chat(ADA, false).await.unwrap(), home);
        // New chat on a bot with a Home adds a chat beside it: the Home stays the Home.
        let side = reopened.open_home_chat(ADA, true).await.unwrap();
        assert_ne!(side["path"], home["path"]);
        assert_eq!(reopened.open_home_chat(ADA, false).await.unwrap(), home);
        let bot = reopened.bots().find(ADA).unwrap().clone();
        assert_eq!(bot.home.as_deref(), home["path"].as_str());
        assert!(bot.has_session(side["path"].as_str().unwrap()));
        assert_eq!(bot.sessions.len(), 2);
        // A Slack thread wakes a chat of its own, never the Home, and gets a new one only once that is gone.
        let thread = reopened.thread_chat(cwd, None).await.unwrap();
        let bot = reopened.bots().find(ADA).unwrap().clone();
        assert_eq!(bot.home.as_deref(), home["path"].as_str());
        assert!(bot.sessions[2..] == [thread.clone()]);
        if backend == BackendId::Omp {
            let again = reopened.thread_chat(cwd, Some(&thread)).await;
            assert_eq!(again.unwrap(), thread);
            std::fs::remove_file(&thread).unwrap();
            let next = reopened.thread_chat(cwd, Some(&thread)).await.unwrap();
            assert!(next != thread && Path::new(&next).is_file());
        }
        let stranger = root.path().join("other");
        assert!(
            reopened
                .thread_chat(stranger.to_str().unwrap(), None)
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn switched_bot_retry_cannot_undo_a_confirmed_pending_id() {
    use crate::agent::{BackendId, ProviderCliKind, ResumeHandle};
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let file = dir.path().join("bots.json");
    let (host, _, _) = rig(
        98481,
        json!({}),
        Files {
            bots: Some(file.clone()),
            ..Files::default()
        },
        |_, _| Err("unexpected launch".into()),
    );
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let pending = ResumeHandle::new(backend, "momo-pending-0123456789abcdef0123456789abcdef");
    let confirmed = ResumeHandle::new(backend, "confirmed");
    let p = pending.native_id.as_str();
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        home: Some("a".into()),
        sessions: vec!["a".into(), p.into()],
        ..Default::default()
    });
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    crate::agentctl::runtime::promote_bot_home(cwd, p, &confirmed);
    assert_eq!(
        host.switched_home(cwd, "a", p, Some(pending.clone()))
            .as_deref(),
        Some("confirmed")
    );
    assert_eq!(host.bot_named(ADA).unwrap().sessions, ["confirmed"]);
    std::fs::remove_dir(&file).unwrap();
    host.observe_bots();
    let restored = Bots::new(Some(file));
    let bot = restored.find(ADA).unwrap();
    assert_eq!(bot.sessions, ["confirmed"]);
    assert_eq!(bot.home.as_deref(), Some("confirmed"));
    assert_eq!(bot.home_handle.as_ref().unwrap().native_id, "confirmed");
    for old in ["a", p] {
        assert_eq!(bot.superseded_sessions[old], "confirmed");
    }
    host.host.port().close();
}

#[tokio::test]
async fn a_late_bot_snapshot_cannot_register_the_promoted_id_as_another_chat() {
    use crate::agent::{BackendId, ProviderCliKind, ResumeHandle};
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    home_accounts(dir.path(), &[("owner", backend)]);
    let file = dir.path().join("bots.json");
    let (host, _, _) = rig(
        98421,
        json!({}),
        Files {
            bots: Some(file.clone()),
            ..Files::default()
        },
        |_, _| Err("unexpected stock launch".into()),
    );
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        backend: Some(backend),
        ..Default::default()
    });
    let home = host.open_home_chat(ADA, false).await.unwrap();
    let side = host.open_home_chat(ADA, true).await.unwrap();
    let pending = home["path"].as_str().unwrap();
    host.bots().change(ADA, |bot| {
        let handle = bot.home_handle.as_mut().unwrap();
        handle.checkpoint_cursor = Some("first-account-checkpoint".into());
        handle
            .metadata
            .insert("private".into(), "first-account".into());
    });
    let old = json!({"tabs":[{"tabId":"home","cwd":cwd,"status":"ready",
        "sessionPath":pending,"backend":backend,"nativeHandle":home["resumeHandle"]}]});
    crate::ports::apply_state(host.host.port(), 1, &old.to_string()).unwrap();
    let mut switched = ResumeHandle::new(backend, "momo-pending-replacement");
    switched.set_account_id("second");
    crate::agentctl::runtime::promote_bot_home(cwd, pending, &switched);
    host.observe_bots();
    let mut next = ResumeHandle::new(backend, "confirmed");
    next.set_account_id("second");
    // The lane promotes first. A pass before its resumeHandle reaches the pool still sees the old id.
    crate::agentctl::runtime::promote_bot_home(cwd, &switched.native_id, &next);
    let late = json!({"tabs":[{"tabId":"home","cwd":cwd,"status":"ready",
        "sessionPath":switched.native_id,"backend":backend,"nativeHandle":switched}]});
    crate::ports::apply_state(host.host.port(), 2, &late.to_string()).unwrap();
    host.observe_bots();
    let restored = Bots::new(Some(file));
    let bot = restored.find(ADA).unwrap();
    assert_eq!(bot.home.as_deref(), Some("confirmed"));
    assert_eq!(json!(bot.sessions), json!(["confirmed", side["path"]]));
    next.cwd = Some(cwd.into());
    assert_eq!(bot.home_handle.as_ref(), Some(&next));
    host.host.port().close();
}

#[tokio::test]
async fn a_worker_in_the_bot_folder_never_creates_a_chat() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let (host, _, _) = rig(
        98422,
        json!({"tabs":[
            {"tabId":"home","cwd":cwd,"status":"ready","sessionPath":"home"},
            {"tabId":"child","cwd":cwd,"status":"ready","agentWorker":true,
             "sessionPath":"work","openedBySession":"home"}
        ],"parents":{"child":{"callerTabId":"home"}}}),
        Files::default(),
        |_, _| Err("unexpected stock launch".into()),
    );
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        ..Default::default()
    });
    host.observe_bots();
    let bot = host.bot_named(ADA).unwrap();
    assert_eq!(bot.sessions, ["home"]);
    assert_eq!(bot.workers[0].session, "work");
    host.host.port().close();
}

#[tokio::test]
async fn new_chat_on_a_bot_without_a_home_becomes_its_home() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let root = tempfile::tempdir().unwrap();
    home_accounts(root.path(), &[("owner", crate::agent::BackendId::Omp)]);
    let file = root.path().join("bots.json");
    let seq = AtomicUsize::new(0);
    let host = rig(
        98410,
        json!({}),
        Files {
            bots: Some(file),
            ..Files::default()
        },
        move |method, args| {
            if method != "bots.createHome" {
                return Ok(json!([]));
            }
            let id = format!("first-{}", seq.fetch_add(1, Ordering::Relaxed));
            let cwd = args["cwd"].as_str().unwrap();
            let path = Path::new(cwd).join(format!("{id}.jsonl"));
            header(path.to_str().unwrap(), cwd, &id);
            Ok(json!({"path":path,"id":id}))
        },
    )
    .0;
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: root.path().to_str().unwrap().into(),
        backend: Some(crate::agent::BackendId::Omp),
        ..Default::default()
    });
    let first = host.open_home_chat(ADA, true).await.unwrap();
    assert_eq!(
        host.bots().find(ADA).unwrap().home.as_deref(),
        first["path"].as_str()
    );
    let side = host.open_home_chat(ADA, true).await.unwrap();
    assert_ne!(side["path"], first["path"]);
    assert_eq!(host.open_home_chat(ADA, false).await.unwrap(), first);

    // Set as home chat: the side chat becomes Home, the former Home stays one of its chats.
    let side_path = side["path"].as_str().unwrap();
    let first_path = first["path"].as_str().unwrap();
    host.set_home_chat(ADA, side_path).await.unwrap();
    let bot = host.bots().find(ADA).unwrap().clone();
    assert_eq!(bot.home.as_deref(), Some(side_path));
    assert!(bot.sessions.iter().any(|s| s == first_path));
    assert_eq!(
        host.open_home_chat(ADA, false).await.unwrap()["path"],
        side["path"]
    );
    assert!(
        host.set_home_chat(ADA, "/elsewhere/other.jsonl")
            .await
            .is_err()
    );
    host.host.port().close();
}

/// #1022 review: what a person types in a bot's home chat never reaches Slack, however the chat became the Home.
#[tokio::test]
async fn a_thread_chat_made_home_never_posts_to_slack() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let root = tempfile::tempdir().unwrap();
    home_accounts(root.path(), &[("owner", crate::agent::BackendId::Omp)]);
    let cwd = root.path().to_str().unwrap();
    let seq = AtomicUsize::new(0);
    let host = rig(
        98430,
        json!({}),
        Files {
            bots: Some(root.path().join("bots.json")),
            ..Files::default()
        },
        move |method, args| {
            if method == "bots.stockHomes" {
                return Ok(json!([]));
            }
            if method != "bots.createHome" {
                return Ok(Value::Null);
            }
            let id = format!("chat-{}", seq.fetch_add(1, Ordering::Relaxed));
            let cwd = args["cwd"].as_str().unwrap();
            let path = Path::new(cwd).join(format!("{id}.jsonl"));
            header(path.to_str().unwrap(), cwd, &id);
            Ok(json!({"path":path,"id":id}))
        },
    )
    .0;
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        backend: Some(crate::agent::BackendId::Omp),
        ..Default::default()
    });
    // A bot without a Home gets one first: the thread's chat is not it.
    let first = host.thread_chat(cwd, None).await.unwrap();
    let home = host.bots().find(ADA).unwrap().home.clone().unwrap();
    assert_ne!(first, home);
    assert!(host.is_home_chat(&home) && !host.is_home_chat(&first));

    let file = root.path().join("schedules.json");
    let stored = json!({
        "schedules": [{
            "id":"slack-1","name":"slack","prompt":"Answer","cwd":cwd,"model":null,"autoApprove":false,
            "enabled":true,"createdAt":"2026-11-01T09:00:00.000Z","wakeSession":home,
            "frequency":{"kind":"event","event":{"source":"slack","account":"slack-a","from":["U1"]}},
        }],
        "threads": {"slack-1":[
            {"key":"slack-a:C1:5.1","session":first,"at":"2026-11-01T09:00:00.000Z","mirror":true,"external":false},
        ]},
    });
    let schedules = crate::schedules::open_for_test(&file, &stored);
    host.bots_changed();
    assert_eq!(crate::schedules::thread_chats(&file), [first.as_str()]);

    // The person makes the thread's chat the Home: the thread no longer has it, and its next ask opens another.
    host.set_home_chat(ADA, &first).await.unwrap();
    assert!(host.is_home_chat(&first));
    assert!(crate::schedules::thread_chats(&file).is_empty());
    let next = host.thread_chat(cwd, Some(&first)).await.unwrap();
    assert_ne!(next, first);

    // Another chat is the Home again: the former one does not go back to its thread.
    host.set_home_chat(ADA, &home).await.unwrap();
    assert!(crate::schedules::thread_chats(&file).is_empty());
    crate::schedules::close_for_test(&schedules);
    host.host.port().close();
}

#[tokio::test]
async fn agents_see_a_bots_home_titled_after_the_bot_whatever_it_was_first_named() {
    let root = tempfile::tempdir().unwrap();
    let host = rig(
        98411,
        json!({}),
        Files {
            bots: Some(root.path().join("bots.json")),
            ..Files::default()
        },
        |_, _| Ok(Value::Null),
    )
    .0;
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "Yuyu".into(),
        folder: "/bots/yuyu".into(),
        home: Some("/bots/yuyu/home.jsonl".into()),
        sessions: vec![
            "/bots/yuyu/home.jsonl".into(),
            "/bots/yuyu/side.jsonl".into(),
        ],
        ..Default::default()
    });
    let tab = |path: &str, title: &str, device: Option<&str>| {
        serde_json::from_value::<crate::agentctl::service::types::ControlTab>(json!({
            "tabId": path, "status": "ready", "cwd": "/bots/yuyu", "title": title,
            "sessionPath": path, "device": device,
        }))
        .unwrap()
    };
    let mut tabs = vec![
        tab("/bots/yuyu/home.jsonl", "First greeting", None),
        tab("/bots/yuyu/side.jsonl", "Side chat", None),
        tab("/bots/yuyu/home.jsonl", "Theirs", Some("mac-1")),
    ];
    host.title_bot_homes(&mut tabs);
    let titles: Vec<&str> = tabs.iter().map(|tab| tab.title.as_str()).collect();
    assert_eq!(titles, ["Yuyu home chat", "Side chat", "Theirs"]);
    host.host.port().close();
}

#[tokio::test]
async fn recovers_the_newest_registered_surviving_native_journal_and_keeps_it() {
    use crate::agent::journal::{JournalHeader, JournalStore, cli_journal_id};
    use crate::agent::{BackendId, ProviderCliKind};
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    home_accounts(cwd, &[("owner", backend)]);
    let store = JournalStore::new(cwd.join("agent-journals"));
    for path in ["first-agy", "latest-agy"] {
        let mut h = JournalHeader::new(cli_journal_id(backend, path), backend);
        h.cwd = Some(cwd.to_owned());
        store.create_new(&h).unwrap();
    }
    let files = Files {
        bots: Some(cwd.join("bots.json")),
        ..Default::default()
    };
    let (control, _, _) = rig(98399, json!({}), files, |_, _| Ok(Value::Null));
    control.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.to_str().unwrap().into(),
        sessions: ["first-agy", "latest-agy", "missing-agy"]
            .map(String::from)
            .into(),
        ..Default::default()
    });
    let resolved = control.open_home_chat(ADA, false).await.unwrap();
    assert_eq!(resolved["path"], "latest-agy");
    assert_eq!(resolved["resumeHandle"]["backend"], json!(backend));
    assert_eq!(control.open_home_chat(ADA, false).await.unwrap(), resolved);
    assert_eq!(
        control.saved_native_bot_chat(ADA, "first-agy").unwrap()["path"],
        "first-agy"
    );
    assert!(control.saved_native_bot_chat(ADA, "unknown-agy").is_err());
    assert_eq!(control.open_home_chat(ADA, false).await.unwrap(), resolved);
    control.host.port().close();
}

#[tokio::test]
async fn a_registry_without_session_pointers_recovers_the_newest_real_stock_chat_without_granting_it()
 {
    let dir = tempfile::tempdir().unwrap();
    home_accounts(dir.path(), &[("owner", crate::agent::BackendId::Omp)]);
    let cwd = dir.path().to_str().unwrap().to_string();
    let mut rows = Vec::new();
    for (id, modified) in [("old", "1"), ("new", "2"), ("missing", "3")] {
        let path = dir.path().join(format!("{id}.jsonl"));
        if id != "missing" {
            header(path.to_str().unwrap(), &cwd, id);
        }
        rows.push(json!({"id":id,"path":path,"cwd":cwd,"modified":modified}));
    }
    let files = Files {
        bots: Some(dir.path().join("bots.json")),
        ..Default::default()
    };
    let (control, _, _) = rig(98400, json!({}), files, move |method, _| {
        if method == "bots.stockHomes" {
            Ok(json!(rows))
        } else {
            Err("unexpected allocation".into())
        }
    });
    control.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd,
        backend: Some(crate::agent::BackendId::Omp),
        ..Default::default()
    });
    let home = control.open_home_chat(ADA, false).await.unwrap();
    assert_eq!(home["path"], json!(dir.path().join("new.jsonl")));
    assert!(control.bots().find(ADA).unwrap().chat_pins.is_empty());
    assert_eq!(control.open_home_chat(ADA, false).await.unwrap(), home);
    control.host.port().close();
}

#[tokio::test]
async fn closed_cli_home_recovers_the_catalog_identity_without_a_saved_tab() {
    use crate::agent::journal::{JournalHeader, JournalStore, cli_journal_id};
    use crate::agent::{BackendId, ProviderCliKind};
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    home_accounts(cwd, &[("owner", backend)]);
    let mut header = JournalHeader::new(cli_journal_id(backend, "saved-thread"), backend);
    header.cwd = Some(cwd.to_owned());
    header
        .metadata
        .insert("catalogNativeId".into(), "saved-thread".into());
    header.metadata.insert("accountId".into(), "owner".into());
    JournalStore::new(cwd.join("agent-journals"))
        .create_new(&header)
        .unwrap();
    let (control, _, _) = rig(
        98402,
        json!({}),
        Files {
            bots: Some(cwd.join("bots.json")),
            ..Files::default()
        },
        |_, _| Err("unexpected new chat".into()),
    );
    control.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.to_str().unwrap().into(),
        ..Default::default()
    });
    let home = control.open_home_chat(ADA, false).await.unwrap();
    assert_eq!(home["path"], "saved-thread");
    assert_eq!(home["resumeHandle"]["metadata"]["accountId"], "owner");
    assert_eq!(control.open_home_chat(ADA, false).await.unwrap(), home);
    control.host.port().close();
}

#[tokio::test]
async fn recovers_a_hashed_cli_journal_from_a_saved_window_without_guessing_a_thread() {
    use crate::agent::journal::{JournalHeader, JournalStore, cli_journal_id};
    use crate::agent::{BackendId, ProviderCliKind, ResumeHandle};
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    home_accounts(cwd, &[("test-account", backend)]);
    let mut h = ResumeHandle::new(backend, "thread-retained");
    h.set_account_id("test-account");
    let mut head = JournalHeader::new(cli_journal_id(backend, &h.native_id), backend);
    head.cwd = Some(cwd.to_owned());
    JournalStore::new(cwd.join("agent-journals"))
        .create_new(&head)
        .unwrap();
    let (control, _, _) = rig(
        98401,
        json!({}),
        Files {
            bots: Some(cwd.join("bots.json")),
            ..Default::default()
        },
        |_, _| Err("unexpected new chat".into()),
    );
    control.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.to_str().unwrap().into(),
        backend: Some(backend),
        ..Default::default()
    });
    assert!(control.open_home_chat(ADA, false).await.is_err());
    assert!(control.bots().find(ADA).unwrap().home.is_none());
    crate::prefs::set(cwd.join("prefs.json").to_str().unwrap(),"webTabLayouts",json!({"phone":{"tabs":[{"backend":backend,"sessionPath":h.native_id,"resumeHandle":h,"cwd":cwd}]}})).unwrap();
    let home = control.open_home_chat(ADA, false).await.unwrap();
    assert_eq!(home["path"], "thread-retained");
    assert_eq!(
        home["resumeHandle"]["metadata"]["accountId"],
        "test-account"
    );
    control.host.port().close();
}

#[test]
fn bot_launch_accepts_only_the_system_cwd_alias_on_its_own_host() {
    assert_eq!(
        same_bot_cwd("/private/tmp/bot", "/tmp/bot"),
        cfg!(target_os = "macos")
    );
    assert!(!same_bot_cwd("/private/tmp/bot", "/tmp/other"));
    assert!(!same_bot_cwd("/private/tmp/../other", "/tmp/../other"));
    assert!(!same_bot_cwd("/private/custom/bot", "/custom/bot"));
    let cwd = r"C:\Users\admin\.momo\bots\스풋";
    assert!(same_bot_cwd(cwd, r"\\?\c:\Users/admin\.momo/bots\스풋"));
    assert!(!same_bot_cwd(cwd, r"c:/Users/Admin/.momo/bots/스풋"));
    assert!(!same_bot_cwd(
        cwd,
        r"c:/Users/admin/.momo/bots/other/../스풋"
    ));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bot.jsonl");
    let file = path.to_str().unwrap();
    header(file, r"\\?\c:\Users/admin\.momo/bots\스풋", "registered");
    assert!(saved_stock_identity(file, "registered", cwd));
    assert!(!saved_stock_identity(file, "other", cwd));
    assert!(!saved_stock_identity(
        file,
        "registered",
        r"C:\Users\admin\.momo\bots\other"
    ));
}

#[tokio::test]
async fn windows_bot_history_binds_the_registered_thread_to_its_journal_and_enabled_owner() {
    use crate::agent::journal::{JournalHeader, JournalStore, cli_journal_id};
    use crate::agent::{BackendId, ProviderCliKind};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let folder = r"C:\Users\admin\.momo\bots\스풋";
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let native = "thread-windows";
    let store = JournalStore::new(root.join("agent-journals"));
    let write = |thread: &str, cwd: &str, recorded: &str| {
        let id = cli_journal_id(backend, thread);
        let mut header = JournalHeader::new(&id, backend);
        header.cwd = Some(cwd.into());
        header
            .metadata
            .insert("catalogNativeId".into(), recorded.into());
        header.metadata.insert("accountId".into(), "owner".into());
        store.create_new(&header).unwrap();
        crate::sessions::journal_ref(backend, &id)
    };
    let reference = write(native, r"\\?\c:\Users/admin\.momo/bots\스풋", native);
    let other = write("other", folder, "other");
    let outside = write("outside", r"C:\Users\admin\.momo\bots\other", "outside");
    let mismatch = write("wrong-id", folder, native);
    let (host, _, _) = rig(
        98553,
        json!({}),
        Files {
            bots: Some(root.join("bots.json")),
            ..Default::default()
        },
        |_, _| Err("unexpected stock launch".into()),
    );
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "스풋".into(),
        folder: folder.into(),
        sessions: vec![native.into(), "outside".into(), "wrong-id".into()],
        ..Default::default()
    });
    home_accounts(root, &[("owner", backend)]);
    for path in [native, &reference] {
        let chat = host.saved_native_bot_chat(ADA, path).unwrap();
        assert_eq!(chat["path"], native);
        assert_eq!(chat["resumeHandle"]["nativeId"], native);
        assert_eq!(chat["resumeHandle"]["cwd"], folder);
        assert_eq!(chat["resumeHandle"]["metadata"]["accountId"], "owner");
    }
    for bad in [
        &other[..],
        &outside,
        &mismatch,
        "wrong-id",
        "outside",
        "momo-journal:codex:../thread",
        &reference.replace("journal:codex:", "journal:claude_code:"),
    ] {
        assert!(host.saved_native_bot_chat(ADA, bad).is_err(), "{bad}");
    }
    assert_eq!(
        host.open_home_chat(ADA, false).await.unwrap()["path"],
        native
    );
    let file = root.join("accounts.json");
    let mut accounts: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    accounts["accounts"][0]["enabled"] = json!(false);
    std::fs::write(file, accounts.to_string()).unwrap();
    for path in [native, &reference] {
        assert!(host.saved_native_bot_chat(ADA, path).is_err());
    }
    host.host.port().close();
}

#[test]
fn switched_bot_pin_after_deleting_an_unrelated_home_depends_on_the_open_target() {
    use crate::agentctl::journal::bots::ChatPin;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let [a, b] =
        ["pin", "unsaved"].map(|id| dir.path().join(format!("{id}.jsonl")).display().to_string());
    header(&a, cwd, "pin");
    for open in [false, true] {
        let mut bots = Bots::new(None);
        let mut bot = BotRecord {
            id: ADA.into(),
            name: "Ada".into(),
            folder: cwd.into(),
            home: Some("unrelated".into()),
            sessions: vec![a.clone()],
            chat_pins: vec![ChatPin {
                path: a.clone(),
                id: "pin".into(),
            }],
            ..Default::default()
        };
        bot.continue_session(&a, &b);
        bots.add(bot);
        let state = serde_json::from_value(if open {
            json!({"tabs":[{"tabId":"b","cwd":cwd,"status":"ready","sessionPath":b}]})
        } else {
            json!({})
        })
        .unwrap();
        assert!(bots.forget_sessions_in(Some(&state), |path, _| path == "unrelated"));
        let bot = bots.find(ADA).unwrap();
        assert_eq!(bot.home.as_ref(), Some(if open { &b } else { &a }));
        assert_eq!(bot.superseded_sessions.contains_key(&a), open);
    }
}

#[tokio::test]
async fn switched_bot_closed_unsaved_target_reuses_original_pin() {
    exercise_home(98581, false, &["close", "open"]).await;
}

// A always survives. With no chat left, or after removal of its account,
// even a normal Home open may legitimately create a new conversation.
#[tokio::test]
async fn switched_bot_home_never_creates_a_third_chat_across_event_orders() {
    // Every order of close, restart, delete and recovery, with Home opened
    // at each boundary. The failed save may be lost on process exit.
    for saved in [false, true] {
        for index in 0..24 {
            let mut remaining = vec!["close", "restart", "delete", "recover"];
            let mut order = vec!["fail", "open"];
            let mut permutation = index;
            while !remaining.is_empty() {
                let n = remaining.len();
                order.push(remaining.remove(permutation % n));
                order.push("open");
                permutation /= n;
            }
            exercise_home(98600 + index as u64 + 24 * u64::from(saved), saved, &order).await;
        }
    }
}

async fn exercise_home(port: u64, saved: bool, order: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    home_accounts(dir.path(), &[("owner", crate::agent::BackendId::Omp)]);
    let file = dir.path().join("bots.json");
    let (host, _, calls) = rig(
        port,
        json!({}),
        Files {
            bots: Some(dir.path().join("bots.json")),
            ..Default::default()
        },
        |method, args| {
            if method == "bots.createHome" {
                Ok(
                    json!({"id":"extra","path":Path::new(args["cwd"].as_str().unwrap()).join("extra.jsonl")}),
                )
            } else {
                Ok(json!([]))
            }
        },
    );
    let a = dir.path().join("original.jsonl").display().to_string();
    let b = dir.path().join("empty.jsonl").display().to_string();
    header(&a, cwd, "original");
    host.bots().add(BotRecord {
        id: ADA.into(),
        name: "Ada".into(),
        folder: cwd.into(),
        home: Some(a.clone()),
        sessions: vec![a.clone()],
        chat_pins: vec![crate::agentctl::journal::bots::ChatPin {
            path: a.clone(),
            id: "original".into(),
        }],
        ..Default::default()
    });
    // Keep the last saved snapshot on disk. Replacing bots.json with a directory
    // would spend 5.1 s in Windows rename retries on every attempted save.
    let previous = std::fs::read(&file).unwrap();
    host.bots().fail_writes = order.contains(&"fail");
    if saved {
        header(&b, cwd, "replacement");
    }
    assert!(host.switched_home(cwd, &a, &b, None).is_some());
    // The old snapshot can arrive before the first publication of B, saved or not.
    let old = json!({"tabs":[{"tabId":"current","cwd":cwd,"sessionPath":a,"status":"running"}]});
    crate::ports::apply_state(host.host.port(), 1, &old.to_string()).unwrap();
    host.observe_bots();
    let switched = host.bot_named(ADA).unwrap();
    assert_eq!(switched.sessions, std::slice::from_ref(&b));
    assert_eq!(switched.superseded_sessions[&a], b);
    if !host.bots().fail_writes {
        assert!(host.set_home_chat(ADA, &a).await.is_err());
    }
    let open = json!({"tabs":[{"tabId":"current","cwd":cwd,"sessionPath":b,"status":"ready"}]});
    crate::ports::apply_state(host.host.port(), 2, &open.to_string()).unwrap();
    if !saved {
        // The ordinary launch endpoint never grants access to an unwritten target.
        assert_eq!(
            request(port, ADA, Some(&b)).unwrap_err().code,
            "bot_chat_unavailable"
        );
    }
    let mut deleted = false;
    for (step, event) in order.iter().enumerate() {
        match *event {
            "fail" => continue,
            "restart" | "recover" => {
                if host.bots().fail_writes {
                    assert_eq!(std::fs::read(&file).unwrap(), previous);
                    host.bots().fail_writes = false;
                }
                if *event == "restart" {
                    *host.bots() = Bots::new(Some(file.clone()));
                }
            }
            "delete" | "close" => {
                crate::ports::apply_state(host.host.port(), step as u64 + 3, "{}").unwrap();
                if *event == "delete" {
                    if saved {
                        std::fs::remove_file(&b).unwrap();
                    }
                    deleted = true;
                    host.bots().forget_sessions(|path, _| path == b);
                }
            }
            "open" => {
                let result = host.open_home_chat(ADA, false).await;
                // An unavailable registry may refuse a change of Home.
                if result.is_err() && host.bots().fail_writes {
                    continue;
                }
                let path = result.unwrap()["path"].clone();
                assert!(
                    path == a || (!deleted && path == b),
                    "{order:?} at {step}: {path}"
                );
                if !saved && host.host.state().tabs.is_empty() {
                    assert_eq!(path, a);
                }
            }
            _ => unreachable!(),
        }
        let before = host.bot_named(ADA).unwrap();
        host.observe_bots();
        assert_eq!(
            host.bot_named(ADA).unwrap().superseded_sessions,
            before.superseded_sessions,
            "{order:?}"
        );
    }
    let bot = host.bot_named(ADA).unwrap();
    assert_eq!(bot.home.as_ref(), Some(&a), "{order:?}");
    assert!(bot.superseded_sessions.is_empty(), "{order:?}");
    // Home can be a pin outside sessions. Count distinct registered ids.
    let ids: std::collections::HashSet<_> = bot.home.iter().chain(&bot.sessions).collect();
    assert_eq!(ids.len(), if deleted { 1 } else { 2 }, "{order:?}");
    assert!(
        !calls
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "bots.createHome"),
        "{order:?}"
    );
    host.host.port().close();
}
