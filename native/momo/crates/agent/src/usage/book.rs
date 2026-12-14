//! The usage book of one `<userData>`: the last reading of every measured account, the accounts whose last read
//! failed, and a bounded history of window shares (`usage-book.json`, written through `write_kept`). The overview joins
//! it with the account registry, so only accounts the person registered and left enabled are shown, and a reading of an
//! account that is gone is dropped (Account-First, #58).

use crate::relock::{Relock, RelockRw};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, RwLock};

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

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BookDoc {
    #[serde(default)]
    readings: BTreeMap<String, Stored>,
    #[serde(default)]
    cooldowns: BTreeMap<String, BTreeMap<String, u64>>,
    #[serde(default)]
    failures: BTreeMap<String, Failure>,
    #[serde(default)]
    samples: Vec<UsageSample>,
    /// Last-assigned Unix ms per `account_id` for `even` (LRU) rotation across spawns/switches.
    #[serde(default)]
    assignments: BTreeMap<String, u64>,
}

pub struct UsageBook {
    file: PathBuf,
    doc: Mutex<Option<BookDoc>>,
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
            .or_insert_with(|| {
                Arc::new(UsageBook {
                    file: user_data.join(BOOK_FILE),
                    doc: Mutex::new(None),
                    rotation: Mutex::new(()),
                })
            }),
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

impl UsageBook {
    fn lock(&self) -> MutexGuard<'_, Option<BookDoc>> {
        let mut guard = self.doc.relock();
        if guard.is_none() {
            // A missing or unreadable book starts empty: it only holds what the next reads measure again.
            *guard = Some(
                std::fs::read(&self.file)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                    .unwrap_or_default(),
            );
        }
        guard
    }

    /// Only single-provider readings use the registered account ID as their key.
    pub fn account_plan_tier(&self, account_id: &str) -> Option<String> {
        let guard = self.lock();
        let stored = guard.as_ref()?.readings.get(account_id)?;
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

    fn save(&self, doc: &BookDoc) {
        if let Ok(bytes) = serde_json::to_vec(doc) {
            // A full disk keeps the book in memory and retries (`write_kept`); nothing here waits on it.
            let _ = crate::disk::saves::write_kept(&self.file, &bytes, Some(0o600), 0o700);
        }
    }

    fn mutate<R>(&self, apply: impl FnOnce(&mut BookDoc) -> R) -> R {
        let out = {
            let mut guard = self.lock();
            let doc = guard.get_or_insert_with(BookDoc::default);
            let out = apply(doc);
            self.save(doc);
            out
        };
        crate::accounts::ipc::notify_usage_changed_for_file(&self.file);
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
                    || registered.is_some_and(|providers| {
                        providers.contains(&stored.reading.provider)
                            && !readings
                                .iter()
                                .any(|r| r.provider == stored.reading.provider)
                    })
            });
            doc.failures.remove(account_id);
            for mut reading in readings {
                // A report without its read time (`fetchedAt` 0 or missing) was read now.
                if reading.fetched_at_ms == 0 {
                    reading.fetched_at_ms = now_ms;
                }
                let key = omp_key(account_id, &reading.provider, reading.credential.as_deref());
                sample(
                    &mut doc.samples,
                    &key,
                    &reading.windows,
                    reading.fetched_at_ms,
                );
                doc.readings.insert(
                    key,
                    Stored {
                        account_id: account_id.to_owned(),
                        reading,
                    },
                );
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
            let stored = doc
                .readings
                .entry(account_id.to_owned())
                .or_insert_with(|| Stored {
                    account_id: account_id.to_owned(),
                    reading: Reading {
                        provider: provider.to_owned(),
                        credential: None,
                        plan: None,
                        windows: Vec::new(),
                        fetched_at_ms: now_ms,
                        source,
                        credits: None,
                        active: false,
                    },
                });
            match stored
                .reading
                .windows
                .iter_mut()
                .find(|known| known.id == window.id)
            {
                // A status-only line keeps the share the last one measured.
                Some(known) => {
                    let used = window.used.or(known.used);
                    *known = UsageWindow { used, ..window };
                }
                None => stored.reading.windows.push(window),
            }
            stored.reading.fetched_at_ms = now_ms;
            stored.reading.source = source;
            let windows = stored.reading.windows.clone();
            doc.failures.remove(account_id);
            sample(&mut doc.samples, account_id, &windows, now_ms);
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
            sample(&mut doc.samples, account_id, &reading.windows, now_ms);
            doc.failures.remove(account_id);
            doc.readings.insert(
                account_id.to_owned(),
                Stored {
                    account_id: account_id.to_owned(),
                    reading,
                },
            );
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
        let Some(doc) = guard.as_mut() else {
            return false;
        };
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
        self.save(doc);
        true
    }

    pub fn cool_down(&self, account: &str, provider: &str, until: u64) {
        self.mutate(|doc| {
            let end = doc
                .cooldowns
                .entry(account.into())
                .or_default()
                .entry(provider.into())
                .or_default();
            *end = (*end).max(until);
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
        let guard = self.lock();
        guard
            .as_ref()
            .map(|doc| doc.assignments.clone())
            .unwrap_or_default()
    }

    /// Snapshot of active cooldowns (`account_id -> scope -> until_ms`) strictly after `now_ms`.
    pub fn active_cooldowns(&self, now_ms: u64) -> BTreeMap<String, BTreeMap<String, u64>> {
        let guard = self.lock();
        guard
            .as_ref()
            .map(|doc| {
                doc.cooldowns
                    .iter()
                    .filter_map(|(acct, scopes)| {
                        let live: BTreeMap<String, u64> = scopes
                            .iter()
                            .filter(|(_, end)| **end > now_ms)
                            .map(|(k, v)| (k.clone(), *v))
                            .collect();
                        (!live.is_empty()).then(|| (acct.clone(), live))
                    })
                    .collect()
            })
            .unwrap_or_default()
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
        let doc = guard.get_or_insert_with(BookDoc::default);
        let registered: HashMap<&str, &RegisteredAccount> = accounts
            .iter()
            .map(|account| (account.id.as_str(), account))
            .collect();
        let before = (doc.readings.len(), doc.failures.len());
        doc.readings
            .retain(|_, stored| registered.contains_key(stored.account_id.as_str()));
        doc.failures
            .retain(|account, _| registered.contains_key(account.as_str()));
        if (doc.readings.len(), doc.failures.len()) != before {
            doc.samples
                .retain(|sample| registered.contains_key(account_of(&sample.key)));
            self.save(doc);
        }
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
        doc.cooldowns.retain(|id, scopes| {
            scopes.retain(|_, end| *end > now_ms);
            registered.contains_key(id.as_str()) && !scopes.is_empty()
        });
        doc.assignments
            .retain(|id, _| registered.contains_key(id.as_str()));
        for entry in &mut entries {
            entry.cooldown_until_ms = doc
                .cooldowns
                .get(&entry.account_id)
                .and_then(|p| p.get(&entry.provider))
                .copied();
        }
        if request.is_none() {
            let next: Vec<_> = entries
                .iter()
                .map(|e| {
                    super::rotation::next_account(
                        e,
                        &entries,
                        accounts,
                        &doc.assignments,
                        &doc.cooldowns,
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
        let guard = self.lock();
        let samples = guard
            .as_ref()
            .map(|doc| {
                doc.samples
                    .iter()
                    .filter(|sample| enabled.contains(account_of(&sample.key)))
                    .filter(|sample| sample.at_ms >= since_ms)
                    .filter(|sample| key.is_none_or(|key| sample.key == key))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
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
