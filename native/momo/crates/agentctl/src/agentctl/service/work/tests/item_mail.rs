use super::*;
use crate::agentctl::journal::attachments::sha256_hex;
use crate::agentctl::rules::mail::{Mail, MailKind};
use crate::agentctl::service::{CallId, JournalFile};

const TOOL: &str = "momo_session_send";
const PATH: &str = "/s/work.jsonl";

fn files(root: &Scratch) -> Files {
    Files {
        send_outbox: Some(JournalFile::default()),
        ..kept_files(root)
    }
}

async fn item(ctl: &AgentControl, bot: &str) -> String {
    let result = ctl
        .run(
            "bot1",
            "momo_item",
            json!({"action":"add", "title":"Translate"}),
            None,
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    ctl.items().find(bot, "#1").unwrap().unwrap().id.clone()
}

fn assign(ctl: &AgentControl, item: &str, generation: u64, path: &str, device: Option<&str>) {
    let work = serde_json::from_value(json!({"generation":generation,"requestedBy":"/s/bot.jsonl",
        "effectKey":"open-1","acceptedTab":"work1","session":path,"device":device}))
    .unwrap();
    ctl.items().commit_work(item, work).unwrap();
}

fn command(args: &Value) -> Option<&Value> {
    let cmd = &args["command"];
    (cmd["type"] == "agent_control_item_mail").then_some(cmd)
}

fn message(address: &str, request: &str) -> Value {
    json!({"item":address, "message":"log excerpt", "request_id":request})
}

#[tokio::test]
async fn item_mail_and_a_paired_feed_cannot_wait_on_each_others_journals() {
    use crate::agentctl::service::{BEFORE_BOTS, BEFORE_ITEMS};
    let root = Scratch::new();
    let (ctl, asked, board) = ada_in(&root, &files(&root), Mails::default(), |_, args| {
        command(args).map(|cmd| json!({"success":true,"data":{"key":cmd["key"],"journaled":false}}))
    })
    .await;
    let id = item(&ctl, &board).await;
    assign(&ctl, &id, 1, PATH, None);
    let state = ctl.host.state();
    let sender = state.tabs.iter().find(|tab| tab.tab_id == "bot1").unwrap();
    let args = serde_json::from_value(message(&id, "pending")).unwrap();
    let probe = ctl.clone();
    BEFORE_ITEMS.set(Some(Box::new(move || {
        assert!(
            probe.bots.try_lock().is_err(),
            "mail commit must take Bots first"
        );
    })));
    ctl.send_item_mail(sender, &id, &args).await.unwrap();
    assert!(BEFORE_ITEMS.take().is_none());
    let cmd = asked
        .lock()
        .unwrap()
        .iter()
        .find_map(|(_, args)| command(args).cloned())
        .unwrap();
    let key = cmd["key"].as_str().unwrap();
    let fingerprint = sha256_hex(cmd["message"].as_str().unwrap().as_bytes());
    let runtime = tokio::runtime::Handle::current();
    std::thread::scope(|scope| {
        // Pause the real peer read with Bots held. Probe Items before blocking
        // so a regression releases Bots on unwind instead of hanging the suite.
        let (ready, reading) = std::sync::mpsc::channel();
        let (check, checking) = std::sync::mpsc::channel();
        let peer = ctl.clone();
        let feed = scope.spawn(move || {
            let _entered = runtime.enter();
            let probe = peer.clone();
            BEFORE_ITEMS.set(Some(Box::new(move || {
                assert!(probe.bots.try_lock().is_err());
                ready.send(()).unwrap();
                checking
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
                assert!(
                    probe.items.try_lock().is_ok(),
                    "mail holds Items while waiting for Bots"
                );
            })));
            peer.items_query_from(&json!({"protocol":2,"action":"itemsFeed"}))
                .unwrap()
        });
        reading
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        BEFORE_BOTS.set(Some(Box::new(move || check.send(()).unwrap())));
        assert!(ctl.permits_item_mail(&id, 1, PATH, None, key, &fingerprint));
        assert_eq!(feed.join().unwrap()["kind"], "seed");
    });
    assert!(!ctl.permits_item_mail(&id, 2, PATH, None, key, &fingerprint));
    assert_eq!(
        ctl.items().get(&id).unwrap().mail[key].state.status(),
        "accepted_pending_delivery"
    );
}

#[tokio::test]
async fn item_mail_commits_before_delivery_and_replays_the_same_receipt_without_dispatch_or_answer()
{
    let root = Scratch::new();
    let files = files(&root);
    let receiver = Arc::new(Mutex::new(std::sync::Weak::new()));
    let receiving = receiver.clone();
    let (ctl, asked, board) = ada_in(&root, &files, Mails::default(), move |_, args| {
        let cmd = command(args)?;
        let service = AgentControl(receiving.lock().unwrap().upgrade().unwrap());
        let row = service
            .items()
            .committed_get(cmd["item"].as_str().unwrap())
            .unwrap();
        let mail = &row.mail[cmd["key"].as_str().unwrap()];
        assert_eq!(mail.session, PATH);
        assert_eq!(mail.generation, 1);
        assert_eq!(mail.state.status(), "accepted_pending_delivery");
        Some(json!({"success":true,"data":{"journaled":true,"key":cmd["key"]}}))
    })
    .await;
    *receiver.lock().unwrap() = Arc::downgrade(&ctl.0);
    let id = item(&ctl, &board).await;
    assert!(
        ctl.run("bot1", TOOL, message("#1", "unset"), None)
            .await
            .text
            .contains("no_holder")
    );
    assign(&ctl, &id, 1, PATH, None);
    let mut world = bot_world(&ctl.bot_named("Ada").unwrap().folder);
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    crate::ports::apply_state(ctl.host.port(), 1, &world.to_string()).unwrap();
    assert_eq!(ctl.mailbox.dispatch("work1"), "d1");
    ctl.mailbox
        .post(Mail::new(
            "ask",
            "work1",
            "Worker",
            "bot1",
            MailKind::Question,
            "Which target?",
            ctl.now(),
        ))
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        ctl.run("bot1", TOOL, message("#1", "log"), None),
        ctl.run("bot1", TOOL, message(&id, "log"), None)
    );
    assert_eq!(a.text, b.text);
    assert!(
        !a.is_error && a.text.ends_with(": delivered."),
        "{}",
        a.text
    );
    assert_eq!(ctl.mailbox.current("work1").as_deref(), Some("d1"));
    assert!(ctl.mailbox.state("work1", "bot1").unwrap().waiting);
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, args)| command(args).is_some())
            .count(),
        1
    );
    let mut changed = message(&id, "log");
    changed["message"] = json!("different input");
    assert!(
        ctl.run("bot1", TOOL, changed, None)
            .await
            .text
            .contains("request_conflict")
    );
    drop(ctl);
    let (after, asked) = rig_files(
        world,
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    );
    let retry = after
        .run(
            "bot1",
            TOOL,
            message(&id, "log"),
            Some(CallId {
                id: "rpc".into(),
                resent: true,
                local_session: None,
            }),
        )
        .await;
    assert_eq!(retry.text, a.text);
    assert!(
        after
            .run(
                "bot1",
                TOOL,
                message(&id, "lost"),
                Some(CallId {
                    id: "lost-call".into(),
                    resent: true,
                    local_session: None,
                })
            )
            .await
            .is_error
    );
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(_, args)| command(args).is_some())
    );
}

