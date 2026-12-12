//! The live work card of a Provider CLI or direct API tab (the owner's report, 4 Dec 2026: "채팅에 작업중일때 뭘 하는지
//!보여주는 작업박스가 없어짐"). The renderer builds the running turn's card from ended assistant steps and their
//! calls, as stock omp sends them: one assistant message per model step, ended before its calls run, then each call's
//! start, output, end and result message. A bridge that kept one assistant message open for the whole turn showed
//! a call only while it ran, and the card went away between calls until the turn ended.
//!
//! Each case feeds a backend's own wire lines through its parser and the transcript bridge. The frames of the Claude
//! turn, of a direct API step with two calls, and of turns stopped or failed after a call are the `agent-live-work*.json`
//! fixtures the renderer's `ChatStream.live-work.test.tsx` replays.

use serde_json::{Value, json};

use crate::agent::backends::AntigravityStreamParser;
use crate::agent::parsers::claude_stream::ClaudeStreamParser;
use crate::agent::parsers::codex_stream::CodexStreamParser;
use crate::agent::parsers::direct_sse::DirectSseParser;
use crate::agent::{AgentEvent, BackendId, ProviderCliKind, TurnFinishReason};
use crate::sidecar::agent_lane::AgentTranscriptBridge;

/// `frames` are what the fixture `name` holds; `MOMO_WRITE_LIVE_WORK_FIXTURE=1` rewrites a stale one.
fn assert_fixture(name: &str, frames: Vec<Value>) {
    let path = format!("{}/src/sidecar/tests/{name}", env!("CARGO_MANIFEST_DIR"));
    let frames = Value::Array(frames);
    let fixture: Option<Value> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    if fixture.as_ref() != Some(&frames) {
        if std::env::var_os("MOMO_WRITE_LIVE_WORK_FIXTURE").is_some() {
            std::fs::write(&path, serde_json::to_string_pretty(&frames).unwrap() + "\n").unwrap();
        }
        panic!(
            "{name} is stale (MOMO_WRITE_LIVE_WORK_FIXTURE=1 rewrites it):\n{}",
            serde_json::to_string_pretty(&frames).unwrap()
        );
    }
}

/// Every frame the bridge sends for `events`, the prompt recorded first; each event one millisecond after the last,
/// from `start` (steps still get timestamps of their own when events share a millisecond).
fn frames_of(
    backend: BackendId,
    scope: &str,
    prompt: &str,
    events: &[AgentEvent],
    start: u64,
) -> Vec<Value> {
    let mut bridge = AgentTranscriptBridge::default();
    bridge.record_user_message(scope, prompt, &[], Some(1), start);
    let mut frames = Vec::new();
    for (offset, event) in events.iter().enumerate() {
        frames.extend(bridge.translate(backend, event, 1, scope, start + offset as u64 + 1));
    }
    frames
}

fn parse_all(lines: &[&str], mut parse: impl FnMut(&str) -> Vec<AgentEvent>) -> Vec<AgentEvent> {
    lines.iter().flat_map(|line| parse(line)).collect()
}

#[test]
fn codex_and_claude_echo_a2ui_input_in_the_live_assistant_step() {
    let args = json!({"messages":[{"version":"1.0","createSurface":{
        "surfaceId":"board","components":[{"id":"root","component":"Text","text":"green"}]
    }}]});
    let codex = json!({"jsonrpc":"2.0","method":"item/started","params":{"item":{
        "id":"view","type":"mcpToolCall","server":"momo","tool":"momo_a2ui","arguments":args
    }}});
    let claude = json!({"type":"assistant","message":{"id":"msg_1","content":[{
        "id":"view","type":"tool_use","name":"mcp__momo__momo_a2ui","input":args
    }]}});
    for (kind, events) in [
        (
            ProviderCliKind::Codex,
            CodexStreamParser::new()
                .parse_line(&codex.to_string())
                .unwrap(),
        ),
        (
            ProviderCliKind::ClaudeCode,
            ClaudeStreamParser::new()
                .parse_line(&claude.to_string())
                .unwrap(),
        ),
    ] {
        let frames = frames_of(
            BackendId::ProviderCli(kind),
            "chat",
            "Status?",
            &events,
            100,
        );
        let calls: Vec<_> = frames
            .iter()
            .filter(|frame| {
                frame["type"] == "message_end" && frame["message"]["role"] == "assistant"
            })
            .map(|frame| &frame["message"]["content"][0])
            .collect();
        assert_eq!(calls.len(), 1, "{kind:?}: {frames:?}");
        let call = calls[0];
        assert_eq!(call["id"], "view");
        assert_eq!(
            crate::agentctl::service::a2ui::a2ui_tool_args(
                call["name"].as_str().unwrap(),
                call.get("arguments")
            )
            .as_ref(),
            Some(&args)
        );
    }
}

