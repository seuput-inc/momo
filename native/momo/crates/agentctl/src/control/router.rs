//! The control socket's requests, answered for one outside caller (was `src/main/control-socket/router.ts`). Waits
//! live here, not in the CLI. The rules are Herdr's, re-implemented: hear a tab's activity before reading the session
//! so a fast turn is never missed, `agent_blocked` before sending to a session that waits on the person, and
//! `agent_prompt_stalled` when a sent prompt never starts a turn. What a request means beyond that is main's: a tool
//! call and a session's name go to the agent-control service through `super::link`.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use serde_json::value::RawValue;
use tokio::time::Instant;

use super::events::Sink;
use super::frame::{self, Frame, Kind};
use super::js;
use super::link::{Answer, Link, Look, StepKind, Watching};
use super::requests::{self, Action, Claim, MAX_REQUEST_ID, Shown};
use super::terminals::{self, Listed};
use super::{Caller, SessionState, View};

/// A request's refusal: one of the wire's error codes and its message.
#[derive(Debug, PartialEq)]
pub struct Failure {
    pub code: &'static str,
    pub message: String,
}

fn failure(code: &'static str, message: impl Into<String>) -> Failure {
    Failure {
        code,
        message: message.into(),
    }
}

/// What a connection gives its requests: who calls, and where a subscription's events go.
#[derive(Clone)]
pub struct Connection {
    pub caller: Arc<Caller>,
    /// The connection's number: its subscriptions end with it.
    pub number: u64,
    pub sink: Arc<dyn Sink>,
}

/// node's longest timer.
const MAX_TIMER_MS: f64 = 2_147_483_647.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Until {
    Idle,
    Blocked,
    Done,
    Any,
}

impl Until {
    const ALL: [(&'static str, Until); 4] = [
        ("idle", Until::Idle),
        ("blocked", Until::Blocked),
        ("done", Until::Done),
        ("any", Until::Any),
    ];

    fn name(self) -> &'static str {
        Until::ALL
            .iter()
            .find(|(_, until)| *until == self)
            .map_or("", |(name, _)| name)
    }
}

fn until_of(raw: Option<&str>) -> Result<Option<Until>, Failure> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    frame::text_of(raw)
        .and_then(|text| Until::ALL.iter().find(|(name, _)| *name == text))
        .map(|(_, until)| Some(*until))
        .ok_or_else(|| {
            failure(
                "bad_request",
                "until must be one of idle, blocked, done, any",
            )
        })
}

fn positive_ms(raw: Option<&str>, what: &str) -> Result<Option<f64>, Failure> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    match frame::number_of(raw) {
        Some(value) if value.is_finite() && value > 0.0 => Ok(Some(value.min(MAX_TIMER_MS))),
        _ => Err(failure(
            "bad_request",
            format!("{what} must be a positive number of milliseconds"),
        )),
    }
}

/// When a timer of `ms` set now fires (node's shortest timer is 1 ms).
fn after(ms: f64) -> Instant {
    Instant::now() + Duration::from_secs_f64(ms.max(1.0) / 1000.0)
}

fn session_name(request: &Frame) -> Result<Box<RawValue>, Failure> {
    match request.value("session") {
        Some(name) if request.has_text("session") => Ok(name.to_owned()),
        _ => Err(failure("bad_request", "session must be a name")),
    }
}

#[derive(Serialize)]
struct Waited<'a> {
    session: &'a str,
    title: &'a str,
    state: SessionState,
    matched: &'static str,
    #[serde(rename = "stopReason", skip_serializing_if = "Option::is_none")]
    stop_reason: Option<&'a str>,
}

/// The send tool's outcome as main answers it.
#[derive(Deserialize)]
struct Outcome {
    text: String,
    #[serde(rename = "isError")]
    is_error: bool,
}

fn json<T: Serialize>(value: &T) -> Result<String, Failure> {
    serde_json::to_string(value).map_err(|error| failure("unavailable", error.to_string()))
}

/// Answers one request: its result as JSON, or why not.
pub async fn handle(
    link: Arc<Link>,
    connection: Connection,
    id: String,
    request: Frame,
) -> Result<String, Failure> {
    let method = request.text("method").unwrap_or_default();
    match method.as_str() {
        "tool" => tool(&link, &connection, &request).await,
        "request" => request_show(&link, &connection, &request).await,
        "terminal" => terminal(&link, &connection, &request).await,
        "state" => {
            let (view, _) = resolve(&link, &connection.caller, session_name(&request)?).await?;
            json(&view)
        }
        "wait" => wait(&link, &connection, &request).await,
        "send" => send(&link, &connection, &request).await,
        "subscribe" => {
            link.subscribe(
                connection.number,
                &connection.caller.id,
                &id,
                connection.sink,
            );
            Ok(format!("{{\"sub\":{id}}}"))
        }
        other => Err(failure("unknown_method", format!("unknown method {other}"))),
    }
}