#[tokio::test]
async fn item_mail_refuses_foreign_senders_and_rechecks_content_and_permissions_on_delivery() {
    let root = Scratch::new();
    let (ctl, asked, board) = ada_in(&root, &files(&root), Mails::default(), |_, args| {
        command(args).map(|cmd| json!({"success":true,"data":{"key":cmd["key"],"journaled":false}}))
    })
    .await;
    let id = item(&ctl, &board).await;
    assign(&ctl, &id, 1, PATH, None);
    let denied = ctl.run("send1", TOOL, message(&id, "log"), None).await;
    assert!(denied.is_error && !denied.text.contains(PATH));
    let result = ctl.run("bot1", TOOL, message("#1", "log"), None).await;
    assert!(
        !result.is_error && result.text.contains("accepted_pending_delivery"),
        "{}",
        result.text
    );
    let payload = asked
        .lock()
        .unwrap()
        .iter()
        .find_map(|(_, args)| command(args).cloned())
        .unwrap();
    let key = payload["key"].as_str().unwrap();
    let fingerprint = sha256_hex(payload["message"].as_str().unwrap().as_bytes());
    assert!(ctl.permits_item_mail(&id, 1, PATH, None, key, &fingerprint));
    assert!(!ctl.permits_item_mail(&id, 1, PATH, None, key, "changed"));
    assert!(!ctl.permits_item_mail(&id, 2, PATH, None, key, &fingerprint));
    assert!(!ctl.permits_item_mail(&id, 1, PATH, Some("another-device"), key, &fingerprint));
    assert!(!ctl.bots_state().to_string().contains(key));
    let mut world = bot_world(&ctl.bot_named("Ada").unwrap().folder);
    world["tabs"][3]["hidden"] = json!(true);
    crate::ports::apply_state(ctl.host.port(), 1, &world.to_string()).unwrap();
    assert!(!ctl.permits_item_mail(&id, 1, PATH, None, key, &fingerprint));
    ctl.redeliver_sends().await.unwrap();
    assert!(
        ctl.run("bot1", TOOL, message(&id, "log"), None)
            .await
            .text
            .contains("access_revoked")
    );
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, args)| command(args).is_some())
            .count(),
        1
    );
    // Same bot name, folder and saved path on another computer is not this board's sender.
    world["tabs"][1]["device"] = json!("other-device");
    crate::ports::apply_state(ctl.host.port(), 2, &world.to_string()).unwrap();
    let foreign = ctl.run("bot1", TOOL, message("#1", "other"), None).await;
    assert!(foreign.is_error && !foreign.text.contains(PATH));
}

