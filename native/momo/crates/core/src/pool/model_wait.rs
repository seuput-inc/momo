//! Which sessions wait on the same provider together (was `src/main/model-wait-count.ts`). Why (30 Oct 2026, this
//! Mac): turns sat on "waiting for the model" for up to 13 minutes, and long waits of different sessions ended in the
//! same second: the wait is the provider's queue for this account, not any one session. The working cue
//! (`lib/model-wait.ts`) says so when two or more sessions of one computer's account have each waited out their request
//! for `modelWaitTogetherMs` (`MODEL_WAIT_TOGETHER_MS`, the turn meter's late mark `LATE_FIRST_OUTPUT_MS`, 30 s).
//!
//! The pool reads every batch of its tabs' events as it pages them (`page.rs`), and main hands it the events of the
//! tabs this computer hosts for paired devices (`modelWaitObserve`, keyed `hosted:<resumeId>`). The bridge's
//! `model_request` frames carry the provider; a frame without one (an older bridge) joins no group. A wait ends as the
//! renderer's turn meter ends it: an answer, the first output, the run's end or start. A tab that a paired host runs
//! belongs to that host's group: the host's own count (`modelWaitHostCounts`, the host's account) replaces what this
//! computer sees of it; an older host sends none and the tab counts what this computer sees.
//!
//! What changes goes out from here: the per-tab counts to the windows that show the pool's tabs
//! (`MODEL_WAIT_TOGETHER`), and this computer's own waiters per provider (`modelWaitLocal` item; main tells the
//! devices that use it as their host). A device that connects reads the latter with the `modelWaitLocal` call.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::time::Instant;

use super::state::Ctx;

/// `MODEL_WAIT_TOGETHER_MS`: a request unanswered this long counts as waiting (the late mark the cue names a wait from).
pub(super) const MODEL_WAIT_TOGETHER_MS: u64 = 30_000;

/// Per provider, how many sessions wait.
pub(super) type ProviderCounts = BTreeMap<String, u64>;

/// One tab's open request.
#[derive(Clone)]
pub(super) struct Record {
    /// "" = this computer; else the paired host's deviceId.
    pub scope: String,
    pub provider: String,
    pub since: Instant,
}

/// The counting rule: among the records waiting at least `together_ms` at `now`, each group of one scope and one
/// provider with two or more members gives every member the group's size. `host_counts` (by scope, then provider) is
/// the paired host's own count of its waiters: it wins for a remote scope, when it names the provider.
pub(super) fn count_together<'a>(
    records: impl IntoIterator<Item = (&'a String, &'a Record)>,
    now: Instant,
    together_ms: u64,
    host_counts: &HashMap<String, ProviderCounts>,
) -> BTreeMap<String, u64> {
    let window = Duration::from_millis(together_ms);
    let due: Vec<(&String, &Record)> = records
        .into_iter()
        .filter(|(_, r)| !r.provider.is_empty() && now.saturating_duration_since(r.since) >= window)
        .collect();
    let mut sizes: HashMap<(&str, &str), u64> = HashMap::new();
    for (_, r) in &due {
        *sizes.entry((&r.scope, &r.provider)).or_default() += 1;
    }
    let mut result = BTreeMap::new();
    for (key, r) in due {
        let reported = (!r.scope.is_empty())
            .then(|| host_counts.get(&r.scope)?.get(&r.provider).copied())
            .flatten();
        let size = reported.unwrap_or_else(|| {
            sizes
                .get(&(r.scope.as_str(), r.provider.as_str()))
                .copied()
                .unwrap_or(1)
        });
        if size >= 2 {
            result.insert(key.clone(), size);
        }
    }
    result
}

/// What a recount changed.
#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Recount {
    /// The per-tab counts, when they changed.
    pub together: Option<BTreeMap<String, u64>>,
    /// This computer's own waiters per provider, when they changed.
    pub local: Option<ProviderCounts>,
    /// When the next record comes due (a recount then).
    pub next_due: Option<Duration>,
}

/// The tracker's state, kept in the pool.
pub(super) struct ModelWait {
    pub together_ms: u64,
    records: HashMap<String, Record>,
    host_counts: HashMap<String, ProviderCounts>,
    together: BTreeMap<String, u64>,
    local: ProviderCounts,
    /// The armed recount (a newer recount supersedes it).
    serial: u64,
}

impl Default for ModelWait {
    fn default() -> Self {
        Self::new(MODEL_WAIT_TOGETHER_MS)
    }
}

