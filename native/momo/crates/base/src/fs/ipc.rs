//! Direct core IPC handlers for all 14 workspace filesystem channels (including binary `Uint8Array`
//! channels `fs:read-binary`, `fs:save-copy`, `fs:upload-to-host`, and the editor's `fs:format`), `image:to-model`
//! and the notebook kernels' `notebook:request` (16 channels, H(c), routed `tauri-shell -> momo-core`).

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, HandledBin, IpcContext};
use crate::server::Registry;

static PORT: IpcPort = IpcPort::new(
    "fs_unavailable",
    "Workspace filesystem service is not connected",
);

pub fn register(registry: &mut Registry) {
    registry.add("fs.ipcPort", |call| PORT.open_call(call));
}

pub fn ipc_list(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("list", ctx, args)
}

pub fn ipc_read(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("read", ctx, args)
}

pub fn ipc_stat(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("stat", ctx, args)
}

pub fn ipc_mutate(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("mutate", ctx, args)
}

/// `notebook:request (tabId, operation)` (unit 5): main resolves the notebook in the tab's folder and asks
/// `notebook.*` (`crate::notebook`), so a kernel only ever runs a file of the calling tab.
pub fn ipc_notebook(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("notebook", ctx, args)
}

/// `fs:format ({request, tabId})` (#77 unit 11): main resolves the file in the tab's folder and asks `fs.format*`
/// (`format.rs`), where the repository's formatter is allowed, run and bounded.
pub fn ipc_format(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("format", ctx, args)
}

pub fn ipc_search(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("search", ctx, args)
}

pub fn ipc_read_image(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("readImage", ctx, args)
}

pub fn ipc_read_binary(ctx: IpcContext, args: Vec<Value>, bin: Option<Vec<u8>>) -> HandledBin {
    PORT.ask_value_bin("readBinary", ctx, args, bin)
}

pub fn ipc_save_copy(ctx: IpcContext, args: Vec<Value>, bin: Option<Vec<u8>>) -> HandledBin {
    PORT.ask_value_bin("saveCopy", ctx, args, bin)
}

pub fn ipc_upload_to_host(ctx: IpcContext, args: Vec<Value>, bin: Option<Vec<u8>>) -> HandledBin {
    PORT.ask_value_bin("uploadToHost", ctx, args, bin)
}

pub fn ipc_reveal_copy(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("revealCopy", ctx, args)
}

/// `fs:media-stream`: main resolves the file in the tab's folder (`mediaStream`), the registry here (`media.rs`)
/// turns the path into a page-owned `momo-media://` capability.
pub fn ipc_media_stream(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let owner = super::media::owner(&ctx);
    Box::pin(async move {
        let answer = PORT.ask("mediaStream", ctx, args).await?;
        Ok(Some(super::media::register(answer, owner)?))
    })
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
    use crate::ports::{Port, apply_answer, apply_answer_bin};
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
            ipc_list(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "fs_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_001, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let list = tokio::spawn(ipc_list(
            ctx(Some(4), None),
            vec![json!({"path": "src", "tabId": "t1"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["event"], "port");
        assert_eq!(parsed["data"]["method"], "list");
        assert_eq!(
            parsed["data"]["args"]["args"],
            json!([{"path": "src", "tabId": "t1"}])
        );
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 4);
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"ok":true,"entries":[],"truncated":false}"#),
        );
        assert_eq!(
            list.await.unwrap().unwrap(),
            Some(json!({"ok": true, "entries": [], "truncated": false}))
        );

        // Main resolves the file; the page gets a capability, never the path, and only its owner releases it.
        let stream = tokio::spawn(ipc_media_stream(
            ctx(Some(-2), Some("conn-fs")),
            vec![json!({"path": "clip.webm", "tabId": "t1"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "mediaStream");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], -2);
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "conn-fs");
        let media = tempfile::NamedTempFile::new().unwrap();
        let resolved =
            json!({"ok": true, "abs": media.path(), "mime": "video/webm", "size": 0}).to_string();
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(&resolved),
        );
        let streamed = stream.await.unwrap().unwrap().unwrap();
        assert!(streamed.get("abs").is_none());
        let url = streamed["url"].clone();
        assert!(
            url.as_str()
                .unwrap()
                .starts_with(crate::fs::media::URL_PREFIX)
        );
        let opened = |url: &Value| {
            let params = serde_json::from_value(json!({"url": url})).unwrap();
            serde_json::to_value(crate::fs::media::open(&params)).unwrap()["status"].clone()
        };
        assert_eq!(opened(&url), 200);
        assert_eq!(
            ipc_media_release(ctx(Some(4), None), vec![url.clone()])
                .await
                .unwrap(),
            None
        );
        assert_eq!(opened(&url), 200);
        assert_eq!(
            ipc_media_release(ctx(Some(-2), Some("conn-fs")), vec![url.clone()])
                .await
                .unwrap(),
            None
        );
        assert_eq!(opened(&url), 404);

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

        let read_bin = tokio::spawn(ipc_read_binary(
            ctx(Some(4), None),
            vec![json!({"path": "photo.png"})],
            None,
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "readBinary");
        assert_eq!(frame.parts().1, None);
        apply_answer_bin(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok((
                r#"{"ok":true,"data":{"$binRef":[0,4]},"mime":"image/png","size":4,"truncated":false}"#,
                Some(vec![0x89, 0x50, 0x4e, 0x47]),
            )),
        );
        assert_eq!(
            read_bin.await.unwrap().unwrap(),
            (
                Some(
                    json!({"ok": true, "data": {"$binRef": [0, 4]}, "mime": "image/png", "size": 4, "truncated": false})
                ),
                Some(vec![0x89, 0x50, 0x4e, 0x47])
            )
        );

        let save_copy = tokio::spawn(ipc_save_copy(
            ctx(Some(-2), Some("conn-fs")),
            vec![json!({"path": "out.bin"})],
            None,
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "saveCopy");
        apply_answer_bin(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok((
                r#"{"ok":false,"data":{"$binRef":[0,0]},"mime":"application/octet-stream","size":0,"truncated":false}"#,
                Some(Vec::new()),
            )),
        );
        assert_eq!(save_copy.await.unwrap().unwrap().1, Some(Vec::new()));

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
