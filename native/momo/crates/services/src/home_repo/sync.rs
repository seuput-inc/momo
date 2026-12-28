//! Reconcile the previous receipt before preparing anything else. All network
//! calls and curator work run outside the local read/save lock.
use std::collections::BTreeSet;
use std::sync::MutexGuard;
use std::sync::atomic::Ordering;

use momo_base::relock::Relock;
use serde_json::Value;

use super::curator::{Claim, CuratorPort, DocumentEdit, Election, Engine, Phase, Submission};
use super::git::Prepared;
use super::inbox::{Edit, Origin, Publication};
use super::repository::{Binding, SyncState};
use super::service::Access;
use super::{Error, Result, firewall, index, templates};

mod refactor;

pub(super) struct Sync<'a> {
    pub access: &'a Access<'a>,
    pub port: &'a dyn CuratorPort,
    pub device: &'a str,
    pub background: bool,
}

enum Task<'a> {
    Owner,
    Revert {
        oid: &'a str,
        expected: &'a str,
    },
    Curator {
        claim: &'a Claim<'a>,
        edits: Vec<Edit>,
        engine: Engine,
    },
}

/// Serialize Git operations, but let an owner sync or revert during inference.
/// The journal's leader and the quorum still fence the outstanding batch.
struct Flight<'a> {
    binding: &'a Binding,
    held: Option<MutexGuard<'a, u64>>,
    asked: bool,
    refused_push: bool,
}

enum Advice {
    Rules,
    Apply(Engine, Vec<Edit>),
    Reject(Error),
}

impl<'a> Flight<'a> {
    fn start(binding: &'a Binding) -> Result<Self> {
        // Even a sync that leaves HEAD unchanged supersedes pending advice.
        // The UI generation also advances for unrelated queued proposals.
        let mut held = binding.flight.try_lock().map_err(|_| Error::CuratorBusy)?;
        *held = held.wrapping_add(1);
        Ok(Self {
            binding,
            held: Some(held),
            asked: false,
            refused_push: false,
        })
    }

    fn assist(&mut self, job: &Sync<'_>, claim: &Claim<'_>, healed: bool) -> Result<Advice> {
        // Never present observations to the verified-work adviser. Mixed
        // projects share a Git batch, never a model context.
        let project = claim
            .proposals
            .first()
            .and_then(|p| p.proposal.source_project());
        if self.asked
            || claim
                .proposals
                .iter()
                .any(|p| p.proposal.observation() || p.proposal.source_project() != project)
            || Engine::selected(job.port.model()) == Engine::Rules
        {
            return Ok(Advice::Rules);
        }
        let advice = self.unlocked(job, claim, || {
            job.port.assist(&claim.lease, &claim.proposals)
        })?;
        // Ordinary batches retain their rules fallback. A repaired proposal
        // has one shot: an unsafe answer is terminal for this proposal only.
        Ok(
            match advice.and_then(|advice| {
                let engine = Engine::selected(Some(advice.model));
                if engine == Engine::Rules {
                    return Err(Error::Forbidden);
                }
                self.binding
                    .validate_edits(advice.edits)
                    .map(|edits| Advice::Apply(engine, edits))
            }) {
                Ok(plan) => plan,
                Err(error) if healed && rejected(&error) => Advice::Reject(error),
                Err(_) => Advice::Rules,
            },
        )
    }

