//! A bot group's room over a fake main: each member answers in a chat of its own, together, and every chain ends.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::super::super::host::Caps;
use super::super::super::tests::Asked;
use super::super::super::{AgentControl, Files};
use super::{Mails, Scratch, bots_main, kept_files, rig_files, rig_files_at, run, tab};
use crate::agentctl::journal::rooms::{RoomMessage, RoomRecord};

/// The chats main holds, by session: the folder, whether a turn runs and the last outcome.
#[derive(Clone, Default)]
struct Chat {
    folder: String,
    busy: bool,
    asleep: bool,
    last: Value,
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
        let row = json!({
            "title": session, "cwd": chat.folder, "sessionPath": session, "busy": chat.busy,
            "status": if chat.asleep { "asleep" } else if chat.busy { "running" } else { "ready" }, "lastRun": chat.last,
        });
        let id = tab_id(session);
        tabs.push(tab(&id, row));
        windows[id] = json!("w");
    }
    json!({ "enabled": true, "manageEnabled": true, "scheduleDevices": [""], "tabs": tabs, "windowOf": windows })
}

fn tab_id(session: &str) -> String {
    format!("tab{}", session.replace(['/', '.'], "-"))
}

/// A mail on its way to its chat: the fake main says it has it, then waits to be told to go on.
struct Hold {
    arrived: std::sync::mpsc::Sender<()>,
    go_on: std::sync::mpsc::Receiver<()>,
}

/// Holds the next question that says "(slow)" for as long as the test wants it on its way.
static SLOW: Mutex<Option<Hold>> = Mutex::new(None);

