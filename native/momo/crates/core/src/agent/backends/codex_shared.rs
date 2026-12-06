//! Shared `codex app-server` multiplexing pool (`CodexSharedServer` / `CodexSharedServerPool`).
//!
//! Multiple Codex sessions and workers sharing the same account, revision, binary, and launch
//! configuration lease a single persistent `codex app-server` JSON-RPC 2.0 process and route
//! notifications, approval requests, and `turn/start` responses by `threadId` / RPC ID.
//!
//! Lifecycle guarantees:
//! - Single-flight startup & `initialize` handshake: concurrent sessions for the same key share one
//!   process and await the same handshake.
//! - Isolated teardown: stopping, interrupting, or hibernating one session only declines its own
//!   approvals, interrupts its own thread/turn, unbinds its routes, and releases its lease without
//!   disturbing sibling sessions on the same server.
//! - Idle auto-shutdown: after the last active lease is released, the server stays warm for
//!   `idle_timeout` (default 60 s, injectable in tests) and shuts down automatically if no new
//!   lease attaches.
//! - Account/revision draining: credential or config changes mark matching servers as draining so
//!   new leases launch a fresh server while existing leases finish cleanly; once the last lease on
//!   a draining server drops, it exits immediately.
//! - Crash recovery: unexpected process exit evicts the dead server from the pool, fails pending
//!   RPC waiters, notifies every attached lease, and allows subsequent turns/starts to spawn a
//!   fresh server automatically.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};

use super::codex_cli::{
    ACCOUNT_READ_ID, APP_SERVER_HANDSHAKE_TIMEOUT, app_server_approval_response_frame,
    app_server_initialize_frame, app_server_initialized_frame, app_server_refusal_frame,
    describe_codex_exit, parse_jsonrpc_error,
};
use super::detect::{
    CliCommandSpec, build_tokio_command, finish_cli_child, spawn_bounded_stderr, spawn_cli_child,
};
use super::shared_server::{
    LeaseQueue, account_revision, register_drain_hook, sanitize_shared_env,
    session_lease_fingerprint,
};
use crate::agent::parsers::codex_stream::{CodexServerRequest, codex_request_key};
use crate::agent::types::{AgentError, AgentEvent, ApprovalDecision, ProviderCliKind, SessionSpec};

static NEXT_SERVER_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_LEASE_ID: AtomicU64 = AtomicU64::new(1);

/// Pool identity for a shared `codex app-server` process.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CodexServerKey {
    /// Owning momo session. `codex app-server` starts a per-thread `momo` MCP process from
    /// `thread/start` config, but a process shared across sessions is one global MCP name space
    /// away from routing one session's tool calls through another's `MOMO_SESSION_LEASE` (#35),
    /// so each session gets its own process.
    pub session_id: String,
    /// [`session_lease_fingerprint`] so a restarted session never reattaches to a process that may
    /// still hold a loaded thread whose `momo` MCP server carries the revoked proof.
    pub lease_fingerprint: Option<String>,
    pub binary: PathBuf,
    pub is_windows: bool,
    pub account_id: Option<String>,
    pub account_revision: u64,
    pub pool_revision: u64,
    pub extra_args: Vec<String>,
    /// Effective CLI environment with per-session tags/leases stripped.
    pub env: BTreeMap<String, String>,
}

impl CodexServerKey {
    pub(crate) fn from_spec(
        binary: PathBuf,
        is_windows: bool,
        spec: &SessionSpec,
        pool_revision: u64,
    ) -> Self {
        Self {
            session_id: spec.session_id.clone(),
            lease_fingerprint: session_lease_fingerprint(&spec.env),
            binary,
            is_windows,
            account_id: spec.account_id.clone(),
            account_revision: account_revision(spec.account_id.as_deref()),
            pool_revision,
            extra_args: spec.extra_args.clone(),
            env: sanitize_shared_env(&spec.env),
        }
    }
}

/// Where a shared `codex app-server` stream comes from.
#[derive(Clone)]
pub(crate) enum CodexAppServerIo {
    /// Spawns the installed `codex app-server` process.
    Spawn,
    /// In-process server over a duplex pipe (unit tests).
    #[cfg(test)]
    Loopback(Arc<dyn Fn() -> tokio::io::DuplexStream + Send + Sync>),
}

/// Event delivered from a shared `codex app-server` to one leased session's delivery task.
pub(crate) enum CodexLeaseEvent {
    /// Raw NDJSON stdout line routed to this lease.
    Line(String),
    /// The underlying shared server exited or crashed.
    ServerExited { exit_event: Option<AgentEvent> },
}

