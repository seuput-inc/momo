//! Shared Antigravity ACP (`agy acp`) multiplexing pool (`AcpSharedServer` / `AcpSharedServerPool`).
//!
//! Multiple Antigravity sessions and workers sharing the same account, revision, binary,
//! `--dangerously-skip-permissions` mode, and launch configuration lease a single persistent
//! `agy acp` JSON-RPC 2.0 process and route `session/update` notifications and
//! `session/request_permission` requests by ACP `sessionId`.
//!
//! Lifecycle guarantees:
//! - Single-flight startup & `initialize` handshake: concurrent sessions share one process and
//!   cache negotiated capabilities (`image_prompts`, `system_prompt_append`).
//! - Isolated teardown: stopping, cancelling, or hibernating one session sends `session/cancel` /
//!   `session/close` only for its own `sessionId`, cancels only its own pending permissions, and
//!   releases its lease without disrupting sibling sessions.
//! - Idle auto-shutdown: after the last lease is released, the server stays warm for `idle_timeout`
//!   (default 60 s, injectable in tests) and exits automatically if unused.
//! - Account/revision draining & re-auth safety: credential/config updates mark matching servers
//!   as draining; `with_inactive_profile` immediately evicts idle 0-lease servers holding an
//!   ephemeral token file for that profile while still refusing re-auth if active leases exist.
//! - Crash recovery: unexpected process exit evicts the dead server, fails pending RPC waiters,
//!   notifies every attached lease, and lets the next turn acquire a fresh shared server and resume.

use crate::relock::Relock;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};

use super::antigravity::{
    AGY_ACP_HANDSHAKE_TIMEOUT, AcpRpcFailure, AcpRpcWaiter, EphemeralAntigravityAuth,
    acp_initialize_frame, acp_method_not_found_frame, acp_permission_response_frame,
    acp_request_key, build_antigravity_acp_command, materialize_antigravity_auth,
    parse_acp_jsonrpc_error, pin_acp_profile, send_acp_frame,
};
use super::detect::{
    STDERR_TAIL_LIMIT_BYTES, build_tokio_command, finish_cli_child, format_nonzero_exit,
    spawn_cli_child,
};
use super::shared_server::{
    LeaseQueue, Lifecycle, PooledServer, SharedPool, account_revision, register_profile_evict_hook,
    sanitize_shared_env, session_lease_fingerprint,
};
use crate::agent::parsers::non_empty_str;
use crate::agent::types::{
    AgentError, ApprovalDecision, ApprovalMode, ProviderCliKind, SessionSpec,
};

static NEXT_ACP_SERVER_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_ACP_LEASE_ID: AtomicU64 = AtomicU64::new(1);

/// Capabilities negotiated once during `initialize` on a shared `agy acp` process.
#[derive(Debug, Clone, Copy, Default)]
pub struct AcpServerCaps {
    pub image_prompts: bool,
    pub system_prompt_append: bool,
    /// `mcpCapabilities.http` / `.sse`: the remote MCP transports the agent connects to (agy 1.5.27: http only).
    /// ACP lets a client send only the server kinds the agent declared.
    pub mcp_http: bool,
    pub mcp_sse: bool,
}

/// Pool identity for a shared `agy acp` process.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AcpServerKey {
    /// Owning momo session. `agy acp` keeps `mcpServers` (by name, e.g. `"momo"`) and
    /// `Active Workspaces` process-global, so two sessions sharing one process would leak each
    /// other's `MOMO_SESSION_LEASE` and workspace folders (#35). One process per session.
    pub session_id: String,
    /// Workspace folder `agy acp` folds into its process-global `Active Workspaces`.
    pub cwd: PathBuf,
    /// [`session_lease_fingerprint`] of the lease baked into the process-global `momo` MCP server.
    pub lease_fingerprint: Option<String>,
    pub binary: PathBuf,
    pub is_windows: bool,
    pub account_id: Option<String>,
    pub account_revision: u64,
    pub pool_revision: u64,
    pub full_access: bool,
    pub extra_args: Vec<String>,
    /// Effective CLI environment with per-session tags/leases stripped (`ANTIGRAVITY_GEMINI_DIR` kept).
    pub env: BTreeMap<String, String>,
}

