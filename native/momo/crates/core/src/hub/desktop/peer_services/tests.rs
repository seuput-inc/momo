use super::*;
use crate::remote::devices::routes::Loopback;

pub(in crate::hub::desktop) async fn check(wire: &mut Loopback, root: &Path) {
    let result = wire.request("host.future.request", json!({})).await;
    assert_eq!(result["error"]["code"], "unsupported", "{result}");

    let file = root.join("note.txt");
    std::fs::write(&file, "hello").unwrap();
    let p = json!({"rtab":"r1","cwd":"/ignored","path":"note.txt","length":3,"offset":1});
    for (method, key, want) in [
        ("fs.read", "content", json!("hello")),
        ("fs.stat", "size", json!(5)),
        ("host.fs.readBinary", "data", json!("aGVsbG8=")),
        ("host.fs.readRange", "data", json!("ZWxs")),
    ] {
        let answer = wire.request(method, p.clone()).await;
        assert_eq!(answer["result"][key], want, "{method}: {answer}");
    }
    // An attachment card is read on the host, inside the attached tab's folder, and asked for again by its validator.
    let preview = json!({"rtab":"r1","cwd":"/ignored","path":"note.txt"});
    let card = wire.request("host.fs.filePreview", preview.clone()).await;
    assert_eq!(card["result"]["ok"], true, "{card}");
    assert_eq!(card["result"]["size"], 5);
    assert_eq!(card["result"]["mime"], "application/octet-stream");
    assert!(card["result"]["thumbnailDataUrl"].is_null());
    let mut known = preview.clone();
    known["known"] = json!({"size":5,"mtimeMs":card["result"]["mtimeMs"]});
    let again = wire.request("host.fs.filePreview", known).await;
    assert_eq!(again["result"]["unchanged"], true, "{again}");
    for (path, code) in [
        ("../outside.pptx", "path_escapes_workspace"),
        ("//server/share/a.pptx", "invalid_path"),
    ] {
        let mut refused = preview.clone();
        refused["path"] = json!(path);
        let answer = wire.request("host.fs.filePreview", refused).await;
        assert_eq!(answer["result"]["code"], code, "{answer}");
    }
    // The project's formatter runs on the host, on a file of the attached tab's folder.
    let format =
        json!({"rtab":"r1","cwd":"/ignored","request":{"action":"inspect","path":"note.txt"}});
    let inspected = wire.request("host.fs.format", format.clone()).await;
    assert_eq!(inspected["result"]["ok"], true, "{inspected}");
    assert_eq!(inspected["result"]["configured"], false);
    let mut elsewhere = format;
    elsewhere["rtab"] = json!("wrong-tab");
    assert_eq!(
        wire.request("host.fs.format", elsewhere).await["error"]["code"],
        "unknown_tab"
    );
    let mut other = preview;
    other["rtab"] = json!("wrong-tab");
    assert_eq!(
        wire.request("host.fs.filePreview", other).await["error"]["code"],
        "unknown_tab"
    );
    let list = wire.request("fs.list", json!({"rtab":"r1"})).await;
    assert_eq!(list["result"]["ok"], true, "{list}");
    let search = wire
        .request("fs.search", json!({"rtab":"r1","request":{}}))
        .await;
    assert_eq!(search["result"]["code"], "invalid_path", "{search}");
    let write = json!({"rtab":"r1","cwd":"/ignored","mutation":{"op":"createFile","parent":"","name":"new-note.txt"}});
    let answer = wire.request("fs.mutate", write.clone()).await;
    assert_eq!(answer["result"]["ok"], true, "{answer}");
    assert!(root.join("new-note.txt").is_file());
    let mut bad = write;
    bad["rtab"] = json!("wrong-tab");
    assert_eq!(
        wire.request("fs.mutate", bad).await["error"]["code"],
        "unknown_tab"
    );
    let mut range = p.clone();
    range["length"] = json!(8 * 1024 * 1024 + 1);
    assert_eq!(
        wire.request("host.fs.readRange", range).await["error"]["code"],
        "invalid_params"
    );
    let mut upload = json!({"rtab":"r1","name":"note.txt","dataBase64":"YQ==","upload":"12345678","index":0,"last":false});
    let single = wire.request("host.files.upload", upload.clone()).await;
    assert_eq!(
        std::fs::read(single["result"]["path"].as_str().expect("single upload")).unwrap(),
        b"a"
    );
    let first = wire.request("host.files.uploadPart", upload.clone()).await;
    assert_eq!(first["result"]["received"], 1, "{first}");
    upload["index"] = 1.into();
    upload["last"] = true.into();
    upload["dataBase64"] = json!("Yg==");
    let last = wire.request("host.files.uploadPart", upload).await;
    assert_eq!(
        std::fs::read(last["result"]["path"].as_str().expect("multipart upload")).unwrap(),
        b"ab"
    );
    a_groups_files(wire, root).await;
    for (method, want) in [
        ("host.modelSetup.status", json!({"running":false})),
        ("host.modelSetup.abort", json!(false)),
        ("host.bench.abort", json!(false)),
    ] {
        let answer = wire.request(method, json!({"caller":"window:5"})).await;
        assert_eq!(answer["result"], want, "{answer}");
    }
    for method in [
        "host.bench.run",
        "host.modelSetup.run",
        "host.git.facts",
        "host.git.evidence",
        "host.git.landing",
        "host.git.create",
        "host.git.merge",
        "host.git.retire",
        "host.git.discard",
        "host.item.artifact",
        "host.artifacts.read",
    ] {
        let answer = wire.request(method, json!({})).await;
        assert_eq!(answer["ok"], false, "{method}: {answer}");
        assert_ne!(answer["error"]["code"], "unsupported", "{method}");
        assert_ne!(
            answer["error"]["message"], "Unknown peer operation",
            "{method}"
        );
    }
}

