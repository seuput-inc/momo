mod ownership;

use super::paired::{Link, computer, configured_computer};
use super::*;
use crate::agentctl::journal::rooms::{RoomTransfer, Rooms};
use crate::agentctl::service::paired_item::Step as PeerStep;

const PAIRED_EFFECT: &str = "0123456789abcdef0123456789abcdef";

fn target_receipt(root: &Scratch, token: &Value) -> std::path::PathBuf {
    root.0.join("room-transfers").join(format!(
        "{}.json",
        momo_base::sha256_hex(json!(["from", token]).to_string().as_bytes())
    ))
}

struct Pair {
    win: Team,
    mac: Team,
    link: Link,
    roots: [Scratch; 2],
}

impl Pair {
    async fn new() -> Self {
        let roots = [Scratch::new(), Scratch::new()];
        let link = Link::default();
        let mut win = computer(&roots[0], &link, "from", &["Ada", "Bo"]).await;
        let mac = computer(&roots[1], &link, "to", &["Ada", "Cy", "Dee"]).await;
        win.follows("from", "to", &mac).await;
        win.group(&[
            &win.ids["Ada"].clone(),
            &win.ids["Bo"].clone(),
            &mac.ids["Cy"],
        ])
        .await;
        win.control.rooms().change(&win.room, |room| {
            room.post(RoomMessage {
                id: "p1".into(),
                text: "retained".into(),
                author: "owner".into(),
                ..Default::default()
            });
        });
        mac.second_group(&["Ada", "Dee"]);
        win.follows("from", "to", &mac).await;
        mac.follows("to", "from", &win).await;
        Self {
            win,
            mac,
            link,
            roots,
        }
    }

    fn request(&self) -> Value {
        json!({"action":"roomTransfer","step":"preview","id":self.win.room,"target":"to",
            "mapping":{(self.win.ids["Ada"].clone()):self.mac.ids["Ada"],(self.win.ids["Bo"].clone()):self.win.ids["Bo"],
                (self.mac.ids["Cy"].clone()):self.mac.ids["Cy"]},
            "leader":self.mac.ids["Ada"],"paused":[],"release":["room-two"]})
    }

    async fn confirm(&self) -> Value {
        let mut request = self.request();
        let preview = self
            .win
            .control
            .room_transfer(request.clone())
            .await
            .unwrap();
        assert_eq!(preview["roomTransfer"]["blockers"], json!([]), "{preview}");
        request["step"] = json!("commit");
        request["token"] = preview["roomTransfer"]["token"].clone();
        request
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        self.link.lock().unwrap().clear();
        self.win.control.host.port().close();
        self.mac.control.host.port().close();
    }
}

#[tokio::test]
async fn transfer_skips_a_deleted_member_but_never_a_cached_offline_member() {
    let pair = Pair::new().await;
    let (_, file) = add_attachment(&pair).await;
    let ctl = &pair.win.control;
    ctl.rooms().change(&pair.win.room, |room| {
        room.members.push("former".into());
        room.reply_mode = "bot:former".into();
        room.threads.insert("former".into(), "/old/chat".into());
        room.post(RoomMessage {
            id: "old".into(),
            author: "former".into(),
            text: "historical post".into(),
            ..Default::default()
        });
    });
    pair.mac.follows("to", "from", &pair.win).await;
    let original = pair.win.record();
    let request = pair.confirm().await;
    assert_eq!(pair.win.record(), original);

    let root = Scratch::new();
    let away = computer(&root, &pair.link, "away", &["Sol"]).await;
    let sol = &away.ids["Sol"];
    pair.win.hears("away", &away, true);
    pair.win.goes_offline("away");
    ctl.rooms()
        .change(&pair.win.room, |room| room.members.push(sol.clone()));
    assert!(ctl.room_transfer(request).await.is_err());
    let blocked = ctl.room_transfer(pair.request()).await.unwrap();
    assert_eq!(blocked["roomTransfer"]["token"], "");
    assert!(pair.win.record().members.contains(sol));
    ctl.rooms()
        .change(&pair.win.room, |room| room.drop_member(sol));

    let moved = ctl.room_transfer(pair.confirm().await).await.unwrap();
    assert_eq!(moved["roomTransfer"]["phase"], "moved", "{moved}");
    let rooms = pair.mac.control.rooms();
    let received = rooms.find(&pair.win.room).unwrap();
    assert_eq!(received.members.len(), 3);
    assert!(!received.threads.contains_key("former"));
    assert_eq!(received.messages.last().unwrap().author, "former");
    assert_eq!(received.messages.last().unwrap().text, "historical post");
    assert_eq!(
        std::fs::read(file.at(&rooms.files().unwrap()).unwrap()).unwrap(),
        b"attachment"
    );
}

#[tokio::test]
async fn transfer_requires_explicit_pause_information_even_when_everyone_is_active() {
    let pair = Pair::new().await;
    let ctl = &pair.win.control;
    let idle = ctl
        .room_transfer(json!({"action":"roomTransfer","step":"status"}))
        .await
        .unwrap();
    assert_eq!(idle["roomTransfers"], json!([]));
    for (rows, count) in [(&idle["bots"], 2), (&idle["remote"][0]["bots"], 3)] {
        let bots = rows.as_array().unwrap();
        assert_eq!(bots.len(), count);
        for bot in bots {
            assert_eq!(bot["paused"], false);
        }
    }
    let confirmed = pair.confirm().await;
    let mut missing = pair.request();
    missing.as_object_mut().unwrap().remove("paused");
    assert!(ctl.room_transfer(missing).await.is_err());
    assert!(ctl.room_transfer(confirmed).await.is_err());

    // A retained member has no local counterpart to supply a missing pause flag.
    let mut change = pair.mac.control.bots_share();
    let retained = change["state"]["bots"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|bot| bot["id"] == pair.mac.ids["Cy"])
        .unwrap();
    retained.as_object_mut().unwrap().remove("paused");
    ctl.bots_remote(&json!({"device":"to","name":"to","online":true,"change":change}));
    let blocked = ctl.room_transfer(pair.request()).await.unwrap();
    assert_eq!(blocked["roomTransfer"]["token"], "");
    assert_eq!(
        blocked["roomTransfer"]["blockers"][0],
        "Confirm the current pause state of every paired member."
    );
}

#[tokio::test]
async fn transfer_preview_requires_exact_ids_owner_and_explicit_release() {
    let pair = Pair::new().await;
    let before = pair.win.record();
    let request = pair.request();
    let ctl = &pair.win.control;
    assert!(ctl.bots_command(request.clone()).await.is_err());
    assert!(
        ctl.bots_from(request.clone(), "to", "Mac", None)
            .await
            .is_err()
    );
    assert!(
        ctl.bots_from(
            json!({"action":"roomTransferPeer","version":0}),
            "to",
            "Mac",
            None
        )
        .await
        .is_err()
    );
    for (field, bad) in [
        ("release", json!([])),
        ("leader", json!("Ada")),
        ("mapping", json!({})),
    ] {
        let mut invalid = request.clone();
        invalid[field] = bad;
        let answer = ctl.room_transfer(invalid).await.unwrap();
        assert_eq!(answer["roomTransfer"]["token"], "");
    }
    let mut approved = pair.confirm().await;
    for step in ["stage", "activate"] {
        let forged = json!({"action":"roomTransferPeer", "version":crate::agentctl::journal::ownership::VERSION, "token":approved["token"],
            "step":step, "digest":"0".repeat(64), "expected":"0".repeat(64)});
        assert!(
            pair.mac
                .control
                .bots_from(forged, "from", "source", None)
                .await
                .is_err()
        );
    }
    approved["release"] = json!([]);
    assert!(ctl.room_transfer(approved).await.is_err());
    let stale = pair.confirm().await;
    ctl.rooms()
        .change(&pair.win.room, |room| room.name = "changed".into());
    assert!(ctl.room_transfer(stale).await.is_err());
    assert_eq!(pair.win.record().messages, before.messages);
    assert_eq!(pair.mac.control.rooms().all().len(), 1);
    for root in &pair.roots {
        assert!(!root.0.join("room-transfers").exists());
    }
}

impl Pair {
    async fn release(&mut self, source: bool) {
        let (team, other, id) = if source {
            (&mut self.win, &self.mac, "from")
        } else {
            (&mut self.mac, &self.win, "to")
        };
        self.link.lock().unwrap().remove(id);
        let previous = std::mem::replace(&mut team.control, other.control.clone());
        let old = Arc::downgrade(&previous.0);
        previous.host.port().close();
        drop(previous);
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while old.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("release previous bot service");
    }

    /// Reopen from the original files with a link that can lose a request *or* just its reply.
    async fn reopen_source(&mut self, cut: &str) {
        let cut = cut.to_owned();
        let asks = AtomicU64::new(0);
        self.release(true).await;
        let link = self.link.clone();
        let chats = Chats::default();
        let away = move |method: &str, args: &Value| -> Option<Away> {
            if cut == "active-worker"
                && args["tabId"] == "live-worker"
                && matches!(method, "command" | "release")
            {
                let source = link.lock().unwrap().get("from").cloned()?;
                let mut state = world(&Chats::default());
                let (version, result) = if method == "command" {
                    assert_eq!(args["command"]["type"], "abort");
                    state["tabs"].as_array_mut().unwrap().push(tab("live-worker",json!({
                        "sessionPath":"original-worker","agentWorker":true,"webEdits":"clean",
                        "lastRun":{"stopReason":"aborted","id":4},"closeTurn":{"pool":1,"entry":1,"turn":4}
                    })));
                    (10000, json!({"success":true}))
                } else {
                    assert_eq!(args["expectedTurn"]["turn"], 4);
                    (10001, json!(true))
                };
                crate::ports::apply_state(source.host.port(), version, &state.to_string()).unwrap();
                return Some(Box::pin(async move { Ok(result) }));
            }
            if method == "peerRequestOverride" && args["method"] == "host.item.worktree" {
                let target = link.lock().unwrap().get("to").cloned()?;
                let tab = format!("item-{PAIRED_EFFECT}");
                assert_eq!(args["device"], "mini");
                assert_eq!(args["params"], json!({"itemTab":tab,"discard":true}));
                let result = match cut.as_str() {
                    "rollback-blocked" => Err("[remote_blocked] still open".into()),
                    "rollback-kept" => Ok(json!("kept")),
                    "legacy-missing" => Err("No such peer receipt.".into()),
                    _ => target
                        .peer_receipt("from", &tab, PeerStep::Abort { closed: true })
                        .map(|tree| {
                            assert!(tree.is_null());
                            json!(true)
                        })
                        .map_err(|error| error.message()),
                };
                return Some(Box::pin(async move { result }));
            }
            if method != "botsCommand" {
                return None;
            }
            let target = link.lock().unwrap().get("to").cloned()?;
            let request = args["request"].clone();
            let cut = cut.clone();
            let first = request["action"] == "roomAsk" && asks.fetch_add(1, Ordering::Relaxed) == 0;
            Some(Box::pin(async move {
                if first && cut == "ask-roster" {
                    target.bots_remote(&json!({"device":"from","name":"from","online":false}));
                    let error = target
                        .bots_from(request, "from", "from", None)
                        .await
                        .unwrap_err();
                    assert!(error.has_code("room_wait_for_roster"));
                    return Err(format!("[room_wait_for_roster] {}", error.message()));
                }
                let activate = request["step"] == "activate";
                if activate && matches!(cut.as_str(), "request" | "installing") {
                    return Err("connection lost".into());
                }
                let result = target
                    .bots_from(request, "from", "from", None)
                    .await
                    .map_err(|e| e.message())?;
                if first && cut == "ask-duplicate" {
                    // The original reached the host but only its quota answer came back.
                    return Err("[quota_duplicate] already reserved".into());
                }
                if first && cut == "ask-reply" {
                    return Err("[rpc_delivery_unknown] reply lost".into());
                }
                if activate && cut == "answer" {
                    return Err("reply lost".into());
                }
                Ok(result)
            }))
        };
        let (control, asked) = rig_away(
            world(&chats),
            Caps::default(),
            &kept_files(&self.roots[0]),
            system_clock(),
            bots_main(Mails::default(), fake(&chats)),
            away,
        );
        self.link.lock().unwrap().insert("from", control.clone());
        self.win.control = control;
        self.win.asked = asked;
        self.win.chats = chats;
        self.win.follows("from", "to", &self.mac).await;
        self.mac.follows("to", "from", &self.win).await;
    }

    async fn ask_cy(&self) {
        let ask = json!({"action":"roomAsk","id":self.mac.ids["Cy"],"room":self.win.room,
            "roomName":"Team","mailId":"earlier","text":"Check","chat":null,"whole":true});
        self.mac
            .control
            .bots_from(ask, "from", "from", None)
            .await
            .unwrap();
    }

    async fn reopen_target(&mut self) {
        self.release(false).await;
        let mut mac = configured_computer(&self.roots[1], &self.link, "to", &[]).await;
        mac.ids = self.mac.ids.clone();
        mac.room = self.win.room.clone();
        self.mac = mac;
    }
}

