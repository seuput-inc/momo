//! `run`: one invocation, from argv to an exit code, with the rendering of results and the `events` loop.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::args::{Command, Render, RunCommand, Scope, help_text, parse, spec};
use crate::conn::{Conn, Frame, gone, is_response_to};
use crate::endpoint::read_endpoint;
use crate::number::{is_js_space, js_string};
use crate::protocol::{
    CONTROL_CALLER_ENV, CONTROL_PROTOCOL_VERSION, MAX_FRAME_BYTES, is_caller_name,
};

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_NOT_RUNNING: i32 = 3;

pub struct Io<'a> {
    pub stdout: &'a mut dyn Write,
    pub stderr: &'a mut dyn Write,
    pub stdin: &'a mut dyn Read,
    pub env: HashMap<String, String>,
    /// `process.platform`: `darwin`, `win32`, `linux`.
    pub platform: &'static str,
    pub home: PathBuf,
    pub cwd: String,
    /// This user's uid; `None` skips the owner comparison (Windows, where nothing reads it).
    #[cfg_attr(not(unix), allow(dead_code))]
    pub uid: Option<u32>,
    /// `events` installs the process's Ctrl-C handler (exit 0); in-process tests leave it off.
    pub exit_on_interrupt: bool,
}

fn put(w: &mut dyn Write, text: &str) {
    let _ = w.write_all(text.as_bytes());
}

fn line(text: String) -> String {
    if text.ends_with('\n') {
        text
    } else {
        text + "\n"
    }
}

/// `JSON.stringify`, with `undefined` for a missing value.
fn stringify(value: Option<&Value>) -> String {
    value.map_or_else(
        || "undefined".into(),
        |v| serde_json::to_string(v).unwrap_or_default(),
    )
}

/// A value as a template literal shows it.
fn js_str(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.as_f64().map_or_else(|| n.to_string(), js_string),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                item => js_str(Some(item)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn field<'v>(value: Option<&'v Value>, key: &str) -> Option<&'v Value> {
    value.and_then(|v| v.get(key))
}

/// `.replace(/\s+/g, " ")`.
fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if is_js_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

fn status(s: Option<&Value>) -> String {
    format!(
        "{}  {}  {}",
        js_str(field(s, "session")),
        js_str(field(s, "state")),
        js_str(field(s, "title"))
    )
}

fn waited(w: Option<&Value>) -> String {
    let stop = field(w, "stopReason");
    let stop = if truthy(stop) {
        format!(", stop reason {}", js_str(stop))
    } else {
        String::new()
    };
    format!("{}  ({}{stop})", status(w), js_str(field(w, "matched")))
}

pub fn format_event(event: Option<&Value>) -> String {
    let get = |key| js_str(field(event, key));
    match field(event, "type").and_then(Value::as_str) {
        Some("session_state") => {
            let previous = match field(event, "previous") {
                None | Some(Value::Null) => "-".into(),
                previous => js_str(previous),
            };
            format!(
                "session_state {} {previous} -> {}  {}",
                get("session"),
                get("state"),
                get("title")
            )
        }
        Some("ask") => format!(
            "ask {} {}  {}: {}",
            get("session"),
            get("requestId"),
            get("title"),
            one_line(&get("text"))
        ),
        Some("turn_finished") => {
            format!(
                "turn_finished {} {}  {}",
                get("session"),
                get("stopReason"),
                get("title")
            )
        }
        Some("session_closed") => format!("session_closed {}", get("session")),
        Some("report") => format!("report to {}: {}", get("to"), one_line(&get("text"))),
        _ => "undefined".into(),
    }
}

fn render(method: &str, result: Option<&Value>) -> String {
    match method {
        "tool" => js_str(field(result, "text")),
        "state" => status(result),
        "wait" => waited(result),
        "send" if truthy(field(result, "waited")) => format!(
            "{}\n{}",
            js_str(field(result, "receipt")),
            waited(field(result, "waited"))
        ),
        "send" => js_str(field(result, "receipt")),
        _ => stringify(result),
    }
}

fn set_path(target: &mut Map<String, Value>, path: &[&str], value: Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut at = target;
    for part in parents {
        let next = at.entry(*part).or_insert(Value::Null);
        if !next.is_object() {
            *next = Value::Object(Map::new());
        }
        let Value::Object(next) = next else {
            return;
        };
        at = next;
    }
    at.insert((*last).into(), value);
}

/// The error path: `{ok:false,error}` on stdout with `--json`, `code: message` on stderr. The error keeps Momo's
/// `code` and `message` as they were and always carries `reason` and `nextSteps` (`envelope`).
fn failure(io: &mut Io, json: bool, error: Option<&Value>, session: Option<&str>) -> i32 {
    if json {
        let shown = json!({ "ok": false, "error": envelope(error, session) });
        put(io.stdout, &format!("{shown}\n"));
    }
    let code = field(error, "code");
    put(
        io.stderr,
        &format!(
            "momo: {}: {}\n",
            js_str(code),
            js_str(field(error, "message"))
        ),
    );
    match code.and_then(Value::as_str) {
        Some("unauthorized" | "protocol_mismatch") => EXIT_NOT_RUNNING,
        _ => EXIT_FAILED,
    }
}

