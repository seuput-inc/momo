//! One model for a group: its members' settings and their chats for it follow the owner's pick, on every computer.

use super::paired::{Link, computer};
use super::*;

fn opus() -> Value {
    json!({ "backend": { "kind": "omp" }, "modelId": "opus", "subProvider": "anthropic", "effort": "high" })
}

/// Another model of the same provider, at the same level.
fn sonnet() -> Value {
    let mut model = opus();
    model["modelId"] = json!("sonnet");
    model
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

    /// Sees that every question went into its chat on the model picked for the group, and none before it was up: the
    /// models, levels and questions the tab `tab` got, in order.
    fn got(&self, tab: &str) -> Vec<String> {
        let asked = self.asked.lock().unwrap();
        let mut got: Vec<String> = Vec::new();
        for (method, args) in asked.iter().filter(|(_, args)| args["tabId"] == tab) {
            let said = match method.as_str() {
                "selectModel" => args["modelId"].as_str().unwrap().to_owned(),
                "mail" => args["details"]["id"].as_str().unwrap().to_owned(),
                _ => continue,
            };
            // A question goes again under its id until the chat's journal has it.
            if !got.contains(&said) {
                got.push(said);
            }
        }
        got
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
    team.until("Ada's chats are on it", |team| {
        !team.owes("Ada") && !team.control.bot_named("Ada").unwrap().owes_model(&home)
    })
    .await;
    // The Home and the room chat are independent. Both idle chats take the pick.
    for tab in [&ada, &tab_id(&home)] {
        let put: Vec<_> = team
            .put()
            .into_iter()
            .filter(|put| put.starts_with(tab))
            .collect();
        assert_eq!(
            put,
            [format!("{tab} anthropic/opus"), format!("{tab} at high")]
        );
    }
    // Bo is at work: it takes the pick before its next question, and only once.
    assert!(team.owes("Bo"));
    team.says("Bo", "Mine too.").await;
    team.post("@Bo And now?").await;
    team.working(&["Bo"], 2).await;
    assert_eq!(
        team.put()[4..],
        [format!("{bo} anthropic/opus"), format!("{bo} at high")]
    );
    team.says("Bo", "Done.").await;
    team.post("@Bo Again?").await;
    team.working(&["Bo"], 3).await;
    assert_eq!(team.put().len(), 6);
    assert!(team.mailed(&tab_id(&home)).is_empty());
}

#[tokio::test]
async fn home_keeps_its_running_model_and_the_last_explicit_pick_wins_afterwards() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let home = team.home("Ada").await;
    let bot = || team.control.bot_named("Ada").unwrap();
    let busy = |value| {
        team.chats.lock().unwrap().get_mut(&home).unwrap().busy = value;
        team.show();
    };
    busy(true);
    assert!(team.picks(opus()).await.is_empty());
    team.control.take_home_models().await;
    assert!(bot().owes_model(&home) && team.put().is_empty());
    // A refused picker or a system-initiated change never acknowledges the pick.
    let direct = team
        .control
        .manual_home_pick(&bot().folder, &home)
        .await
        .unwrap();
    drop(direct);
    assert!(bot().owes_model(&home));
    busy(false);
    team.control.take_home_models().await;
    assert_eq!(team.got(&tab_id(&home)), ["anthropic/opus"]);
    assert!(!bot().owes_model(&home));
    busy(true);
    team.picks(sonnet()).await;
    busy(false);
    let success = team
        .control
        .manual_home_pick(&bot().folder, &home)
        .await
        .unwrap();
    success();
    team.control.take_home_models().await;
    assert_eq!(team.got(&tab_id(&home)), ["anthropic/opus"]);
    assert!(!bot().owes_model(&home));
    team.picks(sonnet()).await;
    team.until("latest group pick", |_| !bot().owes_model(&home))
        .await;
    assert_eq!(
        team.got(&tab_id(&home)),
        ["anthropic/opus", "anthropic/sonnet"]
    );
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

/// Ada alone in a group on a computer where a chat put on another model goes on under another name.
async fn renaming(root: &Scratch) -> Team {
    accounts(root);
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
        &kept_files(root),
        bots_main(Mails::default(), main),
    );
    *control.lock().unwrap() = Some(made.clone());
    Team::over(made, asked, chats, &["Ada"]).await
}

