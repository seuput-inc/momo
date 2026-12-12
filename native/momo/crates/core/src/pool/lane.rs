//! Open the reserved entry's local lane with the mirror's resolved launch inputs.
//! The connection stays attached until exit, just like a standalone or hosted lane.

use serde::{Deserialize, Serialize};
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
const START_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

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
                        && e.page.lane == self.lane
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

/// A local page's turn is protected from close and delete before main starts its async
/// quota, attachment and typed-message checks. The ticket never travels through the page.
#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct TurnTicket {
    pool: u64,
    win: i64,
    pub tab: String,
    token: u64,
}

pub(crate) async fn reserve_turn(
    id: Option<u64>,
    win: i64,
    tab: Option<String>,
) -> Result<Option<TurnTicket>, Fault> {
    super::on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else { return Ok(None) };
            let reserved = ctx.with(|pool| {
                let entry = Ctx::entry_for_window(pool, win, tab.as_deref())?;
                if entry.device.is_some()
                    || entry.hosted_view
                    || entry.local_lane.is_none()
                    || (entry.status != "ready" && !entry.is_starting())
                {
                    return None;
                }
                let tab = entry.tab_id.clone();
                let entry = pool.entry_mut(&tab)?;
                let token = entry.tracking.run.begin_pending_start();
                let ticket = TurnTicket {
                    pool: ctx.out.id(),
                    win,
                    tab,
                    token,
                };
                Some((ticket, entry.command_start()))
            });
            let Some((ticket, startup)) = reserved else {
                return Ok(None);
            };
            if let Some(startup) = startup
                && let Err(error) = startup.settle(&ctx, win).await
            {
                ticket.clear(&ctx, true);
                return Err(error);
            }
            Ok(Some(ticket))
        })
    })
    .await?
}

/// A cancelled caller must not clear a turn that already reached the lane. A known
/// refusal (including a slash command handled without an agent) releases its own token.
impl TurnTicket {
    pub async fn finish(&self, refused: bool) -> Result<(), Fault> {
        let ticket = self.clone();
        super::on_pool(Some(self.pool), move |ctx| {
            Box::pin(async move {
                if let Some(ctx) = ctx {
                    ticket.clear(&ctx, refused);
                }
            })
        })
        .await
    }

    fn clear(&self, ctx: &Ctx, refused: bool) {
        ctx.with(|pool| {
            if let Some(entry) = pool.entry_mut(&self.tab) {
                let run = &mut entry.tracking.run;
                if run
                    .pending_starts
                    .get(&self.token)
                    .is_some_and(|start| refused || !start.dispatched)
                {
                    run.cancel_pending_start(self.token);
                }
            }
        });
    }
}

pub(crate) fn submit_turn(call: Call) -> Answer {
    Box::pin(async move {
        #[derive(Deserialize)]
        struct Owner {
            turn: TurnTicket,
        }
        let mut command = crate::sidecar::PoolTurn::parse(&call)?;
        let Owner { turn } = call.params()?;
        let scope = call.scope.clone();
        let command = super::on_pool(Some(turn.pool), move |ctx| {
            Box::pin(async move {
                if scope.cancelled() {
                    return Err(Fault::cancelled());
                }
                let refused = || Fault::new("sidecar_not_connected", "Sidecar disconnected");
                let ctx = ctx.ok_or_else(refused)?;
                ctx.with(|pool| {
                    let entry = pool
                        .entry_mut(&turn.tab)
                        .filter(|e| {
                            e.shown_in(turn.win)
                                && e.device.is_none()
                                && !e.hosted_view
                                && e.page.lane.as_deref() == Some(command.lane_id())
                                && e.tracking
                                    .run
                                    .pending_starts
                                    .get(&turn.token)
                                    .is_some_and(|start| !start.dispatched)
                        })
                        .ok_or_else(refused)?;
                    let lane = entry.local_lane.as_ref().ok_or_else(refused)?;
                    entry
                        .tracking
                        .run
                        .dispatch_pending_start(turn.token, Some(command.request_id.clone()));
                    command.submit(lane);
                    Ok::<_, Fault>(command)
                })
            })
        })
        .await??;
        command.answered(call.scope).await
    })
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
                Some(lane) => lane.dispose(&id, seq, grace),
                None => crate::sidecar::cancel_unopened(&id),
            }
        }
    }
}
