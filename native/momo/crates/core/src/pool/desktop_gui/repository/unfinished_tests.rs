//! What both automatic cleanups (the hourly rules and `worktree-landed`, which also runs when space is short) keep and
//! take, and what they write down (#1337).
use super::tests::{BuildControl, build_control, isolated};
use super::{Scope, json, retired, rules, worker_worktree};
use crate::agentctl::journal::{
    bots::{BotRecord, BotWorker},
    items::{ItemLink, ItemRecord},
    session_fates::{FatedSession, SessionFates},
};
use crate::disk::rules as policy;
use crate::git::{repo_at, sh};
use crate::pool::{desktop_control, state::Ctx};
use momo_base::{clock, paths};
use std::path::{Path, PathBuf};

struct Fixture {
    base: PathBuf,
    project: PathBuf,
    profile: tempfile::TempDir,
    ctx: Ctx,
    control: BuildControl,
}

impl Fixture {
    fn new() -> Self {
        let home = paths::momo_home().canonicalize().unwrap();
        let base = home.join("project");
        repo_at(&base);
        sh(&base, &["remote", "add", "origin", "."]);
        let project = paths::workspaces_root(&home).join("project");
        std::fs::create_dir_all(&project).unwrap();
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let control = build_control(&ctx);
        let file = profile.path().join("disk-care/cleanup.json");
        let mut state = policy::read_state(&file, clock::now_ms()).unwrap();
        state.runs.push(run("seen", true, Vec::new()));
        state.preview_seen = Some("seen".into());
        state.rules.keep_when = policy::KeepWhen::Uncommitted;
        std::fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
        Self {
            base,
            project,
            profile,
            ctx,
            control,
        }
    }

    fn file(&self) -> PathBuf {
        self.profile.path().join("disk-care/cleanup.json")
    }

    /// A worker's checkout with one commit of its own.
    fn worker(&self, name: &str) -> PathBuf {
        let tree = self.project.join(name);
        let branch = format!("momo/agent/{name}");
        let path = tree.to_str().unwrap();
        sh(&self.base, &["worktree", "add", "-qb", &branch, path]);
        sh(&tree, &["commit", "--allow-empty", "-qm", name]);
        tree
    }

    fn landed(&self, name: &str) -> PathBuf {
        let tree = self.worker(name);
        let branch = format!("momo/agent/{name}");
        sh(&self.base, &["merge", "-q", "--no-edit", &branch]);
        tree
    }

    fn has_branch(&self, name: &str) -> bool {
        let branch = format!("momo/agent/{name}");
        !sh(&self.base, &["branch", "--list", &branch]).is_empty()
    }

