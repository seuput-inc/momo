use super::*;
use crate::remote::attachments::{Answer, Command, Request, Sink, Timing, deliver};
use std::fs;

fn owner(profile: &Path) -> IpcContext {
    IpcContext {
        caller: serde_json::from_value(json!({"key":"w9051","window":9051,"nativeWindow":true}))
            .unwrap(),
        user_data: Some(profile.to_owned()),
    }
}

async fn invoke(ctx: &IpcContext, args: Value) -> Value {
    super::super::bot_connectors::ipc_bots_command(ctx.clone(), vec![args])
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn only_native_windows_even_for_read_or_cancel() {
    let temp = tempfile::tempdir().unwrap();
    for caller in [
        json!({"key":"w1","window":1,"nativeWindow":false}),
        json!({"key":"c1","window":1,"connId":"connection"}),
        json!({"key":"w1","window":1,"deviceId":"peer"}),
        json!({"key":"c1","window":-1}),
        json!({"key":"agent","window":null}),
    ] {
        let mut ctx = owner(temp.path());
        ctx.caller = serde_json::from_value(caller).unwrap();
        for action in [
            "folderPick",
            "folderScan",
            "folderStart",
            "folderStatus",
            "folderCancel",
            "folderList",
            "folderRemove",
        ] {
            let error = super::super::bot_connectors::ipc_bots_command(
                ctx.clone(),
                vec![json!({"action":action})],
            )
            .await
            .unwrap_err();
            assert_eq!(error.code, "access_denied", "{action}");
        }
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn native_pick_is_scoped_to_the_window_and_original_directory() {
    let _guard = crate::ipc::TEST_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let chosen = root.join("chosen");
    fs::create_dir(&chosen).unwrap();
    let ctx = owner(&root);
    let (shell, _out, mut frames) = crate::server::Events::capture();
    crate::ipc::windows::SHELL.send_replace(None);
    crate::ipc::windows::attach(&shell).unwrap();
    let port = crate::ipc::windows::SHELL.borrow().clone().unwrap();
    let pick = tokio::spawn(command(ctx.clone(), vec![json!({"action":"folderPick"})]));
    let frame = frames.recv().await.unwrap();
    let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
    assert_eq!(request["data"]["method"], "sidecar.pickFolder");
    assert_eq!(request["data"]["args"]["wc"], 9051);
    let answer = serde_json::to_string(&chosen).unwrap();
    crate::ports::apply_answer(&port, request["data"]["ask"].as_u64().unwrap(), Ok(&answer));
    let response = pick.await.unwrap().unwrap().unwrap();
    let mismatch = tokio::spawn(command(
        ctx.clone(),
        vec![json!({"action":"folderPick","dropped":"another"})],
    ));
    let frame = frames.recv().await.unwrap();
    let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
    crate::ports::apply_answer(&port, request["data"]["ask"].as_u64().unwrap(), Ok(&answer));
    assert_eq!(mismatch.await.unwrap().unwrap_err().code, "invalid_path");
    crate::ipc::windows::SHELL.send_replace(None);
    assert_eq!(response["path"], json!(chosen));
    assert_eq!(response["name"], "chosen");
    let id = response["selectionId"].as_str().unwrap();
    let mut other = ctx.clone();
    other.caller.window = Some(9052);
    assert_eq!(
        invoke(&other, json!({"action":"folderCancel","id":id})).await["ok"],
        false
    );
    let source = PICKS.relock().get(id).unwrap().source.clone();
    source.check().await.unwrap();
    fs::rename(&chosen, root.join("moved")).unwrap();
    fs::create_dir(&chosen).unwrap();
    assert_eq!(source.check().await, Err(Refusal::SourceChanged));
    window_closed(9051);
    assert!(!PICKS.relock().contains_key(id));
    assert!(
        command(ctx, vec![json!({"action":"folderPick","path":chosen})])
            .await
            .is_err()
    );
}

#[derive(Clone)]
struct Loopback(Store);

impl Sink for Loopback {
    async fn ask(&self, request: Request) -> Result<Answer> {
        Ok(self.0.answer("synthetic", "bot", request).await)
    }
}

#[tokio::test]
async fn inventory_exposes_only_completed_paths_and_retries_only_the_chosen_key() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let ctx = owner(&root);
    let store = Store::new(&root);
    fs::create_dir(root.join("tree")).unwrap();
    fs::write(root.join("tree/item"), b"test").unwrap();
    fs::write(root.join("tree/.env"), b"omitted").unwrap();
    let mut packed = Selection::scan(
        root.clone(),
        vec!["tree".into()],
        HashSet::new(),
        uuid(),
        "bot".into(),
    )
    .await
    .unwrap()
    .pack()
    .await
    .unwrap();
    store
        .receive(
            "other",
            "bot",
            Request {
                id: uuid(),
                command: Command::Begin {
                    offer: packed.offer.clone(),
                },
            },
        )
        .await
        .unwrap();
    let list = json!({"action":"folderList"});
    let first = invoke(&ctx, list.clone()).await;
    let pending = &first["items"][0];
    assert_eq!(pending["status"], "incoming");
    assert!(pending["reservedBytes"].as_u64().unwrap() > 0);
    assert!(pending["directory"].is_null());
    assert!(pending.get("label").is_none());
    let copy = deliver(
        &mut packed,
        &Loopback(store),
        "synthetic",
        "bot",
        Timing::default(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(copy.omitted.secrets, 1);
    let current = invoke(&ctx, list.clone()).await;
    assert!(!current.to_string().contains(".env"));
    let complete = current["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["status"] == "complete")
        .unwrap();
    assert_eq!(complete["directory"], copy.directory);
    assert_eq!(complete["label"], "tree");
    assert_eq!(complete["storedBytes"], 4);
    assert_eq!(complete["reservedBytes"], 0);
    assert!(complete["diskBytes"].is_u64());
    assert_eq!(
        invoke(&ctx, json!({"action":"folderRemove","key":"../tree"})).await["ok"],
        false
    );
    let remove = json!({"action":"folderRemove","key":complete["key"]});
    // A directory in place of the archive prevents cleanup after its durable fence.
    let archive = Path::new(&copy.directory)
        .parent()
        .unwrap()
        .join("incoming.zip");
    fs::create_dir(&archive).unwrap();
    assert_eq!(invoke(&ctx, remove.clone()).await["ok"], false);
    let retry = invoke(&ctx, list.clone()).await;
    assert!(
        retry["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["key"] == complete["key"]
                && item["status"] == "cleanupPending"
                && item["directory"].is_null()
                && item.get("label").is_none())
    );
    fs::remove_dir(&archive).unwrap();
    assert_eq!(invoke(&ctx, remove).await["ok"], true);
    assert_eq!(invoke(&ctx, list).await["items"], json!([pending]));
    assert_eq!(fs::read(root.join("tree/item")).unwrap(), b"test");
}

fn target() -> Target {
    Target {
        tab_id: "synthetic-tab".into(),
        bot_id: Some("bot".into()),
        device: Some("test-device".into()),
    }
}

#[tokio::test(start_paused = true)]
async fn new_preview_revokes_the_old_one_and_bad_confirmation_burns_the_id() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let ctx = owner(&root);
    let owner = Owner {
        win: 9053,
        profile: root.clone(),
    };
    let response = remember(owner.clone(), root.to_str().unwrap().into())
        .await
        .unwrap();
    let selection_id = response["selectionId"].as_str().unwrap().to_owned();
    let args = Scan {
        target: Route::Tab(target()),
        selection_id: selection_id.clone(),
        previous_paths: vec![],
        include_dirs: vec![],
    };
    let start_for = |id: &str| Start {
        id: id.into(),
        target: Route::Tab(target()),
        secrets: vec![],
    };
    let review = || Preview {
        at: Instant::now(),
        selection: None,
        previous: Totals::default(),
        bound: Bound::Tab(
            Destination {
                chat_id: None,
                win: owner.win,
                target: target(),
                session: "chat".into(),
                cwd: "dummy".into(),
            },
            None,
        ),
    };
    let first = uuid();
    let second = uuid();
    begin(&owner, &args, &first).unwrap();
    begin(&owner, &args, &second).unwrap();
    assert_eq!(publish(&owner, &first, review()), Err(Refusal::Cancelled));
    publish(&owner, &second, review()).unwrap();
    let mut changed = start_for(&second);
    changed.target = Route::Tab(Target {
        device: None,
        ..target()
    });
    assert_eq!(
        start(owner.clone(), ctx.caller.clone(), changed),
        Err(Refusal::AccessDenied)
    );
    assert_eq!(
        start(owner.clone(), ctx.caller.clone(), start_for(&second)),
        Err(Refusal::AccessDenied)
    );

    let third = uuid();
    begin(&owner, &args, &third).unwrap();
    publish(&owner, &third, review()).unwrap();
    tokio::time::advance(REVIEW_TIME).await;
    assert_eq!(
        start(owner.clone(), ctx.caller.clone(), start_for(&third)),
        Err(Refusal::AccessDenied)
    );
    let fourth = uuid();
    begin(&owner, &args, &fourth).unwrap();
    publish(&owner, &fourth, review()).unwrap();
    cancel(&owner, &fourth).unwrap();
    assert_eq!(
        start(owner.clone(), ctx.caller, start_for(&fourth)),
        Err(Refusal::Cancelled)
    );
    cancel(&owner, &selection_id).unwrap();
    assert!(matches!(
        begin(&owner, &args, &uuid()),
        Err(Refusal::AccessDenied)
    ));
}

#[tokio::test]
async fn opt_in_is_per_directory_and_does_not_turn_on_secrets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let tree = root.join("tree");
    fs::create_dir_all(tree.join("node_modules")).unwrap();
    fs::create_dir(tree.join("target")).unwrap();
    fs::write(tree.join("node_modules/.env"), b"synthetic").unwrap();
    fs::write(tree.join("visible"), b"file").unwrap();
    let source = Source {
        identity: identify(tree.clone()).await.unwrap(),
        path: tree,
        name: "tree".into(),
    };
    let args = |include_dirs| Scan {
        selection_id: uuid(),
        target: Route::Tab(target()),
        previous_paths: vec![],
        include_dirs,
    };
    let id = uuid();
    let selection = inspect(&source, &args(vec![]), &id, true)
        .await
        .unwrap()
        .unwrap();
    let response = preview(&id, Some(&selection), Totals::default());
    assert_eq!(
        response["excluded"],
        json!([
            {"source":"tree/node_modules","reason":"regenerable"},
            {"source":"tree/target","reason":"regenerable"}
        ])
    );
    let id = uuid();
    let selection = inspect(&source, &args(vec!["tree/node_modules".into()]), &id, true)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        preview(&id, Some(&selection), Totals::default())["excluded"],
        json!([
            {"source":"tree/node_modules/.env","reason":"secret"},
            {"source":"tree/target","reason":"regenerable"}
        ])
    );
    fs::write(source.path.join("visible"), b"changed").unwrap();
    assert!(matches!(
        selection.pack().await,
        Err(Refusal::SourceChanged)
    ));
    let mut local = args(vec![]);
    local.target = Route::Tab(Target {
        device: None,
        ..target()
    });
    assert!(
        inspect(&source, &local, &uuid(), false)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn incompatible_names_stay_on_the_sender_and_block_packing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let tree = root.join("tree");
    fs::create_dir(&tree).unwrap();
    #[cfg(not(windows))]
    fs::write(tree.join("CON.txt"), b"fixture").unwrap();
    let selection = Selection::scan(
        root,
        vec!["tree".into(), "tree".into()],
        HashSet::new(),
        uuid(),
        "bot".into(),
    )
    .await
    .unwrap();
    let response = preview("id", Some(&selection), Totals::default());
    let problems = response["problems"].as_array().unwrap();
    assert!(problems.contains(&json!({"reason":"nameCollision","source":"tree"})));
    #[cfg(not(windows))]
    assert!(problems.contains(&json!({"reason":"unsupportedName","source":"tree/CON.txt"})));
    assert!(selection.pack().await.is_err());
}

#[test]
fn the_shown_session_must_belong_to_that_bot_on_that_device() {
    let target = target();
    let mut row =
        json!({"tabId":target.tab_id,"device":target.device,"cwd":"/bot","sessionPath":"chat"});
    let destination = Destination::from_rows(42, &target, &json!([row])).unwrap();
    let bot = json!({"id":"bot","folder":"/bot","sessions":["chat"]});
    assert!(!destination.registered(&json!({"bots":[bot]})));
    let mut state = json!({"remote":[{"device":"test-device","bots":[bot]}]});
    assert!(destination.registered(&state));
    state["remote"][0]["bots"][0]["sessions"] = json!(["other"]);
    assert!(!destination.registered(&state));
    row["botChatId"] = json!("other");
    assert!(Destination::from_rows(42, &target, &json!([row])).is_none());
    row["botChatId"] = json!("bot");
    row["device"] = Value::Null;
    assert!(Destination::from_rows(42, &target, &json!([row])).is_none());
}

#[tokio::test]
async fn only_the_confirmed_preview_reaches_a_permanent_copy() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let tree = root.join("tree");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join(".env"), b"fixture").unwrap();
    fs::write(tree.join(".env.local"), b"excluded").unwrap();
    fs::write(tree.join("file"), b"ok").unwrap();
    let ctx = owner(&root);
    let source = Source {
        identity: identify(tree.clone()).await.unwrap(),
        path: tree,
        name: "tree".into(),
    };
    let args = Scan {
        selection_id: uuid(),
        target: Route::Tab(target()),
        previous_paths: vec![],
        include_dirs: vec![],
    };
    let id = uuid();
    let select = || inspect(&source, &args, &id, true);
    let plan = select().await.unwrap();
    assert_eq!(
        plan.unwrap().totals(),
        Totals {
            entries: 2,
            bytes: 2
        }
    );
    let mut start = Start {
        id: id.clone(),
        target: Route::Tab(target()),
        secrets: vec!["tree/.env".into()],
    };
    start.target = Route::Tab(Target {
        device: Some("different".into()),
        ..target()
    });
    assert!(matches!(
        pack(
            select().await.unwrap().unwrap(),
            &ctx.caller,
            &start,
            Totals::default()
        )
        .await,
        Err(Refusal::AccessDenied)
    ));
    start.target = Route::Tab(target());
    start.secrets.push("tree/file".into());
    assert!(matches!(
        pack(
            select().await.unwrap().unwrap(),
            &ctx.caller,
            &start,
            Totals::default()
        )
        .await,
        Err(Refusal::AccessDenied)
    ));
    start.secrets.pop();
    let mut packed = pack(
        select().await.unwrap().unwrap(),
        &ctx.caller,
        &start,
        Totals::default(),
    )
    .await
    .unwrap();
    let seen = Mutex::new(vec![]);
    let done = deliver(
        &mut packed,
        &Loopback(Store::new(&root)),
        "synthetic",
        "bot",
        Timing::default(),
        |p| seen.relock().push(p),
    )
    .await
    .unwrap();
    let path = Path::new(&done.directory).join(&source.name);
    let answer = remote_copy(path.to_str().unwrap().into(), done.omitted);
    assert!(
        seen.relock()
            .iter()
            .any(|step| matches!(step, Progress::Sending { .. }))
    );
    assert_eq!(answer["phase"], "complete");
    assert_eq!(answer["kind"], "remote");
    let copy = Path::new(answer["path"].as_str().unwrap());
    assert_ne!(copy, source.path);
    assert_eq!(fs::read(copy.join(".env")).unwrap(), b"fixture");
    assert_eq!(answer["omitted"]["secrets"], 1);
    assert!(!copy.join(".env.local").exists());
    let selection = select().await.unwrap().unwrap();
    fs::write(source.path.join(".env"), b"changed").unwrap();
    assert!(matches!(
        pack(selection, &ctx.caller, &start, Totals::default()).await,
        Err(Refusal::SourceChanged)
    ));
}

#[test]
fn draft_limits_include_only_the_completed_copies_still_attached_to_this_tab() {
    use crate::remote::attachments::{MAX_BYTES, MAX_ENTRIES};
    let mut dest = Destination {
        chat_id: None,
        win: 9057,
        target: target(),
        session: "one".into(),
        cwd: "/bot".into(),
    };
    let paths = vec!["copy-a".into(), "ordinary".into(), "copy-b".into()];
    let each = Totals {
        entries: MAX_ENTRIES / 2,
        bytes: MAX_BYTES / 2,
    };
    dest.record("copy-a", each);
    dest.record("copy-b", each);
    let sum = dest.previous(&paths);
    assert_eq!(
        sum,
        Totals {
            entries: MAX_ENTRIES,
            bytes: MAX_BYTES
        }
    );
    assert!(dest.previous(&paths[..2]).with_folder(each).check().is_ok());
    for extra in [
        Totals {
            entries: 1,
            bytes: 0,
        },
        Totals {
            entries: 0,
            bytes: 1,
        },
    ] {
        assert!(matches!(
            sum.with_folder(extra).check(),
            Err(Refusal::LimitExceeded { .. })
        ));
    }
    dest.session = "other".into();
    assert_eq!(dest.previous(&paths), Totals::default());
    window_closed(dest.win);
    dest.session = "one".into();
    assert_eq!(dest.previous(&paths), Totals::default());
}

#[test]
fn ordinary_tabs_need_an_explicit_null_and_cannot_claim_bot_chats() {
    let mut request = json!({"tabId":"plain","device":null});
    assert!(serde_json::from_value::<Target>(request.clone()).is_err());
    request["botId"] = Value::Null;
    let plain: Target = serde_json::from_value(request).unwrap();
    let mut row = json!({"tabId":"plain","cwd":"/workspace","sessionPath":"ordinary"});
    let dest = Destination::from_rows(42, &plain, &json!([row])).unwrap();
    assert!(dest.registered(&json!({"bots":[]})));
    assert!(
        !dest.registered(&json!({"bots":[{"home":"ordinary","folder":"/workspace","id":"bot"}]}))
    );
    row["botChatId"] = json!("bot");
    assert!(Destination::from_rows(42, &plain, &json!([row])).is_none());
}

#[tokio::test]
async fn a_room_never_falls_back_to_a_tab() {
    let root = tempfile::tempdir().unwrap();
    let ctx = owner(root.path());
    let request = json!({"action":"folderScan","request":{"selectionId":"stale","includeDirs":[],"target":{"roomId":"r","messageId":"draft","text":"","tabId":"tab","botId":null,"device":null}}});
    assert!(command(ctx, vec![request]).await.is_err());
}

#[tokio::test]
async fn a_page_cannot_forward_private_room_grants_or_post_without_the_folder() {
    let root = tempfile::tempdir().unwrap();
    let ctx = owner(root.path());
    for request in [
        json!({"action":"roomPost","folders":[{"transferId":"fake"}]}),
        json!({"action":"roomPost","folderPlan":"fake"}),
        json!({"action":"roomPost","folders":[{"selectionId":"stale"}]}),
        json!({"action":"roomFolderPlan"}),
        json!({"action":"roomAttachmentStep"}),
    ] {
        assert!(
            super::super::bot_connectors::ipc_bots_command(ctx.clone(), vec![request])
                .await
                .is_err()
        );
    }
    assert!(!handles(
        &json!({"action":"roomPost","attachments":[{"path":"file"}]})
    ));
}

#[test]
fn only_portable_top_level_directories_can_label_a_copy() {
    for name in ["..", "aux", "a/b", "a\\b", "bad?"] {
        assert!(!Selection::valid_root_name(name));
    }
}

#[tokio::test(start_paused = true)]
async fn a_preview_uses_only_the_snapshot_and_never_starts_a_transfer() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let tree = root.join("tree");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("file"), b"sample").unwrap();
    let owner = Owner {
        win: 9059,
        profile: root.join("profile"),
    };
    let pick = remember(owner.clone(), tree.to_str().unwrap().into())
        .await
        .unwrap();
    let scan = Scan {
        selection_id: pick["selectionId"].as_str().unwrap().into(),
        target: Route::Tab(target()),
        previous_paths: vec![],
        include_dirs: vec![],
    };
    let id = uuid();
    let source = begin(&owner, &scan, &id).unwrap();
    let plan = inspect(&source, &scan, &id, true).await.unwrap().unwrap();
    // Rendering the totals cannot reopen the source, even to create a temporary archive.
    fs::rename(&tree, root.join("moved")).unwrap();
    let answer = preview(&id, Some(&plan), plan.totals());
    assert_eq!(answer["totals"], json!({"entries":2,"bytes":6}));
    assert!(answer.get("path").is_none());
    let review = Preview {
        at: Instant::now(),
        selection: Some(plan),
        previous: Totals::default(),
        bound: Bound::Tab(
            Destination {
                chat_id: None,
                win: owner.win,
                target: target(),
                session: "chat".into(),
                cwd: "dummy".into(),
            },
            None,
        ),
    };
    publish(&owner, &id, review).unwrap();
    tokio::task::yield_now().await;
    let snapshot = {
        let mut picks = PICKS.relock();
        let mut pick = picks.remove(&scan.selection_id).unwrap();
        let current = pick.current.as_mut().unwrap();
        let State::Preview(review) = &mut current.state else {
            panic!("preview advanced without owner confirmation");
        };
        review.selection.take().unwrap()
    };
    assert!(!owner.profile.exists());
    assert!(matches!(snapshot.pack().await, Err(Refusal::SourceChanged)));
}

