//! Workspaces whose Git registration has disappeared. Recover verified
//! build products independently. A whole folder must be empty with a
//! creation receipt, or hold only its exact stale Git pointer and files
//! whose contents match the integrated worker commit.

use super::{
    BuildSweep, Events, Fault, Git, R, Removal, Scope, branches, checkout, claim,
    default_git_runner, disk, note, read, retired, unused,
};
use crate::agentctl::journal::bots::WorkerOrigin;
use crate::disk::{Confirmed, Sweep, removal};
use crate::git::{
    left_behind,
    worktree::{
        local_runner,
        unregistered::{self, Orphan},
    },
};
use crate::pool::{state::Ctx, windows_lifecycle};
use momo_base::{paths, run::Runner};
use std::path::Path;

/// Git reads metadata from the verified primary, but its index is built
/// from the worker's exact tip and deleted with the temporary directory.
/// No checkout, repair, pruning or write to either working tree.
struct Index {
    git: Git,
    scratch: tempfile::TempDir,
}

impl Index {
    async fn read(mut runner: Runner, tree: &Orphan, tip: &str, scope: &Scope) -> R<Self> {
        let scratch = tempfile::Builder::new()
            .prefix("momo-orphan-index-")
            .tempdir()
            .map_err(Fault::io)?;
        let index = scratch.path().join("index");
        let index = index
            .to_str()
            .ok_or_else(|| Fault::internal("Invalid temporary index path"))?;
        runner.env.insert("GIT_INDEX_FILE".into(), index.to_owned());
        runner.args.extend([
            "--no-replace-objects".into(),
            format!("--git-dir={}/.git", tree.primary),
            format!("--work-tree={}", tree.path),
            "-c".into(),
            format!("core.hooksPath={}", scratch.path().display()),
            "-c".into(),
            "core.splitIndex=false".into(),
            "-c".into(),
            "core.sparseCheckout=false".into(),
            "-c".into(),
            "core.fsmonitor=false".into(),
        ]);
        let git = Git::new(runner, scope.clone());
        git.text(&tree.path, &["read-tree", "--no-sparse-checkout", tip])
            .await?;
        Ok(Self { git, scratch })
    }

    async fn matches(&self, tree: &Orphan, tip: &str) -> R<bool> {
        if !self
            .scratch
            .path()
            .join("index")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && !disk::linked(&m))
        {
            return Ok(false);
        }
        let result = self
            .git
            .raw(
                &tree.path,
                &[
                    "diff-index",
                    "--cached",
                    "--quiet",
                    "--no-ext-diff",
                    "--no-textconv",
                    tip,
                    "--",
                ],
            )
            .await?;
        Ok(result.code == 0 && !result.truncated && result.stderr.is_empty())
    }
}

struct Pass<'a> {
    home: &'a Path,
    settings: &'a Path,
    events: &'a Events,
    users: &'a BuildSweep<'a>,
    git: &'a Git,
    runner: &'a Runner,
    scope: &'a Scope,
    cutoff: u64,
    artifact_cutoff: u64,
}

enum Outcome {
    Kept(&'static str),
    Removed(u64, String),
    Builds(Confirmed),
}

impl Pass<'_> {
    fn owned(&self, tree: &Orphan, cutoff: u64) -> bool {
        if tree.pointer {
            return true;
        }
        let bots = self.users.control.bots();
        bots.can_reconcile()
            && bots
                .all()
                .iter()
                .flat_map(|bot| &bot.workers)
                .any(|worker| {
                    worker.device.is_none()
                        && worker.origin == Some(WorkerOrigin::Opened)
                        && worker.branch.as_ref() == Some(&tree.branch)
                        && paths::same_folder(Path::new(&worker.cwd), Path::new(&tree.path))
                        && !worker.session.is_empty()
                        && !self.users.working.uses_session(&worker.session)
                        && !crate::sessions::deleted::asked(&worker.session)
                        && momo_base::clock::parse_iso(&worker.since)
                            .is_some_and(|at| at.is_finite() && at < cutoff as f64)
                })
    }

    fn available(&self, tree: &Orphan, cutoff: u64) -> bool {
        self.idle(tree, cutoff) && tree.unchanged(self.home)
    }