/// `type` of each frame, with the role of a message frame and the call of a tool frame.
fn shape(frames: &[Value]) -> Vec<String> {
    frames
        .iter()
        .map(|frame| {
            let ty = frame["type"].as_str().unwrap_or_default();
            match ty {
                "message_start" | "message_end" => {
                    format!(
                        "{ty}:{}",
                        frame["message"]["role"].as_str().unwrap_or_default()
                    )
                }
                "message_update" => format!(
                    "{ty}:{}",
                    frame["assistantMessageEvent"]["type"]
                        .as_str()
                        .unwrap_or_default()
                ),
                "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => {
                    format!("{ty}:{}", frame["toolCallId"].as_str().unwrap_or_default())
                }
                _ => ty.to_owned(),
            }
        })
        .collect()
}

const CLAUDE_TURN: &[&str] = &[
    r#"{"type":"system","subtype":"init","session_id":"cl-1","model":"claude-opus-5-5"}"#,
    r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_1","model":"claude-opus-5-5"}}}"#,
    r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}}"#,
    r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"설정 파일부터 읽어 보자."}}}"#,
    r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
    r#"{"type":"assistant","message":{"id":"msg_1","model":"claude-opus-5-5","content":[{"type":"thinking","thinking":"설정 파일부터 읽어 보자."}]}}"#,
    r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_read","name":"Read","input":{}}}}"#,
    r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"file_path\":"}}}"#,
    r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"src/config.ts\"}"}}}"#,
    r#"{"type":"stream_event","event":{"type":"content_block_stop","index":1}}"#,
    r#"{"type":"assistant","message":{"id":"msg_1","model":"claude-opus-5-5","content":[{"type":"tool_use","id":"toolu_read","name":"Read","input":{"file_path":"src/config.ts"}}]}}"#,
    r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_read","content":"export const port = 5199;"}]}}"#,
    r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_2","model":"claude-opus-5-5"}}}"#,
    r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_bash","name":"Bash","input":{}}}}"#,
    r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"command\":\"bun test\"}"}}}"#,
    r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
    r#"{"type":"assistant","message":{"id":"msg_2","model":"claude-opus-5-5","content":[{"type":"tool_use","id":"toolu_bash","name":"Bash","input":{"command":"bun test"}}]}}"#,
    r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_bash","content":"3 pass"}]}}"#,
    r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_3","model":"claude-opus-5-5"}}}"#,
    r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"포트는 5199이고 테스트 3개가 통과합니다."}}}"#,
    r#"{"type":"result","subtype":"success","is_error":false,"session_id":"cl-1"}"#,
];

fn claude_frames() -> Vec<Value> {
    let mut parser = ClaudeStreamParser::new();
    let events = parse_all(CLAUDE_TURN, |line| parser.parse_line(line).unwrap());
    frames_of(
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        "claude:cl-1",
        "설정 포트를 확인하고 테스트를 돌려줘",
        &events,
        1_800_000_000_000,
    )
}