impl AcpServerKey {
    pub fn from_spec(
        binary: PathBuf,
        is_windows: bool,
        spec: &SessionSpec,
        effective_env: &BTreeMap<String, String>,
        full_access: bool,
        pool_revision: u64,
    ) -> Self {
        Self {
            session_id: spec.session_id.clone(),
            cwd: spec.cwd.clone(),
            lease_fingerprint: session_lease_fingerprint(&spec.env),
            binary,
            is_windows,
            account_id: spec.account_id.clone(),
            account_revision: account_revision(spec.account_id.as_deref()),
            pool_revision,
            full_access,
            extra_args: spec.extra_args.clone(),
            env: sanitize_shared_env(effective_env),
        }
    }

    fn matches_profile_dir(&self, profile_dir: &Path) -> bool {
        let Some(gemini_dir) = self.env.get("ANTIGRAVITY_GEMINI_DIR") else {
            return false;
        };
        let path = Path::new(gemini_dir);
        path == profile_dir || path.starts_with(profile_dir)
    }
}

/// Event delivered from a shared `agy acp` server to one leased session's delivery task.
pub enum AcpLeaseEvent {
    /// Raw JSON-RPC line (`session/update` or `session/request_permission`) routed to this lease.
    Line(String),
    /// A `warning:` line observed on the shared server's stderr.
    StderrWarning(String),
    /// The underlying shared ACP process exited or crashed.
    ServerExited,
    /// Synchronization barrier ensuring all prior queued notifications have been processed.
    Barrier(oneshot::Sender<()>),
}

#[derive(Clone)]
enum AcpInitState {
    Pending,
    Ready(AcpServerCaps),
    Failed(AgentError),
}

struct HeldAcpPermReq {
    lease_id: u64,
    id: Value,
    params: Value,
}

#[derive(Default)]
struct AcpRoutes {
    leases: HashMap<u64, Arc<LeaseQueue<AcpLeaseEvent>>>,
    by_session_id: HashMap<String, u64>,
    by_perm_req: HashMap<String, HeldAcpPermReq>,
}

/// One shared `agy acp` process serving 0..N concurrent leased ACP sessions.
pub struct AcpSharedServer {
    server_id: u64,
    key: AcpServerKey,
    pid: StdMutex<Option<u32>>,
    next_rpc_id: AtomicU64,
    stdin_tx: StdMutex<Option<mpsc::UnboundedSender<String>>>,
    rpc_waiters: StdMutex<HashMap<u64, AcpRpcWaiter>>,
    routes: StdMutex<AcpRoutes>,
    lifecycle: StdMutex<Lifecycle>,
    init_tx: watch::Sender<AcpInitState>,
    init_rx: watch::Receiver<AcpInitState>,
    exited_tx: watch::Sender<bool>,
    exited_rx: watch::Receiver<bool>,
}

impl PooledServer for AcpSharedServer {
    type Key = AcpServerKey;
    type Io = ();
    fn account_of(key: &Self::Key) -> Option<&str> {
        key.account_id.as_deref()
    }
    fn key(&self) -> &Self::Key {
        &self.key
    }
    fn id(&self) -> u64 {
        self.server_id
    }
    fn lifecycle(&self) -> &StdMutex<Lifecycle> {
        &self.lifecycle
    }
    fn stdin(&self) -> &StdMutex<Option<mpsc::UnboundedSender<String>>> {
        &self.stdin_tx
    }
    fn exited(&self) -> &watch::Receiver<bool> {
        &self.exited_rx
    }
    fn initializing(&self) -> bool {
        matches!(*self.init_rx.borrow(), AcpInitState::Pending)
    }
    fn fail_init(&self, err: AgentError) {
        let _ = self.init_tx.send(AcpInitState::Failed(err));
        let _ = self.exited_tx.send(true);
    }
}

impl AcpSharedServer {
    fn new(key: AcpServerKey) -> Arc<Self> {
        let (init_tx, init_rx) = watch::channel(AcpInitState::Pending);
        let (exited_tx, exited_rx) = watch::channel(false);
        Arc::new(Self {
            server_id: NEXT_ACP_SERVER_ID.fetch_add(1, Ordering::Relaxed),
            key,
            pid: StdMutex::new(None),
            next_rpc_id: AtomicU64::new(1),
            stdin_tx: StdMutex::new(None),
            rpc_waiters: StdMutex::new(HashMap::new()),
            routes: StdMutex::new(AcpRoutes::default()),
            lifecycle: Lifecycle::new(),
            init_tx,
            init_rx,
            exited_tx,
            exited_rx,
        })
    }