/// `error` as every `--json` refusal shows it: its own fields, plus `reason` (its own, else read from `code`) and
/// `nextSteps` (its own, else what that code asks of the caller).
fn envelope(error: Option<&Value>, session: Option<&str>) -> Value {
    let mut shown = match error {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    let code = shown
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("failed")
        .to_owned();
    shown.entry("code").or_insert_with(|| code.clone().into());
    shown
        .entry("message")
        .or_insert_with(|| "Momo refused the request".into());
    let (reason, next) = explain(&code, session);
    shown.entry("reason").or_insert_with(|| reason.into());
    shown.entry("nextSteps").or_insert_with(|| next.into());
    Value::Object(shown)
}

/// What a refusal's `code` means for the caller: its `reason` and the steps to take next.
fn explain(code: &str, session: Option<&str>) -> (&'static str, Vec<Value>) {
    let state = |why: &str| match session {
        Some(session) => next_step(&["momo", "state", session], why),
        None => next_step(&["momo", "sessions", "--json"], why),
    };
    match code {
        "agent_blocked" => (
            "agent_blocked",
            vec![
                next_step(
                    &[],
                    "The session waits on the person for an answer or approval: ask the person first; never --force a message past their question without a reason you can state.",
                ),
                state("What it waits on."),
            ],
        ),
        "agent_prompt_stalled" => (
            "agent_prompt_stalled",
            vec![state(
                "Whether it started on the message, before sending again.",
            )],
        ),
        "timeout" => (
            "timeout",
            vec![state(
                "Where it is now; wait again with a longer --timeout.",
            )],
        ),
        "session_not_found" | "session_gone" | "not_found" | "session_hidden" => (
            "session_not_found",
            vec![next_step(
                &["momo", "sessions", "--json"],
                "The sessions you can reach.",
            )],
        ),
        "unauthorized" => (
            "socket_denied",
            vec![next_step(
                &[],
                "The token is not this Momo's: run the momo this Momo installed; never read or copy its token.",
            )],
        ),
        "protocol_mismatch" => (
            "protocol_mismatch",
            vec![next_step(
                &[],
                "This momo and the running Momo speak different versions: use the momo the running Momo installed.",
            )],
        ),
        "events_lost" => (
            "events_lost",
            vec![next_step(
                &["momo", "sessions", "--json"],
                "Resync, then run momo events again.",
            )],
        ),
        "unavailable" => (
            "app_not_running",
            vec![
                next_step(
                    &[],
                    "Ask the person to open Momo; never start or restart it yourself.",
                ),
                next_step(
                    &["momo", "agent-context", "--json"],
                    "What works without a running Momo.",
                ),
            ],
        ),
        "tool_error" => (
            "tool_refused",
            vec![
                next_step(
                    &[],
                    "Momo refused the call; its message says why. A call that failed may still have changed something: read its state before retrying.",
                ),
                next_step(
                    &["momo", "agent-context", "--json"],
                    "The commands, flags and devices.",
                ),
            ],
        ),
        _ => (
            "failed",
            vec![state(
                "A command that failed may still have taken effect: read the state before retrying one that changes something.",
            )],
        ),
    }
}

/// Room left in a request line for its id and what the connection adds.
const FRAME_HEADROOM: usize = 1024;

/// Whether stdin at `path` is the message itself (a message, text, prompt or body), which cannot be empty.
fn is_message(path: &[&str]) -> bool {
    matches!(
        path.last().copied(),
        Some("message" | "text" | "prompt" | "body")
    )
}

/// The session a request names, for the steps its refusal suggests.
fn session_of(body: &Frame) -> Option<String> {
    body.get("session")
        .or_else(|| body.get("args").and_then(|args| args.get("session")))
        .and_then(Value::as_str)
        .filter(|session| !session.is_empty())
        .map(str::to_owned)
}

/// One step a refused caller can take: a command to run (`argv`), or only what to do (`why`).
fn next_step(argv: &[&str], why: &str) -> Value {
    if argv.is_empty() {
        json!({ "why": why })
    } else {
        json!({ "argv": argv, "why": why })
    }
}

/// Why the socket could not be used: `control_off`, `socket_denied` or `app_not_running`.
pub struct Refused {
    pub reason: &'static str,
    pub message: String,
}

impl Refused {
    fn of(message: String) -> Refused {
        let reason = if message.starts_with("Momo control is off") {
            "control_off"
        } else if message.starts_with("refused:") {
            "socket_denied"
        } else {
            "app_not_running"
        };
        Refused { reason, message }
    }
}

/// `{ok:false,error}` keeps its `code` and `message` of before (`unavailable`, "Momo is not running"); `reason`,
/// `detail` and `nextSteps` say which refusal it was and what to do.
fn not_running(io: &mut Io, json: bool, refused: &Refused) -> i32 {
    put(io.stderr, &format!("momo: {}\n", refused.message));
    if json {
        let next = match refused.reason {
            "control_off" => vec![next_step(
                &[],
                "This session runs for another device: drive Momo with the session's own momo_* tools instead.",
            )],
            "socket_denied" => vec![next_step(
                &[],
                "The control socket or token is not this user's alone: tell the person; never loosen its permissions.",
            )],
            _ => vec![next_step(
                &[],
                "Ask the person to open Momo; never start or restart it yourself.",
            )],
        };
        let mut next = next;
        next.push(next_step(
            &["momo", "agent-context", "--json"],
            "What works without a running Momo.",
        ));
        let shown = json!({ "ok": false, "error": {
            "code": "unavailable",
            "message": "Momo is not running",
            "reason": refused.reason,
            "detail": refused.message,
            "nextSteps": next,
        } });
        put(io.stdout, &format!("{shown}\n"));
    }
    EXIT_NOT_RUNNING
}

/// A refusal of the CLI's own (`--json`: `{ok:false,error}` on stdout); its message and next steps on stderr.
fn refuse(io: &mut Io, json: bool, error: Value, exit: i32) -> i32 {
    if json {
        put(
            io.stdout,
            &format!("{}\n", json!({ "ok": false, "error": error })),
        );
    }
    put(
        io.stderr,
        &format!(
            "momo: {}: {}\n",
            js_str(error.get("code")),
            js_str(error.get("message"))
        ),
    );
    for step in error["nextSteps"].as_array().into_iter().flatten() {
        let argv: Vec<&str> = step["argv"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let shown = if argv.is_empty() {
            js_str(step.get("why"))
        } else {
            format!("`{}`", argv.join(" "))
        };
        put(io.stderr, &format!("Next step: {shown}\n"));
    }
    exit
}

fn usage_error(io: &mut Io, argv: &[String], json: bool, message: &str) -> i32 {
    put(
        io.stderr,
        &format!("momo: {message}\nRun `momo help` for the commands.\n"),
    );
    if json {
        let name = argv.first().map(String::as_str).unwrap_or_default();
        let known = spec(name).is_some() || crate::args::local_spec(name).is_some();
        let (reason, next) = if known && !message.starts_with("unknown command") {
            (
                "bad_arguments",
                vec![
                    next_step(&["momo", "help", name], "This command's usage."),
                    next_step(
                        &["momo", "agent-context", name, "--json"],
                        "Its flags as data.",
                    ),
                ],
            )
        } else {
            (
                "unknown_command",
                vec![
                    next_step(
                        &["momo", "agent-context", "--json"],
                        "Every command and flag as data.",
                    ),
                    next_step(&["momo", "help"], "The commands."),
                ],
            )
        };
        let shown = json!({ "ok": false, "error": {
            "code": "usage", "reason": reason, "message": message, "nextSteps": next,
        } });
        put(io.stdout, &format!("{shown}\n"));
    }
    EXIT_USAGE
}

pub fn run(argv: &[String], io: &mut Io) -> i32 {
    let wants_json = argv
        .iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--json");
    let command = match parse(argv) {
        Command::Usage(message) => return usage_error(io, argv, wants_json, &message),
        Command::Help(topic) => {
            put(io.stdout, &help_text(topic.as_deref()));
            return match topic {
                Some(topic)
                    if topic != "help"
                        && spec(&topic).is_none()
                        && crate::args::local_spec(&topic).is_none() =>
                {
                    EXIT_USAGE
                }
                _ => EXIT_OK,
            };
        }
        Command::Run(command) => *command,
    };
    let mut body = command.body.clone();
    // Inputs are read, bounded and checked here, before any socket: what Momo would refuse never leaves.
    let bad_input = |reason: &str, message: String, why: &str| {
        json!({
            "code": "usage",
            "reason": reason,
            "message": message,
            "nextSteps": [next_step(&[], why)],
        })
    };
    if let Some(target) = command.stdin {
        let bytes = match crate::input::read_bounded(io.stdin, "stdin") {
            Ok(bytes) => bytes,
            Err(bad) => {
                let error = bad_input(bad.reason, bad.message, "Send at most 1 MiB on stdin.");
                return refuse(io, command.json, error, EXIT_USAGE);
            }
        };
        let value = if target.json {
            let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
            match crate::json::parse(bytes) {
                Some(value) => value,
                None => {
                    let error = bad_input(
                        "bad_stdin_json",
                        "stdin is not valid JSON".into(),
                        "Pipe one JSON object, or give it as the argument.",
                    );
                    return refuse(io, command.json, error, EXIT_USAGE);
                }
            }
        } else {
            match crate::input::decode(&bytes, false) {
                Ok(text) if is_message(target.path) && text.trim().is_empty() => {
                    let error = bad_input(
                        "empty_input",
                        "stdin holds no text".into(),
                        "Pipe the message, or give it as the argument.",
                    );
                    return refuse(io, command.json, error, EXIT_USAGE);
                }
                Ok(text) => Value::String(text),
                Err(why) => {
                    let error = bad_input(
                        "not_text",
                        format!("stdin {why}"),
                        "Send UTF-8 text, or UTF-16 with its byte-order mark.",
                    );
                    return refuse(io, command.json, error, EXIT_USAGE);
                }
            }
        };
        set_path(&mut body, target.path, value);
    }
    if let Some(file) = &command.file {
        // `--x-file -` reads stdin above; only a real path reaches here.
        match crate::input::read_file(&file.path, &io.cwd) {
            Ok(text) if text.trim().is_empty() => {
                let error = bad_input(
                    "empty_input",
                    format!("{} holds no text", file.path),
                    "Write the message into the file first.",
                );
                return refuse(io, command.json, error, EXIT_USAGE);
            }
            Ok(text) => set_path(&mut body, file.target, Value::String(text)),
            Err(bad) => {
                let error = bad_input(
                    bad.reason,
                    bad.message,
                    "Name a UTF-8 text file of at most 1 MiB that exists, or - to read stdin.",
                );
                return refuse(io, command.json, error, EXIT_USAGE);
            }
        }
    }
    let size = serde_json::to_vec(&body).map_or(0, |line| line.len());
    if size > MAX_FRAME_BYTES - FRAME_HEADROOM {
        let error = bad_input(
            "request_too_large",
            format!("the request is {size} bytes; Momo takes at most {MAX_FRAME_BYTES} per line"),
            "Shorten the text, or put the long part in a file the session reads.",
        );
        return refuse(io, command.json, error, EXIT_USAGE);
    }
    if command.scope == Scope::Offline {
        return offline(&command, &body, io);
    }

    let session = session_of(&body);
    let mut conn = match connect(&command, io) {
        Ok(conn) => conn,
        Err(Opened::Refused(refused)) => return not_running(io, command.json, &refused),
        Err(Opened::HelloFailed(response)) => {
            return failure(io, command.json, response.get("error"), None);
        }
    };
    let method = body
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if method == "subscribe" {
        return follow(&mut conn, body, &command, io);
    }
    match argv.first().map(String::as_str) {
        Some("open") => put(
            io.stderr,
            "momo: Outside CLI caller; no opener session. Use momo_session_open inside a session to record the opener.\n",
        ),
        Some("send") => put(
            io.stderr,
            "momo: Outside CLI caller; no sender session. Use momo_session_send inside a session to record the sender.\n",
        ),
        _ => {}
    }
    let response = conn.request(body);
    if !truthy(response.get("ok")) {
        return failure(io, command.json, response.get("error"), session.as_deref());
    }
    let result = response.get("result");
    if method == "tool" && truthy(field(result, "isError")) {
        let text = js_str(field(result, "text"));
        if command.json {
            // The refusal every --json error is, with the tool's own `text` and `isError` kept beside it.
            let error = json!({ "code": "tool_error", "message": text });
            let shown = json!({
                "ok": false,
                "error": envelope(Some(&error), session.as_deref()),
                "text": text,
                "isError": true,
            });
            put(io.stdout, &format!("{shown}\n"));
        }
        put(io.stderr, &line(format!("momo: {text}")));
        return EXIT_FAILED;
    }
    if command.render != Render::Plain && method == "tool" {
        return worktrees(&command, &js_str(field(result, "text")), io);
    }
    if command.json {
        put(io.stdout, &format!("{}\n", stringify(result)));
    }
    if !command.json {
        put(io.stdout, &line(render(&method, result)));
    }
    EXIT_OK
}

/// `worktree ps|show`: the core's JSON document as a table or a resolved row.
fn worktrees(command: &RunCommand, text: &str, io: &mut Io) -> i32 {
    let Some(doc) = crate::json::parse(text.as_bytes()).filter(Value::is_object) else {
        put(
            io.stderr,
            &format!("momo: Momo answered something other than a worktree list: {text}\n"),
        );
        return EXIT_FAILED;
    };
    match &command.render {
        Render::WorktreeShow { selector, device } => {
            match crate::worktrees::resolve(&doc, selector, device.as_deref()) {
                Ok(row) => {
                    if command.json {
                        let shown = json!({
                            "worktree": row,
                            "partial": doc["partial"],
                            "notices": doc["notices"],
                        });
                        put(io.stdout, &format!("{shown}\n"));
                    } else {
                        put(io.stdout, &crate::worktrees::show_text(&row));
                        put(io.stdout, &crate::worktrees::notes(&doc));
                    }
                    EXIT_OK
                }
                Err(refusal) => refuse(io, command.json, refusal.error, EXIT_FAILED),
            }
        }
        _ => {
            if command.json {
                put(io.stdout, &format!("{doc}\n"));
            } else {
                put(io.stdout, &crate::worktrees::table(&doc));
            }
            EXIT_OK
        }
    }
}

/// The commands the CLI answers itself: `skills` and `agent-context` (which also asks a running Momo, if any).
fn offline(command: &RunCommand, body: &Map<String, Value>, io: &mut Io) -> i32 {
    match body.get("method").and_then(Value::as_str) {
        Some("skills") => {
            let shown = if body.get("action").and_then(Value::as_str) == Some("list") {
                Ok(crate::skills::list())
            } else {
                crate::skills::get(
                    body.get("topic")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    body.get("reference").and_then(Value::as_str),
                    truthy(body.get("references")),
                    truthy(body.get("full")),
                )
            };
            match shown {
                Ok(shown) => {
                    if command.json {
                        put(io.stdout, &format!("{}\n", shown.json));
                    } else {
                        put(io.stdout, &line(shown.text));
                    }
                    EXIT_OK
                }
                Err(missing) => {
                    let next: Vec<&str> = missing.next.iter().map(String::as_str).collect();
                    let error = json!({
                        "code": "not_found",
                        "reason": missing.code,
                        "message": missing.message,
                        "nextSteps": [next_step(&next, "What exists.")],
                    });
                    refuse(io, command.json, error, EXIT_FAILED)
                }
            }
        }
        _ => {
            let wanted: Vec<String> = body
                .get("commands")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let mut doc = crate::discovery::schema(&wanted);
            match probe(command, io, APP_PROBE_DEADLINE) {
                Ok(app) => {
                    doc["appConnected"] = true.into();
                    doc["app"] = app;
                }
                Err(Opened::Refused(refused)) => {
                    doc["appReason"] = refused.reason.into();
                    doc["appDetail"] = refused.message.into();
                }
                Err(Opened::HelloFailed(response)) => {
                    doc["appReason"] = "socket_denied".into();
                    doc["appDetail"] = js_str(field(response.get("error"), "message")).into();
                }
            }
            if command.json {
                put(io.stdout, &format!("{doc}\n"));
            } else {
                put(io.stdout, &crate::discovery::text(&doc));
            }
            EXIT_OK
        }
    }
}

/// How long `agent-context` waits for a running Momo, from connecting to its last answer.
pub const APP_PROBE_DEADLINE: std::time::Duration = std::time::Duration::from_millis(1_500);

/// What the running Momo offers (`app_context`), asked on a thread of its own so a Momo that accepts the connection
/// but never answers costs `deadline` and no more: past it the answer is `app_not_responding` and the thread, blocked
/// on that connection, ends with the process.
fn probe(command: &RunCommand, io: &Io, deadline: std::time::Duration) -> Result<Value, Opened> {
    let (endpoint, hello) = hello_for(command, io).map_err(Opened::Refused)?;
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let answer = open(&endpoint.path, hello).map(|mut conn| app_context(&mut conn));
        let _ = tell.send(answer);
    });
    match told.recv_timeout(deadline) {
        Ok(answer) => answer,
        Err(_) => Err(Opened::Refused(Refused {
            reason: "app_not_responding",
            message: format!(
                "Momo took the connection but did not answer within {} ms",
                deadline.as_millis()
            ),
        })),
    }
}

