//! Git for the Changes panel. The read side (was `src/main/local/git/changes.ts` and the parsers of `parse.ts` only it
//! used: `parseStatusV2`, `parseBranchHeaders`, `isProbablyBinaryHeader`, `newFileDiff`): the checkout root and the
//! main checkout, the footer's status, the Changes panel's list, fingerprint and diff. The write side and the history
//! (was `src/main/local/git/scm.ts` and `parseDecorations`, `remoteWebBase`): `scm.rs`. Worktrees and session
//! worktrees (was the git side of `worktree.ts` and `session-worktree.ts`): `worktree.rs`; what a branch has not landed
//! (`unlanded.ts`): `unlanded.rs`; a folder's project facts (`origin.ts`): `origin.rs`; a session worktree's standing,
//! merge and safe removal (`agent-control/branches.ts`): `branches.rs`; orphaned worktrees (`worktree-orphans.ts`):
//! `orphans.rs`; a fresh worktree's seeding from `.worktreeinclude` and its hook's lookup (`worktree-seed.ts`):
//! `seed.rs`; a repository's sparse checkout presets (`.momo/sparse`): `sparse.rs`. Every request carries `git`,
//! how main runs git (`gitRunner` in `exec.ts`: binary, environment, timeout, output cap), so this side decides none
//! of it, and runs under the request's scope: a cancelled request
//! starts no git and ends the one it runs. Failures are faults whose message is what the TypeScript threw (git's
//! stderr, node's error text, `spawn <bin> ENOENT`, `-c timed out after 60000ms`); a refusal the TypeScript coded
//! carries that code.

pub mod admission;
mod blame;
pub mod branches;
mod checkout;
mod checkout_peers;
mod compare;
mod conflicts;
mod fingerprints;
pub mod freshness;
pub mod left_behind;
mod nested;
pub mod origin;
mod orphans;
pub mod parse;
pub mod project;
pub mod prune_guard;
pub mod read;
pub mod run;
mod scm;
pub mod seed;
mod sparse;
mod submodule;
pub mod triggers;
mod unlanded;
pub mod worktree;

pub use fingerprints::forget as forget_fingerprints;
pub use orphans::momo_made_below;
#[cfg(any(test, feature = "test-support"))]
pub use scm::test_support::{repo_at, sh};

use crate::{handle, with_git};
use serde::Deserialize;
use serde_json::Value;

use crate::disk::removal as disk_removal;
use crate::run::Runner;
use crate::server::{Fault, Registry, Reply};
use run::Git;

async fn momo_origin(git: &Git, cwd: &str) -> Result<bool, Fault> {
    let url = git
        .raw(cwd, &["config", "--get", "remote.origin.url"])
        .await?;
    if url.code == 1 {
        return Ok(false);
    }
    if url.code != 0 {
        return Err(run::failure(&["config"], &url));
    }
    Ok(
        parse::remote_web_base(url.text().trim().trim_end_matches('/'))
            .is_some_and(|url| url.eq_ignore_ascii_case("https://github.com/seuput-inc/momo")),
    )
}

/// The branch prefixes of the worktrees Momo's agents open (`momo_session_open {worktree}`): `momo/agent/<slug>`, and
/// the `omp/agent/<slug>` of an older Momo, still an agent's.
pub const AGENT_BRANCH_PREFIXES: [&str; 2] = ["momo/agent/", "omp/agent/"];

/// Whether `branch` is an agent's worktree branch, new or older (`AGENT_BRANCH_PREFIXES`).
pub fn agent_branch(branch: &str) -> bool {
    AGENT_BRANCH_PREFIXES
        .iter()
        .any(|prefix| branch.starts_with(prefix))
}

async fn permanent_branch(git: &Git, cwd: &str, branch: &str) -> Result<bool, Fault> {
    Ok(matches!(branch, "main" | "dev") && momo_origin(git, cwd).await?)
}

#[derive(Deserialize)]
struct At {
    git: Runner,
    cwd: String,
}