#[tokio::test]
async fn a_member_posts_after_restart_without_a_recent_question() {
    let mut pair = Pair::new().await;
    let id = pair.win.room.clone();
    let home = pair.mac.home("Cy").await;
    let chat = pair.mac.chats.lock().unwrap()[&home].clone();
    pair.ask_cy().await;
    {
        let mut across = pair.mac.control.across();
        across.asked[0].turns[0].at -= 3_600_001.0;
        across.save_asked();
    }
    pair.reopen_target().await;
    pair.mac.follows("to", "from", &pair.win).await;
    assert!(pair.mac.control.across().asked.is_empty());
    // Restore the original home tab. A fresh fixture would reuse the first chat id.
    pair.mac.chats.lock().unwrap().insert(home.clone(), chat);
    pair.mac.show();
    let list = pair.mac.tool(&home, json!({"action":"list"})).await;
    assert!(list.contains(&id), "{list}");
    let read = pair
        .mac
        .room_error(&home, json!({"action":"read","room":"Team"}))
        .await;
    assert!(
        read.contains("The group Team is on from: each question"),
        "{read}"
    );
    pair.mac
        .tool(
            &home,
            json!({"action":"post","room":id,"text":"After restart"}),
        )
        .await;
    assert!(pair.mac.control.across().asked.is_empty());
    let sent = pair.mac.asked_there("roomMemberPost");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["said"], "unasked");
    assert!(sent[0].get("mailId").is_none());
    // Replaying the same delivery after a lost receipt keeps one member post.
    pair.win
        .control
        .bots_from(sent[0].clone(), "to", "to", None)
        .await
        .unwrap();
    let room = pair.win.record();
    assert_eq!(room.messages.len(), 2);
    assert_eq!(room.messages[1].author, pair.mac.ids["Cy"]);
    assert_eq!(room.messages[1].text, "After restart");
}

#[tokio::test]
async fn a_member_posts_on_the_new_owner_before_its_first_question() {
    let mut pair = Pair::new().await;
    let approved = pair.confirm().await;
    let answer = pair.win.control.room_transfer(approved).await.unwrap();
    assert_eq!(answer["roomTransfer"]["phase"], "moved", "{answer}");
    pair.reopen_target().await;
    pair.win.follows("from", "to", &pair.mac).await;
    pair.mac.follows("to", "from", &pair.win).await;
    let bo = pair.win.home("Bo").await;
    let cy = pair.mac.home("Cy").await;
    let post = |room: &str| json!({"action":"post","room":room,"text":"Moved"});
    assert!(pair.win.control.across().asked.is_empty());
    pair.win.tool(&bo, post("team")).await;
    assert_eq!(pair.mac.last().author, pair.win.ids["Bo"]);
    pair.mac.tool(&cy, post(&pair.win.room)).await;
    assert_eq!(pair.mac.last().author, pair.mac.ids["Cy"]);
    assert_eq!(pair.mac.record().messages.len(), 3);
    assert!(pair.win.control.rooms().find(&pair.win.room).is_none());
}

#[tokio::test]
async fn a_member_sends_once_to_an_older_owner_with_or_without_a_question() {
    let pair = Pair::new().await;
    let (win, mac) = (&pair.win, &pair.mac);
    let home = mac.home("Cy").await;
    // v0.18.67 shares the roster but accepts member posts only as notices.
    let mut feed = win
        .control
        .items_answer_to(&json!({"protocol":2,"action":"itemsFeed"}), "to")
        .await
        .unwrap();
    assert_eq!(
        feed["rooms"][0]
            .as_object_mut()
            .unwrap()
            .remove("memberPostReceipt"),
        Some(json!(true))
    );
    let update = json!({"device":"from","name":"from","online":true,"feed":feed});
    assert_eq!(mac.control.bots_remote(&update)["applied"], true);
    let before = win.record().last_seq;
    let error = mac
        .room_error(
            &home,
            json!({"action":"post","room":win.room,"text":"@Ada inspect",
        "attachments":[{"path":"docs"}],"requestId":"legacy"}),
        )
        .await;
    assert!(error.to_lowercase().contains("update"), "{error}");
    assert_eq!(win.record().last_seq, before);
    assert!(mac.asked_there("roomAttachmentStep").is_empty());
    for text in ["Before", "After"] {
        if text == "After" {
            pair.ask_cy().await;
        }
        let sent = mac
            .tool(&home, json!({"action":"post","room":win.room,"text":text}))
            .await;
        assert!(sent.contains("cannot confirm"), "{sent}");
        assert_eq!(win.last().author, mac.ids["Cy"]);
        assert_eq!(win.last().text, text);
    }
    assert!(mac.asked_there("roomMemberPost").is_empty());
    assert_eq!(win.record().messages.len(), 3);
}

#[tokio::test]
async fn a_roster_cannot_authorize_a_wrong_or_removed_member() {
    let pair = Pair::new().await;
    let (win, mac) = (&pair.win, &pair.mac);
    let cy = mac.home("Cy").await;
    let dee = mac.home("Dee").await;
    let post = |room: &str| json!({"action":"post","room":room,"text":"Rejected"});
    mac.room_error(&cy, post("room-two")).await;
    mac.room_error(&dee, post(&win.room)).await;
    mac.goes_offline("from");
    let reason = mac.room_error(&cy, post(&win.room)).await;
    assert!(reason.contains("from is offline"), "{reason}");
    assert!(mac.asked_there("roomMemberPost").is_empty());
    mac.follows("to", "from", win).await;
    let forged = json!({"action":"roomMemberPost","room":win.room,"bot":mac.ids["Cy"],
        "device":"to","id":"p2","said":"unasked","text":"Rejected"});
    assert!(
        win.control
            .bots_from(forged, "other", "to", None)
            .await
            .is_err()
    );
    // Remove Cy while the other side still lists the group and remembers an earlier question.
    pair.ask_cy().await;
    win.update(json!({"bots":[win.ids["Ada"],win.ids["Bo"]]}))
        .await;
    let reason = mac.room_error(&cy, post(&win.room)).await;
    assert!(reason.contains("not in the group"), "{reason}");
    mac.follows("to", "from", win).await;
    assert!(!mac.control.across().asked.is_empty());
    let reason = mac.room_error(&cy, post("Team")).await;
    assert!(reason.contains("no group"), "{reason}");
    assert_eq!(mac.asked_there("roomMemberPost").len(), 1);
    assert_eq!(win.record().messages.len(), 1);
}

#[tokio::test]
async fn transfer_refuses_stale_room_chat_links() {
    let pair = Pair::new().await;
    pair.win.control.rooms().change(&pair.win.room, |room| {
        room.threads
            .insert(pair.win.ids["Ada"].clone(), "unregistered".into());
    });
    let preview = pair
        .win
        .control
        .room_transfer(pair.request())
        .await
        .unwrap();
    assert_eq!(preview["roomTransfer"]["token"], "");
    assert!(pair.mac.control.rooms().find(&pair.win.room).is_none());
}

#[tokio::test]
async fn transfer_rechecks_the_target_after_confirmation() {
    let pair = Pair::new().await;
    let before = pair.win.record();
    let approved = pair.confirm().await;
    pair.mac.control.rooms().change("room-two", |room| {
        room.post(RoomMessage {
            id: "later".into(),
            text: "kept".into(),
            author: "owner".into(),
            ..Default::default()
        });
    });
    let outcome = pair.win.control.room_transfer(approved).await;
    assert!(outcome.is_err());
    assert_eq!(pair.win.record(), before);
    assert_eq!(
        pair.mac.control.rooms().find("room-two").unwrap().messages[0].text,
        "kept"
    );
    assert!(pair.mac.control.rooms().find(&pair.win.room).is_none());
}

#[tokio::test]
async fn transfer_lost_activation_or_ack_reopens_exactly_one_owner() {
    for (cut, recovery, phase) in [
        ("request", "abort", "aborted"),
        ("request", "resume", "moved"),
        ("installing", "resume", "moved"),
        ("answer", "abort", "moved"),
        ("answer", "resume", "moved"),
        ("new-work", "abort", "moved"),
        ("new-work", "resume", "moved"),
    ] {
        let mut pair = Pair::new().await;
        let new_work = cut == "new-work";
        pair.reopen_source(if new_work { "answer" } else { cut })
            .await;
        if new_work {
            pair.win.control.rooms().change(&pair.win.room, |room| {
                for i in 2..=160 {
                    room.post(RoomMessage {
                        id: format!("p{i}"),
                        author: "owner".into(),
                        text: "prior".into(),
                        ..Default::default()
                    });
                }
            });
        }
        let before = pair.win.record();
        let mut request = pair.confirm().await;
        let answer = pair
            .win
            .control
            .room_transfer(request.clone())
            .await
            .unwrap();
        assert_eq!(answer["roomTransfer"]["phase"], "pending", "{answer}");
        assert!(pair.win.control.rooms().find(&pair.win.room).is_none());
        assert_eq!(
            pair.mac.control.rooms().find(&pair.win.room).is_some(),
            cut == "answer" || new_work
        );
        let post = json!({"action":"roomPost","id":pair.win.room,"text":"should not run"});
        assert!(pair.win.control.bots_command(post).await.is_err());
        let receipt = target_receipt(&pair.roots[1], &request["token"]);
        let mut progress: Value =
            serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
        if cut == "installing" {
            assert_eq!(progress["phase"], "Staged");
            progress["phase"] = json!("Installing");
            std::fs::write(&receipt, serde_json::to_vec(&progress).unwrap()).unwrap();
        }
        let later = new_work.then(|| open_work(&pair.win, "Ada", "planned", false));
        if cut == "answer" || new_work {
            // Recreate a crash between committing the journal and recording
            // the reply, then let the destination receive another post.
            assert_eq!(progress["phase"], "Moved");
            if !new_work {
                progress["phase"] = json!("Publishing");
                std::fs::write(&receipt, serde_json::to_vec(&progress).unwrap()).unwrap();
            }
            pair.mac.control.rooms().change(&pair.win.room, |room| {
                room.post(RoomMessage {
                    id: "after".into(),
                    author: "owner".into(),
                    text: "later".into(),
                    ..Default::default()
                });
            });
        }
        let expected = pair
            .mac
            .control
            .rooms()
            .find(&pair.win.room)
            .map(|r| r.messages.clone())
            .unwrap_or_else(|| before.messages.clone());
        pair.reopen_target().await;
        pair.reopen_source("").await;
        let status = pair
            .win
            .control
            .room_transfer(json!({"action":"roomTransfer","step":"status"}))
            .await
            .unwrap();
        assert_eq!(status["roomTransfers"][0]["token"], request["token"]);
        assert_eq!(status["roomTransfers"][0]["roles"], json!({}));
        assert_eq!(status["roomTransfers"][0]["paused"], json!([]));
        request["step"] = json!(recovery);
        for _ in 0..2 {
            let answer = pair
                .win
                .control
                .room_transfer(request.clone())
                .await
                .unwrap();
            assert_eq!(
                answer["roomTransfer"]["phase"], phase,
                "{cut} {recovery}: {}",
                answer["roomTransfer"]
            );
            if phase == "moved" {
                assert_eq!(
                    answer["madeRoom"],
                    json!({"id":pair.win.room,"device":"to"})
                );
                assert!(pair.win.control.rooms().find(&pair.win.room).is_none());
                let moved = pair.mac.record();
                assert_eq!(moved.id, before.id);
                assert_eq!(moved.messages, expected);
                if let Some(item) = &later {
                    assert_eq!(moved.last_seq, 161);
                    assert_eq!(moved.messages.last().unwrap().id, "after");
                    assert_eq!(pair.win.control.items().get(&item.id), Some(item));
                    assert!(pair.mac.control.items().get(&item.id).is_none());
                }
                assert_eq!(moved.reply_mode, format!("bot:{}", pair.mac.ids["Ada"]));
                assert_eq!(
                    moved.members,
                    vec![
                        pair.mac.ids["Ada"].clone(),
                        pair.win.ids["Bo"].clone(),
                        pair.mac.ids["Cy"].clone()
                    ]
                );
                let rooms = pair.mac.control.rooms();
                assert_eq!(rooms.all().len(), 2);
                assert_eq!(
                    rooms.find("room-two").unwrap().members,
                    vec![pair.mac.ids["Dee"].clone()]
                );
            } else {
                let late = json!({"action":"roomTransferPeer","version":crate::agentctl::journal::ownership::VERSION,"token":request["token"],
                    "step":"activate","digest":progress["digest"]});
                assert!(
                    pair.mac
                        .control
                        .bots_from(late, "from", "source", None)
                        .await
                        .is_err()
                );
                assert_eq!(pair.win.record(), before);
                assert!(pair.mac.control.rooms().find(&pair.win.room).is_none());
                assert_eq!(
                    pair.mac
                        .control
                        .rooms()
                        .find("room-two")
                        .unwrap()
                        .members
                        .len(),
                    2
                );
            }
        }
    }
}

#[tokio::test]
async fn transfer_offline_source_defers_only_its_member_until_reconnection() {
    let mut pair = Pair::new().await;
    let approved = pair.confirm().await;
    let (answer, duplicate) = tokio::join!(
        pair.win.control.room_transfer(approved.clone()),
        pair.win.control.room_transfer(approved)
    );
    assert!(duplicate.is_err() || answer.is_err());
    let answer = answer.or(duplicate).unwrap();
    assert_eq!(answer["roomTransfer"]["phase"], "moved", "{answer}");
    pair.mac.room = pair.win.room.clone();
    pair.mac.follows("to", "from", &pair.win).await;
    pair.mac.goes_offline("from");
    pair.mac.post("@Ada @Bo begin").await;
    pair.mac.working(&["Ada"], 1).await;
    assert_eq!(pair.mac.asked_last().len(), 2);
    assert!(
        pair.mac
            .record()
            .open_turns(Some(&pair.win.ids["Bo"]))
            .next()
            .is_some()
    );
    pair.mac.follows("to", "from", &pair.win).await;
    pair.mac
        .until("retained member received the question", |team| {
            team.record().threads.contains_key(&pair.win.ids["Bo"])
        })
        .await;
    let path = pair.mac.record().threads[&pair.win.ids["Bo"]].clone();
    assert_eq!(pair.win.mailed(&tab_id(&path)).len(), 1);
}

async fn add_attachment(pair: &Pair) -> (RoomRecord, crate::agentctl::journal::rooms::RoomFile) {
    attachment_for(pair, "Ada").await
}

