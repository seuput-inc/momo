//! Shared primitives for multiplexed CLI server pools (`CodexSharedServer`, `AcpSharedServerPool`).
//!
//! Provides:
//! - Default idle auto-shutdown timeout ([`DEFAULT_SHARED_SERVER_IDLE_TIMEOUT`], 60 s, injectable in tests).
//! - Environment sanitization ([`sanitize_shared_env`]) stripping session leases; the per-session server keeps its
//!   tab's process tag so its tree ends with that tab.
//! - Per-lease bounded delivery queues ([`LeaseQueue`]) that apply natural pipe backpressure when a
//!   single lease is active, while preventing a stalled consumer from head-of-line blocking sibling
//!   leases when multiple sessions share one server.
//! - Lightweight account credential/config revision tracking and pool drain hooks so account updates,
//!   re-authentication, or removals drain matching shared servers cleanly without interrupting in-flight
//!   sessions.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::Duration;

use tokio::sync::Notify;

/// Default grace period a shared CLI server stays warm after its last active lease is released
/// before shutting down automatically.
pub const DEFAULT_SHARED_SERVER_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Soft queue cap per lease: when a single lease owns the server, the shared stdout reader waits
/// for space here (preserving pipe backpressure).
pub(crate) const LEASE_QUEUE_SOFT_CAP: usize = 512;

/// Hard queue cap per lease when multiple leases share one server: protects `momo-core` from
/// unbounded growth if one consumer wedges without blocking healthy sibling leases.
pub(crate) const LEASE_QUEUE_HARD_CAP: usize = 4096;

/// Strips the session's `MOMO_SESSION_LEASE` from an effective CLI environment before computing a shared server pool
/// key or spawning a shared server: each thread carries its lease in its own `momo` MCP config, never in the server's
/// OS environment.
///
/// `MOMO_SESSION_TAG` is kept. Both pools key their processes by `session_id` (one process per session, #35), so the
/// server and everything it starts (shells, MCP servers, dev servers) belong to that one tab: carrying its tag puts
/// them under the tab's process accounting, its process group tracking and its end-by-tag on close, as an omp tab's
/// processes are (control-tools › Session processes).
pub(crate) fn sanitize_shared_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    env.iter()
        .filter(|(key, _)| !key.eq_ignore_ascii_case(crate::control::session::ENV))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// SHA-256 of the session's `MOMO_SESSION_LEASE` proof (never the raw secret), used in shared
/// server pool keys so a restarted session whose lease rotated never reuses a process whose
/// process-global `momo` MCP server still carries the revoked proof.
pub(crate) fn session_lease_fingerprint(env: &BTreeMap<String, String>) -> Option<String> {
    env.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(crate::control::session::ENV))
        .map(|(_, proof)| crate::sha256_hex(proof.as_bytes()))
}

/// Result of pushing a frame into a [`LeaseQueue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeasePushOutcome {
    Enqueued,
    Closed,
    Overflowed,
}

struct LeaseQueueInner<T> {
    items: VecDeque<T>,
    closed: bool,
    overflowed: bool,
}

/// Per-lease FIFO delivery queue decoupling a shared server's single stdout reader from each
/// session's parser, transcript journal, and `event_tx` channel.
pub(crate) struct LeaseQueue<T> {
    inner: StdMutex<LeaseQueueInner<T>>,
    item_ready: Notify,
    space_ready: Notify,
    soft_cap: usize,
    hard_cap: usize,
}

impl<T> LeaseQueue<T> {
    pub(crate) fn new() -> Arc<Self> {
        Self::with_caps(LEASE_QUEUE_SOFT_CAP, LEASE_QUEUE_HARD_CAP)
    }

