use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use serde_json::json;

use super::super::test_support::{finished_turn, scripted_round};
use super::super::*;
use super::*;
use crate::agent::attachments::pictures;
use crate::agent::backends::test_steps::send_text;
use crate::agent::tools::LocalToolExecutor;
use crate::agent::types::DirectApiConfig;

/// 40k holds 23 616 tokens before it is compacted, whatever a request reserves for its answer.
const LIMITS: Limits = Limits {
    point: 23_616,
    overhead: 0,
    window: 40_000,
    output: Some(4_096),
};

fn call(id: usize, name: &str, arguments: Value) -> ConversationMessage {
    ConversationMessage::assistant_with_tools(
        "",
        vec![RecordedToolCall {
            name: name.into(),
            call_id: id.to_string(),
            arguments,
        }],
    )
}

/// A person's request and `rounds` of a tool answering `size` bytes.
fn work(rounds: usize, size: usize) -> Vec<ConversationMessage> {
    let mut history = vec![ConversationMessage::user("fix the build")];
    for id in 0..rounds {
        history.push(call(
            id,
            "read_file",
            json!({ "path": format!("src/{id}.rs") }),
        ));
        history.push(ConversationMessage::tool_result(
            id.to_string(),
            "read_file",
            format!("HEAD{id} {}TAIL{id}", "x".repeat(size)),
            false,
        ));
    }
    history
}

fn plan(projection: &ContextProjection, history: &[ConversationMessage], need: Need) -> Plan {
    projection.plan(history, history, &LIMITS, need)
}

fn rereads(content: &str) -> Vec<ConversationMessage> {
    (0..3)
        .flat_map(|id| {
            [
                call(
                    id,
                    "read_file",
                    json!({"path":"note.txt", "start_line":1, "end_line":2, "max_bytes":8192}),
                ),
                ConversationMessage::tool_result(id.to_string(), "read_file", content, false),
            ]
        })
        .collect()
}

