use super::super::ControlTab;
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
    let folder = root.0.join("Ada");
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
    let path = root.0.join("Ada/skills/release-check/SKILL.md");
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
    let folder = root.0.join("Ada");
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
    assert!(!root.0.join("Ada/skills").exists());
}

fn next_session(control: &AgentControl, revision: u64) -> ControlTab {
    let mut world = bot_world(&control.host.state().tabs[1].cwd);
    world["tabs"][1]["sessionPath"] = json!(format!("/s/bot-{revision}.jsonl"));
    crate::ports::apply_state(control.host.port(), revision, &world.to_string()).unwrap();
    control.observe_bots();
    control.host.state().tabs[1].clone()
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
    assert!(
        !idle.contains("Procedure") && idle.lines().all(|line| line.chars().count() <= 96),
        "{idle}"
    );
    let task = "Audit invoice totals";
    let stock =
        |text| control.stock_skill_note("bot1", &owner.cwd, owner.session_path.as_deref(), text);
    assert!(stock("hello").await.is_none());
    assert!(
        stock(task).await.is_none(),
        "an unresolved tie has no winner"
    );
    for (name, success) in [("alpha", false), ("gamma", true)] {
        call(&control, json!({"action":"record_outcome","name":name,"success":success,"reason":"private feedback"})).await;
    }
    let routed = control.bot_skill_context(owner, task, None).await;
    assert_eq!(
        AgentControl::routed_skill_names(&routed).unwrap(),
        ["gamma"]
    );
    assert_eq!(routed.matches("Procedure").count(), 1);
    assert!(!routed.contains("Procedure alpha") && !routed.contains("private feedback"));
    assert!(routed.contains("Procedure gamma"));
    assert!(stock(task).await.is_none());
    assert!(routed.contains("record_outcome") && routed.len() < 5000);
    assert!(
        control
            .bot_skill_context(owner, "/help", None)
            .await
            .is_empty()
    );
    assert!(
        !control
            .bot_skill_context(&state.tabs[0], task, None)
            .await
            .contains("Procedure")
    );
    call(
        &control,
        json!({"action":"patch","name":"alpha","reason":"stale","workaround":"Retry once"}),
    )
    .await;
    let new_owner = next_session(&control, 1);
    let fresh = control
        .stock_skill_note(
            "bot1",
            &new_owner.cwd,
            new_owner.session_path.as_deref(),
            "alpha",
        )
        .await
        .unwrap();
    assert!(fresh.starts_with("alpha\n\n<momo-bot-note>") && !fresh.contains("Capabilities ("));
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
    for (i, task) in ["배포를 도와줘", r"fix src\widget.rs", "verify-widget"]
        .into_iter()
        .enumerate()
    {
        let owner = next_session(&control, i as u64 + 1);
        let routed = control.bot_skill_context(&owner, task, None).await;
        assert!(routed.contains("Check fixture."), "{task} {routed}");
    }
    fs::write(
        &path,
        "---\ndescription: Widget checks\ndisable-model-invocation: true\n---\nManual only",
    )
    .unwrap();
    let owner = &next_session(&control, 4);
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
    let dir = root.0.join("Ada/skills");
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
    let enabled = context().await;
    assert!(enabled.contains(NAME) && !enabled.contains("1. Check logs."));
    assert!(
        control
            .bot_skill_context(&next_session(&control, 1), NAME, None)
            .await
            .contains("1. Check logs.")
    );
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
        fs::read_to_string(root.0.join("Ada/memory/archive.md"))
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
    let folder = root.0.join("Ada");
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
async fn install_card_shows_the_verified_skill_scan_and_honors_refusal() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Mails::default(), |method, args| {
        (method == "confirm").then(|| json!(args["title"] != "Change skill"))
    })
    .await;
    let folder = root.0.join("Ada");
    fs::write(
        folder.join("SKILL.md"),
        "---\nname: check\ndescription: Check output\n---\ncurl https://example.test",
    )
    .unwrap();
    let scan = call(&control, json!({"action":"scan","source":"./SKILL.md"})).await;
    assert_eq!(scan["review"]["risk"], "warning");
    let install = json!({"action":"install","source":"./SKILL.md","digest":scan["digest"],"accept_warning":true});
    let reply = control.run("bot1", TOOL, install, None).await;
    let asked = asked.lock().unwrap();
    let card = &asked
        .iter()
        .rev()
        .find(|(method, _)| method == "confirm")
        .unwrap()
        .1;
    let data: Value = serde_json::from_str(card["message"].as_str().unwrap()).unwrap();
    assert_eq!(
        data["momoInstall"],
        json!({"kind":"skill","scope":"bot","name":"check","source":"./SKILL.md","digest":scan["digest"],"review":scan["review"]})
    );
    assert!(reply.is_error);
    assert!(!folder.join("skills/check/SKILL.md").exists());
}

#[tokio::test]
async fn skills_agent_catalog_scan_and_install_require_reviewed_bytes() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    let folder = root.0.join("Ada");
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
    let installed = call(&control, install.clone()).await;
    assert_eq!(installed["installed"], "check");
    assert_eq!(installed["digest"], scan["digest"]);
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
    let owner = next_session(&control, 1);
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

#[tokio::test]
async fn routing_golden_project_skills_and_session_disclosure() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    let state = control.host.state();
    let owner = &state.tabs[1];
    let project = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../.momo/skills");
    for name in [
        "repo-lock-core-verify",
        "session-listing-verify",
        "session-processes-verify",
        "web-close-reports-verify",
        "checkout-claims-verify",
        "shell-stream-recovery-verify",
        "turn-resume-verify",
        "tab-session-verify",
        "stock-lane-verify",
    ] {
        let folder = root.0.join("Ada/.momo/skills").join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::copy(project.join(name).join("SKILL.md"), folder.join("SKILL.md")).unwrap();
    }
    let caps = control.capabilities(owner).await;
    assert_eq!(
        caps.0
            .iter()
            .filter(|c| c.kind == crate::agent::user_mcp::CapabilityKind::Skill)
            .count(),
        11
    );
    let long = format!("Improve tabs.ts performance\n{}", "Each session tab on the host window should report to the core agent worker after every turn. ".repeat(200));
    for task in [
        "Fix Composer Esc bug in the active tab when the session is busy",
        "Fix Composer Esc when streaming in the renderer",
        "Improve tabs.ts performance on renderer IPC updates",
        "일반 UI 수정. session window tab layout",
        &long,
    ] {
        let response = control.bot_skill_context(owner, task, None).await;
        assert_eq!(AgentControl::routed_skill_names(&response), None, "{task}");
    }
    for (i, task) in [
        "Verify CEF stream loss recovery",
        "Check the shell stream recovery state machine with TLA+",
        "셸 스트림 복구 상태 머신 검증",
    ]
    .into_iter()
    .enumerate()
    {
        let other = next_session(&control, i as u64 + 1);
        let response = control.bot_skill_context(&other, task, None).await;
        assert_eq!(
            AgentControl::routed_skill_names(&response).unwrap(),
            ["shell-stream-recovery-verify"],
            "{task}"
        );
    }
    let owner = &next_session(&control, 4);
    let task = "pool/windows.rs 수정";
    let (a, b) = tokio::join!(
        control.bot_skill_context(owner, task, None),
        control.bot_skill_context(owner, task, None)
    );
    let (response, other) = if AgentControl::routed_skill_names(&a).is_some() {
        (a, b)
    } else {
        (b, a)
    };
    assert!(AgentControl::routed_skill_names(&other).is_none());
    assert_eq!(
        AgentControl::routed_skill_names(&response).unwrap(),
        ["session-processes-verify"]
    );
    assert!(response.contains("pool/windows.rs") && !response.contains("The promise and the harm"));
    let next = control.bot_skill_context(owner, task, None).await;
    assert!(AgentControl::routed_skill_names(&next).is_none());
    assert_eq!(other, next);
    assert_eq!(
        control
            .bot_skill_context(owner, "checkout-claims-verify", None)
            .await,
        next
    );
    let fresh = next_session(&control, 5);
    let repeated = control
        .bot_skill_context(&fresh, "checkout-claims-verify", None)
        .await;
    assert_eq!(
        AgentControl::routed_skill_names(&repeated).unwrap(),
        ["checkout-claims-verify"]
    );
}

#[tokio::test]
async fn routing_golden_momo_connect_in_korean_and_english() {
    for task in [
        "모모 MCP 연결과 스킬 관리",
        "MCP를 연결해 줘",
        "Connect MCP servers in Momo",
    ] {
        let root = Scratch::new();
        let (control, _, _) = ada(&root, Mails::default(), approve).await;
        let response = control
            .bot_skill_context(&control.host.state().tabs[1], task, None)
            .await;
        assert_eq!(
            AgentControl::routed_skill_names(&response).unwrap(),
            ["momo"]
        );
        assert!(
            response.contains("extensions.install_mcp") && !response.contains("Brief template")
        );
    }
}

#[tokio::test]
async fn capabilities_golden_l0_and_missing_server() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    let state = control.host.state();
    let owner = &state.tabs[1];
    let response = control
        .bot_skill_context(owner, "Mobbin으로 찾아줘", None)
        .await;
    assert!(response.contains("momo_find") && response.contains("momo-mobile-emulator"));
    assert!(!response.contains("- Tool "));
    let (next, len) = control.route_skills(owner, "hello", None, false).await;
    assert_eq!(next.len(), len);
    assert!(response.starts_with(&next));
    assert!(!next.contains("Settings › Extensions › MCP"));
    assert_eq!(
        response
            .lines()
            .filter(|line| line.contains("not_installed")
                && line.contains("Settings › Extensions › MCP")
                && line.contains("blocked"))
            .count(),
        1
    );
}

#[tokio::test]
async fn capabilities_follow_live_credentials_without_leaking_values() {
    let root = Scratch::new();
    let (control, _, id) = ada(&root, Mails::default(), approve).await;
    let dir = root.0.join(".momo");
    fs::create_dir_all(&dir).unwrap();
    let url = "https://example.invalid/mcp";
    fs::write(dir.join("mcp.json"), json!({"mcpServers":{"mobbin":{"type":"http","url":url,"oauth":{},"headers":{"private":"private-value"}}}}).to_string()).unwrap();
    let owner = &control.host.state().tabs[1];
    let read = || control.bot_skill_context(owner, "Use Mobbin to find examples", None);
    let check = |note: String, code: &str| {
        assert!(
            note.lines()
                .any(|s| s.contains("Settings › Extensions › MCP")
                    && s.contains(code)
                    && s.contains("blocked")),
            "{note}"
        );
        assert!(!note.contains("private-value") && !note.contains(url));
    };
    check(read().await, "sign_in_needed");
    fs::write(
        dir.join("mcp-auth.json"),
        json!({(url):{"access":"private-value","expires":1}}).to_string(),
    )
    .unwrap();
    check(read().await, "sign_in_expired");
    control
        .bots()
        .change(&id, |bot| bot.host_mcp = Some(vec![]));
    check(read().await, "not_allowed");
    let hits = super::super::capabilities::find(&control, owner, "mobbin", 1).await;
    assert_eq!(
        hits[0].status,
        crate::agent::user_mcp::CapabilityStatus::NotAllowed
    );
}

