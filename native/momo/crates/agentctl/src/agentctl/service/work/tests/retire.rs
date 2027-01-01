//! #602: a finished item's workers close with their saved sessions intact whatever closed their tab first,
//! whenever they rest, and after a relaunch; what the person typed into and an unlanded worktree never go.

use super::*;
use crate::agent::journal::cli_journal_id;
use crate::agent::{BackendId, ProviderCliKind};
use crate::agentctl::journal::items::{ItemRecord, ItemWork};
use crate::agentctl::journal::session_fates::FateState;

type Log = Arc<Mutex<Vec<Value>>>;

/// A worker's saved run: the bot's brief (an agent's message) and its answer.
fn agent_run(answer: &str) -> Value {
    json!([
        { "role": "user", "attribution": "agent",
          "content": "<momo-agent-message from=\"Ada chat\">\nMake the weapon GLB\n</momo-agent-message>" },
        { "role":"assistant","content":[{"type":"toolCall","id":"finish","name":"momo_report","arguments":{"kind":"done"}}] },
        { "role":"toolResult","toolCallId":"finish","content":"Delivered." },
        { "role": "assistant", "content": answer, "stopReason": "stop" }
    ])
}

fn work(session: &str, accepted: &str) -> ItemWork {
    serde_json::from_value(json!({
        "generation": 1, "requestedBy": "/s/bot.jsonl", "acceptedTab": accepted,
        "session": session, "effectKey": format!("effect-{accepted}")
    }))
    .unwrap()
}

/// A finished item of `bot` whose worker was `work`.
fn finished_item(control: &AgentControl, id: &str, status: &str, work: ItemWork) {
    control
        .items()
        .add(ItemRecord {
            id: id.into(),
            bot: "bot-ada".into(),
            title: id.into(),
            status: status.into(),
            work: Some(work),
            ..ItemRecord::default()
        })
        .unwrap();
}

fn codex_ref(native: &str) -> String {
    let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
    crate::sessions::journal_ref(codex, &cli_journal_id(codex, native))
}

fn row(path: &str, cwd: &Path) -> Value {
    json!({ "id": path, "path": path, "title": path, "cwd": cwd.to_string_lossy(), "messageCount": 2 })
}

/// Every session main was asked to delete.
fn deletes(log: &Log) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .map(|args| args["session"]["path"].as_str().unwrap_or("").to_owned())
        .collect()
}

/// Shows main the world `world` holds now.
pub(super) struct World {
    control: AgentControl,
    world: Mutex<Value>,
    version: AtomicU64,
}

impl World {
    pub(super) fn new(control: &AgentControl, world: Value) -> World {
        let shown = World {
            control: control.clone(),
            world: Mutex::new(world),
            version: AtomicU64::new(100),
        };
        shown.show();
        shown
    }

    fn show(&self) {
        let version = self.version.fetch_add(1, Ordering::SeqCst);
        let world = self.world.lock().unwrap().to_string();
        crate::ports::apply_state(self.control.host.port(), version, &world).unwrap();
    }

    pub(super) fn change(&self, edit: impl FnOnce(&mut Value)) {
        edit(&mut self.world.lock().unwrap());
        self.show();
    }

    /// Plays the window: the first tab a close names leaves the world, as a window's close does.
    pub(super) async fn close_on_view(&self, asked: &Asked) -> Option<String> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            let closing = asked.lock().unwrap().iter().find_map(|(method, args)| {
                (method == "view" && args["event"]["how"] == "close")
                    .then(|| args["event"]["tabId"].as_str().map(str::to_owned))
                    .flatten()
            });
            if let Some(id) = closing {
                self.change(|world| {
                    world["tabs"]
                        .as_array_mut()
                        .unwrap()
                        .retain(|tab| tab["tabId"] != id.as_str());
                });
                return Some(id);
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        None
    }
}

/// The bots' files with Momo's own home at `<root>/me`: its worktrees go below `me/momo/workspaces`.
fn retire_files(root: &Scratch) -> Files {
    Files {
        momo_home: Some(root.0.join("me")),
        send_outbox: Some(super::super::super::JournalFile::default()),
        ..bot_files(root)
    }
}

/// Working items outlive tabs. A session link, a worker record or its close receipt may be the last
/// association with the checkout, and the catalog can name the same session by its journal ref.
#[tokio::test]
async fn working_items_keep_builds_after_their_tabs_close() {
    use crate::agentctl::journal::{
        bots::{BotRecord, BotWorker},
        items::ItemLink,
        session_fates::FatedSession,
    };
    let root = Scratch::new();
    let (control, _) = rig_files(
        json!({"enabled":true,"tabs":[]}),
        Caps::default(),
        &retire_files(&root),
        main_of(|_, _| None),
    );
    let native = "codex-thread-1061";
    finished_item(&control, "active", "working", work(native, "old-tab"));
    finished_item(&control, "over", "done", work("done", "closed"));
    let mut remote = work("remote", "elsewhere");
    remote.device = Some("other".into());
    finished_item(&control, "remote-item", "working", remote);
    control
        .items()
        .change("active", |item| {
            item.links.push(ItemLink {
                kind: "session".into(),
                target: "review".into(),
                ..Default::default()
            });
        })
        .unwrap();
    control.bots().add(BotRecord {
        id: "bot-ada".into(),
        name: "Ada".into(),
        workers: vec![
            BotWorker {
                session: "review".into(),
                cwd: "/review".into(),
                branch: Some("momo/agent/review".into()),
                ..Default::default()
            },
            BotWorker {
                session: "done".into(),
                cwd: "/done".into(),
                branch: Some("momo/agent/done".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    control.fates().closed(
        FatedSession {
            ids: vec!["old-tab".into()],
            cwd: "/former".into(),
            ..Default::default()
        },
        "owner",
    );
    let catalog = [
        row(&codex_ref(native), Path::new("/work")),
        row("done", Path::new("/done")),
        row("remote", Path::new("/local")),
    ];
    for status in ["working", "waiting", "needs_you", "done", "canceled"] {
        control
            .items()
            .change("active", |item| item.status = status.into())
            .unwrap();
        let users = control.build_users().unwrap();
        let folders = control.working_folders(&users, &catalog);
        assert!(!users.uses_branch("momo/agent/done"));
        if matches!(status, "done" | "canceled") {
            assert!(!users.uses_branch("momo/agent/review"));
            assert!(users.sessions.is_empty() && folders.is_empty(), "{status}");
        } else {
            assert!(users.uses_branch("momo/agent/review"));
            assert_eq!(
                folders,
                std::collections::HashSet::from(["/work", "/review", "/former"].map(str::to_owned)),
                "{status}"
            );
        }
    }
}

#[tokio::test]
async fn merged_build_users_except_only_the_current_local_merge_binding() {
    use crate::agentctl::journal::{
        bots::{BotRecord, BotWorker, WorkerOrigin},
        items::{ItemLink, ItemStage},
    };
    let root = Scratch::new();
    let unconfirmed = json!([{
        "peer":"host","item":"assigned","generation":1,"effectKey":"peer-open",
        "tab":"peer-tab","session":"peer-worker","opened":true,"confirmed":false
    }]);
    std::fs::write(
        root.0.join("paired-item-opens.json"),
        unconfirmed.to_string(),
    )
    .unwrap();
    let (control, _) = rig_files(
        json!({"enabled":true,"tabs":[]}),
        Caps::default(),
        &retire_files(&root),
        main_of(|_, _| None),
    );
    let path = root.0.to_str().unwrap();
    let branch = "momo/agent/worker";
    control.bots().add(BotRecord {
        id: "bot-ada".into(),
        name: "Ada".into(),
        workers: vec![BotWorker {
            session: "worker".into(),
            origin: Some(WorkerOrigin::Opened),
            cwd: path.into(),
            branch: Some(branch.into()),
            ..Default::default()
        }],
        ..Default::default()
    });
    finished_item(&control, "item", "working", work("worker", "tab"));
    let merged = || control.merged_build_users(path, branch).unwrap();
    let edit = |f: fn(&mut ItemRecord)| control.items().change("item", f).unwrap();
    edit(|item| {
        item.stage = Some(ItemStage::Merge);
        for target in ["worker", "tab", "reviewer"] {
            item.links.push(ItemLink {
                kind: "session".into(),
                target: target.into(),
                ..Default::default()
            });
        }
    });
    for users in [
        control.build_users().unwrap(),
        control.checkout_users().unwrap(),
        control.merged_build_users("/other", branch).unwrap(),
        control
            .merged_build_users(path, "momo/agent/other")
            .unwrap(),
    ] {
        assert!(!users.excepts_merged_worker());
        assert!(users.uses_branch(branch));
        assert!(users.uses_session("tab"));
        assert!(control.working_folders(&users, &[]).contains(path));
    }
    let before = merged();
    assert!(before.excepts_merged_worker());
    assert!(!before.uses_branch(branch));
    assert!(!before.uses_session("worker") && !before.uses_session("tab"));
    assert!(!control.working_folders(&before, &[]).contains(path));
    assert!(before.uses_session("reviewer"));
    assert!(before.uses_session("peer-tab") && before.uses_session("peer-worker"));

    edit(|item| item.work.as_mut().unwrap().generation += 1);
    assert!(merged() != before, "a new generation invalidates the proof");
    edit(|item| item.work.as_mut().unwrap().released = true);
    assert!(merged().excepts_merged_worker(), "the tab closed");
    edit(|item| item.work.as_mut().unwrap().revoked = true);
    assert!(merged().uses_branch(branch));
    edit(|item| item.work = Some(work("worker", "tab")));
    for (status, stage) in [
        ("working", Some(ItemStage::Review)),
        ("working", None),
        ("waiting", Some(ItemStage::Merge)),
        ("needs_you", Some(ItemStage::Merge)),
    ] {
        control
            .items()
            .change("item", |item| {
                item.status = status.into();
                item.stage = stage;
            })
            .unwrap();
        assert!(merged().uses_branch(branch), "{status}, {stage:?}");
    }
    edit(|item| {
        item.status = "working".into();
        item.work.as_mut().unwrap().session = Some("other".into());
    });
    assert!(merged().uses_branch(branch), "a link alone is insufficient");
    edit(|item| item.work = Some(work("worker", "tab")));
    assert!(merged().excepts_merged_worker());
    finished_item(&control, "other", "waiting", work("worker", "other-tab"));
    assert!(merged().uses_branch(branch), "a second item still holds it");
}

#[tokio::test]
async fn stored_worker_input_agrees_with_work_facts_on_all_three_outcomes() {
    use super::super::WorkerInput;
    let root = Scratch::new();
    let (control, _) = rig_files(
        json!({"enabled":true,"tabs":[]}),
        Caps::default(),
        &retire_files(&root),
        main_of(|method, args| {
            (method == "storedMessages").then(|| {
                let path = Path::new(args["session"]["path"].as_str().unwrap());
                match path.file_stem().unwrap().to_str() {
                    Some("typed") => json!([{"role":"user","content":"keep this"}]),
                    Some("worker") => agent_run("Result: ok"),
                    _ => json!([]),
                }
            })
        }),
    );
    for (id, expected, words) in [
        ("typed", WorkerInput::Protected, "the user typed into it"),
        (
            "worker",
            WorkerInput::Automated,
            "the user typed nothing into it",
        ),
        (
            "missing",
            WorkerInput::Unknown,
            "whether the user typed into it is not known",
        ),
    ] {
        let file = root.0.join(format!("{id}.jsonl"));
        let path = file.to_str().unwrap();
        if id != "missing" {
            std::fs::write(&file, "transcript").unwrap();
        }
        let saved = serde_json::from_value(row(path, &root.0)).unwrap();
        assert!(control.work_facts(None, &saved).await.ends_with(words));
        assert_eq!(control.stored_worker_input(path).await, expected);
        assert_eq!(expected.protected(), id != "worker");
    }
}

/// #1337: a planned item held neither its worker's folder nor its branch, so a merged one went.
#[tokio::test]
async fn every_unfinished_item_keeps_its_checkout_and_a_planned_one_not_its_builds() {
    use crate::agentctl::journal::bots::{BotRecord, BotWorker};
    let root = Scratch::new();
    let (control, _) = rig_files(
        json!({"enabled":true,"tabs":[]}),
        Caps::default(),
        &retire_files(&root),
        main_of(|_, _| None),
    );
    finished_item(&control, "item", "planned", work("worker", "tab"));
    control.bots().add(BotRecord {
        id: "bot-ada".into(),
        name: "Ada".into(),
        workers: vec![BotWorker {
            session: "worker".into(),
            cwd: "/worker".into(),
            branch: Some("momo/agent/worker".into()),
            ..Default::default()
        }],
        ..Default::default()
    });
    for (status, checkout, builds) in [
        ("planned", true, false),
        ("working", true, true),
        ("waiting", true, true),
        ("needs_you", true, true),
        ("done", false, false),
        ("canceled", false, false),
    ] {
        control
            .items()
            .change("item", |item| item.status = status.into())
            .unwrap();
        for (users, held) in [
            (control.checkout_users().unwrap(), checkout),
            (control.build_users().unwrap(), builds),
        ] {
            assert_eq!(users.uses_session("worker"), held, "{status}");
            assert_eq!(users.uses_branch("momo/agent/worker"), held, "{status}");
            let folders = control.working_folders(&users, &[]);
            assert_eq!(folders.contains("/worker"), held, "{status}");
        }
        let trigger = match status {
            "done" => "item-done",
            "canceled" => "item-canceled",
            _ => "worker-closed",
        };
        assert_eq!(control.removal_trigger(Some("worker")), trigger);
    }
}

#[tokio::test]
async fn links_that_cannot_be_read_let_no_checkout_go() {
    for name in ["bots", "fates"] {
        let root = Scratch::new();
        let file = root.0.join(format!("{name}.json"));
        let mut files = retire_files(&root);
        match name {
            "bots" => files.bots = Some(file.clone()),
            _ => files.fates = Some(file.clone()),
        }
        for (text, known) in [("[]", true), ("[{", false)] {
            std::fs::write(&file, text).unwrap();
            let state = json!({"enabled":true,"tabs":[]});
            let (control, _) = rig_files(state, Caps::default(), &files, main_of(|_, _| None));
            assert_eq!(control.checkout_users().is_some(), known, "{name}: {text}");
            control.items().retire().unwrap();
        }
    }
}

/// #1355: a planned item names a tab, and only the session's record knows its folder. The next close rewrites that file:
/// the hold must outlive the save and a relaunch, whatever part of the record cannot be read.
#[tokio::test]
async fn a_damaged_session_record_keeps_checkouts_through_a_save_and_a_restart() {
    use crate::agentctl::journal::{
        items::ItemLink,
        session_fates::{FatedSession, SessionFates},
    };
    let good = r#"{"ids":["tab"],"title":"","cwd":"/worker","state":"closed","at":1,"by":""}"#;
    for (name, text) in [
        ("intact", format!("[{good}]")),
        ("state", format!("[{}]", good.replace("closed", "?"))),
        ("ids", format!("[{}]", good.replace("[\"tab\"]", "[7]"))),
        ("cwd", format!("[{}]", good.replace("\"/worker\"", "7"))),
        (
            "path",
            format!("[{}]", good.replace("\"title\"", "\"path\":7,\"title\"")),
        ),
        ("row", format!("[7,{}]", good.replace("tab", "other"))),
        ("file", format!("[{good}")),
    ] {
        let root = Scratch::new();
        let file = root.0.join("fates.json");
        std::fs::write(&file, &text).unwrap();
        let mut files = retire_files(&root);
        files.fates = Some(file.clone());
        let state = json!({"enabled":true,"tabs":[]});
        let (control, _) = rig_files(state, Caps::default(), &files, main_of(|_, _| None));
        control
            .items()
            .add(ItemRecord {
                id: "item".into(),
                bot: "bot-ada".into(),
                title: "item".into(),
                status: "planned".into(),
                links: vec![ItemLink {
                    kind: "session".into(),
                    target: "tab".into(),
                    ..Default::default()
                }],
                ..ItemRecord::default()
            })
            .unwrap();
        for stage in ["read", "saved", "restarted"] {
            match stage {
                "saved" => {
                    let next = FatedSession {
                        ids: vec!["next".into()],
                        ..Default::default()
                    };
                    control.fates().closed(next, "person");
                }
                "restarted" => *control.fates() = SessionFates::new(Some(file.clone())),
                _ => {}
            }
            let users = control.checkout_users();
            assert_eq!(users.is_some(), name == "intact", "{name}: {stage}");
            if let Some(users) = users {
                let folders = control.working_folders(&users, &[]);
                assert!(folders.contains("/worker"), "{name}: {stage}");
            }
        }
        assert!(control.fates().find("next").is_some(), "{name}");
        let kept = std::fs::read_to_string(root.0.join("fates.unread.json")).ok();
        assert_eq!(kept, (name != "intact").then_some(text), "{name}");
        control.items().retire().unwrap();
    }
}

#[tokio::test]
async fn a_file_link_alone_keeps_the_checkout_until_the_item_closes() {
    use crate::agentctl::journal::items::ItemLink;
    let root = Scratch::new();
    let (control, _) = rig_files(
        json!({"enabled":true,"tabs":[]}),
        Caps::default(),
        &retire_files(&root),
        main_of(|_, _| None),
    );
    let file = root.0.join("worker/report").to_string_lossy().into_owned();
    control
        .items()
        .add(ItemRecord {
            id: "review".into(),
            bot: "bot-ada".into(),
            status: "needs_you".into(),
            links: vec![ItemLink {
                kind: "file".into(),
                target: file.clone(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    let users = control.build_users().unwrap();
    assert!(users.sessions.is_empty());
    assert_eq!(
        control.working_folders(&users, &[]),
        std::collections::HashSet::from([file])
    );
    control
        .items()
        .change("review", |item| item.status = "canceled".into())
        .unwrap();
    let closed = control.build_users().unwrap();
    assert!(control.working_folders(&closed, &[]).is_empty());
}

/// A message to the saved session `path` that it does not have yet.
fn owe(control: &AgentControl, path: &str) {
    let command = || "prompt".to_owned();
    let (bot, now) = ("/s/bot.jsonl".to_owned(), control.now());
    let message = crate::agentctl::journal::send_outbox::OutboxSend::new(
        "owed".into(),
        Some(2),
        path.to_owned(),
        None,
        bot,
        command(),
        command(),
        now,
    );
    control.send_outbox.as_ref().unwrap().keep(message);
}

/// A Momo worktree `<root>/me/momo/workspaces/repo/<name>` on its own branch of `repo`.
fn momo_worktree(root: &Scratch, repo: &Path, name: &str) -> std::path::PathBuf {
    let checkout = crate::paths::workspaces_root(&root.0.join("me"))
        .join("repo")
        .join(name);
    std::fs::create_dir_all(checkout.parent().unwrap()).unwrap();
    crate::git::sh(
        repo,
        &[
            "worktree",
            "add",
            "-qb",
            name,
            checkout.to_str().unwrap(),
            "main",
        ],
    );
    checkout
}

/// Every worktree main was asked to remove safely.
fn removals_of(asked: &Asked) -> Vec<Value> {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, _)| method == "removeSafeWorktree")
        .map(|(_, args)| args.clone())
        .collect()
}

/// Every checkout main was asked to free of its build output, with the tab it excepted.
fn reclaims_of(asked: &Asked) -> Vec<(String, Value)> {
    let asked = asked.lock().unwrap();
    let reclaims = asked
        .iter()
        .filter(|(method, _)| method == "reclaimWorktree");
    reclaims
        .map(|(_, args)| {
            let branch = args["worktree"]["branch"].as_str().unwrap();
            (branch.to_owned(), args["tab"].clone())
        })
        .collect()
}

/// Lets the reclaims the last pass started ask main.
async fn settle() {
    for _ in 0..20 {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

/// Every tab the window was asked to close.
fn closes_of(asked: &Asked) -> Vec<String> {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, args)| method == "view" && args["event"]["how"] == "close")
        .filter_map(|(_, args)| args["event"]["tabId"].as_str().map(str::to_owned))
        .collect()
}

fn settled_checkout(control: &AgentControl, path: &str) -> bool {
    control.mem().stored_judged.get(&(None, path.into())) == Some(&f64::INFINITY)
}

/// Even if every retained conversation is a worker, a fresh process only needs
/// the catalog to rule out the main checkout. No in-memory verdict survives.
#[tokio::test]
async fn restarting_with_743_saved_workers_skips_their_transcripts_without_a_worktree() {
    let root = Scratch::new();
    let repo = root.0.join("repo");
    crate::git::repo_at(&repo);
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        ..retire_files(&root)
    };
    let paths: Vec<_> = (0..743).map(|i| format!("/s/review-{i}.jsonl")).collect();
    {
        let (control, _) = rig_files(json!({}), Caps::default(), &files, |_, _| Ok(Value::Null));
        let workers: Vec<_> = paths
            .iter()
            .map(|path| {
                json!({
                    "session":path,"origin":"opened","openedBySession":"/s/bot.jsonl","cwd":repo
                })
            })
            .collect();
        control.bots().add(
            serde_json::from_value(json!({
                "id":"ada","name":"Ada","folder":root.0,"home":"/s/bot.jsonl","workers":workers
            }))
            .unwrap(),
        );
    }
    for _ in 0..2 {
        let rows: Vec<_> = paths.iter().map(|path| row(path, &repo)).collect();
        let (control, asked) = rig_files(
            json!({"enabled":true}),
            Caps::default(),
            &files,
            main_of(move |method, _| match method {
                "stored" => Some(json!(rows)),
                "storedMessages" => Some(agent_run("Result: ok")),
                _ => None,
            }),
        );
        control.retire_stored_workers().await;
        control.retire_stored_workers().await;
        let log = asked.lock().unwrap();
        let calls = |method: &str| log.iter().filter(|(m, _)| m == method).count();
        assert_eq!(calls("storedMessages"), 0);
        assert_eq!(calls("stored"), 1);
        assert_eq!(calls("deleteStored"), 0);
        assert_eq!(calls("removeSafeWorktree"), 0);
        assert!(paths.iter().all(|path| settled_checkout(&control, path)));
    }
}

/// A tab closed before its item did. Its stored session stays in the catalog.
#[tokio::test]
async fn a_non_git_worker_whose_tab_closed_first_keeps_its_journal_after_item_done() {
    let root = Scratch::new();
    let home = root.0.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let native = "codex-thread-602";
    let journal = codex_ref(native);
    let deleted: Log = Arc::default();
    let (control, asked, bot) = {
        let (deleted, journal, home) = (deleted.clone(), journal.clone(), home.clone());
        ada(&root, Mails::default(), move |method, args| match method {
            "stored" => Some(json!([row(&journal, &home)])),
            "storedMessages" => Some(agent_run("Made 11 GLB files.\nResult: ok")),
            "deleteStored" => {
                deleted.lock().unwrap().push(args.clone());
                Some(Value::Null)
            }
            _ => None,
        })
        .await
    };
    // The worker's tab is gone: only the bot's chats are open.
    let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
    world["tabs"].as_array_mut().unwrap().truncate(3);
    let _world = World::new(&control, world);
    let added = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "add", "title": "Weapon GLB" }),
            None,
        )
        .await;
    assert!(!added.is_error, "{}", added.text);
    let item = control
        .items()
        .find(&bot, "#1")
        .unwrap()
        .unwrap()
        .id
        .clone();
    control
        .items()
        .commit_work(&item, work(native, "work-before"))
        .unwrap();

    let done = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "done", "item": item }),
            None,
        )
        .await;
    assert!(!done.is_error, "{}", done.text);
    control.retire_stored_workers().await;
    assert!(deletes(&deleted).is_empty());
    assert!(control.fates().of(&journal, None).is_none());
    let rows = control.host.stored(None, None).await.unwrap();
    assert_eq!(rows[0].path, journal);
    assert!(
        !control
            .host
            .stored_messages(&rows[0])
            .await
            .unwrap()
            .is_empty()
    );
    // Its tab was gone: nothing was closed for it.
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, args)| method == "view" && args["event"]["how"] == "close")
    );
}

