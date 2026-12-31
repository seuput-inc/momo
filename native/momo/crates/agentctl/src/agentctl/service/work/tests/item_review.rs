//! #762: a cross review opened on an item whose worker finished. The item's reservation answered every later open with
//! its receipt, so a bot opened its reviewer without the item and the board drew it as a row of its own. A review (or a
//! one-off check) now joins the item beside the worker that holds it: the worker keeps its reservation, its link and
//! its branch, and the reviewer's end changes none of them.

use super::bot_flow::worker_main;
use super::*;
use crate::agentctl::service::CallId;

const TREE: &str = "/w/agent-755";
const BRANCH: &str = "momo/agent/agent-755";
const WORK: &str = "/s/work.jsonl";
const LOOK: &str = "/s/look.jsonl";

/// Ada's chat with its worker `work1` in a worktree of its own (`worker` overrides it) and the reviewer's tab `look1`.
fn world(folder: &str, worker: Value, look: Value) -> Value {
    let mut world = bot_world(folder);
    let mut work = tab(
        "work1",
        json!({ "title": "Work", "sessionPath": WORK, "cwd": TREE, "worktree": worktree(BRANCH) }),
    );
    work["worktree"]["path"] = json!(TREE);
    for (key, value) in worker.as_object().cloned().unwrap_or_default() {
        work[key] = value;
    }
    let mut reviewer = tab(
        "look1",
        json!({ "title": "Cross review", "sessionPath": LOOK, "cwd": TREE }),
    );
    for (key, value) in look.as_object().cloned().unwrap_or_default() {
        reviewer[key] = value;
    }
    world["tabs"][3] = work;
    world["tabs"].as_array_mut().unwrap().push(reviewer);
    world["windowOf"]["look1"] = json!("w");
    world["parents"] =
        json!({ "work1": { "callerTabId": "bot1" }, "look1": { "callerTabId": "bot1" } });
    world
}

/// `world` with the worker and the reviewer in a checkout of this computer, for a test whose tabs call `momo_skill`: it
/// takes only a local chat whose folder is absolute here, as main's always is, and `TREE` has no drive on Windows.
fn world_here(root: &Scratch, folder: &str, worker: Value, look: Value) -> Value {
    let tree = json!(root.0.join("w").join("agent-755"));
    let mut world = world(folder, worker, look);
    for tab in world["tabs"].as_array_mut().unwrap() {
        if matches!(tab["tabId"].as_str(), Some("work1" | "look1")) {
            tab["cwd"] = tree.clone();
        }
    }
    world["tabs"][3]["worktree"]["path"] = tree;
    world
}

/// The item to close when main is next asked for this (`spawn`, or a command's type).
type ClosesAt = Arc<Mutex<Option<(&'static str, AgentControl, String)>>>;

/// Ada with item #1 held by `work1`; every further spawn is the reviewer's tab, which main accepts for no item. The
/// bot's folder, its id, the item's id.
async fn assigned(root: &Scratch) -> (AgentControl, Asked, String, String, String) {
    assigned_closing(root, ClosesAt::default(), json!({})).await
}

async fn assigned_closing(
    root: &Scratch,
    closes: ClosesAt,
    mut worker: Value,
) -> (AgentControl, Asked, String, String, String) {
    let receiver: Arc<Mutex<Option<AgentControl>>> = Arc::default();
    let opens_worker = worker_main(receiver.clone());
    let assigning = receiver.clone();
    let (control, asked, bot) = ada_in(
        root,
        &bot_files(root),
        Mails::default(),
        move |method, args| {
            let mut closes = closes.lock().unwrap();
            if closes
                .as_ref()
                .is_some_and(|(at, ..)| *at == method || args["command"]["type"] == *at)
            {
                let (_, control, item) = closes.take().unwrap();
                control
                    .items()
                    .change(&item, |item| item.status = "done".into())
                    .unwrap();
            }
            drop(closes);
            match method {
                "landing" => return Some(json!({"hasWork":false,"landed":true,"clean":true})),
                "removeSafeWorktree" => return Some(json!({"removal":"removed"})),
                _ => {}
            }
            let ordinary = match method {
                "spawn" => assigning.lock().unwrap().is_none(),
                "command" => match args["command"]["type"].as_str() {
                    Some("agent_control_worker") => args["command"]["managed"].is_null(),
                    kind => kind == Some("abort"),
                },
                _ => false,
            };
            if !ordinary {
                return opens_worker(method, args);
            }
            Some(if method == "spawn" {
                json!({ "tabId": "look1" })
            } else {
                json!({ "success": true, "data": {} })
            })
        },
    )
    .await;
    *receiver.lock().unwrap() = Some(control.clone());
    let folder = control.bot_named("Ada").unwrap().folder;
    show(&control, &world(&folder, json!({}), json!({})));
    let item = added(&control, &bot, "#1", "Stream the journal").await;
    worker["item"] = json!(item);
    worker["worktree"] = json!(false);
    let opened = open(&control, worker, None).await;
    assert!(!opened.is_error, "{}", opened.text);
    receiver.lock().unwrap().take();
    // The child's transcript holds its first brief.
    control.mailbox.seed("work1", 1);
    (control, asked, folder, bot, item)
}

/// A new item on the board, which takes the next `number`.
async fn added(control: &AgentControl, bot: &str, number: &str, title: &str) -> String {
    let added = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "add", "title": title }),
            None,
        )
        .await;
    assert!(!added.is_error, "{}", added.text);
    let items = control.items();
    items.find(bot, number).unwrap().unwrap().id.clone()
}

/// Main's next state. A state whose number is not above the last one's is dropped, so each takes a new one.
fn show(control: &AgentControl, world: &Value) {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    crate::ports::apply_state(control.host.port(), seq, &world.to_string()).unwrap();
    control.observe_bots();
}

async fn open(
    control: &AgentControl,
    mut args: Value,
    call: Option<(&str, bool)>,
) -> crate::agentctl::service::ToolOutcome {
    args["message"] = json!("Go.");
    let call = call.map(|(id, resent)| CallId {
        id: id.into(),
        resent,
        local_session: None,
    });
    control.run("bot1", "momo_session_open", args, call).await
}

