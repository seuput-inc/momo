//! Direct core IPC handlers for all 14 workspace filesystem channels (including binary `Uint8Array`
//! channels `fs:read-binary`, `fs:save-copy`, `fs:upload-to-host`, and the editor's `fs:format`), `image:to-model`
//! and the notebook kernels' `notebook:request` (16 channels, H(c), routed `tauri-shell -> momo-core`).

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, HandledBin, IpcContext};
use crate::server::Registry;

pub static PORT: IpcPort = IpcPort::new(
    "fs_unavailable",
    "Workspace filesystem service is not connected",
);

pub fn register(registry: &mut Registry) {
    registry.add("fs.ipcPort", |call| PORT.open_call(call));
}

/// The same ICU locale used by Node's default Intl.Collator. Resolve once for this core process.
pub async fn list_locale() -> Result<String, crate::server::Fault> {
    static LOCALE: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
    let locale = LOCALE
        .get_or_try_init(|| async {
            Ok::<_, crate::server::Fault>(
                PORT.connected()?
                    .ask("listLocale", &serde_json::json!({}))
                    .await?,
            )
        })
        .await?;
    Ok(locale.clone())
}

pub fn ipc_upload_to_host(ctx: IpcContext, args: Vec<Value>, bin: Option<Vec<u8>>) -> HandledBin {
    PORT.ask_value_bin("uploadToHost", ctx, args, bin)
}

pub fn ipc_reveal_copy(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("revealCopy", ctx, args)
}

/// `fs:media-release`: the registry forgets the page's URL at once; main is not asked.
pub fn ipc_media_release(ctx: IpcContext, args: Vec<Value>) -> Handled {
    super::media::release(args.first(), super::media::owner(&ctx));
    Box::pin(async { Ok(None) })
}

pub fn ipc_image_to_model(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("imageToModel", ctx, args)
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
    async fn forwards_fs_and_image_channels_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_image_to_model(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "fs_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_001, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let img = tokio::spawn(ipc_image_to_model(
            ctx(Some(4), None),
            vec![json!({"data": "abc", "mimeType": "image/heic"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "imageToModel");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"data":"xyz","mimeType":"image/png"}"#),
        );
        assert_eq!(
            img.await.unwrap().unwrap(),
            Some(json!({"data": "xyz", "mimeType": "image/png"}))
        );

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
