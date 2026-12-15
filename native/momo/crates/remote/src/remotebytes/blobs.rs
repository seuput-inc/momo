//! The pictures of a paired host's subagent transcripts, kept on this device by their content address (was
//! `src/main/remote/image-blob-cache.ts`; main's `ImageBlobCache` finds the references in a transcript and puts back
//! what this answers).
//!
//! Stock keeps every image of a subagent journal in its blob store as `blob:sha256:<hex>`. A blob on disk is read
//! from disk; one it lacks is read from the host once (`blob` ask: main's `read_image_blob` over the link) and kept,
//! so each picture crosses the link once for this device, across tabs, hosts, store resets and relaunches. The bytes
//! are checked against their address before they are kept or shown, so a host can never put another picture under
//! a reference. Files: `<64 hex>`, the picture's bytes. Concurrent reads of one blob share one request.

use momo_base::relock::Relock;
use std::sync::Arc;

use base64::Engine;
use serde_json::{Map, Value};

use super::blocking;
use super::folder::{self, Folder};

const BLOB_REF_PREFIX: &str = "blob:sha256:";

fn blob_hash(reference: &str) -> Option<&str> {
    reference.strip_prefix(BLOB_REF_PREFIX).filter(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// A stock blob reference for an image's bytes (`blob:sha256:<64 hex>`).
pub fn is_blob_ref(text: &str) -> bool {
    blob_hash(text).is_some()
}

/// Mint the address the receiving device checks against the decoded bytes.
pub fn blob_ref_for_base64(data: &str) -> String {
    format!("{BLOB_REF_PREFIX}{}", crate::sha256_hex(&node_base64(data)))
}

/// Only these journal positions carry pictures (`isImagePosition`, image-payloads.ts).
pub fn is_image_position(record: &Map<String, Value>, key: Option<&str>) -> bool {
    let image = record.get("type").and_then(Value::as_str) == Some("image");
    match key {
        Some("content") => image,
        Some("images") => {
            image
                || record
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .is_some_and(|mime| mime.starts_with("image/"))
        }
        _ => false,
    }
}

/// `Buffer.from(text, "base64")` as node decodes it: both alphabets, any other character skipped, the first `=` the
/// end, a last group of two or three characters giving one or two bytes.
pub(super) fn node_base64(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3 + 2);
    let (mut bits, mut count) = (0u32, 0);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        bits = bits << 6 | u32::from(value);
        count += 1;
        if count == 4 {
            bytes.extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8, bits as u8]);
            (bits, count) = (0, 0);
        }
    }
    match count {
        2 => bytes.push((bits >> 4) as u8),
        3 => bytes.extend_from_slice(&[(bits >> 10) as u8, (bits >> 2) as u8]),
        _ => {}
    }
    bytes
}

/// A kept blob's bytes as base64, read again so the oldest-read blobs leave first; None when not kept (or unreadable).
pub(super) fn kept(folder: &Folder, hash: &str) -> Option<String> {
    let file = folder.dir.join(hash);
    let bytes = std::fs::read(&file).ok()?;
    folder::touch(&file);
    Some(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// One blob: from the folder (a caller that just found it `unkept` there looks only whether it came since), else from the host (as `fetch` answers
/// it: the host's base64, None when it has none), kept only when its bytes match its address. None leaves the reference as it is: the renderer shows that picture
/// as unavailable.
pub(super) async fn load<F, R>(
    folder: &Arc<Folder>,
    reference: &str,
    limit: u64,
    unkept: bool,
    fetch: F,
) -> Option<String>
where
    F: FnOnce() -> R,
    R: Future<Output = Option<String>>,
{
    let hash = blob_hash(reference)?.to_owned();
    // A caller that already found the folder without it checks again only that the file exists, at once: another read
    // may have kept it meanwhile, and the check never waits, so the host is still asked in the caller's order.
    if !unkept || folder.dir.join(&hash).exists() {
        let reading = folder.clone();
        let wanted = hash.clone();
        if let Some(kept) = blocking(move || kept(&reading, &wanted)).await.ok()? {
            return Some(kept);
        }
    }
    let data = fetch().await.filter(|data| !data.is_empty())?;
    let bytes = node_base64(&data);
    if crate::sha256_hex(&bytes) != hash {
        return None;
    }
    let folder = folder.clone();
    // A full or read-only disk: the picture still shows, and is read from the host again next time.
    let _ = blocking(move || folder.write(&folder.dir.join(&hash), &bytes, limit)).await;
    Some(data)
}

/// The read of one reference that others wait on: whatever ends it (an answer, or the request dropped), they hear it.
struct Loading<'a> {
    folder: &'a Folder,
    reference: &'a str,
    data: Option<String>,
}

impl Drop for Loading<'_> {
    fn drop(&mut self) {
        let waiters = self
            .folder
            .loading
            .relock()
            .remove(self.reference)
            .unwrap_or_default();
        for waiter in waiters {
            let _ = waiter.send(self.data.clone());
        }
    }
}

