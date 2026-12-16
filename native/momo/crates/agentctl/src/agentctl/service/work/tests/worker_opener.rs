//! A bot's worker after its Home went on in a new conversation and the app restarted: every tab id changed, the
//! worker's saved opener names the Home's old conversation, which no tab holds, and main names no opener for it. The
//! bot's records still place it, so its report, its done mail, `momo_sessions {mine}` and the item's receipt all find
//! the Home's current tab.

use super::bot_flow::worker_main;
use super::*;
use crate::agentctl::runtime::{RuntimeConfig, start};
use crate::agentctl::service::{CallId, JournalFile};

fn flow_files(root: &Scratch) -> Files {
    Files {
        calls: Some(JournalFile {
            file: Some(root.0.join("agent-calls.json")),
        }),
        send_outbox: Some(JournalFile {
            file: Some(root.0.join("send-outbox.json")),
        }),
        mail_outbox: Some(JournalFile {
            file: Some(root.0.join("mail-outbox.json")),
        }),
        ..kept_files(root)
    }
}

const HOME: &str = "/s/bot.jsonl";
const NEXT: &str = "/s/bot-next.jsonl";
const WORK: &str = "/s/work.jsonl";

/// After the relaunch: the Home's tab `home2` holds the conversation it went on in, and the worker's tab `work2`, in
/// another window, still names the old one as its opener. Main names no opener (`parents`) for it.
fn relaunched_world(folder: &str, worker: Value) -> Value {
    let mut work = tab(
        "work2",
        json!({ "title": "Work", "sessionPath": WORK, "openedBySession": HOME, "restored": true }),
    );
    for (key, value) in worker.as_object().cloned().unwrap_or_default() {
        work[key] = value;
    }
    json!({
        "enabled": true,
        "manageEnabled": true,
        "scheduleDevices": [""],
        "tabs": [
            tab("main0001", json!({ "title": "Boss", "sessionPath": "/s/boss.jsonl" })),
            tab("home2", json!({ "title": "Ada chat", "cwd": folder, "sessionPath": NEXT })),
            work,
        ],
        "windowOf": { "main0001": "w", "home2": "w", "work2": "w2" },
    })
}

/// Before the relaunch: the bot's Home `bot1` opened the item's worker `work1`, then went on in a new conversation
/// (the lane's `promote_item_session` and `promote_bot_home`). The bot's folder, its id and the item's id.
async fn rolled_over(root: &Scratch, files: &Files, mails: &Mails) -> (String, String, String) {
    let receiver: Arc<Mutex<Option<AgentControl>>> = Arc::default();
    let (control, _, bot) = ada_in(root, files, mails.clone(), worker_main(receiver.clone())).await;
    *receiver.lock().unwrap() = Some(control.clone());
    let folder = control.bot_named("Ada").unwrap().folder;
    let added = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "add", "title": "Build the tool" }),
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
    let opened = control
        .run(
            "bot1",
            "momo_session_open",
            json!({ "item": item, "worktree": false, "message": "Build the tool." }),
            None,
        )
        .await;
    assert!(!opened.is_error, "{}", opened.text);
    let mut world = bot_world(&folder);
    world["parents"] = json!({ "work1": { "callerTabId": "bot1" } });
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    control.observe_bots();
    assert!(
        control
            .bot_named("Ada")
            .unwrap()
            .workers
            .iter()
            .any(|worker| {
                worker.session == WORK && worker.opened_by_session.as_deref() == Some(HOME)
            }),
        "the bot keeps its worker's link"
    );
    control.promote_local_session(HOME, NEXT);
    control.bots().change(&bot, |record| {
        record.home = Some(NEXT.to_owned());
        record.continue_session(HOME, NEXT);
    });
    control.bots_changed();
    receiver.lock().unwrap().take();
    control.host.port().close();
    (folder, bot, item)
}

/// The runtime's opener recovery over `control`: the asks it made to bind an opener.
async fn recovered(control: &AgentControl, asked: &Asked) -> Vec<(String, Value)> {
    let runtime = start(
        control.clone(),
        control.host.port().id(),
        RuntimeConfig {
            sweep_ms: 0,
            ..RuntimeConfig::default()
        },
    );
    runtime.recover_openers().await;
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, _)| method == "rebindOpener" || method == "setOpener")
        .map(|(method, args)| (method.clone(), args.clone()))
        .collect()
}