#[tokio::test]
async fn disconnected_execution_host_mail_never_targets_the_replacement_even_at_the_same_path() {
    let root = Scratch::new();
    let files = files(&root);
    let (ctl, asked, board) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let id = item(&ctl, &board).await;
    let mut world = bot_world(&ctl.bot_named("Ada").unwrap().folder);
    world["devices"] = json!([{"id":"other","name":"other","state":"offline"}]);
    crate::ports::apply_state(ctl.host.port(), 1, &world.to_string()).unwrap();
    assign(&ctl, &id, 1, PATH, Some("other"));
    let queued = ctl.run("bot1", TOOL, message("#1", "old"), None).await;
    assert!(
        queued.text.contains("accepted_pending_delivery"),
        "{}",
        queued.text
    );
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(_, args)| command(args).is_some())
    );
    drop(ctl);
    let (after, asked) = rig_files(
        world,
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, args| {
            command(args)
                .map(|cmd| json!({"success":true,"data":{"key":cmd["key"],"journaled":true}}))
        }),
    );
    assign(&after, &id, 2, PATH, None);
    after.redeliver_sends().await.unwrap();
    let late = after.run("bot1", TOOL, message(&id, "old"), None).await;
    assert!(
        late.text.contains("generation 1") && late.text.contains("holder_changed"),
        "{}",
        late.text
    );
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(_, args)| command(args).is_some())
    );
    let new = after.run("bot1", TOOL, message(&id, "new"), None).await;
    assert!(new.text.contains("generation 2") && new.text.ends_with(": delivered."));
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, args)| command(args).is_some())
            .count(),
        1
    );
}

#[tokio::test]
async fn item_mail_does_not_send_or_defer_an_uncommitted_acceptance() {
    let root = Scratch::new();
    let (ctl, asked, board) = ada_in(&root, &files(&root), Mails::default(), |_, _| None).await;
    let id = item(&ctl, &board).await;
    assign(&ctl, &id, 1, PATH, None);
    ctl.items().set_fail_writes(true).unwrap();
    let result = ctl.run("bot1", TOOL, message(&id, "full"), None).await;
    assert!(result.is_error && result.text.contains("ENOSPC"));
    ctl.redeliver_sends().await.unwrap();
    assert!(ctl.items().get(&id).unwrap().mail.is_empty());
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(_, args)| command(args).is_some())
    );
}