#[test]
fn claude_turn_streams_each_step_before_its_calls_run() {
    let frames = claude_frames();
    assert_eq!(
        shape(&frames),
        [
            "agent_start",
            "turn_start",
            "message_start:user",
            "message_end:user",
            // Step 1: thinking, then the Read call while its arguments stream.
            "message_start:assistant",
            "message_update:thinking_delta",
            "message_update:toolcall_delta",
            "message_update:toolcall_delta",
            "message_update:toolcall_delta",
            // The whole call arrived: the step ends and the call runs.
            "message_end:assistant",
            "tool_execution_start:toolu_read",
            "tool_execution_end:toolu_read",
            "message_start:toolResult",
            "message_end:toolResult",
            // Step 2: the Bash call.
            "message_start:assistant",
            "message_update:toolcall_delta",
            "message_update:toolcall_delta",
            "message_end:assistant",
            "tool_execution_start:toolu_bash",
            "tool_execution_end:toolu_bash",
            "message_start:toolResult",
            "message_end:toolResult",
            // Step 3: the reply.
            "message_start:assistant",
            "message_update:text_delta",
            "message_end:assistant",
            "turn_end",
            "agent_end",
        ]
    );
    // The call streams under its own index of the step, with its id and name from the first delta.
    let first = frames
        .iter()
        .find(|frame| frame["assistantMessageEvent"]["type"] == "toolcall_delta")
        .unwrap();
    let event = &first["assistantMessageEvent"];
    assert_eq!(event["contentIndex"], 1);
    assert_eq!(event["partial"]["content"][1]["id"], "toolu_read");
    assert_eq!(event["partial"]["content"][1]["name"], "Read");
    // It runs with its whole arguments.
    let start = frames
        .iter()
        .find(|frame| frame["type"] == "tool_execution_start")
        .unwrap();
    assert_eq!(start["args"], json!({ "file_path": "src/config.ts" }));
    // Each step is a message of its own: later timestamps, own entries.
    let steps: Vec<&Value> = frames
        .iter()
        .filter(|frame| frame["type"] == "message_end" && frame["message"]["role"] == "assistant")
        .map(|frame| &frame["message"])
        .collect();
    let stamps: Vec<u64> = steps
        .iter()
        .map(|step| step["timestamp"].as_u64().unwrap())
        .collect();
    assert!(
        stamps.windows(2).all(|pair| pair[0] < pair[1]),
        "{stamps:?}"
    );
    assert_eq!(
        steps[0]["content"][1]["arguments"],
        json!({ "file_path": "src/config.ts" })
    );
    assert_eq!(steps[0]["stopReason"], "toolUse");
    assert_eq!(steps[2]["stopReason"], "stop");
    // The run commits its prompt, steps and results in the order they happened.
    let end = frames.last().unwrap();
    let roles: Vec<&str> = end["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        [
            "user",
            "assistant",
            "toolResult",
            "assistant",
            "toolResult",
            "assistant"
        ]
    );
}

/// The frames the renderer test replays are these frames.
#[test]
fn claude_turn_frames_are_the_renderer_fixture() {
    assert_fixture("agent-live-work.json", claude_frames());
}

#[test]
fn antigravity_acp_calls_run_as_they_start_and_thoughts_open_the_next_step() {
    let lines = [
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-1","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Checking the manifest."}}}}"#,
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-1","update":{"sessionUpdate":"tool_call","toolCallId":"tc-1","title":"Read Cargo.toml","kind":"read","status":"pending","rawInput":{"Path":"Cargo.toml"}}}}"#,
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-1","update":{"sessionUpdate":"tool_call_update","toolCallId":"tc-1","status":"in_progress","content":[{"type":"content","content":{"type":"text","text":"[package]"}}]}}}"#,
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-1","update":{"sessionUpdate":"tool_call_update","toolCallId":"tc-1","status":"completed","rawOutput":"[package]\nname = \"momo\""}}}"#,
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-1","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Now the lockfile."}}}}"#,
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-1","update":{"sessionUpdate":"tool_call","toolCallId":"tc-2","title":"Read Cargo.lock","kind":"read","status":"in_progress"}}}"#,
    ];
    let mut parser = AntigravityStreamParser::new();
    let events = parse_all(&lines, |line| parser.parse_line(line).unwrap());
    let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    let frames = frames_of(backend, "agy:agy-1", "매니페스트 확인", &events, 2_000);
    assert_eq!(
        shape(&frames),
        [
            "agent_start",
            "turn_start",
            "message_start:user",
            "message_end:user",
            "message_start:assistant",
            "message_update:thinking_delta",
            // The thought's step takes the call, which already runs: the step ends at once.
            "message_end:assistant",
            "tool_execution_start:tc-1",
            "tool_execution_update:tc-1",
            "tool_execution_end:tc-1",
            "message_start:toolResult",
            "message_end:toolResult",
            "message_start:assistant",
            "message_update:thinking_delta",
            // A call without its input yet runs too: agy reports a call as it starts.
            "message_end:assistant",
            "tool_execution_start:tc-2",
        ]
    );
    let first = frames
        .iter()
        .find(|frame| frame["type"] == "message_end" && frame["message"]["role"] == "assistant")
        .unwrap();
    assert_eq!(
        first["message"]["content"],
        json!([
            { "type": "thinking", "thinking": "Checking the manifest." },
            { "type": "toolCall", "id": "tc-1", "name": "Read Cargo.toml", "arguments": { "Path": "Cargo.toml" } },
        ])
    );
    let update = frames
        .iter()
        .find(|frame| frame["type"] == "tool_execution_update")
        .unwrap();
    assert_eq!(update["args"], json!({ "Path": "Cargo.toml" }));
    assert_eq!(update["partialResult"]["content"][0]["text"], "[package]");
}