#[tokio::test]
async fn a_worker_restored_after_its_bot_s_home_went_on_reports_to_the_home_s_tab_now() {
    let root = Scratch::new();
    let files = flow_files(&root);
    let mails = Mails::default();
    let (folder, bot, item) = rolled_over(&root, &files, &mails).await;

    // The app restarts over the same files: new tab ids, the worker's saved opener names the old conversation.
    let receiver: Arc<Mutex<Option<AgentControl>>> = Arc::default();
    let (control, asked) = rig_files(
        relaunched_world(&folder, json!({})),
        Caps::default(),
        &files,
        bots_main(mails.clone(), worker_main(receiver.clone())),
    );
    *receiver.lock().unwrap() = Some(control.clone());
    control.observe_bots();
    assert_eq!(
        control.bot_named("Ada").unwrap().home.as_deref(),
        Some(NEXT)
    );

    // The Home's own list names its worker, wherever its window is.
    let mine = control
        .run("home2", "momo_sessions", json!({ "mine": true }), None)
        .await;
    assert!(!mine.is_error, "{}", mine.text);
    assert!(
        mine.text
            .starts_with("1 session you opened, in every window:\n- work2 \"Work\""),
        "{}",
        mine.text
    );

    // The runtime binds the worker's saved opener back to the Home's tab, leaving it a restored tab.
    assert_eq!(
        recovered(&control, &asked).await,
        [(
            "rebindOpener".to_owned(),
            json!({ "tabId": "work2", "openerTabId": "home2" })
        )]
    );

    // The worker's report reaches the Home's tab, and the item's Activity shows it.
    let reported = control
        .run(
            "work2",
            "momo_report",
            json!({ "kind": "done", "text": "Built the tool.", "id": "r-1" }),
            Some(CallId {
                id: "report-call-1".into(),
                resent: false,
                local_session: None,
            }),
        )
        .await;
    assert!(!reported.is_error, "{}", reported.text);
    let to_home = mails_to(&asked, "home2");
    assert_eq!(to_home.len(), 1, "{to_home:?}");
    assert!(
        to_home[0]["content"]
            .as_str()
            .unwrap_or("")
            .contains("Built the tool."),
        "{to_home:?}"
    );
    {
        let store = control.items();
        let row = store.find(&bot, "#1").unwrap().unwrap();
        assert!(
            row.events.iter().any(|event| event.kind == "worker"
                && event.state.as_deref() == Some("done")
                && event.text.as_deref() == Some("Built the tool.")),
            "{:?}",
            row.events
        );
    }

    // The item's receipt names the tab that holds its worker, so the bot uses it rather than reopening it.
    let held = control
        .run(
            "home2",
            "momo_session_open",
            json!({ "item": item, "worktree": false, "message": "Continue." }),
            None,
        )
        .await;
    assert!(
        held.text
            .contains("generation 1 held on this computer: /s/work.jsonl (open as work2)."),
        "{}",
        held.text
    );
    // Closing main's port ends the runtime too.
    control.host.port().close();
}

#[tokio::test]
async fn a_worker_whose_home_has_no_tab_reaches_the_home_to_report() {
    let root = Scratch::new();
    let files = flow_files(&root);
    let mails = Mails::default();
    let (control, _, bot) = ada_in(&root, &files, mails.clone(), |_, _| None).await;
    let folder = control.bot_named("Ada").unwrap().folder;
    // The bot's chat handed a session to itself as a worker before the restart.
    let worker = crate::agentctl::journal::bots::BotWorker {
        session: WORK.to_owned(),
        origin: Some(crate::agentctl::journal::bots::WorkerOrigin::Opened),
        opened_by_session: Some(HOME.to_owned()),
        title: "Work".to_owned(),
        cwd: "/repo".to_owned(),
        ..Default::default()
    };
    assert!(control.bots().observe_worker(Some(&bot), "work1", worker));
    control.bots().change(&bot, |record| {
        record.home = Some(NEXT.to_owned());
        record.continue_session(HOME, NEXT);
    });
    control.bots_changed();
    drop(control);

    // After the restart no tab holds the Home yet: main's `reach` opens it in the background as `home2`.
    let mut world = relaunched_world(&folder, json!({}));
    let home = world["tabs"][1].clone();
    world["tabs"].as_array_mut().unwrap().remove(1);
    let (opened_home, mut home_opened) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let (control, asked) = rig_files(
        world.clone(),
        Caps::default(),
        &files,
        bots_main(mails.clone(), move |method, args| {
            (method == "reach" && args["sessionPath"] == NEXT).then(|| {
                let _ = opened_home.send(home.clone());
                Value::Null
            })
        }),
    );
    control.observe_bots();
    let mut reaching = {
        let control = control.clone();
        tokio::spawn(async move {
            control
                .run(
                    "work2",
                    "momo_report",
                    json!({ "kind": "done", "text": "Done.", "id": "r-2" }),
                    None,
                )
                .await
        })
    };
    // Main shows the Home's tab once it opened.
    let home = tokio::select! {
        home = home_opened.recv() => home.expect("main was asked to open the Home"),
        ended = &mut reaching => panic!(
            "the report ended without reaching the bot's Home: {:?}",
            ended.map(|outcome| outcome.text)
        ),
    };
    world["tabs"].as_array_mut().unwrap().insert(1, home);
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    let reported = reaching.await.unwrap();
    assert!(!reported.is_error, "{}", reported.text);
    assert_eq!(mails_to(&asked, "home2").len(), 1);
    assert!(asked.lock().unwrap().iter().any(|(method, args)| {
        method == "rebindOpener" && *args == json!({ "tabId": "work2", "openerTabId": "home2" })
    }));
    control.host.port().close();
}

