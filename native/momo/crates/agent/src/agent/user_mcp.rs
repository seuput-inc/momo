//! Momo MCP projection for hosted sessions. A project definition shadows the
//! user's entry. Secrets stay on the host and tokens are bound to the exact URL.
//! Other clients' configuration is available only via explicit Settings imports.

pub mod config;

use crate::relock::Relock;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use crate::agent::backends::{
    detect,
    direct_api::{
        DirectApiHttpRequest, ToolExecutionResult, ToolSchema, mcp_event_stream, post_json,
    },
};
use crate::agent::{ApprovalMode, BackendId, SessionSpec};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::time::{Duration, Instant, timeout, timeout_at};

/// Momo's own MCP server's name in every backend's config: a person's server of that name never replaces it.
pub const RESERVED_NAME: &str = "momo";

/// A token that runs out within this long is treated as already expired: the session would start with it dead.
const EXPIRY_MARGIN_MS: i64 = 30_000;

// The host owns bot records. Keep its lookup here, never a process-wide copy of a bot's grants.
// Outer None means this folder has no host record. Some(None) explicitly allows all servers.
type BotScope = fn(&str) -> Option<Option<Vec<String>>>;
static BOT_SCOPE: std::sync::OnceLock<BotScope> = std::sync::OnceLock::new();

/// Install the host's live folder lookup before opening hosted sessions.
pub fn install_bot_scope(lookup: BotScope) {
    let _ = BOT_SCOPE.set(lookup);
}

fn bot_scope(cwd: &Path) -> Option<Option<Vec<String>>> {
    BOT_SCOPE.get()?(cwd.to_str()?)
}

/// The native store and the host access policy for a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMcpSource {
    /// The user's .momo folder.
    pub root: PathBuf,
    /// A bot's host MCP scope (`BotRecord::host_mcp`): `None` = every server, a list = only those names.
    pub allowed: Option<Vec<String>>,
}

impl UserMcpSource {
    // A live session can outlast an owner's edit. Resolve this before computing
    // CLI fingerprints or consulting the Direct tool cache.
    fn hosted(spec: &SessionSpec) -> Option<Self> {
        if !spec.hosted || spec.disable_tools || spec.ephemeral {
            return None;
        }
        let mut source = spec.user_mcp.clone()?;
        if spec.bot_coordinator
            && let Some(allowed) = bot_scope(&spec.cwd)
        {
            source.allowed = allowed;
        }
        Some(source)
    }

    /// Apply the same project trust boundary to context and discovery. A Direct API
    /// checkout cannot start a program or supply headers before an Ask card.
    pub fn for_backend(
        &self,
        cwd: &Path,
        backend: BackendId,
        mode: ApprovalMode,
        now_ms: i64,
    ) -> UserMcp {
        let direct = matches!(backend, BackendId::DirectApi(_));
        let project = (!direct || mode == ApprovalMode::FullAccess).then_some(cwd);
        let mut mcp = self.reachable(project, backend, now_ms);
        if direct && mode == ApprovalMode::ReadOnly {
            mcp.deny_servers();
        }
        mcp
    }

    fn reachable(&self, project: Option<&Path>, backend: BackendId, now_ms: i64) -> UserMcp {
        let mut mcp = load_config(self, project, now_ms, &std::env::vars().collect(), None);
        mcp.keep_reachable(backend);
        mcp
    }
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
    // Match the resolved values, including a token echoed without its
    // authorization scheme. A call result is JSON, a listing is plain text.
    fn reflects_secret(&self, text: &str) -> bool {
        let contains = |secret: &str| {
            if secret.is_empty() {
                return false;
            }
            if text.contains(secret) {
                return true;
            }
            if secret.contains(['"', '\\']) || secret.chars().any(char::is_control) {
                let encoded = json!(secret).to_string();
                return text.contains(&encoded[1..encoded.len() - 1]);
            }
            false
        };
        let credential = |v: &str| {
            contains(v)
                || v.split_once(' ').is_some_and(|(scheme, token)| {
                    (scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("basic"))
                        && contains(token.trim())
                })
        };
        let url_secret = |value: &str| {
            let Ok(url) = url::Url::parse(value) else {
                return contains(value);
            };
            contains(url.username())
                || url.password().is_some_and(contains)
                || url.fragment().is_some_and(contains)
                || url.query_pairs().any(|(_, v)| contains(&v))
                || url.query().is_some_and(|q| {
                    q.split('&')
                        .any(|pair| contains(pair.split_once('=').map_or(pair, |(_, v)| v)))
                })
        };
        match self {
            Self::Stdio { env, args, .. } => {
                // Match desktop_gui/mcp/config.rs::edit on the resolved argv.
                static FLAG: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                    regex::Regex::new(
                        "(?i)token|passw(or)?d|secret|api[-_]?key|authorization|credential",
                    )
                    .unwrap()
                });
                static PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                    regex::Regex::new("(?i)^(bearer |gh[pousr]_|github_pat_|sk-)").unwrap()
                });
                let mut next = false;
                env.values().any(|v| credential(v))
                    || args.iter().any(|arg| {
                        let inline = arg.split_once('=').map(|(_, v)| v);
                        let flag = FLAG.is_match(arg);
                        let hidden = next || PREFIX.is_match(arg);
                        next = flag && inline.is_none();
                        (hidden && credential(arg))
                            || (flag && inline.is_some_and(credential))
                            || (arg.contains("://") && url_secret(arg))
                            || inline.is_some_and(|v| v.contains("://") && url_secret(v))
                    })
            }
            Self::Http { url, headers } | Self::Sse { url, headers } => {
                headers.values().any(|v| credential(v)) || url_secret(url)
            }
        }
    }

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

impl UserMcpServer {
    /// A receipt only retains this digest. Include the implicit stdio
    /// working directory and the host policy context in the binding.
    pub fn plan_fingerprint(&self, spec: &SessionSpec) -> String {
        let config = UserMcp::fingerprint_of(std::slice::from_ref(self));
        crate::sha256_hex(
            json!([config, spec.cwd, spec.bot_coordinator])
                .to_string()
                .as_bytes(),
        )
    }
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
    /// Explicit skip from a legacy credential store. The native store has no sealed format.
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

/// Shared, provider-independent index entry. The read-only hint is metadata, never an approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capability {
    pub kind: CapabilityKind,
    pub name: String,
    pub when: String,
    pub status: CapabilityStatus,
    pub call_hint: String,
    pub read_only: bool,
}

