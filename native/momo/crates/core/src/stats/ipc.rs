//! Direct core IPC handlers for stats, benchmarks, and model-setup research
//! (8 channels, H(c), routed `tauri-shell -> momo-core`).

use crate::prefs;
use crate::remote::devices::{host_call, machine};
use serde_json::{Value, json};

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};

static PORT: IpcPort = IpcPort::new(
    "stats_unavailable",
    "Stats, benchmark and model-setup service is not connected",
);

pub(crate) fn register(registry: &mut Registry) {
    registry.add("stats.ipcPort", |call| PORT.open_call(call));
}

pub(crate) fn ipc_stats_fetch(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let Some(host) = machine::device(payload.get("device")) else {
            return PORT.ask_value("fetchStats", ctx, args).await;
        };
        let mut params = json!({});
        for key in ["path", "params"] {
            if let Some(value) = payload.get(key) {
                params[key] = value.clone();
            }
        }
        let reply = host_call::fetch_stats(host, params).await;
        if reply["unavailable"] == true || reply["stopped"] == true {
            PORT.ask_value("statsDown", ctx, vec![json!(reply["stopped"] == true)])
                .await
        } else {
            Ok(Some(reply))
        }
    })
}

pub(crate) fn ipc_bench_run(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("runBenchmark", ctx, args)
}

pub(crate) fn ipc_bench_abort(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(host) = machine::device(args.first()) {
            return host_call::page_request(host, "host.bench.abort", json!({}), None)
                .await
                .map(Some);
        }
        PORT.ask_value("abortBenchmark", ctx, vec![]).await
    })
}

pub(crate) fn ipc_model_setup_run(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("runModelSetup", ctx, args)
}

pub(crate) fn ipc_model_setup_status(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(host) = machine::device(args.first()) {
            return machine::request(host, "host.modelSetup.status", json!({}))
                .await
                .map(Some);
        }
        PORT.ask_value("getModelSetupStatus", ctx, vec![]).await
    })
}

pub(crate) fn ipc_model_setup_abort(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(host) = machine::device(args.first()) {
            return host_call::page_request(host, "host.modelSetup.abort", json!({}), None)
                .await
                .map(Some);
        }
        PORT.ask_value("abortModelSetup", ctx, vec![]).await
    })
}

const PICK: &str = "modelSetupResearchPick";

/// The page's Selector (model-setup.ts): up to 200 UTF-16 units, provider/id, no JS whitespace.
fn selector(value: &Value) -> Option<&str> {
    let text = value.as_str()?;
    let (provider, id) = text.split_once('/')?;
    (!provider.is_empty()
        && !provider.starts_with('-')
        && !id.is_empty()
        && text.encode_utf16().count() <= 200
        && !text.chars().any(crate::fs::order::is_js_space))
    .then_some(text)
}

fn research_pick(ctx: IpcContext, args: Vec<Value>, write: bool) -> Handled {
    let pick = args.first().cloned();
    if write
        && !pick
            .as_ref()
            .is_some_and(|v| v.is_null() || selector(v).is_some())
    {
        return Box::pin(async {
            Err(Fault::new("invalid_preference_key", "Invalid research model").marked())
        });
    }
    if let Some(host) = args
        .get(usize::from(write))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
    {
        return Box::pin(async move {
            let (method, params) = if write {
                ("host.modelSetup.pick.set", json!({"pick":pick}))
            } else {
                ("host.modelSetup.pick.get", json!({}))
            };
            let reply = host_call::page_request(&host, method, params, None).await?;
            let pick = reply
                .get("pick")
                .filter(|v| v.is_null() || selector(v).is_some())
                .ok_or_else(|| Fault::new("port_error", "Invalid research model from host"))?;
            Ok(Some(json!({"pick":pick})))
        });
    }
    prefs::ipc::with_file(ctx, move |file| {
        if write && let Some(value) = pick {
            if value.is_null() {
                prefs::delete_and_notify(file, PICK)?;
            } else {
                prefs::update(file, PICK, |_| Some(value))?;
            }
        }
        let stored = prefs::get(file, PICK)?;
        Ok(Some(json!({"pick": stored.as_ref().and_then(selector)})))
    })
}

pub(crate) fn ipc_model_setup_pick_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    research_pick(ctx, args, false)
}

pub(crate) fn ipc_model_setup_pick_set(ctx: IpcContext, args: Vec<Value>) -> Handled {
    research_pick(ctx, args, true)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

    fn ctx(window: Option<i64>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: format!("w{}", window.unwrap_or(0)),
                window,
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn forwards_stats_bench_and_model_setup_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        let fault = ipc_stats_fetch(ctx(Some(1)), vec![]).await.err().unwrap();
        assert_eq!(fault.code, "stats_unavailable");

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 92_002, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let fetch = tokio::spawn(ipc_stats_fetch(
            ctx(Some(5)),
            vec![json!({"path": "/api/summary"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "fetchStats");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 5);
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"total":42}"#),
        );
        assert_eq!(fetch.await.unwrap().unwrap(), Some(json!({"total": 42})));

        let bench = tokio::spawn(ipc_bench_run(
            ctx(Some(5)),
            vec![json!({"models": ["m1"]}), json!("mini")],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "runBenchmark");
        assert_eq!(
            parsed["data"]["args"]["args"],
            json!([{"models": ["m1"]}, "mini"])
        );
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"ok":true}"#),
        );
        assert_eq!(bench.await.unwrap().unwrap(), Some(json!({"ok": true})));

        let abort = tokio::spawn(ipc_bench_abort(ctx(Some(5)), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "abortBenchmark");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("true"));
        assert_eq!(abort.await.unwrap().unwrap(), Some(json!(true)));

        let status = tokio::spawn(ipc_model_setup_status(ctx(Some(5)), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "getModelSetupStatus");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"running":false}"#),
        );
        assert_eq!(
            status.await.unwrap().unwrap(),
            Some(json!({"running": false}))
        );

        let dir = tempfile::tempdir().unwrap();
        let mut local = ctx(Some(5));
        local.user_data = Some(dir.path().to_owned());
        for pick in [json!("openai/gpt-5"), Value::Null] {
            let expected = Some(json!({"pick": pick}));
            assert_eq!(
                ipc_model_setup_pick_set(local.clone(), vec![pick])
                    .await
                    .unwrap(),
                expected
            );
            assert_eq!(
                ipc_model_setup_pick_get(local.clone(), vec![])
                    .await
                    .unwrap(),
                expected
            );
        }
        assert_eq!(
            ipc_model_setup_pick_set(local, vec![json!("bad")])
                .await
                .unwrap_err()
                .code,
            "invalid_preference_key"
        );
        prefs::flush(std::time::Duration::from_secs(5));

        PORT.replace(None);
    }
}
