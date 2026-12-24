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
use std::path::PathBuf;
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

/// A file on its way to the host: in memory, or here on disk (a phone's upload the call took over), read part by part.
pub enum File {
    Held(Vec<u8>),
    Disk { path: PathBuf, size: u64 },
}

impl File {
    fn size(&self) -> u64 {
        match self {
            File::Held(bytes) => bytes.len() as u64,
            File::Disk { size, .. } => *size,
        }
    }

    /// The bytes `offset..end` as base64.
    async fn encoded(&self, offset: u64, end: u64) -> Result<String, Value> {
        let path = match self {
            File::Held(bytes) => return Ok(STANDARD.encode(&bytes[offset as usize..end as usize])),
            File::Disk { path, .. } => path.clone(),
        };
        let read = move || {
            use std::io::{Read as _, Seek as _};
            let mut file = std::fs::File::open(path)?;
            file.seek(std::io::SeekFrom::Start(offset))?;
            let mut bytes = vec![0; (end - offset) as usize];
            file.read_exact(&mut bytes)?;
            Ok::<_, std::io::Error>(STANDARD.encode(bytes))
        };
        crate::server::on_pool(read, "Reading a file to send panicked")
            .await
            .map_err(|fault| json!({"error": fault.message}))?
            .map_err(|error| json!({"error": error.to_string()}))
    }
}

/// One part of a file the page sends as it reads it.
pub struct Part {
    pub upload: String,
    pub index: u64,
    pub last: bool,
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
            let data = File::Held(call.bin.unwrap_or_default());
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
    file: &File,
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
    Ok(send(&peer, &SLOTS, closed, name, file)
        .await
        .unwrap_or_else(failed))
}

/// A part goes to the host as the page read it, so a file of any size holds one part here.
pub async fn upload_part(
    ctx: &IpcContext,
    device: &str,
    tab: &str,
    name: &str,
    part: Part,
    bytes: &[u8],
) -> Result<Value, Fault> {
    let Some(win) = ctx.caller.window else {
        return Ok(missing());
    };
    if bytes.len() > PART {
        return Err(Fault::invalid_params("The part is too large"));
    }
    let closed = closing(win);
    let peer = Transfer {
        device,
        tab,
        window: Some(win),
    };
    let sent = async {
        let _permit = permit(&SLOTS, &closed).await?;
        let method = "host.files.uploadPart";
        let args = json!({"name":name,"index":part.index,"last":part.last,"upload":part.upload,
            "dataBase64":STANDARD.encode(bytes)});
        let reply = peer.request(method, args, TIMEOUT).await?;
        match (landed(&reply), reply["received"].as_u64()) {
            (Some(landed), _) => Ok(landed),
            (None, Some(received)) if !part.last => Ok(json!({"ok":true,"received":received})),
            _ => Err(protocol(method)),
        }
    };
    Ok(sent.await.unwrap_or_else(failed))
}

async fn permit<'a>(
    slots: &'a Semaphore,
    closed: &Scope,
) -> Result<tokio::sync::SemaphorePermit<'a>, Value> {
    tokio::select! {
        biased;
        _ = closed.on_cancel() => Err(stopped()),
        permit = slots.acquire() => Ok(permit.expect("upload slots are never closed")),
    }
}

/// The path the host kept the whole file under.
fn landed(reply: &Value) -> Option<Value> {
    reply["path"]
        .as_str()
        .filter(|p| !p.is_empty())
        .map(|p| json!({"ok":true,"path":p}))
}

fn stopped() -> Value {
    json!({"error":"The window closed before the file was sent"})
}

async fn send(
    host: &impl Host,
    slots: &Semaphore,
    closed: Scope,
    name: &str,
    file: &File,
) -> Result<Value, Value> {
    let _permit = permit(slots, &closed).await?;
    let size = file.size();
    let upload = (size > FRAME as u64).then(uploads::uuid);
    let mut offset = 0;
    loop {
        if closed.cancelled() {
            return Err(stopped());
        }
        let (method, end, mut args) = if let Some(id) = &upload {
            let end = (offset + PART as u64).min(size);
            (
                "host.files.uploadPart",
                end,
                json!({"name":name,"index":offset/PART as u64,"last":end==size,"upload":id}),
            )
        } else {
            ("host.files.upload", size, json!({"name":name}))
        };
        args["dataBase64"] = file.encoded(offset, end).await?.into();
        if closed.cancelled() {
            return Err(stopped());
        }
        let reply = host.request(method, args, TIMEOUT).await?;
        let result = landed(&reply);
        if result.is_none() && (upload.is_none() || reply["received"].as_i64().is_none()) {
            return Err(protocol(method));
        }
        offset = end;
        if end == size {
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
        let file = File::Held(b"x".to_vec());
        let attach = |win, name| send(&host, &slots, closing(win), name, &file);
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
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scan.pdf");
        std::fs::write(&path, &bytes).unwrap();
        // The whole file is read from disk part by part.
        for file in [
            File::Held(bytes[..FRAME].to_vec()),
            File::Disk {
                path,
                size: bytes.len() as u64,
            },
        ] {
            let result = send(&host, &slots, closing(705), "scan.pdf", &file).await;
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
    async fn an_older_host_a_full_one_and_a_closed_window_stop_the_transfer() {
        let requests = Mutex::new(vec![]);
        let host = HostFn(|_: String, p: Value, _: u64| {
            requests.relock().push(p["index"].clone());
            async move {
                if p["name"] == "old" {
                    return Err(json!({"code":"unsupported","error":"Unknown method"}));
                }
                if p["name"] == "full" {
                    return Err(json!({"code":"disk_full","error":"not enough free disk space"}));
                }
                window_closed(706);
                Ok(json!({"received":PART}))
            }
        });
        let slots = Semaphore::new(2);
        let file = File::Held(vec![0; FRAME + 1]);
        let send_file = |name| send(&host, &slots, closing(706), name, &file);
        assert_eq!(send_file("old").await.unwrap_err()["code"], "unsupported");
        assert_eq!(send_file("full").await.unwrap_err()["code"], "disk_full");
        assert_eq!(send_file("closed").await, Err(stopped()));
        assert_eq!(*requests.relock(), [json!(0), json!(0), json!(0)]);
    }
}
