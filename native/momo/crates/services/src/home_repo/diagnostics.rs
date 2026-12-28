//! Anonymous counters for one open binding. Recording a turn never waits
//! for Git or SQLite and never accepts arbitrary strings from a lane.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use momo_base::{clock::wall_ms, relock::Relock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::repository::{Binding, Local, SyncState};

/// Only anonymous counts are retained, even for rejected or skipped turns.
/// Events are independent of the number of Git commits in a curator batch.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LearningOutcome {
    NotSubmitted,
    AccessDenied,
    NoEvidence,
    Duplicates,
    Failed,
    Published,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Recent {
    since: u64,
    minutes: BTreeMap<u64, BTreeMap<LearningOutcome, u64>>,
}

impl Default for Recent {
    fn default() -> Self {
        Self {
            since: wall_ms(),
            minutes: BTreeMap::new(),
        }
    }
}

impl Recent {
    fn window(now: u64) -> std::ops::RangeInclusive<u64> {
        let minute = now / 60_000;
        minute.saturating_sub(12 * 60 - 1)..=minute
    }

    fn note(&mut self, now: u64, outcome: LearningOutcome, n: u64) {
        let range = Self::window(now);
        self.minutes.retain(|at, _| range.contains(at));
        self.since = self.since.min(now);
        let count = self
            .minutes
            .entry(*range.end())
            .or_default()
            .entry(outcome)
            .or_default();
        *count = count.saturating_add(n);
    }

