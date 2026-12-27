use super::*;
use crate::ipc::{self, Caller};
use crate::server::Events;
use momo_base::fs::picture::{PIXEL_PNG, pixel_png};
use tempfile::tempdir;

// Even a file_preview of an upload can ask the process-wide shell for a thumbnail.
// Start detached and remove any mock before unlocking, including on a failed assertion.
struct ShellGuard {
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

async fn isolated_shell() -> ShellGuard {
    let guard = ShellGuard {
        _lock: ipc::TEST_LOCK.lock().await,
    };
    ipc::test_shell(None);
    guard
}

impl Drop for ShellGuard {
    fn drop(&mut self) {
        // The port registry holds its own reference, even after the shell is detached.
        if let Some(port) = ipc::windows::SHELL.send_replace(None) {
            port.close();
        }
    }
}

fn ctx(profile: &std::path::Path) -> IpcContext {
    IpcContext {
        user_data: Some(profile.to_owned()),
        caller: Caller {
            key: "w406".into(),
            window: Some(406),
            conn_id: None,
            device_id: None,
            native_window: None,
            schedule_reservation_id: None,
        },
    }
}

fn report_image(file: &Path) -> Value {
    use crate::agentctl::service::a2ui::check_a2ui_call;

    let messages = json!([{"version":"1.0","createSurface":{
        "surfaceId":"report","components":[{"id":"root","component":"Image","url":file}]
    }}]);
    let checked = check_a2ui_call(Some(&messages), &[]);
    assert!(checked.errors.is_empty(), "{:?}", checked.errors);
    messages
}

async fn check_report_reads(profile: &Path, messages: &Value, shown: bool) {
    let file = &messages[0]["createSurface"]["components"][0]["url"];
    let expected = format!("data:image/png;base64,{PIXEL_PNG}");
    let desktop = ctx(profile);
    let mut phone = desktop.clone();
    phone.caller.window = Some(-406);
    phone.caller.conn_id = Some("phone".into());
    phone.caller.device_id = Some("paired".into());
    phone.caller.native_window = Some(false);
    let mut request = json!({"tabId":"~scratch","path":file,"shown":shown,"userData":"ignored"});
    for page in [desktop.clone(), phone] {
        let direct = read_image(page, vec![request.clone()])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(direct["dataUrl"], expected, "{direct}");
    }
    let (events, _tx, _rx) = Events::capture();
    let peer = |params| {
        serve_peer(
            workspace::READ_IMAGE,
            Some(profile.join("notes").to_string_lossy().into_owned()),
            params,
            1,
            &desktop,
            events.clone(),
        )
    };
    let first = peer(request.clone()).await.unwrap();
    assert_eq!(first["dataUrl"], expected, "{first}");
    request["known"] = json!({"mtimeMs":first["mtimeMs"],"size":first["size"]});
    let cached = peer(request).await.unwrap();
    assert_eq!(cached["unchanged"], true);
    assert!(cached["dataUrl"].is_null());
}

#[tokio::test]
async fn desktop_phone_and_paired_host_read_the_same_report_image() {
    use crate::agentctl::journal::attachments::AttachmentStore;

    let profile = tempdir().unwrap();
    let store = profile.path().join("agent-attachments");
    let hash = AttachmentStore::new(Some(store.clone()))
        .put_now(&pixel_png().into())
        .unwrap();
    let messages = report_image(&store.join(hash));
    check_report_reads(profile.path(), &messages, false).await;
}

#[tokio::test]
async fn desktop_phone_and_paired_host_read_a_saved_image_after_worktree_removal() {
    use crate::agentctl::service::a2ui::snapshot_images;

    let profile = tempdir().unwrap();
    let bot = tempdir().unwrap();
    let worktree = tempdir().unwrap();
    let shot = worktree.path().join("shot.png");
    let png = pixel_png();
    std::fs::write(&shot, &png).unwrap();
    let mut messages = report_image(&shot);
    let cwd = bot.path().to_str().unwrap();
    let links = snapshot_images(cwd, profile.path(), &mut messages).unwrap();
    let saved = serde_json::to_vec(&messages).unwrap();
    worktree.close().unwrap();

    let restored: Value = serde_json::from_slice(&saved).unwrap();
    let pointer = "/0/createSurface/components/0/url";
    let url = format!("momo-image:{}", crate::sha256_hex(&png));
    assert_eq!(links.get(pointer), Some(&url));
    assert_eq!(restored.pointer(pointer), Some(&json!(url)));
    for shown in [true, false] {
        check_report_reads(profile.path(), &restored, shown).await;
    }

    // A requester cannot select a different host profile, even with the exact reference.
    let other = tempdir().unwrap();
    let request = json!({"tabId":"~scratch","path":url,"userData":profile.path()});
    let refused = read_image(ctx(other.path()), vec![request])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(refused["dataUrl"].is_null());
}

#[tokio::test]
async fn a_missing_image_tab_never_reads_a_matching_path_on_the_relay() {
    let _guard = ipc::TEST_LOCK.lock().await;
    let profile = tempdir().unwrap();
    let file = profile.path().join("shot.png");
    std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
    let mut page = ctx(profile.path());
    page.caller.window = Some(-406);
    page.caller.conn_id = Some("phone".into());
    page.caller.device_id = Some("paired".into());
    page.caller.native_window = Some(false);
    let result = read_image(page.clone(), vec![json!({"tabId":"detached","path":file})])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result["code"], "unknown_tab", "{result}");
    assert!(result["dataUrl"].is_null());
    let direct = read_image(page, vec![json!({"tabId":"~scratch","path":file})])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(direct["dataUrl"], "data:image/png;base64,iVBORw0KGgo=");
}

