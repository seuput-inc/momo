//! Pictures referenced in a reply. One cache for all windows, keyed by the host, its
//! workspace and the path. A concurrent mount waits for the same host request.
use super::Peer;
use momo_base::relock::Relock;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::oneshot;

const LIMIT: usize = 64 * 1024 * 1024;
static IMAGES: LazyLock<Mutex<Images>> = LazyLock::new(Mutex::default);

type Key = (String, String, String);

#[derive(Default)]
struct Images {
    // Oldest first. Reinsert a hit at the back once the host confirms it.
    kept: VecDeque<(Key, Arc<Value>, usize)>,
    chars: usize,
    reading: HashMap<Key, Vec<oneshot::Sender<Arc<Value>>>>,
}

impl Images {
    fn remember(&mut self, key: &Key, result: Arc<Value>, limit: usize) {
        if let Some(index) = self.kept.iter().position(|(k, _, _)| k == key) {
            self.chars -= self.kept.remove(index).unwrap().2;
        }
        let Some(data) = result["dataUrl"].as_str() else {
            return;
        };
        let chars = data.len(); // data URLs contain only ASCII
        if result["ok"] != true || !result["mtimeMs"].is_number() || chars > limit {
            return;
        }
        self.chars += chars;
        self.kept.push_back((key.clone(), result, chars));
        while self.chars > limit {
            self.chars -= self.kept.pop_front().unwrap().2;
        }
    }
}

/// Dropping the requesting page must not leave an in-flight entry behind forever.
struct Reading<'a> {
    images: &'a Mutex<Images>,
    key: &'a Key,
    answer: Option<Arc<Value>>,
}
impl Drop for Reading<'_> {
    fn drop(&mut self) {
        let readers = self
            .images
            .relock()
            .reading
            .remove(self.key)
            .unwrap_or_default();
        if let Some(result) = &self.answer {
            for sender in readers {
                let _ = sender.send(Arc::clone(result));
            }
        }
    }
}

async fn cached<F: Future<Output = Value>>(
    images: &Mutex<Images>,
    limit: usize,
    key: Key,
    fetch: impl FnOnce(Option<Value>) -> F,
) -> Arc<Value> {
    let (held, waiting) = {
        let mut cache = images.relock();
        if let Some(readers) = cache.reading.get_mut(&key) {
            let (tx, rx) = oneshot::channel();
            readers.push(tx);
            (None, Some(rx))
        } else {
            cache.reading.insert(key.clone(), vec![]);
            let held = cache
                .kept
                .iter()
                .find(|(k, _, _)| k == &key)
                .map(|(_, v, _)| Arc::clone(v));
            (held, None)
        }
    };
    if let Some(wait) = waiting {
        return wait.await.unwrap_or_else(|_| {
            Arc::new(json!({
                "ok":false,"dataUrl":null,"mime":null,"size":0,"error":"The request was cancelled"
            }))
        });
    }
    let mut reading = Reading {
        images,
        key: &key,
        answer: None,
    };
    let known = held
        .as_ref()
        .map(|v| json!({"size":v["size"],"mtimeMs":v["mtimeMs"]}));
    let reply = fetch(known).await;
    let result = match held {
        Some(previous) if reply["ok"] == true && reply["unchanged"] == true => previous,
        _ => Arc::new(reply),
    };
    images.relock().remember(&key, Arc::clone(&result), limit);
    reading.answer = Some(Arc::clone(&result));
    result
}

pub(super) async fn read(peer: &Peer<'_>, mut request: Value, mut failure: Value) -> Value {
    let key = (
        peer.device.into(),
        peer.cwd.clone(),
        request["path"].as_str().unwrap_or_default().into(),
    );
    let image = cached(&IMAGES, LIMIT, key, |known| async move {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> Key {
        ("device".into(), "/cwd".into(), name.into())
    }

    fn picture(mtime: u64) -> Value {
        json!({"ok":true,"dataUrl":"data:image/png;base64,AAAA","size":4,"mtimeMs":mtime})
    }

    #[tokio::test]
    async fn a_hit_refreshes_recency_and_a_changed_file_replaces_its_bytes() {
        let cache = Mutex::default();
        let read = |name, mtime, expected| {
            cached(&cache, 60, key(name), move |known| async move {
                assert_eq!(known, expected);
                if known.is_some_and(|v| v["mtimeMs"] == mtime) {
                    json!({"ok":true,"unchanged":true,"dataUrl":null})
                } else {
                    picture(mtime)
                }
            })
        };
        let known = |mtime: u64| Some(json!({"size":4,"mtimeMs":mtime}));
        read("a", 1, None).await;
        read("b", 1, None).await;
        assert_eq!(*read("a", 1, known(1)).await, picture(1));
        read("c", 1, None).await;
        assert_eq!(*read("a", 2, known(1)).await, picture(2));
        read("a", 2, known(2)).await;
        read("b", 1, None).await;
    }

    #[tokio::test]
    async fn concurrent_readers_share_one_request_and_old_hosts_and_errors_keep_nothing() {
        let cache = Mutex::default();
        let (tx, rx) = oneshot::channel();
        let mut first = std::pin::pin!(cached(&cache, LIMIT, key("a"), |_| async {
            rx.await.unwrap()
        }));
        let mut next = std::pin::pin!(cached(&cache, LIMIT, key("a"), |_| async {
            panic!("duplicate request")
        }));
        assert!(futures_util::poll!(first.as_mut()).is_pending());
        assert!(futures_util::poll!(next.as_mut()).is_pending());
        tx.send(picture(42)).unwrap();
        assert!(Arc::ptr_eq(&first.await, &next.await));

        for v in [json!({"ok":false}), json!({"ok":true,"dataUrl":"old host"})] {
            cached(&cache, LIMIT, key("a"), |_| async { v }).await;
            assert!(cache.relock().kept.is_empty());
        }
        assert!(cache.relock().reading.is_empty());
    }
}
