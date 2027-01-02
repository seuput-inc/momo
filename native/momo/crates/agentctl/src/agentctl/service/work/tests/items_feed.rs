use std::collections::{HashMap, HashSet};

use super::*;
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::items::{ItemLink, ItemRecord};

fn own_rows(host: &AgentControl, root: &Scratch, label: &str) {
    host.bots().add(BotRecord {
        id: "b".into(),
        name: "Shared name".into(),
        folder: root.0.to_string_lossy().into(),
        chat_approval: Some("write".into()),
        skill_projects: vec!["/private-project".into()],
        ..Default::default()
    });
    host.items().new_board("b");
    let mut row = ItemRecord {
        id: "collision".into(),
        bot: "b".into(),
        number: 1,
        status: "working".into(),
        session: "/s/bot.jsonl".into(),
        title: label.into(),
        description: Some("only in detail".into()),
        links: vec![ItemLink {
            kind: "session".into(),
            target: "/s/work.jsonl".into(),
            ..Default::default()
        }],
        version: 1,
        ..Default::default()
    };
    row.event(
        "2026-11-28T12:00:00.000Z",
        "bot",
        "made",
        Some("history is private to detail"),
    );
    host.items().add(row).unwrap();
}

#[tokio::test]
async fn report_evidence_replays_once_and_expires_on_the_detail_even_without_new_events() {
    let root = Scratch::new();
    let (host, _) = rig(
        bot_world("demo"),
        Caps::default(),
        bots_main(Mails::default(), |_, _| None),
    );
    own_rows(&host, &root, "Checks");
    let caller = host.host.state().tabs[3].clone();
    let checks = serde_json::from_value::<Vec<crate::agentctl::service::types::ReportCheck>>(
        json!([{"command":"build","passed":true},{"command":"test","passed":false}]),
    )
    .unwrap();
    for _ in 0..2 {
        host.item_worker_report(&caller, "done", "Done", "r1", Some(&checks))
            .await
            .unwrap();
    }
    let request = json!({"protocol":2,"action":"itemDetail","bot":"b","id":"collision"});
    let detail = host.items_answer_from(&request).await.unwrap();
    assert_eq!(detail["item"]["evidence"].as_array().unwrap().len(), 2);
    assert_eq!(detail["item"]["evidence"][0]["status"], "passed");
    assert_eq!(detail["item"]["evidence"][1]["status"], "failed");
    assert_eq!(detail["item"]["status"], "working");
    host.items()
        .change("collision", |item| {
            item.done_means = Some("More".into());
            item.version += 1;
        })
        .unwrap();
    let detail = host.items_answer_from(&request).await.unwrap();
    assert_eq!(detail["item"]["evidence"][0]["status"], "stale");
}

fn peer_feed(host: &AgentControl, since: Option<&Value>) -> Value {
    let mut query = json!({"protocol":2,"action":"itemsFeed"});
    if let Some(base) = since {
        query["since"] = base.clone();
    }
    host.items_query_from(&query).unwrap()
}

#[tokio::test]
async fn setup_and_queued_branches_are_live_until_they_finish_on_both_boards() {
    let root = Scratch::new();
    let mut world = bot_world("demo");
    world["tabs"][3]["setupPending"] = json!(true);
    let (host, _) = rig_files(
        world.clone(),
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), |_, _| None),
    );
    own_rows(&host, &root, "New worker");
    host.items()
        .commit_work(
            "collision",
            serde_json::from_value(json!({
                "generation":1, "requestedBy":"/s/bot.jsonl", "effectKey":"open-1",
                "acceptedTab":"work1", "session":"/s/work.jsonl"
            }))
            .unwrap(),
        )
        .unwrap();
    host.bots().change("b", |bot| {
        bot.workers.push(crate::agentctl::journal::bots::BotWorker {
            session: "/s/work.jsonl".into(),
            branch: Some("momo/agent/setup".into()),
            ..Default::default()
        });
    });
    let home = json!({"protocol":2, "action":"botHome", "bot":"b", "device":null});
    let detail = json!({"protocol":2,"action":"itemDetail","bot":"b","id":"collision"});
    let mut feed = peer_feed(&host, None);
    for (step, (status, wait, startup, link)) in [
        ("ready", None, "starting", "working"),
        ("starting", Some("queued"), "queued", "waiting"),
        ("starting", Some("slow"), "starting", "working"),
    ]
    .into_iter()
    .enumerate()
    {
        if step > 0 {
            world["tabs"][3]["setupPending"] = json!(false);
            world["tabs"][3]["status"] = json!(status);
            world["tabs"][3]["startWait"] = json!(wait);
            crate::ports::apply_state(host.host.port(), step as u64, &world.to_string()).unwrap();
            feed = peer_feed(&host, Some(&feed["version"]));
        }
        let local = host.items_query(home.clone()).await.unwrap();
        for worker in [&local["workers"][0], &feed["bots"][0]["workers"][0]] {
            assert_eq!(worker["state"], "working");
            assert_eq!(worker["startup"], startup);
        }
        assert_eq!(feed["open"][0]["startup"], startup);
        assert_eq!(local["activeWorkers"], 0);
        assert!(feed["open"][0].get("activeWorkers").is_none());
        assert_eq!(feed["open"][0]["live"], true);
        assert!(feed["open"][0].get("workerDone").is_none());
        let item = &host.items_answer_from(&detail).await.unwrap()["item"];
        assert_eq!(item["startup"], startup);
        assert_eq!(item["links"][0]["state"], link);
    }
    world["tabs"][3]["status"] = json!("ready");
    world["tabs"][3]["startWait"] = Value::Null;
    crate::ports::apply_state(host.host.port(), 3, &world.to_string()).unwrap();
    let idle = peer_feed(&host, Some(&feed["version"]));
    assert_eq!(idle["bots"][0]["workers"][0]["state"], "idle");
    assert!(idle["open"][0].get("startup").is_none());
}

#[tokio::test]
async fn explicit_stages_survive_without_a_worker_and_keep_the_paired_status_compatible() {
    let root = Scratch::new();
    let (host, _, bot) = ada(&root, Mails::default(), |_, _| None).await;
    let tool = |args| host.run("bot1", "momo_item", args, None);
    let add = tool(json!({"action":"add","title":"First","status":"review"})).await;
    assert!(
        !add.is_error && add.text.contains("(review)"),
        "{}",
        add.text
    );
    let id = host.items().find(&bot, "#1").unwrap().unwrap().id.clone();
    let detail = json!({"protocol":2,"action":"itemDetail","bot":bot,"id":id});
    for stage in ["review", "merge"] {
        if stage == "merge" {
            let set = tool(json!({"action":"set","item":"#1","status":stage})).await;
            assert!(
                !set.is_error && set.text.contains("[merge]"),
                "{}",
                set.text
            );
        }
        let comment = tool(json!({"action":"comment","item":"#1","text":"note"})).await;
        assert!(!comment.is_error, "{}", comment.text);
        let list = tool(json!({"action":"list","status":stage})).await;
        assert!(
            list.text.contains(&format!("#1 [{stage}] First")),
            "{}",
            list.text
        );
        let saved = host.items().committed_get(&id).unwrap();
        assert!(saved.is_open() && saved.work.is_none() && saved.evidence.is_empty());
        assert_eq!(saved.bot_status(), stage);
        let feed = peer_feed(&host, None);
        let full = host.items_answer_from(&detail).await.unwrap();
        let legacy = host.bots_state();
        for row in [&feed["open"][0], &full["item"], &legacy["items"][0]] {
            assert_eq!(row["status"], "working");
            assert_eq!(row["stage"], stage);
            assert!(row.get("reviewPassed").is_none());
        }
    }
    let changed = host.items().get(&id).unwrap().events[2].clone();
    assert_eq!(changed.kind, "status");
    assert_eq!(changed.from.as_deref(), Some("review"));
    assert_eq!(changed.text.as_deref(), Some("merge"));
    for status in ["working", "waiting", "planned", "done"] {
        let set = tool(json!({"action":"set","item":"#1","status":status})).await;
        assert!(!set.is_error, "{}", set.text);
        let saved = host.items().committed_get(&id).unwrap();
        assert_eq!(saved.status, status);
        assert!(saved.stage.is_none());
        let reset = tool(json!({"action":"set","item":"#1","status":"review"})).await;
        assert!(!reset.is_error, "{}", reset.text);
    }
    let ask = tool(json!({"action":"set","item":"#1","ask":"Which?"})).await;
    assert!(!ask.is_error, "{}", ask.text);
    let saved = host.items().committed_get(&id).unwrap();
    assert_eq!(saved.bot_status(), "needs_you");
    assert!(saved.stage.is_none() && saved.question.is_some());
}

#[tokio::test]
async fn bot_stages_keep_the_worker_binding_and_checkout_without_starting_or_closing_tabs() {
    let root = Scratch::new();
    let (host, calls) = rig_files(
        bot_world(root.0.to_str().unwrap()),
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), |_, _| None),
    );
    own_rows(&host, &root, "Held");
    host.observe_bots();
    let work = serde_json::from_value(json!({
        "generation":2,"requestedBy":"/s/bot.jsonl","effectKey":"open-2",
        "acceptedTab":"work1","session":"/s/work.jsonl"
    }))
    .unwrap();
    host.items().commit_work("collision", work).unwrap();
    let original = host.items().committed_get("collision").unwrap();
    let catalog = [json!({"path":"/s/work.jsonl","cwd":"/checkout"})];
    for stage in ["review", "merge", "working"] {
        let result = host
            .run(
                "bot1",
                "momo_item",
                json!({"action":"set","item":"#1","status":stage}),
                None,
            )
            .await;
        assert!(!result.is_error, "{}", result.text);
        let row = host.items().committed_get("collision").unwrap();
        assert_eq!(row.work, original.work);
        assert_eq!(row.links, original.links);
        assert!(row.is_open() && row.closed.is_none());
        for users in [host.build_users().unwrap(), host.checkout_users().unwrap()] {
            assert!(host.working_folders(&users, &catalog).contains("/checkout"));
        }
    }
    host.host.port().fresh().await.unwrap();
    for (method, args) in calls.lock().unwrap().iter() {
        assert!(
            !matches!(
                method.as_str(),
                "spawn" | "removeSafeWorktree" | "deleteStored" | "deleteSession"
            ),
            "{method}"
        );
        assert!(method != "view" || args["event"]["how"] != "close");
        assert!(
            method != "command" || args["command"]["type"] == "agent_control_bot",
            "{args}"
        );
    }
}

#[tokio::test]
async fn only_the_latest_current_review_passes_on_summary_and_detail() {
    let root = Scratch::new();
    let (host, _) = rig(
        bot_world("demo"),
        Caps::default(),
        bots_main(Mails::default(), |_, _| None),
    );
    own_rows(&host, &root, "Review");
    let caller = host.host.state().tabs[3].clone();
    let detail = json!({"protocol":2,"action":"itemDetail","bot":"b","id":"collision"});
    for (report, decision, passed) in [
        ("r1", "APPROVE", true),
        ("r2", "CHANGES_REQUESTED", false),
        ("r3", "APPROVE", true),
        ("r4", "pending", false),
        ("r5", "APPROVE", true),
    ] {
        host.item_worker_report(&caller, "review", decision, report, None)
            .await
            .unwrap();
        let feed = peer_feed(&host, None);
        let detail = host.items_answer_from(&detail).await.unwrap();
        for item in [&feed["open"][0], &detail["item"]] {
            assert_eq!(
                item.get("reviewPassed").and_then(Value::as_bool),
                passed.then_some(true)
            );
        }
        assert!(feed["open"][0].get("evidence").is_none());
    }
    host.items()
        .change("collision", |item| {
            item.done_means = Some("New requirement".into());
            item.version += 1;
        })
        .unwrap();
    assert!(
        peer_feed(&host, None)["open"][0]
            .get("reviewPassed")
            .is_none()
    );
}

#[tokio::test]
async fn a_paired_worker_finishes_after_receipt_and_wakes_its_sleeping_bot_once() {
    use crate::agentctl::journal::send_outbox::OutboxSend;
    use crate::agentctl::service::JournalFile;

    let root = Scratch::new();
    let files = Files {
        send_outbox: Some(JournalFile::default()),
        ..bot_files(&root)
    };
    let mut world = bot_world(root.0.to_str().unwrap());
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    world["tabs"][1]["status"] = "asleep".into();
    world["tabs"][2]["sessionPath"] = "/s/work.jsonl".into();
    world["tabs"][2]["busy"] = true.into();
    world["tabs"][3]["device"] = "peer".into();
    world["tabs"][3]["autoClosable"] = true.into();
    world["tabs"][3]["lastRun"] = json!({"id":1,"stopReason":"stop","reply":"Checked on peer."});
    world["devices"] = json!([{"id":"peer","name":"Peer","state":"online"}]);
    let mails = Mails::default();
    let (host, asked) = rig_files(
        world.clone(),
        Caps {
            sent_marks: true,
            ..Default::default()
        },
        &files,
        bots_main(mails.clone(), |method, args| {
            (method == "sentMarks" && args["tabId"] == "work1")
                .then(|| json!({"instance":"peer-1","journaled":args["marks"]}))
        }),
    );
    own_rows(&host, &root, "Check on peer");
    let work = serde_json::from_value(json!({
        "generation":1, "effectKey":"open-1", "requestedBy":"/s/bot.jsonl",
        "acceptedTab":"work1", "session":"/s/work.jsonl", "device":"peer"
    }))
    .unwrap();
    host.items().commit_work("collision", work).unwrap();
    let local = host.host.state().tabs[2].clone();
    assert!(host.working_item_done_reminder(&local).is_none());
    host.item_worker_report(&local, "done", "Wrong computer.", "local", None)
        .await
        .unwrap();
    assert!(
        peer_feed(&host, None)["open"][0]
            .get("workerDone")
            .is_none()
    );
    host.send_outbox
        .as_ref()
        .unwrap()
        .try_keep(OutboxSend::new(
            "[momo dispatch d1:".into(),
            Some(1),
            "/s/work.jsonl".into(),
            Some("peer".into()),
            "/s/bot.jsonl".into(),
            "check".into(),
            "check".into(),
            host.now(),
        ))
        .unwrap();
    host.auto_close("bot1").await.unwrap();
    assert!(!host.mailbox.dispatch_finished("work1", "bot1"));
    assert!(mails_to(&asked, "bot1").is_empty());
    host.redeliver_sends().await.unwrap();
    host.auto_close("bot1").await.unwrap();
    assert!(host.mailbox.dispatch_finished("work1", "bot1"));
    assert_eq!(peer_feed(&host, None)["open"][0]["workerDone"], true);
    assert!(mails_to(&asked, "bot1").is_empty());
    world["tabs"][1]["status"] = "ready".into();
    crate::ports::apply_state(host.host.port(), 1, &world.to_string()).unwrap();
    host.redeliver_mail_now().await;
    host.auto_close("bot1").await.unwrap();
    host.redeliver_mail_now().await;
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, args)| method == "start" && args["tabId"] == "bot1")
    );
    let wake = &mails_to(&asked, "bot1")[0];
    assert_eq!(wake["delivery"]["triggerTurn"], true);
    assert_eq!(wake["details"]["kind"], "done");
    assert_eq!(wake["details"]["dispatch"], "d1");
    assert!(
        wake["content"]
            .as_str()
            .unwrap()
            .contains("Checked on peer.")
    );
    assert_eq!(
        delivered(&mails, wake["details"]["id"].as_str().unwrap()),
        1
    );
    assert!(host.host.outbox().unwrap().pending().is_empty());
    world["tabs"][2]["busy"] = false.into();
    world["tabs"][3]["busy"] = true.into();
    crate::ports::apply_state(host.host.port(), 2, &world.to_string()).unwrap();
    let updated = peer_feed(&host, None);
    assert_eq!(updated["open"][0]["live"], true);
    assert!(updated["open"][0].get("workerDone").is_none());
}

#[tokio::test]
async fn closed_bot_titles_survive_restart_only_for_owned_registered_ids() {
    use crate::agent::{
        BackendId, DirectApiProvider, ProviderCliKind, ResumeHandle,
        journal::{JournalHeader, JournalStore},
    };
    let root = Scratch::new();
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        ..bot_files(&root)
    };
    let make = |state| rig_files(state, Caps::default(), &files, main_of(|_, _| None)).0;
    let host = make(json!({}));
    let store = JournalStore::new(root.0.join("agent-journals"));
    let cli = BackendId::ProviderCli(ProviderCliKind::Codex);
    let api = BackendId::DirectApi(DirectApiProvider::OpenAi);
    let direct = "direct:a39c920c-1d09-4789-a681-e44c2d110880";
    let pending = "momo-pending-abc";
    let mut bot = BotRecord {
        id: "ada".into(),
        name: "Ada".into(),
        folder: root.0.display().to_string(),
        home: Some("home".into()),
        ..Default::default()
    };
    for (backend, id, title) in [
        (cli, "home", "Home has a fixed name"),
        (cli, "confirmed", "Saved title"),
        (api, direct, "First request"),
        (cli, pending, "Pending title"),
        (cli, "foreign", "Wrong folder"),
        (cli, "deleted", "Deleted chat"),
        (cli, "hidden", "[momo-restart-turn]"),
    ] {
        let journal = ResumeHandle::new(backend, id).journal_id().unwrap();
        let mut header = JournalHeader::new(journal, backend);
        header.cwd = Some(if id == "foreign" {
            root.0.join("another")
        } else {
            root.0.clone()
        });
        let key = if id == direct {
            "firstPromptTitle"
        } else {
            header.metadata.insert("catalogNativeId".into(), id.into());
            "sessionTitle"
        };
        header.metadata.insert(key.into(), title.into());
        store.create_new(&header).unwrap();
        bot.sessions.push(id.into());
    }
    host.bots().add(bot);
    host.host.port().close();
    drop(host);

    let host = make(json!({"deleted":{"byPath":[{"path":"deleted","at":2.0}],"byId":{}}}));
    let local = host
        .items_query(json!({"protocol":2,"device":null,"action":"itemsFeed"}))
        .await
        .unwrap();
    for snapshot in [local, peer_feed(&host, None), host.bots_state()] {
        assert_eq!(
            snapshot["bots"][0]["sessionTitles"],
            json!({"confirmed":"Saved title", (direct):"First request", (pending):"Pending title"})
        );
    }
    // A matching folder alone cannot settle a conflicting registration.
    host.bots().add(BotRecord {
        id: "other".into(),
        name: "Other".into(),
        folder: root.0.join("another").display().to_string(),
        sessions: vec!["confirmed".into()],
        ..Default::default()
    });
    for bot in host.bots_state()["bots"].as_array().unwrap() {
        assert!(bot["sessionTitles"].get("confirmed").is_none());
    }
    host.host.port().close();
}

