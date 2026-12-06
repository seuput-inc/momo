//! A GitHub trigger's reads and rules (was `src/main/routines/github.ts` but its poll timer): one read of one kind of
//! event asks GitHub with the person's own `gh api`, tells the rows not seen before from those seen, and answers one
//! line per new event (oldest first, at most `EVENTS_PER_POLL`) with where the trigger stands now.
//!
//! - `pull_request`: pull requests opened (`repos/<repo>/pulls`, newest 20),
//! - `issue`: issues opened, pull requests left out (`repos/<repo>/issues`, newest 20),
//! - `ci_failure`: workflow runs that concluded `failure` (`repos/<repo>/actions/runs?status=failure`, newest 20),
//! - `release`: releases published, drafts left out (`repos/<repo>/releases`, newest 10),
//! - `push`: commits new on the default branch (`repos/<repo>/commits`, newest 20).
//!
//! The first answer of a kind only records what exists. Main keeps the state between reads as this module returns it
//! (`State`, opaque to main) and saves the mark (`State::mark`, the JSON the TypeScript kept in `routine-marks.json`);
//! a launch's first read restores the mark as the TypeScript's `#restore` did. The rows are read as JavaScript read
//! GitHub's JSON: a field is whatever came, `??`, `||` and `${…}` as JavaScript spells them, `null` read through as a
//! `TypeError` in V8's words.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::connectors;
use super::text::{clip, describe_commits};
use crate::control::js::string_of_value;
use crate::json::whole_surrogates;

const EVENTS_PER_POLL: usize = 10;
/// Ids remembered per kind: the endpoints list at most 20, a rerun or an edit may bring an old id back.
const SEEN_MAX: usize = 200;
const TITLE_CHARS: usize = 120;
/// Back off polling when `X-RateLimit-Remaining` falls at or below this threshold.
pub const LOW_RATE_LIMIT_REMAINING: u64 = 100;
/// What a field that JavaScript would have called a string method on answers when it is another type: V8's
/// `TypeError` named the bundle's minified variable, so its words were never stable.
const ANOTHER_TYPE: &str = "GitHub's answer has a field of another type";
const NOT_A_LIST: &str = "GitHub's answer was not a list";
/// `Object.prototype`'s own names: `kind in READERS` was true for each, so the TypeScript kept a mark's ids under them.
const PROTOTYPE_NAMES: [&str; 12] = [
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "__proto__",
    "toLocaleString",
];

/// One event kind a GitHub trigger follows. The kinds after Orca's GitHub triggers (FX1,
/// `shared/automation-event-triggers.ts:16-48`) that a `gh api` poll can see: a PR merged or closed unmerged, an
/// issue closed, a comment, a label added, a workflow run passed or finished.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    PullRequest,
    PrMerged,
    PrClosed,
    Issue,
    IssueClosed,
    Comment,
    Labeled,
    CiFailure,
    CiPassed,
    WorkflowFinished,
    Release,
    Push,
}

impl Kind {
    /// Every kind, in the order a trigger reads them.
    pub const ALL: [Kind; 12] = [
        Kind::PullRequest,
        Kind::PrMerged,
        Kind::PrClosed,
        Kind::Issue,
        Kind::IssueClosed,
        Kind::Comment,
        Kind::Labeled,
        Kind::CiFailure,
        Kind::CiPassed,
        Kind::WorkflowFinished,
        Kind::Release,
        Kind::Push,
    ];

    pub fn parse(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.name() == name)
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Kind::PullRequest => "pull_request",
            Kind::PrMerged => "pr_merged",
            Kind::PrClosed => "pr_closed",
            Kind::Issue => "issue",
            Kind::IssueClosed => "issue_closed",
            Kind::Comment => "comment",
            Kind::Labeled => "labeled",
            Kind::CiFailure => "ci_failure",
            Kind::CiPassed => "ci_passed",
            Kind::WorkflowFinished => "workflow_finished",
            Kind::Release => "release",
            Kind::Push => "push",
        }
    }

    /// Whether this event kind tracks CI / Actions workflow runs (polled faster than general events).
    pub(crate) fn is_ci(self) -> bool {
        matches!(
            self,
            Kind::CiFailure | Kind::CiPassed | Kind::WorkflowFinished
        )
    }

    fn endpoint(self, repo: &str) -> String {
        match self {
            Kind::PullRequest => {
                format!("repos/{repo}/pulls?state=all&sort=created&direction=desc&per_page=20")
            }
            Kind::PrMerged | Kind::PrClosed => {
                format!("repos/{repo}/pulls?state=closed&sort=updated&direction=desc&per_page=20")
            }
            Kind::Issue => {
                format!("repos/{repo}/issues?state=all&sort=created&direction=desc&per_page=20")
            }
            Kind::IssueClosed => {
                format!("repos/{repo}/issues?state=closed&sort=updated&direction=desc&per_page=20")
            }
            Kind::Comment => {
                format!("repos/{repo}/issues/comments?sort=created&direction=desc&per_page=20")
            }
            Kind::Labeled => format!("repos/{repo}/issues/events?per_page=30"),
            Kind::CiFailure => format!("repos/{repo}/actions/runs?status=failure&per_page=20"),
            Kind::CiPassed => format!("repos/{repo}/actions/runs?status=success&per_page=20"),
            Kind::WorkflowFinished => {
                format!("repos/{repo}/actions/runs?status=completed&per_page=20")
            }
            Kind::Release => format!("repos/{repo}/releases?per_page=10"),
            Kind::Push => format!("repos/{repo}"),
        }
    }
}

/// A GitHub trigger's filters (`ScheduleEvent` github `from`, `contains`, `label`): who did it, words in its title or
/// text, a label it carries or got. With `ask` (a bot's connector, `connectors.rs`) only an issue, a pull request or a
/// comment that says the bot's keyword starts a run, never the bot's own reply, and the run is told it as an ask.
#[derive(Default)]
pub struct Filters {
    from: Vec<String>,
    contains: Option<String>,
    label: Option<String>,
    ask: Option<String>,
    /// Who asked a bot's connector without being in `from`, since the last `take_refused`.
    refused: std::sync::Mutex<Vec<connectors::AccessAsk>>,
}

impl Filters {
    pub fn of(event: &Value) -> Filters {
        let text = |name: &str| {
            event
                .get(name)
                .and_then(Value::as_str)
                .map(|text| text.trim().to_lowercase())
                .filter(|text| !text.is_empty())
        };
        Filters {
            from: event
                .get("from")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect(),
            contains: text("contains"),
            label: text("label"),
            ask: text("ask").map(|handle| connectors::keyword(&handle)),
            refused: Default::default(),
        }
    }

    /// Who asked without being in `from` (a bot's connector only), each once, since the last call.
    pub fn take_refused(&self) -> Vec<connectors::AccessAsk> {
        std::mem::take(
            &mut *self
                .refused
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()),
        )
    }

    /// The line a bot's connector run is told of a new row it passed (`ask`): GitHub's place and link and where to
    /// reply, then who wrote it, its title and its text as someone's words.
    fn asked(&self, kind: Kind, repo: &str, row: Js<'_>) -> Option<String> {
        self.ask.as_ref()?;
        let text = |value: Js<'_>| match value {
            Js::Val(Value::String(text)) => text.clone(),
            _ => String::new(),
        };
        let (number, what, title) = match kind {
            Kind::Comment => {
                let on = text(optional(row, "issue_url"));
                let number = on.rsplit('/').next().unwrap_or_default().to_owned();
                (number, "a comment", String::new())
            }
            Kind::PullRequest => (
                nullish_template(optional(row, "number")),
                "a new pull request",
                text(optional(row, "title")),
            ),
            _ => (
                nullish_template(optional(row, "number")),
                "a new issue",
                text(optional(row, "title")),
            ),
        };
        let target = connectors::Target::Github {
            repo: repo.to_owned(),
            number: number.parse().ok()?,
        };
        let header = format!(
            "GitHub · {what} on {repo}#{number} · {} · reply with momo_bot reply to {}",
            nullish_template(optional(row, "html_url")),
            target.handle()
        );
        let title = if title.is_empty() {
            String::new()
        } else {
            format!("Title: {title}\n")
        };
        let words = format!(
            "From: @{}\n{title}\n{}",
            who(optional(row, "user")),
            text(optional(row, "body"))
        );
        Some(connectors::asked(&header, &words))
    }

    /// Whether a new row (`line` what the run is told of it) passes.
    fn pass(&self, kind: Kind, row: Js<'_>, line: &str) -> bool {
        let login = |person: Js<'_>| match optional(person, "login") {
            Js::Val(Value::String(login)) => login.to_lowercase(),
            _ => String::new(),
        };
        let by = match kind {
            Kind::Labeled | Kind::CiFailure | Kind::CiPassed | Kind::WorkflowFinished => {
                login(optional(row, "actor"))
            }
            Kind::Release => login(optional(row, "author")),
            _ => login(optional(row, "user")),
        };
        let from = self.from.is_empty()
            || (kind != Kind::Push
                && (self.from.contains(&by) || self.from.iter().any(|f| f == "*")));
        let words = |key: &str| match optional(row, key) {
            Js::Val(Value::String(text)) => text.to_lowercase(),
            _ => String::new(),
        };
        let contains = self.contains.as_ref().is_none_or(|needle| {
            line.to_lowercase().contains(needle) || words("body").contains(needle)
        });
        let labels: Vec<String> = match kind {
            Kind::Labeled => vec![words_of(optional(optional(row, "label"), "name"))],
            _ => match optional(row, "labels") {
                Js::Val(Value::Array(labels)) => labels
                    .iter()
                    .map(|label| words_of(optional(Js::Val(label), "name")))
                    .collect(),
                _ => Vec::new(),
            },
        };
        let label = self
            .label
            .as_ref()
            .is_none_or(|wanted| labels.contains(wanted));
        // A bot's connector: an issue, pull request or comment that says its keyword, and never its own reply.
        let asked = self.ask.as_ref().is_none_or(|keyword| {
            matches!(kind, Kind::Issue | Kind::PullRequest | Kind::Comment)
                && (words("title").contains(keyword) || words("body").contains(keyword))
                && !words("body").contains(&connectors::REPLY_MARK.to_lowercase())
        });
        if self.ask.is_some() && asked && contains && label && !from && !by.is_empty() {
            let login = match optional(optional(row, "user"), "login") {
                Js::Val(Value::String(login)) => login.clone(),
                _ => by.clone(),
            };
            let what = match kind {
                Kind::Comment => "a comment",
                Kind::PullRequest => "a new pull request",
                _ => "a new issue",
            };
            let mut refused = self
                .refused
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            refused.push(connectors::AccessAsk {
                name: format!("@{login}"),
                person: login,
                place: format!("GitHub, {what}"),
                link: match optional(row, "html_url") {
                    Js::Val(Value::String(link)) => link.clone(),
                    _ => String::new(),
                },
            });
        }
        from && contains && label && asked
    }
}

