//! The TypeScript server's behaviour, replayed: rows captured from `src/main/control-socket/{server,router,events}.ts`
//! before they were deleted (`captured.json`), run here against a stand-in for main. `lines`: what a connection sends
//! and what it gets back, through `conn` on an in-memory stream. `waits` and `sends`: the router on a paused clock.
//! `hub` (in `events.rs`), `callers`, `numbers` and `absolute` (in `js.rs`): the pure parts.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

use super::conn::{self, Serving};
use super::events::Sink;
use super::frame::Frame;
use super::link::{Ask, Link, Push};
use super::router::{self, Connection};
use super::{Activity, Caller, PushParams, SessionState, Tuning, View};
use crate::fs::disk::make_temp_dir;

#[cfg(unix)]
#[test]
fn external_development_socket_paths_fit_with_a_long_multibyte_temp_root() {
    // Isolate the environment from other concurrent tests. Neither the scratch receipt
    // nor any development root should have to move to fit a Unix socket.
    let root = format!("/Volumes/BACKUP/{}/work", "작업".repeat(16));
    if std::env::var("TMPDIR").as_deref() != Ok(&root) {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("external_development_socket_paths_fit_with_a_long_multibyte_temp_root")
            .env("TMPDIR", &root)
            .env("MOMO_SCRATCH_DIR", &root)
            .env("MOMO_WORKSPACES_HOME", &root)
            .env("MOMO_CHECKS_DIR", &root)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let endpoint = super::launch::endpoint(&root, false, Some(501)).unwrap();
    let bridge = crate::sidecar::bridge::new_address().unwrap();
    for address in [&endpoint.socket, &bridge] {
        assert!(address.len() < 104, "{address}");
        assert!(!address.starts_with(&root));
    }
    let listener = std::os::unix::net::UnixListener::bind(&bridge).unwrap();
    std::fs::remove_file(&bridge).unwrap();
    drop(listener);
    assert!(super::socket_temp_path("../escape.sock").is_err());
    assert!(super::socket_temp_path(&"x".repeat(104)).is_err());
    assert_eq!(std::env::temp_dir(), std::path::Path::new(&root));
}

/// A table of `captured.json`.
pub fn captured(table: &str) -> Vec<Value> {
    let rows: Value = serde_json::from_str(include_str!("captured.json")).unwrap();
    rows[table].as_array().unwrap().clone()
}

pub fn state_of(value: &Value) -> SessionState {
    serde_json::from_value(value.clone()).unwrap()
}

#[test]
fn resolved_and_watched_states_match_the_control_backend() {
    for (status, busy, resuming, ask, expected) in [
        ("ready", false, false, false, "idle"),
        ("asleep", false, false, false, "idle"),
        ("running", false, false, false, "idle"),
        ("ready", true, false, false, "working"),
        ("ready", false, true, false, "working"),
        ("starting", true, false, false, "starting"),
        ("restarting", false, false, false, "starting"),
        ("waiting", false, true, false, "starting"),
        ("error", true, false, false, "stopped"),
        ("exited", false, true, false, "stopped"),
        ("error", true, false, true, "blocked"),
    ] {
        let answer = json!({"session":"t", "title":"task title", "state":expected});
        let mut raw = json!({
            "tabId":"t", "title":"", "task":"task title", "status":status, "busy":busy, "resuming":resuming
        });
        if ask {
            raw["asks"] = json!([{"id":"q", "request":{"title":"private question"}}]);
        }
        let tab: super::ControlTab = serde_json::from_value(raw).unwrap();
        assert_eq!(json!(View::from(tab)), answer);
        let mut facts = json!({
            "tabId":"t", "title":"task title", "status":status, "busy":busy, "resuming":resuming,
            "hasAsk":ask, "hidden":false, "usageTotal":42
        });
        let snapshot = |raw| {
            serde_json::from_value::<PushParams>(json!({
                "server": 1, "seq": 2, "kind": "views", "tabs": [raw], "revision": 3
            }))
            .unwrap()
            .tabs
            .unwrap()
            .pop()
            .unwrap()
            .visible()
        };
        assert_eq!(json!(snapshot(facts.clone()).unwrap()), answer);
        facts["hidden"] = json!(true);
        assert!(snapshot(facts).is_none());
    }
}

/// What main's fake backend was in the TypeScript's tests: sessions by name, in the order they were added.
#[derive(Default)]
struct Sessions(Vec<View>);

impl Sessions {
    fn add(&mut self, session: &str, state: SessionState) {
        self.0.push(View {
            session: session.to_owned(),
            title: format!("title of {session}"),
            state,
        });
    }

    fn set(&mut self, session: &str, state: SessionState) {
        if let Some(view) = self.0.iter_mut().find(|view| view.session == session) {
            view.state = state;
        }
    }

    fn get(&self, session: &str) -> Option<&View> {
        self.0.iter().find(|view| view.session == session)
    }
}

fn view_json(view: &View) -> String {
    json!({ "session": view.session, "title": view.title, "state": view.state }).to_string()
}

/// One step a row's script takes on main's side: `=state`, `x` (the session goes), `!type[:stopReason][@tab]`.
#[derive(Clone)]
enum Op {
    State(SessionState),
    Remove,
    Fire(Activity),
    Advance(u64),
}

fn ops(value: &Value) -> Vec<Op> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|op| {
            let op = op.as_str().unwrap();
            if let Some(state) = op.strip_prefix('=') {
                Op::State(state_of(&json!(state)))
            } else if op == "x" {
                Op::Remove
            } else if let Some(ms) = op.strip_prefix('+') {
                Op::Advance(ms.parse().unwrap())
            } else {
                let fired = op.strip_prefix('!').unwrap();
                let (fired, tab) = fired.split_once('@').unwrap_or((fired, "t1"));
                let (kind, stop_reason) = match fired.split_once(':') {
                    Some((kind, reason)) => (kind, Some(reason.to_owned())),
                    None => (fired, None),
                };
                Op::Fire(Activity {
                    kind: kind.to_owned(),
                    tab_id: tab.to_owned(),
                    request_id: (kind == "ask").then(|| "q1".to_owned()),
                    text: (kind == "ask").then(|| "Proceed?".to_owned()),
                    stop_reason,
                })
            }
        })
        .collect()
}

/// The stand-in for main: it answers the core's asks from `sessions` and tells what its script does, each as a
/// numbered push, in the order main's control backend (`src/main/control-socket/backend.ts`) sends them.
struct Main {
    link: Arc<Link>,
    asks: mpsc::UnboundedReceiver<Ask>,
    sessions: Sessions,
    seq: u64,
    watching: bool,
    /// What the session does while main resolves a name, and while it runs the send tool.
    during_resolve: Vec<Op>,
    during_run: Vec<Op>,
    /// How a tool call ends: an outcome, `never`, `throw`; none runs the row's default.
    run: Value,
    calls: Vec<Value>,
    resolves: Vec<Value>,
    /// The side-panel terminals main lists (`Ask::Terminals`), and how many lists it was asked for.
    terminals: Vec<FakeTerminal>,
    terminal_asks: usize,
    /// The control tools turned off (Settings), and the sessions the user hid from agents since.
    off: bool,
    hidden: Vec<String>,
    /// The names main was asked to look up (`Ask::Lookup`, read only).
    lookups: Vec<Value>,
}

/// A terminal as the stand-in main keeps it: its whole stream, and from where its scrollback is still kept.
#[derive(Clone)]
struct FakeTerminal {
    id: &'static str,
    tab: &'static str,
    stream: String,
    kept_from: u64,
    exited: bool,
    exit_code: Option<i64>,
    /// Which run of its shell this is (a restart makes a new one), and why its shell never started.
    incarnation: &'static str,
    error: Option<&'static str>,
}

impl FakeTerminal {
    fn row(&self, from: Option<u64>) -> Value {
        let units: Vec<u16> = self.stream.encode_utf16().collect();
        let end = units.len() as u64;
        let (output, gap) = match from {
            None => (String::new(), false),
            Some(from) => {
                let start = from.clamp(self.kept_from, end);
                (
                    String::from_utf16(&units[start as usize..]).unwrap(),
                    from < self.kept_from,
                )
            }
        };
        json!({
            "terminal": self.id, "tab": self.tab, "sessionTitle": format!("title of {}", self.tab),
            "shell": "pwsh", "exited": self.exited, "exitCode": self.exit_code,
            "offset": end, "output": output, "gap": gap,
            "incarnation": self.incarnation, "error": self.error,
        })
    }
}

impl Main {
    fn new(tuning: Tuning) -> Main {
        let (sender, asks) = mpsc::unbounded_channel();
        let link = Link::new(tuning, move |ask| {
            let _ = sender.send(ask);
        });
        Main {
            link,
            asks,
            sessions: Sessions::default(),
            seq: 0,
            watching: false,
            during_resolve: Vec::new(),
            during_run: Vec::new(),
            run: Value::Null,
            calls: Vec::new(),
            resolves: Vec::new(),
            terminals: Vec::new(),
            terminal_asks: 0,
            off: false,
            hidden: Vec::new(),
            lookups: Vec::new(),
        }
    }

    fn push(&mut self, push: Push) {
        self.seq += 1;
        let views = self.watching.then(|| self.sessions.0.clone());
        self.link.apply(self.seq, push, views);
    }

    fn apply(&mut self, op: &Op) {
        match op {
            Op::State(state) => self.sessions.set("t1", *state),
            Op::Remove => self.sessions.0.retain(|view| view.session != "t1"),
            Op::Fire(activity) => {
                if self.watching {
                    self.push(Push::Activity(activity.clone()));
                }
            }
            Op::Advance(_) => unreachable!("time passes outside main"),
        }
    }

