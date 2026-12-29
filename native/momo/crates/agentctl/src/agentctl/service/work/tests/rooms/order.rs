//! Who goes next to a member that several posts wait for (#1292): the owner's first, and reports that ask nobody
//! together.

use super::*;

impl Team {
    /// A post of finished work, as its last line says.
    async fn reports(&self, name: &str, text: &str) {
        self.writes(name, &format!("{text}\nResult: ok")).await;
    }

    async fn writes(&self, name: &str, text: &str) {
        let home = self.home(name).await;
        let args = json!({ "action": "post", "room": "Team", "text": text });
        self.tool(&home, args).await;
    }

    fn sent(&self, name: &str) -> usize {
        self.questions(name).len()
    }

    /// The state of the leader's turn on the post that says `text`.
    fn asked_on(&self, text: &str) -> crate::agentctl::journal::rooms::RoomTurn {
        let room = self.record();
        let mut posts = room.messages.iter();
        let post = posts.find(|post| post.text.contains(text)).unwrap();
        post.turns[0].clone()
    }
}

#[tokio::test]
async fn the_owners_posts_go_ahead_of_waiting_reports_which_then_go_in_together() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    team.post("Start").await;
    team.working(&["Ada"], 1).await;
    for (name, text) in [("Bo", "B-one"), ("Cy", "C-one"), ("Bo", "B-two")] {
        team.reports(name, text).await;
    }
    team.post("Owner first?").await;
    team.post("Owner second?").await;
    team.reports("Cy", "C-two").await;
    team.settles().await;
    // The turn at work is neither cut nor given anything more.
    assert_eq!(team.sent("Ada"), 1);
    assert!(team.aborted().is_empty());

    team.says("Ada", "Started.").await;
    team.working(&["Ada"], 2).await;
    let first = team.questions("Ada")[1].clone();
    let asked = first.split("Members:").next().unwrap();
    assert!(asked.contains("Owner: Owner first?"), "{first}");
    // What waits is there to answer with, and is said to come again.
    assert!(first.contains("Bo: B-one") && first.contains("Cy: C-one"));
    assert!(first.contains("come to you again right after this turn"));
    team.says("Ada", "First answer.").await;
    team.working(&["Ada"], 3).await;
    let second = team.questions("Ada")[2].clone();
    let asked = second.split("Members:").next().unwrap();
    assert!(asked.contains("Owner: Owner second?"), "{second}");
    assert!(team.asked_on("B-one").open());
    team.says("Ada", "Second answer.").await;

    // Four reports, one turn, each in it once and whole.
    team.working(&["Ada"], 4).await;
    let all = team.questions("Ada")[3].clone();
    for text in ["Bo: B-one", "Cy: C-one", "Bo: B-two", "Cy: C-two"] {
        assert_eq!(all.matches(text).count(), 1, "{text} in {all}");
    }
    assert!(!all.contains("Owner first?"), "{all}");
    team.says("Ada", "Noted, all four.").await;
    for text in ["B-one", "C-one", "B-two", "C-two"] {
        let turn = team.asked_on(text);
        assert_eq!((turn.state.as_str(), turn.delivered), ("replied", true));
    }
    team.settles().await;
    assert_eq!(team.sent("Ada"), 4);
    assert!(team.is_quiet());
}

#[tokio::test]
async fn a_post_that_names_the_leader_keeps_a_turn_of_its_own() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    team.post("Start").await;
    team.working(&["Ada"], 1).await;
    team.reports("Bo", "B-one").await;
    team.reports("Cy", "@Ada which branch?").await;
    team.reports("Bo", "B-two").await;
    team.reports("Cy", "C-two").await;
    team.says("Ada", "Started.").await;
    for (n, (has, not)) in [
        (vec!["B-one"], vec!["which branch?", "B-two"]),
        (vec!["which branch?"], vec!["B-one", "B-two"]),
        (vec!["B-two", "C-two"], vec!["B-one", "which branch?"]),
    ]
    .into_iter()
    .enumerate()
    {
        team.working(&["Ada"], n + 2).await;
        let told = team.questions("Ada")[n + 1].clone();
        assert!(has.iter().all(|text| told.contains(text)), "{told}");
        assert!(!not.iter().any(|text| told.contains(text)), "{told}");
        team.says("Ada", "NO_REPLY").await;
    }
    assert!(team.is_quiet());
}

