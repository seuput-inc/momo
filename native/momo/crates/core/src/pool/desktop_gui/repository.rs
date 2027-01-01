//! Keep command names, checkout roots, process arguments and credentials on the host.
mod integration;
pub(in crate::pool) mod merged;
mod orphans;
pub(in crate::pool) mod retired;
pub(in crate::pool) mod rules;
#[cfg(all(test, unix))]
mod unfinished_tests;

use super::{Fault, R, Value, desktop_launch, json};
use crate::disk::rules::Removal;
use crate::{
    disk::{Reclaim, Sweep},
    git::{branches, project::default_git_runner, read, run::Git, workspace_roots, worktree},
    pool::{AutoCloseTurn, checkout, desktop_control, removing::Claim, state::Entry},
    server::{Events, Scope},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use momo_base::fs::disk;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use tokio::sync::{Mutex, OnceCell, Semaphore};

pub(super) fn method(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "get_git_blame" => "git.blame",
        "get_git_changes" => "git.changes",
        "get_git_compare" => "git.compare",
        "get_git_diff" => "git.diff",
        // The watched read: an unchanged checkout answers from memory, with no git (`force` reads git now).
        "get_git_fingerprint" => "git.watchedFingerprint",
        "get_git_status" => "git.status",
        "get_git_submodule" => "git.submodule",
        "get_git_submodule_diff" => "git.submoduleDiff",
        "get_git_unlanded" => "git.unlanded",
        "get_nested_repos" => "git.nestedRepos",

        "get_git_image" => "git.picture",
        "git_set_base" => "git.setBase",
        "git_stage" => "git.stage",
        "git_unstage" => "git.unstage",
        "git_discard" => "git.discard",
        "git_commit" => "git.commit",
        "git_commit_message" => "git.staged",
        "git_last_commit_message" => "git.lastCommitMessage",
        "git_undo_commit" => "git.undoCommit",
        "git_remote" => "git.remote",
        "git_stash" => "git.stash",
        "git_operation" => "git.operation",
        "git_rebase_onto" => "git.rebaseOnto",
        "git_resolve_conflict" => "git.resolveConflict",
        "git_branches" => "git.branches",
        "git_branch" => "git.branch",
        "git_log" => "git.log",
        "git_commit_detail" => "git.commitDetail",
        "git_commit_diff" => "git.commitDiff",
        "git_history_action" => "git.historyAction",
        "worktree_prefetch" => "git.worktreePrefetch",
        "worktree_sparse_presets" => "git.sparsePresets",
        "worktree_rename_branch" => "git.renameUnpushed",
        "worktree_removal_preview" | "worktree_remove" => "git.worktreeRemoval",
        "pr_repo" => "gh.prRepo",
        "pr_list" => "gh.prList",
        "pr_get" => "gh.prGet",
        "pr_diff" => "gh.prDiff",
        "pr_create" => "gh.prCreate",
        "pr_checkout" => "gh.repo",
        "pr_draft" => "gh.prDraftPrompt",
        "pr_merge" => "gh.prMerge",
        "pr_review" => "gh.prReview",
        "pr_comment" => "gh.prComment",
        "pr_comments" => "gh.prComments",
        "pr_edit" => "gh.prEdit",
        "github" => "gh.github",
        "gitlab" => "glab.request",
        _ => return None,
    })
}

async fn nested(git: &Git, cwd: &str, repo: &Value) -> R<String> {
    let invalid = || Fault::new("invalid_path", "Expected a nested repository");
    let repo = repo
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && !Path::new(s).is_absolute()
                && !s.split(['/', '\\']).any(|part| part == "..")
        })
        .ok_or_else(invalid)?;
    let base = tokio::fs::canonicalize(cwd).await.map_err(|_| invalid())?;
    let path = tokio::fs::canonicalize(base.join(repo))
        .await
        .map_err(|_| invalid())?;
    if path == base || !path.starts_with(&base) {
        return Err(invalid());
    }
    let root = read::repo_root(git, &path.to_string_lossy())
        .await?
        .ok_or_else(invalid)?;
    if tokio::fs::canonicalize(&root)
        .await
        .map_err(|_| invalid())?
        != path
    {
        return Err(invalid());
    }
    Ok(root)
}

fn forge_args(cmd: &Value) -> R<Value> {
    let kind = cmd["type"].as_str().unwrap_or_default();
    let mut p = json!({"timeoutMs":110000,"cloneTimeoutMs":600000,"logTimeoutMs":120000,
        "background":matches!(kind,"pr_get"|"pr_list"|"github")&&cmd["background"]==true,
        "deleteBranch":cmd["deleteBranch"]==true});
    for key in [
        "state", "limit", "number", "title", "body", "base", "head", "draft", "event", "method",
        "path", "request",
    ] {
        if let Some(value) = cmd.get(key) {
            p[key] = value.clone();
        }
    }
    if matches!(
        kind,
        "pr_checkout" | "pr_merge" | "pr_edit" | "pr_comment" | "pr_comments" | "pr_review"
    ) && !matches!(cmd["number"].as_u64(), Some(1..=9_007_199_254_740_991))
    {
        return Err(Fault::new("pr_not_found", "Invalid PR number"));
    }
    if kind == "pr_list" {
        p["view"] = match cmd["view"].as_str() {
            Some("mine" | "review") => cmd["view"].clone(),
            _ => json!("all"),
        };
        p["filter"] = json!({"draft":cmd["filter"]["draft"]==true});
        for key in ["author", "label", "assignee"] {
            if let Some(s) = cmd["filter"][key]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.starts_with('-') && s.encode_utf16().count() <= 100)
            {
                p["filter"][key] = json!(s);
            }
        }
    }
    Ok(p)
}

async fn call(events: &Events, method: &'static str, p: Value) -> R<Value> {
    call_in(events, method, p, &Scope::detached()).await
}

/// `call` held to `scope`: the gits it runs end once the scope is cancelled.
async fn call_in(events: &Events, method: &'static str, p: Value, scope: &Scope) -> R<Value> {
    let reply = desktop_launch::scoped(events.clone(), method, p, None, scope.clone()).await?;
    let data: Value = serde_json::from_str(reply.result.get()).map_err(Fault::internal)?;
    if method == "git.picture" {
        let before = data["mime"]
            .as_str()
            .zip(reply.bin)
            .map(|(mime, bytes)| format!("data:{mime};base64,{}", STANDARD.encode(bytes)));
        return Ok(json!({"before":before}));
    }
    Ok(data)
}

/// Commands that change a checkout's status (its files, index, HEAD, refs or stash). Once one ends, failed or not, the
/// watched fingerprint forgets the checkout, so no read after it answers from before it while its file events are on
/// their way.
fn changes_checkout(kind: &str) -> bool {
    matches!(
        kind,
        "git_stage"
            | "git_unstage"
            | "git_discard"
            | "git_commit"
            | "git_undo_commit"
            | "git_remote"
            | "git_stash"
            | "git_operation"
            | "git_rebase_onto"
            | "git_resolve_conflict"
            | "git_branch"
            | "git_history_action"
            | "worktree_rename_branch"
            | "pr_checkout"
            | "pr_merge"
    )
}

/// Reads a page polls in the background (`get_*`: the Changes panel's fingerprint, the status, a diff, the nested
/// repositories). They change nothing, so their gits run below normal priority, a few at once across every window
/// (`POLLS`), and end with their request: a poll whose page moved on never leaves a git running to its timeout.
fn polled(kind: &str) -> bool {
    kind.starts_with("get_")
}

/// Whether a page command is a polled read of a checkout that `run` holds to its request ([`Poll`]): dropped with it on
/// the hub thread (`on_pool_for`), it ends its gits and gives its slot back. A change to the checkout never is.
pub(super) fn ends_with_caller(kind: &str) -> bool {
    polled(kind) && method(kind).is_some()
}

/// How many polled reads run at once across every window and tab: half this computer's cores, two to four. The rest
/// wait their turn, and give it up when their request goes.
fn poll_slots() -> usize {
    std::thread::available_parallelism()
        .map_or(2, |cores| cores.get() / 2)
        .clamp(2, 4)
}

static POLLS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(poll_slots()));

/// A polled read's scope: cancelled once the read's future is dropped (its window closed, its tab changed), which ends
/// the gits it still runs ([`crate::run`]: SIGTERM, the kill 2 s later). An answered read has none left.
struct Poll(Scope);

