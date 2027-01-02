//! Only the two bots' explicit message is displayed, without waking a room or exposing a Home.

use super::paired::{Link, computer};
use super::*;

impl Team {
    async fn direct(&self, chat: &str, to: &str, text: &str, key: &str) {
        let result = self
            .control
            .run(
                &tab_id(chat),
                "momo_session_send",
                json!({"session":to,"message":text,"request_id":key}),
                None,
            )
            .await;
        assert!(!result.is_error, "{}", result.text);
    }

    fn display_here(&self, host: &Team, name: &str, device: &str) -> String {
        let bot = host.control.bot_named(name).unwrap();
        let mut state = world(&self.chats);
        let id = format!("remote-{name}");
        state["devices"] = json!([{"id":device,"name":device,"state":"online"}]);
        state["windowOf"][&id] = json!("w");
        state["tabs"].as_array_mut().unwrap().push(tab(
            &id,
            json!({
                "title": name, "sessionPath": bot.home, "cwd": bot.folder, "device": device
            }),
        ));
        let version = self.version.fetch_add(1, Ordering::Relaxed);
        crate::ports::apply_state(self.control.host.port(), version, &state.to_string()).unwrap();
        id
    }
}

#[tokio::test]
async fn relay_only_the_explicit_external_message_once_without_turns_or_private_context() {
    let root = Scratch::new();
    let mut team = computer(
        &root,
        &Link::default(),
        "Desk",
        &["Ada", "Sol", "Rex", "Uma"],
    )
    .await;
    team.group(&["Ada", "Sol"]).await;
    let ada = team.home("Ada").await;
    team.home("Sol").await;
    let rex = team.home("Rex").await;
    team.home("Uma").await;
    team.direct(&ada, "bot:Sol", "same room", "local").await;
    assert!(team.record().messages.is_empty());
    team.direct(&ada, "bot:Rex", "@all outbound", "out").await;
    team.direct(&ada, "bot:Rex", "@all outbound", "out").await;
    team.direct(&rex, "bot:Ada", "@Sol inbound", "in").await;
    let view = team.control.rooms_view();
    let posts = view[0]["messages"].as_array().unwrap();
    assert_eq!(posts.len(), 2, "{view}");
    for (post, direction, text) in [
        (&posts[0], "outgoing", "@all outbound"),
        (&posts[1], "incoming", "@Sol inbound"),
    ] {
        assert_eq!(post["author"], team.ids["Ada"]);
        assert_eq!(post["relay"], json!({"direction":direction,"peer":"Rex"}));
        assert_eq!(post["text"], text);
        assert_eq!(post["turns"], json!([]));
    }
    assert!(team.record().threads.is_empty());
    let other = team.second_group(&["Rex", "Uma"]);
    team.direct(&rex, "bot:Ada", "cross group", "new").await;
    assert_eq!(team.record().messages.len(), 3);
    let other = team.control.rooms().find(&other).cloned().unwrap();
    assert_eq!(other.messages.len(), 1);
    assert_eq!(other.messages[0].text, "cross group");
    assert!(other.messages[0].turns.is_empty());
    team.post("ordinary question").await;
    team.working(&["Ada"], 1).await;
    let prompt = team.questions("Ada").join(" ");
    assert!(prompt.contains("ordinary question"), "{prompt}");
    assert!(
        !prompt.contains("cross group") && !prompt.contains("inbound"),
        "{prompt}"
    );
    let room_chat = team.thread("Ada");
    let read = team
        .tool(&room_chat, json!({"action":"read","room":"Team"}))
        .await;
    assert!(
        !read.contains("outbound") && !read.contains("inbound") && !read.contains("cross group")
    );
    team.direct(&room_chat, "bot:Rex", "room turn", "to-rex")
        .await;
    assert_eq!(team.last().text, "room turn");
    assert!(team.last().turns.is_empty());
    team.says("Ada", "answer").await;
    assert_eq!(team.last().text, "answer");
    assert!(team.questions("Sol").is_empty());
}

