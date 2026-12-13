//! Probe before opening a save sheet. Desktop copies stream to a new sibling of the destination,
//! renamed only once complete. Paired pages save in their browser, so they need the bytes instead.
use super::{BinOutcome, Fault, Host, PART, Read, binary, failed, read_bytes};
use crate::fs::{error::NodeError, workspace};
use crate::web::uploads;
use serde_json::{Value, json};
use std::path::Path;
use tempfile::TempPath;
use tokio::io::AsyncWriteExt;

pub(super) const DESKTOP_MAX: u64 = 1024 * 1024 * 1024;
const PROBE: usize = 64 * 1024;
const UPDATE: &str =
    "That computer's Momo is too old to send a file this large. Update Momo on that computer.";

async fn part(
    host: &impl Host,
    path: &str,
    offset: usize,
    length: usize,
) -> Result<(Value, Vec<u8>), Value> {
    read_bytes(
        host,
        "host.fs.readRange",
        json!({"path":path, "offset":offset, "length":length}),
    )
    .await
}

fn refused(reply: &Value) -> Value {
    let message = reply["error"]
        .as_str()
        .unwrap_or("The file could not be read");
    match reply["code"].as_str() {
        Some(code) => {
            json!({"error":Fault::new(code.to_owned(), message).marked().message,"code":code})
        }
        None => json!({"error":message}),
    }
}

fn open(dest: &str) -> Result<tempfile::NamedTempFile, Value> {
    let path = Path::new(dest);
    let suffix = format!(".{}.momo-download", &uploads::uuid()[..8]);
    let mut builder = tempfile::Builder::new();
    // Match the old wx open (0666 under the process umask) and never overwrite an existing link or file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    builder
        .prefix(path.file_name().unwrap_or_default())
        .rand_bytes(0)
        .suffix(&suffix)
        .tempfile_in(path.parent().unwrap_or_else(|| Path::new(".")))
        .map_err(
            |e| json!({"error":NodeError::new(&e,"open",Some(&format!("{dest}{suffix}"))).message}),
        )
}

enum Destination {
    Page(Vec<u8>),
    Desktop {
        file: tokio::fs::File,
        temp: TempPath,
        dest: String,
    },
}

fn io_error(e: std::io::Error) -> Value {
    json!({"error":NodeError::new(&e,"write",None).message})
}

fn join_error(e: tokio::task::JoinError) -> Value {
    json!({"error":e.to_string()})
}

impl Destination {
    async fn desktop(dest: String) -> Result<Self, Value> {
        tokio::task::spawn_blocking(move || {
            let (file, temp) = open(&dest)?.into_parts();
            Ok(Self::Desktop {
                file: tokio::fs::File::from_std(file),
                temp,
                dest,
            })
        })
        .await
        .map_err(join_error)?
    }

    async fn append(&mut self, bytes: &[u8]) -> Result<(), Value> {
        match self {
            Self::Page(data) => data.extend_from_slice(bytes),
            Self::Desktop { file, .. } => file.write_all(bytes).await.map_err(io_error)?,
        }
        Ok(())
    }

    async fn finish(self, mime: &Value) -> Result<(Value, Option<Vec<u8>>), Value> {
        match self {
            Self::Page(data) => Ok((
                json!({"ok":true,"mime":mime,"size":data.len(),"truncated":false}),
                Some(data),
            )),
            Self::Desktop {
                mut file,
                temp,
                dest,
            } => {
                file.flush().await.map_err(io_error)?;
                drop(file);
                tokio::task::spawn_blocking(move || {
                    temp.persist(&dest).map_err(|e| {
                        let cause =
                            NodeError::with_dest(&e.error, "rename", e.path.to_str(), Some(&dest));
                        json!({"error":cause.message})
                    })?;
                    Ok((json!({"ok":true,"savedTo":dest}), None))
                })
                .await
                .map_err(join_error)?
            }
        }
    }
}