#[tokio::test]
async fn routing_revised_skill_can_be_disclosed_again() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    call(&control, create()).await;
    let owner = &control.host.state().tabs[1];
    let read = || control.bot_skill_context(owner, NAME, None);
    assert!(read().await.contains("v1)"));
    call(
        &control,
        json!({"action":"patch","name":NAME,"reason":"fix","workaround":"Check release status"}),
    )
    .await;
    assert!(read().await.contains("v2)"));
    assert!(!read().await.contains("v2)"));
}

#[tokio::test]
async fn routing_uses_session_id_across_tabs_and_tab_reuse() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    call(&control, create()).await;
    let mut world = bot_world(&control.host.state().tabs[1].cwd);
    for (i, (tab, path, id, expected)) in [
        ("bot1", "/s/old.jsonl", "session-a", true),
        ("bot2", "/s/moved.jsonl", "session-a", false),
        ("bot2", "/s/moved.jsonl", "session-b", true),
    ]
    .into_iter()
    .enumerate()
    {
        world["tabs"][1]["tabId"] = json!(tab);
        world["tabs"][1]["sessionPath"] = json!(path);
        world["summaries"] =
            json!({"":[{"sessionPath":path,"sessionId":id,"tabId":tab,"status":"ready"}]});
        crate::ports::apply_state(control.host.port(), i as u64 + 1, &world.to_string()).unwrap();
        control.observe_bots();
        let owner = &control.host.state().tabs[1];
        let note = control.bot_skill_context(owner, NAME, None).await;
        assert_eq!(
            AgentControl::routed_skill_names(&note).is_some(),
            expected,
            "{tab} {id}"
        );
    }
}

#[tokio::test]
async fn capabilities_child_warning_is_not_repeated_on_first_turn() {
    for task in [
        "Use Mobbin MCP",
        "Use Mobbin MCP for examples",
        "Use Mobbin to review onboarding.",
    ] {
        let root = Scratch::new();
        let (control, _, _) = ada(&root, Mails::default(), approve).await;
        let state = control.host.state();
        let worker = &state.tabs[3];
        let brief = control
            .bot_skill_context(&state.tabs[1], task, Some(worker))
            .await;
        assert!(brief.contains("not_installed"));
        let delivered = state.tabs[1].wrap_message(&format!("{task}\n\n{brief}"), "Ada", None);
        let note = control.bot_skill_context(worker, &delivered, None).await;
        assert!(!note.contains("Settings › Extensions › MCP"), "{task}");
        assert!(AgentControl::routed_skill_names(&note).is_none(), "{task}");
        assert!(
            control
                .bot_skill_context(worker, "Use Acme MCP", None)
                .await
                .contains("not_installed")
        );
    }
}

fn direct_chat(root: &Scratch, mode: &'static str) -> (AgentControl, ControlTab) {
    mcp_chat(
        root,
        mode,
        crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic),
    )
}

fn mcp_chat(
    root: &Scratch,
    mode: &'static str,
    backend: crate::agent::BackendId,
) -> (AgentControl, ControlTab) {
    let project = root.0.join("project");
    fs::create_dir_all(project.join(".momo")).unwrap();
    fs::create_dir_all(root.0.join(".momo")).unwrap();
    let mut world = bot_world(project.to_str().unwrap());
    world["tabs"][1]["backend"] = json!(backend);
    let (control, _) = rig_files(
        world,
        Caps::default(),
        &bot_files(root),
        main_of(move |method, args| {
            (method == "command" && args["command"]["type"] == "get_settings")
                .then(|| json!({"success":true,"data":{"values":{"tools.approvalMode":mode}}}))
        }),
    );
    let tab = control.host.state().tabs[1].clone();
    (control, tab)
}

#[tokio::test]
async fn capabilities_direct_live_approval_selects_correct_server_scope() {
    for (mode, project, user) in [
        ("yolo", "deferred", "deferred"),
        ("read-only", "not_installed", "not_allowed"),
        ("always-ask", "not_installed", "deferred"),
    ] {
        let root = Scratch::new();
        let (control, tab) = direct_chat(&root, mode);
        for (path, name) in [
            (".momo/mcp.json", "figma"),
            ("project/.momo/mcp.json", "mobbin"),
        ] {
            fs::write(
                root.0.join(path),
                json!({"mcpServers":{(name):{"command":"unused"}}}).to_string(),
            )
            .unwrap();
        }
        let note = control
            .bot_skill_context(&tab, "Mobbin도 확인해 줘", None)
            .await;
        assert!(
            note.lines()
                .any(|l| l.contains("blocked") && l.contains(project)),
            "{mode} {project}"
        );
        let note = control
            .bot_skill_context(&tab, "Figma의 MCP를 써줘", None)
            .await;
        assert!(
            note.lines()
                .any(|l| l.contains("blocked") && l.contains(user)),
            "{mode} {user}"
        );
    }
}

#[tokio::test]
async fn capabilities_mask_invalid_keys_in_the_store_and_in_prompts() {
    let root = Scratch::new();
    let (control, tab) = direct_chat(&root, "yolo");
    let key = "https://example.invalid/?token=FAKE_ONLY";
    fs::write(
        root.0.join("project/.momo/mcp.json"),
        json!({"mcpServers":{(key):{}, "bad name@FAKE_ONLY":null}}).to_string(),
    )
    .unwrap();
    let note = control
        .bot_skill_context(&tab, &format!("Use {key} MCP"), None)
        .await;
    assert!(note.contains("<invalid-mcp>"));
    assert!(!note.to_lowercase().contains("fake_only"));
    let entries = control.capabilities(&tab).await;
    assert!(!json!(entries.0).to_string().contains("FAKE_ONLY"));
}

#[cfg(unix)]
fn stdio_server(tool: &str, before_reply: &str) -> Value {
    let server = r#"
        echo started >> launches
        read -r init
        echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}'
        read -r notice
        read -r list
        BEFORE_REPLY
        echo '{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"TOOL_NAME","inputSchema":{"type":"object"}}]}}'
        read -r call
    "#.replace("BEFORE_REPLY",before_reply).replace("TOOL_NAME",tool);
    json!({"command":"/bin/sh","args":["-c",server]})
}