#[test]
fn codex_command_runs_as_it_starts_and_streams_its_output() {
    let lines = [
        r#"{"jsonrpc":"2.0","method":"item/started","params":{"item":{"id":"cmd-1","type":"commandExecution","command":"cargo test","status":"inProgress"}}}"#,
        r#"{"jsonrpc":"2.0","method":"item/commandExecution/outputDelta","params":{"itemId":"cmd-1","delta":"running 4 tests\n"}}"#,
        r#"{"jsonrpc":"2.0","method":"item/completed","params":{"item":{"id":"cmd-1","type":"commandExecution","command":"cargo test","status":"completed","exitCode":0,"aggregatedOutput":"running 4 tests\nok"}}}"#,
        r#"{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"itemId":"msg-1","delta":"All 4 pass."}}"#,
    ];
    let mut parser = CodexStreamParser::new();
    let events = parse_all(&lines, |line| parser.parse_line(line).unwrap());
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let frames = frames_of(backend, "codex:th-1", "테스트 돌려줘", &events, 3_000);
    let shapes = shape(&frames);
    let at = |name: &str| shapes.iter().position(|shape| shape == name).unwrap();
    // The command's step ends before it runs, it streams its output while running, and the reply is a later step.
    assert!(at("message_end:assistant") < at("tool_execution_start:cmd-1"));
    assert!(at("tool_execution_start:cmd-1") < at("tool_execution_update:cmd-1"));
    assert!(at("tool_execution_update:cmd-1") < at("tool_execution_end:cmd-1"));
    assert!(at("tool_execution_end:cmd-1") < at("message_end:toolResult"));
    assert_eq!(
        shapes.last().map(String::as_str),
        Some("message_update:text_delta")
    );
    let starts = shapes
        .iter()
        .filter(|shape| *shape == "message_start:assistant")
        .count();
    assert_eq!(starts, 2, "{shapes:?}");
}

#[test]
fn direct_api_call_streams_its_arguments_then_runs_when_reported_whole() {
    let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
    let events = [
        AgentEvent::TextDelta {
            text: "Reading it.".into(),
            block_index: Some(0),
        },
        AgentEvent::ToolCallStarted {
            call_id: "call_1".into(),
            name: "read_file".into(),
            arguments: None,
        },
        AgentEvent::ToolCallDelta {
            call_id: "call_1".into(),
            arguments_delta: Some(r#"{"path":"src/lib.rs"}"#.into()),
            output_delta: None,
        },
        // The adapter reports the call whole as it runs it (direct_api.rs).
        AgentEvent::ToolCallStarted {
            call_id: "call_1".into(),
            name: "read_file".into(),
            arguments: Some(Box::new(json!({ "path": "src/lib.rs" }))),
        },
        AgentEvent::ToolCallFinished {
            call_id: "call_1".into(),
            name: Some("read_file".into()),
            output: Some("pub mod x;".into()),
            is_error: false,
        },
        AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        },
    ];
    let frames = frames_of(backend, "direct:s1", "lib.rs 읽어줘", &events, 4_000);
    assert_eq!(
        shape(&frames),
        [
            "agent_start",
            "turn_start",
            "message_start:user",
            "message_end:user",
            "message_start:assistant",
            "message_update:text_delta",
            "message_update:toolcall_delta",
            "message_update:toolcall_delta",
            "message_end:assistant",
            "tool_execution_start:call_1",
            "tool_execution_end:call_1",
            "message_start:toolResult",
            "message_end:toolResult",
            "turn_end",
            "agent_end",
        ]
    );
    // The text comes before the call in the step, so the call streams at index 1.
    let delta = &frames[6]["assistantMessageEvent"];
    assert_eq!(delta["contentIndex"], 1);
    assert_eq!(delta["partial"]["content"][1]["id"], "call_1");
    // No step was open at the end: the last one says how the turn ended.
    let end = frames.last().unwrap();
    let last_step = end["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "assistant")
        .unwrap();
    assert_eq!(last_step["stopReason"], "stop");
}

#[test]
fn an_interrupted_turn_marks_its_last_step_aborted_and_leaves_unrun_calls_unrun() {
    let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
    let events = [
        AgentEvent::ToolCallStarted {
            call_id: "a".into(),
            name: "Bash".into(),
            arguments: Some(Box::new(json!({ "command": "sleep 60" }))),
        },
        AgentEvent::ToolCallStarted {
            call_id: "b".into(),
            name: "Edit".into(),
            arguments: None,
        },
        AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Interrupted,
            resume_handle: None,
        },
    ];
    let frames = frames_of(backend, "claude:s2", "멈춰", &events, 5_000);
    let shapes = shape(&frames);
    assert!(shapes.contains(&"tool_execution_start:a".to_owned()));
    assert!(!shapes.contains(&"tool_execution_start:b".to_owned()));
    let end = frames.last().unwrap();
    let steps: Vec<&Value> = end["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "assistant")
        .collect();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["stopReason"], "toolUse");
    assert_eq!(steps[1]["stopReason"], "aborted");
}