impl ModelWait {
    pub(super) fn new(together_ms: u64) -> Self {
        Self {
            together_ms,
            records: HashMap::new(),
            host_counts: HashMap::new(),
            together: BTreeMap::new(),
            local: BTreeMap::new(),
            serial: 0,
        }
    }

    /// Feeds one tab's events; `scope` is "" for a tab running here, else its paired host's deviceId. True when a
    /// record changed.
    pub(super) fn observe(
        &mut self,
        key: &str,
        scope: &str,
        events: &[Value],
        now: Instant,
    ) -> bool {
        let mut changed = false;
        for event in events {
            match event["type"].as_str() {
                Some("model_request") => {
                    if event["phase"] == "sent" {
                        // A body stock's provider sends again inside the call keeps the first request's time.
                        if !self.records.contains_key(key) {
                            let provider =
                                event["provider"].as_str().unwrap_or_default().to_owned();
                            self.records.insert(
                                key.to_owned(),
                                Record {
                                    scope: scope.to_owned(),
                                    provider,
                                    since: now,
                                },
                            );
                            changed = true;
                        }
                    } else if self.records.remove(key).is_some() {
                        changed = true;
                    }
                }
                Some("agent_start" | "message_update" | "agent_end") => {
                    changed |= self.records.remove(key).is_some();
                }
                _ => {}
            }
        }
        changed
    }

    /// A tab went away (released, closed). True when it was waiting.
    pub(super) fn forget(&mut self, key: &str) -> bool {
        self.records.remove(key).is_some()
    }

    /// A paired host's own per-provider count of its waiting sessions (`None`: the host said nothing, or is gone).
    pub(super) fn set_host_counts(&mut self, scope: &str, counts: Option<ProviderCounts>) {
        match counts {
            Some(counts) => self.host_counts.insert(scope.to_owned(), counts),
            None => self.host_counts.remove(scope),
        };
    }

    pub(super) fn local(&self) -> &ProviderCounts {
        &self.local
    }

    /// Counts again at `now`: what changed since the last count, and when the next record comes due.
    pub(super) fn recount(&mut self, now: Instant) -> Recount {
        let window = Duration::from_millis(self.together_ms);
        let together = count_together(&self.records, now, self.together_ms, &self.host_counts);
        let mut local = ProviderCounts::new();
        let mut next_due: Option<Duration> = None;
        for r in self.records.values() {
            let age = now.saturating_duration_since(r.since);
            if age < window {
                let left = window - age;
                next_due = Some(next_due.map_or(left, |due| due.min(left)));
            } else if r.scope.is_empty() && !r.provider.is_empty() {
                *local.entry(r.provider.clone()).or_default() += 1;
            }
        }
        let mut out = Recount {
            next_due,
            ..Recount::default()
        };
        if together != self.together {
            self.together = together.clone();
            out.together = Some(together);
        }
        if local != self.local {
            self.local = local.clone();
            out.local = Some(local);
        }
        out
    }
}

/// `{provider: count}` as main sends and reads it.
fn counts_json(counts: &ProviderCounts) -> Value {
    Value::Object(
        counts
            .iter()
            .map(|(provider, count)| (provider.clone(), Value::from(*count)))
            .collect::<Map<String, Value>>(),
    )
}

/// `{provider: count}` from main; `None` for anything but an object (an older host sends none).
pub(super) fn counts_of(value: &Value) -> Option<ProviderCounts> {
    value.as_object().map(|counts| {
        counts
            .iter()
            .filter_map(|(provider, count)| Some((provider.clone(), count.as_u64()?)))
            .collect()
    })
}

impl Ctx {
    /// A batch of the pool's tab `tab`, as the pool pages it: the tab's scope is the paired host that runs it, if any.
    pub(super) fn model_wait_tab_events(&self, tab: &str, events: &[Value]) {
        let changed = self.with(|pool| {
            let scope = pool
                .entry(tab)
                .and_then(|entry| entry.device.clone())
                .unwrap_or_default();
            pool.model_wait.observe(tab, &scope, events, Instant::now())
        });
        if changed {
            self.model_wait_recount();
        }
    }

    /// A batch of a tab this computer runs outside the pool (`modelWaitObserve`: a tab it hosts for a paired device).
    pub(super) fn model_wait_observe(&self, key: &str, events: &[Value]) {
        let changed = self.with(|pool| pool.model_wait.observe(key, "", events, Instant::now()));
        if changed {
            self.model_wait_recount();
        }
    }

    /// A tab went away.
    pub(super) fn model_wait_forget(&self, key: &str) {
        if self.with(|pool| pool.model_wait.forget(key)) {
            self.model_wait_recount();
        }
    }