#[tokio::test]
async fn a_detached_tab_never_streams_a_matching_path_on_the_relay() {
    let _guard = ipc::TEST_LOCK.lock().await;
    let profile = tempdir().unwrap();
    let file = profile.path().join("clip.webm");
    std::fs::write(&file, b"\x1aE\xdf\xa3webm").unwrap();
    let mut phone = ctx(profile.path());
    phone.caller.window = Some(-406);
    phone.caller.conn_id = Some("phone".into());
    phone.caller.device_id = Some("paired".into());
    phone.caller.native_window = Some(false);
    for page in [phone, ctx(profile.path())] {
        let refused = media_stream(page, vec![json!({"tabId":"detached","path":file})])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(refused["code"], "unknown_tab", "{refused}");
        assert!(refused.get("url").is_none() && refused.get("abs").is_none());
    }
}

/// A model's textures and buffers name themselves: only what is really in the model's folder is read, on this
/// computer and on a paired one.
#[tokio::test]
async fn a_models_side_file_is_read_only_from_the_models_own_folder() {
    let profile = tempdir().unwrap();
    let ctx = ctx(profile.path());
    let root = profile.path().join("notes");
    std::fs::create_dir_all(root.join("models/textures")).unwrap();
    std::fs::write(root.join("secret.bin"), b"secret").unwrap();
    std::fs::write(root.join("models/textures/wood.png"), b"wood").unwrap();
    std::fs::write(root.join("models/robot.gltf"), b"{}").unwrap();
    let mut cases = vec![
        ("models/textures/wood.png", None),
        ("secret.bin", Some("path_escapes_workspace")),
        (
            "models/textures/../../secret.bin",
            Some("path_escapes_workspace"),
        ),
    ];
    if crate::fs::disk::test_symlink(&root.join("secret.bin"), &root.join("models/link.bin")) {
        cases.push(("models/link.bin", Some("path_escapes_workspace")));
    }
    if crate::fs::disk::test_symlink(&root, &root.join("models/away")) {
        cases.push(("models/away/secret.bin", Some("path_escapes_workspace")));
    }
    if crate::fs::disk::test_symlink(
        &root.join("models/textures/wood.png"),
        &root.join("models/inner.png"),
    ) {
        cases.push(("models/inner.png", None));
    }
    let absolute = root.join("models/robot.gltf");
    for (path, code) in cases {
        for model in [json!("models/robot.gltf"), json!(absolute)] {
            let range = json!({"offset":0,"length":64,"model":model});
            let request = json!({"tabId":"~scratch","path":path,"modelRange":range});
            let (meta, data) = read_binary(ctx.clone(), vec![request], None).await.unwrap();
            let meta = meta.unwrap();
            assert_eq!(meta["code"].as_str(), code, "{path}: {meta}");
            assert_eq!(data.unwrap().is_empty(), code.is_some(), "{path}");

            let params = json!({"path":path,"offset":0,"length":64,"beside":model});
            let events = Events::capture().0;
            let cwd = Some(root.to_string_lossy().into_owned());
            let there = peer::serve("host.fs.readRange", cwd, params, 1, &ctx, events)
                .await
                .unwrap();
            assert_eq!(there["code"].as_str(), code, "{path}: {there}");
            assert_eq!(there["data"] == "", code.is_some(), "{path}");
        }
    }
    // The model itself may be a link, and a page names no folder outside a range read.
    let request = json!({"tabId":"~scratch","path":"secret.bin","beside":"models/robot.gltf",
        "modelRange":{"offset":0,"length":64}});
    let (meta, _) = read_binary(ctx, vec![request], None).await.unwrap();
    assert_eq!(meta.unwrap()["ok"], true);
}

