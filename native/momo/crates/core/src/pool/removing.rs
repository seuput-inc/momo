//! The fence between removing a worktree and opening a tab in it. A removal claims its real folder, and an open that
//! finds the claim is refused. A retired worker's removal is different: nobody asked for it, and the open it would
//! refuse is for the very session it is about to delete. So its claim yields until git deletes the folder:
//!
//! - `Yielding` → `Wanted`: an open came first. The removal's `commit` fails, it keeps the worktree and lets go, and
//!   the open, which waited for that, goes on.
//! - `Yielding` → `Committed`: git deletes the folder now. An open is refused, as by any other removal.
//!
//! One compare-and-swap decides, so never both, and nothing after it changes the answer. Model: `formal/worker-reopen`.
//!
//! A saved worktree being put back (`disk::SavedRestore`) is fenced too: an open waits for its end, and no removal
//! claims the folder.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering::SeqCst};
use std::time::Duration;

use momo_base::disk;
use momo_base::git::{left_behind, read::blocking};
use tokio::sync::watch;

use super::state::Ctx;

/// How long an open waits for a yielding removal to let go: it is between two git reads. Below a paired device's own
/// 30 s for the request.
const YIELD_WAIT: Duration = Duration::from_secs(20);

const YIELDING: u8 = 0;
const WANTED: u8 = 1;
const COMMITTED: u8 = 2;

#[derive(Clone)]
pub(super) struct Fence {
    state: Arc<AtomicU8>,
    /// Ends when the removal drops its claim.
    held: watch::Receiver<()>,
}

#[derive(Default)]
pub(super) struct Fences {
    held: HashMap<PathBuf, Fence>,
    /// Folders a removal deleted since this core started, and which removal it was. An open that saw the folder just
    /// before must not take its place once the claim is gone.
    deleted: HashMap<PathBuf, Deleted>,
    removals: u64,
}

#[derive(Clone, Copy)]
struct Deleted {
    removal: u64,
    /// Windows: git emptied the folder and a process still holds it. While it is empty it is what the removal left,
    /// not a folder somebody made.
    left: bool,
}

impl Fences {
    fn is_empty(&self) -> bool {
        self.held.is_empty() && self.deleted.is_empty()
    }
}

impl Fence {
    /// An open wants the folder: whether the removal gives it up.
    fn want(&self) -> bool {
        let was = self
            .state
            .compare_exchange(YIELDING, WANTED, SeqCst, SeqCst);
        matches!(was, Ok(_) | Err(WANTED))
    }

    async fn released(mut self) {
        while self.held.changed().await.is_ok() {}
    }
}

/// Holds admission for a checkout from the last open-folder check through Git's own revalidation and removal,
/// including cancellation.
pub(super) struct Claim {
    ctx: Ctx,
    path: PathBuf,
    state: Arc<AtomicU8>,
    /// It held a checkout when it was claimed.
    checkout: bool,
    /// Folders inside go, the checkout stays.
    inside: bool,
    _held: watch::Sender<()>,
}

impl Claim {
    /// None while another removal holds `path` or a restore fills it. `yields`: opens win until `commit`.
    pub(super) fn take(ctx: &Ctx, path: &Path, yields: bool) -> Option<Claim> {
        let state = Arc::new(AtomicU8::new(if yields { YIELDING } else { COMMITTED }));
        let (sender, held) = watch::channel(());
        let fence = Fence {
            state: state.clone(),
            held,
        };
        ctx.with(|pool| {
            let fences = &mut pool.desktop.as_mut()?.removing;
            if fences.held.contains_key(path) || disk::restoring(path).is_some() {
                return None;
            }
            fences.held.insert(path.into(), fence);
            Some(())
        })?;
        Some(Claim {
            ctx: ctx.clone(),
            path: path.into(),
            state,
            checkout: path.join(".git").exists(),
            inside: false,
            _held: sender,
        })
    }

    /// The claim of a pass that deletes folders inside the checkout: an open that saw one of them just before finds
    /// out that it is gone.
    pub(super) fn inside(mut self) -> Claim {
        self.inside = true;
        self
    }

