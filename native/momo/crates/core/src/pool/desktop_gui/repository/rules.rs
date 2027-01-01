//! Automatic workspace cleanup. Only the owning desktop can identify busy
//! workspaces and keep its removal claim until the final Git command exits.
use super::{
    BuildSweep, Events, Fault, Git, R, Removal, Scope, Value, call_in, checkout, claim,
    default_git_runner, disk, json, last_word, note_gone, open_folders, read, real_folders,
    retired,
};
use crate::disk::{
    cleanup::{Context, Target},
    removal::{saved_branches, saved_record},
    rules::{self, Facts, KeepCause, PlanRow, RunRow, State, Verdict},
    tree::live,
};
use crate::git::worktree::{local_runner, managed_worker, workspace_root};
use crate::pool::{desktop_control, no_desktop, state::Ctx, windows_lifecycle};
use momo_base::{clock, paths};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub(crate) fn run(
    profile: PathBuf,
    scope: Scope,
    state: State,
    now: u64,
    trigger: &'static str,
) -> crate::server::Closing<'static, R<Vec<RunRow>>> {
    use crate::pool::{DESKTOP, on_pool};
    Box::pin(async move {
        on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move {
                sweep(
                    &ctx.ok_or_else(no_desktop)?,
                    profile,
                    scope,
                    state,
                    now,
                    trigger,
                )
                .await
            })
        })
        .await?
    })
}

struct Snapshot<'ctx> {
    users: BuildSweep<'ctx>,
    facts: Facts,
    context: Context,
    saved: BTreeSet<String>,
    saved_dir: PathBuf,
    sidebar: Value,
}

fn sidebar(profile: &Path) -> R<Value> {
    let prefs = profile.join("prefs.json");
    let value = crate::prefs::get(&prefs.to_string_lossy(), crate::prefs::sidebar::KEY)?;
    Ok(Value::Object(crate::prefs::sidebar::read(value.as_ref())))
}