/// Another computer's session gets a worktree of a project here, lands it and gives it back.
pub(in crate::hub::desktop) async fn worktrees(
    wire: &mut Loopback,
    home: &Path,
    control: &crate::agentctl::service::AgentControl,
) {
    use crate::agentctl::journal::items::{ItemLink, ItemRecord};
    use crate::git::sh;
    let repo = home.join("project");
    std::fs::create_dir_all(&repo).unwrap();
    sh(&repo, &["init", "-q", "-b", "main"]);
    // The merge is the app's own git, which has no identity on a runner.
    sh(&repo, &["config", "user.name", "Momo Test"]);
    sh(&repo, &["config", "user.email", "test@example.com"]);
    sh(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let input = json!({"baseCwd":repo,"name":"far","branchPrefix":"momo/agent/","baseRef":null});
    let made = wire.request("host.git.create", input.clone()).await;
    assert_eq!(made["ok"], true, "{made}");
    let tree = made["result"].clone();
    assert_eq!(tree["branch"], "momo/agent/far");
    let folder = Path::new(tree["path"].as_str().unwrap()).to_owned();
    std::fs::write(folder.join("work.txt"), "done").unwrap();
    sh(&folder, &["add", "work.txt"]);
    sh(&folder, &["commit", "-qm", "work"]);

    // A retirement names the session that worked there: on Windows only its exit tells that the folder is free.
    let far = saved_worker(home, "far", &folder);
    let session = far.as_str();
    // Unlanded work stays, whoever asks.
    let kept = wire
        .request(
            "host.git.retire",
            json!({"worktree":tree,"session":session}),
        )
        .await;
    assert_eq!(kept["ok"], true, "{kept}");
    assert!(kept["result"].is_null() && folder.exists(), "{kept}");

    let merged = wire
        .request(
            "host.git.merge",
            json!({"worktree":tree,"label":"Far work"}),
        )
        .await;
    assert_eq!(merged["result"]["merged"], true, "{merged}");
    assert!(repo.join("work.txt").is_file());
    // The execution host keeps the receipt after the owner closes the tab.
    let tab = confirmed_worker(wire, 'a', &tree, session).await;
    let held = wire
        .request(
            "host.git.retire",
            json!({"worktree":tree,"session":session}),
        )
        .await;
    assert_eq!(held["ok"], true, "{held}");
    assert!(held["result"].is_null() && folder.exists(), "{held}");
    let users = control.build_users().unwrap();
    assert!(users.uses_session(&tab) && users.uses_session(session));
    assert!(users.uses_branch("momo/agent/far"));
    crate::sessions::deleted::add_of(session, None, None);
    let users = control.build_users().unwrap();
    assert!(!users.uses_session(session) && !users.uses_branch("momo/agent/far"));
    wire.item_policy("other", false);
    let denied = wire
        .request(
            "host.git.retire",
            json!({"worktree":tree,"session":session,"finishedItemTab":tab}),
        )
        .await;
    assert_eq!(denied["error"]["code"], "remote_blocked", "{denied}");
    assert!(folder.exists());
    wire.item_policy("owner", false);
    // A successful merge on the requesting computer does not release an
    // open item on the host that owns the checkout.
    control
        .items()
        .add(ItemRecord {
            id: "local".into(),
            bot: "host".into(),
            session: "home".into(),
            status: "waiting".into(),
            links: vec![ItemLink {
                kind: "file".into(),
                target: folder.join("work.txt").to_string_lossy().into_owned(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    let held = wire
        .request(
            "host.git.retire",
            json!({"worktree":tree,"session":session}),
        )
        .await;
    assert_eq!(held["ok"], true, "{held}");
    assert!(held["result"].is_null() && folder.exists(), "{held}");
    control
        .items()
        .change("local", |item| item.status = "done".into())
        .unwrap();
    // A tombstone releases the item receipt but cannot prove an unattended transcript.
    let kept = wire
        .request(
            "host.git.retire",
            json!({"worktree":tree,"session":session,"finishedItemTab":tab}),
        )
        .await;
    assert!(
        kept["ok"] == true && kept["result"].is_null() && folder.exists(),
        "{kept}"
    );
    crate::sessions::deleted::clear(session);
    assert!(!control.stored_worker_input(session).await.protected());
    let gone = wire
        .request(
            "host.git.retire",
            json!({"worktree":tree,"session":session,"finishedItemTab":tab}),
        )
        .await;
    assert_eq!(gone["result"]["removal"], "removed", "{gone}");
    assert!(!folder.exists());
    assert!(sh(&repo, &["branch", "--list", "momo/agent/far"]).is_empty());

    // Auto-close retires a completed item's checkout before deleting its session.
    let mut finished = input.clone();
    finished["name"] = json!("finished");
    let made = wire.request("host.git.create", finished).await;
    let tree = made["result"].clone();
    let folder = Path::new(tree["path"].as_str().unwrap());
    let finished = saved_worker(home, "finished", folder);
    let session = finished.as_str();
    let tab = confirmed_worker(wire, 'b', &tree, session).await;
    let retire = json!({"worktree":tree,"session":session,"finishedItemTab":tab});
    let mut other = retire.clone();
    other["session"] = json!("/test/other.jsonl");
    let refused = wire.request("host.git.retire", other).await;
    assert_eq!(refused["ok"], false, "{refused}");
    wire.item_policy("other", false);
    let refused = wire.request("host.git.retire", retire.clone()).await;
    assert_eq!(refused["error"]["code"], "remote_blocked", "{refused}");
    wire.item_policy("owner", false);
    assert!(control.build_users().unwrap().uses_session(session));
    // Release never overrides local data. A later retry still sees the owner's decision.
    let private = folder.join(".env");
    std::fs::write(&private, "local").unwrap();
    let kept = wire.request("host.git.retire", retire).await;
    assert_eq!(kept["ok"], true, "{kept}");
    assert!(kept["result"].is_null() && private.exists(), "{kept}");
    assert!(!control.build_users().unwrap().uses_session(session));
    std::fs::remove_file(private).unwrap();
    std::fs::write(folder.join("late.txt"), "late work").unwrap();
    sh(folder, &["add", "late.txt"]);
    sh(folder, &["commit", "-qm", "late commit"]);
    let kept = wire
        .request(
            "host.git.retire",
            json!({"worktree":tree,"session":session}),
        )
        .await;
    assert_eq!(kept["ok"], true, "{kept}");
    assert!(kept["result"].is_null() && folder.exists(), "{kept}");
    let merged = wire
        .request("host.git.merge", json!({"worktree":tree}))
        .await;
    assert_eq!(merged["result"]["merged"], true, "{merged}");
    assert!(repo.join("late.txt").is_file());
    let gone = wire
        .request(
            "host.git.retire",
            json!({"worktree":tree,"session":session}),
        )
        .await;
    assert_eq!(gone["result"]["removal"], "removed", "{gone}");
    assert!(!folder.exists());
    assert!(sh(&repo, &["branch", "--list", "momo/agent/finished"]).is_empty());

    // A session that never opened gives its untouched worktree back.
    let mut unused = input;
    unused["name"] = json!("unused");
    let made = wire.request("host.git.create", unused).await;
    let tree = made["result"].clone();
    let dropped = wire
        .request("host.git.discard", json!({"worktree":tree}))
        .await;
    assert_eq!(dropped["result"], "removed", "{dropped}");

    // The caller names the folder: a checkout the person made is never its to remove, also one named or placed as
    // Momo's own are.
    for (branch, folder) in [
        ("own", "own-checkout"),
        ("own-gui", "gui-own-1234567"),
        ("own-far", "elsewhere/momo/workspaces/project/far"),
    ] {
        let own = home.join(folder);
        sh(
            &repo,
            &["worktree", "add", "-qb", branch, own.to_str().unwrap()],
        );
        let own_tree = json!({"path":own,"branch":branch,"baseCwd":repo});
        for method in ["host.git.retire", "host.git.discard"] {
            let refused = wire.request(method, json!({"worktree":own_tree})).await;
            assert_eq!(
                refused["error"]["code"], "invalid_params",
                "{folder}: {refused}"
            );
            assert!(own.join(".git").exists(), "{method} took {folder}");
        }
    }
}

fn saved_worker(home: &Path, id: &str, folder: &Path) -> String {
    use crate::agent::{
        BackendId, ConversationMessage, DirectApiProvider, JournalEntry, JournalHeader,
        JournalStore,
    };
    let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
    let journals = JournalStore::new(home.join("profile/agent-journals"));
    let mut header = JournalHeader::new(id, backend);
    header.cwd = Some(folder.to_owned());
    journals.create_new(&header).unwrap();
    journals
        .append_entry(
            id,
            &JournalEntry::Message {
                seq: 1,
                timestamp_ms: 1,
                message: ConversationMessage::assistant("Result: ok"),
            },
        )
        .unwrap();
    crate::sessions::journal_ref(backend, id)
}

async fn confirmed_worker(wire: &Loopback, key: char, tree: &Value, session: &str) -> String {
    let key = key.to_string().repeat(32);
    let tab = format!("item-{key}");
    for step in [
        json!({"op":"accept","effect":{"item":tab,"generation":1,"effectKey":key},"backend":crate::agent::BackendId::Omp}),
        json!({"op":"worktree","fingerprint":"request"}),
        json!({"op":"treeCreated","fingerprint":"request","tree":tree}),
        json!({"op":"open"}),
        json!({"op":"bind","session":session}),
        json!({"op":"first","session":session,"fingerprint":"f".repeat(64)}),
        json!({"op":"confirm","fingerprint":"f".repeat(64)}),
    ] {
        super::super::managed::item_receipt(&wire.peer, wire.link, &tab, step)
            .await
            .unwrap();
    }
    tab
}

/// The files of the groups kept here (`~rooms`), which need no tab: a paired computer reads one by the name its post
/// gives and sends its own, and reaches nothing else through that name.
async fn a_groups_files(wire: &mut Loopback, profile: &Path) {
    use crate::web::uploads::{self, Limits};
    let folder = profile.join("room-files/room/one");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), "kept").unwrap();
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let ask = |path: &str| json!({"rtab":"~rooms","path":path,"length":4,"offset":0});
    let kept = [
        ("fs.read", "content", json!("kept")),
        ("fs.stat", "size", json!(4)),
        ("host.fs.readBinary", "data", json!("a2VwdA==")),
        ("host.fs.readRange", "data", json!("a2VwdA==")),
        ("host.fs.filePreview", "size", json!(4)),
    ];
    let sent = json!({"rtab":"~rooms","name":"b.txt","dataBase64":"a2VwdA=="});
    let sent = wire.request("host.files.upload", sent).await;
    let own = sent["result"]["path"]
        .as_str()
        .expect("an upload")
        .to_owned();
    for path in ["room/one/a.txt", &own] {
        for (method, key, want) in &kept {
            let answer = wire.request(method, ask(path)).await;
            assert_eq!(answer["result"][key], *want, "{method} {path}: {answer}");
        }
    }
    let store = uploads::open(profile);
    let other = store.store(
        crate::clock::now_ms() as i64,
        Limits::default(),
        "another",
        "c.txt",
        b"kept".to_vec(),
    );
    let other = other.await.map_err(|refused| refused.message).unwrap().path;
    let mut outside = vec![
        "../note.txt".to_owned(),
        "room/../../note.txt".to_owned(),
        text(&profile.join("note.txt")),
        text(&folder.join("a.txt")),
        other,
    ];
    let link = folder.join("link.txt");
    if crate::fs::disk::test_symlink(&profile.join("note.txt"), &link) {
        outside.push("room/one/link.txt".to_owned());
    }
    for path in &outside {
        for (method, ..) in &kept {
            let answer = wire.request(method, ask(path)).await;
            let refused = &answer["result"];
            assert_eq!(
                (&refused["ok"], &refused["code"]),
                (&json!(false), &json!("path_escapes_workspace")),
                "{method} {path}: {answer}"
            );
        }
    }
    let write = json!({"op":"write","path":"room/one/a.txt","content":"x","overwrite":true});
    for (method, params) in [
        ("fs.list", json!({"rtab":"~rooms","path":"room"})),
        (
            "fs.search",
            json!({"rtab":"~rooms","request":{"query":"kept"}}),
        ),
        ("fs.mutate", json!({"rtab":"~rooms","mutation":write})),
        ("tab.start", json!({"rtab":"~rooms"})),
    ] {
        let answer = wire.request(method, params).await;
        assert_eq!(answer["ok"], false, "{method}: {answer}");
    }
    assert_eq!(std::fs::read(folder.join("a.txt")).unwrap(), b"kept");
}
