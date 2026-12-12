//! Mobile web IPC uses the same desktop service as computer sharing and the web edge.
pub use super::settings::*;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};
use serde_json::Value;

pub fn register(registry: &mut Registry) {
    super::settings::register(registry);
}

pub fn ipc_mobile_get_state(_: IpcContext, _: Vec<Value>) -> Handled {
    Box::pin(async { crate::tailscale::mobile_state().map(Some) })
}

pub fn ipc_mobile_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        mobile_command(ctx, args.into_iter().next().unwrap_or_default())
            .await
            .map(Some)
    })
}

/// Settings' Tailscale step is serialized with the same poll as the Mobile web page's actions.
pub(crate) async fn mobile_command(_: IpcContext, request: Value) -> Result<Value, Fault> {
    crate::tailscale::mobile_command(request).await
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn an_unbound_mobile_service_cannot_run_a_command_or_read_settings() {
        assert_eq!(
            crate::tailscale::mobile_state().unwrap_err().code,
            "mobile_web_unavailable"
        );
        assert_eq!(
            crate::tailscale::mobile_command(serde_json::json!({"action":"install"}))
                .await
                .unwrap_err()
                .code,
            "mobile_web_unavailable"
        );
        let (events, _keep, _) = crate::server::Events::capture();
        assert!(
            crate::tailscale::mobile_policy(std::path::Path::new("profile"), &events).is_none()
        );
    }
}
