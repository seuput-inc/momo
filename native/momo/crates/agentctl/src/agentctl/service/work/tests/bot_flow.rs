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
pub(super) fn worker_main(
    receiver: Receiver,
) -> impl Fn(&str, &Value) -> Option<Value> + Send + 'static {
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

async fn add_and_open(control: &AgentControl, bot: &str, folder: &str) -> String {
    let added = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "add", "title": "Build the tool" }),
            None,
        )
        .await;
    assert!(!added.is_error, "{}", added.text);
    let item = control.items().find(bot, "#1").unwrap().unwrap().id.clone();
    let opened = control
        .run(
            "bot1",
            "momo_session_open",
            json!({ "item": item, "worktree": false, "message": "Build the tool." }),
            None,
        )
        .await;
    assert!(!opened.is_error, "{}", opened.text);
    crate::ports::apply_state(control.host.port(), 1, &opened_world(folder).to_string()).unwrap();
    control.observe_bots();
    item
}

#[tokio::test]
async fn worker_scratch_board_done_after_crash_does_not_certify_the_dispatch() {
    use crate::agent::{BackendId, worker_scratch};
    use crate::disk::temp_cleanup::{scan, worker};
    use std::{
        fs,
        time::{Duration, SystemTime},
    };

    const CHILD: &str = "MOMO_TEST_SCRATCH_BOARD";
    const SESSION: &str = "/s/work.jsonl";
    if let Some(profile) = std::env::var_os(CHILD) {
        // Only the parent owns the fixture. Exit with the worker's lease still held.
        let root = std::mem::ManuallyDrop::new(Scratch(profile.into()));
        assert_eq!(
            fs::canonicalize(std::env::temp_dir()).unwrap(),
            fs::canonicalize(&root.0).unwrap()
        );
        let receiver = Receiver::default();
        let (control, _, bot) = ada_in(
            &root,
            &flow_files(&root),
            Mails::default(),
            worker_main(receiver.clone()),
        )
        .await;
        *receiver.lock().unwrap() = Some(control.clone());
        let folder = control.bot_named("Ada").unwrap().folder;
        let item = add_and_open(&control, &bot, &folder).await;
        assert_eq!(
            control.items().bound_worker(None, Some(SESSION)),
            Some((item.as_str(), 1))
        );
        assert_eq!(control.mailbox.current("work1").as_deref(), Some("d1"));
        let lease = worker_scratch::Scratch::for_session(None).unwrap();
        lease
            .bind(&worker_scratch::session_key(&root.0, BackendId::Omp, None, SESSION).unwrap())
            .unwrap();
        fs::write(Path::new(&lease.path()).join("progress"), "draft").unwrap();
        std::mem::forget(lease);
        receiver.lock().unwrap().take();
        return;
    }

    let root = Scratch::new();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(std::thread::current().name().unwrap())
        .env(CHILD, &root.0)
        .env("TMPDIR", &root.0)
        .env("TEMP", &root.0)
        .env("TMP", &root.0)
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(child.wait().unwrap().success());

    // Restore the bot and its ledger, without the worker or any worker report.
    let mut world = bot_world(&root.0.join("Ada").to_string_lossy());
    world["tabs"]
        .as_array_mut()
        .unwrap()
        .retain(|tab| tab["tabId"] != "work1");
    world["windowOf"].as_object_mut().unwrap().remove("work1");
    let (control, _) = rig_files(
        world,
        Caps::default(),
        &flow_files(&root),
        bots_main(Mails::default(), |_, _| None),
    );
    control.observe_bots();
    let bot = control.bot_named("Ada").unwrap();
    let item = control
        .items()
        .find(&bot.id, "#1")
        .unwrap()
        .unwrap()
        .id
        .clone();
    assert_eq!(
        control.items().bound_worker(None, Some(SESSION)),
        Some((item.as_str(), 1))
    );
    let done = control
        .run(
            "bot1",
            "momo_item",
            json!({"action":"done","item":item}),
            None,
        )
        .await;
    assert!(!done.is_error, "{}", done.text);
    assert!(control.items().worker_session_finished(None, SESSION));
    assert!(!control.items().worker_reported(SESSION, |_, _, _| true));

    let temp = fs::canonicalize(&root.0).unwrap();
    let slots = temp.join(worker::ROOT);
    let slot = fs::read_dir(&slots)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(worker::owner(&slot), Some(pid));
    let key = worker_scratch::session_key(&root.0, BackendId::Omp, None, SESSION).unwrap();
    let marker = worker_scratch::marker_name(&key);
    assert_eq!(
        fs::read_to_string(slot.join(&marker)).unwrap(),
        worker::identity(&slot).unwrap()
    );
    assert!(!control.deleted_scratch(&root.0).contains_key(&marker));
    assert!(!slot.join(worker::CLOSED).exists());

    // Only the positive control has a host-issued completion receipt.
    let closed = slots.join(format!("{pid}-{}", "x".repeat(worker::RANDOM)));
    fs::create_dir_all(closed.join("work")).unwrap();
    fs::write(
        closed.join(worker::CLOSED),
        worker::identity(&closed).unwrap(),
    )
    .unwrap();
    let later = SystemTime::now() + Duration::from_secs(2 * 3600 + 1);
    let candidates = scan(&root.0, &temp, later, false);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].path(), closed);
    assert_eq!(fs::read(slot.join("work/progress")).unwrap(), b"draft");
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
    let item = add_and_open(&control, &bot, &folder).await;
    {
        let store = control.items();
        let row = store.get(&item).unwrap();
        assert_eq!(row.status, "working");
        assert_eq!(
            row.work.as_ref().and_then(|work| work.session.as_deref()),
            Some("/s/work.jsonl")
        );
    }
    let marks = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, args)| {
            method == "command" && args["command"]["type"] == "agent_control_worker"
        })
        .map(|(_, args)| args["command"]["worktree"].clone())
        .collect::<Vec<_>>();
    assert_eq!(marks, [json!(false)]);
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

    let bound = || control.worker_item_finished(&control.host.state().tabs[3]);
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
        control.worker_item_finished(&control.host.state().tabs[1]),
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

