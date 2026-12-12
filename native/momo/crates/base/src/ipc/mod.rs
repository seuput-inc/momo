//! The types of the core's IPC channels (the channel table and its lanes are `momo-core`'s `ipc`): who called, what
//! a handler receives and answers, and the pushes to every desktop window (`pages`).

pub mod pages;

use std::path::PathBuf;
use std::pin::Pin;
#[cfg(any(test, feature = "test-support"))]
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::Value;

use crate::server::Fault;

/// Who made a call, as the shell describes it.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Caller {
    /// One per page that calls (`w<webContents id>`, `c<connId>`): the lane its calls are ordered in.
    pub key: String,
    /// The calling window's routing id; null when the page has none.
    pub window: Option<i64>,
    /// A paired page's connection.
    pub conn_id: Option<String>,
    /// A paired web device's id; None for this computer's own desktop windows.
    #[serde(default)]
    pub device_id: Option<String>,
    /// Paired web page's scoped schedule reservation id, forwarded to `schedules:command`.
    #[serde(default)]
    pub schedule_reservation_id: Option<String>,
    /// Delegated callers such as `momo_app` explicitly set this to false.
    #[serde(default)]
    pub native_window: Option<bool>,
}

impl Caller {
    /// Excludes paired and delegated calls. Check the window id separately where a live window is required.
    pub fn is_desktop_origin(&self) -> bool {
        self.conn_id.is_none() && self.device_id.is_none() && self.native_window != Some(false)
    }

    pub fn desktop_window(&self) -> Option<i64> {
        self.window
            .filter(|win| *win > 0 && self.is_desktop_origin())
    }
}

/// What a core IPC channel handler receives alongside its JSON arguments.
#[derive(Clone, Debug)]
pub struct IpcContext {
    pub caller: Caller,
    /// `<userData>`, passed by the shell in `ipc.start` for user-scoped stores.
    pub user_data: Option<PathBuf>,
}

/// `Some(value)` serializes as `{"value": value}` (preserving JSON `null`), while `None` omits `"value"` so JS
/// receives `undefined` (matching a `void` or missing-key Electron handler).
pub type Handled = Pin<Box<dyn Future<Output = Result<Option<Value>, Fault>> + Send>>;
/// Result of a binary-capable IPC handler: optional JSON value plus optional raw `bin` tail.
pub type BinOutcome = Result<(Option<Value>, Option<Vec<u8>>), Fault>;
/// Same as [`Handled`], with an optional raw `bin` tail carried beside the JSON reply (never base64 on the core wire).
pub type HandledBin = Pin<Box<dyn Future<Output = BinOutcome> + Send>>;

/// Serializes the tests that share the IPC handlers' process-wide state (this crate's, and `momo-remote`'s through
/// `test-support`).
#[cfg(any(test, feature = "test-support"))]
pub static TEST_LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);
