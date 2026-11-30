//! Which workspaces could go and what keeps each one (Orca's workspace cleanup scan and evaluator,
//! `src/shared/workspace-cleanup/workspace-cleanup{,-evaluation}.ts` and `src/main/ipc/workspace-cleanup/*` at
//! d75eb51c, MIT; adapted): every worktree main names is read, and the answer says why it qualifies (its work landed,
//! it holds no work of its own) and every protection that blocks its removal. Reads only; the removal itself is main's
//! save-then-remove (`disk/saves.rs`, restorable from the Work tree view), asked once per workspace, by the person.
//!
//! Orca's sixteen protections, by their own names, plus Momo's (`OpenTab`, `ProcessInside`, `OperationInProgress`,
//! `Locked`). Unlike Orca, nothing here can be forced: uncommitted files, unpushed commits and an unknown base block a
//! removal outright, as Momo's owner asked for this wave. What git says is read here; what only main and the windows
//! know (live sessions, open and shown tabs, pins, unsaved editors, dismissals) comes in the request. Where this
//! system cannot tell which processes work in a folder (Windows), the answer says so (`processesKnown: false`) and the
//! person's confirm names it; Momo's own sessions are still known through their tags.

use std::collections::{BTreeSet, HashMap};

use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};

use super::facts;
use crate::git::branches;
use crate::git::run::Git;
use crate::run::Runner;
use crate::server::{Call, Fault, Reply, Scope};

/// Worktrees read at once (Orca's `WORKTREE_SCAN_CONCURRENCY`).
const SCAN_CONCURRENCY: usize = 3;
/// Ignored files named in an answer, at most.
const AT_RISK_NAMED: usize = 8;

/// What keeps a workspace. The first sixteen are Orca's `WorkspaceCleanupBlocker`, by its spelling.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum Blocker {
    MainWorktree,
    FolderRepo,
    Pinned,
    ActiveWorkspace,
    RunningTerminal,
    TerminalLivenessUnknown,
    DirtyEditorBuffer,
    RecentVisibleContext,
    LiveAgent,
    /// Orca's `ssh-disconnected`: the host the worktree lives on cannot be reached (a WSL distribution that is not
    /// running, a paired computer that is offline).
    HostDisconnected,
    GitStatusError,
    DirtyFiles,
    IgnoredFiles,
    UnpushedCommits,
    UnknownBase,
    Dismissed,
    /// Momo: a tab on any device is open in it.
    OpenTab,
    /// Momo: a running process works in it (macOS and Linux can tell).
    ProcessInside,
    /// Momo: a rebase, merge, cherry-pick or bisect is half done.
    OperationInProgress,
    /// Momo: git lists it as locked.
    Locked,
}

/// Why a workspace could go.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    /// Its commits are in the base (by ancestry, or by content after a squash or rebase).
    Merged,
    /// It holds no commit of its own.
    Unchanged,
}

/// One workspace main names.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub path: String,
    /// The repository's main checkout; absent for a folder that is no repository.
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub repo_name: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub main: bool,
}

/// A live session of this computer: its folder and whether it is an agent or a terminal.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LiveSession {
    pub cwd: String,
    #[serde(default)]
    pub terminal: bool,
}

/// What main and the windows know. Missing as a whole, nothing is known: the terminals' liveness reads unknown (which
/// blocks) and ignored files are kept.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    #[serde(default)]
    pub live: Vec<LiveSession>,
    /// Whether the terminals' liveness could be read; false: every workspace reads `terminal-liveness-unknown`.
    #[serde(default = "yes")]
    pub terminals_known: bool,
    /// Folders a tab on any device has open.
    #[serde(default)]
    pub open: Vec<String>,
    /// Folders a window shows now.
    #[serde(default)]
    pub visible: Vec<String>,
    /// Folders a session was used in within the last hour.
    #[serde(default)]
    pub recent: Vec<String>,
    /// Pinned project folders and the folders of pinned sessions.
    #[serde(default)]
    pub pinned: Vec<String>,
    /// Folders whose files an editor holds unsaved.
    #[serde(default)]
    pub dirty_editors: Vec<String>,
    /// Workspaces the person told to stop suggesting.
    #[serde(default)]
    pub dismissed: Vec<String>,
    /// Keep a workspace holding ignored files no tool makes again (an `.env`): Orca's `keepWhen: any-local-files`.
    #[serde(default = "yes")]
    pub keep_ignored: bool,
}