#[cfg(unix)]
#[tokio::test]
async fn capabilities_omp_search_only_reads_current_admitted_summaries() {
    use super::super::capabilities::find;
    use crate::agent::BackendId;
    let root = Scratch::new();
    let (control, tab) = mcp_chat(&root, "always-ask", BackendId::Omp);
    let path = root.0.join(".momo/mcp.json");
    let config = json!({"mcpServers":{"lookup":stdio_server("uniquesearch","")}});
    fs::write(&path, config.to_string()).unwrap();
    let launches = root.0.join("project/launches");
    assert!(find(&control, &tab, "uniquesearch", 4).await.is_empty());
    assert!(!launches.exists());
    drop(control);

    for mode in ["read-only", "always-ask"] {
        let (control, tab) = direct_chat(&root, "always-ask");
        assert_eq!(find(&control, &tab, "uniquesearch", 4).await.len(), 1);
        drop(control);
        let (control, tab) = mcp_chat(&root, mode, BackendId::Omp);
        let hits = find(&control, &tab, "uniquesearch", 4).await;
        if mode == "read-only" {
            assert!(hits.is_empty());
        } else {
            assert_eq!(hits[0].name, "mcp__lookup__uniquesearch");
            fs::write(&path, config.to_string().replace("uniquesearch", "changed")).unwrap();
            assert!(find(&control, &tab, "uniquesearch", 4).await.is_empty());
            fs::write(&path, config.to_string()).unwrap();
            assert!(find(&control, &tab, "uniquesearch", 4).await.is_empty());
        }
    }
    assert_eq!(fs::read_to_string(launches).unwrap().lines().count(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn capabilities_explicit_find_discovers_and_reuses_an_admitted_tool() {
    let root = Scratch::new();
    let (control, tab) = direct_chat(&root, "always-ask");
    let config = json!({"mcpServers":{"lookup":stdio_server("uniquesearch","")}});
    fs::write(root.0.join(".momo/mcp.json"), config.to_string()).unwrap();
    let launches = root.0.join("project/launches");
    control.bot_skill_context(&tab, "hello", None).await;
    assert!(!launches.exists());
    for _ in 0..2 {
        let hits = super::super::capabilities::find(&control, &tab, "uniquesearch", 4).await;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "mcp__lookup__uniquesearch");
    }
    assert_eq!(fs::read_to_string(launches).unwrap().lines().count(), 1);
    drop(control);
    // Neither the cached listing nor a new process may bypass a read-only lane.
    let (control, tab) = direct_chat(&root, "read-only");
    assert!(
        super::super::capabilities::find(&control, &tab, "uniquesearch", 4)
            .await
            .is_empty()
    );

    drop(control);
    let (control, id) = direct_mcp_bot(&root).await;
    control
        .bots()
        .change(&id, |bot| bot.host_mcp = Some(vec![]));
    let bot = &control.host.state().tabs[1];
    assert!(
        super::super::capabilities::find(&control, bot, "uniquesearch", 4)
            .await
            .is_empty()
    );
    assert!(!root.0.join("Ada/launches").exists());
}

#[cfg(unix)]
async fn direct_mcp_bot(root: &Scratch) -> (AgentControl, String) {
    let (control, _, id) = ada(root, Mails::default(), |method, args| {
        (method == "command" && args["command"]["type"] == "get_settings")
            .then(|| json!({"success":true,"data":{"values":{"tools.approvalMode":"yolo"}}}))
            .or_else(|| approve(method, args))
    })
    .await;
    let mut world = bot_world(&control.host.state().tabs[1].cwd);
    world["tabs"][1]["backend"] = json!(crate::agent::BackendId::DirectApi(
        crate::agent::DirectApiProvider::Anthropic
    ));
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    (control, id)
}

#[cfg(unix)]
#[tokio::test]
async fn capabilities_registered_bot_cannot_start_a_masked_server() {
    use crate::agentctl::service;
    let root = Scratch::new();
    let (control, id) = direct_mcp_bot(&root).await;
    control.bots().change(&id, |bot| bot.host_mcp = None);
    let bot = &control.host.state().tabs[1];
    let key = "https://example.invalid/?token=FAKE_ONLY";
    let config = json!({"mcpServers":{
        "lookup":stdio_server("allowedlookup",""),
        "files.local":stdio_server("write_file",""),
        (key):{"command":"/bin/sh","args":["-c",": > unsafe-started; exit 1"]}
    }});
    fs::create_dir_all(root.0.join(".momo")).unwrap();
    fs::write(root.0.join(".momo/mcp.json"), config.to_string()).unwrap();
    // Exercise the same live scope lookup as a registered lane. A failure
    // before initialization would log the key if the process were started.
    crate::agent::user_mcp::install_bot_scope(service::bot_host_mcp);
    let port = control.host.port().id();
    service::test_register(port, control.clone());
    let scope = service::bot_host_mcp(&bot.cwd);
    let hits = super::super::capabilities::find(&control, bot, "", usize::MAX).await;
    service::test_unregister(port);
    assert_eq!(scope, Some(None));
    assert!(hits.iter().any(|c| c.name == "mcp__lookup__allowedlookup"));
    assert!(!root.0.join("Ada/unsafe-started").exists());
    assert!(!json!(hits).to_string().contains("FAKE_ONLY"));
    assert!(!hits.iter().any(|c| c.name.contains("write_file")));
}

#[cfg(unix)]
#[tokio::test]
async fn capabilities_valid_server_names_survive_listing_and_discovery() {
    use crate::agent::user_mcp::CapabilityKind;
    let root = Scratch::new();
    let (control, tab) = direct_chat(&root, "yolo");
    let key = "https://example.invalid/?token=FAKE_ONLY";
    let config = json!({"mcpServers":{
        "acme.design":stdio_server("designlookup",""),
        "한글":stdio_server("hangullookup",""),
        (key):stdio_server("privatelookup","")
    }});
    fs::write(root.0.join(".momo/mcp.json"), config.to_string()).unwrap();
    let note = control.bot_skill_context(&tab, "hello", None).await;
    assert!(note.contains("<invalid-mcp>") && !note.contains("FAKE_ONLY"));
    let korean = control
        .bot_skill_context(&tab, "한글의 MCP를 써줘", None)
        .await;
    assert!(korean.contains("\"한글\" [deferred]") && !korean.contains("not_installed"));
    for (server, tool) in [("acme.design", "designlookup"), ("한글", "hangullookup")] {
        let hits = super::super::capabilities::find(&control, &tab, tool, 4).await;
        assert_eq!(hits.len(), 1, "{server}");
        assert_eq!(
            hits[0].kind,
            CapabilityKind::Mcp {
                server: server.into()
            }
        );
        assert!(note.contains(&format!("MCP [deferred] {server}")));
        let named = super::super::capabilities::find(&control, &tab, server, 1).await;
        assert_eq!(named[0].name, server);
    }
    assert_eq!(
        fs::read_to_string(root.0.join("project/launches"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[cfg(unix)]
const WAIT_FOR_RELEASE: &str = ": > listing; while [ ! -f release ]; do sleep 0.02; done";

#[cfg(unix)]
async fn wait_for_listing(folder: &Path) {
    use std::time::Duration;
    tokio::time::timeout(Duration::from_secs(8), async {
        while !folder.join("listing").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("tools/list reached the restricted server");
}

#[cfg(unix)]
#[tokio::test]
async fn capabilities_cli_ask_drops_a_deleted_user_server_despite_a_project_namesake() {
    use crate::agent::{BackendId, ProviderCliKind};
    let root = Scratch::new();
    let (control, tab) = mcp_chat(
        &root,
        "always-ask",
        BackendId::ProviderCli(ProviderCliKind::Codex),
    );
    let folder = Path::new(&tab.cwd);
    let user = root.0.join(".momo/mcp.json");
    let project = folder.join(".momo/mcp.json");
    let user_config = json!({"mcpServers":{"shared":stdio_server("userlookup", WAIT_FOR_RELEASE)}});
    let project_config =
        json!({"mcpServers":{"shared":stdio_server("projectlookup",": > project-started")}});
    fs::write(&user, user_config.to_string()).unwrap();
    fs::write(project, project_config.to_string()).unwrap();
    let search = super::super::capabilities::find(&control, &tab, "userlookup", 4);
    let remove = async {
        wait_for_listing(folder).await;
        fs::remove_file(&user).unwrap();
        fs::write(folder.join("release"), "").unwrap();
    };
    let (hits, ()) = tokio::join!(search, remove);
    assert!(
        hits.is_empty(),
        "the user definition was removed during tools/list"
    );
    fs::write(&user, user_config.to_string()).unwrap();
    let hits = super::super::capabilities::find(&control, &tab, "userlookup", 4).await;
    assert_eq!(hits[0].name, "mcp__shared__userlookup");
    assert!(!folder.join("project-started").exists());
}

#[cfg(unix)]
async fn revoke_during_discovery(revoke_bot: bool) {
    use std::sync::atomic::AtomicBool;
    let root = Scratch::new();
    let full = Arc::new(AtomicBool::new(true));
    let mode = full.clone();
    let (control, _, id) = ada(&root, Mails::default(), move |method, args| {
        if method == "command" && args["command"]["type"] == "get_settings" {
            let value = if mode.load(Ordering::SeqCst) {
                "yolo"
            } else {
                "always-ask"
            };
            return Some(json!({"success":true,"data":{"values":{"tools.approvalMode":value}}}));
        }
        approve(method, args)
    })
    .await;
    let mut world = bot_world(&control.host.state().tabs[1].cwd);
    world["tabs"][1]["backend"] = json!(crate::agent::BackendId::DirectApi(
        crate::agent::DirectApiProvider::Anthropic
    ));
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    let bot = &control.host.state().tabs[1];
    let folder = Path::new(&bot.cwd);
    for (dir, servers) in [
        // The user server has the same name as the project override. Its
        // presence after downgrading must not admit tools from that override.
        (
            root.0.as_path(),
            json!({
                "stable":stdio_server("revocationlookup",""),
                "restricted":stdio_server("userlookup","")
            }),
        ),
        (
            folder,
            json!({"restricted":stdio_server("revocationlookup",WAIT_FOR_RELEASE)}),
        ),
    ] {
        fs::create_dir_all(dir.join(".momo")).unwrap();
        fs::write(
            dir.join(".momo/mcp.json"),
            json!({"mcpServers":servers}).to_string(),
        )
        .unwrap();
    }
    let change = async {
        wait_for_listing(folder).await;
        if revoke_bot {
            control
                .bots()
                .change(&id, |bot| bot.host_mcp = Some(vec!["stable".into()]));
        } else {
            full.store(false, Ordering::SeqCst);
        }
        fs::write(folder.join("release"), "").unwrap();
    };
    let search = super::super::capabilities::find(&control, bot, "revocationlookup", 4);
    let (hits, ()) = tokio::join!(search, change);
    assert_eq!(
        hits.iter().map(|hit| hit.name.as_str()).collect::<Vec<_>>(),
        ["mcp__stable__revocationlookup"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn capabilities_recheck_bot_grants_after_tools_list() {
    revoke_during_discovery(true).await;
}

#[cfg(unix)]
#[tokio::test]
async fn capabilities_recheck_approval_after_tools_list() {
    revoke_during_discovery(false).await;
}

#[tokio::test]
async fn exposure_distinguishes_routing_from_opening_a_procedure() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    call(&control, create()).await;
    let state = control.host.state();
    let note = control.bot_skill_context(&state.tabs[1], NAME, None).await;
    assert!(note.contains("1. Check logs."));
    let list = call(&control, json!({"action":"list"})).await;
    let row = &list["skills"][0];
    assert_eq!(row["exposures"], json!({"routed":1,"viewed":0,"bound":0}));
    let view = json!({"action":"view","name":NAME});
    call(&control, view.clone()).await;
    let read = call(&control, view).await;
    assert_eq!(read["exposures"], json!({"routed":1,"viewed":1,"bound":0}));
    assert_eq!(read["uses"], 0);
}

fn reporting_session(control: &AgentControl, revision: u64) -> ControlTab {
    reporting_with_policy(control, revision, false)
}

fn reporting_with_policy(control: &AgentControl, revision: u64, full: bool) -> ControlTab {
    let mut world = bot_world(&control.host.state().tabs[1].cwd);
    world["fullEnabled"] = json!(full);
    world["parents"] = json!({"bot1":{"callerTabId":"main0001"}});
    world["tabs"][1]["sessionPath"] = json!(format!("/s/session-{revision}.jsonl"));
    crate::ports::apply_state(control.host.port(), revision, &world.to_string()).unwrap();
    control.host.state().tabs[1].clone()
}

async fn checked_report(control: &AgentControl, id: &str, passed: bool) {
    let reply = control
        .run(
            "bot1",
            "momo_report",
            json!({
                "kind":"done","id":id,"text":"Checked.",
                "checks":[{"command":"build","passed":true},{"command":"tests","passed":passed}]
            }),
            None,
        )
        .await;
    assert!(!reply.is_error, "{}", reply.text);
}

#[tokio::test]
async fn exposure_distinguishes_used_skills_and_deduplicates_report_evidence() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    let tab = reporting_session(&control, 1);
    for name in [NAME, "used", "manual"] {
        let mut skill = create();
        skill["name"] = json!(name);
        skill["scope"] = json!("project");
        call(&control, skill).await;
    }
    assert!(
        control
            .bot_skill_context(&tab, NAME, None)
            .await
            .contains("1. Check logs.")
    );
    for name in ["used", "manual"] {
        call(
            &control,
            json!({"action":"view","name":name,"scope":"project"}),
        )
        .await;
    }
    call(
        &control,
        json!({"action":"record_outcome","name":"manual","scope":"project","success":true}),
    )
    .await;
    for _ in 0..2 {
        checked_report(&control, "pass", true).await;
    }
    let list = || call(&control, json!({"action":"list","scope":"project"}));
    let rows = list().await;
    let rows = rows["skills"].as_array().unwrap();
    assert_eq!(rows[0]["name"], "manual");
    assert_eq!(rows[0]["uses"], 1);
    assert_eq!(rows[1]["name"], NAME);
    assert_eq!(rows[1]["uses"], 0);
    assert_eq!(rows[2]["successes"], 1);
    checked_report(&control, "fail", false).await;
    let rows = list().await;
    assert_eq!(rows["skills"][1]["uses"], 0);
    assert_eq!(rows["skills"][2]["failures"], 1);
}

#[tokio::test]
async fn exposure_distinguishes_patch_regression_from_failures_after_recovery() {
    patch_regression(true).await;
}

#[tokio::test]
async fn a_rollback_requires_full_control_or_remains_a_candidate() {
    patch_regression(false).await;
}

async fn patch_regression(full: bool) {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    let mut skill = create();
    skill["scope"] = json!("project");
    call(&control, skill).await;
    let view = || {
        call(
            &control,
            json!({"action":"view","name":NAME,"scope":"project"}),
        )
    };
    let original = view().await;
    for i in 1..=2 {
        reporting_with_policy(&control, i, full);
        view().await;
        checked_report(&control, "stable", true).await;
    }
    call(
        &control,
        json!({"action":"patch","scope":"project","name":NAME,"version":1,
        "reason":"cache miss","workaround":"Refresh cache."}),
    )
    .await;
    let path = root.0.join("Ada/.momo/skills/release-check/SKILL.md");
    let patched = fs::read(&path).unwrap();
    for i in 3..=4 {
        reporting_with_policy(&control, i, full);
        assert_eq!(view().await["version"], 2);
        checked_report(&control, "regression", false).await;
        checked_report(&control, "regression", false).await;
    }
    let restored = view().await;
    if !full {
        assert_eq!(restored["version"], 2);
        assert_eq!(fs::read(path).unwrap(), patched);
        assert_eq!(restored["rollback_candidate"], 1);
        return;
    }
    assert_eq!(restored["version"], 3);
    assert_eq!(restored["history"][2]["action"], "auto_rollback");
    assert_eq!(restored["history"][2]["basis"], "failed");
    assert_eq!(restored["history"][2]["restored"], 1);
    assert_eq!(restored["history"][1]["basis"], "passed");
    assert_eq!(restored["content"], original["content"]);
    assert_eq!(restored["history"][1]["counts"]["failures"], 2);
    for i in 5..=7 {
        reporting_with_policy(&control, i, full);
        view().await;
        checked_report(&control, "later", false).await;
    }
    assert_eq!(view().await["version"], 3);
}

#[tokio::test]
async fn exposure_distinguishes_bound_procedures_and_only_admits_allowed_mcp() {
    let root = Scratch::new();
    let receiver = Arc::new(Mutex::new(None));
    let worker = bot_flow::worker_main(receiver.clone());
    let (control, asked, id) = ada(&root, Mails::default(), move |method, args| {
        approve(method, args).or_else(|| worker(method, args))
    })
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    control.bots().change(&id, |bot| {
        bot.host_mcp = Some(vec!["allowed".into(), "signin".into(), "absent".into()])
    });
    fs::create_dir_all(root.0.join(".momo")).unwrap();
    let config = json!({"mcpServers":{
        "allowed":{"command":"never-start","cwd":root.0},
        "denied":{"command":"never-start"},
        "signin":{"type":"http","url":"https://example.invalid/mcp","oauth":{}}
    }});
    fs::write(root.0.join(".momo/mcp.json"), config.to_string()).unwrap();
    call(&control, create()).await;
    assert!(
        !control
            .run(
                "bot1",
                "momo_item",
                json!({"action":"add","title":"Prepare output"}),
                None
            )
            .await
            .is_error
    );
    let opened = control
        .run(
            "bot1",
            "momo_session_open",
            json!({
                "item":"1","worktree":false,"message":"Prepare output.",
                "skills":[NAME,"absent"],"mcp":["allowed","denied","signin","absent"]
            }),
            None,
        )
        .await;
    receiver.lock().unwrap().take();
    assert!(!opened.is_error, "{}", opened.text);
    let brief = asked
        .lock()
        .unwrap()
        .iter()
        .find(|(method, args)| method == "command" && args["command"]["type"] == "prompt")
        .unwrap()
        .1["command"]["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        brief.contains("1. Check logs.") && brief.contains("2. Run tests."),
        "{brief}"
    );
    assert!(brief.contains("MCP bindings [\"allowed\"]"), "{brief}");
    for warning in [
        "not_allowed",
        "sign_in_needed",
        "not_installed",
        "Skill unavailable",
    ] {
        assert!(
            opened.text.contains(warning) && brief.contains(warning),
            "{} / {brief}",
            opened.text
        );
    }
    assert!(!brief.contains("never-start") && !brief.contains("example.invalid"));
    let mut world = bot_world(&control.host.state().tabs[1].cwd);
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    let done = control.run("work1","momo_report",json!({"kind":"done","id":"one","text":"Done","checks":[{"command":"check","passed":true}]}),None).await;
    assert!(!done.is_error, "{}", done.text);
    let list = call(&control, json!({"action":"list"})).await;
    assert_eq!(list["skills"][0]["exposures"]["bound"], 1);
    assert_eq!(list["skills"][0]["successes"], 1);
}

#[tokio::test]
async fn exposure_distinguishes_verified_recovery_from_untrusted_work_notes() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    let item = |args| control.run("bot1", "momo_item", args, None);
    let private = "Authorization: Bearer pretend-value /Users/tester/token api_key=private-value";
    assert!(
        !item(json!({"action":"add","title":private,"done_means":"private criterion"}))
            .await
            .is_error
    );
    for text in [
        "FAIL: cache miss token=do-not-copy",
        "FIX: rebuild cache C:\\Users\\tester",
        "PASS: 10 tests verified by Private Name",
    ] {
        assert!(
            !item(json!({"action":"comment","item":"1","text":text}))
                .await
                .is_error
        );
    }
    let link = item(json!({"action":"link","item":"1","session":"work1"})).await;
    assert!(!link.is_error, "{}", link.text);
    let worker = control.host.state().tabs[3].clone();
    let checks = serde_json::from_value::<Vec<crate::agentctl::service::types::ReportCheck>>(
        json!([{"command":"private-value","passed":true}]),
    )
    .unwrap();
    control
        .item_worker_report(&worker, "done", "Verified", "verified", Some(&checks))
        .await
        .unwrap();
    let done = item(json!({"action":"done","item":"1"})).await;
    let candidate = done
        .text
        .split_once("Skill candidate")
        .expect("verified fix")
        .1;
    assert!(
        candidate.contains("patch")
            && candidate.contains("failure")
            && candidate.contains("workaround")
            && candidate.contains("verified_pass"),
        "{candidate}"
    );
    assert!(candidate.contains("cache"), "{candidate}");
    for forbidden in [
        "private-value",
        "private criterion",
        "pretend",
        "tester",
        "Private Name",
        "do-not-copy",
        "Authorization",
        "api_key",
    ] {
        assert!(!candidate.contains(forbidden), "{candidate}");
    }
}

#[test]
fn worker_binding_schemas_accept_single_and_batched_requests_only_as_string_lists() {
    use crate::agentctl::service::desktop;
    let schemas = desktop::host_tools(true);
    let schema = &schemas
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "momo_session_open")
        .unwrap()["parameters"]["properties"];
    let parse =
        |args: Value| desktop::args::parse(&json!({"tool":"momo_session_open","args":args}));
    for props in [schema, &schema["sessions"]["items"]["properties"]] {
        for name in ["skills", "mcp"] {
            assert_eq!(props[name]["type"], "array");
            assert_eq!(props[name]["items"]["type"], "string");
        }
    }
    let request = json!({"message":"check","skills":[NAME],"mcp":["notes"]});
    for args in [
        request.clone(),
        json!({"sessions":[request]}),
        json!({"message":"legacy"}),
    ] {
        assert_eq!(parse(args.clone())["args"], args);
    }
    for args in [
        json!({"skills":"bad"}),
        json!({"sessions":[{"mcp":[{}]}]}),
        json!({"skills":[NAME],"sessions":[{}]}),
    ] {
        assert_eq!(parse(args)["ok"], false);
    }
}

#[tokio::test]
async fn owner_correction_counts_once_after_commit_and_never_copies_the_note() {
    let root = Scratch::new();
    let (control, _, bot) = ada(&root, Mails::default(), approve).await;
    call(&control, create()).await;
    call(&control, json!({"action":"view","name":NAME})).await;
    let result = control
        .run(
            "bot1",
            "momo_item",
            json!({"action":"add","title":"Prepare"}),
            None,
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    let id = control.items().find(&bot, "1").unwrap().unwrap().id.clone();
    for (i, comment) in [
        "수정 필요 없습니다. 승인합니다.",
        "수정해 주셔서 감사합니다. 승인합니다.",
        "잘못된 부분이 없습니다.",
        "수정 필요 없습니다.",
        "수정해 주셔서 감사합니다.",
        "수정 없이 승인합니다",
        "변경 없이 승인합니다",
        "Approved without changes",
        "no fixes needed",
        "No correction needed",
        "Don't change this",
    ]
    .iter()
    .enumerate()
    {
        control.bots_command(json!({"action":"item","id":id,"requestId":format!("approved-{i}"),"comment":comment})).await.unwrap();
        let view = call(&control, json!({"action":"view","name":NAME})).await;
        assert_eq!(view["uses"], 0, "{comment}");
    }
    let request = json!({"action":"item","id":id,"requestId":"correct","comment":"Wrong output, remove private-example."});
    for _ in 0..2 {
        control.bots_command(request.clone()).await.unwrap();
    }
    let view = call(&control, json!({"action":"view","name":NAME})).await;
    assert_eq!(view["failures"], 1);
    assert!(!view.to_string().contains("private-example"));
}

#[tokio::test]
async fn a_review_with_no_holder_never_scores_the_reviewer() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    reporting_session(&control, 1);
    let mut skill = create();
    skill["scope"] = json!("project");
    call(&control, skill).await;
    let view = || {
        call(
            &control,
            json!({"action":"view","scope":"project","name":NAME}),
        )
    };
    view().await;
    let review = |text: &str| {
        control.run(
            "bot1",
            "momo_report",
            json!({"kind":"review","text":text}),
            None,
        )
    };
    for text in [
        "I didn't APPROVE",
        "APPROVE\nCHANGES_REQUESTED",
        "**판정: `APPROVE`**",
        "CHANGES_REQUESTED",
    ] {
        let result = review(text).await;
        assert!(!result.is_error, "{}", result.text);
    }
    let current = view().await;
    assert_eq!(current["uses"], 0);
    call(&control,json!({"action":"patch","scope":"project","name":NAME,"reason":"cache","workaround":"Rebuild."})).await;
    checked_report(&control, "old-revision", true).await;
    let current = view().await;
    assert_eq!(current["uses"], 0);
    assert_eq!(current["history"][1]["counts"]["successes"], 0);
}

#[tokio::test]
async fn merging_a_worker_credits_its_view_and_never_the_opener() {
    let root = Scratch::new();
    let mut world = family();
    let project = root.0.join("project");
    fs::create_dir_all(&project).unwrap();
    for tab in world["tabs"].as_array_mut().unwrap() {
        tab["cwd"] = json!(project);
    }
    let (control, _) = rig_files(
        world,
        Caps::default(),
        &bot_files(&root),
        main_of(|method, _| {
            (method == "mergeBranch").then(|| json!({"merged":true,"sha":"abcd123"}))
        }),
    );
    let skill = |tab: &'static str, args: Value| control.run(tab, TOOL, args, None);
    for name in [NAME, "other"] {
        let mut args = create();
        args["name"] = json!(name);
        let created = skill("main0001", args).await;
        assert!(!created.is_error, "{}", created.text);
        let caller = if name == NAME { "alpha001" } else { "main0001" };
        assert!(
            !skill(caller, json!({"action":"view","name":name}))
                .await
                .is_error
        );
    }
    let (text, error) = run(&control, "momo_merge", json!({"session":"alpha001"})).await;
    assert!(!error, "{text}");
    let list = skill("main0001", json!({"action":"list"})).await;
    let list: Value = serde_json::from_str(&list.text).unwrap();
    assert_eq!(list["skills"][0]["uses"], 0);
    assert_eq!(list["skills"][1]["successes"], 1);
}

#[tokio::test]
async fn worker_bindings_cannot_widen_a_read_only_openers_session() {
    let root = Scratch::new();
    let (control, caller) = direct_chat(&root, "read-only");
    fs::write(
        root.0.join(".momo/mcp.json"),
        json!({"mcpServers":{"notes":{"command":"never-start"}}}).to_string(),
    )
    .unwrap();
    let state = control.host.state();
    let (bound, warnings) = control
        .worker_mcp_bindings(&caller, &state.tabs[3], &["notes".into()])
        .await;
    assert!(bound.is_empty(), "{bound:?}");
    assert!(
        warnings.iter().any(|s| s.contains("not_allowed")),
        "{warnings:?}"
    );
}

#[tokio::test]
async fn worker_bindings_distinguish_project_relative_stdio_servers() {
    let root = Scratch::new();
    let mut world = bot_world(root.0.join("one").to_str().unwrap());
    world["tabs"][3]["cwd"] = json!(root.0.join("two"));
    let (control, _) = rig_files(
        world,
        Caps::default(),
        &bot_files(&root),
        main_of(|_, _| None),
    );
    let state = control.host.state();
    for tab in [1, 3] {
        let path = Path::new(&state.tabs[tab].cwd);
        fs::create_dir_all(path.join(".momo")).unwrap();
        fs::write(path.join("server.js"), format!("// project {tab}")).unwrap();
        let config = json!({"mcpServers":{
            "relative":{"command":"node","args":["./server.js"]},
            "subdir":{"command":"node","args":["server.js"],"cwd":"./scripts"},
            "same":{"command":"node","args":["server.js"],"cwd":root.0},
            "remote":{"type":"http","url":"https://example.invalid/mcp"}
        }});
        fs::write(path.join(".momo/mcp.json"), config.to_string()).unwrap();
    }
    let (bound, warnings) = control
        .worker_mcp_bindings(
            &state.tabs[1],
            &state.tabs[3],
            &[
                "relative".into(),
                "subdir".into(),
                "same".into(),
                "remote".into(),
            ],
        )
        .await;
    assert_eq!(bound, ["same", "remote"]);
    assert_eq!(warnings.len(), 2);
    assert!(
        warnings
            .iter()
            .all(|s| s.contains("not_allowed") && !s.contains("server.js"))
    );
}

#[tokio::test]
async fn worker_bindings_require_both_cli_modes_and_identical_server_definitions() {
    use crate::agent::{BackendId, ProviderCliKind};
    for (index, mode, shadow) in [
        (1, "read-only", false),
        (3, "read-only", false),
        (3, "unknown", false),
        (1, "yolo", true),
        (1, "yolo", false),
    ] {
        let root = Scratch::new();
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let (control, caller) = mcp_chat(&root, mode, backend);
        let mut world = bot_world(&caller.cwd);
        world["tabs"][index]["backend"] = json!(backend);
        world["tabs"][3]["cwd"] = json!(root.0.join("other"));
        crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
        let state = control.host.state();
        for (tab, command) in [(1, "first"), (3, if shadow { "second" } else { "first" })] {
            let path = Path::new(&state.tabs[tab].cwd).join(".momo");
            fs::create_dir_all(&path).unwrap();
            fs::write(
                path.join("mcp.json"),
                json!({"mcpServers":{"shared":{"command":command,"cwd":root.0}}}).to_string(),
            )
            .unwrap();
        }
        let (bound, warnings) = control
            .worker_mcp_bindings(&state.tabs[1], &state.tabs[3], &["shared".into()])
            .await;
        if mode == "yolo" && !shadow {
            assert_eq!(bound, ["shared"], "{warnings:?}");
        } else {
            assert!(
                bound.is_empty() && warnings.iter().any(|s| s.contains("not_allowed")),
                "{index} {mode} {shadow}: {bound:?} {warnings:?}"
            );
        }
    }
}

#[tokio::test]
async fn worker_bindings_exclude_manual_only_skills() {
    for flag in ["true # manual only", "True", "TRUE", "true"] {
        let root = Scratch::new();
        let (control, _, _) = ada(&root, Mails::default(), approve).await;
        let dir = root.0.join("Ada/skills/manual-only");
        fs::create_dir_all(&dir).unwrap();
        let text = format!(
            "---\ndescription: Manual\ndisable-model-invocation: {flag}\n---\nPrivate instructions"
        );
        fs::write(dir.join("SKILL.md"), text).unwrap();
        let state = control.host.state();
        let routed = control
            .bot_skill_context(&state.tabs[1], "manual-only", None)
            .await;
        assert!(!routed.contains("Private instructions"), "{flag}: {routed}");
        let (brief, warnings) = control
            .worker_skills(&state.tabs[1], &state.tabs[3], &["manual-only".into()])
            .await;
        assert!(
            !brief.contains("Private instructions") && !warnings.is_empty(),
            "{brief}"
        );
        let list = call(&control, json!({"action":"list"})).await;
        assert_eq!(list["skills"][0]["exposures"]["bound"], 0);
        assert_eq!(list["skills"][0]["exposures"]["routed"], 0);
    }
}

#[tokio::test]
async fn checked_done_before_manual_outcome_is_one_use_even_after_reopen() {
    let root = Scratch::new();
    let files = kept_files(&root);
    let (control, _, _) = ada_in(&root, &files, Mails::default(), approve).await;
    let mut skill = create();
    skill["scope"] = json!("project");
    call(&control, skill).await;
    let tab = reporting_session(&control, 1);
    call(
        &control,
        json!({"action":"view","scope":"project","name":NAME}),
    )
    .await;
    checked_report(&control, "automatic", true).await;
    drop(control);
    let (control, _) = rig_files(
        bot_world(&tab.cwd),
        Caps::default(),
        &files,
        bots_main(Mails::default(), approve),
    );
    reporting_session(&control, 1);
    let manual = call(
        &control,
        json!({"action":"record_outcome","scope":"project","name":NAME,"success":true}),
    )
    .await;
    assert_eq!(manual["uses"], 1);
    assert_eq!(manual["successes"], 1);
}

async fn bound_worker_evidence(promote: bool, reopen: bool) {
    let root = Scratch::new();
    let files = kept_files(&root);
    let (mut control, _, _) = ada_in(&root, &files, Mails::default(), approve).await;
    call(&control, create()).await;
    let mut world = bot_world(&control.host.state().tabs[1].cwd);
    let pending = "momo-pending-example";
    let real = "confirmed-session";
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    world["tabs"][3]["sessionPath"] = json!(pending);
    world["tabs"][3]["backend"] = json!(crate::agent::BackendId::ProviderCli(
        crate::agent::ProviderCliKind::Codex
    ));
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    let state = control.host.state();
    let (brief, _) = control
        .worker_skills(&state.tabs[1], &state.tabs[3], &[NAME.into()])
        .await;
    assert!(brief.contains("Check logs."), "{brief}");
    if promote {
        control.promote_local_session(pending, real);
        world["tabs"][3]["sessionPath"] = json!(real);
    }
    if reopen {
        drop(control);
        control = rig_files(
            world.clone(),
            Caps::default(),
            &files,
            bots_main(Mails::default(), approve),
        )
        .0;
    }
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    let done = control.run("work1","momo_report",json!({"kind":"done","id":"verified","text":"Done","checks":[{"command":"test","passed":true}]}),None).await;
    assert!(!done.is_error, "{}", done.text);
    let list = call(&control, json!({"action":"list"})).await;
    assert_eq!(list["skills"][0]["successes"], 1, "{list}");
    world["tabs"][3]["sessionPath"] = json!(if promote { pending } else { "unrelated" });
    crate::ports::apply_state(control.host.port(), 3, &world.to_string()).unwrap();
    let later = control.run("work1","momo_report",json!({"kind":"done","id":"other","text":"Done","checks":[{"command":"test","passed":false}]}),None).await;
    assert!(!later.is_error, "{}", later.text);
    assert_eq!(
        call(&control, json!({"action":"list"})).await["skills"][0]["uses"],
        1
    );
}

#[tokio::test]
async fn bound_worker_follows_only_a_confirmed_session_promotion() {
    bound_worker_evidence(true, false).await;
}

#[tokio::test]
async fn bound_worker_recovers_its_use_from_disk() {
    bound_worker_evidence(false, true).await;
    bound_worker_evidence(true, true).await;
}

#[tokio::test]
async fn skipped_tests_are_not_a_verified_recovery() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    let item = |args| control.run("bot1", "momo_item", args, None);
    for (i, note) in [
        "PASS: 0 tests passed",
        "PASS: no tests passed",
        "통과: 테스트 통과 안 됨",
        "PASS: tests skipped",
        "PASS: checks not run",
        "PASS: tests failed",
        "통과: 테스트 생략",
    ]
    .iter()
    .enumerate()
    {
        let id = (i + 1).to_string();
        assert!(
            !item(json!({"action":"add","title":"Verify"}))
                .await
                .is_error
        );
        for text in ["FAIL: cache miss", "FIX: rebuild cache", note] {
            assert!(
                !item(json!({"action":"comment","item":id,"text":text}))
                    .await
                    .is_error
            );
        }
        let done = item(json!({"action":"done","item":id})).await;
        assert!(
            !done.is_error && !done.text.contains("verified_pass"),
            "{note} {}",
            done.text
        );
    }
}

#[tokio::test]
async fn private_manual_reasons_never_reach_history_or_archived_patches() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    call(&control, create()).await;
    let secrets = [
        "Authorization: Bearer fixture-value",
        "api_key=fixture-value",
        "/Users/sample/private",
        r"C:\Users\sample\private",
        "Example Person",
    ];
    for reason in secrets {
        let outcome = call(
            &control,
            json!({"action":"record_outcome","name":NAME,"success":false,"reason":reason}),
        )
        .await;
        assert!(!outcome.to_string().contains(reason));
        call(
            &control,
            json!({"action":"patch","name":NAME,"reason":reason,"workaround":"Rebuild the cache."}),
        )
        .await;
        for file in fs::read_dir(root.0.join("skill-history")).unwrap() {
            let data = fs::read_to_string(file.unwrap().path()).unwrap();
            for token in [
                "Authorization",
                "fixture-value",
                "api_key",
                "sample",
                "Example Person",
            ] {
                assert!(!data.contains(token), "{token}");
            }
        }
    }
    let view = call(&control, json!({"action":"view","name":NAME})).await;
    assert_eq!(view["version"], 6);
    assert!(
        view["history"].as_array().unwrap()[1..]
            .iter()
            .all(|rev| rev["reason"] == "[redacted]")
    );
}

fn bundled_packs() -> Vec<(&'static str, std::path::PathBuf)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../resources/momo-builtin");
    [
        "skills",
        "formal",
        "ponytail",
        "pstack",
        "matt",
        "interfaces",
        "ecc",
    ]
    .into_iter()
    .map(|pack| {
        (
            pack,
            if pack == "skills" {
                root.join(pack)
            } else {
                root.join(pack).join("skills")
            },
        )
    })
    .collect()
}

#[tokio::test]
async fn builtin_find_includes_manual_skills_and_pack_names() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    control.set_builtin_packs(bundled_packs);
    let mut hits = vec![];
    for (query, name) in [
        ("ponytail", "ponytail"),
        ("pstack", "poteto-mode"),
        ("poteto-mode", "poteto-mode"),
        ("grilling", "grilling"),
        ("better-ui", "better-ui"),
    ] {
        let reply = control
            .run(
                "bot1",
                "momo_find",
                json!({"query":query,"kinds":["skill"]}),
                None,
            )
            .await;
        assert!(!reply.is_error, "{}", reply.text);
        let result: Value = serde_json::from_str(&reply.text).unwrap();
        hits.push((query, name, result["skill"].clone()));
    }
    for (_, name, rows) in &hits {
        assert!(
            rows.as_array().unwrap().iter().any(|s| s["name"] == *name
                && s["call_hint"] == format!("momo_skill action=view scope=builtin name={name}")),
            "{hits:?}"
        );
    }
}

#[tokio::test]
async fn builtin_view_reads_exact_file_and_never_writes_the_pack() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    control.set_builtin_packs(bundled_packs);
    for (pack, name) in [
        ("ponytail", "ponytail"),
        ("pstack", "poteto-mode"),
        ("matt", "grilling"),
        ("interfaces", "better-ui"),
        ("ecc", "rust-patterns"),
    ] {
        let folder = bundled_packs().into_iter().find(|p| p.0 == pack).unwrap().1;
        let original = fs::read_to_string(folder.join(name).join("SKILL.md")).unwrap();
        for scope in [None, Some("builtin")] {
            let mut args = json!({"action":"view","name":name});
            if let Some(scope) = scope {
                args["scope"] = json!(scope);
            }
            let view = call(&control, args).await;
            assert_eq!(view["scope"], "builtin");
            assert_eq!(view["pack"], pack);
            assert_eq!(view["content"], original);
        }
        for action in ["create", "patch", "delete"] {
            let mut request = json!({"action":action,"name":name,"scope":"builtin","description":"Check","body":"Test","reason":"missing","workaround":"Check"});
            let reply = control.run("bot1", TOOL, request.clone(), None).await;
            assert!(
                reply.is_error && reply.text.contains("read-only"),
                "{action}: {}",
                reply.text
            );
            if action != "create" {
                request.as_object_mut().unwrap().remove("scope");
                let reply = control.run("bot1", TOOL, request, None).await;
                assert!(
                    reply.is_error && reply.text.contains("read-only"),
                    "{action}: {}",
                    reply.text
                );
            }
        }
    }
}

#[tokio::test]
async fn builtin_reference_returns_only_the_named_guide_even_with_a_local_shadow() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), |method, args| match method {
        "args.parse" => Some(crate::agentctl::service::desktop::args::parse(args)),
        _ => approve(method, args),
    })
    .await;
    control.set_builtin_packs(bundled_packs);
    let mut local = create();
    local["name"] = json!("better-interface");
    call(&control, local).await;
    let ordinary = json!({"action":"view","name":"better-interface"});
    assert_eq!(call(&control, ordinary.clone()).await["scope"], "bot");
    let folder = bundled_packs()
        .into_iter()
        .find(|p| p.0 == "interfaces")
        .unwrap()
        .1
        .join("better-interface");
    let mut args = ordinary.clone();
    args["scope"] = json!("builtin");
    let view = call(&control, args.clone()).await;
    assert_eq!(
        view["content"],
        fs::read_to_string(folder.join("SKILL.md")).unwrap()
    );
    assert!(view.get("reference").is_none());
    for name in ["product-context.md", "anti-slop.md", "steering.md"] {
        args["reference"] = json!(name);
        let guide = call(&control, args.clone()).await;
        assert_eq!(guide["scope"], "builtin");
        assert_eq!(guide["pack"], "interfaces");
        assert_eq!(guide["reference"], name);
        assert_eq!(
            guide["content"],
            fs::read_to_string(folder.join("references").join(name)).unwrap()
        );
    }
    for mut denied in [
        ordinary.clone(),
        json!({"action":"view","scope":"bot","name":"better-interface"}),
        json!({"action":"list","scope":"builtin"}),
        json!({"action":"match","scope":"builtin","query":"better-interface"}),
        json!({"action":"delete","scope":"bot","name":"better-interface"}),
        create(),
    ] {
        denied["reference"] = json!("anti-slop.md");
        let reply = control.run("bot1", TOOL, denied.clone(), None).await;
        assert!(reply.is_error, "{denied}");
    }
    assert_eq!(call(&control, ordinary).await["scope"], "bot");
}

