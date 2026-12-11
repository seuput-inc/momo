//! Direct core IPC handlers for stats, benchmarks, and model-setup research
//! (8 channels, H(c), routed `tauri-shell -> momo-core`).

use crate::prefs;
use crate::remote::devices::{host_call, machine};
use serde_json::{Value, json};

use super::{
    benchmark, model_setup,
    paired_runs::{self, Kind},
    runners,
};
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Scope};

pub(crate) fn ipc_stats_fetch(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let Some(host) = machine::device(payload.get("device")) else {
            return local_fetch(ctx, payload).await;
        };
        let mut params = json!({});
        for key in ["path", "params"] {
            if let Some(value) = payload.get(key) {
                params[key] = value.clone();
            }
        }
        let reply = host_call::fetch_stats(host, params).await;
        if reply["unavailable"] == true || reply["stopped"] == true {
            unavailable(ctx, reply["stopped"] == true).await
        } else {
            Ok(Some(reply))
        }
    })
}

async fn local_fetch(ctx: IpcContext, payload: &Value) -> Result<Option<Value>, Fault> {
    let path = payload["path"]
        .as_str()
        .ok_or_else(|| Fault::new("invalid_stats_path", "Invalid stats path").marked())?;
    let host = super::HOSTS.lock().unwrap().page_host()?;
    let read = match host {
        super::PageHost::Down(exhausted) => Ok(super::Read::Down { exhausted }),
        super::PageHost::Manager(id, manager) => {
            let mut request = json!({"id":id,"path":path});
            if let Some(params) = payload.get("params") {
                request["params"] = params.clone();
            }
            match serde_json::from_value(request) {
                Ok(query) => super::read(manager, query, &crate::server::Scope::detached()).await,
                Err(error) => Err(Fault::invalid_params(error)),
            }
        }
    };
    match read {
        Ok(super::Read::Ready(data)) => serde_json::from_str(data.get())
            .map(Some)
            .map_err(Fault::internal),
        Ok(super::Read::Down { exhausted }) => unavailable(ctx, exhausted).await,
        Err(error)
            if matches!(
                error.code.as_ref(),
                "invalid_stats_path" | "stats_api_error"
            ) =>
        {
            let error = error.marked();
            Ok(Some(
                json!({"error":error.message,"code":error.code,"unavailable":false}),
            ))
        }
        Err(error) => Ok(Some(json!({"error":error.message,"unavailable":false}))),
    }
}

// The shell, main and core use the same shipped translations. Only the two entries
// used by this service are deserialized.
#[derive(serde::Deserialize)]
struct Words {
    en: String,
    ko: String,
}

#[derive(serde::Deserialize)]
struct Messages {
    #[serde(rename = "stats.notReady")]
    pending: Words,
    #[serde(rename = "stats.notRunning")]
    stopped: Words,
}

static MESSAGES: std::sync::LazyLock<Messages> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../tauri-shell/src/native_labels.json"))
        .expect("stats messages in native_labels.json")
});

async fn unavailable(ctx: IpcContext, stopped: bool) -> Result<Option<Value>, Fault> {
    let words = if stopped {
        &MESSAGES.stopped
    } else {
        &MESSAGES.pending
    };
    let message = if prefs::ipc::ui_language(ctx).await? == "ko" {
        &words.ko
    } else {
        &words.en
    };
    Ok(Some(
        json!({"error":message,"unavailable":!stopped,"stopped":stopped}),
    ))
}

/// A local benchmark on a window showing a remote tab uses the window's local startup folder.
async fn local_cwd(win: Option<i64>) -> Result<Option<String>, Fault> {
    let Some(win) = win else { return Ok(None) };
    match crate::pool::ipc_workspace(win, None).await? {
        crate::ipc::fs::Workspace::Local(cwd) => Ok(cwd),
        crate::ipc::fs::Workspace::Remote { .. } => {
            Ok(crate::pool::window_cwds(vec![win]).await?.pop().flatten())
        }
    }
}