/// What the running Momo offers this caller now: its app actions and paired devices.
fn app_context(conn: &mut Conn) -> Value {
    let mut ask = |tool: &str, args: Value| -> Result<String, String> {
        let mut body = Map::new();
        body.insert("method".into(), "tool".into());
        body.insert("tool".into(), tool.into());
        body.insert("args".into(), args);
        let response = conn.request(body);
        if !truthy(response.get("ok")) {
            return Err(js_str(field(response.get("error"), "message")));
        }
        let result = response.get("result");
        let text = js_str(field(result, "text"));
        if truthy(field(result, "isError")) {
            Err(text)
        } else {
            Ok(text)
        }
    };
    let actions = ask("momo_app_list", json!({}));
    let devices = ask("momo_app", json!({ "action": "remote.devices" }));
    let errors: Vec<String> = [&actions, &devices]
        .iter()
        .filter_map(|answer| answer.as_ref().err().cloned())
        .collect();
    json!({
        "actions": actions.map(|text| crate::discovery::app_actions(&text)).unwrap_or_default(),
        "devices": devices.map(|text| crate::discovery::devices(&text)).unwrap_or(Value::Null),
        "error": if errors.is_empty() { Value::Null } else { json!(errors.join("; ")) },
    })
}

enum Opened {
    Refused(Refused),
    HelloFailed(Frame),
}

