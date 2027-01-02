//! A fresh service over the same journals. No tab activity or owner post is needed to recover.

use super::*;
use crate::agentctl::journal::rooms::{FILES_FOLDER, RoomTurn, Rooms};
use crate::clock::iso;

const NOW: u64 = 1_790_000_000_000;

struct Launch {
    root: Scratch,
    now: Arc<AtomicU64>,
}

impl Launch {
    fn new() -> Self {
        let root = Scratch::new();
        accounts(&root);
        Self {
            root,
            now: Arc::new(AtomicU64::new(NOW)),
        }
    }

    async fn open(&self, names: &[&str], chats: Chats) -> Team {
        let now = self.now.clone();
        let mut files = kept_files(&self.root);
        files.mail_outbox.as_mut().unwrap().file = Some(self.root.0.join("mail-outbox.json"));
        let (control, asked) = rig_files_at(
            world(&chats),
            Caps::default(),
            &files,
            Arc::new(move || now.load(Ordering::Relaxed) as f64),
            bots_main(Mails::default(), fake(&chats)),
        );
        Team::over(control, asked, chats, names).await
    }

    async fn restart(&self, team: Team, chats: Chats) -> Team {
        let (room, ids) = (team.room.clone(), team.ids.clone());
        Self::retire(team).await;
        Team {
            room,
            ids,
            ..self.open(&[], chats).await
        }
    }

    async fn retire(team: Team) {
        let old = Arc::downgrade(&team.control.0);
        team.control.host.port().close();
        drop(team);
        // A background settle may still hold the old service's writer.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while old.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the old service did not close");
    }
}

impl Team {
    // Run the real native tool against the question's mail. Simulate a crash before the
    // provider could record the tool result or a paired group could read a receipt.
    async fn native_cards(&self, chat: &str) {
        let tab = tab_id(chat);
        let details = self
            .asked
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(method, args)| method == "mail" && args["tabId"] == tab)
            .unwrap()
            .1["details"]
            .clone();
        self.change_chat(chat, |chat| {
            chat.busy = true;
            chat.messages
                .push(json!({"role":"custom","customType":"momo.mail","details":details}));
        });
        for (body, surface) in [("🍑", "first"), ("B", "scene")] {
            self.change_chat(chat, |chat| chat.writes(body));
            let shown = self
                .control
                .run(
                    &tab,
                    "momo_ui",
                    json!({"messages":[ui::card(surface)]}),
                    None,
                )
                .await;
            assert!(!shown.is_error, "{}", shown.text);
        }
    }

    /// Crash after the handoff was saved, before the task that pumps it ran.
    fn saved_handoff(&self, bot: &str, name: &str, at: u64) {
        self.control.rooms().change(&self.room, |room| {
            room.post(RoomMessage {
                author: self.ids["Ada"].clone(),
                name: "Ada".into(),
                at: iso(at),
                text: format!("@{name} check"),
                turns: vec![RoomTurn {
                    bot: bot.into(),
                    name: name.into(),
                    at: iso(at),
                    state: "asked".into(),
                    ..Default::default()
                }],
                ..Default::default()
            });
        });
    }
}

#[tokio::test]
async fn reading_a_good_room_never_loses_a_damaged_neighbor_or_its_files() {
    let launch = Launch::new();
    let root = &launch.root.0;
    let journal = root.join("rooms.json");
    let folder = root.join(FILES_FOLDER).join("lost/upload");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("plan.txt");
    std::fs::write(&file, b"original").unwrap();
    // Keep the original spelling, even for unknown fields and a row with no usable id.
    let damaged = r#"{ "id":"lost", "name":"Lost", "lastSeq":"?", "new":1.00,
        "messages":[{"attachments":[{"path":"lost/upload/plan.txt"}]}] }"#;
    let nameless = r#"{ "id":"", "name":"\u0058" }"#;
    let good = json!({"id":"good","name":"Good","ownerSeen":0,"lastSeq":1,
        "messages":[{"seq":1,"text":"news","author":"bot"}]});
    std::fs::write(&journal, format!("[{damaged},{good},{nameless}]")).unwrap();
    let team = launch.open(&[], Chats::default()).await;
    assert_eq!(team.control.rooms().all().len(), 1);
    team.command(json!({"action":"roomSeen","id":"good","seq":1}))
        .await;
    let team = launch.restart(team, Chats::default()).await;
    assert_eq!(
        team.control.rooms().find("good").unwrap().owner_seen,
        Some(1)
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"original");
    let stored = std::fs::read_to_string(&journal).unwrap();
    assert!(
        stored.contains(damaged) && stored.contains(nameless),
        "{stored}"
    );
    // Once the rows have been repaired the post is usable, and normal collection resumes.
    Launch::retire(team).await;
    std::fs::write(
        &journal,
        stored
            .replace(r#""lastSeq":"?""#, r#""lastSeq":1"#)
            .replace(nameless, r#"{"id":"x","name":"X"}"#),
    )
    .unwrap();
    let mut rooms = Rooms::new(Some(journal));
    assert_eq!(rooms.all().len(), 3);
    let attachment = &rooms.find("lost").unwrap().messages[0].attachments[0];
    assert_eq!(attachment.at(&root.join(FILES_FOLDER)).unwrap(), file);
    assert!(file.exists());
    rooms.remove("lost");
    assert!(!file.exists());
}

#[tokio::test]
async fn an_unreadable_room_list_cannot_be_replaced_by_a_new_group() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    Launch::retire(team).await;
    let file = launch.root.0.join("rooms.json");
    for broken in [b"[{".as_slice(), b"{}", b"[\xff]"] {
        std::fs::write(&file, broken).unwrap();
        let team = launch.open(&[], Chats::default()).await;
        let create = json!({"action":"roomCreate","name":"New","bots":["Ada"]});
        assert!(team.control.bots_command(create).await.is_err());
        assert!(team.control.rooms().all().is_empty());
        Launch::retire(team).await;
        assert_eq!(std::fs::read(&file).unwrap(), broken);
    }
}

