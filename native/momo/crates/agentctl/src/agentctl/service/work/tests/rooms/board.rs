//! Run the public tool in registered bot chats on paired test cores.

use super::paired::{Link, computer};
use super::*;

impl Team {
    async fn board_call(&self, chat: &str, args: Value, error: bool) -> String {
        let out = self
            .control
            .run(&tab_id(chat), "momo_item", args.clone(), None)
            .await;
        assert_eq!(out.is_error, error, "{args} returned {}", out.text);
        out.text
    }

    async fn board(&self, chat: &str, args: Value) -> Value {
        let text = self.board_call(chat, args, false).await;
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("{text}"))
    }

    async fn task(&self, chat: &str, name: &str, title: &str) -> String {
        self.board_call(
            chat,
            json!({
                "action":"add","title":title,"done_means":format!("verify {title}"),
            }),
            false,
        )
        .await;
        self.control
            .items()
            .find(&self.ids[name], "1")
            .unwrap()
            .unwrap()
            .id
            .clone()
    }
}

#[tokio::test]
async fn only_the_room_chat_tags_an_item_even_while_home_and_the_room_are_both_open() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Rex"]).await;
    let home = team.home("Ada").await;
    team.post("@Ada ship").await;
    team.working(&["Ada"], 1).await;
    team.until("delivered", Team::turns_delivered).await;
    let id = team.task(&team.thread("Ada"), "Ada", "Ship").await;
    team.board_call(&home, json!({"action":"add","title":"Private"}), false)
        .await;
    let row = team.control.items().committed_get(&id).unwrap();
    let origin = row.group_origin().unwrap();
    assert!(origin.host.is_none());
    assert_eq!(origin.bot, team.ids["Ada"]);
    assert_eq!(origin.room, team.room);
    assert_eq!(origin.seq, 1);
    {
        let store = team.control.items();
        let private = store.find(&team.ids["Ada"], "2").unwrap().unwrap();
        assert!(private.group_origin().is_none());
    }
    team.board_call(
        &home,
        json!({"action":"set","item":id,"status":"working"}),
        false,
    )
    .await;
    let resumed = team.control.items().committed_get(&id).unwrap();
    assert!(resumed.group_origin().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_question_stores_the_asking_computer_on_the_bots_own_board() {
    let mut three = super::paired::Three::new().await;
    three.mini.home("Rex").await;
    three.hear();
    three.mac.group(&["Rex", "Uma"]).await;
    three.mac.post("@Rex verify").await;
    let (chat, _) = three.asked("Rex").await;
    three.mini.change_chat(&chat, |chat| chat.busy = true);
    three
        .mac
        .until("paired question delivered", Team::turns_delivered)
        .await;
    let id = three.mini.task(&chat, "Rex", "Verify").await;
    let row = three.mini.control.items().committed_get(&id).unwrap();
    let origin = row.group_origin().unwrap();
    assert_eq!(origin.host.as_deref(), Some("Mac"));
    assert_eq!(origin.bot, three.mini.ids["Rex"]);
    assert_eq!(origin.room, three.mac.room);
    assert_eq!(origin.seq, three.mac.last().seq);
}

#[tokio::test]
async fn add_suggests_one_open_check_on_the_same_board_without_changing_either_item() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Rex"]).await;
    let ada = team.home("Ada").await;
    let rex = team.home("Rex").await;
    let add = |title: &str| json!({"action":"add", "title":title});
    let title = "[조사] Web v2.1.0 배포 후 확인";
    let newer = "[조사] Web v2.2.0 배포 후 확인";
    team.board_call(&rex, add(title), false).await;
    let first = team.board_call(&ada, add(title), false).await;
    assert!(!first.contains("Compare open"), "{first}");
    team.board_call(
        &ada,
        json!({"action":"set","item":"1","wait":"smoke test"}),
        false,
    )
    .await;
    let reply = team.board_call(&ada, add(newer), false).await;
    assert!(reply.starts_with("Added item #2"), "{reply}");
    assert!(reply.contains("Compare open #1"), "{reply}");
    assert!(reply.contains("momo_item set"), "{reply}");
    let list = team.board_call(&ada, json!({"action":"list"}), false).await;
    assert!(list.contains(&format!("#1 [waiting] {title} — waits on smoke test")));
    assert!(list.contains(&format!("#2 [planned] {newer}")));
    team.board_call(&ada, json!({"action":"done","item":"1"}), false)
        .await;
    team.board_call(
        &ada,
        json!({"action":"set","item":"2","wait":"일시정지"}),
        false,
    )
    .await;
    team.board_call(
        &ada,
        json!({"action":"add","title":newer,"status":"needs_you"}),
        false,
    )
    .await;
    for other in [
        title,
        "[조사] API v2.1.0 배포 후 확인",
        "[조사] Web v2.1.0 오류 분석",
        "[조사] Web v2.2.0 오류 분석",
        "Verify server 1",
        "Verify server 2",
        "Verify web round 1",
    ] {
        let reply = team.board_call(&ada, add(other), false).await;
        assert!(!reply.contains("Compare open"), "{reply}");
    }
    let reply = team
        .board_call(&ada, add("Verify web round 2"), false)
        .await;
    assert!(reply.contains("Compare open"), "{reply}");
}

