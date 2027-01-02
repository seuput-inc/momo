//! A final belongs to one room question. A skipped final is explained privately on the next one.

use super::*;

#[tokio::test]
async fn an_earlier_handoff_does_not_swallow_a_new_addressed_final() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo", "Cy"]).await;
    team.post("Start").await;
    team.working(&["Ada"], 1).await;
    let post = json!({"action":"post","room":team.room,"text":"@Bo check the list."});
    team.tool(&team.thread("Ada"), post).await;
    team.post("Next").await;
    team.says("Ada", "@Cy check the totals.").await;
    assert_eq!(team.last().text, "@Cy check the totals.");
    assert_eq!(team.last().root, 1);
    assert_eq!(team.asked_last(), ["Cy"]);
    team.working(&["Bo", "Cy"], 1).await;
    team.working(&["Ada"], 2).await;
    assert!(!team.questions("Ada")[1].contains("not posted"));
    team.says("Ada", "NO_REPLY").await;
    team.settles().await;
    assert_eq!(team.questions("Bo").len(), 1);
    assert_eq!(team.questions("Cy").len(), 1);
    assert_eq!(team.record().messages.len(), 4);
}

#[tokio::test]
async fn an_unposted_final_is_explained_to_the_author_in_delivery_order_once() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("First").await;
    team.working(&["Ada"], 1).await;
    let post = json!({"action":"post","room":team.room,"text":"Report."});
    team.tool(&team.home("Bo").await, post).await;
    team.post("Priority").await;
    team.says("Ada", "First answer.").await;
    team.working(&["Ada"], 2).await;
    assert!(team.questions("Ada")[1].contains("Priority"));
    let post = json!({"action":"post","room":team.room,"text":"Public answer."});
    team.tool(&team.thread("Ada"), post).await;
    team.says("Ada", "draft-1371-only\nNO_REPLY").await;
    team.working(&["Ada"], 3).await;
    let prompt = &team.questions("Ada")[2];
    assert!(
        prompt.contains("Report.") && prompt.contains("previous answer"),
        "{prompt}"
    );
    assert!(prompt.contains("momo_room post") && prompt.contains("NO_REPLY"));
    assert!(!prompt.contains("draft-1371-only"));
    assert!(
        !serde_json::to_string(&team.record())
            .unwrap()
            .contains("draft-1371-only")
    );
    let state = team
        .control
        .bots_command(json!({"action":"get"}))
        .await
        .unwrap();
    let public = state["rooms"][0].to_string();
    assert!(!public.contains("omission") && !public.contains("draft-1371-only"));
    team.says("Ada", "NO_REPLY").await;
    team.post("Next").await;
    team.working(&["Ada"], 4).await;
    assert!(!team.questions("Ada")[3].contains("previous answer"));
    assert_eq!(team.record().messages.len(), 6);
}

#[tokio::test]
async fn intentional_silence_and_repeated_posts_do_not_prompt_a_resend() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("First").await;
    team.working(&["Ada"], 1).await;
    team.says("Ada", "NO_REPLY").await;
    team.post("Second").await;
    team.working(&["Ada"], 2).await;
    assert!(!team.questions("Ada")[1].contains("previous answer"));
    team.tool(
        &team.thread("Ada"),
        json!({"action":"post","room":team.room,"text":"Already sent."}),
    )
    .await;
    team.says("Ada", "Already sent.").await;
    team.post("Third").await;
    team.working(&["Ada"], 3).await;
    assert!(!team.questions("Ada")[2].contains("previous answer"));
    team.tool(
        &team.thread("Ada"),
        json!({"action":"post","room":team.room,"text":"Status."}),
    )
    .await;
    team.says("Ada", "@Unknown private task").await;
    team.post("@all Next").await;
    team.working(&["Ada"], 4).await;
    team.working(&["Bo"], 1).await;
    let prompt = &team.questions("Ada")[3];
    assert!(prompt.contains("previous answer") && prompt.contains("available member"));
    assert!(!team.questions("Bo")[0].contains("previous answer"));
    assert!(
        !serde_json::to_string(&team.record())
            .unwrap()
            .contains("private task")
    );
    assert_eq!(team.record().messages.len(), 6);
}