async fn tool(
    link: &Arc<Link>,
    connection: &Connection,
    request: &Frame,
) -> Result<String, Failure> {
    let Some(tool) = request.value("tool").filter(|_| request.has_text("tool")) else {
        return Err(failure("bad_request", "tool must be a tool name"));
    };
    if let Some(id) = request_id_of(request)? {
        if request.text("tool").as_deref() != Some(OPEN_TOOL) {
            return Err(failure(
                "bad_request",
                "requestId goes with momo_session_open (momo open) and send only",
            ));
        }
        return open_once(link, connection, request, tool.to_owned(), id).await;
    }
    // A plan always belongs to a live lease. Outside callers cannot route
    // a lookalike via the generic host-tool or GUI fallback.
    if request.text("tool").as_deref() == Some("momo_ptc") && super::desktop::ptc_lease().is_none()
    {
        return Err(failure(
            "unauthorized",
            "momo_ptc requires an authenticated Momo session.",
        ));
    }
    // The GUI tools (`gui_terminal_read`, `gui_visualize`) of a non-OMP tab's MCP server run for that tab in the core.
    if let Some(name) = request.text("tool") {
        let args = request
            .value("args")
            .and_then(|args| serde_json::from_str(args.get()).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        if let Some(outcome) = crate::agentctl::service::run_caller_gui_tool(
            &connection.caller.id,
            connection.caller.local_session.as_deref(),
            &name,
            args,
        )
        .await
        {
            return json(&outcome);
        }
    }
    let answer = link
        .run(
            &connection.caller,
            tool.to_owned(),
            request.value("args").map(ToOwned::to_owned),
        )
        .await;
    match answer.result {
        Ok(outcome) => Ok(outcome.get().to_owned()),
        Err(message) => Err(failure("unavailable", message)),
    }
}

/// The open session `name` names, and the number of the push that said so.
async fn resolve(
    link: &Link,
    caller: &Arc<Caller>,
    name: Box<RawValue>,
) -> Result<(View, u64), Failure> {
    let answer = link.resolve(caller, name).await;
    let view = match answer.result {
        Ok(view) => serde_json::from_str(view.get())
            .map_err(|error| failure("unavailable", error.to_string()))?,
        Err(message) => return Err(failure("session_not_found", message)),
    };
    Ok((view, answer.at))
}

fn gone(tab: &str) -> Failure {
    failure("session_gone", format!("Session {tab} is gone"))
}

/// What a wait settles on, looked at now and after everything main tells. `done` and `any` are edges: a turn end (for
/// `any`, any step) after `mark` satisfies them even when it was heard during a send's activity gate. `idle`,
/// `blocked` and settled are states: only the session as it is now satisfies them, so a turn that ended before another
/// one started does not end the wait.
fn evaluate(
    look: &Look,
    tab: &str,
    until: Option<Until>,
    mark: u64,
    start: SessionState,
    hold: bool,
) -> Result<Option<String>, Failure> {
    let Some(view) = look.view() else {
        return Err(gone(tab));
    };
    if look.since(mark).any(|step| step.kind == StepKind::Released) {
        return Err(gone(tab));
    }
    let matched = until.map_or("settled", Until::name);
    let edge = match until {
        Some(Until::Done) => look.since(mark).find(|step| step.kind == StepKind::Ended),
        Some(Until::Any) => look.since(mark).next(),
        _ => None,
    };
    if let Some(step) = edge {
        let state = match step.kind {
            StepKind::Working => SessionState::Working,
            StepKind::Blocked => SessionState::Blocked,
            StepKind::Ended | StepKind::Released => SessionState::Idle,
        };
        return Ok(Some(json(&Waited {
            session: &view.session,
            title: &view.title,
            state,
            matched,
            stop_reason: step.stop_reason.as_deref(),
        })?));
    }
    if hold {
        return Ok(None);
    }
    let settled = match until {
        // A stopped omp moves on only when someone restarts it: a settled wait reports it rather than hang.
        None => matches!(
            view.state,
            SessionState::Idle | SessionState::Blocked | SessionState::Stopped
        ),
        Some(Until::Idle) => view.state == SessionState::Idle,
        Some(Until::Blocked) => view.state == SessionState::Blocked,
        Some(Until::Any) => view.state != start,
        Some(Until::Done) => false,
    };
    if !settled {
        return Ok(None);
    }
    let last_end = look.since(mark).rfind(|step| step.kind == StepKind::Ended);
    Ok(Some(json(&Waited {
        session: &view.session,
        title: &view.title,
        state: view.state,
        matched,
        stop_reason: last_end.and_then(|step| step.stop_reason.as_deref()),
    })?))
}

/// `flow`, failed with `late()` once `deadline` passes. The deadline is looked at first: of a timeout and an answer
/// that come at the same moment the timeout counts, as the TypeScript's earlier timer did.
async fn bounded<T>(
    deadline: Option<Instant>,
    flow: impl Future<Output = Result<T, Failure>>,
    late: impl FnOnce() -> Failure,
) -> Result<T, Failure> {
    let Some(deadline) = deadline else {
        return flow.await;
    };
    tokio::select! {
        biased;
        () = tokio::time::sleep_until(deadline) => Err(late()),
        out = flow => out,
    }
}

async fn wait(
    link: &Arc<Link>,
    connection: &Connection,
    request: &Frame,
) -> Result<String, Failure> {
    let name = session_name(request)?;
    let until = until_of(request.raw("until"))?;
    let timeout = positive_ms(request.raw("timeoutMs"), "timeoutMs")?;
    let deadline = timeout.map(after);
    let watching = link.watch();
    let flow = async {
        let (view, _) = resolve(link, &connection.caller, name).await?;
        watching.bind(&view.session);
        // From the request's start: a turn that ended while the name was resolved counts for `done`.
        link.until(&watching, |look| {
            evaluate(look, &view.session, until, watching.born, view.state, false)
        })
        .await
    };
    bounded(deadline, flow, || {
        failure(
            "timeout",
            format!(
                "Wait timed out after {} ms",
                js::number(timeout.unwrap_or_default())
            ),
        )
    })
    .await
}

async fn send(
    link: &Arc<Link>,
    connection: &Connection,
    request: &Frame,
) -> Result<String, Failure> {
    let name = session_name(request)?;
    let Some(message) = request
        .raw("message")
        .filter(|_| request.has_text("message"))
    else {
        return Err(failure("bad_request", "message must be text"));
    };
    if request.raw("delivery").is_some() {
        return Err(failure(
            "bad_request",
            "delivery was removed: every message is read at the receiver's next step",
        ));
    }
    let request_id = request.raw("requestId");
    if request_id.is_some_and(|raw| frame::kind(raw) != Kind::Text) {
        return Err(failure("bad_request", "requestId must be text"));
    }
    let journal_id = request_id_of(request)?;
    let wait = match request.raw("wait") {
        None => None,
        Some(raw) => Some(
            Frame::member(raw).ok_or_else(|| failure("bad_request", "wait must be an object"))?,
        ),
    };
    let until = until_of(wait.as_ref().and_then(|wait| wait.raw("until")))?;
    let timeout = positive_ms(
        wait.as_ref().and_then(|wait| wait.raw("timeoutMs")),
        "wait.timeoutMs",
    )?;
    let force = request.raw("force") == Some("true");
    // The same request id again: its first outcome, and nothing sent twice.
    let ticket = match journal_id {
        None => None,
        Some(id) => {
            let named: serde_json::Value = serde_json::from_str(name.get()).unwrap_or_default();
            let said: serde_json::Value = serde_json::from_str(message).unwrap_or_default();
            let print = requests::fingerprint(&json!({
                "action": "send", "session": named, "message": said,
            }));
            let claim = link.requests().claim(
                &connection.caller.request_scope(),
                &id,
                Action::Send,
                &print,
                json!({ "session": named }),
            );
            match claim {
                Claim::Fresh => Some(Ticket::new(link, &connection.caller.request_scope(), &id)),
                other => {
                    let wait = wait.is_some().then_some(Resume { until, timeout });
                    return replay(link, connection, &id, Action::Send, other, wait).await;
                }
            }
        }
    };
    let deadline = timeout.map(after);
    let watching = link.watch();
    let flow = sent(
        link,
        connection,
        &watching,
        Sending {
            name,
            message,
            request_id,
            force,
            wait: wait.is_some(),
            until,
            ticket,
        },
    );
    // Herdr's prompt --wait: one timeout covers the send, the gate and the wait.
    bounded(deadline, flow, || {
        failure(
            "timeout",
            format!(
                "Send timed out after {} ms",
                js::number(timeout.unwrap_or_default())
            ),
        )
    })
    .await
}

struct Sending<'a> {
    name: Box<RawValue>,
    message: &'a str,
    request_id: Option<&'a str>,
    force: bool,
    wait: bool,
    until: Option<Until>,
    /// The request id's reservation in the journal, when the caller gave one.
    ticket: Option<Ticket>,
}

