//! Direct `Route::Core` IPC and core JSON-RPC handlers for all 12 accounts,
//! orchestration, and tab selection channels.

use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::ipc::{Handled, IpcContext};
use crate::server::{Answer, Call, Fault, Registry, Reply};

use super::store::AccountRegistry;
use super::types::{
    AccountIdRequest, AddApiRequest, AddCliCancelRequest, AddCliStartRequest, AddOmpRequest,
    OrchestrationConfig, SetTabSelectionRequest, SetTabSelectionResponse, UpdateAccountRequest,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProbeHostArgs {
    #[serde(default = "default_true")]
    probe_versions: bool,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

impl Default for ProbeHostArgs {
    fn default() -> Self {
        Self {
            probe_versions: true,
            timeout_ms: Some(2_000),
        }
    }
}

fn default_true() -> bool {
    true
}

/// Strictly parses `orchestration:update` payloads, rejecting malformed `{ "config": ... }`
/// wrappers or unknown keys instead of falling back to a `Default` empty config that would wipe
/// existing roles.
fn parse_orchestration_update_value(value: &Value) -> Result<OrchestrationConfig, Fault> {
    let Some(obj) = value.as_object() else {
        return Err(Fault::new(
            "invalid_params",
            "orchestration:update requires a JSON object argument",
        ));
    };
    if let Some(inner) = obj.get("config") {
        if obj.len() != 1 {
            return Err(Fault::new(
                "invalid_params",
                "orchestration:update wrapper must only contain `config`",
            ));
        }
        if !inner.is_object() {
            return Err(Fault::new(
                "invalid_params",
                "orchestration:update `config` must be a JSON object",
            ));
        }
        return serde_json::from_value::<OrchestrationConfig>(inner.clone())
            .map_err(|err| Fault::new("invalid_params", err.to_string()));
    }
    serde_json::from_value::<OrchestrationConfig>(value.clone())
        .map_err(|err| Fault::new("invalid_params", err.to_string()))
}

fn registry_for(user_data: Option<&Path>) -> Arc<AccountRegistry> {
    if let Some(dir) = user_data {
        return super::registry_for_dir(dir);
    }
    super::shared_registry()
}

fn parse_required_arg<T>(args: &[Value], name: &str) -> Result<T, Fault>
where
    T: for<'de> Deserialize<'de>,
{
    let Some(arg) = args.first().filter(|v| !v.is_null()) else {
        return Err(Fault::new(
            "invalid_params",
            format!("{name} requires a JSON object argument"),
        ));
    };
    serde_json::from_value(arg.clone()).map_err(|err| Fault::new("invalid_params", err.to_string()))
}

fn parse_optional_arg<T>(args: &[Value], fallback: T) -> Result<T, Fault>
where
    T: for<'de> Deserialize<'de>,
{
    match args.first() {
        None | Some(Value::Null) => Ok(fallback),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|err| Fault::new("invalid_params", err.to_string())),
    }
}

fn to_ipc_value<T: serde::Serialize>(value: &T) -> Result<Option<Value>, Fault> {
    serde_json::to_value(value)
        .map(Some)
        .map_err(|err| Fault::new("internal", err.to_string()))
}

/// Registers `accounts.*`, `orchestration.*`, and `tabs.setSelection` JSON-RPC methods on [`Registry`].
pub fn register(registry: &mut Registry) {
    registry.add("accounts.list", rpc_accounts_list);
    registry.add("accounts.probeHost", rpc_accounts_probe_host);
    registry.add("accounts.addCliStart", rpc_accounts_add_cli_start);
    registry.add("accounts.addCliCancel", rpc_accounts_add_cli_cancel);
    registry.add("accounts.addApi", rpc_accounts_add_api);
    registry.add("accounts.addOmp", rpc_accounts_add_omp);
    registry.add("accounts.update", rpc_accounts_update);
    registry.add("accounts.verify", rpc_accounts_verify);
    registry.add("accounts.remove", rpc_accounts_remove);
    registry.add("orchestration.get", rpc_orchestration_get);
    registry.add("orchestration.update", rpc_orchestration_update);
    registry.add("tabs.setSelection", rpc_tabs_set_selection);
}

// ---- direct core IPC handlers (`crates/core/src/ipc/mod.rs`) ----

pub(crate) fn ipc_accounts_list(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let reg = registry_for(ctx.user_data.as_deref());
        let list = reg
            .list()
            .map_err(|err| Fault::new("corrupt_accounts_store", err))?;
        to_ipc_value(&list)
    })
}

