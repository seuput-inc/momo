//! Which worktree folders are being filled by a restore and which are being taken by a removal, for the whole process:
//! a session restores the folder it opens in from another crate than the pool, whose claims these removals are
//! (`pool/removing.rs`). Both lists are behind one lock, so of a restore and a removal that begin together one is
//! refused. Folders are compared resolved (`fs::disk::nearest_real`), as this system's disks compare names.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tokio::sync::watch;

use crate::fs::disk::nearest_real;
use crate::paths::{holds, same_folder};
use crate::relock::Relock;
use crate::server::Fault;

struct Folders {
    restoring: Vec<(PathBuf, watch::Receiver<()>)>,
    removing: Vec<PathBuf>,
}

static FOLDERS: Mutex<Folders> = Mutex::new(Folders {
    restoring: Vec::new(),
    removing: Vec::new(),
});

fn overlap(a: &Path, b: &Path) -> bool {
    holds(a, b) || holds(b, a)
}

/// A restore fills the folder (checkout, seeding, the setup hook, the archived files, the copies it clears away). A tab
/// that opened in it would work on files the restore still replaces, a removal would take it apart, and a second
/// restore would redo it.
pub(super) struct Restoring {
    path: PathBuf,
    pub(super) _held: watch::Sender<()>,
}

impl Restoring {
    /// Waits for an earlier restore of the same folder. Refused while a removal has it: the removal may have deleted
    /// the folder already and still be clearing git's list and the branch, which would hit the new checkout.
    pub(super) async fn begin(path: &Path) -> Result<Restoring, Fault> {
        let path = nearest_real(path).await;
        loop {
            let earlier = {
                let mut folders = FOLDERS.relock();
                if folders.removing.iter().any(|root| overlap(root, &path)) {
                    return Err(Fault::new(
                        "worktree_removing",
                        "This worktree is being removed.",
                    ));
                }
                let same = |(root, _): &&(PathBuf, _)| same_folder(root, &path);
                match folders.restoring.iter().find(same) {
                    Some((_, ended)) => ended.clone(),
                    None => {
                        let (held, ended) = watch::channel(());
                        folders.restoring.push((path.clone(), ended));
                        return Ok(Restoring { path, _held: held });
                    }
                }
            };
            RestoreEnd(earlier).wait().await;
        }
    }

    /// The real folder.
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Restoring {
    fn drop(&mut self) {
        let mut folders = FOLDERS.relock();
        folders.restoring.retain(|(root, _)| *root != self.path);
    }
}

/// A restore under way.
pub struct RestoreEnd(watch::Receiver<()>);

impl RestoreEnd {
    pub async fn wait(mut self) {
        while self.0.changed().await.is_ok() {}
    }
}

/// Whether any restore runs.
pub fn restoring_any() -> bool {
    !FOLDERS.relock().restoring.is_empty()
}

/// The restore filling the real `folder` or a folder it is in.
pub fn restoring(folder: &Path) -> Option<RestoreEnd> {
    let folders = FOLDERS.relock();
    let mut restores = folders.restoring.iter();
    restores
        .find(|(root, _)| holds(root, folder))
        .map(|(_, ended)| RestoreEnd(ended.clone()))
}

/// A removal has the real folder: no restore begins in it.
pub struct Removing(PathBuf);

impl Removing {
    /// None while a restore fills it.
    pub fn begin(path: &Path) -> Option<Removing> {
        let mut folders = FOLDERS.relock();
        if folders
            .restoring
            .iter()
            .any(|(root, _)| overlap(root, path))
        {
            return None;
        }
        folders.removing.push(path.into());
        Some(Removing(path.into()))
    }
}

impl Drop for Removing {
    fn drop(&mut self) {
        let mut folders = FOLDERS.relock();
        if let Some(at) = folders.removing.iter().position(|root| *root == self.0) {
            folders.removing.swap_remove(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_restore_and_a_removal_know_a_folder_by_whatever_name_it_is_given() {
        let dir = crate::fs::disk::make_temp_dir("momo-fence-").unwrap();
        let dir = crate::disk::removal::tests::real(&dir);
        let trees = dir.join("trees");
        std::fs::create_dir(&trees).unwrap();
        let work = trees.join("work");
        let mut names = vec![work.clone()];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&trees, dir.join("link")).unwrap();
            names.push(dir.join("link/work"));
        }
        // The folder itself is missing while it is restored, so its own name stays as it was given.
        #[cfg(any(target_os = "macos", windows))]
        names.extend([dir.join("TREES/work"), dir.join("trees/WORK")]);
        for name in names {
            let restore = Restoring::begin(&name).await.unwrap();
            assert!(restoring(&work).is_some(), "{}", name.display());
            assert!(restoring(&work.join("src")).is_some());
            assert!(restoring(&trees).is_none(), "only the folder itself");
            assert!(Removing::begin(&work).is_none(), "{}", name.display());
            assert!(Removing::begin(&trees).is_none(), "it would go with it");
            drop(restore);
            assert!(restoring(&work).is_none());
            let removal = Removing::begin(&work).unwrap();
            let refused = Restoring::begin(&name).await.err().unwrap();
            assert_eq!(refused.code, "worktree_removing", "{}", name.display());
            drop(removal);
        }
        crate::disk::tree::remove(&dir, false, &crate::server::Scope::detached()).unwrap();
    }
}