async fn sent(
    link: &Arc<Link>,
    connection: &Connection,
    watching: &Watching,
    sending: Sending<'_>,
) -> Result<String, Failure> {
    let (view, resolved) = resolve(link, &connection.caller, sending.name).await?;
    let tab = view.session.as_str();
    watching.bind(tab);
    if view.state == SessionState::Blocked && !sending.force {
        return Err(failure(
            "agent_blocked",
            format!(
                "Session {tab} waits on the person (a question, an approval or a plan). Answer there, or send anyway with --force."
            ),
        ));
    }
    let was_working = view.state == SessionState::Working;
    let mut args = format!(
        "{{\"session\":{},\"message\":{}",
        json(&tab)?,
        sending.message
    );
    if let Some(request_id) = sending.request_id {
        args.push_str(&format!(",\"request_id\":{request_id}"));
    }
    args.push('}');
    let raw = |text: String| {
        RawValue::from_string(text).map_err(|error| failure("unavailable", error.to_string()))
    };
    let tool = raw("\"momo_session_send\"".into())?;
    let args = Some(raw(args)?);
    let answer = match sending.ticket {
        None => link.run(&connection.caller, tool, args).await,
        Some(ticket) => {
            ticket
                .run(link, &connection.caller, tool, args, vec![tab.to_owned()])
                .await?
        }
    };
    let receipt = answer.at;
    // Herdr's prompt --wait: the gate and the final wait both read what happened after main started on the send.
    let pre_send = answer.began.unwrap_or(resolved);
    let outcome: Outcome = match answer.result {
        Ok(outcome) => serde_json::from_str(outcome.get())
            .map_err(|error| failure("unavailable", error.to_string()))?,
        Err(message) => return Err(failure("unavailable", message)),
    };
    if outcome.is_error {
        return Err(failure("tool_failed", outcome.text));
    }
    if !sending.wait {
        return Ok(format!("{{\"receipt\":{}}}", json(&outcome.text)?));
    }
    // The activity gate: the session was working already, or after the send it was seen working, blocked or ending a
    // turn (a step, or the state now: a plan proposal raises no step). Within the start wait, or less when the total
    // timeout is nearer; else agent_prompt_stalled.
    let start_wait = link.tuning.start_wait_ms;
    let gate = link.until(watching, |look| {
        let Some(now) = look.view() else {
            return Err(gone(tab));
        };
        if look
            .since(pre_send)
            .any(|step| step.kind == StepKind::Released)
        {
            return Err(gone(tab));
        }
        let started = was_working
            || look.since(pre_send).next().is_some()
            || matches!(now.state, SessionState::Working | SessionState::Blocked);
        Ok(started.then_some(()))
    });
    bounded(Some(after(start_wait as f64)), gate, || {
        failure(
            "agent_prompt_stalled",
            format!(
                "Session {tab} produced no observed working or blocked state within {start_wait} ms of the message"
            ),
        )
    })
    .await?;
    // A session that was working when the message went may have ended that turn while the send was in flight (a
    // follow-up queued after omp looked at its queue starts a turn of its own next): that end is not the message's,
    // so the wait counts from the receipt, and an idle seen right after such an end is held for the start wait
    // unless a new step comes (the follow-up folded into the ended turn starts none).
    let ended_in_flight = was_working
        && link.look(watching, |look| {
            look.since(pre_send)
                .any(|step| step.seq <= receipt && step.kind == StepKind::Ended)
        });
    let grace = ended_in_flight.then(|| after(start_wait as f64));
    let mark = if was_working { receipt } else { pre_send };
    let waited = link
        .until(watching, |look| {
            let hold =
                grace.is_some_and(|until| look.at < until) && look.since(receipt).next().is_none();
            evaluate(look, tab, sending.until, mark, view.state, hold)
        })
        .await?;
    Ok(format!(
        "{{\"receipt\":{},\"waited\":{waited}}}",
        json(&outcome.text)?
    ))
}

