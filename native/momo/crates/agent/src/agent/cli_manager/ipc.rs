//! The CLI manager's wire. Main subscribes over the core RPC (`cliTools.subscribe {userData?, scheduled}`: the event
//! `cliTools.state` from then on, and the background timer when the launch checks on its own) and relays each state to
//! its windows as `cli-tools:state`. Pages call the core directly (`crates/core/src/ipc/mod.rs`):
//! `cli-tools:get-state`, `cli-tools:install <cli>`, `cli-tools:check [cli]`, `cli-tools:update <cli>`. A CLI is
//! named by its id (`claude_code`, `codex`, `antigravity`); no command or path crosses.
//!
//! A paired computer's CLIs: a page names the device after the CLI (`cli-tools:get-state <device>`,
//! `cli-tools:check <cli|null> <device>`, `cli-tools:install|update <cli> <device>`). Those calls go to main over
//! `cliTools.hostIpcPort` (`getHostCliTools`, `runHostCliTools`), which asks that computer over the link; there its main
//! answers from its own manager through `cliTools.install|check|update {cli?}` and `cliTools.state`.

use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;

use super::{CliManager, MANAGED, configure_profile_dir, shared};
use crate::agent::types::ProviderCliKind;
use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Answer, Call, Fault, Registry, Reply};

static HOST_PORT: IpcPort = IpcPort::new(
    "host_ipc_unavailable",
    "Paired computer CLI tools service is not connected",
);

pub fn register(registry: &mut Registry) {
    registry.add("cliTools.subscribe", rpc_subscribe);
    registry.add("cliTools.state", rpc_state);
    registry.add("cliTools.install", |call| rpc_action(call, Action::Install));
    registry.add("cliTools.check", |call| rpc_action(call, Action::Check));
    registry.add("cliTools.update", |call| rpc_action(call, Action::Update));
    registry.add("cliTools.hostIpcPort", |call| HOST_PORT.open_call(call));
}

#[derive(Clone, Copy)]
enum Action {
    Install,
    Check,
    Update,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Action::Install => "install",
            Action::Check => "check",
            Action::Update => "update",
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ActionParams {
    cli: Option<Value>,
}

/// Main runs an action on this computer's manager for a paired computer (`host.cliTools.run`).
fn rpc_action(call: Call, action: Action) -> Answer {
    let params: ActionParams = call
        .params::<Option<ActionParams>>()
        .ok()
        .flatten()
        .unwrap_or_default();
    Box::pin(async move {
        let channel = match action {
            Action::Install => "cli-tools:install",
            Action::Check => "cli-tools:check",
            Action::Update => "cli-tools:update",
        };
        let one = match params.cli {
            None | Some(Value::Null) => None,
            Some(cli) => Some(cli_arg(&[cli], 0, channel)?),
        };
        let state = run_action(manager_for(None)?, action, one, channel)?;
        Reply::json(&state.unwrap_or(Value::Null))
    })
}

/// The paired computer a page names at `at`, if any.
fn device_arg(args: &[Value], at: usize) -> Option<String> {
    args.get(at)
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty())
        .map(str::to_owned)
}