async fn attachment_for(
    pair: &Pair,
    leader: &str,
) -> (RoomRecord, crate::agentctl::journal::rooms::RoomFile) {
    use momo_remote::web::uploads::LOCAL_DEVICE;
    let file =
        super::files::upload(&pair.roots[0].0, LOCAL_DEVICE, "note.txt", b"attachment").await;
    pair.win.update(json!({"replyMode":"mentions"})).await;
    pair.win
        .post_files("file", json!(LOCAL_DEVICE), &[&file])
        .await
        .unwrap();
    let leader = &pair.win.ids[leader];
    pair.win
        .update(json!({"replyMode":format!("bot:{leader}")}))
        .await;
    let room = pair.win.record();
    let file = room.messages.last().unwrap().attachments[0].clone();
    (room, file)
}

#[tokio::test]
async fn recovery_restores_swept_attachments_but_keeps_new_local_memory() {
    use std::fs;
    let mut pair = Pair::new().await;
    pair.reopen_source("request").await;
    let (_, file) = add_attachment(&pair).await;
    pair.win.control.rooms().change(&pair.win.room, |room| {
        room.members.push("former".into());
    });
    pair.mac.follows("to", "from", &pair.win).await;
    let room = pair.win.record();
    let path = file.at(&pair.win.control.rooms().files().unwrap()).unwrap();
    let memory = std::path::PathBuf::from(pair.win.control.bot_named("Ada").unwrap().folder)
        .join("MEMORY.md");
    fs::write(&memory, "original").unwrap();
    let mut request = pair.confirm().await;
    let reply = pair
        .win
        .control
        .room_transfer(request.clone())
        .await
        .unwrap();
    assert_eq!(reply["roomTransfer"]["phase"], "pending");
    fs::remove_file(&path).unwrap();
    fs::write(&memory, "new memory").unwrap();
    pair.reopen_source("").await;
    request["step"] = json!("abort");
    let reply = pair.win.control.room_transfer(request).await.unwrap();
    assert_eq!(reply["roomTransfer"]["phase"], "aborted", "{reply}");
    assert_eq!(pair.win.record(), room);
    assert_eq!(fs::read(path).unwrap(), b"attachment");
    assert_eq!(fs::read(memory).unwrap(), b"new memory");
}

#[tokio::test]
async fn a_pause_change_during_an_outage_prevents_activation() {
    let mut pair = Pair::new().await;
    pair.reopen_source("request").await;
    let mut request = pair.confirm().await;
    let reply = pair
        .win
        .control
        .room_transfer(request.clone())
        .await
        .unwrap();
    assert_eq!(reply["roomTransfer"]["phase"], "pending");
    pair.reopen_source("").await;
    pair.win
        .control
        .bots()
        .change(&pair.win.ids["Ada"], |bot| bot.paused = true)
        .unwrap();
    request["step"] = json!("resume");
    let reply = pair
        .win
        .control
        .room_transfer(request.clone())
        .await
        .unwrap();
    assert_eq!(reply["roomTransfer"]["phase"], "pending");
    assert!(pair.mac.control.rooms().find(&pair.win.room).is_none());
    request["step"] = json!("abort");
    let reply = pair.win.control.room_transfer(request).await.unwrap();
    assert_eq!(reply["roomTransfer"]["phase"], "aborted");
    assert!(
        pair.win
            .control
            .bot_by_id(&pair.win.ids["Ada"])
            .unwrap()
            .paused
    );
}

#[tokio::test]
async fn a_lost_seal_or_publication_receipt_never_authorizes_recovery() {
    for (cut, host) in [("request", 0), ("answer", 1)] {
        let mut pair = Pair::new().await;
        pair.reopen_source(cut).await;
        let mut request = pair.confirm().await;
        let reply = pair
            .win
            .control
            .room_transfer(request.clone())
            .await
            .unwrap();
        assert_eq!(reply["roomTransfer"]["phase"], "pending");
        let plan = RoomTransfer::staged(
            &target_receipt(&pair.roots[1], &request["token"]).with_extension("stage"),
        )
        .unwrap();
        let expected = if host == 1 {
            let mut rooms = pair.mac.control.rooms();
            assert!(rooms.transfer_applied(&plan).unwrap());
            rooms.change(&pair.win.room, |room| {
                room.post(RoomMessage {
                    id: "after-switch".into(),
                    author: "owner".into(),
                    text: "keep even without a receipt".into(),
                    ..Default::default()
                });
            });
            Some(rooms.find(&pair.win.room).unwrap().clone())
        } else {
            None
        };
        // v0.18.47 rewrites ordinary rooms but drops the private transfer row.
        let file = pair.roots[host].0.join("rooms.json");
        let mut rows: Vec<Value> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(rows.iter().any(|row| row.get("roomReceipts").is_some()));
        let count = rows.len();
        rows.retain(|r| r.get("roomReceipts").is_none());
        assert_eq!(rows.len() + 1, count);
        std::fs::write(file, serde_json::to_vec(&rows).unwrap()).unwrap();
        pair.reopen_target().await;
        pair.reopen_source("").await;
        assert!(!pair.mac.control.rooms().transfer_applied(&plan).unwrap());
        assert_eq!(
            pair.mac.control.rooms().find(&pair.win.room),
            expected.as_ref()
        );
        for step in ["resume", "abort"] {
            request["step"] = json!(step);
            let reply = pair
                .win
                .control
                .room_transfer(request.clone())
                .await
                .unwrap();
            assert_eq!(reply["roomTransfer"]["phase"], "pending");
            assert!(pair.win.control.rooms().find(&pair.win.room).is_none());
            assert_eq!(
                pair.mac.control.rooms().find(&pair.win.room),
                expected.as_ref()
            );
            let status = pair
                .win
                .control
                .room_transfer(json!({"action":"roomTransfer","step":"status"}))
                .await
                .unwrap();
            assert_eq!(status["roomTransfers"][0]["token"], request["token"]);
        }
    }
}

#[tokio::test]
async fn failed_room_journal_write_allows_resume_or_abort_after_restart() {
    use std::fs;

    for (step, phase) in [("resume", "moved"), ("abort", "aborted")] {
        let mut pair = Pair::new().await;
        pair.reopen_source("").await;
        let before = pair.win.record();
        let mut request = pair.confirm().await;
        // The journal is readable, but the atomic writer's sibling temp name
        // exceeds the filesystem's 255-character component limit. The separate
        // transaction directory can still record both decisions.
        let saved = fs::read(pair.roots[1].0.join("rooms.json")).unwrap();
        let name = "r".repeat(250);
        let file = pair.roots[1].0.join(&name);
        fs::write(&file, &saved).unwrap();
        *pair.mac.control.rooms() = Rooms::new(Some(file.clone()));
        let reply = pair
            .win
            .control
            .room_transfer(request.clone())
            .await
            .unwrap();
        assert_eq!(reply["roomTransfer"]["phase"], "pending");
        assert!(
            reply["roomTransfer"]["warnings"][0]
                .as_str()
                .unwrap()
                .contains(name.as_str()),
            "{}",
            reply["roomTransfer"]
        );
        let receipt = target_receipt(&pair.roots[1], &request["token"]);
        let read_phase = || {
            serde_json::from_slice::<Value>(&fs::read(&receipt).unwrap()).unwrap()["phase"].clone()
        };
        assert_eq!(read_phase(), "Installing");
        assert_eq!(fs::read(&file).unwrap(), saved);
        let staged = RoomTransfer::staged(&receipt.with_extension("stage")).unwrap();
        assert!(!pair.mac.control.rooms().transfer_applied(&staged).unwrap());
        assert!(pair.win.control.rooms().find(&before.id).is_none());
        assert!(pair.mac.control.rooms().find(&before.id).is_none());

        // Reopen the unchanged journal at its normal writable path.
        pair.reopen_target().await;
        pair.reopen_source("").await;
        request["step"] = json!(step);
        for _ in 0..2 {
            let reply = pair
                .win
                .control
                .room_transfer(request.clone())
                .await
                .unwrap();
            assert_eq!(
                reply["roomTransfer"]["phase"], phase,
                "{}",
                reply["roomTransfer"]
            );
            let moved = step == "resume";
            assert_eq!(read_phase(), if moved { "Moved" } else { "Aborted" });
            assert_eq!(pair.win.control.rooms().find(&before.id).is_some(), !moved);
            let target = pair.mac.control.rooms();
            assert_eq!(target.find(&before.id).is_some(), moved);
            assert_eq!(target.transfer_applied(&staged).unwrap(), moved);
        }
    }
}

#[tokio::test]
async fn abort_during_installation_keeps_new_release_posts_and_rejects_late_activation() {
    use std::fs;

    let mut pair = Pair::new().await;
    pair.reopen_source("request").await;
    let before = pair.win.record();
    let mut request = pair.confirm().await;
    let reply = pair
        .win
        .control
        .room_transfer(request.clone())
        .await
        .unwrap();
    assert_eq!(reply["roomTransfer"]["phase"], "pending");
    // Recreate the durable checkpoint left by an interrupted file install.
    let receipt = target_receipt(&pair.roots[1], &request["token"]);
    let mut progress: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    assert_eq!(progress["phase"], "Staged");
    progress["phase"] = json!("Installing");
    fs::write(&receipt, serde_json::to_vec(&progress).unwrap()).unwrap();
    pair.mac.control.rooms().change("room-two", |room| {
        room.post(RoomMessage {
            id: "after-install".into(),
            author: "owner".into(),
            text: "keep this post".into(),
            ..Default::default()
        });
    });
    pair.reopen_target().await;
    pair.reopen_source("").await;
    let release = pair.mac.control.rooms().export_room("room-two").unwrap();
    assert_eq!(release.messages.last().unwrap().id, "after-install");
    for (step, phase) in [
        ("resume", "pending"),
        ("abort", "aborted"),
        ("abort", "aborted"),
    ] {
        request["step"] = json!(step);
        let reply = pair
            .win
            .control
            .room_transfer(request.clone())
            .await
            .unwrap();
        assert_eq!(
            reply["roomTransfer"]["phase"], phase,
            "{}",
            reply["roomTransfer"]
        );
        assert_eq!(
            pair.win.control.rooms().find(&before.id).is_some(),
            phase == "aborted"
        );
        assert!(pair.mac.control.rooms().find(&before.id).is_none());
    }
    let late = json!({"action":"roomTransferPeer","version":crate::agentctl::journal::ownership::VERSION,"token":request["token"],
        "step":"activate","digest":progress["digest"]});
    assert!(
        pair.mac
            .control
            .bots_from(late, "from", "source", None)
            .await
            .is_err()
    );
    assert_eq!(pair.win.record(), before);
    assert_eq!(
        pair.mac.control.rooms().export_room("room-two").unwrap(),
        release
    );
    assert!(pair.mac.control.rooms().find(&before.id).is_none());
}

#[tokio::test]
async fn an_uncertain_publication_without_a_room_or_receipt_cannot_be_replayed() {
    let mut pair = Pair::new().await;
    pair.reopen_source("request").await;
    let mut request = pair.confirm().await;
    let reply = pair
        .win
        .control
        .room_transfer(request.clone())
        .await
        .unwrap();
    assert_eq!(reply["roomTransfer"]["phase"], "pending");
    let receipt = target_receipt(&pair.roots[1], &request["token"]);
    let mut progress: Value = serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
    progress["phase"] = json!("Publishing");
    std::fs::write(&receipt, serde_json::to_vec(&progress).unwrap()).unwrap();
    pair.reopen_target().await;
    pair.reopen_source("").await;
    let before = pair.mac.control.rooms().all().to_vec();
    for step in ["abort", "resume", "abort"] {
        request["step"] = json!(step);
        let reply = pair
            .win
            .control
            .room_transfer(request.clone())
            .await
            .unwrap();
        assert_eq!(reply["roomTransfer"]["phase"], "pending");
        assert!(pair.win.control.rooms().find(&pair.win.room).is_none());
        assert_eq!(pair.mac.control.rooms().all(), before);
    }
}

#[tokio::test]
async fn transfer_preserves_files_memory_and_other_target_records() {
    use std::{fs, path::PathBuf};

    let pair = Pair::new().await;
    let memory = |team: &Team| {
        PathBuf::from(team.control.bot_named("Ada").unwrap().folder).join("MEMORY.md")
    };
    let old = memory(&pair.win);
    let new = memory(&pair.mac);
    let topic = new.parent().unwrap().join("memory/existing.md");
    fs::create_dir_all(topic.parent().unwrap()).unwrap();
    fs::write(&topic, b"keep").unwrap();
    fs::write(&old, b"persistent").unwrap();
    fs::create_dir(&new).unwrap();
    let (room, file) = add_attachment(&pair).await;
    let request = pair.confirm().await;
    assert!(pair.win.control.room_transfer(request).await.is_err());
    assert!(new.is_dir());
    assert_eq!(pair.win.record(), room);
    fs::remove_dir(&new).unwrap();
    fs::write(&new, b"different").unwrap();
    let request = pair.confirm().await;
    for _ in 0..2 {
        let moved = pair
            .win
            .control
            .room_transfer(request.clone())
            .await
            .unwrap();
        assert_eq!(moved["roomTransfer"]["phase"], "moved", "{moved}");
    }
    assert_eq!(fs::read(&old).unwrap(), b"persistent");
    assert_eq!(fs::read(&new).unwrap(), b"different");
    let preserved = fs::read_dir(topic.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file() && fs::read(path).unwrap() == b"persistent")
        .count();
    assert_eq!(preserved, 1);
    assert_eq!(fs::read(&topic).unwrap(), b"keep");
    let root = pair.mac.control.rooms().files().unwrap();
    assert_eq!(fs::read(file.at(&root).unwrap()).unwrap(), b"attachment");
}