fn connect(command: &RunCommand, io: &Io) -> Result<Conn, Opened> {
    let (endpoint, hello) = hello_for(command, io).map_err(Opened::Refused)?;
    open(&endpoint.path, hello)
}

/// The endpoint to reach and the hello to say there; reading them needs `io`, the rest does not.
fn hello_for(command: &RunCommand, io: &Io) -> Result<(crate::endpoint::Endpoint, Frame), Refused> {
    let endpoint = read_endpoint(command.socket.as_deref(), io).map_err(Refused::of)?;
    let caller = command
        .caller
        .as_deref()
        .or(io.env.get(CONTROL_CALLER_ENV).map(String::as_str))
        .filter(|name| is_caller_name(name));
    let mut hello = Map::new();
    hello.insert("method".into(), "hello".into());
    hello.insert("token".into(), endpoint.token.clone().into());
    hello.insert("protocol".into(), CONTROL_PROTOCOL_VERSION.into());
    if let Some(caller) = caller {
        hello.insert("caller".into(), caller.into());
    }
    hello.insert("cwd".into(), io.cwd.clone().into());
    Ok((endpoint, hello))
}

fn open(path: &str, hello: Frame) -> Result<Conn, Opened> {
    let mut conn = Conn::open(path).map_err(|e| {
        Opened::Refused(Refused {
            reason: if e.kind() == std::io::ErrorKind::PermissionDenied {
                "socket_denied"
            } else {
                "app_not_running"
            },
            message: format!("Momo is not running ({e})"),
        })
    })?;
    let response = conn.request(hello);
    if truthy(response.get("ok")) {
        Ok(conn)
    } else {
        Err(Opened::HelloFailed(response))
    }
}

