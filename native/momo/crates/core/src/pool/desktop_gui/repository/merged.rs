//! Build output follows successful worker merges independently of
//! whole-checkout retirement.

use super::{
    BuildKind, BuildSweep, Git, R, Reclaim, Scope, Sweep, checkout, default_git_runner,
    desktop_control, disk, read, retired, worktree,
};
use crate::pool::{DESKTOP, on_pool, state::Ctx};
use momo_base::sessions::source::{self, Raw};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::Notify;

// The merge and the last turn can end in either order. Notifications
// coalesce. No caller waits for Git, a folder claim or an unlink.
static REFS: Notify = Notify::const_new();
static READY: Notify = Notify::const_new();

pub(super) fn ui_merge(cmd: &serde_json::Value, result: &R<serde_json::Value>) -> bool {
    cmd["type"] == "git_branch"
        && cmd["action"] == "merge"
        && result.as_ref().is_ok_and(|v| v["conflicts"] == 0)
}

pub(in crate::pool) fn changed() {
    REFS.notify_one();
}

pub(crate) fn retry() {
    READY.notify_one();
}

pub(crate) fn watch(scope: Scope) {
    tokio::spawn(async move {
        while !scope.cancelled() {
            let current = scope.clone();
            let run = on_pool(Some(DESKTOP), move |ctx| {
                Box::pin(async move {
                    let Some(ctx) = ctx else { return Ok(()) };
                    monitor(&ctx, &current).await
                })
            })
            .await;
            if let Err(error) = run.and_then(|r| r)
                && !scope.cancelled()
            {
                crate::disk::report_degraded("merged-builds", &error.message);
            }
            // Disk service registration can precede the desktop pool.
            tokio::select! {
                _ = scope.on_cancel() => return,
                _ = tokio::time::sleep(Duration::from_secs(5)) => (),
            }
        }
    });
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Worker {
    repo: String,
    branch: String,
    path: String,
    tip: String,
    identity: String,
}

#[derive(Default)]
struct Pending {
    remaining: HashSet<Worker>,
    readers: HashMap<Worker, ReaderRetry>,
    finished: HashSet<Worker>,
    watches: HashMap<PathBuf, source::Source>,
}

struct ReaderRetry {
    due: std::time::Instant,
    delay: Duration,
}

impl ReaderRetry {
    fn after(now: std::time::Instant, previous: Option<Self>) -> Self {
        let delay = previous.map_or(Duration::from_secs(10), |r| {
            (r.delay * 2).min(Duration::from_secs(120))
        });
        Self {
            due: now + delay,
            delay,
        }
    }
}

fn refs_changed(event: Raw) -> bool {
    let Raw::Names(names) = event else {
        return true;
    };
    names.iter().any(|name| {
        let relative = Path::new(name);
        matches!(
            name.as_str(),
            "" | "HEAD" | "packed-refs" | "config" | "MERGE_HEAD"
        ) || relative.starts_with("refs")
            || relative.starts_with("reftable")
            || relative.starts_with("worktrees") && relative.ends_with("HEAD")
    })
}

impl Pending {
    // Observe the Git directory only. Compiling or removing output in a
    // checkout must never create another merge notification.
    async fn observe(&mut self, repo: &str) {
        // An open watch keeps Windows from renaming the person's project folder. Momo's own merges wake the pass
        // there, and the periodic scan finds the others.
        if cfg!(windows) {
            return;
        }
        let root = Path::new(repo).join(".git");
        if self.watches.contains_key(&root) {
            return;
        }
        let dir = root.clone();
        let watcher = read::blocking(move || {
            if !dir
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && !disk::linked(&m))
            {
                return None;
            }
            source::start(&dir, |event| {
                if refs_changed(event) {
                    changed();
                }
            })
            .ok()
        })
        .await;
        if let Ok(Some(watcher)) = watcher {
            self.watches.insert(root, watcher);
        }
    }

    async fn discover(
        &mut self,
        ctx: &Ctx,
        git: &Git,
        runner: &momo_base::run::Runner,
        scope: &Scope,
    ) -> R<()> {
        let Some(home) = disk::real(momo_base::paths::momo_home()).await else {
            return Ok(());
        };
        let Some(root) = worktree::workspace_root(&home) else {
            return Ok(());
        };
        let events = ctx
            .with(|pool| pool.desktop.as_ref().map(|d| d.events.clone()))
            .ok_or_else(crate::pool::no_desktop)?;
        let mut total = Sweep::default();
        let repos = retired::repositories(&events, runner, root, scope, &mut total).await?;
        let mut next = HashSet::new();
        self.watches.retain(|path, _| {
            path.parent()
                .and_then(Path::to_str)
                .is_some_and(|p| repos.contains(p))
        });
        for repo in repos {
            crate::disk::tree::live(scope)?;
            if !Path::new(&repo).is_absolute() {
                continue;
            }
            match read::primary_root(git, &repo).await {
                Ok(base) if momo_base::paths::same_folder(Path::new(&base), Path::new(&repo)) => {}
                Ok(_) => continue,
                Err(error) => {
                    total.fail_at("merged-primary", &repo, None, &error);
                    continue;
                }
            }
            self.observe(&repo).await;
            let rows = match retired::landed(
                git,
                &repo,
                scope,
                &mut total,
                retired::Purpose::Builds,
            )
            .await
            {
                Ok(rows) => rows,
                Err(error) => {
                    total.fail_at("merged-listing", &repo, None, &error);
                    continue;
                }
            };
            for row in rows {
                // Git prints `C:/x` on Windows. The inspection compares the path with the real one.
                let path = read::native(&row.path);
                let Some(identity) = worktree::managed_worker(&home, &repo, Path::new(&path))
                else {
                    continue;
                };
                next.insert(Worker {
                    repo: repo.clone(),
                    branch: row.name().to_owned(),
                    tip: row.tip,
                    path,
                    identity,
                });
            }
        }
        self.finished.retain(|worker| next.contains(worker));
        let completed = crate::pool::worker_setup::builds::completed(ctx);
        next.retain(|worker| {
            !self.finished.contains(worker)
                && !completed(&worker.path, &worker.identity, &worker.tip)
        });
        self.readers.retain(|worker, _| next.contains(worker));
        self.remaining = next;
        Ok(())
    }

    async fn run(&mut self, ctx: &Ctx, git: &Git, scope: &Scope) -> R<()> {
        // A ref event can rediscover the same worker while an editor
        // still has a file open. Delay only that checkout and exact tip.
        let now = std::time::Instant::now();
        let due: Vec<_> = self
            .remaining
            .iter()
            .filter(|w| self.readers.get(*w).is_none_or(|r| now >= r.due))
            .cloned()
            .collect();
        if due.is_empty() {
            return Ok(());
        }
        let control = crate::agentctl::service::instance(desktop_control::PORT)?;
        let mut total = Sweep::default();
        for worker in due {
            crate::disk::tree::live(scope)?;
            if !ctx.out.open() || ctx.with(|pool| pool.quitting) {
                break;
            }
            let previous = self.readers.remove(&worker);
            match worker.run(ctx, &control, git, scope).await {
                Ok(Next::Reader) => {
                    self.readers.insert(
                        worker,
                        ReaderRetry::after(std::time::Instant::now(), previous),
                    );
                }
                Ok(Next::Done) => {
                    self.remaining.remove(&worker);
                    self.finished.insert(worker);
                }
                Ok(Next::Discover) => {
                    self.remaining.remove(&worker);
                }
                Ok(Next::Retry) => {}
                Err(error) => {
                    crate::disk::tree::live(scope)?;
                    total.fail_at("merged-worker", &worker.path, Some(&worker.branch), &error);
                }
            }
        }
        Ok(())
    }
}

