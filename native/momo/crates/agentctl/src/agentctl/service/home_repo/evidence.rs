//! Model citations are claims. Only the native host can attach evidence to
//! the local submission. Check it again on each commit and publish fence.
use super::{
    AgentControl, ControlTab, HomeAccess, HomeTurn, ProofItem, ResumeHandle, capabilities, window,
};
use crate::agentctl::service::{
    text::{check_invocation, verifies_work},
    work::skills,
};
use momo_base::sha256_hex;
use momo_checks::check::{Receipt, Receipts};
use momo_services::home_repo::{
    Error, PipelineEvent, Result,
    curator::{Admission, Kind, Proposal, Submission},
};
use momo_services::upkeep::distill::{DigestPrompt, parse_proposals};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Attestation {
    worker: Option<(ProofItem, u64)>,
    web: Option<(i64, String)>,
    /// One-way local identifiers allow a privacy change to veto a queued
    /// submission after the originating tab has closed. Never persist a path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    visibility: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    execution: Option<String>,
    proof: Proof,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Proof {
    /// Exact runs issued to this lane, still current for their input files.
    Checks {
        tag: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        runs: Vec<String>,
    },
    /// A complete worker report checked against its inputs before sealing.
    Report(skills::Proof),
    /// A structured conclusion from a successful native turn, not a check.
    Observation {
        key: String,
        worker_snapshot: Option<(String, usize)>,
    },
    /// The lane tracker observed the failure or correction, the edit and
    /// a successful matching rerun. No model-facing path accepts this tag.
    Recovery(String),
}

fn execution(run: &str) -> String {
    super::digest_label(&sha256_hex(run.as_bytes())[..32])
}

fn journal_key(handle: &ResumeHandle) -> Option<String> {
    let id = handle.journal_id()?;
    Some(execution(&crate::sessions::journal_ref(
        handle.backend,
        &id,
    )))
}

/// An owner instruction belongs to the conversation even when there is no
/// learning turn or verified Git binding. Only the lane supplies identities.
#[derive(Default)]
pub(crate) struct SessionPrivacy {
    home: std::sync::Weak<super::HomeRepo>,
    previous: Option<String>,
    before_name: Option<bool>,
}

impl SessionPrivacy {
    /// Resolve only the local flag store. A first prompt can precede the
    /// pool's session path, and a switch can precede its new backend. This
    /// lookup must never grant a HomeTurn, read documents or submit work.
    pub(crate) fn attach(&mut self, lane: &str) {
        use crate::relock::Relock;
        if !self.waiting() || self.home.upgrade().is_some() {
            return;
        }
        let instances = super::super::INSTANCES.relock();
        let mut homes = instances.values().filter_map(|control| {
            let local = control.host.state().tabs.iter().any(|tab| {
                !tab.viewing && tab.device.is_none() && tab.lane_tab.as_deref() == Some(lane)
            });
            if !local || control.host.port().is_closed() {
                return None;
            }
            Some(&control.home.connection.get()?.home)
        });
        if let Some(home) = homes.next()
            && homes.next().is_none()
        {
            self.home = std::sync::Arc::downgrade(home);
        }
    }

    pub(crate) fn waiting(&self) -> bool {
        self.previous.is_some() || self.before_name.is_some()
    }

    pub(crate) fn leave(&mut self, handle: &ResumeHandle) {
        // If the pool has not published the lane yet, a provisional ID
        // must not displace the original source before we can read it.
        if self.previous.is_none() {
            self.previous = journal_key(handle);
        }
    }

    pub(crate) fn leave_stock(&mut self, path: &str) {
        self.previous.get_or_insert_with(|| execution(path));
    }

    pub(crate) fn request(&mut self, lane: &str, change: Option<bool>) {
        self.before_name = change.or(self.before_name);
        self.attach(lane);
    }

    pub(crate) fn named(&mut self, handle: &ResumeHandle) {
        if self.waiting()
            && let Some(key) = journal_key(handle)
        {
            self.apply(&key);
        }
    }

    pub(crate) fn stock_named(&mut self, path: &str) {
        if self.waiting() {
            self.apply(&execution(path));
        }
    }

    fn apply(&mut self, key: &str) {
        let Some(home) = self.home.upgrade() else {
            return;
        };
        // Copy only a veto. Older queued proposals still consult the old
        // key, even if the user later opts in on the new one.
        if self.before_name.is_none()
            && let Some(old) = self.previous.as_deref().filter(|old| *old != key)
        {
            let Ok(private) = home.session_private(old, None) else {
                return;
            };
            self.before_name = private.then_some(true);
        }
        self.previous = None;
        if let Some(change) = self.before_name.take() {
            let _ = home.session_private(key, Some(change));
        }
    }
}

fn visibility(caller: &ControlTab) -> Vec<String> {
    let Some(path) = caller.session_path.as_deref() else {
        return Vec::new();
    };
    let mut ids = vec![execution(path)];
    if let Some(handle) = super::super::work::effective_native_handle(caller, path)
        && let Some(key) = journal_key(&handle)
    {
        ids.push(key);
    }
    ids
}

impl AgentControl {
    /// Privacy belongs to the local profile, even before the owner connects a repo.
    /// Never grant access to the parent's documents or copy its session path.
    pub(in crate::agentctl::service) fn private_opener(&self, caller: &ControlTab) -> bool {
        if caller.device.is_some() {
            return false;
        }
        self.home.connection.get().is_some_and(|connection| {
            visibility(caller)
                .last()
                .is_some_and(|key| connection.home.session_private(key, None) != Ok(false))
        })
    }

    pub(in crate::agentctl::service) fn inherit_home_veto(&self, child: &ControlTab) -> Result<()> {
        let home = &self.home.connection.get().ok_or(Error::NotConnected)?.home;
        let key = visibility(child).pop().ok_or(Error::Forbidden)?;
        home.session_private(&key, Some(true))?;
        Ok(())
    }
}

impl HomeTurn {
    /// Use the same local identity as queued proofs. Prefer the backend's
    /// journal reference over a provider ID that another backend could reuse.
    pub(crate) fn session_private(&self, change: Option<bool>) -> Result<bool> {
        let key = self
            .named
            .as_ref()
            .and_then(journal_key)
            .or_else(|| visibility(&self.caller).pop())
            .ok_or(Error::Forbidden)?;
        self.home.session_private(&key, change)
    }
}

fn visible(control: &AgentControl, ids: &[String]) -> Result<bool> {
    let Some(session) = ids.last() else {
        return Ok(true); // Existing local receipts predate visibility pins.
    };
    let state = control.host.state();
    if state.tabs.iter().any(|tab| {
        tab.device.is_none() && tab.hidden && visibility(tab).iter().any(|id| ids.contains(id))
    }) {
        return Ok(false);
    }
    let home = &control
        .home
        .connection
        .get()
        .ok_or(Error::CuratorBusy)?
        .home;
    if home
        .session_private(session, None)
        .map_err(|_| Error::CuratorBusy)?
    {
        return Ok(false);
    }
    if let Some(file) = state.prefs_file.as_deref() {
        let hidden =
            crate::sessions::ipc::peer::hidden_paths(file).map_err(|_| Error::CuratorBusy)?;
        if hidden.iter().any(|path| ids.contains(&execution(path))) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn check_runs(
    tag: &str,
    scope: Option<&str>,
    claims: &[String],
    by_id: bool,
) -> Result<Vec<String>> {
    let receipts = Receipts::read();
    let runs = receipts.for_lane(tag, scope);
    matching_runs(&runs, claims, by_id, |run| {
        receipts.files_match(&run.id, run.fingerprint.as_deref())
    })
}

fn matching_runs(
    runs: &[Receipt],
    claims: &[String],
    by_id: bool,
    current: impl Fn(&Receipt) -> bool,
) -> Result<Vec<String>> {
    if claims.is_empty() || claims.len() > 8 {
        return Err(Error::NoVerifiedCheck);
    }
    let mut verified = Vec::new();
    for claim in claims {
        let citation = check_invocation(claim).ok_or(Error::NoVerifiedCheck)?;
        // A wrapper citation specifically names a CLI execution. Ordinary
        // commands can also cite the lane's corresponding foreground run.
        let cli = matches!(citation, std::borrow::Cow::Owned(_));
        let index = runs
            .iter()
            .rposition(|run| {
                (!cli || !run.id.starts_with("shell-"))
                    && (run.id == citation || (!by_id && run.command == citation))
            })
            .ok_or(Error::NoVerifiedCheck)?;
        let run = &runs[index];
        // An explicit id must not sidestep a later failed, incomplete or
        // stale run of the same command observed through the other path.
        if !verifies_work(&run.command) {
            return Err(Error::NoVerifiedCheck);
        }
        for later in runs[index..]
            .iter()
            .rev()
            .filter(|later| later.command == run.command)
        {
            match later.passed {
                Some(false) => return Err(Error::FailedCheck),
                None => return Err(Error::NoVerifiedCheck),
                Some(true) if later.stale || later.fingerprint.is_none() => {
                    return Err(Error::EvidenceExpired);
                }
                Some(true) => {}
            }
        }
        if !current(run) {
            return Err(Error::EvidenceExpired);
        }
        verified.push(run.id.clone());
    }
    Ok(verified)
}

pub(super) fn private_submission(control: &AgentControl, submission: &Submission) -> Result<bool> {
    let Ok(attestation) = serde_json::from_str::<Attestation>(&submission.proof) else {
        // Missing proof is invalid evidence, not an owner privacy withdrawal.
        return Ok(false);
    };
    Ok(!visible(control, &attestation.visibility)?)
}

pub(super) fn valid(control: &AgentControl, submission: &Submission) -> bool {
    if !control.host.state().enabled || control.host.port().is_closed() {
        return false;
    }
    let Ok(attestation) = serde_json::from_str::<Attestation>(&submission.proof) else {
        return false;
    };
    if submission.proposal.observation() != matches!(attestation.proof, Proof::Observation { .. }) {
        return false;
    }
    let worker = attestation
        .worker
        .map(|(ProofItem(id), generation)| (id, generation));
    if let Some((id, generation)) = &worker
        && !control.items().get(id).is_some_and(|item| {
            item.status != "canceled"
                && item
                    .work
                    .as_ref()
                    .is_some_and(|work| !work.revoked && work.generation == *generation)
                && match &attestation.proof {
                    Proof::Observation {
                        worker_snapshot: Some((spec, index)),
                        ..
                    } => {
                        super::digest_label(&item.specification()) == *spec
                            && item
                                .evidence
                                .get(*index..)
                                .is_some_and(|rows| rows.iter().all(|row| row.passed == Some(true)))
                    }
                    Proof::Observation { .. } => false,
                    _ => true,
                }
        })
    {
        return false;
    }
    if let Some((win, owner)) = attestation.web {
        let matches = |pin: &str| super::digest_label(&sha256_hex(pin.as_bytes())) == owner;
        let Some(check) = control.home.window.get() else {
            return false;
        };
        let granted = match check(win, true) {
            Ok(pin) => matches(&pin),
            Err(Error::AgentDenied(super::AgentDenial::PeerWindow)) => {
                let state = control.host.state();
                state.tabs.iter().any(|tab| {
                    super::window_id(&state, tab, true) == Some(win)
                        && super::current(control, tab, &worker)
                        && super::hosted::pin(control, &state, tab, win)
                            .is_ok_and(|pin| matches(&pin))
                })
            }
            _ => false,
        };
        if !granted {
            return false;
        }
    }
    match attestation.proof {
        Proof::Checks { tag, scope, runs } => {
            check_runs(&tag, scope.as_deref(), &runs, true).is_ok()
        }
        Proof::Report(proof) => proof.verifies_home(control),
        Proof::Observation {
            key,
            worker_snapshot,
        } => {
            let p = &submission.proposal;
            attestation.execution.is_none()
                && !attestation.visibility.is_empty()
                && worker.is_some() == worker_snapshot.is_some()
                && matches!(p.kind, Kind::Reference | Kind::Decision | Kind::Playbook)
                && p.suggested_links.is_empty()
                && p.applies_to.len() == 1
                && p.source_project().is_some()
                && submission
                    .key()
                    .is_ok_and(|actual| super::digest_label(&actual) == key)
        }
        Proof::Recovery(key) => submission
            .key()
            .is_ok_and(|actual| super::digest_label(&actual) == key),
    }
}

impl HomeAccess {
    fn worker_pin(&self) -> Option<(ProofItem, u64)> {
        self.assignment
            .clone()
            .map(|(id, generation)| (ProofItem(id), generation))
    }

    /// A direct proposal can precede the final report. Upgrade it only
    /// when every cited run is in the worker's verified completion.
    async fn seal_report(&self, proof: skills::Proof, passes: Vec<String>) -> Result<()> {
        if !(self.write)()
            || capabilities::approval(&self.control, &self.caller).await
                == crate::agent::ApprovalMode::ReadOnly
        {
            return Err(Error::Forbidden);
        }
        let ctx = self.clone();
        tokio::task::spawn_blocking(move || {
            let source = format!("host-{}", super::digest_label(&ctx.owner));
            let worker = ctx.worker_pin();
            ctx.home
                .seal_queued(&ctx.binding, &source, &ctx.write, |raw| {
                    let mut attestation = serde_json::from_str::<Attestation>(raw).ok()?;
                    if attestation.worker != worker {
                        return None;
                    }
                    match &attestation.proof {
                        Proof::Checks { tag, scope, runs }
                            if Some(tag) == ctx.caller.process_tag.as_ref()
                                && scope
                                    .as_ref()
                                    .is_none_or(|s| Some(s) == ctx.shell_scope.as_ref())
                                && !runs.is_empty()
                                && runs.iter().all(|id| passes.contains(id)) => {}
                        Proof::Recovery(_)
                            if attestation.execution.as_ref().is_some_and(|run| {
                                passes.iter().any(|id| execution(id) == *run)
                            }) => {}
                        _ => return None,
                    }
                    attestation.proof = Proof::Report(proof.clone());
                    serde_json::to_string(&attestation).ok()
                })
        })
        .await
        .map_err(|_| Error::Forbidden)?
    }

    async fn submit(
        &self,
        mut proposal: Proposal,
        proof: Option<Proof>,
        priority: bool,
        digest: Option<&str>,
        run: Option<&str>,
    ) -> Result<(String, Option<String>)> {
        let visibility = visibility(&self.caller);
        if !(self.write)()
            || !visible(&self.control, &visibility)?
            || capabilities::approval(&self.control, &self.caller).await
                == crate::agent::ApprovalMode::ReadOnly
            || proposal.applies_to.iter().any(|tag| !scope_allowed(tag))
        {
            return Err(Error::Forbidden);
        }
        // Only native global saves can submit skills without a project.
        let global =
            proof.is_none() && proposal.kind == Kind::Skill && proposal.suggested_links.is_empty();
        if !global {
            proposal
                .applies_to
                .push(format!("project/{}", self.project));
        }
        let mut admission = Admission::from(Submission {
            proposal,
            source: format!("host-{}", super::digest_label(&self.owner)),
            proof: "pending".into(),
        });
        let win = self
            .control
            .host
            .state()
            .window_of
            .get(&self.caller.tab_id)
            .and_then(|v| v.parse::<i64>().ok())
            .ok_or(Error::Forbidden)?;
        let web = if win < 0 {
            let pin = window(&self.control, &self.caller, true).ok_or(Error::Forbidden)?;
            Some((win, super::digest_label(&sha256_hex(pin.as_bytes()))))
        } else {
            None
        };
        let mut learned = None;
        if let Admission::Ready { submission, .. } = &mut admission {
            if let Some(query) = digest {
                validate_digest(query, &mut submission.proposal)?;
            }
            // Bind native recovery evidence to the exact sanitized proposal.
            let key = submission.key()?;
            let proof = if submission.proposal.observation() {
                if proof.is_some() || run.is_some() || digest.is_some() {
                    return Err(Error::Forbidden);
                }
                let worker_snapshot = if let Some((id, _)) = &self.assignment {
                    let items = self.control.items();
                    let item = items.get(id).ok_or(Error::Forbidden)?;
                    Some((
                        super::digest_label(&item.specification()),
                        item.evidence.len(),
                    ))
                } else {
                    None
                };
                Proof::Observation {
                    key: super::digest_label(&key),
                    worker_snapshot,
                }
            } else {
                proof.unwrap_or_else(|| Proof::Recovery(super::digest_label(&key)))
            };
            submission.proof = serde_json::to_string(&Attestation {
                worker: self.worker_pin(),
                web,
                visibility,
                execution: run.filter(|r| !r.is_empty()).map(execution),
                proof,
            })
            .map_err(|_| Error::Forbidden)?;
            if !global
                && !submission.proposal.observation()
                && let Some(path) = super::documents::learned_path(&submission.proposal)
            {
                // Capture before waking the curator. Replaying the same proposal
                // cannot clear a revalidation flag on an already published page.
                self.decayed(&path, &submission.proposal.applies_to).await;
                learned = Some(path);
            }
            self.home
                .record_pipeline(&self.binding, PipelineEvent::CandidateCreated);
        }
        let key = self
            .home
            .propose_priority(admission, self.write.clone(), priority)
            .await?;
        Ok((key, learned))
    }

    pub(super) async fn propose(&self, mut proposal: Proposal) -> Result<String> {
        let tag = self
            .caller
            .process_tag
            .clone()
            .filter(|tag| !tag.is_empty())
            .ok_or(Error::NoVerifiedCheck)?;
        let claims = proposal.evidence.clone();
        let scope = self.shell_scope.clone();
        let runs = tokio::task::spawn_blocking({
            let scope = scope.clone();
            let tag = tag.clone();
            move || check_runs(&tag, scope.as_deref(), &claims, false)
        })
        .await
        .map_err(|_| Error::Forbidden)?
        .inspect_err(|error| {
            self.home.record_pipeline(
                &self.binding,
                match error {
                    Error::EvidenceExpired => PipelineEvent::EvidenceExpired,
                    _ => PipelineEvent::NoVerifiedCheck,
                },
            )
        })?;
        let scope = scope.filter(|_| runs.iter().any(|id| id.starts_with("shell-")));
        // Commands and run ids never leave the local attestation. An
        // equivalent run cited by command or by id deduplicates identically.
        proposal.evidence = vec!["Native session check passed for the current inputs.".into()];
        let run = runs.last().cloned();
        let proof = Proof::Checks { tag, scope, runs };
        let query = proposal.problem.clone();
        self.record(&query, proposal, Some(proof), run.as_deref())
            .await
            .map(|(key, _)| key)
    }

    pub(crate) async fn observe_completion(&self, proposal: Proposal) -> Result<String> {
        if !proposal.observation()
            || !matches!(
                proposal.kind,
                Kind::Decision | Kind::Reference | Kind::Playbook
            )
            || !proposal.applies_to.is_empty()
            || !proposal.suggested_links.is_empty()
        {
            return Err(Error::Forbidden);
        }
        // No reinforcement, automatic skill promotion or resolution of a
        // previous failed search without independent verification.
        self.submit(proposal, None, false, None, None)
            .await
            .map(|(key, _)| key)
    }

    async fn record(
        &self,
        query: &str,
        proposal: Proposal,
        proof: Option<Proof>,
        run: Option<&str>,
    ) -> Result<(String, Option<String>)> {
        let priority = self.priority(query).await;
        // A checked direct proposal can close a matching search gap too.
        // Keep unrelated manual contributions out of the failure set.
        let recovery = priority || !matches!(proof, Some(Proof::Checks { .. }));
        let digest = proof.is_none().then_some(query);
        let (key, learned) = self.submit(proposal, proof, priority, digest, run).await?;
        if recovery {
            self.resolved(query, &key).await;
        }
        Ok((key, learned))
    }

    pub(crate) async fn sync_skill(
        &self,
        name: &str,
        description: &str,
        body: &str,
    ) -> Result<String> {
        if super::documents::skill_name(name) != name {
            return Err(Error::InvalidPath);
        }
        let proposal = Proposal {
            kind: Kind::Skill,
            title: name.to_owned(),
            problem: description.to_owned(),
            resolution: body.to_owned(),
            applies_to: vec![],
            evidence: vec!["Validated local SKILL.md saved by the skill tool.".into()],
            suggested_links: vec![],
        };
        self.submit(proposal, None, false, None, None)
            .await
            .map(|(key, _)| key)
    }

    async fn repair(
        &self,
        query: &str,
        mut lesson: Proposal,
        proof: Option<Proof>,
        run: &str,
    ) -> Result<String> {
        let (key, learned) = self
            .record(query, lesson.clone(), proof.clone(), Some(run))
            .await?;
        if run.is_empty() {
            return Ok(key);
        }
        let queued = learned.ok_or(Error::InvalidPath)?;
        let ctx = self.clone();
        let check = key.clone();
        let source = tokio::task::spawn_blocking(move || {
            ctx.home
                .repeated_source(&ctx.binding, &check, &queued, &ctx.write)
        })
        .await
        .map_err(|_| Error::IndexRebuilding)??;
        if let Some(path) = source {
            lesson.kind = Kind::Skill;
            lesson.suggested_links.push(path);
            lesson.resolution = format!(
                "{}\nRun the same verification again and confirm that it passes.",
                lesson.resolution
            );
            lesson.evidence.push("Verified on separate runs.".into());
            self.submit(lesson, proof, false, None, Some(run)).await?;
        }
        Ok(key)
    }

    pub(crate) async fn verified_recovery(
        &self,
        query: &str,
        proposal: Proposal,
        run: &str,
    ) -> Result<String> {
        // The input is the local feature digest for this turn. A verified
        // fix is project knowledge, never a global preference or a quote
        // attributed to the owner. Apply the existing distiller's evidence,
        // title, body and confidence checks before queuing a lesson.
        if query.trim().is_empty()
            || !proposal.suggested_links.is_empty()
            || !matches!(
                proposal.kind,
                Kind::Lesson | Kind::Correction | Kind::Playbook | Kind::Decision
            )
        {
            return Err(Error::Forbidden);
        }
        if proposal.kind == Kind::Decision {
            return self
                .submit(proposal, None, false, Some(query), Some(run))
                .await
                .map(|p| p.0);
        }
        self.repair(query, proposal, None, run).await
    }
}

/// Validate the solution that will actually be published. A long raw log
/// must not displace a short repair, nor can a redacted line supply proof.
fn validate_digest(query: &str, proposal: &mut Proposal) -> Result<()> {
    let task = DigestPrompt {
        n: 1,
        text: query.into(),
        at: None,
    };
    let draft = serde_json::json!({"pages":[{
        "kind":"gotcha","title":proposal.title,
        "body":format!("{}\n\n{}",proposal.problem,proposal.resolution),
        "confidence":1.0,"evidence":[task.n],
    }]});
    let page = parse_proposals(&draft.to_string(), &[task], &[])
        .proposals
        .pop()
        .ok_or(Error::Forbidden)?;
    proposal.title = page.title;
    Ok(())
}

fn scope_allowed(scope: &str) -> bool {
    let scope = scope.trim().to_ascii_lowercase();
    if scope.starts_with("project/") || scope.contains(['\r', '\n', '\0']) {
        return false;
    }
    scope.strip_prefix("file:").is_none_or(|file| {
        !file.contains(['\\', ':'])
            && file.split('/').all(|part| {
                !part.trim().is_empty() && !part.starts_with('.') && part.trim() == part
            })
    })
}

#[cfg(test)]
mod tests;

impl AgentControl {
    pub(in crate::agentctl::service) async fn home_report(
        &self,
        tab: &ControlTab,
        report: &str,
        text: &str,
    ) {
        let Ok(origin) = self.home_turn(tab) else {
            return;
        };
        let completion = match skills::Completion::parse(text) {
            Ok(completion) => completion,
            Err(reason) => {
                origin.count(reason);
                return;
            }
        };
        let control = self.clone();
        let tab = tab.clone();
        let report = report.to_owned();
        let Ok(Some(checked)) = tokio::task::spawn_blocking(move || {
            skills::home_report_candidate(&control, &tab, &report, completion)
        })
        .await
        else {
            origin.count(PipelineEvent::NoVerifiedCheck);
            return;
        };
        let Ok(ctx) = origin.open().await else {
            return;
        };
        let Some(run) = checked.passes.last().cloned() else {
            return;
        };
        if ctx
            .seal_report(checked.proof.clone(), checked.passes)
            .await
            .is_err()
        {
            return;
        }
        let Some((proposal, repair)) = checked.candidate else {
            ctx.home
                .record_pipeline(&ctx.binding, PipelineEvent::NoReusableCandidate);
            return;
        };
        let proof = Some(Proof::Report(checked.proof));
        if repair || proposal.kind == Kind::Playbook {
            let query = proposal.problem.clone();
            let _ = ctx.repair(&query, proposal, proof, &run).await;
        } else {
            // A first-pass solution is ordinary project knowledge. It
            // neither resolves a failure nor counts toward a repair skill.
            let _ = ctx.submit(proposal, proof, false, None, Some(&run)).await;
        }
    }
}