    /// Answers every ask the core has sent so far.
    fn serve(&mut self) {
        while let Ok(ask) = self.asks.try_recv() {
            match ask {
                Ask::Watch { on } => {
                    self.watching = on;
                    if on {
                        self.push(Push::Views);
                    }
                }
                Ask::Poll => self.push(Push::Views),
                Ask::Release { .. } => {}
                Ask::Terminals { call, query, .. } => {
                    self.terminal_asks += 1;
                    let query: Value = serde_json::from_str(query.get()).unwrap();
                    let rows: Vec<Value> = self
                        .terminals
                        .iter()
                        .filter(|terminal| query["tab"].is_null() || query["tab"] == terminal.tab)
                        .map(|terminal| terminal.row(query["offsets"][terminal.id].as_u64()))
                        .collect();
                    self.push(Push::Reply {
                        call,
                        result: Ok(raw(json!({ "terminals": rows }).to_string())),
                        began: None,
                    });
                }
                Ask::Lookup { call, name, .. } => {
                    let name: Option<String> =
                        name.map(|name| serde_json::from_str(name.get()).unwrap());
                    self.lookups.push(json!(name));
                    let refused = |code: &str, message: String| json!({ "refused": { "code": code, "message": message } });
                    let answer = match name {
                        _ if self.off => {
                            refused("control_off", "Momo control tools are turned off".into())
                        }
                        None => json!({}),
                        Some(name) if self.hidden.contains(&name) => refused(
                            "session_not_found",
                            "The user hid this session from other agents.".into(),
                        ),
                        Some(name) if self.sessions.get(&name).is_some() => json!({ "tab": name }),
                        Some(name) => {
                            refused("session_not_found", format!("No session named \"{name}\"."))
                        }
                    };
                    self.push(Push::Reply {
                        call,
                        result: Ok(raw(answer.to_string())),
                        began: None,
                    });
                }
                Ask::Resolve { call, caller, name } => {
                    let name: String = serde_json::from_str(name.get()).unwrap();
                    self.resolves
                        .push(json!({ "caller": *caller, "name": name }));
                    for op in std::mem::take(&mut self.during_resolve) {
                        self.apply(&op);
                    }
                    let result = match self.sessions.get(&name) {
                        Some(view) => Ok(raw(view_json(view))),
                        None => Err(format!("No session \"{name}\" is open")),
                    };
                    self.push(Push::Reply {
                        call,
                        result,
                        began: None,
                    });
                }
                Ask::Run {
                    call,
                    caller,
                    tool,
                    args,
                } => {
                    let began = self.seq;
                    let tool: String = serde_json::from_str(tool.get()).unwrap();
                    let spelled = args
                        .as_ref()
                        .map_or_else(|| "undefined".to_owned(), |args| args.get().to_owned());
                    let args: Option<Value> =
                        args.map(|args| serde_json::from_str(args.get()).unwrap());
                    for op in std::mem::take(&mut self.during_run) {
                        self.apply(&op);
                    }
                    let outcome = match &self.run {
                        Value::String(never) if never == "never" => continue,
                        Value::String(_) => Err("boom".to_owned()),
                        Value::Object(_) => Ok(self.run.clone()),
                        _ if tool == "throw" => Err("boom".to_owned()),
                        _ if tool == "momo_session_send" => {
                            Ok(json!({ "text": format!("sent {spelled}"), "isError": false }))
                        }
                        _ => Ok(
                            json!({ "text": format!("ran {tool} {spelled}"), "isError": tool == "fail" }),
                        ),
                    };
                    if let Ok(outcome) = &outcome {
                        let mut call = json!({
                            "caller": *caller, "tool": tool,
                            "text": outcome["text"], "isError": outcome["isError"],
                        });
                        if let Some(args) = args {
                            call["args"] = args;
                        }
                        self.calls.push(call);
                    }
                    self.push(Push::Reply {
                        call,
                        result: outcome.map(|outcome| {
                            raw(format!(
                                "{{\"text\":{},\"isError\":{}}}",
                                outcome["text"], outcome["isError"]
                            ))
                        }),
                        began: Some(began),
                    });
                }
            }
        }
    }
}

fn raw(text: String) -> Box<serde_json::value::RawValue> {
    serde_json::value::RawValue::from_string(text).unwrap()
}

/// Lets every task that can run now run to where it waits.
async fn settle() {
    for _ in 0..40 {
        tokio::task::yield_now().await;
    }
}

struct Nowhere;

impl Sink for Nowhere {
    fn write(&self, _line: String) -> bool {
        true
    }
}

/// A row of `waits` or `sends`: `[request, start, duringResolve, duringRun, run, after, response]`. The request runs
/// through the router while the stand-in main plays the script; `response` is what the TypeScript router answered at
/// the script's end, or `pending`.
async fn scenario(row: &Value) -> String {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", state_of(&row[1]));
    main.sessions.add("other", SessionState::Idle);
    main.during_resolve = ops(&row[2]);
    main.during_run = ops(&row[3]);
    main.run = if row[4].is_null() {
        json!({ "text": "sent", "isError": false })
    } else {
        row[4].clone()
    };
    let mut request = row[0].clone();
    request["id"] = json!(1);
    let frame = Frame::parse(&request.to_string()).unwrap();
    let connection = Connection {
        caller: Arc::new(Caller {
            local_session: None,
            id: "outside:cli#1".into(),
            name: "cli".into(),
            title: "outside process \"cli\" (self-declared)".into(),
            cwd: "/tmp".into(),
        }),
        number: 1,
        sink: Arc::new(Nowhere),
    };
    let mut answering = tokio::spawn(router::handle(
        Arc::clone(&main.link),
        connection,
        "1".into(),
        frame,
    ));
    // Asks are answered until none comes; time moves only where the script says.
    async fn quiesce(main: &mut Main) {
        loop {
            settle().await;
            if main.asks.is_empty() {
                return;
            }
            main.serve();
        }
    }
    quiesce(&mut main).await;
    for op in ops(&row[5]) {
        match op {
            Op::Advance(ms) => {
                // No state changes between beats: let main answer each poll before advancing farther.
                let mut left = ms;
                while left > 0 {
                    let step = left.min(500);
                    tokio::time::advance(Duration::from_millis(step)).await;
                    quiesce(&mut main).await;
                    left -= step;
                }
            }
            op => {
                main.apply(&op);
                quiesce(&mut main).await;
            }
        }
    }
    let answer = if answering.is_finished() {
        match (&mut answering).await.unwrap() {
            Ok(result) => conn::ok_line("1", &result),
            Err(failure) => conn::error_line("1", failure.code, &failure.message),
        }
        .trim_end()
        .to_owned()
    } else {
        "pending".to_owned()
    };
    // The connection closes: nothing of the request stays behind, and main is told to stop watching.
    if !answering.is_finished() {
        answering.abort();
        let _ = answering.await;
    }
    settle().await;
    main.serve();
    assert!(!main.watching, "main still watched after {row}");
    answer
}

