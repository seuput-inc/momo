//! The command table and `parse`: argv to a request body, with node `util.parseArgs` strict semantics.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::number::{is_integer, js_number, js_trim, to_json};
use crate::protocol::WAIT_UNTIL;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A string.
    S,
    /// A boolean.
    B,
    /// A non-negative finite number.
    N,
    /// A string given any number of times.
    M,
}

impl Kind {
    /// The type `agent-context` reports.
    pub fn name(self) -> &'static str {
        match self {
            Kind::S => "string",
            Kind::B => "boolean",
            Kind::N => "number",
            Kind::M => "string[]",
        }
    }
}

/// Who may run a command, as `agent-context` reports it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// Answered by the CLI itself: no running Momo, socket or token.
    Offline,
    /// Any process on this computer, through the control socket as a self-declared outside caller.
    OutsideCli,
    /// Through the socket too, but the tool works only from a bot's chat folder.
    BotOnly,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Scope::Offline => "offline",
            Scope::OutsideCli => "outside-cli",
            Scope::BotOnly => "bot-only",
        }
    }
}

/// What a file flag stands in for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Replaces {
    /// The positional at this index (its name as the usage shows it).
    Positional(usize, &'static str),
    /// Another flag.
    Flag(&'static str),
}

/// A flag that reads a message from a file (`-`: stdin) in place of a positional or a literal flag, so multi-line
/// text never goes through a shell's quoting (PowerShell's above all).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FileFlag {
    pub flag: &'static str,
    pub replaces: Replaces,
    /// Where the text goes in the request body.
    pub target: &'static [&'static str],
}

/// A file `run` reads into the body at `target` before sending it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FileInput {
    pub path: String,
    pub target: &'static [&'static str],
}

/// What `run` makes of an answer beyond printing it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Render {
    #[default]
    Plain,
    /// `worktree ps`: the tool's JSON text as a table, or the document itself with `--json`.
    Worktrees,
    /// `worktree show`: one row the selector names, or a structured refusal.
    WorktreeShow {
        selector: String,
        device: Option<String>,
    },
    /// `read --cursor`: the tool's JSON page as lines, or the document itself with `--json`.
    Forward,
}

/// `-` was given: `run` reads stdin and puts it at `path` of the body (parsed as JSON when `json`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StdinTarget {
    pub path: &'static [&'static str],
    pub json: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct RunCommand {
    pub name: &'static str,
    pub scope: Scope,
    pub body: Map<String, Value>,
    pub stdin: Option<StdinTarget>,
    pub file: Option<FileInput>,
    pub render: Render,
    pub socket: Option<String>,
    pub caller: Option<String>,
    pub json: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Command {
    Help(Option<String>),
    Run(Box<RunCommand>),
    Usage(String),
}

#[derive(Clone, Debug)]
enum Flag {
    Str(String),
    Bool,
    Num(f64),
    List(Vec<String>),
}

struct Parsed {
    v: HashMap<&'static str, Flag>,
    pos: Vec<String>,
}

impl Parsed {
    fn str(&self, flag: &str) -> Option<&str> {
        match self.v.get(flag) {
            Some(Flag::Str(s)) => Some(s),
            _ => None,
        }
    }
    fn bool(&self, flag: &str) -> bool {
        matches!(self.v.get(flag), Some(Flag::Bool))
    }
    fn num(&self, flag: &str) -> Option<f64> {
        match self.v.get(flag) {
            Some(Flag::Num(n)) => Some(*n),
            _ => None,
        }
    }
    fn list(&self, flag: &str) -> Option<&[String]> {
        match self.v.get(flag) {
            Some(Flag::List(l)) => Some(l),
            _ => None,
        }
    }
    fn json(&self, flag: &str) -> Option<Value> {
        Some(match self.v.get(flag)? {
            Flag::Str(s) => Value::String(s.clone()),
            Flag::Bool => Value::Bool(true),
            Flag::Num(n) => to_json(*n),
            Flag::List(l) => json!(l),
        })
    }
    /// The named flags that were given, as a tool's args (flag `every-minutes` is `every_minutes`).
    fn args(&self, names: &[&str]) -> Map<String, Value> {
        let mut out = Map::new();
        self.args_into(&mut out, names);
        out
    }
    fn args_into(&self, out: &mut Map<String, Value>, names: &[&str]) {
        for name in names {
            if let Some(value) = self.json(name) {
                out.insert(name.replace('-', "_"), value);
            }
        }
    }
    fn pos(&self, at: usize) -> Option<&str> {
        self.pos.get(at).map(String::as_str)
    }
}

struct Built {
    body: Map<String, Value>,
    stdin: Option<StdinTarget>,
    render: Render,
}

impl Built {
    fn of(body: Map<String, Value>) -> Built {
        Built {
            body,
            stdin: None,
            render: Render::Plain,
        }
    }
}

type Build = fn(&Parsed) -> Result<Built, String>;

pub struct Spec {
    pub name: &'static str,
    pub usage: &'static str,
    pub summary: &'static str,
    pub flags: &'static [(&'static str, Kind)],
    pub min: usize,
    pub max: usize,
    build: Build,
    pub scope: Scope,
    /// The `momo_*` tool it reaches (`*`: any; empty: a socket method or a local command).
    pub tool: &'static str,
    /// Its positionals as the usage names them (`[X]` optional, `X...` repeated).
    pub positionals: &'static [&'static str],
    /// The first positional's choices, the same list its builder checks.
    pub actions: &'static [&'static str],
    pub aliases: &'static [&'static str],
    pub files: &'static [FileFlag],
    /// Flag pairs that exclude each other.
    pub exclusive: &'static [(&'static str, &'static str)],
}

fn body(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn tool(name: &str, args: impl Into<Value>) -> Built {
    Built::of(body(
        json!({ "method": "tool", "tool": name, "args": args.into() }),
    ))
}

fn with_stdin(mut built: Built, path: &'static [&'static str], json: bool) -> Built {
    built.stdin = Some(StdinTarget { path, json });
    built
}

fn one_of(value: Option<&str>, allowed: &[&str], flag: &str) -> Result<(), String> {
    match value {
        Some(v) if !allowed.contains(&v) => {
            Err(format!("--{flag} is one of {}", allowed.join(", ")))
        }
        _ => Ok(()),
    }
}

fn parse_json(text: &str, what: &str) -> Result<Value, String> {
    crate::json::parse(text.as_bytes()).ok_or_else(|| format!("{what} is not valid JSON"))
}

/// node's wording for an option `parseArgs` does not know (its closing quote is missing there too).
fn unknown_option(shown: &str) -> String {
    format!(
        "Unknown option '{shown}'. To specify a positional argument starting with a '-', place it at the end of the command after '--', as in '-- \"{shown}\""
    )
}

/// A positional that may be `-` (read stdin): otherwise the value goes into the tool's args at `field`.
fn text_arg(
    value: Option<&str>,
    name: &str,
    mut args: Map<String, Value>,
    path: &'static [&'static str],
) -> Built {
    match value {
        Some("-") => with_stdin(tool(name, args), path, false),
        Some(v) => {
            args.insert(path[path.len() - 1].into(), v.into());
            tool(name, args)
        }
        None => tool(name, args),
    }
}

fn session(p: &Parsed) -> Map<String, Value> {
    let mut a = Map::new();
    a.insert("session".into(), p.pos(0).unwrap_or_default().into());
    a
}

fn build_sessions(p: &Parsed) -> Result<Built, String> {
    one_of(p.str("scope"), &["window", "app", "stored"], "scope")?;
    one_of(p.str("status"), &["running", "waiting", "idle"], "status")?;
    Ok(tool(
        "momo_sessions",
        p.args(&[
            "scope", "device", "folder", "status", "mine", "query", "limit",
        ]),
    ))
}

/// `--mode plan` from before Plan mode was removed: the refusal the core gives `momo_session_open` too.
const PLAN_REMOVED: &str = "Plan mode was removed from Momo: use --mode goal (the message becomes its goal) or no --mode (a plain first message)";

fn build_open(p: &Parsed) -> Result<Built, String> {
    if p.str("mode") == Some("plan") {
        return Err(PLAN_REMOVED.into());
    }
    one_of(p.str("mode"), &["goal"], "mode")?;
    one_of(
        p.str("show"),
        &["background", "focus", "split-right", "split-down"],
        "show",
    )?;
    let mut a = p.args(&[
        "folder", "device", "model", "mode", "reopen", "restore", "show", "item",
    ]);
    let request = request_id(p)?;
    let (branch, base) = (p.str("branch"), p.str("base"));
    if branch.is_some() || base.is_some() {
        let mut worktree = Map::new();
        if let Some(branch) = branch {
            worktree.insert("branch".into(), branch.into());
        }
        if let Some(base) = base {
            worktree.insert("base".into(), base.into());
        }
        a.insert("worktree".into(), worktree.into());
    } else if p.bool("worktree") {
        a.insert("worktree".into(), true.into());
    }
    let mut built = text_arg(p.pos(0), "momo_session_open", a, &["args", "message"]);
    if let Some(id) = request {
        built.body.insert("requestId".into(), id.into());
    }
    Ok(built)
}

/// `--request-id ID` or its alias `--retry-request ID`: one id names one open or send, run at most once. One given
/// empty (or blank) names no request and is refused before anything runs.
fn request_id(p: &Parsed) -> Result<Option<&str>, String> {
    let flag = if p.str("request-id").is_some() {
        "request-id"
    } else {
        "retry-request"
    };
    match p.str(flag) {
        Some(id) if id.trim().is_empty() => Err(format!(
            "--{flag} must not be empty: leave it out, or give the id of this request"
        )),
        id => Ok(id),
    }
}

fn wait_fields(out: &mut Map<String, Value>, until: Option<&str>, timeout: Option<f64>) {
    if let Some(until) = until {
        out.insert("until".into(), until.into());
    }
    if let Some(timeout) = timeout {
        out.insert("timeoutMs".into(), to_json(timeout * 1000.0));
    }
}

fn build_send(p: &Parsed) -> Result<Built, String> {
    let until = p.str("until");
    one_of(until, WAIT_UNTIL, "until")?;
    let timeout = p.num("timeout");
    let stdin = p.pos(1) == Some("-");
    let mut b = Map::new();
    b.insert("method".into(), "send".into());
    b.insert("session".into(), p.pos(0).unwrap_or_default().into());
    b.insert(
        "message".into(),
        if stdin {
            ""
        } else {
            p.pos(1).unwrap_or_default()
        }
        .into(),
    );
    if let Some(id) = request_id(p)? {
        b.insert("requestId".into(), id.into());
    }
    if p.bool("force") {
        b.insert("force".into(), true.into());
    }
    if p.bool("wait") || until.is_some() || timeout.is_some() {
        let mut wait = Map::new();
        wait_fields(&mut wait, until, timeout);
        b.insert("wait".into(), wait.into());
    }
    let built = Built::of(b);
    Ok(if stdin {
        with_stdin(built, &["message"], false)
    } else {
        built
    })
}

fn build_wait(p: &Parsed) -> Result<Built, String> {
    let until = p.str("until");
    one_of(until, WAIT_UNTIL, "until")?;
    let mut b = Map::new();
    b.insert("method".into(), "wait".into());
    b.insert("session".into(), p.pos(0).unwrap_or_default().into());
    wait_fields(&mut b, until, p.num("timeout"));
    Ok(Built::of(b))
}

fn build_state(p: &Parsed) -> Result<Built, String> {
    Ok(Built::of(body(
        json!({ "method": "state", "session": p.pos(0).unwrap_or_default() }),
    )))
}

