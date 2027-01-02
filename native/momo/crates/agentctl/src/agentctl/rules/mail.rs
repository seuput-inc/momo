//! Sessions tell each other things (the mailbox): an opened session reports to the session that opened it
//! (`momo_report`), and siblings of one opener can write to each other (`mail.ts`). A report lands in the receiver's
//! session as one `momo.mail` custom message, delivered as stock's `aside`; progress from one sender is coalesced,
//! the latest wins; a report from a superseded dispatch is dropped; each report id is delivered once.
//!
//! Seams: `Mailbox::new(deliver)` takes the delivery into the receiver's session as one async closure (`Deliver`), and
//! the coalescing wait runs on `tokio::time` (the TypeScript's injected `setTimer`/`clearTimer`): a test pauses tokio's
//! clock, and `Mailbox::with_coalesce` shortens the 2 s window. The TypeScript's unused `now` dependency is gone.
//! `post` and the timers need a tokio runtime. A timer is a task that sleeps, then flushes if it is still the current
//! one for its sender and receiver (a generation number, so a replaced timer wakes and does nothing; a flush already
//! delivering is never cancelled, as in the TypeScript).

use crate::relock::Relock;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use self::MailKind::{Blocked, Done, Note, Progress, Question, Review};

use crate::agentctl::journal::attachments::AttachedSet;
use crate::agentctl::journal::js_number;

/// The custom message type stock journals a report under (`agent-control-contracts.ts`).
pub use crate::agent::stock_tail::MAIL_CUSTOM_TYPE;

/// Progress from one sender to one receiver within this window is delivered once, the latest text.
pub const MAIL_COALESCE_MS: u64 = 2_000;
/// A coalesced progress report whose delivery failed is tried this many more times.
pub const MAIL_PROGRESS_RETRIES: u32 = 3;
pub(crate) const REPORT_CONFLICT: &str = "This report id already names another report";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MailKind {
    Progress,
    Done,
    Blocked,
    Question,
    Review,
    Note,
}

/// `MAIL_KINDS`, in the TypeScript's order.
pub const MAIL_KINDS: [MailKind; 6] = [Progress, Done, Blocked, Question, Review, Note];