#[test]
fn references_only_point_to_full_reads_still_present_after_each_cut() {
    let history = rereads(&"한글".repeat(900));
    let view = ContextProjection::default();
    let wire = view.view(&history);
    assert_eq!(wire[1], history[1]);
    assert_eq!(wire[3].content, r#"[Same read_file result as call "0"]"#);
    assert_eq!(wire[5].content, wire[3].content);
    assert_eq!(view.view(&history[..4]), wire[..4]);
    assert!(matches!(plan(&view, &history, Need::Pressure), Plan::Fits));
    for cursor in ["[0,2]", "[2,2]"] {
        let wire = ContextProjection::restore(cursor, &history).view(&history);
        let tail = &wire[wire.len() - 4..];
        assert_eq!(tail[1], history[3], "{cursor}");
        assert_eq!(tail[3].content, r#"[Same read_file result as call "1"]"#);
        assert!(tool_results_adjacent(&wire));
    }

    // Even the second, bounded cut of the summarizer's input must not leave a reference into its digest.
    let mut short = rereads(&"x".repeat(1_000));
    short.insert(2, ConversationMessage::user("earlier ".repeat(2_000)));
    let bounded = view.source(&short, short.len(), &LIMITS, 1_500);
    assert_eq!(bounded.len(), 5);
    assert_eq!(bounded[2], short[4]);
    assert_eq!(bounded[4].content, r#"[Same read_file result as call "1"]"#);
}

#[test]
fn only_complete_successful_reads_with_the_same_arguments_and_bytes_can_be_referenced() {
    let view = ContextProjection::default();
    let text = "unchanged ".repeat(100);
    let pair = &rereads(&text)[..4];
    for (key, different) in [
        ("path", json!("other.txt")),
        ("start_line", json!(2)),
        ("end_line", json!(3)),
        ("max_bytes", json!(4096)),
    ] {
        let mut history = pair.to_vec();
        history[2].tool_calls[0].arguments[key] = different;
        assert_eq!(view.view(&history), history, "{key}");
    }
    for at in [1, 3] {
        let mut history = pair.to_vec();
        history[at].is_error = true;
        assert_eq!(view.view(&history), history);
        history[at].is_error = false;
        history[at].content.replace_range(500..501, "!");
        assert_eq!(view.view(&history), history);
    }
    // A new success after a failure, or after the file changed and changed back, carries its own full text.
    let mut history = rereads(&text);
    history[3].is_error = true;
    assert_eq!(view.view(&history), history);
    history[3].is_error = false;
    history[3].content.push('!');
    assert_eq!(view.view(&history), history);
    for marker in [
        "[truncated at 1000 bytes]",
        "[truncated; use start_line/end_line]",
        "[Preview. File has 10 lines, 40000 bytes. Continue ...]",
        "[... pruned ...]",
    ] {
        let history = rereads(&format!("{text}\n{marker}"));
        assert_eq!(view.view(&history), history);
    }
    let mut other = pair.to_vec();
    other[0].tool_calls[0].name = "grep".into();
    assert_eq!(view.view(&other), other);
    let mut ambiguous = pair.to_vec();
    ambiguous[2].tool_calls[0].call_id = "0".into();
    ambiguous[3].tool_call_id = Some("0".into());
    assert_eq!(view.view(&ambiguous), ambiguous);
    let mut duplicate_result = pair.to_vec();
    duplicate_result.insert(2, pair[1].clone());
    assert_eq!(view.view(&duplicate_result), duplicate_result);
    let tiny = rereads("short");
    assert_eq!(view.view(&tiny), tiny);
}

#[test]
fn nothing_changes_below_the_point_and_the_light_stage_frees_enough_to_last() {
    // About 2 000 tokens a round: the twelfth passes the point.
    let mut projection = ContextProjection::default();
    let mut sent: Vec<ConversationMessage> = Vec::new();
    let mut shortened = 0;
    for rounds in 1..=17 {
        let history = work(rounds, 8_000);
        match plan(&projection, &history, Need::Pressure) {
            Plan::Fits => {}
            Plan::Shorten(next) => {
                shortened += 1;
                projection = next;
                sent.clear();
            }
            Plan::Summarize { .. } => panic!("round {rounds} needs no model"),
        }
        let wire = projection.view(&history);
        assert!(projection.tokens(&wire, &LIMITS) <= LIMITS.point);
        // What the provider cached stays byte for byte the same, except in the one round that shortened it.
        assert_eq!(wire[..sent.len()], sent[..], "round {rounds}");
        assert!(tool_results_adjacent(&wire));
        assert_eq!(wire.last(), history.last());
        sent = wire;
    }
    assert_eq!(shortened, 1);
    let old = &sent[2].content;
    assert!(old.starts_with("HEAD0") && old.ends_with("TAIL0") && old.len() <= EDGES);
}

#[test]
fn shortening_keeps_utf8_edges_and_errors_and_cuts_what_a_call_wrote() {
    let mut history = [
        ConversationMessage::user("go"),
        call(
            0,
            "write_file",
            json!({"path":"a.rs","content":"한".repeat(4_000)}),
        ),
        ConversationMessage::tool_result("0", "write_file", "한".repeat(6_000), false),
        call(1, "run_command", json!({"command":"cargo test"})),
        ConversationMessage::tool_result("1", "run_command", "failure".repeat(400), true),
    ];
    let error = history[4].clone();
    history.iter_mut().for_each(shorten);
    let arguments = &history[1].tool_calls[0].arguments;
    assert_eq!(arguments["path"], "a.rs");
    assert!(arguments["content"].as_str().unwrap().len() <= EDGES);
    assert!(history[2].content.len() <= EDGES && history[2].content.contains("[... pruned ...]"));
    assert_eq!(history[4], error);
}

#[test]
fn a_long_conversation_is_cut_between_groups_and_keeps_its_recent_tail() {
    let mut history = work(60, 1_900);
    history.push(ConversationMessage::user("and now the tests"));
    let Plan::Summarize { cut, next } =
        plan(&ContextProjection::default(), &history, Need::Pressure)
    else {
        panic!("tool output under the edges cannot be shortened");
    };
    assert_ne!(history[cut].role, ConversationRole::Tool);
    let mut next = next;
    next.fold(&history, cut, Some("## Goal\nBuild"), LIMITS.point);
    let wire = next.view(&history);
    assert!(tool_results_adjacent(&wire));
    assert_eq!(wire[1..], history[cut..]);
    assert!(next.tokens(&wire, &LIMITS) < LIMITS.point / 2);
    assert!(matches!(plan(&next, &history, Need::Pressure), Plan::Fits));
    // The latest message is still in the conversation itself, so the summary leaves the request to it.
    assert!(wire[0].content.contains("fix the build"));
    assert!(!wire[0].content.contains("still being worked on"));

    let restored = ContextProjection::restore(&next.cursor(), &history);
    assert_eq!(restored.view(&history), wire);
    // A cursor that points past a shorter conversation, or into a group, is not used.
    assert_eq!(restored.end, cut);
    assert_eq!(
        ContextProjection::restore(&next.cursor(), &history[..3]),
        ContextProjection::default()
    );
}

#[test]
fn a_request_in_progress_and_the_changed_files_survive_any_summary() {
    let mut photo = pictures();
    photo.truncate(1);
    let mut history = vec![ConversationMessage::user_with_attachments(
        "match this picture",
        photo.clone(),
    )];
    history.push(call(900, "edit_file", json!({"path":"src/view.rs"})));
    history.push(ConversationMessage::tool_result(
        "900",
        "edit_file",
        "ok",
        false,
    ));
    // One that failed, one the person refused and one that never came to an end changed nothing.
    for (id, path) in [(901, "src/failed.rs"), (902, "src/refused.rs")] {
        history.push(call(id, "write_file", json!({ "path": path })));
        history.push(ConversationMessage::tool_result(
            id.to_string(),
            "write_file",
            "Error: denied",
            true,
        ));
    }
    history.push(call(903, "apply_patch", json!({"path":"src/lost.rs"})));
    history.extend(work(60, 1_900).drain(1..));
    let Plan::Summarize { cut, mut next } =
        plan(&ContextProjection::default(), &history, Need::Pressure)
    else {
        panic!("over the point");
    };
    next.fold(&history, cut, None, LIMITS.point);
    let head = &next.view(&history)[0];
    assert!(head.content.contains("match this picture"));
    assert!(head.content.contains("still being worked on"));
    assert!(
        head.content
            .contains("Files changed so far:\n- src/view.rs\n\n")
    );
    assert_eq!(head.attachments, photo);
    // Also when the provider refused twice, wherever the message in progress ends up.
    let strict = Need::Refused { strict: true };
    let Plan::Summarize { cut, mut next } = plan(&next, &history, strict) else {
        panic!("a shorter tail is left to try");
    };
    next.fold(&history, cut, None, LIMITS.point);
    assert_eq!(next.view(&history)[0].attachments, photo);
}

#[test]
fn a_cursor_an_older_momo_wrote_still_shortens() {
    let history = work(10, 4_000);
    let restored = ContextProjection::restore("[9,11]", &history);
    let wire = restored.view(&history);
    assert!(wire[0].content.starts_with(SUMMARY_HEAD) && wire[0].content.contains("fix the build"));
    assert_eq!(wire.len(), history.len() - 9 + 1);
    assert!(wire[2].content.len() <= EDGES && wire[4].content.len() > EDGES);
    assert_eq!(
        ContextProjection::restore("[10,11]", &history).end,
        0,
        "a result cannot begin the rest"
    );
    assert_eq!(
        ContextProjection::restore("nonsense", &history),
        ContextProjection::default()
    );
}

#[test]
fn fallback_skips_only_user_text_already_carried_beside_the_digest() {
    let goal = format!("    {}", "Keep the original constraint. ".repeat(24));
    let history = [
        ConversationMessage::user(&goal),
        ConversationMessage::assistant("Noted."),
        ConversationMessage::user("next"),
    ];
    let restored = ContextProjection::restore("[2,2]", &history);
    let (messages, _) = said(&history[..2], MAX_MESSAGES, false, false);
    let old_digest = digest(&history[..2], 12_000, &BTreeSet::new());
    let before = format!(
        "{SUMMARY_HEAD}\n{}\n\nThe person's messages in it, oldest first:\n{messages}",
        old_digest.trim()
    );
    eprintln!(
        "fallback summary bytes: {} -> {}",
        before.len(),
        restored.summary.len()
    );
    assert_eq!(before.matches(goal.trim()).count(), 2);
    assert_eq!(restored.summary.matches(goal.trim()).count(), 1);
    assert!(restored.summary.contains(&goal));
    assert!(restored.summary.contains("Noted."));
    assert!(restored.summary.len() < before.len());

    // A small budget keeps only the last message in the dedicated section. The digest is the only copy of the first.
    let mut next = ContextProjection::default();
    let history = [
        ConversationMessage::user("older requirement"),
        ConversationMessage::user_with_attachments("work in progress", pictures()),
    ];
    next.fold(&history, history.len(), None, 1_000);
    assert!(next.summary.contains("older requirement"));
    assert!(next.summary.contains("Attachment: "));
    assert_eq!(next.summary.matches("work in progress").count(), 1);
    assert!(next.summary.contains("still being worked on"));

    let pad = " ".repeat(4_096);
    let padded = [
        ConversationMessage::user("keep the earlier instruction"),
        ConversationMessage::user(format!("{pad}do not publish{pad}")),
    ];
    next.fold(&padded, padded.len(), None, 2_000);
    assert!(
        next.summary
            .contains("<message>\nkeep the earlier instruction\n</message>")
    );
    assert!(
        next.summary
            .contains("<message>\ndo not publish\n</message>")
    );

    // A narrow dedicated excerpt must not hide bytes that the digest alone still has room to carry.
    let long = ConversationMessage::user(format!(
        "{}only in digest{}",
        "x".repeat(220),
        "x".repeat(420)
    ));
    next.fold(&[long], 1, None, 1_000);
    assert_eq!(next.summary.matches("only in digest").count(), 1);
}

#[test]
fn a_message_sent_during_a_round_is_never_on_the_other_side_of_a_cut_after_a_restart() {
    let steer = ConversationMessage::user("also fix the docs");
    let rounds = work(2, 10);
    // The journal keeps the steer where it arrived, a request puts it after the round it could not see.
    let journal = [&rounds[..1], std::slice::from_ref(&steer), &rounds[1..]].concat();
    let wire = [&rounds[..3], std::slice::from_ref(&steer), &rounds[3..]].concat();
    assert_eq!(cuts(&wire, &journal), [0, 1, 4]);
    assert_eq!(cuts(&journal, &journal), [0, 1, 2, 4]);
}

#[test]
fn a_conversation_that_cannot_get_under_the_point_is_not_compacted_again_for_every_message() {
    let history = work(12, 8_000);
    let mut stuck = ContextProjection::default();
    stuck.settle(23_000);
    assert!(matches!(plan(&stuck, &history, Need::Pressure), Plan::Fits));
    stuck.settle(10_000);
    assert!(!matches!(
        plan(&stuck, &history, Need::Pressure),
        Plan::Fits
    ));
}

#[test]
fn the_providers_count_corrects_the_estimate_and_its_refusal_the_window() {
    let mut projection = ContextProjection::default();
    projection.measured(30_000, 20_000);
    assert_eq!(projection.scaled(10_000), 15_000);
    // A gateway that reports only what it did not cache, and a request too small to say anything.
    projection.measured(2_500, 20_000);
    assert_eq!(projection.scaled(10_000), 7_500);
    projection.measured(10, 20_000);
    assert_eq!(projection.scaled(10_000), 7_500);
    assert_eq!(projection.window("m", 1_000_000), 1_000_000);
    projection.refused("m", Some(200_000), 0, 1_000_000);
    assert_eq!(projection.window("m", 1_000_000), 200_000);
    assert_eq!(projection.window("other", 1_000_000), 1_000_000);
    projection.refused("m", None, 160_000, 1_000_000);
    assert_eq!(projection.window("m", 1_000_000), 120_000);
    // A reopened conversation knows it too, and an answer to more than that takes it back.
    let mut restored = ContextProjection::restore(&projection.cursor(), &[]);
    assert_eq!(restored.window("m", 1_000_000), 120_000);
    assert_eq!(restored.stated_window("m", None), Some(120_000));
    assert_eq!(restored.stated_window("other", None), None);
    assert!(!restored.measured(110_000, 110_000));
    assert!(restored.measured(130_000, 130_000));
    assert_eq!(restored.window("m", 1_000_000), 1_000_000);
}

#[test]
fn a_request_asks_for_no_more_output_than_the_point_left_room_for() {
    for (window, asked) in [
        (8_192, 6_000),
        (16_384, 32_000),
        (200_000, 64_000),
        (200_000, 4_096),
        (1_000, 4_096),
    ] {
        let limits = Limits::new(window, Some(asked), 0);
        let output = limits.output_beside(limits.point).unwrap();
        assert!(limits.point + output <= window, "{window} {asked}");
        assert!(
            output <= asked && output >= asked.min(window / 2),
            "{window} {asked}"
        );
        // Past the point there is less, but never an answer too short to be one because an estimate was wrong.
        assert!(limits.output_beside(window).unwrap() >= LEAST_OUTPUT.min(window / 2));
    }
    assert_eq!(Limits::new(8_192, None, 0).output_beside(0), None);
}

#[test]
fn an_images_base64_is_not_charged_as_text() {
    let mut photos = pictures();
    photos[0].data_base64 = Some("AAAA".repeat(100_000));
    let history = [
        ConversationMessage::user_with_attachments("compare these", photos),
        ConversationMessage::assistant("ok"),
        ConversationMessage::user("what changed?"),
    ];
    let projection = ContextProjection::default();
    assert!(matches!(
        plan(&projection, &history, Need::Pressure),
        Plan::Fits
    ));
    assert_eq!(projection.view(&history), history);
}

type Answer = Result<String, AgentError>;

/// A provider that answers, or refuses, in the order given and keeps what it was asked.
struct Provider {
    answers: Mutex<VecDeque<Answer>>,
    asked: Mutex<Vec<Value>>,
}

impl Provider {
    fn new(answers: Vec<Answer>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into()),
            asked: Mutex::default(),
        })
    }

    fn asked(&self) -> Vec<Value> {
        self.asked.lock().unwrap().clone()
    }

    /// The messages of each request, as text.
    fn messages(&self) -> Vec<String> {
        let text = |body: &Value| body["messages"].to_string();
        self.asked().iter().map(text).collect()
    }
}

