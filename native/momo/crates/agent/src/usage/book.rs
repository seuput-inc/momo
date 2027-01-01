//! The usage book of one `<userData>`: the last reading of every measured account, the accounts whose last read
//! failed, and a bounded history of window shares (`usage-book.json`, written through `write_kept`). The overview joins
//! it with the account registry, so only accounts the person registered and left enabled are shown, and a reading of an
//! account that is gone is dropped (Account-First, #58).

use crate::relock::{Relock, RelockRw};
use crate::server::Fault;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::model::{
    Reading, SortKey, SortOrder, UsageEntry, UsageHistory, UsageOverview, UsageSample, UsageSort,
    UsageSource, UsageState, UsageWindow, WindowKind, WindowStatus,
};
use crate::accounts::{AccountRuntimeKind, AccountStatus, RegisteredAccount};

pub const BOOK_FILE: &str = "usage-book.json";
/// History older than this goes.
pub const HISTORY_KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// At most this many samples, the oldest going first.
pub const HISTORY_CAP: usize = 4000;
/// A share that moved less than this since the window's last sample is not a new sample...
const SAMPLE_STEP: f64 = 0.005;
/// ...unless this long has passed since it.
const SAMPLE_EVERY_MS: u64 = 15 * 60 * 1000;
/// A fixed window from the first change. A continuous stream still gets periodic saves.
const SAVE_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    account_id: String,
    reading: Reading,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Failure {
    message: String,
    auth: bool,
    at_ms: u64,
}

/// Before #898 the book stored only a deadline. Keep those books readable:
/// a new measured report, never the persisted reading alone, can retire that hold.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum Cooldown {
    Legacy(u64),
    Rejected {
        until: u64,
        blocked_at_ms: u64,
        key: Option<String>,
        model: Option<String>,
    },
}

impl Cooldown {
    fn blocked_at(&self) -> u64 {
        match self {
            Self::Legacy(_) => 0,
            Self::Rejected { blocked_at_ms, .. } => *blocked_at_ms,
        }
    }

    fn until(&self) -> u64 {
        match self {
            Self::Legacy(end) | Self::Rejected { until: end, .. } => *end,
        }
    }

    /// Return false when a later live reading proves the route usable. A low,
    /// unchanged response just after a rejection can still be a provider cache hit.
    fn reconcile(&mut self, update: &Update, pool: Option<&str>) -> bool {
        let blocked = self.blocked_at();
        let (until, model) = match self {
            Self::Legacy(end) => (end, None),
            Self::Rejected {
                until, key, model, ..
            } => {
                if key.as_deref().is_some_and(|key| key != update.key) {
                    return true;
                }
                (until, model.as_deref())
            }
        };
        let at = update.reading.fetched_at_ms;
        if at <= blocked || update.previous.is_some_and(|old| old.fetched_at_ms >= at) {
            return true;
        }
        let applies = |w: &UsageWindow| {
            super::rotation::applies_to(w, pool, model)
                || (model.is_none() && w.kind == WindowKind::Model)
        };
        let mut reset = 0;
        let mut measured = false;
        let mut recovered = false;
        for w in update.reading.windows.iter().filter(|w| applies(w)) {
            if w.resets_at_ms.is_some_and(|end| end <= at) {
                continue;
            }
            if w.exhausted() {
                let Some(end) = w.resets_at_ms else {
                    return true;
                };
                reset = reset.max(end);
            } else if w.used.is_none() {
                return true;
            }
            if update.only_window.is_some_and(|id| id != w.id) {
                continue;
            }
            measured = true;
            let old = update
                .previous
                .and_then(|r| r.windows.iter().find(|v| v.id == w.id));
            if let Some(old) = old {
                let room_restored = old.used.zip(w.used).is_some_and(|(before, after)| {
                    old.resets_at_ms == Some(*until)
                        && super::rotation::hot_window(w.kind, before)
                        && !super::rotation::hot_window(w.kind, after)
                });
                recovered |= old.exhausted()
                    || room_restored
                    || (old.resets_at_ms == Some(*until) && w.resets_at_ms > old.resets_at_ms);
            }
        }
        if !measured {
            return true;
        }
        if reset > 0 {
            *until = reset;
            return true;
        }
        // Absent an observed reset, give a fresh full read the same safety
        // interval as an explicit rejection without a provider reset hint.
        !recovered
            && (update.only_window.is_some()
                || at.saturating_sub(blocked) < super::rotation::DEFAULT_COOLDOWN_MS)
    }
}

struct Update<'a> {
    key: &'a str,
    reading: &'a Reading,
    previous: Option<&'a Reading>,
    only_window: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BookDoc {
    #[serde(default)]
    readings: BTreeMap<String, Stored>,
    #[serde(default)]
    cooldowns: BTreeMap<String, BTreeMap<String, Cooldown>>,
    #[serde(default)]
    failures: BTreeMap<String, Failure>,
    #[serde(default)]
    samples: Vec<UsageSample>,
    /// Last-assigned Unix ms per `account_id` for `even` (LRU) rotation across spawns/switches.
    #[serde(default)]
    assignments: BTreeMap<String, u64>,
}

/// A provider-wide hold or one Antigravity pool. Unrelated providers stay untouched.
fn scope_pool<'a>(scope: &'a str, reading: &Reading) -> Option<Option<&'a str>> {
    if scope == reading.provider {
        Some(None)
    } else if reading.source == UsageSource::AntigravityCli {
        scope.strip_prefix("antigravity:").map(Some)
    } else {
        None
    }
}