impl MailKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Progress => "progress",
            Done => "done",
            Blocked => "blocked",
            Question => "question",
            Review => "review",
            Note => "note",
        }
    }

    pub fn parse(text: &str) -> Option<MailKind> {
        MAIL_KINDS.into_iter().find(|kind| kind.as_str() == text)
    }

    fn label(self) -> &'static str {
        match self {
            Review => "needs review",
            other => other.as_str(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailCheck {
    pub command: String,
    pub passed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mail {
    /// Unique per report (idempotency of a retried tool call).
    pub id: String,
    pub from: String,
    pub from_title: String,
    pub to: String,
    pub kind: MailKind,
    pub text: String,
    /// Sender-only fingerprint of an explicit done call, before Momo adds git and pace.
    #[serde(skip)]
    pub(crate) report_key: Option<String>,
    /// The durable destination of a worker event. Never sourced from tool arguments or exposed by mail_details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_origin: Option<crate::agentctl::journal::rooms::GroupOrigin>,
    pub files: Option<Vec<String>>,
    pub checks: Option<Vec<MailCheck>>,
    /// The dispatch the sender worked on (the opener's message it answers).
    pub dispatch: Option<String>,
    /// Progress reports this one stands for (coalesced).
    pub merged: Option<u64>,
    /// The child's own question card (an extension UI request id) this mail announces.
    pub card: Option<String>,
    /// What the receiver is asked to do with it, in place of the kind's own line (a wake's prompt).
    pub instruction: Option<String>,
    /// What it carries besides text: pictures sent inline (by reference, bytes in the attachment store), files landed.
    pub attachments: Option<AttachedSet>,
    /// The sending bot's stable id; `from_title` holds its name when it sent the message.
    pub from_bot: Option<String>,
    /// The sender said so in the words it wrote (`Result: ok`), before Momo added git and pace. Only then can a waiting
    /// report share its receiver's turn with others.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub finished: bool,
    pub at: f64,
}

impl Mail {
    /// The same envelope identifies a scheduled wake on delivery and journal replay.
    pub(crate) fn wake(run: &str, title: &str, to: &str, text: &str, at: f64) -> Self {
        let mut mail = Self::new(&format!("wake-{run}"), "momo", title, to, Note, text, at);
        mail.instruction =
            Some("One of your routines started this turn: act on it now.".to_owned());
        mail
    }

    /// A report with only what every report has; the rest is set by field.
    pub fn new(
        id: &str,
        from: &str,
        from_title: &str,
        to: &str,
        kind: MailKind,
        text: &str,
        at: f64,
    ) -> Mail {
        Mail {
            id: id.to_owned(),
            from: from.to_owned(),
            from_title: from_title.to_owned(),
            to: to.to_owned(),
            kind,
            text: text.to_owned(),
            report_key: None,
            group_origin: None,
            files: None,
            checks: None,
            dispatch: None,
            merged: None,
            card: None,
            instruction: None,
            attachments: None,
            from_bot: None,
            finished: false,
            at,
        }
    }
}

/// How stock delivers a report: `aside` is `deliverAs: "aside"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailDelivery {
    pub trigger_turn: bool,
    pub aside: bool,
}

impl MailDelivery {
    /// `{ triggerTurn, deliverAs? }`, keys in that order.
    pub fn to_json(self) -> Value {
        let mut map = Map::new();
        map.insert("triggerTurn".into(), self.trigger_turn.into());
        if self.aside {
            map.insert("deliverAs".into(), "aside".into());
        }
        Value::Object(map)
    }
}

/// How stock delivers a report of this kind (a no-turn one becomes an `aside` in the receiver's bridge while a turn
/// runs).
pub fn delivery_for(kind: MailKind) -> MailDelivery {
    match kind {
        Question | Blocked | Done | Review => MailDelivery {
            trigger_turn: true,
            aside: true,
        },
        Progress | Note => MailDelivery {
            trigger_turn: false,
            aside: false,
        },
    }
}

/// A report's own text never opens or closes its wrapper (a forged sender, or words read as outside the report).
pub(crate) fn in_mail(value: &str) -> String {
    value
        .replace("<momo-mail", "<\u{200b}momo-mail")
        .replace("</momo-mail", "</\u{200b}momo-mail")
}

/// What the receiving model reads (the transcript draws `mail_details` instead).
pub fn mail_text(mail: &Mail) -> String {
    let title = mail
        .from_title
        .replace('"', "'")
        .replace('<', "‹")
        .replace('>', "›");
    let dispatch = match mail.dispatch.as_deref() {
        Some(dispatch) if !dispatch.is_empty() => format!(" dispatch=\"{dispatch}\""),
        _ => String::new(),
    };
    let mut lines = vec![
        format!(
            "<momo-mail from=\"{}\" title=\"{title}\" kind=\"{}\"{dispatch}>",
            mail.from,
            mail.kind.as_str()
        ),
        in_mail(&mail.text),
    ];
    if let Some(files) = mail.files.as_ref().filter(|files| !files.is_empty()) {
        lines.push(in_mail(&format!("changed files: {}", files.join(", "))));
    }
    for line in mail
        .attachments
        .iter()
        .flat_map(AttachedSet::attached_lines)
    {
        lines.push(in_mail(&line));
    }
    if let Some(checks) = mail.checks.as_ref().filter(|checks| !checks.is_empty()) {
        let listed: Vec<String> = checks
            .iter()
            .map(|check| {
                format!(
                    "{} {}",
                    check.command,
                    if check.passed { "passed" } else { "FAILED" }
                )
            })
            .collect();
        lines.push(in_mail(&format!("checks: {}", listed.join("; "))));
    }
    if let Some(merged) = mail.merged.filter(|merged| *merged != 0) {
        lines.push(format!("(latest of {} progress reports)", merged + 1));
    }
    lines.push("</momo-mail>".to_owned());
    let from = &mail.from;
    if let Some(instruction) = mail.instruction.as_deref().filter(|text| !text.is_empty()) {
        lines.push(instruction.to_owned());
    } else if let Some(card) = mail.card.as_deref().filter(|card| !card.is_empty()) {
        lines.push(format!("Session {from} shows this question card and waits (request {card}). When the answer is yours to give within its task, answer it with momo_session_answer (the field named above); when only the user can decide, tell the user. Never guess an approval."));
    } else if matches!(mail.kind, Question | Blocked) {
        lines.push(format!("Session {from} waits on you. Answer it with momo_session_send, or ask the user when only they can decide; never guess an approval."));
    } else if matches!(mail.kind, Done | Review) {
        lines.push("Judge it against the acceptance you gave (momo_compare, momo_session_read), then merge or reply.".to_owned());
    }
    lines.join("\n")
}

/// The quiet transcript line's data.
pub fn mail_details(mail: &Mail) -> Value {
    let mut map = Map::new();
    map.insert("id".into(), mail.id.clone().into());
    map.insert("from".into(), mail.from.clone().into());
    map.insert("fromTitle".into(), mail.from_title.clone().into());
    map.insert("kind".into(), mail.kind.as_str().into());
    map.insert("label".into(), mail.kind.label().into());
    map.insert("text".into(), mail.text.clone().into());
    if let Some(files) = mail.files.as_ref().filter(|files| !files.is_empty()) {
        map.insert("files".into(), files.clone().into());
    }
    if let Some(checks) = mail.checks.as_ref().filter(|checks| !checks.is_empty()) {
        let listed = checks
            .iter()
            .map(|check| {
                let mut one = Map::new();
                one.insert("command".into(), check.command.clone().into());
                one.insert("passed".into(), check.passed.into());
                Value::Object(one)
            })
            .collect();
        map.insert("checks".into(), Value::Array(listed));
    }
    if let Some(dispatch) = mail
        .dispatch
        .as_ref()
        .filter(|dispatch| !dispatch.is_empty())
    {
        map.insert("dispatch".into(), dispatch.clone().into());
    }
    if mail.finished {
        map.insert("result".into(), "ok".into());
    }
    if let Some(bot) = &mail.from_bot {
        map.insert("fromBot".into(), bot.clone().into());
    }
    if let Some(merged) = mail.merged.filter(|merged| *merged != 0) {
        map.insert("merged".into(), js_number(merged as f64));
    }
    if let Some(attached) = &mail.attachments {
        let mut listed = Vec::new();
        for image in &attached.images {
            let mut one = Map::new();
            one.insert("name".into(), image.name.clone().into());
            one.insert("kind".into(), "image".into());
            listed.push(Value::Object(one));
        }
        for file in &attached.files {
            let mut one = Map::new();
            one.insert("name".into(), file.file.name.clone().into());
            one.insert("kind".into(), "file".into());
            one.insert("path".into(), file.path.clone().into());
            listed.push(Value::Object(one));
        }
        map.insert("attachments".into(), Value::Array(listed));
    }
    Value::Object(map)
}

/// A delivery into the receiver's session: resolves when it was taken (true when the receiver already held that id,
/// as its journal says after a relaunch emptied this mailbox's memory), or says why not.
pub type DeliverFuture = Pin<Box<dyn Future<Output = Result<bool, DeliveryFailure>> + Send>>;

/// An accepted outbox entry still needs its retry state when the receiver is offline.
#[derive(Debug)]
pub struct DeliveryFailure<E = String> {
    pub error: E,
    pub kept: bool,
}

impl<E> From<E> for DeliveryFailure<E> {
    fn from(error: E) -> Self {
        Self { error, kept: false }
    }
}

/// Deliver one mail into its receiver's session.
pub type Deliver = Arc<dyn Fn(Mail) -> DeliverFuture + Send + Sync>;

/// A sender's last report to one receiver, and whether its question still waits on that receiver.
#[derive(Debug, Clone, PartialEq)]
pub struct MailState {
    pub last: Mail,
    /// The pool stamp of the turn that asked, committed with the mail.
    pub busy_since: Option<f64>,
    /// A question or blocked report this receiver has not answered (sent the sender new work) since.
    pub waiting: bool,
}

/// What a post answers the sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Posted {
    Delivered,
    Queued,
    Duplicate,
    Stale,
}

impl Posted {
    pub fn as_str(self) -> &'static str {
        match self {
            Posted::Delivered => "delivered",
            Posted::Queued => "queued",
            Posted::Duplicate => "duplicate",
            Posted::Stale => "stale",
        }
    }
}

