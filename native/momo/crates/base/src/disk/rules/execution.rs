//! The native pool re-plans a single checkout under its claim. Bind that decision
//! to its preview, its policy, and the Git identity read by both passes.
use super::{Facts, PlanRow, RuleReason, State, Verdict, read_state, same};
use crate::disk::{self, cleanup, provenance, removal, tree};
use crate::git::run::Git;
use crate::server::Fault;
use serde_json::Value;
use std::path::Path;

impl Facts {
    pub fn record_activity(&mut self, path: &str, at: f64) {
        self.activity
            .entry(path.to_owned())
            .and_modify(|time| *time = time.max(at))
            .or_insert(at);
    }

    /// An ended run belongs to the schedule that marked this checkout and must
    /// have ended after its creation. The planner checks the token in Git too.
    pub fn from_profile(profile: &Path, context: &mut cleanup::Context) -> Result<Self, Fault> {
        let ledger = profile.join("disk-care/provenance.json");
        let mut facts = Self {
            provenance: ledger.to_str().map(str::to_owned),
            ..Self::default()
        };
        context.dismissed = dismissed(&profile.join("disk-care"))?;
        let Some(bytes) = stored(&profile.join("schedules.json"))? else {
            return Ok(facts);
        };
        let journal: Value = serde_json::from_slice(&bytes).map_err(Fault::io)?;
        let makers = provenance::ledger(facts.provenance.as_deref());
        for run in journal["runs"].as_array().into_iter().flatten() {
            let Some(path) = run["worktree"].as_str().filter(|path| !path.is_empty()) else {
                continue;
            };
            let ended = run["endedAt"].as_str().and_then(crate::clock::parse_iso);
            let Some(ended) = ended.filter(|_| run["status"] != "running") else {
                context.open.push(path.to_owned());
                continue;
            };
            if makers.iter().any(|maker| {
                maker.kind == provenance::AUTOMATION_RUN
                    && run["scheduleId"] == maker.owner
                    && same(&maker.path, path)
                    && ended >= maker.created_at as f64
            }) {
                facts.automation_runs.push(path.to_owned());
                facts.record_activity(path, ended);
            }
        }
        Ok(facts)
    }
}

fn dismissed(dir: &Path) -> Result<Vec<String>, Fault> {
    match stored(&dir.join("dismissed.json"))? {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(Fault::io),
        None => Ok(Vec::new()),
    }
}

fn stored(file: &Path) -> Result<Option<Vec<u8>>, Fault> {
    if let Some(bytes) = disk::saves::waiting_content(file) {
        return Ok(Some(bytes));
    }
    match std::fs::read(file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(tree::fault(&error, "open", file)),
    }
}

impl PlanRow {
    /// The preview must never advertise a worktree that fails the additional
    /// activity, ownership or ignored-data protections used by removal.
    pub async fn preview_safe(&self, git: &Git, state: &State, now: u64) -> Result<bool, Fault> {
        let Some(id) = self.identity.as_ref() else {
            return Ok(false);
        };
        if let Some(branch) = id
            .branch
            .as_deref()
            .filter(|name| name.starts_with("momo/agent/"))
            && !crate::git::branches::worker_integrated(git, &id.primary, branch, &id.head).await?
        {
            return Ok(false);
        }
        let cutoff = self.cutoff(state, now);
        #[cfg(unix)]
        if removal::orphan::tracked_links(git, id, cutoff)
            .await?
            .is_none()
        {
            return Ok(false);
        }
        Ok(
            disk::facts::judge_worker(git, &id.primary, &id.path, cutoff)
                .await?
                .is_some(),
        )
    }

    /// A changed rule, checkout, session time or creator waits for another pass.
    pub fn unchanged(&self, first: &Self) -> bool {
        self.identity.is_some()
            && self.identity == first.identity
            && self.verdict == first.verdict
            && self.delete_branch == first.delete_branch
            && self.ignored_ok == first.ignored_ok
            && self.maker_token == first.maker_token
            && self.last_activity_at == first.last_activity_at
    }

    pub fn cutoff(&self, state: &State, now: u64) -> u64 {
        let target = &self.candidate.target;
        let policy = state.resolve(target.repo.as_deref());
        let days = match self.verdict {
            Verdict::Delete {
                reason: RuleReason::Unchanged,
            } => policy.rules.unchanged.after_days,
            Verdict::Delete {
                reason: RuleReason::Inactive,
            } => policy.rules.inactive.after_days,
            _ => 0,
        };
        let worker = target
            .branch
            .as_deref()
            .is_some_and(|name| name.starts_with("momo/agent/"));
        let grace = if worker {
            disk::MIN_ARTIFACT_IDLE_MS
        } else {
            super::GRACE_MS as u64
        };
        now.saturating_sub(grace.max(u64::from(days) * 86_400_000))
    }

    /// The caller holds the repository lock and removal claim through this call.
    pub async fn remove(
        self,
        git: &Git,
        dir: &Path,
        state: &State,
        now: u64,
        go: removal::Go<'_>,
    ) -> Result<removal::Removed, Fault> {
        let cutoff = self.cutoff(state, now);
        let Some(expect) = self
            .identity
            .filter(|_| matches!(self.verdict, Verdict::Delete { .. }))
        else {
            return Err(Fault::new("kept", "Workspace was not selected for removal"));
        };
        let repo = &expect.primary;
        let policy = state.resolve(Some(repo));
        let settings = dir.join("cleanup.json");
        let saved_dir = dir
            .to_str()
            .ok_or_else(|| Fault::internal("Invalid disk-care path"))?;
        let unchanged = || {
            !git.scope().cancelled()
                && state.may_remove()
                && !policy.project_off
                && policy.rules.any_on()
                && read_state(&settings, crate::clock::now_ms()).is_ok_and(|fresh| {
                    fresh.may_remove()
                        && fresh.upgrade_at == state.upgrade_at
                        && fresh.preview_seen == state.preview_seen
                        && fresh.resolve(Some(repo)) == policy
                })
                && !cleanup::archive_hook(repo, &expect.path)
                && matches!(removal::saved_record(saved_dir, &expect.path), Ok(false))
                && dismissed(dir)
                    .is_ok_and(|paths| !paths.iter().any(|path| same(path, &expect.path)))
                && removal::saved_branches(dir).is_ok_and(|saved| {
                    expect
                        .branch
                        .as_ref()
                        .is_none_or(|branch| !saved.contains(branch))
                })
        };
        if !unchanged() {
            return Err(Fault::new(
                "kept",
                "Cleanup settings or workspace protections changed",
            ));
        }
        let protect = if expect
            .branch
            .as_deref()
            .is_some_and(|name| name.starts_with("momo/agent/"))
        {
            removal::Protect::Worker { cutoff }
        } else {
            removal::Protect::Automatic { cutoff }
        };
        let request = removal::Request {
            expect: expect.clone(),
            delete_branch: self.delete_branch,
            ignored_ok: self.ignored_ok,
            approved: None,
            saved_dir: Some(saved_dir.to_owned()),
            maker_token: self.maker_token,
        };
        removal::remove(git, &request, protect, &|| unchanged() && go()).await
    }
}
