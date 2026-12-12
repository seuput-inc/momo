//! Main supplies notification delivery facts and inspector overrides. The core decides what the window hears.
use super::{Handled, IpcContext};
use serde_json::{Value, json};

fn delivery_status(facts: Value) -> Option<Value> {
    if facts["muted"] == true {
        Some(json!("muted"))
    } else if facts["delivered"] == false {
        // A repeat or a quiet bot turn must stay silent even if the OS refused an earlier banner.
        Some(json!("dropped"))
    } else if facts["supported"] == false || facts["failing"] == true {
        Some(json!("blocked"))
    } else if facts["delivered"] == true {
        None
    } else {
        Some(facts) // Inspector override.
    }
}

pub(super) fn notify(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some(result) = crate::procs::ipc::ipc_system_notify(ctx, args).await? else {
            return Ok(None);
        };
        if let Some(status) = delivery_status(result) {
            return Ok(Some(status));
        }
        let quiet = tokio::task::spawn_blocking(crate::notify_focus::quiet)
            .await
            .unwrap_or(false);
        Ok(Some(json!(if quiet { "quiet" } else { "shown" })))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_delivered_banner_needs_the_focus_check() {
        for (facts, status) in [
            (json!({"muted":true}), "muted"),
            (json!({"supported":false}), "blocked"),
            (json!({"delivered":false,"failing":true}), "dropped"),
            (json!({"delivered":true,"failing":true}), "blocked"),
            (json!("quiet"), "quiet"),
        ] {
            assert_eq!(delivery_status(facts), Some(json!(status)));
        }
        assert_eq!(
            delivery_status(json!({"delivered":true,"failing":false})),
            None
        );
    }
}
