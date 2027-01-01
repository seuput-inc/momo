//! What `momo_compare`, `momo_merge`, the review queue and the orphan list know about a session's worktree (was
//! the git logic of `src/main/agent-control/branches.ts`): where its work lands and whether it landed (by ancestry,
//! or by content: a squash merge, a rebase, a cherry-pick), its facts and diff, a merge's prediction by `merge-tree
//! --write-tree` in a scratch object store, the merge's git steps, and the removals that lose nothing. Main keeps what
//! is its own: the merge hooks (`worktree-seed.ts`), the removal claim and the repository lock
//! (`worktree-orphans.ts`), and `mergeProblem`, a rule over facts that `service.ts` reads too.
//! A `BranchError` of the TypeScript is the fault `branch_error`, with its message.

use crate::relock::Relock;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use serde::{Deserialize, Serialize};

use super::parse;
use super::read::{self, blocking};
use super::run::{Git, failure};
use super::worktree::real;
use crate::disk::removal::Protect;
use crate::fs::disk;
use crate::fs::error::Codes;
use crate::fs::order::js_trim;
use crate::run::{Opts, Output};
use crate::server::Fault;

/// Each git that `text` runs, a merge and the merge trees may take this long.
const TIMEOUT_MS: u64 = 120_000;
const MAX_FILES: usize = 200;
const MAX_DIFF_BYTES: usize = 4 * 1024 * 1024;
const MAX_CONTENT_VERDICTS: usize = 256;
/// Each network git of the remote copy's cleanup (`ls-remote`, `fetch`, `push`) may take this long, as main's own push
/// and fetch (`REMOTE_TIMEOUT_MS` in `scm.ts`).
const NETWORK_MS: u64 = 300_000;
/// The one remote whose copy of a session branch is cleaned up.
const ORIGIN: &str = "origin";

/// The worktree binding of a tab (`IpcTabWorktree`): the checkout, its branch and the repo it forked from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRef {
    pub path: String,
    pub branch: String,
    pub base_cwd: String,
}

fn slow() -> Opts<'static> {
    Opts {
        timeout_ms: Some(TIMEOUT_MS),
        ..Opts::default()
    }
}

pub fn branch_error(message: impl Into<String>) -> Fault {
    Fault::new("branch_error", message)
}

fn is_cancel(fault: &Fault) -> bool {
    fault.code == "cancelled"
}

/// git's stdout trimmed, failing with git's own words (`text` of the TypeScript), at the slow timeout.
async fn text(git: &Git, cwd: &str, args: &[&str]) -> Result<String, Fault> {
    let output = git.text_with(cwd, args, slow()).await?;
    Ok(js_trim(&output).to_owned())
}

fn trimmed(output: &Output) -> String {
    js_trim(&output.text()).to_owned()
}

/// `git status --porcelain` lines of tracked changes and the untracked count.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Dirt {
    tracked: usize,
    untracked: usize,
}

fn count_dirt(output: &str) -> Dirt {
    let lines: Vec<&str> = js_trim(output)
        .split('\n')
        .filter(|line| !line.is_empty())
        .collect();
    let untracked = lines.iter().filter(|line| line.starts_with("?? ")).count();
    Dirt {
        tracked: lines.len() - untracked,
        untracked,
    }
}

async fn dirtiness(git: &Git, cwd: &str) -> Result<Dirt, Fault> {
    let args = ["status", "--porcelain=v1", "--untracked-files=all"];
    Ok(count_dirt(&git.text_with(cwd, &args, slow()).await?))
}

/// Reads of one parent checkout that several children ask for at once: the review sweep reads every child of an
/// opener together, every 10 s, and their worktrees share one base, so each child ran the base's `git status` and
/// refs of its own (#757). One run serves every caller that asks while it runs; nothing is kept once it ended, so a
/// read that starts later sees the checkout as it is then. A caller that only joined and got a failure (the runner's
/// request cancelled, its timeout) reads for itself.
struct Flights<T> {
    running: Mutex<HashMap<String, Flight<T>>>,
}

/// One read under way: the first caller's run, which every other caller awaits.
type Flight<T> = Arc<tokio::sync::OnceCell<Result<T, Fault>>>;

impl<T: Clone> Flights<T> {
    fn new() -> Self {
        Self {
            running: Mutex::default(),
        }
    }

    async fn run<F: Future<Output = Result<T, Fault>>>(
        &self,
        cwd: &str,
        read: impl Fn() -> F,
    ) -> Result<T, Fault> {
        let key = cwd.to_owned();
        let flight = Arc::clone(self.running.relock().entry(key.clone()).or_default());
        let mut ran = false;
        let answer = flight
            .get_or_init(|| {
                ran = true;
                read()
            })
            .await
            .clone();
        {
            let mut running = self.running.relock();
            if running
                .get(&key)
                .is_some_and(|now| Arc::ptr_eq(now, &flight))
            {
                running.remove(&key);
            }
        }
        match answer {
            Err(_) if !ran => read().await,
            answer => answer,
        }
    }
}

static BASE_DIRT: LazyLock<Flights<Dirt>> = LazyLock::new(Flights::new);
static BASES: LazyLock<Flights<Base>> = LazyLock::new(Flights::new);

/// `dirtiness` of a parent checkout, one run for every child that asks at once.
async fn base_dirtiness(git: &Git, base_cwd: &str) -> Result<Dirt, Fault> {
    BASE_DIRT.run(base_cwd, || dirtiness(git, base_cwd)).await
}

/// A tracked file that differs from where the branch left the parent. The one definition, for git and for agent
/// control (which reads it back from main's JSON).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FileChange {
    pub path: String,
    pub added: u64,
    pub removed: u64,
}

/// `Number(count) || 0` of a count git printed (digits, or `-` for a binary file).
fn count(text: &str) -> u64 {
    parse::digits(js_trim(text)).unwrap_or(0)
}

/// `diff --numstat` lines: counts, then the path (everything after the second tab).
fn numstat(output: &str) -> Vec<FileChange> {
    output
        .split('\n')
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let (added, removed, file) = (fields.next()?, fields.next()?, fields.next()?);
            (!file.is_empty()).then(|| FileChange {
                path: file.to_owned(),
                added: count(added),
                removed: count(removed),
            })
        })
        .collect()
}