#[tokio::test]
async fn relay_an_explicit_bot_report_but_never_opener_mail_or_a_worker_send() {
    let root = Scratch::new();
    let mut team = computer(&root, &Link::default(), "Desk", &["Ada", "Rex"]).await;
    team.group(&["Ada"]).await;
    let ada = team.home("Ada").await;
    let rex = team.home("Rex").await;
    let mut state = world(&team.chats);
    state["parents"] = json!({(tab_id(&rex)): {"callerTabId":tab_id(&ada)}});
    let version = team.version.fetch_add(1, Ordering::Relaxed);
    crate::ports::apply_state(team.control.host.port(), version, &state.to_string()).unwrap();
    let worker = team
        .control
        .run(
            "main0001",
            "momo_session_send",
            json!({"session":"bot:Ada","message":"private task"}),
            None,
        )
        .await;
    assert!(!worker.is_error, "{}", worker.text);
    let note = json!({"kind":"note","text":"private opener note"});
    let report = team
        .control
        .run(&tab_id(&rex), "momo_report", note, None)
        .await;
    assert!(!report.is_error, "{}", report.text);
    assert!(team.record().messages.is_empty());
    for _ in 0..2 {
        let addressed = json!({"kind":"note","text":"explicit note","to":"bot:Ada","id":"one","files":["private.txt"]});
        let report = team
            .control
            .run(&tab_id(&rex), "momo_report", addressed, None)
            .await;
        assert!(!report.is_error, "{}", report.text);
    }
    let view = team.control.rooms_view();
    assert_eq!(team.record().messages.len(), 1, "{view}");
    assert_eq!(team.last().text, "explicit note");
    assert!(!view.to_string().contains("private"));
}

#[tokio::test]
async fn relay_a_paired_home_message_to_the_group_host_on_another_link() {
    let roots = [Scratch::new(), Scratch::new(), Scratch::new()];
    let link = Link::default();
    let desk = computer(&roots[0], &link, "Desk", &["Ada"]).await;
    let mini = computer(&roots[1], &link, "Mini", &["Rex"]).await;
    let mut studio = computer(&roots[2], &link, "Studio", &["Sol"]).await;
    let ada = desk.home("Ada").await;
    let rex = mini.home("Rex").await;
    studio.follows("Studio", "Mini", &mini).await;
    studio.group(&["Rex", "Sol"]).await;
    mini.follows("Mini", "Studio", &studio).await;
    mini.follows("Mini", "Desk", &desk).await;
    desk.follows("Desk", "Mini", &mini).await;
    desk.display_here(&mini, "Rex", "Mini");
    desk.direct(&ada, "bot:Rex@Mini", "@Sol inbound", "across")
        .await;
    studio
        .until("one inbound display", |team| {
            !team.record().messages.is_empty()
        })
        .await;
    let target = mini.display_here(&desk, "Ada", "Desk");
    mini.direct(&rex, &target, "@Ada outbound", "away").await;
    studio
        .until("one outbound display", |team| {
            team.record().messages.len() >= 2
        })
        .await;
    let posts = studio.control.rooms_view()[0]["messages"].clone();
    assert_eq!(posts.as_array().unwrap().len(), 2, "{posts}");
    assert_eq!(
        posts[0]["relay"],
        json!({"direction":"incoming","peer":"Ada"})
    );
    assert_eq!(
        posts[1]["relay"],
        json!({"direction":"outgoing","peer":"Ada"})
    );
    assert_eq!(posts[0]["text"], "@Sol inbound");
    assert_eq!(posts[1]["text"], "@Ada outbound");
    assert!(studio.record().threads.is_empty());
    mini.follows("Mini", "Studio", &studio).await;
    let copy = mini
        .control
        .across()
        .copies
        .room("Studio", &studio.room)
        .cloned()
        .unwrap();
    assert_eq!(copy["messages"], posts);

    // Retransmission by the member's computer is idempotent. Only the authenticated
    // computer counts, even when the request claims another sender or a stale roster.
    let mut request = mini
        .asked
        .lock()
        .unwrap()
        .iter()
        .find_map(|(method, args)| {
            (method == "botsCommand" && args["request"]["action"] == "roomRelayPost")
                .then(|| args["request"].clone())
        })
        .unwrap();
    assert!(request.get("chat").is_none());
    studio
        .control
        .bots_from(request.clone(), "Mini", "Mini", None)
        .await
        .unwrap();
    assert_eq!(studio.record().messages.len(), 2);
    request["device"] = json!("Mini");
    request["relay"]["key"] = json!("new");
    assert!(
        studio
            .control
            .bots_from(request.clone(), "Desk", "Mini", None)
            .await
            .is_err()
    );
    studio.update(json!({"bots":["Sol"]})).await;
    assert!(
        studio
            .control
            .bots_from(request, "Mini", "Mini", None)
            .await
            .is_err()
    );
    assert_eq!(studio.record().messages.len(), 2);
}
