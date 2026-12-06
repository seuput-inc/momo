//! Wave 1 of the harness port (one persistent bot finishes a job and remembers it), end to end over the core with a
//! fake main: the owner makes a bot, saves its SOUL.md and MEMORY.md, the bot adds an item and opens one worker for
//! it, the worker reports its result, and after a restart over the same files the same bot, item and single result
//! are still there, and a resent report changes nothing.

use super::*;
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

/// The world after the bot's chat `bot1` opened the worker `work1`.
fn opened_world(folder: &str) -> Value {
    let mut world = bot_world(folder);
    world["parents"] = json!({ "work1": { "callerTabId": "bot1" } });
    world
}

type Receiver = Arc<Mutex<Option<AgentControl>>>;

/// A fake main that spawns `work1` for the bot's open (accepting the reserved open as main's spawn does) and whose
/// worker bridge fences item work.
fn worker_main(receiver: Receiver) -> impl Fn(&str, &Value) -> Option<Value> + Send + 'static {
    move |method, args| match method {
        "spawn" => {
            let service = receiver.lock().unwrap().clone().unwrap();
            let effect: super::super::super::types::ItemOpen =
                serde_json::from_value(args["request"]["itemOpen"].clone()).unwrap();
            assert!(service.accept_item_open("bot1", &effect, "work1").unwrap());
            Some(json!({ "tabId": "work1" }))
        }
        "command" if args["command"]["type"] == "agent_control_worker" => {
            assert_eq!(args["command"]["managed"], true);
            Some(json!({ "success": true, "data": { "itemFence": 1 } }))
        }
        _ => None,
    }
}

fn worker_results(control: &AgentControl, bot: &str) -> Vec<ItemEventView> {
    let store = control.items();
    let item = store.find(bot, "#1").unwrap().unwrap();
    item.events
        .iter()
        .filter(|event| event.kind == "worker")
        .map(|event| ItemEventView {
            text: event.text.clone().unwrap_or_default(),
            state: event.state.clone().unwrap_or_default(),
            link: event.link.clone().unwrap_or_default(),
        })
        .collect()
}

#[derive(Debug, PartialEq)]
struct ItemEventView {
    text: String,
    state: String,
    link: String,
}

#[tokio::test]
async fn a_bot_hands_one_item_to_one_worker_and_keeps_the_single_result_across_a_restart() {
    let root = Scratch::new();
    let files = flow_files(&root);
    let mails = Mails::default();
    let receiver = Receiver::default();
    let (control, asked, bot) =
        ada_in(&root, &files, mails.clone(), worker_main(receiver.clone())).await;
    *receiver.lock().unwrap() = Some(control.clone());
    let folder = control.bot_named("Ada").unwrap().folder;

    // The owner gives the bot standing instructions and a memory (Bots page › SOUL.md and MEMORY.md).
    for (file, content) in [
        ("SOUL.md", "# Ada\n\nI build small tools for the owner.\n"),
        ("MEMORY.md", "- The owner wants tests first.\n"),
    ] {
        let saved = control
            .bots_command(json!({ "action": "file", "id": bot, "file": file, "content": content }))
            .await
            .unwrap();
        assert_eq!(saved["content"], content);
    }

    // The bot keeps the job as an item and hands it to one worker.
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
    crate::ports::apply_state(control.host.port(), 1, &opened_world(&folder).to_string()).unwrap();
    control.observe_bots();
    {
        let store = control.items();
        let row = store.get(&item).unwrap();
        assert_eq!(row.status, "working");
        assert_eq!(
            row.work.as_ref().and_then(|work| work.session.as_deref()),
            Some("/s/work.jsonl")
        );
    }
    let prompts = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, args)| method == "command" && args["command"]["type"] == "prompt")
        .count();
    assert_eq!(prompts, 1, "the worker got its brief once");

    // The worker reports its result to the bot's chat; the item's Activity shows it once.
    let call = CallId {
        id: "report-call-1".into(),
        resent: false,
        local_session: None,
    };
    let report = json!({ "kind": "done", "text": "Built the tool: bin/tool passes its tests.", "id": "r-1" });
    let reported = control
        .run("work1", "momo_report", report.clone(), Some(call.clone()))
        .await;
    assert!(!reported.is_error, "{}", reported.text);
    let expected = vec![ItemEventView {
        text: "Built the tool: bin/tool passes its tests.".into(),
        state: "done".into(),
        link: "/s/work.jsonl".into(),
    }];
    assert_eq!(worker_results(&control, &bot), expected);
    // The report reached the bot's chat as one new mail (its id is the sender's fingerprint of `r-1`).
    let report_mail = {
        let mails = mails.lock().unwrap();
        assert_eq!(mails.len(), 1, "{mails:?}");
        mails[0].0.clone()
    };
    assert_eq!(delivered(&mails, &report_mail), 1);
    receiver.lock().unwrap().take();
    drop(control);

    // The app restarts over the same files.
    let receiver = Receiver::default();
    let (control, asked) = rig_files(
        opened_world(&folder),
        Caps::default(),
        &files,
        bots_main(mails.clone(), worker_main(receiver.clone())),
    );
    *receiver.lock().unwrap() = Some(control.clone());
    control.observe_bots();
    let again = control.bot_named("Ada").unwrap();
    assert_eq!(again.id, bot);
    assert_eq!(again.home.as_deref(), Some("/s/bot.jsonl"));
    assert_eq!(
        control.items().find(&bot, "#1").unwrap().unwrap().id,
        item,
        "the same item"
    );
    for (file, content) in [
        ("SOUL.md", "# Ada\n\nI build small tools for the owner.\n"),
        ("MEMORY.md", "- The owner wants tests first.\n"),
    ] {
        let read = control
            .bots_command(json!({ "action": "file", "id": bot, "file": file }))
            .await
            .unwrap();
        assert_eq!(read["content"], content);
    }
    assert_eq!(worker_results(&control, &bot), expected);

    // The worker's cut-off tool call comes back after the restart, and the same report is sent again: still one.
    let resent = control
        .run(
            "work1",
            "momo_report",
            report.clone(),
            Some(CallId {
                resent: true,
                ..call
            }),
        )
        .await;
    assert!(!resent.is_error, "{}", resent.text);
    let repeated = control.run("work1", "momo_report", report, None).await;
    assert!(
        repeated.text.contains("already delivered"),
        "{}",
        repeated.text
    );
    assert_eq!(worker_results(&control, &bot), expected);
    assert_eq!(delivered(&mails, &report_mail), 1);

    // The bot's chat is told about its item again by the restarted core.
    control.bots_tick().await;
    let contexts = bot_calls(&asked);
    let (context, _) = contexts.last().expect("the bot chat got its context");
    assert_eq!(context["bot"]["id"], json!(bot));
    assert_eq!(context["items"][0]["number"], 1);
    assert_eq!(context["items"][0]["title"], "Build the tool");

    let bound = || {
        control
            .items()
            .worker_item_finished(None, "work1", Some("/s/work.jsonl"))
    };
    assert_eq!(bound(), Some(false));
    let done = control
        .run(
            "bot1",
            "momo_item",
            json!({"action":"done", "item":item}),
            None,
        )
        .await;
    assert!(!done.is_error, "{}", done.text);
    assert_eq!(bound(), Some(true));
    assert_eq!(
        control
            .items()
            .worker_item_finished(None, "bot1", Some("/s/bot.jsonl")),
        None
    );
}