/// `load`, shared by every read of the same reference at the same time.
async fn shared<F, R>(
    folder: &Arc<Folder>,
    reference: String,
    limit: u64,
    fetch: F,
) -> Option<String>
where
    F: FnOnce(String) -> R,
    R: Future<Output = Option<String>>,
{
    let waiting = {
        let mut loading = folder.loading.relock();
        match loading.get_mut(&reference) {
            Some(waiters) => {
                let (sender, receiver) = tokio::sync::oneshot::channel();
                waiters.push(sender);
                Some(receiver)
            }
            None => {
                loading.insert(reference.clone(), Vec::new());
                None
            }
        }
    };
    if let Some(receiver) = waiting {
        return receiver.await.ok().flatten();
    }
    let mut loading = Loading {
        folder,
        reference: &reference,
        data: None,
    };
    let asked = reference.clone();
    loading.data = load(folder, &reference, limit, true, || fetch(asked)).await;
    loading.data.clone()
}

/// Each reference's base64 bytes (in the order of `refs`), from the folder in `dir`, else from the host through
/// `fetch` (each blob once, however many reads ask at the same time); None where the host has none or sent others.
pub async fn resolve_refs<F, R>(
    dir: &std::path::Path,
    limit: u64,
    refs: Vec<String>,
    fetch: F,
) -> Vec<Option<String>>
where
    F: Fn(String) -> R + Clone,
    R: Future<Output = Option<String>>,
{
    let folder = folder::folder(dir);
    // The folder first, every reference in one read, so the host is asked for what it lacks in the order of `refs`, as
    // the TypeScript asked it: each `shared` below sends its ask on its first poll, and `join_all` polls in order.
    let reading = folder.clone();
    let wanted = refs.clone();
    let on_disk: Vec<Option<String>> = blocking(move || {
        wanted
            .iter()
            .map(|reference| kept(&reading, blob_hash(reference)?))
            .collect()
    })
    .await
    .unwrap_or_else(|_| vec![None; refs.len()]);
    let reads = refs.into_iter().zip(on_disk).map(|(reference, on_disk)| {
        let folder = &folder;
        let fetch = fetch.clone();
        async move {
            match on_disk {
                Some(data) => Some(data),
                None => shared(folder, reference, limit, fetch).await,
            }
        }
    });
    futures_util::future::join_all(reads).await
}

#[cfg(test)]
#[tokio::test]
async fn rejects_invalid_references_before_fetch_and_wrong_bytes_before_caching() {
    let dir = super::tests::temp_dir("invalid-blobs");
    let reference = blob_ref_for_base64("+/8=");
    let refs = vec![
        format!("blob:sha256:{}", "A".repeat(64)),
        reference[..reference.len() - 1].to_owned(),
        reference.clone(),
    ];
    let result = resolve_refs(&dir, 1 << 20, refs, |requested| {
        assert_eq!(requested, reference);
        async { Some("AAAA".into()) }
    })
    .await;
    assert_eq!(result, [None, None, None]);
    assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
    std::fs::remove_dir(dir).unwrap();
}