async fn replay(table: &str, expected_rows: usize) {
    let rows = captured(table);
    assert_eq!(rows.len(), expected_rows);
    let mut wrong = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let answer = scenario(row).await;
        if answer != row[6].as_str().unwrap() {
            wrong.push(format!("{table}[{index}] {row}\n   got {answer}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} rows differ:\n{}",
        wrong.len(),
        rows.len(),
        wrong[..wrong.len().min(12)].join("\n")
    );
}

/// `#[tokio::test(start_paused = true)]` without the I/O driver: a replay only yields and moves the clock, and a
/// driver polled at each of its yields took most of its run. Anything that needs I/O panics here instead.
fn paused_without_io() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap()
}

#[test]
fn waits_answer_as_the_typescript_router_did() {
    paused_without_io().block_on(replay("waits", 487));
}

#[test]
fn sends_answer_as_the_typescript_router_did() {
    paused_without_io().block_on(replay("sends", 907));
}

/// `<DIR>` and `<HOME>` in a captured row are a real folder and the caller's home here.
fn placed(text: &str, dir: &str, home: &str, json_depth: usize) -> String {
    let spell = |path: &str| {
        let mut spelled = path.to_owned();
        for _ in 0..json_depth {
            let quoted = serde_json::to_string(&spelled).unwrap();
            spelled = quoted[1..quoted.len() - 1].to_owned();
        }
        spelled
    };
    text.replace("<DIR>", &spell(dir))
        .replace("<HOME>", &spell(home))
}

fn place_value(value: &Value, dir: &str, home: &str) -> Value {
    serde_json::from_str(&placed(&value.to_string(), dir, home, 1)).unwrap()
}

#[tokio::test]
async fn a_revoked_session_cannot_reuse_its_authenticated_mcp_connection() {
    authenticated_connection_ends(65901, |epoch| {
        epoch.send_replace(2);
    })
    .await;
}

#[tokio::test]
async fn revoking_a_lane_closes_an_already_authenticated_connection() {
    authenticated_connection_ends(65902, drop).await;
}

async fn authenticated_connection_ends(id: u64, revoke: impl FnOnce(Arc<super::session::Epoch>)) {
    use tokio::io::AsyncBufReadExt as _;
    let lane = format!("worker-lease-{id}");
    let mut spec = crate::agent::SessionSpec::new(&lane, ".");
    spec.hosted = true;
    spec.backend = Some(crate::agent::BackendId::ProviderCli(
        crate::agent::ProviderCliKind::Codex,
    ));
    spec.env.insert("MOMO_CLI_COMMAND".into(), "momo".into());
    let epoch = Arc::new(super::session::Epoch::new(1));
    let attached = super::session::issue(&mut spec, 1, &epoch)
        .unwrap()
        .unwrap();
    attached.store(false, std::sync::atomic::Ordering::Release);
    let token = "7".repeat(64);
    let mut main = Main::new(Tuning::default());
    let serving = Serving {
        link: main.link.clone(),
        token: token.as_str().into(),
        home: "/".into(),
        caller_prefix: "".into(),
        hello_timeout: Duration::from_secs(3),
        max_in_flight: 4,
        half_close: true,
    };
    let (client, server) = tokio::io::duplex(65536);
    let (r, w) = tokio::io::split(server);
    let (_shutdown, closed) = watch::channel(false);
    let task = tokio::spawn(conn::serve(
        serving,
        1,
        r,
        w,
        closed,
        Some(std::process::id()),
    ));
    let (read, mut write) = tokio::io::split(client);
    let mut lines = tokio::io::BufReader::new(read).lines();
    for (request, accepted) in [
        (
            json!({"id":1,"method":"hello","protocol":1,"token":token,"sessionLease":spec.env[super::session::ENV]}),
            true,
        ),
        (json!({"id":2,"method":"hostTools"}), true),
    ] {
        write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let line = tokio::time::timeout(Duration::from_secs(3), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["ok"], accepted, "{answer}");
        if request["id"] == 1 {
            assert_eq!(answer["result"]["caller"], lane);
        }
    }
    // A failed desktop refresh must fail closed without poisoning this client's next call.
    use crate::agentctl::{journal::system_clock, service};
    let (events, _keep, mut asks) = crate::server::Events::capture();
    let state = serde_json::from_value(json!({"enabled":true, "tabs":[{
        "tabId":lane, "laneTab":lane, "sessionPath":"conversation", "backend":spec.backend,
        "status":"running"
    }]}))
    .unwrap();
    let port = crate::ports::Port::open(&events, id, state).unwrap();
    let control = service::AgentControl::new(
        port.clone(),
        Default::default(),
        &Default::default(),
        Default::default(),
        system_clock(),
    )
    .unwrap();
    service::test_register(id, control);
    let exercise = async {
        for request in [3, 4, 5] {
            let call = json!({"id":request,"method":"tool","tool":"momo_sessions","args":{}});
            write
                .write_all(format!("{call}\n").as_bytes())
                .await
                .unwrap();
            if request == 3 {
                // A proposed adapter can discover tools but cannot act as the live chat.
                let line = lines.next_line().await.unwrap().unwrap();
                let answer: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(answer["error"]["code"], "unauthorized");
                assert!(asks.is_empty() && main.asks.is_empty());
                attached.store(true, std::sync::atomic::Ordering::Release);
                continue;
            }
            let ask = asks.recv().await.unwrap();
            let frame: Value = serde_json::from_slice(ask.parts().0).unwrap();
            let ask = frame["data"]["ask"].as_u64().unwrap();
            if request == 4 {
                crate::ports::apply_answer(&port, ask, Err(("invalid snapshot", None)));
            } else {
                crate::ports::apply_answer(&port, ask, Ok("null"));
                let Some(Ask::Run { call, caller, .. }) = main.asks.recv().await else {
                    panic!("expected a tool call")
                };
                assert_eq!(caller.id, lane);
                assert_eq!(caller.local_session.as_deref(), Some("conversation"));
                main.push(Push::Reply {
                    call,
                    result: Ok(raw(json!({"text":"ok","isError":false}).to_string())),
                    began: None,
                });
            }
            let line = lines.next_line().await.unwrap().unwrap();
            let answer: Value = serde_json::from_str(&line).unwrap();
            if request == 4 {
                assert_eq!(answer["error"]["code"], "unavailable");
                assert!(main.asks.is_empty());
            } else {
                assert_eq!(answer["ok"], true);
            }
        }
    };
    let result = tokio::time::timeout(Duration::from_secs(3), exercise).await;
    service::test_unregister(id);
    port.close();
    result.unwrap();
    revoke(epoch);
    assert!(
        tokio::time::timeout(Duration::from_secs(3), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
    assert!(super::session::Lease::lookup(&spec.env[super::session::ENV]).is_none());
    task.await.unwrap();
}

/// What a connection gets back, line for line, and what main was asked: 120 scripts through the TypeScript server
/// (the hello and every refusal of it, both frame limits, every shape of a bad request, each method's checks in the
/// order they were made, ids and numbers as JavaScript spelled them). On a paused clock: each wait below moves it a
/// millisecond only once every task is idle, so a server that would answer or hang up has done so by then.
#[tokio::test(start_paused = true)]
async fn a_connection_gets_what_the_typescript_server_wrote() {
    let rows = captured("lines");
    assert_eq!(rows.len(), 120);
    let dir = make_temp_dir("momo-core-lines-").unwrap();
    let dir_text = dir.to_string_lossy().into_owned();
    let home = "/the/home";
    let token = "5".repeat(64);
    let mut wrong = Vec::new();
    for row in &rows {
        let name = row["name"].as_str().unwrap();
        let mut main = Main::new(Tuning::default());
        let _no_stopping_worker = conn::IgnoreStopping::new(&main.link);
        for (session, state) in [
            ("t1", SessionState::Idle),
            ("t2", SessionState::Blocked),
            ("t3", SessionState::Stopped),
            ("t4", SessionState::Working),
        ] {
            main.sessions.add(session, state);
        }
        let serving = Serving {
            link: Arc::clone(&main.link),
            token: token.as_str().into(),
            home: home.into(),
            caller_prefix: "".into(),
            hello_timeout: Duration::from_secs(10),
            max_in_flight: 16,
            half_close: true,
        };
        let (client, server) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server);
        let (shutdown, closed) = watch::channel(false);
        let serving_task = tokio::spawn(conn::serve(
            serving,
            1,
            server_read,
            server_write,
            closed,
            None,
        ));
        let (mut client_read, mut client_write) = tokio::io::split(client);
        // Everything the server writes, as it comes.
        let got = Arc::new(Mutex::new((Vec::<u8>::new(), false)));
        let reading = {
            let got = Arc::clone(&got);
            tokio::spawn(async move {
                let mut chunk = [0u8; 4096];
                loop {
                    match client_read.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(count) => got.lock().unwrap().0.extend_from_slice(&chunk[..count]),
                    }
                }
                got.lock().unwrap().1 = true;
            })
        };
        let lines = |got: &Arc<Mutex<(Vec<u8>, bool)>>| -> Vec<String> {
            let bytes = got.lock().unwrap().0.clone();
            let text = String::from_utf8(bytes).unwrap();
            let whole = text.rfind('\n').map_or(0, |end| end + 1);
            text[..whole].lines().map(str::to_owned).collect()
        };
        let sends = row["sends"].as_array().unwrap();
        let mut ended = false;
        for (index, send) in sends.iter().enumerate() {
            let bytes = match send {
                Value::String(line) => format!("{}\n", placed(line, &dir_text, home, 1)),
                send if send.get("repeat").is_some() => send["repeat"][0]
                    .as_str()
                    .unwrap()
                    .repeat(send["repeat"][1].as_u64().unwrap() as usize),
                send => {
                    let text = send["padded"][0].as_str().unwrap();
                    let width = send["padded"][1].as_u64().unwrap() as usize;
                    format!("{text}{}\n", " ".repeat(width - text.len()))
                }
            };
            // A server that hung up no longer reads: the rest of an oversize line goes nowhere.
            let _ = tokio::time::timeout(
                Duration::from_secs(5),
                client_write.write_all(bytes.as_bytes()),
            )
            .await;
            // Each send is answered before the next goes out, as the capture waited.
            let answered = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    main.serve();
                    if lines(&got).len() > index || got.lock().unwrap().1 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await;
            assert!(answered.is_ok(), "{name}: no answer to send {index}");
            if got.lock().unwrap().1 {
                ended = true;
                break;
            }
        }
        // The server ends its side after a refusal; otherwise the connection stays open.
        if !ended {
            ended = tokio::time::timeout(Duration::from_millis(30), async {
                while !got.lock().unwrap().1 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .is_ok();
        }
        let expected_lines: Vec<String> = row["responses"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|line| line.as_str().map(str::to_owned))
            .collect();
        if lines(&got) != expected_lines {
            wrong.push(format!(
                "{name}: wrote {:?}\n   expected {expected_lines:?}",
                lines(&got)
            ));
        }
        if ended != row["closed"].as_bool().unwrap() {
            wrong.push(format!("{name}: closed {ended}"));
        }
        let calls = place_value(&row["calls"], &dir_text, home);
        if Value::Array(main.calls.clone()) != calls {
            wrong.push(format!(
                "{name}: called {:?}\n   expected {calls}",
                main.calls
            ));
        }
        let resolves = place_value(&row["resolves"], &dir_text, home);
        if Value::Array(main.resolves.clone()) != resolves {
            wrong.push(format!("{name}: resolved {:?}", main.resolves));
        }
        shutdown.send_replace(true);
        drop(client_write);
        serving_task.await.unwrap();
        reading.abort();
    }
    std::fs::remove_dir_all(dir).unwrap();
    assert!(
        wrong.is_empty(),
        "{} differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// `outsideCaller`: the name a process may give itself, and where it starts.
#[test]
fn names_a_caller_as_the_typescript_did() {
    let rows = captured("callers");
    assert_eq!(rows.len(), 24);
    let dir = make_temp_dir("momo-core-callers-").unwrap();
    let file = dir.join("file");
    std::fs::write(&file, "x").unwrap();
    let missing = dir.join("missing");
    let home = "/the/home";
    let place = |value: &Value| -> Value {
        let text = value
            .to_string()
            .replace("<MISSING>", &spelled(&missing.to_string_lossy()))
            .replace("<FILE>", &spelled(&file.to_string_lossy()));
        serde_json::from_str(&placed(&text, &dir.to_string_lossy(), home, 1)).unwrap()
    };
    for row in rows {
        let hello = Frame::parse(&place(&row[0]).to_string()).unwrap();
        let caller = conn::outside_caller(&hello, row[1].as_u64().unwrap(), home);
        assert_eq!(json!(caller), place(&row[2]), "{}", row[0]);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A path as JSON spells it inside a string.
fn spelled(path: &str) -> String {
    let quoted = serde_json::to_string(path).unwrap();
    quoted[1..quoted.len() - 1].to_owned()
}

/// Main's pushes are applied in their numbers' order, whatever order their requests ran in.
#[tokio::test(start_paused = true)]
async fn applies_pushes_in_the_order_main_sent_them() {
    let main = Main::new(Tuning::default());
    let link = Arc::clone(&main.link);
    let watching = link.watch();
    watching.bind("t1");
    let view = |state| {
        Some(vec![View {
            session: "t1".into(),
            title: "t".into(),
            state,
        }])
    };
    let activity = |kind: &str| {
        Push::Activity(Activity {
            kind: kind.into(),
            tab_id: "t1".into(),
            request_id: None,
            text: None,
            stop_reason: None,
        })
    };
    // The later push's request runs first.
    let second = tokio::spawn({
        let link = Arc::clone(&link);
        let views = view(SessionState::Idle);
        let push = activity("idle");
        async move { link.push(2, push, views).await }
    });
    settle().await;
    assert!(!second.is_finished());
    link.push(1, activity("busy"), view(SessionState::Working))
        .await
        .unwrap();
    second.await.unwrap().unwrap();
    let kinds = link.look(&watching, |look| {
        (
            look.since(0)
                .map(|step| (step.seq, step.kind))
                .collect::<Vec<_>>(),
            look.view().map(|view| view.state),
        )
    });
    assert_eq!(
        kinds,
        (
            vec![
                (1, super::link::StepKind::Working),
                (2, super::link::StepKind::Ended)
            ],
            Some(SessionState::Idle)
        )
    );
    // A number main skipped never gets its turn: the push fails instead of holding its request.
    let skipped = link.push(5, activity("busy"), None).await.unwrap_err();
    assert_eq!(skipped.code, "out_of_order");
}

/// Main is asked to watch only while a wait runs or somebody is subscribed, and told when the last one went.
#[tokio::test(start_paused = true)]
async fn asks_main_to_watch_only_while_somebody_needs_it() {
    let mut main = Main::new(Tuning::default());
    let link = Arc::clone(&main.link);
    let asked = |main: &mut Main| -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(ask) = main.asks.try_recv() {
            out.push(match ask {
                Ask::Watch { on } => format!("watch {on}"),
                Ask::Poll => "poll".into(),
                other => format!("{other:?}"),
            });
        }
        out
    };
    assert!(asked(&mut main).is_empty());
    let first = link.watch();
    let second = link.watch();
    assert_eq!(asked(&mut main), ["watch true"]);
    drop(first);
    assert!(asked(&mut main).is_empty());
    link.subscribe(7, "outside:cli#7", "3", Arc::new(Nowhere));
    drop(second);
    assert!(asked(&mut main).is_empty());
    settle().await;
    // A subscriber alone keeps the watch, and the sessions are asked for on its beat.
    tokio::time::advance(Duration::from_millis(1_000)).await;
    settle().await;
    assert_eq!(asked(&mut main), ["poll"]);
    link.unsubscribe(7);
    assert_eq!(asked(&mut main), ["watch false"]);
    tokio::time::advance(Duration::from_millis(5_000)).await;
    settle().await;
    assert!(asked(&mut main).is_empty());
}

/// A pipe instance dropped with its connect pending closes its handle only once the runtime takes the cancellation;
/// until then a client could still connect. The listener's close returns only after that.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_pipe_takes_no_client() {
    for round in 0..200 {
        let path = format!(r"\\.\pipe\momo-core-test-{}-{round}", std::process::id());
        let main = Main::new(Tuning::default());
        let serving = Serving {
            link: Arc::clone(&main.link),
            token: "5".repeat(64).into(),
            home: "/the/home".into(),
            caller_prefix: "".into(),
            hello_timeout: Duration::from_secs(10),
            max_in_flight: 16,
            half_close: false,
        };
        let listening =
            super::listen::listen(&path, serving, 4, &tokio::runtime::Handle::current())
                .await
                .unwrap();
        tokio::task::yield_now().await;
        listening.close().await;
        let client = tokio::net::windows::named_pipe::ClientOptions::new().open(&path);
        assert!(
            client.is_err(),
            "round {round}: a client connected after the close"
        );
    }
}

fn caller_named(name: &str, connection: u64) -> Arc<Caller> {
    Arc::new(Caller {
        local_session: None,
        id: format!("outside:{name}#{connection}"),
        name: name.into(),
        title: format!("outside process \"{name}\" (self-declared)"),
        cwd: "/work".into(),
    })
}

/// One request through the router as `caller`, main answering every ask and time moving `beat` ms between looks:
/// the answer as `{ok,result|error}`, or `pending` when it has none after `beats` looks.
async fn routed(main: &mut Main, caller: &Arc<Caller>, request: Value, beats: usize) -> Value {
    let mut request = request;
    request["id"] = json!(1);
    let frame = Frame::parse(&request.to_string()).unwrap();
    let connection = Connection {
        caller: Arc::clone(caller),
        number: 1,
        sink: Arc::new(Nowhere),
    };
    let mut answering = tokio::spawn(router::handle(
        Arc::clone(&main.link),
        connection,
        "1".into(),
        frame,
    ));
    for _ in 0..beats {
        settle().await;
        main.serve();
        settle().await;
        if answering.is_finished() {
            break;
        }
        tokio::time::advance(Duration::from_millis(250)).await;
    }
    if !answering.is_finished() {
        answering.abort();
        let _ = answering.await;
        settle().await;
        main.serve();
        return json!("pending");
    }
    let answer = (&mut answering).await.unwrap();
    settle().await;
    main.serve();
    match answer {
        Ok(result) => {
            json!({ "ok": true, "result": serde_json::from_str::<Value>(&result).unwrap() })
        }
        Err(failure) => json!({ "ok": false, "code": failure.code, "message": failure.message }),
    }
}

fn sends(main: &Main, tool: &str) -> usize {
    main.calls
        .iter()
        .filter(|call| call["tool"] == tool)
        .count()
}

#[tokio::test(start_paused = true)]
async fn a_replayed_send_returns_its_first_receipt_and_sends_nothing_again() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Working);
    let cli = caller_named("cli", 1);
    let send = json!({ "method": "send", "session": "t1", "message": "hi", "requestId": "r-1" });
    let first = routed(&mut main, &cli, send.clone(), 4).await;
    assert_eq!(first["ok"], json!(true), "{first}");
    let receipt = first["result"]["receipt"].as_str().unwrap().to_owned();
    assert_eq!(sends(&main, "momo_session_send"), 1);
    // A later connection of the same caller name (the CLI makes one per run) replays it.
    let again = routed(&mut main, &caller_named("cli", 2), send.clone(), 4).await;
    assert_eq!(again["ok"], json!(true), "{again}");
    assert_eq!(again["result"]["replayed"], json!(true));
    assert_eq!(again["result"]["receiptWithheld"], json!(false));
    assert_eq!(again["result"]["receipt"], json!(receipt), "{again}");
    assert_eq!(sends(&main, "momo_session_send"), 1);
    // The same id with another message is refused, and nothing is sent.
    let mut other = send.clone();
    other["message"] = json!("something else");
    let conflict = routed(&mut main, &cli, other, 4).await;
    assert_eq!(conflict["code"], json!("request_conflict"), "{conflict}");
    assert_eq!(sends(&main, "momo_session_send"), 1);
    // A session hidden (or gone) since: the replay still sends nothing and no longer shows the receipt.
    main.hidden.push("t1".into());
    let hidden = routed(&mut main, &cli, send.clone(), 4).await;
    assert_eq!(hidden["result"]["receiptWithheld"], json!(true), "{hidden}");
    assert!(
        !hidden["result"]["receipt"]
            .as_str()
            .unwrap()
            .contains(&receipt)
    );
    assert!(!hidden.to_string().contains("t1"), "{hidden}");
    // Nor does `request show`, whichever caller label asks: no session, receipt or target.
    let shown = routed(
        &mut main,
        &caller_named("cli", 3),
        json!({ "method": "request", "action": "show", "requestId": "r-1" }),
        4,
    )
    .await;
    assert_eq!(shown["result"]["receiptWithheld"], json!(true), "{shown}");
    assert_eq!(shown["result"]["target"], Value::Null);
    assert_eq!(shown["result"]["receipt"], Value::Null);
    assert!(!shown.to_string().contains("t1"), "{shown}");
    main.sessions.0.clear();
    let gone = routed(&mut main, &cli, send, 4).await;
    assert_eq!(gone["result"]["receiptWithheld"], json!(true), "{gone}");
    assert_eq!(sends(&main, "momo_session_send"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_request_of_a_hidden_session_says_nothing_of_it() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Idle);
    let cli = caller_named("cli", 1);
    main.run = json!({ "text": "Not delivered to t1 in /secret/folder", "isError": true });
    let send = json!({ "method": "send", "session": "t1", "message": "hi", "requestId": "fh" });
    assert_eq!(
        routed(&mut main, &cli, send.clone(), 4).await["code"],
        json!("tool_failed")
    );
    main.hidden.push("t1".into());
    let again = routed(&mut main, &cli, send, 4).await;
    assert_eq!(again["code"], json!("request_failed"), "{again}");
    assert!(
        !again["message"]
            .as_str()
            .unwrap()
            .contains("/secret/folder"),
        "{again}"
    );
    let shown = routed(
        &mut main,
        &cli,
        json!({ "method": "request", "action": "show", "requestId": "fh" }),
        4,
    )
    .await;
    assert_eq!(shown["result"]["state"], json!("failed"), "{shown}");
    assert!(!shown.to_string().contains("/secret/folder"), "{shown}");
    assert!(!shown.to_string().contains("t1"), "{shown}");
}

#[tokio::test(start_paused = true)]
async fn an_interrupted_request_of_a_hidden_session_says_nothing_of_it() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Idle);
    let cli = caller_named("cli", 1);
    // Main failed the call: how it ended is unknown, and the record keeps main's words ("boom").
    main.run = json!("throw");
    let send = json!({ "method": "send", "session": "t1", "message": "hi", "requestId": "ih" });
    assert_eq!(
        routed(&mut main, &cli, send.clone(), 4).await["code"],
        json!("unavailable")
    );
    let shown = json!({ "method": "request", "action": "show", "requestId": "ih" });
    let visible = routed(&mut main, &cli, shown.clone(), 4).await;
    assert!(visible.to_string().contains("boom"), "{visible}");
    // Hidden since (or no longer verifiable): neither the replay nor show tells main's words or the target.
    main.hidden.push("t1".into());
    let again = routed(&mut main, &cli, send, 4).await;
    assert_eq!(again["code"], json!("request_outcome_unknown"), "{again}");
    assert!(
        !again["message"].as_str().unwrap().contains("boom"),
        "{again}"
    );
    let hidden = routed(&mut main, &cli, shown, 4).await;
    assert_eq!(hidden["result"]["receiptWithheld"], json!(true), "{hidden}");
    assert_eq!(hidden["result"]["target"], Value::Null);
    assert!(!hidden.to_string().contains("boom"), "{hidden}");
    assert!(!hidden.to_string().contains("t1"), "{hidden}");
    assert_eq!(sends(&main, "momo_session_send"), 0);
}

#[tokio::test(start_paused = true)]
async fn an_interrupted_open_that_never_learned_its_session_says_nothing_of_it() {
    let mut main = Main::new(Tuning::default());
    let cli = caller_named("cli", 1);
    // Main failed a fresh open before it named a session: nothing tells whom the record is about.
    main.run = json!("throw");
    let open = json!({
        "method": "tool", "tool": "momo_session_open",
        "args": { "message": "build it", "folder": "/secret-repo" }, "requestId": "fresh",
    });
    assert_eq!(
        routed(&mut main, &cli, open.clone(), 4).await["code"],
        json!("unavailable")
    );
    let again = routed(&mut main, &cli, open, 4).await;
    assert_eq!(again["code"], json!("request_outcome_unknown"), "{again}");
    assert!(!again.to_string().contains("boom"), "{again}");
    assert!(!again.to_string().contains("secret-repo"), "{again}");
    let shown = routed(
        &mut main,
        &cli,
        json!({ "method": "request", "action": "show", "requestId": "fresh" }),
        4,
    )
    .await;
    assert_eq!(shown["result"]["state"], json!("failed"), "{shown}");
    assert_eq!(shown["result"]["outcomeUnknown"], json!(true));
    assert_eq!(shown["result"]["receiptWithheld"], json!(true));
    assert_eq!(shown["result"]["target"], Value::Null);
    assert!(!shown.to_string().contains("boom"), "{shown}");
    assert!(!shown.to_string().contains("secret-repo"), "{shown}");
    assert_eq!(sends(&main, "momo_session_open"), 0);
}

#[tokio::test(start_paused = true)]
async fn an_empty_request_id_is_refused_before_anything_runs() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Idle);
    let cli = caller_named("cli", 1);
    for id in ["", "   "] {
        let send = json!({ "method": "send", "session": "t1", "message": "hi", "requestId": id });
        let refused = routed(&mut main, &cli, send, 4).await;
        assert_eq!(refused["code"], json!("bad_request"), "{refused}");
        let open = json!({
            "method": "tool", "tool": "momo_session_open", "args": {}, "requestId": id,
        });
        let refused = routed(&mut main, &cli, open, 4).await;
        assert_eq!(refused["code"], json!("bad_request"), "{refused}");
    }
    assert!(main.calls.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_journal_that_cannot_be_kept_runs_nothing() {
    let dir = crate::fs::disk::make_temp_dir("momo-router-requests-").unwrap();
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Idle);
    let cli = caller_named("cli", 1);
    let clock: super::requests::Clock = Arc::new(|| 5_000.0);
    // A file where its folder must be: the reservation cannot be written, so nothing is sent.
    std::fs::write(dir.join("x"), b"a file").unwrap();
    main.link.keep_requests(super::requests::Requests::new(
        Some(dir.join("x").join("requests.json")),
        Arc::clone(&clock),
    ));
    let send = json!({ "method": "send", "session": "t1", "message": "hi", "requestId": "w" });
    let refused = routed(&mut main, &cli, send.clone(), 4).await;
    assert_eq!(
        refused["code"],
        json!("request_journal_unavailable"),
        "{refused}"
    );
    assert_eq!(sends(&main, "momo_session_send"), 0);
    let open = json!({
        "method": "tool", "tool": "momo_session_open", "args": {}, "requestId": "w2",
    });
    let refused = routed(&mut main, &cli, open, 4).await;
    assert_eq!(
        refused["code"],
        json!("request_journal_unavailable"),
        "{refused}"
    );
    assert_eq!(sends(&main, "momo_session_open"), 0);
    // A journal file that cannot be read: every id is refused, and the file is left as it was.
    let file = dir.join("requests.json");
    std::fs::write(&file, b"{damaged").unwrap();
    main.link
        .keep_requests(super::requests::Requests::new(Some(file.clone()), clock));
    let damaged = routed(&mut main, &cli, send, 4).await;
    assert_eq!(
        damaged["code"],
        json!("request_journal_unavailable"),
        "{damaged}"
    );
    let shown = routed(
        &mut main,
        &cli,
        json!({ "method": "request", "action": "show", "requestId": "w" }),
        4,
    )
    .await;
    assert_eq!(
        shown["code"],
        json!("request_journal_unavailable"),
        "{shown}"
    );
    assert_eq!(sends(&main, "momo_session_send"), 0);
    assert_eq!(std::fs::read(&file).unwrap(), b"{damaged");
    let _ = std::fs::remove_dir_all(dir);
}

/// Runs `request` through the router while main answers, and after `before` beats lets `then` change main.
async fn routed_while(
    main: &mut Main,
    caller: &Arc<Caller>,
    request: Value,
    before: usize,
    then: impl FnOnce(&mut Main),
    after: usize,
) -> Value {
    let mut request = request;
    request["id"] = json!(1);
    let frame = Frame::parse(&request.to_string()).unwrap();
    let connection = Connection {
        caller: Arc::clone(caller),
        number: 1,
        sink: Arc::new(Nowhere),
    };
    let answering = tokio::spawn(router::handle(
        Arc::clone(&main.link),
        connection,
        "1".into(),
        frame,
    ));
    for _ in 0..before {
        settle().await;
        main.serve();
        tokio::time::advance(Duration::from_millis(250)).await;
    }
    assert!(!answering.is_finished(), "answered before main changed");
    then(main);
    for _ in 0..after {
        settle().await;
        main.serve();
        if answering.is_finished() {
            break;
        }
        tokio::time::advance(Duration::from_millis(250)).await;
    }
    match answering.await.unwrap() {
        Ok(result) => {
            json!({ "ok": true, "result": serde_json::from_str::<Value>(&result).unwrap() })
        }
        Err(failure) => json!({ "ok": false, "code": failure.code, "message": failure.message }),
    }
}

fn ended() -> Op {
    Op::Fire(super::Activity {
        kind: "idle".into(),
        tab_id: "t1".into(),
        request_id: None,
        text: None,
        stop_reason: Some("stop".into()),
    })
}

#[tokio::test(start_paused = true)]
async fn a_replayed_send_with_a_wait_waits_and_sends_nothing_again() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Idle);
    let cli = caller_named("cli", 1);
    let send = json!({ "method": "send", "session": "t1", "message": "hi", "requestId": "sw" });
    let first = routed(&mut main, &cli, send.clone(), 4).await;
    let receipt = first["result"]["receipt"].clone();
    // The turn it started still runs: the replay waits for it, and times out as a send's wait does.
    main.sessions.set("t1", SessionState::Working);
    let mut waited = send.clone();
    waited["wait"] = json!({ "until": "done", "timeoutMs": 1_000 });
    let late = routed(&mut main, &cli, waited.clone(), 12).await;
    assert_eq!(late["code"], json!("timeout"), "{late}");
    assert!(late["message"].as_str().unwrap().contains("not sent again"));
    // The turn ends while the replay waits: done, with the receipt as it was.
    let mut open = send.clone();
    open["wait"] = json!({ "until": "done", "timeoutMs": 60_000 });
    let done = routed_while(
        &mut main,
        &cli,
        open,
        4,
        |main| {
            main.apply(&Op::State(SessionState::Idle));
            main.apply(&ended());
        },
        8,
    )
    .await;
    assert_eq!(done["result"]["replayed"], json!(true), "{done}");
    assert_eq!(done["result"]["receipt"], receipt);
    assert_eq!(done["result"]["waited"]["matched"], json!("done"));
    assert_eq!(done["result"]["waited"]["state"], json!("idle"));
    assert_eq!(sends(&main, "momo_session_send"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_replayed_send_waiting_for_done_never_takes_blocked_or_a_quiet_idle_for_done() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Idle);
    let cli = caller_named("cli", 1);
    let send = json!({ "method": "send", "session": "t1", "message": "hi", "requestId": "bd" });
    routed(&mut main, &cli, send.clone(), 4).await;
    // Paused on the person's approval: blocked is no done, so the wait runs out.
    main.sessions.set("t1", SessionState::Blocked);
    let mut done = send.clone();
    done["wait"] = json!({ "until": "done", "timeoutMs": 3_000 });
    let blocked = routed(&mut main, &cli, done.clone(), 20).await;
    assert_eq!(blocked["code"], json!("timeout"), "{blocked}");
    // Asked for blocked, it is met at once.
    let mut until_blocked = send.clone();
    until_blocked["wait"] = json!({ "until": "blocked", "timeoutMs": 3_000 });
    let met = routed(&mut main, &cli, until_blocked, 4).await;
    assert_eq!(
        met["result"]["waited"]["matched"],
        json!("blocked"),
        "{met}"
    );
    // Idle with no turn end heard (it ended before, or never started): unverified, never done.
    main.sessions.set("t1", SessionState::Idle);
    let mut quiet = send.clone();
    quiet["wait"] = json!({ "until": "done", "timeoutMs": 60_000 });
    let idle = routed(&mut main, &cli, quiet.clone(), 40).await;
    assert_eq!(
        idle["result"]["waited"]["matched"],
        json!("unverified"),
        "{idle}"
    );
    assert_eq!(idle["result"]["waited"]["state"], json!("idle"));
    // Idle right after the send, then the turn starts and ends within the start wait: done.
    let started = routed_while(
        &mut main,
        &cli,
        quiet,
        2,
        |main| {
            main.apply(&Op::State(SessionState::Working));
            main.apply(&Op::State(SessionState::Idle));
            main.apply(&ended());
        },
        8,
    )
    .await;
    assert_eq!(
        started["result"]["waited"]["matched"],
        json!("done"),
        "{started}"
    );
    assert_eq!(sends(&main, "momo_session_send"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_replayed_open_returns_its_first_receipt_and_opens_nothing_again() {
    let mut main = Main::new(Tuning::default());
    let cli = caller_named("cli", 1);
    let open = json!({
        "method": "tool", "tool": "momo_session_open",
        "args": { "message": "build it", "folder": "/repo" }, "requestId": "o-1",
    });
    let first = routed(&mut main, &cli, open.clone(), 4).await;
    assert_eq!(first["result"]["isError"], json!(false), "{first}");
    assert_eq!(first["result"]["requestId"], json!("o-1"));
    // Key order is no other call.
    let reordered = json!({
        "method": "tool", "tool": "momo_session_open", "requestId": "o-1",
        "args": { "folder": "/repo", "message": "build it" },
    });
    let again = routed(&mut main, &caller_named("cli", 2), reordered, 4).await;
    assert_eq!(again["result"]["replayed"], json!(true), "{again}");
    assert_eq!(sends(&main, "momo_session_open"), 1);
    let mut elsewhere = open.clone();
    elsewhere["args"]["folder"] = json!("/other");
    let conflict = routed(&mut main, &cli, elsewhere, 4).await;
    assert_eq!(conflict["code"], json!("request_conflict"));
    assert_eq!(sends(&main, "momo_session_open"), 1);
    // A request id goes with open and send only.
    let bad = routed(
        &mut main,
        &cli,
        json!({ "method": "tool", "tool": "momo_sessions", "args": {}, "requestId": "n" }),
        4,
    )
    .await;
    assert_eq!(bad["code"], json!("bad_request"));
}

#[tokio::test(start_paused = true)]
async fn request_ids_are_kept_apart_by_caller_name() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Idle);
    let send = json!({ "method": "send", "session": "t1", "message": "hi", "requestId": "same" });
    let alice = caller_named("alice", 1);
    let bob = caller_named("bob", 2);
    assert_eq!(
        routed(&mut main, &alice, send.clone(), 4).await["ok"],
        json!(true)
    );
    let show = json!({ "method": "request", "action": "show", "requestId": "same" });
    let shown = routed(&mut main, &alice, show.clone(), 4).await;
    assert_eq!(shown["result"]["state"], json!("completed"), "{shown}");
    assert_eq!(shown["result"]["action"], json!("send"));
    assert_eq!(shown["result"]["target"], json!({ "session": "t1" }));
    assert!(shown["result"]["receipt"].is_string());
    assert_eq!(
        shown["result"]["nextSteps"][0]["argv"],
        json!(["momo", "state", "t1"])
    );
    // Another name never sees it, and its own use of the id is its own call.
    let unknown = routed(&mut main, &bob, show, 4).await;
    assert_eq!(unknown["code"], json!("request_unknown"), "{unknown}");
    let bobs = routed(&mut main, &bob, send, 4).await;
    assert_eq!(bobs["ok"], json!(true));
    assert!(bobs["result"].get("replayed").is_none());
    assert_eq!(sends(&main, "momo_session_send"), 2);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_never_reached_main_runs_again_and_one_still_running_is_told_so() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Blocked);
    let cli = caller_named("cli", 1);
    let send = json!({ "method": "send", "session": "t1", "message": "hi", "requestId": "b" });
    // Refused before main ran anything: the id is free again.
    let blocked = routed(&mut main, &cli, send.clone(), 4).await;
    assert_eq!(blocked["code"], json!("agent_blocked"));
    let show = json!({ "method": "request", "action": "show", "requestId": "b" });
    assert_eq!(
        routed(&mut main, &cli, show.clone(), 4).await["code"],
        json!("request_unknown")
    );
    let mut forced = send.clone();
    forced["force"] = json!(true);
    // Main never answers this one: it stays in progress, and a second call sends nothing.
    main.run = json!("never");
    assert_eq!(
        routed(&mut main, &cli, forced.clone(), 4).await,
        json!("pending")
    );
    let running = routed(&mut main, &cli, forced.clone(), 4).await;
    assert_eq!(running["code"], json!("request_in_progress"), "{running}");
    let mut other = forced;
    other["message"] = json!("something else");
    let conflict = routed(&mut main, &cli, other, 4).await;
    assert_eq!(conflict["code"], json!("request_conflict"), "{conflict}");
    let shown = routed(&mut main, &cli, show, 4).await;
    assert_eq!(shown["result"]["state"], json!("in_progress"));
}