#[tokio::test]
async fn switched_bot_only_publishes_an_open_or_saved_target() {
    use crate::agent::{BackendId, DirectApiProvider, journal::JournalStore};
    let root = Scratch::new();
    let cwd = root.0.to_str().unwrap();
    let [a, b] =
        ["old", "empty"].map(|id| root.0.join(format!("{id}.jsonl")).display().to_string());
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        ..bot_files(&root)
    };
    let make = || rig_files(json!({}), Caps::default(), &files, main_of(|_, _| None)).0;
    let host = make();
    let header = json!({"type":"session","id":"old","cwd":cwd});
    let message = json!({"type":"message","message":{"role":"user","content":"old"}});
    std::fs::write(&a, format!("{header}\n{message}\n")).unwrap();
    let journal = "a39c920c-1d09-4789-a681-e44c2d110880";
    let native = format!("direct:{journal}");
    let mut bot = BotRecord {
        id: "ada".into(),
        name: "Ada".into(),
        folder: cwd.into(),
        home: Some("independent".into()),
        sessions: vec!["independent".into(), a.clone(), "other".into()],
        ..Default::default()
    };
    bot.continue_session("other", &native);
    host.bots().add(bot);
    assert!(host.switched_home(cwd, &a, &b, None).is_some());
    // The registry can move before the desktop has published B, even with a running A.
    let late =
        json!({"tabs":[tab("holder",json!({"cwd":cwd,"sessionPath":a,"status":"running"}))]});
    crate::ports::apply_state(host.host.port(), 1, &late.to_string()).unwrap();
    host.observe_bots();
    assert_eq!(
        host.bot_named("ada").unwrap().sessions,
        ["independent", &b, &native]
    );
    assert_eq!(host.bot_named("ada").unwrap().superseded_sessions[&a], b);
    host.host.port().close();
    drop(host);
    let host = make();
    let closed = peer_feed(&host, None);
    let bot = &closed["bots"][0];
    assert_eq!(bot["home"], "independent");
    assert_eq!(bot["sessions"], json!(["independent", b, native]));
    assert!(bot.get("sessionAliases").is_none());
    // A remote tab with the same id is not a holder on this host.
    let state = |device: Value| {
        json!({"tabs":[tab("holder",json!({"cwd":cwd,"sessionPath":b,"device":device}))]})
            .to_string()
    };
    crate::ports::apply_state(host.host.port(), 1, &state(json!("elsewhere"))).unwrap();
    assert!(
        peer_feed(&host, None)["bots"][0]
            .get("sessionAliases")
            .is_none()
    );
    crate::ports::apply_state(host.host.port(), 2, &state(Value::Null)).unwrap();
    assert_eq!(
        peer_feed(&host, None)["bots"][0]["sessionAliases"],
        json!({(a.clone()):b})
    );
    crate::ports::apply_state(host.host.port(), 3, "{}").unwrap();
    let closed = peer_feed(&host, None);
    assert!(closed["bots"][0].get("sessionAliases").is_none());
    // Contents, including malformed or very large messages, never select the representative.
    std::fs::write(&b, vec![b'x'; 2 * 1024 * 1024]).unwrap();
    let store = JournalStore::new(root.0.join("agent-journals"));
    store
        .create_new(&crate::agent::journal::JournalHeader::new(
            journal,
            BackendId::DirectApi(DirectApiProvider::OpenAi),
        ))
        .unwrap();
    // No filesystem polling on delta requests. The next full refresh sees both files.
    assert_eq!(peer_feed(&host, Some(&closed["version"]))["kind"], "delta");
    host.bots_changed();
    let saved = peer_feed(&host, Some(&closed["version"]));
    assert_eq!(
        saved["bots"][0]["sessionAliases"],
        json!({(a):b,"other":native})
    );
    host.host.port().close();
}

#[tokio::test]
async fn switched_bot_publishes_one_saved_home_to_both_feeds_on_switch_and_return() {
    let root = Scratch::new();
    let cwd = root.0.to_str().unwrap();
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        ..bot_files(&root)
    };
    let (host, asked) = rig_files(json!({}), Caps::default(), &files, main_of(|_, _| None));
    let [a, b, new_chat] =
        ["a", "b", "new-chat"].map(|id| root.0.join(format!("{id}.jsonl")).display().to_string());
    for file in [&a, &b, &new_chat] {
        std::fs::write(file, "").unwrap();
    }
    host.bots().add(BotRecord {
        id: "ada".into(),
        name: "Ada".into(),
        folder: cwd.into(),
        home: Some(a.clone()),
        sessions: vec![a.clone(), new_chat.clone()],
        ..Default::default()
    });
    host.items_legacy_audience(true, true);
    let local = |since: Option<&Value>| {
        let mut request = json!({"protocol":2,"action":"itemsFeed","device":null});
        if let Some(version) = since {
            request["since"] = version.clone();
        }
        host.items_query(request)
    };
    let mut desktop = local(None).await.unwrap();
    let mut peer = peer_feed(&host, None);
    // Both readers already have a version. A recorded switch must wake
    // them before either asks again, even when the tab has not refreshed.
    for (old, current) in [(&a, &b), (&b, &a)] {
        host.bots_share();
        host.host.port().fresh().await.unwrap();
        let offset = asked.lock().unwrap().len();
        assert!(host.switched_home(cwd, old, current, None).is_some());
        host.host.port().fresh().await.unwrap();
        {
            let calls = asked.lock().unwrap();
            let sent = &calls[offset..];
            assert!(sent.iter().any(|(m, v)| m == "itemsV2Changed"
                && v["botHomes"] == true
                && v["localOnly"] != true));
            for method in ["botsChanged", "botsShared"] {
                assert!(sent.iter().any(|(m, _)| m == method), "{method} missing");
            }
        }
        desktop = local(Some(&desktop["version"])).await.unwrap();
        peer = peer_feed(&host, Some(&peer["version"]));
        for feed in [&desktop, &peer] {
            assert_eq!(feed["kind"], "seed");
            let bot = &feed["bots"][0];
            assert_eq!(bot["home"], *current);
            assert_eq!(bot["sessions"], json!([current, new_chat]));
            assert_eq!(bot["sessionAliases"], json!({(old.clone()):current}));
        }
    }
    host.host.port().close();
}

#[tokio::test]
async fn switched_bot_feeds_link_restored_tabs_only_to_live_chats() {
    let root = Scratch::new();
    let cwd = root.0.to_str().unwrap();
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        ..bot_files(&root)
    };
    let [a, b, c, other, new_chat] = ["a", "b", "c", "other", "new-chat"].map(|id| {
        root.0
            .join(format!("{id}.jsonl"))
            .to_string_lossy()
            .into_owned()
    });
    for file in [&a, &b, &c] {
        std::fs::write(file, "").unwrap();
    }
    let make = || {
        let mut state = bot_world(cwd);
        state["tabs"][1]["sessionPath"] = json!(a);
        rig_files(state, Caps::default(), &files, main_of(|_, _| None)).0
    };
    let host = make();
    host.bots().add(BotRecord {
        id: "b".into(),
        name: "Ada".into(),
        folder: cwd.into(),
        home: Some(a.clone()),
        sessions: vec![a.clone(), other.clone(), new_chat.clone()],
        ..Default::default()
    });
    let before = peer_feed(&host, None);
    assert!(before["bots"][0].get("sessionAliases").is_none());
    for (old, current) in [(&a, &b), (&b, &c)] {
        assert!(host.switched_home(cwd, old, current, None).is_some());
    }
    let switched = peer_feed(&host, Some(&before["version"]));
    assert_eq!(switched["kind"], "seed");
    let mut paired = super::super::bots_share::Copies::default();
    assert!(paired.feed("host", "Host", true, &before));
    assert!(paired.feed("host", "Host", true, &switched));
    host.host.port().close();
    drop(host);

    // The restored tab still names the first file when the feed gets ahead of it.
    let host = make();
    host.observe_bots();
    assert_eq!(host.host.state().tabs[1].session_path.as_ref(), Some(&a));
    let local = host
        .items_query(json!({"protocol":2,"device":null,"action":"itemsFeed"}))
        .await
        .unwrap();
    for snapshot in [paired.json().remove(0), local, peer_feed(&host, None)] {
        let bot = &snapshot["bots"][0];
        assert_eq!(bot["sessions"], json!([c, other, new_chat]));
        assert_eq!(bot["sessionAliases"], json!({(a.clone()):c, (b.clone()):c}));
        assert!(bot.get("supersededSessions").is_none());
        // A reader without the optional feed field still reads the whole list.
        let records: Vec<BotRecord> = serde_json::from_value(snapshot["bots"].clone()).unwrap();
        assert_eq!(records[0].home.as_ref(), Some(&c));
        assert!(records[0].superseded_sessions.is_empty());
    }
    assert!(host.switched_home(cwd, &c, &a, None).is_some());
    assert_eq!(
        peer_feed(&host, None)["bots"][0]["sessionAliases"],
        json!({(b.clone()):a, (c.clone()):a})
    );
    assert!(host.switched_home(cwd, &other, &b, None).is_some());
    let returned = peer_feed(&host, None);
    assert_eq!(returned["bots"][0]["sessions"], json!([a, b, new_chat]));
    assert_eq!(
        returned["bots"][0]["sessionAliases"],
        json!({(other):b, (c):a})
    );
    host.host.port().close();
}

#[tokio::test]
async fn seeds_prune_local_chat_aliases_and_keep_the_complete_worker_history_private() {
    use crate::agentctl::journal::bots::{BotWorker, ChatPin, WORKERS_KEPT};
    let root = Scratch::new();
    let path = |name: &str| root.0.join(name).to_string_lossy().into_owned();
    let state = json!({"deleted":{
        "byPath":[
            {"path":path("chat_removed.jsonl"),"at":2.0},
            {"path":path("chat_live.jsonl"),"at":3.0,"device":"peer"}
        ],
        "byId":{"other":1.0,"live":3.0}
    }});
    let (host, _) = rig(state, Caps::default(), main_of(|_, _| None));
    let home = path("chat_removed.jsonl");
    let live = path("chat_live.jsonl");
    let pins = [
        ("removed", home.clone()),
        ("other", path("chat_other.jsonl")),
        ("live", live.clone()),
    ];
    host.bots().add(BotRecord {
        id: "b".into(),
        folder: path(""),
        home: Some(home.clone()),
        sessions: vec![home.clone(), path("sub/../chat_other.jsonl"), live.clone()],
        superseded_sessions: [
            (path("old.jsonl"), home.clone()),
            (path("chat_other.jsonl"), live.clone()),
            (path("unregistered.jsonl"), path("gone.jsonl")),
            (live.clone(), live.clone()),
        ]
        .into(),
        chat_pins: pins
            .into_iter()
            .map(|(id, path)| ChatPin {
                id: id.into(),
                path,
            })
            .collect(),
        workers: (0..WORKERS_KEPT + 2)
            .map(|i| BotWorker {
                session: format!("w-{i}"),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    });
    let seed = host
        .items_query(json!({"protocol":2,"device":null,"action":"itemsFeed"}))
        .await
        .unwrap();
    for snapshot in [seed, peer_feed(&host, None), host.bots_state()] {
        let bot = &snapshot["bots"][0];
        assert_eq!(bot["home"], live);
        assert_eq!(bot["sessions"], json!([live]));
        assert!(bot.get("sessionAliases").is_none());
        assert!(bot.get("chatPins").is_none());
        assert_eq!(bot["workers"].as_array().unwrap().len(), WORKERS_KEPT);
        assert_eq!(bot["workers"][0]["session"], "w-2");
    }
    let bots = host.bots();
    let stored = bots.find("b").unwrap();
    assert_eq!(stored.workers.len(), WORKERS_KEPT + 2);
    assert_eq!(stored.chat_pins.len(), 3);
    assert_eq!(stored.home.as_ref(), Some(&home));
}

/// Run with `cargo test -p momo-agentctl ipc_latency -- --ignored --nocapture` on an idle host.
/// Includes encoding the protocol 2 reply, excludes the network and the renderer.
#[tokio::test]
#[ignore = "opt-in latency measurement"]
async fn ipc_latency_items_feed() {
    use crate::agentctl::journal::bots::{BotWorker, ChatPin};
    use std::time::Instant;

    let root = Scratch::new();
    let (host, _) = rig(json!({"deleted":{}}), Caps::default(), main_of(|_, _| None));
    for b in 0..16 {
        let id = format!("bot-{b}");
        let dir = root.0.join(&id);
        std::fs::create_dir(&dir).unwrap();
        let sessions: Vec<_> = (0..64)
            .map(|s| {
                dir.join(format!("chat_{s}.jsonl"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let chat_pins = sessions
            .iter()
            .enumerate()
            .map(|(s, path)| ChatPin {
                path: path.clone(),
                id: s.to_string(),
            })
            .collect();
        let workers = (0..256)
            .map(|w| BotWorker {
                session: format!("worker-{b}-{w}"),
                ..Default::default()
            })
            .collect();
        host.bots().add(BotRecord {
            id: id.clone(),
            name: id.clone(),
            folder: dir.to_string_lossy().into_owned(),
            home: Some(sessions[0].clone()),
            chat_pins,
            sessions,
            workers,
            ..Default::default()
        });
        host.items().new_board(&id);
        for i in 0..16 {
            host.items()
                .add(ItemRecord {
                    id: format!("item-{b}-{i}"),
                    bot: id.clone(),
                    status: "working".into(),
                    links: vec![ItemLink {
                        kind: "session".into(),
                        target: format!("worker-{b}-{}", 255 - i),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .unwrap();
        }
    }
    let seed = json!({"protocol":2,"device":null,"action":"itemsFeed"});
    let first = host.items_query(seed.clone()).await.unwrap();
    assert_eq!(first["open"].as_array().unwrap().len(), 256);
    let mut delta = seed.clone();
    delta["since"] = first["version"].clone();
    // Keep the same base across samples to time an actual item update every time.
    host.items()
        .change("item-0-0", |item| {
            item.version += 1;
            item.title = "Updated".into();
        })
        .unwrap()
        .unwrap();
    for (kind, query) in [("seed", seed), ("delta", delta)] {
        let mut samples = Vec::new();
        for _ in 0..100 {
            let start = Instant::now();
            let reply = host.items_query(query.clone()).await.unwrap();
            std::hint::black_box(serde_json::to_vec(&reply).unwrap());
            samples.push(start.elapsed());
            assert_eq!(reply["kind"], kind);
            if kind == "delta" {
                assert_eq!(reply["set"].as_array().unwrap().len(), 1);
                assert_eq!(reply["set"][0]["title"], "Updated");
            }
        }
        samples.sort_unstable();
        eprintln!(
            "bots:itemsV2 {kind} p95={:?} p99={:?}",
            samples[94], samples[98]
        );
        assert!(samples[94] <= std::time::Duration::from_millis(50));
        assert!(samples[98] <= std::time::Duration::from_millis(100));
    }
}

#[tokio::test]
async fn a_model_handoff_and_relaunch_keep_the_bot_worker_item_and_queued_dispatch() {
    use crate::agent::{BackendId, ProviderCliKind, ResumeHandle};
    use crate::agentctl::journal::bots::BotWorker;
    use crate::agentctl::journal::send_outbox::OutboxSend;
    use crate::agentctl::service::JournalFile;

    let root = Scratch::new();
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        send_outbox: Some(JournalFile {
            file: Some(root.0.join("send-outbox.json")),
        }),
        ..bot_files(&root)
    };
    let cwd = root.0.to_str().unwrap();
    let make = |state| rig_files(state, Caps::default(), &files, main_of(|_, _| None)).0;
    let host = make(bot_world(cwd));
    own_rows(&host, &root, "Keep working");
    host.bots().change("b", |bot| {
        bot.home = Some("/s/bot.jsonl".into());
        bot.sessions.push("other".into());
        bot.workers.push(BotWorker {
            session: "/s/work.jsonl".into(),
            opened_by_session: bot.home.clone(),
            branch: Some("momo/agent/feature".into()),
            ..Default::default()
        });
        bot.workers.push(BotWorker {
            session: "other-worker".into(),
            opened_by_session: Some("other".into()),
            ..Default::default()
        });
    });
    let work = serde_json::from_value(json!({
        "generation": 4, "effectKey":"unique", "requestedBy":"/s/bot.jsonl",
        "acceptedTab":"work1", "session":"/s/work.jsonl"
    }))
    .unwrap();
    host.items().commit_work("collision", work).unwrap();
    host.send_outbox
        .as_ref()
        .unwrap()
        .try_keep(OutboxSend::new(
            "d2".into(),
            Some(2),
            "/s/work.jsonl".into(),
            None,
            "/s/bot.jsonl".into(),
            "continue".into(),
            "continue".into(),
            host.now(),
        ))
        .unwrap();
    let next = ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::Codex), "new-bot");
    assert!(
        host.switched_home(cwd, "/s/bot.jsonl", "new-bot", Some(next))
            .is_some()
    );
    host.promote_local_session("/s/work.jsonl", "new-worker");
    let other = ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::Codex), "new-other");
    assert!(
        host.switched_home(cwd, "other", "new-other", Some(other))
            .is_some()
    );
    host.host.port().close();
    drop(host);

    let mut restored = bot_world(cwd);
    restored["tabs"][1]["sessionPath"] = json!("new-bot");
    restored["tabs"][3]["sessionPath"] = json!("new-worker");
    restored["tabs"][3]["tabId"] = json!("restored");
    restored["tabs"][3]["formerIds"] = json!(["work1"]);
    let host = make(restored);
    let bot = host.bots().find("b").unwrap().clone();
    assert_eq!(bot.home.as_deref(), Some("new-bot"));
    assert_eq!(
        bot.workers[1].opened_by_session.as_deref(),
        Some("new-other")
    );
    assert_eq!(bot.workers[0].opened_by_session.as_deref(), Some("new-bot"));
    assert_eq!(bot.workers[0].session, "new-worker");
    assert_eq!(bot.workers[0].branch.as_deref(), Some("momo/agent/feature"));
    let item = host.items().get("collision").unwrap().clone();
    assert_eq!(item.session, "new-bot");
    assert_eq!(item.work.unwrap().requested_by, "new-bot");
    assert_eq!(item.links[0].target, "new-worker");
    assert!(host.native_worker(&host.host.state().tabs[3]));
    let queued = host
        .send_outbox
        .as_ref()
        .unwrap()
        .owed_to("new-worker", None);
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].dispatch, Some(2));
    assert_eq!(queued[0].from, "new-bot");
    host.host.port().close();
}

#[tokio::test]
async fn live_rows_read_the_linked_cli_worker_on_the_serving_host() {
    let root = Scratch::new();
    let mut world = bot_world("demo");
    let worker = &mut world["tabs"][3];
    worker["status"] = json!("running");
    worker["busy"] = json!(true);
    worker["backend"] = json!({"kind":"provider_cli", "provider":"claude_code"});
    let (host, _) = rig(
        world.clone(),
        Caps::default(),
        main_of(|method, args| {
            if method != "command" {
                return None;
            }
            assert_eq!(args["tabId"], "work1");
            let data = match args["command"]["type"].as_str()? {
                "get_state" => json!({"model":null,"fastModeEnabled":true}),
                "get_transcript_page" => json!({"messages":[
                    {"role":"user","content":"Test the changes"},
                    {"role":"assistant","model":"claude-opus-5-5","content":[
                        {"type":"toolCall","id":"run","name":"Bash","arguments":{"command":"cargo test\nwait"}},
                        {"type":"toolCall","id":"file","name":"Read","arguments":{"file_path":"src/main.rs"}}
                    ]},
                    {"role":"toolResult","toolCallId":"file"}
                ]}),
                _ => return None,
            };
            Some(json!({"success":true,"data":data}))
        }),
    );
    own_rows(&host, &root, "worker from another chat");
    let query = json!({"protocol":2,"action":"itemsLive","bot":"b"});
    let mut local = query.clone();
    local["device"] = Value::Null;
    let expected = json!({"protocol":2,"live":[{
        "item":"collision","tool":"Bash","detail":"cargo test","model":"claude_code/claude-opus-5-5","speed":"fast"
    }]});
    assert_eq!(host.items_query(local).await.unwrap(), expected);
    assert_eq!(host.items_answer_from(&query).await.unwrap(), expected);

    world["tabs"][3]["busy"] = json!(false);
    crate::ports::apply_state(host.host.port(), 1, &world.to_string()).unwrap();
    assert_eq!(
        host.items_answer_from(&query).await.unwrap()["live"],
        json!([])
    );
}

#[test]
fn live_activity_stays_in_the_current_turn_and_keeps_its_last_call() {
    let page = |messages| {
        super::super::super::text::transcript_page(&json!({"messages": messages})).unwrap()
    };
    let call = json!({"role":"assistant","content":[{
        "type":"toolCall","id":"file","name":"Edit","arguments":{"file_path":r"C:\src\main.rs"}
    }]});
    let result = json!({"role":"toolResult","toolCallId":"file"});
    let activity = |messages| super::super::super::text::live_activity(&page(messages).messages);
    assert_eq!(
        activity(json!([call, result])),
        Some(("Edit".into(), Some("main.rs".into())))
    );
    assert_eq!(
        activity(json!([call, result, {"role":"user","content":"Next turn"}])),
        None
    );
}

#[tokio::test]
async fn item_scope_rejects_relinking_a_session_through_a_tab_alias() {
    let root = Scratch::new();
    let (host, _, _) = ada(&root, Mails::default(), |_, _| None).await;
    let tool = |args| host.run("bot1", "momo_item", args, None);
    for title in ["First", "Second"] {
        let added = tool(json!({"action":"add","title":title})).await;
        assert!(!added.is_error, "{}", added.text);
    }
    let link = |item, session| tool(json!({"action":"link","item":item,"session":session}));
    for session in ["work1", "/s/work.jsonl"] {
        let first = link("#1", session).await;
        assert!(!first.is_error, "{}", first.text);
    }
    let other = link("#2", "work1").await;
    assert!(
        other.is_error && other.text.contains("new session"),
        "{}",
        other.text
    );
}

#[tokio::test]
async fn item_scope_meters_start_when_linked_and_ignore_cache_reads_on_local_and_peer() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let root = Scratch::new();
    let folder = root.0.to_str().unwrap();
    let mut world = bot_world(folder);
    world["tabs"][3]["status"] = json!("running");
    world["tabs"][3]["busy"] = json!(true);
    world["tabs"][3]["busySince"] = json!(1_700_000_000_000.0);
    let usage = std::sync::Arc::new(AtomicU64::new(1000));
    let sample = usage.clone();
    let (host, _) = rig_files(
        world,
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), move |method, args| {
            if method != "command" || args["command"]["type"] != "get_session_stats" {
                return None;
            }
            let total = sample.load(Ordering::SeqCst);
            Some(
                json!({"success":true,"data":{"history":{"totalTokens":total,"cacheRead":total/2}}}),
            )
        }),
    );
    own_rows(&host, &root, "Scoped reading");
    host.items()
        .change("collision", |item| item.links.clear())
        .unwrap();
    host.observe_bots();
    host.bots().change("b", |bot| {
        bot.workers.push(crate::agentctl::journal::bots::BotWorker {
            session: "/s/work.jsonl".into(),
            ..Default::default()
        });
    });
    let start = host.now();
    let link = host
        .run(
            "bot1",
            "momo_item",
            json!({"action":"link","item":"#1","session":"work1"}),
            None,
        )
        .await;
    assert!(!link.is_error, "{}", link.text);
    usage.store(1300, Ordering::SeqCst);
    let q = json!({"protocol":2,"action":"botHome","bot":"b"});
    let mut local = q.clone();
    local["device"] = Value::Null;
    for home in [
        host.items_answer_from(&q).await.unwrap(),
        host.items_query(local).await.unwrap(),
    ] {
        for line in [&home["live"][0], &home["workers"][0]["live"]] {
            assert_eq!(line["usageTotal"], 150, "{line}");
            assert!(line["elapsed"].as_u64().unwrap() <= (host.now() - start).ceil() as u64);
        }
    }
    let caller = host.host.state().tabs[3].clone();
    host.item_worker_report(&caller, "done", "Done", "report1", None)
        .await
        .unwrap();
    assert_eq!(peer_feed(&host, None)["open"][0]["usageTotal"], 150);
    let detail = host
        .items_query_from(&json!({"protocol":2,"action":"itemDetail","bot":"b","id":"collision"}))
        .unwrap();
    assert_eq!(detail["item"]["links"], json!([]));
    assert_eq!(detail["item"]["usageTotal"], 150);
}