impl SseTransport for Provider {
    fn stream_round<'a>(
        &'a self,
        provider: DirectApiProvider,
        request: &'a DirectApiHttpRequest,
        round: u32,
        tx: &'a mpsc::Sender<AgentEvent>,
    ) -> BoxFuture<'a, Result<RoundOutcome, AgentError>> {
        self.asked.lock().unwrap().push(request.body.clone());
        let answer = self.answers.lock().unwrap().pop_front();
        Box::pin(async move {
            match answer {
                Some(Ok(body)) => {
                    let mut parser = DirectSseParser::new(provider);
                    drive_sse_round([body.into_bytes()], &mut parser, round, tx).await
                }
                Some(Err(error)) => Err(error),
                None => std::future::pending().await,
            }
        })
    }
}

/// An answer long enough that a summary is shorter.
fn long(text: &str) -> Answer {
    says(&format!("{text} {}", "with every detail ".repeat(200)))
}

fn says(text: &str) -> Answer {
    Ok(scripted_round(&[]).replace("Done.", text))
}

fn too_long() -> Answer {
    let refusal = "prompt is too long: 215000 tokens > 200000 maximum";
    Err(provider_http_error(400, refusal, None))
}

fn spec(root: &std::path::Path) -> SessionSpec {
    let mut spec = SessionSpec::new("compact", root);
    spec.api_config = Some(DirectApiConfig {
        provider: DirectApiProvider::Anthropic,
        base_url: None,
        api_key_env: None,
        max_output_tokens: None,
        max_tool_rounds: None,
    });
    spec
}

fn adapter(root: &std::path::Path, provider: &Arc<Provider>) -> DirectApiAdapter {
    DirectApiAdapter::new(
        DirectApiProvider::Anthropic,
        Arc::new(LocalToolExecutor::with_root(root)),
    )
    .with_api_key("test")
    .with_transport(provider.clone())
    .with_journal_dir(root.join("journals"))
}

fn ask_to_compact(focus: &str) -> TurnInput {
    let mut input = TurnInput::text("");
    input.compact = Some(focus.into());
    input
}

/// The compaction states and errors a turn reported, in order.
fn reported(events: &[AgentEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::SessionStateChanged { detail, .. } => detail.as_deref(),
            AgentEvent::Error { code, .. } => Some(code),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn rereads_execute_under_current_permissions_and_only_shrink_on_the_wire() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let file = dir.path().join("note.txt");
    let text = "한글\r\n".repeat(1_024);
    let changed = "다름\r\n".repeat(1_024);
    let args = json!({"path":file}).to_string();
    let read = |id| Ok(scripted_round(&[(id, "read_file", &args)]));
    let provider = Provider::new(vec![
        Ok(scripted_round(&[
            ("r1", "read_file", &args),
            ("r2", "read_file", &args),
        ])),
        says("done"),
        read("r3"),
        says("changed"),
        read("denied"),
        says("denied"),
    ]);
    let adapter = adapter(&workspace, &provider);
    let mut spec = spec(&workspace);
    spec.approval_mode = ApprovalMode::FullAccess;
    let mut session = adapter.start(spec).await.unwrap();
    std::fs::write(&file, &text).unwrap();
    send_text(&adapter, &session, "read it twice").await;
    let events = finished_turn(session.events_mut().unwrap()).await;
    for id in ["r1", "r2"] {
        assert!(events.iter().any(|event| matches!(event,
            AgentEvent::ToolCallFinished { call_id, output: Some(out), is_error: false, .. }
                if call_id == id && out == &text
        )));
    }
    let asked = provider.asked();
    let results = &asked[1]["messages"][2]["content"];
    assert_eq!(results[0]["content"], text);
    assert_eq!(results[1]["tool_use_id"], "r2");
    assert_eq!(
        results[1]["content"],
        r#"[Same read_file result as call "r1"]"#
    );
    let mut before = results.clone();
    before[1]["content"] = results[0]["content"].clone();
    eprintln!(
        "two serialized read_file results, bytes: {} -> {}",
        before.to_string().len(),
        results.to_string().len()
    );
    assert!(before.to_string().len() > results.to_string().len());

    std::fs::write(&file, &changed).unwrap();
    send_text(&adapter, &session, "check again").await;
    finished_turn(session.events_mut().unwrap()).await;
    let mut upkeep = TurnInput::text("restricted read");
    upkeep.permission_scope = Some(crate::agent::types::TurnPermissionScope::MemoryUpkeep);
    adapter.send_turn(&session, upkeep).await.unwrap();
    finished_turn(session.events_mut().unwrap()).await;
    let asked = provider.asked();
    let last = asked[5]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["content"][0]["is_error"], true);
    assert!(last.to_string().contains("escapes workspace root"));
    let changed_result = asked[3]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(changed_result["content"][0]["content"], changed);

    let id = session.resume_handle().unwrap().native_id.clone();
    let journal = adapter.journal_store().unwrap().load(&id).unwrap();
    let saved: Vec<_> = journal
        .messages
        .iter()
        .filter_map(|message| Some((message.tool_call_id.as_deref()?, message.content.as_str())))
        .collect();
    assert_eq!(
        &saved[..3],
        &[
            ("r1", text.as_str()),
            ("r2", text.as_str()),
            ("r3", changed.as_str())
        ]
    );
    assert_eq!(saved[3].0, "denied");
    assert!(saved[3].1.contains("escapes workspace root"));
}

