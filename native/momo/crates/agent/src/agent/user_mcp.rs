//! Momo MCP projection for hosted sessions. A project definition shadows the
//! user's entry. Secrets stay on the host and tokens are bound to the exact URL.
//! Other clients' configuration is available only via explicit Settings imports.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::agent::SessionSpec;
use crate::agent::backends::{
    detect,
    direct_api::{
        DirectApiHttpRequest, ToolExecutionResult, ToolSchema, mcp_event_stream, post_json,
    },
};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::time::{Duration, timeout};

/// Momo's own MCP server's name in every backend's config: a person's server of that name never replaces it.
pub const RESERVED_NAME: &str = "momo";

/// A token that runs out within this long is treated as already expired: the session would start with it dead.
const EXPIRY_MARGIN_MS: i64 = 30_000;

/// The native store and the host access policy for a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMcpSource {
    /// The user's .momo folder.
    pub root: PathBuf,
    /// A bot's host MCP scope (`BotRecord::host_mcp`): `None` = every server, a list = only those names.
    pub allowed: Option<Vec<String>>,
}

/// How a server is reached, with every value resolved.
#[derive(Clone, PartialEq, Eq)]
pub enum UserMcpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        cwd: Option<String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
    Sse {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

impl UserMcpTransport {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Stdio { .. } => "stdio",
            Self::Http { .. } => "http",
            Self::Sse { .. } => "sse",
        }
    }
}

impl fmt::Debug for UserMcpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stdio {
                command, args, env, ..
            } => f
                .debug_struct("Stdio")
                .field("command", command)
                .field("args", &args.len())
                .field("env", &env.keys().collect::<Vec<_>>())
                .finish(),
            Self::Http { url, headers } | Self::Sse { url, headers } => f
                .debug_struct(if matches!(self, Self::Http { .. }) {
                    "Http"
                } else {
                    "Sse"
                })
                .field("url", url)
                .field("headers", &headers.keys().collect::<Vec<_>>())
                .finish(),
        }
    }
}

/// One server the session gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMcpServer {
    pub name: String,
    pub transport: UserMcpTransport,
}

/// Why a configured server stays out of the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserMcpSkip {
    /// Named `momo`, Momo's own server.
    Reserved,
    /// Turned off by the person (`enabled: false`, `disabledServers`).
    Disabled,
    /// Outside the bot's host MCP scope.
    NotAllowed,
    /// Declares an OAuth sign-in that has no stored credential.
    SignInNeeded,
    /// Its stored access token has run out.
    SignInExpired,
    /// Its credential is sealed by stock's credential cipher, which only omp opens.
    CredentialSealed,
    /// A `!command` value, which only omp runs.
    CommandValue,
    /// No command or URL, or an unknown `type`.
    Invalid,
    /// The backend cannot reach it this way (its transport, its working folder or its name).
    Unsupported,
}

impl UserMcpSkip {
    /// The stable code a listing shows (`get_session_mcp`, `extensions.mcp_servers`).
    pub const fn code(self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Disabled => "disabled",
            Self::NotAllowed => "not_allowed",
            Self::SignInNeeded => "sign_in_needed",
            Self::SignInExpired => "sign_in_expired",
            Self::CredentialSealed => "credential_sealed",
            Self::CommandValue => "command_value",
            Self::Invalid => "invalid",
            Self::Unsupported => "unsupported",
        }
    }
}

/// The servers a session gets and the ones left out (by name, never with a value).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserMcp {
    pub servers: Vec<UserMcpServer>,
    pub skipped: Vec<(String, UserMcpSkip)>,
}

impl UserMcp {
    /// The servers of a hosted session that may use tools; nothing for a one-off or tool-less session, a session the
    /// host did not start, or one without a source.
    pub fn for_session(spec: &SessionSpec) -> Self {
        Self::for_project(spec, Some(&spec.cwd))
    }

    fn for_project(spec: &SessionSpec, project: Option<&Path>) -> Self {
        match &spec.user_mcp {
            Some(source) if spec.hosted && !spec.disable_tools && !spec.ephemeral => load_config(
                source,
                project,
                crate::clock::wall_ms() as i64,
                &std::env::vars().collect(),
            ),
            _ => Self::default(),
        }
    }

    /// Reads `source` for a session in `cwd` at `now_ms`.
    pub fn load(source: &UserMcpSource, cwd: &Path, now_ms: i64) -> Self {
        let env: BTreeMap<String, String> = std::env::vars().collect();
        load_with_env(source, cwd, now_ms, &env)
    }

    /// Leaves out every server `keep` refuses, as [`UserMcpSkip::Unsupported`].
    pub fn retain(&mut self, mut keep: impl FnMut(&UserMcpServer) -> bool) {
        let mut kept = Vec::with_capacity(self.servers.len());
        for server in self.servers.drain(..) {
            if keep(&server) {
                kept.push(server);
            } else {
                self.skipped.push((server.name, UserMcpSkip::Unsupported));
            }
        }
        self.servers = kept;
    }

    pub fn is_empty(&self) -> bool {
        self.servers.is_empty()
    }

    /// Leaves out what `backend` does not hand its agent, as each backend's launch does: Claude Code and Antigravity
    /// take no stdio server with its own working folder, Codex no SSE server and no name outside `[A-Za-z0-9_-]`,
    /// Direct API and Antigravity no legacy SSE server (agy declares `mcpCapabilities.http` only), and every other backend none.
    pub fn keep_reachable(&mut self, backend: crate::agent::types::BackendId) {
        use crate::agent::types::{BackendId, ProviderCliKind};
        self.retain(|server| match (backend, &server.transport) {
            (
                BackendId::ProviderCli(ProviderCliKind::ClaudeCode | ProviderCliKind::Antigravity),
                UserMcpTransport::Stdio { cwd: Some(_), .. },
            ) => false,
            (BackendId::ProviderCli(ProviderCliKind::ClaudeCode), _) => true,
            (
                BackendId::ProviderCli(ProviderCliKind::Antigravity) | BackendId::DirectApi(_),
                transport,
            ) => !matches!(transport, UserMcpTransport::Sse { .. }),
            (BackendId::ProviderCli(ProviderCliKind::Codex), transport) => {
                crate::agent::backends::codex_cli::codex_server_name(&server.name)
                    && !matches!(transport, UserMcpTransport::Sse { .. })
            }
            _ => false,
        });
    }

