//! Desktop Autopilot and its workers ask the hosted admission, checkout and seed
//! handlers. A desktop checkout can also name a branch. The
//! workspace root and runner never come from a page command.

use super::steps::step_scope;
use crate::git::{self, run::Git};
use crate::run::Runner;
use crate::server::{Call, Events, Fault, Registry};
use momo_base::paths;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Weak};
use tokio::process::Command;
use tokio::sync::Mutex;

static GIT: LazyLock<Registry> = LazyLock::new(|| {
    let mut registry = Registry::default();
    git::register(&mut registry);
    registry
});

async fn call(events: &Events, method: &str, params: Value) -> Result<Value, Fault> {
    let handler = GIT
        .get(method)
        .ok_or_else(|| Fault::internal("Missing checkout handler"))?;
    let reply = handler(Call {
        events: events.clone(),
        scope: step_scope(),
        params: serde_json::value::to_raw_value(&params).map_err(Fault::internal)?,
        bin: None,
    })
    .await?;
    serde_json::from_str(reply.result.get()).map_err(Fault::internal)
}

fn input(value: &Value) -> Result<&str, Fault> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Fault::invalid_params("Missing checkout input"))
}

async fn runner() -> Result<Runner, Fault> {
    git::project::default_git_runner()
        .await
        .ok_or_else(|| Fault::new("git_missing", "git is not installed or not on PATH"))
}

fn git_input(runner: &Runner) -> Value {
    json!({"bin":runner.bin,"env":runner.env,"args":runner.args,"timeoutMs":runner.timeout_ms,"maxBytes":runner.max_bytes})
}

// Different repositories proceed independently. Admission precedes the lock so
// a wait for disk space cannot prevent another holder releasing its checkout.
pub async fn lock(primary: &str) -> tokio::sync::OwnedMutexGuard<()> {
    type Locks = HashMap<String, Weak<Mutex<()>>>;
    static LOCKS: LazyLock<Mutex<Locks>> = LazyLock::new(Mutex::default);
    let lock = {
        let mut locks = LOCKS.lock().await;
        locks.retain(|_, entry| entry.strong_count() > 0);
        if let Some(lock) = locks.get(primary).and_then(Weak::upgrade) {
            lock
        } else {
            let lock = Arc::new(Mutex::new(()));
            locks.insert(primary.into(), Arc::downgrade(&lock));
            lock
        }
    };
    lock.lock_owned().await
}

// worktreeAdd consumes a permit on its first poll. A cancelled wait for the
// repository lock also has to return its permit. worktreeRelease is synchronous
// at receipt (server::at_once) and does nothing once worktreeAdd took it.
struct Reservation<'a> {
    events: &'a Events,
    id: String,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let release = GIT.get("git.worktreeRelease").expect("checkout release");
        drop(release(Call {
            events: self.events.clone(),
            scope: step_scope(),
            params: serde_json::value::to_raw_value(&json!({"id":self.id})).expect("string id"),
            bin: None,
        }));
    }
}

pub async fn branch_status(command: &Value) -> Result<Value, Fault> {
    let root = command["root"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Fault::new("invalid_root", "Invalid root."))?;
    let reference = |field: &str, label: &str| {
        command[field]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && !s.starts_with('-')
                    && !s.contains("..")
                    && !s.chars().any(crate::fs::order::is_js_space)
            })
            .ok_or_else(|| Fault::new("invalid_ref", format!("Invalid {label}.")))
    };
    let base = reference("base", "base branch")?;
    let branch = reference("branch", "branch")?;
    let git = Git::new(runner().await?, step_scope());
    let counts = git::triggers::branch_status(&git, root, base, branch).await?;
    serde_json::to_value(counts).map_err(Fault::internal)
}