#[tokio::test]
async fn an_old_receiver_never_gets_an_unfenced_prompt_and_other_boards_cannot_alias_its_number() {
    use crate::agentctl::journal::items::ItemRecord;
    let left = Scratch::new();
    let right = Scratch::new();
    let (a, _, bot_a) = ada_in(&left, &files(&left), Mails::default(), |_, _| None).await;
    let (b, asked, bot_b) = ada_in(&right, &files(&right), Mails::default(), |_, args| {
        command(args)
            .map(|_| json!({"success":false,"error":"Unknown command: agent_control_item_mail"}))
    })
    .await;
    for (ctl, board, prefix) in [(&a, &bot_a, "left"), (&b, &bot_b, "right")] {
        for n in 1..=9 {
            let row = ctl
                .items()
                .add(ItemRecord {
                    bot: board.to_owned(),
                    id: format!("{prefix}-{n}"),
                    title: "Same title".into(),
                    status: "working".into(),
                    session: "/s/bot.jsonl".into(),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(row.number, n);
        }
    }
    assign(&b, "right-9", 1, PATH, None);
    assert!(
        b.run("bot1", TOOL, message("left-9", "log"), None)
            .await
            .is_error
    );
    let not_here = a.run("bot1", TOOL, message("#9", "log"), None).await;
    assert!(not_here.is_error && not_here.text.contains("no_holder"));
    let old = b.run("bot1", TOOL, message("#9", "log"), None).await;
    assert!(old.text.contains("right-9") && old.text.contains("unsupported_receiver"));
    b.redeliver_sends().await.unwrap();
    let asked = asked.lock().unwrap();
    assert_eq!(
        asked
            .iter()
            .filter(|(_, args)| command(args).is_some())
            .count(),
        1
    );
    assert!(!asked.iter().any(|(_, args)| matches!(
        args["command"]["type"].as_str(),
        Some("prompt" | "agent_control_aside" | "agent_control_mail")
    )));
}

#[tokio::test]
async fn paired_delivery_reconciles_a_lost_reply_without_a_second_metered_command() {
    let root = Scratch::new();
    let stage = Arc::new(AtomicU64::new(0));
    let peer = stage.clone();
    let (ctl, asked, board) = ada_in(&root, &files(&root), Mails::default(), move |_, args| {
        let cmd = &args["command"];
        match cmd["type"].as_str()? {
            "agent_control_sent" => {
                let mark = &cmd["marks"][0];
                let at = peer.load(Ordering::SeqCst);
                Some(
                    json!({"success":true,"data":{"itemMail":mark,"matches":true,"queued":at == 1,
                    "journaled":if at == 2 { json!([mark]) } else { json!([]) }}}),
                )
            }
            "agent_control_item_mail" => {
                peer.store(1, Ordering::SeqCst);
                Some(json!({"success":false,"error":"lost response"}))
            }
            _ => None,
        }
    })
    .await;
    let id = item(&ctl, &board).await;
    let mut world = bot_world(&ctl.bot_named("Ada").unwrap().folder);
    world["devices"] = json!([{"id":"peer","name":"peer","state":"online"}]);
    world["tabs"][3]["device"] = json!("peer");
    crate::ports::apply_state(ctl.host.port(), 1, &world.to_string()).unwrap();
    assign(&ctl, &id, 1, PATH, Some("peer"));
    assert!(
        ctl.run("bot1", TOOL, message("#1", "sent"), None)
            .await
            .text
            .contains("accepted_pending_delivery")
    );
    ctl.redeliver_sends().await.unwrap();
    stage.store(2, Ordering::SeqCst);
    assert!(
        ctl.run("bot1", TOOL, message("#1", "sent"), None)
            .await
            .text
            .ends_with(": delivered.")
    );
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, args)| command(args).is_some())
            .count(),
        1
    );
}

