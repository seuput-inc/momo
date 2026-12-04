//! The live work card of a Provider CLI or direct API tab (the owner's report, 4 Dec 2026: "채팅에 작업중일때 뭘 하는지
//!보여주는 작업박스가 없어짐"). The renderer builds the running turn's card from ended assistant steps and their
//! calls, as stock omp sends them: one assistant message per model step, ended before its calls run, then each call's
//! start, output, end and result message. A bridge that kept one assistant message open for the whole turn showed
//! a call only while it ran, and the card went away between calls until the turn ended.
//!
//! Each case feeds a backend's own wire lines through its parser and the transcript bridge. The Claude case's
//! frames are `agent-live-work.json`, which the renderer's `ChatStream.live-work.test.tsx` replays.

use serde_json::{Value, json};

use crate::agent::backends::AntigravityStreamParser;
use crate::agent::parsers::claude_stream::ClaudeStreamParser;
use crate::agent::parsers::codex_stream::CodexStreamParser;
use crate::agent::{AgentEvent, BackendId, ProviderCliKind, TurnFinishReason};
use crate::sidecar::agent_lane::AgentTranscriptBridge;

const FIXTURE: &str = include_str!("agent-live-work.json");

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
    let frames = Value::Array(claude_frames());
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    if fixture != frames {
        if std::env::var_os("MOMO_WRITE_LIVE_WORK_FIXTURE").is_some() {
            let path = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/sidecar/tests/agent-live-work.json"
            );
            std::fs::write(path, serde_json::to_string_pretty(&frames).unwrap() + "\n").unwrap();
        }
        panic!(
            "agent-live-work.json is stale (MOMO_WRITE_LIVE_WORK_FIXTURE=1 rewrites it):\n{}",
            serde_json::to_string_pretty(&frames).unwrap()
        );
    }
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