impl<'ctx> Snapshot<'ctx> {
    async fn read(ctx: &'ctx Ctx, profile: &Path) -> R<Self> {
        let users = BuildSweep::checkouts(ctx).await?;
        let dir = profile.to_owned();
        let (mut context, mut facts, saved, sidebar) = read::blocking(move || -> R<_> {
            let mut context = Context::default();
            let facts = Facts::from_profile(&dir, &mut context)?;
            let saved = saved_branches(&dir.join("disk-care"))?;
            Ok((context, facts, saved, sidebar(&dir)?))
        })
        .await??;
        // Every open local tab holds its whole checkout, including idle editors.
        // The kernel inventory in cleanup::scan also catches terminals that changed directory.
        context.open.extend(open_folders(ctx));
        context.open.extend(
            crate::disk::arrived()
                .iter()
                .map(|p| p.to_string_lossy().into_owned()),
        );
        context.open = real_folders(context.open).await;
        // A paired view can own a local terminal. Match both owner forms
        // from desktop_control::callbacks::shown_terminals to the held tabs.
        let owners = crate::terminal::local().owners();
        context.terminals_known = ctx.with(|pool| {
            owners.iter().all(|key| {
                key.split_once(':').is_some_and(|(owner, tab)| {
                    tab == "~scratch"
                        || pool.entries.iter().any(|entry| {
                            entry.device.is_none()
                                && entry.cwd.is_some()
                                && if owner == "peer" {
                                    tab.parse()
                                        .is_ok_and(|view| entry.device_views.contains(&view))
                                } else {
                                    entry.tab_id == tab
                                }
                        })
                })
            })
        });
        let groups =
            serde_json::from_value(sidebar["pinnedGroups"].clone()).map_err(Fault::internal)?;
        context.pinned = real_folders(groups).await;
        let pinned_sessions: BTreeSet<String> =
            serde_json::from_value(sidebar["pinnedSessions"].clone()).map_err(Fault::internal)?;
        let mut folders = HashMap::new();
        let catalog = desktop_control::stored_sessions(ctx).await?;
        let rows = catalog.as_array().ok_or_else(no_desktop)?;
        for row in rows {
            let cwd = row["cwd"]
                .as_str()
                .filter(|cwd| !cwd.is_empty())
                .ok_or_else(no_desktop)?;
            let path = match folders.entry(cwd) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => entry.insert(
                    disk::nearest_real(Path::new(cwd))
                        .await
                        .to_string_lossy()
                        .into_owned(),
                ),
            };
            let id = row["path"].as_str();
            if id.is_some_and(|id| pinned_sessions.contains(id)) {
                context.pinned.push(path.clone());
            }
            let modified = row["modified"]
                .as_str()
                .and_then(clock::parse_iso)
                .filter(|at| at.is_finite());
            if !row["tabId"].is_null()
                || row["heldOnHost"] == true
                || matches!(
                    row["status"].as_str(),
                    Some("running" | "starting" | "resuming" | "busy")
                )
                || id.is_none_or(|id| {
                    id.is_empty()
                        || crate::sessions::deleted::asked(id)
                        || users.working.uses_session(id)
                })
                || modified.is_none()
            {
                context.open.push(path.clone());
            }
            if let Some(at) = modified {
                facts.record_activity(path, at);
            }
        }
        context.sessions_known = true;
        for (path, stamp) in sidebar["workspaceLastUsed"]
            .as_object()
            .into_iter()
            .flatten()
        {
            if let Some(at) = stamp.as_f64() {
                facts.record_activity(path, at);
            }
        }
        Ok(Self {
            users,
            facts,
            context,
            saved,
            saved_dir: profile.join("disk-care"),
            sidebar,
        })
    }

    fn held(&self, target: &Target) -> Option<KeepCause> {
        let path = &target.path;
        if self.users.protected(path) || !self.users.current() {
            return Some(KeepCause::AgentRunning);
        }
        if windows_lifecycle::pending_exit_in(self.users.ctx.out.id(), path) {
            return Some(KeepCause::OpenTab);
        }
        if !self
            .saved_dir
            .to_str()
            .is_some_and(|dir| matches!(saved_record(dir, path), Ok(false)))
        {
            return Some(KeepCause::SavedRef);
        }
        if let Some(branch) = &target.branch {
            if self.saved.contains(branch) {
                return Some(KeepCause::SavedRef);
            }
            if self.users.working.uses_branch(branch)
                || self.users.ctx.with(|pool| {
                    pool.entries.iter().any(|e| {
                        e.device.is_none()
                            && e.worktree.as_ref().is_some_and(|w| w["branch"] == *branch)
                    })
                })
            {
                return Some(KeepCause::AgentRunning);
            }
        }
        None
    }
}

struct Pass<'a> {
    ctx: &'a Ctx,
    events: &'a Events,
    profile: &'a Path,
    home: &'a Path,
    git: &'a Git,
    scope: &'a Scope,
    state: &'a State,
    now: u64,
    trigger: &'static str,
}

pub(super) async fn sweep(
    ctx: &Ctx,
    profile: PathBuf,
    scope: Scope,
    state: State,
    now: u64,
    trigger: &'static str,
) -> R<Vec<RunRow>> {
    live(&scope)?;
    let events = ctx
        .with(|pool| {
            pool.desktop
                .as_ref()
                .filter(|d| d.profile == profile && !pool.quitting)
                .map(|d| d.events.clone())
        })
        .ok_or_else(no_desktop)?;
    let Some(home) = disk::real(paths::momo_home()).await else {
        return Ok(Vec::new());
    };
    let Some(root) = workspace_root(&home) else {
        return Ok(Vec::new());
    };
    let runner = local_runner(
        default_git_runner()
            .await
            .ok_or_else(|| Fault::internal("Git is unavailable"))?,
    );
    let git = Git::new(runner.clone(), scope.clone());
    let roots = json!({"workspaces":root});
    let repos = call_in(
        &events,
        "git.orphanRepositories",
        json!({"git":runner, "roots":roots}),
        &scope,
    )
    .await?;
    let pass = Pass {
        ctx,
        events: &events,
        profile: &profile,
        home: &home,
        git: &git,
        scope: &scope,
        state: &state,
        now,
        trigger,
    };
    let mut rows = Vec::new();
    for repo in repos
        .as_array()
        .ok_or_else(no_desktop)?
        .iter()
        .filter_map(Value::as_str)
    {
        live(&scope)?;
        if !ctx.out.open() || ctx.with(|p| p.quitting) {
            return Err(Fault::cancelled());
        }
        let parameters =
            json!({"git":runner,"primary":repo,"roots":roots,"open":[],"includeLocked":true});
        if let Err(error) = pass.project(repo, parameters, &mut rows).await {
            live(&scope)?;
            rows.push(failed(repo, error));
        }
    }
    Ok(rows)
}

