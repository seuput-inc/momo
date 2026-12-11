//! The CLI manager's wire. Main subscribes over the core RPC (`cliTools.subscribe {userData?, scheduled}`: the event
//! `cliTools.state` from then on, and the background timer when the launch checks on its own) and relays each state to
//! its windows as `cli-tools:state`. Pages call the core directly (`crates/core/src/ipc/mod.rs`):
//! `cli-tools:get-state`, `cli-tools:install <cli>`, `cli-tools:check [cli]`, `cli-tools:update <cli>`. A CLI is
//! named by its id (`claude_code`, `codex`, `antigravity`); no command or path crosses.
//!
//! A paired computer's CLIs: a page names the device after the CLI (`cli-tools:get-state <device>`,
//! `cli-tools:check <cli|null> <device>`, `cli-tools:install|update <cli> <device>`). The core asks that computer over the link; there its main
//! answers from its own manager through `cliTools.install|check|update {cli?}` and `cliTools.state`.

use std::path::Path;
use std::sync::Arc;

use momo_remote::remote::devices::machine;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{CliManager, MANAGED, configure_profile_dir, shared};
use crate::agent::types::ProviderCliKind;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Answer, Call, Fault, Registry, Reply};

pub fn register(registry: &mut Registry) {
    registry.add("cliTools.subscribe", rpc_subscribe);
    registry.add("cliTools.state", rpc_state);
    registry.add("cliTools.install", |call| rpc_action(call, Action::Install));
    registry.add("cliTools.check", |call| rpc_action(call, Action::Check));
    registry.add("cliTools.update", |call| rpc_action(call, Action::Update));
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

fn peer(device: String, method: &'static str, params: Value) -> Handled {
    Box::pin(async move { machine::request(&device, method, params).await.map(Some) })
}

fn forward_run(action: Action, args: &[Value], device: String) -> Handled {
    let mut params = json!({"action": action.name()});
    if let Some(cli) = args.first().filter(|v| !v.is_null()) {
        if cli_arg(args, 0, "host.cliTools.run").is_err() {
            return Box::pin(async {
                Err(Fault::new("invalid_preference_key", "Unknown CLI").marked())
            });
        }
        params["cli"] = cli.clone();
    }
    peer(device, "host.cliTools.run", params)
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
    if let Some(device) = machine::device(args.first()).map(str::to_owned) {
        return peer(device, "host.cliTools.get", json!({}));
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
    if let Some(device) = machine::device(args.get(1)).map(str::to_owned) {
        return forward_run(Action::Install, &args, device);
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
    if let Some(device) = machine::device(args.get(1)).map(str::to_owned) {
        return forward_run(Action::Check, &args, device);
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
    if let Some(device) = machine::device(args.get(1)).map(str::to_owned) {
        return forward_run(Action::Update, &args, device);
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

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;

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
    async fn paired_cli_channels_use_the_host_link() {
        for (handler, args) in [
            (
                ipc_get_state as fn(IpcContext, Vec<Value>) -> Handled,
                vec![json!("unknown")],
            ),
            (ipc_check, vec![Value::Null, json!("unknown")]),
            (ipc_install, vec![json!("codex"), json!("unknown")]),
            (ipc_update, vec![json!("claude_code"), json!("unknown")]),
        ] {
            assert_eq!(
                handler(ctx(), args).await.unwrap_err().code,
                "remote_unknown_device"
            );
        }
        assert_eq!(
            ipc_install(ctx(), vec![json!("generic_pty"), json!("unknown")])
                .await
                .unwrap_err()
                .code,
            "invalid_preference_key"
        );
    }
}
