//! Direct core IPC handlers for models, provider config, account rotation, and credit spend
//! (9 channels, H(c), routed `tauri-shell -> momo-core`).

use super::{file, file::keys};
use crate::accounts::{self, AccountStorageSummary, RotationStrategy};
use crate::agent::BackendId;
use crate::fs::path::omp_agent_dir;
use crate::prefs;
use crate::remote::devices::{host_call, machine};
use serde_json::{Value, json};
use std::path::PathBuf;

use crate::ipc::{Handled, IpcContext};
use crate::server::Fault;

pub(crate) fn register() {
    prefs::ipc::install_model_writers([
        ("accountRotation", ipc_account_rotation_set),
        ("creditSpend", ipc_credit_spend_set),
    ]);
}

// stock.bind selects the desktop worker connection. An omp update replaces its workers under the same name.
fn stock_lane() -> Result<file::StockLane, Fault> {
    let (host, events) = crate::stock::desktop().ok_or_else(|| {
        Fault::new(
            "models_unavailable",
            "Models and machine-settings service is not connected",
        )
    })?;
    Ok(file::StockLane {
        host: host.to_owned(),
        events,
    })
}

fn file_fault(fault: Fault) -> Fault {
    match fault.code.as_ref() {
        "provider_id_builtin"
        | "provider_builtin_delete"
        | "changed_on_disk"
        | "source_unavailable"
        | "invalid_content" => fault.marked(),
        _ => fault,
    }
}

/// Optional on legacy and setup calls only. A malformed selector must never become a host write.
fn profile_id(value: Option<&Value>) -> Result<Option<String>, Fault> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) if accounts::validate_safe_segment(id).is_ok() => {
            Ok(Some(id.clone()))
        }
        _ => Err(Fault::invalid_params("Invalid OMP account")),
    }
}

pub(super) async fn models_dir(
    user_data: Option<PathBuf>,
    account: Option<String>,
) -> Result<PathBuf, Fault> {
    let Some(id) = account else {
        return Ok(omp_agent_dir());
    };
    crate::server::on_pool(
        move || {
            let registry = user_data
                .as_deref()
                .map(accounts::registry_for_dir)
                .unwrap_or_else(accounts::shared_registry);
            let invalid =
                || Fault::new("invalid_account", "No enabled OMP account for this request");
            let resolved = registry.resolve_session(&id).map_err(|_| invalid())?;
            if resolved.backend != BackendId::Omp {
                return Err(invalid());
            }
            if let Some(path) = resolved.isolated_env.get("OMP_AGENT_DIR") {
                let dir = PathBuf::from(path);
                // Global configs can be symlinked. A managed account may never edit a host file through one.
                accounts::verify_no_symlink_escape(registry.user_data(), &file::models_path(&dir))
                    .map_err(|_| invalid())?;
                return Ok(dir);
            }
            if registry.get_account(&id).is_some_and(|account| {
                account.enabled
                    && matches!(
                        account.storage,
                        AccountStorageSummary::OmpProfile { isolated: false }
                    )
            }) {
                return Ok(omp_agent_dir());
            }
            Err(invalid())
        },
        "Resolving OMP provider directory panicked",
    )
    .await?
}

async fn remote_models(
    host: &str,
    action: &str,
    account: Option<String>,
    mut params: Value,
) -> Result<Value, Fault> {
    let method = if let Some(id) = account {
        params["accountId"] = Value::String(id);
        format!("host.models.account.{action}")
    } else {
        format!("host.models.{action}")
    };
    host_call::page_request(host, &method, params, None).await
}

pub(crate) async fn claude_key_providers(
    user_data: Option<PathBuf>,
    account: String,
) -> Result<Vec<String>, Fault> {
    let dir = models_dir(user_data, Some(account)).await?;
    let list = file::list(&stock_lane()?, &dir).await?;
    Ok(list["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row["id"].as_str()?;
            (super::claude_route::is_claude_key_id(id)
                && row["api"] == "anthropic-messages"
                && row["baseUrl"] == "https://api.anthropic.com"
                && row["auth"] == "apiKey"
                && row["hasApiKey"] != false)
                .then(|| id.to_owned())
        })
        .collect())
}

// The add-account wizard needs the installed login roster before it has an
// account. Do not read any models.yml in order to offer a new sign-in.
pub(crate) fn ipc_provider_roster(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    use super::file::Stock;
    Box::pin(async move {
        if let Some(host) = machine::device(args.first()) {
            return remote_models(host, "roster", None, json!({}))
                .await
                .map(Some);
        }
        let options = stock_lane()?.roster().await?;
        Ok(Some(json!({"providers": [], "options": options})))
    })
}