    fn planned(&self, id: &str, kind: &str, target: &str) {
        let item = ItemRecord {
            id: id.into(),
            bot: "bot".into(),
            session: "home".into(),
            title: id.into(),
            status: "planned".into(),
            links: vec![ItemLink {
                kind: kind.into(),
                target: target.into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        self.control.0.items().add(item).unwrap();
    }

    fn transcript(&self, name: &str) -> PathBuf {
        let file = self.profile.path().join(format!("{name}.jsonl"));
        std::fs::write(&file, r#"{"role":"assistant","content":"Result: ok"}"#).unwrap();
        file
    }

    async fn retire(&self, args: &serde_json::Value) -> super::R<serde_json::Value> {
        desktop_control::LISTED
            .scope(
                Box::new(|| json!([])),
                worker_worktree(&self.ctx, "removeSafeWorktree", args),
            )
            .await
    }

    async fn hourly(&self) {
        let state = policy::read_state(&self.file(), clock::now_ms()).unwrap();
        let now = clock::now_ms() + 2 * 86_400_000;
        let profile = self.profile.path().to_owned();
        let sweep = rules::sweep(&self.ctx, profile, Scope::detached(), state, now, "hourly");
        desktop_control::LISTED
            .scope(Box::new(|| json!([])), sweep)
            .await
            .unwrap();
    }

    async fn pressure(&self) {
        let sweep = retired::sweep(&self.ctx, Scope::detached(), u64::MAX, "pressure");
        let swept = desktop_control::LISTED
            .scope(Box::new(|| json!([])), sweep)
            .await
            .unwrap();
        assert_eq!(swept.failed, 0, "{swept:?}");
    }
}

fn run(id: &str, preview: bool, rows: Vec<policy::RunRow>) -> policy::Run {
    policy::Run {
        id: id.into(),
        trigger: "hourly".into(),
        started_at: 1,
        finished_at: 1,
        preview,
        counts: Default::default(),
        freed_bytes: 0,
        rows,
        error: None,
    }
}

fn there(tree: &Path) -> bool {
    tree.join(".git").exists()
}

#[tokio::test]
async fn a_planned_items_merged_folder_survives_the_hourly_cleanup() {
    if isolated("a_planned_items_merged_folder_survives_the_hourly_cleanup") {
        keeps_planned(async |fixture| fixture.hourly().await).await;
    }
}

#[tokio::test]
async fn a_planned_items_merged_folder_survives_the_pressure_cleanup() {
    if isolated("a_planned_items_merged_folder_survives_the_pressure_cleanup") {
        keeps_planned(async |fixture| fixture.pressure().await).await;
    }
}

async fn keeps_planned(clean: impl AsyncFn(&Fixture)) {
    let fixture = Fixture::new();
    let (linked, filed) = (fixture.landed("linked"), fixture.landed("filed"));
    let free = fixture.landed("free");
    fixture.control.0.bots().add(BotRecord {
        id: "bot".into(),
        name: "Ada".into(),
        workers: vec![BotWorker {
            session: "worker".into(),
            cwd: linked.to_string_lossy().into_owned(),
            branch: Some("momo/agent/linked".into()),
            ..Default::default()
        }],
        ..Default::default()
    });
    fixture.planned("by-session", "session", "worker");
    fixture.planned("by-file", "file", filed.join("README.md").to_str().unwrap());
    clean(&fixture).await;
    assert!(!there(&free), "nothing holds it");
    assert!(there(&linked) && fixture.has_branch("linked"));
    assert!(there(&filed) && fixture.has_branch("filed"));
    for id in ["by-session", "by-file"] {
        let close = |item: &mut ItemRecord| item.status = "done".into();
        fixture.control.0.items().change(id, close).unwrap();
    }
    clean(&fixture).await;
    assert!(!there(&linked) && !fixture.has_branch("linked"));
    assert!(!there(&filed) && !fixture.has_branch("filed"));
}

#[tokio::test]
async fn a_folder_only_pushed_to_another_remote_branch_stays() {
    if !isolated("a_folder_only_pushed_to_another_remote_branch_stays") {
        return;
    }
    let fixture = Fixture::new();
    let tree = fixture.worker("pushed");
    let tip = sh(&tree, &["rev-parse", "HEAD"]);
    let copy = "refs/remotes/origin/feature/x";
    sh(&fixture.base, &["update-ref", copy, tip.trim()]);
    sh(&tree, &["branch", "--set-upstream-to=origin/feature/x"]);
    fixture.hourly().await;
    fixture.pressure().await;
    assert!(there(&tree) && fixture.has_branch("pushed"));
    let main = "refs/remotes/origin/main";
    sh(&fixture.base, &["update-ref", main, tip.trim()]);
    fixture.pressure().await;
    assert!(!there(&tree) && !fixture.has_branch("pushed"));
}

/// The archive hook takes the checkout apart, so a folder git will refuse to remove never reaches it.
#[tokio::test]
async fn a_locked_folder_never_runs_the_archive_hook() {
    if !isolated("a_locked_folder_never_runs_the_archive_hook") {
        return;
    }
    let fixture = Fixture::new();
    let tree = fixture.landed("locked");
    let path = tree.to_str().unwrap();
    std::fs::create_dir_all(fixture.base.join(".momo")).unwrap();
    std::fs::write(
        fixture.base.join(".momo/worktree-archive"),
        "#!/bin/sh\necho archived > \"$MOMO_ROOT_PATH/archived\"\n",
    )
    .unwrap();
    let worktree = json!({"baseCwd":fixture.base,"branch":"momo/agent/locked","path":tree});
    let args = json!({"session":fixture.transcript("worker"),"worktree":worktree});
    let remove = || fixture.retire(&args);
    sh(&fixture.base, &["worktree", "lock", path]);
    assert!(remove().await.unwrap().is_null());
    assert!(there(&tree) && !fixture.base.join("archived").exists());
    sh(&fixture.base, &["worktree", "unlock", path]);
    assert_eq!(remove().await.unwrap()["removal"], "removed");
    assert!(!there(&tree) && fixture.base.join("archived").exists());
}

/// Each way a folder goes leaves a row that says which commit it held, and a kept folder leaves none.
#[tokio::test]
async fn every_deleted_folder_is_written_down() {
    if !isolated("every_deleted_folder_is_written_down") {
        return;
    }
    let fixture = Fixture::new();
    let kept = fixture.worker("unmerged");
    let mut expected = Vec::new();
    for (name, source, trigger, reason) in [
        ("rules", "workspace-rules", "hourly", "unchanged"),
        ("landed", "worktree-landed", "pressure", "merged"),
        ("retired", "worker-retired", "item-done", "merged"),
    ] {
        let tree = fixture.landed(name);
        let commit = sh(&tree, &["rev-parse", "HEAD"]);
        let branch = format!("momo/agent/{name}");
        match name {
            "rules" => fixture.hourly().await,
            "landed" => fixture.pressure().await,
            _ => {
                let worktree = json!({"baseCwd":fixture.base,"branch":branch,"path":tree});
                let args = json!({"session":fixture.transcript("worker"),"worktree":worktree,"trigger":trigger});
                let removed = fixture.retire(&args).await;
                assert_eq!(removed.unwrap()["removal"], "removed");
            }
        }
        assert!(!there(&tree), "{name}");
        expected.push(json!({
            "source":source, "trigger":trigger, "reason":reason, "repo":fixture.base, "path":tree,
            "branch":branch, "commit":commit.trim(), "folderRemoved":true,
            "branchRemoved":!fixture.has_branch(name)
        }));
    }
    let state = policy::read_state(&fixture.file(), clock::now_ms()).unwrap();
    let mut rows = state.removals;
    for row in &mut rows {
        assert!(row.as_object_mut().unwrap().remove("at").unwrap().as_u64() > Some(0));
    }
    assert_eq!(rows, expected);
    assert!(there(&kept));
    // The record is no part of the decision: one that cannot be written stops no removal.
    let tree = fixture.landed("unrecorded");
    std::fs::write(fixture.file(), "{").unwrap();
    let worktree = json!({"baseCwd":fixture.base,"branch":"momo/agent/unrecorded","path":tree});
    let args = json!({"session":fixture.transcript("worker"),"worktree":worktree});
    let removed = fixture.retire(&args).await;
    assert_eq!(removed.unwrap()["removal"], "removed");
    assert!(!there(&tree));
}

/// What the last check would refuse is refused before the archive hook, which could delete it first.
#[tokio::test]
async fn work_only_the_last_check_finds_never_reaches_the_archive_hook() {
    if !isolated("work_only_the_last_check_finds_never_reaches_the_archive_hook") {
        return;
    }
    let fixture = Fixture::new();
    std::fs::write(fixture.base.join(".gitignore"), ".env\n").unwrap();
    sh(&fixture.base, &["add", ".gitignore"]);
    sh(&fixture.base, &["commit", "-qm", "ignore"]);
    std::fs::create_dir_all(fixture.base.join(".momo")).unwrap();
    std::fs::write(
        fixture.base.join(".momo/worktree-archive"),
        "#!/bin/sh\nrm -f .env\ngit update-index --no-assume-unchanged README.md\ngit checkout -q -- README.md\n",
    )
    .unwrap();
    for (name, file) in [("ignored", ".env"), ("hidden", "README.md")] {
        let tree = fixture.landed(name);
        if name == "hidden" {
            sh(&tree, &["update-index", "--assume-unchanged", file]);
        }
        std::fs::write(tree.join(file), "only here").unwrap();
        let worktree =
            json!({"baseCwd":fixture.base,"branch":format!("momo/agent/{name}"),"path":tree});
        let args = json!({"session":fixture.transcript("worker"),"worktree":worktree});
        let kept = fixture.retire(&args).await;
        assert!(kept.unwrap().is_null(), "{name}");
        let text = std::fs::read_to_string(tree.join(file)).unwrap();
        assert_eq!(text, "only here", "{name}");
    }
}

/// A worker's own close asks the same question as both cleanups.
#[tokio::test]
async fn a_closing_worker_leaves_a_folder_a_planned_item_links() {
    if !isolated("a_closing_worker_leaves_a_folder_a_planned_item_links") {
        return;
    }
    let fixture = Fixture::new();
    for (name, kind) in [("by-session", "session"), ("by-file", "file")] {
        let tree = fixture.landed(name);
        let session = fixture.transcript(name).to_string_lossy().into_owned();
        let target = match kind {
            "session" => session.clone(),
            _ => tree.join("README.md").to_string_lossy().into_owned(),
        };
        fixture.planned(name, kind, &target);
        let worktree =
            json!({"baseCwd":fixture.base,"branch":format!("momo/agent/{name}"),"path":tree});
        let args = json!({"session":session,"worktree":worktree});
        let remove = || fixture.retire(&args);
        assert!(remove().await.unwrap().is_null() && there(&tree), "{name}");
        let close = |item: &mut ItemRecord| item.status = "done".into();
        fixture.control.0.items().change(name, close).unwrap();
        assert_eq!(remove().await.unwrap()["removal"], "removed", "{name}");
    }
}

/// #1355: a commit that is only pushed stays, folder and branch, on every way a cleanup takes one, until a ref that is
/// known to be the integration branch holds it.
#[tokio::test]
async fn an_unproven_remote_copy_lets_no_folder_go_on_any_path() {
    if !isolated("an_unproven_remote_copy_lets_no_folder_go_on_any_path") {
        return;
    }
    let fixture = Fixture::new();
    let base = &fixture.base;
    let (main, master) = ("refs/remotes/origin/main", "refs/remotes/origin/master");
    let own = "+refs/heads/*:refs/remotes/origin/*";
    let fetch = |remote: &str, map: &str| {
        let key = format!("remote.{remote}.fetch");
        sh(base, &["config", "--replace-all", &key, map]);
    };
    sh(base, &["remote", "add", "fork", "."]);
    for path in ["hourly", "pressure", "close"] {
        for case in ["unmapped", "renamed", "elsewhere", "guessed"] {
            let name = format!("{path}-{case}");
            let tree = fixture.worker(&name);
            let branch = format!("momo/agent/{name}");
            let tip = sh(&tree, &["rev-parse", "HEAD"]);
            let reference = if case == "guessed" { master } else { main };
            sh(base, &["update-ref", reference, tip.trim()]);
            match case {
                "unmapped" => {
                    sh(base, &["config", "--unset-all", "remote.origin.fetch"]);
                }
                "renamed" => fetch("origin", "+refs/heads/feature:refs/remotes/origin/main"),
                "elsewhere" => fetch("fork", "+refs/heads/main:refs/remotes/origin/main"),
                _ => {}
            }
            let clean = async || match path {
                "hourly" => fixture.hourly().await,
                "pressure" => fixture.pressure().await,
                _ => {
                    let worktree = json!({"baseCwd":base,"branch":branch,"path":tree});
                    let args = json!({"session":fixture.transcript("worker"),"worktree":worktree});
                    fixture.retire(&args).await.unwrap();
                }
            };
            clean().await;
            assert!(there(&tree) && fixture.has_branch(&name), "{name}");
            // The same commit, once the ref is what its name says.
            fetch("origin", own);
            fetch("fork", "+refs/heads/*:refs/remotes/fork/*");
            if case == "guessed" {
                sh(base, &["symbolic-ref", "refs/remotes/origin/HEAD", master]);
            }
            clean().await;
            assert!(!there(&tree) && !fixture.has_branch(&name), "{name}");
            if case == "guessed" {
                sh(base, &["symbolic-ref", "-d", "refs/remotes/origin/HEAD"]);
            }
            sh(base, &["update-ref", "-d", reference]);
        }
    }
    // A real merge into local `dev` needs no remote.
    let tree = fixture.worker("dev");
    sh(base, &["branch", "dev", "momo/agent/dev"]);
    fixture.pressure().await;
    assert!(!there(&tree) && !fixture.has_branch("dev"));
}

/// #1355: with no remote and no `main`, the rules compare with a local `master`. A worker merged only there stays,
/// folder and branch, on every way a cleanup takes one, until `main` holds it.
#[tokio::test]
async fn a_worker_only_a_local_master_holds_stays_on_every_path() {
    if !isolated("a_worker_only_a_local_master_holds_stays_on_every_path") {
        return;
    }
    let fixture = Fixture::new();
    let base = &fixture.base;
    sh(base, &["remote", "remove", "origin"]);
    sh(base, &["branch", "-m", "main", "master"]);
    let git = crate::git::run::test_support::git();
    for name in ["hourly", "pressure", "close"] {
        let tree = fixture.landed(name);
        let branch = format!("momo/agent/{name}");
        let (path, repo) = (tree.to_str().unwrap(), base.to_str().unwrap());
        let merge = crate::disk::cleanup::merge_evidence(&git, path, Some(&branch), repo).await;
        assert!(merge.unwrap().unwrap().head_in_default, "{name}");
        let clean = async || match name {
            "hourly" => fixture.hourly().await,
            "pressure" => fixture.pressure().await,
            _ => {
                let worktree = json!({"baseCwd":base,"branch":branch,"path":tree});
                let args = json!({"session":fixture.transcript("worker"),"worktree":worktree});
                fixture.retire(&args).await.unwrap();
            }
        };
        clean().await;
        assert!(there(&tree) && fixture.has_branch(name), "{name}");
        sh(base, &["branch", "main", "master"]);
        clean().await;
        assert!(!there(&tree) && !fixture.has_branch(name), "{name}");
        sh(base, &["branch", "-D", "main"]);
    }
}

/// #1355: only the session's own record says which folder a planned item means, and part of that record is damaged.
#[tokio::test]
async fn a_damaged_session_record_keeps_the_folder_through_a_save_and_a_restart() {
    if !isolated("a_damaged_session_record_keeps_the_folder_through_a_save_and_a_restart") {
        return;
    }
    let fixture = Fixture::new();
    let (tree, unmerged) = (fixture.landed("held"), fixture.worker("unmerged"));
    fixture.planned("item", "session", "tab");
    let file = fixture.profile.path().join("agent-session-fates.json");
    let beside = file.with_extension("unread.json");
    let control = &fixture.control.0;
    for damage in ["state", "cwd"] {
        let mut row = json!({"ids":["tab"],"title":"","cwd":tree,"state":"closed","at":1,"by":""});
        row[damage] = json!(7);
        std::fs::write(&file, json!([row]).to_string()).unwrap();
        for stage in ["read", "saved", "restarted"] {
            if stage == "saved" {
                let next = FatedSession {
                    ids: vec!["next".into()],
                    ..Default::default()
                };
                control.fates().closed(next, "person");
            } else {
                *control.fates() = SessionFates::new(Some(file.clone()));
            }
            // Refused whole or folder by folder: nothing may go either way.
            let sweep = retired::sweep(&fixture.ctx, Scope::detached(), u64::MAX, "pressure");
            let _ = desktop_control::LISTED
                .scope(Box::new(|| json!([])), sweep)
                .await;
            assert!(
                there(&tree) && fixture.has_branch("held"),
                "{damage} {stage}"
            );
            assert!(there(&unmerged), "{damage} {stage}");
        }
        std::fs::remove_file(&beside).unwrap();
    }
    // With the record readable and the item over, only the unmerged work stays.
    std::fs::write(&file, "[]").unwrap();
    *control.fates() = SessionFates::new(Some(file));
    let close = |item: &mut ItemRecord| item.status = "done".into();
    control.items().change("item", close).unwrap();
    fixture.pressure().await;
    assert!(!there(&tree) && !fixture.has_branch("held"));
    assert!(there(&unmerged) && fixture.has_branch("unmerged"));
}
