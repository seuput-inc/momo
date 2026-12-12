//! Host resources. Desktop notifications and lifecycle requests live in momo-core.

mod ledger;
mod removal;
mod storage;

use serde_json::{Value, json};
pub use storage::workspace_facts;

use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Scope};

pub fn register(registry: &mut Registry) {
    ledger::register(registry);
    storage::register(registry);
}

pub fn control_port(profile: Option<&std::path::Path>) -> Option<u64> {
    ledger::snapshot(profile).ok()?["controlPort"].as_u64()
}

pub fn ipc_resources_read(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if let Some(view) = args.first()
        && view["machine"] == true
        && let Some(host) =
            momo_remote::remote::devices::machine::device(view.get("device")).map(str::to_owned)
    {
        let detail = view["detail"] == true;
        return Box::pin(async move {
            let reply = momo_remote::remote::devices::host_call::request(
                &host,
                "host.resources.get",
                json!({"detail":detail}),
                Some(20_000),
            )
            .await
            .unwrap_or(Value::Null);
            Ok(Some(momo_remote::remote::devices::machine::resources(
                &reply,
            )))
        });
    }
    let view = args.first().unwrap_or(&Value::Null);
    if view["autoCleanup"] == true {
        return Box::pin(async move { storage::auto_cleanup(ctx).await.map(Some) });
    }
    if view["cleanup"] == true {
        let view = view.clone();
        return Box::pin(async move { Ok(Some(storage::cleanup(ctx, view).await)) });
    }
    if view["space"] == true {
        let scan = view["scan"] == true;
        return Box::pin(async move { storage::read(ctx, scan).await.map(Some) });
    }
    Box::pin(async move {
        ledger::session_rows(ctx.user_data.as_deref())
            .await
            .map(Some)
    })
}

pub fn ipc_resources_end_process(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some(target) = args
            .into_iter()
            .next()
            .and_then(|v| serde_json::from_value::<ledger::Stop>(v).ok())
        else {
            return Ok(Some(Value::Bool(false)));
        };
        Ok(Some(Value::Bool(
            target.omp_pid != target.pid && ledger::stop(ctx.user_data.as_deref(), target).await,
        )))
    })
}

fn failed(message: &str) -> Value {
    json!({"kind":"failed","message":message})
}

async fn end_confirmed(ctx: IpcContext, selected: Option<(String, bool)>) -> Result<Value, Fault> {
    let ledger = ledger::read(ctx.user_data.as_deref())?;
    let owners = ledger.owners(selected.as_ref().map(|(tag, _)| tag.as_str()))?;
    let scope = Scope::detached();
    let kind = if selected.is_some() {
        "endSession"
    } else {
        "endAll"
    };
    let report = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        super::leftovers::end_confirmed(owners, selected, scope.clone()),
    )
    .await
    .map_err(|_| {
        scope.cancel();
        Fault::new("timeout", "Ending processes timed out")
    })??;
    // Never retry an end on a logging failure.
    if let Some(dir) = ctx.user_data {
        storage::log(
            &dir,
            ledger.log_context,
            "ended",
            json!({
                "kind":kind, "ended":report.ended.len(), "left":report.left.len(),
            }),
        )
        .await;
    }
    Ok(json!({"kind":"ended","ended":report.ended,"left":report.left}))
}