#[tokio::test(start_paused = true)]
async fn a_failed_or_unanswered_request_is_never_run_again() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Idle);
    let cli = caller_named("cli", 1);
    main.run = json!({ "text": "Not delivered", "isError": true });
    let send = json!({ "method": "send", "session": "t1", "message": "hi", "requestId": "f" });
    assert_eq!(
        routed(&mut main, &cli, send.clone(), 4).await["code"],
        json!("tool_failed")
    );
    let again = routed(&mut main, &cli, send, 4).await;
    assert_eq!(again["code"], json!("request_failed"), "{again}");
    assert!(again["message"].as_str().unwrap().contains("Not delivered"));
    // Main failed the call: whether it took effect is unknown.
    main.run = json!("throw");
    let open =
        json!({ "method": "tool", "tool": "momo_session_open", "args": {}, "requestId": "u" });
    assert_eq!(
        routed(&mut main, &cli, open.clone(), 4).await["code"],
        json!("unavailable")
    );
    let unknown = routed(&mut main, &cli, open, 4).await;
    assert_eq!(
        unknown["code"],
        json!("request_outcome_unknown"),
        "{unknown}"
    );
    let shown = routed(
        &mut main,
        &cli,
        json!({ "method": "request", "action": "show", "requestId": "u" }),
        4,
    )
    .await;
    assert_eq!(shown["result"]["state"], json!("failed"));
    assert_eq!(shown["result"]["outcomeUnknown"], json!(true));
    assert_eq!(sends(&main, "momo_session_send"), 1);
}