#[tokio::test]
async fn a_compaction_the_person_asks_for_is_written_by_the_model_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Provider::new(vec![
        long("first answer"),
        says("second answer"),
        says("## Goal\\nShip it"),
        says("third answer"),
    ]);
    let first = adapter(dir.path(), &provider);
    let mut session = first.start(spec(dir.path())).await.unwrap();
    for text in ["the goal ".repeat(300), "next".into()] {
        send_text(&first, &session, text).await;
        finished_turn(session.events_mut().unwrap()).await;
    }
    first
        .send_turn(&session, ask_to_compact("the API"))
        .await
        .unwrap();
    let events = finished_turn(session.events_mut().unwrap()).await;
    assert_eq!(reported(&events), ["compacting", "compacted"]);
    let usage = events.iter().find_map(|event| match event {
        AgentEvent::Usage { usage } => Some(usage),
        _ => None,
    });
    // Billed, but no measure of the conversation that is left: that comes after, as an estimate.
    assert!(usage.is_some_and(|u| u.input_tokens > 0 && u.context_tokens.is_none()));
    let left = events.iter().rev().find_map(|event| match event {
        AgentEvent::Usage { usage } => usage.context_tokens.filter(|_| usage.context_estimated),
        _ => None,
    });
    assert!(left.is_some_and(|tokens| tokens > 0));
    let asked = provider.asked();
    // The summary reads what the provider has already cached: the same tools, instructions and messages.
    assert_eq!(asked[2]["tools"], asked[1]["tools"]);
    let text = |body: &Value, at: usize| body["messages"][at]["content"][0]["text"].clone();
    assert_eq!(text(&asked[2], 0), text(&asked[1], 0));
    let prompt = asked[2]["messages"].as_array().unwrap().last().unwrap();
    assert!(prompt.to_string().contains("focus on:\\nthe API"));

    let handle = first.hibernate(&mut session).await.unwrap();
    assert!(!handle.metadata.contains_key(CURSOR));
    // A reopened tab reads what the compaction left, not the call before it, until the next call measures again.
    let reading = || {
        let store = JournalStore::new(dir.path().join("journals"));
        let id = parse_direct_journal_id(&handle.native_id);
        store.load(id).unwrap().context_reading().unwrap()
    };
    assert_eq!((reading().tokens, reading().estimated), (left, true));
    let second = adapter(dir.path(), &provider);
    let mut session = second
        .resume(handle.clone(), spec(dir.path()))
        .await
        .unwrap();
    assert_eq!(second.session_messages(&session).await.len(), 4);
    send_text(&second, &session, "continue").await;
    let events = finished_turn(session.events_mut().unwrap()).await;
    let measured = events.iter().rev().find_map(|event| match event {
        AgentEvent::Usage { usage } => usage.context_tokens,
        _ => None,
    });
    assert_eq!((reading().tokens, reading().estimated), (measured, false));
    let resumed = &provider.messages()[3];
    assert!(resumed.contains("## Goal\\nShip it") && resumed.contains("continue"));
    assert!(!resumed.contains("first answer") && resumed.contains("second answer"));
}

#[tokio::test]
async fn nothing_to_compact_ends_without_a_call_or_a_claim() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Provider::new(vec![says("answer")]);
    let adapter = adapter(dir.path(), &provider);
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    send_text(&adapter, &session, "one question").await;
    finished_turn(session.events_mut().unwrap()).await;
    adapter
        .send_turn(&session, ask_to_compact(""))
        .await
        .unwrap();
    let events = finished_turn(session.events_mut().unwrap()).await;
    assert!(reported(&events).is_empty());
    assert_eq!(provider.asked().len(), 1);
}

#[tokio::test]
async fn a_summary_that_saves_nothing_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Provider::new(vec![says("hi"), says("yes"), says("Short"), says("third")]);
    let adapter = adapter(dir.path(), &provider);
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    for text in ["hello", "still there?"] {
        send_text(&adapter, &session, text).await;
        finished_turn(session.events_mut().unwrap()).await;
    }
    adapter
        .send_turn(&session, ask_to_compact(""))
        .await
        .unwrap();
    let events = finished_turn(session.events_mut().unwrap()).await;
    assert_eq!(reported(&events), ["compacting"]);
    send_text(&adapter, &session, "go on").await;
    finished_turn(session.events_mut().unwrap()).await;
    assert!(provider.messages()[3].contains("hello"));
}

#[tokio::test]
async fn a_refused_request_is_compacted_and_sent_again() {
    check_replay_after_refusal(true).await;
}

#[tokio::test]
async fn compaction_restores_an_unchanged_board_even_without_a_roster() {
    check_replay_after_refusal(false).await;
}

async fn check_replay_after_refusal(with_roster: bool) {
    let dir = tempfile::tempdir().unwrap();
    let provider = Provider::new(vec![
        long("first answer"),
        too_long(),
        says("## Goal\\nGo on"),
        says("done"),
    ]);
    let adapter = adapter(dir.path(), &provider);
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    send_text(&adapter, &session, "earlier").await;
    finished_turn(session.events_mut().unwrap()).await;
    let mut turn = TurnInput::text("latest");
    let mut delta = String::new();
    if with_roster {
        turn.prompt.push_str("\nMembers:\n- 팀");
        turn.abbreviate_roster("latest\n".len()..turn.prompt.len());
        delta = "\n\nRemoved from list: #1.".into();
    }
    turn.set_bot_work(
        turn.prompt.len(),
        delta,
        "\n\nOpen items:\n- #2 점검 [working]".into(),
    );
    adapter.send_turn(&session, turn).await.unwrap();
    let events = finished_turn(session.events_mut().unwrap()).await;
    assert_eq!(reported(&events), ["compacting", "compacted"]);
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnFinishReason::Completed,
            ..
        })
    ));
    let sent = provider.messages();
    assert_eq!(sent.len(), 4);
    assert!(!sent[1].contains("팀"));
    assert_eq!(sent[1].contains("Removed from list: #1."), with_roster);
    assert!(!sent[1].contains("점검"));
    assert_eq!(sent[3].matches("팀").count(), usize::from(with_roster));
    assert_eq!(sent[3].matches("점검").count(), 1);
    assert!(!sent[3].contains("Removed from list: #1."));
    assert!(sent[3].contains("Go on") && sent[3].contains("latest"));
    assert!(!sent[3].contains("first answer"));
}

#[tokio::test(start_paused = true)]
async fn a_catalog_change_during_a_summary_reaches_its_retry_and_the_working_request() {
    struct Catalog(Arc<Provider>);
    impl ToolExecutor for Catalog {
        fn list_tools(&self) -> Vec<ToolSchema> {
            let mut tools = LocalToolExecutor::new().list_tools();
            if self.0.asked.lock().unwrap().len() >= 3 {
                tools.retain(|tool| tool.name == "read_file");
            }
            tools
        }

        fn execute(
            &self,
            _: ToolInvocation,
        ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
            unreachable!()
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let provider = Provider::new(vec![
        long("first answer"),
        too_long(),
        Err(provider_http_error(429, "", Some(50))),
        says("summary"),
        says("done"),
    ]);
    let adapter = DirectApiAdapter::new(
        DirectApiProvider::Anthropic,
        Arc::new(Catalog(provider.clone())),
    )
    .with_api_key("test")
    .with_transport(provider.clone());
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    for prompt in ["earlier", "latest"] {
        send_text(&adapter, &session, prompt).await;
        finished_turn(session.events_mut().unwrap()).await;
    }
    let asked = provider.asked();
    assert_eq!(asked.len(), 5);
    assert!(asked[2]["tools"].to_string().contains("write_file"));
    assert!(asked[3].get("tools").is_none());
    assert_eq!(asked[4]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(asked[4]["tools"][0]["name"], "read_file");
    assert!(asked[4]["messages"].to_string().contains("summary"));
}

#[tokio::test]
async fn a_provider_that_keeps_refusing_ends_the_turn_with_its_own_words() {
    let dir = tempfile::tempdir().unwrap();
    // The request, its two shortened forms and the summary's two tries. Never a sixth.
    let answers = std::iter::once(long("first answer")).chain((0..9).map(|_| too_long()));
    let provider = Provider::new(answers.collect());
    let adapter = adapter(dir.path(), &provider);
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    send_text(&adapter, &session, "earlier").await;
    finished_turn(session.events_mut().unwrap()).await;
    send_text(&adapter, &session, "latest").await;
    let events = finished_turn(session.events_mut().unwrap()).await;
    let error = events.iter().find_map(|event| match event {
        AgentEvent::Error { message, .. } => Some(message.as_str()),
        _ => None,
    });
    assert!(error.is_some_and(|text| text.contains("prompt is too long")));
    assert!(provider.asked().len() <= 6, "{}", provider.asked().len());
}

#[tokio::test]
async fn the_pictures_of_the_message_being_answered_survive_every_recovery() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "line\n".repeat(2_000)).unwrap();
    let read = scripted_round(&[("r1", "read_file", r#"{"path":"note.txt"}"#)]);
    let provider = Provider::new(vec![
        long("first answer"),
        Ok(read),
        too_long(),
        says("## Goal\\nGo on"),
        too_long(),
        says("done"),
    ]);
    let adapter = adapter(dir.path(), &provider);
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    let mut input = TurnInput::text("an earlier picture");
    input.attachments = pictures();
    adapter.send_turn(&session, input).await.unwrap();
    finished_turn(session.events_mut().unwrap()).await;
    let mut input = TurnInput::text("match this picture");
    input.attachments = pictures();
    let shown = input.attachments.len();
    adapter.send_turn(&session, input).await.unwrap();
    let events = finished_turn(session.events_mut().unwrap()).await;
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnFinishReason::Completed,
            ..
        })
    ));
    // Refused, summarized, refused again, and sent with the tool output cut too.
    let asked = provider.asked();
    assert_eq!(asked.len(), 6);
    assert!(asked[5].to_string().contains("[... pruned ...]"));
    let last = asked[5]["messages"].as_array().unwrap();
    let latest = last
        .iter()
        .find(|message| message.to_string().contains("match this picture"))
        .unwrap();
    let images = |message: &Value| {
        let content = message["content"].as_array().into_iter().flatten();
        content.filter(|part| part["type"] == "image").count()
    };
    assert_eq!(images(latest), shown);
    assert_eq!(last.iter().map(images).sum::<usize>(), shown);
}