/// The person's Remove, Sleep workspace, End and Ignore, each behind its confirm in the page.
pub fn ipc_resources_act(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let action = args.first().unwrap_or(&Value::Null);
    let page = ctx
        .caller
        .conn_id
        .as_deref()
        .is_some_and(|id| !id.is_empty());
    let nothing = || -> Handled { Box::pin(async { Ok(Some(failed("Nothing to do."))) }) };
    match action["kind"].as_str() {
        Some("closePty") => {
            if page {
                return Box::pin(async {
                    Ok(Some(failed("Close this terminal on its host computer.")))
                });
            }
            let (Some(id), Some(incarnation)) =
                (action["id"].as_str(), action["incarnation"].as_str())
            else {
                return nothing();
            };
            let (id, incarnation) = (id.to_owned(), incarnation.to_owned());
            return Box::pin(async move {
                Ok(Some(
                    match super::workspaces::close_pty(&id, &incarnation).await {
                        Ok(()) => json!({"kind":"ptyClosed"}),
                        Err(err) => failed(&err.message),
                    },
                ))
            });
        }
        Some("endSession" | "endAll") => {
            let selected = if action["kind"] == "endSession" {
                let Some(tag) = action["tag"].as_str() else {
                    return nothing();
                };
                Some((tag.to_owned(), action["picked"] == true))
            } else {
                None
            };
            return Box::pin(async move {
                Ok(Some(
                    end_confirmed(ctx, selected)
                        .await
                        .unwrap_or_else(|err| failed(&err.message)),
                ))
            });
        }
        Some("cleanupRules" | "cleanupProject" | "cleanupRunNow" | "cleanupPreviewSeen")
            if page =>
        {
            return Box::pin(async {
                Ok(Some(failed(
                    "Automatic cleanup is set on the computer itself.",
                )))
            });
        }
        Some("dismiss") => {}
        Some(
            "remove" | "cleanupRules" | "cleanupProject" | "cleanupRunNow" | "cleanupPreviewSeen",
        ) => {
            let action = action.clone();
            return Box::pin(async move {
                let result = if action["kind"] == "remove" {
                    storage::remove(action).await
                } else {
                    storage::change_cleanup(ctx, action).await
                };
                Ok(Some(result.unwrap_or_else(|err| failed(&err.message))))
            });
        }
        _ => return nothing(),
    }
    if let (Some(dir), Some(path), Some(dismissed)) = (
        ctx.user_data.as_ref(),
        action["path"].as_str(),
        action["dismissed"].as_bool(),
    ) {
        let dir = dir.clone();
        let path = path.to_owned();
        return Box::pin(async move {
            let result = crate::server::on_pool(
                move || {
                    super::dismissed::set(&dir, &path, dismissed)?;
                    Ok(json!({"kind":"dismissed","path":path,"dismissed":dismissed}))
                },
                "Workspace dismissal panicked",
            )
            .await?;
            Ok(Some(result.unwrap_or_else(
                |err: crate::server::Fault| json!({"kind":"failed","message":err.message}),
            )))
        });
    }
    nothing()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::server::Events;
    use crate::test_ipc_context as ctx;

    #[test]
    fn projects_paired_readings_with_older_and_newer_host_fields() {
        use momo_remote::remote::devices::machine::resources;
        let whole: Value = serde_json::from_str(include_str!("host-reading.json")).unwrap();
        let mut reply = whole.clone();
        reply["extra"] = true.into();
        reply["usage"]["app"]["extra"] = true.into();
        reply["usage"]["workspaces"][0]["sessions"][0]["topProcesses"][0]["extra"] = true.into();
        assert_eq!(resources(&reply), whole);
        reply.as_object_mut().unwrap().remove("cpuCores");
        reply["usage"].as_object_mut().unwrap().remove("history");
        reply["usage"]["app"]["history"] = json!([3, "unknown"]);
        reply["usage"]["workspaces"][0]["sessions"][0]["backend"] = json!({"kind":"future"});
        let mut expected = whole.clone();
        expected["usage"]["workspaces"][0]["sessions"][0]["backend"] = Value::Null;
        assert_eq!(resources(&reply), expected);
        reply["usage"]["groups"][0]["workspaces"] = json!([-1]);
        assert_eq!(resources(&reply), Value::Null);
        assert_eq!(resources(&Value::Null), Value::Null);
    }

    #[tokio::test]
    async fn refuses_untrusted_targets_and_unconfirmed_live_sessions() {
        let _guard = crate::TEST_LOCK.lock().await;
        let (events, _tx, _frames) = Events::capture();
        ledger::publish(events.clone(), Value::Null);

        assert_eq!(
            ipc_resources_read(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "resources_unavailable"
        );

        assert_eq!(
            ipc_resources_read(
                ctx(Some(1), None),
                vec![json!({"machine":true,"device":"unknown"})]
            )
            .await
            .unwrap(),
            Some(Value::Null)
        );
        for target in [
            json!({"ompPid":1,"pid":1,"startedMs":100}),
            json!({"ompPid":1.25,"pid":2,"startedMs":100}),
            json!({"pid":2}),
        ] {
            assert_eq!(
                ipc_resources_end_process(ctx(Some(1), None), vec![target])
                    .await
                    .unwrap(),
                Some(json!(false))
            );
        }

        for args in [vec![], vec![Value::Null], vec![json!(false)]] {
            assert_eq!(
                ipc_resources_act(ctx(Some(1), None), args).await.unwrap(),
                Some(json!({"kind":"failed","message":"Nothing to do."}))
            );
        }

        ledger::publish(
            events.clone(),
            json!({"profile":"/test","sessions":[],"owned":[]}),
        );
        assert_eq!(
            ipc_resources_read(ctx(Some(1), None), vec![])
                .await
                .unwrap(),
            Some(json!([]))
        );
        // A page cannot substitute the live tag list or the process to keep. An unconfirmed live
        // tag fails before any scan or signal.
        let tag = "a".repeat(32);
        ledger::publish(
            events,
            json!({"profile":"/test","sessions":[{"tag":tag,"ompPid":456}],"owned":[tag]}),
        );
        let action = tokio::spawn(ipc_resources_act(
            ctx(Some(1), None),
            vec![json!({
                "kind":"endSession","tag":tag,"picked":false,"ompPid":123,"live":[]
            })],
        ));
        let result = action.await.unwrap().unwrap().unwrap();
        assert_eq!(result["kind"], "failed");
        assert!(result["message"].as_str().unwrap().contains("live session"));

        let end = tokio::spawn(ipc_resources_end_process(
            ctx(Some(1), None),
            vec![json!({"ompPid": 100, "pid": 200, "startedMs": 1234})],
        ));
        assert_eq!(end.await.unwrap().unwrap(), Some(json!(false)));
    }
}