    pub(crate) fn with_caps(soft_cap: usize, hard_cap: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: StdMutex::new(LeaseQueueInner {
                items: VecDeque::new(),
                closed: false,
                overflowed: false,
            }),
            item_ready: Notify::new(),
            space_ready: Notify::new(),
            soft_cap: soft_cap.max(1),
            hard_cap: hard_cap.max(soft_cap.max(1)),
        })
    }

    /// Pushes `item` into this lease's queue.
    ///
    /// - When `sole_lease` is `true` and `!is_control`, waits for queue depth to fall below
    ///   `soft_cap` (natural pipe backpressure).
    /// - When `sole_lease` is `false`, never blocks the shared stdout reader: enqueues up to
    ///   `hard_cap` for streaming notifications, and always enqueues `is_control` items so
    ///   lifecycle/approval/exit signals are never lost.
    pub(crate) async fn push(
        &self,
        item: T,
        is_control: bool,
        sole_lease: bool,
    ) -> LeasePushOutcome {
        if sole_lease && !is_control {
            loop {
                let notified = {
                    let mut guard = self
                        .inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if guard.closed {
                        return LeasePushOutcome::Closed;
                    }
                    if guard.items.len() < self.soft_cap {
                        guard.items.push_back(item);
                        drop(guard);
                        self.item_ready.notify_one();
                        return LeasePushOutcome::Enqueued;
                    }
                    self.space_ready.notified()
                };
                notified.await;
            }
        }

        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.closed {
            return LeasePushOutcome::Closed;
        }
        if !is_control && guard.items.len() >= self.hard_cap {
            guard.overflowed = true;
            drop(guard);
            self.item_ready.notify_one();
            return LeasePushOutcome::Overflowed;
        }
        guard.items.push_back(item);
        drop(guard);
        self.item_ready.notify_one();
        LeasePushOutcome::Enqueued
    }

    /// Non-blocking control push (used when closing or broadcasting server exit).
    pub(crate) fn push_control_now(&self, item: T) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.closed {
            return false;
        }
        guard.items.push_back(item);
        drop(guard);
        self.item_ready.notify_one();
        true
    }

    /// Receives the next queued item, or `None` once the queue is closed and drained.
    pub(crate) async fn recv(&self) -> Option<T> {
        loop {
            let notified = {
                let mut guard = self
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(item) = guard.items.pop_front() {
                    let woke_space = guard.items.len() < self.soft_cap;
                    drop(guard);
                    if woke_space {
                        self.space_ready.notify_waiters();
                    }
                    return Some(item);
                }
                if guard.closed {
                    return None;
                }
                self.item_ready.notified()
            };
            notified.await;
        }
    }

    /// Returns whether this queue ever hit `hard_cap` while sharing a server with sibling leases.
    pub(crate) fn take_overflowed(&self) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut guard.overflowed)
    }

    /// Marks the queue closed (clearing unconsumed streaming items when `drop_pending` is true)
    /// and wakes both reader and consumer tasks.
    pub(crate) fn close(&self, drop_pending: bool) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.closed = true;
        if drop_pending {
            guard.items.clear();
        }
        drop(guard);
        self.item_ready.notify_waiters();
        self.space_ready.notify_waiters();
    }
}

type DrainHook = Box<dyn Fn(&str) -> bool + Send + Sync>;
type ProfileEvictHook =
    Box<dyn Fn(&Path) -> Option<Vec<tokio::sync::watch::Receiver<bool>>> + Send + Sync>;

static ACCOUNT_REVISIONS: LazyLock<StdMutex<HashMap<String, u64>>> =
    LazyLock::new(Default::default);
static DRAIN_HOOKS: LazyLock<StdMutex<Vec<DrainHook>>> = LazyLock::new(Default::default);
static PROFILE_EVICT_HOOKS: LazyLock<StdMutex<Vec<ProfileEvictHook>>> =
    LazyLock::new(Default::default);

/// Current credential/config revision for `account_id` (0 before any mutation in this process).
pub(crate) fn account_revision(account_id: Option<&str>) -> u64 {
    let Some(id) = account_id else {
        return 0;
    };
    ACCOUNT_REVISIONS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(id)
        .copied()
        .unwrap_or(0)
}

/// Registers a pool drain callback invoked whenever an account's credentials or configuration
/// change. Returning `false` unregisters the hook (when its owning pool has been dropped).
pub(crate) fn register_drain_hook(hook: impl Fn(&str) -> bool + Send + Sync + 'static) {
    let mut hooks = DRAIN_HOOKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    hooks.push(Box::new(hook));
}

/// Registers an idle-server profile-eviction callback invoked before re-signing in to an isolated
/// profile directory (`antigravity::with_inactive_profile`). Returning `None` unregisters it;
/// `Some(waiters)` returns exit watches for any idle servers that were immediately shut down.
pub(crate) fn register_profile_evict_hook(
    hook: impl Fn(&Path) -> Option<Vec<tokio::sync::watch::Receiver<bool>>> + Send + Sync + 'static,
) {
    let mut hooks = PROFILE_EVICT_HOOKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    hooks.push(Box::new(hook));
}

