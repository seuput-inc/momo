//! A non-OMP lane's transcript pictures as `blob:sha256:` references for a paired device, as stock's
//! (`resources/gui-bridge/image-refs.ts`). The lane keeps each picture inline in its history, so a page that leaves the
//! bytes in carries every screenshot of the newest turn whatever the page budget says: the owner's Antigravity bot chat
//! on a paired computer (15 Dec 2026) was a tail page past the 16 MiB a link frame carries, refused whole, and the chat
//! showed nothing but "Couldn't load earlier messages". A device asks `imageRefs` and reads each picture once
//! (`read_image_blob`); the host's own window keeps reading the bytes.
//!
//! The positions are the ones the device looks in (`is_image_position`, `remote/devices/tab.rs`): a `content` image
//! block or an `images[]` entry. The address is the SHA-256 of the bytes as node decodes the base64, which the device
//! checks before it keeps or shows them.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const BLOB_REF_PREFIX: &str = "blob:sha256:";

/// Stock's `BLOB_EXTERNALIZE_THRESHOLD`: shorter base64 stays inline.
const INLINE_BELOW: usize = 1024;

pub(super) fn is_blob_ref(text: &str) -> bool {
    text.strip_prefix(BLOB_REF_PREFIX).is_some_and(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn is_image_position(record: &Map<String, Value>, key: Option<&str>) -> bool {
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

/// The bytes `Buffer.from(text, "base64")` gives: both alphabets, any other character skipped, the first `=` the end.
fn node_base64(text: &str) -> Vec<u8> {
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

/// The picture's inline base64 at an image position, when it is long enough to go by reference.
fn inline_picture<'a>(record: &'a Map<String, Value>, key: Option<&str>) -> Option<&'a str> {
    let data = record.get("data")?.as_str()?;
    (is_image_position(record, key) && data.len() >= INLINE_BELOW && !is_blob_ref(data))
        .then_some(data)
}

fn address(data: &str) -> String {
    format!(
        "{BLOB_REF_PREFIX}{}",
        crate::hex(&Sha256::digest(node_base64(data)))
    )
}

/// A copy of `value` with each picture's bytes replaced by its reference; `minted` hears every reference.
pub(super) fn with_refs(value: &Value, key: Option<&str>, minted: &mut impl FnMut(&str)) -> Value {
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| with_refs(item, key, minted))
                .collect(),
        ),
        Value::Object(record) => {
            if let Some(data) = inline_picture(record, key) {
                let reference = address(data);
                minted(&reference);
                let mut copy = record.clone();
                copy.insert("data".into(), Value::String(reference));
                return Value::Object(copy);
            }
            Value::Object(
                record
                    .iter()
                    .map(|(child_key, child)| {
                        (child_key.clone(), with_refs(child, Some(child_key), minted))
                    })
                    .collect(),
            )
        }
        _ => value.clone(),
    }
}

/// The base64 of the picture `reference` names, when `value` holds it inline.
pub(super) fn picture(value: &Value, key: Option<&str>, reference: &str) -> Option<String> {
    match value {
        Value::Array(items) => items.iter().find_map(|item| picture(item, key, reference)),
        Value::Object(record) => match inline_picture(record, key) {
            Some(data) => (address(data) == reference).then(|| data.to_owned()),
            None => record
                .iter()
                .find_map(|(child_key, child)| picture(child, Some(child_key), reference)),
        },
        _ => None,
    }
}