pub(crate) fn ipc_providers_list(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if args.get(1).is_some_and(|v| v["rosterOnly"] == true) {
        return ipc_provider_roster(ctx, args);
    }
    Box::pin(async move {
        let account = profile_id(args.get(1))?;
        if let Some(host) = machine::device(args.first()) {
            return remote_models(host, "list", account, json!({}))
                .await
                .map(Some);
        }
        let dir = models_dir(ctx.user_data, account).await?;
        file::list(&stock_lane()?, &dir)
            .await
            .map_err(file_fault)
            .map(Some)
    })
}

/// An empty account list is a definite no. If setup or the worker cannot probe, the answer is unknown.
pub(crate) fn ipc_signed_in(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let probe = async {
            let enabled = crate::tools::ipc::omp_enabled(ctx.user_data).await?;
            if !enabled {
                return Ok::<Value, Fault>(Value::Bool(false));
            }
            let lane = stock_lane()?;
            let own = crate::stock::desktop_env();
            let env = crate::tools::env::spawn_env_over(&own, false).await;
            let answer = crate::stock::request_in_process(
                &lane.events,
                &lane.host,
                "accounts.signedIn",
                &json!({"env": env}),
                std::time::Duration::from_secs(10),
            )
            .await?;
            Ok(answer["signedIn"].clone())
        }
        .await;
        Ok(Some(probe.unwrap_or(Value::Null)))
    })
}

pub(crate) fn ipc_provider_upsert(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let mut args = args.into_iter();
    let mut input = args.next().unwrap_or(Value::Null);
    let device = args.next();
    let account = profile_id(args.next().as_ref());
    if let Some(host) = machine::device(device.as_ref()).map(str::to_owned) {
        return Box::pin(async move {
            remote_models(&host, "upsert", account?, json!({"input":input})).await?;
            Ok(None)
        });
    }
    let intent = account
        .as_ref()
        .ok()
        .and_then(|id| keys::Intent::for_account(id.as_deref(), input["id"].as_str()));
    Box::pin(async move {
        let dir = models_dir(ctx.user_data, account?).await?;
        let fields = input
            .as_object_mut()
            .ok_or_else(|| Fault::new("port_error", "Invalid provider"))?;
        let only = fields.remove("onlyIfAbsent") == Some(Value::Bool(true));
        if !keys::upsert(&stock_lane()?, &dir, input, only, intent)
            .await
            .map_err(file_fault)?
            && only
        {
            return Err(Fault::new("changed_on_disk", "Provider already exists").marked());
        }
        Ok(None)
    })
}

pub(crate) fn ipc_provider_delete(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let host = machine::device(args.get(1)).map(str::to_owned);
    let id = args.first().and_then(Value::as_str).map(str::to_owned);
    let account = profile_id(args.get(2));
    let intent = account
        .as_ref()
        .ok()
        .filter(|_| host.is_none())
        .and_then(|account| keys::Intent::for_account(account.as_deref(), id.as_deref()));
    Box::pin(async move {
        let id = id.ok_or_else(|| Fault::new("port_error", "Invalid provider"))?;
        if let Some(host) = host {
            remote_models(&host, "delete", account?, json!({"id":id})).await?;
        } else {
            let dir = models_dir(ctx.user_data, account?).await?;
            keys::delete(&stock_lane()?, &dir, &id, intent)
                .await
                .map_err(file_fault)?;
        }
        Ok(None)
    })
}

pub(crate) fn ipc_override_set(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let target = |i| {
            machine::device(args.get(i)).ok_or_else(|| {
                Fault::new("invalid_preference_key", "Invalid model override target").marked()
            })
        };
        let provider = target(0)?;
        let model = target(1)?;
        let input = args
            .get(2)
            .and_then(machine::model_override)
            .ok_or_else(|| Fault::new("port_error", "Invalid model override"))?;
        let account = profile_id(args.get(4))?;
        if let Some(host) = machine::device(args.get(3)) {
            remote_models(
                host,
                "override",
                account,
                json!({"provider":provider,"modelId":model,"override":input}),
            )
            .await?;
        } else {
            let dir = models_dir(ctx.user_data, account).await?;
            file::set_override(
                &stock_lane()?,
                &dir,
                provider,
                model,
                (!input.is_null()).then_some(&input),
            )
            .await
            .map_err(file_fault)?;
        }
        Ok(None)
    })
}

