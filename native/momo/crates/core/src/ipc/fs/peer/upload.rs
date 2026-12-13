//! Files wait for a shared slot before encoding. A window's close interrupts queued files
//! and stops a multipart upload at its next part.
use super::{Fault, Host, IpcContext, PART, Transfer, failed, missing, protocol};
use crate::server::{Registry, Reply, Scope};
use crate::web::uploads;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use momo_base::relock::Relock;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::Semaphore;

pub(super) const FRAME: usize = 10 * 1024 * 1024;
const TIMEOUT: u64 = 120_000;
static SLOTS: Semaphore = Semaphore::const_new(2);
static WINDOWS: LazyLock<Mutex<HashMap<i64, Scope>>> = LazyLock::new(Mutex::default);

pub fn window_closed(win: i64) {
    if let Some(scope) = WINDOWS.relock().remove(&win) {
        scope.cancel();
    }
}

fn closing(win: i64) -> Scope {
    WINDOWS
        .relock()
        .entry(win)
        .or_insert_with(Scope::detached)
        .clone()
}

/// The trusted agent-control host already resolved the destination session. Its files share the
/// same slots as page uploads, but are owned by the request instead of a particular window.
pub fn register(registry: &mut Registry) {
    #[derive(serde::Deserialize)]
    struct Target {
        device: String,
        tab: String,
        window: Option<i64>,
        name: String,
    }
    registry.add("fs.uploadPeer", |call| {
        Box::pin(async move {
            let Target {
                device,
                tab,
                window,
                name,
            } = call.params()?;
            let peer = Transfer {
                device: &device,
                tab: &tab,
                window,
            };
            let data = call.bin.unwrap_or_default();
            let result = send(&peer, &SLOTS, call.scope, &name, &data)
                .await
                .unwrap_or_else(failed);
            Reply::json(&result)
        })
    });
}

pub async fn upload(
    ctx: &IpcContext,
    device: &str,
    tab: &str,
    name: &str,
    bytes: Vec<u8>,
) -> Result<Value, Fault> {
    let Some(win) = ctx.caller.window else {
        return Ok(missing());
    };
    let closed = closing(win);
    let peer = Transfer {
        device,
        tab,
        window: Some(win),
    };
    Ok(send(&peer, &SLOTS, closed, name, &bytes)
        .await
        .unwrap_or_else(failed))
}

fn stopped() -> Value {
    json!({"error":"The window closed before the file was sent"})
}

