//! Each revision's activity carries a position per worker and linked item.
//! Rows for one report are appended together. Persist the position with the
//! outcome, so a quit between item commit and delivery cannot double-score it.
use super::*;
use crate::agentctl::journal::{
    attachments::sha256_hex,
    items::{EvidenceSource, EvidenceStatus, ItemRecord},
    session_fates::FateState,
};
use crate::agentctl::service::home_repo::{ProofItem, digest_label};
use momo_services::home_repo::curator::Proposal;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Default, PartialEq, Deserialize, Serialize)]
pub(super) struct Cursor(BTreeMap<String, usize>);

#[derive(Clone, Deserialize, Serialize)]
pub(in crate::agentctl::service) struct Proof {
    item: ProofItem,
    index: usize,
    pub(super) report: String,
    /// Present only for a report that passed the home admission check.
    /// Skill attribution and older inbox records retain live-file checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verified: Option<String>,
}

struct CheckedReport {
    passes: Vec<String>,
    snapshot: String,
    corrected: bool,
    recovered: bool,
}

impl Proof {
    /// Keep the exact report, item specification, generation and checked
    /// inputs bound together. Read-time status changes after a merge and
    /// unrelated later review rows are not part of those inputs.
    fn snapshot(&self, item: &ItemRecord) -> Option<String> {
        let report = &item.evidence.get(self.index)?.report;
        let digest = sha256_hex(report.as_bytes());
        if digest != self.report && digest_label(&digest) != self.report {
            return None;
        }
        let rows = item
            .evidence
            .iter()
            .filter(|row| &row.report == report)
            .map(|r| (&r.source, r.generation, &r.run, &r.fingerprint, r.passed))
            .collect::<Vec<_>>();
        let bytes = serde_json::to_vec(&(
            item.specification(),
            item.evidence_generation(),
            report,
            rows,
        ))
        .ok()?;
        Some(digest_label(&sha256_hex(&bytes)))
    }

    fn checked_item(&self, control: &AgentControl) -> Option<CheckedReport> {
        let mut item = control.items().get(&self.item.0).cloned()?;
        let report = item.evidence.get(self.index)?.report.clone();
        if item.evidence.last()?.report != report {
            return None;
        }
        let worker = item.events.iter().rposition(|event| {
            event.kind == "worker"
                && event.actor == "bot"
                && event.report.as_ref() == Some(&report)
                && event.state.as_deref() == Some("done")
        })?;
        let corrected = item.events[..worker]
            .iter()
            .rev()
            .take_while(|event| event.kind != "worker")
            .any(episode::correction);
        let passes = item
            .evidence
            .iter()
            .filter(|row| {
                row.report == report
                    && row.source == EvidenceSource::Check
                    && row.fingerprint.is_some()
                    && row.passed == Some(true)
                    && crate::agentctl::service::text::verifies_work(&row.command)
            })
            .filter_map(|row| row.run.clone())
            .collect::<Vec<_>>();
        passes.last()?;
        // An unrelated real pass cannot certify a worker's invented claim.
        if item
            .evidence
            .iter()
            .any(|row| row.report == report && row.source != EvidenceSource::Check)
        {
            return None;
        }
        let snapshot = self.snapshot(&item)?;
        // The board retains all attempts. In this private copy only, don't
        // count the very failure that the checked repair superseded against it.
        let receipts = std::cell::LazyCell::new(momo_checks::check::Receipts::read);
        let attempts = item.evidence.len();
        item.evidence.retain(|row| {
            !(row.report == report
                && row.source == EvidenceSource::Check
                && row.passed == Some(false)
                && row
                    .run
                    .as_deref()
                    .is_some_and(|id| receipts.recovered_failure(id, &passes)))
        });
        (self.status_for(control, &item) == EvidenceStatus::Passed).then_some(CheckedReport {
            passes,
            snapshot,
            corrected,
            recovered: item.evidence.len() < attempts,
        })
    }

    pub(in crate::agentctl::service) fn verifies_home(&self, control: &AgentControl) -> bool {
        let Some(snapshot) = &self.verified else {
            return self.checked_item(control).is_some();
        };
        let Some(item) = control.items().get(&self.item.0).cloned() else {
            return false;
        };
        let state = control.host.state();
        if !state.enabled
            || item.status == "canceled"
            || item.work.as_ref().is_some_and(|w| w.revoked)
            || state.deleted_at_path(&item.session, None).is_some()
            || control
                .fates()
                .of(&item.session, None)
                .is_some_and(|f| f.state == FateState::Deleted)
            || self.snapshot(&item).as_ref() != Some(snapshot)
        {
            return false;
        }
        let report = &item.evidence[self.index].report;
        let Some(worker) = item.events.iter().rposition(|event| {
            event.kind == "worker"
                && event.actor == "bot"
                && event.report.as_ref() == Some(report)
                && event.state.as_deref() == Some("done")
        }) else {
            return false;
        };
        !item.events[worker + 1..]
            .iter()
            .any(|event| event.kind == "status" && event.text.as_deref() == Some("canceled"))
            && item.evidence[self.index..]
                .iter()
                .all(|row| &row.report == report || row.passed == Some(true))
    }