/// A field's text, lowercase; empty for anything else.
fn words_of(value: Js<'_>) -> String {
    match value {
        Js::Val(Value::String(text)) => text.to_lowercase(),
        _ => String::new(),
    }
}

/// Rate-limit headers parsed from a `gh api -i` response.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RateLimitInfo {
    pub remaining: Option<u64>,
    pub reset_secs: Option<u64>,
}

impl RateLimitInfo {
    pub fn is_low(self) -> bool {
        self.remaining
            .is_some_and(|remaining| remaining <= LOW_RATE_LIMIT_REMAINING)
    }

    fn merge(&mut self, other: RateLimitInfo) {
        if let Some(remaining) = other.remaining {
            self.remaining = Some(self.remaining.map_or(remaining, |cur| cur.min(remaining)));
        }
        if let Some(reset) = other.reset_secs {
            self.reset_secs = Some(self.reset_secs.map_or(reset, |cur| cur.max(reset)));
        }
    }
}

/// What a conditional `gh api` read answers.
#[derive(Clone, Debug, PartialEq)]
pub enum Response {
    /// HTTP 304 Not Modified: nothing changed since the cached ETag (0 rate-limit cost).
    NotModified { rate_limit: RateLimitInfo },
    /// HTTP 200 OK (or plain JSON without headers): parsed body, optional ETag, and rate-limit headers.
    Ok {
        body: Value,
        etag: Option<String>,
        rate_limit: RateLimitInfo,
    },
}

/// Parses `gh api -i` stdout (HTTP status + headers + body), or plain JSON when no HTTP status line is present.
pub fn parse_http_response(raw: &str) -> Result<Response, String> {
    if !raw.starts_with("HTTP/") {
        let body =
            serde_json::from_str(&whole_surrogates(raw)).map_err(|error| error.to_string())?;
        return Ok(Response::Ok {
            body,
            etag: None,
            rate_limit: RateLimitInfo::default(),
        });
    }
    let (headers_block, body_str) = if let Some(at) = raw.find("\r\n\r\n") {
        (&raw[..at], &raw[at + 4..])
    } else if let Some(at) = raw.find("\n\n") {
        (&raw[..at], &raw[at + 2..])
    } else {
        (raw, "")
    };
    let mut lines = headers_block.lines();
    let status_line = lines.next().unwrap_or_default();
    let status_code = status_line
        .split_ascii_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok());
    let mut etag = None;
    let mut rate_limit = RateLimitInfo::default();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("etag") {
            if !value.is_empty() {
                etag = Some(value.to_owned());
            }
        } else if name.eq_ignore_ascii_case("x-ratelimit-remaining") {
            rate_limit.remaining = value.parse::<u64>().ok();
        } else if name.eq_ignore_ascii_case("x-ratelimit-reset") {
            rate_limit.reset_secs = value.parse::<u64>().ok();
        }
    }
    if status_code == Some(304) {
        return Ok(Response::NotModified { rate_limit });
    }
    let body =
        serde_json::from_str(&whole_surrogates(body_str)).map_err(|error| error.to_string())?;
    Ok(Response::Ok {
        body,
        etag,
        rate_limit,
    })
}

/// Whether a GitHub API failure indicates a rate-limit / abuse-limit / 403 / 429 condition that should back off.
pub fn is_rate_limit_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "http 429",
        "http 403",
        "rate limit",
        "abuse detection",
        "paused until",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// `gh api <endpoint>` as a conditional response (`If-None-Match`), or the words it failed with.
pub trait Api {
    fn get(
        &self,
        endpoint: &str,
        if_none_match: Option<&str>,
    ) -> impl Future<Output = Result<Response, String>> + Send;
}

/// A row's id as the TypeScript's `Set` held it: a field that was absent is `undefined`, never equal to `null`.
#[derive(Clone, Serialize, Deserialize)]
enum Id {
    Undefined,
    Value(Value),
}

impl Id {
    fn of(value: Js<'_>) -> Id {
        match value {
            Js::Undefined => Id::Undefined,
            Js::Val(value) => Id::Value(value.clone()),
        }
    }

    /// `Set.prototype.has`: by value, an object or array never equal to another one.
    fn same(&self, other: &Id) -> bool {
        match (self, other) {
            (Id::Undefined, Id::Undefined) => true,
            (Id::Value(a), Id::Value(b)) => strict_equal(Js::Val(a), Js::Val(b)),
            _ => false,
        }
    }

    /// As `JSON.stringify` writes it in an array.
    fn json(&self) -> Value {
        match self {
            Id::Undefined => Value::Null,
            Id::Value(value) => value.clone(),
        }
    }
}

/// The default branch and its newest commit as last read: whatever GitHub gave, both truthy.
#[derive(Clone, Serialize, Deserialize)]
struct Head {
    branch: Value,
    sha: Value,
}

/// Where a GitHub trigger stands between two reads: the ids seen per row kind (in the order the kinds were first
/// read), the default branch's head, and in-memory ETag / rate-limit state for conditional polling.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct State {
    seen: Vec<(String, Vec<Id>)>,
    head: Option<Head>,
    #[serde(skip)]
    etags: HashMap<String, String>,
    #[serde(skip)]
    rate_limit: RateLimitInfo,
}

impl State {
    /// The mark the last launch saved, as far as it reads (it is JSON from disk): what `#restore` took of it.
    pub fn restore(mark: Option<&Value>) -> State {
        let mut state = State::default();
        let Some(mark) = mark.filter(|mark| is_object(mark)) else {
            return state;
        };
        if let Some(seen) = mark.get("seen").filter(|seen| is_object(seen)) {
            for (kind, ids) in entries(seen) {
                let known = Kind::parse(&kind).is_some_and(|kind| kind != Kind::Push)
                    || PROTOTYPE_NAMES.contains(&kind.as_str());
                let Some(ids) = ids.as_array().filter(|_| known) else {
                    continue;
                };
                let mut kept: Vec<Id> = Vec::new();
                for id in ids.iter().filter(|id| id.is_string() || id.is_number()) {
                    let id = Id::Value(id.clone());
                    if !kept.iter().any(|seen| seen.same(&id)) {
                        kept.push(id);
                    }
                }
                state.set_seen(&kind, kept);
            }
        }
        if let Some(Value::Object(head)) = mark.get("head")
            && let (Some(branch @ Value::String(_)), Some(sha @ Value::String(_))) =
                (head.get("branch"), head.get("sha"))
        {
            state.head = Some(Head {
                branch: branch.clone(),
                sha: sha.clone(),
            });
        }
        state
    }

    /// What it has seen, as the next launch reads it (`#mark`).
    pub fn mark(&self) -> Value {
        let seen: Map<String, Value> = self
            .seen
            .iter()
            .map(|(kind, ids)| (kind.clone(), ids.iter().map(Id::json).collect()))
            .collect();
        let mut mark = Map::new();
        mark.insert("seen".into(), Value::Object(seen));
        if let Some(head) = &self.head {
            let mut value = Map::new();
            value.insert("branch".into(), head.branch.clone());
            value.insert("sha".into(), head.sha.clone());
            mark.insert("head".into(), Value::Object(value));
        }
        Value::Object(mark)
    }