    fn idle(&self, tree: &Orphan, cutoff: u64) -> bool {
        let users = self.users;
        let ctx = users.ctx;
        ctx.out.open()
            && !self.scope.cancelled()
            && users.current()
            && !users.working.uses_branch(&tree.branch)
            && !users.protected(&tree.path)
            && !windows_lifecycle::pending_exit_in(ctx.out.id(), &tree.path)
            && !ctx.with(|pool| {
                pool.quitting
                    || pool.entries.iter().any(|entry| {
                        entry.device.is_none()
                            && entry
                                .worktree
                                .as_ref()
                                .is_some_and(|w| w["branch"] == tree.branch)
                    })
            })
            && self.owned(tree, cutoff)
    }

    fn permitted(&self, tree: &Orphan) -> R<bool> {
        let dir = self
            .settings
            .to_str()
            .ok_or_else(|| Fault::internal("Invalid disk-care path"))?;
        Ok(retired::workers_enabled(self.settings, &tree.primary)?
            && !removal::saved_record(dir, &tree.path)?
            && !removal::saved_branches(self.settings)?.contains(&tree.branch)
            && !crate::disk::cleanup::archive_hook(&tree.primary, &tree.path))
    }

    /// No Git registration is reconstructed. Every ordinary file must be
    /// byte-identical to the merged commit and retain its identity while
    /// the folder is held aside. An unverified link, ignored file or extra file vetoes it.
    #[cfg(unix)]
    async fn retire(&self, tree: &Orphan, claim: &super::Claim, tip: &str) -> R<Option<Outcome>> {
        let (repo, path, name) = (&tree.primary, &tree.path, &tree.branch);
        let reference = format!("refs/heads/{name}");
        let cutoff = self.cutoff;
        if !tree.pointer
            || !tree.idle(cutoff)
            || !retired::branch_idle(self.git, repo, &reference, cutoff).await?
            || !branches::worker_integrated(self.git, repo, name, tip).await?
        {
            return Ok(None);
        }
        let Some(sessions) = retired::idle_sessions(self.users, path, cutoff).await? else {
            return Ok(None);
        };
        let Some(clean) = removal::orphan::verify(self.git, tree, tip, cutoff).await? else {
            return Ok(None);
        };
        let kept = Some(Outcome::Kept("orphan_changed"));
        if claim.wanted()
            || !self.available(tree, cutoff)
            || !tree.idle(cutoff)
            || !self.permitted(tree)?
            || unused(self.events, Path::new(path)).await.is_err()
        {
            return Ok(kept);
        }
        let held = clean.hold()?;
        let hidden = super::claim(self.users.ctx, held.path(), true).await?;
        #[cfg(test)]
        super::tests::judged(path).await;
        let Some(held) = held.recheck(self.scope).await? else {
            return Ok(kept);
        };
        let valid = || {
            !claim.wanted()
                && !hidden.wanted()
                && self.idle(tree, cutoff)
                && tree.moved(self.home, held.path())
        };
        let commit = super::last_word(claim, sessions.ids(), || false);
        if !valid()
            || !self.permitted(tree)?
            || tree.tip(self.git).await?.as_deref() != Some(tip)
            || !retired::branch_idle(self.git, repo, &reference, cutoff).await?
            || !branches::worker_integrated(self.git, repo, name, tip).await?
            || retired::idle_sessions(self.users, path, cutoff)
                .await?
                .as_ref()
                != Some(&sessions)
            || unused(self.events, held.path()).await.is_err()
            || !valid()
            || !self.permitted(tree)?
            || !sessions.unchanged(&self.users.control)
            || !hidden.commit(|| false)()
            || !commit()
        {
            return Ok(kept);
        }
        Ok(Some(Outcome::Removed(
            held.remove(self.scope).await?,
            tip.into(),
        )))
    }

