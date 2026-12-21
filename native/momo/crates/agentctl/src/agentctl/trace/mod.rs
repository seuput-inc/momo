//! Bounded, in-memory decisions. Keep one trace per orchestration scope. The
//! caller owns its lifetime and synchronization. No disk, global log or text
//! fields, even on the error path.

use serde::Serialize;
use std::collections::VecDeque;

const CAPACITY: usize = 256;

/// Only hash the static bytes up to the compiler's cache boundary. A hash
/// supports equality checks, not anonymization of prompts or secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrefixHash(String);

impl PrefixHash {
    pub fn of(static_prefix: &[u8]) -> Self {
        Self(crate::sha256_hex(static_prefix))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Schedule {
    Fired,
    Duplicate,
    Expired,
    Deleted,
    RevalidationFailed,
}

/// Plan transitions without the assignment, evidence or halt reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Continuation {
    Checking,
    Continuing,
    Replan,
    Halted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum Decision {
    ToolSearch { hit: bool },
    CompletionEvidence { accepted: bool },
    FinishCheck { accepted: bool },
    Continuation { phase: Continuation },
    Turn { resume: bool },
    Memory { distilled: bool },
    Schedule { outcome: Schedule },
    CachePrefix { hash: PrefixHash },
}

#[derive(Clone, Debug, Serialize)]
pub struct Record {
    pub sequence: u64,
    #[serde(flatten)]
    pub decision: Decision,
}

#[derive(Default)]
pub struct DecisionTrace {
    records: VecDeque<Record>,
    sequence: u64,
}

impl DecisionTrace {
    pub fn record(&mut self, decision: Decision) {
        if self.records.len() == CAPACITY {
            self.records.pop_front();
        }
        self.sequence = self.sequence.saturating_add(1);
        self.records.push_back(Record {
            sequence: self.sequence,
            decision,
        });
    }

    /// Oldest first. A gap after the caller's cursor means records aged out.
    pub fn since(&self, after: u64) -> impl DoubleEndedIterator<Item = &Record> {
        self.records.iter().filter(move |row| row.sequence > after)
    }
}

#[cfg(test)]
mod eval;
#[cfg(test)]
mod tests;