/// The Claude turn's events up to the Read call's result: the model's next step has not started.
fn claude_events_through_first_result() -> Vec<AgentEvent> {
    let mut parser = ClaudeStreamParser::new();
    let end = CLAUDE_TURN
        .iter()
        .position(|line| line.contains("tool_result"))
        .unwrap();
    parse_all(&CLAUDE_TURN[..=end], |line| {
        parser.parse_line(line).unwrap()
    })
}

/// The messages the frames ended (`message_end`), in order: what stock's session holds so far.
fn ended_messages(frames: &[Value]) -> Vec<Value> {
    frames
        .iter()
        .filter(|frame| frame["type"] == "message_end")
        .map(|frame| frame["message"].clone())
        .collect()
}

/// Review of item 176 (BLOCKER 1): a window that opens the tab while the Bash call runs silently (or one the person
/// returns to) reads the prompt, the Read step and its result, and the Bash step from `get_transcript_page`, as stock
/// serves its session mid-turn; the turn's later frames and its commit then hold each of them once.
#[test]
fn a_window_opening_mid_turn_reads_the_steps_so_far_and_the_running_call() {
    let mut parser = ClaudeStreamParser::new();
    let events = parse_all(CLAUDE_TURN, |line| parser.parse_line(line).unwrap());
    let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
    let scope = "claude:cl-1";
    let mut bridge = AgentTranscriptBridge::default();
    bridge.record_user_message(
        scope,
        "설정 포트를 확인하고 테스트를 돌려줘",
        &[],
        Some(1),
        1_000,
    );
    let mut frames = Vec::new();
    let mut events = events.iter();
    for event in events.by_ref() {
        frames.extend(bridge.translate(backend, event, 1, scope, 2_000));
        if frames.iter().any(|frame| {
            frame["type"] == "tool_execution_start" && frame["toolCallId"] == "toolu_bash"
        }) {
            break;
        }
    }
    let page = bridge.transcript_page(&json!({ "fromEnd": true })).unwrap();
    let held = page["messages"].as_array().unwrap().clone();
    assert_eq!(held, ended_messages(&frames));
    let roles: Vec<&str> = held
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["user", "assistant", "toolResult", "assistant"]);
    assert_eq!(
        held[3]["content"],
        json!([{ "type": "toolCall", "id": "toolu_bash", "name": "Bash", "arguments": { "command": "bun test" } }])
    );
    assert_eq!(held[3]["stopReason"], "toolUse");
    let mid_version = page["version"].clone();

    for event in events {
        frames.extend(bridge.translate(backend, event, 1, scope, 3_000));
    }
    let end = frames.last().unwrap();
    assert_eq!(end["type"], "agent_end");
    let committed = end["messages"].as_array().unwrap();
    let page = bridge
        .transcript_page(&json!({ "fromEnd": true, "ifVersion": mid_version }))
        .unwrap();
    assert_ne!(page["version"], mid_version);
    let held_now = page["messages"].as_array().unwrap();
    assert_eq!(held_now, committed);
    assert_eq!(&held_now[..held.len()], &held[..]);
    let mut ids: Vec<&str> = held_now
        .iter()
        .map(|message| message["entryId"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), held_now.len());
}