/// ② A worker still running when the bot marks its item done is retired at its idle edge, even though the bot's own
/// turn still runs: the item's close is the bot's collection.
#[tokio::test]
async fn a_worker_running_at_item_done_retires_at_its_idle_edge_while_the_bot_works() {
    let root = Scratch::new();
    let home = root.0.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let deleted: Log = Arc::default();
    let (control, asked, bot) = {
        let deleted = deleted.clone();
        ada(&root, Mails::default(), move |method, args| match method {
            "deleteStored" => {
                deleted.lock().unwrap().push(args.clone());
                Some(Value::Null)
            }
            "exited" => Some(Value::Null),
            _ => None,
        })
        .await
    };
    let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
    world["parents"] = json!({ "work1": { "callerTabId": "bot1" } });
    world["tabs"][1]["busy"] = json!(true);
    world["tabs"][3] = tab(
        "work1",
        json!({ "title": "Weapon GLB", "cwd": home.to_string_lossy(), "sessionPath": "/s/work.jsonl",
                "autoClosable": true, "busy": true }),
    );
    let world = World::new(&control, world);
    let added = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "add", "title": "Weapon GLB" }),
            None,
        )
        .await;
    assert!(!added.is_error, "{}", added.text);
    let item = control
        .items()
        .find(&bot, "#1")
        .unwrap()
        .unwrap()
        .id
        .clone();
    control
        .items()
        .commit_work(&item, work("/s/work.jsonl", "work1"))
        .unwrap();

    let done = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "done", "item": item }),
            None,
        )
        .await;
    assert!(!done.is_error, "{}", done.text);
    // Still running: nothing closes, nothing is deleted.
    control.retire_stored_workers().await;
    assert!(deletes(&deleted).is_empty());

    // Its turn ends; the bot still works. The idle edge runs the opener's pass (`sweep_soon(parent)`).
    world.change(|world| {
        world["tabs"][3]["busy"] = json!(false);
        world["tabs"][3]["lastRun"] =
            json!({ "id": 1, "stopReason": "stop", "reply": "Made it.\nResult: ok" });
        world["tabs"][3]["closeTurn"] = json!({ "pool": 1, "entry": 2, "turn": 1 });
    });
    let (swept, closed) = tokio::join!(control.auto_close("bot1"), world.close_on_view(&asked));
    swept.unwrap();
    assert_eq!(closed.as_deref(), Some("work1"));
    assert!(deletes(&deleted).is_empty());
}

/// ③ What earlier launches left: a done item's worker with no tab, and a restored worker whose opener (the bot's
/// chat) is not back, both retire with the sweep.
#[tokio::test]
async fn the_sweep_retires_what_a_relaunch_left_of_finished_items() {
    let root = Scratch::new();
    let home = root.0.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let saved = codex_ref("codex-left-before");
    let deleted: Log = Arc::default();
    let reply = {
        let (deleted, saved, home) = (deleted.clone(), saved.clone(), home.clone());
        main_of(move |method, args| match method {
            "stored" => Some(json!([row(&saved, &home), row("/s/orphan.jsonl", &home)])),
            "storedMessages" => Some(agent_run("Rigged.\nResult: ok")),
            "deleteStored" => {
                deleted.lock().unwrap().push(args.clone());
                Some(Value::Null)
            }
            "exited" => Some(Value::Null),
            _ => None,
        })
    };
    let world = json!({
        "enabled": true,
        "tabs": [tab("orph1", json!({
            "title": "Facial rig", "cwd": home.to_string_lossy(), "sessionPath": "/s/orphan.jsonl",
            "status": "asleep", "autoClosable": true, "restored": true,
            "closeTurn": { "pool": 1, "entry": 2, "turn": 0 }
        }))],
        "windowOf": { "orph1": "w" },
        "parents": { "orph1": { "callerTabId": "bot-gone" } },
    });
    let (control, asked) = rig_files(world.clone(), Caps::default(), &bot_files(&root), reply);
    let world = World::new(&control, world);
    finished_item(
        &control,
        "item-left",
        "done",
        work("codex-left-before", "tab-gone"),
    );
    finished_item(
        &control,
        "item-orphan",
        "done",
        work("/s/orphan.jsonl", "orph1"),
    );

    // The sweep's stored pass: the tab-less one stays readable; the one a tab holds is the tab path's.
    control.retire_stored_workers().await;
    assert!(deletes(&deleted).is_empty());
    assert!(settled_checkout(&control, "codex-left-before"));

    // The sweep passes each opener; this one's tab is gone.
    let (swept, closed) = tokio::join!(control.auto_close("bot-gone"), world.close_on_view(&asked));
    swept.unwrap();
    assert_eq!(closed.as_deref(), Some("orph1"));
    assert!(deletes(&deleted).is_empty());
    assert!(settled_checkout(&control, "/s/orphan.jsonl"));
}

/// ④ The person's typing anywhere in a saved worker, an unlanded Momo worktree, a hidden session and a paired host's
/// session (whose folder cannot be read from here) stay, item done or not.
#[tokio::test]
async fn typed_sessions_unlanded_worktrees_and_unreadable_hosts_are_never_retired() {
    let root = Scratch::new();
    let home = root.0.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let repo = root.0.join("repo");
    crate::git::repo_at(&repo);
    let checkout = momo_worktree(&root, &repo, "worker");
    std::fs::write(checkout.join("README.md"), "unmerged\n").unwrap();
    crate::git::sh(&checkout, &["commit", "-qam", "unmerged work"]);
    let deleted: Log = Arc::default();
    let removals: Log = Arc::default();
    let stored_on: Log = Arc::default();
    let reply = {
        let (deleted, removals, stored_on) = (deleted.clone(), removals.clone(), stored_on.clone());
        let (home, checkout) = (home.clone(), checkout.clone());
        main_of(move |method, args| match method {
            "stored" => {
                stored_on.lock().unwrap().push(args["device"].clone());
                let mut hidden = row("/s/hidden.jsonl", &home);
                hidden["hidden"] = json!(true);
                Some(json!([
                    row("/s/typed.jsonl", &home),
                    row("/s/unmerged.jsonl", &checkout),
                    hidden
                ]))
            }
            "storedMessages" if args["session"]["path"] == "/s/typed.jsonl" => Some(json!([
                { "role": "user", "attribution": "agent",
                  "content": "<momo-agent-message from=\"Ada chat\">\nTidy art_refs\n</momo-agent-message>" },
                { "role": "assistant", "content": "Tidied.\nResult: ok", "stopReason": "stop" },
                { "role": "user", "content": "이 폴더는 남겨줘" },
                { "role": "assistant", "content": "남겨 두었습니다.", "stopReason": "stop" }
            ])),
            "storedMessages" => Some(agent_run("Done.\nResult: ok")),
            // Git keeps a branch whose commits never landed.
            "removeSafeWorktree" => {
                removals.lock().unwrap().push(args.clone());
                Some(Value::Null)
            }
            "deleteStored" => {
                deleted.lock().unwrap().push(args.clone());
                Some(Value::Null)
            }
            _ => None,
        })
    };
    let world = json!({ "enabled": true, "tabs": [tab("main0001", json!({ "sessionPath": "/s/boss.jsonl" }))],
                        "windowOf": { "main0001": "w" } });
    let (control, asked) = rig_files(
        world,
        Caps {
            services: super::super::super::host::Services::Desktop,
            ..Caps::default()
        },
        &retire_files(&root),
        reply,
    );
    finished_item(&control, "typed", "done", work("/s/typed.jsonl", "t1"));
    finished_item(
        &control,
        "unmerged",
        "done",
        work("/s/unmerged.jsonl", "t2"),
    );
    finished_item(&control, "hidden", "canceled", {
        let mut released = work("/s/hidden.jsonl", "t3");
        released.released = true;
        released
    });
    let mut remote = work("/s/remote.jsonl", "t4");
    remote.device = Some("studio".into());
    finished_item(&control, "remote", "done", remote);

    control.retire_stored_workers().await;
    control.retire_stored_workers().await;

    assert!(deletes(&deleted).is_empty(), "{:?}", deletes(&deleted));
    // Momo's worktree was offered to git's safe removal once (never forced), and git kept it.
    let removals = removals.lock().unwrap().clone();
    assert_eq!(removals.len(), 1, "{removals:?}");
    assert_eq!(removals[0]["worktree"]["branch"], "worker");
    // The checkout that stays gives back its build output, asked for once.
    settle().await;
    assert_eq!(
        reclaims_of(&asked),
        [("worker".to_owned(), Value::Null)],
        "only the finished worker's"
    );
    // A paired host's list is never read for it.
    assert!(stored_on.lock().unwrap().iter().all(Value::is_null));
}