#[tokio::test]
async fn a_revoked_assignment_cannot_restore_an_old_wait_on_a_new_tab() {
    let root = Scratch::new();
    let (ctl, _, board) = ada(&root, Mails::default(), |_, _| None).await;
    let id = item(&ctl, &board).await;
    assign(&ctl, &id, 1, PATH, None);
    let mut world = bot_world(&ctl.bot_named("Ada").unwrap().folder);
    world["parents"] = json!({"restored":{"callerTabId":"bot1"}});
    world["tabs"][3]["tabId"] = json!("restored");
    world["tabs"][3]["restored"] = json!(true);
    world["windowOf"]["restored"] = json!("w");
    crate::ports::apply_state(ctl.host.port(), 1, &world.to_string()).unwrap();
    ctl.mailbox
        .post(Mail::new(
            "ask",
            "restored",
            "Worker",
            "bot1",
            MailKind::Question,
            "Which target?",
            ctl.now(),
        ))
        .await
        .unwrap();
    let mut review = ctl.review("bot1").await.unwrap();
    assert_eq!(review["items"][0]["waiting"], true);
    let mut work = ctl.items().get(&id).unwrap().work.clone().unwrap();
    work.revoked = true;
    ctl.items().commit_work(&id, work).unwrap();
    ctl.refresh_review_waits("bot1", &mut review);
    assert!(review["items"][0].get("waiting").is_none());
    assert!(
        ctl.review("bot1").await.unwrap()["items"][0]
            .get("waiting")
            .is_none()
    );
}

#[tokio::test]
async fn a_released_unfinished_worker_leaves_working_and_wakes_its_bot_once_after_restart() {
    let root = Scratch::new();
    let files = files(&root);
    let (ctl, _, board) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let id = item(&ctl, &board).await;
    assign(&ctl, &id, 7, PATH, None);
    ctl.items()
        .change(&id, |row| row.status = "working".into())
        .unwrap();
    let mut state = bot_world(&ctl.bot_named("Ada").unwrap().folder);
    state["tabs"].as_array_mut().unwrap().pop();
    crate::ports::apply_state(ctl.host.port(), 1, &state.to_string()).unwrap();
    // Neither quitting nor closing a different finished tab proves the assigned worker exited.
    assert!(ctl.released("work1", None).is_none());
    let other = serde_json::from_value(json!({"path":"/s/finished.jsonl"})).unwrap();
    assert!(ctl.released("other", Some(&other)).is_none());
    ctl.bots_tick().await;
    assert!(
        ctl.items()
            .get(&id)
            .unwrap()
            .work
            .as_ref()
            .unwrap()
            .authorized()
    );
    assert_eq!(ctl.items().get(&id).unwrap().status, "working");
    // The older app confirmed exit but did not act on the orphaned item.
    ctl.items()
        .change(&id, |row| {
            let work = row.work.as_mut().unwrap();
            work.revoked = true;
            work.released = true;
        })
        .unwrap();
    ctl.host.port().close();
    drop(ctl);

    let (ctl, asked) = rig_files(
        state,
        Caps::default(),
        &files,
        bots_main(Mails::default(), |_, _| None),
    );
    for _ in 0..2 {
        ctl.bots_tick().await;
    }
    let store = ctl.items();
    let row = store.get(&id).unwrap();
    assert_eq!(row.status, "waiting");
    assert!(row.wait.is_some());
    assert_eq!(row.work.as_ref().unwrap().generation, 7);
    assert_eq!(
        row.events
            .iter()
            .filter(|e| e.state.as_deref() == Some("blocked"))
            .count(),
        1
    );
    let asked = asked.lock().unwrap();
    assert!(!asked.iter().any(|(q, _)| q == "spawn"));
    let mut alerts = asked
        .iter()
        .filter(|(q, a)| q == "mail" && a["details"]["kind"] == "blocked");
    let (_, mail) = alerts.next().unwrap();
    assert_eq!(mail["tabId"], "bot1");
    assert_eq!(mail["delivery"]["triggerTurn"], true);
    assert!(alerts.next().is_none());
}

#[tokio::test]
async fn confirmed_worker_exit_never_overrides_an_owner_wait_with_the_same_reason() {
    let root = Scratch::new();
    let (ctl, _, board) = ada_in(&root, &files(&root), Mails::default(), |_, _| None).await;
    let id = item(&ctl, &board).await;
    let reason = super::super::items::WORKER_CLOSED;
    ctl.items_change(
        Value::Null,
        json!({"action":"item","id":id,"status":"waiting","wait":reason}),
    )
    .await
    .unwrap();
    assign(&ctl, &id, 2, PATH, None);
    let caller = &ctl.host.state().tabs[1];
    assert!(ctl.link_opened(caller, &id, "work1").unwrap());
    let store = ctl.items();
    let row = store.get(&id).unwrap();
    assert_eq!(row.status, "waiting");
    assert_eq!(row.wait.as_ref().unwrap().text, reason);
}

