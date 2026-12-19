//! The shell-owned core has no main thread to answer tools' questions. Keep all
//! callbacks on this instance's queue, including the first setup detection.
use super::{KIND, Tools, active_instance, close, ipc, setup, spawn};
use crate::hub::{self, Local, LocalFuture, Outcome, call_desktop};
use crate::server::Fault;
use serde_json::{Value, json, value::to_raw_value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const DESKTOP: u64 = 3;

pub(crate) fn open_desktop(opts: &Value) -> Result<(), Fault> {
    hub::open_local(&KIND, DESKTOP, opts, Local { ask, push })?;
    active_instance().expect("just opened").start();
    Ok(())
}

pub(crate) fn close_desktop() {
    close(DESKTOP);
}

pub(crate) fn desktop_log(source: &str, message: &str, details: &Value) {
    let Some(tools) = active_instance() else {
        return;
    };
    let context = crate::logs::runtime::Context {
        app_version: tools.opts.app_version.clone(),
        platform: tools.opts.platform.clone(),
        pid: std::process::id().into(),
        window_id: None,
        cwd: None,
    };
    let file = Path::new(&tools.opts.user_data).join("logs/gui-runtime.jsonl");
    let report = json!({"source":source, "message":message, "details":details});
    tokio::task::spawn_blocking(move || crate::logs::runtime::append(&file, &report, &context));
}

fn push(_: u64, item: Value) {
    match item["k"].as_str() {
        Some("log") => desktop_log(
            item["source"].as_str().unwrap_or("setup"),
            item["message"].as_str().unwrap_or_default(),
            &item["details"],
        ),
        Some("stalled") => desktop_log("chain-stall", "step stalled", &item),
        Some("ompUpdated") => {
            if let Ok(Outcome::Now(Ok(windows))) = pool("tabWindows", json!({}))
                && let Some(win) = windows
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_i64)
                    .find(|id| *id > 0)
            {
                crate::pages::send(
                    &[win],
                    "omp-update:updated",
                    &json!({"version":item["version"]}),
                );
            }
        }
        Some("state") => {
            let state = item["state"].clone();
            match item["part"].as_str() {
                Some("setup") => crate::pages::broadcast("setup:state", state),
                Some("omp") => {
                    crate::hub::desktop::omp_update_changed(&state);
                    crate::pages::broadcast("omp-update:state", state);
                }
                Some("cli") => crate::pages::broadcast("cli-update:state", state),
                Some("ext") => crate::pages::broadcast("extension-update:state", state),
                _ => return,
            };
            if item["part"] != "setup" {
                return;
            }
            let Some(tools) = active_instance() else {
                return;
            };
            let mut rows = item["state"]["items"].as_array().into_iter().flatten();
            if rows
                .clone()
                .any(|row| row["id"] == "bun" && row["presence"]["kind"] == "present")
                && let Some(service) = crate::aimemory::service::current_service()
            {
                service.bun_installed();
            }
            let tailscale = rows.find(|row| row["id"] == "tailscale");
            let params =
                json!({"service":1,"token":1,"platform":tools.opts.platform,"setupItem":tailscale});
            tools.spawn_task(async move {
                let _ = call_desktop("mobileWeb.setup", params).await;
            });
            if item["state"]["ompUsableNow"].is_object() {
                let current = tools.clone();
                tools.spawn_task(async move {
                    let _ = restart_tabs(&["waiting"]).await;
                    let _ = configure_stats(&current).await;
                });
            }
        }
        _ => {}
    }
}

