//! Anonymous counters for one open binding. Recording a turn never waits
//! for Git or SQLite and never accepts arbitrary strings from a lane.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use momo_base::{clock::wall_ms, relock::Relock};
use serde::Serialize;
use serde_json::{Value, json};

use super::repository::{Binding, Local, SyncState};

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
}

impl Counts {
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
    }

    pub fn rejected(&self, reason: &str) {
        let mut counts = self.0.relock();
        counts.rejected = counts.rejected.saturating_add(1);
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