enum Next {
    Reader,
    Done,
    Retry,
    Discover,
}

impl Worker {
    async fn run(
        &self,
        ctx: &Ctx,
        control: &crate::agentctl::service::AgentControl,
        git: &Git,
        scope: &Scope,
    ) -> R<Next> {
        // This exception exists only on the verified integrated-tip path.
        // Capture the exact identity for every subsequent assignment recheck.
        let (path, branch) = (self.path.clone(), self.branch.clone());
        let users = BuildSweep::holding(ctx, control.clone(), move |control| {
            control.merged_build_users(&path, &branch)
        })
        .await?;
        if users.working.uses_branch(&self.branch) || users.protected(&self.path) {
            crate::disk::report_build_hold(Path::new(&self.path), "open_item");
            return Ok(Next::Retry);
        }
        let same = || {
            disk::directory_identity(Path::new(&self.path))
                .as_ref()
                .ok()
                == Some(&self.identity)
        };
        let confirmed = {
            let _lock = checkout::lock(&self.repo).await;
            if !same() {
                return Ok(Next::Discover);
            }
            if crate::pool::worker_setup::builds::already_handled(
                users.ctx,
                &self.path,
                &self.identity,
                &self.tip,
            ) {
                return Ok(Next::Done);
            }
            let kind = BuildKind::Merged {
                branch: &self.branch,
                tip: &self.tip,
            };
            users
                .idle_artifacts(git, &self.repo, &self.path, kind, scope, &|_| same())
                .await?
        };
        if let Reclaim::Keep(reason) = &confirmed {
            crate::disk::report_build_hold(Path::new(&self.path), reason);
        }
        match confirmed {
            // A transient Git lock is not evidence that this tip was handled.
            Reclaim::Keep("merge_changed") => {
                if crate::disk::in_progress(git, &self.repo).await?.is_some()
                    || crate::disk::in_progress(git, &self.path).await?.is_some()
                {
                    Ok(Next::Retry)
                } else {
                    Ok(Next::Discover)
                }
            }
            Reclaim::Keep("open_file") => Ok(Next::Reader),
            Reclaim::Keep(_) => Ok(Next::Retry),
            Reclaim::Ready(aside) => {
                let result = aside.free_worker(scope).await?;
                Ok(if result.failed > 0 {
                    Next::Retry
                } else if !result.kept.is_empty() {
                    Next::Discover
                } else {
                    Next::Done
                })
            }
        }
    }
}

/// Native journals and unsaved lanes can be listed under a different key
/// from the pool's session file. A tab id can be reused, so verify the
/// concrete lane as well, without changing its identity during cleanup.
fn idle_catalog_owner(
    entry: &crate::pool::state::Entry,
    row: &serde_json::Value,
    path: &str,
) -> bool {
    let Some(live) = row["liveRef"].as_str() else {
        return false;
    };
    entry.device.is_none()
        && matches!(row["ownerStatus"].as_str(), Some("ready" | "asleep"))
        && super::folders(entry).any(|cwd| crate::disk::cleanup_holds(path, cwd))
        && crate::sessions::ipc::label_lane(
            &mut entry.catalog_identity.clone(),
            entry.session_file.as_deref(),
        )
        .0 == live
}