async fn done(control: &AgentControl, tab: &str, text: &str) {
    let sent = control
        .run(
            tab,
            "momo_report",
            json!({ "kind": "done", "text": text, "id": format!("done-{tab}-{text}") }),
            None,
        )
        .await;
    assert!(!sent.is_error, "{}", sent.text);
}

/// The sessions an item links, in the order they joined it.
fn links(control: &AgentControl, item: &str) -> Vec<String> {
    control
        .items()
        .get(item)
        .unwrap()
        .links
        .iter()
        .filter(|link| link.kind == "session")
        .map(|link| link.target.clone())
        .collect()
}

/// The commands of `kind` that `tab` was sent.
fn sent(asked: &Asked, tab: &str, kind: &str) -> Vec<Value> {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, args)| {
            method == "command" && args["tabId"] == tab && args["command"]["type"] == kind
        })
        .map(|(_, args)| args["command"].clone())
        .collect()
}

fn spawns(asked: &Asked) -> Vec<Value> {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, _)| method == "spawn")
        .map(|(_, args)| args["request"].clone())
        .collect()
}

#[tokio::test]
async fn a_review_assignment_is_identified_even_when_it_owns_the_branch() {
    let root = Scratch::new();
    let (control, _, folder, bot, _) =
        assigned_closing(&root, ClosesAt::default(), json!({ "model": "review" })).await;
    show(
        &control,
        &world(
            &folder,
            json!({ "busy": true, "status": "running" }),
            json!({}),
        ),
    );
    let feed = control
        .items_query_from(&json!({ "protocol": 2, "action": "itemsFeed" }))
        .unwrap();
    let board = home(&control, &bot).await;
    for workers in [&feed["bots"][0]["workers"], &board["workers"]] {
        let row = workers
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["session"] == WORK)
            .unwrap();
        assert_eq!(row["holdsItem"], true);
        assert_eq!(row["reviewer"], true);
        assert_eq!(row["state"], "working");
    }
}

#[tokio::test]
async fn only_a_worker_with_a_waiting_successor_or_review_gets_check_priority() {
    let root = Scratch::new();
    let (control, _, _, bot, id) = assigned(&root).await;
    let worker = control.host.state().tabs[3].clone();
    assert!(!control.worker_blocks_work(&worker));
    let next = added(&control, &bot, "#2", "Dependent").await;
    control
        .items()
        .change(&next, |row| row.after = Some(id))
        .unwrap();
    assert!(control.worker_blocks_work(&worker));
    control
        .items()
        .change(&next, |row| row.status = "done".into())
        .unwrap();
    assert!(!control.worker_blocks_work(&worker));
    done(&control, "work1", "Built.").await;
    let result = open(&control, json!({"item":"#1", "model":"review"}), None).await;
    assert!(!result.is_error, "{}", result.text);
    let state = control.host.state();
    assert!(control.worker_blocks_work(state.tabs.iter().find(|t| t.tab_id == "look1").unwrap()));
    control.host.port().close();
}

#[tokio::test]
async fn finished_work_wakes_its_bot_once_after_a_stall_or_three_distinct_reviews() {
    for stall in [true, false] {
        let root = Scratch::new();
        let (control, asked, _, _, id) = assigned(&root).await;
        done(&control, "work1", "Built.").await;
        let worker = control.host.state().tabs[3].clone();
        let before = mails_to(&asked, "bot1").len();
        let review = async |report: &str| {
            control
                .item_worker_report(&worker, "review", "APPROVE", report, None)
                .await
                .unwrap();
        };
        review("first").await;
        review("second").await;
        review("second").await;
        control.bots_tick().await;
        while control.mem().bot_ticking {
            tokio::task::yield_now().await;
        }
        assert_eq!(mails_to(&asked, "bot1").len(), before);
        if stall {
            control
                .items()
                .change(&id, |row| row.touched -= 600_000.0)
                .unwrap();
        } else {
            review("third").await;
        }
        control.bots_tick().await;
        while control.mem().bot_ticking {
            tokio::task::yield_now().await;
        }
        control.bots_tick().await;
        while control.mem().bot_ticking {
            tokio::task::yield_now().await;
        }
        let mails = mails_to(&asked, "bot1");
        assert_eq!(mails.len(), before + 1);
        assert_eq!(mails[before]["delivery"]["triggerTurn"], true);
        assert!(mails[before]["content"].as_str().unwrap().contains("#1"));
        assert_eq!(control.items().get(&id).unwrap().status, "working");
        control.host.port().close();
    }
}