    fn set_seen(&mut self, kind: &str, ids: Vec<Id>) {
        match self.seen.iter_mut().find(|(name, _)| name == kind) {
            Some((_, seen)) => *seen = ids,
            None => self.seen.push((kind.to_owned(), ids)),
        }
    }

    fn has_seen(&self, kind: Kind) -> bool {
        self.seen.iter().any(|(name, _)| name == kind.name())
    }

    fn etag_key(kind: Kind, endpoint: &str) -> String {
        format!("{}:{endpoint}", kind.name())
    }

    fn etag(&self, kind: Kind, endpoint: &str) -> Option<&str> {
        self.etags
            .get(&Self::etag_key(kind, endpoint))
            .map(String::as_str)
    }

    fn update_etag(&mut self, kind: Kind, endpoint: &str, etag: Option<String>) {
        let key = Self::etag_key(kind, endpoint);
        match etag {
            Some(tag) => {
                self.etags.insert(key, tag);
            }
            None => {
                self.etags.remove(&key);
            }
        }
    }

    pub fn clear_rate_limit(&mut self) {
        self.rate_limit = RateLimitInfo::default();
    }

    pub fn rate_limit_low(&self) -> bool {
        self.rate_limit.is_low()
    }
}

/// One read of `kind`: the lines of what is new since `state`, which it moves on. A failure leaves `state` where the
/// read had moved it before it failed, as the TypeScript's fields were.
pub async fn read(
    api: &impl Api,
    repo: &str,
    kind: Kind,
    state: &mut State,
) -> Result<Vec<String>, String> {
    read_with(api, repo, kind, state, &Filters::default()).await
}

/// `read`, keeping only the new rows that pass `filters`; a row passed over is seen all the same.
pub async fn read_with(
    api: &impl Api,
    repo: &str,
    kind: Kind,
    state: &mut State,
    filters: &Filters,
) -> Result<Vec<String>, String> {
    if kind == Kind::Push {
        let lines = read_push(api, repo, state).await?;
        return Ok(lines
            .into_iter()
            .filter(|line| filters.pass(kind, Js::Undefined, line))
            .collect());
    }
    let endpoint = kind.endpoint(repo);
    let if_none_match = state
        .has_seen(kind)
        .then(|| state.etag(kind, &endpoint).map(str::to_owned))
        .flatten();
    let (json, new_etag) = match api.get(&endpoint, if_none_match.as_deref()).await? {
        Response::NotModified { rate_limit } => {
            state.rate_limit.merge(rate_limit);
            return Ok(Vec::new());
        }
        Response::Ok {
            body,
            etag,
            rate_limit,
        } => {
            state.rate_limit.merge(rate_limit);
            (body, etag)
        }
    };
    let mut rows = Vec::new();
    for row in rows_of(kind, &json)? {
        rows.push((Id::of(id_of(kind, row)?), describe(kind, row)?, row));
    }
    let Some((_, seen)) = state.seen.iter_mut().find(|(name, _)| name == kind.name()) else {
        let mut ids: Vec<Id> = Vec::new();
        for (id, _, _) in rows {
            if !ids.iter().any(|seen| seen.same(&id)) {
                ids.push(id);
            }
        }
        state.seen.push((kind.name().to_owned(), ids));
        state.update_etag(kind, &endpoint, new_etag);
        return Ok(Vec::new());
    };
    // A bot's connector is told each passed row as an ask; a row that cannot be one (no number) starts nothing.
    let fresh: Vec<String> = rows
        .iter()
        .filter(|(id, line, row)| {
            !seen.iter().any(|known| known.same(id)) && filters.pass(kind, *row, line)
        })
        .filter_map(|(_, line, row)| match filters.ask {
            Some(_) => filters.asked(kind, repo, *row),
            None => Some(line.clone()),
        })
        .collect();
    for (id, _, _) in &rows {
        if !seen.iter().any(|known| known.same(id)) {
            seen.push(id.clone());
        }
    }
    if seen.len() > SEEN_MAX {
        seen.drain(..seen.len() - SEEN_MAX);
    }
    state.update_etag(kind, &endpoint, new_etag);
    Ok(fresh.into_iter().take(EVENTS_PER_POLL).rev().collect())
}

/// One line for the new commits of the default branch, or none (first answer, a new default branch, no news).
async fn read_push(api: &impl Api, repo: &str, state: &mut State) -> Result<Vec<String>, String> {
    let repo_endpoint = Kind::Push.endpoint(repo);
    let repo_if_none_match = state
        .head
        .as_ref()
        .and_then(|_| state.etag(Kind::Push, &repo_endpoint))
        .map(str::to_owned);
    let (branch_value, repo_etag_update) = match api
        .get(&repo_endpoint, repo_if_none_match.as_deref())
        .await?
    {
        Response::NotModified { rate_limit } => {
            state.rate_limit.merge(rate_limit);
            let Some(head) = &state.head else {
                return Err("GitHub named no default branch".into());
            };
            (head.branch.clone(), None)
        }
        Response::Ok {
            body: info,
            etag,
            rate_limit,
        } => {
            state.rate_limit.merge(rate_limit);
            let branch = optional(Js::Val(&info), "default_branch");
            if !truthy(branch) {
                return Err("GitHub named no default branch".into());
            }
            let Js::Val(branch) = branch else {
                unreachable!("a truthy value is defined")
            };
            (branch.clone(), Some(etag))
        }
    };
    let branch_text = template(Js::Val(&branch_value));
    let commits_endpoint = format!(
        "repos/{repo}/commits?sha={}&per_page=20",
        encode_uri_component(&branch_text)
    );
    let commits_if_none_match = state
        .head
        .as_ref()
        .and_then(|_| state.etag(Kind::Push, &commits_endpoint))
        .map(str::to_owned);
    let (commits_json, commits_etag) = match api
        .get(&commits_endpoint, commits_if_none_match.as_deref())
        .await?
    {
        Response::NotModified { rate_limit } => {
            state.rate_limit.merge(rate_limit);
            if let Some(repo_etag) = repo_etag_update {
                state.update_etag(Kind::Push, &repo_endpoint, repo_etag);
            }
            return Ok(Vec::new());
        }
        Response::Ok {
            body,
            etag,
            rate_limit,
        } => {
            state.rate_limit.merge(rate_limit);
            (body, etag)
        }
    };
    let commits = list(Js::Val(&commits_json))?;
    let newest = optional(commits.first().copied().unwrap_or(Js::Undefined), "sha");
    if !truthy(newest) {
        if let Some(repo_etag) = repo_etag_update {
            state.update_etag(Kind::Push, &repo_endpoint, repo_etag);
        }
        state.update_etag(Kind::Push, &commits_endpoint, commits_etag);
        return Ok(Vec::new());
    }
    let Js::Val(sha) = newest else {
        unreachable!("a truthy value is defined")
    };
    let before = state.head.replace(Head {
        branch: branch_value.clone(),
        sha: sha.clone(),
    });
    let Some(before) =
        before.filter(|before| strict_equal(Js::Val(&before.branch), Js::Val(&branch_value)))
    else {
        if let Some(repo_etag) = repo_etag_update {
            state.update_etag(Kind::Push, &repo_endpoint, repo_etag);
        }
        state.update_etag(Kind::Push, &commits_endpoint, commits_etag);
        return Ok(Vec::new());
    };
    let mut at = None;
    for (index, commit) in commits.iter().enumerate() {
        if strict_equal(property(*commit, "sha")?, Js::Val(&before.sha)) {
            at = Some(index);
            break;
        }
    }
    let fresh = &commits[..at.unwrap_or(commits.len())];
    if fresh.is_empty() {
        if let Some(repo_etag) = repo_etag_update {
            state.update_etag(Kind::Push, &repo_endpoint, repo_etag);
        }
        state.update_etag(Kind::Push, &commits_endpoint, commits_etag);
        return Ok(Vec::new());
    }
    let mut lines = Vec::with_capacity(fresh.len());
    for commit in fresh {
        let sha = match property(*commit, "sha")? {
            Js::Val(Value::String(sha)) => utf16_prefix(sha, 7),
            missing @ (Js::Undefined | Js::Val(Value::Null)) => {
                return Err(type_error(missing, "slice"));
            }
            Js::Val(_) => return Err(ANOTHER_TYPE.into()),
        };
        let message = optional(property(*commit, "commit")?, "message");
        let subject = match message {
            Js::Undefined | Js::Val(Value::Null) => "",
            Js::Val(Value::String(message)) => message.split('\n').next().unwrap_or(""),
            Js::Val(_) => return Err(ANOTHER_TYPE.into()),
        };
        lines.push(format!("{sha} {subject}"));
    }
    if let Some(repo_etag) = repo_etag_update {
        state.update_etag(Kind::Push, &repo_endpoint, repo_etag);
    }
    state.update_etag(Kind::Push, &commits_endpoint, commits_etag);
    Ok(vec![describe_commits(
        &format!("{branch_text} ({repo})"),
        fresh.len() as f64,
        &lines,
    )])
}

