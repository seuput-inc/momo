//! Inline views stay with the owner's answer on both routes to a group.

use super::*;
use crate::agentctl::service::a2ui::MAX_MESSAGES_BYTES;
use crate::agentctl::service::work::room_ui::RoomUi;
use crate::agentctl::service::work::rooms_shared::from_host;
use momo_remote::remote::devices::notices::ROOM_UI_MAX_BYTES;

pub(super) fn card(id: &str) -> Value {
    json!({"version":"1.0","createSurface":{"surfaceId":id,"components":[
        {"id":"root","component":"Model3D","url":"C:/game/scene.glb"}
    ]}})
}

fn update(id: &str) -> Value {
    json!({"version":"1.0","updateDataModel":{"surfaceId":id,"path":"/count","value":2}})
}

fn removed(id: &str) -> Value {
    json!({"version":"1.0","deleteSurface":{"surfaceId":id}})
}

impl Chat {
    pub(super) fn writes(&mut self, text: &str) {
        self.messages
            .push(json!({"role":"assistant","content":[{"type":"text","text":text}]}));
    }

    pub(super) fn question(&mut self, mail: &str) {
        self.messages
            .push(json!({"role":"custom","customType":"momo.mail",
            "details":{"id":mail,"kind":"question"}}));
    }

    pub(super) fn shows(&mut self, envelope: Value) {
        let id = format!("call-{}", self.messages.len());
        self.messages.push(json!({"role":"assistant","content":[
            {"type":"toolCall","id":id,"name":"mcp__momo__momo_ui","arguments":{"messages":[envelope]}}
        ]}));
        self.messages
            .push(json!({"role":"toolResult","toolCallId":id,"isError":false,
            "content":[{"type":"text","text":"A private answer"}]}));
    }
}

#[tokio::test]
async fn one_answer_keeps_text_and_calls_in_order_without_repeating_the_last_step() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    team.change("Ada", |chat| {
        chat.question("old");
        chat.writes("old reply");
        chat.question(&team.mail(1, &team.ids["Ada"]));
        chat.messages.push(json!({"role":"assistant","content":[
            {"type":"thinking","thinking":"private"},
            {"type":"text","text":"한🍑"},
            {"type":"toolCall","id":"same","name":"momo_ui","arguments":{"messages":[card("first")]}},
            {"type":"text","text":"중간"}
        ]}));
        chat.messages.push(json!({"role":"toolResult","toolCallId":"same","isError":false}));
        chat.shows(card("second"));
        chat.writes("끝");
        chat.messages.push(json!({"role":"user","content":"private question"}));
        chat.writes("private response");
    });
    team.says("Ada", "끝").await;
    let post = team.last();
    assert_eq!(post.text, "한🍑\n\n중간\n\n끝");
    assert_eq!(post.ui_messages, [card("first"), card("second")]);
    let wire = serde_json::to_value(&post).unwrap();
    assert_eq!(wire["uiOffsets"], json!([3, 7]));
    assert_eq!(serde_json::from_value::<RoomMessage>(wire).unwrap(), post);
}

#[tokio::test]
async fn a_mixed_handoff_moves_only_the_task_and_keeps_text_around_the_cards() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    team.change("Ada", |chat| {
        chat.question(&team.mail(1, &team.ids["Ada"]));
        chat.writes("A");
        chat.shows(card("first"));
        chat.writes("@Bo check\n\n---\n\nB");
        chat.shows(card("second"));
    });
    team.says("Ada", "C").await;
    let posts = team.record().messages;
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[1].text, "A\n\nB\n\nC");
    assert_eq!(
        serde_json::to_value(&posts[1]).unwrap()["uiOffsets"],
        json!([1, 4])
    );
    assert_eq!(posts[2].text, "@Bo check");
    assert!(posts[2].ui_messages.is_empty());
    assert_eq!(team.asked_last(), ["Bo"]);
}

#[tokio::test]
async fn a_card_after_a_handoff_returns_to_the_owner_even_without_a_divider() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    team.change("Ada", |chat| {
        chat.question(&team.mail(1, &team.ids["Ada"]));
        chat.writes("🍑 A");
        chat.shows(card("first"));
        chat.writes("@Bo 확인해 줘");
        chat.shows(card("second"));
        chat.writes("C");
    });
    team.says("Ada", "C").await;
    let posts = team.record().messages;
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[1].text, "🍑 A\n\nC");
    assert_eq!(posts[1].ui_offsets, [4, 4]);
    assert_eq!(posts[1].ui_messages, [card("first"), card("second")]);
    assert!(posts[1].turns.is_empty());
    assert_eq!(posts[2].text, "@Bo 확인해 줘");
    assert_eq!(team.asked_last(), ["Bo"]);
}

async fn hand_off_after_card(team: &Team) {
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    team.change("Ada", |chat| {
        chat.question(&team.mail(1, &team.ids["Ada"]));
        chat.writes("A");
        chat.shows(card("first"));
    });
    team.tool(
        &team.thread("Ada"),
        json!({"action":"post","room":team.room,"text":"@Bo check"}),
    )
    .await;
}

