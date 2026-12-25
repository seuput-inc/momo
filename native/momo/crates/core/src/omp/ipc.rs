//! Direct core IPC handlers for paired-host updates (`host-desktop:*`, `host-omp-update:*`) and bridge health
//! (`bridge-health:get`, `bridge-health:take`) (6 channels, H(c), routed `tauri-shell -> momo-core`).
//!
//! The app updater, preference store and bridge health hub serve local and paired requests directly.

use std::time::Duration;

use crate::app_update::page_call;
use crate::prefs;
use crate::remote::devices::{host_machine, machine};
use crate::tools::ipc as tools;
use serde_json::{Value, json};

use crate::hub::bridge_health::{DesktopStep, desktop};
use crate::ipc::{Handled, IpcContext};
use crate::server::Fault;

pub(crate) fn register() {
    use crate::agent::cli_manager::ipc as cli;
    use crate::models::ipc as models;
    use crate::stats::ipc as stats;
    use host_machine::Input::*;

    prefs::ipc::install_relay(prefs::ipc::Relay {
        omp: || {
            Box::pin(async {
                let omp = tools::system_omp()
                    .await
                    .map_err(|error| Fault::new("port_error", error.message))?;
                Ok(json!({"bin":omp.bin,"env":crate::stock::desktop_env()}))
            })
        },
        reveal: |dir| {
            Box::pin(async move {
                crate::ipc::shell_request::<Value>("shell.revealPath", &json!({"path":dir}))
                    .await
                    .map(drop)
            })
        },
    });

    prefs::ipc::on_key_changed(crate::tools::ipc::pref_changed);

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
            "host.resources.act",
            ResourcesAct,
            crate::ipc::resources::act,
        ),
        (
            "host.resources.giveBack",
            GiveBack,
            crate::ipc::resources::give_back,
        ),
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
        ("host.models.list", Read, models::ipc_providers_list),
        ("host.models.roster", Read, models::ipc_provider_roster),
        ("host.models.upsert", Provider, models::ipc_provider_upsert),
        ("host.models.delete", Delete, models::ipc_provider_delete),
        ("host.models.override", Override, models::ipc_override_set),
        // A peer predating account scoping must reject these methods. Sending the old
        // names with an extra field would silently edit that peer's global models.yml.
        (
            "host.models.account.list",
            Account(&Read),
            models::ipc_providers_list,
        ),
        (
            "host.models.account.upsert",
            Account(&Provider),
            models::ipc_provider_upsert,
        ),
        (
            "host.models.account.delete",
            Account(&Delete),
            models::ipc_provider_delete,
        ),
        (
            "host.models.account.override",
            Account(&Override),
            models::ipc_override_set,
        ),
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
    Ok(restart_blocked(
        crate::remote::devices::host_restart_busy(),
        crate::pool::desktop_working().await?,
    ))
}

/// A missing inventory during recovery is no proof that every turn has finished.
fn restart_blocked(peers: Option<bool>, local: Option<bool>) -> bool {
    peers != Some(false) || local != Some(false)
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

pub(crate) async fn supports(omp_version: String, feature: &'static str) -> Option<bool> {
    desktop(DesktopStep::Supports(omp_version, feature))
        .await
        .ok()?
        .as_bool()
}

pub(crate) fn ipc_bridge_health_get(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    peer_or(args.first(), "host.bridgeHealth.get", json!({}), || {
        Box::pin(async { desktop(DesktopStep::Report).await.map(Some) })
    })
}

pub(crate) fn ipc_bridge_health_take(_ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async { desktop(DesktopStep::Take).await.map(Some) })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;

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
    fn both_turn_inventories_must_be_ready_and_idle_for_a_restart() {
        assert!(!restart_blocked(Some(false), Some(false)));
        for busy in [None, Some(true)] {
            assert!(restart_blocked(busy, Some(false)));
            assert!(restart_blocked(Some(false), busy));
            assert!(restart_blocked(busy, busy));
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
    async fn serves_host_updates_and_bridge_health_without_a_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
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

        assert_eq!(
            ipc_bridge_health_get(ctx(Some(3)), vec![]).await.unwrap(),
            Some(json!({"results":[]}))
        );
        assert_eq!(
            ipc_bridge_health_take(ctx(Some(3)), vec![]).await.unwrap(),
            Some(json!([]))
        );
        assert_eq!(supports("unknown".into(), "accountRotation").await, None);
    }
}