/// `events`: one line per event frame until an error frame, the end of the stream, or Ctrl-C (exit 0).
fn follow(conn: &mut Conn, body: Frame, command: &RunCommand, io: &mut Io) -> i32 {
    if io.exit_on_interrupt {
        crate::sys::exit_on_interrupt();
    }
    let id = conn.send(body);
    let mut answered = false;
    while let Some(frame) = id.and_then(|_| conn.next_frame()) {
        if frame.contains_key("sub") {
            if let Some(error) = frame.get("error") {
                let lost = match (
                    field(Some(error), "code").and_then(Value::as_str),
                    error.get("lost"),
                ) {
                    (Some("events_lost"), Some(lost)) => format!(" ({} lost)", js_str(Some(lost))),
                    _ => String::new(),
                };
                let mut shown = Map::new();
                if let Some(code) = error.get("code") {
                    shown.insert("code".into(), code.clone());
                }
                shown.insert(
                    "message".into(),
                    (js_str(error.get("message")) + &lost).into(),
                );
                return failure(io, command.json, Some(&Value::Object(shown)), None);
            }
            let event = frame.get("event");
            let text = if command.json {
                stringify(event)
            } else {
                format_event(event)
            };
            // Nobody reads the events any more (`momo events | head`): stop instead of running on unseen.
            let line = format!("{text}\n");
            if io
                .stdout
                .write_all(line.as_bytes())
                .and_then(|()| io.stdout.flush())
                .is_err()
            {
                return EXIT_OK;
            }
        } else if let Some(id) = id
            && is_response_to(&frame, id)
        {
            answered = true;
            if !truthy(frame.get("ok")) {
                return failure(io, command.json, frame.get("error"), None);
            }
        }
    }
    put(io.stderr, "momo: Momo closed the connection\n");
    if !answered {
        let response = gone(id.unwrap_or(0));
        failure(io, command.json, response.get("error"), None);
    }
    EXIT_NOT_RUNNING
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_each_event() {
        let cases = [
            (
                json!({ "type": "session_state", "session": "s", "title": "T", "state": "idle", "previous": null }),
                "session_state s - -> idle  T",
            ),
            (
                json!({ "type": "session_state", "session": "s", "title": "T", "state": "idle", "previous": "working" }),
                "session_state s working -> idle  T",
            ),
            (
                json!({ "type": "ask", "session": "s", "title": "T", "requestId": "r", "text": "pick\n  one\tplease" }),
                "ask s r  T: pick one please",
            ),
            (
                json!({ "type": "turn_finished", "session": "s", "title": "T", "stopReason": "stop" }),
                "turn_finished s stop  T",
            ),
            (
                json!({ "type": "session_closed", "session": "s" }),
                "session_closed s",
            ),
            (
                json!({ "type": "report", "to": "p", "text": "done\n\nall" }),
                "report to p: done all",
            ),
            (json!({ "type": "other" }), "undefined"),
        ];
        for (event, want) in cases {
            assert_eq!(format_event(Some(&event)), want);
        }
    }

    #[test]
    fn renders_results() {
        let wait = json!({ "session": "s", "title": "T", "state": "idle", "matched": "settled", "stopReason": "stop" });
        assert_eq!(
            render("wait", Some(&wait)),
            "s  idle  T  (settled, stop reason stop)"
        );
        let sent = json!({ "receipt": "queued", "waited": { "session": "s", "title": "T", "state": "blocked", "matched": "blocked" } });
        assert_eq!(
            render("send", Some(&sent)),
            "queued\ns  blocked  T  (blocked)"
        );
        assert_eq!(
            render(
                "state",
                Some(&json!({ "session": "s", "title": 5, "state": "idle" }))
            ),
            "s  idle  5"
        );
    }

    #[test]
    fn sets_a_nested_path() {
        let mut body = Map::new();
        body.insert("args".into(), 1.into());
        set_path(&mut body, &["args", "a", "b"], "x".into());
        assert_eq!(
            Value::Object(body),
            json!({ "args": { "a": { "b": "x" } } })
        );
    }
}