/// A worker whose pull request landed on a branch its parent checkout does not follow (`test`) reads as unmerged here:
/// its tab and worktree stay. Its item's close asks for the idle output once per ended turn, including a worker
/// with past owner input. An open item or a current view still prevents this request.
#[tokio::test]
async fn a_done_items_unmerged_worktree_stays_and_gives_back_its_build_output() {
    let root = Scratch::new();
    let repo = root.0.join("repo");
    crate::git::repo_at(&repo);
    let names = ["finished", "open", "typed", "looked", "used"];
    let trees = names.map(|name| {
        let checkout = momo_worktree(&root, &repo, name);
        std::fs::write(checkout.join("README.md"), name).unwrap();
        crate::git::sh(&checkout, &["commit", "-qam", name]);
        checkout
    });
    let reply = main_of(move |method, args| match method {
        "reclaimWorktree" if args["tab"] == "used" => Some(Value::Null),
        "reclaimWorktree" if args["tab"] == "typed" => Some(json!({"bytes":0,"count":0})),
        "reclaimWorktree" => Some(json!({ "bytes": 9, "count": 2 })),
        _ => None,
    });
    let mut tabs = vec![tab("bot1", json!({ "sessionPath": "/s/bot.jsonl" }))];
    let mut parents = json!({});
    for (name, checkout) in names.iter().zip(&trees) {
        parents[name] = json!({ "callerTabId": "bot1" });
        tabs.push(tab(
            name,
            json!({ "title": name, "cwd": checkout, "sessionPath": format!("/s/{name}.jsonl"),
                    "autoClosable": true, "userTouched": *name == "typed", "looked": *name == "looked",
                    "worktree": { "path": checkout, "branch": name, "baseCwd": repo },
                    "lastRun": { "id": 1, "stopReason": "stop", "reply": "Merged into test.\nResult: ok" },
                    "closeTurn": { "pool": 1, "entry": 2, "turn": 1 } }),
        ));
    }
    let world =
        json!({ "enabled": true, "tabs": tabs, "parents": parents, "windowOf": { "bot1": "w" } });
    let caps = Caps {
        services: super::super::super::host::Services::Desktop,
        ..Caps::default()
    };
    let (control, asked) = rig_files(world.clone(), caps, &retire_files(&root), reply);
    let world = World::new(&control, world);
    for name in names {
        let status = if name == "open" { "working" } else { "done" };
        finished_item(
            &control,
            name,
            status,
            work(&format!("/s/{name}.jsonl"), name),
        );
    }
    let sorted = || {
        let mut reclaims = reclaims_of(&asked);
        reclaims.sort_by(|a, b| a.0.cmp(&b.0));
        reclaims
    };

    for _ in 0..2 {
        control.auto_close("bot1").await.unwrap();
        settle().await;
    }
    let first = [
        ("finished".to_owned(), json!("finished")),
        ("typed".to_owned(), json!("typed")),
        ("used".to_owned(), json!("used")),
    ];
    assert_eq!(sorted(), first);
    // Finding no output or only a subset this time must not permanently
    // suppress another attempt for the same finished turn.
    for index in [2, 0, 4] {
        let path = trees[index].to_str().unwrap();
        let after = control.mem().reclaim_after[path].1;
        assert!(
            after.is_finite() && after > control.now(),
            "{}",
            names[index]
        );
    }
    assert!(closes_of(&asked).is_empty() && removals_of(&asked).is_empty());

    // The worker is handed more work and builds again.
    world.change(|world| {
        let finished = &mut world["tabs"][1];
        finished["lastRun"]["id"] = json!(2);
        finished["closeTurn"]["turn"] = json!(2);
    });
    control.auto_close("bot1").await.unwrap();
    settle().await;
    let branches: Vec<_> = sorted().into_iter().map(|(branch, _)| branch).collect();
    assert_eq!(branches, ["finished", "finished", "typed", "used"]);
}

/// Main reads the checkout for a while before it moves anything, and asks again then. Whatever took the worker up
/// meanwhile answers no, and the ask answers nothing once it is over.
#[tokio::test]
async fn a_worker_taken_up_again_answers_no_to_the_reclaim_under_way() {
    type Change = fn(&AgentControl, &World);
    let changes: [(&str, Change); 8] = [
        ("nothing", |_, _| {}),
        ("a message owed", |control, _| {
            owe(control, "/s/finished.jsonl");
        }),
        ("item open again", |control, _| {
            let reopen = |row: &mut ItemRecord| row.status = "working".into();
            control.items().change("finished", reopen).unwrap();
        }),
        ("a new turn", |_, world| {
            world.change(|world| world["tabs"][1]["closeTurn"]["turn"] = json!(2));
        }),
        ("running", |_, world| {
            world.change(|world| world["tabs"][1]["busy"] = json!(true));
        }),
        ("typed into", |_, world| {
            world.change(|world| world["tabs"][1]["userTouched"] = json!(true));
        }),
        ("looked at", |_, world| {
            world.change(|world| world["tabs"][1]["looked"] = json!(true));
        }),
        ("closed", |_, world| {
            world.change(|world| {
                world["tabs"].as_array_mut().unwrap().remove(1);
            });
        }),
    ];
    for (what, change) in changes {
        let root = Scratch::new();
        let repo = root.0.join("repo");
        crate::git::repo_at(&repo);
        let checkout = momo_worktree(&root, &repo, "finished");
        std::fs::write(checkout.join("README.md"), "finished").unwrap();
        crate::git::sh(&checkout, &["commit", "-qam", "finished"]);
        let during: Arc<Mutex<Option<(AgentControl, World)>>> = Arc::default();
        let answers: Arc<Mutex<Vec<(u64, bool, bool)>>> = Arc::default();
        let (rig, heard) = (during.clone(), answers.clone());
        let reply = main_of(move |method, args| {
            if method != "reclaimWorktree" {
                return None;
            }
            let ask = args["ask"].as_u64().unwrap();
            assert_eq!(args["closeTurn"]["turn"], 1);
            let before = crate::reclaim::still(ask);
            if let Some((control, world)) = &*rig.lock().unwrap() {
                change(control, world);
            }
            let after = crate::reclaim::still(ask);
            heard.lock().unwrap().push((ask, before, after));
            Some(Value::Null)
        });
        let world = json!({
            "enabled": true, "windowOf": { "bot1": "w" },
            "parents": { "finished": { "callerTabId": "bot1" } },
            "tabs": [
                tab("bot1", json!({ "sessionPath": "/s/bot.jsonl" })),
                tab("finished", json!({
                    "title": "finished", "cwd": checkout, "sessionPath": "/s/finished.jsonl",
                    "autoClosable": true, "closeTurn": { "pool": 1, "entry": 2, "turn": 1 },
                    "worktree": { "path": checkout, "branch": "finished", "baseCwd": repo },
                    "lastRun": { "id": 1, "stopReason": "stop", "reply": "Merged into test.\nResult: ok" },
                })),
            ],
        });
        let caps = Caps {
            services: super::super::super::host::Services::Desktop,
            ..Caps::default()
        };
        let (control, _) = rig_files(world.clone(), caps, &retire_files(&root), reply);
        let shown = World::new(&control, world);
        finished_item(
            &control,
            "finished",
            "done",
            work("/s/finished.jsonl", "finished"),
        );
        *during.lock().unwrap() = Some((control.clone(), shown));
        control.auto_close("bot1").await.unwrap();
        settle().await;
        let answers = answers.lock().unwrap().clone();
        let [(ask, before, after)] = answers[..] else {
            panic!("{what}: {answers:?}");
        };
        assert!(before, "{what}");
        assert_eq!(after, what == "nothing", "{what}");
        assert!(!crate::reclaim::still(ask), "{what}: the ask is over");
    }
}

/// What a cleanup has to know of a folder is in `momo_sessions` itself: each session there with its item as the board has
/// it, at rest or not, and whether the person typed into it, for open and saved sessions alike.
#[tokio::test]
async fn momo_sessions_of_a_folder_tells_what_a_cleanup_has_to_confirm() {
    let root = Scratch::new();
    let folder = root.0.join("tree");
    let (at, here) = (folder.clone(), folder.to_string_lossy().into_owned());
    let reply = main_of(move |method, args| match method {
        "stored" => Some(json!([
            row("/s/over.jsonl", &at),
            row("/s/words.jsonl", &at),
            row("/s/lost.jsonl", &at),
            row("/s/nobodys.jsonl", &at),
            row("/s/typing.jsonl", &at),
            row("/s/unassigned.jsonl", &at),
            row(&codex_ref("codex-over"), &at),
            row(&codex_ref("codex-nobodys"), &at)
        ])),
        "storedMessages" => Some(match args["session"]["path"].as_str().unwrap() {
            "/s/words.jsonl" | "/s/unassigned.jsonl" => typed_run(),
            "/s/lost.jsonl" => json!([]),
            _ => agent_run("Done.\nResult: ok"),
        }),
        _ => None,
    });
    let open = |id: &str, typed: bool| {
        tab(
            id,
            json!({ "title": id, "cwd": here, "sessionPath": format!("/s/{id}.jsonl"), "userTouched": typed }),
        )
    };
    let world = json!({ "enabled": true, "windowOf": { "bot1": "w", "typing": "w", "again": "w2", "unassigned": "w" },
                        "tabs": [tab("bot1", json!({ "sessionPath": "/s/bot.jsonl" })),
                                 open("typing", true), open("again", false), open("unassigned", false)] });
    let (control, asked) = rig_files(world, Caps::default(), &retire_files(&root), reply);
    for (name, status) in [
        ("over", "done"),
        ("words", "done"),
        ("lost", "canceled"),
        ("typing", "done"),
        ("again", "working"),
    ] {
        let mut worked = work(&format!("/s/{name}.jsonl"), name);
        worked.released = status == "canceled";
        finished_item(&control, name, status, worked);
    }
    finished_item(&control, "native", "done", work("codex-over", "native"));
    let list = async |args: Value| {
        let outcome = control.run("bot1", "momo_sessions", args, None).await;
        assert!(!outcome.is_error, "{}", outcome.text);
        outcome.text
    };
    let row_of = |text: &str, name: &str| {
        let rows = text.split("\n- ");
        let mut rows = rows.filter(|row| row.contains(name) && !row.contains("sessions "));
        rows.next()
            .unwrap_or_else(|| panic!("no {name}: {text}"))
            .to_owned()
    };
    let saved = list(json!({ "scope": "stored", "folder": here })).await;
    // The board has the conversation's own id, the list its journal's ref.
    let native = codex_ref("codex-over");
    for (name, status, typed) in [
        (
            native.as_str(),
            "is done;",
            "the user typed nothing into it",
        ),
        ("over", "is done;", "the user typed nothing into it"),
        ("words", "is done;", "the user typed into it"),
        (
            "lost",
            "is canceled;",
            "whether the user typed into it is not known",
        ),
    ] {
        let row = row_of(&saved, name);
        assert!(row.contains(status) && row.contains(typed), "{name}: {row}");
    }
    for name in ["/s/nobodys", &codex_ref("codex-nobodys")] {
        assert!(
            row_of(&saved, name).contains("the user typed nothing into it"),
            "{saved}"
        );
    }
    let shown = list(json!({ "scope": "app", "folder": here })).await;
    for list in [&saved, &shown] {
        for name in ["unassigned", "typing"] {
            let row = row_of(list, name);
            assert!(row.contains("the user typed into it"), "{row}");
            assert!(row.contains("auto-close blocked"), "{row}");
            assert_eq!(
                row.contains("no item binding"),
                name == "unassigned",
                "{row}"
            );
            assert!(!row.contains("이 폴더는"), "{row}");
        }
    }
    let typing = row_of(&shown, "typing");
    assert!(
        typing.contains("is done; the user typed into it"),
        "{typing}"
    );
    assert!(row_of(&shown, "again").contains("is working;"), "{shown}");
    // Nobody asked of a folder: no transcript is read for it.
    let all = list(json!({ "scope": "stored" })).await;
    assert!(!all.contains("the user typed"), "{all}");
    assert!(closes_of(&asked).is_empty());
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(name, _)| matches!(name.as_str(), "deleteStored" | "deleteSession"))
    );
}

/// The same for a worker no tab holds any more: its item, an open of it, a message on its way to it and what the person
/// typed there in a tab that is closed again. Its transcript is a session file or a native conversation's journal.
#[tokio::test]
async fn a_saved_worker_somebody_needs_again_answers_no_to_the_reclaim_under_way() {
    type Change = fn(&AgentControl, &World, &str, &Path);
    let changes: [(&str, Change); 6] = [
        ("nothing", |_, _, _, _| {}),
        ("typed into and closed", |_, _, _, file| {
            let mut file = std::fs::OpenOptions::new().append(true).open(file).unwrap();
            std::io::Write::write_all(&mut file, b"typed\n").unwrap();
        }),
        ("no transcript any more", |_, _, _, file| {
            std::fs::remove_file(file).unwrap();
        }),
        ("item open again", |control, _, _, _| {
            let reopen = |row: &mut ItemRecord| row.status = "working".into();
            control.items().change("saved", reopen).unwrap();
        }),
        ("a message owed", |control, _, session, _| {
            owe(control, session);
        }),
        ("opened", |_, world, session, _| {
            let opened = tab("again", json!({ "sessionPath": session }));
            world.change(|world| world["tabs"].as_array_mut().unwrap().push(opened));
        }),
    ];
    for ((what, change), native) in changes
        .into_iter()
        .flat_map(|change| [(change, false), (change, true)])
    {
        let root = Scratch::new();
        let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
        let (session, listed, file) = if native {
            let id = cli_journal_id(codex, "codex-saved");
            let file = root.0.join("agent-journals").join(format!("{id}.jsonl"));
            ("codex-saved".to_owned(), codex_ref("codex-saved"), file)
        } else {
            let file = root.0.join("s/saved.jsonl");
            let path = file.to_string_lossy().into_owned();
            (path.clone(), path, file)
        };
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "saved\n").unwrap();
        let repo = root.0.join("repo");
        crate::git::repo_at(&repo);
        let checkout = momo_worktree(&root, &repo, "saved");
        std::fs::write(checkout.join("README.md"), "saved").unwrap();
        crate::git::sh(&checkout, &["commit", "-qam", "saved"]);
        let during: Arc<Mutex<Option<(AgentControl, World)>>> = Arc::default();
        let answers: Arc<Mutex<Vec<(bool, bool)>>> = Arc::default();
        let (rig, heard) = (during.clone(), answers.clone());
        let named = session.clone();
        let reply = main_of(move |method, args| match method {
            "stored" => Some(json!([row(&listed, &checkout)])),
            "storedMessages" => Some(agent_run("Done.\nResult: ok")),
            "removeSafeWorktree" => Some(Value::Null),
            "reclaimWorktree" => {
                let ask = args["ask"].as_u64().unwrap();
                let before = crate::reclaim::still(ask);
                if let Some((control, world)) = &*rig.lock().unwrap() {
                    change(control, world, &named, &file);
                }
                let after = crate::reclaim::still(ask);
                heard.lock().unwrap().push((before, after));
                Some(Value::Null)
            }
            _ => None,
        });
        let world = json!({ "enabled": true, "windowOf": { "main0001": "w" },
                            "tabs": [tab("main0001", json!({ "sessionPath": "/s/boss.jsonl" }))] });
        let caps = Caps {
            services: super::super::super::host::Services::Desktop,
            ..Caps::default()
        };
        let files = Files {
            bots: Some(root.0.join("bots.json")),
            ..retire_files(&root)
        };
        let (control, _) = rig_files(world.clone(), caps, &files, reply);
        let shown = World::new(&control, world);
        finished_item(&control, "saved", "done", work(&session, "gone"));
        *during.lock().unwrap() = Some((control.clone(), shown));
        control.retire_stored_workers().await;
        settle().await;
        assert_eq!(
            *answers.lock().unwrap(),
            [(true, what == "nothing")],
            "{what}, native {native}"
        );
    }
}

/// A saved session somebody opened, wrote to and closed again while it was judged is not deleted either.
#[tokio::test]
async fn a_saved_worker_written_to_while_it_is_judged_is_not_deleted() {
    for written in [false, true] {
        let root = Scratch::new();
        let file = root.0.join("saved.jsonl");
        std::fs::write(&file, "saved\n").unwrap();
        let path = file.to_string_lossy().into_owned();
        let repo = root.0.join("repo");
        crate::git::repo_at(&repo);
        let checkout = momo_worktree(&root, &repo, "landed");
        let listed = path.clone();
        let deleted: Log = Arc::default();
        let log = deleted.clone();
        let reply = main_of(move |method, args| match method {
            "stored" => Some(json!([row(&listed, &checkout)])),
            "storedMessages" => {
                if written {
                    std::fs::write(&file, "saved\ntyped\n").unwrap();
                }
                Some(agent_run("Done.\nResult: ok"))
            }
            "removeSafeWorktree" => Some(json!({"removal":"removed"})),
            "deleteStored" => {
                log.lock().unwrap().push(args.clone());
                Some(Value::Null)
            }
            _ => None,
        });
        let world = json!({ "enabled": true, "windowOf": { "main0001": "w" },
                            "tabs": [tab("main0001", json!({ "sessionPath": "/s/boss.jsonl" }))] });
        let (control, asked) = rig_files(
            world,
            Caps {
                services: super::super::super::host::Services::Desktop,
                ..Caps::default()
            },
            &retire_files(&root),
            reply,
        );
        finished_item(&control, "saved", "done", work(&path, "gone"));
        control.retire_stored_workers().await;
        assert!(deletes(&deleted).is_empty());
        assert_eq!(removals_of(&asked).len(), usize::from(!written));
        assert_eq!(settled_checkout(&control, &path), !written);
    }
}

