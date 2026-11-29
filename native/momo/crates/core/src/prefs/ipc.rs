//! Direct core IPC handlers for non-e2e-hooked `prefs:*` channels (6 channels, H(c), routed
//! `tauri-shell -> momo-core`).
//!
//! `prefs:get`, `prefs:set`, and `prefs:update-launch-profile` stay on main while e2e specs intercept them via
//! `ipcMain.removeHandler`.

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::Registry;

static PORT: IpcPort = IpcPort::new("prefs_unavailable", "Preferences service is not connected");

pub(crate) fn register(registry: &mut Registry) {
    registry.add("prefs.ipcPort", |call| PORT.open_call(call));
}

pub(crate) fn ipc_update_sidebar(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("updateSidebar", ctx, args)
}

pub(crate) fn ipc_get_launch_profile(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("getLaunchProfile", ctx, args)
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
}