struct Waiting {
    mail: Mail,
    generation: u64,
}

#[derive(Default, Clone, Copy)]
struct Dispatch {
    issued: u64,
    received: u64,
}

/// A later note replaces the displayed report, but cannot free its id. Keep
/// the original tab and a fingerprint, never another copy of the attachments.
struct DoneStamp {
    tab: String,
    key: String,
    dispatch: Option<String>,
}

impl DoneStamp {
    fn of(mail: &Mail) -> Self {
        Self {
            tab: mail.from.clone(),
            key: mail.report_key.clone().unwrap_or_else(|| {
                crate::sha256_hex(
                    &serde_json::to_vec(&(
                        &mail.to,
                        &mail.text,
                        &mail.files,
                        &mail.checks,
                        mail.attachments.as_ref().map(AttachedSet::identity),
                    ))
                    .expect("JSON report"),
                )
            }),
            dispatch: mail.dispatch.clone(),
        }
    }

    fn matches(&self, mail: &Mail, former_ids: &[String]) -> bool {
        mail.kind == Done
            && (self.tab == mail.from || former_ids.contains(&self.tab))
            && self.dispatch == mail.dispatch
            && self.key == Self::of(mail).key
    }
}

#[derive(Default)]
struct Tables {
    /// Workers successfully opened without a first message in this launch.
    unassigned: HashSet<String>,
    /// Only a dispatch the receiver has taken fences its earlier reports. The
    /// highest issued number can be ahead while asides wait at a turn boundary.
    dispatch: HashMap<String, Dispatch>,
    /// Keyed `from>to`: a question to a sibling waits on the sibling, never on the opener's board.
    state: HashMap<String, MailState>,
    seen: HashMap<String, Option<DoneStamp>>,
    /// A late completion must not replace a newer report or revive a forgotten tab.
    posting: HashMap<u64, String>,
    pending: HashMap<String, Waiting>,
    generations: u64,
}

