//! The memory watch's machine readings and process CPU windows, for stall diagnostics.
//! A replacement core can continue from the watch's last four listings. The independently
//! sampled Node CPU and the report already prepared for a lost core stay with its observer.
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};

use crate::memory::{Machine, Pressure, ProcessRow};
use crate::server::{Call, Fault, Registry, Reply, at_once};
use serde::Deserialize;
use serde_json::{Value, json};

const BASELINES: usize = 4;
const CPU_WINDOW_MS: i64 = 1_000;

#[derive(Deserialize)]
struct Pids {
    main: u32,
    host: Option<u32>,
    core: Option<u32>,
}

#[derive(Deserialize)]
struct Listing {
    at: i64,
    rows: Vec<ProcessRow>,
}

/// Keep the optional counters nested on this wire. Deserializing flattened
/// `memory::Reading` buffers decimals as maps with the shipped workspace's
/// serde_json/arbitrary_precision, so serde cannot read them back as f64.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reading {
    total_bytes: u64,
    available_bytes: u64,
    pressure: Pressure,
    machine: Machine,
}

#[derive(Deserialize)]
struct Sample {
    at: i64,
    cpus: u32,
    pids: Pids,
    omps: Vec<u32>,
    reading: Option<Reading>,
    rows: Option<Vec<ProcessRow>>,
    restore: Option<Vec<Listing>>,
}

struct Baseline {
    at: i64,
    times: HashMap<u32, u64>,
}

impl Baseline {
    fn new(at: i64, rows: &[ProcessRow]) -> Self {
        Self {
            at,
            times: rows
                .iter()
                .filter_map(|r| Some((r.pid, r.cpu_ms?)))
                .collect(),
        }
    }
}

#[derive(Clone, Copy)]
enum Role {
    Main,
    Host,
    Core,
    Workers,
    Omp,
}

fn role(
    row: &ProcessRow,
    by_pid: &HashMap<u32, &ProcessRow>,
    pids: &Pids,
    omps: &HashSet<u32>,
) -> Option<Role> {
    let mut current = row;
    // A PID can be reused before its former child ends. A cyclic ancestry has no role.
    let mut seen = HashSet::new();
    while seen.insert(current.pid) {
        if omps.contains(&current.pid) {
            return Some(Role::Omp);
        }
        if Some(current.pid) == pids.core {
            return Some(if current.pid == row.pid {
                Role::Core
            } else {
                Role::Workers
            });
        }
        if current.pid == pids.main {
            return Some(Role::Main);
        }
        if Some(current.pid) == pids.host {
            return Some(Role::Host);
        }
        current = by_pid.get(&current.ppid)?;
    }
    None
}

fn mb(bytes: u64) -> u64 {
    bytes / 1_048_576 + u64::from(bytes % 1_048_576 >= 524_288)
}

fn tenth(n: f64) -> f64 {
    (n * 10.0).round() / 10.0
}

fn memory(facts: &mut Value, reading: &Reading) {
    facts["availMB"] = json!(mb(reading.available_bytes));
    facts["totalMB"] = json!(mb(reading.total_bytes));
    facts["pressure"] = json!(reading.pressure);
    let m = &reading.machine;
    if let (Some(bytes), Some(limit)) = (m.commit_bytes, m.commit_limit_bytes)
        && limit > 0
    {
        facts["commitPct"] = json!((100.0 * bytes as f64 / limit as f64).round());
    }
    if let Some(swap) = m.swap_bytes {
        facts["swapMB"] = json!(mb(swap));
    }
    for (key, value) in [
        ("runQueue", m.run_queue),
        ("diskQueue", m.disk_queue),
        ("diskBusyPct", m.disk_busy_pct),
    ] {
        if let Some(value) = value {
            facts[key] = json!(tenth(value));
        }
    }
}

#[derive(Default)]
struct History(VecDeque<Baseline>);

impl History {
    fn remember(&mut self, at: i64, rows: &[ProcessRow]) {
        if self.0.len() == BASELINES {
            self.0.pop_front();
        }
        self.0.push_back(Baseline::new(at, rows));
    }

