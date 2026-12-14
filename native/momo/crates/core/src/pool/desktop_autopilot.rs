//! The coordinator never borrows the hub while a lane, a window or Git is answering.
//! Only the shell-owned pool uses this owner. Hosted launches still open their own coordinator.

use std::sync::LazyLock;
use std::time::Duration;

use super::state::{Ctx, R};
use super::{DESKTOP, on_pool};
use crate::agentctl::service;
use crate::autopilot::{
    self,
    coordinator::{CommandParams, Msg, Source},
    desktop,
};
use crate::ipc::{Caller, IpcContext};
use crate::server::{Fault, PushCall};
use crate::sidecar::{LocalCommand, LocalLane};
use serde_json::{Value, json};

pub(super) use desktop::{run_root, stopping};

pub(super) fn open() -> R<()> {
    desktop::open(invoke)
}

pub(super) fn ready(tab: &str) {
    let _ = desktop::post(Msg::Ready { tab: tab.into() });
}

pub(super) fn frame(tab: &str, frame: &Value) {
    let message = match frame["type"].as_str() {
        Some(
            "autopilot_cycle_end"
            | "autopilot_nudge"
            | "autopilot_stop_requested"
            | "autopilot_settled",
        ) => Msg::Frame {
            tab: tab.into(),
            frame: frame.clone(),
        },
        Some("autopilot_update") if frame["status"]["active"] == true => Msg::Status {
            tab: tab.into(),
            status: frame["status"].clone(),
        },
        _ => return,
    };
    let _ = desktop::post(message);
}

pub(super) fn activity(activity: &Value) {
    let Some(tab) = activity["tabId"].as_str() else {
        return;
    };
    let outcome = &activity["outcome"];
    if activity["type"] == "released" {
        let _ = desktop::post(Msg::Released { tab: tab.into() });
    } else if activity["type"] == "idle" && outcome["stopReason"] == "error" {
        let message = outcome["errorMessage"].as_str();
        if outcome["retryBlocked"] == true || crate::resume::is_billing_cap(message) {
            frame(
                tab,
                &json!({"type":"autopilot_stop_requested","reason":"provider_review"}),
            );
        } else {
            let kind = if crate::resume::is_limit_error(message) {
                "limit"
            } else {
                "error"
            };
            let _ = desktop::post(Msg::Activity {
                tab: tab.into(),
                kind: kind.into(),
            });
        }
    }
}

pub(super) async fn aborted(tab: &str) {
    let _ = desktop::request(|reply| Msg::Aborted {
        tab: tab.into(),
        reply,
    })
    .await;
}

pub(super) fn answer(tab: &str, request: &Value) -> Option<Value> {
    desktop::answer(tab, request, service::approval_once(request))
}

pub(super) async fn before_first_prompt(child: Value) -> R<()> {
    let answer = desktop::request(|reply| Msg::BeforeFirstPrompt { child, reply }).await?;
    if answer["ok"] == true {
        Ok(())
    } else {
        Err(Fault::new(
            "autopilot_failed",
            answer["error"]
                .as_str()
                .unwrap_or("The Autopilot child could not start."),
        ))
    }
}

fn gone() -> Fault {
    Fault::new("tab_closed", "The Autopilot tab is gone.")
}

