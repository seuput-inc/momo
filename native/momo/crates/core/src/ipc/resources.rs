//! Match resource readings to the local pool. Node supplies hosted labels and the live process tag ledger.
use serde_json::{Value, json};

use crate::ipc::{Handled, IpcContext};
use crate::server::{Registry, Scope};

pub(crate) enum PoolRequest {
    MemoryTabs,
    GiveBack(String),
}

pub(super) fn register(registry: &mut Registry) {
    momo_base::handle!(registry, "procs.workspaceFootprints", |call| async move {
        let local = crate::pool::ipc_resources(PoolRequest::MemoryTabs).await?;
        crate::procs::workspaces::workspace_footprints(call, local).await
    });
}

pub(super) fn read(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let mut answer = crate::procs::ipc::ipc_resources_read(ctx, args).await?;
        // Only the default (session board) view returns an array. The tag owner has rechecked that its rows are live.
        if let Some(Value::Array(rows)) = &mut answer
            && !rows.is_empty()
        {
            let tabs = crate::pool::ipc_resources(PoolRequest::MemoryTabs).await?;
            for row in rows {
                if let Some(pid) = row["ompPid"].as_u64()
                    && let Some(tab) = tabs
                        .as_array()
                        .and_then(|tabs| tabs.iter().find(|t| t["pid"].as_u64() == Some(pid)))
                {
                    row["tabId"] = tab["tabId"].clone();
                    row["quiet"] = tab["quiet"].clone();
                }
            }
        }
        Ok(answer)
    })
}

pub(super) fn give_back(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some(tab) = args.first().and_then(Value::as_str) else {
            return Ok(Some(json!("busy")));
        };
        Ok(Some(
            crate::pool::ipc_resources(PoolRequest::GiveBack(tab.to_owned())).await?,
        ))
    })
}

/// As in the memory watch client, a missing or late process sample refuses manual release.
pub(crate) async fn can_give_back(row: &Value) -> bool {
    let Ok(tab) = serde_json::from_value(row.clone()) else {
        return false;
    };
    let timeout = std::time::Duration::from_secs(4);
    tokio::time::timeout(
        timeout,
        crate::memory::hibernate::can_give_back(&tab, 4000, Scope::detached()),
    )
    .await
    .is_ok_and(|result| result.unwrap_or(false))
}
