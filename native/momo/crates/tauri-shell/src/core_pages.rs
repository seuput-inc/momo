//! The core's desktop page pushes (C4; PROTOCOL.md › 12a): each core's stdout reader hands its `page.push` frames
//! here in order. A push goes into its window's outbox exactly as main's `wc.send` does, and the push numbers admitted
//! per core generation are the fence a direct core reply waits on.

use crate::relock::Relock;
use crate::wire::AfterPush;
use crate::{log, page_push, runtime};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::Notify;

/// What the shell admitted of one core generation's pushes.
#[derive(Clone, Copy, Default)]
struct Admitted {
    pushed: u64,
    ended: bool,
}

#[derive(Default)]
struct Fence {
    generations: Mutex<HashMap<u64, Admitted>>,
    changed: Notify,
}

impl Fence {
    fn update(&self, generation: u64, change: impl FnOnce(&mut Admitted)) {
        let mut generations = self.generations.relock();
        change(generations.entry(generation).or_default());
        drop(generations);
        self.changed.notify_waiters();
    }

    fn admitted(&self, generation: u64, pushed: u64) {
        self.update(generation, |admitted| {
            admitted.pushed = admitted.pushed.max(pushed);
        });
    }

    fn ended(&self, generation: u64) {
        self.update(generation, |admitted| admitted.ended = true);
    }

    /// Returns once push `pushed` of `generation` is admitted or that generation's stdout ended. A generation not seen
    /// yet waits too: main can read an answer stamped with push 1 before the reader took that push, and every number
    /// the core gave out reaches its stdout or ends with it.
    async fn wait(&self, generation: u64, pushed: u64) {
        loop {
            // Register before reading: notify_waiters also wakes a Notified that has
            // been created but has yet to be polled. No lock crosses the await.
            let changed = self.changed.notified();
            let admitted = self
                .generations
                .relock()
                .get(&generation)
                .copied()
                .unwrap_or_default();
            if admitted.ended || admitted.pushed >= pushed {
                return;
            }
            changed.await;
        }
    }
}

static FENCE: LazyLock<Fence> = LazyLock::new(Fence::default);

/// One push from core `generation`'s stdout: into the live app document of `win` (dropped when it has none, as
/// `wc.send` is), then admitted. `data` is the push's one argument as JSON bytes.
pub(super) fn push(generation: u64, win: i64, channel: &str, pushed: u64, data: &[u8]) {
    match serde_json::from_slice::<Value>(data) {
        Ok(data) => {
            let id = u64::try_from(win).ok().and_then(|wc| {
                runtime()
                    .registry
                    .lock()
                    .expect("registry")
                    .app_document(wc)
            });
            if let Some(id) = id {
                page_push::detached(id, channel, &[data]);
            }
        }
        Err(error) => log::log(
            "core.page.invalid",
            json!({"generation":generation,"channel":channel,"error":error.to_string()}),
        ),
    }
    FENCE.admitted(generation, pushed);
}

/// Core `generation`'s stdout ended after its last push.
pub(super) fn ended(generation: u64) {
    FENCE.ended(generation);
}

pub(super) async fn wait(after: AfterPush) {
    if after.pushed != 0 {
        FENCE.wait(after.generation, after.pushed).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::poll_fn;
    use std::task::Poll;

    async fn held(wait: &mut std::pin::Pin<&mut impl Future<Output = ()>>) {
        poll_fn(|cx| {
            assert!(wait.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await
    }

    #[tokio::test]
    async fn an_answer_waits_for_its_push_even_before_the_generation_was_seen() {
        let fence = Fence::default();
        let mut released = std::pin::pin!(fence.wait(2, 3));
        held(&mut released).await;
        fence.admitted(2, 2);
        held(&mut released).await;
        fence.admitted(1, 9);
        held(&mut released).await;
        fence.admitted(2, 3);
        released.await;
        fence.wait(2, 1).await;
    }

    #[tokio::test]
    async fn a_generation_whose_stdout_ended_releases_every_wait_on_it() {
        let fence = Fence::default();
        fence.admitted(4, 1);
        let mut released = std::pin::pin!(fence.wait(4, 2));
        held(&mut released).await;
        fence.ended(4);
        released.await;
        fence.wait(4, 50).await;
    }
}
