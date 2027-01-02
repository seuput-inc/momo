//! Groups of paired computers' bots: the computers of a test are real cores, and what one asks another arrives there.

use std::collections::HashMap;

use super::files::upload;
use super::*;
use crate::agentctl::service::fail::Fail;
use momo_remote::web::uploads::LOCAL_DEVICE;

/// The cores that are paired, by their device id.
pub(super) type Link = Arc<Mutex<HashMap<&'static str, AgentControl>>>;

/// The computer `me` with bots `bots` of its own, paired with every other one of `link`. No group is made.
pub(super) async fn computer(root: &Scratch, link: &Link, me: &'static str, bots: &[&str]) -> Team {
    accounts(root);
    configured_computer(root, link, me, bots).await
}

/// Start with the fixture accounts already on disk. A restart must preserve
/// the receiving profile's account bindings and the imported conversations.
pub(super) async fn configured_computer(
    root: &Scratch,
    link: &Link,
    me: &'static str,
    bots: &[&str],
) -> Team {
    let chats = Chats::default();
    let peers = link.clone();
    let away = move |method: &str, args: &Value| -> Option<Away> {
        let peer = peers
            .lock()
            .unwrap()
            .get(args["device"].as_str()?)
            .cloned()?;
        match method {
            "botHome" => {
                let name = args["name"].as_str()?.to_owned();
                let from_bot = args["fromBot"] == true;
                Some(Box::pin(async move {
                    peer.bot_home(&name, me, Some(me), from_bot)
                        .map_err(|e| e.message())
                }))
            }
            "botsCommand" => {
                let request = args["request"].clone();
                Some(Box::pin(async move {
                    let answer = peer.bots_from(request, me, me, None).await;
                    Ok(answer.unwrap_or_else(|error| json!({ "refused": error.message() })))
                }))
            }
            "botsRoomPostTo" => {
                let mut post = args["post"].clone();
                post["device"] = json!(me);
                Some(Box::pin(async move {
                    peer.bots_room_post(&post).await.unwrap();
                    Ok(json!({ "sent": true }))
                }))
            }
            _ => None,
        }
    };
    let (control, asked) = rig_away(
        world(&chats),
        Caps::default(),
        &kept_files(root),
        system_clock(),
        bots_main(Mails::default(), fake(&chats)),
        away,
    );
    link.lock().unwrap().insert(me, control.clone());
    let team = Team::over(control, asked, chats, &[]).await;
    let mut ids = team.ids.clone();
    for name in bots {
        let made = json!({ "action": "create", "name": name });
        let (text, is_error) = run(&team.control, "momo_bot", made).await;
        assert!(!is_error, "{text}");
        ids.insert((*name).into(), team.control.bot_named(name).unwrap().id);
    }
    Team { ids, ..team }
}

impl Team {
    /// Hears of the bots of `host` as they are now.
    pub(super) fn hears(&self, device: &str, host: &Team, online: bool) {
        self.control.bots_remote(&json!({
            "device": device, "name": device, "online": online, "change": host.control.bots_share(),
        }));
        for (name, id) in &host.ids {
            assert!(self.control.across().copies.bot(id).is_some(), "{name}");
        }
    }

    /// The chat the group's record names for the bot `id`.
    fn chat_of(&self, id: &str) -> Option<String> {
        self.record().threads.get(id).cloned()
    }

    /// The members the newest post asked, by name.
    pub(super) fn asked_last(&self) -> Vec<String> {
        let turns = self.last().turns.into_iter();
        turns.map(|turn| turn.name).collect()
    }

    /// `chat` runs a turn, posts `text` in the group and ends.
    pub(super) async fn answers(&self, chat: &str, text: &str) {
        self.change_chat(chat, |chat| chat.busy = true);
        let post = json!({ "action": "post", "room": "Team", "text": text });
        self.tool(chat, post).await;
        self.turn_ends(chat);
    }

    fn turn_ends(&self, chat: &str) {
        let id = self.turn.fetch_add(1, Ordering::Relaxed) + 1;
        self.change_chat(chat, |chat| {
            chat.busy = false;
            chat.last = json!({ "id": id, "stopReason": "stop" });
        });
    }

    pub(super) async fn refused(&self, request: Value) -> (Option<String>, String) {
        match self.control.bots_command(request).await.unwrap_err() {
            Fail::Other { message, code } => (code, message),
            other => (None, other.message()),
        }
    }
}

/// Two hosts, Mini with Rex and Sol and Desk with Uma, and the computer Mac without a bot of its own.
pub(super) struct Three {
    pub(super) mac: Team,
    pub(super) mini: Team,
    pub(super) desk: Team,
    /// The folders of Mini, Desk and Mac.
    roots: [Scratch; 3],
}

impl Three {
    pub(super) async fn new() -> Three {
        let roots = [Scratch::new(), Scratch::new(), Scratch::new()];
        let link = Link::default();
        let mini = computer(&roots[0], &link, "Mini", &["Rex", "Sol"]).await;
        let desk = computer(&roots[1], &link, "Desk", &["Uma"]).await;
        let mac = computer(&roots[2], &link, "Mac", &[]).await;
        let three = Three {
            mac,
            mini,
            desk,
            roots,
        };
        three.hear();
        three
    }