impl BookDoc {
    fn active_cooldowns(&self, now_ms: u64) -> BTreeMap<String, BTreeMap<String, u64>> {
        self.cooldowns
            .iter()
            .filter_map(|(acct, scopes)| {
                let live: BTreeMap<_, _> = scopes
                    .iter()
                    .filter(|(_, hold)| hold.until() > now_ms)
                    .map(|(key, hold)| (key.clone(), hold.until()))
                    .collect();
                (!live.is_empty()).then(|| (acct.clone(), live))
            })
            .collect()
    }

    fn store_reading(
        &mut self,
        account: &str,
        key: String,
        mut reading: Reading,
        only_window: Option<&str>,
        now: u64,
    ) {
        let previous = self.readings.get(&key).map(|s| &s.reading);
        let at = reading.fetched_at_ms;
        if at > 0 && previous.is_some_and(|old| old.fetched_at_ms > at) {
            return;
        }
        if let Some(old) = previous {
            // A late reply must not replace the baseline for the next live comparison.
            if self.cooldowns.get(account).is_some_and(|scopes| {
                scopes.iter().any(|(scope, hold)| {
                    hold.until() > now
                        && at <= hold.blocked_at()
                        && scope_pool(scope, &reading).is_some()
                })
            }) {
                return;
            }
            // A partial update cannot erase a still active, exhausted window.
            for w in &old.windows {
                if w.exhausted()
                    && w.resets_at_ms.is_some_and(|end| end > now)
                    && !reading.windows.iter().any(|v| v.id == w.id)
                {
                    reading.windows.push(w.clone());
                }
            }
        }
        if at > 0
            && let Some(scopes) = self.cooldowns.get_mut(account)
        {
            let update = Update {
                key: &key,
                reading: &reading,
                previous,
                only_window,
            };
            scopes.retain(|scope, hold| {
                let Some(pool) = scope_pool(scope, &reading) else {
                    return true;
                };
                hold.until() > now && hold.reconcile(&update, pool)
            });
            if scopes.is_empty() {
                self.cooldowns.remove(account);
            }
        }
        // Undated stock reports still belong in history, but cannot prove recovery.
        if at == 0 {
            reading.fetched_at_ms = now;
        }
        sample(
            &mut self.samples,
            &key,
            &reading.windows,
            reading.fetched_at_ms,
        );
        self.failures.remove(account);
        // Only a fresh reading of the rejected provider proves its recovery.
        let route = omp_key(account, &reading.provider, None);
        if self.failures.get(&route).is_some_and(|f| at > f.at_ms) {
            self.failures.remove(&route);
        }
        self.readings.insert(
            key,
            Stored {
                account_id: account.to_owned(),
                reading,
            },
        );
    }
}

#[derive(Default)]
struct State {
    doc: BookDoc,
    scheduled: bool,
    dirty: bool,
    notify: bool,
    flushing: bool,
}

#[derive(Default)]
struct BookStore {
    file: PathBuf,
    state: OnceLock<Mutex<State>>,
    /// Only writers and shutdown wait here. Readers only need the in-memory state.
    writer: Mutex<()>,
    wake: Condvar,
    #[cfg(test)]
    before_write: Option<Box<dyn Fn() + Send + Sync>>,
}

pub struct UsageBook {
    store: Arc<BookStore>,
    /// Orders rotation decisions across lanes. The book lock itself is released for
    /// each change notification, whose readers also need the book.
    pub(super) rotation: Mutex<()>,
}

static BOOKS: LazyLock<RwLock<HashMap<PathBuf, Arc<UsageBook>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// The book of `<userData>`, one per directory however many callers hold it.
pub fn book_for_dir(user_data: &Path) -> Arc<UsageBook> {
    if let Some(book) = BOOKS.reread().get(user_data) {
        return Arc::clone(book);
    }
    // Kept for the process: the passive feeders (a CLI's stream) find it by directory at any time.
    Arc::clone(
        BOOKS
            .rewrite()
            .entry(user_data.to_path_buf())
            .or_insert_with(|| Arc::new(UsageBook::new(user_data))),
    )
}

/// The account an entry key belongs to: the key itself, or the part before an OMP sign-in's `/provider/credential`.
fn account_of(key: &str) -> &str {
    key.split('/').next().unwrap_or_default()
}

/// The key of an OMP account's provider sign-in.
pub fn omp_key(account_id: &str, provider: &str, credential: Option<&str>) -> String {
    format!("{account_id}/{provider}/{}", credential.unwrap_or("-"))
}

/// Drain the books before core exit, even when the hub's runtime remains alive.
/// Publishing a change can look the book up again, so don't hold the process map here.
pub fn flush() -> Result<(), Fault> {
    let books: Vec<_> = BOOKS.reread().values().cloned().collect();
    // One bad profile must not prevent a different book from reaching disk.
    let mut result = Ok(());
    for book in books {
        result = result.and(book.store.flush());
    }
    result
}

impl Drop for UsageBook {
    fn drop(&mut self) {
        if let Err(error) = self.store.flush() {
            eprintln!("usage: final save failed: {}", error.message);
        }
    }
}

