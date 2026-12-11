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

/// A desktop restart addresses the selected entry, including a hosted view or paired tab.
/// The same ordered restart hook reaches its mirror when it has no local inbox.
pub(crate) async fn ipc_restart(
    win: i64,
    tab: Option<String>,
    session: Option<String>,
    include_external: bool,
) -> Result<bool, Fault> {
    super::on_pool(None, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = super::page_pool(ctx, None).await? else {
                return Ok(false);
            };
            let target = ctx.with(|pool| {
                Ctx::entry_for_window(pool, win, tab.as_deref())
                    .filter(|entry| {
                        include_external || (entry.device.is_none() && !entry.hosted_view)
                    })
                    .map(|entry| {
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