#[derive(Deserialize)]
struct RenameParams {
    git: Runner,
    cwd: String,
    from: String,
    to: String,
}

#[derive(Deserialize)]
struct FingerprintParams {
    git: Runner,
    cwd: String,
    root: Option<String>,
    key: Option<String>,
    /// `git.watchedFingerprint`: read git now instead of answering from the watch, and keep that answer.
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
struct DiffParams {
    git: Option<Runner>,
    cwd: String,
    path: Value,
    /// The merge-base of the Changes panel's base range; none diffs against HEAD.
    against: Option<String>,
}

/// A submodule of the checkout (`path`, relative to its root), the pointer measured from `against`'s tree or HEAD's.
#[derive(Deserialize)]
struct SubmoduleParams {
    git: Runner,
    cwd: String,
    path: String,
    against: Option<String>,
}

/// One file (`path`, inside the submodule) of a submodule's expansion; `pointer`: across the pointer move.
#[derive(Deserialize)]
struct SubmoduleDiffParams {
    git: Runner,
    cwd: String,
    submodule: String,
    path: Value,
    #[serde(default)]
    pointer: bool,
    against: Option<String>,
}

#[derive(Deserialize)]
struct SetBaseParams {
    git: Runner,
    root: String,
    base: Option<String>,
}

#[derive(Deserialize)]
struct PictureParams {
    git: Runner,
    root: String,
    rev: String,
    path: Value,
}

/// A request on the checkout root main resolved.
#[derive(Deserialize)]
struct Root {
    git: Runner,
    root: String,
}

/// Stage and unstage accept explicit `null` for all; discard always requires a list.
#[derive(Deserialize)]
struct PathsParams {
    git: Runner,
    root: String,
    #[serde(deserialize_with = "Value::deserialize")]
    paths: Value,
}

/// `slowMs`: the timeout of the request's one slow git (a hook, the network, a merge), main's to choose.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommitParams {
    git: Runner,
    root: String,
    message: String,
    amend: bool,
    slow_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteParams {
    git: Runner,
    root: String,
    action: scm::RemoteAction,
    /// A Pull's join of a diverged branch: rebase, merge, or none for the person's config.
    rebase: Option<bool>,
    slow_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RebaseParams {
    git: Runner,
    root: String,
    base: String,
    slow_ms: u64,
}

#[derive(Deserialize)]
struct ResolveParams {
    git: Runner,
    root: String,
    path: Value,
    side: conflicts::Side,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StashParams {
    git: Runner,
    root: String,
    action: scm::StashAction,
    message: Option<String>,
    slow_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OperationParams {
    git: Runner,
    root: String,
    action: scm::OperationAction,
    slow_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BranchParams {
    git: Runner,
    root: String,
    action: scm::BranchAction,
    name: String,
    #[serde(default)]
    new_name: String,
    base: Option<String>,
    force: bool,
    slow_ms: u64,
}

#[derive(Deserialize)]
struct LogParams {
    git: Runner,
    root: String,
    limit: Option<f64>,
    skip: Option<f64>,
    query: Option<String>,
    /// `--all` or one ref; none for HEAD.
    branch: Option<String>,
}

/// A file of the Files viewer, relative to `cwd` (the tab's folder).
#[derive(Deserialize)]
struct BlameParams {
    git: Runner,
    cwd: String,
    path: Value,
}

#[derive(Deserialize)]
struct ShaParams {
    git: Runner,
    root: String,
    sha: String,
}

#[derive(Deserialize)]
struct CommitDiffParams {
    git: Runner,
    root: String,
    sha: String,
    path: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryParams {
    git: Runner,
    root: String,
    action: scm::HistoryAction,
    sha: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    name: String,
    slow_ms: u64,
}

/// `timeoutMs`: each git's own timeout (`readOriginFacts` asks with 10 s).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OriginParams {
    git: Runner,
    cwd: String,
    timeout_ms: u64,
}

/// A GUI worktree's requested name; `bare` when the caller named the exact branch (an empty branch prefix).
#[derive(Deserialize)]
struct NameParams {
    name: String,
    bare: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanParams {
    git: Runner,
    cwd: String,
    checkout_spelling: String,
    base_ref: Option<String>,
}

/// `branch`: the tab's branch; a checkout no longer on it is kept.
#[derive(Deserialize)]
struct RemovalParams {
    git: Runner,
    path: String,
    /// The folders Momo's worktrees are in (`~/momo/workspaces`, an older Momo's `~/.omp/wt`).
    roots: Vec<String>,
    force: bool,
    #[serde(default)]
    branch: Option<String>,
}

/// `expect`: who `git.worktreeRemoval` read; `work`: the work it read, approved when the person forced the removal.
#[derive(Deserialize)]
struct RemoveParams {
    git: Runner,
    primary: String,
    path: String,
    expect: disk_removal::Identity,
    #[serde(default)]
    work: Option<disk_removal::Work>,
}

/// `git.leftBehindRemove`: one folder `left_behind.rs` wrote down, under main's removal claim for it.
#[derive(Deserialize)]
struct LeftBehindParams {
    git: Runner,
    path: String,
}

#[derive(Deserialize)]
struct LifecycleParams {
    git: Runner,
    worktree: worktree::Lifecycle,
}

#[derive(Deserialize)]
struct SnapshotParams {
    #[serde(flatten)]
    session: LifecycleParams,
    policy: worktree::ExitPolicy,
}

/// `target`: the checkout to remove (main's guard passed it), none when it already vanished. `baseCommit`: where the
/// branch was made; `expect`/`approved`: what the decision read (`worktree::ExitPin`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionRemoveParams {
    git: Runner,
    primary: String,
    path: String,
    branch: String,
    #[serde(default)]
    base_commit: String,
    target: Option<String>,
    moved: bool,
    #[serde(flatten)]
    pin: worktree::ExitPin,
}

#[derive(Deserialize)]
struct WorktreeParams {
    git: Runner,
    worktree: branches::WorktreeRef,
}

#[derive(Deserialize)]
struct PublishedWork {
    git: Runner,
    cwd: String,
    branch: String,
    accepted: String,
}

/// `diffChars`: the diff's budget in UTF-16 units; 0 reads no diff.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvidenceParams {
    git: Runner,
    worktree: branches::WorktreeRef,
    diff_chars: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MergeParams {
    git: Runner,
    worktree: branches::WorktreeRef,
    base_branch: String,
    label: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SafeRemoveParams {
    archive: Option<String>,
    git: Runner,
    worktree: branches::WorktreeRef,
    keep_branch: bool,
}

#[derive(Deserialize)]
struct DiscardRemoveParams {
    git: Runner,
    worktree: branches::WorktreeRef,
    tip: String,
}

#[derive(Deserialize)]
struct OrphanRoots {
    git: Runner,
    roots: orphans::Roots,
}

/// `roots`: the real paths of the folders Momo's worktrees are in (none: every linked worktree, wherever it is),
/// `open`: the real folders open sessions use, `only`: the one real path to keep (a removal re-reads just that one).
#[derive(Deserialize)]
struct CandidatesParams {
    git: Runner,
    primary: String,
    roots: Option<orphans::Roots>,
    open: Vec<String>,
    only: Option<String>,
    /// List a locked worktree too (the storage panel measures it; a removal never takes it). Main sends it as
    /// `includeLocked`, the one camelCase field here.
    #[serde(default, rename = "includeLocked")]
    include_locked: bool,
}

#[derive(Deserialize)]
struct InspectParams {
    git: Runner,
    primary: String,
    candidates: Vec<orphans::Candidate>,
}

/// `branch`: none for a detached worktree.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrphanRemoveParams {
    git: Runner,
    primary: String,
    path: String,
    branch: Option<String>,
    keep_branch: bool,
    /// The saved records of an earlier Momo (`<dir>/saved.json`): a worktree one names is never removed.
    #[serde(default)]
    saved_dir: Option<String>,
}

#[derive(Deserialize)]
struct RoutineHeadParams {
    git: Runner,
    repo: String,
    branch: String,
    #[serde(default)]
    mark: serde_json::Value,
}

#[derive(Deserialize)]
struct AutopilotStatusParams {
    git: Runner,
    root: String,
    base: String,
    branch: String,
}

#[derive(Deserialize)]
struct CheckoutStatusParams {
    git: Runner,
    toplevel: String,
    paths: Vec<String>,
}

/// `budgetMs`: how long the seed may start new entries, main's to choose. `pretendClones`: a test's stand-in for the
/// volume (`seed::pretend_cloner`); the app never sends it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeedParams {
    git: Runner,
    primary: String,
    target: String,
    budget_ms: u64,
    #[serde(default)]
    admit: bool,
    wait_id: Option<String>,
    pretend_clones: Option<u32>,
}

/// `script`: the hook's file, relative to a checkout; `log`: its log's file name.
#[derive(Deserialize)]
struct HookParams {
    git: Runner,
    primary: String,
    worktree: String,
    script: String,
    log: String,
}

/// A method whose params are `At` and whose answer is `$read(&git, &cwd)`.
macro_rules! at {
    ($registry:expr, $name:literal, $read:path) => {
        with_git!($registry, $name, At { git, cwd } => $read(&git, &cwd))
    };
}

pub fn register(registry: &mut Registry) {
    checkout_peers::register(registry);
    handle!(registry, "git.checkoutStatus", |call| async move {
        let CheckoutStatusParams {
            git,
            toplevel,
            paths,
        } = call.params()?;
        Reply::json(&checkout::status(&Git::new(git, call.scope), &toplevel, &paths).await?)
    });
    handle!(registry, "git.watchedFingerprint", |call| async move {
        let FingerprintParams {
            git,
            cwd,
            root,
            key,
            force,
        } = call.params()?;
        let git = Git::new(git, call.scope);
        let key = key.as_deref().unwrap_or(&cwd);
        fingerprints::read(&git, &cwd, key, root.as_deref(), force).await
    });
    with_git!(registry, "git.routineHead", RoutineHeadParams { git, repo, branch, mark }
        => triggers::routine_head(&git, &repo, &branch, &mark));
    handle!(registry, "git.autopilotBranchStatus", |call| async move {
        let AutopilotStatusParams {
            git,
            root,
            base,
            branch,
        } = call.params()?;
        Reply::json(
            &triggers::branch_status(&Git::new(git, call.scope), &root, &base, &branch).await?,
        )
    });
    at!(registry, "git.repoRoot", read::repo_root);
    at!(registry, "git.status", read::status);
    handle!(registry, "git.fingerprint", |call| async move {
        let FingerprintParams { git, cwd, root, .. } = call.params()?;
        let git = Git::new(git, call.scope);
        Reply::json(&read::fingerprint(&git, &cwd, root.as_deref()).await?)
    });
    at!(registry, "git.changes", read::changes);
    handle!(registry, "git.diff", |call| async move {
        let DiffParams {
            git,
            cwd,
            path,
            against,
        } = call.params()?;
        let path = parse::relative_path(&path)?;
        let git =
            git.ok_or_else(|| Fault::new("git_missing", "git is not installed or not on PATH"))?;
        let git = Git::new(git, call.scope);
        Reply::json(&read::diff(&git, &cwd, path, against.as_deref()).await?)
    });
    at!(registry, "git.compare", compare::compare);
    with_git!(registry, "git.submodule", SubmoduleParams { git, cwd, path, against }
        => submodule::expand(&git, &cwd, &path, against.as_deref()));
    handle!(registry, "git.submoduleDiff", |call| async move {
        let SubmoduleDiffParams {
            git,
            cwd,
            submodule: folder,
            path,
            pointer,
            against,
        } = call.params()?;
        let path = parse::relative_path(&path)?;
        let git = Git::new(git, call.scope);
        Reply::json(&submodule::diff(&git, &cwd, &folder, path, pointer, against.as_deref()).await?)
    });
    at!(registry, "git.nestedRepos", nested::nested);
    handle!(registry, "git.setBase", |call| async move {
        let SetBaseParams { git, root, base } = call.params()?;
        if let Some(base) = &base {
            parse::checked_ref(base)?;
        }
        let git = Git::new(git, call.scope);
        compare::set_base(&git, &root, base.as_deref()).await?;
        Reply::json(&())
    });
    handle!(registry, "git.picture", |call| async move {
        let PictureParams {
            git,
            root,
            rev,
            path,
        } = call.params()?;
        let path = parse::relative_path(&path)?;
        let git = Git::new(git, call.scope);
        let (answer, bytes) = compare::picture(&git, &root, &rev, path).await?;
        Ok(Reply::json(&answer)?.with_bin(bytes))
    });
    with_git!(registry, "git.stage", PathsParams { git, root, paths }
        => scm::stage(&git, &root, &paths));
    with_git!(registry, "git.unstage", PathsParams { git, root, paths }
        => scm::unstage(&git, &root, &paths));
    with_git!(registry, "git.discard", PathsParams { git, root, paths }
        => scm::discard(&git, &root, &paths));
    with_git!(registry, "git.commit", CommitParams { git, root, message, amend, slow_ms }
        => scm::commit(&git, &root, &message, amend, slow_ms));
    with_git!(registry, "git.lastCommitMessage", Root { git, root }
        => scm::last_commit_message(&git, &root));
    with_git!(registry, "git.undoCommit", Root { git, root } => scm::undo_commit(&git, &root));
    with_git!(registry, "git.staged", Root { git, root } => scm::staged(&git, &root));
    with_git!(registry, "git.remote", RemoteParams { git, root, action, rebase, slow_ms }
        => scm::remote(&git, &root, action, rebase, slow_ms));
    with_git!(registry, "git.rebaseOnto", RebaseParams { git, root, base, slow_ms }
        => scm::rebase_onto(&git, &root, parse::checked_ref(&base)?, slow_ms));
    handle!(registry, "git.resolveConflict", |call| async move {
        let ResolveParams {
            git,
            root,
            path,
            side,
        } = call.params()?;
        let path = parse::relative_path(&path)?;
        let git = Git::new(git, call.scope);
        conflicts::resolve(&git, &root, path, side).await?;
        Reply::json(&())
    });
    with_git!(registry, "git.stash", StashParams { git, root, action, message, slow_ms }
        => scm::stash(&git, &root, action, message.as_deref(), slow_ms));
    with_git!(registry, "git.operation", OperationParams { git, root, action, slow_ms }
        => scm::operation(&git, &root, action, slow_ms));
    with_git!(registry, "git.branches", Root { git, root } => scm::branches(&git, &root));
    handle!(registry, "git.branch", |call| async move {
        let BranchParams {
            git,
            root,
            action,
            name,
            new_name,
            base,
            force,
            slow_ms,
        } = call.params()?;
        parse::checked_ref(&name)?;
        if let Some(base) = &base {
            parse::checked_ref(base)?;
        }
        if matches!(action, scm::BranchAction::Rename) {
            parse::checked_ref(&new_name)?;
        }
        let git = Git::new(git, call.scope);
        let input = scm::BranchInput {
            action,
            name: &name,
            new_name: &new_name,
            base: base.as_deref(),
            force,
        };
        Reply::json(&scm::branch(&git, &root, input, slow_ms).await?)
    });
    handle!(registry, "git.log", |call| async move {
        let LogParams {
            git,
            root,
            limit,
            skip,
            query,
            branch,
        } = call.params()?;
        let git = Git::new(git, call.scope);
        let (query, branch) = (query.as_deref(), branch.as_deref());
        Reply::json(&scm::log(&git, &root, limit, skip, query, branch).await?)
    });
    handle!(registry, "git.blame", |call| async move {
        let BlameParams { git, cwd, path } = call.params()?;
        let path = parse::relative_path(&path)?;
        Reply::json(&blame::blame(&Git::new(git, call.scope), &cwd, path).await?)
    });
    with_git!(registry, "git.commitDetail", ShaParams { git, root, sha }
        => scm::commit_detail(&git, &root, &sha));
    with_git!(registry, "git.commitDiff", CommitDiffParams { git, root, sha, path }
        => scm::commit_diff(&git, &root, &sha, parse::relative_path(&path)?));
    handle!(registry, "git.historyAction", |call| async move {
        let HistoryParams {
            git,
            root,
            action,
            sha,
            mode,
            name,
            slow_ms,
        } = call.params()?;
        use scm::HistoryAction::{Branch, DeleteTag, Tag};
        if matches!(action, Branch | Tag | DeleteTag) {
            parse::checked_ref(&name)?;
        }
        let git = Git::new(git, call.scope);
        Reply::json(&scm::history_action(&git, &root, action, &sha, &mode, &name, slow_ms).await?)
    });
    at!(registry, "git.primaryRoot", read::primary_root);
    at!(registry, "git.unlanded", unlanded::unlanded);
    project::register(registry);
    handle!(registry, "git.worktreeName", |call| async move {
        let NameParams { name, bare } = call.params()?;
        Reply::json(&serde_json::json!({ "slug": parse::worktree_name(&name, bare)? }))
    });
    with_git!(registry, "git.worktreePlan", PlanParams { git, cwd, checkout_spelling, base_ref }
        => worktree::plan(&git, &cwd, checkout_spelling, base_ref.as_deref()));
    handle!(registry, "git.renameUnpushed", |call| async move {
        let RenameParams { git, cwd, from, to } = call.params()?;
        let git = Git::new(git, call.scope);
        let branch = worktree::rename_unpushed(&git, &cwd, &from, &to).await?;
        Reply::json(&serde_json::json!({ "branch": branch }))
    });
    at!(registry, "git.sparsePresets", sparse::presets);
    at!(registry, "git.worktreePrefetch", worktree::prefetch);
    registry.add("git.worktreeAdmit", |call| Box::pin(admission::admit(call)));
    registry.add("git.worktreeRelease", |call| {
        crate::server::at_once(admission::release(call))
    });
    registry.add("git.worktreeAdd", |call| {
        Box::pin(admission::checkout(call))
    });
    with_git!(registry, "git.worktreeRemoval", RemovalParams { git, path, roots, force, branch }
        => worktree::removal(&git, &path, &roots, force, branch.as_deref()));
    handle!(registry, "git.leftBehind", |_call| async move {
        let entries = left_behind::file()
            .map(|file| left_behind::list(&file))
            .unwrap_or_default();
        Reply::json(&entries)
    });
    handle!(registry, "git.leftBehindRemove", |call| async move {
        let LeftBehindParams { git, path } = call.params()?;
        let git = Git::new(git, call.scope);
        let Some(file) = left_behind::file() else {
            return Reply::json(&left_behind::Swept::Kept {
                reason: "nothing is written down".into(),
            });
        };
        Reply::json(&left_behind::sweep_one(&git, &file, &path).await?)
    });
    with_git!(registry, "git.worktreeRemove", RemoveParams { git, primary, path, expect, work }
        => worktree::remove(&git, &primary, &path, expect, work.as_ref()));
    handle!(registry, "git.sessionWorktreeSnapshot", |call| async move {
        let SnapshotParams { session, policy } = call.params()?;
        let git = Git::new(session.git, call.scope);
        Reply::json(&worktree::snapshot(&git, &session.worktree, policy).await?)
    });
    with_git!(registry, "git.sessionWorktreeRemoval", LifecycleParams { git, worktree }
        => worktree::session_removal(&git, &worktree));
    handle!(registry, "git.sessionWorktreeRemove", |call| async move {
        let SessionRemoveParams {
            git,
            primary,
            path,
            branch,
            base_commit,
            target,
            moved,
            pin,
        } = call.params()?;
        let git = Git::new(git, call.scope);
        worktree::session_remove(
            &git,
            &primary,
            &path,
            &branch,
            &base_commit,
            target.as_deref(),
            moved,
            pin,
        )
        .await?;
        Reply::json(&())
    });
    with_git!(registry, "git.branchFacts", WorktreeParams { git, worktree }
        => branches::facts(&git, &worktree));
    with_git!(registry, "git.branchEvidence", EvidenceParams { git, worktree, diff_chars }
        => branches::evidence(&git, &worktree, diff_chars as usize));
    with_git!(registry, "git.mergeCheck", WorktreeParams { git, worktree }
        => branches::merge_check(&git, &worktree));
    with_git!(registry, "git.predictMerge", WorktreeParams { git, worktree }
        => branches::predict(&git, &worktree));
    with_git!(registry, "git.landingFacts", WorktreeParams { git, worktree }
        => branches::landing_facts(&git, &worktree));
    with_git!(registry, "git.dropPublishedWork", PublishedWork { git, cwd, branch, accepted }
        => branches::drop_landed_remote(&git, &cwd, &branch, Some(&accepted)));
    with_git!(registry, "git.mergeBranch", MergeParams { git, worktree, base_branch, label }
        => branches::merge(&git, &worktree, &base_branch, &label));
    with_git!(registry, "git.removeSafeWorktree", SafeRemoveParams { git, worktree, keep_branch, archive }
        => branches::remove_or_archive(&git, &worktree, keep_branch, archive.as_deref()));
    with_git!(registry, "git.discardCheck", WorktreeParams { git, worktree }
        => branches::discard_check(&git, &worktree));
    with_git!(registry, "git.discardRemove", DiscardRemoveParams { git, worktree, tip }
        => branches::discard_remove(&git, &worktree, &tip));
    with_git!(registry, "git.orphanRepositories", OrphanRoots { git, roots }
        => orphans::repositories(&git, roots));
    at!(registry, "git.orphanProject", orphans::project);
    with_git!(registry, "git.orphanCandidates",
        CandidatesParams { git, primary, roots, open, only, include_locked }
        => orphans::candidates(&git, &primary, roots, open, only, include_locked));
    with_git!(registry, "git.orphanInspect", InspectParams { git, primary, candidates }
        => orphans::inspect(&git, &primary, &candidates));
    handle!(registry, "git.removeOrphanWorktree", |call| async move {
        let OrphanRemoveParams {
            git,
            primary,
            path,
            branch,
            keep_branch,
            saved_dir,
        } = call.params()?;
        let git = Git::new(git, call.scope);
        Reply::json(
            &orphans::remove(
                &git,
                &primary,
                &path,
                branch,
                keep_branch,
                saved_dir.as_deref(),
            )
            .await?,
        )
    });
    handle!(registry, "git.worktreeSeed", |call| async move {
        let SeedParams {
            git,
            primary,
            target,
            budget_ms,
            pretend_clones,
            admit,
            wait_id,
        } = call.params()?;
        let limits = seed::Limits {
            budget: std::time::Duration::from_millis(budget_ms),
            pretend_clones,
        };
        if admit {
            let notices = wait_id.map(|id| (call.events, id));
            let report =
                admission::standalone_seed(git, call.scope, primary, target, limits, notices)
                    .await?;
            return Reply::json(&report);
        }
        let git = Git::new(git, call.scope.clone());
        Reply::json(&seed::seed(git, call.scope, primary, target, limits).await?)
    });
    with_git!(registry, "git.worktreeHook", HookParams { git, primary, worktree, script, log }
        => seed::hook(&git, &primary, &worktree, &script, &log));
}
