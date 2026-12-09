//! Direct `Route::Core` IPC and core JSON-RPC handlers for all 12 accounts,
//! orchestration, and tab selection channels.

use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::ipc::{Handled, IpcContext};
use crate::server::{Answer, Call, Events, Fault, Registry, Reply};

static MAIN_EVENTS: Mutex<Option<Events>> = Mutex::new(None);

/// Unique per-process identifier for this `momo-core` instance so Main and Renderer can distinguish
/// a genuine Core restart (fresh `rev 0`) from an in-process stale replay.
static CORE_INSTANCE_ID: LazyLock<String> = LazyLock::new(|| {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("core-{}-{ms}", std::process::id())
});

pub fn core_instance_id() -> &'static str {
    CORE_INSTANCE_ID.as_str()
}

#[cfg(any(test, feature = "test-support"))]
pub fn clear_main_events_for_test() {
    *MAIN_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Emits an `accounts.changed` event to the subscribed Node Main process so all open desktop
/// windows and authorized paired web pages stay synced with Rust Core's authoritative store.
pub fn notify_accounts_changed(
    reg: &AccountRegistry,
    disabled_account_id: Option<&str>,
    removed_account_id: Option<&str>,
) {
    let Ok(list) = reg.list() else {
        return;
    };
    let mut payload = json!({
        "coreInstanceId": CORE_INSTANCE_ID.as_str(),
        "accounts": list.accounts,
        "revision": list.revision,
    });
    if let Some(id) = disabled_account_id {
        payload["disabledAccountId"] = json!(id);
    }
    if let Some(id) = removed_account_id {
        payload["removedAccountId"] = json!(id);
    }
    if let Some(events) = MAIN_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
    {
        events.send("accounts.changed", &payload);
    }
}

/// Emits an `orchestration.changed` event to the subscribed Node Main process.
pub fn notify_orchestration_changed(reg: &AccountRegistry) {
    let Ok(orch) = reg.orchestration_get() else {
        return;
    };
    let payload = json!({
        "coreInstanceId": CORE_INSTANCE_ID.as_str(),
        "config": orch.config,
        "revision": orch.revision,
    });
    if let Some(events) = MAIN_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
    {
        events.send("orchestration.changed", &payload);
    }
}

/// Emits a `usage.changed` event to the subscribed Node Main process when the shared
/// profile's `UsageBook` changes (readings, cooldowns, or LRU rotation assignments), so Main's
/// worker/new-session account selection always sees fresh headroom and cooldown state.
pub fn notify_usage_changed_for_file(book_file: &Path) {
    let Some(events) = MAIN_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
    else {
        return;
    };
    let reg = super::shared_registry();
    if book_file.parent() != Some(reg.user_data()) {
        return;
    }
    let Ok(list) = reg.list() else {
        return;
    };
    let overview = crate::usage::book_for_dir(reg.user_data()).overview(
        &list.accounts,
        crate::usage::UsageSort::default(),
        crate::clock::now_ms(),
    );
    if let Ok(payload) = serde_json::to_value(overview) {
        events.send("usage.changed", &payload);
    }
}

use super::store::AccountRegistry;
use super::types::{
    AccountIdRequest, AccountModelDescriptor, AddApiRequest, AddCliCancelRequest,
    AddCliStartRequest, AddOmpRequest, CliLoginStatusRequest, OrchestrationConfig,
    SetTabSelectionRequest, SetTabSelectionResponse, UpdateAccountRequest,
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

/// Strictly parses `orchestration:update` payloads, supporting either a direct `OrchestrationConfig`
/// object or `{ "config": OrchestrationConfig, "expectedRevision"?: u64 }`, while rejecting malformed
/// wrappers or unknown keys instead of falling back to an empty config that would wipe roles.
fn parse_orchestration_update_value(
    value: &Value,
) -> Result<(OrchestrationConfig, Option<u64>), Fault> {
    let Some(obj) = value.as_object() else {
        return Err(Fault::new(
            "invalid_params",
            "orchestration:update requires a JSON object argument",
        ));
    };
    if let Some(inner) = obj.get("config") {
        let mut expected_revision: Option<u64> = None;
        for (k, v) in obj {
            match k.as_str() {
                "config" => {}
                "expectedRevision" => {
                    if !v.is_null() {
                        expected_revision = Some(v.as_u64().ok_or_else(|| {
                            Fault::new(
                                "invalid_params",
                                "orchestration:update `expectedRevision` must be a non-negative integer",
                            )
                        })?);
                    }
                }
                _ => {
                    return Err(Fault::new(
                        "invalid_params",
                        format!("orchestration:update wrapper contains unknown field `{k}`"),
                    ));
                }
            }
        }
        if !inner.is_object() {
            return Err(Fault::new(
                "invalid_params",
                "orchestration:update `config` must be a JSON object",
            ));
        }
        let cfg = serde_json::from_value::<OrchestrationConfig>(inner.clone())
            .map_err(|err| Fault::new("invalid_params", err.to_string()))?;
        return Ok((cfg, expected_revision));
    }
    let cfg = serde_json::from_value::<OrchestrationConfig>(value.clone())
        .map_err(|err| Fault::new("invalid_params", err.to_string()))?;
    Ok((cfg, None))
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

/// `momo_app`'s `orchestration.*` actions on this computer: the same `accounts:list`, `orchestration:get` and
/// `orchestration:update` answers Settings › Orchestration reads, over the registry main's accounts bridge uses.
pub fn agent_call(channel: &str, args: &[Value]) -> Result<Value, Fault> {
    let reg = super::shared_registry();
    let answer = match channel {
        "accounts:list" => {
            let list = reg
                .list()
                .map_err(|err| Fault::new("corrupt_accounts_store", err))?;
            reg.backfill_claude(&list);
            to_ipc_value(&list)?
        }
        "orchestration:get" => to_ipc_value(
            &reg.orchestration_get()
                .map_err(|err| Fault::new("corrupt_orchestration_store", err))?,
        )?,
        "orchestration:update" => {
            let raw = args.first().filter(|v| !v.is_null()).ok_or_else(|| {
                Fault::new(
                    "invalid_params",
                    "orchestration:update requires a JSON object argument",
                )
            })?;
            let (config, expected_revision) = parse_orchestration_update_value(raw)?;
            let response = reg.orchestration_update_checked(config, expected_revision);
            if response.ok {
                notify_orchestration_changed(&reg);
            }
            to_ipc_value(&response)?
        }
        other => {
            return Err(Fault::new(
                "invalid_params",
                format!("{other} is no orchestration channel"),
            ));
        }
    };
    Ok(answer.unwrap_or(Value::Null))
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
    registry.add("accounts.subscribe", rpc_accounts_subscribe);
    registry.add(
        "accounts.ensureInitialized",
        rpc_accounts_ensure_initialized,
    );
    registry.add("accounts.syncOmpModels", rpc_accounts_sync_omp_models);
    registry.add("accounts.resolveSession", rpc_accounts_resolve_session);
    registry.add("orchestration.get", rpc_orchestration_get);
    registry.add("orchestration.update", rpc_orchestration_update);
    registry.add("tabs.setSelection", rpc_tabs_set_selection);
}

// ---- direct core IPC handlers (`crates/core/src/ipc/mod.rs`) ----

pub fn ipc_accounts_list(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let reg = registry_for(ctx.user_data.as_deref());
        let list = reg
            .list()
            .map_err(|err| Fault::new("corrupt_accounts_store", err))?;
        reg.backfill_claude(&list);
        if args.first().and_then(Value::as_bool) == Some(true) && ctx.caller.conn_id.is_none() {
            reg.revalidate_catalogs(&list.accounts);
        }
        to_ipc_value(&list)
    })
}

pub fn ipc_accounts_probe_host(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let opts: ProbeHostArgs = parse_optional_arg(&args, ProbeHostArgs::default())?;
        let reg = registry_for(ctx.user_data.as_deref());
        let response = reg
            .probe_host(opts.probe_versions, opts.timeout_ms.unwrap_or(2_000))
            .await;
        to_ipc_value(&response)
    })
}

