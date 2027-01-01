//! Retry retirement even when the worker's tab and saved session have both
//! gone. Only local refs participate. Never contact or prune a remote.
use super::{
    BuildSweep, Fault, Git, R, Removal, Scope, branches, call_in, checkout, claim, claim_folder,
    default_git_runner, disk, json, note, read, unused,
};
use crate::disk::{
    Sweep, cleanup_holds,
    removal::{remove_worker_orphan, saved_branches},
    rules,
};
use crate::git::worktree::{managed_worker, workspace_owner, workspace_root};
use crate::pool::{desktop_control, state::Ctx, windows_lifecycle};
use momo_base::paths;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;

/// A missing Git runner or an opted-out project has no bearing on the
/// per-user temporary area. Use the same receipt as the desktop pass.
pub(crate) fn sweep_temps(
    scope: Scope,
    pressure: bool,
) -> crate::server::Closing<'static, R<Sweep>> {
    use crate::pool::{DESKTOP, no_desktop, on_pool};
    Box::pin(async move {
        on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move { temps(&ctx.ok_or_else(no_desktop)?, &scope, pressure).await })
        })
        .await?
    })
}

async fn temps(ctx: &Ctx, scope: &Scope, pressure: bool) -> R<Sweep> {
    let (events, profile) = ctx
        .with(|p| {
            p.desktop
                .as_ref()
                .map(|d| (d.events.clone(), d.profile.clone()))
        })
        .ok_or_else(crate::pool::no_desktop)?;
    let control = crate::agentctl::service::instance(desktop_control::PORT).ok();
    let (candidates, mut total) = read::blocking(move || {
        let deleted = control
            .map(|c| c.deleted_scratch(&profile))
            .unwrap_or_default();
        crate::disk::temp_cleanup::scan_candidates(&profile, pressure, &deleted)
    })
    .await?;
    if candidates.is_empty() {
        return Ok(total);
    }
    let stored = stored_folders(ctx).await?;
    let mut users = BuildSweep::read(ctx).await?;
    for candidate in candidates {
        crate::disk::tree::live(scope)?;
        if !ctx.out.open() || ctx.with(|p| p.quitting) {
            break;
        }
        let Some(path) = candidate.path().to_str() else {
            total.keep("invalid_path");
            continue;
        };
        if candidate.held_by(&stored) {
            total.keep("session");
            continue;
        }
        let claim = async {
            if !cfg!(windows) {
                unused(&events, candidate.path()).await?;
            }
            claim(ctx, candidate.path(), true).await
        }
        .await;
        let claim = match claim {
            Ok(claim) => claim,
            Err(error) if error.code == "in_use" => {
                total.keep("in_use");
                continue;
            }
            Err(error) => {
                total.fail_at("temp-claim", path, None, &error);
                continue;
            }
        };
        // A session may have come to the folder since the pass began.
        let stored = match stored_folders(ctx).await {
            Ok(stored) => stored,
            Err(error) => {
                total.fail_at("temp-sessions", path, None, &error);
                continue;
            }
        };
        if candidate.held_by(&stored) || windows_lifecycle::pending_exit_in(ctx.out.id(), path) {
            total.keep("session");
            continue;
        }
        if !users.current() {
            match BuildSweep::read(ctx).await {
                Ok(current) => users = current,
                Err(error) => {
                    total.fail_at("temp-assignments", path, None, &error);
                    continue;
                }
            }
        }
        if users.occupied.iter().any(|held| cleanup_holds(path, held)) {
            total.keep("open_item");
            continue;
        }
        crate::disk::tree::live(scope)?;
        let current = users.recheck();
        let run = scope.clone();
        let port = ctx.out.id();
        let target = path.to_owned();
        let commit = claim.commit(|| false);
        let go = move || {
            !run.cancelled()
                && current()
                && !windows_lifecycle::pending_exit_in(port, &target)
                && commit()
        };
        let path = candidate.path().to_owned();
        match read::blocking(move || {
            candidate.retire_report(
                &go,
                #[cfg(target_os = "macos")]
                |body, hash| {
                    use sha1::{Digest, Sha1};
                    momo_base::hex(&Sha1::digest(body)) == hash
                },
            )
        })
        .await
        {
            Ok(report) => total.merge(report),
            Err(error) => total.fail_at("temp-folders", path, None, &error),
        }
    }
    Ok(total)
}

/// The empty folders earlier removals could not delete (Windows, `git/left_behind.rs`), each under a claim of its own:
/// until it is gone, a session that worked there finds an empty folder in place of a missing one.
async fn sweep_left_behind(ctx: &Ctx, scope: &Scope, total: &mut Sweep) -> R<()> {
    let Some(file) = crate::git::left_behind::file() else {
        return Ok(());
    };
    let Some(runner) = default_git_runner().await else {
        return Ok(());
    };
    let git = Git::new(crate::git::worktree::local_runner(runner), scope.clone());
    let listed = file.clone();
    for entry in read::blocking(move || crate::git::left_behind::list(&listed)).await? {
        if !ctx.out.open() || ctx.with(|p| p.quitting) {
            break;
        }
        crate::disk::tree::live(scope)?;
        let path = disk::nearest_real(Path::new(&entry.path)).await;
        let Ok(_claim) = claim_folder(ctx, &path).await else {
            continue;
        };
        if let Err(error) = crate::git::left_behind::sweep_one(&git, &file, &entry.path).await {
            total.fail_at("left-behind", &entry.path, None, &error);
        }
    }
    Ok(())
}

// The ownership marker survives removal of the last checkout. A sidebar
// project or a branch name by itself is never proof of Momo ownership.
fn marked(root: &Path) -> BTreeSet<String> {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter_map(|path| workspace_owner(&path).ok())
        // Moving a primary checkout leaves its ownership marker behind.
        // A missing cwd cannot be passed to Git. Retry on the next scan,
        // and keep surfacing permission errors and other inspection failures.
        .filter(|repo| !matches!(Path::new(repo).try_exists(), Ok(false)))
        .collect()
}

pub(super) async fn repositories(
    events: &crate::server::Events,
    runner: &momo_base::run::Runner,
    root: std::path::PathBuf,
    scope: &Scope,
    total: &mut Sweep,
) -> R<BTreeSet<String>> {
    let workspaces = root.clone();
    let mut repos = read::blocking(move || marked(&workspaces)).await?;
    let discovered = call_in(
        events,
        "git.orphanRepositories",
        json!({"git":runner,"roots":{"workspaces": root}}),
        scope,
    )
    .await
    .unwrap_or_else(|error| {
        total.fail_at("discover-repositories", &root, None, &error);
        json!([])
    });
    repos.extend(
        discovered
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(str::to_owned)),
    );
    Ok(repos)
}

