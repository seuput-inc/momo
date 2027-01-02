//! Wave 2 of the harness port (wait for a review, and carry on after an interruption): a predecessor on an item, the
//! owner's answers reaching the bot's chat once, a late result after the owner stopped the work, and a usage-limit
//! wait across a restart.

use super::*;
use crate::relock::Relock;

type Receiver = Arc<Mutex<Option<AgentControl>>>;

/// A fake main whose `spawn` opens `work1` for an item open (accepting the reserved open as main does) and whose
/// worker bridge fences item work; `fail_mail` turns the bridge's mail answers into a dropped link while set.
fn opener(
    receiver: Receiver,
    fail_mail: Arc<std::sync::atomic::AtomicBool>,
) -> impl Fn(&str, &Value) -> Option<Value> + Send + 'static {
    move |method, args| match method {
        "spawn" => {
            let service = receiver.lock().unwrap().clone().unwrap();
            let effect: super::super::super::types::ItemOpen =
                serde_json::from_value(args["request"]["itemOpen"].clone()).unwrap();
            service
                .accept_item_open("bot1", &effect, "work1")
                .unwrap()
                .then(|| json!({ "tabId": "work1" }))
                .or(Some(json!({ "tabId": "work1" })))
        }
        "command" if args["command"]["type"] == "agent_control_worker" => {
            Some(json!({ "success": true, "data": { "itemFence": 1 } }))
        }
        "mail" if fail_mail.load(Ordering::SeqCst) => Some(Value::Null),
        _ => None,
    }
}

/// Drops `control` once no background pass still holds it (a bot pass it started may be mid-await), as a quit does.
async fn quit(control: AgentControl) {
    for _ in 0..10_000 {
        if Arc::strong_count(&control.0) == 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    drop(control);
}

fn count(asked: &Asked, method: &str, command: Option<&str>) -> usize {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, args)| m == method && command.is_none_or(|c| args["command"]["type"] == c))
        .count()
}

async fn add(control: &AgentControl, title: &str, after: Option<&str>) -> String {
    let mut args = json!({ "action": "add", "title": title });
    if let Some(after) = after {
        args["after"] = json!(after);
    }
    let out = control.run("bot1", "momo_item", args, None).await;
    assert!(!out.is_error, "{}", out.text);
    let bot = control.bot_named("Ada").unwrap().id;
    let store = control.items();
    store
        .visible(control.now())
        .filter(|item| item.bot == bot && item.title == title)
        .map(|item| item.id.clone())
        .next()
        .unwrap()
}

fn open(id: &str, call: &str) -> (Value, Option<crate::agentctl::service::CallId>) {
    (
        json!({ "item": id, "worktree": false, "message": "Do it." }),
        Some(crate::agentctl::service::CallId {
            id: call.into(),
            resent: false,
            local_session: None,
        }),
    )
}

#[tokio::test]
async fn a_later_item_starts_only_once_its_predecessor_is_done_and_then_once() {
    let root = Scratch::new();
    let mails = Mails::default();
    let receiver = Receiver::default();
    let (control, asked, _) = ada(
        &root,
        mails.clone(),
        opener(receiver.clone(), Arc::default()),
    )
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let review = add(&control, "Review the change", None).await;
    let deploy = add(&control, "Deploy it", Some("1")).await;
    assert_eq!(
        control.items().get(&deploy).unwrap().after.as_deref(),
        Some(review.as_str())
    );
    // Items can't wait on each other.
    let cycle = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "set", "item": "1", "after": "2" }),
            None,
        )
        .await;
    assert!(
        cycle.is_error && cycle.text.contains("wait on each other"),
        "{}",
        cycle.text
    );

    // Refused while the predecessor is not done: no tab, no message.
    let (args, call) = open(&deploy, "early");
    let early = control.run("bot1", "momo_session_open", args, call).await;
    assert!(
        early.is_error && early.text.contains("waits for #1"),
        "{}",
        early.text
    );
    assert_eq!(count(&asked, "spawn", None), 0);
    assert!(control.items().get(&deploy).unwrap().work.is_none());

    // The predecessor is done: the later item's chat hears so once, and two starts at once make one worker.
    let done = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "done", "item": "1", "note": "approved" }),
            None,
        )
        .await;
    assert!(!done.is_error, "{}", done.text);
    assert!(done.text.contains("Ready: #2 ·"), "{}", done.text);
    assert_eq!(
        delivered(&mails, &format!("item-ready-{deploy}-{review}")),
        1
    );
    // Re-review W2-1: the bot's chat is idle (`get_state` says not streaming), and the notice starts a turn there. The
    // receiving bridge (`agent_control.mail`, pinned by bridge-agent-mail.test.ts) starts one on an idle session only
    // for a report with `triggerTurn` or delivered as an aside; a plain note is shown and starts nothing, so the
    // successor would wait for the owner's next message.
    let handed: Vec<Value> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, args)| {
            method == "mail" && args["details"]["id"] == format!("item-ready-{deploy}-{review}")
        })
        .map(|(_, args)| args.clone())
        .collect();
    assert_eq!(handed.len(), 1, "{handed:?}");
    assert_eq!(handed[0]["tabId"], "bot1");
    let idle_turn =
        |delivery: &Value| delivery["triggerTurn"] == true || delivery["deliverAs"] == "aside";
    assert!(idle_turn(&handed[0]["delivery"]), "{handed:?}");
    assert_eq!(handed[0]["delivery"]["triggerTurn"], true);
    let (a_args, a_call) = open(&deploy, "start-a");
    let (b_args, b_call) = open(&deploy, "start-b");
    let (a, b) = tokio::join!(
        control.run("bot1", "momo_session_open", a_args, a_call),
        control.run("bot1", "momo_session_open", b_args, b_call)
    );
    // The second start finds the first one's worker and answers its receipt.
    for started in [&a, &b] {
        assert!(started.text.contains("generation 1"), "{}", started.text);
    }
    assert_eq!(count(&asked, "spawn", None), 1);
    assert_eq!(count(&asked, "command", Some("prompt")), 1);
    let work = control.items().get(&deploy).unwrap().work.clone().unwrap();
    assert_eq!(work.generation, 1);
    // A repeated done of the predecessor is no second notice.
    control
        .bots_command(json!({ "action": "item", "id": review, "status": "done" }))
        .await
        .unwrap();
    assert_eq!(
        delivered(&mails, &format!("item-ready-{deploy}-{review}")),
        1
    );
}

#[tokio::test]
async fn successors_freed_together_wake_their_bot_in_one_mail_held_while_the_host_is_full() {
    use crate::agentctl::resources::HostWorkerBudget;
    use crate::agentctl::service::sessions::queue::{kick, set_test_budget};
    let root = Scratch::new();
    let mails = Mails::default();
    let receiver = Receiver::default();
    let (control, asked, _) = ada(
        &root,
        mails.clone(),
        opener(receiver.clone(), Arc::default()),
    )
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let review = add(&control, "Review the change", None).await;
    let docs = add(&control, "Write the docs", Some("1")).await;
    let ship = add(&control, "Ship it", Some("1")).await;
    let mut pairs = [format!("{docs}-{review}"), format!("{ship}-{review}")];
    pairs.sort();
    let id = format!("item-ready-{}", pairs.join("-"));

    // Every worker slot of the computer is taken: the wake waits instead of a turn per item.
    let full = HostWorkerBudget {
        active: 3,
        code: 3,
        light: 4,
        pressure: momo_checks::heavy::MemoryPressure::Normal,
        available_bytes: 1 << 30,
        total_bytes: 16 << 30,
    };
    set_test_budget(Some(full));
    let done = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "done", "item": "1" }),
            None,
        )
        .await;
    assert!(!done.is_error, "{}", done.text);
    tokio::task::yield_now().await;
    assert_eq!(delivered(&mails, &id), 0);

    // A slot frees: one mail names both items and the host's room.
    set_test_budget(Some(HostWorkerBudget { active: 1, ..full }));
    kick();
    for _ in 0..500 {
        if delivered(&mails, &id) > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    set_test_budget(None);
    assert_eq!(delivered(&mails, &id), 1);
    let handed: Vec<String> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, args)| method == "mail" && args["details"]["id"] == id)
        .map(|(_, args)| args.to_string())
        .collect();
    assert_eq!(handed.len(), 1, "{handed:?}");
    for want in [
        "#2",
        "#3",
        "Write the docs",
        "Ship it",
        "1/3 worker slots",
        "2 free",
    ] {
        assert!(handed[0].contains(want), "{want}: {}", handed[0]);
    }
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .all(|(method, args)| method != "mail"
                || !args["details"]["id"]
                    .as_str()
                    .is_some_and(|known| known.starts_with("item-ready-") && known != id)),
        "one mail for the bot, not one per item"
    );
}

/// An item of Ada's with an open question, and the question's id.
async fn asking(control: &AgentControl) -> (String, u64) {
    let id = add(control, "Ship it?", None).await;
    let out = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "set", "item": id, "ask": "Approve the release?", "options": ["Approve", "Reject"] }),
            None,
        )
        .await;
    assert!(!out.is_error, "{}", out.text);
    let question = control
        .items()
        .get(&id)
        .unwrap()
        .question
        .clone()
        .unwrap()
        .id;
    (id, question)
}

fn answer(id: &str, question: u64, choice: u64, request: &str) -> Value {
    json!({ "action": "item", "id": id, "answer": { "question": question, "choice": choice }, "requestId": request })
}

#[tokio::test]
async fn an_owner_question_survives_a_chat_switch_and_only_the_new_chat_gets_the_answer() {
    let root = Scratch::new();
    let next = root.0.join("continued.jsonl").display().to_string();
    let target = next.clone();
    let mails = Mails::default();
    let (control, asked, _) = ada(&root, mails.clone(), move |method, args| {
        (method == "reach" && args["sessionPath"] == target).then(|| json!("bot2"))
    })
    .await;
    let (id, question) = asking(&control).await;
    let feed = || control.items_query(json!({"protocol":2, "action":"itemsFeed", "device":null}));
    let before = feed().await.unwrap();
    let open = before["open"].as_array().unwrap();
    assert_eq!(open.len(), 1);
    let row = &open[0];
    assert_eq!(row["id"], id);
    assert_eq!(row["status"], "needs_you");
    assert_eq!(row["question"]["id"], question);
    assert_eq!(row["question"]["text"], "Approve the release?");
    assert_eq!(row["question"]["options"], json!(["Approve", "Reject"]));

    // The original tab now holds a different conversation of the same bot.
    let folder = control.bot_named("Ada").unwrap().folder;
    let old = row["session"].as_str().unwrap();
    assert_eq!(
        control.switched_home(&folder, old, &next, None).as_deref(),
        Some(next.as_str())
    );
    let mut world = bot_world(&folder);
    world["tabs"][1]["sessionPath"] = json!("/s/other.jsonl");
    world["tabs"].as_array_mut().unwrap().push(tab(
        "bot2",
        json!({"title":"Ada continued", "cwd":folder, "sessionPath":next}),
    ));
    world["windowOf"]["bot2"] = json!("w");
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    control.observe_bots();
    let after = feed().await.unwrap();
    let open = after["open"].as_array().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["id"], id);
    assert_eq!(open[0]["session"], next);
    assert_eq!(open[0]["status"], "needs_you");
    assert_eq!(open[0]["question"], row["question"]);

    // Retry the answer from the original card. Count every handoff, even a duplicate.
    let reply = answer(&id, question, 0, "approve");
    for _ in 0..2 {
        assert_eq!(
            control
                .items_change(Value::Null, reply.clone())
                .await
                .unwrap(),
            json!({})
        );
    }
    let answered = feed().await.unwrap();
    let item = &answered["open"][0];
    assert_eq!(item["status"], "working");
    assert!(item.get("question").is_none());
    let mail = format!("item-{id}-v{}", item["version"]);
    settled_pass(&control).await;
    assert_eq!(delivered(&mails, &mail), 1);
    let calls = asked.lock().unwrap();
    let mut sent = calls.iter().filter(|(method, _)| method == "mail");
    let (_, args) = sent.next().unwrap();
    assert_eq!(args["tabId"], "bot2");
    assert_eq!(args["details"]["itemSession"], next);
    assert_eq!(args["details"]["id"], mail);
    assert!(
        args["content"]
            .as_str()
            .unwrap()
            .contains("The owner answered: Approve")
    );
    assert!(sent.next().is_none());
}