#[tokio::test]
async fn one_report_id_is_one_item_result_whatever_the_receiver_remembers() {
    let root = Scratch::new();
    let files = flow_files(&root);
    let receiver = Receiver::default();
    // A receiver that says what `remembers` holds: kept (`duplicate`) or new each time.
    let remembers = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // The fake main of one launch: that receiver, and the worker opener answering for `receiver`.
    let main_of = |receiver: Receiver| {
        let held = remembers.clone();
        let opener = worker_main(receiver);
        move |method: &str, args: &Value| -> Option<Value> {
            (method == "mail")
                .then(|| json!({ "duplicate": held.load(std::sync::atomic::Ordering::SeqCst), "journaled": true, "itemSession": args["details"]["itemSession"] }))
                .or_else(|| opener(method, args))
        }
    };
    let (control, _, bot) =
        ada_in(&root, &files, Mails::default(), main_of(receiver.clone())).await;
    *receiver.lock().unwrap() = Some(control.clone());
    let folder = control.bot_named("Ada").unwrap().folder;
    assert!(
        !control
            .run(
                "bot1",
                "momo_item",
                json!({ "action": "add", "title": "Build" }),
                None
            )
            .await
            .is_error
    );
    let item = control
        .items()
        .find(&bot, "#1")
        .unwrap()
        .unwrap()
        .id
        .clone();
    assert!(
        !control
            .run(
                "bot1",
                "momo_session_open",
                json!({ "item": item, "worktree": false, "message": "go" }),
                None
            )
            .await
            .is_error
    );
    crate::ports::apply_state(control.host.port(), 1, &opened_world(&folder).to_string()).unwrap();
    let report = json!({ "kind": "done", "text": "Built.", "id": "r-9" });
    // The item store refuses the write after the receiver took the report (a quit before the item event).
    control.items().set_fail_writes(true).unwrap();
    let cut = control
        .run("work1", "momo_report", report.clone(), None)
        .await;
    assert!(cut.is_error, "{}", cut.text);
    control.items().set_fail_writes(false).unwrap();
    let results = |control: &AgentControl| {
        control
            .items()
            .get(&item)
            .unwrap()
            .events
            .iter()
            .filter(|event| event.kind == "worker")
            .count()
    };
    assert_eq!(results(&control), 0);
    // The app quits there and restarts over the same files: this launch's mailbox never saw the report, and the
    // receiver, which kept it, answers duplicate.
    receiver.lock().unwrap().take();
    drop(control);
    remembers.store(true, std::sync::atomic::Ordering::SeqCst);
    let receiver = Receiver::default();
    let (control, _) = rig_files(
        opened_world(&folder),
        Caps::default(),
        &files,
        bots_main(Mails::default(), main_of(receiver.clone())),
    );
    *receiver.lock().unwrap() = Some(control.clone());
    control.observe_bots();
    assert_eq!(results(&control), 0);
    // Sent again: the item still gets its one result.
    let kept = control
        .run(
            "work1",
            "momo_report",
            report.clone(),
            Some(CallId {
                id: "again-0".into(),
                resent: false,
                local_session: None,
            }),
        )
        .await;
    assert!(!kept.is_error, "{}", kept.text);
    assert_eq!(results(&control), 1);
    // Sent again under new calls, through a receiver that says new each time: still one result.
    remembers.store(false, std::sync::atomic::Ordering::SeqCst);
    for call in ["again-1", "again-2"] {
        let sent = control
            .run(
                "work1",
                "momo_report",
                report.clone(),
                Some(CallId {
                    id: call.into(),
                    resent: false,
                    local_session: None,
                }),
            )
            .await;
        assert!(!sent.is_error, "{}", sent.text);
    }
    assert_eq!(results(&control), 1);
}
