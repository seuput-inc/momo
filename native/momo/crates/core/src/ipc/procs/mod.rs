//! Desktop system requests use the connection of the signed-in shell (port zero).
use super::shell_request;
use super::{Handled, IpcContext};
use crate::server::Fault;
use serde_json::{Value, json};
use std::path::PathBuf;

/// The person must confirm any running work before even the first side effect.
/// No argument from a page can choose an installation, a launcher or an uninstaller.
pub(super) fn remove(ctx: IpcContext, _: Vec<Value>) -> Handled {
    Box::pin(async move {
        if !matches!(super::local_read_window(&ctx), Some(window) if window > 0) {
            return Err(Fault::new(
                "port_error",
                "Remove Momo from this computer runs on that computer's own window",
            ));
        }
        let dir = ctx
            .user_data
            .ok_or_else(|| Fault::new("no_profile", "Missing desktop profile"))?;
        let Some(packaged) =
            shell_request::<Option<bool>>("desktop.confirmRemoval", &json!({})).await?
        else {
            return Ok(Some(Value::Null));
        };
        let terminal = if let Some(service) = crate::aimemory::service::current_service()
            && service.state().wiring.terminal
        {
            if service.run_set_terminal(false).await.is_ok() {
                "removed"
            } else {
                "failed"
            }
        } else {
            "none"
        };
        let mut dirs = vec![dir.join("bin")];
        if packaged && std::env::var("MOMO_HEADLESS").as_deref() != Ok("1") {
            dirs.push(
                PathBuf::from(momo_base::run::bun_install_dir(&std::env::vars().collect()))
                    .join("bin"),
            );
        }
        shell_request("desktop.remove", &json!({"dirs":dirs, "terminal":terminal}))
            .await
            .map(Some)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_paired_caller_cannot_remove_and_a_declined_removal_touches_nothing() {
        use crate::ipc::windows;
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (events, _out, mut frames) = crate::server::Events::capture();
        windows::attach(&events).unwrap();
        let port = windows::SHELL.borrow().clone().unwrap();
        let ctx = |caller| IpcContext {
            caller: serde_json::from_value(caller).unwrap(),
            user_data: Some("/profile".into()),
        };
        let denied = remove(ctx(json!({"key":"c","window":1,"connId":"phone"})), vec![])
            .await
            .unwrap_err();
        assert_eq!(denied.code, "port_error");
        assert!(frames.try_recv().is_err());
        let removed = tokio::spawn(remove(
            ctx(json!({"key":"w1","window":1})),
            vec![json!({"packaged":true})],
        ));
        let frame = frames.recv().await.unwrap();
        let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(request["data"]["method"], "desktop.confirmRemoval");
        assert_eq!(request["data"]["args"], json!({}));
        crate::ports::apply_answer(&port, request["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(removed.await.unwrap().unwrap(), Some(Value::Null));
        assert!(frames.try_recv().is_err());
        port.close();
        windows::SHELL.send_replace(None);
    }
}
