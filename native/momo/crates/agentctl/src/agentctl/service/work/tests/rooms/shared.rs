//! A group is one of every paired computer: each shows it from where it stands, and changes it on the one that owns it.
//! The computers are real cores (`paired.rs`); what one reads of another is that one's feed for paired devices.

use super::files::upload;
use super::paired::{Link, computer};
use super::*;
use crate::agentctl::journal::rooms::{
    MESSAGES_KEPT, POST_ENCODINGS, POST_SIZES, POST_VIEWS, RoomTurn,
};
use momo_remote::web::uploads::LOCAL_DEVICE;

const FEED: &str = "itemsFeed";

impl Team {
    /// What `me` reads of this computer.
    async fn feed_for(&self, me: &str) -> Value {
        let read = json!({ "protocol": 2, "action": FEED });
        self.control.items_answer_to(&read, me).await.unwrap()
    }

    /// Reads the feed of `host`, the paired computer `device`, as `me`.
    pub(super) async fn follows(&self, me: &str, device: &str, host: &Team) {
        let feed = host.feed_for(me).await;
        let told = self.control.bots_remote(&json!({
            "device": device, "name": device, "online": true, "feed": feed,
        }));
        assert_eq!(told["applied"], true);
    }

    pub(super) fn goes_offline(&self, device: &str) {
        self.control
            .bots_remote(&json!({ "device": device, "name": device, "online": false }));
    }

