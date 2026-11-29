//! Direct core IPC handlers for all `sidecar:*` and `wsl-host:project-*` channels
//! (7 channels, H(c), routed `tauri-shell -> momo-core` over `sidecar.ipcPort` and
//! `sidecar.wslProjectIpcPort`):
//! `sidecar:restart`, `sidecar:status-get`, `sidecar:select-project`, `sidecar:set-project`,
//! `sidecar:default-workspace`, `wsl-host:project-get`, `wsl-host:project-set`.

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::Registry;

static PORT: IpcPort = IpcPort::new(
    "sidecar_unavailable",
    "Sidecar IPC service is not connected",
);
static WSL_PORT: IpcPort = IpcPort::new(
    "wsl_project_unavailable",
    "WSL project host IPC service is not connected",
);

pub(super) fn register(registry: &mut Registry) {
    registry.add("sidecar.ipcPort", |call| PORT.open_call(call));
    registry.add("sidecar.wslProjectIpcPort", |call| WSL_PORT.open_call(call));
}

pub(super) fn ipc_default_workspace(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("defaultWorkspace", ctx, args)
}

pub(super) fn ipc_restart(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("restart", ctx, args)
}

pub(super) fn ipc_select_project(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("selectProject", ctx, args)
}

pub(super) fn ipc_set_project(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("setProject", ctx, args)
}

pub(super) fn ipc_status_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("statusGet", ctx, args)
}

pub(super) fn ipc_wsl_project_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    WSL_PORT.ask_value("get", ctx, args)
}

pub(super) fn ipc_wsl_project_set(ctx: IpcContext, args: Vec<Value>) -> Handled {
    WSL_PORT.ask_void("set", ctx, args)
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
    async fn forwards_sidecar_and_wsl_project_channels_over_ports() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);
        WSL_PORT.replace(None);

        assert_eq!(
            ipc_status_get(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "sidecar_unavailable"
        );
        assert_eq!(
            ipc_wsl_project_get(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "wsl_project_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_211, Value::Null).unwrap();
        let wsl_port = Port::open(&events, 93_212, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));
        WSL_PORT.replace(Some(Arc::clone(&wsl_port)));

        for (method, call, reply_json, expected) in [
            (
                "statusGet",
                tokio::spawn(ipc_status_get(ctx(Some(4), None), vec![])),
                r#"{"status":"ready","cwd":"/repo"}"#,
                json!({"status": "ready", "cwd": "/repo"}),
            ),
            (
                "selectProject",
                tokio::spawn(ipc_select_project(ctx(Some(4), None), vec![])),
                r#""/chosen""#,
                json!("/chosen"),
            ),
            (
                "setProject",
                tokio::spawn(ipc_set_project(
                    ctx(Some(4), None),
                    vec![json!({"cwd": "/chosen"})],
                )),
                "true",
                json!(true),
            ),
            (
                "defaultWorkspace",
                tokio::spawn(ipc_default_workspace(ctx(Some(4), None), vec![Value::Null])),
                r#""/home/user""#,
                json!("/home/user"),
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

        let restart = tokio::spawn(ipc_restart(
            ctx(Some(4), None),
            vec![json!({"tabId": "tab-1"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "restart");
        assert_eq!(parsed["data"]["args"]["args"], json!([{"tabId": "tab-1"}]));
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(restart.await.unwrap().unwrap(), None);

        let wsl_get = tokio::spawn(ipc_wsl_project_get(
            ctx(Some(4), None),
            vec![json!(r"\\wsl.localhost\Ubuntu\home\proj")],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "get");
        apply_answer(
            &wsl_port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"selected":null,"distributions":[]}"#),
        );
        assert_eq!(
            wsl_get.await.unwrap().unwrap(),
            Some(json!({"selected": null, "distributions": []}))
        );

        let wsl_set = tokio::spawn(ipc_wsl_project_set(
            ctx(Some(4), None),
            vec![json!(r"\\wsl.localhost\Ubuntu\home\proj"), Value::Null],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "set");
        apply_answer(
            &wsl_port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok("null"),
        );
        assert_eq!(wsl_set.await.unwrap().unwrap(), None);

        PORT.replace(None);
        WSL_PORT.replace(None);
    }
}