/// The summary carries the picture of the message it was written during. A provider that takes one picture then refuses
/// the next message's until that older one is gone, however the refusal is worded.
#[tokio::test]
async fn an_older_picture_a_summary_carries_makes_room_for_the_new_one() {
    for refusal in [
        "too many images: 2 images > 1 maximum",
        "image_limit_exceeded",
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.txt"), "line\n".repeat(2_000)).unwrap();
        let read = scripted_round(&[("r1", "read_file", r#"{"path":"note.txt"}"#)]);
        // More than a summary leaves as it is, so the summary goes past the message being answered.
        let why = "to compare it ".repeat(8_000);
        let input = json!({"path": "note.txt", "why": why}).to_string();
        let more = scripted_round(&[("r2", "read_file", &input)]);
        let provider = Provider::new(vec![
            long("first answer"),
            Ok(read),
            Ok(more),
            too_long(),
            says("## Goal\\nGo on"),
            says("a red one"),
            Err(provider_http_error(400, refusal, None)),
            says("a blue one"),
        ]);
        let adapter = adapter(dir.path(), &provider);
        let mut session = adapter.start(spec(dir.path())).await.unwrap();
        send_text(&adapter, &session, "hello").await;
        finished_turn(session.events_mut().unwrap()).await;
        let mut events = Vec::new();
        for (text, picture) in ["what is this", "and this"].into_iter().zip(pictures()) {
            let mut input = TurnInput::text(text);
            input.attachments = vec![picture];
            adapter.send_turn(&session, input).await.unwrap();
            events = finished_turn(session.events_mut().unwrap()).await;
        }
        assert!(
            matches!(
                events.last(),
                Some(AgentEvent::TurnFinished {
                    reason: TurnFinishReason::Completed,
                    ..
                })
            ),
            "{refusal}: {:?}",
            reported(&events)
        );
        let asked = provider.asked();
        assert_eq!(asked.len(), 8, "{refusal}");
        // The summary itself carries the older one: its message is not among the rest any more.
        let head = asked[6]["messages"][0].to_string();
        assert!(head.contains(SUMMARY_HEAD) && head.contains("AQ=="));
        assert!(asked[6].to_string().contains("Ag=="));
        let resent = asked[7].to_string();
        assert!(resent.contains(SUMMARY_HEAD) && resent.contains("Ag=="));
        assert!(!resent.contains("AQ=="));
    }
}

#[tokio::test]
async fn a_message_too_large_by_itself_ends_with_what_to_do_about_it() {
    let dir = tempfile::tempdir().unwrap();
    let answers = std::iter::once(long("first answer")).chain((0..9).map(|_| too_long()));
    let provider = Provider::new(answers.collect());
    let adapter = adapter(dir.path(), &provider);
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    send_text(&adapter, &session, "earlier").await;
    finished_turn(session.events_mut().unwrap()).await;
    let mut input = TurnInput::text("look");
    input.attachments = pictures();
    let shown = input.attachments.len();
    adapter.send_turn(&session, input).await.unwrap();
    let events = finished_turn(session.events_mut().unwrap()).await;
    let errors: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Error {
                code,
                message,
                retryable,
            } => Some((code.as_str(), message.as_str(), *retryable)),
            _ => None,
        })
        .collect();
    let [("input_too_large", message, false)] = errors[..] else {
        panic!("{errors:?}");
    };
    assert!(message.contains("Shorten the message, attach less"));
    assert!(message.contains("prompt is too long: 215000"));
    let last = provider.messages().pop().unwrap();
    assert_eq!(last.matches("\"type\":\"image\"").count(), shown);
}

#[tokio::test]
async fn a_single_message_that_does_not_fit_is_refused_once() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Provider::new((0..9).map(|_| too_long()).collect());
    let adapter = adapter(dir.path(), &provider);
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    send_text(&adapter, &session, "too much").await;
    let events = finished_turn(session.events_mut().unwrap()).await;
    assert_eq!(reported(&events).len(), 1);
    assert_eq!(provider.asked().len(), 1);
}

#[tokio::test]
async fn a_picture_the_provider_refuses_does_not_stop_every_later_turn() {
    let dir = tempfile::tempdir().unwrap();
    let refusal = "messages.0.content.1.image.source.base64: image exceeds 5 MB maximum";
    let refuse = || Err(provider_http_error(400, refusal, None));
    let provider = Provider::new(vec![refuse(), refuse(), says("fine")]);
    let adapter = adapter(dir.path(), &provider);
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    let mut input = TurnInput::text("look");
    input.attachments = pictures();
    adapter.send_turn(&session, input).await.unwrap();
    // The person sent this picture now, so they are told.
    let events = finished_turn(session.events_mut().unwrap()).await;
    assert_eq!(reported(&events).len(), 1);
    send_text(&adapter, &session, "go on without it").await;
    let events = finished_turn(session.events_mut().unwrap()).await;
    assert!(reported(&events).is_empty());
    let sent = provider.messages();
    assert_eq!(sent.len(), 3);
    assert!(sent[1].contains("base64") && !sent[2].contains("base64"));
    assert!(sent[2].contains("[image left out: image.png]"));
}