    /// The groups of `device` as this computer shows them.
    fn shown(&self, device: &str) -> Vec<Value> {
        let across = self.control.across();
        let feed = across.copies.cached(device, false).unwrap();
        feed["feed"]["rooms"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    /// The owner here changes a group of the paired computer `device`.
    async fn on(&self, device: &str, mut request: Value) -> Value {
        request["device"] = json!(device);
        self.control.bots_command(request).await.unwrap()
    }

    async fn refused_on(&self, device: &str, mut request: Value) -> (Option<String>, String) {
        request["device"] = json!(device);
        self.refused(request).await
    }
}

/// Mini with Rex and Sol and Desk with Uma, each paired with the other.
struct Pair {
    mini: Team,
    desk: Team,
    roots: [Scratch; 2],
}

impl Pair {
    async fn new() -> Pair {
        let roots = [Scratch::new(), Scratch::new()];
        let link = Link::default();
        let mini = computer(&roots[0], &link, "Mini", &["Rex", "Sol"]).await;
        let desk = computer(&roots[1], &link, "Desk", &["Uma"]).await;
        let pair = Pair { mini, desk, roots };
        pair.follow().await;
        pair
    }

    async fn follow(&self) {
        self.desk.follows("Desk", "Mini", &self.mini).await;
        self.mini.follows("Mini", "Desk", &self.desk).await;
    }

    /// The only group of Mini, as Desk shows it now.
    async fn seen(&self) -> Value {
        self.follow().await;
        let rooms = self.desk.shown("Mini");
        assert_eq!(rooms.len(), 1);
        rooms[0].clone()
    }
}

fn roster(room: &Value) -> Vec<(String, Option<String>)> {
    let members = room["roster"].as_array().unwrap().iter();
    members
        .map(|member| {
            let device = member["device"].as_str().map(str::to_owned);
            (member["name"].as_str().unwrap().to_owned(), device)
        })
        .collect()
}

fn names<const N: usize>(of: [(&str, Option<&str>); N]) -> Vec<(String, Option<String>)> {
    of.map(|(name, device)| (name.to_owned(), device.map(str::to_owned)))
        .to_vec()
}

#[tokio::test]
async fn a_tool_created_group_with_a_paired_leader_reaches_both_feeds() {
    let pair = Pair::new().await;
    let (mini, desk) = (&pair.mini, &pair.desk);
    let rex = mini.home("Rex").await;
    let id = &desk.ids["Uma"];
    mini.tool(
        &rex,
        json!({
            "action":"create","name":"Crew","members":["Uma@Desk",id],"leader":"uma"
        }),
    )
    .await;
    let first = pair.seen().await;
    assert!(desk.control.group_chats().bots.contains(id));
    assert!(mini.control.group_chats().local.contains(&rex));
    assert!(!mini.control.group_chats().bots.contains(&mini.ids["Sol"]));
    assert_eq!(
        roster(&first),
        names([("Rex", Some("Mini")), ("Uma", None)])
    );
    assert_eq!(first["replyMode"], format!("bot:{id}"));
    mini.tool(
        &rex,
        json!({"action":"invite","room":first["id"],"bot":"Sol"}),
    )
    .await;
    let second = pair.seen().await;
    assert!(mini.control.group_chats().bots.contains(&mini.ids["Sol"]));
    assert_eq!(
        roster(&second),
        names([("Rex", Some("Mini")), ("Uma", None), ("Sol", Some("Mini"))])
    );
    assert_eq!(second["replyMode"], first["replyMode"]);
    assert_eq!(
        roster(&mini.control.rooms_view()[0]),
        names([("Rex", None), ("Uma", Some("Desk")), ("Sol", None)])
    );
    assert!(desk.control.bot_named("Uma").unwrap().home.is_none());
    assert!(desk.control.rooms().all().is_empty());
}

#[tokio::test]
async fn a_member_invites_through_the_group_owner_without_replacing_its_roster() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex", "Uma"]).await;
    let jim = pair.desk.control.create_bot("Jim", None, None).unwrap();
    let home = pair.desk.home("Uma").await;
    let group = pair.seen().await;
    let invite = |bot: &str| json!({"action":"invite","room":group["id"],"bot":bot});
    let (mini, desk) = (&pair.mini, &pair.desk);
    let old_mode = mini.record().reply_mode;
    // The caller has never received a group question. Authentication uses the paired roster.
    assert!(desk.control.across().asked.is_empty());
    let listed = desk.tool(&home, json!({"action":"list"})).await;
    assert!(
        listed.contains("Team") && listed.contains("on Mini"),
        "{listed}"
    );
    desk.control
        .bots()
        .change(&jim.id, |bot| bot.all_paired = Some(false));
    desk.room_error(&home, invite("Jim")).await;
    desk.control
        .bots()
        .change(&jim.id, |bot| bot.reach = vec!["Mini".into()]);
    desk.tool(&home, invite("Jim")).await;
    // Repeat before the next feed. The owning computer already has Jim.
    assert!(desk.tool(&home, invite("Jim")).await.contains("already"));
    let sol = &mini.ids["Sol"];
    mini.control
        .bots()
        .change(sol, |bot| bot.all_paired = Some(false));
    desk.room_error(&home, invite("Sol@Mini")).await;
    mini.control
        .bots()
        .change(sol, |bot| bot.reach = vec!["Desk".into()]);
    desk.tool(&home, invite("Sol@Mini")).await;
    assert_eq!(
        mini.record().members,
        [
            mini.ids["Rex"].clone(),
            desk.ids["Uma"].clone(),
            jim.id,
            sol.clone()
        ]
    );
    assert_eq!(mini.record().reply_mode, old_mode);
    assert!(desk.control.rooms().all().is_empty());
    assert_eq!(
        roster(&pair.seen().await),
        names([
            ("Rex", Some("Mini")),
            ("Uma", None),
            ("Jim", None),
            ("Sol", Some("Mini"))
        ])
    );
}

#[tokio::test]
async fn a_third_host_checks_both_the_inviter_and_the_group_host() {
    let roots = [Scratch::new(), Scratch::new(), Scratch::new()];
    let link = Link::default();
    let mut mini = computer(&roots[0], &link, "Mini", &["Rex", "Sol"]).await;
    let desk = computer(&roots[1], &link, "Desk", &["Uma"]).await;
    let work = computer(&roots[2], &link, "Work", &["Sol"]).await;
    mini.follows("Mini", "Desk", &desk).await;
    mini.follows("Mini", "Work", &work).await;
    mini.group(&["Rex", "Uma"]).await;
    desk.follows("Desk", "Mini", &mini).await;
    desk.follows("Desk", "Work", &work).await;
    let home = desk.home("Uma").await;
    let invite = |key: &str| json!({"action":"invite","room":"Team","bot":key});
    let error = desk.room_error(&home, invite("Sol")).await;
    assert!(error.contains("Several bots"), "{error}");
    let id = &work.ids["Sol"];
    for permitted in ["Mini", "Desk"] {
        work.control.bots().change(id, |bot| {
            bot.all_paired = Some(false);
            bot.reach = vec![permitted.into()];
        });
        desk.room_error(&home, invite("Sol@Work")).await;
        assert_eq!(mini.record().members.len(), 2);
    }
    work.control
        .bots()
        .change(id, |bot| bot.reach = vec!["Mini".into(), "Desk".into()]);
    desk.tool(&home, invite("Sol@Work")).await;
    assert_eq!(mini.record().members.last(), Some(id));
}

#[tokio::test]
async fn a_stale_paired_roster_or_a_claimed_device_cannot_authorize_an_invite() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex", "Uma"]).await;
    let home = pair.desk.home("Uma").await;
    pair.follow().await;
    let (mini, desk) = (&pair.mini, &pair.desk);
    let request = json!({
        "action":"roomInvite","id":mini.room,"name":"Team","actor":desk.ids["Uma"],
        "bot":mini.ids["Sol"],"botName":"Sol","yours":true,"device":"Desk",
    });
    assert!(
        mini.control
            .bots_from(request, "Other", "Desk", None)
            .await
            .is_err()
    );
    let invite = json!({"action":"invite","room":"Team","bot":"Sol"});
    desk.control
        .bots()
        .change(&desk.ids["Uma"], |bot| bot.all_paired = Some(false));
    desk.room_error(&home, invite.clone()).await;
    desk.control
        .bots()
        .change(&desk.ids["Uma"], |bot| bot.all_paired = Some(true));
    mini.update(json!({"bots":["Rex"]})).await;
    desk.room_error(&home, invite).await;
    assert_eq!(mini.record().members, [mini.ids["Rex"].clone()]);
    pair.follow().await;
    assert_eq!(
        desk.tool(&home, json!({"action":"list"})).await,
        "You are in no group."
    );
}