impl Drop for Poll {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

async fn with_scope(kind: &str, work: impl AsyncFnOnce(&Scope) -> R<Value>) -> R<Value> {
    if polled(kind) {
        let poll = Poll(Scope::detached());
        let _slot = POLLS.acquire().await.map_err(Fault::internal)?;
        work(&poll.0).await
    } else {
        // A change to the checkout runs to its end once started, whatever becomes of the page that asked.
        work(&Scope::detached()).await
    }
}

/// `tab`: the one that asks.
pub(super) async fn run(
    events: &Events,
    method: &'static str,
    tab: &str,
    cwd: &str,
    cmd: &Value,
) -> R<Value> {
    let kind = cmd["type"].as_str().unwrap_or_default();
    let result = with_scope(kind, async |scope| {
        command(events, method, tab, cwd, cmd, scope).await
    })
    .await;
    if changes_checkout(kind) {
        crate::git::forget_fingerprints(cwd);
    }
    if merged::ui_merge(cmd, &result) {
        merged::changed();
    }
    result
}

async fn command(
    events: &Events,
    method: &'static str,
    tab: &str,
    cwd: &str,
    cmd: &Value,
    scope: &Scope,
) -> R<Value> {
    let kind = cmd["type"].as_str().unwrap_or_default();
    let runner = default_git_runner().await.map(|mut runner| {
        runner.below_normal = polled(kind);
        runner
    });
    if method.starts_with("gh.") || method == "glab.request" {
        let mut p = forge_args(cmd)?;
        p["cwd"] = json!(cwd);
        p["git"] = json!(runner);
        p["gh"] = json!(crate::gh::auth::natives::default_runner().await);
        if let Some(bin) = crate::tools::env::resolve_bin("glab").await {
            p["glab"] = json!({"bin":bin,"spawnEnv":true,"args":[],"timeoutMs":60000,"maxBytes":16777216,"envUnset":["LC_ALL"],
                "env":{"GLAB_NO_PROMPT":"1","GLAB_CHECK_UPDATE":"false","NO_COLOR":"1","GIT_ASKPASS":"true","GIT_EDITOR":"true","GIT_TERMINAL_PROMPT":"0","LC_MESSAGES":"C"}});
        }
        return call(events, method, p).await;
    }
    let runner = runner.ok_or_else(|| Fault::new("git_missing", "Git is unavailable"))?;
    let git = Git::new(runner.clone(), scope.clone());
    let nested_root;
    let cwd = if matches!(kind, "worktree_prefetch" | "worktree_sparse_presets") {
        cmd["baseCwd"].as_str().unwrap_or(cwd)
    } else if let Some(repo) = cmd
        .get("repo")
        .filter(|_| kind.starts_with("git_") || kind.starts_with("get_git_"))
    {
        nested_root = nested(&git, cwd, repo).await?;
        &nested_root
    } else {
        cwd
    };
    let mut p = json!({"git":runner,"cwd":cwd,"slowMs":300000,"pointer":cmd["pointer"]==true,
        "amend":cmd["amend"]==true,"force":cmd["force"]==true,"newName":cmd["newName"].as_str().unwrap_or_default(),
        "rev":cmd["against"].as_str().unwrap_or("HEAD")});
    for key in [
        "path",
        "paths",
        "submodule",
        "against",
        "message",
        "action",
        "rebase",
        "base",
        "side",
        "name",
        "limit",
        "skip",
        "query",
        "branch",
        "sha",
        "mode",
        "from",
        "to",
    ] {
        if let Some(value) = cmd.get(key) {
            p[key] = value.clone();
        }
    }
    if matches!(kind, "git_stage" | "git_unstage") && cmd["paths"] == "all" {
        p["paths"] = Value::Null;
    }
    if kind == "git_history_action" {
        p["mode"] = match cmd["mode"].as_str() {
            Some("soft" | "hard") => cmd["mode"].clone(),
            _ => json!("mixed"),
        };
        p["name"] = json!(cmd["name"].as_str().unwrap_or_default());
    }
    if kind.starts_with("git_") || kind == "get_git_image" {
        p["root"] = json!(
            read::repo_root(&git, cwd)
                .await?
                .ok_or_else(|| Fault::new("not_a_repo", "Not a git repository"))?
        );
    } else if kind == "get_git_fingerprint" {
        p["root"] = cmd["root"].clone();
    }
    if method == "git.worktreeRemoval" {
        let home = momo_base::paths::momo_home();
        let preview = kind == "worktree_removal_preview";
        let force = cmd["force"] == true;
        p["roots"] = json!([
            momo_base::paths::workspaces_root(&home),
            momo_base::paths::legacy_worktrees_root(&home)
        ]);
        p["force"] = json!(preview || force);
        let cleared = call(events, method, p).await?;
        if preview {
            return Ok(json!({"identity":cleared["expect"],"work":cleared["work"]}));
        }
        if force
            && (cleared["expect"] != cmd["approvedIdentity"]
                || cleared["work"] != cmd["approvedWork"])
        {
            return Err(Fault::new(
                "approval_changed",
                "Review the worktree again before removing it.",
            ));
        }
        let primary = cleared["primary"]
            .as_str()
            .ok_or_else(|| Fault::internal("Missing primary"))?;
        let tree = cleared["path"]
            .as_str()
            .ok_or_else(|| Fault::internal("Missing checkout"))?;
        let ctx =
            crate::pool::ctx_of(super::super::DESKTOP).ok_or_else(super::super::no_desktop)?;
        let real = disk::nearest_real(Path::new(tree)).await;
        let _claim = claim_beside(&ctx, &real, false, Some(tab)).await?;
        let report = checkout::archive(&git, primary, tree).await;
        if !force && report?.is_some_and(|r| r["ok"] != true) {
            return Err(Fault::new("worktree_archive_failed", "Archive hook failed"));
        }
        let _lock = checkout::lock(primary).await;
        return call(events,"git.worktreeRemove",json!({"git":runner,"primary":primary,"path":tree,"expect":cleared["expect"],"work":force.then_some(&cmd["approvedWork"])})).await;
    }
    let data = call_in(events, method, p.clone(), scope).await?;
    if method == "git.staged" {
        if data["staged"] != true {
            return Err(Fault::new("nothing_staged", "Stage changes first"));
        }
        return Ok(json!({"root":p["root"]}));
    }
    Ok(data)
}

/// The admission and checkout share one private connection. A request id
/// correlates progress within the tab, never selects a window or a peer.
pub(super) async fn checkout(ctx: &super::Ctx, tab: &str, cwd: &str, cmd: &Value) -> R<Value> {
    let (frames, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let events = Events::new(&frames);
    let creating = cmd["type"] == "worktree_create";
    let step = if creating { "create" } else { "prepare" };
    let work = async {
        if creating {
            create(&events, cwd, cmd, checkout::recorded_folders().await?).await
        } else {
            prepare(&events, cwd, cmd).await
        }
    };
    tokio::pin!(work);
    let publish = |wait: Value| {
        super::super::peer::emit(tab, "worktreeWait", &wait);
        ctx.worktree_wait(tab, wait);
    };
    let mut pending = None;
    loop {
        tokio::select! {
            biased;
            Some(frame) = rx.recv() => {
                let Ok(event) = serde_json::from_slice::<Value>(&frame.into_parts().0) else {continue};
                if let Some(wait) = wait_frame(&event, step) {
                    pending = (!wait["wait"].is_null()).then(|| wait["requestId"].clone());
                    publish(wait);
                }
            }
            result = &mut work => {
                // Admission can fail while waiting, or complete in the same
                // poll that enqueued the clear. Never leave a visible wait.
                if let Some(id) = pending {
                    publish(json!({"requestId":id,"step":step,"wait":null}));
                }
                return result;
            }
        }
    }
}

fn wait_frame(event: &Value, step: &str) -> Option<Value> {
    let data = &event["data"];
    let id = data["id"].as_str()?;
    (event["event"] == "git.worktreeWait" && !id.is_empty() && id.len() <= 100)
        .then(|| json!({"requestId":id,"step":step,"wait":data["wait"]}))
}

async fn prepare(events: &Events, cwd: &str, cmd: &Value) -> R<Value> {
    let primary = checkout_primary(cwd, cmd).await?;
    checkout::prepare(
        events,
        &json!({"primary":primary,"tree":cmd["path"],"requestId":cmd["requestId"]}),
    )
    .await
}

pub(in crate::pool) async fn checkout_primary(cwd: &str, cmd: &Value) -> R<String> {
    let runner = default_git_runner()
        .await
        .ok_or_else(|| Fault::new("git_missing", "Git is unavailable"))?;
    let git = Git::new(runner, Scope::detached());
    let primary = read::primary_root(&git, cmd["baseCwd"].as_str().unwrap_or(cwd)).await?;
    let tree = cmd["path"]
        .as_str()
        .ok_or_else(|| Fault::invalid_params("Missing checkout"))?;
    let root = read::repo_root(&git, tree)
        .await?
        .ok_or_else(|| Fault::new("not_a_worktree", "Missing checkout root"))?;
    let real = tokio::fs::canonicalize(tree).await.map_err(Fault::io)?;
    let base = tokio::fs::canonicalize(&primary).await.map_err(Fault::io)?;
    let owner = read::primary_root(&git, tree).await?;
    if tokio::fs::canonicalize(owner).await.map_err(Fault::io)? != base
        || real == base
        || real != tokio::fs::canonicalize(root).await.map_err(Fault::io)?
    {
        return Err(Fault::new(
            "not_a_worktree",
            "Expected a linked checkout of this repository",
        ));
    }
    Ok(primary)
}

struct Pending {
    args: Value,
    result: OnceCell<(Instant, R<Value>)>,
}
type Requests = HashMap<String, Arc<Pending>>;

async fn create(events: &Events, cwd: &str, cmd: &Value, taken: Vec<String>) -> R<Value> {
    static REQUESTS: LazyLock<Mutex<Requests>> = LazyLock::new(Mutex::default);
    let mut args = json!({"baseCwd":cmd["baseCwd"].as_str().unwrap_or(cwd),"name":cmd["name"]});
    for key in ["baseRef", "branchPrefix", "branch", "sparse", "prepare"] {
        if let Some(v) = cmd.get(key) {
            args[key] = v.clone();
        }
    }
    let Some(id) = cmd["requestId"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 100)
    else {
        return checkout::create_page(events, &args, taken).await;
    };
    args["requestId"] = json!(id);
    let request = {
        let mut requests = REQUESTS.lock().await;
        requests.retain(|_, r| {
            r.result
                .get()
                .is_none_or(|(at, result)| result.is_ok() && at.elapsed().as_secs() < 600)
        });
        requests
            .entry(id.into())
            .or_insert_with(|| {
                Arc::new(Pending {
                    args: args.clone(),
                    result: OnceCell::new(),
                })
            })
            .clone()
    };
    if request.args != args {
        return Err(Fault::new(
            "invalid_request",
            "This request id was used for a different worktree",
        ));
    }
    request
        .result
        .get_or_init(|| async {
            let result = checkout::create_page(events, &args, taken).await;
            (Instant::now(), result)
        })
        .await
        .1
        .clone()
}

/// The real folders, also of one that is gone: a session whose subfolder was deleted still holds the checkout around it.
async fn real_folders(mut paths: Vec<String>) -> Vec<String> {
    for path in &mut paths {
        let real = disk::nearest_real(Path::new(path)).await;
        *path = real.to_string_lossy().into_owned();
    }
    paths
}

fn folders(entry: &Entry) -> impl Iterator<Item = &str> {
    let tree = entry.worktree.as_ref().and_then(|w| w["path"].as_str());
    entry.cwd.as_deref().into_iter().chain(tree)
}

/// The folders each open tab but `except` uses.
fn tab_folders(ctx: &super::Ctx, except: Option<&str>) -> Vec<Vec<String>> {
    ctx.with(|pool| {
        let local = pool.entries.iter().filter(|e| e.device.is_none());
        let local = local.filter(|e| except != Some(e.tab_id.as_str()));
        local
            .map(|e| folders(e).map(str::to_owned).collect())
            .collect()
    })
}

pub(in crate::pool) fn open_folders(ctx: &super::Ctx) -> Vec<String> {
    tab_folders(ctx, None).concat()
}

/// Whether an open tab but `except` uses `path` or a folder in it. The tabs are those of this very moment.
async fn tabs_in(ctx: &super::Ctx, path: &Path, except: Option<&str>) -> bool {
    let folders = real_folders(tab_folders(ctx, except).concat()).await;
    let path = path.to_string_lossy();
    folders.iter().any(|s| crate::disk::cleanup_holds(&path, s))
}

fn in_use() -> Fault {
    Fault::new("in_use", "This worktree is in use")
}

async fn claim_removal(ctx: &super::Ctx, events: &Events, path: &Path) -> R<Claim> {
    unused(events, path).await?;
    claim_folder(ctx, path).await
}

/// No program runs in the checkout (Windows cannot tell).
async fn unused(events: &Events, path: &Path) -> R<()> {
    let processes = call(events, "disk.processFolders", json!({})).await?;
    let folders = processes.as_array().ok_or_else(|| {
        Fault::new(
            "processes_unknown",
            "Cannot check which programs use this checkout",
        )
    })?;
    let used = folders
        .iter()
        .filter_map(Value::as_str)
        .any(|s| crate::disk::cleanup_holds(&path.to_string_lossy(), s));
    if used {
        return Err(in_use());
    }
    Ok(())
}

pub(in crate::pool) async fn claim_folder(ctx: &super::Ctx, path: &Path) -> R<Claim> {
    claim(ctx, path, false).await
}

async fn claim(ctx: &super::Ctx, path: &Path, yields: bool) -> R<Claim> {
    claim_beside(ctx, path, yields, None).await
}

/// `own`: the tab that asks for the removal of the worktree it works in, and closes once that is gone. Any other tab in
/// there keeps it, whatever became of `own` meanwhile. The folder is claimed by its real name, whatever name the caller
/// has for it: an open, a landing and a restore look for that one.
async fn claim_beside(ctx: &super::Ctx, path: &Path, yields: bool, own: Option<&str>) -> R<Claim> {
    let path = disk::nearest_real(path).await;
    let claim = Claim::take(ctx, &path, yields).ok_or_else(in_use)?;
    if tabs_in(ctx, &path, own).await {
        return Err(in_use());
    }
    Ok(claim)
}

/// Desktop callbacks have no Node host to finish the operation. Keep the repository
/// lock across the hooks, and the same admission fence as an orphan removal.
pub(in crate::pool) async fn worker_worktree(
    ctx: &super::Ctx,
    method: &str,
    args: &Value,
) -> R<Value> {
    worker_worktree_on(ctx, method, args, || {
        crate::agentctl::service::instance(desktop_control::PORT)
    })
    .await
}

async fn worker_worktree_on(
    ctx: &super::Ctx,
    method: &str,
    args: &Value,
    control: impl FnOnce() -> R<crate::agentctl::service::AgentControl>,
) -> R<Value> {
    let mut tree: branches::WorktreeRef =
        serde_json::from_value(args["worktree"].clone()).map_err(Fault::invalid_params)?;
    let runner = default_git_runner()
        .await
        .ok_or_else(|| Fault::new("git_missing", "Git is unavailable"))?;
    let git = Git::new(runner, Scope::detached());
    let primary = read::primary_root(&git, &tree.base_cwd).await?;
    let _lock = checkout::lock(&primary).await;
    let (repo, path) = worktree::registered_linked(&git, &tree.path).await?;
    if !momo_base::paths::same_folder(Path::new(&repo), Path::new(&primary)) {
        return Err(Fault::new(
            "not_a_worktree",
            "Worker checkout changed repositories",
        ));
    }
    if method == "mergeBranch" {
        let label = args["label"].as_str().unwrap_or_default();
        return merge_worker(&git, &tree, label).await;
    }
    let (events, dir) = ctx
        .with(|p| {
            p.desktop
                .as_ref()
                .map(|d| (d.events.clone(), d.profile.join("disk-care")))
        })
        .ok_or_else(super::super::no_desktop)?;
    // Windows has no process cwd inventory. Only the worker's own retirement
    // after its session exit receipt can use Git's held-folder retry there.
    let control = control()?;
    let Some(home) = disk::real(&control.momo_home).await else {
        return Ok(Value::Null);
    };
    // Check the original spelling before strip_prefix can erase a dot step.
    // Creation uses the configured home (/var), Git its real path (/private/var).
    let requested = Path::new(&tree.path);
    let relative = requested.strip_prefix(&control.momo_home);
    let root = if relative.is_ok() {
        &control.momo_home
    } else {
        &home
    };
    let Some(identity) = worktree::managed_worker(root, &repo, requested) else {
        return Ok(Value::Null);
    };
    if let Ok(relative) = relative {
        tree.path = disk::spelled(&home.join(relative));
    }
    let path = Path::new(&path);
    let session = args["session"].as_str().map(str::to_owned);
    let users = BuildSweep::holding(ctx, control, |control| control.checkout_users()).await?;
    if !momo_base::paths::same_folder(path, Path::new(&tree.path))
        || users.working.uses_branch(&tree.branch)
        || session
            .as_deref()
            .is_some_and(|id| users.working.uses_session(id))
        || users
            .occupied
            .iter()
            .any(|cwd| crate::disk::cleanup_holds(&tree.path, cwd))
    {
        return Ok(Value::Null);
    }
    if !cfg!(windows) || session.is_none() {
        unused(&events, path).await?;
    }
    // An open wins until the archive hook starts, or until Git removes the folder without a hook.
    let claim = claim(ctx, path, true).await?;
    let Some(mut history) = retired::idle_sessions(&users, &tree.path, u64::MAX).await? else {
        return Ok(Value::Null);
    };
    // A closing worker can disappear from the published catalog before
    // its checkout claim. Require its own transcript independently.
    if let Some(id) = session.as_deref()
        && !history.verify(&users, id).await
    {
        return Ok(Value::Null);
    }
    let current = users.recheck();
    let port = ctx.out.id();
    let checkout = tree.path.clone();
    let mut ids = history.ids();
    ids.extend(session);
    let go = last_word(&claim, ids, move || {
        !history.unchanged(&users.control)
            || !current()
            || crate::pool::windows_lifecycle::pending_exit_in(port, &checkout)
            || worktree::managed_worker(&home, &repo, Path::new(&checkout)).as_ref()
                != Some(&identity)
    });
    let saved = dir
        .to_str()
        .ok_or_else(|| Fault::internal("Invalid disk-care path"))?;
    let commit = branches::branch_tip(&git, &primary, &tree.branch).await;
    let removed = remove_worker(&git, &tree, Some(saved), &go).await;
    let row = Removal {
        source: "worker-retired",
        trigger: args["trigger"].as_str().unwrap_or("worker-closed").into(),
        reason: "merged".into(),
        repo: primary,
        path: Some(tree.path.clone()),
        branch: Some(tree.branch.clone()),
        commit: commit.ok().flatten(),
        folder_removed: removed.as_ref().is_ok_and(|answer| !answer.is_null()),
        ..Default::default()
    };
    note_gone(&git, &dir, row).await;
    removed
}

/// Notes what is gone after a removal, whatever its last step answered: git may have failed once the folder went.
async fn note_gone(git: &Git, dir: &Path, mut row: Removal) {
    let path = row.path.as_deref().map(Path::new);
    row.folder_removed |= path.is_some_and(|path| matches!(path.try_exists(), Ok(false)));
    if !row.folder_removed {
        return;
    }
    if let Some(branch) = &row.branch {
        let tip = branches::branch_tip(git, &row.repo, branch).await;
        row.branch_removed = matches!(tip, Ok(None));
    }
    note(dir, row).await;
}

/// The record in `cleanup.json` never changes what a cleanup decides or answers.
async fn note(dir: &Path, mut row: Removal) {
    row.at = momo_base::clock::now_ms();
    let file = dir.join("cleanup.json");
    let _ = read::blocking(move || crate::disk::rules::record_removal(&file, &row)).await;
}

/// Keep every veto inside the claim. Git may ask again after an archive
/// hook has already dismantled the checkout and the decision is final.
fn last_word(
    claim: &Claim,
    sessions: Vec<String>,
    busy: impl Fn() -> bool + Send + Sync + 'static,
) -> impl Fn() -> bool + Send + Sync + 'static {
    claim.commit(move || {
        busy()
            || sessions
                .iter()
                .any(|id| crate::sessions::deleted::asked(id))
    })
}

async fn merge_worker(git: &Git, tree: &branches::WorktreeRef, label: &str) -> R<Value> {
    let base = match branches::merge_check(git, tree).await? {
        branches::MergeCheck::Ready {
            base_branch: Some(base),
        } => base,
        branches::MergeCheck::Ready { .. } => {
            return Err(branches::branch_error("Detached parent checkout"));
        }
        branches::MergeCheck::Refused(reason) => return Ok(json!(reason)),
    };
    if let Some(hook) = checkout::merge_hook(git, &tree.base_cwd, &tree.path, false).await? {
        if hook["ok"] != true {
            return Ok(json!({"merged":false,"reason":"hook","hook":hook}));
        }
        // A hook can change either checkout while it runs.
        match branches::merge_check(git, tree).await? {
            branches::MergeCheck::Ready { base_branch } if base_branch.as_ref() == Some(&base) => {}
            branches::MergeCheck::Ready { .. } => {
                return Err(branches::branch_error("Parent branch changed"));
            }
            branches::MergeCheck::Refused(reason) => return Ok(json!(reason)),
        }
    }
    let mut result = json!(branches::merge(git, tree, &base, label).await?);
    if result["merged"] == true {
        match checkout::merge_hook(git, &tree.base_cwd, &tree.path, true).await {
            Ok(Some(report)) if report["ok"] != true => result["postMerge"] = report,
            Err(error) => {
                result["postMerge"] =
                    json!({"script":".momo/worktree-post-merge","outputTail":error.message})
            }
            _ => {}
        }
    }
    Ok(result)
}

async fn remove_worker(
    git: &Git,
    tree: &branches::WorktreeRef,
    saved: Option<&str>,
    go: &(dyn Fn() -> bool + Sync),
) -> R<Value> {
    let landing = json!(branches::worker_landing(git, tree).await?);
    #[cfg(test)]
    tests::judged(&tree.path).await;
    if landing["clean"] != true || landing["landed"] != true {
        return Ok(Value::Null);
    }
    // The hook takes apart what a reopened session would use.
    if checkout::archives(&tree.base_cwd, &tree.path) {
        // Judge it as the removal will, up to its last word: a lock, a hidden change or an ignored file no other copy
        // holds would be found only after the hook had deleted it (#1337).
        let removable = AtomicBool::new(false);
        let judge = || {
            removable.store(true, Ordering::Relaxed);
            false
        };
        branches::retire_worker(git, tree, saved, &judge).await?;
        if !removable.into_inner() || !go() {
            return Ok(Value::Null);
        }
        if checkout::archive(git, &tree.base_cwd, &tree.path)
            .await?
            .is_some_and(|hook| hook["ok"] != true)
        {
            return Err(Fault::new("worktree_archive_failed", "Archive hook failed"));
        }
        #[cfg(test)]
        tests::judged(&tree.path).await;
    }
    Ok(json!(branches::retire_worker(git, tree, saved, go).await?))
}

/// Takes back the worktree of an open that failed, as long as nobody used it: null when it stays. Nobody asked for this
/// either, so the claim yields to whoever opens the folder until git deletes it.
pub(in crate::pool) async fn discard(ctx: &super::Ctx, worktree: &Value) -> R<Value> {
    let tree: branches::WorktreeRef =
        serde_json::from_value(worktree.clone()).map_err(Fault::invalid_params)?;
    let runner = default_git_runner()
        .await
        .ok_or_else(|| Fault::new("unsupported", "This desktop cannot handle git."))?;
    let git = Git::new(runner, Scope::detached());
    // The lock every other change of this repository takes. A base that is no repository has nothing to discard, which
    // the check below answers.
    let primary = read::primary_root(&git, &tree.base_cwd).await;
    let _lock = checkout::lock(primary.as_deref().unwrap_or(&tree.base_cwd)).await;
    let Some(checked) = branches::discard_check(&git, &tree).await? else {
        return Ok(Value::Null);
    };
    let Some(real) = disk::real(&tree.path).await else {
        return Ok(Value::Null);
    };
    // A tab or another removal has it, or a restore fills it.
    let Ok(claim) = claim(ctx, &real, true).await else {
        return Ok(Value::Null);
    };
    let path = real.to_string_lossy();
    if retired::stored_folders(ctx)
        .await?
        .iter()
        .any(|cwd| crate::disk::cleanup_holds(&path, cwd))
    {
        return Ok(Value::Null);
    }
    #[cfg(test)]
    tests::judged(&tree.path).await;
    if !claim.commit(|| false)() {
        return Ok(Value::Null);
    }
    let checked = json!(checked);
    let tip = checked["tip"]
        .as_str()
        .ok_or_else(|| Fault::internal("Missing tip"))?;
    Ok(json!(branches::discard_remove(&git, &tree, tip).await?))
}

/// Held by the one reclaim that runs.
static FREEING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

type Holds = Arc<
    dyn Fn(
            &crate::agentctl::service::AgentControl,
        ) -> Option<crate::agentctl::service::work::BuildUsers>
        + Send
        + Sync,
>;

/// Open items hold incremental builds. Even an idle tab holds the checkout itself.
struct BuildSweep<'a> {
    ctx: &'a super::Ctx,
    holds: Holds,
    control: crate::agentctl::service::AgentControl,
    working: crate::agentctl::service::work::BuildUsers,
    occupied: HashSet<String>,
}

impl<'a> BuildSweep<'a> {
    /// Before build output goes.
    async fn read(ctx: &'a super::Ctx) -> R<Self> {
        let control = crate::agentctl::service::instance(desktop_control::PORT)?;
        Self::holding(ctx, control, |control| control.build_users()).await
    }

