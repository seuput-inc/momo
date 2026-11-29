//! Direct core IPC handlers for sessions and window-open channels
//! (17 channels, H(c), routed `tauri-shell -> momo-core`).

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::Registry;

static PORT: IpcPort = IpcPort::new(
    "sessions_unavailable",
    "Sessions IPC service is not connected",
);

pub(super) fn register(registry: &mut Registry) {
    registry.add("sessions.ipcPort", |call| PORT.open_call(call));
}

pub(crate) fn ipc_board_open_window(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("openBoardWindow", ctx, args)
}

pub(crate) fn ipc_session_open_new_window(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("openNewWindow", ctx, args)
}

pub(crate) fn ipc_sessions_artwork(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("artwork", ctx, args)
}

pub(crate) fn ipc_sessions_delete(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("delete", ctx, args)
}

pub(crate) fn ipc_sessions_hand_off(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("handOff", ctx, args)
}

pub(crate) fn ipc_sessions_held(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("held", ctx, args)
}

pub(crate) fn ipc_sessions_links(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("links", ctx, args)
}

pub(crate) fn ipc_sessions_list(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("list", ctx, args)
}

pub(crate) fn ipc_sessions_messages(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("messages", ctx, args)
}

pub(crate) fn ipc_sessions_move(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("move", ctx, args)
}

pub(crate) fn ipc_sessions_pull_request(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("pullRequest", ctx, args)
}

pub(crate) fn ipc_sessions_remote_opened(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("remoteOpened", ctx, args)
}

pub(crate) fn ipc_sessions_rename(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("rename", ctx, args)
}

pub(crate) fn ipc_sessions_search(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("search", ctx, args)
}

pub(crate) fn ipc_sessions_stop(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("stop", ctx, args)
}

pub(crate) fn ipc_sessions_summaries(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("summaries", ctx, args)
}

pub(crate) fn ipc_sessions_targets(ctx: IpcContext, args: Vec<Value>) -> Handled {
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
    async fn forwards_sessions_and_window_open_channels_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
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
