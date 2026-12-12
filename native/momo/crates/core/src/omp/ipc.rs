//! Direct core IPC handlers for paired-host updates (`host-desktop:*`, `host-omp-update:*`) and bridge health
//! (`bridge-health:get`, `bridge-health:take`) (6 channels, H(c), routed `tauri-shell -> momo-core`).
//!
//! This computer's desktop state and its updater actions are the core's own (`app_update`, the prefs file). Main is
//! asked only for the bridge self-check it keeps. The pool and device service supply the restart guard.

use std::time::Duration;

use crate::app_update::page_call;
use crate::prefs;
use crate::remote::devices::{host_machine, machine};
use crate::tools::ipc as tools;
use serde_json::{Value, json};

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};

static BRIDGE_HEALTH_PORT: IpcPort = IpcPort::new(
    "bridge_health_unavailable",
    "Bridge health service is not connected",
);

pub(crate) fn register(registry: &mut Registry) {
    use crate::agent::cli_manager::ipc as cli;
    use crate::models::ipc as models;
    use crate::stats::ipc as stats;
    use host_machine::Input::*;

    // Only these methods run on the authenticated host link. The projection supplies no
    // destination argument, so the page handler always takes its local branch.
    host_machine::install(&[
        ("host.desktop.get", Read, ipc_host_desktop_get),
        (
            "host.desktop.update",
            Field("action"),
            ipc_host_desktop_update,
        ),
        ("host.ompUpdate.get", Read, ipc_host_omp_update_get),
        ("host.ompUpdate.now", Read, ipc_host_omp_update_now),
        ("host.bridgeHealth.get", Read, ipc_bridge_health_get),
        ("host.resources.get", Resources, crate::ipc::resources::read),
        (
            "launchProfile.get",
            Launch,
            prefs::ipc::ipc_get_launch_profile,
        ),
        (
            "launchProfile.update",
            LaunchUpdate,
            prefs::ipc::ipc_update_launch_profile,
        ),
        (
            "macPermissions.status",
            Read,
            crate::ipc::mac_permissions::status,
        ),
        (
            "macPermissions.request",
            Permission,
            crate::ipc::mac_permissions::request,
        ),
        ("host.cliTools.get", Read, cli::ipc_get_state),
        ("host.cliTools.run", Cli, run_cli),
        (
            "host.cliTools.setAutoUpdate",
            ToolsAutoUpdate,
            tools_auto_update,
        ),
        (
            "host.accountRotation.get",
            Read,
            models::ipc_account_rotation_get,
        ),
        (
            "host.accountRotation.set",
            Field("mode"),
            models::ipc_account_rotation_set,
        ),
        ("host.creditSpend.get", Read, models::ipc_credit_spend_get),
        (
            "host.creditSpend.set",
            Field("enabled"),
            models::ipc_credit_spend_set,
        ),
        ("host.localEngines.get", Read, models::ipc_local_engines_get),
        (
            "host.localEngines.set",
            Field("enabled"),
            models::ipc_local_engines_set,
        ),
        ("host.models.list", Read, models::ipc_providers_list),
        ("host.models.upsert", Provider, models::ipc_provider_upsert),
        ("host.models.delete", Delete, models::ipc_provider_delete),
        ("host.models.override", Override, models::ipc_override_set),
        (
            "host.modelSetup.pick.get",
            Read,
            stats::ipc_model_setup_pick_get,
        ),
        (
            "host.modelSetup.pick.set",
            Field("pick"),
            stats::ipc_model_setup_pick_set,
        ),
        ("host.stats.fetch", Stats, stats::ipc_stats_fetch),
    ]);
    registry.add("omp.bridgeHealthPort", |call| {
        BRIDGE_HEALTH_PORT.open_call(call)
    });
}

fn run_cli(ctx: IpcContext, args: Vec<Value>) -> Handled {
    use crate::agent::cli_manager::ipc as cli;
    let mut args = args.into_iter();
    match args.next().as_ref().and_then(Value::as_str) {
        Some("check") => cli::ipc_check(ctx, args.collect()),
        Some("install") => cli::ipc_install(ctx, args.collect()),
        Some("update") => cli::ipc_update(ctx, args.collect()),
        _ => Box::pin(async { Err(Fault::new("invalid_params", "Unknown CLI action")) }),
    }
}