#[tokio::test]
async fn a_summary_the_model_does_not_write_falls_back_to_the_conversations_own_words() {
    for failure in [
        says(""),
        Err(provider_http_error(401, "invalid x-api-key", None)),
        // Longer than what it replaces.
        says(&"padding ".repeat(4_000)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let provider = Provider::new(vec![long("first answer"), says("second answer"), failure]);
        let adapter = adapter(dir.path(), &provider);
        let mut session = adapter.start(spec(dir.path())).await.unwrap();
        for text in ["keep this goal ".repeat(60), "next".into()] {
            send_text(&adapter, &session, text).await;
            finished_turn(session.events_mut().unwrap()).await;
        }
        adapter
            .send_turn(&session, ask_to_compact(""))
            .await
            .unwrap();
        let events = finished_turn(session.events_mut().unwrap()).await;
        assert_eq!(reported(&events), ["compacting", "compacted"]);
        provider.answers.lock().unwrap().push_back(says("third"));
        send_text(&adapter, &session, "continue").await;
        finished_turn(session.events_mut().unwrap()).await;
        let sent = provider.messages().pop().unwrap();
        assert_eq!(sent.matches("keep this goal").count(), 60);
        assert!(!sent.contains("padding"));
    }
}

#[tokio::test]
async fn an_answer_that_did_not_end_as_a_summary_is_billed_and_never_used() {
    let whole = says("## Goal\\nHalf of it").unwrap();
    let ended = |reason: &str| whole.replace("end_turn", reason);
    let cut = whole.split("event: message_delta").next().unwrap();
    let unended = whole.split("event: message_stop").next().unwrap();
    let call = scripted_round(&[("c1", "read_file", r#"{"path":"a"}"#)]);
    for (case, answer) in [
        ("cut off at the output limit", ended("max_tokens")),
        ("refused", ended("refusal")),
        ("paused", ended("pause_turn")),
        ("lost before its count", cut.to_owned()),
        ("lost before its end", unended.to_owned()),
        (
            "a call beside the words",
            call.replace("tool_use\"}", "end_turn\"}"),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let provider = Provider::new(vec![long("first answer"), says("second"), Ok(answer)]);
        let adapter = adapter(dir.path(), &provider);
        let mut session = adapter.start(spec(dir.path())).await.unwrap();
        for text in ["keep this goal ".repeat(60), "next".into()] {
            send_text(&adapter, &session, text).await;
            finished_turn(session.events_mut().unwrap()).await;
        }
        adapter
            .send_turn(&session, ask_to_compact(""))
            .await
            .unwrap();
        let events = finished_turn(session.events_mut().unwrap()).await;
        assert_eq!(reported(&events), ["compacting", "compacted"], "{case}");
        let billed = events.iter().any(|event| {
            matches!(event, AgentEvent::Usage { usage } if usage.input_tokens == 10 && usage.context_tokens.is_none())
        });
        assert!(billed, "{case}: {events:?}");
        let id = session.resume_handle().unwrap().native_id.clone();
        let journal = adapter.journal_store().unwrap().load(&id).unwrap();
        assert_eq!(journal.total_usage.input_tokens, 30, "{case}");
        provider.answers.lock().unwrap().push_back(says("third"));
        send_text(&adapter, &session, "continue").await;
        finished_turn(session.events_mut().unwrap()).await;
        let sent = provider.messages().pop().unwrap();
        assert!(
            sent.contains("keep this goal") && !sent.contains("Half of it"),
            "{case}"
        );
    }
}

#[tokio::test]
async fn a_stop_while_the_journal_is_slow_never_leaves_half_a_compaction() {
    for fails in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let provider = Provider::new(vec![
            long("first answer"),
            says("second answer"),
            says("## Goal\\nShip it"),
        ]);
        let adapter = adapter(dir.path(), &provider);
        let mut session = adapter.start(spec(dir.path())).await.unwrap();
        for text in ["one", "two"] {
            send_text(&adapter, &session, text).await;
            finished_turn(session.events_mut().unwrap()).await;
        }
        let runtime = lookup_session(&adapter.sessions, &session).unwrap();
        let id = session.resume_handle().unwrap().native_id.clone();
        let path = adapter.journal_store().unwrap().path_for(&id).unwrap();
        let before = runtime.projection.relock().clone();

        // The write waits for this thread, as it would for a slow disk.
        let (blocked, held) = std::sync::mpsc::channel::<()>();
        let (holding, begun) = oneshot::channel();
        let slow = std::thread::spawn({
            let runtime = Arc::clone(&runtime);
            move || {
                let _writer = runtime.writer.relock();
                holding.send(()).unwrap();
                let _ = held.recv();
            }
        });
        begun.await.unwrap();
        adapter
            .send_turn(&session, ask_to_compact(""))
            .await
            .unwrap();
        // The bill is reported right before the write begins.
        let events = session.events_mut().unwrap();
        while !matches!(events.recv().await.unwrap(), AgentEvent::Usage { .. }) {}
        assert_eq!(*runtime.projection.relock(), before);
        if fails {
            std::fs::rename(&path, path.with_extension("backup")).unwrap();
            std::fs::create_dir(&path).unwrap();
        }
        assert!(runtime.cancel_active_turn().await);
        drop(blocked);
        slow.join().unwrap();
        let seen = finished_turn(session.events_mut().unwrap()).await;
        let left = seen.iter().find_map(|event| match event {
            AgentEvent::Usage { usage } => usage.context_tokens,
            _ => None,
        });
        if fails {
            std::fs::remove_dir(&path).unwrap();
            std::fs::rename(path.with_extension("backup"), &path).unwrap();
            assert!(!reported(&seen).contains(&"compacted") && left.is_none());
            assert_eq!(*runtime.projection.relock(), before);
        } else {
            assert_eq!(reported(&seen), ["compacted"]);
            assert_ne!(*runtime.projection.relock(), before);
        }
        // What the next request sends, what the journal keeps and what was reported are one story, also after more.
        provider.answers.lock().unwrap().push_back(says("third"));
        send_text(&adapter, &session, "three").await;
        finished_turn(session.events_mut().unwrap()).await;
        let sent = provider.messages().pop().unwrap();
        assert_eq!(sent.contains("Ship it"), !fails);
        assert_eq!(sent.contains("first answer"), fails);
        let kept = adapter.journal_store().unwrap().load(&id).unwrap();
        assert_eq!(kept.metadata.contains_key(CURSOR), !fails);
        // The summary was billed either way.
        assert_eq!(kept.total_usage.input_tokens, 40);
        let compacted = kept.context_reading().unwrap().compacted_at_ms;
        assert_eq!(compacted.is_some(), !fails);
    }
}

#[tokio::test]
async fn a_reopened_conversation_reads_the_point_and_the_window_the_live_one_did() {
    let dir = tempfile::tempdir().unwrap();
    let refusal = "prompt is too long: 65000 tokens > 60000 maximum";
    let provider = Provider::new(vec![
        long("first answer"),
        Err(provider_http_error(400, refusal, None)),
        says("## Goal\\nGo on"),
        says("done"),
    ]);
    let first = adapter(dir.path(), &provider);
    let mut session = first.start(spec(dir.path())).await.unwrap();
    let live = |events: &[AgentEvent]| {
        events.iter().rev().find_map(|event| match event {
            AgentEvent::Usage { usage } => Some((usage.compact_at, usage.context_window)),
            _ => None,
        })
    };
    let kept = |id: &str| {
        let store = JournalStore::new(dir.path().join("journals"));
        store.load(id).unwrap()
    };
    send_text(&first, &session, "earlier").await;
    // Before any compaction, the catalog's window.
    let told = live(&finished_turn(session.events_mut().unwrap()).await).unwrap();
    let id = session.resume_handle().unwrap().native_id.clone();
    let reading = kept(&id).context_reading().unwrap();
    assert!(told.0.is_some());
    assert_eq!((reading.compact_at, reading.window), told);
    assert_eq!(reading.compacted_at_ms, None);

    send_text(&first, &session, "latest").await;
    let told = live(&finished_turn(session.events_mut().unwrap()).await).unwrap();
    let point = compaction_point(60_000, 4_096);
    assert_eq!(told, (Some(point), Some(60_000)));
    let journal = kept(&id);
    let reading = journal.context_reading().unwrap();
    assert_eq!((reading.compact_at, reading.window), told);
    let record = journal.usage_records.last().unwrap();
    assert_eq!((record.compact_at, record.context_window), told);

    let handle = first.hibernate(&mut session).await.unwrap();
    let second = adapter(dir.path(), &provider);
    let session = second.resume(handle, spec(dir.path())).await.unwrap();
    let runtime = lookup_session(&second.sessions, &session).unwrap();
    let projection = runtime.projection.relock();
    let model = default_model(DirectApiProvider::Anthropic).unwrap_or_default();
    assert_eq!(projection.window(model, 1_000_000), 60_000);
}

#[tokio::test]
async fn a_window_the_provider_took_back_stays_forgotten_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let refusal = "prompt is too long: 65000 tokens > 60000 maximum";
    let larger = says("done").map(|body| {
        let counted = body.replace(r#""input_tokens":"#, r#""input_tokens":7000"#);
        assert_ne!(counted, body);
        counted
    });
    let provider = Provider::new(vec![
        long("first answer"),
        Err(provider_http_error(400, refusal, None)),
        says("## Goal\\nGo on"),
        larger,
    ]);
    let first = adapter(dir.path(), &provider);
    let mut session = first.start(spec(dir.path())).await.unwrap();
    for text in ["earlier", "latest"] {
        send_text(&first, &session, text).await;
        finished_turn(session.events_mut().unwrap()).await;
    }
    let handle = first.hibernate(&mut session).await.unwrap();
    let second = adapter(dir.path(), &provider);
    let session = second.resume(handle, spec(dir.path())).await.unwrap();
    let runtime = lookup_session(&second.sessions, &session).unwrap();
    let projection = runtime.projection.relock();
    let model = default_model(DirectApiProvider::Anthropic).unwrap_or_default();
    assert_eq!(projection.window(model, 1_000_000), 1_000_000);
    // What the compaction itself did holds.
    assert!(!projection.summary.is_empty());
}

#[tokio::test]
async fn the_output_a_request_names_is_the_one_its_window_has_room_for() {
    let dir = tempfile::tempdir().unwrap();
    let refusal = "prompt is too long: 9000 tokens > 8192 maximum";
    let provider = Provider::new(vec![
        long("first answer"),
        Err(provider_http_error(400, refusal, None)),
        says("## Goal\\nGo on"),
        says("done"),
    ]);
    let adapter = adapter(dir.path(), &provider);
    let mut small = spec(dir.path());
    small.api_config.as_mut().unwrap().max_output_tokens = Some(6_000);
    let mut session = adapter.start(small).await.unwrap();
    for text in ["earlier", "latest"] {
        send_text(&adapter, &session, text).await;
        finished_turn(session.events_mut().unwrap()).await;
    }
    let asked = provider.asked();
    assert_eq!(asked[0]["max_tokens"], 6_000);
    for body in &asked[2..] {
        let output = body["max_tokens"].as_u64().unwrap();
        assert!((1_024..=4_096).contains(&output), "{output}");
    }
}

#[tokio::test]
async fn stop_ends_a_compaction_and_leaves_the_conversation_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    // The summary never comes.
    let provider = Provider::new(vec![long("first answer"), says("second answer")]);
    let adapter = adapter(dir.path(), &provider);
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    for text in ["one", "two"] {
        send_text(&adapter, &session, text).await;
        finished_turn(session.events_mut().unwrap()).await;
    }
    adapter
        .send_turn(&session, ask_to_compact(""))
        .await
        .unwrap();
    let events = session.events_mut().unwrap();
    while let Some(event) = events.recv().await {
        if reported(std::slice::from_ref(&event)) == ["compacting"] {
            break;
        }
    }
    adapter.interrupt(&session).await.unwrap();
    let events = finished_turn(session.events_mut().unwrap()).await;
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnFinishReason::Interrupted,
            ..
        })
    ));
    provider.answers.lock().unwrap().push_back(says("third"));
    send_text(&adapter, &session, "three").await;
    finished_turn(session.events_mut().unwrap()).await;
    let sent = provider.messages().pop().unwrap();
    assert!(sent.contains("first answer") && !sent.contains(SUMMARY_HEAD));
}