struct Inner {
    deliver: Deliver,
    coalesce: Duration,
    tables: Mutex<Tables>,
}

impl Inner {
    fn tables(&self) -> std::sync::MutexGuard<'_, Tables> {
        self.tables.relock()
    }
}

/// Per sender: the dispatch it currently works on, and per receiver its last report and whether a question waits on
/// that receiver. Coalesces progress, drops a report from a superseded dispatch, delivers each report id once.
#[derive(Clone)]
pub struct Mailbox {
    inner: Arc<Inner>,
}

/// Wait out the coalescing window, then deliver the pending report if it is still this timer's.
fn arm(inner: Arc<Inner>, key: String, generation: u64, attempt: u32) {
    tokio::spawn(async move {
        tokio::time::sleep(inner.coalesce).await;
        let next = {
            let mut tables = inner.tables();
            match tables.pending.get(&key) {
                Some(waiting) if waiting.generation == generation => {}
                _ => return,
            }
            tables.pending.remove(&key).map(|waiting| waiting.mail)
        };
        let Some(next) = next else { return };
        let delivered = (inner.deliver)(next.clone()).await;
        let mut tables = inner.tables();
        match delivered {
            Ok(_) => {
                tables.seen.entry(next.id).or_insert(None);
            }
            Err(_) => {
                // One failed delivery is retried a few times, unless newer progress replaced it meanwhile.
                if attempt >= MAIL_PROGRESS_RETRIES || tables.pending.contains_key(&key) {
                    return;
                }
                tables.generations += 1;
                let generation = tables.generations;
                tables.pending.insert(
                    key.clone(),
                    Waiting {
                        mail: next,
                        generation,
                    },
                );
                drop(tables);
                arm(inner.clone(), key, generation, attempt + 1);
            }
        }
    });
}

