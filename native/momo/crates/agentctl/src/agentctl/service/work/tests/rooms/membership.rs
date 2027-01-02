//! Agent membership changes use a live bot chat, the owner's management gate and the group journal.

use super::super::{ada_in, bot_world, coordinator_call};
use super::paired::{Link, computer};
use super::*;
use crate::agentctl::journal::rooms::{MEMBERS_MAX, Rooms};

impl Team {
    pub(super) async fn room_error(&self, chat: &str, args: Value) -> String {
        let result = self
            .control
            .run(&tab_id(chat), "momo_room", args, None)
            .await;
        assert!(result.is_error, "{}", result.text);
        result.text
    }
}

#[tokio::test]
async fn a_bot_creates_and_adds_members_without_replacing_the_group() {
    let root = Scratch::new();
    let mut team = computer(
        &root,
        &Link::default(),
        "Mini",
        &["Rex", "Sol", "Ada", "Jim"],
    )
    .await;
    let rex = team.home("Rex").await;
    let ada = team.home("Ada").await;
    let id = |name: &str| team.ids[name].clone();
    team.control.items_legacy_audience(true, false);
    let created = team.tool(&rex, json!({
        "action":"create", "name":"  Crew  ", "members":["Sol", id("Rex"), id("Sol")], "leader":"sol"
    })).await;
    team.room = team.control.rooms().all()[0].id.clone();
    assert!(
        created.contains(&team.room) && created.contains("Sol leads"),
        "{created}"
    );
    assert_eq!(team.record().name, "Crew");
    assert_eq!(team.record().members, [id("Rex"), id("Sol")]);
    assert_eq!(team.record().reply_mode, format!("bot:{}", id("Sol")));
    let invite = json!({"action":"invite","room":"cREW","bot":"Ada"});
    team.room_error(&ada, invite.clone()).await;
    team.tool(&rex, invite).await;
    let duplicate = team
        .tool(
            &rex,
            json!({"action":"invite","room":team.room,"bot":id("Ada")}),
        )
        .await;
    assert!(duplicate.contains("already"), "{duplicate}");
    let listed = team.tool(&ada, json!({"action":"list"})).await;
    assert!(
        listed.contains("Crew") && listed.contains("Sol"),
        "{listed}"
    );
    assert_eq!(team.record().members, [id("Rex"), id("Sol"), id("Ada")]);
    assert_eq!(team.record().reply_mode, format!("bot:{}", id("Sol")));
    let disk = Rooms::new(Some(root.0.join("rooms.json")));
    assert_eq!(
        disk.find(&team.room).unwrap().members,
        team.record().members
    );
    assert_eq!(
        team.control.rooms_view()[0]["members"],
        json!(team.record().members)
    );
    team.control.host.port().fresh().await.unwrap();
    {
        let frames = team.asked.lock().unwrap();
        assert!(!frames.iter().any(|(m, _)| m == "confirm"));
        assert!(frames.iter().any(|(m, _)| m == "itemsV2Changed"));
        let snapshots: Vec<_> = frames
            .iter()
            .filter(|(m, args)| m == "botsChanged" && args["state"]["rooms"][0]["id"] == team.room)
            .map(|(_, args)| args["state"]["rooms"][0]["members"].clone())
            .collect();
        assert_eq!(
            snapshots,
            [json!([id("Rex"), id("Sol")]), json!(team.record().members)]
        );
    }
    // Names are unique after trimming and folding. No bot can join a second group.
    let jim = team.home("Jim").await;
    for args in [
        json!({"action":"create","name":"  "}),
        json!({"action":"create","name":"가".repeat(81)}),
        json!({"action":"create","name":" crew "}),
        json!({"action":"create","name":"Two","members":["Missing"]}),
        json!({"action":"create","name":"Two","members":["Ada"]}),
        json!({"action":"create","name":"Two","leader":"Rex"}),
        json!({"action":"create","name":"Two","leader":"Missing"}),
    ] {
        team.room_error(&jim, args).await;
    }
    for args in [
        json!({"action":"create","name":"Two"}),
        json!({"action":"invite","room":"Missing","bot":"Jim"}),
        json!({"action":"invite","room":"Crew","bot":"Missing"}),
        json!({"action":"invite","room":"Crew","bot":"Ada@Missing"}),
        json!({"action":"delete","room":"Crew"}),
        json!({"action":"remove","room":"Crew","bot":"Ada"}),
    ] {
        team.room_error(&rex, args).await;
    }
    assert_eq!(team.control.rooms().all().len(), 1);
    assert_eq!(team.record().members, [id("Rex"), id("Sol"), id("Ada")]);
    team.tool(&jim, json!({"action":"create","name":"Two"}))
        .await;
    team.room_error(&rex, json!({"action":"invite","room":"Crew","bot":"Jim"}))
        .await;
    assert_eq!(
        team.control.rooms().find("Two").unwrap().reply_mode,
        format!("bot:{}", id("Jim"))
    );
}

