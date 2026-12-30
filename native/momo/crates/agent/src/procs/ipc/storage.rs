//! One storage reading per profile and host connection. Keep the last successful snapshot
//! while a new measurement runs. Only the host can supply worktree and session paths.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use momo_base::disk::{care_port, cleanup, history_usage, rules, space};
use momo_base::git::{project::default_git_runner, run::Git};
use momo_services::logs::runtime;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use super::super::workspaces::{Params, WorkspaceMeta};
use crate::ipc::IpcContext;
use crate::ports::Port;
use crate::relock::Relock;
use crate::server::{Fault, Registry, Reply, Scope, on_pool};

const SCAN_TIMEOUT: Duration = Duration::from_secs(3600);

type Host = Port<Value>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Targets {
    worktrees: Vec<space::Target>,
    history: Option<history_usage::Params>,
    log_context: Option<runtime::Context>,
}

#[derive(Default)]
struct Reading {
    snapshot: Option<Arc<space::Snapshot>>,
    scanning: bool,
    error: Option<String>,
}

struct Storage {
    owner: Weak<Host>,
    profile: PathBuf,
    reading: OnceCell<Mutex<Reading>>,
    catalog: tokio::sync::Mutex<Option<(Instant, Vec<WorkspaceMeta>)>>,
}

static STORAGE: Mutex<Option<Arc<Storage>>> = Mutex::new(None);