/// Answers as `Provider` does, then once more with the prompt's count and nothing after it.
struct CutShort {
    provider: Arc<Provider>,
    counted: tokio::sync::Notify,
}

impl SseTransport for CutShort {
    fn stream_round<'a>(
        &'a self,
        provider: DirectApiProvider,
        request: &'a DirectApiHttpRequest,
        round: u32,
        tx: &'a mpsc::Sender<AgentEvent>,
    ) -> BoxFuture<'a, Result<RoundOutcome, AgentError>> {
        if !self.provider.answers.lock().unwrap().is_empty() {
            return self.provider.stream_round(provider, request, round, tx);
        }
        Box::pin(async move {
            let mut parser = DirectSseParser::new(provider);
            let stream = MeteredStream::new(&mut parser, tx).await;
            stream
                .parser
                .feed_str(test_support::COUNTED_PROMPT)
                .unwrap();
            self.counted.notify_one();
            std::future::pending().await
        })
    }
}

#[tokio::test]
async fn a_summary_stopped_after_its_prompt_was_counted_is_still_billed() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Provider::new(vec![long("first answer"), says("second answer")]);
    let transport = Arc::new(CutShort {
        provider: provider.clone(),
        counted: tokio::sync::Notify::new(),
    });
    let adapter = adapter(dir.path(), &provider).with_transport(transport.clone());
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    for text in ["one", "two"] {
        send_text(&adapter, &session, text).await;
        finished_turn(session.events_mut().unwrap()).await;
    }
    adapter
        .send_turn(&session, ask_to_compact(""))
        .await
        .unwrap();
    transport.counted.notified().await;
    adapter.interrupt(&session).await.unwrap();
    let events = finished_turn(session.events_mut().unwrap()).await;
    let billed = events.iter().filter_map(|event| match event {
        AgentEvent::Usage { usage } => Some((usage.input_tokens, usage.cache_read_tokens)),
        _ => None,
    });
    assert_eq!(billed.collect::<Vec<_>>(), [(20, 900)]);
    let id = session.resume_handle().unwrap().native_id.clone();
    let journal = JournalStore::new(dir.path().join("journals"))
        .load(&id)
        .unwrap();
    let last = journal.usage_records.last().unwrap();
    assert_eq!((last.input_tokens, last.cache_read_tokens), (20, 900));
}