/// The rows of a kind's answer as its `rows` filter kept them.
fn rows_of(kind: Kind, json: &Value) -> Result<Vec<Js<'_>>, String> {
    let all = match kind {
        Kind::CiFailure | Kind::CiPassed | Kind::WorkflowFinished => {
            list(optional(Js::Val(json), "workflow_runs"))?
        }
        _ => list(Js::Val(json))?,
    };
    let mut rows = Vec::with_capacity(all.len());
    for row in all {
        let concluded = |wanted: &str| -> Result<bool, String> {
            Ok(match property(row, "conclusion")? {
                Js::Undefined => true,
                Js::Val(conclusion) => conclusion.as_str() == Some(wanted),
            })
        };
        let keep = match kind {
            Kind::Issue | Kind::IssueClosed => {
                matches!(property(row, "pull_request")?, Js::Undefined)
            }
            Kind::CiFailure => concluded("failure")?,
            Kind::CiPassed => concluded("success")?,
            Kind::Release => !matches!(property(row, "draft")?, Js::Val(Value::Bool(true))),
            Kind::PrMerged => truthy(property(row, "merged_at")?),
            Kind::PrClosed => !truthy(property(row, "merged_at")?),
            Kind::Labeled => {
                matches!(property(row, "event")?, Js::Val(Value::String(event)) if event == "labeled")
            }
            Kind::PullRequest | Kind::Comment | Kind::WorkflowFinished | Kind::Push => true,
        };
        if keep {
            rows.push(row);
        }
    }
    Ok(rows)
}

fn id_of(kind: Kind, row: Js<'_>) -> Result<Js<'_>, String> {
    match kind {
        Kind::PullRequest | Kind::Issue | Kind::PrMerged | Kind::PrClosed | Kind::IssueClosed => {
            property(row, "number")
        }
        _ => property(row, "id"),
    }
}

/// The line of a kind the TypeScript never read (FX1): fields read leniently, as none of them names a row.
fn describe_more(kind: Kind, row: Js<'_>) -> String {
    let text = |value: Js<'_>, chars: usize| match value {
        Js::Val(Value::String(text)) => clip(text, chars),
        _ => String::new(),
    };
    let field = |key: &str| optional(row, key);
    let url = nullish_template(field("html_url"));
    match kind {
        Kind::PrMerged | Kind::PrClosed | Kind::IssueClosed => {
            let what = if kind == Kind::IssueClosed {
                "Issue"
            } else {
                "PR"
            };
            let done = match kind {
                Kind::PrMerged => "merged",
                Kind::PrClosed => "closed without merging",
                _ => "closed",
            };
            let number = nullish_template(field("number"));
            let title = text(field("title"), TITLE_CHARS);
            format!(
                "{what} #{number} \"{title}\" by {} {done}: {url}",
                who(field("user"))
            )
        }
        Kind::Comment => {
            // `issue_url` ends in the issue's (or the PR's) number.
            let on = text(field("issue_url"), 400);
            let number = on.rsplit('/').next().unwrap_or_default();
            let said = text(field("body"), 200);
            format!(
                "Comment by {} on #{number}: \"{said}\": {url}",
                who(field("user"))
            )
        }
        Kind::Labeled => {
            let issue = field("issue");
            let label = text(optional(optional(row, "label"), "name"), 80);
            let number = nullish_template(optional(issue, "number"));
            let title = text(optional(issue, "title"), TITLE_CHARS);
            let url = nullish_template(optional(issue, "html_url"));
            format!(
                "Label \"{label}\" added to #{number} \"{title}\" by {}: {url}",
                who(field("actor"))
            )
        }
        _ => {
            let name = text(field("name"), 80);
            let title = text(field("display_title"), TITLE_CHARS);
            let branch = match field("head_branch") {
                branch if truthy(branch) => template(branch),
                _ => "an unknown branch".into(),
            };
            if kind == Kind::CiPassed {
                format!("CI passed: workflow \"{name}\" on {branch} (\"{title}\"): {url}")
            } else {
                let conclusion = nullish_template(field("conclusion"));
                format!(
                    "Workflow \"{name}\" finished ({conclusion}) on {branch} (\"{title}\"): {url}"
                )
            }
        }
    }
}

fn describe(kind: Kind, row: Js<'_>) -> Result<String, String> {
    let field = |key: &str| property(row, key);
    Ok(match kind {
        Kind::PullRequest | Kind::Issue => {
            let what = if kind == Kind::Issue { "Issue" } else { "PR" };
            let number = template(field("number")?);
            let title = clip(text_or_empty(field("title")?)?, TITLE_CHARS);
            let who = who(field("user")?);
            let url = nullish_template(field("html_url")?);
            format!("{what} #{number} \"{title}\" opened by {who}: {url}")
        }
        Kind::CiFailure => {
            let title = clip(text_or_empty(field("display_title")?)?, TITLE_CHARS);
            let name = clip(text_or_empty(field("name")?)?, 80);
            let branch = match field("head_branch")? {
                branch if truthy(branch) => template(branch),
                _ => "an unknown branch".into(),
            };
            let title = if title.is_empty() {
                String::new()
            } else {
                format!(" (\"{title}\")")
            };
            let url = nullish_template(field("html_url")?);
            format!("CI failure: workflow \"{name}\" on {branch}{title}: {url}")
        }
        Kind::Release => {
            let tag = field("tag_name")?;
            let tag = match tag {
                Js::Undefined | Js::Val(Value::Null) => Js::Val(&EMPTY),
                tag => tag,
            };
            let name = clip(text_or_empty(field("name")?)?, TITLE_CHARS);
            let named = if !name.is_empty()
                && !matches!(tag, Js::Val(Value::String(tag)) if *tag == name)
            {
                format!(" \"{name}\"")
            } else {
                String::new()
            };
            let who = who(field("author")?);
            let url = nullish_template(field("html_url")?);
            format!("Release {}{named} published by {who}: {url}", template(tag))
        }
        Kind::Push => unreachable!("push is read by commit order"),
        _ => describe_more(kind, row),
    })
}

static EMPTY: Value = Value::String(String::new());

/// `person?.login || "someone"`.
fn who(person: Js<'_>) -> String {
    match optional(person, "login") {
        login if truthy(login) => template(login),
        _ => "someone".into(),
    }
}

/// A value as JavaScript held it: `undefined` where a field was absent.
#[derive(Clone, Copy)]
enum Js<'a> {
    Undefined,
    Val(&'a Value),
}

/// `value.key`: `undefined` where it has none, V8's `TypeError` on `null` and `undefined`.
fn property<'a>(value: Js<'a>, key: &str) -> Result<Js<'a>, String> {
    match value {
        Js::Undefined | Js::Val(Value::Null) => Err(type_error(value, key)),
        value => Ok(optional(value, key)),
    }
}

/// `value?.key`.
fn optional<'a>(value: Js<'a>, key: &str) -> Js<'a> {
    match value {
        Js::Val(Value::Object(fields)) => fields.get(key).map_or(Js::Undefined, Js::Val),
        _ => Js::Undefined,
    }
}

fn type_error(value: Js<'_>, key: &str) -> String {
    let what = if matches!(value, Js::Undefined) {
        "undefined"
    } else {
        "null"
    };
    format!("Cannot read properties of {what} (reading '{key}')")
}

