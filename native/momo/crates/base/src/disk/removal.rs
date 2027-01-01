//! The one way a workspace is removed (after Orca's workspace removal, `src/main/runtime/workspaces/removal/*` and
//! `src/main/workspaces/cleanup/workspace-cleanup-removal-step.ts` at d75eb51c, MIT; adapted). The automatic rules,
//! Run rules now, the person's Delete and Delete anyway, the orphan list and a failed open's discard all end here.
//! Nothing is saved: a removed workspace cannot be brought back (the owner's rule, 1 Dec 2026).
//!
//! It is strict, and lets git refuse what git refuses:
//! - The target is a registered linked worktree, by real path (`worktree::registered_linked`), and still the one the
//!   decision named: the same admin dir, HEAD, branch and branch tip (`Expect`). Anything else changed: kept.
//! - A worktree on a branch an earlier Momo saved work to, or one a saved record names, is never touched.
//! - Its work is read again right before (`work`): uncommitted and untracked files, files git is told not to check
//!   that differ, ignored files no other copy holds (regenerable ones included), commits no remote, tag or other
//!   branch holds, submodule checkouts, a half-done git operation, a lock. Without an approval all must be absent
//!   (except ignored files for `keepWhen: uncommitted`, and ignored output on a retired, landed worker);
//!   with one (Delete anyway) they must
//!   be exactly the approved set, file by file with its size, time and staged entry, commit by commit. Submodules, a
//!   half-done operation and a lock are never approvable. Anything that cannot be read: kept.
//! - The judging takes a while (ignored files are compared byte by byte), so what it judged is sealed: every file git
//!   would delete that is not committed (tracked changes, untracked files, ignored ones unless they do not count, files
//!   git is told not to check), each with its size and time, is read before the judging and again as the very last
//!   step before git, together with who it is (HEAD, branch, tip). Any difference keeps it: a file saved, an ignored
//!   file written or a commit made (detached HEAD included) while it was judged. What remains is git's own start-up,
//!   the shortest window a removal git performs allows. Git rechecks the same tracked/untracked policy itself.
//! - git removes it (`git worktree remove`, `--force` only for an exact approval), so git's own refusals stay: a dirty
//!   tree or submodules without force, a locked worktree always. No folder is renamed or walked here, and no ledger
//!   finishes anything later by name. A crash during git's own removal can leave a partly emptied worktree git still
//!   lists, never a folder deleted that git did not delete.
//! - A branch goes only when asked, only at the decided tip (`update-ref -d <ref> <tip>`), only when its work is still
//!   in the default branch at that tip, and never a base branch, the main checkout's own, the default branch or a saved
//!   one.

#[cfg(unix)]
pub mod orphan;

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::cleanup::{default_branch, merge_at, saved_branch};
use crate::git::read::blocking;
use crate::git::run::Git;
use crate::run::Runner;
use crate::server::{Call, Fault, Registry, Reply};

/// Branch names never deleted with a workspace, whatever proved them merged.
const BASE_NAMES: [&str; 5] = ["main", "master", "dev", "develop", "trunk"];
/// Commits listed in an answer, at most; more read as unknown.
const MAX_COMMITS: usize = 1_000;

fn keep(message: impl Into<String>) -> Fault {
    Fault::new("kept", message)
}

/// Who the workspace is, read in one go: what a decision carries and what a removal compares.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    /// Its real path, as git lists it.
    pub path: String,
    /// The main checkout of its repository.
    pub primary: String,
    /// Its own git dir (`<common>/worktrees/<name>`).
    pub admin: String,
    pub head: String,
    /// Its branch, none when detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The branch's tip when it was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip: Option<String>,
}

/// One file of the work a removal would lose, as the person saw it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    pub path: String,
    /// Bytes on disk; none when the file is gone (a deletion).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_ms: Option<u64>,
    /// A folder git lists as one entry (an untracked repository cloned inside: git does not look into it): every entry
    /// under it, its own `.git` included, by kind, size and time (`folder_digest`). A file edited in there changes it
    /// though the folder's own size and time stay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// What the index holds for it (`git ls-files --stage`: mode, blob and stage of each entry); none when it is not in
    /// the index. A staged draft changed with the file left alone (`git apply --cached`) changes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<String>,
}

/// Entries a folder's digest reads, at most; past that it reads as unreadable, which never matches.
const MAX_DIGESTED: usize = 200_000;

/// Every entry under `folder`, nested `.git` included, each as its relative path, kind, size and modification time to
/// the nanosecond, in path order, hashed (SHA-256). Links are read as links, never followed. A folder that cannot be
/// read whole gets a digest of its own each time, so no approval or seal ever matches it: the workspace is kept.
fn folder_digest(folder: &Path) -> String {
    use sha2::{Digest, Sha256};
    use std::time::UNIX_EPOCH;
    let unreadable = || {
        let mut nonce = [0u8; 16];
        let _ = crate::sys::random(&mut nonce);
        format!("unreadable:{}", crate::hex(&nonce))
    };
    let mut lines: Vec<String> = Vec::new();
    let mut stack = vec![(folder.to_owned(), String::new())];
    while let Some((dir, relative)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return unreadable();
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return unreadable();
            };
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                return unreadable();
            };
            let name = format!("{relative}{}", entry.file_name().to_string_lossy());
            let modified = meta
                .modified()
                .ok()
                .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |at| at.as_nanos());
            let kind = if meta.is_symlink() {
                let target = std::fs::read_link(entry.path()).unwrap_or_default();
                format!("link:{}", target.to_string_lossy())
            } else if meta.is_dir() {
                stack.push((entry.path(), format!("{name}/")));
                "dir".to_owned()
            } else {
                "file".to_owned()
            };
            lines.push(format!("{name}\0{kind}\0{}\0{modified}", meta.len()));
            if lines.len() > MAX_DIGESTED {
                return unreadable();
            }
        }
    }
    lines.sort();
    let mut hasher = Sha256::new();
    for line in &lines {
        hasher.update(line.as_bytes());
        hasher.update(b"\n");
    }
    crate::hex(&hasher.finalize())
}

/// The work a removal would lose, read now.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Work {
    /// Tracked changes, untracked files, and files git is told not to check that differ.
    pub dirty: Vec<Mark>,
    /// Ignored files no other copy holds.
    pub ignored: Vec<Mark>,
    /// Every ignored file was judged.
    pub ignored_complete: bool,
    /// Commits on HEAD no remote, tag or other branch holds.
    pub commits: Vec<String>,
    pub submodules: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    pub locked: bool,
}

/// What the person approved in Delete anyway: exactly this, nothing that appeared after.
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    #[serde(default)]
    pub dirty: Vec<Mark>,
    #[serde(default)]
    pub ignored: Vec<Mark>,
    #[serde(default)]
    pub commits: Vec<String>,
}

/// One removal.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    /// What the decision read; the removal compares the workspace against it.
    pub expect: Identity,
    /// Delete its branch with it (the rules proved it merged); still only at `expect.tip` and only if still merged.
    #[serde(default)]
    pub delete_branch: bool,
    /// The person set `keepWhen: uncommitted`: ignored files do not keep it (no approval needed for them).
    #[serde(default)]
    pub ignored_ok: bool,
    /// Delete anyway: the exact work approved. None: nothing may be lost.
    #[serde(default)]
    pub approved: Option<Approval>,
    /// Where the saved records of an earlier Momo live (`<dir>/saved.json`); a record naming this path keeps it.
    #[serde(default)]
    pub saved_dir: Option<String>,
    /// The maker's token the rules judged it by (`provenance.rs`): its git dir must still hold it.
    #[serde(default)]
    pub maker_token: Option<String>,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Removed {
    pub path: String,
    /// The main checkout of its repository.
    #[serde(skip)]
    pub primary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub branch_deleted: bool,
}

async fn oid(git: &Git, cwd: &str, reference: &str) -> Result<Option<String>, Fault> {
    let verify = format!("{reference}^{{commit}}");
    let output = git
        .raw(cwd, &["rev-parse", "--verify", "--quiet", &verify])
        .await?;
    let text = output.text();
    Ok((output.code == 0 && !text.trim().is_empty()).then(|| text.trim().to_owned()))
}

fn real(path: &str) -> String {
    crate::fs::disk::spelled(&std::fs::canonicalize(path).unwrap_or_else(|_| path.into()))
}