const OPEN_TOOL: &str = "momo_session_open";

/// The request id a request carries for the journal: none (not given), or text of at most `MAX_REQUEST_ID` bytes.
/// One given empty or blank is refused before anything runs: it names no request.
fn request_id_of(request: &Frame) -> Result<Option<String>, Failure> {
    let Some(raw) = request.raw("requestId") else {
        return Ok(None);
    };
    let Some(id) = frame::text_of(raw) else {
        return Err(failure("bad_request", "requestId must be text"));
    };
    if id.trim().is_empty() {
        return Err(failure(
            "bad_request",
            "requestId must not be empty: leave it out, or give the id of this request",
        ));
    }
    if id.len() > MAX_REQUEST_ID {
        return Err(failure(
            "bad_request",
            format!("requestId is at most {MAX_REQUEST_ID} bytes"),
        ));
    }
    if id.chars().any(char::is_control) {
        return Err(failure(
            "bad_request",
            "requestId must not hold control characters",
        ));
    }
    Ok(Some(id))
}

/// A request id reserved in the journal: released if the call never reaches main, else finished by a task of its
/// own, so a caller that stops waiting (a dropped connection, a timeout) still leaves the outcome for a replay.
struct Ticket {
    link: Arc<Link>,
    scope: String,
    id: String,
    started: bool,
}

impl Ticket {
    fn new(link: &Arc<Link>, scope: &str, id: &str) -> Ticket {
        Ticket {
            link: Arc::clone(link),
            scope: scope.to_owned(),
            id: id.to_owned(),
            started: false,
        }
    }

    /// Runs the tool call and records how it ended. `sessions`: the tabs its receipt names (an open's are read from
    /// the receipt itself). The record is written before main is asked: a journal that cannot be written runs
    /// nothing (the id is released, so a retry may run once it can).
    async fn run(
        mut self,
        link: &Arc<Link>,
        caller: &Arc<Caller>,
        tool: Box<RawValue>,
        args: Option<Box<RawValue>>,
        sessions: Vec<String>,
    ) -> Result<Answer, Failure> {
        let written = self.link.requests().started(&self.scope, &self.id);
        if let Err(why) = written {
            return Err(failure(
                "request_journal_unavailable",
                format!("Nothing ran: {why}. Try again once Momo can write its control folder."),
            ));
        }
        self.started = true;
        let pending = link.run_owned(caller, tool, args);
        let finishing = tokio::spawn(async move {
            let answer = pending.await;
            let outcome = match &answer.result {
                Ok(raw) => match serde_json::from_str::<Outcome>(raw.get()) {
                    Ok(told) if told.is_error => requests::Outcome::Failed {
                        code: "tool_error".into(),
                        message: told.text,
                    },
                    Ok(told) => requests::Outcome::Completed { receipt: told.text },
                    Err(error) => requests::Outcome::Interrupted {
                        message: format!("Momo's answer could not be read: {error}"),
                    },
                },
                Err(message) => requests::Outcome::Interrupted {
                    message: format!("Momo did not answer: {message}"),
                },
            };
            let sessions = match &outcome {
                requests::Outcome::Completed { receipt } if sessions.is_empty() => {
                    requests::opened_sessions(receipt)
                }
                _ => sessions,
            };
            self.link
                .requests()
                .finish(&self.scope, &self.id, outcome, sessions);
            answer
        });
        Ok(finishing.await.unwrap_or_else(|_| Answer {
            result: Err("The request's task ended before Momo answered".into()),
            at: 0,
            began: None,
        }))
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if !self.started {
            self.link.requests().release(&self.scope, &self.id);
        }
    }
}