    pub fn server_id(&self) -> u64 {
        self.server_id
    }

    pub fn pid(&self) -> Option<u32> {
        *self.pid.relock()
    }

    pub fn next_id(&self) -> u64 {
        self.next_rpc_id.fetch_add(1, Ordering::Relaxed)
    }

    async fn wait_initialized(&self) -> Result<AcpServerCaps, AgentError> {
        let mut rx = self.init_rx.clone();
        loop {
            let state = rx.borrow().clone();
            match state {
                AcpInitState::Ready(caps) => return Ok(caps),
                AcpInitState::Failed(err) => return Err(err),
                AcpInitState::Pending => {
                    if rx.changed().await.is_err() {
                        return Err(AgentError::Transport {
                            message: "agy acp ended during initialization".to_owned(),
                        });
                    }
                }
            }
        }
    }

    pub fn send_frame(&self, frame: &Value) -> Result<(), AgentError> {
        let tx = self
            .stdin_tx
            .relock()
            .clone()
            .ok_or_else(|| AgentError::Transport {
                message: "agy acp stdin pipe closed".to_owned(),
            })?;
        send_acp_frame(&tx, frame)
    }

    pub fn start_rpc_call(
        &self,
        frame: &Value,
    ) -> Result<(u64, oneshot::Receiver<Result<Value, AcpRpcFailure>>), AcpRpcFailure> {
        let id = frame["id"].as_u64().ok_or_else(|| {
            AcpRpcFailure::Agent(AgentError::Protocol {
                message: "ACP request without numeric id".to_owned(),
            })
        })?;
        let (tx, rx) = oneshot::channel();
        self.rpc_waiters.relock().insert(id, tx);
        if let Err(err) = self.send_frame(frame) {
            self.rpc_waiters.relock().remove(&id);
            return Err(AcpRpcFailure::Agent(err));
        }
        Ok((id, rx))
    }

    pub fn remove_rpc_waiter(&self, id: u64) {
        self.rpc_waiters.relock().remove(&id);
    }

