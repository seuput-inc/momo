//! Bot totals on the session host. The dashboard indexes requests by session file;
//! provider journals keep usage with replies or as separate billing deltas. Once
//! we see the first live turn we own that session's figures from its start on.
//! This disjoint boundary also covers compaction, late cost and throwaway workers.
mod journals;

use super::{HOSTS, PageHost, Phase, page};
use crate::agent::types::{BackendId, TokenUsage};
use crate::agentctl::journal::bots::{BotRecord, BotWorker, WorkerOrigin};
use crate::agentctl::journal::items::ItemRecord;
use crate::agentctl::service::{self, desktop::PORT};
use crate::clock::{now_ms, parse_iso};
use momo_base::sys::{local_day, local_instant};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

#[derive(Default, Deserialize)]
struct Sample {
    session: String,
    at: u64,
    duration: u64,
    tokens: u64,
    prompt: u64,
    cached: u64,
    cost: Option<f64>,
}

impl Sample {
    fn bill(&self) -> Option<Totals> {
        let cost = self.cost.filter(|c| c.is_finite() && *c >= 0.);
        (self.tokens > 0 || cost.is_some()).then_some(Totals {
            tokens: self.tokens,
            prompt: self.prompt,
            cached: self.cached,
            cost: cost.unwrap_or_default(),
            cost_known: cost.is_some(),
            missing: u64::from(cost.is_none()),
            provisional: false,
            duration: 0,
        })
    }
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(crate) struct Totals {
    tokens: u64,
    prompt: u64,
    cached: u64,
    cost: f64,
    #[serde(default, rename = "costKnown")]
    cost_known: bool,
    #[serde(default)]
    missing: u64,
    #[serde(skip)]
    provisional: bool,
    duration: u64,
}

impl Totals {
    fn add(&mut self, other: Self) {
        self.tokens = self.tokens.saturating_add(other.tokens);
        self.prompt = self.prompt.saturating_add(other.prompt);
        self.cached = self.cached.saturating_add(other.cached);
        self.cost += other.cost;
        self.missing += other.missing.max(u64::from(
            other.tokens > 0 && !other.cost_known && other.cost == 0.,
        ));
        // Older ledgers map both missing and free usage to zero.
        self.cost_known |= other.cost_known || self.cost > 0.;
        self.duration = self.duration.saturating_add(other.duration);
    }
}

#[derive(Default)]
struct Coverage {
    known: bool,
    missing: bool,
}

impl Coverage {
    // Claude reports the charge separately after the tokens. Resolve coverage
    // only after collecting all of this session's readings for the day.
    fn observe(&mut self, session: Totals) {
        self.known |= session.cost_known;
        self.missing |= session.missing > 0 || (session.tokens > 0 && !session.cost_known);
    }

    fn partial(&self) -> bool {
        self.known && self.missing
    }
}

#[derive(Default)]
struct Day {
    total: Totals,
    workers: Totals,
    chat_cost: Coverage,
    worker_cost: Coverage,
    count: usize,
}

impl Day {
    fn value(self) -> Value {
        let t = self.total;
        json!({"tokens":t.tokens,"cost":t.cost,"durationMs":t.duration,
            "costKnown":t.cost_known,
            "costPartial":t.cost_known && (self.chat_cost.missing || self.worker_cost.missing),
            "chatCostKnown":self.chat_cost.known, "chatCostPartial":self.chat_cost.partial(),
            "workerCostKnown":self.worker_cost.known, "workerCostPartial":self.worker_cost.partial(),
            "cacheHitPercent":(t.prompt>0).then(||100. * t.cached as f64 / t.prompt as f64),
            "workers":self.count,"workerCost":self.workers.cost,"workerTokens":self.workers.tokens})
    }
}

fn midnight(ms: u64) -> Option<u64> {
    let (y, m, d) = local_day((ms / 1000) as i64)?;
    Some(u64::try_from(local_instant(y, m, d, 0, 0)?).ok()? * 1000)
}

#[derive(Clone, Copy)]
struct Days {
    yesterday: u64,
    today: u64,
    now: u64,
}

impl Days {
    fn new(now: u64) -> Option<Self> {
        let today = midnight(now)?;
        Some(Self {
            yesterday: midnight(today.checked_sub(1)?)?,
            today,
            now,
        })
    }

