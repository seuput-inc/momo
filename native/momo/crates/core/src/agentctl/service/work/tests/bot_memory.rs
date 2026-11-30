//! A bot's memory kept by code (`work/bot_memory.rs`): the journal and where each line came from, a tidy-up applied
//! by the core, the re-add guard against an older chat and the owner's own restore, and a restart in the middle of a
//! tidy-up.

use super::*;

/// What the fake bridge says of a bot chat's last turn (`BotChatFacts.lastTurn`), by tab.
type Turns = Arc<Mutex<std::collections::HashMap<String, Value>>>;

fn turns_main(turns: &Turns) -> impl Fn(&str, &Value) -> Option<Value> + Send + 'static {
    let turns = turns.clone();
    move |method, args| {
        (method == "command" && args["command"]["type"] == "agent_control_bot").then(|| {
            let tab = args["tabId"].as_str().unwrap_or("");
            let mut data =
                json!({ "changed": false, "ownerTurns": 1, "streaming": false, "kickoff": "none" });
            if let Some(turn) = turns.lock().unwrap().get(tab) {
                data["lastTurn"] = turn.clone();
            }
            json!({ "success": true, "data": data })
        })
    }
}

/// Ada's chats: `bot1` (home) and `old1`, an older chat of hers; `runs` are their last finished turns.
fn chats(folder: &str, runs: [u64; 2]) -> Value {
    let mut world = bot_world(folder);
    world["tabs"].as_array_mut().unwrap().push(tab(
        "old1",
        json!({ "title": "Old chat", "cwd": folder, "sessionPath": "/s/old.jsonl" }),
    ));
    world["windowOf"]["old1"] = json!("w");
    for (at, run) in [("bot1", runs[0]), ("old1", runs[1])] {
        if run > 0 {
            let tabs = world["tabs"].as_array_mut().unwrap();
            let row = tabs.iter_mut().find(|row| row["tabId"] == at).unwrap();
            row["lastRun"] = json!({ "id": run, "stopReason": "stop" });
        }
    }
    world
}

fn show(control: &AgentControl, folder: &str, version: u64, runs: [u64; 2]) {
    crate::ports::apply_state(
        control.host.port(),
        version,
        &chats(folder, runs).to_string(),
    )
    .unwrap();
}

fn memory(folder: &str) -> String {
    std::fs::read_to_string(Path::new(folder).join("MEMORY.md")).unwrap()
}

fn archive(folder: &str) -> String {
    std::fs::read_to_string(Path::new(folder).join("memory/archive.md")).unwrap_or_default()
}

fn history(control: &AgentControl, bot: &str) -> Vec<Value> {
    control
        .items()
        .memory_history(bot, 0.0)
        .unwrap()
        .into_iter()
        .map(|row| serde_json::to_value(row).unwrap())
        .collect()
}

async fn owner_writes(control: &AgentControl, bot: &str, text: &str) {
    let saved = control
        .bots_command(json!({ "action": "file", "id": bot, "file": "MEMORY.md", "content": text }))
        .await
        .unwrap();
    assert_eq!(saved["content"], text);
}

async fn tidy(
    control: &AgentControl,
    changes: Value,
) -> crate::agentctl::service::types::ToolOutcome {
    control
        .run(
            "bot1",
            "momo_bot",
            json!({ "action": "memory_tidy", "changes": changes }),
            None,
        )
        .await
}

const STAGING: &str = "- Staging is at old-host";