fn two_call_events() -> Vec<AgentEvent> {
    let announce = |id: &str, name: &str| AgentEvent::ToolCallStarted {
        call_id: id.into(),
        name: name.into(),
        arguments: None,
    };
    let args = |id: &str, raw: &str| AgentEvent::ToolCallDelta {
        call_id: id.into(),
        arguments_delta: Some(raw.into()),
        output_delta: None,
    };
    let whole = |id: &str, name: &str, value: Value| AgentEvent::ToolCallStarted {
        call_id: id.into(),
        name: name.into(),
        arguments: Some(Box::new(value)),
    };
    let finished = |id: &str, name: &str, output: &str| AgentEvent::ToolCallFinished {
        call_id: id.into(),
        name: Some(name.into()),
        output: Some(output.into()),
        is_error: false,
    };
    vec![
        announce("call_sleep", "run_command"),
        args("call_sleep", r#"{"command":"sleep 10"}"#),
        announce("call_readme", "read_file"),
        args("call_readme", r#"{"path":"README.md"}"#),
        // direct_api.rs runs a response's calls one after another, reporting each whole as it runs it.
        whole(
            "call_sleep",
            "run_command",
            json!({ "command": "sleep 10" }),
        ),
        finished("call_sleep", "run_command", ""),
        whole("call_readme", "read_file", json!({ "path": "README.md" })),
        finished("call_readme", "read_file", "# momo"),
        AgentEvent::TextDelta {
            text: "README를 읽었습니다.".into(),
            block_index: Some(0),
        },
        AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        },
    ]
}

fn two_call_frames(events: &[AgentEvent]) -> Vec<Value> {
    frames_of(
        BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic),
        "direct:s3",
        "10초 기다린 뒤 README를 읽어줘",
        events,
        1_800_000_100_000,
    )
}

/// Review of item 176 (BLOCKER 2): a direct API response with two calls ends its step once; each call starts when the
/// adapter runs it, so the second never reads as running while the first runs.
#[test]
fn a_step_with_two_calls_starts_each_call_when_it_runs() {
    let frames = two_call_frames(&two_call_events());
    assert_eq!(
        shape(&frames),
        [
            "agent_start",
            "turn_start",
            "message_start:user",
            "message_end:user",
            "message_start:assistant",
            "message_update:toolcall_delta",
            "message_update:toolcall_delta",
            "message_update:toolcall_delta",
            "message_update:toolcall_delta",
            "message_end:assistant",
            "tool_execution_start:call_sleep",
            "tool_execution_end:call_sleep",
            "message_start:toolResult",
            "message_end:toolResult",
            "tool_execution_start:call_readme",
            "tool_execution_end:call_readme",
            "message_start:toolResult",
            "message_end:toolResult",
            "message_start:assistant",
            "message_update:text_delta",
            "message_end:assistant",
            "turn_end",
            "agent_end",
        ]
    );
    let step = &frames[9]["message"];
    assert_eq!(
        step["content"],
        json!([
            { "type": "toolCall", "id": "call_sleep", "name": "run_command", "arguments": { "command": "sleep 10" } },
            { "type": "toolCall", "id": "call_readme", "name": "read_file", "arguments": { "path": "README.md" } },
        ])
    );
    let readme = frames
        .iter()
        .find(|frame| {
            frame["type"] == "tool_execution_start" && frame["toolCallId"] == "call_readme"
        })
        .unwrap();
    assert_eq!(readme["args"], json!({ "path": "README.md" }));
    assert_fixture("agent-live-work-two-calls.json", frames);
}

/// The person stops the turn while the first of the two calls runs: the second never started and never reads as run.
#[test]
fn a_step_stopped_during_its_first_call_never_starts_the_second() {
    let mut events = two_call_events();
    events.truncate(5);
    events.push(AgentEvent::TurnFinished {
        turn_id: None,
        reason: TurnFinishReason::Interrupted,
        resume_handle: None,
    });
    let frames = two_call_frames(&events);
    let shapes = shape(&frames);
    assert!(shapes.contains(&"tool_execution_start:call_sleep".to_owned()));
    assert!(!shapes.iter().any(|shape| shape.ends_with(":call_readme")));
    let end = frames.last().unwrap();
    let messages = end["messages"].as_array().unwrap();
    let roles: Vec<&str> = messages
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["user", "assistant", "assistant"]);
    assert_eq!(messages[1]["stopReason"], "toolUse");
    assert_eq!(messages[2]["stopReason"], "aborted");
    assert_eq!(messages[2]["content"], json!([]));
    assert_eq!(messages[2]["errorMessage"], "Request was aborted");
}