fn tools_auto_update(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let write = prefs::ipc::ipc_set(ctx, args, None);
    Box::pin(async move { write.await.map(|(value, _)| value) })
}

fn peer_or(
    device: Option<&Value>,
    method: &'static str,
    params: Value,
    local: impl FnOnce() -> Handled,
) -> Handled {
    match machine::device(device).map(str::to_owned) {
        Some(host) => {
            Box::pin(async move { machine::request(&host, method, params).await.map(Some) })
        }
        None => local(),
    }
}

/// An install answers first, then restarts: the restart closes a paired device's link.
const INSTALL_DELAY: Duration = Duration::from_millis(500);

/// This computer's `HostDesktopState`: the running version, the updater's status, and the theme and language.
async fn desktop_state(ctx: IpcContext) -> Result<Value, Fault> {
    let version = page_call("version", Value::Null).await?;
    let update = page_call("status", Value::Null).await?;
    let appearance = prefs::ipc::with_file(ctx, |file| {
        let text = |key| -> Result<Value, Fault> {
            Ok(prefs::get(file, key)?
                .filter(Value::is_string)
                .unwrap_or(Value::Null))
        };
        Ok(json!({"themeName": text("themeName")?, "language": text("language")?}))
    })
    .await?;
    Ok(json!({"version": version, "update": update, "appearance": appearance}))
}

/// Whether `install` can restart into what is downloaded: relaunch or automatic mode, never the macOS manual image
/// (someone at the Mac drags it) and never a local build (only a click on this computer switches to one).
fn restartable(status: &Value) -> bool {
    status["state"] == "downloaded"
        && matches!(status["mode"].as_str(), Some("relaunch" | "automatic"))
        && status["local"] != true
}

async fn desktop_busy() -> Result<bool, Fault> {
    match (
        crate::remote::devices::host_restart_busy(),
        crate::pool::desktop_working().await?,
    ) {
        (Some(true), _) | (_, Some(true)) => Ok(true),
        (Some(false), Some(false)) => Ok(false),
        // Main's quit guard can still see live turns while its pool or peer state is being restored.
        _ => crate::procs::ipc::desktop_busy().await,
    }
}

/// A paired device drives this computer's updater. Install restarts Momo here without a dialog nobody at the device
/// could answer, so it refuses while anything runs (this computer's tabs or any device's) and when the update needs
/// someone at this computer. The automatic install's countdown is the exception: its "Restart now" (`restart-now`) goes
/// while work runs, as on this computer, and its "Later" (`postpone`) puts it off. Without a countdown `restart-now` is
/// `install`.
async fn desktop_update(ctx: IpcContext, action: &str) -> Result<Value, Fault> {
    match action {
        "check" => drop(page_call("check", json!({"manual": true})).await?),
        "download" => drop(page_call("download", Value::Null).await?),
        "postpone" => drop(page_call("postpone", Value::Null).await?),
        _ => {
            let status = page_call("status", Value::Null).await?;
            if !restartable(&status) {
                return Err(Fault::new(
                    "update_not_ready",
                    "No update is ready to install on this computer",
                )
                .marked());
            }
            let notice = status["state"] == "downloaded" && !status["restartAt"].is_null();
            if !(action == "restart-now" && notice) && desktop_busy().await? {
                return Err(Fault::new("host_busy", "Work is running on this computer").marked());
            }
            let state = desktop_state(ctx).await?;
            crate::clock::after(INSTALL_DELAY, move || {
                tokio::spawn(async move {
                    // Recheck on the updater's own thread. A local build may have been staged
                    // while the reply was leaving. Only a click on this computer may install it.
                    if let Ok(current) = page_call("status", Value::Null).await
                        && restartable(&current)
                        && current["version"] == status["version"]
                    {
                        let _ = page_call("apply", json!({"device": true})).await;
                    }
                });
            });
            return Ok(state);
        }
    }
    desktop_state(ctx).await
}

pub(crate) fn ipc_host_desktop_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    peer_or(args.first(), "host.desktop.get", json!({}), || {
        Box::pin(async move { desktop_state(ctx).await.map(Some) })
    })
}