    /// The removal's last word before it changes anything: false once an open wants the folder, or `asked` knows of
    /// one still on its way. From true on it stays true, whoever comes, and opens are refused: an archive hook may
    /// have taken the folder apart by the time git asks again. Shared with git's removal, which runs off the pool's
    /// thread.
    pub(super) fn commit(
        &self,
        asked: impl Fn() -> bool + Send + Sync + 'static,
    ) -> impl Fn() -> bool + Send + Sync + 'static {
        let state = self.state.clone();
        move || {
            state.load(SeqCst) == COMMITTED
                || !asked()
                    && state
                        .compare_exchange(YIELDING, COMMITTED, SeqCst, SeqCst)
                        .is_ok()
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let left = self.checkout && left_behind::is_empty_folder(&self.path);
        let gone = left || self.inside || !self.path.exists();
        let deleted = self.state.load(SeqCst) == COMMITTED && gone;
        self.ctx.with(|pool| {
            if let Some(desktop) = &mut pool.desktop {
                let fences = &mut desktop.removing;
                fences.held.remove(&self.path);
                if deleted {
                    fences.removals += 1;
                    let removal = fences.removals;
                    let deleted = Deleted { removal, left };
                    fences.deleted.insert(self.path.clone(), deleted);
                }
            }
        });
    }
}

/// What an open in a folder finds.
pub(super) enum Way {
    /// No removal holds it. Nothing was awaited since that check.
    Clear,
    /// A removal gave the folder up: check the rest of the admission again.
    Waited,
    /// A removal has it, or has deleted it.
    Refused,
}

/// The real folder `cwd` names, also when it, or folders above it, are gone.
pub(super) async fn real(cwd: &str) -> PathBuf {
    let cwd = Path::new(cwd);
    for above in cwd.ancestors() {
        if let Some(real) = momo_base::fs::disk::real(above).await {
            return match cwd.strip_prefix(above) {
                Ok(rest) if rest != Path::new("") => real.join(rest),
                _ => real,
            };
        }
    }
    cwd.into()
}

/// Whether `path` is an empty folder a removal left behind, now or before a relaunch (`file` keeps them).
fn left_empty(left: &[left_behind::Entry], path: &Path) -> bool {
    left.iter()
        .any(|entry| momo_base::paths::same_folder(Path::new(&entry.path), path))
        && left_behind::is_empty_folder(path)
}

/// Whether a removal holds `path` itself.
pub(super) fn held(ctx: &Ctx, path: &Path) -> bool {
    ctx.with(|p| {
        p.desktop
            .as_ref()
            .is_some_and(|d| d.removing.held.contains_key(path))
    })
}

pub(super) async fn way(ctx: &Ctx, cwd: &str) -> Way {
    let left = match left_behind::file() {
        Some(file) => blocking(move || left_behind::list(&file))
            .await
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let none = || {
        ctx.with(|p| p.desktop.as_ref().is_none_or(|d| d.removing.is_empty()))
            && !disk::restoring_any()
    };
    if left.is_empty() && none() {
        return Way::Clear;
    }
    let path = real(cwd).await;
    if left_empty(&left, &path) {
        return Way::Refused;
    }
    let holds =
        |root: &Path| crate::disk::cleanup_holds(&root.to_string_lossy(), &path.to_string_lossy());
    // The last removal that deleted the folder when it was seen to be there again.
    let mut seen = 0;
    loop {
        if let Some(restore) = disk::restoring(&path) {
            let ended = tokio::time::timeout(YIELD_WAIT, restore.wait()).await;
            return if ended.is_ok() {
                Way::Waited
            } else {
                Way::Refused
            };
        }
        let (fence, deleted, left) = ctx.with(|p| {
            let Some(desktop) = &p.desktop else {
                return (None, 0, false);
            };
            let fences = &desktop.removing;
            let held = fences.held.iter().find(|(root, _)| holds(root));
            let deleted = || fences.deleted.iter().filter(|(root, _)| holds(root));
            (
                held.map(|(_, fence)| fence.clone()),
                deleted().map(|(_, gone)| gone.removal).max().unwrap_or(0),
                deleted().any(|(_, gone)| gone.left),
            )
        });
        if let Some(fence) = fence {
            let released = fence.want()
                && tokio::time::timeout(YIELD_WAIT, fence.released())
                    .await
                    .is_ok();
            return if released { Way::Waited } else { Way::Refused };
        }
        if deleted <= seen {
            return Way::Clear;
        }
        if !tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_dir())
            || left && left_behind::is_empty_folder(&path)
        {
            return Way::Refused;
        }
        seen = deleted;
    }
}