#[tokio::test]
async fn closing_an_opener_reclaims_only_its_landed_orphan_after_release() {
    for landed in [true, false] {
        let mut world = family();
        let child = &mut world["tabs"][1];
        child["autoClosable"] = json!(true);
        child["webEdits"] = json!("clean");
        child["closeTurn"] = json!({"pool":1,"entry":2,"turn":1});
        child["lastRun"] = json!({"id":1,"stopReason":"stop","reply":"Result: ok"});
        let (port, lines) = port_for(world.clone());
        let main = port.clone();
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
                "landing" => Some(json!({"hasWork":true,"clean":true,"landed":landed})),
                "removeSafeWorktree" => Some(json!({"removal":"removed"})),
                _ => None,
            }),
        );
        let control = AgentControl::new(
            port,
            Caps::default(),
            &Files::default(),
            Tuning::default(),
            system_clock(),
        )
        .unwrap();
        control.close_orphans(vec!["alpha001".into()], None).await;
        let calls = asked.lock().unwrap();
        assert!(calls.iter().any(|(method, _)| method == "release"));
        assert_eq!(
            calls
                .iter()
                .any(|(method, _)| method == "removeSafeWorktree"),
            landed
        );
        assert!(!calls.iter().any(|(method, _)| method == "deleteStored"));
    }
}