    fn summary(&self, now: u64, pending: u64) -> Value {
        use LearningOutcome::*;
        let range = Self::window(now);
        let since = self.since.min(now).max(*range.start() * 60_000);
        let mut totals = BTreeMap::from([
            (NotSubmitted, 0u64),
            (AccessDenied, 0),
            (NoEvidence, 0),
            (Duplicates, 0),
            (Failed, 0),
            (Published, 0),
        ]);
        for (_, counts) in self.minutes.range(range) {
            for (&event, &value) in counts {
                let counter = totals.entry(event).or_default();
                *counter = counter.saturating_add(value);
            }
        }
        let mut data = json!(totals);
        data["since"] = json!(since);
        data["pending"] = json!(pending);
        data
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineEvent {
    CompletedTurn,
    TrackerPreserved,
    CheckVerified,
    CandidateCreated,
    MissingSessionGeneration,
    NoVerifiedCheck,
    UnsupportedCommand,
    NoReusableCandidate,
    EvidenceExpired,
    FirewallBlocked,
    WaitingForQuorum,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuorumReason {
    Offline,
    HeadMismatch,
    MembershipChanged,
    VoteRefused,
}

/// The last election observation, without a term, head, roster or actor.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuorumStatus {
    pub required_votes: usize,
    pub received_votes: usize,
    pub reason: Option<QuorumReason>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Counts {
    completed_turns: u64,
    tracker_preserved: u64,
    checks_verified: u64,
    candidates_created: u64,
    queued: u64,
    published: u64,
    rejected: u64,
    dropped_by_reason: BTreeMap<PipelineEvent, u64>,
    quorum_status: Option<QuorumStatus>,
    #[serde(skip)]
    wake_at: u64,
    #[serde(skip)]
    recent: Recent,
    #[serde(skip)]
    changed: bool,
}

impl Counts {
    fn note(&mut self, outcome: LearningOutcome, n: usize) {
        if n > 0 {
            self.recent.note(wall_ms(), outcome, n as u64);
            self.changed = true;
        }
    }

    fn increment(&mut self, event: PipelineEvent) {
        let count = match event {
            PipelineEvent::CompletedTurn => &mut self.completed_turns,
            PipelineEvent::TrackerPreserved => &mut self.tracker_preserved,
            PipelineEvent::CheckVerified => &mut self.checks_verified,
            PipelineEvent::CandidateCreated => &mut self.candidates_created,
            reason => self.dropped_by_reason.entry(reason).or_default(),
        };
        *count = count.saturating_add(1);
    }
}

/// Shared by the binding and its inbox, with no back reference to either.
#[derive(Clone, Default)]
pub(super) struct Pipeline(Arc<Mutex<Counts>>);

impl Pipeline {
    pub fn restore(&self, recent: Recent) {
        self.0.relock().recent = recent;
    }

    pub fn summary(&self, pending: u64) -> Value {
        self.0.relock().recent.summary(wall_ms(), pending)
    }

    pub fn outcome(&self, event: LearningOutcome) {
        self.0.relock().note(event, 1);
    }

    // The inbox lock serializes flushes. Never hold the lane's counters
    // lock over SQLite. An event arriving mid-write marks the next flush.
    pub fn flush(&self, save: impl FnOnce(&Recent) -> super::Result<()>) {
        let pending = {
            let mut counts = self.0.relock();
            if !std::mem::take(&mut counts.changed) {
                return;
            }
            counts.recent.clone()
        };
        if save(&pending).is_err() {
            self.0.relock().changed = true;
        }
    }

    pub fn schedule(&self, at: u64) {
        self.0.relock().wake_at = at;
    }

    pub fn record(&self, event: PipelineEvent) {
        self.0.relock().increment(event);
    }

    pub fn quorum(&self, status: QuorumStatus) {
        let mut counts = self.0.relock();
        if status.reason.is_some() {
            counts.increment(PipelineEvent::WaitingForQuorum);
        }
        counts.quorum_status = Some(status);
    }

    pub fn queued(&self) {
        let mut counts = self.0.relock();
        counts.queued = counts.queued.saturating_add(1);
    }

    pub fn published(&self, changed: usize) {
        let mut counts = self.0.relock();
        counts.published = counts.published.saturating_add(changed as u64);
        counts.note(LearningOutcome::Published, changed);
    }

    pub fn rejected(&self, reason: &str) {
        let mut counts = self.0.relock();
        counts.rejected = counts.rejected.saturating_add(1);
        counts.note(
            match reason {
                "forbidden" => LearningOutcome::AccessDenied,
                "invalid_evidence" | "evidence_expired" | "failed_check" => {
                    LearningOutcome::NoEvidence
                }
                _ => LearningOutcome::Failed,
            },
            1,
        );
        match reason {
            "invalid_evidence" | "evidence_expired" | "failed_check" => {
                counts.increment(PipelineEvent::EvidenceExpired);
            }
            "secret_detected" | "invalid_path" | "too_large" => {
                counts.increment(PipelineEvent::FirewallBlocked);
            }
            _ => {}
        }
    }
}

impl Binding {
    /// Only an authorized status or health read includes these details.
    pub fn pipeline_snapshot(&self, local: &Local) -> Value {
        let now = wall_ms();
        let next = if local.sync == SyncState::Blocked {
            None
        } else {
            local
                .inbox
                .remaining(now)
                .ok()
                .flatten()
                .map(|remaining| now.saturating_add(remaining.as_millis() as u64))
        };
        let counts = self.pipeline.0.relock();
        let mut data = json!(&*counts);
        // An eligible queue can still be waiting for the retry after a
        // failed ballot. Use the same wake as the background task.
        data["nextCuratorAt"] = json!(next.map(|at| at.max(counts.wake_at)));
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn learning_window_excludes_future_and_expired_buckets_and_contains_no_identifiers() {
        let mut recent = Recent::default();
        let half_day = 12 * 60 * 60_000;
        recent.note(half_day, LearningOutcome::NotSubmitted, 2);
        recent.note(half_day + 60_000, LearningOutcome::Failed, 1);
        assert_eq!(recent.summary(half_day, 0)["failed"], 0);
        assert_eq!(recent.summary(2 * half_day - 1, 0)["notSubmitted"], 2);
        let data = recent.summary(2 * half_day, 3);
        assert_eq!(
            data,
            json!({"since": half_day + 60_000,"pending":3,
            "notSubmitted":0, "accessDenied":0, "noEvidence":0,"duplicates":0, "failed":1, "published":0})
        );
        recent.note(3 * half_day, LearningOutcome::NoEvidence, 1);
        assert_eq!(recent.minutes.len(), 1);
    }
}