fn synthetic_history(team: &Team, root: &Scratch, bot_id: &str, item_id: &str) {
    use crate::agent::journal::{JournalEntry, JournalHeader, JournalStore, cli_journal_id};
    use crate::agent::{BackendId, ProviderCliKind};
    use crate::agentctl::journal::items::ItemRecord;
    let bot = team.control.bot_by_id(bot_id).unwrap();
    let folder = std::path::Path::new(&bot.folder);
    std::fs::write(folder.join("MEMORY.md"), format!("memory-{bot_id}")).unwrap();
    let native = format!("chat-{bot_id}");
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let id = cli_journal_id(backend, &native);
    let store = JournalStore::new(root.0.join("agent-journals"));
    let mut header = JournalHeader::new(&id, backend);
    header.cwd = Some(bot.folder.into());
    header
        .metadata
        .insert("catalogNativeId".into(), native.clone());
    store.create_new(&header).unwrap();
    store
        .append_entry(
            &id,
            &JournalEntry::Message {
                seq: 1,
                timestamp_ms: 1,
                message: serde_json::from_value(
                    json!({"role":"user","content":format!("chat-{bot_id}")}),
                )
                .unwrap(),
            },
        )
        .unwrap();
    team.control
        .bots()
        .change(bot_id, |bot| {
            bot.sessions.push(native.clone());
            bot.room_chats.push(native.clone());
        })
        .unwrap();
    team.control
        .items()
        .add(ItemRecord {
            id: item_id.into(),
            title: format!("board-{bot_id}"),
            bot: bot_id.into(),
            session: native,
            status: "done".into(),
            closed: Some(1.),
            ..Default::default()
        })
        .unwrap();
}

#[tokio::test]
async fn transfer_twelve_existing_members_keep_distinct_histories_and_pause() {
    let roots = [Scratch::new(), Scratch::new()];
    let link = Link::default();
    let names = ["Leader", "Analyst", "Writer", "Artist", "Paused"];
    let mut win = computer(
        &roots[0],
        &link,
        "from",
        &["Leader", "Analyst", "Writer", "Artist", "Paused", "Local"],
    )
    .await;
    let mut mac = computer(
        &roots[1],
        &link,
        "to",
        &[
            "Leader", "Analyst", "Writer", "Artist", "Paused", "Resident",
        ],
    )
    .await;
    let members: Vec<_> = win.ids.values().chain(mac.ids.values()).cloned().collect();
    let mapping: BTreeMap<_, _> = members.iter().map(|id| (id.clone(), id.clone())).collect();
    let roles: BTreeMap<_, _> = names
        .iter()
        .map(|name| (win.ids[*name].clone(), mac.ids[*name].clone()))
        .collect();
    win.follows("from", "to", &mac).await;
    win.group(&members.iter().map(String::as_str).collect::<Vec<_>>())
        .await;
    for (i, (old, new)) in roles.iter().enumerate() {
        let item = format!("same-{i}");
        synthetic_history(&win, &roots[0], old, &item);
        synthetic_history(&mac, &roots[1], new, &item);
    }
    let pending = [("Writer", "planned"), ("Artist", "waiting")]
        .map(|(name, status)| open_work(&mac, name, status, false));
    synthetic_history(&win, &roots[0], &win.ids["Local"], "source-only");
    synthetic_history(&mac, &roots[1], &mac.ids["Resident"], "target-only");
    win.control.rooms().change(&win.room, |room| {
        for id in &members {
            room.threads.insert(id.clone(), format!("chat-{id}"));
            room.post(RoomMessage {
                id: format!("post-{id}"),
                text: format!("original-{id}"),
                author: id.clone(),
                ..Default::default()
            });
            room.seen.insert(id.clone(), room.last_seq);
        }
    });
    mac.room = win.room.clone();
    mac.follows("to", "from", &win).await;
    let mut request = json!({"action":"roomTransfer","step":"preview","id":win.room,"target":"to","mapping":mapping,
        "roles":roles,"paused":[win.ids["Paused"],mac.ids["Paused"]],"leader":mac.ids["Leader"],"release":[]});
    let refused = win.control.room_transfer(request.clone()).await.unwrap();
    assert_eq!(refused["roomTransfer"]["token"], "");
    for team in [&win, &mac] {
        team.command(json!({"action":"update","id":team.ids["Paused"],"paused":true}))
            .await;
    }
    win.follows("from", "to", &mac).await;
    mac.follows("to", "from", &win).await;
    let before = win.record();
    for (src, dst) in [
        (&win.ids["Writer"], &mac.ids["Leader"]),
        (&mac.ids["Writer"], &win.ids["Local"]),
        (&mac.ids["Writer"], &win.ids["Writer"]),
    ] {
        let mut invalid = request.clone();
        invalid["roles"][src.as_str()] = json!(dst);
        let denied = win.control.room_transfer(invalid).await.unwrap();
        assert_eq!(denied["roomTransfer"]["token"], "");
    }
    let mut omitted = request.clone();
    omitted.as_object_mut().unwrap().remove("paused");
    assert!(win.control.room_transfer(omitted.clone()).await.is_err());
    omitted["paused"] = json!([]);
    let denied = win.control.room_transfer(omitted).await.unwrap();
    assert_eq!(denied["roomTransfer"]["token"], "");
    let preview = win.control.room_transfer(request.clone()).await.unwrap();
    assert_eq!(
        preview["roomTransfer"]["blockers"],
        json!([]),
        "{}",
        preview["roomTransfer"]
    );
    request["step"] = json!("commit");
    request["token"] = preview["roomTransfer"]["token"].clone();
    let answer = win.control.room_transfer(request).await.unwrap();
    assert_eq!(
        answer["roomTransfer"]["phase"], "moved",
        "{}",
        answer["roomTransfer"]
    );
    // Verify selection at the wire boundary too. An owner view filtered
    // after delivery would still have sent the retained members' data.
    let saved = roots[0].0.join("room-transfers");
    let attempt: Value =
        serde_json::from_slice(&std::fs::read(saved.join("outgoing.json")).unwrap()).unwrap();
    let digest = attempt["digest"].as_str().unwrap();
    let snapshot: Value =
        serde_json::from_slice(&std::fs::read(saved.join(format!("{digest}.snapshot"))).unwrap())
            .unwrap();
    assert_eq!(snapshot["plan"]["mapping"], json!(mapping));
    assert_eq!(snapshot["plan"]["roles"], json!(roles));
    let parked = Rooms::export_archived(&roots[0].0.join("rooms.json"), &win.room).unwrap();
    assert_eq!(parked.members, members);
    assert_eq!(snapshot["room"], json!(parked));
    let staged =
        RoomTransfer::staged(&target_receipt(&roots[1], &attempt["token"]).with_extension("stage"))
            .unwrap();
    let mut active = parked;
    active.members.retain(|id| !roles.contains_key(id));
    let identity: BTreeMap<_, _> = active.members.iter().map(|id| (id, id)).collect();
    assert_eq!(staged.source(), &active);
    assert_eq!(json!(staged)["mapping"], json!(identity));
    assert_eq!(staged.incoming().unwrap(), mac.record());
    let boards = snapshot["history"]["boards"].as_object().unwrap();
    let files = snapshot["files"]["entries"].as_array().unwrap();
    assert_eq!(boards.len(), 5);
    assert_eq!(files.len(), 5);
    for id in roles.keys() {
        assert!(boards.contains_key(id));
        assert!(files.iter().any(|file| file["bot"] == *id));
    }
    for (team, other, id, item) in [
        (&win, &mac, &win.ids["Local"], "source-only"),
        (&mac, &win, &mac.ids["Resident"], "target-only"),
    ] {
        assert_eq!(&team.control.items().get(item).unwrap().bot, id);
        assert!(other.control.items().get(item).is_none());
        let folder = std::path::PathBuf::from(team.control.bot_by_id(id).unwrap().folder);
        assert_eq!(
            std::fs::read_to_string(folder.join("MEMORY.md")).unwrap(),
            format!("memory-{id}")
        );
    }
    let result = mac.record();
    assert_eq!(result.members.len(), 7);
    assert!(mac.ids.values().all(|id| result.members.contains(id)));
    assert!(result.members.contains(&win.ids["Local"]));
    assert_eq!(result.messages, before.messages);
    assert_eq!(result.seen, before.seen);
    assert_eq!(result.reply_mode, format!("bot:{}", mac.ids["Leader"]));
    assert!(win.control.bot_by_id(&win.ids["Paused"]).unwrap().paused);
    assert!(mac.control.bot_by_id(&mac.ids["Paused"]).unwrap().paused);
    // A later pause must not rewrite the transfer's historical state.
    mac.control
        .bots()
        .change(&mac.ids["Writer"], |bot| bot.paused = true)
        .unwrap();
    let archive = mac
        .control
        .room_transfer(json!({"action":"roomTransfer","step":"archive","id":mac.room}))
        .await
        .unwrap();
    assert_eq!(archive["roomArchive"]["mapping"], json!(roles));
    assert_eq!(result.threads, before.threads);
    let boards = archive["roomArchive"]["boards"].as_array().unwrap();
    assert_eq!(boards.len(), 5);
    for item in pending {
        assert_eq!(mac.control.items().get(&item.id), Some(&item));
        assert!(win.control.items().get(&item.id).is_none());
    }
    for (i, (old, new)) in roles.iter().enumerate() {
        let board = boards.iter().find(|b| b["sourceBot"] == *old).unwrap();
        assert_eq!(board["targetBot"], *new);
        assert_eq!(board["targetPaused"], *new == mac.ids["Paused"]);
        assert_eq!(board["items"][0]["title"], format!("board-{old}"));
        assert_eq!(board["chats"][0]["kind"], "room");
        assert_eq!(
            board["chats"][0]["messages"][0]["text"],
            format!("chat-{old}")
        );
        let item = format!("same-{i}");
        for (team, id) in [(&win, old), (&mac, new)] {
            assert_eq!(
                team.control.items().get(&item).unwrap().title,
                format!("board-{id}")
            );
            let folder = std::path::PathBuf::from(team.control.bot_by_id(id).unwrap().folder);
            assert_eq!(
                std::fs::read_to_string(folder.join("MEMORY.md")).unwrap(),
                format!("memory-{id}")
            );
            if id == new {
                assert!(
                    std::fs::read_dir(folder.join("memory"))
                        .unwrap()
                        .flatten()
                        .any(|entry| std::fs::read_to_string(entry.path()).ok()
                            == Some(format!("memory-{old}")))
                );
            }
        }
    }
    link.lock().unwrap().clear();
    win.control.host.port().close();
    mac.control.host.port().close();
}

fn open_work(
    team: &Team,
    name: &str,
    status: &str,
    assigned: bool,
) -> crate::agentctl::journal::items::ItemRecord {
    use crate::agentctl::journal::items::{ItemQuestion, ItemRecord, ItemWait};
    let bot = team.ids[name].clone();
    let mut item = ItemRecord {
        id: format!("local-open-{name}"),
        title: "local-only".into(),
        session: format!("chat-{bot}"),
        bot,
        status: status.into(),
        work: assigned.then(|| {
            serde_json::from_value(json!({
                "generation":1,"requestedBy":"owner","effectKey":"local-reservation",
                "session":"local-worker","acceptedTab":"local-tab","released":false
            }))
            .unwrap()
        }),
        ..Default::default()
    };
    if status == "needs_you" {
        item.question = Some(ItemQuestion {
            text: "Approve locally?".into(),
            options: vec!["yes".into(), "no".into()],
            ..Default::default()
        });
        item.event("then", "bot", "asked", Some("Approve locally?"));
    }
    if status == "waiting" {
        item.wait = Some(ItemWait {
            text: "waiting locally".into(),
            ..Default::default()
        });
    }
    team.control.items().add(item).unwrap()
}

#[tokio::test]
async fn open_source_work_and_destination_workers_block_preview_and_stage() {
    for source in [true, false] {
        for (status, assigned) in [
            ("planned", false),
            ("waiting", false),
            ("needs_you", false),
            ("working", true),
            ("working", false),
            ("waiting", true),
        ] {
            if !source && !assigned && matches!(status, "planned" | "waiting") {
                continue;
            }
            let mut pair = Pair::new().await;
            pair.reopen_source("").await;
            let confirmed = pair.confirm().await;
            let team = if source { &pair.win } else { &pair.mac };
            let item = open_work(team, "Ada", status, assigned);
            let ctl = &pair.win.control;
            assert!(ctl.room_transfer(confirmed).await.is_err());
            assert!(ctl.rooms().find(&pair.win.room).is_some());
            assert!(pair.mac.control.rooms().find(&pair.win.room).is_none());
            let preview = ctl.room_transfer(pair.request()).await.unwrap();
            assert_eq!(preview["roomTransfer"]["token"], "", "{source} {status}");
            assert!(
                preview["roomTransfer"]["blockers"][0]
                    .as_str()
                    .unwrap()
                    .contains(if source {
                        "source computer"
                    } else {
                        "destination computer"
                    })
            );
            assert_eq!(team.control.items().get(&item.id), Some(&item));
        }
    }
}