#[test]
fn a_rejected_thread_move_cannot_reappear_in_the_next_snapshot_or_save() {
    let root = Scratch::new();
    let file = root.0.join("rooms.json");
    let saved = root.0.join("before.json");
    let before = json!([
        {"id":"a","name":"A","threads":{"bot":"before"}},
        {"id":"b","name":"B","lastSeq":1,"ownerSeen":0}
    ]);
    std::fs::write(&file, before.to_string()).unwrap();
    let mut rooms = Rooms::new(Some(file.clone()));
    let initial = rooms.snapshots();
    // The atomic replacement cannot commit if the destination is a directory.
    std::fs::rename(&file, &saved).unwrap();
    std::fs::create_dir(&file).unwrap();
    let moved = std::collections::HashMap::from([("before".into(), "after".into())]);
    assert!(rooms.move_threads("bot", &moved).is_err());
    std::fs::remove_dir(&file).unwrap();
    std::fs::rename(saved, &file).unwrap();
    assert_eq!(rooms.snapshots()[0].fields, initial[0].fields);
    rooms.change("b", |room| room.read_to(1));
    let rooms = Rooms::new(Some(file));
    assert_eq!(rooms.find("a").unwrap().threads["bot"], "before");
    assert_eq!(rooms.find("b").unwrap().owner_seen, Some(1));
}

#[test]
fn a_partial_journal_keeps_unreadable_rows_through_all_writers_and_defers_file_removal() {
    use std::collections::HashMap;

    let root = Scratch::new();
    let journal = root.0.join("rooms.json");
    let folder = root.0.join(FILES_FOLDER).join("good/u");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("kept");
    std::fs::write(&file, b"kept").unwrap();
    let damaged = r#"{"id":"broken","name":"Also","members":false, "messages":[
        {"attachments":[{"path":"good/u/kept"}]}]}"#;
    let good = json!({"id":"good","name":"Good","members":["a","b"],"threads":{"a":"old"},
        "messages":[{"attachments":[{"path":"good/u/kept"}]}]});
    std::fs::write(&journal, format!("[{good},{damaged}]")).unwrap();
    let check = || {
        assert!(std::fs::read_to_string(&journal).unwrap().contains(damaged));
        assert_eq!(std::fs::read(&file).unwrap(), b"kept");
    };
    let mut rooms = Rooms::new(Some(journal.clone()));
    rooms
        .move_threads("a", &HashMap::from([("old".into(), "new".into())]))
        .unwrap();
    check();
    rooms.remove_bot("b");
    check();
    rooms.add(RoomRecord {
        id: "added".into(),
        name: "Added".into(),
        ..Default::default()
    });
    check();
    let mut rooms = Rooms::new(Some(journal.clone()));
    let good = rooms.find("good").unwrap();
    assert_eq!(good.threads["a"], "new");
    assert_eq!(good.members, ["a"]);
    rooms.change("good", |room| room.messages.clear());
    check();
    rooms.remove("good");
    check();
    let rooms = Rooms::new(Some(journal.clone()));
    assert_eq!(rooms.all().len(), 1);
    assert!(rooms.find("added").is_some());
    check();
}

#[tokio::test]
async fn a_card_survives_a_local_restart_without_post_text_or_an_open_chat() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    team.native_cards(&team.thread("Ada")).await;
    assert_eq!(
        team.turn_of(1).pending_ui,
        [ui::card("first"), ui::card("scene")]
    );
    let view = team
        .control
        .bots_command(json!({"action":"get"}))
        .await
        .unwrap();
    assert!(
        view["rooms"][0]["messages"][0]["turns"][0]
            .get("pendingUi")
            .is_none()
    );
    assert!(
        view["rooms"][0]["messages"][0]["turns"][0]
            .get("pendingLayout")
            .is_none()
    );
    let team = launch.restart(team, Chats::default()).await;
    team.settles().await;
    assert_eq!(team.turn_of(1).state, "replied");
    assert!(team.turn_of(1).pending_ui.is_empty());
    assert!(team.turn_of(1).pending_layout.is_empty());
    assert_eq!(
        team.last().ui_messages,
        [ui::card("first"), ui::card("scene")]
    );
    assert_eq!(team.last().text, "🍑\n\nB");
    assert_eq!(team.last().ui_offsets, [2, 5]);
    assert_eq!(team.record().messages.len(), 2);
    assert!(team.questions("Ada").is_empty());
}

