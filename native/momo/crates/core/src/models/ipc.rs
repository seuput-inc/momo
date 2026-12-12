//! Direct core IPC handlers for models, provider config, account rotation, local engines, and credit spend
//! (11 channels, H(c), routed `tauri-shell -> momo-core`).

use super::{file, file::keys};
use crate::accounts::RotationStrategy;
use crate::fs::path::omp_agent_dir;
use crate::prefs;
use crate::remote::devices::{host_call, machine};
use serde_json::{Value, json};

use crate::ipc::{Handled, IpcContext};
use crate::server::Fault;

pub(crate) fn register() {
    prefs::ipc::install_model_writers([
        ("accountRotation", ipc_account_rotation_set),
        ("creditSpend", ipc_credit_spend_set),
        (super::detect::DETECT_PREF, ipc_local_engines_set),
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

pub(crate) async fn claude_key_providers() -> Result<Vec<String>, Fault> {
    let list = file::list(&stock_lane()?, &omp_agent_dir()).await?;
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

pub(crate) fn ipc_providers_list(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(host) = machine::device(args.first()) {
            return host_call::page_request(host, "host.models.list", json!({}), None)
                .await
                .map(Some);
        }
        file::list(&stock_lane()?, &omp_agent_dir())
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

pub(crate) fn ipc_provider_upsert(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    let mut args = args.into_iter();
    let mut input = args.next().unwrap_or(Value::Null);
    let device = args.next();
    if let Some(host) = machine::device(device.as_ref()).map(str::to_owned) {
        return Box::pin(async move {
            host_call::page_request(&host, "host.models.upsert", json!({"input":input}), None)
                .await?;
            Ok(None)
        });
    }
    let intent = keys::Intent::start(input["id"].as_str());
    Box::pin(async move {
        let fields = input
            .as_object_mut()
            .ok_or_else(|| Fault::new("port_error", "Invalid provider"))?;
        let only = fields.remove("onlyIfAbsent") == Some(Value::Bool(true));
        if !keys::upsert(&stock_lane()?, &omp_agent_dir(), input, only, intent)
            .await
            .map_err(file_fault)?
            && only
        {
            return Err(Fault::new("changed_on_disk", "Provider already exists").marked());
        }
        Ok(None)
    })
}

pub(crate) fn ipc_provider_delete(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    let host = machine::device(args.get(1)).map(str::to_owned);
    let id = args.first().and_then(Value::as_str).map(str::to_owned);
    let intent = keys::Intent::start(id.as_deref().filter(|_| host.is_none()));
    Box::pin(async move {
        let id = id.ok_or_else(|| Fault::new("port_error", "Invalid provider"))?;
        if let Some(host) = host {
            host_call::page_request(&host, "host.models.delete", json!({"id":id}), None).await?;
        } else {
            keys::delete(&stock_lane()?, &omp_agent_dir(), &id, intent)
                .await
                .map_err(file_fault)?;
        }
        Ok(None)
    })
}

pub(crate) fn ipc_override_set(_ctx: IpcContext, args: Vec<Value>) -> Handled {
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
        if let Some(host) = machine::device(args.get(3)) {
            host_call::page_request(
                host,
                "host.models.override",
                json!({"provider":provider,"modelId":model,"override":input}),
                None,
            )
            .await?;
        } else {
            file::set_override(
                &stock_lane()?,
                &omp_agent_dir(),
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
            .and_then(Value::as_str)
            .filter(|m| matches!(*m, "quota" | "drain"))
            .ok_or_else(|| {
                Fault::new("invalid_preference_key", "Invalid account rotation").marked()
            })?;
        if let Some(host) = machine::device(args.get(1)) {
            machine::request(host, "host.accountRotation.set", json!({"mode":mode}))
                .await
                .map(Some)
        } else {
            let _order = ROTATION.lock().await;
            let mode = RotationStrategy::from_pref(args.first()).as_str();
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

fn switch_get(
    ctx: IpcContext,
    args: Vec<Value>,
    key: &'static str,
    default: bool,
    remote: &'static str,
) -> Handled {
    Box::pin(async move {
        if let Some(host) = machine::device(args.first()) {
            return machine::request(host, remote, json!({})).await.map(Some);
        }
        prefs::ipc::with_file(ctx, move |file| {
            let enabled = prefs::get(file, key)?
                .and_then(|v| v.as_bool())
                .unwrap_or(default);
            Ok(Some(json!({"enabled":enabled})))
        })
        .await
    })
}

pub(crate) fn ipc_local_engines_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    switch_get(
        ctx,
        args,
        super::detect::DETECT_PREF,
        true,
        "host.localEngines.get",
    )
}

pub(crate) fn ipc_local_engines_set(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let enabled = args.first().and_then(Value::as_bool).ok_or_else(|| {
            Fault::new(
                "invalid_preference_key",
                "Invalid local engine detection preference",
            )
            .marked()
        })?;
        if let Some(host) = machine::device(args.get(1)) {
            return machine::request(host, "host.localEngines.set", json!({"enabled":enabled}))
                .await
                .map(Some);
        }
        let queued = prefs::ipc::with_file(ctx.clone(), move |file| {
            super::detect::store_switch(file, enabled)
        })
        .await?;
        if let Some(done) = queued {
            let _ = done.await;
        }
        ipc_local_engines_get(ctx, vec![]).await
    })
}

pub(crate) fn ipc_credit_spend_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    switch_get(ctx, args, "creditSpend", false, "host.creditSpend.get")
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

        assert_eq!(
            ipc_account_rotation_set(ctx(Some(1), None), vec![json!("even")])
                .await
                .unwrap_err()
                .code,
            "invalid_preference_key"
        );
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
            ipc_local_engines_get(local.clone(), vec![]).await.unwrap(),
            Some(json!({"enabled":true}))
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
