//! A bot group's room over a fake main: each member answers in a chat of its own, together, and every chain ends.

mod board;
mod continuity;
mod files;
mod membership;
mod model;
mod order;
mod paired;
mod recovery;
mod relay;
mod reviews;
mod shared;
mod transfer;
mod ui;
mod unposted;
mod worker_reports;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::super::super::host::Caps;
use super::super::super::tests::Asked;
use super::super::super::{AgentControl, Files};
use super::{
    Away, Mails, Scratch, bots_main, kept_files, rig_away, rig_files, rig_files_at, run, tab,
};
use crate::agentctl::journal::rooms::{RoomMessage, RoomRecord};
use crate::agentctl::journal::system_clock;

/// The chats main holds, by session: the folder, whether a turn runs and the last outcome.
#[derive(Clone, Default)]
struct Chat {
    folder: String,
    busy: bool,
    asleep: bool,
    /// Its tab opened and is not up yet.
    starting: bool,
    last: Value,
    /// What the member's chat has recorded, in stock transcript order.
    messages: Vec<Value>,
}

type Chats = Arc<Mutex<BTreeMap<String, Chat>>>;

struct Team {
    control: AgentControl,
    asked: Asked,
    chats: Chats,
    version: AtomicU64,
    room: String,
    ids: BTreeMap<String, String>,
    turn: AtomicU64,
}

fn accounts(root: &Scratch) {
    std::fs::write(
        root.0.join("accounts.json"),
        json!({ "version": 2, "revision": 1, "accounts": [{
            "id": "omp", "kind": "omp", "backend": { "kind": "omp" }, "label": "omp", "enabled": true,
            "storageSpec": { "kind": "omp_profile", "isolated": true, "relative_dir": "omp/test" },
            "identity": { "email": "fixture", "planTier": "fixture" },
            "status": { "state": "ready" }, "createdAtMs": 1, "updatedAtMs": 1,
            "cachedModels": [
                { "id": "opus", "name": "Opus", "provider": "anthropic", "subProvider": "anthropic", "reasoning": true, "reasoningEfforts": ["low", "high"] },
                { "id": "sonnet", "name": "Sonnet", "provider": "anthropic", "subProvider": "anthropic", "reasoning": true, "reasoningEfforts": ["low", "high"] },
                { "id": "mini", "name": "Mini", "provider": "openai", "subProvider": "openai" },
            ],
        }] })
        .to_string(),
    )
    .unwrap();
}

fn world(chats: &Chats) -> Value {
    let mut tabs = vec![tab(
        "main0001",
        json!({ "title": "Boss", "sessionPath": "/s/boss.jsonl" }),
    )];
    let mut windows = json!({ "main0001": "w" });
    for (session, chat) in chats.lock().unwrap().iter() {
        // What a paired host says of a question (`Team::host_says`) is no chat.
        if chat.folder.is_empty() {
            continue;
        }
        let status = match chat {
            Chat { asleep: true, .. } => "asleep",
            Chat { starting: true, .. } => "starting",
            Chat { busy: true, .. } => "running",
            _ => "ready",
        };
        let row = json!({
            "title": session, "cwd": chat.folder, "sessionPath": session, "busy": chat.busy,
            "status": status, "lastRun": chat.last,
        });
        let id = tab_id(session);
        tabs.push(tab(&id, row));
        windows[id] = json!("w");
    }
    json!({ "enabled": true, "manageEnabled": true, "scheduleDevices": [""], "tabs": tabs, "windowOf": windows })
}

/// A chat that went on under another name (`-b`) is still in the tab it was.
fn tab_id(session: &str) -> String {
    let first = session.replace("-b.jsonl", ".jsonl");
    format!("tab{}", first.replace(['/', '.'], "-"))
}

/// What a mail says, whether or not pictures go with it.
fn words(mail: &Value) -> &str {
    let content = &mail["content"];
    let text = content.as_str().or_else(|| content[0]["text"].as_str());
    text.unwrap()
}

/// A mail on its way to its chat: the fake main says it has it, then waits to be told to go on.
struct Hold {
    arrived: std::sync::mpsc::Sender<()>,
    go_on: std::sync::mpsc::Receiver<()>,
}

/// Holds the next question, or last words read whole, that says a test's own word for as long as that test wants it on its way.
static SLOW: Mutex<Vec<(&str, Hold)>> = Mutex::new(Vec::new());

/// The next question that says `word` waits on its way: what says that it left, and what lets it arrive.
fn hold(word: &'static str) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let ((arrived, there), (go, go_on)) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
    SLOW.lock().unwrap().push((word, Hold { arrived, go_on }));
    (there, go)
}

fn wait_if_held(content: &str) {
    let held = {
        let mut slow = SLOW.lock().unwrap();
        let at = slow.iter().position(|(word, _)| content.contains(word));
        at.map(|at| slow.remove(at).1)
    };
    if let Some(hold) = held {
        hold.arrived.send(()).unwrap();
        hold.go_on.recv().unwrap();
    }
}

async fn left(there: std::sync::mpsc::Receiver<()>) {
    tokio::task::spawn_blocking(move || there.recv().unwrap())
        .await
        .unwrap();
}

/// A fake main that mints a chat per `bots.createHome` and opens any chat it is asked to reach.
fn fake(chats: &Chats) -> impl Fn(&str, &Value) -> Option<Value> + Send + 'static {
    let (chats, made) = (chats.clone(), AtomicU64::new(0));
    move |method, args| match method {
        "bots.stockHomes" => Some(json!([])),
        "bots.createHome" => {
            let folder = args["cwd"].as_str().unwrap().to_owned();
            let n = made.fetch_add(1, Ordering::Relaxed);
            let name = std::path::Path::new(&folder).file_name().unwrap();
            let name = name.to_str().unwrap().to_owned();
            // A stock session's file is absolute, which on Windows takes a drive.
            let drive = if cfg!(windows) { "C:" } else { "" };
            let path = format!("{drive}/s/{name}-{n}.jsonl");
            let chat = Chat {
                folder,
                ..Chat::default()
            };
            chats.lock().unwrap().insert(path.clone(), chat);
            Some(json!({ "path": path, "id": format!("{name}-{n}") }))
        }
        // Main names the tab it opened only once that is up.
        "reach" => {
            let session = args["sessionPath"].as_str().unwrap();
            let opening = chats
                .lock()
                .unwrap()
                .get(session)
                .is_some_and(|chat| chat.starting);
            Some(if opening {
                Value::Null
            } else {
                json!(tab_id(session))
            })
        }
        "mail" => {
            wait_if_held(words(args));
            None
        }
        "botsRoomPostTo" => Some(json!({ "sent": true })),
        // A paired device whose requests for today are used up (`Team::used_up`).
        "botsReviewCharge" => {
            let spent = format!("used up {}", args["device"].as_str().unwrap());
            let spent = chats.lock().unwrap().contains_key(&spent);
            Some(if spent {
                json!({ "refused": "No request left today." })
            } else {
                json!({})
            })
        }
        "roomMedia" => Some(files::media(args)),
        "folderCheck" => {
            let chat = args["callerExpected"]["sessionPath"].as_str().unwrap();
            let known =
                chats.lock().unwrap().contains_key(chat) && args["callerTabId"] == tab_id(chat);
            Some(json!({"ok":known}))
        }
        "folderHeld" => {
            assert_eq!(args["file"], false);
            assert!(args["copied"].is_boolean());
            let chat = args["expected"]["sessionPath"].as_str().unwrap();
            let known = chats.lock().unwrap().contains_key(chat) && args["tabId"] == tab_id(chat);
            let path = std::path::Path::new(args["path"].as_str().unwrap());
            Some(json!({"held":known && path.is_dir() && !path.ends_with("unconfirmed")}))
        }
        "selectModel" => Some(Value::Null),
        "botsCommand" if args["request"]["action"] == "roomFile" => {
            Some(files::host_takes(&args["request"]))
        }
        "botsCommand" if args["request"]["action"] == "roomAskState" => {
            let mail = args["request"]["mailId"].as_str().unwrap();
            chats
                .lock()
                .unwrap()
                .get(mail)
                .map(|told| told.last.clone())
        }
        // A paired host refuses a question that says so, as often as it is asked it. Else it says what the test wrote
        // for the question, one word per ask (`Team::host_answers`).
        "botsCommand" if args["request"]["action"] == "roomAsk" => {
            let text = args["request"]["text"].as_str().unwrap();
            let refused = text.split("\n\n").next().unwrap().contains("(refuse)");
            if refused {
                return Some(json!({ "refused": "Rex is busy moving." }));
            }
            let mail = args["request"]["mailId"].as_str().unwrap();
            let mut chats = chats.lock().unwrap();
            let told = chats.get_mut(&format!("answers {mail}"));
            let next = told.and_then(|told| told.last.as_array_mut()?.pop());
            Some(next.unwrap_or_else(|| json!({ "asked": true })))
        }
        "command" => match args["command"]["type"].as_str() {
            Some("get_messages") => {
                let chats = chats.lock().unwrap();
                let (session, chat) = chats
                    .iter()
                    .find(|(session, _)| json!(tab_id(session)) == args["tabId"])?;
                assert_eq!(args["expected"]["sessionPath"], *session);
                Some(json!({"success":true,"data":{"messages":chat.messages}}))
            }
            Some("get_last_assistant_text") => {
                let chats = chats.lock().unwrap();
                let held = chats
                    .iter()
                    .find(|(session, _)| json!(tab_id(session)) == args["tabId"]);
                let text = held.map_or(Value::Null, |(_, chat)| chat.last["whole"].clone());
                drop(chats);
                wait_if_held(text.as_str().unwrap_or(""));
                Some(json!({ "success": true, "data": { "text": text } }))
            }
            Some("abort" | "set_thinking_level") => Some(json!({ "success": true })),
            _ => None,
        },
        _ => None,
    }
}

impl Team {
    async fn new(root: &Scratch, bots: &[&str]) -> Team {
        accounts(root);
        let chats = Chats::default();
        let (control, asked) = rig_files(
            world(&chats),
            Caps::default(),
            &kept_files(root),
            bots_main(Mails::default(), fake(&chats)),
        );
        Team::over(control, asked, chats, bots).await
    }

    async fn over(control: AgentControl, asked: Asked, chats: Chats, bots: &[&str]) -> Team {
        let mut ids = BTreeMap::new();
        for name in bots {
            let (text, is_error) = run(
                &control,
                "momo_bot",
                json!({ "action": "create", "name": name }),
            )
            .await;
            assert!(!is_error, "{text}");
            ids.insert((*name).to_owned(), control.bot_named(name).unwrap().id);
        }
        let mut team = Team {
            room: String::new(),
            control,
            asked,
            chats,
            version: AtomicU64::new(1),
            ids,
            turn: AtomicU64::new(0),
        };
        if !bots.is_empty() {
            team.group(bots).await;
        }
        team
    }

    /// Makes the group "Team" of `bots`.
    async fn group(&mut self, bots: &[&str]) {
        let request = json!({ "action": "roomCreate", "name": "Team", "bots": bots });
        let state = self.control.bots_command(request).await.unwrap();
        state["rooms"][0]["id"]
            .as_str()
            .unwrap()
            .clone_into(&mut self.room);
    }

    fn show(&self) {
        let version = self.version.fetch_add(1, Ordering::Relaxed);
        let world = world(&self.chats).to_string();
        crate::ports::apply_state(self.control.host.port(), version, &world).unwrap();
    }

    async fn command(&self, request: Value) {
        self.control.bots_command(request).await.unwrap();
    }