// After a write, keep the mirror and live effects ordered across windows.
static ROTATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static CREDIT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn rotation_support() -> Option<bool> {
    let omp = crate::tools::ipc::system_omp().await.ok()?;
    crate::omp::ipc::supports(omp.version, "accountRotation").await
}

pub(crate) fn ipc_account_rotation_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(host) = machine::device(args.first()) {
            machine::request(host, "host.accountRotation.get", json!({}))
                .await
                .map(Some)
        } else {
            let mode = prefs::ipc::with_file(ctx, |file| {
                Ok(RotationStrategy::from_pref(
                    prefs::get(file, "accountRotation")?.as_ref(),
                ))
            })
            .await?;
            let supported = rotation_support().await;
            Ok(Some(
                json!({"mode":mode.as_str(),"evenSupported":supported}),
            ))
        }
    })
}

pub(crate) fn ipc_account_rotation_set(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let mode = args
            .first()
            .and_then(RotationStrategy::from_mode)
            .ok_or_else(|| {
                Fault::new("invalid_preference_key", "Invalid account rotation").marked()
            })?
            .as_str();
        if let Some(host) = machine::device(args.get(1)) {
            machine::request(host, "host.accountRotation.set", json!({"mode":mode}))
                .await
                .map(Some)
        } else {
            let _order = ROTATION.lock().await;
            let dir = prefs::ipc::with_file(ctx, move |file| {
                prefs::update(file, "accountRotation", |_| Some(json!(mode)))?;
                Ok(std::path::Path::new(file)
                    .parent()
                    .map(std::path::Path::to_owned))
            })
            .await?;
            let applied =
                crate::pool::rotation::account_rotation(None, json!({"mode":mode,"userData":dir}))
                    .await
                    .unwrap_or_else(|fault| {
                        eprintln!(
                            "momo-core: could not apply account rotation to pool: {}",
                            fault.message
                        );
                        json!({"mode":mode,"lanes":[]})
                    });
            // The desktop mirrors the write for tabs that have no local pool lane.
            if let Some(events) = prefs::ipc::profile_events() {
                events.send("models.rotationChanged", &applied);
            }
            let supported = rotation_support().await;
            Ok(Some(json!({"mode":mode,"evenSupported":supported})))
        }
    })
}

pub(crate) fn ipc_credit_spend_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(host) = machine::device(args.first()) {
            return machine::request(host, "host.creditSpend.get", json!({}))
                .await
                .map(Some);
        }
        prefs::ipc::with_file(ctx, move |file| {
            let enabled = prefs::get(file, "creditSpend")?
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(Some(json!({"enabled":enabled})))
        })
        .await
    })
}