#[tokio::test]
async fn when_a_later_turn_replaced_an_unfinished_answer_nothing_private_is_replayed() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("First").await;
    team.working(&["Ada"], 1).await;
    team.change("Ada", |chat| {
        chat.question(&team.mail(1, &team.ids["Ada"]));
        chat.messages
            .push(json!({"role":"assistant","stopReason":"toolUse","content":"private progress"}));
        chat.question("another");
        chat.writes("private answer");
    });
    team.says("Ada", "private answer").await;
    assert_eq!(team.turn_of(1).state, "failed");
    assert_eq!(team.record().messages.len(), 1);
    team.post("Next").await;
    team.working(&["Ada"], 2).await;
    let prompt = &team.questions("Ada")[1];
    assert!(prompt.contains("previous answer") && prompt.contains("which turn"));
    assert!(!prompt.contains("private answer") && !prompt.contains("private progress"));
}

#[tokio::test]
async fn an_intermediate_tool_step_is_not_a_public_final_while_the_chat_continues() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("First").await;
    team.working(&["Ada"], 1).await;
    team.until("accepted", |team| team.turn_of(1).delivered)
        .await;
    team.change("Ada", |chat| {
        chat.last = json!({"id":10,"stopReason":"toolUse","reply":"private progress"});
    });
    team.show();
    team.control.settle_rooms().await;
    assert!(team.turn_of(1).open());
    assert_eq!(team.record().messages.len(), 1);
    team.says("Ada", "Ready.").await;
    assert_eq!(team.last().text, "Ready.");
    assert_eq!(team.record().messages.len(), 2);
}

#[tokio::test]
async fn split_outcomes_recover_only_the_room_questions_completed_final() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("First").await;
    team.working(&["Ada"], 1).await;
    team.change("Ada", |chat| {
        chat.question(&team.mail(1, &team.ids["Ada"]));
        chat.messages
            .push(json!({"role":"assistant","stopReason":"stop","content":[
                {"type":"thinking","thinking":"private"},
                {"type":"text","text":"Ready."}
            ]}));
    });
    team.ends("Ada", json!({"stopReason":"stop"})).await;
    assert_eq!(team.last().text, "Ready.");
    team.post("Second").await;
    team.working(&["Ada"], 2).await;
    team.change("Ada", |chat| {
        chat.question(&team.mail(3, &team.ids["Ada"]));
        chat.messages
            .push(json!({"role":"assistant","stopReason":"stop","content":[
                {"type":"text","text":"private progress"},
                {"type":"toolCall","id":"other","name":"read"}
            ]}));
    });
    team.ends("Ada", json!({"stopReason":"stop"})).await;
    assert_eq!(team.record().messages.len(), 3);
    assert!(
        !serde_json::to_string(&team.record())
            .unwrap()
            .contains("private")
    );
}

#[tokio::test]
async fn an_overlapping_turn_cannot_supply_the_rooms_final_or_extend_its_prefix() {
    for overwritten in [true, false] {
        let root = Scratch::new();
        let team = Team::new(&root, &["Ada"]).await;
        team.post("Status?").await;
        team.working(&["Ada"], 1).await;
        team.change("Ada", |chat| {
            chat.question(&team.mail(1, &team.ids["Ada"]));
            chat.messages
                .push(json!({"role":"assistant","stopReason":"stop","content":"Done."}));
            chat.messages
                .push(json!({"role":"user","content":"another turn"}));
            chat.writes("Done. private");
        });
        let reply = if overwritten {
            "Done. private"
        } else {
            "Done."
        };
        team.ends(
            "Ada",
            json!({"stopReason":"stop","reply":reply,"whole":"Done. private"}),
        )
        .await;
        assert_eq!(team.last().text, "Done.");
        assert_eq!(team.record().messages.len(), 2);
    }
}

#[tokio::test]
async fn a_paired_room_explains_a_suppressed_final_even_after_a_successful_post() {
    let mut three = paired::Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (room, host) = (&three.mac, &three.mini);
    room.post("Status?").await;
    let (chat, _) = three.asked("Rex").await;
    host.change_chat(&chat, |chat| chat.busy = true);
    host.tool(
        &chat,
        json!({"action":"post","room":room.room,"text":"Public."}),
    )
    .await;
    host.change_chat(&chat, |chat| {
        chat.busy = false;
        chat.last = json!({"id":1,"stopReason":"stop","reply":"draft-1371-only\nNO_REPLY"});
    });
    room.until("the final receipt", |t| !t.turn_of(1).open())
        .await;
    assert_eq!(room.turn_of(1).state, "replied");
    assert_eq!(room.record().messages.len(), 2);
    assert_eq!(room.last().text, "Public.");
    assert!(
        !serde_json::to_string(&room.record())
            .unwrap()
            .contains("draft-1371-only")
    );
    room.post("Next").await;
    let (_, prompt) = three.asked("Rex").await;
    assert!(
        prompt.contains("previous answer") && prompt.contains("momo_room post"),
        "{prompt}"
    );
    assert!(!prompt.contains("draft-1371-only"));
}