#[tokio::test]
async fn a_review_joins_the_item_beside_the_finished_worker_that_holds_it() {
    let root = Scratch::new();
    let (control, asked, folder, bot, item) = assigned(&root).await;
    done(&control, "work1", "Streams the journal.").await;
    let held = control.items().get(&item).unwrap().work.clone().unwrap();
    assert_eq!(held.session.as_deref(), Some(WORK));

    let review = json!({ "item": "#1", "model": "review", "throwaway": true, "worktree": false });
    let opened = open(&control, review, Some(("review-1", false))).await;
    assert!(!opened.is_error, "{}", opened.text);
    assert!(opened.text.contains("look1"), "{}", opened.text);

    // An ordinary session in the worker's checkout: it reserves nothing and makes no worktree.
    let asked_of_main = spawns(&asked);
    assert_eq!(asked_of_main.len(), 2, "{asked_of_main:?}");
    assert!(asked_of_main[1]["itemOpen"].is_null(), "{asked_of_main:?}");
    assert_eq!(asked_of_main[1]["folder"], TREE);
    assert!(asked_of_main[1]["worktree"].is_null(), "{asked_of_main:?}");

    // The item names both, and the worker holds it exactly as before.
    show(
        &control,
        &world(
            &folder,
            json!({}),
            json!({ "busy": true, "status": "running" }),
        ),
    );
    assert_eq!(links(&control, &item), [WORK, LOOK]);
    assert_eq!(control.items().get(&item).unwrap().work, Some(held.clone()));
    let home = control
        .items_query_from(&json!({ "protocol": 2, "action": "itemsFeed" }))
        .unwrap();
    assert_eq!(home["open"][0]["live"], true, "{home}");
    let home = control
        .items_answer_from(&json!({ "protocol": 2, "action": "botHome", "bot": bot }))
        .await
        .unwrap();
    let worker = |session: &str| {
        home["workers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["session"] == session)
            .cloned()
            .unwrap_or_else(|| panic!("no worker {session}: {home}"))
    };
    assert_eq!(worker(WORK)["itemNumber"], 1);
    assert_eq!(worker(WORK)["branch"], BRANCH);
    assert_eq!(worker(WORK)["state"], "idle");
    // Only the reservation tells them apart when the worker has no branch, or the reviewer has one.
    assert_eq!(worker(WORK)["holdsItem"], true);
    assert_eq!(worker(LOOK)["itemNumber"], 1);
    assert!(worker(LOOK)["holdsItem"].is_null(), "{home}");
    assert_eq!(worker(LOOK)["branch"], Value::Null);
    assert_eq!(worker(LOOK)["cwd"], TREE);
    assert_eq!(worker(LOOK)["state"], "working");

    // Its end is not the item's result: the row waits for its merge again.
    show(&control, &world(&folder, json!({}), json!({})));
    done(&control, "look1", "Approved.").await;
    let row = control.items().get(&item).unwrap().clone();
    assert_eq!(row.work, Some(held));
    assert_eq!(row.status, "working");
    let results: Vec<_> = row
        .events
        .iter()
        .filter(|event| event.kind == "worker")
        .map(|event| event.link.clone().unwrap_or_default())
        .collect();
    assert_eq!(results, [WORK]);
    let feed = control
        .items_query_from(&json!({ "protocol": 2, "action": "itemsFeed" }))
        .unwrap();
    assert_eq!(feed["open"][0]["workerDone"], true, "{feed}");
}

#[tokio::test]
async fn only_a_follow_up_on_finished_work_joins_the_item() {
    let root = Scratch::new();
    let (control, asked, folder, _, item) = assigned(&root).await;
    let review = json!({ "item": item, "model": "review", "worktree": false });

    // The worker is still at its first turn: there is nothing to review, and the receipt says who holds the item.
    show(
        &control,
        &world(
            &folder,
            json!({ "busy": true, "status": "running", "busySince": 1000.0 }),
            json!({}),
        ),
    );
    let early = open(&control, review.clone(), Some(("early", false))).await;
    assert!(
        early.text.contains("held on this computer"),
        "{}",
        early.text
    );

    // Its report ends that, even while its turn is still closing. A worker is no follow-up: the item has one already.
    done(&control, "work1", "Built.").await;
    let second = open(
        &control,
        json!({ "item": item, "worktree": false }),
        Some(("second", false)),
    )
    .await;
    assert!(
        second.text.contains("held on this computer"),
        "{}",
        second.text
    );
    assert_eq!(spawns(&asked).len(), 1);

    // A call sent again after its answer was lost may have opened its reviewer already: it opens no second one.
    let again = open(&control, review.clone(), Some(("lost", true))).await;
    assert!(again.is_error, "{}", again.text);
    assert_eq!(spawns(&asked).len(), 1);

    let joined = open(&control, review, Some(("review-1", false))).await;
    assert!(!joined.is_error, "{}", joined.text);
    assert_eq!(spawns(&asked).len(), 2);
}

#[tokio::test]
async fn a_reviewer_still_waiting_for_its_session_id_keeps_its_link() {
    let root = Scratch::new();
    let (control, _, folder, _, item) = assigned(&root).await;
    done(&control, "work1", "Built.").await;
    let pending = world(
        &folder,
        json!({}),
        json!({ "sessionPath": "momo-pending-look" }),
    );
    show(&control, &pending);
    let opened = open(
        &control,
        json!({ "item": item, "model": "review", "worktree": false }),
        Some(("review-1", false)),
    )
    .await;
    assert!(!opened.is_error, "{}", opened.text);
    // The CLI names its conversation only once its first turn ran.
    show(&control, &pending);
    show(&control, &world(&folder, json!({}), json!({})));
    assert_eq!(links(&control, &item), [WORK, LOOK]);
}

#[tokio::test]
async fn a_review_linked_by_hand_stands_beside_the_worker() {
    for path in [LOOK, "momo-pending-look"] {
        let root = Scratch::new();
        let (control, _, folder, _, item) = assigned(&root).await;
        done(&control, "work1", "Built.").await;
        let held = control.items().get(&item).unwrap().work.clone();
        let opening = world(&folder, json!({}), json!({ "sessionPath": path }));
        show(&control, &opening);
        let linked = control
            .run(
                "bot1",
                "momo_item",
                json!({ "action": "link", "item": "#1", "session": "look1" }),
                None,
            )
            .await;
        assert!(!linked.is_error, "{}", linked.text);
        show(&control, &opening);
        show(&control, &world(&folder, json!({}), json!({})));
        assert_eq!(links(&control, &item), [WORK, LOOK], "{path}");
        assert_eq!(control.items().get(&item).unwrap().work, held);
    }
}

#[tokio::test]
async fn a_review_waits_for_the_item_s_predecessor_like_any_open() {
    let root = Scratch::new();
    let (control, asked, _, bot, item) = assigned(&root).await;
    done(&control, "work1", "Built.").await;
    added(&control, &bot, "#2", "Land the schema").await;
    let set = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "set", "item": "#1", "after": "#2" }),
            None,
        )
        .await;
    assert!(!set.is_error, "{}", set.text);
    for (call, how) in [
        ("role", json!({ "model": "review" })),
        ("one-off", json!({ "throwaway": true })),
        ("both", json!({ "model": "review", "throwaway": true })),
    ] {
        let mut args = how;
        args["item"] = json!(item);
        args["worktree"] = json!(false);
        let blocked = open(&control, args, Some((call, false))).await;
        assert!(blocked.is_error, "{call}: {}", blocked.text);
        assert!(
            blocked.text.contains("Item #1 waits for #2"),
            "{call}: {}",
            blocked.text
        );
    }
    assert_eq!(spawns(&asked).len(), 1);
    assert_eq!(links(&control, &item), [WORK]);

    let first = control
        .run(
            "bot1",
            "momo_item",
            json!({ "action": "done", "item": "#2" }),
            None,
        )
        .await;
    assert!(!first.is_error, "{}", first.text);
    let opened = open(
        &control,
        json!({ "item": item, "model": "review" }),
        Some(("now", false)),
    )
    .await;
    assert!(!opened.is_error, "{}", opened.text);
    assert_eq!(spawns(&asked).len(), 2);
}