#[tokio::test]
async fn image_conversion_rejects_an_incomplete_attachment_before_starting_a_worker() {
    let profile = tempdir().unwrap();
    for image in [
        Value::Null,
        json!({"data":"a"}),
        json!({"mimeType":"image/png"}),
    ] {
        let fault = image_to_model(ctx(profile.path()), vec![image])
            .await
            .unwrap_err();
        assert_eq!(fault.code, "invalid_path");
        assert!(fault.message.contains("No picture to convert"));
    }
}

#[tokio::test]
async fn local_fs_channels_need_no_main_port_and_use_the_resolved_workspace() {
    let _guard = isolated_shell().await;
    let profile = tempdir().unwrap();
    let ctx = ctx(profile.path());
    let request = |p: Value| {
        let mut p = p;
        p["tabId"] = "~scratch".into();
        vec![p]
    };
    let root = profile.path().join("notes");
    assert_eq!(
        list(ctx.clone(), request(json!({})))
            .await
            .unwrap()
            .unwrap()["entries"],
        json!([])
    );
    std::fs::write(root.join("a.txt"), "before").unwrap();
    let read_result = read(ctx.clone(), request(json!({"path":"a.txt"})))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read_result["content"], "before");
    let update = mutate(ctx.clone(),request(json!({"mutation":{"op":"write","path":"a.txt","content":"after","expectedVersion":read_result["version"],"expectedMtimeMs":0}}))).await.unwrap().unwrap();
    assert_eq!(update["ok"], true, "{update}");
    let stat_result = stat(ctx.clone(), request(json!({"path":"a.txt"})))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stat_result["size"], 5);
    assert!(stat_result.get("file").is_none());
    let (meta, bin) = read_binary(
        ctx.clone(),
        request(json!({"path":"a.txt","maxBytes":2})),
        None,
    )
    .await
    .unwrap();
    assert_eq!(meta.unwrap()["data"], json!({"$binRef":[0,2]}));
    assert_eq!(bin.unwrap(), b"af");
    let (meta, bin) = read_binary(ctx.clone(), request(json!({"path":"../outside"})), None)
        .await
        .unwrap();
    assert_eq!(meta.unwrap()["code"], "path_escapes_workspace");
    assert_eq!(bin.unwrap(), Vec::<u8>::new());
    let refused = format(
        ctx.clone(),
        request(json!({"request":{"action":"inspect","path":"../outside"}})),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(refused["code"], "path_refused");
    assert_eq!(
        open_path(ctx.clone(), vec![json!("~/a"), json!("~this-computer")])
            .await
            .unwrap()
            .unwrap()["code"],
        "no_workspace"
    );
    assert_eq!(
        reveal_path(ctx, vec![json!("../outside"), json!("~scratch")])
            .await
            .unwrap()
            .unwrap()["code"],
        "path_escapes_workspace"
    );
}

#[tokio::test]
async fn a_groups_files_are_read_and_never_changed_whatever_tab_shows() {
    let _guard = isolated_shell().await;
    let profile = tempdir().unwrap();
    let ctx = ctx(profile.path());
    let folder = profile.path().join("room-files/room/one");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), "kept").unwrap();
    std::fs::write(profile.path().join("rooms.json"), "[]").unwrap();
    let request = |path: &str| vec![json!({"tabId":"~rooms","path":path})];
    let shown = read(ctx.clone(), request("room/one/a.txt")).await;
    assert_eq!(shown.unwrap().unwrap()["content"], "kept");
    let whole = read(ctx.clone(), request("room")).await.unwrap().unwrap();
    assert_eq!(whole["ok"], false, "{whole}");
    let listed = list(ctx.clone(), request("room")).await.unwrap().unwrap();
    assert_eq!(
        (&listed["ok"], &listed["entries"]),
        (&json!(false), &json!([]))
    );
    for mutation in [
        json!({"op":"write","path":"room/one/a.txt","content":"x","overwrite":true}),
        json!({"op":"trash","path":"room/one/a.txt"}),
    ] {
        let args = vec![json!({"tabId":"~rooms","mutation":mutation})];
        let answer = mutate(ctx.clone(), args).await.unwrap().unwrap();
        assert_eq!(answer["code"], "no_workspace", "{answer}");
    }
    assert_eq!(std::fs::read(folder.join("a.txt")).unwrap(), b"kept");
}

