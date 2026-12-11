//! Direct core IPC handlers for all 14 workspace filesystem channels (including binary `Uint8Array`
//! channels `fs:read-binary`, `fs:save-copy`, `fs:upload-to-host`, and the editor's `fs:format`), `image:to-model`
//! and the notebook kernels' `notebook:request` (16 channels, H(c), routed `tauri-shell -> momo-core`).

use crate::relock::Relock;
use serde_json::Value;
use std::sync::Mutex;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, HandledBin, IpcContext};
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

pub fn ipc_upload_to_host(ctx: IpcContext, args: Vec<Value>, bin: Option<Vec<u8>>) -> HandledBin {
    PORT.ask_value_bin("uploadToHost", ctx, args, bin)
}

/// `fs:media-release`: the registry forgets the page's URL at once; main is not asked.
pub fn ipc_media_release(ctx: IpcContext, args: Vec<Value>) -> Handled {
    super::media::release(args.first(), super::media::owner(&ctx));
    Box::pin(async { Ok(None) })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

    fn ctx(window: Option<i64>, conn_id: Option<&str>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: match conn_id {
                    Some(id) => format!("c{id}"),
                    None => format!("w{}", window.unwrap_or(0)),
                },
                window,
                conn_id: conn_id.map(str::to_owned),
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn forwards_upload_bytes_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_001, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let upload = tokio::spawn(ipc_upload_to_host(
            ctx(Some(4), None),
            vec![json!({"name": "clip.bin", "data": {"$binRef": [0, 3]}})],
            Some(vec![1, 2, 3]),
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "uploadToHost");
        assert_eq!(frame.parts().1, Some(&[1u8, 2, 3][..]));
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"ok":true,"path":"/tmp/clip.bin"}"#),
        );
        assert_eq!(
            upload.await.unwrap().unwrap(),
            (Some(json!({"ok": true, "path": "/tmp/clip.bin"})), None)
        );

        PORT.replace(None);
    }
}