fn storage(host: &Arc<Host>, dir: &Path) -> Arc<Storage> {
    let owner = Arc::downgrade(host);
    let mut current = STORAGE.relock();
    if let Some(existing) = current.as_ref()
        && existing.profile == dir
        && existing.owner.ptr_eq(&owner)
    {
        return existing.clone();
    }
    let next = Arc::new(Storage {
        owner,
        profile: dir.into(),
        reading: OnceCell::new(),
        catalog: tokio::sync::Mutex::new(None),
    });
    *current = Some(next.clone());
    next
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CleanupRuntime {
    file: PathBuf,
    running: bool,
    next_run_at: Option<u64>,
    automatic: bool,
    known_projects: Vec<Value>,
}

/// The sidebar may list several subfolders of the same project. Use the same
/// primary checkout as the rules, and share the sidebar's Git lookup cache.
async fn known_projects(profile: &Path) -> Result<Vec<Value>, Fault> {
    let prefs = profile.join("prefs.json");
    let (sidebar, list) = on_pool(
        move || -> Result<_, Fault> {
            let file = prefs.to_string_lossy();
            Ok((
                crate::prefs::get(&file, crate::prefs::sidebar::KEY)?.unwrap_or_default(),
                crate::prefs::get(&file, "sidebarProjects")?.unwrap_or_default(),
            ))
        },
        "Cleanup projects read failed",
    )
    .await??;
    let folders: Vec<_> = list["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|project| project["path"].as_str())
        .filter(|path| Path::new(path).is_absolute())
        .map(str::to_owned)
        .collect();
    let origins = momo_base::git::project::project_origins(folders.clone()).await;
    let mut seen = HashSet::new();
    Ok(folders
        .iter()
        .filter_map(|folder| {
            let path = origins.get(folder)?["root"].as_str()?;
            if !seen.insert(path) {
                return None;
            }
            let name = sidebar["groupAliases"][folder.as_str()]
                .as_str()
                .or_else(|| Path::new(folder).file_name()?.to_str())
                .unwrap_or(folder);
            Some(json!({"path":path,"name":name}))
        })
        .collect())
}

// The journal is append-only and can contain rows from newer versions. Bound the
// 15-second settings response and expose only known fields, never the raw journal.
const RECENT_REMOVALS: usize = 50;

fn recent_removals(rows: &[Value]) -> (Vec<Value>, bool) {
    let mut recent = rows.iter().enumerate().rev().filter_map(|(index, row)| {
        let mut fields = serde_json::Map::new();
        for (key, value) in row.as_object()? {
            let valid = match key.as_str() {
                "repo" | "path" | "branch" | "commit" | "source" | "trigger" | "reason" => {
                    value.as_str().is_some_and(|s| !s.trim().is_empty())
                }
                "at" => value
                    .as_u64()
                    .is_some_and(|ms| (1..=8_640_000_000_000_000).contains(&ms)),
                "folderRemoved" | "branchRemoved" => value.is_boolean(),
                _ => false,
            };
            if valid {
                fields.insert(key.clone(), value.clone());
            }
        }
        if fields.is_empty() {
            return None;
        }
        fields.insert("index".into(), json!(index));
        Some(Value::Object(fields))
    });
    let rows = recent.by_ref().take(RECENT_REMOVALS).collect();
    (rows, recent.next().is_some())
}

async fn cleanup_report(runtime: CleanupRuntime) -> Result<Value, Fault> {
    on_pool(
        move || {
            let state = rules::read_state(&runtime.file, crate::clock::now_ms())?;
            let (removals, more_removals) = recent_removals(&state.removals);
            let next = runtime
                .next_run_at
                .filter(|_| state.rules.any_on() && runtime.automatic);
            let pending = state
                .runs
                .iter()
                .find(|run| run.preview && run.error.is_none() && !state.may_remove());
            Ok(json!({
                "rules": state.rules,
                "projects": state.projects,
                "runs": state.runs,
                "removals": removals,
                "moreRemovals": more_removals,
                "running": runtime.running,
                "nextRunAt": next,
                "automatic": runtime.automatic,
                "previewPending": pending,
                "upgradeAt": state.upgrade_at,
                "knownProjects": runtime.known_projects,
                "previewSeen": state.may_remove()
            }))
        },
        "Cleanup report failed",
    )
    .await?
}

pub(super) async fn auto_cleanup(ctx: IpcContext) -> Result<Value, Fault> {
    let profile = ctx
        .user_data
        .as_deref()
        .ok_or_else(|| Fault::invalid_params("Missing workspace profile"))?;
    let local = rules::local(profile)?;
    let facts = if let Some(local) = &local {
        if !ctx.caller.is_desktop_origin() {
            return Ok(Value::Null);
        }
        let (running, next_run_at, automatic) = local.status();
        CleanupRuntime {
            file: profile.join("disk-care/cleanup.json"),
            running,
            next_run_at,
            automatic,
            known_projects: known_projects(profile).await?,
        }
    } else if let Some(hosted) = care_port()?
        .ask::<Option<CleanupRuntime>, _>("cleanupRuntime", &())
        .await?
    {
        hosted
    } else {
        return Ok(Value::Null);
    };
    match cleanup_report(facts).await {
        Ok(report) => Ok(report),
        Err(error) => {
            if let Some(local) = local {
                local.report_error(&error);
            } else if let Some(dir) = ctx.user_data
                && let Ok(ledger) = super::ledger::read(Some(&dir))
            {
                log(
                    &dir,
                    ledger.log_context,
                    "auto-cleanup report failed",
                    json!({"error": error.message}),
                )
                .await;
            }
            Ok(Value::Null)
        }
    }
}

pub(super) fn register(registry: &mut Registry) {
    momo_base::handle!(registry, "disk.cleanupReport", |call| async move {
        Reply::json(&cleanup_report(call.params()?).await?)
    });
    // Run inside the live repository lock and removal claim. Re-read the
    // catalog and the open editors rather than trusting the pre-claim scan.
    momo_base::handle!(registry, "procs.removalBlockers", |call| async move {
        let action: Value = call.params()?;
        let host = care_port()?;
        let (_, candidate) = candidate(&host, &action, &call.scope).await?;
        Reply::json(&super::removal::recheck(candidate.as_ref(), &action))
    });
    // The automatic cleanup runner annotates removals with the last measurement a window saw.
    momo_base::handle!(registry, "procs.measuredSizes", |call| async move {
        #[derive(Deserialize)]
        struct Profile {
            profile: PathBuf,
        }
        let Profile { profile } = call.params()?;
        let kept = STORAGE
            .relock()
            .as_ref()
            .filter(|s| s.profile == profile)
            .and_then(|s| s.snapshot());
        let sizes: Vec<_> = kept
            .iter()
            .flat_map(|snapshot| &snapshot.analysis.worktrees)
            .map(|row| (&row.target.path, row.size_bytes))
            .collect();
        Reply::json(&sizes)
    });
}

impl Storage {
    fn file(&self) -> PathBuf {
        self.profile.join("disk-care/space.json")
    }

    fn snapshot(&self) -> Option<Arc<space::Snapshot>> {
        self.reading.get()?.relock().snapshot.clone()
    }

    async fn state(self: Arc<Self>, host: Arc<Host>, scan: bool) -> Value {
        let reading = self
            .reading
            .get_or_init(|| async {
                let snapshot = space::kept_snapshot(self.file())
                    .await
                    .ok()
                    .flatten()
                    .map(Arc::new);
                Mutex::new(Reading {
                    snapshot,
                    ..Default::default()
                })
            })
            .await;
        let (snapshot, scanning, error) = {
            let mut reading = reading.relock();
            if scan && !reading.scanning {
                reading.scanning = true;
                reading.error = None;
                tokio::spawn(self.clone().measure(host));
            }
            (
                reading.snapshot.clone(),
                reading.scanning,
                reading.error.clone(),
            )
        };
        let mut response = json!({"snapshot":snapshot.as_deref(), "scanning":scanning});
        if let Some(error) = error {
            response["error"] = json!(error);
        }
        response
    }

    async fn measure(self: Arc<Self>, host: Arc<Host>) {
        let started = Instant::now();
        let scope = Scope::detached();
        let mut context = None;
        let scan = async {
            let targets: Targets = host.ask("targets", &()).await?;
            context = targets.log_context;
            space::measure_and_keep(
                targets.worktrees,
                space::Limits::default(),
                targets.history,
                Some(self.file()),
                &scope,
            )
            .await
        };
        let result = tokio::select! {
            _ = host.until_closed() => {scope.cancel(); return;}
            result = tokio::time::timeout(SCAN_TIMEOUT, scan) => result.unwrap_or_else(|_| {
                scope.cancel();
                Err(Fault::new("timeout", "Disk measurement timed out"))
            }),
        };
        let reading = self
            .reading
            .get()
            .expect("reading initialized before measurement");
        let (message, details) = {
            let mut reading = reading.relock();
            reading.scanning = false;
            match result {
                Ok(snapshot) => {
                    let details = json!({"ms":started.elapsed().as_millis(), "scanMs":snapshot.analysis.ms,
                        "historyMs":snapshot.history.as_ref().map_or(0,|h|h.ms),
                        "worktrees":snapshot.analysis.worktree_count,
                        "unavailable":snapshot.analysis.unavailable_worktree_count,
                        "bytes":snapshot.analysis.total_bytes});
                    reading.snapshot = Some(Arc::new(snapshot));
                    ("space", details)
                }
                Err(error) => {
                    reading.error = Some(error.message.clone());
                    ("space failed", json!({"error":error.message}))
                }
            }
        };
        log(&self.profile, context, message, details).await;
    }

    /// Discovery runs git. Share it across windows and neighboring CPU samples (30 seconds).
    async fn workspaces(&self, host: &Host, projects: &[Value]) -> Vec<WorkspaceMeta> {
        let mut catalog = self.catalog.lock().await;
        let now = Instant::now();
        if catalog
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(30))
        {
            let worktrees = host
                .ask::<Targets, _>("targets", &())
                .await
                .map(|t| t.worktrees)
                .unwrap_or_default();
            *catalog = Some((now, worktrees.iter().map(workspace).collect()));
        }
        let mut workspaces = Vec::new();
        let mut seen = HashSet::new();
        for row in catalog
            .iter()
            .flat_map(|(_, rows)| rows)
            .cloned()
            .chain(self.snapshot().iter().flat_map(|s| {
                s.analysis
                    .worktrees
                    .iter()
                    .map(|row| workspace(&row.target))
            }))
            .chain(
                projects
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|path| WorkspaceMeta {
                        path: path.to_owned(),
                        name: None,
                        repo: None,
                        repo_name: None,
                    }),
            )
        {
            if seen.insert(row.path.clone()) {
                workspaces.push(row);
            }
        }
        workspaces
    }
}