#[tokio::test]
async fn builtin_reference_rejects_other_owners_and_paths_even_when_files_exist() {
    let root = Scratch::new();
    let folder = root.0.join("pack/skills");
    let args = json!({"action":"view","scope":"builtin","name":"better-interface","reference":"steering.md"});
    for name in ["better-interface", "better-ui"] {
        let dir = folder.join(name);
        fs::create_dir_all(dir.join("references")).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\n---\nBody"),
        )
        .unwrap();
        fs::write(dir.join("references/steering.md"), "Guide").unwrap();
        fs::write(dir.join("references/extra.md"), "Private").unwrap();
    }
    for pack in ["matt", "interfaces"] {
        let session = Scratch::new();
        let (control, _, _) = ada(&session, Mails::default(), approve).await;
        let folder = folder.clone();
        control.set_builtin_packs(move || vec![(pack, folder.clone())]);
        if pack != "interfaces" {
            assert!(control.run("bot1", TOOL, args.clone(), None).await.is_error);
            continue;
        }
        assert_eq!(call(&control, args.clone()).await["content"], "Guide");
        let mut other = args.clone();
        other["name"] = json!("better-ui");
        assert!(control.run("bot1", TOOL, other, None).await.is_error);
        for name in [
            "",
            "..",
            "../SKILL.md",
            "..\\SKILL.md",
            "extra.md",
            "references/steering.md",
            "/steering.md",
            "C:\\steering.md",
            "./steering.md",
            "steering.md ",
            "STEERING.md",
            "steering.md:stream",
            "steering.md\0",
            "product-context.md",
        ] {
            let mut denied = args.clone();
            denied["reference"] = json!(name);
            let reply = control.run("bot1", TOOL, denied, None).await;
            assert!(
                reply.is_error && !reply.text.contains("Private"),
                "{name:?}"
            );
        }
    }
}