#[tokio::test(start_paused = true)]
async fn an_expired_request_id_is_told_apart_from_an_unknown_one() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Idle);
    let time = Arc::new(Mutex::new(5_000.0_f64));
    let clock = Arc::clone(&time);
    main.link.keep_requests(super::requests::Requests::new(
        None,
        Arc::new(move || *clock.lock().unwrap()),
    ));
    let cli = caller_named("cli", 1);
    let send = json!({ "method": "send", "session": "t1", "message": "hi", "requestId": "old" });
    assert_eq!(
        routed(&mut main, &cli, send.clone(), 4).await["ok"],
        json!(true)
    );
    *time.lock().unwrap() += super::requests::RECEIPT_TTL_MS + 1.0;
    let expired = routed(&mut main, &cli, send, 4).await;
    assert_eq!(expired["code"], json!("request_expired"), "{expired}");
    let shown = routed(
        &mut main,
        &cli,
        json!({ "method": "request", "action": "show", "requestId": "old" }),
        4,
    )
    .await;
    assert_eq!(shown["result"]["state"], json!("expired"), "{shown}");
    assert_eq!(shown["result"]["receipt"], Value::Null);
    let never = routed(
        &mut main,
        &cli,
        json!({ "method": "request", "action": "show", "requestId": "never" }),
        4,
    )
    .await;
    assert_eq!(never["code"], json!("request_unknown"));
    assert_eq!(sends(&main, "momo_session_send"), 1);
}