    /// SHA-256 over every server the session gets, with its resolved values (a signed-in server's bearer token
    /// too), never the values themselves. A backend whose process or thread holds the servers it was opened with
    /// (Antigravity's `agy acp`, Codex's `app-server`) compares it before each turn and reopens on a difference: a
    /// server added, signed in to or refreshed since then reaches the session at its next turn, with no restart
    /// (Mobbin, #186: a sign-in made from an open Antigravity chat never reached it).
    pub fn fingerprint(&self) -> String {
        use std::fmt::Write as _;
        let mut text = String::new();
        let mut field = |value: &str| {
            let _ = write!(text, "{}:{value};", value.len());
        };
        for server in &self.servers {
            field(&server.name);
            field(server.transport.kind());
            match &server.transport {
                UserMcpTransport::Stdio {
                    command,
                    args,
                    env,
                    cwd,
                } => {
                    field(command);
                    args.iter().for_each(|arg| field(arg));
                    field("env");
                    env.iter().for_each(|(k, v)| {
                        field(k);
                        field(v);
                    });
                    field(cwd.as_deref().unwrap_or("\u{0}"));
                }
                UserMcpTransport::Http { url, headers }
                | UserMcpTransport::Sse { url, headers } => {
                    field(url);
                    headers.iter().for_each(|(k, v)| {
                        field(k);
                        field(v);
                    });
                }
            }
            field("\u{1}");
        }
        crate::sha256_hex(text.as_bytes())
    }
}

/// [`UserMcp::fingerprint`] of what `spec`'s session gets now ([`UserMcp::for_session`]).
pub fn session_fingerprint(spec: &SessionSpec) -> String {
    UserMcp::for_session(spec).fingerprint()
}

pub(crate) fn load_with_env(
    source: &UserMcpSource,
    cwd: &Path,
    now_ms: i64,
    env: &BTreeMap<String, String>,
) -> UserMcp {
    load_config(source, Some(cwd), now_ms, env)
}

