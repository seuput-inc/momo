//! Model citations are claims. Only the native host can attach evidence to
//! the local submission. Check it again on each commit and publish fence.
use super::{AgentControl, ControlTab, HomeAccess, capabilities, window};
use crate::agentctl::service::{
    text::{check_invocation, verifies_work},
    work::skills,
};
use momo_base::sha256_hex;
use momo_checks::check::{Receipt, Receipts};
use momo_services::home_repo::{
    Error, Result,
    curator::{Admission, Kind, Proposal, Submission},
};
use momo_services::upkeep::distill::{DigestPrompt, parse_proposals};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Attestation {
    worker: Option<(String, u64)>,
    web: Option<(i64, String)>,
    proof: Proof,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Proof {
    /// Exact runs issued to this lane, still current for their input files.
    Checks { tag: String, runs: Vec<String> },
    /// The latest, complete worker report, including native check evidence.
    Report(skills::Proof),
    /// The lane tracker observed the failure or correction, the edit and
    /// a successful matching rerun. No model-facing path accepts this tag.
    Recovery(String),
}

fn check_runs(tag: &str, claims: &[String], by_id: bool) -> Result<Vec<String>> {
    let receipts = Receipts::read();
    let runs = receipts.for_session(tag);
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
        return Err(Error::Forbidden);
    }
    let mut verified = Vec::new();
    for claim in claims {
        let citation = check_invocation(claim).ok_or(Error::Forbidden)?;
        let run = runs
            .iter()
            .rev()
            .find(|run| run.id == citation || (!by_id && run.command == citation))
            .ok_or(Error::Forbidden)?;
        if run.stale
            || run.passed != Some(true)
            || run.fingerprint.is_none()
            || !verifies_work(&run.command)
            || !current(run)
        {
            return Err(Error::Forbidden);
        }
        verified.push(run.id.clone());
    }
    Ok(verified)
}

pub(super) fn valid(control: &AgentControl, submission: &Submission) -> bool {
    let Ok(attestation) = serde_json::from_str::<Attestation>(&submission.proof) else {
        return false;
    };
    if let Some((id, generation)) = attestation.worker
        && !control.items().get(&id).is_some_and(|item| {
            item.status != "canceled"
                && item
                    .work
                    .as_ref()
                    .is_some_and(|work| !work.revoked && work.generation == generation)
        })
    {
        return false;
    }
    if let Some((win, owner)) = attestation.web
        && !control
            .home
            .window
            .get()
            .and_then(|check| check(win, true))
            .is_some_and(|pin| super::digest_label(&sha256_hex(pin.as_bytes())) == owner)
    {
        return false;
    }
    match attestation.proof {
        Proof::Checks { tag, runs } => check_runs(&tag, &runs, true).is_ok(),
        Proof::Report(proof) => proof.verifies_home(control),
        Proof::Recovery(key) => submission
            .key()
            .is_ok_and(|actual| super::digest_label(&actual) == key),
    }
}

impl HomeAccess {
    async fn submit(
        &self,
        mut proposal: Proposal,
        proof: Option<Proof>,
        priority: bool,
        digest: Option<&str>,
    ) -> Result<(String, Option<String>)> {
        if !(self.write)()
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
            submission.proof = serde_json::to_string(&Attestation {
                worker: self.assignment.clone(),
                web,
                proof: proof.unwrap_or_else(|| Proof::Recovery(super::digest_label(&key))),
            })
            .map_err(|_| Error::Forbidden)?;
            if !global && let Some(path) = super::documents::learned_path(&submission.proposal) {
                // Capture before waking the curator. Replaying the same proposal
                // cannot clear a revalidation flag on an already published page.
                self.decayed(&path, &submission.proposal.applies_to).await;
                learned = Some(path);
            }
        }
        let key = self
            .home
            .propose_priority(admission, self.write.clone(), priority)
            .await?;
        Ok((key, learned))
    }

    pub(super) async fn propose(&self, proposal: Proposal) -> Result<String> {
        let tag = self
            .caller
            .process_tag
            .clone()
            .filter(|tag| !tag.is_empty())
            .ok_or(Error::Forbidden)?;
        let claims = proposal.evidence.clone();
        let proof = tokio::task::spawn_blocking(move || -> Result<Proof> {
            let runs = check_runs(&tag, &claims, false)?;
            Ok(Proof::Checks { tag, runs })
        })
        .await
        .map_err(|_| Error::Forbidden)??;
        let query = proposal.problem.clone();
        self.record(&query, proposal, Some(proof))
            .await
            .map(|(key, _)| key)
    }

    async fn record(
        &self,
        query: &str,
        proposal: Proposal,
        proof: Option<Proof>,
    ) -> Result<(String, Option<String>)> {
        let priority = self.priority(query).await;
        // A checked direct proposal can close a matching search gap too.
        // Keep unrelated manual contributions out of the failure set.
        let recovery = priority || !matches!(proof, Some(Proof::Checks { .. }));
        let digest = proof.is_none().then_some(query);
        let (key, learned) = self.submit(proposal, proof, priority, digest).await?;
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
        self.submit(proposal, None, false, None)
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
        let (key, learned) = self.record(query, lesson.clone(), proof.clone()).await?;
        let execution = sha256_hex(run.as_bytes());
        if !run.is_empty() && self.repeated_repair(key.clone(), execution).await? {
            // The document name depends on the admitted solution, which
            // can differ from the original recovery text.
            let path = learned.ok_or(Error::InvalidPath)?;
            lesson.kind = Kind::Skill;
            lesson.suggested_links.push(path);
            lesson.resolution = format!(
                "{}\nRun the same verification again and confirm that it passes.",
                lesson.resolution
            );
            lesson
                .evidence
                .push("Verified on separate recovery runs.".into());
            self.submit(lesson, proof, false, None).await?;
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
                momo_services::home_repo::curator::Kind::Lesson
                    | momo_services::home_repo::curator::Kind::Correction
            )
        {
            return Err(Error::Forbidden);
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
        let control = self.clone();
        let tab = tab.clone();
        let report = report.to_owned();
        let text = text.to_owned();
        let Ok(Some((proof, proposal, run))) = tokio::task::spawn_blocking(move || {
            skills::home_report_candidate(&control, &tab, &report, text)
        })
        .await
        else {
            return;
        };
        let Ok(ctx) = origin.open().await else {
            return;
        };
        let proof = Some(Proof::Report(proof));
        if let Some(run) = run {
            let query = proposal.problem.clone();
            let _ = ctx.repair(&query, proposal, proof, &run).await;
        } else {
            // A first-pass solution is ordinary project knowledge. It
            // neither resolves a failure nor counts toward a repair skill.
            let _ = ctx.submit(proposal, proof, false, None).await;
        }
    }
}