#[tokio::test]
async fn an_explicit_handoff_between_calls_keeps_the_rest_of_the_answer() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    hand_off_after_card(&team).await;
    team.change("Ada", |chat| {
        chat.writes("B");
        chat.shows(card("second"));
        chat.writes("C");
    });
    team.says("Ada", "C").await;
    let posts = team.record().messages;
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[1].text, "A\n\nB\n\nC");
    assert_eq!(posts[1].ui_offsets, [1, 4]);
    assert_eq!(posts[1].ui_messages, [card("first"), card("second")]);
    assert!(posts[1].turns.is_empty());
    assert_eq!(posts[2].text, "@Bo check");
    assert_eq!(team.asked_last(), ["Bo"]);
}

#[tokio::test]
async fn the_owner_can_get_a_last_paragraph_after_the_last_card_and_handoff() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    hand_off_after_card(&team).await;
    team.change("Ada", |chat| chat.writes("B"));
    team.says("Ada", "B").await;
    let posts = team.record().messages;
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[1].text, "A\n\nB");
    assert_eq!(posts[1].ui_offsets, [1]);
    assert_eq!(posts[2].text, "@Bo check");
}

#[tokio::test]
async fn a_paired_receipt_without_a_notice_keeps_a_complete_interleaved_answer() {
    let mut three = paired::Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (room, host) = (&three.mac, &three.mini);
    room.post("show").await;
    let (chat, _) = three.asked("Rex").await;
    host.change_chat(&chat, |chat| {
        chat.question(&room.mail(1, &host.ids["Rex"]));
        chat.writes("A");
        chat.shows(card("first"));
        chat.writes("B");
        chat.shows(card("second"));
        chat.writes("C");
        chat.last = json!({"id":10,"stopReason":"stop","reply":"C"});
    });
    room.until("the final receipt", |team| !team.turn_of(1).open())
        .await;
    let posts = room.record().messages;
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[1].text, "A\n\nB\n\nC");
    assert_eq!(posts[1].ui_offsets, [1, 4]);
    assert_eq!(posts[1].ui_messages, [card("first"), card("second")]);
}

#[tokio::test]
async fn paired_explicit_posts_and_final_receipts_keep_the_same_order() {
    let mut three = paired::Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (room, host) = (&three.mac, &three.mini);
    room.post("show").await;
    let (chat, _) = three.asked("Rex").await;
    host.change_chat(&chat, |chat| {
        chat.busy = true;
        chat.question(&room.mail(1, &host.ids["Rex"]));
        chat.writes("A");
        chat.shows(card("first"));
        chat.writes("B");
        chat.shows(card("second"));
    });
    host.tool(&chat, json!({"action":"post","room":room.room,"text":"C"}))
        .await;
    let first = room.last();
    assert_eq!(first.text, "A\n\nB\n\nC");
    assert_eq!(
        serde_json::to_value(&first).unwrap()["uiOffsets"],
        json!([1, 4])
    );
    host.change_chat(&chat, |chat| {
        chat.shows(update("first"));
        chat.shows(removed("second"));
        chat.writes("NO_REPLY");
    });
    host.answers(&chat, "@Uma check.").await;
    room.until("final reply", |team| !team.turn_of(1).open())
        .await;
    let posts = room.record().messages;
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[1].text, first.text);
    assert_eq!(
        posts[1].ui_messages,
        [
            card("first"),
            card("second"),
            update("first"),
            removed("second")
        ]
    );
    assert_eq!(
        serde_json::to_value(&posts[1]).unwrap()["uiOffsets"],
        json!([1, 4, 7, 7])
    );
    assert!(posts[2].ui_messages.is_empty());
    assert_eq!(room.asked_last(), ["Uma"]);
}

#[tokio::test]
async fn a_turn_keeps_its_successful_calls_in_order_and_no_other_turns_cards() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    let replacement = json!({"version":"1.0","updateComponents":{"surfaceId":"art",
        "components":[{"id":"root","component":"ImageCompare","before":"C:/a.png","after":"C:/b.png"}]}});
    team.change("Ada", |chat| {
        chat.question("different");
        chat.shows(card("unrelated"));
        chat.question(&team.mail(1, &team.ids["Ada"]));
        chat.shows(card("refused"));
        chat.messages.last_mut().unwrap()["isError"] = json!(true);
        chat.shows(card("art"));
        chat.shows(replacement.clone());
        chat.shows(update("art"));
        chat.shows(card("hidden"));
        chat.shows(removed("hidden"));
        chat.messages
            .push(json!({"role":"user","content":"a private turn"}));
        chat.shows(card("private"));
    });
    team.says("Ada", "OK").await;
    let expected = [
        card("art"),
        replacement,
        update("art"),
        card("hidden"),
        removed("hidden"),
    ];
    assert_eq!(team.last().text, "OK");
    assert_eq!(team.last().ui_messages, expected);
    let state = team
        .control
        .bots_command(json!({"action":"get"}))
        .await
        .unwrap();
    assert_eq!(
        state["rooms"][0]["messages"][1]["uiMessages"],
        json!(expected)
    );
    team.post("again").await;
    team.working(&["Ada"], 2).await;
    team.says("Ada", "plain").await;
    assert!(team.last().ui_messages.is_empty());
}