pub(crate) async fn command(win: i64, tab: String, command: Value) -> R<Value> {
    let source_tab = tab.clone();
    let source = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            ctx?.with(|pool| {
                let entry = Ctx::entry_for_window(pool, win, Some(&source_tab))?;
                if entry.device.is_some() || entry.hosted_view {
                    return None;
                }
                Some(Source {
                    device: false,
                    cwd: entry.cwd.clone()?,
                })
            })
        })
    })
    .await?
    .ok_or_else(gone)?;
    let mut response = json!({"type":"response","command":command["type"]});
    if let Some(id) = command.get("id") {
        response["id"] = id.clone();
    }
    if command["type"] == "autopilot_branch_status" {
        match autopilot::checkout::branch_status(&command).await {
            Ok(counts) => {
                response["success"] = json!(true);
                response["data"] = counts;
            }
            Err(fault) => {
                response["success"] = json!(false);
                response["code"] = json!(fault.code);
                response["error"] = json!(fault.message);
            }
        }
        return Ok(response);
    }
    let now = autopilot::now_ms();
    let (year, month, day) = crate::sys::local_day(now / 1000)
        .ok_or_else(|| Fault::internal("The local date is unavailable"))?;
    // A start can only spawn in the initiating window. The call id is never read from the page.
    let params = CommandParams {
        call: u64::try_from(win).map_err(Fault::invalid_params)?,
        tab: tab.clone(),
        command: command.clone(),
        source,
        today: format!("{year:04}-{month:02}-{day:02}"),
        now: Some(now),
    };
    let result = desktop::request(|reply| Msg::Command { params, reply }).await?;
    response["success"] = json!(result["ok"] == true);
    if result["ok"] != true {
        response["error"] = result["error"].clone();
        if let Some(code) = result.get("code") {
            response["code"] = code.clone();
        }
        return Ok(response);
    }
    let all = command["type"] == "get_autopilot" && command["allCycles"] == true;
    response["data"] = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let tab = result["tabId"].as_str().unwrap_or(&tab);
            let status = &result["status"];
            let mut shown = desktop::overlay(
                tab,
                status,
                &|id| {
                    ctx.as_ref()
                        .is_some_and(|c| c.with(|p| p.entry(id).is_some_and(|e| e.busy())))
                },
                all,
            );
            if result["tabId"].is_string() {
                shown["tabId"] = result["tabId"].clone();
            }
            shown
        })
    })
    .await?;
    Ok(response)
}

fn profile() -> IpcContext {
    IpcContext {
        caller: Caller {
            key: "autopilot".into(),
            window: None,
            conn_id: None,
            device_id: None,
            schedule_reservation_id: None,
            native_window: None,
        },
        user_data: None,
    }
}

async fn enabled(key: &'static str) -> R<bool> {
    crate::prefs::ipc::with_file(profile(), move |file| {
        Ok(crate::prefs::get(file, key)? != Some(json!(false)))
    })
    .await
}

pub(super) static LABELS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../tauri-shell/src/native_labels.json"))
        .expect("native labels")
});

async fn localized(args: &Value) -> R<Value> {
    let language = crate::prefs::ipc::ui_language(profile()).await?;
    let key = args["key"].as_str().unwrap_or_default();
    let params = args["params"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| {
            (
                k.clone(),
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string()),
            )
        })
        .collect();
    Ok(json!(service::host::fill_text(
        LABELS[key][language].as_str().unwrap_or(key),
        &params
    )))
}

pub(super) async fn create_agent(command: &Value) -> R<Value> {
    let mut worker = command.clone();
    worker["type"] = json!("worker");
    create(&worker).await
}

async fn create(command: &Value) -> R<Value> {
    let events = crate::prefs::ipc::profile_events().ok_or_else(gone)?;
    autopilot::checkout::create(&events, command, recorded_folders().await?).await
}

pub(super) async fn recorded_folders() -> R<Vec<String>> {
    let folders = crate::sessions::ipc::session_folders(profile())
        .await?
        .into_iter()
        .map(|row| row.cwd)
        .collect();
    Ok(folders)
}

fn invoke(method: &'static str, args: Value) -> desktop::Reply {
    Box::pin(handle(method, args))
}

async fn handle(method: &'static str, args: Value) -> R<Value> {
    let tab = args["tab"].as_str().unwrap_or_default().to_owned();
    match method {
        "bridge" | "stock" => lane_command(&tab, method, args).await,
        "text" => localized(&args).await,
        "relaunch" => Ok(json!(if enabled("resumeInterrupted").await? {
            "now"
        } else {
            "off"
        })),
        "clearQueue" => {
            service::instance(super::desktop_control::PORT)?
                .clear_queue(&tab)
                .await
                .map_err(|e| service::fault_of(&e))?;
            Ok(Value::Null)
        }
        "spawnTab" => {
            let payload = &args["payload"];
            let win = args["call"].as_i64().ok_or_else(gone)?;
            let spec = super::windows::PageTab {
                cwd: Some(payload["cwd"].as_str().ok_or_else(gone)?.into()),
                worktree: payload.get("worktree").cloned(),
                ..Default::default()
            };
            super::windows::spawn_page_tab(Some(DESKTOP), win, spec)
                .await?
                .ok_or_else(gone)
        }
        "dispatch" => {
            let made = create(&args["command"]).await?;
            Ok(json!({"success":true,"data":made}))
        }
        "prepareWorktree" => {
            let events = crate::prefs::ipc::profile_events().ok_or_else(gone)?;
            autopilot::checkout::prepare(&events, &args).await
        }
        "landShell" => shell(args["command"].as_str().unwrap_or_default()).await,
        "prText" => Ok(desktop::pr_text(&args)),
        "ready" => wait_ready(tab).await,
        "notify" if !enabled("notifications").await? => Ok(Value::Null),
        "runEnded" => Ok(Value::Null), // No hosted charge owner in a local pool.
        "log" => {
            eprintln!("autopilot: {}", args["message"]);
            Ok(Value::Null)
        }
        _ => {
            on_pool(Some(DESKTOP), move |ctx| {
                Box::pin(
                    async move { pool_request(ctx.ok_or_else(gone)?, method, tab, args).await },
                )
            })
            .await?
        }
    }
}