/// `momo open --request-id`: the open runs once per id and payload (with the caller's folder, where an open without
/// one starts).
async fn open_once(
    link: &Arc<Link>,
    connection: &Connection,
    request: &Frame,
    tool: Box<RawValue>,
    id: String,
) -> Result<String, Failure> {
    let args: serde_json::Value = request
        .value("args")
        .and_then(|args| serde_json::from_str(args.get()).ok())
        .unwrap_or_default();
    let print = requests::fingerprint(&json!({
        "action": "open", "args": args, "cwd": connection.caller.cwd,
    }));
    let target = json!({
        "folder": args.get("folder").cloned().unwrap_or_else(|| json!(connection.caller.cwd)),
        "device": args.get("device"),
        "reopen": args.get("reopen"),
    });
    let claim = link.requests().claim(
        &connection.caller.request_scope(),
        &id,
        Action::Open,
        &print,
        target,
    );
    if claim != Claim::Fresh {
        return replay(link, connection, &id, Action::Open, claim, None).await;
    }
    let ticket = Ticket::new(link, &connection.caller.request_scope(), &id);
    let answer = ticket
        .run(
            link,
            &connection.caller,
            tool,
            request.value("args").map(ToOwned::to_owned),
            Vec::new(),
        )
        .await?;
    let outcome: Outcome = match answer.result {
        Ok(outcome) => serde_json::from_str(outcome.get())
            .map_err(|error| failure("unavailable", error.to_string()))?,
        Err(message) => return Err(failure("unavailable", message)),
    };
    json(&json!({ "text": outcome.text, "isError": outcome.is_error, "requestId": id }))
}

/// What main's read-only lookup says of a session name: the open tab of this app that holds it (and the device it
/// runs on), or that only a saved session matches. Nothing is opened or joined to answer it.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Lookup {
    #[serde(default)]
    refused: Option<Refused>,
    #[serde(default)]
    tab: Option<String>,
    #[serde(default)]
    device: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Refused {
    code: String,
    message: String,
}

/// Main's lookup of `name` (none: only whether the control tools are on). The tools turned off, a name that matches
/// nothing, and a session hidden from agents are refused.
async fn lookup(link: &Link, caller: &Arc<Caller>, name: Option<&str>) -> Result<Lookup, Failure> {
    let name = name
        .map(|name| RawValue::from_string(json!(name).to_string()))
        .transpose()
        .map_err(|error| failure("unavailable", error.to_string()))?;
    let found: Lookup = match link.lookup(caller, name).await.result {
        Ok(text) => serde_json::from_str(text.get())
            .map_err(|error| failure("unavailable", error.to_string()))?,
        Err(message) => return Err(failure("session_not_found", message)),
    };
    match found.refused {
        Some(Refused { code, message }) => Err(failure(
            match code.as_str() {
                "control_off" => "control_off",
                "session_not_found" => "session_not_found",
                _ => "unavailable",
            },
            message,
        )),
        None => Ok(found),
    }
}

/// The sessions a record is about: the ones its receipt names, the session a send went to and the one an open
/// reopened.
fn about(record: &requests::Record) -> Vec<String> {
    let mut names = record.sessions.clone();
    for key in ["session", "reopen"] {
        if let Some(name) = record.target.get(key).and_then(serde_json::Value::as_str)
            && !names.iter().any(|known| known == name)
        {
            names.push(name.to_owned());
        }
    }
    names
}

/// Whether every session `names` holds still resolves for the caller (read only): one hidden from agents, one gone,
/// or a lookup that fails withholds everything the record says (fail closed). A record that names no session (an
/// `open` cut off before it learned which session it made) cannot be checked, so it is withheld too.
async fn visible(link: &Link, caller: &Arc<Caller>, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    for name in names {
        if lookup(link, caller, Some(name)).await.is_err() {
            return false;
        }
    }
    true
}

const WITHHELD: &str = "its receipt is withheld: a session it names is no longer one you can see (hidden from agents, or closed)";

/// The `--caller` a next step needs to reach the same ids.
fn caller_flag(caller: &Caller) -> Vec<String> {
    if caller.name == "cli" {
        Vec::new()
    } else {
        vec!["--caller".into(), caller.name.clone()]
    }
}

/// The wait a replayed `send --wait` still asks for.
#[derive(Clone, Copy)]
struct Resume {
    until: Option<Until>,
    timeout: Option<f64>,
}

