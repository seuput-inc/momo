//! The lane against real processes: a stand-in omp (this test binary run again on one test that acts as omp, so the
//! same code runs on every OS) and a stand-in main that answers the lane's asks. Each test owns a tab id.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

use crate::{registry, serve};

const FAKE: &str = "MOMO_FAKE_OMP";
const LIMITS: &str = "{\"type\":\"ready\",\"supportedProtocolVersions\":[1,2],\"maxFrameBytes\":1048576,\"maxReassembledFrameBytes\":67108864}";

mod agent_live_work;
mod agent_turn_contract;
pub(crate) use agent_turn_contract::worker_meter_snapshots;
mod wsl_state;

#[test]
fn parameterless_gui_commands_keep_the_bridge_method_and_absent_params() {
    for (command, method) in [
        ("get_directories", "workspace.directories"),
        ("abort_maintenance", "composer.abort_maintenance"),
        ("get_force_tool", "composer.get_force_tool"),
        ("get_context_report", "composer.context_report"),
        ("preview_share_session", "composer.share_preview"),
        ("get_copy_targets", "composer.copy_targets"),
        ("get_last_link", "composer.last_link"),
        ("get_settings_schema", "settings_schema"),
        ("get_model_role_metadata", "model_role_metadata"),
        ("get_model_setup_facts", "model_setup_facts"),
        ("get_session_spend", "session_spend"),
        ("get_recent_models", "recent_models"),
        ("get_next_prompt", "next_prompt_state"),
        ("worktree_lifecycle_settings", "worktree_lifecycle_settings"),
    ] {
        let gui: super::GuiBridgeParams = serde_json::from_value(json!({
            "command": command, "tab": "tab", "seq": 3, "spawnId": 7
        }))
        .unwrap();
        let bridge = super::BridgeParams::from(gui);
        assert_eq!(bridge.method, method);
        assert!(bridge.params.is_none(), "{command}");
    }
}

/// The stand-in omp. Run as a test it does nothing; run with `MOMO_FAKE_OMP` set it speaks omp's side of the wire
/// until its stdin ends (exit 0), or as its mode says.
#[test]
fn fake_omp_stand_in() {
    let Ok(mode) = std::env::var(FAKE) else {
        return;
    };
    fake_omp(&mode);
}