fn yes() -> bool {
    true
}

impl Default for Context {
    fn default() -> Self {
        Context {
            live: Vec::new(),
            terminals_known: false,
            open: Vec::new(),
            visible: Vec::new(),
            recent: Vec::new(),
            pinned: Vec::new(),
            dirty_editors: Vec::new(),
            dismissed: Vec::new(),
            keep_ignored: true,
        }
    }
}

/// What git said of one worktree.
#[derive(Default, Debug, Clone)]
pub struct GitEvidence {
    pub status_error: bool,
    pub dirty_files: usize,
    pub at_risk: Vec<String>,
    pub operation: Option<&'static str>,
    pub locked: bool,
    /// None: the base could not be read.
    pub standing: Option<(bool, bool)>,
    /// Commits on HEAD no remote holds; None: could not be read.
    pub unpushed: Option<u64>,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    #[serde(flatten)]
    pub target: Target,
    pub reasons: Vec<Reason>,
    pub blockers: Vec<Blocker>,
    /// No blocker: the person may remove it (main saves it first).
    pub removable: bool,
    pub dirty_file_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unpushed_count: Option<u64>,
    /// Ignored files no tool makes again, the first few.
    pub at_risk_files: Vec<String>,
    pub at_risk_count: usize,
    /// Whether this system could tell which processes work in folders.
    pub processes_known: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scan {
    pub scanned_at: u64,
    pub candidates: Vec<Candidate>,
    pub ms: u64,
}

/// `cwd` is `folder` or inside it; on Windows case and slashes do not matter.
pub fn holds(folder: &str, cwd: &str) -> bool {
    let norm = |path: &str| {
        let mut path = if cfg!(windows) {
            path.replace('\\', "/").to_lowercase()
        } else {
            path.to_owned()
        };
        while path.len() > 1 && path.ends_with('/') {
            path.pop();
        }
        path
    };
    let (folder, cwd) = (norm(folder), norm(cwd));
    !folder.is_empty()
        && (cwd == folder
            || (cwd.starts_with(&folder) && cwd.as_bytes().get(folder.len()) == Some(&b'/')))
}

/// Every blocker of one workspace from what is known of it, in Orca's priority order, then Momo's.
pub fn blockers_of(
    target: &Target,
    context: &Context,
    evidence: Option<&GitEvidence>,
    process_folders: Option<&[String]>,
    host_down: bool,
) -> Vec<Blocker> {
    let mut found = BTreeSet::new();
    let path = target.path.as_str();
    let any = |folders: &[String]| folders.iter().any(|folder| holds(path, folder));
    if target.main {
        found.insert(Blocker::MainWorktree);
    }
    if target.repo.is_none() {
        found.insert(Blocker::FolderRepo);
    }
    if any(&context.pinned) {
        found.insert(Blocker::Pinned);
    }
    if any(&context.visible) {
        found.insert(Blocker::ActiveWorkspace);
    }
    for session in &context.live {
        if holds(path, &session.cwd) {
            found.insert(if session.terminal {
                Blocker::RunningTerminal
            } else {
                Blocker::LiveAgent
            });
        }
    }
    if !context.terminals_known {
        found.insert(Blocker::TerminalLivenessUnknown);
    }
    if any(&context.dirty_editors) {
        found.insert(Blocker::DirtyEditorBuffer);
    }
    if any(&context.recent) {
        found.insert(Blocker::RecentVisibleContext);
    }
    if host_down {
        found.insert(Blocker::HostDisconnected);
    }
    if context
        .dismissed
        .iter()
        .any(|dismissed| holds(dismissed, path) && holds(path, dismissed))
    {
        found.insert(Blocker::Dismissed);
    }
    if any(&context.open) {
        found.insert(Blocker::OpenTab);
    }
    if process_folders.is_some_and(any) {
        found.insert(Blocker::ProcessInside);
    }
    // A main checkout or a plain folder is never read by git here: it cannot go anyway.
    if !target.main && target.repo.is_some() && !host_down {
        match evidence {
            None => {
                found.insert(Blocker::GitStatusError);
            }
            Some(evidence) if evidence.status_error => {
                found.insert(Blocker::GitStatusError);
            }
            Some(evidence) => {
                if evidence.dirty_files > 0 {
                    found.insert(Blocker::DirtyFiles);
                }
                if context.keep_ignored && !evidence.at_risk.is_empty() {
                    found.insert(Blocker::IgnoredFiles);
                }
                if evidence.operation.is_some() {
                    found.insert(Blocker::OperationInProgress);
                }
                if evidence.locked {
                    found.insert(Blocker::Locked);
                }
                match (evidence.standing, evidence.unpushed) {
                    (None, _) => {
                        found.insert(Blocker::UnknownBase);
                    }
                    // Landed work is held by the base, even after a squash rewrote it (Orca's `isWorkspaceCleanupHeadLanded`).
                    (Some((landed, _)), _) if landed => {}
                    (Some(_), None) => {
                        found.insert(Blocker::UnknownBase);
                    }
                    (Some(_), Some(count)) if count > 0 => {
                        found.insert(Blocker::UnpushedCommits);
                    }
                    _ => {}
                }
            }
        }
    }
    found.into_iter().collect()
}

fn reasons_of(evidence: Option<&GitEvidence>) -> Vec<Reason> {
    match evidence.and_then(|evidence| evidence.standing) {
        Some((true, true)) => vec![Reason::Merged],
        Some((_, false)) => vec![Reason::Unchanged],
        _ => Vec::new(),
    }
}

/// The worktrees git lists as locked, by their path as listed.
fn locked_paths(listing: &str) -> Vec<String> {
    let mut locked = Vec::new();
    let mut current: Option<&str> = None;
    for field in listing.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            current = Some(path);
        } else if (field == "locked" || field.starts_with("locked ")) && current.is_some() {
            locked.extend(current.map(str::to_owned));
        }
    }
    locked
}

