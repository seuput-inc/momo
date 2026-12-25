//! A paired tab's files go over the host's own authenticated client. Only the pool may supply
//! the host folder and tab, including on subsequent parts of a transfer.
mod cache;
mod download;
mod images;
mod previews;
mod stream;
mod upload;

use super::{Fault, IpcContext, Read};
use crate::ipc::BinOutcome;
use crate::remote::devices::host_call;
use base64::Engine as _;
use serde_json::{Value, json};

pub(crate) use stream::PeerMedia;
pub(super) use stream::{open as media_stream, released as media_released};
pub(super) use upload::{File, Part, upload, upload_part};

pub(super) fn register(registry: &mut crate::server::Registry) {
    upload::register(registry);
    stream::register(registry);
}

pub(super) fn window_closed(win: i64) {
    upload::window_closed(win);
    stream::released();
}

/// The largest part of a file one request carries, bounded by the link's JSON frame.
pub(super) const PART: usize = 8 * 1024 * 1024;

/// The host takes the workspace from the authenticated view, never params.cwd.
/// Reuse the desktop's read, mutation, search and upload limits and validation.
pub(crate) async fn serve(
    method: &str,
    cwd: Option<String>,
    params: Value,
    link: u64,
    caller: &IpcContext,
    events: crate::server::Events,
) -> Result<Value, Fault> {
    use crate::fs::workspace;
    use momo_base::relock::Relock;
    let invalid = || Fault::invalid_params(format!("Invalid {method} parameters"));
    match method {
        workspace::READ_IMAGE => {
            Ok(workspace::peer_image(cwd, caller.user_data.clone(), params).await)
        }
        workspace::FILE_PREVIEW => {
            let preview = workspace::file_preview(cwd, params).await;
            Ok(super::drawn(preview, caller.user_data.as_deref()).await)
        }
        "host.fs.readBinary" => Ok(Read::peer_binary(cwd, params, None).await),
        "host.fs.readRange" => {
            let offset = params["offset"]
                .as_u64()
                .filter(|n| *n < (1 << 53))
                .ok_or_else(invalid)?;
            let length = params["length"]
                .as_u64()
                .filter(|n| *n <= PART as u64)
                .ok_or_else(invalid)?;
            Ok(Read::peer_binary(cwd, params, Some((offset, length))).await)
        }
        "fs.mutate" => {
            super::edit(
                cwd.ok_or_else(workspace::no_workspace)?,
                params["mutation"].clone(),
                None,
            )
            .await
        }
        "host.fs.format" => super::format_in(cwd, params["request"].clone(), caller).await,
        "fs.search" => super::search_workspace(cwd, &params["request"])
            .await?
            .ok_or_else(invalid),
        "host.files.upload" | "host.files.uploadPart" => {
            let split = method == "host.files.uploadPart";
            let name = params["name"]
                .as_str()
                .filter(|s| (1..=1024).contains(&s.encode_utf16().count()))
                .ok_or_else(invalid)?;
            let data = params["dataBase64"].as_str().ok_or_else(invalid)?;
            let limit = if split { PART } else { upload::FRAME };
            if data.len() > limit.div_ceil(3) * 4 {
                return Err(invalid());
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|_| invalid())?;
            if bytes.len() > limit {
                return Err(invalid());
            }
            // Single frames use the same checked store and error codes as final parts.
            let (upload, index, last) = if split {
                (
                    params["upload"]
                        .as_str()
                        .filter(|s| (8..=64).contains(&s.encode_utf16().count()))
                        .ok_or_else(invalid)?
                        .to_owned(),
                    params["index"]
                        .as_u64()
                        .filter(|n| *n < (1 << 53))
                        .ok_or_else(invalid)?,
                    params["last"].as_bool().ok_or_else(invalid)?,
                )
            } else {
                (crate::web::uploads::uuid(), 0, true)
            };
            let args = json!({"name":name,"owner":link,"deviceId":caller.caller.device_id,
                "userData":caller.user_data,"upload":upload,"index":index,"last":last});
            crate::hub::desktop::dispatch_bin("remote.uploadPart", args, Some(bytes), events).await
        }
        _ => {
            let op = [Read::List, Read::Text, Read::Stat]
                .into_iter()
                .find(|op| op.method() == method)
                .ok_or_else(invalid)?;
            let locale = super::CONFIG.relock().list_locale.clone();
            Ok(op.local(cwd, None, params, locale).await.0)
        }
    }
}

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
        if super::files_tab(tab) {
            // No tab of a window: the host's own check says what is read, and an unpaired one is not asked. The name
            // stands for the folder, so what is kept of two bots' files of one name stays apart.
            let cwd = tab.to_owned();
            return Ok(Some(Peer { device, tab, cwd }));
        }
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
    /// Refuses once the window no longer shows the tab.
    async fn shown(&self) -> Result<(), Fault>;
    async fn request(&self, method: &str, params: Value, timeout: u64) -> Result<Value, Value>;
    fn knows(&self, code: &str) -> bool;
}

impl Host for Transfer<'_> {
    async fn shown(&self) -> Result<(), Fault> {
        self.current()
            .await?
            .map(drop)
            .ok_or_else(|| Fault::new("unknown_tab", "Tab not found"))
    }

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
    // Tells a file from another of its size; hosts from before ranged reads do not send it.
    if let Some(modified) = reply.get("mtimeMs") {
        meta["mtimeMs"] = modified.as_f64()?.into();
    }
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

pub(crate) async fn read(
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

/// A paired tab's file's attachment card, through the cache every window shares.
pub(super) async fn preview(
    ctx: &IpcContext,
    device: &str,
    tab: &str,
    path: &Value,
) -> Result<Value, Fault> {
    let Some(peer) = Peer::resolve(ctx, device, tab).await? else {
        return Ok(crate::fs::workspace::preview_failure(Fault::new(
            "unknown_tab",
            "Tab not found",
        )));
    };
    Ok(previews::read(&peer, path).await)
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