pub(super) fn caller_login_owner(caller: &crate::ipc::Caller) -> String {
    if caller.key.starts_with("paired-account:") && caller.device_id.is_some() {
        return caller.key.clone();
    }
    if let Some(device_id) = caller.device_id.as_deref().filter(|s| !s.is_empty()) {
        return format!("device:{device_id}");
    }
    if let Some(conn_id) = caller.conn_id.as_deref().filter(|s| !s.is_empty()) {
        return format!("conn:{conn_id}");
    }
    "local".to_owned()
}

async fn cli_sign_in(
    reg: Arc<AccountRegistry>,
    request: Value,
    owner: &str,
) -> Result<super::AddCliStartResponse, Fault> {
    if request["mode"] == "reauthenticate" {
        let id = request["id"]
            .as_str()
            .ok_or_else(|| Fault::new("invalid_params", "Missing account ID."))?;
        return reg
            .reauthenticate(id, owner)
            .await
            .map_err(|err| Fault::new("invalid_params", err));
    }
    if request["mode"] == "submit_code" {
        let id = request["loginId"]
            .as_str()
            .ok_or_else(|| Fault::new("invalid_params", "Missing login ID."))?;
        let code = request["code"]
            .as_str()
            .ok_or_else(|| Fault::new("invalid_params", "Missing authorization code."))?;
        reg.answer_cli_login(id, owner, code)
            .await
            .map_err(|err| Fault::new("invalid_params", err))?;
        return Ok(super::AddCliStartResponse {
            login_id: Some(id.to_owned()),
            account: None,
            auth_url: None,
            status: "pending".into(),
            error: None,
        });
    }
    let request: AddCliStartRequest = serde_json::from_value(request)
        .map_err(|_| Fault::new("invalid_params", "Invalid CLI sign-in request."))?;
    let response = reg.add_cli_start_for_caller(request, owner).await;
    if let Some(account) = &response.account {
        reg.revalidate_catalogs(std::slice::from_ref(account));
        notify_accounts_changed(&reg, None, None);
    }
    Ok(response)
}