/// Nobody guesses what a post without @name means: only one that says it is finished shares a turn.
#[tokio::test]
async fn a_question_a_failure_and_a_blocker_without_a_name_keep_a_turn_of_their_own() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    team.post("Start").await;
    team.working(&["Ada"], 1).await;
    let alone = [
        "Should this go to main?",
        "\u{bc30}\u{d3ec}\u{b97c} \u{c2b9}\u{c778}\u{d574} \u{c8fc}\u{c138}\u{c694}",
        "The build broke.",
        "Half is done.\nResult: problem \u{2014} no access",
        "Result: ok\nBut which branch?",
    ];
    team.reports("Bo", "B-one").await;
    team.reports("Cy", "C-one").await;
    for text in alone {
        team.writes("Bo", text).await;
    }
    team.reports("Bo", "B-two").await;
    team.reports("Cy", "C-two").await;
    team.post("Owner now?").await;
    team.says("Ada", "Started.").await;
    let mut turns = vec![vec!["Owner now?"], vec!["B-one", "C-one"]];
    turns.extend(alone.map(|text| vec![text]));
    turns.push(vec!["B-two", "C-two"]);
    for (n, wanted) in turns.iter().enumerate() {
        team.working(&["Ada"], n + 2).await;
        let told = team.questions("Ada")[n + 1].clone();
        let asked = told.split("Earlier in the room").next().unwrap();
        for text in turns.iter().flatten() {
            assert_eq!(
                asked.contains(text),
                wanted.contains(text),
                "{text}: {told}"
            );
        }
        team.says("Ada", "NO_REPLY").await;
    }
    team.settles().await;
    assert_eq!(team.sent("Ada"), turns.len() + 1);
    assert!(team.is_quiet());
}

#[tokio::test]
async fn reports_of_another_chain_keep_what_the_leader_may_still_hand_on() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    // Bo and Cy answer the leader in two chains, while a third question holds it.
    team.post("One").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "@Bo do one").await;
    team.post("Two").await;
    team.working(&["Ada"], 2).await;
    team.says("Ada", "@Cy do two").await;
    team.post("Three").await;
    team.working(&["Ada", "Bo", "Cy"], 1).await;
    team.working(&["Ada"], 3).await;
    team.says("Bo", "One is done.").await;
    team.says("Cy", "Two is done.").await;
    team.says("Ada", "Three.").await;
    team.working(&["Ada"], 4).await;
    let told = team.questions("Ada")[3].clone();
    assert!(told.contains("One is done."), "{told}");
    assert!(team.asked_on("Two is done.").carried_by.is_none());
    // In the first chain Cy was not called yet.
    team.says("Ada", "@Cy check one").await;
    assert_eq!(team.asked_last(), ["Cy"]);
    team.working(&["Ada"], 5).await;
    assert!(team.questions("Ada")[4].contains("Two is done."));
}

#[tokio::test]
async fn reports_of_a_turn_that_failed_are_asked_again_and_a_stop_ends_them_all() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    team.post("Start").await;
    team.working(&["Ada"], 1).await;
    for (name, text) in [("Bo", "B-one"), ("Cy", "C-one"), ("Bo", "B-two")] {
        team.reports(name, text).await;
    }
    team.says("Ada", "Started.").await;
    team.working(&["Ada"], 2).await;
    assert_eq!(
        team.asked_on("C-one").carried_by,
        Some(team.record().messages[1].seq)
    );
    team.ends(
        "Ada",
        json!({ "stopReason": "error", "errorMessage": "Overloaded." }),
    )
    .await;
    assert_eq!(team.asked_on("B-one").state, "failed");
    // Nobody read the others for sure: they go in again.
    team.working(&["Ada"], 3).await;
    let again = team.questions("Ada")[2].clone();
    assert!(
        again.contains("Cy: C-one") && again.contains("Bo: B-two"),
        "{again}"
    );
    team.command(json!({ "action": "roomStop", "id": team.room }))
        .await;
    assert_eq!(team.asked_on("C-one").state, "stopped");
    assert_eq!(team.asked_on("B-two").state, "stopped");
    assert!(team.is_quiet());
    assert_eq!(team.aborted().len(), 1);
}