/// Legacy stores could bind the same worker twice. Closing either item must
/// leave the other one's run, tab, saved session and checkout alone, even
/// across an idle edge. The last close must still permit ordinary retirement.
async fn shared_close(action: &str, remaining: &str, link_only: bool) {
    use crate::agentctl::journal::items::ItemLink;
    let root = Scratch::new();
    let (ctl, asked, bot) = ada(&root, Mails::default(), |_, _| None).await;
    let path = "/s/work.jsonl";
    let mut world = bot_world(&ctl.bot_named("Ada").unwrap().folder);
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    world["tabs"][3]["autoClosable"] = json!(true);
    world["tabs"][3]["busy"] = json!(true);
    let world = World::new(&ctl, world);
    for (id, status) in [("closing", "working"), ("other", remaining)] {
        ctl.items()
            .add(ItemRecord {
                id: id.into(),
                bot: bot.clone(),
                title: id.into(),
                status: status.into(),
                session: "/s/bot.jsonl".into(),
                version: 1,
                work: (id == "closing" || !link_only).then(|| work(path, "work1")),
                links: vec![ItemLink {
                    kind: "session".into(),
                    target: path.into(),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
    }
    let close = |id: &str, action: &str| {
        let mut args = json!({"action":action,"item":id,"note":"Finished"});
        if action == "set" {
            args["status"] = json!("canceled");
        }
        ctl.run("bot1", "momo_item", args, None)
    };
    let result = close("closing", action).await;
    assert!(!result.is_error, "{}", result.text);
    let tab = ctl.host.state().tabs[3].clone();
    assert!(tab.busy);
    let protected = || {
        let items = ctl.items();
        assert_eq!(
            items.get("closing").unwrap().status,
            if action == "done" { "done" } else { "canceled" }
        );
        assert_eq!(items.get("other").unwrap().status, remaining);
        assert_eq!(items.get("other").unwrap().links[0].target, path);
        assert!(
            !items.revoked_worker(None, "work1", Some(path)),
            "{action}/{remaining}: shared session revoked"
        );
        assert!(
            !items.worker_session_finished(None, path),
            "{action}/{remaining}: saved session released"
        );
        assert!(items.finished_worker_sessions().is_empty());
        drop(items);
        assert_eq!(ctl.worker_item_finished(&tab), Some(false));
        for users in [ctl.checkout_users().unwrap(), ctl.build_users().unwrap()] {
            assert!(users.uses_session(path));
            assert!(
                ctl.working_folders(&users, &[row(path, &root.0)])
                    .contains(root.0.to_str().unwrap())
            );
        }
        assert!(closes_of(&asked).is_empty());
        assert!(!asked.lock().unwrap().iter().any(|(method, _)| matches!(
            method.as_str(),
            "endWorkerProcesses" | "release" | "deleteStored" | "removeSafeWorktree"
        )));
    };
    protected();
    world.change(|world| {
        world["tabs"][3]["busy"] = json!(false);
        world["tabs"][3]["lastRun"] = json!({"id":1,"stopReason":"stop","reply":"Result: ok"});
        world["tabs"][3]["closeTurn"] = json!({"pool":1,"entry":2,"turn":1});
    });
    ctl.auto_close("bot1").await.unwrap();
    ctl.retire_stored_workers().await;
    protected();
    let finish = async {
        let result = close("other", "done").await;
        assert!(!result.is_error, "{}", result.text);
        ctl.auto_close("bot1").await.unwrap();
    };
    let (_, closed) = tokio::join!(finish, world.close_on_view(&asked));
    assert_eq!(closed.as_deref(), Some("work1"));
    assert!(ctl.items().worker_session_finished(None, path));
    assert_eq!(ctl.worker_item_finished(&tab), Some(true));
    assert!(!ctl.checkout_users().unwrap().uses_session(path));
}

#[tokio::test]
async fn legacy_shared_done_working() {
    shared_close("done", "working", false).await;
}
#[tokio::test]
async fn legacy_shared_done_waiting() {
    shared_close("done", "waiting", false).await;
}
#[tokio::test]
async fn legacy_shared_cancel_working() {
    shared_close("cancel", "working", false).await;
}
#[tokio::test]
async fn legacy_shared_cancel_waiting() {
    shared_close("cancel", "waiting", false).await;
}
#[tokio::test]
async fn legacy_shared_link_done_working() {
    shared_close("done", "working", true).await;
}
#[tokio::test]
async fn legacy_shared_link_done_waiting() {
    shared_close("done", "waiting", true).await;
}
#[tokio::test]
async fn legacy_shared_link_cancel_working() {
    shared_close("cancel", "working", true).await;
}
#[tokio::test]
async fn legacy_shared_link_cancel_waiting() {
    shared_close("cancel", "waiting", true).await;
}

#[tokio::test]
async fn legacy_shared_set_canceled_working() {
    shared_close("set", "working", false).await;
}
#[tokio::test]
async fn legacy_shared_set_canceled_waiting() {
    shared_close("set", "waiting", false).await;
}
#[tokio::test]
async fn legacy_shared_set_canceled_link_working() {
    shared_close("set", "working", true).await;
}
#[tokio::test]
async fn legacy_shared_set_canceled_link_waiting() {
    shared_close("set", "waiting", true).await;
}

/// Workers bound to an item that is still open, or canceled before its worker was released, are never retired.
#[tokio::test]
async fn only_every_binding_finished_frees_a_worker_session() {
    let root = Scratch::new();
    let (control, _) = rig_files(json!({}), Caps::default(), &bot_files(&root), |_, _| {
        Ok(Value::Null)
    });
    finished_item(&control, "done", "done", work("/s/shared.jsonl", "a"));
    finished_item(&control, "open", "working", work("/s/shared.jsonl", "b"));
    finished_item(
        &control,
        "canceled",
        "canceled",
        work("/s/canceled.jsonl", "c"),
    );
    let mut earlier = work("/s/current.jsonl", "d");
    earlier.revoked_workers = serde_json::from_value(
        json!([{ "device": null, "tab": "old", "session": "/s/old.jsonl" }]),
    )
    .unwrap();
    finished_item(&control, "replaced", "done", earlier);
    let mut finished = control.items().finished_worker_sessions();
    finished.sort();
    assert_eq!(
        finished,
        vec![
            (None, "/s/current.jsonl".to_owned()),
            (None, "/s/old.jsonl".to_owned())
        ]
    );
}

/// A worker's restored tab as a real relaunch shows it before its bot's chat is back: the pool's creation flag kept,
/// no opener named (`autoClosable` off, no `parents` row), asleep on turn 0.
fn restored_worker(id: &str, session: &str, cwd: &Path) -> Value {
    tab(
        id,
        json!({ "title": id, "cwd": cwd.to_string_lossy(), "sessionPath": session, "status": "asleep",
                "agentWorker": true, "openedBySession": "/s/bot.jsonl",
                "closeTurn": { "pool": 1, "entry": 2, "turn": 0 } }),
    )
}

/// The person's own words, after the bot's brief.
fn typed_run() -> Value {
    json!([
        { "role": "user", "attribution": "agent",
          "content": "<momo-agent-message from=\"Ada chat\">\nTidy art_refs\n</momo-agent-message>" },
        { "role": "assistant", "content": "Tidied.\nResult: ok", "stopReason": "stop" },
        { "role": "user", "content": "이 폴더는 남겨줘" },
        { "role": "assistant", "content": "남겨 두었습니다.", "stopReason": "stop" }
    ])
}

/// ⑤ After a real relaunch the pool names a restored worker's opener only once its bot's chat is back. A bot whose chat
/// stays closed left the worker with no opener's pass to close it: the sweep retires it on its own, by the pool's
/// creation flag and its saved transcript. The person's reopened session, a typed one and an open item's stay.
#[tokio::test]
async fn a_restored_worker_whose_bot_chat_never_came_back_retires_with_the_sweep() {
    let root = Scratch::new();
    let home = root.0.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let deleted: Log = Arc::default();
    let reply = {
        let (deleted, home) = (deleted.clone(), home.clone());
        main_of(move |method, args| match method {
            "stored" => Some(json!([
                row("/s/left.jsonl", &home),
                row("/s/typed.jsonl", &home),
                row("/s/mine.jsonl", &home),
                row("/s/open.jsonl", &home)
            ])),
            "storedMessages" if args["session"]["path"] == "/s/typed.jsonl" => Some(typed_run()),
            "storedMessages" => Some(agent_run("Rigged.\nResult: ok")),
            "deleteStored" => {
                deleted.lock().unwrap().push(args.clone());
                Some(Value::Null)
            }
            "exited" => Some(Value::Null),
            _ => None,
        })
    };
    let mut mine = restored_worker("mine1", "/s/mine.jsonl", &home);
    // The person reopened a worker's saved session: it names its opener, but no agent's open made the tab.
    mine["agentWorker"] = json!(false);
    let world = json!({
        "enabled": true,
        "tabs": [
            restored_worker("left1", "/s/left.jsonl", &home),
            restored_worker("typed1", "/s/typed.jsonl", &home),
            mine,
            restored_worker("open1", "/s/open.jsonl", &home)
        ],
        "windowOf": { "left1": "w", "typed1": "w", "mine1": "w", "open1": "w" },
    });
    let (control, asked) = rig_files(world.clone(), Caps::default(), &retire_files(&root), reply);
    let world = World::new(&control, world);
    finished_item(&control, "left", "done", work("/s/left.jsonl", "left1"));
    finished_item(&control, "typed", "done", work("/s/typed.jsonl", "typed1"));
    finished_item(&control, "mine", "done", work("/s/mine.jsonl", "mine1"));
    finished_item(&control, "open", "working", work("/s/open.jsonl", "open1"));
    {
        let state = control.host.state();
        assert!(state.parents.is_empty());
        assert!(state.tabs.iter().all(|tab| !tab.auto_closable));
    }

    let (_, closed) = tokio::join!(control.retire_leftovers(), world.close_on_view(&asked));
    assert_eq!(closed.as_deref(), Some("left1"));
    control.retire_leftovers().await;

    assert!(deletes(&deleted).is_empty());
    assert_eq!(closes_of(&asked), vec!["left1".to_owned()]);
    assert_eq!(
        control
            .fates()
            .of("/s/left.jsonl", None)
            .map(|fate| fate.state),
        Some(FateState::Closed)
    );
}

/// ⑥ Only a worktree Momo made goes with a retired session. A worker that worked in the person's own linked worktree
/// (`worktree: false` in their checkout) keeps its saved session: the folder, its untracked file and its branch
/// are never offered to a removal. A subfolder of Momo's worktree that git cannot place now (a rebase stopped midway,
/// a detached HEAD) keeps its session rather than reading as a plain folder.
#[tokio::test]
async fn a_persons_own_worktree_is_never_removed_and_an_unreadable_momo_worktree_waits() {
    let root = Scratch::new();
    let repo = root.0.join("repo");
    crate::git::repo_at(&repo);
    let mine = root.0.join("mine");
    crate::git::sh(
        &repo,
        &[
            "worktree",
            "add",
            "-qb",
            "mine",
            mine.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(mine.join("README.md"), "the person's own work\n").unwrap();
    crate::git::sh(&mine, &["commit", "-qam", "mine"]);
    std::fs::create_dir_all(mine.join("src")).unwrap();
    std::fs::write(mine.join("notes.txt"), "untracked\n").unwrap();
    // A rebase stopped on a conflict: HEAD is detached until the person goes on.
    let rebasing = momo_worktree(&root, &repo, "rebasing");
    std::fs::write(rebasing.join("README.md"), "worker\n").unwrap();
    crate::git::sh(&rebasing, &["commit", "-qam", "worker"]);
    std::fs::write(repo.join("README.md"), "main\n").unwrap();
    crate::git::sh(&repo, &["commit", "-qam", "main"]);
    let stopped = std::process::Command::new("git")
        .args(["rebase", "main"])
        .current_dir(&rebasing)
        .env("GIT_EDITOR", "true")
        .output()
        .unwrap();
    assert!(!stopped.status.success());
    std::fs::create_dir_all(rebasing.join("src")).unwrap();
    let detached = momo_worktree(&root, &repo, "detached");
    crate::git::sh(&detached, &["checkout", "-q", "--detach"]);
    std::fs::create_dir_all(detached.join("src")).unwrap();

    let deleted: Log = Arc::default();
    let reply = {
        let deleted = deleted.clone();
        let (mine, rebasing, detached) = (mine.clone(), rebasing.clone(), detached.clone());
        main_of(move |method, args| match method {
            "stored" => Some(json!([
                row("/s/mine.jsonl", &mine.join("src")),
                row("/s/rebasing.jsonl", &rebasing.join("src")),
                row("/s/detached.jsonl", &detached.join("src"))
            ])),
            "storedMessages" => Some(agent_run("Done.\nResult: ok")),
            "removeSafeWorktree" => Some(json!({ "removed": true })),
            "deleteStored" => {
                deleted.lock().unwrap().push(args.clone());
                Some(Value::Null)
            }
            _ => None,
        })
    };
    let world = json!({ "enabled": true, "tabs": [tab("main0001", json!({ "sessionPath": "/s/boss.jsonl" }))],
                        "windowOf": { "main0001": "w" } });
    let (control, asked) = rig_files(
        world,
        Caps {
            services: super::super::super::host::Services::Desktop,
            ..Caps::default()
        },
        &retire_files(&root),
        reply,
    );
    finished_item(&control, "mine", "done", work("/s/mine.jsonl", "t1"));
    finished_item(
        &control,
        "rebasing",
        "done",
        work("/s/rebasing.jsonl", "t2"),
    );
    finished_item(
        &control,
        "detached",
        "done",
        work("/s/detached.jsonl", "t3"),
    );

    control.retire_stored_workers().await;

    assert!(deletes(&deleted).is_empty());
    assert!(settled_checkout(&control, "/s/mine.jsonl"));
    assert!(!settled_checkout(&control, "/s/rebasing.jsonl"));
    assert!(!settled_checkout(&control, "/s/detached.jsonl"));
    assert!(removals_of(&asked).is_empty(), "{:?}", removals_of(&asked));
    assert!(mine.join("notes.txt").exists());
    assert!(
        !crate::git::sh(&repo, &["branch", "--list", "mine"])
            .trim()
            .is_empty()
    );
    assert!(rebasing.join("src").exists() && detached.join("src").exists());
}

/// Hardening of the gone opener's pass: what keeps a child on the tab path keeps it here (a view, a cut-off turn, a
/// recovery, a moved session, its own children), and so does a tab that changed while its transcript was read.
#[tokio::test]
async fn a_gone_openers_worker_closes_only_as_the_tab_path_would() {
    let root = Scratch::new();
    let home = root.0.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let shown: Arc<std::sync::OnceLock<(AgentControl, Value)>> = Arc::default();
    let reply = {
        let (home, shown) = (home.clone(), shown.clone());
        main_of(move |method, args| match method {
            "stored" => Some(json!([row("/s/seen.jsonl", &home)])),
            "storedMessages" => {
                // The person moves the worker's session to another computer while its transcript is read.
                if args["session"]["path"] == "/s/seen.jsonl"
                    && let Some((control, world)) = shown.get()
                {
                    let mut world = world.clone();
                    world["tabs"][0]["sessionMoved"] = json!(true);
                    crate::ports::apply_state(control.host.port(), 900, &world.to_string())
                        .unwrap();
                }
                Some(agent_run("Done.\nResult: ok"))
            }
            "deleteStored" | "exited" => Some(Value::Null),
            _ => None,
        })
    };
    let orphan = |id: &str, extra: Value| {
        let mut tab = tab(
            id,
            json!({ "cwd": home.to_string_lossy(), "sessionPath": format!("/s/{id}.jsonl"), "status": "asleep",
                    "autoClosable": true, "agentWorker": true, "restored": true,
                    "closeTurn": { "pool": 1, "entry": 2, "turn": 0 } }),
        );
        for (key, value) in extra.as_object().unwrap() {
            tab[key] = value.clone();
        }
        tab
    };
    let tabs = vec![
        orphan("seen", json!({})),
        orphan("viewing", json!({ "viewing": true })),
        orphan("cutoff", json!({ "cutOff": "turn-1" })),
        orphan("settling", json!({ "settling": true })),
        orphan("moved", json!({ "sessionMoved": true })),
        orphan("parent", json!({})),
        orphan("kid", json!({ "status": "ready" })),
    ];
    let ids: Vec<String> = tabs
        .iter()
        .map(|tab| tab["tabId"].as_str().unwrap().to_owned())
        .collect();
    let mut parents = serde_json::Map::new();
    let mut window_of = serde_json::Map::new();
    for id in &ids {
        let opener = if id == "kid" { "parent" } else { "bot-gone" };
        parents.insert(id.clone(), json!({ "callerTabId": opener }));
        window_of.insert(id.clone(), json!("w"));
    }
    let world = json!({ "enabled": true, "tabs": tabs, "parents": parents, "windowOf": window_of });
    let (control, asked) = rig_files(world.clone(), Caps::default(), &retire_files(&root), reply);
    shown.set((control.clone(), world.clone())).ok().unwrap();
    crate::ports::apply_state(control.host.port(), 100, &world.to_string()).unwrap();
    for id in &ids {
        finished_item(&control, id, "done", work(&format!("/s/{id}.jsonl"), id));
    }

    control.auto_close("bot-gone").await.unwrap();

    assert!(closes_of(&asked).is_empty(), "{:?}", closes_of(&asked));
}

/// Hardening of the stored pass: an owner who reopens the item while the host is asked keeps the worker's session
/// and its Momo worktree, whatever was asked before.
#[tokio::test]
async fn an_item_reopened_mid_retirement_keeps_its_workers_session_and_worktree() {
    let root = Scratch::new();
    let home = root.0.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let repo = root.0.join("repo");
    crate::git::repo_at(&repo);
    let checkout = momo_worktree(&root, &repo, "landed");
    let deleted: Log = Arc::default();
    let reopen: Arc<std::sync::OnceLock<AgentControl>> = Arc::default();
    let reply = {
        let (deleted, reopen, home, checkout) = (
            deleted.clone(),
            reopen.clone(),
            home.clone(),
            checkout.clone(),
        );
        main_of(move |method, args| {
            let reopened = |id: &str| {
                let control = reopen.get().unwrap();
                control
                    .items()
                    .change(id, |item| item.status = "working".into())
                    .unwrap();
            };
            match method {
                "stored" => Some(json!([
                    row("/s/plain.jsonl", &home),
                    row("/s/tree.jsonl", &checkout)
                ])),
                "storedMessages" => {
                    match args["session"]["path"].as_str() {
                        Some("/s/plain.jsonl") => reopened("plain"),
                        Some("/s/tree.jsonl") => reopened("tree"),
                        _ => {}
                    }
                    Some(agent_run("Done.\nResult: ok"))
                }
                "removeSafeWorktree" => Some(json!({ "removed": true })),
                "deleteStored" => {
                    deleted.lock().unwrap().push(args.clone());
                    Some(Value::Null)
                }
                _ => None,
            }
        })
    };
    let world = json!({ "enabled": true, "tabs": [tab("main0001", json!({ "sessionPath": "/s/boss.jsonl" }))],
                        "windowOf": { "main0001": "w" } });
    let (control, asked) = rig_files(
        world,
        Caps {
            services: super::super::super::host::Services::Desktop,
            ..Caps::default()
        },
        &retire_files(&root),
        reply,
    );
    reopen.set(control.clone()).ok().unwrap();
    finished_item(&control, "plain", "done", work("/s/plain.jsonl", "t1"));
    finished_item(&control, "tree", "done", work("/s/tree.jsonl", "t2"));

    control.retire_stored_workers().await;

    assert!(deletes(&deleted).is_empty(), "{:?}", deletes(&deleted));
    assert!(removals_of(&asked).is_empty(), "{:?}", removals_of(&asked));
    assert!(checkout.exists());
}

/// v0.18.35's `win-e2e (3)`: someone opened a closed worker while its worktree was being removed. The host refused, no
/// tab was left to hold the session, and the pass deleted it. It stays until a tab opened it and closed again.
#[tokio::test]
async fn a_session_whose_reopening_the_removal_refused_is_not_deleted() {
    use crate::sessions::deleted as marks;
    let root = Scratch::new();
    let repo = root.0.join("repo");
    crate::git::repo_at(&repo);
    let checkout = momo_worktree(&root, &repo, "landed");
    let file = root.0.join("worker.jsonl").to_string_lossy().into_owned();
    let deleted: Log = Arc::default();
    let reply = {
        let (deleted, checkout, file) = (deleted.clone(), checkout.clone(), file.clone());
        let refuse = std::sync::Once::new();
        main_of(move |method, args| match method {
            "stored" => Some(json!([row(&file, &checkout)])),
            "storedMessages" => Some(agent_run("Done.\nResult: ok")),
            "removeSafeWorktree" => {
                refuse.call_once(|| marks::ask(&file, None));
                Some(json!({ "removal": "removed" }))
            }
            "deleteStored" => {
                deleted.lock().unwrap().push(args.clone());
                Some(Value::Null)
            }
            _ => None,
        })
    };
    let world = json!({ "enabled": true, "tabs": [tab("main0001", json!({ "sessionPath": "/s/boss.jsonl" }))],
                        "windowOf": { "main0001": "w" } });
    let (control, asked) = rig_files(
        world,
        Caps {
            services: super::super::super::host::Services::Desktop,
            ..Caps::default()
        },
        &retire_files(&root),
        reply,
    );
    finished_item(&control, "tree", "done", work(&file, "t1"));

    control.retire_stored_workers().await;
    assert_eq!(removals_of(&asked).len(), 1);
    assert!(deletes(&deleted).is_empty(), "{:?}", deletes(&deleted));

    // Nor by a later sweep, which leaves its worktree alone too.
    control.retire_stored_workers().await;
    assert_eq!(removals_of(&asked).len(), 1);
    assert!(deletes(&deleted).is_empty(), "{:?}", deletes(&deleted));

    marks::opened(&file);
    control.retire_stored_workers().await;
    assert!(deletes(&deleted).is_empty());
    assert_eq!(removals_of(&asked).len(), 2);
}

/// The spellings Windows gives one session file (a drive letter's case, `\` or `/`, a `\\?\` prefix) are one worker
/// session: an open item that names it any way keeps it, and finished ones list it once.
#[tokio::test]
async fn one_session_file_spelled_differently_is_one_worker_session() {
    let root = Scratch::new();
    let (control, _) = rig_files(json!({}), Caps::default(), &bot_files(&root), |_, _| {
        Ok(Value::Null)
    });
    finished_item(
        &control,
        "done",
        "done",
        work(r"C:\Users\admin\.codex\kept.jsonl", "a"),
    );
    finished_item(
        &control,
        "open",
        "working",
        work("c:/Users/admin/.codex/kept.jsonl", "b"),
    );
    finished_item(
        &control,
        "first",
        "done",
        work(r"C:\Users\admin\.codex\twice.jsonl", "c"),
    );
    finished_item(
        &control,
        "again",
        "done",
        work(r"\\?\c:\Users\admin\.codex\twice.jsonl", "d"),
    );
    let items = control.items();
    assert_eq!(
        items.finished_worker_sessions(),
        vec![(None, r"C:\Users\admin\.codex\twice.jsonl".to_owned())]
    );
    assert!(items.worker_session_finished(None, "c:/Users/admin/.codex/twice.jsonl"));
    assert!(!items.worker_session_finished(None, r"C:\Users\admin\.codex\kept.jsonl"));
    assert!(!items.worker_session_finished(None, r"C:\Users\admin\.codex\never.jsonl"));
}

/// #902: a bot's review can end with a decision, and a working item's code can
/// already be in dev. Neither needs throwaway. A wait still belongs to the worker.
#[tokio::test]
async fn bot_workers_require_a_delivered_finish_before_retirement() {
    for (case, kind, status, retire) in [
        ("restored-known-parent", "", Some("done"), true),
        ("restored-shared", "", Some("done"), true),
        ("aborted", "", Some("done"), true),
        ("aborted-review", "", Some("working"), true),
        ("plain-spawn", "", None, true),
        ("failed-spawn", "", None, true),
        ("draft-spawn", "", None, false),
        ("dirty-spawn", "", None, false),
        ("unmerged-spawn", "", None, false),
        ("review", "review", None, true),
        ("done", "done", Some("working"), false),
        ("review-holder", "done", Some("working"), true),
        ("no-commits", "done", Some("working"), false),
        ("throwaway", "done", Some("working"), true),
        ("closed", "done", Some("done"), true),
        ("question", "question", None, false),
        ("blocked", "blocked", Some("working"), false),
        ("closed-wait", "blocked", Some("done"), false),
        ("cancel", "done", Some("canceled"), false),
        ("unreported", "", Some("done"), false),
        ("restored", "", None, true),
        ("restored-looked", "", Some("done"), false),
        ("restored-wait", "", None, false),
        ("restored-prompt", "", None, false),
        ("restored-new-work", "", None, false),
    ] {
        let root = Scratch::new();
        let deleted: Log = Arc::default();
        let (control, asked, _) = {
            let deleted = deleted.clone();
            ada(&root, Mails::default(), move |method, args| match method {
                "deleteStored" => {
                    deleted.lock().unwrap().push(args.clone());
                    Some(Value::Null)
                }
                "storedMessages" if case == "restored-prompt" => Some(typed_run()),
                "storedMessages" if case == "restored-wait" => Some(json!([
                    {"role":"assistant","content":[{"type":"toolCall","id":"q","name":"mcp__momo__momo_report","arguments":{"kind":"question"}}]},
                    {"role":"assistant","content":"Waiting.\nResult: ok","stopReason":"stop"}
                ])),
                "storedMessages" if case == "restored-new-work" => {
                    let mut run = agent_run("Done.");
                    run.as_array_mut().unwrap().push(json!({"role":"user","attribution":"agent","content":"Now do this."}));
                    Some(run)
                }
                "storedMessages" => Some(json!([
                    {"role":"user","attribution":"agent","content":"Review this."},
                    {"role":"assistant","content":"Reviewed.\nResult: ok","stopReason":"stop"}
                ])),
                "landing" => Some(json!({"hasWork":case=="done","landed":case!="unmerged-spawn","clean":case!="dirty-spawn"})),
                "removeSafeWorktree" => Some(json!({"removal":"removed"})),
                "exited" => Some(Value::Null),
                _ => None,
            })
            .await
        };
        let folder = control.bot_named("Ada").unwrap().folder;
        let mut state = bot_world(&folder);
        state["parents"] = json!({"work1":{"callerTabId":"bot1"}});
        state["tabs"][1]["busy"] = json!(true);
        let restored = case.starts_with("restored");
        state["tabs"][3] = tab(
            "work1",
            json!({
                "sessionPath":"/s/work.jsonl", "agentWorker":true, "autoClosable":true,
                "worktree":worktree("momo/agent/review"),
                "status":if restored {"asleep"} else {"ready"}, "restored":restored && !matches!(case, "restored-known-parent" | "restored-shared"),
                "looked":case=="restored-looked",
                "closeTurn":{"pool":1,"entry":2,"turn":if restored {0} else {1}},
            }),
        );
        if !restored {
            state["tabs"][3]["lastRun"] = json!({"id":1,"stopReason":"stop","reply":if case=="unreported" {"Still checking."} else {"Reviewed.\nResult: ok"}});
        }
        if matches!(case, "restored-shared" | "plain-spawn" | "failed-spawn") {
            state["tabs"][3]["worktree"] = Value::Null;
        }
        if matches!(case, "aborted" | "failed-spawn" | "aborted-review") {
            state["tabs"][3]["lastRun"] = json!({"id":1,"stopReason":"aborted"});
        }
        if case == "plain-spawn" {
            state["tabs"][3]["lastRun"]["reply"] = json!("Reviewed the changes.");
        }
        if case == "draft-spawn" {
            state["tabs"][3]["userTouched"] = json!(true);
        }
        if case.ends_with("-spawn") {
            let bot = control.bot_named("Ada").unwrap();
            let worker = serde_json::from_value(json!({"session":"/s/work.jsonl","origin":"opened","openedBySession":"/s/bot.jsonl"})).unwrap();
            control
                .bots()
                .observe_worker(Some(&bot.id), "work1", worker);
        }
        let world = World::new(&control, state);
        if let Some(status) = status {
            let mut holder = work("/s/work.jsonl", "work1");
            holder.review = matches!(case, "review-holder" | "aborted-review");
            finished_item(&control, "test", status, holder);
        }
        if case == "throwaway" {
            control.mem().throwaway.insert("work1".into());
        }
        if !kind.is_empty() {
            let report = control
                .run(
                    "work1",
                    "momo_report",
                    json!({"kind":kind,"text":"Decision."}),
                    None,
                )
                .await;
            assert!(!report.is_error, "{case}: {}", report.text);
        }
        let sweep = async {
            control.auto_close("bot1").await.unwrap();
            control.auto_close("bot1").await.unwrap();
        };
        if retire {
            let (_, closed) = tokio::join!(sweep, world.close_on_view(&asked));
            assert_eq!(closed.as_deref(), Some("work1"), "{case}");
            assert!(deletes(&deleted).is_empty(), "{case}");
        } else {
            sweep.await;
            assert!(deletes(&deleted).is_empty(), "{case}");
            assert!(
                !asked
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(method, args)| method == "removeSafeWorktree"
                        || (method == "view" && args["event"]["how"] == "close")),
                "{case}"
            );
        }
        if restored {
            assert_eq!(
                mails_to(&asked, "bot1")
                    .iter()
                    .any(|mail| mail["details"]["kind"] == "done"),
                retire,
                "{case}"
            );
        }
    }
}

#[tokio::test]
async fn an_orphan_review_requires_a_bot_spawn_and_a_saved_delivery() {
    use crate::agentctl::journal::bots::WorkerOrigin;
    let root = Scratch::new();
    let (control,asked,bot) = ada(&root, Mails::default(), |method,args| match method {
        "storedMessages" if args["session"]["path"] == "/s/pending.jsonl" => Some(json!([
            {"role":"assistant","content":[{"type":"toolCall","id":"end","name":"momo_report","arguments":{"kind":"done"}}]},
            {"role":"assistant","content":"Result: ok"}
        ])),
        "storedMessages" => Some(agent_run("APPROVE")),
        "deleteStored" | "exited" => Some(Value::Null),
        _ => None
    }).await;
    let world = World::new(
        &control,
        json!({
            "enabled":true,
            "tabs":[
                restored_worker("review","/s/review.jsonl",&root.0),
                restored_worker("pending","/s/pending.jsonl",&root.0),
                restored_worker("handed","/s/handed.jsonl",&root.0)
            ],
            "windowOf":{"review":"w","pending":"w","handed":"w"}
        }),
    );
    for tab in &control.host.state().tabs {
        let origin = if tab.tab_id == "handed" {
            WorkerOrigin::Handed
        } else {
            WorkerOrigin::Opened
        };
        let worker = super::super::bots::worker_seen(tab, Some("/s/bot.jsonl"), "", Some(origin));
        control
            .bots()
            .observe_worker(Some(&bot), &tab.tab_id, worker);
    }
    let (_, closed) = tokio::join!(control.retire_leftovers(), world.close_on_view(&asked));
    assert_eq!(closed.as_deref(), Some("review"));
    assert_eq!(closes_of(&asked), ["review"]);
    let log = asked.lock().unwrap();
    assert!(!log.iter().any(|(name, _)| name == "deleteStored"));
}

#[tokio::test]
async fn sweep_reclaims_multiple_spawned_reviews_but_never_edits_the_shared_checkout() {
    let root = Scratch::new();
    let repo = root.0.join("repo");
    crate::git::repo_at(&repo);
    std::fs::write(repo.join("untracked"), "keep").unwrap();
    let paths = [
        "holder", "review1", "review2", "typed", "waiting", "handed", "active",
    ];
    let rows: Vec<_> = paths
        .iter()
        .map(|name| row(&format!("/s/{name}.jsonl"), &repo))
        .collect();
    let (control,asked,bot) = ada(&root, Mails::default(), move |method,args| match method {
        "stored" => Some(json!(rows)),
        "storedMessages" if args["session"]["path"] == "/s/typed.jsonl" => Some(typed_run()),
        "storedMessages" if args["session"]["path"] == "/s/waiting.jsonl" => Some(json!([
            {"role":"assistant","content":[{"type":"toolCall","id":"q","name":"momo_report","arguments":{"kind":"blocked"}}]}
        ])),
        "storedMessages" => Some(agent_run("APPROVE")),
        "deleteStored" => Some(Value::Null),
        _ => None,
    }).await;
    finished_item(&control, "closed", "done", work("/s/holder.jsonl", "gone"));
    finished_item(
        &control,
        "open",
        "working",
        work("/s/active.jsonl", "active"),
    );
    for name in &paths[1..] {
        let worker = serde_json::from_value(json!({"session":format!("/s/{name}.jsonl"),"origin":if *name=="handed" {"handed"} else {"opened"}})).unwrap();
        control.bots().observe_worker(Some(&bot), name, worker);
    }
    control.retire_leftovers().await;
    control.retire_leftovers().await;
    assert!(removals_of(&asked).is_empty());
    assert_eq!(
        std::fs::read_to_string(repo.join("untracked")).unwrap(),
        "keep"
    );
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(name, _)| matches!(name.as_str(), "storedMessages" | "deleteStored"))
    );
    assert!(settled_checkout(&control, "/s/holder.jsonl"));
    assert!(settled_checkout(&control, "/s/review1.jsonl"));
    assert!(settled_checkout(&control, "/s/review2.jsonl"));
    assert!(settled_checkout(&control, "/s/waiting.jsonl"));
    assert!(!settled_checkout(&control, "/s/handed.jsonl"));
    assert!(!settled_checkout(&control, "/s/active.jsonl"));
}

#[tokio::test]
async fn automatic_delivery_survives_mailbox_loss_only_for_the_exact_saved_dispatch() {
    let root = Scratch::new();
    let (control, _, bot) = ada(&root, Mails::default(), |_, _| None).await;
    let mut state = bot_world(&control.bot_named("Ada").unwrap().folder);
    state["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    state["tabs"][3]["agentWorker"] = json!(true);
    state["tabs"][3]["autoClosable"] = json!(true);
    state["tabs"][3]["lastRun"] =
        json!({"id":1,"reply":"Complete.\nResult: ok","stopReason":"stop"});
    let _world = World::new(&control, state);
    let worker = serde_json::from_value(
        json!({"session":"/s/work.jsonl","origin":"opened","openedBySession":"/s/bot.jsonl"}),
    )
    .unwrap();
    control.bots().observe_worker(Some(&bot), "work1", worker);
    control.mailbox.seed("work1", 1);
    control.auto_close("bot1").await.unwrap();
    let outbox = control.host.outbox().unwrap();
    let mail = outbox
        .pending()
        .into_iter()
        .find(|m| m.details["kind"] == "done")
        .unwrap();
    let delivered = async |dispatch: &str, reply: &str| {
        let run = json!([
            {"role":"user","attribution":"agent","content":format!("[momo dispatch {dispatch}: task]")},
            {"role":"assistant","content":reply,"stopReason":"stop"}
        ]);
        let messages: Vec<_> = serde_json::from_value(run).unwrap();
        control
            .retirement_delivery(
                "/s/work.jsonl",
                &super::super::auto::SavedEnding::of(&messages),
                &mut Default::default(),
            )
            .await
    };
    assert!(delivered("d1", "Complete.\nResult: ok").await);
    outbox.settle(&mail.id);
    assert!(delivered("d1", "Complete.\nResult: ok").await);
    assert!(!delivered("d2", "Complete.\nResult: ok").await);
    assert!(!delivered("d1", "Different.\nResult: ok").await);
}

/// A main checkout now settles without looking at delivery. Check the
/// saved evidence independently, as a restored tab still has to do.
async fn saved_delivery(control: &AgentControl, path: &str) -> bool {
    let row = control
        .host
        .stored(None, None)
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.path == path)
        .unwrap();
    let messages = control.host.stored_messages(&row).await.unwrap();
    control
        .retirement_delivery(
            path,
            &super::super::auto::SavedEnding::of(&messages),
            &mut Default::default(),
        )
        .await
}

#[tokio::test]
async fn legacy_boot_uses_the_openers_journal_after_item_and_outbox_expired() {
    let root = Scratch::new();
    let repo = root.0.join("repo");
    crate::git::repo_at(&repo);
    std::fs::write(repo.join("untracked"), "keep").unwrap();
    let opener = root.0.join("bot.jsonl").to_string_lossy().into_owned();
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        ..retire_files(&root)
    };
    let paths = [
        "/s/old.jsonl",
        "/s/asleep.jsonl",
        "/s/stale.jsonl",
        "/s/user.jsonl",
        "/s/typed.jsonl",
    ];
    let answer = "Reviewed.\nResult: ok";
    let mut journal = String::new();
    let mut workers = Vec::new();
    for path in paths {
        let id = super::super::super::messages::report_id(&[path, &opener, "done", "d1", answer]);
        journal.push_str(&format!(
            "{}\n",
            json!({"type":"custom_message","customType":"momo.mail","details":{"id":id}})
        ));
        // Old BotWorker records have no origin, throwaway, delivery or item.
        workers.push(json!({"session":path,"openedBySession":opener,"cwd":repo,"since":"2026-12-12T00:00:00Z"}));
    }
    std::fs::write(&opener, journal).unwrap();
    {
        let (control, _) = rig_files(json!({}), Caps::default(), &files, |_, _| Ok(Value::Null));
        control.bots().add(
            serde_json::from_value(
                json!({"id":"ada","name":"Ada","folder":root.0,"home":opener,"workers":workers}),
            )
            .unwrap(),
        );
    }
    let rows: Vec<_> = paths
        .iter()
        .filter(|p| **p != "/s/asleep.jsonl")
        .map(|p| row(p, &repo))
        .collect();
    let (control, asked) = rig_files(
        json!({}),
        Caps::default(),
        &files,
        main_of(move |method, args| match method {
            "stored" => Some(json!(rows)),
            "storedMessages" => {
                let path = args["session"]["path"].as_str().unwrap();
                let mut run = json!([
                    {"role":"user","attribution":"agent","content":"Review this.\n[momo dispatch d1: report with momo_report]"},
                    {"role":"assistant","content":answer,"stopReason":"stop"}
                ]);
                if path == "/s/user.jsonl" {
                    run[0] = json!({"role":"user","content":"Review this."});
                }
                if path == "/s/stale.jsonl" {
                    run[0]["content"] = json!("[momo dispatch d2: follow-up]");
                }
                if path == "/s/typed.jsonl" {
                    run.as_array_mut()
                        .unwrap()
                        .extend(typed_run().as_array().unwrap().clone());
                }
                Some(run)
            }
            "exited" | "deleteStored" => Some(Value::Null),
            _ => None,
        }),
    );
    let world = World::new(
        &control,
        json!({"enabled":true,"tabs":[restored_worker("kid","/s/asleep.jsonl",&repo)],"windowOf":{"kid":"w"}}),
    );
    let (_, closed) = tokio::join!(control.retire_leftovers(), world.close_on_view(&asked));
    assert_eq!(closed.as_deref(), Some("kid"));
    control.retire_leftovers().await;
    assert!(removals_of(&asked).is_empty());
    assert_eq!(
        std::fs::read_to_string(repo.join("untracked")).unwrap(),
        "keep"
    );
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(name, _)| name == "deleteStored")
    );
    assert!(saved_delivery(&control, "/s/old.jsonl").await);
    assert!(!saved_delivery(&control, "/s/stale.jsonl").await);
}

