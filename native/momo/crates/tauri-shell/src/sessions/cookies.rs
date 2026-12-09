use std::sync::mpsc;
use std::thread::ThreadId;
use std::time::Duration;

use serde_json::json;
use tauri::Webview;

use super::native::{self, Done};
use super::policy::Storage;
use crate::network::session::CookieAuthority;

pub struct Authority {
    ui_thread: ThreadId,
}

impl Authority {
    /// `ui_thread` is captured by Main's Tauri setup callback, never by a network worker.
    pub fn new(ui_thread: ThreadId) -> Self {
        Self { ui_thread }
    }

    fn worker(&self) -> Result<(), String> {
        if std::thread::current().id() == self.ui_thread {
            return Err("cookie operations cannot wait on the UI thread".into());
        }
        Ok(())
    }
}

/// The partition's storage for a cookie clear from outside its pages. A persistent Preview profile's cookies
/// are its sign-ins: no clear reaches them (only its own pages and deleting the profile do).
fn storage(partition: &str) -> Result<Storage, String> {
    let storage = super::with(|r| Ok(r.get(partition)?.storage.clone()))?;
    if matches!(storage, Storage::PreviewProfile(_)) {
        return Err("a persistent Preview profile's cookies are never read or written outside its own pages".into());
    }
    Ok(storage)
}

fn view(partition: &str) -> Result<Webview, String> {
    super::with(|r| {
        r.get(partition)?
            .app_views
            .first()
            .cloned()
            .ok_or_else(|| "no live WebView of the cookie partition".into())
    })
}

type WriteHold = tokio::sync::OwnedMutexGuard<()>;

fn write_hold(partition: &str) -> Result<WriteHold, String> {
    let arbiter = super::with(|r| Ok(r.get(partition)?.cookie_arbiter.clone()))?;
    tauri::async_runtime::block_on(async move {
        tokio::time::timeout(Duration::from_secs(30), arbiter.lock_owned())
            .await
            .map_err(|_| "partition cookie writer did not become available".to_string())
    })
}

fn wait_locked<T: Send + 'static>(
    view: &Webview,
    hold: WriteHold,
    work: impl FnOnce(tauri::webview::PlatformWebview, Done<T>) + Send + 'static,
) -> Result<(T, WriteHold), String> {
    let (tx, rx) = mpsc::sync_channel(1);
    // The callback owns the writer until the real operation ends, even if this caller times out.
    native::dispatch(
        view,
        Box::new(move |result| {
            let _ = tx.send((result, hold));
        }),
        work,
    );
    let (result, hold) = rx
        .recv_timeout(Duration::from_secs(30))
        .map_err(|_| "native cookie operation did not complete".to_string())?;
    Ok((result?, hold))
}

impl CookieAuthority for Authority {
    fn clear(&self, partition: &str) -> Result<(), String> {
        self.worker()?;
        let hold = write_hold(partition)?;
        if storage(partition)? == Storage::Memory {
            return tauri::async_runtime::block_on(async {
                let _hold = hold;
                let context = super::preview::cookie_context(partition)?;
                super::preview::browser()?
                    .command(
                        "Storage.clearCookies",
                        json!({"browserContextId":context}),
                        None,
                    )
                    .await
                    .map_err(|_| "Preview cookie clear failed".to_string())?;
                Ok(())
            });
        }
        let view = view(partition)?;
        #[cfg(target_os = "macos")]
        {
            let (_, _hold) = wait_locked(&view, hold, super::cookies_macos::clear)?;
            Ok(())
        }
        #[cfg(windows)]
        {
            let (_, _hold) = wait_locked(&view, hold, super::cookies_windows::clear)?;
            Ok(())
        }
    }
}
