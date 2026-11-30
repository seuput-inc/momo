//! Direct core IPC handlers for all host system, editor, app-quit/remove, and resources channels
//! (14 channels, H(c), routed `tauri-shell -> momo-core`).

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::Registry;

static PORT: IpcPort = IpcPort::new(
    "system_unavailable",
    "Host system IPC service is not connected",
);
static RESOURCES_PORT: IpcPort = IpcPort::new(
    "resources_unavailable",
    "Resources IPC service is not connected",
);

pub(crate) fn register(registry: &mut Registry) {
    registry.add("procs.systemIpcPort", |call| PORT.open_call(call));
    registry.add("procs.resourcesIpcPort", |call| {
        RESOURCES_PORT.open_call(call)
    });
}

pub(crate) fn ipc_app_quit(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("appQuit", ctx, args)
}

pub(crate) fn ipc_app_remove(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("removeFromComputer", ctx, args)
}

pub(crate) fn ipc_editor_open_external(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("openExternalEditor", ctx, args)
}

pub(crate) fn ipc_system_info(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("systemInfo", ctx, args)
}

pub(crate) fn ipc_system_open_external(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("openExternal", ctx, args)
}

pub(crate) fn ipc_system_open_path(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("openPath", ctx, args)
}

pub(crate) fn ipc_system_reveal_path(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("revealPath", ctx, args)
}

pub(crate) fn ipc_system_notify(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_optional_value("notify", ctx, args)
}

pub(crate) fn ipc_system_notify_test(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("notifyTest", ctx, args)
}

pub(crate) fn ipc_resources_read(ctx: IpcContext, args: Vec<Value>) -> Handled {
    RESOURCES_PORT.ask_value("read", ctx, args)
}

pub(crate) fn ipc_resources_end_process(ctx: IpcContext, args: Vec<Value>) -> Handled {
    RESOURCES_PORT.ask_value("endProcess", ctx, args)
}

pub(crate) fn ipc_resources_give_back(ctx: IpcContext, args: Vec<Value>) -> Handled {
    RESOURCES_PORT.ask_value("giveBack", ctx, args)
}

pub(crate) fn ipc_resources_workspaces(ctx: IpcContext, args: Vec<Value>) -> Handled {
    RESOURCES_PORT.ask_value("workspaces", ctx, args)
}

pub(crate) fn ipc_resources_space(ctx: IpcContext, args: Vec<Value>) -> Handled {
    RESOURCES_PORT.ask_value("space", ctx, args)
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
    async fn forwards_system_editor_and_app_remove_channels_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_system_info(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "system_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_003, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let info = tokio::spawn(ipc_system_info(ctx(Some(1), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["event"], "port");
        assert_eq!(parsed["data"]["method"], "systemInfo");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"platform":"win32","arch":"x64"}"#),
        );
        assert_eq!(
            info.await.unwrap().unwrap(),
            Some(json!({"platform": "win32", "arch": "x64"}))
        );

        let remove = tokio::spawn(ipc_app_remove(ctx(Some(-1), Some("conn-r")), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "removeFromComputer");
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "conn-r");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"ok":true}"#),
        );
        assert_eq!(remove.await.unwrap().unwrap(), Some(json!({"ok": true})));

        let editor = tokio::spawn(ipc_editor_open_external(
            ctx(Some(1), None),
            vec![json!({"content": "hello"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "openExternalEditor");
        assert_eq!(
            parsed["data"]["args"]["args"],
            json!([{"content": "hello"}])
        );
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"ok":true,"unavailable":false,"text":"hello!"}"#),
        );
        assert_eq!(
            editor.await.unwrap().unwrap(),
            Some(json!({"ok": true, "unavailable": false, "text": "hello!"}))
        );

        let quit = tokio::spawn(ipc_app_quit(ctx(Some(-1), Some("conn-q")), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "appQuit");
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "conn-q");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(quit.await.unwrap().unwrap(), None);

        let open_ext = tokio::spawn(ipc_system_open_external(
            ctx(Some(1), None),
            vec![json!("https://example.com")],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "openExternal");
        assert_eq!(
            parsed["data"]["args"]["args"],
            json!(["https://example.com"])
        );
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(open_ext.await.unwrap().unwrap(), None);

        let notify = tokio::spawn(ipc_system_notify(
            ctx(Some(1), None),
            vec![json!({"title": "Done", "body": "Ready"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "notify");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"defined":true,"value":"shown"}"#),
        );
        assert_eq!(notify.await.unwrap().unwrap(), Some(json!("shown")));

        let notify_stub = tokio::spawn(ipc_system_notify(
            ctx(Some(1), None),
            vec![json!({"title": "Stub"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"defined":false}"#),
        );
        assert_eq!(notify_stub.await.unwrap().unwrap(), None);

        PORT.replace(None);
    }

    #[tokio::test]
    async fn forwards_resources_channels_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        RESOURCES_PORT.replace(None);

        assert_eq!(
            ipc_resources_read(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "resources_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_105, Value::Null).unwrap();
        RESOURCES_PORT.replace(Some(Arc::clone(&port)));

        let read = tokio::spawn(ipc_resources_read(ctx(Some(1), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "read");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(read.await.unwrap().unwrap(), Some(Value::Null));

        let end = tokio::spawn(ipc_resources_end_process(
            ctx(Some(1), None),
            vec![json!({"ompPid": 100, "pid": 200, "startedMs": 1234})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "endProcess");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("true"));
        assert_eq!(end.await.unwrap().unwrap(), Some(json!(true)));

        let give = tokio::spawn(ipc_resources_give_back(
            ctx(Some(1), None),
            vec![json!("tab-1")],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "giveBack");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#""slept""#),
        );
        assert_eq!(give.await.unwrap().unwrap(), Some(json!("slept")));

        RESOURCES_PORT.replace(None);
    }
}