    /// A second group, "Two", that holds bots of the first, as an older Momo could make one. Its id.
    fn second_group(&self, bots: &[&str]) -> String {
        self.control.rooms().add(RoomRecord {
            id: "room-two".into(),
            name: "Two".into(),
            members: bots.iter().map(|bot| self.ids[*bot].clone()).collect(),
            reply_mode: "all".into(),
            ..RoomRecord::default()
        });
        "room-two".into()
    }

    async fn update(&self, mut change: Value) {
        change["action"] = json!("roomUpdate");
        change["id"] = json!(self.room);
        self.command(change).await;
    }

    async fn post(&self, text: &str) {
        self.command(json!({ "action": "roomPost", "id": self.room, "text": text }))
            .await;
    }

    fn record(&self) -> RoomRecord {
        self.control.rooms().find(&self.room).cloned().unwrap()
    }

    fn last(&self) -> RoomMessage {
        self.record().messages.last().cloned().unwrap()
    }

    /// `name:state` of every turn, by post.
    fn turns(&self) -> Vec<Vec<String>> {
        let of = |message: &RoomMessage| {
            let turns = message.turns.iter();
            turns
                .map(|turn| format!("{}:{}", turn.name, turn.state))
                .collect()
        };
        self.record().messages.iter().map(of).collect()
    }

    fn turns_delivered(&self) -> bool {
        self.last().turns.iter().all(|turn| turn.delivered)
    }

    /// The home chat of `name`, made when it has none.
    async fn home(&self, name: &str) -> String {
        self.command(json!({ "action": "homeChat", "id": self.ids[name] }))
            .await;
        self.show();
        self.control.bot_named(name).unwrap().home.unwrap()
    }

    /// Everything that could still move does: the outbox's pass and the rooms' look, a few times.
    async fn settles(&self) {
        for _ in 0..5 {
            self.show();
            self.control.redeliver_mail_now().await;
            self.control.settle_rooms().await;
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    async fn tool(&self, session: &str, args: Value) -> String {
        let out = self
            .control
            .run(&tab_id(session), "momo_room", args, None)
            .await;
        assert!(!out.is_error, "{}", out.text);
        out.text
    }

    fn thread(&self, name: &str) -> String {
        self.record().threads[&self.ids[name]].clone()
    }

    /// The questions handed to the room chat of `name`, oldest first.
    fn questions(&self, name: &str) -> Vec<String> {
        let Some(thread) = self.record().threads.get(&self.ids[name]).cloned() else {
            return Vec::new();
        };
        self.mailed(&tab_id(&thread))
    }

    /// The mails the tab `id` got. One is sent again until its chat's journal has it, which takes it once by its id.
    fn mailed(&self, id: &str) -> Vec<String> {
        let mut ids = Vec::new();
        let asked = self.asked.lock().unwrap();
        asked
            .iter()
            .filter(|(method, args)| method == "mail" && args["tabId"] == json!(id))
            .filter(|(_, args)| {
                let fresh = !ids.contains(&args["details"]["id"]);
                ids.push(args["details"]["id"].clone());
                fresh
            })
            .map(|(_, args)| words(args).to_owned())
            .collect()
    }

    fn aborted(&self) -> Vec<String> {
        let asked = self.asked.lock().unwrap();
        asked
            .iter()
            .filter(|(method, args)| method == "command" && args["command"]["type"] == "abort")
            .map(|(_, args)| args["tabId"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn until(&self, what: &str, holds: impl Fn(&Team) -> bool) {
        for _ in 0..2_000 {
            if holds(self) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        panic!("never: {what}; turns {:?}", self.turns());
    }

    /// Every one of `names` was handed its `n`th question; their turns run.
    async fn working(&self, names: &[&str], n: usize) {
        for name in names {
            self.until(&format!("{name} asked {n} times"), |team| {
                team.questions(name).len() >= n
            })
            .await;
            self.change(name, |chat| chat.busy = true);
        }
        self.show();
    }

    fn change(&self, name: &str, change: impl FnOnce(&mut Chat)) {
        let thread = self.thread(name);
        change(self.chats.lock().unwrap().get_mut(&thread).unwrap());
    }

    /// Publish a chat outcome, even after a stop when the next question may already be queued.
    async fn show_outcome(&self, name: &str, mut outcome: Value) {
        outcome["id"] = json!(self.turn.fetch_add(1, Ordering::Relaxed) + 1);
        self.change(name, |chat| {
            chat.busy = false;
            chat.last = outcome;
        });
        self.show();
        self.control.settle_rooms().await;
    }

    async fn ends(&self, name: &str, outcome: Value) {
        // A chat can finish before its mail receipt or while another pass is settling turns.
        // Wait for this question only, even if the same member has more queued.
        let current = self.control.room_current(&self.record(), &self.ids[name]);
        self.show_outcome(name, outcome).await;
        // A late reply to a stopped or evicted question has no turn left to wait for.
        if let Some((ask, _)) = current {
            self.until(&format!("{name}'s turn ended"), |team| {
                team.control
                    .room_turn(&ask)
                    .is_some_and(|turn| !turn.open())
            })
            .await;
        }
    }

    async fn says(&self, name: &str, text: &str) {
        self.ends(name, json!({ "stopReason": "stop", "reply": text }))
            .await;
    }
}

#[tokio::test]
async fn members_answer_together_each_in_its_own_chat_for_the_room() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    // The first bot picked leads: a post that names nobody is its.
    assert_eq!(team.record().reply_mode, format!("bot:{}", team.ids["Ada"]));
    team.post("Plans?").await;
    team.working(&["Ada"], 1).await;
    assert_eq!(team.turns(), [["Ada:asked"]]);
    // Its chat for the room is one of its chats, and no home: a bot without one gets none by a group.
    let ada = team.control.bot_named("Ada").unwrap();
    assert!(ada.has_session(&team.thread("Ada")));
    assert_eq!(ada.home, None);
    assert_ne!(team.home("Ada").await, team.thread("Ada"));
    // Everyone at once: all three are at work before any has answered.
    team.says("Ada", "Mine.").await;
    // Without a leader nobody hears the answers but the owner.
    team.update(json!({ "replyMode": "mentions" })).await;
    team.post("@all go").await;
    team.working(&["Ada", "Bo", "Cy"], 1).await;
    assert_eq!(team.turns()[2], ["Ada:asked", "Bo:asked", "Cy:asked"]);
    // The last to finish does not hold the others' posts back.
    team.says("Cy", "Third.").await;
    team.says("Bo", "Second.").await;
    assert_eq!(team.turns()[2], ["Ada:asked", "Bo:replied", "Cy:replied"]);
    let posts: Vec<String> = team
        .record()
        .messages
        .iter()
        .map(|m| m.text.clone())
        .collect();
    assert_eq!(posts, ["Plans?", "Mine.", "@all go", "Third.", "Second."]);
    // Ada is told what the others said meanwhile with its next question, and never its own words again.
    team.working(&["Ada"], 2).await;
    team.says("Ada", "First.").await;
    team.post("@Ada and now?").await;
    team.working(&["Ada"], 3).await;
    let next = team.questions("Ada")[2].clone();
    assert!(next.contains("Cy: Third.\nBo: Second."), "{next}");
    assert!(
        !next.contains("First.") && !next.contains("Plans?"),
        "{next}"
    );
    // One chat per bot and room, whatever is asked.
    assert_eq!(team.control.bot_named("Ada").unwrap().sessions.len(), 2);
}

#[tokio::test]
async fn a_post_asks_exactly_who_it_mentions_and_the_mode_only_without_a_mention() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    team.post("@Bo @cy look").await;
    assert_eq!(team.last().turns.len(), 2);
    team.update(json!({ "replyMode": "mentions" })).await;
    team.post("FYI").await;
    assert!(team.last().turns.is_empty());
    team.post("@전체 봐줘").await;
    assert_eq!(team.last().turns.len(), 3);
    team.update(json!({ "replyMode": "all" })).await;
    team.post("hi").await;
    assert_eq!(team.last().turns.len(), 3);
    // A leader that leaves hands the lead to the first member left.
    team.update(json!({ "replyMode": format!("bot:{}", team.ids["Bo"]) }))
        .await;
    team.update(json!({ "bots": ["Ada", "Cy"] })).await;
    assert_eq!(team.record().reply_mode, format!("bot:{}", team.ids["Ada"]));
    for bad in [json!({ "replyMode": "bot:nobody" }), json!({ "bots": [] })] {
        let mut request = bad.clone();
        request["action"] = json!("roomUpdate");
        request["id"] = json!(team.room);
        assert!(team.control.bots_command(request).await.is_err(), "{bad}");
    }
}

#[tokio::test]
async fn one_answer_asks_every_member_it_names_and_the_leader_gathers() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy", "Di", "Ed"]).await;
    team.post("start").await;
    team.working(&["Ada"], 1).await;
    assert!(team.questions("Ada")[0].contains("Write @Name"));
    // Itself never, and all four it names.
    team.says("Ada", "@Ada @Bo @Cy @Di @Ed your turn").await;
    assert_eq!(
        team.turns()[1],
        ["Bo:asked", "Cy:asked", "Di:asked", "Ed:asked"]
    );
    team.working(&["Bo", "Cy", "Di", "Ed"], 1).await;
    // On through another member, then back to the leader: Ada → Bo → Cy → Ada.
    team.says("Bo", "@Cy check mine").await;
    assert_eq!(team.last().turns.len(), 1);
    team.says("Cy", "Mine is done.").await;
    team.working(&["Cy"], 2).await;
    team.says("Cy", "Checked. @Ada").await;
    assert_eq!((team.last().root, team.last().hops), (1, 3));
    assert_eq!(team.last().turns[0].name, "Ada");
    team.says("Di", "@Ada done").await;
    assert_eq!(team.last().turns[0].name, "Ada");
    // The leader asked everyone already for this question.
    team.working(&["Ada"], 2).await;
    assert!(team.questions("Ada")[1].contains("Leave out @names"));
    team.says("Ada", "All done, thanks @Cy").await;
    assert!(team.last().turns.is_empty());
}

#[tokio::test]
async fn two_bots_that_call_each_other_stop_until_the_owner_posts_again() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    // What an older page still sends limits nothing.
    team.update(json!({ "maxHandoffDepth": 0, "maxHandoffsPerTurn": 99 }))
        .await;
    for round in 1..=2 {
        team.post("@Ada start").await;
        let root = team.last().seq;
        team.working(&["Ada"], 2 * round - 1).await;
        team.says("Ada", "@Bo?").await;
        team.working(&["Bo"], round).await;
        team.says("Bo", "@Ada?").await;
        assert_eq!(team.last().turns[0].name, "Ada");
        team.working(&["Ada"], 2 * round).await;
        let again = team.questions("Ada")[2 * round - 1].clone();
        assert!(again.contains("Only @Cy can still be asked"), "{again}");
        team.says("Ada", "@Bo?").await;
        assert!(team.last().turns.is_empty(), "the same call again");
        assert_eq!((team.last().root, team.last().hops), (root, 3));
    }
}

#[tokio::test]
async fn read_receipts_advance_both_feeds_without_replaying_the_room() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let host = &team.control;
    host.rooms().change(&team.room, |room| {
        for i in 1..=200 {
            room.post(RoomMessage {
                id: format!("message-{i}"),
                author: team.ids["Ada"].clone(),
                text: "x".repeat(100),
                ..Default::default()
            });
        }
    });
    let feed = json!({"protocol":2,"action":"itemsFeed"});
    let local = |mut query: Value| {
        query["device"] = Value::Null;
        host.items_query(query)
    };
    let desktop = local(feed.clone()).await.unwrap();
    let peer = host.items_query_from(&feed).unwrap();
    assert_eq!(desktop["roomSeenDelta"], true);
    assert_eq!(peer["roomSeenDelta"], true);
    let seen = |seq| json!({"action":"roomSeen","id":team.room,"seq":seq,"roomSeenDelta":true});
    let ack = host.bots_command(seen(200)).await.unwrap();
    assert_eq!(ack, json!({"roomSeen":{"id":team.room,"seq":200}}));
    let since = |seed: &Value| json!({"protocol":2,"action":"itemsFeed","since":seed["version"],"roomSeenDelta":true});
    let delta = local(since(&desktop)).await.unwrap();
    let remote = host.items_query_from(&since(&peer)).unwrap();
    for (before, after) in [(&desktop, &delta), (&peer, &remote)] {
        assert_eq!(after["kind"], "delta");
        assert_eq!(after["base"], before["version"]);
        assert_ne!(after["version"], before["version"]);
        assert_eq!(after["roomSeen"], json!([ack["roomSeen"]]));
        assert!(after.get("rooms").is_none());
    }
    let old = json!({"protocol":2,"action":"itemsFeed","since":peer["version"]});
    let old_peer = host.items_query_from(&old).unwrap();
    assert_eq!(old_peer["kind"], "seed");
    assert_eq!(old_peer["rooms"][0]["ownerSeen"], 200);
    let full = host
        .bots_command(json!({"action":"roomSeen","id":team.room,"seq":1}))
        .await
        .unwrap();
    assert_eq!(full["rooms"][0]["messages"].as_array().unwrap().len(), 200);
    assert_eq!(full["rooms"][0]["ownerSeen"], 200);
    let idle = local(since(&delta)).await.unwrap();
    assert_eq!(idle["version"], delta["version"]);
    assert!(idle.get("roomSeen").is_none());
    println!(
        "200 posts, bytes: legacy command {}, ack {}, seed {}, delta {}",
        full.to_string().len(),
        ack.to_string().len(),
        desktop.to_string().len(),
        delta.to_string().len()
    );

    host.bots_changed();
    assert_eq!(local(since(&desktop)).await.unwrap()["kind"], "seed");
}

#[tokio::test]
async fn a_group_an_older_page_reads_still_names_its_limits() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let state = team
        .control
        .bots_command(json!({ "action": "get" }))
        .await
        .unwrap();
    assert_eq!(state["rooms"][0]["maxHandoffDepth"], 5);
    assert_eq!(state["rooms"][0]["maxHandoffsPerTurn"], 8);
}