    /// Before a whole checkout or its branch goes: any unfinished item keeps it, a planned one too.
    async fn checkouts(ctx: &'a super::Ctx) -> R<Self> {
        let control = crate::agentctl::service::instance(desktop_control::PORT)?;
        Self::holding(ctx, control, |control| control.checkout_users()).await
    }

    async fn merged(
        ctx: &'a super::Ctx,
        control: crate::agentctl::service::AgentControl,
        path: &str,
        branch: &str,
    ) -> R<Self> {
        let (path, branch) = (path.to_owned(), branch.to_owned());
        Self::holding(ctx, control, move |control| {
            control.merged_build_users(&path, &branch)
        })
        .await
    }

    async fn holding(
        ctx: &'a super::Ctx,
        control: crate::agentctl::service::AgentControl,
        holds: impl Fn(
            &crate::agentctl::service::AgentControl,
        ) -> Option<crate::agentctl::service::work::BuildUsers>
        + Send
        + Sync
        + 'static,
    ) -> R<Self> {
        let working = holds(&control)
            .ok_or_else(|| Fault::new("items_unknown", "Cannot check worker assignments"))?;
        if working.damaged_receipts {
            static DIAGNOSED: std::sync::Once = std::sync::Once::new();
            DIAGNOSED.call_once(|| {
                crate::disk::report_degraded(
                    "paired-item-opens.json",
                    "Incomplete receipts. Keeping uncertain paired assignments.",
                )
            });
        }
        // An index is only a way to locate known workers. A worktree needs no saved session of its own.
        let catalog = if working.sessions.is_empty() {
            json!([])
        } else {
            desktop_control::stored_sessions(ctx).await?
        };
        let mut occupied = control.working_folders(
            &working,
            catalog.as_array().ok_or_else(super::super::no_desktop)?,
        );
        // An item can link to a symlink. Keep both its checkout and its destination.
        let real = real_folders(occupied.iter().cloned().collect()).await;
        occupied.extend(real);
        Ok(Self {
            ctx,
            holds: Arc::new(holds),
            control,
            working,
            occupied,
        })
    }

    fn protected(&self, checkout: &str) -> bool {
        self.working.unverified_checkout(checkout)
            || self
                .occupied
                .iter()
                .any(|path| crate::disk::cleanup_holds(checkout, path))
    }

    fn current(&self) -> bool {
        (self.holds)(&self.control).as_ref() == Some(&self.working)
    }

    /// The final git check can run off the pool thread. Only take the item bindings with it.
    fn recheck(&self) -> impl Fn() -> bool + Send + Sync + 'static + use<> {
        let (control, holds) = (self.control.clone(), self.holds.clone());
        let working = self.working.clone();
        move || holds(&control).as_ref() == Some(&working)
    }

    /// Check the same turns on the pool thread before each move and at confirmation. An unfamiliar path means
    /// a tab arrived or changed folders since we resolved the real names, so retry on a later pass.
    fn idle(&self, inside: &HashMap<String, bool>) -> Option<Vec<AutoCloseTurn>> {
        if !self.current() {
            return None;
        }
        self.ctx.with(|pool| {
            let mut turns = Vec::new();
            for tab in pool.entries.iter().filter(|tab| tab.device.is_none()) {
                let mut here = false;
                for path in folders(tab) {
                    here |= *inside.get(path)?;
                }
                if !here {
                    continue;
                }
                let working = &self.working.sessions;
                if working.contains(&tab.tab_id)
                    || tab
                        .session_file
                        .as_ref()
                        .is_some_and(|id| self.working.uses_session(id))
                    || tab.former.as_ref().is_some_and(|(file, ids)| {
                        Some(file) == tab.session_file.as_ref()
                            && ids.iter().any(|id| working.contains(id))
                    })
                {
                    return None;
                }
                turns.push(pool.idle_turn(tab)?);
            }
            Some(turns)
        })
    }
}

/// The checkout of a worker whose item is done or canceled stays while its branch is not landed here or it holds local
/// changes. It keeps every file of that work and gives back what its project makes again (`judge_artifacts`). `tab`:
/// the worker's own, at rest; any other tab in the checkout keeps it whole. An open that comes meanwhile waits for the
/// short part under the claim and goes on: the checkout stays. Null: kept whole for now.
///
/// Reading the checkout takes a while, and the worker can be taken up again meanwhile. So all that made it free is asked
/// again right before each folder moves, on the pool's own thread, where no turn begins in between, and once more right
/// before the deletion (`SetAside::confirm`), with nothing to wait for after it: the service's judgement of the item, the session and the person (`ask`), the turn the
/// worker had ended (`closeTurn`), and whether somebody looked, typed or opened the folder. At any change all of it goes
/// back.
pub(in crate::pool) async fn reclaim(ctx: &super::Ctx, args: &Value) -> R<Value> {
    let cutoff = momo_base::clock::now_ms().saturating_sub(crate::disk::MIN_ARTIFACT_IDLE_MS);
    reclaim_before(ctx, args, cutoff).await
}

async fn reclaim_before(ctx: &super::Ctx, args: &Value, cutoff: u64) -> R<Value> {
    // No inventory of the folders processes work in: nothing shows the checkout is free.
    if cfg!(windows) {
        return Ok(Value::Null);
    }
    let tree: branches::WorktreeRef =
        serde_json::from_value(args["worktree"].clone()).map_err(Fault::invalid_params)?;
    // Before the first wait: a look during it counts.
    let own = args["tab"].as_str();
    let turn = AutoCloseTurn::parse(&args["closeTurn"]);
    let seen = ctx.with(|pool| own.and_then(|tab| pool.entry(tab)).map(|e| e.seen_at));
    let runner = default_git_runner()
        .await
        .ok_or_else(|| Fault::new("git_missing", "Git is unavailable"))?;
    let scope = Scope::detached();
    let git = Git::new(worktree::local_runner(runner), scope.clone());
    // One at a time: a batch of items closed together would fill the disk's queue. Waited for before anything is asked
    // or moved, so nothing waits between the last word and the deletion.
    let _turn = FREEING.lock().await;
    let primary = read::primary_root(&git, &tree.base_cwd).await?;
    let users = BuildSweep::read(ctx).await?;
    let confirmed = {
        let _lock = checkout::lock(&primary).await;
        let (repo, path) = worktree::registered_linked(&git, &tree.path).await?;
        let home = momo_base::paths::momo_home();
        if !momo_base::paths::same_folder(Path::new(&repo), Path::new(&primary))
            || !crate::git::momo_made_below(&home, Path::new(&path)).await
        {
            return Ok(Value::Null);
        }
        let ask = args["ask"].as_u64();
        let free = |turns: &[AutoCloseTurn]| {
            // The worker pass may share the checkout only with its own tab, checked under the claim.
            if turns
                .iter()
                .any(|here| own.is_none() || Some(here) != turn.as_ref())
            {
                return false;
            }
            let rests = ctx.with(|pool| {
                own.is_none_or(|tab| {
                    let entry = pool.entry(tab).zip(turn.as_ref());
                    entry.is_some_and(|(entry, turn)| {
                        pool.can_release(entry, turn) && entry.left_alone(seen.flatten())
                    })
                })
            });
            rests && ask.is_some_and(momo_agentctl::reclaim::still)
        };
        let base = disk::real(home).await;
        let managed = base
            .as_deref()
            .and_then(|home| worktree::managed_worker(home, &repo, Path::new(&path)));
        let tip = if managed.is_some() && !users.working.uses_branch(&tree.branch) {
            branches::integrated_worker_tip(&git, &repo, &path, &tree.branch).await?
        } else {
            None
        };
        let kind = if let (Some(tip), Some(id)) = (tip.as_deref(), managed.as_deref())
            && !crate::pool::worker_setup::builds::already_handled(ctx, &path, id, tip)
        {
            BuildKind::Merged {
                branch: &tree.branch,
                tip,
            }
        } else {
            BuildKind::Idle(cutoff)
        };
        let Reclaim::Ready(confirmed) = users
            .idle_artifacts(&git, &repo, &path, kind, &scope, &free)
            .await?
        else {
            return Ok(Value::Null);
        };
        confirmed
    };
    let (bytes, count) = confirmed.free_worker(&scope).await?.totals();
    if count > 0 {
        eprintln!(
            "[disk-care] freed {bytes} bytes of build output in {}",
            tree.path
        );
    }
    Ok(json!({"bytes":bytes, "count":count}))
}

#[derive(Clone, Copy)]
enum BuildKind<'a> {
    Idle(u64),
    Integration(u64),
    Targets { cutoff: u64, device: u64 },
    Merged { branch: &'a str, tip: &'a str },
}

impl BuildSweep<'_> {
    /// Caller holds the repository lock. Give way to a new open until the last check, then record the removal
    /// of the subfolders so an open already on its way rechecks that its folder still exists.
    async fn idle_artifacts(
        &self,
        git: &Git,
        repo: &str,
        checkout: &str,
        kind: BuildKind<'_>,
        scope: &Scope,
        allowed: &dyn Fn(&[AutoCloseTurn]) -> bool,
    ) -> R<Reclaim<crate::disk::Confirmed>> {
        let held = |path: &str| crate::disk::cleanup_holds(checkout, path);
        if self.working.unverified_checkout(checkout) {
            return Ok(Reclaim::Keep("paired_receipts_unreadable"));
        }
        if self.protected(checkout) {
            return Ok(Reclaim::Keep("open_item"));
        }
        let identity = if let BuildKind::Merged { branch, .. } = kind {
            if self.working.uses_branch(branch) || merged::occupied(self, checkout).await? {
                return Ok(Reclaim::Keep("active_session"));
            }
            let Some(home) = disk::real(momo_base::paths::momo_home()).await else {
                return Ok(Reclaim::Keep("worker_identity"));
            };
            let Some(id) = worktree::managed_worker(&home, repo, Path::new(checkout)) else {
                return Ok(Reclaim::Keep("worker_identity"));
            };
            Some((home, id))
        } else {
            None
        };
        let Some(claim) = Claim::take(self.ctx, Path::new(checkout), true) else {
            return Ok(Reclaim::Keep("claim"));
        };
        let claim = claim.inside();
        let paths = open_folders(self.ctx);
        let real = real_folders(paths.clone()).await;
        let inside = paths
            .into_iter()
            .zip(real.iter().map(|p| held(p)))
            .collect();
        let Some(turns) = self.idle(&inside) else {
            return Ok(Reclaim::Keep("active_session"));
        };
        if matches!(kind, BuildKind::Idle(_)) && merged::occupied(self, checkout).await? {
            return Ok(Reclaim::Keep("active_session"));
        }
        let folder = Path::new(checkout);
        let Ok(checkout_id) = disk::directory_identity(folder) else {
            return Ok(Reclaim::Keep("checkout_identity"));
        };
        let target_sessions = if let BuildKind::Targets { cutoff, device } = kind {
            if !turns.is_empty() || !same_volume(checkout, device) {
                return Ok(Reclaim::Keep("volume_or_session"));
            }
            let Some(sessions) = retired::quiet_sessions(self, checkout, cutoff).await? else {
                return Ok(Reclaim::Keep("active_session"));
            };
            Some(sessions)
        } else {
            None
        };
        // An open lane can contain input not yet persisted. An earlier message
        // (or an unavailable transcript) protects dependencies and Momo data.
        let owner_input = self.ctx.with(|pool| {
            pool.entries.iter().any(|entry| {
                entry.device.is_none()
                    && (entry.prompted > 0 || entry.touched > 0)
                    && folders(entry).any(|path| inside.get(path) == Some(&true))
            })
        });
        let caches = self.working.excepts_merged_worker()
            || owner_input
            || (matches!(kind, BuildKind::Merged { .. } | BuildKind::Idle(_))
                && retired::protected_input(self, checkout).await?);
        let go = || {
            !scope.cancelled()
                && !claim.wanted()
                && allowed(&turns)
                && disk::directory_identity(folder).as_ref().ok() == Some(&checkout_id)
                && target_sessions
                    .as_ref()
                    .is_none_or(|ids| ids.iter().all(|id| !crate::sessions::deleted::asked(id)))
                && !crate::pool::windows_lifecycle::pending_exit_in(self.ctx.out.id(), checkout)
                && identity.as_ref().is_none_or(|(home, id)| {
                    worktree::managed_worker(home, repo, Path::new(checkout)).as_ref() == Some(id)
                })
                && self.idle(&inside).as_ref() == Some(&turns)
        };
        if !go() {
            return Ok(Reclaim::Keep("state_changed"));
        }
        let inspection = match kind {
            BuildKind::Targets { cutoff, device } => {
                crate::disk::inspect_targets(git, repo, checkout, cutoff, device, scope).await?
            }
            BuildKind::Merged { branch, tip } if caches => {
                crate::disk::inspect_merged_caches(git, repo, checkout, branch, tip, scope).await?
            }
            BuildKind::Idle(cutoff) if caches => {
                crate::disk::inspect_caches(git, repo, checkout, cutoff, scope).await?
            }
            BuildKind::Merged { branch, tip } => {
                crate::disk::inspect_merged(git, repo, checkout, branch, tip, scope).await?
            }
            BuildKind::Idle(cutoff) => {
                crate::disk::inspect_artifacts(git, repo, checkout, cutoff, scope).await?
            }
            BuildKind::Integration(cutoff) => {
                crate::disk::inspect_integration(git, repo, checkout, cutoff, scope).await?
            }
        };
        let mut judged = match inspection {
            Reclaim::Keep(reason) => return Ok(Reclaim::Keep(reason)),
            Reclaim::Ready(judged) => judged,
        };
        if !turns.is_empty() && matches!(kind, BuildKind::Merged { .. }) {
            judged.only_project_outputs();
        }
        let mut hook = None;
        if let BuildKind::Merged { branch, tip } = kind
            && judged.has_dependencies()
        {
            match crate::pool::worker_setup::builds::restoration(
                self.ctx, git, repo, checkout, branch, tip,
            )
            .await
            {
                Ok(digest) => hook = Some(digest),
                Err(reason) => {
                    judged.keep_dependencies();
                    crate::disk::report_build_hold(Path::new(checkout), reason);
                }
            }
        }
        let removing_dependencies = judged.has_dependencies();
        #[cfg(test)]
        tests::judged(checkout).await;
        let Some(aside) = judged.set_aside(&go) else {
            return Ok(Reclaim::Keep("state_changed"));
        };
        let settled = aside.settle(git, scope).await?;
        #[cfg(test)]
        tests::judged(checkout).await;
        let settled = match (settled, kind) {
            (Some(aside), BuildKind::Targets { cutoff, device }) => {
                if !same_volume(checkout, device)
                    || retired::quiet_sessions(self, checkout, cutoff).await? != target_sessions
                    || worktree::registered_linked(git, checkout).await?
                        != (repo.to_owned(), checkout.to_owned())
                {
                    return Ok(Reclaim::Keep("state_changed"));
                }
                aside.still_idle(git).await?
            }
            (Some(aside), BuildKind::Merged { branch, tip }) => {
                if branches::integrated_worker_tip(git, repo, checkout, branch)
                    .await?
                    .as_deref()
                    != Some(tip)
                {
                    return Ok(Reclaim::Keep("merge_changed"));
                }
                if merged::occupied(self, checkout).await? {
                    return Ok(Reclaim::Keep("active_session"));
                }
                aside.still_idle(git).await?
            }
            (Some(aside), BuildKind::Idle(_)) => {
                if merged::occupied(self, checkout).await? {
                    return Ok(Reclaim::Keep("active_session"));
                }
                aside.still_idle(git).await?
            }
            (settled, _) => settled,
        };
        // Dropping an unsettled move restores the original directories.
        if removing_dependencies
            && !crate::pool::worker_setup::builds::still_restorable(
                self.ctx,
                repo,
                checkout,
                hook.as_deref(),
            )
        {
            return Ok(Reclaim::Keep("restoration_changed"));
        }
        let commit = claim.commit(|| false);
        Ok(
            match settled.and_then(|aside| aside.confirm(&|| go() && commit())) {
                Some(confirmed) => {
                    if !matches!(kind, BuildKind::Integration(_) | BuildKind::Targets { .. }) {
                        let tip = if let BuildKind::Merged { tip, .. } = kind {
                            Some(tip)
                        } else {
                            None
                        };
                        crate::pool::worker_setup::builds::record(
                            self.ctx, repo, checkout, tip, &confirmed,
                        );
                    }
                    Reclaim::Ready(confirmed)
                }
                None => Reclaim::Keep("state_changed"),
            },
        )
    }
}

/// A disk-care run owns the scope. Work on the pool thread so the claim blocks
/// new tabs for exactly the lifetime of each checkout's examination.
pub(crate) fn sweep_artifacts(
    scope: Scope,
    cutoff: u64,
    target_device: Option<u64>,
) -> crate::server::Closing<'static, R<Sweep>> {
    use super::super::{DESKTOP, no_desktop, on_pool};
    Box::pin(async move {
        on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move {
                sweep_in(ctx.ok_or_else(no_desktop)?, scope, cutoff, target_device).await
            })
        })
        .await?
    })
}

fn same_volume(folder: &str, device: u64) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::MetadataExt;
        let path = Path::new(folder);
        device != 0
            && path.is_absolute()
            && path
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && m.dev() == device)
            && path.canonicalize().as_deref().ok() == Some(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (folder, device);
        false
    }
}