#[tokio::test]
async fn the_creator_counts_towards_the_limit_and_a_full_group_still_accepts_retries() {
    let root = Scratch::new();
    let team = computer(&root, &Link::default(), "Mini", &["Rex"]).await;
    let rex = team.home("Rex").await;
    let mut ids: Vec<_> = (0..MEMBERS_MAX)
        .map(|n| {
            team.control
                .create_bot(&format!("Bot{n}"), None, None)
                .unwrap()
                .id
        })
        .collect();
    let make = |ids: &[String]| json!({"action":"create","name":"Full","members":ids});
    team.room_error(&rex, make(&ids)).await;
    assert!(team.control.rooms().all().is_empty());
    let last = ids.pop().unwrap();
    team.tool(&rex, make(&ids)).await;
    let invite = |id: &str| json!({"action":"invite","room":"Full","bot":id});
    team.room_error(&rex, invite(&last)).await;
    team.tool(&rex, invite(&ids[0])).await;
    assert_eq!(team.control.rooms().all()[0].members.len(), MEMBERS_MAX);
}

fn ask_owner(control: &AgentControl) -> Value {
    let mut state = bot_world(&control.bot_named("Ada").unwrap().folder);
    state["manageEnabled"] = json!(false);
    state["texts"] = json!({
        "roomCreateMessage":"{caller} makes {name} with {members} led by {leader}",
        "roomInviteMessage":"{caller} invites {bot} to {name}"
    });
    crate::ports::apply_state(control.host.port(), 1, &state.to_string()).unwrap();
    state
}

#[tokio::test]
async fn a_replayed_group_call_returns_its_first_receipt_without_another_confirmation() {
    let root = Scratch::new();
    let files = Files {
        calls: Some(Default::default()),
        ..kept_files(&root)
    };
    let (control, asked, _) = ada_in(&root, &files, Mails::default(), |method, _| {
        (method == "confirm").then(|| json!(true))
    })
    .await;
    control.create_bot("Sol", None, None).unwrap();
    ask_owner(&control);
    for args in [
        json!({"action":"create","name":"Plan"}),
        json!({"action":"invite","room":"Plan","bot":"Sol"}),
    ] {
        let mut call = coordinator_call();
        let first = control
            .run("bot1", "momo_room", args.clone(), Some(call.clone()))
            .await;
        assert!(!first.is_error, "{}", first.text);
        call.resent = true;
        let replay = control.run("bot1", "momo_room", args, Some(call)).await;
        assert_eq!(replay.text, first.text);
    }
    assert_eq!(control.rooms().all().len(), 1);
    assert_eq!(control.rooms().all()[0].members.len(), 2);
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "confirm")
            .count(),
        2
    );
}

