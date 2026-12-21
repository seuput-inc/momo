//! One ephemeral, low-priority slot per worker. Ordinary mail keeps its durable
//! delivery rules. Taking this slot away also revokes a prompt in the lane queue.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::{Deref, DerefMut};
use std::sync::{Mutex, MutexGuard};

use serde_json::{Value, json};
use tokio::sync::watch;

use super::text::CheckRun;
use crate::agentctl::journal::items::{EvidenceStatus, ItemEvidence, ItemRecord, Items};
use crate::agentctl::rules::custody::BranchFacts;
use crate::relock::Relock;

pub(super) const MAX_CONTINUATIONS: usize = 3;

#[derive(Clone, PartialEq)]
pub(super) struct Assignment {
    pub id: String,
    pub generation: u64,
    version: u32,
    holder: Option<String>,
    session: Option<String>,
    pub spec: String,
    pub done_means: Option<String>,
    pub evidence: Vec<ItemEvidence>,
}

impl Assignment {
    pub fn of(item: &ItemRecord) -> Option<Self> {
        let work = item.work.as_ref()?;
        (work.authorized()
            && !work.review
            && item.status == "working"
            && item.wait.is_none()
            && item.question.is_none()
            && item.closed.is_none())
        .then(|| Self {
            id: item.id.clone(),
            generation: work.generation,
            version: item.version,
            holder: work.accepted_tab.clone(),
            session: work.session.clone(),
            spec: item.specification(),
            done_means: item.done_means.clone(),
            evidence: item
                .evidence
                .iter()
                .filter(|e| e.generation == work.generation)
                .cloned()
                .collect(),
        })
    }
}

// An item change can precede its board notification by several awaits.
// Revoke the ticket at the store boundary, while the changed binding is
// still protected. Reads and failed writes leave live siblings alone.
pub struct ItemsGuard<'a> {
    items: MutexGuard<'a, Items>,
    mailbox: &'a Mutex<Mailbox>,
    writing: bool,
}

impl<'a> ItemsGuard<'a> {
    pub(super) fn new(items: MutexGuard<'a, Items>, mailbox: &'a Mutex<Mailbox>) -> Self {
        Self {
            items,
            mailbox,
            writing: false,
        }
    }
}

impl Deref for ItemsGuard<'_> {
    type Target = Items;
    fn deref(&self) -> &Items {
        &self.items
    }
}

impl DerefMut for ItemsGuard<'_> {
    fn deref_mut(&mut self) -> &mut Items {
        self.writing = true;
        &mut self.items
    }
}

impl Drop for ItemsGuard<'_> {
    fn drop(&mut self) {
        if self.writing {
            self.cancel_stale_finishes();
        }
    }
}

impl ItemsGuard<'_> {
    // Publication also fences a check that captured the old assignment but
    // bound its ticket between the write and the board notification.
    pub(super) fn cancel_stale_finishes(&self) {
        let mut mailbox = self.mailbox.relock();
        let stale: Vec<_> = mailbox
            .pending
            .iter()
            .filter_map(|(tab, ticket)| {
                let bound = ticket.item.as_ref()?;
                let current = self.items.get(&bound.id).and_then(Assignment::of);
                (current.as_ref() != Some(bound)).then(|| tab.clone())
            })
            .collect();
        for tab in stale {
            mailbox.interrupt(&tab);
        }
    }
}

struct Ticket {
    item: Option<Assignment>,
    key: String,
    _live: watch::Sender<()>,
}

pub(super) enum Admission {
    Defer,
    Report,
    Drain(watch::Receiver<()>),
}

#[derive(Default)]
pub(super) struct Mailbox {
    pending: HashMap<String, Ticket>,
    fallback: HashMap<String, String>,
    pub plans: HashMap<String, HashMap<String, Plan>>,
}

impl Mailbox {
    pub fn bind(&mut self, tab: &str, item: Option<&Assignment>) {
        if let Some(ticket) = self.pending.get_mut(tab) {
            ticket.item = item.cloned();
        }
    }

    pub fn pending(&self, tab: &str) -> bool {
        self.pending.contains_key(tab)
    }