#[tokio::test]
async fn a_room_reply_can_post_the_owners_answer_then_finish_with_the_task() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("How is the audit going?").await;
    team.working(&["Ada"], 1).await;
    let prompt = &team.questions("Ada")[0];
    assert!(
        prompt.contains("first use momo_room") && prompt.contains("without @names"),
        "{prompt}"
    );
    let answer = "Two checks passed.\n\nOne remains.";
    let task = "@Bo check the last one and report back.";
    let post = json!({ "action": "post", "room": team.room, "text": answer });
    let receipt = team.tool(&team.thread("Ada"), post).await;
    assert!(
        receipt.contains("start your final reply with @Name"),
        "{receipt}"
    );
    assert_eq!(team.turns()[0], ["Ada:asked"]);
    assert!(team.last().turns.is_empty());
    assert!(team.questions("Bo").is_empty());

    team.says("Ada", task).await;
    let room = team.record();
    assert_eq!(room.messages.len(), 3);
    assert_eq!(team.turns()[0], ["Ada:replied"]);
    assert_eq!(room.messages[0].turns[0].handed, 1);
    let (owner, handoff) = (&room.messages[1], &room.messages[2]);
    assert_eq!(owner.text, answer);
    assert!(owner.turns.is_empty());
    assert_eq!(handoff.text, task);
    assert_eq!((owner.root, owner.hops), (1, 1));
    assert_eq!((handoff.root, handoff.hops), (1, 1));
    assert_eq!(team.asked_last(), ["Bo"]);
    team.working(&["Bo"], 1).await;
    team.settles().await;
    assert_eq!(team.questions("Bo").len(), 1);
    assert_eq!(team.record().messages.len(), 3);
    team.says("Bo", "All done.").await;
    team.working(&["Ada"], 2).await;
    // Bo already heard from Ada in this chain. Neither the receipt nor another @Bo reopens it.
    let post = json!({ "action": "post", "room": team.room, "text": "All three passed." });
    let receipt = team.tool(&team.thread("Ada"), post).await;
    assert!(!receipt.contains("@Name"), "{receipt}");
    team.says("Ada", "@Bo check again.").await;
    assert_eq!(team.last().text, "All three passed.");
    assert_eq!(team.questions("Bo").len(), 1);
    assert!(team.is_quiet());
}

#[tokio::test]
async fn only_a_new_addressed_task_follows_a_tool_post() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    for (n, (post, last)) in [
        ("Done.", "Done."),
        ("Done.", "Posted. Ask @Bo later."),
        ("Done.", "@Unknown thanks."),
        ("Done.", "@Ada checking."),
        ("Done.", "@Bo check.\nNO_REPLY"),
        ("@Bo check.", "@Bo check."),
    ]
    .into_iter()
    .enumerate()
    {
        team.post("Progress?").await;
        team.working(&["Ada"], n + 1).await;
        let args = json!({ "action": "post", "room": team.room, "text": post });
        team.tool(&team.thread("Ada"), args).await;
        team.says("Ada", last).await;
        assert_eq!(team.record().messages.len(), 2 * (n + 1), "{last}");
        assert_eq!(team.last().text, post);
        assert_eq!(team.turns()[2 * n], ["Ada:replied"]);
    }
    team.working(&["Bo"], 1).await;
    team.says("Bo", "NO_REPLY").await;
    assert_eq!(team.questions("Bo").len(), 1);
    assert!(team.is_quiet());
}

async fn check_owner_answer_and_task(reply: &str, answer: &str, task: &str) {
    let root = Scratch::new();
    let team = Team::new(&root, &["스풋게임즈", "RNGAN"]).await;
    let question = "진행 상황은?\n\n@스풋게임즈 확인해 주세요.";
    team.post(question).await;
    team.working(&["스풋게임즈"], 1).await;
    team.change("스풋게임즈", |chat| {
        chat.question(&team.mail(1, &team.ids["스풋게임즈"]));
        chat.shows(ui::card("result"));
    });
    team.says("스풋게임즈", reply).await;
    let room = team.record();
    assert_eq!(room.messages.len(), 3);
    assert_eq!(room.messages[0].text, question);
    let (owner, handoff) = (&room.messages[1], &room.messages[2]);
    assert_eq!(owner.text, answer);
    assert!(owner.turns.is_empty());
    assert_eq!(handoff.text, task);
    assert_eq!(owner.ui_messages, [ui::card("result")]);
    assert!(handoff.ui_messages.is_empty());
    assert_ne!(owner.id, handoff.id);
    assert_eq!(owner.author, handoff.author);
    assert_eq!((owner.root, owner.hops), (1, 1));
    assert_eq!((handoff.root, handoff.hops), (1, 1));
    assert_eq!(team.turns()[0], ["스풋게임즈:replied"]);
    assert_eq!(team.turn_of(1).handed, 1);
    assert_eq!(team.asked_last(), ["RNGAN"]);
    team.working(&["RNGAN"], 1).await;
    assert_eq!(team.questions("RNGAN").len(), 1);
    let asked = &team.questions("RNGAN")[0];
    assert!(asked.contains(&format!("스풋게임즈: {task}")), "{asked}");
    team.says("RNGAN", "NO_REPLY").await;
    assert!(team.is_quiet());
}

#[tokio::test]
async fn a_room_reply_with_a_trailing_task_is_two_posts_in_one_chain() {
    let answer = "첫 점검을 마쳤습니다.\n\n세부 내용입니다.";
    let task = "@RNGAN 남은 항목을 점검해 회신해 주세요.";
    check_owner_answer_and_task(&format!("{answer}\n\n{task}"), answer, task).await;
}

#[tokio::test]
async fn a_task_between_two_parts_of_the_owners_answer_keeps_the_card_with_the_answer() {
    let lead = "구버전 기록을 수정했습니다.";
    let task = "@RNGAN 최신 dev 코드를 검색해 주세요(마지막에 @스풋게임즈로 회신).";
    let tail = "어느 쪽이 가장 좋으실까요?\n1. 안 1\n2. 안 2\n3. 안 3";
    let reply = format!("{lead}\n\n{task}\n\n---\n\n{tail}");
    check_owner_answer_and_task(&reply, &format!("{lead}\n\n{tail}"), task).await;
}

#[tokio::test]
async fn a_leading_task_keeps_its_list_and_only_posts_an_owner_answer_after_a_rule() {
    let task = "@Bo review both.\n\n1. Read this.\n2. Read that.\n\n- Report back.";
    for tail in ["", "\n\n***\n\nPick one."] {
        let root = Scratch::new();
        let team = Team::new(&root, &["Ada", "Bo"]).await;
        team.post("Progress?").await;
        team.working(&["Ada"], 1).await;
        team.says("Ada", &format!(" \n\n  {task}{tail}")).await;
        let posts = team.record().messages;
        if tail.is_empty() {
            assert_eq!(posts.len(), 2);
        } else {
            assert_eq!(posts.len(), 3);
            assert_eq!(posts[1].text, "Pick one.");
            assert!(posts[1].turns.is_empty());
        }
        assert_eq!(team.last().text, task);
        assert_eq!(team.asked_last(), ["Bo"]);
        team.working(&["Bo"], 1).await;
        team.says("Bo", "NO_REPLY").await;
        assert!(team.is_quiet());
    }
}

#[tokio::test]
async fn a_bots_reply_to_a_bot_keeps_the_context_with_its_task() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    team.post("Can you check the report?").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "@Bo check the report.").await;
    team.working(&["Bo"], 1).await;
    let task = "The report has two sections.\n\n@Cy check the second.\n\n---\n\nSend details.";
    team.says("Bo", task).await;
    assert_eq!(team.record().messages.len(), 3);
    assert_eq!(team.last().text, task);
    assert_eq!(team.asked_last(), ["Cy"]);
    team.working(&["Cy"], 1).await;
    team.says("Cy", "NO_REPLY").await;
    assert!(team.is_quiet());
}

#[tokio::test]
async fn a_paired_leader_can_post_an_answer_then_a_task_in_the_same_turn() {
    let mut three = paired::Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (room, host) = (&three.mac, &three.mini);
    room.post("Progress?").await;
    let (chat, prompt) = three.asked("Rex").await;
    assert!(prompt.contains("post twice in order"), "{prompt}");
    host.change_chat(&chat, |chat| chat.busy = true);
    let post = json!({ "action": "post", "room": room.room, "text": "Almost done." });
    host.tool(&chat, post).await;
    assert!(room.turn_of(1).open());
    assert!(room.last().turns.is_empty());
    host.answers(&chat, "@Uma finish the audit.").await;
    let (_, prompt) = three.asked("Uma").await;
    assert!(prompt.contains("Rex: @Uma finish the audit."), "{prompt}");
    room.until("Rex replied", |team| team.turn_of(1).state == "replied")
        .await;
    assert_eq!(room.record().messages.len(), 3);
    assert_eq!(room.asked_last(), ["Uma"]);
    assert_eq!(room.turn_of(1).handed, 1);
}

