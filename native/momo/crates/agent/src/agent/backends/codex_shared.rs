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

use crate::relock::Relock;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use super::codex_cli::{
    ACCOUNT_READ_ID, APP_SERVER_HANDSHAKE_TIMEOUT, STEER_TIMEOUT,
    app_server_approval_response_frame, app_server_initialize_frame, app_server_initialized_frame,
    app_server_refusal_frame, describe_codex_exit, parse_jsonrpc_error,
};
use super::detect::{
    CliCommandSpec, build_tokio_command, finish_cli_child, spawn_bounded_stderr, spawn_cli_child,
};
use super::shared_server::{
    LeaseQueue, PooledServer, ServerLease, ServerState, SharedPool, account_revision,
    sanitize_shared_env, session_lease_fingerprint,
};
use crate::agent::parsers::codex_stream::{
    CodexServerRequest, codex_request_key, fieldless_mcp_form,
};
use crate::agent::types::{
    AgentError, AgentEvent, ApprovalDecision, BackendId, ProviderCliKind, SessionSpec,
};

static NEXT_SERVER_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_LEASE_ID: AtomicU64 = AtomicU64::new(1);

/// A synchronous Sound call can outlive the startup handshake.
pub(crate) const MCP_TOOL_TIMEOUT: Duration = Duration::from_secs(16 * 60);

/// How many parents [`CodexSharedServer::root_of`] follows before it gives a thread up.
const MAX_SUBAGENT_DEPTH: usize = 16;

