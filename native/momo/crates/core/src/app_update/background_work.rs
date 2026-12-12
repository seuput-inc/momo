//! The background work an update restart would interrupt (`background-work.ts`): main asks every running omp's bridge
//! `composer.jobs` under its own deadline (it holds the live bridge handles it snapshotted for the quit) and hands the
//! answers here as they came; this tallies them. Each answer is `{"rows": …}`, the bridge's reply as it was, or null
//! for an omp whose request failed or timed out: that omp's work is not known, so it counts as running work
//! (`unknown`). A reply that is not a job list is no work.

use serde::Serialize;
use serde_json::Value;

use crate::server::{Registry, Reply, at_once};

/// `BackgroundWork` in `background-work.ts`.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundWork {
    /// Running `task` jobs: background subagents (a subagent's own nested subagents included).
    pub subagents: usize,
    /// Running background bash/eval jobs of the sessions themselves (a subagent's own shells go down with it).
    pub jobs: usize,
    /// The subagents' labels, in the tabs' job order.
    pub subagent_labels: Vec<String>,
    /// The shell and eval jobs' labels.
    pub job_labels: Vec<String>,
    /// Omps whose answer failed or did not come in time.
    #[serde(skip_serializing_if = "is_zero")]
    pub unknown: usize,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

impl BackgroundWork {
    fn has_work(&self) -> bool {
        self.subagents + self.jobs + self.unknown > 0
    }
}

/// The running work in one tab's `composer.jobs` rows; anything else the bridge sent is ignored.
pub fn summarize_job_rows(rows: &Value) -> BackgroundWork {
    let mut work = BackgroundWork::default();
    let Some(rows) = rows.as_array() else {
        return work;
    };
    for row in rows {
        let job = &row["job"];
        if row["kind"] != "job" || !job.is_object() || job["status"] != "running" {
            continue;
        }
        let label = job["label"].as_str().unwrap_or("").to_string();
        match job["type"].as_str() {
            Some("task") => work.subagent_labels.push(label),
            // `depth === 0` in TypeScript: a number equal to zero, never a missing depth.
            Some("bash" | "eval") if row["depth"].as_f64() == Some(0.0) => {
                work.job_labels.push(label)
            }
            _ => {}
        }
    }
    work.subagents = work.subagent_labels.len();
    work.jobs = work.job_labels.len();
    work
}

/// Every omp's work merged in the order main asked them; a part with no work adds nothing.
pub fn merge(parts: impl IntoIterator<Item = BackgroundWork>) -> BackgroundWork {
    let mut all = BackgroundWork::default();
    for part in parts.into_iter().filter(BackgroundWork::has_work) {
        all.subagents += part.subagents;
        all.jobs += part.jobs;
        all.unknown += part.unknown;
        all.subagent_labels.extend(part.subagent_labels);
        all.job_labels.extend(part.job_labels);
    }
    all
}

/// One omp's answer as main hands it: `{"rows": …}`, or null when its request failed or timed out.
fn answer_work(answer: &Value) -> BackgroundWork {
    if answer.is_object() {
        summarize_job_rows(&answer["rows"])
    } else {
        BackgroundWork {
            unknown: 1,
            ..BackgroundWork::default()
        }
    }
}

pub fn tally(answers: &[Value]) -> BackgroundWork {
    merge(answers.iter().map(answer_work))
}

/// Ask the exact live lane owned by the tab. A failed listing or bridge
/// counts as unknown in the manual restart dialog. The scheduler never probes.
pub(super) async fn desktop() -> BackgroundWork {
    use crate::pool::{self, CommandTarget};
    use crate::tools::run_pool;
    use serde_json::json;
    use std::time::Duration;

    async fn jobs(tab: &Value) -> Option<Value> {
        let win = run_pool("windowOfTab", json!({"tab":tab}))
            .await
            .ok()?
            .as_i64()?;
        let target =
            pool::ipc_command_target(Some(pool::DESKTOP), win, Some(tab.as_str()?.to_owned()))
                .await
                .ok()??;
        let CommandTarget::Local(_, lane) = target else {
            return None;
        };
        let raw = lane
            .bridge("composer.jobs", &json!({}), Duration::from_secs(3))
            .await
            .ok()??;
        let rows: Value = serde_json::from_str(raw.get()).ok()?;
        Some(json!({"rows":rows}))
    }

    let tabs = run_pool("runningBridges", json!({})).await.ok();
    let Some(tabs) = tabs.as_ref().and_then(Value::as_array) else {
        return tally(&[Value::Null]);
    };
    let mut answers = futures_util::future::join_all(
        tabs.iter()
            .map(|tab| async move { jobs(tab).await.unwrap_or_default() }),
    )
    .await;
    if crate::remote::devices::host_restart_busy() == Some(true) {
        // Hosted peers have a running indicator but no local bridge handle.
        answers.push(Value::Null);
    }
    tally(&answers)
}