#[derive(Clone)]
enum InitState {
    Pending,
    Ready,
    Failed(AgentError),
}

struct CodexAppServerChild {
    child: tokio::process::Child,
    tree: super::detect::ChildProcessTree,
    stderr: tokio::task::JoinHandle<String>,
}

struct HeldServerReq {
    lease_id: u64,
    id: Value,
    request: CodexServerRequest,
    params: Value,
}

#[derive(Default)]
struct CodexRoutes {
    leases: HashMap<u64, Arc<LeaseQueue<CodexLeaseEvent>>>,
    by_thread_id: HashMap<String, u64>,
    by_turn_rpc: HashMap<u64, u64>,
    by_server_req: HashMap<String, HeldServerReq>,
}

struct ServerLifecycle {
    active_leases: usize,
    idle_epoch: u64,
    draining: bool,
    dead: bool,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

/// One shared `codex app-server` process serving 0..N concurrent leased threads.
pub(crate) struct CodexSharedServer {
    server_id: u64,
    key: CodexServerKey,
    cli_version: Option<String>,
    pid: StdMutex<Option<u32>>,
    next_rpc_id: AtomicU64,
    stdin_tx: StdMutex<Option<mpsc::UnboundedSender<String>>>,
    rpc_waiters: StdMutex<HashMap<u64, oneshot::Sender<Result<Value, AgentError>>>>,
    routes: StdMutex<CodexRoutes>,
    lifecycle: StdMutex<ServerLifecycle>,
    init_tx: watch::Sender<InitState>,
    init_rx: watch::Receiver<InitState>,
    exited_tx: watch::Sender<bool>,
    exited_rx: watch::Receiver<bool>,
}

impl CodexSharedServer {
    fn new(key: CodexServerKey, cli_version: Option<String>) -> Arc<Self> {
        let (init_tx, init_rx) = watch::channel(InitState::Pending);
        let (exited_tx, exited_rx) = watch::channel(false);
        Arc::new(Self {
            server_id: NEXT_SERVER_ID.fetch_add(1, Ordering::Relaxed),
            key,
            cli_version,
            pid: StdMutex::new(None),
            next_rpc_id: AtomicU64::new(1),
            stdin_tx: StdMutex::new(None),
            rpc_waiters: StdMutex::new(HashMap::new()),
            routes: StdMutex::new(CodexRoutes::default()),
            lifecycle: StdMutex::new(ServerLifecycle {
                active_leases: 1,
                idle_epoch: 0,
                draining: false,
                dead: false,
                shutdown_tx: None,
            }),
            init_tx,
            init_rx,
            exited_tx,
            exited_rx,
        })
    }