// src/shared/worktree-branch.ts checks the same prefix in the page. An agent's
// explicit slashless branch has the empty prefix and keeps its exact spelling.
fn prefix(value: &Value) -> Result<&str, Fault> {
    let raw = value
        .as_str()
        .ok_or_else(|| Fault::new("invalid_name", "Missing worktree prefix"))?;
    let s = crate::fs::order::js_trim(raw);
    if raw.is_empty()
        || (s.len() <= 40
            && s.ends_with(['/', '-', '_'])
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c))
            && !s.split('/').any(|part| part.ends_with(".lock"))
            && git::parse::valid_ref_name(&format!("{s}name")))
    {
        Ok(s)
    } else {
        Err(Fault::new(
            "invalid_name",
            format!(r#"Invalid worktree branch prefix "{raw}"."#),
        ))
    }
}

pub async fn create(events: &Events, command: &Value, taken: Vec<String>) -> Result<Value, Fault> {
    let cwd = input(&command["baseCwd"])?;
    let name = input(&command["name"])?;
    let (prefix, base, source) = match command["type"].as_str() {
        Some("worktree_create")
            if command["baseRef"] == "HEAD" && command["branchPrefix"] == "autopilot/" =>
        {
            ("autopilot/", Some("HEAD"), command["branch"].clone())
        }
        Some("worker") => {
            let prefix = prefix(&command["branchPrefix"])?;
            let source = if prefix.is_empty() {
                json!({"mode":"new", "name":name})
            } else {
                Value::Null
            };
            (prefix, command["baseRef"].as_str(), source)
        }
        _ => return Err(Fault::invalid_params("Unexpected checkout request")),
    };
    add(
        events,
        Checkout {
            cwd,
            name,
            prefix,
            base,
            source,
            taken,
            wait_id: None,
            sparse: None,
            preparation: if command["type"] == "worker" {
                Preparation::Worker
            } else {
                Preparation::Inline
            },
        },
    )
    .await
}

#[derive(PartialEq)]
enum Preparation {
    Separate,
    Inline,
    /// Seed under the checkout lease. The worker tab owns its setup hook.
    Worker,
}

struct Checkout<'a> {
    cwd: &'a str,
    name: &'a str,
    prefix: &'a str,
    base: Option<&'a str>,
    source: Value,
    taken: Vec<String>,
    wait_id: Option<&'a str>,
    sparse: Option<&'a str>,
    preparation: Preparation,
}

/// Desktop requests use the same admission, repository lock and hook supervisor as workers.
pub async fn create_page(
    events: &Events,
    command: &Value,
    taken: Vec<String>,
) -> Result<Value, Fault> {
    let cwd = input(&command["baseCwd"])?;
    let name = command["name"].as_str().unwrap_or_default();
    let prefix = match command.get("branchPrefix") {
        Some(v) => prefix(v)?,
        None => "momo/",
    };
    let base = match command.get("baseRef") {
        Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => Some("HEAD"),
    };
    let source = if prefix.is_empty() && command["branch"].is_null() {
        json!({"mode":"new","name":name})
    } else {
        command["branch"].clone()
    };
    let sparse = command["sparse"].as_str().filter(|s| !s.is_empty());
    add(
        events,
        Checkout {
            cwd,
            name,
            prefix,
            base,
            source,
            taken,
            wait_id: command["requestId"].as_str(),
            sparse,
            preparation: if command["prepare"] == false {
                Preparation::Separate
            } else {
                Preparation::Inline
            },
        },
    )
    .await
}

