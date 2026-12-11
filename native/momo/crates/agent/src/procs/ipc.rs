//! Direct core IPC handlers for all host system, app-quit/remove, and resources channels
//! (9 channels, H(c), routed `tauri-shell -> momo-core`).

use serde_json::{Value, json};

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

pub fn register(registry: &mut Registry) {
    registry.add("procs.systemIpcPort", |call| PORT.open_call(call));
    registry.add("procs.resourcesIpcPort", |call| {
        RESOURCES_PORT.open_call(call)
    });
}

/// The original desktop quit guard also owns host turns during pool/device recovery.
pub async fn desktop_busy() -> Result<bool, crate::server::Fault> {
    Ok(PORT.connected()?.ask("desktopBusy", &json!({})).await?)
}

pub fn ipc_app_quit(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("appQuit", ctx, args)
}

pub fn ipc_app_remove(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if ctx
        .caller
        .conn_id
        .as_deref()
        .is_some_and(|id| !id.is_empty())
    {
        return Box::pin(async {
            Err(crate::server::Fault::new(
                "port_error",
                "Remove Momo from this computer runs on that computer's own window",
            ))
        });
    }
    PORT.ask_value("removeFromComputer", ctx, args)
}

pub fn ipc_system_notify(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_optional_value("notify", ctx, args)
}

pub fn ipc_resources_read(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if let Some(view) = args.first()
        && view["machine"] == true
        && let Some(host) =
            momo_remote::remote::devices::machine::device(view.get("device")).map(str::to_owned)
    {
        let detail = view["detail"] == true;
        return Box::pin(async move {
            let reply = momo_remote::remote::devices::host_call::request(
                &host,
                "host.resources.get",
                json!({"detail":detail}),
                Some(20_000),
            )
            .await
            .unwrap_or(Value::Null);
            Ok(Some(momo_remote::remote::devices::machine::resources(
                &reply,
            )))
        });
    }
    RESOURCES_PORT.ask_value("read", ctx, args)
}

pub fn ipc_resources_end_process(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let target = args.first().unwrap_or(&Value::Null);
    let integer = |v: &Value| v.as_f64().filter(|n| n.fract() == 0.0);
    let omp = integer(&target["ompPid"]);
    let pid = integer(&target["pid"]);
    if omp.is_none() || pid.is_none() || pid == omp || !target["startedMs"].is_number() {
        return Box::pin(async { Ok(Some(Value::Bool(false))) });
    }
    RESOURCES_PORT.ask_value("endProcess", ctx, args)
}

/// The person's Remove, Sleep workspace, End and Ignore, each behind its confirm in the page.
pub fn ipc_resources_act(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let Some(action) = args.first().filter(|v| v.is_object() || v.is_array()) else {
        return Box::pin(async { Ok(Some(json!({"kind":"failed","message":"Nothing to do."}))) });
    };
    if action["kind"] == "dismiss"
        && let (Some(dir), Some(path), Some(dismissed)) = (
            ctx.user_data.as_ref(),
            action["path"].as_str(),
            action["dismissed"].as_bool(),
        )
    {
        let dir = dir.clone();
        let path = path.to_owned();
        return Box::pin(async move {
            let result = crate::server::on_pool(
                move || {
                    super::dismissed::set(&dir, &path, dismissed)?;
                    Ok(json!({"kind":"dismissed","path":path,"dismissed":dismissed}))
                },
                "Workspace dismissal panicked",
            )
            .await?;
            Ok(Some(result.unwrap_or_else(
                |err: crate::server::Fault| json!({"kind":"failed","message":err.message}),
            )))
        });
    }
    RESOURCES_PORT.ask_value("act", ctx, args)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;
    use crate::test_ipc_context as ctx;

    #[tokio::test]
    async fn forwards_system_and_app_remove_channels_over_port() {
        let _guard = crate::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_app_remove(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "system_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_003, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let refused = ipc_app_remove(ctx(Some(-1), Some("conn-r")), vec![])
            .await
            .unwrap_err();
        assert_eq!(
            refused.message,
            "Remove Momo from this computer runs on that computer's own window"
        );
        assert!(frames.try_recv().is_err());
        let remove = tokio::spawn(ipc_app_remove(ctx(Some(1), None), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "removeFromComputer");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 1);
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"ok":true}"#),
        );
        assert_eq!(remove.await.unwrap().unwrap(), Some(json!({"ok": true})));

        let quit = tokio::spawn(ipc_app_quit(ctx(Some(-1), Some("conn-q")), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "appQuit");
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "conn-q");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(quit.await.unwrap().unwrap(), None);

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

    /// The full MachineResourcesSchema answer captured from resource-usage.test.ts.
    #[test]
    fn projects_paired_readings_with_older_and_newer_host_fields() {
        use momo_remote::remote::devices::machine::resources;
        let whole: Value = serde_json::from_str(include_str!("host-reading.json")).unwrap();
        let mut reply = whole.clone();
        reply["extra"] = true.into();
        reply["usage"]["app"]["extra"] = true.into();
        reply["usage"]["workspaces"][0]["sessions"][0]["topProcesses"][0]["extra"] = true.into();
        assert_eq!(resources(&reply), whole);
        reply.as_object_mut().unwrap().remove("cpuCores");
        reply["usage"].as_object_mut().unwrap().remove("history");
        reply["usage"]["app"]["history"] = json!([3, "unknown"]);
        reply["usage"]["workspaces"][0]["sessions"][0]["backend"] = json!({"kind":"future"});
        let mut expected = whole.clone();
        expected["usage"]["workspaces"][0]["sessions"][0]["backend"] = Value::Null;
        assert_eq!(resources(&reply), expected);
        reply["usage"]["groups"][0]["workspaces"] = json!([-1]);
        assert_eq!(resources(&reply), Value::Null);
        assert_eq!(resources(&Value::Null), Value::Null);
    }

    #[tokio::test]
    async fn forwards_resources_channels_over_port() {
        let _guard = crate::TEST_LOCK.lock().await;
        RESOURCES_PORT.replace(None);

        assert_eq!(
            ipc_resources_read(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "resources_unavailable"
        );

        assert_eq!(
            ipc_resources_read(
                ctx(Some(1), None),
                vec![json!({"machine":true,"device":"unknown"})]
            )
            .await
            .unwrap(),
            Some(Value::Null)
        );
        for target in [
            json!({"ompPid":1,"pid":1,"startedMs":100}),
            json!({"ompPid":1.25,"pid":2,"startedMs":100}),
            json!({"pid":2}),
        ] {
            assert_eq!(
                ipc_resources_end_process(ctx(Some(1), None), vec![target])
                    .await
                    .unwrap(),
                Some(json!(false))
            );
        }

        for args in [vec![], vec![Value::Null], vec![json!(false)]] {
            assert_eq!(
                ipc_resources_act(ctx(Some(1), None), args).await.unwrap(),
                Some(json!({"kind":"failed","message":"Nothing to do."}))
            );
        }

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

        RESOURCES_PORT.replace(None);
    }
}