/// What a replayed send's wait settles on. The message was sent before, and only what happens from now on is seen:
/// `done` holds on a turn end heard since the replay began (never on `blocked`, which waits on the person, nor on an
/// idle session alone); `any` on any step heard. A session that stays idle or stopped past `grace` (its turn ended
/// before the replay, or never started) cannot be told done: it answers `unverified`, never `done`. The states hold as
/// a plain wait reads them.
fn resumed(
    look: &Look,
    tab: &str,
    until: Option<Until>,
    mark: u64,
    grace: Instant,
) -> Result<Option<String>, Failure> {
    let Some(view) = look.view() else {
        return Err(gone(tab));
    };
    if look.since(mark).any(|step| step.kind == StepKind::Released) {
        return Err(gone(tab));
    }
    let ended = look.since(mark).rfind(|step| step.kind == StepKind::Ended);
    let answer = |state: SessionState, matched: &'static str, stop_reason: Option<&str>| {
        json(&Waited {
            session: &view.session,
            title: &view.title,
            state,
            matched,
            stop_reason,
        })
        .map(Some)
    };
    match until {
        Some(Until::Done) | Some(Until::Any) => {
            let edge = match until {
                Some(Until::Done) => ended,
                _ => look.since(mark).next(),
            };
            if let Some(step) = edge {
                let state = match step.kind {
                    StepKind::Working => SessionState::Working,
                    StepKind::Blocked => SessionState::Blocked,
                    StepKind::Ended | StepKind::Released => SessionState::Idle,
                };
                let matched = until.map_or("settled", Until::name);
                return answer(state, matched, step.stop_reason.as_deref());
            }
            let quiet = matches!(view.state, SessionState::Idle | SessionState::Stopped);
            if quiet && look.at >= grace {
                return answer(view.state, "unverified", None);
            }
            Ok(None)
        }
        _ => {
            let settled = match until {
                Some(Until::Idle) => view.state == SessionState::Idle,
                Some(Until::Blocked) => view.state == SessionState::Blocked,
                _ => matches!(
                    view.state,
                    SessionState::Idle | SessionState::Blocked | SessionState::Stopped
                ),
            };
            if !settled {
                return Ok(None);
            }
            let matched = until.map_or("settled", Until::name);
            answer(
                view.state,
                matched,
                ended.and_then(|step| step.stop_reason.as_deref()),
            )
        }
    }
}

/// A replayed send's wait on the session it went to: nothing is sent again.
async fn rewait(
    link: &Arc<Link>,
    connection: &Connection,
    session: &str,
    resume: Resume,
) -> Result<String, Failure> {
    let deadline = resume.timeout.map(after);
    let watching = link.watch();
    let flow = async {
        let name = RawValue::from_string(json!(session).to_string())
            .map_err(|error| failure("unavailable", error.to_string()))?;
        let (view, _) = resolve(link, &connection.caller, name).await?;
        watching.bind(&view.session);
        // A turn the replayed message starts may not have begun yet: an idle session gets the send's start wait.
        let grace = Instant::now() + Duration::from_millis(link.tuning.start_wait_ms);
        link.until(&watching, |look| {
            resumed(look, &view.session, resume.until, watching.born, grace)
        })
        .await
    };
    bounded(deadline, flow, || {
        failure(
            "timeout",
            format!(
                "Send timed out after {} ms (the message was sent before and was not sent again)",
                js::number(resume.timeout.unwrap_or_default())
            ),
        )
    })
    .await
}

/// An id `claim` found used: its first outcome when it is the same call (the receipt exactly as it was, with
/// `replayed`), else why nothing ran. A record about a session the caller can no longer see says nothing of it.
async fn replay(
    link: &Arc<Link>,
    connection: &Connection,
    id: &str,
    action: Action,
    claim: Claim,
    wait: Option<Resume>,
) -> Result<String, Failure> {
    match claim {
        Claim::Fresh => Err(failure("unavailable", "the request was not replayed")),
        Claim::Replay(record) => match &record.outcome {
            Some(requests::Outcome::Completed { receipt }) => {
                let shown = visible(link, &connection.caller, &about(&record)).await;
                if !shown {
                    let text =
                        format!("Request {id} was already done, so nothing ran again; {WITHHELD}.");
                    if wait.is_some() {
                        return Err(failure(
                            "session_not_found",
                            format!("{text} Its session cannot be waited on."),
                        ));
                    }
                    return match action {
                        Action::Send => json(&json!({
                            "receipt": text, "replayed": true, "requestId": id, "receiptWithheld": true,
                        })),
                        Action::Open => json(&json!({
                            "text": text, "isError": false, "replayed": true, "requestId": id,
                            "receiptWithheld": true,
                        })),
                    };
                }
                match action {
                    Action::Send => {
                        let mut doc = json!({
                            "receipt": receipt, "replayed": true, "requestId": id, "receiptWithheld": false,
                        });
                        if let (Some(resume), Some(session)) = (wait, record.sessions.first()) {
                            let waited = rewait(link, connection, session, resume).await?;
                            doc["waited"] = serde_json::from_str(&waited)
                                .map_err(|error| failure("unavailable", error.to_string()))?;
                        }
                        json(&doc)
                    }
                    Action::Open => json(&json!({
                        "text": receipt, "isError": false, "replayed": true, "requestId": id,
                        "receiptWithheld": false,
                    })),
                }
            }
            Some(requests::Outcome::Failed { message, .. }) => {
                let why = if visible(link, &connection.caller, &about(&record)).await {
                    message.clone()
                } else {
                    "its failure is withheld: a session it names is no longer one you can see"
                        .into()
                };
                Err(failure(
                    "request_failed",
                    format!(
                        "Request {id} already ran and failed, so nothing ran again: {why}. To try again, use a new request id."
                    ),
                ))
            }
            Some(requests::Outcome::Interrupted { message }) => {
                let why = if visible(link, &connection.caller, &about(&record)).await {
                    message.clone()
                } else {
                    "withheld: a session it names is no longer one you can see".into()
                };
                Err(failure(
                    "request_outcome_unknown",
                    format!(
                        "Request {id} was started but how it ended is unknown ({why}): it may have taken effect, so nothing ran again. Check the session before trying again with a new request id."
                    ),
                ))
            }
            None => Err(failure(
                "request_in_progress",
                format!("Request {id} is still running; nothing ran again."),
            )),
        },
        Claim::Conflict(record) => Err(failure(
            "request_conflict",
            format!(
                "Request id {id} was already used for another {} ({}), so nothing ran. Replay it with exactly the same command, or use a new request id.",
                record.action.name(),
                record.state(),
            ),
        )),
        Claim::InProgress(_) => Err(failure(
            "request_in_progress",
            format!("Request {id} is still running; nothing ran again."),
        )),
        Claim::Unavailable(why) => Err(failure(
            "request_journal_unavailable",
            format!("Nothing ran under request {id}: {why}."),
        )),
        Claim::Expired(expired) => Err(failure(
            "request_expired",
            format!(
                "Request id {id} ({} at {}) has expired: its outcome is no longer kept, so nothing ran. Check the sessions before sending again with a new request id.",
                expired.action.name(),
                crate::agentctl::app::text::iso_ms(expired.at),
            ),
        )),
    }
}

