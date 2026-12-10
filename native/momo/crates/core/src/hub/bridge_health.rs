//! The gui-bridge compatibility check's state for one app launch. Main supplies live probe replies and process
//! liveness. It keeps the last acknowledged checkpoint so a core restart cannot repeat a repair, log or toast.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::{Kind, Outcome, params};
use crate::server::Fault;

pub(super) const KIND: Kind = Kind {
    name: "bridgeHealth",
    open,
    call,
    close: |id| STATES.with_borrow_mut(|states| drop(states.remove(&id))),
};

thread_local! {
    static STATES: RefCell<HashMap<u64, State>> = RefCell::default();
}

#[derive(Default, Deserialize, Serialize)]
struct State {
    revision: u64,
    /// (Connected, version). Record and warn have separate claims: a paired host can warn but only a local omp logs.
    seen: HashSet<(bool, String)>,
    recorded: HashSet<(bool, String)>,
    repaired: HashSet<String>,
    unavailable: HashMap<String, Vec<String>>,
    /// Preserve first-recorded order when the clock gives two versions the same timestamp.
    results: Vec<CheckResult>,
    pending: Vec<Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct CheckResult {
    omp_version: String,
    at: i64,
    ok: bool,
    unavailable: Vec<Missing>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unreachable: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct Missing {
    feature: String,
    missing: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Claim {
    omp_version: String,
    connected: bool,
    local: bool,
    warn: bool,
    record: bool,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Step {
    Begin {
        omp_version: String,
        connected: bool,
        local: bool,
    },
    Finish {
        claim: Claim,
        at: i64,
        result: ProbeResult,
    },
    Take,
    Report {
        running: Vec<String>,
    },
    Supports {
        omp_version: String,
        feature: String,
    },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ProbeResult {
    Capabilities { value: Value },
    Unreachable { reason: String },
    Failed,
}

fn open(id: u64, opts: &RawValue, _: super::Out) -> Result<(), Fault> {
    #[derive(Deserialize)]
    struct Open {
        checkpoint: Option<State>,
    }

    let opts: Open = params(opts)?;
    STATES.with_borrow_mut(|states| states.insert(id, opts.checkpoint.unwrap_or_default()));
    Ok(())
}

fn call(id: u64, method: &str, args: &RawValue) -> Outcome {
    if method != "step" {
        return Outcome::fault("no_method", method);
    }
    let step = match params(args) {
        Ok(step) => step,
        Err(fault) => return Outcome::Now(Err(fault)),
    };
    STATES.with_borrow_mut(|states| match states.get_mut(&id) {
        Some(state) => Outcome::ok(&state.step(step)),
        None => Outcome::fault("no_instance", format!("No bridge health instance {id}")),
    })
}

impl State {
    fn step(&mut self, step: Step) -> Value {
        match step {
            Step::Begin {
                omp_version,
                connected,
                local,
            } => {
                let key = (connected, omp_version.clone());
                let warn = self.seen.insert(key.clone());
                let record = local && self.recorded.insert(key);
                if !warn && !record {
                    return Value::Null;
                }
                let claim = Claim {
                    omp_version,
                    connected,
                    local,
                    warn,
                    record,
                };
                self.changed(json!({ "claim": claim }))
            }
            Step::Finish { claim, at, result } => self.finish(claim, at, result),
            Step::Take => {
                let warnings = std::mem::take(&mut self.pending);
                if warnings.is_empty() {
                    json!({ "warnings": warnings })
                } else {
                    self.changed(json!({ "warnings": warnings }))
                }
            }
            Step::Report { running } => self.report(&running),
            Step::Supports {
                omp_version,
                feature,
            } => json!(
                self.unavailable
                    .get(&omp_version)
                    .map(|features| !features.contains(&feature))
            ),
        }
    }

    fn changed(&mut self, mut reply: Value) -> Value {
        self.revision += 1;
        reply["checkpoint"] = json!(self);
        reply
    }

    fn finish(&mut self, claim: Claim, at: i64, result: ProbeResult) -> Value {
        let Claim {
            omp_version,
            connected,
            local,
            warn,
            record,
        } = claim;

        let (unavailable, unreachable, incompatible, warning, diagnostic) = match result {
            ProbeResult::Failed => {
                // A dropped probe socket says nothing about omp. Release just this probe's claims.
                let key = (connected, omp_version);
                if warn {
                    self.seen.remove(&key);
                }
                if record {
                    self.recorded.remove(&key);
                }
                return self.changed(json!({}));
            }
            ProbeResult::Unreachable { reason } => {
                let warning = warn.then(|| {
                    json!({
                        "kind": "unavailable", "ompVersion": omp_version, "reason": reason,
                    })
                });
                (vec![], Some(reason), true, warning, None)
            }
            ProbeResult::Capabilities { value } => {
                let (unavailable, lacks_core) = missing_capabilities(&value);
                let mut warning = None;
                let mut diagnostic = None;
                if warn {
                    let features: Vec<_> = unavailable
                        .iter()
                        .map(|entry| entry.feature.clone())
                        .collect();
                    if !features.is_empty() {
                        let reported_version = value["ompVersion"]
                            .as_str()
                            .filter(|version| !version.is_empty())
                            .unwrap_or(&omp_version);
                        let kind = if lacks_core {
                            "unsupported"
                        } else {
                            "unsupportedOptional"
                        };
                        warning = Some(json!({
                            "kind": kind, "ompVersion": reported_version, "features": features,
                        }));
                        diagnostic = Some(format!(
                            "omp {omp_version} lacks internals: {}",
                            value["unavailable"]
                        ));
                    }
                    self.unavailable.insert(omp_version.clone(), features);
                }
                (unavailable, None, lacks_core, warning, diagnostic)
            }
        };
        let log = record.then(|| {
            let result = CheckResult {
                omp_version: omp_version.clone(),
                at,
                ok: unreachable.is_none() && unavailable.is_empty(),
                unavailable,
                unreachable,
            };
            let log = result.log();
            if let Some(previous) = self
                .results
                .iter_mut()
                .find(|result| result.omp_version == omp_version)
            {
                *previous = result;
            } else {
                self.results.push(result);
            }
            log
        });
        let repair = (local && incompatible && self.repaired.insert(omp_version.clone()))
            .then_some(omp_version);
        let notify = warning.is_some();
        self.pending.extend(warning);
        self.changed(json!({
            "log": log, "repair": repair, "notify": notify, "diagnostic": diagnostic,
        }))
    }

    fn report(&self, running: &[String]) -> Value {
        #[derive(Serialize)]
        struct ReportRow<'a> {
            #[serde(flatten)]
            result: &'a CheckResult,
            running: usize,
        }

        let mut counts = HashMap::new();
        for version in running {
            *counts.entry(version.as_str()).or_insert(0) += 1;
        }
        let mut results: Vec<_> = self
            .results
            .iter()
            .map(|result| ReportRow {
                result,
                running: counts
                    .get(result.omp_version.as_str())
                    .copied()
                    .unwrap_or(0),
            })
            .collect();
        results.sort_by_key(|row| (row.running == 0, Reverse(row.result.at)));
        json!({ "results": results })
    }
}

/// The bridge may send malformed entries. A core flag still requests local repair even without a valid feature id.
fn missing_capabilities(value: &Value) -> (Vec<Missing>, bool) {
    let mut unavailable = Vec::new();
    let mut seen = HashSet::new();
    let mut core = false;
    for entry in value["unavailable"].as_array().into_iter().flatten() {
        core |= entry["core"].as_bool() == Some(true);
        if let Some(feature) = entry["feature"]
            .as_str()
            .filter(|feature| seen.insert(*feature))
        {
            let missing = entry["missing"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|label| label.as_str().map(str::to_owned))
                .collect();
            unavailable.push(Missing {
                feature: feature.to_owned(),
                missing,
            });
        }
    }
    (unavailable, core)
}

impl CheckResult {
    fn log(&self) -> Value {
        let mut details = json!({ "ompVersion": self.omp_version, "ok": self.ok });
        if !self.ok {
            details["level"] = json!("warn");
        }
        let message = if let Some(reason) = &self.unreachable {
            details["reason"] = json!(reason);
            "unreachable"
        } else {
            let kept = log_entries(&self.unavailable);
            details["unavailable"] = json!(kept);
            if kept.len() < self.unavailable.len() {
                details["unavailableOmitted"] = json!(self.unavailable.len() - kept.len());
            }
            "probed"
        };
        json!({ "source": "bridge-health", "message": message, "details": details })
    }
}

/// The first whole entries that fit under runtime-log's 4,096-character detail bound, with a margin.
/// JavaScript measured the escaped JSON in UTF-16 code units.
fn log_entries(entries: &[Missing]) -> &[Missing] {
    const BUDGET: usize = 4_000;
    let mut size = 2;
    for (index, entry) in entries.iter().enumerate() {
        let encoded = json!(entry).to_string();
        size += encoded.encode_utf16().count() + usize::from(index > 0);
        if size > BUDGET {
            return &entries[..index];
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_distinct_features_and_core_flags_and_ignores_malformed_entries() {
        let (unavailable, core) = missing_capabilities(&json!({
            "ompVersion": "19.0.0",
            "unavailable": [
                {"feature": "goalBudget", "missing": ["x", 4]},
                {"feature": "goalBudget"},
                {"feature": 3},
                null,
                "btw"
            ],
        }));
        assert_eq!(
            unavailable,
            [Missing {
                feature: "goalBudget".into(),
                missing: vec!["x".into()]
            }]
        );
        assert!(!core);

        let (unavailable, core) = missing_capabilities(&json!({
            "unavailable": [{"feature": "jobs"}, {"feature": "relaunchResume", "core": true}]
        }));
        let features: Vec<_> = unavailable
            .iter()
            .map(|entry| entry.feature.as_str())
            .collect();
        assert_eq!(features, ["jobs", "relaunchResume"]);
        assert!(core);
        assert_eq!(
            missing_capabilities(&json!({"unavailable": [{"core": true}]})),
            (vec![], true)
        );
        for value in [
            Value::Null,
            json!({"unavailable": []}),
            json!({"unavailable": 1}),
        ] {
            assert_eq!(missing_capabilities(&value), (vec![], false));
        }
    }

    #[test]
    fn log_budget_uses_utf16_and_keeps_only_the_prefix_of_whole_entries() {
        let entries = [
            Missing {
                feature: "jobs".into(),
                missing: vec![format!("{}x", "🗂".repeat(1982))],
            },
            Missing {
                feature: "goal".into(),
                missing: vec![],
            },
        ];
        // The first entry and the brackets occupy exactly 4,000 UTF-16 units.
        assert_eq!(
            json!(&entries[..1]).to_string().encode_utf16().count(),
            4_000
        );
        assert_eq!(log_entries(&entries), &entries[..1]);
        // One more code unit drops the first entry and every later one with it.
        let mut oversized = entries;
        oversized[0].missing[0].push('x');
        assert!(log_entries(&oversized).is_empty());
    }
}