#[tokio::test]
async fn group_tools_check_the_paired_bots_current_reach_even_with_a_stale_feed() {
    let pair = Pair::new().await;
    let (mini, desk) = (&pair.mini, &pair.desk);
    let rex = mini.home("Rex").await;
    let id = &desk.ids["Uma"];
    let set_reach = |device: &str| {
        desk.control
            .bots()
            .change(id, |bot| {
                bot.all_paired = Some(false);
                bot.reach = vec![device.to_owned()];
            })
            .unwrap();
    };
    // The feed still says all paired devices. Only the authenticated peer counts, never a supplied name or id.
    set_reach("Other");
    let spoof = json!({"action":"roomCanJoin","id":id,"device":"Other"});
    for device in ["", "Mini"] {
        assert!(
            desk.control
                .bots_from(spoof.clone(), device, "Other", None)
                .await
                .is_err()
        );
    }
    let make = json!({"action":"create","name":"Crew","members":["Sol","Uma"]});
    let denied = mini.room_error(&rex, make).await;
    assert!(denied.contains("does not take messages"), "{denied}");
    assert!(mini.control.rooms().all().is_empty());
    mini.tool(&rex, json!({"action":"create","name":"Crew"}))
        .await;
    let invite = json!({"action":"invite","room":"Crew","bot":"uma@desk"});
    mini.room_error(&rex, invite.clone()).await;
    assert_eq!(mini.control.rooms().all()[0].members.len(), 1);
    set_reach("Mini");
    mini.goes_offline("Desk");
    let away = mini.room_error(&rex, invite.clone()).await;
    assert!(away.contains("offline"), "{away}");
    pair.follow().await;
    desk.control.bots().change(id, |bot| bot.paused = true);
    mini.room_error(&rex, invite.clone()).await;
    desk.control.bots().change(id, |bot| bot.paused = false);
    mini.tool(&rex, invite.clone()).await;
    assert_eq!(
        roster(&pair.seen().await),
        names([("Rex", Some("Mini")), ("Uma", None)])
    );
    mini.goes_offline("Desk");
    let repeated = mini.tool(&rex, invite).await;
    assert!(repeated.contains("already"), "{repeated}");
    assert_eq!(mini.control.rooms().all()[0].members.len(), 2);
    let uma = desk.control.bot_named("Uma").unwrap();
    assert_eq!(uma.reach, ["Mini"]);
    assert_eq!(uma.all_paired, Some(false));
    assert!(uma.home.is_none());
}