fn note(line: &str) {
    if let Ok(path) = std::env::var("MOMO_FAKE_LOG")
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn fake_omp(mode: &str) {
    note(&format!(
        "start {}",
        std::env::args().skip(4).collect::<Vec<_>>().join(" ")
    ));
    // The harness prints its own text on this line first.
    say("");
    if mode == "item-tree" {
        note(
            if std::env::var_os(crate::control::session::ENV).is_some() {
                "leased"
            } else {
                "unleased"
            },
        );
        #[cfg(unix)]
        let mut child = std::process::Command::new("/bin/sleep");
        #[cfg(unix)]
        child.arg("30");
        #[cfg(windows)]
        let mut child = std::process::Command::new("ping");
        #[cfg(windows)]
        child.args(["-n", "30", "127.0.0.1"]);
        let child = child
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        note(&format!("child {}", child.id()));
        // The test ends this real child through the session's process group/job after its parent stops.
        std::mem::drop(child);
    }
    match mode {
        "crash" => {
            eprintln!("fatal: boom");
            std::process::exit(3);
        }
        "crash-model" => {
            eprintln!("error: saved model gone");
            std::process::exit(3);
        }
        "silent" => {}
        "refresh" => {
            say("up");
            // An omp whose exit waits on a login refresh it has to save: asked to stop (its stdin ends, as on
            // Windows), it says what stock's exit says (`postmortem.ts`), then saves and exits once the gate exists.
            for _ in std::io::stdin().lock().lines() {}
            let hold = std::env::var("FAKE_HOLD").unwrap_or_default();
            if hold != "0" {
                eprintln!("Waiting for the login refresh to finish saving (up to {hold} s)…");
            }
            let gate = PathBuf::from(std::env::var("FAKE_GATE").unwrap_or_default());
            loop {
                if gate.exists() {
                    let _ =
                        std::fs::write(std::env::var("FAKE_SAVED").unwrap_or_default(), "token");
                    std::process::exit(0);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        _ => {
            // The extension listens before omp prints `ready`.
            if let Ok(address) = std::env::var("MOMO_BRIDGE") {
                serve_bridge(address);
            }
            say(LIMITS);
            // Stock lists its commands as it starts (`rpc-mode.ts` `emitAvailableCommandsUpdate`).
            if mode == "catalog" {
                say(
                    r#"{"type":"available_commands_update","commands":[{"name":"model","aliases":["models"],"source":"builtin"},{"name":"skill:review","source":"skill"},{"name":"tmpl","source":"custom"}]}"#,
                );
            }
        }
    }
    // The session's own transcript, as stock's `get_messages` answers it: what each prompt that ran added, cleared by a
    // session change.
    let mut transcript: Vec<Value> = Vec::new();
    // `switch-queue`: a session change puts omp on `s2`, whose own queue holds some of the same texts.
    let mut session = "s1";
    let mut queue = matches!(mode, "queue" | "switch-queue").then(|| {
        [
            Vec::from(["repeat", "repeat", "edit"].map(String::from)),
            Vec::from(["[Image]", "last"].map(String::from)),
        ]
    });
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        note(&format!("in {line}"));
        let Ok(command) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let (id, ty) = (
            command["id"].clone(),
            command["type"].as_str().unwrap_or(""),
        );
        if mode == "silent" {
            continue;
        }
        // An omp starting slowly under load: its answer to the protocol negotiation comes after the lane gave up.
        if mode == "slow-negotiate" && ty == "negotiate_protocol" {
            continue;
        }
        let reply = |data: Value| {
            say(&json!({ "type": "response", "id": id, "command": ty, "success": true, "data": data }).to_string());
        };
        if mode == "switch-queue"
            && let Some(lanes) = &mut queue
        {
            if ty == "get_state" {
                hold_state();
                // The folder as the test spells it, not as the OS resolves it.
                let log = PathBuf::from(std::env::var_os("MOMO_FAKE_LOG").unwrap());
                reply(json!({
                    "sessionId": session, "sessionFile": session_file(log.parent().unwrap(), session),
                    "queuedMessages": {"steering": lanes[0], "followUp": lanes[1]}
                }));
                continue;
            }
            let cancelled = command["sessionPath"]
                .as_str()
                .is_some_and(|p| p.contains("CANCEL"));
            if matches!(ty, "new_session" | "switch_session") && !cancelled {
                session = "s2";
                *lanes = [["theirs", "edit"], ["their next", "last"]]
                    .map(|lane| Vec::from(lane.map(String::from)));
            }
        }
        if let Some(lanes) = &mut queue
            && let Some(data) = stock_queue(lanes, &command, ty)
        {
            reply(data);
            continue;
        }
        match ty {
            "get_state" => {
                if mode == "bot-check" {
                    if std::env::var_os("FAKE_SESSION_FILE")
                        .is_some_and(|f| !PathBuf::from(f).exists())
                    {
                        say(r#"{"type":"host_tool_call","id":"before-state"}"#);
                    }
                    hold_state();
                }
                let file = std::env::var("FAKE_SESSION_FILE").ok();
                let stock_id = if mode == "wrong-id" {
                    "replacement"
                } else {
                    "s1"
                };
                reply(json!({ "sessionId": stock_id, "sessionFile": file }));
            }
            // An extension may cancel a session change: stock answers `success: true, data.cancelled: true`.
            "new_session" | "switch_session" | "open_session" => {
                // A session change answered after the caller's deadline.
                if command["sessionPath"]
                    .as_str()
                    .is_some_and(|p| p.contains("SLOW"))
                {
                    std::thread::sleep(Duration::from_millis(300));
                }
                let cancelled = command["sessionPath"]
                    .as_str()
                    .is_some_and(|p| p.contains("CANCEL"));
                if !cancelled {
                    transcript.clear();
                }
                reply(json!({ "cancelled": cancelled }))
            }
            "get_messages" => reply(json!({ "messages": transcript })),
            "bot_call" => {
                say(
                    r#"{"type":"host_tool_call","botId":"spoof","botCallSpawn":1,"name":"test","args":{}}"#,
                );
                reply(json!({}));
            }
            "bot_held_call" => {
                say(concat!(
                    r#"{"type":"agent_end","messages":[{"role":"assistant","content":"hold"}]}"#,
                    "\n",
                    r#"{"type":"host_tool_call","id":"held"}"#,
                ));
                reply(json!({}));
            }
            "stray_state" => {
                say(&json!({
                    "type":"response", "id":"not-pending", "command":"get_state", "success":true,
                    "data":{"sessionFile":command["claimedFile"], "sessionId":"stray"}
                })
                .to_string());
                reply(json!({}));
            }
            "slot_on_stdout" => {
                say(
                    &json!({"type": "desktop_slot_touch", "processId": std::process::id()})
                        .to_string(),
                );
                reply(json!({}));
            }
            "exit0" => {
                reply(json!({}));
                std::process::exit(0);
            }
            "noisy" => {
                eprintln!("\u{1b}[31mwarning: noisy\u{1b}[0m");
                reply(json!({}));
            }
            "slow_echo" => {
                std::thread::sleep(Duration::from_millis(300));
                reply(json!({ "slow": true }));
            }
            "stream" => {
                // Two updates of one reply, each with its whole partial, as stock writes them.
                for text in ["a", "ab"] {
                    let message = json!({ "role": "assistant", "content": [{ "type": "text", "text": text }], "timestamp": 9 });
                    say(&json!({
                        "type": "message_update", "message": message,
                        "assistantMessageEvent": { "type": "text_delta", "contentIndex": 0, "delta": "b", "partial": message },
                    })
                    .to_string());
                }
                reply(json!({}));
            }
            // An input an extension handled locally: no agent turn.
            "prompt"
                if command["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("LOCAL-INPUT")) =>
            {
                reply(json!({ "agentInvoked": false }));
            }
            // The agent started the turn, then omp died before answering the prompt.
            "prompt"
                if command["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("CRASH-AFTER-START")) =>
            {
                say(&json!({ "type": "agent_start" }).to_string());
                std::process::exit(3);
            }
            // omp died before the agent saw the prompt.
            "prompt"
                if command["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("CRASH-BEFORE-START")) =>
            {
                std::process::exit(3);
            }
            "prompt"
                if command["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("REJECT-PROMPT")) =>
            {
                say(&json!({ "type": "response", "id": id, "command": "prompt", "success": false, "error": "busy" }).to_string());
            }
            "prompt"
                if command["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("LATE-REJECT")) =>
            {
                // Refused only after the caller's deadline passed.
                std::thread::sleep(Duration::from_millis(400));
                say(&json!({ "type": "response", "id": id, "command": "prompt", "success": false, "error": "busy" }).to_string());
            }
            "prompt" => {
                let user = json!({ "role": "user", "content": "hi", "timestamp": 1 });
                let assistant = json!({ "role": "assistant", "content": "ok", "timestamp": 2 });
                transcript.push(json!({ "role": "user", "content": command["message"] }));
                transcript.push(json!({ "role": "assistant", "content": "ok" }));
                say(&json!({ "type": "agent_start" }).to_string());
                say(&json!({ "type": "message_end", "message": user }).to_string());
                if mode == "with-tool" {
                    say(&json!({"type":"tool_execution_start","toolCallId":"read-1","toolName":"read","args":{}}).to_string());
                    say(&json!({"type":"tool_execution_end","toolCallId":"read-1","toolName":"read","result":{"content":[]},"isError":false}).to_string());
                }
                say(&json!({ "type": "message_end", "message": assistant }).to_string());
                // The terminal frame carries only the last message: the first was already delivered.
                say(&json!({ "type": "agent_end", "messages": [assistant] }).to_string());
                reply(json!({}));
                say(&json!({ "type": "prompt_result", "status": "completed" }).to_string());
            }
            "set_model" => {
                if command["modelId"] == "reject-me" {
                    say(&json!({
                        "type": "response",
                        "id": id,
                        "command": "set_model",
                        "success": false,
                        "error": "model not available",
                    })
                    .to_string());
                } else {
                    reply(json!({}));
                }
            }
            _ => reply(json!({})),
        }
    }
    note("eof");
}

/// An omp slow to name its session: `get_state` waits while the test keeps `hold-state` in its folder.
fn hold_state() {
    let gate = PathBuf::from("hold-state");
    if gate.exists() {
        say(r#"{"type":"waiting_on_state"}"#);
        while gate.exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn session_file(dir: &std::path::Path, session: &str) -> String {
    dir.join(format!("{session}.jsonl"))
        .to_string_lossy()
        .into_owned()
}

fn stock_queue(lanes: &mut [Vec<String>; 2], command: &Value, ty: &str) -> Option<Value> {
    let message = command["message"].as_str().unwrap_or("");
    let data = match ty {
        "get_state" => {
            return Some(json!({
                "sessionId": "s1", "queuedMessages": {"steering": lanes[0], "followUp": lanes[1]}
            }));
        }
        "steer" | "follow_up" => {
            lanes[usize::from(ty == "follow_up")].push(message.into());
            json!({})
        }
        "remove_queued_message" | "promote_queued_message" => {
            let lane = if ty == "promote_queued_message" {
                1
            } else {
                match command["queue"].as_str() {
                    Some("steering") => 0,
                    Some("followUp") => 1,
                    _ => return Some(json!({"removed": false})),
                }
            };
            let index = lanes[lane].iter().position(|text| text == message);
            if let Some(index) = index {
                let removed = lanes[lane].remove(index);
                if ty == "promote_queued_message" {
                    lanes[0].push(removed);
                }
            }
            if ty == "promote_queued_message" {
                json!({"promoted": index.is_some()})
            } else {
                json!({"removed": index.is_some()})
            }
        }
        _ => return None,
    };
    say(&json!({"type":"queue_update","steering":lanes[0],"followUp":lanes[1]}).to_string());
    Some(data)
}

/// The bridge extension's stand-in serves entry ids, composer attachments and fixture events.
fn serve_bridge(address: String) {
    let (up, ready) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        runtime.block_on(async move {
            let streams = listen_for_bridge(&address);
            let _ = up.send(());
            let mut streams = streams;
            while let Some(stream) = streams.recv().await {
                tokio::spawn(bridge_connection(stream));
            }
        });
    });
    let _ = ready.recv();
}

type BoxedIo = Box<dyn BridgeIo>;
trait BridgeIo: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> BridgeIo for T {}

#[cfg(unix)]
fn listen_for_bridge(address: &str) -> mpsc::UnboundedReceiver<BoxedIo> {
    let (accepted, streams) = mpsc::unbounded_channel();
    let listener = tokio::net::UnixListener::bind(address).expect("a socket");
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let _ = accepted.send(Box::new(stream) as BoxedIo);
        }
    });
    streams
}

#[cfg(windows)]
fn listen_for_bridge(address: &str) -> mpsc::UnboundedReceiver<BoxedIo> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let (accepted, streams) = mpsc::unbounded_channel();
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(address)
        .expect("a pipe");
    let address = address.to_owned();
    tokio::spawn(async move {
        loop {
            if server.connect().await.is_err() {
                break;
            }
            let next = ServerOptions::new().create(&address).expect("a pipe");
            let _ = accepted.send(Box::new(std::mem::replace(&mut server, next)) as BoxedIo);
        }
    });
    streams
}

async fn bridge_connection(stream: BoxedIo) {
    let (read, mut write) = tokio::io::split(stream);
    let mut read = tokio::io::BufReader::new(read);
    let mut line = String::new();
    let mut switched = false;
    while let Ok(n) = read.read_line(&mut line).await {
        if n == 0 {
            break;
        }
        let request: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        line.clear();
        let method = request["method"].as_str().unwrap_or("");
        note(&format!("bridge {method}"));
        if method == "modes.guided_goal" {
            note(&format!("guided {}", request["params"]));
        }
        if method == "agent_control.mail" {
            note(&format!("mail {}", request["params"]));
        }
        if method == "fixture.queueTail" {
            let tag = &request["params"]["tag"];
            let end = json!({"type":"agent_end","messages":[{"role":"assistant","content":tag,"timestamp":1}]});
            let queue = json!({"type":"queue_update","steering":["repeat","repeat"],"followUp":[],"tag":tag});
            let malformed =
                json!({"type":"queue_update","steering":["repeat",2],"followUp":[],"tag":tag});
            for frame in [end, queue, malformed] {
                let event = json!({"event":frame});
                write
                    .write_all(format!("{event}\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
        let page_gui = std::env::var(FAKE).as_deref() == Ok("page-gui");
        let transcript = page_gui && method == "sessions.transcript";
        let hold = (method == "sessions.attach_entry_ids"
            && request["params"]["messages"][0]["content"] == "hold")
            || (method == "sessions.transcript" && !transcript && request["params"]["limit"] != 0);
        if method == "fixture.desktopTouch" || hold {
            let event =
                json!({"event": {"type":"desktop_slot_touch","processId":std::process::id()}});
            write
                .write_all(format!("{event}\n").as_bytes())
                .await
                .unwrap();
        }
        if hold {
            continue;
        }
        let result = if method == "agent_control.bot_home_persist" {
            let file = std::env::var("FAKE_SESSION_FILE").unwrap();
            assert_eq!(request["params"]["sessionPath"], file);
            assert_eq!(request["params"]["sessionId"], "s1");
            std::fs::write(
                file,
                json!({"type": "session", "id": "s1", "cwd": request["params"]["cwd"]}).to_string(),
            )
            .unwrap();
            json!({})
        } else if method == "bot_session_unchanged" {
            json!(!switched)
        } else if method == "fixture.switchSilently" {
            switched = true;
            Value::Null
        } else if method == "sessions.attach_entry_ids" {
            let messages: Vec<Value> = request["params"]["messages"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .map(|(at, mut message)| {
                    message["entryId"] = json!(format!("e{at}"));
                    message
                })
                .collect();
            json!({ "messages": messages })
        } else if transcript {
            let all = [
                json!({"role":"user","content":"hi"}),
                json!({"role":"assistant","content":"hello"}),
            ];
            let offset = request["params"]["offset"].as_u64().unwrap() as usize;
            let limit = request["params"]["limit"].as_u64().unwrap() as usize;
            json!({"leafId":"leaf","total":all.len(),"messages":&all[offset..(offset+limit).min(all.len())]})
        } else if method == "sessions.transcript" {
            json!({"leafId":"leaf","total":300,"turnStart":0,"version":"fixture-300","messages":[]})
        } else if method == "composer.dequeue" {
            json!({"text":"with attachment","images":[{"type":"image","mimeType":"image/png","data":"YWJj"}]})
        } else {
            Value::Null
        };
        let reply = if page_gui
            && matches!(method, "workspace.directories" | "judge_assist.available")
        {
            json!({"id":request["id"], "ok":false, "code":"unsupported_omp", "error":"Not available"})
        } else {
            json!({ "id": request["id"], "ok": true, "result": result })
        };
        if write
            .write_all(format!("{reply}\n").as_bytes())
            .await
            .is_err()
        {
            break;
        }
    }
}

// ---- the stand-in main --------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Event {
    name: String,
    data: Value,
    bin: Vec<u8>,
}

/// How the stand-in main answers each of the lane's asks.
#[derive(Clone)]
struct Behaviour {
    mode: String,
    dir: PathBuf,
    session_file: Option<String>,
    resolve: String,
    plan: Value,
    gate_cwd: Option<String>,
    log: PathBuf,
}

/// The stand-in omp is a process of this test binary: starting many at once on Windows made some of them silent, so
/// the tests that start processes take turns.
static TURNS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Rig {
    _turn: tokio::sync::MutexGuard<'static, ()>,
    tab: String,
    seq: u64,
    writer: mpsc::UnboundedSender<Vec<u8>>,
    events: mpsc::UnboundedReceiver<Event>,
    replies: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    next: Arc<AtomicU64>,
    behaviour: Arc<Mutex<Behaviour>>,
    /// Every event read so far, in order.
    seen: Vec<Event>,
    /// Events read while looking for a command's answer, not yet taken by a test.
    backlog: VecDeque<Event>,
    dir: PathBuf,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("momo-core-lane-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

impl Rig {
    async fn new(name: &str, mode: &str) -> Rig {
        let turn = TURNS.lock().await;
        let dir = temp(name);
        let (client, server_io) = tokio::io::duplex(1 << 20);
        let (server_read, server_write) = tokio::io::split(server_io);
        let server = tokio::spawn(serve(server_read, server_write, registry()));
        let (client_read, mut input) = tokio::io::split(client);
        let mut lines = tokio::io::BufReader::new(client_read);
        let mut first = String::new();
        lines.read_line(&mut first).await.unwrap();
        assert!(first.contains("\"ready\""), "{first}");

        let behaviour = Arc::new(Mutex::new(Behaviour {
            mode: mode.into(),
            dir: dir.clone(),
            session_file: None,
            resolve: "ok".into(),
            plan: json!("restart"),
            gate_cwd: None,
            log: dir.join("omp.log"),
        }));
        let replies: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>> = Arc::default();
        let next = Arc::new(AtomicU64::new(1_000));
        let (writer, mut outbound) = mpsc::unbounded_channel::<Vec<u8>>();
        let (events_tx, events) = mpsc::unbounded_channel();
        // One writer to the core's input; it ends with the rig, which ends the core's input.
        tokio::spawn(async move {
            while let Some(line) = outbound.recv().await {
                // An empty message ends the core's input.
                if line.is_empty() || input.write_all(&line).await.is_err() {
                    break;
                }
            }
            let _ = input.shutdown().await;
        });
        let reader_replies = Arc::clone(&replies);
        let reader_behaviour = Arc::clone(&behaviour);
        let (answer_tx, answer_next) = (writer.clone(), Arc::clone(&next));
        tokio::spawn(async move {
            loop {
                let mut head = String::new();
                if lines.read_line(&mut head).await.unwrap_or(0) == 0 {
                    break;
                }
                let frame: Value = serde_json::from_str(&head).unwrap();
                let mut bin = vec![0u8; frame["bin"].as_u64().unwrap_or(0) as usize];
                lines.read_exact(&mut bin).await.unwrap();
                if let Some(name) = frame["event"].as_str() {
                    let event = Event {
                        name: name.into(),
                        data: frame["data"].clone(),
                        bin,
                    };
                    let behaviour = reader_behaviour.lock().unwrap().clone();
                    if let Some((method, params)) = answer(&behaviour, &event) {
                        let id = answer_next.fetch_add(1, Ordering::SeqCst);
                        let line = format!(
                            "{}\n",
                            json!({ "id": id, "method": method, "params": params })
                        );
                        let _ = answer_tx.send(line.into_bytes());
                    }
                    let _ = events_tx.send(event);
                } else if let Some(id) = frame["id"].as_u64()
                    && let Some(reply) = reader_replies.lock().unwrap().remove(&id)
                {
                    let _ = reply.send(frame);
                }
            }
        });
        Rig {
            _turn: turn,
            tab: format!("{name}-tab"),
            seq: 0,
            writer,
            events,
            replies,
            next,
            behaviour,
            seen: Vec::new(),
            backlog: VecDeque::new(),
            dir,
            server,
        }
    }

    /// Sends a request now; the receiver gets its answer frame.
    fn post(&self, method: &str, params: Value) -> oneshot::Receiver<Value> {
        self.post_cancellable(method, params).1
    }

    fn post_cancellable(&self, method: &str, params: Value) -> (u64, oneshot::Receiver<Value>) {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (reply, answer) = oneshot::channel();
        self.replies.lock().unwrap().insert(id, reply);
        let line = format!(
            "{}\n",
            json!({ "id": id, "method": method, "params": params })
        );
        let _ = self.writer.send(line.into_bytes());
        (id, answer)
    }

    /// A request, answered as the core answered it (`ok: true` → `result`; else `error`).
    async fn call(&self, method: &str, params: Value) -> Result<Value, Value> {
        settle(self.post(method, params)).await
    }

    /// The next request of the tab's order: its `seq` is added.
    fn seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn open_params(&self, seq: u64, tuning: Value) -> Value {
        json!({
            "tab": self.tab, "seq": seq, "cwd": self.dir.to_string_lossy(), "kind": "agent", "fresh": true,
            "eventFilter": ["agent_end", "message_end"],
            "bridge": self.behaviour.lock().unwrap().mode.contains("bridge"),
            "startSlowMs": 60_000, "tuning": tuning,
        })
    }

    /// `sidecar.open`: it answers only once the tab is gone, so the answer is awaited at the end of a test.
    fn open(&mut self, tuning: Value) -> oneshot::Receiver<Value> {
        let seq = self.seq();
        self.post("sidecar.open", self.open_params(seq, tuning))
    }

    async fn tab_call(&mut self, method: &str, extra: Value) -> Result<Value, Value> {
        let seq = self.seq();
        let mut params = json!({ "tab": self.tab, "seq": seq });
        if let (Some(base), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
            base.extend(extra.clone());
        }
        let answer = self.call(method, params).await?;
        if method != "sidecar.command" {
            return Ok(answer);
        }
        // A stock command's answer is an event, in order with the frames; the request settles behind it.
        let found = loop {
            let event = self.recv("the command's answer").await;
            if event.name == "sidecar.answer" && event.data["seq"] == json!(seq) {
                assert!(event.data["pushed"].is_u64());
                break event;
            }
            self.backlog.push_back(event);
        };
        Ok(json!({ "response": serde_json::from_slice::<Value>(&found.bin).unwrap() }))
    }

    fn spawn_id(&self) -> u64 {
        self.seen
            .iter()
            .rev()
            .find(|event| event.name == "sidecar.spawned")
            .unwrap()
            .data["spawnId"]
            .as_u64()
            .unwrap()
    }

    async fn queue(&mut self, spawn: u64, bridge: bool, command: Value) -> Result<Value, Value> {
        self.tab_call(
            "sidecar.queue",
            json!({"spawnId":spawn,"bridgeConnected":bridge,"command":command}),
        )
        .await
        .map(|mut reply| reply["result"].take())
    }

    /// Events until one satisfies `want` (every event read is kept in `seen`).
    async fn until(&mut self, what: &str, want: impl Fn(&Event) -> bool) -> Event {
        loop {
            let event = match self.backlog.pop_front() {
                Some(event) => event,
                None => self.recv(what).await,
            };
            self.seen.push(event.clone());
            if want(&event) {
                return event;
            }
        }
    }

    /// The next event from the core.
    async fn recv(&mut self, what: &str) -> Event {
        tokio::time::timeout(Duration::from_secs(30), self.events.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}; saw {:?}", self.names()))
            .expect("the core ended")
    }

    /// Reads what has arrived so far.
    fn drain(&mut self) {
        while let Some(event) = self.backlog.pop_front() {
            self.seen.push(event);
        }
        while let Ok(event) = self.events.try_recv() {
            self.seen.push(event);
        }
    }

    fn names(&self) -> Vec<String> {
        self.seen
            .iter()
            .map(|event| match event.name.as_str() {
                "sidecar.status" => format!("status:{}", event.data["payload"]["status"]),
                "sidecar.stderr" => format!("stderr:{}", event.data["text"]),
                other => other.to_owned(),
            })
            .collect()
    }

    async fn status(&mut self, status: &str) -> Event {
        let status = status.to_owned();
        self.until(&format!("status {status}"), move |event| {
            event.name == "sidecar.status" && event.data["payload"]["status"] == status
        })
        .await
    }

    fn event(&self, name: &str) -> Option<&Event> {
        self.seen.iter().find(|event| event.name == name)
    }
}

async fn settle(answer: oneshot::Receiver<Value>) -> Result<Value, Value> {
    let frame = tokio::time::timeout(Duration::from_secs(30), answer)
        .await
        .expect("the core never answered")
        .unwrap();
    if frame["ok"] == true {
        Ok(frame["result"].clone())
    } else {
        Err(frame["error"].clone())
    }
}

/// What the stand-in main answers to an ask of the lane: the request it makes.
fn answer(behaviour: &Behaviour, event: &Event) -> Option<(&'static str, Value)> {
    let (tab, ask) = (&event.data["tab"], &event.data["ask"]);
    match event.name.as_str() {
        "sidecar.resolve" => Some((
            "sidecar.resolved",
            json!({ "tab": tab, "ask": ask, "outcome": behaviour.resolve, "message": "no omp" }),
        )),
        "sidecar.launch" => {
            let exe = std::env::current_exe().unwrap();
            let mut env: serde_json::Map<String, Value> = std::env::vars()
                .map(|(key, value)| (key, json!(value)))
                .collect();
            env.insert(
                FAKE.into(),
                json!(behaviour.mode.split('+').next().unwrap_or("ok")),
            );
            env.insert(
                "MOMO_FAKE_LOG".into(),
                json!(behaviour.log.to_string_lossy()),
            );
            let mut session = serde_json::Map::new();
            if behaviour.mode == "item-tree" {
                session.insert(crate::procs::SESSION_TAG_ENV.into(), json!(tab));
            }
            if let Some(file) = &behaviour.session_file {
                env.insert("FAKE_SESSION_FILE".into(), json!(file));
            }
            // The stand-in serves the bridge only when the lane named an address (this shell may be an omp's own): the
            // lane drops an inherited one (a session-owned variable).
            if let Some(address) = event.data["bridgeAddress"].as_str() {
                session.insert("MOMO_BRIDGE".into(), json!(address));
            }
            let mut args = vec![
                json!("sidecar::tests::fake_omp_stand_in"),
                json!("--exact"),
                json!("--nocapture"),
            ];
            args.push(json!(format!("open={}", event.data["open"])));
            args.push(json!(format!("model={}", event.data["model"])));
            if behaviour.mode == "reserved-flag" {
                args.push(json!("--session=MOMO-WSL:malformed"));
            }
            Some((
                "sidecar.launched",
                json!({ "tab": tab, "ask": ask, "hostTools": [{ "name": "terminal_read" }], "start": {
                    "bin": exe.to_string_lossy(), "fixtureArgs": args, "flags": [], "own": env,
                    "session": session,
                    "cwd": behaviour.dir.to_string_lossy(),
                } }),
            ))
        }
        "sidecar.exit" => Some((
            "sidecar.exitPlan",
            json!({ "tab": tab, "ask": ask, "plan": behaviour.plan }),
        )),
        "sidecar.gateAsk" => Some((
            "sidecar.gated",
            json!({ "tab": tab, "ask": ask, "cwd": behaviour.gate_cwd }),
        )),
        "sidecar.slow" => Some((
            "sidecar.slowLog",
            json!({ "tab": tab, "ask": ask, "lines": ["its own log"] }),
        )),
        "sidecar.sessionWait" => Some((
            "sidecar.sessionFreed",
            json!({ "tab": tab, "ask": ask, "outcome": "free" }),
        )),
        _ => None,
    }
}

fn frames(rig: &Rig) -> Vec<Value> {
    rig.seen
        .iter()
        .filter(|event| event.name == "sidecar.frame")
        .map(|event| serde_json::from_slice(&event.bin).unwrap())
        .collect()
}

fn statuses(rig: &Rig) -> Vec<String> {
    rig.seen
        .iter()
        .filter(|event| event.name == "sidecar.status")
        .map(|event| event.data["payload"]["status"].as_str().unwrap().to_owned())
        .collect()
}

fn log(rig: &Rig) -> String {
    std::fs::read_to_string(rig.dir.join("omp.log")).unwrap_or_default()
}

/// Ends the tab, so no omp outlives the test.
async fn finish(mut rig: Rig) {
    let _ = rig.tab_call("sidecar.dispose", json!({})).await;
    rig.until("disposed", |event| event.name == "sidecar.disposed")
        .await;
    let _ = std::fs::remove_dir_all(&rig.dir);
}

const NO_QUEUE: &str = "{\"startsAtOnce\":0}";

#[tokio::test]
async fn paired_item_with_no_receipt_never_starts_an_unfenced_process() {
    let mut rig = Rig::new("paired-no-receipt", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["itemsFile"] = json!(rig.dir.join("items.json"));
    params["itemWorkerPeer"] = json!("owner");
    params["itemWorkerTab"] = json!(format!("item-{}", "a".repeat(32)));
    let _opened = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    let state = rig
        .until("refusal", |e| {
            e.name == "sidecar.status"
                && matches!(
                    e.data["payload"]["status"].as_str(),
                    Some("ready" | "error")
                )
        })
        .await;
    let launched = log(&rig);
    finish(rig).await;
    assert_eq!(state.data["payload"]["status"], "error");
    assert!(launched.is_empty(), "{launched}");
}

fn no_queue() -> Value {
    serde_json::from_str(NO_QUEUE).unwrap()
}

#[tokio::test]
async fn paired_item_live_process_is_pinned_to_the_peer_tab_and_saved_session() {
    let mut rig = Rig::new("paired-worker", "ok").await;
    let session = rig.dir.join("worker.jsonl").to_string_lossy().into_owned();
    rig.behaviour.lock().unwrap().session_file = Some(session.clone());
    let key = "b".repeat(32);
    let tab = format!("item-{key}");
    let receipt = json!([{
        "peer":"owner", "tab":tab, "item":"job", "generation":1, "effectKey":key,
        "worktree":null, "opened":true, "session":session, "first":null, "confirmed":false
    }]);
    std::fs::write(rig.dir.join("paired-item-opens.json"), receipt.to_string()).unwrap();
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["itemsFile"] = json!(rig.dir.join("items.json"));
    params["itemWorkerPeer"] = json!("owner");
    params["itemWorkerTab"] = json!(tab);
    let _opened = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    rig.tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    let lane = super::local_lane(&rig.tab).unwrap();
    let live = lane.item_process("owner", &tab, &session).await;
    let expected = rig
        .event("sidecar.spawned")
        .map(|e| (e.data["pid"].as_u64().unwrap() as u32, rig.spawn_id()));
    assert!(lane.item_process("other", &tab, &session).await.is_none());
    assert!(
        lane.item_process("owner", "other", &session)
            .await
            .is_none()
    );
    assert!(lane.item_process("owner", &tab, "other").await.is_none());
    finish(rig).await;
    assert!(expected.is_some());
    assert_eq!(live, expected);
    assert!(lane.item_process("owner", &tab, &session).await.is_none());
}

// ---- tests --------------------------------------------------------------------------------------------------------

/// Register a restored worker's real lane without starting a provider process.
pub async fn with_sleeping_item_worker(
    file: &std::path::Path,
    restored: Option<(&str, &str)>,
    exercise: impl AsyncFnOnce(&str),
) {
    let name = if restored.is_some() {
        "restored-native-item"
    } else {
        "sleeping-item"
    };
    let mut rig = Rig::new(name, "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["itemWorkerTab"] = json!(if restored.is_some() {
        "restored-worker"
    } else {
        "old-worker"
    });
    if let Some((id, tag)) = restored {
        params["fresh"] = false.into();
        params["backend"] = json!({"kind":"direct_api","provider":"open_ai_compatible"});
        params["processTag"] = json!(tag);
        params["resumeHandle"] = json!({"backend":params["backend"],"nativeId":id});
    }
    params["itemsFile"] = json!(file);
    params["sessionPath"] = json!(restored.map_or("/s/old.jsonl", |(id, _)| id));
    let _opened = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.sleep", json!({})).await.unwrap();
    assert!(super::has_live_lane(&rig.tab));
    exercise(&rig.tab).await;
    finish(rig).await;
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[tokio::test]
async fn revoked_item_lane_ends_its_worker_and_child_only_for_the_matching_generation() {
    use crate::agentctl::journal::items::{ItemRecord, Items};
    use futures_util::FutureExt;
    let mut rig = Rig::new("item-tree", "item-tree").await;
    let file = rig.dir.join("items.json");
    let mut bytes = [0; 16];
    crate::sys::random(&mut bytes).unwrap();
    let tag = crate::hex(&bytes);
    rig.tab = tag.clone();
    {
        let mut board = Items::new(Some(file.clone())).unwrap();
        board
            .add(ItemRecord {
                id: "item-1".into(),
                bot: "bot".into(),
                title: "worker".into(),
                status: "canceled".into(),
                work: Some(
                    serde_json::from_value(
                        json!({"generation":1,"revoked":true,"requestedBy":"parent",
                "acceptedTab":tag,"effectKey":"open-1","processTag":tag}),
                    )
                    .unwrap(),
                ),
                ..Default::default()
            })
            .unwrap();
    }
    // A failed check still disposes the lane: a revoked item left registered would refuse every later control
    // request in this process.
    let checked = std::panic::AssertUnwindSafe(async {
        let seq = rig.seq();
        let mut params = rig.open_params(seq, no_queue());
        params["controlEnv"] = json!({"MOMO_CLI_COMMAND":"momo"});
        params["itemWorkerTab"] = json!(tag);
        params["itemsFile"] = json!(file);
        let _opened = rig.post("sidecar.open", params);
        rig.tab_call("sidecar.start", json!({})).await.unwrap();
        rig.status("ready").await;
        assert!(log(&rig).lines().any(|s| s == "leased"));
        assert!(log(&rig).lines().any(|s| s.starts_with("child ")));
        assert!(
            super::revoke_item_worker(&tag, "item-1", 2, None)
                .await
                .is_none()
        );
        assert!(!crate::procs::item_worker_gone(&tag).await);
        let receipt = super::revoke_item_worker(&tag, "item-1", 1, None)
            .await
            .unwrap();
        let (exited, gone) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(receipt, crate::procs::stop_worker_groups(&tag))
        })
        .await
        .unwrap();
        assert_eq!(exited, Ok(true));
        assert!(gone, "the worker process group/job still exists");
        assert!(
            crate::procs::item_worker_gone(&tag).await,
            "a tagged worker process remains"
        );
    })
    .catch_unwind()
    .await;
    finish(rig).await;
    if let Err(panic) = checked {
        std::panic::resume_unwind(panic);
    }
}

const BOT: &str = "bot-aaaaaaaaaaaa";
static BOT_PORT: AtomicU64 = AtomicU64::new(6_900_000);

async fn prepare_bot_open(name: &str, mode: &str, pinned: bool) -> (Rig, u64, Value) {
    let mut rig = Rig::new(name, mode).await;
    let port = BOT_PORT.fetch_add(1, Ordering::Relaxed);
    let file = rig.dir.join("session.jsonl");
    let bots = rig.dir.join("bots.json");
    let mut record = json!({"id": BOT, "name": "Bot", "folder": rig.dir});
    if pinned {
        record["chatPins"] = json!([{"path": file, "id": "s1"}]);
    }
    if pinned || mode == "preexisting+bridge" {
        std::fs::write(
            &file,
            json!({"type":"session","id":"s1","cwd":rig.dir}).to_string(),
        )
        .unwrap();
    }
    std::fs::write(&bots, json!([record]).to_string()).unwrap();
    rig.call(
        "agentControl.open",
        json!({
            "port": port, "state": {}, "files": {"bots": bots}, "runtime": {"sweepMs": 0}
        }),
    )
    .await
    .unwrap();
    let path = pinned.then_some(&file);
    let launch = rig
        .call(
            "agentRuntime.botChatLaunch",
            json!({
                "port": port, "botId": BOT, "sessionPath": path
            }),
        )
        .await
        .unwrap();
    assert_eq!(launch["botId"], BOT);
    rig.behaviour.lock().unwrap().session_file = Some(file.to_string_lossy().into_owned());
    let seq = rig.seq();
    let mut open = rig.open_params(seq, no_queue());
    open["botId"] = json!(BOT);
    open["botChatPort"] = launch["botChatPort"].clone();
    open["sessionPath"] = json!(path);
    (rig, port, open)
}

async fn bot_rig(name: &str, mode: &str, pinned: bool, dedicated: bool) -> (Rig, u64) {
    let (mut rig, port, open) = prepare_bot_open(name, mode, pinned).await;
    let method = if dedicated {
        "sidecar.openBot"
    } else {
        "sidecar.open"
    };
    let _open = rig.post(method, open);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    (rig, port)
}

async fn bot_receipt(rig: &mut Rig) -> Value {
    rig.tab_call("sidecar.command", json!({"command": {"type": "bot_call"}}))
        .await
        .unwrap();
    rig.until("host tool call", |event| {
        event.name == "sidecar.frame"
            && serde_json::from_slice::<Value>(&event.bin)
                .is_ok_and(|frame| frame["type"] == "host_tool_call")
    })
    .await
    .data["botCallSpawn"]
        .clone()
}

#[tokio::test]
async fn only_the_dedicated_child_receives_identity_and_an_in_flight_check_loses_it_on_switch() {
    let (mut rig, port) = bot_rig("bot-switch", "bot-check+bridge", false, true).await;
    assert!(rig.seen.iter().any(|e| e.bin.as_slice()
        == br#"{"type":"host_tool_call","id":"before-state"}"#
        && e.data["botCallSpawn"].is_null()));
    let mut subscriber = super::subscribe(&rig.tab);
    let spawn = bot_receipt(&mut rig).await;
    assert_eq!(spawn, rig.spawn_id());
    let mut tapped_call = false;
    while let Ok(event) = subscriber.try_recv() {
        if event.bin.as_deref().is_some_and(|bin| {
            serde_json::from_slice::<Value>(bin)
                .is_ok_and(|frame| frame["type"] == "host_tool_call")
        }) {
            tapped_call = true;
            assert!(event.data.get("botCallSpawn").is_none());
        }
    }
    assert!(tapped_call);
    let recheck = json!({"spawnId": spawn});
    assert_eq!(
        rig.tab_call("sidecar.recheckBotCall", recheck.clone())
            .await
            .unwrap(),
        BOT
    );
    assert_eq!(
        rig.tab_call("sidecar.currentBotChat", json!({}))
            .await
            .unwrap(),
        BOT
    );
    let gate = rig.dir.join("hold-state");
    std::fs::write(&gate, "").unwrap();
    let seq = rig.seq();
    let pending = rig.post(
        "sidecar.recheckBotCall",
        json!({"tab": rig.tab,"seq":seq,"spawnId":spawn}),
    );
    rig.until("the recheck's stock read", |event| {
        event.bin.as_slice() == br#"{"type":"waiting_on_state"}"#
    })
    .await;
    rig.tab_call("sidecar.send", json!({"frame":{"type":"switch_session"}}))
        .await
        .unwrap();
    rig.tab_call("sidecar.barrier", json!({})).await.unwrap();
    std::fs::remove_file(gate).unwrap();
    assert!(settle(pending).await.unwrap().is_null());
    assert!(bot_receipt(&mut rig).await.is_null());
    assert!(
        rig.tab_call("sidecar.currentBotChat", json!({}))
            .await
            .unwrap()
            .is_null()
    );
    rig.call("agentControl.close", json!({"port":port}))
        .await
        .unwrap();
    finish(rig).await;
}

#[tokio::test]
async fn a_fresh_lane_cannot_materialize_or_claim_an_existing_journal() {
    let (mut rig, port) = bot_rig("bot-existing", "preexisting+bridge", false, true).await;
    assert!(bot_receipt(&mut rig).await.is_null());
    assert!(!log(&rig).contains("bridge agent_control.bot_home_persist"));
    rig.call("agentControl.close", json!({"port": port}))
        .await
        .unwrap();
    finish(rig).await;
}

#[tokio::test]
async fn a_pinned_reopen_checks_the_stock_id_and_the_receipt_checks_the_live_branch() {
    for (name, mode, dedicated, expected) in [
        ("bot-reopen", "ok+bridge", true, true),
        ("bot-lost-registry", "ok+bridge", true, true),
        ("bot-other-stock", "wrong-id+bridge", true, false),
        ("bot-ordinary", "ok+bridge", false, false),
    ] {
        let (mut rig, port) = bot_rig(name, mode, true, dedicated).await;
        let spawn = rig.spawn_id();
        assert_eq!(
            bot_receipt(&mut rig).await,
            if expected { json!(spawn) } else { Value::Null }
        );
        if expected {
            let check = json!({"spawnId": spawn});
            assert_eq!(
                rig.tab_call("sidecar.recheckBotCall", check.clone())
                    .await
                    .unwrap(),
                BOT
            );
            if name == "bot-lost-registry" {
                rig.call("agentControl.close", json!({"port": port}))
                    .await
                    .unwrap();
            } else {
                rig.tab_call(
                    "sidecar.bridge",
                    json!({"spawnId":spawn, "method":"fixture.switchSilently"}),
                )
                .await
                .unwrap();
            }
            assert!(
                rig.tab_call("sidecar.recheckBotCall", check)
                    .await
                    .unwrap()
                    .is_null()
            );
            assert!(bot_receipt(&mut rig).await.is_null());
        }
        rig.call("agentControl.close", json!({"port":port}))
            .await
            .unwrap();
        finish(rig).await;
    }
}

#[tokio::test]
async fn a_wake_or_restart_on_the_pinned_file_never_reissues_the_launch() {
    for (name, stop) in [
        ("bot-wake", "sidecar.sleep"),
        ("bot-restart", "sidecar.restart"),
    ] {
        let (mut rig, port) = bot_rig(name, "ok+bridge", true, true).await;
        let before = bot_receipt(&mut rig).await;
        assert_eq!(before, rig.spawn_id());
        rig.tab_call(stop, json!({})).await.unwrap();
        if stop == "sidecar.sleep" {
            rig.status("asleep").await;
            rig.tab_call("sidecar.start", json!({})).await.unwrap();
        }
        rig.status("ready").await;
        assert_ne!(before, rig.spawn_id());
        assert!(bot_receipt(&mut rig).await.is_null());
        assert!(
            rig.tab_call("sidecar.recheckBotCall", json!({"spawnId":before}))
                .await
                .unwrap()
                .is_null()
        );
        rig.call("agentControl.close", json!({"port":port}))
            .await
            .unwrap();
        finish(rig).await;
    }
}

#[tokio::test]
async fn a_host_tool_frame_released_by_teardown_has_no_source_even_if_the_child_is_still_draining()
{
    let (mut rig, port) = bot_rig("bot-held", "ok+bridge", true, true).await;
    assert_eq!(bot_receipt(&mut rig).await, rig.spawn_id());
    rig.tab_call("sidecar.send", json!({"frame":{"type":"bot_held_call"}}))
        .await
        .unwrap();
    rig.until("the held agent_end", |e| {
        e.data["desktopSpawnId"].is_number()
    })
    .await;
    rig.tab_call("sidecar.kill", json!({})).await.unwrap();
    rig.tab_call("sidecar.barrier", json!({})).await.unwrap();
    let seq = rig.seq;
    rig.until("barrier after teardown", |e| {
        e.name == "sidecar.answer" && e.data["seq"] == seq
    })
    .await;
    assert!(!rig.seen.iter().any(|e| {
        e.bin.as_slice() == br#"{"type":"host_tool_call","id":"held"}"#
            && !e.data["botCallSpawn"].is_null()
    }));
    rig.call("agentControl.close", json!({"port":port}))
        .await
        .unwrap();
    finish(rig).await;
}

#[tokio::test]
async fn transcript_metadata_and_cache_hits_read_only_the_admitted_spawn() {
    let mut rig = Rig::new("transcript-spawn", "ok+bridge").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let spawn = rig.spawn_id();
    let cmd = json!({"type":"get_transcript_page","fromEnd":true,"limit":17,"imageRefs":true});
    let cached = json!({"version":"fixture-300","keys":["17:refs"]});
    let reply = rig
        .tab_call(
            "sidecar.transcript",
            json!({"spawnId":spawn,"command":cmd,"cached":cached}),
        )
        .await
        .unwrap();
    assert_eq!(reply["result"], json!({"cacheKey":"17:refs"}));
    let refused = rig
        .tab_call(
            "sidecar.transcript",
            json!({"spawnId":spawn + 1,"command":cmd,"cached":cached}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "bridge_disconnected");
    finish(rig).await;
}

#[tokio::test]
async fn cancelling_a_turn_read_does_not_wait_for_the_held_page_or_block_the_lane() {
    let mut rig = Rig::new("turn-cancel", "ok+bridge").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let spawn = rig.spawn_id();
    let seq = rig.seq();
    let (id, answer) = rig.post_cancellable(
        "sidecar.turnEdits",
        json!({"tab":rig.tab,"seq":seq,"spawnId":spawn}),
    );
    rig.until("bridge waiting on the page", |event| {
        event.data["desktopSpawnId"] == spawn
    })
    .await;
    let state = rig
        .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    assert_eq!(state["response"]["success"], true);
    rig.writer
        .send(format!("{{\"cancel\":{id}}}\n").into_bytes())
        .unwrap();
    assert_eq!(settle(answer).await.unwrap_err()["code"], "cancelled");
    finish(rig).await;
}

#[tokio::test]
async fn desktop_receipts_and_commands_never_cross_a_restarted_spawn() {
    let mut rig = Rig::new("desktop-receipt", "bridge").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let first = rig.event("sidecar.spawned").unwrap().data["spawnId"]
        .as_u64()
        .unwrap();
    rig.tab_call(
        "sidecar.command",
        json!({"command":{"type":"slot_on_stdout"}}),
    )
    .await
    .unwrap();
    rig.tab_call(
        "sidecar.bridge",
        json!({"spawnId":first,"method":"fixture.desktopTouch"}),
    )
    .await
    .unwrap();
    let touch = rig
        .until("the private bridge's desktop touch", |event| {
            event.name == "sidecar.frame"
                && serde_json::from_slice::<Value>(&event.bin)
                    .is_ok_and(|frame| frame["type"] == "desktop_slot_touch")
        })
        .await;
    assert_eq!(touch.data["desktopSpawnId"], first);
    assert_eq!(
        serde_json::from_slice::<Value>(&touch.bin).unwrap()["processId"],
        rig.event("sidecar.spawned").unwrap().data["pid"]
    );
    let seq = rig.seq();
    let exit = rig.post(
        "sidecar.desktopProcess",
        json!({"tab": rig.tab, "seq": seq, "spawnId": first, "action":"watch"}),
    );
    rig.tab_call(
        "sidecar.desktopProcess",
        json!({"spawnId": first, "action": "restart"}),
    )
    .await
    .unwrap();
    rig.status("ready").await;
    assert_eq!(settle(exit).await.unwrap(), true);
    assert_eq!(
        rig.tab_call(
            "sidecar.desktopProcess",
            json!({"spawnId": first, "action":"restart"})
        )
        .await
        .unwrap(),
        false
    );
    let error = rig
        .tab_call(
            "sidecar.bridge",
            json!({"spawnId": first, "method": "desktop_slot.revoke"}),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], "bridge_disconnected");
    let state = rig
        .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    assert_eq!(state["response"]["success"], true);
    finish(rig).await;
}

#[tokio::test]
async fn a_started_tab_negotiates_answers_get_state_and_reads_ready() {
    let mut rig = Rig::new("ready", "ok").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    assert_eq!(statuses(&rig), ["starting", "ready"]);
    let ready = rig
        .seen
        .iter()
        .find(|e| e.data["payload"]["status"] == "ready")
        .unwrap();
    assert_eq!(
        ready.data["payload"]["cwd"],
        json!(rig.dir.to_string_lossy())
    );
    assert!(
        rig.seen
            .iter()
            .any(|e| e.name == "sidecar.spawned" && e.data["pid"].is_u64())
    );
    // `ready` is never delivered as a frame.
    assert!(frames(&rig).iter().all(|frame| frame["type"] != "ready"));
    // omp was told the protocol, its event filter and the ask dialog.
    let text = log(&rig);
    assert!(text.contains("\"type\":\"negotiate_protocol\""), "{text}");
    assert!(
        text.contains("\"type\":\"set_event_filter\"") && text.contains("agent_end"),
        "{text}"
    );
    assert!(text.contains("\"type\":\"set_ask_dialog\""), "{text}");
    // The tools main's launch answer named are registered before the first `get_state`.
    let host_tools = text
        .find("\"type\":\"set_host_tools\"")
        .expect("host tools set");
    assert!(text.contains("terminal_read"), "{text}");
    assert!(
        host_tools < text.find("\"type\":\"get_state\"").expect("get_state"),
        "{text}"
    );
    // The launch ask said how the session opens: a fresh tab starts a new one.
    assert_eq!(rig.event("sidecar.launch").unwrap().data["open"], "new");

    // A stock command is answered with omp's response, under an id of the lane's own.
    let answer = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "get_state" } }),
        )
        .await
        .unwrap();
    assert_eq!(answer["response"]["success"], true);
    assert_eq!(answer["response"]["data"]["sessionId"], "s1");
    assert!(
        answer["response"]["id"]
            .as_str()
            .unwrap()
            .starts_with("gui-")
    );
    finish(rig).await;
}

#[test]
fn direct_page_commands_preserve_gui_dispatch_for_other_shapes() {
    use super::LocalCommand;
    for kind in ["abort", "abort_and_restore_queue"] {
        let stop = json!({"id":"from-page","type":kind,"origin":{"surface":"esc"}});
        assert_eq!(
            LocalCommand::page_abort(&stop).unwrap().0,
            json!({"id":"from-page","type":kind})
        );
        assert!(LocalCommand::from_page(&json!({"type":kind})).is_none());
        for malformed in [
            json!({"type":kind,"sessionPath":"/other"}),
            json!({"type":kind,"id":"gui-m-0"}),
            json!({"type":kind,"origin":{"surface":false}}),
        ] {
            assert!(LocalCommand::page_abort(&malformed).is_none());
        }
    }
    for command in [
        json!({"type":"get_messages"}),
        json!({"type":"get_last_assistant_text"}),
        json!({"type":"get_available_commands"}),
        json!({"type":"get_branch_messages"}),
        json!({"type":"get_btw_history"}),
        json!({"type":"get_subagents"}),
        json!({"type":"set_todos","phases":[]}),
        json!({"type":"export_html"}),
        json!({"type":"export_html","outputPath":"transcript.html"}),
        json!({"type":"cycle_thinking_level"}),
        json!({"type":"abort_retry"}),
        json!({"type":"abort_bash"}),
        json!({"type":"set_steering_mode","mode":"all"}),
        json!({"type":"set_follow_up_mode","mode":"one-at-a-time"}),
        json!({"type":"set_interrupt_mode","mode":"wait"}),
        json!({"type":"set_auto_compaction","enabled":false}),
        json!({"type":"set_auto_retry","enabled":true,"id":"page"}),
    ] {
        assert_eq!(LocalCommand::from_page(&command).unwrap().0, command);
    }
    for command in [
        json!({"type":"get_state"}),
        json!({"type":"steer","message":"hi"}),
        json!({"type":"follow_up","message":"hi"}),
        json!({"type":"cycle_model"}),
        json!({"type":"set_thinking_level","level":"high"}),
        json!({"type":"abort_maintenance"}),
        json!({"type":"get_messages","sessionPath":"/other"}),
        json!({"type":"export_html","outputPath":null}),
        json!({"type":"set_todos","phases":{}}),
        json!({"type":"get_subagents","sessionPath":"/other"}),
        json!({"type":"set_auto_retry","enabled":true,"source":"new"}),
        json!({"type":"cycle_thinking_level","id":"gui-m-1"}),
        json!({"type":"abort_retry","id":23}),
        json!({"type":"set_auto_retry","enabled":"false"}),
        json!({"type":"set_auto_compaction"}),
        json!({"type":"set_steering_mode","mode":"wait"}),
        json!({"type":"set_interrupt_mode","mode":"all"}),
    ] {
        assert!(LocalCommand::from_page(&command).is_none(), "{command}");
    }
}

#[test]
fn page_gui_routes_are_closed_to_extra_fields_and_host_commands() {
    for command in [
        json!({"type":"get_transcript"}),
        json!({"type":"get_transcript_page","fromEnd":true,"limit":50}),
        json!({"type":"get_queue"}),
        json!({"type":"queue_edit","queueId":"q","text":"edited"}),
        json!({"type":"queue_move","queueId":"q","toLane":"steering","toIndex":0}),
        json!({"type":"queue_remove","queueId":"q"}),
        json!({"type":"queue_clear","lane":"followUp"}),
        json!({"type":"queue_hold","lane":"steering","text":"held","token":"edit"}),
        json!({"type":"queue_take_held"}),
        json!({"type":"dequeue"}),
        json!({"type":"get_next_prompt"}),
        json!({"type":"get_directories"}),
        json!({"type":"judge_preview_check","image":"data"}),
    ] {
        let route = super::LocalCommand::from_page(&command).unwrap();
        assert!(route.1.is_some(), "{command}");
        for key in ["method", "spawnId", "itemTab", "itemFirst", "id", "origin"] {
            let mut foreign = command.clone();
            foreign[key] = json!("gui-m-777");
            assert!(
                super::LocalCommand::from_page(&foreign).is_none(),
                "{foreign}"
            );
        }
    }
    for kind in [
        "regenerate_session_title",
        "item_work.start",
        "standing_sections_set",
        "agent_turn_scope",
        "guided_goal",
    ] {
        assert!(
            super::LocalCommand::from_page(&json!({"type":kind})).is_none(),
            "{kind}"
        );
    }
}

#[tokio::test]
async fn page_gui_commands_use_the_current_bridge_and_the_mirrors_queue() {
    let mut rig = Rig::new("page-gui-bridge", "page-gui+bridge").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let lane = super::local_lane(&rig.tab).unwrap();
    let send = |request: Value| {
        lane.command(
            super::LocalCommand::from_page(&request).unwrap(),
            super::COMMAND_TIMEOUT,
        )
    };
    let get = json!({"id":"page-1","type":"get_next_prompt"});
    let result = send(get).await.unwrap().unwrap();
    assert_eq!(
        result,
        json!({"id":"page-1","type":"response","command":"get_next_prompt","success":true,"data":null})
    );
    let unsupported = send(json!({"type":"get_directories"}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unsupported["success"], false);
    assert_eq!(unsupported["code"], "unsupported_omp");
    assert_eq!(unsupported["error"], "Not available");
    let judged = send(json!({"type":"judge_available"}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(judged["data"], json!({"available":false}));
    assert!(judged.get("id").is_none());
    let transcript = send(json!({"type":"get_transcript"}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        transcript["data"],
        json!({"messages":[{"role":"user","content":"hi"},{"role":"assistant","content":"hello"}]})
    );
    let last = send(json!({"type":"get_transcript_page","fromEnd":true,"limit":1}))
        .await
        .unwrap()
        .unwrap();
    let cursor = last["data"]["prevCursor"].as_str().unwrap();
    assert_eq!(
        last,
        json!({"type":"response","command":"get_transcript_page","success":true,
            "data":{"messages":[{"role":"assistant","content":"hello"}],
                "startIndex":1,"totalMessages":2,"prevCursor":cursor}})
    );
    let older = send(json!({"type":"get_transcript_page","cursor":cursor,"limit":1}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        older["data"],
        json!({"messages":[{"role":"user","content":"hi"}],"startIndex":0,"totalMessages":2})
    );
    let invalid = send(json!({"type":"get_transcript_page","cursor":"!"}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(invalid["success"], false);
    assert_eq!(invalid["error"], "Invalid transcript cursor");
    let popped = send(json!({"type":"dequeue"})).await.unwrap().unwrap();
    assert_eq!(popped["data"]["messages"][0]["images"][0]["data"], "YWJj");
    let log = log(&rig);
    for method in [
        "next_prompt_state",
        "workspace.directories",
        "judge_assist.available",
        "composer.dequeue",
    ] {
        assert_eq!(log.matches(&format!("bridge {method}")).count(), 1, "{log}");
    }
    finish(rig).await;

    let mut rig = Rig::new("page-gui-queue", "queue").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let lane = super::local_lane(&rig.tab).unwrap();
    let send = |request: Value| {
        lane.command(
            super::LocalCommand::from_page(&request).unwrap(),
            super::COMMAND_TIMEOUT,
        )
    };
    let get = json!({"type":"get_queue"});
    let first = rig.queue(rig.spawn_id(), false, get.clone()).await.unwrap();
    let view = send(get.clone()).await.unwrap().unwrap();
    assert_eq!(view["data"], first);
    let id = &first["steering"][2]["id"];
    let removed = send(json!({"type":"queue_remove","queueId":id}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(removed["data"], json!({"removed":true}));
    let gone = send(json!({"type":"queue_remove","queueId":id}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(gone["success"], false);
    assert!(gone.get("code").is_none());
    let after = rig.queue(rig.spawn_id(), false, get).await.unwrap();
    assert_eq!(after["steering"].as_array().unwrap().len(), 2);
    let unavailable = send(json!({"type":"get_directories"}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unavailable["code"], "bridge_unavailable");
    finish(rig).await;
}

#[tokio::test]
async fn native_turns_answer_without_numbered_main_commands_and_pin_the_spawn() {
    let mut rig = Rig::new("native-turns", "with-tool").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let lane = super::local_lane(&rig.tab).unwrap();
    let mut stale = lane.turn_target().await.unwrap();
    stale.spawn = stale.spawn.wrapping_add(1);
    let prompt = json!({"id":"gui-m-page-0","type":"prompt","message":"stale"});
    assert_eq!(
        stale
            .submit(0, prompt, super::COMMAND_TIMEOUT)
            .await
            .unwrap_err()
            .code,
        "sidecar_not_connected"
    );
    for (token, kind) in [(1, "prompt"), (2, "steer"), (3, "follow_up")] {
        let command = json!({"id":format!("gui-m-page-{token}"),"type":kind,"message":"hello"});
        let response = lane
            .turn_target()
            .await
            .unwrap()
            .submit(token, command.clone(), super::COMMAND_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(response["id"], command["id"]);
        assert_eq!(response["success"], true);
        assert_eq!(log(&rig).matches(&format!(r#""type":"{kind}""#)).count(), 1);
    }
    let late = json!({"id":"gui-m-page-4","type":"prompt","message":"LATE-REJECT"});
    let timed = lane
        .turn_target()
        .await
        .unwrap()
        .submit(4, late, Duration::from_millis(100))
        .await
        .unwrap_err();
    assert_eq!(timed.code, "timeout");
    let next = json!({"id":"gui-m-page-5","type":"steer","message":"after"});
    let answer = lane
        .turn_target()
        .await
        .unwrap()
        .submit(5, next, super::COMMAND_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(answer["id"], "gui-m-page-5");
    assert!(!log(&rig).contains("stale"));
    rig.drain();
    let stream = frames(&rig);
    let tools: Vec<_> = stream
        .iter()
        .filter(|frame| frame["toolCallId"] == "read-1")
        .map(|frame| frame["type"].as_str().unwrap())
        .collect();
    assert_eq!(tools, ["tool_execution_start", "tool_execution_end"]);
    assert!(stream.iter().any(|frame| frame["type"] == "message_end"
        && frame["message"]["role"] == "assistant"
        && frame["message"]["content"] == "ok"));
    assert!(rig.event("sidecar.answer").is_none());
    finish(rig).await;
}

#[tokio::test]
async fn local_commands_reach_their_omp_once_and_release_cancelled_waiters() {
    let mut rig = Rig::new("local-lane-read", "bot-check").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let lane = super::local_lane(&rig.tab).unwrap();
    let state = super::LocalCommand::stock_state;
    let read = lane
        .command(state(), super::COMMAND_TIMEOUT)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read["data"]["sessionId"], "s1");
    let page = |cmd| super::LocalCommand::from_page(&cmd).unwrap();
    let set_mode = json!({"type":"set_steering_mode", "mode":"one-at-a-time", "id":"page"});
    let response = lane
        .command(page(set_mode), super::COMMAND_TIMEOUT)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response["command"], "set_steering_mode");
    let wire_id = response["id"].as_str().unwrap();
    assert!(wire_id.starts_with("gui-"));
    let writes = log(&rig);
    assert_eq!(writes.matches(r#""type":"set_steering_mode""#).count(), 1);
    assert!(writes.contains(&format!(
        r#"{{"id":"{wire_id}","mode":"one-at-a-time","type":"set_steering_mode"}}"#
    )));

    // Hold a read after omp took it. The caller's timeout withdraws its waiter and a
    // following read gets its own response even as the earlier answer arrives.
    let gate = rig.dir.join("hold-state");
    std::fs::write(&gate, "").unwrap();
    let pending_lane = lane.clone();
    let pending =
        tokio::spawn(async move { pending_lane.command(state(), super::COMMAND_TIMEOUT).await });
    rig.until("omp holding the native read", |e| {
        e.bin.as_slice() == br#"{"type":"waiting_on_state"}"#
    })
    .await;
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    let failed = lane
        .command(
            page(json!({"type":"cycle_thinking_level"})),
            Duration::from_millis(100),
        )
        .await
        .unwrap_err();
    assert_eq!(failed.code, "timeout");
    std::fs::remove_file(gate).unwrap();
    let read = lane
        .command(page(json!({"type":"get_messages"})), super::COMMAND_TIMEOUT)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read["data"]["messages"], json!([]));
    assert_eq!(
        log(&rig)
            .matches(r#""type":"cycle_thinking_level""#)
            .count(),
        1
    );
    rig.drain();
    assert!(rig.event("sidecar.answer").is_none());
    finish(rig).await;
    assert_eq!(
        lane.command(state(), super::COMMAND_TIMEOUT)
            .await
            .unwrap_err()
            .code,
        "sidecar_disconnected"
    );
}

/// 13 Nov 2026: a coordinating session lost every `momo_*` host tool for an hour. An omp that answers the protocol
/// negotiation after the lane's deadline (it starts slowly under load) read ready with no host tools at all, because
/// the lane registered them only on an answered negotiation, and nothing sent them again until the omp restarted.
#[tokio::test]
async fn host_tools_are_registered_when_the_protocol_negotiation_times_out() {
    let mut rig = Rig::new("slow-negotiate", "slow-negotiate").await;
    // The negotiation's deadline runs out for real, in 400 ms rather than `COMMAND_TIMEOUT`'s 8 s.
    let _open = rig.open(json!({ "startsAtOnce": 0, "negotiateTimeoutMs": 400 }));
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let text = log(&rig);
    let host_tools = text
        .find("\"type\":\"set_host_tools\"")
        .expect("host tools set");
    assert!(text.contains("terminal_read"), "{text}");
    assert!(
        host_tools < text.find("\"type\":\"get_state\"").expect("get_state"),
        "{text}"
    );
    finish(rig).await;
}

#[tokio::test]
async fn an_in_core_subscriber_gets_every_event_main_gets_in_order() {
    let mut rig = Rig::new("subscribe", "ok").await;
    let mut tapped = super::subscribe(&rig.tab);
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    // The statuses main read, in its order, and the spawn among them.
    let mut statuses_tapped = Vec::new();
    let mut spawned = false;
    while statuses_tapped.last().map(String::as_str) != Some("ready") {
        let event = tapped.recv().await.expect("the lane still runs");
        spawned |= event.name == "sidecar.spawned";
        if event.name == "sidecar.status" {
            statuses_tapped.push(event.data["payload"]["status"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(statuses_tapped, statuses(&rig));
    assert!(spawned);
    finish(rig).await;
    // The lane is over: its subscription ends.
    while tapped.recv().await.is_some() {}
}

#[tokio::test]
async fn requests_that_arrive_early_are_applied_in_their_order() {
    let mut rig = Rig::new("order", "ok").await;
    // `start` (seq 2) is sent before `open` (seq 1): the core may see them in either order.
    let start = rig.post("sidecar.start", json!({ "tab": rig.tab, "seq": 2 }));
    let _open = rig.open(no_queue());
    rig.seq = 2;
    settle(start).await.unwrap();
    rig.status("ready").await;
    let starting = rig
        .seen
        .iter()
        .find(|e| e.data["payload"]["status"] == "starting")
        .unwrap();
    // The start was applied after the open: its events name seq 2.
    assert_eq!(starting.data["cmd"], 2);
    finish(rig).await;
}

#[tokio::test]
async fn a_crash_loop_restarts_three_times_then_reads_error_with_the_stderr() {
    let mut rig = Rig::new("crash", "crash").await;
    let _open = rig.open(json!({ "startsAtOnce": 0, "restartDelaysMs": [10, 10, 10] }));
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    let error = rig.status("error").await;
    let payload = &error.data["payload"];
    assert_eq!(payload["message"], "Exit code 3 — fatal: boom");
    assert_eq!(
        payload["restart"],
        json!({ "attempt": 3, "maxAttempts": 3 })
    );
    let attempts: Vec<Value> = rig
        .seen
        .iter()
        .filter(|e| e.data["payload"]["status"] == "restarting")
        .map(|e| e.data["payload"]["restart"]["attempt"].clone())
        .collect();
    assert_eq!(attempts, [1, 2, 3]);
    let reports: Vec<&Event> = rig
        .seen
        .iter()
        .filter(|e| e.name == "sidecar.failure")
        .collect();
    assert_eq!(reports.len(), 4);
    assert_eq!(reports[3].data["report"]["stderr"], json!(["fatal: boom"]));
    // A spawn that died before `ready` asked main whether its model was the cause.
    assert!(
        rig.seen
            .iter()
            .any(|e| e.name == "sidecar.exit" && e.data["booted"] == false)
    );
    finish(rig).await;
}

#[tokio::test]
async fn a_fallback_plan_respawns_on_the_default_model_outside_the_crash_budget() {
    let mut rig = Rig::new("fallback", "crash-model").await;
    rig.behaviour.lock().unwrap().plan = json!({ "fallback": "anthropic/gone" });
    let _open = rig.open(json!({ "startsAtOnce": 0, "restartDelaysMs": [10] }));
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    // The first spawn dies; the plan arms the fallback; the respawn's launch ask carries `@default`.
    rig.until("the second launch", |event| {
        event.name == "sidecar.launch" && event.data["model"] == "@default"
    })
    .await;
    // No restart was counted for the first death; the respawn dies too, and main's same plan is refused (the
    // fallback is armed already), so its death is the crash loop's first step.
    let failure = rig
        .until("the crash loop's first report", |e| {
            e.name == "sidecar.failure"
        })
        .await;
    assert_eq!(failure.data["report"]["attempt"], 1);
    assert!(
        statuses(&rig).iter().all(|s| s != "restarting") || failure.data["report"]["attempt"] == 1
    );
    finish(rig).await;
}

#[tokio::test]
async fn an_exit_of_code_zero_reads_exited_normal_shutdown() {
    let mut rig = Rig::new("exit0", "ok").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    // The answer omp wrote just before it exited is read before the exit is told, not lost to it.
    let answer = rig
        .tab_call("sidecar.command", json!({ "command": { "type": "exit0" } }))
        .await
        .unwrap();
    assert_eq!(answer["response"]["success"], true);
    let exited = rig.status("exited").await;
    assert_eq!(exited.data["payload"]["message"], "Normal shutdown");
    assert!(rig.event("sidecar.exited").is_some());
    finish(rig).await;
}

#[tokio::test]
async fn sleep_stops_the_omp_and_reads_asleep_and_a_start_wakes_it() {
    let mut rig = Rig::new("sleep", "ok").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    rig.tab_call("sidecar.sleep", json!({})).await.unwrap();
    rig.status("asleep").await;
    // `whenExited` answers once the omp that was stopped has exited.
    rig.tab_call("sidecar.whenExited", json!({})).await.unwrap();
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let mut states = statuses(&rig);
    // A start waits for the stopped omp's exit first, which reads `queued`: a second `starting` the exit's end clears.
    states.dedup();
    assert_eq!(states, ["starting", "ready", "asleep", "starting", "ready"]);
    finish(rig).await;
}

#[tokio::test]
async fn pooled_sleep_retires_only_the_ready_spawn_that_was_checked() {
    let mut rig = Rig::new("pool-sleep", "ok").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let lane = super::local_lane(&rig.tab).unwrap();
    let tab = rig.tab.clone();
    let first = rig.event("sidecar.spawned").unwrap().data["spawnId"]
        .as_u64()
        .unwrap();
    assert!(!lane.sleep_stock(&tab, rig.seq(), None).await);
    assert!(lane.sleep_stock(&tab, rig.seq(), Some(first)).await);
    rig.status("asleep").await;
    lane.restart(&tab, rig.seq(), None);
    rig.status("ready").await;
    assert!(!lane.sleep_stock(&tab, rig.seq(), Some(first)).await);
    assert!(
        lane.command(super::LocalCommand::stock_state(), super::COMMAND_TIMEOUT)
            .await
            .unwrap()
            .is_some()
    );
    finish(rig).await;
}

#[tokio::test]
async fn wake_resumes_an_asleep_tab_preserving_session_path_and_is_idempotent_while_ready() {
    let mut rig = Rig::new("wake", "ok").await;
    let exe = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    rig.behaviour.lock().unwrap().session_file = Some(exe.clone());
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;

    // Already ready: wake is a no-op returning woke = false with the live session handle.
    let noop = rig.tab_call("sidecar.wake", json!({})).await.unwrap();
    assert_eq!(noop["woke"], false);
    assert_eq!(noop["status"], "ready");
    assert_eq!(noop["sessionPath"], json!(exe));

    // Sleep stops omp cleanly while keeping sessionPath for transparent resume.
    rig.tab_call("sidecar.sleep", json!({})).await.unwrap();
    rig.status("asleep").await;
    rig.tab_call("sidecar.whenExited", json!({})).await.unwrap();

    // Wake restarts the lane transparently on its preserved session handle.
    let woke = rig.tab_call("sidecar.wake", json!({})).await.unwrap();
    assert_eq!(woke["woke"], true);
    assert_eq!(woke["status"], "starting");
    assert_eq!(woke["sessionPath"], json!(exe));
    rig.status("ready").await;
    finish(rig).await;
}

#[test]
fn tap_backpressure_drops_excess_events_for_stalled_subscriber_without_blocking() {
    let tab = "tap-backpressure-test";
    let mut rx = super::subscribe_with_capacity(tab, 2);
    let dropped_before = super::tap_dropped_count();
    for i in 0..5 {
        super::tap(tab, "sidecar.frame", &json!({ "n": i }), Some(b"{}"));
    }
    assert!(super::tap_dropped_count() >= dropped_before + 3);
    assert_eq!(rx.try_recv().unwrap().data["n"], 0);
    assert_eq!(rx.try_recv().unwrap().data["n"], 1);
    assert!(rx.try_recv().is_err());
    drop(rx);
    // Closed subscriber is pruned on the next tap without incrementing dropped count.
    let dropped_after = super::tap_dropped_count();
    super::tap(tab, "sidecar.frame", &json!({ "n": 99 }), None);
    assert_eq!(super::tap_dropped_count(), dropped_after);
    super::untap(tab);
}

/// A quiet lane sends no event that would drop them.
#[test]
fn subscribers_that_left_a_quiet_lane_go_with_the_next_one() {
    let tab = "tap-quiet-lane-test";
    for _ in 0..100 {
        drop(super::subscribe(tab));
    }
    let live = super::subscribe(tab);
    assert_eq!(super::TAPS.lock().unwrap()[tab].len(), 1);
    drop(live);
    super::untap(tab);
    assert!(!super::TAPS.lock().unwrap().contains_key(tab));
}

#[test]
fn held_frame_backpressure_sheds_progress_noise_but_keeps_critical_frames() {
    let mut held = super::lane::Held::new(1, json!({ "type": "agent_end", "messages": [] }));
    let progress = || super::frames::Frame {
        raw: vec![b'x'; 16],
        ty: Some("tool_execution_update".into()),
    };
    // Fill to the count cap with progress updates.
    for _ in 0..super::lane::HELD_FRAMES_MAX_COUNT {
        assert!(held.push(progress(), None));
    }
    // Additional progress/telemetry frames are shed under backpressure.
    assert!(!held.push(progress(), None));
    assert!(!held.push(
        super::frames::Frame {
            raw: vec![b't'; 16],
            ty: Some("token_rate".into()),
        },
        None,
    ));
    assert_eq!(held.dropped, 2);

    // Critical terminal, lifecycle, and response frames are never dropped.
    for ty in [
        "response",
        "agent_end",
        "message_end",
        "extension_ui_request",
    ] {
        assert!(held.push(
            super::frames::Frame {
                raw: vec![b'c'; 16],
                ty: Some(ty.into()),
            },
            None,
        ));
    }
    assert_eq!(held.frames.len(), super::lane::HELD_FRAMES_MAX_COUNT + 4);
}

#[tokio::test]
async fn stderr_is_stripped_of_its_colors_before_main_reads_it() {
    let mut rig = Rig::new("stderr", "ok").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let _ = rig
        .tab_call("sidecar.command", json!({ "command": { "type": "noisy" } }))
        .await
        .unwrap();
    let said = rig.until("stderr", |e| e.name == "sidecar.stderr").await;
    assert_eq!(said.data["text"], "warning: noisy");
    finish(rig).await;
}

#[tokio::test]
async fn a_new_session_and_get_state_move_the_tab_s_session_and_tell_main() {
    let mut rig = Rig::new("session", "ok").await;
    let exe = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    rig.behaviour.lock().unwrap().session_file = Some(exe.clone());
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    // The `get_state` that made the tab ready named the session: the tab is no longer new. Told before `ready`.
    let session = rig
        .event("sidecar.tabSession")
        .expect("the session was not told");
    assert_eq!(session.data["sessionPath"], json!(exe));
    assert_eq!(session.data["isNew"], false);
    let identity = rig.event("sidecar.session").unwrap();
    assert_eq!(identity.data["identity"]["sessionId"], "s1");
    // A new session inside omp: the identity is unknown and the next spawn starts a new one.
    let _ = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "new_session" } }),
        )
        .await
        .unwrap();
    rig.until("identity null", |e| {
        e.name == "sidecar.session" && e.data["identity"].is_null()
    })
    .await;
    let fresh = rig
        .until("tabSession again", |e| e.name == "sidecar.tabSession")
        .await;
    assert_eq!(fresh.data["sessionPath"], Value::Null);
    assert_eq!(fresh.data["isNew"], true);
    // A restart that names no session reopens none: the launch asks `new`; naming one reopens it (the file exists).
    rig.tab_call("sidecar.restart", json!({ "resumeSessionPath": exe }))
        .await
        .unwrap();
    rig.until("the relaunch", |e| {
        e.name == "sidecar.launch" && e.data["open"] == json!({ "session": exe })
    })
    .await;
    finish(rig).await;
}

#[tokio::test]
async fn a_rename_is_delivered_as_a_session_info_update_frame() {
    let mut rig = Rig::new("rename", "ok").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "set_session_name", "name": "  My title \u{feff}" } }),
    )
    .await
    .unwrap();
    let is_title = |e: &Event| {
        e.name == "sidecar.frame" && e.bin.starts_with(br#"{"type":"session_info_update""#)
    };
    let update = rig.until("the frame", is_title).await;
    let frame: Value = serde_json::from_slice(&update.bin).unwrap();
    assert_eq!(frame["title"], "My title");
    // The identity was unknown from then on.
    rig.drain();
    assert!(
        rig.seen
            .iter()
            .any(|e| e.name == "sidecar.session" && e.data["identity"].is_null())
    );
    // The desktop and a paired device reach stock through LocalCommand,
    // which builds its pending command separately from sidecar.command.
    let lane = super::local_lane(&rig.tab).unwrap();
    lane.rename_session("work.jsonl", "  Desktop title  ")
        .await
        .unwrap();
    let update = rig.until("desktop rename", is_title).await;
    let frame: Value = serde_json::from_slice(&update.bin).unwrap();
    assert_eq!(frame["title"], "Desktop title");
    finish(rig).await;
}

/// A page's read right behind a title change (#996): the identity is unknown then, and nobody but the lane can ask
/// for it again. The older page behind a scroll and a queue edit come with no `get_state` beside them.
#[tokio::test]
async fn page_commands_behind_a_rename_wait_for_the_session_to_be_named() {
    let mut rig = Rig::new("page-behind-rename", "page-gui+bridge").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let lane = super::local_lane(&rig.tab).unwrap();
    let send = |request: Value| {
        lane.command(
            super::LocalCommand::from_page(&request).unwrap(),
            super::COMMAND_TIMEOUT,
        )
    };
    let page = || json!({"type":"get_transcript_page","fromEnd":true,"limit":1});
    for name in ["Renamed", "Renamed again"] {
        rig.tab_call(
            "sidecar.command",
            json!({"command":{"type":"set_session_name","name":name}}),
        )
        .await
        .unwrap();
        let before = log(&rig).len();
        // The split pane's first read, twice at once, and a queue pop.
        let (first, second, popped) =
            tokio::join!(send(page()), send(page()), send(json!({"type":"dequeue"})));
        for answer in [first, second] {
            let answer = answer.unwrap().expect("the page read was declined");
            assert_eq!(answer["data"]["totalMessages"], 2, "{answer}");
        }
        let popped = popped.unwrap().expect("the queue command was declined");
        assert_eq!(popped["success"], true, "{popped}");
        // The bridge is read only once stock has named the session, never on the unknown one.
        let log = log(&rig)[before..].to_owned();
        let named = log.find("\"get_state\"").expect("nobody asked");
        let read = log.find("bridge sessions.transcript").unwrap();
        assert!(named < read, "{log}");
        assert_eq!(log.matches("\"get_state\"").count(), 1, "{log}");
    }
    finish(rig).await;
}

/// What a page sends while the session has no name: every way to change the queue, and a transcript read.
fn held_commands() -> [Value; 5] {
    [
        json!({"type":"dequeue"}),
        json!({"type":"queue_clear"}),
        json!({"type":"queue_take_held"}),
        json!({"type":"queue_hold","lane":"steering","text":"mine","token":"t"}),
        json!({"type":"get_transcript_page","fromEnd":true,"limit":1}),
    ]
}

async fn send_page(lane: &super::LocalLane, request: Value) -> super::LocalResult {
    lane.command(
        super::LocalCommand::from_page(&request).unwrap(),
        super::COMMAND_TIMEOUT,
    )
    .await
}

/// A tab on `s1` whose omp moves to `s2` on a session change; each session has messages kept from an earlier omp.
async fn two_sessions(name: &str) -> (Rig, super::LocalLane) {
    let mut rig = Rig::new(name, "switch-queue").await;
    let file = rig.dir.join("held-queue.json");
    let kept = ["s1", "s2"].map(|session| {
        json!({"session":session_file(&rig.dir, session),"owner":format!("gone-{session}"),
            "steering":[format!("kept for {session}")],"followUp":[],"at":crate::clock::wall_ms(),"until":0})
    });
    std::fs::write(&file, json!(kept).to_string()).unwrap();
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["heldQueueFile"] = json!(file.to_string_lossy());
    params["sessionPath"] = json!(session_file(&rig.dir, "s1"));
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let lane = super::local_lane(&rig.tab).unwrap();
    (rig, lane)
}

async fn change(rig: &mut Rig, command: Value) {
    rig.tab_call("sidecar.command", json!({ "command": command }))
        .await
        .unwrap();
}

/// Sends `held_commands` while omp cannot name its session, runs `meanwhile`, then lets omp answer.
async fn held_while<T>(
    rig: &mut Rig,
    lane: &super::LocalLane,
    meanwhile: Option<Value>,
    then: impl FnOnce(Vec<super::LocalResult>) -> T,
) -> T {
    let mut held = Box::pin(futures_util::future::join_all(
        held_commands().map(|request| send_page(lane, request)),
    ));
    // The first poll sends them all; the lane answers `local_spawn` only behind them.
    tokio::select! {
        biased;
        _ = &mut held => panic!("answered before omp named the session"),
        spawn = lane.local_spawn() => assert!(spawn.is_some()),
    }
    if let Some(command) = meanwhile {
        rig.until("omp holding the lane's own get_state", |e| {
            e.bin.as_slice() == br#"{"type":"waiting_on_state"}"#
        })
        .await;
        let seq = rig.seq();
        let _changing = rig.post(
            "sidecar.command",
            json!({"tab":rig.tab,"seq":seq,"command":command}),
        );
        rig.tab_call("sidecar.barrier", json!({})).await.unwrap();
    }
    std::fs::remove_file(rig.dir.join("hold-state")).unwrap();
    then(held.await)
}

/// None of them ran, and the other session's queues are as they were.
async fn untouched_after_a_switch(mut rig: Rig, lane: super::LocalLane, meanwhile: Option<Value>) {
    let before = log(&rig).len();
    held_while(&mut rig, &lane, meanwhile, |answers| {
        for (request, answer) in held_commands().iter().zip(answers) {
            assert_eq!(answer.unwrap(), None, "{request} ran on another session");
        }
    })
    .await;
    let queue = send_page(&lane, json!({"type":"get_queue"})).await;
    let queue = queue.unwrap().expect("the session has its name")["data"].take();
    let texts = |lane: &str| {
        let chips = queue[lane].as_array().unwrap().iter();
        chips.map(|chip| chip["text"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(texts("steering"), ["theirs", "edit"]);
    assert_eq!(texts("followUp"), ["their next", "last"]);
    let kept = send_page(&lane, json!({"type":"queue_take_held"})).await;
    assert_eq!(
        kept.unwrap().unwrap()["data"],
        json!({"steering":[{"text":"kept for s2"}],"followUp":[]})
    );
    let log = log(&rig)[before..].to_owned();
    assert!(!log.contains("queued_message"), "{log}");
    finish(rig).await;
}

fn hold(rig: &Rig) {
    std::fs::write(rig.dir.join("hold-state"), "").unwrap();
}

#[tokio::test]
async fn a_page_command_behind_a_session_switch_is_declined() {
    let (mut rig, lane) = two_sessions("held-after-switch").await;
    hold(&rig);
    change(&mut rig, json!({"type":"new_session"})).await;
    untouched_after_a_switch(rig, lane, None).await;
}

#[tokio::test]
async fn a_page_command_held_by_a_rename_is_declined_once_the_session_switches() {
    let (mut rig, lane) = two_sessions("held-then-switch").await;
    change(&mut rig, json!({"type":"set_session_name","name":"New"})).await;
    hold(&rig);
    untouched_after_a_switch(rig, lane, Some(json!({"type":"new_session"}))).await;
}

#[tokio::test]
async fn a_rename_beside_a_session_switch_counts_as_the_switch() {
    let (mut rig, lane) = two_sessions("rename-and-switch").await;
    change(&mut rig, json!({"type":"set_session_name","name":"New"})).await;
    hold(&rig);
    change(&mut rig, json!({"type":"new_session"})).await;
    untouched_after_a_switch(rig, lane, None).await;
}

/// The session stays the same one: a title change alone, or one beside a session change an extension cancels.
#[tokio::test]
async fn a_page_command_held_by_a_rename_runs_on_the_same_session() {
    for (name, meanwhile) in [
        ("held-rename", None),
        (
            "held-cancelled-switch",
            Some(json!({"type":"switch_session","sessionPath":"/CANCEL/other.jsonl"})),
        ),
    ] {
        let (mut rig, lane) = two_sessions(name).await;
        change(&mut rig, json!({"type":"set_session_name","name":"New"})).await;
        hold(&rig);
        held_while(&mut rig, &lane, meanwhile, |answers| {
            let data: Vec<Value> = answers
                .into_iter()
                .map(|answer| answer.unwrap().expect("declined on its own session"))
                .collect();
            assert_eq!(data[0]["data"], json!({"messages":[{"text":"edit"}]}));
            assert_eq!(data[1]["success"], true, "{}", data[1]);
            assert_eq!(
                data[2]["data"],
                json!({"steering":[{"text":"kept for s1"}],"followUp":[]})
            );
            assert_eq!(data[3]["data"], json!({"held":true}));
            // It reached the bridge step; this omp serves none.
            assert_eq!(data[4]["code"], "bridge_unavailable");
        })
        .await;
        finish(rig).await;
    }
}

#[tokio::test]
async fn an_agent_end_waits_for_its_entry_ids_over_the_bridge_and_delivers_the_run_complete() {
    let mut rig = Rig::new("held", "ok+bridge").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    let state = rig
        .until("bridge state", |e| e.name == "sidecar.bridgeState")
        .await;
    assert_eq!(state.data["connected"], true);
    rig.status("ready").await;
    let answer = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "prompt", "message": "hi" }, "timeoutMs": 20_000 }),
        )
        .await
        .unwrap();
    assert_eq!(answer["response"]["success"], true);
    // The answer came after every frame omp sent before it: nothing is held when the barrier answers.
    rig.tab_call("sidecar.barrier", json!({})).await.unwrap();
    rig.until("prompt_result", |e| {
        e.name == "sidecar.frame" && String::from_utf8_lossy(&e.bin).contains("prompt_result")
    })
    .await;
    let delivered = frames(&rig);
    let types: Vec<&str> = delivered
        .iter()
        .map(|f| f["type"].as_str().unwrap_or(""))
        .collect();
    // The `agent_end` left before the frames behind it, `prompt_result` among them.
    let end = types.iter().position(|t| *t == "agent_end").unwrap();
    assert!(
        types.iter().position(|t| *t == "prompt_result").unwrap() > end,
        "{types:?}"
    );
    let messages = delivered[end]["messages"].as_array().unwrap();
    // Both messages of the run, with the ids the bridge attached; stock's frame had only the last.
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["entryId"], "e0");
    assert_eq!(messages[1]["entryId"], "e1");
    assert!(log(&rig).contains("bridge sessions.attach_entry_ids"));
    // A request to the bridge goes through the lane.
    let result = rig
        .tab_call(
            "sidecar.bridge",
            json!({ "method": "ping", "timeoutMs": 5000 }),
        )
        .await
        .unwrap();
    assert!(result.get("result").is_none_or(Value::is_null), "{result}");
    finish(rig).await;
}

#[tokio::test]
async fn the_start_gate_runs_between_ready_and_the_ready_status_and_may_move_the_tab() {
    let mut rig = Rig::new("gate", "ok+bridge").await;
    rig.behaviour.lock().unwrap().gate_cwd = Some(rig.dir.to_string_lossy().into_owned());
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.gate", json!({})).await.unwrap();
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.until("the gate ask", |e| e.name == "sidecar.gateAsk")
        .await;
    // The gate answered a folder: the tab restarts in it as a new session; the gate runs once.
    rig.behaviour.lock().unwrap().gate_cwd = None;
    rig.status("ready").await;
    let names = rig.names();
    let ask = names.iter().position(|n| n == "sidecar.gateAsk").unwrap();
    let ready = names.iter().position(|n| n == "status:\"ready\"").unwrap();
    assert!(ready > ask, "{names:?}");
    let launches = rig
        .seen
        .iter()
        .filter(|e| e.name == "sidecar.launch")
        .count();
    assert_eq!(launches, 2, "{names:?}");
    assert_eq!(
        rig.seen
            .iter()
            .filter(|e| e.name == "sidecar.gateAsk")
            .count(),
        1
    );
    finish(rig).await;
}

#[tokio::test]
async fn a_late_answer_to_a_cancelled_command_is_delivered_as_a_frame() {
    let mut rig = Rig::new("late", "ok").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let seq = rig.seq();
    let id = rig.next.fetch_add(1, Ordering::SeqCst);
    let (reply, answer) = oneshot::channel();
    rig.replies.lock().unwrap().insert(id, reply);
    let params = json!({ "tab": rig.tab, "seq": seq, "command": { "type": "slow_echo" } });
    let line = format!(
        "{}\n{}\n",
        json!({ "id": id, "method": "sidecar.command", "params": params }),
        json!({ "cancel": id })
    );
    rig.writer.send(line.into_bytes()).unwrap();
    let cancelled = answer.await.unwrap();
    assert_eq!(cancelled["error"]["code"], "cancelled");
    let late = rig
        .until("the late response", |e| {
            e.name == "sidecar.frame" && String::from_utf8_lossy(&e.bin).contains("\"slow\":true")
        })
        .await;
    assert_eq!(
        serde_json::from_slice::<Value>(&late.bin).unwrap()["type"],
        "response"
    );
    finish(rig).await;
}

#[tokio::test]
async fn a_command_with_no_omp_running_is_refused_as_disconnected() {
    let mut rig = Rig::new("none", "ok").await;
    let _open = rig.open(no_queue());
    let refused = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "get_state" } }),
        )
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "sidecar_disconnected");
    assert_eq!(refused["message"], "Sidecar disconnected");
    let bridge = rig
        .tab_call("sidecar.bridge", json!({ "method": "x" }))
        .await
        .unwrap_err();
    assert_eq!(bridge["code"], "bridge_disconnected");
    assert_eq!(bridge["message"], "gui-bridge not connected");
    let unjudged = rig
        .tab_call(
            "sidecar.guiBridge",
            json!({"spawnId": 1, "command": "judge_preview_check"}),
        )
        .await
        .unwrap();
    assert_eq!(unjudged["result"], json!({"judged":false, "problem":null}));
    finish(rig).await;
}

#[tokio::test]
async fn a_waiting_omp_resolution_reads_waiting_and_an_owned_session_reads_error_then_starts_when_freed()
 {
    let mut rig = Rig::new("resolve", "ok").await;
    rig.behaviour.lock().unwrap().resolve = "waiting".into();
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    let waiting = rig.status("waiting").await;
    assert_eq!(waiting.data["payload"]["message"], "no omp");
    // The session is held by another omp: error with `sessionHeld`; the wait ends when main says it is free.
    rig.behaviour.lock().unwrap().resolve = "owned".into();
    let path = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    rig.tab_call("sidecar.restart", json!({ "resumeSessionPath": path }))
        .await
        .unwrap();
    let held = rig.status("error").await;
    assert_eq!(held.data["payload"]["sessionHeld"], true);
    rig.behaviour.lock().unwrap().resolve = "ok".into();
    rig.status("ready").await;
    finish(rig).await;
}

#[tokio::test]
async fn disposing_ends_the_omp_through_its_stdin_and_answers_the_open_request_after_its_exit() {
    let mut rig = Rig::new("dispose", "ok").await;
    let open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    rig.tab_call("sidecar.dispose", json!({ "stdinGraceMs": 10_000 }))
        .await
        .unwrap();
    rig.until("disposed", |e| e.name == "sidecar.disposed")
        .await;
    assert_eq!(settle(open).await.unwrap(), json!({}));
    // A tab that is gone answers what is left of its requests the way a tab with no omp does.
    let refused = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "get_state" } }),
        )
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "sidecar_disconnected");
    rig.tab_call("sidecar.whenExited", json!({})).await.unwrap();
    // Disposed: the omp's exit reports nothing.
    rig.drain();
    assert!(
        statuses(&rig)
            .iter()
            .all(|s| s != "exited" && s != "restarting")
    );
    let _ = std::fs::remove_dir_all(&rig.dir);
}

#[tokio::test]
async fn shutdown_finishes_on_inbox_close_and_keeps_any_reply() {
    use super::{Msg, TABS, Tab, stop_lanes};
    use futures_util::FutureExt;
    use momo_base::relock::Relock;

    // Keep the global sidecar.stopAll in the quit test out of this lane.
    let _turn = TURNS.lock().await;
    for answered in [false, true] {
        let id = "closing-with-shutdown-queued";
        let (inbox, mut messages) = mpsc::unbounded_channel();
        TABS.relock().live.insert(
            id.into(),
            Tab {
                inbox: Some(inbox.clone()),
                ..Default::default()
            },
        );
        let mut stop = std::pin::pin!(stop_lanes(
            |tab| tab.inbox.as_ref().is_some_and(|tx| tx.same_channel(&inbox)),
            Msg::Shutdown,
            Duration::ZERO,
        ));
        let first = stop.as_mut().now_or_never();
        TABS.relock().live.remove(id);
        assert_eq!(first, None);
        assert_eq!(messages.len(), 1);
        // Either the lane replied just before closing, or the request arrived after
        // its final drain. In the latter case leave the reply sender in the queue.
        if answered {
            let Msg::Shutdown(reply) = messages.try_recv().unwrap() else {
                panic!("expected shutdown");
            };
            assert!(
                reply
                    .send(super::lane::Stopped {
                        told: 1,
                        done: vec![]
                    })
                    .is_ok()
            );
        }
        messages.close();
        assert_eq!(stop.as_mut().now_or_never(), Some(u32::from(answered)));
    }
}

#[tokio::test]
async fn the_quit_stops_every_omp_tells_how_many_and_nothing_starts_again() {
    let mut rig = Rig::new("quit", "ok").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let told = rig
        .call("sidecar.stopAll", json!({ "boundMs": 20_000 }))
        .await
        .unwrap();
    assert!(told["told"].as_u64().unwrap() >= 1, "{told}");
    rig.tab_call("sidecar.whenExited", json!({})).await.unwrap();
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    rig.drain();
    assert_eq!(
        rig.seen
            .iter()
            .filter(|e| e.name == "sidecar.launch")
            .count(),
        1
    );
    finish(rig).await;
}

#[tokio::test]
async fn the_start_queue_holds_a_start_back_and_the_tab_reads_queued() {
    let mut rig = Rig::new("queued", "ok").await;
    let _open = rig.open(json!({ "startsAtOnce": 8, "startSlotCapMs": 60_000 }));
    rig.call("sidecar.holdStarts", json!({ "hold": true }))
        .await
        .unwrap();
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    let queued = rig
        .until("queued", |e| e.data["payload"]["queued"] == true)
        .await;
    assert_eq!(queued.data["payload"]["status"], "starting");
    rig.call("sidecar.holdStarts", json!({ "hold": false }))
        .await
        .unwrap();
    rig.status("ready").await;
    // The place was given back at the first answer; the tab no longer reads queued.
    let ready = rig.seen.last().unwrap();
    assert!(ready.data["payload"].get("queued").is_none());
    finish(rig).await;
}

#[tokio::test]
async fn four_tabs_start_through_a_queue_of_two_and_all_read_ready() {
    let mut rig = Rig::new("many", "ok").await;
    let tabs = ["many-a", "many-b", "many-c", "many-d"];
    let mut opens = Vec::new();
    for tab in tabs {
        rig.tab = tab.into();
        rig.seq = 0;
        opens.push(rig.open(json!({ "startsAtOnce": 2, "startSlotCapMs": 60_000 })));
        rig.tab_call("sidecar.start", json!({})).await.unwrap();
    }
    let mut ready = std::collections::HashSet::new();
    while ready.len() < tabs.len() {
        let event = rig
            .until("every tab ready", |e| {
                e.name == "sidecar.status" && e.data["payload"]["status"] == "ready"
            })
            .await;
        ready.insert(event.data["tab"].as_str().unwrap().to_owned());
    }
    // At most two were starting at once: every later start waited, and read `queued` while it did.
    assert!(
        rig.seen.iter().any(|e| e.data["payload"]["queued"] == true),
        "{:?}",
        rig.names()
    );
    for (at, tab) in tabs.iter().enumerate() {
        rig.tab = (*tab).into();
        rig.seq = 2;
        let _ = rig.tab_call("sidecar.dispose", json!({})).await;
        let _ = at;
    }
    for open in opens {
        assert_eq!(settle(open).await.unwrap(), json!({}));
    }
    let _ = std::fs::remove_dir_all(&rig.dir);
}

#[tokio::test]
async fn the_end_of_the_cores_input_stops_the_omps() {
    let mut rig = Rig::new("closeall", "ok").await;
    let open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    // Main's `stop()` ends the core's stdin: the core stops what it runs and answers the open request.
    rig.writer.send(Vec::new()).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(20), &mut rig.server)
        .await
        .expect("the core did not end with its input");
    ended.unwrap().unwrap();
    assert_eq!(settle(open).await.unwrap(), json!({}));
    // On Windows omp is asked to stop by its stdin's end, and saw it; POSIX asks with SIGTERM, which ends the
    // stand-in before it reads anything more (the open's answer above says it exited).
    if cfg!(windows) {
        assert!(log(&rig).contains("eof"), "{}", log(&rig));
    }
    let _ = std::fs::remove_dir_all(&rig.dir);
}

#[tokio::test]
async fn main_and_subscribers_get_a_messages_later_updates_reduced_and_a_restarted_omps_first_whole()
 {
    let mut rig = Rig::new("slim", "ok").await;
    let mut tapped = super::subscribe(&rig.tab);
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let stream = json!({ "command": { "type": "stream" } });
    rig.tab_call("sidecar.command", stream.clone())
        .await
        .unwrap();
    rig.drain();
    let updates = |rig: &Rig| -> Vec<Value> {
        frames(rig)
            .into_iter()
            .filter(|f| f["type"] == "message_update")
            .collect()
    };
    let first = updates(&rig);
    assert_eq!(first.len(), 2);
    assert_eq!(first[0]["message"]["content"][0]["text"], "a");
    assert_eq!(
        first[1],
        json!({
            "type": "message_update",
            "message": { "role": "assistant", "timestamp": 9 },
            "assistantMessageEvent": { "type": "text_delta", "contentIndex": 0, "delta": "b" },
        })
    );
    // A restart tears the omp down: the same message's next update goes whole, as main's decoder starts over too.
    rig.tab_call("sidecar.restart", json!({})).await.unwrap();
    rig.status("ready").await;
    rig.tab_call("sidecar.command", stream).await.unwrap();
    rig.drain();
    let again = updates(&rig);
    assert_eq!(again.len(), 4);
    assert_eq!(again[2]["message"]["content"][0]["text"], "a");
    assert!(again[3]["message"].get("content").is_none());
    // An in-core subscriber reads the very bytes main read.
    let mut tapped_updates = Vec::new();
    while let Ok(event) = tapped.try_recv() {
        if event.name == "sidecar.frame"
            && let Some(bin) = event.bin
        {
            let frame: Value = serde_json::from_slice(&bin).unwrap();
            if frame["type"] == "message_update" {
                tapped_updates.push(frame);
            }
        }
    }
    assert_eq!(tapped_updates, again);
    finish(rig).await;
}

#[tokio::test]
async fn queue_commands_retain_chip_ids_and_leave_stock_commands_raw() {
    let mut rig = Rig::new("queue-stock", "queue").await;
    let _open = rig.open(no_queue());
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let spawn = rig.spawn_id();
    let get = json!({"type":"get_queue"});
    let original = rig.queue(spawn, false, get.clone()).await.unwrap();
    let repeats = &original["steering"].as_array().unwrap()[..2];
    let edit = &repeats[1];
    let image = &original["followUp"][0];
    assert!(edit["id"].is_string());
    assert_eq!(repeats[0]["text"], "repeat");
    assert_eq!(repeats[1]["text"], "repeat");
    assert_ne!(repeats[0]["id"], repeats[1]["id"]);
    assert_eq!(edit["editable"], true);
    assert_eq!(image["editable"], false);
    assert!(edit["timestamp"].is_u64());
    let raw = rig
        .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    assert_eq!(
        raw["response"]["data"]["queuedMessages"],
        json!({"steering":["repeat","repeat","edit"],"followUp":["[Image]","last"]})
    );
    let raw_dequeue = rig
        .tab_call("sidecar.command", json!({"command":{"type":"dequeue"}}))
        .await
        .unwrap();
    assert_eq!(raw_dequeue["response"]["command"], "dequeue");
    assert_eq!(raw_dequeue["response"]["data"], json!({}));
    assert!(
        rig.queue(spawn, false, json!({"type":"exit0"}))
            .await
            .is_err()
    );
    assert!(
        rig.queue(spawn, true, json!({"type":"dequeue"}))
            .await
            .is_err()
    );
    for (command, code) in [
        (
            json!({"type":"queue_edit","queueId":image["id"],"text":"x"}),
            "not_editable",
        ),
        (
            json!({"type":"queue_move","queueId":edit["id"],"toIndex":0}),
            "unsupported",
        ),
        (json!({"type":"queue_clear","lane":"all"}), "queue_error"),
        (
            json!({"type":"queue_remove","queueId":"missing"}),
            "queue_error",
        ),
    ] {
        assert_eq!(
            rig.queue(spawn, false, command).await.unwrap_err()["code"],
            code
        );
    }
    let edit_id = &edit["id"];
    let image_id = &image["id"];
    let mut edited = edit.clone();
    edited["text"] = json!("changed");
    for (command, expected) in [
        (
            json!({"type":"queue_edit","queueId":edit_id,"text":"changed"}),
            json!({"updated":true}),
        ),
        (
            json!({"type":"queue_move","queueId":edit_id,"toLane":"followUp","toIndex":0}),
            json!({"lane":"followUp","index":2}),
        ),
        (
            json!({"type":"queue_move","queueId":image_id,"toLane":"steering","toIndex":0}),
            json!({"lane":"steering","index":2}),
        ),
    ] {
        assert_eq!(rig.queue(spawn, false, command).await.unwrap(), expected);
    }
    let moved = rig.queue(spawn, false, get.clone()).await.unwrap();
    assert_eq!(
        moved["steering"],
        json!([repeats[0], original["steering"][2], image])
    );
    assert_eq!(moved["followUp"], json!([original["followUp"][1], edited]));
    rig.drain();
    assert!(
        frames(&rig)
            .iter()
            .any(|frame| { frame["type"] == "queue_update" && frame["steering"][2] == edited }),
        "the edit must retain the id in the emitted frame too"
    );
    for (command, expected) in [
        (
            json!({"type":"queue_remove","queueId":image_id}),
            json!({"removed":true}),
        ),
        (
            json!({"type":"dequeue"}),
            json!({"messages":[{"text":"edit"}]}),
        ),
        (
            json!({"type":"queue_clear","lane":"steering"}),
            json!({"removed":1}),
        ),
        (
            json!({"type":"dequeue"}),
            json!({"messages":[{"text":"changed"}]}),
        ),
        (json!({"type":"queue_clear"}), json!({"removed":1})),
        (json!({"type":"dequeue"}), json!({"messages":[]})),
        (get, json!({"steering":[],"followUp":[]})),
    ] {
        assert_eq!(rig.queue(spawn, false, command).await.unwrap(), expected);
    }
    finish(rig).await;
}

#[tokio::test]
async fn queue_projection_follows_agent_end_through_cleanup_and_stops_at_restart() {
    let mut rig = Rig::new("queue-held", "queue+bridge").await;
    let mut subscriber = super::subscribe(&rig.tab);
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["entryIdTimeoutMs"] = json!(120_000);
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let spawn = rig.spawn_id();
    let get = json!({"type":"get_queue"});
    let original = rig.queue(spawn, true, get.clone()).await.unwrap();
    let dequeued = rig
        .queue(spawn, true, json!({"type":"dequeue"}))
        .await
        .unwrap();
    assert_eq!(
        dequeued,
        json!({"messages":[{"text":"with attachment","images":[
            {"type":"image","mimeType":"image/png","data":"YWJj"}
        ]}]})
    );
    for tag in ["complete", "hold"] {
        rig.tab_call(
            "sidecar.bridge",
            json!({"spawnId":spawn,"method":"fixture.queueTail","params":{"tag":tag}}),
        )
        .await
        .unwrap();
        if tag == "hold" {
            // The bridge read the entry-id request after writing the tail. Its private touch bypasses the hold.
            let before = rig.seen.len();
            rig.until("held entry ids", |event| {
                event.data["desktopSpawnId"] == spawn
            })
            .await;
            assert!(!rig.seen[before..].iter().any(|event| {
                event.name == "sidecar.frame"
                    && serde_json::from_slice::<Value>(&event.bin).is_ok_and(|frame| {
                        frame["type"] == "queue_update" || frame["type"] == "agent_end"
                    })
            }));
            rig.tab_call("sidecar.restart", json!({})).await.unwrap();
        }
        rig.until("malformed tail", |event| {
            event.name == "sidecar.frame"
                && serde_json::from_slice::<Value>(&event.bin)
                    .is_ok_and(|frame| frame["tag"] == tag && frame["steering"][1] == 2)
        })
        .await;
        let delivered = frames(&rig);
        let tail = &delivered[delivered.len() - 3..];
        assert_eq!(tail[0]["type"], "agent_end");
        assert_eq!(tail[0]["messages"][0]["content"], tag);
        assert_eq!(
            tail[0]["messages"][0]["entryId"].as_str(),
            (tag == "complete").then_some("e0")
        );
        assert_eq!(
            tail[1],
            json!({"type":"queue_update","steering":[original["steering"][0],original["steering"][1]],"followUp":[],"tag":tag})
        );
        assert_eq!(
            tail[2],
            json!({"type":"queue_update","steering":["repeat",2],"followUp":[],"tag":tag})
        );
    }
    rig.status("ready").await;
    let replacement = rig.spawn_id();
    assert_ne!(replacement, spawn);
    let refused = rig
        .queue(spawn, true, json!({"type":"queue_clear"}))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "sidecar_disconnected");
    let fresh = rig.queue(replacement, true, get).await.unwrap();
    assert_eq!(fresh["steering"][0]["text"], "repeat");
    assert_ne!(fresh["steering"][0]["id"], original["steering"][0]["id"]);
    let stale_id = json!({"type":"queue_remove","queueId":original["steering"][0]["id"]});
    assert_eq!(
        rig.queue(replacement, true, stale_id).await.unwrap_err()["code"],
        "queue_error"
    );

    let main: Vec<_> = rig
        .seen
        .iter()
        .filter(|event| event.name == "sidecar.frame")
        .map(|event| &event.bin)
        .collect();
    let mut tapped = Vec::new();
    while let Ok(event) = subscriber.try_recv() {
        if event.name == "sidecar.frame" {
            tapped.push(event.bin.unwrap());
        }
    }
    assert_eq!(main.len(), tapped.len());
    for (wire, tap) in main.into_iter().zip(tapped) {
        assert_eq!(wire.as_slice(), tap.as_ref());
    }
    let without_bridge = rig
        .queue(replacement, false, json!({"type":"dequeue"}))
        .await
        .unwrap();
    assert_eq!(without_bridge, json!({"messages":[{"text":"edit"}]}));
    finish(rig).await;
}

#[tokio::test]
async fn the_persons_queue_outlives_its_omp_and_is_offered_once() {
    let mut rig = Rig::new("held-queue", "queue").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["heldQueueFile"] = json!(rig.dir.join("held-queue.json").to_string_lossy());
    params["sessionPath"] = json!(rig.dir.join("s.jsonl").to_string_lossy());
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let take = json!({"type":"queue_take_held"});
    let nothing = json!({"steering":[],"followUp":[]});
    rig.tab_call(
        "sidecar.command",
        json!({"command":{"type":"steer","message":"keep me"}}),
    )
    .await
    .unwrap();
    // The omp lives: its queue is stock's, nothing is offered.
    let spawn = rig.spawn_id();
    assert_eq!(
        rig.queue(spawn, false, take.clone()).await.unwrap(),
        nothing
    );
    // The omp goes with messages queued (what it says while it stops changes nothing); the next one is offered them.
    rig.tab_call("sidecar.kill", json!({})).await.unwrap();
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let next = rig.spawn_id();
    assert_ne!(next, spawn);
    assert_eq!(
        rig.queue(next, false, take.clone()).await.unwrap(),
        json!({
            "steering":[{"text":"repeat"},{"text":"repeat"},{"text":"edit"},{"text":"keep me"}],
            "followUp":[{"text":"last"}],
        })
    );
    // Once: another window's take finds nothing.
    assert_eq!(rig.queue(next, false, take).await.unwrap(), nothing);
    finish(rig).await;
}

#[tokio::test]
async fn when_exited_racing_dispose_confirms_exit_for_direct_tabs() {
    for round in 0..10 {
        let mut rig = Rig::new(&format!("dispose-race-{round}"), "ok").await;
        let open = rig.open(no_queue());
        rig.tab_call("sidecar.start", json!({})).await.unwrap();
        rig.status("ready").await;
        // Fire `dispose` and `whenExited` back to back, as `SidecarManager.dispose()` + `whenExited()` do:
        // even if `Msg::AllExited` finishes the lane before `Command::WhenExited` is read from `inbox`,
        // `whenExited` must succeed and never report `wsl_stop_unknown`.
        let dispose_seq = rig.seq();
        let exited_seq = rig.seq();
        let dispose = rig.post(
            "sidecar.dispose",
            json!({ "tab": rig.tab, "seq": dispose_seq }),
        );
        let exited = rig.post(
            "sidecar.whenExited",
            json!({ "tab": rig.tab, "seq": exited_seq }),
        );
        assert_eq!(settle(dispose).await.unwrap(), json!({}));
        assert_eq!(settle(exited).await.unwrap(), json!({}));
        assert_eq!(settle(open).await.unwrap(), json!({}));
        let _ = std::fs::remove_dir_all(&rig.dir);
    }
}

#[tokio::test]
async fn zero_accounts_lane_refuses_to_auto_spawn_stock_omp() {
    let profile = tempfile::tempdir().unwrap();
    let _empty_reg = crate::accounts::registry_for_dir(profile.path());

    let mut rig = Rig::new("zero-acct-lane", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["accountsDir"] = json!(profile.path().to_string_lossy());
    let _open = rig.post("sidecar.open", params);

    // Starting an unbound lane when 0 accounts exist MUST NOT resolve/spawn stock OMP;
    // it emits `error` with `needs_account` metadata immediately.
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    let event = rig.status("error").await;
    let payload = &event.data["payload"];
    assert_eq!(payload["code"], "needs_account");
    assert_eq!(payload["needsAccount"], true);
    assert_eq!(payload["failure"]["code"], "needs_account");
    assert!(
        !rig.seen
            .iter()
            .any(|e| e.name == "sidecar.spawned" || e.name == "sidecar.resolve"),
        "0-account lane must never resolve or spawn stock OMP; saw {:?}",
        rig.names()
    );

    finish(rig).await;
}

#[tokio::test]
async fn isolated_omp_account_injects_agent_dirs_and_same_account_set_model_does_not_restart() {
    let profile = tempfile::tempdir().unwrap();
    let reg = crate::accounts::registry_for_dir(profile.path());
    let omp_acct = reg
        .add_omp(crate::accounts::AddOmpRequest {
            label: "Isolated OMP".into(),
            mode: crate::accounts::OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    let resolved = reg.resolve_session(&omp_acct.id).unwrap();
    // The test executable only implements rpc-ui. Register every gated provider (both AWS ones and
    // Apple's on-device model) to use stock's own settings.
    std::fs::write(
        std::path::Path::new(&resolved.isolated_env["OMP_AGENT_DIR"]).join("models.yml"),
        "providers:\n  amazon-bedrock: {}\n  bedrock-mantle: {}\n  apple: {}\n",
    )
    .unwrap();

    let mut rig = Rig::new("iso-omp-lane", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["accountsDir"] = json!(profile.path().to_string_lossy());
    params["accountId"] = json!(omp_acct.id);
    params["isolatedEnv"] = json!(resolved.isolated_env);
    let _open = rig.post("sidecar.open", params);

    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let first_spawn = rig.spawn_id();

    // Same OMP account selection with a new model + sub_provider MUST NOT restart the OMP child!
    super::set_tab_selection(
        &rig.tab,
        omp_acct.id.clone(),
        crate::agent::BackendId::Omp,
        "claude-opus-4-6".into(),
        Some("anthropic".into()),
        resolved.isolated_env.clone(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(rig.spawn_id(), first_spawn);

    // Item 9: Stock OMP `set_model` rejection MUST propagate as an error (never `Ok(())`)!
    let rejected = super::set_tab_selection(
        &rig.tab,
        omp_acct.id.clone(),
        crate::agent::BackendId::Omp,
        "reject-me".into(),
        Some("anthropic".into()),
        resolved.isolated_env.clone(),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(rejected.code, "set_model_failed");
    assert!(rejected.message.contains("model not available"));

    // Item 6: IPC caller invoking `tabs:set-selection` while tabs port is disconnected MUST fail
    // closed with `tabs_disconnected` instead of bypassing window ownership / pool validation!
    let ipc_ctx = crate::ipc::IpcContext {
        caller: crate::ipc::Caller {
            key: "w1".into(),
            window: Some(1),
            native_window: None,
            conn_id: None,
            device_id: None,
            schedule_reservation_id: None,
        },
        user_data: Some(profile.path().to_path_buf()),
    };
    let disconnected_res = crate::accounts::ipc::apply_tab_selection(
        &reg,
        Some(ipc_ctx),
        crate::accounts::SetTabSelectionRequest {
            tab_id: rig.tab.clone(),
            account_id: omp_acct.id.clone(),
            model_id: "claude-sonnet-4-6".into(),
            sub_provider: Some("anthropic".into()),
        },
    )
    .await;
    assert!(!disconnected_res.ok);
    assert_eq!(disconnected_res.error.as_deref(), Some("tabs_disconnected"));

    finish(rig).await;
}

#[tokio::test]
async fn explicit_host_omp_account_starts_a_lane() {
    let profile = tempfile::tempdir().unwrap();
    let reg = crate::accounts::registry_for_dir(profile.path());
    let account = reg
        .add_omp(crate::accounts::AddOmpRequest {
            label: "Selected OMP".into(),
            mode: crate::accounts::OmpAddMode::ExistingHost,
        })
        .account
        .unwrap();
    let mut rig = Rig::new("host-omp-bound", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["accountsDir"] = json!(profile.path());
    params["accountId"] = json!(account.id);
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    assert!(rig.spawn_id() > 0);
    finish(rig).await;
}

async fn chat_approval_mode(rig: &mut Rig) -> Value {
    let settings = rig
        .tab_call(
            "sidecar.command",
            json!({"command":{"type":"get_settings","paths":["tools.approvalMode"]}}),
        )
        .await
        .unwrap();
    settings["response"]["data"]["values"]["tools.approvalMode"].clone()
}

#[tokio::test]
async fn fresh_bot_chat_starts_on_its_registered_account_and_switches_models() {
    let profile = tempfile::tempdir().unwrap();
    let reg = crate::accounts::registry_for_dir(profile.path());
    let account = reg
        .add_api(crate::accounts::AddApiRequest {
            backend: crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Google),
            label: "Bot chat".into(),
            api_key: "local-test-credential".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let (mut rig, port, mut params) = prepare_bot_open("new-bot-account", "ok+bridge", false).await;
    params["accountsDir"] = json!(profile.path());
    params["accountId"] = json!(account.id);
    params["backend"] = json!(account.backend);
    params["model"] = json!("gemini-2.5-flash");
    crate::agentctl::service::instance(port)
        .unwrap()
        .bots_command(json!({"action":"update","id":BOT,"chatApproval":"always-ask"}))
        .await
        .unwrap();
    params["prefsFile"] = json!(profile.path().join("prefs.json"));
    let _open = rig.post("sidecar.openBot", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    assert_eq!(chat_approval_mode(&mut rig).await, "always-ask");
    super::set_tab_selection(
        &rig.tab,
        account.id.clone(),
        account.backend,
        "gemini-2.5-pro".into(),
        None,
        reg.resolve_session(&account.id).unwrap().isolated_env,
        None,
    )
    .await
    .unwrap();
    let state = rig
        .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    let data = &state["response"]["data"];
    assert_eq!(data["model"]["id"], "gemini-2.5-pro");
    assert_eq!(chat_approval_mode(&mut rig).await, "always-ask");
    assert_eq!(data["accountId"], account.id);
    assert_eq!(
        rig.tab_call("sidecar.currentBotChat", json!({}))
            .await
            .unwrap(),
        BOT
    );
    let journal_dir = profile.path().join("agent-journals");
    assert!(
        std::fs::read_dir(&journal_dir)
            .ok()
            .is_some_and(|mut entries| entries.next().is_some()),
        "expected direct-api journal inside isolated temp profile {}",
        journal_dir.display()
    );
    rig.call("agentControl.close", json!({"port":port}))
        .await
        .unwrap();
    finish(rig).await;
}

#[tokio::test]
async fn pinned_stock_bot_starts_on_its_registered_direct_account_with_history() {
    let profile = tempfile::tempdir().unwrap();
    let account = crate::accounts::registry_for_dir(profile.path())
        .add_api(crate::accounts::AddApiRequest {
            backend: crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Google),
            label: "Local test".into(),
            api_key: "local-test-credential".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let (mut rig, port, mut params) = prepare_bot_open("saved-omp-direct", "ok+bridge", true).await;
    let file = rig.dir.join("session.jsonl");
    let mut journal = std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap();
    std::io::Write::write_all(
        &mut journal,
        br#"
{"type":"message","message":{"role":"user","content":"earlier question"}}
"#,
    )
    .unwrap();
    params["accountsDir"] = json!(profile.path());
    params["accountId"] = json!(account.id);
    params["backend"] = json!(account.backend);
    params["stockHistoryPath"] = json!(file);
    let _open = rig.post("sidecar.openBot", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    assert_eq!(chat_approval_mode(&mut rig).await, "yolo");
    let history = rig
        .tab_call(
            "sidecar.command",
            json!({"command":{"type":"get_messages"}}),
        )
        .await
        .unwrap();
    assert!(
        history.to_string().contains("earlier question"),
        "{history}"
    );
    assert_eq!(
        rig.tab_call("sidecar.currentBotChat", json!({}))
            .await
            .unwrap(),
        BOT
    );
    let journal_dir = profile.path().join("agent-journals");
    assert!(
        std::fs::read_dir(&journal_dir)
            .ok()
            .is_some_and(|mut entries| entries.next().is_some()),
        "expected direct-api journal inside isolated temp profile {}",
        journal_dir.display()
    );
    rig.call("agentControl.close", json!({"port":port}))
        .await
        .unwrap();
    finish(rig).await;
}

#[tokio::test]
async fn unbound_omp_lane_refuses_host_launch_even_when_omp_account_exists() {
    // Item 1: Even when an enabled OMP account is registered in the profile, an unspecified tab
    // (`accountId: None`) MUST NOT launch host OMP without explicit account binding + isolated home.
    let profile = tempfile::tempdir().unwrap();
    let reg = crate::accounts::registry_for_dir(profile.path());
    let added = reg.add_omp(crate::accounts::AddOmpRequest {
        label: "Existing OMP".into(),
        mode: crate::accounts::OmpAddMode::Isolated,
    });
    assert!(added.ok);

    let mut rig = Rig::new("unbound-omp-lane", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["accountsDir"] = json!(profile.path().to_string_lossy());
    // Intentionally omit `accountId`!
    let _open = rig.post("sidecar.open", params);

    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    let event = rig.status("error").await;
    let payload = &event.data["payload"];
    assert_eq!(payload["code"], "needs_account");
    assert_eq!(payload["needsAccount"], true);
    assert!(
        !rig.seen
            .iter()
            .any(|e| e.name == "sidecar.spawned" || e.name == "sidecar.resolve"),
        "unbound lane must never spawn host OMP even when an OMP account exists; saw {:?}",
        rig.names()
    );

    finish(rig).await;
}

fn handoff_rig_params(rig: &mut Rig) -> Value {
    let seq = rig.seq();
    // An omp that crashes (the R14 lost answers) restarts at once rather than after the app's 1 s back-off.
    let mut params = rig.open_params(seq, json!({ "startsAtOnce": 0, "restartDelaysMs": [10] }));
    params["initialHistory"] = json!([
        { "role": "user", "content": "Remember codename ORION" },
        { "role": "assistant", "content": "Stored codename ORION." }
    ]);
    params
}

fn logged_prompt(rig: &Rig, message: &str) -> String {
    let log = std::fs::read_to_string(rig.dir.join("omp.log")).unwrap();
    log.lines()
        .find(|line| line.contains("\"type\":\"prompt\"") && line.contains(message))
        .unwrap_or_else(|| panic!("prompt {message:?} logged"))
        .to_owned()
}

#[tokio::test]
async fn codex_r16_b6_a_single_segment_path_carries_the_handoff_and_a_real_command_does_not() {
    // R16 B6: `/tmp is my temporary directory…` names no command of this session (its catalog): stock sends it to the
    // model as text, so it carries A's handoff at once. A real command (a built-in, its alias, a template, a skill) still
    // goes as typed, and A waits for the next input.
    let mut rig = handoff_rig_in("r16-b6-single-segment", "catalog").await;
    for command in ["/model", "/models", "/tmpl draft", "/skill:review the diff"] {
        rig.tab_call(
            "sidecar.command",
            json!({ "command": { "type": "prompt", "message": command } }),
        )
        .await
        .unwrap();
        let sent = logged_prompt(&rig, command.split(' ').next().unwrap());
        assert!(
            !sent.contains("ORION"),
            "{command} must go as typed: {sent}"
        );
    }
    let question = "/tmp is my temporary directory. What codename did I give you?";
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": question } }),
    )
    .await
    .unwrap();
    let sent = logged_prompt(&rig, "What codename did I give you?");
    assert!(
        sent.contains("Remember codename ORION"),
        "the first plain message must carry A: {sent}"
    );
    finish(rig).await;
}

#[tokio::test]
async fn codex_r12_switching_session_before_first_prompt_drops_the_staged_handoff() {
    // R12 P1-1: A's handoff was staged for the session the lane opened on. After `switch_session` to D, neither a
    // snapshot nor D's first prompt may carry it.
    let mut rig = Rig::new("r12-omp-handoff-switch", "ok").await;
    let params = handoff_rig_params(&mut rig);
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;

    let switched = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "switch_session", "sessionPath": "/sessions/d.jsonl" } }),
        )
        .await
        .unwrap();
    assert_eq!(switched["response"]["success"], true);
    let snapshot = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "get_messages" } }),
        )
        .await
        .unwrap();
    assert!(
        !snapshot.to_string().contains("ORION"),
        "a snapshot of D must not be A's handoff: {snapshot}"
    );
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": "First prompt in D" } }),
    )
    .await
    .unwrap();
    let first = logged_prompt(&rig, "First prompt in D");
    assert!(
        !first.contains("Remember codename ORION"),
        "D's first prompt must not carry A's handoff: {first}"
    );

    finish(rig).await;
}

#[tokio::test]
async fn codex_r13_refused_first_prompt_cannot_restage_a_after_switching_to_d() {
    // R13-1: The first prompt carries A's handoff; D is opened while it waits. Its refusal must not leave A staged in
    // D: neither D's snapshot nor D's next prompt may carry A.
    let mut rig = Rig::new("r13-omp-handoff-order", "ok").await;
    let params = handoff_rig_params(&mut rig);
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;

    let seq = rig.seq();
    let (_id, refused) = rig.post_cancellable(
        "sidecar.command",
        json!({"tab": rig.tab, "seq": seq, "command": {"type": "prompt", "message": "LATE-REJECT first"}}),
    );
    let switched = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "switch_session", "sessionPath": "/sessions/d.jsonl" } }),
        )
        .await
        .unwrap();
    assert_eq!(switched["response"]["success"], true);
    let _ = settle(refused).await;
    let snapshot = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "get_messages" } }),
        )
        .await
        .unwrap();
    assert!(
        !snapshot.to_string().contains("ORION"),
        "D's snapshot: {snapshot}"
    );
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": "Next prompt in D" } }),
    )
    .await
    .unwrap();
    let next = logged_prompt(&rig, "Next prompt in D");
    assert!(
        !next.contains("Remember codename ORION"),
        "D's prompt: {next}"
    );

    finish(rig).await;
}

#[tokio::test]
async fn codex_r13_a_session_switch_an_extension_cancelled_keeps_the_handoff() {
    // R13-2: `success: true, data.cancelled: true` means no switch happened: A's handoff stays staged.
    let mut rig = Rig::new("r13-omp-handoff-cancelled-switch", "ok").await;
    let params = handoff_rig_params(&mut rig);
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;

    let cancelled = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "switch_session", "sessionPath": "/sessions/CANCEL.jsonl" } }),
        )
        .await
        .unwrap();
    assert_eq!(cancelled["response"]["data"]["cancelled"], true);
    let snapshot = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "get_messages" } }),
        )
        .await
        .unwrap();
    assert!(
        snapshot.to_string().contains("Remember codename ORION"),
        "the handoff must survive a cancelled switch: {snapshot}"
    );

    finish(rig).await;
}