/// A single desktop timer drives all retirement passes. Work on the
/// pool thread so a newly opened tab wins until the claim commits.
pub(crate) fn sweep_worktrees(
    scope: Scope,
    cutoff: u64,
    artifact_cutoff: u64,
    trigger: &'static str,
) -> crate::server::Closing<'static, R<Sweep>> {
    use crate::pool::{DESKTOP, no_desktop, on_pool};
    Box::pin(async move {
        on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move {
                let ctx = ctx.ok_or_else(no_desktop)?;
                let mut result = Sweep::default();
                if let Err(error) = sweep_left_behind(&ctx, &scope, &mut result).await {
                    result.fail("left-behind", &error);
                }
                crate::disk::tree::live(&scope)?;
                match super::orphans::sweep(&ctx, &scope, cutoff, artifact_cutoff, trigger).await {
                    Ok(orphaned) => result.merge(orphaned),
                    Err(error) => result.fail("orphan-worktrees", &error),
                }
                crate::disk::tree::live(&scope)?;
                match sweep(&ctx, scope, cutoff, trigger).await {
                    Ok(registered) => result.merge(registered),
                    Err(error) => result.fail("worktree-landed", &error),
                }
                Ok(result)
            })
        })
        .await?
    })
}

pub(super) async fn sweep(ctx: &Ctx, scope: Scope, cutoff: u64, trigger: &'static str) -> R<Sweep> {
    let (events, profile) = ctx
        .with(|p| {
            p.desktop
                .as_ref()
                .map(|d| (d.events.clone(), d.profile.clone()))
        })
        .ok_or_else(crate::pool::no_desktop)?;
    let Some(runner) = default_git_runner().await else {
        return Err(Fault::new("git_missing", "Git is unavailable"));
    };
    let runner = crate::git::worktree::local_runner(runner);
    let git = Git::new(runner.clone(), scope.clone());
    let Some(home) = disk::real(paths::momo_home()).await else {
        return Ok(Sweep::default());
    };
    let Some(root) = workspace_root(&home) else {
        return Ok(Sweep::default());
    };
    let dir = profile.join("disk-care");
    let disk_dir = dir.clone();
    let (policy, saved) = read::blocking(move || -> R<_> {
        Ok((
            rules::read_state(&disk_dir.join("cleanup.json"), momo_base::clock::now_ms())?,
            saved_branches(&disk_dir)?,
        ))
    })
    .await??;
    let mut total = Sweep::default();
    let repos = repositories(&events, &runner, root, &scope, &mut total).await?;
    if repos.is_empty() {
        return Ok(total);
    }
    let mut users = BuildSweep::checkouts(ctx).await?;
    let mut visited = HashSet::new();
    for path in repos {
        crate::disk::tree::live(&scope)?;
        if !ctx.out.open() || ctx.with(|p| p.quitting) {
            break;
        }
        if !Path::new(&path).is_absolute() {
            continue;
        }
        let repo = match read::primary_root(&git, &path).await {
            Ok(repo) => repo,
            Err(error) => {
                total.fail_at("primary-root", &path, None, &error);
                continue;
            }
        };
        if !paths::same_folder(Path::new(&repo), Path::new(&path)) {
            continue;
        }
        let policy = policy.resolve(Some(&repo));
        if !visited.insert(repo.clone()) {
            continue;
        }
        if policy.project_off || !policy.rules.orchestration_workers.enabled {
            total.keep("project_policy");
            continue;
        }
        let mut pass = Pass {
            ctx,
            git: &git,
            repo: &repo,
            dir: &dir,
            home: &home,
            users: &mut users,
            scope: &scope,
            saved: &saved,
            cutoff,
            trigger,
        };
        match pass.run().await {
            Ok(complete) => total.merge(complete),
            Err(error) => total.fail_at("worker-repository", &repo, None, &error),
        }
    }
    Ok(total)
}

/// The folders of the saved sessions, now. The catalog may still be a copy from before a session came, so the folders
/// sessions came to are read beside it.
pub(super) async fn stored_folders(ctx: &Ctx) -> R<Vec<String>> {
    let mut held = desktop_control::stored_folders(ctx).await?;
    let arrived = momo_base::disk::arrived();
    held.extend(
        arrived
            .iter()
            .map(|path| path.to_string_lossy().into_owned()),
    );
    held.sort_unstable();
    held.dedup();
    Ok(super::real_folders(held).await)
}

/// After a saved transcript has cleared a checkout, any write to it
/// cancels that decision, including a turn that ended during Git checks.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Histories(Vec<(String, (u64, std::time::SystemTime))>);

impl Histories {
    pub(super) async fn verify(&mut self, users: &BuildSweep<'_>, id: &str) -> bool {
        if self
            .0
            .iter()
            .any(|(path, _)| crate::agentctl::service::work::BuildUsers::same_session(id, path))
        {
            return true;
        }
        let Some(stamp) = users.control.stored_worker_stamp(id) else {
            return false;
        };
        if users.control.stored_worker_input(id).await.protected() {
            return false;
        }
        self.0.push((id.to_owned(), stamp));
        true
    }

    pub(super) fn ids(&self) -> Vec<String> {
        self.0.iter().map(|(id, _)| id.clone()).collect()
    }

    pub(super) fn unchanged(&self, control: &crate::agentctl::service::AgentControl) -> bool {
        self.0
            .iter()
            .all(|(id, stamp)| control.stored_worker_stamp(id) == Some(*stamp))
    }
}

pub(super) async fn idle_sessions(
    users: &BuildSweep<'_>,
    path: &str,
    cutoff: u64,
) -> R<Option<Histories>> {
    let Some(sessions) = quiet_sessions(users, path, cutoff).await? else {
        return Ok(None);
    };
    let mut saved = Histories(Vec::new());
    for id in sessions {
        if !saved.verify(users, &id).await {
            return Ok(None);
        }
    }
    Ok(Some(saved))
}