    /// No adviser holds the binding or Git flight lock. Fence its answer
    /// even when the call failed and the planner would fall back to rules.
    fn unlocked<T>(
        &mut self,
        job: &Sync<'_>,
        claim: &Claim<'_>,
        ask: impl FnOnce() -> T,
    ) -> Result<T> {
        self.asked = true;
        let binding = self.binding;
        let epoch = binding.epoch.load(Ordering::SeqCst);
        let sequence = *self.held.take().ok_or(Error::CuratorBusy)?;
        let advice = ask();
        self.held = Some(binding.flight.try_lock().map_err(|_| Error::CuratorBusy)?);

        binding.live(job.access)?;
        {
            let local = binding.local.relock();
            if self.held.as_deref() != Some(&sequence)
                || binding.epoch.load(Ordering::SeqCst) != epoch
                || !binding.verified.load(Ordering::Acquire)
                || local.sync != SyncState::Clean
                || local.inbox.dirty()?
                || local.inbox.get::<String>("head")?.as_ref() != Some(&claim.election.head)
            {
                return Err(Error::CuratorBusy);
            }
        }
        claim.check(Phase::Claim)?;
        binding.live(job.access)?;
        Ok(advice)
    }
}

impl Binding {
    fn verify(&self, job: &Sync<'_>) -> Result<()> {
        self.live(job.access)?;
        let verified = self
            .remote
            .identity(
                &self.identity.repo.repository,
                false,
                job.background,
                self.scope.clone(),
            )
            .and_then(|identity| {
                if identity != self.identity || !identity.repo.private {
                    Err(Error::Forbidden)
                } else {
                    Ok(())
                }
            });
        if let Err(failure @ (Error::Forbidden | Error::AuthRequired)) = &verified {
            self.verified.store(false, Ordering::Release);
            self.epoch.fetch_add(1, Ordering::SeqCst);
            let mut local = self.local.relock();
            local.sync = SyncState::Blocked;
            local.blocked = Some(failure.clone());
            local.inbox.put("blocked", failure)?;
        }
        verified?;
        self.live(job.access)?;
        let mut local = self.local.relock();
        if local.blocked.is_some() {
            local.inbox.remove("blocked")?;
            local.blocked = None;
        }
        Ok(())
    }

    /// A remote deletion or history rewrite is never permission to reset,
    /// recreate a branch or overwrite somebody else's work.
    fn fetch(&self, base: Option<&str>) -> Result<Option<String>> {
        self.git.check_destination()?;
        let latest = self.git.remote_head()?;
        if latest.as_deref() == base {
            return Ok(latest);
        }
        let Some(oid) = latest.as_deref() else {
            return Err(Error::RevisionConflict);
        };
        self.git.fetch(oid)?;
        if let Some(previous) = base
            && !self.git.contains(oid, previous)?
        {
            return Err(Error::RevisionConflict);
        }
        self.git.inspect_remote(&self.git.tree(base)?, oid)?;
        Ok(latest)
    }

    fn apply(&self, plan: &Publication, job: &Sync<'_>) -> Result<()> {
        self.live(job.access)?;
        let mut local = self.local.relock();
        let old: Option<String> = local.inbox.get("head")?;
        let confirmed = Publication {
            confirmed: true,
            ..plan.clone()
        };
        local.inbox.put("publication", &confirmed)?;
        self.git.install(old.as_deref(), &plan.oid, &plan.edits)?;
        local.inbox.installed(plan)?;
        local.sync = if local.inbox.dirty()? {
            SyncState::Pending
        } else {
            SyncState::Clean
        };
        local.error = None;
        self.bump();
        self.refresh(&mut local, false)?;
        Ok(())
    }

    fn acknowledge(&self, job: &Sync<'_>) -> Result<()> {
        let receipts = self.local.relock().inbox.unacknowledged()?;
        for (oid, keys) in receipts {
            self.live(job.access)?;
            if job.port.published(&self.id, &keys, &oid).is_ok() {
                self.local.relock().inbox.acknowledge(&oid)?;
            }
        }
        Ok(())
    }