/// A fake main that mints a chat per `bots.createHome` and opens any chat it is asked to reach.
fn fake(chats: &Chats) -> impl Fn(&str, &Value) -> Option<Value> + Send + 'static {
    let (chats, made) = (chats.clone(), AtomicU64::new(0));
    move |method, args| match method {
        "bots.stockHomes" => Some(json!([])),
        "bots.createHome" => {
            let folder = args["cwd"].as_str().unwrap().to_owned();
            let n = made.fetch_add(1, Ordering::Relaxed);
            let name = folder.rsplit('/').next().unwrap().to_owned();
            let path = format!("/s/{name}-{n}.jsonl");
            let chat = Chat {
                folder,
                ..Chat::default()
            };
            chats.lock().unwrap().insert(path.clone(), chat);
            Some(json!({ "path": path, "id": format!("{name}-{n}") }))
        }
        "reach" => Some(json!(tab_id(args["sessionPath"].as_str().unwrap()))),
        "mail" if args["content"].as_str().unwrap().contains("(slow)") => {
            if let Some(hold) = SLOW.lock().unwrap().take() {
                hold.arrived.send(()).unwrap();
                hold.go_on.recv().unwrap();
            }
            None
        }
        // A paired host refuses a question that says so, as often as it is asked it.
        "botsCommand" if args["request"]["action"] == "roomAsk" => {
            let text = args["request"]["text"].as_str().unwrap();
            let refused = text.split("\n\n").next().unwrap().contains("(refuse)");
            Some(if refused {
                json!({ "refused": "Rex is busy moving." })
            } else {
                json!({ "asked": true })
            })
        }
        "command" => match args["command"]["type"].as_str() {
            Some("get_last_assistant_text") => {
                let chats = chats.lock().unwrap();
                let held = chats
                    .iter()
                    .find(|(session, _)| json!(tab_id(session)) == args["tabId"]);
                let text = held.map_or(Value::Null, |(_, chat)| chat.last["whole"].clone());
                Some(json!({ "success": true, "data": { "text": text } }))
            }
            Some("abort") => Some(json!({ "success": true })),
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
        let state = control
            .bots_command(json!({ "action": "roomCreate", "name": "Team", "bots": bots }))
            .await
            .unwrap();
        Team {
            room: state["rooms"][0]["id"].as_str().unwrap().to_owned(),
            control,
            asked,
            chats,
            version: AtomicU64::new(1),
            ids,
            turn: AtomicU64::new(0),
        }
    }

    fn show(&self) {
        let version = self.version.fetch_add(1, Ordering::Relaxed);
        let world = world(&self.chats).to_string();
        crate::ports::apply_state(self.control.host.port(), version, &world).unwrap();
    }

    async fn command(&self, request: Value) {
        self.control.bots_command(request).await.unwrap();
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
            .map(|(_, args)| args["content"].as_str().unwrap().to_owned())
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

    /// The turn of `name` ends with `outcome`, and the room looks.
    async fn ends(&self, name: &str, mut outcome: Value) {
        outcome["id"] = json!(self.turn.fetch_add(1, Ordering::Relaxed) + 1);
        self.change(name, |chat| {
            chat.busy = false;
            chat.last = outcome;
        });
        self.show();
        self.control.settle_rooms().await;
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
    for bad in [
        json!({ "replyMode": "bot:nobody" }),
        json!({ "maxHandoffDepth": 6 }),
        json!({ "maxHandoffsPerTurn": 0 }),
    ] {
        let mut request = bad.clone();
        request["action"] = json!("roomUpdate");
        request["id"] = json!(team.room);
        assert!(team.control.bots_command(request).await.is_err(), "{bad}");
    }
}

#[tokio::test]
async fn a_hand_off_runs_until_the_groups_limits_and_never_back_to_its_author() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy", "Di"]).await;
    team.update(json!({ "maxHandoffDepth": 1, "maxHandoffsPerTurn": 2 }))
        .await;
    team.post("@Ada start").await;
    team.working(&["Ada"], 1).await;
    // Itself never, and two of the three it names.
    team.says("Ada", "@Ada @Bo @Cy @Di your turn").await;
    assert_eq!(team.turns()[1], ["Bo:asked", "Cy:asked"]);
    team.working(&["Bo", "Cy"], 1).await;
    assert!(team.questions("Ada")[0].contains("Write @Name"));
    assert!(team.questions("Bo")[0].contains("Leave out @names"));
    // One hand-off deep: their mentions ask nobody.
    team.says("Bo", "@Ada what about you?").await;
    assert!(team.last().turns.is_empty());
    assert_eq!(team.last().hops, 2);
    assert_eq!(team.last().root, 1);
    // None at all.
    team.says("Cy", "ok").await;
    team.update(json!({ "maxHandoffDepth": 0 })).await;
    team.post("@Di go").await;
    team.working(&["Di"], 1).await;
    team.says("Di", "@Ada?").await;
    assert!(team.last().turns.is_empty());
}

#[tokio::test]
async fn a_turns_own_posts_share_its_hand_offs_and_its_last_words_are_not_posted_twice() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy", "Di"]).await;
    team.update(json!({ "maxHandoffsPerTurn": 2 })).await;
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
    // The second post of the same turn has one hand-off left, not two.
    assert_eq!(
        tool("@Cy @Di more").await,
        "Posted in Team; asked Cy to answer."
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
        ["Ada:passed", "Bo:failed", "Cy:stopped", "Di:replied"]
    );
    let room = team.record();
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
async fn two_groups_never_hand_each_other_a_new_budget() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let two = team
        .control
        .bots_command(json!({ "action": "roomCreate", "name": "Two", "bots": ["Ada", "Bo"] }))
        .await
        .unwrap();
    let two = two["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|room| room["name"] == "Two")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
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
    let ((arrived, there), (go, go_on)) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
    *SLOW.lock().unwrap() = Some(Hold { arrived, go_on });
    team.post("@Ada (slow) one").await;
    tokio::task::spawn_blocking(move || there.recv().unwrap())
        .await
        .unwrap();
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
    team.ends("Ada", json!({ "stopReason": "aborted" })).await;
    team.working(&["Ada"], 2).await;
    let next = team.questions("Ada")[1].clone();
    assert!(next.contains("@Ada two"), "{next}");
    team.says("Ada", "Two.").await;
    assert_eq!(team.turns()[..2], [["Ada:stopped"], ["Ada:replied"]]);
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
    team.update(json!({ "maxHandoffsPerTurn": 1 })).await;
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
    let rex = json!({ "id": "bot-rex", "name": "Rex", "folder": "/h/rex", "home": "/h/rex.jsonl", "sessions": ["/h/rex.jsonl"] });
    team.control.bots_remote(&json!({
        "device": "dev-a", "name": "Mini", "online": true,
        "change": { "version": "e1.1", "state": { "bots": [rex], "items": [] } },
    }));
    team.update(json!({ "bots": ["Ada", "Rex"], "replyMode": "mentions" }))
        .await;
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