#[tokio::test]
async fn a_quiet_retry_split_across_text_blocks_cannot_be_posted_with_a_card() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    team.change("Ada", |chat| {
        chat.question(&team.mail(1, &team.ids["Ada"]));
        chat.shows(card("scene"));
        chat.messages.push(json!({"role":"assistant","content":[
            {"type":"text","text":"NO_REPLY回归 Wait"},
            {"type":"text","text":".`NO_REPLY`.NO_"},
            {"type":"text","text":"REPLY"}
        ]}));
    });
    team.ends(
        "Ada",
        json!({
            "stopReason":"stop",
            "reply":"NO_REPLY回归 Wait\n.`NO_REPLY`.NO_\nREPLY",
            "whole":"NO_REPLY回归 Wait.`NO_REPLY`.NO_REPLY"
        }),
    )
    .await;
    assert_eq!(team.last().ui_messages, [card("scene")]);
    assert_eq!(team.last().text, "");

    team.post("explain").await;
    team.working(&["Ada"], 2).await;
    let seq = team.last().seq;
    team.change("Ada", |chat| {
        chat.question(&team.mail(seq, &team.ids["Ada"]));
        chat.messages.push(json!({"role":"assistant","content":[
            {"type":"text","text":"NO_REPLY"},
            {"type":"text","text":" 규칙을 수정했습니다."}
        ]}));
        chat.shows(card("explanation"));
    });
    team.says("Ada", "NO_REPLY").await;
    assert_eq!(team.last().text, "NO_REPLY\n\n규칙을 수정했습니다.");
    assert_eq!(team.last().ui_messages, [card("explanation")]);
}

#[tokio::test]
async fn a_card_keeps_progress_before_a_quiet_block_but_drops_a_split_retry() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    for (index, (first, last, expected)) in [
        ("Progress update", "NO_REPLY", "Progress update"),
        ("Progress update.", "NO_REPLY", "Progress update."),
        ("작업을 완료했습니다.", "NO_REPLY", "작업을 완료했습니다."),
        ("Progress update\n", "NO_REPLY", "Progress update"),
        ("NO_REPLY回归 Wait.", "NO_REPLY", ""),
        ("완료했습니다.NO_", "REPLY", "완료했습니다."),
        ("첫 문단", "다음 문단.NO_REPLY", "첫 문단\n\n다음 문단."),
    ]
    .into_iter()
    .enumerate()
    {
        team.post("progress").await;
        team.working(&["Ada"], index + 1).await;
        let seq = team.last().seq;
        team.change("Ada", |chat| {
            chat.question(&team.mail(seq, &team.ids["Ada"]));
            chat.messages.push(json!({"role":"assistant","content":[
                {"type":"text","text":first},
                {"type":"text","text":last}
            ]}));
            chat.shows(card("progress"));
        });
        team.says("Ada", "NO_REPLY").await;
        assert_eq!(team.last().ui_messages, [card("progress")]);
        assert_eq!(team.last().text, expected, "{first:?} + {last:?}");
    }
}

#[tokio::test]
async fn a_card_can_be_the_whole_reply_but_a_deleted_one_makes_no_blank_post() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    for (index, words) in ["", "NO_REPLY", ""].into_iter().enumerate() {
        team.post("@Bo show").await;
        team.working(&["Bo"], index + 1).await;
        let seq = team.last().seq;
        team.change("Bo", |chat| {
            chat.question(&team.mail(seq, &team.ids["Bo"]));
            chat.shows(card("scene"));
            if index == 2 {
                chat.shows(removed("scene"));
            }
        });
        team.says("Bo", words).await;
        if index == 2 {
            assert_eq!(team.last().seq, seq);
            assert_eq!(team.turn_of(seq).state, "passed");
        } else {
            assert_eq!(team.last().text, "");
            assert_eq!(team.last().ui_messages, [card("scene")]);
            assert_eq!(team.turn_of(seq).state, "replied");
        }
    }
    assert!(team.questions("Ada").is_empty());
}

#[tokio::test]
async fn updates_to_a_tool_post_stay_with_the_owner_when_final_words_hand_off() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    team.change("Ada", |chat| {
        chat.question(&team.mail(1, &team.ids["Ada"]));
        chat.shows(card("art"));
    });
    team.tool(
        &team.thread("Ada"),
        json!({"action":"post","room":team.room,"text":"Here."}),
    )
    .await;
    assert_eq!(team.last().ui_messages, [card("art")]);
    team.change("Ada", |chat| chat.shows(update("art")));
    team.says("Ada", "@Bo check.").await;
    let room = team.record();
    assert_eq!(room.messages.len(), 3);
    assert_eq!(room.messages[1].ui_messages, [card("art"), update("art")]);
    assert!(room.messages[2].ui_messages.is_empty());
    assert_eq!(team.asked_last(), ["Bo"]);
}