    /// A paired host's own count of its waiters (`counts` not an object: none).
    pub(super) fn model_wait_host_counts(&self, scope: &str, counts: &Value) {
        self.with(|pool| pool.model_wait.set_host_counts(scope, counts_of(counts)));
        self.model_wait_recount();
    }

    /// This computer's own waiting sessions per provider (the count a device using it as host shows).
    pub(super) fn model_wait_local(&self) -> Value {
        self.with(|pool| counts_json(pool.model_wait.local()))
    }

    fn model_wait_recount(&self) {
        let (recount, serial) = self.with(|pool| {
            let recount = pool.model_wait.recount(Instant::now());
            pool.model_wait.serial += 1;
            (recount, pool.model_wait.serial)
        });
        if let Some(due) = recount.next_due {
            let ctx = self.clone();
            super::spawn(async move {
                tokio::time::sleep(due).await;
                if ctx.with(|pool| pool.model_wait.serial) == serial {
                    ctx.model_wait_recount();
                }
            });
        }
        if let Some(together) = recount.together {
            self.model_wait_together(&together);
        }
        if let Some(local) = recount.local {
            self.push(&json!({"k": "modelWaitLocal", "counts": counts_json(&local)}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUE: Duration = Duration::from_millis(MODEL_WAIT_TOGETHER_MS);

    fn rec(scope: &str, provider: &str, since: Instant) -> Record {
        Record {
            scope: scope.into(),
            provider: provider.into(),
            since,
        }
    }

    fn records(list: &[(&str, Record)]) -> HashMap<String, Record> {
        list.iter()
            .map(|(key, r)| ((*key).to_owned(), r.clone()))
            .collect()
    }

    fn counts(list: &[(&str, u64)]) -> BTreeMap<String, u64> {
        list.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect()
    }

    fn sent(provider: Option<&str>) -> Value {
        match provider {
            Some(provider) => {
                json!({"type": "model_request", "phase": "sent", "provider": provider})
            }
            None => json!({"type": "model_request", "phase": "sent"}),
        }
    }

    fn answered() -> Value {
        json!({"type": "model_request", "phase": "answered"})
    }

    #[test]
    fn counts_sessions_of_one_provider_unanswered_for_30_s_when_two_or_more() {
        let start = Instant::now();
        let now = start + Duration::from_secs(100);
        let due = now - DUE;
        let list = records(&[
            ("a", rec("", "anthropic", due)),
            ("b", rec("", "anthropic", start)),
            ("c", rec("", "anthropic", due)),
        ]);
        assert_eq!(
            count_together(&list, now, MODEL_WAIT_TOGETHER_MS, &HashMap::new()),
            counts(&[("a", 3), ("b", 3), ("c", 3)])
        );
    }

    #[test]
    fn leaves_out_a_young_request_a_lone_waiter_another_provider_and_no_provider() {
        let start = Instant::now();
        let now = start + Duration::from_secs(100);
        let due = now - DUE;
        let mut list = records(&[
            (
                "fresh",
                rec("", "anthropic", due + Duration::from_millis(1)),
            ),
            ("old", rec("", "anthropic", due)),
            ("other", rec("", "openai", due)),
            ("none", rec("", "", due)),
            ("none2", rec("", "", due)),
        ]);
        let none = HashMap::new();
        assert!(count_together(&list, now, MODEL_WAIT_TOGETHER_MS, &none).is_empty());
        list.insert("old2".into(), rec("", "anthropic", start));
        assert_eq!(
            count_together(&list, now, MODEL_WAIT_TOGETHER_MS, &none),
            counts(&[("old", 2), ("old2", 2)])
        );
    }

    #[test]
    fn takes_a_paired_host_s_own_count_and_keeps_the_scopes_apart() {
        let start = Instant::now();
        let now = start + Duration::from_secs(100);
        let due = now - DUE;
        let list = records(&[
            ("remote", rec("dev", "anthropic", due)),
            ("local", rec("", "anthropic", due)),
            ("local2", rec("", "anthropic", due)),
        ]);
        let host: HashMap<String, ProviderCounts> =
            HashMap::from([("dev".into(), counts(&[("anthropic", 4)]))]);
        assert_eq!(
            count_together(&list, now, MODEL_WAIT_TOGETHER_MS, &host),
            counts(&[("remote", 4), ("local", 2), ("local2", 2)])
        );
        // An older host sends none: the remote tab is alone in its scope as far as this computer sees.
        assert_eq!(
            count_together(&list, now, MODEL_WAIT_TOGETHER_MS, &HashMap::new()),
            counts(&[("local", 2), ("local2", 2)])
        );
        // A host with a single waiter leaves the tab alone.
        let lone = records(&[("remote", rec("dev", "anthropic", due))]);
        let one: HashMap<String, ProviderCounts> =
            HashMap::from([("dev".into(), counts(&[("anthropic", 1)]))]);
        assert!(count_together(&lone, now, MODEL_WAIT_TOGETHER_MS, &one).is_empty());
    }

    #[test]
    fn tells_every_tab_once_two_have_waited_and_takes_it_back_when_one_is_answered() {
        let mut wait = ModelWait::default();
        let start = Instant::now();
        assert!(wait.observe("a", "", &[sent(Some("anthropic"))], start));
        assert_eq!(wait.recount(start).next_due, Some(DUE));
        let at = start + Duration::from_secs(10);
        assert!(wait.observe("b", "", &[sent(Some("anthropic"))], at));
        assert_eq!(wait.recount(at).next_due, Some(Duration::from_secs(20)));
        // a is 30 s old, b only 20 s: nobody waits together yet.
        let at = start + Duration::from_secs(30);
        let recount = wait.recount(at);
        assert_eq!(recount.together, None);
        assert_eq!(recount.local, Some(counts(&[("anthropic", 1)])));
        assert_eq!(recount.next_due, Some(Duration::from_secs(10)));
        let at = start + Duration::from_secs(40);
        let recount = wait.recount(at);
        assert_eq!(recount.together, Some(counts(&[("a", 2), ("b", 2)])));
        assert_eq!(recount.local, Some(counts(&[("anthropic", 2)])));
        assert_eq!(recount.next_due, None);
        // Nothing new: nothing to tell.
        assert_eq!(wait.recount(at), Recount::default());
        assert!(wait.observe("a", "", &[answered()], at));
        let recount = wait.recount(at);
        assert_eq!(recount.together, Some(BTreeMap::new()));
        assert_eq!(recount.local, Some(counts(&[("anthropic", 1)])));
    }

    #[test]
    fn ends_a_wait_on_the_first_output_the_run_s_end_or_start_and_when_the_tab_goes_away() {
        let mut wait = ModelWait::default();
        let start = Instant::now();
        for key in ["a", "b", "c", "d"] {
            wait.observe(key, "", &[sent(Some("anthropic"))], start);
        }
        let at = start + DUE;
        assert_eq!(wait.recount(at).together.unwrap().len(), 4);
        assert!(wait.observe("a", "", &[json!({"type": "message_update"})], at));
        assert!(wait.observe("b", "", &[json!({"type": "agent_end"})], at));
        assert_eq!(wait.recount(at).together.unwrap().len(), 2);
        assert!(wait.forget("c"));
        assert!(!wait.forget("c"));
        assert_eq!(wait.recount(at).together, Some(BTreeMap::new()));
        // A run that starts again ends the wait too; an event of no interest changes nothing.
        assert!(!wait.observe("d", "", &[json!({"type": "tool_execution_start"})], at));
        assert!(wait.observe("d", "", &[json!({"type": "agent_start"})], at));
    }

    #[test]
    fn keeps_a_repeated_request_s_first_time_and_follows_a_host_s_count() {
        let mut wait = ModelWait::default();
        let start = Instant::now();
        assert!(wait.observe("r", "dev", &[sent(Some("anthropic"))], start));
        let half = start + Duration::from_secs(15);
        assert!(!wait.observe("r", "dev", &[sent(Some("anthropic"))], half));
        let at = start + DUE;
        assert_eq!(wait.recount(at).together, None);
        wait.set_host_counts("dev", counts_of(&json!({"anthropic": 3})));
        assert_eq!(wait.recount(at).together, Some(counts(&[("r", 3)])));
        // The tab runs elsewhere: this computer's own count says nothing about it.
        assert!(wait.local().is_empty());
        wait.set_host_counts("dev", counts_of(&Value::Null));
        assert_eq!(wait.recount(at).together, Some(BTreeMap::new()));
    }

    #[test]
    fn a_frame_without_a_provider_joins_no_group() {
        let mut wait = ModelWait::default();
        let start = Instant::now();
        wait.observe("a", "", &[sent(None)], start);
        wait.observe("b", "", &[sent(None)], start);
        let recount = wait.recount(start + DUE);
        assert_eq!(recount.together, None);
        assert_eq!(recount.local, None);
    }
}