    pub async fn rpc_call_timed(
        &self,
        frame: Value,
        timeout: Duration,
    ) -> Result<Value, AcpRpcFailure> {
        let method = frame["method"].as_str().unwrap_or("request").to_owned();
        let (id, rx) = self.start_rpc_call(&frame)?;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(AcpRpcFailure::Agent(AgentError::Transport {
                message: format!("agy acp ended before answering {method}"),
            })),
            Err(_) => {
                self.remove_rpc_waiter(id);
                Err(AcpRpcFailure::Agent(AgentError::Timeout {
                    operation: format!("agy acp {method}"),
                }))
            }
        }
    }

    fn register_lease(&self, lease_id: u64, queue: Arc<LeaseQueue<AcpLeaseEvent>>) {
        self.routes.relock().leases.insert(lease_id, queue);
    }

    fn unregister_lease(&self, lease_id: u64) {
        let (queue, orphaned_perms) = {
            let mut routes = self.routes.relock();
            routes
                .by_session_id
                .retain(|_, &mut owner| owner != lease_id);
            let mut orphaned = Vec::new();
            routes.by_perm_req.retain(|_, held| {
                if held.lease_id == lease_id {
                    orphaned.push((held.id.clone(), held.params.clone()));
                    false
                } else {
                    true
                }
            });
            (routes.leases.remove(&lease_id), orphaned)
        };
        for (id, params) in orphaned_perms {
            let _ = self.send_frame(&acp_permission_response_frame(
                id,
                &params,
                &ApprovalDecision::Cancelled,
            ));
        }
        if let Some(queue) = queue {
            queue.close(true);
        }
    }

    fn bind_session(&self, lease_id: u64, session_id: &str) {
        self.routes
            .relock()
            .by_session_id
            .insert(session_id.to_owned(), lease_id);
    }

    fn unbind_session(&self, lease_id: u64, session_id: &str) {
        let mut routes = self.routes.relock();
        if routes.by_session_id.get(session_id).copied() == Some(lease_id) {
            routes.by_session_id.remove(session_id);
        }
    }

    fn clear_perm_req(&self, key: &str) {
        self.routes.relock().by_perm_req.remove(key);
    }

    fn broadcast_stderr_warning(&self, warning: &str) {
        let queues: Vec<Arc<LeaseQueue<AcpLeaseEvent>>> =
            self.routes.relock().leases.values().cloned().collect();
        for queue in queues {
            let _ = queue.push_control_now(AcpLeaseEvent::StderrWarning(warning.to_owned()));
        }
    }

    fn spawn_process(self: &Arc<Self>, pool: Weak<AcpSharedServerPool>) -> Result<(), AgentError> {
        let ephemeral_auth: Option<EphemeralAntigravityAuth> = match self.key.account_id.as_deref()
        {
            Some(account_id) => Some(materialize_antigravity_auth(
                crate::accounts::shared_registry(),
                account_id,
                &self.key.env,
            )?),
            None => None,
        };
        let mut dummy_spec = SessionSpec::new("acp-shared", std::env::temp_dir());
        dummy_spec.extra_args.clone_from(&self.key.extra_args);
        let launch_mode = if self.key.full_access {
            ApprovalMode::FullAccess
        } else {
            ApprovalMode::Ask
        };
        let mut cmd_spec = build_antigravity_acp_command(
            self.key.binary.clone(),
            &dummy_spec,
            launch_mode,
            self.key.is_windows,
        );
        pin_acp_profile(&mut cmd_spec, &self.key.env);
        let neutral_cwd = std::env::temp_dir();
        let mut cmd = build_tokio_command(&cmd_spec, Some(&neutral_cwd), &self.key.env, &[]);
        let (mut child, mut process_tree) = spawn_cli_child(
            &mut cmd,
            "agy acp",
            ProviderCliKind::Antigravity,
            &self.key.binary,
        )?;
        *self.pid.relock() = child.id();

        let mut child_stdin = child.stdin.take().ok_or_else(|| AgentError::SpawnFailed {
            message: "agy acp child stdin pipe unavailable".to_owned(),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| AgentError::SpawnFailed {
            message: "agy acp child stdout pipe unavailable".to_owned(),
        })?;
        let stderr_task = spawn_shared_agy_stderr(child.stderr.take(), Arc::downgrade(self));

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        *self.stdin_tx.relock() = Some(stdin_tx);

        let writer_task = tokio::spawn(async move {
            while let Some(line) = stdin_rx.recv().await {
                if child_stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if child_stdin.flush().await.is_err() {
                    break;
                }
            }
            let _ = child_stdin.shutdown().await;
        });

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        self.lifecycle.relock().shutdown_tx = Some(shutdown_tx);

        let server = Arc::clone(self);
        tokio::spawn(async move {
            let _ephemeral_auth_guard = ephemeral_auth;
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let mut shutdown_requested = false;
            loop {
                line.clear();
                let read = tokio::select! {
                    res = reader.read_line(&mut line) => res.unwrap_or_default(),
                    _ = &mut shutdown_rx => {
                        shutdown_requested = true;
                        0
                    }
                };
                if read == 0 {
                    break;
                }
                server.dispatch_raw_line(&line).await;
            }
            shutdown_requested = shutdown_requested || shutdown_rx.try_recv().is_ok();
            writer_task.abort();
            let (_, exit_status, stderr_tail) = finish_cli_child(
                &mut child,
                &mut process_tree,
                stderr_task,
                &mut shutdown_rx,
                shutdown_requested,
            )
            .await;

            // Drop ephemeral auth BEFORE signaling `exited_tx` so `with_inactive_profile` sees
            // `ACTIVE_LOGINS` cleared as soon as `wait_exited*` returns.
            drop(_ephemeral_auth_guard);

            server.mark_exited();

            if let Some(pool) = pool.upgrade() {
                pool.evict_server(server.server_id);
            }

            let exit_msg = match exit_status {
                Some(status) if !status.success() => {
                    format_nonzero_exit("agy acp", status, &stderr_tail)
                }
                _ if !stderr_tail.is_empty() => format!("agy acp exited: {stderr_tail}"),
                _ => "agy acp process exited".to_owned(),
            };
            let err = AgentError::Transport {
                message: exit_msg.clone(),
            };
            server.init_tx.send_if_modified(|state| {
                if matches!(state, AcpInitState::Pending) {
                    *state = AcpInitState::Failed(err.clone());
                    true
                } else {
                    false
                }
            });

            let waiters: Vec<AcpRpcWaiter> = server
                .rpc_waiters
                .relock()
                .drain()
                .map(|(_, w)| w)
                .collect();
            for waiter in waiters {
                let _ = waiter.send(Err(AcpRpcFailure::Agent(AgentError::Transport {
                    message: exit_msg.clone(),
                })));
            }

            let queues: Vec<Arc<LeaseQueue<AcpLeaseEvent>>> = {
                let mut routes = server.routes.relock();
                routes.by_session_id.clear();
                routes.by_perm_req.clear();
                routes.leases.drain().map(|(_, q)| q).collect()
            };
            for queue in queues {
                let _ = queue.push_control_now(AcpLeaseEvent::ServerExited);
                queue.close(false);
            }
            let _ = server.exited_tx.send(true);
        });

        Ok(())
    }

    async fn run_initialize(&self) -> Result<AcpServerCaps, AgentError> {
        let init = self
            .rpc_call_timed(
                acp_initialize_frame(self.next_id()),
                AGY_ACP_HANDSHAKE_TIMEOUT,
            )
            .await
            .map_err(AcpRpcFailure::into_agent_error);
        match init {
            Ok(result) => {
                let caps = AcpServerCaps {
                    image_prompts: result.pointer("/agentCapabilities/promptCapabilities/image")
                        == Some(&Value::Bool(true)),
                    system_prompt_append: result
                        .pointer("/agentCapabilities/_meta/antigravity/systemPrompt/append")
                        == Some(&Value::Bool(true)),
                    mcp_http: result.pointer("/agentCapabilities/mcpCapabilities/http")
                        == Some(&Value::Bool(true)),
                    mcp_sse: result.pointer("/agentCapabilities/mcpCapabilities/sse")
                        == Some(&Value::Bool(true)),
                };
                let _ = self.init_tx.send(AcpInitState::Ready(caps));
                Ok(caps)
            }
            Err(err) => {
                let _ = self.init_tx.send(AcpInitState::Failed(err.clone()));
                Err(err)
            }
        }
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
        let method = non_empty_str(obj, "method");
        let id_val = obj.get("id").filter(|id| !id.is_null());

        // 1. JSON-RPC response to a Momo request (`id` without `method`).
        if method.is_none()
            && let Some(id) = id_val
        {
            if let Some(num_id) = id.as_u64() {
                let waiter = self.rpc_waiters.relock().remove(&num_id);
                if let Some(waiter) = waiter {
                    let answer = match obj.get("error") {
                        Some(err) if !err.is_null() => {
                            let (code, message, data) = parse_acp_jsonrpc_error(err);
                            Err(AcpRpcFailure::JsonRpc {
                                code,
                                message,
                                data,
                            })
                        }
                        _ => Ok(obj.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = waiter.send(answer);
                }
            }
            return;
        }

        let Some(method) = method else {
            return;
        };
        let params = obj.get("params");
        let session_id = extract_acp_session_id(params);

        // 2. Server-to-client request (`method` + `id`).
        if let Some(id) = id_val {
            if method == "session/request_permission" {
                let params_val = params.cloned().unwrap_or(Value::Null);
                let req_key = acp_request_key(id);
                let target = {
                    let mut routes = self.routes.relock();
                    let lease_id = resolve_acp_lease_id(&routes, session_id.as_deref());
                    if let Some(lid) = lease_id {
                        routes.by_perm_req.insert(
                            req_key,
                            HeldAcpPermReq {
                                lease_id: lid,
                                id: id.clone(),
                                params: params_val.clone(),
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
                        .push(AcpLeaseEvent::Line(trimmed.to_owned()), true, sole)
                        .await;
                } else {
                    let _ = self.send_frame(&acp_permission_response_frame(
                        id.clone(),
                        &params_val,
                        &ApprovalDecision::Cancelled,
                    ));
                }
            } else {
                let _ = self.send_frame(&acp_method_not_found_frame(id.clone(), method));
            }
            return;
        }

        // 3. Notification (e.g. `session/update`).
        let target = {
            let routes = self.routes.relock();
            resolve_acp_lease_id(&routes, session_id.as_deref()).and_then(|lid| {
                routes
                    .leases
                    .get(&lid)
                    .cloned()
                    .map(|q| (q, routes.leases.len() == 1))
            })
        };
        if let Some((queue, sole)) = target {
            let is_control = params
                .and_then(|p| p.get("update").or(Some(p)))
                .and_then(Value::as_object)
                .and_then(|u| non_empty_str(u, "sessionUpdate"))
                .is_some_and(|kind| matches!(kind, "current_mode_update" | "config_option_update"));
            let _ = queue
                .push(AcpLeaseEvent::Line(trimmed.to_owned()), is_control, sole)
                .await;
        }
    }
}

fn extract_acp_session_id(params: Option<&Value>) -> Option<String> {
    let map = params?.as_object()?;
    non_empty_str(map, "sessionId")
        .or_else(|| non_empty_str(map, "session_id"))
        .map(str::to_owned)
}

fn resolve_acp_lease_id(routes: &AcpRoutes, session_id: Option<&str>) -> Option<u64> {
    if let Some(sid) = session_id {
        if let Some(&lid) = routes.by_session_id.get(sid) {
            return Some(lid);
        }
        // Explicitly addressed to another/closed ACP session: never misroute to a sibling!
        return None;
    }
    if routes.leases.len() == 1 {
        return routes.leases.keys().next().copied();
    }
    None
}

fn spawn_shared_agy_stderr(
    stderr: Option<tokio::process::ChildStderr>,
    server: Weak<AcpSharedServer>,
) -> tokio::task::JoinHandle<String> {
    const LINE_LIMIT: usize = 4096;
    tokio::spawn(async move {
        let Some(mut stderr) = stderr else {
            return String::new();
        };
        let mut tail: VecDeque<u8> = VecDeque::new();
        let mut current: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = match tokio::io::AsyncReadExt::read(&mut stderr, &mut buf).await {
                Ok(0) | Err(_) => 0,
                Ok(n) => n,
            };
            let at_eof = n == 0;
            for &byte in &buf[..n] {
                if byte == b'\n' {
                    forward_warning_line(&server, &current);
                    current.clear();
                } else if current.len() < LINE_LIMIT {
                    current.push(byte);
                }
            }
            tail.extend(&buf[..n]);
            let overflow = tail.len().saturating_sub(STDERR_TAIL_LIMIT_BYTES);
            if overflow > 0 {
                tail.drain(..overflow);
            }
            if at_eof {
                forward_warning_line(&server, &current);
                break;
            }
        }
        let bytes: Vec<u8> = tail.into_iter().collect();
        String::from_utf8_lossy(&bytes).trim().to_owned()
    })
}

fn forward_warning_line(server: &Weak<AcpSharedServer>, line: &[u8]) {
    let text = String::from_utf8_lossy(line);
    let Some(warning) = text.trim().strip_prefix("warning:") else {
        return;
    };
    if let Some(server) = server.upgrade() {
        server.broadcast_stderr_warning(warning.trim());
    }
}

/// Active lease held by one `AntigravitySessionRuntime` on an [`AcpSharedServer`].
pub struct AcpServerLease {
    lease_id: u64,
    pool: Weak<AcpSharedServerPool>,
    server: Arc<AcpSharedServer>,
    caps: AcpServerCaps,
    queue: Arc<LeaseQueue<AcpLeaseEvent>>,
    released: AtomicBool,
}

impl AcpServerLease {
    #[cfg(any(test, feature = "test-support"))]
    #[allow(dead_code)]
    pub fn server_id(&self) -> u64 {
        self.server.server_id()
    }

    /// Waits until this lease's delivery task has processed every event queued before this call.
    pub async fn flush_delivery(&self) {
        let (tx, rx) = oneshot::channel();
        if self.queue.push_control_now(AcpLeaseEvent::Barrier(tx)) {
            let _ = rx.await;
        }
    }

    pub fn pid(&self) -> Option<u32> {
        self.server.pid()
    }

    pub fn caps(&self) -> AcpServerCaps {
        self.caps
    }

    pub fn is_alive(&self) -> bool {
        !self.released.load(Ordering::SeqCst) && self.server.is_alive()
    }

    pub fn next_id(&self) -> u64 {
        self.server.next_id()
    }

    pub fn send_frame(&self, frame: &Value) -> Result<(), AgentError> {
        if self.released.load(Ordering::SeqCst) {
            return Err(AgentError::Transport {
                message: "agy acp lease already released".to_owned(),
            });
        }
        self.server.send_frame(frame)
    }

    pub fn start_rpc_call(
        &self,
        frame: &Value,
    ) -> Result<(u64, oneshot::Receiver<Result<Value, AcpRpcFailure>>), AcpRpcFailure> {
        if self.released.load(Ordering::SeqCst) {
            return Err(AcpRpcFailure::Agent(AgentError::Transport {
                message: "agy acp lease already released".to_owned(),
            }));
        }
        self.server.start_rpc_call(frame)
    }

    pub fn remove_rpc_waiter(&self, id: u64) {
        self.server.remove_rpc_waiter(id);
    }

    pub async fn rpc_call_timed(
        &self,
        frame: Value,
        timeout: Duration,
    ) -> Result<Value, AcpRpcFailure> {
        if self.released.load(Ordering::SeqCst) {
            return Err(AcpRpcFailure::Agent(AgentError::Transport {
                message: "agy acp lease already released".to_owned(),
            }));
        }
        self.server.rpc_call_timed(frame, timeout).await
    }

    pub fn bind_session(&self, session_id: &str) {
        self.server.bind_session(self.lease_id, session_id);
    }

    pub fn unbind_session(&self, session_id: &str) {
        self.server.unbind_session(self.lease_id, session_id);
    }

    pub fn clear_perm_req(&self, key: &str) {
        self.server.clear_perm_req(key);
    }

    pub fn queue(&self) -> Arc<LeaseQueue<AcpLeaseEvent>> {
        Arc::clone(&self.queue)
    }

    pub fn drain_server(&self) {
        SharedPool::drain_lease(&self.pool, &self.server);
    }

    pub fn release(&self) -> bool {
        if self.released.swap(true, Ordering::SeqCst) {
            return false;
        }
        self.server.unregister_lease(self.lease_id);
        SharedPool::release_lease(&self.pool, &self.server)
    }

    pub async fn release_and_wait_if_shutting_down(&self) {
        if self.release() {
            self.server.wait_exited().await;
        }
    }
}

impl Drop for AcpServerLease {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

/// Process pool multiplexing `agy acp` instances across sessions and workers.
pub type AcpSharedServerPool = SharedPool<AcpSharedServer>;

impl SharedPool<AcpSharedServer> {
    pub fn new(idle_timeout: Duration) -> Arc<Self> {
        let pool = Self::create((), idle_timeout);
        let weak_evict = Arc::downgrade(&pool);
        register_profile_evict_hook(move |profile_dir| {
            let pool = weak_evict.upgrade()?;
            Some(pool.evict_idle_where(|key| key.matches_profile_dir(profile_dir)))
        });
        pool
    }

    /// Acquires a lease on a live shared `agy acp` server matching `key`, spawning and
    /// initializing one if none is active (single-flight across concurrent callers).
    pub async fn acquire(
        self: &Arc<Self>,
        key: AcpServerKey,
    ) -> Result<Arc<AcpServerLease>, AgentError> {
        let (server, is_creator) = self.checkout(key, AcpSharedServer::new);

        let lease_id = NEXT_ACP_LEASE_ID.fetch_add(1, Ordering::Relaxed);
        let queue = LeaseQueue::new();
        server.register_lease(lease_id, Arc::clone(&queue));

        // Cancel-safe guard: if `acquire` is dropped mid-handshake (e.g. via `tokio::select!` on
        // turn cancellation), the pre-lease is released immediately and an abandoned initializing
        // server is evicted & terminated so a replacement turn starts clean.
        struct AcquireGuard {
            pool: Arc<AcpSharedServerPool>,
            server: Arc<AcpSharedServer>,
            lease_id: u64,
            armed: bool,
        }
        impl Drop for AcquireGuard {
            fn drop(&mut self) {
                if self.armed {
                    self.server.unregister_lease(self.lease_id);
                    let _ = self.pool.release_server_lease(&self.server);
                }
            }
        }
        let mut guard = AcquireGuard {
            pool: Arc::clone(self),
            server: Arc::clone(&server),
            lease_id,
            armed: true,
        };

        if is_creator {
            let opened = server.spawn_process(Arc::downgrade(self));
            self.launch(&server, opened, |server| async move {
                server.run_initialize().await.map(drop)
            })?;
        }

        let caps = server.wait_initialized().await?;
        guard.armed = false;
        Ok(Arc::new(AcpServerLease {
            lease_id,
            pool: Arc::downgrade(self),
            server,
            caps,
            queue,
            released: AtomicBool::new(false),
        }))
    }
}
