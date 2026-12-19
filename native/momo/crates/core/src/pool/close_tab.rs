//! The window and agent IPC closes. A host or lane reply may interleave with other hub work;
//! a reply only authorizes removal of the entry the close began with.

use serde_json::{Value, json};

use super::{AutoCloseTurn, Ctx, FileEditGuard, on_pool};
use crate::server::Fault;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TabClose {
    Refused,
    Left,
    Released,
}

/// What the tab must still be when the close removes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Only {
    /// Whatever the close names.
    Any,
    /// The window's own local tab, with no session saved and nothing running.
    Unsaved,
    /// A tab no other window and no paired device has open, checked in the step that removes it.
    Unviewed,
}

pub(crate) async fn ipc_close_tab(
    id: Option<u64>,
    win: i64,
    tab: String,
    expected: Option<Value>,
    unless_dirty: Option<Value>,
    reject_if_busy: bool,
    only: Only,
) -> Result<TabClose, Fault> {
    on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else {
                return Ok(TabClose::Refused);
            };
            let Some((seq, owner, remote, lane)) = ctx.with(|pool| {
                let entry = pool.entry(&tab).filter(|e| e.shown_in(win))?;
                let lane = entry
                    .page
                    .lane
                    .as_ref()
                    .filter(|_| entry.owns_worktree && !entry.hosted_view)
                    .cloned();
                Some((entry.seq, entry.win_id, entry.device.is_some(), lane))
            }) else {
                return Ok(TabClose::Refused);
            };
            if only == Only::Unsaved && (remote || owner != win) {
                return Ok(TabClose::Refused);
            }
            if owner != win {
                return Ok(
                    if expected.is_none() && ctx.detach_viewer(win, &tab).await? {
                        TabClose::Left
                    } else {
                        TabClose::Refused
                    },
                );
            }

            let turn = match expected.as_ref().map(AutoCloseTurn::parse) {
                Some(None) => return Ok(TabClose::Refused),
                parsed => parsed.flatten(),
            };
            let guard = match unless_dirty.as_ref().map(FileEditGuard::parse) {
                Some(None) => return Ok(TabClose::Refused),
                parsed => parsed.flatten(),
            };
            let current =
                || ctx.out.open() && ctx.with(|p| p.entry(&tab).is_some_and(|e| e.seq == seq));
            if ctx.out.id() == super::DESKTOP
                && lane.is_some()
                && only == Only::Any
                && turn.is_none()
                && guard.is_none()
                && !reject_if_busy
            {
                super::desktop_worktree::close(&ctx, &tab, win, seq).await;
                if !current() {
                    return Ok(TabClose::Released);
                }
            } else if let Some(lane) = lane
                && let Some(settings) = crate::sidecar::worktree_lifecycle_settings(&lane).await
                && current()
            {
                // The lifecycle owns the worktree in main. This push precedes dispose on the same hub connection.
                ctx.push(&json!({"k": "worktreeExitSettings", "tab": tab, "settings": settings}));
            }
            let host_close = remote && (turn.is_some() || reject_if_busy);
            if host_close
                && !ctx
                    .close_on_host(&tab, seq, turn.as_ref(), guard.as_ref(), only)
                    .await
            {
                return Ok(TabClose::Refused);
            }
            if !current()
                || (only == Only::Unsaved
                    && !ctx.with(|p| {
                        p.entry(&tab)
                            .is_some_and(|e| e.session_file.is_none() && !e.reject_close_busy())
                    }))
            {
                return Ok(TabClose::Refused);
            }
            // release_tab enters the router-locked removal before its first await. After an idle host ACK
            // the host's decision stands even if the mirror still reads busy.
            if ctx
                .release_tab(
                    &tab,
                    turn,
                    guard.as_ref(),
                    reject_if_busy && !host_close,
                    only == Only::Unviewed,
                )
                .await?
            {
                Ok(TabClose::Released)
            } else {
                Ok(TabClose::Refused)
            }
        })
    })
    .await?
}

impl Ctx {
    /// A guarded close can arrive while the device tab is opening. Wait for this entry's binding
    /// and recheck the turn before sending anything the host cannot undo.
    async fn close_on_host(
        &self,
        tab: &str,
        seq: u64,
        turn: Option<&AutoCloseTurn>,
        guard: Option<&FileEditGuard>,
        only: Only,
    ) -> bool {
        let Some(mut opening) = self.with(|p| {
            p.entry(tab)?
                .remote_handle
                .as_ref()
                .map(|tx| tx.subscribe())
        }) else {
            return false;
        };
        let handle = match opening.wait_for(Option::is_some).await {
            Ok(ready) => ready.expect("waited for the handle"),
            Err(_) => return false,
        };
        if !self.out.open()
            || !self.with(|p| {
                p.entry(tab).is_some_and(|e| {
                    e.seq == seq
                        && turn.is_none_or(|t| p.can_release(e, t))
                        && (only != Only::Unviewed || e.unviewed())
                })
            })
        {
            return false;
        }
        let Ok(host) = crate::remote::devices::tabs::entry_tab(handle) else {
            return false;
        };
        let Some(turn) = turn else {
            return host.close_host_if_idle().await;
        };
        let send = || Some(host.close_host_turn(turn.host.as_ref().map(|h| json!(h))));
        let reply = match guard {
            Some(g) => crate::web::router::unless_dirty(g.host, &g.device, tab, send),
            None => send(),
        };
        match reply {
            Some(reply) => reply.await,
            None => false,
        }
    }
}
