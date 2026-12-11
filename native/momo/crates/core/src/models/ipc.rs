//! Direct core IPC handlers for models, provider config, account rotation, local engines, and credit spend
//! (11 channels, H(c), routed `tauri-shell -> momo-core`).

use super::{claude_route::is_claude_key_id, file};
use crate::fs::path::omp_agent_dir;
use crate::prefs;
use crate::remote::devices::{host_call, machine};
use serde_json::{Value, json};

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};

static PORT: IpcPort = IpcPort::new(
    "models_unavailable",
    "Models and machine-settings service is not connected",
);

pub(crate) fn register(registry: &mut Registry) {
    registry.add("models.ipcPort", |call| PORT.open_call(call));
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
        | "invalid_content" => fault.marked(),
        _ => fault,
    }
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
            let enabled = crate::server::on_pool(
                move || {
                    let accounts = ctx
                        .user_data
                        .as_deref()
                        .map(crate::accounts::registry_for_dir)
                        .unwrap_or_else(crate::accounts::shared_registry);
                    accounts.has_enabled_account_for(crate::agent::types::BackendId::Omp)
                },
                "Reading enabled omp accounts panicked",
            )
            .await?;
            if !enabled {
                return Ok::<Value, Fault>(Value::Bool(false));
            }
            let lane = stock_lane()?;
            // An already running worker also sees changes to main's environment since core startup.
            let own = PORT.connected()?.ask("probeEnv", &json!({})).await?;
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
    Box::pin(async move {
        let input = args.first().cloned().unwrap_or(Value::Null);
        if let Some(host) = machine::device(args.get(1)) {
            host_call::page_request(host, "host.models.upsert", json!({"input":input}), None)
                .await?;
        } else if input["id"].as_str().is_some_and(is_claude_key_id) {
            return PORT.ask_void("upsertProvider", ctx, args).await;
        } else {
            if !input.is_object() {
                return Err(Fault::new("port_error", "Invalid provider"));
            }
            let only = input["onlyIfAbsent"] == true;
            if !file::upsert(&stock_lane()?, &omp_agent_dir(), &input, only)
                .await
                .map_err(file_fault)?
                && only
            {
                return Err(Fault::new("changed_on_disk", "Provider already exists").marked());
            }
        }
        Ok(None)
    })
}

pub(crate) fn ipc_provider_delete(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let id = args
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| Fault::new("port_error", "Invalid provider"))?;
        if let Some(host) = machine::device(args.get(1)) {
            host_call::page_request(host, "host.models.delete", json!({"id":id}), None).await?;
        } else if is_claude_key_id(id) {
            return PORT.ask_void("deleteProvider", ctx, args).await;
        } else {
            file::delete(&stock_lane()?, &omp_agent_dir(), id)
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

pub(crate) fn ipc_account_rotation_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(host) = machine::device(args.first()) {
            machine::request(host, "host.accountRotation.get", json!({}))
                .await
                .map(Some)
        } else {
            PORT.ask_value("getAccountRotation", ctx, vec![]).await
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
            PORT.ask_value("setAccountRotation", ctx, vec![json!(mode)])
                .await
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
            PORT.ask_value("setCreditSpend", ctx, vec![enabled.into()])
                .await
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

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
    async fn forwards_models_and_machine_settings_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        let fault = ipc_providers_list(ctx(Some(1), None), vec![])
            .await
            .err()
            .unwrap();
        assert_eq!(fault.code, "models_unavailable");

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 92_001, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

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
        assert!(frames.try_recv().is_err());

        let rot = tokio::spawn(ipc_account_rotation_set(
            ctx(Some(1), None),
            vec![json!("drain")],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "setAccountRotation");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"mode":"drain"}"#),
        );
        assert_eq!(rot.await.unwrap().unwrap(), Some(json!({"mode": "drain"})));

        let dir = tempfile::tempdir().unwrap();
        let mut local = ctx(Some(1), None);
        local.user_data = Some(dir.path().to_owned());
        assert_eq!(
            ipc_local_engines_get(local.clone(), vec![]).await.unwrap(),
            Some(json!({"enabled":true}))
        );
        assert_eq!(
            ipc_credit_spend_get(local, vec![]).await.unwrap(),
            Some(json!({"enabled":false}))
        );

        let spend = tokio::spawn(ipc_credit_spend_set(ctx(Some(1), None), vec![json!(false)]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "setCreditSpend");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"enabled":false}"#),
        );
        assert_eq!(
            spend.await.unwrap().unwrap(),
            Some(json!({"enabled": false}))
        );

        PORT.replace(None);
    }
}