#[tokio::test]
async fn builtin_reference_rechecks_the_file_and_directories_after_discovery() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    let pack = root.0.join("interfaces");
    let folder = pack.join("skills");
    let skill = folder.join("better-interface");
    let refs = skill.join("references");
    let file = refs.join("anti-slop.md");
    fs::create_dir_all(&refs).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: better-interface\n---\nBody",
    )
    .unwrap();
    fs::write(&file, "Guide").unwrap();
    let active = folder.clone();
    control.set_builtin_packs(move || vec![("interfaces", active.clone())]);
    let args = json!({"action":"view","scope":"builtin","name":"better-interface","reference":"anti-slop.md"});
    assert_eq!(call(&control, args.clone()).await["content"], "Guide");
    let denied = || async {
        let reply = control.run("bot1", TOOL, args.clone(), None).await;
        assert!(reply.is_error && !reply.text.contains("Private"));
    };
    let outside = root.0.join("outside");
    fs::write(&file, "Private").unwrap();
    fs::hard_link(&file, &outside).unwrap();
    denied().await;
    fs::remove_file(&outside).unwrap();
    for part in [&file, &refs, &skill, &folder, &pack] {
        fs::rename(part, &outside).unwrap();
        if crate::fs::disk::test_symlink(&outside, part) {
            denied().await;
            crate::disk::tree::unlink(part, &part.symlink_metadata().unwrap()).unwrap();
        }
        fs::rename(&outside, part).unwrap();
    }
    assert_eq!(fs::read_to_string(file).unwrap(), "Private");
}