#[tokio::test]
async fn a_paired_members_mixed_post_is_split_once_even_on_retry() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.rex(&["Ada", "Bo", "Rex"]).await;
    team.host_says(1, json!({ "over": false }));
    team.post("@Rex status?").await;
    team.until("Rex has the question", |team| team.turns_delivered())
        .await;
    let mut answer = json!({ "mailId": team.mail(1, "bot-rex") });
    let tasks = "@Ada check.\n\n---\n\n@Bo verify with @Ada.";
    let mixed = format!("In progress.\n\n{tasks}\n\n___\n\nWhich option?");
    for _ in 0..3 {
        team.rex_posts(&mixed, "p1", answer.clone()).await;
        // A delayed receipt can add a missing card to the same post. Replaying it is idempotent.
        answer["uiMessages"] = json!([ui::card("result")]);
    }
    let room = team.record();
    assert_eq!(room.messages.len(), 3);
    assert_eq!(room.messages[1].text, "In progress.\n\nWhich option?");
    assert!(room.messages[1].turns.is_empty());
    assert_eq!(room.messages[1].ui_messages, [ui::card("result")]);
    assert!(team.last().ui_messages.is_empty());
    assert_eq!(team.last().text, tasks);
    assert_eq!(team.last().id, "p1");
    assert_eq!(team.asked_last(), ["Ada", "Bo"]);
    assert_eq!(team.turn_of(1).handed, 2);
    assert!(team.turn_of(1).open());
    team.host_says(1, json!({ "over": true, "state": "passed" }));
    team.working(&["Ada", "Bo"], 1).await;
    team.until("Rex replied", |team| team.turn_of(1).state == "replied")
        .await;
    assert_eq!(team.questions("Ada").len(), 1);
    assert_eq!(team.questions("Bo").len(), 1);
}

#[tokio::test]
async fn a_turns_own_posts_share_its_hand_offs_and_its_last_words_are_not_posted_twice() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy", "Di"]).await;
    team.post("@Ada start").await;
    team.working(&["Ada"], 1).await;
    let tool = |text: &'static str| {
        let team = &team;
        async move {
            let args = json!({ "action": "post", "room": "team", "text": text });
            let out = team
                .control
                .run(&tab_id(&team.thread("Ada")), "momo_room", args, None)
                .await;
            assert!(!out.is_error, "{}", out.text);
            out.text
        }
    };
    assert!(tool("@Bo first").await.contains("asked Bo"));
    // The second post of the same turn does not ask Bo again.
    assert_eq!(
        tool("@Bo @Cy @Di more").await,
        "Posted in Team; asked Cy, Di to answer."
    );
    assert_eq!(team.turns()[0], ["Ada:asked"], "its turn still runs");
    team.says("Ada", "Posted both.").await;
    assert_eq!(team.turns()[0], ["Ada:replied"]);
    assert_eq!(team.record().messages.len(), 3);
    // The home chat may post too: that is no answer to the room's question.
    team.working(&["Bo"], 1).await;
    let home = team.home("Bo").await;
    let args = json!({ "action": "post", "room": "team", "text": "From home." });
    let out = team
        .control
        .run(&tab_id(&home), "momo_room", args, None)
        .await;
    assert!(!out.is_error, "{}", out.text);
    assert_eq!(team.turns()[1], ["Bo:asked"]);
}

#[tokio::test]
async fn a_withheld_owner_answer_is_flagged_once_without_sharing_the_draft() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("Status?").await;
    team.working(&["Ada"], 1).await;
    assert!(team.questions("Ada")[0].contains("Never append NO_REPLY"));
    team.change("Ada", |chat| {
        chat.question(&team.mail(1, &team.ids["Ada"]));
        chat.shows(ui::card("draft"));
        chat.writes("private @Bo\nNO_REPLY");
    });
    team.ends(
        "Ada",
        json!({"stopReason":"stop","reply":"private","whole":"private @Bo\nNO_REPLY"}),
    )
    .await;
    team.settles().await;
    assert_eq!(team.turns()[0], ["Ada:failed"]);
    assert!(
        team.turn_of(1)
            .error
            .unwrap()
            .contains("No reply was posted")
    );
    assert!(
        !serde_json::to_string(&team.record())
            .unwrap()
            .contains("private")
    );
    assert_eq!(team.record().messages.len(), 1);
    assert!(team.is_quiet() && team.questions("Bo").is_empty());

    let notice = "previous answer to the owner was not posted";
    team.post("Please send it again").await;
    team.working(&["Ada"], 2).await;
    assert!(team.questions("Ada")[1].contains(notice));
    team.says("Ada", "Public progress").await;
    assert_eq!(team.last().text, "Public progress");
    assert_eq!(team.turn_of(2).state, "replied");
    team.post("Anything else?").await;
    team.working(&["Ada"], 3).await;
    assert!(!team.questions("Ada")[2].contains(notice));
    team.says("Ada", "NO_REPLY").await;
    assert_eq!(team.turn_of(4).state, "passed");
    assert_eq!(team.record().messages.len(), 4);
    assert!(team.is_quiet());
}

#[tokio::test]
async fn a_quiet_response_to_a_member_report_never_reopens_the_chain() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("@Bo check").await;
    team.working(&["Bo"], 1).await;
    team.says("Bo", "Done").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "@Bo private\nNO_REPLY").await;
    team.settles().await;
    assert_eq!(team.turn_of(2).state, "passed");
    assert!(team.turn_of(2).error.is_none());
    assert_eq!(team.record().messages.len(), 2);
    assert!(team.is_quiet());
    assert_eq!(team.questions("Bo").len(), 1);
    team.post("Status?").await;
    team.working(&["Ada"], 2).await;
    assert!(!team.questions("Ada")[1].contains("was not posted"));
    team.says("Ada", "NO_REPLY").await;
}

#[tokio::test]
async fn a_paired_member_must_post_its_answer_but_can_pass_in_silence() {
    let mut three = paired::Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    for (seq, words, state) in [
        (1, "private", "failed"),
        (2, "private\nNO_REPLY", "failed"),
        (3, "NO_REPLY", "passed"),
    ] {
        three.mac.post("Status?").await;
        let (chat, prompt) = three.asked("Rex").await;
        assert!(prompt.contains("Never append NO_REPLY"));
        three.mini.change_chat(&chat, |chat| {
            chat.last = json!({"id":seq, "stopReason":"stop", "reply":words});
        });
        three
            .mac
            .until("final receipt", |team| !team.turn_of(seq).open())
            .await;
        let turn = three.mac.turn_of(seq);
        assert_eq!(turn.state, state);
        assert_eq!(turn.error.is_some(), state == "failed");
        assert_eq!(three.mac.last().seq, seq);
        assert!(
            !serde_json::to_string(&three.mac.record())
                .unwrap()
                .contains("private")
        );
    }
}

#[tokio::test]
async fn a_turn_ends_as_its_run_did() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy", "Di"]).await;
    team.post("@all?").await;
    team.working(&["Ada", "Bo", "Cy", "Di"], 1).await;
    team.says("Ada", "Nothing.\n\nNO_REPLY").await;
    team.ends(
        "Bo",
        json!({ "stopReason": "error", "errorMessage": "Out of credits" }),
    )
    .await;
    team.ends("Cy", json!({ "stopReason": "aborted" })).await;
    // The outcome carries the reply's start; the post is the whole of it.
    team.ends(
        "Di",
        json!({ "stopReason": "stop", "reply": "Long", "whole": "Long story." }),
    )
    .await;
    assert_eq!(
        team.turns()[0],
        ["Ada:failed", "Bo:failed", "Cy:stopped", "Di:replied"]
    );
    let room = team.record();
    assert_eq!(
        room.messages[0].turns[0].error.as_deref(),
        Some("No reply was posted. Ask the bot to resend just the answer.")
    );
    assert_eq!(
        room.messages[0].turns[1].error.as_deref(),
        Some("Out of credits")
    );
    assert_eq!(room.messages.len(), 2);
    assert_eq!(room.messages[1].text, "Long story.");
    // Looking again changes nothing.
    team.control.settle_rooms().await;
    assert_eq!(team.record(), room);
}

#[tokio::test]
async fn stop_ends_one_member_or_all_of_them_together() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    team.post("@all?").await;
    team.working(&["Ada", "Bo", "Cy"], 1).await;
    team.command(json!({ "action": "roomStop", "id": team.room, "bot": team.ids["Bo"] }))
        .await;
    assert_eq!(team.turns()[0], ["Ada:asked", "Bo:stopped", "Cy:asked"]);
    assert_eq!(team.aborted(), [tab_id(&team.thread("Bo"))]);
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    assert_eq!(team.turns()[0], ["Ada:stopped", "Bo:stopped", "Cy:stopped"]);
    let mut aborted = team.aborted();
    aborted.sort();
    let mut chats = ["Ada", "Bo", "Cy"].map(|name| tab_id(&team.thread(name)));
    chats.sort();
    assert_eq!(aborted, chats);
    // Words that were on their way are not posted after a stop, and hand to nobody.
    team.says("Ada", "@Bo go on").await;
    assert_eq!(team.record().messages.len(), 1);
}

#[tokio::test]
async fn a_member_that_cannot_answer_says_why_and_holds_nobody_back() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.command(json!({ "action": "update", "id": team.ids["Bo"], "paused": true }))
        .await;
    team.post("@all?").await;
    team.working(&["Ada"], 1).await;
    team.until("Bo failed", |team| team.turns()[0][1] == "Bo:failed")
        .await;
    let why = team.record().messages[0].turns[1].error.clone().unwrap();
    assert_eq!(why, "Bo is paused.");
    // A chat closed under its turn.
    team.control.settle_rooms().await;
    let thread = team.thread("Ada");
    team.chats.lock().unwrap().remove(&thread);
    team.show();
    team.control.settle_rooms().await;
    assert_eq!(team.turns()[0][0], "Ada:failed");
    // A resend of one message id posts once.
    for _ in 0..2 {
        team.command(
            json!({ "action": "roomPost", "id": team.room, "text": "Again", "messageId": "m1" }),
        )
        .await;
    }
    assert_eq!(team.record().messages.len(), 2);
}

#[tokio::test]
async fn a_relaunch_goes_on_with_running_turns_and_ends_the_lost_ones() {
    let root = Scratch::new();
    let files: Files = kept_files(&root);
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("@all?").await;
    team.working(&["Ada", "Bo"], 1).await;
    let mut room = team.record();
    let (ada, bo) = (team.thread("Ada"), team.thread("Bo"));
    // A question the quit cut off before it was handed over is handed over now.
    room.messages[0].turns[1].delivered = false;
    room.id = "room-kept".into();
    let ids = team.ids.clone();
    let weak = Arc::downgrade(&team.control.0);
    team.control.host.port().close();
    drop(team);
    for _ in 0..2_000 {
        if weak.upgrade().is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }

    let clock = Arc::new(Mutex::new(1_000.0));
    let now = clock.clone();
    let chats = Chats::default();
    for (session, name) in [(&ada, "ada"), (&bo, "bo")] {
        let folder = root.0.join(name).to_string_lossy().into_owned();
        let chat = Chat {
            folder,
            ..Chat::default()
        };
        chats.lock().unwrap().insert(session.clone(), chat);
    }
    let (control, asked) = rig_files_at(
        world(&chats),
        Caps::default(),
        &files,
        Arc::new(move || *now.lock().unwrap()),
        bots_main(Mails::default(), fake(&chats)),
    );
    control.rooms().add(room);
    let team = Team {
        control,
        asked,
        chats,
        version: AtomicU64::new(1),
        room: "room-kept".into(),
        ids,
        turn: AtomicU64::new(0),
    };
    team.control.settle_rooms().await;
    team.working(&["Bo"], 1).await;
    // Bo's goes on and answers; Ada's run is gone, which its turn says once nothing brought it back.
    team.says("Bo", "Here.").await;
    assert_eq!(team.last().text, "Here.");
    assert_eq!(team.turns()[0], ["Ada:asked", "Bo:replied"]);
    *clock.lock().unwrap() += 61_000.0;
    team.control.settle_rooms().await;
    assert_eq!(team.turns()[0], ["Ada:failed", "Bo:replied"]);
}