#[tokio::test]
async fn staged_restart_keeps_local_queues_and_only_publishes_with_idle_workers() {
    for source in [true, false] {
        for (status, assigned) in [
            ("planned", false),
            ("waiting", false),
            ("needs_you", false),
            ("working", true),
            ("waiting", true),
        ] {
            let mut pair = Pair::new().await;
            synthetic_history(&pair.win, &pair.roots[0], &pair.win.ids["Ada"], "finished");
            synthetic_history(&pair.mac, &pair.roots[1], &pair.mac.ids["Ada"], "finished");
            pair.reopen_source("request").await;
            let mut request = pair.confirm().await;
            let reply = pair
                .win
                .control
                .room_transfer(request.clone())
                .await
                .unwrap();
            assert_eq!(reply["roomTransfer"]["phase"], "pending");
            let team = if source { &pair.win } else { &pair.mac };
            let item = open_work(team, "Ada", status, assigned);
            let stored = team.control.items().committed_get(&item.id).unwrap();
            pair.reopen_target().await;
            pair.reopen_source("").await;
            request["step"] = json!("resume");
            let ctl = &pair.win.control;
            let reply = ctl.room_transfer(request.clone()).await.unwrap();
            let target = &pair.mac.control;
            let published = !source && !assigned && matches!(status, "planned" | "waiting");
            assert_eq!(
                reply["roomTransfer"]["phase"],
                if published { "moved" } else { "pending" },
                "{source} {status} {assigned} {}",
                reply["roomTransfer"]["warnings"]
            );
            assert!(ctl.rooms().find(&pair.win.room).is_none());
            assert_eq!(target.rooms().find(&pair.win.room).is_some(), published);
            if published {
                let view = target
                    .room_transfer(
                        json!({"action":"roomTransfer","step":"archive","id":pair.win.room}),
                    )
                    .await
                    .unwrap();
                let items = view["roomArchive"]["boards"][0]["items"]
                    .as_array()
                    .unwrap();
                assert_eq!(items.len(), 1);
                assert_eq!(items[0]["status"], "done");
                assert_eq!(view["roomArchive"]["questions"], json!([]));
            } else {
                request["step"] = json!("abort");
                let reply = ctl.room_transfer(request).await.unwrap();
                assert_eq!(reply["roomTransfer"]["phase"], "aborted");
                assert!(ctl.rooms().find(&pair.win.room).is_some());
            }
            let (local, other) = if source { (ctl, target) } else { (target, ctl) };
            assert_eq!(local.items().committed_get(&item.id), Some(stored));
            assert!(other.items().get(&item.id).is_none());
        }
    }
}

// Fail the real directory flush after rename, on the receiving writer's
// thread only. No timers, global fault policy or modified peer requests.
#[cfg(unix)]
mod sync_failures {
    use super::*;
    use std::{fs, path::PathBuf};

    impl AgentControl {
        pub(in crate::agentctl::service::work) fn before_transfer_write(
            &self,
            point: &'static str,
        ) {
            let mut fault = self.transfers.fail_sync.lock().unwrap();
            if *fault == Some(point) {
                if matches!(point, "origin" | "publishing") {
                    assert!(matches!(
                        self.rooms.try_lock(),
                        Err(std::sync::TryLockError::WouldBlock)
                    ));
                }
                *fault = None;
                crate::disk::tree::FAIL_NEXT_DIR_SYNC.set(true);
            }
        }
    }

    #[tokio::test]
    async fn staging_flush_failure_leaves_the_complete_source_active() {
        for point in ["snapshot", "plan", "board", "staged"] {
            let mut pair = Pair::new().await;
            let request = pair.confirm().await;
            let before = pair
                .win
                .control
                .rooms()
                .export_room(&pair.win.room)
                .unwrap();
            *pair.mac.control.transfers.fail_sync.lock().unwrap() = Some(point);
            assert!(
                pair.win.control.room_transfer(request).await.is_err(),
                "{point}"
            );
            assert!(
                pair.mac
                    .control
                    .transfers
                    .fail_sync
                    .lock()
                    .unwrap()
                    .is_none()
            );
            pair.reopen_target().await;
            pair.reopen_source("").await;
            assert_eq!(
                pair.win.control.rooms().export_room(&before.id).unwrap(),
                before
            );
            assert!(pair.mac.control.rooms().find(&before.id).is_none());
            // A fresh approval can complete without reusing the orphan stage.
            let next = pair.confirm().await;
            let reply = pair.win.control.room_transfer(next).await.unwrap();
            assert_eq!(reply["roomTransfer"]["phase"], "moved", "{point}");
            assert!(pair.win.control.rooms().find(&before.id).is_none());
            assert_eq!(pair.mac.record().messages, before.messages);
        }
    }

    #[tokio::test]
    async fn receiver_flush_failure_keeps_a_complete_copy_and_one_recoverable_owner() {
        for (point, step) in [
            ("installing", "resume"),
            ("files", "abort"),
            ("memory", "resume"),
            ("origin", "abort"),
            ("publishing", "resume"),
            ("publishing", "abort"),
            ("moved", "abort"),
            ("aborted", "abort"),
            ("rollback", "abort"),
        ] {
            let mut pair = Pair::new().await;
            let cancelling = matches!(point, "aborted" | "rollback");
            pair.reopen_source(if cancelling { "request" } else { "" })
                .await;
            let memory = |team: &Team| {
                PathBuf::from(team.control.bot_named("Ada").unwrap().folder).join("MEMORY.md")
            };
            fs::write(memory(&pair.win), b"keep memory").unwrap();
            let attachment = if point == "memory" {
                None
            } else {
                Some(add_attachment(&pair).await.1)
            };
            let before = pair
                .win
                .control
                .rooms()
                .export_room(&pair.win.room)
                .unwrap();
            let mut request = pair.confirm().await;
            let fault = if point == "memory" { "files" } else { point };
            *pair.mac.control.transfers.fail_sync.lock().unwrap() = Some(fault);
            if cancelling {
                let reply = pair
                    .win
                    .control
                    .room_transfer(request.clone())
                    .await
                    .unwrap();
                assert_eq!(reply["roomTransfer"]["phase"], "pending");
                request["step"] = json!("abort");
            }
            let reply = pair
                .win
                .control
                .room_transfer(request.clone())
                .await
                .unwrap();
            assert_eq!(reply["roomTransfer"]["phase"], "pending", "{point}");
            assert!(
                pair.mac
                    .control
                    .transfers
                    .fail_sync
                    .lock()
                    .unwrap()
                    .is_none(),
                "{point}"
            );
            assert_eq!(
                Rooms::export_archived(&pair.roots[0].0.join("rooms.json"), &before.id).unwrap(),
                before
            );
            assert!(pair.win.control.rooms().find(&before.id).is_none());
            assert_eq!(
                pair.mac.control.rooms().find(&before.id).is_some(),
                point == "moved"
            );
            pair.reopen_target().await;
            pair.reopen_source("").await;
            request["step"] = json!(step);
            let moved = step == "resume" || point == "moved";
            for _ in 0..2 {
                let reply = pair
                    .win
                    .control
                    .room_transfer(request.clone())
                    .await
                    .unwrap();
                assert_eq!(
                    reply["roomTransfer"]["phase"],
                    if moved { "moved" } else { "aborted" },
                    "{point}: {}",
                    reply["roomTransfer"]
                );
                assert_eq!(pair.win.control.rooms().find(&before.id).is_some(), !moved);
                assert_eq!(pair.mac.control.rooms().find(&before.id).is_some(), moved);
            }
            let owner = if moved { &pair.mac } else { &pair.win };
            assert_eq!(owner.record().messages, before.messages);
            assert_eq!(fs::read(memory(owner)).unwrap(), b"keep memory");
            if let Some(file) = attachment {
                let root = owner.control.rooms().files().unwrap();
                assert_eq!(fs::read(file.at(&root).unwrap()).unwrap(), b"attachment");
            }
        }
    }
}

async fn seven_member_pair() -> Pair {
    let roots = [Scratch::new(), Scratch::new()];
    for root in &roots {
        accounts(root);
    }
    seven_member_profiles(roots).await
}

async fn seven_member_profiles(roots: [Scratch; 2]) -> Pair {
    let link = Link::default();
    let names = ["Alpha", "Beta", "Gamma", "Delta", "Idle", "Local"];
    let mut win = configured_computer(&roots[0], &link, "from", &names).await;
    let mac = configured_computer(&roots[1], &link, "to", &["Resident"]).await;
    let members: Vec<_> = win.ids.values().chain(mac.ids.values()).cloned().collect();
    win.follows("from", "to", &mac).await;
    win.group(&members.iter().map(String::as_str).collect::<Vec<_>>())
        .await;
    win.control
        .bots()
        .change(&win.ids["Idle"], |bot| bot.paused = true);
    mac.follows("to", "from", &win).await;
    Pair {
        roots,
        win,
        mac,
        link,
    }
}

#[tokio::test]
async fn seven_member_preview_lists_every_bad_file_before_contacting_the_receiver() {
    let pair = seven_member_pair().await;
    let names = ["Alpha", "Beta", "Gamma", "Delta", "Idle", "Local"];
    let mapping: BTreeMap<_, _> = pair
        .win
        .ids
        .values()
        .chain(pair.mac.ids.values())
        .map(|id| (id, id))
        .collect();
    let ids = &pair.win.ids;
    let ctl = &pair.win.control;
    let moved: Vec<_> = names[..5].iter().map(|n| ids[*n].clone()).collect();
    for id in &moved {
        let bot = ctl.bot_by_id(id).unwrap();
        let dir = std::path::Path::new(&bot.folder).join("skills/sample");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "valid").unwrap();
        std::fs::write(dir.join("extra.txt"), "hidden fixture body").unwrap();
        std::fs::write(dir.join("more.txt"), "hidden fixture body").unwrap();
        let journal = std::path::Path::new(&bot.folder).join("memory/journal");
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::write(journal.join("extra.json"), "hidden fixture body").unwrap();
    }
    let before = pair.win.record();
    pair.link.lock().unwrap().clear();
    let report=ctl.room_transfer(json!({"step":"preview","id":pair.win.room,"target":"to","mapping":mapping,"moveBots":moved,"leader":ids["Alpha"],"release":[],"paused":[ids["Idle"]]})).await.unwrap();
    let preview = &report["roomTransfer"];
    assert_eq!(preview["token"], "");
    let issues = preview["blockers"].as_array().unwrap();
    assert_eq!(issues.len(), 15, "{issues:?}");
    assert_eq!(
        issues
            .iter()
            .filter(|s| s.as_str().unwrap().contains("Unsupported memory file"))
            .count(),
        5
    );
    assert_eq!(preview["conversations"].as_array().unwrap().len(), 5);
    assert!(
        preview["conversations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["homeReason"] == "notSet")
    );
    for name in &names[..5] {
        for path in [
            "skills/sample/extra.txt",
            "skills/sample/more.txt",
            "memory/journal/extra.json",
        ] {
            assert!(
                issues
                    .iter()
                    .any(|s| s.as_str().unwrap().contains(&format!("{name} · {path} · ")))
            );
        }
    }
    assert!(!preview.to_string().contains("hidden fixture body"));
    assert_eq!(pair.win.record(), before);
    assert_eq!(ctl.bots().all().len(), 6);
    assert_eq!(pair.mac.control.bots().all().len(), 1);
}