    fn overlap(self, day: u64, start: u64, end: u64) -> u64 {
        let limit = if day == self.today {
            self.now
        } else {
            self.today
        };
        end.min(limit).saturating_sub(day.max(start))
    }
}

type Daily = HashMap<u64, Totals>;

#[derive(Default, Serialize, Deserialize)]
struct Record {
    worker: bool,
    first_live: Option<u64>,
    live: Daily,
    history: Daily,
    #[serde(skip)]
    running: Option<u64>,
    #[serde(skip)]
    pending: Daily,
}

type Records = HashMap<String, Record>;

#[derive(Default, Serialize, Deserialize)]
struct Book {
    bots: HashMap<String, Records>,
    #[serde(skip)]
    tabs: HashMap<String, (String, String)>,
    #[serde(skip)]
    scanned: HashSet<String>,
}

impl Book {
    fn load(path: &Path) -> Self {
        let mut book: Self = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        // A new bill can arrive before the first read upgrades the old ledger.
        for record in book
            .bots
            .values_mut()
            .flat_map(|records| records.values_mut())
        {
            for day in record.live.values_mut() {
                if day.tokens > 0 && !day.cost_known && day.cost == 0. {
                    day.missing = day.missing.max(1);
                }
            }
        }
        book
    }

    fn save(&self, path: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self)
            && let Err(error) = crate::disk::saves::write_kept(path, &bytes, Some(0o600), 0o700)
        {
            eprintln!("bot usage: {}", error.message);
        }
    }

    fn prune(&mut self, days: Days) {
        self.bots.retain(|_, records| {
            records.retain(|_, r| {
                r.live.retain(|day, _| *day >= days.yesterday);
                r.history.retain(|day, _| *day >= days.yesterday);
                r.running.is_some() || !r.live.is_empty() || !r.history.is_empty()
            });
            !records.is_empty()
        });
    }

    fn observe(&mut self, owner: Owner, event: Event, days: Days, bot: String, worker: bool) {
        let records = self.bots.entry(bot.clone()).or_default();
        // The first live turn may start before the provider assigns its durable id.
        if let Some((prior_bot, prior)) = self.tabs.get(&owner.tab)
            && prior_bot == &bot
            && prior != &owner.session
            && let Some(old) = records.remove(prior)
        {
            records.insert(owner.session.clone(), old);
            self.tabs
                .insert(owner.tab.clone(), (bot.clone(), owner.session.clone()));
        }
        let record = records.entry(owner.session.clone()).or_default();
        record.worker = worker;
        record.first_live.get_or_insert(days.now);
        match event {
            Event::Start => {
                if record.running.is_none() {
                    record.pending.clear();
                }
                record.running.get_or_insert(days.now);
                record.live.entry(days.today).or_default();
                self.tabs.insert(owner.tab, (bot, owner.session));
            }
            Event::Bill(usage) => {
                if usage.provisional {
                    record.pending.entry(days.today).or_default().add(usage);
                } else if usage.tokens == 0 && usage.cost_known {
                    // A separate result delta covers the streamed calls in this turn.
                    for (day, pending) in record.pending.drain() {
                        if let Some(live) = record.live.get_mut(&day) {
                            live.cost = (live.cost - pending.cost).max(0.);
                            live.missing = live.missing.saturating_sub(pending.missing);
                            live.cost_known = true;
                        }
                    }
                }
                record.live.entry(days.today).or_default().add(usage);
            }
            Event::End => {
                record.pending.clear();
                self.tabs.remove(&owner.tab);
                if let Some(start) = record.running.take() {
                    for day in [days.yesterday, days.today] {
                        let duration = days.overlap(day, start, days.now);
                        if duration > 0 {
                            record.live.entry(day).or_default().duration += duration;
                        }
                    }
                }
            }
        }
    }
}

fn summary(records: &Records, days: Days, day: u64) -> Value {
    let mut result = Day::default();
    for record in records.values() {
        let running = record
            .running
            .map_or(0, |start| days.overlap(day, start, days.now));
        if running == 0 && !record.live.contains_key(&day) && !record.history.contains_key(&day) {
            continue;
        }
        let mut totals = Totals {
            duration: running,
            ..Default::default()
        };
        for entries in [&record.live, &record.history] {
            if let Some(value) = entries.get(&day) {
                totals.add(*value);
            }
        }
        result.total.add(totals);
        if record.worker {
            result.count += 1;
            result.workers.add(totals);
            result.worker_cost.observe(totals);
        } else {
            result.chat_cost.observe(totals);
        }
    }
    result.value()
}