async fn evidence(git: &Git, target: &Target, locked: &[String]) -> GitEvidence {
    let repo = target.repo.as_deref().unwrap_or(&target.path);
    let mut found = GitEvidence {
        locked: locked
            .iter()
            .any(|path| holds(path, &target.path) && holds(&target.path, path)),
        ..GitEvidence::default()
    };
    match facts::files(git, &target.path).await {
        Ok(files) => {
            found.dirty_files = files.dirty_count();
            found.at_risk = files.at_risk_ignored();
        }
        Err(_) => {
            found.status_error = true;
            return found;
        }
    }
    found.operation = facts::in_progress(git, &target.path).await.ok().flatten();
    found.standing = branches::standing(git, &target.path, target.branch.as_deref(), repo)
        .await
        .ok()
        .map(|standing| (standing.landed, standing.has_work));
    // A deleted remote branch still reads as an upstream 0 ahead; only `--remotes` proves the commits exist there.
    found.unpushed = git
        .text(
            &target.path,
            &["rev-list", "--count", "HEAD", "--not", "--remotes"],
        )
        .await
        .ok()
        .and_then(|count| count.trim().parse().ok());
    found
}

/// Whether the host a worktree lives on is down: a WSL distribution that is not running.
#[cfg(windows)]
async fn hosts_down(targets: &[Target], scope: &Scope) -> Vec<bool> {
    let wsl: Vec<Option<String>> = targets
        .iter()
        .map(|target| super::space::wsl_path(&target.path).map(|path| path.distro))
        .collect();
    if wsl.iter().all(Option::is_none) {
        return vec![false; targets.len()];
    }
    let running = super::space::running_distros(scope).await;
    wsl.into_iter()
        .map(|distro| {
            distro.is_some_and(|distro| {
                !running
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&distro))
            })
        })
        .collect()
}