#[tokio::test]
async fn a_paired_notice_needs_a_real_unstopped_question_to_attach_cards() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.rex(&["Ada", "Rex"]).await;
    team.post("room note").await;
    let post = |seq| json!({"mailId":team.mail(seq, "bot-rex"),"uiMessages":[card("scene")]});
    team.rex_posts("note", "p1", post(1)).await;
    assert_eq!(team.last().text, "note");
    assert!(team.last().ui_messages.is_empty());
    team.host_says(3, json!({"over":false}));
    team.post("@Rex show").await;
    team.until("asked", Team::turns_delivered).await;
    team.command(json!({"action":"roomStop","id":team.room,"bot":"bot-rex"}))
        .await;
    team.rex_posts("late", "p2", post(3)).await;
    assert_eq!(team.turn_of(3).state, "stopped");
    assert_eq!(team.last().text, "late");
    assert!(team.last().ui_messages.is_empty());
    team.rex_posts("", "p3", post(3)).await;
    assert_eq!(team.last().id, "p2");
}

#[tokio::test]
async fn a_card_after_an_explicit_task_is_separate_and_a_late_notice_cannot_revert_it() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.rex(&["Ada", "Rex"]).await;
    team.host_says(1, json!({"over":false}));
    team.post("@Rex show").await;
    team.until("asked", Team::turns_delivered).await;
    let mail = team.mail(1, "bot-rex");
    team.rex_posts("@Ada check", "p1", json!({"mailId":mail}))
        .await;
    let ui = json!([card("scene"), update("scene")]);
    team.host_says(1, json!({"over":true,"state":"passed","uiMessages":ui}));
    team.until("Rex replied", |t| !t.turn_of(1).open()).await;
    team.rex_posts(
        "@Ada check",
        "p1",
        json!({"mailId":mail,"uiMessages":[card("scene")]}),
    )
    .await;
    team.rex_posts("@Ada check", "p1", json!({"mailId":mail}))
        .await;
    let posts = team.record().messages;
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[1].id, "p1");
    assert_eq!(posts[1].turns.len(), 1);
    assert!(posts[1].ui_messages.is_empty());
    assert_eq!(json!(posts[2].ui_messages), ui);
    assert!(posts[2].turns.is_empty() && posts[2].text.is_empty());
    assert_eq!(team.turn_of(1).handed, 1);
}

#[tokio::test]
async fn deleting_the_only_card_retains_the_handoff_with_no_empty_row_or_duplicate() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.rex(&["Ada", "Rex"]).await;
    team.host_says(1, json!({"over":false}));
    team.post("@Rex show").await;
    team.until("asked", Team::turns_delivered).await;
    let post = json!({"mailId":team.mail(1, "bot-rex"),"uiMessages":[card("scene")]});
    team.rex_posts("@Ada check", "p1", post.clone()).await;
    assert_eq!(team.record().messages[1].ui_messages, [card("scene")]);
    let original = team.last();
    team.host_says(
        1,
        json!({"over":true,"state":"passed","uiMessages":[card("scene"),removed("scene")]}),
    );
    team.until("Rex replied", |t| !t.turn_of(1).open()).await;
    team.rex_posts("@Ada check", "p1", post).await;
    let view = team
        .control
        .bots_command(json!({"action":"get"}))
        .await
        .unwrap();
    let shown = view["rooms"][0]["messages"].as_array().unwrap();
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[1]["id"], original.id);
    assert_eq!(shown[1]["seq"], original.seq);
    assert_eq!(shown[1]["root"], original.root);
    assert!(shown[1].get("uiMessages").is_none());
    assert_eq!(team.turn_of(1).handed, 1);
}

#[tokio::test]
async fn the_cap_counts_all_calls_in_utf8_and_preserves_whole_earlier_calls() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    let big = |id| {
        let mut view = card(id);
        view["createSurface"]["dataModel"] = json!({"alt":"한".repeat(MAX_MESSAGES_BYTES / 5)});
        view
    };
    team.change("Ada", |chat| {
        chat.question(&team.mail(1, &team.ids["Ada"]));
        chat.shows(big("first"));
        chat.shows(big("second"));
    });
    team.says("Ada", "").await;
    let kept = team.last().ui_messages;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["createSurface"]["surfaceId"], "first");
    assert!(serde_json::to_vec(&kept).unwrap().len() <= MAX_MESSAGES_BYTES);
}

