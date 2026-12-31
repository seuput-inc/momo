//! Which workspaces could go and what keeps each one (Orca's workspace cleanup scan and evaluator,
//! `src/shared/workspace-cleanup/workspace-cleanup{,-evaluation}.ts` and `src/main/ipc/workspace-cleanup/*` at
//! d75eb51c, MIT; adapted): every worktree main names is read, and the answer says why it qualifies (its work landed,
//! it holds no work of its own) and every protection that blocks its removal. Reads only; the removal itself is
//! `removal.rs` (a real deletion: nothing is saved), by the person or by the rules (`rules.rs`).
//!
//! Orca's sixteen protections, by their own names, plus Momo's (`OpenTab`, `ProcessInside`, `OperationInProgress`,
//! `Locked`). As in Orca, the person may delete past uncommitted files, unpushed commits, ignored files or an unknown
//! base only after a second confirm that names that work (`shared/cleanup-blocker-sets.ts`); the rules never do. What
//! git says is read here; what only main and the windows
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
    /// Momo: it holds submodule checkouts, whose own work its status does not show. Never removed, by hand either.
    Submodules,
    /// Momo: which processes work in it could not be read (Windows, a failed or timed-out probe).
    ProcessUnknown,
    /// Momo: the session list could not be read, so pins and recent use are unknown.
    SessionsUnknown,
    /// The repository has its own archive hook (`.momo/worktree-archive`): the rules keep it (Orca
    /// `workspace-cleanup-removal-step.ts:49`); a person's Delete runs the hook and its refusal keeps it.
    ArchiveHook,
    /// Momo: it is on a branch an earlier Momo saved work to (`momo/saved/…`, `omp/saved/…`).
    SavedRef,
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
    /// The session list was read: pins and recent use are known. False keeps every workspace from the rules.
    #[serde(default = "yes")]
    pub sessions_known: bool,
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
            sessions_known: false,
        }
    }
}

/// Orca's merge evidence (`src/main/ipc/workspace-cleanup/workspace-cleanup-merge-evidence.ts` at d75eb51c, MIT;
/// ported without a pull request review, which Momo does not read): measured against the repository's default branch
/// (`default_branch`), never against whatever the main checkout has checked out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Merge {
    /// Commits on HEAD the default branch does not have (`rev-list --count <default>..HEAD`).
    pub ahead: u64,
    /// HEAD is in the default branch: by ancestry (`ahead == 0`), or its branch's changes are there by content after a
    /// squash or rebase: merging it into the default branch changes no file (`branches::merged_by_tree`; the branch
    /// must sit at HEAD). A matching patch id alone never counts.
    pub head_in_default: bool,
}

impl Merge {
    /// Orca's `merged` without a review: work of its own, all of it in the default branch.
    pub fn merged(&self) -> bool {
        self.head_in_default && self.ahead > 0
    }

    /// Orca's `unchanged`: not merged and no commit the default branch lacks.
    pub fn unchanged(&self) -> bool {
        !self.merged() && self.ahead == 0
    }
}

