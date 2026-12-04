//! SIGTERM, SIGINT and SIGHUP end the shell the way an approved Quit does: the quit chain runs, Preview's browsers
//! shut down and the cores end. A signal otherwise ends the process with no `Drop` and no chain, and each Preview
//! browser (its own session, `shell-preview` sys.rs) went on under PID 1. When the orderly quit has not ended the
//! process within `ORDERLY`, or a second signal arrives, the end is forced: every Preview process group is killed
//! and the cores and Node are stopped before the process exits. Unix only (`main.rs` gates the module): Windows has no
//! such signals, and its Preview browsers end with their Job Object.

use std::time::Duration;

/// How long the orderly quit a signal starts may take before the end is forced.
pub const ORDERLY: Duration = Duration::from_secs(10);

/// Watches the termination signals from now on: `orderly` on the first, `forced` (which ends the process) on a
/// second one or once `ORDERLY` has passed. Tokio's signals register inside its runtime, hence in the task.
pub fn watch(orderly: fn(&'static str), forced: fn(&'static str)) {
    use tokio::signal::unix::{SignalKind, signal};
    tauri::async_runtime::spawn(async move {
        let registered = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
            signal(SignalKind::hangup()),
        );
        let (Ok(mut terminate), Ok(mut interrupt), Ok(mut hangup)) = registered else {
            crate::log::log("signal.unwatched", serde_json::json!({}));
            return;
        };
        let mut next = async || -> &'static str {
            tokio::select! {
                _ = terminate.recv() => "SIGTERM",
                _ = interrupt.recv() => "SIGINT",
                _ = hangup.recv() => "SIGHUP",
            }
        };
        orderly(next().await);
        let why = tokio::time::timeout(ORDERLY, next())
            .await
            .unwrap_or("deadline");
        forced(why);
    });
}