pub(crate) fn ipc_bench_run(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let input = args.first().cloned().unwrap_or(Value::Null);
    if let Some(host) = machine::device(args.get(1)) {
        return paired_runs::run(ctx, host.to_owned(), Kind::Bench, input);
    }
    let caller = runners::window_key(ctx.caller.window.unwrap_or(0));
    let work = benchmark::run_for(
        caller,
        input,
        local_cwd(paired_runs::window(&ctx)),
        runners::launch("benchmark"),
        Scope::detached(),
    );
    Box::pin(async move { work.await.map(|(value, _)| Some(value)) })
}

pub(crate) fn ipc_bench_abort(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if let Some(host) = machine::device(args.first()) {
        return paired_runs::abort(host.to_owned(), Kind::Bench);
    }
    let stopped = benchmark::abort_for(&runners::window_key(ctx.caller.window.unwrap_or(0)));
    Box::pin(async move { Ok(Some(json!(stopped))) })
}

pub(crate) fn ipc_model_setup_run(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let input = args.first().cloned().unwrap_or(Value::Null);
    if let Some(host) = machine::device(args.get(1)) {
        return paired_runs::run(ctx, host.to_owned(), Kind::Model, input);
    }
    let caller = runners::window_key(ctx.caller.window.unwrap_or(0));
    let work = model_setup::run(caller, input, Scope::detached());
    Box::pin(async move { work.await.map(|(value, _)| Some(value)) })
}

pub(crate) fn ipc_model_setup_status(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if let Some(host) = machine::device(args.first()).map(str::to_owned) {
        return Box::pin(async move {
            machine::request(&host, "host.modelSetup.status", json!({}))
                .await
                .map(Some)
        });
    }
    let status = model_setup::status(&runners::window_key(ctx.caller.window.unwrap_or(0)));
    Box::pin(async move { Ok(Some(status)) })
}