/// Whether `a` and `b` are one commit id (40 or 64 hex digits, as git's `rev-parse` gives them): then they name the same
/// commit with no git asked. Any other string, even the same twice (empty, a ref, an abbreviation), goes to git, which
/// refuses one that names no commit.
fn same_commit(a: &str, b: &str) -> bool {
    a == b && matches!(a.len(), 40 | 64) && a.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// How many commits `to` has that `from` lacks (`rev-list --count from..to`). A range from a commit to itself is
/// empty and starts no git: an untouched branch is its own merge base and a squash-landed tip its own diff base, and
/// each review of such a child asked git to count nothing twice (#786).
async fn commits_between(git: &Git, cwd: &str, from: &str, to: &str) -> Result<u64, Fault> {
    if same_commit(from, to) {
        return Ok(0);
    }
    let range = format!("{from}..{to}");
    Ok(count(
        &text(git, cwd, &["rev-list", "--count", &range]).await?,
    ))
}

/// Whether `commit` is in the history of `reference` (both read in `cwd`'s repository). A commit is in its own, with no
/// git started (an untouched branch's tip is the parent's HEAD).
async fn contains(git: &Git, cwd: &str, reference: &str, commit: &str) -> Result<bool, Fault> {
    if same_commit(reference, commit) {
        return Ok(true);
    }
    let output = git
        .raw(cwd, &["merge-base", "--is-ancestor", commit, reference])
        .await?;
    Ok(output.code == 0)
}

/// The commit `rev` names in `cwd`'s repository, or none when it names none.
async fn resolve(git: &Git, cwd: &str, rev: &str) -> Result<Option<String>, Fault> {
    let wanted = format!("{rev}^{{commit}}");
    let output = git
        .raw(cwd, &["rev-parse", "--verify", "-q", &wanted])
        .await?;
    let sha = trimmed(&output);
    Ok((output.code == 0 && !sha.is_empty()).then_some(sha))
}

/// A parent's current checkout can be another worker. Only an integration
/// ref can vouch for automatic removal. Read the remote default locally.
pub async fn worker_bases(git: &Git, cwd: &str) -> Result<Vec<String>, Fault> {
    let default = crate::disk::cleanup::default_branch(git, cwd).await?;
    integration_bases(git, cwd, default.base.as_deref()).await
}

/// Enumerating candidates may include local delivery branches too. They
/// need independent evidence of a merge before any output can go. A plain
/// branch copy, a symbolic ref or an archived worker cannot supply it.
async fn other_local_branches(
    git: &Git,
    repo: &str,
    contains: Option<&str>,
) -> Result<Vec<String>, Fault> {
    let mut args = vec![
        "--no-replace-objects",
        "for-each-ref",
        "--format=%(refname)%00%(symref)",
    ];
    if let Some(tip) = contains {
        args.extend(["--contains", tip]);
    }
    args.push("refs/heads/");
    let rows = git
        .run(
            repo,
            &args,
            Opts {
                env: &[super::worktree::IGNORE_GRAFTS],
                ..Opts::default()
            },
        )
        .await?;
    if rows.truncated || rows.code != 0 {
        return Ok(Vec::new());
    }
    Ok(rows
        .text()
        .lines()
        .filter_map(|line| {
            let reference = line.strip_suffix('\0')?;
            let branch = reference.strip_prefix("refs/heads/")?;
            (!matches!(branch, "dev" | "main" | "HEAD" | "")
                && !super::agent_branch(branch)
                && !crate::disk::saved_branch(branch))
            .then(|| reference.to_owned())
        })
        .collect())
}

pub async fn worker_build_bases(git: &Git, repo: &str) -> Result<Vec<String>, Fault> {
    let mut refs = worker_bases(git, repo).await?;
    refs.extend(other_local_branches(git, repo, None).await?);
    Ok(refs)
}

/// A merge into a project-specific local branch is sufficient to clear
/// builds only. Verify Git's operation, the exact fast-forward destination
/// or non-first merge parent, and the receipt's continued reachability.
async fn explicitly_merged(git: &Git, repo: &str, tip: &str) -> Result<bool, Fault> {
    for reference in other_local_branches(git, repo, Some(tip)).await? {
        let log = git
            .run(
                repo,
                &[
                    "--no-replace-objects",
                    "reflog",
                    "show",
                    "--grep-reflog=^merge ",
                    "--format=%H%x00%P",
                    &reference,
                ],
                Opts {
                    env: &[super::worktree::IGNORE_GRAFTS],
                    ..Opts::default()
                },
            )
            .await?;
        if log.code != 0 || log.truncated {
            continue;
        }
        for row in log.text().lines() {
            let Some((commit, parents)) = row.split_once('\0') else {
                continue;
            };
            if (commit == tip || parents.split_ascii_whitespace().skip(1).any(|p| p == tip))
                && reachable(git, repo, commit, &reference).await?
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

async fn reachable(git: &Git, repo: &str, tip: &str, base: &str) -> Result<bool, Fault> {
    if git.raw(repo, &["symbolic-ref", "-q", base]).await?.code != 1 {
        return Ok(false);
    }
    let proof = git
        .run(
            repo,
            &[
                "--no-replace-objects",
                "merge-base",
                "--is-ancestor",
                tip,
                base,
            ],
            Opts {
                env: &[super::worktree::IGNORE_GRAFTS],
                ..Opts::default()
            },
        )
        .await?;
    Ok(proof.code == 0 && !proof.truncated)
}

/// Landed means in `dev`, `main` or the remote's default branch, locally or as last fetched. What a worker's own branch
/// tracks never counts: a commit pushed to any other branch is published, not merged (#1337). The remote copy local
/// `dev` or `main` tracks counts only under one of those names, and any remote copy only when its remote's settings fetch
/// that very branch into it (`Fetches::vouch`, #1355).
async fn integration_bases(
    git: &Git,
    cwd: &str,
    default: Option<&str>,
) -> Result<Vec<String>, Fault> {
    const NAMES: [&str; 2] = ["dev", "main"];
    let safe = |name: &str| {
        !name.is_empty()
            && name != "HEAD"
            && !super::agent_branch(name)
            && !crate::disk::saved_branch(name)
    };
    let mut remote_refs = std::collections::BTreeSet::from([
        "refs/remotes/origin/dev".to_owned(),
        "refs/remotes/origin/main".to_owned(),
    ]);
    if let Some(default) = default
        && default
            .strip_prefix("refs/remotes/origin/")
            .is_some_and(safe)
    {
        remote_refs.insert(default.to_owned());
    }
    let local = git
        .raw(
            cwd,
            &[
                "--no-replace-objects",
                "for-each-ref",
                "--format=%(refname)%00%(symref)%00%(upstream)%00%(upstream:remotename)",
                "refs/heads/dev",
                "refs/heads/main",
            ],
        )
        .await?;
    if local.code != 0 || local.truncated {
        return Err(branch_error("Could not verify integration upstreams"));
    }
    let mut bases = Vec::new();
    for row in local.text().lines() {
        let fields: Vec<_> = row.split('\0').collect();
        let [reference, "", upstream, remote] = fields.as_slice() else {
            continue;
        };
        // for-each-ref also matches nested names under a requested prefix.
        if !NAMES
            .iter()
            .any(|name| *reference == format!("refs/heads/{name}"))
        {
            continue;
        }
        bases.push((*reference).to_owned());
        if !matches!(*remote, "" | ".")
            && NAMES
                .iter()
                .any(|name| *upstream == format!("refs/remotes/{remote}/{name}"))
        {
            remote_refs.insert((*upstream).to_owned());
        }
    }
    // Missing or symbolic remote refs must not authorize a removal or
    // invalidate the --merged predicates for unrelated workers.
    let mut args = vec![
        "--no-replace-objects",
        "for-each-ref",
        "--format=%(refname)%00%(symref)",
    ];
    args.extend(remote_refs.iter().map(String::as_str));
    let remote = git.raw(cwd, &args).await?;
    if remote.code != 0 || remote.truncated {
        return Err(branch_error(
            "Could not verify fetched integration branches",
        ));
    }
    for line in remote.text().lines() {
        if let Some(name) = line.strip_suffix('\0')
            && remote_refs.contains(name)
        {
            bases.push(name.to_owned());
        }
    }
    let fetches = crate::disk::cleanup::Fetches::read(git, cwd).await?;
    bases.retain(|name| fetches.vouch(name));
    Ok(bases)
}

/// The commit `branch` names in the repository at `repo`, or none when there is no such branch.
pub async fn branch_tip(git: &Git, repo: &str, branch: &str) -> Result<Option<String>, Fault> {
    resolve(git, repo, &format!("refs/heads/{branch}")).await
}

/// A freshly-created worker often already points at dev. Shared ancestry
/// only counts after the worker has moved off its creation commit. Verify
/// the checked-out branch, not a name remembered by a session.
pub async fn integrated_worker_tip(
    git: &Git,
    primary: &str,
    worktree: &str,
    branch: &str,
) -> Result<Option<String>, Fault> {
    if !branch.starts_with("momo/agent/")
        || crate::disk::in_progress(git, primary).await?.is_some()
        || crate::disk::in_progress(git, worktree).await?.is_some()
    {
        return Ok(None);
    }
    let head = git.raw(worktree, &["symbolic-ref", "-q", "HEAD"]).await?;
    if head.code != 0 || head.truncated || trimmed(&head) != format!("refs/heads/{branch}") {
        return Ok(None);
    }
    let Some(tip) = resolve(git, worktree, "HEAD").await? else {
        return Ok(None);
    };
    if created_at(git, primary, branch)
        .await?
        .is_none_or(|start| start == tip)
        || !integrated(git, primary, branch, &tip, true).await?
    {
        return Ok(None);
    }
    Ok(Some(tip))
}

/// Unlike a comparison, retirement needs every commit, even an empty
/// commit or one whose patch was squashed or reverted. Never follow a
/// replacement object or use a symbolic branch as its own proof.
pub async fn worker_integrated(
    git: &Git,
    cwd: &str,
    branch: &str,
    tip: &str,
) -> Result<bool, Fault> {
    integrated(git, cwd, branch, tip, false).await
}

async fn integrated(
    git: &Git,
    cwd: &str,
    branch: &str,
    tip: &str,
    for_builds: bool,
) -> Result<bool, Fault> {
    let default = crate::disk::cleanup::default_branch(git, cwd).await?;
    if !branch.starts_with("momo/agent/") || default.is(branch) {
        return Ok(false);
    }
    let reference = format!("refs/heads/{branch}");
    let row = git
        .raw(
            cwd,
            &[
                "--no-replace-objects",
                "for-each-ref",
                "--format=%(refname)%00%(objectname)%00%(symref)",
                &reference,
            ],
        )
        .await?;
    if row.code != 0 || row.truncated || row.text().trim() != format!("{reference}\0{tip}\0") {
        return Ok(false);
    }
    for base in integration_bases(git, cwd, default.base.as_deref()).await? {
        if reachable(git, cwd, tip, &base).await? {
            return Ok(true);
        }
    }
    if for_builds {
        return explicitly_merged(git, cwd, tip).await;
    }
    Ok(false)
}

/// What a child's work lands in: the parent checkout's branch (none while detached) and HEAD, and the tip of that
/// branch's `@{upstream}`, else of `origin`'s default branch as last fetched. Agents push there while the parent's own
/// checkout stays where it was, so only this ref knows their work landed.
#[derive(Clone)]
struct Base {
    branch: Option<String>,
    head: String,
    upstream: Option<String>,
}

/// Reads the parent's base refs; never fetches or moves anything. One run for every child that asks at once
/// (`Flights`).
async fn read_base(git: &Git, base_cwd: &str) -> Result<Base, Fault> {
    BASES.run(base_cwd, || read_base_now(git, base_cwd)).await
}

async fn read_base_now(git: &Git, base_cwd: &str) -> Result<Base, Fault> {
    let symbolic = git
        .raw(base_cwd, &["symbolic-ref", "--short", "-q", "HEAD"])
        .await?;
    let name = trimmed(&symbolic);
    let branch = (symbolic.code == 0 && !name.is_empty()).then_some(name);
    let tracked = async {
        match &branch {
            // `<branch>@{upstream}` wants the short name: `refs/heads/<branch>@{upstream}` names nothing.
            Some(branch) => resolve(git, base_cwd, &format!("{branch}@{{upstream}}")).await,
            None => Ok(None),
        }
    };
    let (head, tracked, remote) = tokio::try_join!(
        text(git, base_cwd, &["rev-parse", "HEAD"]),
        tracked,
        resolve(git, base_cwd, "refs/remotes/origin/HEAD"),
    )?;
    Ok(Base {
        branch,
        head,
        upstream: tracked.or(remote),
    })
}

/// Verdicts of `merged_by_tree` per (target, tip) commit pair: both are immutable, and the review sweep asks every
/// 10 s. The oldest goes first.
#[derive(Default)]
struct Verdicts {
    known: HashMap<String, bool>,
    order: VecDeque<String>,
}

static VERDICTS: LazyLock<Mutex<Verdicts>> = LazyLock::new(Mutex::default);

fn verdicts() -> std::sync::MutexGuard<'static, Verdicts> {
    VERDICTS.relock()
}

/// A private object store `<temp>/momo-merge-tree-XXXXXX` that `merge-tree --write-tree` writes the trees it builds
/// to, with the repository's store as a read-only alternate, so a prediction or a landing check leaves no object in
/// the repository. Removed when dropped: after the git that wrote there exited (`run` returns only then), inside the
/// request, so before it answers, also after a failure, a timeout or a cancel.
struct Scratch(PathBuf);

impl Scratch {
    async fn new() -> Result<Scratch, Fault> {
        blocking(|| disk::make_temp_dir("momo-merge-tree-"))
            .await?
            .map(Scratch)
            .map_err(|error| error.fault(Codes::None))
    }

    fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Folders git may read objects from besides the scratch one: the repo's own store and any the environment main
/// handed over tells git to borrow.
async fn object_stores(git: &Git, base_cwd: &str) -> Result<String, Fault> {
    let own = match git.env("GIT_OBJECT_DIRECTORY") {
        Some(own) => own.to_owned(),
        None => {
            let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
            read::resolve(&text(git, base_cwd, &args).await?, "objects")
        }
    };
    let delimiter = if cfg!(windows) { ";" } else { ":" };
    let stores: Vec<&str> = [
        Some(own.as_str()),
        git.env("GIT_ALTERNATE_OBJECT_DIRECTORIES"),
    ]
    .into_iter()
    .flatten()
    .filter(|store| !store.is_empty())
    .collect();
    Ok(stores.join(delimiter))
}

/// `merge-tree --write-tree` in `cwd` into `scratch`, at the slow timeout.
async fn merge_tree(
    git: &Git,
    cwd: &str,
    args: &[&str],
    scratch: &Scratch,
    stores: &str,
) -> Result<Output, Fault> {
    let dir = scratch.path();
    let env = [
        ("GIT_OBJECT_DIRECTORY", dir.as_str()),
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", stores),
    ];
    let opts = Opts {
        timeout_ms: Some(TIMEOUT_MS),
        env: &env,
        ..Opts::default()
    };
    git.run(cwd, args, opts).await
}

/// The tree a merge of `tip` into `target` would make is `target`'s own tree: merging adds nothing.
async fn merges_add_nothing(
    git: &Git,
    cwd: &str,
    target: &str,
    tip: &str,
) -> Result<Option<bool>, Fault> {
    let scratch = Scratch::new().await?;
    let stores = object_stores(git, cwd).await?;
    // Exit 0 prints the merged tree first; a conflict exits 1, and git older than 2.38 has no `--write-tree`.
    let args = ["merge-tree", "--write-tree", target, tip];
    let merged = merge_tree(git, cwd, &args, &scratch, &stores).await?;
    if merged.code != 0 || merged.truncated {
        return Ok(None);
    }
    let text = merged.text();
    let merged_tree = js_trim(text.split('\n').next().unwrap_or_default());
    if merged_tree.is_empty() {
        return Ok(None);
    }
    let wanted = format!("{target}^{{tree}}");
    let target_tree = git
        .raw(cwd, &["rev-parse", "--verify", "-q", &wanted])
        .await?;
    if target_tree.code != 0 || target_tree.truncated {
        return Ok(None);
    }
    let original = trimmed(&target_tree);
    Ok((!original.is_empty()).then_some(original == merged_tree))
}

/// Whether `target` already holds what `tip` changed although `tip` is not in its history (a squash, a rebase, a
/// cherry-pick): merging `tip` into `target` changes nothing in `target`'s tree (`git merge-tree --write-tree`, in
/// memory, no file of a checkout touched). The only proof of content anything judges landing by. A patch id never is:
/// the same change at another place with the same lines around it has the same `patch-id --verbatim`. A conflict, or a
/// merged tree that differs anywhere, says no, so work `target` edited the same lines of since reads as not landed.
/// Both are commit ids, so the verdict is kept.
pub async fn merged_by_tree(git: &Git, cwd: &str, target: &str, tip: &str) -> Result<bool, Fault> {
    Ok(tree_merge_verdict(git, cwd, target, tip).await? == Some(true))
}

/// Only a clean merge can prove that content is present or missing. Leave
/// conflicts and failed reads uncached so a later observation can retry.
pub async fn tree_merge_verdict(
    git: &Git,
    cwd: &str,
    target: &str,
    tip: &str,
) -> Result<Option<bool>, Fault> {
    let key = format!("tree {target} {tip}");
    if let Some(known) = verdicts().known.get(&key) {
        return Ok(Some(*known));
    }
    let verdict = merges_add_nothing(git, cwd, target, tip).await?;
    if let Some(known) = verdict {
        remember(key, known);
    }
    Ok(verdict)
}

fn remember(key: String, verdict: bool) {
    let mut kept = verdicts();
    if !kept.known.contains_key(&key) {
        if kept.known.len() >= MAX_CONTENT_VERDICTS
            && let Some(oldest) = kept.order.pop_front()
        {
            kept.known.remove(&oldest);
        }
        kept.order.push_back(key.clone());
    }
    kept.known.insert(key, verdict);
}

struct Landing {
    landed: bool,
    /// Landed by content, not by ancestry.
    squashed: bool,
    diff_base: String,
}

/// The landing target: the base that already holds its tip when it landed (so only uncommitted work is
/// left), else the upstream when it holds the parent's HEAD (a stale local branch never lends the child the upstream's
/// newer commits), else the parent's HEAD. A tip in no base's history has still landed when a base holds its changes;
/// the work is then measured from the tip itself.
async fn landing(git: &Git, cwd: &str, base: &Base, tip: &str) -> Result<Landing, Fault> {
    let Base { head, upstream, .. } = base;
    let in_upstream = async {
        match upstream {
            Some(upstream) => contains(git, cwd, upstream, tip).await,
            None => Ok(false),
        }
    };
    let head_in_upstream = async {
        match upstream {
            Some(upstream) => contains(git, cwd, upstream, head).await,
            None => Ok(false),
        }
    };
    let (in_upstream, in_head, head_in_upstream) =
        tokio::try_join!(in_upstream, contains(git, cwd, head, tip), head_in_upstream)?;
    if let Some(upstream) = upstream.as_ref().filter(|_| in_upstream) {
        return Ok(Landing {
            landed: true,
            squashed: false,
            diff_base: upstream.clone(),
        });
    }
    if in_head {
        return Ok(Landing {
            landed: true,
            squashed: false,
            diff_base: head.clone(),
        });
    }
    for target in upstream.iter().chain([head]) {
        if merged_by_tree(git, cwd, target, tip).await? {
            return Ok(Landing {
                landed: true,
                squashed: true,
                diff_base: tip.to_owned(),
            });
        }
    }
    let diff_base = match upstream {
        Some(upstream) if head_in_upstream => upstream.clone(),
        _ => head.clone(),
    };
    Ok(Landing {
        landed: false,
        squashed: false,
        diff_base,
    })
}

/// A worktree can fork from a named ref or another checkout's HEAD while its primary
/// checkout stays on an older branch. Only a real creation entry still in this tip's
/// history can move the comparison past commits missing from the landing target.
async fn comparison_fork(
    git: &Git,
    tree: &WorktreeRef,
    tip: &str,
    target: &str,
) -> Result<Option<(String, String)>, Fault> {
    let reference = format!("refs/heads/{}", tree.branch);
    let entry = git
        .raw(
            &tree.base_cwd,
            &[
                "reflog",
                "show",
                "-1",
                "--grep-reflog=^branch: Created from ",
                "--format=%H %gs",
                &reference,
            ],
        )
        .await?;
    if entry.code != 0 || entry.truncated {
        return Ok(None);
    }
    let line = trimmed(&entry);
    let Some((start, source)) = line.split_once(" branch: Created from ") else {
        return Ok(None);
    };
    // Checking out a branch's own remote copy does not make it the PR base.
    let remote = source.strip_prefix("refs/remotes/").unwrap_or(source);
    if !same_commit(start, start)
        || remote
            .split_once('/')
            .is_some_and(|(_, name)| name == tree.branch)
        || (start == tip && source == "HEAD")
        || contains(git, &tree.path, target, start).await?
        || !contains(git, &tree.path, tip, start).await?
    {
        return Ok(None);
    }
    // The named base may have advanced. Never follow a deleted or rewritten ref
    // away from the recorded fork, nor resolve HEAD in a different checkout.
    if source != "HEAD"
        && parse::valid_ref_name(source)
        && let Some(current) = resolve(git, &tree.base_cwd, source).await?
        && contains(git, &tree.path, &current, start).await?
    {
        return Ok(Some((source.to_owned(), current)));
    }
    Ok(Some((start[..12].to_owned(), start.to_owned())))
}

/// Where a child's work starts, measured the way `facts` and `evidence` both read it.
struct Measure {
    base: Base,
    tip: String,
    landed: bool,
    comparison_base: Option<String>,
    target: String,
    merge_base: String,
}

async fn measure(git: &Git, worktree: &WorktreeRef) -> Result<Measure, Fault> {
    let (base, tip) = tokio::try_join!(
        read_base(git, &worktree.base_cwd),
        text(git, &worktree.path, &["rev-parse", "HEAD"]),
    )?;
    measure_from(git, worktree, base, tip).await
}

async fn measure_from(
    git: &Git,
    worktree: &WorktreeRef,
    base: Base,
    tip: String,
) -> Result<Measure, Fault> {
    let Landing {
        landed,
        mut diff_base,
        ..
    } = landing(git, &worktree.path, &base, &tip).await?;
    let mut comparison_base = None;
    if !landed
        && let Some((name, target)) = comparison_fork(git, worktree, &tip, &diff_base).await?
    {
        comparison_base = Some(name);
        diff_base = target;
    }
    // A tip that is its own diff base (squash-landed, or the base's tip itself) is its own merge base.
    let merge_base = if same_commit(&diff_base, &tip) {
        tip.clone()
    } else {
        text(git, &worktree.path, &["merge-base", &tip, &diff_base]).await?
    };
    Ok(Measure {
        base,
        tip,
        landed,
        comparison_base,
        target: diff_base,
        merge_base,
    })
}

/// `BranchFacts`: what git says about a child's branch. The one definition, for git and for agent control.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BranchFacts {
    pub branch: String,
    /// The parent checkout's current branch; none while its HEAD is detached.
    #[serde(default)]
    pub base_branch: Option<String>,
    /// Displayed fork when the work was based elsewhere. Merges still target `base_branch`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison_base: Option<String>,
    #[serde(default)]
    pub commits_ahead: u64,
    /// Commits the parent checkout's HEAD would gain, including any inherited from the fork.
    /// Absent on older hosts and when the count is unavailable or the branch has landed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits_to_merge: Option<u64>,
    /// Commits in the comparison target that the tip lacks; 0 once the branch's own work landed. An older paired host
    /// leaves it out.
    #[serde(default)]
    pub commits_behind: u64,
    #[serde(default)]
    pub files: Vec<FileChange>,
    #[serde(default)]
    pub files_truncated: bool,
    #[serde(default)]
    pub uncommitted: usize,
    #[serde(default)]
    pub untracked: usize,
    #[serde(default)]
    pub base_uncommitted: usize,
    #[serde(default)]
    pub merged: bool,
}

impl BranchFacts {
    pub fn comparison_base(&self) -> Option<&str> {
        self.comparison_base
            .as_deref()
            .or(self.base_branch.as_deref())
    }

    pub fn has_merge_work(&self) -> bool {
        // Zero ahead only establishes a landing when we compared against the landing target.
        !self.merged && (self.comparison_base.is_some() || self.commits_ahead > 0)
    }
}

/// The review board needs only these counts, without behind or parent dirtiness.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewFacts {
    pub branch: String,
    pub base_branch: Option<String>,
    pub merged: bool,
    pub commits_ahead: u64,
    pub uncommitted: usize,
    pub files: usize,
    pub added: u64,
    pub removed: u64,
}

impl ReviewFacts {
    fn new(
        branch: String,
        base_branch: Option<String>,
        merged: bool,
        commits_ahead: u64,
        uncommitted: usize,
        files: &[FileChange],
    ) -> Self {
        Self {
            branch,
            base_branch,
            merged,
            commits_ahead,
            uncommitted,
            files: files.len(),
            added: files.iter().map(|file| file.added).sum(),
            removed: files.iter().map(|file| file.removed).sum(),
        }
    }
}

impl From<BranchFacts> for ReviewFacts {
    fn from(facts: BranchFacts) -> Self {
        Self::new(
            facts.branch,
            facts.comparison_base.or(facts.base_branch),
            facts.merged,
            facts.commits_ahead,
            facts.uncommitted + facts.untracked,
            &facts.files,
        )
    }
}

async fn changes(
    git: &Git,
    path: &str,
    merge_base: &str,
) -> Result<(Vec<FileChange>, bool), Fault> {
    let diff = text(
        git,
        path,
        &["diff", "--numstat", "--no-renames", merge_base],
    )
    .await?;
    let mut files = numstat(&diff);
    let truncated = files.len() > MAX_FILES;
    files.truncate(MAX_FILES);
    Ok((files, truncated))
}

/// A status read is still required for each separate index and working directory.
/// Read its actual HEAD at the same time, even if the branch changed since listing.
async fn checkout_status(git: &Git, path: &str) -> Result<Option<(String, usize)>, Fault> {
    let args = [
        "status",
        "--porcelain=v2",
        "--branch",
        "--no-ahead-behind",
        "-z",
        "--untracked-files=all",
    ];
    let status = git.text_with(path, &args, slow()).await?;
    Ok(status
        .split('\0')
        .next()
        .and_then(|line| line.strip_prefix("# branch.oid "))
        .filter(|oid| same_commit(oid, oid))
        .map(|tip| {
            (
                tip.to_owned(),
                parse::status_v2_entries(&status).paths().count(),
            )
        }))
}

struct BranchSnapshot {
    base: Base,
    merged: std::collections::HashSet<String>,
}

impl BranchSnapshot {
    async fn read(git: &Git, cwd: &str) -> Result<Self, Fault> {
        // The review pass already joins readers with matching parent stamps.
        // A path-only flight may have started before the parent changed.
        let base = read_base_now(git, cwd).await?;
        let mut args = vec![
            "for-each-ref",
            "--format=%(objectname)",
            "--merged",
            &base.head,
        ];
        if let Some(upstream) = &base.upstream {
            args.extend(["--merged", upstream]);
        }
        args.push("refs/heads");
        // Only a positive hit by commit id is used. Detached heads, a ref moved during the
        // pass, a squash, or a git without this filter take the ordinary landing check.
        let output = git.run(cwd, &args, slow()).await?;
        let merged = if output.code == 0 && !output.truncated {
            output.text().lines().map(str::to_owned).collect()
        } else {
            Default::default()
        };
        Ok(Self { base, merged })
    }
}

type ReviewRead = Arc<tokio::sync::OnceCell<Result<BranchSnapshot, Fault>>>;

/// The parent part of the same filesystem stamp that guards a cached review.
/// Unstamped reads (e.g. a running worker) can share only with each other.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ReviewParent {
    pub head: String,
    pub files: Vec<Option<(u64, std::time::SystemTime)>>,
}

type ReviewKey = (String, Option<ReviewParent>);

/// Share a snapshot across groups only while the parent's stamp stays the same.
/// Never used by a merge, a close, a removal or even the next review.
#[derive(Default)]
pub struct ReviewPass(Mutex<HashMap<ReviewKey, ReviewRead>>);

impl ReviewPass {
    pub async fn read(
        &self,
        git: &Git,
        tree: &WorktreeRef,
        parent: Option<&ReviewParent>,
    ) -> Result<ReviewFacts, Fault> {
        let cell = self
            .0
            .relock()
            .entry((tree.base_cwd.clone(), parent.cloned()))
            .or_default()
            .clone();
        let (base, status) = tokio::join!(
            cell.get_or_init(|| BranchSnapshot::read(git, &tree.base_cwd)),
            checkout_status(git, &tree.path),
        );
        let snapshot = base.as_ref().map_err(Clone::clone)?;
        let Some((oid, uncommitted)) = status? else {
            return facts(git, tree).await.map(Into::into);
        };
        let tip = oid.as_str();
        let (merged, merge_base, comparison_base) = if snapshot.merged.contains(tip) {
            (true, tip.to_owned(), None)
        } else {
            let measure = measure_from(git, tree, snapshot.base.clone(), tip.to_owned()).await?;
            (measure.landed, measure.merge_base, measure.comparison_base)
        };
        let (commits_ahead, files) = if merged && uncommitted == 0 {
            (0, Vec::new())
        } else {
            let (ahead, (files, _)) = tokio::try_join!(
                commits_between(git, &tree.path, &merge_base, tip),
                changes(git, &tree.path, &merge_base),
            )?;
            (ahead, files)
        };
        Ok(ReviewFacts::new(
            tree.branch.clone(),
            comparison_base.or_else(|| snapshot.base.branch.clone()),
            merged,
            commits_ahead,
            uncommitted,
            &files,
        ))
    }
}

pub async fn facts(git: &Git, worktree: &WorktreeRef) -> Result<BranchFacts, Fault> {
    let Measure {
        base,
        tip,
        landed,
        comparison_base,
        target,
        merge_base,
    } = measure(git, worktree).await?;
    let (ahead, behind, (files, files_truncated), own, parent) = tokio::try_join!(
        commits_between(git, &worktree.path, &merge_base, &tip),
        commits_between(git, &worktree.path, &tip, &target),
        changes(git, &worktree.path, &merge_base),
        dirtiness(git, &worktree.path),
        base_dirtiness(git, &worktree.base_cwd),
    )?;
    // An untouched branch "landed" only by sitting in its base's history: how far behind it starts still counts.
    let landed_work = landed
        && behind > 0
        && created_at(git, &worktree.base_cwd, &worktree.branch)
            .await?
            .is_some_and(|created| created != tip);
    let commits_to_merge = if landed {
        None
    } else if target == base.head {
        Some(ahead)
    } else {
        or_none(commits_between(git, &worktree.path, &base.head, &tip).await)?
    };
    Ok(BranchFacts {
        branch: worktree.branch.clone(),
        base_branch: base.branch,
        comparison_base,
        commits_ahead: ahead,
        commits_to_merge,
        commits_behind: if landed_work { 0 } else { behind },
        files,
        files_truncated,
        uncommitted: own.tracked,
        untracked: own.untracked,
        base_uncommitted: parent.tracked,
        merged: landed,
    })
}

/// What merging a branch into the parent checkout's HEAD would do, without doing it.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Prediction {
    Clean,
    Conflict { files: Vec<String> },
    Unknown { reason: String },
}