    async fn examine(&self, tree: &Orphan) -> R<Outcome> {
        use Outcome::Kept;
        let _lock = checkout::lock(&tree.primary).await;
        let folder = Path::new(&tree.path);
        if !tree.unchanged(self.home) {
            return Ok(Kept("orphan_changed"));
        }
        let empty = left_behind::is_empty_folder(folder);
        let cutoff = if empty {
            self.cutoff
        } else {
            self.artifact_cutoff
        };
        if !self.owned(tree, cutoff) {
            return Ok(Kept("orphan_unverified"));
        }
        if !tree.idle(cutoff) {
            return Ok(Kept("recent"));
        }
        if !self.permitted(tree)? {
            return Ok(Kept("orphan_protected"));
        }
        let Ok(claim) = claim(self.users.ctx, folder, true).await else {
            return Ok(Kept("in_use"));
        };
        if !self.available(tree, cutoff) {
            return Ok(Kept("in_use"));
        }
        if let Err(error) = unused(self.events, folder).await {
            return Ok(Kept(if error.code == "in_use" {
                "in_use"
            } else {
                "process_unknown"
            }));
        }
        let Some(sessions) = retired::quiet_sessions(self.users, &tree.path, cutoff).await? else {
            return Ok(Kept("session"));
        };
        let Some(tip) = tree.tip(self.git).await? else {
            return Ok(Kept("orphan_ref"));
        };
        let reference = format!("refs/heads/{}", tree.branch);
        if !retired::branch_idle(self.git, &tree.primary, &reference, cutoff).await? {
            return Ok(Kept("recent_or_unknown_ref"));
        }
        let ready = async || -> R<bool> {
            Ok(self.available(tree, cutoff)
                && self.permitted(tree)?
                && tree.tip(self.git).await?.as_ref() == Some(&tip)
                && retired::branch_idle(self.git, &tree.primary, &reference, cutoff).await?
                && retired::quiet_sessions(self.users, &tree.path, cutoff)
                    .await?
                    .as_ref()
                    == Some(&sessions)
                && unused(self.events, folder).await.is_ok())
        };
        let go = || {
            self.available(tree, cutoff)
                && sessions
                    .iter()
                    .all(|id| !crate::sessions::deleted::asked(id))
        };
        if empty {
            let Some(history) = retired::idle_sessions(self.users, &tree.path, cutoff).await?
            else {
                return Ok(Kept("session"));
            };
            if !branches::worker_integrated(self.git, &tree.primary, &tree.branch, &tip).await? {
                return Ok(Kept("unmerged"));
            }
            let commit = super::last_word(&claim, sessions.clone(), || false);
            if !ready().await?
                || !tree.idle(cutoff)
                || !go()
                || !self.permitted(tree)?
                || !history.unchanged(&self.users.control)
                || !commit()
            {
                return Ok(Kept("orphan_changed"));
            }
            return Ok(if tree.remove_empty(self.home).map_err(Fault::io)? {
                Outcome::Removed(0, tip)
            } else {
                Kept("orphan_changed")
            });
        }

        #[cfg(unix)]
        if let Some(result) = self.retire(tree, &claim, &tip).await? {
            return Ok(result);
        }

        let claim = claim.inside();
        let index = Index::read(self.runner.clone(), tree, &tip, self.scope).await?;
        let valid = async || -> R<bool> { Ok(index.matches(tree, &tip).await? && ready().await?) };
        if !self.available(tree, cutoff) || !index.matches(tree, &tip).await? {
            return Ok(Kept("orphan_changed"));
        }
        let judged = crate::disk::judge_orphan_artifacts(
            &index.git,
            &tree.primary,
            &tree.path,
            &tip,
            cutoff,
            retired::protected_input(self.users, &tree.path).await?,
            self.scope,
        )
        .await?;
        if !valid().await? || !self.permitted(tree)? {
            return Ok(Kept("orphan_changed"));
        }
        let willing = || !claim.wanted() && go();
        let Some(aside) = judged.and_then(|judged| judged.set_aside(&willing)) else {
            return Ok(Kept("orphan_no_safe_cache"));
        };
        let settled = aside.settle(&index.git, self.scope).await?;
        #[cfg(test)]
        super::tests::judged(&tree.path).await;
        if !valid().await? || !self.permitted(tree)? {
            return Ok(Kept("orphan_changed"));
        }
        let Some(aside) = settled else {
            return Ok(Kept("orphan_changed"));
        };
        let settled = aside.still_idle(&index.git).await?;
        let commit = super::last_word(&claim, sessions.clone(), || false);
        Ok(settled
            .and_then(|aside| aside.confirm(&|| willing() && commit()))
            .map_or(Kept("orphan_changed"), Outcome::Builds))
    }
}