#[tokio::test]
async fn a_worker_back_at_work_is_not_reviewed_on_its_earlier_report() {
    let running = |since: f64| json!({ "busy": true, "status": "running", "busySince": since });
    let root = Scratch::new();
    let (control, asked, folder, _, item) = assigned(&root).await;
    let review = json!({ "item": item, "model": "review", "worktree": false });
    let refused = async |call: &str| {
        let refused = open(&control, review.clone(), Some((call, false))).await;
        assert!(
            refused.text.contains("held on this computer"),
            "{call}: {}",
            refused.text
        );
        assert_eq!(spawns(&asked).len(), 1, "{call}");
    };
    show(&control, &world(&folder, running(1000.0), json!({})));
    done(&control, "work1", "Built.").await;
    show(&control, &world(&folder, json!({}), json!({})));

    // Changes were asked for: first its omp is still starting for them, then it works on them.
    control.mailbox.issue("work1", 2);
    show(
        &control,
        &world(&folder, json!({ "status": "asleep" }), json!({})),
    );
    refused("not started").await;
    // Its omp is up and shows no turn, and its transcript does not hold the request yet.
    show(&control, &world(&folder, json!({}), json!({})));
    refused("not received").await;
    control.mailbox.seed("work1", 2);
    show(&control, &world(&folder, running(2000.0), json!({})));
    refused("reworking").await;

    // It reports them done: its turn may still be closing.
    done(&control, "work1", "Reworked.").await;
    // Somebody wrote to it in its own tab: a later turn, which no report answers.
    show(&control, &world(&folder, running(3000.0), json!({})));
    refused("another turn").await;
    for (at, state) in [("closing", running(2000.0)), ("at rest", json!({}))] {
        show(&control, &world(&folder, state, json!({})));
        let before = spawns(&asked).len();
        let opened = open(&control, review.clone(), Some((at, false))).await;
        assert!(!opened.is_error, "{at}: {}", opened.text);
        assert_eq!(spawns(&asked).len(), before + 1, "{at}");
    }
}

#[tokio::test]
async fn a_worker_handed_more_work_is_not_reviewed_before_its_turn_shows() {
    let root = Scratch::new();
    let (control, asked, folder, _, item) = assigned(&root).await;
    let ended =
        |run: u64| json!({ "lastRun": { "id": run, "stopReason": "stop", "reply": "Ok." } });
    show(&control, &world(&folder, ended(7), json!({})));
    done(&control, "work1", "Built.").await;
    let handed = control
        .run(
            "bot1",
            "momo_session_send",
            json!({ "session": "work1", "message": "Change it." }),
            None,
        )
        .await;
    assert!(!handed.is_error, "{}", handed.text);
    // Its transcript has the request: the tab still shows the turn that ended before it.
    control.mailbox.seed("work1", 2);
    let review = json!({ "item": item, "model": "review", "worktree": false });
    let early = open(&control, review.clone(), Some(("early", false))).await;
    assert!(
        early.text.contains("held on this computer"),
        "{}",
        early.text
    );
    assert_eq!(spawns(&asked).len(), 1);

    // That turn ended without a report: its work can be looked at.
    show(&control, &world(&folder, ended(8), json!({})));
    let opened = open(&control, review, Some(("review-1", false))).await;
    assert!(!opened.is_error, "{}", opened.text);
    assert_eq!(spawns(&asked).len(), 2);
}