async fn handoff_rig(name: &str) -> Rig {
    handoff_rig_in(name, "ok").await
}

async fn handoff_rig_in(name: &str, mode: &str) -> Rig {
    let mut rig = Rig::new(name, mode).await;
    let params = handoff_rig_params(&mut rig);
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    rig
}

async fn snapshot_holds_a(rig: &mut Rig) -> bool {
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "get_messages" } }),
    )
    .await
    .unwrap()
    .to_string()
    .contains("Remember codename ORION")
}

#[tokio::test]
async fn codex_r14_open_session_commits_and_a_later_refusal_cannot_restore_a() {
    // R14-1: `open_session` is a session change. Opening D (another place) commits; the earlier first prompt's late
    // refusal must not bring A back into D.
    let mut rig = handoff_rig("r14-open-session").await;
    let seq = rig.seq();
    let (_id, refused) = rig.post_cancellable(
        "sidecar.command",
        json!({"tab": rig.tab, "seq": seq, "command": {"type": "prompt", "message": "LATE-REJECT first"}}),
    );
    let opened = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "open_session", "sessionDir": "/sessions/D" } }),
        )
        .await
        .unwrap();
    assert_eq!(opened["response"]["success"], true);
    let _ = settle(refused).await;
    assert!(
        !snapshot_holds_a(&mut rig).await,
        "D must not show A after the refusal"
    );
    finish(rig).await;
}