    fn publish(&self, plan: &Publication, claim: Option<&Claim<'_>>, job: &Sync<'_>) -> Result<()> {
        let result = (|| {
            let (head, edits) = {
                let local = self.local.relock();
                (local.inbox.get::<String>("head")?, local.inbox.edits()?)
            };
            self.git
                .unchanged(head.as_deref(), &self.git.tree(head.as_deref())?, &edits)?;
            self.git.publication(plan.parent.as_deref(), &plan.oid)?;
            if let Some(claim) = claim {
                claim.check(Phase::Commit)?;
                claim
                    .port
                    .reserve(&claim.lease, &claim.election, &plan.oid)?;
            }
            self.git.check_destination()?;
            self.verify(job)?;
            if self.git.remote_head()? != plan.parent {
                return Err(Error::RevisionConflict);
            }
            if let Some(claim) = claim {
                claim.check(Phase::Publish)?;
            }
            if plan.origin == Origin::Refactor && !self.still_idle(job)? {
                return Err(Error::CuratorBusy);
            }
            self.live(job.access)
        })();
        if let Err(error) = result {
            self.local.relock().inbox.abandon(plan)?;
            return Err(error);
        }
        let push = self.git.push(&plan.oid);
        // Failure to receive a response says nothing about remote acceptance.
        // Read the branch again even after a successful push.
        let observed = self.git.remote_head();
        let accepted = match &observed {
            Ok(Some(head)) if head == &plan.oid => true,
            Ok(Some(head)) if Some(head) != plan.parent.as_ref() => {
                self.git.fetch(head)?;
                self.git.contains(head, &plan.oid)?
            }
            _ => false,
        };
        if accepted {
            return self.apply(plan, job);
        }
        self.local.relock().inbox.unknown(&plan.oid)?;
        let observed = observed?;
        if observed != plan.parent {
            self.local.relock().inbox.abandon(plan)?;
            return Err(Error::RevisionConflict);
        }
        if push == Err(Error::RemoteRejected)
            && plan.origin == Origin::Normal
            && !plan.keys.is_empty()
        {
            // The server may have rejected the write because its identity
            // or visibility changed during transport. Never extend a
            // pre-push verification across a refusal.
            self.git.check_destination()?;
            self.verify(job)?;
            self.local.relock().inbox.refused_push(&plan.oid)?;
        }
        push.and(Err(Error::RemoteRejected))
    }

    /// A new destination can receive a chain of individually sealed batches
    /// in one non-force push. Its entire history starts in this empty binding.
    pub fn publish_import(&self, tip: String, job: &Sync<'_>) -> Result<()> {
        self.git.check_destination()?;
        self.git.unchanged(None, &Default::default(), &[])?;
        self.git.inspect_remote(&Default::default(), &tip)?;
        self.verify(job)?;
        if self.git.remote_head()?.is_some() {
            return Err(Error::RevisionConflict);
        }
        self.live(job.access)?;
        let push = self.git.push(&tip);
        // A lost response is safe only when the server has our exact tip.
        if self.git.remote_head()?.as_ref() != Some(&tip) {
            return push.and(Err(Error::RevisionConflict));
        }
        self.verify(job)?;
        let plan = Publication {
            oid: tip,
            parent: None,
            confirmed: true,
            origin: Origin::Normal,
            edits: Vec::new(),
            keys: Vec::new(),
            curator: None,
        };
        self.apply(&plan, job)?;
        let _ = self
            .local
            .relock()
            .inbox
            .put("lastSyncAt", &momo_base::clock::wall_ms());
        self.live(job.access)
    }

    fn reconcile(&self, job: &Sync<'_>) -> Result<()> {
        let plan: Option<Publication> = self.local.relock().inbox.get("publication")?;
        let Some(plan) = plan else { return Ok(()) };
        if plan.confirmed {
            return self.apply(&plan, job);
        }
        let latest = self.fetch(plan.parent.as_deref())?;
        if let Some(head) = latest.as_deref()
            && self.git.contains(head, &plan.oid)?
        {
            return self.apply(&plan, job);
        }
        if latest == plan.parent && plan.keys.is_empty() {
            // Same parent, same exact recorded commit. Never mint a new commit
            // simply because a transport timed out or the process restarted.
            self.publish(&plan, None, job)
        } else {
            // A stale curator gets no second chance without a new election.
            self.local.relock().inbox.abandon(&plan)
        }
    }