fn ask(_: u64, question: &str, payload: Value) -> LocalFuture<Result<Value, Fault>> {
    let question = question.to_owned();
    Box::pin(async move {
        let tools = active_instance()
            .filter(|t| !t.is_closed())
            .ok_or_else(|| Fault::new("closed", "Setup closed"))?;
        match question.as_str() {
            "ompResolution" => {
                crate::pool::desktop_ask(crate::pool::DESKTOP, "ompResolution", payload).await
            }
            "stock" => {
                let method = payload["method"]
                    .as_str()
                    .ok_or_else(|| Fault::invalid_params("Missing stock method"))?;
                if !enabled(&tools).await? {
                    return if method == "accounts.providers" {
                        Ok(json!({"providers":[]}))
                    } else {
                        Err(Fault::new("omp_unavailable", "No enabled omp account"))
                    };
                }
                let (host, events) =
                    crate::stock::desktop().ok_or_else(|| Fault::new("closed", "No stock host"))?;
                crate::stock::request_in_process(
                    &events,
                    host,
                    method,
                    &payload["params"],
                    Duration::from_millis(payload["timeoutMs"].as_u64().unwrap_or(30_000)),
                )
                .await
            }
            "firstTab" => {
                let _ = tokio::time::timeout(Duration::from_secs(30), async {
                    loop {
                        if tabs()
                            .await
                            .is_ok_and(|rows| rows.iter().any(|row| row["status"] == "ready"))
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                })
                .await;
                Ok(Value::Null)
            }
            "ompReady" => {
                let restarted = restart_tabs(&["error", "exited"]);
                let ((), restarted) =
                    tokio::join!(crate::ipc::runtime::mark("omp-ready"), restarted);
                restarted?;
                Ok(Value::Null)
            }
            "releaseHelpers" => {
                call_desktop("stats.configurePage", stats_off()).await?;
                call_desktop("stats.stop", json!({"id":DESKTOP})).await?;
                call_desktop("stock.stop", json!({"host":"desktop"})).await
            }
            "resume" => {
                configure_stats(&tools).await?;
                if payload["updated"] == true {
                    run_pool("restartOnNewOmp", json!({})).await?;
                }
                Ok(Value::Null)
            }
            "workspaceDirs" | "applyExtensionUpdate" => run_pool(&question, payload).await,
            _ => Err(Fault::new(
                "unsupported",
                format!("Unknown setup question {question}"),
            )),
        }
    })
}

fn pool(method: &str, mut params: Value) -> Result<Outcome, Fault> {
    params["wt"] = true.into();
    params["now"] = crate::clock::now_ms().into();
    Ok((crate::pool::KIND.call)(
        crate::pool::DESKTOP,
        method,
        &to_raw_value(&params).map_err(Fault::internal)?,
    ))
}

pub(crate) async fn run_pool(method: &str, params: Value) -> Result<Value, Fault> {
    match pool(method, params)? {
        Outcome::Now(answer) => answer,
        Outcome::Later(work) => work.await,
    }
}

async fn tabs() -> Result<Vec<Value>, Fault> {
    let mut tabs = Vec::new();
    let windows = run_pool("tabWindows", json!({})).await?;
    for win in windows
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
    {
        let rows = crate::pool::ipc_tabs_for_window(Some(crate::pool::DESKTOP), win).await?;
        for mut row in rows.as_array().into_iter().flatten().cloned() {
            row["windowId"] = win.into();
            tabs.push(row);
        }
    }
    Ok(tabs)
}

async fn restart_tabs(statuses: &[&str]) -> Result<(), Fault> {
    for row in tabs().await? {
        if row["device"].is_null()
            && row["status"]
                .as_str()
                .is_some_and(|s| statuses.contains(&s))
            && let (Some(win), Some(tab)) = (row["windowId"].as_i64(), row["tabId"].as_str())
        {
            let _ = crate::pool::ipc_restart(win, Some(tab.to_owned()), None).await;
        }
    }
    Ok(())
}

/// What the stats page is told when nothing will start it.
pub(crate) fn stats_off() -> Value {
    json!({"launch":null,"stopped":true})
}

/// The stats dashboard is off because no omp account is registered, not because an omp update holds it back.
static STATS_WAIT_FOR_ACCOUNT: AtomicBool = AtomicBool::new(false);

/// An omp tab is ready, so there is an omp account: a dashboard that was off for want of one starts.
pub(crate) fn omp_ready() {
    if STATS_WAIT_FOR_ACCOUNT.load(Ordering::Relaxed)
        && let Some(tools) = active_instance()
    {
        let current = tools.clone();
        tools.spawn_task(async move {
            let _ = configure_stats(&current).await;
        });
    }
}

async fn configure_stats(tools: &Tools) -> Result<(), Fault> {
    let wanted = enabled(tools).await?;
    STATS_WAIT_FOR_ACCOUNT.store(!wanted, Ordering::Relaxed);
    if !wanted {
        // No omp account, so no dashboard is coming: the page says it is off instead of still starting.
        call_desktop("stats.configurePage", stats_off()).await?;
        return Ok(());
    }
    let Some(bin) = tools
        .setup
        .borrow()
        .verified_omp
        .as_ref()
        .map(|omp| omp.bin.clone())
    else {
        return Ok(());
    };
    let Some(bridge) = tools.opts.bridge_dir.as_deref().map(Path::new) else {
        return Ok(());
    };
    let check = bin.clone();
    let Some(root) = spawn::off_hub(move || setup::paths::omp_package_root(&check)).await else {
        return Ok(());
    };
    let launch = json!({"id":DESKTOP,"command":"bun","args":[bridge.join("stats-host.ts")],"env":{"OMP_PACKAGE_ROOT":root},"omp":bin});
    call_desktop(
        "stats.configurePage",
        json!({"launch":launch,"stopped":true}),
    )
    .await?;
    Ok(())
}

async fn enabled(tools: &Tools) -> Result<bool, Fault> {
    ipc::omp_enabled(Some(tools.opts.user_data.clone().into())).await
}
