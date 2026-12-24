//! Pictures referenced in a reply, read from a paired host and kept for every window (`cache.rs`).
use super::Peer;
use super::cache::Kept;
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock};

const LIMIT: usize = 64 * 1024 * 1024;
static IMAGES: LazyLock<Kept> = LazyLock::new(|| Kept::new(LIMIT, weigh, cancelled));

/// A picture's `data:` URL; an older host's answer without an mtime is not kept.
fn weigh(result: &Value) -> Option<usize> {
    let data = result["dataUrl"].as_str()?;
    // data URLs contain only ASCII
    (result["ok"] == true && result["mtimeMs"].is_number()).then_some(data.len())
}

fn cancelled() -> Value {
    json!({"ok":false,"dataUrl":null,"mime":null,"size":0,"error":"The request was cancelled"})
}

pub(super) async fn read(peer: &Peer<'_>, mut request: Value, mut failure: Value) -> Value {
    // The small copy a reply shows and the picture itself are two answers about one path.
    let kind = if request["shown"] == true {
        "shown\0"
    } else {
        ""
    };
    let key = (
        peer.device.into(),
        peer.cwd.clone(),
        format!("{kind}{}", request["path"].as_str().unwrap_or_default()),
    );
    let image = IMAGES
        .get(key, |known| async move {
            if let Some(known) = known {
                request["known"] = known;
            }
            peer.call(crate::fs::workspace::READ_IMAGE, request, None)
                .await
                .unwrap_or_else(|error| {
                    failure
                        .as_object_mut()
                        .unwrap()
                        .extend(error.as_object().unwrap().clone());
                    failure
                })
        })
        .await;
    Arc::unwrap_or_clone(image)
}