pub(crate) fn ipc_host_desktop_update(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let action = args.first().and_then(Value::as_str);
    if !matches!(
        action,
        Some("check" | "download" | "install" | "postpone" | "restart-now")
    ) {
        return Box::pin(async {
            Err(Fault::new("invalid_preference_key", "Invalid update action").marked())
        });
    }
    let action = action.unwrap_or_default().to_owned();
    peer_or(
        args.get(1),
        "host.desktop.update",
        json!({"action": action}),
        || Box::pin(async move { desktop_update(ctx, &action).await.map(Some) }),
    )
}

pub(crate) fn ipc_host_omp_update_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    peer_or(args.first(), "host.ompUpdate.get", json!({}), || {
        tools::ipc_omp_update_get_state(ctx, vec![])
    })
}

pub(crate) fn ipc_host_omp_update_now(ctx: IpcContext, args: Vec<Value>) -> Handled {
    peer_or(args.first(), "host.ompUpdate.now", json!({}), || {
        Box::pin(async move {
            tools::ipc_omp_update_now(ctx.clone(), vec![]).await?;
            tools::ipc_omp_update_get_state(ctx, vec![]).await
        })
    })
}

pub(crate) fn ipc_bridge_health_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    peer_or(args.first(), "host.bridgeHealth.get", json!({}), || {
        BRIDGE_HEALTH_PORT.ask_value("getBridgeHealth", ctx, vec![])
    })
}

pub(crate) fn ipc_bridge_health_take(ctx: IpcContext, args: Vec<Value>) -> Handled {
    BRIDGE_HEALTH_PORT.ask_value("takeWarnings", ctx, args)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

    fn ctx(window: Option<i64>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: format!("w{}", window.unwrap_or(0)),
                window,
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[test]
    fn only_a_relaunch_or_automatic_release_download_restarts_from_a_device() {
        let downloaded =
            |mode: &str| json!({"state": "downloaded", "mode": mode, "version": "1.2.3"});
        assert!(restartable(&downloaded("automatic")));
        assert!(restartable(&downloaded("relaunch")));
        assert!(!restartable(&downloaded("manual")));
        let mut local = downloaded("relaunch");
        local["local"] = true.into();
        assert!(!restartable(&local));
        assert!(!restartable(
            &json!({"state": "downloading", "mode": "automatic"})
        ));
    }

    #[tokio::test]
    async fn forwards_host_updates_and_bridge_health_over_ports() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        BRIDGE_HEALTH_PORT.replace(None);

        assert_eq!(
            ipc_bridge_health_get(ctx(Some(1)), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "bridge_health_unavailable"
        );
        assert_eq!(
            ipc_bridge_health_take(ctx(Some(1)), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "bridge_health_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let health_port = Port::open(&events, 92_005, Value::Null).unwrap();
        BRIDGE_HEALTH_PORT.replace(Some(Arc::clone(&health_port)));

        assert_eq!(
            ipc_host_desktop_update(ctx(Some(3)), vec![json!("reboot")])
                .await
                .unwrap_err()
                .code,
            "invalid_preference_key"
        );
        assert_eq!(
            ipc_host_desktop_get(ctx(Some(3)), vec![json!("unknown")])
                .await
                .unwrap_err()
                .code,
            "remote_unknown_device"
        );

        assert_eq!(
            ipc_host_omp_update_now(ctx(Some(3)), vec![json!("unknown")])
                .await
                .unwrap_err()
                .code,
            "remote_unknown_device"
        );

        let get_health = tokio::spawn(ipc_bridge_health_get(ctx(Some(3)), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "getBridgeHealth");
        apply_answer(
            &health_port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"results":[]}"#),
        );
        assert_eq!(
            get_health.await.unwrap().unwrap(),
            Some(json!({"results": []}))
        );

        let take = tokio::spawn(ipc_bridge_health_take(ctx(Some(3)), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "takeWarnings");
        apply_answer(
            &health_port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"[{"kind":"unavailable"}]"#),
        );
        assert_eq!(
            take.await.unwrap().unwrap(),
            Some(json!([{"kind": "unavailable"}]))
        );

        BRIDGE_HEALTH_PORT.replace(None);
    }
}
