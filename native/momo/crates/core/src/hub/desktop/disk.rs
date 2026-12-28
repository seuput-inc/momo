//! Disk care requires both the stock index and this generation's own catalog.
//! A projected list alone can hide a session while stock is unavailable.
use crate::ipc::{Caller, IpcContext};
use crate::server::Closing;
use std::path::PathBuf;

pub(super) fn bind() {
    crate::disk::rules::bind_desktop(crate::pool::run_cleanup_rules);
    crate::disk::bind_desktop(
        sessions,
        crate::pool::sweep_artifacts,
        crate::pool::sweep_worktrees,
        crate::pool::sweep_temps,
        |channel, view| {
            crate::pages::send(&crate::web::router::paired_windows(), channel, view);
        },
    );
}

fn sessions(profile: PathBuf) -> Closing<'static, Option<Vec<String>>> {
    Box::pin(async move {
        // With no enabled omp account, the stock projection intentionally reads
        // as empty. That is not evidence that a terminal's session was deleted.
        if !crate::accounts::has_enabled_account_for(crate::agent::BackendId::Omp) {
            return None;
        }
        let ctx = IpcContext {
            caller: Caller {
                key: "disk-care".into(),
                window: None,
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: Some(profile),
        };
        let stock = crate::sessions::ipc::session_folders(ctx.clone())
            .await
            .ok()?;
        let catalog = crate::sessions::ipc::ipc_sessions_list(ctx, vec![])
            .await
            .ok()??;
        let held = crate::pool::ipc_held_sessions(Some(crate::pool::DESKTOP))
            .await
            .ok()?;
        let mut files: Vec<String> = serde_json::from_value(held).ok()?;
        files.extend(stock.into_iter().map(|entry| entry.session_path));
        for row in catalog.as_array()? {
            files.push(row["path"].as_str()?.to_owned());
            for field in ["sessionRef", "viewPath"] {
                if let Some(path) = row[field].as_str() {
                    files.push(path.to_owned());
                }
            }
        }
        Some(files)
    })
}