#[tokio::test]
async fn a_copy_cannot_add_a_paired_bot_that_disappeared_or_joined_another_group() {
    let pair = Pair::new().await;
    let (mini, desk) = (&pair.mini, &pair.desk);
    let rex = mini.home("Rex").await;
    let id = &desk.ids["Uma"];
    let make = json!({"action":"create","name":"Crew","members":[id]});
    desk.command(json!({"action":"roomCreate","name":"Taken","bots":[id]}))
        .await;
    let error = mini.room_error(&rex, make.clone()).await;
    assert!(error.contains("already in"), "{error}");
    desk.control.bots().remove(id).unwrap();
    let error = mini.room_error(&rex, make).await;
    assert!(error.contains("gone"), "{error}");
    assert!(mini.control.rooms().all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_computer_shows_a_group_from_where_it_stands() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex", "Uma"]).await;
    pair.mini.post("Plans?").await;
    let room = pair.seen().await;
    assert_eq!(room["device"], "Mini");
    assert_eq!(room["id"], json!(pair.mini.room));
    assert_eq!(room["messages"][0]["text"], "Plans?");
    // Uma is Desk's own bot there, and Rex the paired computer's.
    assert_eq!(roster(&room), names([("Rex", Some("Mini")), ("Uma", None)]));
    // On its own computer it is the other way round, and the group names no computer.
    let own = &pair.mini.control.rooms_view()[0];
    assert!(own.get("device").is_none());
    assert_eq!(roster(own), names([("Rex", None), ("Uma", Some("Desk"))]));
    // Two computers may have a group of one name, and even of one id: each is its own.
    let twin = RoomRecord {
        id: pair.mini.room.clone(),
        name: "Team".into(),
        members: vec![],
        reply_mode: "all".into(),
        ..RoomRecord::default()
    };
    pair.desk.control.rooms().add(twin);
    let rename = json!({ "action": "roomUpdate", "id": pair.mini.room, "name": "Crew" });
    pair.desk.on("Mini", rename).await;
    assert_eq!(pair.mini.record().name, "Crew");
    assert_eq!(pair.desk.control.rooms().all()[0].name, "Team");
    assert_eq!(pair.seen().await["name"], "Crew");
    // Nothing but the owner's store keeps it, also over a relaunch and while the owner is away.
    pair.desk.goes_offline("Mini");
    assert_eq!(pair.desk.shown("Mini")[0]["name"], "Crew");
    let kept = std::fs::read_to_string(pair.roots[1].0.join("rooms.json")).unwrap();
    assert!(!kept.contains("Crew"), "{kept}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_computers_group_is_talked_in_and_changed_as_an_own_one() {
    let mut pair = Pair::new().await;
    let home = pair.mini.home("Rex").await;
    pair.mini.group(&["Rex", "Uma"]).await;
    pair.follow().await;
    let (mini, desk) = (&pair.mini, &pair.desk);
    let room = mini.room.clone();
    let post = |text: &str, id: &str| json!({ "action": "roomPost", "id": room, "text": text, "messageId": id });
    let asked = || {
        let turns = mini.last().turns.into_iter();
        turns.map(|turn| turn.name).collect::<Vec<_>>()
    };
    // No mention: the leader; a mention: that member, also Desk's own bot; everyone.
    desk.on("Mini", post("Plans?", "m1")).await;
    assert_eq!(
        (mini.last().author.as_str(), asked()),
        ("owner", vec!["Rex".into()])
    );
    mini.working(&["Rex"], 1).await;
    assert!(
        mini.mailed(&tab_id(&home)).is_empty(),
        "the home chat hears nothing"
    );
    // Sent again after a lost answer it is one post.
    desk.on("Mini", post("Plans?", "m1")).await;
    assert_eq!(mini.record().messages.len(), 1);
    mini.says("Rex", "Mine.").await;
    let room_now = pair.seen().await;
    assert_eq!(room_now["messages"][1]["text"], "Mine.");
    assert_eq!(room_now["messages"][0]["turns"][0]["state"], "replied");
    desk.on("Mini", post("@Uma you", "m2")).await;
    assert_eq!(asked(), ["Uma"]);
    desk.on("Mini", post("@전체 go", "m3")).await;
    assert_eq!(asked(), ["Rex", "Uma"]);
    // One is stopped, then all.
    let stop = |bot: Option<&str>| {
        let mut stop = json!({ "action": "roomStop", "id": room });
        if let Some(bot) = bot {
            stop["bot"] = json!(bot);
        }
        stop
    };
    let states = || {
        let turns = mini.last().turns.into_iter();
        turns.map(|turn| turn.state).collect::<Vec<_>>()
    };
    desk.on("Mini", stop(Some(&mini.ids["Rex"]))).await;
    assert_eq!(states(), ["stopped", "asked"]);
    desk.on("Mini", stop(None)).await;
    assert!(mini.record().open_turns(None).next().is_none());
    // Its settings: the name, who is in it, who leads.
    let (rex, sol, uma) = (&mini.ids["Rex"], &mini.ids["Sol"], &desk.ids["Uma"]);
    let change = json!({
        "action": "roomUpdate", "id": room, "name": "Crew", "bots": [uma, sol], "replyMode": format!("bot:{sol}"),
    });
    desk.on("Mini", change).await;
    let record = mini.record();
    assert_eq!(
        (record.name.as_str(), &record.members),
        ("Crew", &vec![uma.clone(), sol.clone()])
    );
    assert_eq!(record.reply_mode, format!("bot:{sol}"));
    assert!(!record.members.contains(rex));
    assert_eq!(
        roster(&pair.seen().await),
        names([("Uma", None), ("Sol", Some("Mini"))])
    );
    desk.on("Mini", json!({ "action": "roomDelete", "id": room }))
        .await;
    assert!(mini.control.rooms().all().is_empty());
    pair.follow().await;
    assert!(desk.shown("Mini").is_empty());
    let (code, _) = desk.refused_on("Mini", post("late", "m4")).await;
    assert!(code.is_none_or(|code| code == "room_gone"));
    assert!(
        desk.control.rooms().all().is_empty(),
        "nothing is written on the reader"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_the_owner_read_on_one_computer_is_read_on_all() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex"]).await;
    pair.mini.post("Plans?").await;
    pair.mini.working(&["Rex"], 1).await;
    pair.mini.says("Rex", "Mine.").await;
    let room = pair.seen().await;
    // The owner's own post is read; the answer is news.
    assert_eq!(
        (&room["ownerSeen"], &room["lastSeq"]),
        (&json!(1), &json!(2))
    );
    let seen = |seq: u64| json!({ "action": "roomSeen", "id": pair.mini.room, "seq": seq });
    pair.desk.on("Mini", seen(99)).await;
    assert_eq!(pair.mini.record().owner_seen, Some(2));
    // An older look never makes it unread again, and changes nothing.
    let before = pair.mini.feed_for("Desk").await["version"].clone();
    pair.desk.on("Mini", seen(1)).await;
    assert_eq!(pair.mini.record().owner_seen, Some(2));
    assert_eq!(pair.mini.feed_for("Desk").await["version"], before);
    assert_eq!(pair.seen().await["ownerSeen"], 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_paired_posts_with_one_id_reach_the_host_once() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex"]).await;
    pair.follow().await;
    let (mini, desk) = (&pair.mini, &pair.desk);
    let file = upload(&pair.roots[0].0, "Desk", "one.txt", b"one").await;
    let post = json!({"action":"roomPost","id":mini.room,"text":"read",
        "messageId":"same","attachments":[{"path":file}]});
    tokio::join!(desk.on("Mini", post.clone()), desk.on("Mini", post.clone()));
    mini.working(&["Rex"], 1).await;
    mini.says("Rex", "NO_REPLY").await;
    assert_eq!(mini.record().last_seq, 1);
    assert_eq!(mini.questions("Rex").len(), 1);
    assert_eq!(mini.last().attachments[0].name, "one.txt");
    for id in ["same", " same "] {
        let mut replay = post.clone();
        replay["messageId"] = json!(id);
        assert_eq!(mini.control.room_asks_here(&replay).unwrap(), 0);
    }
    let next = json!({"action":"roomPost","id":mini.room,"text":"read","messageId":"new"});
    assert_eq!(mini.control.room_asks_here(&next).unwrap(), 1);
    desk.on("Mini", next).await;
    mini.working(&["Rex"], 2).await;
    assert_eq!(mini.record().last_seq, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_posts_files_are_only_the_senders_own_uploads_on_the_groups_computer() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex"]).await;
    pair.follow().await;
    let root = &pair.roots[0].0;
    let mine = upload(root, "Desk", "clip.mp4", b"clip").await;
    let model = upload(root, "Desk", "part.glb", b"glTF").await;
    let owners = upload(root, LOCAL_DEVICE, "secret.txt", b"secret").await;
    let phones = upload(root, "phone", "other.txt", b"other").await;
    let post = |paths: &[&str], id: &str| {
        let files: Vec<Value> = paths.iter().map(|path| json!({ "path": path })).collect();
        // Whose uploads they are is not the page's to say.
        json!({ "action": "roomPost", "id": pair.mini.room, "text": "", "messageId": id,
            "attachments": files, "uploader": LOCAL_DEVICE })
    };
    for path in [
        &owners,
        &phones,
        &root.join("rooms.json").to_string_lossy().into_owned(),
    ] {
        pair.desk.refused_on("Mini", post(&[path], "no")).await;
    }
    assert!(pair.mini.record().messages.is_empty());
    // Files alone are a post, and the leader gets them.
    pair.desk.on("Mini", post(&[&mine, &model], "yes")).await;
    let files = pair.mini.last().attachments;
    let sent: Vec<&str> = files.iter().map(|file| file.name.as_str()).collect();
    assert_eq!(sent, ["clip.mp4", "part.glb"]);
    pair.mini.working(&["Rex"], 1).await;
    assert!(pair.mini.questions("Rex")[0].contains("clip.mp4"));
    let shown = pair.seen().await;
    assert_eq!(
        shown["messages"][0]["attachments"][0]["path"],
        json!(files[0].path)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_group_of_one_other_computers_bots_is_made_there() {
    let pair = Pair::new().await;
    let make =
        |name: &str, bots: Value| json!({ "action": "roomCreate", "name": name, "bots": bots });
    let (rex, sol, uma) = (
        &pair.mini.ids["Rex"],
        &pair.mini.ids["Sol"],
        &pair.desk.ids["Uma"],
    );
    let made = pair
        .desk
        .control
        .bots_command(make("Away", json!([rex])))
        .await;
    let made = made.unwrap()["madeRoom"].clone();
    assert_eq!(made["device"], "Mini");
    assert!(pair.desk.control.rooms().all().is_empty());
    {
        let rooms = pair.mini.control.rooms();
        assert_eq!(rooms.all().len(), 1);
        assert_eq!(made["id"], json!(rooms.all()[0].id));
        assert_eq!(rooms.all()[0].reply_mode, format!("bot:{rex}"));
    }
    // With a bot of this computer it is made here.
    let mixed = pair
        .desk
        .control
        .bots_command(make("Mixed", json!([uma, sol])))
        .await;
    let mixed = mixed.unwrap()["madeRoom"].clone();
    assert!(mixed.get("device").is_none());
    assert_eq!(
        pair.desk.control.rooms().all()[0].id,
        mixed["id"].as_str().unwrap()
    );
    pair.desk
        .command(json!({ "action": "roomDelete", "id": mixed["id"] }))
        .await;
    // So it is while that computer is away.
    pair.desk.goes_offline("Mini");
    pair.desk.command(make("Later", json!([sol]))).await;
    assert_eq!(pair.desk.control.rooms().all()[0].name, "Later");
    assert_eq!(pair.mini.control.rooms().all().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bot_is_in_one_group_whichever_computer_keeps_it() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex", "Uma"]).await;
    pair.follow().await;
    let (rex, sol, uma) = (
        &pair.mini.ids["Rex"],
        &pair.mini.ids["Sol"],
        &pair.desk.ids["Uma"],
    );
    let make = |bots: Value| json!({ "action": "roomCreate", "name": "Two", "bots": bots });
    // Its own bot, and the other computer's, are both taken by the group over there.
    for (bots, name) in [
        (json!([uma]), "Uma"),
        (json!([rex, sol]), "Rex"),
        (json!([sol, uma]), "Uma"),
    ] {
        let (_, message) = pair.desk.refused(make(bots)).await;
        assert!(
            message.contains(&format!("{name} is already in the group \"Team\" on Mini")),
            "{message}"
        );
    }
    // Those it has already stay, and a free one joins.
    let update =
        |bots: Value| json!({ "action": "roomUpdate", "id": pair.mini.room, "bots": bots });
    pair.desk.on("Mini", update(json!([rex, uma]))).await;
    pair.desk.command(make(json!([sol]))).await;
    // The new group was made on Mini, where Sol is; from both sides Sol is taken now.
    pair.follow().await;
    assert_eq!(pair.mini.control.rooms().all().len(), 2);
    let (code, _) = pair
        .desk
        .refused_on("Mini", update(json!([rex, uma, sol])))
        .await;
    assert_eq!(code.as_deref(), Some("room_bot_grouped"));
    // The owner checks too, whatever the other computer knew: here nothing of Desk's group.
    pair.desk.command(json!({ "action": "roomDelete", "id": pair.mini.control.rooms().all()[1].id, "device": "Mini" })).await;
    pair.mini.update(json!({ "bots": [rex] })).await;
    pair.follow().await;
    pair.desk.command(make(json!([uma]))).await;
    pair.follow().await;
    let (code, message) = pair.mini.refused(update(json!([rex, uma]))).await;
    assert_eq!(code.as_deref(), Some("room_bot_grouped"), "{message}");
    assert!(message.contains("on Desk"), "{message}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_offline_owner_and_an_older_one_say_so_at_once() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex"]).await;
    pair.follow().await;
    let changes = |room: &str| {
        [
            json!({ "action": "roomPost", "id": room, "text": "hi", "messageId": "m" }),
            json!({ "action": "roomUpdate", "id": room, "name": "x" }),
            json!({ "action": "roomDelete", "id": room }),
            json!({ "action": "roomStop", "id": room }),
            json!({ "action": "roomSeen", "id": room, "seq": 1 }),
        ]
    };
    pair.desk.goes_offline("Mini");
    for change in changes(&pair.mini.room) {
        let (code, message) = pair.desk.refused_on("Mini", change).await;
        assert_eq!(code.as_deref(), Some("room_host_offline"), "{message}");
        assert!(message.contains("Mini is offline"), "{message}");
    }
    assert_eq!(
        pair.desk.shown("Mini").len(),
        1,
        "what it had is still shown"
    );
    // An older Momo's feed has no groups: its bots stay, and a group of them is made here.
    let mut old = pair.mini.feed_for("Desk").await;
    old.as_object_mut().unwrap().remove("rooms");
    old["version"] = json!("old.1");
    let told = json!({ "device": "Mini", "name": "Mini", "online": true, "feed": old });
    assert_eq!(pair.desk.control.bots_remote(&told)["applied"], true);
    let feed = pair
        .desk
        .control
        .across()
        .copies
        .cached("Mini", false)
        .unwrap();
    assert!(feed["feed"].get("rooms").is_none());
    assert_eq!(feed["feed"]["bots"].as_array().unwrap().len(), 2);
    for change in changes(&pair.mini.room) {
        let (code, _) = pair.desk.refused_on("Mini", change).await;
        assert_eq!(code.as_deref(), Some("room_host_old"));
    }
    let make = json!({ "action": "roomCreate", "name": "Here", "bots": [pair.mini.ids["Sol"]] });
    pair.desk.command(make).await;
    assert_eq!(pair.desk.control.rooms().all()[0].name, "Here");
    let (_, message) = pair.desk.refused_on("Gone", changes("r")[0].clone()).await;
    assert!(message.contains("paired computer"), "{message}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_owner_can_post_through_a_paired_computer_missing_from_the_bots_reach() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex", "Sol"]).await;
    pair.follow().await;
    let rex = pair.mini.ids["Rex"].clone();
    pair.mini.control.bots().change(&rex, |bot| {
        bot.all_paired = Some(false);
        bot.reach = vec!["Other".into()];
    });
    let root = &pair.roots[0].0;
    let file = upload(root, "Desk", "plan.txt", b"plan").await;
    let post = |text: &str| {
        json!({ "action": "roomPost", "id": pair.mini.room, "text": text, "messageId": text,
        "attachments": [{ "path": file }] })
    };
    let asks = |text: &str, messages: &str| {
        let post = json!({ "id": pair.mini.room, "text": text, "messageId": messages });
        pair.mini.control.room_asks_here(&post)
    };
    assert_eq!(asks("@Rex", "a").unwrap(), 1);
    assert_eq!(asks("@Sol", "a").unwrap(), 1);
    assert_eq!(asks("@all go", "@all go").unwrap(), 2);
    pair.desk.on("Mini", post("@all go")).await;
    assert_eq!(pair.mini.last().author, "owner");
    assert_eq!(pair.mini.asked_last(), ["Rex", "Sol"]);
    assert_eq!(pair.mini.last().attachments.len(), 1);
    assert_eq!(
        asks("@all go", "@all go").unwrap(),
        0,
        "it is posted already"
    );
    pair.mini.post("@Rex go").await;
    assert_eq!(pair.mini.last().turns.len(), 1);
    assert_eq!(pair.mini.control.bot_named(&rex).unwrap().reach, ["Other"]);
}

#[tokio::test]
async fn a_paired_room_tool_cannot_claim_to_be_the_owner() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex", "Uma"]).await;
    let home = pair.desk.home("Uma").await;
    pair.follow().await;
    let (mini, desk) = (&pair.mini, &pair.desk);
    let rex = &mini.ids["Rex"];
    mini.control.bots().change(rex, |bot| {
        bot.all_paired = Some(false);
        bot.reach.clear();
    });
    let args = json!({
        "action":"post", "room":mini.room, "text":"@Rex start",
        "owner":true, "author":"owner", "fromOwner":true, "device":"Mini",
    });
    desk.tool(&home, args).await;
    assert_eq!(mini.last().author, desk.ids["Uma"]);
    mini.until("refused", |team| team.turns() == [["Rex:failed"]])
        .await;
    assert_eq!(
        mini.last().turns[0].error.as_deref(),
        Some("Rex does not take messages from Desk.")
    );
    assert!(mini.questions("Rex").is_empty());
    // The owner's homeChat request and the agent's named message are distinct RPCs.
    let open = json!({"action":"homeChat","id":rex});
    let opened = desk.on("Mini", open).await;
    let home = mini.control.bot_named(rex).unwrap().home.unwrap();
    assert_eq!(opened["path"], home);
    for from_bot in [false, true] {
        let error = mini
            .control
            .bot_home(rex, "Desk", None, from_bot)
            .unwrap_err();
        assert_eq!(error.message(), "This bot does not take messages from Desk");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_malformed_group_of_a_host_is_left_out_and_harms_nothing() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex"]).await;
    let mut feed = pair.mini.feed_for("Desk").await;
    let good = feed["rooms"][0].clone();
    let mut forged = good.clone();
    forged["device"] = json!("Desk");
    forged["id"] = json!("forged");
    feed["rooms"] = json!([
        good, forged, null, 4, { "id": 7 }, { "id": "", "name": "x" }, { "id": "a\u{0}b", "name": "x" },
        { "id": "x", "name": "x", "messages": "none" },
    ]);
    let told = json!({ "device": "Mini", "name": "Mini", "online": true, "feed": feed });
    assert_eq!(pair.desk.control.bots_remote(&told)["applied"], true);
    let shown = pair.desk.shown("Mini");
    assert_eq!(shown.len(), 2);
    // Whose it is says the link, never the group.
    assert!(shown.iter().all(|room| room["device"] == "Mini"));
    assert!(
        pair.desk
            .control
            .across()
            .copies
            .named(&pair.mini.ids["Rex"])
            .is_some()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_groups_of_a_feed_always_fit_the_link() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex"]).await;
    let long = "긴".repeat(19_000);
    pair.mini.control.rooms().change(&pair.mini.room, |room| {
        for _ in 0..200 {
            room.post(RoomMessage {
                author: "owner".into(),
                text: long.clone(),
                ..RoomMessage::default()
            });
        }
    });
    pair.mini.control.items_v2_changed(true, false);
    let feed = pair.mini.feed_for("Desk").await;
    assert!(feed.to_string().len() < 5 * 1024 * 1024);
    let kept = feed["rooms"][0]["messages"].as_array().unwrap();
    // The newest stay.
    assert!(kept.len() > 20 && kept.len() < 200);
    assert_eq!(kept.last().unwrap()["seq"], 200);
    assert_eq!(pair.mini.record().messages.len(), 200);
}

/// Journal encodings, public post values and paired size calculations on this thread.
fn work_since_last_read() -> (usize, usize, usize) {
    (
        POST_ENCODINGS.replace(0),
        POST_VIEWS.replace(0),
        POST_SIZES.replace(0),
    )
}

#[tokio::test]
async fn a_cold_paired_feed_never_builds_the_posts_it_will_omit() {
    let root = Scratch::new();
    let mut room = RoomRecord {
        id: "room".into(),
        name: "News".into(),
        ..Default::default()
    };
    for n in 0..MESSAGES_KEPT {
        room.post(RoomMessage {
            id: n.to_string(),
            text: "글".repeat(8_000),
            ..Default::default()
        });
    }
    std::fs::write(
        root.0.join("rooms.json"),
        serde_json::to_vec(&[room]).unwrap(),
    )
    .unwrap();
    let team = Team::new(&root, &[]).await;
    work_since_last_read();
    let peer = team.control.rooms_view_for(true);
    let kept = peer[0]["messages"].as_array().unwrap().len();
    assert!(kept > 0 && kept < MESSAGES_KEPT);
    assert_eq!(work_since_last_read(), (0, kept, MESSAGES_KEPT));
    let local = team.control.rooms_view_for(false);
    let all = local[0]["messages"].as_array().unwrap();
    assert_eq!(all.len(), MESSAGES_KEPT);
    assert_eq!(peer[0]["messages"], json!(&all[MESSAGES_KEPT - kept..]));
    assert_eq!(work_since_last_read(), (0, MESSAGES_KEPT - kept, 0));
    assert_eq!(team.control.rooms_view_for(true), peer);
    assert_eq!(work_since_last_read(), (0, 0, 0));
}

#[tokio::test]
async fn one_changed_post_out_of_two_hundred_rebuilds_only_its_journal_and_feed_entries() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.second_group(&["Ada"]);
    work_since_last_read();
    team.control.rooms().change(&team.room, |room| {
        for n in 0..MESSAGES_KEPT {
            room.post(RoomMessage {
                id: format!("m{n}"),
                text: format!("message {n}"),
                turns: vec![RoomTurn {
                    state: "passed".into(),
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
    });
    let first = team.control.rooms_view_for(true);
    assert_eq!(work_since_last_read(), (200, 200, 200));
    let old = team.control.rooms().snapshots();
    assert_eq!(team.control.rooms_view_for(false), first);
    assert_eq!(team.control.rooms_view_for(true), first);
    assert_eq!(work_since_last_read(), (0, 0, 0));
    team.control.rooms().change(&team.room, |room| {
        let post = room
            .messages
            .iter_mut()
            .find(|post| post.seq == 75)
            .unwrap();
        post.turns[0].error = Some("changed".into());
        post.turns[0].state = "failed".into();
    });
    let next = team.control.rooms_view_for(true);
    assert_eq!(work_since_last_read(), (1, 1, 1));
    let now = team.control.rooms().snapshots();
    assert!(!Arc::ptr_eq(&old[0], &now[0]));
    assert!(Arc::ptr_eq(&old[1], &now[1]));
    assert_eq!(old[0].messages[74].turns[0].state, "passed");
    let mut expected = first;
    expected[0]["messages"][74]["turns"][0]["state"] = json!("failed");
    expected[0]["messages"][74]["turns"][0]["error"] = json!("changed");
    assert_eq!(next, expected);
    let disk: Value =
        serde_json::from_slice(&std::fs::read(root.0.join("rooms.json")).unwrap()).unwrap();
    assert_eq!(disk[0]["messages"], next[0]["messages"]);
    team.control
        .rooms()
        .change(&team.room, |room| room.read_to(99));
    assert_eq!(team.control.rooms_view_for(true)[0]["ownerSeen"], 99);
    assert_eq!(work_since_last_read(), (0, 0, 0));
    // Evicting the oldest post moves every index, but changes no surviving post.
    team.control.rooms().change(&team.room, |room| {
        room.post(RoomMessage {
            id: "new".into(),
            text: "new".into(),
            ..Default::default()
        });
    });
    let moved = team.control.rooms_view_for(true);
    assert_eq!(work_since_last_read(), (1, 1, 1));
    assert_eq!(moved[0]["messages"][0]["seq"], 2);
    assert_eq!(moved[0]["messages"][199]["seq"], 201);
}

#[tokio::test]
async fn the_four_mib_boundary_counts_only_public_json_bytes_and_breaks_ties_as_before() {
    const LIMIT: usize = 4 * 1024 * 1024;
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let other = team.second_group(&["Ada"]);
    for id in [&team.room, &other] {
        team.control.rooms().change(id, |room| {
            for n in 0..100 {
                let mut post = RoomMessage {
                    seq: n + 1,
                    root: n + 1,
                    id: format!("p{n}"),
                    text: "줄\n\"\\🍑".into(),
                    turns: vec![RoomTurn {
                        state: "passed".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                };
                let target = LIMIT / 200 + usize::from((n as usize) < (LIMIT / 2) % 100);
                let extra = target - serde_json::to_vec(&post).unwrap().len();
                post.text.push_str(&"가".repeat(extra / 3));
                post.text.push_str(&"x".repeat(extra % 3));
                if n == 0 {
                    post.turns[0].pending_ui = vec![json!({"private":"unpublished"})];
                    post.turns[0].pending_layout.text = "not shared".into();
                    post.turns[0].pending_layout.offsets.push(1);
                }
                room.post(post);
            }
        });
    }
    let size = |view: &Value| -> usize {
        view.as_array()
            .unwrap()
            .iter()
            .flat_map(|room| room["messages"].as_array().unwrap())
            .map(|post| serde_json::to_vec(post).unwrap().len())
            .sum()
    };
    let exact = team.control.rooms_view_for(true);
    assert_eq!(size(&exact), LIMIT);
    let turn = &exact[0]["messages"][0]["turns"][0];
    assert!(turn.get("pendingUi").is_none() && turn.get("pendingLayout").is_none());
    assert_eq!(exact[0]["maxHandoffDepth"], 5);
    assert_eq!(exact[0]["maxHandoffsPerTurn"], 8);
    // Over by a byte: the fullest group loses its oldest post, never its newest.
    let grow = |id: &str| {
        team.control
            .rooms()
            .change(id, |room| room.messages[99].text.push('!'));
    };
    grow(&team.room);
    let over = team.control.rooms_view_for(true);
    assert_eq!(over[0]["messages"][0]["seq"], 2);
    assert_eq!(over[1]["messages"][0]["seq"], 1);
    assert!(size(&over) <= LIMIT);
    grow(&other);
    let tied = team.control.rooms_view_for(true);
    assert_eq!(tied[0]["messages"][0]["seq"], 1);
    assert_eq!(tied[1]["messages"][0]["seq"], 2);
    assert_eq!(tied[1]["messages"][98]["seq"], 100);
    assert_eq!(size(&team.control.rooms_view_for(false)), LIMIT + 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnect_gets_the_full_current_room_and_the_asking_devices_own_roster() {
    let mut pair = Pair::new().await;
    pair.mini.group(&["Rex", "Uma"]).await;
    pair.mini.update(json!({"replyMode":"mentions"})).await;
    pair.mini.post("before").await;
    let old = pair.seen().await;
    assert_eq!(old["messages"][0]["text"], "before");
    pair.desk.goes_offline("Mini");
    pair.mini.post("during").await;
    assert_eq!(pair.desk.shown("Mini")[0], old);
    // A cached room is shared, but the peer-specific roster must never be shared.
    let desk = pair.mini.feed_for("Desk").await;
    let third = pair.mini.feed_for("Other").await;
    assert_eq!(desk["rooms"][0]["roster"][1]["yours"], true);
    assert_eq!(third["rooms"][0]["roster"][1]["device"], "Desk");
    assert!(third["rooms"][0]["roster"][1].get("yours").is_none());
    let now = pair.seen().await;
    assert_eq!(now["messages"].as_array().unwrap().len(), 2);
    assert_eq!(now["messages"][0], old["messages"][0]);
    assert_eq!(now["messages"][1]["text"], "during");
    assert_eq!(roster(&now), names([("Rex", Some("Mini")), ("Uma", None)]));
}
