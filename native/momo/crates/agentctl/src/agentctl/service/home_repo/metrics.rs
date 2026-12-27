//! Project-local aggregate data. The WAL holds no prompts, excerpts, code,
//! commands or file names. Evaluation inputs come from verified receipts.
mod changes;
#[cfg(test)]
mod tests;

use super::{HomeAccess, jit};
use momo_base::{clock::wall_ms, relock::Relock, sha256_hex};
use momo_services::home_repo::{
    Error, Result,
    curator::{JitHits, Kind, Record, Submission},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Observed {
    topic: String,
    hits: Vec<(String, String)>,
    delivered: bool,
    attempts: usize,
}

#[derive(Default, Serialize, Deserialize)]
struct Topic {
    updated: u64,
    searches: u64,
    misses: u64,
    repeats: u64,
    corrections: u64,
    resolutions: u64,
    trials: u64,
    first_passes: u64,
    retries: u64,
    repeated_failures: u64,
    last_failed: bool,
    open: bool,
}

#[derive(Serialize, Deserialize)]
struct Baseline {
    at: u64,
    digest: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Signals {
    topics: BTreeMap<String, Topic>,
    files: BTreeMap<String, Baseline>,
    #[serde(default)]
    repairs: BTreeMap<String, (u64, String)>,
    cases: BTreeMap<String, u64>,
}

fn truncate<T>(items: &mut BTreeMap<String, T>, max: usize, time: impl Fn(&T) -> u64) {
    if items.len() > max
        && let Some((key, _)) = items.iter().min_by_key(|(_, v)| time(v))
    {
        items.remove(&key.clone());
    }
}

fn topic(query: &str) -> String {
    let normalized = query
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ");
    sha256_hex(normalized.as_bytes())
}

impl Signals {
    fn update(&mut self, key: &str, apply: impl FnOnce(&mut Topic)) {
        let row = self.topics.entry(key.to_owned()).or_default();
        row.updated = wall_ms();
        apply(row);
        truncate(&mut self.topics, 256, |r| r.updated);
    }

    fn report(&self) -> Value {
        let mut rows = self
            .topics
            .iter()
            .filter(|(_, t)| t.misses + t.corrections + t.repeats > 0)
            .collect::<Vec<_>>();
        rows.sort_by_key(|(_, t)| {
            std::cmp::Reverse((t.open, t.corrections, t.misses + t.repeats, t.updated))
        });
        let gaps = rows
            .into_iter()
            .take(10)
            .map(|(id, t)| {
                json!({
                    "topic":id.get(..16).unwrap_or_default(),"misses":t.misses,"repeats":t.repeats,
                    "corrections":t.corrections,"resolved":t.resolutions
                })
            })
            .collect::<Vec<_>>();
        let (mut first, mut trials, mut repeated, mut retries) = (0, 0, 0, 0);
        for t in self.topics.values() {
            trials += t.trials;
            first += t.first_passes;
            repeated += t.repeated_failures;
            retries += t.retries;
        }
        let rate = |count: u64, total: u64| (total > 0).then(|| count as f64 / total as f64);
        json!({"gaps":gaps,"repeatFailureRate":rate(repeated,retries),"firstPassRate":rate(first,trials)})
    }
}

impl HomeAccess {
    /// Delivery is confirmed by the lane, never by an explicit search,
    /// synthetic replay, or a lookup whose excerpts were dropped.
    pub(crate) async fn note_jit(&self, count: usize) {
        let ctx = self.clone();
        let _ = tokio::task::spawn_blocking(move || {
            ctx.home.curator_record(
                &ctx.binding,
                None,
                Record::Jit,
                &ctx.access,
                |hits: &mut JitHits| {
                    hits.record(wall_ms(), count);
                    Ok(((), true))
                },
            )
        })
        .await;
    }

    fn record_signals<T>(&self, action: impl FnOnce(&mut Signals) -> (T, bool)) -> Result<T> {
        self.home.curator_record(
            &self.binding,
            None,
            Record::Signals(&self.project),
            &self.access,
            |state| Ok(action(state)),
        )
    }

    async fn signals<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Signals) -> (T, bool) + Send + 'static,
    ) -> Result<T> {
        let ctx = self.clone();
        tokio::task::spawn_blocking(move || ctx.record_signals(action))
            .await
            .map_err(|_| Error::IndexRebuilding)?
    }

    /// The inbox deduplicates equal lessons across retries. Remember the
    /// first successful execution separately, only in this project's WAL.
    pub(super) async fn repeated_repair(&self, key: String, run: String) -> Result<bool> {
        self.signals(move |state| {
            if let Some((_, first)) = state.repairs.get(&key) {
                return (*first != run, false);
            }
            state.repairs.insert(key, (wall_ms(), run));
            truncate(&mut state.repairs, 256, |r| r.0);
            (false, true)
        })
        .await
    }

    pub(crate) async fn note_search(&self, query: &str, hits: &[Value]) {
        if query.trim().is_empty() {
            return;
        }
        let key = topic(query);
        let missed = hits.is_empty();
        *self.observed.relock() = Observed {
            topic: key.clone(),
            hits: hits
                .iter()
                .take(3)
                .filter_map(|hit| {
                    Some((
                        hit["path"].as_str()?.to_owned(),
                        hit["revision"].as_str()?.to_owned(),
                    ))
                })
                .collect(),
            ..Default::default()
        };
        let _ = self
            .signals(move |signals| {
                signals.update(&key, |t| {
                    if t.searches > 0 {
                        t.repeats += 1;
                    }
                    t.searches += 1;
                    if missed {
                        t.misses += 1;
                    }
                    t.open |= missed || t.searches > 1;
                });
                ((), true)
            })
            .await;
    }

    pub(crate) fn delivered(&self, versions: &[String]) {
        let mut seen = self.observed.relock();
        seen.hits.retain(|(_, blob)| versions.contains(blob));
        seen.delivered = true;
    }

    pub(crate) async fn note_correction(&self, query: &str) {
        let key = topic(query);
        let _ = self
            .signals(move |signals| {
                signals.update(&key, |t| {
                    t.corrections += 1;
                    t.open = true;
                });
                ((), true)
            })
            .await;
    }

    pub(crate) async fn note_outcome(&self, query: &str, passed: bool, correction: bool) {
        let key = topic(query);
        let (first, hits) = {
            let mut seen = self.observed.relock();
            let first = seen.attempts == 0;
            seen.attempts += 1;
            let hits = if seen.topic == key && seen.delivered {
                seen.hits.clone()
            } else {
                Vec::new()
            };
            (first, hits)
        };
        let _ = self
            .signals(move |signals| {
                signals.update(&key, |t| {
                    if correction {
                        t.corrections += 1;
                        t.open = true;
                    }
                    if first {
                        t.trials += 1;
                        t.first_passes += u64::from(passed);
                    }
                    if t.last_failed {
                        t.retries += 1;
                        t.repeated_failures += u64::from(!passed);
                    }
                    t.last_failed = !passed;
                });
                ((), true)
            })
            .await;
        for (path, blob) in hits {
            let Ok(meta) = self.metadata(&path, Some(&blob)).await else {
                continue;
            };
            let scopes = meta["appliesTo"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let ctx = self.clone();
            let target = path.clone();
            let result = tokio::task::spawn_blocking(move || {
                ctx.home
                    .agent_outcome(&ctx.binding, &target, &blob, passed, &ctx.access)
            })
            .await;
            if passed && matches!(result, Ok(Ok(()))) {
                self.code_changed(&path, &scopes, true).await;
            }
        }
    }

    pub(super) async fn priority(&self, query: &str) -> bool {
        let key = topic(query);
        self.signals(move |s| (s.topics.get(&key).is_some_and(|t| t.open), false))
            .await
            .unwrap_or(false)
    }

    pub(super) async fn resolved(&self, query: &str, receipt: &str) {
        let key = topic(query);
        let receipt = receipt.to_owned();
        let _ = self
            .signals(move |s| {
                let duplicate = s.cases.contains_key(&receipt);
                s.update(&key, |t| {
                    t.resolutions += u64::from(!duplicate);
                    t.open = false;
                });
                s.cases.insert(receipt, wall_ms());
                truncate(&mut s.cases, 32, |time| *time);
                ((), true)
            })
            .await;
    }

    async fn code_changed(&self, path: &str, scopes: &[String], verified: bool) -> bool {
        if !scopes
            .iter()
            .any(|s| s.starts_with("file:") || s.starts_with("symbol:"))
        {
            return false;
        }
        let ctx = self.clone();
        let path = path.to_owned();
        let scopes = scopes.to_vec();
        tokio::task::spawn_blocking(move || {
            let revision = ctx.revision();
            let key = sha256_hex(path.as_bytes());
            let fingerprint = changes::fingerprint(&ctx.cwd, &scopes);
            let Ok(drift) = ctx.record_signals(|s| {
                let update = verified && fingerprint.is_some() || !s.files.contains_key(&key);
                if update {
                    s.files.insert(
                        key.clone(),
                        Baseline {
                            at: wall_ms(),
                            digest: fingerprint.clone(),
                        },
                    );
                    truncate(&mut s.files, 512, |v| v.at);
                }
                let drift = s
                    .files
                    .get(&key)
                    .and_then(|entry| entry.digest.as_ref())
                    .zip(fingerprint.as_ref())
                    .map(|(baseline, current)| baseline != current);
                (drift, update)
            }) else {
                return true;
            };
            // An unresolved symbol still lowers the recall rank, but cannot
            // prove a code change. Store only an observation of this revision.
            let observed = if verified { Some(false) } else { drift };
            if let (Some(revision), Some(changed)) = (revision, observed) {
                let _ =
                    ctx.home
                        .agent_code_drift(&ctx.binding, revision, &path, changed, &ctx.access);
            }
            drift.unwrap_or(true)
        })
        .await
        .unwrap_or(true)
    }

    pub(crate) async fn decayed(&self, path: &str, scopes: &[String]) -> bool {
        self.code_changed(path, scopes, false).await
    }

    /// Replay a bounded set from local history through the same live
    /// automatic ranker. A replay never increments search or use counts.
    pub(super) async fn insights(&self) -> Result<Value> {
        let (mut report, cases) = self
            .signals(|s| ((s.report(), s.cases.clone()), false))
            .await?;
        let (mut evaluated, mut hits, mut leaks) = (0, 0, 0);
        if !cases.is_empty() {
            let history = self.read(json!({"op":"learning","limit":100})).await?;
            let scope = format!("project/{}", self.project);
            for row in history["receipts"].as_array().into_iter().flatten() {
                if row["state"] != "published" {
                    continue;
                }
                let submission = Submission {
                    proposal: serde_json::from_value(row["proposal"].clone())
                        .map_err(|_| Error::Forbidden)?,
                    source: "evaluation".into(),
                    proof: "evaluation".into(),
                };
                let p = &submission.proposal;
                if !matches!(p.kind, Kind::Lesson | Kind::Correction | Kind::Decision)
                    || !p.applies_to.contains(&scope)
                    || !cases.contains_key(&submission.key()?)
                {
                    continue;
                }
                let query = jit::features(&p.problem);
                if query.is_empty() {
                    continue;
                }
                let replay = jit::evaluate(self, &query).await?;
                let mut found = false;
                let scopes = p
                    .applies_to
                    .iter()
                    .map(String::as_str)
                    .collect::<BTreeSet<_>>();
                for hit in replay["hits"].as_array().into_iter().flatten().take(3) {
                    let path = hit["path"].as_str().ok_or(Error::Forbidden)?;
                    let Ok(node) = self.metadata(path, hit["revision"].as_str()).await else {
                        leaks += 1;
                        continue;
                    };
                    let applies_to = node["appliesTo"].as_array().ok_or(Error::Forbidden)?;
                    if found || scopes != applies_to.iter().filter_map(Value::as_str).collect() {
                        continue;
                    }
                    // A grouped case lives under another case's path. Conversely,
                    // an owner may change the solution without renaming the page.
                    let doc = self.read(json!({"op":"document","path":path})).await?;
                    found = doc["blob"] == hit["revision"]
                        && doc["indexError"].is_null()
                        && doc["markdown"]
                            .as_str()
                            .is_some_and(|body| super::documents::contains_solution(body, p));
                }
                hits += i32::from(found);
                evaluated += 1;
            }
        }
        report["evaluated"] = json!(evaluated);
        report["top3Hits"] = json!(hits);
        report["leaks"] = json!(leaks);
        Ok(report)
    }
}