impl BookStore {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .get_or_init(|| {
                // A missing or unreadable book starts empty: it only holds what the next reads measure again.
                let mut doc: BookDoc = std::fs::read(&self.file)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                    .unwrap_or_default();
                // The last save is an upper bound on a legacy rejection's time.
                // Do not trust cached reports that predate that save.
                let saved = std::cell::LazyCell::new(|| {
                    self.file
                        .metadata()
                        .map(|m| crate::fs::disk::mtime_ms(&m) as u64)
                        .unwrap_or_else(|_| crate::clock::now_ms())
                });
                for hold in doc
                    .cooldowns
                    .values_mut()
                    .flat_map(|scopes| scopes.values_mut())
                {
                    if let Cooldown::Legacy(end) = hold {
                        *hold = Cooldown::Rejected {
                            until: *end,
                            blocked_at_ms: *saved,
                            key: None,
                            model: None,
                        };
                    }
                }
                Mutex::new(State {
                    doc,
                    ..Default::default()
                })
            })
            .relock()
    }

    fn flush(&self) -> Result<(), Fault> {
        let Some(state) = self.state.get() else {
            return Ok(());
        };
        let mut guard = state.relock();
        if !guard.scheduled && !guard.dirty {
            return Ok(());
        }
        guard.flushing = true;
        self.wake.notify_all();
        drop(guard);
        // Join an active save or take over a queued one. A late task sees a clean book.
        self.save(false)
    }

    fn save(&self, batch: bool) -> Result<(), Fault> {
        let _writer = self.writer.relock();
        let mut guard = self.lock();
        while guard.dirty {
            if batch {
                guard = self
                    .wake
                    .wait_timeout_while(guard, SAVE_INTERVAL, |state| !state.flushing)
                    .unwrap_or_else(|err| err.into_inner())
                    .0;
            }
            // An explicit retry after an error has no scheduled task. Concurrent
            // shutdowns must still join it while its snapshot is outside the lock.
            guard.scheduled = true;
            guard.dirty = false;
            let snapshot = guard.doc.clone();
            let notify = std::mem::take(&mut guard.notify);
            drop(guard);
            // Publishing an overview can read registered accounts from disk, too.
            if notify {
                crate::accounts::ipc::notify_usage_changed_for_file(&self.file);
            }
            #[cfg(test)]
            if let Some(before_write) = &self.before_write {
                before_write();
            }
            let saved = serde_json::to_vec(&snapshot)
                .map_err(Fault::internal)
                .and_then(|bytes| {
                    crate::disk::saves::write_kept(&self.file, &bytes, Some(0o600), 0o700)
                })
                .and_then(|saved| {
                    saved
                        .then_some(())
                        .ok_or_else(|| Fault::new("usage_flush", "Usage file was not replaced."))
                });
            guard = self.lock();
            // A newer mutation owns the next snapshot. Otherwise leave a failed
            // save dirty for the next change or explicit flush, without spinning.
            if let Err(error) = saved
                && !guard.dirty
            {
                guard.dirty = true;
                guard.scheduled = false;
                guard.flushing = false;
                return Err(Fault::new("usage_flush", error.message));
            }
        }
        guard.scheduled = false;
        guard.flushing = false;
        Ok(())
    }
}

