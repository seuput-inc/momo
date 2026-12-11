//! Direct core IPC handlers for sessions and window-open channels
//! (15 channels, H(c), routed `tauri-shell -> momo-core`).

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};

static PORT: IpcPort = IpcPort::new(
    "sessions_unavailable",
    "Sessions IPC service is not connected",
);

pub(super) fn register(registry: &mut Registry) {
    registry.add("sessions.ipcPort", |call| PORT.open_call(call));
}

pub fn ipc_board_open_window(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("openBoardWindow", ctx, args)
}

pub fn ipc_session_open_new_window(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("openNewWindow", ctx, args)
}

pub fn ipc_sessions_artwork(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("artwork", ctx, args)
}

fn device(payload: &Value) -> Option<&str> {
    payload["device"].as_str().filter(|id| !id.is_empty())
}

/// A saved stock file or a native conversation id, the same admission for each mutation.
fn session_path(args: &[Value]) -> Result<&str, Fault> {
    args.first()
        .and_then(|p| p["sessionPath"].as_str())
        .filter(|path| path.ends_with(".jsonl") || crate::schedules::rules::native_session_id(path))
        .ok_or_else(|| Fault::new("invalid_session_path", "Invalid session path"))
}

fn mutate(method: &'static str, ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        session_path(&args)?;
        PORT.ask_void(method, ctx, args).await
    })
}

pub fn ipc_sessions_delete(ctx: IpcContext, args: Vec<Value>) -> Handled {
    mutate("delete", ctx, args)
}

pub fn ipc_sessions_hand_off(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("handOff", ctx, args)
}

pub fn ipc_sessions_links(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("links", ctx, args)
}

pub fn ipc_sessions_list(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("list", ctx, args)
}

pub fn ipc_sessions_messages(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let path = payload["sessionPath"]
            .as_str()
            .ok_or_else(|| Fault::new("port_error", "A session path is required."))?;
        if let Some(device) = device(payload) {
            let params = serde_json::json!({"sessionPath": path});
            return Ok(Some(
                crate::remote::devices::host_call::request(
                    device,
                    "sessions.messages",
                    params,
                    None,
                )
                .await?,
            ));
        }
        PORT.ask_value("messages", ctx, args).await
    })
}

pub fn ipc_sessions_move(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        session_path(&args)?;
        let payload = &args[0];
        if !payload["cwd"].as_str().is_some_and(|cwd| {
            device(payload).is_some() || momo_base::fs::path::is_absolute(cfg!(windows), cwd)
        }) {
            return Err(Fault::new("not_absolute_path", "Not an absolute path"));
        }
        PORT.ask_value("move", ctx, args).await
    })
}

pub fn ipc_sessions_pull_request(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("pullRequest", ctx, args)
}

pub fn ipc_sessions_rename(ctx: IpcContext, args: Vec<Value>) -> Handled {
    mutate("rename", ctx, args)
}

pub fn ipc_sessions_search(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("search", ctx, args)
}

pub fn ipc_sessions_stop(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let path = session_path(&args)?;
        if let Some(device) = device(&args[0]) {
            crate::remote::devices::host_call::request(
                device,
                "sessions.stop",
                serde_json::json!({"sessionPath": path}),
                Some(90_000),
            )
            .await?;
            return Ok(None);
        }
        PORT.ask_void("stop", ctx, args).await
    })
}

pub fn ipc_sessions_summaries(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("summaries", ctx, args)
}

pub fn ipc_sessions_targets(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("targets", ctx, args)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

    fn ctx() -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w3".into(),
                window: Some(3),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn rejects_invalid_mutations_and_routes_peer_messages_without_main() {
        for route in [
            ipc_sessions_stop,
            ipc_sessions_delete,
            ipc_sessions_rename,
            ipc_sessions_move,
        ] {
            for path in [json!(null), json!("../other"), json!("momo-wsl:opaque")] {
                let fault = route(ctx(), vec![json!({"sessionPath": path})])
                    .await
                    .unwrap_err();
                assert_eq!(fault.code, "invalid_session_path");
            }
        }
        let moved = ipc_sessions_move(
            ctx(),
            vec![json!({"sessionPath":"native-1","cwd":"relative"})],
        );
        assert_eq!(moved.await.unwrap_err().code, "not_absolute_path");
        let messages = ipc_sessions_messages(ctx(), vec![json!({"device": "missing"})]);
        assert_eq!(
            messages.await.unwrap_err().message,
            "A session path is required."
        );
        let messages = ipc_sessions_messages(
            ctx(),
            vec![json!({"device": "missing", "sessionPath":"/s/a.jsonl"})],
        );
        assert_eq!(messages.await.unwrap_err().code, "remote_unknown_device");
    }

    #[tokio::test]
    async fn forwards_sessions_and_window_open_channels_over_port() {
        let _guard = crate::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_sessions_list(ctx(), vec![]).await.err().unwrap().code,
            "sessions_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_107, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let list = tokio::spawn(ipc_sessions_list(ctx(), vec![json!({"scope": "global"})]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "list");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 3);
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("[]"));
        assert_eq!(list.await.unwrap().unwrap(), Some(json!([])));

        for (method, call) in [
            (
                "stop",
                tokio::spawn(ipc_sessions_stop(
                    ctx(),
                    vec![json!({"sessionPath": "/s/a.jsonl"})],
                )),
            ),
            (
                "delete",
                tokio::spawn(ipc_sessions_delete(
                    ctx(),
                    vec![json!({"sessionPath": "/s/a.jsonl"})],
                )),
            ),
            (
                "rename",
                tokio::spawn(ipc_sessions_rename(
                    ctx(),
                    vec![json!({"sessionPath": "/s/a.jsonl", "name": "New"})],
                )),
            ),
        ] {
            let frame = frames.recv().await.unwrap();
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(parsed["data"]["method"], method);
            apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
            assert_eq!(call.await.unwrap().unwrap(), None);
        }

        let moved = tokio::spawn(ipc_sessions_move(
            ctx(),
            vec![json!({"sessionPath": "/s/a.jsonl", "cwd": "/repo"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "move");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#""/s/b.jsonl""#),
        );
        assert_eq!(moved.await.unwrap().unwrap(), Some(json!("/s/b.jsonl")));

        let board = tokio::spawn(ipc_board_open_window(ctx(), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "openBoardWindow");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("true"));
        assert_eq!(board.await.unwrap().unwrap(), Some(json!(true)));

        let new_win = tokio::spawn(ipc_session_open_new_window(
            ctx(),
            vec![json!({"sessionPath": "/s/b.jsonl"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "openNewWindow");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("true"));
        assert_eq!(new_win.await.unwrap().unwrap(), Some(json!(true)));

        let search = tokio::spawn(ipc_sessions_search(
            ctx(),
            vec![json!({"scope": "global", "query": "hello"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "search");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("[]"));
        assert_eq!(search.await.unwrap().unwrap(), Some(json!([])));

        PORT.replace(None);
    }
}