fn terminal(id: &'static str, tab: &'static str, stream: &str) -> FakeTerminal {
    FakeTerminal {
        id,
        tab,
        stream: stream.into(),
        kept_from: 0,
        exited: false,
        exit_code: None,
        incarnation: "inc-1",
        error: None,
    }
}

#[tokio::test(start_paused = true)]
async fn terminals_are_listed_and_read_forward_with_nothing_twice() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Idle);
    main.sessions.add("t2", SessionState::Idle);
    main.terminals = vec![
        terminal("aaaa-1", "t1", "one\ntwo\nthree\n"),
        terminal("bbbb-2", "t2", "other\n"),
    ];
    let cli = caller_named("cli", 1);
    let list = routed(
        &mut main,
        &cli,
        json!({ "method": "terminal", "action": "list" }),
        4,
    )
    .await;
    let rows = list["result"]["terminals"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 2, "{list}");
    assert_eq!(rows[0]["id"], json!("aaaa-1"));
    assert_eq!(rows[0]["session"], json!("t1"));
    assert_eq!(rows[0]["status"], json!("running"));
    assert_eq!(rows[0]["incarnation"], json!("inc-1"));
    let one = routed(
        &mut main,
        &cli,
        json!({ "method": "terminal", "action": "list", "session": "t2" }),
        4,
    )
    .await;
    assert_eq!(one["result"]["terminals"].as_array().unwrap().len(), 1);
    assert!(
        main.resolves.is_empty(),
        "list --session opened or joined a tab"
    );
    assert!(main.lookups.contains(&json!("t2")));
    let hidden = routed(
        &mut main,
        &cli,
        json!({ "method": "terminal", "action": "list", "session": "nope" }),
        4,
    )
    .await;
    assert_eq!(hidden["code"], json!("session_not_found"));
    let remote = routed(
        &mut main,
        &cli,
        json!({ "method": "terminal", "action": "list", "device": "laptop" }),
        4,
    )
    .await;
    assert_eq!(remote["code"], json!("device_unsupported"));
    // From the start, two lines at a time; output written between reads comes once.
    let read = |cursor: u64| json!({ "method": "terminal", "action": "read", "terminal": "aaaa", "cursor": cursor, "lines": 2 });
    let first = routed(&mut main, &cli, read(0), 4).await;
    assert_eq!(first["result"]["lines"], json!(["one", "two"]), "{first}");
    assert_eq!(first["result"]["truncated"], json!(true));
    assert_eq!(first["result"]["source"], json!("terminal"));
    let next = first["result"]["nextCursor"].as_u64().unwrap();
    main.terminals[0].stream.push_str("four\n");
    let second = routed(&mut main, &cli, read(next), 4).await;
    assert_eq!(second["result"]["lines"], json!(["three", "four"]));
    let end = second["result"]["nextCursor"].as_u64().unwrap();
    let third = routed(&mut main, &cli, read(end), 4).await;
    assert_eq!(third["result"]["lines"], json!([]));
    assert_eq!(third["result"]["nextCursor"], json!(end));
    // A cursor older than the kept scrollback says so.
    main.terminals[0].kept_from = 8;
    let behind = routed(&mut main, &cli, read(0), 4).await;
    assert_eq!(behind["result"]["rolledOver"], json!(true));
    assert_eq!(behind["result"]["lines"], json!(["three", "four"]));
    // No cursor: the newest lines, and the end to continue from.
    let tail = routed(
        &mut main,
        &cli,
        json!({ "method": "terminal", "action": "read", "terminal": "aaaa-1", "lines": 1 }),
        4,
    )
    .await;
    assert_eq!(tail["result"]["lines"], json!(["four"]));
    assert_eq!(tail["result"]["nextCursor"], json!(end));
    let missing = routed(
        &mut main,
        &cli,
        json!({ "method": "terminal", "action": "read", "terminal": "zzzz" }),
        4,
    )
    .await;
    assert_eq!(missing["code"], json!("terminal_not_found"));
}