#[tokio::test]
async fn two_answers_at_once_settle_one_and_a_restart_before_delivery_hands_it_over_once() {
    let root = Scratch::new();
    let files = kept_files(&root);
    let mails = Mails::default();
    let fail_mail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let receiver = Receiver::default();
    let (control, _, _) = ada_in(
        &root,
        &files,
        mails.clone(),
        opener(receiver.clone(), fail_mail.clone()),
    )
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let (id, question) = asking(&control).await;

    // Approve and Reject arrive together (two windows, the phone): one answers, the other is refused.
    fail_mail.store(true, Ordering::SeqCst);
    let (approve, reject) = tokio::join!(
        control.bots_command(answer(&id, question, 0, "approve")),
        control.bots_command(answer(&id, question, 1, "reject"))
    );
    let refused: Vec<bool> = [approve.unwrap(), reject.unwrap()]
        .iter()
        .map(|state| state["refused"] == json!("question_changed"))
        .collect();
    assert_eq!(refused.iter().filter(|r| **r).count(), 1, "{refused:?}");
    let item = control.items().get(&id).cloned().unwrap();
    let answers: Vec<_> = item
        .events
        .iter()
        .filter(|event| event.kind == "answered")
        .collect();
    assert_eq!(answers.len(), 1);
    assert_eq!(item.status, "working");
    let key = format!("item-{id}-v{}", item.version);
    // The bot's chat dropped the link: nothing was delivered, the answer waits in the store.
    assert_eq!(delivered(&mails, &key), 0);
    receiver.lock().unwrap().take();
    quit(control).await;

    // The app restarts between the answer and its delivery: the next pass hands it over once.
    fail_mail.store(false, Ordering::SeqCst);
    let (control, _) = rig_files(
        bot_world(&root.0.join("Ada").to_string_lossy()),
        Caps::default(),
        &files,
        bots_main(mails.clone(), opener(receiver.clone(), fail_mail.clone())),
    );
    *receiver.lock().unwrap() = Some(control.clone());
    control.bots_tick().await;
    control.bots_tick().await;
    assert_eq!(delivered(&mails, &key), 1);
    // A resend of either request reads its outcome and answers nothing again.
    let again = control
        .bots_command(answer(&id, question, 1, "reject"))
        .await
        .unwrap();
    let after = control.items().get(&id).cloned().unwrap();
    assert_eq!(after.version, item.version, "{again}");
    assert_eq!(delivered(&mails, &key), 1);
}

#[tokio::test]
async fn a_late_result_after_the_owner_stopped_the_item_leaves_it_stopped() {
    let root = Scratch::new();
    let receiver = Receiver::default();
    let (control, _, _) = ada(
        &root,
        Mails::default(),
        opener(receiver.clone(), Arc::default()),
    )
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let id = add(&control, "Long job", None).await;
    let (args, call) = open(&id, "go");
    let opened = control.run("bot1", "momo_session_open", args, call).await;
    assert!(!opened.is_error, "{}", opened.text);
    let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
    world["parents"] = json!({ "work1": { "callerTabId": "bot1" } });
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    control
        .bots_command(json!({"action":"item","id":id,"comment":"Still working?"}))
        .await
        .unwrap();
    let saved = control.items().get(&id).unwrap().work.clone().unwrap();
    assert_eq!(saved.session.as_deref(), Some("/s/work.jsonl"));
    // The owner stops it.
    control
        .bots_command(
            json!({ "action": "item", "id": id, "status": "canceled", "note": "not needed" }),
        )
        .await
        .unwrap();
    // A result already on the wire reaches the core after revocation.
    let late = control
        .run(
            "work1",
            "momo_report",
            json!({ "kind": "done", "text": "Finished the long job." }),
            None,
        )
        .await;
    assert!(
        late.is_error && late.text.contains("revoked"),
        "{}",
        late.text
    );
    let probe = control.run("work1", "momo_sessions", json!({}), None).await;
    assert!(
        probe.is_error && probe.text.contains("revoked"),
        "{}",
        probe.text
    );
    let item = control.items().get(&id).cloned().unwrap();
    assert_eq!(item.status, "canceled");
    assert!(
        !item.events.iter().any(|event| event.kind == "worker"),
        "{:?}",
        item.events
    );
    // Reopening the board item cannot revive the worker or silently start another generation.
    control
        .bots_command(json!({"action":"item","id":id,"status":"planned"}))
        .await
        .unwrap();
    let reopened = control.run("work1", "momo_sessions", json!({}), None).await;
    assert!(reopened.is_error && reopened.text.contains("revoked"));
    let (args, call) = open("#1", "next");
    let blocked = control.run("bot1", "momo_session_open", args, call).await;
    assert!(
        blocked.is_error && blocked.text.contains("waiting for worker termination"),
        "{}",
        blocked.text
    );
    assert_eq!(
        control
            .items()
            .get(&id)
            .unwrap()
            .work
            .as_ref()
            .unwrap()
            .generation,
        1
    );
}

async fn prior_worker(root: &Scratch, tag: Option<&str>) -> (AgentControl, Asked, String) {
    let receiver = Receiver::default();
    let opener = opener(receiver.clone(), Arc::default());
    let (control, asked, _) = ada(root, Mails::default(), move |method, args| {
        if method == "endWorkerProcesses" {
            return Some(json!(true));
        }
        opener(method, args)
    })
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let id = add(&control, "Replace this worker", None).await;
    let work = serde_json::from_value(json!({
        "generation":1,"requestedBy":"/s/bot.jsonl","acceptedTab":"old-worker","session":"/s/old.jsonl",
        "effectKey":"old-effect","processTag":tag
    })).unwrap();
    control.items().commit_work(&id, work).unwrap();
    (control, asked, id)
}

async fn assert_reassigned(control: &AgentControl, asked: &Asked, id: &str) {
    let (args, call) = open("#1", "replacement");
    let result = control.run("bot1", "momo_session_open", args, call).await;
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(
        control
            .items()
            .get(id)
            .unwrap()
            .work
            .as_ref()
            .unwrap()
            .generation,
        2
    );
    assert_eq!(count(asked, "spawn", None), 1);
}

#[tokio::test]
async fn cancelling_a_sleeping_worker_reassigns_on_the_first_request_using_its_saved_tag() {
    let root = Scratch::new();
    let tag = crate::hex(&[115; 16]);
    let (control, asked, id) = prior_worker(&root, Some(&tag)).await;
    // Normal host setup registers the journal owner before opening a lane. Do the same for this test port.
    use crate::agentctl::service::INSTANCES;
    let port = control.host.port().id();
    INSTANCES.relock().insert(port, control.clone());
    crate::sidecar::tests::with_sleeping_item_worker(
        &root.0.join("items.json"),
        None,
        async |lane| {
            let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
            world["tabs"].as_array_mut().unwrap().push(tab(
                "old-worker",
                json!({
                    "sessionPath":"/s/old.jsonl","laneTab":lane,"status":"asleep"
                }),
            ));
            crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
            for status in ["canceled", "planned"] {
                control
                    .bots_command(json!({"action":"item","id":id,"status":status}))
                    .await
                    .unwrap();
            }
            assert_reassigned(&control, &asked, &id).await;
            assert!(
                asked
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(method, args)| method == "endWorkerProcesses" && args["tag"] == tag)
            );
        },
    )
    .await;
    INSTANCES.relock().remove(&port);
    control.host.port().close();
}

#[tokio::test]
async fn restarted_native_worker_with_new_tab_and_tag_releases_the_persisted_generation() {
    use crate::agentctl::service::INSTANCES;
    let root = Scratch::new();
    let saved = crate::hex(&[119; 16]);
    let current = crate::hex(&[120; 16]);
    let session = "direct:716f3645-cf90-4eff-a41b-19f001fea8fa";
    let files = Files {
        bots: Some(root.0.join("bots.json")),
        ..bot_files(&root)
    };
    let (original, _, _) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let id = add(&original, "Restored worker", None).await;
    let work = serde_json::from_value(json!({"generation":1,"requestedBy":"/s/bot.jsonl",
        "acceptedTab":"old-worker","session":session,"effectKey":"before-restart","processTag":saved})).unwrap();
    original.items().commit_work(&id, work).unwrap();
    original.host.port().close();
    quit(original).await;

    let receiver = Receiver::default();
    let opening = opener(receiver.clone(), Arc::default());
    let (control, asked) = rig_files(
        bot_world(&root.0.join("Ada").to_string_lossy()),
        Caps::default(),
        &files,
        bots_main(Mails::default(), move |method, args| {
            if method == "endWorkerProcesses" {
                return Some(json!(true));
            }
            opening(method, args)
        }),
    );
    *receiver.lock().unwrap() = Some(control.clone());
    let port = control.host.port().id();
    INSTANCES.relock().insert(port, control.clone());
    crate::sidecar::tests::with_sleeping_item_worker(
        &root.0.join("items.json"),
        Some((session, &current)),
        async |lane| {
            let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
            world["tabs"].as_array_mut().unwrap().push(tab(
                "restored-worker",
                json!({
                    "sessionPath":session, "laneTab":lane, "processTag":current, "status":"asleep",
                    "backend":{"kind":"direct_api","provider":"open_ai_compatible"}
                }),
            ));
            crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
            for status in ["canceled", "planned"] {
                control
                    .bots_command(json!({"action":"item","id":id,"status":status}))
                    .await
                    .unwrap();
            }
            assert_reassigned(&control, &asked, &id).await;
            assert!(
                asked
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(method, args)| method == "endWorkerProcesses" && args["tag"] == current)
            );
        },
    )
    .await;
    INSTANCES.relock().remove(&port);
    control.host.port().close();
}

#[tokio::test]
async fn a_restored_sleeping_tab_that_has_never_opened_its_lane_can_be_reassigned() {
    let root = Scratch::new();
    let (control, asked, id) = prior_worker(&root, None).await;
    let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
    world["tabs"].as_array_mut().unwrap().push(tab(
        "old-worker",
        json!({
            "sessionPath":"/s/old.jsonl","laneTab":"not-started","status":"asleep"
        }),
    ));
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    for status in ["canceled", "planned"] {
        control
            .bots_command(json!({"action":"item","id":id,"status":status}))
            .await
            .unwrap();
    }
    assert_reassigned(&control, &asked, &id).await;
    control.host.port().close();
}

#[tokio::test]
async fn a_legacy_worker_close_without_a_tag_releases_after_the_host_confirms_exit() {
    let root = Scratch::new();
    let (control, asked, id) = prior_worker(&root, None).await;
    let release = serde_json::from_value(json!({"path":"/s/old.jsonl"})).unwrap();
    let closed = control.released("old-worker", Some(&release)).unwrap();
    // A bot pass can run before the spawned close task even starts.
    control.reconcile_worker_exits(None).await;
    closed.await.unwrap();
    assert!(
        control
            .items()
            .get(&id)
            .unwrap()
            .work
            .as_ref()
            .unwrap()
            .released
    );
    assert_eq!(count(&asked, "exited", None), 1);
    assert!(asked.lock().unwrap().iter().any(|(method, args)| {
        method == "exited" && args["tabId"] == "old-worker" && args["session"] == "/s/old.jsonl"
    }));
    assert_reassigned(&control, &asked, &id).await;
    control.host.port().close();
}

#[tokio::test]
async fn a_deleted_worker_without_a_live_tab_reassigns_with_and_without_a_saved_tag() {
    let tag = crate::hex(&[116; 16]);
    for saved in [Some(tag.as_str()), None] {
        let root = Scratch::new();
        let (control, asked, id) = prior_worker(&root, saved).await;
        let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
        world["deleted"] = json!({"byPath":[{"path":"/s/old.jsonl","at":10.0}]});
        crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
        assert_reassigned(&control, &asked, &id).await;
        control.host.port().close();
    }
}

#[tokio::test]
async fn a_usage_limit_wait_survives_a_restart_without_a_second_start() {
    let root = Scratch::new();
    let files = kept_files(&root);
    let receiver = Receiver::default();
    let (control, asked, bot) = ada_in(
        &root,
        &files,
        Mails::default(),
        opener(receiver.clone(), Arc::default()),
    )
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let id = add(&control, "Translate the docs", None).await;
    let (args, call) = open(&id, "go");
    assert!(
        !control
            .run("bot1", "momo_session_open", args, call)
            .await
            .is_error
    );
    assert_eq!(count(&asked, "spawn", None), 1);
    // The worker waits for its account's usage limit (main's scheduled retry), across the app's restart.
    let reset = 1_900_000_000_000.0_f64;
    let folder = control.bot_named("Ada").unwrap().folder;
    let waiting = || {
        let mut world = bot_world(&folder);
        world["parents"] = json!({ "work1": { "callerTabId": "bot1" } });
        let tabs = world["tabs"].as_array_mut().unwrap();
        let work = tabs.iter_mut().find(|tab| tab["tabId"] == "work1").unwrap();
        work["status"] = json!("waiting");
        work["scheduledRetry"] = json!({ "at": reset, "attempt": 1, "limit": true });
        world
    };
    crate::ports::apply_state(control.host.port(), 1, &waiting().to_string()).unwrap();
    control.observe_bots();
    let read = |control: &AgentControl| {
        let state = control.host.state();
        let store = control.items();
        let item = store.get(&id).unwrap();
        control.read_item(&state, control.bots().find(&bot), item, control.now())
    };
    let before = read(&control);
    assert_eq!(before.status, "working");
    assert_eq!(
        before.limit_until.as_deref(),
        Some(crate::aimemory::value::iso(reset as u64).as_str())
    );
    receiver.lock().unwrap().take();
    quit(control).await;

    let (control, asked) = rig_files(
        waiting(),
        Caps::default(),
        &files,
        bots_main(Mails::default(), opener(receiver.clone(), Arc::default())),
    );
    *receiver.lock().unwrap() = Some(control.clone());
    control.bots_tick().await;
    let after = read(&control);
    assert_eq!(after.status, "working");
    assert_eq!(
        after.limit_until, before.limit_until,
        "the waiting reason stays"
    );
    // The bot tries to start it again while it waits: the held worker answers, no second one starts.
    let (args, call) = open(&id, "again");
    let again = control.run("bot1", "momo_session_open", args, call).await;
    assert!(again.text.contains("generation 1 held"), "{}", again.text);
    assert_eq!(count(&asked, "spawn", None), 0);
}