#[tokio::test]
async fn a_card_survives_a_paired_restart_before_the_first_poll_or_post() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    let request = json!({"action":"roomAsk", "id":team.ids["Ada"], "room":"room-far",
        "roomName":"Far", "mailId":"far-1", "text":"Show", "chat":null, "whole":true, "collectPosts":true});
    let chat = team.far(request).await["chat"].as_str().unwrap().to_owned();
    team.native_cards(&chat).await;
    let team = launch.restart(team, Chats::default()).await;
    let done = team.far_state("far-1").await;
    assert_eq!(done["over"], true);
    assert_eq!(done["state"], "passed");
    assert_eq!(
        done["uiMessages"],
        json!([ui::card("first"), ui::card("scene")])
    );
    assert_eq!(done["text"], "🍑\n\nB");
    assert_eq!(done["uiOffsets"], json!([2, 5]));
    let team = launch.restart(team, Chats::default()).await;
    assert_eq!(team.far_state("far-1").await, done);
    assert!(team.mailed(&tab_id(&chat)).is_empty());
}

#[tokio::test]
async fn a_relaunch_reaches_an_unrestored_room_chat_with_the_original_mail_once() {
    let launch = Launch::new();
    let team = launch.open(&["Ada", "Bo"], Chats::default()).await;
    team.update(json!({"replyMode":"mentions"})).await;
    team.post("@Bo check").await;
    team.until("the chat took the mail", Team::turns_delivered)
        .await;
    let chat = team.thread("Bo");
    let mail = team.mail(1, &team.ids["Bo"]);
    assert!(team.kept(&mail));
    let original = team.questions("Bo");
    let team = launch.restart(team, Chats::default()).await;
    team.control.schedule_rooms_settle();
    team.until("startup took the original mail", |t| {
        !t.questions("Bo").is_empty()
    })
    .await;
    team.settles().await;
    assert_eq!(team.questions("Bo"), original);
    assert_eq!(team.thread("Bo"), chat);
    let calls = team.asked.lock().unwrap();
    let sent: Vec<_> = calls
        .iter()
        .filter(|(method, _)| method == "mail")
        .collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["details"]["id"], mail);
}

#[tokio::test]
async fn a_second_restart_without_a_run_fails_instead_of_waking_the_same_chat_again() {
    let launch = Launch::new();
    let chats = Chats::default();
    let team = launch.open(&["Ada"], chats.clone()).await;
    team.post("Check this").await;
    team.until("accepted", Team::turns_delivered).await;
    let mail = team.mail(1, &team.ids["Ada"]);
    let team = launch.restart(team, chats.clone()).await;
    team.control.redeliver_mail_now().await;
    assert_eq!(team.questions("Ada").len(), 1);
    assert!(team.kept(&mail));
    let team = launch.restart(team, chats).await;
    team.settles().await;
    assert!(team.questions("Ada").is_empty());
    launch.now.fetch_add(61_000, Ordering::Relaxed);
    team.control.settle_rooms().await;
    assert_eq!(team.turn_of(1).state, "failed");
    assert!(!team.kept(&mail));
}

#[tokio::test]
async fn only_recent_unanswered_handoffs_run_after_a_relaunch() {
    let launch = Launch::new();
    let team = launch.open(&["Ada", "Bo"], Chats::default()).await;
    team.update(json!({"replyMode":"mentions"})).await;
    let bo = &team.ids["Bo"];
    team.saved_handoff(bo, "Bo", NOW - 86_400_000);
    for _ in 0..5 {
        team.saved_handoff(bo, "Bo", NOW);
    }
    team.saved_handoff(bo, "Bo", NOW - 19 * 60_000);
    team.control.rooms().change(&team.room, |room| {
        room.messages[1].turns[0].state = "stopped".into();
        room.messages[2].turns[0].state = "replied".into();
        // The tool's post reached the room before the mail acknowledgement.
        room.messages[3].turns[0].posted = true;
        room.messages[4].root = 0;
        room.messages[5].turns[0].at = "invalid".into();
    });
    let team = launch.restart(team, Chats::default()).await;
    team.settles().await;
    team.until("recent handoff", |t| t.turn_of(7).delivered)
        .await;
    assert_eq!(team.turn_of(1).state, "failed");
    assert_eq!(team.turn_of(2).state, "stopped");
    assert_eq!(team.turn_of(3).state, "replied");
    assert_eq!(team.turn_of(4).state, "replied");
    assert_eq!(team.turn_of(5).state, "stopped");
    assert_eq!(team.turn_of(6).state, "failed");
    assert_eq!(team.questions("Bo").len(), 1);
}

#[tokio::test]
async fn an_acknowledged_mail_that_never_started_a_turn_has_a_deadline() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    team.post("check").await;
    team.until("accepted", Team::turns_delivered).await;
    team.show();
    launch.now.fetch_add(61_000, Ordering::Relaxed);
    team.control.settle_rooms().await;
    assert_eq!(team.turn_of(1).state, "failed");
    assert!(team.turn_of(1).error.is_some());
}

