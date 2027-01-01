//! Open the reserved entry's local lane with the mirror's resolved launch inputs.
//! The connection stays attached until exit, just like a standalone or hosted lane.

use serde::Deserialize;
use serde_json::{Value, json};

use super::state::{Ctx, Entry};
use crate::server::{Answer, Call, Fault};
use crate::sidecar::PoolLaunch;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Owner {
    pool: u64,
    pool_tab: String,
    bot: bool,
}

pub(crate) fn open_local_lane(call: Call) -> Answer {
    let runtime = tokio::runtime::Handle::current();
    Box::pin(async move {
        let owner: Owner = call.params()?;
        let launch = PoolLaunch::from_call(&call, owner.bot)?;
        let exited = super::on_pool(Some(owner.pool), move |ctx| {
            Box::pin(async move {
                let closed = || Fault::new("tab_closed", "The local tab no longer owns this lane");
                ctx.ok_or_else(closed)?.with(|pool| {
                    let entry = pool
                        .entry_mut(&owner.pool_tab)
                        .filter(|entry| {
                            entry.device.is_none()
                                && !entry.hosted_view
                                && entry.page.lane.as_deref() == Some(launch.lane_id())
                        })
                        .ok_or_else(closed)?;
                    // Install the inbox in the same hub turn as admission. The lane's IO
                    // and child tasks stay on the calling server's runtime.
                    let _runtime = runtime.enter();
                    let (lane, exited) = launch.open(call.events)?;
                    entry.local_lane = Some(lane);
                    Ok::<_, Fault>(exited)
                })
            })
        })
        .await??;
        exited.await
    })
}

/// Equivalent to main's settledStart: the command waits up to a minute,
/// independently of its own RPC deadline. Losing interest never stops the omp.
pub(super) const START_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

pub(super) struct Starting {
    tab: String,
    lane: Option<String>,
    seq: u64,
    done: tokio::sync::watch::Receiver<()>,
}

impl Entry {
    pub(super) fn is_starting(&self) -> bool {
        matches!(self.status.as_str(), "starting" | "restarting")
    }

    pub(super) fn command_start(&mut self) -> Option<Starting> {
        if !self.is_starting() {
            return None;
        }
        let done = self
            .starting
            .get_or_insert_with(|| tokio::sync::watch::Sender::new(()))
            .subscribe();
        Some(Starting {
            tab: self.tab_id.clone(),
            lane: self.page.lane.clone(),
            seq: self.seq,
            done,
        })
    }
}

impl Starting {
    /// Resolve the original tab even if the window now has a different active
    /// tab. A reused id or a detached viewer cannot reach a new process.
    pub(super) async fn settle(mut self, ctx: &Ctx, win: i64) -> Result<(), Fault> {
        let _ = tokio::time::timeout(START_WAIT, self.done.changed()).await;
        let disconnected = || Fault::new("sidecar_not_connected", "Sidecar not connected");
        let ctx = super::ctx_of(ctx.out.id()).ok_or_else(disconnected)?;
        ctx.with(|pool| {
            let entry = pool
                .entry(&self.tab)
                .filter(|e| {
                    e.seq == self.seq
                        && (self.lane.is_none() || e.page.lane == self.lane)
                        && e.shown_in(win)
                        && e.device.is_none()
                        && !e.hosted_view
                        && e.local_lane.is_some()
                })
                .ok_or_else(disconnected)?;
            if entry.status == "ready" {
                Ok(())
            } else if entry.is_starting() {
                Err(Fault::new(
                    "sidecar_not_ready",
                    format!("Sidecar not ready ({})", entry.status),
                ))
            } else {
                Err(disconnected())
            }
        })
    }
}

/// A desktop restart addresses the selected entry, including a hosted view or paired tab.
/// The same ordered restart hook reaches its mirror when it has no local inbox.
pub(crate) async fn ipc_restart(
    win: i64,
    tab: Option<String>,
    session: Option<String>,
) -> Result<bool, Fault> {
    super::on_pool(None, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else {
                return Ok(false);
            };
            let target = ctx.with(|pool| {
                Ctx::entry_for_window(pool, win, tab.as_deref()).map(|entry| {
                    (
                        entry.tab_id.clone(),
                        session.or_else(|| entry.session_file.clone()),
                    )
                })
            });
            let Some((tab, file)) = target else {
                return Ok(false);
            };
            ctx.start_or_restart(&tab, "restart", file).await?;
            Ok(true)
        })
    })
    .await?
}

impl Ctx {
    /// A live local mirror reserves its place among outstanding commands and retires its RPC
    /// handle synchronously. The pool keeps the inbox across that callback, including a nested close.
    pub(super) async fn start_or_restart(
        &self,
        tab: &str,
        action: &str,
        file: Option<String>,
    ) -> Result<(), Fault> {
        let bound = self.with(|pool| {
            let entry = pool.entry(tab)?;
            Some((entry.page.lane.clone()?, entry.local_lane.clone()?))
        });
        let mut params = json!({"tab": tab, "sessionFile": file});
        if let Some((id, _)) = &bound {
            params["lane"] = json!(id);
        }
        let receipt = self.ask(action, params).await?;
        if let Some(seq) = receipt.as_u64()
            && let Some((id, lane)) = bound
        {
            lane.restart(&id, seq, file);
        }
        Ok(())
    }

    /// The mirror reserves a numbered stop after its last command (including whenExited).
    /// A release that overtakes the open settles those waiters and bars the late launch.
    pub(super) fn dispose_lane(&self, entry: &mut Entry, stop: Option<&Value>) {
        let Some(id) = entry.page.lane.take() else {
            return;
        };
        super::page::forget_lane(self.out.id(), &entry.tab_id, &id);
        // dispose_lane runs inside a mutable pool borrow, including teardown.
        // Apply the close on the next hub turn, pinned to the detached lane.
        let ctx = self.clone();
        let detached = id.clone();
        super::spawn(async move { super::desktop_slot::closed(&ctx, &detached) });
        let Some(stop) = stop else {
            // Even a failed mirror callback must release the detached entry's own process.
            if let Some(lane) = entry.local_lane.take() {
                lane.shutdown();
            } else {
                crate::sidecar::cancel_unopened(&id);
            }
            return;
        };
        if stop["lane"].as_str() != Some(&id) {
            return;
        }
        if let (Some(seq), Some(grace)) = (stop["seq"].as_u64(), stop["stdinGraceMs"].as_u64()) {
            match entry.local_lane.take() {
                Some(lane) => lane.dispose(&id, seq, grace, stop["quitting"] == true),
                None => crate::sidecar::cancel_unopened(&id),
            }
        }
    }
}