#[tokio::test]
async fn group_board_limits_reads_to_members_and_rejects_scoped_writes() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Rex", "Sol", "Jim"]).await;
    team.update(json!({"bots":["Ada","Rex"]})).await;
    let other = team.second_group(&["Sol"]);
    let ada = team.home("Ada").await;
    let rex = team.home("Rex").await;
    let sol = team.home("Sol").await;
    let jim = team.home("Jim").await;
    let own = team.task(&ada, "Ada", "Lead").await;
    let id = team.task(&rex, "Rex", "Build").await;
    let outside = team.task(&sol, "Sol", "Private").await;
    team.task(&jim, "Jim", "Standalone").await;
    team.board_call(
        &rex,
        json!({"action":"set","item":id,"wait":"runner"}),
        false,
    )
    .await;
    let plain = team.board_call(&ada, json!({"action":"list"}), false).await;
    assert!(plain.contains("Lead") && !plain.contains("Build"));
    let board = team
        .board(&ada, json!({"action":"list","scope":"group"}))
        .await;
    assert_eq!(board["count"], 2);
    assert_eq!(board["members"].as_array().unwrap().len(), 2);
    assert!(!board.to_string().contains("Private"));
    assert!(!board.to_string().contains("Standalone"));
    let shown = team
        .board(&ada, json!({"action":"show","room":"team","item":id}))
        .await;
    let row = &shown["items"][0];
    assert_eq!(row["bot"], team.ids["Rex"]);
    assert_eq!(row["status"], "waiting");
    assert_eq!(row["wait"], "runner");
    assert_eq!(row["done_means"], "verify Build");
    for field in ["work", "mail", "session", "links", "events"] {
        assert!(row.get(field).is_none());
    }
    for args in [
        json!({"action":"list","room":other}),
        json!({"action":"show","room":"Two","item":outside}),
        json!({"action":"show","scope":"group","item":outside}),
        json!({"action":"show","scope":"group","item":"1"}),
        json!({"action":"show","item":id}),
        json!({"action":"done","item":id}),
    ] {
        team.board_call(&ada, args, true).await;
    }
    team.board_call(&jim, json!({"action":"list","scope":"group"}), true)
        .await;
    for action in [
        "set",
        "done",
        "cancel",
        "withdraw",
        "self_decide",
        "link",
        "comment",
        "claim",
        "add",
    ] {
        for mut args in [json!({"room":"Team"}), json!({"scope":"group"})] {
            args["action"] = json!(action);
            args["item"] = json!(own);
            args["title"] = json!("Changed");
            let error = team.board_call(&ada, args, true).await;
            assert!(error.contains("read-only"), "{error}");
        }
    }
    assert_eq!(team.control.items().get(&own).unwrap().version, 1);
    assert_eq!(team.control.items().get(&id).unwrap().status, "waiting");
}