async fn stream(
    host: &impl Host,
    path: &str,
    first: (Value, Vec<u8>),
    legacy: bool,
    page: bool,
    mut out: Destination,
) -> Result<(Value, Option<Vec<u8>>), Value> {
    let (meta, mut bytes) = first;
    let size = meta["size"].as_u64().unwrap() as usize;
    let mut written = 0;
    loop {
        if bytes.len() > size - written {
            return Err(super::protocol(if legacy {
                Read::Binary.method()
            } else {
                "host.fs.readRange"
            }));
        }
        out.append(&bytes).await?;
        written += bytes.len();
        if written == size {
            return out.finish(&meta["mime"]).await;
        }
        if legacy || bytes.is_empty() {
            return Err(json!({"error":"The other computer stopped sending the file early"}));
        }
        let remaining = (size - written).min(PART);
        let (next, body) = part(host, path, written, remaining).await?;
        if next["ok"] != true {
            return Err(refused(&next));
        }
        if next["size"] != meta["size"] {
            let action = if page { "read" } else { "saved" };
            return Err(
                json!({"error":format!("The file changed on the other computer while it was being {action}")}),
            );
        }
        bytes = body;
    }
}

fn failure(page: bool, error: Value, size: u64) -> BinOutcome {
    if !page {
        return Ok((Some(failed(error)), None));
    }
    let mut meta =
        json!({"ok":false,"size":size,"mime":"application/octet-stream","truncated":false});
    meta.as_object_mut()
        .unwrap()
        .extend(error.as_object().unwrap().clone());
    binary(meta, vec![])
}

/// The browser route returned a coded exception's message. A native copy reports the plain detail.
fn limit(page: bool, code: &'static str, message: impl Into<String>, size: u64) -> BinOutcome {
    let fault = Fault::new(code, message);
    let error = if page { fault.marked() } else { fault };
    failure(page, json!({"code":code,"error":error.message}), size)
}

pub(super) async fn save(host: &impl Host, wc: i64, path: &str) -> BinOutcome {
    save_with(host, wc < 0, path, |name| async move {
        super::super::save_destination(wc, &name).await
    })
    .await
}

async fn save_with<F: Future<Output = Result<Option<String>, Fault>>>(
    host: &impl Host,
    page: bool,
    path: &str,
    choose: impl FnOnce(String) -> F,
) -> BinOutcome {
    let probe = part(host, path, 0, if page { PART } else { PROBE }).await;
    let legacy = probe.as_ref().is_err_and(|e| e["code"] == "unsupported");
    let first = if legacy {
        read_bytes(host, Read::Binary.method(), json!({"path":path})).await
    } else {
        probe
    };
    let (meta, bytes) = match first {
        Ok(first) => first,
        Err(error) => return failure(page, error, 0),
    };
    let size = meta["size"].as_u64().unwrap();
    if meta["ok"] != true {
        if legacy && meta["code"] == "file_too_large" {
            return limit(page, "unsupported", UPDATE, size);
        }
        return if page {
            binary(meta, bytes)
        } else {
            failure(false, refused(&meta), 0)
        };
    }
    let (cap, where_to) = if page {
        (workspace::BINARY_MAX, "to this device")
    } else {
        (DESKTOP_MAX, "from another computer")
    };
    if size > cap {
        return limit(
            page,
            "file_too_large",
            format!("File is {size} bytes, over the {cap}-byte limit for saving {where_to}"),
            size,
        );
    }
    let out = if page {
        Destination::Page(Vec::with_capacity(size as usize))
    } else {
        let name = super::super::copy_name(path);
        let Some(dest) = choose(name.into()).await? else {
            return Ok((Some(json!({"ok":false,"cancelled":true})), None));
        };
        match Destination::desktop(dest).await {
            Ok(dest) => dest,
            Err(error) => return failure(false, error, 0),
        }
    };
    match stream(host, path, (meta, bytes), legacy, page, out).await {
        Err(error) => failure(page, error, size),
        Ok((meta, Some(bytes))) => binary(meta, bytes),
        Ok((meta, None)) => Ok((Some(meta), None)),
    }
}

#[cfg(test)]
mod tests;
