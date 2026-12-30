//! Native counterpart of the stock bridge's agent_control.attachment. A native
//! session has no bridge, so use its own folder and its own lane's transcript.
use super::{Ctx, Fault, LocalCommand, R, gone};
use crate::agentctl::journal::attachments::{ATTACHMENT_MAX_BYTES, is_image_type};
use crate::sidecar::LocalLane;
use base64::Engine;
use serde_json::{Value, json};
use std::io::Read;
use std::path::Path;
use std::time::Duration;

fn refused(reason: impl Into<String>) -> Fault {
    Fault::new("attachment_unavailable", reason.into())
}

fn file(cwd: Option<&str>, requested: &str) -> R<Value> {
    let path = Path::new(requested);
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        cwd.map(Path::new)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| refused("The caller's folder is unavailable"))?
            .join(path)
    };
    let meta = path.metadata().map_err(|e| refused(e.to_string()))?;
    if !meta.is_file() {
        return Err(refused("Not a regular file"));
    }
    let max = ATTACHMENT_MAX_BYTES as u64;
    if meta.len() > max {
        return Err(refused("An attachment is at most 10 MiB"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(max + 1).read_to_end(&mut bytes))
        .map_err(|e| refused(e.to_string()))?;
    if bytes.len() > ATTACHMENT_MAX_BYTES {
        return Err(refused("An attachment is at most 10 MiB"));
    }
    let name = path
        .file_name()
        .ok_or_else(|| refused("Missing file name"))?
        .to_string_lossy();
    let mime = crate::fs::mime::image(&bytes)
        .filter(|m| is_image_type(m))
        .unwrap_or_else(|| {
            match path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "pdf" => "application/pdf",
                "txt" | "log" => "text/plain",
                "md" => "text/markdown",
                "json" => "application/json",
                "csv" => "text/csv",
                "html" => "text/html",
                "zip" => "application/zip",
                _ => "application/octet-stream",
            }
        });
    Ok(
        json!({"name":name, "mimeType":mime, "dataBase64":base64::engine::general_purpose::STANDARD.encode(bytes)}),
    )
}

fn image_on_page(page: &Value, n: u64, seen: &mut u64) -> Option<Value> {
    for message in page["messages"].as_array()?.iter().rev() {
        for block in message["content"].as_array().into_iter().flatten().rev() {
            if block["type"] != "image"
                || !block["data"].is_string()
                || !block["mimeType"].is_string()
            {
                continue;
            }
            *seen += 1;
            if *seen == n {
                let extension = match block["mimeType"].as_str()? {
                    "image/png" => "png",
                    "image/jpeg" => "jpg",
                    "image/webp" => "webp",
                    "image/gif" => "gif",
                    _ => "bin",
                };
                return Some(json!({
                    "name":format!("image-{n}.{extension}"),
                    "mimeType":block["mimeType"], "dataBase64":block["data"]
                }));
            }
        }
    }
    None
}

async fn image(lane: &LocalLane, n: u64, timeout: Duration) -> R<Value> {
    let mut request = json!({"type":"get_transcript_page","fromEnd":true,"limit":32});
    let mut seen = 0;
    loop {
        let reply = lane
            .command(LocalCommand::internal(request.clone()), timeout)
            .await?
            .ok_or_else(|| refused("The conversation is unavailable"))?;
        if reply["success"] != true {
            return Err(refused(
                reply["error"]
                    .as_str()
                    .unwrap_or("Could not read the conversation"),
            ));
        }
        let page = &reply["data"];
        if let Some(picture) = image_on_page(page, n, &mut seen) {
            return Ok(picture);
        }
        let Some(cursor) = page["prevCursor"].as_str() else {
            return Err(refused(format!(
                "This conversation holds {seen} pictures, so there is no image {n}"
            )));
        };
        request["cursor"] = json!(cursor);
    }
}

pub(super) async fn read(
    ctx: &Ctx,
    tab: &str,
    lane: &LocalLane,
    request: &Value,
    timeout: Duration,
) -> R<Value> {
    let current = || {
        ctx.with(|pool| {
            let entry = pool.entry(tab)?;
            (entry.device.is_none()
                && !entry.hosted_view
                && entry.local_lane.as_ref()?.same_lane(lane))
            .then(|| {
                (
                    entry.seq,
                    entry.switch_gen,
                    entry.session_file.clone(),
                    entry.cwd.clone(),
                )
            })
        })
    };
    let caller = current().ok_or_else(gone)?;
    let (_, _, _, cwd) = &caller;
    let operation = async {
        match (request["path"].as_str(), request["image"].as_u64()) {
            (Some(raw), None) if !raw.trim().is_empty() => {
                let cwd = cwd.clone();
                let requested = raw.to_owned();
                tokio::task::spawn_blocking(move || file(cwd.as_deref(), &requested))
                    .await
                    .map_err(Fault::internal)?
            }
            (None, Some(n)) if n > 0 => image(lane, n, timeout).await,
            _ => Err(refused("Expected a file path or a positive image number")),
        }
    };
    let data = tokio::time::timeout(timeout, operation)
        .await
        .map_err(|_| refused("Reading the attachment timed out"))??;
    if current().as_ref() != Some(&caller) {
        return Err(refused("The session changed while reading the attachment"));
    }
    Ok(json!({"type":"response","command":"agent_control_attachment","success":true,"data":data}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_attachment_reads_a_regular_file_and_refuses_directories_and_large_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("결과.md");
        std::fs::write(&path, b"done").unwrap();
        let expected = json!({"name":"결과.md","mimeType":"text/markdown","dataBase64":"ZG9uZQ=="});
        let absolute = path.to_str().unwrap();
        assert_eq!(file(None, absolute).unwrap(), expected);
        assert_eq!(file(root.path().to_str(), "결과.md").unwrap(), expected);
        assert!(file(None, "결과.md").is_err());
        assert!(file(root.path().to_str(), ".").is_err());
        let sized = |bytes: usize| {
            let made = std::fs::File::create(&path).unwrap();
            made.set_len(bytes as u64).unwrap();
            file(None, absolute)
        };
        let whole = sized(ATTACHMENT_MAX_BYTES).unwrap();
        let encoded = whole["dataBase64"].as_str().unwrap().len();
        assert_eq!(encoded, ATTACHMENT_MAX_BYTES.div_ceil(3) * 4);
        // `resolve_attachments` knows by these words that the file goes in parts instead.
        let over = sized(ATTACHMENT_MAX_BYTES + 1).unwrap_err();
        assert!(over.message.contains("attachment is at most"), "{over:?}");
    }

    #[test]
    fn native_attachment_finds_the_nth_newest_image_across_messages_and_pages() {
        let picture = |data| json!({"type":"image","mimeType":"image/png","data":data});
        let recent =
            json!({"messages":[{"content":[picture("YQ=="),picture("Yg==")]},{"content":"reply"}]});
        let older = json!({"messages":[{"content":[picture("Yw==")]}]});
        assert_eq!(
            image_on_page(&recent, 1, &mut 0).unwrap()["dataBase64"],
            "Yg=="
        );
        let mut seen = 0;
        assert!(image_on_page(&recent, 3, &mut seen).is_none());
        assert_eq!(
            image_on_page(&older, 3, &mut seen).unwrap()["dataBase64"],
            "Yw=="
        );
    }
}