fn forward_run(ctx: IpcContext, action: Action, args: &[Value], device: String) -> Handled {
    let cli = args.first().cloned().unwrap_or(Value::Null);
    HOST_PORT.ask_value(
        "runHostCliTools",
        ctx,
        vec![Value::from(action.name()), cli, Value::from(device)],
    )
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SubscribeParams {
    user_data: Option<String>,
    scheduled: bool,
}

fn manager_for(user_data: Option<&Path>) -> Result<Arc<CliManager>, Fault> {
    if let Some(dir) = user_data
        && shared().is_none()
    {
        configure_profile_dir(dir);
    }
    shared().ok_or_else(|| Fault::new("closed", "No profile is configured for CLI tools"))
}

fn state_value(manager: &CliManager) -> Result<Value, Fault> {
    serde_json::to_value(manager.state()).map_err(|e| Fault::new("internal", e.to_string()))
}

fn rpc_subscribe(call: Call) -> Answer {
    let params: SubscribeParams = call
        .params::<Option<SubscribeParams>>()
        .ok()
        .flatten()
        .unwrap_or_default();
    let events = call.events.clone();
    Box::pin(async move {
        let dir = params.user_data.filter(|d| !d.is_empty());
        let manager = manager_for(dir.as_deref().map(Path::new))?;
        manager.set_sink(Some(Arc::new(move |state| {
            events.send("cliTools.state", state);
        })));
        if params.scheduled {
            manager.start_scheduler();
        }
        // What is installed is read once now, off this answer's path.
        let refresh = Arc::clone(&manager);
        tokio::spawn(async move { refresh.refresh_all().await });
        Reply::json(&state_value(&manager)?)
    })
}

fn rpc_state(_call: Call) -> Answer {
    Box::pin(async move {
        let manager = manager_for(None)?;
        Reply::json(&state_value(&manager)?)
    })
}

/// A page names one CLI by its id.
pub(super) fn cli_arg(args: &[Value], at: usize, channel: &str) -> Result<ProviderCliKind, Fault> {
    let raw = args.get(at).cloned().unwrap_or(Value::Null);
    let kind: ProviderCliKind = serde_json::from_value(raw)
        .map_err(|_| Fault::new("invalid_params", format!("{channel}: unknown CLI")))?;
    if MANAGED.contains(&kind) {
        Ok(kind)
    } else {
        Err(Fault::new(
            "invalid_params",
            format!("{channel}: unknown CLI"),
        ))
    }
}

fn manager_of(ctx: &IpcContext) -> Result<Arc<CliManager>, Fault> {
    manager_for(ctx.user_data.as_deref())
}

pub fn ipc_get_state(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if let Some(device) = device_arg(&args, 0) {
        return HOST_PORT.ask_value("getHostCliTools", ctx, vec![Value::from(device)]);
    }
    Box::pin(async move {
        let manager = manager_of(&ctx)?;
        // A page that opens before anything was read sees the installed state in a moment (`cli-tools:state`).
        if manager
            .state()
            .tools
            .iter()
            .all(|t| t.phase == super::Phase::Idle && !t.installed)
        {
            let refresh = Arc::clone(&manager);
            tokio::spawn(async move { refresh.refresh_all().await });
        }
        Ok(Some(state_value(&manager)?))
    })
}

/// Starts `work` on its own task (an install outlives the click's answer) and answers the state right away.
fn start(
    manager: Arc<CliManager>,
    work: impl FnOnce(Arc<CliManager>) -> crate::agent::adapter::BoxFuture<'static, ()> + Send + 'static,
) -> Result<Option<Value>, Fault> {
    let state = state_value(&manager)?;
    tokio::spawn(work(manager));
    Ok(Some(state))
}

fn run_action(
    manager: Arc<CliManager>,
    action: Action,
    one: Option<ProviderCliKind>,
    channel: &str,
) -> Result<Option<Value>, Fault> {
    match (action, one) {
        (Action::Install, Some(kind)) => start(manager, move |m| {
            Box::pin(async move {
                let _ = m.install(kind).await;
            })
        }),
        (Action::Update, Some(kind)) => start(manager, move |m| {
            Box::pin(async move {
                let _ = m.update_now(kind).await;
            })
        }),
        (Action::Check, one) => start(manager, move |m| {
            Box::pin(async move {
                match one {
                    Some(kind) => {
                        let _ = m.check(kind, true, false).await;
                    }
                    None => m.check_all(true, false).await,
                }
            })
        }),
        (_, None) => Err(Fault::new(
            "invalid_params",
            format!("{channel}: unknown CLI"),
        )),
    }
}

pub fn ipc_install(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if let Some(device) = device_arg(&args, 1) {
        return forward_run(ctx, Action::Install, &args, device);
    }
    Box::pin(async move {
        let kind = cli_arg(&args, 0, "cli-tools:install")?;
        run_action(
            manager_of(&ctx)?,
            Action::Install,
            Some(kind),
            "cli-tools:install",
        )
    })
}

pub fn ipc_check(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if let Some(device) = device_arg(&args, 1) {
        return forward_run(ctx, Action::Check, &args, device);
    }
    Box::pin(async move {
        let one = match args.first() {
            None | Some(Value::Null) => None,
            Some(_) => Some(cli_arg(&args, 0, "cli-tools:check")?),
        };
        run_action(manager_of(&ctx)?, Action::Check, one, "cli-tools:check")
    })
}

pub fn ipc_update(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if let Some(device) = device_arg(&args, 1) {
        return forward_run(ctx, Action::Update, &args, device);
    }
    Box::pin(async move {
        let kind = cli_arg(&args, 0, "cli-tools:update")?;
        run_action(
            manager_of(&ctx)?,
            Action::Update,
            Some(kind),
            "cli-tools:update",
        )
    })
}

#[cfg(test)]
mod port_tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

    fn ctx() -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w1".into(),
                window: Some(1),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn a_paired_computers_cli_tools_go_to_main() {
        let _guard = crate::TEST_LOCK.lock().await;
        HOST_PORT.replace(None);
        assert_eq!(
            ipc_get_state(ctx(), vec![json!("studio")])
                .await
                .err()
                .unwrap()
                .code,
            "host_ipc_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_101, Value::Null).unwrap();
        HOST_PORT.replace(Some(Arc::clone(&port)));

        let get = tokio::spawn(ipc_get_state(ctx(), vec![json!("studio")]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "getHostCliTools");
        assert_eq!(parsed["data"]["args"]["args"], json!(["studio"]));
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"autoUpdate":true,"tools":[]}"#),
        );
        assert_eq!(
            get.await.unwrap().unwrap(),
            Some(json!({"autoUpdate": true, "tools": []}))
        );

        for (call, args, expected) in [
            (
                ipc_install as fn(IpcContext, Vec<Value>) -> Handled,
                vec![json!("codex"), json!("studio")],
                json!(["install", "codex", "studio"]),
            ),
            (
                ipc_check,
                vec![Value::Null, json!("studio")],
                json!(["check", null, "studio"]),
            ),
            (
                ipc_update,
                vec![json!("claude_code"), json!("studio")],
                json!(["update", "claude_code", "studio"]),
            ),
        ] {
            let run = tokio::spawn(call(ctx(), args));
            let frame = frames.recv().await.unwrap();
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(parsed["data"]["method"], "runHostCliTools");
            assert_eq!(parsed["data"]["args"]["args"], expected);
            apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("{}"));
            assert_eq!(run.await.unwrap().unwrap(), Some(json!({})));
        }
        HOST_PORT.replace(None);
    }
}