fn merge(records: &mut Records, mut samples: Vec<Sample>, days: Days, chats: &HashSet<String>) {
    // Journal tool activity and model calls can overlap. Merge intervals within
    // each session, then add independently running workers' execution times.
    samples.sort_unstable_by(|a, b| (&a.session, a.at).cmp(&(&b.session, b.at)));
    let mut replay = HashMap::<(String, u64), Totals>::new();
    let mut prior = String::new();
    let mut end = 0;
    for sample in samples {
        let record = records
            .entry(sample.session.clone())
            .or_insert_with(|| Record {
                worker: !chats.contains(&sample.session),
                ..Default::default()
            });
        let cutoff = record.first_live.unwrap_or(days.now.saturating_add(1));
        let bill = sample.bill();
        let day = if sample.at < days.today {
            days.yesterday
        } else {
            days.today
        };
        if sample.at >= cutoff {
            if let Some(bill) = bill
                && record
                    .live
                    .get(&day)
                    .is_some_and(|live| live.missing > 0 || (!live.cost_known && live.cost == 0.))
            {
                replay.entry((sample.session, day)).or_default().add(bill);
            }
            continue;
        }
        if prior != sample.session {
            prior = sample.session;
            end = 0;
            record.history.clear();
        }
        if sample.at >= days.yesterday
            && let Some(bill) = bill
        {
            record.history.entry(day).or_default().add(bill);
        }
        if sample.duration > 0 {
            let start = sample.at.max(end);
            end = end.max(sample.at.saturating_add(sample.duration).min(cutoff));
            for day in [days.yesterday, days.today] {
                let duration = days.overlap(day, start, end);
                if duration > 0 {
                    record.history.entry(day).or_default().duration += duration;
                }
            }
        }
    }
    // Upgrade live totals too, without counting any call twice or losing
    // duration/removed workers. A truncated journal cannot replace a day.
    for ((session, day), priced) in replay {
        if let Some(live) = records.get_mut(&session).and_then(|r| r.live.get_mut(&day))
            && (live.tokens, live.prompt, live.cached)
                == (priced.tokens, priced.prompt, priced.cached)
            && priced.cost_known
            && priced.cost >= live.cost
        {
            live.cost = priced.cost;
            live.cost_known = true;
            live.missing = priced.missing;
        }
    }
}

// Stock messages and the dashboard store uncached input, and can include
// additional tokens in their own total. Preserve the latter independently.
#[derive(Deserialize)]
struct DashboardRow {
    session: String,
    at: u64,
    duration: u64,
    tokens: u64,
    model: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    cost: Option<f64>,
}

impl From<DashboardRow> for Sample {
    fn from(row: DashboardRow) -> Self {
        let usage = TokenUsage {
            model: row.model,
            input_tokens: row.input_tokens,
            output_tokens: row.output_tokens,
            cache_read_tokens: row.cache_read_tokens,
            cache_write_tokens: row.cache_write_tokens,
            cost_usd: row.cost,
            ..Default::default()
        };
        Self {
            tokens: row.tokens,
            duration: row.duration,
            ..Self::usage(&row.session, row.at, BackendId::Omp, &usage)
        }
    }
}