#[tokio::test(start_paused = true)]
async fn a_terminal_wait_tells_an_exit_a_close_and_a_timeout_apart() {
    let mut main = Main::new(Tuning::default());
    main.terminals = vec![terminal("aaaa-1", "t1", "")];
    let cli = caller_named("cli", 1);
    let wait =
        json!({ "method": "terminal", "action": "wait", "terminal": "aaaa-1", "timeoutMs": 2_000 });
    // Still running when the time is up: a timeout, never an exit.
    let timed_out = routed(&mut main, &cli, wait.clone(), 20).await;
    assert_eq!(timed_out["code"], json!("timeout"), "{timed_out}");
    // Already exited: at once, with its code.
    main.terminals[0].exited = true;
    main.terminals[0].exit_code = Some(2);
    let exited = routed(&mut main, &cli, wait.clone(), 4).await;
    assert_eq!(exited["result"]["status"], json!("exited"), "{exited}");
    assert_eq!(exited["result"]["exitCode"], json!(2));
    assert_eq!(exited["result"]["matched"], json!("exit"));
    // Closed while waited on (its tab released): no exit code is made up.
    main.terminals[0].exited = false;
    let mut waiting = wait.clone();
    waiting["timeoutMs"] = json!(60_000);
    waiting["id"] = json!(1);
    let frame = Frame::parse(&waiting.to_string()).unwrap();
    let connection = Connection {
        caller: Arc::clone(&cli),
        number: 1,
        sink: Arc::new(Nowhere),
    };
    let answering = tokio::spawn(router::handle(
        Arc::clone(&main.link),
        connection,
        "1".into(),
        frame,
    ));
    for _ in 0..3 {
        settle().await;
        main.serve();
        tokio::time::advance(Duration::from_millis(500)).await;
    }
    assert!(!answering.is_finished());
    main.terminals.clear();
    for _ in 0..3 {
        settle().await;
        main.serve();
        tokio::time::advance(Duration::from_millis(500)).await;
    }
    let closed = answering.await.unwrap().unwrap_err();
    assert_eq!(closed.code, "terminal_closed");
    let bad = routed(
        &mut main,
        &cli,
        json!({ "method": "terminal", "action": "wait", "terminal": "aaaa-1", "for": "output" }),
        4,
    )
    .await;
    assert_eq!(bad["code"], json!("bad_request"));
}

#[tokio::test(start_paused = true)]
async fn terminals_are_closed_while_the_control_tools_are_off() {
    let mut main = Main::new(Tuning::default());
    main.sessions.add("t1", SessionState::Idle);
    main.terminals = vec![terminal("aaaa-1", "t1", "one\n")];
    main.off = true;
    let cli = caller_named("cli", 1);
    for request in [
        json!({ "method": "terminal", "action": "list" }),
        json!({ "method": "terminal", "action": "read", "terminal": "aaaa-1" }),
        json!({ "method": "terminal", "action": "wait", "terminal": "aaaa-1" }),
    ] {
        let refused = routed(&mut main, &cli, request, 4).await;
        assert_eq!(refused["code"], json!("control_off"), "{refused}");
    }
    assert_eq!(main.terminal_asks, 0);
}

#[tokio::test(start_paused = true)]
async fn a_terminal_read_or_wait_is_bound_to_one_run_of_its_shell() {
    let mut main = Main::new(Tuning::default());
    main.terminals = vec![terminal("aaaa-1", "t1", "one\n")];
    let cli = caller_named("cli", 1);
    let read = json!({ "method": "terminal", "action": "read", "terminal": "aaaa-1", "incarnation": "inc-1" });
    let same = routed(&mut main, &cli, read.clone(), 4).await;
    assert_eq!(same["result"]["incarnation"], json!("inc-1"), "{same}");
    // The shell restarted: a read of the old run is refused, not answered with the new one's output.
    main.terminals[0].incarnation = "inc-2";
    let restarted = routed(&mut main, &cli, read, 4).await;
    assert_eq!(
        restarted["code"],
        json!("terminal_restarted"),
        "{restarted}"
    );
    // A wait on the run it began with: a restart then the new shell's exit is no exit of it.
    main.terminals[0].incarnation = "inc-1";
    let wait = json!({ "method": "terminal", "action": "wait", "terminal": "aaaa-1", "timeoutMs": 60_000 });
    let frame = {
        let mut wait = wait.clone();
        wait["id"] = json!(1);
        Frame::parse(&wait.to_string()).unwrap()
    };
    let connection = Connection {
        caller: Arc::clone(&cli),
        number: 1,
        sink: Arc::new(Nowhere),
    };
    let answering = tokio::spawn(router::handle(
        Arc::clone(&main.link),
        connection,
        "1".into(),
        frame,
    ));
    for _ in 0..3 {
        settle().await;
        main.serve();
        tokio::time::advance(Duration::from_millis(500)).await;
    }
    assert!(!answering.is_finished());
    main.terminals[0].incarnation = "inc-2";
    main.terminals[0].exited = true;
    main.terminals[0].exit_code = Some(0);
    for _ in 0..3 {
        settle().await;
        main.serve();
        tokio::time::advance(Duration::from_millis(500)).await;
    }
    let restarted = answering.await.unwrap().unwrap_err();
    assert_eq!(restarted.code, "terminal_restarted");
    // An exited shell keeps its incarnation: a wait bound to it reports its exit.
    let mut bound = wait;
    bound["incarnation"] = json!("inc-2");
    let exited = routed(&mut main, &cli, bound, 4).await;
    assert_eq!(exited["result"]["matched"], json!("exit"), "{exited}");
    assert_eq!(exited["result"]["incarnation"], json!("inc-2"));
}