pub(crate) fn ipc_accounts_probe_host(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let opts: ProbeHostArgs = parse_optional_arg(&args, ProbeHostArgs::default())?;
        let reg = registry_for(ctx.user_data.as_deref());
        let response = reg
            .probe_host(opts.probe_versions, opts.timeout_ms.unwrap_or(2_000))
            .await;
        to_ipc_value(&response)
    })
}

pub(crate) fn ipc_accounts_add_cli_start(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: AddCliStartRequest = parse_required_arg(&args, "accounts:add-cli-start")?;
        let reg = registry_for(ctx.user_data.as_deref());
        let response = reg.add_cli_start(req).await;
        to_ipc_value(&response)
    })
}

pub(crate) fn ipc_accounts_add_cli_cancel(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: AddCliCancelRequest = parse_required_arg(&args, "accounts:add-cli-cancel")?;
        let reg = registry_for(ctx.user_data.as_deref());
        let response = reg.add_cli_cancel(&req.login_id).await;
        to_ipc_value(&response)
    })
}

pub(crate) fn ipc_accounts_add_api(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: AddApiRequest = parse_required_arg(&args, "accounts:add-api")?;
        let reg = registry_for(ctx.user_data.as_deref());
        to_ipc_value(&reg.add_api(req))
    })
}

pub(crate) fn ipc_accounts_add_omp(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: AddOmpRequest = parse_required_arg(&args, "accounts:add-omp")?;
        let reg = registry_for(ctx.user_data.as_deref());
        to_ipc_value(&reg.add_omp(req))
    })
}

pub(crate) fn ipc_accounts_update(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: UpdateAccountRequest = parse_required_arg(&args, "accounts:update")?;
        let reg = registry_for(ctx.user_data.as_deref());
        to_ipc_value(&reg.update(req))
    })
}

pub(crate) fn ipc_accounts_verify(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: AccountIdRequest = parse_required_arg(&args, "accounts:verify")?;
        let reg = registry_for(ctx.user_data.as_deref());
        to_ipc_value(&reg.verify(&req.id))
    })
}

pub(crate) fn ipc_accounts_remove(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: AccountIdRequest = parse_required_arg(&args, "accounts:remove")?;
        let reg = registry_for(ctx.user_data.as_deref());
        to_ipc_value(&reg.remove(&req.id))
    })
}

pub(crate) fn ipc_orchestration_get(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let reg = registry_for(ctx.user_data.as_deref());
        let orch = reg
            .orchestration_get()
            .map_err(|err| Fault::new("corrupt_orchestration_store", err))?;
        to_ipc_value(&orch)
    })
}

pub(crate) fn ipc_orchestration_update(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let raw = args.first().filter(|v| !v.is_null()).ok_or_else(|| {
            Fault::new(
                "invalid_params",
                "orchestration:update requires a JSON object argument",
            )
        })?;
        let config = parse_orchestration_update_value(raw)?;
        let reg = registry_for(ctx.user_data.as_deref());
        to_ipc_value(&reg.orchestration_update(config))
    })
}