#[tokio::test]
async fn old_closed_items_recover_the_matching_auto_report_after_losing_the_bot_link() {
    let root = Scratch::new();
    let folder = root.0.clone();
    let (control, asked) = rig_files(
        json!({"enabled":true}),
        Caps::default(),
        &retire_files(&root),
        main_of(move |method, _| match method {
            "stored" => Some(json!([
                row("/s/closed.jsonl", &folder),
                row("/s/old.jsonl", &folder)
            ])),
            "storedMessages" => Some(json!([
                {"role":"user","attribution":"agent","content":"[momo dispatch d2: finish]"},
                {"role":"assistant","content":"Done.","stopReason":"stop"}
            ])),
            "deleteStored" => Some(Value::Null),
            _ => None,
        }),
    );
    for (key, dispatch) in [("closed", "d2"), ("old", "d1")] {
        let session = format!("/s/{key}.jsonl");
        finished_item(&control, key, "done", work(&session, key));
        control
            .items()
            .change(key, |item| {
                let event = item.event("2026-12-12T00:00:00Z", "bot", "worker", None);
                event.link = Some(session.clone());
                event.state = Some("done".into());
                event.report = Some(super::super::super::messages::report_id(&[
                    &session,
                    "/s/bot.jsonl",
                    "done",
                    dispatch,
                    "Done.",
                ]));
            })
            .unwrap();
    }
    control.retire_leftovers().await;
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(name, _)| name == "deleteStored")
    );
    assert!(saved_delivery(&control, "/s/closed.jsonl").await);
    assert!(!saved_delivery(&control, "/s/old.jsonl").await);
}

