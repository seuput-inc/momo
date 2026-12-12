//! Device permissions are read by the signed shell. A paired host chooses its own executable.
use super::{Handled, IpcContext, shell_request};
use crate::remote::devices::{host_call, machine};
use crate::server::Fault;
use serde_json::{Value, json};

pub(super) fn status(_: IpcContext, args: Vec<Value>) -> Handled {
    dispatch("macPermissions.status", args.first(), json!({}))
}

pub(super) fn request(_: IpcContext, args: Vec<Value>) -> Handled {
    let payload = args.first().unwrap_or(&Value::Null);
    if !matches!(
        payload["permission"].as_str(),
        Some(
            "accessibility"
                | "screen"
                | "notifications"
                | "microphone"
                | "automation"
                | "files_and_folders"
                | "full_disk_access"
        )
    ) {
        return Box::pin(async { Err(Fault::new("port_error", "Unknown macOS permission")) });
    }
    dispatch(
        "macPermissions.request",
        Some(payload),
        json!({"permission":payload["permission"],"paneOnly":payload["paneOnly"] == true}),
    )
}

fn dispatch(method: &'static str, payload: Option<&Value>, mut params: Value) -> Handled {
    let host = machine::device(payload.and_then(|p| p.get("device"))).map(str::to_owned);
    Box::pin(async move {
        if let Some(host) = host {
            return host_call::page_request(&host, method, params, None)
                .await
                .map(Some);
        }
        if !cfg!(target_os = "macos") {
            return Ok(Some(Value::Null));
        }
        if let Some(sources) = crate::prefs::ipc::desktop_sources() {
            params["agentDesktop"] =
                json!(crate::setup::desktop::permission_executable(sources).await);
        }
        shell_request(method, &params).await.map(Some)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::windows;

    #[tokio::test]
    async fn only_valid_local_grants_reach_the_shell_and_the_page_cannot_choose_a_program() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let ctx = IpcContext {
            caller: serde_json::from_value(json!({"key":"w7","window":7})).unwrap(),
            user_data: None,
        };
        let (events, _tx, mut frames) = crate::server::Events::capture();
        windows::attach(&events).unwrap();
        let port = windows::SHELL.borrow().clone().unwrap();
        let invalid = request(ctx.clone(), vec![json!({"permission":"unknown"})])
            .await
            .unwrap_err();
        assert_eq!(invalid.message, "Unknown macOS permission");
        let paired = status(ctx.clone(), vec![json!({"device":"unknown"})])
            .await
            .unwrap_err();
        assert_eq!(paired.code, "remote_unknown_device");
        assert!(frames.try_recv().is_err());
        for (method, ask, params) in [
            (
                "macPermissions.status",
                status(ctx.clone(), vec![json!({"agentDesktop":"page"})]),
                json!({}),
            ),
            (
                "macPermissions.request",
                request(
                    ctx,
                    vec![json!({"permission":"screen","paneOnly":true,"agentDesktop":"page"})],
                ),
                json!({"permission":"screen","paneOnly":true}),
            ),
        ] {
            if cfg!(target_os = "macos") {
                let pending = tokio::spawn(ask);
                let frame = frames.recv().await.unwrap();
                let event: Value = serde_json::from_slice(frame.parts().0).unwrap();
                assert_eq!(event["data"]["method"], method);
                assert_eq!(event["data"]["args"], params);
                crate::ports::apply_answer(
                    &port,
                    event["data"]["ask"].as_u64().unwrap(),
                    Ok(r#"{"screen":true}"#),
                );
                assert_eq!(
                    pending.await.unwrap().unwrap(),
                    Some(json!({"screen":true}))
                );
            } else {
                assert_eq!(ask.await.unwrap(), Some(Value::Null));
                assert!(frames.try_recv().is_err());
            }
        }
        windows::SHELL.send_replace(None);
    }
}