impl Mailbox {
    pub fn new(deliver: Deliver) -> Mailbox {
        Mailbox::with_coalesce(deliver, Duration::from_millis(MAIL_COALESCE_MS))
    }

    pub fn with_coalesce(deliver: Deliver, coalesce: Duration) -> Mailbox {
        Mailbox {
            inner: Arc::new(Inner {
                deliver,
                coalesce,
                tables: Mutex::new(Tables::default()),
            }),
        }
    }

    /// The opener gave `child` new work: a new dispatch id, and its waiting question counts as answered.
    #[cfg(any(test, feature = "test-support"))]
    pub fn dispatch(&self, child: &str) -> String {
        let mut tables = self.inner.tables();
        tables.unassigned.remove(child);
        let cursor = tables.dispatch.entry(child.to_owned()).or_default();
        cursor.issued += 1;
        cursor.received = cursor.issued;
        let n = cursor.issued;
        let prefix = format!("{child}>");
        for (key, state) in tables.state.iter_mut() {
            if key.starts_with(&prefix) {
                state.waiting = false;
            }
        }
        format!("d{n}")
    }

    pub fn current(&self, child: &str) -> Option<String> {
        self.inner
            .tables()
            .dispatch
            .get(child)
            .map(|cursor| format!("d{}", cursor.issued))
    }

    /// Whether this launch knows `child`'s dispatch (else main reads it back from the child's journal).
    pub fn knows(&self, child: &str) -> bool {
        self.inner.tables().dispatch.contains_key(child)
    }

    pub fn opened_without_work(&self, child: &str) {
        let mut tables = self.inner.tables();
        if !tables.dispatch.contains_key(child) {
            tables.unassigned.insert(child.to_owned());
        }
    }

    /// A known empty worker, or one whose opener received its current terminal report (including an unnumbered goal).
    pub fn dispatch_finished(&self, child: &str, opener: &str) -> bool {
        let tables = self.inner.tables();
        let Some(state) = tables.state.get(&format!("{child}>{opener}")) else {
            return tables.unassigned.contains(child);
        };
        matches!(state.last.kind, Done | Review)
            && state.last.dispatch
                == tables
                    .dispatch
                    .get(child)
                    .map(|cursor| format!("d{}", cursor.issued))
            && tables.seen.contains_key(&state.last.id)
    }

    pub fn next(&self, child: &str, owed: i64) -> Result<i64, String> {
        let issued = self
            .inner
            .tables()
            .dispatch
            .get(child)
            .map_or(0, |cursor| cursor.issued);
        i64::try_from(issued)
            .ok()
            .and_then(|n| n.max(owed).checked_add(1))
            .ok_or_else(|| "Session dispatch number exhausted.".to_owned())
    }

    /// The outbox owns this number. The reader may still be working on the previous one.
    pub fn issue(&self, child: &str, n: u64) {
        let mut tables = self.inner.tables();
        tables.unassigned.remove(child);
        let cursor = tables.dispatch.entry(child.to_owned()).or_default();
        cursor.issued = cursor.issued.max(n);
    }

