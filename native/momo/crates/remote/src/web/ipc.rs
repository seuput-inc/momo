//! Direct core IPC handlers for Mobile Web (`mobile-web:*`, 10 channels) and `web-push:test`
//! (11 channels total, H(c), routed `tauri-shell -> momo-core`).

pub use super::settings::*;
use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};

static MOBILE_PORT: IpcPort = IpcPort::new(
    "mobile_web_unavailable",
    "Mobile web service is not connected",
);
pub fn register(registry: &mut Registry) {
    registry.add("web.mobileIpcPort", |call| MOBILE_PORT.open_call(call));
    super::settings::register(registry);
}

pub fn ipc_mobile_get_state(ctx: IpcContext, args: Vec<Value>) -> Handled {
    MOBILE_PORT.ask_value("getState", ctx, args)
}

pub fn ipc_mobile_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    MOBILE_PORT.ask_value("command", ctx, args)
}

/// One Mobile web request from the core on behalf of `ctx`'s window, as `mobile-web:command` sends it: the Settings
/// device strip's Tailscale step (`remote:tailscale-action`, `{action: "install" | "start-app"}`) runs on Mobile web's
/// own chain, so it is serialized with its poll.
pub(crate) async fn mobile_command(ctx: IpcContext, request: Value) -> Result<Value, Fault> {
    MOBILE_PORT.ask("command", ctx, vec![request]).await
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

    fn ctx(window: Option<i64>, conn_id: Option<&str>, device_id: Option<&str>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: match conn_id {
                    Some(id) => format!("c{id}"),
                    None => format!("w{}", window.unwrap_or(0)),
                },
                window,
                conn_id: conn_id.map(str::to_owned),
                device_id: device_id.map(str::to_owned),
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn forwards_mobile_web_state_over_its_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        MOBILE_PORT.replace(None);

        assert_eq!(
            ipc_mobile_get_state(ctx(Some(1), None, None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "mobile_web_unavailable"
        );
        assert_eq!(
            ipc_devices_list(ctx(Some(1), None, None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "web_host_unavailable"
        );
        let (events, _tx, mut frames) = Events::capture();
        let mobile = Port::open(&events, 93_006, Value::Null).unwrap();
        MOBILE_PORT.replace(Some(Arc::clone(&mobile)));

        let state = tokio::spawn(ipc_mobile_get_state(ctx(Some(1), None, None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "getState");
        apply_answer(
            &mobile,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"phase":"off"}"#),
        );
        assert_eq!(state.await.unwrap().unwrap(), Some(json!({"phase": "off"})));

        // Settings' Tailscale step is Mobile web's own command, with the window that asked.
        let step = tokio::spawn(mobile_command(
            ctx(Some(2), None, None),
            json!({"action": "install"}),
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "command");
        assert_eq!(
            parsed["data"]["args"]["args"],
            json!([{"action": "install"}])
        );
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 2);
        apply_answer(&mobile, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(step.await.unwrap().unwrap(), Value::Null);

        MOBILE_PORT.replace(None);
    }
}
