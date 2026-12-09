//! Direct core IPC handler for the `runtime:startup-mark` send (H(c), routed `tauri-shell -> momo-core` over
//! `runtime.ipcPort`). The mark stays main's (`src/main/startup-timing.ts`): its `sinceLaunchMs` is on main's clock,
//! as every mark of a launch, and it moves main's hang-watchdog step. `runtime:error-report` is the shell's own
//! (`tauri-shell/src/native_sink.rs`, `page_error_report`).

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::Registry;

static PORT: IpcPort = IpcPort::new(
    "runtime_unavailable",
    "Runtime logging IPC service is not connected",
);

pub(super) fn register(registry: &mut Registry) {
    registry.add("runtime.ipcPort", |call| PORT.open_call(call));
}

pub(super) fn ipc_startup_mark(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("startupMark", ctx, args)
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
    async fn forwards_startup_mark_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_startup_mark(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "runtime_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_203, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let mark = tokio::spawn(ipc_startup_mark(
            ctx(Some(-1), Some("conn-rt")),
            vec![json!("renderer-mounted")],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "startupMark");
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "conn-rt");
        assert_eq!(parsed["data"]["args"]["args"], json!(["renderer-mounted"]));
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(mark.await.unwrap().unwrap(), None);

        PORT.replace(None);
    }
}