fn workspace(target: &space::Target) -> WorkspaceMeta {
    WorkspaceMeta {
        path: target.path.clone(),
        name: target.name.clone(),
        repo: target.repo.clone(),
        repo_name: target.repo_name.clone(),
    }
}

pub async fn workspace_facts(ctx: IpcContext) -> Result<Params, Fault> {
    let mut facts = super::ledger::snapshot(ctx.user_data.as_deref())
        .map(|s| s.as_ref().clone())
        .unwrap_or_else(|_| json!({}));
    if let Ok(host) = care_port()
        && let Some(projects) = facts["projects"].as_array()
    {
        let dir = ctx
            .user_data
            .as_deref()
            .or_else(|| facts["profile"].as_str().map(Path::new))
            .ok_or_else(|| Fault::invalid_params("Missing workspace profile"))?;
        let workspaces = storage(&host, dir).workspaces(&host, projects).await;
        facts["workspaces"] = json!(workspaces);
    }
    serde_json::from_value(facts).map_err(Fault::invalid_params)
}

pub(super) async fn read(ctx: IpcContext, scan: bool) -> Result<Value, Fault> {
    let Some(profile) = ctx.user_data else {
        return Ok(json!({"snapshot":null,"scanning":false}));
    };
    let host = care_port()?;
    Ok(storage(&host, &profile).state(host, scan).await)
}

