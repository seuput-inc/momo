//! A non-OMP lane's transcript pictures as `blob:sha256:` references for a paired device, as stock's
//! (`resources/gui-bridge/image-refs.ts`). The lane keeps each picture inline in its history, so a page that leaves the
//! bytes in carries every screenshot of the newest turn whatever the page budget says: the owner's Antigravity bot chat
//! on a paired computer (15 Dec 2026) was a tail page past the 16 MiB a link frame carries, refused whole, and the chat
//! showed nothing but "Couldn't load earlier messages". A device asks `imageRefs` and reads each picture once
//! (`read_image_blob`); the host's own window keeps reading the bytes.
//!
//! The positions are the ones the device looks in (`is_image_position`, `remotebytes/blobs.rs`): a `content` image
//! block or an `images[]` entry. The address is the SHA-256 of the bytes as node decodes the base64, which the device
//! checks before it keeps or shows them.

use serde_json::{Map, Value};

pub(super) use crate::remotebytes::blobs::is_blob_ref;
use crate::remotebytes::blobs::{blob_ref_for_base64, is_image_position};

/// Stock's `BLOB_EXTERNALIZE_THRESHOLD`: shorter base64 stays inline.
const INLINE_BELOW: usize = 1024;

/// The picture's inline base64 at an image position, when it is long enough to go by reference.
fn inline_picture<'a>(record: &'a Map<String, Value>, key: Option<&str>) -> Option<&'a str> {
    let data = record.get("data")?.as_str()?;
    (is_image_position(record, key) && data.len() >= INLINE_BELOW && !is_blob_ref(data))
        .then_some(data)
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
                let reference = blob_ref_for_base64(data);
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
            Some(data) => (blob_ref_for_base64(data) == reference).then(|| data.to_owned()),
            None => record
                .iter()
                .find_map(|(child_key, child)| picture(child, Some(child_key), reference)),
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn references_only_pictures_at_or_above_the_threshold() {
        let data = "-_8=".to_owned() + &"A".repeat(1020);
        let row = json!({
            "content": [
                {"type": "image", "data": &data[..1023]},
                {"mimeType": "image/png", "data": data}
            ],
            "details": {"images": [{"mimeType": "image/png", "data": data}]},
            "other": {"type": "image", "data": data}
        });
        let expected = format!("blob:sha256:{}", crate::sha256_hex(&[0xfb, 0xff]));
        let mut minted = Vec::new();
        let page = with_refs(&row, None, &mut |r| minted.push(r.to_owned()));
        assert_eq!(minted, [expected.as_str()]);
        assert_eq!(page["content"], row["content"]);
        assert_eq!(page["other"], row["other"]);
        assert_eq!(page["details"]["images"][0]["data"], expected);
        assert_eq!(picture(&row, None, &expected), Some(data));
    }
}