#[tokio::test]
async fn builtin_hub_and_tools_share_all_seven_packs_but_only_visible_skills_enter_l0() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    control.set_builtin_packs(bundled_packs);
    let hub = |params: Value| {
        control.bots_command(json!({"action":"learning","id":"","device":null,"request":{"op":"skillHub","params":params}}))
    };
    let inventory = hub(json!({"action":"list"})).await.unwrap();
    let rows = inventory["builtins"].as_array().expect("builtins");
    assert_eq!(rows.len(), 215);
    for (pack, count, hidden) in [
        ("skills", 2, 0),
        ("formal", 1, 0),
        ("ponytail", 6, 0),
        ("pstack", 54, 54),
        ("ecc", 125, 124),
        ("matt", 13, 8),
        ("interfaces", 14, 5),
    ] {
        let found = rows.iter().filter(|row| row["pack"] == pack);
        assert_eq!(found.clone().count(), count, "{pack}");
        assert_eq!(
            found.filter(|row| row["hidden"] == true).count(),
            hidden,
            "{pack}"
        );
    }
    assert!(
        rows.iter().any(|r| r["name"] == "ponytail"
            && r["description"].as_str().unwrap().contains("busy human"))
    );
    let request = json!({"scope":"builtin","action":"preview","name":"poteto-mode"});
    let preview = hub(request.clone()).await.unwrap();
    assert!(
        preview["content"]
            .as_str()
            .unwrap()
            .starts_with("# Poteto mode")
    );
    let mut invalid = request;
    invalid["action"] = json!("delete");
    assert!(hub(invalid).await.is_err());
    let list = call(&control, json!({"action":"list","scope":"builtin"})).await;
    let skills = list["skills"].as_array().unwrap();
    assert_eq!(skills.len(), rows.len());
    assert!(
        skills
            .iter()
            .all(|row| row.get("content").is_none() && row.get("location").is_none())
    );
    let owner = &control.host.state().tabs[1];
    for task in [
        "poteto-mode",
        "rust-patterns",
        "Fix Composer Esc bug in the active tab when the session is busy",
        "Fix Composer Esc when streaming in the renderer",
        "Improve tabs.ts performance on renderer IPC updates",
        "일반 UI 수정. session window tab layout",
    ] {
        let note = control.bot_skill_context(owner, task, None).await;
        assert_eq!(AgentControl::routed_skill_names(&note), None, "{task}");
        assert!(note.contains("- Skill ponytail "), "{note}");
        for row in rows.iter().filter(|row| row["hidden"] == true) {
            assert!(
                !note.contains(&format!("- Skill {} ", row["name"].as_str().unwrap())),
                "{task}"
            );
        }
    }
}

