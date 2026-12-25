//! Match resource readings to the local pool. Node supplies hosted labels and the live process tag ledger.
use crate::procs::workspaces::WorkspaceReport;
use momo_base::relock::Relock;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::OnceCell;

use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Scope};

pub(crate) enum PoolRequest {
    MemoryTabs,
    GiveBack(String),
    SleepWorkspace(String),
}

pub(super) fn register(registry: &mut Registry) {
    momo_base::handle!(registry, "procs.workspaceFootprints", |call| async move {
        let local = crate::pool::ipc_resources(PoolRequest::MemoryTabs).await?;
        crate::procs::workspaces::workspace_footprints(call, local).await
    });
}

/// Coalesce simultaneous window reads, keeping no sample after the last reader goes away.
async fn local_read(ctx: IpcContext, view: &Value) -> Value {
    type Reading = OnceCell<Option<WorkspaceReport>>;
    static CURRENT: Mutex<Weak<Reading>> = Mutex::new(Weak::new());
    let current = {
        let mut slot = CURRENT.relock();
        slot.upgrade().unwrap_or_else(|| {
            let reading = Arc::new(Reading::new());
            *slot = Arc::downgrade(&reading);
            reading
        })
    };
    let report = current
        .get_or_init(|| async {
            let facts = crate::procs::ipc::workspace_facts(ctx).await.ok()?;
            let scope = Scope::detached();
            let measure = async {
                let tabs = crate::pool::ipc_resources(PoolRequest::MemoryTabs).await?;
                crate::procs::workspaces::measure(facts, tabs, scope.clone()).await
            };
            match tokio::time::timeout(std::time::Duration::from_secs(15), measure).await {
                Ok(result) => result.ok(),
                Err(_) => {
                    scope.cancel();
                    None
                }
            }
        })
        .await;
    match report {
        None => Value::Null,
        Some(report) if view == "workspaces" => json!(report),
        Some(report) => report.machine(view["detail"] == true),
    }
}

pub(crate) fn read(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(view) = args.first()
            && (view == "workspaces"
                || (view["machine"] == true
                    && momo_remote::remote::devices::machine::device(view.get("device")).is_none()))
        {
            return Ok(Some(local_read(ctx, view).await));
        }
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

/// An action on a paired computer's row runs there: its processes, tabs and terminals are its own. Null from it never
/// reads as done.
async fn there(host: &str, method: &str, params: Value) -> Result<Value, Fault> {
    // Ending a session's processes may take 30 seconds on the host.
    momo_remote::remote::devices::host_call::request(host, method, params, Some(40_000))
        .await
        .map_err(|fault| match fault.code.as_ref() {
            "unsupported" => Fault::new(
                "remote",
                "That computer's Momo cannot do this yet. Update Momo on it, then try again.",
            ),
            _ => fault,
        })
}

pub(crate) fn act(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if let Some(host) = momo_remote::remote::devices::machine::device(args.get(1)) {
        let (host, action) = (host.to_owned(), args[0].clone());
        return Box::pin(async move {
            let done = there(&host, "host.resources.act", json!({"action":action})).await;
            Ok(Some(match done {
                Ok(report) if report["kind"].is_string() => report,
                Ok(_) => json!({"kind":"failed","message":"The paired computer did not answer."}),
                Err(err) => json!({"kind":"failed","message":err.message}),
            }))
        });
    }
    if let Some(action) = args.first()
        && action["kind"] == "sleep"
        && let Some(path) = action["path"].as_str().filter(|s| !s.is_empty())
    {
        let request = PoolRequest::SleepWorkspace(path.into());
        return Box::pin(async move {
            Ok(Some(match crate::pool::ipc_resources(request).await {
                Ok(mut report) => {
                    report["kind"] = json!("slept");
                    report
                }
                Err(err) => json!({"kind":"failed","message":err.message}),
            }))
        });
    }
    crate::procs::ipc::ipc_resources_act(ctx, args)
}

pub(crate) fn give_back(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(host) = momo_remote::remote::devices::machine::device(args.get(1)) {
            let params = json!({"tabId":args[0]});
            return there(host, "host.resources.giveBack", params)
                .await
                .map(Some);
        }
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