    pub fn awaiting_receipt(&self, child: &str) -> bool {
        let tables = self.inner.tables();
        tables
            .dispatch
            .get(child)
            .is_some_and(|d| d.issued > d.received)
    }

    /// The receiver's journal is durable evidence, even after a relaunch.
    pub fn seed(&self, child: &str, n: u64) {
        if n == 0 {
            return;
        }
        let mut tables = self.inner.tables();
        tables.unassigned.remove(child);
        let cursor = tables.dispatch.entry(child.to_owned()).or_default();
        cursor.issued = cursor.issued.max(n);
        cursor.received = cursor.received.max(n);
    }

    /// Compare and clear in one critical section. A fast worker may have
    /// already raised a different question before the send RPC answered.
    pub fn answer_if(
        &self,
        child: &str,
        opener: &str,
        applies: impl FnOnce(&MailState) -> bool,
    ) -> bool {
        let mut tables = self.inner.tables();
        if let Some(mail) = tables.state.get_mut(&format!("{child}>{opener}"))
            && mail.waiting
            && applies(mail)
        {
            mail.waiting = false;
            return true;
        }
        false
    }

    /// `child`'s last report to `receiver`.
    pub fn state(&self, child: &str, receiver: &str) -> Option<MailState> {
        self.inner
            .tables()
            .state
            .get(&format!("{child}>{receiver}"))
            .cloned()
    }

    /// Accept a report; resolves with what the sender is told. A repeated id is a no-op; a report naming an older
    /// dispatch than the sender's current one is ignored. A failed delivery of a non-progress report is the error.
    pub async fn post(&self, mail: Mail) -> Result<Posted, String> {
        self.post_during(mail, None).await
    }

    pub async fn post_during(&self, mail: Mail, busy_since: Option<f64>) -> Result<Posted, String> {
        self.post_report(mail, busy_since, &[]).await
    }

    pub(crate) async fn post_report(
        &self,
        mail: Mail,
        busy_since: Option<f64>,
        former_ids: &[String],
    ) -> Result<Posted, String> {
        let inner = &self.inner;
        let key = format!("{}>{}", mail.from, mail.to);
        let mut stamped = mail;
        let generation;
        {
            let mut tables = inner.tables();
            if let Some(None) = tables.seen.get(&stamped.id) {
                if stamped.kind == Done {
                    return Err(REPORT_CONFLICT.into());
                }
                return Ok(Posted::Duplicate);
            }
            let cursor = tables.dispatch.get(&stamped.from).copied();
            if let Some(Dispatch { issued, received }) = cursor {
                if let Some(sent) = stamped.dispatch.as_deref().filter(|d| !d.is_empty()) {
                    let Some(n) = sent.strip_prefix('d').and_then(|n| n.parse::<u64>().ok()) else {
                        return Ok(Posted::Stale);
                    };
                    if n < received.max(1) || n > issued || sent != format!("d{n}") {
                        return Ok(Posted::Stale);
                    }
                } else {
                    // Even before the first journal read, a sole d1 is unambiguous.
                    stamped.dispatch =
                        (received > 0 || issued == 1).then(|| format!("d{}", received.max(1)));
                }
            }
            if let Some(Some(original)) = tables.seen.get(&stamped.id) {
                if !original.matches(&stamped, former_ids) {
                    return Err(REPORT_CONFLICT.into());
                }
                if original.tab != stamped.from {
                    tables.state.entry(key).or_insert(MailState {
                        last: stamped,
                        busy_since,
                        waiting: false,
                    });
                }
                return Ok(Posted::Duplicate);
            }
            if let Some(previous) = tables.state.get(&key).map(|state| &state.last)
                && previous.kind == Done
                && previous.id == stamped.id
                && !DoneStamp::of(previous).matches(&stamped, former_ids)
            {
                return Err(REPORT_CONFLICT.into());
            }
            tables.generations += 1;
            generation = tables.generations;
            if stamped.kind == Progress {
                tables.posting.retain(|_, pair| pair != &key);
                tables.state.insert(
                    key.clone(),
                    MailState {
                        last: stamped.clone(),
                        busy_since,
                        waiting: false,
                    },
                );
                if let Some(previous) = tables.pending.get(&key) {
                    stamped.merged = Some(previous.mail.merged.unwrap_or(0) + 1);
                }
                tables.pending.insert(
                    key.clone(),
                    Waiting {
                        mail: stamped,
                        generation,
                    },
                );
                drop(tables);
                arm(inner.clone(), key, generation, 0);
                return Ok(Posted::Queued);
            }
            // Reserve the order, without exposing an unvalidated report as last.
            tables.posting.insert(generation, key.clone());
        }
        let result = (inner.deliver)(stamped.clone()).await;
        let mut tables = inner.tables();
        let current = tables.posting.remove(&generation).is_some();
        let outcome = match result {
            Err(failure) if !failure.kept => return Err(failure.error),
            Err(failure) => Err(failure.error),
            Ok(held) => {
                tables
                    .seen
                    .entry(stamped.id.clone())
                    .or_insert_with(|| (stamped.kind == Done).then(|| DoneStamp::of(&stamped)));
                Ok(if held {
                    Posted::Duplicate
                } else {
                    Posted::Delivered
                })
            }
        };
        if current {
            tables
                .posting
                .retain(|g, pair| *g > generation || pair != &key);
            tables.pending.remove(&key);
            // A question for the previous dispatch cannot reopen a wait after
            // its answer has already been queued.
            let waiting = matches!(stamped.kind, Question | Blocked)
                && tables
                    .dispatch
                    .get(&stamped.from)
                    .is_none_or(|d| stamped.dispatch == Some(format!("d{}", d.issued)));
            tables.state.insert(
                key,
                MailState {
                    last: stamped,
                    busy_since,
                    waiting,
                },
            );
        }
        outcome
    }