#[test]
fn an_invalid_card_in_a_paired_feed_does_not_hide_the_group_or_text() {
    let mut huge = card("big");
    huge["createSurface"]["dataModel"] = json!({"alt":"x".repeat(MAX_MESSAGES_BYTES)});
    let rooms = json!([{"id":"g","name":"G","messages":[
        {"author":"b","text":"kept","uiMessages":[huge]},
        {"author":"b","text":"also kept","uiMessages":"bad"},
        {"author":"owner","turns":[{"pendingUi":[card("private")],"pendingLayout":{"text":"secret","offsets":[0]}}],"uiMessages":[card("ignored")],"uiOffsets":[0]},
        {"author":"b","uiMessages":[card("shown")]},
        {"author":"b","text":"🍑","uiMessages":[card("valid")],"uiOffsets":[1]},
        {"author":"b","text":"한🍑","uiMessages":[card("valid")],"uiOffsets":[1]}
    ]}]);
    let read = from_host(Some(&rooms), "desktop").unwrap();
    let posts = &read[0]["messages"];
    assert_eq!(posts[0]["text"], "kept");
    assert_eq!(posts[1]["text"], "also kept");
    for index in 0..3 {
        assert!(posts[index].get("uiMessages").is_none());
    }
    assert!(posts[2]["turns"][0].get("pendingUi").is_none());
    assert!(posts[2]["turns"][0].get("pendingLayout").is_none());
    assert!(posts[2].get("uiOffsets").is_none());
    assert_eq!(posts[3]["uiMessages"], json!([card("shown")]));
    assert!(posts[4].get("uiOffsets").is_none());
    assert_eq!(posts[4]["uiMessages"], json!([card("valid")]));
    assert_eq!(posts[5]["uiOffsets"], json!([1]));
}

#[tokio::test]
async fn a_paired_bot_can_answer_only_with_a_card_or_post_it_with_its_text() {
    let mut three = paired::Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (room, host) = (&three.mac, &three.mini);
    room.post("show").await;
    let (chat, _) = three.asked("Rex").await;
    host.change_chat(&chat, |chat| {
        chat.question(&room.mail(1, &host.ids["Rex"]));
        chat.shows(card("scene"));
        chat.last = json!({"id":10,"stopReason":"stop"});
    });
    room.until("the final receipt", |t| !t.turn_of(1).open())
        .await;
    assert_eq!(room.last().ui_messages, [card("scene")]);
    assert_eq!(room.last().text, "");
    room.post("another").await;
    let (chat, _) = three.asked("Rex").await;
    host.change_chat(&chat, |chat| {
        chat.busy = true;
        chat.question(&room.mail(3, &host.ids["Rex"]));
        chat.shows(card("new"));
    });
    host.tool(
        &chat,
        json!({"action":"post","room":room.room,"text":"Done."}),
    )
    .await;
    assert!(room.turn_of(3).open());
    assert_eq!(room.last().ui_messages, [card("new")]);
    host.change_chat(&chat, |chat| chat.shows(update("new")));
    host.answers(&chat, "@Uma check.").await;
    room.until("the latest cards", |t| !t.turn_of(3).open())
        .await;
    assert_eq!(
        room.record().messages[3].ui_messages,
        [card("new"), update("new")]
    );
    assert_eq!(room.record().messages.len(), 5);
    assert!(room.last().ui_messages.is_empty());
    assert_eq!(room.asked_last(), ["Uma"]);
}

#[test]
fn invalid_or_oversize_views_do_not_enter_the_room() {
    assert_eq!(ROOM_UI_MAX_BYTES, MAX_MESSAGES_BYTES);
    let mut huge = card("art");
    huge["createSurface"]["dataModel"] = json!({"x":"한".repeat(MAX_MESSAGES_BYTES / 3)});
    for invalid in [
        json!([huge]),
        json!([update("unknown")]),
        json!([{"version":"1.0","callRendererFunction":{"functionCallId":"x"}}]),
    ] {
        assert!(RoomUi::checked(&invalid).messages.is_empty());
    }
}

#[tokio::test]
async fn direct_visuals_from_home_survive_replay_without_exporting_the_chat() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let home = team.home("Ada").await;
    let image = root.0.join("sample.png");
    std::fs::write(&image, momo_base::fs::picture::pixel_png()).unwrap();
    let request = json!({"action":"post","room":team.room, "request_id":"art",
        "uiMessages":[card("scene")],"images":[image]});
    team.tool(&home, request.clone()).await;
    team.tool(&home, request).await;
    std::fs::remove_file(&image).unwrap();
    assert_eq!(team.record().messages.len(), 1);
    let post = team.last();
    assert_eq!(post.ui_messages.len(), 2);
    assert_eq!(post.ui_messages[0], card("scene"));
    let saved = &post.ui_messages[1]["createSurface"]["components"][0];
    assert_eq!(saved["component"], "Image");
    assert!(saved["url"].as_str().unwrap().starts_with("momo-image:"));
    assert!(post.text.is_empty());
    assert_eq!(RoomUi::visibility(&json!(post.ui_messages)), Some(true));
    let view = team.control.rooms_view();
    assert_eq!(
        view[0]["messages"][0]["uiMessages"],
        json!(post.ui_messages)
    );
    for bad in [
        json!({"action":"post","room":team.room,"text":"bad","uiMessages":[update("absent")]}),
        json!({"action":"post","room":team.room,"text":"bad","images":["../outside.png"]}),
        json!({"action":"read","room":team.room,"uiMessages":[card("invalid")]}),
    ] {
        team.room_error(&home, bad).await;
    }
    assert_eq!(team.record().messages.len(), 1);
}