/// The live pool checks active turns, including reviews. Keep an
/// unbound host session and any reopen that has not acquired its tab yet.
pub(super) async fn occupied(users: &BuildSweep<'_>, path: &str) -> R<bool> {
    let held = |cwd: &str| crate::disk::cleanup_holds(path, cwd);
    if momo_base::disk::arrived()
        .iter()
        .any(|p| held(&p.to_string_lossy()))
    {
        return Ok(true);
    }
    let catalog = desktop_control::stored_sessions(users.ctx).await?;
    for row in catalog.as_array().ok_or_else(crate::pool::no_desktop)? {
        let id = row["path"].as_str().ok_or_else(crate::pool::no_desktop)?;
        let tab = row["tabId"].as_str();
        let bound = tab
            .or_else(|| row["ownerTabId"].as_str())
            .is_some_and(|owner| {
                users.ctx.with(|pool| {
                    pool.entry(owner).is_some_and(|entry| {
                        pool.idle_turn(entry).is_some()
                            && (tab.is_some() || idle_catalog_owner(entry, row, path))
                    })
                })
            });
        if matches!(
            row["status"].as_str(),
            Some("running" | "starting" | "resuming" | "busy")
        ) || (row["heldOnHost"] == true || tab.is_some()) && !bound
            || users.working.uses_session(id)
            || crate::sessions::deleted::asked(id)
        {
            let cwd = row["cwd"].as_str().ok_or_else(crate::pool::no_desktop)?;
            if held(cwd) || held(&disk::nearest_real(Path::new(cwd)).await.to_string_lossy()) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

async fn monitor(ctx: &Ctx, scope: &Scope) -> R<()> {
    let Some(runner) = default_git_runner().await else {
        return Err(crate::server::Fault::new(
            "git_missing",
            "Git is unavailable",
        ));
    };
    let runner = worktree::local_runner(runner);
    let git = Git::new(runner.clone(), scope.clone());
    let mut pending = Pending::default();
    // Read the surviving checkouts on each new launch. A missed watcher
    // event or a new repository is also recovered by the infrequent scan.
    let mut refresh = true;
    let mut fallback = tokio::time::interval(Duration::from_secs(120));
    fallback.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    fallback.tick().await;
    while !scope.cancelled() && ctx.out.open() && !ctx.with(|pool| pool.quitting) {
        if refresh {
            pending.discover(ctx, &git, &runner, scope).await?;
        }
        pending.run(ctx, &git, scope).await?;
        refresh = tokio::select! {
            _ = scope.on_cancel() => break,
            _ = REFS.notified() => true,
            _ = fallback.tick() => true,
            _ = READY.notified(), if !pending.remaining.is_empty() => false,
            _ = tokio::time::sleep(Duration::from_secs(10)), if !pending.remaining.is_empty() => false,
        };
    }
    Ok(())
}

/// The pass as the desktop runs it, on the systems it runs on: from the paths Git prints to the deletion.
#[cfg(all(test, any(windows, target_os = "macos")))]
mod cargo_tests {
    use super::super::tests::{build_control, isolated};
    use super::{Git, Pending, Scope, default_git_runner, desktop_control, disk, worktree};
    use crate::git::{repo_at, sh};
    use crate::pool::desktop_resume::test_desktop_without_omp;
    use momo_base::paths;
    use std::fs;
    use std::path::{Path, PathBuf};

    const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n";

    /// A worker with a commit of its own, a Cargo build and another ignored folder.
    fn worker(base: &Path, project: &Path, name: &str) -> PathBuf {
        let tree = project.join(name);
        let branch = format!("momo/agent/{name}");
        let path = tree.to_str().unwrap();
        sh(base, &["worktree", "add", "-qb", &branch, path]);
        fs::write(tree.join(name), "work").unwrap();
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["commit", "-qm", name]);
        let target = tree.join("native/target");
        fs::create_dir_all(target.join("debug/deps")).unwrap();
        fs::write(target.join("CACHEDIR.TAG"), TAG).unwrap();
        fs::write(target.join("debug/deps/app.d"), "deps").unwrap();
        fs::create_dir(tree.join("notes")).unwrap();
        fs::write(tree.join("notes/today.md"), "mine").unwrap();
        fs::write(tree.join(".env"), "mine").unwrap();
        tree
    }

    #[tokio::test]
    async fn the_merged_pass_takes_an_idle_cargo_build_and_leaves_the_checkout() {
        if !isolated("the_merged_pass_takes_an_idle_cargo_build_and_leaves_the_checkout") {
            return;
        }
        let home = paths::momo_home().canonicalize().unwrap();
        let home = PathBuf::from(disk::spelled(&home));
        let base = home.join("repo");
        repo_at(&base);
        sh(&base, &["checkout", "-qb", "dev"]);
        fs::write(base.join(".gitignore"), "target/\nnotes/\n.env\n").unwrap();
        fs::create_dir(base.join("native")).unwrap();
        fs::write(base.join("native/Cargo.toml"), "[workspace]\n").unwrap();
        sh(&base, &["add", "-A"]);
        sh(&base, &["commit", "-qm", "project"]);
        let project = paths::workspaces_root(&home).join("repo");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join(paths::REPO_MARK), base.to_str().unwrap()).unwrap();
        let [landed, read, open] =
            ["landed", "read", "open"].map(|name| worker(&base, &project, name));
        for name in ["landed", "read"] {
            let branch = format!("momo/agent/{name}");
            sh(&base, &["merge", "-q", "--no-edit", &branch]);
        }
        let built = |tree: &Path| tree.join("native/target/debug/deps/app.d").exists();
        let reader = fs::File::open(read.join("native/target/debug/deps/app.d")).unwrap();

        let (_profile, ctx) = test_desktop_without_omp();
        let _control = build_control(&ctx);
        let scope = Scope::detached();
        let runner = worktree::local_runner(default_git_runner().await.unwrap());
        let git = Git::new(runner.clone(), scope.clone());
        let pass = async || {
            let mut pass = Pending::default();
            pass.discover(&ctx, &git, &runner, &scope).await.unwrap();
            let found = pass.remaining.len();
            desktop_control::LISTED
                .scope(
                    Box::new(|| serde_json::json!([])),
                    pass.run(&ctx, &git, &scope),
                )
                .await
                .unwrap();
            (found, pass.remaining.len(), pass.readers.len())
        };
        // Both landed ones are looked at. The one somebody reads waits for its turn.
        assert_eq!(pass().await, (2, 1, 1));
        assert!(!landed.join("native/target").exists());
        assert!(built(&read), "somebody reads it");
        drop(reader);
        // The first one is done with, also for the next launch.
        assert_eq!(pass().await, (1, 0, 0));
        assert!(!read.join("native/target").exists());
        assert!(built(&open), "not merged");
        for (tree, name) in [(&landed, "landed"), (&read, "read"), (&open, "open")] {
            assert!(tree.join(".git").is_file() && tree.join("native/Cargo.toml").is_file());
            for file in ["notes/today.md", ".env"] {
                assert_eq!(fs::read_to_string(tree.join(file)).unwrap(), "mine");
            }
            let branch = format!("momo/agent/{name}");
            assert!(!sh(&base, &["branch", "--list", &branch]).is_empty());
        }
        for entry in fs::read_dir(&project).unwrap() {
            let name = entry.unwrap().file_name();
            let name = name.to_str().unwrap();
            assert!(!name.starts_with(".momo-aside-") && !name.starts_with(".momo-freed-"));
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::super::{
        desktop_control, json, reclaim,
        tests::{build_control, isolated, pause, paused_at},
    };
    use crate::git::{repo_at, sh};
    use crate::pool::desktop_resume::test_desktop_without_omp;
    use std::{fs, path::Path};

    fn cargo_build(tree: &Path) {
        let target = tree.join("native/momo/target");
        fs::create_dir_all(target.join("debug/incremental/unit")).unwrap();
        fs::write(target.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n# For information about cache directory tags see https://bford.info/cachedir/\n").unwrap();
        fs::write(
            target.join("debug/incremental/unit/query-cache.bin"),
            b"fresh",
        )
        .unwrap();
    }

    fn install(deps: &Path) {
        // Git does not report an empty .bin directory as ignored output.
        fs::create_dir_all(deps.join("vite")).unwrap();
        fs::write(
            deps.join("vite/package.json"),
            r#"{"name":"vite","version":"7.0.0"}"#,
        )
        .unwrap();
        fs::create_dir_all(deps.join(".bin")).unwrap();
    }

    #[derive(Clone, Copy)]
    enum Scenario {
        MissingHook,
        EditedHook,
        Reinstalled,
        Documents,
        DamagedLedger,
    }

    async fn sweep_example(case: Scenario) {
        use crate::pool::checkout::SCRIPT;
        let home = momo_base::paths::momo_home().canonicalize().unwrap();
        let base = home.join("repo");
        repo_at(&base);
        sh(&base, &["checkout", "-qb", "dev"]);
        let tree = momo_base::paths::workspaces_root(&home).join("repo/worker");
        fs::create_dir_all(tree.parent().unwrap()).unwrap();
        let branch = "momo/agent/worker";
        sh(
            &base,
            &["worktree", "add", "-qb", branch, tree.to_str().unwrap()],
        );
        fs::write(
            tree.join(".gitignore"),
            "node_modules/\ndist/\nout/\ntarget/\n",
        )
        .unwrap();
        fs::write(tree.join("package.json"),
            r#"{"devDependencies":{"vite":"7"},"scripts":{"build":"vite build","web":"vite build --outDir out"}}"#).unwrap();
        fs::write(tree.join("bun.lock"), "{}").unwrap();
        fs::create_dir_all(tree.join("native/momo")).unwrap();
        fs::write(tree.join("native/momo/Cargo.toml"), "[workspace]").unwrap();
        let hook = tree.join(SCRIPT);
        if !matches!(case, Scenario::MissingHook) {
            fs::create_dir_all(hook.parent().unwrap()).unwrap();
            fs::write(&hook, "setup").unwrap();
        }
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["commit", "-qm", "worker"]);
        sh(&base, &["merge", "--ff-only", branch]);
        let deps = tree.join("node_modules");
        install(&deps);
        cargo_build(&tree);
        let (profile, ctx) = test_desktop_without_omp();
        let _control = build_control(&ctx);
        let ask = momo_agentctl::reclaim::Ask::begin(|| true);
        let args = json!({"worktree":{"baseCwd":base,"branch":branch,"path":tree},"ask":ask.id()});
        let pass = async || {
            desktop_control::LISTED
                .scope(Box::new(|| json!([])), reclaim(&ctx, &args))
                .await
                .unwrap()
        };
        match case {
            Scenario::MissingHook => (),
            Scenario::EditedHook => fs::write(&hook, "local").unwrap(),
            Scenario::DamagedLedger => {
                fs::create_dir_all(profile.path().join("disk-care")).unwrap();
                fs::write(profile.path().join("disk-care/worker-builds.json"), "{").unwrap();
            }
            Scenario::Reinstalled => {
                fs::create_dir_all(tree.join("dist")).unwrap();
                fs::write(tree.join("dist/.env"), "mine").unwrap();
            }
            Scenario::Documents => {
                for name in ["dist/notes.md", "out/tax.PDF"] {
                    let path = tree.join(name);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, "mine").unwrap();
                }
            }
        }
        pass().await;
        match case {
            Scenario::Documents => {
                for name in ["dist/notes.md", "out/tax.PDF"] {
                    assert!(tree.join(name).is_file(), "{name}");
                }
            }
            Scenario::Reinstalled => {
                assert!(!deps.exists());
                install(&deps);
                pass().await;
                assert!(deps.exists(), "a partial sweep must not repeat the install");
            }
            _ => assert!(deps.exists(), "no safe restoration"),
        }
        assert!(!tree.join("native/momo/target").exists());
    }

    #[tokio::test]
    async fn merge_keeps_dependencies_without_setup() {
        if isolated("merge_keeps_dependencies_without_setup") {
            sweep_example(Scenario::MissingHook).await;
        }
    }

    #[tokio::test]
    async fn merge_keeps_dependencies_with_local_setup_edits() {
        if isolated("merge_keeps_dependencies_with_local_setup_edits") {
            sweep_example(Scenario::EditedHook).await;
        }
    }

    #[tokio::test]
    async fn merge_keeps_reinstalled_dependencies_after_partial_cleanup() {
        if isolated("merge_keeps_reinstalled_dependencies_after_partial_cleanup") {
            sweep_example(Scenario::Reinstalled).await;
        }
    }

    #[tokio::test]
    async fn merge_keeps_documents_without_output_records() {
        if isolated("merge_keeps_documents_without_output_records") {
            sweep_example(Scenario::Documents).await;
        }
    }

    #[tokio::test]
    async fn merge_keeps_dependencies_with_unreadable_receipts() {
        if isolated("merge_keeps_dependencies_with_unreadable_receipts") {
            sweep_example(Scenario::DamagedLedger).await;
        }
    }

    #[test]
    fn only_a_successful_merge_in_the_branch_menu_announces_a_merge() {
        let cmd = json!({"type":"git_branch","action":"merge"});
        let clean = Ok(json!({"conflicts":0}));
        assert!(super::ui_merge(&cmd, &clean));
        assert!(!super::ui_merge(&cmd, &Ok(json!({"conflicts":1}))));
        assert!(!super::ui_merge(&cmd, &Ok(json!({}))));
        assert!(!super::ui_merge(
            &cmd,
            &Err(crate::server::Fault::cancelled())
        ));
        assert!(!super::ui_merge(
            &json!({"type":"git_branch","action":"switch"}),
            &clean
        ));
    }

    #[test]
    fn repeated_readers_back_off_to_the_periodic_scan_interval() {
        let now = std::time::Instant::now();
        let mut previous = None;
        for delay in [10, 20, 40, 80, 120, 120] {
            let next = super::ReaderRetry::after(now, previous);
            assert_eq!(next.due - now, std::time::Duration::from_secs(delay));
            previous = Some(next);
        }
    }

    #[test]
    fn a_ref_change_wakes_the_sweep_but_checking_the_index_does_not() {
        use super::{Raw, refs_changed};
        for name in [
            "refs/heads/dev",
            "refs/remotes/origin/test",
            "packed-refs",
            "MERGE_HEAD",
            "worktrees/worker/HEAD",
        ] {
            assert!(refs_changed(Raw::Names(vec![name.into()])));
        }
        assert!(refs_changed(Raw::Anything));
        assert!(!refs_changed(Raw::Names(vec![
            "index".into(),
            "objects/pack/data".into()
        ])));
    }

    fn built_worker() -> (crate::git::branches::WorktreeRef, [std::path::PathBuf; 5]) {
        use crate::git::branches::WorktreeRef;
        let home = momo_base::paths::momo_home().canonicalize().unwrap();
        let base = home.join("repo");
        repo_at(&base);
        let project = momo_base::paths::workspaces_root(&home).join("repo");
        fs::create_dir_all(&project).unwrap();
        fs::write(
            project.join(momo_base::paths::REPO_MARK),
            base.to_str().unwrap(),
        )
        .unwrap();
        let tree = project.join("worker");
        let branch = "momo/agent/worker";
        sh(&base, &["checkout", "-qb", "release/qa"]);
        sh(
            &base,
            &["worktree", "add", "-qb", branch, tree.to_str().unwrap()],
        );
        let wt = WorktreeRef {
            path: tree.to_string_lossy().into_owned(),
            base_cwd: base.to_string_lossy().into_owned(),
            branch: branch.into(),
        };
        fs::write(
            tree.join(".gitignore"),
            "target/\nnode_modules/\ndist/\nout/\n.next*/\n.env\n*.db\n",
        )
        .unwrap();
        fs::create_dir_all(tree.join("native/momo")).unwrap();
        fs::write(tree.join("native/momo/Cargo.toml"), "[workspace]\n").unwrap();
        fs::create_dir_all(tree.join("apps/app")).unwrap();
        fs::write(
            tree.join("apps/app/package.json"),
            r#"{"devDependencies":{"vite":"7","next":"16"},"scripts":{"build":"vite build","web":"vite build --outDir out"}}"#,
        )
        .unwrap();
        fs::write(tree.join("bun.lock"), "{}").unwrap();
        fs::write(tree.join("README.md"), "worker").unwrap();
        let hook = tree.join(crate::pool::checkout::SCRIPT);
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(hook, "setup").unwrap();
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["commit", "-qm", "worker"]);
        fs::write(base.join("README.md"), "parent").unwrap();
        sh(&base, &["commit", "-qam", "parent"]);
        let deps = tree.join("apps/app/node_modules");
        let dist = tree.join("apps/app/dist");
        let out = tree.join("apps/app/out");
        let next = tree.join("apps/app/.next-preview");
        cargo_build(&tree);
        install(&deps);
        for folder in [&dist, &out] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("index.html"), "built").unwrap();
        }
        fs::create_dir_all(next.join("cache")).unwrap();
        fs::write(next.join("cache/index"), b"fresh incremental data").unwrap();
        fs::write(next.join("build-manifest.json"),
            r#"{"pages":{},"devFiles":[],"polyfillFiles":[],"lowPriorityFiles":[],"rootMainFiles":[]}"#,
        ).unwrap();
        (wt, [tree.join("native/momo/target"), deps, dist, out, next])
    }

    #[tokio::test]
    async fn a_working_merge_item_releases_its_own_verified_build_only_after_landing() {
        use super::{Git, Pending, Scope, default_git_runner, worktree};
        use crate::agentctl::journal::{
            bots::{BotRecord, BotWorker, WorkerOrigin},
            items::{ItemRecord, ItemStage},
        };
        if !isolated("a_working_merge_item_releases_its_own_verified_build_only_after_landing") {
            return;
        }
        let (wt, outputs) = built_worker();
        let (_profile, ctx) = test_desktop_without_omp();
        let control = build_control(&ctx);
        control.0.bots().add(BotRecord {
            id: "bot".into(),
            name: "Worker".into(),
            workers: vec![BotWorker {
                session: "worker".into(),
                origin: Some(WorkerOrigin::Opened),
                cwd: wt.path.clone(),
                branch: Some(wt.branch.clone()),
                ..Default::default()
            }],
            ..Default::default()
        });
        control
            .0
            .items()
            .add(ItemRecord {
                id: "item".into(),
                bot: "bot".into(),
                session: "home".into(),
                status: "working".into(),
                stage: Some(ItemStage::Merge),
                work: Some(
                    serde_json::from_value(json!({
                        "generation":1,"requestedBy":"home","acceptedTab":"tab",
                        "session":"worker","effectKey":"effect-tab"
                    }))
                    .unwrap(),
                ),
                ..Default::default()
            })
            .unwrap();
        let scope = Scope::detached();
        let runner = worktree::local_runner(default_git_runner().await.unwrap());
        let git = Git::new(runner.clone(), scope.clone());
        let mut pass = Pending::default();
        let _files = momo_base::disk::open_files::show(
            Path::new(&wt.path),
            &[momo_base::disk::open_files::Files::Unused],
        );
        desktop_control::LISTED
            .scope(Box::new(|| json!([])), async {
                pass.discover(&ctx, &git, &runner, &scope).await.unwrap();
                pass.run(&ctx, &git, &scope).await.unwrap();
                assert!(outputs[0].exists());
                sh(
                    Path::new(&wt.base_cwd),
                    &["merge", "--no-edit", "-Xtheirs", &wt.branch],
                );
                pass.discover(&ctx, &git, &runner, &scope).await.unwrap();
                control
                    .0
                    .items()
                    .change("item", |item| item.stage = Some(ItemStage::Review))
                    .unwrap();
                pass.run(&ctx, &git, &scope).await.unwrap();
                assert!(outputs[0].exists());
                control
                    .0
                    .items()
                    .change("item", |item| item.stage = Some(ItemStage::Merge))
                    .unwrap();
                pass.run(&ctx, &git, &scope).await.unwrap();
            })
            .await;
        assert!(!outputs[0].exists());
        assert!(outputs[1].join("vite/package.json").exists());
        assert!(Path::new(&wt.path).join("README.md").is_file());
        assert_eq!(
            sh(Path::new(&wt.path), &["branch", "--show-current"]),
            wt.branch
        );
    }

    #[tokio::test]
    async fn merged_builds_go_beside_the_idle_native_tab_kept_after_user_input() {
        if !isolated("merged_builds_go_beside_the_idle_native_tab_kept_after_user_input") {
            return;
        }
        use super::{Git, Pending, Scope, default_git_runner, worktree};
        let (wt, outputs) = built_worker();
        let tree = Path::new(&wt.path);
        let home = momo_base::paths::momo_home();
        sh(
            Path::new(&wt.base_cwd),
            &["merge", "--no-edit", "-Xtheirs", &wt.branch],
        );
        let (_profile, ctx) = test_desktop_without_omp();
        let control = build_control(&ctx);
        // A native worker's catalog path names its journal. The session owner
        // map is keyed by the provider id, so for_cleanup supplies no tabId.
        let backend = crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let id = crate::agent::AdapterRegistry::journal_id(backend, "provider-id").unwrap();
        let journal = crate::sessions::journal_ref(backend, &id);
        let history = home.join("history/worker.jsonl");
        fs::create_dir(history.parent().unwrap()).unwrap();
        fs::write(&history, "user prompt").unwrap();
        ctx.with(|pool| {
            let tab = pool.entry_mut("held").unwrap();
            tab.cwd = Some(wt.path.clone());
            tab.backend = Some(backend);
            tab.prompted = 1;
            tab.touched = 1;
        });
        ctx.register_session_file("held", "provider-id")
            .await
            .unwrap();
        assert_eq!(ctx.session_owner("provider-id", None)["tabId"], "held");
        let lane = &ctx.owner_lanes().await.unwrap()[0];
        control
            .0
            .items()
            .add(crate::agentctl::journal::items::ItemRecord {
                id: "item".into(),
                bot: "bot".into(),
                session: "home".into(),
                status: "working".into(),
                work: Some(
                    serde_json::from_value(json!({
                        "generation":1, "requestedBy":"home", "acceptedTab":"held",
                        "session":"provider-id", "effectKey":"held"
                    }))
                    .unwrap(),
                ),
                ..Default::default()
            })
            .unwrap();
        let row = json!({"cwd":lane["cwd"],"path":journal,"heldOnHost":true,
            "ownerTabId":lane["tabId"],"liveRef":lane["ownerRef"],"ownerStatus":lane["status"],
            "viewPath":lane["sessionPath"],"tabId":ctx.session_owner(&journal, None)["tabId"]});
        assert!(row["tabId"].is_null());
        assert_eq!(row["cwd"], wt.path);
        for name in ["README.md", "notes.txt", ".env", "local.db"] {
            fs::write(tree.join(name), "personal").unwrap();
        }
        let scope = Scope::detached();
        let runner = worktree::local_runner(default_git_runner().await.unwrap());
        let git = Git::new(runner.clone(), scope.clone());
        let mut pass = Pending::default();
        pass.discover(&ctx, &git, &runner, &scope).await.unwrap();
        assert_eq!(pass.remaining.len(), 1);
        let run = async |pass: &mut Pending, row: serde_json::Value| {
            desktop_control::LISTED
                .scope(Box::new(move || json!([row])), pass.run(&ctx, &git, &scope))
                .await
                .unwrap();
        };
        let cache = outputs[0].join("debug/incremental/unit/query-cache.bin");
        fs::write(&cache, vec![1u8; 1024 * 1024]).unwrap();
        let node_cache = outputs[1].join(".cache");
        fs::create_dir_all(node_cache.join("tsc")).unwrap();
        fs::write(
            node_cache.join("tsc/check.tsbuildinfo"),
            r#"{"version":"6.0","fileNames":["a.ts"],"fileInfos":["a"]}"#,
        )
        .unwrap();
        let files = [
            cache.clone(),
            outputs[0].join("CACHEDIR.TAG"),
            node_cache.join("tsc/check.tsbuildinfo"),
            outputs[2].join("index.html"),
            outputs[3].join("index.html"),
            outputs[4].join("cache/index"),
            outputs[4].join("build-manifest.json"),
        ];
        let bytes = || {
            files
                .iter()
                .filter(|p| p.exists())
                .map(|p| fs::metadata(p).unwrap().len())
                .sum::<u64>()
        };
        let before = bytes();
        assert!(before > 1024 * 1024);
        run(&mut pass, row.clone()).await;
        assert!(outputs.iter().all(|p| p.exists()), "working item");
        control
            .0
            .items()
            .change("item", |item| item.status = "done".into())
            .unwrap();
        let running =
            |value| ctx.with(|p| p.entry_mut("held").unwrap().tracking.run.running = value);
        running(true);
        run(&mut pass, row.clone()).await;
        assert!(outputs.iter().all(|p| p.exists()), "running turn");
        running(false);
        let mut stale = row.clone();
        stale["liveRef"] = json!("momo-live:earlier");
        run(&mut pass, stale).await;
        assert!(outputs.iter().all(|p| p.exists()), "reused tab id");
        let link = outputs[0].join("outside");
        std::os::unix::fs::symlink(history.parent().unwrap(), &link).unwrap();
        run(&mut pass, row.clone()).await;
        assert!(link.is_symlink() && cache.exists());
        assert!(
            outputs[2..].iter().all(|p| !p.exists()) && !node_cache.exists(),
            "idle owner retained verified builds"
        );
        fs::remove_file(link).unwrap();
        pass.discover(&ctx, &git, &runner, &scope).await.unwrap();
        run(&mut pass, row).await;
        assert!(!outputs[0].exists());
        assert!(outputs[1].join("vite/package.json").is_file());
        eprintln!("Verified build files: {before} -> {} bytes", bytes());
        assert_eq!(bytes(), 0);
        assert_eq!(fs::read_to_string(history).unwrap(), "user prompt");
        for name in ["README.md", "notes.txt", ".env", "local.db"] {
            assert_eq!(fs::read_to_string(tree.join(name)).unwrap(), "personal");
        }
        assert!(ctx.with(|pool| pool.entry("held").unwrap().touched == 1));
        assert!(tree.join(".git").is_file());
    }

    #[tokio::test]
    async fn merged_worker_builds_survive_conflicts_and_resume_after_restart_and_process_exit() {
        if !isolated(
            "merged_worker_builds_survive_conflicts_and_resume_after_restart_and_process_exit",
        ) {
            return;
        }
        use super::{Git, Pending, Scope, default_git_runner, worktree};
        use std::process::{Command, Stdio};
        let (wt, [target, deps, dist, out, next]) = built_worker();
        let base = Path::new(&wt.base_cwd);
        let branch = wt.branch.as_str();
        let tree = Path::new(&wt.path);
        let (_profile, ctx) = test_desktop_without_omp();
        let _control = build_control(&ctx);
        let scope = Scope::detached();
        let runner = worktree::local_runner(default_git_runner().await.unwrap());
        let git = Git::new(runner.clone(), scope.clone());
        desktop_control::LISTED
            .scope(Box::new(|| json!([])), async {
                let merged = super::super::merge_worker(&git, &wt, "worker")
                    .await
                    .unwrap();
                assert_eq!(merged["merged"], false, "{merged}");
                let mut pass = Pending::default();
                pass.discover(&ctx, &git, &runner, &scope).await.unwrap();
                assert!(pass.remaining.is_empty());
                assert!(target.is_dir() && deps.is_dir() && dist.is_dir());
                sh(base, &["merge", "--no-edit", "-Xtheirs", branch]);
                let mut process = Command::new("/bin/cat")
                    .current_dir(tree)
                    .stdin(Stdio::piped())
                    .spawn()
                    .unwrap();
                pass.discover(&ctx, &git, &runner, &scope).await.unwrap();
                assert_eq!(pass.remaining.len(), 1);
                pass.run(&ctx, &git, &scope).await.unwrap();
                assert_eq!(pass.remaining.len(), 1);
                assert!(target.is_dir() && deps.is_dir() && dist.is_dir());
                drop(pass);
                assert!(process.wait().unwrap().success());

                // No in-memory notification or previous descriptor survives.
                let mut restarted = Pending::default();
                restarted
                    .discover(&ctx, &git, &runner, &scope)
                    .await
                    .unwrap();
                let held = tree.to_string_lossy().into_owned();
                desktop_control::LISTED
                    .scope(
                        Box::new(move || json!([{"cwd":held,"path":"review","heldOnHost":true}])),
                        restarted.run(&ctx, &git, &scope),
                    )
                    .await
                    .unwrap();
                assert_eq!(restarted.remaining.len(), 1);
                assert!(target.is_dir() && deps.is_dir() && dist.is_dir());

                // A repository lock acquired after discovery must not mark
                // the tip as handled for the lifetime of the desktop.
                let lock = base.join(".git/index.lock");
                fs::write(&lock, b"").unwrap();
                restarted.run(&ctx, &git, &scope).await.unwrap();
                assert_eq!(restarted.remaining.len(), 1, "transient Git lock");
                assert!(target.is_dir() && deps.is_dir() && dist.is_dir());
                fs::remove_file(lock).unwrap();

                // A cache tag does not authorize deleting loose user source.
                // Other verified builds can go now. The next launch can
                // recover the protected cache once its owner takes it away.
                let source = target.join("not-compiled.rs");
                fs::write(&source, b"personal").unwrap();
                restarted.run(&ctx, &git, &scope).await.unwrap();
                assert_eq!(fs::read(&source).unwrap(), b"personal");
                assert!(!deps.exists() && !dist.exists());
                fs::remove_file(source).unwrap();
                let mut restarted = Pending::default();
                restarted
                    .discover(&ctx, &git, &runner, &scope)
                    .await
                    .unwrap();
                restarted.run(&ctx, &git, &scope).await.unwrap();
                assert!(restarted.remaining.is_empty());
                for output in [&target, &deps, &dist, &out, &next] {
                    assert!(!output.exists(), "retained {}", output.display());
                }
                assert_eq!(
                    fs::read_to_string(tree.join("README.md")).unwrap(),
                    "worker"
                );
                assert!(tree.join(".git").is_file());

                // A prompt in the same checkout can reinstall. An unrelated
                // ref notification must not keep deleting that new build.
                install(&deps);
                let mut restarted = Pending::default();
                restarted
                    .discover(&ctx, &git, &runner, &scope)
                    .await
                    .unwrap();
                restarted.run(&ctx, &git, &scope).await.unwrap();
                assert!(deps.is_dir());
            })
            .await;
    }

    #[tokio::test]
    async fn merged_worker_builds_go_now_and_retry_after_the_last_reader_exits() {
        if !isolated("merged_worker_builds_go_now_and_retry_after_the_last_reader_exits") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap().join("repo");
        repo_at(&base);
        let (_profile, ctx) = test_desktop_without_omp();
        let _control = build_control(&ctx);
        // Pause at the path Git reports, including macOS /tmp -> /private/tmp.
        let home = momo_base::paths::momo_home().canonicalize().unwrap();
        let tree = momo_base::paths::workspaces_root(&home).join("repo/worker");
        fs::create_dir_all(tree.parent().unwrap()).unwrap();
        let branch = "momo/agent/worker";
        sh(&base, &["checkout", "-qb", "dev"]);
        sh(
            &base,
            &["worktree", "add", "-qb", branch, tree.to_str().unwrap()],
        );
        fs::create_dir_all(tree.join("native/momo")).unwrap();
        fs::write(tree.join(".gitignore"), "target/\n.env\n*.db\n").unwrap();
        fs::write(tree.join("native/momo/Cargo.toml"), "[workspace]\n").unwrap();
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["commit", "-qm", "worker change"]);
        cargo_build(&tree);
        let target = tree.join("native/momo/target");
        let ask = momo_agentctl::reclaim::Ask::begin(|| true);
        let args = json!({"worktree":{"baseCwd":base,"branch":branch,"path":tree},"ask":ask.id()});
        let pass = async || {
            desktop_control::LISTED
                .scope(Box::new(|| json!([])), reclaim(&ctx, &args))
                .await
                .unwrap()
        };
        assert!(
            pass().await.is_null(),
            "unmerged work keeps the grace period"
        );
        assert!(target.exists());
        sh(&base, &["merge", "--ff-only", branch]);
        for name in ["README.md", "notes.txt", ".env", "local.db"] {
            fs::write(tree.join(name), "mine").unwrap();
        }
        let reader = fs::File::open(target.join("debug/incremental/unit/query-cache.bin")).unwrap();
        assert!(pass().await.is_null(), "a reader can outlive a merge");
        assert!(target.exists());
        drop(reader);

        // Another process can open the checkout after the initial file
        // inventory, while Git and the session catalogue are rechecked.
        let path = tree.to_str().unwrap();
        let before = pause(path);
        let moved = pause(path);
        let late = async {
            before.0.await.unwrap();
            before.1.send(()).unwrap();
            moved.0.await.unwrap();
            assert!(!target.exists());
            let file = fs::File::open(tree.join("notes.txt")).unwrap();
            moved.1.send(()).unwrap();
            file
        };
        let (kept, file) = tokio::join!(paused_at(path, pass()), late);
        assert!(kept.is_null(), "a late reader must win: {kept}");
        assert!(target.is_dir());
        drop(file);
        let result = pass().await;
        assert_eq!(result["count"], 1, "{result}");
        assert!(!target.exists());
        for name in ["README.md", "notes.txt", ".env", "local.db"] {
            assert_eq!(fs::read_to_string(tree.join(name)).unwrap(), "mine");
        }
        assert!(tree.join(".git").is_file());

        // The controller can request another pass long after the watcher.
        // A fresh reinstall at the same integrated tip gets the idle grace.
        cargo_build(&tree);
        let again = pass().await;
        assert!(target.is_dir(), "reinstalled output was reclaimed: {again}");
    }
}