#[tokio::test]
async fn codex_r14_late_session_change_answer_still_moves_the_tab() {
    // R14-5: The D switch answers after the caller's deadline: the tab's path still becomes D (observed), so a
    // restart before the next state poll reopens D, not A.
    let mut rig = handoff_rig("r14-late-switch").await;
    let late = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "switch_session", "sessionPath": "/sessions/SLOW-d.jsonl" }, "timeoutMs": 50 }),
        )
        .await;
    assert!(late.is_err(), "the caller times out first: {late:?}");
    let moved = rig
        .until("the tab moves to D", |e| {
            e.name == "sidecar.tabSession" && e.data["sessionPath"] == "/sessions/SLOW-d.jsonl"
        })
        .await;
    assert_eq!(moved.data["sessionPath"], "/sessions/SLOW-d.jsonl");
    assert!(!snapshot_holds_a(&mut rig).await);
    finish(rig).await;
}

#[tokio::test]
async fn codex_r14_locally_handled_native_input_keeps_the_handoff() {
    // R14-9: `success: true, data.agentInvoked: false` is no turn: the next input still carries A.
    let mut rig = handoff_rig("r14-local-input").await;
    let local = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "prompt", "message": "LOCAL-INPUT /cmd" } }),
        )
        .await
        .unwrap();
    assert_eq!(local["response"]["data"]["agentInvoked"], false);
    assert!(snapshot_holds_a(&mut rig).await);
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": "What is the codename?" } }),
    )
    .await
    .unwrap();
    assert!(logged_prompt(&rig, "What is the codename?").contains("Remember codename ORION"));
    finish(rig).await;
}