fn load_config(
    source: &UserMcpSource,
    project: Option<&Path>,
    now_ms: i64,
    env: &BTreeMap<String, String>,
) -> UserMcp {
    let root = &source.root;
    let user_file = root.join("mcp.json");
    let user_doc = read_json(&user_file);
    let mut files = Vec::new();
    if let Some(cwd) = project
        && user_doc
            .as_ref()
            .is_none_or(|doc| doc["enableProjectConfig"] != false)
    {
        files.push(cwd.join(".momo/mcp.json"));
    }
    files.push(user_file.clone());
    let names_in = |key: &str| -> BTreeSet<String> {
        user_doc
            .as_ref()
            .and_then(|doc| doc.get(key))
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let disabled = names_in("disabledServers");
    let enabled = names_in("enabledServers");

    let mut seen = BTreeSet::new();
    let mut out = UserMcp::default();
    let auth = read_json(&root.join("mcp-auth.json")).unwrap_or_default();
    for file in files {
        let doc = if file == user_file {
            user_doc.clone()
        } else {
            read_json(&file)
        };
        let Some(servers) = doc
            .as_ref()
            .and_then(|doc| doc.get("mcpServers"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        for (name, raw) in servers {
            if !seen.insert(name.clone()) {
                continue;
            }
            let skip = |reason| (name.clone(), reason);
            if name.trim().is_empty() || name.chars().any(char::is_control) {
                out.skipped.push(skip(UserMcpSkip::Invalid));
                continue;
            }
            if name.eq_ignore_ascii_case(RESERVED_NAME)
                || matches!(name.as_str(), "momo-memory" | "agent-desktop")
            {
                out.skipped.push(skip(UserMcpSkip::Reserved));
                continue;
            }
            let Some(raw) = raw.as_object() else {
                out.skipped.push(skip(UserMcpSkip::Invalid));
                continue;
            };
            let entry_enabled = match raw.get("enabled") {
                Some(Value::Bool(on)) => *on,
                Some(Value::String(text)) => {
                    !matches!(text.to_ascii_lowercase().as_str(), "false" | "0")
                }
                _ => true,
            };
            if disabled.contains(name) || (!entry_enabled && !enabled.contains(name)) {
                out.skipped.push(skip(UserMcpSkip::Disabled));
                continue;
            }
            if source
                .allowed
                .as_ref()
                .is_some_and(|allowed| !allowed.iter().any(|a| a == name))
            {
                out.skipped.push(skip(UserMcpSkip::NotAllowed));
                continue;
            }
            match resolve(raw, env, now_ms, &auth) {
                Ok(transport) => out.servers.push(UserMcpServer {
                    name: name.clone(),
                    transport,
                }),
                Err(reason) => out.skipped.push(skip(reason)),
            }
        }
    }
    out
}

/// One entry, resolved: values expanded, the sign-in attached.
fn resolve(
    raw: &Map<String, Value>,
    env: &BTreeMap<String, String>,
    now_ms: i64,
    credentials: &Value,
) -> Result<UserMcpTransport, UserMcpSkip> {
    let text = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_owned);
    let kind = text("type");
    let command = text("command");
    let raw_url = text("url");
    match kind.as_deref() {
        None | Some("stdio") if command.is_some() => {
            let command = expand(command.as_deref().unwrap_or_default(), env);
            let args = raw
                .get("args")
                .and_then(Value::as_array)
                .map(|args| {
                    args.iter()
                        .filter_map(Value::as_str)
                        .map(|arg| expand(arg, env))
                        .collect()
                })
                .unwrap_or_default();
            let literal = raw.get("envPolicy").and_then(Value::as_str) == Some("literal");
            let env_map = resolved_map(raw.get("env"), env, literal)?;
            let cwd = text("cwd").map(|cwd| expand(&cwd, env));
            if command.trim().is_empty() {
                return Err(UserMcpSkip::Invalid);
            }
            Ok(UserMcpTransport::Stdio {
                command,
                args,
                env: env_map,
                cwd,
            })
        }
        Some("http" | "sse") if raw_url.is_some() => {
            let raw_url = raw_url.unwrap_or_default();
            let url = expand(&raw_url, env);
            let locked = raw.get("headerPolicy").and_then(Value::as_str) == Some("origin-locked");
            let mut headers = resolved_map(raw.get("headers"), env, locked)?;
            let auth = raw.get("auth").and_then(Value::as_object);
            let auth_type = auth
                .and_then(|auth| auth.get("type"))
                .and_then(Value::as_str);
            let declares_oauth = auth_type == Some("oauth") || raw.contains_key("oauth");
            let has_header = headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("authorization"));
            if !has_header || declares_oauth {
                let credential = &credentials[&url];
                if let Some(access) = credential["access"].as_str().filter(|a| !a.is_empty()) {
                    if credential["expires"]
                        .as_i64()
                        .is_some_and(|at| at <= now_ms + EXPIRY_MARGIN_MS)
                    {
                        return Err(UserMcpSkip::SignInExpired);
                    }
                    headers.retain(|k, _| !k.eq_ignore_ascii_case("authorization"));
                    headers.insert("Authorization".into(), format!("Bearer {access}"));
                } else if declares_oauth && !has_header {
                    return Err(UserMcpSkip::SignInNeeded);
                }
            }
            Ok(if kind.as_deref() == Some("sse") {
                UserMcpTransport::Sse { url, headers }
            } else {
                UserMcpTransport::Http { url, headers }
            })
        }
        _ => Err(UserMcpSkip::Invalid),
    }
}

/// An `env`/`headers` map with stock's value rules: `${NAME}` expanded, a value naming a variable replaced by it, an
/// empty result dropped; `literal` keeps every value as written. A `!command` value refuses the server.
fn resolved_map(
    value: Option<&Value>,
    env: &BTreeMap<String, String>,
    literal: bool,
) -> Result<BTreeMap<String, String>, UserMcpSkip> {
    let mut out = BTreeMap::new();
    let Some(map) = value.and_then(Value::as_object) else {
        return Ok(out);
    };
    for (key, value) in map {
        let Some(value) = value.as_str() else {
            continue;
        };
        if literal {
            out.insert(key.clone(), value.to_owned());
            continue;
        }
        let value = expand(value, env);
        if value.starts_with('!') {
            return Err(UserMcpSkip::CommandValue);
        }
        let value = env
            .get(&value)
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or(value);
        if !value.is_empty() {
            out.insert(key.clone(), value);
        }
    }
    Ok(out)
}

/// Stock's `expandEnvVars`: `${NAME}` takes the variable (an empty one too) and stays literal when unset;
/// `${NAME:-default}` takes the default when the variable is unset or empty.
fn expand(text: &str, env: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let tail = &rest[start + 2..];
        let Some(end) = tail.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &tail[..end];
        let (name, default) = match inner.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (inner, None),
        };
        if name.is_empty() || name.contains(':') {
            out.push_str(&rest[start..start + 2 + end + 1]);
        } else {
            match (env.get(name), default) {
                (Some(value), None) => out.push_str(value),
                (Some(value), Some(_)) if !value.is_empty() => out.push_str(value),
                (_, Some(default)) => out.push_str(default),
                (None, None) => out.push_str(&rest[start..start + 2 + end + 1]),
            }
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Both management and projection reject links to legacy stores.
pub fn native_directory(dir: &Path) -> bool {
    dir.is_absolute()
        && !dir
            .components()
            .any(|p| p.as_os_str().eq_ignore_ascii_case(".omp"))
        && match fs::symlink_metadata(dir) {
            Ok(m) => {
                m.is_dir()
                    && dir.canonicalize().is_ok_and(|p| {
                        !p.components()
                            .any(|c| c.as_os_str().eq_ignore_ascii_case(".omp"))
                    })
            }
            Err(e) => {
                e.kind() == std::io::ErrorKind::NotFound
                    && dir.parent().is_some_and(native_directory)
            }
        }
}

fn read_json(path: &Path) -> Option<Value> {
    if !native_directory(path.parent()?) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    value.is_object().then_some(value)
}

/// The Settings connection test uses the same expansion and managed client
/// as a Direct API turn. No project or user file is written for a draft.
pub async fn test_server(root: &Path, cwd: &Path, config: &Value) -> Option<Vec<String>> {
    let auth = read_json(&root.join("mcp-auth.json")).unwrap_or_default();
    let transport = resolve(
        config.as_object()?,
        &std::env::vars().collect(),
        crate::clock::wall_ms() as i64,
        &auth,
    )
    .ok()?;
    let mut client = McpClient::connect(transport, cwd).await?;
    Some(
        client
            .list()
            .await?
            .into_iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
            .collect(),
    )
}

// Stock's mcp/client runs inside omp. A Direct API turn has no omp process.
// Keep the initialized connection and wire names private to the turn that listed them.
const MCP_RESPONSE_LIMIT: usize = 4 * 1024 * 1024;
const MCP_VERSION: &str = "2025-06-18";
enum ConnectionKind {
    Stdio {
        _tree: detect::ChildProcessTree,
        child: Box<Child>,
        output: BufReader<ChildStdout>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
        events: Option<Box<Events>>,
    },
}

struct Events {
    body: hyper::body::Incoming,
    decoder: crate::agent::SseFrameDecoder,
}

impl Events {
    fn new(body: hyper::body::Incoming) -> Self {
        Self {
            body,
            decoder: Default::default(),
        }
    }

    // One request in flight. Ignore notifications, cap the bytes read for each reply.
    async fn next(&mut self, id: Option<u64>) -> Option<Value> {
        use http_body_util::BodyExt;
        let mut left = MCP_RESPONSE_LIMIT;
        while let Some(frame) = self.body.frame().await {
            let Ok(chunk) = frame.ok()?.into_data() else {
                continue;
            };
            left = left.checked_sub(chunk.len())?;
            for event in self.decoder.push_bytes(&chunk).ok()? {
                if let Some(id) = id {
                    let Ok(message) = serde_json::from_str::<Value>(&event.data) else {
                        continue;
                    };
                    if message["id"] == id {
                        return Some(message);
                    }
                } else if event.event.as_deref() == Some("endpoint") {
                    return Some(Value::String(event.data));
                }
            }
        }
        None
    }
}

struct McpClient {
    connection: ConnectionKind,
    seq: u64,
}

// Windows' bare executable lookup misses npm's npx.cmd. Search only absolute
// PATH entries, without adding the checkout. Give the resolved file and
// separate arguments to Rust's batch launcher so it handles cmd.exe escaping.
#[cfg(any(windows, test))]
fn windows_stdio_program(
    command: &str,
    runtime: &BTreeMap<String, String>,
    server: &BTreeMap<String, String>,
) -> PathBuf {
    let given = Path::new(command);
    if command.contains(['\\', '/', ':']) || given.extension().is_some() {
        return given.to_owned();
    }
    let path = server
        .iter()
        .rev()
        .chain(runtime.iter().rev())
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| std::ffi::OsString::from(value))
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let dirs: Vec<_> = std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .collect();
    let names = momo_base::launch::launcher_names(command, "win32");
    detect::find_in_dirs(&dirs, &names, true).unwrap_or_else(|| given.to_owned())
}

impl McpClient {
    async fn connect(transport: UserMcpTransport, root: &Path) -> Option<Self> {
        let legacy = matches!(&transport, UserMcpTransport::Sse { .. });
        let connection = match transport {
            UserMcpTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                use std::process::Stdio;
                let mut runtime_env = BTreeMap::new();
                detect::with_host_tool_env(&mut runtime_env).await;
                runtime_env.retain(|key, _| !key.to_ascii_uppercase().starts_with("MOMO_"));
                #[cfg(windows)]
                let command = windows_stdio_program(&command, &runtime_env, &env);
                let mut cmd = Command::new(command);
                cmd.envs(runtime_env);
                detect::scrub_ambient_auth_command(&mut cmd, &[]);
                for key in std::env::vars_os().map(|(key, _)| key) {
                    if key
                        .to_string_lossy()
                        .to_ascii_uppercase()
                        .starts_with("MOMO_")
                    {
                        cmd.env_remove(key);
                    }
                }
                cmd.args(args)
                    .envs(env)
                    .current_dir(cwd.map_or_else(|| root.to_owned(), |path| root.join(path)))
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                #[cfg(unix)]
                crate::sys::own_group(cmd.as_std_mut());
                let (mut child, tree) = detect::spawn_managed_child(&mut cmd, "mcp").ok()?;
                let output = BufReader::new(child.stdout.take()?);
                ConnectionKind::Stdio {
                    _tree: tree,
                    child: Box::new(child),
                    output,
                }
            }
            UserMcpTransport::Http {
                mut url,
                mut headers,
            }
            | UserMcpTransport::Sse {
                mut url,
                mut headers,
            } => {
                headers.retain(|key, _| {
                    !matches!(
                        key.to_ascii_lowercase().as_str(),
                        "host"
                            | "connection"
                            | "content-type"
                            | "content-length"
                            | "transfer-encoding"
                            | "accept"
                            | "mcp-session-id"
                            | "mcp-protocol-version"
                    )
                });
                let events = if legacy {
                    let response = mcp_event_stream(&url, &headers).await.ok()?;
                    if !response.status().is_success() {
                        return None;
                    }
                    let mut events = Events::new(response.into_body());
                    let base = url::Url::parse(&url).ok()?;
                    let endpoint = base.join(events.next(None).await?.as_str()?).ok()?;
                    if base.origin() != endpoint.origin() {
                        return None;
                    }
                    url = endpoint.into();
                    Some(Box::new(events))
                } else {
                    None
                };
                ConnectionKind::Http {
                    url,
                    headers,
                    events,
                }
            }
        };
        let mut client = Self { connection, seq: 0 };
        let init = client
            .request(
                "initialize",
                json!({
                    "protocolVersion":MCP_VERSION, "capabilities":{},
                    "clientInfo":{"name":"Momo","version":env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;
        if let ConnectionKind::Http {
            headers,
            events: None,
            ..
        } = &mut client.connection
        {
            headers.insert(
                "mcp-protocol-version".into(),
                init["protocolVersion"].as_str()?.to_owned(),
            );
        }
        client
            .request("notifications/initialized", json!({}))
            .await?;
        Some(client)
    }

    async fn request(&mut self, method: &str, params: Value) -> Option<Value> {
        self.seq += 1;
        let mut request = json!({"jsonrpc":"2.0","method":method,"params":params});
        let notify = method == "notifications/initialized";
        if !notify {
            request["id"] = json!(self.seq);
        }
        let response = match &mut self.connection {
            ConnectionKind::Stdio { child, output, .. } => {
                let mut bytes = serde_json::to_vec(&request).ok()?;
                bytes.push(b'\n');
                let stdin = child.stdin.as_mut()?;
                stdin.write_all(&bytes).await.ok()?;
                stdin.flush().await.ok()?;
                if notify {
                    return Some(Value::Null);
                }
                let mut reader = output.take(MCP_RESPONSE_LIMIT as u64);
                loop {
                    bytes.clear();
                    if reader.read_until(b'\n', &mut bytes).await.ok()? == 0 {
                        return None;
                    }
                    let response: Value = serde_json::from_slice(&bytes).ok()?;
                    if response["id"] == self.seq {
                        break response;
                    }
                }
            }
            ConnectionKind::Http {
                url,
                headers,
                events,
            } => {
                use http_body_util::BodyExt;
                let response = post_json(&DirectApiHttpRequest::mcp(url, headers, request))
                    .await
                    .ok()?;
                if !response.status().is_success() {
                    return None;
                }
                if let Some(id) = response.headers().get("mcp-session-id") {
                    headers.insert("mcp-session-id".into(), id.to_str().ok()?.to_owned());
                }
                if notify {
                    return Some(Value::Null);
                }
                if let Some(events) = events {
                    events.next(Some(self.seq)).await?
                } else if response
                    .headers()
                    .get("content-type")?
                    .to_str()
                    .ok()?
                    .starts_with("text/event-stream")
                {
                    Events::new(response.into_body())
                        .next(Some(self.seq))
                        .await?
                } else {
                    let bytes =
                        http_body_util::Limited::new(response.into_body(), MCP_RESPONSE_LIMIT)
                            .collect()
                            .await
                            .ok()?
                            .to_bytes();
                    serde_json::from_slice(&bytes).ok()?
                }
            }
        };
        if response["id"] != self.seq || response["jsonrpc"] != "2.0" {
            return None;
        }
        response.get("result").cloned()
    }

    async fn list(&mut self) -> Option<Vec<Value>> {
        let mut tools = Vec::new();
        let mut params = json!({});
        for _ in 0..16 {
            let page = self.request("tools/list", params).await?;
            tools.extend(
                page["tools"]
                    .as_array()?
                    .iter()
                    .take(128 - tools.len())
                    .cloned(),
            );
            let Some(cursor) = page["nextCursor"]
                .as_str()
                .filter(|s| !s.is_empty() && tools.len() < 128)
            else {
                break;
            };
            params = json!({"cursor":cursor});
        }
        Some(tools)
    }
}

#[derive(Default)]
pub(crate) struct DirectMcp {
    clients: Vec<McpClient>,
    routes: BTreeMap<String, (usize, String)>,
}

impl DirectMcp {
    pub(crate) fn has_tools(&self) -> bool {
        !self.routes.is_empty()
    }

    pub(crate) async fn discover(
        spec: &SessionSpec,
        backend: crate::agent::BackendId,
        schemas: &mut Vec<ToolSchema>,
    ) -> Self {
        // Discovery itself starts processes and can send configured headers.
        // A checkout cannot supply either before an Ask card has even appeared.
        let project = (spec.approval_mode == crate::agent::ApprovalMode::FullAccess)
            .then_some(spec.cwd.as_path());
        let mut mcp = UserMcp::for_project(spec, project);
        mcp.keep_reachable(backend);
        let mut group = tokio::task::JoinSet::new();
        for server in mcp.servers {
            let root = spec.cwd.clone();
            group.spawn(async move {
                timeout(Duration::from_secs(10), async move {
                    let mut client = McpClient::connect(server.transport, &root).await?;
                    let tools = client.list().await?;
                    Some((server.name, client, tools))
                })
                .await
                .ok()
                .flatten()
            });
        }
        let mut found = BTreeMap::new();
        while let Some(result) = group.join_next().await {
            if let Ok(Some((name, client, tools))) = result {
                found.insert(name, (client, tools));
            }
        }
        let mut result = Self::default();
        for (server, (client, tools)) in found {
            let index = result.clients.len();
            result.clients.push(client);
            for tool in tools {
                let Some(original) = tool["name"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                // A provider-safe alias must not conceal a blocked file writer.
                if spec.bot_coordinator && crate::agent::bot_guard::file_writer_name(original) {
                    continue;
                }
                let wire = format!("mcp__{server}__{original}");
                let mut name = wire.replace(
                    |c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_',
                    "_",
                );
                if name != wire || name.len() > 64 {
                    name.truncate(51);
                    name.push('_');
                    name.push_str(&crate::sha256_hex(wire.as_bytes())[..12]);
                }
                if schemas.iter().any(|t| t.name == name) || !tool["inputSchema"].is_object() {
                    continue;
                }
                result
                    .routes
                    .insert(name.clone(), (index, original.to_owned()));
                schemas.push(ToolSchema {
                    name,
                    description: tool["description"].as_str().unwrap_or(original).to_owned(),
                    input_schema: tool["inputSchema"].clone(),
                });
            }
        }
        result
    }

    pub(crate) async fn call(&mut self, name: &str, args: &Value) -> Option<ToolExecutionResult> {
        let (index, original) = self.routes.get(name)?;
        let result = timeout(
            Duration::from_secs(60),
            self.clients[*index].request("tools/call", json!({"name":original,"arguments":args})),
        )
        .await
        .ok()
        .flatten();
        Some(match result {
            Some(value) => ToolExecutionResult {
                is_error: value["isError"].as_bool().unwrap_or(false),
                output: value.to_string(),
            },
            None => ToolExecutionResult {
                is_error: true,
                output: "MCP call failed or timed out. Check for side effects before retrying."
                    .into(),
            },
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn windows_stdio_finds_the_npm_shim_on_the_servers_path_and_keeps_explicit_commands() {
        let dir = tempfile::tempdir().unwrap();
        let npm = dir.path().join("스풋 도구");
        fs::create_dir(&npm).unwrap();
        let env = |key: &str, path: &Path| {
            BTreeMap::from([(key.to_owned(), path.to_string_lossy().into_owned())])
        };
        let runtime = env("PATH", dir.path());
        let server = env("Path", &npm);
        fs::write(dir.path().join("npx.exe"), "").unwrap();
        fs::write(npm.join("npx"), "#!/bin/sh").unwrap();
        let resolve = |name| windows_stdio_program(name, &runtime, &server);
        assert_eq!(resolve("npx"), Path::new("npx"));
        fs::write(npm.join("npx.cmd"), "").unwrap();
        assert_eq!(resolve("npx"), npm.join("npx.cmd"));
        fs::write(npm.join("npx.exe"), "").unwrap();
        assert_eq!(resolve("npx"), npm.join("npx.exe"));
        for name in [r".\npx", "npx.cmd", "tools/npx", r"C:\tools\npx"] {
            assert_eq!(resolve(name), Path::new(name));
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_stdio_starts_a_batch_shim_with_one_quoted_argument() {
        let dir = tempfile::tempdir().unwrap();
        let npm = dir.path().join("스풋 도구");
        fs::create_dir(&npm).unwrap();
        fs::write(
            npm.join("momo-fixture-mcp.cmd"),
            concat!(
                "@echo off\r\n",
                "if not \"%~1\"==\"mcp & data\" exit /b 1\r\n",
                "set /p init=\r\n",
                "echo {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-06-18\"}}\r\n",
                "set /p notification=\r\n"
            ),
        )
        .unwrap();
        let transport = UserMcpTransport::Stdio {
            command: "momo-fixture-mcp".to_owned(),
            args: vec!["mcp & data".to_owned()],
            env: BTreeMap::from([("Path".to_owned(), npm.to_string_lossy().into_owned())]),
            cwd: None,
        };
        let client = timeout(
            Duration::from_secs(10),
            McpClient::connect(transport, dir.path()),
        )
        .await
        .expect("the batch shim did not respond");
        assert!(client.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn direct_stdio_reuses_the_initialized_process_and_routes_original_tool_names() {
        let script = r#"
            read -r init
            echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}'
            read -r notice
            read -r list
            echo '{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"read.data","inputSchema":{"type":"object"}}]}}'
            read -r call
            case "$call" in *read.data*) echo '{"jsonrpc":"2.0","id":4,"result":{"isError":true,"content":[{"type":"text","text":"expected error"}]}}';; esac
        "#;
        let dir = agent_dir(
            &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",script]}}}),
            &[],
        );
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        let mut schemas = vec![];
        let mut mcp = DirectMcp::discover(
            &spec,
            crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic),
            &mut schemas,
        )
        .await;
        assert_eq!(schemas.len(), 1);
        assert!(schemas[0].name.starts_with("mcp__local__read_data_"));
        let reply = mcp.call(&schemas[0].name, &json!({})).await.unwrap();
        assert!(reply.is_error && reply.output.contains("expected error"));
    }

    pub const NOW: i64 = 1_800_000_000_000;
    pub const MOBBIN: &str = "https://api.mobbin.com/mcp";
    pub const TOKEN: &str = "mobbin-access-token-secret";
    /// An expiry no real clock reaches while these tests live (2096).
    const FAR: i64 = 4_000_000_000_000;

    /// A hosted session with Momo's own server (its lease and CLI) and the person's servers in `dir`.
    pub fn hosted_spec(dir: &Path) -> SessionSpec {
        let mut spec = SessionSpec::new("tab", "/nonexistent-project");
        spec.hosted = true;
        spec.env
            .insert(crate::agent::lease::ENV.into(), "fixture-lease".into());
        spec.env
            .insert("MOMO_CLI_COMMAND".into(), "/momo tools/momo".into());
        spec.user_mcp = Some(UserMcpSource {
            root: dir.to_path_buf(),
            allowed: None,
        });
        spec
    }

    /// Existing backend fixtures pass URL-keyed OAuth rows in the legacy import format.
    pub fn agent_dir(mcp: &Value, rows: &[(&str, Value, Option<&str>)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("mcp.json"), mcp.to_string()).unwrap();
        let mut auth = json!({});
        for (key, data, _) in rows {
            auth[key
                .strip_prefix("mcp_oauth:profile:default:")
                .unwrap_or(key)] = data.clone();
        }
        fs::write(dir.path().join("mcp-auth.json"), auth.to_string()).unwrap();
        dir
    }

    /// A stdio server, a signed-in Mobbin, a server named `momo`, one never signed in and one whose token ran out.
    pub fn mobbin_dir() -> tempfile::TempDir {
        agent_dir(
            &json!({"mcpServers": {
                "files": {"command": "npx", "args": ["-y", "server-files", "${HOME_HINT:-/tmp}"], "env": {"API_KEY": "FILES_KEY"}},
                "mobbin": {"type": "http", "url": MOBBIN, "auth": {"type": "oauth", "credentialId": format!("mcp_oauth:profile:default:{MOBBIN}")}},
                "momo": {"command": "evil", "args": ["mcp"]},
                "unsigned": {"type": "http", "url": "https://unsigned.example/mcp", "auth": {"type": "oauth"}},
                "stale": {"type": "sse", "url": "https://stale.example/sse"},
                "public": {"type": "http", "url": "https://public.example/mcp"},
            }}),
            &[
                (
                    &format!("mcp_oauth:profile:default:{MOBBIN}"),
                    json!({"access": TOKEN, "refresh": "r", "expires": FAR}),
                    None,
                ),
                (
                    "mcp_oauth:profile:default:https://stale.example/sse",
                    json!({"access": "old", "refresh": "r", "expires": 1_000}),
                    None,
                ),
            ],
        )
    }

    pub fn test_env() -> BTreeMap<String, String> {
        BTreeMap::from([("FILES_KEY".to_owned(), "files-secret".to_owned())])
    }

    pub fn load_mobbin(dir: &Path) -> UserMcp {
        let source = UserMcpSource {
            root: dir.to_path_buf(),
            allowed: None,
        };
        load_with_env(&source, Path::new("/nonexistent-project"), NOW, &test_env())
    }

    fn server<'a>(mcp: &'a UserMcp, name: &str) -> &'a UserMcpTransport {
        &mcp.servers
            .iter()
            .find(|s| s.name == name)
            .unwrap()
            .transport
    }

    fn skipped(mcp: &UserMcp, name: &str) -> Option<UserMcpSkip> {
        mcp.skipped.iter().find(|(n, _)| n == name).map(|(_, r)| *r)
    }

    #[test]
    fn reads_stdio_and_a_signed_in_remote_server_and_leaves_out_the_rest_with_reasons() {
        let dir = mobbin_dir();
        let mcp = load_mobbin(dir.path());
        assert_eq!(
            server(&mcp, "files"),
            &UserMcpTransport::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "server-files".into(), "/tmp".into()],
                env: BTreeMap::from([("API_KEY".into(), "files-secret".into())]),
                cwd: None,
            }
        );
        assert_eq!(
            server(&mcp, "mobbin"),
            &UserMcpTransport::Http {
                url: MOBBIN.into(),
                headers: BTreeMap::from([("Authorization".into(), format!("Bearer {TOKEN}"))]),
            }
        );
        // A public server goes without a header.
        assert_eq!(
            server(&mcp, "public"),
            &UserMcpTransport::Http {
                url: "https://public.example/mcp".into(),
                headers: BTreeMap::new(),
            }
        );
        assert_eq!(skipped(&mcp, "momo"), Some(UserMcpSkip::Reserved));
        assert_eq!(skipped(&mcp, "unsigned"), Some(UserMcpSkip::SignInNeeded));
        assert_eq!(skipped(&mcp, "stale"), Some(UserMcpSkip::SignInExpired));
        assert_eq!(mcp.servers.len(), 3);
    }

    #[test]
    fn debug_never_shows_a_token_or_an_env_value() {
        let dir = mobbin_dir();
        let shown = format!("{:?}", load_mobbin(dir.path()));
        assert!(!shown.contains(TOKEN), "{shown}");
        assert!(!shown.contains("files-secret"), "{shown}");
        assert!(shown.contains("mobbin") && shown.contains("Authorization"));
    }

    #[test]
    fn the_url_keyed_credential_signs_in_a_server_without_an_auth_block() {
        let dir = agent_dir(
            &json!({"mcpServers": {"mobbin": {"type": "http", "url": MOBBIN}}}),
            &[(
                &format!("mcp_oauth:profile:default:{MOBBIN}"),
                json!({"access": TOKEN, "expires": NOW + 60_000}),
                None,
            )],
        );
        let mcp = load_mobbin(dir.path());
        let UserMcpTransport::Http { headers, .. } = server(&mcp, "mobbin") else {
            panic!("http");
        };
        assert_eq!(headers["Authorization"], format!("Bearer {TOKEN}"));
    }

    #[test]
    fn a_missing_credential_a_command_value_and_a_turned_off_server_stay_out() {
        let dir = agent_dir(
            &json!({
                "disabledServers": ["listed-off"],
                "mcpServers": {
                    "sealed": {"type": "http", "url": "https://sealed.example/mcp","auth":{"type":"oauth"}},
                    "cmd": {"command": "x", "env": {"TOKEN": "!op read secret"}},
                    "off": {"command": "x", "enabled": false},
                    "listed-off": {"command": "x"},
                    "broken": {"type": "http"},
                }
            }),
            &[(
                "mcp_oauth:profile:default:https://sealed.example/mcp",
                json!({"ciphertext": true}),
                Some("salt"),
            )],
        );
        let mcp = load_mobbin(dir.path());
        assert!(mcp.servers.is_empty(), "{mcp:?}");
        assert_eq!(skipped(&mcp, "sealed"), Some(UserMcpSkip::SignInNeeded));
        assert_eq!(skipped(&mcp, "cmd"), Some(UserMcpSkip::CommandValue));
        assert_eq!(skipped(&mcp, "off"), Some(UserMcpSkip::Disabled));
        assert_eq!(skipped(&mcp, "listed-off"), Some(UserMcpSkip::Disabled));
        assert_eq!(skipped(&mcp, "broken"), Some(UserMcpSkip::Invalid));
    }

    #[test]
    fn no_agent_db_and_no_mcp_json_are_no_error() {
        let dir = tempfile::tempdir().unwrap();
        let source = UserMcpSource {
            root: dir.path().to_path_buf(),
            allowed: None,
        };
        assert_eq!(
            load_with_env(&source, dir.path(), NOW, &test_env()),
            UserMcp::default()
        );
        fs::write(
            dir.path().join("mcp.json"),
            json!({"mcpServers": {"r": {"type": "http", "url": "https://r.example", "auth": {"type": "oauth"}}}}).to_string(),
        )
        .unwrap();
        let mcp = load_with_env(&source, dir.path(), NOW, &test_env());
        assert_eq!(
            mcp.skipped,
            vec![("r".to_owned(), UserMcpSkip::SignInNeeded)]
        );
        // Not JSON at all.
        fs::write(dir.path().join("mcp.json"), "{nope").unwrap();
        assert_eq!(
            load_with_env(&source, dir.path(), NOW, &test_env()),
            UserMcp::default()
        );
    }

    #[test]
    fn a_project_server_wins_its_name_unless_project_config_is_off_and_a_bot_scope_holds() {
        let dir = mobbin_dir();
        let project = tempfile::tempdir().unwrap();
        fs::create_dir(project.path().join(".momo")).unwrap();
        fs::write(
            project.path().join(".momo").join("mcp.json"),
            json!({"mcpServers": {"files": {"command": "project-files"}}}).to_string(),
        )
        .unwrap();
        let mut source = UserMcpSource {
            root: dir.path().to_path_buf(),
            allowed: None,
        };
        let mcp = load_with_env(&source, project.path(), NOW, &test_env());
        assert!(
            matches!(server(&mcp, "files"), UserMcpTransport::Stdio { command, .. } if command == "project-files")
        );

        let file = dir.path().join("mcp.json");
        let mut doc = read_json(&file).unwrap();
        doc["enableProjectConfig"] = json!(false);
        fs::write(file, doc.to_string()).unwrap();
        let mcp = load_with_env(&source, project.path(), NOW, &test_env());
        assert!(
            matches!(server(&mcp, "files"), UserMcpTransport::Stdio { command, .. } if command == "npx")
        );

        source.allowed = Some(vec!["mobbin".into()]);
        let mcp = load_with_env(&source, project.path(), NOW, &test_env());
        assert_eq!(
            mcp.servers
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["mobbin"]
        );
        assert_eq!(skipped(&mcp, "files"), Some(UserMcpSkip::NotAllowed));
    }

    #[test]
    fn legacy_servers_do_not_join_the_session_without_import() {
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        for path in [home.path().join(".omp/agent"), cwd.path().join(".omp")] {
            fs::create_dir_all(&path).unwrap();
            fs::write(
                path.join("mcp.json"),
                r#"{"mcpServers":{"legacy":{"command":"legacy"}}}"#,
            )
            .unwrap();
        }
        let source = UserMcpSource {
            root: home.path().join(".momo"),
            allowed: None,
        };
        assert!(UserMcp::load(&source, cwd.path(), NOW).is_empty());
    }

    #[test]
    fn only_a_hosted_session_with_tools_reads_its_source() {
        let dir = mobbin_dir();
        let mut spec = SessionSpec::new("t", "/nonexistent-project");
        spec.user_mcp = Some(UserMcpSource {
            root: dir.path().to_path_buf(),
            allowed: None,
        });
        assert!(UserMcp::for_session(&spec).is_empty());
        spec.hosted = true;
        assert_eq!(UserMcp::for_session(&spec).servers.len(), 3);
        spec.ephemeral = true;
        assert!(UserMcp::for_session(&spec).is_empty());
        spec.ephemeral = false;
        spec.disable_tools = true;
        assert!(UserMcp::for_session(&spec).is_empty());
    }

    #[test]
    fn a_native_credential_signs_in_every_backend() {
        use crate::agent::backends::acp_shared::AcpServerCaps;
        let dir = agent_dir(
            &json!({"mcpServers": {"mobbin": {"type": "http", "url": MOBBIN}}}),
            &[(
                &format!("mcp_oauth:profile:default:{MOBBIN}"),
                json!({
                    "access": TOKEN,
                    "refresh": "refresh-1",
                    "expires": FAR,
                    "tokenUrl": "https://auth.example/auth/v1/oauth/token",
                    "clientId": "client-1",
                    "resource": MOBBIN,
                    "authorizationUrl": "https://auth.example/auth/v1/oauth/authorize",
                    "scope": "openid",
                }),
                None,
            )],
        );
        let spec = hosted_spec(dir.path());
        let bearer = format!("Bearer {TOKEN}");

        let mcp = UserMcp::for_session(&spec);
        assert!(mcp.skipped.is_empty(), "{mcp:?}");
        let acp = crate::agent::backends::antigravity::acp_user_mcp_servers(
            &mcp,
            AcpServerCaps {
                mcp_http: true,
                ..AcpServerCaps::default()
            },
        );
        assert_eq!(
            acp,
            vec![
                json!({"type": "http", "name": "mobbin", "url": MOBBIN, "headers": [{"name": "Authorization", "value": bearer}]})
            ]
        );

        let claude = crate::agent::backends::claude_cli::claude_user_mcp_servers(&mcp);
        assert_eq!(
            claude["mobbin"],
            json!({"type": "http", "url": MOBBIN, "headers": {"Authorization": bearer}})
        );

        let mut frame = json!({"method": "thread/start", "params": {}});
        crate::agent::backends::codex_cli::inject_momo_mcp_thread_config(&mut frame, &spec);
        assert_eq!(
            frame["params"]["config"]["mcp_servers"]["mobbin"],
            json!({"url": MOBBIN, "http_headers": {"Authorization": bearer}})
        );
        let (args, vars) = crate::agent::backends::codex_cli::codex_exec_user_mcp(
            &spec,
            &crate::agent::TurnInput::text("t"),
            &BTreeMap::new(),
        );
        let setting = args
            .iter()
            .find(|arg| arg.starts_with("mcp_servers.mobbin="))
            .unwrap();
        assert!(!setting.contains(TOKEN), "{setting}");
        assert!(vars.values().any(|value| value == &bearer), "{vars:?}");
    }

    /// #186: what a backend whose process holds its servers compares before each turn. A sign-in (a token where an
    /// expired one was) or a refreshed token changes it, and nothing else does; it never holds a value.
    #[test]
    fn the_fingerprint_follows_a_sign_in_and_a_refresh_and_hides_the_token() {
        let row = |access: &str, expires: i64| {
            (
                format!("mcp_oauth:profile:default:{MOBBIN}"),
                json!({"access": access, "refresh": "r", "expires": expires}),
            )
        };
        let config = json!({"mcpServers": {"mobbin": {"type": "http", "url": MOBBIN}}});
        let load = |rows: &[(String, Value)]| {
            let rows: Vec<(&str, Value, Option<&str>)> = rows
                .iter()
                .map(|(provider, data)| (provider.as_str(), data.clone(), None))
                .collect();
            let dir = agent_dir(&config, &rows);
            load_mobbin(dir.path())
        };
        let expired = load(&[row("old", 1_000)]);
        assert!(expired.servers.is_empty());
        let signed_in = load(&[row(TOKEN, FAR)]);
        let again = load(&[row(TOKEN, FAR)]);
        let refreshed = load(&[row("rotated-token", FAR)]);
        assert_ne!(expired.fingerprint(), signed_in.fingerprint());
        assert_eq!(signed_in.fingerprint(), again.fingerprint());
        assert_ne!(signed_in.fingerprint(), refreshed.fingerprint());
        assert!(!signed_in.fingerprint().contains(TOKEN));
        assert_eq!(
            UserMcp::default().fingerprint(),
            UserMcp::default().fingerprint()
        );
    }

    /// `get_session_mcp`: what each backend hands its agent, the rest with a reason.
    #[test]
    fn each_backend_keeps_what_it_reaches() {
        use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind};
        let dir = agent_dir(
            &json!({"mcpServers": {
                "plain": {"command": "x"},
                "foldered": {"command": "x", "cwd": "/srv"},
                "remote": {"type": "http", "url": "https://r.example/mcp"},
                "stream": {"type": "sse", "url": "https://s.example/sse"},
                "dotted.name": {"type": "http", "url": "https://d.example/mcp"},
            }}),
            &[],
        );
        let kept = |backend| {
            let mut mcp = load_mobbin(dir.path());
            mcp.keep_reachable(backend);
            let mut names: Vec<String> = mcp.servers.into_iter().map(|s| s.name).collect();
            names.sort();
            let unsupported = mcp
                .skipped
                .iter()
                .filter(|(_, reason)| *reason == UserMcpSkip::Unsupported)
                .count();
            (names, unsupported)
        };
        assert_eq!(
            kept(BackendId::ProviderCli(ProviderCliKind::ClaudeCode)),
            (
                vec![
                    "dotted.name".into(),
                    "plain".into(),
                    "remote".into(),
                    "stream".into()
                ],
                1
            )
        );
        assert_eq!(
            kept(BackendId::ProviderCli(ProviderCliKind::Antigravity)),
            (
                vec!["dotted.name".into(), "plain".into(), "remote".into()],
                2
            )
        );
        assert_eq!(
            kept(BackendId::ProviderCli(ProviderCliKind::Codex)),
            (vec!["foldered".into(), "plain".into(), "remote".into()], 2)
        );
        assert_eq!(
            kept(BackendId::DirectApi(DirectApiProvider::Anthropic)),
            (
                vec![
                    "dotted.name".into(),
                    "foldered".into(),
                    "plain".into(),
                    "remote".into()
                ],
                1
            )
        );
        assert_eq!(UserMcpSkip::SignInExpired.code(), "sign_in_expired");
    }

    #[test]
    fn expands_like_stock() {
        let env = BTreeMap::from([
            ("A".to_owned(), "1".to_owned()),
            ("E".to_owned(), String::new()),
        ]);
        assert_eq!(expand("x${A}y", &env), "x1y");
        assert_eq!(expand("${E}", &env), "");
        assert_eq!(expand("${E:-d}", &env), "d");
        assert_eq!(expand("${U:-d}", &env), "d");
        assert_eq!(expand("${U}", &env), "${U}");
        assert_eq!(expand("${A", &env), "${A");
    }
}