pub fn ipc_accounts_add_cli_start(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let request = parse_required_arg(&args, "accounts:add-cli-start")?;
        let response = cli_sign_in(
            registry_for(ctx.user_data.as_deref()),
            request,
            &caller_login_owner(&ctx.caller),
        )
        .await?;
        to_ipc_value(&response)
    })
}

pub fn ipc_accounts_add_cli_cancel(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: AddCliCancelRequest = parse_required_arg(&args, "accounts:add-cli-cancel")?;
        let reg = registry_for(ctx.user_data.as_deref());
        reg.cli_login_status_for_caller(&req.login_id, &caller_login_owner(&ctx.caller))
            .map_err(|msg| Fault::new("forbidden", msg))?;
        let response = reg.add_cli_cancel(&req.login_id).await;
        if response.ok {
            notify_accounts_changed(&reg, None, None);
        }
        to_ipc_value(&response)
    })
}

pub fn ipc_accounts_add_api(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: AddApiRequest = parse_required_arg(&args, "accounts:add-api")?;
        let reg = registry_for(ctx.user_data.as_deref());
        let response = reg.add_api(req);
        if let Some(account) = &response.account {
            reg.revalidate_catalogs(std::slice::from_ref(account));
            notify_accounts_changed(&reg, None, None);
        }
        to_ipc_value(&response)
    })
}

pub fn ipc_accounts_add_omp(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: AddOmpRequest = parse_required_arg(&args, "accounts:add-omp")?;
        let reg = registry_for(ctx.user_data.as_deref());
        let response = reg.add_omp(req);
        if let Some(account) = &response.account {
            reg.revalidate_catalogs(std::slice::from_ref(account));
            notify_accounts_changed(&reg, None, None);
        }
        to_ipc_value(&response)
    })
}