/// `array(json)`: the answer's items, or `GitHub's answer was not a list`.
fn list(value: Js<'_>) -> Result<Vec<Js<'_>>, String> {
    match value {
        Js::Val(Value::Array(items)) => Ok(items.iter().map(Js::Val).collect()),
        _ => Err(NOT_A_LIST.into()),
    }
}

/// `value ?? ""` handed to `clip`, which needs a string.
fn text_or_empty(value: Js<'_>) -> Result<&str, String> {
    match value {
        Js::Undefined | Js::Val(Value::Null) => Ok(""),
        Js::Val(Value::String(text)) => Ok(text),
        Js::Val(_) => Err(ANOTHER_TYPE.into()),
    }
}

/// `${value ?? ""}`.
fn nullish_template(value: Js<'_>) -> String {
    match value {
        Js::Undefined | Js::Val(Value::Null) => String::new(),
        value => template(value),
    }
}

/// `${value}`.
fn template(value: Js<'_>) -> String {
    match value {
        Js::Undefined => "undefined".into(),
        Js::Val(value) => string_of_value(value),
    }
}

fn truthy(value: Js<'_>) -> bool {
    match value {
        Js::Undefined | Js::Val(Value::Null) => false,
        Js::Val(Value::Bool(flag)) => *flag,
        Js::Val(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Js::Val(Value::String(text)) => !text.is_empty(),
        Js::Val(_) => true,
    }
}

/// `===` over values parsed from JSON: an object or an array is equal to no other one.
fn strict_equal(a: Js<'_>, b: Js<'_>) -> bool {
    match (a, b) {
        (Js::Undefined, Js::Undefined) => true,
        (Js::Val(a), Js::Val(b)) => match (a, b) {
            (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
            (Value::String(a), Value::String(b)) => a == b,
            _ => false,
        },
        _ => false,
    }
}

/// `typeof value === "object" && value !== null`.
fn is_object(value: &Value) -> bool {
    matches!(value, Value::Object(_) | Value::Array(_))
}

/// `Object.entries(value)` of an object or an array.
fn entries(value: &Value) -> Vec<(String, &Value)> {
    match value {
        Value::Object(fields) => fields.iter().map(|(k, v)| (k.clone(), v)).collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item))
            .collect(),
        _ => Vec::new(),
    }
}

/// `text.slice(0, units)`: UTF-16 units, half a surrogate pair read as U+FFFD.
fn utf16_prefix(text: &str, units: usize) -> String {
    let head: Vec<u16> = text.encode_utf16().take(units).collect();
    String::from_utf16_lossy(&head)
}

/// `encodeURIComponent`.
pub(crate) fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// GitHub's conclusions of a finished Actions run a wait may want (`GITHUB_RUN_CONCLUSIONS` in
/// `src/shared/schedules.ts`).
pub const RUN_CONCLUSIONS: [&str; 9] = [
    "success",
    "failure",
    "cancelled",
    "timed_out",
    "action_required",
    "neutral",
    "skipped",
    "stale",
    "startup_failure",
];

/// A GitHub trigger that waits for one exact Actions run (`run {id, repoId?}`, `conclusion?`): bound to the run's
/// id and to the repository's immutable id, never to a workflow's name, the newest run or a local checkout. Without
/// `repoId` the first read asks by `repo` (`owner/name`), takes the id GitHub answers for the run's repository and
/// reads by that id from then on (kept in the mark), so a rename or a new repository under the old name can never
/// answer for it.
#[derive(Clone, Debug, PartialEq)]
pub struct RunWait {
    pub repo: String,
    pub run_id: u64,
    pub repo_id: Option<u64>,
    /// The conclusion wanted (lowercase); none: any finished run.
    pub conclusion: Option<String>,
}

impl RunWait {
    pub fn of(event: &Value) -> Option<RunWait> {
        let run = event.get("run")?;
        let positive = |value: Option<&Value>| value?.as_u64().filter(|id| *id > 0);
        Some(RunWait {
            repo: event.get("repo")?.as_str()?.to_owned(),
            run_id: positive(run.get("id"))?,
            repo_id: positive(run.get("repoId")),
            conclusion: event
                .get("conclusion")
                .and_then(Value::as_str)
                .map(|wanted| wanted.trim().to_lowercase())
                .filter(|wanted| !wanted.is_empty()),
        })
    }

    fn endpoint(&self, repo_id: Option<u64>) -> String {
        match repo_id {
            Some(repo_id) => format!("repositories/{repo_id}/actions/runs/{}", self.run_id),
            None => format!("repos/{}/actions/runs/{}", self.repo, self.run_id),
        }
    }
}

/// Where a run wait stands between reads (its mark, `{"run": {…}}`): the repository id it is bound to, the run as
/// last read, and the attempt it fired on (a rerun is a new attempt of the same run id).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunMark {
    pub repo_id: Option<u64>,
    pub attempt: Option<u64>,
    pub status: Option<String>,
    pub conclusion: Option<String>,
    pub fired_attempt: Option<u64>,
}

impl RunMark {
    pub fn restore(mark: Option<&Value>) -> RunMark {
        let Some(run) = mark.and_then(|mark| mark.get("run")) else {
            return RunMark::default();
        };
        let number = |key: &str| run.get(key).and_then(Value::as_u64);
        let text = |key: &str| run.get(key).and_then(Value::as_str).map(str::to_owned);
        RunMark {
            repo_id: number("repoId"),
            attempt: number("attempt"),
            status: text("status"),
            conclusion: text("conclusion"),
            fired_attempt: number("firedAttempt"),
        }
    }

    pub fn mark(&self) -> Value {
        let mut run = Map::new();
        let numbers = [
            ("repoId", self.repo_id),
            ("attempt", self.attempt),
            ("firedAttempt", self.fired_attempt),
        ];
        for (key, value) in numbers {
            if let Some(value) = value {
                run.insert(key.into(), value.into());
            }
        }
        for (key, value) in [("status", &self.status), ("conclusion", &self.conclusion)] {
            if let Some(value) = value {
                run.insert(key.into(), value.clone().into());
            }
        }
        let mut mark = Map::new();
        mark.insert("run".into(), Value::Object(run));
        Value::Object(mark)
    }
}

/// One read of a waited run.
#[derive(Clone, Debug, PartialEq)]
pub struct RunSeen {
    pub status: String,
    pub conclusion: Option<String>,
    pub attempt: u64,
    /// When GitHub last changed the run (its conclusion's moment once it finished), as GitHub wrote it.
    pub updated_at: Option<String>,
    /// Finished as the wait wants.
    pub matched: bool,
    /// What a run is told of it.
    pub line: String,
}

impl RunSeen {
    /// Why it is not (yet) the wait's event, in the words a deadline's run is told.
    pub fn why_not(&self, wait: &RunWait) -> String {
        if self.status != "completed" {
            return format!(
                "run {} (attempt {}) is {}",
                wait.run_id, self.attempt, self.status
            );
        }
        format!(
            "run {} (attempt {}) concluded {}, not {}",
            wait.run_id,
            self.attempt,
            self.conclusion.as_deref().unwrap_or("with no conclusion"),
            wait.conclusion.as_deref().unwrap_or("any")
        )
    }
}

/// In-memory ETag, last-seen run, and rate-limit cache for a live `RunWait` poller.
#[derive(Clone, Debug, Default)]
pub struct RunCache {
    etags: HashMap<String, String>,
    last_seen: Option<RunSeen>,
    rate_limit: RateLimitInfo,
}

impl RunCache {
    pub fn clear_rate_limit(&mut self) {
        self.rate_limit = RateLimitInfo::default();
    }

    pub fn rate_limit_low(&self) -> bool {
        self.rate_limit.is_low()
    }
}

/// Reads the waited run by its repository's id (or, the first time without one, by `repo`) and checks that GitHub
/// answered for exactly that run of exactly that repository; `mark` keeps the repository id from then on.
#[cfg_attr(not(test), allow(dead_code))]
pub async fn read_run(
    api: &impl Api,
    wait: &RunWait,
    mark: &mut RunMark,
) -> Result<RunSeen, String> {
    read_run_cached(api, wait, mark, &mut RunCache::default()).await
}