/// Bumps `account_id`'s credential/config revision and drains every pooled shared server bound to
/// that account across all live adapters. Active leases finish cleanly; idle servers shut down
/// immediately.
pub(crate) fn notify_account_changed(account_id: &str) {
    {
        let mut revs = ACCOUNT_REVISIONS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let next = revs.entry(account_id.to_owned()).or_insert(0);
        *next = next.saturating_add(1);
    }
    let mut hooks = DRAIN_HOOKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    hooks.retain(|hook| hook(account_id));
}

/// Evicts any idle (0-lease) pooled ACP servers holding an ephemeral auth token under `profile_dir`
/// and awaits their shutdown so re-authentication is never blocked by a warm idle server.
pub(crate) async fn evict_idle_for_profile_dir(profile_dir: &Path) {
    let waiters: Vec<tokio::sync::watch::Receiver<bool>> = {
        let mut hooks = PROFILE_EVICT_HOOKS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut out = Vec::new();
        hooks.retain(|hook| match hook(profile_dir) {
            Some(mut list) => {
                out.append(&mut list);
                true
            }
            None => false,
        });
        out
    };
    for mut rx in waiters {
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_shared_env_strips_the_lease_case_insensitively_and_keeps_the_tabs_tag() {
        let env = BTreeMap::from([
            ("MOMO_SESSION_TAG".into(), "tab-a-tag".into()),
            ("momo_session_lease".into(), "secret-lease-a".into()),
            ("CODEX_HOME".into(), "/tmp/codex-home".into()),
            ("ANTIGRAVITY_GEMINI_DIR".into(), "/tmp/agy-home".into()),
            ("MOMO_CONTROL_DIR".into(), "/tmp/control".into()),
        ]);
        let sanitized = sanitize_shared_env(&env);
        assert_eq!(
            sanitized.get("MOMO_SESSION_TAG").map(String::as_str),
            Some("tab-a-tag")
        );
        assert!(!sanitized.contains_key("momo_session_lease"));
        assert_eq!(
            sanitized.get("CODEX_HOME").map(String::as_str),
            Some("/tmp/codex-home")
        );
        assert_eq!(
            sanitized.get("ANTIGRAVITY_GEMINI_DIR").map(String::as_str),
            Some("/tmp/agy-home")
        );
        assert_eq!(
            sanitized.get("MOMO_CONTROL_DIR").map(String::as_str),
            Some("/tmp/control")
        );
    }

    #[tokio::test]
    async fn lease_queue_backpressure_blocks_sole_lease_but_never_blocks_sibling_leases() {
        let q = LeaseQueue::<u32>::with_caps(2, 4);
        assert_eq!(q.push(1, false, true).await, LeasePushOutcome::Enqueued);
        assert_eq!(q.push(2, false, true).await, LeasePushOutcome::Enqueued);

        // Sole lease at soft_cap: push waits until consumer reads (natural pipe backpressure).
        let q_push = Arc::clone(&q);
        let blocked = tokio::spawn(async move { q_push.push(3, false, true).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !blocked.is_finished(),
            "sole lease push must wait at soft_cap"
        );
        assert_eq!(q.recv().await, Some(1));
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), blocked)
                .await
                .unwrap()
                .unwrap(),
            LeasePushOutcome::Enqueued
        );

        // Multi-lease mode: never blocks reader past soft_cap, flags overflow past hard_cap for
        // streaming items, and still accepts control frames unconditionally.
        assert_eq!(q.push(4, false, false).await, LeasePushOutcome::Enqueued);
        assert_eq!(q.push(5, false, false).await, LeasePushOutcome::Enqueued);
        assert_eq!(q.push(6, false, false).await, LeasePushOutcome::Overflowed);
        assert!(q.take_overflowed());
        assert_eq!(q.push(99, true, false).await, LeasePushOutcome::Enqueued);

        q.close(false);
        let mut drained = Vec::new();
        while let Some(v) = q.recv().await {
            drained.push(v);
        }
        assert_eq!(drained, vec![2, 3, 4, 5, 99]);
    }
}