#[test]
fn home_and_ordinary_tabs_keep_their_actual_chat_identity() {
    let home = Target {
        tab_id: "window-tab".into(),
        device: Some("studio".into()),
        bot_id: Some("ada".into()),
    };
    let plain = Target {
        bot_id: None,
        ..home.clone()
    };
    let state = json!({"remote":[{"device":"studio","bots":[{"id":"ada","home":"session","folder":"/work"}]}]});
    let mut row =
        json!({"tabId":"window-tab","device":"studio","sessionPath":"session","cwd":"/work"});
    let dest = Destination::from_rows(42, &home, &json!([row])).unwrap();
    assert!(dest.registered(&state));
    assert_eq!(dest.chat_id, None);
    assert!(
        !Destination::from_rows(42, &plain, &json!([row]))
            .unwrap()
            .registered(&state)
    );
    row["botChatId"] = json!("ada");
    let chat = Destination::from_rows(42, &home, &json!([row])).unwrap();
    assert_eq!(chat.chat_id.as_deref(), Some("ada"));
    assert!(Destination::from_rows(42, &plain, &json!([row])).is_none());
    row["botChatId"] = Value::Null;
    row["sessionPath"] = json!("ordinary");
    let ordinary = Destination::from_rows(42, &plain, &json!([row])).unwrap();
    assert_eq!(ordinary.chat_id, None);
    assert!(ordinary.registered(&state));
    assert!(
        !Destination::from_rows(42, &home, &json!([row]))
            .unwrap()
            .registered(&state)
    );
}