#[tokio::test]
async fn a_tidied_line_an_older_chat_writes_back_is_kept_out_unless_the_owner_asks_for_it() {
    let root = Scratch::new();
    let turns = Turns::default();
    let (control, _, bot) = ada_in(
        &root,
        &kept_files(&root),
        Mails::default(),
        turns_main(&turns),
    )
    .await;
    let folder = control.bot_named("Ada").unwrap().folder;
    show(&control, &folder, 1, [0, 0]);

    // The owner's memory, with a repeated line.
    let start = format!(
        "{STAGING}\n- Deploys go out on Fridays\n- Deploys go out on Fridays\n- Tea at 3\n"
    );
    owner_writes(&control, &bot, &start).await;

    // The upkeep run asks for one archive; the core writes everything and merges the repeat itself.
    let tidied = tidy(&control, json!([{ "op": "archive", "line": STAGING }])).await;
    assert!(!tidied.is_error, "{}", tidied.text);
    assert_eq!(memory(&folder), "- Deploys go out on Fridays\n- Tea at 3\n");
    assert!(archive(&folder).contains(&format!("{STAGING} · archived ")));
    let listed = control
        .bots_command(json!({ "action": "file", "id": bot, "file": "MEMORY.md" }))
        .await
        .unwrap();
    let copies: Vec<&str> = listed["history"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(copies.len(), 2, "{copies:?}");
    let changes = std::fs::read_to_string(
        Path::new(&folder).join("memory/history").join(
            copies
                .iter()
                .find(|name| name.ends_with(".changes.md"))
                .unwrap(),
        ),
    )
    .unwrap();
    assert!(
        changes.contains(&format!("Archived: {STAGING}")),
        "{changes}"
    );
    assert!(
        changes.contains("Merged: - Deploys go out on Fridays (repeated)"),
        "{changes}"
    );
    assert!(
        tidy(
            &control,
            json!([{ "op": "archive", "line": "- not there" }])
        )
        .await
        .is_error
    );

    // An older chat rewrites MEMORY.md from what it read before the tidy-up, on a message from another session.
    std::fs::write(
        Path::new(&folder).join("MEMORY.md"),
        format!(
            "{STAGING}\n- Deploys go out on Fridays\n- Tea at 3\n- The CI runner is macos-15\n"
        ),
    )
    .unwrap();
    turns.lock().unwrap().insert(
        "old1".into(),
        json!({ "owner": false, "text": "", "from": "Sender" }),
    );
    show(&control, &folder, 2, [0, 1]);
    control.bots_tick().await;
    assert_eq!(
        memory(&folder),
        "- Deploys go out on Fridays\n- Tea at 3\n- The CI runner is macos-15\n",
        "the moved line is kept out, the new one stays"
    );
    assert!(archive(&folder).contains(&format!("{STAGING} · kept out ")));
    let rows = history(&control, &bot);
    let chat = rows.iter().find(|row| row["by"]["kind"] == "chat").unwrap();
    assert_eq!(chat["by"]["session"], "/s/old.jsonl");
    assert_eq!(chat["by"]["source"], "Sender");
    assert_eq!(
        chat["added"],
        json!([STAGING, "- The CI runner is macos-15"])
    );
    let guard = rows
        .iter()
        .find(|row| row["by"]["kind"] == "guard")
        .unwrap();
    assert_eq!(guard["removed"], json!([STAGING]));

    // The owner asks for it back in the home chat, in their own words: it stays.
    std::fs::write(
        Path::new(&folder).join("MEMORY.md"),
        format!("{}{STAGING}\n", memory(&folder)),
    )
    .unwrap();
    turns.lock().unwrap().insert(
        "bot1".into(),
        json!({ "owner": true, "text": "Remember again that staging is at old-host, we moved back." }),
    );
    show(&control, &folder, 3, [1, 1]);
    control.bots_tick().await;
    assert!(
        memory(&folder).ends_with(&format!("{STAGING}\n")),
        "{}",
        memory(&folder)
    );
    let rows = history(&control, &bot);
    let restored = rows.last().unwrap();
    assert_eq!(restored["by"]["kind"], "chat");
    assert_eq!(restored["by"]["session"], "/s/bot.jsonl");
    assert!(
        restored["by"].get("source").is_none(),
        "the owner's own words: {restored}"
    );
    assert_eq!(restored["added"], json!([STAGING]));

    // Another tidy-up moves it again; the owner puts it back on the Bots page (an Undo): never guarded.
    assert!(
        !tidy(&control, json!([{ "op": "archive", "line": STAGING }]))
            .await
            .is_error
    );
    let mut undone = memory(&folder);
    undone.push_str(STAGING);
    undone.push('\n');
    owner_writes(&control, &bot, &undone).await;
    show(&control, &folder, 4, [1, 1]);
    control.bots_tick().await;
    assert_eq!(memory(&folder), undone);
    let journal = control
        .bots_command(json!({ "action": "memoryHistory", "id": bot }))
        .await
        .unwrap();
    let newest = &journal["history"][0];
    assert_eq!(newest["by"]["kind"], "owner");
    assert_eq!(newest["added"], json!([STAGING]));
}

#[tokio::test]
async fn a_tidy_up_cut_off_by_a_restart_finishes_once_on_the_next_start() {
    let root = Scratch::new();
    let files = kept_files(&root);
    let (control, _, bot) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let folder = control.bot_named("Ada").unwrap().folder;
    let start = format!("{STAGING}\n- Tea at 3\n- The repo is o/r\n");
    owner_writes(&control, &bot, &start).await;

    // The app quits after the copy and the archive were written, before the change list and MEMORY.md.
    control.mem().memory_tidy_cut = Some(2);
    let cut = tidy(
        &control,
        json!([{ "op": "archive", "line": STAGING }, { "op": "file", "line": "- The repo is o/r", "topic": "repos" }]),
    )
    .await;
    assert!(cut.is_error, "{}", cut.text);
    assert_eq!(memory(&folder), start, "MEMORY.md is written last");
    assert!(control.items().memory_tidy(&bot).unwrap().is_some());
    drop(control);

    let (control, _) = rig_files(
        bot_world(&folder),
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    );
    control.bots_tick().await;
    assert_eq!(memory(&folder), "- Tea at 3\n");
    assert_eq!(
        archive(&folder).matches(STAGING).count(),
        1,
        "{}",
        archive(&folder)
    );
    let repos = std::fs::read_to_string(Path::new(&folder).join("memory/repos.md")).unwrap();
    assert_eq!(repos.matches("- The repo is o/r").count(), 1, "{repos}");
    assert!(control.items().memory_tidy(&bot).unwrap().is_none());
    let tidies = |control: &AgentControl| {
        history(control, &bot)
            .into_iter()
            .filter(|row| row["by"]["kind"] == "tidy")
            .count()
    };
    assert_eq!(tidies(&control), 1);
    let listed = control
        .bots_command(json!({ "action": "file", "id": bot, "file": "MEMORY.md" }))
        .await
        .unwrap();
    assert!(
        listed["history"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name.as_str().unwrap().ends_with(".changes.md"))
    );

    // Another start finds nothing left to do.
    control.finish_memory_tidies();
    control.bots_tick().await;
    assert_eq!(memory(&folder), "- Tea at 3\n");
    assert_eq!(archive(&folder).matches(STAGING).count(), 1);
    assert_eq!(tidies(&control), 1);
}