#[tokio::test]
async fn deleting_a_bot_stops_its_turn_and_removes_it_from_every_group() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let id = &team.ids["Ada"];
    team.update(json!({"replyMode":format!("bot:{id}")})).await;
    team.post("keep this post").await;
    team.working(&["Ada"], 1).await;
    let thread = team.thread("Ada");
    let other = team.second_group(&["Ada"]);
    team.control
        .rooms()
        .change(&other, |r| r.reply_mode = format!("bot:{id}"));
    let expected = team
        .control
        .bots_command(json!({"action":"deletePreview","id":id}))
        .await
        .unwrap();
    team.command(json!({"action":"delete","id":id,"expected":expected}))
        .await;
    assert_eq!(team.aborted(), [tab_id(&thread)]);
    assert_eq!(team.turns()[0], ["Ada:stopped"]);
    assert_eq!(team.record().messages[0].text, "keep this post");
    assert_eq!(team.record().members, [team.ids["Bo"].clone()]);
    assert_eq!(team.record().reply_mode, format!("bot:{}", team.ids["Bo"]));
    let rooms = team.control.rooms();
    let second = rooms.find(&other).unwrap();
    assert!(second.members.is_empty());
    assert_eq!(second.reply_mode, "all");
}

#[tokio::test]
async fn deleting_a_group_stops_its_turns_and_keeps_the_chats() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("hi").await;
    team.working(&["Ada"], 1).await;
    let thread = team.thread("Ada");
    team.command(json!({ "action": "roomDelete", "id": team.room }))
        .await;
    assert_eq!(team.aborted(), [tab_id(&thread)]);
    assert!(team.control.bot_named("Ada").unwrap().has_session(&thread));
    let out = team
        .control
        .run(
            &tab_id(&thread),
            "momo_room",
            json!({ "action": "list" }),
            None,
        )
        .await;
    assert_eq!(out.text, "You are in no group.");
    // A session that is no bot's chat has no rooms.
    let (text, is_error) = run(&team.control, "momo_room", json!({ "action": "list" })).await;
    assert!(is_error && text.contains("works in a bot's chat"), "{text}");
}

/// What a bot is besides its rooms: its record's Home, its folder's files, its items and its other chats.
#[derive(Debug, PartialEq)]
struct Own {
    home: Option<String>,
    handle: Option<crate::agent::ResumeHandle>,
    paused: bool,
    files: BTreeMap<String, String>,
    items: Value,
    home_chat: String,
    mailed: Vec<String>,
}

impl Team {
    fn mailed_home(&self, name: &str) -> Vec<String> {
        let home = tab_id(&self.control.bot_named(name).unwrap().home.unwrap());
        let asked = self.asked.lock().unwrap();
        asked
            .iter()
            .filter(|(method, args)| {
                matches!(method.as_str(), "mail" | "command") && args["tabId"] == json!(home)
            })
            .map(|(method, args)| format!("{method} {args}"))
            .collect()
    }

    fn own(&self, name: &str) -> Own {
        let bot = self.control.bot_named(name).unwrap();
        let folder = std::path::Path::new(&bot.folder);
        let files = ["SOUL.md", "MEMORY.md", "memory/deploys.md"].map(|file| {
            let text = std::fs::read_to_string(folder.join(file)).unwrap();
            (file.to_owned(), text)
        });
        let items = self.control.items();
        let items: Vec<_> = items.bot_open(&bot.id).cloned().collect();
        let home = bot.home.clone().unwrap();
        Own {
            handle: bot.home_handle.clone(),
            paused: bot.paused,
            files: files.into(),
            items: json!(items),
            home_chat: format!("{:?}", self.chats.lock().unwrap()[&home].last),
            mailed: self.mailed_home(name),
            home: bot.home,
        }
    }
}

#[tokio::test]
async fn a_bots_home_is_untouched_by_its_groups_and_works_during_and_after_them() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    // Both have a Home with work of their own before anyone speaks in the room.
    team.home("Ada").await;
    team.home("Bo").await;
    team.post("@all hello").await;
    team.working(&["Ada", "Bo"], 1).await;
    for name in ["Ada", "Bo"] {
        let bot = team.control.bot_named(name).unwrap();
        let folder = std::path::Path::new(&bot.folder);
        std::fs::create_dir_all(folder.join("memory")).unwrap();
        std::fs::write(folder.join("SOUL.md"), format!("# {name}\n\nPlans.\n")).unwrap();
        std::fs::write(folder.join("MEMORY.md"), "- [Deploys](memory/deploys.md)\n").unwrap();
        std::fs::write(folder.join("memory/deploys.md"), "On Fridays.\n").unwrap();
        let item = crate::agentctl::journal::items::ItemRecord {
            id: format!("item-{name}"),
            bot: bot.id.clone(),
            number: 1,
            status: "working".into(),
            session: bot.home.clone().unwrap(),
            title: "Its own".into(),
            version: 1,
            ..Default::default()
        };
        team.control.items().add(item).unwrap();
    }
    let before = ["Ada", "Bo"].map(|name| team.own(name));
    let same = |stage: &str| {
        for (name, own) in ["Ada", "Bo"].iter().zip(&before) {
            assert_eq!(&team.own(name), own, "{name}, {stage}");
        }
    };
    assert!(before.iter().all(|own| own.mailed.is_empty()), "{before:?}");
    // Every room question went to the room's chat, which is another session in the same folder.
    for (name, own) in ["Ada", "Bo"].iter().zip(&before) {
        assert_ne!(own.home.as_deref(), Some(team.thread(name).as_str()));
    }
    team.says("Ada", "@Bo take it").await;
    team.says("Bo", "Mine.").await;
    team.working(&["Bo"], 2).await;
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    same("after answers, a hand-off and a stop");
    // Stopping the room stopped only the room's chat.
    let homes = before
        .each_ref()
        .map(|own| tab_id(own.home.as_ref().unwrap()));
    assert!(team.aborted().iter().all(|tab| !homes.contains(tab)));
    // What is sent to a grouped bot still reaches its Home, not the room's chat.
    let tell = |name: &'static str, n: usize| {
        let team = &team;
        async move {
            let home = team.control.bot_named(name).unwrap().home.unwrap();
            let args = json!({ "session": &home, "message": format!("Report {n}") });
            let (text, is_error) = run(&team.control, "momo_session_send", args).await;
            assert!(!is_error, "{text}");
            let sent = team.mailed_home(name);
            assert!(
                sent.last()
                    .is_some_and(|mail| mail.contains(&format!("Report {n}"))),
                "{sent:?}"
            );
            // No other chat of its got it.
            let asked = team.asked.lock().unwrap();
            let reports = asked.iter().filter(|(method, args)| {
                method == "mail" && args.to_string().contains(&format!("Report {n}"))
            });
            for (_, args) in reports {
                assert_eq!(args["tabId"], json!(tab_id(&home)));
            }
        }
    };
    tell("Bo", 1).await;
    // Out of the group, then without the group: the same Home either way.
    let bo = team.control.bot_named("Bo").unwrap();
    team.update(json!({ "bots": ["Ada"] })).await;
    assert_eq!(team.control.bot_named("Bo").unwrap().home, bo.home);
    tell("Bo", 2).await;
    team.command(json!({ "action": "roomDelete", "id": team.room }))
        .await;
    assert_eq!(team.own("Ada"), before[0]);
    tell("Ada", 1).await;
    // Kept so across a restart: the journal names the same Homes and every chat.
    let kept = std::fs::read_to_string(root.0.join("bots.json")).unwrap();
    for own in &before {
        assert!(kept.contains(own.home.as_deref().unwrap()));
    }
}

#[tokio::test]
async fn a_room_chat_never_becomes_the_home_when_the_home_is_deleted() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let home = team.home("Ada").await;
    team.post("@Ada one").await;
    team.working(&["Ada"], 1).await;
    let thread = team.thread("Ada");
    // The home goes, by the session list's delete.
    team.chats.lock().unwrap().remove(&home);
    team.control.bots().forget_sessions(|path, _| path == home);
    team.show();
    let ada = team.control.bot_named("Ada").unwrap();
    assert_eq!(ada.home, None, "the only chat left is the room's");
    // Neither seeing that chat again nor opening the home takes it.
    team.settles().await;
    assert_eq!(team.control.bot_named("Ada").unwrap().home, None);
    let next = team.home("Ada").await;
    assert_ne!(next, thread);
    // The room goes on in its own chat, and stops only that one.
    team.says("Ada", "Done.").await;
    team.post("@Ada two").await;
    team.working(&["Ada"], 2).await;
    assert_eq!(team.thread("Ada"), thread);
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    assert_eq!(team.aborted(), [tab_id(&thread)]);
    assert!(team.mailed_home("Ada").is_empty());
}

#[tokio::test]
async fn a_room_chat_made_the_home_is_never_asked_or_stopped_for_the_room() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.home("Ada").await;
    team.post("@Ada one").await;
    team.working(&["Ada"], 1).await;
    let old = team.thread("Ada");
    // The owner makes the chat at work for the room the home chat.
    team.control
        .set_home_chat(&team.ids["Ada"], &old)
        .await
        .unwrap();
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    assert_eq!(team.turns()[0], ["Ada:stopped"]);
    assert!(team.aborted().is_empty(), "the home chat goes on");
    let before = team.mailed_home("Ada");
    // The next question opens another chat for the room, which is told the room from its start.
    team.post("@Ada two").await;
    team.until("another chat", |team| {
        team.record().threads[&team.ids["Ada"]] != old
    })
    .await;
    team.working(&["Ada"], 1).await;
    assert!(team.questions("Ada")[0].contains("Owner: @Ada one"));
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    assert_eq!(team.aborted(), [tab_id(&team.thread("Ada"))]);
    let ada = team.control.bot_named("Ada").unwrap();
    assert_eq!(ada.home.as_deref(), Some(old.as_str()));
    assert_eq!(team.mailed_home("Ada"), before);
}

#[tokio::test]
async fn a_bot_joins_one_group_and_one_already_in_two_stays_until_it_is_taken_out() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    for name in ["Cy", "Di"] {
        let (text, is_error) = run(
            &team.control,
            "momo_bot",
            json!({ "action": "create", "name": name }),
        )
        .await;
        assert!(!is_error, "{text}");
    }
    let make = |bots: Value| {
        let request = json!({ "action": "roomCreate", "name": "Other", "bots": bots });
        team.control.bots_command(request)
    };
    let refused = make(json!(["Cy", "Ada"])).await.unwrap_err();
    assert_eq!(
        refused.message(),
        "Ada is already in the group \"Team\". A bot is in one group at a time."
    );
    assert_eq!(team.control.rooms().all().len(), 1);
    make(json!(["Cy"])).await.unwrap();
    let join = |bots: Value| {
        let request = json!({ "action": "roomUpdate", "id": team.room, "bots": bots });
        team.control.bots_command(request)
    };
    assert!(join(json!(["Ada", "Bo", "Cy"])).await.is_err());
    assert_eq!(team.record().members.len(), 2);
    join(json!(["Ada", "Bo", "Di"])).await.unwrap();

    // In two groups from before: both still change, and once taken out of one it cannot come back.
    let two = team.second_group(&["Ada", "Bo"]);
    join(json!(["Ada", "Di"])).await.unwrap();
    let update =
        json!({ "action": "roomUpdate", "id": two, "name": "Pair", "bots": ["Ada", "Bo"] });
    team.command(update).await;
    assert!(join(json!(["Ada", "Bo", "Di"])).await.is_err());
    // Out of its last group it is free again.
    team.command(json!({ "action": "roomDelete", "id": two }))
        .await;
    join(json!(["Ada", "Bo", "Di"])).await.unwrap();
}