/// `momo request show ID`: what became of one of this caller name's request ids.
async fn request_show(
    link: &Link,
    connection: &Connection,
    request: &Frame,
) -> Result<String, Failure> {
    if request.text("action").as_deref() != Some("show") {
        return Err(failure("bad_request", "action must be show"));
    }
    let Some(id) = request_id_of(request)? else {
        return Err(failure("bad_request", "requestId must be text"));
    };
    let caller = &connection.caller;
    let mut show = vec![
        "momo".to_owned(),
        "request".into(),
        "show".into(),
        id.clone(),
    ];
    show.extend(caller_flag(caller));
    show.push("--json".into());
    let shown = link.requests().show(&caller.request_scope(), &id);
    let doc = match shown {
        Shown::Unavailable(why) => {
            return Err(failure(
                "request_journal_unavailable",
                format!("What became of request {id} cannot be told: {why}."),
            ));
        }
        Shown::Unknown => {
            return Err(failure(
                "request_unknown",
                format!(
                    "No request \"{id}\" of caller \"{}\" is known: it never reached Momo, or it was forgotten (an expired id is kept 7 days), so nothing ran under it here.",
                    caller.name
                ),
            ));
        }
        Shown::Expired(expired) => json!({
            "requestId": id,
            "state": "expired",
            "action": expired.action.name(),
            "at": crate::agentctl::app::text::iso_ms(expired.at),
            "expiredAt": crate::agentctl::app::text::iso_ms(expired.expired_at),
            "receipt": null,
            "nextSteps": [{
                "argv": ["momo", "sessions", "--json"],
                "why": "Its outcome is gone: check the sessions before doing it again under a new request id.",
            }],
        }),
        Shown::Record(record) => {
            // A record about a session the caller can no longer see says nothing of it: not its name, folder or
            // receipt, nor the failure text (fail closed; `--caller` is only a label).
            let shown = visible(link, caller, &about(&record)).await;
            let mut doc = json!({
                "requestId": id,
                "state": record.state(),
                "action": record.action.name(),
                "target": if shown { record.target.clone() } else { serde_json::Value::Null },
                "at": crate::agentctl::app::text::iso_ms(record.at),
                "finishedAt": record.finished_at.map(crate::agentctl::app::text::iso_ms),
                "receipt": null,
            });
            if !shown {
                doc["receiptWithheld"] = json!(true);
                doc["withheld"] = json!(WITHHELD);
            }
            let said = |message: &str| {
                if shown {
                    message.to_owned()
                } else {
                    "withheld: a session it names is no longer one you can see".to_owned()
                }
            };
            let steps = match &record.outcome {
                None => {
                    json!([{ "argv": show, "why": "It is still running: ask again in a moment." }])
                }
                Some(requests::Outcome::Completed { receipt }) => {
                    if shown {
                        doc["receipt"] = json!(receipt);
                        doc["sessions"] = json!(record.sessions);
                    }
                    match record.sessions.first() {
                        Some(session) if shown => json!([{
                            "argv": ["momo", "state", session],
                            "why": "Where the session is now.",
                        }]),
                        _ => {
                            json!([{ "argv": ["momo", "sessions", "--json"], "why": "The sessions you can reach." }])
                        }
                    }
                }
                Some(requests::Outcome::Failed { code, message }) => {
                    doc["error"] = json!({ "code": code, "message": said(message) });
                    json!([{ "why": "It failed and runs no more: to try again, use a new request id." }])
                }
                Some(requests::Outcome::Interrupted { message }) => {
                    doc["error"] = json!({ "code": "outcome_unknown", "message": said(message) });
                    doc["outcomeUnknown"] = json!(true);
                    json!([
                        { "argv": ["momo", "sessions", "--json"], "why": "It may have taken effect: check before trying again." },
                        { "why": "Then use a new request id; this one never runs again." },
                    ])
                }
            };
            doc["nextSteps"] = steps;
            doc
        }
    };
    json(&doc)
}

