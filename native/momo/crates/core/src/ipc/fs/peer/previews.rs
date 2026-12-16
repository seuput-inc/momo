//! Attachment cards of a paired host's files (`fs:file-preview`), kept for every window (`cache.rs`) and asked for
//! again with their `{size, mtimeMs}`, so a card shown again costs the host a stat.
use super::Peer;
use super::cache::Kept;
use crate::fs::workspace::FILE_PREVIEW;
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock};

const LIMIT: usize = 16 * 1024 * 1024;
static PREVIEWS: LazyLock<Kept> = LazyLock::new(|| Kept::new(LIMIT, weigh, cancelled));

/// A card the host read, by its size on the wire (its picture's `data:` URL is most of it).
fn weigh(result: &Value) -> Option<usize> {
    (result["ok"] == true && result["mtimeMs"].is_number() && result["unchanged"] != true)
        .then(|| result.to_string().len())
}

fn cancelled() -> Value {
    json!({"ok":false,"size":0,"mtimeMs":0,"error":"The request was cancelled"})
}

pub(super) async fn read(peer: &Peer<'_>, path: &Value) -> Value {
    let key = (
        peer.device.into(),
        peer.cwd.clone(),
        path.as_str().unwrap_or_default().into(),
    );
    let mut request = json!({"path": path});
    let card = PREVIEWS
        .get(key, |known| async move {
            if let Some(known) = known {
                request["known"] = known;
            }
            peer.call(FILE_PREVIEW, request, None)
                .await
                .unwrap_or_else(|error| {
                    let mut failure = json!({"ok":false,"size":0,"mtimeMs":0});
                    failure
                        .as_object_mut()
                        .unwrap()
                        .extend(error.as_object().unwrap().clone());
                    failure
                })
        })
        .await;
    Arc::unwrap_or_clone(card)
}