    fn attempt(&self, job: &Sync<'_>, task: &Task<'_>) -> Result<()> {
        self.verify(job)?;
        {
            let mut local = self.local.relock();
            self.recover_save(&mut local)?;
            if !local.inbox.conflicts()?.is_empty() {
                return Err(Error::RevisionConflict);
            }
        }
        self.reconcile(job)?;
        self.acknowledge(job)?;
        let (base, saved) = {
            let local = self.local.relock();
            (local.inbox.get::<String>("head")?, local.inbox.edits()?)
        };
        let head = base.as_deref();
        let latest = self.fetch(head)?;
        let target = latest.as_deref();
        let tree = self.git.tree(head)?;
        self.git.unchanged(head, &tree, &saved)?;
        self.live(job.access)?;
        let mut revert = None;
        let mut lease = None;
        let mut keys = Vec::new();
        let mut curator = None;
        let mut origin = Origin::Normal;
        let message;
        let (edits, subject) = match task {
            Task::Owner if saved.is_empty() && target.is_none() => {
                (templates::seed(), "Initialize knowledge repository")
            }
            Task::Owner => (saved.clone(), "Update knowledge documents"),
            Task::Revert { oid, expected } => {
                if !saved.is_empty() || head != target || target != Some(*expected) {
                    return Err(Error::RevisionConflict);
                }
                revert = Some(*oid);
                origin = Origin::Revert;
                (Vec::new(), "Revert knowledge change")
            }
            Task::Curator {
                claim,
                edits,
                engine,
            } => {
                if !saved.is_empty() || head != target || target != Some(&claim.election.head) {
                    return Err(Error::RevisionConflict);
                }
                claim.check(Phase::Commit)?;
                keys = claim.election.keys.clone();
                curator = Some(engine.clone());
                lease = Some(*claim);
                self.local
                    .relock()
                    .inbox
                    .transition(claim, "prepared", "committing")?;
                if claim.proposals.is_empty() {
                    origin = Origin::Refactor;
                    (edits.clone(), "Organize existing knowledge")
                } else {
                    message = super::git::learning_message(&claim.proposals)?;
                    (edits.clone(), message.as_str())
                }
            }
        };
        let prepared = if edits.is_empty() && revert.is_none() {
            Prepared::Unchanged
        } else {
            self.git.prepare(head, target, &edits, revert, subject)?
        };
        let mut local = self.local.relock();
        self.live(job.access)?;
        if local.inbox.edits()? != saved || local.inbox.get::<IntentMarker>("writing")?.is_some() {
            return Err(Error::RevisionConflict);
        }
        match prepared {
            Prepared::Conflicts(conflicts) => {
                local.inbox.put("conflicts", &conflicts)?;
                Err(Error::RevisionConflict)
            }
            Prepared::Unchanged if head == target && saved.is_empty() && keys.is_empty() => {
                local.error = None;
                local.sync = SyncState::Clean;
                self.refresh(&mut local, false)?;
                Ok(())
            }
            Prepared::Unchanged if !keys.is_empty() && origin == Origin::Normal => {
                // No diff means no new revision to undo. Never assign the
                // owner's unrelated HEAD to a duplicate proposal.
                local.inbox.duplicates(&keys)
            }
            Prepared::Unchanged => {
                let oid = latest.ok_or(Error::RevisionConflict)?;
                let plan = Publication {
                    oid,
                    parent: base,
                    origin,
                    confirmed: true,
                    keys,
                    curator,
                    edits: saved,
                };
                local.inbox.record(&plan)?;
                drop(local);
                self.apply(&plan, job)
            }
            Prepared::Commit(oid) => {
                let plan = Publication {
                    oid,
                    parent: latest,
                    origin,
                    confirmed: false,
                    keys,
                    curator,
                    edits: saved,
                };
                local.inbox.record(&plan)?;
                drop(local);
                self.publish(&plan, lease, job)
            }
        }?;
        // A private identity alone cannot clear a prior block. The Git
        // destination and objects must have passed this sync as well.
        self.verified.store(true, Ordering::Release);
        Ok(())
    }