#[tokio::test]
async fn each_group_change_needs_one_confirmation_when_management_is_off() {
    let root = Scratch::new();
    let approvals = AtomicU64::new(0);
    let (control, asked, ada) = ada_in(
        &root,
        &kept_files(&root),
        Mails::default(),
        move |method, _| {
            (method == "confirm").then(|| json!(approvals.fetch_add(1, Ordering::Relaxed) % 2 == 1))
        },
    )
    .await;
    let sol = control.create_bot("Sol", None, None).unwrap();
    ask_owner(&control);
    let run = |args| control.run("bot1", "momo_room", args, None);
    let make = json!({"action":"create","name":"Plan"});
    let invite = json!({"action":"invite","room":"Plan","bot":"Sol"});
    assert!(run(make.clone()).await.text.contains("declined"));
    assert!(control.rooms().all().is_empty());
    assert!(!run(make).await.is_error);
    assert!(run(invite.clone()).await.text.contains("declined"));
    assert_eq!(control.rooms().all()[0].members, std::slice::from_ref(&ada));
    assert!(!run(invite.clone()).await.is_error);
    assert!(run(invite).await.text.contains("already"));
    assert_eq!(control.rooms().all()[0].members, [ada, sol.id]);
    let calls = asked.lock().unwrap();
    let cards: Vec<_> = calls
        .iter()
        .filter(|(m, _)| m == "confirm")
        .map(|(_, v)| v)
        .collect();
    assert_eq!(cards.len(), 4);
    assert!(cards.iter().all(|card| card["callerTabId"] == "bot1"));
    assert_eq!(
        cards[0]["message"],
        "Ada home chat makes Plan with Ada led by Ada"
    );
    assert_eq!(cards[2]["message"], "Ada home chat invites Sol to Plan");
}

#[tokio::test(flavor = "multi_thread")]
async fn pending_invites_keep_other_additions_and_cannot_follow_a_revoked_caller() {
    let root = Scratch::new();
    let (control, _, ada) = ada_in(&root, &kept_files(&root), Mails::default(), |method, _| {
        (method == "confirm").then(|| {
            wait_if_held("membership-confirm");
            json!(true)
        })
    })
    .await;
    let sol = control.create_bot("Sol", None, None).unwrap();
    let rex = control.create_bot("Rex", None, None).unwrap();
    control.create_bot("Jim", None, None).unwrap();
    let state = control
        .bots_command(json!({"action":"roomCreate","name":"Plan","bots":["Ada"],"replyMode":"all"}))
        .await
        .unwrap();
    let room = state["rooms"][0]["id"].as_str().unwrap();
    let mut state = ask_owner(&control);
    let start = |bot: &'static str| {
        let control = control.clone();
        tokio::spawn(async move {
            control
                .run(
                    "bot1",
                    "momo_room",
                    json!({"action":"invite","room":"Plan","bot":bot}),
                    None,
                )
                .await
        })
    };
    let (there, go) = hold("membership-confirm");
    let pending = start("Rex");
    left(there).await;
    control
        .bots_command(json!({"action":"roomUpdate","id":room,"bots":["Ada","Sol"]}))
        .await
        .unwrap();
    go.send(()).unwrap();
    let result = pending.await.unwrap();
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(
        control.rooms().all()[0].members,
        [ada, sol.id.clone(), rex.id.clone()]
    );
    assert_eq!(control.rooms().all()[0].reply_mode, "all");
    let (there, go) = hold("membership-confirm");
    let pending = start("Jim");
    left(there).await;
    control
        .bots_command(json!({"action":"roomUpdate","id":room,"bots":["Sol","Rex"]}))
        .await
        .unwrap();
    go.send(()).unwrap();
    assert!(pending.await.unwrap().is_error);
    assert_eq!(control.rooms().all()[0].members, [sol.id, rex.id]);
    // A replacement session in the same tab cannot inherit an approval.
    control
        .bots_command(json!({"action":"roomUpdate","id":room,"bots":["Ada","Sol","Rex"]}))
        .await
        .unwrap();
    let (there, go) = hold("membership-confirm");
    let pending = start("Jim");
    left(there).await;
    state["tabs"][1]["sessionPath"] = json!("/s/replaced.jsonl");
    crate::ports::apply_state(control.host.port(), 2, &state.to_string()).unwrap();
    go.send(()).unwrap();
    assert!(pending.await.unwrap().is_error);
    assert_eq!(control.rooms().all()[0].members.len(), 3);
}