#[tokio::test]
async fn codex_r14_native_answer_lost_after_the_agent_started_consumes_the_handoff() {
    // R14-8 (native): omp started the turn, then died before answering: the turn evidence decides "ran".
    let mut rig = handoff_rig("r14-lost-after-start").await;
    let lost = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "prompt", "message": "CRASH-AFTER-START q" } }),
        )
        .await;
    assert!(lost.is_err());
    rig.status("ready").await;
    assert!(
        !snapshot_holds_a(&mut rig).await,
        "a turn that started must not restage A"
    );
    finish(rig).await;
}

#[tokio::test]
async fn codex_r14_native_answer_lost_before_any_turn_restores_the_handoff() {
    // R14-8 (native): omp died before the agent saw the input, with no transcript of it: A stays staged.
    let mut rig = handoff_rig("r14-lost-before-start").await;
    let lost = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "prompt", "message": "CRASH-BEFORE-START q" } }),
        )
        .await;
    assert!(lost.is_err());
    rig.status("ready").await;
    let mut held = false;
    for _ in 0..50 {
        if snapshot_holds_a(&mut rig).await {
            held = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(held, "an input that never ran must leave A staged");
    finish(rig).await;
}

#[tokio::test]
async fn codex_r12_late_refusal_of_first_prompt_still_restores_the_handoff() {
    // R12 P1-2: omp refuses the first prompt only after the caller's deadline: the handoff still comes back.
    let mut rig = Rig::new("r12-omp-handoff-late", "ok").await;
    let params = handoff_rig_params(&mut rig);
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;

    let timed_out = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "prompt", "message": "LATE-REJECT first" }, "timeoutMs": 50 }),
        )
        .await;
    assert!(
        timed_out.is_err(),
        "the caller times out first: {timed_out:?}"
    );
    // omp answers in order: once this state is back, the late refusal before it was read.
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "get_state" } }),
    )
    .await
    .unwrap();
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": "What is the codename?" } }),
    )
    .await
    .unwrap();
    let retry = logged_prompt(&rig, "What is the codename?");
    assert!(
        retry.contains("Remember codename ORION"),
        "the handoff must survive a late refusal, got: {retry}"
    );

    finish(rig).await;
}