async fn pool_request(ctx: Ctx, method: &str, tab: String, args: Value) -> R<Value> {
    match method {
        "sidecar" => Ok(ctx.with(|p| {
            p.entry(&tab)
                .map(|e| json!({"cwd":e.cwd,"device":e.device.is_some(),"status":e.status}))
                .unwrap_or_default()
        })),
        "facts" => Ok(ctx.tab_facts(&tab)),
        "noteStopped" => {
            ctx.note_stopped(&tab).await?;
            Ok(Value::Null)
        }
        "release" => {
            let (id, lane) = ctx
                .with(|p| {
                    let entry = p.entry(&tab)?;
                    Some((entry.page.lane.clone()?, entry.local_lane.clone()?))
                })
                .ok_or_else(gone)?;
            if !ctx.release_tab(&tab, None, None, false, false).await?
                || !lane.exit_confirmed(&id).await
            {
                return Err(gone());
            }
            if let Some(win) = args["call"].as_i64() {
                ctx.send_tab_list(win, Some(&[tab]), None).await?;
            }
            Ok(Value::Null)
        }
        "notify" => {
            let (win, events) = ctx
                .with(|p| Some((p.entry(&tab)?.win_id, p.desktop.as_ref()?.events.clone())))
                .ok_or_else(gone)?;
            let mut notice = args["notice"].clone();
            notice["tabId"] = json!(tab);
            notice["windowId"] = json!(win);
            let send = super::desktop_control::IPC
                .push("procs.tabNotice")
                .expect("desktop notices");
            send(PushCall {
                events,
                params: serde_json::value::to_raw_value(&notice).map_err(Fault::internal)?,
                bin: None,
            });
            Ok(Value::Null)
        }
        "runLog" | "turnStop" => log(&ctx, method, args),
        _ => Err(Fault::new(
            "unsupported",
            format!("Unknown Autopilot request {method}"),
        )),
    }
}

fn log(ctx: &Ctx, method: &str, mut report: Value) -> R<Value> {
    let profile = ctx
        .with(|p| p.desktop.as_ref().map(|d| d.profile.clone()))
        .ok_or_else(gone)?;
    let file = profile.join("logs/gui-runtime.jsonl");
    let tools = crate::tools::active_instance().ok_or_else(gone)?;
    let context = crate::logs::runtime::Context {
        platform: tools.opts.platform.clone(),
        app_version: tools.opts.app_version.clone(),
        pid: std::process::id().into(),
        window_id: None,
        cwd: None,
    };
    if method == "turnStop" {
        let log: crate::logs::StopLog =
            serde_json::from_value(json!({"file":file,"context":context}))
                .map_err(Fault::internal)?;
        log.record(report)?;
    } else {
        report["source"] = json!("autopilot");
        crate::logs::runtime::append(&file, &report, &context);
    }
    Ok(Value::Null)
}

// A start has no time limit. The coordinator owns cancellation and dropping the receiver
// gives up the wait without leaving another task blocked on the hub.
async fn wait_ready(tab: String) -> R<Value> {
    let key = tab.clone();
    let (seq, waiting) = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.ok_or_else(gone)?;
            if ctx.with(|p| p.entry(&key).is_some_and(|e| e.status == "asleep")) {
                ctx.start_tab(&key).await?;
            }
            ctx.with(|p| {
                let e = p.entry_mut(&key).ok_or_else(gone)?;
                let rx = e.is_starting().then(|| {
                    e.starting
                        .get_or_insert_with(|| tokio::sync::watch::Sender::new(()))
                        .subscribe()
                });
                Ok::<_, Fault>((e.seq, rx))
            })
        })
    })
    .await??;
    if let Some(mut rx) = waiting {
        let _ = rx.changed().await;
    }
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.ok_or_else(gone)?;
            ctx.with(|p| {
                p.entry(&tab)
                    .filter(|e| e.seq == seq && e.status == "ready")
                    .map(|_| Value::Null)
                    .ok_or_else(gone)
            })
        })
    })
    .await?
}