#[tokio::test]
async fn a_member_answering_in_the_group_thread_can_request_a_transfer() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("@Ada move this group to Desk").await;
    team.working(&["Ada"], 1).await;
    let thread = team.thread("Ada");
    let state = team.control.host.state();
    let caller = state
        .tabs
        .iter()
        .find(|tab| tab.tab_id == tab_id(&thread))
        .unwrap();
    assert!(caller.busy);
    let room = team.control.transfer_room_for(caller, "Team").unwrap();
    assert_eq!(room.id, team.room);
    team.says("Ada", "Checking the destination.").await;
}

#[tokio::test]
async fn only_a_current_member_or_a_local_main_chat_with_full_control_can_request_a_transfer() {
    let root = Scratch::new();
    let (control, _, _) = ada_in(&root, &kept_files(&root), Mails::default(), |_, _| None).await;
    control.create_bot("Sol", None, None).unwrap();
    for (room, bot) in [("Crew", "Ada"), ("Other", "Sol")] {
        control
            .bots_command(json!({"action":"roomCreate","name":room,"bots":[bot]}))
            .await
            .unwrap();
    }
    let mut state = ask_owner(&control);
    let caller = |index: usize| control.host.state().tabs[index].clone();
    let main = caller(0);
    let member = caller(1);
    assert!(control.transfer_room_for(&member, "Crew").is_ok());
    assert!(control.transfer_room_for(&member, "Other").is_err());
    assert!(control.transfer_room_for(&main, "Crew").is_err());
    state["fullEnabled"] = json!(true);
    crate::ports::apply_state(control.host.port(), 2, &state.to_string()).unwrap();
    assert!(control.transfer_room_for(&main, "crew").is_ok());
    assert!(control.transfer_room_for(&member, "Other").is_err());
    for (index, patch) in [
        json!({"agentWorker":true}),
        json!({"botChatId":"different"}),
        json!({"device":"peer"}),
        json!({"viewing":true}),
        json!({"openedBySession":"/s/parent.jsonl"}),
        json!({"sessionPath":"/s/replaced.jsonl"}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut changed = state.clone();
        changed["tabs"][0]
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        crate::ports::apply_state(control.host.port(), index as u64 + 3, &changed.to_string())
            .unwrap();
        assert!(control.transfer_room_for(&main, "Crew").is_err(), "{patch}");
        if patch.get("sessionPath").is_none() {
            assert!(
                control.transfer_room_for(&caller(0), "Crew").is_err(),
                "{patch}"
            );
        }
    }
}

#[tokio::test]
async fn a_folder_alone_or_a_worker_cannot_create_a_group() {
    let root = Scratch::new();
    let (control, asked, _) =
        ada_in(&root, &kept_files(&root), Mails::default(), |_, _| None).await;
    let make = json!({"action":"create","name":"Plan"});
    let state = ask_owner(&control);
    for (index, patch) in [
        json!({"sessionPath":"/s/other.jsonl"}),
        json!({"agentWorker":true}),
        json!({"botChatId":"different"}),
        json!({"viewing":true}),
        json!({"openedBySession":"/s/parent.jsonl"}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut changed = state.clone();
        changed["tabs"][1]
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        crate::ports::apply_state(control.host.port(), index as u64 + 2, &changed.to_string())
            .unwrap();
        let result = control.run("bot1", "momo_room", make.clone(), None).await;
        assert!(result.is_error, "{patch}: {}", result.text);
    }
    assert!(control.rooms().all().is_empty());
    assert!(!asked.lock().unwrap().iter().any(|(m, _)| m == "confirm"));
}