#[tokio::test]
async fn direct_visuals_from_a_paired_home_are_kept_as_group_files() {
    let mut three = paired::Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (room, host) = (&three.mac, &three.mini);
    host.follows("Mini", "Mac", room).await;
    let home = host.home("Rex").await;
    let image =
        std::path::PathBuf::from(&host.control.bot_named("Rex").unwrap().folder).join("sample.png");
    let bytes = momo_base::fs::picture::noisy(900, 900, 255);
    assert!(bytes.len() > 2 * 1024 * 1024);
    std::fs::write(&image, &bytes).unwrap();
    let gallery = json!({"version":"1.0","createSurface":{"surfaceId":"photos","components":[
        {"id":"root","component":"Gallery","images":[{"url":image},{"url":image}]}
    ]}});
    host.tool(
        &home,
        json!({"action":"post","room":room.room,"uiMessages":[gallery]}),
    )
    .await;
    std::fs::remove_file(&image).unwrap();
    let uploaded = host.asked_there("roomPicture");
    assert_eq!(uploaded.len(), bytes.len().div_ceil(2 * 1024 * 1024));
    assert_eq!(uploaded[0]["index"], 0);
    assert_eq!(uploaded.last().unwrap()["last"], true);
    let post = room.last();
    let shown = &post.ui_messages[0]["createSurface"]["components"][0]["images"];
    let relative = shown[0]["url"].as_str().unwrap();
    assert_eq!(shown[1]["url"], relative);
    assert!(relative.starts_with(&format!("{}/", room.room)));
    assert_eq!(
        std::fs::read(room.control.room_files().unwrap().join(relative)).unwrap(),
        bytes
    );
    assert_eq!(
        room.control.rooms_view()[0]["messages"][0]["uiInRoom"],
        true
    );
    assert!(!json!(post).to_string().contains("sample.png"));
}

#[tokio::test]
async fn direct_visuals_reject_sensitive_files_links_and_untrusted_picture_receipts() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let home = team.home("Ada").await;
    let folder = root.0.join(".ssh");
    std::fs::create_dir_all(&folder).unwrap();
    let png = momo_base::fs::picture::pixel_png();
    let picture = folder.join("private.png");
    std::fs::write(&picture, &png).unwrap();
    let post = |image: &std::path::Path| json!({"action":"post","room":team.room,"images":[image]});
    team.room_error(&home, post(&picture)).await;
    let link = root.0.join("link.png");
    if crate::fs::disk::test_symlink(&picture, &link) {
        team.room_error(&home, post(&link)).await;
    }
    team.room_error(&home,json!({"action":"post","room":team.room,"images":[format!("momo-image:{}", "a".repeat(64))]})).await;
    assert!(team.record().messages.is_empty());

    let mut three = paired::Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (room, host) = (&three.mac, &three.mini);
    let bot = &host.ids["Rex"];
    let hash = momo_base::sha256_hex(&png);
    use base64::Engine;
    let mut part = json!({"action":"roomPicture","room":room.room,"bot":bot,"index":0,"last":true,
        "upload":"picture-test","dataBase64":base64::engine::general_purpose::STANDARD.encode(&png),
        "sha256":"a".repeat(64)});
    assert!(
        room.control
            .bots_from(part.clone(), "Mini", "Mini", None)
            .await
            .is_err()
    );
    part["sha256"] = json!(hash);
    assert!(
        room.control
            .bots_from(part.clone(), "Desk", "Desk", None)
            .await
            .is_err()
    );
    let receipt = room
        .control
        .bots_from(part, "Mini", "Mini", None)
        .await
        .unwrap();
    assert_eq!(receipt["sha256"], hash);
    let mut request = json!({"action":"roomVisualPost","directUi":true,"room":room.room,"bot":bot,
    "id":"sample","text":"","said":"unasked","roomPictures":{(hash.clone()):receipt["file"]},
    "uiMessages":[{"version":"1.0","createSurface":{"surfaceId":"picture","components":[
        {"component":"Image","id":"root","url":format!("momo-image:{hash}")}
    ]}}]});
    let stored = receipt["file"]["path"].as_str().unwrap();
    request["roomPictures"][&hash]["path"] = json!("../escape.png");
    assert!(
        room.control
            .bots_from(request.clone(), "Mini", "Mini", None)
            .await
            .is_err()
    );
    request["roomPictures"][&hash]["path"] = json!(stored);
    let path = room.control.room_files().unwrap().join(stored);
    std::fs::write(&path, vec![0; png.len()]).unwrap();
    assert!(
        room.control
            .bots_from(request, "Mini", "Mini", None)
            .await
            .is_err()
    );
    assert!(room.record().messages.is_empty());
}

