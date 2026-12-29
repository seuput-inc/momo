//! The window and agent IPC closes. A host or lane reply may interleave with other hub work;
//! a reply only authorizes removal of the entry the close began with.

use serde_json::{Value, json};

use super::routes::target_changed;
use super::{AutoCloseTurn, Ctx, FileEditGuard, on_pool};
use crate::server::{Fault, Scope};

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
    /// An unrestricted window close initiated by the person, never agent cleanup.
    Person,
    /// The window's own local tab, with no session saved and nothing running.
    Unsaved,
    /// A tab no other window and no paired device has open, checked in the step that removes it.
    Unviewed,
}

/// How a tab is closed.
pub(crate) struct CloseHow {
    /// The turn an automatic close read (`AutoCloseTurn`).
    pub expected: Option<Value>,
    /// The paired page whose unsaved edits keep the tab (`FileEditGuard`).
    pub unless_dirty: Option<Value>,
    pub reject_if_busy: bool,
    pub only: Only,
    /// The session the close was asked for (`Ctx::expect_session`): the tab stays, with `target_changed`, once it goes
    /// on in another one. A person closes the tab itself, whatever it holds.
    pub session: Option<u64>,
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
    let how = CloseHow {
        expected,
        unless_dirty,
        reject_if_busy,
        only,
        session: None,
    };
    on_pool(id, move |ctx| {
        Box::pin(async move {
            match ctx {
                Some(ctx) => ctx.close_tab(win, &tab, how).await,
                None => Ok(TabClose::Refused),
            }
        })
    })
    .await?
}

impl Ctx {
    /// Closes `tab` for `win`. The checks of `how` hold in the step that removes the tab, and `session` also before
    /// each step that cannot be taken back: the stop, the omp's end and the removal of a worktree the tab owns.
    pub(in crate::pool) async fn close_tab(
        &self,
        win: i64,
        tab: &str,
        how: CloseHow,
    ) -> Result<TabClose, Fault> {
        let CloseHow {
            expected,
            unless_dirty,
            reject_if_busy,
            only,
            session,
        } = how;
        // One step decides that the tab still holds the session and takes the scope that ends with it.
        let scope = match session {
            Some(session) => self
                .with(|pool| {
                    pool.entry(tab)
                        .filter(|e| e.in_session(session))
                        .map(|e| e.session_scope.clone())
                })
                .ok_or_else(target_changed)?,
            None => Scope::detached(),
        };
        let Some((seq, owner, remote, lane)) = self.with(|pool| {
            let entry = pool.entry(tab).filter(|e| e.shown_in(win))?;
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
                if expected.is_none() && self.detach_viewer(win, tab).await? {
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
        let held = || self.with(|p| p.entry(tab).is_some_and(|e| e.seq == seq));
        // Every step after an await: a tab that began to go on in another session is no longer this close's.
        let current = || self.out.open() && held() && !scope.cancelled();
        let refused = || {
            if session.is_some() && scope.cancelled() && held() {
                Err(target_changed())
            } else {
                Ok(TabClose::Refused)
            }
        };
        if self.out.id() == super::DESKTOP
            && lane.is_some()
            && matches!(only, Only::Any | Only::Person)
            && turn.is_none()
            && guard.is_none()
            && !reject_if_busy
        {
            super::desktop_worktree::close(self, tab, win, seq, scope.clone()).await;
            if !current() {
                // Gone: the worktree's own close took it.
                return if held() && scope.cancelled() {
                    refused()
                } else {
                    Ok(TabClose::Released)
                };
            }
        } else if let Some(lane) = lane
            && let Some(settings) = crate::sidecar::worktree_lifecycle_settings(&lane).await
            && current()
        {
            // The lifecycle owns the worktree in main. This push precedes dispose on the same hub connection.
            self.push(&json!({"k": "worktreeExitSettings", "tab": tab, "settings": settings}));
        }
        let host_close = remote && (turn.is_some() || reject_if_busy);
        if host_close
            && !self
                .close_on_host(tab, seq, turn.as_ref(), guard.as_ref(), only, &scope)
                .await
        {
            return refused();
        }
        // The host already closed the tab it holds: its mirror here goes, whatever it names by now.
        let session = session.filter(|_| !host_close);
        if !self.out.open()
            || !held()
            || (session.is_some() && scope.cancelled())
            || (only == Only::Unsaved
                && !self.with(|p| {
                    p.entry(tab)
                        .is_some_and(|e| e.session_file.is_none() && !e.reject_close_busy())
                }))
        {
            return refused();
        }
        // release_entry enters the router-locked removal before its first await. After an idle host ACK
        // the host's decision stands even if the mirror still reads busy.
        let Some(win) = self
            .release_checked(
                tab,
                turn,
                guard.as_ref(),
                reject_if_busy && !host_close,
                only,
                session,
            )
            .await?
        else {
            return refused();
        };
        self.notify_window_tabs_changed(win).await?;
        Ok(TabClose::Released)
    }

    /// A guarded close can arrive while the device tab is opening. Wait for this entry's binding
    /// and recheck the turn before sending anything the host cannot undo.
    async fn close_on_host(
        &self,
        tab: &str,
        seq: u64,
        turn: Option<&AutoCloseTurn>,
        guard: Option<&FileEditGuard>,
        only: Only,
        scope: &Scope,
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
            || scope.cancelled()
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