    pub(super) fn hear(&self) {
        self.mac.hears("Mini", &self.mini, true);
        self.mac.hears("Desk", &self.desk, true);
    }

    fn host(&self, name: &str) -> (&Team, String) {
        let host = if name == "Uma" {
            &self.desk
        } else {
            &self.mini
        };
        (host, host.ids[name].clone())
    }

    /// Waits for the question on the group's newest post to reach `name`: the chat it went to, and what it says.
    pub(super) async fn asked(&self, name: &str) -> (String, String) {
        let (host, id) = self.host(name);
        let mail = self.mac.mail(self.mac.last().seq, &id);
        let got = |host: &Team| {
            let asked = host.asked.lock().unwrap();
            let mut mails = asked.iter().filter(|(method, _)| method == "mail");
            let found = mails.find(|(_, args)| args["details"]["id"] == json!(mail));
            found.map(|(_, args)| (args["tabId"].clone(), words(args).to_owned()))
        };
        self.mac.until("asked", |_| got(host).is_some()).await;
        self.mac
            .until("its chat", |mac| mac.chat_of(&id).is_some())
            .await;
        let (tab, text) = got(host).unwrap();
        let chat = self.mac.chat_of(&id).unwrap();
        assert_eq!(tab, json!(tab_id(&chat)), "{name} is asked in its chat");
        (chat, text)
    }