    fn sample(&mut self, sample: Sample) -> Value {
        let mut facts = json!({});
        if let Some(restore) = sample.restore {
            self.0.clear();
            for listing in restore {
                self.remember(listing.at, &listing.rows);
            }
        }
        if let Some(reading) = &sample.reading {
            memory(&mut facts, reading);
        }
        let Some(rows) = sample.rows else {
            facts["core"] = json!(if sample.reading.is_some() {
                "no processes"
            } else {
                "no answer"
            });
            return facts;
        };
        if sample.reading.is_none() {
            facts["core"] = json!("no reading");
        }
        let before = self
            .0
            .iter()
            .rev()
            .find(|s| sample.at.saturating_sub(s.at) >= CPU_WINDOW_MS);
        let by_pid = rows.iter().map(|row| (row.pid, row)).collect();
        let omps = sample.omps.iter().copied().collect();
        let mut bytes = 0;
        let mut used = [0u64; 5];
        for row in &rows {
            let Some(role) = role(row, &by_pid, &sample.pids, &omps) else {
                continue;
            };
            bytes += row.bytes;
            if let (Some(time), Some(before)) = (row.cpu_ms, before) {
                let was = before.times.get(&row.pid).copied().unwrap_or_default();
                // A count that fell belongs to a new occupant of that PID.
                used[role as usize] += time.checked_sub(was).unwrap_or(time);
            }
        }
        facts["ompCount"] = json!(
            sample
                .omps
                .iter()
                .filter(|p| by_pid.contains_key(p))
                .count()
        );
        facts["appMB"] = json!(mb(bytes));
        if let Some(before) = before
            && sample.cpus > 0
        {
            let wall = (sample.at - before.at) as f64 * f64::from(sample.cpus);
            let share = |ms: u64| json!(tenth(100.0 * ms as f64 / wall));
            facts["appCpuPct"] = share(used.iter().sum());
            facts["ompCpuPct"] = share(used[Role::Omp as usize]);
            if sample.pids.host.is_some() {
                facts["hostCpuPct"] = share(used[Role::Host as usize]);
            }
            if sample.pids.core.is_some() {
                facts["coreCpuPct"] = share(used[Role::Core as usize]);
                facts["workersCpuPct"] = share(used[Role::Workers as usize]);
            }
        }
        self.remember(sample.at, &rows);
        facts
    }
}

static WATCH: LazyLock<Mutex<History>> = LazyLock::new(Mutex::default);

fn sample(call: Call) -> Result<Reply, Fault> {
    let sample = call.params()?;
    Reply::json(&WATCH.lock().unwrap().sample(sample))
}

pub(super) fn register(registry: &mut Registry) {
    // Consume samples in receive order, even when the independent after-stall read
    // and the periodic watch complete together.
    registry.add("stats.machineSample", |c| at_once(sample(c)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, ppid: u32, cpu: u64) -> ProcessRow {
        ProcessRow {
            pid,
            ppid,
            bytes: 1_048_576,
            cpu_ms: Some(cpu),
            name: None,
        }
    }

    #[test]
    fn a_restarted_core_uses_the_older_window_and_counts_a_reused_pid_from_zero() {
        let sample = Sample {
            at: 5_010,
            cpus: 2,
            pids: Pids {
                main: 10,
                host: None,
                core: Some(11),
            },
            omps: vec![12],
            reading: None,
            restore: Some(vec![
                Listing {
                    at: 4_010,
                    rows: vec![row(12, 11, 4_000)],
                },
                Listing {
                    at: 5_000,
                    rows: vec![row(12, 11, 90)],
                },
            ]),
            rows: Some(vec![
                row(11, 10, 100),
                row(12, 11, 150),
                row(14, 15, 1_000),
                row(15, 14, 1_000),
            ]),
        };
        assert_eq!(
            History::default().sample(sample),
            json!({
                "core": "no reading", "appMB": 2, "ompCount": 1, "appCpuPct": 12.5,
                "ompCpuPct": 7.5, "coreCpuPct": 5.0, "workersCpuPct": 0.0
            })
        );
    }
}