async fn send(lane: &LocalLane, command: Value, timeout: Duration) -> R<Value> {
    lane.command(LocalCommand::internal(command), timeout)
        .await?
        .ok_or_else(gone)
}

async fn lane_command(tab: &str, method: &str, args: Value) -> R<Value> {
    let key = tab.to_owned();
    let (lane, stock) = on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            ctx?.with(|p| {
                let entry = p.entry(&key)?;
                Some((
                    entry.local_lane.clone()?,
                    entry.backend.unwrap_or(crate::agent::BackendId::Omp)
                        == crate::agent::BackendId::Omp,
                ))
            })
        })
    })
    .await?
    .ok_or_else(gone)?;
    let timeout = Duration::from_millis(args["timeoutMs"].as_u64().unwrap_or(30_000));
    if method == "bridge" {
        if !stock {
            return send(
                &lane,
                json!({"type":"autopilot_bridge","method":args["method"],"params":args["params"]}),
                timeout,
            )
            .await;
        }
        let raw = lane
            .bridge(
                args["method"].as_str().ok_or_else(gone)?,
                &args["params"],
                timeout,
            )
            .await?;
        let data = raw
            .map(|s| serde_json::from_str::<Value>(s.get()))
            .transpose()
            .map_err(Fault::internal)?;
        return Ok(json!({"success":true,"data":data}));
    }
    let command = &args["command"];
    if !stock && command["type"] == "prompt" {
        // Adapters submit a release turn through the pool. A lane command can
        // only answer immediately and cannot own a deferred turn.
        let tab = tab.to_owned();
        let prompt = command.clone();
        return on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move {
                let ctx = ctx.ok_or_else(gone)?;
                super::desktop_control::command(&ctx, &tab, prompt, timeout).await
            })
        })
        .await?;
    }
    if stock && command["type"] == "set_goal" {
        if let Some(action) = command["action"].as_str() {
            if action == "resume" {
                let _ = lane
                    .bridge("modes.goal_resume_time_limit", &json!({}), timeout)
                    .await;
            }
            return send(&lane, json!({"type":"goal","op":action}), timeout).await;
        }
        // An arm always starts on a fresh tab. Never replace an unrelated existing goal.
        let mut create = json!({"type":"goal","op":"create","objective":command["objective"]});
        if let Some(tokens) = command.get("tokenBudget") {
            create["token_budget"] = tokens.clone();
        }
        let created = send(&lane, create, timeout).await?;
        if created["success"] != true {
            return Ok(created);
        }
        let state = send(&lane, json!({"type":"get_state"}), timeout).await?;
        if state["success"] != true {
            return Ok(state);
        }
        if state["data"]["isStreaming"] != true {
            let prompt = json!({"type":"prompt","message":command["objective"],"streamingBehavior":"followUp"});
            return send(&lane, prompt, timeout).await;
        }
        return Ok(created);
    }
    send(&lane, command.clone(), timeout).await
}

async fn shell(command: &str) -> R<Value> {
    let env = crate::run::spawn_env_base().await;
    let bash = if cfg!(windows) {
        crate::tools::setup::paths::find_git_bash(
            &|key| crate::run::env_any_case(&env, key).map(str::to_owned),
            &|path| std::path::Path::new(path).is_file(),
        )
    } else {
        crate::run::find_on_path(
            &["bash".into()],
            env.get("PATH").map_or("", String::as_str),
            if cfg!(target_os = "macos") {
                "darwin"
            } else {
                "linux"
            },
            &["/bin/bash".into()],
        )
    };
    let (file, args) = match bash {
        Some(path) => (path, vec!["-o", "pipefail", "-c", command]),
        None if cfg!(windows) => (
            crate::run::env_any_case(&env, "ComSpec")
                .unwrap_or("cmd.exe")
                .to_owned(),
            vec!["/d", "/s", "/c", command],
        ),
        None => ("/bin/sh".into(), vec!["-c", command]),
    };
    Ok(
        json!({"env":env,"file":file,"args":args,"supervisor":std::env::current_exe().map_err(Fault::io)?}),
    )
}