impl Pass<'_> {
    async fn project(&self, repo: &str, parameters: Value, rows: &mut Vec<RunRow>) -> R<()> {
        let found = call_in(self.events, "git.orphanCandidates", parameters, self.scope).await?;
        let mut targets = Vec::new();
        let mut ids = HashMap::new();
        for row in found["candidates"].as_array().ok_or_else(no_desktop)? {
            let Some(path) = row["path"].as_str() else {
                continue;
            };
            let Some(identity) = managed_worker(self.home, repo, Path::new(path)) else {
                continue;
            };
            ids.insert(path.to_owned(), identity);
            targets.push(Target {
                path: path.to_owned(),
                repo: Some(repo.to_owned()),
                repo_name: Path::new(repo)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                branch: row["branch"].as_str().map(str::to_owned),
                main: false,
            });
        }
        if targets.is_empty() {
            return Ok(());
        }
        let snapshot = Snapshot::read(self.ctx, self.profile).await?;
        let plan = rules::plan(
            self.git,
            self.state,
            targets,
            &snapshot.context,
            &snapshot.facts,
            self.now,
            self.scope,
        )
        .await?;
        for row in plan.rows {
            live(self.scope)?;
            let mut report = describe(&row);
            let target = &row.candidate.target;
            if matches!(row.verdict, Verdict::Delete { .. }) {
                if let Some(cause) = snapshot.held(target) {
                    keep(&mut report, cause, false);
                } else if plan.preview {
                    match row.preview_safe(self.git, self.state, self.now).await {
                        Ok(true) => {}
                        Ok(false) => keep(&mut report, KeepCause::NotRemovable, false),
                        Err(error) => fail(&mut report, error),
                    }
                } else if let Some(identity) = ids.get(&target.path)
                    && let Err(error) = self.recheck(&row, identity, &mut report).await
                {
                    live(self.scope)?;
                    match error.code.as_ref() {
                        "kept" | "in_use" | "not_a_worktree" => {
                            keep(&mut report, KeepCause::NotRemovable, true);
                            report.error = Some(error.message);
                        }
                        _ => fail(&mut report, error),
                    }
                }
            }
            rows.push(report);
        }
        Ok(())
    }

    async fn recheck(&self, first: &PlanRow, identity: &str, report: &mut RunRow) -> R<()> {
        let target = &first.candidate.target;
        let repo = target.repo.as_deref().ok_or_else(no_desktop)?;
        let path = &target.path;
        let _lock = checkout::lock(repo).await;
        live(self.scope)?;
        let claim = claim(self.ctx, Path::new(path), true).await?;
        #[cfg(test)]
        super::tests::judged(path).await;
        let dir = self.profile.join("disk-care");
        let file = dir.join("cleanup.json");
        let state = read::blocking(move || rules::read_state(&file, clock::now_ms())).await??;
        if !state.may_remove()
            || state.upgrade_at != self.state.upgrade_at
            || state.preview_seen != self.state.preview_seen
            || state.resolve(Some(repo)) != self.state.resolve(Some(repo))
            || managed_worker(self.home, repo, Path::new(path)).as_deref() != Some(identity)
        {
            keep(report, KeepCause::NotRemovable, true);
            return Ok(());
        }
        let snapshot = Snapshot::read(self.ctx, self.profile).await?;
        let plan = rules::plan(
            self.git,
            &state,
            vec![target.clone()],
            &snapshot.context,
            &snapshot.facts,
            self.now,
            self.scope,
        )
        .await?;
        let Some(row) = plan.rows.into_iter().next() else {
            keep(report, KeepCause::GitUnknown, true);
            return Ok(());
        };
        if let Verdict::Keep { cause, .. } = row.verdict {
            keep(report, cause, true);
            return Ok(());
        }
        if !row.unchanged(first) {
            keep(report, KeepCause::NotRemovable, true);
            return Ok(());
        }
        if let Some(cause) = snapshot.held(target) {
            keep(report, cause, true);
            return Ok(());
        }
        let bytes = call_in(
            self.events,
            "disk.sizesBytes",
            json!({"path":path, "reuse":false}),
            self.scope,
        )
        .await?;
        let Some(sessions) =
            retired::idle_sessions(&snapshot.users, path, row.cutoff(&state, self.now)).await?
        else {
            keep(report, KeepCause::ActiveWorkspace, true);
            return Ok(());
        };
        if claim.wanted() || !self.ctx.out.open() || self.ctx.with(|p| p.quitting) {
            keep(report, KeepCause::OpenTab, true);
            return Ok(());
        }
        let port = self.ctx.out.id();
        let current = snapshot.users.recheck();
        let scope = self.scope.clone();
        let home = self.home.to_owned();
        let profile = self.profile.to_owned();
        let (checkout, primary, expected) = (path.clone(), repo.to_owned(), identity.to_owned());
        let layout = snapshot.sidebar;
        let control = snapshot.users.control.clone();
        let go = last_word(&claim, sessions.ids(), move || {
            !sessions.unchanged(&control)
                || scope.cancelled()
                || !current()
                || windows_lifecycle::pending_exit_in(port, &checkout)
                || managed_worker(&home, &primary, Path::new(&checkout)).as_deref()
                    != Some(&expected)
                || sidebar(&profile).as_ref().ok() != Some(&layout)
        });
        let commit = row.identity.as_ref().map(|identity| identity.head.clone());
        let removed = row.remove(self.git, &dir, &state, self.now, &go).await;
        let reason = report.reason.map(|reason| json!(reason));
        let gone = Removal {
            source: "workspace-rules",
            trigger: self.trigger.into(),
            reason: reason
                .as_ref()
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            repo: repo.to_owned(),
            path: Some(path.clone()),
            branch: target.branch.clone(),
            commit,
            folder_removed: removed.is_ok(),
            ..Default::default()
        };
        note_gone(self.git, &dir, gone).await;
        let removed = removed?;
        report.outcome = "removed".to_owned();
        report.size_bytes = bytes["bytes"].as_u64();
        if !removed.branch_deleted {
            report.branch_kept = removed.branch;
        }
        Ok(())
    }
}