#[tokio::test]
async fn codex_r11_stock_omp_failed_first_prompt_keeps_initial_history() {
    // R11 P1-3: A first prompt omp refuses must not consume the handoff: the next prompt still carries it.
    let mut rig = Rig::new("r11-omp-handoff-retry", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["initialHistory"] = json!([
        { "role": "user", "content": "Remember codename ORION" },
        { "role": "assistant", "content": "Stored codename ORION." }
    ]);
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;

    let refused = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "prompt", "message": "REJECT-PROMPT first" } }),
        )
        .await
        .unwrap();
    assert_eq!(refused["response"]["success"], false);
    let retried = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "prompt", "message": "What is the codename?" } }),
        )
        .await
        .unwrap();
    assert_eq!(retried["response"]["success"], true);

    let log = std::fs::read_to_string(rig.dir.join("omp.log")).unwrap();
    let retry = log
        .lines()
        .find(|line| line.contains("\"type\":\"prompt\"") && line.contains("What is the codename?"))
        .expect("retried prompt logged");
    assert!(
        retry.contains("Remember codename ORION"),
        "the retried first prompt must still carry the handoff, got: {retry}"
    );

    finish(rig).await;
}

#[tokio::test]
async fn codex_r10_stock_omp_prepends_initial_history_on_first_prompt_only() {
    // R10 P1-2: Switching from another account/backend into stock OMP MUST preserve prior
    // conversation history by prepending `OpenParams.initialHistory` onto OMP's first `prompt`
    // (and MUST NOT repeat the preamble on subsequent prompts!).
    let mut rig = Rig::new("r10-omp-handoff", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["initialHistory"] = json!([
        { "role": "user", "content": "Remember codename ORION" },
        { "role": "assistant", "content": "Stored codename ORION." }
    ]);
    let _open = rig.post("sidecar.open", params);

    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;

    let first = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "prompt", "message": "What is the codename?" } }),
        )
        .await
        .unwrap();
    assert_eq!(first["response"]["success"], true);

    let second = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "prompt", "message": "Second follow-up" } }),
        )
        .await
        .unwrap();
    assert_eq!(second["response"]["success"], true);

    let log = std::fs::read_to_string(rig.dir.join("omp.log")).unwrap();
    let prompt_lines: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("\"type\":\"prompt\""))
        .collect();
    assert_eq!(
        prompt_lines.len(),
        2,
        "expected 2 prompt commands logged, got: {prompt_lines:?}"
    );
    assert!(
        prompt_lines[0].contains("Remember codename ORION")
            && prompt_lines[0].contains("Stored codename ORION.")
            && prompt_lines[0].contains("What is the codename?"),
        "first OMP prompt must carry prior initialHistory preamble, got: {}",
        prompt_lines[0]
    );
    assert!(
        !prompt_lines[1].contains("Remember codename ORION")
            && prompt_lines[1].contains("Second follow-up"),
        "second OMP prompt must not repeat handoff preamble, got: {}",
        prompt_lines[1]
    );

    finish(rig).await;
}