#[tokio::test]
async fn group_board_checks_the_live_owner_and_separates_offline_members() {
    let roots = [Scratch::new(), Scratch::new(), Scratch::new()];
    let link = Link::default();
    let mut mini = computer(&roots[0], &link, "Mini", &["Rex"]).await;
    let desk = computer(&roots[1], &link, "Desk", &["Uma", "Sol"]).await;
    let mac = computer(&roots[2], &link, "Mac", &["Ada"]).await;
    let rex = mini.home("Rex").await;
    let uma = desk.home("Uma").await;
    let sol = desk.home("Sol").await;
    let ada = mac.home("Ada").await;
    mini.task(&rex, "Rex", "Lead").await;
    let id = desk.task(&uma, "Uma", "Ship").await;
    desk.board_call(
        &uma,
        json!({"action":"set","item":id,"status":"working"}),
        false,
    )
    .await;
    desk.task(&sol, "Sol", "Private").await;
    mac.task(&ada, "Ada", "Test").await;
    mini.follows("Mini", "Desk", &desk).await;
    mini.follows("Mini", "Mac", &mac).await;
    mini.group(&["Rex", "Uma", "Ada"]).await;
    desk.follows("Desk", "Mini", &mini).await;
    mac.follows("Mac", "Mini", &mini).await;
    let private = json!({"action":"itemBoardRows","room":mini.room, "actor":mini.ids["Rex"],
        "bots":[desk.ids["Sol"]],"filter":{}});
    assert!(
        desk.control
            .bots_from(private, "Mini", "Mini", None)
            .await
            .is_err()
    );
    let list = json!({"action":"list","scope":"group"});
    let forged = json!({"action":"roomBoard","actor":desk.ids["Uma"],"room":mini.room,
        "device":"Desk","filter":{}});
    assert!(
        mini.control
            .bots_from(forged, "Mac", "Desk", None)
            .await
            .is_err()
    );
    let board = desk.board(&uma, list.clone()).await;
    assert_eq!(board["count"], 3);
    assert!(board.to_string().contains("verify Test"));
    assert!(!board.to_string().contains("Private"));
    let working = mini
        .board(&rex, json!({"action":"show","room":"Team","item":id}))
        .await;
    assert_eq!(working["items"][0]["active_workers"], 0);
    desk.board_call(
        &uma,
        json!({"action":"set","item":id,"status":"review"}),
        false,
    )
    .await;
    let filtered = mini
        .board(
            &rex,
            json!({"action":"list","room":mini.room,"status":"review"}),
        )
        .await;
    assert_eq!(filtered["count"], 1);
    assert_eq!(filtered["items"][0]["id"], id);
    assert!(filtered["items"][0].get("active_workers").is_none());
    let shown = mini
        .board(&rex, json!({"action":"show","room":"Team","item":id}))
        .await;
    assert_eq!(shown["items"][0]["done_means"], "verify Ship");
    mini.board_call(&rex, json!({"action":"cancel","item":id}), true)
        .await;
    desk.board_call(&sol, list.clone(), true).await;
    mini.goes_offline("Desk");
    let partial = mini.board(&rex, list.clone()).await;
    assert_eq!(partial["count"], 2);
    assert!(!partial.to_string().contains("Ship"));
    assert!(
        partial["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["bot"] == desk.ids["Uma"] && row["availability"] == "offline")
    );
    mini.board_call(
        &rex,
        json!({"action":"show","scope":"group","item":"1"}),
        true,
    )
    .await;
    desk.goes_offline("Mini");
    let error = desk.board_call(&uma, list.clone(), true).await;
    assert!(error.contains("offline"));
    desk.follows("Desk", "Mini", &mini).await;
    mini.follows("Mini", "Desk", &desk).await;
    mini.update(json!({"bots":["Rex","Ada"]})).await;
    // Desk still has the old roster. Its copy cannot authorize the read.
    desk.board_call(&uma, list, true).await;
}