/// `merge-tree --write-tree --name-only -z` with conflicts: `<tree oid>\0<name>\0<name>\0…`, a name once per
/// conflicting stage; each name once, in git's order.
fn conflicted(output: &str) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for name in output.split('\0').skip(1) {
        if !name.is_empty() && !files.iter().any(|file| file == name) {
            files.push(name.to_owned());
        }
    }
    files
}

/// `merge-tree` of `theirs` into `ours` (anything `cwd`'s repository resolves; `label` names `theirs` when it
/// resolves to nothing).
async fn predict_with(
    git: &Git,
    cwd: &str,
    ours: &str,
    theirs: &str,
    label: &str,
    scratch: &Scratch,
) -> Result<Prediction, Fault> {
    let (ours, theirs, stores) = tokio::try_join!(
        resolve(git, cwd, ours),
        resolve(git, cwd, theirs),
        object_stores(git, cwd),
    )?;
    let (Some(ours), Some(theirs)) = (&ours, &theirs) else {
        let missing = if ours.is_some() { label } else { "HEAD" };
        return Ok(Prediction::Unknown {
            reason: format!("{missing} names no commit"),
        });
    };
    let args = [
        "merge-tree",
        "--write-tree",
        "--name-only",
        "-z",
        "--no-messages",
        ours,
        theirs,
    ];
    let result = merge_tree(git, cwd, &args, scratch, &stores).await?;
    Ok(match result.code {
        0 => Prediction::Clean,
        1 => Prediction::Conflict {
            files: conflicted(&result.text()),
        },
        code => {
            let reason = js_trim(&result.stderr);
            Prediction::Unknown {
                reason: if reason.is_empty() {
                    format!("git merge-tree exited {code}")
                } else {
                    reason.to_owned()
                },
            }
        }
    })
}

/// Whether merging `theirs` into `ours` would conflict, asked of `git merge-tree --write-tree` (idea: Orca) with its
/// trees in a scratch store: the repo's own object store, index and refs stay as they were. A failure is `unknown`
/// with its message; only a cancel fails the call.
pub async fn predict_between(
    git: &Git,
    cwd: &str,
    ours: &str,
    theirs: &str,
    label: &str,
) -> Result<Prediction, Fault> {
    let scratch = Scratch::new().await?;
    match predict_with(git, cwd, ours, theirs, label, &scratch).await {
        Err(fault) if !is_cancel(&fault) => Ok(Prediction::Unknown {
            reason: fault.message,
        }),
        outcome => outcome,
    }
}

/// Whether merging the branch into the parent checkout's HEAD would conflict (`predict_between`).
pub async fn predict(git: &Git, worktree: &WorktreeRef) -> Result<Prediction, Fault> {
    let theirs = format!("refs/heads/{}", worktree.branch);
    predict_between(git, &worktree.base_cwd, "HEAD", &theirs, &worktree.branch).await
}

/// What a merge needs before its hooks run: the parent's branch, or the refusal `merge_problem` gives (a
/// `branch_error`), and `git merge-tree`'s prediction.
#[derive(Serialize)]
#[serde(untagged)]
pub enum MergeCheck {
    Ready {
        #[serde(rename = "baseBranch")]
        base_branch: Option<String>,
    },
    Refused(Merged),
}