#[test]
fn a_run_reads_its_depth_and_how_many_sessions_below_it_are_live_with_no_limit() {
    // boss opened a and b; a opened a1, which opened a2; b has exited.
    let state: HostState = serde_json::from_value(json!({
        "tabs": [
            tab("boss", json!({})),
            tab("a", json!({})),
            tab("b", json!({ "status": "exited" })),
            tab("a1", json!({ "status": "running" })),
            tab("a2", json!({ "status": "waiting" })),
        ],
        "parents": {
            "a": { "callerTabId": "boss" },
            "b": { "callerTabId": "boss" },
            "a1": { "callerTabId": "a" },
            "a2": { "callerTabId": "a1" },
        },
    }))
    .unwrap();
    let of = |tab: &str| super::super::review::delegation(&state, tab);
    assert_eq!(of("boss"), json!({ "depth": 0, "deepest": 3, "live": 3 }));
    assert_eq!(of("a1"), json!({ "depth": 2, "deepest": 3, "live": 1 }));
    assert_eq!(of("a2"), json!({ "depth": 3, "deepest": 3, "live": 0 }));
}

/// `opener` whose main says a fresh worker would run on `backend`.
fn opener_on(
    receiver: Receiver,
    backend: Value,
) -> impl Fn(&str, &Value) -> Option<Value> + Send + 'static {
    let inner = opener(receiver, Arc::default());
    move |method, args| {
        if method == "spawnBackend" {
            return Some(backend.clone());
        }
        inner(method, args)
    }
}

fn worker_backends() -> [Value; 5] {
    [
        json!({"kind":"provider_cli","provider":"antigravity"}),
        json!({"kind":"provider_cli","provider":"claude_code"}),
        json!({"kind":"provider_cli","provider":"codex"}),
        json!({"kind":"direct_api","provider":"open_ai"}),
        json!({"kind":"omp"}),
    ]
}

#[tokio::test]
async fn explicit_model_is_checked_and_launched_on_the_same_backend_for_an_item() {
    let root = Scratch::new();
    let receiver = Receiver::default();
    let inner = opener(receiver.clone(), Arc::default());
    let model = "anthropic/claude-fable-5-2";
    let (control, asked, _) = ada(&root, Mails::default(), move |method, args| {
        if method == "spawnBackend" {
            return Some(if args["requestedModel"] == model {
                json!({"kind":"provider_cli","provider":"claude_code"})
            } else {
                json!({"kind":"provider_cli","provider":"codex"})
            });
        }
        let mut answer = inner(method, args)?;
        if method == "spawn" {
            answer["selectedModel"] = args["request"]["requestedModel"].clone();
        }
        Some(answer)
    })
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let item = add(&control, "Check selected backend", None).await;
    let (mut args, call) = open(&item, "explicit-model");
    args["model"] = json!(model);
    let opened = control.run("bot1", "momo_session_open", args, call).await;
    assert!(!opened.is_error, "{}", opened.text);
    let calls = asked.lock().unwrap();
    let spawn = &calls
        .iter()
        .find(|(method, _)| method == "spawn")
        .unwrap()
        .1["request"];
    assert_eq!(
        spawn["backend"],
        json!({"kind":"provider_cli","provider":"claude_code"})
    );
    assert_eq!(spawn["requestedModel"], model);
    assert!(spawn.get("workerRoute").is_none());
    drop(calls);
    assert_eq!(count(&asked, "command", Some("prompt")), 1);
    assert_eq!(count(&asked, "command", Some("set_model")), 0);
    receiver.lock().unwrap().take();
    control.host.port().close();
}

#[tokio::test]
async fn all_supported_worker_backends_reserve_and_dispatch_one_managed_item() {
    for backend in worker_backends() {
        let root = Scratch::new();
        let receiver = Receiver::default();
        let (control, asked, _) = ada(
            &root,
            Mails::default(),
            opener_on(receiver.clone(), backend.clone()),
        )
        .await;
        *receiver.lock().unwrap() = Some(control.clone());
        let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
        world["tabs"][1]["backend"] = backend.clone();
        world["tabs"][3]["backend"] = backend.clone();
        crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
        let item = add(&control, "Fix the flaky test", None).await;
        let (args, call) = open("#1", "pre-2");
        let opened = control.run("bot1", "momo_session_open", args, call).await;
        assert!(!opened.is_error, "{}", opened.text);
        assert_eq!(count(&asked, "spawnBackend", None), 1);
        assert_eq!(count(&asked, "spawn", None), 1);
        // The backend it was checked on is the one main must start it on (main checks again before it makes anything).
        let spawned = asked
            .lock()
            .unwrap()
            .iter()
            .find(|(method, _)| method == "spawn")
            .map(|(_, args)| args["request"]["backend"].clone());
        assert_eq!(spawned, Some(backend.clone()));
        assert_eq!(count(&asked, "command", Some("prompt")), 1);
        assert_eq!(
            control
                .items()
                .get(&item)
                .unwrap()
                .work
                .as_ref()
                .unwrap()
                .generation,
            1
        );
        world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
        crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
        let report = control
            .run(
                "work1",
                "momo_report",
                json!({"kind":"done","text":"Completed item #1."}),
                None,
            )
            .await;
        assert!(!report.is_error, "{backend}: {}", report.text);
        assert!(
            control
                .items()
                .get(&item)
                .unwrap()
                .events
                .iter()
                .any(|e| e.kind == "worker"),
            "{backend}"
        );
        let done = control
            .run(
                "bot1",
                "momo_item",
                json!({"action":"done","item":"#1","note":"Verified worker result"}),
                None,
            )
            .await;
        assert!(!done.is_error, "{backend}: {}", done.text);
        assert_eq!(control.items().get(&item).unwrap().status, "done");
        receiver.lock().unwrap().take();
        control.host.port().close();
    }
}

#[tokio::test]
async fn a_managed_item_worker_whose_backend_cannot_be_confirmed_is_refused_before_anything_is_made()
 {
    let root = Scratch::new();
    let receiver = Receiver::default();
    // Main cannot say where a fresh worker would start (no account enabled, an older main, a failed lookup).
    let (control, asked, _) = ada(
        &root,
        Mails::default(),
        opener_on(receiver.clone(), Value::Null),
    )
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let item = add(&control, "Fix the flaky test", None).await;
    let (mut args, call) = open(&item, "pre-3");
    args["worktree"] = json!(true);
    let refused = control.run("bot1", "momo_session_open", args, call).await;
    assert!(refused.is_error, "{}", refused.text);
    assert!(
        !refused.text.contains("unsupported_capability")
            && refused.text.contains("could not be confirmed"),
        "{}",
        refused.text
    );
    assert_eq!(count(&asked, "spawnBackend", None), 1);
    assert_eq!(count(&asked, "spawn", None), 0);
    assert_eq!(count(&asked, "command", Some("prompt")), 0);
    assert!(control.items().get(&item).unwrap().work.is_none());
    control.host.port().close();
}

#[tokio::test]
async fn a_managed_item_worker_whose_backend_moved_on_after_its_check_leaves_no_reservation() {
    let root = Scratch::new();
    let receiver = Receiver::default();
    // Checked on omp; by the time main is asked to spawn, its worker account moved to Claude Code and main answers
    // that, making nothing (`agent-control/host.ts` `#spawn`).
    let inner = opener_on(receiver.clone(), json!({ "kind": "omp" }));
    let moved = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let moving = moved.clone();
    let (control, asked, _) = ada(&root, Mails::default(), move |method: &str, args: &Value| {
        if method == "spawn" && moving.load(Ordering::SeqCst) {
            return Some(json!({
                "backendChanged": "The selected worker runtime changed during startup. Retry the request."
            }));
        }
        inner(method, args)
    })
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let item = add(&control, "Fix the flaky test", None).await;
    let (mut args, call) = open(&item, "pre-4");
    args["worktree"] = json!(true);
    let refused = control.run("bot1", "momo_session_open", args, call).await;
    assert!(refused.is_error, "{}", refused.text);
    assert!(
        !refused.text.contains("unsupported_capability") && refused.text.contains("changed"),
        "{}",
        refused.text
    );
    // Main was asked once with the pinned backend; nothing else ran, and the item's reservation is gone.
    let spawned: Vec<Value> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, _)| method == "spawn")
        .map(|(_, args)| args["request"]["backend"].clone())
        .collect();
    assert_eq!(spawned, vec![json!({ "kind": "omp" })]);
    assert_eq!(count(&asked, "command", Some("prompt")), 0);
    assert_eq!(count(&asked, "command", Some("agent_control_worker")), 0);
    assert!(control.items().get(&item).unwrap().work.is_none());
    assert!(control.mem().item_opens.is_empty());
    // Asked again once main would start it on the checked backend: one worker, on the first generation, as if the
    // refused open never was.
    moved.store(false, Ordering::SeqCst);
    let (args, call) = open(&item, "pre-5");
    let opened = control.run("bot1", "momo_session_open", args, call).await;
    assert!(!opened.is_error, "{}", opened.text);
    assert_eq!(count(&asked, "command", Some("prompt")), 1);
    assert_eq!(
        control
            .items()
            .get(&item)
            .unwrap()
            .work
            .as_ref()
            .unwrap()
            .generation,
        1
    );
    control.host.port().close();
}

/// The native Direct API tool loop crosses the Rust service, including the durable reservation. The
/// model stream and the host that accepts the worker are fixtures; no provider login is required.
#[tokio::test]
async fn direct_api_parent_dispatches_one_managed_item_open_from_its_own_conversation() {
    // The direct-API turn reaches the service through the agents' hooks, as `momo-core` installs them.
    crate::agent_hooks::install();
    use crate::agent::backends::direct_api::test_support::{
        ScriptedSseTransport, finished_turn, scripted_round,
    };
    use crate::agent::{
        AgentAdapter, AgentEvent, ApprovalMode, DirectApiAdapter, DirectApiProvider,
        NoopToolExecutor, SessionSpec, TurnInput,
    };
    use crate::agentctl::service::INSTANCES;
    let root = Scratch::new();
    let receiver = Receiver::default();
    let (control, asked, bot) = ada(
        &root,
        Mails::default(),
        opener(receiver.clone(), Arc::default()),
    )
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let folder = control.bot_named("Ada").unwrap().folder;
    let lane = "direct-item-test-lane";
    let (args, _) = open("#1", "first");
    let stream = Arc::new(ScriptedSseTransport::new(vec![
        scripted_round(&[("open-1", "momo_session_open", &args.to_string())]),
        scripted_round(&[]),
    ]));
    let provider = DirectApiProvider::Anthropic;
    let adapter = DirectApiAdapter::new(provider, Arc::new(NoopToolExecutor))
        .with_api_key("fixture")
        .with_transport(stream.clone());
    let mut spec = SessionSpec::new(lane, &folder);
    spec.hosted = true;
    spec.approval_mode = ApprovalMode::FullAccess;
    let mut session = adapter.start(spec).await.unwrap();
    let handle = session.resume_handle().unwrap().clone();
    let mut state = bot_world(&folder);
    let parent = &mut state["tabs"][1];
    parent["sessionPath"] = json!(handle.native_id);
    parent["laneTab"] = json!(lane);
    parent["backend"] = json!(handle.backend);
    crate::ports::apply_state(control.host.port(), 2, &state.to_string()).unwrap();
    control.bots().change(&bot, |b| {
        b.home = Some(handle.native_id.clone());
        b.home_handle = Some(handle.clone());
    });
    control.observe_bots();
    let item = add(&control, "Delegate through the API", None).await;
    let port = control.host.port().id();
    control
        .native_tools
        .set(vec![serde_json::from_value(json!({
        "name":"momo_session_open","description":"Open a worker","parameters":{"type":"object"}
    })).unwrap()])
        .unwrap();
    INSTANCES.relock().insert(port, control.clone());
    let mut events = session.take_events().unwrap();
    adapter
        .send_turn(&session, TurnInput::text("Open item #1"))
        .await
        .unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        finished_turn(&mut events),
    )
    .await;
    INSTANCES.relock().remove(&port);
    receiver.lock().unwrap().take();
    let events = result.unwrap();
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolCallFinished {
                is_error: false,
                ..
            }
        )),
        "{events:?}"
    );
    assert_eq!(
        stream.captured()[0].body["tools"][0]["name"],
        "momo_session_open"
    );
    assert_eq!(count(&asked, "spawn", None), 1);
    let work = control.items().get(&item).unwrap().work.clone().unwrap();
    assert_eq!(work.requested_by, handle.native_id);
    assert_eq!(work.accepted_tab.as_deref(), Some("work1"));
    assert_eq!(work.session.as_deref(), Some("/s/work.jsonl"));
    assert_eq!(work.generation, 1);
}

