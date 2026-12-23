//! Which worktree folders are being filled by a restore and which are being taken by a removal, for the whole process:
//! a session restores the folder it opens in from another crate than the pool, whose claims these removals are
//! (`pool/removing.rs`). Both lists are behind one lock, so of a restore and a removal that begin together one is
//! refused. A saved session that comes to a folder without a tab (handed over from another computer, or moved to
//! another project) is noted there too (`arriving`). Folders are compared resolved (`fs::disk::nearest_real`), as this
//! system's disks compare names.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tokio::sync::watch;

use crate::fs::disk::{nearest_real, spelled};
use crate::git::{left_behind, read::blocking};
use crate::paths::{holds, same_folder};
use crate::relock::Relock;
use crate::server::Fault;

struct Folders {
    restoring: Vec<(PathBuf, watch::Receiver<()>)>,
    removing: Vec<PathBuf>,
    /// Where saved sessions came to since this core started.
    arrived: Vec<PathBuf>,
}

static FOLDERS: Mutex<Folders> = Mutex::new(Folders {
    restoring: Vec::new(),
    removing: Vec::new(),
    arrived: Vec::new(),
});

fn removed() -> Fault {
    Fault::new("worktree_removing", "This worktree is being removed.")
}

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
                    return Err(removed());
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

    /// Whether an open or a second restore waits for this one.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn awaited(&self) -> bool {
        // One receiver is the list's own.
        self._held.receiver_count() > 1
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
    /// None while a restore fills it. `canonicalize`'s own spelling on Windows (`\\?\C:\…`) names the folder too:
    /// compared as it is, it would match no path anybody else has for it.
    pub fn begin(path: &Path) -> Option<Removing> {
        let path = PathBuf::from(spelled(path));
        let mut folders = FOLDERS.relock();
        if folders
            .restoring
            .iter()
            .any(|(root, _)| overlap(root, &path))
        {
            return None;
        }
        folders.removing.push(path.clone());
        Some(Removing(path))
    }

    /// The folder as every comparison here spells it.
    pub fn path(&self) -> &Path {
        &self.0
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

/// Before a saved session comes to `folder`. Refused while a removal has the folder, and once one took it. From here on
/// every removal that spares the folders of saved sessions finds it in `arrived`: one step looks for the removal and
/// leaves the note, so of an arrival and a removal one always sees the other. Nothing is held and nobody waits.
///
/// The note stays until the core ends, also of an arrival that failed: the list of saved sessions may be a copy from
/// before it, and at worst a folder waits for the next start to be cleared away.
pub async fn arriving(folder: &Path) -> Result<(), Fault> {
    let path = nearest_real(folder).await;
    {
        let mut folders = FOLDERS.relock();
        if folders.removing.iter().any(|root| holds(root, &path)) {
            return Err(removed());
        }
        if !folders.arrived.contains(&path) {
            folders.arrived.push(path.clone());
        }
    }
    let folder = folder.to_owned();
    blocking(move || {
        if !folder.is_dir() {
            return Err(Fault::new(
                "not_a_directory",
                format!("Not a directory: {}", folder.display()),
            ));
        }
        let left = left_behind::file().map(|file| left_behind::list(&file));
        if left.is_some_and(|left| left_behind::left_empty(&left, &path)) {
            return Err(removed());
        }
        Ok(())
    })
    .await?
}

/// The real folders saved sessions came to since this core started. A removal reads them under its claim.
pub fn arrived() -> Vec<PathBuf> {
    FOLDERS.relock().arrived.clone()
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

    /// F25: whichever of the two comes first, the other one knows.
    #[tokio::test]
    async fn a_session_comes_to_no_folder_a_removal_has_and_one_that_came_is_known() {
        let dir = crate::fs::disk::make_temp_dir("momo-arrive-").unwrap();
        let dir = crate::disk::removal::tests::real(&dir);
        let work = dir.join("work");
        std::fs::create_dir_all(work.join("src")).unwrap();
        let removal = Removing::begin(&work).unwrap();
        for folder in [work.clone(), work.join("src")] {
            let refused = arriving(&folder).await.unwrap_err();
            assert_eq!(refused.code, "worktree_removing");
            assert!(!arrived().contains(&folder));
        }
        arriving(&dir).await.unwrap();
        drop(removal);
        // The removal kept the folder: the session may come now.
        arriving(&work.join("src")).await.unwrap();
        assert!(arrived().contains(&work.join("src")));
        // A removal that ended meanwhile took it.
        std::fs::remove_dir_all(&work).unwrap();
        let refused = arriving(&work).await.unwrap_err();
        assert_eq!(refused.code, "not_a_directory");
        crate::disk::tree::remove(&dir, false, &crate::server::Scope::detached()).unwrap();
    }
}