#[tokio::test]
async fn item_scope_legacy_shared_session_only_runs_on_its_assignment() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let root = Scratch::new();
    let usage = std::sync::Arc::new(AtomicU64::new(2000));
    let sample = usage.clone();
    let mut world = bot_world("demo");
    world["tabs"][3]["busy"] = json!(true);
    world["tabs"][3]["status"] = json!("running");
    let (host, _) = rig_files(
        world,
        Caps::default(),
        &bot_files(&root),
        main_of(move |method, args| {
            (method == "command" && args["command"]["type"] == "get_session_stats")
                .then(|| json!({"success":true,"data":{"tokens":{"total":sample.load(Ordering::SeqCst)}}}))
        }),
    );
    own_rows(&host, &root, "Active");
    host.items()
        .commit_work(
            "collision",
            serde_json::from_value(json!({
                "generation":1,"requestedBy":"/s/bot.jsonl","effectKey":"open-1",
                "acceptedTab":"work1","session":"/s/work.jsonl"
            }))
            .unwrap(),
        )
        .unwrap();
    host.items()
        .add(ItemRecord {
            id: "legacy".into(),
            bot: "b".into(),
            number: 2,
            status: "working".into(),
            title: "Other".into(),
            links: vec![ItemLink {
                kind: "session".into(),
                target: "/s/work.jsonl".into(),
                total_tokens: Some(1800),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    let home = host
        .items_answer_from(&json!({"protocol":2,"action":"botHome","bot":"b"}))
        .await
        .unwrap();
    assert_eq!(home["live"].as_array().unwrap().len(), 1);
    assert_eq!(home["live"][0]["item"], "collision");
    assert!(home["live"][0].get("usageTotal").is_none());
    let feed = peer_feed(&host, None);
    let old = feed["open"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "legacy")
        .unwrap();
    assert_eq!(old["sessionLinks"], json!([]));
    assert!(old.get("live").is_none() && old.get("usageTotal").is_none());
    usage.store(2080, Ordering::SeqCst);
    let next = host
        .items_answer_from(&json!({"protocol":2,"action":"itemsLive","bot":"b"}))
        .await
        .unwrap();
    assert_eq!(next["live"][0]["usageTotal"], 80);
    let caller = host.host.state().tabs[3].clone();
    host.item_worker_report(&caller, "done", "Done", "report1", None)
        .await
        .unwrap();
    let store = host.items();
    let old = store.get("legacy").unwrap();
    assert!(old.events.is_empty());
    assert_eq!(old.links[0].total_tokens, Some(1800));
    assert_eq!(
        store.get("collision").unwrap().links[0].total_tokens,
        Some(80)
    );
    assert!(
        store
            .get("collision")
            .unwrap()
            .work
            .as_ref()
            .unwrap()
            .authorized()
    );
}

#[tokio::test]
async fn item_scope_detail_prefers_the_holder_and_preserves_history_and_files() {
    let root = Scratch::new();
    let (host, _) = rig_files(
        bot_world("demo"),
        Caps::default(),
        &bot_files(&root),
        main_of(|_, _| None),
    );
    own_rows(&host, &root, "Holder");
    host.items()
        .commit_work(
            "collision",
            serde_json::from_value(json!({
                "generation":2,"requestedBy":"/s/bot.jsonl","effectKey":"open-2",
                "acceptedTab":"work1","session":"/s/work.jsonl"
            }))
            .unwrap(),
        )
        .unwrap();
    host.items()
        .change("collision", |item| {
            for (kind, target) in [("file", "/file"), ("session", "/s/sender.jsonl")] {
                item.links.push(ItemLink {
                    kind: kind.into(),
                    target: target.into(),
                    ..Default::default()
                });
            }
        })
        .unwrap();
    let q = json!({"protocol":2,"action":"itemDetail","bot":"b","id":"collision"});
    let mut local = q.clone();
    local["device"] = Value::Null;
    for detail in [
        host.items_answer_from(&q).await.unwrap(),
        host.items_query(local).await.unwrap(),
    ] {
        let links = detail["item"]["links"].as_array().unwrap();
        assert_eq!(links.len(), 2, "{links:?}");
        assert_eq!(links[0]["ref"], "/s/work.jsonl");
        assert_eq!(links[1]["ref"], "/file");
    }
    assert_eq!(host.items().get("collision").unwrap().links.len(), 3);
}

#[tokio::test]
async fn active_review_stays_beside_the_holder_on_both_feeds_until_it_finishes() {
    let root = Scratch::new();
    let mut world = bot_world("demo");
    world["tabs"][2]["busy"] = json!(true);
    world["tabs"][0]["busy"] = json!(true);
    let (host, _) = rig_files(
        world.clone(),
        Caps::default(),
        &bot_files(&root),
        main_of(|_, _| None),
    );
    own_rows(&host, &root, "Review");
    host.items()
        .commit_work(
            "collision",
            serde_json::from_value(json!({
                "generation":2,"requestedBy":"/s/bot.jsonl","effectKey":"open-2",
                "acceptedTab":"work1","session":"/s/work.jsonl",
                "revokedWorkers":[{"session":"/s/boss.jsonl","tab":"main0001"}]
            }))
            .unwrap(),
        )
        .unwrap();
    host.items()
        .change("collision", |item| {
            for target in [
                "/s/old-review.jsonl",
                "/s/boss.jsonl",
                "/s/sender.jsonl",
                "send1",
            ] {
                item.links.push(ItemLink {
                    kind: "session".into(),
                    target: target.into(),
                    ..Default::default()
                });
            }
        })
        .unwrap();
    let q = json!({"protocol":2,"action":"itemDetail","bot":"b","id":"collision"});
    let mut local = q.clone();
    local["device"] = Value::Null;
    let mut version = None;
    for (i, status) in ["working", "waiting", "done"].into_iter().enumerate() {
        if i > 0 {
            world["tabs"][2]["busy"] = json!(false);
            world["tabs"][2]["status"] = json!(if i == 1 { "starting" } else { "ready" });
            world["tabs"][2]["startWait"] = if i == 1 { json!("queued") } else { Value::Null };
            crate::ports::apply_state(host.host.port(), i as u64, &world.to_string()).unwrap();
        }
        let mut refs = vec!["/s/work.jsonl"];
        if status != "done" {
            refs.push("/s/sender.jsonl");
        }
        let feed = peer_feed(&host, version.as_ref());
        version = Some(feed["version"].clone());
        // Changing a tab's runtime state refreshes the seed without a journal write.
        assert_eq!(feed["open"][0]["sessionLinks"], json!(refs));
        for item in [
            &host.items_answer_from(&q).await.unwrap()["item"],
            &host.items_query(local.clone()).await.unwrap()["item"],
            &host.bots_state()["items"][0],
        ] {
            assert_eq!(item["holderSession"], refs[0]);
            let links = item["links"].as_array().unwrap();
            assert_eq!(
                links
                    .iter()
                    .map(|l| l["ref"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                refs
            );
            assert_eq!(links[0]["state"], "done");
            if status != "done" {
                assert_eq!(links[1]["state"], status);
            }
        }
    }
    assert_eq!(host.items().get("collision").unwrap().links.len(), 5);
}

#[tokio::test]
async fn item_scope_header_requires_a_current_binding_even_with_review_history() {
    let root = Scratch::new();
    let (host, _) = rig_files(
        bot_world("demo"),
        Caps::default(),
        &bot_files(&root),
        main_of(|_, _| None),
    );
    own_rows(&host, &root, "History");
    host.items()
        .change("collision", |item| {
            let event = item.event("2026-11-28T12:00:00Z", "bot", "worker", Some("Past review"));
            event.link = Some("/s/work.jsonl".into());
            event.state = Some("done".into());
        })
        .unwrap();
    let detail = || {
        host.items_query_from(
            &json!({"protocol":2,"action":"itemDetail","bot":"b","id":"collision"}),
        )
        .unwrap()
    };
    let unassigned = detail();
    assert_eq!(unassigned["item"]["links"], json!([]));
    assert_eq!(unassigned["item"]["workerDone"], true);
    let legacy = host.bots_state();
    assert_eq!(legacy["items"][0]["links"], json!([]));
    assert_eq!(legacy["items"][0]["workerDone"], true);
    assert_eq!(unassigned["events"][1]["link"], "/s/work.jsonl");
    let mut work: crate::agentctl::journal::items::ItemWork = serde_json::from_value(json!({
        "generation":2,"requestedBy":"/s/bot.jsonl","effectKey":"open-2",
        "acceptedTab":"send1","session":"/s/sender.jsonl"
    }))
    .unwrap();
    host.items().commit_work("collision", work.clone()).unwrap();
    let assigned = detail();
    assert_eq!(assigned["item"]["holderSession"], "/s/sender.jsonl");
    let legacy = host.bots_state();
    assert_eq!(legacy["items"][0]["holderSession"], "/s/sender.jsonl");
    assert_eq!(legacy["items"][0]["links"], assigned["item"]["links"]);
    assert_eq!(
        assigned["item"]["links"],
        json!([{"kind":"session","ref":"/s/sender.jsonl","state":"done"}])
    );
    assert_eq!(
        peer_feed(&host, None)["open"][0]["sessionLinks"],
        json!(["/s/sender.jsonl"])
    );
    for released in [false, true] {
        work.revoked = true;
        work.released = released;
        host.items().commit_work("collision", work.clone()).unwrap();
        let inactive = detail();
        assert_eq!(inactive["item"]["links"], json!([]));
        assert_eq!(inactive["item"].get("holderSession"), Some(&Value::Null));
        assert_eq!(peer_feed(&host, None)["open"][0]["sessionLinks"], json!([]));
    }
    let row = host.items().committed_get("collision").unwrap();
    assert_eq!(row.links[0].target, "/s/work.jsonl");
    assert_eq!(
        row.work.unwrap().session.as_deref(),
        Some("/s/sender.jsonl")
    );
}

#[tokio::test]
async fn usage_counts_each_linked_session_once_and_survives_worker_exit_and_archive() {
    let root = Scratch::new();
    let mut world = bot_world("demo");
    for i in [2, 3] {
        world["tabs"][i]["busy"] = json!(true);
        world["tabs"][i]["status"] = json!("running");
    }
    let (host, _) = rig(
        world.clone(),
        Caps::default(),
        bots_main(Mails::default(), |method, args| {
            if method != "command" {
                return None;
            }
            let data = match args["command"]["type"].as_str()? {
                "get_state" => json!({"isStreaming":true, "tokensPerSecond":12.5}),
                "get_session_stats" if args["tabId"] == "work1" => {
                    json!({"history":{"totalTokens":142300}, "tokens":{"total":200}})
                }
                "get_session_stats" => json!({"tokens":{"total":350}}),
                _ => return None,
            };
            Some(json!({"success":true,"data":data}))
        }),
    );
    own_rows(&host, &root, "Report tokens");
    host.items()
        .change("collision", |item| {
            for target in ["work1", "/s/sender.jsonl"] {
                item.links.push(ItemLink {
                    kind: "session".into(),
                    target: target.into(),
                    ..Default::default()
                });
            }
        })
        .unwrap();
    let caller = host.host.state().tabs[3].clone();
    host.item_worker_report(&caller, "blocked", "Question", "report1", None)
        .await
        .unwrap();
    for action in ["botHome", "itemsLive"] {
        let reply = host
            .items_answer_from(&json!({"protocol":2,"action":action,"bot":"b"}))
            .await
            .unwrap();
        let line = &reply["live"][0];
        assert_eq!(line["usageTotal"], 142650);
        assert_eq!(line["tokensPerSecond"], 25.0);
        assert!(line.get("estimatedRate").is_none());
    }
    world["tabs"].as_array_mut().unwrap().pop();
    crate::ports::apply_state(host.host.port(), 1, &world.to_string()).unwrap();
    host.items_change_from(&json!({"action":"item","id":"collision","status":"done"}))
        .await
        .unwrap();
    let page = host
        .items_query_from(&json!({"protocol":2,"action":"itemsPage","id":"b"}))
        .unwrap();
    assert_eq!(page["closed"][0]["usageTotal"], 142650);
    assert!(page["closed"][0].get("tokensPerSecond").is_none());
    let stored = serde_json::to_value(host.items().get("collision").unwrap()).unwrap();
    let restored: ItemRecord = serde_json::from_value(stored).unwrap();
    assert_eq!(
        restored
            .links
            .iter()
            .filter_map(|link| link.total_tokens)
            .sum::<u64>(),
        142650
    );
}

#[tokio::test]
async fn read_receipts_and_item_edits_share_a_monotonic_wire_counter() {
    let root = Scratch::new();
    let (host, _) = rig(bot_world("demo"), Caps::default(), main_of(|_, _| None));
    own_rows(&host, &root, "subject");
    host.rooms()
        .add(crate::agentctl::journal::rooms::RoomRecord {
            id: "group".into(),
            last_seq: 200,
            owner_seen: Some(0),
            ..Default::default()
        });
    let seed = peer_feed(&host, None);
    let after = |feed: &Value| {
        host.items_query_from(&json!({
            "protocol":2,"action":"itemsFeed","since":feed["version"],"roomSeenDelta":true
        }))
        .unwrap()
    };
    let read = |seq| {
        host.rooms().change("group", |room| room.read_to(seq));
        host.room_seen_changed("group");
    };
    read(1);
    let first = after(&seed);
    host.items_change_from(
        &json!({"action":"item","id":"collision","comment":"late comment","requestId":"r1"}),
    )
    .await
    .unwrap();
    let edited = after(&first);
    assert!(edited.get("roomSeen").is_none());
    read(2);
    for base in [&seed, &first, &edited] {
        let delta = after(base);
        assert_eq!(delta["kind"], "delta");
        assert_eq!(delta["roomSeen"], json!([{"id":"group","seq":2}]));
        if base == &edited {
            assert_eq!(delta["set"], json!([]));
        } else {
            assert_eq!(delta["set"][0]["id"], "collision");
        }
    }
    for seq in 3..=200 {
        read(seq);
    }
    assert_eq!(after(&seed)["kind"], "seed");
}

#[tokio::test]
async fn seed_delta_replay_archive_and_metadata_have_separate_payloads() {
    let root = Scratch::new();
    let (host, _) = rig(bot_world("demo"), Caps::default(), main_of(|_, _| None));
    own_rows(&host, &root, "subject");
    let local = host
        .items_query(json!({"action":"itemsFeed","protocol":2,"device":null}))
        .await
        .unwrap();
    let seed = peer_feed(&host, Some(&local["version"]));
    assert_ne!(seed["version"], local["version"]);
    assert_eq!(seed["kind"], "seed");
    assert_eq!(
        local["bots"][0]["launch"],
        json!(["--approval-mode", "write"])
    );
    assert!(local["rooms"].is_array());
    assert!(seed["rooms"].is_array());
    assert!(local.get("looks").is_none());
    for k in ["launch", "picture", "skillProjects", "hostMcp"] {
        assert!(seed["bots"][0].get(k).is_none());
    }
    assert_eq!(seed["bots"][0]["workers"], local["bots"][0]["workers"]);
    assert_eq!(seed["open"][0]["sessionLinks"], json!([]));
    assert_eq!(seed["counts"]["b"]["openCount"], 1);
    for k in ["events", "description", "doneMeans", "closeNote", "links"] {
        assert!(seed["open"][0].get(k).is_none());
    }
    host.items_change_from(
        &json!({"action":"item","id":"collision","comment":"late comment","requestId":"r1"}),
    )
    .await
    .unwrap();
    let delta = peer_feed(&host, Some(&seed["version"]));
    assert_eq!(delta["kind"], "delta");
    assert_eq!(delta["base"], seed["version"]);
    assert_eq!(delta["set"][0]["id"], "collision");
    assert_eq!(delta["counts"], json!({}));
    assert!(!delta.to_string().contains("late comment"));
    assert_eq!(peer_feed(&host, Some(&seed["version"])), delta);
    let duplicate = peer_feed(&host, Some(&delta["version"]));
    assert_eq!(duplicate["version"], delta["version"]);
    assert_eq!(duplicate["set"], json!([]));
    host.items_change_from(&json!({"action":"item","id":"collision","status":"done"}))
        .await
        .unwrap();
    let closed = peer_feed(&host, Some(&delta["version"]));
    assert_eq!(closed["set"], json!([]));
    assert_eq!(closed["remove"], json!(["collision"]));
    assert_eq!(closed["counts"]["b"]["closedTotal"], 1);
    assert!(closed["counts"]["b"]["archiveRevision"].as_u64().unwrap() > 0);
    let detail = host
        .items_query_from(&json!({"protocol":2,"action":"itemDetail","bot":"b","id":1}))
        .unwrap();
    assert_eq!(detail["item"]["description"], "only in detail");
    assert!(detail["item"].get("events").is_none());
    assert!(
        detail["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["text"] == "late comment")
    );
    let receipt = host.items_query_from(&json!({"protocol":2,"action":"itemReceipt","bot":"b","id":"collision","requestId":"r1"})).unwrap();
    assert_eq!(receipt, json!({"protocol":2,"outcome":"commented"}));
    let page = host
        .items_query_from(&json!({"protocol":2,"action":"itemsPage","id":"b"}))
        .unwrap();
    assert_eq!(page["closed"][0]["id"], "collision");
    assert_eq!(page["closedTotal"], 1);
    assert_eq!(page["next"], Value::Null);
    assert!(
        peer_feed(&host, None)["open"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let mut world = bot_world("demo");
    world["tabs"][3]["scheduledRetry"] =
        json!({"at":1_800_000_000_000_i64,"attempt":1,"limit":true});
    crate::ports::apply_state(host.host.port(), 1, &world.to_string()).unwrap();
    let changed = peer_feed(&host, Some(&closed["version"]));
    assert_eq!(changed["kind"], "seed");
    assert_ne!(changed["version"], closed["version"]);
    let page = host
        .items_query_from(&json!({"protocol":2,"action":"itemsPage","id":"b"}))
        .unwrap();
    assert_eq!(
        page["closed"][0]["limitUntil"],
        crate::aimemory::value::iso(1_800_000_000_000)
    );
    let epoch = changed["version"]
        .as_str()
        .unwrap()
        .rsplit_once('.')
        .unwrap()
        .0;
    assert_eq!(
        peer_feed(&host, Some(&json!(format!("{epoch}.999999"))))["kind"],
        "seed"
    );
    std::fs::write(root.0.join("SOUL.md"), "New specialty").unwrap();
    let external = peer_feed(&host, Some(&changed["version"]));
    assert_eq!(external["kind"], "seed");
    assert_eq!(external["bots"][0]["specialty"], "New specialty");
    assert_eq!(peer_feed(&host, Some(&json!("unknown.3")))["kind"], "seed");
    let (restarted, _) = rig(bot_world("demo"), Caps::default(), main_of(|_, _| None));
    assert_eq!(
        peer_feed(&restarted, Some(&changed["version"]))["kind"],
        "seed"
    );
}

#[tokio::test]
async fn colliding_ids_use_only_the_selected_host_and_errors_never_fall_back() {
    let root = Scratch::new();
    let (peer, _) = rig(bot_world("demo"), Caps::default(), main_of(|_, _| None));
    own_rows(&peer, &root, "on the peer");
    let (other, _) = rig(bot_world("demo"), Caps::default(), main_of(|_, _| None));
    own_rows(&other, &root, "on the other peer");
    let mut world = bot_world("demo");
    world["devices"] = json!([
        {"id":"peer","name":"same","state":"online"},
        {"id":"other","name":"same","state":"online"},
        {"id":"lost","name":"same","state":"offline"},
        {"id":"wrong","name":"same","state":"online"}
    ]);
    let (host, asked) = rig(world, Caps::default(), move |method, args| {
        assert_eq!(method, "remoteItemsQuery");
        assert!(args["request"].get("device").is_none());
        match args["device"].as_str() {
            Some("peer") => peer
                .items_query_from(&args["request"])
                .map_err(|e| e.message()),
            Some("other") => other
                .items_query_from(&args["request"])
                .map_err(|e| e.message()),
            Some("wrong") => Ok(json!({"version":"old.1","state":{"bots":[],"items":[]}})),
            _ => Err("offline".into()),
        }
    });
    // The first remote ask below also drains earlier tells; reading a local feed must not send v1.
    assert_eq!(peer_feed(&host, None)["kind"], "seed");
    own_rows(&host, &root, "on this computer");
    let detail = |device: Value| json!({"protocol":2,"action":"itemDetail","id":"collision","bot":"b","device":device});
    assert_eq!(
        host.items_query(detail(Value::Null)).await.unwrap()["item"]["title"],
        "on this computer"
    );
    assert_eq!(
        host.items_query(detail(json!("peer"))).await.unwrap()["item"]["title"],
        "on the peer"
    );
    assert_eq!(
        host.items_query(detail(json!("other"))).await.unwrap()["item"]["title"],
        "on the other peer"
    );
    assert!(host.items_query(detail(json!("lost"))).await.is_err());
    assert!(host.items_query(detail(json!("wrong"))).await.is_err());
    assert!(host.items_query(detail(json!("unpaired"))).await.is_err());
    assert!(host.items_query_from(&detail(json!("peer"))).is_err());
    assert!(
        host.items_query_from(
            &json!({"protocol":2,"action":"itemDetail","id":"collision","bot":"Shared name"})
        )
        .is_err()
    );
    assert_eq!(asked.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn malformed_reads_do_not_enter_the_command_or_peer_route() {
    let (host, _) = rig(bot_world("demo"), Caps::default(), main_of(|_, _| None));
    for q in [
        json!({"action":"itemsFeed"}),
        json!({"protocol":1,"action":"itemsFeed"}),
        json!({"protocol":2,"action":"item","id":"x"}),
        json!({"protocol":2,"action":"get"}),
        json!({"protocol":2,"action":"itemsFeed","device":null}),
        json!({"protocol":2,"action":"itemsFeed","since":null}),
        json!({"protocol":2,"action":"itemDetail","bot":"b","id":1,"beforeEvent":1,"afterEvent":0}),
        json!({"protocol":2,"action":"itemsPage","id":"b","before":{"at":1,"number":1,"device":"elsewhere"}}),
        json!({"protocol":2,"action":"itemReceipt","bot":"b","id":"x","requestId":" r"}),
        json!({"protocol":2,"action":"itemReceipt","bot":"b","id":1,"requestId":"r"}),
        json!({"protocol":2,"action":"itemsFeed","since":"𠀀".repeat(129)}),
        json!({"protocol":2,"action":"itemsLinked","bot":"b","sessions":[]}),
        json!({"protocol":2,"action":"itemsLinked","bot":"b","sessions":vec!["s";129]}),
        json!({"protocol":2,"action":"itemsLinked","bot":"b","sessions":["\n"]}),
        json!({"protocol":2,"action":"itemsLinked","bot":"b","sessions":["s".repeat(32_769)]}),
    ] {
        assert!(host.items_query_from(&q).is_err(), "{q}");
    }
    assert!(
        host.items_query(json!({"protocol":2,"action":"itemsFeed"}))
            .await
            .is_err()
    );
    assert!(
        host.items_query(json!({"protocol":2,"action":"itemsPage","device":false,"id":"b"}))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn compact_comments_deliver_once_and_publish_only_to_subscribed_v1_audiences() {
    let root = Scratch::new();
    let mails = Mails::default();
    let (host, asked) = rig(
        bot_world("demo"),
        Caps::default(),
        bots_main(mails.clone(), |_, _| None),
    );
    own_rows(&host, &root, "one");
    let mut base = host.bots_share()["version"].clone();
    for (version, (local, peer)) in
        (2..).zip([(false, false), (true, false), (false, true), (true, true)])
    {
        host.items_legacy_audience(local, peer);
        let request = json!({"action":"item","id":"collision","comment":"words","requestId":format!("r{version}")});
        let offset = asked.lock().unwrap().len();
        assert_eq!(
            host.items_change(Value::Null, request.clone())
                .await
                .unwrap(),
            json!({})
        );
        assert_eq!(host.items_change_from(&request).await.unwrap(), json!({}));
        let frames = asked.lock().unwrap();
        let frames = &frames[offset..];
        let count = |kind| frames.iter().filter(|(m, _)| m == kind).count();
        assert_eq!(count("itemsV2Changed"), 1);
        assert!(
            frames
                .iter()
                .all(|(m, args)| m != "itemsV2Changed" || args == &json!({}))
        );
        assert_eq!(count("botsChanged"), usize::from(local));
        assert_eq!(count("botsShared"), usize::from(peer));
        assert_eq!(count("mail"), 1);
        assert_eq!(delivered(&mails, &format!("item-collision-v{version}")), 1);
        if let Some((_, state)) = frames.iter().find(|(m, _)| m == "botsChanged") {
            assert_eq!(
                state["state"]["items"][0]["events"][version - 1]["text"],
                "words"
            );
        }
        if let Some((_, state)) = frames.iter().find(|(m, _)| m == "botsShared") {
            assert_eq!(state["change"]["base"], base);
            assert_eq!(state["change"]["set"]["items"][0]["version"], version);
            base = state["change"]["version"].clone();
        }
    }
}

#[tokio::test]
async fn compact_mutations_never_reroute_missing_offline_or_colliding_targets() {
    let root = Scratch::new();
    let mut world = bot_world("demo");
    world["devices"] = json!([
        {"id":"peer","name":"Peer","state":"online"},
        {"id":"bad","name":"Bad","state":"online"},
        {"id":"failed","name":"Failed","state":"online"},
        {"id":"snapshot","name":"Snapshot","state":"online"},
        {"id":"revision","name":"Revision","state":"online"},
        {"id":"changed","name":"Changed","state":"online"},
        {"id":"lost","name":"Lost","state":"offline"}
    ]);
    let (host, asked) = rig(world, Caps::default(), |method, args| {
        assert_eq!(method, "remoteItemsChange");
        assert_eq!(
            args["request"],
            json!({"action":"item","id":"collision","comment":"remote"})
        );
        Ok(match args["device"].as_str().unwrap() {
            "peer" => json!({}),
            "failed" => json!({"ok":false,"error":"failed"}),
            "snapshot" => json!({"bots":[],"items":[],"rooms":[]}),
            "revision" => json!({"revision":3}),
            "changed" => json!({"refused":"question_changed"}),
            _ => json!({"state":{"items":[]}}),
        })
    });
    own_rows(&host, &root, "local");
    let r = json!({"action":"item","id":"collision","comment":"remote"});
    assert_eq!(
        host.items_change(json!("peer"), r.clone()).await.unwrap(),
        json!({})
    );
    assert_eq!(
        host.items_change(json!("changed"), r.clone())
            .await
            .unwrap(),
        json!({"refused":"question_changed"})
    );
    for device in [
        json!("bad"),
        json!("failed"),
        json!("snapshot"),
        json!("revision"),
        json!("lost"),
        json!("unknown"),
        json!(" peer"),
        json!(0),
    ] {
        assert!(host.items_change(device, r.clone()).await.is_err());
    }
    for request in [
        json!({"action":"item","id":"collision","device":"elsewhere","comment":"no"}),
        json!({"action":"itemBatch","ids":["collision","missing"],"requestId":"all","status":"done"}),
        json!({"action":"item","id":"missing","comment":"no"}),
        json!({"action":"item","ids":["collision"],"id":"different","comment":"no"}),
        json!({"action":"itemsOpened","id":"Shared name"}),
        json!({"action":"itemBatch","ids":["collision"],"requestId":"a","status":"done","answer":{"text":"wake"}}),
        json!({"action":"delete","id":"b"}),
    ] {
        assert!(host.items_change_from(&request).await.is_err(), "{request}");
    }
    assert_eq!(host.items().get("collision").unwrap().version, 1);
    assert_eq!(asked.lock().unwrap().len(), 6);
}

#[tokio::test]
async fn paired_item_replies_drop_extensions_before_reusing_a_cursor_or_confirming_a_batch() {
    let mut world = bot_world("demo");
    world["devices"] = json!([{"id":"peer","name":"Peer","state":"online"}]);
    let (host, _) = rig(world, Caps::default(), |method, args| match method {
        "remoteItemsQuery" => Ok(json!({
            "protocol":2,"closed":[],"closedTotal":1,
            "next":{"at":100,"number":2,"opaque":"new"}
        })),
        "remoteItemsChange" => Ok(json!({
            "revision":3,
            "itemBatchResult":{
                "ids":["i1"],"count":1,"refused":null,
                "changed":[{"id":"i1","version":2,"usageTotal":42}]
            }
        })),
        _ => panic!("unexpected {method} {args}"),
    });
    let request = json!({"action":"itemBatch","ids":["i1"],"requestId":"all","status":"done"});
    assert_eq!(
        host.items_change(json!("peer"), request.clone())
            .await
            .unwrap(),
        json!({"itemBatchResult":{"ids":["i1"],"changed":[{"id":"i1","version":2}],"refused":null}})
    );
    let mut wrong = request;
    wrong["ids"] = json!(["other"]);
    assert!(host.items_change(json!("peer"), wrong).await.is_err());
    let mut page = json!({"protocol":2,"action":"itemsPage","id":"b","device":"peer"});
    let reply = host.items_query(page.clone()).await.unwrap();
    assert_eq!(reply["next"], json!({"at":100,"number":2}));
    page["before"] = reply["next"].clone();
    host.items_query(page.clone()).await.unwrap();
    page["before"]["opaque"] = json!("new");
    assert!(host.items_query(page).await.is_err());
}

#[tokio::test]
async fn compact_batch_reopens_an_archive_and_replays_the_committed_versions() {
    let root = Scratch::new();
    let (host, _) = rig(
        bot_world("demo"),
        Caps::default(),
        bots_main(Mails::default(), |_, _| None),
    );
    own_rows(&host, &root, "archived");
    host.items()
        .change("collision", |row| {
            row.status = "done".into();
            row.closed = Some(1.);
            row.event("2000-01-01", "owner", "status", Some("done"));
        })
        .unwrap();
    assert_eq!(host.bots_state()["items"], json!([]));
    let seen = json!({"action":"itemsOpened","id":"b"});
    assert_eq!(host.items_change_from(&seen).await.unwrap(), json!({}));
    assert_eq!(host.bots().find("b").unwrap().items_seen, 2);
    let seed = peer_feed(&host, None);
    host.items_change_from(&seen).await.unwrap();
    assert_eq!(
        peer_feed(&host, Some(&seed["version"]))["version"],
        seed["version"]
    );
    let change =
        json!({"action":"itemBatch","ids":["collision"],"status":"planned","requestId":"reopen"});
    let receipt = json!({"itemBatchResult":{"ids":["collision"],"changed":[{"id":"collision","version":2}],"refused":null}});
    assert_eq!(host.items_change_from(&change).await.unwrap(), receipt);
    host.items_change_from(&json!({"action":"item","id":"collision","comment":"later"}))
        .await
        .unwrap();
    assert_eq!(host.items_change_from(&change).await.unwrap(), receipt);
    assert_eq!(host.bots_state()["items"][0]["status"], "planned");
}

#[tokio::test]
async fn local_roster_changes_do_not_invalidate_a_peers_feed() {
    let (host, _) = rig(quiet_world(), Caps::default(), main_of(|_, _| None));
    let local = |since: Option<&Value>| {
        let mut q = json!({"protocol":2,"action":"itemsFeed","device":null});
        if let Some(version) = since {
            q["since"] = version.clone();
        }
        host.items_query(q)
    };
    let initial = local(None).await.unwrap();
    let peer = peer_feed(&host, None);
    assert_eq!(initial["remote"], json!([]));
    assert!(peer.get("remote").is_none());
    let roster = json!({"device":"remote","name":"Paired","online":true});
    let mut update = roster.clone();
    update["change"] = json!({"version":"test.1","state":{"bots":[],"items":[]}});
    assert_eq!(host.bots_remote(&update)["applied"], true);
    let joined = local(Some(&initial["version"])).await.unwrap();
    assert_eq!(joined["kind"], "seed");
    assert_eq!(joined["remote"], json!([roster]));
    update["change"] = json!({"version":"test.2","state":{"bots":[],"items":[]}});
    host.bots_remote(&update);
    assert_eq!(
        local(Some(&joined["version"])).await.unwrap()["kind"],
        "delta"
    );
    host.bots_remote(&json!({"device":"remote","name":"Paired","online":false}));
    let offline = local(Some(&joined["version"])).await.unwrap();
    assert_eq!(offline["remote"][0]["online"], false);
    host.bots_remote(&json!({"device":"remote","forget":true}));
    assert_eq!(
        local(Some(&offline["version"])).await.unwrap()["remote"],
        json!([])
    );
    assert_eq!(
        peer_feed(&host, Some(&peer["version"]))["version"],
        peer["version"]
    );
}

#[tokio::test]
async fn an_unassigned_live_link_keeps_its_status_without_impersonating_the_holder() {
    let root = Scratch::new();
    let mut world = bot_world("demo");
    world["tabs"][3]["busy"] = json!(true);
    let (host, _) = rig(world, Caps::default(), main_of(|_, _| None));
    own_rows(&host, &root, "assigned");
    assert_eq!(peer_feed(&host, None)["open"][0]["live"], true);
    let q = json!({"protocol":2,"action":"itemsLinked","bot":"b","sessions":["/s/work.jsonl","/unrelated"]});
    let reply = host.items_query_from(&q).unwrap();
    assert_eq!(
        reply,
        json!({"protocol":2,"links":[{"session":"/s/work.jsonl","number":1,"title":"assigned"}]})
    );
    let mut other = q;
    other["bot"] = json!("Shared name");
    assert!(host.items_query_from(&other).is_err());
    let detail = host
        .items_query_from(&json!({"protocol":2,"action":"itemDetail","bot":"b","id":"collision"}))
        .unwrap();
    assert_eq!(detail["item"]["links"], json!([]));
    assert_eq!(detail["item"]["live"], true);
}

#[tokio::test]
async fn compact_answer_replay_respects_the_question_that_was_actually_answered() {
    let root = Scratch::new();
    let mails = Mails::default();
    let (host, _) = rig(
        bot_world("demo"),
        Caps::default(),
        bots_main(mails.clone(), |_, _| None),
    );
    own_rows(&host, &root, "answer");
    let ask = || {
        host.items()
            .change("collision", |row| {
                row.event("2026-11-28T12:00:00Z", "bot", "asked", Some("Do this?"));
                row.status = "needs_you".into();
                row.question = Some(crate::agentctl::journal::items::ItemQuestion {
                    text: "Do this?".into(),
                    ..Default::default()
                });
            })
            .unwrap()
            .unwrap()
            .question
            .unwrap()
            .id
    };
    let first = ask();
    let answer = |key, question| json!({"action":"item","id":"collision","requestId":key,"answer":{"question":question,"text":"yes"}});
    let receipt = |key, question| {
        host.items_query_from(&json!({"protocol":2,"action":"itemReceipt","bot":"b","id":"collision","requestId":key,"question":question})).unwrap()
    };
    assert_eq!(
        host.items_change_from(&answer("first", first))
            .await
            .unwrap(),
        json!({})
    );
    let second = ask();
    assert_ne!(first, second);
    assert_eq!(
        host.items_change_from(&answer("first", first))
            .await
            .unwrap(),
        json!({})
    );
    assert!(
        host.items_change_from(&answer("first", second))
            .await
            .is_err()
    );
    assert_eq!(
        host.items_change_from(&answer("late", first))
            .await
            .unwrap(),
        json!({"refused":"question_changed"})
    );
    assert_eq!(
        host.items_change_from(&answer("late", first))
            .await
            .unwrap(),
        json!({"refused":"question_changed"})
    );
    assert_eq!(receipt("first", first)["outcome"], "answered");
    assert_eq!(receipt("first", second)["outcome"], "unknown");
    assert_eq!(receipt("late", first)["outcome"], "question_changed");
    assert_eq!(
        mails
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, delivered)| *delivered)
            .count(),
        1
    );
}

#[tokio::test]
async fn bot_changes_skip_legacy_events_without_a_subscriber() {
    let root = Scratch::new();
    let (host, asked) = rig_files(
        quiet_world(),
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), |_, _| None),
    );
    let bot = host.create_bot("New", None, None).unwrap();
    let preview = host
        .bots_command(json!({"action":"deletePreview","id":bot.id}))
        .await
        .unwrap();
    host.bots_command(json!({"action":"delete","id":bot.id,"expected":preview}))
        .await
        .unwrap();
    host.host.port().fresh().await.unwrap();
    let calls = asked.lock().unwrap();
    assert!(
        calls
            .iter()
            .all(|(m, _)| m != "botsChanged" && m != "botsShared")
    );
}

#[tokio::test]
async fn a_numeric_bot_comment_leaves_the_chat_digest_alone_but_wait_deadlines_and_questions_reach_it()
 {
    let root = Scratch::new();
    let (sent, mut digests) = tokio::sync::mpsc::unbounded_channel();
    let main = bots_main(Mails::default(), move |method, args| {
        if method == "command" && args["command"]["type"] == "agent_control_bot" {
            sent.send(args["command"]["context"].clone()).unwrap();
        }
        None
    });
    let (host, calls) = rig(bot_world(&root.0.to_string_lossy()), Caps::default(), main);
    own_rows(&host, &root, "work");
    host.bots_tick().await;
    let initial = digests.try_recv().unwrap();
    assert_eq!(
        initial["items"],
        json!([{"number":1,"title":"work","status":"working","needsCheck":true}])
    );
    assert_eq!(initial["needsYou"], json!([]));
    let before = host.items().full_reads();
    let at = calls.lock().unwrap().len();
    let tool = |args| host.run("bot1", "momo_item", args, None);
    let result = tool(json!({"action":"comment","item":"#1","text":"kept in detail"})).await;
    assert!(!result.is_error, "{}", result.text);
    host.host.port().fresh().await.unwrap();
    assert_eq!(host.items().full_reads(), before);
    assert!(digests.try_recv().is_err());
    {
        let calls = calls.lock().unwrap();
        assert!(
            calls[at..]
                .iter()
                .all(|(m, _)| !matches!(m.as_str(), "botsChanged" | "botsShared"))
        );
        assert!(
            calls[at..]
                .iter()
                .any(|(m, v)| m == "itemsV2Changed" && v == &json!({}))
        );
    }
    let detail = host
        .items_query_from(&json!({"protocol":2,"action":"itemDetail","bot":"b","id":1}))
        .unwrap();
    assert_eq!(detail["events"][1]["text"], "kept in detail");
    // Extending an overdue wait changes only its flag. The status and title stay the same.
    for (offset, due) in [(-86_400_000.0, true), (86_400_000.0, false)] {
        let until = crate::aimemory::value::iso((host.now() + offset) as u64);
        let result = tool(json!({
            "action":"set", "item":"#1", "wait":"private condition", "until":until
        }))
        .await;
        assert!(!result.is_error, "{}", result.text);
        let next = tokio::time::timeout(std::time::Duration::from_secs(2), digests.recv())
            .await
            .unwrap()
            .unwrap();
        let row = &next["items"][0];
        assert_eq!(row["status"], "waiting");
        assert_eq!(row["needsCheck"] == true, due);
        assert!(row.get("wait").is_none());
    }
    let result = tool(
        json!({"action":"set","item":"#1","ask":"Which?","options":["A","B"],"recommended":1}),
    )
    .await;
    assert!(!result.is_error, "{}", result.text);
    let next = tokio::time::timeout(std::time::Duration::from_secs(2), digests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next["needsYou"], next["items"]);
    let row = &next["items"][0];
    assert_eq!(row["status"], "needs_you");
    assert!(row.get("needsCheck").is_none());
    assert_eq!(row["question"]["text"], "Which?");
    assert_eq!(row["question"]["options"], json!(["A", "B"]));
    assert_eq!(row["question"]["recommended"], 1);
}

#[tokio::test]
async fn bot_rates_project_old_home_replies_and_reject_bad_meters_without_negotiating() {
    let mut world = bot_world("demo");
    world["devices"] = json!([{"id":"peer","name":"Peer","state":"online"}]);
    let (host, asked) = rig(world, Caps::default(), |method, args| {
        assert_eq!(method, "remoteItemsQuery");
        assert_eq!(args["request"]["action"], "botRates");
        let mut home = json!({
            "protocol":2,"bot":"b","identity":{"text":"private"},"routines":[], "live":[],
            "workers":[{"session":"s","device":"desk","itemId":"i","state":"working",
                "title":"work", "live":{"tool":"shell","model":"model","phase":"responding",
                    "elapsed":1234,"tokensPerSecond":12.5,"estimatedRate":true}}]
        });
        match args["request"]["bot"].as_str().unwrap() {
            "b" | "wrong" => {}
            "broken" => {
                home["bot"] = json!("broken");
                home["workers"][0]["live"]["tokensPerSecond"] = json!(-1);
            }
            _ => unreachable!(),
        }
        Ok(home)
    });
    let query = |id: &str| json!({"protocol":2,"action":"botRates","bot":id,"device":"peer"});
    assert_eq!(
        host.items_query(query("b")).await.unwrap(),
        json!({"protocol":2,"bot":"b","workers":[{"session":"s","device":"desk","itemId":"i",
            "state":"working","live":{"phase":"responding","elapsed":1234,
            "tokensPerSecond":12.5,"estimatedRate":true}}]})
    );
    for id in ["wrong", "broken"] {
        let error = host.items_query(query(id)).await.unwrap_err();
        assert_eq!(
            error.message(),
            "Invalid bot rates reply from the paired computer."
        );
    }
    assert_eq!(asked.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn bot_rates_only_need_one_brief_per_busy_tab_and_none_with_a_lane_phase() {
    use crate::agentctl::journal::bots::{BotWorker, WORKERS_KEPT};
    let root = Scratch::new();
    let mut world = bot_world("demo");
    let workers: Vec<_> = (0..8)
        .map(|i| {
            let session = if i == 0 {
                "/s/work.jsonl".into()
            } else {
                format!("/s/{i}.jsonl")
            };
            tab(
                &format!("work-{i}"),
                json!({
                    "sessionPath":session, "busy":true, "status":"running",
                    "busySince":1, "backend":{"kind":"omp"}
                }),
            )
        })
        .collect();
    world["tabs"] = json!(workers);
    let (host, asked) = rig(
        world,
        Caps::default(),
        main_of(|method, args| {
            (method == "command" && args["command"]["type"] == "get_state").then(|| {
                json!({"success":true,"data":{"isStreaming":true,"tokensPerSecond":14.5,
                    "estimatedRate":true,"turnState":{"phase":"responding"}}})
            })
        }),
    );
    own_rows(&host, &root, "Rate test");
    host.bots().change("b", |bot| {
        bot.workers = (0..WORKERS_KEPT + 1)
            .map(|i| BotWorker {
                session: format!("closed-{i}"),
                ..Default::default()
            })
            .collect();
        for tab in &workers {
            bot.workers.push(BotWorker {
                session: tab["sessionPath"].as_str().unwrap().into(),
                title: "Full worker metadata".into(),
                ..Default::default()
            });
        }
        // Two worker references to one tab must cost a single live read.
        bot.workers.push(BotWorker {
            session: "work-0".into(),
            ..Default::default()
        });
    });
    let home = host
        .items_answer_from(&json!({"protocol":2,"action":"botHome","bot":"b"}))
        .await
        .unwrap();
    let calls = || std::mem::take(&mut *asked.lock().unwrap());
    let baseline = calls();
    for command in [
        "get_jobs",
        "get_session_stats",
        "get_transcript_page",
        "get_state",
    ] {
        assert_eq!(
            baseline
                .iter()
                .filter(|(m, a)| m == "command" && a["command"]["type"] == command)
                .count(),
            8,
            "{command}"
        );
    }
    assert!(baseline.iter().any(|(m, _)| m == "schedules.command"));
    let request = json!({"protocol":2,"action":"botRates","bot":"b"});
    let rates = host.items_answer_from(&request).await.unwrap();
    let lean = calls();
    assert_eq!(lean.len(), 8);
    for (method, args) in lean {
        assert_eq!(method, "command");
        assert_eq!(args["command"], json!({"type":"get_state","brief":true}));
    }
    let rows = rates["workers"].as_array().unwrap();
    assert_eq!(rates.as_object().unwrap().len(), 3);
    assert_eq!(rows.len(), WORKERS_KEPT);
    assert_eq!(rows[0], json!({"session":"closed-10","state":"closed"}));
    for (worker, full) in rows.iter().zip(home["workers"].as_array().unwrap()) {
        for key in ["session", "device", "state", "itemId"] {
            assert_eq!(worker.get(key), full.get(key));
        }
        if worker["state"] == "working" {
            let elapsed = worker["live"]["elapsed"].as_u64().unwrap();
            assert_eq!(
                worker["live"],
                json!({"phase":"responding","elapsed":elapsed,
                "tokensPerSecond":14.5,"estimatedRate":true})
            );
        }
        assert!(worker.get("title").is_none());
    }
    assert_eq!(rows[WORKERS_KEPT - 1]["itemId"], "collision");

    // Incomplete OMP snapshots have a current rate too. No stats or plan RPC is needed for it.
    let lane = format!("test-bot-rates-{}", std::process::id());
    let responder = crate::sidecar::register_test_live_lane(
        &lane,
        crate::sidecar::LaneLiveSnapshot {
            phase: Some("tool_running".into()),
            output_rate: Some((20.0, false)),
            tool: Some(("shell".into(), json!({"command":"private"}))),
            ..Default::default()
        },
    );
    let mut world = bot_world("demo");
    world["tabs"] = json!(workers);
    for tab in world["tabs"].as_array_mut().unwrap() {
        tab["laneTab"] = json!(lane);
    }
    crate::ports::apply_state(host.host.port(), 1, &world.to_string()).unwrap();
    let rates = host
        .items_query(json!({"protocol":2,"action":"botRates","bot":"b","device":null}))
        .await
        .unwrap();
    crate::sidecar::unregister_test_lane(&lane);
    responder.abort();
    assert!(calls().is_empty());
    let live = &rates["workers"][WORKERS_KEPT - 1]["live"];
    assert_eq!(live["tokensPerSecond"], 20.0);
    assert_eq!(live["phase"], "tool_running");
    assert_eq!(live.as_object().unwrap().len(), 3);
}

#[tokio::test]
async fn bot_home_returns_identical_host_authoritative_snapshot_for_local_and_peer() {
    let root = Scratch::new();
    let root_dir = root.0.to_string_lossy().into_owned();
    std::fs::write(root.0.join("SOUL.md"), "# Maple\n\nShips releases cleanly.").unwrap();
    std::fs::write(root.0.join("MEMORY.md"), "- Always run tests\n").unwrap();
    let mut world = bot_world("demo");
    let worker = &mut world["tabs"][3];
    worker["status"] = json!("running");
    worker["busy"] = json!(true);
    worker["busySince"] = json!(990_000.0);
    worker["worktree"] = json!({
        "name": "agent-140",
        "branch": "momo/agent/agent-140",
        "baseCwd": "/repo",
        "path": "/repo/workspaces/agent-140"
    });
    world["scheduleDevices"] = json!([""]);
    let (host, _) = rig(
        world,
        Caps::default(),
        main_of(move |method, args| {
            if method == "schedules.command" && args["request"]["action"] == "get" {
                return Some(json!({
                    "paused": false,
                    "schedules": [{
                        "id": "sched-report",
                        "name": "[agent] Shared name: Morning sweep",
                        "prompt": "Look",
                        "cwd": root_dir,
                        "enabled": true,
                        "frequency": {"kind": "daily", "time": "09:00", "days": [1, 2, 3, 4, 5]},
                        "createdAt": "2026-12-01T00:00:00Z",
                        "autoApprove": false,
                        "model": null
                    }],
                    "runs": [],
                    "nextRuns": {"sched-report": "2026-12-08T09:00:00Z"}
                }));
            }
            if method != "command" {
                return None;
            }
            let data = match args["command"]["type"].as_str()? {
                "get_state" => json!({
                    "model": {"provider": "anthropic", "id": "claude-opus-5-5"},
                    "fastModeActive": true,
                    "ultrafastEnabled": true,
                    "todoPhases": [{
                        "name": "Plan",
                        "tasks": [
                            {"content": "Step 1", "status": "completed"},
                            {"content": "Step 2", "status": "in_progress"},
                            {"content": "Dropped", "status": "abandoned"}
                        ]
                    }]
                }),
                "get_transcript_page" => json!({"messages": [
                    {"role": "user", "content": "Ship it"},
                    {"role": "assistant", "content": [
                        {"type": "toolCall", "id": "c1", "name": "Bash", "arguments": {"command": "cargo test"}}
                    ]}
                ]}),
                _ => return None,
            };
            Some(json!({"success": true, "data": data}))
        }),
    );
    own_rows(&host, &root, "Centralize bot home");
    host.bots().change("b", |bot| {
        bot.workers.push(crate::agentctl::journal::bots::BotWorker {
            session: "/s/work.jsonl".into(),
            device: None,
            origin: Some(crate::agentctl::journal::bots::WorkerOrigin::Opened),
            group_origin: None,
            opened_by_session: Some("/s/bot.jsonl".into()),
            title: "Initial prompt".into(),
            cwd: "/repo/workspaces/agent-140".into(),
            branch: Some("momo/agent/agent-140".into()),
            since: "2026-12-01T00:00:00Z".into(),
        });
    });

    let query = json!({"protocol": 2, "action": "botHome", "bot": "b"});
    let mut local_query = query.clone();
    local_query["device"] = Value::Null;
    let mut local = host.items_query(local_query).await.unwrap();
    let mut peer = host.items_answer_from(&query).await.unwrap();
    assert!(local["workers"][0]["live"]["elapsed"].as_u64().is_some());
    assert!(peer["workers"][0]["live"]["elapsed"].as_u64().is_some());
    // Strip wall-clock ms drift between the two consecutive calls before comparing full equality.
    for snap in [&mut local, &mut peer] {
        snap["workers"][0]["live"]
            .as_object_mut()
            .unwrap()
            .remove("elapsed");
        snap["live"][0].as_object_mut().unwrap().remove("elapsed");
    }
    assert_eq!(local, peer);

    assert_eq!(local["bot"], "b");
    assert_eq!(local["workers"].as_array().unwrap().len(), 1);
    let w = &local["workers"][0];
    assert_eq!(w["session"], "/s/work.jsonl");
    assert_eq!(w["state"], "working");
    assert_eq!(w["branch"], "momo/agent/agent-140");
    assert_eq!(w["worktree"], "/repo/workspaces/agent-140");
    assert_eq!(w["tabId"], "work1");
    assert_eq!(w["itemId"], "collision");
    assert_eq!(w["itemNumber"], 1);
    assert_eq!(w["itemTitle"], "Centralize bot home");
    assert_eq!(w["live"]["tool"], "Bash");
    assert_eq!(w["live"]["detail"], "cargo test");
    assert_eq!(w["live"]["model"], "anthropic/claude-opus-5-5");
    assert_eq!(w["live"]["speed"], "ultrafast");
    assert_eq!(w["live"]["progress"], "1/2");

    assert_eq!(local["live"].as_array().unwrap().len(), 1);
    assert_eq!(local["live"][0]["item"], "collision");
    assert_eq!(local["live"][0]["session"], "/s/work.jsonl");
    assert_eq!(local["live"][0]["progress"], "1/2");
    assert_eq!(local["live"][0]["model"], "anthropic/claude-opus-5-5");
    assert_eq!(local["live"][0]["speed"], "ultrafast");

    assert_eq!(local["routines"].as_array().unwrap().len(), 1);
    assert_eq!(local["routines"][0]["id"], "sched-report");
    assert_eq!(local["routines"][0]["state"], "scheduled");

    assert_eq!(
        local["identity"],
        json!({
            "specialty": "Ships releases cleanly.",
            "soulExists": true,
            "memoryExists": true,
        })
    );

    // Feed bots also carry the exact same workers schema locally and over peer_bot.
    let local_feed = host
        .items_query(json!({"protocol": 2, "action": "itemsFeed", "device": null}))
        .await
        .unwrap();
    let peer_feed_val = peer_feed(&host, None);
    assert_eq!(
        peer_feed_val["bots"][0]["workers"],
        local_feed["bots"][0]["workers"]
    );
    assert_eq!(peer_feed_val["bots"][0]["workers"][0]["itemNumber"], 1);
}

#[tokio::test]
async fn stop_worker_aborts_running_worker_locally_and_from_paired_peer() {
    let root = Scratch::new();
    let mut world = bot_world("demo");
    world["tabs"][3]["status"] = json!("running");
    world["tabs"][3]["busy"] = json!(true);
    let (host, asked) = rig(
        world,
        Caps::default(),
        main_of(|method, args| {
            if method == "command" && args["command"]["type"] == "abort" {
                return Some(json!({"success": true}));
            }
            None
        }),
    );
    own_rows(&host, &root, "Stoppable worker");
    host.bots().change("b", |bot| {
        bot.workers.push(crate::agentctl::journal::bots::BotWorker {
            session: "/s/work.jsonl".into(),
            device: None,
            origin: Some(crate::agentctl::journal::bots::WorkerOrigin::Opened),
            group_origin: None,
            opened_by_session: Some("/s/bot.jsonl".into()),
            title: "Worker".into(),
            cwd: "/w".into(),
            branch: Some("momo/agent/w".into()),
            since: "2026-12-01T00:00:00Z".into(),
        });
    });

    // Local stopWorker
    host.bots_command(json!({"action": "stopWorker", "id": "b", "session": "/s/work.jsonl"}))
        .await
        .unwrap();
    // Remote peer stopWorker via bots_from
    let peer_reply = host
        .bots_from(
            json!({"action": "stopWorker", "id": "b", "session": "/s/work.jsonl"}),
            "peer-1",
            "MacBook",
            None,
        )
        .await
        .unwrap();
    assert!(peer_reply["state"]["bots"][0]["workers"].is_array());
    // Refuses to stop an unrelated session not owned by the bot
    assert!(
        host.bots_from(
            json!({"action": "stopWorker", "id": "b", "session": "/s/other.jsonl"}),
            "peer-1",
            "MacBook",
            None,
        )
        .await
        .is_err()
    );
    let aborts: Vec<_> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, a)| m == "command" && a["command"]["type"] == "abort" && a["tabId"] == "work1")
        .cloned()
        .collect();
    assert_eq!(aborts.len(), 2);
}

#[tokio::test]
async fn bot_home_keeps_live_activity_after_pending_native_session_promotion_and_heals_stuck_links()
{
    let root = Scratch::new();
    let dir = root.0.join("bot");
    std::fs::create_dir_all(&dir).unwrap();
    let items_file = root.0.join("items.json");

    // 1) Verify `promote_local_session` promotes `item.links` as well as `item.work.session` and updates the feed.
    {
        let mut store =
            crate::agentctl::journal::items::Items::new(Some(items_file.clone())).unwrap();
        store
            .add(ItemRecord {
                id: "item-promote".into(),
                bot: "b".into(),
                number: 60,
                session: "/s/bot.jsonl".into(),
                title: "Promote pending native link".into(),
                status: "working".into(),
                created_at: "2026-12-01T00:00:00Z".into(),
                updated_at: "2026-12-01T00:00:00Z".into(),
                touched: 1_000.0,
                links: vec![ItemLink {
                    kind: "session".into(),
                    target: "momo-pending-aaaa".into(),
                    ..ItemLink::default()
                }],
                work: Some(
                    serde_json::from_value(json!({
                        "generation": 1,
                        "effectKey": "eff-60",
                        "requestedBy": "/s/bot.jsonl",
                        "acceptedTab": "work1",
                        "session": "momo-pending-aaaa",
                        "revoked": false,
                        "released": false
                    }))
                    .unwrap(),
                ),
                ..ItemRecord::default()
            })
            .unwrap();
        assert!(
            store
                .promote_local_session("momo-pending-aaaa", "thread_real_60")
                .unwrap()
        );
        let promoted = store.get("item-promote").unwrap();
        assert_eq!(promoted.links[0].target, "thread_real_60");
        assert_eq!(
            promoted.work.as_ref().and_then(|w| w.session.as_deref()),
            Some("thread_real_60")
        );
        assert_eq!(
            store
                .bot_session_items(
                    "b",
                    &HashMap::from([("thread_real_60", HashSet::from([None]))])
                )
                .get(&None)
                .and_then(|here| here.get("thread_real_60")),
            Some(&(
                "item-promote".into(),
                60,
                "Promote pending native link".into()
            ))
        );
    }

    // 2) Simulate an ALREADY-STUCK live item whose `item.links` still holds `momo-pending-stuck` while `item.work`,
    //    `bot.workers`, and the live tab already promoted to the real Antigravity conversation UUID.
    let mut world = bot_world("demo");
    world["tabs"][3]["status"] = json!("running");
    world["tabs"][3]["busy"] = json!(true);
    world["tabs"][3]["busySince"] = json!(1_700_000_000_000.0);
    world["tabs"][3]["sessionPath"] = json!("6d605048-real-uuid");
    world["tabs"][3]["backend"] = json!({"kind": "provider_cli", "provider": "antigravity"});
    let (host, _) = rig(
        world,
        Caps::default(),
        main_of(|method, args| {
            if method != "command" || args["tabId"] != "work1" {
                return None;
            }
            let data = match args["command"]["type"].as_str()? {
                "get_state" => json!({
                    "model": {"provider": "antigravity", "id": "gemini-2.5-pro"},
                    "turnState": {"phase": "tool_running"},
                    "activeTool": {
                        "name": "read_file",
                        "arguments": {"Path": "/repo/src/items_feed.rs"}
                    }
                }),
                // Even if the transcript page hasn't committed the in-flight tool yet, `activeTool` fills it.
                "get_transcript_page" => {
                    json!({"messages": [{"role": "user", "content": "Fix it"}]})
                }
                _ => return None,
            };
            Some(json!({"success": true, "data": data}))
        }),
    );
    host.bots().add(BotRecord {
        id: "b".into(),
        name: "Yuyu".into(),
        folder: dir.to_string_lossy().into(),
        home: Some("/s/bot.jsonl".into()),
        sessions: vec!["/s/bot.jsonl".into()],
        ..Default::default()
    });
    host.items().new_board("b");
    host.bots().change("b", |bot| {
        bot.workers.push(crate::agentctl::journal::bots::BotWorker {
            session: "6d605048-real-uuid".into(),
            device: None,
            origin: Some(crate::agentctl::journal::bots::WorkerOrigin::Opened),
            group_origin: None,
            opened_by_session: Some("/s/bot.jsonl".into()),
            title: "Raw prompt".into(),
            cwd: "/w".into(),
            branch: Some("momo/agent/agy-61".into()),
            since: "2026-12-01T00:00:00Z".into(),
        });
    });
    host.items()
        .add(ItemRecord {
            id: "item-stuck".into(),
            bot: "b".into(),
            number: 61,
            session: "/s/bot.jsonl".into(),
            title: "Already stuck pending link".into(),
            status: "working".into(),
            created_at: "2026-12-01T00:00:00Z".into(),
            updated_at: "2026-12-01T00:00:00Z".into(),
            touched: 1_000.0,
            links: vec![ItemLink {
                kind: "session".into(),
                target: "momo-pending-stuck".into(),
                ..ItemLink::default()
            }],
            work: Some(
                serde_json::from_value(json!({
                    "generation": 1,
                    "effectKey": "eff-61",
                    "requestedBy": "/s/bot.jsonl",
                    "acceptedTab": "work1",
                    "session": "6d605048-real-uuid",
                    "revoked": false,
                    "released": false
                }))
                .unwrap(),
            ),
            ..ItemRecord::default()
        })
        .unwrap();

    // Even BEFORE settle_item_links runs, botHome binds the item and returns real tool/detail/phase/model.
    let home = host
        .items_query(json!({"protocol": 2, "action": "botHome", "bot": "b", "device": null}))
        .await
        .unwrap();
    assert_eq!(home["workers"][0]["itemId"], "item-stuck");
    assert_eq!(home["workers"][0]["itemNumber"], 61);
    assert_eq!(home["workers"][0]["live"]["tool"], "read_file");
    assert_eq!(home["workers"][0]["live"]["detail"], "items_feed.rs");
    assert_eq!(home["workers"][0]["live"]["phase"], "tool_running");
    assert_eq!(
        home["workers"][0]["live"]["model"],
        "antigravity/gemini-2.5-pro"
    );
    assert_eq!(home["live"].as_array().unwrap().len(), 1);
    assert_eq!(home["live"][0]["item"], "item-stuck");
    assert_eq!(home["live"][0]["session"], "6d605048-real-uuid");
    assert_eq!(home["live"][0]["tool"], "read_file");
    assert_eq!(home["live"][0]["detail"], "items_feed.rs");
    assert_eq!(home["live"][0]["phase"], "tool_running");
    assert_eq!(home["live"][0]["model"], "antigravity/gemini-2.5-pro");
    assert!(home["live"][0].get("usageTotal").is_none());
    assert!(home["live"][0].get("tokensPerSecond").is_none());

    // `settle_item_links` heals the stale `momo-pending-stuck` link in place.
    assert!(host.settle_item_links(&host.host.state()));
    assert_eq!(
        host.items().get("item-stuck").unwrap().links[0].target,
        "6d605048-real-uuid"
    );
}

#[tokio::test]
async fn bot_home_reports_thinking_phase_and_model_when_no_tool_has_run_yet() {
    let root = Scratch::new();
    let mut world = bot_world("demo");
    world["tabs"][3]["status"] = json!("running");
    world["tabs"][3]["busy"] = json!(true);
    world["tabs"][3]["busySince"] = json!(1_700_000_000_000.0);
    let (host, _) = rig(
        world,
        Caps::default(),
        main_of(|method, args| {
            if method != "command" || args["tabId"] != "work1" {
                return None;
            }
            let data = match args["command"]["type"].as_str()? {
                "get_state" => json!({
                    "model": {"provider": "openai", "id": "gpt-5.4"},
                    "turnState": {"phase": "thinking"}
                }),
                "get_transcript_page" => {
                    json!({"messages": [{"role": "user", "content": "Analyze"}]})
                }
                _ => return None,
            };
            Some(json!({"success": true, "data": data}))
        }),
    );
    own_rows(&host, &root, "Thinking before first tool");
    host.bots().change("b", |bot| {
        bot.workers.push(crate::agentctl::journal::bots::BotWorker {
            session: "/s/work.jsonl".into(),
            device: None,
            origin: Some(crate::agentctl::journal::bots::WorkerOrigin::Opened),
            group_origin: None,
            opened_by_session: Some("/s/bot.jsonl".into()),
            title: "Thinker".into(),
            cwd: "/w".into(),
            branch: Some("momo/agent/think".into()),
            since: "2026-12-01T00:00:00Z".into(),
        });
    });

    let home = host
        .items_query(json!({"protocol": 2, "action": "botHome", "bot": "b", "device": null}))
        .await
        .unwrap();
    assert_eq!(home["workers"][0]["live"]["phase"], "thinking");
    assert_eq!(home["workers"][0]["live"]["model"], "openai/gpt-5.4");
    assert!(home["workers"][0]["live"].get("tool").is_none());
    assert_eq!(home["live"][0]["phase"], "thinking");
    assert_eq!(home["live"][0]["model"], "openai/gpt-5.4");
    assert!(home["live"][0].get("tool").is_none());

    // Legacy `itemsLive` keeps its strict contract (no `phase` key).
    let legacy = host
        .items_query(json!({"protocol": 2, "action": "itemsLive", "bot": "b", "device": null}))
        .await
        .unwrap();
    assert_eq!(legacy["live"][0]["model"], "openai/gpt-5.4");
    assert!(legacy["live"][0].get("phase").is_none());
}

#[tokio::test]
async fn omp_item_rate_combines_open_output_with_journal_usage_only_on_the_live_board() {
    let lane = format!("test-omp-meter-{}", std::process::id());
    let responder = crate::sidecar::register_test_live_lane(
        &lane,
        crate::sidecar::LaneLiveSnapshot {
            phase: Some("responding".into()),
            pending_tokens: 42,
            output_rate: Some((21.0, true)),
            ..Default::default()
        },
    );
    let root = Scratch::new();
    let mut world = bot_world("demo");
    world["tabs"][3]["status"] = json!("running");
    world["tabs"][3]["busy"] = json!(true);
    world["tabs"][3]["laneTab"] = json!(lane);
    let (host, _) = rig(
        world,
        Caps::default(),
        main_of(|method, args| {
            if method != "command" {
                return None;
            }
            let data = match args["command"]["type"].as_str()? {
                "get_state" => {
                    json!({"isStreaming":true, "tokensPerSecond":null, "fastModeActive":false, "fastModeEnabled":true})
                }
                "get_session_stats" => {
                    json!({"history":{"totalTokens":7800000},"tokens":{"total":150}})
                }
                _ => return None,
            };
            Some(json!({"success":true,"data":data}))
        }),
    );
    own_rows(&host, &root, "OMP streaming");
    let home = host
        .items_answer_from(&json!({"protocol":2,"action":"botHome","bot":"b"}))
        .await
        .unwrap();
    assert_eq!(home["live"][0]["usageTotal"], 7_800_042);
    assert!(home["live"][0].get("speed").is_none());
    assert_eq!(home["live"][0]["tokensPerSecond"], 21.0);
    assert_eq!(home["live"][0]["estimatedRate"], true);
    let tab = host.host.state().tabs[3].clone();
    assert_eq!(host.final_worker_tokens(&tab).await, 7_800_000);
    crate::sidecar::unregister_test_lane(&lane);
    responder.abort();
}

#[tokio::test]
async fn bot_home_reads_live_state_directly_from_live_core_lane_without_main_rpc() {
    use crate::sidecar::LaneLiveSnapshot;

    // Register a real live lane inbox in `sidecar` that answers `Msg::LiveSnapshot` directly (the same channel a real
    // `Lane` with a complete snapshot answers on), and verify `bot_home_snapshot` gets tool/detail/phase/model even when main's
    // `command` RPC fails (e.g. windowless/headless tab).
    let lane_tab = format!("test-live-lane-{}", std::process::id());
    let responder = crate::sidecar::register_test_live_lane(
        &lane_tab,
        LaneLiveSnapshot {
            tool: Some((
                "run_command".into(),
                json!({"CommandLine": "cargo test -p momo-core", "toolSummary": "Run core tests"}),
            )),
            phase: Some("tool_running".into()),
            model: Some("antigravity/gemini-2.5-pro".into()),
            speed: crate::agent::SpeedMode::Fast,
            complete: true,
            total_tokens: 242_250,
            cache_read: 100_000,
            pending_tokens: 50,
            output_rate: Some((61.5, true)),
        },
    );

    let root = Scratch::new();
    let mut world = bot_world("demo");
    world["tabs"][3]["status"] = json!("running");
    world["tabs"][3]["busy"] = json!(true);
    world["tabs"][3]["busySince"] = json!(1_700_000_000_000.0);
    world["tabs"][3]["laneTab"] = json!(lane_tab);
    let (host, asked) = rig(
        world,
        Caps::default(),
        // Main RPC fails for every command — proving `botHome` reads directly from the live core lane!
        main_of(|method, _| {
            (method == "command")
                .then(|| json!({"success": false, "error": "That session is gone."}))
        }),
    );
    own_rows(&host, &root, "Direct core lane live read");
    host.bots().change("b", |bot| {
        bot.workers.push(crate::agentctl::journal::bots::BotWorker {
            session: "/s/work.jsonl".into(),
            device: None,
            origin: Some(crate::agentctl::journal::bots::WorkerOrigin::Opened),
            group_origin: None,
            opened_by_session: Some("/s/bot.jsonl".into()),
            title: "Headless worker".into(),
            cwd: "/w".into(),
            branch: Some("momo/agent/headless".into()),
            since: "2026-12-01T00:00:00Z".into(),
        });
    });

    let home = host
        .items_query(json!({"protocol": 2, "action": "botHome", "bot": "b", "device": null}))
        .await
        .unwrap();
    let live = host
        .items_answer_from(&json!({"protocol":2,"action":"itemsLive","bot":"b"}))
        .await
        .unwrap();
    assert_eq!(live["live"][0]["usageTotal"], 142_300);
    assert_eq!(live["live"][0]["speed"], "fast");
    assert_eq!(live["live"][0]["tokensPerSecond"], 61.5);
    assert_eq!(live["live"][0]["estimatedRate"], true);
    let tab = host.host.state().tabs[3].clone();
    assert_eq!(host.final_worker_tokens(&tab).await, 142_250);
    crate::sidecar::unregister_test_lane(&lane_tab);
    responder.abort();

    assert_eq!(home["workers"][0]["live"]["tool"], "run_command");
    assert_eq!(home["workers"][0]["live"]["speed"], "fast");
    assert_eq!(home["workers"][0]["live"]["detail"], "Run core tests");
    assert_eq!(home["workers"][0]["live"]["phase"], "tool_running");
    assert_eq!(
        home["workers"][0]["live"]["model"],
        "antigravity/gemini-2.5-pro"
    );
    assert_eq!(home["live"][0]["tool"], "run_command");
    assert_eq!(home["live"][0]["detail"], "Run core tests");
    assert_eq!(home["live"][0]["phase"], "tool_running");
    assert_eq!(home["live"][0]["model"], "antigravity/gemini-2.5-pro");
    for line in [&home["live"][0], &home["workers"][0]["live"]] {
        assert_eq!(line["usageTotal"], 142_300);
        assert_eq!(line["tokensPerSecond"], 61.5);
        assert_eq!(line["estimatedRate"], true);
    }
    // No main `command` RPC was even needed for the complete local snapshot.
    assert!(!asked.lock().unwrap().iter().any(|(m, _)| m == "command"));
}

#[tokio::test]
async fn bot_home_surfaces_live_background_jobs_and_watch_schedules_identically_locally_and_for_peers()
 {
    let root = Scratch::new();
    let bot_dir = root.0.join("bot-bg");
    std::fs::create_dir_all(&bot_dir).unwrap();
    let bot_folder = bot_dir.to_string_lossy().into_owned();

    let mut world = bot_world("demo");
    // Bot home tab (index 1, tabId "bot1", session "/s/bot.jsonl") is IDLE (turn finished!)
    // yet has a running background bash job (`git push origin dev`) and a completed job (ignored).
    world["tabs"][1]["status"] = json!("ready");
    world["tabs"][1]["busy"] = json!(false);
    // Worker tab (index 3, tabId "work1", session "/s/work.jsonl") is also IDLE,
    // yet has a running background task (`cargo build --release`).
    world["tabs"][3]["status"] = json!("ready");
    world["tabs"][3]["busy"] = json!(false);

    let (host, _) = rig(
        world,
        Caps::default(),
        main_of(move |method, args| match method {
            "command" if args["command"]["type"] == "get_jobs" => {
                let tab_id = args["tabId"].as_str().unwrap_or("");
                if tab_id == "bot1" {
                    Some(json!({
                        "success": true,
                        "data": {
                            "rows": [
                                {
                                    "kind": "job",
                                    "depth": 0,
                                    "cancellable": true,
                                    "job": {
                                        "id": "bg-push",
                                        "type": "bash",
                                        "status": "running",
                                        "label": "git push origin dev",
                                        "startTime": 1_765_000_010_000_u64
                                    }
                                },
                                {
                                    "kind": "job",
                                    "depth": 0,
                                    "cancellable": true,
                                    "job": {
                                        "id": "bg-done",
                                        "type": "bash",
                                        "status": "completed",
                                        "label": "npm test",
                                        "startTime": 1_765_000_000_000_u64
                                    }
                                }
                            ]
                        }
                    }))
                } else if tab_id == "work1" {
                    Some(json!({
                        "success": true,
                        "data": {
                            "rows": [
                                {
                                    "kind": "job",
                                    "depth": 0,
                                    "cancellable": true,
                                    "job": {
                                        "id": "bg-task",
                                        "type": "task",
                                        "status": "running",
                                        "label": "Verify release build",
                                        "startTime": 1_765_000_020_000_u64
                                    }
                                }
                            ]
                        }
                    }))
                } else {
                    Some(json!({"success": true, "data": {"rows": []}}))
                }
            }
            "schedules.command" if args["request"]["action"] == "get" => Some(json!({
                "paused": false,
                "schedules": [
                    {
                        "id": "sched-poll",
                        "createdAt": "2026-12-01T00:00:00Z",
                        "name": "15분 CI 폴링",
                        "prompt": "Check CI status",
                        "cwd": bot_folder,
                        "frequency": { "kind": "interval", "minutes": 15 },
                        "enabled": true
                    },
                    {
                        "id": "sched-gh-watch",
                        "createdAt": "2026-12-08T05:00:00Z",
                        "name": "GitHub Actions 감시",
                        "prompt": "Watch release workflow",
                        "cwd": bot_folder,
                        "frequency": {
                            "kind": "event",
                            "event": {
                                "source": "github",
                                "repo": "seuput-inc/momo",
                                "events": ["workflow_run"],
                                "run": { "id": 12345 }
                            },
                            "by": "2026-12-08T08:00:00Z"
                        },
                        "enabled": true
                    },
                    {
                        "id": "sched-idle-interval",
                        "createdAt": "2026-12-01T00:00:00Z",
                        "name": "Weekly report",
                        "prompt": "Look",
                        "cwd": bot_folder,
                        "frequency": { "kind": "interval", "minutes": 240 },
                        "enabled": true
                    },
                    {
                        "id": "sched-slack-connector",
                        "createdAt": "2026-12-01T00:00:00Z",
                        "name": "Slack mentions",
                        "prompt": "Reply",
                        "cwd": bot_folder,
                        "frequency": {
                            "kind": "event",
                            "event": { "source": "slack", "account": "acc1", "from": [] }
                        },
                        "enabled": true
                    }
                ],
                "runs": [
                    {
                        "id": "run-poll-1",
                        "scheduleId": "sched-poll",
                        "trigger": "schedule",
                        "startedAt": "2026-12-08T05:10:00Z",
                        "status": "running"
                    }
                ],
                "nextRuns": {}
            })),
            _ => None,
        }),
    );

    own_rows(&host, &root, "Background task visibility");
    host.bots().change("b", |bot| {
        bot.folder = bot_dir.to_string_lossy().into_owned();
        bot.home = Some("/s/bot.jsonl".into());
        bot.workers.push(crate::agentctl::journal::bots::BotWorker {
            session: "/s/work.jsonl".into(),
            device: None,
            origin: Some(crate::agentctl::journal::bots::WorkerOrigin::Opened),
            group_origin: None,
            opened_by_session: Some("/s/bot.jsonl".into()),
            title: "Release worker".into(),
            cwd: "/w".into(),
            branch: Some("momo/agent/release".into()),
            since: "2026-12-08T05:00:00Z".into(),
        });
    });

    let query = json!({"protocol": 2, "action": "botHome", "bot": "b"});
    let mut local_query = query.clone();
    local_query["device"] = Value::Null;
    let local = host.items_query(local_query).await.unwrap();
    let peer = host.items_answer_from(&query).await.unwrap();
    assert_eq!(local, peer);

    let bg = local["backgroundTasks"].as_array().unwrap();
    assert_eq!(bg.len(), 4);
    // Ordered: terminal -> task -> schedule (oldest first within each kind)
    assert_eq!(bg[0]["id"], "job:bot1:bg-push");
    assert_eq!(bg[0]["title"], "git push origin dev");
    assert_eq!(bg[0]["kind"], "terminal");
    assert_eq!(bg[0]["startedAtMs"], 1_765_000_010_000_u64);

    assert_eq!(bg[1]["id"], "job:work1:bg-task");
    assert_eq!(bg[1]["title"], "Verify release build");
    assert_eq!(bg[1]["kind"], "task");
    assert_eq!(bg[1]["startedAtMs"], 1_765_000_020_000_u64);

    assert_eq!(bg[2]["id"], "schedule:sched-gh-watch");
    assert_eq!(bg[2]["title"], "GitHub Actions 감시");
    assert_eq!(bg[2]["kind"], "schedule");
    assert!(bg[2]["startedAtMs"].as_u64().is_some());

    assert_eq!(bg[3]["id"], "schedule:sched-poll");
    assert_eq!(bg[3]["title"], "15분 CI 폴링");
    assert_eq!(bg[3]["kind"], "schedule");
    assert!(bg[3]["startedAtMs"].as_u64().is_some());
}

#[tokio::test]
async fn backend_output_reaches_local_and_paired_item_meters() {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../../sidecar/tests/item-rates.json")).unwrap();
    for (name, snap, state) in crate::sidecar::tests::worker_meter_snapshots() {
        let lane = format!("test-wire-meter-{name}");
        let responder = crate::sidecar::register_test_live_lane(&lane, snap);
        let root = Scratch::new();
        let mut world = bot_world("demo");
        let worker = &mut world["tabs"][3];
        worker["busy"] = json!(true);
        worker["status"] = json!("running");
        worker["laneTab"] = json!(lane);
        // The link still names the worker's original id after promotion.
        worker["formerIds"] = json!(["/s/work.jsonl"]);
        worker["sessionPath"] = json!("promoted");
        let (host, _) = rig(world.clone(), Caps::default(), main_of(|_, _| None));
        own_rows(&host, &root, name);
        let home = host
            .items_query(json!({"protocol":2,"device":null,"action":"botHome","bot":"b"}))
            .await
            .unwrap();
        let peer = host
            .items_answer_from(&json!({"protocol":2,"action":"itemsLive","bot":"b"}))
            .await
            .unwrap();
        crate::sidecar::unregister_test_lane(&lane);
        responder.abort();
        assert_eq!(home["live"][0]["session"], "promoted", "{name}");
        for row in [&home["live"][0], &peer["live"][0]] {
            assert_eq!(row["item"], fixture[name]["item"], "{name}");
            assert_eq!(row["usageTotal"], fixture[name]["usageTotal"], "{name}");
            assert_eq!(
                row["tokensPerSecond"].as_f64(),
                fixture[name]["tokensPerSecond"].as_f64(),
                "{name}"
            );
            assert_eq!(
                row["estimatedRate"], fixture[name]["estimatedRate"],
                "{name}"
            );
        }
        if !state.is_null() {
            world["tabs"][3]["laneTab"] = Value::Null;
            let (viewer, _) = rig(
                world,
                Caps::default(),
                main_of(move |method, args| {
                    (method == "command" && args["command"]["type"] == "get_state")
                        .then(|| json!({"success":true,"data":state}))
                }),
            );
            own_rows(&viewer, &root, name);
            let remote = viewer
                .items_answer_from(&json!({"protocol":2,"action":"botHome","bot":"b"}))
                .await
                .unwrap();
            for key in ["tokensPerSecond", "estimatedRate"] {
                assert_eq!(remote["live"][0][key], home["live"][0][key], "{name}");
            }
        }
    }
}

#[tokio::test]
async fn switched_bot_restarted_original_can_assign_and_be_home_after_a_new_turn() {
    let root = Scratch::new();
    let cwd = root.0.to_str().unwrap();
    let [a, b] = ["a", "b"].map(|id| root.0.join(format!("{id}.jsonl")).display().to_string());
    for file in [&a, &b] {
        std::fs::write(file, "").unwrap();
    }
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        ..bot_files(&root)
    };
    let make = |state| rig_files(state, Caps::default(), &files, main_of(|_, _| None)).0;
    let host = make(json!({}));
    host.bots().add(BotRecord {
        id: "ada".into(),
        name: "Ada".into(),
        folder: cwd.into(),
        home: Some(a.clone()),
        sessions: vec![a.clone()],
        ..Default::default()
    });
    host.switched_home(cwd, &a, &b, None).unwrap();
    host.host.port().close();
    drop(host);
    let mut state = bot_world(cwd);
    state["tabs"][1]["sessionPath"] = json!(a);
    let host = make(state.clone());
    host.observe_bots();
    assert!(!host.item_assigner(&host.host.state().tabs[1], "ada"));
    state["tabs"][1]["status"] = json!("running");
    state["tabs"][1]["busy"] = json!(true);
    crate::ports::apply_state(host.host.port(), 1, &state.to_string()).unwrap();
    host.observe_bots();
    // A stale running snapshot must not be mistaken for agent_start.
    assert!(!host.item_assigner(&host.host.state().tabs[1], "ada"));
    host.reopen_bot_chat(cwd, &a);
    let allowed = host.item_assigner(&host.host.state().tabs[1], "ada");
    let home = host.set_home_chat("ada", &a).await;
    assert!(allowed && home.is_ok(), "assigner={allowed}, home={home:?}");
    assert!(
        peer_feed(&host, None)["bots"][0]
            .get("sessionAliases")
            .is_none()
    );
    host.host.port().close();
}

#[tokio::test]
async fn switched_bot_shared_original_is_never_aliased_and_explicit_open_rejoins() {
    let root = Scratch::new();
    let cwd = root.0.to_str().unwrap();
    let [a, b] =
        ["original", "current"].map(|id| root.0.join(format!("{id}.jsonl")).display().to_string());
    for path in [&a, &b] {
        std::fs::write(path, "").unwrap();
    }
    let (host, _) = rig_files(
        bot_world(cwd),
        Caps::default(),
        &bot_files(&root),
        main_of(|_, _| None),
    );
    for (id, folder) in [("ada", cwd), ("other", "elsewhere")] {
        host.bots().add(BotRecord {
            id: id.into(),
            name: id.into(),
            folder: folder.into(),
            home: Some(a.clone()),
            sessions: vec![a.clone()],
            ..Default::default()
        });
    }
    assert!(host.switched_home(cwd, &a, &b, None).is_some());
    for feed in [host.bots_state(), peer_feed(&host, None)] {
        assert!(feed["bots"][0].get("sessionAliases").is_none());
    }
    host.bots().remove("other").unwrap();
    assert_eq!(peer_feed(&host, None)["bots"][0]["sessionAliases"][&a], b);
    let state = host.host.state();
    let list = host
        .bot_tool(
            &state.tabs[0],
            &state.tabs,
            serde_json::from_value(json!({"action":"list"})).unwrap(),
        )
        .await
        .unwrap();
    assert!(
        !list.contains("sessionAliases")
            && !list.contains("supersededSessions")
            && !list.contains(&a)
    );
    host.reopen_bot_chat(cwd, &a);
    let record = host.bot_named("ada").unwrap();
    assert!(record.superseded_sessions.is_empty());
    assert_eq!(record.sessions, [b, a]);
    host.host.port().close();
}

#[tokio::test]
async fn project_resolution_indexes_tabs_and_worker_history_once_per_feed() {
    use super::super::item_project::{PROJECT_READS, TAB_CANDIDATES, WORKER_CANDIDATES};
    use crate::agentctl::journal::bots::BotWorker;

    let root = Scratch::new();
    let tabs: Vec<_> = (0..64)
        .map(|i| {
            json!({
                "tabId": format!("tab-{i}"), "formerIds": [format!("old-{i}")],
                "sessionPath": format!("live-{i}"), "status": "ready",
                "device": "desk", "cwd": "/far/shop",
            })
        })
        .collect();
    let (host, _) = rig(json!({"tabs": tabs}), Caps::default(), main_of(|_, _| None));
    host.bots().add(BotRecord {
        id: "b".into(),
        folder: root.0.to_string_lossy().into(),
        workers: (0..256)
            .map(|i| BotWorker {
                session: format!("retired-{i}"),
                device: Some("desk".into()),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    });
    host.items().new_board("b");
    for i in 0..256 {
        host.items()
            .add(ItemRecord {
                id: format!("item-{i}"),
                bot: "b".into(),
                number: i + 1,
                status: "working".into(),
                links: vec![ItemLink {
                    kind: "session".into(),
                    target: format!("old-{}", i % 64),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
    }
    // A link matches a tab, but no historical worker. Each miss used to try
    // 256 workers × 64 tabs per row, then resolve the same project again.
    let state = host.host.state();
    let mut before = 0;
    {
        let bots = host.bots();
        for item in host.items().bot_open("b") {
            let target = &item.links[0].target;
            for worker in bots.all()[0].workers.iter().rev() {
                assert_ne!(&worker.session, target);
                assert!(super::super::bots::worker_tab(worker, &state.tabs).is_none());
                before += state.tabs.len();
            }
        }
    }
    assert_eq!(before, 4_194_304);
    TAB_CANDIDATES.set(0);
    WORKER_CANDIDATES.set(0);
    PROJECT_READS.set(0);
    let feed = peer_feed(&host, None);
    let rows = feed["open"].as_array().unwrap();
    assert_eq!(rows.len(), 256);
    assert!(
        rows.iter()
            .all(|row| row["project"] == "shop" && row["projectDevice"] == "desk")
    );
    let probes = || {
        (
            TAB_CANDIDATES.get(),
            WORKER_CANDIDATES.get(),
            PROJECT_READS.get(),
        )
    };
    let after = probes();
    eprintln!(
        "project tab probes before = {before}, after (tabs, workers, resolutions) = {after:?}"
    );
    assert_eq!(after, (64, 256, 1));
    let unchanged = peer_feed(&host, Some(&feed["version"]));
    assert_eq!(unchanged["kind"], "delta");
    assert_eq!(unchanged["set"], json!([]));
    assert_eq!(probes(), after);
}

#[tokio::test]
async fn item_project_changes_invalidate_a_feed_even_with_unchanged_sessions() {
    let root = Scratch::new();
    let mut world = json!({"tabs": [{
        "tabId": "new", "status": "ready", "cwd": "/far/one", "device": "desk",
        "formerIds": ["old"], "sessionPath": "/s/work.jsonl",
    }]});
    let (host, _) = rig(world.clone(), Caps::default(), main_of(|_, _| None));
    own_rows(&host, &root, "Moves");
    host.items()
        .change("collision", |item| {
            item.links[0].target = "old".into();
            item.version += 1;
        })
        .unwrap();
    let mut feed = peer_feed(&host, None);
    assert_eq!(feed["open"][0]["project"], "one");
    let mut change = |seq, world: &Value, project: Value| {
        crate::ports::apply_state(host.host.port(), seq, &world.to_string()).unwrap();
        let next = peer_feed(&host, Some(&feed["version"]));
        assert_eq!(next["kind"], "seed");
        assert_ne!(next["version"], feed["version"]);
        assert_eq!(next["open"][0]["project"], project);
        feed = next;
    };
    world["tabs"][0]["cwd"] = json!("/far/two");
    change(1, &world, json!("two"));
    world["tabs"][0]["worktree"] = json!({"baseCwd":"/far/three", "branch":"b", "path":"/far/two"});
    change(2, &world, json!("three"));
    world["tabs"][0]["worktree"]["baseCwd"] = json!("/far/four");
    change(3, &world, json!("four"));
    world["tabs"][0]["formerIds"] = json!([]);
    change(4, &world, Value::Null);

    // An ordinary tab can become a viewer. That disqualifies it as a
    // managed worker, even if its id, path and project did not change.
    host.items()
        .change("collision", |item| {
            item.work = Some(
                serde_json::from_value(json!({
                    "generation": 1, "requestedBy": "b", "effectKey": "e",
                    "device": "desk", "session": "/s/work.jsonl", "acceptedTab": "new",
                }))
                .unwrap(),
            );
            item.version += 1;
        })
        .unwrap();
    let managed = peer_feed(&host, Some(&feed["version"]));
    assert_eq!(managed["set"][0]["project"], "four");
    world["tabs"][0]["viewing"] = json!(true);
    crate::ports::apply_state(host.host.port(), 5, &world.to_string()).unwrap();
    let viewer = peer_feed(&host, Some(&managed["version"]));
    assert_eq!(viewer["kind"], "seed");
    assert!(viewer["open"][0].get("project").is_none());
}

#[tokio::test]
async fn a_row_names_the_project_its_work_runs_in_and_no_other_row_has_a_label() {
    let root = Scratch::new();
    let mut world = bot_world(root.0.to_str().unwrap());
    let work = world["tabs"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tab| tab["tabId"] == "work1")
        .unwrap();
    work["cwd"] = json!("/u/momo/workspaces/shop/agent-1");
    work["worktree"] = json!({
        "name": "agent-1", "branch": "agent-1", "baseCwd": "/code/shop", "path": "/u/momo/workspaces/shop/agent-1",
    });
    let (host, _) = rig(
        world,
        Caps::default(),
        bots_main(Mails::default(), |_, _| None),
    );
    own_rows(&host, &root, "In a project");
    host.bots().change("b", |bot| {
        bot.workers.push(crate::agentctl::journal::bots::BotWorker {
            session: "/s/work.jsonl".into(),
            cwd: "/u/momo/workspaces/shop/agent-1".into(),
            ..Default::default()
        });
    });
    host.items()
        .add(ItemRecord {
            id: "plain".into(),
            bot: "b".into(),
            number: 2,
            status: "planned".into(),
            session: "/s/bot.jsonl".into(),
            title: "No project".into(),
            version: 1,
            ..Default::default()
        })
        .unwrap();
    let feed = peer_feed(&host, None);
    let row = |id: &str| {
        let rows = feed["open"].as_array().unwrap();
        rows.iter().find(|row| row["id"] == id).unwrap().clone()
    };
    assert_eq!(row("collision")["project"], "shop");
    assert!(row("plain").get("project").is_none());
    let detail = host
        .items_query_from(
            &json!({"protocol":2, "action":"itemDetail", "bot":"b", "id":"collision"}),
        )
        .unwrap();
    host.items_change_from(&json!({"action":"item", "id":"collision", "status":"done"}))
        .await
        .unwrap();
    let page = host
        .items_query_from(&json!({"protocol":2, "action":"itemsPage", "id":"b"}))
        .unwrap();
    for same in [&detail["item"], &page["closed"][0]] {
        assert_eq!(same["project"], "shop");
        assert_eq!(same["projectFolder"], "/code/shop");
    }
}

#[tokio::test]
async fn active_workers_follow_the_host_and_count_each_running_session_once() {
    let root = Scratch::new();
    let mut world = bot_world("demo");
    world["tabs"][3]["busy"] = json!(true);
    world["tabs"][2]["busy"] = json!(true);
    let (host, _) = rig_files(
        world.clone(),
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), |_, _| None),
    );
    own_rows(&host, &root, "Live count");
    host.bots().change("b", |bot| {
        // A still-running worker outside Home's visible tail, plus a visible worker
        // already counted by its item.
        for session in std::iter::once("/s/sender.jsonl".to_owned())
            .chain((0..crate::agentctl::journal::bots::WORKERS_KEPT).map(|i| format!("old-{i}")))
            .chain(std::iter::once("/s/work.jsonl".to_owned()))
        {
            bot.workers.push(crate::agentctl::journal::bots::BotWorker {
                session,
                ..Default::default()
            });
        }
    });
    host.items()
        .change("collision", |item| {
            item.links.push(ItemLink {
                kind: "session".into(),
                target: "work1".into(),
                ..Default::default()
            });
        })
        .unwrap();
    let running = peer_feed(&host, None);
    assert_eq!(running["open"][0]["activeWorkers"], 1);
    let home = json!({"protocol":2,"action":"botHome","bot":"b"});
    assert_eq!(
        host.items_answer_from(&home).await.unwrap()["activeWorkers"],
        2
    );
    world["tabs"][3]["busy"] = json!(false);
    crate::ports::apply_state(host.host.port(), 1, &world.to_string()).unwrap();
    let idle = peer_feed(&host, Some(&running["version"]));
    assert_eq!(idle["open"][0]["activeWorkers"], 0);
    assert_eq!(
        host.items_answer_from(&home).await.unwrap()["activeWorkers"],
        1
    );
    world["tabs"].as_array_mut().unwrap().pop();
    crate::ports::apply_state(host.host.port(), 2, &world.to_string()).unwrap();
    let detail = json!({"protocol":2,"action":"itemDetail","bot":"b","id":"collision"});
    assert_eq!(
        host.items_answer_from(&detail).await.unwrap()["item"]["activeWorkers"],
        0
    );
    assert_eq!(host.bots_state()["items"][0]["activeWorkers"], 0);
    for status in ["review", "merge", "waiting", "planned", "done"] {
        host.items()
            .change("collision", |item| {
                use crate::agentctl::journal::items::ItemStage;
                item.stage = match status {
                    "review" => Some(ItemStage::Review),
                    "merge" => Some(ItemStage::Merge),
                    _ => None,
                };
                item.status = if item.stage.is_some() {
                    "working"
                } else {
                    status
                }
                .into();
            })
            .unwrap();
        let reply = host.items_answer_from(&detail).await.unwrap();
        assert!(reply["item"].get("activeWorkers").is_none(), "{status}");
    }
}

#[tokio::test]
async fn board_presence_follows_the_worker_even_when_session_state_stays_done() {
    let root = Scratch::new();
    let mut world = bot_world("demo");
    let (host, _) = rig_files(
        world.clone(),
        Caps::default(),
        &bot_files(&root),
        bots_main(Mails::default(), |_, _| None),
    );
    own_rows(&host, &root, "Presence");
    let seed = peer_feed(&host, None);
    assert_eq!(seed["open"][0]["workerPresence"], "idle");
    world["tabs"][3]["status"] = json!("asleep");
    crate::ports::apply_state(host.host.port(), 1, &world.to_string()).unwrap();
    let asleep = peer_feed(&host, Some(&seed["version"]));
    assert_eq!(asleep["open"][0]["workerPresence"], "notStarted");
    world["tabs"].as_array_mut().unwrap().pop();
    crate::ports::apply_state(host.host.port(), 2, &world.to_string()).unwrap();
    let detail = json!({"protocol":2,"action":"itemDetail","bot":"b","id":"collision"});
    assert_eq!(
        host.items_answer_from(&detail).await.unwrap()["item"]["workerPresence"],
        "missing"
    );
    assert_eq!(host.bots_state()["items"][0]["workerPresence"], "missing");
}

fn landing_board(root: &Scratch, branch: &str) -> AgentControl {
    use crate::git::{repo_at, sh};
    let repo = root.0.join("repo");
    repo_at(&repo);
    sh(&repo, &["checkout", "-qb", "dev"]);
    let tree = root.0.join("worker");
    sh(
        &repo,
        &["worktree", "add", "-qb", branch, tree.to_str().unwrap()],
    );
    let mut world = bot_world("demo");
    world["tabs"][3]["cwd"] = json!(tree);
    world["tabs"][3]["worktree"] = json!({"baseCwd":repo,"path":tree,"branch":branch});
    let caps = Caps {
        services: super::super::super::host::Services::Desktop,
        ..Caps::default()
    };
    let (host, _) = rig_files(
        world,
        caps,
        &bot_files(root),
        bots_main(Mails::default(), |_, _| None),
    );
    own_rows(&host, root, "Landing");
    let now = host.now();
    host.items()
        .change("collision", |item| {
            item.status = "done".into();
            item.closed = Some(now);
            item.closed_at = Some("2026-12-31T00:00:00Z".into());
        })
        .unwrap();
    host
}

#[tokio::test]
async fn board_landing_checks_fetched_branches_and_releases_before_declaring_work_pending() {
    use crate::git::sh;
    let root = Scratch::new();
    let branch = "momo/agent/board";
    let host = landing_board(&root, branch);
    let repo = root.0.join("repo");
    let tree = root.0.join("worker");
    std::fs::write(tree.join("README.md"), "worker").unwrap();
    sh(&tree, &["commit", "-qam", "feature"]);
    let page = json!({"protocol":2,"action":"itemsPage","id":"b"});
    let archived = async || {
        let reply = host.items_answer_from(&page).await.unwrap();
        reply["closed"][0]["landing"].clone()
    };

    // Neither local branch advances. Only fetched integration refs or tags carry the work.
    sh(&repo, &["branch", "-m", "main", "baseline"]);
    sh(&repo, &["remote", "add", "origin", "."]);
    sh(&repo, &["update-ref", "refs/remotes/origin/dev", branch]);
    let fetched = archived().await;
    sh(
        &repo,
        &["update-ref", "refs/remotes/origin/dev", "baseline"],
    );
    sh(&repo, &["update-ref", "refs/remotes/origin/main", branch]);
    let deployed = archived().await;
    sh(
        &repo,
        &["update-ref", "refs/remotes/origin/main", "baseline"],
    );
    sh(&repo, &["tag", "-am", "release", "v1.0.0", branch]);
    let tagged = archived().await;
    sh(&repo, &["tag", "v2.0.0", "baseline"]);
    let maintenance = archived().await;
    assert_eq!(
        json!([fetched, deployed, tagged, maintenance]),
        json!(["merged", "published", "published", "published"])
    );
    assert_eq!(
        host.items_answer_from(&json!({"protocol":2,"action":"itemsFeed"}))
            .await
            .unwrap()["open"],
        json!([])
    );
}

#[tokio::test]
async fn board_landing_distinguishes_a_clean_divergence_from_a_squash() {
    use crate::git::sh;
    let root = Scratch::new();
    let branch = "momo/agent/board";
    let host = landing_board(&root, branch);
    let repo = root.0.join("repo");
    let tree = root.0.join("worker");
    std::fs::write(tree.join("README.md"), "worker").unwrap();
    sh(&tree, &["commit", "-qam", "feature"]);
    // The worker's own remote copy must not count as integration.
    sh(&repo, &["remote", "add", "origin", "."]);
    sh(
        &repo,
        &[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            branch,
        ],
    );
    sh(
        &tree,
        &["branch", "--set-upstream-to", &format!("origin/{branch}")],
    );
    std::fs::write(repo.join("other.txt"), "unrelated").unwrap();
    sh(&repo, &["add", "other.txt"]);
    sh(&repo, &["commit", "-qm", "independent change"]);
    sh(&repo, &["tag", "v1.0.0"]);
    let feed = json!({"protocol":2,"action":"itemsFeed"});
    let pending = host.items_answer_from(&feed).await.unwrap();
    sh(&repo, &["merge", "--no-ff", "-qm", "integrated", branch]);
    let page = json!({"protocol":2,"action":"itemsPage","id":"b"});
    let merged = host.items_answer_from(&page).await.unwrap();
    assert_eq!(
        json!([
            pending["open"][0]["landing"],
            merged["closed"][0]["landing"]
        ]),
        json!(["pending", "unpublished"])
    );
    assert_eq!(pending["counts"]["b"]["closedTotal"], 0);
    assert_eq!(merged["doneTotal"], 1);
}

#[tokio::test]
async fn board_landing_keeps_conflicting_or_shallow_history_unverified() {
    use crate::git::sh;
    for shallow in [false, true] {
        let root = Scratch::new();
        let host = landing_board(&root, "momo/agent/board");
        let repo = root.0.join("repo");
        let tree = root.0.join("worker");
        std::fs::write(tree.join("README.md"), "worker").unwrap();
        sh(&tree, &["commit", "-qam", "feature"]);
        if shallow {
            let boundary = sh(&repo, &["rev-parse", "HEAD"]);
            std::fs::write(repo.join(".git/shallow"), format!("{boundary}\n")).unwrap();
        } else {
            std::fs::write(repo.join("README.md"), "conflict").unwrap();
            sh(&repo, &["commit", "-qam", "conflicting change"]);
        }
        let page = json!({"protocol":2,"action":"itemsPage","id":"b"});
        let row = &host.items_answer_from(&page).await.unwrap()["closed"][0];
        assert_eq!(row["landing"], "unknown", "shallow={shallow}");
    }
}

#[tokio::test]
async fn board_landing_recognizes_a_squash_without_worker_ancestry() {
    use crate::git::sh;
    let root = Scratch::new();
    let branch = "momo/agent/board";
    let host = landing_board(&root, branch);
    let repo = root.0.join("repo");
    let tree = root.0.join("worker");
    std::fs::write(tree.join("README.md"), "worker").unwrap();
    sh(&tree, &["commit", "-qam", "feature"]);
    sh(&repo, &["merge", "--squash", branch]);
    sh(&repo, &["commit", "-qm", "squashed"]);
    let page = json!({"protocol":2,"action":"itemsPage","id":"b"});
    assert_eq!(
        host.items_answer_from(&page).await.unwrap()["closed"][0]["landing"],
        "unpublished"
    );
    sh(&repo, &["tag", "v1.0.0"]);
    assert_eq!(
        host.items_answer_from(&page).await.unwrap()["closed"][0]["landing"],
        "published"
    );
}

#[tokio::test]
async fn board_landing_moves_an_archived_row_without_reopening_its_assignment() {
    use crate::git::sh;
    let root = Scratch::new();
    let branch = "momo/agent/board";
    let host = landing_board(&root, branch);
    let repo = root.0.join("repo");
    let tree = root.0.join("worker");
    let feed = json!({"protocol":2,"action":"itemsFeed"});
    let page = json!({"protocol":2,"action":"itemsPage","id":"b"});
    assert_eq!(
        host.items_answer_from(&page).await.unwrap()["closed"][0]["landing"],
        "none"
    );
    std::fs::write(tree.join("README.md"), "worker").unwrap();
    sh(&tree, &["commit", "-qam", "feature"]);
    let pending = host.items_answer_from(&feed).await.unwrap();
    assert_eq!(pending["open"][0]["landing"], "pending", "{pending}");
    assert_eq!(pending["open"][0]["status"], "working");
    assert_eq!(pending["open"][0]["stage"], "merge");
    assert!(pending["open"][0].get("closedAt").is_none());
    assert_eq!(pending["counts"]["b"]["openCount"], 1);
    assert_eq!(pending["counts"]["b"]["closedTotal"], 0);
    assert_eq!(host.items_answer_from(&page).await.unwrap()["doneTotal"], 0);
    assert_eq!(host.items().get("collision").unwrap().status, "done");
    sh(&repo, &["merge", "--ff-only", branch]);
    let landed = host.items_answer_from(&feed).await.unwrap();
    assert_eq!(landed["open"], json!([]));
    assert_eq!(landed["counts"]["b"]["closedTotal"], 1);
    let row = &host.items_answer_from(&page).await.unwrap()["closed"][0];
    assert_eq!(row["landing"], "unpublished");
    assert_eq!(row["status"], "done");
    sh(&repo, &["branch", "-m", "main", "baseline"]);
    assert_eq!(
        host.items_answer_from(&page).await.unwrap()["closed"][0]["landing"],
        "merged"
    );
    sh(&repo, &["remote", "add", "origin", "."]);
    sh(
        &repo,
        &["update-ref", "refs/remotes/origin/dev", "baseline"],
    );
    sh(&repo, &["branch", "--set-upstream-to=origin/dev", "dev"]);
    assert_eq!(
        host.items_answer_from(&page).await.unwrap()["closed"][0]["landing"],
        "unpublished"
    );
    sh(&repo, &["update-ref", "refs/remotes/origin/dev", "dev"]);
    assert_eq!(
        host.items_answer_from(&page).await.unwrap()["closed"][0]["landing"],
        "published"
    );
    sh(&repo, &["branch", "main", "baseline"]);
    assert_eq!(
        host.items_answer_from(&page).await.unwrap()["closed"][0]["landing"],
        "unpublished"
    );
    sh(&repo, &["tag", "v1.9.0", "main"]);
    sh(&repo, &["tag", "v1.10.0"]);
    sh(&repo, &["tag", "v99-invalid", "main"]);
    assert_eq!(
        host.items_answer_from(&page).await.unwrap()["closed"][0]["landing"],
        "published"
    );
    assert!(tree.join("README.md").exists());
    std::fs::rename(&tree, root.0.join("moved")).unwrap();
    assert_eq!(
        host.items_answer_from(&page).await.unwrap()["closed"][0]["landing"],
        "unknown"
    );
}
