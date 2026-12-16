//! One scan of this computer's processes answers every `procs.ports` ask made while it runs. A scan reads every
//! process's environment (Windows: a handle and the process's own memory for each, 65 to 190 ms on Windows 11, median
//! 90 ms), and every open tab of every window, each paired device's view of a tab and `momo_sessions` asked for their
//! own tag: ten tabs read the whole computer ten times every 30 s and again at every tab change.
//!
//! An ask joins the scan under way for its variable, or starts one. The scan runs on its own task with a scope no ask
//! cancels, so an ask that is cancelled or dropped stops only its own wait. Nothing is kept once a scan is done: the next
//! ask scans again.
//!
//! An ask never gets a scan that began before a `procs.end` of its variable that had finished when the ask came
//! (`ended`): the Sidebar reads a tab again once `end_session_port` is done, and must not see the process it ended.

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::watch;

use crate::server::{Fault, Scope};

type Outcome<T> = Option<Result<Arc<T>, Fault>>;

/// The scans under way, by the variable they read.
pub(super) struct Shared<T> {
    state: Mutex<State<T>>,
}

struct State<T> {
    /// The last scan's number.
    last: u64,
    /// Those an ask may join.
    running: Vec<Running<T>>,
}

struct Running<T> {
    id: u64,
    key: String,
    done: watch::Receiver<Outcome<T>>,
}

impl<T: Send + Sync + 'static> Shared<T> {
    pub(super) const fn new() -> Shared<T> {
        Shared {
            state: Mutex::new(State {
                last: 0,
                running: Vec::new(),
            }),
        }
    }

    /// What the scan under way for `key` saw, or what `scan` sees when none runs that an ask may join. `scope`'s cancel
    /// ends this ask's wait only.
    pub(super) async fn get<F, S>(
        &'static self,
        key: &str,
        scope: Scope,
        scan: F,
    ) -> Result<Arc<T>, Fault>
    where
        F: FnOnce() -> S,
        S: Future<Output = Result<T, Fault>> + Send + 'static,
    {
        let mut done = self.join_or_start(key, scan);
        let waited = async move {
            // A scan whose task ended without an answer panicked.
            done.wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|outcome| outcome.clone())
                .unwrap_or_else(|| Err(Fault::internal("The process scan stopped")))
        };
        tokio::select! {
            outcome = waited => outcome,
            () = scope.on_cancel() => Err(Fault::cancelled()),
        }
    }

    /// A `procs.end` of `key` finished: a scan of it under way may have seen what it ended, so no later ask joins one.
    /// It still answers those that did.
    pub(super) fn ended(&self, key: &str) {
        self.lock().running.retain(|running| running.key != key);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn join_or_start<F, S>(&'static self, key: &str, scan: F) -> watch::Receiver<Outcome<T>>
    where
        F: FnOnce() -> S,
        S: Future<Output = Result<T, Fault>> + Send + 'static,
    {
        let mut state = self.lock();
        if let Some(running) = state.running.iter().find(|running| running.key == key) {
            return running.done.clone();
        }
        state.last += 1;
        let id = state.last;
        let (send, done) = watch::channel(None);
        state.running.push(Running {
            id,
            key: key.to_owned(),
            done: done.clone(),
        });
        drop(state);
        let finish = Finish { shared: self, id };
        let scanning = scan();
        tokio::spawn(async move {
            let outcome = scanning.await.map(Arc::new);
            // No ask joins it once it has answered; a panic drops `finish` and `send` the same way.
            drop(finish);
            send.send_replace(Some(outcome));
        });
        done
    }
}

/// Takes a scan out of those under way when its task ends, however it ends.
struct Finish<T: Send + Sync + 'static> {
    shared: &'static Shared<T>,
    id: u64,
}