// A normal item stays open for the coordinator, even after the result arrives.
#[tokio::test]
async fn idle_item_workers_finish_once_with_or_without_progress_on_every_backend() {
    for backend in worker_backends() {
        for reply in [
            "Checked.\nResult: ok",
            "Checked.",
            "",
            "Result: problem — failed",
        ] {
            let root = Scratch::new();
            let receiver = Receiver::default();
            let (control, asked, _) = ada(
                &root,
                Mails::default(),
                opener_on(receiver.clone(), backend.clone()),
            )
            .await;
            *receiver.lock().unwrap() = Some(control.clone());
            let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
            world["tabs"][1]["backend"] = backend.clone();
            world["tabs"][3]["backend"] = backend.clone();
            crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
            let id = add(&control, "Review the result", None).await;
            let (args, call) = open(&id, "worker-dispatch");
            let opened = control.run("bot1", "momo_session_open", args, call).await;
            assert!(!opened.is_error, "{}", opened.text);
            world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
            world["tabs"][3]["autoClosable"] = true.into();
            world["tabs"][3]["lastRun"] = json!({"id":1,"stopReason":"stop","reply":reply});
            crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
            if !reply.contains("Result:") {
                let progress = control
                    .run(
                        "work1",
                        "momo_report",
                        json!({"kind":"progress","text":"halfway","dispatch":"d1"}),
                        None,
                    )
                    .await;
                assert!(!progress.is_error, "{}", progress.text);
            }
            for _ in 0..2 {
                control.auto_close("bot1").await.unwrap();
            }
            let wakes: Vec<_> = mails_to(&asked, "bot1")
                .into_iter()
                .filter(|m| m["delivery"]["triggerTurn"] == true)
                .collect();
            assert_eq!(wakes.len(), 1, "{backend} {reply} {wakes:?}");
            let wake = &wakes[0];
            assert_eq!(wake["details"]["kind"], "done");
            assert_eq!(wake["details"]["dispatch"], "d1");
            assert!(
                wake["content"]
                    .as_str()
                    .unwrap()
                    .contains(if reply.is_empty() {
                        "without an answer"
                    } else {
                        reply
                    })
            );
            assert!(
                control.mailbox.dispatch_finished("work1", "bot1"),
                "{backend} {reply}"
            );
            let row = control.items().get(&id).unwrap().clone();
            assert_eq!(
                row.bot_status(),
                if reply.contains("problem") {
                    "waiting"
                } else {
                    "review"
                }
            );
            assert_eq!(
                row.events
                    .iter()
                    .filter(|e| e.kind == "worker" && e.state.as_deref() == Some("done"))
                    .count(),
                1
            );
            let seed = control
                .items_query_from(&json!({"action":"itemsFeed","protocol":2}))
                .unwrap();
            assert_eq!(
                seed["open"][0]["workerDone"] == true,
                !reply.contains("problem"),
                "{seed}"
            );
            receiver.lock().unwrap().take();
            control.host.port().close();
        }
    }
}

const BATCH: &str = "momo_session_open { sessions: [...] }";

async fn item_call(control: &AgentControl, args: Value) -> String {
    let result = control.run("bot1", "momo_item", args, None).await;
    assert!(!result.is_error, "{}", result.text);
    result.text
}

fn notices(asked: &Asked, needle: &str) -> Vec<Value> {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, a)| m == "mail" && a["content"].as_str().is_some_and(|s| s.contains(needle)))
        .map(|(_, a)| a.clone())
        .collect()
}

async fn settled_pass(control: &AgentControl) {
    control.bots_tick().await;
    while control.mem().bot_ticking {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn missing_worker_wakes_only_after_the_dispatch_or_result_handoff_expires() {
    let root = Scratch::new();
    let folder = root.0.join("Ada").to_string_lossy().into_owned();
    let clock = Arc::new(AtomicU64::new(1_800_000_000_000));
    let now = clock.clone();
    let receiver = Receiver::default();
    let (control, asked) = rig_files_at(
        bot_world(&folder),
        Caps::default(),
        &kept_files(&root),
        Arc::new(move || now.load(Ordering::SeqCst) as f64),
        bots_main(Default::default(), opener(receiver.clone(), Arc::default())),
    );
    *receiver.lock().unwrap() = Some(control.clone());
    control.create_bot("Ada", None, None).unwrap();
    control.observe_bots();
    let id = add(&control, "First turn", None).await;
    let (args, call) = open(&id, "first-turn");
    let opened = control.run("bot1", "momo_session_open", args, call).await;
    assert!(!opened.is_error, "{}", opened.text);
    settled_pass(&control).await;
    assert!(notices(&asked, "Resume interrupted work").is_empty());

    // The idle activity can reach the board before auto_close collects the result.
    let mut world = bot_world(&folder);
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    world["tabs"][3]["autoClosable"] = json!(true);
    world["tabs"][3]["busy"] = json!(true);
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    settled_pass(&control).await;
    clock.fetch_add(60_000, Ordering::SeqCst);
    world["tabs"][3]["busy"] = json!(false);
    world["tabs"][3]["lastRun"] = json!({"id":1,"stopReason":"stop","reply":"Done."});
    crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
    settled_pass(&control).await;
    clock.fetch_add(29_999, Ordering::SeqCst);
    settled_pass(&control).await;
    assert!(notices(&asked, "Resume interrupted work").is_empty());

    // If the collector never reports, the same dispatch still gets one recovery.
    clock.fetch_add(1, Ordering::SeqCst);
    settled_pass(&control).await;
    settled_pass(&control).await;
    assert_eq!(notices(&asked, "Resume interrupted work").len(), 1);
    receiver.lock().unwrap().take();
    control.host.port().close();
}

#[tokio::test]
async fn missing_worker_wakes_home_in_one_batch_per_absence_even_across_restarts() {
    let root = Scratch::new();
    let files = kept_files(&root);
    let folder = root.0.join("Ada").to_string_lossy().into_owned();
    let clock = Arc::new(AtomicU64::new(1_800_000_000_000));
    let start = || {
        let now = clock.clone();
        rig_files_at(
            bot_world(&folder),
            Caps::default(),
            &files,
            Arc::new(move || now.load(Ordering::SeqCst) as f64),
            bots_main(Default::default(), |_, _| None),
        )
    };
    let (control, asked) = start();
    let bot = control.create_bot("Ada", None, None).unwrap();
    control.observe_bots();
    for (title, status) in [
        ("Unassigned", "working"),
        ("Asleep", "working"),
        ("Idle", "working"),
        ("Review", "review"),
        ("Merge", "merge"),
        ("Finished", "working"),
        ("Waiting", "waiting"),
        ("Owner", "working"),
    ] {
        item_call(
            &control,
            json!({"action":"add","title":title,"status":status}),
        )
        .await;
    }
    let id = |number: &str| {
        control
            .items()
            .find(&bot.id, number)
            .unwrap()
            .unwrap()
            .id
            .clone()
    };
    // A newly created batch is still in the bot's hands.
    settled_pass(&control).await;
    assert!(notices(&asked, "Resume interrupted work").is_empty());
    let owner = id("#8");
    control
        .items()
        .change(&owner, |row| row.status = "needs_you".into())
        .unwrap();
    let sleeping = id("#2");
    let idle = id("#3");
    let finished = id("#6");
    for (id, session) in [
        (&sleeping, "/s/work.jsonl"),
        (&idle, "/s/sender.jsonl"),
        (&finished, "/s/closed.jsonl"),
    ] {
        control
            .items()
            .change(id, |row| {
                row.work = Some(
                    serde_json::from_value(json!({
                        "generation":1, "requestedBy":"bot1", "effectKey":"open", "session":session
                    }))
                    .unwrap(),
                );
                if id == &finished {
                    let event =
                        row.event("2027-01-01T00:00:00Z", "bot", "worker", Some("Finished"));
                    event.link = Some(session.into());
                    event.state = Some("done".into());
                }
            })
            .unwrap();
    }
    // A restart must recover the batch without advancing the clock.
    control.host.port().close();
    quit(control).await;
    let (control, asked) = start();
    let mut world = bot_world(&folder);
    world["tabs"][3]["status"] = json!("asleep");
    let show = |control: &AgentControl, version, world: &Value| {
        crate::ports::apply_state(control.host.port(), version, &world.to_string()).unwrap();
    };
    control.bots().change(&bot.id, |b| b.paused = true).unwrap();
    show(&control, 1, &world);
    settled_pass(&control).await;
    assert!(notices(&asked, "Resume interrupted work").is_empty());
    control
        .bots()
        .change(&bot.id, |b| b.paused = false)
        .unwrap();
    world["tabs"][1]["busy"] = json!(true);
    show(&control, 2, &world);
    settled_pass(&control).await;
    assert!(notices(&asked, "Resume interrupted work").is_empty());
    world["tabs"][1]["busy"] = json!(false);
    show(&control, 3, &world);
    settled_pass(&control).await;
    settled_pass(&control).await;
    let mail = notices(&asked, "Resume interrupted work");
    assert_eq!(mail.len(), 1, "{mail:?}");
    assert_eq!(mail[0]["tabId"], "bot1");
    assert_eq!(mail[0]["delivery"]["triggerTurn"], true);
    let content = mail[0]["content"].as_str().unwrap();
    assert!(
        content.contains("#1") && content.contains("#2") && content.contains("#3"),
        "{content}"
    );
    for excluded in ["#4", "#5", "#6", "#7", "#8", "momo_item done"] {
        assert!(!content.contains(excluded), "{content}");
    }
    assert_eq!(control.items().get(&sleeping).unwrap().status, "working");
    assert_eq!(
        control.items().get(&finished).unwrap().bot_status(),
        "review"
    );
    control.host.port().close();
    quit(control).await;
    let (control, asked) = start();
    show(&control, 1, &world);
    settled_pass(&control).await;
    item_call(
        &control,
        json!({"action":"set","item":"1","title":"Edited"}),
    )
    .await;
    clock.fetch_add(30 * 60_000, Ordering::SeqCst);
    settled_pass(&control).await;
    assert!(notices(&asked, "Resume interrupted work").is_empty());
    // A real return to work arms a new wake. Quick flaps of the same
    // assignment must not start another turn, even over a restart.
    world["tabs"][3]["status"] = json!("ready");
    world["tabs"][3]["busy"] = json!(true);
    show(&control, 2, &world);
    settled_pass(&control).await;
    world["tabs"][3]["busy"] = json!(false);
    show(&control, 3, &world);
    settled_pass(&control).await;
    assert_eq!(notices(&asked, "Resume interrupted work").len(), 1);
    world["tabs"][3]["busy"] = json!(true);
    show(&control, 4, &world);
    settled_pass(&control).await;
    world["tabs"].as_array_mut().unwrap().pop();
    show(&control, 5, &world);
    clock.fetch_add(29_999, Ordering::SeqCst);
    settled_pass(&control).await;
    assert_eq!(notices(&asked, "Resume interrupted work").len(), 1);
    clock.fetch_add(1, Ordering::SeqCst);
    settled_pass(&control).await;
    let mail = notices(&asked, "Resume interrupted work");
    assert_eq!(mail.len(), 2);
    let content = mail[1]["content"].as_str().unwrap();
    assert!(
        !content.contains("#1") && content.contains("#2"),
        "{content}"
    );
    // A different generation does not inherit its predecessor's receipt.
    control
        .items()
        .change(&idle, |row| {
            row.work.as_mut().unwrap().generation += 1;
        })
        .unwrap();
    settled_pass(&control).await;
    let mail = notices(&asked, "Resume interrupted work");
    assert_eq!(mail.len(), 3);
    assert!(mail[2]["content"].as_str().unwrap().contains("#3"));
    world["tabs"][1]["lastRun"] = json!({"id":1,"stopReason":"stop"});
    show(&control, 6, &world);
    settled_pass(&control).await;
    assert_eq!(
        control.items().get(&sleeping).unwrap().bot_status(),
        "waiting"
    );
    assert_eq!(notices(&asked, "Resume interrupted work").len(), 3);
    assert_eq!(count(&asked, "spawn", None), 0);
}

#[tokio::test]
async fn parallel_planned_wakes_once_per_ready_set_and_respects_a_hold() {
    use crate::agentctl::service::sessions::queue::{host_budget, set_test_budget};
    let root = Scratch::new();
    let files = kept_files(&root);
    let (control, asked, _) = ada_in(&root, &files, Default::default(), |_, _| None).await;
    let folder = control.bot_named("Ada").unwrap().folder;
    let mut pressed = host_budget();
    pressed.pressure = momo_checks::heavy::MemoryPressure::Warn;
    set_test_budget(Some(pressed));
    add(&control, "One", None).await;
    add(&control, "Two", None).await;
    add(&control, "Blocked", Some("1")).await;
    item_call(
        &control,
        json!({"action":"set","item":"2","snooze_until":"2099-01-01T00:00:00Z"}),
    )
    .await;
    settled_pass(&control).await;
    assert!(notices(&asked, BATCH).is_empty());
    set_test_budget(None);
    let mut world = bot_world(&folder);
    world["tabs"][1]["status"] = json!("waiting");
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    settled_pass(&control).await;
    assert!(notices(&asked, BATCH).is_empty());
    crate::ports::apply_state(control.host.port(), 2, &bot_world(&folder).to_string()).unwrap();
    settled_pass(&control).await;
    settled_pass(&control).await;
    let mails = notices(&asked, BATCH);
    assert_eq!(mails.len(), 1, "{mails:?}");
    assert_eq!(mails[0]["tabId"], "bot1");
    assert_eq!(mails[0]["delivery"]["triggerTurn"], true);
    let content = mails[0]["content"].as_str().unwrap();
    assert!(
        content.contains("#1")
            && !content.contains("#2")
            && !content.contains("#3")
            && content.contains("snooze_until"),
        "{content}"
    );
    item_call(
        &control,
        json!({"action":"set","item":"2","snooze_until":""}),
    )
    .await;
    settled_pass(&control).await;
    settled_pass(&control).await;
    assert_eq!(notices(&asked, BATCH).len(), 2);
    assert!(
        notices(&asked, BATCH)[1]["content"]
            .as_str()
            .unwrap()
            .contains("#2")
    );

    // Reopening the service over the same files must not wake ignored work.
    control.host.port().close();
    quit(control).await;
    let (control, asked) = rig_files(
        bot_world(&folder),
        Caps::default(),
        &files,
        bots_main(Default::default(), |_, _| None),
    );
    settled_pass(&control).await;
    item_call(
        &control,
        json!({"action":"set","item":"2","title":"Reworded"}),
    )
    .await;
    settled_pass(&control).await;
    assert!(notices(&asked, BATCH).is_empty());
    item_call(&control, json!({"action":"set","item":"3","after":""})).await;
    settled_pass(&control).await;
    assert_eq!(notices(&asked, BATCH).len(), 1);
    assert!(
        notices(&asked, BATCH)[0]["content"]
            .as_str()
            .unwrap()
            .contains("#3")
    );
}

#[tokio::test]
async fn parallel_planned_hints_only_for_ready_work_on_add_open_and_done() {
    let root = Scratch::new();
    let receiver = Receiver::default();
    let (control, asked, _) = ada(
        &root,
        Default::default(),
        opener(receiver.clone(), Arc::default()),
    )
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let added = item_call(&control, json!({"action":"add","title":"One"})).await;
    let blocked = item_call(
        &control,
        json!({"action":"add","title":"Blocked","after":"1"}),
    )
    .await;
    add(&control, "Two", None).await;
    let (args, call) = open("1", "first");
    let opened = control.run("bot1", "momo_session_open", args, call).await;
    assert!(!opened.is_error, "{}", opened.text);
    let mut world = bot_world(&control.bot_named("Ada").unwrap().folder);
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    control.observe_bots();
    let done = control
        .run(
            "work1",
            "momo_report",
            json!({"kind":"done","text":"First result."}),
            None,
        )
        .await;
    assert!(!done.is_error, "{}", done.text);
    let messages = notices(&asked, "First result.");
    let mail = messages[0]["content"].as_str().unwrap();
    assert!(added.contains(BATCH) && added.contains("free"), "{added}");
    assert!(!blocked.contains(BATCH), "{blocked}");
    for text in [opened.text.as_str(), mail] {
        let hint = text
            .lines()
            .find(|line| line.contains(BATCH))
            .unwrap_or_else(|| panic!("{text}"));
        assert!(
            hint.contains("#3")
                && !hint.contains("#2")
                && !hint.contains("#1")
                && hint.contains("free"),
            "{hint}"
        );
    }
    receiver.lock().unwrap().take();
}

#[tokio::test]
async fn parallel_planned_add_and_done_prompt_the_whole_batch_this_turn() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Default::default(), |_, _| None).await;
    add(&control, "First", None).await;
    add(&control, "Next A", Some("1")).await;
    add(&control, "Next B", Some("1")).await;
    let added = item_call(&control, json!({"action":"add","title":"Independent"})).await;
    let done = item_call(&control, json!({"action":"done","item":"1"})).await;
    let mails = notices(&asked, "Next A");
    assert_eq!(mails.len(), 1, "{mails:?}");
    let mail = mails[0]["content"].as_str().unwrap();
    for (text, numbers) in [
        (added.as_str(), &["#1", "#4"][..]),
        (done.as_str(), &["#2", "#3", "#4"][..]),
    ] {
        let hint = text
            .lines()
            .find(|line| line.starts_with("Ready:"))
            .unwrap_or_else(|| panic!("{text}"));
        assert!(numbers.iter().all(|&n| hint.contains(n)), "{hint}");
    }
    for text in [added.as_str(), done.as_str(), mail] {
        assert!(
            text.contains("all independent ready items in parallel this turn")
                && text.contains(BATCH),
            "{text}"
        );
        assert_eq!(text.matches("this turn").count(), 1, "{text}");
    }
    assert!(
        mail.contains("Next B")
            && mail.contains("snooze_until")
            && !mail.contains("snooze_until or after"),
        "{mail}"
    );
}

