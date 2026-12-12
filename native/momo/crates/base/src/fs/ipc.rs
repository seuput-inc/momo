//! Direct core IPC handlers for all 14 workspace filesystem channels (including binary `Uint8Array`
//! channels `fs:read-binary`, `fs:save-copy`, `fs:upload-to-host`, and the editor's `fs:format`), `image:to-model`
//! and the notebook kernels' `notebook:request` (16 channels, H(c), routed `tauri-shell -> momo-core`).

use crate::relock::Relock;
use serde_json::Value;
use std::sync::Mutex;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::Registry;

pub static PORT: IpcPort = IpcPort::new(
    "fs_unavailable",
    "Workspace filesystem service is not connected",
);

// Node's ICU selects its default collation locale once. Each binding (also after a core restart)
// carries the actual locale used in this app process.
static LIST_LOCALE: Mutex<String> = Mutex::new(String::new());

pub fn register(registry: &mut Registry) {
    registry.add("fs.ipcPort", |call| {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Facts {
            #[serde(default)]
            list_locale: String,
        }
        Box::pin(async move {
            let facts: Facts = call.params()?;
            let reply = PORT.open_call(call).await?;
            *LIST_LOCALE.relock() = facts.list_locale;
            Ok(reply)
        })
    });
}

pub fn list_locale() -> String {
    LIST_LOCALE.relock().clone()
}

/// `fs:media-release`: the registry forgets the page's URL at once; main is not asked.
pub fn ipc_media_release(ctx: IpcContext, args: Vec<Value>) -> Handled {
    super::media::release(args.first(), super::media::owner(&ctx));
    Box::pin(async { Ok(None) })
}