#[tokio::test]
async fn confirmed_worker_exit_waits_for_a_new_assignment_and_honors_delivered_results() {
    let root = Scratch::new();
    let (ctl, _, board) = ada_in(&root, &files(&root), Mails::default(), |_, _| None).await;
    let id = item(&ctl, &board).await;
    let mut state = bot_world(&ctl.bot_named("Ada").unwrap().folder);
    state["tabs"].as_array_mut().unwrap().pop();
    crate::ports::apply_state(ctl.host.port(), 1, &state.to_string()).unwrap();
    let caller = &ctl.host.state().tabs[1];
    assign(&ctl, &id, 1, PATH, None);
    assert!(ctl.link_opened(caller, &id, "work1").unwrap());
    let release = serde_json::from_value(json!({"path":PATH})).unwrap();
    ctl.released("work1", Some(&release))
        .unwrap()
        .await
        .unwrap();
    ctl.recover_released_workers().unwrap();
    ctl.worker_resume_failed(PATH, 1.0, "late failure").unwrap();
    let row = ctl.items().get(&id).unwrap().clone();
    assert_eq!(row.status, "waiting");
    assert_eq!(row.events.iter().filter(|e| e.kind == "worker").count(), 1);

    let next = "/s/new.jsonl";
    assign(&ctl, &id, 2, next, None);
    assert!(ctl.link_opened(caller, &id, "work1").unwrap());
    ctl.items()
        .change(&id, |row| {
            assert_eq!(row.status, "working");
            assert!(row.wait.is_none());
            let done = row.event("today", "bot", "worker", Some("finished"));
            done.link = Some(next.into());
            done.state = Some("done".into());
            for _ in 0..55 {
                row.event("today", "owner", "commented", Some("review"));
            }
            row.work.as_mut().unwrap().revoked = true;
        })
        .unwrap();
    ctl.release_revoked_worker(&id, 1);
    assert!(
        !ctl.items()
            .get(&id)
            .unwrap()
            .work
            .as_ref()
            .unwrap()
            .released
    );
    ctl.release_revoked_worker(&id, 2);
    ctl.recover_released_workers().unwrap();
    assert_eq!(ctl.items().get(&id).unwrap().bot_status(), "review");
}

#[tokio::test]
async fn a_failed_restored_worker_wakes_a_missing_home_once_after_retries_end() {
    let root = Scratch::new();
    let files = files(&root);
    let (before, _, board) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let id = item(&before, &board).await;
    assign(&before, &id, 1, PATH, None);
    before
        .items()
        .change(&id, |row| row.status = "working".into())
        .unwrap();
    let mut world = bot_world(&before.bot_named("Ada").unwrap().folder);
    before.host.port().close();
    drop(before);
    let home = world["tabs"].as_array_mut().unwrap().remove(1);
    world["tabs"][2] = tab(
        "work2",
        json!({
            "agentWorker":true, "sessionPath":PATH, "formerIds":["work1"],
            "openedBySession":"/s/bot.jsonl", "resuming":true,
            "lastRun":{"id":12,"stopReason":"error","errorMessage":"turn/start rejected"}
        }),
    );
    let now = Arc::new(AtomicU64::new(1_000));
    let clock = now.clone();
    let (ctl, asked) = rig_files_at(
        world.clone(),
        Caps::default(),
        &files,
        Arc::new(move || clock.load(Ordering::Relaxed) as f64),
        bots_main(Mails::default(), |_, _| None),
    );
    let alerts = || {
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(q, a)| q == "mail" && a["details"]["kind"] == "blocked")
            .count()
    };
    for step in 1..=3 {
        world["tabs"][2]["resuming"] = json!(step == 1);
        world["tabs"][2]["scheduledRetry"] = if step == 2 {
            json!({"at": 60_000, "attempt":1})
        } else {
            Value::Null
        };
        crate::ports::apply_state(ctl.host.port(), step, &world.to_string()).unwrap();
        ctl.bots_tick().await;
        assert_eq!(alerts(), 0);
        now.fetch_add(6_000, Ordering::Relaxed);
        ctl.bots_tick().await;
        assert_eq!(alerts(), usize::from(step == 3));
    }
    // Once the opener comes back, the regular watcher sees the same failure.
    world["tabs"][2]["autoClosable"] = json!(true);
    world["tabs"].as_array_mut().unwrap().push(home);
    world["parents"] = json!({"work2":{"callerTabId":"bot1"}});
    crate::ports::apply_state(ctl.host.port(), 4, &world.to_string()).unwrap();
    let state = ctl.host.state();
    for _ in 0..2 {
        ctl.watch_child(&state.tabs[3], &state.tabs[2], true).await;
        now.fetch_add(6_000, Ordering::Relaxed);
    }
    assert_eq!(alerts(), 1);
    assert!(
        ctl.items()
            .get(&id)
            .unwrap()
            .work
            .as_ref()
            .unwrap()
            .authorized()
    );
    assert_eq!(ctl.items().get(&id).unwrap().bot_status(), "waiting");
    // Closing that already failed worker must not alert again.
    world["tabs"].as_array_mut().unwrap().remove(2);
    crate::ports::apply_state(ctl.host.port(), 5, &world.to_string()).unwrap();
    let release = serde_json::from_value(json!({"path":PATH,"formerIds":["work1"]})).unwrap();
    ctl.released("work2", Some(&release))
        .unwrap()
        .await
        .unwrap();
    ctl.recover_released_workers().unwrap();
    ctl.deliver_item_mail("/s/bot.jsonl").await;
    assert_eq!(ctl.items().get(&id).unwrap().status, "waiting");
    assert_eq!(alerts(), 1);
}