#[tokio::test]
async fn an_online_host_that_never_reports_a_turn_cannot_block_its_next_question() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    team.rex(&["Ada", "Rex"]).await;
    team.host_says(1, json!({}));
    team.host_says(2, json!({"over":true, "state":"passed"}));
    team.post("@Rex one").await;
    team.post("@Rex two").await;
    team.until("unanswered status", |t| {
        t.asked_there("roomAskState").len() >= 2
    })
    .await;
    assert_eq!(team.asked_there("roomAsk").len(), 1);
    launch.now.fetch_add(61_000, Ordering::Relaxed);
    team.until("second question ended", |t| !t.turn_of(2).open())
        .await;
    assert_eq!(team.turn_of(1).state, "failed");
    assert!(team.turn_of(1).error.is_some());
    assert_eq!(team.turn_of(2).state, "passed");
    assert_eq!(team.asked_there("roomAsk").len(), 2);
}

#[tokio::test]
async fn a_restored_handoff_waits_for_the_paired_host_and_goes_once_on_reconnect() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    team.rex(&["Ada", "Rex"]).await;
    team.saved_handoff("bot-rex", "Rex", NOW);
    let team = launch.restart(team, Chats::default()).await;
    team.settles().await;
    assert!(team.turn_of(1).open());
    assert!(team.asked_there("roomAsk").is_empty());
    team.host_says(1, json!({"over":false}));
    for _ in 0..2 {
        team.control
            .bots_remote(&json!({"device":"dev-a","name":"Mini","online":true}));
    }
    team.until("delivered on reconnect", Team::turns_delivered)
        .await;
    team.settles().await;
    assert_eq!(team.asked_there("roomAsk").len(), 1);
    let mail = team.mail(1, "bot-rex");
    team.rex_posts("Checked", "r", json!({"mailId":mail})).await;
    team.host_says(1, json!({"over":true,"state":"passed"}));
    team.until("answered", |t| t.turn_of(1).state == "replied")
        .await;
}

#[tokio::test]
async fn stopping_a_remote_queue_before_reconnect_survives_a_second_relaunch() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    team.rex(&["Ada", "Rex"]).await;
    team.saved_handoff("bot-rex", "Rex", NOW);
    let team = launch.restart(team, Chats::default()).await;
    team.settles().await;
    team.command(json!({"action":"roomStop", "id":team.room}))
        .await;
    let team = launch.restart(team, Chats::default()).await;
    team.control
        .bots_remote(&json!({"device":"dev-a","name":"Mini","online":true}));
    team.settles().await;
    assert_eq!(team.turn_of(1).state, "stopped");
    assert!(team.asked_there("roomAsk").is_empty());
    assert!(team.asked_there("roomAskState").is_empty());
}

#[tokio::test]
async fn retirement_during_room_ask_keeps_the_unconfirmed_question_for_a_status_read() {
    let launch = Launch::new();
    let chats = Chats::default();
    let release = Arc::new(tokio::sync::Notify::new());
    let held = release.clone();
    let away = move |method: &str, args: &Value| -> Option<Away> {
        if method != "botsCommand" || args["request"]["action"] != "roomAsk" {
            return None;
        }
        let hold = held.clone();
        Some(Box::pin(async move {
            hold.notified().await;
            Ok(json!({"asked":true}))
        }))
    };
    let (control, asked) = rig_away(
        world(&chats),
        Caps::default(),
        &kept_files(&launch.root),
        Arc::new(|| NOW as f64),
        bots_main(Mails::default(), fake(&chats)),
        away,
    );
    let team = Team::over(control, asked, chats, &["Ada"]).await;
    team.rex(&["Ada", "Rex"]).await;
    team.post("@Rex check").await;
    team.until("outbound ask", |t| !t.asked_there("roomAsk").is_empty())
        .await;
    let team = launch.restart(team, Chats::default()).await;
    release.notify_one();
    team.settles().await;
    assert!(team.turn_of(1).open());
    team.host_says(
        1,
        json!({"over":true, "state":"passed", "chat":"rex-chat",
        "posts":[{"id":"r1", "text":"Recovered"}]}),
    );
    team.control
        .bots_remote(&json!({"device":"dev-a","name":"Mini","online":true}));
    team.until("reply recovered", |t| !t.turn_of(1).open())
        .await;
    assert_eq!(team.turn_of(1).state, "replied");
    assert_eq!(team.last().text, "Recovered");
    assert!(team.asked_there("roomAsk").is_empty());
    assert_eq!(
        team.asked_there("roomAskState")[0]["mailId"],
        team.mail(1, "bot-rex")
    );
}