/// The workspace at `path`, refused unless it is a registered linked worktree.
pub async fn identity(git: &Git, path: &str) -> Result<Identity, Fault> {
    let (primary, own) = crate::git::worktree::registered_linked(git, path).await?;
    let admin = git
        .text(path, &["rev-parse", "--absolute-git-dir"])
        .await?
        .trim()
        .to_owned();
    let head = oid(git, path, "HEAD")
        .await?
        .ok_or_else(|| keep(format!("{path} has no HEAD commit")))?;
    let symbolic = git
        .raw(path, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .await?;
    let branch = (symbolic.code == 0)
        .then(|| symbolic.text().trim().to_owned())
        .filter(|branch| !branch.is_empty());
    let tip = match &branch {
        Some(branch) => oid(git, path, &format!("refs/heads/{branch}")).await?,
        None => None,
    };
    let (own, admin, primary) =
        blocking(move || (real(&own), real(&admin), real(&primary))).await?;
    Ok(Identity {
        path: own,
        primary,
        admin,
        head,
        branch,
        tip,
    })
}

/// What the index of the worktree at `path` holds, by file: `<mode> <blob> <stage>` of each entry (a conflict has
/// several). Anything that cannot be read whole keeps the workspace.
async fn staged(git: &Git, path: &str) -> Result<std::collections::HashMap<String, String>, Fault> {
    let listed = git
        .capped(path, &["ls-files", "--stage", "-z"], 64 * 1024 * 1024)
        .await?;
    if listed.code != 0 || listed.truncated {
        return Err(keep(format!("the index of {path} could not be read whole")));
    }
    let mut entries: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for entry in listed.text().split_terminator('\0') {
        let Some((info, file)) = entry.split_once('\t') else {
            continue;
        };
        entries
            .entry(file.to_owned())
            .and_modify(|held| {
                held.push(';');
                held.push_str(info);
            })
            .or_insert_with(|| info.to_owned());
    }
    Ok(entries)
}

fn mark(root: &Path, path: &str, staged: &std::collections::HashMap<String, String>) -> Mark {
    let at = root.join(path);
    let meta = std::fs::symlink_metadata(&at).ok();
    let digest = meta
        .as_ref()
        .filter(|meta| meta.is_dir())
        .map(|_| folder_digest(&at));
    Mark {
        path: path.to_owned(),
        size: meta.as_ref().map(std::fs::Metadata::len),
        modified_ms: meta
            .and_then(|meta| meta.modified().ok())
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|at| u64::try_from(at.as_millis()).unwrap_or(u64::MAX)),
        digest,
        staged: staged.get(path).cloned(),
    }
}

/// The paths `git status --porcelain=v1 -z` names (a rename's both sides).
fn status_paths(listed: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut fields = listed.split_terminator('\0');
    while let Some(entry) = fields.next() {
        if entry.len() < 4 {
            continue;
        }
        let (code, path) = entry.split_at(3);
        paths.push(path.to_owned());
        if (code.starts_with('R') || code.starts_with('C'))
            && let Some(from) = fields.next()
        {
            paths.push(from.to_owned());
        }
    }
    paths
}

/// A landed worker may discard ignored build output. Untracked files
/// always count, including in the final seal and Git's own removal check.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Protect {
    All,
    /// The same strict output inspection as a worker, without requiring
    /// an agent branch. A directory name alone never proves it disposable.
    Automatic {
        cutoff: u64,
    },
    /// Worktree retirement permits only verified build output. An explicit
    /// worker exit has its own activity receipt, the retry has an idle cutoff.
    Worker {
        cutoff: u64,
    },
}

/// The work a removal of the worktree at `identity` would lose, read now. `keep_branch`: the branch stays, so its
/// commits are not lost with the folder.
pub async fn work(git: &Git, identity: &Identity, keep_branch: bool) -> Result<Work, Fault> {
    inspect(git, identity, keep_branch, Protect::All).await
}

/// Whether git lists the worktree at `path` as locked, whatever name the caller has for the folder.
async fn locked(git: &Git, repo: &str, path: &str) -> Result<bool, Fault> {
    let listing = git
        .text(repo, &["worktree", "list", "--porcelain", "-z"])
        .await?;
    let path = real(path);
    Ok(super::cleanup::locked_paths(&listing)
        .iter()
        .any(|listed| real(listed) == path))
}

async fn inspect(
    git: &Git,
    identity: &Identity,
    keep_branch: bool,
    protect: Protect,
) -> Result<Work, Fault> {
    let path = identity.path.as_str();
    let status = git
        .capped(
            path,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
            64 * 1024 * 1024,
        )
        .await?;
    if status.code != 0 || status.truncated {
        return Err(keep(format!(
            "git status of {path} could not be read whole"
        )));
    }
    let mut dirty: BTreeSet<String> = status_paths(&status.text()).into_iter().collect();
    dirty.extend(crate::git::worktree::hidden_changes(git, path).await?);
    let local = match protect {
        Protect::All => super::local_files::unsaved(git, path, &identity.primary).await?,
        // judge_worker verifies every ignored entry under the removal claim.
        Protect::Worker { .. } | Protect::Automatic { .. } => super::local_files::LocalFiles {
            paths: Vec::new(),
            complete: true,
        },
    };
    let submodules = crate::git::worktree::holds_submodules(git, path).await?;
    let operation = super::facts::in_progress(git, path)
        .await?
        .map(str::to_owned);
    let locked = locked(git, &identity.primary, path).await?;
    // Commits HEAD has that nothing else keeps once the folder (and, when it goes, the branch) is gone.
    let mut args = vec!["rev-list", "HEAD", "--not", "--remotes", "--tags"];
    let exclude;
    if let (Some(branch), false) = (&identity.branch, keep_branch) {
        // `--exclude` before `--branches` matches the name under `refs/heads/`, never the full ref.
        exclude = format!("--exclude={branch}");
        args.push(&exclude);
    }
    args.push("--branches");
    let commits: Vec<String> = git
        .text(path, &args)
        .await?
        .lines()
        .map(str::to_owned)
        .collect();
    if commits.len() > MAX_COMMITS {
        return Err(keep(format!(
            "{path} holds more commits of its own than can be listed"
        )));
    }
    let index = staged(git, path).await?;
    let root = Path::new(path).to_owned();
    let ignored_paths = local.paths.clone();
    let (dirty, ignored) = blocking(move || {
        let dirty: Vec<Mark> = dirty.iter().map(|file| mark(&root, file, &index)).collect();
        let ignored: Vec<Mark> = ignored_paths
            .iter()
            .map(|file| mark(&root, file, &index))
            .collect();
        (dirty, ignored)
    })
    .await?;
    Ok(Work {
        dirty,
        ignored,
        ignored_complete: local.complete,
        commits,
        submodules,
        operation,
        locked,
    })
}

/// The seal of a removal: every file git would delete with the folder that no commit holds (tracked changes, untracked
/// files, non-cache ignored files when they count, files git is told not to check), each with its size, time and what
/// the index holds for it, sorted. Regenerable build and dependency caches are skipped so large `node_modules/` or
/// `target/` trees never stall or overflow `seal`. Anything that cannot be read whole keeps it.
async fn seal(
    git: &Git,
    path: &str,
    with_ignored: bool,
    protect: Protect,
) -> Result<Vec<Mark>, Fault> {
    let args = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=none",
        "--ignored=no",
    ];
    let status = git.capped(path, &args, 64 * 1024 * 1024).await?;
    if status.code != 0 || status.truncated {
        return Err(keep(format!(
            "git status of {path} could not be read whole"
        )));
    }
    let tags = git
        .capped(path, &["ls-files", "-v", "-z"], 64 * 1024 * 1024)
        .await?;
    if tags.code != 0 || tags.truncated {
        return Err(keep(format!("the index of {path} could not be read whole")));
    }
    let mut files: BTreeSet<String> = status_paths(&status.text()).into_iter().collect();
    if with_ignored && protect == Protect::All {
        let Some(ignored) = super::local_files::list_non_cache_ignored(git, path).await? else {
            return Err(keep(format!(
                "ignored files of {path} could not be read whole"
            )));
        };
        files.extend(ignored);
    }
    files.extend(
        tags.text()
            .split_terminator('\0')
            .filter_map(|entry| entry.split_once(' '))
            .filter(|(tag, _)| {
                let tag = tag.chars().next().unwrap_or('H');
                tag.is_ascii_lowercase() || tag == 'S'
            })
            .map(|(_, file)| file.to_owned()),
    );
    let index = staged(git, path).await?;
    let root = Path::new(path).to_owned();
    blocking(move || {
        files
            .iter()
            .map(|file| mark(&root, file, &index))
            .collect::<Vec<Mark>>()
    })
    .await
}

/// Tests stand in for another program writing into the workspace after it was judged and before it goes.
#[cfg(test)]
type Write = Box<dyn FnOnce() + Send>;

#[cfg(test)]
type Writes = std::sync::Mutex<Vec<(String, Write)>>;

#[cfg(test)]
static AFTER_JUDGING: Writes = Writes::new(Vec::new());