/// What git said of one worktree.
#[derive(Default, Debug, Clone)]
pub struct GitEvidence {
    pub status_error: bool,
    /// Tracked changes, untracked files and files git is told not to check that differ.
    pub dirty_files: usize,
    /// Ignored files no other copy holds (`local_files`, regenerable ones included).
    pub at_risk: Vec<String>,
    /// Every ignored file was judged; false counts as at risk.
    pub at_risk_complete: bool,
    pub submodules: bool,
    pub operation: Option<&'static str>,
    pub locked: bool,
    /// None: the default branch or HEAD could not be read.
    pub merge: Option<Merge>,
    /// Commits on HEAD no remote holds; None: could not be read.
    pub unpushed: Option<u64>,
    /// The repository's archive hook is there.
    pub archive_hook: bool,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    #[serde(flatten)]
    pub target: Target,
    pub reasons: Vec<Reason>,
    pub blockers: Vec<Blocker>,
    /// No blocker at all.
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

impl Candidate {
    /// A fast-forwarded agent branch is classified as unchanged. Keep personal
    /// branches even if they happen to point at the same commit as the default.
    pub fn retire_branch(&self) -> bool {
        self.target
            .branch
            .as_deref()
            .is_some_and(crate::git::agent_branch)
            && (self.reasons.contains(&Reason::Merged) || self.reasons.contains(&Reason::Unchanged))
    }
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
            crate::fs::disk::spelled(std::path::Path::new(path))
                .replace('\\', "/")
                .to_lowercase()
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
    match process_folders {
        Some(folders) if any(folders) => {
            found.insert(Blocker::ProcessInside);
        }
        Some(_) => {}
        None => {
            found.insert(Blocker::ProcessUnknown);
        }
    }
    if !context.sessions_known {
        found.insert(Blocker::SessionsUnknown);
    }
    if target.branch.as_deref().is_some_and(saved_branch) {
        found.insert(Blocker::SavedRef);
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
                if context.keep_ignored
                    && (!evidence.at_risk.is_empty() || !evidence.at_risk_complete)
                {
                    found.insert(Blocker::IgnoredFiles);
                }
                if evidence.submodules {
                    found.insert(Blocker::Submodules);
                }
                if evidence.archive_hook {
                    found.insert(Blocker::ArchiveHook);
                }
                if evidence.operation.is_some() {
                    found.insert(Blocker::OperationInProgress);
                }
                if evidence.locked {
                    found.insert(Blocker::Locked);
                }
                match (evidence.merge, evidence.unpushed) {
                    (None, _) => {
                        found.insert(Blocker::UnknownBase);
                    }
                    // Landed work is held by the default branch, even after a squash rewrote it (Orca's
                    // `isWorkspaceCleanupHeadLanded`).
                    (Some(merge), _) if merge.head_in_default => {}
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

/// The names an earlier Momo saved work under: the branch of that name and every branch below it.
const SAVED_ROOTS: [&str; 2] = ["momo/saved", "omp/saved"];

/// A branch an earlier Momo saved work to (`momo/saved`, `omp/saved` and every `momo/saved/…`, `omp/saved/…`; a short
/// name or `refs/heads/…`): never a cleanup's, by any path.
pub fn saved_branch(branch: &str) -> bool {
    let short = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    SAVED_ROOTS.iter().any(|root| {
        short
            .strip_prefix(root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// The branch name a default ref names (`refs/remotes/origin/release/stable` and `refs/heads/release/stable` are both
/// `release/stable`); none for any other ref.
fn default_branch_name(reference: &str) -> Option<&str> {
    reference
        .strip_prefix("refs/remotes/origin/")
        .or_else(|| reference.strip_prefix("refs/heads/"))
        .filter(|name| !name.is_empty())
}

fn reasons_of(evidence: Option<&GitEvidence>) -> Vec<Reason> {
    match evidence.and_then(|evidence| evidence.merge) {
        Some(merge) if merge.merged() => vec![Reason::Merged],
        Some(merge) if merge.unchanged() => vec![Reason::Unchanged],
        _ => Vec::new(),
    }
}

const ORIGIN_HEAD: &str = "refs/remotes/origin/HEAD";

/// Tried after `origin/HEAD`. Orca's probes (`DEFAULT_BASE_REF_PROBES`, `git-default-base-ref.ts`) also guess
/// `origin/master`; here only `origin/HEAD` can name that one, because a guess must not delete work (#1355).
const DEFAULT_PROBES: [&str; 3] = [
    "refs/remotes/origin/main",
    "refs/heads/main",
    "refs/heads/master",
];

/// The repository's default branch as cleanup may use it.
pub struct DefaultBranch {
    /// What `origin/HEAD` names, proven or not: enough to protect that branch, never to delete against it.
    head: Option<String>,
    /// The full ref work is measured against; none when nothing proves one.
    pub base: Option<String>,
}

impl DefaultBranch {
    pub fn is(&self, branch: &str) -> bool {
        [&self.head, &self.base]
            .into_iter()
            .flatten()
            .any(|reference| default_branch_name(reference) == Some(branch))
    }
}

pub async fn default_branch(git: &Git, primary: &str) -> Result<DefaultBranch, Fault> {
    let mut args = vec![
        "for-each-ref",
        "--format=%(refname)%00%(symref)",
        ORIGIN_HEAD,
    ];
    args.extend(DEFAULT_PROBES);
    let listed = git.text(primary, &args).await?;
    let mut head = None;
    let mut present = Vec::new();
    for line in listed.lines() {
        match line.split_once('\0') {
            Some((ORIGIN_HEAD, target)) if !target.is_empty() => head = Some(target.to_owned()),
            // A symbolic ref is another branch under this name.
            Some((name, "")) => present.push(name.to_owned()),
            _ => {}
        }
    }
    present.extend(head.clone());
    let fetches = Fetches::read(git, primary).await?;
    present.retain(|name| fetches.vouch(name));
    let base = head
        .iter()
        .map(String::as_str)
        .chain(DEFAULT_PROBES)
        // Beside a remote that does not say its default, a local `master` is the same guess.
        .filter(|name| *name != "refs/heads/master" || fetches.no_remote)
        .find(|name| present.iter().any(|found| found == name))
        .map(str::to_owned);
    Ok(DefaultBranch { head, base })
}

/// What the remotes' settings say fills each ref. A name is no evidence: `origin/main` can hold another branch, or
/// another remote's `main` (#1355).
pub struct Fetches {
    /// Each `remote.<name>.fetch`: the remote's name and the refspec.
    specs: Vec<(String, String)>,
    no_remote: bool,
}

impl Fetches {
    pub async fn read(git: &Git, cwd: &str) -> Result<Self, Fault> {
        let listed = git
            .raw(cwd, &["config", "-z", "--get-regexp", r"^remote\..*\."])
            .await?;
        // 1: no remote is set up.
        if !matches!(listed.code, 0 | 1) || listed.truncated {
            return Err(Fault::new(
                "git_failed",
                "Could not read what the remotes fetch",
            ));
        }
        let text = listed.text();
        let specs = text.split_terminator('\0').filter_map(|entry| {
            let (key, spec) = entry.split_once('\n')?;
            let remote = key.strip_prefix("remote.")?.strip_suffix(".fetch")?;
            Some((remote.to_owned(), spec.to_owned()))
        });
        Ok(Self {
            specs: specs.collect(),
            no_remote: text.is_empty(),
        })
    }

    /// Whether `reference` is known to hold the branch it is named after. A remote-tracking one: its own remote fetches
    /// that branch into it. Any ref: no setting fills it from elsewhere.
    pub fn vouch(&self, reference: &str) -> bool {
        let local = reference.strip_prefix("refs/heads/");
        let mut proven = local.is_some();
        for (remote, spec) in &self.specs {
            let Some(source) = fetched_from(spec, reference) else {
                continue;
            };
            let branch = source.strip_prefix("refs/heads/");
            let own = match local {
                Some(local) => branch == Some(local),
                None => branch.is_some_and(|branch| {
                    reference == format!("refs/remotes/{remote}/{branch}")
                        && !self.leaves_out(remote, &source)
                }),
            };
            if !own {
                return false;
            }
            proven = true;
        }
        proven
    }

    /// A negative refspec (`^refs/heads/main`) of `remote` keeps `source` from being fetched.
    fn leaves_out(&self, remote: &str, source: &str) -> bool {
        self.specs.iter().any(|(name, spec)| {
            name == remote
                && spec
                    .strip_prefix('^')
                    .is_some_and(|pattern| starred(pattern, source).is_some())
        })
    }
}

/// What the `*` of a refspec side stands for in `name` (empty without one); none when `name` does not match.
fn starred<'a>(pattern: &str, name: &'a str) -> Option<&'a str> {
    match pattern.split_once('*') {
        Some((before, after)) => name.strip_prefix(before)?.strip_suffix(after),
        None => (pattern == name).then_some(""),
    }
}

/// The remote's ref that `spec` writes to `reference`.
fn fetched_from(spec: &str, reference: &str) -> Option<String> {
    let (from, to) = spec.strip_prefix('+').unwrap_or(spec).split_once(':')?;
    // git completes a short destination.
    let to = if to.starts_with("refs/") {
        to.to_owned()
    } else if ["heads/", "tags/", "remotes/"]
        .iter()
        .any(|kind| to.starts_with(kind))
    {
        format!("refs/{to}")
    } else {
        format!("refs/heads/{to}")
    };
    Some(from.replacen('*', starred(&to, reference)?, 1))
}

async fn oid(git: &Git, cwd: &str, reference: &str) -> Result<Option<String>, Fault> {
    let verify = format!("{reference}^{{commit}}");
    let output = git
        .raw(cwd, &["rev-parse", "--verify", "--quiet", &verify])
        .await?;
    let text = output.text();
    let text = text.trim();
    Ok((output.code == 0 && !text.is_empty()).then(|| text.to_owned()))
}

/// Orca's `readMergeEvidence` for the worktree at `path` on `branch` (none when detached) of the repository at
/// `primary`. None when the default branch or HEAD cannot be read: nothing is then merged or unchanged.
pub async fn merge_evidence(
    git: &Git,
    path: &str,
    branch: Option<&str>,
    primary: &str,
) -> Result<Option<Merge>, Fault> {
    let Some(head) = oid(git, path, "HEAD").await? else {
        return Ok(None);
    };
    merge_at(git, path, branch, primary, &head).await
}

/// `merge_evidence` for the commit `head`, read in `cwd` (the worktree, or the main checkout once it is gone).
pub async fn merge_at(
    git: &Git,
    cwd: &str,
    branch: Option<&str>,
    primary: &str,
    head: &str,
) -> Result<Option<Merge>, Fault> {
    let path = cwd;
    let head = head.to_owned();
    let Some(base) = default_branch(git, primary).await?.base else {
        return Ok(None);
    };
    let Some(base_oid) = oid(git, primary, &base).await? else {
        return Ok(None);
    };
    let range = format!("{base_oid}..{head}");
    let ahead: u64 = match git
        .text(path, &["rev-list", "--count", &range])
        .await?
        .trim()
        .parse()
    {
        Ok(ahead) => ahead,
        Err(_) => return Ok(None),
    };
    let head_in_default = if ahead == 0 {
        true
    } else {
        match branch.filter(|branch| !branch.is_empty()) {
            Some(branch) => {
                let at_head = oid(git, path, &format!("refs/heads/{branch}"))
                    .await?
                    .as_deref()
                    == Some(head.as_str());
                at_head && branches::merged_by_tree(git, path, &base_oid, &head).await?
            }
            None => false,
        }
    };
    Ok(Some(Merge {
        ahead,
        head_in_default,
    }))
}

/// The worktrees git lists as locked, by their path as listed.
pub fn locked_paths(listing: &str) -> Vec<String> {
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

async fn evidence(git: &Git, target: &Target, locked: Option<&[String]>) -> GitEvidence {
    let repo = target.repo.as_deref().unwrap_or(&target.path);
    let mut found = GitEvidence::default();
    // A listing of locked worktrees that failed is not a list with none in it.
    let Some(locked) = locked else {
        found.status_error = true;
        return found;
    };
    found.locked = locked
        .iter()
        .any(|path| holds(path, &target.path) && holds(&target.path, path));
    match facts::files(git, &target.path).await {
        Ok(files) => found.dirty_files = files.dirty_count(),
        Err(_) => {
            found.status_error = true;
            return found;
        }
    }
    let path = target.path.as_str();
    let (hidden, submodules, local, operation) = tokio::join!(
        crate::git::worktree::hidden_changes(git, path),
        crate::git::worktree::holds_submodules(git, path),
        super::local_files::unsaved(git, path, repo),
        facts::in_progress(git, path),
    );
    match (hidden, submodules, local, operation) {
        (Ok(hidden), Ok(submodules), Ok(local), Ok(operation)) => {
            found.dirty_files += hidden.len();
            found.submodules = submodules;
            found.at_risk_complete = local.complete;
            found.at_risk = local.paths;
            found.operation = operation;
        }
        _ => {
            found.status_error = true;
            return found;
        }
    }
    found.archive_hook = archive_hook(repo, path);
    found.merge = merge_evidence(git, path, target.branch.as_deref(), repo)
        .await
        .ok()
        .flatten();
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

/// A workspace with a repository-specific archive hook stays for manual review.
pub fn archive_hook(repo: &str, path: &str) -> bool {
    [".momo/worktree-archive", ".momo/worktree-archive.cmd"]
        .iter()
        .any(|script| crate::git::seed::find_hook(repo, path, script).is_some())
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
    let mut locked: HashMap<String, Option<Vec<String>>> = HashMap::new();
    for repo in targets.iter().filter_map(|target| target.repo.clone()) {
        if locked.contains_key(&repo) {
            continue;
        }
        let listing = git
            .text(&repo, &["worktree", "list", "--porcelain", "-z"])
            .await
            .ok();
        locked.insert(repo, listing.as_deref().map(locked_paths));
    }
    let candidates = stream::iter(targets.into_iter().zip(down))
        .map(|(target, host_down)| {
            let locked = target
                .repo
                .as_ref()
                .and_then(|repo| locked.get(repo))
                .cloned()
                .flatten();
            let process_folders = process_folders.clone();
            async move {
                let read = if target.main || target.repo.is_none() || host_down {
                    None
                } else {
                    Some(evidence(git, &target, locked.as_deref()).await)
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
    use crate::git::run::test_support::git;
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
            merge: Some(Merge {
                ahead: 1,
                head_in_default: true,
            }),
            unpushed: Some(0),
            at_risk_complete: true,
            ..GitEvidence::default()
        }
    }

    fn context() -> Context {
        Context {
            terminals_known: true,
            sessions_known: true,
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
            vec![Blocker::TerminalLivenessUnknown, Blocker::SessionsUnknown]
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
                e.merge = Some(Merge {
                    ahead: 1,
                    head_in_default: false,
                });
                e.unpushed = Some(3);
            }),
            Blocker::UnpushedCommits,
        );
        only(git_with(&|e| e.merge = None), Blocker::UnknownBase);
        only(
            git_with(&|e| {
                e.merge = Some(Merge {
                    ahead: 1,
                    head_in_default: false,
                });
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
            assert!(holds(r"\\?\C:\W\A", "c:/w/a/b"));
            assert!(holds(r"\\server\share\w", r"\\?\UNC\server\share\W\a"));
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
