//! A bot's memory kept by code (`work/bot_memory.rs`), each case from the wave-1 review's repro: the journal and
//! where each line came from, masked; a tidy-up applied by the core with Orca's checks; the re-add guard against an
//! older chat and the owner's own restore; a quit in the middle of a tidy-up; concurrent edits, unreadable and linked
//! files, permission bits, several writers and a guard that could not write.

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

fn read(folder: &str, rel: &str) -> String {
    std::fs::read_to_string(Path::new(folder).join(rel)).unwrap_or_default()
}

fn write(folder: &str, rel: &str, text: &str) {
    let path = Path::new(folder).join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// The history oldest first, as the owner's journal reads it.
async fn history(control: &AgentControl, bot: &str) -> Vec<Value> {
    let mut rows = control
        .bots_command(json!({ "action": "memoryHistory", "id": bot }))
        .await
        .unwrap()["history"]
        .as_array()
        .unwrap()
        .clone();
    rows.reverse();
    rows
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

/// Drops `control` once no background pass still holds it, as a quit does (its items store is let go).
async fn quit(control: AgentControl) {
    for _ in 0..10_000 {
        if Arc::strong_count(&control.0) == 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    drop(control);
}

const STAGING: &str = "- 2026-11-01 Staging is at old-host";

async fn ada_with_memory(
    root: &Scratch,
    turns: &Turns,
    text: &str,
) -> (AgentControl, String, String) {
    let (control, _, bot) =
        ada_in(root, &kept_files(root), Mails::default(), turns_main(turns)).await;
    let folder = control.bot_named("Ada").unwrap().folder;
    show(&control, &folder, 1, [0, 0]);
    owner_writes(&control, &bot, text).await;
    (control, bot, folder)
}

#[tokio::test]
async fn a_tidied_line_an_older_chat_writes_back_is_kept_out_unless_the_owner_asks_for_it() {
    let root = Scratch::new();
    let turns = Turns::default();
    let start = format!(
        "{STAGING}\n- 2026-11-02 Deploys go out on Fridays\n- 2026-11-03 Tea at 3\n- 2026-11-04 The repo is o/r\n"
    );
    let (control, bot, folder) = ada_with_memory(&root, &turns, &start).await;

    let tidied = tidy(&control, json!([{ "op": "archive", "line": STAGING }])).await;
    assert!(!tidied.is_error, "{}", tidied.text);
    assert!(!read(&folder, "MEMORY.md").contains("Staging"));
    assert!(read(&folder, "memory/archive.md").contains(&format!("{STAGING} · archived ")));
    // What a tidy-up keeps is its history row, as Orca keeps it: no copy of MEMORY.md, no dated file.
    assert!(!Path::new(&folder).join("memory/history").exists());
    let rows = history(&control, &bot).await;
    let tidy_row = rows.iter().find(|row| row["by"]["kind"] == "tidy").unwrap();
    assert_eq!(tidy_row["removed"], json!([STAGING]));
    assert_eq!(tidy_row["anchors"], json!([""]), "it was the first line");
    assert_eq!(tidy_row["notes"], json!([format!("Archived: {STAGING}")]));

    // An older chat rewrites MEMORY.md from what it read before, on another session's message.
    write(
        &folder,
        "MEMORY.md",
        &format!("{start}- 2026-11-05 The CI runner is macos-15\n"),
    );
    turns.lock().unwrap().insert(
        "old1".into(),
        json!({ "owner": false, "text": "", "from": "Sender", "wroteMemory": true }),
    );
    show(&control, &folder, 2, [0, 1]);
    control.bots_tick().await;
    let memory = read(&folder, "MEMORY.md");
    assert!(!memory.contains("Staging"), "kept out: {memory}");
    assert!(memory.contains("macos-15"), "the new line stays: {memory}");
    assert_eq!(
        read(&folder, "memory/archive.md")
            .matches("Staging is at old-host")
            .count(),
        1,
        "filed once"
    );
    let rows = history(&control, &bot).await;
    let chat = rows
        .iter()
        .rev()
        .find(|row| row["by"]["kind"] == "chat")
        .unwrap();
    assert_eq!(chat["by"]["session"], "/s/old.jsonl");
    assert_eq!(chat["by"]["source"], "Sender");
    let guard = rows
        .iter()
        .rev()
        .find(|row| row["by"]["kind"] == "guard")
        .unwrap();
    assert_eq!(guard["removed"], json!([STAGING]));

    // The owner asks for it back in the home chat, in their own words: it stays.
    write(
        &folder,
        "MEMORY.md",
        &format!("{}{STAGING}\n", read(&folder, "MEMORY.md")),
    );
    turns.lock().unwrap().insert(
        "bot1".into(),
        json!({ "owner": true, "text": "Remember again that staging is at old-host, we moved back.", "wroteMemory": true }),
    );
    show(&control, &folder, 3, [1, 1]);
    control.bots_tick().await;
    assert!(read(&folder, "MEMORY.md").ends_with(&format!("{STAGING}\n")));
    let restored = history(&control, &bot).await.pop().unwrap();
    assert_eq!(restored["by"]["kind"], "chat");
    assert!(restored["by"].get("source").is_none(), "{restored}");
}

/// Re-review B6: while a bot chat runs a turn that does not touch MEMORY.md, the owner restores a tidied line in an
/// outside editor. Nothing says the chat wrote it, so the line stays and the change is recorded as it came.
#[tokio::test]
async fn an_owners_outside_edit_during_a_turn_that_did_not_write_memory_stays() {
    let root = Scratch::new();
    let turns = Turns::default();
    let start = format!(
        "{STAGING}\n- 2026-11-02 Deploys go out on Fridays\n- 2026-11-03 Tea at 3\n- 2026-11-04 The repo is o/r\n"
    );
    let (control, _bot, folder) = ada_with_memory(&root, &turns, &start).await;
    assert!(
        !tidy(&control, json!([{ "op": "archive", "line": STAGING }]))
            .await
            .is_error
    );
    assert!(!read(&folder, "MEMORY.md").contains("Staging"));
    write(
        &folder,
        "MEMORY.md",
        &format!("{}{STAGING}\n", read(&folder, "MEMORY.md")),
    );
    turns.lock().unwrap().insert(
        "bot1".into(),
        json!({ "owner": true, "text": "What is the weather like?" }),
    );
    show(&control, &folder, 2, [1, 0]);
    control.bots_tick().await;
    let memory = read(&folder, "MEMORY.md");
    assert!(
        memory.contains("Staging"),
        "the owner's line stays: {memory}"
    );
    assert_eq!(
        read(&folder, "memory/archive.md")
            .matches("Staging is at old-host")
            .count(),
        1,
        "not archived again"
    );
}

#[tokio::test]
async fn several_chats_ending_together_take_nothing_out_and_a_deleted_file_is_a_change() {
    let root = Scratch::new();
    let turns = Turns::default();
    let start = format!("{STAGING}\n- 2026-11-02 b\n- 2026-11-03 c\n- 2026-11-04 d\n");
    let (control, bot, folder) = ada_with_memory(&root, &turns, &start).await;
    assert!(
        !tidy(&control, json!([{ "op": "archive", "line": STAGING }]))
            .await
            .is_error
    );
    // Both chats end in one pass: which of them (or the owner, outside) put the line back is not known, so it stays.
    write(&folder, "MEMORY.md", &start);
    turns.lock().unwrap().insert(
        "bot1".into(),
        json!({ "owner": true, "text": "Remember again that staging is at old-host", "wroteMemory": true }),
    );
    show(&control, &folder, 2, [1, 1]);
    control.bots_tick().await;
    assert!(read(&folder, "MEMORY.md").contains("Staging"));
    let rows = history(&control, &bot).await;
    let chat = rows
        .iter()
        .rev()
        .find(|row| row["by"]["kind"] == "chat")
        .unwrap();
    assert_eq!(chat["by"]["source"], "2 chats whose turns ended together");
    // The file deleted outside Momo: its lines' removal is recorded.
    std::fs::remove_file(Path::new(&folder).join("MEMORY.md")).unwrap();
    control.bots_tick().await;
    let last = history(&control, &bot).await.pop().unwrap();
    assert_eq!(last["by"]["kind"], "outside");
    assert_eq!(last["removed"].as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn the_history_masks_credentials_and_the_data_folder_holds_no_copy_of_a_file() {
    let root = Scratch::new();
    let turns = Turns::default();
    let (control, bot, folder) = ada_with_memory(&root, &turns, "- 2026-11-01 keep\n").await;
    // A line written outside Momo before this launch saw the file: it must not reach the data folder.
    quit(control).await;
    write(
        &folder,
        "MEMORY.md",
        "- 2026-11-01 keep\n- 2026-11-02 zebra-untouched-77\n",
    );
    let (control, _) = rig_files(
        chats(&folder, [0, 0]),
        Caps::default(),
        &kept_files(&root),
        bots_main(Mails::default(), turns_main(&turns)),
    );
    control.bots_tick().await;
    owner_writes(
        &control,
        &bot,
        "- 2026-11-01 keep\n- 2026-11-02 zebra-untouched-77\n- db password=hunter2\n- 2026-11-03 old\n- 2026-11-04 x\n- 2026-11-05 y\n",
    )
    .await;
    let rows = history(&control, &bot).await;
    let last = rows.last().unwrap();
    assert_eq!(last["added"][0], "- db password=[redacted]");
    assert_eq!(last["undoable"], false);
    assert!(
        !tidy(
            &control,
            json!([{ "op": "archive", "line": "- 2026-11-03 old" }])
        )
        .await
        .is_error
    );
    let db = std::fs::read(root.0.join("items.sqlite3")).unwrap();
    let text = String::from_utf8_lossy(&db);
    assert!(!text.contains("hunter2"));
    assert!(
        !text.contains("zebra-untouched-77"),
        "a raw copy of MEMORY.md is in the data folder"
    );
}

#[tokio::test]
async fn a_tidy_up_cut_off_by_a_quit_loses_no_line_and_the_next_run_files_it_once() {
    let root = Scratch::new();
    let files = kept_files(&root);
    let turns = Turns::default();
    let start =
        format!("{STAGING}\n- 2026-11-02 Tea at 3\n- 2026-11-03 The repo is o/r\n- 2026-11-04 d\n");
    let (control, bot, folder) = ada_with_memory(&root, &turns, &start).await;
    let changes = json!([
        { "op": "file", "line": "- 2026-11-03 The repo is o/r", "topic": "repos" },
        { "op": "archive", "line": STAGING }
    ]);
    // The app quits after the topic file was written, before the archive and MEMORY.md.
    control.mem().memory_tidy_cut = Some(1);
    assert!(tidy(&control, changes.clone()).await.is_error);
    assert_eq!(
        read(&folder, "MEMORY.md"),
        start,
        "MEMORY.md is written last: nothing lost"
    );
    assert_eq!(
        read(&folder, "memory/repos.md")
            .matches("The repo is o/r")
            .count(),
        1
    );
    quit(control).await;

    let (control, _) = rig_files(
        chats(&folder, [0, 0]),
        Caps::default(),
        &files,
        bots_main(Mails::default(), turns_main(&turns)),
    );
    control.bots_tick().await;
    assert_eq!(
        read(&folder, "MEMORY.md"),
        start,
        "a start writes nothing of its own"
    );
    // The next run finishes it: the topic line is not filed twice.
    let again = tidy(&control, changes).await;
    assert!(!again.is_error, "{}", again.text);
    assert_eq!(
        read(&folder, "MEMORY.md"),
        "- 2026-11-02 Tea at 3\n- 2026-11-04 d\n"
    );
    assert_eq!(
        read(&folder, "memory/repos.md")
            .matches("The repo is o/r")
            .count(),
        1
    );
    assert_eq!(
        read(&folder, "memory/archive.md")
            .matches("Staging")
            .count(),
        1
    );
    let tidies = history(&control, &bot)
        .await
        .into_iter()
        .filter(|row| row["by"]["kind"] == "tidy")
        .count();
    assert_eq!(tidies, 1);
}

#[tokio::test]
async fn a_tidy_up_keeps_an_edit_made_while_it_ran_and_restores_no_archive_line_the_owner_deleted()
{
    let root = Scratch::new();
    let turns = Turns::default();
    let start = format!("{STAGING}\n- 2026-11-02 Tea at 3\n- 2026-11-03 c\n- 2026-11-04 d\n");
    let (control, _, folder) = ada_with_memory(&root, &turns, &start).await;
    // The owner deletes an old archive line; then, while the tidy-up runs, saves a new fact.
    write(
        &folder,
        "memory/archive.md",
        "# Archive\n\n- an old archived line · archived 2026-10-01\n",
    );
    write(&folder, "memory/archive.md", "# Archive\n\n");
    let edited = format!("{start}- 2026-11-05 saved meanwhile\n");
    control.mem().memory_tidy_race = Some((Path::new(&folder).join("MEMORY.md"), edited));
    let tidied = tidy(&control, json!([{ "op": "archive", "line": STAGING }])).await;
    assert!(!tidied.is_error, "{}", tidied.text);
    let memory = read(&folder, "MEMORY.md");
    assert!(
        memory.contains("saved meanwhile"),
        "the edit made meanwhile stays: {memory}"
    );
    assert!(!memory.contains("Staging"));
    let archive = read(&folder, "memory/archive.md");
    assert!(!archive.contains("an old archived line"), "{archive}");
    assert_eq!(archive.matches("Staging").count(), 1);
}

#[tokio::test]
async fn a_tidy_up_changes_no_owner_rule_no_fenced_line_and_no_file_it_cannot_read_or_that_is_a_link()
 {
    let root = Scratch::new();
    let turns = Turns::default();
    let start = "- Never deploy on Fridays\n- 2026-11-02 a\n- 2026-11-03 b\n- 2026-11-04 c\n```\n- 2026-11-02 a\n```\n";
    let (control, _, folder) = ada_with_memory(&root, &turns, start).await;
    // The owner's rule is skipped; an empty request deletes nothing in the fence.
    let rule = tidy(
        &control,
        json!([{ "op": "archive", "line": "- Never deploy on Fridays" }]),
    )
    .await;
    assert!(
        !rule.is_error && rule.text.contains("only your owner changes"),
        "{}",
        rule.text
    );
    assert!(!tidy(&control, json!([])).await.is_error);
    assert_eq!(read(&folder, "MEMORY.md"), start);
    // A topic file in another encoding is left as it is, and so is MEMORY.md.
    let latin = b"# Repos\n\n- caf\xe9 notes\n";
    std::fs::create_dir_all(Path::new(&folder).join("memory")).unwrap();
    std::fs::write(Path::new(&folder).join("memory/repos.md"), latin).unwrap();
    let unreadable = tidy(
        &control,
        json!([{ "op": "file", "line": "- 2026-11-02 a", "topic": "repos" }]),
    )
    .await;
    assert!(
        unreadable.is_error && unreadable.text.contains("not UTF-8"),
        "{}",
        unreadable.text
    );
    assert_eq!(
        std::fs::read(Path::new(&folder).join("memory/repos.md")).unwrap(),
        latin
    );
    assert_eq!(read(&folder, "MEMORY.md"), start);
    // memory/ as a link to a folder outside the bot's: nothing there is written.
    let outside = root.0.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::remove_dir_all(Path::new(&folder).join("memory")).unwrap();
    if crate::fs::disk::test_symlink(&outside, &Path::new(&folder).join("memory")) {
        let linked = tidy(
            &control,
            json!([{ "op": "archive", "line": "- 2026-11-02 a" }]),
        )
        .await;
        assert!(
            linked.is_error && linked.text.contains("link"),
            "{}",
            linked.text
        );
        assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
        assert_eq!(read(&folder, "MEMORY.md"), start);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_tidy_up_and_the_owners_write_keep_a_files_permission_bits() {
    use std::os::unix::fs::PermissionsExt;
    let root = Scratch::new();
    let turns = Turns::default();
    let start = "- 2026-11-01 a\n- 2026-11-02 b\n- 2026-11-03 c\n- 2026-11-04 d\n";
    let (control, bot, folder) = ada_with_memory(&root, &turns, start).await;
    let path = Path::new(&folder).join("MEMORY.md");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        !tidy(
            &control,
            json!([{ "op": "archive", "line": "- 2026-11-01 a" }])
        )
        .await
        .is_error
    );
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(
        mode(&Path::new(&folder).join("memory/archive.md")),
        0o600,
        "a new file takes MEMORY.md's bits"
    );
    owner_writes(&control, &bot, "- 2026-11-02 b\n").await;
    assert_eq!(mode(&path), 0o600);
}

#[tokio::test]
async fn a_guard_that_could_not_write_tries_again_on_the_next_pass() {
    let root = Scratch::new();
    let turns = Turns::default();
    let start = format!("{STAGING}\n- 2026-11-02 b\n- 2026-11-03 c\n- 2026-11-04 d\n");
    let (control, _, folder) = ada_with_memory(&root, &turns, &start).await;
    assert!(
        !tidy(&control, json!([{ "op": "archive", "line": STAGING }]))
            .await
            .is_error
    );
    // The archive can't be written (a folder stands where it goes) when an older chat puts the line back.
    std::fs::remove_file(Path::new(&folder).join("memory/archive.md")).unwrap();
    std::fs::create_dir(Path::new(&folder).join("memory/archive.md")).unwrap();
    write(&folder, "MEMORY.md", &start);
    turns.lock().unwrap().insert(
        "old1".into(),
        json!({ "owner": false, "text": "", "from": "Sender", "wroteMemory": true }),
    );
    show(&control, &folder, 2, [0, 1]);
    control.bots_tick().await;
    assert!(
        read(&folder, "MEMORY.md").contains("Staging"),
        "nothing written yet"
    );
    std::fs::remove_dir(Path::new(&folder).join("memory/archive.md")).unwrap();
    control.bots_tick().await;
    assert!(
        !read(&folder, "MEMORY.md").contains("Staging"),
        "kept out on the next pass"
    );
}

#[tokio::test]
async fn a_paired_computer_reads_the_memory_history() {
    let root = Scratch::new();
    let turns = Turns::default();
    let (control, bot, _) = ada_with_memory(&root, &turns, "- 2026-11-01 a\n").await;
    // The host answers a paired computer's memoryHistory as it answers file: the rows themselves.
    let answer = control
        .bots_from(
            json!({ "action": "memoryHistory", "id": bot }),
            "peer",
            "Peer",
            None,
        )
        .await
        .unwrap();
    assert_eq!(answer["history"][0]["added"], json!(["- 2026-11-01 a"]));
    // The paired computer's own request goes to the host and answers its rows, not this computer's state.
    let share = control.bots_share();
    let reply = answer.clone();
    let (viewer, asked) = rig(quiet_world(), Caps::default(), move |method, _| {
        Ok(if method == "botsCommand" {
            reply.clone()
        } else {
            Value::Null
        })
    });
    viewer.bots_remote(&json!({ "device": "peer", "online": true, "change": share }));
    let seen = viewer
        .bots_command(json!({ "action": "memoryHistory", "id": bot }))
        .await
        .unwrap();
    assert_eq!(seen["history"], answer["history"]);
    assert!(asked.lock().unwrap().iter().any(|(method, args)| {
        method == "botsCommand"
            && args["device"] == "peer"
            && args["request"]["action"] == "memoryHistory"
    }));
    quit(control).await;
}

#[tokio::test]
async fn momo_memory_edits_exact_facts_and_curates_without_changing_owner_rules() {
    let root = Scratch::new();
    let initial = "# Memory\nOwner note\n- 2026-01-01 Rule: no uploads\n- 2026-01-02 tea at 3\n- 2026-01-03 tea at 3\n";
    let (ctl, bot, folder) = ada_with_memory(&root, &Turns::default(), initial).await;
    let call = |args| ctl.run("bot1", "momo_memory", args, None);
    let add = json!({"action":"add","text":"Build with Rust"});
    let result = call(add.clone()).await;
    assert!(!result.is_error, "{}", result.text);
    let text = call(json!({"action":"read"})).await.text;
    let old = "- 2026-01-02 tea at 3";
    assert!(text.lines().any(|line| line == "- 2026-01-03 tea at 3"));
    assert!(!text.contains(old));
    assert!(read(&folder, "memory/archive.md").contains(old));
    assert!(
        history(&ctl, &bot)
            .await
            .iter()
            .any(|row| row["by"]["kind"] == "tidy")
    );
    let duplicate = serde_json::from_str::<Value>(&call(add).await.text).unwrap();
    assert_eq!(duplicate["changed"], false);
    let line = text.lines().last().unwrap();
    assert!(line.ends_with("Build with Rust"));
    assert_eq!(duplicate["related_existing"], json!([line]));
    let updated = call(json!({"action":"update","line":line,"text":"Build with cargo"})).await;
    assert!(!updated.is_error, "{}", updated.text);
    for line in [line, "Owner note", "- 2026-01-01 Rule: no uploads"] {
        assert!(call(json!({"action":"delete","line":line})).await.is_error);
    }
    let current = read(&folder, "MEMORY.md");
    assert!(
        !call(json!({"action":"delete","line":current.lines().last()}))
            .await
            .is_error
    );
    assert!(!read(&folder, "MEMORY.md").contains("Build"));
    for text in ["password=example12345", "one\ntwo", "2026-01-01 predated"] {
        assert!(call(json!({"action":"add","text":text})).await.is_error);
    }
    ctl.host.port().close();
}

#[tokio::test]
async fn momo_memory_reinstates_a_superseded_value_but_not_a_recently_archived_fact() {
    let old = "- 2000-01-01 Fact(mode): solo";
    let current = "- 2000-01-02 Fact(mode): team";
    for action in [
        json!({"action":"add","text":"Fact(mode): solo"}),
        json!({"action":"update","line":current,"text":"Fact(mode): solo"}),
    ] {
        let root = Scratch::new();
        let initial = format!("{current}\n{old}\n");
        let (ctl, _, folder) = ada_with_memory(&root, &Turns::default(), &initial).await;
        let call = |args| ctl.run("bot1", "momo_memory", args, None);
        let edited = call(action).await;
        assert!(!edited.is_error, "{}", edited.text);
        let memory = read(&folder, "MEMORY.md");
        assert!(read(&folder, "memory/archive.md").contains(old));
        let visible = crate::sidecar::memory_lines(&memory);
        assert_eq!(visible.len(), 1);
        assert!(visible[0].ends_with("Fact(mode): solo"));
        assert!(!visible[0].starts_with("- 2000-"));
        // The re-add guard still applies once an archived fact is absent.
        let removed = call(json!({"action":"delete", "line":visible[0]})).await;
        assert!(!removed.is_error, "{}", removed.text);
        let blocked = call(json!({"action":"add","text":"Fact(mode): solo"})).await;
        assert!(
            blocked.is_error && blocked.text.contains("recently archived"),
            "{}",
            blocked.text
        );
        ctl.host.port().close();
    }
}

#[tokio::test]
async fn momo_memory_add_suggests_editable_lines_without_rewriting_similar_decisions() {
    let root = Scratch::new();
    let protected = concat!(
        "게임 모드는 고정\n",
        "- 2026-12-14 Decided: 게임 모드는 대전\n",
        "- 2026-12-14 Rule: 게임 모드는 싱글\n",
        "- 2026-12-14 Prefers: 게임 모드는 협동\n",
        "- 2026-12-14 게임 모드는 기본 password=hunter2\n\n",
        "- 2026-12-14 게임 모드는 비공개\n",
        "```\n- 2026-12-14 게임 모드는 예시\n```\n",
        "- 2026-02-31 게임 모드는 미정\n",
    );
    let line = "* 2026-12-14 게임 모드는 개인전";
    let deploy = "- 2026-12-14 배포는 금요일";
    let initial = format!("{protected}{deploy}\n{line}\n");
    let (ctl, _, folder) = ada_with_memory(&root, &Turns::default(), &initial).await;
    let call = |args| ctl.run("bot1", "momo_memory", args, None);
    let added = call(json!({"action":"add","text":"게임 모드를 단체전으로 변경"})).await;
    assert!(!added.is_error, "{}", added.text);
    let answer: Value = serde_json::from_str(&added.text).unwrap();
    assert_eq!(answer["related_existing"], json!([line]));
    let hint = answer["hint"].as_str().unwrap();
    assert!(hint.contains("update") && hint.contains("delete"));
    assert!(!added.text.contains("hunter2"));
    let saved = read(&folder, "MEMORY.md");
    assert!(saved.starts_with(&initial) && saved.contains("단체전"));
    for target in protected.lines().filter(|l| !l.is_empty()) {
        assert!(
            call(json!({"action":"delete","line":target}))
                .await
                .is_error
        );
        assert!(
            call(json!({"action":"update","line":target,"text":"replaced"}))
                .await
                .is_error
        );
    }
    let deleted = call(json!({"action":"delete","line":answer["related_existing"][0]})).await;
    assert!(!deleted.is_error, "{}", deleted.text);
    assert_eq!(
        read(&folder, "MEMORY.md"),
        saved.replace(&format!("{line}\n"), "")
    );
    let changed = call(json!({"action":"add","text":"배포를 월요일로 변경"})).await;
    let result: Value = serde_json::from_str(&changed.text).unwrap();
    assert_eq!(result["related_existing"], json!([deploy]));
    ctl.host.port().close();
}

#[tokio::test]
async fn momo_memory_add_ranks_at_most_three_survivors_after_automatic_curation() {
    let root = Scratch::new();
    let initial = concat!(
        "- 2000-01-01 Fact(game_mode): solo\n",
        "- 2000-01-02 game mode: race\n",
        "- 2000-01-05 game mode: rally\n",
        "- 2000-01-03 game mode: arena\n",
        "- 2000-01-04 game mode: survival\n",
        "- 2000-01-06 Fact(game_mode_preview): enabled\n",
    );
    let (ctl, _, folder) = ada_with_memory(&root, &Turns::default(), initial).await;
    let result = ctl
        .run(
            "bot1",
            "momo_memory",
            json!({"action":"add","text":"Fact(game_mode): team"}),
            None,
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    let answer: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(answer["archived"], 1);
    assert_eq!(
        answer["related_existing"],
        json!([
            "- 2000-01-05 game mode: rally",
            "- 2000-01-04 game mode: survival",
            "- 2000-01-03 game mode: arena",
        ])
    );
    assert!(read(&folder, "memory/archive.md").contains("Fact(game_mode): solo"));
    ctl.host.port().close();
}

#[tokio::test]
async fn momo_memory_add_never_suggests_an_ambiguous_or_shortened_target() {
    let root = Scratch::new();
    let repeated = "- 2000-01-01 Fact: release schedule Mondays\n";
    let initial = format!(
        "{}- 2000-01-02 Fact: maintenance window {}\n",
        repeated.repeat(3),
        "한".repeat(200)
    );
    let (ctl, _, _) = ada_with_memory(&root, &Turns::default(), &initial).await;
    let call = |text| {
        ctl.run(
            "bot1",
            "momo_memory",
            json!({"action":"add","text":text}),
            None,
        )
    };
    let result = call("Fact: release schedule Fridays").await;
    assert!(!result.is_error, "{}", result.text);
    let answer: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(answer["archived"], 1);
    assert!(answer.get("related_existing").is_none() && answer.get("hint").is_none());
    let result = call("Fact: maintenance window Sundays").await;
    assert!(!result.is_error, "{}", result.text);
    let answer: Value = serde_json::from_str(&result.text).unwrap();
    assert!(answer.get("related_existing").is_none() && !result.text.contains('한'));
    assert!(answer["hint"].as_str().unwrap().contains("read"));
    ctl.host.port().close();
}

#[tokio::test]
async fn momo_recall_filters_fts5_and_journal_matches_before_limiting_results() {
    let (control, asked) = rig(
        family(),
        Caps::default(),
        main_of(|method, args| match method {
            "memory.query" => Some(json!({"workspace":"default","project":"demo","result":{
            "conclusion_hits":[
                {"session_id":"hidden","excerpt":"must not leak","created_at":"2026-02-01"},
                {"session_id":"outside","excerpt":"too old","created_at":"2026-01-31"},
                {"session_id":"found","excerpt":"cache solution","created_at":"2026-02-01T09:00:00Z"}],
            "hits":[{"path":"gotchas/undated.md","snippet":"undated"}]}})),
            "stored" => Some(json!([
                {"id":"hidden","path":"momo-journal:hidden","hidden":true,"cwd":"/repo","modified":"2026-02-01"},
                {"id":"wrong","path":"momo-journal:wrong","cwd":"/other","modified":"2026-02-01"},
                {"id":"late","path":"momo-journal:late","cwd":"/repo","modified":"2026-02-02"},
                {"id":"ok","path":"momo-journal:ok","cwd":"/repo","modified":"2026-02-01"},
                {"id":"also","path":"momo-journal:also","cwd":"/repo","modified":"2026-02-01"},
                {"id":"irrelevant","path":"momo-journal:irrelevant","cwd":"/repo","modified":"2026-02-01"},
                {"id":"stock","path":"time_stock.jsonl","cwd":"/repo","snippet":"cache fixed in omp","modified":"2026-02-01"}
            ])),
            "memory.journal" => Some(match args["sessionPath"].as_str().unwrap() {
                "momo-journal:ok" => {
                    json!([{"role":"assistant","content":"Fixed the CACHE by clearing it"}])
                }
                "momo-journal:also" => {
                    json!([{"role":"user","content":"cache invalidation fixed"}])
                }
                "momo-journal:irrelevant" => json!([{"role":"user","content":"unrelated"}]),
                _ => panic!("opened excluded session"),
            }),
            _ => None,
        }),
    );
    let (text, error) = run(
        &control,
        "momo_recall",
        json!({"query":"cache fixed","since":"2026-02-01","until":"2026-02-02","limit":4}),
    )
    .await;
    assert!(!error, "{text}");
    let result: Value = serde_json::from_str(&text).unwrap();
    let mut ids: Vec<_> = result["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["session"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["also", "found", "ok", "stock"]);
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "memory.journal")
            .count(),
        3
    );
    assert!(
        run(
            &control,
            "momo_recall",
            json!({"query":"fix","since":"2026-02-31"})
        )
        .await
        .1
    );
    control.host.port().close();
}

#[tokio::test]
async fn recall_finds_owner_links_before_rollover_in_the_registered_home() {
    use crate::agent::{
        BackendId, ResumeHandle,
        backends::direct_api::ConversationMessage,
        journal::{JournalEntry, JournalHeader, JournalStore},
        types::ProviderCliKind,
    };
    let root = Scratch::new();
    let folder = root.0.join("Ada");
    let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    let handle = ResumeHandle::new(backend, "continued-home");
    let mut files = bot_files(&root);
    files.bots = Some(root.0.join("bots.json"));
    files.calls = Some(crate::agentctl::service::JournalFile::default());
    let mut world = bot_world(folder.to_str().unwrap());
    let prefs = root.0.join("prefs.json");
    world["prefsFile"] = json!(prefs);
    world["tabs"][1]["sessionPath"] = json!(handle.native_id);
    world["tabs"][1]["backend"] = json!(backend);
    let (ctl, _) = rig_files(
        world,
        Caps::default(),
        &files,
        bots_main(Mails::default(), |method, _| {
            (method == "memory.query").then(
                || json!({"result":{"hits":[{"path":"notes/noise.md","snippet":"unrelated"}]}}),
            )
        }),
    );
    let bot = ctl.create_bot("Ada", None, None).unwrap();
    ctl.change_bot(&bot.id, |bot| {
        bot.home = Some(handle.native_id.clone());
        bot.home_handle = Some(handle.clone());
    })
    .unwrap();
    let store = JournalStore::new(root.0.join("agent-journals"));
    let id = handle.journal_id().unwrap();
    let mut header = JournalHeader::new(&id, backend);
    header.cwd = Some(folder.clone());
    header
        .metadata
        .insert("catalogNativeId".into(), handle.native_id.clone());
    let file = store.create_new(&header).unwrap();
    {
        use std::io::Write;
        let mut out =
            std::io::BufWriter::new(std::fs::OpenOptions::new().append(true).open(file).unwrap());
        for seq in 1..=4332 {
            let message = match seq {
                1 => ConversationMessage::user("별빛정원 https://youtu.be/Ab12Cd34Ef5"),
                2 => ConversationMessage::user("유튜브에서 본 달빛공원 게임 영상을 저장해"),
                4331 => ConversationMessage::user(
                    "<momo-agent-message from=\"worker\">\n유튜브 영상 https://youtu.be/noise\n</momo-agent-message>",
                ),
                4332 => ConversationMessage::user("유튜브 영상으로 보여줬던 게임 있잖아"),
                _ => ConversationMessage::assistant("유튜브 영상이 없는 최근 처리 결과입니다."),
            };
            serde_json::to_writer(
                &mut out,
                &JournalEntry::Message {
                    seq,
                    timestamp_ms: seq,
                    message,
                },
            )
            .unwrap();
            writeln!(out).unwrap();
        }
        out.flush().unwrap();
    }
    let old = std::time::Instant::now();
    assert_eq!(store.catalog_history(&id).unwrap().messages.len(), 4332);
    let replay = old.elapsed();
    let cache = root.0.join("recall-offsets").join(crate::sha256_hex(
        crate::sessions::journal_ref(backend, &id).as_bytes(),
    ));
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    std::fs::write(&cache, br#"{"version":0,"end":99999999,"rows":[]}"#).unwrap();
    let recall = async |query: &str| {
        let result = ctl
            .run(
                "bot1",
                "momo_recall",
                json!({"query":query,"limit":1}),
                None,
            )
            .await;
        assert!(!result.is_error, "{}", result.text);
        serde_json::from_str::<Value>(&result.text).unwrap()
    };
    for (query, needle) in [
        ("유튜브 영상", "Ab12Cd34Ef5"),
        ("유튜브 달빛", "달빛공원"),
        ("빛정원", "Ab12Cd34Ef5"),
        ("youtube.com", "Ab12Cd34Ef5"),
    ] {
        let result = recall(query).await;
        assert!(
            result["hits"][0]["excerpt"]
                .as_str()
                .unwrap_or_default()
                .contains(needle),
            "{result}"
        );
    }
    let started = std::time::Instant::now();
    let compact = ctl
        .run(
            "bot1",
            "momo_recall",
            json!({"query":"유튜브 영상","project":folder}),
            None,
        )
        .await;
    assert!(
        !compact.is_error
            && compact.text.len() < 640
            && compact.text.matches("Ab12Cd34Ef5").count() == 1
            && !compact.text.contains("noise")
            && !compact.text.contains("최근 처리"),
        "{}",
        compact.text
    );
    println!(
        "4332 rows: full replay {replay:?}, warm recall {:?}, response {} bytes",
        started.elapsed(),
        compact.text.len()
    );
    let plan = json!({"request_id":"recall","steps":[{"id":"r","tool":"momo_recall","args":{"query":"별빛정원","limit":1}}],"select":["r/hits"]});
    let batch = async |call: &str| {
        ctl.run(
            "bot1",
            "momo_ptc",
            plan.clone(),
            Some(crate::agentctl::service::CallId {
                id: call.into(),
                resent: false,
                local_session: None,
            }),
        )
        .await
    };
    let initial = batch("first").await;
    assert!(
        !initial.is_error && initial.text.contains("Ab12Cd34Ef5"),
        "{}",
        initial.text
    );
    // The original remains searchable after another backend takes over Home.
    ctl.change_bot(&bot.id, |bot| {
        bot.sessions.push(handle.native_id.clone());
        bot.home = Some("another-home".into());
        bot.home_handle = None;
    })
    .unwrap();
    assert!(recall("별빛정원").await.to_string().contains("Ab12Cd34Ef5"));
    let outside = ctl
        .run(
            "main0001",
            "momo_recall",
            json!({"query":"별빛정원","project":folder}),
            None,
        )
        .await;
    assert!(!outside.is_error && !outside.text.contains("Ab12Cd34Ef5"));
    crate::prefs::set(
        prefs.to_str().unwrap(),
        "sidebar.agentHidden",
        json!([crate::sessions::journal_ref(backend, &id)]),
    )
    .unwrap();
    assert!(!recall("별빛정원").await.to_string().contains("Ab12Cd34Ef5"));
    let replay = batch("again").await;
    crate::prefs::flush(std::time::Duration::from_secs(2));
    assert!(
        replay.is_error && !replay.text.contains("Ab12Cd34Ef5"),
        "{}",
        replay.text
    );
    ctl.host.port().close();
}

#[tokio::test]
async fn recall_searches_registered_stock_chat_through_the_host_and_keeps_memory_explicit() {
    let root = Scratch::new();
    let folder = root.0.join("Ada");
    let file = root.0.join("time_stock.jsonl");
    std::fs::write(
        &file,
        json!({"type":"session","id":"stock","cwd":folder}).to_string(),
    )
    .unwrap();
    let mut world = bot_world(folder.to_str().unwrap());
    world["tabs"][1]["sessionPath"] = json!(file);
    let expected = file.clone();
    let (ctl, _) = rig_files(
        world,
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), move |method, args| {
            if method != "memory.journal" {
                return None;
            }
            assert_eq!(args["sessionPath"], json!(expected));
            Some(json!([
                {"role":"user","content":format!("{} 별빛정원 https://www.youtube.com/watch?v=Ab12Cd34Ef5 password=private1234","가".repeat(850))},
                {"role":"user","content":"유튜브로 시청한 영상 https://youtu.be/mail","attribution":"agent"},
                {"role":"toolResult","content":"https://youtu.be/tool"}
            ]))
        }),
    );
    let bot = ctl.create_bot("Ada", None, None).unwrap();
    ctl.change_bot(&bot.id, |b| {
        b.home = Some(file.to_str().unwrap().to_owned())
    })
    .unwrap();
    let result = ctl
        .run(
            "bot1",
            "momo_recall",
            json!({"query":"유튜브 영상","limit":1}),
            None,
        )
        .await;
    assert!(
        !result.is_error
            && result.text.contains("Ab12Cd34Ef5")
            && !result.text.contains("private1234"),
        "{}",
        result.text
    );
    assert!(!folder.join("MEMORY.md").exists());
    let fact = "별빛정원 https://www.youtube.com/watch?v=Ab12Cd34Ef5";
    let saved = ctl
        .run(
            "bot1",
            "momo_memory",
            json!({"action":"add","text":fact}),
            None,
        )
        .await;
    assert!(!saved.is_error, "{}", saved.text);
    let read = ctl
        .run("bot1", "momo_memory", json!({"action":"read"}), None)
        .await;
    assert!(read.text.contains(fact), "{}", read.text);
    ctl.host.port().close();
}

#[tokio::test]
async fn recall_counts_distinct_visible_excerpts_after_masking_across_memory_sources() {
    let (ctl, _) = rig(
        family(),
        Caps::default(),
        main_of(|method, _| match method {
            "stored" => Some(json!([{"id":"hidden","path":"time_hidden.jsonl","hidden":true}])),
            "memory.query" => Some(json!({"result":{
                "conclusion_hits":[
                    {"session_id":"hidden","excerpt":"검색 결과 B"},
                    {"session_id":"a","excerpt":"검색 결과 A password=first_value"}
                ],
                "raw_hits":[{"session_id":"copy","excerpt":"검색 결과 A password=second_value"}],
                "hits":[
                    {"path":"notes/b.md","snippet":"검색 결과 B"},
                    {"path":"notes/c.md","snippet":"검색 결과 C"}
                ]
            }})),
            _ => None,
        }),
    );
    let (body, err) = run(
        &ctl,
        "momo_recall",
        json!({"query":"검색","project":"demo","limit":2}),
    )
    .await;
    assert!(!err, "{body}");
    let result: Value = serde_json::from_str(&body).unwrap();
    let hits = result["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{body}");
    assert_eq!(hits[0]["session"], "a");
    assert_eq!(hits[0]["excerpt"], "검색 결과 A password=[redacted]");
    assert_eq!(hits[1]["path"], "notes/b.md");
    ctl.host.port().close();
}

#[tokio::test]
async fn recall_stops_after_distinct_owner_links_not_duplicate_journals() {
    let (ctl, _) = rig(
        family(),
        Caps::default(),
        main_of(|method, args| match method {
            "stored" => Some(json!(["a", "copy", "b", "later"].map(|id| {
                json!({"id":id,"path":format!("momo-journal:{id}"),"cwd":"/repo"})
            }))),
            "memory.query" => {
                Some(json!({"result":{"hits":[{"path":"notes/c.md","snippet":"검색 C"}]}}))
            }
            "memory.journal" => Some(match args["sessionPath"].as_str().unwrap() {
                "momo-journal:a" => json!([
                    {"role":"user","content":"검색 https://example.com/a"},
                    {"role":"assistant","content":"검색 https://example.com/a"}
                ]),
                "momo-journal:copy" => {
                    json!([{"role":"user","content":"검색 https://example.com/a"}])
                }
                "momo-journal:b" => json!([{"role":"user","content":"검색 https://example.com/b"}]),
                _ => panic!("two unique owner links already filled the limit"),
            }),
            _ => None,
        }),
    );
    let (body, err) = run(&ctl, "momo_recall", json!({"query":"검색","limit":2})).await;
    assert!(!err, "{body}");
    let result: Value = serde_json::from_str(&body).unwrap();
    let hits = result["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{body}");
    assert_eq!(hits[0]["session"], "a");
    assert_eq!(hits[1]["session"], "b");
    ctl.host.port().close();
}

#[tokio::test]
async fn recall_fills_the_limit_across_journals_memory_and_stock() {
    let (ctl, _) = rig(
        family(),
        Caps::default(),
        main_of(|method, _| match method {
            "stored" => Some(json!([
                {"id":"native","path":"momo-journal:native","cwd":"/repo"},
                {"id":"s1","path":"time_s1.jsonl","cwd":"/repo","snippet":"검색 A"},
                {"id":"s2","path":"time_s2.jsonl","cwd":"/repo","snippet":"검색 A"},
                {"id":"s3","path":"time_s3.jsonl","cwd":"/repo","snippet":"검색 B"}
            ])),
            "memory.query" => {
                Some(json!({"result":{"hits":[{"path":"notes/a.md","snippet":"검색 A"}]}}))
            }
            "memory.journal" => Some(json!([{"role":"user","content":"검색 A"}])),
            _ => None,
        }),
    );
    let (body, err) = run(&ctl, "momo_recall", json!({"query":"검색","limit":2})).await;
    assert!(!err, "{body}");
    let result: Value = serde_json::from_str(&body).unwrap();
    let hits = result["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{body}");
    assert_eq!(hits[0]["session"], "native");
    assert_eq!(hits[1]["session"], "s3");
    ctl.host.port().close();
}

#[tokio::test]
async fn recall_deduplicates_and_bounds_multibyte_results() {
    let (ctl, _) = rig(
        family(),
        Caps::default(),
        main_of(|method, _| match method {
            "stored" => Some(json!([])),
            "memory.query" => Some(
                json!({"result":{"hits":(0..30).map(|n| json!({"path":"notes/example.md","snippet":format!("{}-{}",n/2,"검색결과".repeat(200))})).collect::<Vec<_>>()}}),
            ),
            _ => None,
        }),
    );
    let (body, err) = run(&ctl, "momo_recall", json!({"query":"검색","limit":30})).await;
    assert!(!err && body.len() <= 8192);
    let result: Value = serde_json::from_str(&body).unwrap();
    let hits = result["hits"].as_array().unwrap();
    assert!(hits.len() > 1 && hits.len() < 15);
    assert_ne!(hits[0]["excerpt"], hits[1]["excerpt"]);
    assert!(hits[0]["excerpt"].as_str().unwrap().chars().count() <= 240);
    ctl.host.port().close();
}

#[tokio::test]
async fn unsaved_stock_chat_does_not_hold_the_item_writer_across_restart() {
    let root = Scratch::new();
    let files = kept_files(&root);
    let (ctl, _, bot) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    // Like /s/bot.jsonl on Windows, this is not an absolute local path.
    ctl.change_bot(&bot, |b| b.sessions.push("s/unsaved.jsonl".into()))
        .unwrap();
    let added = ctl
        .run(
            "bot1",
            "momo_item",
            json!({"action":"add","title":"Restart"}),
            None,
        )
        .await;
    assert!(!added.is_error, "{}", added.text);
    // The next host request lets the scheduled bot pass start before shutdown.
    let list = ctl
        .run("bot1", "momo_item", json!({"action":"list"}), None)
        .await;
    assert!(list.text.contains("Restart"), "{}", list.text);
    assert!(ctl.mem().memory_known.contains_key(&bot));
    let owner = Arc::downgrade(&ctl.0);
    drop(ctl);
    assert!(owner.upgrade().is_none());
    let items = crate::agentctl::journal::items::Items::new(files.items).unwrap();
    assert_eq!(items.find(&bot, "#1").unwrap().unwrap().title, "Restart");
}

#[tokio::test]
async fn idle_review_resumes_after_restart_and_archives_the_previous_value() {
    use crate::agentctl::journal::items::ItemRecord;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = Scratch::new();
    let folder = root.0.join("Ada");
    let file = root.0.join("time_stock.jsonl");
    let session = file.to_str().unwrap();
    std::fs::write(
        &file,
        json!({"type":"session","id":"stock","cwd":folder}).to_string(),
    )
    .unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let now = crate::clock::parse_iso("2026-12-01T00:00:00.000Z").unwrap();
    let start = || {
        let mut world = bot_world(folder.to_str().unwrap());
        world["tabs"][1]["sessionPath"] = json!(file);
        let requests = requests.clone();
        rig_files_at(world, Caps::default(), &kept_files(&root), Arc::new(move || now),
            bots_main(Mails::default(), move |method, _| {
                if method != "memory.journal" { return None; }
                requests.fetch_add(1, Ordering::Relaxed);
                Some(json!([
                    {"role":"user","content":"Remember: Fact(attributed): no","attribution":"agent","timestamp":now as u64},
                    {"role":"assistant","stopReason":"stop"},
                    {"role":"user","content":"Fact(lang): Rust","timestamp":now as u64 - 4000},
                    {"role":"assistant","stopReason":"stop"},
                    {"role":"user","content":"Fact(lang): Rust","timestamp":now as u64 - 3000},
                    {"role":"assistant","stopReason":"stop"},
                    {"role":"user","content":"Remember: Prefers: short replies","timestamp":now as u64 - 2000},
                    {"role":"assistant","stopReason":"stop"}
                ]))
            })).0
    };
    let ctl = start();
    let bot = ctl.create_bot("Ada", None, None).unwrap();
    ctl.change_bot(&bot.id, |b| b.home = Some(session.into()))
        .unwrap();
    ctl.enable_decision_trace();
    ctl.memory_pass().await;
    assert_eq!(
        serde_json::to_value(ctl.decision_trace_since(0)).unwrap(),
        json!([{"sequence":1,"event":"memory","distilled":true}])
    );
    let text = read(&bot.folder, "MEMORY.md");
    assert_eq!(text.matches("Fact(lang): Rust").count(), 1, "{text}");
    assert!(text.contains("Prefers: short replies") && !text.contains("attributed"));
    ctl.host.port().close();
    quit(ctl).await;

    let ctl = start();
    ctl.enable_decision_trace();
    ctl.memory_pass().await;
    assert!(ctl.decision_trace_since(0).is_empty());
    assert_eq!(requests.load(Ordering::Relaxed), 1);
    let mut item = ItemRecord {
        id: "a".into(),
        bot: bot.id.clone(),
        session: session.into(),
        status: "working".into(),
        ..Default::default()
    };
    let at = "2026-12-01T00:00:00.000Z";
    item.event(at, "owner", "answered", Some("Fact(lang): Go"));
    ctl.items().add(item).unwrap();
    ctl.memory_pass().await;
    assert_eq!(read(&bot.folder, "MEMORY.md"), text);
    ctl.items()
        .change("a", |i| {
            i.status = "done".into();
            i.event(at, "bot", "status", Some("done"));
        })
        .unwrap();
    ctl.memory_pass().await;
    let after = read(&bot.folder, "MEMORY.md");
    assert!(
        after.contains("Fact(lang): Go") && !after.contains("Rust"),
        "{after}"
    );
    assert!(read(&bot.folder, "memory/archive.md").contains("Fact(lang): Rust"));
    assert!(
        history(&ctl, &bot.id).await.last().unwrap()["notes"][0]
            .as_str()
            .unwrap()
            .starts_with("Superseded")
    );
    assert_eq!(requests.load(Ordering::Relaxed), 1);
    ctl.host.port().close();
}