async fn sweep_in(
    ctx: super::Ctx,
    scope: Scope,
    cutoff: u64,
    target_device: Option<u64>,
) -> R<Sweep> {
    let (events, prefs) = ctx
        .with(|p| {
            p.desktop
                .as_ref()
                .map(|d| (d.events.clone(), d.profile.join("prefs.json")))
        })
        .ok_or_else(super::super::no_desktop)?;
    let Some(runner) = default_git_runner().await else {
        return Err(Fault::new("git_missing", "Git is unavailable"));
    };
    let runner = worktree::local_runner(runner);
    let git = Git::new(runner.clone(), scope.clone());
    let mut users = BuildSweep::read(&ctx).await?;
    let mut total = Sweep::default();
    // A bot integration build can be the only private copy of a large
    // Cargo target. These live outside both workspace roots.
    if target_device.is_none() {
        integration::sweep(&mut users, &git, &scope, cutoff, &mut total).await?;
    }
    let home = momo_base::paths::momo_home();
    let roots = workspace_roots(&home).await;
    let repos = call_in(
        &events,
        "git.orphanRepositories",
        json!({"git":runner,"roots":roots}),
        &scope,
    )
    .await;
    let repos = match repos {
        Ok(repos) => repos,
        Err(error) => {
            crate::disk::tree::live(&scope)?;
            total.fail("build-repositories", &error);
            return Ok(total);
        }
    };
    let mut repos: std::collections::BTreeSet<String> = repos
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    if let Some(device) = target_device {
        let registered =
            crate::prefs::get(&prefs.to_string_lossy(), "sidebarProjects")?.unwrap_or_default();
        for project in registered["projects"].as_array().into_iter().flatten() {
            let Some(path) = project["path"].as_str() else {
                continue;
            };
            if project["missing"] == true || !same_volume(path, device) {
                continue;
            }
            if let Ok(primary) = read::primary_root(&git, path).await
                && same_volume(&primary, device)
            {
                repos.insert(primary);
            }
        }
    }
    for repo in &repos {
        if target_device.is_some_and(|device| !same_volume(repo, device)) {
            continue;
        }
        crate::disk::tree::live(&scope)?;
        let found = if target_device.is_some() {
            crate::git::linked_build_folders(&git, repo).await
        } else {
            call_in(
                &events,
                "git.orphanCandidates",
                json!({"git":runner,"primary":repo,"roots":roots,"open":[],"includeLocked":true}),
                &scope,
            )
            .await
            .map(|found| {
                found["candidates"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| {
                        Some((
                            row["path"].as_str()?.to_owned(),
                            row["branch"].as_str().map(str::to_owned),
                        ))
                    })
                    .collect()
            })
        };
        let found = match found {
            Ok(value) => value,
            Err(error) => {
                crate::disk::tree::live(&scope)?;
                total.fail_at("build-repository", repo, None, &error);
                continue;
            }
        };
        for (path, branch) in found {
            let wt = path.as_str();
            let kind = if let Some(device) = target_device {
                if !same_volume(wt, device) {
                    continue;
                }
                BuildKind::Targets { cutoff, device }
            } else {
                BuildKind::Idle(cutoff)
            };
            crate::disk::tree::live(&scope)?;
            if !users.current() {
                match BuildSweep::read(&ctx).await {
                    Ok(fresh) => users = fresh,
                    Err(error) => {
                        total.fail_at("build-assignments", wt, None, &error);
                        continue;
                    }
                }
            }
            if target_device.is_some()
                && branch
                    .as_deref()
                    .is_some_and(|branch| users.working.uses_branch(branch))
            {
                total.keep("open_item");
                continue;
            }
            let aside = async {
                let _lock = checkout::lock(repo).await;
                // The merge watcher and disk.clean may encounter the same
                // outstanding Merge assignment. Only its integrated tip can
                // bypass that assignment, never the 24-hour target pass.
                if let BuildKind::Idle(_) = kind
                    && let Some(branch) = branch.as_deref()
                    && users.working.uses_branch(branch)
                    && let Some(tip) =
                        branches::integrated_worker_tip(&git, repo, wt, branch).await?
                {
                    let merged =
                        BuildSweep::merged(&ctx, users.control.clone(), wt, branch).await?;
                    if merged.working.excepts_merged_worker() {
                        let kind = BuildKind::Merged { branch, tip: &tip };
                        return merged
                            .idle_artifacts(&git, repo, wt, kind, &scope, &|_| true)
                            .await;
                    }
                }
                users
                    .idle_artifacts(&git, repo, wt, kind, &scope, &|_| true)
                    .await
            }
            .await;
            let freed = match aside {
                Ok(Reclaim::Ready(aside)) => aside.free_report(&scope).await,
                Ok(Reclaim::Keep(reason)) => {
                    total.keep(reason);
                    continue;
                }
                Err(error) => Err(error),
            };
            match freed {
                Ok(result) => total.merge(result),
                Err(error) => {
                    crate::disk::tree::live(&scope)?;
                    total.fail_at("build-checkout", wt, None, &error);
                }
            }
        }
    }
    Ok(total)
}