impl UsageBook {
    fn new(user_data: &Path) -> Self {
        Self {
            store: Arc::new(BookStore {
                file: user_data.join(BOOK_FILE),
                ..Default::default()
            }),
            rotation: Mutex::new(()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.store.lock()
    }

    /// Only single-provider readings use the registered account ID as their key.
    pub fn account_plan_tier(&self, account_id: &str) -> Option<String> {
        let guard = self.lock();
        let stored = guard.doc.readings.get(account_id)?;
        if stored.account_id != account_id
            || !matches!(
                stored.reading.source,
                UsageSource::CodexRateLimits | UsageSource::CodexUsage
            )
        {
            return None;
        }
        super::normalize::account_tier(stored.reading.plan.as_ref()?)
    }

    /// One writer per book. A change during serialization or disk I/O only requests another
    /// snapshot. Taking the snapshot and retiring the writer use the same lock as mutations.
    fn changed(&self, mut guard: MutexGuard<'_, State>, notify: bool) {
        guard.notify |= notify;
        guard.dirty = true;
        if guard.scheduled {
            return;
        }
        guard.scheduled = true;
        drop(guard);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let store = Arc::clone(&self.store);
            runtime.spawn_blocking(move || store.save(true));
        } else {
            // Outside a runtime, finish the save here before returning to the caller.
            let _ = self.store.save(false);
        }
    }

    fn mutate<R>(&self, apply: impl FnOnce(&mut BookDoc) -> R) -> R {
        let mut guard = self.lock();
        let out = apply(&mut guard.doc);
        self.changed(guard, true);
        out
    }

    /// A host without a provider registry relies on stock for the full list of sign-ins.
    pub fn ingest_stock(&self, account_id: &str, readings: Vec<Reading>, now_ms: u64) {
        self.replace_stock(account_id, readings, None, now_ms);
    }

    /// A partial snapshot replaces only the providers it measured. Keep the other
    /// providers' last readings while the isolated account still owns those routes.
    pub(super) fn ingest_profile(
        &self,
        account: &RegisteredAccount,
        mut readings: Vec<Reading>,
        now_ms: u64,
    ) -> bool {
        let registered = account.catalog.omp_providers.as_ref();
        readings.retain(|r| {
            (!r.windows.is_empty() || r.credits.is_some())
                && registered.is_none_or(|providers| providers.contains(&r.provider))
        });
        if readings.is_empty() {
            return false;
        }
        self.replace_stock(&account.id, readings, registered, now_ms);
        true
    }

    fn replace_stock(
        &self,
        account_id: &str,
        readings: Vec<Reading>,
        registered: Option<&std::collections::BTreeSet<String>>,
        now_ms: u64,
    ) {
        if readings.is_empty() {
            return;
        }
        self.mutate(|doc| {
            doc.readings.retain(|_, stored| {
                stored.account_id != account_id
                    || readings.iter().any(|r| {
                        r.provider == stored.reading.provider
                            && r.credential == stored.reading.credential
                    })
                    || registered.is_some_and(|providers| {
                        providers.contains(&stored.reading.provider)
                            && !readings
                                .iter()
                                .any(|r| r.provider == stored.reading.provider)
                    })
            });
            for reading in readings {
                let key = omp_key(account_id, &reading.provider, reading.credential.as_deref());
                doc.store_reading(account_id, key, reading, None, now_ms);
            }
            trim(&mut doc.samples, now_ms);
        });
    }

    /// One window a provider CLI reported while it ran (Claude Code's `rate_limit_event`): merged into the account's
    /// reading, its other windows kept.
    pub fn record_window(
        &self,
        account_id: &str,
        provider: &str,
        source: UsageSource,
        window: UsageWindow,
        now_ms: u64,
    ) {
        self.mutate(|doc| {
            let mut reading = doc
                .readings
                .get(account_id)
                .map(|s| s.reading.clone())
                .unwrap_or_else(|| Reading {
                    provider: provider.to_owned(),
                    credential: None,
                    plan: None,
                    windows: Vec::new(),
                    fetched_at_ms: now_ms,
                    source,
                    credits: None,
                    active: false,
                });
            let id = window.id.clone();
            match reading
                .windows
                .iter_mut()
                .find(|known| known.id == window.id)
            {
                // A status-only line keeps the share the last one measured.
                Some(known) => {
                    let used = window.used.or(known.used);
                    *known = UsageWindow { used, ..window };
                }
                None => reading.windows.push(window),
            }
            reading.fetched_at_ms = now_ms;
            reading.source = source;
            doc.store_reading(
                account_id,
                account_id.to_owned(),
                reading,
                Some(&id),
                now_ms,
            );
            trim(&mut doc.samples, now_ms);
        });
    }

    /// A whole reading of a single-provider account (a Codex rate-limit snapshot). A reading without a plan keeps the
    /// plan the last one named.
    pub fn record_reading(&self, account_id: &str, mut reading: Reading, now_ms: u64) {
        self.mutate(|doc| {
            if reading.plan.is_none() {
                reading.plan = doc
                    .readings
                    .get(account_id)
                    .and_then(|stored| stored.reading.plan.clone());
            }
            doc.store_reading(account_id, account_id.to_owned(), reading, None, now_ms);
            trim(&mut doc.samples, now_ms);
        });
    }

    /// The account's last read failed; `auth` when the provider refused its sign-in.
    pub fn record_failure(&self, account_id: &str, message: &str, auth: bool, now_ms: u64) {
        self.mutate(|doc| {
            doc.failures.insert(
                account_id.to_owned(),
                Failure {
                    message: message.to_owned(),
                    auth,
                    at_ms: now_ms,
                },
            );
        });
    }

    /// Clears a stale `auth_expired` or `renews_on_run` failure once a live turn on `account_id`
    /// succeeds, so a working CLI account never stays stuck showing `Sign-in expired`.
    pub fn clear_auth_failure(&self, account_id: &str) -> bool {
        self.clear_failure(account_id, true)
    }

    pub(super) fn clear_failure(&self, account_id: &str, auth_only: bool) -> bool {
        let mut guard = self.lock();
        let doc = &mut guard.doc;
        let stale = doc.failures.get(account_id).is_some_and(|f| {
            if auth_only {
                f.auth || f.message == "renews_on_run"
            } else {
                // A read that measured nothing, or an omp too old to (#595): an answered read settles both.
                f.message == "no_report" || f.message.split(':').next() == Some("omp_update")
            }
        });
        if !stale {
            return false;
        }
        doc.failures.remove(account_id);
        self.changed(guard, false);
        true
    }

    pub fn cool_down(&self, account: &str, provider: &str, until: u64) {
        self.block(account, provider, until, crate::clock::now_ms(), None, None);
    }

    pub(super) fn reject(
        &self,
        current: &UsageEntry,
        scope: &str,
        model: Option<&str>,
        until: u64,
        now: u64,
    ) {
        let key = current.credential.as_ref().map(|_| current.key.clone());
        self.block(
            &current.account_id,
            scope,
            until,
            now,
            key,
            model.map(str::to_owned),
        );
    }

    fn block(
        &self,
        account: &str,
        scope: &str,
        until: u64,
        now: u64,
        key: Option<String>,
        model: Option<String>,
    ) {
        self.mutate(|doc| {
            let scopes = doc.cooldowns.entry(account.into()).or_default();
            let until = scopes
                .get(scope)
                .map_or(until, |old| old.until().max(until));
            scopes.insert(
                scope.into(),
                Cooldown::Rejected {
                    until,
                    blocked_at_ms: now,
                    key,
                    model,
                },
            );
        });
    }

    /// Records the latest assignment time of `account_id` (monotonic even on equal timestamps) for
    /// `even` (LRU) rotation across sessions and workers.
    pub fn record_assignment(&self, account_id: &str, now_ms: u64) {
        self.mutate(|doc| {
            let max_seen = doc.assignments.values().copied().max().unwrap_or(0);
            let stamp = now_ms.max(max_seen.saturating_add(1));
            doc.assignments.insert(account_id.to_owned(), stamp);
        });
    }

    /// Snapshot of persisted LRU assignment timestamps (`account_id -> last_assigned_ms`).
    pub fn assignments_snapshot(&self) -> BTreeMap<String, u64> {
        self.lock().doc.assignments.clone()
    }

    /// Snapshot of active cooldowns (`account_id -> scope -> until_ms`) strictly after `now_ms`.
    pub fn active_cooldowns(&self, now_ms: u64) -> BTreeMap<String, BTreeMap<String, u64>> {
        self.lock().doc.active_cooldowns(now_ms)
    }

    /// Every enabled registered account, measured or not, in `sort` order. Readings of accounts no longer registered
    /// are dropped from the book.
    pub fn overview(
        &self,
        accounts: &[RegisteredAccount],
        sort: UsageSort,
        now_ms: u64,
    ) -> UsageOverview {
        self.account_overview(accounts, sort, now_ms, None)
    }

    pub(super) fn account_overview(
        &self,
        accounts: &[RegisteredAccount],
        sort: UsageSort,
        now_ms: u64,
        request: Option<&super::rotation::Request>,
    ) -> UsageOverview {
        let mut guard = self.lock();
        let doc = &mut guard.doc;
        let registered: HashMap<&str, &RegisteredAccount> = accounts
            .iter()
            .map(|account| (account.id.as_str(), account))
            .collect();
        let before = (doc.readings.len(), doc.failures.len());
        doc.readings
            .retain(|_, stored| registered.contains_key(stored.account_id.as_str()));
        doc.failures
            .retain(|account, _| registered.contains_key(account_of(account)));
        let removed = (doc.readings.len(), doc.failures.len()) != before;
        if removed {
            doc.samples
                .retain(|sample| registered.contains_key(account_of(&sample.key)));
        }
        doc.cooldowns.retain(|id, scopes| {
            scopes.retain(|_, hold| hold.until() > now_ms);
            registered.contains_key(id.as_str()) && !scopes.is_empty()
        });
        doc.assignments
            .retain(|id, _| registered.contains_key(id.as_str()));
        let overview = Self::overview_for(doc, accounts, sort, now_ms, request);
        if removed {
            self.changed(guard, false);
        }
        overview
    }

    /// A probe reads the same entries as a launch without pruning the live book.
    pub(super) fn probe_entries(
        &self,
        accounts: &[RegisteredAccount],
        now_ms: u64,
        request: &super::rotation::Request,
    ) -> Vec<UsageEntry> {
        Self::overview_for(
            &self.lock().doc,
            accounts,
            Default::default(),
            now_ms,
            Some(request),
        )
        .entries
    }

    fn overview_for(
        doc: &BookDoc,
        accounts: &[RegisteredAccount],
        sort: UsageSort,
        now_ms: u64,
        request: Option<&super::rotation::Request>,
    ) -> UsageOverview {
        let mut entries = Vec::new();
        let enabled: Vec<&RegisteredAccount> =
            accounts.iter().filter(|account| account.enabled).collect();
        let labels = account_labels(accounts);
        for account in &enabled {
            let label = &labels[account.id.as_str()];
            let failure = doc.failures.get(&account.id);
            let registered = account.catalog.omp_providers.as_ref();
            let mut own: Vec<(&String, &Stored)> = doc
                .readings
                .iter()
                .filter(|(_, stored)| {
                    stored.account_id == account.id
                        && registered
                            .is_none_or(|providers| providers.contains(&stored.reading.provider))
                })
                .collect();
            own.sort_by(|a, b| a.0.cmp(b.0));
            // A failed or pending read still belongs to the registered sign-in. Do
            // not advertise unmeasured auxiliary routes beside a successful result.
            let mut unmeasured = std::collections::BTreeSet::new();
            if request.is_none()
                && own.is_empty()
                && let Some(providers) = registered
            {
                unmeasured.extend(providers.iter().map(String::as_str));
            }
            // Rotation decisions also need available catalog routes without a usage reader.
            if account.backend == crate::agent::types::BackendId::Omp
                && let Some(req) = request
            {
                if account.catalog.models_source == crate::accounts::types::ModelsSource::Live {
                    unmeasured.extend(
                        account
                            .cached_models
                            .iter()
                            .map(super::rotation::model_provider),
                    );
                }
                if req.account_id == account.id
                    && req.error.is_some()
                    && own.is_empty()
                    && let Some(provider) = req.provider.as_deref()
                {
                    unmeasured.insert(provider);
                }
                unmeasured.retain(|p| {
                    !p.is_empty()
                        && *p != "omp"
                        && !own.iter().any(|(_, s)| s.reading.provider == *p)
                });
            }
            if own.is_empty() && unmeasured.is_empty() {
                entries.push(entry(account, label, &account.id, None, failure, now_ms));
            }
            for provider in unmeasured {
                let mut route = entry(
                    account,
                    label,
                    &omp_key(&account.id, provider, None),
                    None,
                    failure,
                    now_ms,
                );
                route.provider = provider.to_owned();
                entries.push(route);
            }
            for (key, stored) in own {
                entries.push(entry(
                    account,
                    label,
                    key,
                    Some(&stored.reading),
                    failure,
                    now_ms,
                ));
            }
        }
        for entry in &mut entries {
            if entry.backend == crate::agent::BackendId::Omp
                && doc
                    .failures
                    .contains_key(&omp_key(&entry.account_id, &entry.provider, None))
            {
                entry.state = UsageState::AuthExpired;
            }
            entry.cooldown_until_ms = doc
                .cooldowns
                .get(&entry.account_id)
                .and_then(|p| p.get(&entry.provider))
                .map(Cooldown::until)
                .filter(|end| *end > now_ms);
        }
        if request.is_none() {
            let cooldowns = doc.active_cooldowns(now_ms);
            let next: Vec<_> = entries
                .iter()
                .map(|e| {
                    super::rotation::next_account(
                        e,
                        &entries,
                        accounts,
                        &doc.assignments,
                        &cooldowns,
                        now_ms,
                    )
                    .map(|c| c.account_id.clone())
                })
                .collect();
            for (entry, next) in entries.iter_mut().zip(next) {
                entry.next_account_id = next;
            }
            sort_entries(&mut entries, sort);
        }
        UsageOverview {
            entries,
            account_count: enabled.len(),
            generated_at_ms: now_ms,
            sort,
        }
    }

    /// Samples since `since_ms`, of one entry or all, oldest first: only those of an account the person registered and
    /// left enabled, as the overview lists them (a disabled or removed account's shares never leave the core).
    pub fn history(
        &self,
        accounts: &[RegisteredAccount],
        key: Option<&str>,
        since_ms: u64,
    ) -> UsageHistory {
        let enabled: HashSet<&str> = accounts
            .iter()
            .filter(|account| account.enabled)
            .map(|account| account.id.as_str())
            .collect();
        let samples = self
            .lock()
            .doc
            .samples
            .iter()
            .filter(|sample| enabled.contains(account_of(&sample.key)))
            .filter(|sample| sample.at_ms >= since_ms)
            .filter(|sample| key.is_none_or(|key| sample.key == key))
            .cloned()
            .collect();
        UsageHistory { samples, since_ms }
    }
}

fn sample(samples: &mut Vec<UsageSample>, key: &str, windows: &[UsageWindow], at_ms: u64) {
    for window in windows {
        let Some(used) = window.used else { continue };
        let last = samples
            .iter()
            .rev()
            .find(|sample| sample.key == key && sample.window == window.id);
        let due = last.is_none_or(|last| {
            (last.used - used).abs() >= SAMPLE_STEP
                || at_ms.saturating_sub(last.at_ms) >= SAMPLE_EVERY_MS
        });
        if due && last.is_none_or(|last| at_ms >= last.at_ms) {
            samples.push(UsageSample {
                at_ms,
                key: key.to_owned(),
                window: window.id.clone(),
                used,
            });
        }
    }
}

pub fn trim(samples: &mut Vec<UsageSample>, now_ms: u64) {
    let floor = now_ms.saturating_sub(HISTORY_KEEP_MS);
    samples.retain(|sample| sample.at_ms >= floor);
    if samples.len() > HISTORY_CAP {
        let excess = samples.len() - HISTORY_CAP;
        samples.drain(..excess);
    }
}

/// Fallback duration of a window kind when the provider omitted `duration_ms`.
pub fn window_duration_ms(window: &UsageWindow) -> u64 {
    const HOUR_MS: u64 = 60 * 60 * 1000;
    window.duration_ms.unwrap_or(match window.kind {
        WindowKind::FiveHour => 5 * HOUR_MS,
        WindowKind::Daily => 24 * HOUR_MS,
        WindowKind::Weekly => 7 * 24 * HOUR_MS,
        WindowKind::Monthly => 30 * 24 * HOUR_MS,
        WindowKind::Model => 7 * 24 * HOUR_MS,
        WindowKind::Other => 5 * HOUR_MS,
    })
}

/// The share a window reads now: one whose reset has passed (or that lacked a reset time and is
/// older than its full window duration) gave its quota back and reads 0 until the next reading.
fn current(window: &UsageWindow, fetched_at_ms: u64, now_ms: u64) -> UsageWindow {
    let mut out = window.clone();
    let expired_by_reset = window.resets_at_ms.is_some_and(|at| at <= now_ms);
    let expired_by_age = window.resets_at_ms.is_none()
        && fetched_at_ms > 0
        && now_ms.saturating_sub(fetched_at_ms) >= window_duration_ms(window);
    if expired_by_reset || expired_by_age {
        out.used = window.used.map(|_| 0.0);
        out.status = WindowStatus::Ok;
        out.resets_at_ms = None;
    }
    out
}

/// Failure codes that indicate a missing/outdated CLI or permanent permission/scope issue rather
/// than a transient network, rate-limit, server, or credential-lock hiccup.
pub fn is_permanent_failure(message: &str) -> bool {
    let code = message.split(':').next().unwrap_or(message);
    matches!(
        code,
        "agy_missing"
            | "agy_update"
            | "omp_update"
            | "binary_missing"
            | "signin_scope"
            | "no_quota"
    )
}

fn state_of(
    account: &RegisteredAccount,
    reading: Option<&Reading>,
    failure: Option<&Failure>,
) -> UsageState {
    match &account.status {
        AccountStatus::NeedsAuth => return UsageState::AuthExpired,
        AccountStatus::Error { message } => {
            return UsageState::RefreshFailed {
                message: message.clone(),
            };
        }
        AccountStatus::BinaryMissing => {
            return UsageState::RefreshFailed {
                message: "binary_missing".to_owned(),
            };
        }
        AccountStatus::Ready => {}
    }
    if let Some(failure) = failure {
        if failure.auth {
            return UsageState::AuthExpired;
        }
        // Last-Known-Good (Stale-While-Revalidate): a transient failure (429, 5xx, network,
        // timeout, locked Keychain) never overwrites valid prior usage figures; the poller keeps
        // them visible and retries quietly with exponential backoff.
        let has_lkg = reading.is_some_and(|r| !r.windows.is_empty());
        if has_lkg && !is_permanent_failure(&failure.message) {
            return UsageState::Ok;
        }
        return UsageState::RefreshFailed {
            message: failure.message.clone(),
        };
    }
    match reading {
        Some(reading) if !reading.windows.is_empty() => UsageState::Ok,
        _ if account.kind == AccountRuntimeKind::DirectApi => UsageState::Unsupported,
        _ => UsageState::NoData,
    }
}

/// The most used of `candidates`, the longer window on a tie.
fn tightest(candidates: Vec<&UsageWindow>) -> Option<&UsageWindow> {
    candidates.into_iter().max_by(|a, b| {
        a.used
            .unwrap_or(0.0)
            .total_cmp(&b.used.unwrap_or(0.0))
            .then(a.duration_ms.cmp(&b.duration_ms))
    })
}

// The native lane can switch before a renderer exists. A storage description
// is not an account name. The provider and credential travel on each entry.
fn primary_identity(account: &RegisteredAccount) -> String {
    if let Some(name) = account
        .identity
        .email
        .as_deref()
        .into_iter()
        .chain(account.identity.org_name.as_deref())
        .map(str::trim)
        .find(|name| !name.is_empty())
    {
        return name.to_owned();
    }
    if account.kind == AccountRuntimeKind::DirectApi
        && let Some(url) = account
            .custom_base_url
            .as_deref()
            .and_then(|base| url::Url::parse(base).ok())
        && url.has_host()
    {
        return url[url::Position::BeforeHost..url::Position::AfterPort].to_owned();
    }
    crate::agent::service::backend_display_name(account.backend).to_owned()
}

fn account_labels(accounts: &[RegisteredAccount]) -> HashMap<&str, String> {
    let names: Vec<_> = accounts.iter().map(|a| (a, primary_identity(a))).collect();
    names
        .iter()
        .map(|(account, name)| {
            let suffix = names
                .iter()
                .filter(|(other, text)| {
                    other.id != account.id && other.backend == account.backend && text == name
                })
                .map(|(other, _)| {
                    account
                        .id
                        .chars()
                        .rev()
                        .zip(other.id.chars().rev())
                        .take_while(|(a, b)| a == b)
                        .count()
                        + 1
                })
                .max();
            let label = match suffix {
                Some(len) => {
                    let start = account.id.chars().count().saturating_sub(len.max(6));
                    format!(
                        "{name} · #{}",
                        account.id.chars().skip(start).collect::<String>()
                    )
                }
                None => name.clone(),
            };
            (account.id.as_str(), label)
        })
        .collect()
}

pub(super) fn unmeasured(
    account: &RegisteredAccount,
    provider: Option<&str>,
    now: u64,
) -> UsageEntry {
    let mut result = entry(account, &account.label, &account.id, None, None, now);
    if let Some(p) = provider {
        result.provider = p.to_owned();
    }
    result
}

fn entry(
    account: &RegisteredAccount,
    label: &str,
    key: &str,
    reading: Option<&Reading>,
    failure: Option<&Failure>,
    now_ms: u64,
) -> UsageEntry {
    let mut windows: Vec<UsageWindow> = reading
        .map(|reading| {
            reading
                .windows
                .iter()
                .map(|window| current(window, reading.fetched_at_ms, now_ms))
                .collect()
        })
        .unwrap_or_default();
    // Pools of one account (Antigravity's Gemini and Claude/GPT) keep the provider's order, each pool's windows
    // together; whole-account windows go shortest first.
    if windows.iter().all(|window| window.group.is_none()) {
        windows.sort_by(|a, b| {
            a.kind
                .rank()
                .cmp(&b.kind.rank())
                .then(a.duration_ms.cmp(&b.duration_ms))
                .then(a.id.cmp(&b.id))
        });
    }
    let measured = |window: &&UsageWindow| window.used.is_some();
    let peak = windows
        .iter()
        .filter_map(|window| window.used)
        .fold(None, |best: Option<f64>, used| {
            Some(best.map_or(used, |best| best.max(used)))
        });
    let whole: Vec<&UsageWindow> = windows
        .iter()
        .filter(measured)
        .filter(|window| window.kind != WindowKind::Model)
        .collect();
    let primary = if whole.is_empty() {
        tightest(windows.iter().filter(measured).collect())
    } else {
        tightest(whole)
    };
    let next_reset_ms = primary
        .and_then(|window| window.resets_at_ms)
        .filter(|at| *at > now_ms)
        .or_else(|| {
            windows
                .iter()
                .filter_map(|window| window.resets_at_ms)
                .filter(|at| *at > now_ms)
                .min()
        });
    let primary = primary.map(|window| window.id.clone());
    let provider = reading.map_or_else(|| backend_provider(account), |r| r.provider.clone());
    UsageEntry {
        cooldown_until_ms: None,
        next_account_id: None,
        key: key.to_owned(),
        account_id: account.id.clone(),
        account_label: label.to_owned(),
        backend: account.backend,
        provider,
        credential: reading.and_then(|reading| reading.credential.clone()),
        plan: reading.and_then(|reading| reading.plan.clone()),
        state: state_of(account, reading, failure),
        fetched_at_ms: reading
            .map(|reading| reading.fetched_at_ms)
            .filter(|at| *at > 0),
        peak,
        primary,
        next_reset_ms,
        source: reading.map(|reading| reading.source),
        credits: reading.and_then(|reading| reading.credits.clone()),
        active: reading.is_some_and(|reading| reading.active),
        windows,
    }
}

/// The provider an unmeasured account stands for: its backend's (`claude_code`, `codex`, `anthropic`, `omp`).
fn backend_provider(account: &RegisteredAccount) -> String {
    use crate::agent::types::BackendId;
    match account.backend {
        BackendId::ProviderCli(cli) => cli.to_string(),
        BackendId::DirectApi(api) => api.to_string(),
        BackendId::Omp => "omp".to_owned(),
    }
}

/// Measured entries first (by share, or name), then the ones that need the person (sign-in, failed read), then the
/// rest; inside each band ties go by name, so the order never jumps between reads.
pub fn sort_entries(entries: &mut [UsageEntry], sort: UsageSort) {
    let band = |entry: &UsageEntry| match (&entry.state, entry.peak) {
        (UsageState::Ok, Some(_)) => 0,
        (UsageState::RefreshFailed { .. } | UsageState::AuthExpired, Some(_)) => 0,
        (UsageState::RefreshFailed { .. } | UsageState::AuthExpired, None) => 1,
        _ => 2,
    };
    let name = |entry: &UsageEntry| {
        format!(
            "{}\u{0}{}\u{0}{}",
            entry.provider.to_lowercase(),
            entry.account_label.to_lowercase(),
            entry
                .credential
                .as_deref()
                .unwrap_or_default()
                .to_lowercase()
        )
    };
    entries.sort_by(|a, b| {
        let by_band = band(a).cmp(&band(b));
        let by_key = match sort.key {
            SortKey::Usage => b.peak.unwrap_or(-1.0).total_cmp(&a.peak.unwrap_or(-1.0)),
            SortKey::Name => name(a).cmp(&name(b)),
        };
        let by_key = match sort.order {
            SortOrder::Desc if sort.key == SortKey::Name => by_key.reverse(),
            SortOrder::Asc if sort.key == SortKey::Usage => by_key.reverse(),
            _ => by_key,
        };
        by_band
            .then(by_key)
            .then_with(|| name(a).cmp(&name(b)))
            .then_with(|| a.key.cmp(&b.key))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    #[test]
    fn journal_boundary_retry_saves_latest_usage_after_write_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut book = UsageBook::new(dir.path());
        let file = book.store.file.clone();
        std::fs::create_dir(&file).unwrap();
        book.record_assignment("a", 41);
        book.record_assignment("a", 42);
        assert_eq!(book.store.flush().unwrap_err().code, "usage_flush");
        std::fs::remove_dir(file).unwrap();
        let (entered, writing) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let held = Mutex::new(held);
        Arc::get_mut(&mut book.store).unwrap().before_write = Some(Box::new(move || {
            entered.send(()).unwrap();
            held.relock().recv_timeout(Duration::from_secs(5)).unwrap();
        }));
        std::thread::scope(|scope| {
            let retry = scope.spawn(|| book.store.flush());
            writing.recv_timeout(Duration::from_secs(5)).unwrap();
            let joining = book.lock().scheduled;
            release.send(()).unwrap();
            retry.join().unwrap().unwrap();
            assert!(
                joining,
                "another flush could return while the retry was writing"
            );
        });
        let saved = UsageBook::new(dir.path());
        assert_eq!(saved.assignments_snapshot().get("a"), Some(&42));
    }

    #[test]
    fn early_reset_migrates_numeric_deadlines_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(BOOK_FILE);
        let now = crate::clock::now_ms();
        let end = now + 86_400_000;
        std::fs::write(
            &file,
            serde_json::json!({"cooldowns":{"a":{"codex":end}}}).to_string(),
        )
        .unwrap();
        let saved = crate::fs::disk::mtime_ms(&file.metadata().unwrap()) as u64;
        let update = |at, percent| {
            crate::usage::normalize::codex_reading(
            &serde_json::json!({"secondary":{"usedPercent":percent,"windowDurationMins":10080,"resetsAt":end}}),
            at
        ).unwrap()
        };
        let book = UsageBook::new(dir.path());
        book.record_reading("a", update(saved, 0), saved + 1);
        assert_eq!(book.active_cooldowns(saved)["a"]["codex"], end);
        book.record_reading("a", update(saved + 2, 100), saved + 2);
        drop(book);
        let book = UsageBook::new(dir.path());
        assert_eq!(book.active_cooldowns(saved)["a"]["codex"], end);
        book.record_reading("a", update(saved + 3, 10), saved + 3);
        drop(book);
        assert!(
            UsageBook::new(dir.path())
                .active_cooldowns(saved)
                .is_empty()
        );
    }

    #[test]
    fn shutdown_flushes_the_process_book_before_the_first_batch() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let book = book_for_dir(dir.path());
        runtime.block_on(async {
            book.cool_down("a", "codex", 100);
            book.cool_down("a", "codex", 200);
        });
        flush().unwrap();
        let bytes = std::fs::read(&book.store.file).expect("shutdown left the book pending");
        let saved: BookDoc = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(saved.cooldowns["a"]["codex"].until(), 200);
    }