/// Whether an open waits for the removal of `path` to give it up.
#[cfg(test)]
pub(super) fn wanted(ctx: &Ctx, path: &Path) -> bool {
    ctx.with(|p| {
        let fence = p.desktop.as_ref()?.removing.held.get(path)?;
        Some(fence.state.load(SeqCst) == WANTED)
    }) == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_open_and_a_removal_never_both_get_the_folder() {
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let path = momo_base::fs::disk::real(profile.path()).await.unwrap();
        let fence =
            |ctx: &Ctx| ctx.with(|p| p.desktop.as_ref().unwrap().removing.held[&path].clone());
        // The open first: the removal keeps the folder, however often it asks, and a second open waits too.
        let claim = Claim::take(&ctx, &path, true).unwrap();
        let commit = claim.commit(|| false);
        assert!(fence(&ctx).want() && wanted(&ctx, &path));
        assert!(!commit() && !commit());
        assert!(fence(&ctx).want());
        let waiting = fence(&ctx).released();
        drop(claim);
        waiting.await;
        assert!(matches!(
            way(&ctx, &path.to_string_lossy()).await,
            Way::Clear
        ));

        // An open still on its way to the fence: the removal gives way, but does not wait for it.
        let asked = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let claim = Claim::take(&ctx, &path, true).unwrap();
        let commit = claim.commit({
            let asked = asked.clone();
            move || asked.load(SeqCst)
        });
        assert!(!commit());
        // The removal first: no open changes that any more, at the fence or on its way.
        asked.store(false, SeqCst);
        assert!(commit());
        asked.store(true, SeqCst);
        assert!(!fence(&ctx).want());
        assert!(commit());
        drop(claim);

        // A removal somebody asked for yields to nobody.
        let claim = Claim::take(&ctx, &path, false).unwrap();
        assert!(!fence(&ctx).want());
        assert!(claim.commit(|| true)());
        assert!(matches!(
            way(&ctx, &path.to_string_lossy()).await,
            Way::Refused
        ));
    }

    async fn refused(ctx: &Ctx, path: &Path) -> bool {
        matches!(way(ctx, &path.to_string_lossy()).await, Way::Refused)
    }

    /// F26: on Windows git empties a removed worktree and cannot delete the folder a process still holds. An open that
    /// saw the folder must not take the empty rest for the worktree.
    #[tokio::test]
    async fn an_empty_folder_a_removal_left_behind_is_no_worktree_to_open() {
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let root = momo_base::fs::disk::real(profile.path()).await.unwrap();
        let tree = root.join("tree");
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(tree.join(".git"), "gitdir: elsewhere").unwrap();
        // Kept by git: nothing went.
        drop(Claim::take(&ctx, &tree, false).unwrap());
        assert!(!refused(&ctx, &tree).await);

        let claim = Claim::take(&ctx, &tree, false).unwrap();
        std::fs::remove_file(tree.join(".git")).unwrap();
        drop(claim);
        assert!(refused(&ctx, &tree).await);
        assert!(refused(&ctx, &tree).await, "however often it asks");
        // Somebody uses the folder again.
        std::fs::write(tree.join("notes"), "mine").unwrap();
        assert!(!refused(&ctx, &tree).await);

        // After a relaunch only the file knows.
        let left = [left_behind::Entry {
            path: tree.to_string_lossy().into_owned(),
            primary: root.to_string_lossy().into_owned(),
        }];
        assert!(!left_empty(&left, &tree));
        std::fs::remove_file(tree.join("notes")).unwrap();
        assert!(left_empty(&left, &tree));
        assert!(!left_empty(&left, &root));
    }

    /// F33: an open saw `target/debug`, and disk care deleted it before the open came to the fence.
    #[tokio::test]
    async fn an_open_in_a_folder_disk_care_deleted_inside_a_checkout_is_refused() {
        let (profile, ctx) = crate::pool::desktop_resume::test_desktop_without_omp();
        let tree = momo_base::fs::disk::real(profile.path()).await.unwrap();
        let debug = tree.join("target/debug");
        std::fs::create_dir_all(&debug).unwrap();
        let claim = Claim::take(&ctx, &tree, false).unwrap().inside();
        assert!(refused(&ctx, &debug).await);
        std::fs::remove_dir_all(tree.join("target")).unwrap();
        drop(claim);
        assert!(refused(&ctx, &debug).await);
        assert!(!refused(&ctx, &tree).await, "the checkout is still there");
        std::fs::create_dir_all(&debug).unwrap();
        assert!(!refused(&ctx, &debug).await, "built again");
    }
}