fn dispatch_run(answer: &str, reason: &str) -> Value {
    json!([
        {"role":"user","attribution":"agent","content":"[momo dispatch d1: review]"},
        {"role":"assistant","content":answer,"stopReason":reason}
    ])
}

#[test]
fn a_delivered_problem_is_not_a_successful_worker_close() {
    use crate::agentctl::journal::session_fates::fate_by;
    for (answer, reason) in [
        ("Result: problem — review needed", "stop"),
        ("Stopped", "aborted"),
        ("Failed", "error"),
    ] {
        let messages: Vec<_> = serde_json::from_value(dispatch_run(answer, reason)).unwrap();
        let saved = super::super::auto::SavedEnding::of(&messages);
        assert_eq!(saved.closed_by(fate_by::ORPHAN), fate_by::ORPHAN);
    }
}

fn receipt(sender: &str, opener: &str, answer: &str) -> String {
    let id = super::super::super::messages::report_id(&[sender, opener, "done", "d1", answer]);
    format!(
        "{}\n",
        json!({"type":"custom_message","customType":"momo.mail","details":{"id":id}})
    )
}

#[tokio::test]
async fn a_delivery_to_another_agent_never_authorizes_a_legacy_reopen_switch_or_hand() {
    let root = Scratch::new();
    let opener = root.0.join("bot.jsonl").to_string_lossy().into_owned();
    let paths = [
        "/s/reopened.jsonl",
        "/s/switched.jsonl",
        "/s/handed.jsonl",
        "/s/observed.jsonl",
    ];
    let repo = root.0.join("repo");
    crate::git::repo_at(&repo);
    let checkout = momo_worktree(&root, &repo, "review");
    let rows: Vec<_> = paths.iter().map(|p| row(p, &checkout)).collect();
    let mut journal = String::new();
    let mut workers = Vec::new();
    for path in paths {
        let mut worker = json!({"session":path,"openedBySession":opener});
        if path == "/s/observed.jsonl" {
            worker["origin"] = json!("observed");
            journal.push_str(&receipt(path, &opener, "Done."));
        } else {
            journal.push_str(&receipt(path, "/s/other.jsonl", "Done."));
        }
        workers.push(worker);
    }
    std::fs::write(&opener, journal).unwrap();
    let (control, asked) = rig_files(
        json!({"enabled":true}),
        Caps::default(),
        &retire_files(&root),
        main_of(move |method, _| match method {
            "stored" => Some(json!(rows)),
            "storedMessages" => {
                let mut run = agent_run("Done.");
                run[0]["content"] = json!("[momo dispatch d1: review]");
                Some(run)
            }
            "deleteStored" => Some(Value::Null),
            _ => None,
        }),
    );
    control.bots().add(
        serde_json::from_value(
            json!({"id":"ada","name":"Ada","folder":root.0,"home":opener,"workers":workers}),
        )
        .unwrap(),
    );
    control.retire_leftovers().await;
    let log = asked.lock().unwrap();
    assert_eq!(log.iter().filter(|(m, _)| m == "storedMessages").count(), 3);
    assert!(!log.iter().any(|(m, _)| m == "deleteStored"));
}

#[tokio::test]
async fn a_conflict_does_not_stop_a_live_home_sweep_or_repost_a_legacy_receipt() {
    let root = Scratch::new();
    let opener = root.0.join("home.jsonl").to_string_lossy().into_owned();
    let previous = root.0.join("previous.jsonl").to_string_lossy().into_owned();
    let file = r"\\?\C:\Users\Admin\old.jsonl";
    let listed = "c:/Users/Admin/old.jsonl";
    std::fs::write(&previous, "").unwrap();
    std::fs::write(&opener, receipt(file, &opener, "Result: ok")).unwrap();
    let state = json!({
        "enabled":true,
        "tabs":[
            tab("home",json!({"sessionPath":opener,"botChatId":"ada"})),
            tab("failed",json!({"autoClosable":true,"agentWorker":true,"sessionPath":"/s/failed.jsonl",
                "lastRun":{"id":1,"reply":"Result: ok","stopReason":"stop"}})),
            tab("old",json!({"status":"asleep","agentWorker":true,"autoClosable":true,"sessionPath":listed,
                "restored":true,"closeTurn":{"pool":1,"entry":3,"turn":0}}))
        ],
        "windowOf":{"home":"w","failed":"w","old":"w"},
        "parents":{"failed":{"callerTabId":"home"},"old":{"callerTabId":"home"}}
    });
    let reply = bots_main(Mails::default(), |method, _| match method {
        "storedMessages" => Some(dispatch_run("Result: ok", "stop")),
        "exited" | "deleteStored" => Some(Value::Null),
        _ => None,
    });
    let (control, asked) = rig_files(
        state.clone(),
        Caps::default(),
        &retire_files(&root),
        move |method, args| {
            if method == "mail" && args["details"]["kind"] == "done" {
                return Err(crate::agentctl::rules::mail::REPORT_CONFLICT.to_owned());
            }
            reply(method, args)
        },
    );
    control.bots().add(
        serde_json::from_value(json!({
            "id":"ada","name":"Ada","folder":root.0,"home":opener,"sessions":[previous],
            "workers":[
                {"session":"/s/failed.jsonl","origin":"opened","openedBySession":opener},
                {"session":file,"openedBySession":previous},
                {"session":file,"openedBySession":opener}
            ]
        }))
        .unwrap(),
    );
    let world = World::new(&control, state);
    let (pass, closed) = tokio::join!(control.auto_close("home"), world.close_on_view(&asked));
    pass.unwrap();
    let log = asked.lock().unwrap();
    let reports: Vec<_> = log
        .iter()
        .filter(|(m, a)| m == "mail" && a["details"]["kind"] == "done")
        .map(|(_, a)| a["details"]["from"].as_str().unwrap())
        .collect();
    assert_eq!(reports, ["failed"]);
    assert_eq!(closed.as_deref(), Some("old"));
    assert!(!log.iter().any(|(m, _)| m == "deleteStored"));
}

#[tokio::test]
async fn windows_item_receipts_match_the_original_wire_path_and_terminal_failure() {
    let root = Scratch::new();
    let (control, _) = rig_files(json!({}), Caps::default(), &retire_files(&root), |_, _| {
        Ok(Value::Null)
    });
    for (reason, error) in [("error", Some("timed out")), ("aborted", None)] {
        let session = format!("c:/Users/Admin/{reason}.jsonl");
        let wire = format!(r"C:\Users\Admin\{reason}.jsonl");
        let bound = format!(r"\\?\{wire}");
        let answer = format!("Partial.\nResult: problem — {}", error.unwrap_or(reason));
        finished_item(&control, reason, "done", work(&bound, reason));
        control
            .items()
            .change(reason, |item| {
                let event = item.event("2026-12-12T00:00:00Z", "bot", "worker", None);
                event.link = Some(wire.clone());
                event.state = Some("done".into());
                event.report = Some(super::super::super::messages::report_id(&[
                    &wire,
                    "/s/bot.jsonl",
                    "done",
                    "d1",
                    &answer,
                ]));
            })
            .unwrap();
        let mut run = dispatch_run("Partial.", reason);
        run[1]["errorMessage"] = json!(error);
        let messages: Vec<_> = serde_json::from_value(run).unwrap();
        let mut saved = super::super::auto::SavedEnding::of(&messages);
        assert!(
            control
                .retirement_delivery(&session, &saved, &mut Default::default())
                .await
        );
        saved.dispatch += 1;
        assert!(
            !control
                .retirement_delivery(&session, &saved, &mut Default::default())
                .await
        );
    }
}

/// v0.12.0 saved openedBy and formerIds, before agentOpened existed. A saved
/// session alone also fits a person's reopen. Only the original assignment fits all three.
#[tokio::test]
async fn legacy_layout_requires_the_original_worker_and_current_item_receipt() {
    let root = Scratch::new();
    let cases = [
        "worker", "reopened", "other", "typed", "waiting", "stale", "busy", "home", "missing",
        "shared",
    ];
    let tabs: Vec<_> = cases
        .iter()
        .map(|id| {
            let mut t = restored_worker(id, &format!("/s/{id}.jsonl"), &root.0);
            t.as_object_mut().unwrap().remove("agentWorker");
            t["formerIds"] = json!([format!("old-{id}")]);
            match *id {
                "reopened" => t["formerIds"] = json!(["unrelated"]),
                "other" => t["openedBySession"] = json!("/s/other.jsonl"),
                "busy" => t["busy"] = json!(true),
                "home" => t["botChatId"] = json!("ada"),
                _ => {}
            }
            t
        })
        .collect();
    let window: serde_json::Map<_, _> = cases
        .iter()
        .map(|id| (id.to_string(), json!("w")))
        .collect();
    let state = json!({"enabled":true,"tabs":tabs,"windowOf":window});
    let folder = root.0.clone();
    let (control, asked) = rig_files(
        state.clone(),
        Caps::default(),
        &retire_files(&root),
        main_of(move |method, args| match method {
            "stored" => Some(json!([row("/s/worker.jsonl", &folder)])),
            "storedMessages" => Some(match args["session"]["path"].as_str().unwrap() {
                "/s/typed.jsonl" => typed_run(),
                "/s/waiting.jsonl" => json!([
                    {"role":"user","attribution":"agent","content":"[momo dispatch d1: task]"},
                    {"role":"assistant","content":[{"type":"toolCall","id":"q","name":"momo_report","arguments":{"kind":"question"}}]},
                    {"role":"assistant","content":"Result: ok","stopReason":"stop"}
                ]),
                _ => dispatch_run("Result: ok", "stop"),
            }),
            "exited" | "deleteStored" => Some(Value::Null),
            _ => None,
        }),
    );
    let world = World::new(&control, state);
    for id in cases {
        let session = format!("/s/{id}.jsonl");
        finished_item(&control, id, "done", work(&session, &format!("old-{id}")));
        if id == "missing" {
            continue;
        }
        control
            .items()
            .change(id, |item| {
                let event = item.event("2026-12-08T00:00:00Z", "bot", "worker", None);
                event.link = Some(session.clone());
                event.state = Some("done".into());
                event.report = Some(super::super::super::messages::report_id(&[
                    &session,
                    "/s/bot.jsonl",
                    "done",
                    if id == "stale" { "d2" } else { "d1" },
                    "Result: ok",
                ]));
            })
            .unwrap();
    }
    // The finished assignment and report match, but a second open item
    // still uses the saved session through a link alone.
    control
        .items()
        .add(ItemRecord {
            id: "linked".into(),
            bot: "bot-ada".into(),
            title: "linked".into(),
            status: "waiting".into(),
            links: vec![crate::agentctl::journal::items::ItemLink {
                kind: "session".into(),
                target: "/s/shared.jsonl".into(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    let (_, closed) = tokio::join!(control.retire_leftovers(), world.close_on_view(&asked));
    assert_eq!(closed.as_deref(), Some("worker"));
    control.retire_leftovers().await;
    assert_eq!(closes_of(&asked), ["worker"]);
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "deleteStored")
    );
    let rows = control.host.stored(None, None).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        control.host.stored_messages(&rows[0]).await.unwrap().len(),
        2
    );
}

/// A legacy layout can name the journal while the assignment, report and bot
/// registry still name the original conversation. Only the restored worker may go.
#[tokio::test]
async fn legacy_not_started_worker_matches_its_native_journal() {
    use crate::agentctl::journal::bots::BotRecord;

    let root = Scratch::new();
    let cases = [
        "finished",
        "owner",
        "draft",
        "attachment",
        "unknown",
        "question",
        "working",
        "waiting",
        "planned",
        "needs_you",
        "home",
        "self",
        "reopened",
        "wrong-backend",
    ];
    let session = |id: &str| format!("thread-{id}");
    let mut tabs = Vec::new();
    let mut windows = serde_json::Map::new();
    let mut history = std::collections::HashMap::new();
    for id in cases {
        let path = codex_ref(&session(id));
        let mut t = restored_worker(id, &path, &root.0);
        t.as_object_mut().unwrap().remove("agentWorker");
        t["formerIds"] = json!([format!("old-{id}")]);
        t["backend"] = json!(BackendId::ProviderCli(ProviderCliKind::Codex));
        let mut run = dispatch_run("Result: ok", "stop");
        let messages = run.as_array_mut().unwrap();
        match id {
            "owner" => messages.insert(
                1,
                json!({"role":"user","attribution":"user","content":"Keep this."}),
            ),
            "attachment" => messages.insert(
                1,
                json!({"role":"user","content":[
                    {"type":"image","data":"AA==","mimeType":"image/png"}
                ]}),
            ),
            "question" => messages.insert(
                1,
                json!({"role":"assistant","content":[
                    {"type":"toolCall","id":"q","name":"momo_report","arguments":{"kind":"question"}}
                ]}),
            ),
            // The host sets both flags for an unsent draft.
            "draft" => {
                t["drafting"] = json!(true);
                t["userTouched"] = json!(true);
            }
            "unknown" => messages[0]["attribution"] = Value::Null,
            "self" => t["openedBySession"] = json!(session(id)),
            "reopened" => t["formerIds"] = json!(["unrelated"]),
            "wrong-backend" => {
                t["backend"] = json!(BackendId::ProviderCli(ProviderCliKind::ClaudeCode))
            }
            _ => {}
        }
        history.insert(path, run);
        windows.insert(id.into(), json!("w"));
        tabs.push(t);
    }
    let state = json!({"enabled":true,"tabs":tabs,"windowOf":windows});
    let rows: Vec<_> = history.keys().map(|path| row(path, &root.0)).collect();
    let (control, asked) = rig_files(
        state.clone(),
        Caps::default(),
        &retire_files(&root),
        main_of(move |method, args| match method {
            "stored" => Some(json!(rows)),
            "storedMessages" => history.get(args["session"]["path"].as_str()?).cloned(),
            "exited" => Some(Value::Null),
            _ => None,
        }),
    );
    let world = World::new(&control, state);
    control.bots().add(BotRecord {
        id: "fixture".into(),
        name: "Vela".into(),
        home: Some(session("home")),
        ..Default::default()
    });
    for id in cases {
        let sender = session(id);
        let mut binding = work(&sender, &format!("old-{id}"));
        if id == "self" {
            binding.requested_by = sender.clone();
        }
        let status = match id {
            "working" | "waiting" | "planned" | "needs_you" => id,
            _ => "done",
        };
        let report = super::super::super::messages::report_id(&[
            &sender,
            &binding.requested_by,
            "done",
            "d1",
            "Result: ok",
        ]);
        finished_item(&control, id, status, binding);
        control
            .items()
            .change(id, |item| {
                let event = item.event("2026-12-08T00:00:00Z", "bot", "worker", None);
                event.link = Some(sender);
                event.state = Some("done".into());
                event.report = Some(report);
            })
            .unwrap();
    }
    sweep_closing(&control, &world, &asked, 1).await;
    assert_eq!(closes_of(&asked), ["finished"]);
    assert_eq!(control.host.state().tabs.len(), cases.len() - 1);
    let held = control.checkout_users().unwrap();
    for id in ["working", "waiting", "planned", "needs_you"] {
        assert!(held.uses_session(&codex_ref(&session(id))), "{id}");
    }
    let saved = control.host.stored(None, None).await.unwrap();
    assert_eq!(saved.len(), cases.len());
    for row in saved {
        assert!(!control.host.stored_messages(&row).await.unwrap().is_empty());
    }
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| matches!(method.as_str(), "deleteStored" | "deleteSession"))
    );
}

