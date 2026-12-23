//! The records of worktrees an earlier Momo saved, with their private archives: listed, found and restored (the record
//! and archive go once every archived file came back). Nothing adds a record any more.

use crate::handle;
use crate::relock::Relock;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::fence::Restoring;
use super::saved::{entry, recovery::Replaced};
use super::{saved, tree};
use crate::fs::disk::{linked, spelled};
use crate::git::read::{blocking, resolve};
use crate::git::{run::Git, seed};
use crate::server::{Fault, Registry, Reply, Scope};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    id: String,
    path: String,
    repo: String,
    branch: Option<String>,
    head: String,
    saved_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    staged: Option<String>,
    removed_at: u64,
    archived_files: usize,
    archived_bytes: u64,
}

fn unlinked(path: &Path) -> Result<(), Fault> {
    match fs::symlink_metadata(path) {
        Ok(meta) if linked(&meta) => Err(saved::keep(format!(
            "{} is a link; nothing was changed",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(tree::fault(&e, "lstat", path)),
    }
}

fn archive_path(dir: &Path, id: &str) -> Result<PathBuf, Fault> {
    // IDs are single generated names, never paths supplied by the saved file.
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(saved::keep(
            "invalid saved worktree id; nothing was changed",
        ));
    }
    let root = dir.join("saved");
    unlinked(&root)?;
    let path = root.join(id);
    unlinked(&path)?;
    Ok(path)
}

pub(super) fn records(file: &Path) -> Result<Vec<Value>, Fault> {
    unlinked(file)?;
    match fs::read(file) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|e| Fault::new("saved_records", e.to_string()))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(tree::fault(&e, "open", file)),
    }
}

// Different repositories share saved.json. Serialize only this read/modify/rename, never a git or an archive copy.
static WRITER: Mutex<()> = Mutex::new(());