pub(super) async fn sweep(
    ctx: &Ctx,
    scope: &Scope,
    cutoff: u64,
    artifact_cutoff: u64,
    trigger: &str,
) -> R<Sweep> {
    let mut total = Sweep::default();
    let Some(home) = disk::real(paths::momo_home()).await else {
        total.keep("workspace_unverified");
        return Ok(total);
    };
    let root = home.clone();
    let folders = read::blocking(move || unregistered::candidates(&root)).await?;
    if folders.is_empty() {
        return Ok(total);
    }
    let (events, settings) = ctx
        .with(|pool| {
            pool.desktop
                .as_ref()
                .map(|d| (d.events.clone(), d.profile.join("disk-care")))
        })
        .ok_or_else(crate::pool::no_desktop)?;
    let Some(runner) = default_git_runner().await else {
        total.keep("git_missing");
        return Ok(total);
    };
    let runner = local_runner(runner);
    let git = Git::new(runner.clone(), scope.clone());
    let mut users = BuildSweep::checkouts(ctx).await?;
    for entry in folders {
        crate::disk::tree::live(scope)?;
        if !ctx.out.open() || ctx.with(|pool| pool.quitting) {
            break;
        }
        let tree = match entry {
            Ok(tree) => tree,
            Err(reason) => {
                total.keep(reason);
                continue;
            }
        };
        if !users.current() {
            match BuildSweep::checkouts(ctx).await {
                Ok(current) => users = current,
                Err(error) => {
                    total.fail_at("worker-assignments", &tree.path, Some(&tree.branch), &error);
                    continue;
                }
            }
        }
        let pass = Pass {
            home: &home,
            settings: &settings,
            events: &events,
            users: &users,
            git: &git,
            runner: &runner,
            scope,
            cutoff,
            artifact_cutoff,
        };
        let result = match pass.examine(&tree).await {
            Ok(Outcome::Kept(reason)) => {
                total.keep(reason);
                continue;
            }
            Ok(Outcome::Removed(bytes, tip)) => {
                total.add(bytes, 1);
                // The branch stays for the next pass.
                let row = Removal {
                    source: "worktree-landed",
                    trigger: trigger.into(),
                    reason: "merged".into(),
                    repo: tree.primary.clone(),
                    path: Some(tree.path.clone()),
                    branch: Some(tree.branch.clone()),
                    commit: Some(tip),
                    folder_removed: true,
                    ..Default::default()
                };
                note(&settings, row).await;
                continue;
            }
            Ok(Outcome::Builds(builds)) => builds.free_report(scope).await,
            Err(error) => Err(error),
        };
        match result {
            Ok(freed) if freed.count == 0 && freed.kept.is_empty() && freed.failed == 0 => {
                total.keep("orphan_no_safe_cache");
            }
            Ok(freed) => total.merge(freed),
            Err(error) if error.code == "cancelled" => return Err(error),
            Err(error) => total.fail_at("orphan-worktree", &tree.path, Some(&tree.branch), &error),
        }
    }
    Ok(total)
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::tests::{build_control, isolated, pause, paused_at};
    use super::*;
    use crate::agentctl::journal::bots::{BotRecord, BotWorker, WorkerOrigin};
    use crate::git::{repo_at, sh};
    use crate::pool::desktop_control;
    use momo_base::paths;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    fn project() -> (PathBuf, PathBuf) {
        let home = paths::momo_home().canonicalize().unwrap();
        let repo = home.join("project");
        repo_at(&repo);
        let project = paths::workspaces_root(&home).join("project");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join(paths::REPO_MARK), repo.to_str().unwrap()).unwrap();
        (repo, project)
    }

    async fn run(ctx: &Ctx, rows: serde_json::Value, cutoff: u64) -> Sweep {
        run_before(ctx, rows, cutoff, cutoff).await
    }

    async fn run_before(
        ctx: &Ctx,
        rows: serde_json::Value,
        cutoff: u64,
        artifact_cutoff: u64,
    ) -> Sweep {
        desktop_control::LISTED
            .scope(
                Box::new(move || rows.clone()),
                sweep(ctx, &Scope::detached(), cutoff, artifact_cutoff, "hourly"),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn unregistered_worker_recovers_only_proved_ignored_artifacts() {
        if !isolated("unregistered_worker_recovers_only_proved_ignored_artifacts") {
            return;
        }
        let (repo, project) = project();
        let tree = project.join("agent-detached");
        let name = "momo/agent/agent-detached";
        sh(
            &repo,
            &["worktree", "add", "-qb", name, tree.to_str().unwrap()],
        );
        fs::write(tree.join(".gitignore"), "target/\n.env\n").unwrap();
        for folder in ["native/app", "tracked", "private"] {
            let package = tree.join(folder);
            fs::create_dir_all(package.join("target/debug")).unwrap();
            fs::write(package.join("Cargo.toml"), "[workspace]").unwrap();
            fs::write(package.join("target/debug/app"), "compiled").unwrap();
            fs::write(
                package.join("target/CACHEDIR.TAG"),
                "Signature: 8a477f597d28d172789f06886806bc55\n",
            )
            .unwrap();
        }
        fs::write(tree.join("private/target/.env"), "private").unwrap();
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["add", "-f", "tracked/target/debug/app"]);
        sh(&tree, &["commit", "-qm", "worker only"]);
        fs::write(tree.join("README.md"), "edited").unwrap();
        fs::write(tree.join("notes"), "not tracked").unwrap();
        fs::write(tree.join(".env"), "local").unwrap();
        let index = fs::read(repo.join(".git/index")).unwrap();
        let pointer = fs::read(tree.join(".git")).unwrap();
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let _control = build_control(&ctx);
        assert_eq!(run(&ctx, json!([]), u64::MAX).await.count, 0);
        let admin = repo.join(".git/worktrees/agent-detached");
        fs::rename(&admin, repo.join("held-admin")).unwrap();
        assert!(!sh(&repo, &["worktree", "list", "--porcelain"]).contains("agent-detached"));
        assert_eq!(run(&ctx, json!([]), 0).await.count, 0);
        let marker = project.join(paths::REPO_MARK);
        fs::remove_file(&marker).unwrap();
        let unmarked = run(&ctx, json!([]), u64::MAX).await;
        assert_eq!(unmarked.kept.get("workspace_unverified"), Some(&1));
        fs::write(marker, repo.to_str().unwrap()).unwrap();
        let saved = profile.path().join("disk-care/saved.json");
        fs::create_dir_all(saved.parent().unwrap()).unwrap();
        fs::write(&saved, json!([{"path":tree}]).to_string()).unwrap();
        let protected = run(&ctx, json!([]), u64::MAX).await;
        assert_eq!(protected.kept.get("orphan_protected"), Some(&1));
        fs::remove_file(saved).unwrap();
        let active = json!([{"path":"chat","cwd":tree,"status":"running","modified":"2020-01-01"}]);
        assert_eq!(run(&ctx, active, u64::MAX).await.count, 0);
        fs::write(
            tree.join(".git"),
            "gitdir: /unrelated/worktrees/agent-detached\n",
        )
        .unwrap();
        assert_eq!(run(&ctx, json!([]), u64::MAX).await.count, 0);
        fs::write(tree.join(".git"), &pointer).unwrap();
        let path = tree.to_str().unwrap();
        let (at, resume) = pause(path);
        let (interrupted, ()) =
            tokio::join!(paused_at(path, run(&ctx, json!([]), u64::MAX)), async {
                at.await.expect("orphan cache was never inspected");
                assert!(!tree.join("native/app/target").exists());
                fs::rename(repo.join("held-admin"), &admin).unwrap();
                resume.send(()).unwrap();
            });
        assert_eq!(interrupted.count, 0);
        fs::rename(&admin, repo.join("held-admin")).unwrap();
        assert!(tree.join("native/app/target/debug/app").exists());
        // The scratch index uses the primary's object store, but writes to
        // that checkout must not make the orphan look busy forever.
        let cutoff = momo_base::clock::now_ms() + 3 * 3_600_000;
        let mut runner = crate::git::run::test_support::runner();
        runner.env.insert(
            "GIT_COMMITTER_DATE".into(),
            format!("@{} +0000", cutoff / 1000 + 60),
        );
        let head = Git::new(runner, Scope::detached())
            .text(
                repo.to_str().unwrap(),
                &[
                    "commit-tree",
                    "HEAD^{tree}",
                    "-p",
                    "HEAD",
                    "-m",
                    "active primary",
                ],
            )
            .await
            .unwrap();
        sh(&repo, &["update-ref", "refs/heads/main", head.trim()]);
        let result = run_before(&ctx, json!([]), 0, cutoff).await;
        assert_eq!(result.count, 1, "{result:?}");
        assert!(result.bytes > 0);
        assert!(!tree.join("native/app/target").exists());
        for (file, expected) in [
            ("README.md", "edited"),
            ("notes", "not tracked"),
            (".env", "local"),
            ("tracked/target/debug/app", "compiled"),
            ("private/target/.env", "private"),
        ] {
            assert_eq!(fs::read_to_string(tree.join(file)).unwrap(), expected);
        }
        assert_eq!(fs::read(tree.join(".git")).unwrap(), pointer);
        assert_eq!(fs::read(repo.join(".git/index")).unwrap(), index);
        assert!(!admin.exists());
        assert!(!sh(&repo, &["branch", "--list", name]).is_empty());
    }

    #[tokio::test]
    async fn clean_unregistered_worker_requires_exact_contents_and_identity() {
        if !isolated("clean_unregistered_worker_requires_exact_contents_and_identity") {
            return;
        }
        let (repo, project) = project();
        let tree = project.join("agent-clean");
        let name = "momo/agent/agent-clean";
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("src/file.txt"), "original").unwrap();
        fs::write(repo.join(".gitignore"), "*.ignored\n").unwrap();
        sh(&repo, &["add", "-A"]);
        sh(&repo, &["commit", "-qm", "base"]);
        sh(
            &repo,
            &["worktree", "add", "-qb", name, tree.to_str().unwrap()],
        );
        let admin = repo.join(".git/worktrees/agent-clean");
        fs::rename(&admin, repo.join("held-admin")).unwrap();
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let _control = build_control(&ctx);
        let file = tree.join("src/file.txt");
        fs::write(&file, "modified").unwrap();
        assert_eq!(run(&ctx, json!([]), u64::MAX).await.count, 0);
        assert_eq!(fs::read_to_string(&file).unwrap(), "modified");
        fs::remove_file(&file).unwrap();
        let outside = repo.join("src/file.txt");
        std::os::unix::fs::symlink(&outside, &file).unwrap();
        assert_eq!(run(&ctx, json!([]), u64::MAX).await.count, 0);
        fs::remove_file(&file).unwrap();
        fs::hard_link(&outside, &file).unwrap();
        assert_eq!(run(&ctx, json!([]), u64::MAX).await.count, 0);
        fs::remove_file(&file).unwrap();
        fs::write(&file, "original").unwrap();
        for extra in ["personal.ignored", "private"] {
            fs::write(tree.join(extra), "uncommitted").unwrap();
            assert_eq!(run(&ctx, json!([]), u64::MAX).await.count, 0);
            assert_eq!(fs::read_to_string(tree.join(extra)).unwrap(), "uncommitted");
            fs::remove_file(tree.join(extra)).unwrap();
        }
        assert_eq!(run_before(&ctx, json!([]), 0, u64::MAX).await.count, 0);
        let path = tree.to_str().unwrap();
        let (at, resume) = pause(path);
        let (interrupted, ()) =
            tokio::join!(paused_at(path, run(&ctx, json!([]), u64::MAX)), async {
                at.await.expect("clean orphan was never inspected");
                assert!(!tree.exists());
                let held = fs::read_dir(&project)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| {
                        path.file_name()
                            .unwrap()
                            .as_encoded_bytes()
                            .starts_with(b".momo-orphan-")
                    })
                    .unwrap();
                fs::write(held.join("late"), "new data").unwrap();
                resume.send(()).unwrap();
            });
        assert_eq!(interrupted.count, 0);
        assert_eq!(fs::read_to_string(tree.join("late")).unwrap(), "new data");
        assert_eq!(fs::read_to_string(&file).unwrap(), "original");
        fs::remove_file(tree.join("late")).unwrap();
        let allocated = [".git", ".gitignore", "README.md", "src/file.txt"]
            .iter()
            .map(|name| tree.join(name).metadata().unwrap().blocks() * 512)
            .sum::<u64>();
        let result = run(&ctx, json!([]), u64::MAX).await;
        assert_eq!(result.count, 1, "{result:?}");
        assert_eq!(result.bytes, allocated);
        assert!(!tree.exists());
        assert_eq!(fs::read_to_string(outside).unwrap(), "original");
        assert!(!admin.exists());
        assert!(!sh(&repo, &["branch", "--list", name]).is_empty());
    }

    #[tokio::test]
    async fn sole_orphan_git_pointer_needs_its_original_owner_and_integration() {
        if !isolated("sole_orphan_git_pointer_needs_its_original_owner_and_integration") {
            return;
        }
        let (repo, project) = project();
        let tree = project.join("agent-pointer");
        let name = "momo/agent/agent-pointer";
        sh(
            &repo,
            &["worktree", "add", "-qb", name, tree.to_str().unwrap()],
        );
        sh(&tree, &["commit", "--allow-empty", "-qm", "worker"]);
        fs::remove_file(tree.join("README.md")).unwrap();
        fs::rename(
            repo.join(".git/worktrees/agent-pointer"),
            repo.join("held-admin"),
        )
        .unwrap();
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let _control = build_control(&ctx);
        assert_eq!(run(&ctx, json!([]), u64::MAX).await.count, 0);
        assert!(tree.join(".git").exists());
        sh(&repo, &["remote", "add", "origin", "."]);
        sh(&repo, &["update-ref", "refs/remotes/origin/main", name]);
        let result = run(&ctx, json!([]), u64::MAX).await;
        assert_eq!(result.count, 1, "{result:?}");
        assert!(!tree.exists());
    }

    #[tokio::test]
    async fn empty_unregistered_folder_needs_local_creation_proof_and_must_stay_empty() {
        if !isolated("empty_unregistered_folder_needs_local_creation_proof_and_must_stay_empty") {
            return;
        }
        let (repo, project) = project();
        let tree = project.join("agent-empty");
        let name = "momo/agent/agent-empty";
        sh(&repo, &["branch", name]);
        fs::create_dir(&tree).unwrap();
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let control = build_control(&ctx);
        assert_eq!(run(&ctx, json!([]), u64::MAX).await.count, 0);
        let worker = BotWorker {
            session: "chat".into(),
            cwd: tree.to_string_lossy().into_owned(),
            branch: Some(name.into()),
            since: "2020-01-01T00:00:00Z".into(),
            origin: Some(WorkerOrigin::Opened),
            ..Default::default()
        };
        control.0.bots().add(BotRecord {
            id: "observer".into(),
            workers: vec![BotWorker {
                origin: Some(WorkerOrigin::Observed),
                ..worker.clone()
            }],
            ..Default::default()
        });
        assert_eq!(run(&ctx, json!([]), u64::MAX).await.count, 0);
        control.0.bots().add(BotRecord {
            id: "bot".into(),
            workers: vec![worker],
            ..Default::default()
        });
        fs::write(tree.join("important"), "keep").unwrap();
        assert_eq!(run(&ctx, json!([]), u64::MAX).await.count, 0);
        assert_eq!(fs::read_to_string(tree.join("important")).unwrap(), "keep");
        fs::remove_file(tree.join("important")).unwrap();
        assert_eq!(run_before(&ctx, json!([]), 0, u64::MAX).await.count, 0);
        assert!(tree.exists());
        let result = run(&ctx, json!([]), u64::MAX).await;
        assert_eq!(result.count, 1, "{result:?}");
        assert!(!tree.exists());
    }
}