#[cfg(not(windows))]
async fn hosts_down(targets: &[Target], _scope: &Scope) -> Vec<bool> {
    vec![false; targets.len()]
}

/// Every target read and judged.
pub async fn scan(
    git: &Git,
    targets: Vec<Target>,
    context: &Context,
    scope: &Scope,
) -> Result<Scan, Fault> {
    let started = std::time::Instant::now();
    let down = hosts_down(&targets, scope).await;
    let process_folders = facts::process_folders(scope).await.ok().flatten();
    let mut locked: HashMap<String, Vec<String>> = HashMap::new();
    for repo in targets.iter().filter_map(|target| target.repo.clone()) {
        if locked.contains_key(&repo) {
            continue;
        }
        let listing = git
            .text(&repo, &["worktree", "list", "--porcelain", "-z"])
            .await
            .unwrap_or_default();
        locked.insert(repo, locked_paths(&listing));
    }
    let candidates = stream::iter(targets.into_iter().zip(down))
        .map(|(target, host_down)| {
            let locked = target
                .repo
                .as_ref()
                .and_then(|repo| locked.get(repo))
                .cloned()
                .unwrap_or_default();
            let process_folders = process_folders.clone();
            async move {
                let read = if target.main || target.repo.is_none() || host_down {
                    None
                } else {
                    Some(evidence(git, &target, &locked).await)
                };
                let blockers = blockers_of(
                    &target,
                    context,
                    read.as_ref(),
                    process_folders.as_deref(),
                    host_down,
                );
                let at_risk = read
                    .as_ref()
                    .map(|read| read.at_risk.clone())
                    .unwrap_or_default();
                Candidate {
                    reasons: reasons_of(read.as_ref()),
                    removable: blockers.is_empty(),
                    blockers,
                    dirty_file_count: read.as_ref().map_or(0, |read| read.dirty_files),
                    unpushed_count: read.as_ref().and_then(|read| read.unpushed),
                    at_risk_count: at_risk.len(),
                    at_risk_files: at_risk.into_iter().take(AT_RISK_NAMED).collect(),
                    processes_known: process_folders.is_some(),
                    target,
                }
            }
        })
        .buffered(SCAN_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    crate::disk::tree::live(scope)?;
    Ok(Scan {
        scanned_at: crate::clock::now_ms(),
        candidates,
        ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScanParams {
    git: Runner,
    worktrees: Vec<Target>,
    #[serde(default)]
    context: Context,
}

/// `disk.cleanupScan`.
pub(super) async fn handle(call: Call) -> Result<Reply, Fault> {
    let params: ScanParams = call.params()?;
    let git = Git::new(params.git, call.scope.clone());
    Reply::json(&scan(&git, params.worktrees, &params.context, &call.scope).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::run::tests::git;
    use std::path::Path;
    use std::process::Command;

    fn linked(path: &str) -> Target {
        Target {
            path: path.into(),
            repo: Some("/work/repo".into()),
            repo_name: Some("repo".into()),
            branch: Some("feature".into()),
            main: false,
        }
    }

    fn clean() -> GitEvidence {
        GitEvidence {
            standing: Some((true, true)),
            unpushed: Some(0),
            ..GitEvidence::default()
        }
    }

    fn context() -> Context {
        Context {
            terminals_known: true,
            ..Context::default()
        }
    }

    #[test]
    fn a_request_without_context_knows_nothing_and_so_blocks() {
        let missing = Context::default();
        assert!(missing.keep_ignored);
        let target = linked("/work/repo-wt/a");
        assert_eq!(
            blockers_of(&target, &missing, Some(&clean()), Some(&[]), false),
            vec![Blocker::TerminalLivenessUnknown]
        );
    }

    fn only(found: Vec<Blocker>, blocker: Blocker) {
        assert_eq!(found, vec![blocker]);
    }

    #[test]
    fn a_landed_clean_worktree_nobody_uses_is_removable() {
        let target = linked("/work/repo-wt/a");
        assert!(blockers_of(&target, &context(), Some(&clean()), Some(&[]), false).is_empty());
        assert_eq!(reasons_of(Some(&clean())), vec![Reason::Merged]);
    }

    #[test]
    fn each_protection_blocks_removal_by_its_own_name() {
        let target = linked("/work/repo-wt/a");
        let inside = vec!["/work/repo-wt/a/src".to_owned()];
        let with = |change: &dyn Fn(&mut Context)| {
            let mut ctx = context();
            change(&mut ctx);
            blockers_of(&target, &ctx, Some(&clean()), Some(&[]), false)
        };
        only(with(&|c| c.pinned = inside.clone()), Blocker::Pinned);
        only(
            with(&|c| c.visible = inside.clone()),
            Blocker::ActiveWorkspace,
        );
        only(
            with(&|c| {
                c.live = vec![LiveSession {
                    cwd: inside[0].clone(),
                    terminal: true,
                }];
            }),
            Blocker::RunningTerminal,
        );
        only(
            with(&|c| {
                c.live = vec![LiveSession {
                    cwd: inside[0].clone(),
                    terminal: false,
                }];
            }),
            Blocker::LiveAgent,
        );
        only(
            with(&|c| c.terminals_known = false),
            Blocker::TerminalLivenessUnknown,
        );
        only(
            with(&|c| c.dirty_editors = inside.clone()),
            Blocker::DirtyEditorBuffer,
        );
        only(
            with(&|c| c.recent = inside.clone()),
            Blocker::RecentVisibleContext,
        );
        only(with(&|c| c.open = inside.clone()), Blocker::OpenTab);
        only(
            with(&|c| c.dismissed = vec!["/work/repo-wt/a".into()]),
            Blocker::Dismissed,
        );
        // A dismissal of another workspace is not this one's.
        assert!(with(&|c| c.dismissed = vec!["/work/repo-wt/a/src".into()]).is_empty());

        let main = Target {
            main: true,
            ..linked("/work/repo")
        };
        assert!(
            blockers_of(&main, &context(), None, Some(&[]), false).contains(&Blocker::MainWorktree)
        );
        let folder = Target {
            repo: None,
            ..linked("/work/notes")
        };
        only(
            blockers_of(&folder, &context(), None, Some(&[]), false),
            Blocker::FolderRepo,
        );
        only(
            blockers_of(&target, &context(), None, Some(&[]), true),
            Blocker::HostDisconnected,
        );
        only(
            blockers_of(&target, &context(), Some(&clean()), Some(&inside), false),
            Blocker::ProcessInside,
        );

        let git_with = |change: &dyn Fn(&mut GitEvidence)| {
            let mut evidence = clean();
            change(&mut evidence);
            blockers_of(&target, &context(), Some(&evidence), Some(&[]), false)
        };
        only(
            git_with(&|e| e.status_error = true),
            Blocker::GitStatusError,
        );
        only(
            blockers_of(&target, &context(), None, Some(&[]), false),
            Blocker::GitStatusError,
        );
        only(git_with(&|e| e.dirty_files = 2), Blocker::DirtyFiles);
        only(
            git_with(&|e| e.at_risk = vec![".env".into()]),
            Blocker::IgnoredFiles,
        );
        only(
            git_with(&|e| {
                e.standing = Some((false, true));
                e.unpushed = Some(3);
            }),
            Blocker::UnpushedCommits,
        );
        only(git_with(&|e| e.standing = None), Blocker::UnknownBase);
        only(
            git_with(&|e| {
                e.standing = Some((false, true));
                e.unpushed = None;
            }),
            Blocker::UnknownBase,
        );
        only(
            git_with(&|e| e.operation = Some("rebase")),
            Blocker::OperationInProgress,
        );
        only(git_with(&|e| e.locked = true), Blocker::Locked);
    }

    #[test]
    fn ignored_files_block_only_while_keep_ignored_is_on_and_landed_work_is_never_unpushed() {
        let target = linked("/work/repo-wt/a");
        let mut evidence = clean();
        evidence.at_risk = vec![".env".into()];
        let mut ctx = context();
        ctx.keep_ignored = false;
        assert!(blockers_of(&target, &ctx, Some(&evidence), Some(&[]), false).is_empty());
        // Landed by content after a squash: its own commits are on no remote, yet the base holds them.
        let mut landed = clean();
        landed.unpushed = Some(4);
        assert!(blockers_of(&target, &context(), Some(&landed), Some(&[]), false).is_empty());
    }

    #[test]
    fn matches_folders_by_path_segments_and_on_windows_whatever_the_case() {
        assert!(holds("/w/a", "/w/a"));
        assert!(holds("/w/a", "/w/a/b"));
        assert!(!holds("/w/a", "/w/ab"));
        if cfg!(windows) {
            assert!(holds(r"C:\W\A", "c:/w/a/b"));
        }
        assert_eq!(
            locked_paths("worktree /r\0HEAD 1\0\0worktree /r/wt\0HEAD 2\0locked reason\0\0"),
            vec!["/r/wt".to_owned()]
        );
    }

    fn run(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    #[tokio::test]
    async fn reads_a_real_repository_landed_dirty_and_unpushed_worktrees() {
        let root = std::env::temp_dir().join(format!("momo-cleanup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]);
        run(&repo, &["config", "core.autocrlf", "false"]);
        std::fs::write(repo.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-q", "-m", "base"]);
        let add = |name: &str| {
            let path = root.join(name);
            run(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    name,
                    path.to_str().unwrap(),
                    "main",
                ],
            );
            path.canonicalize().unwrap()
        };
        let landed = add("landed");
        let dirty = add("dirty");
        let ahead = add("ahead");
        std::fs::write(dirty.join("new.txt"), "untracked\n").unwrap();
        std::fs::write(dirty.join(".env"), "KEY=1\n").unwrap();
        std::fs::write(ahead.join("b.txt"), "b\n").unwrap();
        run(&ahead, &["add", "."]);
        run(&ahead, &["commit", "-q", "-m", "own work"]);
        let repo_path = repo.canonicalize().unwrap().to_string_lossy().into_owned();
        let target = |path: &Path, branch: &str| Target {
            path: path.to_string_lossy().into_owned(),
            repo: Some(repo_path.clone()),
            repo_name: Some("repo".into()),
            branch: Some(branch.into()),
            main: false,
        };
        let result = scan(
            &git(),
            vec![
                target(&landed, "landed"),
                target(&dirty, "dirty"),
                target(&ahead, "ahead"),
            ],
            &context(),
            &Scope::detached(),
        )
        .await
        .unwrap();
        let by = |path: &Path| {
            result
                .candidates
                .iter()
                .find(|c| c.target.path == path.to_string_lossy())
                .unwrap()
                .clone()
        };
        let clean = by(&landed);
        assert!(!clean.blockers.contains(&Blocker::DirtyFiles), "{clean:?}");
        assert!(
            !clean.blockers.contains(&Blocker::UnpushedCommits),
            "{clean:?}"
        );
        assert_eq!(clean.reasons, vec![Reason::Unchanged]);
        let dirty = by(&dirty);
        assert!(dirty.blockers.contains(&Blocker::DirtyFiles), "{dirty:?}");
        assert!(dirty.blockers.contains(&Blocker::IgnoredFiles), "{dirty:?}");
        assert_eq!(dirty.at_risk_files, vec![".env".to_owned()]);
        assert!(!dirty.removable);
        let ahead = by(&ahead);
        assert!(
            ahead.blockers.contains(&Blocker::UnpushedCommits),
            "{ahead:?}"
        );
        // No remote holds the base commit either: both commits count, and the blocker holds because nothing landed.
        assert_eq!(ahead.unpushed_count, Some(2));
        std::fs::remove_dir_all(&root).ok();
    }
}