#[tokio::test]
async fn a_pending_resume_failure_can_wake_a_closed_bot_on_the_next_pass() {
    let root = Scratch::new();
    let (ctl, asked, board) = ada_in(&root, &files(&root), Mails::default(), |_, _| None).await;
    let id = item(&ctl, &board).await;
    assign(&ctl, &id, 1, PATH, None);
    let mut state = bot_world(&ctl.bot_named("Ada").unwrap().folder);
    state["tabs"]
        .as_array_mut()
        .unwrap()
        .retain(|tab| tab["tabId"] != "bot1");
    crate::ports::apply_state(ctl.host.port(), 1, &state.to_string()).unwrap();
    // Simulate a quit between saving the failure and handing it to the chat.
    let mail = Mail::new(
        "resume-1",
        "momo",
        "Momo",
        "",
        MailKind::Blocked,
        "interrupted",
        1.0,
    );
    ctl.items()
        .commit_owner_scoped(
            vec![],
            None,
            None,
            &[("/s/bot.jsonl".into(), mail)],
            &[],
            &[],
        )
        .unwrap();
    ctl.deliver_item_mail("/s/bot.jsonl").await;
    ctl.deliver_item_mail("/s/bot.jsonl").await;
    assert!(ctl.items().pending_mail().unwrap().is_empty());
    let asked = asked.lock().unwrap();
    assert_eq!(
        asked
            .iter()
            .filter(|(q, a)| q == "mail" && a["details"]["id"] == "resume-1")
            .count(),
        1
    );
}

