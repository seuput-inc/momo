//! Main delivers the banner and owns inspector overrides. Only a delivered native banner asks about OS Focus.
use super::{Handled, IpcContext};
use serde_json::{Value, json};

pub(super) fn notify(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let result = crate::procs::ipc::ipc_system_notify(ctx, args).await?;
        if result
            .as_ref()
            .is_some_and(|value| value["checkFocus"] == true)
        {
            let quiet = tokio::task::spawn_blocking(crate::notify_focus::quiet)
                .await
                .unwrap_or(false);
            return Ok(Some(json!(if quiet { "quiet" } else { "shown" })));
        }
        Ok(result)
    })
}