#[tokio::test]
async fn a_session_with_a_live_opener_or_no_bot_s_link_keeps_its_opener() {
    let root = Scratch::new();
    let files = flow_files(&root);
    let (control, _, bot) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let folder = control.bot_named("Ada").unwrap().folder;
    let worker = crate::agentctl::journal::bots::BotWorker {
        session: WORK.to_owned(),
        origin: Some(crate::agentctl::journal::bots::WorkerOrigin::Opened),
        opened_by_session: Some(NEXT.to_owned()),
        ..Default::default()
    };
    assert!(control.bots().observe_worker(Some(&bot), "work1", worker));
    control.bots().change(&bot, |record| {
        record.home = Some(NEXT.to_owned());
    });
    drop(control);

    // The person's own session in the bot's folder, which no bot record links, and a worker main names a live
    // opener for (another tab): neither is placed anywhere.
    let mut world = relaunched_world(&folder, json!({}));
    world["tabs"].as_array_mut().unwrap().push(tab(
        "solo",
        json!({ "title": "Solo", "sessionPath": "/s/solo.jsonl" }),
    ));
    world["windowOf"]["solo"] = json!("w");
    world["parents"] = json!({ "work2": { "callerTabId": "main0001" } });
    let (control, asked) = rig_files(
        world,
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    );
    control.observe_bots();
    let state = control.host.state();
    assert!(control.worker_openers(&state).is_empty());
    let mine = control
        .run("home2", "momo_sessions", json!({ "mine": true }), None)
        .await;
    assert!(
        mine.text.starts_with("0 sessions you opened"),
        "{}",
        mine.text
    );
    let refused = control
        .run(
            "solo",
            "momo_report",
            json!({ "kind": "done", "text": "Done." }),
            None,
        )
        .await;
    assert!(refused.is_error);
    assert!(
        refused.text.contains("nobody opened this one"),
        "{}",
        refused.text
    );
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "rebindOpener")
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_worker_that_finishes_after_the_relaunch_wakes_the_home_s_tab_with_its_done_mail() {
    let root = Scratch::new();
    let files = flow_files(&root);
    let mails = Mails::default();
    let (folder, _, _) = rolled_over(&root, &files, &mails).await;

    // The worker's turn, cut off by the restart, ran again and ended without a report.
    let finished = json!({
        "lastRun": { "id": 1, "stopReason": "stop" },
        "closeTurn": { "pool": 1, "entry": 1, "turn": 1 },
    });
    // Its brief is in its journal (the outbox owes it nothing: a message owed would be work not done yet).
    let files = Files {
        send_outbox: None,
        ..files
    };
    let (control, asked) = rig_files(
        relaunched_world(&folder, finished.clone()),
        Caps::default(),
        &files,
        bots_main(mails.clone(), |method, args| {
            (method == "command" && args["tabId"] == "work2")
                .then(|| match args["command"]["type"].as_str() {
                    Some("get_state") => Some(json!({
                        "success": true,
                        "data": { "isStreaming": false, "isSettled": true, "queuedMessageCount": 0 }
                    })),
                    Some("get_last_assistant_text") => Some(json!({
                        "success": true,
                        "data": { "text": "Built the tool and its tests pass." }
                    })),
                    // What the restored session's file holds: the worker's answer, no prompt of the person's.
                    Some("get_transcript_page") => Some(json!({
                        "success": true,
                        "data": { "totalMessages": 1, "messages": [{
                            "role": "assistant",
                            "content": [{ "type": "text", "text": "Built the tool and its tests pass." }],
                            "stopReason": "stop"
                        }] }
                    })),
                    _ => None,
                })
                .flatten()
        }),
    );
    control.observe_bots();
    assert_eq!(
        recovered(&control, &asked).await,
        [(
            "rebindOpener".to_owned(),
            json!({ "tabId": "work2", "openerTabId": "home2" })
        )]
    );
    // What main shows once the pool kept the opener (`rebind_tab_opener`): the Home's tab is its opener, still a tab
    // the relaunch restored.
    let mut world = relaunched_world(&folder, finished);
    world["tabs"][2]["autoClosable"] = json!(true);
    world["parents"] = json!({ "work2": { "callerTabId": "home2" } });
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    control.auto_close("home2").await.unwrap();
    let to_home = mails_to(&asked, "home2");
    assert_eq!(to_home.len(), 1, "{to_home:?}");
    let content = to_home[0]["content"].as_str().unwrap_or("");
    assert!(content.contains("<momo-mail from=\"work2\""), "{content}");
    assert!(content.contains("kind=\"done\""), "{content}");
    assert!(
        content.contains("Built the tool and its tests pass."),
        "{content}"
    );
    control.host.port().close();
}