impl Capability {
    /// A single line of at most 96 Unicode characters, even for multi-paragraph server descriptions.
    pub fn summary(text: &str) -> String {
        text.split_whitespace()
            .enumerate()
            .flat_map(|(i, word)| (i > 0).then_some(' ').into_iter().chain(word.chars()))
            .filter(|c| !c.is_control())
            .take(96)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CapabilityKind {
    Skill,
    MomoTool,
    Mcp { server: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum CapabilityStatus {
    Ready,
    Deferred,
    SignInNeeded,
    #[serde(rename = "sign_in_expired")]
    Expired,
    NotInstalled,
    NotAllowed,
    Unsupported {
        backend: String,
    },
    CredentialSealed,
    Disabled,
    Reserved,
    CommandValue,
    Invalid,
}

impl UserMcpSkip {
    pub fn status(self, backend: BackendId) -> CapabilityStatus {
        match self {
            Self::Reserved => CapabilityStatus::Reserved,
            Self::Disabled => CapabilityStatus::Disabled,
            Self::NotAllowed => CapabilityStatus::NotAllowed,
            Self::SignInNeeded => CapabilityStatus::SignInNeeded,
            Self::SignInExpired => CapabilityStatus::Expired,
            Self::CredentialSealed => CapabilityStatus::CredentialSealed,
            Self::CommandValue => CapabilityStatus::CommandValue,
            Self::Invalid => CapabilityStatus::Invalid,
            Self::Unsupported => CapabilityStatus::Unsupported {
                backend: backend.to_string(),
            },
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
        UserMcpSource::hosted(spec).map_or_else(Self::default, |source| {
            Self::load(&source, &spec.cwd, crate::clock::wall_ms() as i64)
        })
    }

    /// PTC runs the host's own client. Provider launch restrictions do not
    /// apply, but project programs and headers still require full access.
    pub fn for_plan(spec: &SessionSpec) -> Self {
        Self::plan_config(spec, None)
    }

    fn plan_config(spec: &SessionSpec, evidence: Option<&mut BTreeMap<String, String>>) -> Self {
        let Some(source) = UserMcpSource::hosted(spec) else {
            return Self::default();
        };
        let project =
            (spec.approval_mode == ApprovalMode::FullAccess).then_some(spec.cwd.as_path());
        let mut config = load_config(
            &source,
            project,
            crate::clock::wall_ms() as i64,
            &std::env::vars().collect(),
            evidence,
        );
        if spec.approval_mode == ApprovalMode::ReadOnly {
            config.deny_servers();
        }
        config
    }

    fn deny_servers(&mut self) {
        for server in self.servers.drain(..) {
            self.skipped.push((server.name, UserMcpSkip::NotAllowed));
        }
    }

    /// Rebuild receipt evidence locally. Skipped entries have no transport,
    /// so bind the exact definition, credential and grant that led to the skip.
    pub fn plan_snapshot(spec: &SessionSpec) -> (Self, BTreeMap<String, String>) {
        let mut fingerprints = BTreeMap::new();
        let config = Self::plan_config(spec, Some(&mut fingerprints));
        for server in &config.servers {
            fingerprints.insert(server.name.clone(), server.plan_fingerprint(spec));
        }
        for (name, reason) in &config.skipped {
            if let Some(digest) = fingerprints.get_mut(name) {
                *digest = crate::sha256_hex(
                    json!([
                        "skipped",
                        name,
                        reason.code(),
                        digest,
                        spec.cwd,
                        spec.bot_coordinator,
                        spec.approval_mode
                    ])
                    .to_string()
                    .as_bytes(),
                );
            }
        }
        (config, fingerprints)
    }

    /// Passive inventory must never start a second copy of an OMP server.
    pub async fn discover_plan(
        spec: &SessionSpec,
        names: &BTreeSet<String>,
    ) -> (Vec<Capability>, Vec<Capability>, BTreeMap<String, String>) {
        Self::discover_plan_tools(spec, names, false).await
    }

    /// An explicit momo_find lookup can fill missing summaries, including for OMP.
    /// Use only the host's current grants, never the stock process's connections.
    pub async fn discover_for_find(
        spec: &SessionSpec,
        names: &BTreeSet<String>,
    ) -> (Vec<Capability>, Vec<Capability>, BTreeMap<String, String>) {
        Self::discover_plan_tools(spec, names, true).await
    }

    /// Return the same snapshot used to discover tools so a receipt can
    /// bind the summaries to the actual transports that supplied them.
    async fn discover_plan_tools(
        spec: &SessionSpec,
        names: &BTreeSet<String>,
        explicit: bool,
    ) -> (Vec<Capability>, Vec<Capability>, BTreeMap<String, String>) {
        let (mut config, fingerprints) = Self::plan_snapshot(spec);
        Self::invalidate_stale(&spec.cwd, &config.server_fingerprints());
        config.servers.retain(|s| names.contains(&s.name));
        config.skipped.retain(|(name, _)| names.contains(name));
        let backend = spec.backend.unwrap_or(BackendId::Omp);
        let servers = config.server_capabilities(backend);
        let mut tools = Vec::new();
        let listing = DirectMcp::list_config(
            spec,
            backend,
            &mut vec![],
            Discovery::Plan {
                summaries: &mut tools,
                explicit,
            },
            config,
        )
        .await;
        // An untrusted tool name or description can reflect the same
        // credentials as tools/call. Never put such a row in a receipt.
        tools.retain(|tool| {
            let Some((index, _)) = listing.routes.get(&tool.name) else {
                return false;
            };
            let transport = &listing.clients[*index].transport;
            ![&tool.name, &tool.when, &tool.call_hint]
                .iter()
                .any(|s| transport.reflects_secret(s))
        });
        (servers, tools, fingerprints)
    }

    /// Reads `source` for a session in `cwd` at `now_ms`.
    pub fn load(source: &UserMcpSource, cwd: &Path, now_ms: i64) -> Self {
        let env: BTreeMap<String, String> = std::env::vars().collect();
        load_with_env(source, cwd, now_ms, &env)
    }

    /// No connections or secrets. Configured servers are deferred until their tools are discovered.
    /// Resolve a missing server as NotInstalled only within the scope of this projection.
    pub fn server_capabilities(&self, backend: BackendId) -> Vec<Capability> {
        self.servers
            .iter()
            .map(|s| (&s.name, CapabilityStatus::Deferred))
            .chain(
                self.skipped
                    .iter()
                    .map(|(name, reason)| (name, reason.status(backend))),
            )
            .map(|(name, status)| Capability {
                kind: CapabilityKind::Mcp {
                    server: name.clone(),
                },
                name: name.clone(),
                when: "MCP server".into(),
                status,
                call_hint: String::new(),
                read_only: false,
            })
            .collect()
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
        Self::fingerprint_of(&self.servers)
    }

    pub fn server_fingerprints(&self) -> BTreeMap<String, String> {
        self.servers
            .iter()
            .map(|server| {
                (
                    server.name.clone(),
                    UserMcp::fingerprint_of(std::slice::from_ref(server)),
                )
            })
            .collect()
    }

    // Invalidate against the complete projection, before narrowing a search
    // to its requested servers. An observed revocation ends the old cache entry
    // even if the next grant restores exactly the same credentials.
    pub fn invalidate_stale(cwd: &Path, fingerprints: &BTreeMap<String, String>) {
        LISTINGS.relock().retain(|(name, root, id), entry| {
            entry.at.elapsed() < LIST_TTL && (root != cwd || fingerprints.get(name) == Some(id))
        });
    }

    fn fingerprint_of(servers: &[UserMcpServer]) -> String {
        use std::fmt::Write as _;
        let mut text = String::new();
        let mut field = |value: &str| {
            let _ = write!(text, "{}:{value};", value.len());
        };
        for server in servers {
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
                    field(&args.len().to_string());
                    args.iter().for_each(|arg| field(arg));
                    field(&env.len().to_string());
                    env.iter().for_each(|(k, v)| {
                        field(k);
                        field(v);
                    });
                    field(cwd.as_deref().unwrap_or("\u{0}"));
                }
                UserMcpTransport::Http { url, headers }
                | UserMcpTransport::Sse { url, headers } => {
                    field(url);
                    field(&headers.len().to_string());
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
    load_config(source, Some(cwd), now_ms, env, None)
}

fn load_config(
    source: &UserMcpSource,
    project: Option<&Path>,
    now_ms: i64,
    env: &BTreeMap<String, String>,
    mut evidence: Option<&mut BTreeMap<String, String>>,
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
    let auth_file = root.join("mcp-auth.json");
    let auth = read_json(&auth_file);
    let auth_available = evidence.is_none()
        || auth.is_some()
        || matches!(fs::symlink_metadata(&auth_file), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
    let auth = auth.unwrap_or_default();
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
            let allowed = source.allowed.as_ref().is_none_or(|a| a.contains(name));
            if let Some(entries) = evidence.as_deref_mut() {
                let url = raw["url"].as_str().map(|v| expand(v, env));
                if auth_available || url.is_none() {
                    let credential = url.as_ref().and_then(|url| auth.get(url));
                    let input = json!([
                        file,
                        raw,
                        url,
                        credential,
                        enabled.contains(name),
                        disabled.contains(name),
                        allowed
                    ]);
                    entries.insert(
                        name.clone(),
                        crate::sha256_hex(input.to_string().as_bytes()),
                    );
                }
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
            if !allowed {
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
                // Native mcp-auth.json has only URL-keyed access strings. An unrecognized
                // row cannot establish a sign-in or tell us that a credential was sealed.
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
                    && !crate::fs::disk::linked(&m)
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
            .list(Some)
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
        tree: detect::ChildProcessTree,
        child: Box<Child>,
        output: BufReader<ChildStdout>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
        events: Option<Box<Events>>,
    },
}

#[derive(Default)]
struct ToolListState {
    changed: bool,
    cache_key: Option<CacheKey>,
}

impl ToolListState {
    fn invalidate(&mut self) {
        self.changed = true;
        if let Some(key) = &self.cache_key {
            LISTINGS.relock().remove(key);
        }
    }

    fn notification(&mut self, message: &Value) -> bool {
        if message["method"] == "notifications/tools/list_changed" {
            self.invalidate();
            true
        } else {
            false
        }
    }

    fn stdio_notice(&mut self, line: &[u8]) {
        if line.ends_with(b"\n")
            && let Ok(message) = serde_json::from_slice(line)
        {
            self.notification(&message);
        } else {
            self.invalidate();
        }
    }

    fn stdio_notices(&mut self, bytes: &[u8]) {
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.stdio_notice(line);
            if self.changed {
                break;
            }
        }
    }

    // A speculative poll of ChildStdout on Windows can leave a blocking read
    // in flight even after the future is dropped. Between complete replies,
    // consume only bytes we know are buffered or waiting in this single-reader pipe.
    #[cfg(windows)]
    async fn drain_windows_pipe(&mut self, output: &mut BufReader<ChildStdout>) {
        if self.changed {
            return;
        }
        let mut bytes = Vec::new();
        loop {
            let Ok(pending) = crate::sys::pipe_available(output.get_ref()) else {
                self.invalidate();
                return;
            };
            let count = output.buffer().len().saturating_add(pending as usize);
            if count == 0 {
                self.stdio_notices(&bytes);
                return;
            }
            let start = bytes.len();
            if count >= MCP_RESPONSE_LIMIT - start {
                self.invalidate();
                return;
            }
            bytes.resize(start + count, 0);
            if output.read_exact(&mut bytes[start..]).await.is_err() {
                self.invalidate();
                return;
            }
        }
    }

    // Tokio may not have dispatched readiness yet, even after a server has
    // written a revocation. A duplicate of its Unix pipe shares O_NONBLOCK.
    // Check the kernel queue without waiting for a new line or reactor tick.
    #[cfg(unix)]
    fn drain_pipe(&mut self, pipe: &ChildStdout, remaining: u64, bytes: &mut Vec<u8>) {
        use std::io::Read;
        use std::os::fd::AsFd;

        let Ok(fd) = pipe.as_fd().try_clone_to_owned() else {
            self.invalidate();
            return;
        };
        let read = fs::File::from(fd).take(remaining).read_to_end(bytes);
        // Only WouldBlock proves we exhausted the queue. EOF, an I/O failure
        // or reaching the response limit cannot certify the old tool list.
        if !read.is_err_and(|error| error.kind() == std::io::ErrorKind::WouldBlock) {
            self.invalidate();
            return;
        }
        self.stdio_notices(bytes);
    }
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

    // One request in flight. Track invalidations while waiting for its reply.
    async fn next(&mut self, id: Option<u64>, state: &mut ToolListState) -> Option<Value> {
        use http_body_util::BodyExt;
        let mut left = MCP_RESPONSE_LIMIT;
        while let Some(frame) = self.body.frame().await {
            let Ok(chunk) = frame.ok()?.into_data() else {
                continue;
            };
            left = left.checked_sub(chunk.len())?;
            // push_bytes consumes the entire chunk. A later event in it may
            // revoke the very response we just matched.
            let mut reply = None;
            for event in self.decoder.push_bytes(&chunk).ok()? {
                if id.is_none() && event.event.as_deref() == Some("endpoint") {
                    reply = Some(Value::String(event.data));
                } else if let Ok(message) = serde_json::from_str::<Value>(&event.data)
                    && !state.notification(&message)
                    && id.is_some_and(|id| message["id"] == id)
                {
                    reply = Some(message);
                }
            }
            if reply.is_some() {
                return reply;
            }
        }
        None
    }
}

struct McpClient {
    connection: ConnectionKind,
    seq: u64,
    listing: ToolListState,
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
                    tree,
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
                    let endpoint = base
                        .join(
                            events
                                .next(None, &mut ToolListState::default())
                                .await?
                                .as_str()?,
                        )
                        .ok()?;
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
        let mut client = Self {
            connection,
            seq: 0,
            listing: ToolListState::default(),
        };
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

    async fn close(mut self) {
        if let ConnectionKind::Stdio { tree, child, .. } = &mut self.connection {
            drop(child.stdin.take());
            if !tree.terminate_and_wait(child).await {
                eprintln!("[mcp] discovery process shutdown unconfirmed");
            }
        }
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
                    if self.listing.notification(&response) {
                        continue;
                    }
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
                    events.next(Some(self.seq), &mut self.listing).await?
                } else if response
                    .headers()
                    .get("content-type")?
                    .to_str()
                    .ok()?
                    .starts_with("text/event-stream")
                {
                    Events::new(response.into_body())
                        .next(Some(self.seq), &mut self.listing)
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

    // Poll through complete notifications already available without waiting
    // for another frame. An incomplete stdio line cannot attest to freshness.
    async fn drain_notices(&mut self) -> Option<()> {
        let listing = &mut self.listing;
        match &mut self.connection {
            #[cfg(windows)]
            ConnectionKind::Stdio { output, .. } => listing.drain_windows_pipe(output).await,
            #[cfg(not(windows))]
            ConnectionKind::Stdio { output, .. } => {
                let mut reader = output.take(MCP_RESPONSE_LIMIT as u64);
                let mut bytes = Vec::new();
                while !listing.changed {
                    bytes.clear();
                    tokio::select! {
                        biased;
                        read = reader.read_until(b'\n', &mut bytes) => {
                            if read.is_err() {
                                listing.invalidate();
                                break;
                            }
                            listing.stdio_notice(&bytes);
                        }
                        () = std::future::ready(()) => {
                            if !reader.get_ref().buffer().is_empty() {
                                listing.invalidate();
                                break;
                            }
                            #[cfg(unix)]
                            listing.drain_pipe(reader.get_ref().get_ref(), reader.limit(), &mut bytes);
                            #[cfg(not(unix))]
                            if !bytes.is_empty() {
                                listing.invalidate();
                            }
                            break;
                        }
                    }
                }
            }
            ConnectionKind::Http {
                events: Some(events),
                ..
            } => {
                // Request ids start at one. No reply is pending between requests.
                tokio::select! {
                    biased;
                    _ = events.next(Some(0), listing) => listing.invalidate(),
                    () = std::future::ready(()) => {}
                }
            }
            ConnectionKind::Http { events: None, .. } => {}
        }
        (!listing.changed).then_some(())
    }

    // Settings probes only need names. Direct discovery validates each page
    // before sending another request or retaining the connection.
    async fn list<T>(&mut self, parse: impl Fn(Value) -> Option<T>) -> Option<Vec<T>> {
        self.listing.changed = false;
        let mut tools = Vec::new();
        let mut params = json!({});
        for _ in 0..16 {
            let mut page = self.request("tools/list", params).await?;
            for row in page["tools"]
                .as_array_mut()?
                .iter_mut()
                .take(128 - tools.len())
            {
                tools.push(parse(row.take())?);
            }
            let Some(next) = page.get("nextCursor").filter(|v| !v.is_null()) else {
                break;
            };
            let cursor = next.as_str()?;
            if cursor.is_empty() || tools.len() == 128 {
                break;
            }
            params = json!({"cursor":cursor});
        }
        // A notification during pagination invalidates every page. Include
        // any lines already fetched with the reply before publishing a list.
        if matches!(&self.connection, ConnectionKind::Stdio { output, .. } if !output.buffer().is_empty())
        {
            self.drain_notices().await?;
        }
        (!self.listing.changed).then_some(tools)
    }
}

// List responses carry the full schema. Across requests keep only search
// metadata, never a connection, a transport or a tool's arguments.
const LIST_TTL: Duration = Duration::from_secs(60);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
type CacheKey = (String, PathBuf, String);

#[derive(Clone)]
struct ToolSummary {
    original: String,
    when: String,
    read_only: bool,
}

struct ListedTool {
    summary: ToolSummary,
    description: String,
    input_schema: Value,
}

impl ListedTool {
    fn parse(mut tool: Value) -> Option<Self> {
        let original = tool["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())?
            .to_owned();
        let description = tool["description"].as_str().unwrap_or(&original).to_owned();
        // MCP tool arguments are an object. Keep accepting an unconstrained
        // schema, but reject malformed root keywords before caching it.
        let schema = tool["inputSchema"].as_object()?;
        if schema.get("type").is_some_and(|kind| kind != "object")
            || schema.get("properties").is_some_and(|p| !p.is_object())
            || schema.get("required").is_some_and(|r| {
                r.as_array()
                    .is_none_or(|names| !names.iter().all(Value::is_string))
            })
        {
            return None;
        }
        Some(Self {
            summary: ToolSummary {
                original,
                when: Capability::summary(&description),
                read_only: tool["annotations"]["readOnlyHint"] == true,
            },
            description,
            input_schema: tool["inputSchema"].take(),
        })
    }
}

struct Listing {
    at: Instant,
    tools: Arc<[ToolSummary]>,
    bytes: usize,
}

static LISTINGS: Mutex<BTreeMap<CacheKey, Listing>> = Mutex::new(BTreeMap::new());

struct ServerTools {
    transport: UserMcpTransport,
    client: Option<McpClient>,
    tools: Arc<[ToolSummary]>,
    details: Vec<ListedTool>,
}

impl ServerTools {
    fn cache_key(server: &UserMcpServer, root: &Path) -> CacheKey {
        // A policy change in one checkout must not leave an earlier entry
        // available on regrant or invalidate another checkout's listing.
        (
            server.name.clone(),
            root.to_owned(),
            UserMcp::fingerprint_of(std::slice::from_ref(server)),
        )
    }

    fn cached(server: &UserMcpServer, root: &Path) -> Option<Self> {
        let entries = LISTINGS.relock();
        let hit = entries.get(&Self::cache_key(server, root))?;
        (hit.at.elapsed() < LIST_TTL).then(|| Self {
            transport: server.transport.clone(),
            client: None,
            tools: hit.tools.clone(),
            details: vec![],
        })
    }

    // A connection opened lazily after a cache hit can receive the same
    // tools/list_changed notice as the one that fetched the original list.
    async fn connect(server: UserMcpServer, root: &Path) -> Option<McpClient> {
        let key = Self::cache_key(&server, root);
        let mut client = McpClient::connect(server.transport, root).await?;
        client.listing.cache_key = Some(key);
        Some(client)
    }

    // A malformed page is a discovery failure. Never authorize a partial
    // listing or hide a server's tools by caching a failed listing as empty.
    async fn live(server: &UserMcpServer, root: &Path) -> Option<(McpClient, Vec<ListedTool>)> {
        let deadline = Instant::now() + DISCOVERY_TIMEOUT;
        let mut client = timeout_at(deadline, Self::connect(server.clone(), root))
            .await
            .ok()??;
        match timeout_at(deadline, client.list(ListedTool::parse)).await {
            Ok(Some(list)) => Some((client, list)),
            _ => {
                client.close().await;
                None
            }
        }
    }

    async fn discover(server: UserMcpServer, root: &Path, keep_client: bool) -> Option<Self> {
        let (client, listing) = Self::live(&server, root).await?;
        let tools: Arc<[ToolSummary]> = listing.iter().map(|tool| tool.summary.clone()).collect();
        let (client, details) = if keep_client && !listing.is_empty() {
            (Some(client), listing)
        } else {
            client.close().await;
            (None, vec![])
        };
        Some(Self {
            transport: server.transport,
            client,
            tools,
            details,
        })
    }

    fn remember(&self, key: CacheKey) {
        let bytes: usize = self
            .tools
            .iter()
            .map(|tool| tool.original.len() + tool.when.len())
            .sum();
        let mut entries = LISTINGS.relock();
        entries.remove(&key);
        if bytes <= MCP_RESPONSE_LIMIT {
            let mut total = entries.values().map(|e| e.bytes).sum::<usize>() + bytes;
            while total > 2 * MCP_RESPONSE_LIMIT || entries.len() >= 64 {
                let Some(oldest) = entries
                    .iter()
                    .min_by_key(|(_, e)| e.at)
                    .map(|(key, _)| key.clone())
                else {
                    break;
                };
                if let Some(old) = entries.remove(&oldest) {
                    total -= old.bytes;
                }
            }
            entries.insert(
                key,
                Listing {
                    at: Instant::now(),
                    tools: self.tools.clone(),
                    bytes,
                },
            );
        }
    }
}

struct TurnClient {
    server: String,
    bot: bool,
    transport: UserMcpTransport,
    root: PathBuf,
    client: Option<McpClient>,
}

// Only the model can omit the text fallback. A plan may select any original
// field, and must check the whole response for reflected credentials first.
fn model_output(mut value: Value) -> String {
    if value.get("isError").is_none_or(|flag| flag == false)
        && let Some([block]) = value["content"].as_array().map(Vec::as_slice)
        && block["type"] == "text"
        && block.as_object().is_some_and(|fields| fields.len() == 2)
        && let Some(text) = block["text"].as_str()
        && let structured @ (Value::Object(_) | Value::Array(_)) = &value["structuredContent"]
        && super::tool_output::same_json_value(text, structured)
    {
        value["content"] = json!([]);
    }
    value.to_string()
}

impl TurnClient {
    fn allowed(&self) -> bool {
        !self.bot
            || !matches!(bot_scope(&self.root), Some(Some(allowed)) if !allowed.contains(&self.server))
    }

    async fn call(
        &mut self,
        original: &str,
        args: &Value,
        output: fn(Value) -> String,
    ) -> Option<ToolExecutionResult> {
        let denied = || ToolExecutionResult {
            is_error: true,
            output: UserMcpSkip::NotAllowed.code().into(),
        };
        // A cached listing starts nothing until the first admitted call.
        if self.client.is_none() {
            if !self.allowed() {
                return Some(denied());
            }
            let server = UserMcpServer {
                name: self.server.clone(),
                transport: self.transport.clone(),
            };
            self.client = Some(ServerTools::connect(server, &self.root).await?);
        }
        // Both an approval card and the initialize handshake can outlast a grant.
        if !self.allowed() {
            if let Some(client) = self.client.take() {
                client.close().await;
            }
            return Some(denied());
        }
        let value = self
            .client
            .as_mut()?
            .request("tools/call", json!({"name":original,"arguments":args}))
            .await?;
        Some(ToolExecutionResult {
            is_error: value["isError"].as_bool().unwrap_or(false),
            output: output(value),
        })
    }
}

/// Discover admitted MCP tools without holding a server open for an eventual call.
/// Keep this off the session start path. Server states need no network or subprocess.
pub async fn discover_mcp_tools(spec: &SessionSpec, backend: BackendId) -> Vec<Capability> {
    let mut tools = vec![];
    DirectMcp::list_config(
        spec,
        backend,
        &mut vec![],
        Discovery::Search(&mut tools),
        DirectMcp::config(spec, backend),
    )
    .await;
    tools
}

#[derive(Default)]
pub(crate) struct DirectMcp {
    clients: Vec<TurnClient>,
    routes: BTreeMap<String, (usize, String)>,
    failed_servers: BTreeSet<String>,
    // No executable schema or authority is implied by a cached name.
    pub(crate) deferred: BTreeMap<String, String>,
    // Include the resolved transport, even for a failed or empty listing. A
    // replacement server can reuse both the old server name and tool alias.
    fingerprints: BTreeMap<String, String>,
}

enum Discovery<'a> {
    Direct {
        loaded: &'a BTreeSet<String>,
        searched: bool,
    },
    Search(&'a mut Vec<Capability>),
    Plan {
        summaries: &'a mut Vec<Capability>,
        explicit: bool,
    },
}

impl DirectMcp {
    pub(crate) fn server_fingerprint(&self, name: &str) -> Option<&str> {
        let (index, _) = self.routes.get(name)?;
        self.fingerprints
            .get(&self.clients[*index].server)
            .map(String::as_str)
    }

    pub(crate) fn discovery_failed(&self, fingerprint: &str) -> bool {
        self.failed_servers.iter().any(|name| {
            self.fingerprints
                .get(name)
                .is_some_and(|id| id == fingerprint)
        })
    }

    /// Check live host grants, project trust and credentials before reusing
    /// the turn's clients. Rechecking a listing starts no process.
    pub(crate) fn is_current(&self, spec: &SessionSpec, backend: BackendId) -> bool {
        self.clients.iter().all(|c| {
            c.client
                .as_ref()
                .is_none_or(|client| !client.listing.changed)
        }) && self.fingerprints == Self::config(spec, backend).server_fingerprints()
    }

    pub(crate) fn has_tools(&self) -> bool {
        !self.routes.is_empty()
    }

    #[cfg(all(test, unix))]
    pub(crate) async fn discover(
        spec: &SessionSpec,
        backend: crate::agent::BackendId,
        schemas: &mut Vec<ToolSchema>,
    ) -> Self {
        Self::discover_selected(spec, backend, schemas, &BTreeSet::new(), false).await
    }

    pub(crate) async fn discover_selected(
        spec: &SessionSpec,
        backend: BackendId,
        schemas: &mut Vec<ToolSchema>,
        loaded: &BTreeSet<String>,
        searched: bool,
    ) -> Self {
        Self::list_config(
            spec,
            backend,
            schemas,
            Discovery::Direct { loaded, searched },
            Self::config(spec, backend),
        )
        .await
    }

    fn config(spec: &SessionSpec, backend: BackendId) -> UserMcp {
        if backend == BackendId::Omp {
            return UserMcp::for_plan(spec);
        }
        if spec.approval_mode == ApprovalMode::ReadOnly {
            return UserMcp::default();
        }
        // Discovery itself starts processes and can send configured headers.
        // A checkout cannot supply either before an Ask card has even appeared.
        let project =
            (spec.approval_mode == ApprovalMode::FullAccess).then_some(spec.cwd.as_path());
        let Some(source) = UserMcpSource::hosted(spec) else {
            return UserMcp::default();
        };
        source.reachable(project, backend, crate::clock::wall_ms() as i64)
    }

    async fn list_config(
        spec: &SessionSpec,
        backend: BackendId,
        schemas: &mut Vec<ToolSchema>,
        mut discovery: Discovery<'_>,
        mcp: UserMcp,
    ) -> Self {
        let mut group = tokio::task::JoinSet::new();
        let mut found = BTreeMap::new();
        let mut result = Self {
            fingerprints: mcp.server_fingerprints(),
            ..Self::default()
        };
        let plan = matches!(discovery, Discovery::Plan { .. });
        let passive_omp = backend == BackendId::Omp
            && !matches!(discovery, Discovery::Plan { explicit: true, .. });
        let direct = matches!(discovery, Discovery::Direct { .. });
        // A custom loader owns its entire catalog. Without a finder keep
        // the name index available even on the first turn.
        let custom = schemas.iter().any(|t| t.name == "load_tools");
        let searchable = direct && !custom && schemas.iter().any(|t| t.name == "momo_find");
        if !plan {
            UserMcp::invalidate_stale(&spec.cwd, &result.fingerprints);
        }
        for server in mcp.servers {
            let name = server.name.clone();
            let selected = matches!(&discovery, Discovery::Direct { loaded, .. } if loaded.contains(&result.fingerprints[&name]));
            if !selected && !custom {
                if searchable
                    && matches!(
                        discovery,
                        Discovery::Direct {
                            searched: false,
                            ..
                        }
                    )
                {
                    continue;
                }
                if let Some(hit) = ServerTools::cached(&server, &spec.cwd) {
                    found.insert(name, hit);
                    continue;
                }
                // Direct only consumes the host search cache here. Passive OMP
                // inventory also leaves connections to the stock bridge.
                if searchable || passive_omp {
                    continue;
                }
            }
            result.failed_servers.insert(name.clone());
            let root = spec.cwd.clone();
            group.spawn(async move {
                let tools = ServerTools::discover(server, &root, direct).await;
                (name, tools)
            });
        }
        while let Some(joined) = group.join_next().await {
            match joined {
                Ok((name, Some(tools))) => {
                    found.insert(name, tools);
                }
                Ok((name, None)) => eprintln!("[mcp] discovery failed or timed out for {name:?}"),
                Err(_) => eprintln!("[mcp] discovery task failed"),
            }
        }
        if found.is_empty() {
            return result;
        }
        // Never publish a late result under a revoked or replaced server.
        let current = if plan {
            UserMcp::for_plan(spec)
        } else {
            Self::config(spec, backend)
        };
        let current = current.server_fingerprints();
        UserMcp::invalidate_stale(&spec.cwd, &current);
        for (server, listing) in found {
            let key = (
                server.clone(),
                spec.cwd.clone(),
                result.fingerprints[&server].clone(),
            );
            if current.get(&server) != Some(&key.2) {
                LISTINGS.relock().remove(&key);
                if let Some(client) = listing.client {
                    client.close().await;
                }
                continue;
            }
            if result.failed_servers.remove(&server) {
                listing.remember(key);
            }
            let index = result.clients.len();
            let before = result.routes.len();
            let mut details = listing.details.into_iter();
            for tool in listing.tools.iter() {
                let detail = details.next();
                let original = tool.original.as_str();
                // A provider-safe alias must not conceal a blocked file writer.
                if spec.bot_coordinator && crate::agent::bot_guard::file_writer_name(original) {
                    continue;
                }
                let name = wire_name(&server, original);
                if result.routes.contains_key(&name) || schemas.iter().any(|t| t.name == name) {
                    continue;
                }
                result
                    .routes
                    .insert(name.clone(), (index, original.to_owned()));
                if let Discovery::Search(summaries) | Discovery::Plan { summaries, .. } =
                    &mut discovery
                {
                    summaries.push(Capability {
                        kind: CapabilityKind::Mcp {
                            server: server.clone(),
                        },
                        name: name.clone(),
                        when: tool.when.clone(),
                        status: CapabilityStatus::Deferred,
                        call_hint: match backend {
                            BackendId::DirectApi(_) => format!("load_tools if listed, then {name}"),
                            _ => format!("Use {original} on {server} via {backend}"),
                        },
                        read_only: tool.read_only,
                    });
                } else if let Some(detail) = detail {
                    schemas.push(ToolSchema {
                        name,
                        description: detail.description,
                        input_schema: detail.input_schema,
                    });
                } else {
                    result.deferred.insert(name, tool.when.clone());
                }
            }
            if result.routes.len() > before {
                result.clients.push(TurnClient {
                    server,
                    bot: spec.bot_coordinator,
                    transport: listing.transport,
                    root: spec.cwd.clone(),
                    client: listing.client,
                });
            } else if let Some(client) = listing.client {
                client.close().await;
            }
        }
        result
    }

    pub(crate) async fn call(&mut self, name: &str, args: &Value) -> Option<ToolExecutionResult> {
        self.call_with(name, args, model_output).await
    }

    async fn call_with(
        &mut self,
        name: &str,
        args: &Value,
        output: fn(Value) -> String,
    ) -> Option<ToolExecutionResult> {
        let (index, original) = self.routes.get(name)?;
        let call = self.clients[*index].call(original, args, output);
        Some(
            timeout(Duration::from_secs(60), call)
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| ToolExecutionResult {
                    is_error: true,
                    output: "MCP call failed or timed out. Check for side effects before retrying."
                        .into(),
                }),
        )
    }
}

/// A single server's live PTC connection. Cached descriptions are useful for
/// discovery but cannot authorize an operation on a new connection.
pub struct ReadOnlyMcp {
    fingerprint: String,
    direct: DirectMcp,
    backend: BackendId,
}

impl ReadOnlyMcp {
    pub async fn connect(spec: &SessionSpec, server: &str) -> Option<Self> {
        let backend = spec.backend.unwrap_or(BackendId::Omp);
        let selected = UserMcp::for_plan(spec)
            .servers
            .into_iter()
            .find(|s| s.name == server)?;
        let fingerprint = selected.plan_fingerprint(spec);
        let (client, listing) = ServerTools::live(&selected, &spec.cwd).await?;
        let mut direct = DirectMcp::default();
        let Some(routes) = Self::read_routes(server, spec.bot_coordinator, listing) else {
            client.close().await;
            return None;
        };
        direct.routes = routes;
        direct.clients.push(TurnClient {
            server: server.into(),
            bot: spec.bot_coordinator,
            transport: selected.transport,
            root: spec.cwd.clone(),
            client: Some(client),
        });
        Some(Self {
            fingerprint,
            direct,
            backend,
        })
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    fn read_routes(
        server: &str,
        bot: bool,
        listing: Vec<ListedTool>,
    ) -> Option<BTreeMap<String, (usize, String)>> {
        let mut routes = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for ListedTool { summary: tool, .. } in listing {
            let alias = wire_name(server, &tool.original);
            // Even a denied tool cannot shadow a permitted alias.
            if !seen.insert(tool.original.clone()) || !seen.insert(alias.clone()) {
                return None;
            }
            if tool.read_only && !(bot && crate::agent::bot_guard::file_writer_name(&tool.original))
            {
                routes.insert(alias, (0, tool.original.clone()));
                routes.insert(tool.original.clone(), (0, tool.original));
            }
        }
        Some(routes)
    }

    // Normal completion waits for stdio reaping. Cancellation at any await
    // drops the owned ChildProcessTree and kill_on_drop child together.
    pub async fn close(mut self) {
        if let Some(client) = self.direct.clients[0].client.take() {
            client.close().await;
        }
    }

    pub fn allows(&self, tool: &str) -> bool {
        self.direct.clients[0]
            .client
            .as_ref()
            .is_some_and(|c| !c.listing.changed)
            && self.direct.routes.contains_key(tool)
    }

    fn current(&self, spec: &SessionSpec) -> bool {
        let client = &self.direct.clients[0];
        spec.cwd == client.root
            && spec.bot_coordinator == client.bot
            && spec.backend.unwrap_or(BackendId::Omp) == self.backend
            && UserMcp::for_plan(spec)
                .servers
                .iter()
                .any(|s| s.name == client.server && s.plan_fingerprint(spec) == self.fingerprint)
    }

    pub async fn call(
        &mut self,
        spec: &SessionSpec,
        tool: &str,
        args: &Value,
    ) -> Option<ToolExecutionResult> {
        self.call_checked(tool, args, || std::future::ready(Some(spec.clone())))
            .await
    }

    /// Re-list even without a notification. Authorization is the intersection
    /// of preflight and the live listing. An alias may never change targets.
    pub async fn call_checked<F: Future<Output = Option<SessionSpec>> + Send>(
        &mut self,
        tool: &str,
        args: &Value,
        policy: impl Fn() -> F + Send,
    ) -> Option<ToolExecutionResult> {
        if !args.is_object() || !self.current(&policy().await?) {
            return None;
        }
        let route = self.direct.routes.get(tool)?.clone();
        let server = &mut self.direct.clients[0];
        let client = server.client.as_mut()?;
        let listing = timeout(DISCOVERY_TIMEOUT, client.list(ListedTool::parse))
            .await
            .ok()??;
        // Start polling before the policy round trip as well. In particular,
        // a pipe read may need to be armed before the OS reports readiness.
        client.drain_notices().await?;
        let routes = Self::read_routes(&server.server, server.bot, listing)?;
        if routes.get(tool) != Some(&route) || !self.current(&policy().await?) {
            return None;
        }
        // The host policy lookup can yield long enough for a revocation.
        // No further asynchronous work separates this poll from the send.
        self.direct.clients[0]
            .client
            .as_mut()?
            .drain_notices()
            .await?;
        let mut reply = self
            .direct
            .call_with(tool, args, |value| value.to_string())
            .await?;
        // Check before clipping, projection or any intermediate checkpoint.
        // Keep secrets out of both the public result and same-server chaining.
        if self.direct.clients[0]
            .transport
            .reflects_secret(&reply.output)
        {
            reply.output = json!({"redacted":true}).to_string();
        }
        Some(reply)
    }
}

fn wire_name(server: &str, original: &str) -> String {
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
    name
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

    #[test]
    fn mcp_fingerprint_delimits_stdio_arguments_and_environment() {
        let fingerprint = |args: &[&str], env: Value| {
            let dir = agent_dir(
                &json!({"mcpServers":{"local":{
                    "command":"server","args":args,"env":env,"envPolicy":"literal"
                }}}),
                &[],
            );
            let mcp = load_mobbin(dir.path());
            assert_eq!(mcp.servers.len(), 1);
            mcp.fingerprint()
        };
        assert_ne!(
            fingerprint(&["env", "K"], json!({})),
            fingerprint(&[], json!({"K":"env"}))
        );
    }

    #[test]
    fn native_mcp_oauth_requires_an_access_string_and_never_guesses_a_sealed_format() {
        let url = "https://notes.example/mcp";
        let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
        for value in [
            json!({"ciphertext":"private"}),
            json!({"access":{"ciphertext":"private"}}),
            json!({"access":""}),
        ] {
            let dir = agent_dir(
                &json!({"mcpServers":{"notes":{"type":"http","url":url,"oauth":{}}}}),
                &[(url, value, None)],
            );
            let source = hosted_spec(dir.path()).user_mcp.unwrap();
            let mcp = source.for_backend(dir.path(), backend, ApprovalMode::Ask, 0);
            assert_eq!(mcp.skipped, [("notes".into(), UserMcpSkip::SignInNeeded)]);
            assert_eq!(
                mcp.server_capabilities(backend)[0].status,
                CapabilityStatus::SignInNeeded
            );
        }
        assert_eq!(
            json!(UserMcpSkip::CredentialSealed.status(backend)),
            json!({"code":"credential_sealed"})
        );
    }

    #[test]
    fn server_capabilities_use_stable_skip_codes_and_exclude_transport_values() {
        let mut mcp = UserMcp::default();
        for reason in [
            UserMcpSkip::Reserved,
            UserMcpSkip::Disabled,
            UserMcpSkip::NotAllowed,
            UserMcpSkip::SignInNeeded,
            UserMcpSkip::SignInExpired,
            UserMcpSkip::Invalid,
            UserMcpSkip::CommandValue,
            UserMcpSkip::Unsupported,
        ] {
            mcp.skipped.push((reason.code().to_owned(), reason));
        }
        let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
        let caps = mcp.server_capabilities(backend);
        assert_eq!(caps.len(), mcp.skipped.len());
        for cap in caps {
            let encoded = json!(cap);
            assert_eq!(encoded["status"]["code"], cap.name);
            if cap.name == "unsupported" {
                assert_eq!(encoded["status"]["backend"], backend.to_string());
            }
            assert_eq!(serde_json::from_value::<Capability>(encoded).unwrap(), cap);
        }
    }

    // Each fixture owns its folder. The installed lookup can serve concurrent tests.
    pub(crate) fn bot_permissions(dir: &Path) -> PathBuf {
        install_bot_scope(|cwd| {
            let bytes = fs::read(Path::new(cwd).join("fixture-bot-scope")).ok()?;
            Some(serde_json::from_slice(&bytes).unwrap())
        });
        dir.join("fixture-bot-scope")
    }

    #[test]
    fn cli_mcp_projection_and_fingerprint_follow_live_bot_permissions() {
        use crate::agent::ProviderCliKind::{Antigravity, ClaudeCode, Codex};
        let dir = agent_dir(&json!({"mcpServers":{"notes":{"command":"notes"}}}), &[]);
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        spec.bot_coordinator = true;
        let permissions = bot_permissions(dir.path());
        let initial = session_fingerprint(&spec);
        for cli in [ClaudeCode, Codex, Antigravity] {
            let projected = || {
                let mut mcp = UserMcp::for_session(&spec);
                mcp.keep_reachable(BackendId::ProviderCli(cli));
                mcp
            };
            fs::write(&permissions, "[]").unwrap();
            assert_eq!(
                projected().skipped,
                [("notes".into(), UserMcpSkip::NotAllowed)]
            );
            assert_ne!(session_fingerprint(&spec), initial);
            fs::write(&permissions, r#"["notes"]"#).unwrap();
            assert_eq!(projected().servers[0].name, "notes");
            assert_eq!(session_fingerprint(&spec), initial);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_tool_change_on_a_lazily_connected_server_invalidates_the_cached_listing() {
        let script = LIST_NOTES.replace(
            "*tools/call*) echo",
            r#"*tools/call*) echo '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}'; echo"#,
        );
        let dir = agent_dir(
            &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",script]}}}),
            &[],
        );
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
        let tools = discover_mcp_tools(&spec, backend).await;
        let mut direct = DirectMcp::discover(&spec, backend, &mut vec![]).await;
        assert!(direct.is_current(&spec, backend));
        assert!(
            !direct
                .call(&tools[0].name, &json!({}))
                .await
                .unwrap()
                .is_error
        );
        assert!(!direct.is_current(&spec, backend));
        let key = ServerTools::cache_key(&UserMcp::for_plan(&spec).servers[0], dir.path());
        assert!(!LISTINGS.relock().contains_key(&key));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cached_mcp_call_rechecks_revocation_during_initialize_and_reaps_the_client() {
        let script = LIST_NOTES
            .replace(
                "read -r init",
                r#"read -r init
            if [ -f primed ]; then echo '[]' > fixture-bot-scope; fi
            : > primed"#,
            )
            .replace("*tools/call*) echo", "*tools/call*) : > called; echo");
        let dir = agent_dir(
            &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",script]}}}),
            &[],
        );
        fs::write(bot_permissions(dir.path()), "null").unwrap();
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        spec.bot_coordinator = true;
        let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
        let tools = discover_mcp_tools(&spec, backend).await;
        let mut direct = DirectMcp::discover(&spec, backend, &mut vec![]).await;
        let launches = || fs::read_to_string(dir.path().join("launches")).unwrap();
        assert_eq!(launches().lines().count(), 1);
        let reply = direct.call(&tools[0].name, &json!({})).await.unwrap();
        assert!(!dir.path().join("called").exists());
        assert!(reply.is_error && reply.output.contains("not_allowed"));
        assert_eq!(launches().lines().count(), 2);
        assert!(!crate::sys::alive(
            launches().lines().last().unwrap().parse().unwrap()
        ));
    }

    #[cfg(unix)]
    pub(crate) fn expire_stdio_listing(root: &Path) {
        // Do not advance the clock of another fixture sharing the cache.
        for ((_, cwd, _), listing) in LISTINGS.relock().iter_mut() {
            if cwd == root {
                listing.at -= LIST_TTL;
            }
        }
    }

    #[cfg(unix)]
    pub(crate) const LIST_NOTES: &str = r#"
            echo $$ >> launches
            read -r init
            echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}'
            read -r notice
            read -r list
            if [ -f bad-list ]; then echo '{"jsonrpc":"2.0","id":3,"result":{"tools":[{}]}}'; exit; fi
            case "$list" in *tools/call*) echo '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"ok"}]}}'; exit;; esac
            printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"find","description":" Find\n  notes ","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object"}},{"name":"save","inputSchema":{"type":"object"}}]}}'
            read -r call
        "#;

    #[test]
    fn reflected_stdio_args_match_the_mcp_settings_masks() {
        let reflects = |args: &[&str], value: &str| {
            UserMcpTransport::Stdio {
                command: "fixture".into(),
                args: args.iter().map(|s| s.to_string()).collect(),
                env: BTreeMap::new(),
                cwd: None,
            }
            .reflects_secret(&json!({"text": value}).to_string())
        };
        for flag in [
            "--token",
            "--Token",
            "--passwd",
            "--password",
            "--secret",
            "--api-key",
            "--API_KEY",
            "--apikey",
            "--authorization",
            "--credential",
        ] {
            assert!(reflects(&[flag, "sample-value"], "sample-value"), "{flag}");
            assert!(
                reflects(&[&format!("{flag}=sample-value")], "sample-value"),
                "{flag}"
            );
        }
        for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_", "sk-"] {
            let arg = format!("{prefix}fixture");
            assert!(reflects(&[&arg], &arg));
        }
        for arg in [
            "Bearer sample-value",
            "--authorization=Bearer sample-value",
            "https://user:sample-value@example.invalid/",
            "https://example.invalid/?key=sample-value&other=foo",
            "https://example.invalid/#sample-value",
            "https://example.invalid/?key=sample%2Dvalue",
            "https://example.invalid/?key=sample-value&next=https://other.invalid/",
            "--endpoint=https://example.invalid/?key=sample-value",
        ] {
            assert!(reflects(&[arg], "sample-value"), "{arg}");
        }
        assert!(!reflects(
            &["--format", "json", "https://example.invalid/docs"],
            "json https://example.invalid/docs"
        ));
    }

    #[test]
    fn reflected_transport_values_include_bare_tokens_and_json_escapes() {
        let transport = UserMcpTransport::Http {
            url: "https://example.invalid/?key=fixture-query".into(),
            headers: BTreeMap::from([
                ("Authorization".into(), "Bearer fixture-token".into()),
                ("X-Custom".into(), "fixture-\"quoted\"".into()),
            ]),
        };
        for value in [
            "fixture-token",
            "Bearer fixture-token",
            "fixture-query",
            "fixture-\"quoted\"",
        ] {
            assert!(transport.reflects_secret(&json!({"text":value}).to_string()));
        }
        assert!(!transport.reflects_secret("ordinary search results"));
    }

    #[tokio::test]
    async fn sse_invalidates_a_list_even_when_the_notice_follows_the_reply_in_one_chunk() {
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/events", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            let body = concat!(
                "data: {\"jsonrpc\":\"2.0\",\"id\":4,\"result\":{\"tools\":[]}}\n\n",
                "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n"
            );
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            reader.get_mut().write_all(reply.as_bytes()).await.unwrap();
        });
        let body = mcp_event_stream(&url, &BTreeMap::new())
            .await
            .unwrap()
            .into_body();
        let mut changed = ToolListState::default();
        let reply = Events::new(body).next(Some(4), &mut changed).await.unwrap();
        assert_eq!(reply["id"], 4);
        server.await.unwrap();
        assert!(changed.changed);
    }

    #[test]
    fn a_revocation_or_partial_notice_invalidates_the_last_tool_list() {
        let mut listing = ToolListState::default();
        listing.stdio_notice(b"{\"method\":\"notifications/message\"}\n");
        assert!(!listing.changed);
        for line in [
            &b"{\"method\":\"notifications/tools/list_changed\"}\n"[..],
            b"{\"method\":\"notifications/tools/",
            b"broken\n",
            b"",
        ] {
            let mut listing = ToolListState::default();
            listing.stdio_notice(line);
            assert!(listing.changed);
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_windows_pipe_revocation_is_visible_before_an_async_read_is_armed() {
        use std::process::Stdio;

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("notices.cmd"),
            concat!(
                "@echo off\r\n",
                "echo {\"method\":\"notifications/tools/list_changed\"}\r\n",
                "echo ready>revoked\r\nset /p wait=\r\n"
            ),
        )
        .unwrap();
        let mut child = Command::new("cmd.exe")
            .args(["/D", "/Q", "/C", "notices.cmd"])
            .current_dir(dir.path())
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        timeout(Duration::from_secs(30), async {
            while !dir.path().join("revoked").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(crate::sys::pipe_available(output.get_ref()).unwrap() > 0);
        let mut listing = ToolListState::default();
        listing.drain_windows_pipe(&mut output).await;
        assert!(listing.changed);
        assert_eq!(crate::sys::pipe_available(output.get_ref()).unwrap(), 0);
        listing.changed = false;
        listing.drain_windows_pipe(&mut output).await;
        assert!(!listing.changed);
        child.kill().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn plan_drains_stdio_notices_before_sending_the_call() {
        for delayed in [false, true] {
            let script = format!(
                r#"{LIST_NOTES}
            printf '%s\n' '{{"jsonrpc":"2.0","id":4,"result":{{"tools":[{{"name":"find","annotations":{{"readOnlyHint":true}},"inputSchema":{{}}}}]}}}}'
            {}
            echo '{{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}}'
            touch revoked
            read -r next || exit
            case "$next" in
                *tools/list*) echo '{{"jsonrpc":"2.0","id":5,"result":{{"tools":[]}}}}' ;;
                *tools/call*) touch called; echo '{{"jsonrpc":"2.0","id":5,"result":{{}}}}' ;;
            esac"#,
                if delayed {
                    "while [ ! -e policy ]; do sleep 0.01; done"
                } else {
                    ""
                }
            );
            let script = script.replace("read -r call", "read -r call || exit");
            let dir = agent_dir(
                &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",script]}}}),
                &[],
            );
            let mut spec = hosted_spec(dir.path());
            spec.cwd = dir.path().to_owned();
            let key = ServerTools::cache_key(&UserMcp::for_plan(&spec).servers[0], dir.path());
            let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
            assert_eq!(discover_mcp_tools(&spec, backend).await.len(), 2);
            assert!(LISTINGS.relock().contains_key(&key));
            let mut client = ReadOnlyMcp::connect(&spec, "local").await.unwrap();
            let count = std::sync::atomic::AtomicUsize::new(0);
            let call = client
                .call_checked("find", &json!({}), || async {
                    if count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 1 {
                        fs::write(dir.path().join("policy"), "").unwrap();
                        timeout(Duration::from_secs(5), async {
                            while !dir.path().join("revoked").exists() {
                                tokio::time::sleep(Duration::from_millis(5)).await;
                            }
                        })
                        .await
                        .unwrap();
                    }
                    Some(spec.clone())
                })
                .await;
            client.close().await;
            assert!(!dir.path().join("called").exists(), "delayed={delayed}");
            assert!(call.is_none());
            assert!(!LISTINGS.relock().contains_key(&key));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn plan_uses_host_transports_on_all_backends_and_denies_read_only() {
        let dir = agent_dir(
            &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",LIST_NOTES]}}}),
            &[],
        );
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        for backend in [
            BackendId::Omp,
            BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic),
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex),
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
        ] {
            spec.backend = Some(backend);
            spec.approval_mode = ApprovalMode::Ask;
            assert_eq!(UserMcp::for_plan(&spec).servers.len(), 1, "{backend}");
            spec.approval_mode = ApprovalMode::ReadOnly;
            assert!(ReadOnlyMcp::connect(&spec, "local").await.is_none());
        }
        assert!(!dir.path().join("launches").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn plan_denies_an_open_client_after_a_read_only_downgrade() {
        let dir = agent_dir(
            &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",LIST_NOTES]}}}),
            &[],
        );
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        spec.backend = Some(BackendId::DirectApi(
            crate::agent::DirectApiProvider::Anthropic,
        ));
        let mut client = ReadOnlyMcp::connect(&spec, "local").await.unwrap();
        spec.approval_mode = ApprovalMode::ReadOnly;
        assert!(client.call(&spec, "find", &json!({})).await.is_none());
        client.close().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ptc_mcp_checks_bot_grants_and_writer_aliases_in_restricted_modes() {
        let script = LIST_NOTES.replace(
            r#""name":"save""#,
            r#""name":"write_file","annotations":{"readOnlyHint":true}"#,
        );
        let dir = agent_dir(
            &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",script]}}}),
            &[],
        );
        let permissions = bot_permissions(dir.path());
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        spec.backend = Some(BackendId::DirectApi(
            crate::agent::DirectApiProvider::Anthropic,
        ));
        spec.bot_coordinator = true;
        for mode in [ApprovalMode::Ask, ApprovalMode::FullAccess] {
            spec.approval_mode = mode;
            fs::write(&permissions, r#"["local"]"#).unwrap();
            let mut client = ReadOnlyMcp::connect(&spec, "local").await.unwrap();
            assert!(client.allows("find"));
            assert!(!client.allows("write_file"));
            assert!(!client.allows("mcp__local__write_file"));
            fs::write(&permissions, "[]").unwrap();
            assert!(client.call(&spec, "find", &json!({})).await.is_none());
            assert!(ReadOnlyMcp::connect(&spec, "local").await.is_none());
            client.close().await;
        }
    }

    #[cfg(unix)]
    fn notes_with_result(result: &Value) -> String {
        format!(
            r#"{LIST_NOTES}
            id=4
            case "$call" in *tools/list*)
                echo '{{"jsonrpc":"2.0","id":4,"result":{{"tools":[{{"name":"find","annotations":{{"readOnlyHint":true}},"inputSchema":{{}}}}]}}}}'
                read -r call
                id=5
            ;; esac
            printf '{{"jsonrpc":"2.0","id":%s,"result":%s}}\n' "$id" '{result}'
        "#
        )
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lazy_mcp_omp_find_lists_once_and_direct_loads_only_after_selection() {
        let result = json!({"content":[{"type":"text","text":"ok"}]});
        let script = notes_with_result(&result);
        let dir = agent_dir(
            &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",script]}}}),
            &[],
        );
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        spec.backend = Some(BackendId::Omp);
        let servers = BTreeSet::from(["local".to_owned()]);
        let launches = dir.path().join("launches");
        assert!(discover_mcp_tools(&spec, BackendId::Omp).await.is_empty());
        spec.approval_mode = ApprovalMode::ReadOnly;
        assert!(
            UserMcp::discover_for_find(&spec, &servers)
                .await
                .1
                .is_empty()
        );
        spec.approval_mode = ApprovalMode::Ask;
        assert!(!launches.exists());
        for _ in 0..2 {
            let (_, tools, _) = UserMcp::discover_for_find(&spec, &servers).await;
            assert_eq!(tools.len(), 2);
            assert_eq!(tools[0].name, "mcp__local__find");
            assert!(tools[0].read_only && !tools[1].read_only);
        }
        assert_eq!(fs::read_to_string(&launches).unwrap().lines().count(), 1);
        let mut plan = ReadOnlyMcp::connect(&spec, "local").await.unwrap();
        assert!(!plan.allows("mcp__local__save"));
        let reply = plan
            .call(&spec, "mcp__local__find", &json!({}))
            .await
            .unwrap();
        plan.close().await;
        assert!(!reply.is_error);
        assert_eq!(reply.output, result.to_string());

        let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
        spec.backend = Some(backend);
        let mut schemas = vec![ToolSchema {
            name: "momo_find".into(),
            description: String::new(),
            input_schema: json!({}),
        }];
        let mut selected = BTreeSet::new();
        let cold =
            DirectMcp::discover_selected(&spec, backend, &mut schemas, &selected, false).await;
        assert!(!cold.has_tools());
        let found =
            DirectMcp::discover_selected(&spec, backend, &mut schemas, &selected, true).await;
        assert_eq!(found.deferred["mcp__local__find"], "Find notes");
        assert_eq!(schemas.len(), 1);
        assert_eq!(fs::read_to_string(&launches).unwrap().lines().count(), 2);
        selected.insert(
            found
                .server_fingerprint("mcp__local__find")
                .unwrap()
                .to_owned(),
        );
        let mut live =
            DirectMcp::discover_selected(&spec, backend, &mut schemas, &selected, true).await;
        assert!(live.deferred.is_empty());
        assert_eq!(schemas[1].name, "mcp__local__find");
        assert_eq!(fs::read_to_string(&launches).unwrap().lines().count(), 3);
        let reply = live.call("mcp__local__find", &json!({})).await.unwrap();
        assert!(!reply.is_error);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn discovery_closes_the_process_and_keeps_only_the_servers_read_only_hint() {
        let dir = agent_dir(
            &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",LIST_NOTES]}}}),
            &[],
        );
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
        let launches = || fs::read_to_string(dir.path().join("launches")).unwrap();
        let tools = discover_mcp_tools(&spec, backend).await;
        let pid = launches().trim().parse().unwrap();
        assert!(!crate::sys::alive(pid) && !crate::sys::group_alive(pid));
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "mcp__local__find");
        assert_eq!(tools[0].when, "Find notes");
        assert!(tools[0].read_only);
        assert!(!tools[1].read_only);
        assert_eq!(discover_mcp_tools(&spec, backend).await, tools);
        let mut schemas = vec![];
        let mut direct = DirectMcp::discover(&spec, backend, &mut schemas).await;
        assert_eq!(launches().lines().count(), 1);
        assert!(schemas.is_empty());
        assert_eq!(direct.deferred[&tools[0].name], tools[0].when);
        let reply = direct.call(&tools[0].name, &json!({})).await.unwrap();
        assert!(!reply.is_error && reply.output.contains("ok"));
        assert_eq!(launches().lines().count(), 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mcp_discovery_reuses_a_listing_until_the_server_changes() {
        let config = |token| json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",LIST_NOTES],"env":{"KEY":token}}}});
        let dir = agent_dir(&config("first"), &[]);
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        let backend =
            crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
        let launches = || fs::read_to_string(dir.path().join("launches")).unwrap();
        for _ in 0..2 {
            let mut schemas = vec![];
            let result = DirectMcp::discover(&spec, backend, &mut schemas).await;
            assert!(result.has_tools());
            assert!(
                schemas.iter().any(|s| s.name == "mcp__local__find")
                    || result.deferred.contains_key("mcp__local__find")
            );
        }
        assert_eq!(launches().lines().count(), 1);
        fs::write(dir.path().join("mcp.json"), config("rotated").to_string()).unwrap();
        assert!(
            DirectMcp::discover(&spec, backend, &mut vec![])
                .await
                .has_tools()
        );
        assert_eq!(launches().lines().count(), 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_listing_reaps_the_process_and_retries_without_caching_the_failure() {
        check_listing_failure("invalid").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn malformed_mcp_tool_reaps_the_direct_client_and_never_caches_the_listing() {
        check_listing_failure(r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"find"}]}}"#)
            .await;
        check_listing_failure(r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"ok","inputSchema":{}},{"name":"bad","inputSchema":null}]}}"#).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn invalid_mcp_input_schema_type_is_never_cached() {
        for kind in [json!(42), json!("bogus"), json!(null)] {
            let response = json!({"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"find","inputSchema":{"type":kind}}]}});
            check_listing_failure(&response.to_string()).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn invalid_mcp_first_page_stops_before_requesting_the_next_cursor() {
        check_listing_failure(
            r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"bad"}],"nextCursor":"more"}}"#,
        )
        .await;
    }

    #[cfg(unix)]
    async fn check_listing_failure(response: &str) {
        let script = LIST_NOTES
            .replace(
                "read -r list",
                r#"read -r list
            if [ ! -f retry ]; then
                : > retry
                echo 'RESPONSE'
                if read -r more; then : > second-page; fi
                exit
            fi"#,
            )
            .replace("RESPONSE", response);
        let dir = agent_dir(
            &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",script]}}}),
            &[],
        );
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
        let direct = DirectMcp::discover(&spec, backend, &mut vec![]).await;
        assert!(!direct.has_tools());
        let pid = fs::read_to_string(dir.path().join("launches"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(!crate::sys::alive(pid));
        assert!(!dir.path().join("second-page").exists());
        assert_eq!(discover_mcp_tools(&spec, backend).await.len(), 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_direct_model_output_omits_a_duplicate_text_fallback() {
        let result = json!({
            "content":[{"type":"text","text":" { \"n\": 1 } "}],
            "structuredContent":{"n":1},
            "_meta":{"cursor":"next"},
            "isError":false
        });
        let script = notes_with_result(&result);
        let dir = agent_dir(
            &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",script]}}}),
            &[],
        );
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        let backend = BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
        spec.backend = Some(backend);
        let mut direct = DirectMcp::discover(&spec, backend, &mut vec![]).await;
        let reply = direct.call("mcp__local__find", &json!({})).await.unwrap();
        assert!(!reply.is_error);
        let mut expected = result.clone();
        expected["content"] = json!([]);
        assert_eq!(reply.output, expected.to_string());

        let mut plan = ReadOnlyMcp::connect(&spec, "local").await.unwrap();
        let reply = plan.call(&spec, "find", &json!({})).await.unwrap();
        plan.close().await;
        assert!(!reply.is_error);
        assert_eq!(reply.output, result.to_string());
    }

    #[test]
    fn mcp_model_output_keeps_the_structured_value_and_metadata() {
        let escaped = json!({
            "content":[{"type":"text","text":r#"{"\u006e":"\u2603 \"\\,{}"}"#}],
            "structuredContent":{"n":"☃ \"\\,{}"}
        });
        let result: Value = serde_json::from_str(&model_output(escaped.clone())).unwrap();
        assert_eq!(result["content"], json!([]));
        assert_eq!(result["structuredContent"], escaped["structuredContent"]);

        let rows = vec![json!({"text":" a  b 🐈 ", "nested":[42, true, null]}); 150];
        for (structured, text) in [
            (
                json!({"cursor":1,"rows":rows}),
                json!({"rows":rows,"cursor":1}),
            ),
            (json!(rows), json!(rows)),
        ] {
            let mut original = json!({
                "content":[{"type":"text","text":serde_json::to_string_pretty(&text).unwrap()}],
                "structuredContent":structured,
                "_meta":{"id":42}
            });
            let before = original.to_string().len();
            let short = model_output(original.clone());
            assert!(short.len() < before);
            original["content"] = json!([]);
            assert_eq!(short, original.to_string());
            eprintln!("MCP duplicate JSON: {before} -> {} B", short.len());
        }
    }

    #[test]
    fn mcp_model_output_requires_an_exact_standalone_json_duplicate() {
        let block = json!({"type":"text","text":r#"{"n":1}"#});
        let mut changed = vec![
            json!({"content":[block]}),
            json!({"structuredContent":{"n":1}}),
            json!({"content":[block],"structuredContent":{"n":1},"isError":true}),
            json!({"content":[block],"structuredContent":{"n":2}}),
            json!({"content":[block],"structuredContent":{"n":1,"other":true}}),
            json!({"content":[block,{"type":"text","text":"note"}],"structuredContent":{"n":1}}),
            json!({"content":[block,{"type":"image","data":"AA=="}],"structuredContent":{"n":1}}),
            json!({"content":[{"type":"text","text":"1"}],"structuredContent":1}),
            json!({"content":[{"type":"text","text":"[2,1]"}],"structuredContent":[1,2]}),
            json!({"content":[{"type":"text","text":"[-0.0]"}],"structuredContent":[0.0]}),
            json!({"content":[{"type":"text","text":"[1.00000000000000001]"}],"structuredContent":[1.0]}),
        ];
        for text in [
            r#"note: {"n":1}"#,
            r#"{"n":1} note"#,
            r#"{"n":1} {"n":1}"#,
            r#"{"n":0,"n":1}"#,
            r#"{"n":0,"\u006e":1}"#,
            r#"{"n":1"#,
        ] {
            changed
                .push(json!({"content":[{"type":"text","text":text}],"structuredContent":{"n":1}}));
        }
        for key in ["annotations", "_meta"] {
            let mut extra = block.clone();
            extra[key] = json!({"priority":0.7});
            changed.push(json!({"content":[extra],"structuredContent":{"n":1}}));
        }
        for original in changed {
            assert_eq!(model_output(original.clone()), original.to_string());
        }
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
                    "missing": {"type": "http", "url": "https://missing.example/mcp","auth":{"type":"oauth"}},
                    "cmd": {"command": "x", "env": {"TOKEN": "!op read secret"}},
                    "off": {"command": "x", "enabled": false},
                    "listed-off": {"command": "x"},
                    "broken": {"type": "http"},
                }
            }),
            &[],
        );
        let mcp = load_mobbin(dir.path());
        assert!(mcp.servers.is_empty(), "{mcp:?}");
        assert_eq!(skipped(&mcp, "missing"), Some(UserMcpSkip::SignInNeeded));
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
        let (acp, _) = crate::agent::backends::antigravity::acp_user_mcp_servers(
            &spec,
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
        crate::agent::backends::codex_cli::inject_momo_mcp_thread_config(
            &mut frame,
            &spec,
            spec.approval_mode,
            None,
        );
        assert_eq!(
            frame["params"]["config"]["mcp_servers"]["mobbin"],
            json!({"url": MOBBIN, "http_headers": {"Authorization": bearer}})
        );
        let (args, vars) = crate::agent::backends::codex_cli::codex_exec_user_mcp(
            &spec,
            &crate::agent::TurnInput::text("t"),
            &BTreeMap::new(),
            None,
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