async fn send(
    host: &impl Host,
    slots: &Semaphore,
    closed: Scope,
    name: &str,
    bytes: &[u8],
) -> Result<Value, Value> {
    if bytes.len() as u64 > uploads::FILE_MAX_BYTES {
        return Err(json!({"code":"file_too_large","error":"File too large to send"}));
    }
    let _permit = tokio::select! {
        biased;
        _ = closed.on_cancel() => return Err(stopped()),
        permit = slots.acquire() => permit.expect("upload slots are never closed"),
    };
    let path = |reply: &Value| {
        reply["path"]
            .as_str()
            .filter(|p| !p.is_empty())
            .map(|p| json!({"ok":true,"path":p}))
    };
    let upload = (bytes.len() > FRAME).then(uploads::uuid);
    let mut offset = 0;
    loop {
        if closed.cancelled() {
            return Err(stopped());
        }
        let (method, end, mut args) = if let Some(id) = &upload {
            let end = (offset + PART).min(bytes.len());
            (
                "host.files.uploadPart",
                end,
                json!({"name":name,"index":offset/PART,"last":end==bytes.len(),"upload":id}),
            )
        } else {
            ("host.files.upload", bytes.len(), json!({"name":name}))
        };
        args["dataBase64"] = STANDARD.encode(&bytes[offset..end]).into();
        if closed.cancelled() {
            return Err(stopped());
        }
        let reply = host.request(method, args, TIMEOUT).await?;
        let result = path(&reply);
        if result.is_none() && (upload.is_none() || reply["received"].as_i64().is_none()) {
            return Err(protocol(method));
        }
        offset = end;
        if end == bytes.len() {
            return result.ok_or_else(
                || json!({"error":"The host answered the last part without the file's path"}),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::fs::peer::tests::HostFn;
    use tokio::sync::{mpsc, oneshot};

    #[tokio::test]
    async fn two_at_once_and_no_waiting_file_after_close() {
        let slots = Semaphore::new(2);
        let (tx, mut seen) = mpsc::unbounded_channel();
        let host = HostFn(move |_: String, p: Value, _: u64| {
            let (release, wait) = oneshot::channel();
            tx.send((p["name"].clone(), release)).unwrap();
            async move {
                wait.await.unwrap();
                Ok(json!({"path":p["name"]}))
            }
        });
        let attach = |win, name| send(&host, &slots, closing(win), name, b"x");
        let mut a = std::pin::pin!(attach(701, "a"));
        let mut b = std::pin::pin!(attach(702, "b"));
        let mut c = std::pin::pin!(attach(703, "c"));
        let mut d = std::pin::pin!(attach(704, "d"));
        for item in [&mut a, &mut b, &mut c, &mut d] {
            assert!(futures_util::poll!(item.as_mut()).is_pending());
        }
        let (first, answer_a) = seen.try_recv().unwrap();
        let (second, answer_b) = seen.try_recv().unwrap();
        assert_eq!((first, second), (json!("a"), json!("b")));
        assert!(seen.try_recv().is_err());
        window_closed(703);
        assert_eq!(c.await, Err(stopped()));
        answer_a.send(()).unwrap();
        assert_eq!(a.await.unwrap()["path"], "a");
        assert!(futures_util::poll!(d.as_mut()).is_pending());
        let (next, answer_d) = seen.try_recv().unwrap();
        assert_eq!(next, "d");
        answer_d.send(()).unwrap();
        answer_b.send(()).unwrap();
        assert_eq!(b.await.unwrap()["path"], "b");
        assert_eq!(d.await.unwrap()["path"], "d");
        for win in [701, 702, 704] {
            window_closed(win);
        }
    }

    #[tokio::test]
    async fn one_frame_then_ordered_parts_and_the_final_path() {
        let (tx, mut seen) = mpsc::unbounded_channel();
        let host = HostFn(move |method: String, p: Value, timeout: u64| {
            assert_eq!(timeout, 120_000);
            let bytes = STANDARD.decode(p["dataBase64"].as_str().unwrap()).unwrap();
            assert!(bytes.iter().all(|b| *b == 42));
            tx.send((method, p["upload"].clone(), p["index"].clone(), bytes.len()))
                .unwrap();
            async move {
                if p["last"] == false {
                    Ok(json!({"received":0}))
                } else {
                    Ok(json!({"path":"host/landed"}))
                }
            }
        });
        let slots = Semaphore::new(2);
        let bytes = vec![42; FRAME + PART + 5];
        for slice in [&bytes[..FRAME], &bytes[..]] {
            let result = send(&host, &slots, closing(705), "scan.pdf", slice).await;
            assert_eq!(result.unwrap(), json!({"ok":true,"path":"host/landed"}));
        }
        let (method, _, _, len) = seen.try_recv().unwrap();
        assert_eq!(method, "host.files.upload");
        assert_eq!(len, FRAME);
        let mut id = None;
        for (index, length) in [PART, PART, bytes.len() - 2 * PART].into_iter().enumerate() {
            let (method, upload, i, actual) = seen.try_recv().unwrap();
            assert_eq!(method, "host.files.uploadPart");
            assert_eq!(actual, length);
            assert_eq!(i, index);
            assert_eq!(upload.as_str().unwrap().len(), 36);
            assert_eq!(&upload, id.get_or_insert(upload.clone()));
        }
        assert!(seen.try_recv().is_err());
        window_closed(705);
    }

    #[tokio::test]
    async fn an_older_host_a_closed_window_and_an_oversized_file_stop_the_transfer() {
        let requests = Mutex::new(vec![]);
        let host = HostFn(|_: String, p: Value, _: u64| {
            requests.relock().push(p["index"].clone());
            async move {
                if p["name"] == "old" {
                    return Err(json!({"code":"unsupported","error":"Unknown method"}));
                }
                window_closed(706);
                Ok(json!({"received":PART}))
            }
        });
        let slots = Semaphore::new(2);
        let bytes = vec![0; uploads::FILE_MAX_BYTES as usize + 1];
        let send_file = |name, len| send(&host, &slots, closing(706), name, &bytes[..len]);
        assert_eq!(
            send_file("huge", bytes.len()).await.unwrap_err()["code"],
            "file_too_large"
        );
        assert!(requests.relock().is_empty());
        assert_eq!(
            send_file("old", FRAME + 1).await.unwrap_err()["code"],
            "unsupported"
        );
        assert_eq!(send_file("closed", FRAME + 1).await, Err(stopped()));
        assert_eq!(*requests.relock(), [json!(0), json!(0)]);
    }
}