/// `~bots:<device>:<bot>` goes to the bot's computer under the name that computer knows it by, for a page that may read
/// files at all. A page of a paired computer's connection that names a window of this one may not.
#[tokio::test]
async fn a_bots_files_are_asked_of_the_computer_the_bot_is_on() {
    let _guard = ipc::TEST_LOCK.lock().await;
    let profile = tempdir().unwrap();
    let desktop = ctx(profile.path());
    let mut phone = desktop.clone();
    phone.caller.window = Some(-406);
    phone.caller.conn_id = Some("phone".into());
    let mut request = json!({"tabId":"~bots:mini:ada","path":"C:\\Users\\me\\shot.png"});
    for page in [&desktop, &phone] {
        let located = locate(page, &mut request).await.unwrap().ok().unwrap();
        let Workspace::Remote { device, tab_id } = located else {
            panic!("read on this computer");
        };
        assert_eq!((device.as_str(), tab_id.as_str()), ("mini", "~bots::ada"));
        assert_eq!(served_bot(&tab_id), Some("ada"));
    }
    assert_eq!(request["path"], "C:\\Users\\me\\shot.png");
    let mut stranger = desktop.clone();
    stranger.caller.conn_id = Some("peer".into());
    // Nor is a bot this computer does not have looked for anywhere else.
    let unknown = json!({"tabId":"~bots::gone","path":"a.png"});
    for (page, mut request) in [(&stranger, request), (&desktop, unknown)] {
        let refused = locate(page, &mut request).await.unwrap().err().unwrap();
        assert_eq!(refused.code, "no_workspace");
    }
    for other in ["~bots:mini:ada", "~bots::", "~bots", "~rooms", "t1"] {
        assert_eq!(served_bot(other), None, "{other}");
    }
}

#[tokio::test]
async fn nothing_outside_the_groups_files_is_reached_through_them() {
    let _guard = isolated_shell().await;
    let profile = tempdir().unwrap();
    let ctx = ctx(profile.path());
    let folder = profile.path().join("room-files/room/one");
    std::fs::create_dir_all(&folder).unwrap();
    let pixel = pixel_png();
    let private = profile.path().join("private");
    std::fs::create_dir(&private).unwrap();
    for at in [&folder, &private] {
        std::fs::write(at.join("a.png"), &pixel).unwrap();
    }
    let text = |path: std::path::PathBuf| path.to_string_lossy().into_owned();
    let answers = async |path: &str| {
        let whole = json!({"tabId":"~rooms","path":path});
        let mut part = whole.clone();
        part["modelRange"] = json!({"offset":0,"length":8});
        let one = |request: &Value| vec![request.clone()];
        let read_bytes = async |request: &Value| {
            let (answer, bytes) = read_binary(ctx.clone(), one(request), None).await.unwrap();
            assert_eq!(
                answer.as_ref().unwrap()["ok"] == true,
                !bytes.unwrap().is_empty()
            );
            answer
        };
        [
            read(ctx.clone(), one(&whole)).await.unwrap(),
            stat(ctx.clone(), one(&whole)).await.unwrap(),
            read_image(ctx.clone(), one(&whole)).await.unwrap(),
            file_preview(ctx.clone(), one(&whole)).await.unwrap(),
            read_bytes(&whole).await,
            read_bytes(&part).await,
        ]
        .map(Option::unwrap)
    };
    for shown in answers("room/one/a.png").await {
        assert_eq!(shown["ok"], true, "{shown}");
    }
    let mut outside = vec![
        text(private.join("a.png")),
        // Also a file of the groups: a page names each as its post does.
        text(folder.join("a.png")),
        "../private/a.png".to_owned(),
        "room/../../private/a.png".to_owned(),
    ];
    for (link, target, inside) in [
        (
            "room/one/link.png",
            private.join("a.png"),
            "room/one/link.png",
        ),
        ("room/folder", private.clone(), "room/folder/a.png"),
    ] {
        let link = profile.path().join("room-files").join(link);
        if crate::fs::disk::test_symlink(&target, &link) {
            outside.push(inside.to_owned());
        }
    }
    for path in &outside {
        let mut refused = answers(path).await.to_vec();
        let named = json!({"tabId":"~rooms","path":path});
        refused.extend(
            media_stream(ctx.clone(), vec![named.clone()])
                .await
                .unwrap(),
        );
        refused.extend(save_copy(ctx.clone(), vec![named], None).await.unwrap().0);
        for act in [open_path, reveal_path] {
            let args = vec![json!(path), json!("~rooms")];
            refused.extend(act(ctx.clone(), args).await.unwrap());
        }
        assert_eq!(refused.len(), 10);
        for answer in refused {
            assert_eq!(answer["ok"], false, "{path}: {answer}");
            assert_eq!(answer["code"], "path_escapes_workspace", "{path}: {answer}");
        }
    }
    // The groups' folder itself may lead elsewhere.
    let root = profile.path().join("room-files");
    std::fs::rename(&root, profile.path().join("moved")).unwrap();
    if crate::fs::disk::test_symlink(&private, &root) {
        for answer in answers("a.png").await {
            assert_eq!(answer["code"], "path_escapes_workspace", "{answer}");
        }
    }
}

