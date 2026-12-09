//! The records of worktrees an earlier Momo saved, with their private archives: listed, found and restored (the record
//! and archive go once every archived file came back). Nothing adds a record any more. Main runs the repository hook
//! before finishing a restore.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{saved, tree};
use crate::fs::disk::{linked, spelled};
use crate::git::read::{blocking, resolve};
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

fn records(file: &Path) -> Result<Vec<Value>, Fault> {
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
    let _writer = WRITER.lock().unwrap_or_else(|e| e.into_inner());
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
    root: saved::entry::RootId,
}

#[derive(Serialize)]
struct Restored {
    restored: usize,
    skipped: usize,
}

fn finish_restore(p: Restore, scope: &Scope) -> Result<Restored, Fault> {
    tree::live(scope)?;
    let worktree = Path::new(&p.record.path);
    let held = saved::entry::verified_directory(worktree, p.root)?;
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
                scope,
            )?
        };
    if skipped == 0 {
        saved::entry::verified_directory(worktree, p.root)?;
        change(&p.dir, Change::Remove(&p.record.id), scope)?;
        if !absent {
            saved::forget(&archive, scope)?;
        }
    }
    Ok(Restored { restored, skipped })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Blob {
    worktree: String,
    path: String,
    named_secret: bool,
}

fn worktree_blob(p: Blob, scope: &Scope) -> Result<Reply, Fault> {
    tree::live(scope)?;
    tree::relative_entries([p.path.as_str()])?;
    use saved::entry::{Entry, Kind};
    let path = Path::new(&p.path);
    let candidate = match Entry::at(Path::new(&p.worktree), path, false) {
        Ok(entry) => entry,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Reply::json(&"skip"),
        Err(e) => return Err(tree::fault(&e, "open", path)),
    };
    match candidate.kind() {
        Ok(Kind::Directory | Kind::Link) => return Reply::json(&"skip"),
        Ok(Kind::Other) => return Err(saved::keep("a changed entry is not an ordinary file")),
        Ok(Kind::File) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Reply::json(&"skip"),
        Err(e) => return Err(tree::fault(&e, "lstat", path)),
    }
    if p.named_secret {
        return Reply::json(&"archive");
    }
    let Ok(file) = candidate.file(false) else {
        return Reply::json(&"archive");
    };
    let Ok(meta) = file.metadata() else {
        return Reply::json(&"archive");
    };
    let limit = saved::SECRET_SCAN_MAX_BYTES as u64;
    if meta.len() > limit {
        return Reply::json(&"archive");
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    if (&file).take(limit + 1).read_to_end(&mut bytes).is_err()
        || bytes.len() > saved::SECRET_SCAN_MAX_BYTES
        || !candidate.still_names(&file).unwrap_or(false)
    {
        return Reply::json(&"archive");
    }
    tree::live(scope)?;
    if bytes.is_empty() {
        return Reply::json(&"skip");
    }
    Ok(Reply::json(&"scan")?.with_bin(bytes))
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("disk.savedWorktrees", |call| {
        Box::pin(async move {
            let p = call.params()?;
            blocking(move || Reply::json(&list(p, &call.scope)?)).await?
        })
    });
    registry.add("disk.findSavedWorktree", |call| {
        Box::pin(async move {
            let p = call.params()?;
            blocking(move || Reply::json(&find(p, &call.scope)?)).await?
        })
    });
    registry.add("disk.worktreeBlob", |call| {
        Box::pin(async move {
            let p = call.params()?;
            blocking(move || worktree_blob(p, &call.scope)).await?
        })
    });
    registry.add("disk.finishRestore", |call| {
        Box::pin(async move {
            let p = call.params()?;
            blocking(move || Reply::json(&finish_restore(p, &call.scope)?)).await?
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let root = saved::entry::identity(&saved::entry::directory(&worktree).unwrap()).unwrap();
        fs::rename(&worktree, dir.join("original")).unwrap();
        fs::create_dir(&worktree).unwrap();
        let error = finish_restore(
            Restore {
                dir: dir.clone(),
                record,
                root,
            },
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