fn describe(row: &PlanRow) -> RunRow {
    let target = &row.candidate.target;
    let (outcome, reason, cause) = match row.verdict {
        Verdict::Delete { reason } => ("would-remove", Some(reason), None),
        Verdict::Keep { cause, reason, .. } => ("kept", reason, Some(cause)),
    };
    RunRow {
        path: target.path.clone(),
        repo_name: target.repo_name.clone(),
        branch: target.branch.clone(),
        outcome: outcome.to_owned(),
        reason,
        keep_cause: cause,
        kept_on_recheck: None,
        branch_kept: None,
        size_bytes: None,
        error: None,
    }
}

fn keep(report: &mut RunRow, cause: KeepCause, rechecked: bool) {
    report.outcome = "kept".into();
    report.keep_cause = Some(cause);
    report.kept_on_recheck = rechecked.then_some(true);
}

fn failed(repo: &str, error: Fault) -> RunRow {
    RunRow {
        path: repo.to_owned(),
        repo_name: None,
        branch: None,
        outcome: "failed".into(),
        reason: None,
        keep_cause: None,
        kept_on_recheck: None,
        branch_kept: None,
        size_bytes: None,
        error: Some(error.message),
    }
}

fn fail(report: &mut RunRow, error: Fault) {
    report.outcome = "failed".into();
    report.error = Some(error.message);
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::tests::{build_control, isolated, pause, paused_at};
    use super::*;
    use crate::disk::rules;
    use crate::git::{repo_at, sh};
    use crate::pool::desktop_control;
    use momo_base::{clock, paths};
    use serde_json::json;
    use std::fs;

    #[tokio::test]
    async fn native_cleanup_rechecks_the_policy_and_only_removes_idle_managed_worktrees() {
        if !isolated("native_cleanup_rechecks_the_policy_and_only_removes_idle_managed_worktrees") {
            return;
        }
        let home = paths::momo_home().canonicalize().unwrap();
        let base = home.join("project");
        repo_at(&base);
        fs::write(base.join(".git/info/exclude"), "dist/\n.env\n").unwrap();
        let project = paths::workspaces_root(&home).join("project");
        fs::create_dir_all(&project).unwrap();
        let make = |name: &str| {
            let path = project.join(name);
            sh(
                &base,
                &["worktree", "add", "-qb", name, path.to_str().unwrap()],
            );
            path
        };
        let idle = make("idle");
        let late = make("late");
        let active = make("active");
        let changed = make("changed");
        let protected = make("protected");
        fs::create_dir(protected.join("dist")).unwrap();
        fs::write(protected.join("dist/.env"), "personal").unwrap();
        fs::write(changed.join("README.md"), "pending").unwrap();
        let outside = home.join("outside");
        sh(
            &base,
            &[
                "worktree",
                "add",
                "-qb",
                "outside",
                outside.to_str().unwrap(),
            ],
        );
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let _control = build_control(&ctx);
        let now = clock::now_ms() + 2 * 86_400_000;
        let file = profile.path().join("disk-care/cleanup.json");
        let mut state = rules::read_state(&file, clock::now_ms()).unwrap();
        let run = |state| {
            let active = active.clone();
            desktop_control::LISTED.scope(
                Box::new(move || json!([{"path":"session","cwd":active.join("src"),"modified":clock::iso(now-1_000)}])),
                sweep(&ctx, profile.path().to_owned(), Scope::detached(), state, now, "hourly"),
            )
        };
        let rows = run(state.clone()).await.unwrap();
        let result = |rows: &[RunRow], name: &str| {
            rows.iter()
                .find(|row| row.branch.as_deref() == Some(name))
                .unwrap()
                .outcome
                .clone()
        };
        assert_eq!(result(&rows, "idle"), "would-remove");
        assert_eq!(result(&rows, "active"), "kept");
        assert_eq!(result(&rows, "changed"), "kept");
        assert_eq!(result(&rows, "protected"), "kept");
        assert_eq!(result(&rows, "late"), "would-remove");
        assert!(idle.exists() && outside.exists());
        state.runs.push(rules::Run {
            id: "first".into(),
            trigger: "startup".into(),
            started_at: state.upgrade_at,
            finished_at: state.upgrade_at,
            preview: true,
            counts: Default::default(),
            freed_bytes: 0,
            rows,
            error: None,
        });
        state.preview_seen = Some("first".to_owned());
        state.rules.keep_when = rules::KeepWhen::Uncommitted;
        fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
        let repo = base.to_str().unwrap();
        rules::set_policy(&file, None, Some((repo, &json!({"mode":"off"})))).unwrap();
        assert_eq!(result(&run(state.clone()).await.unwrap(), "idle"), "kept");
        assert!(idle.exists());
        let enabled = rules::set_policy(&file, None, Some((repo, &json!(null)))).unwrap();
        let late_path = late.to_str().unwrap();
        let (reached, resume) = pause(late_path);
        let (rows, ()) = tokio::join!(paused_at(late_path, run(enabled)), async {
            reached.await.unwrap();
            fs::write(late.join("README.md"), "late edit").unwrap();
            resume.send(()).unwrap();
        });
        let rows = rows.unwrap();
        assert_eq!(result(&rows, "idle"), "removed");
        assert!(!idle.exists());
        assert_eq!(result(&rows, "late"), "kept");
        assert!(
            rows.iter()
                .any(|row| row.path == late_path && row.kept_on_recheck == Some(true))
        );
        assert_eq!(
            fs::read_to_string(late.join("README.md")).unwrap(),
            "late edit"
        );
        assert_eq!(result(&rows, "protected"), "kept");
        assert_eq!(
            fs::read_to_string(protected.join("dist/.env")).unwrap(),
            "personal"
        );
        assert!(active.exists() && changed.exists() && outside.exists() && base.exists());
        assert!(!sh(&base, &["branch", "--list", "idle"]).is_empty());
    }
}