pub fn ipc_accounts_update(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(raw) = args.first().filter(|raw| raw.get("apiKey").is_some()) {
            let invalid = || Fault::new("invalid_params", "Invalid API key replacement.");
            let id = raw["id"].as_str().ok_or_else(invalid)?;
            let key = raw["apiKey"].as_str().ok_or_else(invalid)?;
            if raw.as_object().map(|o| o.len()) != Some(2) {
                return Err(invalid());
            }
            let reg = registry_for(ctx.user_data.as_deref());
            let result = reg
                .replace_api_key(id, key)
                .map_err(|msg| Fault::new("invalid_params", msg))?;
            return to_ipc_value(&result);
        }
        let req: UpdateAccountRequest = parse_required_arg(&args, "accounts:update")?;
        let disabled_id = (req.enabled == Some(false)).then(|| req.id.clone());
        let reg = registry_for(ctx.user_data.as_deref());
        let response = reg.update(req);
        if response.ok {
            notify_accounts_changed(&reg, disabled_id.as_deref(), None);
        }
        to_ipc_value(&response)
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VerifyRequest {
    id: String,
    #[serde(default)]
    models_only: bool,
}

async fn verify_request(
    reg: &Arc<AccountRegistry>,
    req: VerifyRequest,
) -> super::AccountMutationResponse {
    if req.models_only {
        let mut rx = reg.start_catalog(req.id.clone(), true);
        let result = rx
            .wait_for(|r| r.is_some())
            .await
            .ok()
            .and_then(|r| r.clone())
            .unwrap_or_else(|| Err("Model discovery interrupted.".into()));
        return super::AccountMutationResponse {
            ok: result.is_ok(),
            account: reg.get_account(&req.id),
            error: result.err(),
        };
    }
    let res = reg.verify(&req.id).await;
    if res.ok {
        reg.start_catalog(req.id, true);
    }
    res
}

pub fn ipc_accounts_verify(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: VerifyRequest = parse_required_arg(&args, "accounts:verify")?;
        let reg = registry_for(ctx.user_data.as_deref());
        let response = verify_request(&reg, req).await;
        if response.account.is_some() {
            notify_accounts_changed(&reg, None, None);
        }
        to_ipc_value(&response)
    })
}

/// Initiator-scoped status & late OAuth `authUrl` lookup for an in-flight CLI login.
/// Allows both local desktop windows and the paired `accounts-admin` caller that started `loginId`
/// to poll late (>1.2 s) OAuth URLs, while refusing any other caller with `forbidden`.
pub fn ipc_accounts_cli_login_status(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: CliLoginStatusRequest = parse_required_arg(&args, "accounts:cli-login-status")?;
        let reg = registry_for(ctx.user_data.as_deref());
        let owner = caller_login_owner(&ctx.caller);
        let response = reg
            .cli_login_status_for_caller(&req.login_id, &owner)
            .map_err(|msg| Fault::new("forbidden", msg))?;
        to_ipc_value(&response)
    })
}

pub fn ipc_accounts_remove(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let req: AccountIdRequest = parse_required_arg(&args, "accounts:remove")?;
        let reg = registry_for(ctx.user_data.as_deref());
        // `reg.remove` emits `accounts.changed` (with `removedAccountId`) + `orchestration.changed`
        // immediately after metadata commit even if post-commit file cleanup hits an OS error.
        let response = reg.remove(&req.id);
        to_ipc_value(&response)
    })
}

pub fn ipc_orchestration_get(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let reg = registry_for(ctx.user_data.as_deref());
        let orch = reg
            .orchestration_get()
            .map_err(|err| Fault::new("corrupt_orchestration_store", err))?;
        to_ipc_value(&orch)
    })
}

pub fn ipc_orchestration_update(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let raw = args.first().filter(|v| !v.is_null()).ok_or_else(|| {
            Fault::new(
                "invalid_params",
                "orchestration:update requires a JSON object argument",
            )
        })?;
        let (config, expected_revision) = parse_orchestration_update_value(raw)?;
        let reg = registry_for(ctx.user_data.as_deref());
        let response = reg.orchestration_update_checked(config, expected_revision);
        if response.ok {
            notify_orchestration_changed(&reg);
        }
        to_ipc_value(&response)
    })
}