#[tokio::test]
async fn seven_member_preview_separates_home_room_and_unverified_open_chats() {
    use crate::agent::{BackendId, ResumeHandle, types::ProviderCliKind};
    let pair = seven_member_pair().await;
    let ids = &pair.win.ids;
    let ctl = &pair.win.control;
    let mapping: BTreeMap<_, _> = ids
        .values()
        .chain(pair.mac.ids.values())
        .map(|id| (id, id))
        .collect();
    let moved = ["Alpha", "Beta", "Gamma", "Delta", "Idle"].map(|n| &ids[n]);
    for name in ["Alpha", "Beta", "Idle"] {
        ctl.bots()
            .change(&ids[name], |bot| {
                let native_id = format!("private-home-{name}");
                bot.home = Some(native_id.clone());
                bot.sessions = vec![native_id.clone()];
                bot.home_handle = Some(ResumeHandle {
                    native_id,
                    backend: BackendId::ProviderCli(if name == "Beta" {
                        ProviderCliKind::Antigravity
                    } else {
                        ProviderCliKind::ClaudeCode
                    }),
                    cwd: None,
                    checkpoint_cursor: None,
                    metadata: Default::default(),
                });
                if name == "Alpha" {
                    bot.sessions.push("private-room".into());
                    bot.room_chats = vec!["private-room".into()];
                }
            })
            .unwrap();
    }
    ctl.rooms().change(&pair.win.room, |room| {
        room.threads
            .insert(ids["Alpha"].clone(), "private-room".into());
    });
    let store = crate::agent::JournalStore::new(pair.roots[0].0.join("agent-journals"));
    for name in ["Alpha", "Beta", "Gamma", "Idle"] {
        let bot = ctl.bot_by_id(&ids[name]).unwrap();
        let backend = bot
            .home_handle
            .as_ref()
            .map(|h| h.backend)
            .unwrap_or(BackendId::ProviderCli(ProviderCliKind::ClaudeCode));
        let mut paths = bot.sessions.clone();
        if name == "Gamma" {
            paths.push("private-Gamma".into());
        }
        for path in paths {
            let id = ResumeHandle::new(backend, path.clone())
                .journal_id()
                .unwrap();
            let mut header = crate::agent::JournalHeader::new(id, backend);
            header.cwd = Some(bot.folder.clone().into());
            header.metadata.insert("catalogNativeId".into(), path);
            store.create_new(&header).unwrap();
        }
    }
    let mut state = world(&pair.win.chats);
    for name in ["Gamma", "Delta"] {
        let bot = ctl.bot_by_id(&ids[name]).unwrap();
        state["tabs"].as_array_mut().unwrap().push(tab(name,json!({"botChatId":bot.id,"cwd":bot.folder,"sessionPath":format!("private-{name}"),"failure":(name=="Delta").then_some("private-denial")})));
    }
    crate::ports::apply_state(
        ctl.host.port(),
        pair.win.version.fetch_add(1, Ordering::Relaxed),
        &state.to_string(),
    )
    .unwrap();
    let before = pair.win.record();
    pair.link.lock().unwrap().clear();
    let report=ctl.room_transfer(json!({"step":"preview","id":pair.win.room,"target":"to","mapping":mapping,"moveBots":moved,"leader":ids["Alpha"],"release":[],"paused":[ids["Idle"]]})).await.unwrap();
    let preview = &report["roomTransfer"];
    assert_eq!(preview["token"], "");
    let rows = preview["conversations"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    let chats = |name: &str| {
        rows.iter().find(|r| r["name"] == name).unwrap()["chats"]
            .as_array()
            .unwrap()
    };
    assert_eq!(chats("Alpha").len(), 2);
    assert!(chats("Alpha").iter().any(|c| c["kind"] == "room"));
    assert!(
        chats("Alpha")
            .iter()
            .any(|c| c["kind"] == "home" && c["provider"] == "claude_code")
    );
    assert_eq!(chats("Beta")[0]["provider"], "antigravity");
    assert_eq!(chats("Gamma")[0]["kind"], "other");
    assert_eq!(chats("Gamma")[0]["open"], true);
    assert_eq!(chats("Gamma")[0]["unavailable"], false);
    assert!(chats("Delta").is_empty());
    for (name, reason) in [("Gamma", "notSet"), ("Delta", "unverified")] {
        assert_eq!(
            rows.iter().find(|r| r["name"] == name).unwrap()["homeReason"],
            reason
        );
    }
    assert!(
        !preview["blockers"]
            .to_string()
            .contains("Gamma · Select and verify")
    );
    assert!(
        preview["blockers"]
            .to_string()
            .contains("Cannot verify all conversations together")
    );
    assert!(
        preview["blockers"]
            .to_string()
            .contains("Delta · Cannot verify")
    );
    assert!(!preview.to_string().contains("private-"));
    assert_eq!(pair.win.record(), before);
}

#[tokio::test]
async fn cached_home_handle_is_inaccessible_while_reserved_or_sealed() {
    use crate::agent::{BackendId, ResumeHandle, types::ProviderCliKind};
    use crate::agentctl::journal::ownership::{Claim, Ledger, Phase};
    let pair = seven_member_pair().await;
    for (host, name, phase) in [
        (&pair.win, "Alpha", Phase::Sealed),
        (&pair.mac, "Resident", Phase::Reserved),
    ] {
        let ctl = &host.control;
        let id = &host.ids[name];
        let path = "synthetic-home";
        let bot = ctl
            .bots()
            .change(id, |bot| {
                bot.sessions = vec![path.into()];
                bot.home = Some(path.into());
                bot.home_handle = Some(ResumeHandle {
                    native_id: path.into(),
                    backend: BackendId::ProviderCli(ProviderCliKind::Antigravity),
                    cwd: None,
                    checkpoint_cursor: None,
                    metadata: Default::default(),
                });
            })
            .unwrap();
        assert!(ctl.saved_native_bot_handle(id, path).is_ok());
        let claim = Claim {
            operation: "a".repeat(64),
            digest: "b".repeat(64),
            bots: [id.clone()].into(),
            room: pair.win.room.clone(),
            peer: "peer".into(),
        };
        {
            let mut bots = ctl.bots();
            Ledger::decide(bots.profile().unwrap(), &claim, phase).unwrap();
            // Simulate stale registration bytes after a crash, even on the
            // destination where a reservation normally precedes registration.
            bots.refresh_ownership();
            assert_eq!(bots.fenced_records(&claim), [bot]);
        }
        assert!(ctl.saved_native_bot_handle(id, path).is_err());
    }
}

#[tokio::test]
async fn group_attachment_checks_require_live_membership_regardless_of_reach() {
    let pair = Pair::new().await;
    let (win, mac) = (&pair.win, &pair.mac);
    let cy = &mac.ids["Cy"];
    let probe = json!({"action":"roomAttachmentCheck","room":win.room,"bot":cy,
        "kind":"post","id":"folder-post","request":"same","said":"unasked","device":"to"});
    let check = |request, device| win.control.bots_from(request, device, "to", None);
    for invalid in ["", "other", "from"] {
        assert!(check(probe.clone(), invalid).await.is_err());
    }
    let ack = check(probe.clone(), "to").await.unwrap();
    assert_eq!(ack["ready"], true);
    assert_eq!(ack["room"], win.room);
    assert_eq!(ack["bot"], *cy);
    assert!(ack["roster"].is_string());
    for (field, value) in [
        ("bot", &mac.ids["Dee"]),
        ("room", &win.record().name),
        ("mailId", &"stale".to_owned()),
    ] {
        let mut bad = probe.clone();
        bad[field] = json!(value);
        assert!(check(bad, "to").await.is_err());
    }
    let ask = json!({"action":"roomAttachmentCheck","kind":"ask","id":"mail","room":win.room,
        "bot":cy,"author":win.ids["Ada"],"device":"from"});
    let permission = |device| mac.control.bots_from(ask.clone(), device, "from", None);
    assert!(permission("other").await.is_err());
    assert_eq!(permission("from").await.unwrap()["ready"], true);
    mac.control.bots().change(cy, |bot| {
        bot.all_paired = Some(false);
        bot.reach = vec!["other".into()];
    });
    assert_eq!(permission("from").await.unwrap()["ready"], true);
    assert!(permission("other").await.is_err());
    assert!(mac.control.across().asked.is_empty());
    win.update(json!({"bots":[win.ids["Ada"],win.ids["Bo"]]}))
        .await;
    assert!(check(probe, "to").await.is_err());
    assert_eq!(win.record().messages.len(), 1);
}

#[tokio::test]
async fn group_folder_crosses_only_to_the_selected_room_chat_and_back() {
    let pair = Pair::new().await;
    let (win, mac) = (&pair.win, &pair.mac);
    let ada = win.home("Ada").await;
    let other = mac.home("Dee").await;
    let seed = |team: &Team, name: &str| {
        let dir =
            std::path::PathBuf::from(team.control.bot_named(name).unwrap().folder).join("docs");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("readme.txt"), b"ok").unwrap();
        std::fs::write(dir.join(".env"), b"excluded").unwrap();
        dir
    };
    let source = seed(win, "Ada");
    let post = |text: &str| {
        json!({"action":"post","room":win.room,"text":text,
        "attachments":[{"path":"docs"}],"request_id":"folder-one"})
    };
    let notice = win.tool(&ada, post("@Cy inspect")).await;
    assert!(
        notice.contains(".env") && notice.contains("may hold a secret"),
        "{notice}"
    );
    win.until("folder delivered", |team| team.last().turns[0].delivered)
        .await;
    let chat = win.record().threads[&mac.ids["Cy"]].clone();
    assert_ne!(chat, other);
    assert!(mac.mailed(&tab_id(&other)).is_empty());
    let mail = &mac.mailed(&tab_id(&chat))[0];
    assert!(mail.contains("received-attachments") && !mail.contains(".env"));
    assert!(!mail.contains(source.to_str().unwrap()));
    let ask = win.asked_there("roomAsk").remove(0);
    assert!(ask["groupFolders"]["receipts"][0].is_string());
    assert!(mail.contains("1 possible secret"));
    assert!(!ask.to_string().contains("received-attachments"));
    let mut wrong = ask.clone();
    wrong["mailId"] = json!("different");
    assert!(
        mac.control
            .bots_from(wrong, "from", "from", None)
            .await
            .is_err()
    );
    mac.show();
    let reply = seed(mac, "Cy");
    let answer = mac.tool(&chat, post("@Bo answer")).await;
    assert!(answer.contains(".env") && answer.contains("may hold a secret"));
    win.working(&["Bo"], 1).await;
    mac.tool(&chat, post("@Bo answer")).await;
    assert_eq!(win.record().last_seq, 3);
    assert_eq!(win.questions("Bo").len(), 1);
    let received = std::path::PathBuf::from(&win.last().member_files.unwrap().paths[0]);
    assert_ne!(received, reply);
    assert_eq!(std::fs::read(received.join("readme.txt")).unwrap(), b"ok");
    assert!(!received.join(".env").exists());
    assert!(!win.questions("Bo")[0].contains(reply.to_str().unwrap()));
    assert!(
        win.questions("Bo")[0].contains("1 possible secret")
            && !win.questions("Bo")[0].contains(".env")
    );
}