/// Atomic `tabs:set-selection`: validates `accountId` is registered & enabled, rejects `"busy"`
/// if the tab is streaming, updates lane/pool `account_id` + `backend` + `model`, and supports
/// fast in-lane `set_model` when `account_id` is unchanged.
pub(crate) fn ipc_tabs_set_selection(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: SetTabSelectionRequest = parse_required_arg(&args, "tabs:set-selection")?;
        let reg = registry_for(ctx.user_data.as_deref());
        let response = apply_tab_selection(&reg, Some(ctx), req).await;
        to_ipc_value(&response)
    })
}

pub async fn apply_tab_selection(
    reg: &AccountRegistry,
    ctx: Option<IpcContext>,
    req: SetTabSelectionRequest,
) -> SetTabSelectionResponse {
    if req.tab_id.trim().is_empty() {
        return SetTabSelectionResponse {
            ok: false,
            error: Some("tabId must not be empty".to_owned()),
        };
    }
    if req.account_id.trim().is_empty() {
        return SetTabSelectionResponse {
            ok: false,
            error: Some("accountId must not be empty".to_owned()),
        };
    }
    if req.model_id.trim().is_empty() {
        return SetTabSelectionResponse {
            ok: false,
            error: Some("modelId must not be empty".to_owned()),
        };
    }

    let has_lane = crate::sidecar::has_live_lane(&req.tab_id);
    let can_forward = ctx.is_some() && crate::ipc::tabs::is_connected();

    if !has_lane && !can_forward {
        return SetTabSelectionResponse {
            ok: false,
            error: Some("tab_not_found".to_owned()),
        };
    }

    // Check busy state BEFORE resolving accounts or performing any no-op short-circuit.
    if has_lane && crate::sidecar::is_lane_busy(&req.tab_id).await {
        return SetTabSelectionResponse {
            ok: false,
            error: Some("busy".to_owned()),
        };
    }

    let resolved = match reg.resolve_session(&req.account_id) {
        Ok(resolved) => resolved,
        Err(err) => {
            return SetTabSelectionResponse {
                ok: false,
                error: Some(err),
            };
        }
    };

    let mut applied = false;

    // Order matters: when the tabs port (pool) is connected, verify window ownership & pool busy
    // state via `forward_set_selection` BEFORE mutating the live sidecar lane, and propagate ANY
    // `false` or downstream error faithfully (never returning `ok: true` on rejection!).
    if let Some(ipc_ctx) = ctx
        && crate::ipc::tabs::is_connected()
    {
        let payload = json!({
            "tabId": req.tab_id,
            "accountId": resolved.account_id,
            "backend": resolved.backend,
            "modelId": req.model_id,
            "subProvider": req.sub_provider,
        });
        match crate::ipc::tabs::forward_set_selection(ipc_ctx, payload).await {
            Ok(Some(Value::Bool(true))) => {
                applied = true;
            }
            Ok(Some(Value::Bool(false))) => {
                return SetTabSelectionResponse {
                    ok: false,
                    error: Some("selection rejected".to_owned()),
                };
            }
            Ok(Some(val)) if val.get("ok").and_then(Value::as_bool) == Some(true) => {
                applied = true;
            }
            Ok(Some(val)) if val.get("ok").and_then(Value::as_bool) == Some(false) => {
                let err = val
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("selection rejected")
                    .to_owned();
                return SetTabSelectionResponse {
                    ok: false,
                    error: Some(err),
                };
            }
            Ok(None) => {
                return SetTabSelectionResponse {
                    ok: false,
                    error: Some("tab_not_found".to_owned()),
                };
            }
            Ok(Some(_)) => {
                return SetTabSelectionResponse {
                    ok: false,
                    error: Some("selection rejected".to_owned()),
                };
            }
            Err(fault) if fault.code == "busy" => {
                return SetTabSelectionResponse {
                    ok: false,
                    error: Some("busy".to_owned()),
                };
            }
            Err(fault) if fault.code == "tab_not_found" => {
                return SetTabSelectionResponse {
                    ok: false,
                    error: Some("tab_not_found".to_owned()),
                };
            }
            Err(fault) => {
                return SetTabSelectionResponse {
                    ok: false,
                    error: Some(fault.message),
                };
            }
        }
    }

    if has_lane {
        match crate::sidecar::set_tab_selection(
            &req.tab_id,
            resolved.account_id.clone(),
            resolved.backend,
            req.model_id.clone(),
            req.sub_provider.clone(),
            resolved.isolated_env.clone(),
            resolved.custom_base_url.clone(),
        )
        .await
        {
            Ok(()) => applied = true,
            Err(fault) if fault.code == "busy" => {
                return SetTabSelectionResponse {
                    ok: false,
                    error: Some("busy".to_owned()),
                };
            }
            Err(fault) => {
                return SetTabSelectionResponse {
                    ok: false,
                    error: Some(fault.message),
                };
            }
        }
    }

    if !applied {
        return SetTabSelectionResponse {
            ok: false,
            error: Some("tab_not_found".to_owned()),
        };
    }

    SetTabSelectionResponse {
        ok: true,
        error: None,
    }
}