pub(crate) fn ipc_credit_spend_set(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let enabled = args.first().and_then(Value::as_bool).ok_or_else(|| {
            Fault::new("invalid_preference_key", "Invalid credit use preference").marked()
        })?;
        if let Some(host) = machine::device(args.get(1)) {
            machine::request(host, "host.creditSpend.set", json!({"enabled":enabled}))
                .await
                .map(Some)
        } else {
            let _order = CREDIT.lock().await;
            prefs::ipc::with_file(ctx, move |file| {
                prefs::update(file, "creditSpend", |_| Some(enabled.into())).map(drop)
            })
            .await?;
            let state = json!({"enabled":enabled});
            if let Some(events) = prefs::ipc::profile_events() {
                events.send("models.creditSpendChanged", &state);
            }
            Ok(Some(state))
        }
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;

    fn ctx(window: Option<i64>, conn_id: Option<&str>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: match conn_id {
                    Some(id) => format!("c{id}"),
                    None => format!("w{}", window.unwrap_or(0)),
                },
                window,
                conn_id: conn_id.map(str::to_owned),
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn scoped_model_calls_never_fall_back_to_an_unrelated_profile() {
        use crate::accounts::{AddApiRequest, AddOmpRequest, OmpAddMode, UpdateAccountRequest};
        use crate::agent::types::DirectApiProvider;

        let temp = tempfile::tempdir().unwrap();
        let mut local = ctx(Some(1), None);
        local.user_data = Some(temp.path().to_owned());
        let registry = accounts::registry_for_dir(temp.path());
        let add = |mode| {
            registry
                .add_omp(AddOmpRequest {
                    label: "OMP".into(),
                    mode,
                })
                .account
                .unwrap()
                .id
        };
        let explicit = add(OmpAddMode::ExistingHost);
        let disabled = add(OmpAddMode::Isolated);
        let removed = add(OmpAddMode::Isolated);
        let api = registry
            .add_api(AddApiRequest {
                label: "API".into(),
                backend: BackendId::DirectApi(DirectApiProvider::OpenAiCompatible),
                api_key: String::new(),
                custom_base_url: None,
            })
            .account
            .unwrap()
            .id;
        assert!(
            registry
                .update(UpdateAccountRequest {
                    id: disabled.clone(),
                    enabled: Some(false),
                    label: None,
                    custom_base_url: None
                })
                .ok
        );
        assert!(registry.remove(&removed).ok);
        assert_eq!(
            models_dir(local.user_data.clone(), Some(explicit))
                .await
                .unwrap(),
            omp_agent_dir()
        );
        for id in [disabled, removed, api] {
            let id = Value::String(id);
            let provider = json!({"id":"example","models":[]});
            for call in [
                ipc_providers_list(local.clone(), vec![Value::Null, id.clone()]),
                ipc_provider_upsert(local.clone(), vec![provider, Value::Null, id.clone()]),
                ipc_provider_delete(
                    local.clone(),
                    vec![json!("example"), Value::Null, id.clone()],
                ),
                ipc_override_set(
                    local.clone(),
                    vec![json!("p"), json!("m"), Value::Null, Value::Null, id.clone()],
                ),
            ] {
                assert_eq!(call.await.unwrap_err().code, "invalid_account");
            }
        }
        for invalid in [json!(0), json!(""), json!("../outside")] {
            assert!(profile_id(Some(&invalid)).is_err());
        }
    }

    #[tokio::test]
    async fn machine_preferences_read_and_write_without_main_or_stock() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;

        let fault = ipc_providers_list(ctx(Some(1), None), vec![])
            .await
            .err()
            .unwrap();
        assert_eq!(fault.code, "models_unavailable");

        let unknown = ipc_providers_list(ctx(Some(7), None), vec![json!("unknown")])
            .await
            .unwrap_err();
        assert_eq!(unknown.code, "remote_unknown_device");
        assert_eq!(
            ipc_provider_upsert(
                ctx(Some(-2), Some("conn-a")),
                vec![json!({"id":"local"}), json!("unknown")]
            )
            .await
            .unwrap_err()
            .code,
            "remote_unknown_device"
        );

        // Exactly a mode (`RotationStrategy::MODES`): the legacy alias is `prefs:set`'s, not this channel's.
        for refused in [json!("even"), json!("Drain"), json!("other"), json!(true)] {
            assert_eq!(
                ipc_account_rotation_set(ctx(Some(1), None), vec![refused.clone()])
                    .await
                    .unwrap_err()
                    .code,
                "invalid_preference_key",
                "{refused}"
            );
        }
        let profile = tempfile::tempdir().unwrap();
        let mut empty = ctx(Some(1), None);
        empty.user_data = Some(profile.path().into());
        assert_eq!(
            ipc_signed_in(empty, vec![]).await.unwrap(),
            Some(json!(false))
        );

        let mut local = ctx(Some(1), None);
        local.user_data = Some(profile.path().to_owned());
        let file = profile.path().join("prefs.json");
        let file = file.to_str().unwrap();
        prefs::set(file, "accountRotation", json!("even")).unwrap();
        assert_eq!(
            ipc_account_rotation_get(local.clone(), vec![])
                .await
                .unwrap(),
            Some(json!({"mode":"drain","evenSupported":null}))
        );
        assert_eq!(
            ipc_account_rotation_set(local.clone(), vec![json!("drain")])
                .await
                .unwrap(),
            Some(json!({"mode": "drain","evenSupported":null}))
        );
        assert_eq!(
            prefs::get(file, "accountRotation").unwrap(),
            Some(json!("drain"))
        );
        assert_eq!(
            ipc_credit_spend_get(local.clone(), vec![]).await.unwrap(),
            Some(json!({"enabled":false}))
        );

        assert_eq!(
            ipc_credit_spend_set(local.clone(), vec![json!(true)])
                .await
                .unwrap(),
            Some(json!({"enabled": true}))
        );
        assert_eq!(prefs::get(file, "creditSpend").unwrap(), Some(json!(true)));
        assert_eq!(
            ipc_credit_spend_get(local, vec![]).await.unwrap(),
            Some(json!({"enabled":true}))
        );
        prefs::flush(std::time::Duration::from_secs(5));
    }
}
