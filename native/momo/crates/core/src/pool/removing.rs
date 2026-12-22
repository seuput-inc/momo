//! The fence between removing a worktree and opening a tab in it. A removal claims its real folder, and an open that
//! finds the claim is refused. A retired worker's removal is different: nobody asked for it, and the open it would
//! refuse is for the very session it is about to delete. So its claim yields until git deletes the folder:
//!
//! - `Yielding` → `Wanted`: an open came first. The removal's `commit` fails, it keeps the worktree and lets go, and
//!   the open, which waited for that, goes on.
//! - `Yielding` → `Committed`: git deletes the folder now. An open is refused, as by any other removal.
//!
//! One compare-and-swap decides, so never both.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering::SeqCst};
use std::time::Duration;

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

pub(super) type Fences = HashMap<PathBuf, Fence>;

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
    _held: watch::Sender<()>,
}

impl Claim {
    /// None while another removal holds `path`. `yields`: opens win until `commit`.
    pub(super) fn take(ctx: &Ctx, path: &Path, yields: bool) -> Option<Claim> {
        let state = Arc::new(AtomicU8::new(if yields { YIELDING } else { COMMITTED }));
        let (sender, held) = watch::channel(());
        let fence = Fence {
            state: state.clone(),
            held,
        };
        ctx.with(|pool| {
            let fences = &mut pool.desktop.as_mut()?.removing;
            if fences.contains_key(path) {
                return None;
            }
            fences.insert(path.into(), fence);
            Some(())
        })?;
        Some(Claim {
            ctx: ctx.clone(),
            path: path.into(),
            state,
            _held: sender,
        })
    }

    /// The removal's last word before it changes anything: false once an open wants the folder. From true on, opens
    /// are refused. Shared with git's removal, which runs off the pool's thread.
    pub(super) fn commit(&self) -> impl Fn() -> bool + Send + Sync + 'static {
        let state = self.state.clone();
        move || {
            let was = state.compare_exchange(YIELDING, COMMITTED, SeqCst, SeqCst);
            matches!(was, Ok(_) | Err(COMMITTED))
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.ctx.with(|pool| {
            if let Some(desktop) = &mut pool.desktop {
                desktop.removing.remove(&self.path);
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
    /// A removal has it.
    Refused,
}

pub(super) async fn way(ctx: &Ctx, cwd: &str) -> Way {
    let none = || ctx.with(|p| p.desktop.as_ref().is_none_or(|d| d.removing.is_empty()));
    if none() {
        return Way::Clear;
    }
    let path = momo_base::fs::disk::real(cwd)
        .await
        .unwrap_or_else(|| cwd.into());
    let fence = ctx.with(|p| {
        let fences = &p.desktop.as_ref()?.removing;
        let path = path.to_string_lossy();
        fences
            .iter()
            .find(|(root, _)| crate::disk::cleanup_holds(&root.to_string_lossy(), &path))
            .map(|(_, fence)| fence.clone())
    });
    let Some(fence) = fence else {
        return Way::Clear;
    };
    if !fence.want()
        || tokio::time::timeout(YIELD_WAIT, fence.released())
            .await
            .is_err()
    {
        return Way::Refused;
    }
    Way::Waited
}
