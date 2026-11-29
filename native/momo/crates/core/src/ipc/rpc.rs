//! Direct core IPC handlers for `rpc:command`, `rpc:command-for-tab`, `extension-ui:respond`,
//! `extension-ui:open`, `extension-ui:state`, and `extension-ui:submit-work-question`
//! (6 channels, H(c), routed `tauri-shell -> momo-core` over `rpc.ipcPort`).

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::Registry;

static PORT: IpcPort = IpcPort::new(
    "rpc_unavailable",
    "RPC and extension-UI IPC service is not connected",
);

pub(super) fn register(registry: &mut Registry) {
    registry.add("rpc.ipcPort", |call| PORT.open_call(call));
}

pub(super) fn ipc_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("command", ctx, args)
}

pub(super) fn ipc_command_for_tab(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("commandForTab", ctx, args)
}

pub(super) fn ipc_extension_ui_respond(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("extensionUiRespond", ctx, args)
}

pub(super) fn ipc_extension_ui_open(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("extensionUiOpen", ctx, args)
}

pub(super) fn ipc_extension_ui_state(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("extensionUiState", ctx, args)
}

pub(super) fn ipc_work_question_submit(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("workQuestionSubmit", ctx, args)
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
    async fn forwards_rpc_and_extension_ui_channels_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_command(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "rpc_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_202, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let cmd = tokio::spawn(ipc_command(
            ctx(Some(3), None),
            vec![json!({"command": {"id": "1", "type": "get_state"}})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "command");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 3);
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"id":"1","type":"response","success":true}"#),
        );
        assert_eq!(
            cmd.await.unwrap().unwrap(),
            Some(json!({"id": "1", "type": "response", "success": true}))
        );

        let tab_cmd = tokio::spawn(ipc_command_for_tab(
            ctx(Some(-1), Some("conn-r")),
            vec![json!({"tabId": "tab-9", "command": {"id": "2", "type": "get_state"}})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "commandForTab");
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "conn-r");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"id":"2","type":"response","success":true}"#),
        );
        assert_eq!(
            tab_cmd.await.unwrap().unwrap(),
            Some(json!({"id": "2", "type": "response", "success": true}))
        );

        let respond = tokio::spawn(ipc_extension_ui_respond(
            ctx(Some(3), None),
            vec![json!({"response": {"id": "req-1", "confirmed": true}, "tabId": "tab-9"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "extensionUiRespond");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(respond.await.unwrap().unwrap(), None);

        let open = tokio::spawn(ipc_extension_ui_open(ctx(Some(3), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "extensionUiOpen");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("[]"));
        assert_eq!(open.await.unwrap().unwrap(), Some(json!([])));

        let state = tokio::spawn(ipc_extension_ui_state(ctx(Some(3), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "extensionUiState");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("[]"));
        assert_eq!(state.await.unwrap().unwrap(), Some(json!([])));

        let submit = tokio::spawn(ipc_work_question_submit(
            ctx(Some(3), None),
            vec![json!({"response": {"id": "wq-1", "value": "ok"}, "tabId": "tab-9"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "workQuestionSubmit");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(submit.await.unwrap().unwrap(), None);

        PORT.replace(None);
    }
}