    #[test]
    fn immediate_drop_flushes_the_last_change_while_the_hub_is_still_alive() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let file = dir.path().join(BOOK_FILE);
        let book = UsageBook::new(dir.path());
        runtime.block_on(async {
            book.record_assignment("a", 41);
            book.record_assignment("a", 42);
        });
        // The hub has its own runtime and outlives the service. Shutdown must drain
        // this book before returning, without relying on runtime shutdown.
        drop(book);
        let bytes = std::fs::read(file).expect("usage book still waiting for its first batch");
        let saved: BookDoc = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(saved.assignments["a"], 42);
    }

    #[test]
    fn codex_burst_during_a_slow_save_coalesces_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let reader = std::thread::current().id();
        let (entered, writing) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let held = Mutex::new(held);
        let count = Arc::new(AtomicUsize::new(0));
        let writes = Arc::clone(&count);
        let mut book = UsageBook::new(dir.path());
        Arc::get_mut(&mut book.store).unwrap().before_write = Some(Box::new(move || {
            assert_ne!(
                reader,
                std::thread::current().id(),
                "disk work on the reader"
            );
            if writes.fetch_add(1, Ordering::Relaxed) == 0 {
                entered.send(()).unwrap();
                held.relock().recv_timeout(Duration::from_secs(5)).unwrap();
            }
        }));
        let record = |percent: u64| {
            let params = serde_json::json!({"rateLimits": {
                "primary": {"usedPercent": percent, "windowDurationMins": 300}
            }});
            let reading = crate::usage::normalize::codex_reading(&params, percent).unwrap();
            book.record_reading("a", reading, percent);
        };
        {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let _reader = runtime.enter();
            record(1);
            writing.recv_timeout(Duration::from_secs(5)).unwrap();
            for percent in 2..=50 {
                record(percent);
            }
            assert_eq!(book.lock().doc.samples.len(), 50);
            assert_eq!(count.load(Ordering::Relaxed), 1);
            release.send(()).unwrap();
        }
        assert_eq!(count.load(Ordering::Relaxed), 2);
        let reopened = book_for_dir(dir.path());
        let persisted = reopened.lock();
        let persisted = &persisted.doc;
        assert_eq!(persisted.samples, book.lock().doc.samples);
        assert_eq!(persisted.readings["a"].reading.windows[0].used, Some(0.5));
    }
}