    /// A failed post left its dispatch in state. A later outbox delivery can
    /// finish only that exact report, never a newer dispatch or an id collision.
    pub(crate) fn received_done(
        &self,
        receiver: &str,
        sender: &str,
        held: &crate::agentctl::journal::mail_outbox::OutboxMail,
        source: Option<&str>,
        report: Option<&str>,
    ) -> bool {
        let Some(from) = held.details["from"].as_str() else {
            return false;
        };
        let mut tables = self.inner.tables();
        if tables.seen.contains_key(&held.id) {
            return false;
        }
        let Some(state) = tables.state.get(&format!("{sender}>{receiver}")) else {
            return false;
        };
        let last = &state.last;
        if last.kind != Done
            || last.id != held.id
            || held.delivery != delivery_for(Done)
            || !report.map_or_else(
                || {
                    held.matches_done(
                        source,
                        &mail_text(last),
                        &mail_details(last),
                        last.attachments.as_ref(),
                    )
                },
                |expected| {
                    last.dispatch.as_deref() == held.details["dispatch"].as_str()
                        && last
                            .report_key
                            .as_ref()
                            .is_some_and(|key| held.scoped_report(from, key) == expected)
                },
            )
        {
            return false;
        }
        let stamp = DoneStamp::of(last);
        tables.seen.insert(held.id.clone(), Some(stamp));
        true
    }

    /// A closed session leaves nothing behind.
    pub fn forget(&self, tab: &str) {
        let mut tables = self.inner.tables();
        tables.dispatch.remove(tab);
        tables.unassigned.remove(tab);
        let from = format!("{tab}>");
        let to = format!(">{tab}");
        let names = |key: &String| key.starts_with(&from) || key.ends_with(&to);
        tables.state.retain(|key, _| !names(key));
        tables.pending.retain(|key, _| !names(key));
        tables.posting.retain(|_, key| !names(key));
    }
}