    pub fn offer(&mut self, tab: &str, key: &str) -> Admission {
        if self.pending(tab) {
            return Admission::Defer;
        }
        if self.fallback.get(tab).is_some_and(|done| done == key) {
            return Admission::Report;
        }
        let (live, admission) = watch::channel(());
        self.pending.insert(
            tab.to_owned(),
            Ticket {
                item: None,
                key: key.to_owned(),
                _live: live,
            },
        );
        Admission::Drain(admission)
    }

    pub fn interrupt(&mut self, tab: &str) {
        if let Some(ticket) = self.pending.remove(tab) {
            // A brief Stop, question or delivery also fences the next sweep
            // of this same ended turn, even before Checking has started.
            self.fallback.insert(tab.to_owned(), ticket.key);
        }
    }

    // A cancelled task must never remove its successor or restore a released tab.
    pub fn finish(&mut self, tab: &str, live: &watch::Receiver<()>, defer: bool) -> bool {
        if live.has_changed().is_err() {
            return false;
        }
        if defer {
            self.pending.remove(tab);
            false
        } else {
            self.interrupt(tab);
            true
        }
    }

    pub fn release(&mut self, tab: &str) -> bool {
        self.pending.remove(tab);
        self.fallback.remove(tab);
        self.plans.remove(tab).is_some()
    }
}

#[derive(Default)]
pub(super) struct Evidence {
    pub checks: BTreeMap<String, EvidenceStatus>,
    progress: BTreeSet<String>,
    failures: BTreeMap<String, (String, usize)>,
    last_failure: Option<String>,
}

impl Evidence {
    pub fn collect(ledger: Vec<ItemEvidence>, runs: Vec<CheckRun>) -> Self {
        let mut evidence = Self::default();
        let offset = ledger.len();
        for (index, row) in ledger.into_iter().enumerate() {
            evidence.record(row.command, row.status, "", index);
        }
        for (index, check) in runs.into_iter().enumerate() {
            let status = if check.passed {
                EvidenceStatus::Passed
            } else {
                EvidenceStatus::Failed
            };
            evidence.record(check.command, status, &check.tail, offset + index);
        }
        for (command, status) in &evidence.checks {
            if *status == EvidenceStatus::Passed {
                evidence.progress.insert(digest(&json!(["pass", command])));
            }
        }
        evidence.last_failure = evidence
            .failures
            .iter()
            .max_by_key(|(_, (_, index))| index)
            .map(|(command, _)| super::js::cut(command, 160));
        evidence
    }

    pub fn branch(&mut self, facts: BranchFacts) {
        for file in facts.files {
            self.progress
                .insert(digest(&json!([file.path, file.added, file.removed])));
        }
        if facts.commits_ahead > 0 {
            self.progress
                .insert(format!("commits:{}", facts.commits_ahead));
        }
    }

    fn record(&mut self, command: String, status: EvidenceStatus, tail: &str, index: usize) {
        if status == EvidenceStatus::Failed {
            // Keep runner output out of mail and prompts. Prefer a diagnostic
            // over volatile elapsed times and summary counts.
            let diagnostic = tail
                .lines()
                .map(str::trim)
                .find(|line| {
                    let lower = line.to_ascii_lowercase();
                    lower.contains("error") || lower.contains("failed") || lower.contains("panic")
                })
                .unwrap_or_default();
            self.failures.insert(
                command.clone(),
                (digest(&json!([command, diagnostic])), index),
            );
        } else {
            self.failures.remove(&command);
        }
        self.checks.insert(command, status);
    }
}

fn digest(value: &Value) -> String {
    crate::sha256_hex(value.to_string().as_bytes())
}

#[derive(Default, PartialEq, Debug)]
pub(super) enum Phase {
    #[default]
    Idle,
    Checking,
    Continuing,
    Replan,
    Halted(String),
}

#[derive(Default)]
pub(super) struct Plan {
    assignment: String,
    pub initial: String,
    turn: Option<u64>,
    pub phase: Phase,
    attempts: usize,
    replanned: bool,
    seen: BTreeSet<String>,
    failures: BTreeMap<String, usize>,
}