#[tokio::test]
async fn two_groups_never_hand_each_other_a_new_budget() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let two = team.second_group(&["Ada", "Bo"]);
    team.post("@Ada start").await;
    team.working(&["Ada"], 1).await;
    // From the first group's chat into the second: the post is there, and asks nobody.
    let args = json!({ "action": "post", "room": &two, "text": "@Bo go on in Team" });
    let said = team.tool(&team.thread("Ada"), args.clone()).await;
    assert!(said.contains("asks nobody"), "{said}");
    let posts = |id: &str| team.control.rooms().find(id).unwrap().messages.clone();
    assert_eq!(posts(&two).len(), 1);
    assert!(posts(&two)[0].turns.is_empty());
    // Nor once the first group is gone, or its turn is over.
    team.says("Ada", "Done.").await;
    team.tool(&team.thread("Ada"), args.clone()).await;
    let thread = team.thread("Ada");
    team.command(json!({ "action": "roomDelete", "id": team.room }))
        .await;
    team.tool(&thread, args.clone()).await;
    assert!(posts(&two).iter().all(|post| post.turns.is_empty()));
    // The home chat starts a chain of its own, as ever.
    let home = team.home("Ada").await;
    let said = team.tool(&home, args.clone()).await;
    assert!(said.contains("asked Bo"), "{said}");
    // Not while it answers a paired device's group: that is the same loop over two computers.
    let ask = json!({
        "action": "roomAsk", "id": team.ids["Ada"], "room": "room-far", "roomName": "Far",
        "mailId": "room-room-far-1-x", "text": "In the group “Far”, Owner: go",
    });
    team.control
        .bots_from(ask, "dev-b", "MacBook", None)
        .await
        .unwrap();
    let said = team.tool(&home, args).await;
    assert!(said.contains("asks nobody"), "{said}");
}

#[tokio::test]
async fn a_question_waiting_for_a_sleeping_chat_goes_with_its_stop_or_its_group() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("@Ada one").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "Done.").await;
    let asleep = |asleep: bool| {
        team.change("Ada", |chat| chat.asleep = asleep);
        team.show();
    };
    let kept = || {
        let outbox = team.control.host.outbox().unwrap();
        outbox.holds(&format!(
            "room-{}-{}-{}",
            team.room,
            team.last().seq,
            team.ids["Ada"]
        ))
    };
    // It is told once the chat is awake, and is delivered from then on.
    asleep(true);
    team.post("@Ada two").await;
    team.until("kept", |_| kept()).await;
    team.settles().await;
    assert!(!team.last().turns[0].delivered);
    asleep(false);
    team.settles().await;
    team.working(&["Ada"], 2).await;
    assert!(team.last().turns[0].delivered);
    team.says("Ada", "Done too.").await;
    // Stopped while it waits: it never arrives.
    asleep(true);
    team.post("@Ada three").await;
    team.until("kept", |_| kept()).await;
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    assert!(!kept());
    asleep(false);
    team.settles().await;
    assert_eq!(team.questions("Ada").len(), 2);
    assert_eq!(team.last().turns[0].state, "stopped");
    // The same with its group.
    asleep(true);
    team.post("@Ada four").await;
    team.until("kept", |_| kept()).await;
    let thread = tab_id(&team.thread("Ada"));
    team.command(json!({ "action": "roomDelete", "id": team.room }))
        .await;
    team.chats
        .lock()
        .unwrap()
        .values_mut()
        .for_each(|chat| chat.asleep = false);
    team.settles().await;
    assert_eq!(team.mailed(&thread).len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_stopped_on_its_way_is_stopped_when_it_arrives() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let (there, go) = hold("(slow)");
    team.post("@Ada (slow) one").await;
    left(there).await;
    // Nobody took it yet, so the room does not say so.
    assert!(!team.last().turns[0].delivered);
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    team.post("@Ada two").await;
    go.send(()).unwrap();
    // Its chat starts the turn: that one stops, and only then the next question goes in.
    team.working(&["Ada"], 1).await;
    team.until("stopped", |team| !team.aborted().is_empty())
        .await;
    assert_eq!(team.aborted(), [tab_id(&team.thread("Ada"))]);
    assert_eq!(team.questions("Ada").len(), 1);
    team.show_outcome("Ada", json!({ "stopReason": "aborted" }))
        .await;
    team.working(&["Ada"], 2).await;
    let next = team.questions("Ada")[1].clone();
    assert!(next.contains("@Ada two"), "{next}");
    team.says("Ada", "Two.").await;
    // Handed over is not yet accepted: a turn that ends in between is settled right after it is.
    team.until("replied", |team| {
        team.turns()[..2] == [["Ada:stopped"], ["Ada:replied"]]
    })
    .await;
}

#[tokio::test]
async fn a_stop_before_the_turn_shows_stops_it_once_it_does() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("@Ada one").await;
    // Taken, and its chat does not show the turn yet.
    team.until("taken", |team| team.turns_delivered()).await;
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    assert!(team.aborted().is_empty());
    team.working(&["Ada"], 1).await;
    team.until("stopped", |team| !team.aborted().is_empty())
        .await;
    assert_eq!(team.aborted(), [tab_id(&team.thread("Ada"))]);
}

#[tokio::test]
async fn quick_questions_are_answered_in_order_each_with_its_own_budget() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    for text in ["@Ada first", "@Ada second", "@Ada third"] {
        team.post(text).await;
    }
    team.working(&["Ada"], 1).await;
    team.settles().await;
    // One at a time: what is asked meanwhile waits for the end of the turn.
    let asked = team.questions("Ada");
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("@Ada first") && !asked[0].contains("@Ada second"));
    team.says("Ada", "One. @Bo").await;
    assert_eq!(
        team.turns(),
        [
            vec!["Ada:replied"],
            vec!["Ada:asked"],
            vec!["Ada:asked"],
            vec!["Bo:asked"],
        ]
    );
    assert_eq!((team.last().root, team.last().hops), (1, 1));
    team.working(&["Ada"], 2).await;
    let second = team.questions("Ada")[1].clone();
    assert!(second.contains("@Ada second"), "{second}");
    // Neither what the chat was asked before nor what comes after it.
    assert!(
        !second.contains("@Ada first") && !second.contains("@Ada third"),
        "{second}"
    );
    team.says("Ada", "Two. @Cy").await;
    assert_eq!((team.last().root, team.last().hops), (2, 1));
    assert_eq!(
        team.last().turns.len(),
        1,
        "its own hand-off, not the first's"
    );
    team.working(&["Ada"], 3).await;
    team.says("Ada", "Three.").await;
    let room = team.record();
    let handed: Vec<u32> = room.messages[..3]
        .iter()
        .map(|message| message.turns[0].handed)
        .collect();
    assert_eq!(handed, [1, 1, 0]);
    assert!(
        room.messages[..3]
            .iter()
            .all(|message| message.turns[0].state == "replied")
    );
}

#[tokio::test]
async fn what_a_refused_question_told_is_told_with_the_next() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.rex(&["Ada", "Rex"]).await;
    team.post("The code is 42").await;
    team.post("@Rex (refuse) look").await;
    team.until("refused", |team| team.turns()[1] == ["Rex:failed"])
        .await;
    let room = team.record();
    let turn = &room.messages[1].turns[0];
    assert_eq!(turn.error.as_deref(), Some("Rex is busy moving."));
    assert!(!turn.delivered);
    assert_eq!(room.seen.get("bot-rex"), None);
    team.post("@Rex and now?").await;
    team.until("taken", |team| team.last().turns[0].delivered)
        .await;
    let text = {
        let asked = team.asked.lock().unwrap();
        let mut asks = asked.iter().rev();
        let last = asks.find(|(_, args)| args["request"]["action"] == "roomAsk");
        last.unwrap().1["request"]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(
        text.contains("The code is 42") && text.contains("(refuse) look"),
        "{text}"
    );
    assert_eq!(team.record().seen.get("bot-rex"), Some(&3));
}

impl Team {
    /// Rex of the paired computer Mini joins, so the group is `members`.
    async fn rex(&self, members: &[&str]) {
        let rex = json!({ "id": "bot-rex", "name": "Rex", "folder": "/h/rex", "home": "/h/rex.jsonl", "sessions": ["/h/rex.jsonl"] });
        self.control.bots_remote(&json!({
            "device": "dev-a", "name": "Mini", "online": true,
            "change": { "version": "e1.1", "state": { "bots": [rex], "items": [] } },
        }));
        self.update(json!({ "bots": members, "replyMode": "mentions" }))
            .await;
    }

    /// The mail id of the question on the post `seq` to the bot `id`.
    fn mail(&self, seq: u64, id: &str) -> String {
        format!("room-{}-{seq}-{id}", self.room)
    }

    /// What Mini answers from now on when it is asked about Rex's question on the post `seq`.
    fn host_says(&self, seq: u64, told: Value) {
        let chat = Chat {
            last: told,
            ..Chat::default()
        };
        let mail = self.mail(seq, "bot-rex");
        self.chats.lock().unwrap().insert(mail, chat);
    }

    /// What Mini answers when it is asked Rex's question on the post `seq`, one of `told` each time.
    fn host_answers(&self, seq: u64, told: &[Value]) {
        let chat = Chat {
            last: told.iter().rev().cloned().collect(),
            ..Chat::default()
        };
        let key = format!("answers {}", self.mail(seq, "bot-rex"));
        self.chats.lock().unwrap().insert(key, chat);
    }

    /// The requests of `action` paired computers got.
    fn asked_there(&self, action: &str) -> Vec<Value> {
        let asked = self.asked.lock().unwrap();
        let asks = asked.iter().filter(|(method, args)| {
            method == "botsCommand" && args["request"]["action"] == action
        });
        asks.map(|(_, args)| args["request"].clone()).collect()
    }

    /// Rex posts from Mini, with what its computer says of the post.
    async fn rex_posts(&self, text: &str, id: &str, told: Value) {
        let mut post = json!({ "device": "dev-a", "room": self.room, "bot": "bot-rex", "text": text, "id": id });
        for (key, value) in told.as_object().unwrap() {
            post[key] = value.clone();
        }
        self.control.bots_room_post(&post).await.unwrap();
    }

    fn turn_of(&self, seq: u64) -> crate::agentctl::journal::rooms::RoomTurn {
        let room = self.record();
        let post = room.messages.iter().find(|post| post.seq == seq).unwrap();
        post.turns[0].clone()
    }

    /// A paired computer's group Far asks Ada of this one.
    async fn far_asks(&self, mail: &str, text: &str) {
        let ask = json!({
            "action": "roomAsk", "id": self.ids["Ada"], "room": "room-far", "roomName": "Far", "mailId": mail, "text": text,
        });
        self.far(ask).await;
    }

    async fn far(&self, request: Value) -> Value {
        self.control
            .bots_from(request, "dev-b", "MacBook", None)
            .await
            .unwrap()
    }

    /// What this computer says of Far's question `mail`.
    async fn far_state(&self, mail: &str) -> Value {
        self.far(json!({ "action": "roomAskState", "id": self.ids["Ada"], "room": "room-far", "mailId": mail }))
            .await
    }

    async fn far_stops(&self, mail: &str) {
        self.far(json!({ "action": "roomAskStop", "id": self.ids["Ada"], "room": "room-far", "mailId": mail }))
            .await;
    }

    fn change_chat(&self, session: &str, change: impl FnOnce(&mut Chat)) {
        change(self.chats.lock().unwrap().get_mut(session).unwrap());
        self.show();
    }