/// Atomic `tabs:set-selection`: validates `accountId` is registered & enabled, rejects `"busy"`
/// if the tab is streaming, updates lane/pool `account_id` + `backend` + `model`, and supports
/// fast in-lane `set_model` when `account_id` is unchanged.
pub fn ipc_tabs_set_selection(ctx: IpcContext, args: Vec<Value>) -> Handled {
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

    let has_lane = crate::hooks::has_live_lane(&req.tab_id);
    let port_connected = crate::hooks::tabs_connected();

    if !has_lane && !(ctx.is_some() && port_connected) {
        return SetTabSelectionResponse {
            ok: false,
            error: Some("tab_not_found".to_owned()),
        };
    }

    // IPC callers (renderer/web windows) MUST be validated through the connected tabs port
    // (window ownership + pool busy check) BEFORE mutating any live sidecar lane.
    if ctx.is_some() && !port_connected {
        return SetTabSelectionResponse {
            ok: false,
            error: Some("tabs_disconnected".to_owned()),
        };
    }

    // Check busy state BEFORE resolving accounts or performing any no-op short-circuit.
    if has_lane && crate::hooks::is_lane_busy(&req.tab_id).await {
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

    // Order matters: when an IPC caller invokes `tabs:set-selection`, ALWAYS verify window
    // ownership & pool busy state via `forward_set_selection` BEFORE mutating the live sidecar
    // lane, and propagate ANY `false` or downstream error faithfully.
    if let Some(ipc_ctx) = ctx {
        let payload = json!({
            "tabId": req.tab_id,
            "accountId": resolved.account_id,
            "backend": resolved.backend,
            "modelId": req.model_id,
            "subProvider": req.sub_provider,
            "isolatedEnv": resolved.isolated_env,
        });
        match crate::hooks::forward_set_selection(ipc_ctx, payload).await {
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
        match crate::hooks::set_tab_selection(
            &req.tab_id,
            crate::hooks::Selection {
                account_id: resolved.account_id.clone(),
                backend: resolved.backend,
                model_id: req.model_id.clone(),
                sub_provider: req.sub_provider.clone(),
                isolated_env: resolved.isolated_env.clone(),
                custom_base_url: resolved.custom_base_url.clone(),
            },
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
        let reg = super::shared_registry();
        let list = reg
            .list()
            .map_err(|err| Fault::new("corrupt_accounts_store", err))?;
        reg.backfill_claude(&list);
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
    let request = match call.params() {
        Ok(request) => request,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let response = cli_sign_in(super::shared_registry(), request, "local").await?;
        Reply::json(&response)
    })
}

fn rpc_accounts_add_cli_cancel(call: Call) -> Answer {
    let req: AddCliCancelRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let reg = super::shared_registry();
        let res = reg.add_cli_cancel(&req.login_id).await;
        if res.ok {
            notify_accounts_changed(&reg, None, None);
        }
        Reply::json(&res)
    })
}

fn rpc_accounts_add_api(call: Call) -> Answer {
    let req: AddApiRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let reg = super::shared_registry();
        let res = reg.add_api(req);
        if let Some(account) = &res.account {
            reg.revalidate_catalogs(std::slice::from_ref(account));
            notify_accounts_changed(&reg, None, None);
        }
        Reply::json(&res)
    })
}

fn rpc_accounts_add_omp(call: Call) -> Answer {
    let req: AddOmpRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let reg = super::shared_registry();
        let res = reg.add_omp(req);
        if let Some(account) = &res.account {
            reg.revalidate_catalogs(std::slice::from_ref(account));
            notify_accounts_changed(&reg, None, None);
        }
        Reply::json(&res)
    })
}

fn rpc_accounts_update(call: Call) -> Answer {
    let req: UpdateAccountRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let disabled_id = (req.enabled == Some(false)).then(|| req.id.clone());
        let reg = super::shared_registry();
        let res = reg.update(req);
        if res.ok {
            notify_accounts_changed(&reg, disabled_id.as_deref(), None);
        }
        Reply::json(&res)
    })
}

fn rpc_accounts_verify(call: Call) -> Answer {
    let req: VerifyRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let reg = super::shared_registry();
        let res = verify_request(&reg, req).await;
        if res.account.is_some() {
            notify_accounts_changed(&reg, None, None);
        }
        Reply::json(&res)
    })
}

fn rpc_accounts_remove(call: Call) -> Answer {
    let req: AccountIdRequest = match call.params() {
        Ok(req) => req,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let reg = super::shared_registry();
        let res = reg.remove(&req.id);
        Reply::json(&res)
    })
}