/// Pool identity for a shared `codex app-server` process.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CodexServerKey {
    /// Owning momo session. `codex app-server` starts a per-thread `momo` MCP process from
    /// `thread/start` config, but a process shared across sessions is one global MCP name space
    /// away from routing one session's tool calls through another's `MOMO_SESSION_LEASE` (#35),
    /// so each session gets its own process.
    pub session_id: String,
    /// [`session_lease_fingerprint`] so a restarted session never reattaches to a process that may
    /// still hold a loaded thread whose `momo` MCP server carries the revoked proof.
    pub lease_fingerprint: Option<String>,
    restart: super::shared_server::BotRestart,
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
    pub fn from_spec(
        binary: PathBuf,
        is_windows: bool,
        spec: &SessionSpec,
        pool_revision: u64,
    ) -> Self {
        Self {
            session_id: spec.session_id.clone(),
            lease_fingerprint: session_lease_fingerprint(&spec.env),
            restart: super::shared_server::BotRestart::from_spec(spec),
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
pub enum CodexAppServerIo {
    /// Spawns the installed `codex app-server` process.
    Spawn,
    /// In-process server over a duplex pipe (unit tests).
    #[cfg(any(test, feature = "test-support"))]
    Loopback(Arc<dyn Fn() -> tokio::io::DuplexStream + Send + Sync>),
}

/// Event delivered from a shared `codex app-server` to one leased session's delivery task.
pub enum CodexLeaseEvent {
    /// Raw NDJSON stdout line routed to this lease.
    Line(String),
    /// The underlying shared server exited or crashed.
    ServerExited { exit_event: Option<AgentEvent> },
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
    /// A subagent's thread → the session thread it descends from, as Codex itself reported
    /// ([`CodexSharedServer::root_of`]). Only its requests are routed: its other lines would mix
    /// its turn into the session's.
    root_by_child: HashMap<String, String>,
    /// Requests waiting for [`CodexSharedServer::root_of`]. One that Codex settles meanwhile
    /// leaves the set and is never shown.
    tracing: HashSet<String>,
}

impl CodexRoutes {
    /// The bound session thread `thread_id` is or descends from, with its lease.
    fn root(&self, thread_id: &str) -> Option<(&str, u64)> {
        let root = self
            .root_by_child
            .get(thread_id)
            .map_or(thread_id, String::as_str);
        let (root, &lease) = self.by_thread_id.get_key_value(root)?;
        Some((root, lease))
    }

    fn unbind(&mut self, gone: impl Fn(&str, u64) -> bool) {
        self.by_thread_id
            .retain(|thread, lease| !gone(thread, *lease));
        let bound = &self.by_thread_id;
        self.root_by_child
            .retain(|_, root| bound.contains_key(root));
    }
}

/// One shared `codex app-server` process serving 0..N concurrent leased threads.
pub struct CodexSharedServer {
    state: ServerState<Self>,
    cli_version: Option<String>,
    can_accept_commands: OnceLock<bool>,
    rpc_waiters: StdMutex<HashMap<u64, oneshot::Sender<Result<Value, AgentError>>>>,
    routes: StdMutex<CodexRoutes>,
}

impl PooledServer for CodexSharedServer {
    type Key = CodexServerKey;
    type Io = CodexAppServerIo;
    type Caps = ();
    type Event = CodexLeaseEvent;
    const NAME: &'static str = "codex app-server";

    fn state(&self) -> &ServerState<Self> {
        &self.state
    }

    fn account_of(key: &Self::Key) -> Option<&str> {
        key.account_id.as_deref()
    }

    fn register_lease(&self, lease_id: u64, queue: Arc<LeaseQueue<CodexLeaseEvent>>) {
        self.routes.relock().leases.insert(lease_id, queue);
    }

    fn unregister_lease(&self, lease_id: u64) {
        let (queue, orphaned_reqs) = {
            let mut routes = self.routes.relock();
            routes.unbind(|_, owner| owner == lease_id);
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
        for (id, request, params) in orphaned_reqs {
            self.cancel_request(id, request, &params);
        }
        if let Some(queue) = queue {
            queue.close(true);
        }
    }
}

impl CodexSharedServer {
    fn new(key: CodexServerKey, cli_version: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            state: ServerState::new(key, &NEXT_SERVER_ID),
            cli_version,
            can_accept_commands: OnceLock::new(),
            rpc_waiters: StdMutex::new(HashMap::new()),
            routes: StdMutex::new(CodexRoutes::default()),
        })
    }

    pub fn send_frame(&self, frame: &Value) -> Result<(), AgentError> {
        let tx = self
            .stdin()
            .relock()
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

    pub async fn request(&self, frame: Value) -> Result<Value, AgentError> {
        let id = frame["id"].as_u64().ok_or_else(|| AgentError::Protocol {
            message: "app-server request without a numeric id".to_owned(),
        })?;
        let method = frame["method"].as_str().unwrap_or("request").to_owned();
        let (tx, rx) = oneshot::channel();
        self.rpc_waiters.relock().insert(id, tx);
        if let Err(error) = self.send_frame(&frame) {
            self.rpc_waiters.relock().remove(&id);
            return Err(error);
        }
        let timeout = if method == "turn/settings/update" {
            // Optional effort update. Never hold a steer behind an older server.
            std::time::Duration::from_millis(250)
        } else if method == "turn/steer"
            || method == "configRequirements/read"
            || (method == "config/read" && frame["params"]["includeLayers"] == true)
        {
            STEER_TIMEOUT
        } else if method == "mcpServer/tool/call" {
            MCP_TOOL_TIMEOUT
        } else {
            APP_SERVER_HANDSHAKE_TIMEOUT
        };
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(answer)) => {
                let mut response = answer?;
                if let Some(error) = response.get("error").filter(|error| !error.is_null()) {
                    // Only an unknown method or a turn that ended before arrival proves
                    // the message was not taken. Never retry an ambiguous failure.
                    if method == "turn/steer"
                        && (error["code"] == -32601
                            || (error["code"] == -32600
                                && error["message"] == "no active turn to steer"))
                    {
                        return Err(AgentError::UnsupportedCapability {
                            backend: BackendId::ProviderCli(ProviderCliKind::Codex),
                            capability: "mid_turn_steer".to_owned(),
                        });
                    }
                    let (code, message, _) = parse_jsonrpc_error(error);
                    return Err(AgentError::Protocol {
                        message: format!("{message} ({code})"),
                    });
                }
                Ok(response.get_mut("result").map_or(Value::Null, Value::take))
            }
            Ok(Err(_)) => Err(AgentError::Transport {
                message: format!("codex app-server ended before answering {method}"),
            }),
            Err(_) => {
                self.rpc_waiters.relock().remove(&id);
                Err(AgentError::Timeout {
                    operation: format!("codex app-server {method}"),
                })
            }
        }
    }

    pub fn clear_server_req(&self, key: &str) {
        self.routes.relock().by_server_req.remove(key);
    }

    fn bind_thread(&self, lease_id: u64, thread_id: &str) {
        self.routes
            .relock()
            .by_thread_id
            .insert(thread_id.to_owned(), lease_id);
    }

    fn unbind_thread(&self, lease_id: u64, thread_id: &str) {
        self.routes
            .relock()
            .unbind(|thread, owner| thread == thread_id && owner == lease_id);
    }

    fn register_turn_rpc(&self, lease_id: u64, rpc_id: u64) {
        self.routes.relock().by_turn_rpc.insert(rpc_id, lease_id);
    }

    fn cancel_turn_rpc(&self, rpc_id: u64) {
        self.routes.relock().by_turn_rpc.remove(&rpc_id);
    }

    fn open_stream(
        self: &Arc<Self>,
        io: &CodexAppServerIo,
        pool: Weak<CodexSharedServerPool>,
    ) -> Result<(), AgentError> {
        match io {
            CodexAppServerIo::Spawn => {
                let mut args = vec!["app-server".to_owned()];
                args.extend(self.key().extra_args.iter().cloned());
                let cmd_spec =
                    CliCommandSpec::new(self.key().binary.clone(), args, self.key().is_windows);
                let neutral_cwd = std::env::temp_dir();
                // Codex also accepts a key outside the OPENAI_* namespace.
                let env = &self.key().env;
                let remove: &[&str] = if env.contains_key("CODEX_HOME") {
                    &["CODEX_API_KEY"]
                } else {
                    &[]
                };
                let mut cmd = build_tokio_command(&cmd_spec, Some(&neutral_cwd), env, remove);
                self.key().restart.apply(&mut cmd);
                if std::env::var_os(PROXY_MARKER).is_some() {
                    let _ = self.can_accept_commands.set(false);
                }
                let (mut child, tree) = spawn_cli_child(
                    &mut cmd,
                    "codex app-server",
                    ProviderCliKind::Codex,
                    &self.key().binary,
                )?;
                let stderr = spawn_bounded_stderr(child.stderr.take());
                let pid = child.id();
                *self.state.pid.relock() = pid;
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
            #[cfg(any(test, feature = "test-support"))]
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
        *self.stdin().relock() = Some(stdin_tx);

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
        self.lifecycle().relock().shutdown_tx = Some(shutdown_tx);

        let server = Arc::clone(self);
        tokio::spawn(async move {
            // Bytes, not a `String`: a line that is no UTF-8 (a Windows tool printing in the computer's own code page)
            // would read as the end of the stream.
            let mut line = Vec::new();
            let mut stream_cancelled = false;
            loop {
                line.clear();
                let read = tokio::select! {
                    res = reader.read_until(b'\n', &mut line) => res.unwrap_or_default(),
                    _ = &mut shutdown_rx => {
                        stream_cancelled = true;
                        0
                    }
                };
                if read == 0 {
                    break;
                }
                server
                    .dispatch_raw_line(&String::from_utf8_lossy(&line))
                    .await;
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

            server.mark_exited();

            if let Some(pool) = pool.upgrade() {
                pool.evict_server(server.id());
            }

            // Wake any init waiter if the server died during initialize.
            server.state.handshake.fail_if_pending(&why);

            // Fail every pending RPC waiter.
            let waiters: Vec<oneshot::Sender<Result<Value, AgentError>>> = server
                .rpc_waiters
                .relock()
                .drain()
                .map(|(_, waiter)| waiter)
                .collect();
            for waiter in waiters {
                let _ = waiter.send(Err(why.clone()));
            }

            // Notify every still-attached lease unless shutdown was an intentional idle/drop stop
            // with 0 leases. Even when cancelled with active leases, notify them cleanly.
            let queues: Vec<Arc<LeaseQueue<CodexLeaseEvent>>> = {
                let mut routes = server.routes.relock();
                routes.unbind(|_, _| true);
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
            let _ = server.state.exited_tx.send(true);
        });
    }

    /// Answers a request no session takes, so the shared server never waits on a gone one.
    fn cancel_request(&self, id: Value, request: CodexServerRequest, params: &Value) {
        let frame = if request.approval_kind().is_some() {
            app_server_approval_response_frame(id, request, params, &ApprovalDecision::Cancelled)
        } else {
            app_server_refusal_frame(id, request, "")
        };
        let _ = self.send_frame(&frame);
    }

    /// Hands one server request to the session that owns its thread, or cancels it.
    async fn deliver_request(&self, frame: Value, request: CodexServerRequest) {
        let id = frame["id"].clone();
        let thread_id = extract_codex_thread_id(frame.get("params"));
        let target = {
            let mut routes = self.routes.relock();
            let owner = match thread_id.as_deref() {
                Some(thread) => routes
                    .root(thread)
                    .map(|(root, lease)| (lease, readdressed(&frame, root))),
                None => {
                    resolve_lease_id(&routes, None, None).map(|lease| (lease, frame.to_string()))
                }
            };
            owner.and_then(|(lease_id, line)| {
                let queue = routes.leases.get(&lease_id).cloned()?;
                routes.by_server_req.insert(
                    codex_request_key(&id),
                    HeldServerReq {
                        lease_id,
                        id: id.clone(),
                        request,
                        params: frame["params"].clone(),
                    },
                );
                Some((queue, line, routes.leases.len() == 1))
            })
        };
        if let Some((queue, line, sole)) = target {
            let _ = queue.push(CodexLeaseEvent::Line(line), true, sole).await;
        } else {
            self.cancel_request(id, request, &frame["params"]);
        }
    }

    /// Finds the session thread a subagent's thread descends from by asking Codex, which names
    /// each thread's `parentThreadId`. 0.179.0 announces no `thread/started` for a subagent, and
    /// the parent's own items can arrive after the subagent's first request. Any thread whose
    /// ancestors reach no bound one stays unowned, never given to a sibling session.
    async fn root_of(&self, thread_id: &str) {
        let mut at = thread_id.to_owned();
        for _ in 0..MAX_SUBAGENT_DEPTH {
            let read = self
                .request(json!({
                    "jsonrpc": "2.0",
                    "id": self.next_id(),
                    "method": "thread/read",
                    "params": { "threadId": at },
                }))
                .await;
            let Ok(read) = read else { return };
            let thread = &read["thread"];
            let Some(parent) = thread["parentThreadId"].as_str() else {
                return;
            };
            if thread["id"].as_str() != Some(at.as_str()) {
                return;
            }
            let mut routes = self.routes.relock();
            if let Some(root) = routes.root(parent).map(|(root, _)| root.to_owned()) {
                routes.root_by_child.insert(thread_id.to_owned(), root);
                return;
            }
            drop(routes);
            at = parent.to_owned();
        }
    }

    async fn dispatch_raw_line(self: &Arc<Self>, raw_line: &str) {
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
                &self.key().account_id,
                self.key().env.get("CODEX_HOME"),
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
                let waiter = self.rpc_waiters.relock().remove(&rpc_id);
                if let Some(waiter) = waiter {
                    let _ = waiter.send(Ok(value));
                    return;
                }
                let target = {
                    let mut routes = self.routes.relock();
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
                self.key().account_id.as_deref(),
                self.key().env.get("CODEX_HOME").map(String::as_str),
                obj.get("params"),
            );
            return;
        }

        let params = obj.get("params");
        let thread_id = extract_codex_thread_id(params);
        let server_req_id = obj.get("id").filter(|id| id.is_string() || id.is_number());

        // 3. Server-to-client request (`method` + `id`).
        if let Some(id) = server_req_id {
            let req = CodexServerRequest::classify(method, params);
            // A plain MCP yes/no goes to its session too: Full Access accepts it, the other modes
            // refuse it there.
            if req.approval_kind().is_none() && !fieldless_mcp_form(method, params) {
                let _ = self.send_frame(&app_server_refusal_frame(id.clone(), req, method));
                return;
            }
            let stray = thread_id.filter(|thread| {
                let routes = self.routes.relock();
                !routes.leases.is_empty() && routes.root(thread).is_none()
            });
            let Some(thread) = stray else {
                self.deliver_request(value, req).await;
                return;
            };
            // Codex's answer comes through this same reader, so the question never blocks it.
            let key = codex_request_key(id);
            self.routes.relock().tracing.insert(key.clone());
            let server = Arc::clone(self);
            tokio::spawn(async move {
                server.root_of(&thread).await;
                if server.routes.relock().tracing.remove(&key) {
                    server.deliver_request(value, req).await;
                }
            });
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
            let mut routes = self.routes.relock();
            let mut lease_id =
                resolve_lease_id(&routes, thread_id.as_deref(), resolved_req_key.as_deref());
            let mut line = raw_line.to_owned();
            if let Some(req_key) = resolved_req_key.as_deref() {
                routes.tracing.remove(req_key);
                let held = routes.by_server_req.remove(req_key);
                // A subagent's settled request closes the card its session holds.
                if lease_id.is_none()
                    && let Some(held) = held
                    && let Some((root, _)) = thread_id.as_deref().and_then(|t| routes.root(t))
                {
                    lease_id = Some(held.lease_id);
                    line = readdressed(&value, root);
                }
            }
            lease_id.and_then(|lid| {
                routes
                    .leases
                    .get(&lid)
                    .cloned()
                    .map(|q| (q, line, routes.leases.len() == 1))
            })
        };

        if let Some((queue, line, sole)) = target {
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
                .push(CodexLeaseEvent::Line(line), is_control, sole)
                .await;
        }
    }

    async fn run_initialize(&self) -> Result<(), AgentError> {
        let hello = self
            .request(app_server_initialize_frame(self.next_id()))
            .await?;
        // Check the running server, including when a launcher or update changed the binary.
        let agent = hello["userAgent"].as_str().unwrap_or_default();
        let product = agent.split_whitespace().next().unwrap_or_default();
        let env = &self.key().env;
        let eligible = product.split_once('/').is_some_and(|(_, v)| {
            crate::agent::cli_manager::recipes::is_plain_version(v)
                && momo_base::tailscale::compare_versions(v, "0.180.0").is_some_and(|o| o.is_ge())
        }) && !env.keys().any(|k| k.eq_ignore_ascii_case(PROXY_MARKER));
        self.can_accept_commands.get_or_init(|| eligible);
        self.send_frame(&app_server_initialized_frame())?;
        if self.key().env.contains_key("CODEX_HOME")
            && let Some(id) = &self.key().account_id
            && crate::accounts::shared_registry()
                .get_account(id)
                .is_some_and(|a| a.identity.email.is_none() || a.identity.plan_tier.is_none())
        {
            let _ = self.send_frame(&json!({
                "id": ACCOUNT_READ_ID,
                "method": "account/read",
                "params": { "refreshToken": false }
            }));
        }
        Ok(())
    }
}

/// A subagent's line as its session's own: the session follows (and resumes) the thread its lines
/// name, which must stay its own.
fn readdressed(frame: &Value, root: &str) -> String {
    let mut frame = frame.clone();
    for key in ["threadId", "conversationId"] {
        if let Some(thread) = frame["params"].get_mut(key) {
            *thread = json!(root);
        }
    }
    frame.to_string()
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
pub type CodexServerLease = ServerLease<CodexSharedServer>;

pub(super) const PROXY_MARKER: &str = "CODEX_NETWORK_PROXY_ACTIVE";

impl ServerLease<CodexSharedServer> {
    /// Consult the original request. A child's thread id is rewritten for delivery only.
    pub(super) fn own_command(&self, id: &Value, params: &Value) -> bool {
        let routes = self.server.routes.relock();
        let held = routes.by_server_req.get(&codex_request_key(id));
        self.server.can_accept_commands.get() == Some(&true)
            && held
                .is_some_and(|h| h.lease_id == self.lease_id && h.id == *id && h.params == *params)
    }

    pub fn send_frame(&self, frame: &Value) -> Result<(), AgentError> {
        self.check_active()?;
        self.server.send_frame(frame)
    }

    pub async fn request(&self, frame: Value) -> Result<Value, AgentError> {
        self.check_active()?;
        self.server.request(frame).await
    }

    pub fn bind_thread(&self, thread_id: &str) {
        self.server.bind_thread(self.lease_id, thread_id);
    }

    pub fn unbind_thread(&self, thread_id: &str) {
        self.server.unbind_thread(self.lease_id, thread_id);
    }

    pub fn register_turn_rpc(&self, rpc_id: u64) {
        self.server.register_turn_rpc(self.lease_id, rpc_id);
    }

    pub fn cancel_turn_rpc(&self, rpc_id: u64) {
        self.server.cancel_turn_rpc(rpc_id);
    }

    pub fn clear_server_req(&self, key: &str) {
        self.server.clear_server_req(key);
    }
}

/// Process pool multiplexing `codex app-server` instances across sessions/workers.
pub type CodexSharedServerPool = SharedPool<CodexSharedServer>;

impl SharedPool<CodexSharedServer> {
    pub fn new(io: CodexAppServerIo, idle_timeout: Duration) -> Arc<Self> {
        Self::create(io, idle_timeout)
    }

    /// Acquires a lease on a live shared `codex app-server` matching `key`, spawning and
    /// initializing one if none is active (single-flight across concurrent callers).
    pub async fn acquire(
        self: &Arc<Self>,
        key: CodexServerKey,
        cli_version: Option<String>,
    ) -> Result<Arc<CodexServerLease>, AgentError> {
        self.acquire_lease(
            key,
            |key| CodexSharedServer::new(key, cli_version),
            &NEXT_LEASE_ID,
            |server| {
                let opened = server.open_stream(&self.io, Arc::downgrade(self));
                self.launch(server, opened, |server| async move {
                    server.run_initialize().await
                })
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subagent_belongs_to_its_own_session_until_that_thread_goes() {
        let mut routes = CodexRoutes {
            by_thread_id: HashMap::from([("a".into(), 1), ("b".into(), 2)]),
            root_by_child: HashMap::from([("a-kid".into(), "a".into())]),
            ..Default::default()
        };
        assert_eq!(routes.root("a-kid"), Some(("a", 1)));
        assert_eq!(routes.root("b"), Some(("b", 2)));
        assert_eq!(routes.root("stranger"), None);
        routes.unbind(|_, lease| lease == 1);
        assert_eq!(routes.root("a-kid"), None);
        assert!(routes.root_by_child.is_empty());
        assert_eq!(routes.root("b"), Some(("b", 2)));
    }

    /// As for `agy acp` (#1045): what comes before the answer to `initialize` neither ends the stream nor fills the
    /// queue nobody reads yet.
    #[tokio::test]
    async fn noise_before_the_answer_does_not_hide_it() {
        for noise in [
            b"\xc7\xd1\xb1\xdb\n".to_vec(),
            br#"{"method":"some/notice","params":{}}
"#
            .repeat(600),
        ] {
            let io = CodexAppServerIo::Loopback(Arc::new(move || {
                let (client, server) = tokio::io::duplex(64 * 1024);
                let noise = noise.clone();
                tokio::spawn(async move {
                    let mut server = BufReader::new(server);
                    let mut line = String::new();
                    server.read_line(&mut line).await.unwrap();
                    let id = serde_json::from_str::<Value>(&line).unwrap()["id"].clone();
                    server.write_all(&noise).await.unwrap();
                    let answer = format!("{}\n", json!({"id": id, "result": {}}));
                    server.write_all(answer.as_bytes()).await.unwrap();
                    // Up until the pool lets go of its end.
                    while server.read_line(&mut line).await.is_ok_and(|n| n > 0) {}
                });
                client
            }));
            let pool = CodexSharedServerPool::new(io, Duration::ZERO);
            let spec = SessionSpec::new("noisy", ".");
            let key = CodexServerKey::from_spec("codex".into(), false, &spec, 0);
            let lease = tokio::time::timeout(Duration::from_secs(10), pool.acquire(key, None))
                .await
                .expect("the answer behind the noise was read")
                .unwrap();
            assert!(lease.is_alive());
        }
    }
}