/// `read_run` with in-memory ETag caching: a `304 Not Modified` returns the cached `RunSeen` without spending quota.
pub async fn read_run_cached(
    api: &impl Api,
    wait: &RunWait,
    mark: &mut RunMark,
    cache: &mut RunCache,
) -> Result<RunSeen, String> {
    let bound = wait.repo_id.or(mark.repo_id);
    let endpoint = wait.endpoint(bound);
    let if_none_match = cache
        .last_seen
        .as_ref()
        .and_then(|_| cache.etags.get(&endpoint))
        .cloned();
    let (json, new_etag) = match api.get(&endpoint, if_none_match.as_deref()).await? {
        Response::NotModified { rate_limit } => {
            cache.rate_limit.merge(rate_limit);
            if let Some(seen) = &cache.last_seen {
                return Ok(seen.clone());
            }
            return Err(format!(
                "GitHub answered 304 Not Modified for run {} without cached state",
                wait.run_id
            ));
        }
        Response::Ok {
            body,
            etag,
            rate_limit,
        } => {
            cache.rate_limit.merge(rate_limit);
            (body, etag)
        }
    };
    let field = |key: &str| json.get(key);
    if field("id").and_then(Value::as_u64) != Some(wait.run_id) {
        return Err(format!(
            "GitHub answered for another run than {}",
            wait.run_id
        ));
    }
    let repository = field("repository");
    let Some(repo_id) = repository
        .and_then(|repository| repository.get("id"))
        .and_then(Value::as_u64)
    else {
        return Err("GitHub named no repository for the run".into());
    };
    if let Some(bound) = bound.filter(|bound| *bound != repo_id) {
        return Err(format!(
            "GitHub answered run {} of repository {repo_id}, not of repository {bound}",
            wait.run_id
        ));
    }
    mark.repo_id = Some(repo_id);
    let text = |key: &str| {
        field(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let status = text("status")
        .map(|status| status.to_lowercase())
        .unwrap_or_else(|| "unknown".into());
    let conclusion = text("conclusion").map(|conclusion| conclusion.to_lowercase());
    let attempt = field("run_attempt").and_then(Value::as_u64).unwrap_or(1);
    let matched = status == "completed"
        && conclusion.as_ref().is_some_and(|concluded| {
            wait.conclusion
                .as_ref()
                .is_none_or(|wanted| concluded == wanted)
        });
    let name = clip(&text("name").unwrap_or_default(), 80);
    let full_name = repository
        .and_then(|repository| repository.get("full_name"))
        .and_then(Value::as_str)
        .unwrap_or(&wait.repo)
        .to_owned();
    let state = if status == "completed" {
        format!(
            "completed: {}",
            conclusion.as_deref().unwrap_or("no conclusion")
        )
    } else {
        format!("is {status}")
    };
    let line = format!(
        "GitHub Actions run {} of workflow \"{name}\" (attempt {attempt}) in {full_name} (repository id {repo_id}) {state}: {}",
        wait.run_id,
        text("html_url").unwrap_or_default()
    );
    mark.attempt = Some(attempt);
    mark.status = Some(status.clone());
    mark.conclusion = conclusion.clone();
    let seen = RunSeen {
        status,
        conclusion,
        attempt,
        updated_at: text("updated_at"),
        matched,
        line,
    };
    cache.last_seen = Some(seen.clone());
    match new_etag {
        Some(tag) => {
            cache.etags.insert(endpoint, tag);
        }
        None => {
            cache.etags.remove(&endpoint);
        }
    }
    Ok(seen)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;
    use crate::routines::captured;

    /// The answers of one step, and every endpoint asked.
    struct Fake {
        answers: Map<String, Value>,
        calls: Mutex<Vec<String>>,
    }

    impl Api for Fake {
        fn get(
            &self,
            endpoint: &str,
            _if_none_match: Option<&str>,
        ) -> impl Future<Output = Result<Response, String>> + Send {
            self.calls.lock().unwrap().push(endpoint.to_owned());
            let mut keys: Vec<&String> = self.answers.keys().collect();
            keys.sort_by_key(|key| std::cmp::Reverse(key.len()));
            let answer = match keys
                .into_iter()
                .find(|key| endpoint.starts_with(key.as_str()))
            {
                None => Err(format!("gh: HTTP 404: Not Found ({endpoint})")),
                Some(key) => match &self.answers[key] {
                    Value::Object(error) if error.contains_key("__error") => {
                        Err(error["__error"].as_str().unwrap().to_owned())
                    }
                    answer => Ok(Response::Ok {
                        body: answer.clone(),
                        etag: None,
                        rate_limit: RateLimitInfo::default(),
                    }),
                },
            };
            std::future::ready(answer)
        }
    }

    /// Replays each captured scenario as the TypeScript source ran it (each kind in `GITHUB_EVENT_KINDS`'s order; a
    /// read's mark saved and its lines fired; a failure told once per distinct message per kind) and compares what it
    /// did, step by step.
    #[tokio::test]
    async fn reads_every_captured_scenario_as_the_typescript_did() {
        const ORDER: [&str; 5] = ["pull_request", "issue", "ci_failure", "release", "push"];
        let scenarios = captured("github");
        assert_eq!(scenarios.len(), 19);
        for scenario in scenarios {
            let name = scenario["name"].as_str().unwrap();
            let repo = scenario["repo"].as_str().unwrap();
            let events: Vec<&str> = scenario["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|event| event.as_str().unwrap())
                .collect();
            let kinds: Vec<Kind> = ORDER
                .iter()
                .filter(|kind| events.contains(kind))
                .map(|kind| Kind::parse(kind).unwrap())
                .collect();
            let mut state = State::restore(scenario.get("mark"));
            let mut told: HashMap<&str, String> = HashMap::new();
            for (index, step) in scenario["steps"].as_array().unwrap().iter().enumerate() {
                let fake = Fake {
                    answers: step["answers"].as_object().unwrap().clone(),
                    calls: Mutex::new(Vec::new()),
                };
                let mut log = Vec::new();
                for kind in &kinds {
                    let before = fake.calls.lock().unwrap().len();
                    let outcome = read(&fake, repo, *kind, &mut state).await;
                    for call in &fake.calls.lock().unwrap()[before..] {
                        log.push(json!({ "call": call }));
                    }
                    match outcome {
                        Ok(lines) => {
                            told.remove(kind.name());
                            log.push(json!({ "save": state.mark() }));
                            for line in lines {
                                log.push(json!({ "fire": line }));
                            }
                        }
                        Err(message) => {
                            if told.get(kind.name()) != Some(&message) {
                                log.push(json!({
                                    "warn": format!("github {repo}: {}: {message}", kind.name())
                                }));
                                told.insert(kind.name(), message);
                            }
                        }
                    }
                }
                assert_eq!(Value::Array(log), step["log"], "{name}, step {index}");
            }
        }
    }

    #[test]
    fn keeps_an_absent_id_apart_from_null_between_reads() {
        let state = State {
            seen: vec![("issue".into(), vec![Id::Undefined])],
            head: None,
            ..State::default()
        };
        let text = serde_json::to_string(&state).unwrap();
        let back: State = serde_json::from_str(&text).unwrap();
        assert!(back.seen[0].1[0].same(&Id::Undefined));
        assert!(!back.seen[0].1[0].same(&Id::Value(Value::Null)));
        assert_eq!(back.mark(), json!({ "seen": { "issue": [null] } }));
    }

    #[test]
    fn encodes_a_branch_as_encode_uri_component_did() {
        assert_eq!(
            encode_uri_component("feat/x y&z?ü"),
            "feat%2Fx%20y%26z%3F%C3%BC"
        );
        assert_eq!(encode_uri_component("!'()*~-_.%"), "!'()*~-_.%25");
        assert_eq!(utf16_prefix("😀😀😀😀", 7), "😀😀😀\u{fffd}");
    }

    #[test]
    fn reads_the_kinds_orca_follows_and_filters_them() {
        let pulls = json!([
            {"number": 7, "title": "Fix build", "user": {"login": "ann"}, "merged_at": "2026-11-01T00:00:00Z",
             "html_url": "u7", "labels": [{"name": "Bug"}], "body": "It broke"},
            {"number": 8, "title": "Drop it", "user": {"login": "bob"}, "merged_at": null, "html_url": "u8", "labels": []}
        ]);
        let merged = rows_of(Kind::PrMerged, &pulls).unwrap();
        assert_eq!(merged.len(), 1);
        let line = describe(Kind::PrMerged, merged[0]).unwrap();
        assert_eq!(line, "PR #7 \"Fix build\" by ann merged: u7");
        let closed = rows_of(Kind::PrClosed, &pulls).unwrap();
        assert_eq!(
            describe(Kind::PrClosed, closed[0]).unwrap(),
            "PR #8 \"Drop it\" by bob closed without merging: u8"
        );
        let all = Filters::of(&json!({"from": ["Ann"], "label": "bug", "contains": "BROKE"}));
        assert!(all.pass(Kind::PrMerged, merged[0], &line));
        assert!(!Filters::of(&json!({"from": ["bob"]})).pass(Kind::PrMerged, merged[0], &line));
        assert!(!Filters::of(&json!({"label": "ui"})).pass(Kind::PrMerged, merged[0], &line));
        assert!(!Filters::of(&json!({"contains": "flaky"})).pass(Kind::PrMerged, merged[0], &line));
        let events = json!([
            {"id": 1, "event": "labeled", "label": {"name": "urgent"}, "actor": {"login": "cy"},
             "issue": {"number": 3, "title": "Crash", "html_url": "u3"}},
            {"id": 2, "event": "closed"}
        ]);
        let labeled = rows_of(Kind::Labeled, &events).unwrap();
        assert_eq!(labeled.len(), 1);
        assert_eq!(
            describe(Kind::Labeled, labeled[0]).unwrap(),
            "Label \"urgent\" added to #3 \"Crash\" by cy: u3"
        );
        assert!(
            Filters::of(&json!({"label": "Urgent", "from": ["cy"]})).pass(
                Kind::Labeled,
                labeled[0],
                ""
            )
        );
        let comments = json!([{"id": 9, "issue_url": "https://api.github.com/repos/o/r/issues/12", "body": "LGTM",
            "user": {"login": "dee"}, "html_url": "c9"}]);
        let comment = rows_of(Kind::Comment, &comments).unwrap();
        assert_eq!(
            describe(Kind::Comment, comment[0]).unwrap(),
            "Comment by dee on #12: \"LGTM\": c9"
        );
        let runs = json!({"workflow_runs": [
            {"id": 5, "name": "CI", "display_title": "Fix", "head_branch": "main", "conclusion": "success", "html_url": "r5"},
            {"id": 6, "name": "CI", "display_title": "Oops", "head_branch": "main", "conclusion": "failure", "html_url": "r6"}
        ]});
        let passed = rows_of(Kind::CiPassed, &runs).unwrap();
        assert_eq!(passed.len(), 1);
        assert_eq!(
            describe(Kind::CiPassed, passed[0]).unwrap(),
            "CI passed: workflow \"CI\" on main (\"Fix\"): r5"
        );
        assert_eq!(rows_of(Kind::WorkflowFinished, &runs).unwrap().len(), 2);
        for kind in Kind::ALL {
            assert_eq!(Kind::parse(kind.name()), Some(kind));
        }
    }

    #[test]
    fn a_bots_connector_takes_only_asks_by_keyword_and_quotes_them() {
        let filters = Filters::of(&json!({"ask": "Helper", "from": ["ann"]}));
        let comments = json!([
            {"id": 1, "issue_url": "https://api.github.com/repos/o/r/issues/12", "body": "BOT:helper look at this",
             "user": {"login": "Ann"}, "html_url": "c1"},
            {"id": 2, "issue_url": "https://api.github.com/repos/o/r/issues/12", "body": "no keyword",
             "user": {"login": "ann"}, "html_url": "c2"},
            {"id": 3, "issue_url": "https://api.github.com/repos/o/r/issues/12", "body": "Done bot:helper\n\n— Helper, via Momo",
             "user": {"login": "ann"}, "html_url": "c3"},
            {"id": 4, "issue_url": "https://api.github.com/repos/o/r/issues/12", "body": "bot:helper hi",
             "user": {"login": "eve"}, "html_url": "c4"}
        ]);
        let rows = rows_of(Kind::Comment, &comments).unwrap();
        let passed: Vec<bool> = rows
            .iter()
            .map(|row| filters.pass(Kind::Comment, *row, ""))
            .collect();
        assert_eq!(passed, [true, false, false, false]);
        // Eve, not listed, asked: the owner is asked to let her in; Ann's own words and replies ask nothing.
        assert_eq!(
            filters.take_refused(),
            [connectors::AccessAsk {
                person: "eve".into(),
                name: "@eve".into(),
                place: "GitHub, a comment".into(),
                link: "c4".into(),
            }]
        );
        assert!(filters.take_refused().is_empty());
        let line = filters.asked(Kind::Comment, "o/r", rows[0]).expect("asked");
        let (header, words) = connectors::split(&line).expect("split");
        assert_eq!(
            header,
            "GitHub · a comment on o/r#12 · c1 · reply with momo_bot reply to github:o/r#12"
        );
        assert_eq!(words, "From: @Ann\n\nBOT:helper look at this");
        // A labeled event is no ask, and anyone is `*`.
        let anyone = Filters::of(&json!({"ask": "helper", "from": ["*"]}));
        assert!(anyone.pass(Kind::Comment, rows[3], ""));
        assert!(!anyone.pass(Kind::Labeled, rows[3], ""));
        assert_eq!(
            Filters::default().asked(Kind::Comment, "o/r", rows[0]),
            None
        );
    }

    fn fake(answers: Value) -> Fake {
        Fake {
            answers: answers.as_object().unwrap().clone(),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn workflow_run(id: u64, repo: u64, status: &str, conclusion: Value, attempt: u64) -> Value {
        json!({
            "id": id, "name": "CI", "status": status, "conclusion": conclusion, "run_attempt": attempt,
            "updated_at": "2026-12-02T10:00:00Z",
            "html_url": format!("https://github.com/o/r/actions/runs/{id}"),
            "repository": {"id": repo, "full_name": "o/r"},
        })
    }

    /// Two runs of the same workflow ("CI") in the same repository: a wait reads only its own run's id, never the
    /// workflow's newest run, and binds the repository id GitHub answered at its first read.
    #[tokio::test]
    async fn a_run_wait_reads_only_its_own_run_bound_to_the_repository_id() {
        let api = fake(json!({
            "repos/o/r/actions/runs/7": workflow_run(7, 42, "completed", json!("failure"), 1),
            "repos/o/r/actions/runs/8": workflow_run(8, 42, "completed", json!("success"), 1),
            "repositories/42/actions/runs/7": workflow_run(7, 42, "completed", json!("failure"), 1),
            "repos/o/r/actions/runs": {"workflow_runs": [workflow_run(8, 42, "completed", json!("success"), 1)]},
        }));
        let wait = RunWait::of(&json!({"repo": "o/r", "run": {"id": 7}, "conclusion": "FAILURE"}))
            .unwrap();
        assert_eq!(wait.conclusion.as_deref(), Some("failure"));
        let mut mark = RunMark::default();
        let seen = read_run(&api, &wait, &mut mark).await.unwrap();
        assert!(seen.matched);
        assert_eq!(mark.repo_id, Some(42));
        assert!(
            seen.line.contains("run 7 of workflow \"CI\""),
            "{}",
            seen.line
        );
        assert!(seen.line.contains("(repository id 42)"));
        // From then on, by the repository's id only.
        let mark = RunMark::restore(Some(&mark.mark()));
        let mut mark = mark;
        read_run(&api, &wait, &mut mark).await.unwrap();
        assert_eq!(
            *api.calls.lock().unwrap(),
            ["repos/o/r/actions/runs/7", "repositories/42/actions/runs/7"]
        );
        // The other run of the same workflow concluded success: a wait on it with failure is not matched.
        let other = RunWait::of(&json!({"repo": "o/r", "run": {"id": 8}, "conclusion": "failure"}))
            .unwrap();
        let seen = read_run(&api, &other, &mut RunMark::default())
            .await
            .unwrap();
        assert!(!seen.matched);
        assert_eq!(
            seen.why_not(&other),
            "run 8 (attempt 1) concluded success, not failure"
        );
    }

    /// GitHub answering for another run or another repository (a renamed repository's old name now another one's)
    /// is an error, never the wait's event.
    #[tokio::test]
    async fn an_answer_for_another_run_or_repository_never_matches() {
        let api = fake(json!({
            "repositories/42/actions/runs/7": workflow_run(7, 99, "completed", json!("failure"), 1),
            "repositories/43/actions/runs/7": workflow_run(70, 43, "completed", json!("failure"), 1),
            "repositories/44/actions/runs/7": {"id": 7, "status": "completed", "conclusion": "failure"},
        }));
        let bound = |repo: u64| {
            RunWait::of(&json!({"repo": "o/r", "run": {"id": 7, "repoId": repo}})).unwrap()
        };
        let error = read_run(&api, &bound(42), &mut RunMark::default())
            .await
            .unwrap_err();
        assert_eq!(
            error,
            "GitHub answered run 7 of repository 99, not of repository 42"
        );
        let error = read_run(&api, &bound(43), &mut RunMark::default())
            .await
            .unwrap_err();
        assert_eq!(error, "GitHub answered for another run than 7");
        let error = read_run(&api, &bound(44), &mut RunMark::default())
            .await
            .unwrap_err();
        assert_eq!(error, "GitHub named no repository for the run");
        // A mark bound to one repository refuses an unbound wait's answer from another.
        let api = fake(
            json!({"repositories/42/actions/runs/7": workflow_run(7, 5, "completed", json!("failure"), 1)}),
        );
        let wait = RunWait::of(&json!({"repo": "o/r", "run": {"id": 7}})).unwrap();
        let mut mark = RunMark {
            repo_id: Some(42),
            ..RunMark::default()
        };
        assert!(read_run(&api, &wait, &mut mark).await.is_err());
        assert_eq!(mark.repo_id, Some(42));
    }

    /// A run still going, or finished as the wait does not want, is not its event; any finish matches a wait with
    /// no conclusion; a rerun is a new attempt of the same id.
    #[tokio::test]
    async fn only_a_finish_the_wait_wants_matches_and_a_rerun_is_a_new_attempt() {
        let cases = [
            ("in_progress", json!(null), Some("failure"), false),
            ("completed", json!("success"), Some("failure"), false),
            ("completed", json!("Failure"), Some("failure"), true),
            ("completed", json!("cancelled"), None, true),
            ("queued", json!(null), None, false),
        ];
        for (status, conclusion, wanted, matched) in cases {
            let api = fake(
                json!({"repositories/42/actions/runs/7": workflow_run(7, 42, status, conclusion.clone(), 2)}),
            );
            let mut event = json!({"repo": "o/r", "run": {"id": 7, "repoId": 42}});
            if let Some(wanted) = wanted {
                event["conclusion"] = wanted.into();
            }
            let wait = RunWait::of(&event).unwrap();
            let mut mark = RunMark::default();
            let seen = read_run(&api, &wait, &mut mark).await.unwrap();
            assert_eq!(seen.matched, matched, "{status} {conclusion} {wanted:?}");
            assert_eq!(mark.attempt, Some(2));
        }
        let mark = RunMark {
            repo_id: Some(42),
            attempt: Some(2),
            status: Some("completed".into()),
            conclusion: Some("failure".into()),
            fired_attempt: Some(2),
        };
        assert_eq!(RunMark::restore(Some(&mark.mark())), mark);
        assert_eq!(RunMark::restore(None), RunMark::default());
        assert_eq!(RunWait::of(&json!({"repo": "o/r", "run": {"id": 0}})), None);
    }

    /// Conditional API mock that tracks `(endpoint, if_none_match)` and replies `304 Not Modified` when the
    /// client's `If-None-Match` matches the current ETag for that endpoint.
    struct EtagFake {
        entries: Mutex<HashMap<String, (String, Value, RateLimitInfo)>>,
        calls: Mutex<Vec<(String, Option<String>)>>,
    }

    impl EtagFake {
        fn new() -> Self {
            Self {
                entries: Mutex::new(HashMap::new()),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn set(&self, endpoint: &str, etag: &str, body: Value) {
            self.set_with_limit(endpoint, etag, body, RateLimitInfo::default());
        }

        fn set_with_limit(
            &self,
            endpoint: &str,
            etag: &str,
            body: Value,
            rate_limit: RateLimitInfo,
        ) {
            self.entries
                .lock()
                .unwrap()
                .insert(endpoint.to_owned(), (etag.to_owned(), body, rate_limit));
        }

        fn calls(&self) -> Vec<(String, Option<String>)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Api for EtagFake {
        fn get(
            &self,
            endpoint: &str,
            if_none_match: Option<&str>,
        ) -> impl Future<Output = Result<Response, String>> + Send {
            self.calls
                .lock()
                .unwrap()
                .push((endpoint.to_owned(), if_none_match.map(str::to_owned)));
            let guard = self.entries.lock().unwrap();
            let answer = match guard.get(endpoint) {
                None => Err(format!("gh: HTTP 404: Not Found ({endpoint})")),
                Some((etag, body, rate_limit)) => {
                    if if_none_match == Some(etag.as_str()) {
                        Ok(Response::NotModified {
                            rate_limit: *rate_limit,
                        })
                    } else {
                        Ok(Response::Ok {
                            body: body.clone(),
                            etag: Some(etag.clone()),
                            rate_limit: *rate_limit,
                        })
                    }
                }
            };
            std::future::ready(answer)
        }
    }

    #[tokio::test]
    async fn etag_304_skips_early_without_duplicates_and_200_updates_etag() {
        let endpoint = "repos/o/r/actions/runs?status=completed&per_page=20";
        let api = EtagFake::new();
        api.set(
            endpoint,
            "\"etag-1\"",
            json!({"workflow_runs": [
                {"id": 10, "name": "CI", "display_title": "Init", "head_branch": "main", "conclusion": "success", "html_url": "u10"}
            ]}),
        );
        let mut state = State::default();

        // Poll 1: baseline (no If-None-Match), caches ETag "etag-1".
        let lines = read(&api, "o/r", Kind::WorkflowFinished, &mut state)
            .await
            .unwrap();
        assert!(lines.is_empty());

        // Poll 2: sends If-None-Match: "etag-1", receives 304 Not Modified -> no duplicate events.
        let lines = read(&api, "o/r", Kind::WorkflowFinished, &mut state)
            .await
            .unwrap();
        assert!(lines.is_empty());

        // Poll 3: new workflow run arrives with 200 OK + new ETag "etag-2" -> emits new event and updates ETag.
        api.set(
            endpoint,
            "\"etag-2\"",
            json!({"workflow_runs": [
                {"id": 11, "name": "CI", "display_title": "Fix bug", "head_branch": "main", "conclusion": "failure", "html_url": "u11"},
                {"id": 10, "name": "CI", "display_title": "Init", "head_branch": "main", "conclusion": "success", "html_url": "u10"}
            ]}),
        );
        let lines = read(&api, "o/r", Kind::WorkflowFinished, &mut state)
            .await
            .unwrap();
        assert_eq!(
            lines,
            ["Workflow \"CI\" finished (failure) on main (\"Fix bug\"): u11"]
        );

        // Poll 4: sends updated If-None-Match: "etag-2", receives 304 Not Modified -> no duplicates.
        let lines = read(&api, "o/r", Kind::WorkflowFinished, &mut state)
            .await
            .unwrap();
        assert!(lines.is_empty());

        assert_eq!(
            api.calls(),
            [
                (endpoint.into(), None),
                (endpoint.into(), Some("\"etag-1\"".into())),
                (endpoint.into(), Some("\"etag-1\"".into())),
                (endpoint.into(), Some("\"etag-2\"".into())),
            ]
        );
    }

    #[tokio::test]
    async fn pr_merged_and_pr_closed_keep_independent_etags() {
        let endpoint = "repos/o/r/pulls?state=closed&sort=updated&direction=desc&per_page=20";
        let api = EtagFake::new();
        api.set(
            endpoint,
            "\"p1\"",
            json!([
                {"number": 1, "title": "Old", "user": {"login": "a"}, "merged_at": "2026-11-01T00:00:00Z", "html_url": "u1"}
            ]),
        );
        let mut state = State::default();
        assert!(
            read(&api, "o/r", Kind::PrMerged, &mut state)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            read(&api, "o/r", Kind::PrClosed, &mut state)
                .await
                .unwrap()
                .is_empty()
        );

        // New closed (unmerged) PR arrives with new ETag "p2": PrMerged reads it first, PrClosed must still see 200 OK.
        api.set(
            endpoint,
            "\"p2\"",
            json!([
                {"number": 2, "title": "Drop", "user": {"login": "b"}, "merged_at": null, "html_url": "u2"},
                {"number": 1, "title": "Old", "user": {"login": "a"}, "merged_at": "2026-11-01T00:00:00Z", "html_url": "u1"}
            ]),
        );
        assert!(
            read(&api, "o/r", Kind::PrMerged, &mut state)
                .await
                .unwrap()
                .is_empty()
        );
        let closed = read(&api, "o/r", Kind::PrClosed, &mut state).await.unwrap();
        assert_eq!(closed, ["PR #2 \"Drop\" by b closed without merging: u2"]);
    }

    #[tokio::test]
    async fn push_and_run_wait_use_etag_304_and_update_on_200() {
        let api = EtagFake::new();
        api.set("repos/o/r", "\"repo-1\"", json!({"default_branch": "main"}));
        api.set(
            "repos/o/r/commits?sha=main&per_page=20",
            "\"c-1\"",
            json!([{"sha": "aaaaaaa1111", "commit": {"message": "Init"}}]),
        );
        let mut state = State::default();
        assert!(
            read(&api, "o/r", Kind::Push, &mut state)
                .await
                .unwrap()
                .is_empty()
        );
        // Both endpoints return 304 -> no new commits.
        assert!(
            read(&api, "o/r", Kind::Push, &mut state)
                .await
                .unwrap()
                .is_empty()
        );
        // New commit on main: repo stays 304, commits returns 200 with new ETag.
        api.set(
            "repos/o/r/commits?sha=main&per_page=20",
            "\"c-2\"",
            json!([
                {"sha": "bbbbbbb2222", "commit": {"message": "Feat"}},
                {"sha": "aaaaaaa1111", "commit": {"message": "Init"}}
            ]),
        );
        let lines = read(&api, "o/r", Kind::Push, &mut state).await.unwrap();
        assert_eq!(lines, ["1 new commit on main (o/r): bbbbbbb Feat"]);

        // RunWait with cached ETag and low rate-limit detection.
        let run_ep = "repositories/42/actions/runs/7";
        api.set_with_limit(
            run_ep,
            "\"r-1\"",
            workflow_run(7, 42, "in_progress", json!(null), 1),
            RateLimitInfo {
                remaining: Some(50),
                reset_secs: Some(1_700_000_000),
            },
        );
        let wait = RunWait::of(&json!({"repo": "o/r", "run": {"id": 7, "repoId": 42}})).unwrap();
        let mut mark = RunMark::default();
        let mut cache = RunCache::default();
        let seen1 = read_run_cached(&api, &wait, &mut mark, &mut cache)
            .await
            .unwrap();
        assert!(!seen1.matched);
        assert!(cache.rate_limit_low());

        // 304 returns the cached RunSeen.
        cache.clear_rate_limit();
        let seen2 = read_run_cached(&api, &wait, &mut mark, &mut cache)
            .await
            .unwrap();
        assert_eq!(seen2, seen1);

        // 200 with new ETag updates RunSeen to completed.
        api.set(
            run_ep,
            "\"r-2\"",
            workflow_run(7, 42, "completed", json!("success"), 1),
        );
        let seen3 = read_run_cached(&api, &wait, &mut mark, &mut cache)
            .await
            .unwrap();
        assert!(seen3.matched);
    }

    #[test]
    fn parses_http_responses_headers_and_rate_limit_errors() {
        let not_modified = "HTTP/2.0 304 Not Modified\r\nEtag: W/\"abc\"\r\nX-Ratelimit-Remaining: 4999\r\nX-Ratelimit-Reset: 1733500000\r\n\r\n";
        assert_eq!(
            parse_http_response(not_modified).unwrap(),
            Response::NotModified {
                rate_limit: RateLimitInfo {
                    remaining: Some(4999),
                    reset_secs: Some(1_733_500_000),
                }
            }
        );

        let ok = "HTTP/1.1 200 OK\nETag: \"xyz\"\nX-RateLimit-Remaining: 25\n\n[{\"id\":1}]";
        let parsed = parse_http_response(ok).unwrap();
        assert_eq!(
            parsed,
            Response::Ok {
                body: json!([{"id": 1}]),
                etag: Some("\"xyz\"".into()),
                rate_limit: RateLimitInfo {
                    remaining: Some(25),
                    reset_secs: None,
                }
            }
        );

        let plain = parse_http_response("{\"ok\":true}").unwrap();
        assert_eq!(
            plain,
            Response::Ok {
                body: json!({"ok": true}),
                etag: None,
                rate_limit: RateLimitInfo::default(),
            }
        );

        assert!(
            RateLimitInfo {
                remaining: Some(100),
                reset_secs: None,
            }
            .is_low()
        );
        assert!(
            !RateLimitInfo {
                remaining: Some(101),
                reset_secs: None,
            }
            .is_low()
        );

        assert!(is_rate_limit_error(
            "gh: API rate limit exceeded (HTTP 403)"
        ));
        assert!(is_rate_limit_error("gh: HTTP 429: Too Many Requests"));
        assert!(is_rate_limit_error(
            "Automatic GitHub reads: paused until 2026-12-07T00:00:00Z"
        ));
        assert!(!is_rate_limit_error("gh: HTTP 404: Not Found"));
    }
}