    fn prepare_edits(&self, claim: &Claim<'_>, proposals: &[Submission]) -> Result<Vec<Edit>> {
        self.validate_edits(claim.port.prepare(&claim.lease, proposals)?)
    }

    fn validate_edits(&self, proposals: Vec<DocumentEdit>) -> Result<Vec<Edit>> {
        let mut paths = BTreeSet::new();
        let mut edits = Vec::new();
        let mut size = 0usize;
        for edit in proposals {
            firewall::validate_file(&edit.path, edit.markdown.as_bytes())?;
            size = size.saturating_add(edit.markdown.len());
            firewall::check_batch(&edit.path, size)?;
            if !paths.insert(edit.path.clone()) {
                return Err(Error::Forbidden);
            }
            if edit.path == ".gitignore"
                || edit
                    .path
                    .rsplit('/')
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case("AGENTS.md"))
            {
                return Err(firewall::Reason::OwnerOnly.at(&edit.path));
            }
            let old = firewall::read(&self.git.root, &edit.path)?;
            if edit.expected_blob != old.as_deref().map(|text| firewall::blob(text.as_bytes())) {
                return Err(Error::RevisionConflict);
            }
            index::check_replacement(old.as_deref(), &edit.markdown).map_err(
                |error| match error {
                    Error::Forbidden => firewall::Reason::OwnerOnly.at(&edit.path),
                    other => other,
                },
            )?;
            edits.push(Edit {
                path: edit.path,
                text: Some(edit.markdown),
                resolved: None,
            });
        }
        if edits.is_empty() {
            return Err(Error::Forbidden);
        }
        self.local
            .relock()
            .index
            .validate_edits(&self.git.root, &edits)?;
        Ok(edits)
    }

    fn elect<'a>(
        &self,
        job: &Sync<'a>,
        head: String,
        keys: Vec<String>,
        mut proposals: Vec<Submission>,
    ) -> Result<Option<Claim<'a>>> {
        let mut election = Election {
            binding: self.id.clone(),
            device: job.device.to_owned(),
            head,
            keys,
        };
        self.live(job.access)?;
        // Other synchronized devices can finish an earlier leader's ambiguous
        // publication even if that leader is no longer available.
        for candidate in job.port.candidates(&election)? {
            if candidate.binding != self.id {
                return Err(Error::Forbidden);
            }
            let matched: Vec<_> = election
                .keys
                .iter()
                .filter(|key| candidate.keys.contains(key))
                .cloned()
                .collect();
            if !matched.is_empty()
                && self.git.has_object(&candidate.oid)?
                && self.git.contains(&election.head, &candidate.oid)?
            {
                self.live(job.access)?;
                if !proposals.is_empty() {
                    self.local
                        .relock()
                        .inbox
                        .already_published(&matched, &candidate.oid)?;
                }
                election.keys.retain(|key| !matched.contains(key));
            }
        }
        if election.keys.is_empty() {
            return Ok(None);
        }
        proposals.retain(|p| p.key().is_ok_and(|key| election.keys.contains(&key)));
        let lease = job.port.acquire(&election)?;
        Ok(Some(Claim {
            port: job.port,
            lease,
            election,
            proposals,
            invalid_evidence: Default::default(),
        }))
    }

    fn begin_claim(&self, job: &Sync<'_>, claim: &Claim<'_>) -> Result<()> {
        claim.check(Phase::Claim)?;
        self.live(job.access)?;
        {
            let mut local = self.local.relock();
            if local.sync != SyncState::Clean
                || local.inbox.dirty()?
                || local.inbox.get::<String>("head")?.as_ref() != Some(&claim.election.head)
            {
                return Err(Error::RevisionConflict);
            }
            local.inbox.claim(claim)?;
            local.inbox.transition(claim, "claimed", "validated")?;
        }
        self.live(job.access)
    }

    fn apply_claim(
        &self,
        job: &Sync<'_>,
        claim: &Claim<'_>,
        edits: Vec<Edit>,
        engine: Engine,
    ) -> Result<()> {
        self.local
            .relock()
            .inbox
            .transition(claim, "validated", "prepared")?;
        self.attempt(
            job,
            &Task::Curator {
                claim,
                edits,
                engine,
            },
        )
    }

    /// Ok(Some(error)) reports a terminal proposal refusal to the caller
    /// without putting a healthy repository into the blocked state.
    fn curate(&self, job: &Sync<'_>, flight: &mut Flight<'_>) -> Result<Option<Error>> {
        let (head, (proposals, healed)) = {
            let local = self.local.relock();
            if local.inbox.dirty()? || local.sync != SyncState::Clean {
                return Err(Error::RevisionConflict);
            }
            // Re-elect and revalidate the work, without billing a second
            // model call for a batch rejected by the transport.
            flight.asked |= local.inbox.retrying("queued")?;
            (
                local
                    .inbox
                    .get::<String>("head")?
                    .ok_or(Error::NotConnected)?,
                local.inbox.queued()?,
            )
        };
        if proposals.is_empty() {
            return Ok(None);
        }
        let keys = proposals
            .iter()
            .map(Submission::key)
            .collect::<Result<Vec<_>>>()?;
        let Some(claim) = self.elect(job, head, keys, proposals)? else {
            return Ok(None);
        };
        let outcome: Result<_> = (|| {
            self.begin_claim(job, &claim)?;
            let prepared = match flight.assist(job, &claim, healed)? {
                Advice::Apply(engine, edits) => Ok((engine, edits)),
                Advice::Reject(error) => Err(error),
                Advice::Rules => self
                    .prepare_edits(&claim, &claim.proposals)
                    .map(|edits| (Engine::Rules, edits)),
            };
            let (engine, edits) = match prepared {
                Err(mut refusal) if rejected(&refusal) => {
                    // A refusal belongs to a proposal, not to the binding. Replay
                    // prefixes only on failure to find the first addition that
                    // fails preflight, including conflicts within this batch.
                    let mut index = claim.proposals.len() - 1;
                    for end in 1..claim.proposals.len() {
                        claim.check(Phase::Claim)?;
                        self.live(job.access)?;
                        match self.prepare_edits(&claim, &claim.proposals[..end]) {
                            Err(error) if rejected(&error) => {
                                refusal = error;
                                index = end - 1;
                                break;
                            }
                            result => {
                                result?;
                            }
                        }
                    }
                    claim.check(Phase::Claim)?;
                    self.live(job.access)?;
                    return Ok(Some((index, refusal)));
                }
                result => result?,
            };
            self.apply_claim(job, &claim, edits, engine)?;
            Ok(None)
        })();
        let withheld = claim
            .invalid_evidence
            .get()
            .is_some_and(|i| job.port.private_submission(&claim.proposals[i]));
        let mut local = self.local.relock();
        local.inbox.release(&claim)?;
        // Only this flight's refused curator push may keep the binding
        // usable. An old receipt cannot mask a later verification failure.
        if matches!(outcome, Err(Error::RemoteRejected)) {
            flight.refused_push = local.inbox.retrying("unknown")?;
        }
        if matches!(outcome, Err(Error::Forbidden))
            && let Some(index) = claim.invalid_evidence.get()
        {
            let key = &claim.election.keys[index];
            if withheld {
                local
                    .inbox
                    .quarantine(key, claim.proposals[index].proposal.kind, "forbidden")?;
            } else {
                local.inbox.reject(key, "invalid_evidence")?;
            }
            return Ok(Some(Error::Forbidden));
        }
        if let Some((index, error)) = outcome? {
            local
                .inbox
                .reject(&claim.election.keys[index], error.code())?;
            return Ok(Some(error));
        }
        Ok(None)
    }

    fn sync_curator(&self, job: &Sync<'_>, flight: &mut Flight<'_>) -> Result<Option<Error>> {
        for attempt in 0..3 {
            let head = self.local.relock().inbox.get::<String>("head")?;
            match self.curate(job, flight) {
                Err(Error::RevisionConflict) if attempt < 2 => {
                    if self.local.relock().inbox.dirty()? {
                        return Err(Error::RevisionConflict);
                    }
                    // The lease and the proposal refer to the previous head.
                    // Reconcile before electing again, never re-use those edits.
                    self.attempt(job, &Task::Owner)?;
                    if self.local.relock().inbox.get::<String>("head")? == head {
                        return Err(Error::RevisionConflict);
                    }
                }
                result => return result,
            }
        }
        Err(Error::RevisionConflict)
    }

    pub fn sync(&self, job: &Sync<'_>, request: &Value) -> Result<usize> {
        let mut flight = Flight::start(self)?;
        let mut rejection = None;
        let mut refactored = 0;
        if !job.background {
            self.local.relock().idle = None;
        }
        let outcome = (|| {
            if request["op"] == "revert" {
                let oid = request["oid"].as_str().ok_or(Error::InvalidPath)?;
                let expected = request["expectedHead"]
                    .as_str()
                    .ok_or(Error::RevisionConflict)?;
                return self.attempt(job, &Task::Revert { oid, expected });
            }
            for attempt in 0..3 {
                match self.attempt(job, &Task::Owner) {
                    Err(Error::RevisionConflict) if attempt < 2 => {
                        let state = self.local.relock();
                        if !state.inbox.conflicts()?.is_empty() {
                            return Err(Error::RevisionConflict);
                        }
                    }
                    result => {
                        result?;
                        break;
                    }
                }
            }
            if request["op"] == "runCurator"
                || (job.background && self.local.relock().inbox.due()?)
            {
                self.local.relock().idle = None;
                rejection = self.sync_curator(job, &mut flight)?;
                self.acknowledge(job)?;
            } else if request["op"] == "runRefactor" || job.background {
                refactored = self.refactor(job, &mut flight)?;
                if refactored != 0 {
                    self.acknowledge(job)?;
                }
            }
            Ok(())
        })();
        let mut state = self.local.relock();
        if outcome.is_ok() {
            // A failed status write must never turn a completed publication into a failed sync.
            let _ = state.inbox.put("lastSyncAt", &momo_base::clock::wall_ms());
        }
        if let Err(error) = &outcome {
            state.idle = None;
            if matches!(error, Error::Offline | Error::RevisionConflict)
                && state.blocked.is_none()
                && self.watcher.relock().is_none()
            {
                // Also cover network drives without a usable native file watch.
                self.refresh(&mut state, false)?;
            }
            if *error != Error::CuratorBusy {
                state.error = Some(error.clone());
                state.sync = match error {
                    Error::Offline => SyncState::Offline,
                    Error::RevisionConflict => SyncState::Conflict,
                    Error::DiskFull => SyncState::Pending,
                    Error::RemoteRejected
                        if flight.refused_push
                            && state.blocked.is_none()
                            && self.verified.load(Ordering::Acquire) =>
                    {
                        SyncState::Pending
                    }
                    _ => {
                        if self.verified.swap(false, Ordering::AcqRel) {
                            self.epoch.fetch_add(1, Ordering::SeqCst);
                        }
                        SyncState::Blocked
                    }
                };
            }
        }
        state.inbox.flush_outcomes();
        self.bump();
        outcome.and(rejection.map_or(Ok(refactored), Err))
    }
}

fn rejected(error: &Error) -> bool {
    matches!(
        error,
        Error::Forbidden
            | Error::SecretDetected
            | Error::TooLarge
            | Error::InvalidPath
            | Error::Firewall(_)
    )
}

type IntentMarker = serde::de::IgnoredAny;