fn build_result(p: &Parsed) -> Result<Built, String> {
    one_of(p.str("until"), &["all", "any"], "until")?;
    let mut a = p.args(&["wait", "until"]);
    if let Some(timeout) = p.num("timeout") {
        a.insert("timeout_seconds".into(), to_json(timeout));
    }
    if p.pos.len() == 1 {
        a.insert("session".into(), p.pos[0].clone().into());
    } else {
        a.insert("sessions".into(), json!(p.pos));
    }
    Ok(tool("momo_session_result", a))
}

fn build_read(p: &Parsed) -> Result<Built, String> {
    let mut a = session(p);
    p.args_into(&mut a, &["limit", "before"]);
    let Some(after) = p.str("cursor").or(p.str("after")) else {
        return Ok(tool("momo_session_read", a));
    };
    a.insert("after".into(), after.into());
    let mut built = tool("momo_session_read", a);
    built.render = Render::Forward;
    Ok(built)
}

/// `request show ID`: what a `--request-id` did.
fn build_request(p: &Parsed) -> Result<Built, String> {
    let action = p.pos(0).unwrap_or_default();
    one_of(Some(action), REQUEST_ACTIONS, "action")?;
    action_shape(p, "request", &["ID"], &[])?;
    Ok(Built::of(body(json!({
        "method": "request",
        "action": action,
        "requestId": p.pos(1).unwrap_or_default(),
    }))))
}

pub const REQUEST_ACTIONS: &[&str] = &["show"];
pub const TERMINAL_ACTIONS: &[&str] = &["list", "read", "wait"];

/// `terminal list|read|wait`: this computer's terminals, read only.
fn build_terminal(p: &Parsed) -> Result<Built, String> {
    let action = p.pos(0).unwrap_or_default();
    one_of(Some(action), TERMINAL_ACTIONS, "action")?;
    let mut b = Map::new();
    b.insert("method".into(), "terminal".into());
    b.insert("action".into(), action.into());
    match action {
        "list" => action_shape(p, "terminal", &[], &["session", "device"])?,
        "read" => action_shape(
            p,
            "terminal",
            &["ID"],
            &["cursor", "lines", "incarnation", "device"],
        )?,
        _ => {
            action_shape(
                p,
                "terminal",
                &["ID"],
                &["for", "timeout", "incarnation", "device"],
            )?;
            one_of(p.str("for"), &["exit"], "for")?;
        }
    }
    if let Some(id) = p.pos(1) {
        b.insert("terminal".into(), id.into());
    }
    for flag in ["session", "device", "for", "incarnation"] {
        if let Some(value) = p.str(flag) {
            b.insert(flag.into(), value.into());
        }
    }
    if let Some(cursor) = p.num("cursor") {
        b.insert("cursor".into(), to_json(cursor));
    }
    if let Some(lines) = p.num("lines") {
        b.insert("lines".into(), to_json(lines));
    }
    if let Some(timeout) = p.num("timeout") {
        b.insert("timeoutMs".into(), to_json(timeout * 1000.0));
    }
    Ok(Built::of(b))
}

fn build_answer(p: &Parsed) -> Result<Built, String> {
    let mut a = session(p);
    p.args_into(&mut a, &["request", "choice"]);
    if p.bool("approve") {
        a.insert("approve".into(), true.into());
    }
    if p.bool("deny") {
        a.insert("approve".into(), false.into());
    }
    if let Some(answers) = p.str("answers") {
        a.insert("answers".into(), parse_json(answers, "--answers")?);
    }
    if p.str("text") == Some("-") {
        return Ok(with_stdin(
            tool("momo_session_answer", a),
            &["args", "text"],
            false,
        ));
    }
    p.args_into(&mut a, &["text"]);
    Ok(tool("momo_session_answer", a))
}

fn build_stop(p: &Parsed) -> Result<Built, String> {
    let mut a = session(p);
    p.args_into(&mut a, &["close", "delete", "device"]);
    Ok(tool("momo_session_stop", a))
}

fn build_show(p: &Parsed) -> Result<Built, String> {
    one_of(p.str("how"), &["focus", "split-right", "split-down"], "how")?;
    let mut a = session(p);
    p.args_into(&mut a, &["how"]);
    Ok(tool("momo_tab_focus", a))
}

fn build_compare(p: &Parsed) -> Result<Built, String> {
    let mut a = Map::new();
    if !p.pos.is_empty() {
        a.insert("sessions".into(), json!(p.pos));
    }
    p.args_into(&mut a, &["criteria"]);
    Ok(tool("momo_compare", a))
}

fn build_merge(p: &Parsed) -> Result<Built, String> {
    Ok(tool("momo_merge", session(p)))
}

fn build_report(p: &Parsed) -> Result<Built, String> {
    let mut a = Map::new();
    a.insert("kind".into(), p.pos(0).unwrap_or_default().into());
    p.args_into(&mut a, &["to", "dispatch", "id"]);
    if let Some(files) = p.list("file") {
        a.insert("files".into(), json!(files));
    }
    let checks: Vec<Value> = [("pass", true), ("fail", false)]
        .iter()
        .flat_map(|(flag, passed)| {
            p.list(flag)
                .unwrap_or_default()
                .iter()
                .map(move |command| json!({ "command": command, "passed": passed }))
        })
        .collect();
    if !checks.is_empty() {
        a.insert("checks".into(), checks.into());
    }
    Ok(text_arg(p.pos(1), "momo_report", a, &["args", "text"]))
}

const SCHEDULE_ACTIONS: &[&str] = &["create", "list", "cancel"];

