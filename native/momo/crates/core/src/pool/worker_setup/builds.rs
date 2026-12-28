//! A checkout can outlive its dependency tree. Only a confirmed move
//! can request setup, and only on a real turn in the same checkout.
//! The receipt cannot choose a command, a different checkout or a hook.

use super::super::{checkout, state::Ctx};
use crate::{
    disk::saves,
    fs::disk,
    git::{project::default_git_runner, run::Git, seed, worktree},
    server::{Fault, Scope},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
struct Receipt {
    identity: String,
    #[serde(default)]
    tip: Option<String>,
    // A protected output can leave the overall sweep incomplete. This
    // survives successful setup, which consumes only the replay request.
    #[serde(default)]
    dependency_tip: Option<String>,
    #[serde(default)]
    setup: Option<Setup>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Setup {
    digest: String,
    dependencies: Vec<String>,
}

type Records = BTreeMap<String, Receipt>;

fn ledger(ctx: &Ctx) -> Option<PathBuf> {
    ctx.with(|pool| {
        Some(
            pool.desktop
                .as_ref()?
                .profile
                .join("disk-care/worker-builds.json"),
        )
    })
}

fn read(path: &Path) -> Result<Records, Fault> {
    let bytes = match saves::waiting_content(path) {
        Some(bytes) => bytes,
        None => match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Records::new()),
            Err(e) => return Err(Fault::io(e)),
        },
    };
    serde_json::from_slice(&bytes).map_err(Fault::internal)
}

// All modifications run synchronously under the desktop pool's ownership.
fn save(path: &Path, records: &Records) -> Result<(), Fault> {
    let bytes = serde_json::to_vec(records).map_err(Fault::internal)?;
    saves::write_kept(path, &bytes, Some(0o600), 0o700).map(|_| ())
}

fn digest(primary: &str, tree: &str) -> Option<String> {
    let hook = seed::find_hook(primary, tree, checkout::SCRIPT)?;
    let directory = hook.parent()?.symlink_metadata().ok()?;
    let meta = hook.symlink_metadata().ok()?;
    if !directory.is_dir()
        || !meta.is_file()
        || disk::linked(&directory)
        || disk::linked(&meta)
        || meta.len() > 1024 * 1024
    {
        return None;
    }
    Some(crate::hex(&Sha256::digest(std::fs::read(hook).ok()?)))
}

pub(in crate::pool) fn record(
    ctx: &Ctx,
    primary: &str,
    path: &str,
    merged: Option<&str>,
    confirmed: &crate::disk::Confirmed,
) {
    let tip = merged.filter(|_| confirmed.complete());
    if tip.is_none() && confirmed.dependencies().is_empty() {
        return;
    }
    let Some(file) = ledger(ctx) else { return };
    let result = (|| {
        let mut records = read(&file)?;
        let id = disk::directory_identity(Path::new(path)).map_err(Fault::io)?;
        let receipt = records.entry(path.into()).or_default();
        if receipt.identity != id {
            *receipt = Receipt {
                identity: id,
                ..Default::default()
            };
        }
        if let Some(tip) = tip {
            receipt.tip = Some(tip.to_owned());
        }
        if !confirmed.dependencies().is_empty() {
            if let Some(tip) = merged {
                receipt.dependency_tip = Some(tip.to_owned());
            }
            receipt.setup = digest(primary, path).map(|digest| Setup {
                digest,
                dependencies: confirmed.dependencies().to_vec(),
            });
        }
        save(&file, &records)
    })();
    if let Err(error) = result {
        crate::disk::report_degraded("worker-builds.json", &error.message);
    }
}

fn handled(records: &Records, path: &str, id: &str, tip: &str) -> bool {
    records
        .get(path)
        .is_some_and(|r| r.identity == id && r.tip.as_deref() == Some(tip))
}

/// Check again under the repository lock. The watcher and the finished
/// worker can discover the same merge before either acquires the lock.
pub(in crate::pool) fn already_handled(ctx: &Ctx, path: &str, id: &str, tip: &str) -> bool {
    ledger(ctx)
        .and_then(|file| read(&file).ok())
        .is_some_and(|records| handled(&records, path, id, tip))
}

/// A restart retries unfinished work without undoing a later reinstall.
pub(in crate::pool) fn completed(ctx: &Ctx) -> impl Fn(&str, &str, &str) -> bool + use<> {
    let mut records = ledger(ctx)
        .and_then(|file| read(&file).ok())
        .unwrap_or_default();
    let initial = records.len();
    records.retain(|path, _| Path::new(path).try_exists().unwrap_or(true));
    if records.len() != initial
        && let Some(file) = ledger(ctx)
        && let Err(error) = save(&file, &records)
    {
        crate::disk::report_degraded("worker-builds.json", &error.message);
    }
    move |path, id, tip| handled(&records, path, id, tip)
}