/// A chat another account goes on with has another name by the time the question goes in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chat_renamed_by_the_switch_still_gets_its_question() {
    let root = Scratch::new();
    let team = renaming(&root).await;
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

#[tokio::test]
async fn a_second_pick_of_the_same_provider_and_level_reaches_the_same_chats() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("Plans?").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "Mine.").await;
    let ada = tab_id(&team.thread("Ada"));
    for (pick, name) in [(opus(), "opus"), (sonnet(), "sonnet"), (opus(), "opus")] {
        let before = team.put().len();
        assert!(team.picks(pick.clone()).await.is_empty());
        let bot = team.control.bot_named("Ada").unwrap();
        assert_eq!(bot.model, Some(format!("anthropic/{name}")));
        assert_eq!(bot.backend, Some(crate::agent::BackendId::Omp));
        for word in ["backend", "effort"] {
            assert_eq!(team.runs("Ada")[word], pick[word], "{name}");
        }
        team.until("Ada's chat is on it", |team| {
            !team.owes("Ada") && team.put().len() == before + 2
        })
        .await;
        assert_eq!(
            team.put()[before..],
            [format!("{ada} anthropic/{name}"), format!("{ada} at high")]
        );
    }
    // The same of a chat at work, which has not taken the first pick when the second comes.
    team.post("Again?").await;
    team.working(&["Ada"], 2).await;
    let before = team.put().len();
    assert!(team.picks(sonnet()).await.is_empty());
    assert!(team.picks(opus()).await.is_empty());
    assert!(team.picks(sonnet()).await.is_empty());
    assert!(team.owes("Ada"));
    team.says("Ada", "Done.").await;
    team.post("And now?").await;
    team.working(&["Ada"], 3).await;
    assert_eq!(
        team.put()[before..],
        [format!("{ada} anthropic/sonnet"), format!("{ada} at high")]
    );
}

#[tokio::test]
async fn a_closed_chat_takes_the_pick_before_the_question_that_opens_it() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("Plans?").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "Mine.").await;
    let ada = tab_id(&team.thread("Ada"));
    let mail = |team: &Team| format!("room-{}-{}-{}", team.room, team.last().seq, team.ids["Ada"]);
    let first = team.got(&ada);
    let starting = |starting: bool| {
        team.change("Ada", |chat| chat.starting = starting);
        team.show();
    };
    starting(true);
    assert!(team.picks(opus()).await.is_empty());
    team.post("And now?").await;
    let second = mail(&team);
    team.until("kept", |team| team.kept(&second)).await;
    // While its tab starts nothing goes in, however often it is tried.
    team.settles().await;
    assert_eq!(team.got(&ada), first);
    assert!(team.owes("Ada"));
    starting(false);
    team.settles().await;
    team.working(&["Ada"], 2).await;
    assert_eq!(
        team.got(&ada)[first.len()..],
        ["anthropic/opus".to_owned(), second]
    );
    assert!(!team.owes("Ada") && team.last().turns[0].delivered);
    team.says("Ada", "Done.").await;

    // The same of a pick made while the question already waits for the tab.
    starting(true);
    team.post("Once more?").await;
    let third = mail(&team);
    team.until("kept", |team| team.kept(&third)).await;
    assert!(team.picks(sonnet()).await.is_empty());
    starting(false);
    team.settles().await;
    team.working(&["Ada"], 3).await;
    let got = team.got(&ada);
    assert_eq!(got[got.len() - 2..], ["anthropic/sonnet".to_owned(), third]);
}