fn build_schedule(p: &Parsed) -> Result<Built, String> {
    let action = p.pos(0).unwrap_or_default();
    one_of(Some(action), SCHEDULE_ACTIONS, "action")?;
    let mut a = Map::new();
    a.insert("action".into(), action.into());
    p.args_into(
        &mut a,
        &[
            "name",
            "folder",
            "every-minutes",
            "target",
            "daily-at",
            "model",
            "id",
            "device",
        ],
    );
    if let Some(days) = p.str("days") {
        let days = days
            .split(',')
            .map(|day| {
                let n = js_number(day);
                if is_integer(n) {
                    Ok(to_json(n))
                } else {
                    Err("--days is a comma list of 0-6".to_string())
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        a.insert("days".into(), days.into());
    }
    if p.str("prompt") == Some("-") {
        return Ok(with_stdin(
            tool("momo_schedule", a),
            &["args", "prompt"],
            false,
        ));
    }
    p.args_into(&mut a, &["prompt"]);
    Ok(tool("momo_schedule", a))
}

/// A `bot` or `item` action's positionals after the action and the flags it takes; anything else is a usage error.
fn action_shape(
    p: &Parsed,
    command: &str,
    positionals: &[&str],
    flags: &[&str],
) -> Result<(), String> {
    let action = format!("{command} {}", p.pos(0).unwrap_or_default());
    let given = p.pos.len().saturating_sub(1);
    if let Some(what) = positionals.get(given) {
        return Err(format!("{action} needs {what}"));
    }
    if given > positionals.len() {
        return Err(match positionals.len() {
            0 => format!("{action} takes no argument"),
            1 => format!("{action} takes at most 1 argument"),
            n => format!("{action} takes at most {n} arguments"),
        });
    }
    let mut extra: Vec<&str> =
        p.v.keys()
            .copied()
            .filter(|flag| !flags.contains(flag))
            .collect();
    extra.sort_unstable();
    match extra.first() {
        Some(flag) => Err(format!("--{flag} does not go with {action}")),
        None => Ok(()),
    }
}

const BOT_ACTIONS: &[&str] = &[
    "create",
    "list",
    "pause",
    "resume",
    "set",
    "rename",
    "chat",
    "restart-self",
    "hand",
    "item list",
    "work list",
];

fn build_bot(p: &Parsed) -> Result<Built, String> {
    let action = p.pos(0).unwrap_or("list");
    if matches!(action, "item" | "work") {
        action_shape(p, "bot", &["list"], &[])?;
        if p.pos(1) != Some("list") {
            return Err(format!("expected bot {action} list"));
        }
        return Ok(if action == "item" {
            tool("momo_item", json!({"action":"list"}))
        } else {
            tool("momo_bot", json!({"action":"workers"}))
        });
    }
    // Nested action names are represented as separate argv words.
    if action.contains(' ') {
        return Err("pass bot subcommands as separate words".into());
    }
    // Older clients used both `new-chat BOT` and `chat BOT --chat new`.
    let action = if action == "new-chat" { "chat" } else { action };
    one_of(Some(action), BOT_ACTIONS, "action")?;
    let shape = match action {
        "create" => action_shape(p, "bot", &["NAME"], &["folder", "model"]),
        "list" => action_shape(p, "bot", &[], &["on"]),
        "restart-self" => action_shape(p, "bot", &[], &[]),
        "chat" => action_shape(p, "bot", &["BOT"], &["chat"]),
        "set" => action_shape(
            p,
            "bot",
            &["BOT"],
            &[
                "model",
                "auto-approve",
                "no-auto-approve",
                "stale-days",
                "reach",
            ],
        ),
        "rename" => action_shape(p, "bot", &["BOT", "NAME"], &[]),
        "hand" if p.str("text-file").is_some() => {
            action_shape(p, "bot", &["BOT", "SESSION"], &["text-file"])
        }
        "hand" => action_shape(p, "bot", &["BOT", "SESSION", "TEXT"], &[]),
        _ => action_shape(p, "bot", &["BOT"], &[]),
    };
    shape?;
    let mut a = Map::new();
    let name = if action == "chat" {
        match p.str("chat").unwrap_or("home") {
            "home" | "new" => "home_chat".into(),
            _ => return Err("--chat must be home".into()),
        }
    } else {
        action.replace('-', "_")
    };
    a.insert("action".into(), name.into());
    if let Some(device) = p.str("on") {
        a.insert("device".into(), device.into());
    }
    if let Some(first) = p.pos(1) {
        let key = if action == "create" { "name" } else { "bot" };
        a.insert(key.into(), first.into());
    }
    match action {
        "create" => p.args_into(&mut a, &["folder", "model"]),
        "set" => {
            p.args_into(&mut a, &["model", "auto-approve", "stale-days", "reach"]);
            if p.bool("no-auto-approve") {
                a.insert("auto_approve".into(), false.into());
            }
        }
        "rename" => {
            a.insert("name".into(), p.pos(2).unwrap_or_default().into());
        }
        "hand" => {
            a.insert("session".into(), p.pos(2).unwrap_or_default().into());
            return Ok(text_arg(p.pos(3), "momo_bot", a, &["args", "text"]));
        }
        _ => {}
    }

    Ok(tool("momo_bot", a))
}

const ITEM_ACTIONS: &[&str] = &[
    "add",
    "set",
    "withdraw",
    "self_decide",
    "comment",
    "done",
    "cancel",
    "link",
    "list",
    "show",
];
const ITEM_STATUSES: &[&str] = &[
    "planned",
    "working",
    "review",
    "merge",
    "waiting",
    "needs_you",
    "done",
    "canceled",
];
const ITEM_LINKS: &[&str] = &["url", "file", "session", "pr"];

fn build_item(p: &Parsed) -> Result<Built, String> {
    let action = p.pos(0).unwrap_or_default();
    one_of(Some(action), ITEM_ACTIONS, "action")?;
    let shape = match action {
        "add" => action_shape(
            p,
            "item",
            &["TITLE"],
            &["description", "done-means", "status"],
        ),
        "set" => action_shape(
            p,
            "item",
            &["ITEM"],
            &[
                "status",
                "title",
                "description",
                "ask",
                "option",
                "recommended",
                "image",
                "wait",
                "until",
                "snooze-until",
            ],
        ),
        "withdraw" | "self_decide" => action_shape(p, "item", &["ITEM"], &["question", "note"]),
        "comment" if p.str("text-file").is_some() => {
            action_shape(p, "item", &["ITEM"], &["text-file"])
        }
        "comment" => action_shape(p, "item", &["ITEM", "TEXT"], &[]),
        "done" | "cancel" => action_shape(p, "item", &["ITEM"], &["note"]),
        "link" => action_shape(p, "item", &["ITEM"], ITEM_LINKS),
        "list" => action_shape(p, "item", &[], &["status", "scope", "room"]),
        "show" => action_shape(p, "item", &["ITEM"], &["scope", "room"]),
        _ => action_shape(p, "item", &["ITEM"], &[]),
    };
    shape?;
    one_of(p.str("status"), ITEM_STATUSES, "status")?;
    one_of(p.str("scope"), &["group"], "scope")?;
    if p.str("room").is_some_and(|room| room.trim().is_empty()) {
        return Err("--room needs a group id or name".into());
    }
    if action == "link" && ITEM_LINKS.iter().filter(|f| p.str(f).is_some()).count() != 1 {
        return Err("item link takes one of --url, --file, --session, --pr".into());
    }
    let mut a = Map::new();
    a.insert("action".into(), action.into());
    if let Some(first) = p.pos(1) {
        let key = if action == "add" { "title" } else { "item" };
        a.insert(key.into(), first.into());
    }
    if action == "comment" {
        return Ok(text_arg(p.pos(2), "momo_item", a, &["args", "text"]));
    }
    let stdin = p.str("description") == Some("-");
    p.args_into(&mut a, &["title"]);
    if !stdin {
        p.args_into(&mut a, &["description"]);
    }
    p.args_into(&mut a, &["done-means", "status", "scope", "room", "ask"]);
    if let Some(options) = p.list("option") {
        a.insert("options".into(), json!(options));
    }
    if let Some(images) = p.list("image") {
        a.insert("images".into(), json!(images));
    }
    p.args_into(
        &mut a,
        &[
            "recommended",
            "question",
            "wait",
            "until",
            "snooze-until",
            "note",
            "url",
            "file",
            "session",
            "pr",
        ],
    );
    let built = tool("momo_item", a);
    Ok(if stdin {
        with_stdin(built, &["args", "description"], false)
    } else {
        built
    })
}

fn build_repo(p: &Parsed) -> Result<Built, String> {
    one_of(p.pos(0), &["list"], "action")?;
    let mut args = json!({"rows":true});
    if let Some(device) = p.str("on") {
        args["device"] = json!(device);
    }
    Ok(tool(
        "momo_app",
        json!({"action":"sidebar.projects","args":args}),
    ))
}

fn build_device(p: &Parsed) -> Result<Built, String> {
    one_of(p.pos(0), &["list"], "action")?;
    Ok(tool("momo_app", json!({"action":"remote.devices"})))
}

// Bare `momo mcp` remains the leased stdio server in run.rs. Management goes
// through the same schema, permissions and approval as the chat tool.
const MCP_ACTIONS: &[&str] = &[
    "list", "add", "test", "sign-in", "use", "enable", "disable", "remove",
];
fn build_mcp(p: &Parsed) -> Result<Built, String> {
    one_of(p.pos(0), MCP_ACTIONS, "action")?;
    let op = p.pos(0).unwrap_or_default();
    one_of(p.str("scope"), &["user", "project"], "scope")?;
    let mut args = p.args(&["scope"]);
    if let Some(name) = p.pos(1) {
        args.insert("name".into(), name.into());
    }
    let action = match op {
        "list" => {
            action_shape(p, "mcp", &[], &[])?;
            "extensions.mcp_servers"
        }
        "add" => {
            action_shape(p, "mcp", &["NAME"], &["url", "command", "args", "scope"])?;
            match (p.str("url"), p.str("command")) {
                (Some(url), None) if p.str("args").is_none() => {
                    args.insert("url".into(), url.into());
                    args.insert("transport".into(), "http".into());
                }
                (None, Some(command)) => {
                    args.insert("command".into(), command.into());
                    args.insert("transport".into(), "stdio".into());
                    if let Some(raw) = p.str("args") {
                        let values = parse_json(raw, "--args")?;
                        if !values
                            .as_array()
                            .is_some_and(|a| a.iter().all(Value::is_string))
                        {
                            return Err("--args needs a JSON array of strings".into());
                        }
                        args.insert("args".into(), values);
                    }
                }
                _ => return Err("Use --url URL or --command COMMAND [--args JSON_ARRAY]".into()),
            }
            "extensions.install_mcp"
        }
        "sign-in" | "use" => {
            action_shape(p, "mcp", &["NAME"], &[])?;
            if op == "sign-in" {
                "extensions.mcp_sign_in"
            } else {
                "extensions.mcp_use"
            }
        }
        "test" | "enable" | "disable" | "remove" => {
            action_shape(
                p,
                "mcp",
                &["NAME"],
                if op == "remove" { &["scope"] } else { &[] },
            )?;
            if op == "remove" && p.str("scope").is_none() {
                return Err("mcp remove needs --scope user|project".into());
            }
            args.insert("action".into(), op.into());
            "extensions.mcp_manage"
        }
        _ => return Err("Unknown mcp command. See momo mcp --help".into()),
    };
    Ok(tool("momo_app", json!({"action":action,"args":args})))
}

fn build_app(p: &Parsed) -> Result<Built, String> {
    let action = p.pos(0).unwrap_or_default();
    if action == "list" {
        if p.pos.len() > 1 {
            return Err("app list takes no argument".into());
        }
        return Ok(tool("momo_app_list", p.args(&["area", "query"])));
    }
    if p.str("area").is_some() || p.str("query").is_some() {
        return Err("--area and --query go with app list".into());
    }
    match p.pos(1) {
        None => Ok(tool("momo_app", json!({ "action": action }))),
        Some("-") => Ok(with_stdin(
            tool("momo_app", json!({ "action": action })),
            &["args", "args"],
            true,
        )),
        Some(inner) => {
            let args = parse_json(inner, "the action args")?;
            Ok(tool("momo_app", json!({ "action": action, "args": args })))
        }
    }
}

fn build_call(p: &Parsed) -> Result<Built, String> {
    let name = p.pos(0).unwrap_or_default();
    match p.pos(1) {
        None => Ok(tool(name, Map::new())),
        Some("-") => Ok(with_stdin(tool(name, Map::new()), &["args"], true)),
        Some(inner) => Ok(tool(name, parse_json(inner, "the args")?)),
    }
}

fn build_events(_: &Parsed) -> Result<Built, String> {
    Ok(Built::of(body(json!({ "method": "subscribe" }))))
}

pub const WORKTREE_ACTIONS: &[&str] = &["ps", "show"];
/// How far back `worktree ps` looks unless `--since` says otherwise (`all`: no limit).
pub const WORKTREE_SINCE: &str = "7d";
/// The matches `worktree show` asks for (the tool's maximum): two already make a selector ambiguous.
pub const WORKTREE_SHOW_ROWS: u32 = 100;

/// `30m`, `2h`, `7d`, `1w`, `90s`: what the core's `since` accepts.
pub fn is_age(text: &str) -> bool {
    let digits = text.trim_end_matches(['s', 'm', 'h', 'd', 'w']);
    text.len() == digits.len() + 1
        && (1..=9).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
}

fn build_worktree(p: &Parsed) -> Result<Built, String> {
    let action = p.pos(0).unwrap_or_default();
    one_of(Some(action), WORKTREE_ACTIONS, "action")?;
    let mut a = Map::new();
    a.insert("scope".into(), "worktrees".into());
    let built = if action == "ps" {
        action_shape(p, "worktree", &[], &["since", "device", "repo", "limit"])?;
        let since = p.str("since").unwrap_or(WORKTREE_SINCE);
        if since != "all" {
            if !is_age(since) {
                return Err("--since is an age such as 30m, 2h, 7d or 1w, or all".into());
            }
            a.insert("since".into(), since.into());
        }
        p.args_into(&mut a, &["device"]);
        if let Some(repo) = p.str("repo") {
            a.insert("folder".into(), repo.into());
        }
        p.args_into(&mut a, &["limit"]);
        let mut built = tool("momo_sessions", a);
        built.render = Render::Worktrees;
        built
    } else {
        action_shape(p, "worktree", &["SELECTOR"], &["device"])?;
        p.args_into(&mut a, &["device"]);
        // The core matches the selector among every checkout before it cuts to a page, so a row past the newest
        // hundred is found and a name two rows share is seen as shared.
        let selector = p.pos(1).unwrap_or_default().to_owned();
        a.insert("select".into(), selector.clone().into());
        a.insert("limit".into(), WORKTREE_SHOW_ROWS.into());
        let mut built = tool("momo_sessions", a);
        built.render = Render::WorktreeShow {
            selector,
            device: p.str("device").map(str::to_owned),
        };
        built
    };
    Ok(built)
}

pub const SKILLS_ACTIONS: &[&str] = &["list", "get"];

fn build_skills(p: &Parsed) -> Result<Built, String> {
    let action = p.pos(0).unwrap_or("list");
    one_of(Some(action), SKILLS_ACTIONS, "action")?;
    if action == "list" {
        action_shape(p, "skills", &[], &[])?;
    } else {
        action_shape(
            p,
            "skills",
            &["TOPIC"],
            &["reference", "references", "full"],
        )?;
    }
    let mut b = Map::new();
    b.insert("method".into(), "skills".into());
    b.insert("action".into(), action.into());
    if let Some(topic) = p.pos(1) {
        b.insert("topic".into(), topic.into());
    }
    p.args_into(&mut b, &["reference", "references", "full"]);
    Ok(Built::of(b))
}

fn build_agent_context(p: &Parsed) -> Result<Built, String> {
    for name in &p.pos {
        if spec(name).is_none() && local_spec(name).is_none() {
            return Err(format!("unknown command \"{name}\""));
        }
    }
    Ok(Built::of(body(
        json!({ "method": "agent-context", "commands": p.pos }),
    )))
}

/// A command the checks crate answers before the table here is read (`run`, `heavy`, `check`, `keep`, `checks`).
pub fn local_spec(name: &str) -> Option<&'static momo_checks::cli::LocalSpec> {
    momo_checks::cli::LOCAL_SPECS
        .iter()
        .find(|spec| spec.name == name)
}

use Kind::{B, M, N, S};
use Scope::{BotOnly, Offline, OutsideCli};

const fn file(flag: &'static str, replaces: Replaces, target: &'static [&'static str]) -> FileFlag {
    FileFlag {
        flag,
        replaces,
        target,
    }
}

pub static SPECS: &[Spec] = &[
    Spec {
        name: "mcp",
        usage: "mcp list | add NAME (--url URL | --command COMMAND [--args JSON_ARRAY]) [--scope user|project] | test|sign-in|use|enable|disable NAME | remove NAME --scope user|project",
        summary: "Manage Momo MCP servers from a chat through approved app actions. Bare mcp serves the session over stdio.",
        flags: &[("url", S), ("command", S), ("args", S), ("scope", S)],
        min: 1,
        max: 2,
        build: build_mcp,
        scope: OutsideCli,
        tool: "momo_app",
        positionals: &["list|add|test|sign-in|use|enable|disable|remove", "[NAME]"],
        actions: MCP_ACTIONS,
        aliases: &[],
        files: &[],
        exclusive: &[("url", "command")],
    },
    Spec {
        name: "device",
        usage: "device list",
        summary: "List paired devices and their connection state.",
        flags: &[],
        min: 1,
        max: 1,
        build: build_device,
        scope: OutsideCli,
        tool: "momo_app",
        positionals: &["list"],
        actions: &["list"],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "repo",
        usage: "repo list [--on DEVICE]",
        summary: "List registered projects.",
        flags: &[("on", S)],
        min: 1,
        max: 1,
        build: build_repo,
        scope: OutsideCli,
        tool: "momo_app",
        positionals: &["list"],
        actions: &["list"],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "sessions",
        usage: "sessions [--scope window|app|stored] [--device D] [--folder TEXT] [--status running|waiting|idle] [--mine] [--query TEXT] [--limit N]",
        summary: "List sessions (momo_sessions).",
        flags: &[
            ("scope", S),
            ("device", S),
            ("folder", S),
            ("status", S),
            ("mine", B),
            ("query", S),
            ("limit", N),
        ],
        min: 0,
        max: 0,
        build: build_sessions,
        scope: OutsideCli,
        tool: "momo_sessions",
        positionals: &[],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "open",
        usage: "open [MESSAGE|-] [--prompt-file PATH|-] [--item NUMBER|ID] [--folder F] [--device D] [--model M] [--mode goal] [--worktree [--branch B] [--base REF]] [--reopen ID [--restore]] [--show background|focus|split-right|split-down] [--request-id ID | --retry-request ID]",
        summary: "Open a session (momo_session_open); MESSAGE `-` reads stdin.",
        flags: &[
            ("item", S),
            ("folder", S),
            ("device", S),
            ("model", S),
            ("mode", S),
            ("worktree", B),
            ("branch", S),
            ("base", S),
            ("reopen", S),
            ("restore", B),
            ("show", S),
            ("prompt-file", S),
            ("request-id", S),
            ("retry-request", S),
        ],
        min: 0,
        max: 1,
        build: build_open,
        scope: OutsideCli,
        tool: "momo_session_open",
        positionals: &["[MESSAGE|-]"],
        actions: &[],
        aliases: &[],
        files: &[file(
            "prompt-file",
            Replaces::Positional(0, "MESSAGE"),
            &["args", "message"],
        )],
        exclusive: &[("request-id", "retry-request")],
    },
    Spec {
        name: "send",
        usage: "send SESSION MESSAGE|- [--text-file PATH|-] [--request-id ID | --retry-request ID] [--force] [--wait] [--until idle|blocked|done|any] [--timeout SECONDS]",
        summary: "Message a session; --wait returns after its turn. Refused while it waits on the person unless --force.",
        flags: &[
            ("request-id", S),
            ("retry-request", S),
            ("force", B),
            ("wait", B),
            ("until", S),
            ("timeout", N),
            ("text-file", S),
        ],
        min: 2,
        max: 2,
        build: build_send,
        scope: OutsideCli,
        tool: "momo_session_send",
        positionals: &["SESSION", "MESSAGE|-"],
        actions: &[],
        aliases: &[],
        files: &[file(
            "text-file",
            Replaces::Positional(1, "MESSAGE"),
            &["message"],
        )],
        exclusive: &[("request-id", "retry-request")],
    },
    Spec {
        name: "wait",
        usage: "wait SESSION [--until idle|blocked|done|any] [--timeout SECONDS]",
        summary: "Wait for a session to settle (idle or blocked), or for --until.",
        flags: &[("until", S), ("timeout", N)],
        min: 1,
        max: 1,
        build: build_wait,
        scope: OutsideCli,
        tool: "",
        positionals: &["SESSION"],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "state",
        usage: "state SESSION",
        summary: "A session's state: working, blocked, idle, starting or stopped.",
        flags: &[],
        min: 1,
        max: 1,
        build: build_state,
        scope: OutsideCli,
        tool: "",
        positionals: &["SESSION"],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "result",
        usage: "result SESSION... [--wait] [--until all|any] [--timeout SECONDS]",
        summary: "A session's last answer (momo_session_result).",
        flags: &[("wait", B), ("until", S), ("timeout", N)],
        min: 1,
        max: usize::MAX,
        build: build_result,
        scope: OutsideCli,
        tool: "momo_session_result",
        positionals: &["SESSION..."],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "read",
        usage: "read SESSION [--limit N] [--before CURSOR | --cursor CURSOR]",
        summary: "Read a session's transcript, newest first (momo_session_read); --cursor (alias --after) reads forward from 0, end or a nextCursor, each message once.",
        flags: &[("limit", N), ("before", S), ("cursor", S), ("after", S)],
        min: 1,
        max: 1,
        build: build_read,
        scope: OutsideCli,
        tool: "momo_session_read",
        positionals: &["SESSION"],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[
            ("cursor", "after"),
            ("before", "cursor"),
            ("before", "after"),
        ],
    },
    Spec {
        name: "request",
        usage: "request show ID",
        summary: "What an open or send under --request-id did: completed, in_progress, failed or expired, with its receipt (this caller's ids only).",
        flags: &[],
        min: 1,
        max: 2,
        build: build_request,
        scope: OutsideCli,
        tool: "",
        positionals: &["show", "[ID]"],
        actions: REQUEST_ACTIONS,
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "terminal",
        usage: "terminal list|read|wait [ID] [--session S] [--device local] [--cursor N] [--lines N] [--incarnation INC] [--for exit] [--timeout SECONDS]",
        summary: "This computer's terminals of the sessions you can see, read only: list them, read one forward from --cursor, or wait for it to exit (timeout, close and exit answer apart; --incarnation keeps to one run of its shell, so a restart is told, not read as it).",
        flags: &[
            ("session", S),
            ("device", S),
            ("cursor", N),
            ("lines", N),
            ("incarnation", S),
            ("for", S),
            ("timeout", N),
        ],
        min: 1,
        max: 2,
        build: build_terminal,
        scope: OutsideCli,
        tool: "",
        positionals: &["list|read|wait", "[ID]"],
        actions: TERMINAL_ACTIONS,
        aliases: &["terminals"],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "answer",
        usage: "answer SESSION [--request ID] [--choice TEXT] [--approve | --deny] [--text TEXT|- | --text-file PATH|-] [--answers JSON]",
        summary: "Answer a session's question or approval (momo_session_answer).",
        flags: &[
            ("request", S),
            ("choice", S),
            ("approve", B),
            ("deny", B),
            ("text", S),
            ("answers", S),
            ("text-file", S),
        ],
        min: 1,
        max: 1,
        build: build_answer,
        scope: OutsideCli,
        tool: "momo_session_answer",
        positionals: &["SESSION"],
        actions: &[],
        aliases: &[],
        files: &[file("text-file", Replaces::Flag("text"), &["args", "text"])],
        exclusive: &[("approve", "deny")],
    },
    Spec {
        name: "stop",
        usage: "stop SESSION [--close] [--delete] [--device D]",
        summary: "Stop a session's work; --close closes its tab, --delete removes it.",
        flags: &[("close", B), ("delete", B), ("device", S)],
        min: 1,
        max: 1,
        build: build_stop,
        scope: OutsideCli,
        tool: "momo_session_stop",
        positionals: &["SESSION"],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "show",
        usage: "show SESSION [--how focus|split-right|split-down]",
        summary: "Bring a session's tab forward (momo_tab_focus).",
        flags: &[("how", S)],
        min: 1,
        max: 1,
        build: build_show,
        scope: OutsideCli,
        tool: "momo_tab_focus",
        positionals: &["SESSION"],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "compare",
        usage: "compare [SESSION...] [--criteria TEXT]...",
        summary: "Evidence and a ranked verdict over sessions (momo_compare).",
        flags: &[("criteria", M)],
        min: 0,
        max: usize::MAX,
        build: build_compare,
        scope: OutsideCli,
        tool: "momo_compare",
        positionals: &["[SESSION...]"],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "merge",
        usage: "merge SESSION",
        summary: "Merge a session's worktree branch (momo_merge).",
        flags: &[],
        min: 1,
        max: 1,
        build: build_merge,
        scope: OutsideCli,
        tool: "momo_merge",
        positionals: &["SESSION"],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "report",
        usage: "report KIND TEXT|- [--text-file PATH|-] [--file F]... [--pass CMD]... [--fail CMD]... [--to SESSION] [--dispatch ID] [--id ID]",
        summary: "Send a report (momo_report): kind progress, done, blocked, question, review or note.",
        flags: &[
            ("file", M),
            ("pass", M),
            ("fail", M),
            ("to", S),
            ("dispatch", S),
            ("id", S),
            ("text-file", S),
        ],
        min: 2,
        max: 2,
        build: build_report,
        scope: OutsideCli,
        tool: "momo_report",
        positionals: &["KIND", "TEXT|-"],
        actions: &[],
        aliases: &[],
        files: &[file(
            "text-file",
            Replaces::Positional(1, "TEXT"),
            &["args", "text"],
        )],
        exclusive: &[],
    },
    Spec {
        name: "schedule",
        usage: "schedule create|list|cancel [--name N] [--prompt TEXT|- | --prompt-file PATH|-] [--folder F] [--every-minutes N | --daily-at HH:MM [--days 0,1,..]] [--target self|bot:NAME] [--model M] [--id ID] [--device D]",
        summary: "Recurring runs (momo_schedule).",
        flags: &[
            ("name", S),
            ("prompt", S),
            ("folder", S),
            ("every-minutes", N),
            ("target", S),
            ("daily-at", S),
            ("days", S),
            ("model", S),
            ("id", S),
            ("device", S),
            ("prompt-file", S),
        ],
        min: 1,
        max: 1,
        build: build_schedule,
        scope: OutsideCli,
        tool: "momo_schedule",
        positionals: &["create|list|cancel"],
        actions: SCHEDULE_ACTIONS,
        aliases: &[],
        files: &[file(
            "prompt-file",
            Replaces::Flag("prompt"),
            &["args", "prompt"],
        )],
        exclusive: &[],
    },
    Spec {
        name: "bot",
        usage: "bot [ACTION] [ARGS]; ACTION is chat BOT | restart-self | item ACTION [ARGS] (see momo item --help) | work list | create NAME [--folder F] [--model M] | list [--on DEVICE] | pause BOT | resume BOT | set BOT [--model M] [--auto-approve | --no-auto-approve] [--stale-days N] [--reach DEVICE]... | rename BOT NAME | hand BOT SESSION TEXT|-|--text-file PATH|-",
        summary: "Manage bots (momo_bot). chat returns the bot's home session and creates it if needed. restart-self interrupts and reloads the calling bot chat only. --model \"\" clears it, --stale-days 0 is never.",
        flags: &[
            ("chat", S),
            ("on", S),
            ("folder", S),
            ("model", S),
            ("auto-approve", B),
            ("no-auto-approve", B),
            ("stale-days", N),
            ("reach", M),
            ("text-file", S),
        ],
        min: 0,
        max: 4,
        build: build_bot,
        scope: OutsideCli,
        tool: "momo_bot",
        positionals: &["[ACTION]", "[ARGS]"],
        actions: BOT_ACTIONS,
        aliases: &[],
        files: &[file(
            "text-file",
            Replaces::Positional(3, "TEXT"),
            &["args", "text"],
        )],
        exclusive: &[("auto-approve", "no-auto-approve")],
    },
    Spec {
        name: "item",
        usage: "item ACTION [ARGS]; ACTION is add TITLE [--description D|-] [--done-means D] [--status S] | set ITEM [--status S] [--title T] [--description D|-] [--ask Q] [--option O]... [--recommended N] [--image PATH]... [--wait W] [--until ISO] [--snooze-until ISO] | withdraw ITEM --question ID --note WHY | self_decide ITEM --question ID --note DECISION | comment ITEM TEXT|-|--text-file PATH|- | done ITEM [--note N] | cancel ITEM [--note N] | link ITEM --url U|--file F|--session S|--pr P | list [--status S] [--scope group] [--room ID|NAME] | show ITEM [--scope group] [--room ID|NAME]",
        summary: "A bot's work items (momo_item). ITEM is its number or id, S planned, working, review, merge, waiting, needs_you, done or canceled. Use --scope group or --room ID|NAME to read your group's boards. Only the owning bot can change an item.",
        flags: &[
            ("description", S),
            ("done-means", S),
            ("status", S),
            ("scope", S),
            ("room", S),
            ("title", S),
            ("ask", S),
            ("option", M),
            ("recommended", N),
            ("image", M),
            ("question", N),
            ("wait", S),
            ("until", S),
            ("snooze-until", S),
            ("note", S),
            ("url", S),
            ("file", S),
            ("session", S),
            ("pr", S),
            ("text-file", S),
        ],
        min: 1,
        max: 3,
        build: build_item,
        scope: BotOnly,
        tool: "momo_item",
        positionals: &["ACTION", "[ARGS]"],
        actions: ITEM_ACTIONS,
        aliases: &[],
        files: &[file(
            "text-file",
            Replaces::Positional(2, "TEXT"),
            &["args", "text"],
        )],
        exclusive: &[],
    },
    Spec {
        name: "app",
        usage: "app list [--area A] [--query TEXT]  |  app ACTION [JSON|-]",
        summary: "List (momo_app_list) or run (momo_app) an Momo setting or view action; JSON is the action's args.",
        flags: &[("area", S), ("query", S)],
        min: 1,
        max: 2,
        build: build_app,
        scope: OutsideCli,
        tool: "momo_app",
        positionals: &["list|ACTION", "[JSON|-]"],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "call",
        usage: "call TOOL [JSON|-]",
        summary: "Call any momo_* tool with raw JSON args.",
        flags: &[],
        min: 1,
        max: 2,
        build: build_call,
        scope: OutsideCli,
        tool: "*",
        positionals: &["TOOL", "[JSON|-]"],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "events",
        usage: "events",
        summary: "Print one line per event (state changes, asks, finished turns, reports) until interrupted.",
        flags: &[],
        min: 0,
        max: 0,
        build: build_events,
        scope: OutsideCli,
        tool: "",
        positionals: &[],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "worktree",
        usage: "worktree ps|show [SELECTOR] [--since AGE|all] [--device D] [--repo TEXT] [--limit N]",
        summary: "Checkouts sessions ran in, on this computer and paired devices, newest first (read-only). `ps` lists them with a copyable address; `show ADDRESS` reads one.",
        flags: &[("since", S), ("device", S), ("repo", S), ("limit", N)],
        min: 1,
        max: 2,
        build: build_worktree,
        scope: OutsideCli,
        tool: "momo_sessions",
        positionals: &["ps|show", "[SELECTOR]"],
        actions: WORKTREE_ACTIONS,
        aliases: &["worktrees"],
        files: &[],
        exclusive: &[],
    },
    Spec {
        name: "skills",
        usage: "skills [list|get] [TOPIC] [--reference NAME] [--references] [--full]",
        summary: "Momo's built-in skills and their references, as this binary ships them (works without Momo).",
        flags: &[("reference", S), ("references", B), ("full", B)],
        min: 0,
        max: 2,
        build: build_skills,
        scope: Offline,
        tool: "",
        positionals: &["[list|get]", "[TOPIC]"],
        actions: SKILLS_ACTIONS,
        aliases: &[],
        files: &[],
        exclusive: &[
            ("reference", "references"),
            ("reference", "full"),
            ("references", "full"),
        ],
    },
    Spec {
        name: "agent-context",
        usage: "agent-context [COMMAND...]",
        summary: "Every command's flags, scope and exit codes as data (--json), plus the running app's actions and devices when Momo runs.",
        flags: &[],
        min: 0,
        max: usize::MAX,
        build: build_agent_context,
        scope: Offline,
        tool: "",
        positionals: &["[COMMAND...]"],
        actions: &[],
        aliases: &[],
        files: &[],
        exclusive: &[],
    },
];

pub fn spec(name: &str) -> Option<&'static Spec> {
    SPECS
        .iter()
        .find(|spec| spec.name == name || spec.aliases.contains(&name))
}

const GLOBAL_FLAGS: &str = "[--json] [--socket PATH] [--caller NAME]";

pub fn help_text(topic: Option<&str>) -> String {
    if let Some(topic) = topic.filter(|t| *t != "help") {
        return match (spec(topic), local_spec(topic)) {
            (Some(spec), _) => format!(
                "momo {}\n{}\nFlags for every command: {GLOBAL_FLAGS}\n",
                spec.usage, spec.summary
            ),
            // A local command answers without Momo, so the socket flags do not apply.
            (None, Some(local)) => format!("momo {}\n{}\n", local.usage, local.summary),
            (None, None) => format!("momo: unknown command \"{topic}\"\n{}", help_text(None)),
        };
    }
    let mut out = String::from(
        "momo: drive a running Momo from a terminal, a script or another agent. Works inside or outside Momo.\n\n",
    );
    out.push_str(&format!("Usage: momo <command> [args] {GLOBAL_FLAGS}\n\n"));
    for spec in SPECS.iter().filter(|spec| spec.scope != Scope::Offline) {
        out.push_str(&format!("  {:<10}{}\n", spec.name, spec.summary));
    }
    out.push_str("\nWithout a running Momo:\n");
    out.push_str(&momo_checks::cli::help());
    for spec in SPECS.iter().filter(|spec| spec.scope == Scope::Offline) {
        out.push_str(&format!("  {:<10}{}\n", spec.name, spec.summary));
    }
    out.push_str("  help      `momo help <command>` shows a command's flags.\n\n");
    out.push_str("A message argument of `-` reads it from stdin; --prompt-file, --text-file and --body-file read it from a UTF-8\nfile (or `-`), the safe way from PowerShell. --json prints the raw result (or {ok:false,error} with nextSteps) as JSON.\n");
    out.push_str("Exit codes: 0 ok, 1 failed (tool error, agent_blocked, timeout, session_gone, events_lost, request_conflict, terminal_closed), 2 usage, 3 Momo not running or refused.\n");
    out
}

pub fn parse(argv: &[String]) -> Command {
    let Some(name) = argv.first() else {
        return Command::Help(None);
    };
    if name == "--help" || name == "-h" {
        return Command::Help(None);
    }
    let rest = &argv[1..];
    if name == "help" {
        return if rest.len() > 1 {
            Command::Usage("help takes one command".into())
        } else {
            Command::Help(rest.first().cloned())
        };
    }
    // The nested spelling uses the item command's complete flag, file-input and validation contract.
    if name == "bot" && rest.first().is_some_and(|word| word == "item") {
        return parse(rest);
    }
    let Some(spec) = spec(name) else {
        return Command::Usage(format!("unknown command \"{name}\""));
    };
    parse_command(spec, rest).unwrap_or_else(Command::Usage)
}

#[derive(Default)]
struct Options {
    json: bool,
    help: bool,
    socket: Option<String>,
    caller: Option<String>,
    raw: HashMap<&'static str, Flag>,
}

fn kind_of(spec: &Spec, name: &str) -> Option<(&'static str, Kind)> {
    match name {
        "json" => Some(("json", B)),
        "help" => Some(("help", B)),
        "socket" => Some(("socket", S)),
        "caller" => Some(("caller", S)),
        _ => spec.flags.iter().find(|(flag, _)| *flag == name).copied(),
    }
}

impl Options {
    /// One option token, checked the way strict `parseArgs` checks it.
    fn store(
        &mut self,
        spec: &Spec,
        name: &str,
        value: Option<&str>,
        inline: bool,
    ) -> Result<(), String> {
        let Some((flag, kind)) = kind_of(spec, name) else {
            return Err(unknown_option(&format!("--{name}")));
        };
        if kind == B {
            if value.is_some() {
                let shown = if flag == "help" {
                    "-h, --help"
                } else {
                    &format!("--{flag}")
                };
                return Err(format!("Option '{shown}' does not take an argument"));
            }
            match flag {
                "json" => self.json = true,
                "help" => self.help = true,
                _ => {
                    self.raw.insert(flag, Flag::Bool);
                }
            }
            return Ok(());
        }
        let Some(value) = value else {
            return Err(format!("Option '--{flag} <value>' argument missing"));
        };
        if !inline && value.len() > 1 && value.starts_with('-') {
            return Err(format!(
                "Option '--{flag}' argument is ambiguous.\nDid you forget to specify the option argument for '--{flag}'?\nTo specify an option argument starting with a dash use '--{flag}=-XYZ'."
            ));
        }
        match (flag, kind) {
            ("socket", _) => self.socket = Some(value.into()),
            ("caller", _) => self.caller = Some(value.into()),
            (_, M) => match self
                .raw
                .entry(flag)
                .or_insert_with(|| Flag::List(Vec::new()))
            {
                Flag::List(list) => list.push(value.into()),
                other => *other = Flag::List(vec![value.into()]),
            },
            _ => {
                self.raw.insert(flag, Flag::Str(value.into()));
            }
        }
        Ok(())
    }
}

fn parse_command(spec: &Spec, rest: &[String]) -> Result<Command, String> {
    let mut options = Options::default();
    let mut positionals = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        i += 1;
        if arg == "--" {
            positionals.extend_from_slice(&rest[i..]);
            break;
        }
        if arg == "-" || !arg.starts_with('-') {
            positionals.push(arg.clone());
            continue;
        }
        if let Some(long) = arg.strip_prefix("--") {
            if long.starts_with('=') {
                return Err(unknown_option(arg));
            }
            if let Some((name, value)) = long.split_once('=') {
                options.store(spec, name, Some(value), true)?;
                continue;
            }
            let takes_value = kind_of(spec, long).is_some_and(|(_, kind)| kind != B);
            let value = if takes_value { rest.get(i) } else { None };
            if value.is_some() {
                i += 1;
            }
            options.store(spec, long, value.map(String::as_str), false)?;
            continue;
        }
        for short in arg.chars().skip(1) {
            if short != 'h' {
                // A lone `-x` is named whole, a member of a group (`-hx`) by its letter, as node does.
                let shown = if arg.chars().count() > 2 {
                    short.to_string()
                } else {
                    arg.clone()
                };
                return Err(unknown_option(&shown));
            }
            options.store(spec, "help", None, false)?;
        }
    }
    if options.help {
        return Ok(Command::Help(Some(spec.name.into())));
    }

    let mut v: HashMap<&'static str, Flag> = HashMap::new();
    for (flag, kind) in spec.flags {
        let Some(value) = options.raw.remove(flag) else {
            continue;
        };
        let value = match (kind, value) {
            (N, Flag::Str(text)) => {
                let n = js_number(&text);
                if !n.is_finite() || n < 0.0 || js_trim(&text).is_empty() {
                    return Err(format!("--{flag} is a number"));
                }
                Flag::Num(n)
            }
            (_, value) => value,
        };
        v.insert(*flag, value);
    }
    for (a, b) in spec.exclusive {
        if v.contains_key(a) && v.contains_key(b) {
            return Err(format!("--{a} and --{b} exclude each other"));
        }
    }
    let mut min = spec.min;
    let mut file = None;
    for flag in spec.files {
        let Some(Flag::Str(path)) = v.get(flag.flag) else {
            continue;
        };
        match flag.replaces {
            Replaces::Positional(at, name) => {
                if positionals.len() > at {
                    return Err(format!("{name} and --{} exclude each other", flag.flag));
                }
                min = min.min(at);
            }
            Replaces::Flag(other) => {
                if v.contains_key(other) {
                    return Err(format!("--{other} and --{} exclude each other", flag.flag));
                }
            }
        }
        if path.is_empty() {
            return Err(format!("--{} needs a file path, or - for stdin", flag.flag));
        }
        file = Some(FileInput {
            path: path.clone(),
            target: flag.target,
        });
    }
    if positionals.len() < min {
        let what = spec
            .usage
            .split_whitespace()
            .nth(1)
            .unwrap_or("an argument");
        return Err(format!("{} needs {what}", spec.name));
    }
    if positionals.len() > spec.max {
        let plural = if spec.max == 1 { "" } else { "s" };
        return Err(format!(
            "{} takes at most {} argument{plural}",
            spec.name, spec.max
        ));
    }
    let built = (spec.build)(&Parsed {
        v,
        pos: positionals,
    })?;
    let (stdin, file) = match file {
        Some(FileInput { path, target }) if path == "-" => (
            Some(StdinTarget {
                path: target,
                json: false,
            }),
            None,
        ),
        file => (built.stdin, file),
    };
    Ok(Command::Run(Box::new(RunCommand {
        name: spec.name,
        scope: spec.scope,
        body: built.body,
        stdin,
        file,
        render: built.render,
        socket: options.socket,
        caller: options.caller,
        json: options.json,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    fn run(args: &[&str]) -> RunCommand {
        match parse(&argv(args)) {
            Command::Run(command) => *command,
            other => panic!("not a run: {args:?} -> {other:?}"),
        }
    }

    fn tool(name: &str, args: Value) -> Value {
        json!({ "method": "tool", "tool": name, "args": args })
    }

    #[test]
    fn bot_list_on_passes_the_device_only_to_list() {
        for (args, device) in [
            (&["bot", "list", "--on", "Office Mac"][..], "Office Mac"),
            (&["bot", "list", "--on=dev-a"][..], "dev-a"),
        ] {
            assert_eq!(
                Value::Object(run(args).body),
                tool("momo_bot", json!({"action":"list","device":device}))
            );
        }
        for args in [
            &["bot", "list", "--on"][..],
            &["bot", "pause", "Ada", "--on", "dev-a"],
            &["bot", "restart-self", "--on", "dev-a"],
            &["bot", "item", "list", "--on", "dev-a"],
            &["bot", "work", "list", "--on", "dev-a"],
        ] {
            assert!(matches!(parse(&argv(args)), Command::Usage(_)), "{args:?}");
        }
    }

    #[test]
    fn group_board_options_only_reach_item_reads() {
        let list = ["item", "list", "--scope", "group", "--status", "waiting"];
        assert_eq!(
            Value::Object(run(&list).body),
            tool(
                "momo_item",
                json!({"action":"list","scope":"group","status":"waiting"})
            )
        );
        let show = ["bot", "item", "show", "3", "--scope=group", "--room=ops"];
        assert_eq!(
            Value::Object(run(&show).body),
            tool(
                "momo_item",
                json!({"action":"show","item":"3","scope":"group","room":"ops"})
            )
        );
        assert_eq!(
            Value::Object(run(&["item", "show", "item-a", "--room", "Ops team"]).body),
            tool(
                "momo_item",
                json!({"action":"show","item":"item-a","room":"Ops team"})
            )
        );
        for args in [
            &["item", "list", "--scope", "all"][..],
            &["item", "show", "3", "--room", " "],
            &["bot", "item", "set", "3", "--scope", "group"],
            &["item", "done", "3", "--room", "Ops"],
        ] {
            assert!(matches!(parse(&argv(args)), Command::Usage(_)), "{args:?}");
        }
    }

    #[test]
    fn mcp_management_uses_approved_actions() {
        let request = |args: &[&str]| Value::Object(run(args).body);
        assert_eq!(
            request(&["mcp", "list"]),
            tool(
                "momo_app",
                json!({"action":"extensions.mcp_servers","args":{}})
            )
        );
        assert_eq!(
            request(&["mcp", "test", "docs"])["args"],
            json!({"action":"extensions.mcp_manage","args":{"action":"test","name":"docs"}})
        );
        assert_eq!(
            request(&[
                "mcp",
                "add",
                "docs",
                "--command",
                "npx",
                "--args",
                r#"["-y","docs"]"#,
                "--scope",
                "project"
            ])["args"],
            json!({"action":"extensions.install_mcp","args":{"name":"docs","transport":"stdio","command":"npx","args":["-y","docs"],"scope":"project"}})
        );
    }

    #[test]
    fn builds_each_command() {
        let table: Vec<(&[&str], Value)> = vec![
            (&["bot"], tool("momo_bot", json!({"action":"list"}))),
            (
                &["bot", "restart-self"],
                tool("momo_bot", json!({"action":"restart_self"})),
            ),
            (
                &["bot", "item", "list"],
                tool("momo_item", json!({"action":"list"})),
            ),
            (
                &["bot", "work", "list"],
                tool("momo_bot", json!({"action":"workers"})),
            ),
            (
                &["bot", "item", "done", "#1", "--note", "verified"],
                tool(
                    "momo_item",
                    json!({"action":"done","item":"#1","note":"verified"}),
                ),
            ),
            (
                &["open", "verify", "--item", "#1"],
                tool("momo_session_open", json!({"message":"verify","item":"#1"})),
            ),
            (&["sessions"], tool("momo_sessions", json!({}))),
            (
                &["sessions", "--scope", "app", "--mine", "--limit", "5"],
                tool(
                    "momo_sessions",
                    json!({ "scope": "app", "mine": true, "limit": 5 }),
                ),
            ),
            (
                &[
                    "open",
                    "do it",
                    "--folder",
                    "/x",
                    "--mode",
                    "goal",
                    "--worktree",
                    "--branch",
                    "b",
                ],
                tool(
                    "momo_session_open",
                    json!({ "message": "do it", "folder": "/x", "mode": "goal", "worktree": { "branch": "b" } }),
                ),
            ),
            (
                &["open", "--reopen", "abc", "--restore"],
                tool(
                    "momo_session_open",
                    json!({ "reopen": "abc", "restore": true }),
                ),
            ),
            (
                &["send", "s1", "hi", "--request-id", "r1", "--force"],
                json!({ "method": "send", "session": "s1", "message": "hi", "requestId": "r1", "force": true }),
            ),
            (
                &[
                    "send",
                    "s1",
                    "hi",
                    "--wait",
                    "--until",
                    "done",
                    "--timeout",
                    "30",
                ],
                json!({ "method": "send", "session": "s1", "message": "hi", "wait": { "until": "done", "timeoutMs": 30_000 } }),
            ),
            (
                &["wait", "s1", "--until", "blocked"],
                json!({ "method": "wait", "session": "s1", "until": "blocked" }),
            ),
            (
                &["state", "s1"],
                json!({ "method": "state", "session": "s1" }),
            ),
            (
                &["result", "a"],
                tool("momo_session_result", json!({ "session": "a" })),
            ),
            (
                &[
                    "result",
                    "a",
                    "b",
                    "--wait",
                    "--until",
                    "any",
                    "--timeout",
                    "9",
                ],
                tool(
                    "momo_session_result",
                    json!({ "sessions": ["a", "b"], "wait": true, "until": "any", "timeout_seconds": 9 }),
                ),
            ),
            (
                &["read", "a", "--limit", "3"],
                tool("momo_session_read", json!({ "session": "a", "limit": 3 })),
            ),
            (
                &["answer", "a", "--deny", "--request", "q"],
                tool(
                    "momo_session_answer",
                    json!({ "session": "a", "request": "q", "approve": false }),
                ),
            ),
            (
                &["stop", "a", "--close"],
                tool(
                    "momo_session_stop",
                    json!({ "session": "a", "close": true }),
                ),
            ),
            (
                &["show", "a", "--how", "split-right"],
                tool(
                    "momo_tab_focus",
                    json!({ "session": "a", "how": "split-right" }),
                ),
            ),
            (
                &["compare", "a", "b", "--criteria", "x"],
                tool(
                    "momo_compare",
                    json!({ "sessions": ["a", "b"], "criteria": ["x"] }),
                ),
            ),
            (
                &["merge", "a"],
                tool("momo_merge", json!({ "session": "a" })),
            ),
            (
                &[
                    "report", "done", "ok", "--file", "f.ts", "--pass", "bun test", "--to", "p",
                ],
                tool(
                    "momo_report",
                    json!({ "kind": "done", "to": "p", "files": ["f.ts"], "checks": [{ "command": "bun test", "passed": true }], "text": "ok" }),
                ),
            ),
            (
                &[
                    "schedule",
                    "create",
                    "--name",
                    "n",
                    "--prompt",
                    "p",
                    "--every-minutes",
                    "60",
                    "--target",
                    "self",
                    "--days",
                    "1,2",
                ],
                tool(
                    "momo_schedule",
                    json!({ "action": "create", "name": "n", "prompt": "p", "every_minutes": 60, "target": "self", "days": [1, 2] }),
                ),
            ),
            (
                &["app", "list", "--area", "theme"],
                tool("momo_app_list", json!({ "area": "theme" })),
            ),
            (
                &["app", "theme.set", r#"{"name":"dark"}"#],
                tool(
                    "momo_app",
                    json!({ "action": "theme.set", "args": { "name": "dark" } }),
                ),
            ),
            (
                &["call", "momo_merge", r#"{"session":"a"}"#],
                tool("momo_merge", json!({ "session": "a" })),
            ),
            (
                &["bot", "create", "Ops", "--folder", "/b"],
                tool(
                    "momo_bot",
                    json!({ "action": "create", "name": "Ops", "folder": "/b" }),
                ),
            ),
            (
                &["bot", "create", "Ops", "--model", "host/pinned"],
                tool(
                    "momo_bot",
                    json!({"action":"create","name":"Ops","model":"host/pinned"}),
                ),
            ),
            (
                &["bot", "chat", "Ada"],
                tool("momo_bot", json!({"action":"home_chat","bot":"Ada"})),
            ),
            (
                &["bot", "chat", "Ada", "--chat", "new"],
                tool("momo_bot", json!({"action":"home_chat","bot":"Ada"})),
            ),
            (
                &["bot", "new-chat", "Ada"],
                tool("momo_bot", json!({"action":"home_chat","bot":"Ada"})),
            ),
            (
                &["bot", "list"],
                tool("momo_bot", json!({ "action": "list" })),
            ),
            (
                &["bot", "pause", "Ops"],
                tool("momo_bot", json!({ "action": "pause", "bot": "Ops" })),
            ),
            (
                &["bot", "resume", "Ops"],
                tool("momo_bot", json!({ "action": "resume", "bot": "Ops" })),
            ),
            (
                &[
                    "bot",
                    "set",
                    "Ops",
                    "--model",
                    "",
                    "--no-auto-approve",
                    "--stale-days",
                    "0",
                    "--reach",
                    "d1",
                    "--reach",
                    "d2",
                ],
                tool(
                    "momo_bot",
                    json!({ "action": "set", "bot": "Ops", "model": "", "stale_days": 0, "reach": ["d1", "d2"], "auto_approve": false }),
                ),
            ),
            (
                &["bot", "set", "Ops", "--auto-approve"],
                tool(
                    "momo_bot",
                    json!({ "action": "set", "bot": "Ops", "auto_approve": true }),
                ),
            ),
            (
                &["bot", "rename", "Ops", "Opal"],
                tool(
                    "momo_bot",
                    json!({ "action": "rename", "bot": "Ops", "name": "Opal" }),
                ),
            ),
            (
                &["bot", "hand", "Ops", "s1", "take it"],
                tool(
                    "momo_bot",
                    json!({ "action": "hand", "bot": "Ops", "session": "s1", "text": "take it" }),
                ),
            ),
            (
                &[
                    "item",
                    "add",
                    "Fix CI",
                    "--description",
                    "red",
                    "--done-means",
                    "green",
                    "--status",
                    "working",
                ],
                tool(
                    "momo_item",
                    json!({ "action": "add", "title": "Fix CI", "description": "red", "done_means": "green", "status": "working" }),
                ),
            ),
            (
                &["item", "set", "3", "--status", "review"],
                tool(
                    "momo_item",
                    json!({"action":"set","item":"3","status":"review"}),
                ),
            ),
            (
                &["item", "list", "--status", "merge"],
                tool("momo_item", json!({"action":"list","status":"merge"})),
            ),
            (
                &[
                    "item",
                    "set",
                    "3",
                    "--status",
                    "needs_you",
                    "--ask",
                    "Which?",
                    "--option",
                    "a",
                    "--option",
                    "b",
                    "--recommended",
                    "1",
                    "--image",
                    "/shots/a b.png",
                    "--snooze-until",
                    "2026-12-01",
                ],
                tool(
                    "momo_item",
                    json!({ "action": "set", "item": "3", "status": "needs_you", "ask": "Which?", "options": ["a", "b"], "recommended": 1, "images": ["/shots/a b.png"], "snooze_until": "2026-12-01" }),
                ),
            ),
            (
                &[
                    "item",
                    "set",
                    "3",
                    "--status",
                    "waiting",
                    "--wait",
                    "review",
                    "--until",
                    "2026-12-02",
                ],
                tool(
                    "momo_item",
                    json!({ "action": "set", "item": "3", "status": "waiting", "wait": "review", "until": "2026-12-02" }),
                ),
            ),
            (
                &["item", "comment", "3", "noted"],
                tool(
                    "momo_item",
                    json!({ "action": "comment", "item": "3", "text": "noted" }),
                ),
            ),
            (
                &["item", "done", "3", "--note", "shipped"],
                tool(
                    "momo_item",
                    json!({ "action": "done", "item": "3", "note": "shipped" }),
                ),
            ),
            (
                &["item", "cancel", "3"],
                tool("momo_item", json!({ "action": "cancel", "item": "3" })),
            ),
            (
                &["item", "link", "3", "--pr", "12"],
                tool(
                    "momo_item",
                    json!({ "action": "link", "item": "3", "pr": "12" }),
                ),
            ),
            (
                &["item", "list", "--status", "done"],
                tool("momo_item", json!({ "action": "list", "status": "done" })),
            ),
            (
                &["item", "show", "3"],
                tool("momo_item", json!({ "action": "show", "item": "3" })),
            ),
            (&["events"], json!({ "method": "subscribe" })),
        ];
        for (args, want) in table {
            assert_eq!(Value::Object(run(args).body), want, "{args:?}");
        }
    }

    #[test]
    fn keeps_the_typescript_key_order() {
        let body = run(&[
            "send",
            "s",
            "hi",
            "--timeout",
            "2",
            "--force",
            "--request-id",
            "r",
        ])
        .body;
        assert_eq!(
            serde_json::to_string(&body).unwrap(),
            r#"{"method":"send","session":"s","message":"hi","requestId":"r","force":true,"wait":{"timeoutMs":2000}}"#
        );
        let body = run(&[
            "schedule",
            "create",
            "--days",
            "1,,2",
            "--daily-at",
            "09:00",
            "--every-minutes",
            "0x10",
        ])
        .body;
        assert_eq!(
            serde_json::to_string(&body).unwrap(),
            r#"{"method":"tool","tool":"momo_schedule","args":{"action":"create","every_minutes":16,"daily_at":"09:00","days":[1,0,2]}}"#
        );
    }

    #[test]
    fn marks_dash_for_stdin() {
        let target = |path, json| Some(StdinTarget { path, json });
        assert_eq!(
            run(&["open", "-"]).stdin,
            target(&["args", "message"], false)
        );
        assert_eq!(run(&["send", "s", "-"]).stdin, target(&["message"], false));
        assert_eq!(
            run(&["call", "momo_merge", "-"]).stdin,
            target(&["args"], true)
        );
        assert_eq!(
            run(&["answer", "s", "--text", "-"]).stdin,
            target(&["args", "text"], false)
        );
        assert_eq!(
            run(&["app", "x", "-"]).stdin,
            target(&["args", "args"], true)
        );
        assert_eq!(
            run(&["bot", "hand", "Ops", "s", "-"]).stdin,
            target(&["args", "text"], false)
        );
        assert_eq!(
            run(&["item", "comment", "3", "-"]).stdin,
            target(&["args", "text"], false)
        );
        assert_eq!(
            run(&["item", "add", "T", "--description", "-"]).stdin,
            target(&["args", "description"], false)
        );
        assert_eq!(run(&["send", "s", "hi"]).stdin, None);
    }

    #[test]
    fn reads_the_global_flags() {
        let command = run(&["state", "s", "--json", "--socket", "/p", "--caller", "ci"]);
        assert!(command.json);
        assert_eq!(command.socket.as_deref(), Some("/p"));
        assert_eq!(command.caller.as_deref(), Some("ci"));
        let command = run(&[
            "state",
            "--socket=-x",
            "s",
            "--caller",
            "a",
            "--caller",
            "b",
        ]);
        assert_eq!(command.socket.as_deref(), Some("-x"));
        assert_eq!(command.caller.as_deref(), Some("b"));
    }

    #[test]
    fn help_forms() {
        assert_eq!(parse(&[]), Command::Help(None));
        assert_eq!(parse(&argv(&["--help"])), Command::Help(None));
        assert_eq!(parse(&argv(&["-h"])), Command::Help(None));
        assert_eq!(
            parse(&argv(&["help", "send"])),
            Command::Help(Some("send".into()))
        );
        assert_eq!(
            parse(&argv(&["send", "--help"])),
            Command::Help(Some("send".into()))
        );
        assert_eq!(
            parse(&argv(&["send", "-h"])),
            Command::Help(Some("send".into()))
        );
        assert!(help_text(None).contains("Exit codes"));
        assert!(help_text(Some("send")).starts_with("momo send SESSION MESSAGE|-"));
        assert!(help_text(Some("nope")).starts_with("momo: unknown command \"nope\"\nmomo: drive"));
        assert!(help_text(Some("heavy")).starts_with("momo heavy "));
        assert!(help_text(None).contains("\n  bot       Manage bots "));
        assert!(help_text(None).contains("\n  item      A bot's work items"));
        let bots = help_text(Some("bot"));
        assert!(bots.starts_with("momo bot [ACTION] [ARGS]"));
        assert!(bots.contains("chat BOT"));
        assert!(!bots.contains("new-chat") && !bots.contains("home|new"));
    }

    #[test]
    fn usage_errors() {
        let cases: &[(&[&str], Option<&str>)] = &[
            (&["nope"], Some("unknown command \"nope\"")),
            (
                &["sessions", "--bogus"],
                Some(
                    "Unknown option '--bogus'. To specify a positional argument starting with a '-', place it at the end of the command after '--', as in '-- \"--bogus\"",
                ),
            ),
            (
                &["sessions", "--=x"],
                Some(
                    "Unknown option '--=x'. To specify a positional argument starting with a '-', place it at the end of the command after '--', as in '-- \"--=x\"",
                ),
            ),
            (
                &["sessions", "--query", "-x"],
                Some(
                    "Option '--query' argument is ambiguous.\nDid you forget to specify the option argument for '--query'?\nTo specify an option argument starting with a dash use '--query=-XYZ'.",
                ),
            ),
            (
                &["sessions", "--help=1"],
                Some("Option '-h, --help' does not take an argument"),
            ),
            (
                &["sessions", "--json=1"],
                Some("Option '--json' does not take an argument"),
            ),
            (&["send", "only-session"], Some("send needs SESSION")),
            (
                &["send", "s", "hi", "--request-id", ""],
                Some(
                    "--request-id must not be empty: leave it out, or give the id of this request",
                ),
            ),
            (
                &["open", "go", "--retry-request", " "],
                Some(
                    "--retry-request must not be empty: leave it out, or give the id of this request",
                ),
            ),
            (
                &["terminal", "list", "--incarnation", "a"],
                Some("--incarnation does not go with terminal list"),
            ),
            (&["state"], Some("state needs SESSION")),
            (&["state", "a", "b"], Some("state takes at most 1 argument")),
            (
                &["wait", "s", "--until", "never"],
                Some("--until is one of idle, blocked, done, any"),
            ),
            (
                &["sessions", "--limit", "many"],
                Some("--limit is a number"),
            ),
            (
                &["sessions", "--scope", "galaxy"],
                Some("--scope is one of window, app, stored"),
            ),
            (&["call", "t", "{bad"], Some("the args is not valid JSON")),
            (
                &["schedule", "explode"],
                Some("--action is one of create, list, cancel"),
            ),
            (&["help", "a", "b"], Some("help takes one command")),
            (&["sessions", "--limit", ""], Some("--limit is a number")),
            (&["sessions", "--limit", " "], Some("--limit is a number")),
            (&["sessions", "--limit", "-1"], None),
            (&["sessions", "--limit=-1"], Some("--limit is a number")),
            (
                &["sessions", "--limit", "Infinity"],
                Some("--limit is a number"),
            ),
            (&["sessions", "--limit", "inf"], Some("--limit is a number")),
            (&["sessions", "--limit", "NaN"], Some("--limit is a number")),
            (&["sessions", "--limit"], None),
            (&["sessions", "--mine=yes"], None),
            (
                &["sessions", "-x"],
                Some(
                    "Unknown option '-x'. To specify a positional argument starting with a '-', place it at the end of the command after '--', as in '-- \"-x\"",
                ),
            ),
            (
                &["sessions", "-hx"],
                Some(
                    "Unknown option 'x'. To specify a positional argument starting with a '-', place it at the end of the command after '--', as in '-- \"x\"",
                ),
            ),
            (
                &["schedule", "create", "--days", "1.5"],
                Some("--days is a comma list of 0-6"),
            ),
            (
                &["schedule", "create", "--days", "x"],
                Some("--days is a comma list of 0-6"),
            ),
            (
                &["sessions", "extra"],
                Some("sessions takes at most 0 arguments"),
            ),
            (
                &["answer", "s", "--approve", "--deny"],
                Some("--approve and --deny exclude each other"),
            ),
            (&["app", "list", "x"], Some("app list takes no argument")),
            (
                &["app", "x", "--area", "a"],
                Some("--area and --query go with app list"),
            ),
            (
                &["answer", "s", "--answers", "{"],
                Some("--answers is not valid JSON"),
            ),
            (&["open", "do it", "--mode", "plan"], Some(PLAN_REMOVED)),
            (
                &["bot", "explode"],
                Some(
                    "--action is one of create, list, pause, resume, set, rename, chat, restart-self, hand, item list, work list",
                ),
            ),
            (&["bot", "hand", "Ops", "s"], Some("bot hand needs TEXT")),
            (&["bot", "list", "x"], Some("bot list takes no argument")),
            (
                &["bot", "restart-self", "Ada"],
                Some("bot restart-self takes no argument"),
            ),
            (
                &["bot", "pause", "Ops", "--model", "m"],
                Some("--model does not go with bot pause"),
            ),
            (
                &["bot", "set", "Ops", "--auto-approve", "--no-auto-approve"],
                Some("--auto-approve and --no-auto-approve exclude each other"),
            ),
            (
                &["bot", "set", "Ops", "--stale-days", "x"],
                Some("--stale-days is a number"),
            ),
            (
                &["item", "set", "3", "--status", "later"],
                Some(
                    "--status is one of planned, working, review, merge, waiting, needs_you, done, canceled",
                ),
            ),
            (
                &["item", "link", "3"],
                Some("item link takes one of --url, --file, --session, --pr"),
            ),
            (
                &["item", "link", "3", "--url", "u", "--pr", "1"],
                Some("item link takes one of --url, --file, --session, --pr"),
            ),
            (
                &["item", "comment", "3", "a", "b"],
                Some("item takes at most 3 arguments"),
            ),
            (
                &["bot", "pause", "Ops", "x"],
                Some("bot pause takes at most 1 argument"),
            ),
            (&["item", "show"], Some("item show needs ITEM")),
        ];
        for (args, want) in cases {
            match parse(&argv(args)) {
                Command::Usage(message) => {
                    if let Some(want) = want {
                        assert_eq!(&message, want, "{args:?}");
                    }
                }
                other => panic!("{args:?} is not a usage error: {other:?}"),
            }
        }
    }

    /// The shortest argv `spec` parses: its first action, then placeholders until it is enough.
    fn sample(spec: &Spec) -> Vec<String> {
        let mut args = vec![spec.name.to_owned()];
        if let Some(action) = spec.actions.first() {
            args.push((*action).to_owned());
        }
        for _ in 0..5 {
            if matches!(parse(&args), Command::Run(_)) {
                return args;
            }
            args.push("x".into());
        }
        panic!("{} parses nothing", spec.name);
    }

    #[test]
    fn every_schema_flag_is_one_the_parser_takes() {
        for spec in SPECS {
            let base = sample(spec);
            for (flag, kind) in spec.flags {
                let mut args = base.clone();
                args.push(format!("--{flag}"));
                if *kind != B {
                    args.push(if *kind == N { "1".into() } else { "x".into() });
                }
                if let Command::Usage(message) = parse(&args) {
                    assert!(
                        !message.starts_with("Unknown option"),
                        "{args:?}: {message}"
                    );
                }
            }
            let mut args = base.clone();
            args.push("--not-a-flag".into());
            match parse(&args) {
                Command::Usage(message) => {
                    assert!(message.starts_with("Unknown option"), "{message}")
                }
                other => panic!("{args:?}: {other:?}"),
            }
            for (a, b) in spec.exclusive {
                assert!(
                    spec.flags.iter().any(|(f, _)| f == a)
                        && spec.flags.iter().any(|(f, _)| f == b)
                );
            }
            for file in spec.files {
                assert!(
                    spec.flags.contains(&(file.flag, S)),
                    "{} --{}",
                    spec.name,
                    file.flag
                );
                if let Replaces::Flag(other) = file.replaces {
                    assert!(spec.flags.iter().any(|(f, _)| *f == other));
                }
            }
        }
    }

    #[test]
    fn the_positionals_and_actions_are_the_parsers_own() {
        for spec in SPECS {
            for name in spec.positionals {
                let bare = name.trim_matches(['[', ']']).trim_end_matches("...");
                for part in bare.split('|').filter(|part| *part != "-") {
                    assert!(spec.usage.contains(part), "{}: {part}", spec.name);
                }
            }
            let required = spec
                .positionals
                .iter()
                .filter(|name| !name.starts_with('['))
                .count();
            assert_eq!(required, spec.min, "{}", spec.name);
            let open = spec
                .positionals
                .iter()
                .any(|name| name.ends_with("...") || name.ends_with("...]") || *name == "[ARGS]");
            if !open {
                assert_eq!(spec.positionals.len(), spec.max, "{}", spec.name);
            }
            assert!(spec.usage.starts_with(&format!("{} ", spec.name)) || spec.usage == spec.name);
            for action in spec.actions {
                let mut args = vec![spec.name.to_owned(), (*action).to_owned()];
                args.extend(["x".to_owned(), "y".to_owned(), "z".to_owned()]);
                if let Command::Usage(message) = parse(&args) {
                    assert!(!message.starts_with("--action is one of"), "{args:?}");
                }
            }
            let bogus = vec![spec.name.to_owned(), "bogus-action".to_owned()];
            if !spec.actions.is_empty() {
                assert!(
                    matches!(parse(&bogus), Command::Usage(m) if m.starts_with("--action is one of"))
                );
            }
            for alias in spec.aliases {
                assert_eq!(super::spec(alias).map(|s| s.name), Some(spec.name));
            }
            // The tool a command names is the one its request reaches.
            if let Command::Run(run) = parse(&sample(spec)) {
                let method = run.body["method"].as_str().unwrap_or_default();
                match (method, spec.tool) {
                    ("tool", "*") | ("tool", "momo_app") => {}
                    ("tool", tool) => assert_eq!(run.body["tool"], tool, "{}", spec.name),
                    ("send", tool) => assert_eq!(tool, "momo_session_send"),
                    (_, tool) => assert_eq!(tool, "", "{}", spec.name),
                }
                assert_eq!(run.scope, spec.scope);
            }
        }
        // Every command of before is still here, with the five the checks crate answers.
        let names: Vec<&str> = SPECS.iter().map(|spec| spec.name).collect();
        for name in [
            "sessions", "open", "send", "wait", "state", "result", "read", "answer", "stop",
            "show", "compare", "merge", "report", "schedule", "bot", "item", "app", "call",
            "events",
        ] {
            assert!(names.contains(&name), "{name}");
        }
        for name in ["run", "heavy", "check", "keep", "checks"] {
            assert!(local_spec(name).is_some() && spec(name).is_none(), "{name}");
        }
    }

    #[test]
    fn a_file_flag_stands_in_for_the_text_and_never_beside_it() {
        let file = |path: &str, target: &'static [&'static str]| {
            Some(FileInput {
                path: path.into(),
                target,
            })
        };
        let cases: Vec<(&[&str], &'static [&'static str])> = vec![
            (&["send", "s1", "--text-file", "m.md"], &["message"]),
            (
                &["open", "--prompt-file", "m.md", "--worktree"],
                &["args", "message"],
            ),
            (
                &["report", "done", "--text-file", "m.md"],
                &["args", "text"],
            ),
            (&["answer", "s1", "--text-file", "m.md"], &["args", "text"]),
            (
                &["schedule", "create", "--prompt-file", "m.md"],
                &["args", "prompt"],
            ),
            (
                &["bot", "hand", "Ops", "s1", "--text-file", "m.md"],
                &["args", "text"],
            ),
            (
                &["item", "comment", "3", "--text-file", "m.md"],
                &["args", "text"],
            ),
        ];
        for (args, target) in cases {
            let command = run(args);
            assert_eq!(command.file, file("m.md", target), "{args:?}");
            assert_eq!(command.stdin, None);
        }
        assert_eq!(
            run(&["send", "s1", "--text-file", "m.md"]).body["message"],
            ""
        );
        let hand = run(&["bot", "hand", "Ops", "s1", "--text-file", "m.md"]).body;
        assert_eq!(
            hand["args"],
            json!({ "action": "hand", "bot": "Ops", "session": "s1" })
        );
        // `-` reads stdin into the same place.
        let command = run(&["item", "comment", "3", "--text-file", "-"]);
        assert_eq!(command.file, None);
        assert_eq!(
            command.stdin,
            Some(StdinTarget {
                path: &["args", "text"],
                json: false
            })
        );
        let refused: &[(&[&str], &str)] = &[
            (
                &["send", "s1", "hi", "--text-file", "m.md"],
                "MESSAGE and --text-file exclude each other",
            ),
            (
                &["send", "s1", "-", "--text-file", "m.md"],
                "MESSAGE and --text-file exclude each other",
            ),
            (
                &["open", "go", "--prompt-file", "m.md"],
                "MESSAGE and --prompt-file exclude each other",
            ),
            (
                &["answer", "s", "--text", "t", "--text-file", "m"],
                "--text and --text-file exclude each other",
            ),
            (
                &["bot", "hand", "Ops", "s1", "t", "--text-file", "m"],
                "TEXT and --text-file exclude each other",
            ),
            (
                &["item", "comment", "3", "t", "--text-file", "m"],
                "TEXT and --text-file exclude each other",
            ),
            (
                &["bot", "pause", "Ops", "--text-file", "m"],
                "--text-file does not go with bot pause",
            ),
            (
                &["send", "s1", "--text-file="],
                "--text-file needs a file path, or - for stdin",
            ),
            (&["send", "s1"], "send needs SESSION"),
        ];
        for (args, want) in refused {
            assert_eq!(
                parse(&argv(args)),
                Command::Usage((*want).into()),
                "{args:?}"
            );
        }
    }

    #[test]
    fn worktree_reads_the_core_listing_and_never_opens_anything() {
        let ps = run(&["worktree", "ps"]);
        assert_eq!(
            Value::Object(ps.body),
            tool(
                "momo_sessions",
                json!({ "scope": "worktrees", "since": "7d" })
            )
        );
        assert_eq!(ps.render, Render::Worktrees);
        let ps = run(&[
            "worktrees",
            "ps",
            "--since",
            "all",
            "--device",
            "Mini",
            "--repo",
            "momo",
            "--limit",
            "5",
        ]);
        assert_eq!(
            Value::Object(ps.body),
            tool(
                "momo_sessions",
                json!({ "scope": "worktrees", "device": "Mini", "folder": "momo", "limit": 5 })
            )
        );
        let show = run(&["worktree", "show", "d1:/repo/app", "--device", "d1"]);
        assert_eq!(
            Value::Object(show.body),
            tool(
                "momo_sessions",
                json!({ "scope": "worktrees", "device": "d1", "select": "d1:/repo/app", "limit": WORKTREE_SHOW_ROWS })
            )
        );
        assert_eq!(
            show.render,
            Render::WorktreeShow {
                selector: "d1:/repo/app".into(),
                device: Some("d1".into())
            }
        );
        for (args, want) in [
            (&["worktree", "show"][..], "worktree show needs SELECTOR"),
            (&["worktree", "ps", "x"], "worktree ps takes no argument"),
            (
                &["worktree", "show", "a", "--since", "1d"],
                "--since does not go with worktree show",
            ),
            (
                &["worktree", "ps", "--since", "soon"],
                "--since is an age such as 30m, 2h, 7d or 1w, or all",
            ),
            (&["worktree", "rm"], "--action is one of ps, show"),
        ] {
            assert_eq!(parse(&argv(args)), Command::Usage(want.into()), "{args:?}");
        }
        assert!(is_age("30m") && is_age("1w") && !is_age("1") && !is_age("m") && !is_age("1.5h"));
    }

    #[test]
    fn skills_and_agent_context_run_offline() {
        let get = run(&["skills", "get", "momo", "--reference", "cli", "--json"]);
        assert_eq!(get.scope, Scope::Offline);
        assert_eq!(
            Value::Object(get.body),
            json!({ "method": "skills", "action": "get", "topic": "momo", "reference": "cli" })
        );
        let context = run(&["agent-context", "send", "check"]);
        assert_eq!(context.scope, Scope::Offline);
        assert_eq!(context.body["commands"], json!(["send", "check"]));
        for (args, want) in [
            (&["skills", "get"][..], "skills get needs TOPIC"),
            (&["skills", "list", "x"], "skills list takes no argument"),
            (
                &["skills", "get", "momo", "--reference", "cli", "--full"],
                "--reference and --full exclude each other",
            ),
            (&["agent-context", "nope"], "unknown command \"nope\""),
        ] {
            assert_eq!(parse(&argv(args)), Command::Usage(want.into()), "{args:?}");
        }
    }

    #[test]
    fn dash_and_double_dash_are_positionals() {
        assert_eq!(run(&["show", "-"]).body["args"]["session"], "-");
        assert_eq!(
            run(&["show", "--", "--json"]).body["args"]["session"],
            "--json"
        );
        assert_eq!(
            run(&["sessions", "--limit", " 7 "]).body["args"]["limit"],
            7
        );
    }
}