#[tokio::test]
async fn direct_visuals_keep_each_room_post_and_never_fold_a_new_card_into_an_earlier_one() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    for key in ["first", "second"] {
        team.tool(
            &team.thread("Ada"),
            json!({"action":"post","room":team.room,"uiMessages":[card(key)]}),
        )
        .await;
    }
    team.says("Ada", "NO_REPLY").await;
    let posts = team.record().messages;
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[1].ui_messages, [card("first")]);
    assert_eq!(posts[2].ui_messages, [card("second")]);
}

#[tokio::test]
async fn direct_visuals_keep_a_paired_rooms_automatic_slider_after_the_original_is_gone() {
    paired_slider(false).await;
}

#[tokio::test]
async fn a_paired_schedule_result_delivers_a_room_owned_image() {
    paired_slider(true).await;
}

async fn paired_slider(followup: bool) {
    let mut three = paired::Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (room, host) = (&three.mac, &three.mini);
    room.post("compare").await;
    let (chat, _) = three.asked("Rex").await;
    if followup {
        let origin = host.control.group_origin(&chat, &host.ids["Rex"]).unwrap();
        host.change_chat(&chat, |c| {
            c.last = json!({"id":1,"stopReason":"stop","reply":"NO_REPLY"})
        });
        room.until("initial receipt", |t| !t.turn_of(1).open())
            .await;
        host.control
            .schedule_result(&origin, "compare", "Inspect both versions")
            .await
            .unwrap();
        let (thread, prompt) = three.asked("Rex").await;
        assert_eq!(thread, chat);
        assert!(prompt.contains("Inspect both versions"));
    }
    let seq = room.last().seq;
    let folder = host.control.bot_named("Rex").unwrap().folder;
    let picture = std::path::Path::new(&folder).join("check.png");
    let bytes = momo_base::fs::picture::pixel_png();
    std::fs::write(&picture, &bytes).unwrap();
    let mut cards = json!([{"version":"1.0","createSurface":{"surfaceId":"pair","components":[
        {"component":"ImageCompare","id":"root","before":picture,"after":picture}
    ]}}]);
    let profile = host.control.bots().profile().unwrap().to_owned();
    let original = cards[0].clone();
    let snapshots =
        crate::agentctl::service::a2ui::snapshot_images(&folder, &profile, &mut cards).unwrap();
    std::fs::remove_file(picture).unwrap();
    host.change_chat(&chat, |c| {
        c.question(&room.mail(seq, &host.ids["Rex"]));
        c.shows(original);
        c.messages.last_mut().unwrap()["details"] = json!({"imageSnapshots":snapshots});
        let reply = if followup {
            "Comparison ready"
        } else {
            "NO_REPLY"
        };
        c.last = json!({"id":7,"stopReason":"stop","reply":reply});
    });
    room.until("final card", |r| !r.turn_of(seq).open()).await;
    let post = room.last();
    let cmp = &post.ui_messages[0]["createSurface"]["components"][0];
    assert_eq!(cmp["before"], cmp["after"]);
    let saved = room
        .control
        .room_files()
        .unwrap()
        .join(cmp["before"].as_str().unwrap());
    assert_eq!(std::fs::read(&saved).unwrap(), bytes);
    assert_eq!(host.asked_there("roomPicture").len(), 1);
    room.command(json!({"action":"roomDelete","id":room.room}))
        .await;
    assert!(!saved.exists());
}

#[tokio::test]
async fn direct_visuals_are_independent_of_the_automatic_replay_in_the_same_turn() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    team.tool(
        &team.thread("Ada"),
        json!({"action":"post","room":team.room,
        "text":"First","uiMessages":[card("first")]}),
    )
    .await;
    team.change("Ada", |c| {
        c.question(&team.mail(1, &team.ids["Ada"]));
        c.shows(card("second"));
    });
    team.says("Ada", "NO_REPLY").await;
    let posts = team.record().messages;
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[1].text, "First");
    assert_eq!(posts[1].ui_messages, [card("first")]);
    assert_eq!(posts[2].ui_messages, [card("second")]);
    assert!(posts[2].text.is_empty());
}

#[tokio::test]
async fn direct_visuals_never_export_a_typed_profile_reference_or_sensitive_source() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    team.post("show").await;
    team.working(&["Ada"], 1).await;
    let reference = format!("momo-image:{}", "a".repeat(64));
    team.change("Ada", |chat| {
        chat.question(&team.mail(1, &team.ids["Ada"]));
        for (id, url) in [("typed", reference.as_str()), ("private", ".ssh/photo.png")] {
            chat.shows(
                json!({"version":"1.0","createSurface":{"surfaceId":id,"components":[
                    {"component":"Image","id":"root","url":url}
                ]}}),
            );
        }
        chat.messages.last_mut().unwrap()["details"] =
            json!({"imageSnapshots":{"/0/createSurface/components/0/url":reference}});
        chat.shows(card("public"));
    });
    team.says("Ada", "Shown.").await;
    assert_eq!(team.last().ui_messages, [card("public")]);
}

