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
    next.fold(&history, cut, "## Goal\nBuild", MAX_MESSAGES);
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
    history.extend(work(60, 1_900).drain(1..));
    let Plan::Summarize { cut, mut next } =
        plan(&ContextProjection::default(), &history, Need::Pressure)
    else {
        panic!("over the point");
    };
    next.fold(&history, cut, "", MAX_MESSAGES);
    let head = &next.view(&history)[0];
    assert!(head.content.contains("match this picture"));
    assert!(head.content.contains("still being worked on"));
    assert!(head.content.contains("- src/view.rs"));
    assert_eq!(head.attachments, photo);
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
    send_text(&adapter, &session, "latest").await;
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
    assert!(sent[3].contains("Go on") && sent[3].contains("latest"));
    assert!(!sent[3].contains("first answer"));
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
        assert!(sent.contains("keep this goal") && !sent.contains("padding"));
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