pub(super) async fn stored(ctx: &super::Ctx, events: &Events, cwd: &str, c: &Value) -> R<Value> {
    let runner = default_git_runner()
        .await
        .ok_or_else(|| Fault::new("git_missing", "Git is unavailable"))?;
    let git = Git::new(runner.clone(), Scope::detached());
    let primary = read::primary_root(&git, cwd).await?;
    let dir = ctx
        .with(|pool| pool.desktop.as_ref().map(|d| d.profile.join("disk-care")))
        .ok_or_else(super::super::no_desktop)?;
    if c["type"] == "get_saved_worktrees" {
        let rows = call(
            events,
            "disk.savedWorktrees",
            json!({"primary":primary,"cwd":cwd,"dir":dir}),
        )
        .await?;
        return Ok(json!({"worktrees":rows}));
    }
    if c["type"] == "restore_saved_worktree" {
        let id = c["savedId"]
            .as_str()
            .ok_or_else(|| Fault::invalid_params("Missing saved id"))?;
        // From here on opens in the folder wait and no removal claims it. Refused while one has it.
        let restore = momo_base::disk::SavedRestore::find(dir, primary, id.into()).await?;
        let path = restore.path();
        // A tab whose folder is gone does not keep it from coming back: there is nothing of its own to write over, and
        // getting the folder back is what it needs.
        if disk::real(path).await.is_some() && tabs_in(ctx, path, None).await {
            return Err(in_use());
        }
        return restore.run().await;
    }
    let home = momo_base::paths::momo_home();
    let root = momo_base::paths::workspaces_root(&home);
    let roots = workspace_roots(&home).await;
    let only = if c["type"] == "remove_orphan_worktree" {
        Some(
            disk::real(
                c["path"]
                    .as_str()
                    .ok_or_else(|| Fault::invalid_params("Missing checkout"))?,
            )
            .await
            .ok_or_else(|| Fault::new("not_removable", "Missing checkout"))?,
        )
    } else {
        None
    };
    let _guard = if only.is_some() {
        Some(checkout::lock(&primary).await)
    } else {
        None
    };
    let found = call(
        events,
        "git.orphanCandidates",
        json!({"git":runner,"primary":primary,"roots":roots,"only":only,"open":real_folders(open_folders(ctx)).await}),
    )
    .await?;
    let rows = call(
        events,
        "git.orphanInspect",
        json!({"git":runner,"primary":primary,"candidates":found["candidates"]}),
    )
    .await?;
    let Some(path) = only else {
        return Ok(json!({"root":root,"worktrees":rows,"inUse":found["inUse"]}));
    };
    let path = path.as_path();
    let refused = || Fault::new("not_removable", "This worktree is no longer safe to remove");
    let row = rows
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| r["path"].as_str().is_some_and(|p| Path::new(p) == path))
        .ok_or_else(refused)?;
    if !matches!(row["state"].as_str(), Some("landed" | "untouched")) {
        return Err(refused());
    }
    let _claim = claim_removal(ctx, events, path).await?;
    let answer=call(events,"git.removeOrphanWorktree",json!({"git":runner,"primary":primary,"path":path,"branch":row["branch"],"keepBranch":false,"savedDir":dir})).await?;
    if answer.is_null() {
        return Err(refused());
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::removing;
    // These tests are not about who has a file open, and the real listing depends on every process of the Mac (#1355).
    #[cfg(target_os = "macos")]
    use momo_base::disk::open_files;

    // The desktop pool and the checkout request ledger live for the life of the process.
    pub(super) fn isolated(test: &str) -> bool {
        const CHILD: &str = "MOMO_TEST_CHECKOUT_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let home = tempfile::tempdir().unwrap();
        assert!(
            std::process::Command::new(std::env::current_exe().unwrap())
                .arg(test)
                .arg("--nocapture")
                .env(CHILD, "1")
                .env("MOMO_TEST_MOMO_HOME", home.path())
                .status()
                .unwrap()
                .success()
        );
        false
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgSign=false",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "initial",
            ],
        ] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(dir.path())
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        dir
    }

    /// A removal stopped where it has judged the worktree and git has deleted nothing.
    type Pause = (
        String,
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    );
    static JUDGED: std::sync::Mutex<Vec<Pause>> = std::sync::Mutex::new(Vec::new());

    /// `tree` as a test and git spell it: with either separator on Windows.
    fn same_tree(tree: &str, path: &str) -> bool {
        momo_base::paths::same_folder(Path::new(tree), Path::new(path))
    }

    pub(super) async fn judged(path: &str) {
        let pause = {
            let mut pauses = JUDGED.lock().unwrap();
            let at = pauses.iter().position(|(tree, ..)| same_tree(tree, path));
            at.map(|at| pauses.remove(at))
        };
        if let Some((_, reached, go)) = pause {
            let _ = reached.send(());
            let _ = go.await;
        }
    }

    /// Stops the next removal that comes to `judged` with `path`: it reached that, and it may go on.
    pub(super) fn pause(
        path: &str,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (reached, at) = tokio::sync::oneshot::channel();
        let (go, resume) = tokio::sync::oneshot::channel();
        let pause = (path.to_owned(), reached, resume);
        JUDGED.lock().unwrap().push(pause);
        (at, go)
    }

    /// `removal` to its end. One that never came to `judged` ends the wait for it: the test fails and does not hang.
    pub(super) async fn paused_at<T>(path: &str, removal: impl Future<Output = T>) -> T {
        let removed = removal.await;
        let mut pauses = JUDGED.lock().unwrap();
        pauses.retain(|(tree, ..)| !same_tree(tree, path));
        removed
    }

    /// A retired worker's landed, clean worktree, its saved session and the desktop it was opened on.
    struct Retired {
        ctx: crate::pool::state::Ctx,
        tree: String,
        file: String,
        args: Value,
        _dirs: [tempfile::TempDir; 2],
    }

    fn retired() -> Retired {
        use crate::git::{repo_at, sh};
        let root = tempfile::tempdir().unwrap();
        let home = std::path::PathBuf::from(disk::spelled(&root.path().canonicalize().unwrap()));
        let base = home.join("repo");
        let folder = momo_base::paths::workspaces_root(&home).join("repo");
        std::fs::create_dir_all(&folder).unwrap();
        let tree = folder.join("worker").to_string_lossy().into_owned();
        let file = root
            .path()
            .join("worker.jsonl")
            .to_string_lossy()
            .into_owned();
        std::fs::write(&file, r#"{"role":"assistant","content":"Result: ok"}"#).unwrap();
        let branch = "momo/agent/worker";
        repo_at(&base);
        sh(&base, &["worktree", "add", "-qb", branch, &tree]);
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        ctx.set_window_cwd(&crate::pool::state::P(
            json!({"win":6,"register":true,"cwd":base}),
        ))
        .unwrap();
        let args = json!({"session":file,"worktree":{"baseCwd":base,"branch":branch,"path":tree}});
        Retired {
            ctx,
            tree,
            file,
            args,
            _dirs: [root, profile],
        }
    }

    impl Retired {
        async fn remove(&self) -> Value {
            let control = own_control(&self.ctx, Some(self._dirs[0].path().to_owned()));
            let removed = worker_worktree_on(&self.ctx, "removeSafeWorktree", &self.args, || {
                Ok(control.clone())
            });
            let removed = desktop_control::LISTED
                .scope(Box::new(|| json!([])), removed)
                .await;
            control.host.port().close();
            removed.unwrap()
        }

        async fn reopen(&self) -> Result<(), &'static str> {
            let open = crate::pool::windows::Acquire {
                win: 6,
                // The process keeps one lane per tab id, for every test's desktop.
                tab: format!("reopened {}", self.tree),
                cwd: self.tree.clone(),
                kind: "agent".into(),
                session_path: Some(self.file.clone()),
                defer_start: true,
                ..Default::default()
            };
            let opened = self.ctx.try_acquire(open, None).await.unwrap();
            opened.map_err(|refusal| match refusal.fault().code.as_ref() {
                "worktree_removing" => "worktree_removing",
                _ => "another refusal",
            })
        }

        /// Opens the worker while a removal is stopped, then lets the removal go on.
        async fn reopen_during(
            &self,
            go: tokio::sync::oneshot::Sender<()>,
        ) -> Result<(), &'static str> {
            // The open runs until it waits for the removal. One that does not wait has its answer here.
            let path = disk::real(&*self.tree).await.unwrap();
            let waits = async {
                while !crate::pool::removing::wanted(&self.ctx, &path) {
                    tokio::task::yield_now().await;
                }
            };
            let mut open = Box::pin(self.reopen());
            let early = tokio::select! {
                biased;
                answer = &mut open => Some(answer),
                () = waits => None,
            };
            go.send(()).unwrap();
            match early {
                Some(answer) => answer,
                None => open.await,
            }
        }

        async fn discard(&self, stored: Value) -> Value {
            let listed: Box<dyn Fn() -> Value> = Box::new(move || stored.clone());
            let discard = discard(&self.ctx, &self.args["worktree"]);
            let listed = crate::pool::desktop_control::LISTED.scope(listed, discard);
            listed.await.unwrap()
        }

        fn asked(&self) -> bool {
            crate::sessions::deleted::asked(&self.file)
        }
    }

    #[tokio::test]
    async fn a_closing_workers_own_input_or_missing_history_stops_checkout_removal() {
        let worker = retired();
        std::fs::write(&worker.file, r#"{"role":"user","content":"keep this"}"#).unwrap();
        assert!(worker.remove().await.is_null());
        std::fs::remove_file(&worker.file).unwrap();
        assert!(worker.remove().await.is_null());
        assert!(Path::new(&worker.tree).join(".git").is_file());
    }

    /// v0.18.35's `win-e2e (3)`: a paired computer opened a closed worker while its automatic retirement removed the
    /// worktree. The open was refused with `worktree_removing`, and the session deleted a second later.
    #[tokio::test]
    async fn reopening_a_worker_takes_its_worktree_back_from_a_removal_under_way() {
        let worker = retired();
        let (at, go) = pause(&worker.tree);
        let removal = paused_at(&worker.tree, worker.remove());
        let (removed, opened) = tokio::join!(removal, async {
            at.await.expect("the removal never judged the worktree");
            worker.reopen_during(go).await
        });
        assert_eq!(opened, Ok(()));
        assert!(removed.is_null(), "{removed}");
        assert!(Path::new(&worker.tree).join(".git").exists());
        assert!(!worker.asked(), "the tab holds the session now");
    }

    #[tokio::test]
    async fn a_dot_at_the_home_boundary_cannot_disappear_before_validation() {
        let mut worker = retired();
        let home = &worker._dirs[0];
        worker.args["worktree"]["path"] =
            json!(momo_base::paths::workspaces_root(&home.path().join(".")).join("repo/worker"));
        assert!(worker.remove().await.is_null());
        assert!(Path::new(&worker.tree).join(".git").exists());
    }

    #[tokio::test]
    async fn an_item_change_after_the_archive_hook_cannot_reverse_a_committed_removal() {
        use crate::agentctl::journal::items::{ItemLink, ItemRecord};
        let worker = retired();
        let control = own_control(&worker.ctx, Some(worker._dirs[0].path().to_owned()));
        let repo = Path::new(worker.args["worktree"]["baseCwd"].as_str().unwrap());
        std::fs::create_dir_all(repo.join(".momo")).unwrap();
        let (name, command) = if cfg!(windows) {
            (
                "worktree-archive.cmd",
                "@echo archived > \"%MOMO_ROOT_PATH%\\archived\"\r\n",
            )
        } else {
            (
                "worktree-archive",
                "#!/bin/sh\necho archived > \"$MOMO_ROOT_PATH/archived\"\n",
            )
        };
        std::fs::write(repo.join(".momo").join(name), command).unwrap();
        let (before, proceed) = pause(&worker.tree);
        let (after, finish) = pause(&worker.tree);
        let remove = worker_worktree_on(&worker.ctx, "removeSafeWorktree", &worker.args, || {
            Ok(control.clone())
        });
        let remove = desktop_control::LISTED.scope(Box::new(|| json!([])), remove);
        let (result, ()) = tokio::join!(paused_at(&worker.tree, remove), async {
            before.await.unwrap();
            proceed.send(()).unwrap();
            after.await.unwrap();
            assert!(repo.join("archived").is_file());
            assert_eq!(worker.reopen().await, Err("worktree_removing"));
            control
                .items()
                .add(ItemRecord {
                    id: "other".into(),
                    session: "home".into(),
                    bot: "unrelated".into(),
                    status: "waiting".into(),
                    links: vec![ItemLink {
                        kind: "file".into(),
                        target: repo.join("archived").to_string_lossy().into_owned(),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .unwrap();
            finish.send(()).unwrap();
        });
        control.host.port().close();
        assert_eq!(result.unwrap()["removal"], "removed");
        assert!(!Path::new(&worker.tree).exists());
        assert_eq!(worker.reopen().await, Err("worktree_removing"));
    }

    #[tokio::test]
    async fn an_exited_worker_cannot_remove_an_open_items_folder() {
        use crate::agentctl::journal::items::{ItemLink, ItemRecord};
        let worker = retired();
        let control = own_control(&worker.ctx, Some(worker._dirs[0].path().to_owned()));
        control
            .items()
            .add(ItemRecord {
                id: "other".into(),
                bot: "bot".into(),
                session: "home".into(),
                status: "needs_you".into(),
                links: vec![ItemLink {
                    kind: "file".into(),
                    target: worker.tree.clone(),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
        let result = worker_worktree_on(&worker.ctx, "removeSafeWorktree", &worker.args, || {
            Ok(control.clone())
        })
        .await
        .unwrap();
        control.host.port().close();
        assert!(result.is_null());
        assert!(Path::new(&worker.tree).join(".git").exists());
    }

    /// F23: a failed open's worktree is taken back while somebody opens a tab in it. The tab gets it.
    #[tokio::test]
    async fn an_open_goes_before_the_discard_of_a_failed_opens_worktree() {
        let worker = retired();
        let (at, go) = pause(&worker.tree);
        let discard = paused_at(&worker.tree, worker.discard(json!([])));
        let (discarded, opened) = tokio::join!(discard, async {
            at.await.expect("the discard never judged the worktree");
            worker.reopen_during(go).await
        });
        assert_eq!(opened, Ok(()));
        assert!(discarded.is_null(), "{discarded}");
        assert!(Path::new(&worker.tree).join(".git").exists());
    }

    /// F25: a session handed over or moved to a failed open's worktree keeps it, also before the catalog lists it.
    #[tokio::test]
    async fn a_failed_opens_worktree_a_session_just_came_to_stays() {
        let worker = retired();
        let tree = Path::new(&worker.tree);
        momo_base::disk::arriving(tree).await.unwrap();
        let kept = worker.discard(json!([])).await;
        assert!(kept.is_null(), "{kept}");
        assert!(tree.join(".git").exists());
    }

    /// F23: an open that saw the folder before the discard deleted it gets no tab there.
    #[tokio::test]
    async fn a_discarded_worktree_nobody_holds_goes_and_takes_no_tab() {
        let worker = retired();
        let src = Path::new(&worker.tree).join("src");
        let kept = worker.discard(json!([{"cwd":src}])).await;
        assert!(kept.is_null(), "a saved session works in there: {kept}");
        another_tab(&worker.ctx, &src.to_string_lossy());
        let kept = worker.discard(json!([])).await;
        assert!(kept.is_null(), "a tab works in there: {kept}");
        worker
            .ctx
            .with(|p| p.entries.retain(|e| e.tab_id != "other"));
        let real = disk::real(&*worker.tree).await.unwrap();
        let held = Claim::take(&worker.ctx, &real, true).unwrap();
        let kept = worker.discard(json!([])).await;
        assert!(kept.is_null(), "another removal has it: {kept}");
        drop(held);
        assert!(real.join(".git").exists());
        assert_eq!(worker.discard(json!([])).await, "removed");
        assert!(!real.exists());
        let way = removing::way(&worker.ctx, &worker.tree).await;
        assert!(matches!(way, removing::Way::Refused));
    }

    fn another_tab(ctx: &crate::pool::state::Ctx, cwd: &str) {
        ctx.with(|p| {
            let (kind, status) = ("agent".to_owned(), "ready".to_owned());
            let mut tab =
                crate::pool::state::Entry::new(p.next_seq(), "other".into(), 6, kind, status);
            tab.cwd = Some(cwd.to_owned());
            p.entries.push(tab);
        });
    }

    pub(super) struct BuildControl(pub(super) crate::agentctl::service::AgentControl);

    impl Drop for BuildControl {
        fn drop(&mut self) {
            self.0.host.port().close();
            crate::agentctl::service::test_unregister(desktop_control::PORT);
        }
    }

    pub(super) fn own_control(
        ctx: &super::super::Ctx,
        home: Option<std::path::PathBuf>,
    ) -> crate::agentctl::service::AgentControl {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(7_910_000);
        test_control(ctx, NEXT.fetch_add(1, Ordering::Relaxed), home)
    }

    fn test_control(
        ctx: &super::super::Ctx,
        port: u64,
        momo_home: Option<std::path::PathBuf>,
    ) -> crate::agentctl::service::AgentControl {
        use crate::agentctl::{
            journal::system_clock,
            service::{AgentControl, Files},
        };
        let profile = ctx.with(|p| p.desktop.as_ref().unwrap().profile.clone());
        let state = serde_json::from_value(json!({"enabled":true,"tabs":[]})).unwrap();
        let (events, sender, mut frames) = Events::capture();
        let port = crate::ports::Port::open(&events, port, state).unwrap();
        let responder = port.clone();
        tokio::spawn(async move {
            let _sender = sender;
            loop {
                let frame = tokio::select! {
                    _ = responder.until_closed() => break,
                    Some(frame) = frames.recv() => frame,
                };
                let event: Value = serde_json::from_slice(frame.parts().0).unwrap();
                let request = &event["data"];
                let Some(id) = request["ask"].as_u64() else {
                    continue;
                };
                let messages = request["args"]["session"]["path"]
                    .as_str()
                    .filter(|_| request["method"] == "storedMessages")
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .map(|message| format!("[{message}]"));
                crate::ports::apply_answer(
                    &responder,
                    id,
                    messages.as_deref().ok_or(("missing history", None)),
                );
            }
        });
        let files = Files {
            items: Some(profile.join("items.json")),
            momo_home,
            ..Default::default()
        };
        AgentControl::new(
            port,
            Default::default(),
            &files,
            Default::default(),
            system_clock(),
        )
        .unwrap()
    }

    pub(super) fn build_control(ctx: &super::super::Ctx) -> BuildControl {
        let control = test_control(ctx, desktop_control::PORT, None);
        crate::agentctl::service::test_register(desktop_control::PORT, control.clone());
        BuildControl(control)
    }

    #[cfg(unix)]
    async fn aged_reclaim(ctx: &super::super::Ctx, args: &Value) -> R<Value> {
        desktop_control::LISTED
            .scope(Box::new(|| json!([])), reclaim_before(ctx, args, u64::MAX))
            .await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_broken_checkout_never_stops_the_next_build_or_bypasses_a_paired_hold() {
        use crate::git::{repo_at, sh};
        use std::fs;
        if !isolated("a_broken_checkout_never_stops_the_next_build_or_bypasses_a_paired_hold") {
            return;
        }
        let home = momo_base::paths::momo_home().canonicalize().unwrap();
        let base = home.join("repo");
        repo_at(&base);
        fs::write(base.join(".gitignore"), "target/\n").unwrap();
        fs::write(base.join("Cargo.toml"), "[workspace]").unwrap();
        sh(&base, &["add", "-A"]);
        sh(&base, &["commit", "-qm", "build project"]);
        let project = momo_base::paths::workspaces_root(&home).join("repo");
        fs::create_dir_all(&project).unwrap();
        for name in ["broken", "paired", "ready"] {
            let tree = project.join(name);
            sh(
                &base,
                &[
                    "worktree",
                    "add",
                    "-qb",
                    &format!("momo/agent/{name}"),
                    tree.to_str().unwrap(),
                ],
            );
            fs::create_dir(tree.join("target")).unwrap();
            fs::write(
                tree.join("target/CACHEDIR.TAG"),
                "Signature: 8a477f597d28d172789f06886806bc55\n",
            )
            .unwrap();
        }
        fs::write(base.join(".git/worktrees/broken/index"), b"broken index").unwrap();
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let profile = ctx.with(|pool| pool.desktop.as_ref().unwrap().profile.clone());
        let ledger = profile.join("paired-item-opens.json");
        let bytes = serde_json::to_vec(&json!([{
            "tab":"item-paired", "confirmed":"malformed",
            "worktree":["fingerprint", {"path":project.join("paired"), "branch":"momo/agent/paired"}]
        }])).unwrap();
        fs::write(&ledger, &bytes).unwrap();
        let _control = build_control(&ctx);
        let report = desktop_control::LISTED
            .scope(
                Box::new(|| json!([])),
                sweep_in(ctx.clone(), Scope::detached(), u64::MAX, None),
            )
            .await
            .unwrap();
        assert_eq!(report.count, 1, "{report:?}");
        assert_eq!(report.failed, 1, "{report:?}");
        assert_eq!(report.kept["open_item"], 1);
        assert!(project.join("broken/target").exists());
        assert!(project.join("paired/target").exists());
        assert!(!project.join("ready/target").exists());
        assert_eq!(fs::read(ledger).unwrap(), bytes);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn early_pressure_takes_only_an_idle_registered_projects_cargo_target() {
        use crate::git::{repo_at, sh};
        use std::{fs, os::unix::fs::MetadataExt};
        if !isolated("early_pressure_takes_only_an_idle_registered_projects_cargo_target") {
            return;
        }
        let home = momo_base::paths::momo_home().canonicalize().unwrap();
        let repo = home.join("other");
        let tree = home.join("linked");
        repo_at(&repo);
        sh(
            &repo,
            &["worktree", "add", "-qb", "feature", tree.to_str().unwrap()],
        );
        fs::write(tree.join(".gitignore"), "target/\ndist/\n").unwrap();
        fs::write(tree.join("Cargo.toml"), "[workspace]").unwrap();
        fs::write(
            tree.join("package.json"),
            r#"{"devDependencies":{"vite":"7"},"scripts":{"build":"vite build"}}"#,
        )
        .unwrap();
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["commit", "-qm", "unmerged"]);
        let tip = sh(&tree, &["rev-parse", "HEAD"]);
        fs::write(tree.join("notes"), "mine").unwrap();
        fs::create_dir(tree.join("dist")).unwrap();
        fs::write(tree.join("dist/index.html"), "generated").unwrap();
        let target = tree.join("target");
        fs::create_dir_all(target.join("debug")).unwrap();
        fs::write(target.join("debug/.cargo-lock"), "").unwrap();
        fs::write(target.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n").unwrap();
        let dev = tree.metadata().unwrap().dev();
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let _control = build_control(&ctx);
        let prefs = profile.path().join("prefs.json");
        crate::prefs::set(
            &prefs.to_string_lossy(),
            "sidebarProjects",
            json!({"projects":[{"path":repo}]}),
        )
        .unwrap();
        let _files = open_files::show(&tree, &[open_files::Files::Unused]);
        let check = |device, cutoff, rows: Value| {
            desktop_control::LISTED.scope(
                Box::new(move || rows.clone()),
                sweep_in(ctx.clone(), Scope::detached(), cutoff, Some(device)),
            )
        };
        let old = json!([{"cwd":tree,"path":"owner","modified":"2020-01-01T00:00:00Z"}]);
        assert_eq!(
            check(dev + 1, u64::MAX, old.clone()).await.unwrap().count,
            0
        );
        assert_eq!(check(dev, 0, json!([])).await.unwrap().count, 0);
        let mut running = old.clone();
        running[0]["status"] = json!("running");
        assert_eq!(check(dev, u64::MAX, running).await.unwrap().count, 0);
        assert!(target.is_dir());
        let tag = target.join("CACHEDIR.TAG");
        let cargo = fs::read(&tag).unwrap();
        fs::write(&tag, "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
        assert_eq!(check(dev, u64::MAX, old.clone()).await.unwrap().count, 0);
        fs::write(&tag, cargo).unwrap();
        let lock = target.join("debug/.cargo-lock");
        fs::remove_file(&lock).unwrap();
        assert_eq!(check(dev, u64::MAX, old.clone()).await.unwrap().count, 0);
        fs::write(lock, "").unwrap();
        let output = tree.join("dist/index.html");
        fs::File::open(&output)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
            .unwrap();
        let cutoff = momo_base::clock::wall_ms() + 60_000;
        assert_eq!(check(dev, cutoff, old.clone()).await.unwrap().count, 0);
        assert_eq!(check(dev, u64::MAX, old).await.unwrap().count, 1);
        assert!(!target.exists());
        assert!(tree.join("dist/index.html").is_file());
        assert_eq!(fs::read_to_string(tree.join("notes")).unwrap(), "mine");
        assert_eq!(sh(&tree, &["rev-parse", "HEAD"]), tip);
    }

    /// The hourly sweep uses the real repository discovery, even with an empty session catalog. Neither a tab
    /// the owner typed in nor a missing transcript should decide which build products can go.
    #[cfg(unix)]
    #[tokio::test]
    async fn idle_builds_go_even_with_owner_input_or_no_session_and_the_checkout_stays() {
        use crate::agentctl::journal::items::ItemRecord;
        use crate::git::{repo_at, sh};
        use std::fs;
        if !isolated("idle_builds_go_even_with_owner_input_or_no_session_and_the_checkout_stays") {
            return;
        }
        let home = momo_base::paths::momo_home().canonicalize().unwrap();
        let base = home.join("repo");
        repo_at(&base);
        let tree = momo_base::paths::workspaces_root(&home).join("repo/worker");
        fs::create_dir_all(tree.parent().unwrap()).unwrap();
        let path = tree.to_str().unwrap();
        sh(
            &base,
            &["worktree", "add", "-qb", "momo/agent/worker", path],
        );
        fs::write(tree.join(".gitignore"), "target/\n.env\n*.db\n").unwrap();
        fs::create_dir_all(tree.join("native/momo")).unwrap();
        fs::write(tree.join("native/momo/Cargo.toml"), "[workspace]").unwrap();
        fs::write(tree.join("source.rs"), "committed").unwrap();
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["commit", "-qm", "not landed"]);
        let tip = sh(&tree, &["rev-parse", "HEAD"]);
        fs::write(tree.join("source.rs"), "modified").unwrap();
        fs::write(tree.join("notes"), "untracked").unwrap();
        fs::write(tree.join(".env"), "local").unwrap();
        fs::write(tree.join("work.db"), "database").unwrap();
        let target = tree.join("native/momo/target");
        let build = || {
            fs::create_dir_all(&target).unwrap();
            fs::write(
                target.join("CACHEDIR.TAG"),
                "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n",
            )
            .unwrap();
        };
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let control = build_control(&ctx);
        let sweep = |cutoff| {
            desktop_control::LISTED.scope(
                Box::new(|| json!([])),
                sweep_in(ctx.clone(), Scope::detached(), cutoff, None),
            )
        };
        #[cfg(target_os = "macos")]
        let _files = open_files::show(&tree, &[open_files::Files::Unused]);
        let status = sh(&tree, &["status", "--porcelain"]);
        build();
        let recent = sweep(0).await.unwrap();
        assert_eq!(recent.totals(), (0, 0));
        assert_eq!(recent.kept["recent_activity"], 1);
        assert!(target.exists());
        assert_eq!(
            sweep(u64::MAX).await.unwrap().count,
            1,
            "no session ever existed"
        );
        assert!(!target.exists());

        another_tab(&ctx, &tree.join("src").to_string_lossy());
        ctx.with(|pool| {
            let tab = pool.entry_mut("other").unwrap();
            tab.prompted = 1;
            tab.touched = 1;
            tab.seen_at = Some(4);
            tab.session_file = Some("worker-session".into());
        });
        control
            .0
            .items()
            .add(ItemRecord {
                id: "item".into(),
                bot: "bot".into(),
                session: "home".into(),
                status: "working".into(),
                work: Some(
                    serde_json::from_value(json!({
                        "generation":1, "requestedBy":"home", "acceptedTab":"old-tab",
                        "session":"worker-session", "effectKey":"worker"
                    }))
                    .unwrap(),
                ),
                ..Default::default()
            })
            .unwrap();
        let change = |status: &str| {
            control
                .0
                .items()
                .change("item", |item| item.status = status.into())
                .unwrap();
        };
        build();
        let protected = sweep(u64::MAX).await.unwrap();
        assert_eq!(protected.totals(), (0, 0), "working item");
        assert_eq!(protected.kept.values().sum::<usize>(), 1);
        change("done");
        let running =
            |value| ctx.with(|pool| pool.entry_mut("other").unwrap().tracking.run.running = value);
        running(true);
        assert_eq!(
            sweep(u64::MAX).await.unwrap().totals(),
            (0, 0),
            "running in a ready tab"
        );
        running(false);
        assert!(target.exists());
        assert!(
            claim_folder(&ctx, &tree).await.is_err(),
            "the owner tab still holds the folder"
        );

        // The pool or the board becomes active while the folders are out of the checkout.
        for restart in [true, false] {
            let before = pause(path);
            let moved = pause(path);
            let resume = async {
                before.0.await.unwrap();
                before.1.send(()).unwrap();
                moved.0.await.unwrap();
                assert!(!target.exists());
                if restart {
                    running(true)
                } else {
                    change("working")
                }
                moved.1.send(()).unwrap();
            };
            let (result, ()) = tokio::join!(paused_at(path, sweep(u64::MAX)), resume);
            assert_eq!(result.unwrap().totals(), (0, 0));
            assert!(target.exists());
            running(false);
            change("done");
        }
        for status in ["done", "canceled"] {
            change(status);
            build();
            assert_eq!(sweep(u64::MAX).await.unwrap().count, 1, "{status}");
            assert!(!target.exists());
            assert!(ctx.with(|pool| pool.entry("other").unwrap().prompted == 1));
        }
        ctx.with(|pool| pool.entries.retain(|e| e.tab_id != "other"));
        // An item can be reopened while its worker is still closed. The saved cwd can be a subfolder.
        build();
        change("working");
        let saved = tree.join("native/momo");
        let closed = desktop_control::LISTED.scope(
            Box::new(move || json!([{"path":"worker-session","cwd":saved}])),
            sweep_in(ctx.clone(), Scope::detached(), u64::MAX, None),
        );
        assert_eq!(closed.await.unwrap().totals(), (0, 0));
        assert!(target.exists());
        change("done");
        assert_eq!(sweep(u64::MAX).await.unwrap().count, 1);
        assert!(!target.exists());

        let git = crate::git::run::test_support::git();
        let worker = branches::WorktreeRef {
            path: path.into(),
            branch: "momo/agent/worker".into(),
            base_cwd: base.to_string_lossy().into_owned(),
        };
        assert!(
            remove_worker(&git, &worker, None, &|| true)
                .await
                .unwrap()
                .is_null()
        );
        assert_eq!(sh(&tree, &["status", "--porcelain"]), status);
        assert_eq!(sh(&tree, &["rev-parse", "HEAD"]), tip);
        for (name, value) in [
            ("source.rs", "modified"),
            ("notes", "untracked"),
            (".env", "local"),
            ("work.db", "database"),
        ] {
            assert_eq!(fs::read_to_string(tree.join(name)).unwrap(), value);
        }
    }

    /// A done worker whose branch landed only on `test` keeps its tab and its checkout. The checkout gives back its build
    /// output all the same, but not while another tab or a removal is in it, and only one Momo made does.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_finished_workers_checkout_gives_back_its_builds_beside_its_own_tab_only() {
        use crate::git::{repo_at, sh};
        if !isolated("a_finished_workers_checkout_gives_back_its_builds_beside_its_own_tab_only") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let base = root.join("repo");
        repo_at(&base);
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let _control = build_control(&ctx);
        let home = momo_base::paths::momo_home();
        let ours = momo_base::paths::workspaces_root(&home).join("repo/worker");
        std::fs::create_dir_all(ours.parent().unwrap()).unwrap();
        let ask = momo_agentctl::reclaim::Ask::begin(|| true);
        let worker = |tree: &Path, branch: &str| {
            let path = tree.to_str().unwrap();
            sh(&base, &["worktree", "add", "-qb", branch, path]);
            std::fs::write(tree.join(".gitignore"), "target/\n.env\n").unwrap();
            sh(tree, &["add", "-A"]);
            sh(tree, &["commit", "-qm", "not landed here"]);
            std::fs::create_dir(tree.join("target")).unwrap();
            let tag = "Signature: 8a477f597d28d172789f06886806bc55\n";
            std::fs::write(tree.join("target/CACHEDIR.TAG"), tag).unwrap();
            std::fs::write(tree.join(".env"), "KEY=1").unwrap();
            json!({"worktree":{"baseCwd":base,"branch":branch,"path":path},"tab":"other","ask":ask.id()})
        };
        another_tab(&ctx, ours.to_str().unwrap());
        let mut args = worker(&ours, "momo/agent/worker");
        // Which turn its worker had ended is not known: it can have begun another one.
        assert!(aged_reclaim(&ctx, &args).await.unwrap().is_null());
        args["closeTurn"] = ended_turn(&ctx, "other");
        let recent = desktop_control::LISTED
            .scope(Box::new(|| json!([])), reclaim(&ctx, &args))
            .await;
        assert!(
            recent.unwrap().is_null(),
            "a done item still gets the idle grace period"
        );

        let mut stranger = args.clone();
        stranger["tab"] = Value::Null;
        assert!(aged_reclaim(&ctx, &stranger).await.unwrap().is_null());
        let real = disk::real(&ours).await.unwrap();
        let removal = Claim::take(&ctx, &real, true).unwrap();
        assert!(aged_reclaim(&ctx, &args).await.unwrap().is_null());
        drop(removal);
        assert!(ours.join("target/CACHEDIR.TAG").exists());

        // This case tests the tab and claim. An unrelated partial macOS file listing
        // would also veto the reclaim, as exercised by the inventory test below.
        #[cfg(target_os = "macos")]
        let _files = open_files::show(&real, &[open_files::Files::Unused]);
        let freed = aged_reclaim(&ctx, &args).await.unwrap();
        assert_eq!(freed["count"], 1, "{freed}");
        assert!(!ours.join("target").exists());
        assert_eq!(std::fs::read_to_string(ours.join(".env")).unwrap(), "KEY=1");
        assert_eq!(sh(&ours, &["log", "-1", "--format=%s"]), "not landed here");
        // The checkout stays, and so does everyone's way into it.
        let way = removing::way(&ctx, ours.to_str().unwrap()).await;
        assert!(matches!(way, removing::Way::Clear));

        // The person's own linked worktree.
        let theirs = root.join("theirs");
        let mut args = worker(&theirs, "theirs");
        args["tab"] = Value::Null;
        assert!(aged_reclaim(&ctx, &args).await.unwrap().is_null());
        assert!(theirs.join("target/CACHEDIR.TAG").exists());
    }

    /// The turn `tab` had ended, as the service read it.
    #[cfg(unix)]
    fn ended_turn(ctx: &crate::pool::state::Ctx, tab: &str) -> Value {
        ctx.with(|p| json!({"pool":p.epoch,"entry":p.entry(tab).unwrap().seq,"turn":0}))
    }

    /// A finished worker's checkout with a build in it, its own tab at rest, and what asks for the build.
    #[cfg(unix)]
    struct Finished {
        finished: Arc<std::sync::atomic::AtomicBool>,
        args: Value,
        tree: std::path::PathBuf,
        tag: std::path::PathBuf,
        _ask: momo_agentctl::reclaim::Ask,
        _control: BuildControl,
        ctx: crate::pool::state::Ctx,
        _dirs: [tempfile::TempDir; 2],
    }

    #[cfg(unix)]
    fn finished_worker() -> Finished {
        use crate::git::{repo_at, sh};
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap().join("repo");
        repo_at(&base);
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let control = build_control(&ctx);
        // The shared sweep pauses at the canonical checkout name, including /private on macOS.
        let home = momo_base::paths::momo_home().canonicalize().unwrap();
        let tree = momo_base::paths::workspaces_root(&home).join("repo/worker");
        std::fs::create_dir_all(tree.parent().unwrap()).unwrap();
        let path = tree.to_str().unwrap();
        sh(&base, &["worktree", "add", "-qb", "worker", path]);
        std::fs::write(tree.join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir(tree.join("target")).unwrap();
        let tag = tree.join("target/CACHEDIR.TAG");
        std::fs::write(&tag, "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
        another_tab(&ctx, path);

        let finished = Arc::new(AtomicBool::new(true));
        let item = finished.clone();
        let ask = momo_agentctl::reclaim::Ask::begin(move || item.load(SeqCst));
        let args = json!({"worktree":{"baseCwd":base,"branch":"worker","path":path},"tab":"other",
                          "closeTurn":ended_turn(&ctx, "other"),"ask":ask.id()});
        Finished {
            finished,
            args,
            tree,
            tag,
            _ask: ask,
            _control: control,
            ctx,
            _dirs: [profile, root],
        }
    }

    /// #1355: any process of the Mac can spoil the list of open files, and without a whole one the build stays. The
    /// reclaim then ends before it comes to `judged`, or comes back there with the build in its place, though nobody
    /// took the worker up.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_reclaim_without_a_whole_list_of_open_files_keeps_the_builds() {
        use open_files::Files::{self, Failed, Partial, Reader, Unused};
        // Inspect before moving, after moving, and again after the Git and session rechecks.
        // Even a reader arriving only during those rechecks must get the original build back.
        const UNSURE: [(&[Files], usize, usize); 7] = [
            (&[Partial], 3, 0),
            (&[Failed], 1, 0),
            (&[Unused, Partial], 4, 2),
            (&[Unused, Failed], 2, 2),
            (&[Unused, Unused, Reader], 3, 2),
            (&[Unused, Unused, Partial], 5, 2),
            (&[Unused, Unused, Failed], 3, 2),
        ];
        if !isolated("a_reclaim_without_a_whole_list_of_open_files_keeps_the_builds") {
            return;
        }
        let at_rest = finished_worker();
        let Finished {
            ctx,
            args,
            tree,
            tag,
            ..
        } = &at_rest;
        let path = tree.to_str().unwrap();
        for (case, (files, reads, stops)) in UNSURE.into_iter().enumerate() {
            let listed = open_files::show(tree, files);
            let pauses = [pause(path), pause(path)];
            let passed = async {
                let mut came = 0;
                for (reached, go) in pauses {
                    if reached.await.is_err() {
                        break;
                    }
                    came += 1;
                    // A third inventory is only possible if the move survived the second.
                    let still_aside = came == 2 && files.len() == 3;
                    assert_eq!(tag.exists(), !still_aside, "case {case}");
                    go.send(()).unwrap();
                }
                came
            };
            let (kept, came) = tokio::join!(paused_at(path, aged_reclaim(ctx, args)), passed);
            assert!(kept.unwrap().is_null(), "case {case}");
            assert_eq!((listed.reads(), came), (reads, stops), "case {case}");
            assert!(tag.exists(), "case {case}");
            let beside = std::fs::read_dir(tree.parent().unwrap()).unwrap();
            assert_eq!(beside.count(), 1, "case {case}: nothing left outside");
        }
        // Only the list kept it.
        let listed = open_files::show(tree, &[Unused]);
        assert_eq!(aged_reclaim(ctx, args).await.unwrap()["count"], 1);
        assert_eq!(listed.reads(), 3);
        assert!(!tag.exists());
    }

    /// The worker is taken up again while its checkout is read, or once the folders are out of it: whatever tells of it,
    /// every folder is back in its place and nothing is deleted.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_worker_taken_up_again_during_the_reclaim_keeps_its_builds() {
        use std::sync::atomic::Ordering::SeqCst;
        if !isolated("a_worker_taken_up_again_during_the_reclaim_keeps_its_builds") {
            return;
        }
        let at_rest = finished_worker();
        let Finished {
            ctx,
            args,
            tree,
            tag,
            finished,
            ..
        } = &at_rest;
        let path = tree.to_str().unwrap();
        // Only a whole list lets every pass come as far as somebody takes the worker up.
        #[cfg(target_os = "macos")]
        let _files = open_files::show(tree, &[open_files::Files::Unused]);
        let worker = |change: &dyn Fn(&mut crate::pool::state::Entry)| {
            ctx.with(|p| change(p.entry_mut("other").unwrap()));
        };
        let draft = |entry: &mut crate::pool::state::Entry, empty: bool| {
            let mut reports = crate::pool::omap::OMap::default();
            reports.insert(1, empty);
            let command = "set_next_prompt_draft".to_owned();
            entry.drafts.insert(command, reports);
        };
        type Step<'a> = Box<dyn Fn(bool) + 'a>;
        let changes: [(&str, Step); 5] = [
            (
                "the item is open again",
                Box::new(|on| finished.store(!on, SeqCst)),
            ),
            (
                "a message on its way",
                Box::new(|on| {
                    worker(&|entry| {
                        entry.tracking.run.pending_starts.clear();
                        if on {
                            entry.tracking.run.begin_pending_start();
                        }
                    });
                }),
            ),
            (
                "somebody looked",
                Box::new(|on| worker(&|entry| entry.seen_at = on.then_some(7))),
            ),
            (
                "words in its composer",
                Box::new(|on| worker(&|entry| draft(entry, !on))),
            ),
            (
                "another window",
                Box::new(|on| {
                    worker(&|entry| {
                        entry.viewers.clear();
                        if on {
                            entry.viewers.push(9);
                        }
                    });
                }),
            ),
        ];
        for (what, change) in &changes {
            // 0: judged, nothing moved yet. 1: the folders are out.
            for stage in 0..2 {
                let pauses: Vec<_> = (0..=stage).map(|_| pause(path)).collect();
                let taken_up = async {
                    for (at, (reached, go)) in pauses.into_iter().enumerate() {
                        reached.await.expect("the reclaim never came here");
                        assert_eq!(tag.exists(), at == 0, "{what}");
                        if at == stage {
                            change(true);
                        }
                        go.send(()).unwrap();
                    }
                };
                let (kept, ()) = tokio::join!(paused_at(path, aged_reclaim(ctx, args)), taken_up);
                assert!(kept.unwrap().is_null(), "{what} at {stage}");
                assert!(tag.exists(), "{what} at {stage}");
                change(false);
            }
        }

        // It waits for another checkout's deletion with nothing moved, and what happens meanwhile counts.
        for (what, change) in &changes {
            let deleting = FREEING.lock().await;
            let taken_up = async {
                tokio::task::yield_now().await;
                assert!(tag.exists(), "{what}");
                change(true);
                drop(deleting);
            };
            let (kept, ()) = tokio::join!(aged_reclaim(ctx, args), taken_up);
            assert!(kept.unwrap().is_null() && tag.exists(), "{what}");
            change(false);
        }

        // An open of the folder goes first too, and finds the checkout whole.
        for stage in 0..2 {
            let pauses: Vec<_> = (0..=stage).map(|_| pause(path)).collect();
            let open = async {
                let mut way = None;
                for (at, (reached, go)) in pauses.into_iter().enumerate() {
                    reached.await.expect("the reclaim never came here");
                    if at < stage {
                        go.send(()).unwrap();
                        continue;
                    }
                    let mut opening = Box::pin(removing::way(ctx, path));
                    let real = disk::real(tree).await.unwrap();
                    while !removing::wanted(ctx, &real) {
                        tokio::select! {
                            _ = &mut opening => panic!("the open went into a checkout taken apart"),
                            () = tokio::time::sleep(std::time::Duration::from_millis(1)) => {}
                        }
                    }
                    go.send(()).unwrap();
                    way = Some(opening.await);
                    break;
                }
                (way.unwrap(), tag.exists())
            };
            let (kept, (way, whole)) = tokio::join!(paused_at(path, aged_reclaim(ctx, args)), open);
            assert!(kept.unwrap().is_null() && whole, "at {stage}");
            assert!(matches!(way, removing::Way::Waited), "at {stage}");
        }

        assert_eq!(aged_reclaim(ctx, args).await.unwrap()["count"], 1);
        assert!(!tag.exists());
    }

    /// A caller may know the folder by another name: through a link, or on Windows as `canonicalize` spells it
    /// (`\\?\C:\…`, the cleanup of temporary folders). Its claim keeps opens and arriving sessions out all the same.
    #[tokio::test]
    async fn a_claim_by_any_name_of_the_folder_keeps_opens_and_sessions_out() {
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let root = disk::real(profile.path()).await.unwrap();
        let work = root.join("trees").join("work");
        std::fs::create_dir_all(&work).unwrap();
        let mut names = vec![work.clone(), work.canonicalize().unwrap()];
        if disk::test_symlink(&root.join("trees"), &root.join("link")) {
            names.push(root.join("link").join("work"));
        }
        for name in names {
            let claim = claim_folder(&ctx, &name).await.unwrap();
            let way = removing::way(&ctx, work.to_str().unwrap()).await;
            let refused = matches!(way, removing::Way::Refused);
            assert!(refused, "a tab opened under {}", name.display());
            let came = momo_base::disk::arriving(&work).await;
            let came = came.err().map(|fault| fault.code.to_string());
            assert_eq!(
                came.as_deref(),
                Some("worktree_removing"),
                "{}",
                name.display()
            );
            drop(claim);
        }
    }

    /// F23: the close dialog's Delete comes from the tab that works in the worktree. Another tab in there keeps it.
    #[tokio::test]
    async fn a_removal_by_hand_keeps_a_worktree_another_tab_works_in() {
        use crate::git::{repo_at, sh};
        if !isolated("a_removal_by_hand_keeps_a_worktree_another_tab_works_in") {
            return;
        }
        let home = momo_base::paths::momo_home();
        let base = home.join("repo");
        repo_at(&base);
        let root = momo_base::paths::workspaces_root(&home).join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let tree = disk::real(&root).await.unwrap().join("work");
        let path = tree.to_str().unwrap();
        sh(&base, &["worktree", "add", "-qb", "work", path]);
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        ctx.with(|p| p.entries[0].cwd = Some(path.to_owned()));
        another_tab(&ctx, &tree.join("src").to_string_lossy());
        let (events, _keep, _rx) = Events::capture();
        let method = method("worktree_remove").unwrap();
        let cmd = json!({"type":"worktree_remove","path":path,"branch":"work"});
        let own = ctx.with(|p| p.entries[0].tab_id.clone());
        let kept = run(&events, method, &own, path, &cmd).await;
        assert_eq!(kept.unwrap_err().code, "in_use");
        // The tab that asked has moved to another folder since, or closed. The one left is not its own.
        ctx.with(|p| p.entries[0].cwd = Some(base.to_string_lossy().into_owned()));
        let kept = run(&events, method, &own, path, &cmd).await;
        assert_eq!(kept.unwrap_err().code, "in_use", "it moved");
        let kept = run(&events, method, "closed", path, &cmd).await;
        assert_eq!(kept.unwrap_err().code, "in_use", "it closed");
        // A page's request that names no open tab is refused before it comes to the claim.
        for none in ["", "closed"] {
            let answer = super::super::page(&ctx, none, &json!({"command":cmd})).await;
            assert_eq!(answer.unwrap()["code"], "sidecar_not_connected");
        }
        assert!(tree.join(".git").exists());

        ctx.with(|p| {
            p.entries.retain(|e| e.tab_id != "other");
            p.entries[0].cwd = Some(path.to_owned());
        });
        // From another folder's tab, the one in the worktree counts.
        let kept = run(&events, method, "elsewhere", base.to_str().unwrap(), &cmd).await;
        assert_eq!(kept.unwrap_err().code, "in_use");
        let held = Claim::take(&ctx, &tree, true).unwrap();
        let kept = run(&events, method, &own, path, &cmd).await;
        assert_eq!(kept.unwrap_err().code, "in_use", "another removal has it");
        drop(held);
        run(&events, method, &own, path, &cmd).await.unwrap();
        assert!(!tree.exists());
        let way = removing::way(&ctx, path).await;
        assert!(matches!(way, removing::Way::Refused));
    }

    /// F23: `worktree.onExit: remove` as the session's own tab ends. Another tab works in its worktree.
    #[tokio::test]
    async fn a_session_exit_keeps_a_worktree_another_tab_works_in() {
        use crate::git::{sh, worktree};
        let worker = retired();
        let base = worker.args["worktree"]["baseCwd"].as_str().unwrap();
        let commit = sh(Path::new(base), &["rev-parse", "HEAD"]);
        let root = Path::new(&worker.tree).parent().unwrap();
        let tree = json!({"path":worker.tree,"branch":"momo/agent/worker","sourceCwd":base,
            "baseCommit":commit,"root":root});
        let git = Git::new(default_git_runner().await.unwrap(), Scope::detached());
        let lifecycle = serde_json::from_value(tree.clone()).unwrap();
        let plan = worktree::snapshot(&git, &lifecycle, worktree::ExitPolicy::Remove);
        let plan = json!(plan.await.unwrap());
        assert_eq!(plan["action"], "remove");
        another_tab(&worker.ctx, &worker.tree);
        let exit = || crate::pool::remove_exited_tree(&worker.ctx, &git, &tree, &plan, Value::Null);
        assert_eq!(exit().await.unwrap_err().code, "in_use");
        assert!(Path::new(&worker.tree).join(".git").exists());
        worker
            .ctx
            .with(|p| p.entries.retain(|e| e.tab_id != "other"));
        // The person went on in it on a branch of theirs, and the folder the session came from is gone: kept, and said
        // so, not a failure.
        let tree_dir = Path::new(&worker.tree);
        sh(tree_dir, &["checkout", "-qb", "theirs"]);
        let mut orphan = tree.clone();
        orphan["sourceCwd"] = json!(root.join("gone"));
        let kept = crate::pool::remove_exited_tree(&worker.ctx, &git, &orphan, &plan, Value::Null);
        assert!(!kept.await.unwrap());
        sh(tree_dir, &["checkout", "-q", "momo/agent/worker"]);
        assert!(exit().await.unwrap());
        assert!(!Path::new(&worker.tree).exists());
        // It has vanished: only git's list is left to clean.
        assert!(exit().await.unwrap());
    }

    /// The record of `worker`'s worktree, as an earlier Momo saved it.
    fn save(worker: &Retired) {
        let base = worker.args["worktree"]["baseCwd"].as_str().unwrap();
        let dir = worker
            .ctx
            .with(|p| p.desktop.as_ref().unwrap().profile.join("disk-care"));
        std::fs::create_dir_all(&dir).unwrap();
        let tree = Path::new(&worker.tree);
        let tree = tree
            .parent()
            .unwrap()
            .canonicalize()
            .unwrap()
            .join("worker");
        let head = crate::git::sh(Path::new(base), &["rev-parse", "HEAD"]);
        let row = json!([{"id":"one","path":disk::spelled(&tree),"repo":base,"branch":null,"head":head,
            "savedBranch":null,"removedAt":1,"archivedFiles":0,"archivedBytes":0}]);
        std::fs::write(dir.join("saved.json"), row.to_string()).unwrap();
    }

    /// F16: the checkout is there within a second, the setup hook runs for minutes. A tab that opens meanwhile works on
    /// files the restore still replaces.
    #[tokio::test]
    async fn an_open_waits_until_its_worktree_is_restored() {
        let worker = retired();
        let base = worker.args["worktree"]["baseCwd"].as_str().unwrap();
        crate::git::sh(
            Path::new(base),
            &["worktree", "remove", "--force", &worker.tree],
        );
        save(&worker);
        let dir = worker
            .ctx
            .with(|p| p.desktop.as_ref().unwrap().profile.join("disk-care"));
        let saved = dir.join("saved.json");
        let restore = momo_base::disk::SavedRestore::find(dir, base.into(), "one".into());
        let restore = restore.await.unwrap();
        assert!(Claim::take(&worker.ctx, restore.path(), false).is_none());
        // The restore has not begun, so an open that does not wait for it has its answer here.
        let mut open = Box::pin(worker.reopen());
        let waits = async {
            while !restore.awaited() {
                tokio::task::yield_now().await;
            }
        };
        tokio::select! {
            biased;
            early = &mut open => panic!("opened before the restore began: {early:?}"),
            () = waits => {}
        }
        let open = async {
            let opened = open.await;
            // Whoever hears of the restore's end first, the open or its caller: all of its work is done. Its record goes
            // last, after the checkout and the hook.
            let checkout = Path::new(&worker.tree).join(".git").exists();
            let records = std::fs::read_to_string(&saved).unwrap();
            (opened, checkout, records.trim().to_owned())
        };
        let (opened, restored) = tokio::join!(open, restore.run());
        assert_eq!(opened, (Ok(()), true, "[]".to_owned()));
        restored.unwrap();
    }

    /// F16: git has deleted the folder and still clears its list and the branch. A session that opens now finds its
    /// folder missing and asks for the saved one, before it comes to the pool's fence.
    #[tokio::test]
    async fn a_session_restores_no_worktree_a_removal_still_has() {
        let worker = retired();
        let path = disk::real(&*worker.tree).await.unwrap();
        save(&worker);
        let dir = worker
            .ctx
            .with(|p| p.desktop.as_ref().unwrap().profile.join("disk-care"));
        let folder = path.to_string_lossy().into_owned();
        let restore = || momo_base::disk::saved_folder(dir.clone(), folder.clone(), true);
        let claim = Claim::take(&worker.ctx, &path, false).unwrap();
        let base = Path::new(worker.args["worktree"]["baseCwd"].as_str().unwrap());
        crate::git::sh(base, &["worktree", "remove", "--force", &worker.tree]);
        assert_eq!(restore().await.unwrap_err().code, "worktree_removing");
        assert!(!path.exists());
        drop(claim);
        restore().await.unwrap();
        assert!(path.join(".git").exists());
    }

    /// A tab whose folder was deleted gets it back: it has nothing there a restore could write over.
    #[tokio::test]
    async fn a_missing_worktree_is_restored_for_the_tab_that_still_names_it() {
        let worker = retired();
        save(&worker);
        let base = worker.args["worktree"]["baseCwd"].as_str().unwrap();
        crate::git::sh(
            Path::new(base),
            &["worktree", "remove", "--force", &worker.tree],
        );
        another_tab(&worker.ctx, &worker.tree);
        let (events, _keep, _rx) = Events::capture();
        let cmd = json!({"type":"restore_saved_worktree","savedId":"one"});
        stored(&worker.ctx, &events, base, &cmd).await.unwrap();
        assert!(Path::new(&worker.tree).join(".git").exists());
    }

    /// F16: the folder is an unfinished checkout of that very record, so a restore would take it up under the tab.
    #[tokio::test]
    async fn a_worktree_a_tab_works_in_is_not_restored_over() {
        let worker = retired();
        save(&worker);
        crate::git::sh(Path::new(&worker.tree), &["checkout", "-q", "--detach"]);
        another_tab(&worker.ctx, &worker.tree);
        let base = worker.args["worktree"]["baseCwd"].as_str().unwrap();
        let (events, _keep, _rx) = Events::capture();
        let cmd = json!({"type":"restore_saved_worktree","savedId":"one"});
        let restored = stored(&worker.ctx, &events, base, &cmd).await;
        assert_eq!(restored.unwrap_err().code, "in_use");
        worker
            .ctx
            .with(|p| p.entries.retain(|e| e.tab_id != "other"));
        stored(&worker.ctx, &events, base, &cmd).await.unwrap();
    }

    /// The open is still reading the session's header and has not come to the worktree.
    #[tokio::test]
    async fn a_removal_keeps_the_worktree_of_a_session_being_opened() {
        let worker = retired();
        crate::sessions::deleted::ask(&worker.file, None);
        assert!(worker.remove().await.is_null());
        assert!(Path::new(&worker.tree).join(".git").exists());
        crate::sessions::deleted::opened(&worker.file);
        assert_eq!(worker.remove().await["removal"], "removed");
        assert!(!Path::new(&worker.tree).exists());
    }

    /// Git deletes the folder already: the open is refused, but the session stays asked for until a tab holds it.
    #[tokio::test]
    async fn an_open_refused_by_a_committed_removal_keeps_its_session_asked_for() {
        let worker = retired();
        let path = disk::real(&*worker.tree).await.unwrap();
        let claim = Claim::take(&worker.ctx, &path, true).unwrap();
        assert!(Claim::take(&worker.ctx, &path, true).is_none());
        let commit = claim.commit(|| false);
        assert!(commit() && commit());
        assert_eq!(worker.reopen().await, Err("worktree_removing"));
        assert!(commit(), "a refused open changes nothing for git");
        assert!(worker.asked());
        drop(claim);
        assert_eq!(worker.reopen().await, Ok(()));
        assert!(!worker.asked());
    }

    /// `formal/worker-reopen` F1: the archive hook has taken the worktree apart when somebody opens the session. The
    /// open is refused, and git's own last word does not give the half worktree back.
    #[tokio::test]
    async fn a_removal_whose_archive_hook_began_is_never_taken_back() {
        let worker = retired();
        let path = disk::real(&*worker.tree).await.unwrap();
        let claim = Claim::take(&worker.ctx, &path, true).unwrap();
        #[cfg(target_os = "macos")]
        let _files = open_files::show(&path, &[open_files::Files::Unused]);
        let go = last_word(&claim, vec![worker.file.clone()], || false);
        assert!(go(), "before the hook");
        assert_eq!(worker.reopen().await, Err("worktree_removing"));
        assert!(worker.asked());
        let git = Git::new(default_git_runner().await.unwrap(), Scope::detached());
        let tree = serde_json::from_value(worker.args["worktree"].clone()).unwrap();
        let removed = branches::retire_worker(&git, &tree, None, &go).await;
        assert!(removed.unwrap().is_some(), "after the hook");
        assert!(!Path::new(&worker.tree).exists());
    }

    /// `formal/worker-reopen` F5: this open saw the folder just before git deleted it, and comes to the worktree once
    /// the removal has let go of it.
    #[tokio::test]
    async fn an_open_that_comes_after_the_removal_opens_no_tab_in_the_folder_it_deleted() {
        let worker = retired();
        assert_eq!(worker.remove().await["removal"], "removed");
        assert_eq!(worker.reopen().await, Err("worktree_removing"));
        assert!(worker.asked());
        // Somebody made the folder again: it is not the one that went.
        std::fs::create_dir(&worker.tree).unwrap();
        assert_eq!(worker.reopen().await, Ok(()));
    }

    #[tokio::test]
    async fn worker_merge_and_retirement_remove_nested_cargo_outputs_only_after_landing() {
        use crate::git::{repo_at, sh};
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("repo");
        let wt = root.path().join("worker");
        repo_at(&base);
        let tree = branches::WorktreeRef {
            base_cwd: base.to_string_lossy().into_owned(),
            branch: "momo/agent/worker".into(),
            path: wt.to_string_lossy().into_owned(),
        };
        sh(&base, &["worktree", "add", "-qb", &tree.branch, &tree.path]);
        fs::write(wt.join(".gitignore"), "target/\n.cache/\n.generated/\n").unwrap();
        for folder in ["native/momo", "native/momo/crates/tauri-shell"] {
            let dir = wt.join(folder);
            fs::create_dir_all(dir.join("target/debug")).unwrap();
            fs::write(dir.join("Cargo.toml"), "[workspace]").unwrap();
            fs::write(dir.join("target/debug/app"), "binary").unwrap();
            fs::write(
                dir.join("target/CACHEDIR.TAG"),
                "Signature: 8a477f597d28d172789f06886806bc55\n",
            )
            .unwrap();
        }
        sh(&wt, &["add", "-A"]);
        sh(&wt, &["commit", "-qm", "work"]);
        let git = crate::git::run::test_support::git();
        for name in [".cache", ".generated", "untracked"] {
            fs::create_dir(wt.join(name)).unwrap();
            fs::write(wt.join(name).join("output"), "worker output").unwrap();
        }
        assert!(
            remove_worker(&git, &tree, None, &|| true)
                .await
                .unwrap()
                .is_null()
        );
        // An untracked file protects the checkout even after its commits land.
        fs::remove_file(wt.join("untracked/output")).unwrap();
        assert_eq!(
            merge_worker(&git, &tree, "worker").await.unwrap()["merged"],
            true
        );
        sh(&wt, &["config", "status.showUntrackedFiles", "no"]);
        fs::write(wt.join("untracked/output"), "generated again").unwrap();
        let landing = json!(branches::worker_landing(&git, &tree).await.unwrap());
        assert_eq!(landing["clean"], false);
        assert_eq!(landing["landed"], true);
        assert!(
            remove_worker(&git, &tree, None, &|| true)
                .await
                .unwrap()
                .is_null()
        );
        assert!(
            branches::retire_worker(&git, &tree, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            fs::read_to_string(wt.join("untracked/output")).unwrap(),
            "generated again"
        );
        fs::remove_file(wt.join("untracked/output")).unwrap();
        assert!(
            branches::remove_safe(&git, &tree, false, None)
                .await
                .unwrap()
                .is_none()
        );
        sh(
            &wt,
            &["commit", "--allow-empty", "-qm", "unmerged metadata"],
        );
        assert!(
            remove_worker(&git, &tree, None, &|| true)
                .await
                .unwrap()
                .is_null()
        );
        sh(&base, &["merge", "--no-edit", &tree.branch]);
        let tracked = wt.join("native/momo/Cargo.toml");
        fs::write(&tracked, "new work").unwrap();
        assert!(
            remove_worker(&git, &tree, None, &|| true)
                .await
                .unwrap()
                .is_null()
        );
        sh(&wt, &["add", "native/momo/Cargo.toml"]);
        assert!(
            remove_worker(&git, &tree, None, &|| true)
                .await
                .unwrap()
                .is_null()
        );
        sh(&wt, &["restore", "--staged", "native/momo/Cargo.toml"]);
        sh(
            &wt,
            &[
                "update-index",
                "--assume-unchanged",
                "native/momo/Cargo.toml",
            ],
        );
        assert!(
            remove_worker(&git, &tree, None, &|| true)
                .await
                .unwrap()
                .is_null()
        );
        sh(
            &wt,
            &[
                "update-index",
                "--no-assume-unchanged",
                "native/momo/Cargo.toml",
            ],
        );
        assert!(wt.join("native/momo/target/debug/app").exists());
        sh(&wt, &["restore", "native/momo/Cargo.toml"]);
        // Other ignored folders are not proof of regenerable build output.
        assert!(
            remove_worker(&git, &tree, None, &|| true)
                .await
                .unwrap()
                .is_null()
        );
        for name in [".cache", ".generated"] {
            fs::remove_dir_all(wt.join(name)).unwrap();
        }
        #[cfg(windows)]
        for folder in ["native/momo", "native/momo/crates/tauri-shell"] {
            fs::remove_dir_all(wt.join(folder).join("target")).unwrap();
        }
        assert_eq!(
            remove_worker(&git, &tree, None, &|| true).await.unwrap()["removal"],
            "removed"
        );
        assert!(!wt.exists());
        assert!(base.join("native/momo/Cargo.toml").is_file());
        assert!(sh(&base, &["branch", "--list", &tree.branch]).is_empty());
        assert!(!sh(&base, &["worktree", "list", "--porcelain"]).contains(&tree.path));
    }

    /// Polls run below normal priority, a few at once, and their gits end with their request; a change to the checkout
    /// runs to its end whatever becomes of the page.
    #[tokio::test]
    async fn a_poll_takes_a_slot_and_ends_its_gits_with_its_request_but_a_change_does_not() {
        for kind in [
            "get_git_fingerprint",
            "get_git_status",
            "get_git_changes",
            "get_git_diff",
            "get_nested_repos",
        ] {
            assert!(polled(kind), "{kind}");
        }
        for kind in [
            "git_stage",
            "git_commit",
            "git_log",
            "pr_list",
            "worktree_remove",
        ] {
            assert!(!polled(kind), "{kind}");
        }
        assert!((2..=4).contains(&poll_slots()));
        let (scope, gone) = Scope::watched();
        let poll = Poll(scope.clone());
        let held = scope.clone();
        drop(scope);
        assert!(!held.cancelled());
        drop(poll);
        assert!(held.cancelled(), "a dropped poll left its gits running");
        drop(held);
        gone.wait().await;
    }

    /// A page that moved on drops its polled read's request: the hub drops the read's work (`on_pool_for`, as
    /// `page_service` asks for a polled read), which gives its slot back and ends the git it ran, and the request lets go
    /// only once that git exited.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_poll_whose_page_went_ends_its_git_and_gives_its_slot_back() {
        assert!(ends_with_caller("get_git_status"));
        assert!(ends_with_caller("get_git_fingerprint"));
        for kind in [
            "git_commit",
            "git_stage",
            "pr_merge",
            "get_saved_worktrees",
            "get_desktop_slot",
        ] {
            assert!(!ends_with_caller(kind), "{kind}");
        }
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let script = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
        let slots = std::sync::Arc::new(Semaphore::new(1));
        let held = std::sync::Arc::clone(&slots);
        let (scope, gone) = Scope::watched();
        let call = crate::pool::on_pool_for(None, ends_with_caller("get_git_status"), move |_| {
            Box::pin(async move {
                let poll = Poll(scope);
                let _slot = held.acquire().await.unwrap();
                let exec = crate::run::Exec::new(
                    crate::run::test_support::shell(60_000, 1024),
                    poll.0.clone(),
                    "git",
                );
                let _ = exec
                    .run("/", &[script.as_str()], crate::run::Opts::default())
                    .await;
            })
        });
        let mut call = Box::pin(call);
        let pid = loop {
            tokio::select! {
                _ = &mut call => panic!("the poll answered before its page went"),
                () = tokio::time::sleep(std::time::Duration::from_millis(20)) => {}
            }
            if let Ok(text) = std::fs::read_to_string(&pid_file)
                && !text.trim().is_empty()
            {
                break text.trim().to_owned();
            }
        };
        assert_eq!(slots.available_permits(), 0);
        drop(call);
        let ended = tokio::time::timeout(std::time::Duration::from_secs(20), gone.wait()).await;
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        if alive {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid])
                .status();
        }
        assert!(ended.is_ok(), "the poll's git ran on after its page went");
        assert!(!alive, "the poll's git outlived its request");
        assert_eq!(slots.available_permits(), 1, "the poll kept its slot");
    }

    /// Exercise the wire, IPC lane, RPC dispatcher and page_service. Hold the hub's pageGui
    /// collaborator at the point where a git would be running.
    #[tokio::test]
    async fn ipc_cancel_and_eof_release_a_poll_but_let_a_checkout_finish() {
        use crate::{hub, pool};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::sync::{mpsc, oneshot};
        if !isolated("ipc_cancel_and_eof_release_a_poll_but_let_a_checkout_finish") {
            return;
        }
        type Started = (Scope, oneshot::Sender<()>);
        static STARTED: std::sync::OnceLock<mpsc::UnboundedSender<Started>> =
            std::sync::OnceLock::new();
        let (started, mut running) = mpsc::unbounded_channel();
        STARTED.set(started).unwrap();
        let registry = crate::registry();
        pool::on_pool(None, |_| {
            Box::pin(async {
                let owner = hub::Local {
                    push: |_, _| {},
                    ask: |_, q, item| {
                        assert_eq!(q, "pageGui");
                        Box::pin(async move {
                            let kind = item["command"]["type"].as_str().unwrap();
                            with_scope(kind, async |scope| {
                                let (finish, hold) = oneshot::channel();
                                STARTED
                                    .get()
                                    .unwrap()
                                    .send((scope.clone(), finish))
                                    .unwrap();
                                hold.await.unwrap();
                                Ok(json!("finished"))
                            })
                            .await
                        })
                    },
                };
                hub::open_local(&pool::KIND, pool::DESKTOP, &json!({}), owner).unwrap();
                pool::main_pool().unwrap().with(|p| {
                    p.entries.push(pool::state::Entry::new(
                        1,
                        "t".into(),
                        1,
                        "agent".into(),
                        "ready".into(),
                    ))
                });
            })
        })
        .await
        .unwrap();

        for (channel, eof) in [("rpc:command", false), ("rpc:command-for-tab", true)] {
            let (client, server) = tokio::io::duplex(1 << 16);
            let (read, write) = tokio::io::split(server);
            let served = tokio::spawn(momo_base::server::serve(read, write, registry.clone()));
            let (read, mut write) = tokio::io::split(client);
            let start =
                json!({"id":1,"method":"ipc.start","params":{"policy":crate::ipc::test_policy()}});
            let limit = std::time::Duration::from_secs(10);
            write
                .write_all(format!("{start}\n").as_bytes())
                .await
                .unwrap();
            let mut call = async |id: u64, kind: &str| {
                let frame = json!({"id":id,"method":"ipc.call","params":{
                    "caller":{"key":"w1","window":1},"channel":channel,"dir":"invoke",
                    "args":[{"tabId":"t","command":{"type":kind}}]
                }});
                write
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
                tokio::time::timeout(limit, running.recv())
                    .await
                    .unwrap()
                    .unwrap()
            };
            let (_, checkout) = call(2, "pr_checkout").await;
            let (poll, held) = call(3, "get_git_status").await;
            let slots = POLLS.available_permits();
            assert_eq!(slots + 1, poll_slots());
            if eof {
                write.shutdown().await.unwrap();
            } else {
                write
                    .write_all(b"{\"cancel\":2}\n{\"cancel\":3}\n")
                    .await
                    .unwrap();
            }
            tokio::time::timeout(limit, poll.on_cancel())
                .await
                .expect("IPC kept the poll alive");
            assert_eq!(POLLS.available_permits(), slots + 1);
            assert!(held.is_closed());
            checkout.send(()).unwrap();
            write.shutdown().await.unwrap();
            tokio::time::timeout(limit, served)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let mut lines = BufReader::new(read).lines();
            let mut answers = HashMap::new();
            while let Some(line) = lines.next_line().await.unwrap() {
                let frame: Value = serde_json::from_str(&line).unwrap();
                if let Some(id) = frame["id"].as_u64() {
                    answers.insert(id, frame);
                }
            }
            assert_eq!(answers[&2]["result"]["value"], "finished");
            assert_eq!(answers[&3]["error"]["code"], "cancelled");
        }
    }

    /// A polled read answers as before, with the runner it hands its git marked below normal.
    #[tokio::test]
    async fn a_polled_read_answers_with_a_below_normal_git() {
        let (events, _keep, _rx) = Events::capture();
        let dir = repo();
        let cwd = dir.path().to_str().unwrap();
        let cmd = json!({"type":"get_git_status"});
        let status = run(&events, method("get_git_status").unwrap(), "tab", cwd, &cmd)
            .await
            .unwrap();
        assert_eq!(status["isRepo"], true);
        let runner = default_git_runner().await.unwrap();
        assert!(!runner.below_normal);
        assert_eq!(json!(runner).get("belowNormal"), None);
        let marked = crate::run::Runner {
            below_normal: true,
            ..runner
        };
        assert_eq!(json!(marked)["belowNormal"], true);
    }

    #[test]
    fn admission_progress_and_clear_stay_with_the_request_and_step() {
        for step in ["create", "prepare"] {
            for wait in [json!({"reason":"queue","ahead":2}), Value::Null] {
                let event = json!({"event":"git.worktreeWait","data":{"id":"one","wait":wait}});
                assert_eq!(
                    wait_frame(&event, step),
                    Some(json!({"requestId":"one","step":step,"wait":wait}))
                );
            }
        }
        assert_eq!(
            wait_frame(&json!({"event":"other","data":{"id":"one"}}), "create"),
            None
        );
    }

    #[tokio::test]
    async fn create_once_and_prepare_only_a_linked_checkout() {
        if !isolated("create_once_and_prepare_only_a_linked_checkout") {
            return;
        }
        let (events, _keep, _rx) = Events::capture();
        let dir = repo();
        let cwd = dir.path().to_str().unwrap();
        let mut cmd = json!({"type":"worktree_create","name":"test-tree","requestId":"once","prepare":false,"root":"/bogus","git":{"bin":"bogus"}});
        let (a, b) = tokio::join!(
            create(&events, cwd, &cmd, vec![]),
            create(&events, cwd, &cmd, vec![])
        );
        let tree = a.unwrap();
        assert_eq!(tree, b.unwrap());
        assert_eq!(tree["branch"], "momo/test-tree");
        assert!(
            Path::new(tree["path"].as_str().unwrap())
                .join(".git")
                .exists()
        );
        assert!(tree.get("setup").is_none());
        cmd["name"] = json!("different");
        assert_eq!(
            create(&events, cwd, &cmd, vec![]).await.unwrap_err().code,
            "invalid_request"
        );
        assert_eq!(
            prepare(&events, cwd, &json!({"path":cwd}))
                .await
                .unwrap_err()
                .code,
            "not_a_worktree"
        );
        prepare(&events, cwd, &json!({"path":tree["path"]}))
            .await
            .unwrap();

        // A worker still seeds under the checkout admission, but must return
        // its identity without running the supervisor on the opener's stack.
        let script = if cfg!(windows) {
            "worktree-setup.cmd"
        } else {
            "worktree-setup"
        };
        std::fs::create_dir_all(dir.path().join(".momo")).unwrap();
        std::fs::write(dir.path().join(".momo").join(script), "echo install").unwrap();
        let worker = checkout::create(
            &events,
            &json!({"type":"worker", "name":"worker-tree", "branchPrefix":"momo/agent/",
                "baseCwd":cwd, "baseRef":"HEAD"}),
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(worker["branch"], "momo/agent/worker-tree");
        assert_eq!(worker["setupPending"], true);
        // Another checkout's dependencies come along, whichever way the worktree is made.
        #[cfg(target_os = "macos")]
        {
            let write = |file: &str, text: &str| {
                let path = dir.path().join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            };
            write("Cargo.toml", "[package]\nname = \"app\"\n");
            write(".gitignore", "target/\n");
            crate::git::sh(dir.path(), &["add", "Cargo.toml", ".gitignore"]);
            crate::git::sh(
                dir.path(),
                &[
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@example.invalid",
                    "commit",
                    "-qm",
                    "crate",
                ],
            );
            write("target/CACHEDIR.TAG", "tag");
            write("target/debug/.cargo-lock", "");
            write("target/debug/build/serde/0a/out/lib", "built");
            std::fs::remove_file(dir.path().join(".momo").join(script)).unwrap();
            let built = "target/debug/build/serde/0a/out/lib";
            let input = |name: &str| {
                json!({"type":"worker", "name":name, "branchPrefix":"momo/agent/",
                "baseCwd":cwd, "baseRef":"HEAD"})
            };
            let made = checkout::create(&events, &input("cached"), vec![])
                .await
                .unwrap();
            assert_eq!(made["buildCache"][0]["profile"], "target/debug");
            assert!(
                Path::new(made["path"].as_str().unwrap())
                    .join(built)
                    .is_file()
            );
            let cmd = json!({"type":"worktree_create","name":"sheet","prepare":false});
            let made = create(&events, cwd, &cmd, vec![]).await.unwrap();
            let tree = Path::new(made["path"].as_str().unwrap());
            assert!(!tree.join("target").exists());
            let prepared = prepare(&events, cwd, &json!({"path":tree})).await.unwrap();
            assert_eq!(prepared["buildCache"][0]["profile"], "target/debug");
            assert!(tree.join(built).is_file());
        }
        assert!(worker.get("setup").is_none());
        assert_eq!(
            checkout_primary(cwd, &worker).await.unwrap(),
            read::primary_root(
                &Git::new(default_git_runner().await.unwrap(), Scope::detached()),
                cwd
            )
            .await
            .unwrap()
        );
    }

    #[tokio::test]
    async fn stage_only_in_the_selected_checkout() {
        let (events, _keep, _rx) = Events::capture();
        let dir = repo();
        let cwd = dir.path().to_str().unwrap();
        std::fs::write(dir.path().join("test.txt"), "test").unwrap();
        let mut cmd =
            json!({"type":"git_stage","paths":["test.txt"],"root":"/bogus","git":{"bin":"bogus"}});
        let stage = method("git_stage").unwrap();
        run(&events, stage, "tab", cwd, &cmd).await.unwrap();
        assert!(
            std::process::Command::new("git")
                .current_dir(cwd)
                .args(["ls-files", "--error-unmatch", "test.txt"])
                .status()
                .unwrap()
                .success()
        );
        cmd["paths"] = json!("all");
        cmd["type"] = json!("git_unstage");
        run(&events, method("git_unstage").unwrap(), "tab", cwd, &cmd)
            .await
            .unwrap();
        assert!(
            std::process::Command::new("git")
                .current_dir(cwd)
                .args(["diff", "--cached", "--quiet"])
                .status()
                .unwrap()
                .success()
        );
        cmd["type"] = json!("git_stage");
        run(&events, stage, "tab", cwd, &cmd).await.unwrap();
        cmd["repo"] = json!("../");
        assert_eq!(
            run(&events, stage, "tab", cwd, &cmd)
                .await
                .unwrap_err()
                .code,
            "invalid_path"
        );
        assert!(method("git.worktreeRemove").is_none());
        assert!(method("gh.run").is_none());
    }

    #[tokio::test]
    async fn the_fingerprint_reads_the_watch_and_a_change_made_here_moves_it_at_once() {
        assert_eq!(
            method("get_git_fingerprint"),
            Some("git.watchedFingerprint")
        );
        for kind in [
            "git_stage",
            "git_commit",
            "git_stash",
            "git_branch",
            "pr_checkout",
        ] {
            assert!(changes_checkout(kind), "{kind}");
        }
        for kind in [
            "get_git_fingerprint",
            "get_git_changes",
            "git_log",
            "pr_list",
        ] {
            assert!(!changes_checkout(kind), "{kind}");
        }
        let (events, _keep, _rx) = Events::capture();
        let dir = repo();
        let cwd = dir.path().to_str().unwrap();
        let read = async |force: bool| {
            let cmd = json!({"type":"get_git_fingerprint","force":force});
            let data = run(
                &events,
                method("get_git_fingerprint").unwrap(),
                "tab",
                cwd,
                &cmd,
            )
            .await;
            data.unwrap()["fingerprint"].as_str().unwrap().to_owned()
        };
        let first = read(false).await;
        assert_eq!(read(false).await, first);
        std::fs::write(dir.path().join("test.txt"), "test").unwrap();
        let untracked = read(true).await;
        assert_ne!(untracked, first);
        // The stage forgets what the watch kept, whether or not its events arrived yet.
        let cmd = json!({"type":"git_stage","paths":["test.txt"]});
        run(&events, method("git_stage").unwrap(), "tab", cwd, &cmd)
            .await
            .unwrap();
        let staged = read(false).await;
        assert_ne!(staged, untracked);
        assert_eq!(read(true).await, staged);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn list_and_create_use_native_gh_and_a_private_body_file() {
        let (events, _keep, _rx) = Events::capture();
        let dir = repo();
        let cwd = dir.path().to_str().unwrap();
        let fake = r#"case "$1 $2" in
          'repo view') echo '{"nameWithOwner":"fixture/repo"}' ;;
          'pr list') test "$9" = "--author" && test "${10}" = "alice" || exit 4
             echo '[{"number":7,"title":"read"}]' ;;
          'pr create') test "$6" = "title" && test "$7" = "--body-file" && test "$(cat "$8")" = "private" || exit 5
             echo 'https://github.com/fixture/repo/pull/8' ;;
          *) exit 1 ;;
        esac"#;
        for (kind, number) in [("pr_list", 7), ("pr_create", 8)] {
            let cmd = json!({"type":kind,"gh":{"bin":"bogus"},"title":"title","body":"private","filter":{"author":" alice ","label":"--bad"}});
            let mut p = forge_args(&cmd).unwrap();
            assert!(p.get("gh").is_none());
            assert!(p["filter"]["label"].is_null());
            p["cwd"] = json!(cwd);
            p["git"] = json!(default_git_runner().await.unwrap());
            p["gh"] = json!({"bin":"/bin/sh","args":["-c",fake,"gh"],"env":{"PATH":"/bin:/usr/bin"},"timeoutMs":5000,"maxBytes":10000});
            let data = call(&events, method(kind).unwrap(), p).await.unwrap();
            assert_eq!(
                if kind == "pr_list" {
                    &data[0]["number"]
                } else {
                    &data["number"]
                },
                &json!(number)
            );
        }
    }
}