#[tokio::test]
async fn parallel_planned_cancel_notifies_without_releasing_the_dependency() {
    for owner in [false, true] {
        let root = Scratch::new();
        let (control, asked, _) = ada(&root, Default::default(), |_, _| None).await;
        let first = add(&control, "First", None).await;
        add(&control, "Next", Some("1")).await;
        if owner {
            control
                .bots_command(json!({"action":"item","id":first,"status":"canceled"}))
                .await
                .unwrap();
        } else {
            item_call(&control, json!({"action":"cancel","item":"1"})).await;
        }
        let mails = notices(&asked, "after: \"\"");
        assert_eq!(mails.len(), 1, "{mails:?}");
        assert_eq!(mails[0]["tabId"], "bot1");
        let content = mails[0]["content"].as_str().unwrap();
        assert!(
            content.contains("#1") && content.contains("#2") && content.contains("cancel"),
            "{content}"
        );
        let (args, call) = open("2", "still-blocked");
        assert!(
            control
                .run("bot1", "momo_session_open", args, call)
                .await
                .text
                .contains("waits for #1")
        );
    }
}

#[tokio::test(start_paused = true)]
async fn queued_spawn_refusal_after_accept_wakes_once_and_allows_one_retry() {
    if !isolated("MOMO_TEST_FAILED_QUEUE") {
        return;
    }
    let root = Scratch::new();
    let receiver = Receiver::default();
    let rx = receiver.clone();
    let inner = opener(receiver.clone(), Arc::default());
    let fail = std::sync::atomic::AtomicBool::new(true);
    let (control, asked, _) = ada(&root, Default::default(), move |method, args| {
        if method == "spawn" && fail.swap(false, Ordering::SeqCst) {
            // Main reserves an id before making the worktree. Refuse before a tab exists.
            let effect = serde_json::from_value(args["request"]["itemOpen"].clone()).unwrap();
            let ctl = rx.lock().unwrap().clone().unwrap();
            assert!(
                ctl.accept_item_open("bot1", &effect, "never-opened")
                    .unwrap()
            );
            return Some(json!({"backendChanged":"Startup refused"}));
        }
        inner(method, args)
    })
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let id = add(&control, "Retry launch", None).await;
    hold_opens();
    for (key, expected) in [("first", "Queued"), ("duplicate", "already queued")] {
        let (args, call) = open(&id, key);
        let reply = control.run("bot1", "momo_session_open", args, call).await;
        assert!(reply.text.contains(expected), "{}", reply.text);
    }
    assert_eq!(count(&asked, "spawn", None), 0);
    drain_opens().await;
    settled_pass(&control).await;
    settled_pass(&control).await;
    assert_eq!(count(&asked, "spawn", None), 1);
    let mails = notices(&asked, "Startup refused");
    assert_eq!(mails.len(), 1, "{mails:?}");
    assert_eq!(mails[0]["delivery"]["triggerTurn"], true);
    for key in ["retry", "again"] {
        let (args, call) = open(&id, key);
        let reply = control.run("bot1", "momo_session_open", args, call).await;
        assert!(!reply.is_error, "{}", reply.text);
    }
    assert_eq!(count(&asked, "spawn", None), 2);
    assert_eq!(count(&asked, "command", Some("prompt")), 1);
    receiver.lock().unwrap().take();
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn parallel_planned_queue_discard_and_restart_notify_once_without_replaying() {
    use crate::agentctl::service::sessions::queue::clear_for;
    if !isolated("MOMO_TEST_PLANNED_RECOVERY") {
        return;
    }
    for restart in [false, true] {
        let root = Scratch::new();
        let files = kept_files(&root);
        let (mut control, mut asked, _) =
            ada_in(&root, &files, Default::default(), |_, _| None).await;
        hold_opens();
        let folder = control.bot_named("Ada").unwrap().folder;
        for name in ["First", "Closed"] {
            let id = add(&control, name, None).await;
            let (args, call) = open(&id, name);
            let queued = control.run("bot1", "momo_session_open", args, call).await;
            assert!(
                queued.text.contains("Queued") && !queued.text.contains(BATCH),
                "{}",
                queued.text
            );
        }
        item_call(&control, json!({"action":"cancel","item":"2"})).await;
        settled_pass(&control).await;
        if restart {
            control.host.port().close();
            clear_for(&control);
            quit(control).await;
            (control, asked) = rig_files(
                bot_world(&folder),
                Caps::default(),
                &files,
                bots_main(Default::default(), |_, _| None),
            );
        } else {
            let mut world = bot_world(&folder);
            world["tabs"].as_array_mut().unwrap().remove(1);
            crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
        }
        drain_opens().await;
        settled_pass(&control).await;
        settled_pass(&control).await;
        let reason = if restart { "restart" } else { "caller" };
        let dropped = notices(&asked, reason);
        assert_eq!(
            dropped
                .iter()
                .filter(|a| a["content"].as_str().unwrap().contains("#1"))
                .count(),
            1,
            "{dropped:?}"
        );
        if restart {
            assert_eq!(dropped.len(), 1);
        }
        assert_eq!(count(&asked, "spawn", None), 0);
        clear_for(&control);
    }
}

#[tokio::test]
async fn planned_context_distinguishes_queued_assigned_blocked_snoozed_and_ready() {
    use crate::agentctl::service::sessions::queue::{clear_for, set_test_budget};
    if !isolated("MOMO_TEST_PLANNED_CONTEXT") {
        return;
    }
    let root = Scratch::new();
    let receiver = Receiver::default();
    let (control, asked, _) = ada(
        &root,
        Default::default(),
        opener(receiver.clone(), Arc::default()),
    )
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let held = add(&control, "Assigned", None).await;
    let (args, call) = open(&held, "start");
    let opened = control.run("bot1", "momo_session_open", args, call).await;
    assert!(!opened.is_error, "{}", opened.text);
    hold_opens();
    item_call(
        &control,
        json!({"action":"set","item":"1","status":"planned"}),
    )
    .await;
    add(&control, "Waiting for worker", None).await;
    add(&control, "Later", Some("1")).await;
    add(&control, "Independent", None).await;
    add(&control, "Later too", None).await;
    for number in ["3", "5"] {
        item_call(
            &control,
            json!({"action":"set","item":number,"snooze_until":"2099-01-01T00:00:00Z"}),
        )
        .await;
    }
    settled_pass(&control).await;
    let (args, call) = open("2", "queue");
    let queued = control.run("bot1", "momo_session_open", args, call).await;
    assert!(queued.text.contains("Queued"), "{}", queued.text);
    settled_pass(&control).await;
    let feed = control
        .items_query_from(&json!({"protocol":2, "action":"itemsFeed"}))
        .unwrap();
    let queued_row = feed["open"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["number"] == 2)
        .unwrap();
    assert_eq!(queued_row["startup"], "queued");
    let latest = || bot_calls(&asked).last().unwrap().0["items"].clone();
    assert_eq!(
        latest(),
        json!([
            {"number":1,"status":"planned","title":"Assigned","assigned":true},
            {"number":2,"status":"planned","title":"Waiting for worker","queued":true,"assigned":true},
            {"number":3,"status":"planned","title":"Later","blockedBy":1,"snoozed":true},
            {"number":4,"status":"planned","title":"Independent","ready":true},
            {"number":5,"status":"planned","title":"Later too","snoozed":true}
        ])
    );
    item_call(
        &control,
        json!({"action":"set","item":"3","snooze_until":""}),
    )
    .await;
    item_call(
        &control,
        json!({"action":"set","item":"5","status":"waiting"}),
    )
    .await;
    settled_pass(&control).await;
    assert_eq!(
        latest()[2],
        json!({"number":3,"status":"planned","title":"Later","blockedBy":1})
    );
    assert_eq!(latest().as_array().unwrap().len(), 4);
    item_call(&control, json!({"action":"done","item":"1"})).await;
    settled_pass(&control).await;
    assert_eq!(
        latest()[1],
        json!({"number":3,"status":"planned","title":"Later","ready":true})
    );
    clear_for(&control);
    set_test_budget(None);
    receiver.lock().unwrap().take();
}

#[test]
fn bot_context_flags_only_unattended_work_and_waits_due_for_review() {
    use super::super::bots::bot_context;
    use crate::agentctl::journal::bots::BotRecord;
    use crate::agentctl::journal::items::{ItemLink, ItemRecord, ItemWait, Items, parse_iso};

    let mut bot = BotRecord {
        id: "ada".into(),
        folder: "/bots/ada".into(),
        stale_days: Some(2.0),
        ..Default::default()
    };
    let mut state: HostState = serde_json::from_value(bot_world(&bot.folder)).unwrap();
    let mut store = Items::new(None).unwrap();
    let deadline = "2026-12-20T01:00:00Z";
    let now = parse_iso(deadline).unwrap();
    let old = parse_iso("2026-12-18T01:00:00Z").unwrap();
    for (id, status, touched, until) in [
        ("orphan", "working", now, None),
        ("linked", "working", now, None),
        ("expired", "waiting", now, Some(deadline)),
        ("stale", "waiting", old, None),
        ("fresh", "waiting", now, None),
        ("future", "waiting", old, Some("2027-01-01T00:00:00Z")),
        ("snoozed", "working", old, None),
        ("owner", "needs_you", old, None),
        ("closed", "done", old, None),
    ] {
        let mut item = ItemRecord {
            id: id.into(),
            title: id.into(),
            bot: bot.id.clone(),
            status: status.into(),
            touched,
            ..Default::default()
        };
        if status == "waiting" {
            item.wait = Some(ItemWait {
                text: "private condition".into(),
                until: until.map(str::to_owned),
                ..Default::default()
            });
        }
        if id == "linked" {
            item.links.push(ItemLink {
                kind: "session".into(),
                target: "/s/work.jsonl".into(),
                ..Default::default()
            });
        }
        if id == "snoozed" {
            item.snoozed_until = Some("2027-01-01T00:00:00Z".into());
        }
        store.add(item).unwrap();
    }
    let flagged = |bot: &BotRecord, state: &HostState, at| {
        let context = bot_context(bot, &store, state, "bot1", at);
        let rows = context["items"].as_array().unwrap();
        assert_eq!(rows.len(), 7);
        assert!(!context.to_string().contains("private condition"));
        rows.iter()
            .filter(|row| row["needsCheck"] == true)
            .map(|row| row["number"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    state.tabs[3].busy = true;
    assert_eq!(flagged(&bot, &state, now - 1.0), [1]);
    assert_eq!(flagged(&bot, &state, now), [1, 3, 4]);
    state.tabs[3].busy = false;
    assert_eq!(flagged(&bot, &state, now), [1, 2, 3, 4]);
    state.tabs[3].scheduled_retry = Some(
        serde_json::from_value(json!({
            "at": now + 1_000.0, "attempt": 1, "limit": true
        }))
        .unwrap(),
    );
    bot.stale_days = None;
    assert_eq!(flagged(&bot, &state, now), [1, 3]);
}

#[test]
fn idle_checks_respect_assignment_startup_teardown_and_the_worker_device() {
    use super::super::items::needs_check;
    use crate::agentctl::journal::bots::BotRecord;
    use crate::agentctl::journal::items::ItemRecord;
    use crate::agentctl::service::types::{ControlDevice, DeviceState};

    let mut state: HostState = serde_json::from_value(bot_world("/bots/ada")).unwrap();
    let mut item = ItemRecord {
        status: "working".into(),
        work: Some(
            serde_json::from_value(json!({
                "generation":1, "requestedBy":"bot1", "effectKey":"open"
            }))
            .unwrap(),
        ),
        ..Default::default()
    };
    let flagged =
        |state: &HostState, item: &ItemRecord| needs_check(state, item, &BotRecord::default(), 0.0);
    assert!(!flagged(&state, &item)); // open reserved, session not bound yet
    item.work.as_mut().unwrap().session = Some("/s/work.jsonl".into());
    assert!(flagged(&state, &item));
    state.tabs[3].busy = true;
    assert!(!flagged(&state, &item)); // holder counts even without a separate session link
    item.work.as_mut().unwrap().device = Some("away".into());
    assert!(!flagged(&state, &item));
    state.devices.push(ControlDevice {
        id: "away".into(),
        name: "Away".into(),
        state: DeviceState::Offline,
    });
    assert!(!flagged(&state, &item));
    state.devices[0].state = DeviceState::Online;
    assert!(flagged(&state, &item)); // busy local tab with the same path is unrelated
    item.work.as_mut().unwrap().revoked = true;
    assert!(!flagged(&state, &item));
    item.work.as_mut().unwrap().released = true;
    assert!(flagged(&state, &item));
}

fn with_other_chat(folder: &str) -> Value {
    let mut world = bot_world(folder);
    world["tabs"].as_array_mut().unwrap().push(tab(
        "other",
        json!({"cwd":folder,"sessionPath":"/s/other.jsonl"}),
    ));
    world["windowOf"]["other"] = json!("w");
    world
}

fn hold_opens() {
    use crate::agentctl::service::sessions::queue::{host_budget, set_test_budget};
    let mut full = host_budget();
    full.active = full.code;
    set_test_budget(Some(full));
}

async fn drain_opens() {
    use crate::agentctl::service::sessions::queue::{kick, set_test_budget};
    set_test_budget(None);
    kick();
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
}

#[tokio::test(start_paused = true)]
async fn item_reopen_from_home_rejects_the_whole_request_before_any_open() {
    if !isolated("MOMO_TEST_ITEM_REOPEN") {
        return;
    }
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Default::default(), |method, _| {
        (method == "stored")
            .then(|| json!([{"id":"saved123","path":"/s/old_saved123.jsonl","cwd":"/repo"}]))
    })
    .await;
    let item = add(&control, "Reassign", None).await;
    let bad = json!({"item":item,"reopen":"saved123"});
    for full in [false, true] {
        if full {
            hold_opens();
        }
        for args in [
            bad.clone(),
            json!({"item":item,"reopen":"saved123","device":"Desk"}),
            json!({"sessions":[{"item":item,"worktree":false,"message":"Do it."},bad]}),
        ] {
            let reply = control.run("bot1", "momo_session_open", args, None).await;
            assert!(reply.is_error, "{}", reply.text);
            for hint in ["reopen", "momo_session_send", "folder", "worktree:false"] {
                assert!(reply.text.contains(hint), "{}", reply.text);
            }
            assert!(control.items().get(&item).unwrap().work.is_none());
            let bot = control.bot_named("Ada").unwrap();
            assert!(crate::agentctl::service::sessions::queue::queued_items(&bot.id).is_empty());
        }
    }
    drain_opens().await;
    for method in ["stored", "spawnBackend", "spawn"] {
        assert_eq!(count(&asked, method, None), 0, "{method}");
    }
    assert!(notices(&asked, "reached a free worker slot").is_empty());
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn queued_reopen_distinguishes_a_tab_from_an_incomplete_or_refreshed_index() {
    use std::sync::atomic::AtomicBool;
    if !isolated("MOMO_TEST_QUEUE_SAVED_ID") {
        return;
    }
    let ready = Arc::new(AtomicBool::new(false));
    let refreshed = ready.clone();
    let (control, asked) = rig(
        family(),
        Caps::default(),
        main_of(move |method, args| match method {
            "stored" if !refreshed.load(Ordering::SeqCst) => {
                let rows = json!([{"id":"unrelated","path":"/s/unrelated.jsonl","cwd":"/repo"}]);
                Some(if args["includeSources"] == true {
                    json!({"sessions":rows,"sources":{"stock":true,"native":false}})
                } else {
                    rows
                })
            }
            "stored" => Some(json!([{"id":"saved123","path":"/s/saved.jsonl","cwd":"/repo"}])),
            "spawn" => Some(json!({"tabId":"alpha001"})),
            "mail" => Some(json!(true)),
            _ => None,
        }),
    );
    for (id, refresh, hint) in [
        ("alpha001", false, "tab id"),
        ("saved123", false, "incomplete"),
        ("saved123", true, "alpha001"),
    ] {
        hold_opens();
        let queued = control
            .run("main0001", "momo_session_open", json!({"reopen":id}), None)
            .await;
        assert!(queued.text.contains("Queued"), "{}", queued.text);
        ready.store(refresh, Ordering::SeqCst);
        drain_opens().await;
        let mail = notices(&asked, "reached a free worker slot");
        assert!(
            mail.last()
                .is_some_and(|m| m["content"].as_str().unwrap().contains(hint)),
            "{mail:?}"
        );
        assert_eq!(count(&asked, "spawn", None), usize::from(refresh));
    }
    // The same id can be requested while waiting for the first open to be published.
    hold_opens();
    let queued = control
        .run(
            "main0001",
            "momo_session_open",
            json!({"reopen":"saved123"}),
            None,
        )
        .await;
    assert!(queued.text.contains("Queued"), "{}", queued.text);
    let mut world = family();
    world["tabs"][1]["sessionPath"] = json!("/s/saved.jsonl");
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    drain_opens().await;
    let mail = notices(&asked, "reached a free worker slot");
    assert!(
        mail.last().is_some_and(|m| m["content"]
            .as_str()
            .unwrap()
            .contains("already open as alpha001")),
        "{mail:?}"
    );
    assert_eq!(count(&asked, "spawn", None), 1);
    let calls = asked.lock().unwrap();
    let request = &calls.iter().find(|(m, _)| m == "spawn").unwrap().1["request"];
    assert_eq!(request["sessionPath"], "/s/saved.jsonl");
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn queued_open_discard_follows_original_chat_then_falls_back_to_home() {
    if !isolated("MOMO_TEST_QUEUE_RECIPIENT") {
        return;
    }
    // A stale reach result can also name the tab the caller already left.
    for reached in [Some("moved"), Some("other"), None] {
        let moved = reached.is_some();
        let root = Scratch::new();
        let (control, asked, _) = ada(&root, Default::default(), move |method, args| {
            (method == "reach" && args["sessionPath"] == "/s/other.jsonl").then(|| json!(reached))
        })
        .await;
        let folder = control.bot_named("Ada").unwrap().folder;
        let mut world = with_other_chat(&folder);
        crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
        control.observe_bots();
        assert_eq!(
            control.bot_named("Ada").unwrap().home.as_deref(),
            Some("/s/bot.jsonl")
        );
        hold_opens();
        let queued = control
            .run(
                "other",
                "momo_session_open",
                json!({"message":"check"}),
                None,
            )
            .await;
        assert!(queued.text.contains("Queued"), "{}", queued.text);
        let old = world["tabs"].as_array_mut().unwrap().last_mut().unwrap();
        let mut original = std::mem::replace(
            old,
            tab("other", json!({"sessionPath":"/s/stranger.jsonl"})),
        );
        if moved {
            original["tabId"] = json!("moved");
            world["tabs"].as_array_mut().unwrap().push(original);
            world["windowOf"]["moved"] = json!("w");
        }
        crate::ports::apply_state(control.host.port(), 2, &world.to_string()).unwrap();
        drain_opens().await;
        assert_eq!(count(&asked, "spawn", None), 0);
        let mail = notices(&asked, "Queued open");
        assert_eq!(mail.len(), 1, "{mail:?}");
        assert_eq!(mail[0]["tabId"], if moved { "moved" } else { "bot1" });
        assert_eq!(
            mail[0]["details"]["itemSession"],
            if moved {
                "/s/other.jsonl"
            } else {
                "/s/bot.jsonl"
            }
        );
        control.host.port().close();
    }
}

#[tokio::test(start_paused = true)]
async fn queued_open_restart_reports_follow_ups_beside_a_live_worker() {
    use crate::agentctl::service::sessions::queue::{clear_for, set_test_budget};
    if !isolated("MOMO_TEST_QUEUE_FOLLOW_UP") {
        return;
    }
    for kind in ["ordinary", "review", "throwaway"] {
        let root = Scratch::new();
        let files = kept_files(&root);
        let receiver = Receiver::default();
        let (control, _, _) = ada_in(
            &root,
            &files,
            Default::default(),
            opener(receiver.clone(), Arc::default()),
        )
        .await;
        *receiver.lock().unwrap() = Some(control.clone());
        let folder = control.bot_named("Ada").unwrap().folder;
        let id = add(&control, "Assigned", None).await;
        let (args, call) = open(&id, "start");
        let worker = control.run("bot1", "momo_session_open", args, call).await;
        assert!(!worker.is_error, "{}", worker.text);
        hold_opens();
        let (mut args, call) = open(&id, "next");
        match kind {
            "review" => args["model"] = json!("review"),
            "throwaway" => args["throwaway"] = json!(true),
            _ => {}
        }
        let queued = control.run("bot1", "momo_session_open", args, call).await;
        assert!(queued.text.contains("Queued"), "{}", queued.text);
        settled_pass(&control).await;
        receiver.lock().unwrap().take();
        control.host.port().close();
        clear_for(&control);
        quit(control).await;
        set_test_budget(None);
        let (control, asked) = rig_files(
            bot_world(&folder),
            Caps::default(),
            &files,
            bots_main(Default::default(), |_, _| None),
        );
        assert!(
            control
                .items()
                .get(&id)
                .unwrap()
                .work
                .as_ref()
                .is_some_and(|w| !w.released)
        );
        settled_pass(&control).await;
        settled_pass(&control).await;
        assert_eq!(count(&asked, "spawn", None), 0);
        let mail = notices(&asked, "restart");
        assert_eq!(
            mail.len(),
            usize::from(kind != "ordinary"),
            "{kind} {mail:?}"
        );
        if kind != "ordinary" {
            assert!(mail[0]["content"].as_str().unwrap().contains("#1"));
        }
        control.host.port().close();
        clear_for(&control);
    }
}

#[tokio::test(start_paused = true)]
async fn queued_open_rechecks_direct_caller_permission_before_spawn() {
    if !isolated("MOMO_TEST_QUEUE_DIRECT_PERMISSION") {
        return;
    }
    for permission in ["enabled", "manageEnabled", "viewing", "unchanged"] {
        let mut world = family();
        world["manageEnabled"] = json!(permission != "unchanged");
        let (control, asked) = rig(
            world.clone(),
            Caps::default(),
            main_of(|method, _| match method {
                "spawn" => Some(json!({"tabId":"alpha001"})),
                "command" => Some(json!({"success":true})),
                "mail" => Some(json!(true)),
                _ => None,
            }),
        );
        hold_opens();
        let queued = control
            .run(
                "main0001",
                "momo_session_open",
                json!({"message":"check"}),
                None,
            )
            .await;
        assert!(queued.text.contains("Queued"), "{}", queued.text);
        let revoked = permission != "unchanged";
        if revoked {
            if permission == "viewing" {
                world["tabs"][0]["viewing"] = json!(true);
            } else {
                world[permission] = json!(false);
            }
            crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
        }
        drain_opens().await;
        assert_eq!(
            count(&asked, "spawn", None),
            usize::from(!revoked),
            "{permission}"
        );
        if revoked {
            let mail = notices(&asked, "permission");
            assert_eq!(mail.len(), 1, "{mail:?}");
            assert_eq!(mail[0]["tabId"], "main0001");
        }
        control.host.port().close();
    }
}

#[tokio::test]
async fn parallel_planned_busy_sibling_chat_defers_home_nudge_until_idle() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Default::default(), |_, _| None).await;
    let folder = control.bot_named("Ada").unwrap().folder;
    let mut world = with_other_chat(&folder);
    let other = world["tabs"].as_array_mut().unwrap().last_mut().unwrap();
    other["busy"] = json!(true);
    other["status"] = json!("running");
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    control.observe_bots();
    let added = control
        .run(
            "other",
            "momo_item",
            json!({"action":"add","title":"Independent"}),
            None,
        )
        .await;
    assert!(!added.is_error, "{}", added.text);
    settled_pass(&control).await;
    assert!(notices(&asked, BATCH).is_empty());
    let mut idle = with_other_chat(&folder);
    // Work outside this bot does not defer it.
    idle["tabs"][2]["busy"] = json!(true);
    crate::ports::apply_state(control.host.port(), 2, &idle.to_string()).unwrap();
    settled_pass(&control).await;
    settled_pass(&control).await;
    let mail = notices(&asked, BATCH);
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0]["tabId"], "bot1");
}

#[tokio::test]
async fn parallel_planned_cancel_warns_all_open_successors_and_skips_closed() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Default::default(), |_, _| None).await;
    add(&control, "First", None).await;
    for title in ["Waiting", "Question", "Working", "Closed"] {
        add(&control, title, Some("1")).await;
    }
    item_call(
        &control,
        json!({"action":"set","item":"2","status":"waiting"}),
    )
    .await;
    item_call(&control, json!({"action":"set","item":"3","ask":"When?"})).await;
    item_call(
        &control,
        json!({"action":"set","item":"4","status":"working"}),
    )
    .await;
    item_call(&control, json!({"action":"cancel","item":"5"})).await;
    item_call(&control, json!({"action":"cancel","item":"1"})).await;
    let mail = notices(&asked, "after: \"\"");
    assert_eq!(mail.len(), 1, "{mail:?}");
    let text = mail[0]["content"].as_str().unwrap();
    for number in ["#1", "#2", "#3", "#4"] {
        assert!(text.contains(number), "{text}");
    }
    assert!(!text.contains("#5"), "{text}");
}