impl Plan {
    // A transcript reminder cannot start a new plan. Its dispatch, item
    // generation, goal and previous admission must still agree.
    pub fn begin(&mut self, assignment: String, turn: u64, reminders: usize) -> bool {
        if self.turn == Some(turn)
            || self.attempts != reminders
            || (!matches!(self.phase, Phase::Idle)
                && (self.assignment != assignment
                    || !matches!(self.phase, Phase::Continuing | Phase::Replan)))
        {
            return false;
        }
        self.assignment = assignment;
        self.turn = Some(turn);
        self.phase = Phase::Checking;
        true
    }

    pub fn advance(&mut self, evidence: &Evidence) -> &Phase {
        debug_assert_eq!(self.phase, Phase::Checking);
        // History spans the entire assignment. Seeing an old failed row again
        // is not another attempt when the worker made progress elsewhere.
        let failures: BTreeMap<_, _> = evidence.failures.values().cloned().collect();
        let repeated = failures
            .iter()
            .any(|(key, index)| self.failures.get(key).is_some_and(|old| index > old));
        let progress = failures.keys().any(|key| !self.failures.contains_key(key))
            || !evidence.progress.is_subset(&self.seen);
        self.seen.extend(evidence.progress.iter().cloned());
        self.failures = failures;
        let stagnant = self.attempts > 0 && (repeated || !progress);
        let limit = self.attempts >= MAX_CONTINUATIONS;
        self.phase = if limit || (stagnant && self.replanned) {
            let why = if limit {
                "continuation limit reached"
            } else if repeated {
                "same failure after replanning"
            } else {
                "no progress after replanning"
            };
            let fingerprint = digest(&json!([self.assignment, self.failures, self.seen]));
            let last = evidence.last_failure.as_ref().map_or_else(
                || "required work still unfinished".to_owned(),
                |command| format!("failed check {command}"),
            );
            Phase::Halted(format!(
                "Plan halted ({why}, fingerprint {}). {last}.",
                &fingerprint[..12]
            ))
        } else {
            self.attempts += 1;
            if stagnant {
                self.replanned = true;
                Phase::Replan
            } else {
                Phase::Continuing
            }
        };
        &self.phase
    }

    pub fn halted(&self, turn: Option<u64>) -> Option<String> {
        match &self.phase {
            Phase::Halted(reason) if self.turn == turn => Some(reason.clone()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_drain_cannot_consume_a_newer_ticket() {
        let mut mailbox = Mailbox::default();
        let Admission::Drain(old) = mailbox.offer("worker", "d1#1") else {
            panic!()
        };
        mailbox.interrupt("worker");
        let Admission::Drain(new) = mailbox.offer("worker", "d2#2") else {
            panic!()
        };
        assert!(!mailbox.finish("worker", &old, false));
        assert!(new.has_changed().is_ok());
        assert!(mailbox.pending("worker"));
        assert!(mailbox.finish("worker", &new, false));
        assert!(matches!(mailbox.offer("worker", "d2#2"), Admission::Report));
    }

    #[test]
    fn changed_failure_and_branch_progress_are_distinct_from_replaying_history() {
        let failure = |tail: &str| CheckRun {
            command: "cargo test".into(),
            passed: false,
            tail: tail.into(),
        };
        let mut plan = Plan::default();
        assert!(!plan.begin("goal".into(), 1, 1));
        assert!(plan.begin("goal".into(), 1, 0));
        let mut runs = vec![failure("error: build")];
        assert_eq!(
            plan.advance(&Evidence::collect(vec![], runs.clone())),
            &Phase::Continuing
        );
        assert!(!plan.begin("other".into(), 2, 1));
        assert!(!plan.begin("goal".into(), 1, 1));
        assert!(plan.begin("goal".into(), 2, 1));
        runs.push(failure("error: assertion"));
        assert_eq!(
            plan.advance(&Evidence::collect(vec![], runs.clone())),
            &Phase::Continuing
        );
        assert!(plan.begin("goal".into(), 3, 2));
        let mut next = Evidence::collect(vec![], runs);
        next.branch(serde_json::from_value(json!({
            "branch":"topic", "commitsAhead":1, "files":[{"path":"src/lib.rs","added":5,"removed":1}]
        })).unwrap());
        assert_eq!(plan.advance(&next), &Phase::Continuing);
    }
}