#[tokio::test]
async fn every_round_marks_the_messages_the_next_one_sends_again() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "hello").unwrap();
    let read = scripted_round(&[("r1", "read_file", r#"{"path":"note.txt"}"#)]);
    let provider = Provider::new(vec![Ok(read), says("done"), says("title")]);
    let adapter = adapter(dir.path(), &provider);
    let mut session = adapter.start(spec(dir.path())).await.unwrap();
    send_text(&adapter, &session, "read it").await;
    finished_turn(session.events_mut().unwrap()).await;
    let marks = |body: &Value| body.to_string().matches("cache_control").count();
    let asked = provider.asked();
    let marked = |body: &Value, at: usize| {
        let content = body["messages"][at]["content"].as_array().unwrap();
        content.last().unwrap()["cache_control"]["type"] == "ephemeral"
    };
    assert!(marked(&asked[0], 0) && marked(&asked[1], 0) && marked(&asked[1], 2));
    assert!(asked.iter().all(|body| marks(body) <= 4));

    let mut once = spec(dir.path());
    once.ephemeral = true;
    let mut session = adapter.start(once).await.unwrap();
    send_text(&adapter, &session, "name this").await;
    finished_turn(session.events_mut().unwrap()).await;
    // Nothing sends a one-shot's message again, and a cache write costs more than a plain read.
    assert!(
        !provider.asked()[2]["messages"]
            .to_string()
            .contains("cache_control")
    );
}

#[test]
fn dcp_reuses_only_matching_complete_lookups() {
    for name in ["grep", "glob", "list_dir"] {
        let mut history = Vec::new();
        for id in 0..6 {
            history.push(call(id, name, json!({"pattern":"fix","path":"src"})));
            history.push(ConversationMessage::tool_result(
                id.to_string(),
                name,
                "x".repeat(20480),
                false,
            ));
        }
        let view = ContextProjection::default();
        let wire = view.view(&history);
        let before = estimate(&history, &LIMITS);
        let after = estimate(&wire, &LIMITS);
        eprintln!("{name} {before} -> {after} estimated tokens");
        assert!(before - after > 25000);
        assert_eq!(wire[1], history[1]);
        assert_eq!(history[3].content.len(), 20480);
        assert!(wire[3].content.contains(name));
        assert!(tool_results_adjacent(&wire));
        for marker in ["[Preview. Collected 20 matches]", "[truncated]"] {
            let mut pair = history[..4].to_vec();
            for at in [1, 3] {
                pair[at].content.push_str(marker);
            }
            assert_eq!(view.view(&pair), pair);
        }
    }
}

#[test]
fn dcp_holds_off_another_attempt_after_resume() {
    let history = work(12, 8000);
    let mut projection = ContextProjection::default();
    projection.settle(23000);
    let restored = ContextProjection::restore(&projection.cursor(), &history);
    assert!(matches!(
        plan(&restored, &history, Need::Pressure),
        Plan::Fits
    ));
    assert!(!matches!(
        plan(&restored, &history, Need::Asked),
        Plan::Fits
    ));
}

#[test]
fn dcp_shortens_only_old_resolved_errors() {
    let mut history = vec![ConversationMessage::user("look")];
    for (id, name, error) in [
        (0, "grep", true),
        (1, "grep", false),
        (2, "write_file", true),
        (3, "grep", true),
    ] {
        history.push(call(id, name, json!({"pattern":"fix"})));
        history.push(ConversationMessage::tool_result(
            id.to_string(),
            name,
            if error {
                format!("failed {}END", "한".repeat(2000))
            } else {
                "found".into()
            },
            error,
        ));
    }
    let view = ContextProjection {
        pruned: 6,
        ..Default::default()
    };
    let wire = view.view(&history);
    assert!(wire[2].content.contains(PRUNED));
    assert!(wire[2].is_error && wire[2].content.ends_with("END"));
    assert_eq!(wire[6], history[6]);
    assert_eq!(wire[8], history[8]);
    assert_eq!(view.view(&history[..3]), history[..3]);
}

#[tokio::test]
async fn dcp_optional_summary_model_leaves_the_working_model_alone() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Provider::new(vec![
        long("first"),
        says("second"),
        says("## Goal\\nShip"),
        says("done"),
    ]);
    let adapter = adapter(dir.path(), &provider);
    let mut setup = spec(dir.path());
    setup.model = Some("main-model".into());
    setup
        .env
        .insert("MOMO_DIRECT_SUMMARY_MODEL".into(), "small-model".into());
    let mut session = adapter.start(setup).await.unwrap();
    for text in ["the goal ".repeat(300), "next".into()] {
        send_text(&adapter, &session, text).await;
        finished_turn(session.events_mut().unwrap()).await;
    }
    adapter
        .send_turn(&session, ask_to_compact(""))
        .await
        .unwrap();
    let events = finished_turn(session.events_mut().unwrap()).await;
    send_text(&adapter, &session, "continue").await;
    finished_turn(session.events_mut().unwrap()).await;
    let asked = provider.asked();
    assert_eq!(
        asked
            .iter()
            .map(|body| body["model"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["main-model", "main-model", "small-model", "main-model"]
    );
    assert!(events.iter().any(|event| matches!(event,AgentEvent::Usage{usage} if usage.model.as_deref()==Some("small-model"))));
}

#[test]
fn dcp_stable_cache_key_ignores_a_turns_private_tail() {
    let prefix = "standing instructions and skills ".repeat(200);
    let request = |tail: &str, session: &str| {
        let mut spec = SessionSpec::new(session, ".");
        spec.system_prompt = Some(format!("{prefix}\n\n{tail}"));
        build_request(
            DirectApiProvider::OpenAi,
            &spec,
            &[ConversationMessage::user("go")],
            PromptPrefix {
                tools: &[],
                stable_tools: 0,
                system_bytes: prefix.len(),
                conversation: true,
            },
            Some("test"),
            None,
            None,
        )
        .unwrap()
        .body
    };
    let first = request("memory A", "one");
    let next = request("memory B and schedule", "one");
    let key = &first["prompt_cache_key"];
    assert!(key.is_string());
    assert_eq!(key, &next["prompt_cache_key"]);
    assert_ne!(key, &request("memory A", "two")["prompt_cache_key"]);
    assert!(
        next["instructions"]
            .as_str()
            .unwrap()
            .ends_with("memory B and schedule")
    );
}

#[test]
fn dcp_tries_light_pruning_before_an_overflow_summary() {
    let history = work(12, 8_000);
    let Plan::Shorten(next) = plan(
        &ContextProjection::default(),
        &history,
        Need::Refused { strict: false },
    ) else {
        panic!("the old results alone free enough room");
    };
    let wire = next.view(&history);
    assert_eq!(wire.last(), history.last());
    assert!(estimate(&wire, &LIMITS) < LIMITS.point * 4 / 5);
}

#[test]
fn dcp_standalone_tool_order_preserves_the_cache_prefix() {
    let spec = SessionSpec::new("worker", ".");
    let mut tools = LocalToolExecutor::new().list_tools();
    let build = |tools: &[ToolSchema]| {
        build_http_request(
            DirectApiProvider::Anthropic,
            &spec,
            &[],
            tools,
            Some("test"),
            None,
        )
        .unwrap()
        .body["tools"]
            .to_string()
    };
    let first = build(&tools);
    tools.reverse();
    let second = build(&tools);
    let shared = first
        .bytes()
        .zip(second.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    eprintln!("shared tools prefix {shared} of {} bytes", first.len());
    assert_eq!(shared, first.len());
}

#[tokio::test]
async fn dcp_reports_the_same_prompt_weights_live_and_after_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Provider::new(vec![says("answer")]);
    let adapter = adapter(dir.path(), &provider);
    let mut setup = spec(dir.path());
    setup.system_prompt = Some("12345678".into());
    let mut session = adapter.start(setup.clone()).await.unwrap();
    send_text(&adapter, &session, "1234").await;
    let events = finished_turn(session.events_mut().unwrap()).await;
    let live = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::Usage { usage } => crate::agent::message_usage::message_usage_json(
                BackendId::DirectApi(DirectApiProvider::Anthropic),
                usage,
            ),
            _ => None,
        })
        .unwrap();
    let handle = adapter.hibernate(&mut session).await.unwrap();
    let session = adapter.resume(handle, setup).await.unwrap();
    let transcript = adapter.session_messages(&session).await;
    let parts = &transcript.last().unwrap()["usage"]["inputBreakdown"];
    assert_eq!(parts["system"], 2);
    assert!(parts["tools"].as_u64().unwrap() > 0);
    assert_eq!(parts["conversation"], 13);
    assert_eq!(parts, &live["inputBreakdown"]);
}

#[tokio::test(start_paused = true)]
async fn dcp_expired_receipts_restore_original_command_output() {
    let archive = crate::agent::tool_output::Archive::default();
    let raw = format!("exit_code: 0\nstdout:\n{}", "line\n".repeat(1200));
    let mut result = ConversationMessage::tool_result("0", "run_command", &raw, false);
    result.preview = archive.preview("cargo test", &raw).await;
    let history = [
        call(0, "run_command", json!({"command":"cargo test"})),
        result,
    ];
    let view = ContextProjection::default();
    assert!(view.view(&history)[1].content.contains("momo-output://"));
    let saved = serde_json::to_string(&history).unwrap();
    assert!(!saved.contains("momo-output://"));
    let reopened: Vec<ConversationMessage> = serde_json::from_str(&saved).unwrap();
    assert_eq!(view.view(&reopened)[1].content, raw);
    tokio::time::advance(std::time::Duration::from_secs(3601)).await;
    assert_eq!(view.view(&history)[1].content, raw);
}

#[test]
fn summary_config_is_scoped_to_the_named_provider() {
    let value = "openrouter:vendor/model";
    assert_eq!(
        summary_model_for(DirectApiProvider::OpenRouter, value),
        Some("vendor/model")
    );
    assert_eq!(summary_model_for(DirectApiProvider::OpenAi, value), None);
    assert_eq!(
        summary_model_for(DirectApiProvider::Anthropic, "bare"),
        None
    );
}

#[tokio::test]
async fn dcp_protects_the_sent_tail_even_when_the_original_log_is_large() {
    let archive = crate::agent::tool_output::Archive::default();
    let raw = format!("exit_code: 0\nstdout:\n{}", "line\n".repeat(20000));
    let mut history = work(12, 8000);
    let mut result = ConversationMessage::tool_result("99", "run_command", &raw, false);
    result.preview = archive.preview("cargo test", &raw).await;
    history.push(call(99, "run_command", json!({"command":"cargo test"})));
    history.push(result);
    let Plan::Shorten(next) = plan(&ContextProjection::default(), &history, Need::Pressure) else {
        panic!("old results suffice");
    };
    let wire = next.view(&history);
    assert_eq!(wire[24], history[24]);
    assert!(wire[26].content.contains("momo-output://"));
}