    /// `name` answers the question on the newest post with `text`, and its turn there ends.
    pub(super) async fn answer(&self, name: &str, text: &str) {
        let (chat, _) = self.asked(name).await;
        self.host(name).0.answers(&chat, text).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_group_of_paired_computers_bots_alone_works_as_any_other() {
    let mut three = Three::new().await;
    let homes = [
        three.mini.home("Rex").await,
        three.mini.home("Sol").await,
        three.desk.home("Uma").await,
    ];
    three.hear();
    assert!(three.mac.control.bots().all().is_empty());
    three.mac.group(&["Rex", "Uma", "Sol"]).await;
    let (mac, mini, desk) = (&three.mac, &three.mini, &three.desk);
    let (rex, sol, uma) = (&mini.ids["Rex"], &mini.ids["Sol"], &desk.ids["Uma"]);
    assert_eq!(mac.record().members, [rex, uma, sol].map(String::as_str));
    // The first bot picked leads, on whichever computer it is.
    assert_eq!(mac.record().reply_mode, format!("bot:{rex}"));
    mac.post("Plans?").await;
    assert_eq!(mac.asked_last(), ["Rex"]);
    let (rex_chat, text) = three.asked("Rex").await;
    assert!(
        text.contains("Owner: Plans?") && text.contains("You lead"),
        "{text}"
    );
    assert!(!homes.contains(&rex_chat));
    // The hand-off goes from one paired computer to the other.
    three.answer("Rex", "@Uma take it").await;
    assert_eq!(mac.asked_last(), ["Uma"]);
    assert_eq!((mac.last().root, mac.last().hops), (1, 1));
    mac.until("replied", |mac| mac.turn_of(1).state == "replied")
        .await;
    three.answer("Uma", "Done, @Rex").await;
    assert_eq!(mac.asked_last(), ["Rex"]);
    mac.until("replied", |mac| mac.turn_of(2).state == "replied")
        .await;
    // The same chat goes on, and is told only what it has not read.
    let (again, text) = three.asked("Rex").await;
    assert_eq!(again, rex_chat);
    assert!(!text.contains("Plans?"), "{text}");
    // One caller calls another once: the chain ends.
    three.answer("Rex", "@Uma and once more").await;
    assert!(mac.asked_last().is_empty());
    mac.until("over", |mac| mac.record().open_turns(None).next().is_none())
        .await;
    // A mention asks that member alone, everyone's address all of them.
    mac.post("@Sol only you").await;
    assert_eq!(mac.asked_last(), ["Sol"]);
    let (_, text) = three.asked("Sol").await;
    assert!(text.contains("Rex: @Uma and once more"), "{text}");
    three.answer("Sol", "Me.").await;
    // Its answer calls nobody: the leader hears it once Sol's turn there is over, and ends the chain.
    mac.until("reported", |mac| !mac.last().turns.is_empty())
        .await;
    assert_eq!(mac.asked_last(), ["Rex"]);
    three.answer("Rex", "Thanks, Sol.").await;
    assert!(mac.asked_last().is_empty());
    mac.until("over", |mac| mac.record().open_turns(None).next().is_none())
        .await;
    mac.post("@전체 go").await;
    assert_eq!(mac.asked_last(), ["Rex", "Uma", "Sol"]);
    let mut chats = Vec::new();
    for name in ["Rex", "Uma", "Sol"] {
        let (chat, _) = three.asked(name).await;
        three
            .host(name)
            .0
            .change_chat(&chat, |chat| chat.busy = true);
        chats.push(chat);
    }
    mac.until("taken", |mac| mac.turns_delivered()).await;
    // Stop reaches the turns on both computers, and nothing else there.
    mac.command(json!({ "action": "roomStop", "id": mac.room }))
        .await;
    assert!(mac.last().turns.iter().all(|turn| turn.state == "stopped"));
    let mut stopped = mini.aborted();
    stopped.sort();
    let mut both = [tab_id(&chats[0]), tab_id(&chats[2])];
    both.sort();
    assert_eq!(stopped, both);
    assert_eq!(desk.aborted(), [tab_id(&chats[1])]);
    // No home chat heard of the group, and each bot still has its own.
    for (name, home) in ["Rex", "Sol", "Uma"].iter().zip(&homes) {
        let (host, _) = three.host(name);
        assert_eq!(
            host.control.bot_named(name).unwrap().home.as_ref(),
            Some(home)
        );
        assert!(host.mailed(&tab_id(home)).is_empty(), "{name}");
        assert!(!host.mailed_home(name).iter().any(|to| to.contains("abort")));
    }
    // A page reads each member's chat for the group.
    three.hear();
    let view = mac.control.rooms_view();
    assert_eq!(view[0]["threads"][rex], json!(rex_chat));
    // Members change, the leader falls to the next, and the chats stay with their bots.
    mac.update(json!({ "bots": [uma, sol] })).await;
    assert_eq!(mac.record().reply_mode, format!("bot:{uma}"));
    assert_eq!(mac.chat_of(rex), None);
    mac.command(json!({ "action": "roomDelete", "id": mac.room }))
        .await;
    assert!(mac.control.rooms().all().is_empty());
    let kept = mini.control.bot_named("Rex").unwrap();
    assert!(kept.has_session(&rex_chat));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_bot_without_a_home_chat_gets_none_by_a_group() {
    let mut three = Three::new().await;
    three.mac.group(&["Rex"]).await;
    three.mac.post("Hello").await;
    three.answer("Rex", "Hi.").await;
    assert_eq!(three.mac.last().text, "Hi.");
    let rex = three.mini.control.bot_named("Rex").unwrap();
    assert_eq!(rex.home, None);
    // It never becomes the home chat by itself, and its computer tells it from the bot's own.
    let chat = three.mac.chat_of(&rex.id).unwrap();
    assert_ne!(three.mini.home("Rex").await, chat);
    let told = three.mini.control.bots_share();
    let row = &told["state"]["bots"][0];
    assert_eq!(row["roomChats"], json!([chat]));
    assert!(three.mini.control.bots_state()["bots"][1]["roomChats"].is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_posts_files_reach_every_paired_computer_of_a_group() {
    let mut three = Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let plan = upload(&three.roots[2].0, LOCAL_DEVICE, "plan.png", b"png").await;
    three
        .mac
        .post_files("@all look", json!(LOCAL_DEVICE), &[&plan])
        .await
        .unwrap();
    for (name, root) in [("Rex", &three.roots[0]), ("Uma", &three.roots[1])] {
        let (_, text) = three.asked(name).await;
        let from = text.find("[Attached file: \"").expect(&text) + "[Attached file: \"".len();
        let path = &text[from..from + text[from..].find('"').unwrap()];
        // Each is told of a file of its own computer, with its picture.
        let file = std::path::Path::new(path);
        let there = root.0.canonicalize().unwrap();
        assert!(file.canonicalize().unwrap().starts_with(there), "{path}");
        assert_eq!(std::fs::read(file).unwrap(), b"png");
        assert!(text.contains("1 pictures."), "{text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_group_change_that_is_refused_says_which_rule_it_broke() {
    let mut three = Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let mac = &three.mac;
    let make =
        |name: &str, bots: Value| json!({ "action": "roomCreate", "name": name, "bots": bots });
    let room = json!(mac.room);
    for (request, code, says) in [
        (
            make("Two", json!(["Rex"])),
            "room_bot_grouped",
            "Rex is already in the group \"Team\"",
        ),
        (
            make("team", json!(["Sol"])),
            "room_name_taken",
            "already a group named \"team\"",
        ),
        (make("Two", json!([])), "room_needs_bot", "at least one bot"),
        (
            make("Two", json!(["Sol", "Zed"])),
            "room_bot_unknown",
            "No bot \"Zed\"",
        ),
        (
            json!({ "action": "roomUpdate", "id": room, "bots": [] }),
            "room_needs_bot",
            "at least one bot",
        ),
        (
            json!({ "action": "roomUpdate", "id": "gone", "name": "x" }),
            "room_gone",
            "gone",
        ),
        (
            json!({ "action": "roomPost", "id": "gone", "text": "x" }),
            "room_gone",
            "gone",
        ),
    ] {
        let (told, message) = mac.refused(request).await;
        assert_eq!(told.as_deref(), Some(code), "{message}");
        assert!(message.contains(says), "{message}");
    }
    assert_eq!(mac.control.rooms().all().len(), 1);
    // The free one makes a group of its own, and then no other can take it.
    mac.command(make("Two", json!(["Sol"]))).await;
    let join = json!({ "action": "roomUpdate", "id": room, "bots": ["Rex", "Uma", "Sol"] });
    let (code, _) = mac.refused(join).await;
    assert_eq!(code.as_deref(), Some("room_bot_grouped"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_only_group_lives_on_while_a_computer_is_offline() {
    let mut three = Three::new().await;
    // Made and changed while one of its computers is away.
    three.mac.hears("Mini", &three.mini, false);
    three.mac.group(&["Rex", "Uma"]).await;
    three.mac.update(json!({ "name": "Team" })).await;
    let mac = &three.mac;
    mac.post("@all status").await;
    // Who is there answers; who is not says so, and nothing waits for it.
    three.answer("Uma", "Fine.").await;
    let (rex, uma) = (&three.mini.ids["Rex"], &three.desk.ids["Uma"]);
    let state = |of: &str| {
        let turns = mac.record().messages[0].turns.clone();
        turns.into_iter().find(|turn| turn.bot == *of).unwrap()
    };
    // Uma's reply also asks Rex, the leader. If Mini reconnects before that
    // report fails, Rex takes it ahead of the owner's next question.
    mac.until("both turns and the offline report", Team::is_quiet)
        .await;
    assert_eq!(state(uma).state, "replied");
    assert_eq!(state(rex).state, "failed");
    assert_eq!(mac.asked_last(), ["Rex"]);
    assert_eq!(mac.last().turns[0].state, "failed");
    let why = state(rex).error.unwrap();
    assert!(why.contains("Mini is offline"), "{why}");
    assert_eq!(
        three.mini.control.bot_named("Rex").unwrap().sessions.len(),
        0
    );
    // Back, it is asked again and told what it missed.
    three.hear();
    mac.post("@Rex and you?").await;
    let (_, text) = three.asked("Rex").await;
    assert!(
        text.contains("@all status") && text.contains("Uma: Fine."),
        "{text}"
    );
    three.answer("Rex", "Here.").await;
    assert_eq!(mac.last().text, "Here.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_whose_computer_is_unpaired_holds_nothing_of_its_group_back() {
    let mut three = Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let mac = &three.mac;
    mac.post("Plans?").await;
    three.asked("Rex").await;
    mac.until("taken", |mac| mac.turns_delivered()).await;
    mac.control
        .bots_remote(&json!({ "device": "Mini", "forget": true }));
    // Its question ends, with why.
    mac.until("over", |mac| !mac.last().turns[0].open()).await;
    let turn = mac.last().turns[0].clone();
    assert_eq!(turn.state, "failed");
    let why = turn.error.unwrap();
    assert!(why.contains("Rex is on no computer"), "{why}");
    // It led: the first member that is left answers what the owner asks nobody by name.
    mac.post("And now?").await;
    assert_eq!(mac.asked_last(), ["Uma"]);
    let (_, text) = three.asked("Uma").await;
    assert!(text.contains("Uma (you, leads)"), "{text}");
    three.answer("Uma", "Mine.").await;
    // The page still sends the member it knows of: the change goes through and it leaves.
    let (rex, uma) = (&three.mini.ids["Rex"], &three.desk.ids["Uma"]);
    let edit = json!({ "name": "Rest", "bots": [rex, uma], "replyMode": format!("bot:{uma}") });
    mac.update(edit).await;
    assert_eq!(mac.record().name, "Rest");
    assert_eq!(mac.record().members, [uma.as_str()]);
    // With nobody left it can still be renamed and deleted.
    mac.control
        .bots_remote(&json!({ "device": "Desk", "forget": true }));
    mac.update(json!({ "name": "Empty" })).await;
    mac.post("Anyone?").await;
    assert!(mac.asked_last().is_empty());
    mac.command(json!({ "action": "roomDelete", "id": mac.room }))
        .await;
    assert!(mac.control.rooms().all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_members_chat_is_made_again_once_it_is_gone_there() {
    let mut three = Three::new().await;
    three.mac.group(&["Rex"]).await;
    let mac = &three.mac;
    mac.post("The code is 42").await;
    let (first, _) = three.asked("Rex").await;
    three.answer("Rex", "Noted.").await;
    mac.until("over", |mac| !mac.turn_of(1).open()).await;
    // Deleted there: the next one starts with the whole room, its own words too.
    let mini = &three.mini;
    mini.chats.lock().unwrap().remove(&first);
    mini.control.bots().forget_sessions(|path, _| path == first);
    mini.show();
    mac.post("And now?").await;
    mac.until("another chat", |mac| {
        mac.chat_of(&mini.ids["Rex"])
            .is_some_and(|chat| chat != first)
    })
    .await;
    let (second, text) = three.asked("Rex").await;
    assert!(
        text.contains("The code is 42") && text.contains("Rex: Noted."),
        "{text}"
    );
    three.answer("Rex", "Still 42.").await;
    mac.until("over", |mac| !mac.turn_of(3).open()).await;
    // The owner there makes that chat the bot's home: the group leaves it alone and goes on in another.
    let rex = &mini.ids["Rex"];
    mini.control.set_home_chat(rex, &second).await.unwrap();
    three.hear();
    assert_eq!(mac.control.rooms_view()[0]["threads"], json!({}));
    let before = mini.mailed(&tab_id(&second)).len();
    mac.post("Once more?").await;
    mac.until("a third chat", |mac| {
        mac.chat_of(rex).is_some_and(|chat| chat != second)
    })
    .await;
    three.answer("Rex", "42.").await;
    assert_eq!(mini.mailed(&tab_id(&second)).len(), before);
    assert_eq!(
        mini.control.bot_named("Rex").unwrap().home.as_ref(),
        Some(&second)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_members_chat_is_followed_when_its_provider_names_it() {
    let mut three = Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (mac, mini) = (&three.mac, &three.mini);
    mac.post("One?").await;
    let (old, _) = three.asked("Rex").await;
    mini.change_chat(&old, |chat| chat.busy = true);
    // The provider tells the chat's id while its first turn runs.
    let new = format!("{old}-named");
    let rex = &mini.ids["Rex"];
    mini.control
        .bots()
        .change(rex, |bot| bot.continue_session(&old, &new));
    let chat = mini.chats.lock().unwrap().remove(&old).unwrap();
    mini.chats.lock().unwrap().insert(new.clone(), chat);
    mini.show();
    // Its post is the answer to the question, and hands on.
    let post = json!({ "action": "post", "room": "Team", "text": "@Uma yours" });
    mini.tool(&new, post).await;
    assert_eq!(mac.asked_last(), ["Uma"]);
    assert_eq!(mac.last().root, 1);
    mini.turn_ends(&new);
    mac.until("replied", |mac| mac.turn_of(1).state == "replied")
        .await;
    three.hear();
    assert_eq!(mac.control.rooms_view()[0]["threads"][rex], json!(new));
    // The next question goes into the same chat.
    mac.post("@Rex two?").await;
    mini.until("asked", |mini| mini.mailed(&tab_id(&new)).len() == 1)
        .await;
    mac.until("its name", |mac| mac.chat_of(rex) == Some(new.clone()))
        .await;
    assert_eq!(mini.control.bot_named("Rex").unwrap().sessions, [new]);
}

#[tokio::test]
async fn a_host_that_must_begin_anew_is_told_the_room_from_its_start_once() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.rex(&["Rex"]).await;
    for seq in 1..=3 {
        team.host_says(seq, json!({ "over": true, "state": "passed" }));
    }
    let asks = |team: &Team| -> Vec<(Value, Value, bool)> {
        let asks = team.asked_there("roomAsk").into_iter();
        asks.map(|ask| {
            let text = ask["text"].as_str().unwrap();
            let told = text.contains("The code is 42");
            (ask["chat"].clone(), ask["whole"].clone(), told)
        })
        .collect()
    };
    // A host from before the groups' own chats names none: it is asked like before.
    team.post("@Rex The code is 42").await;
    team.until("over", |team| !team.turn_of(1).open()).await;
    assert_eq!(asks(&team), [(Value::Null, json!(true), true)]);
    assert_eq!(team.chat_of("bot-rex"), None);
    // Newer now, it has no chat for the group and asks for the start.
    let gone = json!({ "refused": "Rex's chat for the group is gone.", "fromStart": true });
    let taken = json!({ "asked": true, "chat": "/h/rex-room.jsonl" });
    team.host_answers(2, &[gone.clone(), taken]);
    team.post("@Rex now?").await;
    team.until("over", |team| !team.turn_of(2).open()).await;
    assert_eq!(
        asks(&team)[1..],
        [
            (Value::Null, json!(false), false),
            (Value::Null, json!(true), true),
        ]
    );
    assert_eq!(team.turn_of(2).state, "passed");
    assert_eq!(team.chat_of("bot-rex").unwrap(), "/h/rex-room.jsonl");
    // One that asks for it twice is not asked for ever.
    team.host_answers(3, &[gone.clone(), gone]);
    team.post("@Rex again?").await;
    team.until("over", |team| !team.turn_of(3).open()).await;
    assert_eq!(asks(&team).len(), 5);
    assert_eq!(team.turn_of(3).state, "failed");
    let why = team.turn_of(3).error;
    assert_eq!(why.as_deref(), Some("Rex's chat for the group is gone."));
}

#[tokio::test]
async fn a_paired_members_own_chat_held_here_speaks_for_its_group_alone() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.rex(&["Ada", "Bo", "Rex"]).await;
    let rex = json!({
        "id": "bot-rex", "name": "Rex", "folder": "/h/rex", "home": "/h/rex.jsonl",
        "sessions": ["/h/rex.jsonl", "/h/room.jsonl", "/h/other.jsonl"],
        "roomChats": ["/h/room.jsonl", "/h/other.jsonl"],
    });
    team.control.bots_remote(&json!({
        "device": "dev-a", "name": "Mini", "online": true,
        "change": { "version": "e1.2", "state": { "bots": [rex], "items": [] } },
    }));
    team.host_says(1, json!({ "over": false }));
    let taken = json!({ "asked": true, "chat": "/h/room.jsonl" });
    team.host_answers(1, &[taken]);
    team.post("@Rex look").await;
    team.until("its chat", |team| team.chat_of("bot-rex").is_some())
        .await;
    // This computer holds both of Rex's room chats as tabs of Mini.
    let world = json!({
        "enabled": true, "manageEnabled": true, "scheduleDevices": [""],
        "tabs": [
            tab("room", json!({ "cwd": "/h/rex", "device": "dev-a", "sessionPath": "/h/room.jsonl", "busy": true })),
            tab("other", json!({ "cwd": "/h/rex", "device": "dev-a", "sessionPath": "/h/other.jsonl" })),
        ],
        "windowOf": { "room": "w", "other": "w" },
    });
    crate::ports::apply_state(team.control.host.port(), 50, &world.to_string()).unwrap();
    let post = |tab: &'static str| {
        let args = json!({ "action": "post", "room": "Team", "text": "@Bo go on" });
        let control = team.control.clone();
        async move { control.run(tab, "momo_room", args, None).await.text }
    };
    // Its chat for another group asks nobody here: two rooms would call each other for ever.
    let said = post("other").await;
    assert!(said.contains("asks nobody"), "{said}");
    assert!(team.last().turns.is_empty());
    let said = post("room").await;
    assert!(said.contains("asked Bo"), "{said}");
    // Its host says when the turn is over.
    assert!(team.turn_of(1).open() && team.turn_of(1).posted);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_members_chat_that_became_the_home_is_never_stopped() {
    let mut three = Three::new().await;
    three.mac.group(&["Rex"]).await;
    let (mac, mini) = (&three.mac, &three.mini);
    let rex = &mini.ids["Rex"];
    let stop = || mac.command(json!({ "action": "roomStop", "id": mac.room }));
    let told = |chat: &str| mini.control.bot_named("Rex").unwrap().is_room_chat(chat);
    // Its turn runs, the owner there makes its chat the home, and the group stops.
    mac.post("One?").await;
    let (first, _) = three.asked("Rex").await;
    mac.until("taken", |mac| mac.turns_delivered()).await;
    mini.change_chat(&first, |chat| chat.busy = true);
    assert!(told(&first));
    mini.control.set_home_chat(rex, &first).await.unwrap();
    stop().await;
    mini.settles().await;
    // A status query can observe the move to Home before the stop reaches the group.
    let turn = &mac.last().turns[0];
    assert!(!turn.open());
    assert!(
        turn.state == "stopped"
            || (turn.state == "failed" && turn.error.as_deref() == Some("Its chat was closed.")),
        "unexpected group outcome: {} {:?}",
        turn.state,
        turn.error
    );
    assert!(mini.aborted().is_empty(), "the home chat goes on");
    // Stopped before its turn shows: the stop waits for it, and by then the chat is the home.
    mac.post("Two?").await;
    mac.until("another chat", |mac| {
        mac.chat_of(rex).is_some_and(|chat| chat != first)
    })
    .await;
    let (second, _) = three.asked("Rex").await;
    mac.until("taken", |mac| mac.turns_delivered()).await;
    stop().await;
    mini.control.set_home_chat(rex, &second).await.unwrap();
    mini.change_chat(&second, |chat| chat.busy = true);
    mini.settles().await;
    assert!(mini.aborted().is_empty(), "nor this one");
    // Stopped while it is on its way, and the chat is the home when it arrives.
    let (there, go) = hold("(far homeward)");
    mac.post("(far homeward) three?").await;
    left(there).await;
    let share = mini.control.bots_share();
    let third = share["state"]["bots"][0]["roomChats"][0].as_str().unwrap();
    stop().await;
    mini.control.set_home_chat(rex, third).await.unwrap();
    go.send(()).unwrap();
    mini.until("arrived", |mini| !mini.mailed(&tab_id(third)).is_empty())
        .await;
    mini.change_chat(third, |chat| chat.busy = true);
    mini.settles().await;
    assert!(mini.aborted().is_empty(), "nor the last one");
    // A chat that is still the group's stops as ever.
    mac.post("Four?").await;
    mac.until("a fourth chat", |mac| {
        mac.chat_of(rex).is_some_and(|chat| told(&chat))
    })
    .await;
    let (fourth, _) = three.asked("Rex").await;
    mac.until("taken", |mac| mac.turns_delivered()).await;
    mini.change_chat(&fourth, |chat| chat.busy = true);
    stop().await;
    mini.until("stopped", |mini| mini.aborted() == [tab_id(&fourth)])
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_groups_waiting_question_never_reaches_a_chat_that_became_the_home() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let ada = &team.ids["Ada"];
    let ask = |mail: &str, chat: Value| {
        let request = json!({
            "action": "roomAsk", "id": ada, "room": "room-far", "roomName": "Far", "mailId": mail,
            "text": format!("Q {mail}"), "chat": chat, "whole": chat.is_null(),
        });
        team.far(request)
    };
    let told = ask("far-1", Value::Null).await;
    let chat = told["chat"].as_str().unwrap().to_owned();
    team.until("asked", |team| team.mailed(&tab_id(&chat)).len() == 1)
        .await;
    team.change_chat(&chat, |chat| {
        chat.last = json!({ "id": 1, "stopReason": "stop" })
    });
    assert_eq!(team.far_state("far-1").await["state"], "passed");
    // The next one waits for its sleeping chat, which the owner makes the home meanwhile.
    team.change_chat(&chat, |chat| chat.asleep = true);
    assert_eq!(ask("far-2", json!(chat)).await["asked"], true);
    assert!(team.kept("far-2"));
    assert_eq!(team.far_state("far-2").await["over"], false);
    team.control.set_home_chat(ada, &chat).await.unwrap();
    team.change_chat(&chat, |chat| chat.asleep = false);
    team.settles().await;
    assert_eq!(team.mailed(&tab_id(&chat)).len(), 1, "not the home chat");
    assert!(!team.kept("far-2"), "it is withdrawn");
    // Its device hears why, and its next question asks for the room's start.
    let state = team.far_state("far-2").await;
    assert_eq!(
        (&state["over"], &state["state"], &state["error"]),
        (
            &json!(true),
            &json!("failed"),
            &json!("Its chat was closed.")
        )
    );
    assert_eq!(ask("far-3", json!(chat)).await["fromStart"], true);
    // An older device names no chat: its questions go to the home chat, and its stop reaches their turns there.
    team.far_asks("far-4", "Older?").await;
    team.until("asked", |team| team.mailed(&tab_id(&chat)).len() == 2)
        .await;
    team.change_chat(&chat, |chat| chat.busy = true);
    team.far_stops("far-4").await;
    assert_eq!(team.aborted(), [tab_id(&chat)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_members_report_reaches_the_leader_here_and_on_another_computer() {
    // Rex on Mini leads, Uma is on Desk, and the group is on Mac.
    let mut three = Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (mac, desk) = (&three.mac, &three.desk);
    mac.post("Audit").await;
    three.answer("Rex", "@Uma audit it").await;
    let (chat, told) = three.asked("Uma").await;
    assert!(told.contains("goes to Rex, who leads, by itself"), "{told}");
    desk.answers(&chat, "A worker is at it.").await;
    mac.until("reported", |mac| mac.asked_last() == ["Rex"])
        .await;
    three.answer("Rex", "It runs.").await;
    mac.until("over", Team::is_quiet).await;
    assert!(mac.asked_last().is_empty());
    // Uma's worker reports to its chat for the group once its turn is over: named or not, Rex hears it.
    for text in ["The audit is done.", "@Rex the backup too."] {
        let post = json!({ "action": "post", "room": "Team", "text": text });
        let said = desk.tool(&chat, post).await;
        assert!(!said.contains("asks nobody"), "{said}");
        assert_eq!(mac.last().text, text);
        assert_eq!(mac.asked_last(), ["Rex"]);
        let (_, told) = three.asked("Rex").await;
        assert!(told.contains(&format!("Uma: {text}")), "{told}");
        three.answer("Rex", "Thanks.").await;
        mac.until("over", Team::is_quiet).await;
    }
}

#[tokio::test]
async fn a_paired_members_report_runs_a_leader_here_even_with_empty_reach() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.rex(&["Ada", "Bo", "Rex"]).await;
    let ada = team.ids["Ada"].clone();
    team.update(json!({ "replyMode": format!("bot:{ada}") }))
        .await;
    let unasked = || json!({ "said": "unasked" });
    team.rex_posts("The audit is done.", "p1", unasked()).await;
    assert_eq!(team.asked_last(), ["Ada"]);
    team.working(&["Ada"], 1).await;
    team.says("Ada", "Thanks.").await;
    assert!(team.asked_last().is_empty());
    // From another group's chat it is only kept, as ever.
    team.rex_posts("Elsewhere.", "p2", json!({ "said": "elsewhere" }))
        .await;
    assert!(team.asked_last().is_empty());
    team.control.bots().change(&ada, |bot| {
        bot.all_paired = Some(false);
        bot.reach = Vec::new();
    });
    team.rex_posts("Another audit.", "p3", unasked()).await;
    team.working(&["Ada"], 2).await;
    assert!(team.questions("Ada")[1].contains("Rex: Another audit."));
    assert_eq!(team.charged("dev-a"), vec![format!("post:{ada}"); 2]);
}

#[tokio::test]
async fn a_paired_bots_home_chat_held_here_reports_to_the_leader() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.rex(&["Ada", "Rex"]).await;
    team.update(json!({ "replyMode": format!("bot:{}", team.ids["Ada"]) }))
        .await;
    let rex = json!({ "cwd": "/h/rex", "device": "dev-a", "sessionPath": "/h/rex.jsonl" });
    let world = json!({
        "enabled": true, "manageEnabled": true, "scheduleDevices": [""],
        "tabs": [tab("home", rex)], "windowOf": { "home": "w" },
    });
    crate::ports::apply_state(team.control.host.port(), 50, &world.to_string()).unwrap();
    let args = json!({ "action": "post", "room": "Team", "text": "The audit is done." });
    let said = team.control.run("home", "momo_room", args, None).await.text;
    assert_eq!(said, "Posted in Team; asked Ada to answer.");
}

/// Ada of this computer leads Bo and Rex of the paired computer Mini, whose turn on the owner's question 1 is over.
async fn led_with_rex(root: &Scratch) -> Team {
    let team = Team::new(root, &["Ada", "Bo"]).await;
    team.rex(&["Ada", "Bo", "Rex"]).await;
    team.update(json!({ "replyMode": format!("bot:{}", team.ids["Ada"]) }))
        .await;
    team.host_says(1, json!({ "over": true, "state": "passed" }));
    team.post("@Rex audit").await;
    team.until("over", |team| !team.turn_of(1).open()).await;
    team
}

impl Team {
    /// Rex's newest post was not brought to anyone, for the reason `why`.
    async fn refuses(&self, why: &str) {
        let failed = |team: &Team| {
            let turns = team.last().turns;
            !turns.is_empty() && turns.iter().all(|turn| turn.state == "failed")
        };
        self.until("refused", failed).await;
        for turn in self.last().turns {
            assert_eq!(turn.error.as_deref(), Some(why), "{}", turn.name);
        }
    }
}

#[tokio::test]
async fn a_paired_bots_post_outside_its_turn_is_charged_even_when_its_device_is_unlisted() {
    let root = Scratch::new();
    let team = led_with_rex(&root).await;
    for name in ["Ada", "Bo"] {
        team.control.bots().change(&team.ids[name], |bot| {
            bot.all_paired = Some(false);
            bot.reach = vec!["dev-other".into()];
        });
    }
    let late = json!({ "mailId": team.mail(1, "bot-rex") });
    // After its turn and from its home chat, with the leader's name, without one, and with another member's.
    let posts = [
        ("@Ada done", "Ada", &late),
        ("Done.", "Ada", &late),
        ("@Bo look", "Bo", &late),
        ("@Ada done", "Ada", &json!({ "said": "unasked" })),
    ];
    for (n, (text, asked, told)) in posts.into_iter().enumerate() {
        team.rex_posts(text, &format!("p{n}"), told.clone()).await;
        assert_eq!(team.asked_last(), [asked]);
        let count = posts[..=n].iter().filter(|post| post.1 == asked).count();
        team.working(&[asked], count).await;
        assert_eq!(team.charged("dev-a").len(), n + 1);
        team.says(asked, "NO_REPLY").await;
    }
    team.settles().await;
    assert_eq!(team.questions("Ada").len(), 3);
    assert_eq!(team.questions("Bo").len(), 1);
    // In a turn the room asked it for, it hands on as the room's own.
    team.host_says(team.record().last_seq + 1, json!({ "over": false }));
    team.post("@Rex again").await;
    team.until("asked", |team| team.turns_delivered()).await;
    let mail = team.mail(team.last().seq, "bot-rex");
    team.rex_posts("@Bo look", "p9", json!({ "mailId": mail }))
        .await;
    team.working(&["Bo"], 2).await;
    assert_eq!(team.charged("dev-a").len(), posts.len());
}

#[tokio::test]
async fn a_paired_bots_report_runs_a_leader_here_only_within_its_computers_requests() {
    let root = Scratch::new();
    let team = led_with_rex(&root).await;
    let late = json!({ "mailId": team.mail(1, "bot-rex") });
    team.used_up("dev-a", true);
    let posts = [
        ("Done.", &late),
        ("@Ada done", &late),
        ("From home.", &json!({ "said": "unasked" })),
    ];
    for (n, (text, told)) in posts.into_iter().enumerate() {
        team.rex_posts(text, &format!("p{n}"), told.clone()).await;
        team.refuses("Mini: No request left today.").await;
    }
    // So does what it posted in a turn, which goes to the leader once that ends.
    let seq = team.record().last_seq + 1;
    team.host_says(seq, json!({ "over": false }));
    team.post("@Rex again").await;
    team.until("asked", |team| team.turns_delivered()).await;
    let mail = team.mail(seq, "bot-rex");
    team.rex_posts("Again done.", "p8", json!({ "mailId": mail }))
        .await;
    assert!(team.asked_last().is_empty());
    team.host_says(seq, json!({ "over": true, "state": "passed" }));
    team.refuses("Mini: No request left today.").await;
    team.settles().await;
    assert!(team.questions("Ada").is_empty());
    // With requests left it goes, as one of them.
    team.used_up("dev-a", false);
    let before = team.charged("dev-a").len();
    team.rex_posts("All done.", "p9", late).await;
    team.working(&["Ada"], 1).await;
    assert_eq!(team.charged("dev-a").len(), before + 1);
    // A bot of this computer is charged to nobody.
    team.says("Ada", "Thanks.").await;
    let home = team.home("Bo").await;
    team.tool(
        &home,
        json!({ "action": "post", "room": "Team", "text": "Mine too." }),
    )
    .await;
    team.working(&["Ada"], 2).await;
    assert_eq!(team.charged("dev-a").len(), before + 1);
}
