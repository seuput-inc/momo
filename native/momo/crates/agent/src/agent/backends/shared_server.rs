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

use crate::relock::Relock;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::Hash;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex, Weak};
use std::time::Duration;

use tokio::sync::{Notify, mpsc, oneshot, watch};

use crate::agent::types::AgentError;

/// Default grace period a shared CLI server stays warm after its last active lease is released
/// before shutting down automatically.
pub const DEFAULT_SHARED_SERVER_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Soft queue cap per lease: when a single lease owns the server, the shared stdout reader waits
/// for space here (preserving pipe backpressure).
pub const LEASE_QUEUE_SOFT_CAP: usize = 512;

/// Hard queue cap per lease when multiple leases share one server: protects `momo-core` from
/// unbounded growth if one consumer wedges without blocking healthy sibling leases.
pub const LEASE_QUEUE_HARD_CAP: usize = 4096;

/// Strips the session's `MOMO_SESSION_LEASE` from an effective CLI environment before computing a shared server pool
/// key or spawning a shared server: each thread carries its lease in its own `momo` MCP config, never in the server's
/// OS environment.
///
/// `MOMO_SESSION_TAG` is kept. Both pools key their processes by `session_id` (one process per session, #35), so the
/// server and everything it starts (shells, MCP servers, dev servers) belong to that one tab: carrying its tag puts
/// them under the tab's process accounting, its process group tracking and its end-by-tag on close, as an omp tab's
/// processes are (control-tools › Session processes).
pub fn sanitize_shared_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    env.iter()
        .filter(|(key, _)| !crate::agent::lease::is_proof(key))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// These servers are keyed by session and start. Their shells need the restricted recovery
/// proof, never the ordinary MCP lease. Keep it out of the printable environment and keys.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct BotRestart(Option<String>);

impl std::fmt::Debug for BotRestart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BotRestart(..)")
    }
}

impl BotRestart {
    pub(super) fn from_spec(spec: &crate::agent::SessionSpec) -> Self {
        Self(if spec.hosted && spec.bot_coordinator {
            spec.env.get(crate::agent::lease::RESTART_ENV).cloned()
        } else {
            None
        })
    }

    pub(super) fn apply(&self, cmd: &mut tokio::process::Command) {
        if let Some(proof) = &self.0 {
            cmd.env(crate::agent::lease::RESTART_ENV, proof);
        }
    }
}

/// SHA-256 of the session's `MOMO_SESSION_LEASE` proof (never the raw secret), used in shared
/// server pool keys so a restarted session whose lease rotated never reuses a process whose
/// process-global `momo` MCP server still carries the revoked proof.
pub fn session_lease_fingerprint(env: &BTreeMap<String, String>) -> Option<String> {
    env.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(crate::agent::lease::ENV))
        .map(|(_, proof)| crate::sha256_hex(proof.as_bytes()))
}

/// Result of pushing a frame into a [`LeaseQueue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeasePushOutcome {
    Enqueued,
    Closed,
    Overflowed,
}

struct LeaseQueueInner<T> {
    items: VecDeque<T>,
    /// Someone reads the queue. Before that nothing makes room in it.
    read: bool,
    closed: bool,
    overflowed: bool,
}

/// Per-lease FIFO delivery queue decoupling a shared server's single stdout reader from each
/// session's parser, transcript journal, and `event_tx` channel.
pub struct LeaseQueue<T> {
    inner: StdMutex<LeaseQueueInner<T>>,
    item_ready: Notify,
    space_ready: Notify,
    soft_cap: usize,
    hard_cap: usize,
}

impl<T> LeaseQueue<T> {
    pub fn new() -> Arc<Self> {
        Self::with_caps(LEASE_QUEUE_SOFT_CAP, LEASE_QUEUE_HARD_CAP)
    }