/// Only the build-only path tolerates past input or unreadable history.
pub(super) async fn protected_input(users: &BuildSweep<'_>, path: &str) -> R<bool> {
    let catalog = desktop_control::stored_sessions(users.ctx).await?;
    for row in catalog.as_array().ok_or_else(crate::pool::no_desktop)? {
        let cwd = row["cwd"].as_str().ok_or_else(crate::pool::no_desktop)?;
        if !cleanup_holds(path, cwd)
            && !cleanup_holds(
                path,
                &disk::nearest_real(Path::new(cwd)).await.to_string_lossy(),
            )
        {
            continue;
        }
        let id = row["path"].as_str().ok_or_else(crate::pool::no_desktop)?;
        if users.control.stored_worker_input(id).await.protected() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) async fn quiet_sessions(
    users: &BuildSweep<'_>,
    path: &str,
    cutoff: u64,
) -> R<Option<Vec<String>>> {
    let held = |cwd: &str| cleanup_holds(path, cwd);
    if users.protected(path)
        || momo_base::disk::arrived()
            .iter()
            .any(|cwd| held(&cwd.to_string_lossy()))
    {
        return Ok(None);
    }
    let catalog = desktop_control::stored_sessions(users.ctx).await?;
    let rows = catalog.as_array().ok_or_else(crate::pool::no_desktop)?;
    let mut sessions = Vec::new();
    let mut elsewhere = HashSet::new();
    for row in rows {
        let cwd = row["cwd"].as_str().ok_or_else(crate::pool::no_desktop)?;
        if elsewhere.contains(cwd) {
            continue;
        }
        if !held(cwd) && !held(&disk::nearest_real(Path::new(cwd)).await.to_string_lossy()) {
            elsewhere.insert(cwd);
            continue;
        }
        let Some(id) = row["path"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        if !row["tabId"].is_null()
            || row["heldOnHost"] == true
            || matches!(
                row["status"].as_str(),
                Some("running" | "starting" | "resuming" | "busy")
            )
            || users.working.uses_session(id)
            || crate::sessions::deleted::asked(id)
            || row["modified"]
                .as_str()
                .and_then(momo_base::clock::parse_iso)
                .is_none_or(|at| !at.is_finite() || at >= cutoff as f64)
        {
            return Ok(None);
        }
        sessions.push(id.to_owned());
    }
    Ok(Some(sessions))
}

struct Pass<'a, 'ctx> {
    ctx: &'ctx Ctx,
    git: &'a Git,
    repo: &'a str,
    dir: &'a Path,
    cutoff: u64,
    trigger: &'static str,
    home: &'a Path,
    users: &'a mut BuildSweep<'ctx>,
    scope: &'a Scope,
    saved: &'a BTreeSet<String>,
}

const PREFIX: &str = "refs/heads/momo/agent/";

/// A settings change can arrive after discovery, even while a claim is held.
pub(super) fn workers_enabled(dir: &Path, repo: &str) -> R<bool> {
    let state = rules::read_state(&dir.join("cleanup.json"), momo_base::clock::now_ms())?;
    let policy = state.resolve(Some(repo));
    Ok(!policy.project_off && policy.rules.orchestration_workers.enabled)
}

/// A branch can exist briefly before its checkout. Its reflog records when
/// the ref moved even for a very old commit. Missing evidence keeps it.
pub(super) async fn branch_idle(git: &Git, repo: &str, reference: &str, cutoff: u64) -> R<bool> {
    let log = git
        .raw(
            repo,
            &[
                "reflog",
                "show",
                "-1",
                "--date=unix",
                "--format=%gD",
                reference,
            ],
        )
        .await?;
    let changed = log
        .text()
        .trim()
        .strip_suffix('}')
        .and_then(|s| s.rsplit_once("@{"))
        .and_then(|(_, time)| time.parse::<u64>().ok());
    Ok(log.code == 0
        && !log.truncated
        && changed.is_some_and(|time| time.saturating_mul(1000) < cutoff))
}

pub(super) struct Landed {
    pub reference: String,
    pub tip: String,
    pub path: String,
}

impl Landed {
    pub(super) fn name(&self) -> &str {
        self.reference.trim_start_matches("refs/heads/")
    }
}

pub(super) enum Purpose {
    Retirement,
    Builds,
}

/// A bulk filter only. Both callers recheck ownership and the exact
/// integrated worker tip under the repository lock before any move.
pub(super) async fn landed(
    git: &Git,
    repo: &str,
    scope: &Scope,
    total: &mut Sweep,
    purpose: Purpose,
) -> R<Vec<Landed>> {
    let bases = match purpose {
        Purpose::Retirement => branches::worker_bases(git, repo).await?,
        Purpose::Builds => branches::worker_build_bases(git, repo).await?,
    };
    // Enumerate all worker refs once, so an unmerged checkout is visible
    // even if this repository has no integration branch yet.
    let args = [
        "--no-replace-objects",
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(symref)%00%(worktreepath)",
        PREFIX,
    ];
    let output = git.raw(repo, &args).await?;
    if output.truncated || output.code != 0 {
        return Err(Fault::internal("Incomplete worker listing"));
    }
    let listing = std::str::from_utf8(&output.stdout).map_err(Fault::internal)?;
    if listing.is_empty() {
        return Ok(Vec::new());
    }
    let merged = if bases.is_empty() {
        String::new()
    } else {
        let mut query = vec![
            "--no-replace-objects",
            "for-each-ref",
            "--format=%(refname)",
        ];
        for base in &bases {
            query.extend(["--merged", base.as_str()]);
        }
        query.push(PREFIX);
        let output = git.raw(repo, &query).await?;
        if output.truncated || output.code != 0 {
            return Err(Fault::internal("Incomplete merged worker listing"));
        }
        String::from_utf8(output.stdout).map_err(Fault::internal)?
    };
    let mut workers = Vec::new();
    let merged: HashSet<_> = merged.lines().collect();
    for line in listing.lines() {
        crate::disk::tree::live(scope)?;
        let mut fields = line.split('\0');
        let (Some(reference), Some(tip), Some(""), Some(path), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            total.keep("unverified_ref");
            continue;
        };
        if !reference.starts_with(PREFIX) {
            continue;
        }
        if !merged.contains(reference) {
            total.keep("unmerged");
            continue;
        }

        workers.push(Landed {
            reference: reference.into(),
            tip: tip.into(),
            path: path.into(),
        });
    }
    Ok(workers)
}

enum Retirement {
    Removed(u64),
    BranchOnly,
    Keep(&'static str),
}

impl Pass<'_, '_> {
    fn busy(&self, name: &str) -> bool {
        !self.users.current() || self.held(name)
    }

    fn held(&self, name: &str) -> bool {
        self.scope.cancelled()
            || self.users.working.uses_branch(name)
            || self.saved.contains(name)
            || self.ctx.with(|pool| {
                pool.quitting
                    || pool.entries.iter().any(|e| {
                        e.device.is_none()
                            && e.worktree.as_ref().is_some_and(|w| w["branch"] == name)
                    })
            })
    }

    async fn run(&mut self) -> R<Sweep> {
        let mut total = Sweep::default();
        for worker in landed(
            self.git,
            self.repo,
            self.scope,
            &mut total,
            Purpose::Retirement,
        )
        .await?
        {
            crate::disk::tree::live(self.scope)?;
            let reference = worker.reference.as_str();
            let name = worker.name();
            let tip = worker.tip.as_str();
            let path = worker.path.as_str();
            let target = if path.is_empty() { self.repo } else { path };
            // A changed board vetoes the checkout under inspection. Refresh
            // the bindings before judging the next one.
            if !self.users.current() {
                match BuildSweep::checkouts(self.ctx).await {
                    Ok(users) => *self.users = users,
                    Err(error) => {
                        total.fail_at("worker-assignments", target, Some(name), &error);
                        continue;
                    }
                }
            }
            if self.held(name) {
                total.keep("held_branch");
                continue;
            }
            let _lock = checkout::lock(self.repo).await;
            let removed = match self.retire(reference, name, tip, path).await {
                Ok(Retirement::Removed(bytes)) => {
                    total.add(bytes, 1);
                    true
                }
                Ok(Retirement::BranchOnly) => false,
                Ok(Retirement::Keep(reason)) => {
                    total.keep(reason);
                    continue;
                }
                Err(error) => {
                    if error.code == "in_use" {
                        total.keep("in_use");
                    } else {
                        total.fail_at("worker-retirement", target, Some(name), &error);
                    }
                    continue;
                }
            };
            // The checkout is already gone. A protected branch or failed
            // housekeeping must not erase its successful removal from the run.
            let dropped = self.drop_branch(reference, name, tip).await;
            let branch_removed = matches!(dropped, Ok(branches::Removal::Removed));
            match dropped {
                Ok(branches::Removal::Removed) => {}
                Ok(branches::Removal::BranchKept) => total.keep("held_branch"),
                Err(error) => total.fail_at("worker-branch", self.repo, Some(name), &error),
            }
            if removed || branch_removed {
                let row = Removal {
                    source: "worktree-landed",
                    trigger: self.trigger.into(),
                    reason: "merged".into(),
                    repo: self.repo.into(),
                    path: removed.then(|| path.into()),
                    branch: Some(name.into()),
                    commit: Some(tip.into()),
                    folder_removed: removed,
                    branch_removed,
                    ..Default::default()
                };
                note(self.dir, row).await;
            }
            if removed
                && let Err(error) = crate::git::worktree::prune_retired(self.git, self.repo).await
            {
                total.fail_at("worker-prune", path, Some(name), &error);
            }
        }
        Ok(total)
    }

    async fn drop_branch(&self, reference: &str, name: &str, tip: &str) -> R<branches::Removal> {
        if !branches::worker_integrated(self.git, self.repo, name, tip).await?
            || self.busy(name)
            || !workers_enabled(self.dir, self.repo)?
            || saved_branches(self.dir)?.contains(name)
            || crate::git::worktree::worker_folder_remains(self.home, self.repo, name)
        {
            return Ok(branches::Removal::BranchKept);
        }
        branches::delete_at(self.git, self.repo, reference, tip).await
    }

    async fn retire(&self, reference: &str, name: &str, tip: &str, path: &str) -> R<Retirement> {
        let git = self.git;
        let repo = self.repo;
        if self.busy(name) {
            return Ok(Retirement::Keep("held_branch"));
        }
        if path.is_empty() {
            if crate::git::worktree::worker_folder_remains(self.home, repo, name) {
                return Ok(Retirement::Keep("orphan_folder"));
            }
            let Some(root) = workspace_root(self.home) else {
                return Ok(Retirement::Keep("workspace_root"));
            };
            if !paths::repo_workspace_names(repo).iter().any(|name| {
                let project = root.join(name);
                workspace_owner(&project)
                    .is_ok_and(|path| paths::same_folder(Path::new(&path), Path::new(repo)))
            }) {
                return Ok(Retirement::Keep("unverified_project"));
            }
            if !branch_idle(git, repo, reference, self.cutoff).await? {
                return Ok(Retirement::Keep("recent_ref"));
            }
            Ok(Retirement::BranchOnly)
        } else {
            let real = Path::new(path);
            let Some(identity) = managed_worker(self.home, repo, real) else {
                return Ok(Retirement::Keep("unverified_checkout"));
            };
            // Creation precedes tab registration. Avoid claiming or measuring a
            // fresh checkout, even when its tip is old and already integrated.
            if !real.join(".git").symlink_metadata().is_ok_and(|meta| {
                meta.modified().is_ok() && disk::mtime_ms(&meta) < self.cutoff as f64
            }) || crate::disk::cleanup::archive_hook(repo, path)
            {
                return Ok(Retirement::Keep("recent_or_archive_hook"));
            }
            let events = self
                .ctx
                .with(|p| p.desktop.as_ref().map(|d| d.events.clone()))
                .ok_or_else(crate::pool::no_desktop)?;
            if !cfg!(windows) {
                unused(&events, real).await?;
            }
            let claim = claim(self.ctx, real, true).await?;
            #[cfg(test)]
            super::tests::judged(path).await;
            let Some(sessions) = idle_sessions(self.users, path, self.cutoff).await? else {
                return Ok(Retirement::Keep("session_or_item"));
            };
            let port = self.ctx.out.id();
            if self.busy(name) || windows_lifecycle::pending_exit_in(port, path) {
                return Ok(Retirement::Keep("pending_open"));
            }
            let bytes = call_in(
                &events,
                "disk.sizesBytes",
                json!({"path":path, "reuse":false}),
                self.scope,
            )
            .await?;
            let dir = self
                .dir
                .to_str()
                .ok_or_else(|| Fault::internal("Invalid disk-care path"))?;
            let current = self.users.recheck();
            let home = self.home.to_owned();
            let scope = self.scope.clone();
            let checkout = path.to_owned();
            let primary = repo.to_owned();
            let settings = self.dir.to_owned();
            let control = self.users.control.clone();
            let go = super::last_word(&claim, sessions.ids(), move || {
                !sessions.unchanged(&control)
                    || scope.cancelled()
                    || !current()
                    || windows_lifecycle::pending_exit_in(port, &checkout)
                    || !matches!(workers_enabled(&settings, &primary), Ok(true))
                    || crate::disk::cleanup::archive_hook(&primary, &checkout)
                    || managed_worker(&home, &primary, Path::new(&checkout)).as_ref()
                        != Some(&identity)
            });
            let expected = crate::disk::Expected {
                repo,
                on: Some((name, tip)),
            };
            if remove_worker_orphan(git, self.home, path, &expected, dir, self.cutoff, &go)
                .await?
                .is_none()
            {
                return Ok(Retirement::Keep("protected_files_or_activity"));
            }
            Ok(Retirement::Removed(
                bytes["bytes"].as_u64().unwrap_or_default(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{pause, paused_at};
    use super::*;
    use crate::git::{repo_at, run::test_support::git, sh};
    use std::fs;

    #[tokio::test]
    async fn cleanup_failure_missing_primary_is_not_a_git_candidate() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("project");
        repo_at(&repo);
        let root = paths::workspaces_root(home.path());
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        let marker = project.join(paths::REPO_MARK);
        let path = repo.to_str().unwrap();
        fs::write(&marker, path).unwrap();
        assert!(marked(&root).contains(path));
        fs::rename(&repo, home.path().join("moved")).unwrap();
        assert!(read::primary_root(&git(), path).await.is_err());
        assert!(!marked(&root).contains(path));
        assert_eq!(fs::read_to_string(marker).unwrap(), path);
        fs::rename(home.path().join("moved"), &repo).unwrap();
        assert!(marked(&root).contains(path));
    }

    async fn board(ctx: &Ctx) -> BuildSweep<'_> {
        let control = super::super::tests::own_control(ctx, None);
        BuildSweep::holding(ctx, control, |control| control.checkout_users())
            .await
            .unwrap()
    }

    /// One landed worker's worktree nobody uses as the pass begins. `before` runs before the pass claims it, `meanwhile`
    /// once it has.
    async fn swept_on(
        ctx: &Ctx,
        before: impl AsyncFnOnce(&Path),
        rows: impl Fn(&Path) -> serde_json::Value + 'static,
        meanwhile: impl AsyncFnOnce(&Ctx, &Path),
    ) -> bool {
        let home = tempfile::tempdir().unwrap();
        let home = disk::real(home.path()).await.map(|real| (real, home));
        let (home, _home) = home.unwrap();
        let base = home.join("project");
        repo_at(&base);
        let tree = paths::workspaces_root(&home).join("project/worker");
        fs::create_dir_all(tree.parent().unwrap()).unwrap();
        let path = tree.to_str().unwrap().to_owned();
        sh(
            &base,
            &["worktree", "add", "-qb", "momo/agent/worker", &path],
        );
        let (git, saved, dir) = (git(), BTreeSet::new(), home.join("disk-care"));
        let mut pass = Pass {
            ctx,
            cutoff: momo_base::clock::now_ms() + 60_000,
            trigger: "hourly",
            git: &git,
            repo: base.to_str().unwrap(),
            home: &home,
            users: &mut board(ctx).await,
            scope: &Scope::detached(),
            saved: &saved,
            dir: &dir,
        };
        before(&tree).await;
        let (at, go) = pause(&path);
        let listed = tree.clone();
        let listed: Box<dyn Fn() -> serde_json::Value> = Box::new(move || rows(&listed));
        let run = desktop_control::LISTED.scope(listed, pass.run());
        let (run, ()) = tokio::join!(paused_at(&path, run), async {
            at.await.expect("the pass never judged the worktree");
            go.send(()).unwrap();
            meanwhile(ctx, &tree).await;
        });
        let count = run.unwrap().count;
        pass.users.control.host.port().close();
        assert_eq!(count, usize::from(!tree.exists()));
        assert_eq!(
            tree.exists(),
            !sh(&base, &["branch", "--list", "momo/agent/worker"]).is_empty()
        );
        !tree.exists()
    }

    async fn swept_after(
        before: impl AsyncFnOnce(&Path),
        rows: impl Fn(&Path) -> serde_json::Value + 'static,
        meanwhile: impl AsyncFnOnce(&Ctx, &Path),
    ) -> bool {
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        swept_on(&ctx, before, rows, meanwhile).await
    }

    async fn swept(
        rows: impl Fn(&Path) -> serde_json::Value + 'static,
        meanwhile: impl AsyncFnOnce(&Ctx, &Path),
    ) -> bool {
        swept_after(async |_| {}, rows, meanwhile).await
    }

    /// F25: the session came just before the pass claimed the folder, and the catalog is a copy from before that.
    #[tokio::test]
    async fn a_session_that_just_came_keeps_the_folder_though_no_list_names_it() {
        let comes = async |tree: &Path| {
            fs::create_dir(tree.join("src")).unwrap();
            momo_base::disk::arriving(&tree.join("src")).await.unwrap();
        };
        assert!(!swept_after(comes, |_| json!([]), async |_, _| {}).await);
    }

    /// F25: a session that comes once the pass has the folder is refused, and the folder goes.
    #[tokio::test]
    async fn no_session_comes_to_an_orphan_worktree_while_it_goes() {
        let comes = async |_: &Ctx, tree: &Path| {
            let refused = momo_base::disk::arriving(tree).await.unwrap_err();
            assert_eq!(refused.code, "worktree_removing");
        };
        assert!(swept(|_| json!([]), comes).await);
    }

    #[tokio::test]
    async fn an_orphan_worktree_nobody_came_to_goes() {
        assert!(swept(|_| json!([]), async |_, _| {}).await);
    }

    #[tokio::test]
    async fn owner_input_or_unreadable_history_protects_the_checkout() {
        let (dir, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let session = dir.path().join("worker.jsonl");
        let input = r#"{"role":"user","content":"owner's old request"}"#;
        fs::write(&session, input).unwrap();
        let id = session.clone();
        let old = move |tree: &Path| json!([{"path":id,"cwd":tree,"modified":"2020-01-01T00:00:00Z","prompted":true}]);
        assert!(!swept_on(&ctx, async |_| {}, old, async |_, _| {}).await);
        let unknown =
            |tree: &Path| json!([{"path":"missing","cwd":tree,"modified":"2020-01-01T00:00:00Z"}]);
        assert!(!swept_on(&ctx, async |_| {}, unknown, async |_, _| {}).await);
        assert_eq!(fs::read_to_string(&session).unwrap(), input);
        fs::write(&session, r#"{"role":"assistant","content":"Result: ok"}"#).unwrap();
        let automated = move |tree: &Path| json!([{"path":session,"cwd":tree,"modified":"2020-01-01T00:00:00Z"}]);
        assert!(swept_on(&ctx, async |_| {}, automated, async |_, _| {}).await);
    }

    #[tokio::test]
    async fn an_unknown_review_status_neither_pins_an_idle_tree_nor_waives_history() {
        let (dir, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let session = dir.path().join("review.jsonl");
        let review = || {
            let id = session.clone();
            move |tree: &Path| json!([{"path":id,"cwd":tree,"modified":"2020-01-01T00:00:00Z","status":"unknown","autoClosedChild":true}])
        };
        assert!(!swept_on(&ctx, async |_| {}, review(), async |_, _| {}).await);
        fs::write(
            &session,
            r#"{"role":"user","content":"Please check this."}"#,
        )
        .unwrap();
        assert!(!swept_on(&ctx, async |_| {}, review(), async |_, _| {}).await);
        fs::write(&session, r#"{"role":"assistant","content":"APPROVE"}"#).unwrap();
        assert!(swept_on(&ctx, async |_| {}, review(), async |_, _| {}).await);
    }

    #[tokio::test]
    async fn cleanup_distinguishes_empty_catalogs_from_incomplete_publications() {
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let complete = json!({
            "version": "1", "sessions": [],
            "sources": {"native":true, "stock":true, "live":true}
        });
        let read = |value: serde_json::Value| {
            desktop_control::LISTED.scope(
                Box::new(move || value.clone()),
                desktop_control::stored_sessions(&ctx),
            )
        };
        for source in ["native", "stock", "live"] {
            let mut partial = complete.clone();
            partial["sources"][source] = json!(false);
            assert_eq!(read(partial).await.unwrap_err().code, "sessions_incomplete");
        }
        assert!(read(json!({"sessions":[]})).await.is_err());
        let mut malformed = complete.clone();
        malformed["sessions"] = json!([{"path":"unlocated"}]);
        assert!(read(malformed).await.is_err());
        assert_eq!(read(complete).await.unwrap(), json!([]));
    }

    #[tokio::test]
    async fn recent_sessions_hold_the_checkout() {
        let recent = |tree: &Path| json!([{"path":"active","cwd":tree,"modified":"2999-01-01"}]);
        assert!(!swept(recent, async |_, _| {}).await);
    }

    #[tokio::test]
    async fn a_running_session_with_an_old_timestamp_holds_the_checkout() {
        let live = |tree: &Path| json!([{"path":"active","cwd":tree,"status":"running","modified":"2020-01-01"}]);
        assert!(!swept(live, async |_, _| {}).await);
    }

    #[tokio::test]
    async fn pending_reopen_holds_the_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("reopening.jsonl")
            .to_string_lossy()
            .into_owned();
        crate::sessions::deleted::ask(&path, None);
        let id = path.clone();
        let asked = move |tree: &Path| json!([{"path":id,"cwd":tree,"modified":"2021-01-01"}]);
        let removed = swept(asked, async |_, _| {}).await;
        crate::sessions::deleted::opened(&path);
        assert!(!removed);
    }

    /// F25: a session handed over or moved to the folder after the pass listed the sessions keeps the worktree.
    #[tokio::test]
    async fn a_session_that_came_to_the_folder_since_the_pass_began_keeps_it() {
        let inside = |tree: &Path| json!([{"cwd":tree.join("src")}]);
        assert!(!swept(inside, async |_, _| {}).await);
    }

    /// F25: nobody asked for this removal, so a tab that opens in the folder meanwhile gets it.
    #[tokio::test]
    async fn an_open_goes_before_the_removal_of_an_orphan_worktree() {
        let opens = async |ctx: &Ctx, tree: &Path| {
            let way = crate::pool::removing::way(ctx, tree.to_str().unwrap()).await;
            assert!(matches!(way, crate::pool::removing::Way::Waited));
        };
        assert!(!swept(|_| json!([]), opens).await);
    }

    #[tokio::test]
    async fn a_reopened_item_keeps_the_checkout_under_the_claim() {
        use super::super::tests::{build_control, isolated};
        use crate::agentctl::journal::items::{ItemLink, ItemRecord};
        if !isolated("a_reopened_item_keeps_the_checkout_under_the_claim") {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let home = disk::real(home.path())
            .await
            .map(|real| (real, home))
            .unwrap();
        let base = home.0.join("project");
        repo_at(&base);
        let tree = paths::workspaces_root(&home.0).join("project/agent-task");
        fs::create_dir_all(tree.parent().unwrap()).unwrap();
        let path = tree.to_str().unwrap();
        let name = "momo/agent/task";
        sh(&base, &["worktree", "add", "-qb", name, path]);
        let next = tree.with_file_name("agent-unrelated");
        let other = "momo/agent/unrelated";
        sh(
            &base,
            &["worktree", "add", "-qb", other, next.to_str().unwrap()],
        );
        let file = tree.join("README.md");
        #[cfg(unix)]
        let file = {
            let link = home.0.join("linked-readme");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            link
        };
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let _service = build_control(&ctx);
        let mut users = BuildSweep::checkouts(&ctx).await.unwrap();
        let control = users.control.clone();
        let mut pass = Pass {
            ctx: &ctx,
            cutoff: momo_base::clock::now_ms() + 60_000,
            trigger: "hourly",
            git: &git(),
            repo: base.to_str().unwrap(),
            home: &home.0,
            users: &mut users,
            scope: &Scope::detached(),
            saved: &BTreeSet::new(),
            dir: profile.path(),
        };
        let (at, go) = pause(path);
        let run = desktop_control::LISTED.scope(Box::new(|| json!([])), pass.run());
        let (run, ()) = tokio::join!(paused_at(path, run), async {
            at.await.unwrap();
            control
                .items()
                .add(ItemRecord {
                    id: "item".into(),
                    bot: "bot".into(),
                    session: "home".into(),
                    status: "waiting".into(),
                    links: vec![ItemLink {
                        kind: "file".into(),
                        target: file.to_string_lossy().into_owned(),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .unwrap();
            go.send(()).unwrap();
        });
        // Refresh the bindings for the next worker in the same pass.
        assert_eq!(run.unwrap().count, 1);
        assert!(tree.exists());
        assert!(!next.exists());
        assert!(sh(&base, &["branch", "--list", other]).is_empty());
        for status in ["working", "waiting", "needs_you", "done"] {
            control
                .items()
                .change("item", |item| item.status = status.into())
                .unwrap();
            let result = desktop_control::LISTED
                .scope(Box::new(|| json!([])), pass.run())
                .await
                .unwrap();
            if status != "done" {
                assert!(pass.users.occupied.contains(file.to_str().unwrap()));
                assert!(
                    pass.users
                        .occupied
                        .contains(tree.join("README.md").to_str().unwrap())
                );
            }
            assert_eq!(result.count, usize::from(status == "done"), "{status}");
            assert_eq!(tree.exists(), status != "done");
            assert_eq!(
                sh(&base, &["branch", "--list", name]).is_empty(),
                status == "done"
            );
        }
    }

    #[tokio::test]
    async fn a_recent_write_inside_a_clean_worker_keeps_it() {
        let before = async |tree: &Path| {
            let file = fs::File::options()
                .write(true)
                .open(tree.join("README.md"))
                .unwrap();
            file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
                .unwrap();
        };
        assert!(!swept_after(before, |_| json!([]), async |_, _| {}).await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_process_entering_a_worker_under_the_claim_keeps_it() {
        let mut child = None;
        let run = swept(
            |_| json!([]),
            async |_, tree: &Path| {
                child = Some(
                    std::process::Command::new("cat")
                        .current_dir(tree)
                        .stdin(std::process::Stdio::piped())
                        .spawn()
                        .unwrap(),
                );
            },
        )
        .await;
        let mut child = child.unwrap();
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(!run);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlinked_checkout_or_workspace_root_never_authorizes_removal() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let root = paths::workspaces_root(home.path());
        let project = root.join("project");
        let tree = project.join("worker");
        let other = home.path().join("outside");
        let repo = home.path().join("project");
        let repo = repo.to_str().unwrap();
        fs::create_dir_all(&project).unwrap();
        fs::create_dir(&other).unwrap();
        fs::write(other.join(".git"), "outside").unwrap();
        symlink(&other, &tree).unwrap();
        assert!(managed_worker(home.path(), repo, &tree).is_none());
        fs::remove_file(&tree).unwrap();
        fs::rename(&other, &tree).unwrap();
        assert!(managed_worker(home.path(), repo, &tree).is_some());
        fs::rename(&root, &other).unwrap();
        symlink(&other, &root).unwrap();
        assert!(managed_worker(home.path(), repo, &tree).is_none());
        assert_eq!(fs::read_to_string(tree.join(".git")).unwrap(), "outside");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_deleted_paired_worker_releases_its_checkout_but_a_pending_open_keeps_it() {
        use super::super::tests::{build_control, isolated};
        use crate::sessions::deleted;
        if !isolated("a_deleted_paired_worker_releases_its_checkout_but_a_pending_open_keeps_it") {
            return;
        }
        let home = paths::momo_home().canonicalize().unwrap();
        let base = home.join("project");
        repo_at(&base);
        let tree = paths::workspaces_root(&home).join("project/agent-far");
        fs::create_dir_all(tree.parent().unwrap()).unwrap();
        let name = "momo/agent/far";
        sh(
            &base,
            &["worktree", "add", "-qb", name, tree.to_str().unwrap()],
        );
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let session = home.join("worker.jsonl").to_string_lossy().into_owned();
        let key = "a".repeat(32);
        let receipt = json!({
            "peer":"owner", "tab":format!("item-{key}"), "item":"job", "generation":1, "effectKey":key,
            "worktree":["request", {"path":tree, "branch":name, "baseCwd":base}],
            "backend":crate::agent::BackendId::Omp, "opened":true, "session":session,
            "first":"f".repeat(64), "confirmed":true
        });
        let file = profile.path().join("paired-item-opens.json");
        let bytes = serde_json::to_vec(&[receipt]).unwrap();
        fs::write(&file, &bytes).unwrap();
        let _control = build_control(&ctx);
        let run = || {
            desktop_control::LISTED.scope(
                Box::new(|| json!([])),
                sweep(&ctx, Scope::detached(), u64::MAX, "hourly"),
            )
        };
        // First prompt delivery is not completion. A missing tab or catalog row proves nothing.
        assert_eq!(run().await.unwrap().totals(), (0, 0));
        deleted::ask(&session, None);
        deleted::add_of(&session, None, None);
        assert_eq!(run().await.unwrap().totals(), (0, 0));
        assert!(tree.exists());
        deleted::opened(&session);
        assert_eq!(run().await.unwrap().count, 1);
        assert!(!tree.exists());
        assert!(sh(&base, &["branch", "--list", name]).is_empty());
        assert_eq!(fs::read(file).unwrap(), bytes);
        deleted::clear(&session);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn disk_care_discovers_linked_workers_and_only_managed_leftover_refs() {
        use super::super::tests::{build_control, isolated};
        if !isolated("disk_care_discovers_linked_workers_and_only_managed_leftover_refs") {
            return;
        }
        let home = paths::momo_home().canonicalize().unwrap();
        let base = home.join("project");
        repo_at(&base);
        let project = paths::workspaces_root(&home).join("project");
        let tree = project.join("worker");
        fs::create_dir_all(&project).unwrap();
        let name = "momo/agent/worker";
        let leftover = "momo/agent/leftover";
        sh(
            &base,
            &["worktree", "add", "-qb", name, tree.to_str().unwrap()],
        );
        sh(&base, &["branch", leftover]);
        // Even a primary checkout nested in the discovery root is not managed.
        let other = project.join("unrelated");
        repo_at(&other);
        sh(&other, &["branch", leftover]);
        sh(&other, &["checkout", "-qb", name]);
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let _control = build_control(&ctx);
        let run = |cutoff| {
            desktop_control::LISTED.scope(
                Box::new(|| json!([])),
                sweep(&ctx, Scope::detached(), cutoff, "hourly"),
            )
        };
        assert_eq!(run(0).await.unwrap().totals(), (0, 0));
        assert!(tree.exists());
        let (bytes, count) = run(u64::MAX).await.unwrap().totals();
        assert!(bytes > 0);
        assert_eq!(count, 1);
        assert!(!tree.exists());
        assert!(sh(&base, &["branch", "--list", name]).is_empty());
        assert!(!sh(&base, &["branch", "--list", leftover]).is_empty());
        fs::write(project.join(paths::REPO_MARK), base.to_str().unwrap()).unwrap();
        assert_eq!(run(u64::MAX).await.unwrap().totals(), (0, 0));
        assert!(sh(&base, &["branch", "--list", leftover]).is_empty());
        assert!(other.join("README.md").exists());
        assert!(!sh(&other, &["branch", "--list", leftover]).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn removed_projects_use_fetched_bases_but_a_late_opt_out_keeps_the_worker() {
        use super::super::tests::{build_control, isolated};
        if !isolated("removed_projects_use_fetched_bases_but_a_late_opt_out_keeps_the_worker") {
            return;
        }
        let home = paths::momo_home().canonicalize().unwrap();
        let root = paths::workspaces_root(&home);
        let branch = "momo/agent/finished";
        for (project, landed) in [
            ("removed", "main"),
            ("integration", "test"),
            ("graft", "graft"),
            ("disabled", "main"),
        ] {
            let base = home.join(project);
            repo_at(&base);
            let parent = root.join(project);
            fs::create_dir_all(&parent).unwrap();
            fs::write(parent.join(paths::REPO_MARK), base.to_str().unwrap()).unwrap();
            let tree = parent.join("finished");
            sh(
                &base,
                &["worktree", "add", "-qb", branch, tree.to_str().unwrap()],
            );
            fs::write(tree.join("work.txt"), "landed only on the remote").unwrap();
            sh(&tree, &["add", "work.txt"]);
            sh(&tree, &["commit", "-qm", "landed"]);
            if landed == "graft" {
                let head = sh(&base, &["rev-parse", "HEAD"]);
                let tip = sh(&tree, &["rev-parse", "HEAD"]);
                sh(&base, &["config", "advice.graftFileDeprecated", "false"]);
                fs::write(
                    base.join(".git/info/grafts"),
                    format!("{head} {tip}\n{tip}\n"),
                )
                .unwrap();
                continue;
            }
            let reference = format!("refs/remotes/origin/{landed}");
            sh(&base, &["remote", "add", "origin", "."]);
            sh(&base, &["update-ref", &reference, branch]);
            if landed == "test" {
                sh(
                    &base,
                    &["symbolic-ref", "refs/remotes/origin/HEAD", &reference],
                );
            }
        }
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let _control = build_control(&ctx);
        let file = ctx.with(|pool| {
            pool.desktop
                .as_ref()
                .unwrap()
                .profile
                .join("disk-care/cleanup.json")
        });
        let kept = root.join("disabled/finished");
        let path = kept.to_str().unwrap();
        let (at, go) = pause(path);
        let run = desktop_control::LISTED.scope(
            Box::new(|| json!([])),
            sweep(&ctx, Scope::detached(), u64::MAX, "hourly"),
        );
        let (report, ()) = tokio::join!(paused_at(path, run), async {
            at.await.unwrap();
            rules::set_policy(
                &file,
                None,
                Some((
                    home.join("disabled").to_str().unwrap(),
                    &json!({"mode":"off"}),
                )),
            )
            .unwrap();
            go.send(()).unwrap();
        });
        let report = report.unwrap();
        for (name, landed) in [("removed", "main"), ("integration", "test")] {
            assert!(!root.join(name).join("finished").exists(), "{report:?}");
            let repo = home.join(name);
            assert!(sh(&repo, &["branch", "--list", branch]).is_empty());
            assert_eq!(
                sh(
                    &repo,
                    &["show", &format!("refs/remotes/origin/{landed}:work.txt")]
                ),
                "landed only on the remote"
            );
        }
        assert!(kept.join("work.txt").exists(), "{report:?}");
        assert!(root.join("graft/finished/work.txt").exists(), "{report:?}");
        assert!(!sh(&home.join("graft"), &["branch", "--list", branch]).is_empty());
        assert_eq!(report.count, 2);
        assert_eq!(report.failed, 0);
        assert_eq!(report.kept.values().sum::<usize>(), 2);
    }

    #[tokio::test]
    async fn retries_merged_workers_and_refs_without_a_session_or_worktree() {
        let home = tempfile::tempdir().unwrap();
        let real_home = disk::real(home.path()).await.unwrap();
        let base = real_home.join("project");
        repo_at(&base);
        let repo = base.to_str().unwrap();
        let root = paths::workspaces_root(&real_home).join("project");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(paths::REPO_MARK), repo).unwrap();
        let legacy = paths::legacy_worktrees_root(home.path()).join("gui-old-1234567");
        let branch = |slug: &str| format!("momo/agent/{slug}");
        let add = |path: &Path, name: &str| {
            sh(
                &base,
                &["worktree", "add", "-qb", name, path.to_str().unwrap()],
            );
        };
        let present = |name: &str| !sh(&base, &["branch", "--list", name]).is_empty();
        sh(&base, &["checkout", "-qb", "dev"]);
        let tree = root.join("worker");
        add(&tree, &branch("worker"));
        fs::write(
            tree.join(".gitignore"),
            "target/\nnode_modules/\n.godot/\n.venv/\n.env\n",
        )
        .unwrap();
        sh(&tree, &["add", ".gitignore"]);
        sh(&tree, &["commit", "-qm", "worker feature"]);
        sh(&base, &["merge", "--ff-only", &branch("worker")]);
        // A stale upstream must not keep a branch already landed in dev.
        sh(&tree, &["branch", "--set-upstream-to=main"]);
        #[cfg(unix)]
        {
            fs::create_dir(tree.join("target")).unwrap();
            fs::write(
                tree.join("target/CACHEDIR.TAG"),
                "Signature: 8a477f597d28d172789f06886806bc55\n",
            )
            .unwrap();
        }
        add(&legacy, &branch("old"));
        let other = home.path().join("outside");
        add(&other, &branch("outside"));
        add(&root.join("personal"), "feature/personal");
        for slug in [
            "dirty",
            "staged",
            "private",
            "untracked",
            "ignored",
            "broken",
            "open",
            "locked",
            "unmerged",
            "stored",
        ] {
            add(&root.join(slug), &branch(slug));
        }
        fs::write(root.join("dirty/README.md"), "mine").unwrap();
        fs::write(root.join("staged/README.md"), "mine").unwrap();
        sh(&root.join("staged"), &["add", "README.md"]);
        fs::write(base.join(".env"), "same").unwrap();
        fs::write(root.join("private/.env"), "same").unwrap();
        fs::write(root.join("untracked/notes"), "mine").unwrap();
        fs::write(root.join("ignored/.env"), "mine").unwrap();
        fs::create_dir(root.join("ignored/.venv")).unwrap();
        fs::write(root.join("ignored/.venv/local"), "mine").unwrap();
        sh(
            &base,
            &["worktree", "lock", root.join("locked").to_str().unwrap()],
        );
        let bad = root.join("broken");
        let admin = sh(&bad, &["rev-parse", "--absolute-git-dir"]);
        fs::write(Path::new(&admin).join("index"), "broken").unwrap();
        sh(
            &root.join("unmerged"),
            &["commit", "--allow-empty", "-qm", "not landed"],
        );
        sh(
            &base,
            &["branch", &branch("unmerged-alone"), &branch("unmerged")],
        );
        for name in [
            "momo/agent/orphan",
            "momo/agent/saved",
            "personal",
            "momo/saved/mine",
        ] {
            sh(&base, &["branch", name]);
        }
        sh(&base, &["checkout", "-q", "main"]);
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        ctx.with(|pool| {
            pool.entries[0].cwd = Some(root.join("open").to_string_lossy().into_owned())
        });
        let dir = home.path().join("disk-care");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("saved.json"), r#"[{"branch":"momo/agent/saved"}]"#).unwrap();
        let git = git();
        let saved = saved_branches(&dir).unwrap();
        // Match sweep's normalization when TMPDIR is an alias such as /var on macOS.
        let stored = root.join("stored").to_string_lossy().into_owned();
        let held = super::super::real_folders(vec![stored]).await;
        let mut pass = Pass {
            ctx: &ctx,
            cutoff: 0,
            trigger: "hourly",
            git: &git,
            repo,
            home: &real_home,
            users: &mut board(&ctx).await,
            scope: &Scope::detached(),
            saved: &saved,
            dir: &dir,
        };
        // The profile's own catalog, not this computer's.
        let run = async |pass: &mut Pass<'_, '_>| {
            let rows = json!([{"cwd":held[0]}]);
            let listed: Box<dyn Fn() -> serde_json::Value> = Box::new(move || rows.clone());
            desktop_control::LISTED.scope(listed, pass.run()).await
        };
        run(&mut pass).await.unwrap();
        assert!(tree.exists() && legacy.exists());
        assert!(present(&branch("orphan")));
        pass.cutoff = momo_base::clock::now_ms() + 60_000;
        let report = run(&mut pass).await.unwrap();
        assert!(report.kept["unmerged"] >= 1);
        assert!(report.kept["protected_files_or_activity"] >= 1);
        assert!(!tree.exists());
        assert!(legacy.exists() && present(&branch("old")));
        for slug in ["worker", "orphan"] {
            assert!(!present(&branch(slug)), "{slug}")
        }
        for slug in [
            "dirty",
            "staged",
            "private",
            "untracked",
            "ignored",
            "broken",
            "open",
            "locked",
            "unmerged",
            "stored",
        ] {
            assert!(root.join(slug).exists() && present(&branch(slug)), "{slug}");
        }
        for name in [
            "momo/agent/unmerged-alone",
            "momo/agent/outside",
            "momo/agent/saved",
            "feature/personal",
            "personal",
            "momo/saved/mine",
            "dev",
            "main",
        ] {
            assert!(present(name), "{name}");
        }
        assert!(other.exists() && root.join("personal").exists());
        sh(
            &base,
            &["worktree", "unlock", root.join("locked").to_str().unwrap()],
        );
        ctx.with(|pool| pool.entries[0].cwd = None);
        fs::remove_file(root.join("ignored/.env")).unwrap();
        run(&mut pass).await.unwrap();
        assert!(root.join("ignored/.venv/local").exists());
        assert!(!root.join("locked").exists() && !root.join("open").exists());
        assert!(marked(root.parent().unwrap()).contains(repo));
        pass.users.control.host.port().close();
    }
}
