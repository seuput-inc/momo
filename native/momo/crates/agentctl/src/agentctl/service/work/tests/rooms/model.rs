//! One model for a group: its members' settings and their chats for it follow the owner's pick, on every computer.

use super::paired::{Link, computer};
use super::*;

fn opus() -> Value {
    json!({ "backend": { "kind": "omp" }, "modelId": "opus", "subProvider": "anthropic", "effort": "high" })
}

fn mini() -> Value {
    json!({ "backend": { "kind": "omp" }, "modelId": "mini", "subProvider": "openai" })
}

impl Team {
    /// The owner picks `model` for the group: who did not take it, and why.
    async fn picks(&self, model: Value) -> Vec<(String, String)> {
        let request = json!({ "action": "roomModel", "id": self.room, "model": model });
        let state = self.control.bots_command(request).await.unwrap();
        let word = |row: &Value, key: &str| row[key].as_str().unwrap().to_owned();
        let not_set = state["roomModelNotSet"].as_array().unwrap().iter();
        not_set
            .map(|row| (word(row, "name"), word(row, "reason")))
            .collect()
    }

    /// The models and levels chats were put on, in order: `tab model level`.
    fn put(&self) -> Vec<String> {
        let asked = self.asked.lock().unwrap();
        let said = asked.iter().filter_map(|(method, args)| {
            let tab = args["tabId"].as_str()?;
            match method.as_str() {
                "selectModel" => Some(format!("{tab} {}", args["modelId"].as_str()?)),
                "command" if args["command"]["type"] == "set_thinking_level" => {
                    Some(format!("{tab} at {}", args["command"]["level"].as_str()?))
                }
                _ => None,
            }
        });
        said.collect()
    }

    /// What this computer's views say the bot `name` runs on.
    fn runs(&self, name: &str) -> Value {
        let state = self.control.bots_state();
        let mut bots = state["bots"].as_array().unwrap().iter();
        bots.find(|bot| bot["name"] == name).unwrap()["runs"].clone()
    }

    fn owes(&self, name: &str) -> bool {
        let bot = self.control.bot_named(name).unwrap();
        bot.owes_model(&self.thread(name))
    }
}

#[tokio::test]
async fn a_pick_reaches_every_members_settings_and_its_idle_chat_for_the_group() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let home = team.home("Ada").await;
    team.post("@all Plans?").await;
    team.working(&["Ada", "Bo"], 1).await;
    team.says("Ada", "Mine.").await;
    let (ada, bo) = (tab_id(&team.thread("Ada")), tab_id(&team.thread("Bo")));

    assert!(team.picks(opus()).await.is_empty());
    for name in ["Ada", "Bo"] {
        let bot = team.control.bot_named(name).unwrap();
        assert_eq!(bot.model.as_deref(), Some("anthropic/opus"));
        assert_eq!(team.runs(name)["effort"], "high");
        assert_eq!(team.runs(name)["backend"], json!({ "kind": "omp" }));
    }
    team.until("Ada's chat is on it", |team| !team.owes("Ada"))
        .await;
    // Ada's chat was idle. Bo's is at work: it takes the pick before its next question, and only once.
    assert_eq!(
        team.put(),
        [format!("{ada} anthropic/opus"), format!("{ada} at high")]
    );
    assert!(team.owes("Bo"));
    team.says("Bo", "Mine too.").await;
    team.post("@Bo And now?").await;
    team.working(&["Bo"], 2).await;
    assert_eq!(
        team.put()[2..],
        [format!("{bo} anthropic/opus"), format!("{bo} at high")]
    );
    team.says("Bo", "Done.").await;
    team.post("@Bo Again?").await;
    team.working(&["Bo"], 3).await;
    assert_eq!(team.put().len(), 4);
    // The home chat went on as it was.
    assert!(!team.put().iter().any(|put| put.contains(&tab_id(&home))));
}

#[tokio::test]
async fn a_new_group_chat_takes_the_pick_before_its_first_question() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    assert!(team.picks(opus()).await.is_empty());
    assert!(team.put().is_empty());
    team.post("Plans?").await;
    team.working(&["Ada"], 1).await;
    let ada = tab_id(&team.thread("Ada"));
    assert_eq!(
        team.put(),
        [format!("{ada} anthropic/opus"), format!("{ada} at high")]
    );
}