#[tokio::test]
async fn session_mail_retries_with_the_original_path_after_a_tab_switch() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Default::default(), |method, args| {
        // The tab switched just before delivery. Its acknowledgement cannot
        // settle the original recipient's notice.
        (method == "mail" && args["tabId"] == "bot1").then(
            || json!({"duplicate":true,"journaled":true,"itemSession":"/s/replacement.jsonl"}),
        )
    })
    .await;
    let folder = control.bot_named("Ada").unwrap().folder;
    control
        .note_session("/s/bot.jsonl", "Follow the caller")
        .await;
    control
        .note_session("/s/other.jsonl", "Deferred note")
        .await;
    let mut world = with_other_chat(&folder);
    world["tabs"][1]["tabId"] = json!("moved");
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    control.redeliver_mail_now().await;
    let mail = notices(&asked, "Follow the caller");
    assert_eq!(mail.len(), 2);
    assert_eq!(mail[0]["tabId"], "bot1");
    assert_eq!(mail[1]["tabId"], "moved");
    for delivery in mail {
        assert_eq!(delivery["details"]["itemSession"], "/s/bot.jsonl");
    }
    let queued = notices(&asked, "Deferred note");
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["details"]["itemSession"], "/s/other.jsonl");
}

#[tokio::test]
async fn predecessor_done_defers_the_whole_batch_until_all_bot_chats_are_idle() {
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Default::default(), |_, _| None).await;
    let folder = control.bot_named("Ada").unwrap().folder;
    let mut world = with_other_chat(&folder);
    world["tabs"].as_array_mut().unwrap().last_mut().unwrap()["busy"] = json!(true);
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    control.observe_bots();
    add(&control, "First", None).await;
    add(&control, "Next", Some("1")).await;
    add(&control, "Independent", None).await;
    item_call(&control, json!({"action":"done","item":"1"})).await;
    settled_pass(&control).await;
    assert!(notices(&asked, BATCH).is_empty());
    crate::ports::apply_state(
        control.host.port(),
        2,
        &with_other_chat(&folder).to_string(),
    )
    .unwrap();
    settled_pass(&control).await;
    settled_pass(&control).await;
    let mails = notices(&asked, BATCH);
    assert_eq!(mails.len(), 1);
    let text = mails[0]["content"].as_str().unwrap();
    assert!(text.contains("#2") && text.contains("#3"), "{text}");
    assert_eq!(mails[0]["details"]["itemSession"], "/s/bot.jsonl");
}