pub(crate) fn ipc_model_setup_abort(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if let Some(host) = machine::device(args.first()) {
        return paired_runs::abort(host.to_owned(), Kind::Model);
    }
    let stopped = model_setup::abort(&runners::window_key(ctx.caller.window.unwrap_or(0)));
    Box::pin(async move { Ok(Some(json!(stopped))) })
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
    use crate::server::Events;
    use crate::server::Registry;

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
    async fn dashboard_reads_only_its_registered_manager_and_localizes_without_main() {
        use super::super::{Endpoint, HOSTS, Host, PageHost, Phase, Running};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        use tokio::sync::{mpsc, watch};

        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (owner, _writer, mut frames) = Events::capture();
        let temp = tempfile::tempdir().unwrap();
        let prefs = temp.path().join("prefs.json");
        crate::prefs::set(&prefs.to_string_lossy(), "language", json!("ko")).unwrap();
        let mut caller = ctx(Some(5));
        caller.user_data = Some(temp.path().to_owned());
        let fetch = |path| ipc_stats_fetch(caller.clone(), vec![json!({"path":path})]);
        let mut registry = Registry::default();
        super::super::register(&mut registry);
        let configure = |params: Value| {
            registry.get("stats.configurePage").unwrap()(crate::server::Call {
                params: serde_json::value::to_raw_value(&params).unwrap(),
                scope: crate::server::Scope::detached(),
                bin: None,
                events: owner.clone(),
            })
        };
        // Main has settled its omp account check with no installation.
        configure(json!({"launch":null,"stopped":true}))
            .await
            .unwrap();
        assert_eq!(
            fetch("/api/status").await.unwrap(),
            Some(json!({
                "stopped":true,"unavailable":false,"error":MESSAGES.stopped.ko
            }))
        );

        let id = 92_106;
        let launch = json!({"id":id,"command":"unused","args":[],"env":{}});
        configure(json!({"launch":launch,"stopped":true}))
            .await
            .unwrap();
        let manager = Arc::new(Host::default());
        let (stop, _) = watch::channel(false);
        {
            let mut hosts = HOSTS.lock().unwrap();
            assert!(!hosts.running.contains_key(&id));
            hosts.running.insert(
                id,
                Running {
                    events: owner.clone(),
                    host: manager.clone(),
                    stop,
                    task: tokio::spawn(async {}),
                },
            );
        }
        crate::prefs::set(&prefs.to_string_lossy(), "language", json!("en")).unwrap();
        assert_eq!(
            fetch("/api/status").await.unwrap(),
            Some(json!({
                "stopped":false,"unavailable":true,"error":MESSAGES.pending.en
            }))
        );

        let (queries, _worker) = mpsc::channel(1);
        let endpoint = Arc::new(Endpoint {
            listener: TcpListener::bind(("127.0.0.1", 0)).await.unwrap(),
            queries,
        });
        manager.state.lock().unwrap().phase = Phase::Ready(endpoint.clone());
        let http = tokio::spawn(async move {
            let (mut client, _) = endpoint.listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut client)
                .read_line(&mut line)
                .await
                .unwrap();
            assert!(line.starts_with("GET /api/status "));
            client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"total\":7}").await.unwrap();
        });
        assert_eq!(
            fetch("/api/status").await.unwrap(),
            Some(json!({"total":7}))
        );
        http.await.unwrap();
        let failed = fetch("/other").await.unwrap().unwrap();
        assert_eq!(failed["code"], "invalid_stats_path");
        assert_eq!(failed["unavailable"], false);
        assert_eq!(
            failed["error"],
            "[invalid_stats_path] Invalid stats path: /other"
        );
        HOSTS.lock().unwrap().stop(id);
        assert_eq!(
            fetch("/api/status").await.unwrap().unwrap()["stopped"],
            true
        );
        // The replacement core receives only facts. Its first read opens the worker;
        // a stop before its task is polled leaves the executable unstarted.
        configure(json!({"launch":launch,"stopped":true}))
            .await
            .unwrap();
        let stopped = {
            let mut hosts = HOSTS.lock().unwrap();
            assert!(!hosts.running.contains_key(&id));
            assert!(matches!(hosts.page_host().unwrap(), PageHost::Manager(open,_) if open == id));
            let running = hosts.stop(id).unwrap();
            running.stop.send_replace(true);
            running.task
        };
        stopped.await.unwrap();
        super::super::close_all(&owner).await;
        crate::prefs::flush(std::time::Duration::from_secs(5));
        assert!(frames.try_recv().is_err());
    }

    #[tokio::test]
    async fn starts_and_stops_are_scoped_to_the_owning_window_before_launch() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let run = ipc_model_setup_run(ctx(Some(5)), vec![]);
        assert_eq!(
            ipc_model_setup_status(ctx(Some(5)), vec![])
                .await
                .unwrap()
                .unwrap()["running"],
            true
        );
        assert_eq!(
            ipc_model_setup_abort(ctx(Some(6)), vec![]).await.unwrap(),
            Some(json!(false))
        );
        assert_eq!(
            ipc_model_setup_abort(ctx(Some(5)), vec![]).await.unwrap(),
            Some(json!(true))
        );
        assert_eq!(run.await.unwrap().unwrap()["cancelled"], true);
        assert_eq!(
            ipc_model_setup_status(ctx(Some(5)), vec![]).await.unwrap(),
            Some(json!({"running":false}))
        );
        let bench = ipc_bench_run(ctx(Some(5)), vec![]);
        assert_eq!(
            ipc_bench_abort(ctx(Some(6)), vec![]).await.unwrap(),
            Some(json!(false))
        );
        assert_eq!(
            ipc_bench_abort(ctx(Some(5)), vec![]).await.unwrap(),
            Some(json!(true))
        );
        assert_eq!(
            bench.await.unwrap().unwrap()["error"],
            "Benchmark cancelled"
        );
        assert_eq!(
            ipc_bench_run(ctx(None), vec![]).await.unwrap().unwrap()["code"],
            "no_workspace"
        );
    }

    #[tokio::test]
    async fn research_pick_uses_the_local_preference() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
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
    }
}
