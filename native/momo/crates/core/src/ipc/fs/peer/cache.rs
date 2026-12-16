//! Answers a paired host gave about a file, kept for every window: one cache per kind of answer (a reply's picture,
//! an attachment card), keyed by the host, its workspace and the path. A concurrent mount waits for the same host
//! request, and a kept answer is asked for again with its `{size, mtimeMs}` as `known`, so an unchanged file comes
//! back `unchanged` with no bytes.
use momo_base::relock::Relock;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

pub(super) type Key = (String, String, String);

/// What one kind of answer costs to keep: `None` for one that is not kept (a failure, an older host's).
pub(super) type Weigh = fn(&Value) -> Option<usize>;

pub(super) struct Kept {
    entries: Mutex<Entries>,
    /// The most the kept answers may weigh together.
    limit: usize,
    weigh: Weigh,
    /// The answer of a reader whose shared request was dropped.
    cancelled: fn() -> Value,
}

#[derive(Default)]
struct Entries {
    // Oldest first. Reinsert a hit at the back once the host confirms it.
    kept: VecDeque<(Key, Arc<Value>, usize)>,
    weight: usize,
    reading: HashMap<Key, Vec<oneshot::Sender<Arc<Value>>>>,
}

impl Entries {
    fn remember(&mut self, key: &Key, result: Arc<Value>, limit: usize, weigh: Weigh) {
        if let Some(index) = self.kept.iter().position(|(k, _, _)| k == key) {
            self.weight -= self.kept.remove(index).unwrap().2;
        }
        let Some(weight) = weigh(&result).filter(|weight| *weight <= limit) else {
            return;
        };
        self.weight += weight;
        self.kept.push_back((key.clone(), result, weight));
        while self.weight > limit {
            self.weight -= self.kept.pop_front().unwrap().2;
        }
    }
}

/// Dropping the requesting page must not leave an in-flight entry behind forever.
struct Reading<'a> {
    entries: &'a Mutex<Entries>,
    key: &'a Key,
    answer: Option<Arc<Value>>,
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        let readers = self
            .entries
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

impl Kept {
    pub(super) fn new(limit: usize, weigh: Weigh, cancelled: fn() -> Value) -> Self {
        Self {
            entries: Mutex::default(),
            limit,
            weigh,
            cancelled,
        }
    }

    /// The answer for `key`: the request under way, or `fetch` with the kept answer's validator.
    pub(super) async fn get<F: Future<Output = Value>>(
        &self,
        key: Key,
        fetch: impl FnOnce(Option<Value>) -> F,
    ) -> Arc<Value> {
        let (held, waiting) = {
            let mut cache = self.entries.relock();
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
            return wait.await.unwrap_or_else(|_| Arc::new((self.cancelled)()));
        }
        let mut reading = Reading {
            entries: &self.entries,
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
        self.entries
            .relock()
            .remember(&key, Arc::clone(&result), self.limit, self.weigh);
        reading.answer = Some(Arc::clone(&result));
        result
    }

    #[cfg(test)]
    fn is_idle_and_empty(&self) -> bool {
        let entries = self.entries.relock();
        entries.kept.is_empty() && entries.reading.is_empty()
    }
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

    fn weigh(result: &Value) -> Option<usize> {
        let data = result["dataUrl"].as_str()?;
        (result["ok"] == true && result["mtimeMs"].is_number()).then_some(data.len())
    }

    fn cancelled() -> Value {
        json!({"ok":false,"error":"The request was cancelled"})
    }

    #[tokio::test]
    async fn a_hit_refreshes_recency_and_a_changed_file_replaces_its_bytes() {
        let cache = Kept::new(60, weigh, cancelled);
        let read = |name, mtime, expected| {
            cache.get(key(name), move |known| async move {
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
        let cache = Kept::new(64 * 1024 * 1024, weigh, cancelled);
        let (tx, rx) = oneshot::channel();
        let mut first = std::pin::pin!(cache.get(key("a"), |_| async { rx.await.unwrap() }));
        let mut next =
            std::pin::pin!(cache.get(key("a"), |_| async { panic!("duplicate request") }));
        assert!(futures_util::poll!(first.as_mut()).is_pending());
        assert!(futures_util::poll!(next.as_mut()).is_pending());
        tx.send(picture(42)).unwrap();
        assert!(Arc::ptr_eq(&first.await, &next.await));

        for v in [json!({"ok":false}), json!({"ok":true,"dataUrl":"old host"})] {
            cache.get(key("a"), |_| async { v }).await;
            assert!(cache.is_idle_and_empty());
        }
    }

    #[tokio::test]
    async fn a_reader_whose_shared_request_is_dropped_gets_the_cancelled_answer() {
        let cache = Kept::new(60, weigh, cancelled);
        let mut first = Box::pin(cache.get(key("a"), |_| std::future::pending()));
        let mut next = Box::pin(cache.get(key("a"), |_| async { panic!("duplicate") }));
        assert!(futures_util::poll!(first.as_mut()).is_pending());
        assert!(futures_util::poll!(next.as_mut()).is_pending());
        drop(first);
        assert_eq!(*next.await, cancelled());
        assert!(cache.is_idle_and_empty());
    }
}