/// The reported counts with synthetic sessions only. All thirteen untouched workers
/// have a saved result delivered to the opener. Thirty others contain a human prompt.
#[tokio::test]
async fn closing_thirteen_finished_workers_preserves_all_743_saved_conversations() {
    let root = Scratch::new();
    let path = |i: usize| format!("/s/session-{i}.jsonl");
    let tabs: Vec<_> = (0..99)
        .map(|i| {
            let id = format!("tab-{i}");
            if i >= 43 {
                return tab(&id, json!({"sessionPath":path(i)}));
            }
            let mut worker = restored_worker(&id, &path(i), &root.0);
            if i == 12 {
                worker["status"] = json!("ready");
                worker["lastRun"] = json!({"id":1,"stopReason":"stop","reply":"Result: ok"});
                worker["closeTurn"]["turn"] = json!(1);
            }
            worker
        })
        .collect();
    let windows: serde_json::Map<_, _> =
        (0..99).map(|i| (format!("tab-{i}"), json!("w"))).collect();
    let state = json!({"enabled":true,"tabs":tabs,"windowOf":windows});
    let catalog: Mutex<Vec<_>> = Mutex::new((0..743).map(|i| row(&path(i), &root.0)).collect());
    let files = Files {
        fates: Some(root.0.join("fates.json")),
        ..retire_files(&root)
    };
    let (control, asked) = rig_files(
        state.clone(),
        Caps::default(),
        &files,
        main_of(move |method, args| {
            let session = &args["session"]["path"];
            match method {
                "stored" => Some(json!(*catalog.lock().unwrap())),
                "storedMessages"
                    if (13..43).any(|i| session.as_str() == Some(path(i).as_str())) =>
                {
                    Some(typed_run())
                }
                "storedMessages" => Some(agent_run("Result: ok")),
                "deleteStored" => {
                    catalog.lock().unwrap().retain(|r| r["path"] != *session);
                    Some(Value::Null)
                }
                "exited" => Some(Value::Null),
                _ => None,
            }
        }),
    );
    let world = World::new(&control, state);
    for i in 0..43 {
        let id = format!("tab-{i}");
        finished_item(&control, &id, "done", work(&path(i), &id));
    }
    assert_eq!(control.host.state().tabs.len(), 99);
    assert_eq!(control.host.stored(None, None).await.unwrap().len(), 743);
    sweep_closing(&control, &world, &asked, 13).await;
    assert_eq!(closes_of(&asked).len(), 13);
    let state = control.host.state();
    assert_eq!(state.tabs.len(), 86);
    assert!((13..99).all(|i| state.tabs.iter().any(|t| t.tab_id == format!("tab-{i}"))));
    drop(state);
    let restored = crate::agentctl::journal::session_fates::SessionFates::new(files.fates.clone());
    let closed = restored.worker_closes();
    assert_eq!(closed.len(), 13);
    assert!((0..13).all(|i| closed.get(path(i).as_str()).is_some_and(Option::is_some)));
    let rows = control.host.stored(None, None).await.unwrap();
    assert_eq!(rows.len(), 743);
    for i in 0..13 {
        let row = rows.iter().find(|r| r.path == path(i)).unwrap();
        assert!(!control.host.stored_messages(row).await.unwrap().is_empty());
    }
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(name, _)| matches!(name.as_str(), "deleteStored" | "deleteSession"))
    );
}

async fn sweep_closing(control: &AgentControl, world: &World, asked: &Asked, count: usize) {
    let window = async {
        for index in 0..count {
            loop {
                if let Some(id) = closes_of(asked).get(index) {
                    world.change(|state| {
                        state["tabs"]
                            .as_array_mut()
                            .unwrap()
                            .retain(|t| t["tabId"] != id.as_str());
                    });
                    break;
                }
                tokio::task::yield_now().await;
            }
        }
    };
    let sweep = control.retire_leftovers();
    tokio::pin!(sweep);
    tokio::select! {
        () = &mut sweep => panic!("expected {count} closes, got {:?}", closes_of(asked)),
        () = window => sweep.await,
    }
    control.retire_leftovers().await;
}

/// The desktop counts, with synthetic aliases for the two forms of restored
/// session. Only the saved worker and board receipt establish collection.
#[tokio::test]
async fn a_sweep_of_117_restored_tabs_closes_only_the_15_untouched_done_workers() {
    let root = Scratch::new();
    // Done 15 untouched + 42 typed, canceled 1 typed, waiting 28 typed + 5
    // untouched, working 3 typed + 1 untouched, then 22 bot chats.
    let typed = |i: usize| matches!(i, 15..=85 | 91..=93);
    let wire = |i: usize| {
        if i.is_multiple_of(2) {
            format!("thread-{i}")
        } else {
            format!(r"C:\Fixture\worker-{i}.jsonl")
        }
    };
    let path = |i: usize| {
        if i.is_multiple_of(2) {
            codex_ref(&wire(i))
        } else {
            format!("c:/Fixture/worker-{i}.jsonl")
        }
    };
    let bots = ["bot-a", "bot-b", "bot-c"];
    let opener = |i: usize| format!("/s/{}.jsonl", bots[i % 3]);
    let mut tabs = Vec::new();
    let mut windows = serde_json::Map::new();
    let mut history = std::collections::HashMap::new();
    for i in 0usize..117 {
        let id = format!("tab-{i}");
        let mut t = restored_worker(&id, &path(i), &root.0);
        t["formerIds"] = json!([format!("{i:016x}")]);
        t["openedBySession"] = json!(opener(i));
        if i >= 95 {
            t = tab(
                &id,
                json!({"botChatId":bots[i%3], "status":"asleep","sessionPath":path(i)}),
            );
        } else if i.is_multiple_of(2) {
            t["backend"] = json!(BackendId::ProviderCli(ProviderCliKind::Codex));
        } else {
            // Before agentOpened, the layout kept the opener and original tab id.
            t.as_object_mut().unwrap().remove("agentWorker");
        }
        let mut messages = dispatch_run("Result: ok", "stop");
        if typed(i) {
            // Even the exact same delivered finish must not override a human turn.
            messages
                .as_array_mut()
                .unwrap()
                .insert(1, json!({"role":"user","content":"Keep my work."}));
        }
        history.insert(path(i), messages);
        windows.insert(id, json!("w"));
        tabs.push(t);
    }
    let state = json!({"enabled":true,"tabs":tabs,"windowOf":windows});
    let rows: Vec<_> = history.keys().map(|p| row(p, &root.0)).collect();
    let (control, asked) = rig_files(
        state.clone(),
        Caps::default(),
        &retire_files(&root),
        main_of(move |method, args| match method {
            "stored" => Some(json!(rows)),
            "storedMessages" => history.get(args["session"]["path"].as_str()?).cloned(),
            "exited" => Some(Value::Null),
            _ => None,
        }),
    );
    let world = World::new(&control, state);
    for i in 0..95 {
        let status = match i {
            0..=56 => "done",
            57 => "canceled",
            58..=90 => "waiting",
            _ => "working",
        };
        let sender = wire(i);
        let mut binding = work(&sender, &format!("{i:016x}"));
        binding.requested_by = opener(i);
        let mut item = ItemRecord {
            id: format!("item-{i}"),
            bot: bots[i % 3].into(),
            title: format!("task-{i}"),
            status: status.into(),
            work: Some(binding),
            ..Default::default()
        };
        let event = item.event("2026-12-08T00:00:00Z", "bot", "worker", None);
        event.link = Some(sender.clone());
        event.state = Some("done".into());
        event.report = Some(super::super::super::messages::report_id(&[
            &sender,
            &opener(i),
            "done",
            "d1",
            "Result: ok",
        ]));
        control.items().add(item).unwrap();
    }
    assert_eq!(control.host.state().tabs.len(), 117);
    let catalog = control.host.stored(None, None).await.unwrap();
    assert_eq!(catalog.len(), 117);
    for i in 0..95 {
        let session = path(i);
        let saved = catalog.iter().find(|r| r.path == session).unwrap();
        let facts = control.work_facts(None, saved).await;
        assert_eq!(
            facts.ends_with("the user typed into it"),
            typed(i),
            "{facts}"
        );
        assert_eq!(
            facts.contains("is done; the user typed nothing"),
            i < 15,
            "{facts}"
        );
    }
    sweep_closing(&control, &world, &asked, 15).await;
    let state = control.host.state();
    assert_eq!(state.tabs.len(), 102);
    assert!((15..117).all(|i| state.tabs.iter().any(|t| t.tab_id == format!("tab-{i}"))));
    drop(state);
    assert_eq!(closes_of(&asked).len(), 15);
    let kept = control.host.stored(None, None).await.unwrap();
    assert_eq!(kept.len(), 117);
    for i in 0..15 {
        let saved = kept.iter().find(|r| r.path == path(i)).unwrap();
        assert_eq!(control.host.stored_messages(saved).await.unwrap().len(), 2);
    }
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(name, _)| matches!(name.as_str(), "deleteStored" | "deleteSession"))
    );
}

/// A d1 receipt proves the worker replied. It does not tell who added
/// another user row before that reply. The restored tab uses its catalog ref.
async fn protected_codex_input(content: Value) {
    let root = Scratch::new();
    let sender = "codex-worker";
    let path = codex_ref(sender);
    let mut run = dispatch_run("Result: ok", "stop");
    run.as_array_mut()
        .unwrap()
        .insert(1, json!({"role":"user","content":content}));
    let mut worker = restored_worker("restored", &path, &root.0);
    worker["backend"] = json!(BackendId::ProviderCli(ProviderCliKind::Codex));
    check_restored_input(&retire_files(&root), sender, worker, run, "d1", true).await;
}

async fn check_restored_input(
    files: &Files,
    sender: &str,
    mut worker: Value,
    run: Value,
    dispatch: &str,
    typed: bool,
) {
    let path = worker["sessionPath"].as_str().unwrap().to_owned();
    worker["formerIds"] = json!(["original"]);
    let state = json!({"enabled":true,"tabs":[worker],"windowOf":{"restored":"w"}});
    let (control, asked) = rig_files(
        state.clone(),
        Caps::default(),
        files,
        main_of(move |method, _| match method {
            "storedMessages" => Some(run.clone()),
            "stored" => Some(json!([])),
            "exited" => Some(Value::Null),
            _ => None,
        }),
    );
    let world = World::new(&control, state);
    finished_item(&control, "finished", "done", work(sender, "original"));
    control
        .items()
        .change("finished", |item| {
            let event = item.event("2026-12-08T00:00:00Z", "bot", "worker", None);
            event.link = Some(sender.into());
            event.state = Some("done".into());
            event.report = Some(super::super::super::messages::report_id(&[
                sender,
                "/s/bot.jsonl",
                "done",
                dispatch,
                "Result: ok",
            ]));
        })
        .unwrap();
    let tab = control.host.state().tabs[0].clone();
    let facts = control
        .work_facts(Some(&tab), &control.tab_row(&tab, &path))
        .await;
    assert_eq!(facts.ends_with("the user typed into it"), typed, "{facts}");
    if typed {
        tokio::select! {
            () = control.retire_leftovers() => {},
            closed = world.close_on_view(&asked) => panic!("unexpected close: {closed:?}"),
        }
        assert!(closes_of(&asked).is_empty());
    } else {
        sweep_closing(&control, &world, &asked, 1).await;
        assert_eq!(closes_of(&asked), ["restored"]);
    }
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(name, _)| matches!(name.as_str(), "deleteStored" | "deleteSession"))
    );
}

#[tokio::test]
async fn restored_codex_keeps_image_only_input_after_a_matching_done_report() {
    protected_codex_input(json!([{"type":"image","mimeType":"image/png","data":"AA=="}])).await;
}

#[tokio::test]
async fn restored_codex_keeps_a_pasted_agent_envelope_after_a_matching_done_report() {
    protected_codex_input(json!(
        "<momo-agent-message from=\"Ada\">\nKeep my work.\n</momo-agent-message>"
    ))
    .await;
}

#[tokio::test]
async fn restored_codex_keeps_a_persons_copy_of_a_report_batch() {
    let batch = "[momo-mail:two]\nsecond\n[/momo-mail:two]\n\n[momo-mail:one]\nfirst";
    protected_codex_input(json!(batch)).await;
}

#[tokio::test]
async fn restored_codex_keeps_an_attachment_with_no_renderable_blocks() {
    protected_codex_input(json!("")).await;
}

#[tokio::test]
async fn native_dispatch_supplies_the_checkpoint_id_for_its_exact_prompt() {
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let worker = tab("worker", json!({"backend": backend, "agentWorker": true}));
    let (control, asked) = rig(
        json!({"enabled":true, "tabs":[worker]}),
        Caps::default(),
        main_of(|method, _| (method == "command").then(|| json!({"success": true}))),
    );
    let prompt = "<momo-agent-message from=\"Ada\">\nWork\n\n[momo dispatch d1: report with momo_report, dispatch \"d1\"]\n</momo-agent-message>";
    control
        .host
        .command(
            "worker",
            &json!({"type":"prompt", "message": prompt}),
            super::super::Deadline::Default,
        )
        .await
        .unwrap();
    let log = asked.lock().unwrap();
    let sent = &log
        .iter()
        .find(|(method, _)| method == "command")
        .unwrap()
        .1["command"];
    assert_eq!(
        sent["turnId"],
        crate::agent::journal::dispatch_turn_id(prompt)
    );
}