    pub(crate) fn server_id(&self) -> u64 {
        self.server_id
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        *self
            .pid
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn next_id(&self) -> u64 {
        self.next_rpc_id.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn is_alive(&self) -> bool {
        let lc = self
            .lifecycle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        !lc.dead
            && self
                .stdin_tx
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
                .is_some_and(|tx| !tx.is_closed())
    }

    fn try_add_lease(&self) -> bool {
        let mut lc = self
            .lifecycle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if lc.dead || lc.draining {
            return false;
        }
        lc.active_leases += 1;
        lc.idle_epoch = lc.idle_epoch.wrapping_add(1);
        true
    }

    fn active_leases(&self) -> usize {
        self.lifecycle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active_leases
    }

    fn mark_draining(&self) -> bool {
        let mut lc = self
            .lifecycle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        lc.draining = true;
        lc.idle_epoch = lc.idle_epoch.wrapping_add(1);
        lc.active_leases == 0
    }

    fn initiate_shutdown(&self) {
        let shutdown_tx = {
            let mut lc = self
                .lifecycle
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            lc.dead = true;
            lc.draining = true;
            lc.idle_epoch = lc.idle_epoch.wrapping_add(1);
            lc.shutdown_tx.take()
        };
        self.stdin_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(tx) = shutdown_tx {
            let _ = tx.send(());
        }
    }

    async fn wait_exited(&self) {
        let mut rx = self.exited_rx.clone();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }

    async fn wait_initialized(&self) -> Result<(), AgentError> {
        let mut rx = self.init_rx.clone();
        loop {
            let state = rx.borrow().clone();
            match state {
                InitState::Ready => return Ok(()),
                InitState::Failed(err) => return Err(err),
                InitState::Pending => {
                    if rx.changed().await.is_err() {
                        return Err(AgentError::Transport {
                            message: "codex app-server ended during initialization".to_owned(),
                        });
                    }
                }
            }
        }
    }

    pub(crate) fn send_frame(&self, frame: &Value) -> Result<(), AgentError> {
        let tx = self
            .stdin_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or_else(|| AgentError::Transport {
                message: "codex app-server stdin channel closed".to_owned(),
            })?;
        let mut line = serde_json::to_string(frame)?;
        line.push('\n');
        tx.send(line).map_err(|_| AgentError::Transport {
            message: "codex app-server stdin channel closed".to_owned(),
        })
    }

    pub(crate) async fn request(&self, frame: Value) -> Result<Value, AgentError> {
        let id = frame["id"].as_u64().ok_or_else(|| AgentError::Protocol {
            message: "app-server request without a numeric id".to_owned(),
        })?;
        let method = frame["method"].as_str().unwrap_or("request").to_owned();
        let (tx, rx) = oneshot::channel();
        self.rpc_waiters
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, tx);
        if let Err(error) = self.send_frame(&frame) {
            self.rpc_waiters
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&id);
            return Err(error);
        }
        match tokio::time::timeout(APP_SERVER_HANDSHAKE_TIMEOUT, rx).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(AgentError::Transport {
                message: format!("codex app-server ended before answering {method}"),
            }),
            Err(_) => {
                self.rpc_waiters
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&id);
                Err(AgentError::Timeout {
                    operation: format!("codex app-server {method}"),
                })
            }
        }
    }

    fn register_lease(&self, lease_id: u64, queue: Arc<LeaseQueue<CodexLeaseEvent>>) {
        self.routes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .leases
            .insert(lease_id, queue);
    }

    fn unregister_lease(&self, lease_id: u64) {
        let (queue, orphaned_reqs) = {
            let mut routes = self
                .routes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            routes
                .by_thread_id
                .retain(|_, &mut owner| owner != lease_id);
            routes.by_turn_rpc.retain(|_, &mut owner| owner != lease_id);
            let mut orphaned = Vec::new();
            routes.by_server_req.retain(|_, held| {
                if held.lease_id == lease_id {
                    orphaned.push((held.id.clone(), held.request, held.params.clone()));
                    false
                } else {
                    true
                }
            });
            (routes.leases.remove(&lease_id), orphaned)
        };
        // Decline any queued approval requests not yet popped by the lease's delivery task so the
        // shared `codex app-server` never hangs waiting on a closed session.
        let deny = ApprovalDecision::Deny {
            reason: Some("Momo could not deliver the decision".to_owned()),
        };
        for (id, request, params) in orphaned_reqs {
            let _ = self.send_frame(&app_server_approval_response_frame(
                id, request, &params, &deny,
            ));
        }
        if let Some(queue) = queue {
            queue.close(true);
        }
    }

    pub(crate) fn clear_server_req(&self, key: &str) {
        self.routes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .by_server_req
            .remove(key);
    }

    fn bind_thread(&self, lease_id: u64, thread_id: &str) {
        self.routes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .by_thread_id
            .insert(thread_id.to_owned(), lease_id);
    }

    fn unbind_thread(&self, lease_id: u64, thread_id: &str) {
        let mut routes = self
            .routes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if routes.by_thread_id.get(thread_id).copied() == Some(lease_id) {
            routes.by_thread_id.remove(thread_id);
        }
    }

    fn register_turn_rpc(&self, lease_id: u64, rpc_id: u64) {
        self.routes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .by_turn_rpc
            .insert(rpc_id, lease_id);
    }

    fn cancel_turn_rpc(&self, rpc_id: u64) {
        self.routes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .by_turn_rpc
            .remove(&rpc_id);
    }

    fn open_stream(
        self: &Arc<Self>,
        io: &CodexAppServerIo,
        pool: Weak<CodexSharedServerPool>,
    ) -> Result<(), AgentError> {
        match io {
            CodexAppServerIo::Spawn => {
                let mut args = vec!["app-server".to_owned()];
                args.extend(self.key.extra_args.iter().cloned());
                let cmd_spec =
                    CliCommandSpec::new(self.key.binary.clone(), args, self.key.is_windows);
                let neutral_cwd = std::env::temp_dir();
                let mut cmd =
                    build_tokio_command(&cmd_spec, Some(&neutral_cwd), &self.key.env, &[]);
                let (mut child, tree) = spawn_cli_child(
                    &mut cmd,
                    "codex app-server",
                    ProviderCliKind::Codex,
                    &self.key.binary,
                )?;
                let stderr = spawn_bounded_stderr(child.stderr.take());
                let pid = child.id();
                *self
                    .pid
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = pid;
                let stdin = child.stdin.take().ok_or_else(|| AgentError::SpawnFailed {
                    message: "codex app-server stdin pipe unavailable".to_owned(),
                })?;
                let stdout = child.stdout.take().ok_or_else(|| AgentError::SpawnFailed {
                    message: "codex app-server stdout pipe unavailable".to_owned(),
                })?;
                self.attach_stream(
                    BufReader::new(stdout),
                    stdin,
                    Some(CodexAppServerChild {
                        child,
                        tree,
                        stderr,
                    }),
                    pool,
                );
                Ok(())
            }
            #[cfg(test)]
            CodexAppServerIo::Loopback(connect) => {
                let (reader, writer) = tokio::io::split(connect());
                self.attach_stream(BufReader::new(reader), writer, None, pool);
                Ok(())
            }
        }
    }

    fn attach_stream<R, W>(
        self: &Arc<Self>,
        mut reader: R,
        mut writer: W,
        process: Option<CodexAppServerChild>,
        pool: Weak<CodexSharedServerPool>,
    ) where
        R: AsyncBufRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        *self
            .stdin_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(stdin_tx);

        let writer_task = tokio::spawn(async move {
            while let Some(line) = stdin_rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err()
                {
                    break;
                }
            }
            let _ = writer.shutdown().await;
        });

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        self.lifecycle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .shutdown_tx = Some(shutdown_tx);

        let server = Arc::clone(self);
        tokio::spawn(async move {
            let mut line = String::new();
            let mut stream_cancelled = false;
            loop {
                line.clear();
                let read = tokio::select! {
                    res = reader.read_line(&mut line) => res.unwrap_or_default(),
                    _ = &mut shutdown_rx => {
                        stream_cancelled = true;
                        0
                    }
                };
                if read == 0 {
                    break;
                }
                server.dispatch_raw_line(&line).await;
            }
            stream_cancelled = stream_cancelled || shutdown_rx.try_recv().is_ok();
            writer_task.abort();

            let (was_cancelled, exit_event) = match process {
                Some(mut proc_child) => {
                    let (cancelled, exit_status, stderr_tail) = finish_cli_child(
                        &mut proc_child.child,
                        &mut proc_child.tree,
                        proc_child.stderr,
                        &mut shutdown_rx,
                        stream_cancelled,
                    )
                    .await;
                    let was_cancelled = cancelled || shutdown_rx.try_recv().is_ok();
                    let event = (!was_cancelled)
                        .then_some(exit_status)
                        .flatten()
                        .filter(|status| !status.success())
                        .map(|status| {
                            let (code, message) = describe_codex_exit(
                                "codex app-server",
                                server.cli_version.as_deref(),
                                status,
                                &stderr_tail,
                            );
                            AgentEvent::Error {
                                code: code.to_owned(),
                                message,
                                retryable: false,
                            }
                        });
                    (was_cancelled, event)
                }
                None => (stream_cancelled, None),
            };

            let why = match &exit_event {
                Some(AgentEvent::Error { message, .. }) => AgentError::Provider {
                    status: None,
                    message: message.clone(),
                    retryable: false,
                },
                _ => AgentError::Transport {
                    message: "codex app-server ended".to_owned(),
                },
            };

            {
                let mut lc = server
                    .lifecycle
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                lc.dead = true;
                lc.draining = true;
                lc.shutdown_tx = None;
            }
            server
                .stdin_tx
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();

            if let Some(pool) = pool.upgrade() {
                pool.evict_server(server.server_id);
            }

            // Wake any init waiter if the server died during initialize.
            server.init_tx.send_if_modified(|state| {
                if matches!(state, InitState::Pending) {
                    *state = InitState::Failed(why.clone());
                    true
                } else {
                    false
                }
            });

            // Fail every pending RPC waiter.
            let waiters: Vec<oneshot::Sender<Result<Value, AgentError>>> = server
                .rpc_waiters
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .drain()
                .map(|(_, waiter)| waiter)
                .collect();
            for waiter in waiters {
                let _ = waiter.send(Err(why.clone()));
            }

            // Notify every still-attached lease unless shutdown was an intentional idle/drop stop
            // with 0 leases. Even when cancelled with active leases, notify them cleanly.
            let queues: Vec<Arc<LeaseQueue<CodexLeaseEvent>>> = {
                let mut routes = server
                    .routes
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                routes.by_thread_id.clear();
                routes.by_turn_rpc.clear();
                routes.by_server_req.clear();
                routes.leases.drain().map(|(_, q)| q).collect()
            };
            let _ = was_cancelled;
            for queue in queues {
                let _ = queue.push_control_now(CodexLeaseEvent::ServerExited {
                    exit_event: exit_event.clone(),
                });
                queue.close(false);
            }
            let _ = server.exited_tx.send(true);
        });
    }

    async fn dispatch_raw_line(&self, raw_line: &str) {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            return;
        };
        let Some(obj) = value.as_object() else {
            return;
        };

        // Display-only account metadata read.
        if obj.get("id").and_then(Value::as_str) == Some(ACCOUNT_READ_ID) {
            if let (Some(id), Some(home), Some(result)) = (
                &self.key.account_id,
                self.key.env.get("CODEX_HOME"),
                obj.get("result"),
            ) {
                crate::accounts::shared_registry().codex_account_read(
                    id,
                    std::path::Path::new(home),
                    result,
                );
            }
            return;
        }

        // 1. JSON-RPC response (`id` without `method`).
        if !obj.contains_key("method") {
            if let Some(rpc_id) = obj.get("id").and_then(Value::as_u64) {
                let waiter = self
                    .rpc_waiters
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&rpc_id);
                if let Some(waiter) = waiter {
                    let answer = match obj.get("error").filter(|error| !error.is_null()) {
                        Some(error) => {
                            let (code, message, _) = parse_jsonrpc_error(error);
                            Err(AgentError::Protocol {
                                message: format!("{message} ({code})"),
                            })
                        }
                        None => Ok(obj.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = waiter.send(answer);
                    return;
                }
                let target = {
                    let mut routes = self
                        .routes
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let lease_id = routes.by_turn_rpc.remove(&rpc_id).or_else(|| {
                        (obj.get("error").is_some_and(|e| !e.is_null()) && routes.leases.len() == 1)
                            .then(|| *routes.leases.keys().next().unwrap())
                    });
                    lease_id.and_then(|id| {
                        routes
                            .leases
                            .get(&id)
                            .cloned()
                            .map(|q| (q, routes.leases.len() == 1))
                    })
                };
                if let Some((queue, sole)) = target {
                    let _ = queue
                        .push(CodexLeaseEvent::Line(raw_line.to_owned()), true, sole)
                        .await;
                }
            }
            return;
        }

        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return;
        };

        // 2. Global account-scoped notifications.
        if method == "account/rateLimits/updated" {
            crate::usage::observe_codex_rate_limits(
                self.key.account_id.as_deref(),
                self.key.env.get("CODEX_HOME").map(String::as_str),
                obj.get("params"),
            );
            return;
        }

        let params = obj.get("params");
        let thread_id = extract_codex_thread_id(params);
        let server_req_id = obj.get("id").filter(|id| id.is_string() || id.is_number());

        // 3. Server-to-client request (`method` + `id`).
        if let Some(id) = server_req_id {
            let req = CodexServerRequest::from_method(method);
            if req.approval_kind().is_none() {
                let _ = self.send_frame(&app_server_refusal_frame(id.clone(), req, method));
                return;
            }
            let key = codex_request_key(id);
            let target = {
                let mut routes = self
                    .routes
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let lease_id = resolve_lease_id(&routes, thread_id.as_deref(), None);
                if let Some(lid) = lease_id {
                    routes.by_server_req.insert(
                        key,
                        HeldServerReq {
                            lease_id: lid,
                            id: id.clone(),
                            request: req,
                            params: params.cloned().unwrap_or(Value::Null),
                        },
                    );
                    routes
                        .leases
                        .get(&lid)
                        .cloned()
                        .map(|q| (q, routes.leases.len() == 1))
                } else {
                    None
                }
            };
            if let Some((queue, sole)) = target {
                let _ = queue
                    .push(CodexLeaseEvent::Line(raw_line.to_owned()), true, sole)
                    .await;
            } else {
                // No active lease owns this request (e.g. thread closed while request was in flight):
                // decline immediately so the shared server never stalls waiting on a gone session.
                let _ = self.send_frame(&app_server_approval_response_frame(
                    id.clone(),
                    req,
                    params.unwrap_or(&Value::Null),
                    &ApprovalDecision::Deny {
                        reason: Some("Momo session is no longer active".to_owned()),
                    },
                ));
            }
            return;
        }

        // 4. Thread-scoped notifications.
        let resolved_req_key = (method == "serverRequest/resolved")
            .then(|| {
                params
                    .and_then(|p| p.get("requestId"))
                    .map(codex_request_key)
            })
            .flatten();

        let target = {
            let mut routes = self
                .routes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let lease_id =
                resolve_lease_id(&routes, thread_id.as_deref(), resolved_req_key.as_deref());
            if let Some(req_key) = resolved_req_key.as_deref() {
                routes.by_server_req.remove(req_key);
            }
            lease_id.and_then(|lid| {
                routes
                    .leases
                    .get(&lid)
                    .cloned()
                    .map(|q| (q, routes.leases.len() == 1))
            })
        };

        if let Some((queue, sole)) = target {
            let is_control = matches!(
                method,
                "thread/started"
                    | "turn/started"
                    | "turn/completed"
                    | "error"
                    | "serverRequest/resolved"
                    | "thread/compacted"
            );
            let _ = queue
                .push(CodexLeaseEvent::Line(raw_line.to_owned()), is_control, sole)
                .await;
        }
    }

    async fn run_initialize(&self) -> Result<(), AgentError> {
        let init_res = self
            .request(app_server_initialize_frame(self.next_id()))
            .await;
        let res = match init_res {
            Ok(_) => self.send_frame(&app_server_initialized_frame()),
            Err(err) => Err(err),
        };
        match res {
            Ok(()) => {
                if self.key.env.contains_key("CODEX_HOME")
                    && let Some(id) = &self.key.account_id
                    && crate::accounts::shared_registry()
                        .get_account(id)
                        .is_some_and(|a| {
                            a.identity.email.is_none() || a.identity.plan_tier.is_none()
                        })
                {
                    let _ = self.send_frame(&json!({
                        "id": ACCOUNT_READ_ID,
                        "method": "account/read",
                        "params": { "refreshToken": false }
                    }));
                }
                let _ = self.init_tx.send(InitState::Ready);
                Ok(())
            }
            Err(err) => {
                let _ = self.init_tx.send(InitState::Failed(err.clone()));
                Err(err)
            }
        }
    }
}