// ---- core JSON-RPC methods ----

fn rpc_accounts_list(_call: Call) -> Answer {
    Box::pin(async move {
        let list = super::shared_registry()
            .list()
            .map_err(|err| Fault::new("corrupt_accounts_store", err))?;
        Reply::json(&list)
    })
}

fn rpc_accounts_probe_host(call: Call) -> Answer {
    let opts: ProbeHostArgs = match call.params::<Option<ProbeHostArgs>>() {
        Ok(opts) => opts.unwrap_or_default(),
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let res = super::shared_registry()
            .probe_host(opts.probe_versions, opts.timeout_ms.unwrap_or(2_000))
            .await;
        Reply::json(&res)
    })
}

fn rpc_accounts_add_cli_start(call: Call) -> Answer {
    let req: AddCliStartRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let res = super::shared_registry().add_cli_start(req).await;
        Reply::json(&res)
    })
}

fn rpc_accounts_add_cli_cancel(call: Call) -> Answer {
    let req: AddCliCancelRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let res = super::shared_registry().add_cli_cancel(&req.login_id).await;
        Reply::json(&res)
    })
}

fn rpc_accounts_add_api(call: Call) -> Answer {
    let req: AddApiRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move { Reply::json(&super::shared_registry().add_api(req)) })
}

fn rpc_accounts_add_omp(call: Call) -> Answer {
    let req: AddOmpRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move { Reply::json(&super::shared_registry().add_omp(req)) })
}

fn rpc_accounts_update(call: Call) -> Answer {
    let req: UpdateAccountRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move { Reply::json(&super::shared_registry().update(req)) })
}

fn rpc_accounts_verify(call: Call) -> Answer {
    let req: AccountIdRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move { Reply::json(&super::shared_registry().verify(&req.id)) })
}

fn rpc_accounts_remove(call: Call) -> Answer {
    let req: AccountIdRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move { Reply::json(&super::shared_registry().remove(&req.id)) })
}

fn rpc_orchestration_get(_call: Call) -> Answer {
    Box::pin(async move {
        let orch = super::shared_registry()
            .orchestration_get()
            .map_err(|err| Fault::new("corrupt_orchestration_store", err))?;
        Reply::json(&orch)
    })
}

fn rpc_orchestration_update(call: Call) -> Answer {
    let raw: Value = match call.params() {
        Ok(raw) => raw,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    let config = match parse_orchestration_update_value(&raw) {
        Ok(cfg) => cfg,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move { Reply::json(&super::shared_registry().orchestration_update(config)) })
}

fn rpc_tabs_set_selection(call: Call) -> Answer {
    let req: SetTabSelectionRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let reg = super::shared_registry();
        let res = apply_tab_selection(&reg, None, req).await;
        Reply::json(&res)
    })
}
