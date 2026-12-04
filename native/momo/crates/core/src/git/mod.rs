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

pub(crate) mod admission;
mod blame;
pub mod branches;
mod checkout;
mod checkout_peers;
mod compare;
mod conflicts;
mod fingerprints;
pub(crate) mod freshness;
pub(crate) mod left_behind;
mod nested;
pub(crate) mod origin;
mod orphans;
pub(crate) mod parse;
pub(crate) mod project;
pub(crate) mod prune_guard;
pub(crate) mod read;
pub(crate) mod run;
mod scm;
pub(crate) mod seed;
mod sparse;
mod submodule;
pub(crate) mod triggers;
mod unlanded;
pub(crate) mod worktree;

#[cfg(test)]
pub(crate) use scm::tests::{repo_at, sh};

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
    diff_chars: usize,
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
struct RoutineCommitsParams {
    git: Runner,
    repo: String,
    branch: String,
    from: String,
    to: String,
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FreshnessCheckoutParams {
    git: Runner,
    cwds: Vec<String>,
    timeout_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FreshnessVerdictParams {
    git: Runner,
    checkout: String,
    #[serde(rename = "ref")]
    reference: String,
    page: freshness::Named,
    state: Option<freshness::State>,
    timeout_ms: u64,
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
    /// The setup hook's approval check (W01): present, the answer names the content and the verdict.
    #[serde(default)]
    trust: Option<seed::TrustParams>,
}

#[derive(Deserialize)]
struct HookApproveParams {
    #[serde(default)]
    file: Option<std::path::PathBuf>,
    primary: String,
    sha256: String,
}

pub fn register(registry: &mut Registry) {
    checkout_peers::register(registry);
    registry.add("git.freshnessCheckout", |call| {
        Box::pin(async move {
            let FreshnessCheckoutParams {
                git,
                cwds,
                timeout_ms,
            } = call.params()?;
            Reply::json(&freshness::checkout(&Git::new(git, call.scope), &cwds, timeout_ms).await)
        })
    });
    registry.add("git.freshnessVerdict", |call| {
        Box::pin(async move {
            let FreshnessVerdictParams {
                git,
                checkout,
                reference,
                page,
                state,
                timeout_ms,
            } = call.params()?;
            Reply::json(
                &freshness::verdict(
                    &Git::new(git, call.scope),
                    &checkout,
                    &reference,
                    &page,
                    state,
                    timeout_ms,
                )
                .await,
            )
        })
    });
    registry.add("git.checkoutStatus", |call| {
        Box::pin(async move {
            let CheckoutStatusParams {
                git,
                toplevel,
                paths,
            } = call.params()?;
            Reply::json(&checkout::status(&Git::new(git, call.scope), &toplevel, &paths).await?)
        })
    });
    registry.add("git.watchedFingerprint", |call| {
        Box::pin(async move {
            let FingerprintParams {
                git,
                cwd,
                root,
                key,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            fingerprints::read(&git, &cwd, key.as_deref().unwrap_or(&cwd), root.as_deref()).await
        })
    });
    registry.add("git.routineHead", |call| {
        Box::pin(async move {
            let RoutineHeadParams {
                git,
                repo,
                branch,
                mark,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&triggers::routine_head(&git, &repo, &branch, &mark).await?)
        })
    });
    registry.add("git.routineCommits", |call| {
        Box::pin(async move {
            let RoutineCommitsParams {
                git,
                repo,
                branch,
                from,
                to,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&triggers::routine_commits(&git, &repo, &branch, &from, &to).await?)
        })
    });
    registry.add("git.autopilotBranchStatus", |call| {
        Box::pin(async move {
            let AutopilotStatusParams {
                git,
                root,
                base,
                branch,
            } = call.params()?;
            Reply::json(
                &triggers::branch_status(&Git::new(git, call.scope), &root, &base, &branch).await?,
            )
        })
    });
    registry.add("git.repoRoot", |call| {
        Box::pin(async move {
            let At { git, cwd } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&read::repo_root(&git, &cwd).await?)
        })
    });
    registry.add("git.status", |call| {
        Box::pin(async move {
            let At { git, cwd } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&read::status(&git, &cwd).await?)
        })
    });
    registry.add("git.fingerprint", |call| {
        Box::pin(async move {
            let FingerprintParams { git, cwd, root, .. } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&read::fingerprint(&git, &cwd, root.as_deref()).await?)
        })
    });
    registry.add("git.changes", |call| {
        Box::pin(async move {
            let At { git, cwd } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&read::changes(&git, &cwd).await?)
        })
    });
    registry.add("git.diff", |call| {
        Box::pin(async move {
            let DiffParams {
                git,
                cwd,
                path,
                against,
            } = call.params()?;
            let path = parse::relative_path(&path)?;
            let git = git
                .ok_or_else(|| Fault::new("git_missing", "git is not installed or not on PATH"))?;
            let git = Git::new(git, call.scope);
            Reply::json(&read::diff(&git, &cwd, path, against.as_deref()).await?)
        })
    });
    registry.add("git.compare", |call| {
        Box::pin(async move {
            let At { git, cwd } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&compare::compare(&git, &cwd).await?)
        })
    });
    registry.add("git.submodule", |call| {
        Box::pin(async move {
            let SubmoduleParams {
                git,
                cwd,
                path,
                against,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&submodule::expand(&git, &cwd, &path, against.as_deref()).await?)
        })
    });
    registry.add("git.submoduleDiff", |call| {
        Box::pin(async move {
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
            Reply::json(
                &submodule::diff(&git, &cwd, &folder, path, pointer, against.as_deref()).await?,
            )
        })
    });
    registry.add("git.nestedRepos", |call| {
        Box::pin(async move {
            let At { git, cwd } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&nested::nested(&git, &cwd).await?)
        })
    });
    registry.add("git.setBase", |call| {
        Box::pin(async move {
            let SetBaseParams { git, root, base } = call.params()?;
            let git = Git::new(git, call.scope);
            compare::set_base(&git, &root, base.as_deref()).await?;
            Reply::json(&())
        })
    });
    registry.add("git.picture", |call| {
        Box::pin(async move {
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
        })
    });
    registry.add("git.stage", |call| {
        Box::pin(async move {
            let PathsParams { git, root, paths } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::stage(&git, &root, &paths).await?)
        })
    });
    registry.add("git.unstage", |call| {
        Box::pin(async move {
            let PathsParams { git, root, paths } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::unstage(&git, &root, &paths).await?)
        })
    });
    registry.add("git.discard", |call| {
        Box::pin(async move {
            let PathsParams { git, root, paths } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::discard(&git, &root, &paths).await?)
        })
    });
    registry.add("git.commit", |call| {
        Box::pin(async move {
            let CommitParams {
                git,
                root,
                message,
                amend,
                slow_ms,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::commit(&git, &root, &message, amend, slow_ms).await?)
        })
    });
    registry.add("git.lastCommitMessage", |call| {
        Box::pin(async move {
            let Root { git, root } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::last_commit_message(&git, &root).await?)
        })
    });
    registry.add("git.undoCommit", |call| {
        Box::pin(async move {
            let Root { git, root } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::undo_commit(&git, &root).await?)
        })
    });
    registry.add("git.staged", |call| {
        Box::pin(async move {
            let Root { git, root } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::staged(&git, &root).await?)
        })
    });
    registry.add("git.remote", |call| {
        Box::pin(async move {
            let RemoteParams {
                git,
                root,
                action,
                rebase,
                slow_ms,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::remote(&git, &root, action, rebase, slow_ms).await?)
        })
    });
    registry.add("git.rebaseOnto", |call| {
        Box::pin(async move {
            let RebaseParams {
                git,
                root,
                base,
                slow_ms,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::rebase_onto(&git, &root, &base, slow_ms).await?)
        })
    });
    registry.add("git.resolveConflict", |call| {
        Box::pin(async move {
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
        })
    });
    registry.add("git.stash", |call| {
        Box::pin(async move {
            let StashParams {
                git,
                root,
                action,
                message,
                slow_ms,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::stash(&git, &root, action, message.as_deref(), slow_ms).await?)
        })
    });
    registry.add("git.operation", |call| {
        Box::pin(async move {
            let OperationParams {
                git,
                root,
                action,
                slow_ms,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::operation(&git, &root, action, slow_ms).await?)
        })
    });
    registry.add("git.branches", |call| {
        Box::pin(async move {
            let Root { git, root } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::branches(&git, &root).await?)
        })
    });
    registry.add("git.branch", |call| {
        Box::pin(async move {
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
            let git = Git::new(git, call.scope);
            let input = scm::BranchInput {
                action,
                name: &name,
                new_name: &new_name,
                base: base.as_deref(),
                force,
            };
            Reply::json(&scm::branch(&git, &root, input, slow_ms).await?)
        })
    });
    registry.add("git.log", |call| {
        Box::pin(async move {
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
        })
    });
    registry.add("git.blame", |call| {
        Box::pin(async move {
            let BlameParams { git, cwd, path } = call.params()?;
            let path = parse::relative_path(&path)?;
            Reply::json(&blame::blame(&Git::new(git, call.scope), &cwd, path).await?)
        })
    });
    registry.add("git.commitDetail", |call| {
        Box::pin(async move {
            let ShaParams { git, root, sha } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::commit_detail(&git, &root, &sha).await?)
        })
    });
    registry.add("git.commitDiff", |call| {
        Box::pin(async move {
            let CommitDiffParams {
                git,
                root,
                sha,
                path,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&scm::commit_diff(&git, &root, &sha, parse::relative_path(&path)?).await?)
        })
    });
    registry.add("git.historyAction", |call| {
        Box::pin(async move {
            let HistoryParams {
                git,
                root,
                action,
                sha,
                mode,
                name,
                slow_ms,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(
                &scm::history_action(&git, &root, action, &sha, &mode, &name, slow_ms).await?,
            )
        })
    });
    registry.add("git.primaryRoot", |call| {
        Box::pin(async move {
            let At { git, cwd } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&read::primary_root(&git, &cwd).await?)
        })
    });
    registry.add("git.unlanded", |call| {
        Box::pin(async move {
            let At { git, cwd } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&unlanded::unlanded(&git, &cwd).await?)
        })
    });
    project::register(registry);
    registry.add("git.originFacts", |call| {
        Box::pin(async move {
            let OriginParams {
                git,
                cwd,
                timeout_ms,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&origin::facts(&git, &cwd, timeout_ms).await)
        })
    });
    registry.add("git.worktreePlan", |call| {
        Box::pin(async move {
            let PlanParams {
                git,
                cwd,
                checkout_spelling,
                base_ref,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&worktree::plan(&git, &cwd, checkout_spelling, base_ref.as_deref()).await?)
        })
    });
    registry.add("git.renameUnpushed", |call| {
        Box::pin(async move {
            let RenameParams { git, cwd, from, to } = call.params()?;
            let git = Git::new(git, call.scope);
            let branch = worktree::rename_unpushed(&git, &cwd, &from, &to).await?;
            Reply::json(&serde_json::json!({ "branch": branch }))
        })
    });
    registry.add("git.sparsePresets", |call| {
        Box::pin(async move {
            let At { git, cwd } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&sparse::presets(&git, &cwd).await?)
        })
    });
    registry.add("git.worktreePrefetch", |call| {
        Box::pin(async move {
            let At { git, cwd } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&worktree::prefetch(&git, &cwd).await?)
        })
    });
    registry.add("git.worktreeAdmit", |call| Box::pin(admission::admit(call)));
    registry.add("git.worktreeRelease", |call| {
        crate::server::at_once(admission::release(call))
    });
    registry.add("git.worktreeAdd", |call| {
        Box::pin(admission::checkout(call))
    });
    registry.add("git.worktreeRemoval", |call| {
        Box::pin(async move {
            let RemovalParams {
                git,
                path,
                roots,
                force,
                branch,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&worktree::removal(&git, &path, &roots, force, branch.as_deref()).await?)
        })
    });
    registry.add("git.leftBehind", |_call| {
        Box::pin(async move {
            let entries = left_behind::file()
                .map(|file| left_behind::list(&file))
                .unwrap_or_default();
            Reply::json(&entries)
        })
    });
    registry.add("git.leftBehindRemove", |call| {
        Box::pin(async move {
            let LeftBehindParams { git, path } = call.params()?;
            let git = Git::new(git, call.scope);
            let Some(file) = left_behind::file() else {
                return Reply::json(&left_behind::Swept::Kept {
                    reason: "nothing is written down".into(),
                });
            };
            Reply::json(&left_behind::sweep_one(&git, &file, &path).await?)
        })
    });
    registry.add("git.worktreeRemove", |call| {
        Box::pin(async move {
            let RemoveParams {
                git,
                primary,
                path,
                expect,
                work,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&worktree::remove(&git, &primary, &path, expect, work.as_ref()).await?)
        })
    });
    registry.add("git.sessionWorktreeSnapshot", |call| {
        Box::pin(async move {
            let SnapshotParams { session, policy } = call.params()?;
            let git = Git::new(session.git, call.scope);
            Reply::json(&worktree::snapshot(&git, &session.worktree, policy).await?)
        })
    });
    registry.add("git.sessionWorktreeRemoval", |call| {
        Box::pin(async move {
            let LifecycleParams { git, worktree } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&worktree::session_removal(&git, &worktree).await?)
        })
    });
    registry.add("git.sessionWorktreeRemove", |call| {
        Box::pin(async move {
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
        })
    });
    registry.add("git.branchFacts", |call| {
        Box::pin(async move {
            let WorktreeParams { git, worktree } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&branches::facts(&git, &worktree).await?)
        })
    });
    registry.add("git.branchEvidence", |call| {
        Box::pin(async move {
            let EvidenceParams {
                git,
                worktree,
                diff_chars,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&branches::evidence(&git, &worktree, diff_chars).await?)
        })
    });
    registry.add("git.mergeCheck", |call| {
        Box::pin(async move {
            let WorktreeParams { git, worktree } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&branches::merge_check(&git, &worktree).await?)
        })
    });
    registry.add("git.predictMerge", |call| {
        Box::pin(async move {
            let WorktreeParams { git, worktree } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&branches::predict(&git, &worktree).await?)
        })
    });
    registry.add("git.landingFacts", |call| {
        Box::pin(async move {
            let WorktreeParams { git, worktree } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&branches::landing_facts(&git, &worktree).await?)
        })
    });
    registry.add("git.dropPublishedWork", |call| {
        Box::pin(async move {
            let PublishedWork {
                git,
                cwd,
                branch,
                accepted,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&branches::drop_landed_remote(&git, &cwd, &branch, Some(&accepted)).await?)
        })
    });
    registry.add("git.mergeBranch", |call| {
        Box::pin(async move {
            let MergeParams {
                git,
                worktree,
                base_branch,
                label,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&branches::merge(&git, &worktree, &base_branch, &label).await?)
        })
    });
    registry.add("git.removeSafeWorktree", |call| {
        Box::pin(async move {
            let SafeRemoveParams {
                git,
                worktree,
                keep_branch,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&branches::remove_safe(&git, &worktree, keep_branch, None).await?)
        })
    });
    registry.add("git.discardCheck", |call| {
        Box::pin(async move {
            let WorktreeParams { git, worktree } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&branches::discard_check(&git, &worktree).await?)
        })
    });
    registry.add("git.discardRemove", |call| {
        Box::pin(async move {
            let DiscardRemoveParams { git, worktree, tip } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&branches::discard_remove(&git, &worktree, &tip).await?)
        })
    });
    registry.add("git.orphanRepositories", |call| {
        Box::pin(async move {
            let OrphanRoots { git, roots } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&orphans::repositories(&git, roots).await?)
        })
    });
    registry.add("git.orphanProject", |call| {
        Box::pin(async move {
            let At { git, cwd } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&orphans::project(&git, &cwd).await?)
        })
    });
    registry.add("git.orphanCandidates", |call| {
        Box::pin(async move {
            let CandidatesParams {
                git,
                primary,
                roots,
                open,
                only,
                include_locked,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(
                &orphans::candidates(&git, &primary, roots, open, only, include_locked).await?,
            )
        })
    });
    registry.add("git.orphanInspect", |call| {
        Box::pin(async move {
            let InspectParams {
                git,
                primary,
                candidates,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(&orphans::inspect(&git, &primary, &candidates).await?)
        })
    });
    registry.add("git.removeOrphanWorktree", |call| {
        Box::pin(async move {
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
        })
    });
    registry.add("git.worktreeSeed", |call| {
        Box::pin(async move {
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
        })
    });
    registry.add("git.worktreeHook", |call| {
        Box::pin(async move {
            let HookParams {
                git,
                primary,
                worktree,
                script,
                log,
                trust,
            } = call.params()?;
            let git = Git::new(git, call.scope);
            Reply::json(
                &seed::hook(&git, &primary, &worktree, &script, &log, trust.as_ref()).await?,
            )
        })
    });
    registry.add("git.worktreeHookApprove", |call| {
        Box::pin(async move {
            let HookApproveParams {
                file,
                primary,
                sha256,
            } = call.params()?;
            seed::trust_approve(&seed::TrustParams { file }, &primary, &sha256)?;
            Reply::json(&serde_json::Value::Null)
        })
    });
}