enum Change<'a> {
    /// Tests seed a record; nothing in the app adds one any more (a removal saves nothing).
    #[cfg(test)]
    Add(&'a Record),
    Remove(&'a str),
}

fn change(dir: &Path, edit: Change<'_>, scope: &Scope) -> Result<(), Fault> {
    let _writer = WRITER.relock();
    tree::live(scope)?;
    let file = dir.join("saved.json");
    // A broken or unreadable existing file is not an empty one that a mutation may overwrite.
    let mut rows = records(&file)?;
    tree::live(scope)?;
    match edit {
        #[cfg(test)]
        Change::Add(record) => rows.insert(
            0,
            serde_json::to_value(record).map_err(|e| Fault::new("saved_records", e.to_string()))?,
        ),
        Change::Remove(id) => rows.retain(|row| row["id"].as_str() != Some(id)),
    }
    let mut bytes =
        serde_json::to_vec_pretty(&rows).map_err(|e| Fault::new("saved_records", e.to_string()))?;
    bytes.push(b'\n');
    if tree::write_atomic(&file, &bytes, 0o600, 0o700, scope)? {
        Ok(())
    } else {
        Err(Fault::cancelled())
    }
}

fn real_folder(cwd: &Path, folder: &str) -> String {
    fs::canonicalize(cwd.join(folder))
        .map(|p| spelled(&p))
        .unwrap_or_else(|_| resolve(&cwd.to_string_lossy(), folder))
}

#[derive(Deserialize)]
struct List {
    dir: PathBuf,
    cwd: PathBuf,
    primary: String,
}

fn list(p: List, scope: &Scope) -> Result<Vec<Value>, Fault> {
    tree::live(scope)?;
    let wanted = real_folder(&p.cwd, &p.primary);
    let mut matches = Vec::new();
    for row in records(&p.dir.join("saved.json")).unwrap_or_default() {
        tree::live(scope)?;
        if row["repo"]
            .as_str()
            .is_some_and(|repo| real_folder(&p.cwd, repo) == wanted)
        {
            matches.push(row);
        }
    }
    // Stable for equal removal times, as Array.sort was.
    matches.sort_by_key(|row| std::cmp::Reverse(row["removedAt"].as_u64().unwrap_or_default()));
    Ok(matches)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Lookup {
    Folder(String),
    Id(String),
}

#[derive(Deserialize)]
struct Find {
    dir: PathBuf,
    cwd: PathBuf,
    #[serde(flatten)]
    lookup: Lookup,
}

fn find(p: Find, scope: &Scope) -> Result<Option<Value>, Fault> {
    tree::live(scope)?;
    let rows = records(&p.dir.join("saved.json")).unwrap_or_default();
    match p.lookup {
        Lookup::Id(id) => {
            let row = rows.into_iter().find(|row| row["id"].as_str() == Some(&id));
            if row.is_some() {
                archive_path(&p.dir, &id)?;
            } // Refuse an unsafe record before restore adds a checkout.
            Ok(row)
        }
        Lookup::Folder(folder) => {
            let wanted = real_folder(&p.cwd, &folder);
            for row in rows {
                tree::live(scope)?;
                if row["path"]
                    .as_str()
                    .is_some_and(|path| real_folder(&p.cwd, path) == wanted)
                {
                    return Ok(Some(row));
                }
            }
            Ok(None)
        }
    }
}

#[derive(Deserialize)]
struct Restore {
    dir: PathBuf,
    record: Record,
    root: entry::RootId,
}

#[derive(Serialize)]
struct Restored {
    restored: usize,
    skipped: usize,
}

fn finish_restore(
    p: &Restore,
    replaced: &mut Vec<Replaced>,
    scope: &Scope,
) -> Result<Restored, Fault> {
    tree::live(scope)?;
    let worktree = Path::new(&p.record.path);
    let held = entry::verified_directory(worktree, p.root)?;
    let archive = archive_path(&p.dir, &p.record.id)?;
    let absent =
        matches!(fs::symlink_metadata(&archive), Err(e) if e.kind() == io::ErrorKind::NotFound);
    let archive = archive.to_string_lossy();
    let (restored, skipped) =
        if p.record.archived_files == 0 && p.record.archived_bytes == 0 && absent {
            (0, 0)
        } else {
            saved::recovery::restore(
                &p.record.path,
                &held,
                &archive,
                (p.record.archived_files, p.record.archived_bytes),
                replaced,
                scope,
            )?
        };
    if skipped == 0 {
        entry::verified_directory(worktree, p.root)?;
        change(&p.dir, Change::Remove(&p.record.id), scope)?;
        if !absent {
            saved::forget(&archive, scope)?;
        }
    }
    Ok(Restored { restored, skipped })
}

/// Deletes each replaced file that still is, byte for byte, what the checkout wrote. One that somebody edited, or that
/// git cannot answer for, stays beside the archive's copy.
///
/// What the checkout wrote is asked from git with its filters applied (line endings, a smudge filter). Comparing the
/// file's blob instead would call an edit untouched that the filters clean away on the way in.
async fn drop_untouched(
    git: &Git,
    record: &Record,
    root: entry::RootId,
    replaced: Vec<Replaced>,
    held: &Arc<Restoring>,
) {
    for Replaced { file, aside } in replaced {
        let mut written = Vec::new();
        for commit in [Some("HEAD"), record.saved_branch.as_deref()]
            .into_iter()
            .flatten()
        {
            let blob = format!("{commit}:{file}");
            let args = ["cat-file", "--filters", &blob];
            if let Ok(out) = git.raw(&record.path, &args).await
                && out.code == 0
                && !out.truncated
            {
                written.push(out.stdout);
            }
        }
        if written.is_empty() {
            continue;
        }
        let (worktree, held) = (PathBuf::from(&record.path), held.clone());
        let dropped = blocking(move || {
            let _held = held;
            remove_untouched(&worktree, root, &aside, &written)
        });
        if let Err(error) | Ok(Err(error)) = dropped.await {
            eprintln!("[disk-care] kept a replaced {file}: {}", error.message);
        }
    }
}

/// Read through one handle, and looked at again right before it goes: a file written to or replaced meanwhile stays.
fn remove_untouched(
    worktree: &Path,
    root: entry::RootId,
    aside: &Path,
    written: &[Vec<u8>],
) -> Result<(), Fault> {
    let held = entry::verified_directory(worktree, root)?;
    let aside = entry::Entry::in_dir(held, aside, false).map_err(Fault::io)?;
    // On Windows nobody can write to the file, rename it or delete it from here until it is gone.
    let mut file = aside.file_to_remove().map_err(Fault::io)?;
    let before = file.metadata().map_err(Fault::io)?;
    if !written.iter().any(|w| w.len() as u64 == before.len()) {
        return Ok(());
    }
    let mut now = Vec::new();
    io::Read::read_to_end(&mut file, &mut now).map_err(Fault::io)?;
    #[cfg(test)]
    tests::at("compared", &worktree.to_string_lossy());
    let after = file.metadata().map_err(Fault::io)?;
    if !written.contains(&now)
        || after.len() != before.len()
        || after.modified().map_err(Fault::io)? != before.modified().map_err(Fault::io)?
        || !aside.still_names(&file).map_err(Fault::io)?
    {
        return Ok(());
    }
    #[cfg(test)]
    tests::at("removing", &worktree.to_string_lossy());
    aside.remove_held(file).map_err(Fault::io)
}

/// A stored session opens only in the folder its header names. A missing one can
/// offer exactly this saved record, or put it back on an explicit restore request.
/// The caller checks the directory again before opening the session.
pub async fn saved_folder(
    dir: PathBuf,
    folder: String,
    restore: bool,
) -> Result<Option<Value>, Fault> {
    let recorded = PathBuf::from(&folder);
    let lookup = Find {
        dir: dir.clone(),
        cwd: std::env::current_dir().map_err(Fault::io)?,
        lookup: Lookup::Folder(folder),
    };
    let Some(row) = blocking(move || find(lookup, &Scope::detached())).await?? else {
        return Ok(None);
    };
    // The catalog's missing folder cannot be identified by realpath.
    // A lexical fallback that erased a link followed by ".." is not a match.
    if !recorded.is_absolute()
        || row["path"]
            .as_str()
            .is_none_or(|p| Path::new(p) != recorded)
    {
        return Ok(None);
    }
    if !restore {
        return Ok(Some(
            json!({"id":row["id"],"branch":row["branch"],"removedAt":row["removedAt"]}),
        ));
    }
    if let Some(claimed) = SavedRestore::claim(dir, row).await? {
        claimed.run().await?;
    }
    Ok(None)
}

/// One saved worktree about to be put back: from here until `run` answered, no tab opens in its folder, no removal
/// takes it and no other restore fills it.
pub struct SavedRestore {
    dir: PathBuf,
    row: Value,
    held: Restoring,
}

impl SavedRestore {
    /// Accept only a record read from this repository's own store.
    pub async fn find(dir: PathBuf, primary: String, id: String) -> Result<SavedRestore, Fault> {
        let input = List {
            dir: dir.clone(),
            primary,
            cwd: std::env::current_dir().map_err(Fault::io)?,
        };
        let rows = blocking(move || list(input, &Scope::detached())).await??;
        let missing = || Fault::new("not_saved", "No saved worktree in this repository");
        let row = rows
            .into_iter()
            .find(|v| v["id"] == id)
            .ok_or_else(missing)?;
        SavedRestore::claim(dir, row).await?.ok_or_else(missing)
    }

    /// None when an earlier restore of the same folder put it back meanwhile.
    async fn claim(dir: PathBuf, row: Value) -> Result<Option<SavedRestore>, Fault> {
        let path = row["path"]
            .as_str()
            .ok_or_else(|| Fault::invalid_params("Missing saved path"))?;
        let held = Restoring::begin(Path::new(path)).await?;
        let file = dir.join("saved.json");
        let rows = blocking(move || records(&file)).await??;
        Ok(rows
            .iter()
            .any(|known| known["id"] == row["id"])
            .then_some(SavedRestore { dir, row, held }))
    }

    /// The real folder, also while it is missing.
    pub fn path(&self) -> &Path {
        self.held.path()
    }

    /// Whether an open or a second restore waits for this one.
    #[cfg(any(test, feature = "test-support"))]
    pub fn awaited(&self) -> bool {
        self.held.awaited()
    }

    /// In a task of its own: a caller that goes away (the desktop closes while a paired computer waits for the
    /// restore) neither stops it halfway nor lets the folder go before its last process and write.
    pub async fn run(self) -> Result<Value, Fault> {
        tokio::spawn(restore_record(self.dir, self.row, Arc::new(self.held)))
            .await
            .map_err(Fault::internal)?
    }
}

async fn restore_record(dir: PathBuf, row: Value, held: Arc<Restoring>) -> Result<Value, Fault> {
    let checkout = serde_json::from_value(row.clone()).map_err(Fault::invalid_params)?;
    let record: Record = serde_json::from_value(row).map_err(Fault::invalid_params)?;
    // The same guard as Lookup::Id, before any checkout or repository script.
    archive_path(&dir, &record.id)?;
    let runner = crate::git::project::default_git_runner()
        .await
        .ok_or_else(|| {
            Fault::new(
                "git_missing",
                "Could not find git to restore the saved worktree.",
            )
        })?;
    let scope = Scope::detached();
    let git = Git::new(runner.clone(), scope.clone());
    let checked =
        serde_json::to_value(saved::checkout(&git, checkout).await?).map_err(Fault::internal)?;
    let root = serde_json::from_value(checked["root"].clone()).map_err(Fault::internal)?;
    let limits = seed::Limits {
        budget: Duration::from_millis(runner.timeout_ms),
        pretend_clones: None,
    };
    if let Err(error) = seed::seed(
        Git::new(runner, scope.clone()),
        scope.clone(),
        record.repo.clone(),
        record.path.clone(),
        limits,
    )
    .await
        && matches!(
            error.code.as_ref(),
            "worktree_admission" | "cancelled" | "timeout"
        )
    {
        return Err(error);
    }
    let script = if cfg!(windows) {
        ".momo/worktree-setup.cmd"
    } else {
        ".momo/worktree-setup"
    };
    if let Some(found) = seed::hook(
        &git,
        &record.repo,
        &record.path,
        script,
        "momo-worktree-setup.log",
    )
    .await?
        && let Err(error) = setup_worktree_hook(
            &record.repo,
            &record.path,
            serde_json::to_value(found).map_err(Fault::internal)?,
        )
        .await
    {
        // A failed setup is non-fatal. Its log belongs to the supervisor.
        eprintln!("momo-core: worktree setup failed: {error}");
    }
    #[cfg(test)]
    tests::at("hook ended", &record.path);
    let mut answer = json!({"path":record.path,"branch":if checked["onBranch"]==true{record.branch.clone()}else{None}});
    let filling = held.clone();
    let (restore, replaced, restored) = blocking(move || {
        // Kept to the last write, also when nobody waits for the answer any more.
        let _held = filling;
        let (restore, mut replaced) = (Restore { dir, record, root }, Vec::new());
        let restored = finish_restore(&restore, &mut replaced, &scope);
        (restore, replaced, restored)
    })
    .await?;
    // Also when the archive failed halfway: only copies of what git holds go, the record and the archive stay, and no
    // later restore would know of them. Under the fence to the end, for no tab may write to them meanwhile.
    drop_untouched(&git, &restore.record, restore.root, replaced, &held).await;
    answer["archive"] = serde_json::to_value(restored?).map_err(Fault::internal)?;
    Ok(answer)
}

/// The same bounded supervisor as a new worktree. Hold its stdin until it exits,
/// so a shutdown or cancelled future also stops the hook's whole process tree.
pub async fn setup_worktree_hook(
    primary: &str,
    worktree: &str,
    found: serde_json::Value,
) -> io::Result<()> {
    let parent = |key: &str| {
        found[key]
            .as_str()
            .and_then(|path| Path::new(path).parent())
            .ok_or_else(|| io::Error::other("Missing worktree hook path"))
    };
    let from_primary = parent("script")?.parent() == Some(Path::new(primary));
    let spec = json!({"worktreeHook":{
        "kind":"setup", "primary":primary, "worktree":worktree,
        "fromPrimary":from_primary, "logDir":parent("logPath")?,
        "deadlineMs":crate::clock::wall_ms() + 120_000,
    }});
    let exe = std::env::current_exe()?;
    let mut command = tokio::process::Command::new(&exe);
    command
        .arg("--supervise")
        .current_dir(worktree)
        .env_clear()
        .envs(crate::run::spawn_env_base().await)
        .env("MOMO_SETUP_SPEC", spec.to_string())
        .env(
            "MOMO_SETUP_CLI",
            exe.with_file_name(if cfg!(windows) { "momo.exe" } else { "momo" }),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn()?;
    let _keep_open = child.stdin.take();
    child.wait().await?;
    Ok(())
}

pub(super) fn register(registry: &mut Registry) {
    handle!(registry, "disk.savedWorktrees", |call| async move {
        let p = call.params()?;
        blocking(move || Reply::json(&list(p, &call.scope)?)).await?
    });
    handle!(registry, "disk.findSavedWorktree", |call| async move {
        let p = call.params()?;
        blocking(move || Reply::json(&find(p, &call.scope)?)).await?
    });
    handle!(registry, "disk.finishRestore", |call| async move {
        let p = call.params()?;
        blocking(move || Reply::json(&finish_restore(&p, &mut Vec::new(), &call.scope)?)).await?
    });
}

#[cfg(test)]
mod tests {
    use super::super::fence::restoring;
    use super::*;

    fn save_session(dir: &Path, repo: &Path, folder: &Path, scope: &Scope) -> Record {
        let record = Record {
            id: "saved".into(),
            path: spelled(folder),
            repo: spelled(repo),
            branch: None,
            head: crate::git::sh(repo, &["rev-parse", "HEAD"]),
            saved_branch: None,
            staged: None,
            removed_at: 10,
            archived_files: 0,
            archived_bytes: 0,
        };
        change(dir, Change::Add(&record), scope).unwrap();
        record
    }

    #[tokio::test]
    async fn a_session_offers_only_its_own_folder_and_restores_on_request() {
        let dir = crate::fs::disk::make_temp_dir("momo-session-restore-").unwrap();
        let dir = crate::disk::removal::tests::real(&dir);
        let repo = dir.join("repo");
        crate::git::repo_at(&repo);
        let folder = dir.join("work");
        let scope = Scope::detached();
        let record = save_session(&dir, &repo, &folder, &scope);
        assert_eq!(
            saved_folder(dir.clone(), record.repo.clone(), true)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            saved_folder(dir.clone(), record.path.clone(), false)
                .await
                .unwrap(),
            Some(json!({"id":"saved","branch":null,"removedAt":10}))
        );
        let alias = spelled(&dir.join("missing/../work"));
        assert!(
            saved_folder(dir.clone(), alias, true)
                .await
                .unwrap()
                .is_none()
        );
        assert!(!folder.exists());
        fs::write(repo.join(".worktreeinclude"), "config.local\n").unwrap();
        fs::write(repo.join(".gitignore"), "config.local\n").unwrap();
        fs::write(repo.join("config.local"), "settings").unwrap();
        assert_eq!(
            saved_folder(dir.clone(), record.path, true).await.unwrap(),
            None
        );
        assert_eq!(
            fs::read_to_string(folder.join("README.md")).unwrap(),
            "hello\n"
        );
        assert_eq!(
            fs::read_to_string(folder.join("config.local")).unwrap(),
            "settings"
        );
        assert!(records(&dir.join("saved.json")).unwrap().is_empty());
        tree::remove(&dir, false, &scope).unwrap();
    }

    type Write = Box<dyn FnOnce() + Send>;
    static HOOKS: Mutex<Vec<(&str, String, Write)>> = Mutex::new(Vec::new());

    /// Stands in for what happens as the restore of `path` comes to `step`.
    pub(super) fn at(step: &str, path: &str) {
        let hook = {
            let mut hooks = HOOKS.relock();
            let at = hooks.iter().position(|(s, p, _)| *s == step && p == path);
            at.map(|at| hooks.remove(at).2)
        };
        if let Some(hook) = hook {
            hook();
        }
    }

    /// A worktree saved with a tracked file whose change stayed out of the saved commit (a secret), so its restore
    /// writes over the checkout's copy.
    fn secret_saved(name: &str) -> (PathBuf, PathBuf, Record) {
        let dir = crate::fs::disk::make_temp_dir(name).unwrap();
        let dir = crate::disk::removal::tests::real(&dir);
        let repo = dir.join("repo");
        crate::git::repo_at(&repo);
        fs::write(repo.join("secret.env"), "KEY=example\n").unwrap();
        crate::git::sh(&repo, &["add", "secret.env"]);
        crate::git::sh(&repo, &["commit", "-qm", "example"]);
        let folder = dir.join("work");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("secret.env"), "KEY=mine\n").unwrap();
        let scope = Scope::detached();
        let overwrite = ["secret.env".to_owned()];
        let archive = dir.join("saved/saved");
        let (files, bytes) = saved::write_archive(
            folder.to_str().unwrap(),
            &overwrite,
            archive.to_str().unwrap(),
            &overwrite,
            &scope,
        )
        .unwrap();
        tree::remove(&folder, false, &scope).unwrap();
        let record = Record {
            id: "saved".into(),
            path: spelled(&folder),
            repo: spelled(&repo),
            branch: None,
            head: crate::git::sh(&repo, &["rev-parse", "HEAD"]),
            saved_branch: None,
            staged: None,
            removed_at: 10,
            archived_files: files,
            archived_bytes: bytes,
        };
        change(&dir, Change::Add(&record), &scope).unwrap();
        (dir, folder, record)
    }

    /// F16: the setup hook runs for up to two minutes, and an editor saves the very file the archive then writes over.
    #[tokio::test]
    async fn an_edit_made_while_the_worktree_is_restored_is_kept_beside_the_saved_file() {
        let (dir, folder, record) = secret_saved("momo-restore-edited-");
        let file = folder.join("secret.env");
        HOOKS.relock().push((
            "hook ended",
            record.path.clone(),
            Box::new({
                let file = file.clone();
                move || fs::write(file, "KEY=typed during the restore\n").unwrap()
            }),
        ));
        saved_folder(dir.clone(), record.path, true).await.unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "KEY=mine\n");
        assert_eq!(
            fs::read_to_string(folder.join("secret.env.momo-before-restore")).unwrap(),
            "KEY=typed during the restore\n"
        );
        tree::remove(&dir, false, &Scope::detached()).unwrap();
    }

    #[tokio::test]
    async fn a_restore_leaves_no_copy_of_a_file_nobody_edited() {
        let (dir, folder, record) = secret_saved("momo-restore-untouched-");
        saved_folder(dir.clone(), record.path, true).await.unwrap();
        assert_eq!(
            fs::read_to_string(folder.join("secret.env")).unwrap(),
            "KEY=mine\n"
        );
        assert!(!folder.join("secret.env.momo-before-restore").exists());
        assert!(records(&dir.join("saved.json")).unwrap().is_empty());
        tree::remove(&dir, false, &Scope::detached()).unwrap();
    }

    /// The next restore of `record` does `write` to `file` once it has compared the replaced copy of it.
    fn once_compared(record: &Record, write: impl FnOnce() + Send + 'static) {
        let hook = ("compared", record.path.clone(), Box::new(write) as Write);
        HOOKS.relock().push(hook);
    }

    /// F16: a tab that waited for the restore must not come in while it still deletes copies.
    #[tokio::test]
    async fn a_restore_keeps_its_folder_until_the_last_copy_is_gone() {
        let (dir, folder, record) = secret_saved("momo-restore-fence-");
        let (seen, at) = std::sync::mpsc::channel();
        once_compared(&record, {
            let folder = folder.clone();
            move || seen.send(restoring(&folder).is_some()).unwrap()
        });
        saved_folder(dir.clone(), record.path, true).await.unwrap();
        assert!(at.try_recv().unwrap(), "the fence was gone");
        assert!(!folder.join("secret.env.momo-before-restore").exists());
        assert!(restoring(&folder).is_none());
        tree::remove(&dir, false, &Scope::detached()).unwrap();
    }

    /// Restores a worktree while somebody writes to the replaced copy as the restore comes to `step`: how that write
    /// went, and what the copy holds afterwards.
    async fn written_at(step: &'static str) -> (io::Result<()>, Option<String>) {
        let (dir, folder, record) = secret_saved("momo-restore-late-edit-");
        let aside = folder.join("secret.env.momo-before-restore");
        let (tell, wrote) = std::sync::mpsc::channel();
        let write = {
            let aside = aside.clone();
            move || tell.send(fs::write(aside, "KEY=typed late\n")).unwrap()
        };
        HOOKS
            .relock()
            .push((step, record.path.clone(), Box::new(write)));
        saved_folder(dir.clone(), record.path, true).await.unwrap();
        let left = fs::read_to_string(aside).ok();
        tree::remove(&dir, false, &Scope::detached()).unwrap();
        (wrote.try_recv().expect("the restore came to it"), left)
    }

    /// Windows refuses the write (ERROR_SHARING_VIOLATION), so the editor knows and still has its text.
    #[cfg(windows)]
    fn assert_refused((wrote, left): (io::Result<()>, Option<String>)) {
        assert_eq!(wrote.unwrap_err().raw_os_error(), Some(32));
        assert_eq!(left, None, "the copy is what the checkout wrote, and goes");
    }

    /// F16: somebody writes to the copy after it was read and before it goes.
    #[tokio::test]
    async fn a_replaced_file_written_to_after_it_was_compared_stays() {
        let written = written_at("compared").await;
        #[cfg(windows)]
        assert_refused(written);
        #[cfg(not(windows))]
        {
            written.0.unwrap();
            assert_eq!(written.1.as_deref(), Some("KEY=typed late\n"));
        }
    }

    /// F16: the copy was looked at for the last time and is about to go. Only Windows can keep writers out of a file, so
    /// only there no write that succeeded is ever lost.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_replaced_file_takes_no_write_between_its_last_look_and_its_removal() {
        assert_refused(written_at("removing").await);
    }

    /// F16: an edit git's filters clean away on the way in (line endings here) is still an edit.
    #[tokio::test]
    async fn an_edit_the_filters_hide_from_git_is_kept() {
        let (dir, folder, record) = secret_saved("momo-restore-filtered-");
        let repo = Path::new(&record.repo);
        crate::git::sh(repo, &["config", "core.autocrlf", "input"]);
        let file = folder.join("secret.env");
        HOOKS.relock().push((
            "hook ended",
            record.path.clone(),
            Box::new(move || fs::write(file, "KEY=example\r\n").unwrap()),
        ));
        saved_folder(dir.clone(), record.path, true).await.unwrap();
        let aside = fs::read_to_string(folder.join("secret.env.momo-before-restore"));
        assert_eq!(aside.unwrap(), "KEY=example\r\n");
        tree::remove(&dir, false, &Scope::detached()).unwrap();
    }

    /// As on Windows, where the checkout writes other bytes than the blob's.
    #[tokio::test]
    async fn a_file_the_checkout_wrote_through_a_filter_leaves_no_copy() {
        let (dir, folder, record) = secret_saved("momo-restore-crlf-");
        let repo = Path::new(&record.repo);
        crate::git::sh(repo, &["config", "core.autocrlf", "true"]);
        saved_folder(dir.clone(), record.path, true).await.unwrap();
        let readme = fs::read_to_string(folder.join("README.md")).unwrap();
        assert_eq!(readme, "hello\r\n");
        assert!(!folder.join("secret.env.momo-before-restore").exists());
        tree::remove(&dir, false, &Scope::detached()).unwrap();
    }

    /// The caller goes while git still checks out. The restore goes on to its end, and nothing gets the folder before.
    #[tokio::test]
    async fn a_restore_nobody_waits_for_any_more_keeps_its_folder_to_the_end() {
        let (dir, folder, record) = secret_saved("momo-restore-dropped-");
        let path = PathBuf::from(&record.path);
        let row = serde_json::to_value(&record).unwrap();
        let restore = SavedRestore::claim(dir.clone(), row).await;
        let run = restore.unwrap().unwrap().run();
        tokio::select! {
            biased;
            _ = run => panic!("the restore ended at once"),
            () = std::future::ready(()) => {}
        }
        let filling = restoring(&path).expect("the fence went with the caller");
        filling.wait().await;
        let secret = fs::read_to_string(folder.join("secret.env")).unwrap();
        assert_eq!(secret, "KEY=mine\n");
        assert!(records(&dir.join("saved.json")).unwrap().is_empty());
        tree::remove(&dir, false, &Scope::detached()).unwrap();
    }

    /// F16: two windows restore the same session. The second waits, finds it done and changes nothing, although the
    /// first one's tab has edited the file since.
    #[tokio::test]
    async fn a_second_restore_waits_for_the_first_and_writes_nothing_over_it() {
        let (dir, folder, record) = secret_saved("momo-restore-twice-");
        let path = PathBuf::from(&record.path);
        assert!(restoring(&path).is_none());
        let row = serde_json::to_value(&record).unwrap();
        let first = SavedRestore::claim(dir.clone(), row)
            .await
            .unwrap()
            .unwrap();
        assert!(restoring(&path).is_some() && restoring(&path.join("src")).is_some());
        assert!(restoring(&dir).is_none(), "only the folder itself");
        let mut second = Box::pin(saved_folder(dir.clone(), record.path.clone(), true));
        let waits = async {
            while !first.awaited() {
                tokio::task::yield_now().await;
            }
        };
        tokio::select! {
            biased;
            _ = &mut second => panic!("the second restore did not wait"),
            () = waits => {}
        }
        assert!(!folder.exists());
        first.run().await.unwrap();
        fs::write(folder.join("secret.env"), "KEY=typed after the restore\n").unwrap();
        second.await.unwrap();
        assert_eq!(
            fs::read_to_string(folder.join("secret.env")).unwrap(),
            "KEY=typed after the restore\n"
        );
        assert!(restoring(&path).is_none());
        tree::remove(&dir, false, &Scope::detached()).unwrap();
    }

    #[tokio::test]
    async fn restore_refuses_a_replaced_ancestor_even_when_the_checkout_is_missing() {
        let dir = crate::fs::disk::make_temp_dir("momo-restore-parent-").unwrap();
        let dir = crate::disk::removal::tests::real(&dir);
        let repo = dir.join("repo");
        crate::git::repo_at(&repo);
        let parent = dir.join("trees");
        let target = dir.join("elsewhere");
        let folder = parent.join("nested/work");
        fs::create_dir_all(&folder).unwrap();
        let scope = Scope::detached();
        let record = save_session(&dir, &repo, &folder, &scope);
        tree::remove(&parent, false, &scope).unwrap();
        fs::create_dir(&target).unwrap();
        #[cfg(windows)]
        crate::sys::junction(&target, &parent).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &parent).unwrap();
        assert!(
            saved_folder(dir.clone(), record.path.clone(), true)
                .await
                .is_err()
        );
        assert!(fs::read_dir(&target).unwrap().next().is_none());
        assert_eq!(records(&dir.join("saved.json")).unwrap()[0]["id"], "saved");
        tree::remove(&parent, false, &scope).unwrap();
        saved_folder(dir.clone(), record.path, true).await.unwrap();
        assert!(folder.join("README.md").is_file());
        assert!(records(&dir.join("saved.json")).unwrap().is_empty());
        tree::remove(&dir, false, &scope).unwrap();
    }

    #[test]
    fn a_replaced_checkout_after_seeding_keeps_the_record_and_archive() {
        let dir = crate::fs::disk::make_temp_dir("momo-restore-identity-").unwrap();
        let worktree = dir.join("work");
        let archive = dir.join("saved/one");
        fs::create_dir(&worktree).unwrap();
        let scope = Scope::detached();
        fs::write(worktree.join("notes"), b"saved").unwrap();
        let path = worktree.to_str().unwrap();
        let (files, bytes) = saved::write_archive(
            path,
            &["notes".into()],
            archive.to_str().unwrap(),
            &[],
            &scope,
        )
        .unwrap();
        let record = Record {
            id: "one".into(),
            path: path.into(),
            repo: dir.to_string_lossy().into_owned(),
            branch: None,
            head: "test".into(),
            saved_branch: None,
            staged: None,
            removed_at: 1,
            archived_files: files,
            archived_bytes: bytes,
        };
        change(&dir, Change::Add(&record), &scope).unwrap();
        let root = entry::identity(&entry::directory(&worktree).unwrap()).unwrap();
        fs::rename(&worktree, dir.join("original")).unwrap();
        fs::create_dir(&worktree).unwrap();
        let error = finish_restore(
            &Restore {
                dir: dir.clone(),
                record,
                root,
            },
            &mut Vec::new(),
            &scope,
        )
        .err()
        .unwrap();
        assert_eq!(
            error.message,
            "the checkout directory changed during restore"
        );
        assert!(!worktree.join("notes").exists());
        assert_eq!(fs::read(archive.join("files/notes")).unwrap(), b"saved");
        assert_eq!(records(&dir.join("saved.json")).unwrap()[0]["id"], "one");
        tree::remove(&dir, false, &scope).unwrap();
    }

    #[test]
    fn an_archive_id_is_one_component_and_its_directory_is_not_a_link() {
        let dir = crate::fs::disk::make_temp_dir("momo-record-id-").unwrap();
        for id in ["", ".", "..", "../other", "one/two", "one\\two", "C:one"] {
            assert!(archive_path(&dir, id).is_err());
        }
        let actual = dir.join("other");
        fs::create_dir(&actual).unwrap();
        #[cfg(windows)]
        crate::sys::junction(&actual, &dir.join("saved")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&actual, dir.join("saved")).unwrap();
        assert!(archive_path(&dir, "one").is_err());
        assert!(fs::read_dir(&actual).unwrap().next().is_none());
        tree::remove(&dir, false, &Scope::detached()).unwrap();
    }
}