pub fn register(registry: &mut Registry) {
    registry.add("backgroundWork.tally", |call| {
        at_once(call.params::<Value>().and_then(|params| {
            let answers = params["answers"].as_array().map_or(&[][..], Vec::as_slice);
            Reply::json(&tally(answers))
        }))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn job(kind: &str, label: &str, status: &str, depth: u32) -> Value {
        json!({"kind": "job", "depth": depth, "cancellable": true,
               "job": {"id": format!("{kind}:{label}"), "type": kind, "status": status, "label": label, "startTime": 1}})
    }

    fn running(kind: &str, label: &str) -> Value {
        job(kind, label, "running", 0)
    }

    fn work(rows: Value) -> Value {
        serde_json::to_value(summarize_job_rows(&rows)).unwrap()
    }

    #[test]
    fn counts_running_subagents_and_the_sessions_own_shells_and_evals_with_their_labels() {
        let rows = json!([
            running("task", "LayoutSplit"),
            running("task", "StreamFast"),
            running("bash", "dev server"),
            running("eval", "notebook"),
            job("task", "Old", "completed", 0),
            job("bash", "failed one", "failed", 0),
            {"kind": "agent", "agentId": "a1", "depth": 1},
        ]);
        assert_eq!(
            work(rows),
            json!({"subagents": 2, "jobs": 2, "subagentLabels": ["LayoutSplit", "StreamFast"],
                   "jobLabels": ["dev server", "notebook"]})
        );
    }

    #[test]
    fn leaves_a_subagents_own_shells_to_it_but_counts_a_subagent_nested_in_one() {
        let summary = summarize_job_rows(&json!([
            running("task", "Outer"),
            job("bash", "inner shell", "running", 1),
            job("task", "Nested", "running", 1),
            {"kind": "job", "job": {"type": "eval", "status": "running", "label": "no depth"}},
        ]));
        assert_eq!((summary.subagents, summary.jobs), (2, 0));
    }

    #[test]
    fn reads_anything_that_is_not_a_job_list_as_no_work() {
        let none = BackgroundWork::default();
        assert_eq!(summarize_job_rows(&Value::Null), none);
        assert_eq!(summarize_job_rows(&json!({"rows": []})), none);
        assert_eq!(
            summarize_job_rows(
                &json!([null, 3, {"kind": "job"}, {"kind": "job", "job": {"status": "running"}}])
            ),
            none
        );
        // A label that is not a string is an empty one; the work still counts.
        let summary = summarize_job_rows(
            &json!([{"kind": "job", "depth": 0, "job": {"type": "task", "status": "running", "label": 7}}]),
        );
        assert_eq!(summary.subagent_labels, vec![String::new()]);
    }

    #[test]
    fn tallies_every_omp_in_order_and_counts_a_failed_or_slow_one_as_unknown() {
        let answers = [
            Value::Null,
            json!({"rows": [running("task", "A"), running("bash", "C")]}),
            Value::Null,
            json!({"rows": "not rows"}),
            json!({}),
            json!({"rows": [running("task", "D")]}),
        ];
        assert_eq!(
            serde_json::to_value(tally(&answers)).unwrap(),
            json!({"subagents": 2, "jobs": 1, "subagentLabels": ["A", "D"], "jobLabels": ["C"], "unknown": 2})
        );
        assert_eq!(tally(&[]), BackgroundWork::default());
        assert_eq!(
            serde_json::to_value(tally(&[json!({"rows": []})])).unwrap(),
            json!({"subagents": 0, "jobs": 0, "subagentLabels": [], "jobLabels": []})
        );
    }
}