/// Main's terminal list for `tab` (all agents may see when none), each read from `offsets`.
async fn listed(
    link: &Link,
    caller: &Arc<Caller>,
    tab: Option<&str>,
    offsets: serde_json::Value,
) -> Result<Listed, Failure> {
    let query = json!({ "tab": tab, "offsets": offsets }).to_string();
    let query =
        RawValue::from_string(query).map_err(|error| failure("unavailable", error.to_string()))?;
    match link.terminals(caller, query).await.result {
        Ok(text) => Listed::parse(text.get()),
        Err(message) => Err(failure("unavailable", message)),
    }
}

/// `momo terminal list|read|wait` (read only).
async fn terminal(
    link: &Arc<Link>,
    connection: &Connection,
    request: &Frame,
) -> Result<String, Failure> {
    if let Some(device) = request.text("device")
        && device != "local"
    {
        return Err(failure(
            "device_unsupported",
            format!(
                "Only this computer's terminals can be read from the CLI (--device local), not \"{device}\"'s"
            ),
        ));
    }
    let caller = &connection.caller;
    // The same gate as every control tool: turned off, nothing is listed or read.
    lookup(link, caller, None).await?;
    let incarnation = match request.raw("incarnation") {
        None => None,
        Some(raw) => match frame::text_of(raw) {
            Some(text) if !text.trim().is_empty() => Some(text),
            _ => {
                return Err(failure(
                    "bad_request",
                    "incarnation must be the incarnation a list or read returned",
                ));
            }
        },
    };
    match request.text("action").as_deref() {
        Some("list") => {
            // Read only: the name is looked up, never opened or joined into a tab.
            let tab = match request.text("session") {
                Some(name) if !name.is_empty() => {
                    let found = lookup(link, caller, Some(&name)).await?;
                    match (found.tab, found.device) {
                        (Some(tab), None) => Some(tab),
                        (Some(_), Some(_)) => {
                            return Err(failure(
                                "device_unsupported",
                                format!(
                                    "\"{name}\" runs on a paired computer: only this computer's terminals can be read from the CLI"
                                ),
                            ));
                        }
                        (None, _) => {
                            return Err(failure(
                                "session_not_found",
                                format!(
                                    "\"{name}\" is not open in a tab here, so it has no terminals"
                                ),
                            ));
                        }
                    }
                }
                Some(_) => return Err(failure("bad_request", "session must be a name")),
                None if request.raw("session").is_some() => {
                    return Err(failure("bad_request", "session must be a name"));
                }
                None => None,
            };
            let listed = listed(link, caller, tab.as_deref(), json!({})).await?;
            json(&listed.list())
        }
        Some("read") => {
            let selector = terminal_name(request)?;
            let cursor = terminals::cursor_of(request.raw("cursor"))?;
            let lines = terminals::lines_of(request.raw("lines"))?;
            let now = listed(link, caller, None, json!({})).await?;
            let row = now.find(&selector)?;
            let from = cursor.unwrap_or_else(|| row.offset.saturating_sub(terminals::TAIL_WINDOW));
            let (id, tab) = (row.terminal.clone(), row.tab.clone());
            let bound = incarnation.or_else(|| row.incarnation_of(now.host.as_deref()));
            let read = listed(link, caller, Some(&tab), json!({ id.clone(): from })).await?;
            let row = read
                .terminals
                .iter()
                .find(|row| row.terminal == id)
                .ok_or_else(|| terminals::closed(&id))?;
            terminals::same_shell(row, read.host.as_deref(), bound.as_deref())?;
            json(&terminals::read(row, read.host.as_deref(), cursor, lines))
        }
        Some("wait") => {
            let selector = terminal_name(request)?;
            if request.text("for").is_some_and(|wanted| wanted != "exit") {
                return Err(failure("bad_request", "for must be exit"));
            }
            let timeout = positive_ms(request.raw("timeoutMs"), "timeoutMs")?;
            let deadline = timeout.map(after);
            let beat = Duration::from_millis(link.tuning.poll_ms);
            let flow = async {
                let first = listed(link, caller, None, json!({})).await?;
                let row = first.find(&selector)?;
                let id = row.terminal.clone();
                // The shell this wait is about: the one asked for, else the one running now. A restart since is a
                // new shell, whose exit is not this one's.
                let bound = incarnation.or_else(|| row.incarnation_of(first.host.as_deref()));
                loop {
                    let now = listed(link, caller, None, json!({})).await?;
                    let Some(row) = now.terminals.iter().find(|row| row.terminal == id) else {
                        return Err(terminals::closed(&id));
                    };
                    terminals::same_shell(row, now.host.as_deref(), bound.as_deref())?;
                    match row.status() {
                        "running" => {}
                        "failed" => return Err(terminals::failed(row)),
                        _ => return json(&terminals::ended(row, now.host.as_deref())),
                    }
                    tokio::time::sleep(beat).await;
                }
            };
            bounded(deadline, flow, || {
                failure(
                    "timeout",
                    format!(
                        "The terminal was still running after {} ms (this is no exit: wait again, or read it)",
                        js::number(timeout.unwrap_or_default())
                    ),
                )
            })
            .await
        }
        _ => Err(failure("bad_request", "action must be list, read or wait")),
    }
}

fn terminal_name(request: &Frame) -> Result<String, Failure> {
    request
        .text("terminal")
        .filter(|name| !name.is_empty())
        .ok_or_else(|| failure("bad_request", "terminal must be a terminal id"))
}