#[tokio::test(start_paused = true)]
async fn held_successor_outside_planned_survives_a_busy_chat_when_the_slot_frees() {
    if !isolated("MOMO_TEST_BUSY_SUCCESSOR") {
        return;
    }
    let root = Scratch::new();
    let (control, asked, _) = ada(&root, Default::default(), |_, _| None).await;
    let folder = control.bot_named("Ada").unwrap().folder;
    let mut world = bot_world(&folder);
    world["tabs"][1]["busy"] = json!(true);
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    hold_opens();
    add(&control, "First", None).await;
    add(&control, "Waiting", Some("1")).await;
    item_call(
        &control,
        json!({"action":"set","item":"2","status":"waiting"}),
    )
    .await;
    item_call(&control, json!({"action":"done","item":"1"})).await;
    drain_opens().await;
    assert!(notices(&asked, BATCH).is_empty());
    crate::ports::apply_state(control.host.port(), 2, &bot_world(&folder).to_string()).unwrap();
    drain_opens().await;
    let mails = notices(&asked, BATCH);
    assert_eq!(mails.len(), 1);
    assert!(mails[0]["content"].as_str().unwrap().contains("#2"));
}

#[tokio::test]
async fn paired_review_backend_preflight() {
    for (answer, expected) in [
        (Ok(json!({"kind":"omp"})), "item fencing"),
        (Ok(Value::Null), "no eligible account"),
        (Ok(json!({"kind":"private-detail"})), "lookup failed"),
        (Err("private-detail".to_owned()), "lookup failed"),
    ] {
        let root = Scratch::new();
        let mut world = bot_world(&root.0.join("Ada").to_string_lossy());
        world["devices"] = json!([{"id":"d1","name":"Desk","state":"online"}]);
        let main = bots_main(Mails::default(), |_, _| None);
        let (control, asked) = rig_files(
            world,
            Caps {
                services: super::super::super::host::Services::PeerOverride,
                ..Caps::default()
            },
            &bot_files(&root),
            move |method, args| match method {
                "peerRequestOverride" if args["method"] == "host.item.backend" => answer.clone(),
                _ => main(method, args),
            },
        );
        control.create_bot("Ada", None, None).unwrap();
        control.observe_bots();
        let item = add(&control, "Review", None).await;
        let (mut args, call) = open(&item, "paired");
        args["device"] = json!("Desk");
        args["model"] = json!("review");
        let out = control.run("bot1", "momo_session_open", args, call).await;
        assert!(out.is_error && out.text.contains(expected), "{}", out.text);
        assert!(!out.text.contains("private-detail"));
        assert_eq!(count(&asked, "spawn", None), 0);
        assert_eq!(count(&asked, "command", Some("prompt")), 0);
        assert!(control.items().get(&item).unwrap().work.is_none());
        let requests = asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "peerRequestOverride")
            .map(|(_, a)| a.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            requests[0],
            json!({"device":"d1","method":"host.item.backend","params":{"workerRoute":{"role":"review","slot":0}}})
        );
        assert_eq!(
            requests.len(),
            if expected == "item fencing" { 2 } else { 1 }
        );
        control.host.port().close();
    }
}

#[tokio::test]
async fn paired_item_releases_a_failed_spawn_before_retry_and_fences_reports() {
    paired_item_launch(PairedCase::Normal).await;
}

#[tokio::test]
async fn paired_item_retries_an_unconfirmed_rollback_only_for_the_same_open() {
    paired_item_launch(PairedCase::LostRollback).await;
}

#[tokio::test]
async fn paired_item_sweep_needs_host_confirmation_after_lost_rollback() {
    paired_item_launch(PairedCase::SweepLostRollback).await;
}

#[tokio::test]
async fn paired_item_keeps_the_first_delivery_when_the_host_does_not_answer() {
    paired_item_launch(PairedCase::LostDelivery).await;
}

#[tokio::test]
async fn paired_item_retries_discard_after_a_bound_prompt_expires_without_submission() {
    paired_item_launch(PairedCase::Expired).await;
}

#[tokio::test]
async fn paired_item_redelivery_after_offline_bind_links_the_session_before_reporting() {
    paired_item_launch(PairedCase::OfflineBind).await;
}

#[derive(Clone, Copy, PartialEq)]
enum PairedCase {
    Normal,
    LostRollback,
    SweepLostRollback,
    LostDelivery,
    Expired,
    OfflineBind,
}

fn paired_main(
    case: PairedCase,
    reply: impl Fn(&str, &Value) -> Option<Value> + Send + 'static,
) -> impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static {
    let main = bots_main(Mails::default(), reply);
    let offline = std::sync::atomic::AtomicBool::new(true);
    move |method, args| {
        let disconnect = match case {
            PairedCase::OfflineBind => {
                method == "command" && args["command"]["type"] == "agent_control_worker"
            }
            PairedCase::Expired => {
                method == "peerRequestOverride" && args["method"] == "host.item.worktree"
            }
            _ => false,
        };
        if disconnect && offline.swap(false, std::sync::atomic::Ordering::Relaxed) {
            return Err("[remote_offline] lost link".to_owned());
        }
        main(method, args)
    }
}