    pub(super) fn status(&self, control: &AgentControl) -> EvidenceStatus {
        let item = control.items().get(&self.item.0).cloned();
        let Some(item) = item else {
            return EvidenceStatus::Stale;
        };
        self.status_for(control, &item)
    }

    fn status_for(&self, control: &AgentControl, item: &ItemRecord) -> EvidenceStatus {
        let Some(row) = item.evidence.get(self.index) else {
            return EvidenceStatus::Stale;
        };
        let state = control.host.state();
        let deleted = |path: &str| {
            state.deleted_at_path(path, None).is_some()
                || control
                    .fates()
                    .of(path, None)
                    .is_some_and(|fate| fate.state == FateState::Deleted)
        };
        let source = item
            .events
            .iter()
            .find(|event| event.kind == "worker" && event.report.as_ref() == Some(&row.report))
            .and_then(|event| event.link.as_deref());
        if sha256_hex(row.report.as_bytes()) != self.report
            || item.status == "canceled"
            || item.work.as_ref().is_some_and(|w| w.revoked)
            || deleted(&item.session)
            || source.is_some_and(deleted)
            || item
                .work
                .as_ref()
                .and_then(|w| w.session.as_deref())
                .is_some_and(deleted)
        {
            return EvidenceStatus::Stale;
        }
        episode::report_status(item, &row.report)
    }
}

pub(in crate::agentctl::service) struct HomeReport {
    pub proof: Proof,
    pub passes: Vec<String>,
    pub candidate: Option<(Proposal, bool)>,
}

pub(in crate::agentctl::service) fn home_report_candidate(
    control: &AgentControl,
    tab: &ControlTab,
    report: &str,
    completion: super::Completion,
) -> Option<HomeReport> {
    let hash = sha256_hex(report.as_bytes());
    let (_, proofs) = Cursor::default().pending(control, tab, Some(report));
    let mut proof = proofs.into_iter().find(|proof| proof.report == hash)?;
    let checked = proof.checked_item(control)?;
    proof.verified = Some(checked.snapshot);
    proof.report = digest_label(&proof.report);
    // Only the current report can describe what this run verified. Neither
    // old worker subjects nor item comments can supply a missing technique.
    let mut candidate = super::distill(completion, checked.corrected, checked.recovered);
    if let Some((proposal, _)) = &mut candidate
        && let Some(source) = momo_checks::check::SessionCheck::edited_file(checked.passes.last()?)
    {
        proposal.applies_to.push(format!("file:{source}"));
    }
    Some(HomeReport {
        proof,
        passes: checked.passes,
        candidate,
    })
}

fn links(control: &AgentControl, tab: &ControlTab) -> Vec<String> {
    control.items().linking(
        std::iter::once(tab.tab_id.as_str())
            .chain(tab.session_path.as_deref())
            .chain(tab.former_ids.iter().map(String::as_str)),
        control.now(),
    )
}

impl Cursor {
    pub(super) fn start(control: &AgentControl, tab: &ControlTab) -> Self {
        let ids = links(control, tab);
        let items = control.items();
        Self(
            ids.into_iter()
                .filter_map(|id| {
                    let item = items.get(&id)?;
                    Some((sha256_hex(id.as_bytes()), item.evidence.len()))
                })
                .collect(),
        )
    }

    pub(super) fn pending(
        &mut self,
        control: &AgentControl,
        tab: &ControlTab,
        live: Option<&str>,
    ) -> (bool, Vec<Proof>) {
        let ids = links(control, tab);
        let linked = !ids.is_empty();
        let state = control.host.state();
        let items = control.items();
        let mut proofs = Vec::new();
        for id in ids {
            let Some(item) = items.get(&id) else { continue };
            if item.status == "canceled"
                || item.work.as_ref().is_some_and(|w| {
                    !w.authorized()
                        || super::super::items::work_tab(&state, w)
                            .is_none_or(|t| t.tab_id != tab.tab_id)
                })
            {
                continue;
            }
            let next = self.0.entry(sha256_hex(id.as_bytes())).or_default();
            while let Some(row) = item.evidence.get(*next) {
                let index = *next;
                let report = &row.report;
                *next += item.evidence[index..]
                    .iter()
                    .take_while(|r| &r.report == report)
                    .count();
                if owns_report(item, tab, report)
                    || (row.source == EvidenceSource::Review
                        && (item.work.is_some() || live == Some(report)))
                {
                    proofs.push(Proof {
                        item: ProofItem(id.clone()),
                        index,
                        report: sha256_hex(report.as_bytes()),
                        verified: None,
                    });
                }
            }
        }
        (linked, proofs)
    }
}

fn owns_report(item: &ItemRecord, tab: &ControlTab, report: &str) -> bool {
    item.events.iter().rev().any(|e| {
        e.kind == "worker"
            && e.report.as_deref() == Some(report)
            && e.link.as_ref().is_some_and(|link| {
                tab.session_path.as_ref() == Some(link)
                    || &tab.tab_id == link
                    || tab.former_ids.contains(link)
            })
    })
}