async fn scan_workspaces(
    host: &Host,
    view: &Value,
    path: Option<&str>,
    scope: &Scope,
    log_context: &mut Option<runtime::Context>,
) -> Result<(Git, cleanup::Scan), Fault> {
    let targets: Targets = host.ask("targets", &()).await?;
    *log_context = targets.log_context;
    let mut context: cleanup::Context = host.ask("cleanupContext", &()).await?;
    let strings = |key: &str| {
        view[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    };
    context.visible = strings("visible");
    context.dirty_editors = strings("dirtyEditors");
    context.keep_ignored = view["keepIgnored"] != false;
    let worktrees = targets
        .worktrees
        .into_iter()
        .filter(|t| path.is_none_or(|p| p == t.path))
        .map(|t| cleanup::Target {
            path: t.path,
            repo: t.repo,
            repo_name: t.repo_name,
            branch: t.branch,
            main: t.main,
        })
        .collect();
    let runner = default_git_runner()
        .await
        .ok_or_else(|| Fault::new("git_unavailable", "Git is unavailable"))?;
    let git = Git::new(runner, scope.clone());
    let scan = cleanup::scan(&git, worktrees, &context, scope).await?;
    Ok((git, scan))
}

async fn candidate(
    host: &Host,
    action: &Value,
    scope: &Scope,
) -> Result<(Git, Option<cleanup::Candidate>), Fault> {
    let path = action["path"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Fault::invalid_params("Missing workspace path"))?;
    let view = json!({"visible":action["visible"],"dirtyEditors":action["dirtyEditors"]});
    let (git, scan) = scan_workspaces(host, &view, Some(path), scope, &mut None).await?;
    Ok((git, scan.candidates.into_iter().next()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Claim {
    Removed {
        path: String,
        branch: Option<String>,
        branch_deleted: bool,
    },
    Kept {
        blockers: Vec<cleanup::Blocker>,
        reason: String,
    },
}

pub(super) async fn remove(action: Value) -> Result<Value, Fault> {
    let host = care_port()?;
    let scope = Scope::detached();
    let (git, candidate) = candidate(&host, &action, &scope).await?;
    let plan = super::removal::plan(&git, candidate.as_ref(), &action).await?;
    if plan["kind"] != "claim" {
        return Ok(plan);
    }
    // Only the host's DiskCare can hold the same repo lock and removal
    // claim as other worktree operations. Never forward arbitrary page fields.
    let approved: Vec<cleanup::Blocker> = action["approved"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| cleanup::Blocker::deserialize(v).ok())
        .collect();
    let view = json!({"path":action["path"],"visible":action["visible"],"dirtyEditors":action["dirtyEditors"],"approved":approved});
    let claim: Claim = host
        .ask("claim", &json!({"request":plan["request"],"view":view}))
        .await?;
    Ok(match claim {
        Claim::Removed {
            path,
            branch,
            branch_deleted,
        } => {
            json!({"kind":"removed", "path":path, "branch":branch, "branchDeleted":branch_deleted})
        }
        Claim::Kept { blockers, reason } => {
            json!({"kind":"kept", "path":action["path"], "blockers":blockers, "reason":reason})
        }
    })
}

pub(super) async fn change_cleanup(ctx: IpcContext, action: Value) -> Result<Value, Fault> {
    if !ctx.caller.is_desktop_origin() || !action["device"].is_null() {
        return Err(Fault::invalid_params(
            "Automatic cleanup is set on the computer itself.",
        ));
    }
    let Some(dir) = ctx.user_data.as_ref() else {
        return Err(Fault::invalid_params("Missing workspace profile"));
    };
    let file = dir.join("disk-care/cleanup.json");
    let local = rules::local(dir)?;
    let host = if local.is_none() {
        let host = care_port()?;
        let runtime = host
            .ask::<Option<CleanupRuntime>, _>("cleanupRuntime", &())
            .await?
            .ok_or_else(|| {
                Fault::new("unavailable", "Automatic cleanup is not on this computer.")
            })?;
        if runtime.file != file {
            return Err(Fault::invalid_params("Wrong cleanup profile"));
        }
        Some(host)
    } else {
        None
    };
    let run = action["kind"] == "cleanupRunNow";
    if !run {
        let (settings, seen) = on_pool(
            move || {
                match action["kind"].as_str() {
                    Some("cleanupRules") => {
                        rules::set_policy(&file, Some(&action["rules"]), None)?;
                    }
                    Some("cleanupProject") => {
                        let repo = action["repo"]
                            .as_str()
                            .ok_or_else(|| Fault::invalid_params("Missing project"))?;
                        rules::set_policy(&file, None, Some((repo, &action["policy"])))?;
                    }
                    Some("cleanupPreviewSeen") => {
                        let run = action["run"]
                            .as_str()
                            .ok_or_else(|| Fault::invalid_params("Missing preview"))?;
                        let state = rules::preview_seen(&file, run)?;
                        return Ok((false, state.preview_seen.filter(|s| s == run)));
                    }
                    _ => return Err(Fault::invalid_params("Unknown cleanup action")),
                }
                Ok((true, None))
            },
            "Cleanup policy change failed",
        )
        .await??;
        if settings {
            if let Some(local) = &local {
                local.settings_changed();
            } else if let Some(host) = host {
                host.tell("settingsChanged", &());
            }
        }
        if let Some(run) = seen {
            if let Some(local) = local {
                local.preview_seen(&run);
            } else if let Ok(ledger) = super::ledger::read(Some(dir)) {
                log(
                    dir,
                    ledger.log_context,
                    "auto-cleanup preview seen",
                    json!({"run":run}),
                )
                .await;
            }
        }
    } else if let Some(local) = local {
        local.run_now().await?;
    } else if let Some(host) = host {
        host.ask::<Value, _>("cleanupNow", &()).await?;
    }
    let report = auto_cleanup(ctx).await?;
    Ok(json!({"kind":"autoCleanup","report":report}))
}

pub(super) async fn cleanup(ctx: IpcContext, view: Value) -> Value {
    let mut log_context = None;
    let scope = Scope::detached();
    let scan = async {
        let host = care_port()?;
        scan_workspaces(&host, &view, None, &scope, &mut log_context)
            .await
            .map(|(_, scan)| scan)
    };
    let result = tokio::time::timeout(SCAN_TIMEOUT, scan)
        .await
        .unwrap_or_else(|_| {
            scope.cancel();
            Err(Fault::new("timeout", "Cleanup scan timed out"))
        });
    match result {
        Ok(scan) => json!(scan),
        Err(error) => {
            if let Some(dir) = ctx.user_data {
                log(
                    &dir,
                    log_context,
                    "cleanup scan failed",
                    json!({"error": error.message}),
                )
                .await;
            }
            Value::Null
        }
    }
}

pub(super) async fn log(
    dir: &Path,
    context: Option<runtime::Context>,
    message: &'static str,
    mut details: Value,
) {
    let Some(context) = context else {
        return;
    };
    let file = dir.join("logs/gui-runtime.jsonl");
    details["level"] = json!("info");
    let line = json!({"source":"disk-care","message":message,"details":details});
    let _ = on_pool(
        move || runtime::append(&file, &line, &context),
        "Resource log write failed",
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::ipc::{ipc_resources_act, ipc_resources_read};

    #[tokio::test]
    async fn native_cleanup_settings_are_local_and_use_the_live_profile() {
        let _guard = crate::TEST_LOCK.lock().await;
        let profile = tempfile::tempdir().unwrap();
        let here = profile.path();
        let ctx = |page| {
            let mut ctx = crate::test_ipc_context(Some(1), page);
            ctx.user_data = Some(here.to_owned());
            ctx
        };
        let read = || ipc_resources_read(ctx(None), vec![json!({"autoCleanup":true})]);
        let root = momo_base::fs::disk::spelled(&here.canonicalize().unwrap());
        let repo = Path::new(&root).join("repo");
        let sub = repo.join("src");
        momo_base::git::repo_at(&repo);
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(
            here.join("prefs.json"),
            json!({
                "sidebarProjects":{"projects":[{"path":sub},{"path":repo},{"path":here.join("missing")}]},
                "sidebar":{"groupAliases":{(sub.to_str().unwrap()):"Alias"}}
            })
            .to_string(),
        )
        .unwrap();
        rules::bind_desktop(|_, _, _, _, _| Box::pin(async { Ok(Vec::new()) }));
        momo_base::disk::open_desktop(here, false, false, |_| {}).unwrap();
        let before = read().await.unwrap().unwrap();
        assert_eq!(
            before["rules"]["inactive"],
            json!({"enabled":false,"afterDays":30})
        );
        assert_eq!(before["previewSeen"], false);
        assert_eq!(before["removals"], json!([]));
        assert_eq!(before["moreRemovals"], false);
        assert_eq!(before["automatic"], false);
        assert_eq!(before["nextRunAt"], Value::Null);
        assert_eq!(
            before["knownProjects"],
            json!([{"path":repo,"name":"Alias"}])
        );
        assert_eq!(
            ipc_resources_read(ctx(Some("phone")), vec![json!({"autoCleanup":true})])
                .await
                .unwrap()
                .unwrap(),
            Value::Null
        );
        let change = json!({"kind":"cleanupProject","repo":"/repo","policy":{"mode":"off"}});
        let act = |ctx, command| ipc_resources_act(ctx, vec![command]);
        let refused = act(ctx(Some("phone")), change.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(refused["kind"], "failed");
        assert_eq!(read().await.unwrap().unwrap(), before);
        let mut wrong = ctx(None);
        wrong.user_data = Some(here.join("other"));
        assert_eq!(
            act(wrong, change.clone()).await.unwrap().unwrap()["kind"],
            "failed"
        );
        assert!(!here.join("other").exists());
        let changed = act(ctx(None), change).await.unwrap().unwrap();
        assert_eq!(changed["kind"], "autoCleanup");
        assert_eq!(changed["report"]["projects"]["/repo"]["mode"], "off");
        let seen = json!({"kind":"cleanupPreviewSeen","run":"not-a-preview"});
        assert_eq!(
            act(ctx(None), seen).await.unwrap().unwrap()["report"]["previewSeen"],
            false
        );
        assert_eq!(read().await.unwrap().unwrap(), changed["report"]);
        let run = || act(ctx(None), json!({"kind":"cleanupRunNow"}));
        let mut off = before["rules"].clone();
        for key in [
            "merged",
            "unchanged",
            "automationRuns",
            "orchestrationWorkers",
        ] {
            off[key]["enabled"] = json!(false);
        }
        let set = |rules: &Value| act(ctx(None), json!({"kind":"cleanupRules","rules":rules}));
        assert_eq!(set(&off).await.unwrap().unwrap()["report"]["rules"], off);
        assert_eq!(run().await.unwrap().unwrap()["report"]["runs"], json!([]));
        assert_eq!(
            set(&before["rules"]).await.unwrap().unwrap()["report"]["rules"],
            before["rules"]
        );
        let preview = run().await.unwrap().unwrap();
        let pending = &preview["report"]["previewPending"];
        assert_eq!(pending["trigger"], "run-now");
        assert_eq!(pending["preview"], true);
        let seen = json!({"kind":"cleanupPreviewSeen","run":pending["id"]});
        assert_eq!(
            act(ctx(None), seen).await.unwrap().unwrap()["report"]["previewSeen"],
            true
        );
        assert_eq!(
            run().await.unwrap().unwrap()["report"]["runs"][0]["preview"],
            false
        );
        let file = here.join("disk-care/cleanup.json");
        let mut state: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let mut rows: Vec<_> = (0..RECENT_REMOVALS)
            .map(|n| json!({"path":format!("/workspace/{n}"), "folderRemoved":true}))
            .collect();
        rows.push(
            json!({"branch":"topic", "branchRemoved":true, "folderRemoved":false,
            "at":1234,"trigger":"pressure","reason":"merged","commit":"abcd",
            "source":"worktree-landed","repo":"/project","future":42}),
        );
        rows.extend([
            Value::Null,
            json!({"at":u64::MAX,"path":42,"branchRemoved":"yes"}),
        ]);
        state["removals"] = Value::Array(rows);
        let contents = state.to_string();
        std::fs::write(&file, &contents).unwrap();
        let report = read().await.unwrap().unwrap();
        let recent = report["removals"].as_array().unwrap();
        assert_eq!(recent.len(), RECENT_REMOVALS);
        assert_eq!(report["moreRemovals"], true);
        assert_eq!(
            recent[0],
            json!({"index":RECENT_REMOVALS,"branch":"topic",
            "branchRemoved":true,"folderRemoved":false,"at":1234,"trigger":"pressure",
            "reason":"merged","commit":"abcd","source":"worktree-landed","repo":"/project"})
        );
        assert_eq!(recent.last().unwrap()["path"], "/workspace/1");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), contents);
        std::fs::write(&file, "broken").unwrap();
        assert_eq!(run().await.unwrap().unwrap()["kind"], "failed");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "broken");
        momo_base::disk::close_desktop().await;
        assert!(read().await.is_err());
    }
}
