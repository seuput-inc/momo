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