#[cfg(all(test, unix))]
mod end_to_end {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread::JoinHandle;
    use std::{fs, process};

    struct Fake {
        dir: PathBuf,
        socket: PathBuf,
        server: JoinHandle<Vec<Value>>,
    }

    /// A server speaking the protocol: `reply` gives the lines that answer each request after `hello`.
    fn serve(token: &'static str, reply: impl Fn(&Value) -> Vec<Value> + Send + 'static) -> Fake {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "momo-cli-{}-{}",
            process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let socket = dir.join("s.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(
            dir.join("endpoint.json"),
            json!({ "version": 1, "socket": socket, "pid": process::id() }).to_string(),
        )
        .unwrap();
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(dir.join("token"))
            .and_then(|mut f| f.write_all(b"tok\n"))
            .unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            let mut seen = Vec::new();
            for text in BufReader::new(stream).lines() {
                let Ok(text) = text else { break };
                let request: Value = serde_json::from_str(&text).unwrap();
                seen.push(request.clone());
                let id = request["id"].clone();
                let answers = if request["method"] == "hello" {
                    if request["token"] == token {
                        vec![json!({ "id": id, "ok": true, "result": {} })]
                    } else {
                        vec![
                            json!({ "id": id, "ok": false, "error": { "code": "unauthorized", "message": "bad token" } }),
                        ]
                    }
                } else {
                    reply(&request)
                };
                for answer in answers {
                    if writeln!(writer, "{answer}").is_err() {
                        break;
                    }
                }
            }
            seen
        });
        Fake {
            dir,
            socket,
            server,
        }
    }

    impl Fake {
        fn finish(self) -> Vec<Value> {
            let seen = self.server.join().unwrap();
            let _ = fs::remove_dir_all(&self.dir);
            seen
        }
    }

    struct Ran {
        code: i32,
        out: String,
        err: String,
    }

    fn invoke(argv: &[&str], dir: &Path, env: &[(&str, &str)], uid: Option<u32>) -> Ran {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut stdin: &[u8] = b"from stdin\n";
        let mut vars: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        vars.insert("MOMO_CONTROL_DIR".into(), dir.display().to_string());
        let argv: Vec<String> = argv.iter().map(|a| a.to_string()).collect();
        let code = run(
            &argv,
            &mut Io {
                stdout: &mut out,
                stderr: &mut err,
                stdin: &mut stdin,
                env: vars,
                platform: if cfg!(target_os = "macos") {
                    "darwin"
                } else {
                    "linux"
                },
                home: dir.to_path_buf(),
                cwd: dir.display().to_string(),
                uid,
                exit_on_interrupt: false,
            },
        );
        Ran {
            code,
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
        }
    }

    fn me() -> Option<u32> {
        crate::sys::uid()
    }

    fn answer(result: Value) -> impl Fn(&Value) -> Vec<Value> + Send + 'static {
        move |request| vec![json!({ "id": request["id"], "ok": true, "result": result })]
    }

    #[test]
    fn prints_a_tools_text_and_sends_the_caller_and_cwd() {
        let fake = serve(
            "tok",
            answer(json!({ "text": "two sessions", "isError": false })),
        );
        let dir = fake.dir.clone();
        let ran = invoke(
            &["sessions", "--limit", "5"],
            &dir,
            &[("MOMO_CALLER", "ci")],
            me(),
        );
        let seen = fake.finish();
        assert_eq!(
            (ran.code, ran.out.as_str(), ran.err.as_str()),
            (0, "two sessions\n", "")
        );
        assert_eq!(
            seen,
            vec![
                json!({ "method": "hello", "token": "tok", "protocol": 1, "caller": "ci", "cwd": dir.display().to_string(), "id": 1 }),
                json!({ "method": "tool", "tool": "momo_sessions", "args": { "limit": 5 }, "id": 2 }),
            ]
        );
        assert_eq!(
            serde_json::to_string(&seen[1]).unwrap(),
            r#"{"method":"tool","tool":"momo_sessions","args":{"limit":5},"id":2}"#
        );
    }

    #[test]
    fn shows_an_error_response_with_json() {
        let fake = serve("tok", |request| {
            vec![
                json!({ "id": request["id"], "ok": false, "error": { "code": "agent_blocked", "message": "waits on the person" } }),
            ]
        });
        let ran = invoke(&["send", "s", "hi", "--json"], &fake.dir.clone(), &[], me());
        fake.finish();
        assert_eq!(ran.code, 1);
        // Momo's code and message as before, with the reason and next steps every refusal carries.
        let shown: Value = serde_json::from_str(ran.out.trim_end()).unwrap();
        assert_eq!(shown["ok"], false);
        assert_eq!(shown["error"]["code"], "agent_blocked");
        assert_eq!(shown["error"]["message"], "waits on the person");
        assert_eq!(shown["error"]["reason"], "agent_blocked");
        assert_eq!(
            shown["error"]["nextSteps"][1]["argv"],
            json!(["momo", "state", "s"])
        );
        assert!(ran.err.contains("momo_session_send"));
        assert!(
            ran.err
                .ends_with("momo: agent_blocked: waits on the person\n")
        );
    }

    #[test]
    fn exits_3_when_the_token_is_refused() {
        let fake = serve("other", answer(json!({})));
        let ran = invoke(&["sessions"], &fake.dir.clone(), &[], me());
        let seen = fake.finish();
        assert_eq!((ran.code, ran.out.as_str()), (3, ""));
        assert_eq!(ran.err, "momo: unauthorized: bad token\n");
        assert_eq!(seen.len(), 1);
    }

    #[test]
    fn exits_1_when_the_tool_reports_a_failure() {
        let fake = serve(
            "tok",
            answer(json!({ "text": "no such session", "isError": true })),
        );
        let ran = invoke(&["merge", "x", "--json"], &fake.dir.clone(), &[], me());
        fake.finish();
        assert_eq!(ran.code, 1);
        let shown: Value = serde_json::from_str(ran.out.trim_end()).unwrap();
        // The tool's own `text` and `isError` stay beside the refusal every --json error is.
        assert_eq!(shown["text"], "no such session");
        assert_eq!(shown["isError"], true);
        assert_eq!(shown["error"]["code"], "tool_error");
        assert_eq!(shown["error"]["message"], "no such session");
        assert_eq!(shown["error"]["reason"], "tool_refused");
        assert_eq!(ran.err, "momo: no such session\n");
    }

    #[test]
    fn open_keeps_json_on_stdout_and_explains_the_missing_opener_on_stderr() {
        let result = json!({ "text": "opened", "isError": false });
        let fake = serve("tok", answer(result.clone()));
        let ran = invoke(&["open", "--json"], &fake.dir, &[], me());
        let seen = fake.finish();
        assert_eq!(seen[1]["tool"], "momo_session_open");
        assert_eq!((ran.code, ran.out), (0, format!("{result}\n")));
        assert_eq!(ran.err.lines().count(), 1);
        assert!(ran.err.contains("momo_session_open"));
    }

    #[test]
    fn reads_a_message_from_stdin() {
        let fake = serve("tok", answer(json!({ "receipt": "queued" })));
        let ran = invoke(&["send", "s1", "-"], &fake.dir.clone(), &[], me());
        let seen = fake.finish();
        assert_eq!((ran.code, ran.out.as_str()), (0, "queued\n"));
        assert_eq!(ran.err.lines().count(), 1);
        assert!(ran.err.contains("momo_session_send"));
        assert_eq!(
            serde_json::to_string(&seen[1]).unwrap(),
            r#"{"method":"send","session":"s1","message":"from stdin","id":2}"#
        );
    }

    #[test]
    fn prints_the_raw_result_with_json() {
        let fake = serve("tok", |request| {
            let text = format!(
                r#"{{"id":{},"ok":true,"result":{{"z":1.50,"a":[100]}}}}"#,
                request["id"]
            );
            vec![serde_json::from_str(&text).unwrap()]
        });
        let ran = invoke(&["state", "s", "--json"], &fake.dir.clone(), &[], me());
        fake.finish();
        assert_eq!(
            (ran.code, ran.out.as_str()),
            (0, "{\"z\":1.50,\"a\":[100]}\n")
        );
    }

    #[test]
    fn streams_events_until_events_lost() {
        let fake = serve("tok", |request| {
            let id = &request["id"];
            vec![
                json!({ "sub": id, "seq": 1, "event": { "type": "turn_finished", "session": "s", "title": "T", "stopReason": "stop" } }),
                json!({ "id": id, "ok": true, "result": {} }),
                json!({ "sub": id, "error": { "code": "events_lost", "message": "too slow", "lost": 4 } }),
            ]
        });
        let ran = invoke(&["events"], &fake.dir.clone(), &[], me());
        fake.finish();
        assert_eq!(ran.code, 1);
        assert_eq!(ran.out, "turn_finished s stop  T\n");
        assert_eq!(ran.err, "momo: events_lost: too slow (4 lost)\n");
    }

    #[test]
    fn never_sends_the_token_to_another_users_socket() {
        let fake = serve("tok", answer(json!({})));
        let ran = invoke(&["sessions"], &fake.dir.clone(), &[], me().map(|u| u + 1));
        drop(UnixStream::connect(&fake.socket).unwrap());
        let seen = fake.finish();
        assert_eq!(ran.code, 3);
        assert!(
            ran.err.starts_with("momo: refused: socket folder "),
            "{}",
            ran.err
        );
        assert_eq!(seen, Vec::<Value>::new());
    }

    #[test]
    fn refuses_in_a_session_hosted_for_another_device() {
        let fake = serve("tok", answer(json!({})));
        let ran = invoke(
            &["sessions", "--json"],
            &fake.dir.clone(),
            &[("MOMO_CONTROL_OFF", "1")],
            me(),
        );
        drop(UnixStream::connect(&fake.socket).unwrap());
        assert_eq!(fake.finish(), Vec::<Value>::new());
        assert_eq!(ran.code, 3);
        assert!(ran.err.contains("another device"));
        let shown: Value = serde_json::from_str(ran.out.trim_end()).unwrap();
        assert_eq!(shown["ok"], false);
        assert_eq!(shown["error"]["code"], "unavailable");
        assert_eq!(shown["error"]["message"], "Momo is not running");
        assert_eq!(shown["error"]["reason"], "control_off");
    }

    #[test]
    fn exits_3_when_not_running() {
        let dir = std::env::temp_dir().join(format!("momo-cli-none-{}", process::id()));
        let ran = invoke(&["sessions"], &dir, &[], me());
        assert_eq!(ran.code, 3);
        assert!(ran.err.contains("not running"));
    }

    #[test]
    fn says_why_the_socket_did_not_start() {
        let dir = std::env::temp_dir().join(format!("momo-cli-failed-{}", process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(crate::protocol::START_FAILURE_FILE),
            "listen EADDRINUSE: address already in use\n",
        )
        .unwrap();
        let ran = invoke(&["sessions"], &dir, &[], me());
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(ran.code, 3);
        assert!(
            ran.err.ends_with(
                "its control socket did not start: listen EADDRINUSE: address already in use\n"
            ),
            "{}",
            ran.err
        );
    }
}