#[tokio::test]
async fn resume_failure_reaches_the_assigning_chat_once_and_ignores_a_replaced_worker() {
    let root = Scratch::new();
    let (ctl, asked, board) = ada_in(&root, &files(&root), Mails::default(), |_, _| None).await;
    let id = item(&ctl, &board).await;
    assign(&ctl, &id, 7, PATH, None);
    ctl.items()
        .change(&id, |row| row.status = "working".into())
        .unwrap();
    for _ in 0..2 {
        ctl.worker_resume_failed(PATH, 1.0, "The worker branch is missing.")
            .unwrap();
        ctl.deliver_item_mail("/s/bot.jsonl").await;
    }
    assert!(ctl.items().pending_mail().unwrap().is_empty());
    ctl.items()
        .change(&id, |row| {
            let done = row.event(
                "2026-12-13T00:00:00.000Z",
                "bot",
                "worker",
                Some("finished"),
            );
            done.state = Some("done".into());
            done.link = Some(PATH.into());
        })
        .unwrap();
    ctl.worker_resume_failed(PATH, 2.0, "Already completed")
        .unwrap();
    ctl.deliver_item_mail("/s/bot.jsonl").await;
    assign(&ctl, &id, 8, "/s/other.jsonl", None);
    ctl.worker_resume_failed(PATH, 2.0, "Stale marker").unwrap();
    ctl.deliver_item_mail("/s/bot.jsonl").await;
    let store = ctl.items();
    let row = store.get(&id).unwrap();
    assert!(row.work.as_ref().unwrap().authorized());
    let reports = row
        .events
        .iter()
        .filter(|e| e.state.as_deref() == Some("blocked"))
        .collect::<Vec<_>>();
    assert_eq!(reports.len(), 1);
    let asked = asked.lock().unwrap();
    let messages = asked
        .iter()
        .filter(|(q, args)| q == "mail" && args["details"]["kind"] == "blocked")
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 1);
    let (_, args) = messages[0];
    assert_eq!(args["tabId"], "bot1");
    assert_eq!(args["details"]["itemSession"], "/s/bot.jsonl");
    assert_eq!(args["details"]["id"], json!(reports[0].report));
    assert_eq!(args["delivery"]["triggerTurn"], true);
    let text = args["details"]["text"].as_str().unwrap();
    assert!(
        text.contains("#1") && text.contains("unfinished") && text.contains("branch is missing")
    );
}

#[tokio::test]
async fn resume_failure_preserves_owner_holds() {
    for (status, paused) in [("working", true), ("needs_you", false), ("waiting", false)] {
        let root = Scratch::new();
        let (ctl, asked, board) = ada_in(&root, &files(&root), Mails::default(), |_, _| None).await;
        let id = item(&ctl, &board).await;
        assign(&ctl, &id, 7, PATH, None);
        ctl.bots().change(&board, |b| b.paused = paused).unwrap();
        ctl.items()
            .change(&id, |row| row.status = status.into())
            .unwrap();
        ctl.worker_resume_failed(PATH, 1.0, "Unavailable").unwrap();
        ctl.deliver_item_mail("/s/bot.jsonl").await;
        assert_eq!(ctl.items().get(&id).unwrap().bot_status(), status);
        assert!(
            !asked
                .lock()
                .unwrap()
                .iter()
                .any(|(q, a)| q == "mail" && a["details"]["kind"] == "blocked")
        );
    }
}

#[tokio::test]
async fn terminal_worker_failure_with_live_home_settles_once_after_retries() {
    let root = Scratch::new();
    let files = files(&root);
    let (before, _, board) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let id = item(&before, &board).await;
    assign(&before, &id, 1, PATH, None);
    before
        .items()
        .change(&id, |row| row.status = "working".into())
        .unwrap();
    let mut world = bot_world(&before.bot_named("Ada").unwrap().folder);
    before.host.port().close();
    drop(before);
    world["tabs"][3]["autoClosable"] = true.into();
    world["tabs"][3]["agentWorker"] = true.into();
    world["tabs"][3]["lastRun"] =
        json!({"id":4, "stopReason":"error", "errorMessage":"turn rejected"});
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    let now = Arc::new(AtomicU64::new(1_000));
    let clock = now.clone();
    let (ctl, asked) = rig_files_at(
        world.clone(),
        Caps::default(),
        &files,
        Arc::new(move || clock.load(Ordering::Relaxed) as f64),
        bots_main(Mails::default(), |_, _| None),
    );
    for step in 1..=4 {
        world["tabs"][3]["scheduledRetry"] = if step == 1 {
            json!({"at":60_000,"attempt":1})
        } else {
            Value::Null
        };
        crate::ports::apply_state(ctl.host.port(), step, &world.to_string()).unwrap();
        let state = ctl.host.state();
        ctl.watch_child(&state.tabs[1], &state.tabs[3], true).await;
        ctl.bots_tick().await;
        ctl.deliver_item_mail("/s/bot.jsonl").await;
        assert_eq!(
            ctl.items().get(&id).unwrap().bot_status(),
            if step < 3 { "working" } else { "waiting" }
        );
        now.fetch_add(6_000, Ordering::Relaxed);
    }
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(q, a)| q == "mail" && a["delivery"]["triggerTurn"] == true)
            .count(),
        1
    );
}
