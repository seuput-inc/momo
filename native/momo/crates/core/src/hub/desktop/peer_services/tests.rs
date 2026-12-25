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
pub(in crate::hub::desktop) async fn worktrees(wire: &mut Loopback, home: &Path) {
    use crate::git::sh;
    let repo = home.join("project");
    std::fs::create_dir_all(&repo).unwrap();
    sh(&repo, &["init", "-q", "-b", "main"]);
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

    // Unlanded work stays, whoever asks.
    let kept = wire
        .request("host.git.retire", json!({"worktree":tree}))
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
    let gone = wire
        .request("host.git.retire", json!({"worktree":tree}))
        .await;
    assert_eq!(gone["result"]["removal"], "removed", "{gone}");
    assert!(!folder.exists());

    // A session that never opened gives its untouched worktree back.
    let mut unused = input;
    unused["name"] = json!("unused");
    let made = wire.request("host.git.create", unused).await;
    let tree = made["result"].clone();
    let dropped = wire
        .request("host.git.discard", json!({"worktree":tree}))
        .await;
    assert_eq!(dropped["result"], "removed", "{dropped}");

    // The caller names the folder: a checkout the person made is never its to remove.
    let own = home.join("own-checkout");
    sh(
        &repo,
        &["worktree", "add", "-qb", "own", own.to_str().unwrap()],
    );
    let own_tree = json!({"path":own,"branch":"own","baseCwd":repo});
    for method in ["host.git.retire", "host.git.discard"] {
        let refused = wire.request(method, json!({"worktree":own_tree})).await;
        assert_eq!(refused["error"]["code"], "invalid_params", "{refused}");
    }
    assert!(own.exists());
}
