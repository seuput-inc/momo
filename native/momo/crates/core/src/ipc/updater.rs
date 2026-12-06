//! Direct core IPC handlers for all 11 `updater:*` channels (H(c), routed `tauri-shell -> momo-core`
//! over `updater.ipcPort`):
//! `updater:check`, `updater:download`, `updater:apply`, `updater:postpone`, `updater:installMode`,
//! `updater:getStatus`, `updater:authInfo`, `updater:authTest`, `updater:authSave`, `updater:authClear`,
//! `updater:localBuild`.
//! (`updater:version` is served natively by `tauri-shell`.)

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::Registry;

static PORT: IpcPort = IpcPort::new(
    "updater_unavailable",
    "App updater IPC service is not connected",
);

pub(super) fn register(registry: &mut Registry) {
    registry.add("updater.ipcPort", |call| PORT.open_call(call));
}

pub(super) fn ipc_apply(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if crate::app_update::page_call(
            "apply",
            serde_json::json!({"device":ctx.caller.conn_id.is_some()}),
        )
        .await?
        .is_some()
        {
            return Ok(None);
        }
        PORT.ask_void("apply", ctx, args).await
    })
}

pub(super) fn ipc_auth_clear(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("authClear", ctx, args)
}

pub(super) fn ipc_auth_info(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("authInfo", ctx, args)
}

pub(super) fn ipc_auth_save(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("authSave", ctx, args)
}

pub(super) fn ipc_auth_test(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("authTest", ctx, args)
}

pub(super) fn ipc_check(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(value) = crate::app_update::page_call("check", Value::Null).await? {
            return Ok(Some(value));
        }
        PORT.ask_value("check", ctx, args).await
    })
}

pub(super) fn ipc_download(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(value) = crate::app_update::page_call("download", Value::Null).await? {
            return Ok(Some(value));
        }
        PORT.ask_value("download", ctx, args).await
    })
}

pub(super) fn ipc_get_status(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(value) = crate::app_update::page_call("status", Value::Null).await? {
            return Ok(Some(value));
        }
        PORT.ask_value("getStatus", ctx, args).await
    })
}

pub(super) fn ipc_install_mode(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(value) = crate::app_update::page_call("installMode", Value::Null).await? {
            return Ok(Some(value));
        }
        PORT.ask_value("installMode", ctx, args).await
    })
}

pub(super) fn ipc_postpone(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if crate::app_update::page_call("postpone", Value::Null)
            .await?
            .is_some()
        {
            return Ok(None);
        }
        PORT.ask_void("postpone", ctx, args).await
    })
}

pub(super) fn ipc_local_build(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("localBuild", ctx, args)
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
    async fn forwards_all_updater_channels_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_get_status(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "updater_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_210, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let check = tokio::spawn(ipc_check(ctx(Some(2), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "check");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"state":"not-available","version":"0.154.0"}"#),
        );
        assert_eq!(
            check.await.unwrap().unwrap(),
            Some(json!({"state": "not-available", "version": "0.154.0"}))
        );

        let download = tokio::spawn(ipc_download(ctx(Some(2), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "download");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"state":"downloading","version":"0.155.0","percent":10}"#),
        );
        assert_eq!(
            download.await.unwrap().unwrap(),
            Some(json!({"state": "downloading", "version": "0.155.0", "percent": 10}))
        );

        let apply = tokio::spawn(ipc_apply(ctx(Some(-1), Some("conn-u")), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "apply");
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "conn-u");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(apply.await.unwrap().unwrap(), None);

        let postpone = tokio::spawn(ipc_postpone(ctx(Some(2), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "postpone");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(postpone.await.unwrap().unwrap(), None);

        let mode = tokio::spawn(ipc_install_mode(ctx(Some(2), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "installMode");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#""automatic""#),
        );
        assert_eq!(mode.await.unwrap().unwrap(), Some(json!("automatic")));

        let status = tokio::spawn(ipc_get_status(ctx(Some(2), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "getStatus");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"state":"idle"}"#),
        );
        assert_eq!(
            status.await.unwrap().unwrap(),
            Some(json!({"state": "idle"}))
        );

        let auth_info = tokio::spawn(ipc_auth_info(ctx(Some(2), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "authInfo");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"source":null,"canStore":true,"stored":false}"#),
        );
        assert_eq!(
            auth_info.await.unwrap().unwrap(),
            Some(json!({"source": null, "canStore": true, "stored": false}))
        );

        let auth_test = tokio::spawn(ipc_auth_test(ctx(Some(2), None), vec![json!("tok")]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "authTest");
        assert_eq!(parsed["data"]["args"]["args"], json!(["tok"]));
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"access":"ok","source":"stored"}"#),
        );
        assert_eq!(
            auth_test.await.unwrap().unwrap(),
            Some(json!({"access": "ok", "source": "stored"}))
        );

        let auth_save = tokio::spawn(ipc_auth_save(ctx(Some(2), None), vec![json!("tok")]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "authSave");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"access":"ok","source":"stored"}"#),
        );
        assert_eq!(
            auth_save.await.unwrap().unwrap(),
            Some(json!({"access": "ok", "source": "stored"}))
        );

        let auth_clear = tokio::spawn(ipc_auth_clear(ctx(Some(2), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "authClear");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"source":null,"canStore":true,"stored":false}"#),
        );
        assert_eq!(
            auth_clear.await.unwrap().unwrap(),
            Some(json!({"source": null, "canStore": true, "stored": false}))
        );

        // The local build switch carries its request and the caller, so main refuses a paired page's call too.
        let local = tokio::spawn(ipc_local_build(
            ctx(Some(2), None),
            vec![json!({"action": "inspect", "path": "/tmp/momo.dmg"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "localBuild");
        assert_eq!(parsed["data"]["args"]["args"][0]["action"], "inspect");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"state":"refused","reason":"arch"}"#),
        );
        assert_eq!(
            local.await.unwrap().unwrap(),
            Some(json!({"state": "refused", "reason": "arch"}))
        );

        PORT.replace(None);
    }
}
