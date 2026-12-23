//! Retry retirement even when the worker's tab and saved session have both
//! gone. Only local refs participate. Never contact or prune a remote.
use super::{
    Fault, Git, R, Scope, call, checkout, claim, claim_folder, claim_removal, default_git_runner,
    disk, json, read, unused, workspace_roots,
};
use crate::disk::{
    cleanup_holds,
    removal::{remove_worker_orphan, saved_branches},
    rules,
};
use crate::pool::{desktop_control, state::Ctx, windows_lifecycle};
use momo_base::paths;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::time::{Duration, SystemTime};

pub(in crate::pool) fn start(ctx: Ctx) {
    crate::pool::spawn(async move {
        tokio::time::sleep(Duration::from_secs(120)).await;
        while ctx.out.open() && !ctx.with(|p| p.quitting) {
            if let Err(error) = sweep_temps(&ctx).await {
                eprintln!("[worker-temp] {}", error.message);
            }
            if let Err(error) = sweep_left_behind(&ctx).await {
                eprintln!("[left-behind] {}", error.message);
            }
            if let Err(error) = sweep(&ctx).await {
                eprintln!("[worker-retirement] {}", error.message);
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
}

// Independent of Git availability and project discovery. The desktop starts
// this loop only for automatic care outside isolated profiles.
async fn sweep_temps(ctx: &Ctx) -> R<()> {
    let (events, profile) = ctx
        .with(|p| {
            p.desktop
                .as_ref()
                .map(|d| (d.events.clone(), d.profile.clone()))
        })
        .ok_or_else(crate::pool::no_desktop)?;
    let candidates =
        read::blocking(move || crate::disk::temp_cleanup::candidates(&profile)).await?;
    if candidates.is_empty() {
        return Ok(());
    }
    let stored = stored_folders(ctx).await?;
    for candidate in candidates {
        if !ctx.out.open() || ctx.with(|p| p.quitting) {
            break;
        }
        let Some(path) = candidate.path().to_str() else {
            continue;
        };
        if candidate.held_by(&stored) {
            continue;
        }
        let claim = if cfg!(windows) {
            claim_folder(ctx, candidate.path()).await
        } else {
            claim_removal(ctx, &events, candidate.path()).await
        };
        let Ok(_claim) = claim else { continue };
        // A session may have come to the folder since the pass began.
        if candidate.held_by(&stored_folders(ctx).await?) {
            continue;
        }
        if !windows_lifecycle::pending_exit_in(ctx.out.id(), path) {
            read::blocking(move || candidate.retire()).await?;
        }
    }
    Ok(())
}

/// The empty folders earlier removals could not delete (Windows, `git/left_behind.rs`), each under a claim of its own:
/// until it is gone, a session that worked there finds an empty folder in place of a missing one.
async fn sweep_left_behind(ctx: &Ctx) -> R<()> {
    let Some(file) = crate::git::left_behind::file() else {
        return Ok(());
    };
    let Some(runner) = default_git_runner().await else {
        return Ok(());
    };
    let git = Git::new(runner, Scope::detached());
    let listed = file.clone();
    for entry in read::blocking(move || crate::git::left_behind::list(&listed)).await? {
        if !ctx.out.open() || ctx.with(|p| p.quitting) {
            break;
        }
        let path = disk::nearest_real(Path::new(&entry.path)).await;
        let Ok(_claim) = claim_folder(ctx, &path).await else {
            continue;
        };
        crate::git::left_behind::sweep_one(&git, &file, &entry.path).await?;
    }
    Ok(())
}

// The ownership marker survives removal of the last checkout. A marker is
// a discovery hint only. Git must confirm the primary before any mutation.
fn marked(home: &Path) -> BTreeSet<String> {
    std::fs::read_dir(paths::workspaces_root(home))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| {
            let file = entry.path().join(paths::REPO_MARK);
            let meta = file.symlink_metadata().ok()?;
            if !meta.is_file() || meta.len() > 32768 {
                return None;
            }
            let text = std::fs::read_to_string(file).ok()?;
            let path = text.trim();
            (Path::new(path).is_absolute()
                && paths::repo_workspace_names(path)
                    .iter()
                    .any(|n| entry.file_name() == n.as_str()))
            .then(|| path.to_owned())
        })
        .collect()
}

async fn sweep(ctx: &Ctx) -> R<()> {
    let (events, profile) = ctx
        .with(|p| {
            p.desktop
                .as_ref()
                .map(|d| (d.events.clone(), d.profile.clone()))
        })
        .ok_or_else(crate::pool::no_desktop)?;
    let Some(runner) = default_git_runner().await else {
        return Ok(());
    };
    let git = Git::new(runner.clone(), Scope::detached());
    let home = paths::momo_home();
    let roots = workspace_roots(&home).await;
    let dir = profile.join("disk-care");
    let prefs = profile.join("prefs.json");
    let home_copy = home.clone();
    let disk_dir = dir.clone();
    let (mut repos, policy, saved) = read::blocking(move || -> R<_> {
        let mut repos = marked(&home_copy);
        if let Some(sidebar) = crate::prefs::get(&prefs.to_string_lossy(), "sidebarProjects")? {
            repos.extend(
                sidebar["projects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|project| project["path"].as_str().map(str::to_owned)),
            );
        }
        Ok((
            repos,
            rules::read_state(&disk_dir.join("cleanup.json"), momo_base::clock::now_ms())?,
            saved_branches(&disk_dir)?,
        ))
    })
    .await??;
    let legacy = call(
        &events,
        "git.orphanRepositories",
        json!({"git":runner,"roots":roots}),
    )
    .await?;
    repos.extend(
        legacy
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(str::to_owned)),
    );
    if repos.is_empty() {
        return Ok(());
    }
    let held = stored_folders(ctx).await?;
    let mut visited = HashSet::new();
    for path in repos {
        if !ctx.out.open() || ctx.with(|p| p.quitting) {
            break;
        }
        if !Path::new(&path).is_absolute() {
            continue;
        }
        let Ok(repo) = read::primary_root(&git, &path).await else {
            continue;
        };
        let policy = policy.resolve(Some(&repo));
        if policy.project_off
            || !policy.rules.orchestration_workers.enabled
            || !visited.insert(repo.clone())
        {
            continue;
        }
        let pass = Pass {
            ctx,
            git: &git,
            repo: &repo,
            dir: &dir,
            home: &home,
            held: &held,
            saved: &saved,
            cutoff: SystemTime::now() - Duration::from_millis(rules::GRACE_MS as u64),
        };
        if let Err(error) = pass.run().await {
            eprintln!("[worker-retirement] kept {repo}: {}", error.message);
        }
    }
    Ok(())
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

struct Pass<'a> {
    ctx: &'a Ctx,
    git: &'a Git,
    repo: &'a str,
    dir: &'a Path,
    cutoff: SystemTime,
    home: &'a Path,
    /// As the pass began: it spares most folders the claim. Under the claim they are read again.
    held: &'a [String],
    saved: &'a BTreeSet<String>,
}

const PREFIX: &str = "refs/heads/momo/agent/";

impl Pass<'_> {
    fn busy(&self, name: &str) -> bool {
        self.saved.contains(name)
            || self.ctx.with(|pool| {
                pool.quitting
                    || pool.entries.iter().any(|e| {
                        e.device.is_none()
                            && e.worktree.as_ref().is_some_and(|w| w["branch"] == name)
                    })
            })
    }

    async fn run(&self) -> R<()> {
        // Limit ancestry proofs to durable local integration branches. Never
        // allow another worker, detached HEAD or a tracking ref to be the proof.
        let head = self
            .git
            .raw(self.repo, &["symbolic-ref", "-q", "HEAD"])
            .await?;
        if head.truncated || !matches!(head.code, 0 | 1) {
            return Ok(());
        }
        let head = head.text();
        let default = crate::disk::cleanup::default_base(self.git, self.repo).await?;
        let protected = default
            .as_deref()
            .and_then(crate::disk::cleanup::default_branch_name);
        let mut targets = BTreeSet::from(["refs/heads/dev", "refs/heads/main"]);
        if let Some(branch) = head.trim().strip_prefix("refs/heads/")
            && !crate::git::agent_branch(branch)
            && !crate::disk::saved_branch(branch)
        {
            targets.insert(head.trim());
        }
        for target in targets {
            let rows = self
                .git
                .raw(
                    self.repo,
                    &[
                        "--no-replace-objects",
                        "for-each-ref",
                        "--merged",
                        target,
                        "--format=%(refname)%00%(objectname)%00%(symref)%00%(worktreepath)",
                        PREFIX,
                    ],
                )
                .await?;
            if rows.code != 0 || rows.truncated {
                continue;
            }
            let Ok(listing) = std::str::from_utf8(&rows.stdout) else {
                continue;
            };
            for line in listing.lines() {
                let mut fields = line.split('\0');
                let (Some(reference), Some(tip), Some(""), Some(path), None) = (
                    fields.next(),
                    fields.next(),
                    fields.next(),
                    fields.next(),
                    fields.next(),
                ) else {
                    continue;
                };
                let Some(name) = reference
                    .strip_prefix("refs/heads/")
                    .filter(|_| reference.starts_with(PREFIX))
                else {
                    continue;
                };
                if protected == Some(name) || self.busy(name) {
                    continue;
                }
                let _lock = checkout::lock(self.repo).await;
                if let Err(error) = self.retire(target, reference, name, tip, path).await {
                    eprintln!("[worker-retirement] kept {name}: {}", error.message);
                }
            }
        }
        Ok(())
    }

    async fn retire(
        &self,
        target: &str,
        reference: &str,
        name: &str,
        tip: &str,
        path: &str,
    ) -> R<()> {
        if self.busy(name) {
            return Ok(());
        }
        let git = self.git;
        let repo = self.repo;
        if !path.is_empty() {
            let Some(real) = disk::real(path).await else {
                return Ok(());
            };
            let Some(path) = real.to_str() else {
                return Ok(());
            };
            // Creation precedes tab reservation. Never race an opening
            // worker or a recent checkout replacement.
            if !tokio::fs::symlink_metadata(real.join(".git"))
                .await
                .is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|at| at <= self.cutoff))
                || self.held.iter().any(|cwd| cleanup_holds(path, cwd))
                || [".momo/worktree-archive", ".momo/worktree-archive.cmd"]
                    .iter()
                    .any(|script| crate::git::seed::find_hook(repo, path, script).is_some())
            {
                return Ok(());
            }
            let events = self
                .ctx
                .with(|p| p.desktop.as_ref().map(|d| d.events.clone()))
                .ok_or_else(crate::pool::no_desktop)?;
            // Windows has no process cwd inventory. Require an unused folder
            // handle as well as an empty session/exit roster on that host.
            if !cfg!(windows) {
                unused(&events, &real).await?;
            }
            // Nobody asked for this removal: whoever opens a tab in there goes first until git deletes the folder.
            let claim = claim(self.ctx, &real, true).await?;
            #[cfg(test)]
            super::tests::judged(path).await;
            // A session handed over from another computer, or moved here, since the pass began.
            if stored_folders(self.ctx)
                .await?
                .iter()
                .any(|cwd| cleanup_holds(path, cwd))
            {
                return Ok(());
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                // DELETE access fails if a cwd or other handle denies delete sharing.
                std::fs::OpenOptions::new()
                    .access_mode(0x10000)
                    .custom_flags(0x02000000)
                    .open(&real)
                    .map_err(Fault::io)?;
            }
            if self.busy(name)
                || windows_lifecycle::pending_exit_in(self.ctx.out.id(), path)
                || !self.merged(target, reference, tip).await?
            {
                return Ok(());
            }
            let dir = self
                .dir
                .to_str()
                .ok_or_else(|| Fault::internal("Invalid disk-care path"))?;
            let go = claim.commit(|| false);
            if remove_worker_orphan(git, self.home, path, repo, name, tip, dir, &go)
                .await?
                .is_none()
            {
                return Ok(());
            }
        }
        if self.busy(name) || !self.merged(target, reference, tip).await? {
            return Ok(());
        }
        // Git also refuses a checked-out branch (including a worktree
        // currently rebasing) and performs its own ancestry check.
        // Give an untracked branch its proven local integration target
        // for this command only, even if the primary now has a different HEAD.
        let upstream = git
            .raw(repo, &["for-each-ref", "--format=%(upstream)", reference])
            .await?;
        if upstream.code != 0 || upstream.truncated {
            return Ok(());
        }
        let remote = format!("branch.{name}.remote=.");
        let merge = format!("branch.{name}.merge={target}");
        let mut args = vec!["--no-replace-objects"];
        if upstream.text().trim().is_empty() {
            args.extend(["-c", remote.as_str(), "-c", merge.as_str()]);
        }
        args.extend(["branch", "-d", "--", name]);
        git.text(repo, &args).await?;
        Ok(())
    }

    async fn merged(&self, target: &str, reference: &str, tip: &str) -> R<bool> {
        let row = self
            .git
            .raw(
                self.repo,
                &[
                    "--no-replace-objects",
                    "for-each-ref",
                    "--merged",
                    target,
                    "--format=%(refname)%00%(objectname)%00%(symref)",
                    reference,
                ],
            )
            .await?;
        Ok(row.code == 0 && !row.truncated && row.text().trim() == format!("{reference}\0{tip}\0"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{pause, paused_at};
    use super::*;
    use crate::git::{repo_at, run::test_support::git, sh};
    use std::fs;

    /// One landed worker's worktree nobody uses as the pass begins. `before` runs before the pass claims it, `meanwhile`
    /// once it has.
    async fn swept_after(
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
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let (git, saved, dir) = (git(), BTreeSet::new(), home.join("disk-care"));
        let pass = Pass {
            ctx: &ctx,
            cutoff: SystemTime::now() + Duration::from_secs(60),
            git: &git,
            repo: base.to_str().unwrap(),
            home: &home,
            held: &[],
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
            meanwhile(&ctx, &tree).await;
        });
        run.unwrap();
        !tree.exists()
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
    async fn retries_merged_workers_and_refs_without_a_session_or_worktree() {
        let home = tempfile::tempdir().unwrap();
        let base = home.path().join("project");
        repo_at(&base);
        let repo = base.to_str().unwrap();
        let root = paths::workspaces_root(home.path()).join("project");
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
        for cache in ["target", "node_modules", ".godot", ".venv"] {
            fs::create_dir_all(tree.join(cache)).unwrap();
            fs::write(tree.join(cache).join("output"), "generated").unwrap();
        }
        fs::write(tree.join(".venv/pyvenv.cfg"), "home = python").unwrap();
        add(&legacy, &branch("old"));
        let other = home.path().join("outside");
        add(&other, &branch("outside"));
        add(&root.join("personal"), "feature/personal");
        for slug in [
            "dirty",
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
            cutoff: SystemTime::UNIX_EPOCH,
            git: &git,
            repo,
            home: home.path(),
            held: &held,
            saved: &saved,
            dir: &dir,
        };
        // The profile's own catalog, not this computer's.
        let run = async |pass: &Pass<'_>| {
            let rows = json!([{"cwd":held[0]}]);
            let listed: Box<dyn Fn() -> serde_json::Value> = Box::new(move || rows.clone());
            desktop_control::LISTED.scope(listed, pass.run()).await
        };
        run(&pass).await.unwrap();
        assert!(tree.exists() && legacy.exists());
        assert!(!present(&branch("orphan")));
        pass.cutoff = SystemTime::now() + Duration::from_secs(60);
        run(&pass).await.unwrap();
        assert!(!tree.exists() && !legacy.exists());
        for slug in ["worker", "old", "orphan"] {
            assert!(!present(&branch(slug)), "{slug}")
        }
        for slug in [
            "dirty",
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
        run(&pass).await.unwrap();
        assert!(root.join("ignored/.venv/local").exists());
        assert!(!root.join("locked").exists() && !root.join("open").exists());
        assert!(marked(home.path()).contains(repo));
    }
}