async fn paired_item_launch(case: PairedCase) {
    use crate::agentctl::service::{host::Services, paired_item::Check, types::ItemOpen};
    let lose_rollback = case == PairedCase::LostRollback;
    let lose_delivery = case == PairedCase::LostDelivery;
    let root = Scratch::new();
    let mut world = bot_world(&root.0.join("Ada").to_string_lossy());
    world["devices"] = json!([{"id":"d1","name":"Desk","state":"online"},{"id":"d2","name":"Spare","state":"online"}]);
    let receiver = Receiver::default();
    let service = receiver.clone();
    let worker_world = world.clone();
    let lost = std::sync::atomic::AtomicBool::new(lose_rollback);
    let unconfirmed = Arc::new(std::sync::atomic::AtomicBool::new(
        case == PairedCase::SweepLostRollback,
    ));
    let pending = unconfirmed.clone();
    let prompt_links = Arc::new(Mutex::new(Vec::new()));
    let observed = prompt_links.clone();
    let (control, asked) = rig_files(
        world.clone(),
        Caps {
            services: Services::PeerOverride,
            sent_marks: true,
            ..Default::default()
        },
        &Files {
            send_outbox: Some(super::super::super::JournalFile::default()),
            ..bot_files(&root)
        },
        paired_main(case, move |method, args| match method {
            "peerRequestOverride" if args["method"] == "host.item.backend" => {
                Some(json!({"kind":"omp"}))
            }
            "peerRequestOverride" if args["method"] == "host.item.fence" => Some(json!(1)),
            "peerRequestOverride" if args["method"] == "host.item.worktree" => {
                assert_eq!(args["device"], "d1");
                assert_eq!(args["params"]["discard"], true);
                let ctl = service.lock().unwrap().clone().unwrap();
                let held = ctl
                    .items()
                    .visible(ctl.now())
                    .find_map(|item| item.work.as_ref().and_then(|w| w.accepted_tab.clone()))
                    .unwrap();
                assert_eq!(args["params"]["itemTab"], held);
                if pending.load(Ordering::SeqCst) || lost.swap(false, Ordering::Relaxed) {
                    return Some(Value::Null);
                }
                Some(json!(true))
            }
            "spawn" => {
                let ctl = service.lock().unwrap().clone().unwrap();
                let effect: ItemOpen =
                    serde_json::from_value(args["request"]["itemOpen"].clone()).unwrap();
                assert_eq!(args["request"]["device"], "d1");
                assert_eq!(args["request"]["backend"]["kind"], "omp");
                let id = format!("item-{}", effect.effect_key);
                assert!(ctl.accept_item_open("bot1", &effect, &id).unwrap());
                if effect.generation == 1 && case != PairedCase::Expired {
                    // A failed spawn answered without a tab.
                    return Some(Value::Null);
                }
                let mut after = worker_world.clone();
                after["tabs"][3] =
                    tab(&id, json!({"device":"d1","openedBySession":"/s/bot.jsonl"}));
                after["windowOf"][&id] = json!("w");
                after["parents"][&id] = json!({"callerTabId":"bot1"});
                crate::ports::apply_state(ctl.host.port(), 1, &after.to_string()).unwrap();
                Some(json!({"tabId":id,"worktree":worktree("paired")}))
            }
            "command"
                if args["command"]["type"] == "get_state"
                    && args["tabId"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("item-")) =>
            {
                let ctl = service.lock().unwrap().clone().unwrap();
                let id = args["tabId"].as_str().unwrap();
                let mut after = worker_world.clone();
                after["tabs"][3] = tab(
                    id,
                    json!({"device":"d1","sessionPath":"/s/peer.jsonl","openedBySession":"/s/bot.jsonl"}),
                );
                after["tabs"][3]["webEdits"] = json!("clean");
                after["windowOf"][id] = json!("w");
                after["parents"][id] = json!({"callerTabId":"bot1"});
                crate::ports::apply_state(ctl.host.port(), 2, &after.to_string()).unwrap();
                Some(json!({"success":true,"data":{"sessionFile":"/s/peer.jsonl"}}))
            }
            "release" => {
                let ctl = service.lock().unwrap().clone().unwrap();
                crate::ports::apply_state(ctl.host.port(), 3, &worker_world.to_string()).unwrap();
                Some(json!(true))
            }
            "sentMarks" => Some(json!({"instance":"paired","journaled":[]})),
            "command" if args["command"]["type"] == "agent_control_worker" => {
                let ctl = service.lock().unwrap().clone().unwrap();
                let authorized = ctl.items().visible(ctl.now()).any(|item| {
                    item.work
                        .as_ref()
                        .is_some_and(|w| w.session.as_deref() == Some("/s/peer.jsonl"))
                });
                if !authorized {
                    return Some(
                        json!({"success":false,"error":"No owner grant for an unbound session."}),
                    );
                }
                assert_eq!(args["command"]["itemTab"], args["tabId"]);
                Some(json!({"success":true,"data":{"itemFence":1}}))
            }
            "command" if args["command"]["type"] == "prompt" => {
                assert_eq!(args["command"]["itemFirst"], args["tabId"]);
                let ctl = service.lock().unwrap().clone().unwrap();
                *observed.relock() = ctl
                    .items()
                    .visible(ctl.now())
                    .flat_map(|item| item.links.iter())
                    .filter(|link| link.kind == "session")
                    .map(|link| link.target.clone())
                    .collect();
                if case == PairedCase::Expired {
                    return Some(
                        json!({"success":false,"code":"remote_blocked","error":"The managed worker lease expired."}),
                    );
                }
                if lose_delivery {
                    return Some(
                        json!({"success":false,"code":"rpc_delivery_unknown","error":"private-detail"}),
                    );
                }
                Some(json!({"success":true}))
            }
            _ => None,
        }),
    );
    *receiver.lock().unwrap() = Some(control.clone());
    control.create_bot("Ada", None, None).unwrap();
    control.observe_bots();
    let item = add(&control, "Paired", None).await;
    let launch = async |key: &str, resent: bool| {
        let (mut args, mut call) = open(&item, key);
        call.as_mut().unwrap().resent = resent;
        args["device"] = json!("Desk");
        args["folder"] = json!("/repo");
        args["worktree"] = json!(true);
        control.run("bot1", "momo_session_open", args, call).await
    };
    let rollbacks = || {
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, args)| {
                m == "peerRequestOverride" && args["method"] == "host.item.worktree"
            })
            .count()
    };
    if case == PairedCase::SweepLostRollback {
        assert!(launch("failed", false).await.is_error);
        let receipt = || control.items().get(&item).unwrap().work.clone().unwrap();
        let held = receipt();
        assert!(held.session.is_none() && held.rollback_pending && !held.released);
        assert!(!held.authorized());
        assert_eq!(rollbacks(), 1);
        world["summaries"] = json!({"d1":[]});
        crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
        settled_pass(&control).await;
        let attempts = rollbacks();
        assert!(attempts > 1);
        assert_eq!(receipt(), held);
        unconfirmed.store(false, Ordering::SeqCst);
        settled_pass(&control).await;
        assert!(rollbacks() > attempts);
        let released = receipt();
        assert!(released.revoked && released.released && !released.rollback_pending);
        assert_eq!(released.generation, held.generation);
        assert_eq!(count(&asked, "spawn", None), 1);
        receiver.lock().unwrap().take();
        control.host.port().close();
        return;
    }
    if case == PairedCase::Expired {
        let result = launch("expired", false).await;
        assert!(result.is_error, "{}", result.text);
        let held = control.items().get(&item).unwrap().work.clone().unwrap();
        assert_eq!(held.session.as_deref(), Some("/s/peer.jsonl"));
        assert!(held.revoked && held.rollback_pending && !held.released);
        assert_eq!(count(&asked, "release", None), 1);
        assert!(control.send_outbox.as_ref().unwrap().pending().is_empty());
        assert_eq!(rollbacks(), 1);
        assert!(launch("other", false).await.is_error);
        let mut reused = world.clone();
        reused["tabs"][3] = tab("other", json!({"device":"d1","sessionPath":held.session}));
        crate::ports::apply_state(control.host.port(), 4, &reused.to_string()).unwrap();
        assert!(launch("expired", true).await.is_error);
        assert_eq!(rollbacks(), 1);
        crate::ports::apply_state(control.host.port(), 5, &world.to_string()).unwrap();
        let result = launch("expired", true).await;
        let released = control.items().get(&item).unwrap().work.clone().unwrap();
        assert!(
            released.released && !released.rollback_pending,
            "{}",
            result.text
        );
        assert_eq!(released.generation, held.generation);
        assert_eq!(rollbacks(), 2);
        assert_eq!(count(&asked, "spawn", None), 1);
        assert_eq!(count(&asked, "command", Some("prompt")), 1);
        receiver.lock().unwrap().take();
        control.host.port().close();
        return;
    }
    let mut attempts = vec![("failed", true)];
    if lose_rollback {
        attempts.extend([("different", false), ("failed", true)]);
    }
    attempts.extend([
        ("retry", lose_delivery || case == PairedCase::OfflineBind),
        ("duplicate", false),
    ]);
    for (index, (key, fails)) in attempts.into_iter().enumerate() {
        let result = launch(key, key == "failed" && index > 0).await;
        assert_eq!(result.is_error, fails, "{}", result.text);
        if key == "retry" && case == PairedCase::OfflineBind {
            assert_eq!(count(&asked, "command", Some("prompt")), 0);
            assert_eq!(control.send_outbox.as_ref().unwrap().pending().len(), 1);
            control.redeliver_sends().await.unwrap();
            control.redeliver_sends().await.unwrap();
            assert_eq!(count(&asked, "command", Some("prompt")), 1);
        } else if key == "retry" && lose_delivery {
            assert!(!result.text.contains("private-detail"));
            let pending = control.send_outbox.as_ref().unwrap().pending();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].session_path, "/s/peer.jsonl");
        } else if fails || key == "different" {
            let held = control.items().get(&item).unwrap().work.clone().unwrap();
            assert_eq!(held.released, !lose_rollback || index == 2, "{key}");
            assert_eq!(count(&asked, "spawn", None), 1);
        }
    }
    assert_eq!(count(&asked, "spawn", None), 2);
    assert_eq!(rollbacks(), if lose_rollback { 2 } else { 1 });
    assert_eq!(count(&asked, "command", Some("prompt")), 1);
    let linked = control
        .items()
        .get(&item)
        .unwrap()
        .events
        .iter()
        .filter(|event| event.kind == "linked")
        .count();
    assert_eq!(linked, 1);
    let work = control.items().get(&item).unwrap().work.clone().unwrap();
    assert_eq!(work.generation, 2);
    let id = work.accepted_tab.unwrap();
    let links = prompt_links.relock().clone();
    assert!(
        links
            .iter()
            .any(|target| target == &id || target == "/s/peer.jsonl"),
        "{links:?}"
    );
    let mut check = Check {
        item: item.clone(),
        generation: 2,
        session: "/s/peer.jsonl".to_owned(),
        mail: None,
    };
    assert!(control.owner_grants("d1", &id, &check));
    assert!(!control.owner_grants("d2", &id, &check));
    assert!(!control.owner_grants("d1", "other", &check));
    // Reopening the same file on the same device does not hand a lease
    // to another tab, even if it names the accepted tab as a former id.
    let replacement = "item-0123456789abcdef0123456789abcdef";
    world["tabs"][3] = tab(
        replacement,
        json!({"device":"d1","sessionPath":check.session,"openedBySession":"/s/bot.jsonl","formerIds":[id]}),
    );
    crate::ports::apply_state(control.host.port(), 3, &world.to_string()).unwrap();
    assert!(!control.owner_grants("d1", &id, &check));
    assert!(!control.owner_grants("d1", replacement, &check));
    world["tabs"][3] = tab(
        &id,
        json!({"device":"d1","sessionPath":check.session,"openedBySession":"/s/bot.jsonl"}),
    );
    world["windowOf"][&id] = json!("w");
    world["parents"][&id] = json!({"callerTabId":"bot1"});
    crate::ports::apply_state(control.host.port(), 4, &world.to_string()).unwrap();
    assert!(control.owner_grants("d1", &id, &check));
    check.generation = 1;
    assert!(!control.owner_grants("d1", &id, &check));
    let report = control
        .run(
            &id,
            "momo_report",
            json!({"kind":"done","text":"Verified."}),
            None,
        )
        .await;
    assert!(!report.is_error, "{}", report.text);
    let worker_events = control
        .items()
        .get(&item)
        .unwrap()
        .events
        .iter()
        .filter(|event| event.kind == "worker")
        .count();
    assert_eq!(worker_events, 1);
    check.generation = 2;
    world["tabs"][3] = tab(&id, json!({"device":"d2","sessionPath":"/s/peer.jsonl"}));
    crate::ports::apply_state(control.host.port(), 5, &world.to_string()).unwrap();
    assert!(!control.owner_grants("d2", &id, &check));
    assert!(!control.owner_grants("d1", &id, &check));
    if matches!(case, PairedCase::Normal | PairedCase::LostDelivery) {
        // Losing the tab after a submission cannot turn the original request
        // into a discard, even if its reply never arrived.
        world["tabs"].as_array_mut().unwrap().pop();
        crate::ports::apply_state(control.host.port(), 6, &world.to_string()).unwrap();
        let _ = launch("retry", true).await;
        assert_eq!(rollbacks(), 1);
        assert_eq!(count(&asked, "spawn", None), 2);
    }
    receiver.lock().unwrap().take();
    control.host.port().close();
}

#[tokio::test]
async fn paired_item_requires_a_first_message_before_host_lookup_or_reservation() {
    let root = Scratch::new();
    let mut world = bot_world(&root.0.join("Ada").to_string_lossy());
    world["devices"] = json!([{"id":"d1","name":"Desk","state":"online"}]);
    let (control, asked) = rig_files(
        world,
        Caps {
            services: super::super::super::host::Services::PeerOverride,
            ..Default::default()
        },
        &bot_files(&root),
        bots_main(Mails::default(), |_, _| None),
    );
    control.create_bot("Ada", None, None).unwrap();
    control.observe_bots();
    let item = add(&control, "Paired", None).await;
    for mut args in [
        json!({}),
        json!({"message":""}),
        json!({"message":" \n\t","mode":"goal"}),
        json!({"model":"review"}),
    ] {
        args["item"] = json!(item);
        args["device"] = json!("Desk");
        args["worktree"] = json!(true);
        args["folder"] = json!("/repo");
        let reply = control.run("bot1", "momo_session_open", args, None).await;
        assert!(
            reply.is_error && reply.text.contains("first message"),
            "{}",
            reply.text
        );
        assert!(control.items().get(&item).unwrap().work.is_none());
    }
    assert_eq!(count(&asked, "peerRequestOverride", None), 0);
    assert_eq!(count(&asked, "spawn", None), 0);
    control.host.port().close();
}

#[tokio::test]
async fn paired_item_fence_distinguishes_unsupported_denied_and_lost_links_before_spawn() {
    for (error, expected) in [
        ("unsupported", "update"),
        ("remote_blocked", "permission"),
        ("remote_offline", "offline"),
    ] {
        let root = Scratch::new();
        let mut world = bot_world(&root.0.join("Ada").to_string_lossy());
        world["devices"] = json!([{"id":"d1","name":"Desk","state":"online"}]);
        let main = bots_main(Mails::default(), |_, _| None);
        let (control, asked) = rig_files(
            world,
            Caps {
                services: super::super::super::host::Services::PeerOverride,
                ..Default::default()
            },
            &bot_files(&root),
            move |method, args| match method {
                "peerRequestOverride" if args["method"] == "host.item.backend" => {
                    Ok(json!({"kind":"omp"}))
                }
                "peerRequestOverride" if args["method"] == "host.item.fence" => {
                    Err(format!("[{error}] private-detail"))
                }
                _ => main(method, args),
            },
        );
        control.create_bot("Ada", None, None).unwrap();
        control.observe_bots();
        let item = add(&control, "Paired", None).await;
        let (mut args, call) = open(&item, "paired");
        args["device"] = json!("Desk");
        let reply = control.run("bot1", "momo_session_open", args, call).await;
        assert!(
            reply.is_error && reply.text.to_lowercase().contains(expected),
            "{}",
            reply.text
        );
        assert!(!reply.text.contains("private-detail"));
        assert_eq!(count(&asked, "spawn", None), 0);
        assert!(control.items().get(&item).unwrap().work.is_none());
        control.host.port().close();
    }
}

#[tokio::test]
async fn paired_settings_use_only_authorized_app_rpc_and_never_return_a_secret() {
    let mut state = family();
    state["devices"] = json!([{"id":"d1","name":"Desk","state":"online"}]);
    state["tabs"][1]["device"] = json!("d1");
    let (control, asked) = rig(
        state,
        Caps {
            app_ports: true,
            ..Default::default()
        },
        main_of(|method, args| {
            if method != "appPorts.rpc" {
                return None;
            }
            assert_eq!(args["tabId"], "alpha001");
            let data = match args["command"]["type"].as_str().unwrap() {
                "get_settings_schema" => {
                    json!({"entries":[{"path":"compaction.reserveTokens","type":"number","value":2222},{"path":"search.apiKey","type":"string","value":"private-detail","secret":true}]})
                }
                "get_settings" => json!({"values":{"compaction.reserveTokens":2222}}),
                _ => return None,
            };
            Some(json!({"success":true,"data":data}))
        }),
    );
    for (path, fails) in [("compaction.reserveTokens", false), ("search.apiKey", true)] {
        let (text, error) = run(
            &control,
            "momo_app",
            json!({"action":"omp_settings.get","args":{"device":"Desk","paths":[path]}}),
        )
        .await;
        assert_eq!(error, fails, "{text}");
        assert!(!text.contains("private-detail"));
        if !fails {
            assert!(text.contains("2222"), "{text}");
        }
    }
    assert_eq!(count(&asked, "appPorts.rpc", Some("get_settings")), 1);
    assert_eq!(count(&asked, "command", Some("get_settings_schema")), 0);
    control.host.port().close();
}