#[tokio::test]
async fn a_paired_host_relaunch_keeps_the_route_and_only_the_owner_can_resume_it() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    let request = json!({"action":"roomAsk", "id":team.ids["Ada"], "room":"room-far",
        "roomName":"Far", "mailId":"far-1", "text":"Check", "chat":null, "whole":true, "collectPosts":true});
    let chat = team.far(request).await["chat"].as_str().unwrap().to_owned();
    let chats = team.chats.clone();
    let team = launch.restart(team, chats).await;
    team.control.redeliver_mail_now().await;
    assert!(team.mailed(&tab_id(&chat)).is_empty());
    let state =
        json!({"action":"roomAskState","id":team.ids["Ada"],"room":"room-far","mailId":"far-1"});
    let other = team
        .control
        .bots_from(state.clone(), "other", "Other", None)
        .await;
    assert!(other.is_err());
    assert!(team.mailed(&tab_id(&chat)).is_empty());
    let answer = team.far(state).await;
    assert_eq!(answer["over"], false);
    assert_eq!(answer["chat"], chat);
    team.until("restored question", |t| {
        !t.mailed(&tab_id(&chat)).is_empty()
    })
    .await;
    team.change_chat(&chat, |chat| {
        chat.busy = true;
        chat.last = json!({"id":42, "stopReason":"stop", "reply":"an earlier question"});
    });
    let chats = team.chats.clone();
    let team = launch.restart(team, chats).await;
    assert_eq!(team.far_state("far-1").await["over"], false);
    assert!(team.mailed(&tab_id(&chat)).is_empty());
    team.change_chat(&chat, |chat| {
        chat.question("far-1");
        chat.writes("A");
        chat.shows(ui::card("scene"));
        chat.writes("B");
        chat.shows(ui::card("other"));
    });
    team.tool(
        &chat,
        json!({"action":"post","room":"room-far","text":"Done"}),
    )
    .await;
    let again = team.far_state("far-1").await;
    assert_eq!(again["posts"][0]["text"], "A\n\nB\n\nDone");
    assert_eq!(
        again["posts"][0]["uiMessages"],
        json!([ui::card("scene"), ui::card("other")])
    );
    assert_eq!(again["posts"][0]["uiOffsets"], json!([1, 4]));
    {
        let calls = team.asked.lock().unwrap();
        let (_, send) = calls
            .iter()
            .find(|(method, _)| method == "botsRoomPostTo")
            .unwrap();
        assert_eq!(send["post"]["id"], again["posts"][0]["id"]);
        assert_eq!(send["post"]["uiMessages"], again["posts"][0]["uiMessages"]);
        assert_eq!(send["post"]["uiOffsets"], again["posts"][0]["uiOffsets"]);
    }
    // A restart between the notice and the receipt must not erase the post or run a second turn.
    let team = launch.restart(team, Chats::default()).await;
    let done = team.far_state("far-1").await;
    assert_eq!(done["over"], true);
    assert_eq!(done["posts"], again["posts"]);
    assert!(team.mailed(&tab_id(&chat)).is_empty());
    let received = team
        .far(json!({"action":"roomAskState","id":team.ids["Ada"],
        "room":"room-far","mailId":"far-1","received":[done["posts"][0]["id"]]}))
        .await;
    assert_eq!(received["state"], "passed");
    assert_eq!(received["uiMessages"], again["posts"][0]["uiMessages"]);
    assert_eq!(received["uiOffsets"], again["posts"][0]["uiOffsets"]);
    assert_eq!(received["text"], again["posts"][0]["text"]);
    assert!(received["posts"].is_null());
    assert_eq!(team.far_state("far-1").await, received);
}

#[tokio::test]
async fn a_paired_hosts_stop_receipt_survives_a_restart_and_a_repeat_of_the_same_mail() {
    let launch = Launch::new();
    let chats = Chats::default();
    let team = launch.open(&["Ada"], chats.clone()).await;
    let ask = json!({"action":"roomAsk", "id":team.ids["Ada"], "room":"room-far",
        "roomName":"Far", "mailId":"far-1", "text":"Check", "chat":null, "whole":true});
    let answer = team.far(ask.clone()).await;
    let chat = answer["chat"].as_str().unwrap();
    team.change_chat(chat, |row| row.busy = true);
    team.far_stops("far-1").await;
    team.change_chat(chat, |row| row.busy = false);
    assert!(!team.kept("far-1"));
    let team = launch.restart(team, chats).await;
    assert_eq!(team.far(ask).await, answer);
    assert_eq!(team.far_state("far-1").await["state"], "stopped");
    team.settles().await;
    assert!(team.mailed(&tab_id(chat)).is_empty());
    assert!(!team.kept("far-1"));
}

#[tokio::test]
async fn a_sleeping_paired_chat_waits_for_the_owner_after_a_disconnect() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    let ask = |id: &str, chat: Value| {
        team.far(
            json!({"action":"roomAsk","id":team.ids["Ada"],"room":"room-far",
            "roomName":"Far","mailId":id,"text":"Check","chat":chat,"whole":chat.is_null(),
            "collectPosts":true}),
        )
    };
    let first = ask("far-1", Value::Null).await;
    let chat = first["chat"].as_str().unwrap();
    team.change_chat(chat, |row| row.last = json!({"id":1, "stopReason":"stop"}));
    assert_eq!(team.far_state("far-1").await["state"], "passed");
    for id in ["far-2", "far-3"] {
        team.change_chat(chat, |row| row.asleep = true);
        assert_eq!(ask(id, json!(chat)).await["asked"], true);
        assert!(team.kept(id));
        team.change_chat(chat, |row| row.asleep = false);
        team.control.redeliver_mail_now().await;
        assert_eq!(team.mailed(&tab_id(chat)).len(), 1);
        // A check for a review whose item has not been heard from cannot start work either.
        team.far(json!({"action":"roomAskState","id":team.ids["Ada"],
            "room":"room-far","mailId":id,"observeOnly":true}))
            .await;
        assert_eq!(team.mailed(&tab_id(chat)).len(), 1);
        if id == "far-2" {
            team.far_stops(id).await;
            assert!(!team.kept(id));
            assert_eq!(team.far_state(id).await["state"], "stopped");
        }
    }
    assert_eq!(team.far_state("far-3").await["over"], false);
    assert_eq!(team.mailed(&tab_id(chat)).len(), 2);
    assert_eq!(team.far_state("far-3").await["over"], false);
    assert_eq!(team.mailed(&tab_id(chat)).len(), 2);
}

