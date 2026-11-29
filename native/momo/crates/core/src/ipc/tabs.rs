//! Direct core IPC handlers for all 10 `tab:*` session-tab channels
//! (H(c), routed `tauri-shell -> momo-core` over `tabs.ipcPort`).

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::Registry;

static PORT: IpcPort = IpcPort::new("tabs_unavailable", "Tab IPC service is not connected");

pub(super) fn register(registry: &mut Registry) {
    registry.add("tabs.ipcPort", |call| PORT.open_call(call));
}

pub(super) fn ipc_agent_close_answer(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("agentCloseAnswer", ctx, args)
}

pub(super) fn ipc_close(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("close", ctx, args)
}

pub(super) fn ipc_get_all(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("getAll", ctx, args)
}

pub(super) fn ipc_get_session_owner(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("getSessionOwner", ctx, args)
}

pub(super) fn ipc_open_bot_chat(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("openBotChat", ctx, args)
}

pub(super) fn ipc_reorder(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("reorder", ctx, args)
}

pub(super) fn ipc_seen_since_run(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("seenSinceRun", ctx, args)
}

pub(super) fn ipc_set_active(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("setActive", ctx, args)
}

pub(super) fn ipc_set_backend(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("setBackend", ctx, args)
}

pub(super) fn ipc_set_view(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("setView", ctx, args)
}

pub(super) fn ipc_spawn(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("spawn", ctx, args)
}

pub(crate) fn is_connected() -> bool {
    PORT.is_connected()
}

pub(crate) async fn forward_set_selection(
    ctx: IpcContext,
    payload: Value,
) -> Result<Option<Value>, crate::server::Fault> {
    PORT.ask_value("setSelection", ctx, vec![payload]).await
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
    async fn forwards_tab_channels_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_get_all(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "tabs_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_201, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let spawn = tokio::spawn(ipc_spawn(ctx(Some(2), None), vec![json!({"cwd": "/repo"})]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "spawn");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 2);
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"tabId":"tab-1"}"#),
        );
        assert_eq!(
            spawn.await.unwrap().unwrap(),
            Some(json!({"tabId": "tab-1"}))
        );

        let close_answer = tokio::spawn(ipc_agent_close_answer(
            ctx(Some(2), None),
            vec![json!({"closeId": "c1", "allow": true})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "agentCloseAnswer");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(close_answer.await.unwrap().unwrap(), None);

        for (method, call, reply_json, expected) in [
            (
                "close",
                tokio::spawn(ipc_close(
                    ctx(Some(2), None),
                    vec![json!({"tabId": "tab-1"})],
                )),
                "true",
                json!(true),
            ),
            (
                "setActive",
                tokio::spawn(ipc_set_active(
                    ctx(Some(2), None),
                    vec![json!({"tabId": "tab-1"})],
                )),
                "true",
                json!(true),
            ),
            (
                "setView",
                tokio::spawn(ipc_set_view(
                    ctx(Some(-1), Some("conn-t")),
                    vec![json!({"focusedTabId": "tab-1", "visibleTabIds": ["tab-1"]})],
                )),
                "true",
                json!(true),
            ),
            (
                "seenSinceRun",
                tokio::spawn(ipc_seen_since_run(ctx(Some(2), None), vec![])),
                r#"["tab-1"]"#,
                json!(["tab-1"]),
            ),
            (
                "reorder",
                tokio::spawn(ipc_reorder(
                    ctx(Some(2), None),
                    vec![json!({"tabIds": ["tab-2", "tab-1"]})],
                )),
                "true",
                json!(true),
            ),
            (
                "getAll",
                tokio::spawn(ipc_get_all(ctx(Some(2), None), vec![])),
                "[]",
                json!([]),
            ),
            (
                "getSessionOwner",
                tokio::spawn(ipc_get_session_owner(
                    ctx(Some(2), None),
                    vec![json!({"sessionPath": "/s/a.jsonl"})],
                )),
                "null",
                Value::Null,
            ),
            (
                "openBotChat",
                tokio::spawn(ipc_open_bot_chat(
                    ctx(Some(2), None),
                    vec![json!({"botId": "bot-1", "sessionPath": null})],
                )),
                r#"{"tabId":"tab-bot"}"#,
                json!({"tabId": "tab-bot"}),
            ),
        ] {
            let frame = frames.recv().await.unwrap();
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(parsed["data"]["method"], method);
            apply_answer(
                &port,
                parsed["data"]["ask"].as_u64().unwrap(),
                Ok(reply_json),
            );
            assert_eq!(call.await.unwrap().unwrap(), Some(expected));
        }

        PORT.replace(None);
    }
}