#[tokio::test(start_paused = true)]
async fn a_terminal_that_never_started_is_no_exit() {
    let mut main = Main::new(Tuning::default());
    let mut failed = terminal("aaaa-1", "t1", "");
    failed.exited = true;
    failed.error = Some("spawn pwsh ENOENT");
    main.terminals = vec![failed];
    let cli = caller_named("cli", 1);
    let wait = routed(
        &mut main,
        &cli,
        json!({ "method": "terminal", "action": "wait", "terminal": "aaaa-1", "for": "exit" }),
        4,
    )
    .await;
    assert_eq!(wait["ok"], json!(false), "{wait}");
    assert_eq!(wait["code"], json!("terminal_failed"));
    assert!(wait["message"].as_str().unwrap().contains("ENOENT"));
    let list = routed(
        &mut main,
        &cli,
        json!({ "method": "terminal", "action": "list" }),
        4,
    )
    .await;
    assert_eq!(list["result"]["terminals"][0]["status"], json!("failed"));
}

fn list_server(main: &Main) -> Serving {
    Serving {
        link: main.link.clone(),
        token: "5".repeat(64).into(),
        home: "/the/home".into(),
        caller_prefix: "".into(),
        hello_timeout: Duration::from_secs(10),
        max_in_flight: 16,
        half_close: cfg!(unix),
    }
}

#[test]
fn control_accepts_a_second_client_while_the_hub_is_busy() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let server = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let hub = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    #[cfg(unix)]
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let path = dir.path().join("ctl").to_string_lossy().into_owned();
    #[cfg(windows)]
    let path = format!(r"\\.\pipe\momo-control-hub-test-{}", std::process::id());
    let mut main = Main::new(Tuning::default());
    let _no_stopping_worker = conn::IgnoreStopping::new(&main.link);
    let serving = list_server(&main);
    let listening = hub
        .block_on(super::listen::listen(&path, serving, 4, server.handle()))
        .unwrap();
    // Only the server makes progress now. The first lookup is still pending at the second hello.
    server.block_on(async {
        let result = tokio::time::timeout(Duration::from_secs(2), async {
            let mut clients = Vec::new();
            for number in 1..=2 {
                #[cfg(unix)]
                let socket = tokio::net::UnixStream::connect(&path).await.unwrap();
                #[cfg(windows)]
                let socket = tokio::net::windows::named_pipe::ClientOptions::new()
                    .open(&path)
                    .unwrap();
                let mut client = BufReader::new(socket);
                let hello = json!({"id":1,"method":"hello","token":"5".repeat(64),"protocol":1});
                client
                    .write_all(format!("{hello}\n").as_bytes())
                    .await
                    .unwrap();
                let mut line = String::new();
                client.read_line(&mut line).await.unwrap();
                let answer = serde_json::from_str::<Value>(&line).unwrap();
                assert_eq!(answer["ok"], true);
                assert_eq!(answer["id"], 1);
                let expected = format!("outside:cli#{number}");
                assert_eq!(answer["result"]["caller"], expected);
                client.write_all(LIST).await.unwrap();
                let Some(Ask::Run { call, caller, .. }) = main.asks.recv().await else {
                    panic!("expected a list call");
                };
                assert_eq!(caller.id, expected);
                assert_eq!(call, number);
                clients.push(client);
            }
            // Both clients used wire id 2. Answer only the second, with the first still waiting.
            main.push(list_reply(2, "second"));
            let mut line = String::new();
            clients[1].read_line(&mut line).await.unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap(),
                json!({"id":2,"ok":true,"result":"second"})
            );
            drop(clients);
        })
        .await;
        result.expect("control listener waited for the busy hub");
        tokio::time::timeout(conn::LINGER + Duration::from_secs(1), listening.close())
            .await
            .expect("listener shutdown waited for the missing reply");
        let mut released = Vec::new();
        while let Ok(ask) = main.asks.try_recv() {
            let Ask::Release { caller } = ask else {
                panic!("unexpected ask during shutdown")
            };
            released.push(caller.id.clone());
        }
        released.sort();
        assert_eq!(released, ["outside:cli#1", "outside:cli#2"]);
    });
}

const LIST: &[u8] =
    b"{\"id\":2,\"method\":\"tool\",\"tool\":\"momo_item\",\"args\":{\"action\":\"list\"}}\n";

fn list_reply(call: u64, text: &str) -> Push {
    Push::Reply {
        call,
        result: Ok(raw(json!(text).to_string())),
        began: None,
    }
}

// The external, numbered protocol is the old desktop path. A missing number fails closed.
// Discarding that error used to strand both callers until the listener closed.
#[tokio::test(start_paused = true)]
async fn a_gap_in_external_pushes_cannot_redirect_a_reply() {
    let main = Main::new(Tuning::default());
    let link = &main.link;
    let one = caller_named("cli", 1);
    let two = caller_named("cli", 2);
    let first = link.run_owned(&one, raw(json!("momo_item").to_string()), None);
    let later = link.run_owned(&two, raw(json!("momo_item").to_string()), None);
    tokio::pin!(first, later);

    // 2 expires before 1 arrives. Applying 1 does not let 3 take 2's place.
    let expired = link
        .push(2, list_reply(1, "first"), None)
        .await
        .unwrap_err();
    assert_eq!(expired.code, "out_of_order");
    link.push(1, Push::Views, None).await.unwrap();
    let skipped = link
        .push(3, list_reply(2, "later"), None)
        .await
        .unwrap_err();
    assert_eq!(skipped.code, "out_of_order");
    for answer in [&mut first, &mut later] {
        assert!(
            tokio::time::timeout(Duration::from_secs(1), answer)
                .await
                .is_err()
        );
    }
    link.close();
    for answer in [first, later] {
        let closed = tokio::time::timeout(Duration::from_secs(1), answer)
            .await
            .unwrap();
        assert_eq!(closed.result.unwrap_err(), "Momo closed the control socket");
    }
}

#[tokio::test(start_paused = true)]
async fn a_delayed_desktop_push_does_not_strand_other_callers() {
    let main = Main::new(Tuning::default());
    let link = &main.link;
    let caller = caller_named("cli", 1);
    let answer = link.run_owned(
        &caller,
        serde_json::value::to_raw_value("momo_bot").unwrap(),
        None,
    );
    // Hold back delivery beyond the external control.push deadline. Local replies must stay queued.
    let (queue, rx) = super::desktop::Queue::channel();
    queue.send(Push::Views, vec![]);
    queue.send(list_reply(1, "first"), vec![]);
    tokio::time::advance(Duration::from_secs(11)).await;
    let later = link.run_owned(
        &caller_named("cli", 2),
        serde_json::value::to_raw_value("momo_item").unwrap(),
        None,
    );
    queue.send(list_reply(2, "later"), vec![]);
    drop(queue);
    super::desktop::Queue::drain(Arc::downgrade(link), rx).await;
    let second = tokio::time::timeout(Duration::from_secs(1), later)
        .await
        .expect("lost later control reply");
    assert_eq!(second.at, 3);
    assert_eq!(second.result.unwrap().get(), r#""later""#);
    let result = tokio::time::timeout(Duration::from_secs(1), answer)
        .await
        .expect("lost control reply");
    assert_eq!(result.at, 2);
    assert_eq!(result.result.unwrap().get(), r#""first""#);
}

#[tokio::test(start_paused = true)]
async fn a_stalled_writer_and_its_shutdown_do_not_hold_another_caller() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut main = Main::new(Tuning::default());
    let _no_stopping_worker = conn::IgnoreStopping::new(&main.link);
    let (shutdown, closed) = watch::channel(false);
    let (client, server) = tokio::io::duplex(256);
    let (reader, writer) = tokio::io::split(server);
    let serving = tokio::spawn(conn::serve(
        list_server(&main),
        1,
        reader,
        writer,
        closed,
        None,
    ));
    let mut client = BufReader::new(client);
    let (queue, rx) = super::desktop::Queue::channel();
    let drain = tokio::spawn(super::desktop::Queue::drain(Arc::downgrade(&main.link), rx));

    let exercise = async {
        let hello = json!({"id":1,"method":"hello","token":"5".repeat(64),"protocol":1});
        client
            .write_all(format!("{hello}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        client.read_line(&mut line).await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["ok"], true);
        client.write_all(LIST).await.unwrap();
        let Some(Ask::Run { call, .. }) = main.asks.recv().await else {
            panic!("missing first lookup")
        };
        queue.send(list_reply(call, &"x".repeat(32 * 1024)), vec![]);
        // A byte proves the writer started. Its remaining 32 KiB cannot fit in the transport.
        assert_eq!(client.read_u8().await.unwrap(), b'{');
        let other = caller_named("cli", 2);
        for text in ["during", "after"] {
            let answer = main
                .link
                .run_owned(&other, raw(json!("momo_item").to_string()), None);
            let Some(Ask::Run {
                call: next, caller, ..
            }) = main.asks.recv().await
            else {
                panic!("missing second caller")
            };
            assert_eq!(caller.id, other.id);
            assert_ne!(next, call);
            if text == "after" {
                // A stale reply for the closed client cannot satisfy the live caller.
                queue.send(list_reply(call, "stale"), vec![]);
            }
            queue.send(list_reply(next, text), vec![]);
            assert_eq!(answer.await.result.unwrap().get(), json!(text).to_string());
            if text == "during" {
                shutdown.send_replace(true);
                assert!(
                    matches!(main.asks.recv().await, Some(Ask::Release { caller }) if caller.id == "outside:cli#1")
                );
            }
        }
        serving.await.unwrap();
        drop(queue);
        drain.await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(1), exercise)
        .await
        .expect("a stalled writer blocked another caller or shutdown");
}