fn rpc_accounts_ensure_initialized(call: Call) -> Answer {
    let params: SubscribeParams = call
        .params::<Option<SubscribeParams>>()
        .ok()
        .flatten()
        .unwrap_or(SubscribeParams { user_data: None });
    Box::pin(async move {
        let reg = match params.user_data.as_deref().filter(|s| !s.is_empty()) {
            Some(dir) => super::registry_for_dir(Path::new(dir)),
            None => super::shared_registry(),
        };
        reg.ensure_initialized()
            .map_err(|err| Fault::new("accounts_init_failed", err))?;
        Reply::json(&json!({ "ok": true }))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncOmpModelsParams {
    models: Vec<AccountModelDescriptor>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    user_data: Option<String>,
}

fn rpc_accounts_sync_omp_models(call: Call) -> Answer {
    let params: SyncOmpModelsParams = match call.params() {
        Ok(params) => params,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let reg = match params.user_data.as_deref().filter(|s| !s.is_empty()) {
            Some(dir) => super::registry_for_dir(Path::new(dir)),
            None => super::shared_registry(),
        };
        let target_account_id = params
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (matched, updated) = reg
            .sync_omp_models_for_account_detailed(target_account_id, params.models)
            .map_err(|err| Fault::new("accounts_sync_failed", err))?;
        Reply::json(&json!({ "ok": matched, "updated": updated }))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubscribeParams {
    #[serde(default)]
    user_data: Option<String>,
}

fn rpc_accounts_subscribe(call: Call) -> Answer {
    let params: SubscribeParams = call
        .params::<Option<SubscribeParams>>()
        .ok()
        .flatten()
        .unwrap_or(SubscribeParams { user_data: None });
    let events = call.events.clone();
    Box::pin(async move {
        *MAIN_EVENTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(events);
        let reg = match params.user_data.as_deref().filter(|s| !s.is_empty()) {
            Some(dir) => {
                super::configure_profile_dir(Path::new(dir));
                super::registry_for_dir(Path::new(dir))
            }
            None => super::shared_registry(),
        };
        let (accounts, accounts_error) = match reg.list() {
            Ok(list) => {
                reg.backfill_claude(&list);
                (list, None)
            }
            Err(err) => (
                super::types::AccountsListResponse {
                    accounts: Vec::new(),
                    revision: 0,
                    core_instance_id: Some(CORE_INSTANCE_ID.to_string()),
                },
                Some(err),
            ),
        };
        reg.revalidate_catalogs(&accounts.accounts);
        let (orchestration, orchestration_error) = match reg.orchestration_get() {
            Ok(orch) => (orch, None),
            Err(err) => (
                super::types::OrchestrationGetResponse {
                    config: OrchestrationConfig::default(),
                    revision: 0,
                    core_instance_id: Some(CORE_INSTANCE_ID.to_string()),
                },
                Some(err),
            ),
        };
        let usage = crate::usage::book_for_dir(reg.user_data()).overview(
            &accounts.accounts,
            crate::usage::UsageSort::default(),
            crate::clock::now_ms(),
        );
        Reply::json(&json!({
            "coreInstanceId": CORE_INSTANCE_ID.as_str(),
            "accounts": accounts,
            "orchestration": orchestration,
            "usage": usage,
            "accountsError": accounts_error,
            "orchestrationError": orchestration_error,
        }))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolveSessionParams {
    account_id: String,
    #[serde(default)]
    user_data: Option<String>,
}

fn rpc_accounts_resolve_session(call: Call) -> Answer {
    let params: ResolveSessionParams = match call.params() {
        Ok(params) => params,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let reg = match params.user_data.as_deref().filter(|s| !s.is_empty()) {
            Some(dir) => super::registry_for_dir(Path::new(dir)),
            None => super::shared_registry(),
        };
        let resolved = reg
            .resolve_session(&params.account_id)
            .map_err(|msg| Fault::new("invalid_account", msg))?;
        Reply::json(&json!({
            "accountId": resolved.account_id,
            "backend": resolved.backend,
            "isolatedEnv": resolved.isolated_env,
            "customBaseUrl": resolved.custom_base_url,
        }))
    })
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
    let (config, expected_revision) = match parse_orchestration_update_value(&raw) {
        Ok(parsed) => parsed,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let reg = super::shared_registry();
        let res = reg.orchestration_update_checked(config, expected_revision);
        if res.ok {
            notify_orchestration_changed(&reg);
        }
        Reply::json(&res)
    })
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
