//! Direct core IPC handlers for all `prefs:*` channels (9 channels, H(c), routed
//! `tauri-shell -> momo-core`).
//!
//! Local `prefs:get-launch-profile` reads `prefs.json` directly in Rust via `prefs::launch_profile::get`
//! (zero Node round-trip); remote-device launch profiles and preference writes/side-effects forward over
//! `prefs.ipcPort` (preserving runtime e2e `ipcMain` override hooks via `IpcRegistry.runOrOverride`).

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};

static PORT: IpcPort = IpcPort::new("prefs_unavailable", "Preferences service is not connected");

pub(crate) fn register(registry: &mut Registry) {
    registry.add("prefs.ipcPort", |call| PORT.open_call(call));
}

fn coded_fault(fault: Fault) -> Fault {
    if fault.code == "invalid_launch_profile" && !fault.message.starts_with('[') {
        Fault::new(
            fault.code.clone(),
            format!("[{}] {}", fault.code, fault.message),
        )
    } else {
        fault
    }
}

pub(crate) fn ipc_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_optional_value("get", ctx, args)
}

pub(crate) fn ipc_set(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("set", ctx, args)
}

pub(crate) fn ipc_update_sidebar(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("updateSidebar", ctx, args)
}

pub(crate) fn ipc_get_launch_profile(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let device = args
        .first()
        .and_then(|v| v.get("device"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if device.is_none()
        && let Some(user_data) = ctx.user_data.clone()
    {
        let cwd = args
            .first()
            .and_then(|v| v.get("cwd"))
            .cloned()
            .unwrap_or(Value::Null);
        return Box::pin(async move {
            let file = user_data.join("prefs.json").to_string_lossy().into_owned();
            let map = tokio::task::spawn_blocking(move || super::launch_profile::get(&file, &cwd))
                .await
                .map_err(|error| {
                    Fault::new(
                        "internal",
                        format!("prefs launchProfile task failed: {error}"),
                    )
                })?
                .map_err(coded_fault)?;
            Ok(Some(Value::Object(map)))
        });
    }
    PORT.ask_value("getLaunchProfile", ctx, args)
}

pub(crate) fn ipc_update_launch_profile(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_optional_value("updateLaunchProfile", ctx, args)
}

pub(crate) fn ipc_default_browser_status(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("defaultBrowserStatus", ctx, args)
}

pub(crate) fn ipc_default_browser_install_relay(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("installBrowserRelay", ctx, args)
}

pub(crate) fn ipc_mac_permissions_status(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("macPermissionsStatus", ctx, args)
}

pub(crate) fn ipc_mac_permissions_request(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("requestMacPermission", ctx, args)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

    fn ctx(window: Option<i64>, conn_id: Option<&str>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: match conn_id {
                    Some(id) => format!("c{id}"),
                    None => format!("w{}", window.unwrap_or(0)),
                },
                window,
                conn_id: conn_id.map(str::to_owned),
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn forwards_prefs_channels_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_get_launch_profile(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "prefs_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_002, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let get_missing =
            tokio::spawn(ipc_get(ctx(Some(2), None), vec![json!({"key": "missing"})]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "get");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"defined":false}"#),
        );
        assert_eq!(get_missing.await.unwrap().unwrap(), None);

        let get_val = tokio::spawn(ipc_get(
            ctx(Some(2), None),
            vec![json!({"key": "fontSize"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"defined":true,"value":16}"#),
        );
        assert_eq!(get_val.await.unwrap().unwrap(), Some(json!(16)));

        let set_val = tokio::spawn(ipc_set(
            ctx(Some(2), None),
            vec![json!({"key": "fontSize", "value": 18})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "set");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(set_val.await.unwrap().unwrap(), None);

        let sidebar = tokio::spawn(ipc_update_sidebar(
            ctx(Some(-4), Some("conn-p")),
            vec![json!({"op": "touch-workspace", "cwd": "/repo"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["event"], "port");
        assert_eq!(parsed["data"]["method"], "updateSidebar");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], -4);
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "conn-p");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(sidebar.await.unwrap().unwrap(), None);

        let profile = tokio::spawn(ipc_get_launch_profile(
            ctx(Some(2), None),
            vec![json!({"cwd": "/repo"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "getLaunchProfile");
        assert_eq!(parsed["data"]["args"]["args"], json!([{"cwd": "/repo"}]));
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"flags":[]}"#),
        );
        assert_eq!(profile.await.unwrap().unwrap(), Some(json!({"flags": []})));

        let update_profile = tokio::spawn(ipc_update_launch_profile(
            ctx(Some(2), None),
            vec![json!({"cwd": "/repo", "patch": {"noRules": true}})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "updateLaunchProfile");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"defined":true,"value":{"noRules":true}}"#),
        );
        assert_eq!(
            update_profile.await.unwrap().unwrap(),
            Some(json!({"noRules": true}))
        );

        let perms = tokio::spawn(ipc_mac_permissions_request(
            ctx(Some(2), None),
            vec![json!({"permission": "screen"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "requestMacPermission");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("true"));
        assert_eq!(perms.await.unwrap().unwrap(), Some(json!(true)));

        PORT.replace(None);
    }

    #[tokio::test]
    async fn local_get_launch_profile_reads_prefs_directly_without_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prefs.json").to_string_lossy().into_owned();
        let cwd = if cfg!(windows) {
            json!("C:\\work\\app")
        } else {
            json!("/work/app")
        };
        super::super::launch_profile::update(&file, &cwd, &json!({ "noRules": true })).unwrap();

        let mut local_ctx = ctx(Some(1), None);
        local_ctx.user_data = Some(dir.path().to_path_buf());
        let answered = ipc_get_launch_profile(local_ctx.clone(), vec![json!({ "cwd": cwd })])
            .await
            .unwrap();
        assert_eq!(answered, Some(json!({ "noRules": true })));

        // Invalid relative workspace preserves `[invalid_launch_profile] ` coded error format.
        let err = ipc_get_launch_profile(local_ctx.clone(), vec![json!({ "cwd": "relative" })])
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_launch_profile");
        assert!(err.message.starts_with("[invalid_launch_profile] "));

        // Remote device still routes over `prefs.ipcPort`.
        let err = ipc_get_launch_profile(
            local_ctx,
            vec![json!({ "cwd": cwd, "device": "studio-mac" })],
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "prefs_unavailable");
    }
}