    pub fn with_caps(soft_cap: usize, hard_cap: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: StdMutex::new(LeaseQueueInner {
                items: VecDeque::new(),
                read: false,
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
    ///   `soft_cap` (natural pipe backpressure), once the queue has a reader. A session reads it only after
    ///   its server answered `initialize`: waiting for room before that would keep the answer unread.
    /// - When `sole_lease` is `false`, never blocks the shared stdout reader: enqueues up to
    ///   `hard_cap` for streaming notifications, and always enqueues `is_control` items so
    ///   lifecycle/approval/exit signals are never lost.
    pub async fn push(&self, item: T, is_control: bool, sole_lease: bool) -> LeasePushOutcome {
        if sole_lease && !is_control && self.inner.relock().read {
            loop {
                let notified = {
                    let mut guard = self.inner.relock();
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

        let mut guard = self.inner.relock();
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
    pub fn push_control_now(&self, item: T) -> bool {
        let mut guard = self.inner.relock();
        if guard.closed {
            return false;
        }
        guard.items.push_back(item);
        drop(guard);
        self.item_ready.notify_one();
        true
    }

    /// Receives the next queued item, or `None` once the queue is closed and drained.
    pub async fn recv(&self) -> Option<T> {
        loop {
            let notified = {
                let mut guard = self.inner.relock();
                guard.read = true;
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
    pub fn take_overflowed(&self) -> bool {
        let mut guard = self.inner.relock();
        std::mem::take(&mut guard.overflowed)
    }

    /// Marks the queue closed (clearing unconsumed streaming items when `drop_pending` is true)
    /// and wakes both reader and consumer tasks.
    pub fn close(&self, drop_pending: bool) {
        let mut guard = self.inner.relock();
        guard.closed = true;
        if drop_pending {
            guard.items.clear();
        }
        drop(guard);
        self.item_ready.notify_waiters();
        self.space_ready.notify_waiters();
    }
}

/// How long to wait for a server told to stop. Its supervisor ends the process tree in under 3 s.
const EXIT_WAIT: Duration = Duration::from_secs(5);

type DrainHook = Box<dyn Fn(&str, &mut Vec<watch::Receiver<bool>>) -> bool + Send + Sync>;
type ProfileEvictHook =
    Box<dyn Fn(&Path) -> Option<Vec<tokio::sync::watch::Receiver<bool>>> + Send + Sync>;

static ACCOUNT_REVISIONS: LazyLock<StdMutex<HashMap<String, u64>>> =
    LazyLock::new(Default::default);
static DRAIN_HOOKS: LazyLock<StdMutex<Vec<DrainHook>>> = LazyLock::new(Default::default);
static PROFILE_EVICT_HOOKS: LazyLock<StdMutex<Vec<ProfileEvictHook>>> =
    LazyLock::new(Default::default);

/// Current credential/config revision for `account_id` (0 before any mutation in this process).
pub fn account_revision(account_id: Option<&str>) -> u64 {
    let Some(id) = account_id else {
        return 0;
    };
    ACCOUNT_REVISIONS.relock().get(id).copied().unwrap_or(0)
}

/// Registers a pool drain callback invoked whenever an account's credentials or configuration
/// change. Returning `false` unregisters the hook (when its owning pool has been dropped).
fn register_drain_hook(
    hook: impl Fn(&str, &mut Vec<watch::Receiver<bool>>) -> bool + Send + Sync + 'static,
) {
    let mut hooks = DRAIN_HOOKS.relock();
    hooks.push(Box::new(hook));
}

/// Registers an idle-server profile-eviction callback invoked before re-signing in to an isolated
/// profile directory (`antigravity::with_inactive_profile`). Returning `None` unregisters it;
/// `Some(waiters)` returns exit watches for any idle servers that were immediately shut down.
pub fn register_profile_evict_hook(
    hook: impl Fn(&Path) -> Option<Vec<tokio::sync::watch::Receiver<bool>>> + Send + Sync + 'static,
) {
    let mut hooks = PROFILE_EVICT_HOOKS.relock();
    hooks.push(Box::new(hook));
}

/// Bumps `account_id`'s credential/config revision and drains every pooled shared server bound to
/// that account across all live adapters. Active leases finish cleanly; idle servers shut down
/// immediately. Removal waits on the exit watches before deleting a server's working directory.
pub fn notify_account_changed(account_id: &str) -> Vec<watch::Receiver<bool>> {
    {
        let mut revs = ACCOUNT_REVISIONS.relock();
        let next = revs.entry(account_id.to_owned()).or_insert(0);
        *next = next.saturating_add(1);
    }
    let mut hooks = DRAIN_HOOKS.relock();
    let mut exits = Vec::new();
    hooks.retain(|hook| hook(account_id, &mut exits));
    exits
}

/// Evicts any idle (0-lease) pooled ACP servers holding an ephemeral auth token under `profile_dir`
/// and awaits their shutdown so re-authentication is never blocked by a warm idle server.
pub async fn evict_idle_for_profile_dir(profile_dir: &Path) {
    let waiters: Vec<tokio::sync::watch::Receiver<bool>> = {
        let mut hooks = PROFILE_EVICT_HOOKS.relock();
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
        let _ = tokio::time::timeout(EXIT_WAIT, async {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
    }
}

/// Shared result of a pooled server's initialize handshake. Each new lease waits for the same result.
pub(super) struct ServerHandshake<T>(watch::Sender<Option<Result<T, AgentError>>>);

impl<T: Clone> ServerHandshake<T> {
    pub(super) fn new() -> Self {
        Self(watch::Sender::new(None))
    }

    pub(super) fn pending(&self) -> bool {
        self.0.borrow().is_none()
    }

    pub(super) fn finish(&self, result: Result<T, AgentError>) {
        let _ = self.0.send_replace(Some(result));
    }

    pub(super) fn fail_if_pending(&self, error: &AgentError) {
        self.0.send_if_modified(|state| {
            if state.is_some() {
                return false;
            }
            *state = Some(Err(error.clone()));
            true
        });
    }

    pub(super) async fn wait(&self, server_name: &str) -> Result<T, AgentError> {
        let mut rx = self.0.subscribe();
        loop {
            if let Some(result) = rx.borrow_and_update().as_ref() {
                return result.clone();
            }
            rx.changed().await.map_err(|_| AgentError::Transport {
                message: format!("{server_name} ended during initialization"),
            })?;
        }
    }
}

/// Lease accounting of one pooled shared server.
pub struct Lifecycle {
    pub(super) active_leases: usize,
    pub(super) idle_epoch: u64,
    pub(super) draining: bool,
    pub(super) dead: bool,
    pub(super) shutdown_tx: Option<oneshot::Sender<()>>,
}

impl Lifecycle {
    /// A server born with its creator's lease.
    pub(super) fn new() -> StdMutex<Self> {
        StdMutex::new(Self {
            active_leases: 1,
            idle_epoch: 0,
            draining: false,
            dead: false,
            shutdown_tx: None,
        })
    }

    fn bump(&mut self) {
        self.idle_epoch = self.idle_epoch.wrapping_add(1);
    }
}

/// Process identity, pipes and lifecycle shared by both protocol adapters.
pub struct ServerState<S: PooledServer> {
    server_id: u64,
    key: S::Key,
    pub(super) pid: StdMutex<Option<u32>>,
    next_rpc_id: AtomicU64,
    stdin_tx: StdMutex<Option<mpsc::UnboundedSender<String>>>,
    lifecycle: StdMutex<Lifecycle>,
    pub(super) handshake: ServerHandshake<S::Caps>,
    pub(super) exited_tx: watch::Sender<bool>,
    exited_rx: watch::Receiver<bool>,
}

impl<S: PooledServer> ServerState<S> {
    pub(super) fn new(key: S::Key, ids: &AtomicU64) -> Self {
        let (exited_tx, exited_rx) = watch::channel(false);
        Self {
            server_id: ids.fetch_add(1, Ordering::Relaxed),
            key,
            pid: StdMutex::new(None),
            next_rpc_id: AtomicU64::new(1),
            stdin_tx: StdMutex::new(None),
            lifecycle: Lifecycle::new(),
            handshake: ServerHandshake::new(),
            exited_tx,
            exited_rx,
        }
    }
}

/// One multiplexed CLI process a [`SharedPool`] hands out leases on (`codex app-server`, `agy acp`).
pub trait PooledServer: Send + Sync + Sized + 'static {
    type Key: Eq + Hash + Clone + Send + Sync + 'static;
    type Caps: Clone + Default + Send + Sync + 'static;
    type Event: Send + 'static;
    /// What the pool keeps for opening new servers.
    type Io: Send + Sync + 'static;
    const NAME: &'static str;

    fn state(&self) -> &ServerState<Self>;
    fn account_of(key: &Self::Key) -> Option<&str>;
    fn register_lease(&self, lease_id: u64, queue: Arc<LeaseQueue<Self::Event>>);
    fn unregister_lease(&self, lease_id: u64);

    fn key(&self) -> &Self::Key {
        &self.state().key
    }

    fn id(&self) -> u64 {
        self.state().server_id
    }

    fn pid(&self) -> Option<u32> {
        *self.state().pid.relock()
    }

    fn next_id(&self) -> u64 {
        self.state().next_rpc_id.fetch_add(1, Ordering::Relaxed)
    }

    fn lifecycle(&self) -> &StdMutex<Lifecycle> {
        &self.state().lifecycle
    }

    fn stdin(&self) -> &StdMutex<Option<mpsc::UnboundedSender<String>>> {
        &self.state().stdin_tx
    }

    fn exited(&self) -> &watch::Receiver<bool> {
        &self.state().exited_rx
    }

    fn initializing(&self) -> bool {
        self.state().handshake.pending()
    }

    fn fail_init(&self, err: AgentError) {
        self.state().handshake.finish(Err(err));
        let _ = self.state().exited_tx.send(true);
    }

    fn is_alive(&self) -> bool {
        let lc = self.lifecycle().relock();
        !lc.dead
            && self
                .stdin()
                .relock()
                .as_ref()
                .is_some_and(|tx| !tx.is_closed())
    }

    fn try_add_lease(&self) -> bool {
        let mut lc = self.lifecycle().relock();
        if lc.dead || lc.draining {
            return false;
        }
        lc.active_leases += 1;
        lc.bump();
        true
    }

    fn active_leases(&self) -> usize {
        self.lifecycle().relock().active_leases
    }

    /// Retires the server; `true` when no lease holds it, so it can stop now.
    fn mark_draining(&self) -> bool {
        let mut lc = self.lifecycle().relock();
        lc.draining = true;
        lc.bump();
        lc.active_leases == 0
    }

    fn initiate_shutdown(&self) {
        let shutdown_tx = {
            let mut lc = self.lifecycle().relock();
            lc.dead = true;
            lc.draining = true;
            lc.bump();
            lc.shutdown_tx.take()
        };
        self.stdin().relock().take();
        if let Some(tx) = shutdown_tx {
            let _ = tx.send(());
        }
    }

    /// Records that the process ended on its own.
    fn mark_exited(&self) {
        {
            let mut lc = self.lifecycle().relock();
            lc.dead = true;
            lc.draining = true;
            lc.shutdown_tx = None;
        }
        self.stdin().relock().take();
    }

    fn wait_exited(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut rx = self.exited().clone();
        async move {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        }
    }
}

/// A registered route owns one lease from checkout through the end of delivery.
/// Dropping a pending acquisition releases it just like dropping a ready lease.
pub struct ServerLease<S: PooledServer> {
    pub(super) lease_id: u64,
    pool: Weak<SharedPool<S>>,
    pub(super) server: Arc<S>,
    pub(super) caps: S::Caps,
    pub(super) queue: Arc<LeaseQueue<S::Event>>,
    released: AtomicBool,
}

impl<S: PooledServer> ServerLease<S> {
    #[cfg(any(test, feature = "test-support"))]
    pub fn server_id(&self) -> u64 {
        self.server.id()
    }

    pub fn pid(&self) -> Option<u32> {
        self.server.pid()
    }

    pub fn next_id(&self) -> u64 {
        self.server.next_id()
    }

    pub fn is_alive(&self) -> bool {
        !self.released.load(Ordering::SeqCst) && self.server.is_alive()
    }

    pub(super) fn check_active(&self) -> Result<(), AgentError> {
        if self.released.load(Ordering::SeqCst) {
            return Err(AgentError::Transport {
                message: format!("{} lease already released", S::NAME),
            });
        }
        Ok(())
    }

    pub fn queue(&self) -> Arc<LeaseQueue<S::Event>> {
        Arc::clone(&self.queue)
    }

    /// Retire the server while allowing sibling leases to finish.
    pub fn drain_server(&self) {
        if let Some(pool) = self.pool.upgrade() {
            pool.drain_server(&self.server);
        } else if self.server.mark_draining() {
            self.server.initiate_shutdown();
        }
    }

    /// Unregister this route exactly once, before returning the lease to the pool.
    pub fn release(&self) -> bool {
        if self.released.swap(true, Ordering::SeqCst) {
            return false;
        }
        self.server.unregister_lease(self.lease_id);
        if let Some(pool) = self.pool.upgrade() {
            return pool.release_server_lease(&self.server);
        }
        // The pool is gone. Only its last lease can stop this server.
        let mut lc = self.server.lifecycle().relock();
        lc.active_leases = lc.active_leases.saturating_sub(1);
        let should_shutdown = lc.active_leases == 0;
        drop(lc);
        if should_shutdown {
            self.server.initiate_shutdown();
        }
        should_shutdown
    }

    /// Only the last lease that triggered immediate shutdown waits for process reaping.
    pub async fn release_and_wait_if_shutting_down(&self) {
        if self.release() {
            self.server.wait_exited().await;
        }
    }
}

impl<S: PooledServer> Drop for ServerLease<S> {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

struct PoolState<S: PooledServer> {
    active: HashMap<S::Key, Arc<S>>,
    draining: Vec<Arc<S>>,
}

/// Process pool multiplexing shared CLI servers across sessions and workers.
pub struct SharedPool<S: PooledServer> {
    pub(super) io: S::Io,
    pub(super) idle_timeout: Duration,
    revision: AtomicU64,
    state: StdMutex<PoolState<S>>,
}

impl<S: PooledServer> SharedPool<S> {
    /// A pool that drains an account's servers whenever its credentials change.
    pub(super) fn create(io: S::Io, idle_timeout: Duration) -> Arc<Self> {
        let pool = Arc::new(Self {
            io,
            idle_timeout,
            revision: AtomicU64::new(0),
            state: StdMutex::new(PoolState {
                active: HashMap::new(),
                draining: Vec::new(),
            }),
        });
        let weak = Arc::downgrade(&pool);
        register_drain_hook(move |account_id, exits| {
            let Some(pool) = weak.upgrade() else {
                return false;
            };
            pool.drain_where(|k| S::account_of(k) == Some(account_id), exits);
            true
        });
        pool
    }

    pub fn pool_revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// Leases the live server for `key`, or places a new one from `create` (`true`: the caller opens it).
    fn checkout(&self, key: S::Key, create: impl FnOnce(S::Key) -> Arc<S>) -> (Arc<S>, bool) {
        let mut state = self.state.relock();
        if let Some(existing) = state.active.get(&key).cloned() {
            if existing.try_add_lease() {
                return (existing, false);
            }
            state.active.remove(&key);
            if existing.active_leases() > 0 {
                state.draining.push(existing);
            } else {
                existing.initiate_shutdown();
            }
        }
        let created = create(key.clone());
        state.active.insert(key, Arc::clone(&created));
        (created, true)
    }

    /// Register before launching so cancellation during the handshake always drops a lease.
    /// Only the last cancelled waiter can shut down a still-initializing server.
    pub(super) async fn acquire_lease(
        self: &Arc<Self>,
        key: S::Key,
        create: impl FnOnce(S::Key) -> Arc<S>,
        ids: &AtomicU64,
        launch: impl FnOnce(&Arc<S>) -> Result<(), AgentError>,
    ) -> Result<Arc<ServerLease<S>>, AgentError> {
        let (server, is_creator) = self.checkout(key, create);
        let lease_id = ids.fetch_add(1, Ordering::Relaxed);
        let queue = LeaseQueue::new();
        server.register_lease(lease_id, Arc::clone(&queue));
        let mut lease = ServerLease {
            lease_id,
            pool: Arc::downgrade(self),
            server,
            caps: S::Caps::default(),
            queue,
            released: AtomicBool::new(false),
        };
        if is_creator {
            launch(&lease.server)?;
        }
        match lease.server.state().handshake.wait(S::NAME).await {
            Ok(caps) => lease.caps = caps,
            Err(err) => {
                // The caller hears of the failure once the process is gone, so another try never runs beside it.
                let exited = lease.server.wait_exited();
                drop(lease);
                let _ = tokio::time::timeout(EXIT_WAIT, exited).await;
                return Err(err);
            }
        }
        Ok(Arc::new(lease))
    }

    /// Runs `initialize` on a server just opened (`opened`) and tells every lease its result, retiring the server
    /// when either fails.
    pub(super) fn launch<F>(
        self: &Arc<Self>,
        server: &Arc<S>,
        opened: Result<(), AgentError>,
        initialize: impl FnOnce(Arc<S>) -> F,
    ) -> Result<(), AgentError>
    where
        F: Future<Output = Result<S::Caps, AgentError>> + Send + 'static,
    {
        if let Err(err) = opened {
            server.fail_init(err.clone());
            self.retire(server);
            return Err(err);
        }
        let init = initialize(Arc::clone(server));
        let init_server = Arc::clone(server);
        let init_pool = Arc::downgrade(self);
        tokio::spawn(async move {
            let handshake = &init_server.state().handshake;
            match init.await {
                Ok(caps) => handshake.finish(Ok(caps)),
                Err(err) => {
                    // Out of the pool first: whoever tries again on hearing this gets a new server, not this answer.
                    if let Some(pool) = init_pool.upgrade() {
                        pool.evict_server(init_server.id());
                    }
                    handshake.fail_if_pending(&err);
                    init_server.initiate_shutdown();
                }
            }
        });
        Ok(())
    }

    fn retire(&self, server: &S) {
        self.evict_server(server.id());
        server.initiate_shutdown();
    }

    /// Gives back one lease on `server`; `true` when that made it shut down now.
    fn release_server_lease(self: &Arc<Self>, server: &Arc<S>) -> bool {
        let still_initializing = server.initializing();
        let (shut_down_now, idle_arm) = {
            let mut lc = server.lifecycle().relock();
            lc.active_leases = lc.active_leases.saturating_sub(1);
            if lc.active_leases > 0 {
                (false, None)
            } else if lc.draining || lc.dead || still_initializing || self.idle_timeout.is_zero() {
                lc.draining = true;
                lc.bump();
                (true, None)
            } else {
                lc.bump();
                (false, Some(lc.idle_epoch))
            }
        };

        if shut_down_now {
            self.retire(server);
            return true;
        }

        if let Some(expected_epoch) = idle_arm {
            let pool_weak = Arc::downgrade(self);
            let server_weak = Arc::downgrade(server);
            let delay = self.idle_timeout;
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                let Some(server) = server_weak.upgrade() else {
                    return;
                };
                let should_stop = {
                    let mut lc = server.lifecycle().relock();
                    if lc.active_leases == 0 && lc.idle_epoch == expected_epoch && !lc.dead {
                        lc.draining = true;
                        true
                    } else {
                        false
                    }
                };
                if should_stop {
                    if let Some(pool) = pool_weak.upgrade() {
                        pool.evict_server(server.id());
                    }
                    server.initiate_shutdown();
                }
            });
        }
        false
    }

    pub fn drain_server(&self, server: &Arc<S>) {
        let shut_down_now = {
            let mut state = self.state.relock();
            if state
                .active
                .get(server.key())
                .is_some_and(|s| s.id() == server.id())
            {
                state.active.remove(server.key());
            }
            let immediate = server.mark_draining();
            if !immediate && !state.draining.iter().any(|s| s.id() == server.id()) {
                state.draining.push(Arc::clone(server));
            }
            immediate
        };
        if shut_down_now {
            self.retire(server);
        }
    }

    /// Retires every active server whose key matches; idle ones shut down at once.
    fn drain_where(
        &self,
        matches: impl Fn(&S::Key) -> bool,
        exits: &mut Vec<watch::Receiver<bool>>,
    ) {
        let to_shutdown: Vec<Arc<S>> = {
            let mut state = self.state.relock();
            exits.extend(
                state
                    .draining
                    .iter()
                    .filter(|server| matches(server.key()))
                    .map(|server| server.exited().clone()),
            );
            let matching: Vec<S::Key> = state
                .active
                .keys()
                .filter(|k| matches(k))
                .cloned()
                .collect();
            let mut immediate = Vec::new();
            for key in matching {
                if let Some(server) = state.active.remove(&key) {
                    exits.push(server.exited().clone());
                    if server.mark_draining() {
                        immediate.push(server);
                    } else {
                        state.draining.push(server);
                    }
                }
            }
            immediate
        };
        for server in to_shutdown {
            server.initiate_shutdown();
        }
    }

    /// Marks every active server bound to `account_id` as draining; idle ones shut down at once.
    pub fn drain_account(&self, account_id: &str) {
        self.drain_where(|k| S::account_of(k) == Some(account_id), &mut Vec::new());
    }

    /// Shuts down at once the idle (0-lease) servers whose key matches and returns their exit watches.
    pub(super) fn evict_idle_where(
        &self,
        matches: impl Fn(&S::Key) -> bool,
    ) -> Vec<watch::Receiver<bool>> {
        let to_shutdown: Vec<Arc<S>> = {
            let mut state = self.state.relock();
            let idle: Vec<S::Key> = state
                .active
                .iter()
                .filter(|(k, s)| matches(k) && s.active_leases() == 0)
                .map(|(k, _)| k.clone())
                .collect();
            idle.iter()
                .filter_map(|key| state.active.remove(key))
                .inspect(|server| {
                    let _ = server.mark_draining();
                })
                .collect()
        };
        to_shutdown
            .into_iter()
            .map(|server| {
                let exited = server.exited().clone();
                server.initiate_shutdown();
                exited
            })
            .collect()
    }

    /// Bumps the pool's revision and drains all active servers (idle ones shut down at once;
    /// active leases finish cleanly).
    pub fn bump_revision_and_drain_all(&self) -> u64 {
        let next = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        self.drain_where(|_| true, &mut Vec::new());
        next
    }

    pub(super) fn evict_server(&self, server_id: u64) {
        let mut state = self.state.relock();
        state.active.retain(|_, s| s.id() != server_id);
        state.draining.retain(|s| s.id() != server_id);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn stats(&self) -> (usize, usize) {
        let state = self.state.relock();
        (state.active.len(), state.draining.len())
    }
}

impl<S: PooledServer> Drop for SharedPool<S> {
    fn drop(&mut self) {
        let servers: Vec<Arc<S>> = {
            let mut state = self.state.relock();
            let mut all: Vec<_> = state.active.drain().map(|(_, s)| s).collect();
            all.append(&mut state.draining);
            all
        };
        for server in servers {
            server.initiate_shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_restart_self_is_private_to_the_hosted_bot_server() {
        use crate::agent::lease::RESTART_ENV;
        let mut spec = crate::agent::SessionSpec::new("bot", ".");
        spec.env
            .insert(RESTART_ENV.into(), "fixture-restart".into());
        assert!(sanitize_shared_env(&spec.env).is_empty());
        assert!(BotRestart::from_spec(&spec).0.is_none());
        spec.hosted = true;
        spec.bot_coordinator = true;
        let restart = BotRestart::from_spec(&spec);
        assert!(!format!("{restart:?}").contains("fixture-restart"));
        let mut cmd = tokio::process::Command::new("fixture-server");
        restart.apply(&mut cmd);
        assert!(
            cmd.as_std()
                .get_envs()
                .any(|(key, value)| key == RESTART_ENV
                    && value.is_some_and(|value| value == "fixture-restart"))
        );
    }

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
        // Nobody reads yet: a push past soft_cap does not wait, and hard_cap still bounds the queue.
        tokio::time::timeout(Duration::from_secs(10), async {
            for item in 0..4 {
                assert_eq!(q.push(item, false, true).await, LeasePushOutcome::Enqueued);
            }
        })
        .await
        .expect("a queue nobody reads makes no push wait");
        assert_eq!(q.push(4, false, true).await, LeasePushOutcome::Overflowed);
        assert!(q.take_overflowed());
        for item in 0..4 {
            assert_eq!(q.recv().await, Some(item));
        }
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