/// Review of item 176 (BLOCKER 3): the Read call succeeded, then the turn stopped (`aborted`) or failed (`error`)
/// before the model's next step said anything. The Read step keeps its own end and the turn ends with an empty step
/// that says how it ended (stock's "Request was aborted", or the error's message), as stock's does.
#[test]
fn a_turn_stopped_or_failed_after_a_call_ends_with_an_empty_step_of_its_own() {
    let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
    for (reason, stop, fixture) in [
        (
            TurnFinishReason::Interrupted,
            "aborted",
            "agent-live-work-stopped.json",
        ),
        (
            TurnFinishReason::Error,
            "error",
            "agent-live-work-failed.json",
        ),
    ] {
        let mut events = claude_events_through_first_result();
        if stop == "error" {
            events.push(AgentEvent::Error {
                code: "claude_api_error".into(),
                message: "Request timed out.".into(),
                retryable: false,
            });
        }
        events.push(AgentEvent::TurnFinished {
            turn_id: None,
            reason,
            resume_handle: None,
        });
        let frames = frames_of(
            backend,
            "claude:cl-1",
            "설정 포트를 확인하고 테스트를 돌려줘",
            &events,
            1_800_000_000_000,
        );
        let tail: Vec<String> = shape(&frames).into_iter().rev().take(5).collect();
        assert_eq!(
            tail,
            [
                "agent_end",
                "turn_end",
                "message_end:assistant",
                "message_start:assistant",
                if stop == "error" {
                    "notice"
                } else {
                    "message_end:toolResult"
                },
            ]
        );
        let end = frames.last().unwrap();
        let messages = end["messages"].as_array().unwrap();
        let roles: Vec<&str> = messages
            .iter()
            .map(|message| message["role"].as_str().unwrap())
            .collect();
        assert_eq!(
            roles,
            ["user", "assistant", "toolResult", "assistant"],
            "{stop}"
        );
        assert_eq!(messages[1]["stopReason"], "toolUse");
        let last = &messages[3];
        assert_eq!(last["stopReason"], stop);
        assert_eq!(last["content"], json!([]));
        assert!(last["timestamp"].as_u64() > messages[2]["timestamp"].as_u64());
        let error = if stop == "error" {
            "Request timed out."
        } else {
            "Request was aborted"
        };
        assert_eq!(last["errorMessage"], error);
        assert_fixture(fixture, frames);
    }
}

/// Review of item 176 (delta, BLOCKER 1): while the first of a step's two calls runs, the lane names it as the one
/// running (`get_state.runningToolCallIds`): a window that opens the tab then shows the second waiting, not running.
#[test]
fn the_bridge_names_the_calls_running_now() {
    let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
    let scope = "direct:s3";
    let mut bridge = AgentTranscriptBridge::default();
    bridge.record_user_message(scope, "10초 기다린 뒤 README를 읽어줘", &[], Some(1), 1_000);
    let mut running = Vec::new();
    for event in two_call_events() {
        bridge.translate(backend, &event, 1, scope, 2_000);
        running.push(bridge.running_tool_call_ids());
    }
    let none: Vec<String> = Vec::new();
    assert_eq!(
        running,
        [
            none.clone(),
            none.clone(),
            none.clone(),
            none.clone(),
            vec!["call_sleep".to_owned()],
            none.clone(),
            vec!["call_readme".to_owned()],
            none.clone(),
            none.clone(),
            none,
        ]
    );
}