#[tokio::test]
async fn non_omp_workers_retire_on_item_done_and_merge_across_all_backends() {
    use crate::agentctl::service::text::is_done_report;

    // MCP-prefixed momo_report tool names emitted by non-OMP backends count as done reports.
    let done_args = json!({ "kind": "done", "text": "Finished." });
    for tool_name in [
        "momo_report",
        "mcp_momo_momo_report",
        "mcp__momo__momo_report",
        "momo/momo_report",
        "momo:momo_report",
    ] {
        assert!(is_done_report(tool_name, &done_args), "{tool_name}");
    }
    assert!(!is_done_report(
        "mcp_momo_momo_report",
        &json!({ "kind": "done", "to": "sibling", "text": "hi" })
    ));

    let backends = [
        (
            "antigravity",
            json!({ "kind": "provider_cli", "provider": "antigravity" }),
            "agy-conv-1",
            "ready",
        ),
        (
            "claude",
            json!({ "kind": "provider_cli", "provider": "claude_code" }),
            "claude-sess-1",
            "asleep",
        ),
        (
            "codex",
            json!({ "kind": "provider_cli", "provider": "codex" }),
            "thread-codex-1",
            "asleep",
        ),
        (
            "direct",
            json!({ "kind": "direct_api", "provider": "open_ai" }),
            "direct:session-1",
            "ready",
        ),
    ];

    for (idx, (tag, backend, native_id, status)) in backends.into_iter().enumerate() {
        let root = Scratch::new();
        let files = flow_files(&root);
        let mails = Mails::default();
        let receiver = Receiver::default();
        let closed = Arc::new(Mutex::new(Vec::<String>::new()));
        let deleted = Arc::new(Mutex::new(Vec::<Value>::new()));
        let removed_wt = Arc::new(Mutex::new(Vec::<String>::new()));
        let closed_ref = closed.clone();
        let deleted_ref = deleted.clone();
        let removed_ref = removed_wt.clone();
        let world_ref: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
        let receiver_cb = receiver.clone();
        let state_ver = Arc::new(std::sync::atomic::AtomicU64::new(10));
        let opener = worker_main(receiver.clone());
        let (control, asked, bot) = ada_in(&root, &files, mails.clone(), move |method, args| {
            match method {
                "command" if args["command"]["type"] == "get_state" => Some(
                    json!({ "success": true, "data": { "isStreaming": false, "isCompacting": false, "queuedMessageCount": 0 } }),
                ),
                "command" if args["command"]["type"] == "get_last_assistant_text" => {
                    Some(json!({ "success": false, "error": "unsupported" }))
                }
                "command" if args["command"]["type"] == "get_transcript_page" => {
                    Some(json!({ "success": true, "data": { "messages": [] } }))
                }
                "storedMessages" => Some(json!([])),
                "exited" => Some(json!(null)),
                "landing" => Some(json!({ "hasWork": true, "landed": true, "clean": true })),
                "branchFacts" => Some(json!({
                    "branch": "momo/agent/w",
                    "baseBranch": "dev",
                    "commitsAhead": 1,
                    "uncommitted": 0,
                    "untracked": 0,
                    "merged": false
                })),
                "mergeBranch" => Some(json!({
                    "merged": true,
                    "sha": "abc1234",
                    "summary": "1 file changed"
                })),
                "removeSafeWorktree" => {
                    removed_ref
                        .lock()
                        .unwrap()
                        .push(args["worktree"]["branch"].as_str().unwrap().to_owned());
                    Some(json!({ "removal": "removed" }))
                }
                "deleteStored" => {
                    deleted_ref.lock().unwrap().push(args["session"].clone());
                    Some(json!(null))
                }
                _ => opener(method, args),
            }
        })
        .await;
        let _ = receiver_cb;
        let _ = closed_ref;
        *receiver.lock().unwrap() = Some(control.clone());
        let folder = control.bot_named("Ada").unwrap().folder;

        // Add item and bind non-OMP worker.
        let added = control
            .run(
                "bot1",
                "momo_item",
                json!({ "action": "add", "title": format!("Task {tag}") }),
                None,
            )
            .await;
        assert!(!added.is_error, "{tag}: {}", added.text);
        let item = control
            .items()
            .find(&bot, "#1")
            .unwrap()
            .unwrap()
            .id
            .clone();

        let mut world = opened_world(&folder);
        world["manageEnabled"] = json!(true);
        // Simulate bot still busy when calling momo_item done / momo_merge (`tabs[1]` is `bot1`, `tabs[3]` is `work1`).
        world["tabs"][1]["busy"] = json!(true);
        world["tabs"][3] = json!({
            "tabId": "work1",
            "title": format!("Worker {tag}"),
            "cwd": "/wt/w",
            "status": status,
            "busy": false,
            "asks": [],
            "hidden": false,
            "sessionPath": native_id,
            "backend": backend,
            "nativeHandle": { "backend": backend, "nativeId": native_id },
            "autoClosable": true,
            "lastRun": { "id": 1, "stopReason": "stop", "reply": "All done." },
            "closeTurn": { "pool": 1, "entry": 2, "turn": 1 },
            "worktree": { "path": "/wt/w", "branch": "momo/agent/w", "baseCwd": "/repo" }
        });
        *world_ref.lock().unwrap() = Some(world.clone());
        let v = state_ver.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        crate::ports::apply_state(control.host.port(), v, &world.to_string()).unwrap();

        // Bind item work directly to the native worker tab & session.
        {
            let mut store = control.items();
            store
                .commit_work(
                    &item,
                    crate::agentctl::journal::items::ItemWork {
                        origin: None,
                        review: false,
                        generation: 1,
                        requested_by: "/s/bot.jsonl".into(),
                        device: None,
                        released: false,
                        revoked: false,
                        rollback_pending: false,
                        process_tag: None,
                        retired: Vec::new(),
                        revoked_workers: Vec::new(),
                        request: None,
                        effect_key: format!("eff-{tag}"),
                        accepted_tab: Some("work1".into()),
                        session: Some(native_id.into()),
                    },
                )
                .unwrap();
        }
        control.observe_bots();

        let complete = async {
            if idx % 2 != 0 {
                let merged = control
                    .run("bot1", "momo_merge", json!({ "session": "work1" }), None)
                    .await;
                assert!(!merged.is_error, "{tag}: {}", merged.text);
                assert!(closed.lock().unwrap().is_empty(), "open item after merge");
                assert!(deleted.lock().unwrap().is_empty());
            }
            let report = control
                .run(
                    "work1",
                    "momo_report",
                    json!({"kind":"done","text":"All done."}),
                    None,
                )
                .await;
            assert!(!report.is_error, "{tag}: {}", report.text);
            let done = control
                .run(
                    "bot1",
                    "momo_item",
                    json!({ "action": "done", "item": item }),
                    None,
                )
                .await;
            assert!(!done.is_error, "{tag}: {}", done.text);
        };
        // The merge cannot dispose of an open item's worker. Closing the item can.
        let close_watch = async {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
            while tokio::time::Instant::now() < deadline {
                let target = {
                    let log = asked.lock().unwrap();
                    log.iter().find_map(|(method, args)| {
                        (method == "view" && args["event"]["how"] == "close")
                            .then(|| args["event"]["tabId"].as_str().map(str::to_owned))
                            .flatten()
                    })
                };
                if let Some(id) = target {
                    closed.lock().unwrap().push(id.clone());
                    if let Some(world) = world_ref.lock().unwrap().as_mut()
                        && let Some(tabs) = world["tabs"].as_array_mut()
                    {
                        tabs.retain(|t| t["tabId"] != id);
                    }
                    if let Some(world) = world_ref.lock().unwrap().clone() {
                        let v = state_ver.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        crate::ports::apply_state(control.host.port(), v, &world.to_string())
                            .unwrap();
                    }
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        tokio::join!(complete, close_watch);
        assert_eq!(
            *closed.lock().unwrap(),
            vec!["work1".to_owned()],
            "{tag} ({status}) tab should close on first pass"
        );
        assert_eq!(
            *removed_wt.lock().unwrap(),
            vec!["momo/agent/w".to_owned()],
            "{tag} ({status}) worktree should be removed"
        );
        assert!(deleted.lock().unwrap().is_empty(), "{tag} ({status})");
        assert_eq!(
            control.fates().of(native_id, None).unwrap().state,
            crate::agentctl::journal::session_fates::FateState::Closed
        );

        // Pruning deleted sessions removes the retired worker from bots.json too.
        assert!(control.bots().forget_sessions(|path, _| path == native_id));
        assert!(
            control
                .bot_named("Ada")
                .unwrap()
                .workers
                .iter()
                .all(|w| w.session != native_id)
        );
        receiver.lock().unwrap().take();
    }
}

#[tokio::test]
async fn done_report_mail_reminds_coordinator_to_close_working_item() {
    let root = Scratch::new();
    let files = flow_files(&root);
    let mails = Mails::default();
    let receiver = Receiver::default();
    let (control, asked, bot) =
        ada_in(&root, &files, mails.clone(), worker_main(receiver.clone())).await;
    *receiver.lock().unwrap() = Some(control.clone());
    let folder = control.bot_named("Ada").unwrap().folder;

    let added = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "add", "title": "Sync board on done" }),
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
            json!({ "item": item, "worktree": false, "message": "Do it." }),
            None,
        )
        .await;
    assert!(!opened.is_error, "{}", opened.text);
    assert!(
        !opened.text.contains("momo_session_open { sessions:"),
        "{}",
        opened.text
    );
    crate::ports::apply_state(control.host.port(), 1, &opened_world(&folder).to_string()).unwrap();
    control.observe_bots();

    // While item #1 is still `working`, a `done` report mail reminds the coordinator with `#1` and `momo_item done`.
    let reported = control
        .run(
            "work1",
            "momo_report",
            json!({ "kind": "done", "text": "Finished work.", "id": "r-working" }),
            None,
        )
        .await;
    assert!(!reported.is_error, "{}", reported.text);
    let first_mails = mails_to(&asked, "bot1");
    assert_eq!(first_mails.len(), 1, "{first_mails:?}");
    let first_content = first_mails[0]["content"].as_str().unwrap_or("");
    assert!(first_content.contains("#1"), "{first_content}");
    assert!(
        !first_content.contains("momo_session_open { sessions:"),
        "{first_content}"
    );
    assert!(
        first_content.contains(
            "검토·병합이 끝나면 반드시 `momo_item done`으로 아이템을 닫아 보드를 최신화하세요"
        ),
        "{first_content}"
    );

    // Once item #1 is closed, a later `done` report does not carry the working-item reminder.
    let closed = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "done", "item": "#1", "note": "Merged." }),
            None,
        )
        .await;
    assert!(!closed.is_error, "{}", closed.text);
    let reported_after = control
        .run(
            "work1",
            "momo_report",
            json!({ "kind": "done", "text": "Follow-up done.", "id": "r-closed" }),
            None,
        )
        .await;
    assert!(!reported_after.is_error, "{}", reported_after.text);
    let all_mails = mails_to(&asked, "bot1");
    assert_eq!(all_mails.len(), 2, "{all_mails:?}");
    let second_content = all_mails[1]["content"].as_str().unwrap_or("");
    assert!(
        !second_content.contains("momo_item done"),
        "closed item should not trigger board-sync reminder: {second_content}"
    );
    receiver.lock().unwrap().take();
}