#[tokio::test]
async fn a_group_followup_posts_cards_once_and_never_repeats_explicit_or_quiet_finals() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    team.post("Check").await;
    team.working(&["Ada"], 1).await;
    team.until("delivered", Team::turns_delivered).await;
    let origin = team
        .control
        .group_origin(&team.thread("Ada"), &team.ids["Ada"])
        .unwrap();
    team.says("Ada", "NO_REPLY").await;
    for (n, event) in ["card", "manual", "quiet"].into_iter().enumerate() {
        assert!(
            team.control
                .group_followup(&origin, event, "private input")
                .await
                .unwrap()
        );
        team.working(&["Ada"], n + 2).await;
        let seq = team.last().seq;
        team.change("Ada", |chat| chat.question(&team.mail(seq, &origin.bot)));
        match event {
            "card" => {
                team.change("Ada", |chat| chat.shows(card("result")));
                team.says("Ada", "Complete.").await;
                assert_eq!(team.last().ui_messages, [card("result")]);
            }
            "manual" => {
                team.tool(
                    &team.thread("Ada"),
                    json!({"action":"post","room":team.room,"text":"Posted."}),
                )
                .await;
                team.says("Ada", "@Bo private memo").await;
                assert_eq!(team.last().text, "Posted.");
            }
            _ => team.says("Ada", "private memo\nNO_REPLY").await,
        }
        assert_eq!(
            team.control
                .group_followup_pending(&origin, event)
                .await
                .unwrap(),
            None
        );
    }
    let shown = team.control.rooms_view();
    assert_eq!(shown[0]["messages"].as_array().unwrap().len(), 3);
    assert!(!shown.to_string().contains("private"));
    assert!(!shown.to_string().contains("NO_REPLY"));
    assert!(team.questions("Bo").is_empty());
    team.update(json!({"bots":["Bo"]})).await;
    assert!(
        !team
            .control
            .group_followup(&origin, "late", "stale")
            .await
            .unwrap()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paired_followup_collects_public_text_and_cards_under_the_exact_event_receipt() {
    let mut three = paired::Three::new().await;
    three.mac.group(&["Rex", "Uma"]).await;
    let (owner, host) = (&three.mac, &three.mini);
    owner.post("Check").await;
    let (chat, _) = three.asked("Rex").await;
    let origin = host.control.group_origin(&chat, &host.ids["Rex"]).unwrap();
    host.change_chat(&chat, |chat| {
        chat.last = json!({"id":1,"stopReason":"stop","reply":"NO_REPLY"})
    });
    owner
        .until("initial answer", |t| !t.turn_of(1).open())
        .await;
    for (n, event) in ["done", "explicit", "silent"].into_iter().enumerate() {
        assert!(
            host.control
                .group_followup(&origin, event, "raw private report")
                .await
                .unwrap()
        );
        let seq = owner.last().seq;
        let (thread, prompt) = three.asked("Rex").await;
        assert!(prompt.contains("raw private report"));
        assert_eq!(chat, thread);
        host.change_chat(&thread, |chat| {
            chat.busy = true;
            chat.question(&owner.mail(seq, &origin.bot));
            if n == 0 {
                chat.shows(card("result"));
            }
        });
        if n == 1 {
            host.tool(
                &thread,
                json!({"action":"post","room":owner.room,"text":"Already posted."}),
            )
            .await;
        }
        let reply = ["Finished.", "@Uma private memo", "NO_REPLY"][n];
        host.change_chat(&thread, |chat| {
            chat.busy = false;
            if n != 0 {
                chat.shows(card("private"));
            }
            chat.last = json!({"id":n + 2,"stopReason":"stop","reply":reply});
        });
        owner.until("receipt", |t| !t.turn_of(seq).open()).await;
        assert!(
            host.control
                .group_followup(&origin, event, "second attempt")
                .await
                .unwrap()
        );
        if n == 0 {
            assert_eq!(owner.last().text, "Finished.");
            assert_eq!(owner.last().ui_messages, [card("result")]);
        }
    }
    let shown = owner.control.rooms_view();
    assert_eq!(shown[0]["messages"].as_array().unwrap().len(), 3);
    assert_eq!(shown[0]["messages"][2]["text"], "Already posted.");
    assert!(!shown.to_string().contains("private"));
    assert!(!shown.to_string().contains("NO_REPLY"));
    assert!(
        !owner
            .asked_there("roomAsk")
            .iter()
            .any(|q| q.to_string().contains("raw private report"))
    );
    owner
        .command(json!({"action":"roomDelete","id":owner.room}))
        .await;
    assert!(
        !host
            .control
            .group_followup(&origin, "stale", "late")
            .await
            .unwrap()
    );
}