#[cfg(test)]
static AFTER_SEAL: Writes = Writes::new(Vec::new());

#[cfg(test)]
use crate::relock::Relock;

#[cfg(test)]
fn apply_writes(writes: &Writes, path: &str) {
    let due: Vec<Write> = {
        let mut hooks = writes.relock();
        let (due, rest) = std::mem::take(&mut *hooks)
            .into_iter()
            .partition::<Vec<_>, _>(|(at, _)| at == path);
        *hooks = rest;
        due.into_iter().map(|(_, hook)| hook).collect()
    };
    for hook in due {
        hook();
    }
}

fn sorted<T: Ord + Clone>(items: &[T]) -> Vec<T> {
    let mut items = items.to_vec();
    items.sort();
    items
}

/// Whether a saved record of an earlier Momo names `path` (`<dir>/saved.json`). A file that cannot be read keeps it.
pub fn saved_record(dir: &str, path: &str) -> Result<bool, Fault> {
    let file = Path::new(dir).join("saved.json");
    let records = super::saved_records::records(&file).map_err(|error| {
        keep(format!(
            "the saved records could not be read: {}",
            error.message
        ))
    })?;
    Ok(records.iter().any(|record| {
        record["path"]
            .as_str()
            .is_some_and(|recorded| recorded == path || real(recorded) == path)
    }))
}

/// A saved checkout can outlive both its working folder and its original branch.
pub fn saved_branches(dir: &Path) -> Result<BTreeSet<String>, Fault> {
    let mut branches = BTreeSet::new();
    for record in super::saved_records::records(&dir.join("saved.json"))? {
        for field in ["branch", "savedBranch"] {
            if let Some(name) = record[field].as_str() {
                branches.insert(name.strip_prefix("refs/heads/").unwrap_or(name).to_owned());
            }
        }
    }
    Ok(branches)
}