/// The switch gives the chat another name while its question waits for it: it goes in under that one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_waiting_question_follows_the_chat_its_switch_renames() {
    let root = Scratch::new();
    let team = renaming(&root).await;
    team.post("Plans?").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "Mine.").await;
    let old = team.thread("Ada");
    team.change_chat(&old, |chat| chat.starting = true);
    assert!(team.picks(opus()).await.is_empty());
    team.post("Again?").await;
    let mail = format!("room-{}-{}-{}", team.room, team.last().seq, team.ids["Ada"]);
    team.until("kept", |team| team.kept(&mail)).await;
    // The outbox entry is visible before room_next releases the member's gate.
    // Exercise a sweep during that window, then the next sweep after release.
    let gate = team.control.room_gate(&team.room, &team.ids["Ada"]);
    let entry = gate.lock().await;
    team.change_chat(&old, |chat| chat.starting = false);
    team.control.redeliver_mail_now().await;
    assert!(team.kept(&mail));
    assert!(!team.got(&tab_id(&old)).contains(&mail));
    drop(entry);
    let pass = team.control.clone();
    let pass = tokio::spawn(async move { pass.redeliver_mail_now().await });
    team.until("asked", |team| {
        team.show();
        team.got(&tab_id(&old)).contains(&mail)
    })
    .await;
    pass.await.unwrap();
    let bot = team.control.bot_named("Ada").unwrap();
    let chat = bot.room_chat(&old).unwrap();
    assert!(
        chat.ends_with("-b.jsonl") && !bot.owes_model(&chat),
        "{chat}"
    );
    let named = |args: &Value| args["details"]["itemSession"].clone();
    let asked = team.asked.lock().unwrap();
    let mut mails = asked
        .iter()
        .filter(|(method, args)| method == "mail" && args["details"]["id"] == json!(mail));
    let (_, sent) = mails.next().unwrap();
    assert_eq!(named(sent), json!(chat));
    assert!(mails.next().is_none(), "the question was sent twice");
    // What is kept goes to that name too, until its journal has it.
    let outbox = team.control.host.outbox().unwrap();
    let kept = outbox.kept_for(&chat);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].details["itemSession"], json!(chat));
    assert_eq!(team.last().turns[0].state, "asked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_groups_closed_chat_takes_each_pick_before_its_question() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let ada = &team.ids["Ada"];
    let ask = |mail: &str, chat: Value| {
        let request = json!({
            "action": "roomAsk", "id": ada, "room": "room-far", "roomName": "Far", "mailId": mail,
            "text": format!("Q {mail}"), "chat": chat, "whole": chat.is_null(),
        });
        team.far(request)
    };
    let pick = |model: Value| team.far(json!({ "action": "botModel", "id": ada, "model": model }));
    let told = ask("far-1", Value::Null).await;
    let chat = told["chat"].as_str().unwrap().to_owned();
    let tab = tab_id(&chat);
    team.until("asked", |team| team.got(&tab) == ["far-1"])
        .await;
    team.change_chat(&chat, |chat| {
        chat.last = json!({ "id": 1, "stopReason": "stop" })
    });
    assert_eq!(team.far_state("far-1").await["state"], "passed");
    // Open: it takes both, though they differ by the model alone.
    let mut want = vec!["far-1".to_owned()];
    for (model, name) in [(opus(), "anthropic/opus"), (sonnet(), "anthropic/sonnet")] {
        assert_eq!(pick(model).await["set"], true);
        want.push(name.into());
        team.until(name, |team| team.got(&tab) == want).await;
    }
    // Closed: the question waits for its tab, and goes in on the model.
    team.change_chat(&chat, |chat| chat.starting = true);
    assert_eq!(pick(mini()).await["set"], true);
    assert_eq!(ask("far-2", json!(chat)).await["asked"], true);
    team.settles().await;
    assert!(team.kept("far-2"));
    assert_eq!(team.got(&tab), want);
    team.change_chat(&chat, |chat| chat.starting = false);
    team.settles().await;
    want.extend(["openai/mini".into(), "far-2".into()]);
    assert_eq!(team.got(&tab), want);
}