#[tokio::test]
async fn an_answer_that_was_not_posted_neither_loses_nor_repeats_what_waits() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    let unposted =
        json!({ "stopReason": "stop", "reply": "private", "whole": "private\nNO_REPLY" });
    team.post("Start").await;
    team.working(&["Ada"], 1).await;
    for (name, text) in [("Bo", "B-one"), ("Cy", "C-one")] {
        team.reports(name, text).await;
    }
    team.post("Owner now?").await;
    team.says("Ada", "Started.").await;
    team.working(&["Ada"], 2).await;
    // The owner's answer mixed the marker with words: said on that post alone.
    team.ends("Ada", unposted.clone()).await;
    let asked = team.asked_on("Owner now?");
    assert_eq!(asked.state, "failed");
    assert!(asked.error.unwrap().contains("No reply was posted"));
    team.working(&["Ada"], 3).await;
    let told = team.questions("Ada")[2].clone();
    assert!(
        told.contains("Bo: B-one") && told.contains("Cy: C-one"),
        "{told}"
    );
    // The same after reports is quiet, and none of them comes again.
    team.ends("Ada", unposted).await;
    team.settles().await;
    for text in ["B-one", "C-one"] {
        let turn = team.asked_on(text);
        assert_eq!((turn.state.as_str(), turn.error), ("passed", None));
    }
    assert_eq!(team.sent("Ada"), 3);
    let kept = serde_json::to_string(&team.record()).unwrap();
    assert!(!kept.contains("private"));
    assert!(team.is_quiet());
}

/// #1301: the newest post is not the last one a member was asked.
#[tokio::test]
async fn a_late_result_goes_on_in_the_chain_of_the_question_asked_last() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    team.post("Start").await;
    team.working(&["Ada"], 1).await;
    team.reports("Cy", "C-one").await;
    team.post("Owner now?").await;
    team.says("Ada", "Started.").await;
    team.working(&["Ada"], 2).await;
    team.says("Ada", "@Bo do two").await;
    assert_eq!(team.asked_last(), ["Bo"]);
    team.working(&["Ada"], 3).await;
    assert!(team.questions("Ada")[2].contains("Cy: C-one"));
    team.says("Ada", "NO_REPLY").await;
    // What the turn on the report began ends after it, and calls Bo for the first time in that chain.
    let ada = team.thread("Ada");
    let args = json!({ "action": "post", "room": "Team", "text": "@Bo check C-one" });
    team.tool(&ada, args).await;
    assert_eq!(team.last().text, "@Bo check C-one");
    assert_eq!(team.asked_last(), ["Bo"]);
    assert_eq!(team.last().root, team.record().messages[1].root);
}

/// #1301: a question saved until its account signs in keeps nobody from stopping the one that went ahead of it.
#[tokio::test]
async fn an_owners_post_that_passed_a_saved_report_can_be_stopped() {
    for one in [true, false] {
        let root = Scratch::new();
        let team = Team::new(&root, &["Ada", "Bo"]).await;
        team.post("Start").await;
        team.working(&["Ada"], 1).await;
        team.reports("Bo", "B-one").await;
        team.control.rooms().change(&team.room, |room| {
            let post = room.messages.iter_mut().last().unwrap();
            post.turns[0].error = Some("[needs_auth]".into());
        });
        team.post("Owner now?").await;
        team.says("Ada", "Started.").await;
        team.working(&["Ada"], 2).await;
        team.until("taken", |team| team.asked_on("Owner now?").delivered)
            .await;
        let mut stop = json!({ "action": "roomStop", "id": team.room });
        if one {
            stop["bot"] = json!(team.ids["Ada"]);
        }
        team.command(stop).await;
        assert_eq!(team.asked_on("Owner now?").state, "stopped", "{one}");
        assert_eq!(team.aborted().len(), 1);
        // The saved one is withdrawn only by its own row.
        assert_eq!(team.asked_on("B-one").state, "asked");
    }
}

#[tokio::test]
async fn a_lane_lets_the_owner_go_first_only_while_the_post_can_go_in() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("Start").await;
    team.working(&["Ada"], 1).await;
    team.until("taken", |team| team.turns_delivered()).await;
    let ada = team.thread("Ada");
    let waits = |team: &Team| team.control.owner_waits_in(&ada);
    // The one at work does not wait, and a member's report is no owner's post.
    team.reports("Bo", "B-one").await;
    assert!(!waits(&team));
    team.post("And now?").await;
    assert!(waits(&team));
    assert!(!team.control.owner_waits_in(&team.home("Ada").await));
    team.control.rooms().change(&team.room, |room| {
        let post = room.messages.iter_mut().last().unwrap();
        post.turns[0].error = Some("[needs_auth]".into());
    });
    assert!(!waits(&team));
}