fn missing(tree: &Path, entry: &str) -> bool {
    let name = Path::new(entry);
    if !name.ends_with("node_modules") {
        return false;
    }
    let mut dir = tree.to_owned();
    for part in name.components() {
        let Component::Normal(part) = part else {
            return false;
        };
        dir.push(part);
        match dir.symlink_metadata() {
            Ok(meta) if meta.is_dir() && !disk::linked(&meta) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return dir == tree.join(name),
            _ => return false,
        }
    }
    false
}

// A setup script might already have been edited when the dependency
// directory went away. Its saved digest alone cannot authorize a replay.
async fn committed_hook(
    git: &Git,
    primary: &str,
    cwd: &str,
    branch: &str,
    expected: &str,
) -> Result<bool, Fault> {
    if !branch.starts_with("momo/agent/") {
        return Ok(false);
    }
    let head = git.raw(cwd, &["symbolic-ref", "-q", "HEAD"]).await?;
    if head.truncated || head.code != 0 || head.text().trim() != format!("refs/heads/{branch}") {
        return Ok(false);
    }
    let Some(hook) = seed::find_hook(primary, cwd, checkout::SCRIPT) else {
        return Ok(false);
    };
    let Some(repo) = [cwd, primary]
        .into_iter()
        .find(|dir| hook == Path::new(dir).join(checkout::SCRIPT))
    else {
        return Ok(false);
    };
    let name = format!("HEAD:{}", checkout::SCRIPT);
    let saved = git
        .raw(repo, &["--no-replace-objects", "cat-file", "blob", &name])
        .await?;
    Ok(!saved.truncated
        && saved.code == 0
        && crate::hex(&Sha256::digest(&saved.stdout)) == expected)
}

/// Only the immediate merge pass needs proof that the next turn can
/// reinstall. The ordinary idle pass retains its existing grace period.
pub(in crate::pool) async fn restoration(
    ctx: &Ctx,
    git: &Git,
    primary: &str,
    path: &str,
    branch: &str,
    tip: &str,
) -> Result<String, &'static str> {
    let file = ledger(ctx).ok_or("missing_ledger")?;
    let records = read(&file).map_err(|_| "unreadable_ledger")?;
    let id = disk::directory_identity(Path::new(path)).map_err(|_| "worker_identity")?;
    if records
        .get(path)
        .is_some_and(|r| r.identity == id && r.dependency_tip.as_deref() == Some(tip))
    {
        return Err("already_reclaimed_dependencies");
    }
    let observed = digest(primary, path).ok_or("missing_setup_hook")?;
    if !committed_hook(git, primary, path, branch, &observed)
        .await
        .unwrap_or(false)
    {
        return Err("unverified_setup_hook");
    }
    Ok(observed)
}

pub(in crate::pool) fn still_restorable(
    ctx: &Ctx,
    primary: &str,
    path: &str,
    hook: Option<&str>,
) -> bool {
    ledger(ctx).is_some_and(|file| read(&file).is_ok())
        && hook.is_none_or(|expected| digest(primary, path).as_deref() == Some(expected))
}

pub(super) struct Resume {
    file: PathBuf,
    path: String,
    identity: String,
    setup: Setup,
}

impl Resume {
    pub(super) fn pending(ctx: &Ctx, tab: &str) -> Option<(String, Self)> {
        let cwd = ctx.with(|pool| {
            let entry = pool.entry(tab)?;
            if entry.worker_setup.is_some() || entry.device.is_some() {
                return None;
            }
            let tree = entry.worktree.as_ref()?;
            tree["branch"].as_str()?.strip_prefix("momo/agent/")?;
            Some(tree["path"].as_str()?.to_owned())
        })?;
        let file = ledger(ctx)?;
        let path = disk::spelled(&std::fs::canonicalize(&cwd).ok()?);
        let receipt = read(&file).ok()?.remove(&path)?;
        let setup = receipt.setup?;
        let resume = Self {
            file,
            path,
            identity: receipt.identity,
            setup,
        };
        resume.same_checkout().then_some((cwd, resume))
    }

    fn same_checkout(&self) -> bool {
        let tree = Path::new(&self.path);
        disk::directory_identity(tree).is_ok_and(|id| id == self.identity)
            && self
                .setup
                .dependencies
                .iter()
                .any(|entry| missing(tree, entry))
    }

    pub(super) async fn authorized(&self, primary: &str, cwd: &str, branch: &str) -> bool {
        let Some(runner) = default_git_runner().await else {
            return false;
        };
        let git = Git::new(worktree::local_runner(runner), Scope::detached());
        committed_hook(&git, primary, cwd, branch, &self.setup.digest)
            .await
            .unwrap_or(false)
            && self.ready(primary, cwd)
    }

