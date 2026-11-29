//! Direct core IPC handlers for Mobile Web (`mobile-web:*`, 10 channels) and `web-push:test`
//! (11 channels total, H(c), routed `tauri-shell -> momo-core`).

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::Registry;

static MOBILE_PORT: IpcPort = IpcPort::new(
    "mobile_web_unavailable",
    "Mobile web service is not connected",
);
static HOST_PORT: IpcPort =
    IpcPort::new("web_host_unavailable", "Web host service is not connected");
static PUSH_PORT: IpcPort =
    IpcPort::new("web_push_unavailable", "Web push service is not connected");

pub fn register(registry: &mut Registry) {
    registry.add("web.mobileIpcPort", |call| MOBILE_PORT.open_call(call));
    registry.add("web.hostIpcPort", |call| HOST_PORT.open_call(call));
    registry.add("web.pushIpcPort", |call| PUSH_PORT.open_call(call));
}

pub(crate) fn ipc_mobile_get_state(ctx: IpcContext, args: Vec<Value>) -> Handled {
    MOBILE_PORT.ask_value("getState", ctx, args)
}

pub(crate) fn ipc_mobile_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    MOBILE_PORT.ask_value("command", ctx, args)
}

pub(crate) fn ipc_devices_list(ctx: IpcContext, args: Vec<Value>) -> Handled {
    HOST_PORT.ask_value("listDevices", ctx, args)
}

pub(crate) fn ipc_devices_revoke(ctx: IpcContext, args: Vec<Value>) -> Handled {
    HOST_PORT.ask_value("revokeDevice", ctx, args)
}

pub(crate) fn ipc_blocks_list(ctx: IpcContext, args: Vec<Value>) -> Handled {
    HOST_PORT.ask_value("listBlocks", ctx, args)
}

pub(crate) fn ipc_blocks_remove(ctx: IpcContext, args: Vec<Value>) -> Handled {
    HOST_PORT.ask_value("removeBlock", ctx, args)
}

pub(crate) fn ipc_devices_rename(ctx: IpcContext, args: Vec<Value>) -> Handled {
    HOST_PORT.ask_value("renameDevice", ctx, args)
}

pub(crate) fn ipc_devices_set_grants(ctx: IpcContext, args: Vec<Value>) -> Handled {
    HOST_PORT.ask_value("setDeviceGrants", ctx, args)
}

pub(crate) fn ipc_devices_set_limits(ctx: IpcContext, args: Vec<Value>) -> Handled {
    HOST_PORT.ask_value("setDeviceLimits", ctx, args)
}

pub(crate) fn ipc_pairing_respond(ctx: IpcContext, args: Vec<Value>) -> Handled {
    HOST_PORT.ask_void("respondPairing", ctx, args)
}

pub(crate) fn ipc_web_push_test(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PUSH_PORT.ask_value("testPush", ctx, args)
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
    async fn forwards_mobile_web_host_and_push_channels_over_ports() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        MOBILE_PORT.replace(None);
        HOST_PORT.replace(None);
        PUSH_PORT.replace(None);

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
        assert_eq!(
            ipc_web_push_test(ctx(Some(-1), Some("c1"), Some("phone-1")), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "web_push_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let mobile = Port::open(&events, 93_006, Value::Null).unwrap();
        let host = Port::open(&events, 93_007, Value::Null).unwrap();
        let push = Port::open(&events, 93_008, Value::Null).unwrap();
        MOBILE_PORT.replace(Some(Arc::clone(&mobile)));
        HOST_PORT.replace(Some(Arc::clone(&host)));
        PUSH_PORT.replace(Some(Arc::clone(&push)));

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

        let respond = tokio::spawn(ipc_pairing_respond(
            ctx(Some(1), None, None),
            vec![json!({"id": "pair-1", "approve": true})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "respondPairing");
        assert_eq!(
            parsed["data"]["args"]["args"],
            json!([{"id": "pair-1", "approve": true}])
        );
        apply_answer(&host, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(respond.await.unwrap().unwrap(), None);

        let test_push = tokio::spawn(ipc_web_push_test(
            ctx(Some(-1), Some("conn-p"), Some("phone-1")),
            vec![],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "testPush");
        assert_eq!(parsed["data"]["args"]["caller"]["deviceId"], "phone-1");
        apply_answer(
            &push,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#""sent""#),
        );
        assert_eq!(test_push.await.unwrap().unwrap(), Some(json!("sent")));

        MOBILE_PORT.replace(None);
        HOST_PORT.replace(None);
        PUSH_PORT.replace(None);
    }
}
