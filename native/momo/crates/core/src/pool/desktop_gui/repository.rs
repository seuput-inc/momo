//! Keep command names, checkout roots, process arguments and credentials on the host.
use super::{Fault, R, Value, desktop_launch, json};
use crate::{
    autopilot::checkout,
    git::{project::default_git_runner, read, run::Git},
    server::{Events, Scope},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use momo_base::fs::disk;
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, LazyLock},
    time::Instant,
};
use tokio::sync::{Mutex, OnceCell};

pub(super) fn method(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "get_git_blame" => "git.blame",
        "get_git_changes" => "git.changes",
        "get_git_compare" => "git.compare",
        "get_git_diff" => "git.diff",
        "get_git_fingerprint" => "git.fingerprint",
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
    let reply = desktop_launch::request_with(events.clone(), method, p, None).await?;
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

pub(super) async fn run(events: &Events, method: &'static str, cwd: &str, cmd: &Value) -> R<Value> {
    let runner = default_git_runner().await;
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
    let git = Git::new(runner.clone(), Scope::detached());
    let kind = cmd["type"].as_str().unwrap_or_default();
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
        let report = checkout::archive(&git, primary, tree).await;
        if !force && report?.is_some_and(|r| r["ok"] != true) {
            return Err(Fault::new("worktree_archive_failed", "Archive hook failed"));
        }
        let _lock = checkout::lock(primary).await;
        return call(events,"git.worktreeRemove",json!({"git":runner,"primary":primary,"path":tree,"expect":cleared["expect"],"work":force.then_some(&cmd["approvedWork"])})).await;
    }
    let data = call(events, method, p.clone()).await?;
    if method == "git.staged" {
        if data["staged"] != true {
            return Err(Fault::new("nothing_staged", "Stage changes first"));
        }
        return Ok(json!({"root":p["root"]}));
    }
    Ok(data)
}

pub(super) async fn prepare(events: &Events, cwd: &str, cmd: &Value) -> R<Value> {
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
    checkout::prepare(events, &json!({"primary":primary,"tree":tree})).await
}

struct Pending {
    args: Value,
    result: OnceCell<(Instant, R<Value>)>,
}
type Requests = HashMap<String, Arc<Pending>>;

pub(super) async fn create(
    events: &Events,
    cwd: &str,
    cmd: &Value,
    taken: Vec<String>,
) -> R<Value> {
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

/// Hold admission for this checkout from the last open-folder check
/// through Git's own revalidation and removal, including cancellation.
struct Removal(super::Ctx, std::path::PathBuf);
impl Drop for Removal {
    fn drop(&mut self) {
        self.0.with(|pool| {
            if let Some(d) = &mut pool.desktop {
                d.removing.remove(&self.1);
            }
        });
    }
}

async fn real_folders(mut paths: Vec<String>) -> Vec<String> {
    for path in &mut paths {
        if let Some(real) = disk::real(&*path).await {
            *path = real.to_string_lossy().into_owned();
        }
    }
    paths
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
        return momo_base::disk::restore_id(dir, primary, id.into()).await;
    }
    let home = momo_base::paths::momo_home();
    let root = momo_base::paths::workspaces_root(&home);
    let roots = json!({"workspaces":disk::real(&root).await,"legacy":disk::real(momo_base::paths::legacy_worktrees_root(&home)).await});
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
    let open = || {
        ctx.with(|pool| {
            pool.entries
                .iter()
                .filter(|e| e.device.is_none())
                .filter_map(|e| e.cwd.clone())
                .collect::<Vec<_>>()
        })
    };
    let found = call(
        events,
        "git.orphanCandidates",
        json!({"git":runner,"primary":primary,"roots":roots,"only":only,"open":real_folders(open()).await}),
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
    let processes = call(events, "disk.processFolders", json!({})).await?;
    let folders = processes.as_array().ok_or_else(|| {
        Fault::new(
            "processes_unknown",
            "Cannot check which programs use this checkout",
        )
    })?;
    let in_use = folders
        .iter()
        .filter_map(Value::as_str)
        .any(|s| Path::new(s).starts_with(path));
    if in_use
        || !ctx.with(|p| {
            p.desktop
                .as_mut()
                .is_some_and(|d| d.removing.insert(path.into()))
        })
    {
        return Err(Fault::new("in_use", "This worktree is in use"));
    }
    let _claim = Removal(ctx.clone(), path.into());
    if real_folders(open())
        .await
        .iter()
        .any(|s| Path::new(s).starts_with(path))
    {
        return Err(Fault::new("in_use", "This worktree is in use"));
    }
    let answer=call(events,"git.removeOrphanWorktree",json!({"git":runner,"primary":primary,"path":path,"branch":row["branch"],"keepBranch":false,"savedDir":dir})).await?;
    if answer.is_null() {
        return Err(refused());
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[tokio::test]
    async fn create_once_and_prepare_only_a_linked_checkout() {
        const CHILD: &str = "MOMO_TEST_CHECKOUT_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let home = tempfile::tempdir().unwrap();
            assert!(
                std::process::Command::new(std::env::current_exe().unwrap())
                    .arg("create_once_and_prepare_only_a_linked_checkout")
                    .arg("--nocapture")
                    .env(CHILD, "1")
                    .env("MOMO_TEST_MOMO_HOME", home.path())
                    .status()
                    .unwrap()
                    .success()
            );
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
        run(&events, stage, cwd, &cmd).await.unwrap();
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
        run(&events, method("git_unstage").unwrap(), cwd, &cmd)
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
        run(&events, stage, cwd, &cmd).await.unwrap();
        cmd["repo"] = json!("../");
        assert_eq!(
            run(&events, stage, cwd, &cmd).await.unwrap_err().code,
            "invalid_path"
        );
        assert!(method("git.worktreeRemove").is_none());
        assert!(method("gh.run").is_none());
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