    fn kept(&self, mail: &str) -> bool {
        self.control.host.outbox().unwrap().holds(mail)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chat_that_became_the_home_meanwhile_is_never_stopped() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let ada = &team.ids["Ada"];
    // On its way to the chat the owner makes the home, and stopped before it arrives.
    let (there, go) = hold("(homeward)");
    team.post("@Ada (homeward) one").await;
    left(there).await;
    let first = team.thread("Ada");
    team.control.bots().change(ada, |bot| {
        bot.home = Some(first.clone());
    });
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    go.send(()).unwrap();
    team.until("arrived", |team| !team.mailed(&tab_id(&first)).is_empty())
        .await;
    team.change_chat(&first, |chat| chat.busy = true);
    team.settles().await;
    assert!(team.aborted().is_empty(), "the home chat goes on");
    // The same with one that arrived and whose turn does not show yet when the room stops.
    team.post("@Ada two").await;
    team.until("another chat", |team| team.thread("Ada") != first)
        .await;
    team.until("taken", |team| team.turns_delivered()).await;
    let second = team.thread("Ada");
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    team.control.bots().change(ada, |bot| {
        bot.home = Some(second.clone());
    });
    team.change_chat(&second, |chat| chat.busy = true);
    team.settles().await;
    assert!(team.aborted().is_empty(), "nor the next one");
}

#[tokio::test]
async fn a_paired_rooms_post_from_another_groups_chat_is_only_kept() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    // From here: Ada answers in this computer's group and posts in Far, which asked its home chat.
    let home = team.home("Ada").await;
    team.far_asks("room-room-far-1-ada", "In the group “Far”, Owner: go")
        .await;
    team.post("@Ada start").await;
    team.working(&["Ada"], 1).await;
    let args = json!({ "action": "post", "room": "Far", "text": "@Rex go on" });
    let said = team.tool(&team.thread("Ada"), args.clone()).await;
    assert!(said.contains("asks nobody"), "{said}");
    let said = team.tool(&home, args.clone()).await;
    assert!(!said.contains("asks nobody"), "{said}");
    // Far's turn is over: what the home chat says now is the person's again.
    team.change_chat(&home, |chat| {
        chat.last = json!({ "id": 1, "stopReason": "stop" })
    });
    team.tool(&home, args).await;
    let told: Vec<(Value, Value)> = {
        let asked = team.asked.lock().unwrap();
        let posts = asked
            .iter()
            .filter(|(method, _)| method == "botsRoomPostTo");
        posts
            .map(|(_, args)| (args["post"]["mailId"].clone(), args["post"]["said"].clone()))
            .collect()
    };
    assert_eq!(
        told,
        [
            (Value::Null, json!("elsewhere")),
            (json!("room-room-far-1-ada"), Value::Null),
            (Value::Null, json!("unasked")),
        ]
    );

    // From there: Rex has a question of this group and asked nobody for it.
    team.rex(&["Ada", "Bo", "Rex"]).await;
    team.host_says(2, json!({ "over": false }));
    team.post("@Rex look").await;
    team.until("asked", |team| team.last().turns[0].delivered)
        .await;
    let asked = team.last().seq;
    team.rex_posts("@Ada @Bo go on", "p1", json!({ "said": "elsewhere" }))
        .await;
    assert!(team.last().turns.is_empty(), "it asks nobody");
    let turn = team.turn_of(asked);
    assert!(turn.open() && !turn.posted && turn.handed == 0, "{turn:?}");
    // Its answer hands on.
    let mail = team.mail(asked, "bot-rex");
    team.rex_posts("@Bo go on", "p2", json!({ "mailId": mail }))
        .await;
    assert_eq!(team.turns().last().unwrap(), &["Bo:asked"]);
    assert_eq!(team.turn_of(asked).handed, 1);
}

#[tokio::test]
async fn a_stop_reaches_the_turn_whose_question_the_outbox_still_holds() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let home = team.home("Ada").await;
    let run = |busy: bool, id: u64| {
        team.change_chat(&home, |chat| {
            chat.busy = busy;
            chat.last = json!({ "id": id, "stopReason": "stop" });
        });
    };
    // A paired computer's question is at work, and no pass of the outbox has heard that its chat journaled it.
    team.far_asks("far-1", "One?").await;
    run(true, 0);
    // The outcome of before is not its: only `id` 0 shows from here on.
    assert!(team.kept("far-1"));
    team.far_stops("far-1").await;
    assert!(!team.kept("far-1"));
    assert!(
        team.aborted().is_empty(),
        "an outcome came since: no longer surely its turn"
    );
    run(false, 1);
    team.far_asks("far-2", "Two?").await;
    team.change_chat(&home, |chat| chat.busy = true);
    assert!(team.kept("far-2"));
    team.far_stops("far-2").await;
    assert_eq!(team.aborted(), [tab_id(&home)]);
    // What it asks next goes in once that turn is over.
    team.far_asks("far-3", "Three?").await;
    assert_eq!(team.mailed(&tab_id(&home)).len(), 2);
    run(false, 2);
    team.until("three", |team| team.mailed(&tab_id(&home)).len() == 3)
        .await;
    // Stopped before its turn shows: it stops once it does.
    team.far_stops("far-3").await;
    assert_eq!(team.aborted().len(), 1);
    team.change_chat(&home, |chat| chat.busy = true);
    team.until("stopped", |team| team.aborted().len() == 2)
        .await;
    run(false, 3);
    team.settles().await;
    // One a sleeping chat never got: the turn that runs is the person's.
    team.change_chat(&home, |chat| chat.asleep = true);
    team.far_asks("far-4", "Four?").await;
    assert!(team.kept("far-4"));
    team.change_chat(&home, |chat| {
        chat.asleep = false;
        chat.busy = true;
    });
    team.far_stops("far-4").await;
    team.settles().await;
    assert_eq!(team.aborted().len(), 2);
    assert_eq!(team.mailed(&tab_id(&home)).len(), 3);

    // A group of this computer, stopped and deleted.
    for (n, action) in ["roomStop", "roomDelete"].into_iter().enumerate() {
        team.post("@Bo go").await;
        team.working(&["Bo"], n + 1).await;
        assert!(team.kept(&team.mail(team.last().seq, &team.ids["Bo"])));
        let bo = tab_id(&team.thread("Bo"));
        team.command(json!({ "action": action, "id": team.room }))
            .await;
        assert_eq!(team.aborted()[2..], vec![bo; n + 1]);
        if n == 0 {
            team.show_outcome("Bo", json!({ "stopReason": "aborted" }))
                .await;
        }
    }
}

#[tokio::test]
async fn a_paired_member_gets_its_next_question_once_the_one_before_is_over() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.rex(&["Ada", "Bo", "Rex"]).await;
    let sent = |team: &Team| -> Vec<Value> {
        let asks = team.asked_there("roomAsk").into_iter();
        asks.map(|ask| ask["mailId"].clone()).collect()
    };
    let mail = |seq| json!(team.mail(seq, "bot-rex"));
    for seq in 1..=3 {
        team.host_says(seq, json!({ "over": false }));
    }
    for text in ["@Rex one", "@Rex two", "@Rex three"] {
        team.post(text).await;
    }
    team.until("asked about", |team| {
        !team.asked_there("roomAskState").is_empty()
    })
    .await;
    assert_eq!(sent(&team), [mail(1)]);
    // It answers: its turn may go on, so the second waits, and only the first has posted.
    team.rex_posts("One. @Ada", "p1", json!({ "mailId": mail(1) }))
        .await;
    team.settles().await;
    assert_eq!(sent(&team), [mail(1)]);
    assert!(team.turn_of(1).posted && !team.turn_of(2).posted);
    team.host_says(1, json!({ "over": true, "state": "passed" }));
    team.until("the second", |team| sent(team).len() == 2).await;
    assert_eq!(team.turn_of(1).state, "replied");
    assert!(team.turn_of(2).open() && team.turn_of(3).open());
    // A late word of the first turn stays in its chain, where it asked Ada already.
    team.rex_posts("Also @Ada", "p2", json!({ "mailId": mail(1) }))
        .await;
    assert!(team.last().turns.is_empty());
    assert_eq!(team.turn_of(2).handed, 0);
    // The second had nothing to add, and the third goes in without a post.
    team.host_says(2, json!({ "over": true, "state": "passed" }));
    team.until("the third", |team| sent(team).len() == 3).await;
    assert_eq!(team.turn_of(2).state, "passed");
    team.host_says(
        3,
        json!({ "over": true, "state": "failed", "error": "No tokens." }),
    );
    team.until("failed", |team| !team.turn_of(3).open()).await;
    assert_eq!(team.turn_of(3).error.as_deref(), Some("No tokens."));
}

#[tokio::test]
async fn an_older_hosts_post_answers_the_oldest_question_alone() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.rex(&["Ada", "Bo", "Rex"]).await;
    team.post("@Rex one").await;
    team.post("@Rex two").await;
    team.until("asked", |team| team.turn_of(1).delivered).await;
    team.settles().await;
    assert_eq!(team.asked_there("roomAsk").len(), 1);
    team.rex_posts("One.", "p1", json!({})).await;
    assert_eq!(team.turn_of(1).state, "replied");
    assert!(team.turn_of(2).open());
    team.until("the second", |team| team.asked_there("roomAsk").len() == 2)
        .await;
    // Stopped, the next one does not wait for it.
    team.post("@Rex three").await;
    team.until("taken", |team| team.turn_of(2).delivered).await;
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    assert_eq!(team.asked_there("roomAskStop").len(), 1);
    team.post("@Rex four").await;
    team.until("the fourth", |team| team.asked_there("roomAsk").len() == 3)
        .await;
}

#[tokio::test]
async fn a_paired_group_hears_when_the_turn_for_its_question_is_over() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let home = team.home("Ada").await;
    // Never asked, or asked before this launch.
    let lost = team.far_state("far-0").await;
    assert_eq!(
        (&lost["over"], &lost["state"]),
        (&json!(true), &json!("failed"))
    );
    team.far_asks("far-1", "One?").await;
    team.change_chat(&home, |chat| chat.busy = true);
    assert_eq!(team.far_state("far-1").await["over"], false);
    team.change_chat(&home, |chat| {
        chat.busy = false;
        chat.last = json!({ "id": 1, "stopReason": "stop" });
    });
    let over = team.far_state("far-1").await;
    assert_eq!(
        (&over["over"], &over["state"]),
        (&json!(true), &json!("passed"))
    );
    for (id, stop, state) in [(2, "aborted", "stopped"), (3, "error", "failed")] {
        let mail = format!("far-{id}");
        team.far_asks(&mail, "Next?").await;
        team.change_chat(&home, |chat| {
            chat.last = json!({ "id": id, "stopReason": stop, "errorMessage": "No tokens." });
        });
        let over = team.far_state(&mail).await;
        assert_eq!(
            (&over["over"], &over["state"]),
            (&json!(true), &json!(state))
        );
    }
    // Asked during a turn of the person's: that one ends, and the question's own runs.
    team.change_chat(&home, |chat| chat.busy = true);
    team.far_asks("far-4", "Four?").await;
    team.change_chat(&home, |chat| {
        chat.last = json!({ "id": 4, "stopReason": "stop" })
    });
    assert_eq!(team.far_state("far-4").await["over"], false);
    team.change_chat(&home, |chat| {
        chat.busy = false;
        chat.last = json!({ "id": 5, "stopReason": "stop" });
    });
    assert_eq!(team.far_state("far-4").await["over"], true);
}

impl Team {
    fn is_quiet(&self) -> bool {
        self.record().open_turns(None).next().is_none()
    }
}