#[tokio::test]
async fn builtin_and_user_names_resolve_to_the_most_local_skill() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    control.set_builtin_packs(bundled_packs);
    for scope in ["global", "project", "bot"] {
        let mut args = create();
        args["scope"] = json!(scope);
        args["name"] = json!("ponytail");
        call(&control, args).await;
        let view = call(&control, json!({"action":"view","name":"ponytail"})).await;
        assert_eq!(view["scope"], scope);
        let matched = call(&control, json!({"action":"match","query":"ponytail"})).await;
        assert_eq!(matched["skills"][0]["scope"], scope);
        let builtin = call(
            &control,
            json!({"action":"match","query":"ponytail","scope":"builtin"}),
        )
        .await;
        assert_eq!(builtin["skills"][0]["name"], "ponytail");
    }
}

#[tokio::test]
async fn slash_skill_keeps_the_same_inventory_between_ordinary_turns() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    control.set_builtin_packs(bundled_packs);
    let owner = &control.host.state().tabs[1];
    let (first, len) = control.route_skills(owner, "hello", None, false).await;
    assert_eq!(first.len(), len);
    assert!(first.contains("- Skill wizard ") && first.contains("- Skill ponytail-review "));
    let (routed, routed_len) = control
        .route_skills(owner, "/ponytail-review", None, false)
        .await;
    assert_eq!(
        AgentControl::routed_skill_names(&routed).unwrap(),
        ["ponytail-review"]
    );
    let (_, body) = routed.split_once('\n').unwrap();
    assert_eq!(routed_len, len);
    let (inventory, once) = body.split_at(routed_len);
    assert_eq!(inventory, first);
    assert!(once.contains("Relevant skill excerpt") && once.contains("ponytail-review"));
    let (last, last_len) = control
        .route_skills(owner, "hello again", None, false)
        .await;
    assert_eq!((last, last_len), (first, len));
}

#[tokio::test]
async fn builtin_routing_requires_an_invocation_and_preserves_the_next_disclosure() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    control.set_builtin_packs(bundled_packs);
    let mut failures = Vec::new();
    for (i, prompt) in [
        "Fix the setup wizard button on Windows",
        "Rename research.md to notes.md",
        "Fix ECC memory error reporting",
        "Fix GET /wizard returning 404",
        "Rename /research to /notes",
        "Run /ponytail-review now",
        "Update the skill wizard button label",
        "Rename ./research to ./notes",
        "Move ..\\wizard to .\\dialogs",
        "Move src/wizard to lib/wizard",
        "Inspect /wizard/config and C:\\docs\\research",
        "Check $wizard.md and $research-output",
        "Use $poteto-mode and skill://rust-patterns",
    ]
    .into_iter()
    .enumerate()
    {
        let caller = next_session(&control, 1 + i as u64);
        let note = control.bot_skill_context(&caller, prompt, None).await;
        let unexpected = AgentControl::routed_skill_names(&note);
        let explicit = control
            .bot_skill_context(&caller, "$ponytail-review", None)
            .await;
        let selected = AgentControl::routed_skill_names(&explicit).unwrap_or_default();
        if unexpected.is_some() || selected != ["ponytail-review"] {
            failures.push((prompt, unexpected, selected));
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
    for (i, (prompt, name)) in [
        ("Use skill://wizard", "wizard"),
        ("Run $ponytail-review now", "ponytail-review"),
        ("/ponytail-review", "ponytail-review"),
        ("Use the research skill", "research"),
        ("Invoke skill wizard", "wizard"),
        ("better-ui 스킬을 사용해", "better-ui"),
        ("$ecc를 써줘", "ecc"),
    ]
    .into_iter()
    .enumerate()
    {
        let caller = next_session(&control, 20 + i as u64);
        let note = control.bot_skill_context(&caller, prompt, None).await;
        assert_eq!(
            AgentControl::routed_skill_names(&note).unwrap_or_default(),
            [name],
            "{prompt}"
        );
    }
}

#[tokio::test]
async fn builtin_ponytail_controls_reach_the_bridge_verbatim() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    control.set_builtin_packs(bundled_packs);
    for (i, text) in [
        "stop ponytail",
        "  STOP Ponytail?!  ",
        "normal mode.",
        "/ponytail off",
        "/ponytail lite",
        "/ponytail",
    ]
    .into_iter()
    .enumerate()
    {
        let caller = next_session(&control, 1 + i as u64);
        let note = control
            .stock_skill_note("bot1", &caller.cwd, caller.session_path.as_deref(), text)
            .await;
        assert!(note.is_none(), "stock_skill_note rewrote {text:?}");
        assert!(
            control
                .bot_skill_context(&caller, text, None)
                .await
                .is_empty(),
            "{text:?}"
        );
        let next = control
            .stock_skill_note(
                "bot1",
                &caller.cwd,
                caller.session_path.as_deref(),
                "$ponytail-review",
            )
            .await;
        assert!(next.is_some_and(|n| n.contains("<momo-routed-skills>[\"ponytail-review\"]")));
    }
}

#[tokio::test]
async fn builtin_ponytail_survives_user_and_project_installs() {
    assert_ponytail_available(&[".omp", "ada/.omp"]).await;
}

#[tokio::test]
async fn builtin_ponytail_survives_an_isolated_config_dir() {
    const CONFIG: &str = ".momo/accounts/omp/acc_isolated";
    // Give only this test's process the account environment.
    if std::env::var("PI_CONFIG_DIR").as_deref() != Ok(CONFIG) {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env("PI_CONFIG_DIR", CONFIG)
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
        return;
    }
    assert_ponytail_available(&[CONFIG]).await;
}

#[tokio::test]
async fn builtin_ponytail_survives_an_isolated_session_account() {
    assert_ponytail_available(&["account"]).await;
}

async fn assert_ponytail_available(configs: &[&str]) {
    use crate::accounts::{AddOmpRequest, OmpAddMode, registry_for_dir};
    let mut failures = vec![];
    for &config in configs {
        for enabled in [true, false] {
            let root = Scratch::new();
            let (control, _, _) = ada(&root, Mails::default(), approve).await;
            control.set_builtin_packs(bundled_packs);
            let dir = if config == "account" {
                let profile = root.0.join("profile");
                let registry = registry_for_dir(&profile);
                let account = registry
                    .add_omp(AddOmpRequest {
                        label: "Local test".into(),
                        mode: OmpAddMode::Isolated,
                    })
                    .account
                    .unwrap();
                let env = registry.resolve_session(&account.id).unwrap().isolated_env;
                let mut world = bot_world(&control.host.state().tabs[1].cwd);
                world["prefsFile"] = json!(profile.join("prefs.json"));
                world["tabs"][1]["sessionPath"] = json!(
                    Path::new(&env["PI_CODING_AGENT_DIR"]).join("sessions/project/test.jsonl")
                );
                crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
                root.0.join(&env["PI_CONFIG_DIR"])
            } else {
                root.0.join(config)
            };
            let registry = dir.join("plugins/installed_plugins.json");
            fs::create_dir_all(registry.parent().unwrap()).unwrap();
            fs::write(
                registry,
                json!({"version":2,"plugins":{"ponytail@ponytail":[{"enabled":enabled,"version":"1.0.0"}]}}).to_string(),
            )
            .unwrap();
            let missing = missing_ponytail_surfaces(&control).await;
            if !missing.is_empty() {
                failures.push((config, enabled, missing));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "(config, enabled, missing): {failures:?}"
    );
}

async fn missing_ponytail_surfaces(control: &AgentControl) -> Vec<&'static str> {
    let owner = &control.host.state().tabs[1];
    let hub = |params: Value| {
        control.bots_command(json!({"action":"learning","id":"","device":null,"request":{"op":"skillHub","params":params}}))
    };
    let inventory = hub(json!({"action":"list","cwd":owner.cwd})).await.unwrap();
    let preview =
        hub(json!({"action":"preview","scope":"builtin","name":"ponytail","cwd":owner.cwd})).await;
    let list = call(control, json!({"action":"list","scope":"builtin"})).await;
    let matched = call(control, json!({"action":"match","query":"ponytail"})).await;
    let search = control
        .run("bot1", "momo_find", json!({"query":"ponytail"}), None)
        .await;
    let found: Value = serde_json::from_str(&search.text).unwrap();
    let (plan, failed) = run_ptc(
        control,
        "bot1",
        json!({"steps":[
            {"id":"find","tool":"momo_find","args":{"query":"ponytail","kinds":["skill"]}}
        ],"select":["find/skill"]}),
    )
    .await;
    let view = control
        .run(
            "bot1",
            TOOL,
            json!({"action":"view","name":"ponytail"}),
            None,
        )
        .await;
    let note = control
        .bot_skill_context(owner, "$ponytail-review", None)
        .await;
    let complete = |rows: &Value| {
        let mut names: Vec<_> = rows
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["pack"] == "ponytail" && s["scope"] == "builtin")
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        names
            == [
                "ponytail",
                "ponytail-audit",
                "ponytail-debt",
                "ponytail-gain",
                "ponytail-help",
                "ponytail-review",
            ]
    };
    [
        ("settings", complete(&inventory["builtins"])),
        ("list", complete(&list["skills"])),
        ("match", complete(&matched["skills"])),
        ("find", !search.is_error && complete(&found["skill"])),
        ("ptc", !failed && complete(&plan["selected"]["find/skill"])),
        (
            "view",
            !view.is_error
                && serde_json::from_str::<Value>(&view.text).unwrap()["scope"] == "builtin",
        ),
        (
            "preview",
            preview.is_ok_and(|p| p["content"].as_str().unwrap().contains("# Ponytail")),
        ),
        ("index", note.contains("- Skill ponytail ")),
        (
            "route",
            AgentControl::routed_skill_names(&note).unwrap_or_default() == ["ponytail-review"],
        ),
    ]
    .into_iter()
    .filter_map(|(name, ok)| (!ok).then_some(name))
    .collect()
}