/// A merge's checks before anything is touched (`mergeBranch`'s first steps): the branch's facts, what a merge
/// would lose or tangle (refused), then the prediction.
pub async fn merge_check(git: &Git, worktree: &WorktreeRef) -> Result<MergeCheck, Fault> {
    let facts = facts(git, worktree).await?;
    if let Some(problem) = merge_problem(worktree, &facts) {
        return Err(branch_error(problem));
    }
    Ok(match predict(git, worktree).await? {
        Prediction::Conflict { files } => MergeCheck::Refused(Merged::conflict(files, true)),
        _ => MergeCheck::Ready {
            base_branch: facts.base_branch,
        },
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    diff: String,
    diff_omitted: usize,
    merge: Prediction,
}

/// The child's diff cut to `diff_chars` (`git diff <mergeBase>` in its worktree, the committed and uncommitted
/// tracked work `facts` counts, cut fairly across files by `bound_diff`; git's own output is capped, and a capped one
/// still counts as cut), and what merging it would do. `diff_chars` 0 reads no diff.
pub async fn evidence(
    git: &Git,
    worktree: &WorktreeRef,
    diff_chars: usize,
) -> Result<Evidence, Fault> {
    let shown = async {
        if diff_chars == 0 {
            return Ok((String::new(), false));
        }
        let Measure { merge_base, .. } = measure(git, worktree).await?;
        let opts = Opts {
            timeout_ms: Some(TIMEOUT_MS),
            max_bytes: Some(MAX_DIFF_BYTES),
            ..Opts::default()
        };
        let args = [
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-renames",
            &merge_base,
        ];
        let raw = git.run(&worktree.path, &args, opts).await?;
        if raw.code != 0 {
            let stderr = js_trim(&raw.stderr);
            let reason = if stderr.is_empty() {
                format!("exit {}", raw.code)
            } else {
                stderr.to_owned()
            };
            return Err(branch_error(format!("git diff failed: {reason}")));
        }
        Ok((raw.text(), raw.truncated))
    };
    // Both run to their end, so the prediction's scratch store goes before the request answers either way.
    let (shown, merge) = tokio::join!(shown, predict(git, worktree));
    let (raw, truncated) = shown?;
    let (diff, omitted) = bound_diff(&raw, diff_chars);
    Ok(Evidence {
        diff,
        diff_omitted: if truncated { omitted.max(1) } else { omitted },
        merge: merge?,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LandingFacts {
    has_work: bool,
    landed: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    squashed: bool,
    clean: bool,
}

/// The commit a branch was created at (its oldest reflog entry), or none without a reflog.
async fn created_at(git: &Git, base_cwd: &str, branch: &str) -> Result<Option<String>, Fault> {
    let reference = format!("refs/heads/{branch}");
    let reflog = git
        .raw(base_cwd, &["reflog", "show", "--format=%H", &reference])
        .await?;
    if reflog.code != 0 || reflog.truncated {
        return Ok(None);
    }
    Ok(reflog
        .text()
        .split('\n')
        .rfind(|line| !line.is_empty())
        .map(str::to_owned))
}

/// A failure read as none, as `.catch(() => null)` did; a cancel still fails.
fn or_none<T>(outcome: Result<T, Fault>) -> Result<Option<T>, Fault> {
    match outcome {
        Ok(value) => Ok(Some(value)),
        Err(fault) if is_cancel(&fault) => Err(fault),
        Err(_) => Ok(None),
    }
}

/// Whether a child's work has landed (its tip in the parent's HEAD or upstream, by ancestry or by content), whether
/// it has work at all (its tip is not where the branch was created; without a reflog nothing counts as work) and
/// whether the worktree is clean; and the tip it judged (none when the branch names no commit).
async fn judge_landing(
    git: &Git,
    worktree: &WorktreeRef,
    retiring_worker: bool,
) -> Result<(LandingFacts, Option<String>, Protect), Fault> {
    let reference = format!("refs/heads/{}", worktree.branch);
    let Some(tip) = resolve(git, &worktree.base_cwd, &reference).await? else {
        let facts = LandingFacts {
            has_work: false,
            landed: false,
            squashed: false,
            clean: false,
        };
        return Ok((facts, None, Protect::All));
    };
    let created = created_at(git, &worktree.base_cwd, &worktree.branch).await?;
    let has_work = created.is_some_and(|created| created != tip);
    let args = [
        "status",
        "--porcelain=v1",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ];
    let judge = async {
        if retiring_worker {
            let landed = worker_integrated(git, &worktree.base_cwd, &worktree.branch, &tip).await?;
            return Ok::<_, Fault>((landed, false, Protect::Worker { cutoff: u64::MAX }));
        }
        let base = read_base(git, &worktree.base_cwd).await?;
        let state = landing(git, &worktree.base_cwd, &base, &tip).await?;
        Ok((state.landed, state.squashed, Protect::All))
    };
    let (state, status) = tokio::join!(judge, git.run(&worktree.path, &args, slow()));
    let (landed, squashed, protect) = state?;
    let facts = LandingFacts {
        has_work,
        landed,
        squashed,
        clean: or_none(status)?.is_some_and(|s| s.code == 0 && !s.truncated && s.stdout.is_empty()),
    };
    Ok((facts, Some(tip), protect))
}

pub async fn landing_facts(git: &Git, worktree: &WorktreeRef) -> Result<LandingFacts, Fault> {
    Ok(judge_landing(git, worktree, false).await?.0)
}

/// The auto-close pass and the host's pre-hook check use the same criteria
/// as the final removal under the checkout claim.
pub async fn worker_landing(git: &Git, worktree: &WorktreeRef) -> Result<LandingFacts, Fault> {
    Ok(judge_landing(git, worktree, true).await?.0)
}

/// All readers of an orphan list share these facts. Drop them at the end of the
/// request so even a removal immediately after the list gets a fresh snapshot.
pub(super) struct OrphanPass {
    snapshot: BranchSnapshot,
    created: HashMap<String, String>,
    committed: HashMap<String, u64>,
}

impl OrphanPass {
    pub(super) async fn read(git: &Git, cwd: &str, names: &[&str]) -> Result<Self, Fault> {
        let snapshot = BranchSnapshot::read(git, cwd).await?;
        let mut pass = Self {
            snapshot,
            created: HashMap::new(),
            committed: HashMap::new(),
        };
        // Walk only these branches' reflogs, newest to oldest, as created_at does.
        // --stdin keeps a large family below Windows' command line limit.
        let mut input = String::new();
        for name in names {
            if !name.contains(['\n', '\r']) {
                input.push_str("refs/heads/");
                input.push_str(name);
                input.push('\n');
            }
        }
        if input.is_empty() {
            return Ok(pass);
        }
        let out = git
            .run(
                cwd,
                &[
                    "log",
                    "-g",
                    "--format=%gD %H %ct",
                    "--no-patch",
                    "--no-show-signature",
                    "--stdin",
                ],
                Opts {
                    input: Some(input.as_bytes()),
                    ..slow()
                },
            )
            .await?;
        // A partial walk does not prove where any branch started.
        if out.code == 0 && !out.truncated {
            for line in out.text().lines() {
                let Some((selector, rest)) = line.split_once("} ") else {
                    continue;
                };
                let Some((name, _)) = selector
                    .strip_prefix("refs/heads/")
                    .and_then(|s| s.split_once("@{"))
                else {
                    continue;
                };
                let Some((oid, stamp)) = rest.split_once(' ') else {
                    continue;
                };
                if same_commit(oid, oid) {
                    pass.created.insert(name.to_owned(), oid.to_owned());
                    pass.committed.insert(oid.to_owned(), parse::seconds(stamp));
                }
            }
        }
        Ok(pass)
    }

    pub(super) async fn standing(
        &self,
        git: &Git,
        path: &str,
        branch: Option<&str>,
        base_cwd: &str,
    ) -> Result<Standing, Fault> {
        let (tip, dirty_files) = match checkout_status(git, path).await? {
            Some(status) => status,
            None => {
                let tip = text(git, path, &["rev-parse", "HEAD"]).await?;
                let own = dirtiness(git, path).await?;
                (tip, own.tracked + own.untracked)
            }
        };
        let base = &self.snapshot.base;
        let (landed, squashed, commits_ahead) = if self.snapshot.merged.contains(&tip) {
            (true, false, 0)
        } else {
            let state = landing(git, base_cwd, base, &tip).await?;
            let ahead = if state.landed || branch.is_none() {
                0
            } else {
                commits_between(git, base_cwd, &state.diff_base, &tip).await?
            };
            (state.landed, state.squashed, ahead)
        };
        // Only a clean, landed branch can be classified as untouched.
        let has_work = if let Some(branch) = branch
            && landed
            && dirty_files == 0
        {
            match self.created.get(branch) {
                Some(created) => *created != tip,
                None => created_at(git, base_cwd, branch)
                    .await?
                    .is_some_and(|created| created != tip),
            }
        } else {
            false
        };
        let committed = match self.committed.get(&tip) {
            Some(time) => *time,
            None => parse::seconds(js_trim(
                &git.text(path, &["log", "-1", "--format=%ct", &tip]).await?,
            )),
        };
        Ok(Standing {
            has_work,
            landed,
            squashed,
            commits_ahead,
            dirty_files,
            committed,
        })
    }
}

/// A linked worktree as the orphan listing sees it.
pub(super) struct Standing {
    pub has_work: bool,
    pub landed: bool,
    pub squashed: bool,
    pub commits_ahead: u64,
    pub dirty_files: usize,
    pub committed: u64,
}

/// What a safe removal did: worktree and branch gone, or the worktree gone but the branch kept (asked to, or it moved
/// after its landing was judged). None: nothing went.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum Removal {
    Removed,
    BranchKept,
}

/// What became of a session branch's copy on `origin`: deleted because its tip is in `origin/<base>`, or kept and why.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteOutcome {
    Deleted,
    /// Its tip is not in `origin/<base>`, by ancestry or by content.
    NotLanded,
    /// It moved on `origin` after it was judged: something new may be there.
    Moved,
    /// It is the branch work lands in (the base, `origin`'s default or the parent's own).
    Base,
    /// No branch on `origin` to judge it against.
    NoBase,
    /// `origin` refused the deletion (a protected branch, a hook).
    Refused,
    /// `origin` could not be reached, or git failed.
    Failed,
    /// `origin` pushes somewhere other than where it is read (`pushurl`, several push URLs): the copy that would be
    /// deleted is not the one judged.
    PushElsewhere,
}

/// `outcome` with one sentence for the agent that names the branch and says why.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct RemoteCopy {
    pub outcome: RemoteOutcome,
    pub message: String,
}

/// A safe removal's answer: what went here, and what became of the branch's copy on `origin` (none when `origin` holds
/// none).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct SafeRemoval {
    pub removal: Removal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteCopy>,
}

/// `git worktree remove` without `--force` of `path`, only when git lists it as a linked worktree of the repository at
/// `base_cwd` (the primary checkout never goes; another clone's worktree at a reused path is not this repository's)
/// and, with `on`, still on that branch at the tip the caller judged; git itself refuses one with uncommitted or
/// untracked files or locked. The primary checkout's path when the worktree went.
pub async fn remove_linked(
    git: &Git,
    base_cwd: &str,
    path: &str,
    on: Option<(&str, &str)>,
    saved_dir: Option<&str>,
) -> Result<Option<String>, Fault> {
    // The one removal (`disk::removal`): a registered linked worktree with nothing to lose, saved branches and records
    // untouched, removed by git without force. The branch stays here; the caller deletes it at the tip it judged.
    let expected = crate::disk::Expected { repo: base_cwd, on };
    Ok(crate::disk::remove_clean(git, path, &expected, saved_dir)
        .await?
        .map(|removed| removed.primary))
}

fn unused_by_checkouts(linked: &Output, reference: &str) -> bool {
    linked.code == 0
        && !linked.truncated
        && linked.stdout.starts_with(b"worktree ")
        && !linked
            .text()
            .split('\0')
            .any(|part| part.strip_prefix("branch ") == Some(reference))
}

/// `update-ref -d` of `reference` against the very tip judged, so a branch something moved meanwhile stays.
pub async fn delete_at(
    git: &Git,
    primary: &str,
    reference: &str,
    tip: &str,
) -> Result<Removal, Fault> {
    // A branch an earlier Momo saved work to is the person's to restore or delete, never a removal's (any path).
    if crate::disk::saved_branch(reference) {
        return Ok(Removal::BranchKept);
    }
    if super::permanent_branch(
        git,
        primary,
        reference.strip_prefix("refs/heads/").unwrap_or(reference),
    )
    .await?
    {
        return Ok(Removal::BranchKept);
    }
    // update-ref does not protect a branch checked out elsewhere (including
    // a second linked checkout created with --force). Recheck after removal.
    let linked = git
        .raw(primary, &["worktree", "list", "--porcelain", "-z"])
        .await?;
    if !unused_by_checkouts(&linked, reference) {
        return Ok(Removal::BranchKept);
    }
    // A rebase or bisect detaches HEAD. Neither %(worktreepath) nor the
    // branch fields above then identify the ref the operation still owns.
    if reference.starts_with("refs/heads/momo/agent/") {
        for row in linked.text().split("\0\0") {
            let mut fields = row.split('\0');
            let path = fields.next().and_then(|s| s.strip_prefix("worktree "));
            if fields.any(|field| field == "detached") {
                let Some(path) = path else {
                    return Ok(Removal::BranchKept);
                };
                if crate::disk::in_progress(git, path).await?.is_some() {
                    return Ok(Removal::BranchKept);
                }
            }
        }
    }
    let deleted = git
        .raw(primary, &["update-ref", "--no-deref", "-d", reference, tip])
        .await?;
    Ok(if deleted.code == 0 {
        Removal::Removed
    } else {
        Removal::BranchKept
    })
}

fn network() -> Opts<'static> {
    Opts {
        timeout_ms: Some(NETWORK_MS),
        ..Opts::default()
    }
}

/// One network git: its output when it exited 0, else git's words (a failed run, a timeout, a nonzero exit). A cancel
/// still fails.
async fn over_network(
    git: &Git,
    cwd: &str,
    args: &[&str],
) -> Result<Result<Output, String>, Fault> {
    match git.run(cwd, args, network()).await {
        Err(fault) if is_cancel(&fault) => Err(fault),
        Err(fault) => Ok(Err(fault.message)),
        Ok(output) if output.code != 0 => Ok(Err(failure(args, &output).message)),
        Ok(output) => Ok(Ok(output)),
    }
}

/// The tips `origin` holds now for `refs` (full names), by `git ls-remote`; git's words when it could not be read.
async fn remote_tips(
    git: &Git,
    cwd: &str,
    refs: &[&str],
) -> Result<Result<HashMap<String, String>, String>, Fault> {
    let mut args = vec!["ls-remote", ORIGIN];
    args.extend_from_slice(refs);
    Ok(over_network(git, cwd, &args).await?.map(|output| {
        output
            .text()
            .split('\n')
            .filter_map(|line| line.split_once('\t'))
            .filter(|(_, name)| refs.contains(name))
            .map(|(sha, name)| (name.to_owned(), sha.to_owned()))
            .collect()
    }))
}

