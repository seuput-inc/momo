//! A member's question to the owner goes to the group's leader first, once (`work/room_reviews.rs`).

use super::paired::Three;
use super::*;
use crate::agentctl::journal::items::ItemRecord;

impl Team {
    async fn item_tool(&self, chat: &str, args: Value) {
        let out = self
            .control
            .run(&tab_id(chat), "momo_item", args, None)
            .await;
        assert!(!out.is_error, "{}", out.text);
    }

    /// The bot whose chat `chat` is adds an item `title` and asks the owner on it. The item's id.
    async fn wonders(&self, chat: &str, title: &str) -> String {
        self.item_tool(
            chat,
            json!({ "action": "add", "title": title, "status": "working" }),
        )
        .await;
        let id = {
            let items = self.control.items();
            let mut all = items.visible(0.0);
            all.find(|item| item.title == title).unwrap().id.clone()
        };
        self.asks_on(chat, &id, &format!("{title}: which?")).await;
        id
    }

    async fn asks_on(&self, chat: &str, item: &str, ask: &str) {
        let options = json!(["Old way", "New way"]);
        self.item_tool(
            chat,
            json!({ "action": "set", "item": item, "ask": ask, "options": options, "recommended": 1 }),
        )
        .await;
    }

    async fn closes(&self, chat: &str, item: &str, action: &str, note: &str) {
        let question = self.item(item).question.unwrap().id;
        self.item_tool(
            chat,
            json!({ "action": action, "item": item, "question": question, "note": note }),
        )
        .await;
    }

    fn item(&self, id: &str) -> ItemRecord {
        self.control.items().get(id).unwrap().clone()
    }

    async fn owner_answers(&self, item: &str) {
        self.command(json!({ "action": "item", "id": item, "answer": { "choice": 0 } }))
            .await;
    }

    /// The questions the room brought its leader, by the item's title.
    fn reviews(&self) -> Vec<String> {
        let room = self.record();
        let posts = room.messages.iter().filter(|post| post.review.is_some());
        posts
            .map(|post| {
                let from = post.text.find('“').unwrap() + '“'.len_utf8();
                post.text[from..post.text.find('”').unwrap()].to_owned()
            })
            .collect()
    }

    /// Every pass that could bring a question once more runs, a few times.
    async fn passes(&self) {
        for _ in 0..3 {
            self.settles().await;
            self.control.bots_tick().await;
        }
    }

    async fn brings(&self, titles: &[&str]) {
        self.passes().await;
        assert_eq!(self.reviews(), titles);
    }