#[tokio::test]
async fn a_members_post_reaches_the_leader_with_and_without_its_name() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    let home = team.home("Bo").await;
    let post = |text: &str| json!({ "action": "post", "room": "Team", "text": text });
    for (n, text) in ["The audit is done.", "@Ada the audit is done."]
        .into_iter()
        .enumerate()
    {
        let said = team.tool(&home, post(text)).await;
        assert_eq!(said, "Posted in Team; asked Ada to answer.");
        assert_eq!(team.asked_last(), ["Ada"]);
        team.working(&["Ada"], n + 1).await;
        let told = team.questions("Ada")[n].clone();
        assert!(told.contains(&format!("Bo: {text}")), "{told}");
        // What the leader says without a name is for the owner: it wakes nobody, itself least.
        team.says("Ada", "Thanks, noted.").await;
        assert!(team.asked_last().is_empty() && team.is_quiet());
        team.settles().await;
        assert_eq!(team.questions("Ada").len(), n + 1);
    }
    // The leader's own post from its home chat too.
    let ada = team.home("Ada").await;
    team.tool(&ada, post("Status: fine.")).await;
    assert!(team.asked_last().is_empty());
    // A group without a leader stays as it was.
    team.update(json!({ "replyMode": "mentions" })).await;
    team.tool(&home, post("Another one.")).await;
    assert!(team.asked_last().is_empty());
}

#[tokio::test]
async fn a_leaders_call_comes_back_to_it_once_and_the_chain_ends() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("Check the backup").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "@Bo check it").await;
    team.working(&["Bo"], 1).await;
    assert!(team.questions("Bo")[0].contains("goes to Ada, who leads, by itself"));
    team.says("Bo", "It is whole.").await;
    assert_eq!(team.asked_last(), ["Ada"]);
    team.working(&["Ada"], 2).await;
    team.says("Ada", "The backup is whole.").await;
    assert!(team.asked_last().is_empty() && team.is_quiet());
    assert_eq!((team.last().root, team.last().hops), (1, 3));

    // A member that began by itself still answers the leader's call to it, and the same call ends there.
    let home = team.home("Bo").await;
    let args = json!({ "action": "post", "room": "Team", "text": "The disk is full." });
    team.tool(&home, args).await;
    team.working(&["Ada"], 3).await;
    team.says("Ada", "@Bo clear the cache").await;
    team.working(&["Bo"], 2).await;
    team.says("Bo", "Cleared.").await;
    assert_eq!(team.asked_last(), ["Ada"]);
    team.working(&["Ada"], 4).await;
    team.says("Ada", "@Bo and again").await;
    assert!(team.asked_last().is_empty() && team.is_quiet());
}

#[tokio::test]
async fn a_turns_last_post_goes_to_the_leader_once_it_ends() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    let post = |text: &str| json!({ "action": "post", "room": "Team", "text": text });
    team.post("@Bo audit").await;
    team.working(&["Bo"], 1).await;
    let bo = team.thread("Bo");
    let said = team.tool(&bo, post("Started.")).await;
    assert!(said.contains("Ada leads and gets your last post"), "{said}");
    team.tool(&bo, post("Found two problems.")).await;
    assert!(team.asked_last().is_empty(), "its turn still runs");
    // The owner asks the leader something newer meanwhile: one question at a time all the same.
    team.post("@Ada anything new?").await;
    team.working(&["Ada"], 1).await;
    team.says("Bo", "Posted.").await;
    let asked: Vec<usize> = team.turns().iter().map(Vec::len).collect();
    assert_eq!(asked, [1, 0, 1, 1], "only the last one");
    team.settles().await;
    assert_eq!(team.questions("Ada").len(), 1);
    team.says("Ada", "Not yet.").await;
    team.working(&["Ada"], 2).await;
    assert!(team.questions("Ada")[1].contains("Bo: Found two problems."));
    team.says("Ada", "NO_REPLY").await;
    assert!(team.is_quiet());
    // One that hands on goes to whom it names, and the leader hears that one's answer.
    team.post("@Bo again").await;
    team.working(&["Bo"], 2).await;
    team.says("Bo", "@Cy yours").await;
    assert_eq!(team.asked_last(), ["Cy"]);
    team.working(&["Cy"], 1).await;
    team.says("Cy", "Done.").await;
    assert_eq!(team.asked_last(), ["Ada"]);
    // A stopped turn reports nothing.
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    team.settles().await;
    team.post("@Bo once more").await;
    team.working(&["Bo"], 3).await;
    team.tool(&bo, post("Half done.")).await;
    team.ends("Bo", json!({ "stopReason": "aborted" })).await;
    assert!(team.asked_last().is_empty() && team.is_quiet());
}

#[tokio::test]
async fn what_a_member_posts_after_its_turn_reaches_the_leader_within_the_chains_end() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("Start the audit").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "@Bo audit").await;
    team.working(&["Bo"], 1).await;
    team.says("Bo", "A worker is at it.").await;
    team.working(&["Ada"], 2).await;
    team.says("Ada", "It runs.").await;
    // Its worker reported to its chat for the group: it posts there with no question open.
    let bo = team.thread("Bo");
    let mut heard = 0;
    for n in 0..10 {
        let text = format!("Result {n}");
        let args = json!({ "action": "post", "room": "Team", "text": text });
        team.tool(&bo, args).await;
        if team.asked_last().is_empty() {
            break;
        }
        heard += 1;
        team.working(&["Ada"], 2 + heard).await;
        assert!(team.questions("Ada")[1 + heard].contains(&text));
        team.says("Ada", "Noted.").await;
    }
    // Four asks a member, two of which the owner's question took.
    assert_eq!(heard, 4 * 2 - 2);
    assert!(team.is_quiet());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_stopped_while_anothers_last_words_are_read_is_asked_again() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.update(json!({ "replyMode": "mentions" })).await;
    team.post("@all go").await;
    team.working(&["Ada", "Bo"], 1).await;
    team.until("taken", |team| team.turns_delivered()).await;
    let bo = &team.ids["Bo"];
    let mail = team.mail(team.last().seq, bo);
    assert!(team.control.mem().room_runs.knows(&mail));
    assert!(team.kept(&mail));
    // One look at the room sees both at work, and waits for Ada's words while the owner stops Bo.
    let (there, go) = hold("(at length)");
    let words = json!({ "stopReason": "stop", "reply": "Mine", "whole": "Mine (at length)." });
    let stops = async {
        left(there).await;
        let stop = team.command(json!({ "action": "roomStop", "id": team.room, "bot": bo }));
        let goes = async {
            team.until("stopped", |team| team.turns()[0][1] == "Bo:stopped")
                .await;
            go.send(()).unwrap();
        };
        tokio::join!(stop, goes);
    };
    tokio::join!(team.ends("Ada", words), stops);
    assert_eq!(team.turns()[0], ["Ada:replied", "Bo:stopped"]);
    assert_eq!(team.last().text, "Mine (at length).");
    assert!(!team.control.mem().room_runs.knows(&mail));
    assert!(!team.kept(&mail));
    team.show_outcome("Bo", json!({ "stopReason": "aborted" }))
        .await;
    team.post("@Bo again").await;
    team.working(&["Bo"], 2).await;
    team.says("Bo", "Here.").await;
    assert_eq!(team.last().text, "Here.");
}

#[tokio::test]
async fn a_question_the_room_keeps_no_more_holds_no_later_one_back() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("@Bo one").await;
    team.working(&["Bo"], 1).await;
    team.until("taken", |team| team.turns_delivered()).await;
    let mail = team.mail(1, &team.ids["Bo"]);
    let known = |team: &Team| team.control.mem().room_runs.knows(&mail);
    assert!(known(&team));
    team.control.rooms().change(&team.room, |room| {
        for _ in 0..crate::agentctl::journal::rooms::MESSAGES_KEPT {
            room.post(RoomMessage::default());
        }
    });
    team.says("Bo", "One.").await;
    team.post("@Bo two").await;
    team.working(&["Bo"], 2).await;
    team.settles().await;
    assert!(!known(&team) && !team.kept(&mail), "nothing of it is left");
    team.says("Bo", "Two.").await;
    assert_eq!(team.last().text, "Two.");
}

#[tokio::test]
async fn only_the_room_schedule_returns_as_a_new_turn_in_the_room() {
    let root = Scratch::new();
    accounts(&root);
    let chats = Chats::default();
    let main = fake(&chats);
    let (control, asked) = rig_files(
        world(&chats),
        Caps::default(),
        &kept_files(&root),
        bots_main(Mails::default(), move |method, args| {
            if method == "schedules.create" {
                let mut draft = args["draft"].clone();
                draft["id"] = json!("schedule-1");
                return Some(json!({"id":"schedule-1","state":{"schedules":[draft]}}));
            }
            main(method, args)
        }),
    );
    let team = Team::over(control, asked, chats, &["Ada", "Bo"]).await;
    let home = team.home("Ada").await;
    team.post("@Ada check later").await;
    team.working(&["Ada"], 1).await;
    team.until("question delivered", Team::turns_delivered)
        .await;
    let thread = team.thread("Ada");
    for (chat, wake) in [(&home, false), (&thread, false), (&thread, true)] {
        let mut args = json!({
            "action":"create", "name":"Daily", "daily_at":"09:00", "prompt":"Check the status."
        });
        if wake {
            args["target"] = json!("self");
        }
        let out = team
            .control
            .run(&tab_id(chat), "momo_schedule", args, None)
            .await;
        assert!(!out.is_error, "{}", out.text);
    }
    let drafts: Vec<_> = team
        .asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, _)| method == "schedules.create")
        .map(|(_, args)| args["draft"].clone())
        .collect();
    assert_eq!(drafts.len(), 3);
    assert_eq!(drafts[2]["wakeSession"], thread);
    assert_eq!(
        drafts[2]["routine"]["groupOrigin"],
        drafts[1]["routine"]["groupOrigin"]
    );
    assert!(drafts[0]["routine"]["groupOrigin"].is_null());
    assert_eq!(drafts[0]["resultsTo"]["session"], home);
    let origin: crate::agentctl::journal::rooms::GroupOrigin =
        serde_json::from_value(drafts[1]["routine"]["groupOrigin"].clone()).unwrap();
    assert_eq!(origin.bot, team.ids["Ada"]);
    assert_eq!(origin.room, team.room);
    assert_eq!(origin.seq, 1);
    team.says("Ada", "Scheduled.").await;
    team.control
        .schedule_result(&origin, "first", "Private run log")
        .await
        .unwrap();
    team.working(&["Ada"], 2).await;
    team.until("scheduled question delivered", Team::turns_delivered)
        .await;
    assert_eq!(
        team.control
            .group_followup_pending(&origin, "schedule-first")
            .await
            .unwrap(),
        Some(true)
    );
    assert!(team.questions("Ada")[1].contains("Private run log"));
    assert!(team.mailed(&tab_id(&home)).is_empty());
    team.says("Ada", "All checks passed.").await;
    assert_eq!(team.last().text, "All checks passed.");
    assert_eq!(
        team.control
            .group_followup_pending(&origin, "schedule-first")
            .await
            .unwrap(),
        None
    );
    assert!(
        team.record()
            .messages
            .iter()
            .all(|post| !post.text.contains("Private run log"))
    );
    team.control
        .schedule_result(&origin, "first", "Private run log")
        .await
        .unwrap();
    team.settles().await;
    assert_eq!(team.questions("Ada").len(), 2);
    team.update(json!({"bots":["Bo"]})).await;
    team.control
        .schedule_result(&origin, "next", "After leaving")
        .await
        .unwrap();
    assert!(
        team.mailed(&tab_id(&home))
            .iter()
            .any(|note| note.contains("After leaving"))
    );
    assert!(
        team.record()
            .messages
            .iter()
            .all(|post| !post.text.contains("After leaving"))
    );
}