async fn add(events: &Events, checkout: Checkout<'_>) -> Result<Value, Fault> {
    let Checkout {
        cwd,
        name,
        prefix,
        base,
        source,
        taken,
        wait_id,
        sparse,
        preparation,
    } = checkout;
    let slug = git::parse::worktree_name(name, prefix.is_empty())?;
    let runner = runner().await?;
    let git = Git::new(runner.clone(), step_scope());
    let plan = git::worktree::plan(&git, cwd, cwd.to_owned(), base).await?;
    let plan = serde_json::to_value(plan).map_err(Fault::internal)?;
    let primary = input(&plan["primary"])?;
    let id = momo_base::snowflake::next();
    let params = json!({"id":id,"waitId":wait_id,"git":git_input(&runner),"primary":primary,"baseCwd":cwd,
        "root":paths::workspaces_root(&paths::momo_home()),"slug":slug,"branchPrefix":prefix,
        "source":source,"startPoint":plan["startPoint"],"taken":taken,
        "sparse":sparse,"seedBudgetMs":(preparation != Preparation::Separate).then_some(runner.timeout_ms),"addTimeoutMs":300_000});
    call(events, "git.worktreeAdmit", params).await?;
    let mut made = {
        let lease = Reservation { events, id };
        let _guard = lock(primary).await;
        call(events, "git.worktreeAdd", json!({"id":lease.id})).await?
    };
    made["baseCwd"] = plan["mainCheckout"].clone();
    if let Some(fetch) = plan.get("base") {
        made["base"] = fetch.clone();
    }
    if preparation == Preparation::Separate {
        return Ok(made);
    }
    let tree = input(&made["path"])?;
    if preparation == Preparation::Worker {
        if git::seed::find_hook(primary, tree, SCRIPT).is_some() {
            made["setupPending"] = true.into();
        }
        return Ok(made);
    }
    // A setup failure is a report attached to the newly-created checkout.
    // Returning an error instead would lose its identity and prevent rollback.
    match setup(&git, primary, tree, false).await {
        Ok(Some(report)) => made["setup"] = report,
        Ok(None) => {}
        Err(e) => {
            made["setup"] =
                json!({"ok":false,"timedOut":false,"script":SCRIPT,"outputTail":e.message})
        }
    }
    Ok(made)
}

pub async fn prepare(events: &Events, args: &Value) -> Result<Value, Fault> {
    let primary = input(&args["primary"])?;
    let tree = input(&args["tree"])?;
    let runner = runner().await?;
    let params = json!({"git":git_input(&runner),"primary":primary,"target":tree,"budgetMs":runner.timeout_ms,"admit":true,"waitId":args["requestId"]});
    let seed = call(events, "git.worktreeSeed", params).await?;
    let setup = setup(&Git::new(runner, step_scope()), primary, tree, false).await?;
    Ok(json!({"seed":seed,"setup":setup}))
}

const SCRIPT: &str = if cfg!(windows) {
    ".momo/worktree-setup.cmd"
} else {
    ".momo/worktree-setup"
};

/// Workers run the same supervised hook as an inline create. The checkout has
/// already been seeded. A relaunch retries only an unfinished setup.
pub async fn worker_setup(primary: &str, tree: &str) -> Result<Option<Value>, Fault> {
    setup(
        &Git::new(runner().await?, step_scope()),
        primary,
        tree,
        true,
    )
    .await
}

/// Reuse the fixed-kind supervisor. It owns the deadline, process tree, script
/// resolution and log file. Its one-byte flag precedes at most 4096 UTF-16 units.
async fn setup(git: &Git, primary: &str, tree: &str, worker: bool) -> Result<Option<Value>, Fault> {
    hook_report(
        git,
        primary,
        tree,
        SCRIPT,
        if worker { "worker-setup" } else { "setup" },
        "momo-worktree-setup.log",
    )
    .await
}

pub async fn archive(git: &Git, primary: &str, tree: &str) -> Result<Option<Value>, Fault> {
    let script = if cfg!(windows) {
        ".momo/worktree-archive.cmd"
    } else {
        ".momo/worktree-archive"
    };
    hook_report(
        git,
        primary,
        tree,
        script,
        "archive",
        "momo-worktree-archive.log",
    )
    .await
}

pub async fn merge_hook(
    git: &Git,
    primary: &str,
    tree: &str,
    post: bool,
) -> Result<Option<Value>, Fault> {
    let kind = if post { "post-merge" } else { "pre-merge" };
    let suffix = if cfg!(windows) { ".cmd" } else { "" };
    hook_report(
        git,
        primary,
        tree,
        &format!(".momo/worktree-{kind}{suffix}"),
        kind,
        &format!("momo-worktree-{kind}.log"),
    )
    .await
}