/// Review of item 176 (delta, BLOCKER 3): a prompt the person sends while the turn runs (a direct API steer, taken at
/// the next round) sits after the call that ran before it, in the turn's commit as in the transcript a reload reads.
#[test]
fn a_prompt_sent_mid_turn_commits_where_a_reload_reads_it() {
    let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
    let scope = "direct:s4";
    let mut bridge = AgentTranscriptBridge::default();
    bridge.record_user_message(scope, "빌드를 돌려줘", &[], Some(1), 1_800_000_200_000);
    let mut frames = Vec::new();
    let mut at = 1_800_000_200_000;
    let mut translate =
        |bridge: &mut AgentTranscriptBridge, event: AgentEvent, frames: &mut Vec<Value>| {
            at += 1;
            frames.extend(bridge.translate(backend, &event, 1, scope, at));
        };
    for event in [
        AgentEvent::ToolCallStarted {
            call_id: "call_build".into(),
            name: "run_command".into(),
            arguments: None,
        },
        AgentEvent::ToolCallDelta {
            call_id: "call_build".into(),
            arguments_delta: Some(r#"{"command":"bun run build"}"#.into()),
            output_delta: None,
        },
        AgentEvent::ToolCallStarted {
            call_id: "call_build".into(),
            name: "run_command".into(),
            arguments: Some(Box::new(json!({ "command": "bun run build" }))),
        },
        AgentEvent::ToolCallFinished {
            call_id: "call_build".into(),
            name: Some("run_command".into()),
            output: Some("built".into()),
            is_error: false,
        },
    ] {
        translate(&mut bridge, event, &mut frames);
    }
    // The steer: recorded for the running turn, sent with the turn's next event.
    bridge.record_user_message(scope, "테스트도 돌려줘", &[], Some(1), 1_800_000_200_010);
    for event in [
        AgentEvent::TextDelta {
            text: "빌드가 끝났고 테스트는 다음에 돌리겠습니다.".into(),
            block_index: Some(0),
        },
        AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        },
    ] {
        translate(&mut bridge, event, &mut frames);
    }
    let end = frames.last().unwrap();
    assert_eq!(end["type"], "agent_end");
    let ids = |messages: &[Value]| -> Vec<String> {
        messages
            .iter()
            .map(|message| message["entryId"].as_str().unwrap().to_owned())
            .collect()
    };
    let committed = end["messages"].as_array().unwrap();
    let page = bridge.transcript_page(&json!({ "fromEnd": true })).unwrap();
    assert_eq!(ids(committed), ids(page["messages"].as_array().unwrap()));
    let roles: Vec<&str> = committed
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        ["user", "assistant", "toolResult", "user", "assistant"]
    );
    assert_fixture("agent-live-work-steer.json", frames);
}

/// The model's next request after a call ends with `finish_reason: "content_filter"` and `[DONE]`: an OpenAI-compatible
/// provider says nothing more.
const FILTERED_ROUND: &str = concat!(
    "data: {\"id\":\"chatcmpl-2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"content_filter\"}]}\n\n",
    "data: [DONE]\n\n",
);

/// Review of item 176 (delta, BLOCKER 4): the turn fails with the provider's reason, and its empty error step says why.
#[test]
fn a_reply_the_content_filter_stopped_fails_the_turn_with_a_reason() {
    let mut parser = DirectSseParser::new(crate::agent::DirectApiProvider::OpenRouter);
    let round: Vec<AgentEvent> = parser
        .feed_str(FILTERED_ROUND)
        .unwrap()
        .into_iter()
        // The adapter forwards no second round's start (direct_api.rs `RoundCollector::accept`).
        .filter(|event| !matches!(event, AgentEvent::TurnStarted { .. }))
        .collect();
    assert!(matches!(
        round.as_slice(),
        [
            AgentEvent::Error { code, .. },
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Error,
                ..
            },
        ] if code == "direct_api_content_filter"
    ));
    let mut events = two_call_events();
    events.truncate(6);
    events.extend(round);
    let frames = two_call_frames(&events);
    let end = frames.last().unwrap();
    let last = end["messages"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["stopReason"], "error");
    assert_eq!(
        last["errorMessage"],
        "The provider's content filter stopped the reply."
    );
    assert_fixture("agent-live-work-filtered.json", frames);

    // A backend that ends the turn failed without a word: the step still says it failed.
    let mut events = two_call_events();
    events.truncate(6);
    events.push(AgentEvent::TurnFinished {
        turn_id: None,
        reason: TurnFinishReason::Error,
        resume_handle: None,
    });
    let frames = two_call_frames(&events);
    let last = frames.last().unwrap()["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last["stopReason"], "error");
    assert_eq!(last["errorMessage"], "The model request failed.");
}
