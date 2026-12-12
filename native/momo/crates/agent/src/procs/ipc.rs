//! Direct core IPC handlers for all host system, app-quit/remove, and resources channels
//! (9 channels, H(c), routed `tauri-shell -> momo-core`).

mod ledger;
mod storage;

use serde_json::{Value, json};
pub use storage::workspace_facts;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Scope};

static PORT: IpcPort = IpcPort::new(
    "system_unavailable",
    "Host system IPC service is not connected",
);
static RESOURCES_PORT: IpcPort = IpcPort::new(
    "resources_unavailable",
    "Resources IPC service is not connected",
);

pub fn register(registry: &mut Registry) {
    storage::register(registry);
    registry.add("procs.systemIpcPort", |call| PORT.open_call(call));
    registry.add("procs.resourcesIpcPort", |call| {
        RESOURCES_PORT.open_call(call)
    });
}

pub fn ipc_app_quit(ctx: IpcContext, _: Vec<Value>) -> Handled {
    let detail = ctx
        .caller
        .conn_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(|_| json!({"detail": "from a paired device"}));
    PORT.ask_void("appQuit", ctx, detail.into_iter().collect())
}

pub fn ipc_app_remove(ctx: IpcContext, _: Vec<Value>) -> Handled {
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
    PORT.ask_value("removeFromComputer", ctx, vec![])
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
    let view = args.first().unwrap_or(&Value::Null);
    if view["autoCleanup"] == true {
        return Box::pin(async move { storage::auto_cleanup(ctx).await.map(Some) });
    }
    if view["cleanup"] == true {
        let view = view.clone();
        return Box::pin(async move { Ok(Some(storage::cleanup(ctx, view).await)) });
    }
    if view["space"] == true {
        let scan = view["scan"] == true;
        return Box::pin(async move { storage::read(ctx, scan).await.map(Some) });
    }
    Box::pin(async { ledger::session_rows().await.map(Some) })
}

pub fn ipc_resources_end_process(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some(target) = args
            .into_iter()
            .next()
            .and_then(|v| serde_json::from_value::<ledger::Stop>(v).ok())
        else {
            return Ok(Some(Value::Bool(false)));
        };
        Ok(Some(Value::Bool(
            target.omp_pid != target.pid && ledger::stop(target).await,
        )))
    })
}

fn failed(message: &str) -> Value {
    json!({"kind":"failed","message":message})
}

async fn end_confirmed(ctx: IpcContext, selected: Option<(String, bool)>) -> Result<Value, Fault> {
    let ledger = ledger::read().await?;
    let owners = ledger.owners(selected.as_ref().map(|(tag, _)| tag.as_str()))?;
    let scope = Scope::detached();
    let kind = if selected.is_some() {
        "endSession"
    } else {
        "endAll"
    };
    let report = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        super::leftovers::end_confirmed(owners, selected, scope.clone()),
    )
    .await
    .map_err(|_| {
        scope.cancel();
        Fault::new("timeout", "Ending processes timed out")
    })??;
    // Never retry an end on a logging failure.
    if let Some(dir) = ctx.user_data {
        storage::log(
            &dir,
            ledger.log_context,
            "ended",
            json!({
                "kind":kind, "ended":report.ended.len(), "left":report.left.len(),
            }),
        )
        .await;
    }
    Ok(json!({"kind":"ended","ended":report.ended,"left":report.left}))
}

/// The person's Remove, Sleep workspace, End and Ignore, each behind its confirm in the page.
pub fn ipc_resources_act(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let action = args.first().unwrap_or(&Value::Null);
    let page = ctx
        .caller
        .conn_id
        .as_deref()
        .is_some_and(|id| !id.is_empty());
    let nothing = || -> Handled { Box::pin(async { Ok(Some(failed("Nothing to do."))) }) };
    match action["kind"].as_str() {
        Some("closePty") => {
            if page {
                return Box::pin(async {
                    Ok(Some(failed("Close this terminal on its host computer.")))
                });
            }
            let (Some(id), Some(incarnation)) =
                (action["id"].as_str(), action["incarnation"].as_str())
            else {
                return nothing();
            };
            let (id, incarnation) = (id.to_owned(), incarnation.to_owned());
            return Box::pin(async move {
                Ok(Some(
                    match super::workspaces::close_pty(&id, &incarnation).await {
                        Ok(()) => json!({"kind":"ptyClosed"}),
                        Err(err) => failed(&err.message),
                    },
                ))
            });
        }
        Some("endSession" | "endAll") => {
            let selected = if action["kind"] == "endSession" {
                let Some(tag) = action["tag"].as_str() else {
                    return nothing();
                };
                Some((tag.to_owned(), action["picked"] == true))
            } else {
                None
            };
            return Box::pin(async move {
                Ok(Some(
                    end_confirmed(ctx, selected)
                        .await
                        .unwrap_or_else(|err| failed(&err.message)),
                ))
            });
        }
        Some("cleanupRules" | "cleanupProject" | "cleanupRunNow" | "cleanupPreviewSeen")
            if page =>
        {
            return Box::pin(async {
                Ok(Some(failed(
                    "Automatic cleanup is set on the computer itself.",
                )))
            });
        }
        Some("dismiss") => {}
        Some(
            "remove" | "sleep" | "cleanupRules" | "cleanupProject" | "cleanupRunNow"
            | "cleanupPreviewSeen",
        ) => {
            return RESOURCES_PORT.ask_value("act", ctx, args);
        }
        _ => return nothing(),
    }
    if let (Some(dir), Some(path), Some(dismissed)) = (
        ctx.user_data.as_ref(),
        action["path"].as_str(),
        action["dismissed"].as_bool(),
    ) {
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
    nothing()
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
        assert_eq!(
            parsed["data"]["args"]["args"],
            json!([{"detail":"from a paired device"}])
        );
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
        assert_eq!(parsed["data"]["method"], "workspaceFacts");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"sessions":[],"owned":[]}"#),
        );
        assert_eq!(read.await.unwrap().unwrap(), Some(json!([])));

        // A page cannot substitute the live tag list or the process to keep. An unconfirmed live
        // tag fails before any scan or signal.
        let tag = "a".repeat(32);
        let action = tokio::spawn(ipc_resources_act(
            ctx(Some(1), None),
            vec![json!({
                "kind":"endSession","tag":tag,"picked":false,"ompPid":123,"live":[]
            })],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "workspaceFacts");
        assert_eq!(parsed["data"]["args"], Value::Null);
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(&json!({"sessions":[{"tag":tag,"ompPid":456}],"owned":[tag]}).to_string()),
        );
        let result = action.await.unwrap().unwrap().unwrap();
        assert_eq!(result["kind"], "failed");
        assert!(result["message"].as_str().unwrap().contains("live session"));

        let end = tokio::spawn(ipc_resources_end_process(
            ctx(Some(1), None),
            vec![json!({"ompPid": 100, "pid": 200, "startedMs": 1234})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "workspaceFacts");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"sessions":[],"owned":[]}"#),
        );
        assert_eq!(end.await.unwrap().unwrap(), Some(json!(false)));

        RESOURCES_PORT.replace(None);
    }
}