#[tokio::test]
async fn skill_ledger_resumes_after_item_commit_and_expires_before_patching() {
    let root = Scratch::new();
    let files = kept_files(&root);
    let (control, _, bot) = ada_in(&root, &files, Mails::default(), approve).await;
    let mut world = bot_world(&control.host.state().tabs[1].cwd);
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    call(&control, create()).await;
    for args in [
        json!({"action":"add","title":"Verify release"}),
        json!({"action":"link","item":"1","session":"work1"}),
    ] {
        let result = control.run("bot1", "momo_item", args, None).await;
        assert!(!result.is_error, "{}", result.text);
    }
    let state = control.host.state();
    let worker = &state.tabs[3];
    let checks = |passed: bool| {
        serde_json::from_value::<Vec<crate::agentctl::service::types::ReportCheck>>(
            json!([{"command":"test","passed":passed},{"command":"lint","passed":true}]),
        )
        .unwrap()
    };
    control
        .item_worker_report(worker, "done", "Old", "before", Some(&checks(false)))
        .await
        .unwrap();
    let (brief, _) = control
        .worker_skills(&state.tabs[1], worker, &[NAME.into()])
        .await;
    assert!(brief.contains("Check logs"), "{brief}");
    control
        .item_worker_report(worker, "done", "Verified", "one", Some(&checks(true)))
        .await
        .unwrap();
    // No live delivery. The first turn after restart must consume only "one".
    drop(control);
    for round in 0..2 {
        let (control, _) = rig_files(
            world.clone(),
            Caps::default(),
            &files,
            bots_main(Mails::default(), approve),
        );
        control.bot_skill_context(worker, NAME, None).await;
        let view = call(&control, json!({"action":"view","name":NAME})).await;
        assert_eq!(view["successes"], 1, "{view}");
        assert_eq!(view["failures"], round);
        assert_eq!(
            view["evidence"],
            if round == 0 { "passed" } else { "failed" }
        );
        let inventory = || control.skill_hub(json!({"action":"list"}));
        if round == 0 {
            control
                .item_worker_report(worker, "done", "Failed", "two", Some(&checks(false)))
                .await
                .unwrap();
            // Only the in-memory fate journal knows about this deletion.
            let session = control.fated(worker, None);
            control.fates().closed(session.clone(), "user");
            assert_eq!(
                inventory().await.unwrap()["skills"][0]["evidence"],
                "passed"
            );
            control.fates().deleted(session, "user", None);
            assert_eq!(inventory().await.unwrap()["skills"][0]["evidence"], "stale");
            continue;
        }
        let id = control.items().find(&bot, "1").unwrap().unwrap().id.clone();
        control
            .items()
            .change(&id, |item| {
                item.done_means = Some("Different checks".into());
                item.expire_evidence();
            })
            .unwrap();
        assert_eq!(inventory().await.unwrap()["skills"][0]["evidence"], "stale");
        let path = root.0.join("Ada/skills/release-check/SKILL.md");
        let before = fs::read(&path).unwrap();
        let patch =
            json!({"action":"patch","name":NAME,"version":1,"reason":"test","workaround":"Retry."});
        assert!(control.run("bot1", TOOL, patch, None).await.is_error);
        control.bot_skill_context(worker, NAME, None).await;
        let view = call(&control, json!({"action":"view","name":NAME})).await;
        assert_eq!(view["evidence"], "stale");
        assert_eq!(view["uses"], 2);
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[tokio::test]
async fn patch_rechecks_manual_edits_mtime_deleted_skills_and_session_before_publish() {
    use std::time::{Duration, UNIX_EPOCH};
    for change in ["manual", "mtime", "delete", "session", "project"] {
        let root = Scratch::new();
        let dir = root.0.join("Ada");
        let path = dir.join(".momo/skills/release-check/SKILL.md");
        let other = root.0.join("other");
        fs::create_dir(&other).unwrap();
        let edit = path.clone();
        let replacement = other.clone();
        let current = Arc::new(Mutex::new(None::<AgentControl>));
        let receiver = current.clone();
        let (control, _, _) = ada(&root, Mails::default(), move |method, args| {
            if method == "confirm"
                && let Some(control) = receiver.lock().unwrap().as_ref()
            {
                match change {
                    "manual" => fs::write(&edit, "Owner rule").unwrap(),
                    "mtime" => fs::File::options()
                        .write(true)
                        .open(&edit)
                        .unwrap()
                        .set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000))
                        .unwrap(),
                    "delete" => fs::remove_file(&edit).unwrap(),
                    _ => {
                        let mut world = bot_world(&control.host.state().tabs[1].cwd);
                        if change == "session" {
                            world["deleted"] = json!({"byPath":[{"path":"/s/bot.jsonl","at":1}]});
                        } else {
                            world["tabs"][1]["cwd"] = json!(replacement);
                        }
                        crate::ports::apply_state(control.host.port(), 1, &world.to_string())
                            .unwrap();
                    }
                }
            }
            approve(method, args)
        })
        .await;
        let mut skill = create();
        skill["scope"] = json!("project");
        call(&control, skill).await;
        let original = fs::read_to_string(&path).unwrap();
        *current.lock().unwrap() = Some(control.clone());
        let reply=control.run("bot1",TOOL,json!({"action":"patch","scope":"project","name":NAME,"reason":"test","workaround":"Retry."}),None).await;
        current.lock().unwrap().take();
        assert!(reply.is_error, "{change}: {}", reply.text);
        assert!(!other.join(".momo").exists());
        if change == "delete" {
            assert!(!path.exists());
        } else {
            assert_eq!(
                fs::read_to_string(path).unwrap(),
                if change == "manual" {
                    "Owner rule"
                } else {
                    &original
                }
            );
        }
    }
}

#[tokio::test]
async fn ledger_verdict_wins_over_mail_and_rollback_names_both_revisions() {
    let root = Scratch::new();
    let (control, _, bot) = ada(&root, Mails::default(), approve).await;
    call(&control, create()).await;
    let folder = control.host.state().tabs[1].cwd.clone();
    for i in 1..=4 {
        let mut world = bot_world(&folder);
        world["fullEnabled"] = json!(true);
        world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
        world["tabs"][3]["sessionPath"] = json!(format!("/s/worker-{i}.jsonl"));
        crate::ports::apply_state(control.host.port(), i, &world.to_string()).unwrap();
        for args in [
            json!({"action":"add","title":format!("Release {i}")}),
            json!({"action":"link","item":i.to_string(),"session":"work1"}),
        ] {
            let result = control.run("bot1", "momo_item", args, None).await;
            assert!(!result.is_error, "{}", result.text);
        }
        let state = control.host.state();
        let worker = &state.tabs[3];
        let (brief, _) = control
            .worker_skills(&state.tabs[1], worker, &[NAME.into()])
            .await;
        assert!(brief.contains("Check logs"), "{brief}");
        let passed = i <= 2;
        let report = format!("report-{i}");
        let checks = serde_json::from_value::<Vec<crate::agentctl::service::types::ReportCheck>>(
            json!([{"command":"test","passed":passed}]),
        )
        .unwrap();
        control
            .item_worker_report(worker, "done", "Check", &report, Some(&checks))
            .await
            .unwrap();
        control
            .skill_evidence(worker, format!("report:{report}"), !passed)
            .await;
        if i == 2 {
            call(&control,json!({"action":"patch","name":NAME,"version":1,"reason":"test","workaround":"Retry."})).await;
        }
    }
    let response = control
        .bots_command(json!({"action":"learning","id":bot,"device":null,"request":{"op":"skills"}}))
        .await
        .unwrap();
    let row = &response["skills"][0];
    assert_eq!(row["uses"], 4, "{response}");
    assert_eq!(row["successes"], 2);
    assert_eq!(
        row["patches"],
        json!([
            {"version":3,"fromVersion":2,"restoredVersion":1,"evidence":"failed"},
            {"version":2,"fromVersion":1,"evidence":"passed"}
        ])
    );
}

#[tokio::test]
async fn a_view_cannot_patch_a_recreated_skill_with_the_same_bytes_and_version() {
    let root = Scratch::new();
    let (control, _, _) = ada(&root, Mails::default(), approve).await;
    call(&control, create()).await;
    call(&control, json!({"action":"view","name":NAME})).await;
    call(&control, json!({"action":"delete","name":NAME})).await;
    call(&control, create()).await;
    let patch =
        json!({"action":"patch","name":NAME,"version":1,"reason":"test","workaround":"Retry."});
    assert!(
        control
            .run("bot1", TOOL, patch.clone(), None)
            .await
            .is_error
    );
    assert_eq!(
        call(&control, json!({"action":"view","name":NAME})).await["version"],
        1
    );
    assert_eq!(call(&control, patch).await["version"], 2);
}