    fn ready(&self, primary: &str, cwd: &str) -> bool {
        self.same_checkout()
            && read(&self.file).is_ok_and(|records| {
                records.get(&self.path).is_some_and(|r| {
                    r.identity == self.identity && r.setup.as_ref() == Some(&self.setup)
                })
            })
            && std::fs::canonicalize(cwd).is_ok_and(|p| disk::spelled(&p) == self.path)
            && digest(primary, cwd).as_ref() == Some(&self.setup.digest)
    }

    pub(super) fn done(self) -> Result<(), Fault> {
        let mut records = read(&self.file)?;
        if let Some(receipt) = records.get_mut(&self.path)
            && receipt.identity == self.identity
            && receipt.setup.as_ref() == Some(&self.setup)
        {
            receipt.setup = None;
            save(&self.file, &records)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::desktop_resume::test_desktop;
    use std::fs;

    #[tokio::test]
    async fn merged_worker_builds_cannot_replay_a_local_or_switched_setup_hook() {
        use crate::git::{repo_at, run::test_support::git, sh};
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().canonicalize().unwrap().join("repo");
        repo_at(&tree);
        let branch = "momo/agent/setup";
        sh(&tree, &["checkout", "-qb", branch]);
        let cwd = tree.to_str().unwrap();
        let hook = tree.join(checkout::SCRIPT);
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "tracked").unwrap();
        let git = git();
        let approved = async || {
            let observed = digest(cwd, cwd).unwrap();
            committed_hook(&git, cwd, cwd, branch, &observed)
                .await
                .unwrap()
        };
        assert!(!approved().await);
        sh(&tree, &["add", "--", checkout::SCRIPT]);
        sh(&tree, &["commit", "-qm", "setup"]);
        assert!(approved().await);
        fs::write(&hook, "uncommitted").unwrap();
        assert!(!approved().await);
        fs::write(&hook, "tracked").unwrap();
        sh(&tree, &["checkout", "-qb", "other"]);
        assert!(!approved().await);
    }

    #[tokio::test]
    async fn merged_worker_builds_restore_only_the_confirmed_missing_dependencies_on_the_same_checkout()
     {
        let (_profile, ctx) = test_desktop();
        let root = tempfile::tempdir().unwrap();
        // Resume::pending looks up the canonical path without the Windows verbatim prefix.
        let cwd = disk::real(root.path()).await.unwrap().join("worker");
        let dir = cwd.to_str().unwrap();
        let deps = cwd.join("apps/site/node_modules");
        let hook = cwd.join(checkout::SCRIPT);
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "original setup").unwrap();
        fs::create_dir_all(&deps).unwrap();
        ctx.with(|p| {
            p.entries[0].worktree =
                Some(serde_json::json!({"path":cwd,"branch":"momo/agent/worker"}))
        });
        let pending = || Resume::pending(&ctx, "held").map(|(_, restore)| restore);
        assert!(pending().is_none());
        let id = disk::directory_identity(&cwd).unwrap();
        let receipt = Receipt {
            identity: id.clone(),
            tip: Some("landed".into()),
            dependency_tip: Some("landed".into()),
            setup: Some(Setup {
                dependencies: vec!["apps/site/node_modules".into()],
                digest: digest(dir, dir).unwrap(),
            }),
        };
        save(
            &ledger(&ctx).unwrap(),
            &Records::from([(dir.to_owned(), receipt)]),
        )
        .unwrap();
        assert!(pending().is_none(), "a manual install is left alone");
        fs::remove_dir(&deps).unwrap();
        assert!(!missing(&cwd, "../node_modules"));
        assert!(!missing(&cwd, "apps/site/target"));
        assert!(pending().unwrap().ready(dir, dir));
        fs::write(&hook, "different setup").unwrap();
        assert!(!pending().unwrap().ready(dir, dir));
        fs::write(&hook, "original setup").unwrap();
        let moved = root.path().join("moved");
        fs::rename(&cwd, &moved).unwrap();
        fs::create_dir(&cwd).unwrap();
        assert!(pending().is_none(), "same name, different checkout");
        fs::remove_dir(&cwd).unwrap();
        fs::rename(&moved, &cwd).unwrap();
        let queued = pending().unwrap();
        pending().unwrap().done().unwrap();
        assert!(!queued.ready(dir, dir), "another tab completed setup");
        assert!(pending().is_none());
        assert!(completed(&ctx)(dir, &id, "landed"));
        assert!(!completed(&ctx)(dir, &id, "new"));
    }
}