#[tokio::test]
async fn a_file_not_posted_yet_is_read_only_by_the_device_that_attached_it() {
    use crate::web::uploads::{self, LOCAL_DEVICE, Limits};
    let _guard = isolated_shell().await;
    let profile = tempdir().unwrap();
    let desktop = ctx(profile.path());
    let mut phone = desktop.clone();
    phone.caller.window = Some(-406);
    phone.caller.conn_id = Some("conn".into());
    phone.caller.device_id = Some("phone".into());
    phone.caller.native_window = Some(false);
    let mut nameless = phone.clone();
    nameless.caller.device_id = None;
    let store = uploads::open(profile.path());
    let now = crate::clock::now_ms() as i64;
    let mut kept = Vec::new();
    for device in [LOCAL_DEVICE, "phone"] {
        let put = store.store(now, Limits::default(), device, "a.txt", b"kept".to_vec());
        kept.push(put.await.map_err(|refused| refused.message).unwrap().path);
    }
    let ask = |path: &str| vec![json!({"tabId":"~rooms","path":path})];
    let answers = async |ctx: &IpcContext, path: &str| {
        [
            read(ctx.clone(), ask(path)).await.unwrap(),
            stat(ctx.clone(), ask(path)).await.unwrap(),
            file_preview(ctx.clone(), ask(path)).await.unwrap(),
            read_binary(ctx.clone(), ask(path), None).await.unwrap().0,
        ]
        .map(Option::unwrap)
    };
    for (own, other, ctx) in [(0, 1, &desktop), (1, 0, &phone)] {
        for shown in answers(ctx, &kept[own]).await {
            assert_eq!(shown["ok"], true, "{shown}");
        }
        for refused in answers(ctx, &kept[other]).await {
            assert_eq!(refused["code"], "path_escapes_workspace", "{refused}");
        }
    }
    let listed = list(desktop.clone(), ask(&kept[0])).await.unwrap().unwrap();
    assert_eq!(listed["ok"], false, "{listed}");
    // Nothing else, wherever it lies and however it is spelled.
    let mine = std::path::Path::new(&kept[0]);
    let (folder, name) = (mine.parent().unwrap(), "a.txt");
    let private = profile.path().join("private");
    std::fs::create_dir(&private).unwrap();
    std::fs::write(private.join(name), "private").unwrap();
    let id = folder.file_name().unwrap();
    let mut others = vec![
        private.join(name),
        folder.to_owned(),
        folder.join("..").join(id).join(name),
    ];
    let link = folder.join("link.txt");
    if crate::fs::disk::test_symlink(&private.join(name), &link) {
        others.push(link);
    }
    for other in others {
        for refused in answers(&desktop, &other.to_string_lossy()).await {
            assert_eq!(refused["code"], "path_escapes_workspace", "{refused}");
        }
    }
    // A connection that names no device has no uploads.
    for path in &kept {
        for refused in answers(&nameless, path).await {
            assert_eq!(refused["code"], "path_escapes_workspace", "{refused}");
        }
    }
    // The device's folder itself may lead elsewhere.
    let device = folder.parent().unwrap();
    let moved = profile.path().join("moved");
    std::fs::rename(device, &moved).unwrap();
    if crate::fs::disk::test_symlink(&moved, device) {
        for refused in answers(&desktop, &kept[0]).await {
            assert_eq!(refused["code"], "path_escapes_workspace", "{refused}");
        }
    }
}