// Only the existing stats host touches the dashboard database. The page cannot
// supply a file name or SQL. A missing or restarting host leaves saved rows intact.
async fn dashboard(sessions: Vec<String>, days: Days) -> Vec<Sample> {
    let host = {
        let Ok(PageHost::Manager(_, host)) = HOSTS.lock().unwrap().page_host() else {
            return vec![];
        };
        host
    };
    let ready = host.ready.notified();
    let queries = || {
        let mut state = host.state.lock().unwrap();
        if let Phase::Ready(endpoint) = &state.phase {
            return Some(endpoint.queries.clone());
        }
        if state.revive(std::time::Instant::now()) == "scheduled" {
            host.demand.notify_one();
        }
        None
    };
    let sql = "SELECT session_file AS session,timestamp AS at,COALESCE(duration,0) AS duration,
        total_tokens AS tokens,model,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,
        CASE WHEN cost_unpriced = 1 AND cost_total = 0 THEN NULL ELSE cost_total END AS cost FROM messages
        WHERE session_file IN (SELECT value FROM json_each(?1)) AND timestamp>=?2 AND timestamp<?3";
    let line = json!({"botSql":sql,"sessions":sessions,"since":days.yesterday,"until":days.now+1})
        .to_string();
    let (reply, rx) = oneshot::channel();
    let read = async {
        let sender = match queries() {
            Some(sender) => sender,
            None => {
                ready.await;
                queries()?
            }
        };
        sender.send(page::Query { line, reply }).await.ok()?;
        let raw = rx.await.ok()?;
        let rows: Vec<DashboardRow> =
            serde_json::from_slice(raw.get(page::RECORDS.len()..)?).ok()?;
        Some(rows.into_iter().map(Sample::from).collect())
    };
    tokio::time::timeout(Duration::from_secs(2), read)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

// Before daily retention, some retired workers left only a final item token
// count. Its entire lifetime must fit inside one day to attribute it safely.
fn receipt(item: &ItemRecord, session: &str, days: Days) -> Option<(u64, u64)> {
    let closed = item.closed? as u64;
    if closed < days.yesterday || closed > days.now {
        return None;
    }
    let day = if closed >= days.today {
        days.today
    } else {
        days.yesterday
    };
    if parse_iso(&item.created_at)? < day as f64 {
        return None;
    }
    let tokens = item
        .links
        .iter()
        .filter(|l| l.kind == "session" && l.target == session)
        .filter_map(|l| l.total_tokens)
        .max()?;
    Some((day, tokens))
}

pub(crate) struct Owner {
    pub tab: String,
    pub session: String,
    pub bot: Option<String>,
    pub parents: Vec<String>,
    pub parent_bot: Option<String>,
}

// A hand or a passive observation cannot attribute the session's history to this bot.
// Preserve the totals of older registries that predate origin.
fn local_worker_link(worker: &BotWorker) -> bool {
    worker.device.is_none() && matches!(worker.origin, None | Some(WorkerOrigin::Opened))
}

impl Owner {
    fn resolve(&self) -> Option<(String, bool)> {
        let control = service::instance(PORT).ok()?;
        let bots = control.bots();
        if let Some(bot) = self
            .bot
            .as_ref()
            .and_then(|id| bots.all().iter().find(|b| b.id == *id))
            .or_else(|| bots.of_session(&self.session))
        {
            return Some((bot.id.clone(), false));
        }
        if let Some(id) = &self.parent_bot
            && bots.all().iter().any(|bot| bot.id == *id)
        {
            return Some((id.clone(), true));
        }
        for parent in &self.parents {
            if let Some(bot) = bots.of_session(parent) {
                return Some((bot.id.clone(), true));
            }
        }
        bots.all()
            .iter()
            .find(|b| {
                b.workers.iter().any(|w| {
                    local_worker_link(w) && (w.session == self.session || w.session == self.tab)
                })
            })
            .map(|b| (b.id.clone(), true))
    }
}

pub(crate) enum Event {
    Start,
    End,
    Bill(Totals),
}

impl Event {
    pub fn usage(data: &Value) -> Option<Self> {
        let backend: BackendId = serde_json::from_value(data["backend"].clone()).ok()?;
        let usage: TokenUsage = serde_json::from_value(data["event"]["usage"].clone()).ok()?;
        if usage.is_empty() {
            return None;
        }
        let mut bill = Sample::usage("", now_ms(), backend, &usage).bill()?;
        bill.provisional = usage.cost_usd.is_none();
        Some(Self::Bill(bill))
    }
    pub fn message(msg: &Value) -> Option<Self> {
        if msg["role"] != "assistant" {
            return None;
        }
        let u = msg.get("usage")?;
        let usage = TokenUsage {
            model: msg["model"].as_str().map(str::to_owned),
            input_tokens: u["input"].as_u64().unwrap_or(0),
            cache_read_tokens: u["cacheRead"].as_u64().unwrap_or(0),
            cache_write_tokens: u["cacheWrite"].as_u64().unwrap_or(0),
            output_tokens: u["output"].as_u64().unwrap_or(0),
            cost_usd: u["cost"]["total"].as_f64(),
            ..Default::default()
        };
        let at = msg["timestamp"].as_u64().unwrap_or_else(now_ms);
        let mut sample = Sample::usage("", at, BackendId::Omp, &usage);
        sample.tokens = u["totalTokens"].as_u64().unwrap_or(sample.tokens);
        sample.bill().map(Self::Bill)
    }
}

enum Request {
    Record(Owner, Event, u64),
    Read(Owner, oneshot::Sender<Value>),
}

pub(crate) struct Ledger(mpsc::UnboundedSender<Request>);

impl Ledger {
    pub fn open(profile: PathBuf) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel();
        // Ordered off the hub, including file reads and atomic replacements.
        tokio::spawn(async move {
            let path = profile.join("bot-usage.json");
            let file = path.clone();
            let Ok(mut book) = tokio::task::spawn_blocking(move || Book::load(&file)).await else {
                return;
            };
            while let Some(request) = rx.recv().await {
                let now = match &request {
                    Request::Record(_, _, at) => *at,
                    _ => now_ms(),
                };
                let Some(days) = Days::new(now) else { continue };
                book.prune(days);
                match request {
                    Request::Record(owner, event, _) => {
                        let existing = book.tabs.get(&owner.tab);
                        if matches!(event, Event::End) && existing.is_none() {
                            continue;
                        }
                        let Some((bot, worker)) = existing
                            .and_then(|(id, session)| {
                                Some((id.clone(), book.bots.get(id)?.get(session)?.worker))
                            })
                            .or_else(|| owner.resolve())
                        else {
                            continue;
                        };
                        book.observe(owner, event, days, bot, worker);
                    }
                    Request::Read(owner, reply) => {
                        if let Some(result) = book.read(&profile, owner, days).await {
                            let _ = reply.send(result);
                        } else {
                            continue;
                        }
                    }
                }
                let file = path.clone();
                let Ok(saved) = tokio::task::spawn_blocking(move || {
                    book.save(&file);
                    book
                })
                .await
                else {
                    return;
                };
                book = saved;
            }
        });
        Self(tx)
    }
    pub fn record(&self, owner: Owner, event: Event) {
        let _ = self.0.send(Request::Record(owner, event, now_ms()));
    }
    pub fn read(&self, owner: Owner) -> oneshot::Receiver<Value> {
        let (tx, rx) = oneshot::channel();
        let _ = self.0.send(Request::Read(owner, tx));
        rx
    }
}