/// Whether this repository holds both commits (a tip `ls-remote` named may not be fetched yet).
async fn both_present(git: &Git, cwd: &str, one: &str, other: &str) -> Result<bool, Fault> {
    for sha in [one, other] {
        let wanted = format!("{sha}^{{commit}}");
        if git.raw(cwd, &["cat-file", "-e", &wanted]).await?.code != 0 {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The branch name `origin/<name>` names, from a full `refs/remotes/origin/<name>`.
fn on_origin(output: &Output) -> Option<String> {
    (output.code == 0)
        .then(|| trimmed(output))
        .and_then(|full| full.strip_prefix("refs/remotes/origin/").map(str::to_owned))
        .filter(|name| !name.is_empty() && name != "HEAD")
}

/// The parent's local, upstream and default branches are never published work to retire.
async fn protected_on_origin(git: &Git, cwd: &str) -> Result<Vec<String>, Fault> {
    let symbolic = git
        .raw(cwd, &["symbolic-ref", "--short", "-q", "HEAD"])
        .await?;
    let own = Some(trimmed(&symbolic)).filter(|name| symbolic.code == 0 && !name.is_empty());
    let tracked = match &own {
        Some(own) => {
            let upstream = format!("{own}@{{upstream}}");
            let args = ["rev-parse", "--symbolic-full-name", &upstream];
            on_origin(&git.raw(cwd, &args).await?)
        }
        None => None,
    };
    let default = on_origin(
        &git.raw(cwd, &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"])
            .await?,
    );
    Ok([tracked, default, own].into_iter().flatten().collect())
}

/// Only the separate publication operation calls this. Require its exact
/// accepted tip on origin/dev, and delete with a lease on that tip.
pub(super) async fn drop_landed_remote(
    git: &Git,
    cwd: &str,
    branch: &str,
    accepted_on_dev: &str,
) -> Result<Option<RemoteCopy>, Fault> {
    let remotes = git.raw(cwd, &["remote"]).await?;
    if !remotes
        .text()
        .split('\n')
        .any(|name| js_trim(name) == ORIGIN)
    {
        return Ok(None);
    }
    let kept = |outcome: RemoteOutcome, why: String| -> Result<Option<RemoteCopy>, Fault> {
        Ok(Some(RemoteCopy {
            outcome,
            message: format!("Its copy on origin ({branch}) stays: {why}."),
        }))
    };
    if super::permanent_branch(git, cwd, branch).await? {
        return kept(
            RemoteOutcome::Base,
            "permanent integration or release branch".to_owned(),
        );
    }
    // Judged by what `ls-remote`/`fetch` read, deleted by what `push` reaches: when those differ, an identical tip at
    // the push destination says nothing of its base there.
    let urls = |push: bool| async move {
        let mut args = vec!["remote", "get-url", "--all"];
        if push {
            args.push("--push");
        }
        args.push(ORIGIN);
        git.raw(cwd, &args).await.map(|out| {
            let mut list: Vec<String> = out
                .text()
                .split('\n')
                .map(js_trim)
                .filter(|url| !url.is_empty())
                .map(str::to_owned)
                .collect();
            list.sort();
            list
        })
    };
    // Several `url`s: git fetches from the first and pushes to every one, so one URL each way, the same, or keep.
    let (fetch_urls, push_urls) = (urls(false).await?, urls(true).await?);
    let push_elsewhere = fetch_urls.len() != 1 || fetch_urls != push_urls;
    if !super::agent_branch(branch) {
        return kept(RemoteOutcome::Base, "not an agent work branch".to_owned());
    }
    let primary = read::primary_root(git, cwd).await?;
    let protected = protected_on_origin(git, &primary).await?;
    let copy = format!("refs/heads/{branch}");
    let base = "dev";
    let base_ref = "refs/heads/dev";
    let wanted = [copy.as_str(), base_ref];
    let tips = match remote_tips(git, cwd, &wanted).await? {
        Ok(tips) => tips,
        Err(words) => {
            return kept(
                RemoteOutcome::Failed,
                format!("origin could not be read ({words})"),
            );
        }
    };
    let Some(tip) = tips.get(&copy).cloned() else {
        return Ok(None);
    };
    if accepted_on_dev != tip {
        return kept(
            RemoteOutcome::Moved,
            "it no longer holds the accepted work tip".to_owned(),
        );
    }
    if push_elsewhere {
        return kept(
            RemoteOutcome::PushElsewhere,
            "origin pushes to another URL than it is read from".to_owned(),
        );
    }
    if protected.iter().any(|name| name == branch) {
        return kept(
            RemoteOutcome::Base,
            "it is the branch work lands in".to_owned(),
        );
    }
    let Some(base_tip) = tips.get(base_ref).cloned() else {
        return kept(
            RemoteOutcome::NoBase,
            format!("origin has no {base} to judge it against"),
        );
    };
    if !both_present(git, cwd, &tip, &base_tip).await? {
        let args = [
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            ORIGIN,
            base_ref,
            &copy,
        ];
        if let Err(words) = over_network(git, cwd, &args).await? {
            return kept(
                RemoteOutcome::Failed,
                format!("origin could not be fetched ({words})"),
            );
        }
        if !both_present(git, cwd, &tip, &base_tip).await? {
            return kept(
                RemoteOutcome::Moved,
                "it moved on origin while it was judged".to_owned(),
            );
        }
    }
    if !contains(git, cwd, &base_tip, &tip).await? {
        let short = tip.get(..9).unwrap_or(&tip);
        return kept(
            RemoteOutcome::NotLanded,
            format!("{short} is not in origin/{base}"),
        );
    }
    let lease = format!("--force-with-lease={copy}:{tip}");
    let delete = format!(":{copy}");
    let refused =
        match over_network(git, cwd, &["push", "--porcelain", &lease, ORIGIN, &delete]).await? {
            Ok(_) => {
                return Ok(Some(RemoteCopy {
                    outcome: RemoteOutcome::Deleted,
                    message: format!(
                        "Its copy on origin ({branch}) had landed in origin/{base} and was deleted."
                    ),
                }));
            }
            Err(words) => words,
        };
    match remote_tips(git, cwd, &[copy.as_str()]).await? {
        Ok(now) if now.get(&copy) != Some(&tip) => kept(
            RemoteOutcome::Moved,
            "it moved on origin after it was judged landed".to_owned(),
        ),
        Ok(_) => kept(
            RemoteOutcome::Refused,
            format!("origin refused to delete it ({refused})"),
        ),
        Err(_) => kept(
            RemoteOutcome::Failed,
            format!("origin could not be reached ({refused})"),
        ),
    }
}

async fn removable_tip(
    git: &Git,
    worktree: &WorktreeRef,
    retiring_worker: bool,
) -> Result<Option<(String, Protect)>, Fault> {
    let (facts, tip, protect) = judge_landing(git, worktree, retiring_worker).await?;
    Ok(tip
        .filter(|_| facts.landed && facts.clean)
        .map(|tip| (tip, protect)))
}

/// A repository with an archive hook must run it under the host's supervisor before removal.
#[derive(Serialize)]
#[serde(untagged)]
pub enum ArchiveRemoval {
    Hook { archive: bool },
    Finished(Option<SafeRemoval>),
}

pub async fn remove_or_archive(
    git: &Git,
    worktree: &WorktreeRef,
    keep_branch: bool,
    script: Option<&str>,
) -> Result<ArchiveRemoval, Fault> {
    if let Some(script) = script
        && super::seed::find_hook(&worktree.base_cwd, &worktree.path, script).is_some()
    {
        return Ok(if removable_tip(git, worktree, false).await?.is_some() {
            ArchiveRemoval::Hook { archive: true }
        } else {
            ArchiveRemoval::Finished(None)
        });
    }
    Ok(ArchiveRemoval::Finished(
        remove_safe(git, worktree, keep_branch, None).await?,
    ))
}

/// Remove an agent session's worktree and its branch, losing nothing: only a registered linked worktree of the
/// repository at `base_cwd`, still on its branch at the tip judged, with no uncommitted or untracked file and whose
/// work has landed in the parent's HEAD or upstream goes (another clone's worktree at a reused path never does).
/// `judge_landing` is the one judge of landed; the branch goes with `update-ref -d` against the tip it judged, never
/// `branch -d`. Remote deletion requires separate authorization. A protected local file or submodule keeps the tree.
pub async fn remove_safe(
    git: &Git,
    worktree: &WorktreeRef,
    keep_branch: bool,
    saved_dir: Option<&str>,
) -> Result<Option<SafeRemoval>, Fault> {
    remove_landed(git, worktree, keep_branch, saved_dir, false, &|| true).await
}

/// Called only for a retired worker, under the host's removal claim. Its
/// managed branch must have landed before ignored output is disposable.
/// `go` can still keep the folder until git deletes it.
pub async fn retire_worker(
    git: &Git,
    worktree: &WorktreeRef,
    saved_dir: Option<&str>,
    go: crate::disk::removal::Go<'_>,
) -> Result<Option<SafeRemoval>, Fault> {
    remove_landed(git, worktree, false, saved_dir, true, go).await
}

async fn remove_landed(
    git: &Git,
    worktree: &WorktreeRef,
    keep_branch: bool,
    saved_dir: Option<&str>,
    retiring_worker: bool,
    go: crate::disk::removal::Go<'_>,
) -> Result<Option<SafeRemoval>, Fault> {
    let Some((tip, protect)) = removable_tip(git, worktree, retiring_worker).await? else {
        return Ok(None);
    };
    let expected = crate::disk::Expected {
        repo: &worktree.base_cwd,
        on: Some((&worktree.branch, &tip)),
    };
    let Some(removed) =
        crate::disk::removal::remove_linked(git, &worktree.path, &expected, saved_dir, protect, go)
            .await?
    else {
        return Ok(None);
    };
    let reference = format!("refs/heads/{}", worktree.branch);
    let removal = if keep_branch
        || retiring_worker
            && !worker_integrated(git, &removed.primary, &worktree.branch, &tip).await?
    {
        Removal::BranchKept
    } else {
        delete_at(git, &removed.primary, &reference, &tip).await?
    };
    if retiring_worker {
        super::worktree::prune_retired(git, &removed.primary).await?;
    }
    Ok(Some(SafeRemoval {
        removal,
        remote: None,
    }))
}

/// A worktree an open just made and nobody used, as its `prepare` hears of it.
#[derive(Serialize)]
pub struct Discardable {
    worktree: super::orphans::Orphan,
    tip: String,
}

/// Whether the worktree is one nobody used: its branch's reflog holds just the entry that created it and its HEAD is
/// still there. Its real path, the repository's main checkout (`/^worktree (.+)$/m` of git's list) and that tip.
pub async fn discard_check(
    git: &Git,
    worktree: &WorktreeRef,
) -> Result<Option<Discardable>, Fault> {
    let reference = format!("refs/heads/{}", worktree.branch);
    let log = git
        .raw(
            &worktree.base_cwd,
            &["reflog", "show", "--format=%H", &reference],
        )
        .await?;
    if log.code != 0 {
        return Ok(None);
    }
    let text_out = log.text();
    let entries: Vec<&str> = text_out
        .split('\n')
        .filter(|line| !line.is_empty())
        .collect();
    let &[tip] = entries.as_slice() else {
        return Ok(None);
    };
    let head = or_none(text(git, &worktree.path, &["rev-parse", "HEAD"]).await)?;
    if head.as_deref() != Some(tip) {
        return Ok(None);
    }
    let listed = text(
        git,
        &worktree.base_cwd,
        &["worktree", "list", "--porcelain"],
    )
    .await?;
    let repo = parse::first_worktree(&listed)
        .unwrap_or(&worktree.base_cwd)
        .to_owned();
    let wanted = worktree.path.clone();
    let path = blocking(move || real(&wanted).unwrap_or(wanted)).await?;
    Ok(Some(Discardable {
        worktree: super::orphans::Orphan::untouched(path, repo, worktree.branch.clone()),
        tip: tip.to_owned(),
    }))
}

/// The removal `discard_check` cleared: the worktree without `--force`, then the branch against the tip it read.
/// None when the worktree stayed.
pub async fn discard_remove(
    git: &Git,
    worktree: &WorktreeRef,
    tip: &str,
) -> Result<Option<Removal>, Fault> {
    // The one removal: ignored files no other copy holds (an edited seeded `.env`) and anything else it would lose keep
    // it, and so does a worktree that is not this repository's, or no longer on its branch at the tip `discard_check` read.
    let on = Some((worktree.branch.as_str(), tip));
    let Some(primary) = remove_linked(git, &worktree.base_cwd, &worktree.path, on, None).await?
    else {
        return Ok(None);
    };
    let reference = format!("refs/heads/{}", worktree.branch);
    Ok(Some(delete_at(git, &primary, &reference, tip).await?))
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum Merged {
    Done {
        merged: bool,
        sha: String,
        summary: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        remote: Option<RemoteCopy>,
    },
    Conflict {
        merged: bool,
        reason: &'static str,
        files: Vec<String>,
        predicted: bool,
    },
}

impl Merged {
    fn conflict(files: Vec<String>, predicted: bool) -> Self {
        Self::Conflict {
            merged: false,
            reason: "conflict",
            files,
            predicted,
        }
    }
}

/// `git merge --no-ff` of the branch into the parent checkout's current branch `base_branch`, with a merge commit
/// that names `label`. One that fails is aborted, so the parent's checkout is never left half merged: with conflicted
/// files it is a conflict, else a `branch_error` with git's words. A local merge never changes a remote.
pub async fn merge(
    git: &Git,
    worktree: &WorktreeRef,
    base_branch: &str,
    label: &str,
) -> Result<Merged, Fault> {
    let labelled = if label.is_empty() {
        String::new()
    } else {
        format!(" ({label})")
    };
    let message = format!("Merge {} into {base_branch}{labelled}", worktree.branch);
    let cwd = &worktree.base_cwd;
    if git
        .raw(cwd, &["symbolic-ref", "--quiet", "HEAD"])
        .await?
        .text()
        .trim()
        == "refs/heads/main"
        && super::momo_origin(git, cwd).await?
    {
        return Err(branch_error(
            "Momo main is release-only; merge work in the dev integration checkout.".to_owned(),
        ));
    }
    let args = [
        "merge",
        "--no-ff",
        "--no-edit",
        "-m",
        &message,
        &worktree.branch,
    ];
    let result = git.run(cwd, &args, slow()).await?;
    if result.code != 0 {
        let conflicted = git
            .raw(cwd, &["diff", "--name-only", "--diff-filter=U"])
            .await?;
        let files: Vec<String> = conflicted
            .text()
            .split('\n')
            .filter(|file| !file.is_empty())
            .map(str::to_owned)
            .collect();
        git.raw(cwd, &["merge", "--abort"]).await?;
        if !files.is_empty() {
            return Ok(Merged::conflict(files, false));
        }
        let stderr = js_trim(&result.stderr);
        let reason = if stderr.is_empty() {
            format!("exit {}", result.code)
        } else {
            stderr.to_owned()
        };
        return Err(branch_error(format!("git merge failed: {reason}")));
    }
    let sha = text(git, cwd, &["rev-parse", "--short", "HEAD"]).await?;
    let summary = text(git, cwd, &["diff", "--shortstat", "HEAD~1", "HEAD"]).await?;
    Ok(Merged::Done {
        merged: true,
        sha,
        summary,
        remote: None,
    })
}

// ---- the rules over facts and diffs a merge and the compare's judge read (were `branches.ts`'s) ---------------------

/// `text.length`: UTF-16 units.
fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// Why a merge of this branch cannot go ahead (what it would lose or tangle), or None.
pub fn merge_problem(worktree: &WorktreeRef, facts: &BranchFacts) -> Option<String> {
    let Some(base) = facts.base_branch.as_deref().filter(|base| !base.is_empty()) else {
        return Some(format!(
            "The parent checkout ({}) is on a detached HEAD; check out a branch there first.",
            worktree.base_cwd
        ));
    };
    if facts.uncommitted > 0 {
        return Some(format!(
            "{} has {} uncommitted file(s) in {}; ask that session to commit them first (momo_session_send).",
            worktree.branch, facts.uncommitted, worktree.path
        ));
    }
    if facts.base_uncommitted > 0 {
        return Some(format!(
            "{} has {} uncommitted file(s); commit or stash them first so the merge cannot mix with them.",
            worktree.base_cwd, facts.base_uncommitted
        ));
    }
    if !facts.has_merge_work() {
        return Some(format!(
            "{} has nothing to merge into {base}.",
            worktree.branch
        ));
    }
    None
}

/// The `diff --git` header's path; the header itself when it is quoted or odd.
fn section_path(section: &str) -> String {
    let header = match section.find('\n') {
        Some(at) if at > 0 => &section[..at],
        _ => section,
    };
    if let Some(both) = header.strip_prefix("diff --git a/") {
        let count = both.chars().count();
        if count >= 5 && (count - 3) % 2 == 0 {
            let half = (count - 3) / 2;
            let middle = both
                .char_indices()
                .nth(half)
                .map_or(both.len(), |(at, _)| at);
            let (first, rest) = both.split_at(middle);
            if let Some(second) = rest.strip_prefix(" b/")
                && first == second
                && !first.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
            {
                return first.to_owned();
            }
        }
    }
    header
        .strip_prefix("diff --git ")
        .unwrap_or(header)
        .to_owned()
}

/// Where JavaScript's multiline `^` matches: the start, and after a line terminator.
fn line_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(0).chain(text.char_indices().filter_map(|(at, c)| {
        matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}').then_some(at + c.len_utf8())
    }))
}

/// `diff.split(/^(?=diff --git )/m)`.
fn diff_sections(diff: &str) -> Vec<&str> {
    let mut cuts: Vec<usize> = line_starts(diff)
        .filter(|at| *at > 0 && diff[*at..].starts_with("diff --git "))
        .collect();
    cuts.dedup();
    let mut sections = Vec::new();
    let mut from = 0;
    for at in cuts {
        sections.push(&diff[from..at]);
        from = at;
    }
    sections.push(&diff[from..]);
    sections
}

/// `section.match(/[^\n]*\n|[^\n]+$/g)`: its lines, each with its newline.
fn section_lines(section: &str) -> Vec<&str> {
    section.split_inclusive('\n').collect()
}

/// Cut a unified diff to about `chars` characters, fairly across files: each file gets an equal share, and what a
/// small file does not use goes to the larger ones. A cut file ends at a line boundary with one line saying how many
/// lines went. `omitted` counts the characters of the diff left out.
pub fn bound_diff(diff: &str, chars: usize) -> (String, usize) {
    if chars == 0 {
        return (String::new(), utf16_len(diff));
    }
    if utf16_len(diff) <= chars {
        return (diff.to_owned(), 0);
    }
    let sections = diff_sections(diff);
    let mut order: Vec<(usize, usize)> = sections
        .iter()
        .enumerate()
        .map(|(index, section)| (index, utf16_len(section)))
        .collect();
    order.sort_by_key(|(_, size)| *size);
    let mut shares = vec![0usize; sections.len()];
    let mut remaining = chars;
    for (rank, (index, size)) in order.iter().enumerate() {
        let share = remaining / (order.len() - rank);
        shares[*index] = (*size).min(share);
        remaining -= shares[*index];
    }
    let mut out = String::new();
    let mut omitted = 0;
    for (index, section) in sections.iter().enumerate() {
        let share = shares[index];
        if utf16_len(section) <= share {
            out.push_str(section);
            continue;
        }
        let lines = section_lines(section);
        let path = section_path(section);
        let marker = |left: usize| {
            format!(
                "… {left} more line{} of {path} left out\n",
                if left == 1 { "" } else { "s" }
            )
        };
        // Reserve the longest the marker can be (every line left out) so the cut file stays within its share.
        let mut budget = share as i64 - utf16_len(&marker(lines.len())) as i64;
        let mut kept = 0;
        while kept < lines.len() && (utf16_len(lines[kept]) as i64) <= budget {
            budget -= utf16_len(lines[kept]) as i64;
            out.push_str(lines[kept]);
            kept += 1;
        }
        omitted += lines[kept..]
            .iter()
            .map(|line| utf16_len(line))
            .sum::<usize>();
        out.push_str(&marker(lines.len() - kept));
    }
    (out, omitted)
}

#[cfg(test)]
pub mod tests {
    use serde_json::Value;

    use super::*;
    use crate::git::scm::test_support::sh;

    #[test]
    fn a_partial_listing_cannot_release_a_branch() {
        let mut linked = Output {
            code: 0,
            stdout: b"worktree /main\0branch refs/heads/main\0\0".to_vec(),
            stderr: String::new(),
            truncated: true,
        };
        let agent = "refs/heads/momo/agent/example";
        assert!(!unused_by_checkouts(&linked, agent));
        linked.truncated = false;
        assert!(unused_by_checkouts(&linked, agent));
        assert!(!unused_by_checkouts(&linked, "refs/heads/main"));
    }

    /// Rows captured from the TypeScript (`parseNumstat`, `dirtiness`, the `cherry`, `patch-id` and `merge-tree -z`
    /// reads, `parseWorktreeList`, `classifyOrphan`) before it was deleted.
    pub fn captured(table: &str) -> Vec<Value> {
        let rows: Value = serde_json::from_str(include_str!("branches-captured.json")).unwrap();
        rows[table].as_array().unwrap().clone()
    }

    #[test]
    fn reads_numstat_and_status_counts_as_the_typescript_did() {
        for row in captured("numstat") {
            let expected: Vec<FileChange> = serde_json::from_value(row[1].clone()).unwrap();
            assert_eq!(numstat(row[0].as_str().unwrap()), expected, "{}", row[0]);
        }
        for row in captured("dirtiness") {
            let expected: Dirt = serde_json::from_value(row[1].clone()).unwrap();
            assert_eq!(count_dirt(row[0].as_str().unwrap()), expected, "{}", row[0]);
        }
    }

    #[test]
    fn reads_merge_tree_output_as_the_typescript_did() {
        for row in captured("conflicts") {
            let expected: Vec<String> = serde_json::from_value(row[1].clone()).unwrap();
            assert_eq!(conflicted(row[0].as_str().unwrap()), expected);
        }
    }

    fn commit(dir: &std::path::Path, file: &str) {
        std::fs::write(dir.join(file), file).unwrap();
        sh(dir, &["add", file]);
        sh(dir, &["commit", "-qm", file]);
    }

    #[tokio::test]
    async fn fork_comparison_does_not_block_a_merge_into_the_parent() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("base");
        crate::git::repo_at(&main);
        sh(&main, &["checkout", "-qb", "feat"]);
        commit(&main, "feature");
        let tree = WorktreeRef {
            path: dir.path().join("worker").to_string_lossy().into_owned(),
            branch: "worker".into(),
            base_cwd: main.to_string_lossy().into_owned(),
        };
        sh(
            &main,
            &["worktree", "add", "-qb", "worker", &tree.path, "feat"],
        );
        commit(std::path::Path::new(&tree.path), "work");
        sh(&main, &["checkout", "-q", "main"]);
        sh(&main, &["branch", "-f", "feat", "worker"]);

        let git = crate::git::run::test_support::git();
        let branch = facts(&git, &tree).await.unwrap();
        assert_eq!(branch.comparison_base(), Some("feat"));
        assert_eq!(branch.commits_ahead, 0);
        assert!(!branch.merged);
        assert_eq!(merge_problem(&tree, &branch), None);
        assert!(matches!(
            merge_check(&git, &tree).await,
            Ok(MergeCheck::Ready { .. })
        ));

        sh(&main, &["checkout", "-q", "feat"]);
        let landed = facts(&git, &tree).await.unwrap();
        assert!(landed.merged);
        assert_eq!(
            merge_problem(&tree, &landed).as_deref(),
            Some("worker has nothing to merge into feat.")
        );
    }

    #[tokio::test]
    async fn comparison_excludes_history_before_the_workers_fork_on_a_stale_parent() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("base");
        crate::git::repo_at(&main);
        sh(&main, &["branch", "test"]);
        for n in 0..=MAX_FILES {
            std::fs::write(main.join(format!("inherited-{n}")), "base").unwrap();
        }
        sh(&main, &["add", "."]);
        sh(&main, &["commit", "-qm", "upstream"]);
        let tree = WorktreeRef {
            path: dir.path().join("worker").to_string_lossy().into_owned(),
            branch: "momo/agent/topic".into(),
            base_cwd: main.to_string_lossy().into_owned(),
        };
        sh(&main, &["branch", "--no-track", &tree.branch, "main"]);
        sh(&main, &["worktree", "add", "-q", &tree.path, &tree.branch]);
        let fork = sh(&main, &["rev-parse", "main"]);
        commit(&main, "later");
        sh(&main, &["checkout", "-q", "test"]);
        let git = crate::git::run::test_support::git();
        let worker = std::path::Path::new(&tree.path);
        commit(worker, "work");
        let branch = facts(&git, &tree).await.unwrap();
        assert_eq!((branch.commits_ahead, branch.files.len()), (1, 1));
        assert_eq!(branch.commits_behind, 1);
        assert_eq!(branch.files[0].path, "work");
        assert!(!branch.merged && !branch.files_truncated);
        assert_eq!(branch.base_branch.as_deref(), Some("test"));
        assert_eq!(branch.comparison_base(), Some("main"));
        let board = ReviewPass::default().read(&git, &tree, None).await.unwrap();
        assert_eq!(board, ReviewFacts::from(branch));
        let shown = evidence(&git, &tree, 4096).await.unwrap();
        assert!(shown.diff.contains("+work") && !shown.diff.contains("inherited-"));
        assert_eq!(shown.diff_omitted, 0);

        // A reused name cannot take the comparison away from the recorded fork.
        sh(&main, &["branch", "-f", "main", "test"]);
        let moved = facts(&git, &tree).await.unwrap();
        assert_eq!(moved.comparison_base(), Some(&fork[..12]));
        assert_eq!((moved.commits_ahead, moved.files.len()), (1, 1));
        // Once rebased off that fork, even the recorded commit is no longer evidence.
        sh(worker, &["rebase", "--onto", "test", &fork]);
        let rebased = facts(&git, &tree).await.unwrap();
        assert_eq!(rebased.comparison_base(), Some("test"));
        assert_eq!((rebased.commits_ahead, rebased.files.len()), (1, 1));
    }

    #[tokio::test]
    async fn review_reads_ancestry_once_for_the_whole_family_and_never_reads_a_reflog() {
        use crate::git::{repo_at, run::test_support};
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("base");
        repo_at(&main);
        let mut trees = Vec::new();
        for n in 0..16 {
            let tree = WorktreeRef {
                path: dir
                    .path()
                    .join(format!("worker-{n}"))
                    .to_string_lossy()
                    .into_owned(),
                branch: format!("momo/agent/{n}"),
                base_cwd: main.to_string_lossy().into_owned(),
            };
            sh(&main, &["worktree", "add", "-qb", &tree.branch, &tree.path]);
            trees.push(tree);
        }
        commit(&main, "next");
        let trace = dir.path().join("trace.json");
        let mut runner = test_support::runner();
        runner.env.insert(
            "GIT_TRACE2_EVENT".into(),
            trace.to_string_lossy().into_owned(),
        );
        let git = Git::new(runner, crate::server::Scope::detached());
        let pass = ReviewPass::default();
        let stamp = ReviewParent {
            head: "ref: refs/heads/main".into(),
            files: vec![],
        };
        for tree in &trees {
            let result = pass.read(&git, tree, Some(&stamp)).await.unwrap();
            assert!(result.merged && result.uncommitted == 0 && result.files == 0);
        }
        let trace = std::fs::read_to_string(trace).unwrap();
        let starts: Vec<_> = trace
            .lines()
            .filter(|line| line.contains(r#""event":"start""#))
            .collect();
        // Only local changes require reading the individual checkouts. The four base
        // commands and one ancestry command serve the entire pass, even serially.
        assert_eq!(
            starts
                .iter()
                .filter(|line| line.contains(r#""status""#))
                .count(),
            trees.len()
        );
        assert_eq!(starts.len(), 5 + trees.len(), "{starts:?}");
        assert!(starts.iter().all(|line| !line.contains("reflog")));

        let tree = &trees[0];
        let path = std::path::Path::new(&tree.path);
        let compare = || async {
            let board = ReviewPass::default().read(&git, tree, None).await.unwrap();
            assert_eq!(board, ReviewFacts::from(facts(&git, tree).await.unwrap()));
        };
        commit(path, "unmerged");
        compare().await;
        std::fs::write(path.join("README.md"), "edited").unwrap();
        std::fs::write(path.join("untracked"), "new").unwrap();
        compare().await;
        sh(&main, &["merge", "-q", "--squash", &tree.branch]);
        sh(&main, &["commit", "-qm", "squash"]);
        compare().await;
    }

    #[tokio::test]
    async fn counts_the_commits_a_branch_is_behind_where_it_lands() {
        let dir = std::env::temp_dir().join(format!("momo-core-behind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let main = dir.join("main");
        std::fs::create_dir_all(&main).unwrap();
        sh(&main, &["init", "-q", "-b", "main"]);
        commit(&main, "one");
        let at = |name: &str, branch: &str| WorktreeRef {
            path: dir.join(name).to_string_lossy().into_owned(),
            branch: branch.to_owned(),
            base_cwd: main.to_string_lossy().into_owned(),
        };
        let git = crate::git::run::test_support::git();
        let child = at("a", "omp/agent/a");
        sh(
            &main,
            &["worktree", "add", "-q", &child.path, "-b", &child.branch],
        );
        let fresh = facts(&git, &child).await.unwrap();
        assert_eq!(fresh.commits_behind, 0, "made from HEAD");

        commit(std::path::Path::new(&child.path), "work");
        for file in ["two", "three", "four"] {
            commit(&main, file);
        }
        let behind = facts(&git, &child).await.unwrap();
        assert_eq!(
            (behind.merged, behind.commits_ahead, behind.commits_behind),
            (false, 1, 3)
        );

        sh(
            &main,
            &["merge", "-q", "--no-ff", "--no-edit", &child.branch],
        );
        let merged = facts(&git, &child).await.unwrap();
        assert_eq!((merged.merged, merged.commits_behind), (true, 0));

        // A worktree made from an older base starts behind, though its untouched tip reads as landed.
        let late = at("b", "omp/agent/b");
        sh(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                &late.path,
                "-b",
                &late.branch,
                "HEAD~2",
            ],
        );
        let late = facts(&git, &late).await.unwrap();
        assert_eq!((late.merged, late.commits_behind), (true, 3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A range from a commit to itself is empty: it counts 0, and a commit is in its own history, with no git started
    /// for either (#786: every review of an untouched or squash-landed child ran `rev-list --count A..A`).
    #[tokio::test]
    async fn a_range_from_a_commit_to_itself_runs_no_git() {
        use crate::server::Scope;
        // A git that can never start: any run fails.
        let mut runner = crate::git::run::test_support::runner();
        runner.bin = std::env::temp_dir()
            .join("momo-no-such-git")
            .join("git")
            .to_string_lossy()
            .into_owned();
        let git = Git::new(runner, Scope::detached());
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let sha = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(commits_between(&git, &cwd, sha, sha).await, Ok(0));
        assert_eq!(contains(&git, &cwd, sha, sha).await, Ok(true));
        let sha256 = "0123456789abcdef".repeat(4);
        assert_eq!(commits_between(&git, &cwd, &sha256, &sha256).await, Ok(0));
        assert_eq!(contains(&git, &cwd, &sha256, &sha256).await, Ok(true));
        let other = "89abcdef0123456789abcdef0123456789abcdef";
        assert!(
            commits_between(&git, &cwd, sha, other).await.is_err(),
            "two commits still ask git"
        );
    }

    /// Only a commit id is known to name the same commit as itself: an empty or blank string, a ref, an abbreviated or
    /// overlong id or one with a letter past `f` goes to git as before, which refuses what names no commit (code 128).
    #[tokio::test]
    async fn the_same_string_skips_git_only_when_it_is_a_commit_id() {
        use crate::server::Scope;
        let mut runner = crate::git::run::test_support::runner();
        runner.bin = std::env::temp_dir()
            .join("momo-no-such-git")
            .join("git")
            .to_string_lossy()
            .into_owned();
        let git = Git::new(runner, Scope::detached());
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let not_ids = [
            String::new(),
            " ".to_owned(),
            "\n".to_owned(),
            "HEAD".to_owned(),
            "main".to_owned(),
            sha[..39].to_owned(),
            format!("{sha}0"),
            format!(" {}", &sha[1..]),
            format!("{}g", &sha[..39]),
            format!("{}0", "0123456789abcdef".repeat(4)),
        ];
        for name in &not_ids {
            assert!(
                commits_between(&git, &cwd, name, name).await.is_err(),
                "{name:?}..{name:?} goes to git"
            );
            assert!(
                contains(&git, &cwd, name, name).await.is_err(),
                "{name:?} in {name:?} goes to git"
            );
            assert!(!same_commit(name, name), "{name:?}");
        }
        assert!(same_commit(sha, sha));
        assert!(same_commit(&sha.to_uppercase(), &sha.to_uppercase()));
        assert!(
            !same_commit(sha, &sha.to_uppercase()),
            "git compares ids, not the strings: ask it"
        );
    }

    /// `facts` of an untouched branch (its tip is its merge base and where it lands) and of a squash-landed one (its
    /// tip is its own diff base) count no range from a commit to itself; a branch with work still counts its commits.
    #[cfg(unix)]
    #[tokio::test]
    async fn facts_of_untouched_and_squash_landed_branches_count_no_range_of_one_commit() {
        use crate::server::Scope;
        let dir = std::env::temp_dir().join(format!("momo-core-one-commit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let main = dir.join("main");
        std::fs::create_dir_all(&main).unwrap();
        sh(&main, &["init", "-q", "-b", "main"]);
        commit(&main, "one");
        let child = WorktreeRef {
            path: dir.join("a").to_string_lossy().into_owned(),
            branch: "omp/agent/a".to_owned(),
            base_cwd: main.to_string_lossy().into_owned(),
        };
        sh(
            &main,
            &["worktree", "add", "-q", &child.path, "-b", &child.branch],
        );
        // The real git behind a stand-in that writes down every command line it was given.
        let log = dir.join("argv");
        let mut runner = crate::git::run::test_support::runner();
        runner.bin = "/bin/sh".into();
        runner.args = vec![
            "-c".into(),
            format!(
                "printf '%s\\n' \"$*\" >> '{}'; exec git \"$@\"",
                log.display()
            ),
            "git".into(),
            "-c".into(),
            "core.quotepath=false".into(),
            "-c".into(),
            "color.ui=false".into(),
        ];
        let git = Git::new(runner, Scope::detached());
        let ran = || {
            let lines = std::fs::read_to_string(&log).unwrap_or_default();
            let _ = std::fs::remove_file(&log);
            lines.lines().map(str::to_owned).collect::<Vec<_>>()
        };
        // `rev-list --count A..A`, `merge-base A A` or `merge-base --is-ancestor A A`: a question about one commit.
        let of_one_commit = |lines: &[String]| -> Vec<String> {
            lines
                .iter()
                .filter(|line| {
                    let words: Vec<&str> = line.split_whitespace().collect();
                    match words[words.len().saturating_sub(3)..] {
                        [_, "--count", range] => {
                            range.split_once("..").is_some_and(|(from, to)| from == to)
                        }
                        ["merge-base" | "--is-ancestor", one, other] => one == other,
                        _ => false,
                    }
                })
                .cloned()
                .collect()
        };

        let untouched = facts(&git, &child).await.unwrap();
        assert_eq!(
            (
                untouched.merged,
                untouched.commits_ahead,
                untouched.commits_behind
            ),
            (true, 0, 0)
        );
        let lines = ran();
        assert!(!lines.is_empty(), "the stand-in wrote down its gits");
        assert_eq!(of_one_commit(&lines), Vec::<String>::new());

        commit(std::path::Path::new(&child.path), "work");
        sh(&main, &["merge", "--squash", "-q", &child.branch]);
        sh(&main, &["commit", "-qm", "squashed"]);
        let squashed = facts(&git, &child).await.unwrap();
        assert_eq!(
            (
                squashed.merged,
                squashed.commits_ahead,
                squashed.commits_behind
            ),
            (true, 0, 0)
        );
        assert_eq!(of_one_commit(&ran()), Vec::<String>::new());

        commit(std::path::Path::new(&child.path), "more");
        // A squash keeps none of the branch's commits in the base's history: both still count.
        let working = facts(&git, &child).await.unwrap();
        assert_eq!((working.merged, working.commits_ahead), (false, 2));
        let lines = ran();
        assert!(
            lines.iter().any(|line| line.contains("rev-list --count")),
            "a branch with work still counts it: {lines:?}"
        );
        assert_eq!(of_one_commit(&lines), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Children of one opener share a base: the review sweep reads them together, and their base's `git status` and
    /// refs run once for all of them, not once per child (#757). Nothing is kept after the run, and a joiner whose run
    /// failed under someone else's request reads for itself.
    #[cfg(unix)]
    #[tokio::test]
    async fn children_reading_one_base_at_once_share_one_run_of_it() {
        use crate::run::test_support::shell;
        use crate::server::Scope;
        let dir =
            std::env::temp_dir().join(format!("momo-core-base-flight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let calls = dir.join("calls");
        let up = dir.join("up");
        let cwd = dir.to_string_lossy().into_owned();
        // A stand-in git: counts each run, says it started, takes its time, prints one change and one new file.
        let stand_in = || {
            let mut runner = shell(60_000, 1 << 20);
            runner.args = vec![
                "-c".into(),
                format!(
                    "echo \"$0\" >> '{}'; touch '{}'; sleep 0.3; printf ' M a\\n?? b\\n'",
                    calls.display(),
                    up.display()
                ),
            ];
            runner
        };
        let runs = || {
            std::fs::read_to_string(&calls)
                .unwrap_or_default()
                .lines()
                .count()
        };
        let git = Git::new(stand_in(), Scope::detached());
        let dirt = Dirt {
            tracked: 1,
            untracked: 1,
        };

        let read = crate::run::join_all((0..4).map(|_| base_dirtiness(&git, &cwd)).collect()).await;
        assert!(read.iter().all(|one| one.as_ref() == Ok(&dirt)), "{read:?}");
        assert_eq!(runs(), 1, "four children, one status of their base");
        base_dirtiness(&git, &cwd).await.unwrap();
        assert_eq!(runs(), 2, "a read after the run ran again");

        let before = runs();
        let bases = crate::run::join_all((0..4).map(|_| read_base(&git, &cwd)).collect()).await;
        assert!(bases.iter().all(Result::is_ok));
        let one_read = runs() - before;
        let before = runs();
        read_base(&git, &cwd).await.unwrap();
        assert_eq!(
            runs() - before,
            one_read,
            "four children read the base's refs as one does"
        );

        let scope = Scope::detached();
        let cancelled = Git::new(stand_in(), scope.clone());
        let _ = std::fs::remove_file(&up);
        let before = runs();
        let (first, joined, ()) = tokio::join!(
            base_dirtiness(&cancelled, &cwd),
            async {
                tokio::task::yield_now().await;
                base_dirtiness(&git, &cwd).await
            },
            async {
                while !up.exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                scope.cancel();
            }
        );
        assert_eq!(first.unwrap_err(), Fault::cancelled());
        assert_eq!(joined.unwrap(), dirt, "the joiner read for itself");
        assert_eq!(runs() - before, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cancelled_merge_tree_has_exited_before_its_scratch_store_goes() {
        use crate::run::test_support::shell;
        use crate::server::Scope;
        let marker = std::env::temp_dir().join(format!("momo-core-scratch-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let scope = Scope::detached();
        let git = Git::new(shell(60_000, 1024), scope.clone());
        let scratch = Scratch::new().await.unwrap();
        let dir = scratch.0.clone();
        assert!(
            dir.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("momo-merge-tree-")
        );
        // The stand-in checks its store in its SIGTERM trap: the folder is there until it exited.
        let script = format!(
            "trap '[ -d \"$GIT_OBJECT_DIRECTORY\" ] && echo there > \"{marker}\"; exit 1' TERM; touch \"{marker}.up\"; while :; do sleep 0.05; done",
            marker = marker.display()
        );
        let started = format!("{}.up", marker.display());
        let args = [script.as_str()];
        let (outcome, ()) =
            tokio::join!(merge_tree(&git, "/", &args, &scratch, "/nowhere"), async {
                while !std::path::Path::new(&started).exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                scope.cancel();
            });
        assert_eq!(outcome.err().unwrap(), Fault::cancelled());
        assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "there");
        drop(scratch);
        assert!(!dir.exists());
        let _ = std::fs::remove_file(&marker);
        let _ = std::fs::remove_file(started);
    }
    /// A bare `origin` holding `main` and two clones of it, `a` and `b`, under a fresh real folder.
    fn two_clones(name: &str) -> std::path::PathBuf {
        use crate::disk::removal_tests_support::{real, run};
        let root = std::env::temp_dir().join(format!("momo-core-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("seed")).unwrap();
        let root = real(&root);
        let seed = root.join("seed");
        run(&seed, &["init", "-q", "-b", "main"]);
        std::fs::write(seed.join("a.txt"), "a\n").unwrap();
        run(&seed, &["add", "a.txt"]);
        run(&seed, &["commit", "-q", "-m", "base"]);
        run(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        run(&seed, &["remote", "add", "origin", "../origin.git"]);
        run(&seed, &["push", "-q", "origin", "main"]);
        run(&root, &["clone", "-q", "origin.git", "a"]);
        run(&root, &["clone", "-q", "origin.git", "b"]);
        root
    }

    fn on_origin(root: &std::path::Path, branch: &str) -> bool {
        let listed = crate::disk::removal_tests_support::run(
            &root.join("a"),
            &["ls-remote", "origin", &format!("refs/heads/{branch}")],
        );
        !listed.trim().is_empty()
    }

    /// Re-review B5: a recorded child worktree whose folder another clone now uses at the same path is not the child's:
    /// neither that clone's worktree nor its origin's branch of the same name goes.
    #[tokio::test]
    async fn a_safe_removal_never_takes_another_clones_worktree_at_the_recorded_path() {
        use crate::disk::removal_tests_support::run;
        let root = two_clones("reused-path");
        let (a, b) = (root.join("a"), root.join("b"));
        run(&b, &["push", "-q", "origin", "main:refs/heads/omp/agent/x"]);
        let path = root.join("child");
        let p = path.to_str().unwrap();
        run(
            &a,
            &["worktree", "add", "-q", "-b", "omp/agent/x", p, "main"],
        );
        let recorded = WorktreeRef {
            path: p.to_owned(),
            branch: "omp/agent/x".to_owned(),
            base_cwd: a.to_string_lossy().into_owned(),
        };
        run(&a, &["worktree", "remove", p]);
        run(&b, &["worktree", "add", "-q", "-b", "other", p, "main"]);
        let git = crate::git::run::test_support::git();
        let _ = remove_safe(&git, &recorded, true, None).await;
        assert!(
            path.join("a.txt").exists(),
            "the other clone's worktree went"
        );
        assert!(
            on_origin(&root, "omp/agent/x"),
            "the other clone's origin lost its branch"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Re-review B5: `keep_branch` keeps the branch, its copy on `origin` included.
    #[tokio::test]
    async fn a_safe_removal_that_keeps_the_branch_keeps_its_copy_on_origin() {
        use crate::disk::removal_tests_support::run;
        let root = two_clones("keep-remote");
        let a = root.join("a");
        let path = root.join("child");
        let p = path.to_str().unwrap();
        run(
            &a,
            &["worktree", "add", "-q", "-b", "omp/agent/y", p, "main"],
        );
        run(&a, &["push", "-q", "origin", "omp/agent/y"]);
        let worktree = WorktreeRef {
            path: p.to_owned(),
            branch: "omp/agent/y".to_owned(),
            base_cwd: a.to_string_lossy().into_owned(),
        };
        let git = crate::git::run::test_support::git();
        let removed = remove_safe(&git, &worktree, true, None).await.unwrap();
        assert_eq!(removed.map(|done| done.removal), Some(Removal::BranchKept));
        assert!(!path.exists());
        assert!(
            on_origin(&root, "omp/agent/y"),
            "keepBranch deleted origin's copy"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_detached_rebase_still_holds_its_worker_branch() {
        use crate::disk::removal_tests_support::run;
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        crate::git::repo_at(&repo);
        let worker = home.path().join("worker");
        let name = "momo/agent/rebasing";
        let reference = format!("refs/heads/{name}");
        run(
            &repo,
            &["worktree", "add", "-qb", name, worker.to_str().unwrap()],
        );
        let tip = run(&worker, &["rev-parse", "HEAD"]);
        run(&worker, &["checkout", "-q", "--detach"]);
        let admin = run(&worker, &["rev-parse", "--absolute-git-dir"]);
        let rebase = std::path::Path::new(admin.trim()).join("rebase-merge");
        std::fs::create_dir(&rebase).unwrap();
        std::fs::write(rebase.join("head-name"), &reference).unwrap();
        let git = crate::git::run::test_support::git();
        let repo = repo.to_str().unwrap();
        assert_eq!(
            delete_at(&git, repo, &reference, tip.trim()).await.unwrap(),
            Removal::BranchKept
        );
        assert!(has_branch(std::path::Path::new(repo), name));
    }

    #[tokio::test]
    async fn worker_retirement_never_trusts_rewritten_parentage() {
        use crate::disk::removal_tests_support::{repo_with, run};
        let home = tempfile::tempdir().unwrap();
        let branch = "momo/agent/unmerged";
        let (repo, tree) = repo_with(home.path(), "grafted", branch);
        let git = crate::git::run::test_support::git();
        let cwd = repo.to_str().unwrap();
        run(&tree, &["commit", "--allow-empty", "-qm", "only copy"]);
        let tip = run(&tree, &["rev-parse", "HEAD"]);
        let base = run(&repo, &["rev-parse", "main"]);
        run(&repo, &["config", "advice.graftFileDeprecated", "false"]);
        // A graft can make main appear to descend from the unmerged worker, even
        // with --no-replace-objects. Do not use that history to retire the ref.
        std::fs::write(
            repo.join(".git/info/grafts"),
            format!("{} {}\n{}\n", base.trim(), tip.trim(), tip.trim()),
        )
        .unwrap();
        assert!(
            !worker_integrated(&git, cwd, branch, tip.trim())
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn worker_builds_need_a_new_integrated_commit_on_the_exact_checked_out_branch() {
        use crate::disk::removal_tests_support::{repo_with, run};
        let root = tempfile::tempdir().unwrap();
        let branch = "momo/agent/new";
        let (base, tree) = repo_with(root.path(), "new", branch);
        let git = crate::git::run::test_support::git();
        let (repo, wt) = (base.to_str().unwrap(), tree.to_str().unwrap());
        let landed = async || integrated_worker_tip(&git, repo, wt, branch).await.unwrap();
        assert_eq!(
            landed().await,
            None,
            "a new checkout may already point to main"
        );
        run(&tree, &["commit", "--allow-empty", "-qm", "worker commit"]);
        assert_eq!(landed().await, None);
        let tip = run(&tree, &["rev-parse", "HEAD"]);
        run(&base, &["remote", "add", "origin", "."]);
        run(
            &base,
            &["update-ref", "refs/remotes/origin/dev", tip.trim()],
        );
        assert_eq!(landed().await.as_deref(), Some(tip.trim()));
        std::fs::write(base.join(".git/MERGE_HEAD"), &tip).unwrap();
        assert_eq!(landed().await, None, "unfinished merge");
        std::fs::remove_file(base.join(".git/MERGE_HEAD")).unwrap();
        run(&tree, &["checkout", "-qb", "other"]);
        assert_eq!(
            landed().await,
            None,
            "the checkout now belongs to a different branch"
        );
    }

    #[tokio::test]
    async fn worker_builds_follow_explicit_local_merges_without_broadening_retirement() {
        use crate::disk::removal_tests_support::{repo_with, run};
        for style in ["--ff-only", "--no-ff"] {
            let root = tempfile::tempdir().unwrap();
            let branch = "momo/agent/custom";
            let (base, tree) = repo_with(root.path(), "custom", branch);
            let git = crate::git::run::test_support::git();
            let (repo, wt) = (base.to_str().unwrap(), tree.to_str().unwrap());
            let landed = async || integrated_worker_tip(&git, repo, wt, branch).await.unwrap();
            run(&tree, &["commit", "--allow-empty", "-qm", "worker"]);
            let tip = run(&tree, &["rev-parse", "HEAD"]);
            run(&base, &["checkout", "-qb", "local-copy", branch]);
            assert_eq!(landed().await, None, "a local copy is not a merge");
            run(&base, &["checkout", "-qb", "release/qa", "main"]);
            run(&base, &["merge", "--no-edit", style, branch]);
            run(&base, &["commit", "--allow-empty", "-qm", "later work"]);
            assert_eq!(landed().await.as_deref(), Some(tip.trim()), "{style}");
            assert!(
                !worker_integrated(&git, repo, branch, tip.trim())
                    .await
                    .unwrap()
            );
            run(&base, &["checkout", "-q", "main"]);
            assert_eq!(landed().await.as_deref(), Some(tip.trim()), "relaunch");
            run(&base, &["branch", "-f", "release/qa", "main"]);
            assert_eq!(landed().await, None, "a reset must invalidate old evidence");
        }
    }

    #[tokio::test]
    async fn worker_retirement_uses_fetched_integration_refs_even_when_local_branches_lag() {
        use crate::disk::removal_tests_support::{repo_with, run};
        let root = tempfile::tempdir().unwrap();
        let worker = "momo/agent/integration";
        let (repo, tree) = repo_with(root.path(), "integration", worker);
        let git = crate::git::run::test_support::git();
        let cwd = repo.to_str().unwrap();
        run(&repo, &["branch", "dev"]);
        run(&repo, &["remote", "add", "origin", "."]);
        run(&repo, &["remote", "add", "central", "."]);
        run(&repo, &["update-ref", "refs/remotes/origin/test", "main"]);
        run(&repo, &["remote", "set-head", "origin", "test"]);
        run(
            &tree,
            &["commit", "--allow-empty", "-qm", "integrated later"],
        );
        let tip = run(&tree, &["rev-parse", "HEAD"]);
        let tip = tip.trim();
        let integrated = async || worker_integrated(&git, cwd, worker, tip).await.unwrap();
        assert!(!integrated().await);
        for base in [
            "refs/remotes/origin/dev",
            "refs/remotes/origin/main",
            "refs/remotes/origin/test",
            "refs/remotes/central/main",
        ] {
            run(&repo, &["update-ref", base, tip]);
            if base.starts_with("refs/remotes/central/") {
                assert!(!integrated().await, "unrelated remote");
                run(&repo, &["branch", "--set-upstream-to=central/main", "dev"]);
            }
            assert!(
                worker_bases(&git, cwd)
                    .await
                    .unwrap()
                    .iter()
                    .any(|r| r == base),
                "{base}"
            );
            assert!(integrated().await, "{base}");
            run(&repo, &["update-ref", base, "main"]);
            assert!(!integrated().await, "recheck after {base} moved");
        }
    }

    /// #1337: a push to a branch of another name read as a merge, for the worker that tracks it and for every worker
    /// once local `dev` tracks it.
    #[tokio::test]
    async fn a_tracked_branch_of_another_name_never_proves_a_merge() {
        use crate::disk::removal_tests_support::{repo_with, run};
        let root = tempfile::tempdir().unwrap();
        let worker = "momo/agent/feature";
        let (repo, tree) = repo_with(root.path(), "feature", worker);
        let git = crate::git::run::test_support::git();
        let cwd = repo.to_str().unwrap();
        let upstream = "refs/remotes/team/release/qa";
        run(&repo, &["remote", "add", "team", "."]);
        run(&repo, &["branch", "dev"]);
        run(&tree, &["commit", "--allow-empty", "-qm", "feature"]);
        let tip = run(&tree, &["rev-parse", "HEAD"]);
        let tip = tip.trim();
        run(&repo, &["update-ref", upstream, tip]);
        for tracking in [worker, "dev"] {
            let set = "--set-upstream-to=team/release/qa";
            run(&repo, &["branch", set, tracking]);
            let bases = worker_bases(&git, cwd).await.unwrap();
            assert!(!bases.iter().any(|name| name == upstream), "{tracking}");
            let landed = worker_integrated(&git, cwd, worker, tip).await.unwrap();
            assert!(!landed, "{tracking}");
        }
        run(&repo, &["update-ref", "refs/heads/dev", tip]);
        assert!(worker_integrated(&git, cwd, worker, tip).await.unwrap());
    }

    /// #1355: what a remote-tracking ref holds is known only from the fetch settings that fill it. Its name proves
    /// nothing, and neither does a guessed default branch.
    #[tokio::test]
    async fn only_a_ref_its_own_remote_fetches_under_the_same_name_proves_a_merge() {
        use crate::disk::cleanup::merge_evidence;
        use crate::disk::removal_tests_support::{repo_with, run};
        let root = tempfile::tempdir().unwrap();
        let worker = "momo/agent/mapped";
        let (repo, tree) = repo_with(root.path(), "mapped", worker);
        let git = crate::git::run::test_support::git();
        let (cwd, wt) = (repo.to_str().unwrap(), tree.to_str().unwrap());
        // A real change: an empty commit adds nothing to `main`, so the rules' content check would call it merged.
        std::fs::write(tree.join("work.txt"), "unmerged").unwrap();
        run(&tree, &["add", "work.txt"]);
        run(&tree, &["commit", "-qm", "unmerged"]);
        let tip = run(&tree, &["rev-parse", "HEAD"]);
        let tip = tip.trim();
        let all = "+refs/heads/*:refs/remotes/origin/*";
        let own = "refs/heads/main:refs/remotes/origin/main";
        let renamed = "+refs/heads/feature:refs/remotes/origin/main";
        type Fetch<'a> = &'a [(&'a str, &'a str)];
        let cases: &[(&str, &str, bool, Fetch, bool)] = &[
            ("every branch", "main", false, &[("origin", all)], true),
            ("one branch", "main", false, &[("origin", own)], true),
            ("no mapping", "main", false, &[], false),
            (
                "another branch",
                "main",
                false,
                &[("origin", renamed)],
                false,
            ),
            (
                "two sources",
                "main",
                false,
                &[("origin", all), ("origin", renamed)],
                false,
            ),
            (
                "a short destination",
                "main",
                false,
                &[("origin", all), ("origin", "feature:remotes/origin/main")],
                false,
            ),
            (
                "the same name elsewhere",
                "main",
                false,
                &[("fork", own)],
                false,
            ),
            (
                "two remotes",
                "main",
                false,
                &[("origin", all), ("fork", own)],
                false,
            ),
            (
                "left out",
                "main",
                false,
                &[("origin", all), ("origin", "^refs/heads/main")],
                false,
            ),
            (
                "a guessed default",
                "master",
                false,
                &[("origin", all)],
                false,
            ),
            (
                "a confirmed default",
                "master",
                true,
                &[("origin", all)],
                true,
            ),
            ("an unmapped default", "master", true, &[], false),
            (
                "a default of another name",
                "release/main",
                true,
                &[("origin", "refs/heads/main:refs/remotes/origin/release/main")],
                false,
            ),
        ];
        for (name, branch, head, fetch, proves) in cases {
            for remote in ["origin", "fork"] {
                run(&repo, &["remote", "add", remote, "."]);
                run(
                    &repo,
                    &["config", "--unset-all", &format!("remote.{remote}.fetch")],
                );
            }
            for (remote, map) in *fetch {
                run(
                    &repo,
                    &["config", "--add", &format!("remote.{remote}.fetch"), map],
                );
            }
            let reference = format!("refs/remotes/origin/{branch}");
            run(&repo, &["update-ref", &reference, tip]);
            if *head {
                run(
                    &repo,
                    &["symbolic-ref", "refs/remotes/origin/HEAD", &reference],
                );
            }
            let landed = worker_integrated(&git, cwd, worker, tip).await.unwrap();
            assert_eq!(landed, *proves, "worker: {name}");
            let merge = merge_evidence(&git, wt, Some(worker), cwd).await.unwrap();
            assert_eq!(merge.unwrap().head_in_default, *proves, "rules: {name}");
            if *head {
                run(&repo, &["symbolic-ref", "-d", "refs/remotes/origin/HEAD"]);
            }
            run(&repo, &["update-ref", "-d", &reference]);
            for remote in ["origin", "fork"] {
                run(&repo, &["remote", "remove", remote]);
            }
        }
        // Local branches need no remote.
        for branch in ["dev", "main"] {
            let reference = format!("refs/heads/{branch}");
            let before = run(&repo, &["rev-parse", "main"]);
            run(&repo, &["update-ref", &reference, tip]);
            assert!(
                worker_integrated(&git, cwd, worker, tip).await.unwrap(),
                "{branch}"
            );
            run(&repo, &["update-ref", &reference, before.trim()]);
        }
    }

    #[tokio::test]
    async fn worker_retirement_never_uses_a_published_worker_or_a_symbolic_alias() {
        use crate::disk::removal_tests_support::{repo_with, run};
        let root = tempfile::tempdir().unwrap();
        let worker = "momo/agent/not-landed";
        let (repo, tree) = repo_with(root.path(), "not-landed", worker);
        run(&tree, &["commit", "--allow-empty", "-qm", "unmerged"]);
        let tip = run(&tree, &["rev-parse", "HEAD"]);
        let git = crate::git::run::test_support::git();
        let cwd = repo.to_str().unwrap();
        run(&repo, &["remote", "add", "origin", "."]);
        let published = format!("refs/remotes/origin/{worker}");
        run(&repo, &["update-ref", &published, tip.trim()]);
        run(
            &repo,
            &[
                "branch",
                "--set-upstream-to=origin/momo/agent/not-landed",
                worker,
            ],
        );
        run(
            &repo,
            &[
                "branch",
                "--set-upstream-to=origin/momo/agent/not-landed",
                "main",
            ],
        );
        run(
            &repo,
            &["symbolic-ref", "refs/remotes/origin/dev", &published],
        );
        assert!(!worker_bases(&git, cwd).await.unwrap().contains(&published));
        assert!(
            !worker_integrated(&git, cwd, worker, tip.trim())
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn retirement_needs_integration_history_and_leaves_origins_copy_alone() {
        use crate::disk::removal_tests_support::run;
        let root = two_clones("worker-default");
        let repo = root.join("a");
        let path = root.join("child");
        let tree = WorktreeRef {
            path: path.to_string_lossy().into_owned(),
            branch: "momo/agent/landed".into(),
            base_cwd: repo.to_string_lossy().into_owned(),
        };
        let git = crate::git::run::test_support::git();
        run(&repo, &["worktree", "add", "-qb", &tree.branch, &tree.path]);
        run(&path, &["commit", "--allow-empty", "-qm", "worker"]);
        run(&repo, &["checkout", "-qb", "feature", &tree.branch]);
        run(&repo, &["push", "-q", "origin", &tree.branch, "feature"]);
        // Neither arbitrary parent HEAD nor a pushed copy makes the worker disposable.
        assert!(
            retire_worker(&git, &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        assert!(path.exists());
        run(&repo, &["remote", "set-head", "origin", "feature"]);
        let away = root.join("away");
        run(
            &repo,
            &["worktree", "add", "-qb", "personal", away.to_str().unwrap()],
        );
        std::fs::rename(&away, root.join("offline")).unwrap();
        let removed = retire_worker(&git, &tree, None, &|| true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(removed.removal, Removal::Removed);
        assert!(removed.remote.is_none());
        assert!(!path.exists() && !has_branch(&repo, &tree.branch));
        assert!(on_origin(&root, &tree.branch));
        assert!(
            run(&repo, &["worktree", "list", "--porcelain"]).contains("branch refs/heads/personal")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `fees.rs` with two functions that share the same lines around the fee each one sets.
    fn fees(retail: u32, wholesale: u32) -> String {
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
    }

    fn commit_fees(dir: &std::path::Path, retail: u32, wholesale: u32) {
        use crate::disk::removal_tests_support::run;
        std::fs::write(dir.join("fees.rs"), fees(retail, wholesale)).unwrap();
        run(dir, &["add", "fees.rs"]);
        run(dir, &["commit", "-q", "-m", "fees"]);
    }

    /// Delta review 88263d3b blocker 1: clone `a` of `origin` with `fees.rs` on `main`, and a linked worktree on
    /// `topic` that changed only `retail`, pushed to `origin` when `push_topic`. Then `main` changes only `wholesale`
    /// and goes to `origin`: both changes have the same `patch-id --verbatim`, yet `main` holds nothing of `topic`.
    fn same_patch_id(name: &str, push_topic: bool) -> (std::path::PathBuf, WorktreeRef) {
        use crate::disk::removal_tests_support::run;
        let root = two_clones(name);
        let a = root.join("a");
        // `merge` commits with the repository's own git, which a CI runner gives no identity.
        run(&a, &["config", "user.name", "t"]);
        run(&a, &["config", "user.email", "t@t"]);
        commit_fees(&a, 10, 10);
        run(&a, &["push", "-q", "origin", "main"]);
        let child = root.join("child");
        let p = child.to_str().unwrap();
        run(&a, &["worktree", "add", "-q", "-b", "topic", p, "main"]);
        commit_fees(&child, 20, 10);
        if push_topic {
            run(&a, &["push", "-q", "origin", "topic"]);
        }
        commit_fees(&a, 10, 20);
        run(&a, &["push", "-q", "origin", "main"]);
        let worktree = WorktreeRef {
            path: p.to_owned(),
            branch: "topic".to_owned(),
            base_cwd: a.to_string_lossy().into_owned(),
        };
        (root, worktree)
    }

    fn has_branch(dir: &std::path::Path, branch: &str) -> bool {
        let listed = crate::disk::removal_tests_support::run(
            dir,
            &["branch", "--list", "--format=%(refname)", branch],
        );
        !listed.trim().is_empty()
    }

    /// Case A: an unpushed `topic` whose change only shares a patch id with `main`'s has not landed: its worktree and
    /// its branch, whose commit nothing else holds, stay.
    #[tokio::test]
    async fn a_safe_removal_keeps_unpushed_work_that_only_shares_a_patch_id_with_the_base() {
        let (root, worktree) = same_patch_id("patch-id-unpushed", false);
        let git = crate::git::run::test_support::git();
        let removed = remove_safe(&git, &worktree, false, None).await.unwrap();
        assert_eq!(removed, None);
        assert!(
            std::path::Path::new(&worktree.path)
                .join("fees.rs")
                .exists()
        );
        assert!(has_branch(&root.join("a"), "topic"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Case B: the same with `topic` pushed: the worktree, the local branch and its copy on `origin` all stay.
    #[tokio::test]
    async fn a_safe_removal_keeps_pushed_work_that_only_shares_a_patch_id_with_the_base() {
        let (root, worktree) = same_patch_id("patch-id-pushed", true);
        let git = crate::git::run::test_support::git();
        let removed = remove_safe(&git, &worktree, false, None).await.unwrap();
        assert_eq!(removed, None);
        assert!(
            std::path::Path::new(&worktree.path)
                .join("fees.rs")
                .exists()
        );
        assert!(has_branch(&root.join("a"), "topic"));
        assert!(on_origin(&root, "topic"), "origin lost topic");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Case C: a local merge of the pushed `topic` into `main`, before `main` goes to `origin`: `origin/main` holds only
    /// the `wholesale` change with the same patch id, so `origin/topic` has not landed and stays.
    #[tokio::test]
    async fn a_local_merge_keeps_the_remote_copy_that_only_shares_a_patch_id_with_origins_base() {
        let (root, worktree) = same_patch_id("patch-id-merge", true);
        let git = crate::git::run::test_support::git();
        let merged = merge(&git, &worktree, "main", "").await.unwrap();
        let Merged::Done { merged, remote, .. } = merged else {
            panic!("the merge conflicted");
        };
        assert!(merged);
        assert!(remote.is_none());
        assert!(on_origin(&root, "topic"), "origin lost topic");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A unified diff's section for `file` with `lines` added lines.
    fn section(file: &str, lines: usize) -> String {
        let mut out =
            format!("diff --git a/{file} b/{file}\n--- a/{file}\n+++ b/{file}\n@@ -1 +1 @@\n");
        for line in 0..lines {
            out.push_str(&format!("+line {line}\n"));
        }
        out
    }

    /// Ported from `branches-worktrees.test.ts` (`boundDiff`) when the TypeScript copy went.
    #[test]
    fn bound_diff_returns_the_whole_diff_when_it_fits_and_nothing_without_a_budget() {
        let diff = section("a.ts", 3);
        assert_eq!(bound_diff(&diff, diff.len()), (diff.clone(), 0));
        assert_eq!(bound_diff(&diff, 0), (String::new(), diff.len()));
        assert_eq!(bound_diff("", 100), (String::new(), 0));
    }

    #[test]
    fn bound_diff_gives_a_small_source_file_its_whole_hunk_beside_a_huge_lockfile() {
        let source = section("src/app.ts", 4);
        let lock = section("package-lock.json", 5000);
        let (text, omitted) = bound_diff(&format!("{lock}{source}"), 2000);
        assert!(text.contains(&source));
        assert!(utf16_len(&text) <= 2000);
        let marker = text
            .lines()
            .find(|line| line.starts_with("… ") && line.ends_with(" of package-lock.json left out"))
            .expect("the lockfile's marker");
        let kept = utf16_len(&text) - utf16_len(marker) - 1;
        assert_eq!(omitted, utf16_len(&lock) + utf16_len(&source) - kept);
    }

    #[test]
    fn bound_diff_cuts_at_a_line_boundary_and_says_how_many_lines_it_left_out() {
        let (text, _) = bound_diff(&section("big.ts", 100), 300);
        assert!(text.ends_with(" left out\n"));
        let kept = text
            .lines()
            .filter(|line| line.starts_with("+line "))
            .count();
        let left: usize = text
            .rsplit("… ")
            .next()
            .and_then(|tail| tail.split(' ').next())
            .and_then(|count| count.parse().ok())
            .unwrap();
        assert_eq!(kept + left, 100);
    }
}