#[tokio::test]
async fn a_lost_ask_receipt_checks_the_host_before_retrying_once_or_taking_its_reply() {
    for received_on in [Some(1), Some(2), None] {
        let launch = Launch::new();
        let chats = Chats::default();
        let sent = AtomicU64::new(0);
        let away = move |method: &str, args: &Value| -> Option<Away> {
            if method != "botsCommand" {
                return None;
            }
            let request = &args["request"];
            match request["action"].as_str()? {
                "roomAsk" => {
                    let first = sent.fetch_add(1, Ordering::Relaxed) == 0;
                    Some(Box::pin(async move {
                        if first {
                            Err("[remote_offline] Lost the link".into())
                        } else if received_on != Some(2) {
                            Err("[quota_duplicate] Already reserved".into())
                        } else {
                            Ok(json!({"asked":true,"chat":"rex-chat"}))
                        }
                    }))
                }
                "roomAskState" => {
                    let missing = received_on.is_none_or(|at| sent.load(Ordering::Relaxed) < at);
                    Some(Box::pin(async move {
                        if missing {
                            Ok(json!({"over":true,"state":"failed","missing":true}))
                        } else {
                            Ok(json!({"over":true,"state":"passed","chat":"rex-chat",
                                "posts":[{"id":"rex-reply","text":"Done"}]}))
                        }
                    }))
                }
                _ => None,
            }
        };
        let (control, asked) = rig_away(
            world(&chats),
            Caps::default(),
            &kept_files(&launch.root),
            system_clock(),
            bots_main(Mails::default(), fake(&chats)),
            away,
        );
        let team = Team::over(control, asked, chats, &["Ada"]).await;
        team.rex(&["Ada", "Rex"]).await;
        team.post("@Rex check").await;
        team.until("first ask", |t| !t.asked_there("roomAsk").is_empty())
            .await;
        team.until("receipt or failure", |t| !t.turn_of(1).open())
            .await;
        let asks = team.asked_there("roomAsk");
        assert_eq!(asks.len(), if received_on == Some(1) { 1 } else { 2 });
        let mail = team.mail(1, "bot-rex");
        assert!(asks.iter().all(|ask| ask["mailId"] == mail));
        if received_on.is_none() {
            // Even a duplicate quota reservation with no matching turn cannot cause a third send.
            assert_eq!(team.turn_of(1).state, "failed");
            assert!(team.turn_of(1).error.is_some());
            assert!(!team.record().seen.contains_key("bot-rex"));
            continue;
        }
        assert_eq!(team.turn_of(1).state, "replied");
        assert_eq!(team.record().threads["bot-rex"], "rex-chat");
        // The original one-way event arrives after the recovered reply.
        team.rex_posts("Done", "rex-reply", json!({"mailId":mail}))
            .await;
        assert_eq!(team.record().messages.len(), 2);
        assert_eq!(team.last().text, "Done");
    }
}

#[tokio::test]
async fn a_relaunch_never_redelivers_a_posted_or_stopped_question() {
    let launch = Launch::new();
    let team = launch.open(&["Ada", "Bo"], Chats::default()).await;
    team.update(json!({"replyMode":"mentions"})).await;
    team.post("@all check").await;
    team.until("both took it", Team::turns_delivered).await;
    team.working(&["Ada", "Bo"], 1).await;
    team.tool(
        &team.thread("Ada"),
        json!({"action":"post","room":"Team","text":"Done"}),
    )
    .await;
    team.command(json!({"action":"roomStop","id":team.room,"bot":team.ids["Bo"]}))
        .await;
    let chats = team.chats.clone();
    for chat in chats.lock().unwrap().values_mut() {
        chat.busy = false;
    }
    let team = launch.restart(team, chats).await;
    team.settles().await;
    assert_eq!(team.turns()[0], ["Ada:replied", "Bo:stopped"]);
    assert!(team.questions("Ada").is_empty() && team.questions("Bo").is_empty());
    assert_eq!(team.record().messages.len(), 2);
}