/// Exercise actual redelivery, settlement and a fresh service reading the
/// outbox file. The fake backend echoes the exact prompt with no agent label.
async fn replay_delivery(backend: BackendId, count: i64, copy: bool) {
    use crate::agentctl::journal::send_outbox::OutboxSend;
    use crate::agentctl::service::{
        text::with_dispatch,
        wrap::{dispatch_mark, wrap_agent_message},
    };
    let root = Scratch::new();
    let mut files = retire_files(&root);
    files.send_outbox.as_mut().unwrap().file = Some(root.0.join("outbox.json"));
    let sender = if backend == BackendId::Omp {
        "/s/stock.jsonl"
    } else {
        "worker-thread"
    };
    let mut worker = restored_worker("restored", sender, &root.0);
    worker["backend"] = json!(backend);
    let mut live = worker.clone();
    live["status"] = json!("ready");
    let delivered = Arc::new(Mutex::new(Vec::<String>::new()));
    let received = delivered.clone();
    let (sending, _) = rig_files(
        json!({"enabled":true, "tabs":[live]}),
        Caps {
            sent_marks: true,
            ..Default::default()
        },
        &Files {
            send_outbox: files.send_outbox.clone(),
            ..Default::default()
        },
        main_of(move |method, args| match method {
            "sentMarks" => {
                let sent = received.lock().unwrap();
                let journaled: Vec<_> = args["marks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|m| sent.iter().any(|s| s.contains(m.as_str().unwrap())))
                    .collect();
                Some(json!({"instance":"fixture", "journaled":journaled}))
            }
            "command"
                if args["command"]["type"] == "agent_control_aside"
                    && received.lock().unwrap().is_empty() =>
            {
                Some(json!({"success":true,"data":{"idle":true}}))
            }
            "command"
                if matches!(
                    args["command"]["type"].as_str(),
                    Some("prompt" | "agent_control_aside")
                ) =>
            {
                received
                    .lock()
                    .unwrap()
                    .push(args["command"]["message"].as_str().unwrap().into());
                Some(json!({"success":true}))
            }
            _ => None,
        }),
    );
    for n in 1..=count {
        let d = format!("d{n}");
        let message = wrap_agent_message(&with_dispatch("Review", Some(&d), None), "Ada", None);
        sending
            .send_outbox
            .as_ref()
            .unwrap()
            .try_keep(OutboxSend::new(
                dispatch_mark(&d),
                Some(n),
                sender.into(),
                None,
                "/s/bot.jsonl".into(),
                "Review".into(),
                message,
                sending.now(),
            ))
            .unwrap();
        assert!(sending.deliver_to(sender, None).await);
        assert!(sending.deliver_to(sender, None).await);
    }
    assert!(sending.send_outbox.as_ref().unwrap().pending().is_empty());
    drop(sending);
    let sent = delivered.lock().unwrap().clone();
    assert_eq!(sent.len(), count as usize);
    let mut run = if count == 3 {
        // A verified native batch already consumed the individual receipts.
        vec![json!({"role":"user","attribution":"agent","content":sent.join("\n\n")})]
    } else {
        sent.iter().map(|text| {
            json!({"role":"user","attribution":"user","content":[{"type":"text","text":text}]})
        }).collect()
    };
    if copy {
        run.push(json!({"role":"user","attribution":"user","content":sent.last().unwrap()}));
    }
    run.push(json!({"role":"assistant","content":"Result: ok","stopReason":"stop"}));
    check_restored_input(
        &files,
        sender,
        worker,
        json!(run),
        &format!("d{count}"),
        copy,
    )
    .await;
}

#[tokio::test]
async fn stock_first_prompt_and_in_turn_aside_close_only_without_a_persons_copy() {
    for copy in [false, true] {
        replay_delivery(BackendId::Omp, 1, copy).await;
        replay_delivery(BackendId::Omp, 2, copy).await;
    }
}

#[tokio::test]
async fn native_queued_first_prompt_and_steer_close_only_without_a_persons_copy() {
    for backend in [
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        BackendId::ProviderCli(ProviderCliKind::Codex),
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic),
    ] {
        for copy in [false, true] {
            replay_delivery(backend, 1, copy).await;
            replay_delivery(backend, 2, copy).await;
            replay_delivery(backend, 3, copy).await;
        }
    }
}

/// A worker restored without an input receipt can finish a new turn. Its
/// opener still needs the result, but that result cannot clear the history.
#[tokio::test]
async fn restored_live_dispatches_without_attribution_notify_once_and_keep_the_tab() {
    use crate::agentctl::service::{text::with_dispatch, wrap::wrap_agent_message};

    let brief = |id| wrap_agent_message(&with_dispatch("Review", Some(id), None), "Boss", None);
    let first = brief("d1");
    let mut counts = Vec::new();
    for (device, content, dispatch) in [
        (None, json!(first), "d1"),
        (Some("other-host"), json!(first), "d1"),
        (None, json!(format!("{first}\n\n{}", brief("d2"))), "d2"),
        (
            None,
            json!([
                {"type":"text","text":first},
                {"type":"image","mimeType":"image/png","data":"AA=="}
            ]),
            "d1",
        ),
    ] {
        let messages = json!([
            {"role":"user","content":content},
            {"role":"assistant","content":"Result: ok","stopReason":"stop"}
        ]);
        let (control, asked) = rig(
            silent_family(json!({"restored":true, "device":device, "worktree":null})),
            Caps::default(),
            main_of(move |method, args| match method {
                "command" if args["command"]["type"] == "get_transcript_page" => Some(json!({
                    "success":true, "data":{"messages":messages,"totalMessages":2}
                })),
                "command" if args["command"]["type"] == "get_last_assistant_text" => {
                    Some(json!({"success":true,"data":{"text":"Result: ok"}}))
                }
                "storedMessages" => Some(messages.clone()),
                "mail" => Some(json!(true)),
                _ => None,
            }),
        );
        control.auto_close("main0001").await.unwrap();
        control.auto_close("main0001").await.unwrap();
        let mails = mails_to(&asked, "main0001");
        counts.push(mails.len());
        for mail in mails {
            assert_eq!(mail["details"]["kind"], "done");
            assert_eq!(mail["details"]["dispatch"], dispatch);
            assert!(mail["content"].as_str().unwrap().contains("Result: ok"));
        }
        assert!(closes_of(&asked).is_empty());
        assert!(
            !asked
                .lock()
                .unwrap()
                .iter()
                .any(|(name, _)| matches!(name.as_str(), "deleteStored" | "deleteSession"))
        );
        control.host.port().close();
    }
    assert_eq!(counts, [1, 1, 1, 1], "legacy, remote, batch, attachment");
}

#[tokio::test]
async fn a_closed_cross_review_only_releases_the_merged_workers_builds() {
    use crate::agentctl::journal::{
        bots::{BotRecord, BotWorker, WorkerOrigin},
        items::{ItemLink, ItemStage},
        session_fates::{FatedSession, fate_by},
    };

    let root = Scratch::new();
    let (control, _) = rig_files(
        json!({"enabled":true,"tabs":[]}),
        Caps::default(),
        &retire_files(&root),
        main_of(|_, _| None),
    );
    let path = root.0.to_str().unwrap();
    let branch = "momo/agent/worker";
    let review = root.0.join("review.jsonl");
    std::fs::write(&review, agent_run("APPROVE").to_string()).unwrap();
    let reviewer = review.to_str().unwrap();
    let opener = "/s/bot.jsonl";
    let worker = |session: &str, branch| BotWorker {
        session: session.into(),
        origin: Some(WorkerOrigin::Opened),
        opened_by_session: Some(opener.into()),
        cwd: path.into(),
        branch,
        ..Default::default()
    };
    control.bots().add(BotRecord {
        id: "bot-ada".into(),
        name: "Ada".into(),
        workers: vec![
            worker("worker", Some(branch.into())),
            worker(reviewer, None),
        ],
        ..Default::default()
    });
    finished_item(&control, "item", "working", work("worker", "tab"));
    control
        .items()
        .change("item", |item| {
            item.stage = Some(ItemStage::Merge);
            for target in ["worker", reviewer] {
                item.links.push(ItemLink {
                    kind: "session".into(),
                    target: target.into(),
                    ..Default::default()
                });
            }
        })
        .unwrap();
    let closed = FatedSession {
        ids: vec!["review-tab".into()],
        path: Some(reviewer.into()),
        opened_by_session: Some(opener.into()),
        opened_by_device: Some(String::new()),
        cwd: path.into(),
        ..Default::default()
    };
    let catalog = [json!({"path":reviewer,"cwd":path,"status":"unknown"})];
    let held = || {
        let users = control.merged_build_users(path, branch).unwrap();
        control.working_folders(&users, &catalog).contains(path)
    };
    assert!(held(), "unknown alone proves nothing");
    control.fates().closed(closed.clone(), fate_by::PERSON);
    assert!(held());
    control.fates().closed(closed.clone(), fate_by::WORKER_DONE);
    assert!(
        !held(),
        "the closed review still pins its borrowed checkout"
    );
    assert!(control.build_users().unwrap().uses_session(reviewer));
    assert!(control.checkout_users().unwrap().uses_session(reviewer));
    let world = World::new(
        &control,
        json!({"enabled":true,"tabs":[
            tab("review-tab",json!({"sessionPath":reviewer,"cwd":path}))
        ]}),
    );
    assert!(held(), "the reviewer reopened");
    world.change(|state| state["tabs"] = json!([]));
    assert!(!held());
    control.fates().closed(closed.clone(), fate_by::PERSON);
    assert!(held(), "a later manual close supersedes the old proof");
    control.fates().closed(closed, fate_by::WORKER_DONE);
    assert!(!held());
    let file = std::fs::File::options().write(true).open(&review).unwrap();
    let old = file.metadata().unwrap().modified().unwrap();
    file.set_modified(old + std::time::Duration::from_secs(3600))
        .unwrap();
    assert!(held(), "the review ran again after its close");
    file.set_modified(old).unwrap();
    assert!(!held());
    finished_item(&control, "other", "waiting", work(reviewer, "review-tab"));
    assert!(held(), "another item's claim stays");
}

#[tokio::test]
async fn throwaway_archive_follows_a_safe_close_without_deleting_history() {
    let root = Scratch::new();
    let file = root.0.join("prefs.json");
    let path = root.0.join("worker.jsonl");
    std::fs::write(&path, "worker history").unwrap();
    let mut world = silent_family(json!({
        "webEdits":"clean", "worktree":null, "sessionPath":path, "agentWorker":true,
        "lastRun":{"id":1,"stopReason":"stop","reply":"Finished.\nResult: ok"}
    }));
    world["prefsFile"] = json!(file);
    let (port, lines) = port_for(world.clone());
    let main = port.clone();
    let listed = json!([{"path":path,"id":"saved-worker","cwd":root.0,"status":"complete","messageCount":2}]);
    let asked = play_main(
        port.clone(),
        lines,
        main_of(move |method, _| match method {
            "release" => {
                let mut next = world.clone();
                next["tabs"].as_array_mut().unwrap().remove(1);
                crate::ports::apply_state(&main, 10, &next.to_string()).unwrap();
                Some(json!(true))
            }
            "stored" => Some(listed.clone()),
            "storedMessages" => Some(agent_run("Finished.\nResult: ok")),
            "mail" => Some(json!(true)),
            _ => None,
        }),
    );
    let control = AgentControl::new(
        port,
        Caps::default(),
        &retire_files(&root),
        Tuning::default(),
        system_clock(),
    )
    .unwrap();
    control.mem().throwaway.insert("kid00001".into());
    control.mailbox.seed("kid00001", 1);
    control.auto_close("main0001").await.unwrap();
    control.auto_close("main0001").await.unwrap();
    assert_eq!(control.host.state().tabs.len(), 1);
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method.starts_with("delete"))
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), "worker history");
    let file = file.to_str().unwrap();
    assert_eq!(
        crate::prefs::get(file, "sidebar.archivedSessions").unwrap(),
        Some(json!(["saved-worker"]))
    );
    crate::prefs::sidebar::update(
        file,
        &json!({"op":"set-sessions-archived","ids":["saved-worker"],"archived":false}),
        "window",
    )
    .unwrap();
    control.retire_stored_workers().await;
    assert_eq!(
        crate::prefs::get(file, "sidebar.archivedSessions").unwrap(),
        Some(json!([]))
    );
}

#[tokio::test]
async fn throwaway_archive_on_relaunch_needs_provenance_and_an_idle_untouched_worker() {
    use crate::agentctl::journal::session_fates::{FatedSession, fate_by};
    let root = Scratch::new();
    let file = root.0.join("prefs.json");
    let path = |id: &str| {
        root.0
            .join(format!("{id}.jsonl"))
            .to_string_lossy()
            .into_owned()
    };
    let mut rows = vec![];
    let mut calls = vec![];
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        calls: Some(super::super::super::JournalFile {
            file: Some(root.0.join("calls.json")),
        }),
        fates: Some(root.0.join("fates.json")),
        ..retire_files(&root)
    };
    let mut fates = crate::agentctl::journal::session_fates::SessionFates::new(files.fates.clone());
    for id in [
        "eligible",
        "typed",
        "unknown",
        "waiting",
        "held",
        "ordinary",
        "running",
        "item",
        "home",
        "problem",
        "manual",
        "hosted",
        "unanswered",
        "recovering",
        "shared",
        "mismatch",
    ] {
        let tab = format!("tab-{id}");
        std::fs::write(path(id), "worker history").unwrap();
        rows.push(json!({"path":path(id),"id":id,"cwd":root.0,"messageCount":2,
            "botChatId":(id=="home").then_some("bot-ada"),"status":if id=="running" {"pending"} else {"complete"}}));
        if id == "hosted" {
            rows.last_mut().unwrap()["heldOnHost"] = json!(true);
        }
        if id == "recovering" {
            rows.last_mut().unwrap()["status"] = json!("recovering");
        }
        if id == "shared" {
            rows.push(json!({"path":path("other"),"id":id,"cwd":root.0}));
        }
        let note = if id == "ordinary" {
            ""
        } else {
            " (throwaway: the tab closes after safe delivery. The conversation stays saved.)"
        };
        calls.push(json!({"key":format!("\n/s/opener.jsonl\n{id}"),"tool":"momo_session_open","callerTabId":"main0001",
            "at":1,"opened":[tab],"result":{"isError":false,"text":format!("Opened session {tab}{note}. It is working on your message.")}}));
        fates.closed(
            FatedSession {
                path: Some(path(id)),
                ids: vec![tab],
                opened_by_session: Some(
                    if id == "mismatch" {
                        "/s/other.jsonl"
                    } else {
                        "/s/opener.jsonl"
                    }
                    .into(),
                ),
                opened_by_device: Some(String::new()),
                ..Default::default()
            },
            if id == "manual" {
                fate_by::PERSON
            } else {
                fate_by::WORKER_DONE
            },
        );
    }
    // A native worker stores a provider id in the close and a journal ref in the catalog.
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let native = "native-worker";
    let journal = root
        .0
        .join("agent-journals")
        .join(format!("{}.jsonl", cli_journal_id(backend, native)));
    std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
    std::fs::write(journal, "worker history").unwrap();
    rows.push(json!({"path":codex_ref(native),"id":"native","cwd":root.0,"status":"unknown"}));
    fates.closed_worker(
        FatedSession {
            native_handle: Some(crate::agent::ResumeHandle::new(backend, native)),
            path: Some(native.into()),
            ids: vec!["native-tab".into()],
            ..Default::default()
        },
        fate_by::WORKER_DONE,
        true,
    );
    std::fs::write(root.0.join("calls.json"), json!(calls).to_string()).unwrap();
    let state =
        json!({"prefsFile":file,"tabs":[tab("another",json!({"sessionPath":path("held")}))]});
    let start = || {
        let rows = rows.clone();
        rig_files(
            state.clone(),
            Caps::default(),
            &files,
            main_of(move |method, args| match method {
                "stored" => Some(json!(rows)),
                "storedMessages" => Some(match args["session"]["id"].as_str().unwrap() {
                    "typed" => typed_run(),
                    "unknown" => json!([]),
                    "waiting" => {
                        json!([{"role":"assistant","content":[{"type":"toolCall","id":"q","name":"momo_report","arguments":{"kind":"question"}}]},
                    {"role":"assistant","content":"Waiting.","stopReason":"stop"}])
                    }
                    "unanswered" => {
                        json!([{"role":"user","content":"please check","attribution":"agent"}])
                    }
                    "problem" => agent_run("Result: problem — stopped"),
                    _ => agent_run("Result: ok"),
                }),
                _ => None,
            }),
        )
    };
    let (control, _) = start();
    finished_item(
        &control,
        "active",
        "working",
        work(&path("item"), "tab-item"),
    );
    control.retire_stored_workers().await;
    let file = file.to_str().unwrap();
    assert_eq!(
        crate::prefs::get(file, "sidebar.archivedSessions").unwrap(),
        Some(json!(["native", "eligible"]))
    );
    crate::prefs::sidebar::update(
        file,
        &json!({"op":"set-sessions-archived","ids":["native","eligible"],"archived":false}),
        "window",
    )
    .unwrap();
    control.host.port().close();
    drop(control);
    let (again, _) = start();
    again.retire_stored_workers().await;
    assert_eq!(
        crate::prefs::get(file, "sidebar.archivedSessions").unwrap(),
        Some(json!([]))
    );
}