#[tokio::test]
async fn an_open_past_the_worker_budget_keeps_its_request() {
    use crate::agentctl::service::sessions::queue::{host_budget, kick, set_test_budget};
    if !isolated("MOMO_TEST_REVIEW_QUEUE") {
        return;
    }
    let root = Scratch::new();
    let (control, asked, folder, bot, item) = assigned(&root).await;
    done(&control, "work1", "Built.").await;
    let mails = || -> Vec<String> {
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, args)| {
                method == "mail" && args.to_string().contains("reached a free worker slot")
            })
            .map(|(_, args)| args.to_string())
            .collect()
    };
    // Queued while every slot is taken, then started: the mail that says how it went.
    let queued = async |args: Value, call: (&str, bool)| {
        let before = mails().len();
        let mut full = host_budget();
        full.active = full.code;
        set_test_budget(Some(full));
        let waits = open(&control, args, Some(call)).await;
        assert!(waits.text.contains("Queued"), "{}", waits.text);
        set_test_budget(None);
        kick();
        for _ in 0..500 {
            if mails().len() > before {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        mails().get(before).cloned().expect("no mail")
    };
    let review = json!({ "item": item, "model": "review" });

    // Its first try may have opened the reviewer already: the turn it waited for changes nothing about that.
    let again = queued(review.clone(), ("lost", true)).await;
    assert!(again.contains("may already have run"), "{again}");
    assert_eq!(spawns(&asked).len(), 1);

    let first = queued(review, ("review-1", false)).await;
    assert!(first.contains("look1"), "{first}");
    assert_eq!(spawns(&asked).len(), 2);
    show(&control, &world(&folder, json!({}), json!({})));
    assert_eq!(links(&control, &item), [WORK, LOOK]);

    // A worker's reservation names the call too, so that call sent again finds it.
    let next = added(&control, &bot, "#2", "Store the journal").await;
    queued(
        json!({ "item": next, "worktree": false }),
        ("worker-2", false),
    )
    .await;
    let reserved = control.items().get(&next).unwrap().work.clone().unwrap();
    assert_eq!(reserved.request.unwrap().id, "worker-2");
    control.host.port().close();
}

/// A repository `name` under `root`, and a linked worktree of it: the folders as git lays them out.
fn repository(root: &Scratch, name: &str) -> (String, String) {
    let repo = root.0.join(name);
    let tree = root.0.join(format!("{name}-tree"));
    let admin = repo.join(".git/worktrees/tree");
    std::fs::create_dir_all(&admin).unwrap();
    std::fs::create_dir_all(repo.join("native")).unwrap();
    std::fs::create_dir_all(tree.join("native")).unwrap();
    std::fs::write(tree.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
    let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
    (text(&repo), text(&tree))
}

#[tokio::test]
async fn a_review_that_names_no_worktree_reads_the_worker_s_checkout() {
    let root = Scratch::new();
    let (control, asked, folder, bot, item) = assigned(&root).await;
    let (repo, tree) = repository(&root, "app");
    let (other, _) = repository(&root, "other");
    let inside = format!("{tree}/native");
    let at_tree = json!({
        "cwd": tree,
        "worktree": { "name": BRANCH, "branch": BRANCH, "baseCwd": repo, "path": tree },
    });
    show(&control, &world(&folder, at_tree.clone(), json!({})));
    done(&control, "work1", "Built.").await;
    let mut calls = 0;
    let mut asked_for = async |how: Value| {
        let mut args = how;
        args["item"] = json!(item);
        args["model"] = json!("review");
        calls += 1;
        let opened = open(&control, args, Some((&format!("review-{calls}"), false))).await;
        assert!(!opened.is_error, "{}", opened.text);
        let mark = sent(&asked, "look1", "agent_control_worker").pop().unwrap();
        (spawns(&asked).pop().unwrap(), mark)
    };
    for (named, opens) in [
        (None, &tree),
        // The project the checkout is from, or a part of it: a bot names it in every open.
        (Some(repo.clone()), &tree),
        (Some(format!("{repo}/native")), &tree),
        (Some(inside.clone()), &inside),
        (Some(other.clone()), &other),
    ] {
        let mut how = json!({});
        if let Some(named) = &named {
            how["folder"] = json!(named);
        }
        let (spawn, mark) = asked_for(how).await;
        assert_eq!(spawn["folder"], **opens, "{named:?}");
        assert!(spawn["worktree"].is_null(), "{named:?}: {spawn}");
        // It is told so: a worker that was not would make itself a checkout before its first edit.
        assert_eq!(mark["worktree"], false, "{named:?}: {mark}");
    }
    // What the caller says about the worktree holds.
    let (own, _) = asked_for(json!({ "folder": repo, "worktree": true })).await;
    assert_eq!(own["folder"], *repo);
    assert!(own["worktree"].is_object(), "{own}");
    let (named, _) = asked_for(json!({ "folder": repo, "worktree": false })).await;
    assert_eq!(named["folder"], *repo);

    // The worker's tab closed and left its checkout.
    let mut gone = world(&folder, at_tree, json!({}));
    gone["tabs"].as_array_mut().unwrap().remove(3);
    show(&control, &gone);
    let (spawn, _) = asked_for(json!({ "folder": repo })).await;
    assert_eq!(spawn["folder"], *tree);
    assert!(spawn["worktree"].is_null(), "{spawn}");

    // A review nobody's work waits for is its item's own worker, isolated like any other.
    let next = added(&control, &bot, "#2", "Audit the store").await;
    let alone = json!({ "item": next, "model": "review", "folder": repo });
    open(&control, alone, Some(("alone", false))).await;
    let spawn = spawns(&asked).pop().unwrap();
    assert_eq!(spawn["itemOpen"]["item"], next.as_str(), "{spawn}");
    assert!(spawn["worktree"].is_object(), "{spawn}");
}

#[tokio::test]
async fn a_review_of_a_paired_worker_opens_on_its_computer() {
    let root = Scratch::new();
    let (control, asked, folder, _, item) = assigned(&root).await;
    done(&control, "work1", "Built.").await;
    let mut held = control.items().get(&item).unwrap().work.clone().unwrap();
    held.device = Some("peer".into());
    control.items().commit_work(&item, held).unwrap();
    let mut there = world(
        &folder,
        json!({ "device": "peer" }),
        json!({ "device": "peer" }),
    );
    there["devices"] = json!([{ "id": "peer", "name": "Peer", "state": "offline" }]);
    let here = there["tabs"].as_array_mut().unwrap().remove(3);

    // Its computer is out of reach, and its tabs with it: nobody can say whether it works.
    show(&control, &there);
    let review = json!({ "item": item, "model": "review" });
    let unknown = open(&control, review.clone(), Some(("offline", false))).await;
    assert!(unknown.text.contains("held on"), "{}", unknown.text);
    assert_eq!(spawns(&asked).len(), 1);

    there["tabs"].as_array_mut().unwrap().insert(3, here);
    there["devices"][0]["state"] = json!("online");
    show(&control, &there);
    let opened = open(&control, review, Some(("online", false))).await;
    assert!(!opened.is_error, "{}", opened.text);
    let spawn = spawns(&asked).pop().unwrap();
    assert_eq!(spawn["device"], "peer", "{spawn}");
    assert_eq!(spawn["folder"], TREE);
    assert!(spawn["worktree"].is_null(), "{spawn}");
}

#[tokio::test]
async fn a_review_of_a_paired_worker_reads_its_checkout_whatever_project_the_open_names() {
    let root = Scratch::new();
    let (control, asked, folder, _, item) = assigned(&root).await;
    done(&control, "work1", "Built.").await;
    let mut held = control.items().get(&item).unwrap().work.clone().unwrap();
    held.device = Some("peer".into());
    control.items().commit_work(&item, held).unwrap();
    let mut there = world(
        &folder,
        json!({ "device": "peer" }),
        json!({ "device": "peer" }),
    );
    there["devices"] = json!([{ "id": "peer", "name": "Peer", "state": "online" }]);
    show(&control, &there);
    let mut calls = 0;
    let mut asked_for = async |how: Value| {
        let mut args = how;
        args["item"] = json!(item);
        args["model"] = json!("review");
        calls += 1;
        let opened = open(&control, args, Some((&format!("review-{calls}"), false))).await;
        assert!(!opened.is_error, "{}", opened.text);
        spawns(&asked).pop().unwrap()
    };
    let inside = format!("{TREE}/native");
    for (how, opens) in [
        (json!({}), TREE),
        // The worker's worktree was made from `/repo` there; here the same project may be anywhere.
        (json!({ "folder": "/repo" }), TREE),
        (json!({ "folder": "/home/ada/repo" }), TREE),
        (json!({ "folder": inside }), &inside),
        (json!({ "folder": format!("{TREE}/../agent-7") }), TREE),
        (json!({ "folder": "/repo/native", "device": "Peer" }), TREE),
        // Another project of that computer, which the caller named itself.
        (json!({ "folder": "/docs", "device": "Peer" }), "/docs"),
    ] {
        let spawn = asked_for(how.clone()).await;
        assert_eq!(spawn["device"], "peer", "{how}: {spawn}");
        assert_eq!(spawn["folder"], opens, "{how}: {spawn}");
        assert!(spawn["worktree"].is_null(), "{how}: {spawn}");
    }
    // What the caller says about the place holds.
    let mut here = there.clone();
    here["tabs"].as_array_mut().unwrap().last_mut().unwrap()["device"] = Value::Null;
    show(&control, &here);
    for how in [
        json!({ "folder": "/repo", "worktree": false }),
        json!({ "folder": "/repo", "device": "this computer" }),
    ] {
        let spawn = asked_for(how.clone()).await;
        assert!(spawn["device"].is_null(), "{how}: {spawn}");
        assert_eq!(spawn["folder"], "/repo", "{how}: {spawn}");
    }

    // The worker's tab closed: the bot's record of it says where its work is.
    there["tabs"].as_array_mut().unwrap().remove(3);
    show(&control, &there);
    for how in [json!({}), json!({ "folder": "/repo" })] {
        let spawn = asked_for(how.clone()).await;
        assert_eq!(spawn["device"], "peer", "{how}: {spawn}");
        assert_eq!(spawn["folder"], TREE, "{how}: {spawn}");
    }
}

/// Ada's home as the host answers it: what the bot Home draws its rows from.
async fn home(control: &AgentControl, bot: &str) -> Value {
    control
        .items_answer_from(&json!({ "protocol": 2, "action": "botHome", "bot": bot }))
        .await
        .unwrap()
}

#[tokio::test]
async fn owner_stop_pauses_the_assignment_without_releasing_it() {
    for stage in ["working", "review", "merge"] {
        let root = Scratch::new();
        let (control, asked, folder, bot, item) = assigned(&root).await;
        let set = control
            .run(
                "bot1",
                "momo_item",
                json!({"action":"set","item":"#1","status":stage}),
                None,
            )
            .await;
        assert!(!set.is_error, "{}", set.text);
        show(
            &control,
            &world(&folder, json!({"busy":true,"status":"running"}), json!({})),
        );
        let before = control.items().committed_get(&item).unwrap();
        assert_eq!(before.bot_status(), stage);
        control
            .bots_command(json!({"action":"stopWorker","id":bot,"session":WORK}))
            .await
            .unwrap();
        let paused = control.items().committed_get(&item).unwrap();
        assert_eq!(paused.status, "waiting");
        assert!(paused.stage.is_none());
        assert_eq!(paused.wait.as_ref().unwrap().text, "일시정지");
        assert_eq!(paused.work, before.work);
        assert_eq!(paused.links, before.links);
        assert_eq!(
            sent(&asked, "work1", "abort")[0]["origin"]["surface"],
            "bot-worker-stop"
        );
    }
}

#[tokio::test]
async fn a_late_stop_reply_does_not_reopen_a_completed_item() {
    let root = Scratch::new();
    let closes = ClosesAt::default();
    let (control, _, folder, bot, item) = assigned_closing(&root, closes.clone(), json!({})).await;
    show(
        &control,
        &world(&folder, json!({"busy":true,"status":"running"}), json!({})),
    );
    *closes.lock().unwrap() = Some(("abort", control.clone(), item.clone()));
    control
        .bots_command(json!({"action":"stopWorker","id":bot,"session":WORK}))
        .await
        .unwrap();
    assert_eq!(control.items().get(&item).unwrap().status, "done");
}

#[tokio::test]
async fn the_same_session_path_on_another_computer_is_another_session() {
    for (holder, stranger) in [(None, Some("peer")), (Some("peer"), None)] {
        let root = Scratch::new();
        let (control, asked, folder, bot, item) = assigned(&root).await;
        done(&control, "work1", "Built.").await;
        let mut held = control.items().get(&item).unwrap().work.clone().unwrap();
        held.device = holder.map(str::to_owned);
        control.items().commit_work(&item, held).unwrap();
        control.bots().change(&bot, |bot| bot.workers.clear());
        let mut shown = world(
            &folder,
            json!({ "device": holder }),
            json!({ "device": stranger, "sessionPath": WORK, "busy": true, "status": "running" }),
        );
        shown["devices"] = json!([{ "id": "peer", "name": "Peer", "state": "online" }]);
        show(&control, &shown);

        let rows = home(&control, &bot).await;
        let row = |device: Option<&str>| {
            rows["workers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["session"] == WORK && row["device"].as_str() == device)
                .cloned()
                .unwrap_or_else(|| panic!("no worker on {device:?}: {rows}"))
        };
        assert_eq!(row(holder)["itemId"], item.as_str(), "{holder:?}: {rows}");
        assert_eq!(row(holder)["holdsItem"], true, "{holder:?}: {rows}");
        assert!(row(stranger)["itemId"].is_null(), "{holder:?}: {rows}");
        assert!(row(stranger)["holdsItem"].is_null(), "{holder:?}: {rows}");

        // A stop reaches the one it names: by its tab, or by its path the one on this computer.
        let stopped = async |session: &str| {
            let before =
                sent(&asked, "work1", "abort").len() + sent(&asked, "look1", "abort").len();
            control
                .bots_command(json!({ "action": "stopWorker", "id": bot, "session": session }))
                .await
                .unwrap();
            let ours = sent(&asked, "look1", "abort").len();
            let after = sent(&asked, "work1", "abort").len() + ours;
            (after - before, ours)
        };
        assert_eq!(stopped("look1").await, (1, 1), "{holder:?}");
        let by_path = stopped(WORK).await;
        assert_eq!(by_path.0, usize::from(stranger.is_none()), "{holder:?}");
    }
}

#[tokio::test]
async fn a_review_on_a_paired_computer_stays_in_its_item() {
    let root = Scratch::new();
    let (control, _, folder, bot, item) = assigned(&root).await;
    done(&control, "work1", "Built.").await;
    // `assigned` showed the reviewer's tab on this computer, where this one never was.
    control.bots().change(&bot, |bot| bot.workers.clear());
    let mut shown = world(
        &folder,
        json!({}),
        json!({ "device": "peer", "busy": true, "status": "running" }),
    );
    shown["devices"] = json!([{ "id": "peer", "name": "Peer", "state": "online" }]);
    show(&control, &shown);
    let opened = open(
        &control,
        json!({ "item": item, "model": "review", "folder": TREE, "device": "Peer" }),
        Some(("review-1", false)),
    )
    .await;
    assert!(!opened.is_error, "{}", opened.text);
    show(&control, &shown);
    assert_eq!(links(&control, &item), [WORK, LOOK]);
    let rows = home(&control, &bot).await;
    let look: Vec<_> = rows["workers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["session"] == LOOK)
        .collect();
    assert_eq!(look.len(), 1, "{rows}");
    assert_eq!(look[0]["device"], "peer", "{rows}");
    assert_eq!(look[0]["itemId"], item.as_str(), "{rows}");
    assert!(look[0]["holdsItem"].is_null(), "{rows}");
}

#[tokio::test]
async fn an_item_s_line_is_its_own_worker_s_while_that_one_works() {
    let root = Scratch::new();
    let (control, _, folder, bot, item) = assigned(&root).await;
    done(&control, "work1", "Built.").await;
    let opened = open(
        &control,
        json!({ "item": item, "model": "review", "worktree": false }),
        Some(("review-1", false)),
    )
    .await;
    assert!(!opened.is_error, "{}", opened.text);
    let busy = json!({ "busy": true, "status": "running", "busySince": 2000.0 });
    // Alone, then beside the worker the bot sent back to work.
    for (worker, speaks) in [(json!({}), LOOK), (busy.clone(), WORK)] {
        show(&control, &world(&folder, worker, busy.clone()));
        let rows = home(&control, &bot).await;
        assert_eq!(rows["live"].as_array().unwrap().len(), 1, "{rows}");
        assert_eq!(rows["live"][0]["session"], speaks, "{rows}");
    }
}

#[tokio::test]
async fn a_review_whose_item_closed_while_it_opened_is_not_started_or_linked() {
    for (at, starts) in [
        ("spawn", false),
        ("agent_control_worker", false),
        ("prompt", true),
    ] {
        let root = Scratch::new();
        let closes = ClosesAt::default();
        let (control, asked, _, _, item) = assigned_closing(&root, closes.clone(), json!({})).await;
        done(&control, "work1", "Built.").await;
        *closes.lock().unwrap() = Some((at, control.clone(), item.clone()));
        let opened = open(
            &control,
            json!({ "item": item, "model": "review" }),
            Some(("review-1", false)),
        )
        .await;
        assert!(closes.lock().unwrap().is_none(), "{at}");
        assert_eq!(opened.is_error, !starts, "{at}: {}", opened.text);
        assert!(opened.text.contains("closed"), "{at}: {}", opened.text);
        // Once it has its brief it works: the opener keeps its address and hears why the item does not show it.
        assert_eq!(
            opened.text.contains("look1"),
            starts,
            "{at}: {}",
            opened.text
        );
        assert_eq!(
            sent(&asked, "look1", "prompt").len(),
            usize::from(starts),
            "{at}"
        );
        assert_eq!(links(&control, &item), [WORK], "{at}");
    }
}

#[tokio::test]
async fn a_review_sent_to_the_bot_scores_the_item_holder_not_the_reviewer() {
    scored_review(None).await;
}

#[tokio::test]
async fn throwaway_done_scores_only_an_unambiguous_first_line_review() {
    for reply in [
        "APPROVE\nChecked.\nResult: ok",
        "**판정: `CHANGES_REQUESTED`**\nResult: ok",
        "Notes\nAPPROVE",
        "APPROVE\nCHANGES_REQUESTED",
    ] {
        scored_review(Some(reply)).await;
    }
}

async fn scored_review(reply: Option<&str>) {
    let root = Scratch::new();
    let (control, _, folder, _, item) = assigned(&root).await;
    show(&control, &world_here(&root, &folder, json!({}), json!({})));
    for (name, tab) in [("build", "work1"), ("audit", "look1")] {
        let dir = root.0.join(".momo/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "Check the result.").unwrap();
        if tab == "look1" {
            done(&control, "work1", "Ready.").await;
            let opened = open(
                &control,
                json!({"item":item,"model":"review","worktree":false,"throwaway":reply.is_some()}),
                None,
            )
            .await;
            assert!(!opened.is_error, "{}", opened.text);
            show(&control, &world_here(&root, &folder, json!({}), json!({})));
        }
        let view = control
            .run(
                tab,
                "momo_skill",
                json!({"scope":"global","action":"view","name":name}),
                None,
            )
            .await;
        assert!(!view.is_error, "{}", view.text);
    }
    if let Some(answer) = reply {
        show(
            &control,
            &world_here(
                &root,
                &folder,
                json!({}),
                json!({"autoClosable":true,"agentWorker":true,"lastRun":{"id":2,"stopReason":"stop","reply":answer}}),
            ),
        );
        control.auto_close("bot1").await.unwrap();
        let mail = control
            .mailbox
            .state("look1", "bot1")
            .expect("automatic report")
            .last;
        assert!(mail.text.contains(answer), "{}", mail.text);
    } else {
        let review = control
            .run(
                "look1",
                "momo_report",
                json!({"kind":"review","text":"CHANGES_REQUESTED"}),
                None,
            )
            .await;
        assert!(!review.is_error, "{}", review.text);
    }
    let list = control
        .run(
            "bot1",
            "momo_skill",
            json!({"action":"list","scope":"global"}),
            None,
        )
        .await;
    let rows: Value = serde_json::from_str(&list.text).unwrap();
    assert_eq!(rows["skills"][0]["uses"], 0);
    let build = &rows["skills"][1];
    match reply {
        Some(text) if text.starts_with("APPROVE\nChecked") => assert_eq!(build["successes"], 1),
        Some(text) if !text.starts_with("**판정") => assert_eq!(build["uses"], 0),
        _ => assert_eq!(build["failures"], 1),
    }
}

#[tokio::test]
async fn a_fast_review_scores_the_holder_before_the_batch_links_its_results() {
    let root = Scratch::new();
    let (control, _, folder, _, item) = assigned(&root).await;
    show(&control, &world_here(&root, &folder, json!({}), json!({})));
    done(&control, "work1", "Ready.").await;
    let state = control.host.state();
    let args = serde_json::from_value(
        json!({"item":item,"model":"review","worktree":false,"message":"Review."}),
    )
    .unwrap();
    let opened = control
        .open_many(&state.tabs[1], &state.tabs, vec![(&args, None)], None)
        .await
        .unwrap();
    assert_eq!(opened[0].tab_id, "look1");
    // The rest of the batch has not returned and link_result has not run.
    assert_eq!(links(&control, &item), [WORK]);
    assert_eq!(uses_after_review(&root, &control).await, 1);
}

#[tokio::test]
async fn a_late_review_never_scores_the_next_assignment() {
    for (new_generation, new_session) in [(true, true), (true, false), (false, true)] {
        let root = Scratch::new();
        let (control, _, folder, _, item) = assigned(&root).await;
        done(&control, "work1", "Ready.").await;
        let opened = open(
            &control,
            json!({"item":item,"model":"review","worktree":false}),
            None,
        )
        .await;
        assert!(!opened.is_error, "{}", opened.text);
        let next = if new_session { "/s/next.jsonl" } else { WORK };
        control
            .items()
            .change(&item, |item| {
                let work = item.work.as_mut().unwrap();
                work.generation += u64::from(new_generation);
                work.session = Some(next.into());
            })
            .unwrap();
        show(
            &control,
            &world_here(&root, &folder, json!({"sessionPath":next}), json!({})),
        );
        assert_eq!(
            uses_after_review(&root, &control).await,
            0,
            "{new_generation} {new_session}"
        );
    }
}

async fn uses_after_review(root: &Scratch, control: &AgentControl) -> u64 {
    let dir = root.0.join(".momo/skills/build");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), "Check the result.").unwrap();
    let view = || {
        control.run(
            "work1",
            "momo_skill",
            json!({"scope":"global","action":"view","name":"build"}),
            None,
        )
    };
    assert!(!view().await.is_error);
    let review = control
        .run(
            "look1",
            "momo_report",
            json!({"kind":"review","text":"CHANGES_REQUESTED"}),
            None,
        )
        .await;
    assert!(!review.is_error, "{}", review.text);
    let skill: Value = serde_json::from_str(&view().await.text).unwrap();
    skill["uses"].as_u64().unwrap()
}

#[tokio::test]
async fn a_review_that_holds_the_item_retires_without_throwaway() {
    let root = Scratch::new();
    let (control, asked, folder, _, item) =
        assigned_closing(&root, ClosesAt::default(), json!({"model":"review"})).await;
    let state = world(
        &folder,
        json!({
            "autoClosable":true,"agentWorker":true,"worktree":null,
            "lastRun":{"id":1,"stopReason":"stop","reply":"APPROVE"},
            "closeTurn":{"pool":1,"entry":2,"turn":1}
        }),
        json!({}),
    );
    let world = super::retire::World::new(&control, state);
    assert_eq!(control.items().get(&item).unwrap().status, "working");
    control.auto_close("bot1").await.unwrap();
    assert!(control.mailbox.dispatch_finished("work1", "bot1"));
    let (result, closed) = tokio::join!(control.auto_close("bot1"), world.close_on_view(&asked));
    result.unwrap();
    assert_eq!(closed.as_deref(), Some("work1"));
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "deleteStored")
    );
}

#[tokio::test]
async fn a_review_retires_but_the_working_holder_accepts_followups_until_item_done() {
    for tree in [false, true] {
        follow_up_after_review(tree).await;
    }
}

async fn follow_up_after_review(tree: bool) {
    let root = Scratch::new();
    let (control, asked, folder, _, item) = assigned(&root).await;
    done(&control, "work1", "Ready.").await;
    let opened = open(
        &control,
        json!({"item":item,"model":"review","worktree":false}),
        None,
    )
    .await;
    assert!(!opened.is_error, "{}", opened.text);
    control.mailbox.seed("look1", 1);
    let mut state = world(
        &folder,
        json!({
            "autoClosable":true,"agentWorker":true,
            "lastRun":{"id":1,"stopReason":"stop","reply":"Ready.\nResult: ok"},
            "closeTurn":{"pool":1,"entry":2,"turn":1}
        }),
        json!({
            "autoClosable":true,"agentWorker":true,
            "lastRun":{"id":1,"stopReason":"stop","reply":"APPROVE"},
            "closeTurn":{"pool":1,"entry":3,"turn":1}
        }),
    );
    if !tree {
        state["tabs"][3]["worktree"] = Value::Null;
    }
    assert_eq!(control.items().get(&item).unwrap().status, "working");
    let world = super::retire::World::new(&control, state);
    control.auto_close("bot1").await.unwrap();
    assert!(control.mailbox.dispatch_finished("look1", "bot1"));
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, args)| method == "deleteStored"
                || (method == "view" && args["event"]["how"] == "close"))
    );
    let (result, closed) = tokio::join!(control.auto_close("bot1"), world.close_on_view(&asked));
    result.unwrap();
    assert_eq!(closed.as_deref(), Some("look1"));
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "deleteStored")
    );
    assert_eq!(
        control
            .items()
            .get(&item)
            .unwrap()
            .work
            .as_ref()
            .unwrap()
            .session
            .as_deref(),
        Some(WORK)
    );
    asked.lock().unwrap().clear();
    let sent_again = control
        .run(
            "bot1",
            "momo_session_send",
            json!({"session":"work1","message":"Change it."}),
            None,
        )
        .await;
    assert!(!sent_again.is_error, "{}", sent_again.text);
    assert_eq!(sent(&asked, "work1", "prompt").len(), 1);
    control.mailbox.seed("work1", 2);
    world.change(|state| {
        state["tabs"][3]["lastRun"] =
            json!({"id":2,"stopReason":"stop","reply":"Updated.\nResult: ok"});
        state["tabs"][3]["closeTurn"]["turn"] = json!(2);
    });
    done(&control, "work1", "Updated.").await;
    control.auto_close("bot1").await.unwrap();
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, args)| method == "view" && args["event"]["how"] == "close")
    );
    let (finish, closed) = tokio::join!(
        control.run(
            "bot1",
            "momo_item",
            json!({"action":"done","item":item}),
            None
        ),
        world.close_on_view(&asked)
    );
    assert!(!finish.is_error, "{}", finish.text);
    assert_eq!(closed.as_deref(), Some("work1"));
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "deleteStored")
    );
}