#[tokio::test]
async fn a_handoff_between_two_cores_recovers_the_post_lost_while_their_link_was_down() {
    let (here, there) = (Scratch::new(), Scratch::new());
    let link = paired::Link::default();
    let mut mac = paired::computer(&here, &link, "Mac", &["Ada"]).await;
    let mini = paired::computer(&there, &link, "Mini", &["Rex"]).await;
    mac.hears("Mini", &mini, true);
    mac.group(&["Ada", "Rex"]).await;
    mac.update(json!({"replyMode":"mentions"})).await;
    mac.post("@Ada check").await;
    mac.until("Ada took the question", Team::turns_delivered)
        .await;
    mac.working(&["Ada"], 1).await;
    mac.says("Ada", "@Rex can you confirm?").await;
    mac.until("Rex took the handoff", |t| {
        t.last().seq == 2 && t.turns_delivered()
    })
    .await;
    let chat = mac.record().threads[&mini.ids["Rex"]].clone();
    assert_eq!(mini.mailed(&tab_id(&chat)).len(), 1);
    // A successful enqueue is no guarantee the one-way roomPost reaches the other end.
    link.lock().unwrap().clear();
    mac.hears("Mini", &mini, false);
    mini.change_chat(&chat, |chat| {
        chat.question(&mac.mail(2, &mini.ids["Rex"]));
        chat.shows(ui::card("scene"));
    });
    mini.answers(&chat, "@Ada confirmed").await;
    assert_eq!(mac.record().messages.len(), 2);
    let ids = mini.ids.clone();
    Launch::retire(mini).await;
    let mini = Team {
        ids,
        ..paired::computer(&there, &link, "Mini", &[]).await
    };
    link.lock().unwrap().insert("Mac", mac.control.clone());
    mac.hears("Mini", &mini, true);
    mac.until("the status read settled Rex", |t| !t.turn_of(2).open())
        .await;
    assert_eq!(mac.turn_of(2).state, "replied");
    assert_eq!(mac.last().text, "@Ada confirmed");
    assert_eq!(mac.last().ui_messages, [ui::card("scene")]);
    assert_eq!(mac.asked_last(), ["Ada"]);
    mac.working(&["Ada"], 2).await;
    mac.says("Ada", "Thanks").await;
    assert_eq!(mac.asked_there("roomAsk").len(), 1);
    assert!(mini.mailed(&tab_id(&chat)).is_empty());
    link.lock().unwrap().clear();
    mac.control.host.port().close();
    mini.control.host.port().close();
}

#[tokio::test]
async fn a_restored_active_turn_can_finish_with_a_handoff_after_its_owner_post() {
    let launch = Launch::new();
    let team = launch
        .open(&["스풋게임즈", "RNGAN"], Chats::default())
        .await;
    team.post("@스풋게임즈 확인해 주세요.").await;
    team.working(&["스풋게임즈"], 1).await;
    let answer = "첫 점검을 마쳤습니다.";
    let task = "@RNGAN 남은 항목을 확인해 주세요.";
    team.change("스풋게임즈", |chat| {
        chat.question(&team.mail(1, &team.ids["스풋게임즈"]));
        chat.shows(ui::card("scene"));
    });
    team.tool(
        &team.thread("스풋게임즈"),
        json!({"action":"post", "room":team.room, "text":answer}),
    )
    .await;
    let chats = team.chats.clone();
    let team = launch.restart(team, chats).await;
    team.control.settle_rooms().await;
    assert!(team.turn_of(1).open());
    assert_eq!(team.last().ui_messages, [ui::card("scene")]);
    team.says("스풋게임즈", task).await;
    let room = team.record();
    assert_eq!(room.messages.len(), 3);
    assert_eq!(room.messages[1].text, answer);
    assert_eq!(room.messages[2].text, task);
    assert_eq!(room.messages[1].ui_messages, [ui::card("scene")]);
    assert!(room.messages[2].ui_messages.is_empty());
    assert_eq!(team.asked_last(), ["RNGAN"]);
    team.working(&["RNGAN"], 1).await;
    assert_eq!(team.questions("RNGAN").len(), 1);
    assert!(team.questions("스풋게임즈").is_empty());
}

#[tokio::test]
async fn an_answer_already_running_after_a_relaunch_is_observed_without_waking_it() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    team.post("check").await;
    team.until("accepted", Team::turns_delivered).await;
    team.working(&["Ada"], 1).await;
    let chats = team.chats.clone();
    let team = launch.restart(team, chats).await;
    team.settles().await;
    assert!(team.questions("Ada").is_empty());
    assert!(team.turn_of(1).open());
    team.says("Ada", "All done").await;
    assert_eq!(team.turn_of(1).state, "replied");
    assert_eq!(team.last().text, "All done");
}