async fn hook_report(
    git: &Git,
    primary: &str,
    tree: &str,
    relative: &str,
    kind: &str,
    log_name: &str,
) -> Result<Option<Value>, Fault> {
    let Some(hook) = git::seed::hook(git, primary, tree, relative, log_name).await? else {
        return Ok(None);
    };
    let hook = serde_json::to_value(hook).map_err(Fault::internal)?;
    let log = Path::new(input(&hook["logPath"])?);
    let script = Path::new(input(&hook["script"])?);
    let start = momo_base::clock::wall_ms();
    let spec = json!({"worktreeHook":{"kind":kind,"primary":primary,"worktree":tree,
        "fromPrimary":script==Path::new(primary).join(relative),"logDir":log.parent(),"deadlineMs":start+120_000}});
    let binary = std::env::current_exe().map_err(Fault::io)?;
    let cli = binary.with_file_name(if cfg!(windows) { "momo.exe" } else { "momo" });
    let mut supervisor = Command::new(binary);
    supervisor
        .arg("--supervise")
        .current_dir(if kind == "post-merge" { primary } else { tree })
        .env_clear()
        .envs(crate::run::spawn_env_base().await)
        .env("MOMO_SETUP_SPEC", spec.to_string())
        .env("MOMO_SETUP_CLI", cli)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    supervisor.creation_flags(0x0800_0000);
    let scope = step_scope();
    if scope.cancelled() {
        return Err(Fault::cancelled());
    }
    let mut child = supervisor.spawn().map_err(Fault::io)?;
    // The step may be aborted while the supervisor is still ending its process tree.
    // Its waiter owns a scope clone until exit. Keeping stdin here also lets a dropped
    // setup future tell the supervisor to stop, even outside a cancellable step.
    let keepalive = child.stdin.take();
    let mut waiter = tokio::spawn({
        let held = scope.clone();
        async move {
            let output = child.wait_with_output().await;
            drop(held);
            output
        }
    });
    let result = tokio::select! {
        result = &mut waiter => result,
        () = scope.on_cancel() => {
            drop(keepalive);
            waiter.await
        }
    }
    .map_err(Fault::internal)?
    .map_err(Fault::io)?;
    let packet = result.stdout;
    let valid = packet.len() <= 8193 && packet.len() % 2 == 1 && packet[0] <= 1;
    let timed = valid && packet[0] == 1;
    let code = result
        .status
        .code()
        .filter(|code| valid && !timed && (*code != 130 || kind == "worker-setup"));
    let output = if valid {
        let words = packet[1..]
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect::<Vec<_>>();
        String::from_utf16_lossy(&words)
    } else {
        String::from_utf8_lossy(&result.stderr).into_owned()
    };
    Ok(Some(
        json!({"ok":code==Some(0),"exitCode":code,"timedOut":timed,"script":relative,"logPath":log,
        "durationMs":momo_base::clock::wall_ms().saturating_sub(start),"outputTail":output}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reject_bad_comparisons_before_starting_git() {
        for branch in ["", "--output=x", "main..work", "a b"] {
            let error = branch_status(&json!({"root":"/work","base":"main","branch":branch}))
                .await
                .unwrap_err();
            assert_eq!(error.code, "invalid_ref");
        }
        assert_eq!(
            branch_status(&json!({})).await.unwrap_err().code,
            "invalid_root"
        );
    }

    #[test]
    fn worker_prefixes_match_the_page_and_keep_bare_names() {
        for raw in ["", "momo/agent/", "feat-", "team/alice/", "v1.2/", " wip_ "] {
            assert_eq!(prefix(&json!(raw)).unwrap(), raw.trim());
        }
        for raw in [
            "main", "/alice/", "-alice/", "a//b/", "a/../b/", ".hidden/", "x.lock/", "a:b/",
        ] {
            assert_eq!(prefix(&json!(raw)).unwrap_err().code, "invalid_name");
        }
    }
}