fn extract_codex_thread_id(params: Option<&Value>) -> Option<String> {
    let map = params?.as_object()?;
    map.get("threadId")
        .or_else(|| map.get("conversationId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            map.get("thread")
                .and_then(Value::as_object)
                .and_then(|t| t.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
}

fn resolve_lease_id(
    routes: &CodexRoutes,
    thread_id: Option<&str>,
    resolved_req_key: Option<&str>,
) -> Option<u64> {
    if let Some(tid) = thread_id {
        if let Some(&lid) = routes.by_thread_id.get(tid) {
            return Some(lid);
        }
        // Explicitly addressed to another/closed thread: never misroute to a sibling session!
        return None;
    }
    if let Some(req_key) = resolved_req_key
        && let Some(held) = routes.by_server_req.get(req_key)
    {
        return Some(held.lease_id);
    }
    if routes.leases.len() == 1 {
        return routes.leases.keys().next().copied();
    }
    None
}

/// Active lease held by one `CodexSessionRuntime` on a [`CodexSharedServer`].
pub(crate) struct CodexServerLease {
    lease_id: u64,
    pool: Weak<CodexSharedServerPool>,
    server: Arc<CodexSharedServer>,
    queue: Arc<LeaseQueue<CodexLeaseEvent>>,
    released: AtomicBool,
}

impl CodexServerLease {
    #[cfg(test)]
    pub(crate) fn server_id(&self) -> u64 {
        self.server.server_id()
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.server.pid()
    }

    pub(crate) fn is_alive(&self) -> bool {
        !self.released.load(Ordering::SeqCst) && self.server.is_alive()
    }

    pub(crate) fn next_id(&self) -> u64 {
        self.server.next_id()
    }

    pub(crate) fn send_frame(&self, frame: &Value) -> Result<(), AgentError> {
        if self.released.load(Ordering::SeqCst) {
            return Err(AgentError::Transport {
                message: "codex app-server lease already released".to_owned(),
            });
        }
        self.server.send_frame(frame)
    }

    pub(crate) async fn request(&self, frame: Value) -> Result<Value, AgentError> {
        if self.released.load(Ordering::SeqCst) {
            return Err(AgentError::Transport {
                message: "codex app-server lease already released".to_owned(),
            });
        }
        self.server.request(frame).await
    }

    pub(crate) fn bind_thread(&self, thread_id: &str) {
        self.server.bind_thread(self.lease_id, thread_id);
    }

    pub(crate) fn unbind_thread(&self, thread_id: &str) {
        self.server.unbind_thread(self.lease_id, thread_id);
    }

    pub(crate) fn register_turn_rpc(&self, rpc_id: u64) {
        self.server.register_turn_rpc(self.lease_id, rpc_id);
    }

    pub(crate) fn cancel_turn_rpc(&self, rpc_id: u64) {
        self.server.cancel_turn_rpc(rpc_id);
    }

    pub(crate) fn clear_server_req(&self, key: &str) {
        self.server.clear_server_req(key);
    }

    pub(crate) fn queue(&self) -> Arc<LeaseQueue<CodexLeaseEvent>> {
        Arc::clone(&self.queue)
    }

    /// Marks the underlying server as draining (retires it from the pool's active slot while
    /// allowing any sibling leases to finish cleanly).
    pub(crate) fn drain_server(&self) {
        if let Some(pool) = self.pool.upgrade() {
            pool.drain_server(&self.server);
        } else if self.server.mark_draining() {
            self.server.initiate_shutdown();
        }
    }

    /// Releases this lease without disturbing sibling sessions on the same server.
    pub(crate) fn release(&self) -> bool {
        if self.released.swap(true, Ordering::SeqCst) {
            return false;
        }
        self.server.unregister_lease(self.lease_id);
        if let Some(pool) = self.pool.upgrade() {
            pool.release_server_lease(&self.server)
        } else {
            let mut lc = self
                .server
                .lifecycle
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            lc.active_leases = lc.active_leases.saturating_sub(1);
            let should_shutdown = lc.active_leases == 0;
            drop(lc);
            if should_shutdown {
                self.server.initiate_shutdown();
            }
            should_shutdown
        }
    }

    /// Releases this lease and, if the underlying server immediately began shutting down (e.g. it
    /// was marked draining and this was its last lease), waits for process reaping to complete.
    pub(crate) async fn release_and_wait_if_shutting_down(&self) {
        if self.release() {
            self.server.wait_exited().await;
        }
    }
}

impl Drop for CodexServerLease {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

#[derive(Default)]
struct CodexPoolState {
    active: HashMap<CodexServerKey, Arc<CodexSharedServer>>,
    draining: Vec<Arc<CodexSharedServer>>,
}

/// Process pool multiplexing `codex app-server` instances across sessions/workers.
pub(crate) struct CodexSharedServerPool {
    io: CodexAppServerIo,
    idle_timeout: Duration,
    revision: AtomicU64,
    state: StdMutex<CodexPoolState>,
}

impl CodexSharedServerPool {
    pub(crate) fn new(io: CodexAppServerIo, idle_timeout: Duration) -> Arc<Self> {
        let pool = Arc::new(Self {
            io,
            idle_timeout,
            revision: AtomicU64::new(0),
            state: StdMutex::new(CodexPoolState::default()),
        });
        let weak = Arc::downgrade(&pool);
        register_drain_hook(move |account_id| {
            let Some(pool) = weak.upgrade() else {
                return false;
            };
            pool.drain_account(account_id);
            true
        });
        pool
    }

    pub(crate) fn pool_revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// Acquires a lease on a live shared `codex app-server` matching `key`, spawning and
    /// initializing one if none is active (single-flight across concurrent callers).
    pub(crate) async fn acquire(
        self: &Arc<Self>,
        key: CodexServerKey,
        cli_version: Option<String>,
    ) -> Result<Arc<CodexServerLease>, AgentError> {
        let (server, is_creator) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(existing) = state.active.get(&key).cloned() {
                if existing.try_add_lease() {
                    (existing, false)
                } else {
                    state.active.remove(&key);
                    if existing.active_leases() > 0 {
                        state.draining.push(existing);
                    } else {
                        existing.initiate_shutdown();
                    }
                    let created = CodexSharedServer::new(key.clone(), cli_version);
                    state.active.insert(key, Arc::clone(&created));
                    (created, true)
                }
            } else {
                let created = CodexSharedServer::new(key.clone(), cli_version);
                state.active.insert(key, Arc::clone(&created));
                (created, true)
            }
        };

        let lease_id = NEXT_LEASE_ID.fetch_add(1, Ordering::Relaxed);
        let queue = LeaseQueue::new();
        server.register_lease(lease_id, Arc::clone(&queue));
        let lease = Arc::new(CodexServerLease {
            lease_id,
            pool: Arc::downgrade(self),
            server: Arc::clone(&server),
            queue,
            released: AtomicBool::new(false),
        });

        if is_creator {
            if let Err(err) = server.open_stream(&self.io, Arc::downgrade(self)) {
                let _ = server.init_tx.send(InitState::Failed(err.clone()));
                let _ = server.exited_tx.send(true);
                self.evict_server(server.server_id());
                server.initiate_shutdown();
                let _ = lease.release();
                return Err(err);
            }
            let init_server = Arc::clone(&server);
            let init_pool = Arc::downgrade(self);
            tokio::spawn(async move {
                if init_server.run_initialize().await.is_err() {
                    if let Some(pool) = init_pool.upgrade() {
                        pool.evict_server(init_server.server_id());
                    }
                    init_server.initiate_shutdown();
                }
            });
        }

        // Cancel-safe: if this future is dropped (e.g. via `tokio::select!`) while waiting for
        // `initialize`, `lease`'s `Drop` immediately releases its refcount (shutting down the
        // still-initializing server if no sibling caller is waiting on it).
        if let Err(err) = server.wait_initialized().await {
            let _ = lease.release();
            return Err(err);
        }

        Ok(lease)
    }

    fn release_server_lease(self: &Arc<Self>, server: &Arc<CodexSharedServer>) -> bool {
        let still_initializing = matches!(*server.init_rx.borrow(), InitState::Pending);
        let (shut_down_now, idle_arm) = {
            let mut lc = server
                .lifecycle
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            lc.active_leases = lc.active_leases.saturating_sub(1);
            if lc.active_leases > 0 {
                (false, None)
            } else if lc.draining || lc.dead || still_initializing || self.idle_timeout.is_zero() {
                lc.draining = true;
                lc.idle_epoch = lc.idle_epoch.wrapping_add(1);
                (true, None)
            } else {
                lc.idle_epoch = lc.idle_epoch.wrapping_add(1);
                (false, Some(lc.idle_epoch))
            }
        };

        if shut_down_now {
            self.evict_server(server.server_id());
            server.initiate_shutdown();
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
                    let mut lc = server
                        .lifecycle
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if lc.active_leases == 0 && lc.idle_epoch == expected_epoch && !lc.dead {
                        lc.draining = true;
                        true
                    } else {
                        false
                    }
                };
                if should_stop {
                    if let Some(pool) = pool_weak.upgrade() {
                        pool.evict_server(server.server_id());
                    }
                    server.initiate_shutdown();
                }
            });
        }
        false
    }

    pub(crate) fn drain_server(&self, server: &Arc<CodexSharedServer>) {
        let shut_down_now = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state
                .active
                .get(&server.key)
                .is_some_and(|s| s.server_id() == server.server_id())
            {
                state.active.remove(&server.key);
            }
            let immediate = server.mark_draining();
            if !immediate
                && !state
                    .draining
                    .iter()
                    .any(|s| s.server_id() == server.server_id())
            {
                state.draining.push(Arc::clone(server));
            }
            immediate
        };
        if shut_down_now {
            self.evict_server(server.server_id());
            server.initiate_shutdown();
        }
    }

    /// Marks every active server bound to `account_id` as draining; idle ones shut down at once.
    pub(crate) fn drain_account(&self, account_id: &str) {
        let to_shutdown: Vec<Arc<CodexSharedServer>> = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let matching_keys: Vec<CodexServerKey> = state
                .active
                .keys()
                .filter(|k| k.account_id.as_deref() == Some(account_id))
                .cloned()
                .collect();
            let mut immediate = Vec::new();
            for key in matching_keys {
                if let Some(server) = state.active.remove(&key) {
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

    /// Bumps the pool's revision and drains all active servers (idle ones shut down at once;
    /// active leases finish cleanly).
    pub(crate) fn bump_revision_and_drain_all(&self) -> u64 {
        let next = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        let to_shutdown: Vec<Arc<CodexSharedServer>> = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let drained: Vec<_> = state.active.drain().map(|(_, s)| s).collect();
            let mut immediate = Vec::new();
            for server in drained {
                if server.mark_draining() {
                    immediate.push(server);
                } else {
                    state.draining.push(server);
                }
            }
            immediate
        };
        for server in to_shutdown {
            server.initiate_shutdown();
        }
        next
    }

    fn evict_server(&self, server_id: u64) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active.retain(|_, s| s.server_id() != server_id);
        state.draining.retain(|s| s.server_id() != server_id);
    }

    fn shutdown_all(&self) {
        let servers: Vec<Arc<CodexSharedServer>> = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut all: Vec<_> = state.active.drain().map(|(_, s)| s).collect();
            all.append(&mut state.draining);
            all
        };
        for server in servers {
            server.initiate_shutdown();
        }
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> (usize, usize) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (state.active.len(), state.draining.len())
    }
}

impl Drop for CodexSharedServerPool {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}