#[tokio::test]
async fn a_model_no_account_has_changes_nothing_and_one_set_elsewhere_ends_the_pick() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let missing = |name: &str| vec![(name.to_owned(), "missing".to_owned())];
    let mut unknown = opus();
    unknown["modelId"] = json!("nobody-has-it");
    assert_eq!(team.picks(unknown).await, missing("Ada"));
    let mut other = opus();
    other["backend"] = json!({ "kind": "provider_cli", "provider": "codex" });
    assert_eq!(team.picks(other).await, missing("Ada"));
    assert_eq!(team.control.bot_named("Ada").unwrap().model, None);

    // A level the model does not have is left out.
    let mut level = opus();
    level["effort"] = json!("max");
    assert!(team.picks(level).await.is_empty());
    assert!(team.runs("Ada").get("effort").is_none());
    let id = &team.ids["Ada"];
    team.command(json!({ "action": "update", "id": id, "model": "openai/mini" }))
        .await;
    let bot = team.control.bot_named("Ada").unwrap();
    assert_eq!(bot.model.as_deref(), Some("openai/mini"));
    assert_eq!((bot.backend, bot.group_model), (None, None));
    // A pick without a backend or a model is none.
    for model in [
        json!({ "modelId": "opus" }),
        json!({ "backend": { "kind": "omp" }, "modelId": "default" }),
    ] {
        let request = json!({ "action": "roomModel", "id": team.room, "model": model });
        assert!(team.control.bots_command(request).await.is_err());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pick_reaches_members_on_other_computers_and_names_those_that_are_away() {
    let roots = [Scratch::new(), Scratch::new(), Scratch::new()];
    let link = Link::default();
    let mini_host = computer(&roots[0], &link, "Mini", &["Rex"]).await;
    let desk = computer(&roots[1], &link, "Desk", &["Uma"]).await;
    let mut mac = computer(&roots[2], &link, "Mac", &["Ada"]).await;
    mac.hears("Mini", &mini_host, true);
    mac.hears("Desk", &desk, true);
    mac.group(&["Ada", "Rex", "Uma"]).await;
    let model = |team: &Team, name: &str| team.control.bot_named(name).unwrap().model;

    assert!(mac.picks(opus()).await.is_empty());
    for (team, name) in [(&mac, "Ada"), (&mini_host, "Rex"), (&desk, "Uma")] {
        assert_eq!(
            model(team, name).as_deref(),
            Some("anthropic/opus"),
            "{name}"
        );
    }
    // The group's computer shows what a paired member runs on, from that member's own computer.
    mac.hears("Mini", &mini_host, true);
    let across = mac.control.across().copies.bot(&mini_host.ids["Rex"]);
    assert_eq!(across.unwrap().1["runs"]["effort"], "high");

    // One that is away keeps its model, and the others change all the same.
    mac.hears("Desk", &desk, false);
    assert_eq!(mac.picks(mini()).await, [("Uma".into(), "offline".into())]);
    assert_eq!(model(&mini_host, "Rex").as_deref(), Some("openai/mini"));
    assert_eq!(model(&desk, "Uma").as_deref(), Some("anthropic/opus"));
}

/// A chat another account goes on with has another name by the time the question goes in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chat_renamed_by_the_switch_still_gets_its_question() {
    let root = Scratch::new();
    accounts(&root);
    let chats = Chats::default();
    let control: Arc<Mutex<Option<AgentControl>>> = Arc::default();
    let (own, held, known) = (fake(&chats), control.clone(), chats.clone());
    let main = move |method: &str, args: &Value| {
        if method == "selectModel" {
            let control = held.lock().unwrap().clone().unwrap();
            let mut chats = known.lock().unwrap();
            let old = chats
                .keys()
                .find(|chat| json!(tab_id(chat)) == args["tabId"]);
            let old = old.unwrap().clone();
            let chat = chats.remove(&old).unwrap();
            let new = old.replace(".jsonl", "-b.jsonl");
            let folder = chat.folder.clone();
            chats.insert(new.clone(), chat);
            drop(chats);
            assert!(control.switched_home(&folder, &old, &new, None).is_some());
        }
        own(method, args)
    };
    let (made, asked) = rig_files(
        world(&chats),
        Caps::default(),
        &kept_files(&root),
        bots_main(Mails::default(), main),
    );
    *control.lock().unwrap() = Some(made.clone());
    let team = Team::over(made, asked, chats, &["Ada"]).await;
    team.post("Plans?").await;
    team.working(&["Ada"], 1).await;
    assert!(team.picks(opus()).await.is_empty());
    team.says("Ada", "Mine.").await;
    team.post("Again?").await;
    team.until("the renamed chat is asked", |team| {
        team.show();
        let asked = team.asked.lock().unwrap();
        let mut mails = asked.iter().filter(|(method, _)| method == "mail");
        mails.any(|(_, args)| words(args).contains("Again?"))
    })
    .await;
    let bot = team.control.bot_named("Ada").unwrap();
    let chat = bot.room_chat(&team.thread("Ada")).unwrap();
    assert!(chat.ends_with("-b.jsonl"), "{chat}");
    assert!(!bot.owes_model(&chat));
}