#[tokio::test]
async fn group_folder_one_way_requires_a_live_question_and_its_own_receipt() {
    let pair = Pair::new().await;
    let (win, mac) = (&pair.win, &pair.mac);
    let cy = &mac.ids["Cy"];
    mac.control
        .bots_remote(&json!({"device":"from","forget":true}));
    assert!(mac.control.across().copies.host("from").is_none());
    let home = win.home("Ada").await;
    let root = std::path::PathBuf::from(win.control.bot_named("Ada").unwrap().folder);
    std::fs::create_dir(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/note"), b"one way").unwrap();
    let gate = mac.control.room_gate(&win.room, cy).lock_owned().await;
    win.tool(&home, json!({"action":"post","room":win.room,"text":"@Cy inspect","attachments":[{"path":"docs"}]})).await;
    let mail = win.mail(2, cy);
    win.until("owner confirmed the queued question", |team| {
        mac.kept(&mail) && !team.asked_there("roomAskState").is_empty()
    })
    .await;
    let live = win.asked_there("roomAskState").remove(0);
    // Drive each subsequent poll explicitly while the automatic watcher is offline.
    win.goes_offline("to");
    let original = win.asked_there("roomAsk").remove(0);
    let receive = |request, device| mac.control.bots_from(request, device, "from", None);
    assert!(receive(original.clone(), "other").await.is_err());
    for key in ["folderRoute", "receipts", "author"] {
        let mut bad = original.clone();
        bad["groupFolders"][key] = Value::Null;
        assert!(receive(bad, "from").await.is_err());
    }
    let mut wrong = original.clone();
    wrong["groupFolders"]["receipts"][0] = json!("different");
    assert!(receive(wrong, "from").await.is_err());
    let mut changed = original.clone();
    changed["id"] = json!(mac.ids["Dee"]);
    assert!(receive(changed, "from").await.is_err());
    let state = json!({"action":"roomAskState","room":win.room,"id":cy,"mailId":mail});
    mac.show();
    drop(gate);
    let chat = receive(state.clone(), "from").await.unwrap()["chat"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(mac.kept(&mail));
    assert!(mac.mailed(&tab_id(&chat)).is_empty());
    assert_eq!(live["folderRoute"], original["groupFolders"]["folderRoute"]);
    receive(live.clone(), "from").await.unwrap();
    receive(live, "from").await.unwrap();
    let messages = mac.mailed(&tab_id(&chat));
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("received-attachments"));
}

#[tokio::test]
async fn group_folder_final_ask_waits_before_acceptance_or_recovers_the_receipt() {
    for (cut, paused) in [
        ("ask-roster", false),
        ("ask-roster", true),
        ("ask-reply", false),
        ("ask-duplicate", false),
    ] {
        let mut pair = Pair::new().await;
        pair.reopen_source(cut).await;
        let (win, mac) = (&pair.win, &pair.mac);
        let cy = &mac.ids["Cy"];
        let home = win.home("Ada").await;
        let root = std::path::PathBuf::from(win.control.bot_named("Ada").unwrap().folder);
        std::fs::create_dir(root.join("docs")).unwrap();
        win.tool(
            &home,
            json!({"action":"post","room":win.room,"text":"@Cy inspect",
            "attachments":[{"path":"docs"}]}),
        )
        .await;
        let mail = win.mail(2, cy);
        win.until("final ask", |team| !team.asked_there("roomAsk").is_empty())
            .await;
        if cut == "ask-roster" {
            let gate = win.control.room_gate(&win.room, cy).lock_owned().await;
            let waiting = win.turn_of(2);
            assert!(waiting.open() && !waiting.awaiting_receipt && !waiting.delivered);
            assert!(!mac.kept(&mail));
            assert!(mac.control.across().asked.is_empty());
            // Changing the old device list cannot interrupt delivery. Pausing the recipient still can.
            mac.control.bots().change(cy, |bot| {
                bot.all_paired = Some(false);
                bot.reach = vec!["other".into()];
                bot.paused = paused;
            });
            mac.follows("to", "from", win).await;
            drop(gate);
            win.control.settle_rooms().await;
        }
        if paused {
            win.until("recipient paused", |team| !team.turn_of(2).open())
                .await;
            assert_eq!(win.turn_of(2).state, "failed");
            assert_eq!(win.asked_there("roomAsk").len(), 1);
            assert!(mac.control.across().asked.is_empty());
            continue;
        }
        win.until("confirmed receipt", |team| team.turn_of(2).delivered)
            .await;
        let asks = win.asked_there("roomAsk");
        assert_eq!(asks.len(), if cut == "ask-roster" { 2 } else { 1 });
        assert!(
            asks.iter()
                .all(|ask| ask["mailId"] == mail && ask["id"] == *cy)
        );
        if cut != "ask-roster" {
            assert!(
                win.asked_there("roomAskState")
                    .iter()
                    .any(|state| state["mailId"] == mail)
            );
        }
        let chat = win.record().threads[cy].clone();
        let messages = mac.mailed(&tab_id(&chat));
        assert_eq!(messages.len(), 1);
        assert!(messages[0].contains("received-attachments"));
        mac.change_chat(&chat, |row| row.last = json!({"id":1,"stopReason":"stop"}));
        win.post("@Cy follow up").await;
        win.until("following question", |team| team.turn_of(3).delivered)
            .await;
        let messages = mac.mailed(&tab_id(&chat));
        assert_eq!(messages.len(), 2);
        assert!(messages[1].contains("follow up"));
    }
}

#[tokio::test]
async fn group_folder_waits_for_the_original_hosts_fresh_membership() {
    for removed in [false, true] {
        let pair = Pair::new().await;
        let (win, mac) = (&pair.win, &pair.mac);
        let cy = &mac.ids["Cy"];
        let gate = mac.control.room_gate(&win.room, cy).lock_owned().await;
        let home = win.home("Ada").await;
        let root = std::path::PathBuf::from(win.control.bot_named("Ada").unwrap().folder);
        std::fs::create_dir(root.join("docs")).unwrap();
        win.tool(
            &home,
            json!({"action":"post","room":win.room,"text":"@Cy inspect",
            "attachments":[{"path":"docs"}]}),
        )
        .await;
        let mail = win.mail(2, cy);
        win.until("queued question", |team| {
            mac.kept(&mail) && team.last().turns[0].delivered
        })
        .await;
        win.goes_offline("to");
        let state = json!({"action":"roomAskState","room":win.room,"id":cy,"mailId":mail});
        let poll = |device| mac.control.bots_from(state.clone(), device, "from", None);
        mac.show();
        mac.goes_offline("from");
        drop(gate);
        assert!(poll("other").await.is_err());
        let chat = poll("from").await.unwrap()["chat"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(mac.kept(&mail));
        assert!(mac.mailed(&tab_id(&chat)).is_empty());
        mac.control
            .bots_remote(&json!({"device":"from","name":"from","online":true}));
        poll("from").await.unwrap();
        assert!(mac.kept(&mail));
        assert!(mac.mailed(&tab_id(&chat)).is_empty());
        if removed {
            win.control
                .rooms()
                .change(&win.room, |room| room.members.retain(|id| id != cy));
        }
        mac.follows("to", "from", win).await;
        poll("from").await.unwrap();
        poll("from").await.unwrap();
        if removed {
            assert!(!mac.kept(&mail));
            assert!(mac.mailed(&tab_id(&chat)).is_empty());
        } else {
            let messages = mac.mailed(&tab_id(&chat));
            assert_eq!(messages.len(), 1);
            assert!(messages[0].contains("received-attachments"));
        }
    }
}

#[tokio::test]
async fn group_folder_answer_retries_keep_the_first_handoff_and_question() {
    for explicit in [false, true] {
        let pair = Pair::new().await;
        let win = &pair.win;
        win.post("@Ada first").await;
        win.working(&["Ada"], 1).await;
        let chat = win.thread("Ada");
        let docs =
            std::path::PathBuf::from(win.control.bot_named("Ada").unwrap().folder).join("docs");
        std::fs::create_dir(&docs).unwrap();
        let file = docs.join("note");
        std::fs::write(&file, b"one").unwrap();
        let mut post = json!({"action":"post","room":win.room,"text":"@Cy inspect",
            "attachments":[{"path":"docs"}]});
        if explicit {
            post["request_id"] = json!("reply");
        }
        win.tool(&chat, post.clone()).await;
        win.until("first handoff", |team| team.last().turns[0].delivered)
            .await;
        let first = win.last();
        assert_eq!(first.root, 2);
        assert_eq!(first.turns[0].bot, pair.mac.ids["Cy"]);
        assert!(first.member_files.as_ref().unwrap().request.contains('.'));
        win.tool(&chat, post.clone()).await;
        assert_eq!(win.record().last_seq, first.seq);
        assert_eq!(win.asked_there("roomAsk").len(), 1);

        std::fs::write(&file, b"two").unwrap();
        let tab = tab_id(&chat);
        let changed = win.control.run(&tab, "momo_room", post.clone(), None).await;
        assert_eq!(changed.is_error, explicit, "{}", changed.text);
        if !explicit {
            assert_ne!(win.last().id, first.id);
            win.tool(&chat, post.clone()).await;
        }
        assert_eq!(win.record().last_seq, first.seq + u64::from(!explicit));
        std::fs::write(&file, b"one").unwrap();
        win.tool(&chat, post.clone()).await;
        assert_eq!(win.record().last_seq, first.seq + u64::from(!explicit));

        win.says("Ada", "NO_REPLY").await;
        win.post("@Ada second").await;
        win.working(&["Ada"], 2).await;
        let second = win.last().seq;
        let other = win.control.run(&tab, "momo_room", post, None).await;
        assert_eq!(other.is_error, explicit, "{}", other.text);
        assert_eq!(win.record().last_seq, second + u64::from(!explicit));
        assert_eq!(win.last().root, second);
    }
}

#[tokio::test]
async fn group_folder_host_posts_new_contents_only_for_an_implicit_request() {
    let pair = Pair::new().await;
    let win = &pair.win;
    let home = win.home("Ada").await;
    let tab = tab_id(&home);
    let docs = std::path::PathBuf::from(win.control.bot_named("Ada").unwrap().folder).join("docs");
    std::fs::create_dir(&docs).unwrap();
    let file = docs.join("note");
    std::fs::write(&file, b"one").unwrap();
    let mut post = json!({"action":"post","room":win.room,"text":"@Cy inspect","attachments":[{"path":"docs"}]});
    win.tool(&home, post.clone()).await;
    win.until("initial copy", |team| team.last().turns[0].delivered)
        .await;
    win.tool(&home, post.clone()).await;
    assert_eq!(win.record().last_seq, 2);
    std::fs::write(&file, b"two").unwrap();
    win.tool(&home, post.clone()).await;
    assert_eq!(win.record().last_seq, 3);
    post["request_id"] = json!("pinned");
    win.tool(&home, post.clone()).await;
    win.tool(&home, post.clone()).await;
    std::fs::write(&file, b"new").unwrap();
    assert!(
        win.control
            .run(&tab, "momo_room", post.clone(), None)
            .await
            .is_error
    );
    std::fs::write(&file, b"two").unwrap();
    post["text"] = json!("@Cy different");
    assert!(
        win.control
            .run(&tab, "momo_room", post, None)
            .await
            .is_error
    );
    assert_eq!(win.record().last_seq, 4);
}

#[tokio::test]
async fn group_folder_retry_binds_the_remote_post_to_the_packed_contents() {
    let pair = Pair::new().await;
    let (win, mac) = (&pair.win, &pair.mac);
    let home = mac.home("Cy").await;
    let docs = std::path::PathBuf::from(mac.control.bot_named("Cy").unwrap().folder).join("docs");
    std::fs::create_dir(&docs).unwrap();
    let file = docs.join("note");
    std::fs::write(&file, b"one").unwrap();
    let mut post =
        json!({"action":"post","room":win.room,"text":"review","attachments":[{"path":"docs"}]});
    mac.tool(&home, post.clone()).await;
    mac.tool(&home, post.clone()).await;
    assert_eq!(win.record().last_seq, 2);
    std::fs::write(&file, b"two").unwrap();
    mac.tool(&home, post.clone()).await;
    assert_eq!(win.record().last_seq, 3);
    let copy = |post: RoomMessage| {
        std::path::PathBuf::from(&post.member_files.unwrap().paths[0]).join("note")
    };
    assert_eq!(std::fs::read(copy(win.last())).unwrap(), b"two");
    post["request_id"] = json!("pinned");
    mac.tool(&home, post.clone()).await;
    mac.tool(&home, post.clone()).await;
    let mut replay = mac.asked_there("roomAttachmentPost").pop().unwrap();
    let receive = |request| win.control.bots_from(request, "to", "to", None);
    assert_eq!(receive(replay.clone()).await.unwrap()["posted"], true);
    replay["receipt"] = json!("another-copy");
    assert!(receive(replay).await.is_err());
    let tab = tab_id(&home);
    let send = |args| mac.control.run(&tab, "momo_room", args, None);
    let mut changed = post.clone();
    changed["text"] = json!("different");
    assert!(send(changed).await.is_error);
    std::fs::write(&file, b"new").unwrap();
    assert!(send(post.clone()).await.is_error);
    std::fs::write(&file, b"two").unwrap();
    std::fs::create_dir(docs.join("empty")).unwrap();
    assert!(send(post).await.is_error);
    assert_eq!(win.record().last_seq, 4);
    assert_eq!(std::fs::read(copy(win.last())).unwrap(), b"two");
}

#[tokio::test]
async fn interrupted_group_folder_cannot_publish_text_from_an_incomplete_receipt() {
    use momo_remote::remote::attachments::{Answer, Command, Folders, Reply, Request, Source};
    let pair = Pair::new().await;
    let (win, mac) = (&pair.win, &pair.mac);
    let root = std::path::PathBuf::from(mac.control.bot_named("Cy").unwrap().folder);
    std::fs::create_dir(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/readme.txt"), b"still here").unwrap();
    let folders = Folders::pack(root.clone(), vec!["docs".into()])
        .await
        .unwrap();
    let offer = folders.packed.offer().clone();
    let mut target = json!({"action":"roomAttachmentCheck","kind":"post","said":"unasked",
        "room":win.room,"bot":mac.ids["Cy"],"id":"interrupted","request":"one"});
    let send = |request| win.control.bots_from(request, "to", "to", None);
    target["roster"] = send(target.clone()).await.unwrap()["roster"].clone();
    let receipt = "a".repeat(40);
    let step = |command| {
        let mut request = target.clone();
        request["action"] = json!("roomAttachmentStep");
        request["step"] = json!(Request {
            id: receipt.clone(),
            command
        });
        send(request)
    };
    let before = win.record().last_seq;
    for command in [
        Command::Begin {
            offer: offer.clone(),
        },
        Command::Resume { offer },
        Command::Cancel,
    ] {
        let cancelled = matches!(command, Command::Cancel);
        let answer: Answer = serde_json::from_value(step(command).await.unwrap()).unwrap();
        assert_eq!(
            answer.reply,
            if cancelled {
                Reply::Cancelled
            } else {
                Reply::Ready { received: 0 }
            }
        );
        let mut post = target.clone();
        post["action"] = json!("roomAttachmentPost");
        post["receipt"] = json!(receipt);
        post["text"] = json!("@Ada inspect");
        assert!(send(post).await.is_err());
        assert_eq!(win.record().last_seq, before);
        assert!(win.record().threads.is_empty());
    }
    assert_eq!(
        std::fs::read(root.join("docs/readme.txt")).unwrap(),
        b"still here"
    );
}

#[tokio::test]
async fn owner_group_folder_checks_the_host_receipt_before_posting_or_forwarding() {
    use momo_remote::remote::attachments::{self as wire, Folders};
    #[derive(Clone)]
    struct Owner(AgentControl, Value);
    impl wire::Sink for Owner {
        async fn ask(&self, step: wire::Request) -> Result<wire::Answer, wire::Refusal> {
            let mut request = self.1.clone();
            request["action"] = json!("roomAttachmentStep");
            request["kind"] = json!("owner");
            request["step"] = json!(step);
            let answer = self.0.bots_from(request, "to", "to", None).await.unwrap();
            assert!(!answer.to_string().contains("received-attachments"));
            Ok(serde_json::from_value(answer).unwrap())
        }
    }
    let pair = Pair::new().await;
    let (win, mac) = (&pair.win, &pair.mac);
    let root = pair.roots[1].0.canonicalize().unwrap();
    let source = root.join("manuals");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("intro.txt"), b"test").unwrap();
    std::fs::write(source.join(".env"), b"excluded").unwrap();
    win.control.bots().change(&win.ids["Bo"], |bot| {
        bot.all_paired = Some(false);
        bot.reach.clear();
    });
    let mut draft = json!({"action":"roomFolderPlan","id":win.room,"device":"from","messageId":"owner-mac","text":"@Bo instructions"});
    let confirmed = mac.control.bots_command(draft.clone()).await.unwrap();
    assert_eq!(confirmed["remote"], true);
    let plan = confirmed["plan"].as_str().unwrap();
    draft["plan"] = json!(plan);
    let mut post = draft.clone();
    post["action"] = json!("roomPost");
    post["folderPlan"] = json!(plan);
    post["folders"] = json!([{"transferId":"not-ready","omitted":wire::Omissions::default()}]);
    assert!(mac.control.bots_command(post.clone()).await.is_err());
    assert_eq!(win.record().last_seq, 1);
    post["folders"] = json!([{"path":source}]);
    assert!(mac.control.bots_command(post.clone()).await.is_err());
    assert!(mac.asked_there("roomPost").is_empty());
    let mut folders = Folders::pack(root, vec!["manuals".into()]).await.unwrap();
    let done = wire::deliver(
        &mut folders.packed,
        &Owner(win.control.clone(), draft.clone()),
        "to",
        plan,
        wire::Timing::default(),
        |_| {},
    )
    .await
    .unwrap();
    post["folders"] = json!([{"transferId":done.id,"omitted":done.omitted}]);
    let mut changed = post.clone();
    changed["text"] = json!("@Ada instructions");
    assert!(mac.control.bots_command(changed.clone()).await.is_err());
    assert!(win.record().threads.is_empty());
    changed["folderPlan"]=mac.control.bots_command(json!({"action":"roomFolderPlan","device":"from","id":win.room,"messageId":"owner-mac","text":"@Ada instructions"})).await.unwrap()["plan"].clone();
    assert!(mac.control.bots_command(changed).await.is_err());
    assert!(win.record().threads.is_empty());
    mac.control.bots_command(post.clone()).await.unwrap();
    win.working(&["Bo"], 1).await;
    mac.control.bots_command(post).await.unwrap();
    assert_eq!(win.record().last_seq, 2);
    let questions = win.questions("Bo");
    assert_eq!(questions.len(), 1);
    assert!(
        questions[0].contains("received-attachments") && questions[0].contains("1 possible secret")
    );
    assert!(!questions[0].contains(".env") && !questions[0].contains(source.to_str().unwrap()));
    assert!(win.questions("Ada").is_empty());
    assert!(
        mac.asked_there("roomPost")
            .iter()
            .all(|p| p["attachments"] == json!([null]))
    );
}

#[tokio::test]
async fn owner_group_folder_reaches_a_remote_member_only_from_completed_copies() {
    use momo_remote::remote::attachments::{self as wire, Folders};
    use momo_remote::web::uploads::LOCAL_DEVICE;
    let pair = Pair::new().await;
    let (win, mac) = (&pair.win, &pair.mac);
    let root = pair.roots[0].0.canonicalize().unwrap();
    let mut post = json!({"action":"roomFolderPlan","id":win.room,"messageId":"owner-win","text":"@Cy inspect"});
    let check = win.control.bots_command(post.clone()).await.unwrap();
    assert_eq!(check["remote"], true);
    let plan = check["plan"].as_str().unwrap();
    let sink = LocalStore(
        wire::Store::new(&pair.roots[0].0),
        plan.into(),
        LOCAL_DEVICE.into(),
    );
    let mut receipts = Vec::new();
    for name in ["manuals", "drawings"] {
        std::fs::create_dir(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("readme.txt"), b"test").unwrap();
        std::fs::write(root.join(name).join(".env"), b"excluded").unwrap();
        let mut folders = Folders::pack(root.clone(), vec![name.into()])
            .await
            .unwrap();
        let done = wire::deliver(
            &mut folders.packed,
            &sink,
            LOCAL_DEVICE,
            plan,
            wire::Timing::default(),
            |_| {},
        )
        .await
        .unwrap();
        receipts.push(json!({"transferId":done.id,"omitted":done.omitted}));
        std::fs::rename(root.join(name), root.join(format!("moved-{name}"))).unwrap();
    }
    post["action"] = json!("roomPost");
    post["folderPlan"] = json!(plan);
    post["folders"] = json!(receipts);
    let mut bad = post.clone();
    bad["folders"][1]["transferId"] = json!("not-confirmed");
    assert!(win.control.bots_command(bad).await.is_err());
    assert!(win.asked_there("roomAsk").is_empty());
    assert_eq!(win.record().last_seq, 1);
    win.control.bots_command(post.clone()).await.unwrap();
    win.until("folder delivered", |team| team.last().turns[0].delivered)
        .await;
    win.control.bots_command(post).await.unwrap();
    let chat = &win.record().threads[&mac.ids["Cy"]];
    let mail = mac.mailed(&tab_id(chat));
    assert_eq!(mail.len(), 1);
    assert!(
        mail[0].contains("manuals")
            && mail[0].contains("drawings")
            && mail[0].contains("2 possible secrets")
    );
    assert!(!mail[0].contains(root.to_str().unwrap()) && !mail[0].contains(".env"));
    assert!(win.questions("Ada").is_empty() && win.questions("Bo").is_empty());
    assert_eq!(win.asked_there("roomAsk").len(), 1);
}

#[derive(Clone)]
struct LocalStore(momo_remote::remote::attachments::Store, String, String);
impl momo_remote::remote::attachments::Sink for LocalStore {
    async fn ask(
        &self,
        step: momo_remote::remote::attachments::Request,
    ) -> Result<momo_remote::remote::attachments::Answer, momo_remote::remote::attachments::Refusal>
    {
        Ok(self.0.answer(&self.2, &self.1, step).await)
    }
}
#[tokio::test]
async fn a_paired_tab_group_folder_is_kept_by_the_host_before_posting() {
    use momo_remote::remote::attachments::{self as wire, Folders};
    let root = Scratch::new();
    accounts(&root);
    let chats = Chats::default();
    let answer = Arc::new(Mutex::new(json!({"ok":false})));
    let response = answer.clone();
    let ordinary = fake(&chats);
    let (control, asked) = rig_files(
        world(&chats),
        Caps::default(),
        &kept_files(&root),
        bots_main(Mails::default(), move |method, args| {
            if method == "folderKeep" {
                Some(response.lock().unwrap().clone())
            } else {
                ordinary(method, args)
            }
        }),
    );
    let team = Team::over(control, asked, chats, &["Ada"]).await;
    team.rex(&["Ada", "Rex"]).await;
    let world = json!({"enabled":true,"manageEnabled":true,"scheduleDevices":[""],
        "tabs":[tab("home",json!({"cwd":"/h/rex","device":"dev-a","sessionPath":"/h/rex.jsonl"}))],
        "windowOf":{"home":"w"}});
    crate::ports::apply_state(team.control.host.port(), 50, &world.to_string()).unwrap();
    let args = json!({"action":"post","room":"Team","text":"@Ada look","attachments":[{"path":"docs"}],"request_id":"paired-post"});
    let send = || team.control.run("home", "momo_room", args.clone(), None);
    let failed = send().await;
    assert!(failed.is_error);
    assert_eq!(team.record().last_seq, 0);
    let call = team
        .asked
        .lock()
        .unwrap()
        .iter()
        .find(|(method, _)| method == "folderKeep")
        .map(|(_, args)| args.clone())
        .expect(&failed.text);
    assert_eq!(call["callerExpected"]["device"], "dev-a");
    assert_eq!(call["foldersOnly"], true);
    let sender = json!(["dev-a", "session-digest"]).to_string();
    let destination = json!(["group", call["destination"]]).to_string();
    let source = Scratch::new();
    std::fs::create_dir(source.0.join("docs")).unwrap();
    std::fs::write(source.0.join("docs/a.txt"), b"contents").unwrap();
    std::fs::write(source.0.join("docs/.env"), b"excluded").unwrap();
    let mut folders = Folders::pack(source.0.clone(), vec!["docs".into()])
        .await
        .unwrap();
    let sink = LocalStore(
        wire::Store::new(&root.0),
        destination.clone(),
        sender.clone(),
    );
    let done = wire::deliver(
        &mut folders.packed,
        &sink,
        &sender,
        &destination,
        wire::Timing::default(),
        |_| {},
    )
    .await
    .unwrap();
    *answer.lock().unwrap() = json!({"ok":true,"copied":true,"sender":sender,"destination":destination,
        "folders":[{"file":false}],"id":done.id,"omitted":done.omitted});
    let posted = send().await;
    assert!(!posted.is_error, "{}", posted.text);
    team.working(&["Ada"], 1).await;
    let mail = &team.questions("Ada")[0];
    assert!(mail.contains("received-attachments") && !mail.contains("/h/rex"));
    assert!(mail.contains("1 possible secret") && !mail.contains(".env"));
    assert!(!send().await.is_error);
    std::fs::write(source.0.join("docs/a.txt"), b"modified").unwrap();
    let mut changed = Folders::pack(source.0.clone(), vec!["docs".into()])
        .await
        .unwrap();
    let changed = wire::deliver(
        &mut changed.packed,
        &sink,
        &sender,
        &destination,
        wire::Timing::default(),
        |_| {},
    )
    .await
    .unwrap();
    assert_ne!(changed.id, done.id);
    answer.lock().unwrap()["id"] = json!(changed.id);
    assert!(send().await.is_error);
    assert_eq!(team.record().last_seq, 1);
}

/// The desktop selection is the only approval in this test. The room receives
/// an opaque receipt, never the list of names or an approval capability.
async fn selected_owner_folder(pair: &Pair, approve: bool) -> (Value, std::path::PathBuf) {
    use momo_remote::remote::attachments::{self as wire, Selection};
    use momo_remote::web::uploads::LOCAL_DEVICE;
    let win = &pair.win;
    let root = pair.roots[0].0.canonicalize().unwrap();
    let folder = root.join("project");
    std::fs::create_dir_all(folder.join("target")).unwrap();
    std::fs::create_dir(folder.join("node_modules")).unwrap();
    for (name, data) in [
        ("readme", "original"),
        (".env", "approved"),
        ("target/output", "included"),
        ("node_modules/cache", "unselected"),
    ] {
        std::fs::write(folder.join(name), data).unwrap();
    }
    let mut post = json!({"action":"roomFolderPlan","id":win.room,"messageId":"owner-selection","text":"@Cy review"});
    let checked = win.control.bots_command(post.clone()).await.unwrap();
    let plan = checked["plan"].as_str().unwrap();
    let id = "preview-owner";
    let included = if approve {
        vec!["project/target".to_string()]
    } else {
        Vec::new()
    };
    let selection = Selection::scan(
        root,
        vec!["project".into()],
        included.into_iter().collect(),
        id.into(),
        plan.into(),
    )
    .await
    .unwrap();
    let mut packed = if approve {
        let desktop =
            serde_json::from_value(json!({"window":1,"key":"w1","nativeWindow":true})).unwrap();
        selection
            .pack_confirmed(&desktop, id, plan, &["project/.env".into()])
            .await
            .unwrap()
    } else {
        selection.pack().await.unwrap()
    };
    let sink = LocalStore(
        wire::Store::new(&pair.roots[0].0),
        plan.into(),
        LOCAL_DEVICE.into(),
    );
    let done = wire::deliver(
        &mut packed,
        &sink,
        LOCAL_DEVICE,
        plan,
        wire::Timing::default(),
        |_| {},
    )
    .await
    .unwrap();
    let copy = std::path::PathBuf::from(done.directory).join("project");
    assert_eq!(copy.join(".env").exists(), approve);
    assert_eq!(copy.join("target/output").exists(), approve);
    assert!(!copy.join("node_modules").exists());
    post["action"] = json!("roomPost");
    post["folderPlan"] = json!(plan);
    post["folders"] = json!([{"transferId":done.id,"omitted":done.omitted}]);
    (post, copy)
}

#[tokio::test]
async fn owner_selection_survives_the_group_host_without_approving_anything_else() {
    let pair = Pair::new().await;
    let (post, _) = selected_owner_folder(&pair, true).await;
    let win = &pair.win;
    win.control.bots_command(post).await.unwrap();
    win.until("owner selection settled", |team| {
        let last = team.last();
        let t = &last.turns[0];
        t.delivered || !t.open()
    })
    .await;
    assert!(
        win.last().turns[0].delivered,
        "{:?}",
        win.last().turns[0].error
    );
    let chat = &win.record().threads[&pair.mac.ids["Cy"]];
    let mail = pair.mac.mailed(&tab_id(chat));
    assert_eq!(mail.len(), 1);
    assert!(mail[0].contains("1 regenerable folder") && !mail[0].contains(".env"));
    let desktop =
        serde_json::from_value(json!({"window":1,"key":"w1","nativeWindow":true})).unwrap();
    let items = momo_remote::remote::attachments::Store::new(&pair.roots[1].0)
        .list(&desktop)
        .await
        .unwrap();
    let received = items
        .iter()
        .find_map(|item| item.directory.as_ref())
        .unwrap()
        .join("project");
    assert_eq!(std::fs::read(received.join(".env")).unwrap(), b"approved");
    assert_eq!(
        std::fs::read(received.join("target/output")).unwrap(),
        b"included"
    );
    assert!(!received.join("node_modules").exists());
}

#[tokio::test]
async fn owner_selection_never_relays_a_changed_received_file() {
    let pair = Pair::new().await;
    let (post, copy) = selected_owner_folder(&pair, false).await;
    std::fs::write(copy.join("readme"), b"modified").unwrap();
    let win = &pair.win;
    if win.control.bots_command(post).await.is_ok() {
        win.until("changed copy settled", |team| {
            let last = team.last();
            let t = &last.turns[0];
            t.delivered || !t.open()
        })
        .await;
        assert!(!win.last().turns[0].delivered);
    }
    assert!(win.asked_there("roomAttachmentStep").is_empty());
    assert!(win.asked_there("roomAsk").is_empty());
}

#[tokio::test]
async fn group_folder_bot_relay_preserves_counts_and_rejects_a_changed_copy() {
    for changed in [false, true] {
        let mut three = super::paired::Three::new().await;
        let home = three.mini.home("Rex").await;
        three.mac.follows("Mac", "Mini", &three.mini).await;
        three.mac.follows("Mac", "Desk", &three.desk).await;
        three.mac.group(&["Rex", "Uma"]).await;
        let (host, sender, recipient) = (&three.mac, &three.mini, &three.desk);
        sender.follows("Mini", "Mac", host).await;
        recipient.follows("Desk", "Mac", host).await;
        let root =
            std::path::PathBuf::from(sender.control.bot_named("Rex").unwrap().folder).join("docs");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("plain"), b"original").unwrap();
        std::fs::write(root.join(".env"), b"excluded").unwrap();
        let hold = host
            .control
            .room_gate(&host.room, &recipient.ids["Uma"])
            .lock_owned()
            .await;
        let post = json!({"action":"post","room":host.room,"text":"@Uma review","request_id":"relay","attachments":[{"path":"docs"}]});
        let result = sender.tool(&home, post).await;
        assert!(result.contains(".env"));
        let files = host.last().member_files.unwrap();
        let copy = std::path::Path::new(&files.paths[0]);
        assert!(!copy.join(".env").exists());
        if changed {
            std::fs::write(copy.join("plain"), b"modified").unwrap();
        }
        drop(hold);
        host.until("relay result", |t| {
            let last = t.last();
            let turn = &last.turns[0];
            turn.delivered || !turn.open()
        })
        .await;
        if changed {
            assert_eq!(host.last().turns[0].state, "failed");
            assert!(host.asked_there("roomAttachmentStep").is_empty());
            assert!(host.asked_there("roomAsk").is_empty());
        } else {
            assert!(
                host.last().turns[0].delivered,
                "{:?}",
                host.last().turns[0].error
            );
            let (_, mail) = three.asked("Uma").await;
            assert_eq!(mail.matches("1 possible secret").count(), 1);
            assert!(!mail.contains(".env") && !mail.contains(copy.to_str().unwrap()));
            assert_eq!(
                host.asked_there("roomAsk")[0]["groupFolders"]["omitted"]["secrets"],
                1
            );
        }
    }
}

#[tokio::test]
async fn work_of_a_retained_member_follows_the_confirmed_move_only() {
    let mut pair = Pair::new().await;
    let origin = crate::agentctl::journal::rooms::GroupOrigin {
        room: pair.win.room.clone(),
        bot: pair.win.ids["Bo"].clone(),
        seq: 1,
        created_at: pair.win.record().created_at.clone(),
        host: None,
    };
    let replaced = crate::agentctl::journal::rooms::GroupOrigin {
        bot: pair.win.ids["Ada"].clone(),
        ..origin.clone()
    };
    let approved = pair.confirm().await;
    let answer = pair.win.control.room_transfer(approved).await.unwrap();
    assert_eq!(answer["roomTransfer"]["phase"], "moved", "{answer}");
    pair.reopen_target().await;
    pair.win.follows("from", "to", &pair.mac).await;
    pair.mac.follows("to", "from", &pair.win).await;
    assert!(
        !pair
            .win
            .control
            .group_followup(&replaced, "task", "old bot")
            .await
            .unwrap()
    );
    assert!(
        pair.win
            .control
            .group_followup(&origin, "task", "private input")
            .await
            .unwrap()
    );
    let question = pair.mac.last();
    assert_eq!(question.turns[0].bot, origin.bot);
    assert!(question.turns[0].followup.is_some());
    assert!(question.text.is_empty());
    assert!(pair.win.control.rooms().find(&origin.room).is_none());
}