impl Book {
    async fn read(&mut self, profile: &Path, owner: Owner, days: Days) -> Option<Value> {
        let (id, false) = owner.resolve()? else {
            return None;
        };
        let control = service::instance(PORT).ok()?;
        let bot: BotRecord = control.bots().find(&id)?.clone();
        let mut chats: HashSet<_> = bot.sessions.into_iter().chain(bot.home).collect();
        chats.insert(owner.session);
        let mut sessions = HashSet::new();
        let mut receipts = HashMap::new();
        for (session, item) in control.items().local_worker_sessions(&id) {
            if let Some((day, tokens)) = receipt(item, &session, days) {
                let total = receipts.entry((session.clone(), day)).or_insert(0);
                *total = (*total).max(tokens);
            }
            sessions.insert(session);
        }
        sessions.extend(
            bot.workers
                .into_iter()
                .filter(local_worker_link)
                .map(|w| w.session),
        );
        sessions.extend(chats.iter().cloned());
        let records = self.bots.entry(id).or_default();
        sessions.extend(records.keys().cloned());
        let (files, native): (Vec<_>, Vec<_>) = sessions
            .into_iter()
            .partition(|s| Path::new(s).is_absolute());
        let profile = profile.to_owned();
        let new: HashSet<_> = native
            .into_iter()
            .filter(|s| self.scanned.insert(s.clone()))
            .collect();
        let (mut samples, stored) = tokio::join!(
            async {
                if files.is_empty() {
                    vec![]
                } else {
                    dashboard(files, days).await
                }
            },
            tokio::task::spawn_blocking(move || journals::read(
                &profile,
                &new,
                days.yesterday,
                days.now + 1
            ))
        );
        samples.extend(stored.ok()?);
        merge(records, samples, days, &chats);
        for ((session, day), tokens) in receipts {
            let record = records.entry(session).or_insert_with(|| Record {
                worker: true,
                ..Default::default()
            });
            if record.worker && record.live.is_empty() && record.history.is_empty() {
                record.history.entry(day).or_default().tokens = tokens;
            }
        }
        Some(
            json!({"today":summary(records,days,days.today),"yesterday":summary(records,days,days.yesterday)}),
        )
    }
}

#[cfg(test)]
mod tests;