#[tokio::test]
async fn a_relaunch_keeps_the_owners_place_and_the_reports_that_went_in_together() {
    let launch = Launch::new();
    let team = launch.open(&["Ada", "Bo"], Chats::default()).await;
    team.post("Start").await;
    team.working(&["Ada"], 1).await;
    let home = team.home("Bo").await;
    for text in ["B-one", "B-two", "B-three"] {
        let text = format!("{text}\nResult: ok");
        let args = json!({ "action": "post", "room": "Team", "text": text });
        team.tool(&home, args).await;
    }
    team.says("Ada", "Started.").await;
    team.working(&["Ada"], 2).await;
    team.until("taken", |team| team.record().messages[1].turns[0].delivered)
        .await;
    // The owner posts while the leader reads them, and Momo restarts.
    team.post("Owner now?").await;
    let head = team.record().messages[1].seq;
    let chats = team.chats.clone();
    let team = launch.restart(team, chats).await;
    let brought = |team: &Team| -> Vec<Option<u64>> {
        let room = team.record();
        let turns = room.messages.iter().skip(1).take(3);
        turns.map(|post| post.turns[0].carried_by).collect()
    };
    assert_eq!(brought(&team), [None, Some(head), Some(head)]);
    team.settles().await;
    assert!(
        team.questions("Ada")
            .iter()
            .all(|told| !told.contains("Owner now?"))
    );
    team.says("Ada", "Noted, all three.").await;
    assert_eq!(
        team.turns()[1..4],
        [["Ada:replied"], ["Ada:replied"], ["Ada:replied"]]
    );
    team.until("the owner's", |team| {
        team.questions("Ada")
            .iter()
            .any(|told| told.contains("Owner now?"))
    })
    .await;
    team.change("Ada", |chat| chat.busy = true);
    team.show();
    team.says("Ada", "Here.").await;
    team.settles().await;
    assert!(team.is_quiet());
    let asked = team.questions("Ada");
    let told: Vec<_> = asked.iter().filter(|told| told.contains("B-two")).collect();
    assert!(told.len() <= 1, "{told:?}");
}

#[tokio::test]
async fn a_missing_worker_resumes_in_its_own_group_even_without_home() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    team.post("Check the package").await;
    team.working(&["Ada"], 1).await;
    team.until("delivery", Team::turns_delivered).await;
    let chat = team.thread("Ada");
    let result = team
        .control
        .run(
            &tab_id(&chat),
            "momo_item",
            json!({"action":"add","title":"Package","status":"working","done_means":"Checked"}),
            None,
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    team.says("Ada", "Checking.").await;
    launch.now.fetch_add(31_000, Ordering::Relaxed);
    team.control.request_plan_check();
    team.control.nudge_planned().await;
    team.working(&["Ada"], 2).await;
    assert!(team.questions("Ada")[1].contains("Resume interrupted work now: #1"));
    team.control.request_plan_check();
    team.control.nudge_planned().await;
    assert_eq!(
        team.record()
            .messages
            .iter()
            .filter(|p| p.turns.iter().any(|turn| turn.followup.is_some()))
            .count(),
        1
    );
    assert!(team.control.bot_named("Ada").unwrap().home.is_none());
    team.says("Ada", "Recovered.").await;
    assert_eq!(team.last().text, "Recovered.");
}

#[tokio::test]
async fn a_queued_followup_keeps_its_private_input_and_receipt_across_a_restart() {
    let launch = Launch::new();
    let chats = Chats::default();
    let team = launch.open(&["Ada"], chats.clone()).await;
    team.post("Start").await;
    team.working(&["Ada"], 1).await;
    team.until("delivery", Team::turns_delivered).await;
    let origin = team
        .control
        .group_origin(&team.thread("Ada"), &team.ids["Ada"])
        .unwrap();
    team.says("Ada", "Checking.").await;
    team.change("Ada", |chat| chat.busy = true);
    team.show();
    assert!(
        team.control
            .group_followup(&origin, "completion", "private report")
            .await
            .unwrap()
    );
    let team = launch.restart(team, chats).await;
    team.change("Ada", |chat| chat.busy = false);
    team.show();
    team.control.settle_rooms().await;
    team.working(&["Ada"], 1).await;
    assert!(team.questions("Ada")[0].contains("private report"));
    team.says("Ada", "Complete.").await;
    assert!(
        team.control
            .group_followup(&origin, "completion", "another attempt")
            .await
            .unwrap()
    );
    assert_eq!(team.last().text, "Complete.");
    assert_eq!(team.questions("Ada").len(), 1);
}

#[tokio::test]
async fn ready_notices_never_mix_titles_from_home_and_the_group() {
    let launch = Launch::new();
    let team = launch.open(&["Ada"], Chats::default()).await;
    let home = team.home("Ada").await;
    team.post("Plan the checks").await;
    team.working(&["Ada"], 1).await;
    team.until("delivery", Team::turns_delivered).await;
    let thread = team.thread("Ada");
    for (chat, title) in [(&home, "Home secret"), (&thread, "Group check")] {
        let result = team
            .control
            .run(
                &tab_id(chat),
                "momo_item",
                json!({"action":"add","title":title,"status":"planned","done_means":"Checked"}),
                None,
            )
            .await;
        assert!(!result.is_error, "{}", result.text);
    }
    team.says("Ada", "Planned.").await;
    team.control.request_plan_check();
    team.control.nudge_planned().await;
    team.working(&["Ada"], 2).await;
    let question = &team.questions("Ada")[1];
    assert!(question.contains("Group check"), "{question}");
    assert!(!question.contains("Home secret"));
    let private = team.mailed(&tab_id(&home)).join("\n");
    assert!(private.contains("Home secret"), "{private}");
    assert!(!private.contains("Group check"));
    team.says("Ada", "NO_REPLY").await;
}