impl<T: Send + Sync + 'static> Drop for Finish<T> {
    fn drop(&mut self) {
        self.shared
            .lock()
            .running
            .retain(|running| running.id != self.id);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures_util::future::join_all;
    use tokio::sync::Notify;

    use super::*;

    fn leak<T: Send + Sync + 'static>() -> &'static Shared<T> {
        Box::leak(Box::new(Shared::new()))
    }

    fn panics() -> Result<u32, Fault> {
        panic!("a scan that panics")
    }

    #[tokio::test]
    async fn asks_made_while_a_scan_runs_share_it() {
        let shared = leak::<u32>();
        let scans = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Notify::new());
        let asks = (0..10).map(|_| {
            let (scans, release) = (scans.clone(), release.clone());
            shared.get("ENV", Scope::detached(), move || async move {
                release.notified().await;
                Ok(scans.fetch_add(1, Ordering::SeqCst) as u32 + 7)
            })
        });
        let all = tokio::spawn(join_all(asks));
        while shared.lock().running.is_empty() {
            tokio::task::yield_now().await;
        }
        release.notify_one();
        let answers = all.await.unwrap();
        assert_eq!(scans.load(Ordering::SeqCst), 1);
        assert!(answers.iter().all(|answer| answer.as_deref() == Ok(&7)));
        assert!(shared.lock().running.is_empty());
        // Nothing is kept: the next ask scans again.
        let again = shared
            .get("ENV", Scope::detached(), || async { Ok(9) })
            .await;
        assert_eq!(again.as_deref(), Ok(&9));
    }

    #[tokio::test]
    async fn an_ask_after_an_end_never_gets_a_scan_begun_before_it() {
        let shared = leak::<&'static str>();
        let release = Arc::new(Notify::new());
        let early = {
            let release = release.clone();
            tokio::spawn(shared.get("ENV", Scope::detached(), move || async move {
                release.notified().await;
                Ok("before the end")
            }))
        };
        while shared.lock().running.is_empty() {
            tokio::task::yield_now().await;
        }
        // Another variable's end leaves it to join; its own does not.
        shared.ended("OTHER");
        assert_eq!(shared.lock().running.len(), 1);
        shared.ended("ENV");
        let late = shared
            .get("ENV", Scope::detached(), || async { Ok("after the end") })
            .await;
        assert_eq!(late.as_deref(), Ok(&"after the end"));
        release.notify_one();
        assert_eq!(early.await.unwrap().as_deref(), Ok(&"before the end"));
    }

    #[tokio::test]
    async fn another_variable_is_another_scan() {
        let shared = leak::<&'static str>();
        let release = Arc::new(Notify::new());
        let first = {
            let release = release.clone();
            tokio::spawn(shared.get("ONE", Scope::detached(), move || async move {
                release.notified().await;
                Ok("one")
            }))
        };
        while shared.lock().running.is_empty() {
            tokio::task::yield_now().await;
        }
        let other = shared
            .get("TWO", Scope::detached(), || async { Ok("two") })
            .await;
        assert_eq!(other.as_deref(), Ok(&"two"));
        release.notify_one();
        assert_eq!(first.await.unwrap().as_deref(), Ok(&"one"));
    }

    #[tokio::test]
    async fn a_cancelled_ask_stops_only_its_own_wait() {
        let shared = leak::<u32>();
        let release = Arc::new(Notify::new());
        let cancelled = Scope::detached();
        let leader = {
            let (release, cancelled) = (release.clone(), cancelled.clone());
            tokio::spawn(async move {
                shared
                    .get("ENV", cancelled, move || async move {
                        release.notified().await;
                        Ok(1)
                    })
                    .await
            })
        };
        while shared.lock().running.is_empty() {
            tokio::task::yield_now().await;
        }
        let joined = tokio::spawn(shared.get("ENV", Scope::detached(), || async { Ok(2) }));
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        cancelled.cancel();
        assert_eq!(leader.await.unwrap(), Err(Fault::cancelled()));
        release.notify_one();
        assert_eq!(joined.await.unwrap().as_deref(), Ok(&1));
    }

    #[tokio::test]
    async fn a_failed_scan_fails_its_asks_and_the_next_ask_scans_again() {
        let shared = leak::<u32>();
        let failed = shared
            .get("ENV", Scope::detached(), || async {
                Err(Fault::new("memory_read", "denied"))
            })
            .await;
        assert_eq!(failed, Err(Fault::new("memory_read", "denied")));
        let panicked = shared
            .get("ENV", Scope::detached(), || async { panics() })
            .await;
        assert_eq!(panicked.map_err(|fault| fault.code), Err("internal".into()));
        assert!(shared.lock().running.is_empty());
        let again = shared
            .get("ENV", Scope::detached(), || async { Ok(3) })
            .await;
        assert_eq!(again.as_deref(), Ok(&3));
    }
}