    async fn pause(&self, name: &str, paused: bool) {
        self.command(json!({ "action": "update", "id": self.ids[name], "paused": paused }))
            .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leader_settles_a_members_question_and_the_member_goes_on() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let home = team.home("Bo").await;
    let item = team.wonders(&home, "Parser").await;
    let question = team.item(&item).question.unwrap().id;
    team.working(&["Ada"], 1).await;
    // The post is Bo's and asks Ada: the owner reads both.
    let post = team.last();
    assert_eq!((post.name.as_str(), post.seq, post.root), ("Bo", 1, 1));
    assert_eq!(team.turns(), [["Ada:asked"]]);
    assert_eq!(
        post.text,
        format!(
            "needs_you #1 “Parser” (question {question})\n\nParser: which?\n   - Old way\n   - New way (recommended)"
        )
    );
    let told = team.questions("Ada")[0].clone();
    assert!(told.contains(&post.text), "{told}");
    assert!(told.contains(&format!(
        "Answer @Bo with item #1, question {question}, your choice and why"
    )));
    assert!(told.contains("A choice only the owner can make (payment"));
    // An edit of the item, also of the question's choices, is the same question.
    team.item_tool(
        &home,
        json!({ "action": "set", "item": item, "title": "Parser 2", "options": ["A", "B"] }),
    )
    .await;
    team.brings(&["Parser"]).await;

    team.says("Ada", "@Bo item #1: the new way, it is the project's rule.")
        .await;
    team.working(&["Bo"], 1).await;
    let told = team.questions("Bo")[0].clone();
    assert!(told.contains("Ada settled it"), "{told}");
    assert!(told.contains(&format!("self_decide (item 1, question {question}")));
    assert!(told.contains("leave it needs_you, whatever Ada says"));
    // Ada's words closed nothing: Bo does, in its chat for the room, and its board shows it at once.
    assert_eq!(team.item(&item).status, "needs_you");
    let note = "Ada: the new way, by the project's rule.";
    team.closes(&team.thread("Bo"), &item, "self_decide", note)
        .await;
    let closed = team.item(&item);
    assert_eq!((closed.status.as_str(), closed.question), ("working", None));
    let decided = closed
        .events
        .iter()
        .find(|event| event.kind == "self_decided");
    let decided = decided.unwrap();
    assert_eq!(
        (decided.actor.as_str(), decided.question),
        ("bot", Some(question))
    );
    assert_eq!(
        decided.note.as_deref().or(decided.text.as_deref()),
        Some(note)
    );
    assert!(closed.events.iter().all(|event| event.kind != "answered"));
    let feed = json!({ "protocol": 2, "action": "itemsFeed" });
    let feed = team.control.items_query_from(&feed).unwrap();
    assert_eq!(feed["open"][0]["status"], "working");
    assert!(feed["open"][0]["question"].is_null());
    // The page and paired computers get the post, never what the room keeps for itself.
    assert!(feed["rooms"][0]["reviews"].is_null());
    team.says("Bo", "Going on the new way.").await;
    team.until("posted", |team| team.last().text == "Going on the new way.")
        .await;
    assert!(team.last().turns.is_empty());
    team.brings(&["Parser"]).await;
    // Its home chat only sees its own board, as ever.
    assert!(team.mailed(&tab_id(&home)).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_a_members_new_and_open_question_goes_to_its_leader() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let (ada, bo) = (team.home("Ada").await, team.home("Bo").await);
    let named = |name: &str| format!("bot:{}", team.ids[name]);
    // The leader's own, also once another leads.
    team.wonders(&ada, "Mine").await;
    team.brings(&[]).await;
    team.update(json!({ "replyMode": named("Bo") })).await;
    team.brings(&[]).await;
    // A group without a leader brings nobody anything, also not later.
    team.update(json!({ "replyMode": "all" })).await;
    team.wonders(&bo, "Leaderless").await;
    team.brings(&[]).await;
    team.update(json!({ "replyMode": named("Ada") })).await;
    team.brings(&[]).await;
    // What a bot asked while it was in no group stays with the owner when it joins.
    team.update(json!({ "bots": ["Ada"] })).await;
    team.wonders(&bo, "Outside").await;
    team.brings(&[]).await;
    team.update(json!({ "bots": ["Ada", "Bo"] })).await;
    team.brings(&[]).await;
    // A paused leader is waited for. What the owner answered meanwhile is over, the rest goes.
    team.pause("Ada", true).await;
    let answered = team.wonders(&bo, "Answered").await;
    team.wonders(&bo, "Waiting").await;
    team.brings(&[]).await;
    team.owner_answers(&answered).await;
    team.pause("Ada", false).await;
    team.brings(&["Waiting"]).await;
    // One at a time, and what is closed before its turn never goes.
    team.working(&["Ada"], 1).await;
    let gone = team.wonders(&bo, "Withdrawn").await;
    team.wonders(&bo, "Next").await;
    team.brings(&["Waiting"]).await;
    team.closes(&bo, &gone, "withdraw", "Found out.").await;
    team.says("Ada", "For the owner: I would take the new way.")
        .await;
    team.brings(&["Waiting", "Next"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_the_owner_answers_before_its_turn_never_reaches_the_leader() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let bo = team.home("Bo").await;
    team.post("Something long").await;
    team.working(&["Ada"], 1).await;
    let item = team.wonders(&bo, "Parser").await;
    team.brings(&["Parser"]).await;
    assert_eq!(team.turns(), [["Ada:asked"], ["Ada:asked"]]);
    team.owner_answers(&item).await;
    team.says("Ada", "Done.").await;
    team.until("over", |team| team.turns()[1] == ["Ada:stopped"])
        .await;
    team.passes().await;
    assert_eq!(team.questions("Ada").len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_leader_leaves_to_the_owner_never_comes_back_to_it() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let bo = team.home("Bo").await;
    let item = team.wonders(&bo, "Launch").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "The owner's: I would take the new way.")
        .await;
    assert_eq!(team.item(&item).status, "needs_you");
    // Reworded, or withdrawn and asked anew: it is with the owner.
    team.asks_on(&bo, &item, "Launch, in other words?").await;
    team.brings(&["Launch"]).await;
    team.closes(&bo, &item, "withdraw", "Unclear.").await;
    team.asks_on(&bo, &item, "Launch, once more?").await;
    team.brings(&["Launch"]).await;
    // Once the owner answered there, a new question is a new one.
    team.owner_answers(&item).await;
    team.asks_on(&bo, &item, "And the name?").await;
    team.brings(&["Launch", "Launch"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relaunch_brings_no_question_again_and_no_old_one() {
    let root = Scratch::new();
    let files: Files = kept_files(&root);
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let bo = team.home("Bo").await;
    team.wonders(&bo, "Parser").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "The owner's.").await;
    team.brings(&["Parser"]).await;
    let Team {
        control,
        chats,
        room,
        ids,
        ..
    } = team;
    let weak = Arc::downgrade(&control.0);
    control.host.port().close();
    drop(control);
    for _ in 0..2_000 {
        if weak.upgrade().is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    let (control, asked) = rig_files(
        world(&chats),
        Caps::default(),
        &files,
        bots_main(Mails::default(), fake(&chats)),
    );
    let team = Team {
        control,
        asked,
        chats,
        version: AtomicU64::new(1),
        room,
        ids,
        turn: AtomicU64::new(9),
    };
    team.brings(&["Parser"]).await;
    // A group from before this: what already waits there is not brought all at once.
    team.wonders(&bo, "Old").await;
    team.control.rooms().change(&team.room, |room| {
        room.messages.clear();
        room.reviews.clear();
    });
    team.control.review_questions();
    team.brings(&[]).await;
    team.wonders(&bo, "New").await;
    team.brings(&["New"]).await;
}

impl Three {
    /// Mac reads both hosts' feeds, as a paired computer does.
    async fn follow(&self) {
        self.mac.follows("Mac", "Mini", &self.mini).await;
        self.mac.follows("Mac", "Desk", &self.desk).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_members_question_goes_to_a_leader_on_another_computer_and_back() {
    let mut three = Three::new().await;
    let uma = three.desk.home("Uma").await;
    three.follow().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (mac, desk) = (&three.mac, &three.desk);
    let item = desk.wonders(&uma, "Parser").await;
    three.follow().await;
    let question = desk.item(&item).question.unwrap().id;
    let (_, told) = three.asked("Rex").await;
    for part in [
        "Uma: needs_you #1 “Parser”",
        "- New way (recommended)",
        "Answer @Uma with item #1",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    three.answer("Rex", "@Uma item #1: the new way.").await;
    let (chat, told) = three.asked("Uma").await;
    assert!(told.contains(&format!("self_decide (item 1, question {question}")));
    desk.change_chat(&chat, |chat| chat.busy = true);
    desk.closes(&chat, &item, "self_decide", "Rex: the new way.")
        .await;
    desk.answers(&chat, "Going on.").await;
    assert_eq!(desk.item(&item).status, "working");
    assert!(desk.mailed(&tab_id(&uma)).is_empty());
    // A copy read anew, whole or by its changes, brings nothing again.
    mac.goes_offline("Desk");
    three.follow().await;
    three.hear();
    mac.until("over", |mac| mac.record().open_turns(None).next().is_none())
        .await;
    mac.brings(&["Parser"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_waits_for_a_leaders_computer_and_goes_only_while_it_is_open() {
    let mut three = Three::new().await;
    let uma = three.desk.home("Uma").await;
    three.follow().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (mac, mini, desk) = (&three.mac, &three.mini, &three.desk);
    mac.goes_offline("Mini");
    let answered = desk.wonders(&uma, "Answered").await;
    desk.wonders(&uma, "Waiting").await;
    mac.follows("Mac", "Desk", desk).await;
    mac.brings(&[]).await;
    // The owner answers one while Desk is away. Its link is up before its items were read again: nothing goes by the
    // old copy.
    mac.goes_offline("Desk");
    desk.owner_answers(&answered).await;
    mac.follows("Mac", "Mini", mini).await;
    let up = json!({ "device": "Desk", "name": "Desk", "online": true });
    mac.control.bots_remote(&up);
    mac.brings(&[]).await;
    mac.follows("Mac", "Desk", desk).await;
    mac.brings(&["Waiting"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_and_paired_bots_lead_each_other() {
    let roots = [Scratch::new(), Scratch::new()];
    let link = paired::Link::default();
    let mut mini = paired::computer(&roots[0], &link, "Mini", &["Rex"]).await;
    let desk = paired::computer(&roots[1], &link, "Desk", &["Uma"]).await;
    let (rex, uma) = (mini.home("Rex").await, desk.home("Uma").await);
    // An older host's whole items, without a feed.
    mini.hears("Desk", &desk, true);
    desk.hears("Mini", &mini, true);
    mini.group(&["Uma", "Rex"]).await;
    mini.wonders(&rex, "Here").await;
    mini.until("asked there", |mini| {
        mini.reviews() == ["Here"] && mini.turns_delivered()
    })
    .await;
    let chat = mini.record().threads[&desk.ids["Uma"]].clone();
    assert!(desk.mailed(&tab_id(&chat))[0].contains("Answer @Rex with item #1"));
    desk.answers(&chat, "The owner's.").await;
    mini.until("over", |mini| {
        mini.record().open_turns(None).next().is_none()
    })
    .await;
    // Now Rex leads.
    let lead = format!("bot:{}", mini.ids["Rex"]);
    mini.update(json!({ "replyMode": lead })).await;
    desk.wonders(&uma, "There").await;
    mini.hears("Desk", &desk, true);
    mini.working(&["Rex"], 1).await;
    assert!(mini.questions("Rex")[0].contains("Uma: needs_you #1 “There”"));
    mini.brings(&["Here", "There"]).await;
}