#[tokio::test]
async fn open_uses_the_shell_and_reveals_launchers_and_unassociated_files() {
    let _guard = isolated_shell().await;
    let dir = tempdir().unwrap();
    let ctx = ctx(dir.path());
    let (events, _tx, mut frames) = Events::capture();
    let port = ipc::test_shell(Some(&events)).unwrap();
    for (name, methods) in [
        ("code.exe", vec!["shell.revealPath"]),
        ("data.txt", vec!["shell.openPath", "shell.revealPath"]),
    ] {
        let file = dir.path().join(name);
        std::fs::write(&file, "content").unwrap();
        let action = tokio::spawn(open_path(
            ctx.clone(),
            vec![json!(file), json!("~this-computer")],
        ));
        for method in methods {
            let ask = next_ask(&mut frames).await;
            assert_eq!(ask["method"], method);
            assert_eq!(ask["args"]["path"], json!(file));
            crate::ports::apply_answer(
                &port,
                ask["ask"].as_u64().unwrap(),
                Ok(r#"{"error":"no association"}"#),
            );
        }
        assert_eq!(action.await.unwrap().unwrap(), Some(json!({"ok":true})));
    }
}

#[test]
fn a_landed_write_names_what_it_took_away_as_main_did() {
    let ok = json!({"ok": true});
    let gone = |mutation: Value, result: &Value| change_gone(&mutation, result);
    assert_eq!(gone(json!({"op":"write","path":"a"}), &ok), None);
    assert_eq!(
        gone(json!({"op":"rename","path":"a"}), &ok),
        Some(json!(["a"]))
    );
    assert_eq!(
        gone(json!({"op":"trash","path":"b"}), &ok),
        Some(json!(["b"]))
    );
    assert_eq!(
        gone(json!({"op":"createFolder","path":"c"}), &ok),
        Some(json!([]))
    );
    assert_eq!(
        gone(json!({"op":"rename","path":"a"}), &json!({"ok": false})),
        None
    );
    assert_eq!(
        gone(
            json!({"op":"move"}),
            &json!({"ok": true, "uncertain": true})
        ),
        None
    );
    let moved = json!({"ok": true, "moves": [
        {"path": "x", "to": "y"},
        {"path": "same", "to": "same"},
        {"path": "refused"}
    ]});
    assert_eq!(gone(json!({"op":"move"}), &moved), Some(json!(["x"])));
    assert_eq!(gone(json!({"op":"moveResult"}), &moved), Some(json!(["x"])));
}

#[test]
fn literal_grep_matches_the_host_and_counts_utf16_units() {
    let mut request = json!({"query":"a.b[2]","wholeWord":true,"matchCase":false,"regex":false,"glob":"\u{feff}*.ts\u{2029}"});
    assert_eq!(
        search_params(&request),
        Some(json!({"pattern":r"\b(?:a\.b\[2\])\b","matchCase":false,"glob":"*.ts"}))
    );
    request["regex"] = true.into();
    assert_eq!(
        search_params(&request).unwrap()["pattern"],
        r"\b(?:a.b[2])\b"
    );
    request["regex"] = 1.into();
    assert!(search_params(&request).is_none());
    request["regex"] = true.into();
    request["query"] = "😀".repeat(501).into();
    assert!(search_params(&request).is_none());
    request["query"] = "😀".repeat(500).into();
    request["glob"] = " ".into();
    assert!(search_params(&request).unwrap().get("glob").is_none());
    request["matchCase"] = json!(1);
    assert!(search_params(&request).is_none());
}

#[test]
fn upload_reads_exactly_the_referenced_slice() {
    assert_eq!(
        attachment(&json!({"$binRef":[1,2]}), vec![9, 1, 2, 8]),
        Some(vec![1, 2])
    );
    for reference in [
        json!([-1, 1]),
        json!([0, 2]),
        json!([u64::MAX, 2]),
        json!([0, 1, 2]),
    ] {
        assert_eq!(attachment(&json!({"$binRef":reference}), vec![9]), None);
    }
}

#[tokio::test]
async fn native_file_actions_use_the_checked_source_and_the_callers_window() {
    let _guard = isolated_shell().await;
    let dir = tempdir().unwrap();
    let ctx = ctx(dir.path());
    let root = dir.path().join("notes");
    std::fs::create_dir(&root).unwrap();
    let file = root.join("note.txt");
    std::fs::write(&file, b"note").unwrap();
    let (events, _tx, mut frames) = Events::capture();
    let port = ipc::test_shell(Some(&events)).unwrap();

    let save = |caller| {
        save_copy(
            caller,
            vec![json!({"tabId":"~scratch","path":"note.txt","wc":9})],
            None,
        )
    };
    let mut agent = ctx.clone();
    agent.caller.native_window = Some(false);
    assert_eq!(save(agent).await.unwrap().0.unwrap()["ok"], false);
    assert!(frames.try_recv().is_err());
    let copy = tokio::spawn(save(ctx.clone()));
    let ask = next_ask(&mut frames).await;
    assert_eq!(ask["method"], "fs.saveDestination");
    assert_eq!(ask["args"], json!({"wc":406,"defaultPath":"note.txt"}));
    crate::ports::apply_answer(&port, ask["ask"].as_u64().unwrap(), Ok("null"));
    assert_eq!(
        copy.await.unwrap().unwrap(),
        (Some(json!({"ok":false,"cancelled":true})), None)
    );

    let trash = tokio::spawn(mutate(
        ctx,
        vec![json!({"tabId":"~scratch","mutation":{"op":"trash","path":"note.txt"}})],
    ));
    let ask = next_ask(&mut frames).await;
    assert_eq!(ask["method"], "shell.trashItem");
    assert_eq!(
        ask["args"],
        json!({"path":files::disk::spelled(&file.canonicalize().unwrap())})
    );
    crate::ports::apply_answer(
        &port,
        ask["ask"].as_u64().unwrap(),
        Err(("refused", Some("failed"))),
    );
    assert_eq!(
        trash.await.unwrap().unwrap(),
        Some(json!({"ok":false,"error":"refused"}))
    );
    assert_eq!(std::fs::read(file).unwrap(), b"note");
}

#[test]
fn copy_names_accept_either_host_separator() {
    for source in [
        "/home/me/out/report.pdf",
        r"C:\Users\me\report.pdf",
        "report.pdf",
    ] {
        assert_eq!(copy_name(source), "report.pdf");
    }
    assert_eq!(copy_name("/home/me/folder/"), "folder");
    assert_eq!(copy_name("/"), "file");
}

/// The next ask the core sent on the shell's port.
async fn next_ask(frames: &mut tokio::sync::mpsc::UnboundedReceiver<crate::wire::Frame>) -> Value {
    let frame = frames.recv().await.unwrap();
    serde_json::from_slice::<Value>(frame.parts().0).unwrap()["data"].take()
}

#[tokio::test]
async fn a_file_without_a_picture_gets_the_computers_thumbnail_and_one_it_cannot_draw_waits() {
    let _guard = isolated_shell().await;
    let dir = tempdir().unwrap();
    let ctx = ctx(dir.path());
    let root = dir.path().join("notes");
    std::fs::create_dir(&root).unwrap();
    let deck = root.join("deck.ppt");
    std::fs::write(&deck, b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1legacy").unwrap();
    let blob = root.join("blob.unknownbin");
    std::fs::write(&blob, b"\x00\x01\x02").unwrap();
    let card =
        |path: &str| file_preview(ctx.clone(), vec![json!({"tabId":"~scratch","path":path})]);

    // No shell attached (a core without one): the card goes without a picture, and nothing is remembered.
    let plain = card("deck.ppt").await.unwrap().unwrap();
    assert_eq!(plain["ok"], true, "{plain}");
    assert!(plain["thumbnailDataUrl"].is_null());

    let (events, _tx, mut frames) = Events::capture();
    let port = ipc::test_shell(Some(&events)).unwrap();
    let drawn = tokio::spawn(card("deck.ppt"));
    let ask = next_ask(&mut frames).await;
    assert_eq!(ask["method"], "fs.osThumbnail");
    assert_eq!(
        ask["args"],
        json!({"path":files::disk::spelled(&deck.canonicalize().unwrap()),"width":480,"height":300})
    );
    crate::ports::apply_answer(
        &port,
        ask["ask"].as_u64().unwrap(),
        Ok(&json!({"png":PIXEL_PNG}).to_string()),
    );
    let drawn = drawn.await.unwrap().unwrap().unwrap();
    assert_eq!(drawn["ok"], true, "{drawn}");
    assert!(
        drawn["thumbnailDataUrl"]
            .as_str()
            .is_some_and(|url| url.starts_with("data:image/jpeg;base64,")),
        "{drawn}"
    );

    // A file the shell has no thumbnail for is asked for once, then left alone while it stays the same.
    let missed = tokio::spawn(card("blob.unknownbin"));
    let ask = next_ask(&mut frames).await;
    crate::ports::apply_answer(&port, ask["ask"].as_u64().unwrap(), Ok("null"));
    assert!(missed.await.unwrap().unwrap().unwrap()["thumbnailDataUrl"].is_null());
    let again = card("blob.unknownbin").await.unwrap().unwrap();
    assert_eq!(again["ok"], true, "{again}");
    assert!(again["thumbnailDataUrl"].is_null());
    assert!(
        frames.try_recv().is_err(),
        "asked again for an unchanged miss"
    );

    // Changed, it is asked for again; a refusal of the shell's own (no turn free) is not remembered.
    std::fs::write(&blob, b"\x00\x01\x02\x03").unwrap();
    for answer in [Err(("no turn free", Some("busy"))), Ok("{}")] {
        let changed = tokio::spawn(card("blob.unknownbin"));
        let ask = next_ask(&mut frames).await;
        assert_eq!(ask["method"], "fs.osThumbnail");
        crate::ports::apply_answer(&port, ask["ask"].as_u64().unwrap(), answer);
        assert!(changed.await.unwrap().unwrap().unwrap()["thumbnailDataUrl"].is_null());
    }
    assert!(card("blob.unknownbin").await.unwrap().unwrap()["thumbnailDataUrl"].is_null());
    assert!(
        frames.try_recv().is_err(),
        "an answer without a picture is a miss"
    );
}

#[tokio::test]
async fn model_ranges_keep_workspace_checks_and_leave_whole_binary_limits_alone() {
    use std::io::{Seek, Write};
    let _guard = ipc::TEST_LOCK.lock().await;
    let profile = tempdir().unwrap();
    let ctx = ctx(profile.path());
    let root = profile.path().join("notes");
    std::fs::create_dir(&root).unwrap();
    let path = root.join("large.glb");
    let mut file = std::fs::File::create(&path).unwrap();
    let offset = workspace::BINARY_MAX + 1;
    file.seek(std::io::SeekFrom::Start(offset)).unwrap();
    file.write_all(b"last").unwrap();
    let get = |path: &str, range: Value| {
        let mut request = json!({"tabId":"~scratch","path":path});
        if !range.is_null() {
            request["modelRange"] = range;
        }
        read_binary(ctx.clone(), vec![request], None)
    };
    let (meta, data) = get("large.glb", Value::Null).await.unwrap();
    assert_eq!(meta.unwrap()["code"], "file_too_large");
    assert!(data.unwrap().is_empty());
    let range = json!({"offset":offset,"length":4});
    let (meta, data) = get("large.glb", range.clone()).await.unwrap();
    assert_eq!(data.unwrap(), b"last");
    assert_eq!(meta.unwrap()["size"], offset + 4);
    let mut phone = ctx.clone();
    phone.caller.window = Some(-406);
    assert!(
        read_binary(
            phone.clone(),
            vec![json!({"tabId":"~scratch", "path":"large.glb", "modelRange":range})],
            None
        )
        .await
        .is_err()
    );
    let (meta, data) = read_binary(
        phone,
        vec![json!({"tabId":"detached","path":path,"modelRange":{"offset":0,"length":1}})],
        None,
    )
    .await
    .unwrap();
    assert_eq!(meta.unwrap()["code"], "unknown_tab");
    assert!(data.unwrap().is_empty());
    let (meta, data) = get("../large.glb", range).await.unwrap();
    assert_eq!(meta.unwrap()["code"], "path_escapes_workspace");
    assert!(data.unwrap().is_empty());
    for bad in [
        json!({"offset":-1,"length":1}),
        json!({"offset":0,"length":9000000}),
        json!({}),
    ] {
        assert!(get("large.glb", bad).await.is_err());
    }
}