#[tokio::test]
async fn codex_r15_a_slash_command_goes_as_typed_and_the_next_input_carries_the_handoff() {
    // R15-2: Stock reads a slash command by its first character (built-ins, skills, prompt templates): the first input
    // after a switch that is one goes as typed, and A waits for the next input.
    let mut rig = handoff_rig("r15-slash").await;
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": "/skill:review the diff" } }),
    )
    .await
    .unwrap();
    let slash = logged_prompt(&rig, "/skill:review the diff");
    assert!(
        slash.contains(r#""message":"/skill:review the diff""#),
        "the slash command must reach stock as typed: {slash}"
    );
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": "What is the codename?" } }),
    )
    .await
    .unwrap();
    assert!(logged_prompt(&rig, "What is the codename?").contains("Remember codename ORION"));
    finish(rig).await;
}

#[tokio::test]
async fn codex_r15_a_switch_while_the_first_input_is_in_flight_reads_the_handoff() {
    // R15-4: The first input carries A and is still in flight (stock has not admitted it) when the person switches
    // again: the switch's snapshot must read A, not stock's still-empty session.
    let mut rig = handoff_rig("r15-in-flight").await;
    let seq = rig.seq();
    let (_id, first) = rig.post_cancellable(
        "sidecar.command",
        json!({"tab": rig.tab, "seq": seq, "command": {"type": "prompt", "message": "LATE-REJECT first"}}),
    );
    assert!(
        snapshot_holds_a(&mut rig).await,
        "a snapshot while the first input is in flight must hold A"
    );
    let _ = settle(first).await;
    finish(rig).await;
}

#[tokio::test]
async fn codex_r15_a_guided_goal_carries_the_handoff_once() {
    // R15-1: A guided goal starts its turn in the bridge, not through stock's `prompt`: it must carry A in front of its
    // kickoff, and the next input must not carry A again.
    let mut rig = handoff_rig_in("r15-guided-goal", "ok+bridge").await;
    let spawn = rig.spawn_id();
    rig.tab_call(
        "sidecar.bridge",
        json!({"spawnId": spawn, "method": "modes.guided_goal", "params": {"initial": "ship it"}}),
    )
    .await
    .unwrap();
    let log = std::fs::read_to_string(rig.dir.join("omp.log")).unwrap();
    let guided = log
        .lines()
        .find(|line| line.starts_with("guided "))
        .expect("the bridge got the guided goal");
    assert!(
        guided.contains("Remember codename ORION") && guided.contains(r#""initial":"ship it""#),
        "the guided goal must carry A as its context: {guided}"
    );
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": "Second input" } }),
    )
    .await
    .unwrap();
    assert!(!logged_prompt(&rig, "Second input").contains("Remember codename ORION"));
    finish(rig).await;
}

#[tokio::test]
async fn codex_r16_a_mail_wake_carries_the_handoff_once() {
    // R16 B5: Another session's mail that wakes the tab (`agent_control.mail`, `triggerTurn`) starts a turn in the bridge,
    // not through stock's `prompt`: it must carry A in front of the mail, and the next input must not carry A again.
    let mut rig = handoff_rig_in("r16-mail-wake", "ok+bridge").await;
    let spawn = rig.spawn_id();
    rig.tab_call(
        "sidecar.bridge",
        json!({"spawnId": spawn, "method": "agent_control.mail", "params": {
            "content": "<momo-mail>Which codename did they give you?</momo-mail>",
            "details": {"id": "m1", "kind": "question"},
            "triggerTurn": true,
        }}),
    )
    .await
    .unwrap();
    let log = std::fs::read_to_string(rig.dir.join("omp.log")).unwrap();
    let mail = log
        .lines()
        .find(|line| line.starts_with("mail "))
        .expect("the bridge got the mail");
    assert!(
        mail.contains("Remember codename ORION")
            && mail.contains("Which codename did they give you?"),
        "the mail wake must carry A as its context: {mail}"
    );
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": "Second input" } }),
    )
    .await
    .unwrap();
    assert!(!logged_prompt(&rig, "Second input").contains("Remember codename ORION"));
    finish(rig).await;
}

#[tokio::test]
async fn codex_r16_a_mail_that_starts_no_turn_leaves_the_handoff_for_the_next_input() {
    // R16 B5: A progress report to an idle tab (no `triggerTurn`) is shown, not read by the model: A stays staged.
    let mut rig = handoff_rig_in("r16-mail-quiet", "ok+bridge").await;
    let spawn = rig.spawn_id();
    rig.tab_call(
        "sidecar.bridge",
        json!({"spawnId": spawn, "method": "agent_control.mail", "params": {
            "content": "progress 50%",
            "details": {"id": "m2", "kind": "progress"},
            "triggerTurn": false,
        }}),
    )
    .await
    .unwrap();
    let log = std::fs::read_to_string(rig.dir.join("omp.log")).unwrap();
    let mail = log
        .lines()
        .find(|line| line.starts_with("mail "))
        .expect("the bridge got the mail");
    assert!(
        !mail.contains("ORION"),
        "a no-turn mail must not take A: {mail}"
    );
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": "What is the codename?" } }),
    )
    .await
    .unwrap();
    assert!(logged_prompt(&rig, "What is the codename?").contains("Remember codename ORION"));
    finish(rig).await;
}

#[tokio::test]
async fn codex_r16_a_path_leading_first_input_carries_the_handoff() {
    // R16 B6: An absolute path is not a slash command (stock sends it to the model as plain text): the first input that
    // starts with one carries A at once.
    let mut rig = handoff_rig("r16-path").await;
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": "/Users/example/project is my folder. What codename did I give you?" } }),
    )
    .await
    .unwrap();
    assert!(
        logged_prompt(&rig, "is my folder").contains("Remember codename ORION"),
        "a path-leading input must carry the handoff"
    );
    finish(rig).await;
}