/// Whether `branch` may go with its workspace at `tip`: no base, default, main-checkout or saved branch, and its work
/// is still in the default branch at that tip.
async fn branch_may_go(git: &Git, primary: &str, branch: &str, tip: &str) -> Result<bool, Fault> {
    if BASE_NAMES.contains(&branch) || saved_branch(branch) {
        return Ok(false);
    }
    let main_head = git
        .raw(primary, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .await?;
    if main_head.code == 0 && main_head.text().trim() == branch {
        return Ok(false);
    }
    // The whole name: `release/stable` is the default branch, a branch named `stable` is not.
    if default_branch(git, primary).await?.is(branch) {
        return Ok(false);
    }
    Ok(merge_at(git, primary, Some(branch), primary, tip)
        .await?
        .is_some_and(|merge| {
            merge.merged() || (crate::git::agent_branch(branch) && merge.unchanged())
        }))
}

/// Whether a branch other than `branch`, a tag or a remote holds `commit` (in `cwd`'s repository): deleting `branch`
/// then loses no commit.
pub async fn held_elsewhere(
    git: &Git,
    cwd: &str,
    branch: &str,
    commit: &str,
) -> Result<bool, Fault> {
    let exclude = format!("--exclude={branch}");
    let args = [
        "rev-list",
        "-n",
        "1",
        commit,
        "--not",
        "--remotes",
        "--tags",
        &exclude,
        "--branches",
    ];
    Ok(git.text(cwd, &args).await?.trim().is_empty())
}

/// The caller's last word, asked once, after every check and right before git deletes the folder: false keeps it. A
/// retiring worker's removal gives way there to someone opening its session.
pub type Go<'a> = &'a (dyn Fn() -> bool + Sync);

/// Removes one workspace; see the module's documentation.
pub async fn remove_workspace(git: &Git, request: &Request) -> Result<Removed, Fault> {
    remove(git, request, Protect::All, &|| true).await
}

pub(super) async fn remove(
    git: &Git,
    request: &Request,
    protect: Protect,
    go: Go<'_>,
) -> Result<Removed, Fault> {
    let expect = &request.expect;
    let now = identity(git, &expect.path).await?;
    if now != *expect {
        return Err(keep(format!(
            "{} changed since it was judged (its folder, git dir, HEAD or branch moved)",
            expect.path
        )));
    }
    if let Some(branch) = &now.branch
        && saved_branch(branch)
    {
        return Err(keep(format!(
            "{} is on {branch}, which an earlier Momo saved work to",
            now.path
        )));
    }
    if let Some(token) = &request.maker_token {
        let held = std::fs::read_to_string(Path::new(&now.admin).join("momo-provenance")).ok();
        if held.as_deref().map(str::trim) != Some(token.as_str()) {
            return Err(keep(format!(
                "{} is not the worktree its maker made (a new one at the same path)",
                now.path
            )));
        }
    }
    if let Some(dir) = request.saved_dir.clone() {
        let path = now.path.clone();
        if blocking(move || saved_record(&dir, &path)).await?? {
            return Err(keep(format!(
                "{} is a worktree an earlier Momo saved",
                now.path
            )));
        }
    }
    // The branch goes only when asked and it may (`branch_may_go`); then the commits only it holds are work the removal
    // loses, and they are judged with the rest. A branch that stays keeps its commits.
    let branch_goes = match (request.delete_branch, &now.branch, &now.tip) {
        (true, Some(branch), Some(tip)) => branch_may_go(git, &now.primary, branch, tip).await?,
        _ => false,
    };
    let keep_branch = !branch_goes;
    let with_ignored = !request.ignored_ok || request.approved.is_some();
    let sealed = seal(git, &now.path, with_ignored, protect).await?;
    let work = inspect(git, &now, keep_branch, protect).await?;
    if work.submodules {
        return Err(keep(format!("{} holds submodule checkouts", now.path)));
    }
    if let Some(operation) = &work.operation {
        return Err(keep(format!(
            "a git {operation} is half done in {}",
            now.path
        )));
    }
    if work.locked {
        return Err(keep(format!("git lists {} as locked", now.path)));
    }
    let force = match &request.approved {
        None => {
            if !work.dirty.is_empty() {
                return Err(keep(format!(
                    "{} has uncommitted or unchecked changes",
                    now.path
                )));
            }
            if !request.ignored_ok && (!work.ignored.is_empty() || !work.ignored_complete) {
                return Err(keep(format!(
                    "{} holds ignored files no other copy has",
                    now.path
                )));
            }
            if !work.commits.is_empty() {
                let merged = merge_at(
                    git,
                    &now.path,
                    now.branch.as_deref(),
                    &now.primary,
                    &now.head,
                )
                .await?
                .is_some_and(|merge| merge.head_in_default);
                if !merged {
                    return Err(keep(format!(
                        "{} holds commits nothing else keeps",
                        now.path
                    )));
                }
            }
            false
        }
        Some(approved) => {
            if !work.ignored_complete {
                return Err(keep(format!(
                    "not every ignored file in {} could be checked",
                    now.path
                )));
            }
            if sorted(&work.dirty) != sorted(&approved.dirty)
                || sorted(&work.ignored) != sorted(&approved.ignored)
                || sorted(&work.commits) != sorted(&approved.commits)
            {
                return Err(Fault::new(
                    "approval_changed",
                    format!("the work in {} changed since it was approved", now.path),
                ));
            }
            true
        }
    };
    #[cfg(unix)]
    let links = match protect {
        Protect::All => None,
        Protect::Worker { cutoff } | Protect::Automatic { cutoff } => {
            let Some(links) = orphan::tracked_links(git, &now, cutoff).await? else {
                return Err(keep("Unverified checkout links"));
            };
            Some(links)
        }
    };
    let outputs = if let Protect::Worker { cutoff } | Protect::Automatic { cutoff } = protect {
        let Some(outputs) =
            super::facts::judge_worker(git, &now.primary, &now.path, cutoff).await?
        else {
            return Err(keep("Checkout still in use or holding local files"));
        };
        Some(outputs)
    } else {
        None
    };
    #[cfg(test)]
    apply_writes(&AFTER_JUDGING, &now.path);
    if matches!(protect, Protect::Worker { .. }) {
        let Some(branch) = now.branch.as_deref() else {
            return Err(keep("Detached worker"));
        };
        if !crate::git::branches::worker_integrated(git, &now.primary, branch, &now.head).await? {
            return Err(keep("Worker commits have not landed"));
        }
    }
    // Who it is and what it holds are still what was judged.
    if identity(git, &now.path).await? != now {
        return Err(keep(format!(
            "{} changed while it was judged (a commit, or its branch moved)",
            now.path
        )));
    }
    if seal(git, &now.path, with_ignored, protect).await? != sealed {
        return Err(keep(format!(
            "files in {} changed while it was judged",
            now.path
        )));
    }
    // The seal cannot see writes inside ignored directories. Inspect them
    // after the Git checks and keep their locks through git_remove.
    let _outputs = if let Some(outputs) = outputs {
        #[cfg(test)]
        apply_writes(&AFTER_SEAL, &now.path);
        let Some(outputs) = outputs.recheck(git.scope()).await? else {
            return Err(keep("Build output changed during inspection"));
        };
        let Some(ignored) = super::local_files::ignored_entries(git, &now.path).await? else {
            return Err(keep("Unable to verify ignored files"));
        };
        #[cfg(unix)]
        if let Some(links) = links
            && !links.unchanged().await?
        {
            return Err(keep("Checkout links changed during inspection"));
        }
        if !outputs.matches(ignored) || !super::facts::worker_idle(&now.path, git.scope()).await? {
            return Err(keep("Files or processes changed"));
        }
        Some(outputs)
    } else {
        None
    };
    if !go() {
        return Err(keep(format!("{} is wanted again", now.path)));
    }
    let flags: &[&str] = if force { &["--force"] } else { &[] };
    // Keep Git's last check even if the repository hides untracked files.
    let env: &[(&str, &str)] = &[
        ("GIT_CONFIG_COUNT", "2"),
        ("GIT_CONFIG_KEY_0", "status.showUntrackedFiles"),
        ("GIT_CONFIG_VALUE_0", "all"),
        // Git for Windows must also reach deep ignored output while unlinking the tree.
        ("GIT_CONFIG_KEY_1", "core.longpaths"),
        ("GIT_CONFIG_VALUE_1", "true"),
    ];
    let output = crate::git::worktree::git_remove(
        git,
        &now.primary,
        flags,
        &now.path,
        crate::run::Opts {
            env,
            timeout_ms: Some(10 * 60_000),
            ..crate::run::Opts::default()
        },
    )
    .await?;
    if output.code != 0 {
        return Err(keep(format!(
            "git refused to remove {}: {}",
            now.path,
            output.stderr.trim()
        )));
    }
    let mut branch_deleted = false;
    if let (true, Some(branch), Some(tip)) = (branch_goes, &now.branch, &now.tip)
        && branch_may_go(git, &now.primary, branch, tip).await?
    {
        branch_deleted = crate::git::branches::delete_at(
            git,
            &now.primary,
            &format!("refs/heads/{branch}"),
            tip,
        )
        .await?
            == crate::git::branches::Removal::Removed;
    }
    Ok(Removed {
        path: now.path,
        primary: now.primary,
        branch: now.branch,
        branch_deleted,
    })
}

/// The repository's own git dir (`--git-common-dir`, real), shared by its main checkout and every linked worktree;
/// none when `cwd` is no checkout.
pub async fn common_dir(git: &Git, cwd: &str) -> Result<Option<String>, Fault> {
    let output = git
        .raw(
            cwd,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await?;
    let text = output.text();
    let dir = text.trim().to_owned();
    if output.code != 0 || dir.is_empty() {
        return Ok(None);
    }
    Ok(Some(blocking(move || real(&dir)).await?))
}

/// What a removal judged elsewhere expects to find at the path: the worktree of the repository at `repo`, and, when
/// named, still on `branch` with HEAD at that branch's tip `tip`.
pub struct Expected<'a> {
    pub repo: &'a str,
    pub on: Option<(&'a str, &'a str)>,
}

/// A removal with nothing to lose and the branch kept, judged and done in one request (the orphan list, a session's
/// safe removal, a failed open's discard): `remove_workspace` without an approval, the identity read right before and
/// checked against what the caller judged (`expected`): a path another clone's worktree now takes, or one that moved
/// to another branch or tip, is not the one judged and stays. None when it was kept (anything it would lose, a saved
/// branch or record, not a registered linked worktree, or not the one expected).
pub async fn remove_clean(
    git: &Git,
    path: &str,
    expected: &Expected<'_>,
    saved_dir: Option<&str>,
) -> Result<Option<Removed>, Fault> {
    remove_linked(git, path, expected, saved_dir, Protect::All, &|| true).await
}

/// Repeat the host's root check before touching a worker. The host checks
/// other users, item bindings and folder identity under its claim.
pub async fn remove_worker_orphan(
    git: &Git,
    home: &Path,
    path: &str,
    expected: &Expected<'_>,
    saved_dir: &str,
    cutoff: u64,
    go: Go<'_>,
) -> Result<Option<Removed>, Fault> {
    if !expected
        .on
        .is_some_and(|(name, _)| name.starts_with("momo/agent/"))
        || crate::git::worktree::managed_worker(home, expected.repo, Path::new(path)).is_none()
    {
        return Ok(None);
    }
    remove_linked(
        git,
        path,
        expected,
        Some(saved_dir),
        Protect::Worker { cutoff },
        go,
    )
    .await
}

pub(crate) async fn remove_linked(
    git: &Git,
    path: &str,
    expected: &Expected<'_>,
    saved_dir: Option<&str>,
    protect: Protect,
    go: Go<'_>,
) -> Result<Option<Removed>, Fault> {
    let expect = match identity(git, path).await {
        Ok(expect) => expect,
        Err(fault) if fault.code == "not_a_worktree" || fault.code == "kept" => return Ok(None),
        Err(fault) => return Err(fault),
    };
    let (theirs, ours) = (
        common_dir(git, expected.repo).await?,
        common_dir(git, &expect.primary).await?,
    );
    if theirs.is_none() || theirs != ours {
        return Ok(None);
    }
    if let Some((branch, tip)) = expected.on
        && (expect.branch.as_deref() != Some(branch)
            || expect.tip.as_deref() != Some(tip)
            || expect.head != tip)
    {
        return Ok(None);
    }
    let request = Request {
        expect,
        delete_branch: false,
        ignored_ok: false,
        approved: None,
        saved_dir: saved_dir.map(str::to_owned),
        maker_token: None,
    };
    match remove(git, &request, protect, go).await {
        Ok(removed) => Ok(Some(removed)),
        Err(fault) if fault.code == "kept" || fault.code == "not_a_worktree" => Ok(None),
        Err(fault) => Err(fault),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveParams {
    git: Runner,
    #[serde(flatten)]
    request: Request,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadParams {
    git: Runner,
    path: String,
    #[serde(default)]
    keep_branch: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Read {
    identity: Identity,
    work: Work,
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("disk.removeWorkspace", |call| Box::pin(remove_call(call)));
    registry.add("disk.removalWork", |call| Box::pin(read_call(call)));
}

async fn remove_call(call: Call) -> Result<Reply, Fault> {
    let params: RemoveParams = call.params()?;
    let git = Git::new(params.git, call.scope.clone());
    Reply::json(&remove_workspace(&git, &params.request).await?)
}

/// What a Delete anyway would approve: who it is and its work, read now (`keepBranch`: the branch stays).
async fn read_call(call: Call) -> Result<Reply, Fault> {
    let params: ReadParams = call.params()?;
    let git = Git::new(params.git, call.scope.clone());
    let identity = identity(&git, &params.path).await?;
    let work = work(&git, &identity, params.keep_branch).await?;
    Reply::json(&Read { identity, work })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::git::run::test_support::git;
    use std::path::PathBuf;
    use std::process::Command;

    pub fn run(dir: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for name in crate::run::GIT_SELECTOR_VARS {
            command.env_remove(name);
        }
        let output = command
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// The real path, without Windows' verbatim-path prefix, which git refuses.
    pub fn real(path: &Path) -> PathBuf {
        let real = path.canonicalize().unwrap();
        let text = real.to_string_lossy();
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned())
    }

    /// A repository with a commit on `main` and a linked worktree on `branch` at `<root>/<name>`.
    pub fn repo_with(root: &Path, name: &str, branch: &str) -> (PathBuf, PathBuf) {
        let repo = root.join("repo");
        if !repo.exists() {
            std::fs::create_dir_all(&repo).unwrap();
            run(&repo, &["init", "-q", "-b", "main"]);
            run(&repo, &["config", "core.autocrlf", "false"]);
            run(&repo, &["config", "protocol.file.allow", "always"]);
            std::fs::write(repo.join("a.txt"), "a\n").unwrap();
            std::fs::write(repo.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
            run(&repo, &["add", "."]);
            run(&repo, &["commit", "-q", "-m", "base"]);
        }
        let path = root.join(name);
        run(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().unwrap(),
                "main",
            ],
        );
        (real(&repo), real(&path))
    }

    fn temp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("momo-removal-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        real(&root)
    }

    fn s(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    fn commit(dir: &Path, file: &str, text: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        run(dir, &["add", file]);
        run(dir, &["commit", "-q", "-m", file]);
    }

    fn listed(repo: &Path) -> String {
        run(repo, &["worktree", "list", "--porcelain"])
    }

    fn request(expect: Identity, delete_branch: bool) -> Request {
        Request {
            expect,
            delete_branch,
            ignored_ok: false,
            approved: None,
            saved_dir: None,
            maker_token: None,
        }
    }

    fn kept(result: Result<Removed, Fault>) -> String {
        match result {
            Ok(removed) => panic!("removed {removed:?}"),
            Err(fault) => fault.message,
        }
    }

    #[tokio::test]
    async fn fast_forwarded_agent_branches_go_but_an_unmerged_agent_tip_stays() {
        let root = temp("agent-ancestry");
        let (repo, landed) = repo_with(&root, "landed", "momo/agent/landed");
        commit(&landed, "done.txt", "done\n");
        run(&repo, &["merge", "--ff-only", "momo/agent/landed"]);
        let id = identity(&git(), &s(&landed)).await.unwrap();
        assert!(
            remove_workspace(&git(), &request(id, true))
                .await
                .unwrap()
                .branch_deleted
        );
        let (_, pending) = repo_with(&root, "pending", "omp/agent/pending");
        commit(&pending, "work.txt", "pending\n");
        let id = identity(&git(), &s(&pending)).await.unwrap();
        assert!(
            !remove_workspace(&git(), &request(id, true))
                .await
                .unwrap()
                .branch_deleted
        );
        assert_eq!(
            run(&repo, &["log", "-1", "--format=%s", "omp/agent/pending"]).trim(),
            "work.txt"
        );
        let (_, shared) = repo_with(&root, "shared", "momo/agent/shared");
        let second = root.join("still-in-use");
        run(
            &repo,
            &[
                "worktree",
                "add",
                "--force",
                &s(&second),
                "momo/agent/shared",
            ],
        );
        let id = identity(&git(), &s(&shared)).await.unwrap();
        assert!(
            !remove_workspace(&git(), &request(id, true))
                .await
                .unwrap()
                .branch_deleted
        );
        assert_eq!(
            run(&second, &["rev-parse", "HEAD"]),
            run(&repo, &["rev-parse", "HEAD"])
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn removes_a_merged_workspace_and_its_branch_at_the_decided_tip_and_keeps_an_unmerged_branch()
     {
        let root = temp("merged");
        let (repo, merged) = repo_with(&root, "merged", "done");
        commit(&merged, "done.txt", "done\n");
        run(&repo, &["merge", "-q", "--ff-only", "done"]);
        let id = identity(&git(), &s(&merged)).await.unwrap();
        let removed = remove_workspace(&git(), &request(id, true)).await.unwrap();
        // Fast-forwarded: in the default branch by ancestry with nothing ahead, so Orca's rule calls it unchanged, and
        // the branch is not "merged": it stays.
        assert!(!removed.branch_deleted);
        assert!(!merged.exists());
        assert!(!listed(&repo).contains(&s(&merged)));

        let (_, squashed) = repo_with(&root, "squashed", "squashed");
        commit(&squashed, "s.txt", "s\n");
        run(&repo, &["merge", "-q", "--squash", "squashed"]);
        run(&repo, &["commit", "-q", "-m", "squash"]);
        let id = identity(&git(), &s(&squashed)).await.unwrap();
        let removed = remove_workspace(&git(), &request(id, true)).await.unwrap();
        assert!(
            removed.branch_deleted,
            "squash-merged work is in the default branch by content"
        );
        assert!(
            run(&repo, &["branch", "--list", "squashed"])
                .trim()
                .is_empty()
        );

        let (_, own) = repo_with(&root, "own", "own");
        commit(&own, "o.txt", "o\n");
        let id = identity(&git(), &s(&own)).await.unwrap();
        // Its own commit is only on its branch: deleting the folder keeps the branch, so nothing is lost.
        let removed = remove_workspace(&git(), &request(id, true)).await.unwrap();
        assert!(!removed.branch_deleted);
        assert_eq!(
            run(&repo, &["log", "-1", "--format=%s", "own"]).trim(),
            "o.txt"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn keeps_a_workspace_whose_head_or_branch_moved_since_the_decision() {
        let root = temp("moved");
        let (_, wt) = repo_with(&root, "wt", "moving");
        let id = identity(&git(), &s(&wt)).await.unwrap();
        commit(&wt, "later.txt", "written after the decision\n");
        let message = kept(remove_workspace(&git(), &request(id, true)).await);
        assert!(message.contains("changed since it was judged"), "{message}");
        assert!(wt.join("later.txt").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn refuses_a_main_checkout_a_folder_git_does_not_list_and_a_path_that_names_another_checkout()
     {
        let root = temp("registered");
        let (repo, wt) = repo_with(&root, "wt", "feature");
        assert!(identity(&git(), &s(&repo)).await.is_err());
        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert!(identity(&git(), &s(&plain)).await.is_err());
        // A decision about one worktree never removes another: the identity names it.
        let (_, other) = repo_with(&root, "other", "other");
        let mut id = identity(&git(), &s(&wt)).await.unwrap();
        id.path = s(&other);
        assert!(remove_workspace(&git(), &request(id, false)).await.is_err());
        assert!(other.exists() && wt.exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn keeps_unique_ignored_files_and_hidden_edits_while_allowing_build_caches() {
        let root = temp("ignored");
        let (repo, env) = repo_with(&root, "env", "env");
        std::fs::write(env.join(".env"), "TOKEN=only-here\n").unwrap();
        let id = identity(&git(), &s(&env)).await.unwrap();
        kept(remove_workspace(&git(), &request(id, false)).await);
        assert!(env.join(".env").exists());

        // A unique user ignored file alongside build caches still protects the worktree.
        let (_, mixed) = repo_with(&root, "mixed", "mixed");
        std::fs::write(mixed.join(".env"), "SECRET=keep-me\n").unwrap();
        std::fs::create_dir_all(mixed.join("node_modules/left-pad")).unwrap();
        std::fs::write(
            mixed.join("node_modules/left-pad/index.js"),
            "module.exports = 1;\n",
        )
        .unwrap();
        let id = identity(&git(), &s(&mixed)).await.unwrap();
        kept(remove_workspace(&git(), &request(id, false)).await);
        assert!(mixed.join(".env").exists());

        // Regenerable build/dependency caches alone do not block even a strict safe removal.
        run(&repo, &["checkout", "-q", "main"]);
        std::fs::write(
            repo.join(".gitignore"),
            ".env\nnode_modules/\ntarget/\n.cache/\nout/\ndist/\n.vite/\n__pycache__/\n.pytest_cache/\n*.tsbuildinfo\n",
        )
        .unwrap();
        run(&repo, &["add", ".gitignore"]);
        run(&repo, &["commit", "-q", "-m", "ignore caches"]);
        let (_, caches) = repo_with(&root, "caches", "caches");
        commit(&caches, "feature.txt", "done\n");
        run(
            &repo,
            &["merge", "-q", "--no-ff", "-m", "merge caches", "caches"],
        );
        for rel in [
            "node_modules/left-pad/index.js",
            "target/debug/bin",
            "native/momo/target/debug/momo-core",
            ".cache/data.bin",
            "out/main/index.js",
            "dist/bundle.js",
            ".vite/deps/chunk.js",
            "__pycache__/mod.cpython-312.pyc",
            ".pytest_cache/README.md",
            "tsconfig.tsbuildinfo",
        ] {
            let full = caches.join(rel);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, "generated\n").unwrap();
        }
        let safe = crate::git::branches::remove_safe(
            &git(),
            &crate::git::branches::WorktreeRef {
                path: s(&caches),
                branch: "caches".into(),
                base_cwd: s(&repo),
            },
            false,
            None,
        )
        .await
        .unwrap()
        .expect("clean merged worktree with only build caches should be removed");
        assert_eq!(safe.removal, crate::git::branches::Removal::Removed);
        assert!(!caches.exists());
        assert!(
            run(&repo, &["branch", "--list", "caches"])
                .trim()
                .is_empty()
        );

        // A tracked file git is told not to check (`assume-unchanged`), edited: git status says nothing.
        let (_, hidden) = repo_with(&root, "hidden", "hidden");
        run(&hidden, &["update-index", "--assume-unchanged", "a.txt"]);
        std::fs::write(hidden.join("a.txt"), "my local settings\n").unwrap();
        let id = identity(&git(), &s(&hidden)).await.unwrap();
        kept(remove_workspace(&git(), &request(id, false)).await);
        assert_eq!(
            std::fs::read_to_string(hidden.join("a.txt")).unwrap(),
            "my local settings\n"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn never_removes_a_workspace_with_submodules_even_with_an_approval() {
        let root = temp("submodule");
        let lib = root.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        run(&lib, &["init", "-q", "-b", "main"]);
        commit(&lib, "lib.txt", "lib\n");
        let (repo, wt) = repo_with(&root, "wt", "with-sub");
        run(
            &wt,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                lib.to_str().unwrap(),
                "lib",
            ],
        );
        run(&wt, &["commit", "-q", "-m", "submodule"]);
        std::fs::write(wt.join("lib/.env"), "ONLY=in-the-submodule\n").unwrap();
        let id = identity(&git(), &s(&wt)).await.unwrap();
        kept(remove_workspace(&git(), &request(id.clone(), false)).await);
        let mut forced = request(id, false);
        forced.approved = Some(Approval::default());
        kept(remove_workspace(&git(), &forced).await);
        assert!(wt.join("lib/.env").exists());
        assert!(listed(&repo).contains("with-sub"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn delete_anyway_removes_exactly_what_was_approved_and_nothing_that_appeared_after() {
        let root = temp("approval");
        let (_, wt) = repo_with(&root, "wt", "dirty");
        std::fs::write(wt.join("draft.md"), "draft\n").unwrap();
        let id = identity(&git(), &s(&wt)).await.unwrap();
        let seen = work(&git(), &id, true).await.unwrap();
        assert_eq!(seen.dirty.len(), 1);
        // A second file saved after the dialog listed the work: the approval no longer covers it.
        std::fs::write(wt.join("late.md"), "late\n").unwrap();
        let mut forced = request(id.clone(), false);
        forced.approved = Some(Approval {
            dirty: seen.dirty.clone(),
            ignored: seen.ignored.clone(),
            commits: seen.commits.clone(),
        });
        let fault = remove_workspace(&git(), &forced).await.unwrap_err();
        assert_eq!(fault.code, "approval_changed");
        assert!(wt.join("late.md").exists());
        // Approving what is there now removes it, forced.
        let now = work(&git(), &id, true).await.unwrap();
        forced.approved = Some(Approval {
            dirty: now.dirty,
            ignored: now.ignored,
            commits: now.commits,
        });
        remove_workspace(&git(), &forced).await.unwrap();
        assert!(!wt.exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn never_touches_a_saved_branch_or_a_worktree_a_saved_record_names() {
        let root = temp("saved");
        let (repo, saved) = repo_with(&root, "saved", "momo/saved/saved-2026-11-01");
        let id = identity(&git(), &s(&saved)).await.unwrap();
        kept(remove_workspace(&git(), &request(id, true)).await);
        let (_, old) = repo_with(&root, "old", "omp/saved/old");
        let id = identity(&git(), &s(&old)).await.unwrap();
        kept(remove_workspace(&git(), &request(id, true)).await);
        let (_, recorded) = repo_with(&root, "recorded", "recorded");
        let records = root.join("care");
        std::fs::create_dir_all(&records).unwrap();
        std::fs::write(
            records.join("saved.json"),
            serde_json::to_vec(&serde_json::json!([{ "id": "r", "path": s(&recorded) }])).unwrap(),
        )
        .unwrap();
        let id = identity(&git(), &s(&recorded)).await.unwrap();
        let mut asked = request(id, false);
        asked.saved_dir = Some(s(&records));
        kept(remove_workspace(&git(), &asked).await);
        for branch in ["momo/saved/saved-2026-11-01", "omp/saved/old"] {
            assert!(!run(&repo, &["branch", "--list", branch]).trim().is_empty());
        }
        assert!(saved.exists() && old.exists() && recorded.exists());
        std::fs::remove_dir_all(&root).ok();
    }

    /// Review rows 01 and 02: merged and unchanged are measured against the repository's default branch, never what
    /// the main checkout has checked out; a worktree made from a feature commit the default branch lacks is neither.
    #[tokio::test]
    async fn merged_and_unchanged_follow_the_default_branch_not_the_checked_out_one() {
        use super::super::cleanup::merge_evidence;
        let root = temp("evidence");
        let (repo, topic) = repo_with(&root, "topic", "topic");
        commit(&topic, "t.txt", "topic\n");
        // The main checkout works on an integration branch that took the topic; main itself never did.
        run(&repo, &["checkout", "-q", "-b", "integration"]);
        run(
            &repo,
            &["merge", "-q", "--no-ff", "-m", "take topic", "topic"],
        );
        let git = git();
        let evidence = merge_evidence(&git, &s(&topic), Some("topic"), &s(&repo))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(evidence.ahead, 1);
        assert!(!evidence.merged() && !evidence.unchanged());
        // A worktree made from that feature commit, with no commit of its own since: not unchanged either.
        let from_feature = root.join("from-feature");
        run(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                from_feature.to_str().unwrap(),
                "topic",
            ],
        );
        let evidence = merge_evidence(&git, &s(&real(&from_feature)), None, &s(&repo))
            .await
            .unwrap()
            .unwrap();
        assert!(evidence.ahead > 0);
        assert!(!evidence.merged() && !evidence.unchanged());
        std::fs::remove_dir_all(&root).ok();
    }

    /// Another program writing into the workspace after the judging and before git removes it.
    fn write_after_judging(path: &str, write: impl FnOnce() + Send + 'static) {
        AFTER_JUDGING
            .lock()
            .unwrap()
            .push((path.to_owned(), Box::new(write)));
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn clean_worker_refuses_an_external_tracked_link_even_after_merge() {
        use std::os::unix::fs::symlink;
        for (to, safe) in [("a.txt", true), ("../repo/a.txt", false), ("alias", false)] {
            let temp = tempfile::tempdir().unwrap();
            let branch = "momo/agent/link";
            let (repo, tree) = repo_with(temp.path(), "worker", branch);
            symlink(to, tree.join("alias")).unwrap();
            run(&tree, &["add", "alias"]);
            run(&tree, &["commit", "-qm", "tracked link"]);
            run(&repo, &["merge", "-q", "--ff-only", branch]);
            #[cfg(target_os = "macos")]
            let _listing = {
                use crate::disk::open_files::{Files, show};
                show(&tree, &[Files::Unused])
            };
            let git = git();
            let expect = identity(&git, &s(&tree)).await.unwrap();
            let request = request(expect, false);
            let remove_worker = async || {
                remove(
                    &git,
                    &request,
                    Protect::Worker { cutoff: u64::MAX },
                    &|| true,
                )
                .await
            };
            let result = remove_worker().await;
            assert_eq!(result.is_ok(), safe, "{to}: {result:?}");
            assert_eq!(tree.join("alias").is_symlink(), !safe);
            assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "a\n");
        }
    }

    #[tokio::test]
    async fn a_landed_worker_keeps_untracked_files_and_late_edits() {
        use crate::git::branches::{WorktreeRef, retire_worker};

        let root = tempfile::tempdir().unwrap();
        let branch = "momo/agent/custom-worker";
        let (repo, wt) = repo_with(root.path(), "worker", branch);
        let tree = WorktreeRef {
            path: s(&wt),
            branch: branch.into(),
            base_cwd: s(&repo),
        };
        std::fs::write(wt.join("generated"), "output").unwrap();
        // A fresh branch is already an ancestor, but has not landed work of its own.
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        commit(&wt, "feature.txt", "worker change\n");
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        run(&repo, &["merge", "-q", "--ff-only", branch]);
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            std::fs::read_to_string(wt.join("generated")).unwrap(),
            "output"
        );
        std::fs::remove_file(wt.join("generated")).unwrap();
        let late = wt.join("late.txt");
        write_after_judging(&tree.path, move || {
            std::fs::write(late, "new file").unwrap();
        });
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            std::fs::read_to_string(wt.join("late.txt")).unwrap(),
            "new file"
        );
        std::fs::remove_file(wt.join("late.txt")).unwrap();
        let file = wt.join("a.txt");
        write_after_judging(&tree.path, move || {
            std::fs::write(file, "new work\n").unwrap();
        });
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            std::fs::read_to_string(wt.join("a.txt")).unwrap(),
            "new work\n"
        );
        assert!(!run(&repo, &["branch", "--list", branch]).is_empty());
        run(&wt, &["restore", "a.txt"]);
        // Nothing to lose any more, but wanted again right before git would delete it.
        assert!(
            retire_worker(&git(), &tree, None, &|| false)
                .await
                .unwrap()
                .is_none()
        );
        assert!(wt.join("feature.txt").exists());
        assert!(!run(&repo, &["branch", "--list", branch]).is_empty());
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_some()
        );
        assert!(!wt.exists());
        assert!(run(&repo, &["branch", "--list", branch]).is_empty());
    }

    #[tokio::test]
    async fn a_fresh_worker_keeps_unverified_ignored_output_even_without_a_commit() {
        use crate::git::branches::{WorktreeRef, retire_worker};
        let root = tempfile::tempdir().unwrap();
        let branch = "momo/agent/fresh";
        let (repo, wt) = repo_with(root.path(), "worker", branch);
        std::fs::write(
            repo.join(".git/info/exclude"),
            ".cache/\ntarget/\nbuild/\n.godot/\n",
        )
        .unwrap();
        for name in [".cache", "target", "node_modules", "build", ".godot"] {
            std::fs::create_dir(wt.join(name)).unwrap();
            std::fs::write(wt.join(name).join("output"), "generated").unwrap();
        }
        // Exceed MAX_PATH under an ignored folder, including with Git for Windows defaults.
        let deep = wt.join(".godot").join("imported/".repeat(35));
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("output"), "generated").unwrap();
        let tree = WorktreeRef {
            path: s(&wt),
            branch: branch.into(),
            base_cwd: s(&repo),
        };
        std::fs::write(wt.join("not-ignored"), "mine").unwrap();
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        std::fs::remove_file(wt.join("not-ignored")).unwrap();
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        assert!(deep.join("output").exists());
        assert!(!run(&repo, &["branch", "--list", branch]).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn even_a_verified_target_keeps_personal_files_links_and_late_writes() {
        use crate::git::branches::{WorktreeRef, retire_worker};
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let branch = "momo/agent/verified";
        let (repo, wt) = repo_with(root.path(), "worker", branch);
        commit(&wt, ".gitignore", "target/\n.venv/\n.env\n*.db\n*.key\n");
        run(&repo, &["merge", "--ff-only", branch]);
        let tree = WorktreeRef {
            path: s(&wt),
            branch: branch.into(),
            base_cwd: s(&repo),
        };
        let target = wt.join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(
            target.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        let remove = async || retire_worker(&git(), &tree, None, &|| true).await.unwrap();
        for file in [
            ".env",
            "local.db",
            "private.key",
            "target/.env.local",
            "target/local.sqlite3",
            "target/private.pem",
            "target/credentials.json",
        ] {
            let path = wt.join(file);
            std::fs::write(&path, "mine").unwrap();
            assert!(remove().await.is_none(), "{file}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
            std::fs::remove_file(path).unwrap();
        }
        for link in [wt.join(".venv"), target.join("outside")] {
            symlink(&repo, &link).unwrap();
            assert!(remove().await.is_none());
            assert!(link.is_symlink() && repo.join("a.txt").exists());
            std::fs::remove_file(link).unwrap();
        }
        for stage in [&AFTER_JUDGING, &AFTER_SEAL] {
            let late = target.join("late.db");
            stage.relock().push((
                tree.path.clone(),
                Box::new(move || std::fs::write(late, "late data").unwrap()),
            ));
            assert!(remove().await.is_none());
            assert_eq!(
                std::fs::read_to_string(target.join("late.db")).unwrap(),
                "late data"
            );
            std::fs::remove_file(target.join("late.db")).unwrap();
        }
        assert!(remove().await.is_some());
        assert!(!wt.exists());
        assert!(run(&repo, &["branch", "--list", branch]).is_empty());
    }

    #[tokio::test]
    async fn worker_cleanup_keeps_squashed_commits_and_their_checkout() {
        use crate::git::branches::{WorktreeRef, retire_worker};
        let root = tempfile::tempdir().unwrap();
        let branch = "momo/agent/squash";
        let (repo, wt) = repo_with(root.path(), "worker", branch);
        let tree = WorktreeRef {
            path: s(&wt),
            branch: branch.into(),
            base_cwd: s(&repo),
        };
        commit(&wt, "feature", "first");
        commit(&wt, "other", "second");
        commit(&repo, "unrelated", "base moved");
        commit(&repo, "feature", "first");
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        commit(&repo, "other", "second");
        run(&wt, &["config", "status.showUntrackedFiles", "no"]);
        std::fs::write(wt.join("pending"), "mine").unwrap();
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        std::fs::remove_file(wt.join("pending")).unwrap();
        let tip = run(&wt, &["rev-parse", "HEAD"]);
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(run(&repo, &["rev-parse", branch]), tip);
        assert!(wt.exists());
    }

    #[tokio::test]
    async fn worker_cleanup_on_default_after_parent_switches_branches() {
        use crate::git::branches::{WorktreeRef, retire_worker};
        let root = tempfile::tempdir().unwrap();
        let branch = "momo/agent/merged";
        let (repo, wt) = repo_with(root.path(), "worker", branch);
        let tree = WorktreeRef {
            path: s(&wt),
            branch: branch.into(),
            base_cwd: s(&repo),
        };
        run(&repo, &["branch", "unrelated"]);
        run(
            &wt,
            &["commit", "--allow-empty", "-qm", "unmerged metadata"],
        );
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        commit(&wt, "feature", "landed");
        run(&repo, &["merge", "--ff-only", branch]);
        run(&repo, &["switch", "unrelated"]);
        assert!(
            retire_worker(&git(), &tree, None, &|| true)
                .await
                .unwrap()
                .is_some()
        );
        assert!(!wt.exists());
    }

    /// Review row 13: what lands between the judging and git's removal keeps the workspace, re-proven as the last step
    /// before git: an ignored file (git deletes those without a word), a commit on a detached HEAD (only the worktree's
    /// own git dir holds it), and under Delete anyway a file saved after the approval (forced git would take it).
    #[tokio::test]
    async fn keeps_a_workspace_written_to_between_the_judging_and_the_removal() {
        let root = temp("window");
        let (_, env) = repo_with(&root, "env", "env-late");
        let id = identity(&git(), &s(&env)).await.unwrap();
        let file = env.join(".env");
        write_after_judging(&id.path, move || {
            std::fs::write(file, "TOKEN=written-late\n").unwrap();
        });
        let message = kept(remove_workspace(&git(), &request(id, false)).await);
        assert!(message.contains("changed while it was judged"), "{message}");
        assert!(env.join(".env").exists());

        let (_, detached) = repo_with(&root, "detached", "to-detach");
        run(&detached, &["checkout", "-q", "--detach"]);
        run(&detached, &["branch", "-q", "-D", "to-detach"]);
        let id = identity(&git(), &s(&detached)).await.unwrap();
        let dir = detached.clone();
        write_after_judging(&id.path, move || {
            commit(&dir, "late.txt", "committed late\n")
        });
        kept(remove_workspace(&git(), &request(id, false)).await);
        assert!(detached.join("late.txt").exists());

        let (_, dirty) = repo_with(&root, "dirty", "dirty-late");
        std::fs::write(dirty.join("draft.md"), "draft\n").unwrap();
        let id = identity(&git(), &s(&dirty)).await.unwrap();
        let seen = work(&git(), &id, true).await.unwrap();
        let mut forced = request(id.clone(), false);
        forced.approved = Some(Approval {
            dirty: seen.dirty,
            ignored: seen.ignored,
            commits: seen.commits,
        });
        let file = dirty.join("late.md");
        write_after_judging(&id.path, move || std::fs::write(file, "late\n").unwrap());
        kept(remove_workspace(&git(), &forced).await);
        assert!(dirty.join("late.md").exists() && dirty.join("draft.md").exists());

        // Nothing written meanwhile: it goes, and the same approval still removes the dirty one.
        let (_, clean) = repo_with(&root, "clean", "clean");
        let id = identity(&git(), &s(&clean)).await.unwrap();
        remove_workspace(&git(), &request(id, false)).await.unwrap();
        assert!(!clean.exists());
        std::fs::remove_file(dirty.join("late.md")).unwrap();
        remove_workspace(&git(), &forced).await.unwrap();
        assert!(!dirty.exists());
        std::fs::remove_dir_all(&root).ok();
    }

    /// Re-review B1: a submodule the worktree never initialized is still a gitlink in its index, whose commit only the
    /// submodule's own repository may hold; it keeps the workspace as an initialized one does.
    #[tokio::test]
    async fn an_uninitialized_gitlink_counts_as_a_submodule() {
        let root = temp("gitlink");
        let (repo, _) = repo_with(&root, "first", "first");
        let head = run(&repo, &["rev-parse", "HEAD"]);
        let cacheinfo = format!("160000,{},lib", head.trim());
        run(&repo, &["update-index", "--add", "--cacheinfo", &cacheinfo]);
        run(&repo, &["commit", "-q", "-m", "gitlink"]);
        let (_, wt) = repo_with(&root, "wt", "with-gitlink");
        let id = identity(&git(), &s(&wt)).await.unwrap();
        assert!(work(&git(), &id, true).await.unwrap().submodules);
        kept(remove_workspace(&git(), &request(id, false)).await);
        assert!(wt.exists());
        std::fs::remove_dir_all(&root).ok();
    }

    /// Re-review B2: a change that differs only in white space is not the same change. `git cherry` and a plain
    /// `patch-id` ignore white space, so `"two words"` read as landed by `"twowords"` and the unpushed branch went.
    #[tokio::test]
    async fn work_that_differs_only_in_white_space_has_not_landed() {
        use super::super::cleanup::merge_evidence;
        let root = temp("whitespace");
        let (repo, topic) = repo_with(&root, "topic", "topic");
        commit(&topic, "label.txt", "label=\"two words\"\n");
        commit(&repo, "label.txt", "label=\"twowords\"\n");
        let evidence = merge_evidence(&git(), &s(&topic), Some("topic"), &s(&repo))
            .await
            .unwrap()
            .unwrap();
        assert!(!evidence.head_in_default, "{evidence:?}");
        let id = identity(&git(), &s(&topic)).await.unwrap();
        let tip = id.tip.clone().unwrap();
        let _ = remove_workspace(&git(), &request(id, true)).await;
        assert_eq!(run(&repo, &["rev-parse", "topic"]).trim(), tip);
        std::fs::remove_dir_all(&root).ok();
    }

    /// Delta review blocker 3: two functions share the same lines around the one each branch changed, so both changes
    /// have the same `patch-id --verbatim`. The unpushed topic changed `retail`, the default branch `wholesale`: merging
    /// it would still change the default branch, so it has not landed and its branch stays.
    #[tokio::test]
    async fn a_change_at_another_place_with_the_same_patch_id_has_not_landed() {
        use super::super::cleanup::merge_evidence;
        let root = temp("same-patch-id");
        let (repo, topic) = repo_with(&root, "topic", "topic");
        let body = |retail: u32, wholesale: u32| {
            let block = |fee: u32| {
                format!(
                    "    let a = 1;\n    let b = 2;\n    let c = 3;\n    let fee = {fee};\n    let d = 4;\n    let e = 5;\n    let f = 6;\n"
                )
            };
            format!(
                "fn retail() {{\n{}}}\n\nfn wholesale() {{\n{}}}\n",
                block(retail),
                block(wholesale)
            )
        };
        commit(&repo, "fees.rs", &body(10, 10));
        run(&topic, &["merge", "-q", "--ff-only", "main"]);
        commit(&topic, "fees.rs", &body(20, 10));
        commit(&repo, "fees.rs", &body(10, 20));
        let evidence = merge_evidence(&git(), &s(&topic), Some("topic"), &s(&repo))
            .await
            .unwrap()
            .unwrap();
        assert!(!evidence.head_in_default, "{evidence:?}");
        let id = identity(&git(), &s(&topic)).await.unwrap();
        let tip = id.tip.clone().unwrap();
        let _ = remove_workspace(&git(), &request(id, true)).await;
        // The clean folder may go; the branch, whose commit nothing else holds, stays.
        assert_eq!(run(&repo, &["rev-parse", "topic"]).trim(), tip);
        std::fs::remove_dir_all(&root).ok();
    }

    /// Delta review blocker 5: a file with a staged and an unstaged version; while the confirm is open only the index
    /// changes (`git apply --cached`): file, HEAD and branch stay. The approval read the old staged version, so the
    /// removal is refused and the new staged draft stays.
    #[tokio::test]
    async fn an_approval_covers_what_the_index_holds() {
        let root = temp("index");
        let (_, wt) = repo_with(&root, "wt", "staged");
        std::fs::write(wt.join("a.txt"), "staged draft\n").unwrap();
        run(&wt, &["add", "a.txt"]);
        std::fs::write(wt.join("a.txt"), "unstaged draft\n").unwrap();
        let id = identity(&git(), &s(&wt)).await.unwrap();
        let seen = work(&git(), &id, true).await.unwrap();
        assert_eq!(seen.dirty.len(), 1);
        let blob_file = root.join("blob.txt");
        std::fs::write(&blob_file, "different staged draft\n").unwrap();
        let blob = run(&wt, &["hash-object", "-w", blob_file.to_str().unwrap()]);
        let cacheinfo = format!("100644,{},a.txt", blob.trim());
        run(&wt, &["update-index", "--cacheinfo", &cacheinfo]);
        let mut forced = request(id, false);
        forced.approved = Some(Approval {
            dirty: seen.dirty,
            ignored: seen.ignored,
            commits: seen.commits,
        });
        let fault = remove_workspace(&git(), &forced).await.unwrap_err();
        assert_eq!(fault.code, "approval_changed");
        assert_eq!(run(&wt, &["show", ":a.txt"]), "different staged draft\n");
        std::fs::remove_dir_all(&root).ok();
    }

    /// Re-review B3: the default branch is compared by its whole name (`release/stable`, not `stable`), and a branch
    /// named exactly `momo/saved` or `omp/saved` is a saved one too.
    #[tokio::test]
    async fn keeps_a_default_branch_with_a_slash_and_the_bare_saved_names() {
        let root = temp("names");
        let (repo, stable) = repo_with(&root, "stable", "release/stable");
        commit(&stable, "s.txt", "stable work\n");
        // origin's default branch is `release/stable`, and it holds that work by content (a squash).
        run(&repo, &["checkout", "-q", "-b", "squash", "main"]);
        run(&repo, &["merge", "-q", "--squash", "release/stable"]);
        run(&repo, &["commit", "-q", "-m", "squash"]);
        run(
            &repo,
            &["update-ref", "refs/remotes/origin/release/stable", "HEAD"],
        );
        run(
            &repo,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/release/stable",
            ],
        );
        run(&repo, &["checkout", "-q", "main"]);
        let id = identity(&git(), &s(&stable)).await.unwrap();
        let tip = id.tip.clone().unwrap();
        let _ = remove_workspace(&git(), &request(id, true)).await;
        assert_eq!(run(&repo, &["rev-parse", "release/stable"]).trim(), tip);
        for name in ["momo/saved", "omp/saved"] {
            let (_, saved) = repo_with(&root, &name.replace('/', "-"), name);
            let id = identity(&git(), &s(&saved)).await.unwrap();
            kept(remove_workspace(&git(), &request(id, true)).await);
            assert!(saved.exists());
            assert!(!run(&repo, &["branch", "--list", name]).trim().is_empty());
        }
        std::fs::remove_dir_all(&root).ok();
    }

    /// Re-review B6: an untracked folder git lists as one entry (a cloned repository inside the worktree) is sealed by
    /// every file in it: a file edited inside after the approval keeps the workspace, though the folder's own size and
    /// time did not change.
    #[tokio::test]
    async fn an_approval_covers_every_file_of_an_untracked_nested_repository() {
        let root = temp("nested");
        let (_, wt) = repo_with(&root, "wt", "nested");
        let nested = wt.join("vendor");
        std::fs::create_dir_all(&nested).unwrap();
        run(&nested, &["init", "-q", "-b", "main"]);
        commit(&nested, "n.txt", "aaaa\n");
        let id = identity(&git(), &s(&wt)).await.unwrap();
        let seen = work(&git(), &id, true).await.unwrap();
        assert!(!seen.dirty.is_empty());
        std::fs::write(nested.join("n.txt"), "bbbb\n").unwrap();
        let mut forced = request(id, false);
        forced.approved = Some(Approval {
            dirty: seen.dirty,
            ignored: seen.ignored,
            commits: seen.commits,
        });
        assert!(remove_workspace(&git(), &forced).await.is_err());
        assert_eq!(
            std::fs::read_to_string(nested.join("n.txt")).unwrap(),
            "bbbb\n"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// Re-review B7: with the branch going, a commit only that branch holds is work the removal loses, and is listed.
    #[tokio::test]
    async fn lists_the_commits_only_a_branch_that_goes_holds() {
        let root = temp("unique");
        let (repo, draft) = repo_with(&root, "draft", "draft");
        commit(&draft, "d.txt", "draft\n");
        run(&repo, &["merge", "-q", "--squash", "draft"]);
        run(&repo, &["commit", "-q", "-m", "squash draft"]);
        let id = identity(&git(), &s(&draft)).await.unwrap();
        let own = work(&git(), &id, false).await.unwrap();
        assert_eq!(own.commits, vec![id.head.clone()]);
        assert!(work(&git(), &id, true).await.unwrap().commits.is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn keeps_a_detached_head_whose_commits_nothing_else_holds() {
        let root = temp("detached");
        let (_, wt) = repo_with(&root, "wt", "temp-branch");
        commit(&wt, "only-here.txt", "x\n");
        run(&wt, &["checkout", "-q", "--detach"]);
        run(&wt, &["branch", "-q", "-D", "temp-branch"]);
        let id = identity(&git(), &s(&wt)).await.unwrap();
        assert_eq!(id.branch, None);
        kept(remove_workspace(&git(), &request(id, false)).await);
        assert!(wt.join("only-here.txt").exists());
        std::fs::remove_dir_all(&root).ok();
    }
}