#[tokio::test]
async fn a_refused_level_stays_due_until_the_same_thread_accepts_it_before_mail() {
    let root = Scratch::new();
    accounts(&root);
    let chats = Chats::default();
    let own = fake(&chats);
    let refused = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let gate = refused.clone();
    let main = move |method: &str, args: &Value| {
        if method == "command"
            && args["command"]["type"] == "set_thinking_level"
            && gate.load(std::sync::atomic::Ordering::Relaxed)
        {
            return Some(json!({"success":false,"error":"level refused"}));
        }
        own(method, args)
    };
    let (control, asked) = rig_files(
        world(&chats),
        Caps::default(),
        &kept_files(&root),
        bots_main(Mails::default(), main),
    );
    let team = Team::over(control, asked, chats, &["Ada"]).await;
    team.post("First?").await;
    team.working(&["Ada"], 1).await;
    let chat = team.thread("Ada");
    let tab = tab_id(&chat);
    assert!(team.picks(opus()).await.is_empty());
    team.says("Ada", "Done.").await;
    team.post("Again?").await;
    team.until("level attempted", |team| team.put().len() >= 2)
        .await;
    team.settles().await;
    assert!(team.owes("Ada"));
    assert_eq!(team.mailed(&tab).len(), 1);
    let saved = || crate::agentctl::journal::bots::Bots::new(kept_files(&root).bots);
    let before = saved();
    let ada = before.find(&team.ids["Ada"]).unwrap();
    assert!(ada.owes_model(&chat));
    assert_eq!(
        ada.group_model.as_ref().unwrap().effort.as_deref(),
        Some("high")
    );
    refused.store(false, std::sync::atomic::Ordering::Relaxed);
    team.settles().await;
    team.working(&["Ada"], 2).await;
    assert_eq!(team.thread("Ada"), chat);
    assert!(!team.owes("Ada"));
    assert_eq!(team.put().last(), Some(&format!("{tab} at high")));
    assert!(!saved().find(&team.ids["Ada"]).unwrap().owes_model(&chat));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_picks_from_either_device_survive_reconnect_and_leave_nonmembers_alone() {
    let roots = [Scratch::new(), Scratch::new()];
    let link = Link::default();
    let mut mini = computer(&roots[0], &link, "Mini", &["Rex", "Sol"]).await;
    let desk = computer(&roots[1], &link, "Desk", &["Uma"]).await;
    mini.follows("Mini", "Desk", &desk).await;
    mini.group(&["Rex", "Uma"]).await;
    desk.follows("Desk", "Mini", &mini).await;
    let other = mini.home("Sol").await;
    let mut low = sonnet();
    low["effort"] = json!("low");
    for (remote, model) in [(false, opus()), (true, low)] {
        let mut request = json!({"action":"roomModel","id":mini.room,"model":model});
        let caller = if remote {
            request["device"] = json!("Mini");
            &desk
        } else {
            &mini
        };
        let reply = caller.control.bots_command(request).await.unwrap();
        assert_eq!(reply["roomModelNotSet"], json!([]));
        let expected = format!("anthropic/{}", model["modelId"].as_str().unwrap());
        for (me, here, away, there, name, root) in [
            ("Mini", &mini, "Desk", &desk, "Uma", &roots[1]),
            ("Desk", &desk, "Mini", &mini, "Rex", &roots[0]),
        ] {
            let runs = there.runs(name);
            assert_eq!(runs["modelId"], expected);
            assert_eq!(runs["effort"], model["effort"]);
            let saved = crate::agentctl::journal::bots::Bots::new(kept_files(root).bots);
            let member = saved.find(&there.ids[name]).unwrap();
            assert_eq!(member.model.as_deref(), Some(expected.as_str()));
            assert_eq!(
                json!(member.group_model.as_ref().unwrap().effort),
                model["effort"]
            );
            for reconnect in [false, true] {
                if reconnect {
                    here.goes_offline(away);
                }
                here.follows(me, away, there).await;
                let row = here
                    .control
                    .across()
                    .copies
                    .bot(&there.ids[name])
                    .unwrap()
                    .1;
                assert_eq!(row["runs"], runs);
            }
        }
        assert!(mini.runs("Sol").is_null());
        assert!(!mini.control.bot_named("Sol").unwrap().owes_model(&other));
        assert!(mini.put().is_empty());
    }
}