#[tokio::test]
async fn worktree_false_pending_promoted_and_restored_native_workers_preserve_journals() {
    use crate::agent::journal::cli_journal_id;
    use crate::agent::{BackendId, DirectApiProvider, ProviderCliKind};

    // Case 1: `worktree: false` paired Claude Code worker whose `work.session` stayed `momo-pending-*`
    // while the tab promoted to its real UUID and lacked `nativeHandle` on the snapshot.
    {
        let root = Scratch::new();
        let files = flow_files(&root);
        let mails = Mails::default();
        let receiver = Receiver::default();
        let deleted: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let closed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let deleted_ref = deleted.clone();
        let world_ref: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
        let state_ver = Arc::new(std::sync::atomic::AtomicU64::new(10));
        let opener = worker_main(receiver.clone());
        let (control, asked, bot) = ada_in(&root, &files, mails.clone(), move |method, args| {
            match method {
                "command" if args["command"]["type"] == "get_state" => Some(
                    json!({ "success": true, "data": { "isStreaming": false, "isCompacting": false, "queuedMessageCount": 0 } }),
                ),
                "command" if args["command"]["type"] == "get_last_assistant_text" => {
                    Some(json!({ "success": false, "error": "unsupported" }))
                }
                "command" if args["command"]["type"] == "get_transcript_page" => {
                    Some(json!({ "success": true, "data": { "messages": [] } }))
                }
                "storedMessages" => Some(json!([])),
                "exited" => Some(json!(null)),
                "deleteStored" => {
                    deleted_ref.lock().unwrap().push(args["session"].clone());
                    Some(json!(null))
                }
                _ => opener(method, args),
            }
        })
        .await;
        *receiver.lock().unwrap() = Some(control.clone());
        let folder = control.bot_named("Ada").unwrap().folder;

        let added = control
            .run(
                "bot1",
                "momo_item",
                json!({ "action": "add", "title": "Release v0.13.1" }),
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

        let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let pending_id = "momo-pending-release-256";
        let real_id = "claude-release-uuid-256";
        let mut world = opened_world(&folder);
        world["manageEnabled"] = json!(true);
        world["tabs"][1]["busy"] = json!(true);
        world["tabs"][3] = json!({
            "tabId": "work1",
            "title": "v0.13.1",
            "cwd": "/repo",
            "device": "mac-mini",
            "deviceName": "Mac mini",
            "status": "ready",
            "busy": false,
            "asks": [],
            "hidden": false,
            "sessionPath": real_id,
            "backend": claude,
            "autoClosable": true,
            "lastRun": { "id": 1, "stopReason": "stop", "reply": "Released.\nResult: ok" },
            "closeTurn": { "pool": 1, "entry": 2, "turn": 1 }
        });
        *world_ref.lock().unwrap() = Some(world.clone());
        let v = state_ver.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        crate::ports::apply_state(control.host.port(), v, &world.to_string()).unwrap();

        {
            let mut store = control.items();
            store
                .commit_work(
                    &item,
                    crate::agentctl::journal::items::ItemWork {
                        origin: None,
                        review: false,
                        generation: 1,
                        requested_by: "/s/bot.jsonl".into(),
                        device: Some("mac-mini".into()),
                        released: false,
                        revoked: false,
                        rollback_pending: false,
                        process_tag: None,
                        retired: Vec::new(),
                        revoked_workers: Vec::new(),
                        request: None,
                        effect_key: "eff-release".into(),
                        accepted_tab: Some("work1".into()),
                        session: Some(pending_id.into()),
                    },
                )
                .unwrap();
        }
        // `settle_item_links` promotes the paired worker's pending `work.session` to the confirmed UUID.
        assert!(control.settle_item_links(&control.host.state()));
        assert_eq!(
            control
                .items()
                .get(&item)
                .and_then(|i| i.work.as_ref().and_then(|w| w.session.clone())),
            Some(real_id.to_owned())
        );

        let done = control.run(
            "bot1",
            "momo_item",
            json!({ "action": "done", "item": item }),
            None,
        );

        let close_watch = async {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
            while tokio::time::Instant::now() < deadline {
                let target = {
                    let log = asked.lock().unwrap();
                    log.iter().find_map(|(method, args)| {
                        (method == "view" && args["event"]["how"] == "close")
                            .then(|| args["event"]["tabId"].as_str().map(str::to_owned))
                            .flatten()
                    })
                };
                if let Some(id) = target {
                    closed.lock().unwrap().push(id.clone());
                    if let Some(world) = world_ref.lock().unwrap().as_mut()
                        && let Some(tabs) = world["tabs"].as_array_mut()
                    {
                        tabs.retain(|t| t["tabId"] != id);
                    }
                    if let Some(world) = world_ref.lock().unwrap().clone() {
                        let v = state_ver.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        crate::ports::apply_state(control.host.port(), v, &world.to_string())
                            .unwrap();
                    }
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        // No timer pass: a non-worktree worker retires in the item operation too.
        let (done, ()) = tokio::join!(done, close_watch);
        assert!(!done.is_error, "{}", done.text);
        assert_eq!(*closed.lock().unwrap(), vec!["work1".to_owned()]);
        assert!(deleted.lock().unwrap().is_empty());
        receiver.lock().unwrap().take();
    }

    // Case 2: asleep `worktree: false` Codex throwaway worker reads transcript via `momo-journal:codex:...`
    // and keeps the same saved journal after the tab closes.
    {
        let root = Scratch::new();
        let files = flow_files(&root);
        let mails = Mails::default();
        let receiver = Receiver::default();
        let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
        let native_id = "codex-asleep-256";
        let expected_ref = crate::sessions::journal_ref(codex, &cli_journal_id(codex, native_id));
        let stored_reads: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let deleted_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let reads_ref = stored_reads.clone();
        let del_ref = deleted_paths.clone();
        let world_ref: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
        let state_ver = Arc::new(std::sync::atomic::AtomicU64::new(10));
        let opener = worker_main(receiver.clone());
        let (control, asked, _) = ada_in(&root, &files, mails.clone(), move |method, args| {
            match method {
                "storedMessages" => {
                    let path = args["session"]["path"].as_str().unwrap_or("").to_owned();
                    reads_ref.lock().unwrap().push(path.clone());
                    if path.starts_with("momo-journal:") {
                        Some(json!([
                            { "role": "user", "content": "<momo-agent-message from=\"Ada\">Check</momo-agent-message>" },
                            { "role": "assistant", "content": "Checked.\nResult: ok", "stopReason": "stop" }
                        ]))
                    } else {
                        Some(json!([]))
                    }
                }
                "exited" => Some(json!(null)),
                "deleteStored" => {
                    let path = args["session"]["path"].as_str().unwrap_or("").to_owned();
                    del_ref.lock().unwrap().push(path);
                    Some(Value::Null)
                }
                _ => opener(method, args),
            }
        })
        .await;
        *receiver.lock().unwrap() = Some(control.clone());
        let folder = control.bot_named("Ada").unwrap().folder;
        let mut world = opened_world(&folder);
        world["manageEnabled"] = json!(true);
        world["tabs"][3] = json!({
            "tabId": "work1",
            "title": "Throwaway codex",
            "cwd": "/repo",
            "status": "asleep",
            "busy": false,
            "asks": [],
            "hidden": false,
            "sessionPath": native_id,
            "backend": codex,
            "autoClosable": true,
            "lastRun": { "id": 1, "stopReason": "stop", "reply": "Checked.\nResult: ok" },
            "closeTurn": { "pool": 1, "entry": 2, "turn": 1 }
        });
        *world_ref.lock().unwrap() = Some(world.clone());
        let v = state_ver.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        crate::ports::apply_state(control.host.port(), v, &world.to_string()).unwrap();
        control.mem().throwaway.insert("work1".into());
        control.mem().collected.insert("work1".into());
        // Seed mailbox done so throwaway does not wait a second pass for auto_done delivery.
        control
            .run(
                "work1",
                "momo_report",
                json!({ "kind": "done", "text": "Checked.\nResult: ok", "id": "r-codex-256" }),
                None,
            )
            .await;

        let close_watch = async {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
            while tokio::time::Instant::now() < deadline {
                let target = {
                    let log = asked.lock().unwrap();
                    log.iter().find_map(|(method, args)| {
                        (method == "view" && args["event"]["how"] == "close")
                            .then(|| args["event"]["tabId"].as_str().map(str::to_owned))
                            .flatten()
                    })
                };
                if let Some(id) = target {
                    if let Some(world) = world_ref.lock().unwrap().as_mut()
                        && let Some(tabs) = world["tabs"].as_array_mut()
                    {
                        tabs.retain(|t| t["tabId"] != id);
                    }
                    if let Some(world) = world_ref.lock().unwrap().clone() {
                        let v = state_ver.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        crate::ports::apply_state(control.host.port(), v, &world.to_string())
                            .unwrap();
                    }
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        let (auto_res, ()) = tokio::join!(control.auto_close("bot1"), close_watch);
        auto_res.unwrap();
        assert!(
            stored_reads.lock().unwrap().contains(&expected_ref),
            "asleep native worker must read storedMessages via journal ref: {:?}",
            *stored_reads.lock().unwrap()
        );
        assert!(deleted_paths.lock().unwrap().is_empty());
        assert_eq!(
            control.fates().of(native_id, None).unwrap().state,
            crate::agentctl::journal::session_fates::FateState::Closed
        );
        receiver.lock().unwrap().take();
    }

    // Case 3: restored `worktree: true` Direct API worker keeps its journal after removing a landed worktree.
    {
        let root = Scratch::new();
        let files = flow_files(&root);
        let mails = Mails::default();
        let receiver = Receiver::default();
        let direct = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let native_id = "direct:550e8400-e29b-41d4-a716-446655440999";
        let expected_ref =
            crate::sessions::journal_ref(direct, "550e8400-e29b-41d4-a716-446655440999");
        let deleted: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let removed_wt: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let del_ref = deleted.clone();
        let wt_ref = removed_wt.clone();
        let world_ref: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
        let state_ver = Arc::new(std::sync::atomic::AtomicU64::new(10));
        let opener = worker_main(receiver.clone());
        let (control, asked, _) = ada_in(&root, &files, mails.clone(), move |method, args| {
            match method {
                "storedMessages" => {
                    if args["session"]["path"] == expected_ref {
                        Some(json!([
                            { "role": "user", "attribution": "agent", "content": "<momo-agent-message from=\"Ada\">\nFix\n</momo-agent-message>" },
                            { "role": "assistant", "content": "Fixed.\nResult: ok", "stopReason": "stop" }
                        ]))
                    } else {
                        Some(json!([]))
                    }
                }
                "exited" => Some(json!(null)),
                "landing" => Some(json!({ "hasWork": true, "landed": true, "clean": true })),
                "removeSafeWorktree" => {
                    wt_ref
                        .lock()
                        .unwrap()
                        .push(args["worktree"]["branch"].as_str().unwrap().to_owned());
                    Some(json!({ "removal": "removed" }))
                }
                "deleteStored" => {
                    del_ref.lock().unwrap().push(args["session"].clone());
                    Some(json!(null))
                }
                _ => opener(method, args),
            }
        })
        .await;
        *receiver.lock().unwrap() = Some(control.clone());
        let folder = control.bot_named("Ada").unwrap().folder;
        let mut world = opened_world(&folder);
        world["manageEnabled"] = json!(true);
        world["tabs"][3] = json!({
            "tabId": "work1",
            "title": "Restored direct worker",
            "cwd": "/wt/w",
            "status": "asleep",
            "busy": false,
            "asks": [],
            "hidden": false,
            "sessionPath": native_id,
            "backend": direct,
            "autoClosable": true,
            "restored": true,
            "closeTurn": { "pool": 1, "entry": 2, "turn": 0 },
            "worktree": { "path": "/wt/w", "branch": "momo/agent/w", "baseCwd": "/repo" }
        });
        *world_ref.lock().unwrap() = Some(world.clone());
        let v = state_ver.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        crate::ports::apply_state(control.host.port(), v, &world.to_string()).unwrap();

        let close_watch = async {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
            while tokio::time::Instant::now() < deadline {
                let target = {
                    let log = asked.lock().unwrap();
                    log.iter().find_map(|(method, args)| {
                        (method == "view" && args["event"]["how"] == "close")
                            .then(|| args["event"]["tabId"].as_str().map(str::to_owned))
                            .flatten()
                    })
                };
                if let Some(id) = target {
                    if let Some(world) = world_ref.lock().unwrap().as_mut()
                        && let Some(tabs) = world["tabs"].as_array_mut()
                    {
                        tabs.retain(|t| t["tabId"] != id);
                    }
                    if let Some(world) = world_ref.lock().unwrap().clone() {
                        let v = state_ver.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        crate::ports::apply_state(control.host.port(), v, &world.to_string())
                            .unwrap();
                    }
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        let (auto_res, ()) = tokio::join!(control.auto_close("bot1"), close_watch);
        auto_res.unwrap();
        assert_eq!(*removed_wt.lock().unwrap(), vec!["momo/agent/w".to_owned()]);
        assert!(deleted.lock().unwrap().is_empty());
        receiver.lock().unwrap().take();
    }
}

#[tokio::test]
async fn an_open_item_or_unconfirmed_cancel_vetoes_even_throwaway_native_workers() {
    use crate::agent::{BackendId, ProviderCliKind};
    let root = Scratch::new();
    let (control, asked, bot) = ada(&root, Mails::default(), |method, args| match method {
        "command" if args["command"]["type"] == "get_state" => {
            Some(json!({"success":true,"data":{"isStreaming":false}}))
        }
        "release" => Some(json!(false)),
        _ => None,
    })
    .await;
    let added = control
        .run(
            "bot1",
            "momo_item",
            json!({"action":"add","title":"Investigate"}),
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
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let native = "thread-566";
    let journal = crate::sessions::journal_ref(
        backend,
        &crate::agent::journal::cli_journal_id(backend, native),
    );
    let mut world = opened_world(&control.bot_named("Ada").unwrap().folder);
    world["tabs"][3] = tab(
        "work1",
        json!({
            "sessionPath":native, "backend":backend, "device":"peer","webEdits":"clean",
            "autoClosable":true, "lastRun":{"id":1,"stopReason":"stop","reply":"Result: ok"},
            "closeTurn":{"pool":1,"entry":2,"turn":1}
        }),
    );
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    let work = serde_json::from_value(json!({
        "generation":1, "requestedBy":"/s/bot.jsonl", "acceptedTab":"before-restart",
        "device":"peer", "session":journal, "effectKey":"worker"
    }))
    .unwrap();
    control.items().commit_work(&item, work).unwrap();
    control.mem().throwaway.insert("work1".into());
    let tab = control.host.state().tabs[3].clone();
    for status in ["working", "waiting", "needs_you", "canceled"] {
        control
            .items()
            .change(&item, |row| row.status = status.into())
            .unwrap();
        assert_eq!(control.worker_item_finished(&tab), Some(false), "{status}");
        control.auto_close("bot1").await.unwrap();
    }
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| matches!(method.as_str(), "release" | "deleteStored"))
    );
    control
        .items()
        .change(&item, |row| row.work.as_mut().unwrap().released = true)
        .unwrap();
    assert_eq!(control.worker_item_finished(&tab), Some(true));
    control.auto_close("bot1").await.unwrap();
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "release")
    );
    let mut other = tab.clone();
    other.device = None;
    assert_eq!(control.worker_item_finished(&other), None);
    control
        .items()
        .change(&item, |row| {
            row.work.as_mut().unwrap().session = Some(native.into())
        })
        .unwrap();
    other = tab;
    other.session_path = Some(journal);
    assert_eq!(control.worker_item_finished(&other), Some(true));
    other.former_ids.push("before-restart".into());
    other.session_path = Some("different-conversation".into());
    assert_eq!(control.worker_item_finished(&other), Some(false));
}

#[tokio::test]
async fn delivered_one_off_work_keeps_history_after_a_safe_close() {
    use crate::agent::{BackendId, ProviderCliKind};
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let native = "reopened-worker";
    for (case, close) in [
        ("done", true),
        ("image", true),
        ("throwaway", true),
        ("throwaway-failed", true),
        ("throwaway-dirty", false),
        ("throwaway-unmerged", false),
        ("throwaway-user", false),
        ("automatic", true),
        ("peer", true),
        ("untouched-branch", true),
        ("user", false),
        ("ordinary", false),
        ("reopened", false),
        ("dirty", false),
        ("unmerged", false),
        ("restored-user", false),
        ("review", false),
        ("problem", false),
        ("busy", false),
    ] {
        let mut world = silent_family(json!({
            "webEdits":"clean", "userTouched":matches!(case, "user" | "throwaway-user"), "autoClosable":case!="ordinary",
            "restored":case=="restored-user", "busy":case=="busy"
        }));
        if case == "image" || case.starts_with("throwaway") {
            world["tabs"][0]["busy"] = json!(true);
            world["tabs"][1]["sessionPath"] = json!(
                "/accounts/omp/acc_123/sessions/project/time_01a27200-0000-7000-8000-000000000001.jsonl"
            );
            world["tabs"][1]["backend"] = json!({"kind":"omp"});
            if case == "throwaway-failed" {
                world["tabs"][1]["lastRun"]["stopReason"] = json!("aborted");
            }
        }
        let tree =
            case == "untouched-branch" || case.ends_with("dirty") || case.ends_with("unmerged");
        if !tree {
            world["tabs"][1]["worktree"] = Value::Null;
        }
        if case == "reopened" {
            world["tabs"][1]["sessionPath"] = json!(native);
            world["tabs"][1]["backend"] = json!(backend);
        }
        if case == "peer" {
            world["tabs"][1]["device"] = json!("peer");
            world["tabs"][1]["sessionPath"] = json!("momo-journal:codex:worker");
        }
        let (port, lines) = port_for(world.clone());
        let main = port.clone();
        let asked = play_main(
            port.clone(),
            lines,
            main_of(move |method, args| match method {
                "release" => {
                    let mut next = world.clone();
                    let tabs = next["tabs"].as_array_mut().unwrap();
                    tabs.remove(1);
                    if case == "reopened" {
                        let journal = crate::sessions::journal_ref(
                            backend,
                            &crate::agent::journal::cli_journal_id(backend, native),
                        );
                        tabs.push(tab("person", json!({"sessionPath":journal})));
                    }
                    crate::ports::apply_state(&main, 10, &next.to_string()).unwrap();
                    Some(json!(true))
                }
                "command" if case == "image" && args["command"]["type"] == "get_state" => Some(
                    json!({"success":true,"data":{"isStreaming":false,"isSettled":true,"model":{"id":"image","provider":"test"}}}),
                ),
                "command" if args["command"]["type"] == "get_last_assistant_text" => {
                    let text = match case {
                        "automatic" => "Finished.\nResult: ok",
                        "problem" => "Result: problem — failed",
                        _ => "Finished.",
                    };
                    Some(json!({"success":true,"data":{"text":text}}))
                }
                "storedMessages" => Some(json!([{"role":"user","content":"My own request"}])),
                "landing" => Some(
                    json!({"hasWork":case!="untouched-branch","landed":!case.ends_with("unmerged"),"clean":!case.ends_with("dirty")}),
                ),
                "removeSafeWorktree" => Some(json!({"removal":"removed"})),
                "mail" => Some(json!(true)),
                _ => None,
            }),
        );
        let control = AgentControl::new(
            port,
            Caps::default(),
            &Files::default(),
            Tuning::default(),
            system_clock(),
        )
        .unwrap();
        let worker = super::super::bots::worker_seen(&control.host.state().tabs[1], None, "", None);
        if case.starts_with("throwaway") {
            control.mem().throwaway.insert("kid00001".into());
        }
        let automatic = case == "automatic" || case.starts_with("throwaway");
        if !automatic {
            let kind = if case == "review" { "review" } else { "done" };
            let report = control
                .run(
                    "kid00001",
                    "momo_report",
                    json!({"kind":kind,"text":"Finished."}),
                    None,
                )
                .await;
            assert!(!report.is_error, "{case}: {}", report.text);
        }
        control.auto_close("main0001").await.unwrap();
        if automatic {
            assert!(
                !asked
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(method, _)| method == "release")
            );
            control.auto_close("main0001").await.unwrap();
        }
        let log = asked.lock().unwrap();
        assert!(
            !log.iter()
                .any(|(method, _)| matches!(method.as_str(), "deleteStored" | "deleteSession")),
            "{case}"
        );
        if close {
            let fate = control
                .fates()
                .of(&worker.session, worker.device.as_deref())
                .unwrap();
            assert_eq!(
                fate.state,
                crate::agentctl::journal::session_fates::FateState::Closed,
                "{case}"
            );
            assert_eq!(fate.session.device, worker.device);
        }
        if case == "reopened" {
            assert!(log.iter().any(|(method, _)| method == "release"));
        }
        if close {
            let state = control.host.state();
            assert_eq!(
                super::super::bots::worker_json(&worker, &state.tabs, None)["state"],
                "closed",
                "{case}"
            );
        }
        assert_eq!(
            log.iter().any(|(method, _)| method == "removeSafeWorktree"),
            tree && close,
            "{case}"
        );
    }
}

#[tokio::test]
async fn a_throwaway_waits_for_successful_delivery_after_a_mail_failure() {
    let (port, lines) = port_for(silent_family(json!({
        "webEdits":"clean", "worktree":null,
        "lastRun":{"id":1,"stopReason":"stop","reply":"Finished.\nResult: ok"}
    })));
    let attempted = std::sync::atomic::AtomicBool::new(false);
    let reply = main_of(|_, _| None);
    let asked = play_main(port.clone(), lines, move |method, args| {
        if method == "mail"
            && args["details"]["kind"] == "done"
            && !attempted.swap(true, Ordering::SeqCst)
        {
            return Err("delivery unavailable".to_owned());
        }
        reply(method, args)
    });
    let control = AgentControl::new(
        port,
        Caps::default(),
        &Files::default(),
        Tuning::default(),
        system_clock(),
    )
    .unwrap();
    control.mem().throwaway.insert("kid00001".into());
    control.mailbox.seed("kid00001", 1);
    control.auto_close("main0001").await.unwrap();
    assert!(!control.mailbox.dispatch_finished("kid00001", "main0001"));
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, args)| method == "deleteStored"
                || (method == "view" && args["event"]["how"] == "close"))
    );
    control.auto_close("main0001").await.unwrap();
    let sent = mails_to(&asked, "main0001");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
    assert!(control.mailbox.dispatch_finished("kid00001", "main0001"));
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "release")
    );
    control.host.port().close();
}