#[tokio::test]
async fn codex_r16_a_switch_after_a_slash_turn_keeps_a_and_the_slash_turn() {
    // R16 B7: A slash command (a prompt template, a skill) ran a turn while A stayed staged: the next switch's snapshot
    // is A, then that turn and its reply, in order.
    let mut rig = handoff_rig("r16-slash-snapshot").await;
    rig.tab_call(
        "sidecar.command",
        json!({ "command": { "type": "prompt", "message": "/skill:review the diff" } }),
    )
    .await
    .unwrap();
    let snapshot = rig
        .tab_call(
            "sidecar.command",
            json!({ "command": { "type": "get_messages" } }),
        )
        .await
        .unwrap();
    let texts: Vec<String> = snapshot["response"]["data"]["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("messages: {snapshot}"))
        .iter()
        .map(|m| match &m["content"] {
            Value::String(text) => text.clone(),
            Value::Array(blocks) => blocks
                .iter()
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        })
        .collect();
    assert_eq!(
        texts,
        [
            "Remember codename ORION",
            "Stored codename ORION.",
            "/skill:review the diff",
            "ok"
        ],
        "A, then the slash turn and its reply: {snapshot}"
    );
    finish(rig).await;
}

#[tokio::test]
async fn reopened_speed_uses_lane_accounts_and_notifies_viewers_on_model_switch() {
    use crate::accounts::{AccountRegistry, AddApiRequest};
    use crate::agent::types::{BackendId, DirectApiProvider, ResumeHandle};
    let profile = tempfile::tempdir().unwrap();
    let reg = AccountRegistry::new(profile.path());
    let backend = BackendId::DirectApi(DirectApiProvider::OpenAi);
    let account = reg
        .add_api(AddApiRequest {
            backend,
            label: "Speed".into(),
            api_key: "test-only".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let file = reg.accounts_file();
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    doc["accounts"][0]["cachedModels"][0]["serviceTiers"] = json!(["priority", "ultrafast"]);
    doc["accounts"][0]["cachedModels"][0]["reasoningEfforts"] = json!(["low", "high"]);
    std::fs::write(file, serde_json::to_vec(&doc).unwrap()).unwrap();
    let mut rig = Rig::new("restored-speed", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    let mut handle = ResumeHandle::new(backend, "direct:test");
    handle.metadata.insert("speed".into(), "ultrafast".into());
    params["accountsDir"] = json!(profile.path());
    params["backend"] = json!(backend);
    params["accountId"] = json!(account.id);
    params["model"] = json!(account.cached_models[0].id);
    params["resumeHandle"] = json!(handle);
    let _open = rig.post("sidecar.open", params);
    let state = rig
        .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    assert_eq!(state["response"]["data"]["ultrafastSupported"], true);
    assert_eq!(state["response"]["data"]["ultrafastEnabled"], true);
    for level in ["high", "auto"] {
        rig.seen.clear();
        rig.tab_call(
            "sidecar.command",
            json!({"command":{"type":"set_thinking_level","level":level}}),
        )
        .await
        .unwrap();
        rig.drain();
        let changes: Vec<_> = frames(&rig)
            .into_iter()
            .filter(|f| f["type"] == "thinking_level_changed")
            .collect();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0]["configured"], level);
        let state = rig
            .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
            .await
            .unwrap();
        let data = &state["response"]["data"];
        assert_eq!(data["thinkingConfigured"], level);
        assert_eq!(data["thinkingLevel"], changes[0]["thinkingLevel"]);
        assert_eq!(
            data["thinkingLevel"].as_str(),
            (level == "high").then_some(level)
        );
    }
    rig.tab_call(
        "sidecar.command",
        json!({"command":{"type":"set_model","modelId":"gpt-4.1"}}),
    )
    .await
    .unwrap();
    rig.drain();
    assert!(frames(&rig).iter().any(|f| f["type"] == "model_changed"));
    let state = rig
        .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    assert_eq!(state["response"]["data"]["model"]["id"], "gpt-4.1");
    finish(rig).await;
}

/// ⌘N on a tab of another backend: `new_session` is no `unsupported_backend_command`. The backend starts again on a
/// fresh conversation in the tab's own folder (never the home folder), the old journal's handle is left behind and the
/// new one is saved at its start.
#[tokio::test]
async fn new_session_on_another_backend_starts_a_fresh_conversation_in_the_same_tab() {
    use crate::accounts::{AccountRegistry, AddApiRequest};
    use crate::agent::types::{BackendId, DirectApiProvider, ResumeHandle};
    let profile = tempfile::tempdir().unwrap();
    let reg = AccountRegistry::new(profile.path());
    let backend = BackendId::DirectApi(DirectApiProvider::OpenAi);
    let account = reg
        .add_api(AddApiRequest {
            backend,
            label: "Fresh".into(),
            api_key: "test-only".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let mut rig = Rig::new("agent-new-session", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["accountsDir"] = json!(profile.path());
    params["backend"] = json!(backend);
    params["accountId"] = json!(account.id);
    params["model"] = json!(account.cached_models[0].id);
    params["resumeHandle"] = json!(ResumeHandle::new(backend, "direct:old"));
    let cwd = params["cwd"].clone();
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let state = rig
        .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    assert_eq!(state["response"]["data"]["sessionId"], "direct:old");
    rig.drain();
    let seen = rig.seen.len();

    let answer = rig
        .tab_call("sidecar.command", json!({"command":{"type":"new_session"}}))
        .await
        .unwrap();
    assert_eq!(answer["response"]["success"], true, "{answer}");
    assert_eq!(answer["response"]["data"]["cancelled"], false);
    // The old handle goes first (main and the pool forget it: a backend whose new conversation has no handle until
    // its first prompt, as Antigravity's, would otherwise reopen the old one after a restart), then the new one comes.
    let cleared = rig
        .until("the old conversation's handle cleared", |event| {
            event.name == "sidecar.resumeHandle"
        })
        .await;
    assert_eq!(
        cleared.data["resumeHandle"],
        Value::Null,
        "{:?}",
        cleared.data
    );
    let fresh = rig
        .until("the new conversation's handle", |event| {
            event.name == "sidecar.resumeHandle" && !event.data["resumeHandle"].is_null()
        })
        .await;
    let fresh_id = fresh.data["resumeHandle"]["nativeId"].clone();
    assert!(
        fresh_id.is_string() && fresh_id != "direct:old",
        "{fresh_id}"
    );
    // Another conversation, not the old one moved: the sessions the old one opened stay its children.
    assert!(fresh.data.get("movedFrom").is_none(), "{:?}", fresh.data);
    rig.status("ready").await;
    let tab_sessions: Vec<&Value> = rig.seen[seen..]
        .iter()
        .filter(|event| event.name == "sidecar.tabSession")
        .map(|event| &event.data)
        .collect();
    assert_eq!(
        tab_sessions[0]["sessionPath"],
        Value::Null,
        "{tab_sessions:?}"
    );
    assert_eq!(tab_sessions[0]["isNew"], true);
    let state = rig
        .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    assert_eq!(state["response"]["data"]["sessionId"], fresh_id);
    assert_eq!(state["response"]["data"]["cwd"], cwd);
    finish(rig).await;
}

/// A tab on another backend (here Direct API) has no omp to name it: the core keeps its title on the resume handle the
/// pool saves. Reopened, the tab tells every window its saved title at once; a name typed in the title bar reaches
/// every window and is saved as the person's (no automatic title replaces it); ⌘N leaves the old title behind.
#[tokio::test]
async fn another_backends_tab_shows_its_saved_title_and_keeps_a_typed_name() {
    use crate::accounts::{AccountRegistry, AddApiRequest};
    use crate::agent::types::{BackendId, DirectApiProvider, ResumeHandle};
    let profile = tempfile::tempdir().unwrap();
    let reg = AccountRegistry::new(profile.path());
    let backend = BackendId::DirectApi(DirectApiProvider::OpenAi);
    let account = reg
        .add_api(AddApiRequest {
            backend,
            label: "Titled".into(),
            api_key: "test-only".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let mut rig = Rig::new("agent-title", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    let mut handle = ResumeHandle::new(backend, "direct:titled");
    handle
        .metadata
        .insert("sessionTitle".into(), "결제 재시도".into());
    handle
        .metadata
        .insert("sessionTitleSource".into(), "auto".into());
    params["accountsDir"] = json!(profile.path());
    params["backend"] = json!(backend);
    params["accountId"] = json!(account.id);
    params["model"] = json!(account.cached_models[0].id);
    params["resumeHandle"] = json!(handle);
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    rig.drain();
    assert!(
        frames(&rig)
            .iter()
            .any(|f| f["type"] == "session_info_update" && f["title"] == "결제 재시도"),
        "{:?}",
        frames(&rig)
    );
    let state = rig
        .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    assert_eq!(state["response"]["data"]["sessionName"], "결제 재시도");

    let renamed = rig
        .tab_call(
            "sidecar.command",
            json!({"command":{"type":"set_session_name","name":"내 결제 작업"}}),
        )
        .await
        .unwrap();
    assert_eq!(renamed["response"]["success"], true, "{renamed}");
    let saved = rig
        .until("the typed name's handle", |event| {
            event.name == "sidecar.resumeHandle"
                && event.data["resumeHandle"]["metadata"]["sessionTitle"] == "내 결제 작업"
        })
        .await;
    assert_eq!(
        saved.data["resumeHandle"]["metadata"]["sessionTitleSource"],
        "user"
    );
    rig.drain();
    // The handle that keeps the name goes out before the name itself: a window never holds the new name beside the
    // old handle, so a tab closed right after the rename reopens under the new name.
    let handle_at = rig
        .seen
        .iter()
        .position(|event| {
            event.name == "sidecar.resumeHandle"
                && event.data["resumeHandle"]["metadata"]["sessionTitle"] == "내 결제 작업"
        })
        .unwrap();
    let frame_at = rig
        .seen
        .iter()
        .position(|event| {
            event.name == "sidecar.frame"
                && serde_json::from_slice::<Value>(&event.bin).is_ok_and(|f| {
                    f["type"] == "session_info_update" && f["title"] == "내 결제 작업"
                })
        })
        .expect("the typed name reaches the windows");
    assert!(handle_at < frame_at, "{handle_at} < {frame_at}");
    assert!(
        frames(&rig)
            .iter()
            .any(|f| f["type"] == "session_info_update"
                && f["title"] == "내 결제 작업"
                && f["titleSource"] == "user")
    );

    let seen = rig.seen.len();
    let answer = rig
        .tab_call("sidecar.command", json!({"command":{"type":"new_session"}}))
        .await
        .unwrap();
    assert_eq!(answer["response"]["success"], true, "{answer}");
    rig.status("ready").await;
    rig.drain();
    let cleared = rig.seen[seen..]
        .iter()
        .filter(|event| event.name == "sidecar.frame")
        .map(|event| serde_json::from_slice::<Value>(&event.bin).unwrap())
        .any(|f| f["type"] == "session_info_update" && f["title"].is_null());
    assert!(cleared, "the new conversation starts untitled");
    let state = rig
        .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    assert!(state["response"]["data"]["sessionName"].is_null());
    finish(rig).await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_stop_the_desktop_sends_itself_reaches_another_runtimes_adapter() {
    use crate::accounts::{AccountRegistry, AddApiRequest};
    use crate::agent::types::{BackendId, DirectApiProvider};
    let profile = tempfile::tempdir().unwrap();
    let account = AccountRegistry::new(profile.path())
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::OpenAi),
            label: "Own".into(),
            api_key: "test-own".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let mut rig = Rig::new("host-stop", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["accountsDir"] = json!(profile.path());
    params["backend"] = json!(account.backend);
    params["accountId"] = json!(account.id);
    params["model"] = json!(account.cached_models[0].id);
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let lane = crate::sidecar::local_lane(&rig.tab).unwrap();
    // A routine's `wake_stop` (and `momo_session_stop`, a bot's stop) carries its provenance; the adapter takes the
    // Stop itself instead of the lane declining it as a stock-only command.
    let answer = lane
        .stop(
            &json!({"type":"abort","origin":{"schedule":"routine-stop"}}),
            Duration::from_secs(10),
        )
        .await
        .unwrap()
        .expect("the adapter answers the Stop");
    assert_eq!(answer["command"], "abort", "{answer}");
    assert_eq!(answer["success"], true, "{answer}");
    let refused = lane
        .stop(
            &json!({"type":"prompt","message":"hi"}),
            Duration::from_secs(10),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, "invalid_params");
}

/// #781: `momo_app` `usage.read` (`get_usage`) and `models.list` (`get_providers`, and `get_available_models` for a
/// model by name) on a tab whose runtime has no omp bridge (here Direct API; Claude Code, Codex and Antigravity lanes
/// take the same branch) were declined as "not ready". The lane answers them from this computer's account registry
/// and usage book: the measured accounts' figures with the tab's own account marked as its session's, and every
/// registered account's models, the tab's own first.
#[tokio::test]
async fn another_runtimes_tab_answers_usage_and_model_reads_from_this_computer() {
    use crate::accounts::{AccountRegistry, AddApiRequest};
    use crate::agent::types::{BackendId, DirectApiProvider};
    use crate::sidecar::LocalCommand;
    use crate::usage::{Reading, UsageSource, UsageWindow, WindowKind, WindowStatus};
    let profile = tempfile::tempdir().unwrap();
    let reg = AccountRegistry::new(profile.path());
    let add = |provider, label: &str| {
        reg.add_api(AddApiRequest {
            backend: BackendId::DirectApi(provider),
            label: label.into(),
            api_key: format!("test-{label}"),
            custom_base_url: None,
        })
        .account
        .unwrap()
    };
    let own = add(DirectApiProvider::OpenAi, "Own");
    let other = add(DirectApiProvider::Google, "Other");
    // Signed out since its models were read: `models.list {all: true}` still lists them, as stock lists a provider
    // without an account, while nothing runs on it.
    let out = add(DirectApiProvider::Anthropic, "Out");
    assert!(reg.record_sign_in(&out.id, false));
    let now = crate::clock::now_ms();
    let book = crate::usage::book_for_dir(profile.path());
    for (account, used) in [(&own, 0.25), (&other, 0.75)] {
        let window = UsageWindow {
            id: "7d".into(),
            kind: WindowKind::Weekly,
            label: String::new(),
            used: Some(used),
            resets_at_ms: Some(now + 86_400_000),
            duration_ms: Some(7 * 86_400_000),
            status: WindowStatus::Ok,
            group: None,
        };
        let reading = Reading {
            provider: account.cached_models[0].provider.clone(),
            credential: None,
            plan: None,
            windows: vec![window],
            fetched_at_ms: now,
            source: UsageSource::OmpStock,
            credits: None,
            active: false,
        };
        book.record_reading(&account.id, reading, now);
    }
    let mut rig = Rig::new("host-reads", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["accountsDir"] = json!(profile.path());
    params["backend"] = json!(own.backend);
    params["accountId"] = json!(own.id);
    params["model"] = json!(own.cached_models[0].id);
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    let lane = crate::sidecar::local_lane(&rig.tab).unwrap();
    let read = |command: Value| {
        let lane = lane.clone();
        async move {
            let answer = lane
                .command(LocalCommand::internal(command), Duration::from_secs(10))
                .await
                .unwrap()
                .expect("the lane answers");
            assert_eq!(answer["success"], true, "{answer}");
            answer["data"].clone()
        }
    };

    let usage = read(json!({"type":"get_usage"})).await;
    assert_eq!(usage["creditSpend"], false, "{usage}");
    let reports = usage["reports"].as_array().unwrap();
    let report = |id: &str| {
        reports
            .iter()
            .find(|r| r["accountId"] == id)
            .unwrap_or_else(|| panic!("no report of {id}: {usage}"))
    };
    assert_eq!(report(&own.id)["active"], true);
    assert_eq!(report(&own.id)["limits"][0]["usedFraction"], 0.25);
    assert!(report(&other.id).get("active").is_none());
    assert_eq!(report(&other.id)["limits"][0]["usedFraction"], 0.75);

    let available = read(json!({"type":"get_available_models"})).await;
    let models = available["models"].as_array().unwrap();
    assert_eq!(models[0]["accountId"], own.id, "{available}");
    assert!(
        models.iter().all(|m| m["accountId"] != out.id),
        "{available}"
    );
    assert_eq!(models[0]["id"], own.cached_models[0].id);
    for account in [&own, &other] {
        assert_eq!(
            models
                .iter()
                .filter(|m| m["accountId"] == account.id)
                .count(),
            account.cached_models.len(),
            "{available}"
        );
    }

    let catalog = read(json!({"type":"get_providers"})).await;
    let providers = catalog["providers"].as_array().unwrap();
    for account in [&own, &other] {
        let provider = &account.cached_models[0].provider;
        let row = providers
            .iter()
            .find(|p| p["id"] == *provider)
            .unwrap_or_else(|| panic!("no provider {provider}: {catalog}"));
        assert_eq!(row["authenticated"], true);
        assert!(row["account"].as_str().unwrap().contains(&account.label));
    }
    let listed = catalog["models"].as_array().unwrap();
    let names: Vec<String> = listed
        .iter()
        .map(|m| {
            format!(
                "{}/{}",
                m["provider"].as_str().unwrap(),
                m["id"].as_str().unwrap()
            )
        })
        .collect();
    let unique: std::collections::HashSet<&String> = names.iter().collect();
    assert_eq!(unique.len(), names.len(), "each model once: {catalog}");
    assert!(names.contains(&format!(
        "{}/{}",
        own.cached_models[0].provider, own.cached_models[0].id
    )));
    let signed_out = &out.cached_models[0].provider;
    let row = providers
        .iter()
        .find(|p| p["id"] == *signed_out)
        .unwrap_or_else(|| panic!("no provider {signed_out}: {catalog}"));
    assert_eq!(row["authenticated"], false, "{catalog}");
    assert!(row.get("account").is_none(), "{catalog}");
    let cached = listed
        .iter()
        .filter(|m| m["provider"] == *signed_out)
        .count();
    assert_eq!(cached, out.cached_models.len(), "{catalog}");
    assert_eq!(row["modelCount"], cached, "{catalog}");
    finish(rig).await;
}

/// A Claude Code tab renamed before its first message had no handle to keep the name: the pool saved it with the
/// layout, and the restored tab's lane starts with it (`sessionTitle`, `sessionTitleSource`): every window learns it
/// at once, `get_state` reports it, and its source stays the person's.
#[tokio::test]
async fn a_restored_tab_starts_with_the_name_its_layout_kept_without_a_handle() {
    use crate::accounts::{AccountRegistry, AddApiRequest};
    use crate::agent::types::{BackendId, DirectApiProvider};
    let profile = tempfile::tempdir().unwrap();
    let reg = AccountRegistry::new(profile.path());
    let backend = BackendId::DirectApi(DirectApiProvider::OpenAi);
    let account = reg
        .add_api(AddApiRequest {
            backend,
            label: "Saved".into(),
            api_key: "test-only".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let mut rig = Rig::new("agent-saved-title", "ok").await;
    let seq = rig.seq();
    let mut params = rig.open_params(seq, no_queue());
    params["accountsDir"] = json!(profile.path());
    params["backend"] = json!(backend);
    params["accountId"] = json!(account.id);
    params["model"] = json!(account.cached_models[0].id);
    params["sessionTitle"] = json!("내 결제 작업");
    params["sessionTitleSource"] = json!("user");
    let _open = rig.post("sidecar.open", params);
    rig.tab_call("sidecar.start", json!({})).await.unwrap();
    rig.status("ready").await;
    rig.drain();
    assert!(
        frames(&rig)
            .iter()
            .any(|f| f["type"] == "session_info_update"
                && f["title"] == "내 결제 작업"
                && f["titleSource"] == "user"),
        "{:?}",
        frames(&rig)
    );
    let state = rig
        .tab_call("sidecar.command", json!({"command":{"type":"get_state"}}))
        .await
        .unwrap();
    assert_eq!(state["response"]["data"]["sessionName"], "내 결제 작업");
    finish(rig).await;
}

#[test]
fn judge_assists_use_the_spawn_bridge_and_only_accept_literal_verdicts() {
    let image = json!({"data":"image", "mimeType":"image/png"});
    for (command, method, payload) in [
        (
            "judge_preview_check",
            "judge_assist.preview_check",
            json!({"image":image}),
        ),
        ("judge_available", "judge_assist.available", json!({})),
    ] {
        let gui = serde_json::from_value::<super::GuiBridgeParams>(json!({
            "command":command,"tab":"t","seq":4,"spawnId":9,"image":image
        }))
        .unwrap();
        let p = super::BridgeParams::from(gui);
        assert_eq!(p.method, method);
        assert_eq!(p.spawn_id, Some(9));
        assert_eq!(
            serde_json::from_str::<Value>(p.params.unwrap().get()).unwrap(),
            payload
        );
    }
    let check = |judge: super::Judge, input: Value| {
        judge.answer(Some(&serde_json::value::to_raw_value(&input).unwrap()))
    };
    for problem in ["blank", "error"] {
        let answer = json!({"problem":problem, "judged":true});
        assert_eq!(check(super::Judge::Preview, answer.clone()), answer);
    }
    let unjudged = json!({"problem":null,"judged":false});
    assert_eq!(super::Judge::Preview.answer(None), unjudged);
    assert_eq!(
        check(
            super::Judge::Preview,
            json!({"problem":"other","judged":"true"})
        ),
        unjudged
    );
    assert_eq!(
        check(super::Judge::Available, json!({"available":true})),
        json!({"available":true})
    );
    assert_eq!(
        check(super::Judge::Available, json!({"available":1})),
        json!({"available":false})
    );
    assert_eq!(
        super::Judge::Available.answer(None),
        json!({"available":false})
    );
}
