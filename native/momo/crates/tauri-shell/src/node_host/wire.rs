//! Node's requests and events on the host socket (PROTOCOL.md), the handlers `node_host::Launch::start` serves it with.
//! Each one reaches the native service that answers it (launch protection, the quit chain, the watchdog, the IPC
//! router, the update commands, the sessions, the windows on the UI thread through `dispatch_ui`), in the order the
//! socket reader delivers them. Only Node calls these; deleting `node_host` deletes them with it.

use crate::{
    LAUNCH, app_menu, app_window, diagnostic_bundle_name, entry, gpu, host, ipc_context,
    ipc_router, labels, launch_protection, log, native_services, notification_popup, page_push,
    quit_chain, runtime, sessions, tray, ui, update_commands, wall_clock_ms,
};
use serde_json::{Value, json};
use std::sync::Mutex;

/// Node's requests, in the socket reader's order: the ones answered off the UI thread here, the rest on it
/// (`dispatch_ui`).
pub(super) fn request(call: host::Call) {
    if call.method == "app.quit" {
        match quit_chain::parse(&call.params) {
            Ok(admission) => {
                call.ok(Value::Null);
                quit_chain::admit(&runtime().quit, admission);
            }
            Err(error) => call.err("invalid", error),
        }
        return;
    }
    // The socket reader dispatches in order. The receipt follows the file write, not its scheduling.
    if call.method == "app.startLaunchProtection" {
        if LAUNCH.get().is_some() {
            call.err("invalid", "launch protection already started");
            return;
        }
        let (launch, result) = launch_protection::LaunchProtection::start(
            &runtime().user_data,
            wall_clock_ms(),
            call.params["primary"] == true
                && ((runtime().packaged && std::env::var("MOMO_HEADLESS").as_deref() != Ok("1"))
                    || std::env::var("MOMO_LAUNCH_GUARD").as_deref() == Ok("1")),
            call.params["enableGpu"] == true,
            call.params["disableGpu"] == true,
        );
        let _ = LAUNCH.set(Mutex::new(launch));
        call.ok(result);
        return;
    }
    if call.method == "app.launchEvent" {
        let Some(launch) = LAUNCH.get() else {
            call.err("invalid", "launch protection not started");
            return;
        };
        let mut launch = launch.lock().expect("launch protection");
        let result = match call.params["op"].as_str() {
            Some("identity") => launch.apply(
                "identity",
                &json!({"devices":gpu::info()["info"]["gpuDevice"]}),
            ),
            Some(op @ ("stable" | "healthy")) => launch.apply(op, &Value::Null),
            _ => {
                call.err("invalid", "unknown launch signal");
                return;
            }
        };
        call.ok(result);
        return;
    }
    if call.method == "app.admitNotification" {
        let plan = runtime()
            .notify_triage
            .lock()
            .expect("notification triage")
            .admit(&call.params, notification_popup::window::muted());
        match plan {
            Some(plan) => call.ok(plan),
            None => call.err("invalid", "invalid notification admission"),
        }
        return;
    }
    if call.method == "app.bannersFailing" {
        call.ok(Value::Bool(notification_popup::banners_failing()));
        return;
    }
    if call.method == "app.watchdog" {
        native_services::watchdog::handle(call, &runtime().user_data);
        return;
    }
    if call.method == "app.consumeHangReports" {
        tauri::async_runtime::spawn_blocking(move || {
            call.ok(native_services::watchdog::consume_reports(
                &runtime().user_data,
            ))
        });
        return;
    }
    if call.method == "app.previousRunEnd" {
        let Some(pid) = call.params["ownPid"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
        else {
            return call.err("invalid", "expected Node's process id");
        };
        tauri::async_runtime::spawn_blocking(move || {
            call.ok(native_services::diagnostic_logs::previous_run_end(
                &runtime().feedback_profile,
                pid,
            ))
        });
        return;
    }
    let Some(call) = update_commands::dispatch(call) else {
        return;
    };
    if call.method == "app.diagnosticBundleFileName" {
        match diagnostic_bundle_name::file_name(&call.params) {
            Ok(name) => call.ok(Value::String(name)),
            Err(error) => call.err("invalid", error.to_string()),
        }
        return;
    }
    if call.method == "app.diagnosticLog" {
        native_services::diagnostic_logs::handle(call, &runtime().user_data);
        return;
    }
    if call.method == "ipc.routes" {
        match ipc_router::hand_over(&call.params, &runtime().user_data) {
            Ok(()) => call.ok(json!({})),
            Err(message) => call.err("invalid", message),
        }
        return;
    }
    if call.method == "ipc.call" {
        let reply_err = |call: host::Call, error: Value| {
            let code = error["code"].as_str().unwrap_or("failed").to_owned();
            let message = error["message"].as_str().unwrap_or_default().to_owned();
            call.err(&code, message);
        };
        // Register core-owned calls synchronously on the host socket receive thread so sequential
        // paired-page `ipc.call` mutations on the same `connId` preserve strict wire arrival order;
        // offload only waiting for the answer (or running a native handler) to `spawn_blocking`.
        match ipc_router::start_from_main(&call.params) {
            Ok(ipc_router::StartedMainCall::Core(pending)) => {
                tauri::async_runtime::spawn_blocking(move || match pending.wait() {
                    Ok(answer) => call.ok(ipc_router::wrap_answer(answer)),
                    Err(error) => reply_err(call, error),
                });
            }
            Ok(ipc_router::StartedMainCall::Native {
                handler,
                caller,
                channel,
            }) => {
                tauri::async_runtime::spawn_blocking(move || {
                    match ipc_router::run(
                        handler,
                        &ipc_context(),
                        &caller,
                        &channel,
                        &call.params["args"],
                    ) {
                        Ok(value) => call.ok(json!({ "value": value })),
                        Err(error) => reply_err(call, error),
                    }
                });
            }
            Err(error) => reply_err(call, error),
        }
        return;
    }
    let app = runtime().app.clone();
    if let Err(error) = app.run_on_main_thread(move || crate::dispatch_ui(call)) {
        log::log("dispatch.failed", json!({"error":error.to_string()}));
    }
}
/// Node's events (no answer): pushes, preferences and states the shell applies.
pub(super) fn event(name: &str, data: Value, bin: Option<Vec<u8>>) {
    if sessions::protocol::event(name, &data, bin) {
        return;
    }
    match name {
        "app.relaunch" => {
            let args = if data["args"].is_null() {
                std::env::args().skip(1).collect()
            } else {
                match serde_json::from_value::<Vec<String>>(data["args"].clone()) {
                    Ok(args) => args,
                    Err(error) => {
                        log::log("relaunch.invalid", json!({"error":error.to_string()}));
                        return;
                    }
                }
            };
            log::log("relaunch.stored", json!({"args":args}));
            *runtime().relaunch.lock().expect("relaunch") = Some(args);
        }
        "wc.send" => page_push::wc_send(&data),
        "diskFull.state" => {
            ipc_router::set_disk_full(&data);
            page_push::disk_full_state(data);
        }
        "app.language" => match data["language"].as_str().and_then(labels::Lang::parse) {
            Some(lang) => {
                tray::set_language(lang);
                ui::run(move || app_menu::install(lang));
            }
            None => log::log("app.language_invalid", json!({"data":data})),
        },
        "window.cwd" => match (data["wcId"].as_u64(), data["cwd"].as_str()) {
            (Some(wc), Some(cwd)) => app_window::set_cwd(wc, cwd.to_owned()),
            _ => log::log("window.cwd_invalid", json!({"data":data})),
        },
        "session.ready" => {
            entry::ready();
            tray::create();
        }
        _ => log::log("event.unsupported", json!({"name":name})),
    }
}
