//! A paired tab's files go over the host's own authenticated client. Only the pool may supply
//! the host folder and tab, including on subsequent parts of a transfer.
mod download;
mod images;
mod upload;

use super::{Fault, IpcContext, Read};
use crate::ipc::BinOutcome;
use crate::remote::devices::host_call;
use base64::Engine as _;
use serde_json::{Value, json};

pub(super) use upload::{register, upload, window_closed};

// HOST_UPLOAD_PART_BYTES and HOST_DOWNLOAD_PART_BYTES, bounded by the link's JSON frame.
const PART: usize = 8 * 1024 * 1024;

pub(super) struct Peer<'a> {
    device: &'a str,
    tab: &'a str,
    pub(super) cwd: String,
}

/// Keep the identity across a queue wait, a save sheet and an arbitrary number of frames.
/// The pool must still show the tab on this host when each frame actually goes out.
struct Transfer<'a> {
    device: &'a str,
    tab: &'a str,
    window: Option<i64>,
}

impl<'a> Transfer<'a> {
    async fn current(&self) -> Result<Option<Peer<'a>>, Fault> {
        let Some(win) = self.window else {
            return Ok(None);
        };
        let Self { device, tab, .. } = *self;
        Ok(
            crate::pool::file_peer_cwd(win, device.to_owned(), tab.to_owned())
                .await?
                .map(|cwd| Peer { device, tab, cwd }),
        )
    }
}

impl<'a> Peer<'a> {
    pub(super) async fn resolve(
        ctx: &IpcContext,
        device: &'a str,
        tab: &'a str,
    ) -> Result<Option<Self>, Fault> {
        Transfer {
            device,
            tab,
            window: ctx.caller.window,
        }
        .current()
        .await
    }

    pub(super) async fn call(
        &self,
        method: &str,
        mut params: Value,
        timeout_ms: Option<u64>,
    ) -> Result<Value, Value> {
        params["cwd"] = self.cwd.as_str().into();
        params["rtab"] = self.tab.into();
        host_call::page_result(self.device, method, params, timeout_ms).await
    }
}

/// The same wire interface for the real client and an older host in the transfer tests.
trait Host {
    async fn request(&self, method: &str, params: Value, timeout: u64) -> Result<Value, Value>;
    fn knows(&self, code: &str) -> bool;
}

impl Host for Transfer<'_> {
    async fn request(&self, method: &str, params: Value, timeout: u64) -> Result<Value, Value> {
        let peer = self
            .current()
            .await
            .map_err(crate::fs::workspace::failure)?
            .ok_or_else(missing)?;
        peer.call(method, params, Some(timeout)).await
    }

    fn knows(&self, code: &str) -> bool {
        host_call::known_code(self.device, code)
    }
}

fn missing() -> Value {
    json!({"ok":false,"code":"unknown_tab","error":"Tab not found"})
}

fn failed(mut error: Value) -> Value {
    error["ok"] = false.into();
    error
}

fn binary(mut meta: Value, bytes: Vec<u8>) -> BinOutcome {
    meta["data"] = json!({"$binRef":[0, bytes.len()]});
    Ok((Some(meta), Some(bytes)))
}

fn protocol(method: &str) -> Value {
    json!({"code":"remote_protocol","error":format!("[remote_protocol] Malformed {method} reply")})
}

/// HostFsReadBinaryReply. Strip fields outside the wire shape, including codes from newer hosts.
/// Node accepts nonzero unused pad bits, but the schema still requires standard, padded base64.
fn decode(host: &impl Host, reply: Value) -> Option<(Value, Vec<u8>)> {
    use base64::engine::{GeneralPurpose, GeneralPurposeConfig};
    const DECODER: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    );
    let mut meta = json!({
        "ok": reply["ok"].as_bool()?,
        "mime": reply["mime"].as_str().filter(|s| s.encode_utf16().count() <= 255)?,
        "size": reply["size"].as_u64().filter(|size| *size < (1 << 53))?,
        "truncated": reply["truncated"].as_bool()?,
    });
    if let Some(message) = reply.get("error") {
        meta["error"] = message.as_str()?.into();
    }
    if let Some(code) = reply.get("code")
        && host.knows(code.as_str()?)
    {
        meta["code"] = code.clone();
    }
    Some((meta, DECODER.decode(reply["data"].as_str()?).ok()?))
}

async fn read_bytes(
    host: &impl Host,
    method: &str,
    request: Value,
) -> Result<(Value, Vec<u8>), Value> {
    let reply = host.request(method, request, 60_000).await?;
    decode(host, reply).ok_or_else(|| protocol(method))
}

pub(super) async fn read(
    ctx: &IpcContext,
    device: &str,
    tab: &str,
    op: Read,
    request: Value,
    mut failure: Value,
) -> BinOutcome {
    let transfer = Transfer {
        device,
        tab,
        window: ctx.caller.window,
    };
    if matches!(op, Read::Image) {
        let Some(peer) = transfer.current().await? else {
            return Ok((Some(failure), None));
        };
        failure.as_object_mut().unwrap().remove("code");
        let image = images::read(&peer, request, failure).await;
        return Ok((Some(image), None));
    }
    match read_bytes(&transfer, op.method(), request).await {
        Ok((meta, bytes)) => binary(meta, bytes),
        Err(error) => {
            failure.as_object_mut().unwrap().remove("code");
            failure
                .as_object_mut()
                .unwrap()
                .extend(error.as_object().unwrap().clone());
            binary(failure, vec![])
        }
    }
}

pub(super) async fn save(ctx: &IpcContext, device: &str, tab: &str, path: &str) -> BinOutcome {
    let window = ctx.caller.window;
    if window.is_none() {
        return Ok((Some(missing()), None));
    }
    let Some(wc) = crate::ipc::local_read_window(ctx) else {
        return Ok((
            Some(
                json!({"ok":false,"error":"Only an Momo window on this computer can save a file"}),
            ),
            None,
        ));
    };
    download::save(
        &Transfer {
            device,
            tab,
            window,
        },
        wc,
        path,
    )
    .await
}

#[cfg(test)]
mod tests;
